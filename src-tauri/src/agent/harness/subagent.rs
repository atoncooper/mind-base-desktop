//! Spawned workers (v2) — one generic runner replaces the v1 specialist roster.
//!
//! Contract:
//! - the lead agent (depth 0) may spawn workers and teams;
//! - a worker at depth < MAX_SPAWN_DEPTH may spawn one more level;
//! - workers never see the chat history — the task brief is self-contained;
//! - background workers land in the harness task board and are steerable
//!   through agent_status / agent_message / agent_result / agent_stop.

use std::sync::Arc;

use tauri::Manager;

use super::harness;
use super::react::{react_loop, ReactCallbacks};
use super::{SpawnFn, SpawnOutcome, SpawnRequest, SubStep, ToolContext};
use crate::agent::agents::AgentKind;
use crate::agent::profile::{AgentProfile, MAX_SPAWN_DEPTH};

/// Built-in kinds never spawn in legacy feature paths (they keep their own
/// two-level delegation rule or none at all).
const MAX_KIND_DEPTH: u32 = MAX_SPAWN_DEPTH;
use crate::infra::db::Db;
use crate::llm::client::ChatClient;

/// The session's bound project folder (None when unbound / unreadable).
fn session_workspace(handle: &tauri::AppHandle, session_id: &str) -> Option<std::path::PathBuf> {
    let db = handle.state::<Db>();
    let conn = db.conn.lock().ok()?;
    crate::agent::core::workspace_of_conn(&conn, session_id)
}


