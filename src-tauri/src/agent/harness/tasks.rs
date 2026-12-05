//! Long-lived agent tasks (v2): every background agent the lead spawns lands
//! here. Agents that run detached own a budget, accept injected messages at
//! ReAct step boundaries (trap semantics), and deposit their outcome onto the
//! session blackboard. The lead spawns/steers/stops them; workers never talk
//! to each other directly.
//!
//! v1 exposed these as user-created tasks (`agent_task_spawn` from a modal).
//! v2 makes them agent-created: only `spawn_agent(background=true)` starts one;
//! the UI is a read-only board.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::Manager;

use crate::agent::agents::AgentKind;
use crate::agent::profile::AgentProfile;
use crate::infra::db::Db;

/// The session's bound project folder (None when unbound / unreadable).
fn session_workspace(handle: &tauri::AppHandle, session_id: &str) -> Option<std::path::PathBuf> {
    let db = handle.state::<Db>();
    let conn = db.conn.lock().ok()?;
    crate::agent::core::workspace_of_conn(&conn, session_id)
}


/// Hard caps a task runs under — the LLM decides *when* to stop, the runtime
/// enforces *that* it stops (belt and braces).
#[derive(Debug, Clone, Copy)]
pub(crate) struct TaskBudget {
    pub max_steps: usize,
    pub deadline_secs: u64,
    pub max_tool_calls: u32,
}

