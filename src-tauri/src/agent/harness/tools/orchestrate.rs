//! Orchestration tools (v2): the lead agent mints workers, fans out a team,
//! and supervises the ones that run in the background.
//!
//! Replaces the v1 `delegate_to_agent` (fixed specialist roster) and
//! `create_agent`/`list_agents` (user-defined agents) tools. A spawn request
//! is fully self-describing: role name, working instructions, tool allow-list,
//! step budget and whether it runs detached.

use serde_json::{json, Value};

use super::common::spec;
use super::super::registry::{
    require_string_arg, LocalTool, SpawnOutcome, SpawnRequest, ToolContext, ToolOutput, ToolSpec,
};
use crate::agent::profile::{self, MAX_TEAM_MEMBERS};

fn parse_profile_args(value: &Value) -> Result<(String, String, Option<Vec<String>>, Option<usize>, Option<String>), String> {
    let role = value
        .get("role")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let task = value
        .get("task")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if task.is_empty() {
        return Err("task 不能为空：子代理看不到对话历史，任务书必须自包含".to_string());
    }
    let preset_name = value
        .get("role_preset")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let instructions = value
        .get("instructions")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let tools = value.get("tools").and_then(|v| v.as_array()).map(|list| {
        list.iter()
            .filter_map(|item| item.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<String>>()
    });
    let max_steps = value
        .get("max_steps")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let role = if role.is_empty() {
        preset_name.clone().unwrap_or_else(|| "worker".to_string())
    } else {
        role
    };
    Ok((role, instructions, tools, max_steps, preset_name))
}

/// Resolve a request into the concrete profile a run will use.
fn resolve_request(
    role: &str,
    instructions: &str,
    tools: Option<Vec<String>>,
    max_steps: Option<usize>,
    preset_name: Option<String>,
    task: String,
    background: bool,
    depth: u32,
    max_runtime_secs: Option<u64>,
) -> SpawnRequest {
    // A preset provides both the working instructions and a tool baseline;
    // explicit arguments win over the preset.
    let preset = preset_name.as_deref().and_then(profile::preset);
    let instructions = if !instructions.is_empty() {
        instructions.to_string()
    } else {
        preset.map(|p| p.instructions.to_string()).unwrap_or_default()
    };
    let tools = tools.or_else(|| {
        preset.map(|p| p.tools.iter().map(|t| (*t).to_string()).collect::<Vec<String>>())
    });
    SpawnRequest {
        role: role.to_string(),
        instructions,
        task,
        tools,
        max_steps,
        background,
        depth,
        parent_id: String::new(),
        max_runtime_secs,
    }
}

fn format_outcome(outcome: &SpawnOutcome) -> String {
    if outcome.background {
        format!(
            "已派生后台代理 [{} · {}]（id: {} · 检查点 checkpoint_id: {}）。它会在后台继续跑；先推进别的活，稍后用 agent_status / agent_result 查看结果，或 checkpoint_get(checkpoint_id) 取回「派发时的上下文 + 子代理结果」继续协调。本轮结束/用户继续对话都不会中断它。",
            outcome.role,
            outcome.agent_id,
            outcome.agent_id,
            outcome.checkpoint_id.as_deref().unwrap_or(&outcome.agent_id)
        )
    } else {
        let answer = if outcome.answer.trim().is_empty() {
            "（子代理未产出内容）"
        } else {
            outcome.answer.trim()
        };
        format!("【{}】\n{}", outcome.role, answer)
    }
}

pub(crate) struct SpawnAgentTool;

impl LocalTool for SpawnAgentTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_SPAWN_AGENT
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let spawn = ctx
            .spawn
            .as_deref()
            .ok_or("派生通道不存在：只有主 Agent（或未到深度上限的子代理）可以派生新代理")?;
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let (role, instructions, tools, max_steps, preset_name) = parse_profile_args(&value)?;
        let request = resolve_request(
            &role,
            &instructions,
            tools,
            max_steps,
            preset_name,
            value
                .get("task")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .trim()
                .to_string(),
            value.get("background").and_then(|v| v.as_bool()) == Some(true),
            ctx.spawn_depth,
            value.get("max_runtime_secs").and_then(|v| v.as_u64()),
        );
        let mut request = request;
        request.parent_id = ctx.run_id.clone();
        let outcome = spawn(request)?;
        Ok(ToolOutput {
            content: format_outcome(&outcome),
            hits: Vec::new(),
            sub_steps: outcome.sub_steps,
            images: Vec::new(),
        })
    }
}