/// 派发后台子代理时保存上下文快照（最近 8 条完成消息，逐条截断）。
fn save_dispatch_checkpoint(
    handle: &tauri::AppHandle,
    session_id: &str,
    checkpoint_id: &str,
    role: &str,
    task: &str,
) {
    let db = handle.state::<Db>();
    let Ok(conn) = db.conn.lock() else {
        return;
    };
    let Ok(mut statement) = conn.prepare(
        "SELECT role, content FROM (
             SELECT role, content, created_at FROM chat_messages
             WHERE chat_session_id = ?1 AND status = 'completed'
             ORDER BY created_at DESC LIMIT 8
         ) ORDER BY created_at ASC",
    ) else {
        return;
    };
    let context = statement
        .query_map(rusqlite::params![session_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map(|rows| {
            rows.flatten()
                .map(|(role, content)| {
                    let head: String = content.chars().take(600).collect();
                    format!("[{role}] {head}")
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let _ = crate::repositories::checkpoint::create_conn(
        &conn,
        checkpoint_id,
        session_id,
        checkpoint_id,
        role,
        task,
        &context,
        now,
    );
}

/// Progress hook: (role, step_no, action, detail).
pub(crate) type StepHook = dyn Fn(&str, u32, &str, &str) + Send + Sync + 'static;

fn noop_hook() -> Arc<StepHook> {
    Arc::new(|_role: &str, _step: u32, _action: &str, _detail: &str| {})
}

/// Build the spawn channel installed on a run's ToolContext.
///
/// `depth` is the *caller's* depth; children run at depth + 1. The hook is
/// used to stream a foreground child's tool rounds to the UI.
pub(crate) fn spawn_channel(
    handle: tauri::AppHandle,
    client: ChatClient,
    embed: Option<crate::llm::embeddings::EmbedClient>,
    session_id: String,
    _depth: u32,
    hook: Arc<StepHook>,
) -> Arc<SpawnFn> {
    let closure: Box<SpawnFn> = Box::new(move |request: SpawnRequest| {
        let role = request.role.clone();
        let profile = AgentProfile::worker(
            &request.role,
            &request.instructions,
            request.tools.as_deref(),
            request.max_steps,
            request.depth + 1,
        );
        if request.background {
            // 后台任务：默认 600s；显式传 0 表示不限（长任务）。
            let mut budget = crate::agent::harness::tasks::TaskBudget::default();
            if let Some(secs) = request.max_runtime_secs {
                budget.deadline_secs = secs;
            }
            let task_id = crate::agent::harness::tasks::spawn_profile_task(
                handle.clone(),
                profile,
                request.task.clone(),
                session_id.clone(),
                budget,
            )?;
            // 检查点：记录派发时刻的对话上下文快照，供主代理在回合结束后
            // 重新加载并协调（子代理继续跑长任务，不被对话/回合结束打断）。
            save_dispatch_checkpoint(&handle, &session_id, &task_id, &role, &request.task);
            return Ok(SpawnOutcome {
                agent_id: task_id.clone(),
                role,
                answer: String::new(),
                sub_steps: Vec::new(),
                background: true,
                checkpoint_id: Some(task_id),
            });
        }
        let role_for_hook = role.clone();
        let mut on_child_step = |step_no: u32, action: &str, query: &str| {
            hook(&role_for_hook, step_no, action, query);
        };
        let (answer, sub_steps, _usage) = run_profile_agent(
            &handle,
            &client,
            embed.as_ref(),
            &session_id,
            &profile,
            &request.task,
            &mut on_child_step,
            &request.parent_id,
        )?;
        Ok(SpawnOutcome {
            agent_id: format!("sub-{}", &crate::infra::db::local_id()[..8]),
            role,
            answer,
            sub_steps,
            background: false,
            checkpoint_id: None,
        })
    });
    Arc::from(closure)
}

/// Run one worker profile to completion (blocking; callers own the thread).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_profile_agent(
    handle: &tauri::AppHandle,
    client: &ChatClient,
    embed: Option<&crate::llm::embeddings::EmbedClient>,
    session_id: &str,
    profile: &AgentProfile,
    task: &str,
    on_child_step: &mut dyn FnMut(u32, &str, &str),
    parent_id: &str,
) -> Result<(String, Vec<SubStep>, Option<crate::llm::client::TokenUsage>), String> {
    let db = handle.state::<Db>();
    let spawn = if profile.can_spawn() {
        Some(spawn_channel(
            handle.clone(),
            client.clone(),
            embed.cloned(),
            session_id.to_string(),
            profile.depth,
            noop_hook(),
        ))
    } else {
        None
    };
    let workspace = session_workspace(handle, session_id);
    // 每个子代理一个 run id（前端团队树用它做父子关系）。
    let run_id = super::live_agents::unique_id(&profile.name);
    let ctx = ToolContext {
        db: db.inner().clone(),
        embed_client: embed.cloned().map(Arc::new),
        chat_client: Some(Arc::new(client.clone())),
        session_id: session_id.to_string(),
        agent: AgentKind::Core,
        agent_label: profile.name.clone(),
        run_id: run_id.clone(),
        agent_dir: "worker".to_string(),
        intensity: 2.0,
        spawn,
        spawn_depth: profile.depth,
        workspace,
    };

    // 运行中面板：每个子代理一条记录（自己的 DAG 也在其中）。
    super::live_agents::start(
        session_id,
        &run_id,
        &profile.name,
        "worker",
        profile.depth,
        parent_id,
        task,
    );
    let session_for_step = session_id.to_string();
    let run_for_step = run_id.clone();
    let mut on_step_tracked = move |info: crate::agent::harness::StepInfo<'_>| {
        let (step, action, query) = (info.step, info.action, info.query);
        super::live_agents::set_step(&session_for_step, &run_for_step, step, action);
        on_child_step(step, action, query);
    };
    let session_for_plan = session_id.to_string();
    let run_for_plan = run_id.clone();
    let on_plan = move |snapshot: &super::PlanSnapshot| {
        super::live_agents::set_plan(&session_for_plan, &run_for_plan, snapshot);
    };

    let mut noop_delta = |_: &str| {};
    let stop_session = session_id.to_string();
    let stop_run = run_id.clone();
    let should_stop = move || super::live_agents::is_cancelled(&stop_session, &stop_run);
    let mail_session = session_id.to_string();
    let mail_run = run_id.clone();
    let mailbox = move || super::live_agents::drain_messages(&mail_session, &mail_run);

    let mut callbacks = ReactCallbacks {
        on_step: &mut on_step_tracked,
        on_delta: &mut noop_delta,
        should_stop: Some(&should_stop),
        on_plan: Some(&on_plan),
        on_interact: None,
        on_reasoning: None,
        mailbox: Some(&mailbox),
        step_budget: None,
    };

    let outcome = super::live_agents::with_current(&run_id, || {
        react_loop(
            client,
            &ctx,
            AgentKind::Core,
            Some(profile),
            &[], // workers start fresh; the task brief is self-contained
            task,
            profile.depth,
            &mut callbacks,
        )
    });
    super::live_agents::finish(session_id, &run_id, outcome.is_ok());
    match &outcome {
        Ok(_) => harness().lifecycle.record_success(&profile.name, session_id),
        Err(_) => harness().lifecycle.record_failure(&profile.name, session_id),
    }
    outcome.map(|result| (result.answer, result.sub_steps, result.usage))
}


/// Run a built-in kind once (legacy feature paths such as the research
/// workbench). Workers spawned by it still go through the generic channel when
/// the kind allows spawning.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_kind_agent(
    kind: AgentKind,
    handle: &tauri::AppHandle,
    client: &ChatClient,
    embed: Option<&crate::llm::embeddings::EmbedClient>,
    session_id: &str,
    question: &str,
    on_step: &mut dyn FnMut(crate::agent::harness::StepInfo<'_>),
) -> Result<(String, Vec<SubStep>, Option<crate::llm::client::TokenUsage>), String> {
    let db = handle.state::<Db>();
    let ctx = ToolContext {
        db: db.inner().clone(),
        embed_client: embed.cloned().map(Arc::new),
        chat_client: Some(Arc::new(client.clone())),
        session_id: session_id.to_string(),
        agent: kind,
        agent_label: kind.name().to_string(),
        run_id: kind.name().to_string(),
        agent_dir: crate::agent::prompts::agent_dir(kind).to_string(),
        intensity: 2.0,
        spawn: None,
        spawn_depth: MAX_KIND_DEPTH,
        workspace: session_workspace(handle, session_id),
    };
    let mut noop_delta = |_: &str| {};
    let mut callbacks = ReactCallbacks {
        on_step,
        on_delta: &mut noop_delta,
        should_stop: None,
        on_plan: None,
        on_interact: None,
        on_reasoning: None,
        mailbox: None,
        step_budget: None,
    };
    let outcome = react_loop(client, &ctx, kind, None, &[], question, 0, &mut callbacks);
    match &outcome {
        Ok(_) => harness().lifecycle.record_success(kind.name(), session_id),
        Err(_) => harness().lifecycle.record_failure(kind.name(), session_id),
    }
    outcome.map(|result| (result.answer, result.sub_steps, result.usage))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::profile::MAX_SPAWN_DEPTH;

    #[test]
    fn depth_cap_is_structural() {
        let child = AgentProfile::worker("w", "", None, None, 1);
        assert!(child.can_spawn());
        let grandchild = AgentProfile::worker("g", "", None, None, MAX_SPAWN_DEPTH);
        assert!(!grandchild.can_spawn());
    }
}