impl Default for TaskBudget {
    fn default() -> Self {
        Self {
            max_steps: 16,
            deadline_secs: 600,
            max_tool_calls: 40,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskStatus {
    Running,
    Done,
    Failed,
    Cancelled,
    BudgetExhausted,
}

impl TaskStatus {
    fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Running => "running",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
            TaskStatus::Cancelled => "cancelled",
            TaskStatus::BudgetExhausted => "budget_exhausted",
        }
    }
}

struct TaskEntry {
    profile: AgentProfile,
    description: String,
    /// Blackboard / transcript the outcome deposits into.
    session_id: String,
    status: TaskStatus,
    result: Option<String>,
    error: Option<String>,
    tool_calls: u32,
    steps_done: u32,
    cancel: Arc<AtomicBool>,
    mailbox: Arc<Mutex<Vec<String>>>,
    /// Latest plan snapshot (from the plan tool) for the status panel.
    plan: Arc<Mutex<Option<crate::agent::harness::PlanSnapshot>>>,
    started_at: Instant,
    budget: TaskBudget,
    /// Token usage reported by the task's own ReAct run (None = unmetered).
    usage: Option<crate::llm::client::TokenUsage>,
}

static TASKS: OnceLock<Mutex<HashMap<String, TaskEntry>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<String, TaskEntry>> {
    TASKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// UI-facing snapshot of one task.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    pub task_id: String,
    /// Role name of the spawned agent (v1: the specialist kind).
    pub agent: String,
    pub description: String,
    pub session_id: String,
    pub status: String,
    pub result: Option<String>,
    pub error: Option<String>,
    pub tool_calls: u32,
    pub steps_done: u32,
    /// Latest plan snapshot from the plan tool (None = no plan yet).
    pub plan: Option<crate::agent::harness::PlanSnapshot>,
    /// Seconds since spawn (running tasks keep counting).
    pub elapsed_secs: u64,
    /// The budget the task runs under.
    pub max_steps: usize,
    pub deadline_secs: u64,
    pub max_tool_calls: u32,
    /// Token usage reported by the task's own ReAct run.
    pub usage: Option<crate::llm::client::TokenUsage>,
}

fn finalize(
    task_id: &str,
    status: TaskStatus,
    result: Option<String>,
    error: Option<String>,
    steps_done: u32,
    usage: Option<crate::llm::client::TokenUsage>,
) {
    let mut registry = registry().lock().expect("task registry poisoned");
    let session = registry.get(task_id).map(|entry| entry.session_id.clone());
    if let Some(entry) = registry.get_mut(task_id) {
        entry.status = status;
        entry.result = result;
        entry.error = error;
        entry.steps_done = steps_done;
        entry.usage = usage;
    }
    if let Some(session) = session {
        let ok = matches!(status, TaskStatus::Done);
        crate::agent::harness::live_agents::finish(&session, task_id, ok);
    }
    // 任务结束（完成 / 失败 / 取消）即从运行时面板移除。
    crate::agent::harness::runtime_units::finish(task_id);
}

/// Spawn one background agent. Returns the task id immediately; the outcome
/// lands on the session blackboard and in `agent_task_get`.
pub(crate) fn spawn_profile_task(
    app: tauri::AppHandle,
    profile: AgentProfile,
    description: String,
    session_id: String,
    budget: TaskBudget,
) -> Result<String, String> {
    {
        let db = app.state::<Db>();
        let conn = db
            .conn
            .lock()
            .map_err(|err| format!("failed to acquire database lock: {err}"))?;
        crate::llm::client::chat_client_from_conn(&conn)?
            .ok_or_else(|| "未配置任何对话模型，请先在「API 设置」中填写提供方密钥".to_string())?;
    }

    let task_id = format!("agent-{}", &crate::infra::db::local_id()[..8]);
    // 登记用的展示名（profile 随后被 move 进 TaskEntry）。
    let unit_label = format!("{} · {}", profile.name, description);
    let entry = TaskEntry {
        profile,
        description: description.clone(),
        session_id: session_id.clone(),
        status: TaskStatus::Running,
        result: None,
        error: None,
        tool_calls: 0,
        steps_done: 0,
        cancel: Arc::new(AtomicBool::new(false)),
        mailbox: Arc::new(Mutex::new(Vec::new())),
        plan: Arc::new(Mutex::new(None)),
        started_at: Instant::now(),
        budget,
        usage: None,
    };
    crate::agent::harness::live_agents::start(
        &session_id,
        &task_id,
        &entry.profile.name,
        "worker",
        entry.profile.depth,
        &crate::agent::harness::live_agents::current_id().unwrap_or_default(),
        &description,
    );
    registry()
        .lock()
        .expect("task registry poisoned")
        .insert(task_id.clone(), entry);
    // 注意：后台 Agent 属于「团队」，不再登记为「后台任务」进程单元。
    // 「后台任务」只放 run_background 启动的进程（脚本 / 项目服务）。
    let _ = unit_label;

    let runner_task_id = task_id.clone();
    let runner_session = session_id;
    let runner_handle = app;
    std::thread::spawn(move || {
        run_task(
            runner_task_id,
            runner_handle,
            runner_session,
            description,
            budget,
        );
    });
    Ok(task_id)
}

fn run_task(
    task_id: String,
    handle: tauri::AppHandle,
    session_id: String,
    description: String,
    budget: TaskBudget,
) {
    let (profile, cancel, mailbox, plan_slot, tool_counter) = {
        let registry = registry().lock().expect("task registry poisoned");
        let Some(entry) = registry.get(&task_id) else {
            return;
        };
        (
            entry.profile.clone(),
            entry.cancel.clone(),
            entry.mailbox.clone(),
            entry.plan.clone(),
            Arc::new(AtomicU32::new(0)),
        )
    };

    let outcome = (|| -> Result<crate::agent::harness::ReactOutcome, String> {
        let db = handle.state::<Db>();
        let (chat_client, embed_client) = {
            let conn = db
                .conn
                .lock()
                .map_err(|err| format!("failed to acquire database lock: {err}"))?;
            (
                crate::llm::client::chat_client_from_conn(&conn)?
                    .ok_or_else(|| "未配置任何对话模型".to_string())?,
                crate::llm::embeddings::embed_client_from_conn_opt(&conn)?,
            )
        };
        let spawn = if profile.can_spawn() {
            Some(crate::agent::harness::spawn_channel(
                handle.clone(),
                chat_client.clone(),
                embed_client.clone(),
                session_id.clone(),
                profile.depth,
                Arc::new(|_role: &str, _step: u32, _action: &str, _detail: &str| {}),
            ))
        } else {
            None
        };
        // Owned context: each tool call runs on its own thread (hard timeout),
        // so nothing may borrow this task's locals.
        let ctx = crate::agent::harness::ToolContext {
            db: db.inner().clone(),
            embed_client: embed_client.clone().map(Arc::new),
            chat_client: Some(Arc::new(chat_client.clone())),
            session_id: session_id.clone(),
            agent: AgentKind::Core,
            agent_label: profile.name.clone(),
            run_id: task_id.clone(),
            agent_dir: "worker".to_string(),
            intensity: 2.0,
            spawn,
            spawn_depth: profile.depth,
            workspace: session_workspace(&handle, &session_id),
        };

        // Budget enforcement lives in the probes: a crossed budget flips the
        // cancel latch and the loop wraps up with a forced final answer.
        let started = Instant::now();
        // deadline_secs = 0 表示不限时长（长任务）；其余按秒数截止。
        let deadline = (budget.deadline_secs > 0).then(|| Duration::from_secs(budget.deadline_secs));
        let counter = tool_counter.clone();
        let should_stop = move || {
            cancel.load(Ordering::Relaxed)
                || counter.load(Ordering::Relaxed) > budget.max_tool_calls
                || deadline.is_some_and(|limit| started.elapsed() > limit)
        };
        let counter_for_step = tool_counter.clone();
        let mut on_step = |info: crate::agent::harness::StepInfo<'_>| {
            let (_step_no, _action, _query) = (info.step, info.action, info.query);
            crate::agent::harness::live_agents::set_step(&session_id, &task_id, _step_no, _action);
            counter_for_step.fetch_add(1, Ordering::Relaxed);
        };
        let plan_slot_for_cb = plan_slot.clone();
        let plan_session = session_id.clone();
        let plan_task = task_id.clone();
        let on_plan = move |snapshot: &crate::agent::harness::PlanSnapshot| {
            crate::agent::harness::live_agents::set_plan(&plan_session, &plan_task, snapshot);
            *plan_slot_for_cb.lock().expect("plan slot poisoned") = Some(snapshot.clone());
        };
        let mut noop_delta = |_: &str| {};

        let drain_mailbox = move || {
            let mut guard = mailbox.lock().expect("task mailbox poisoned");
            std::mem::take(&mut *guard)
        };

        let mut callbacks = crate::agent::harness::ReactCallbacks {
            on_step: &mut on_step,
            on_delta: &mut noop_delta,
            should_stop: Some(&should_stop),
            on_plan: Some(&on_plan),
            // 后台任务没有用户可答：不拦截 ask_user（一旦模型误用会得到
            // 运行时的「由运行时处理」错误文本，任务继续）。
            on_interact: None,
            on_reasoning: None,
            mailbox: Some(&drain_mailbox),
            step_budget: Some(budget.max_steps),
        };
        crate::agent::harness::react_loop(
            &chat_client,
            &ctx,
            AgentKind::Core,
            Some(&profile),
            &[],
            &description,
            profile.depth,
            &mut callbacks,
        )
    })();