static SPEC_SPAWN_AGENT: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "spawn_agent",
        "派生一个子代理去完成自包含的子任务。子代理看不到对话历史，所以 task 必须写清背景/输入/输出/验收标准。\
         role 是角色名（如 researcher、deck-writer）；instructions 是它的工作方式；role_preset 可用内置角色（见 list_agent_roles）；\
         tools 可缩小它的工具范围；background=true 时立刻返回并在后台继续跑（用 agent_status/agent_result 查看）。\
         适合：检索取证、写文件产物（Word/PPT/Markdown）、写代码、复核挑错、数据整理。",
        json!({
            "type": "object",
            "required": ["task"],
            "properties": {
                "role": { "type": "string", "description": "角色名，2-20 字符，如 researcher / deck-writer / critic" },
                "task": { "type": "string", "description": "自包含任务书：背景 + 输入 + 输出格式 + 验收标准" },
                "instructions": { "type": "string", "description": "角色工作方式（语气、取舍、纪律、输出格式）" },
                "role_preset": { "type": "string", "description": "内置角色：researcher / writer / critic / coder / analyst" },
                "tools": { "type": "array", "items": { "type": "string" }, "description": "允许使用的工具名（可省略；省略时用默认工作集或预设工具集）" },
                "max_steps": { "type": "integer", "description": "最大步数（2-30，默认 12）" },
                "background": { "type": "boolean", "description": "true = 后台执行（后台任务），立即返回 agent id 与检查点" },
                "max_runtime_secs": { "type": "integer", "description": "后台任务最长运行秒数；0 = 不限（默认 600）" }
            }
        }),
    )
});

pub(crate) struct SpawnTeamTool;

impl LocalTool for SpawnTeamTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_SPAWN_TEAM
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let spawn = ctx
            .spawn
            .as_deref()
            .ok_or("派生通道不存在：只有主 Agent 可以组建团队")?;
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let members = value
            .get("members")
            .and_then(|v| v.as_array())
            .ok_or("members 不能为空：需要至少一个成员 {role, task}")?;
        if members.is_empty() {
            return Err("members 不能为空".to_string());
        }
        if members.len() > MAX_TEAM_MEMBERS {
            return Err(format!(
                "一次最多组建 {} 个成员的团队（收到 {} 个）：拆成两批，或合并相近的分工",
                MAX_TEAM_MEMBERS,
                members.len()
            ));
        }
        let mut requests = Vec::with_capacity(members.len());
        for member in members {
            if !member.is_object() {
                return Err("members 的每一项都必须是 {role, task} 对象".to_string());
            }
            let (role, instructions, tools, max_steps, preset_name) = parse_profile_args(member)?;
            requests.push(resolve_request(
                &role,
                &instructions,
                tools,
                max_steps,
                preset_name,
                member
                    .get("task")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
                false,
                ctx.spawn_depth,
                None,
            ));
        }

        let total = requests.len();
        // Fan out: every member runs on its own thread, results are joined in
        // request order so the digest stays readable.
        let results: Vec<Result<SpawnOutcome, String>> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(requests.len());
            for request in requests {
                let spawn_ref = &*spawn;
                handles.push(scope.spawn(move || spawn_ref(request)));
            }
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err("团队成员线程异常退出".to_string()))
                })
                .collect()
        });

        let mut content = String::from("# 团队执行结果\n");
        let mut sub_steps = Vec::new();
        let mut ok = 0usize;
        for (index, result) in results.into_iter().enumerate() {
            match result {
                Ok(outcome) => {
                    ok += 1;
                    sub_steps.extend(outcome.sub_steps);
                    let answer = if outcome.answer.trim().is_empty() {
                        "（无输出）".to_string()
                    } else {
                        outcome.answer.trim().to_string()
                    };
                    content.push_str(&format!(
                        "\n## {}. {}（{}）\n{}\n",
                        index + 1,
                        outcome.role,
                        outcome.agent_id,
                        answer
                    ));
                }
                Err(err) => {
                    content.push_str(&format!("\n## {}. 失败\n{}\n", index + 1, err));
                }
            }
        }
        content.push_str(&format!(
            "\n---\n汇总：{}/{} 个成员完成。把分歧写清楚，再交给用户。",
            ok, total
        ));
        Ok(ToolOutput {
            content,
            hits: Vec::new(),
            sub_steps,
            images: Vec::new(),
        })
    }
}

static SPEC_SPAWN_TEAM: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "spawn_team",
        "并发组建一个小团队（最多 4 人）同时执行互不依赖的子任务，例如「三个角度分头检索」「一人写初稿一人查资料」。\
         每个成员都是独立子代理，看不到彼此的输出；你是唯一汇合点。分工时必须明确谁写哪个文件/哪几页，避免互相覆盖。\
         返回按成员分节的结果汇总，失败成员会单独标注。",
        json!({
            "type": "object",
            "required": ["members"],
            "properties": {
                "members": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 4,
                    "items": {
                        "type": "object",
                        "required": ["task"],
                        "properties": {
                            "role": { "type": "string" },
                            "task": { "type": "string", "description": "自包含任务书" },
                            "instructions": { "type": "string" },
                            "role_preset": { "type": "string" },
                            "tools": { "type": "array", "items": { "type": "string" } },
                            "max_steps": { "type": "integer" }
                        }
                    }
                }
            }
        }),
    )
});

// ---------------------------------------------------------------------------
// Background-agent supervision
// ---------------------------------------------------------------------------

pub(crate) struct AgentStatusTool;

impl LocalTool for AgentStatusTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_AGENT_STATUS
    }

    fn execute(&self, _ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let task_id = value_field(arguments, "agent_id");
        let views = match task_id {
            Some(id) => crate::agent::harness::tasks::view(&id)?.into_iter().collect::<Vec<_>>(),
            None => crate::agent::harness::tasks::list_views(),
        };
        if views.is_empty() {
            return Ok(ToolOutput::text("当前没有后台代理在跑。"));
        }
        let mut lines = vec!["# 代理状态".to_string()];
        for view in views {
            lines.push(format!(
                "- {} · {} · {}s · {}/{} 步{}",
                view.agent,
                view.status,
                view.elapsed_secs,
                view.steps_done,
                view.max_steps,
                view.result
                    .as_deref()
                    .map(|r| format!(" · 结果摘要：{}", preview(r, 80)))
                    .unwrap_or_default()
            ));
        }
        Ok(ToolOutput::text(lines.join("\n")))
    }
}

static SPEC_AGENT_STATUS: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "agent_status",
        "查看后台代理的运行状态（角色/状态/耗时/步数/结果摘要）。不传 agent_id 时列出全部；只读，不会打断它们。",
        json!({
            "type": "object",
            "properties": {
                "agent_id": { "type": "string", "description": "可选，指定某个后台代理" }
            }
        }),
    )
});

pub(crate) struct AgentResultTool;

impl LocalTool for AgentResultTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_AGENT_RESULT
    }

    fn execute(&self, _ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let agent_id = require_string_arg(arguments, "agent_id")?;
        let view = crate::agent::harness::tasks::view(&agent_id)?
            .ok_or_else(|| format!("没有找到代理：{agent_id}"))?;
        let body = match (view.result.as_deref(), view.error.as_deref()) {
            (Some(result), _) => result.to_string(),
            (None, Some(error)) => format!("（执行失败）{error}"),
            (None, None) => "（还在跑，还没有结果）".to_string(),
        };
        Ok(ToolOutput::text(format!(
            "代理 {} · {} · 用时 {}s\n\n{}",
            view.agent, view.status, view.elapsed_secs, body
        )))
    }
}