    // Steps done for the record (the loop ran to completion or was cut).
    let steps_done = tool_counter.load(Ordering::Relaxed);
    match outcome {
        Ok(result) => {
            let usage = result.usage;
            let answer = if result.answer.trim().is_empty() {
                "（任务被中断，无完整输出）".to_string()
            } else {
                result.answer
            };
            let status = if cancel_was_requested(&task_id) {
                TaskStatus::Cancelled
            } else if result.interrupted {
                TaskStatus::BudgetExhausted
            } else {
                TaskStatus::Done
            };
            {
                let db = handle.state::<Db>();
                let lock = db.conn.lock();
                if let Ok(conn) = lock {
                    if let Err(err) = crate::agent::harness::tools::record_session_finding(
                        &conn,
                        &session_id,
                        &profile.name,
                        &description,
                        &answer,
                    ) {
                        eprintln!("[TASKS] blackboard deposit failed: {err}");
                    }
                }
            }
            {
                let db = handle.state::<Db>();
                let lock = db.data_dir.lock();
                if let Ok(dir) = lock {
                    let root = dir.join("conversations").join(&session_id);
                    let _ = crate::infra::store::append_turn(
                        &root,
                        &profile.name,
                        "task",
                        &description,
                        &answer,
                        serde_json::json!({"task_id": task_id, "status": status.as_str()}),
                    );
                }
            }
            {
                let db = handle.state::<Db>();
                crate::repositories::checkpoint::finish(
                    &db,
                    &task_id,
                    &answer,
                    status.as_str(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| duration.as_secs() as i64)
                        .unwrap_or(0),
                );
            }
            finalize(&task_id, status, Some(answer), None, steps_done, usage);
        }
        Err(error) => {
            {
                let db = handle.state::<Db>();
                crate::repositories::checkpoint::finish(
                    &db,
                    &task_id,
                    &error,
                    "failed",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|duration| duration.as_secs() as i64)
                        .unwrap_or(0),
                );
            }
            finalize(
                &task_id,
                TaskStatus::Failed,
                None,
                Some(error.clone()),
                steps_done,
                None,
            );
            let db = handle.state::<Db>();
            let lock = db.data_dir.lock();
            if let Ok(dir) = lock {
                let root = dir.join("conversations").join(&session_id);
                let _ = crate::infra::store::append_error(
                    &root,
                    &session_id,
                    0,
                    &profile.name,
                    "runtime",
                    &error,
                    &error,
                );
            }
        }
    }
}