static SPEC_AGENT_RESULT: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "agent_result",
        "取回某个后台代理的完整结果（跑完的给最终结论，没跑完的说明还在进行）。",
        json!({
            "type": "object",
            "required": ["agent_id"],
            "properties": { "agent_id": { "type": "string" } }
        }),
    )
});

pub(crate) struct AgentMessageTool;

impl LocalTool for AgentMessageTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_AGENT_MESSAGE
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let agent_id = require_string_arg(arguments, "agent_id")?;
        let message = require_string_arg(arguments, "message")?;
        let from = crate::agent::harness::live_agents::current_id()
            .unwrap_or_else(|| ctx.agent_label.clone());
        if crate::agent::harness::live_agents::send_message(
            &ctx.session_id,
            &agent_id,
            &from,
            &message,
        ) {
            return Ok(ToolOutput::text(format!(
                "已把消息发给 {agent_id}（来自 {from}），它会在下一步开始前读到。"
            )));
        }
        crate::agent::harness::tasks::inject(&agent_id, &message)?;
        Ok(ToolOutput::text(format!(
            "已把消息投递给 {agent_id}，它会在下一步开始前读到。"
        )))
    }
}

static SPEC_AGENT_MESSAGE: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "agent_message",
        "给正在跑的后台代理追加指令（补充材料、收窄范围、纠正方向）。它会在下一步边界读到，不会打断当前工具调用。",
        json!({
            "type": "object",
            "required": ["agent_id", "message"],
            "properties": {
                "agent_id": { "type": "string" },
                "message": { "type": "string" }
            }
        }),
    )
});

pub(crate) struct AgentStopTool;

impl LocalTool for AgentStopTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_AGENT_STOP
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let agent_id = require_string_arg(arguments, "agent_id")?;
        let live: Vec<String> = crate::agent::harness::live_agents::list(&ctx.session_id)
            .into_iter()
            .map(|agent| agent.id)
            .collect();
        if live.contains(&agent_id) {
            crate::agent::harness::live_agents::cancel(&ctx.session_id, &agent_id);
            return Ok(ToolOutput::text(format!(
                "已撤销 {agent_id}：它会在下一步边界停止并交回已有产出。"
            )));
        }
        crate::agent::harness::tasks::stop(&agent_id)?;
        Ok(ToolOutput::text(format!("已请求停止 {agent_id}。")))
    }
}

static SPEC_AGENT_STOP: std::sync::LazyLock< ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "agent_stop",
        "停止一个后台代理（方向错了、用户改需求、或预算要留给更要紧的事）。",
        json!({
            "type": "object",
            "required": ["agent_id"],
            "properties": { "agent_id": { "type": "string" } }
        }),
    )
});

pub(crate) struct ListAgentRolesTool;

impl LocalTool for ListAgentRolesTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_LIST_AGENT_ROLES
    }

    fn execute(&self, _ctx: &ToolContext, _arguments: &str) -> Result<ToolOutput, String> {
        let mut out = String::from("# 内置角色（role_preset）\n");
        out.push_str(&profile::presets_catalogue());
        out.push_str("\n\n# 可用的工具名（tools 参数从这里选）\n");
        let mut names = crate::agent::harness::harness().tool_names();
        names.sort_unstable();
        for name in names {
            out.push_str(&format!("- {name}\n"));
        }
        Ok(ToolOutput::text(out))
    }
}

static SPEC_LIST_AGENT_ROLES: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "list_agent_roles",
        "列出内置角色预设与全部可用工具名：派生代理前不确定该给什么 role/tools 时先查一次。",
        json!({ "type": "object", "properties": {} }),
    )
});

fn value_field(arguments: &str, name: &str) -> Option<String> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    value
        .get(name)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn preview(text: &str, cap: usize) -> String {
    let flat = text.replace('\n', " ");
    let clipped: String = flat.chars().take(cap).collect();
    if flat.chars().count() > cap {
        format!("{clipped}…")
    } else {
        clipped
    }
}