fn cancel_was_requested(task_id: &str) -> bool {
    registry()
        .lock()
        .expect("task registry poisoned")
        .get(task_id)
        .map(|entry| entry.cancel.load(Ordering::Relaxed))
        .unwrap_or(false)
}

/// Queue a steering/query message for a running task; processed at the next
/// ReAct step boundary.
pub(crate) fn inject_task_message(task_id: &str, message: &str) -> Result<(), String> {
    let registry = registry().lock().expect("task registry poisoned");
    let entry = registry
        .get(task_id)
        .ok_or_else(|| format!("任务不存在：{task_id}"))?;
    if entry.status != TaskStatus::Running {
        return Err(format!(
            "任务 {task_id} 已结束（{}），无法注入",
            entry.status.as_str()
        ));
    }
    entry
        .mailbox
        .lock()
        .expect("task mailbox poisoned")
        .push(message.trim().to_string());
    Ok(())
}

pub(crate) fn stop_task(task_id: &str) -> Result<(), String> {
    let registry = registry().lock().expect("task registry poisoned");
    let entry = registry
        .get(task_id)
        .ok_or_else(|| format!("任务不存在：{task_id}"))?;
    entry.cancel.store(true, Ordering::Relaxed);
    Ok(())
}

/// Tool-facing aliases: same registry, shorter names inside the harness.
pub(crate) fn inject(task_id: &str, message: &str) -> Result<(), String> {
    inject_task_message(task_id, message)
}

pub(crate) fn stop(task_id: &str) -> Result<(), String> {
    stop_task(task_id)
}

pub(crate) fn view(task_id: &str) -> Result<Option<TaskView>, String> {
    let registry = registry().lock().expect("task registry poisoned");
    Ok(registry.get(task_id).map(|entry| view_map(entry, task_id)))
}

pub(crate) fn list_views() -> Vec<TaskView> {
    let registry = registry().lock().expect("task registry poisoned");
    registry
        .iter()
        .map(|(task_id, entry)| view_map(entry, task_id))
        .collect()
}

fn view_map(entry: &TaskEntry, task_id: &str) -> TaskView {
    TaskView {
        task_id: task_id.to_string(),
        agent: entry.profile.name.clone(),
        description: entry.description.clone(),
        session_id: entry.session_id.clone(),
        status: entry.status.as_str().to_string(),
        result: entry.result.clone(),
        error: entry.error.clone(),
        tool_calls: entry.tool_calls,
        steps_done: entry.steps_done,
        plan: entry.plan.lock().expect("plan slot poisoned").clone(),
        elapsed_secs: entry.started_at.elapsed().as_secs(),
        max_steps: entry.budget.max_steps,
        deadline_secs: entry.budget.deadline_secs,
        max_tool_calls: entry.budget.max_tool_calls,
        usage: entry.usage,
    }
}

// ---------------------------------------------------------------------------
// Tauri commands (read-only board: spawning is agent-driven in v2)
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn agent_task_inject(task_id: String, message: String) -> Result<(), String> {
    inject_task_message(&task_id, &message)
}

#[tauri::command]
pub fn agent_task_stop(task_id: String) -> Result<(), String> {
    stop_task(&task_id)
}

#[tauri::command]
pub fn agent_task_get(task_id: String) -> Result<Option<TaskView>, String> {
    view(&task_id)
}

#[tauri::command]
pub fn agent_task_list() -> Result<Vec<TaskView>, String> {
    Ok(list_views())
}
