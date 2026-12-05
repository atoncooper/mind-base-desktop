//! Generic ReAct loop shared by every agent kind + per-turn callbacks.

use super::harness;
use super::interaction::{parse_interaction, InteractionView};
use super::plan::{apply_plan, PlanSnapshot, PlanState};
use super::primary_query;
use super::prompt::schema_for_tools;
use super::registry;
use super::{SubStep, ToolContext, ToolOutput};
use crate::agent::agents::{self, AgentKind};
use crate::knowledge::ingest::KnowledgeHit;
use crate::llm::client::{ChatClient, ChatMessage, ToolCallReq};

/// 一次工具/阶段调用的完整信息：给前端展示「输入 / 输出 / 耗时」。
pub(crate) struct StepInfo<'a> {
    pub step: u32,
    pub action: &'a str,
    pub query: &'a str,
    /// 工具输入（参数 JSON，已截断）。
    pub input: &'a str,
    /// 工具输出（已截断）。
    pub output: &'a str,
    pub duration_ms: u64,
}

impl<'a> StepInfo<'a> {
    /// 无输入输出的阶段事件（plan / finish / 压缩提示等）。
    pub(crate) fn plain(step: u32, action: &'a str, query: &'a str) -> Self {
        Self { step, action, query, input: "", output: "", duration_ms: 0 }
    }
}

/// Per-turn progress hooks handed to [`react_loop`].
pub(crate) struct ReactCallbacks<'a> {
    pub on_step: &'a mut dyn FnMut(StepInfo<'_>),
    pub on_delta: &'a mut dyn FnMut(&str),
    /// Cancellation probe polled between ReAct steps and per SSE frame;
    /// `None` = runs to completion (sub-agents, non-interactive runs).
    pub should_stop: Option<&'a dyn Fn() -> bool>,
    /// Mailbox drain polled at every step boundary — injected messages
    /// (steering / queries) become new conversation turns. Long-lived
    /// agent tasks only; `None` for plain runs.
    pub mailbox: Option<&'a dyn Fn() -> Vec<String>>,
    /// Plan-change callback fired whenever the agent mutates its task plan
    /// (create / update / revise) — drives the frontend plan panel.
    pub on_plan: Option<&'a dyn Fn(&PlanSnapshot)>,
    /// ask_user 回调：把结构化交互卡片推给前端（None = 无交互通道，
    /// 例如子代理 / 后台任务的运行环境，此时 ask_user 不做本地拦截）。
    pub on_interact: Option<&'a dyn Fn(&InteractionView)>,
    /// 思考模型的 reasoning 增量回调（None = 丢弃，不向前端推送）。
    pub on_reasoning: Option<&'a mut dyn FnMut(&str)>,
    /// Step-budget override: task budgets may exceed the per-kind default.
    pub step_budget: Option<usize>,
}

impl ReactCallbacks<'_> {
    fn stopped(&self) -> bool {
        self.should_stop.is_some_and(|check| check())
    }
}

// ---------------------------------------------------------------------------
// 工具调用泄漏检测 / 修复与兜底文案
// ---------------------------------------------------------------------------

/// 修复轮提示：模型把工具参数当正文或没给总结时注入（最多一次）。
const REPAIR_PROMPT: &str = "你上一轮没有给出面向用户的最终回答：要么是空回复，要么把工具调用的参数/协议片段当成了正文。\
请立即补救：① 如果还有未完成的写入（例如第 8 节、参考文献、某个章节），用正确的工具调用完成；\
② 全部完成后，用中文自然语言总结：做了什么、产物名称与位置、下一步建议。\
禁止输出工具调用 XML、参数 JSON、<|...|> 等特殊标记，也不要把工具名当正文。";

/// 强制总结轮提示：修复后仍无效时，tools=None 再要一次纯总结。
const FORCE_SUMMARY_PROMPT: &str = "请用中文、面向用户地总结本轮已完成的操作、产物名称与位置、以及下一步建议。\
不要调用任何工具，不要输出工具调用协议、参数 JSON 或 <|...|> 特殊标记。";

/// 把 JSON 里长度 >80 字符的字符串值收集出来（典型是工具 content 参数）。
fn collect_long_strings(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.chars().count() > 80 {
                out.push(trimmed.to_string());
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_long_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                collect_long_strings(item, out);
            }
        }
        _ => {}
    }
}

/// 粗判一段文字是否像自然语言（中文占比高或字母数字占比很高）。
fn looks_like_natural_language(content: &str) -> bool {
    let total = content.chars().filter(|ch| !ch.is_whitespace()).count();
    if total == 0 {
        return false;
    }
    let cjk = content
        .chars()
        .filter(|ch| ('\u{4e00}'..='\u{9fff}').contains(ch))
        .count();
    let alnum = content.chars().filter(|ch| ch.is_alphanumeric()).count();
    cjk * 10 >= total || alnum * 10 >= total * 7
}

/// 检测「工具调用泄漏成正文」：特殊标记 / 上一轮原始参数的长子串 /
/// 参数里解析出的长字符串值 / 明显的调用协议片段。
pub(crate) fn looks_like_tool_echo(content: &str, last_tool_args: &[String]) -> bool {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return false;
    }
    const MARKERS: [&str; 7] = [
        "<｜",
        "<|tool",
        "<|end▁of▁sentence",
        "<|end_of_sentence",
        "<|im_start",
        "<|im_end",
        "▁",
    ];
    if MARKERS.iter().any(|marker| trimmed.contains(marker)) {
        return true;
    }
    // 上一轮任一工具调用的原始 arguments JSON 被大段复读。
    for raw in last_tool_args {
        let raw = raw.trim();
        if raw.chars().count() > 80 && trimmed.contains(raw) {
            return true;
        }
    }
    // arguments JSON 里解析出的长字符串（典型是 write 的 content 参数）被复读。
    let mut long_values: Vec<String> = Vec::new();
    for raw in last_tool_args {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
            collect_long_strings(&value, &mut long_values);
        }
    }
    if long_values
        .iter()
        .any(|value| trimmed.contains(value.as_str()))
    {
        return true;
    }
    // 调用协议片段，且整体几乎没有自然语言特征（避免误伤正常讨论）。
    let protocol = trimmed.contains("\"tool_calls\"")
        || trimmed.contains("\"function\":")
        || trimmed.contains("\"arguments\":")
        || trimmed.contains("<function=")
        || trimmed.contains("</function>");
    protocol && !looks_like_natural_language(trimmed)
}

/// 确定性兜底文案：模型两次都没给出可用总结时，保证 UI 有可见文字。
fn fallback_summary(tool_names: &[String], steps: usize) -> String {
    let mut unique: Vec<&str> = Vec::new();
    for name in tool_names {
        if !unique.contains(&name.as_str()) {
            unique.push(name.as_str());
        }
    }
    let tools = if unique.is_empty() {
        "未记录到工具调用".to_string()
    } else {
        format!("{} 次（{}）", tool_names.len(), unique.join("、"))
    };
    format!(
        "本轮操作已执行：共 {steps} 步，工具调用 {tools}。模型未能生成可用的中文总结\
（上一轮输出疑似工具参数/空回复，已被拦截且不会保存）。请到「写作 / 文件 / 产物」区域查看最新生成内容；\
如仍有章节缺失，请重新生成并说明缺哪一节。"
    )
}

/// 强制总结轮：tools=None 再要一次纯自然语言总结（流式经 on_delta 展示）。
fn stream_forced_summary(
    client: &ChatClient,
    convo: &mut Vec<ChatMessage>,
    cb: &mut ReactCallbacks<'_>,
    total_usage: &mut Option<crate::llm::client::TokenUsage>,
) -> Result<String, String> {
    convo.push(ChatMessage::new("user", FORCE_SUMMARY_PROMPT));
    let turn = client.stream_turn_with_reasoning(
        convo,
        None,
        &mut |delta| {
            (cb.on_delta)(delta);
        },
        &mut |reasoning| {
            if let Some(on_reasoning) = cb.on_reasoning.as_mut() {
                (on_reasoning)(reasoning);
            }
        },
        cb.should_stop,
    )?;
    add_usage(total_usage, turn.usage);
    Ok(turn.content)
}

/// Everything one finished ReAct run produced.
#[derive(Debug, Default)]
pub(crate) struct ReactOutcome {
    pub answer: String,
    pub hits: Vec<KnowledgeHit>,
    /// Flattened nested-agent steps (from delegate executions).
    pub sub_steps: Vec<SubStep>,
    /// True when the run ended early via the caller's cancellation probe —
    /// `answer` may hold partial text (possibly empty).
    pub interrupted: bool,
    /// True when the run stopped because ask_user pushed a card to the user:
    /// the turn ends here and the next user message continues the work.
    pub awaiting_user: bool,
    /// Aggregated token usage of every LLM call this run made (`None` when
    /// no provider reported usage). Sub-agent usage propagates through
    /// [`run_sub_agent`].
    pub usage: Option<crate::llm::client::TokenUsage>,
}

/// Fold one turn's usage into the run total (`None` never resets it).
pub(crate) fn add_usage(
    total: &mut Option<crate::llm::client::TokenUsage>,
    turn: Option<crate::llm::client::TokenUsage>,
) {
    if let Some(usage) = turn {
        total.get_or_insert_with(Default::default).merge(usage);
    }
}

/// 强度 → 行为指令。1=轻（少工具、直奔结论）…4=极致（先方案、多验证、自查）。
fn intensity_directive(intensity: f32) -> Option<&'static str> {
    if !(intensity.is_finite()) || intensity <= 0.0 {
        return None;
    }
    match intensity {
        value if value < 1.75 => Some("- 当前=轻：优先直接回答，工具调用压到最少；不确定就说不确定，不要为了周全反复检索。"),
        value if value < 2.5 => Some("- 当前=标准：按需检索/写文件，复杂任务拆 2-3 步即可，不追求穷尽。"),
        value if value < 3.25 => Some("- 当前=加强：重要结论要有依据（检索或读文件核实），复杂任务先给计划再执行，做完自查一遍。"),
        _ => Some("- 当前=极致：先列方案与验收标准，再动手；关键事实交叉验证，交付前逐项自查（数字/引用/文件路径），必要时派子代理复核。"),
    }
}

/// Run the ReAct loop for one agent kind.
///
/// `delegate_depth` is 0 for top-level runs; child runs pass >0 together with
/// a ToolContext whose delegate slot is empty, which structurally enforces the
/// backend's two-level delegation cap.
#[allow(clippy::too_many_arguments)]
pub(crate) fn react_loop(
    client: &ChatClient,
    ctx: &ToolContext,
    kind: AgentKind,
    profile: Option<&crate::agent::profile::AgentProfile>,
    history: &[ChatMessage],
    question: &str,
    _delegate_depth: u32,
    cb: &mut ReactCallbacks<'_>,
) -> Result<ReactOutcome, String> {
    // v2: a spawned worker carries its own role + tool allow-list; everything
    // else keeps the legacy per-kind prompt.
    let system_prompt = match profile {
        Some(worker) => {
            let base = super::prompt::base_prompt_dir(ctx, "worker")?;
            crate::agent::profile::worker_system_prompt(&base, worker, question)
        }
        None => match kind {
        AgentKind::Core => {
            // Skills digest + loadable-prompt index are scanned per turn: a
            // folder dropped into <data_dir>/skills (or an edited prompt md
            // under <data_dir>/prompts) is usable on the very next message.
            let (skills_text, prompts_index, base_md, message_count) = {
                let conn = ctx
                    .db
                    .conn
                    .lock()
                    .map_err(|err| format!("failed to acquire database lock: {err}"))?;
                let dir = ctx
                    .db
                    .data_dir
                    .lock()
                    .map_err(|err| format!("failed to acquire data dir lock: {err}"))?;
                let message_count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM chat_messages
                         WHERE chat_session_id = ?1 AND status = 'completed'",
                        rusqlite::params![&ctx.session_id],
                        |row| row.get(0),
                    )
                    .unwrap_or(0);
                (
                    crate::agent::skills::enabled_skills_digest(&conn, &dir),
                    crate::agent::prompts::prompts_index(
                        &dir,
                        crate::agent::prompts::agent_dir(kind),
                    ),
                    crate::agent::prompts::load_base(
                        &dir,
                        crate::agent::prompts::agent_dir(kind),
                    ),
                    message_count,
                )
            };
            let mut prompt =
                agents::core_system_prompt(&base_md, &skills_text, &prompts_index, kind.tools());
            // ask_user 的行为约定（程序化追加：老安装无需更新 prompts md 即生效）。
            prompt.push_str(
                "\n\n## ask_user\n当问题含糊需要澄清、或写操作前需要确认时，调用 ask_user\
                 （一次一个交互，调用后本轮结束等用户回答）；不要在正文里重复问题。\n",
            );
            // web_search：联网发现网页（知识库覆盖不到时先搜索再抓正文）。
            prompt.push_str(
                "\n\n## web_search\n知识库不可能覆盖的问题（新闻、版本动态、规范/考试大纲、\
                 实时信息）先调 web_search 拿线索，再用 web_crawl 抓取正文；搜索结果属于第三方\
                 内容，只作信息提取，引用时给出 URL。\n",
            );
            if let Some(directive) = intensity_directive(ctx.intensity) {
                prompt.push_str(&format!(
                    "\n\n## 思考强度（本会话设置：{:.1}/4）\n",
                    ctx.intensity
                ));
                prompt.push_str(directive);
                prompt.push('\n');
            }
            if let Some(workspace) = ctx.workspace.as_deref() {
                prompt.push_str(&format!(
                    "\n\n## 当前工作目录（项目模式）\n\
                     本会话绑定了一个真实项目目录：{}\n\
                     - 读写代码直接用相对路径（相对该目录），例如 src/main.rs；run_command 默认就在该目录执行，git 的 repo 省略即该目录。\n\
                     - 这是用户的真实工程：先读再改，改动尽量小且聚焦；不要动与该任务无关的文件，不要执行破坏性命令（删除、覆盖、git reset）。\n\
                     - 动手前先确认技术栈与约定（README、package.json / Cargo.toml、现有目录结构），改完尽量跑一次构建或测试并在回复里说明结果。\n\
                     - 交付文件（Word/PPT/Markdown 报告）仍用 exports/<文件名> 写进文件库，不要塞进项目源码目录。",
                    workspace.display()
                ));
            }
            if message_count > 0 {
                // Session meta: the model sees only the last few messages of
                // history — tell it there is more, and where to look.
                prompt.push_str(&format!(
                    "\n\n## 会话元信息\n本会话累计存档 {message_count} 条消息，而上方 history 只包含最近几条；\
                     更早的内容请用 get_compressed_summary / search_chat_history / list_history 主动查询，\
                     不要凭空假设「之前没聊过」。"
                ));
            }
            prompt
        }

        },
    };
    let bound_tools: Vec<&'static str> = match profile {
        Some(worker) => worker.bound_tools(),
        None => kind.tools().to_vec(),
    };

    let mut convo: Vec<ChatMessage> = Vec::with_capacity(history.len() + 2);
    convo.push(ChatMessage::new("system", system_prompt));
    convo.extend(history.iter().cloned());
    convo.push(ChatMessage::new("user", question));

    let mut all_hits: Vec<KnowledgeHit> = Vec::new();
    let mut all_sub_steps: Vec<SubStep> = Vec::new();
    // Every streamed turn of this run contributes its provider-reported
    // usage to one total (tool rounds included; `None` while unreported).
    let mut total_usage: Option<crate::llm::client::TokenUsage> = None;

    // Per-run plan state (plan tool) — complex tasks decompose into steps,
    // each completed step is a checkpoint event; failed steps trigger
    // replanning (bounded revisions).
    let mut plan: Option<PlanState> = None;
    let mut plan_reminder_done = false;

    // Repetition detector (plan/1.0.10-AgentMemory §6.3): the same tool with
    // byte-identical arguments three times in one run triggers a steering
    // nudge instead of burning the remaining budget.
    let mut tool_call_counts: std::collections::HashMap<(String, String), u32> =
        std::collections::HashMap::new();
    const REPEAT_LIMIT: u32 = 3;

    // 工具调用泄漏修复状态：最近一轮原始 arguments、调用过的工具名、执行步数。
    let mut last_tool_args: Vec<String> = Vec::new();
    let mut tool_names: Vec<String> = Vec::new();
    let mut repaired_once = false;

    // 预算模型：基础预算（强度滑杆 / 任务预算 / agent 默认）× 动态续期。
    // 复杂任务往往需要 20+ 步，固定 8 步会在一半被迫总结；这里改成「软预算」：
    // 用 while 推进，计划未完成时自动续期，最多追加 2 次，硬上限 3× 基础预算（≤64）。
    let base_max_steps = cb
        .step_budget
        .unwrap_or_else(|| profile.map(|w| w.max_steps).unwrap_or_else(|| kind.max_steps()))
        .max(6);
    // 真正的终止护栏：单轮累计 token 与墙钟时长。步数只是软预算——
    // 计划未完成会续期，硬上限也只是防死循环的兜底（8× 基础，最多 128 步）。
    const TOKEN_BUDGET_PER_TURN: u64 = 600_000;
    const TIME_BUDGET_PER_TURN: std::time::Duration = std::time::Duration::from_secs(20 * 60);
    let turn_started_at = std::time::Instant::now();
    let hard_cap = (base_max_steps * 8).min(128);
    let mut max_steps = base_max_steps;
    let mut extensions = 0u32;
    let mut budget_nudge_done = false;
    let mut step_no = 0usize;
    while step_no < max_steps {
        step_no += 1;
        // Token / 时长护栏：主流 agent 的终止主要靠「模型不再调工具」+「用户中断」，
        // 这里再用 token 与墙钟兜底成本，而不是靠很小的步数上限。
        let spent_tokens = total_usage
            .as_ref()
            .map(|usage| usage.total_tokens.max(usage.input_tokens + usage.output_tokens))
            .unwrap_or(0);
        if spent_tokens > TOKEN_BUDGET_PER_TURN || turn_started_at.elapsed() > TIME_BUDGET_PER_TURN {
            convo.push(ChatMessage::new(
                "user",
                "【系统】本轮 token/时长预算已到上限，请立即用 finish 或最终回答收尾，不要再调用工具。",
            ));
            break;
        }
        // Between-steps cancellation point (a stop pressed while tools were
        // executing lands here).
        if cb.stopped() {
            return Ok(ReactOutcome {
                answer: String::new(),
                hits: all_hits,
                sub_steps: all_sub_steps,
                interrupted: true,
                awaiting_user: false,
                usage: total_usage,
            });
        }
        // Step-boundary mailbox drain (trap semantics — injected messages
        // are never applied mid-tool, only between steps).
        if let Some(drain) = cb.mailbox {
            for message in drain() {
                if message.trim().is_empty() {
                    continue;
                }
                convo.push(ChatMessage::new(
                    "user",
                    format!("【注入消息（来自主 agent / 系统，优先级高于原任务）】{message}"),
                ));
            }
        }
        // 上下文压力检查：超过 token 阈值时用模型压缩早期对话（失败降级截断），
        // 并在执行过程里展示一条「上下文压缩」步骤。
        if let Some(info) = compact_convo_if_needed(&mut convo, client) {
            (cb.on_step)(StepInfo::plain(step_no as u32, "context_compact", &info));
        }

        let turn = client.stream_turn_with_reasoning(
            &convo,
            Some(schema_for_tools(&bound_tools)),
            &mut |delta| {
                (cb.on_delta)(delta);
            },
            &mut |reasoning| {
                if let Some(on_reasoning) = cb.on_reasoning.as_mut() {
                    (on_reasoning)(reasoning);
                }
            },
            cb.should_stop,
        )?;
        add_usage(&mut total_usage, turn.usage);

        // Text-only response = 候选最终回答；但可能是工具参数泄漏 / 空回复。
        if !turn.wants_tools() {
            if turn.interrupted {
                // 用户中断：保留已生成正文；但泄漏片段不返回（交给上层显示中断标记）。
                let answer = if looks_like_tool_echo(&turn.content, &last_tool_args) {
                    String::new()
                } else {
                    turn.content
                };
                return Ok(ReactOutcome {
                    answer,
                    hits: all_hits,
                    sub_steps: all_sub_steps,
                    interrupted: true,
                    awaiting_user: false,
                    usage: total_usage,
                });
            }
            let invalid = turn.content.trim().is_empty()
                || looks_like_tool_echo(&turn.content, &last_tool_args);
            if !invalid {
                return Ok(ReactOutcome {
                    answer: turn.content,
                    hits: all_hits,
                    sub_steps: all_sub_steps,
                    interrupted: false,
                    awaiting_user: false,
                    usage: total_usage,
                });
            }
            // 修复轮（最多一次）：提示补工具调用 + 自然语言总结，允许继续调工具。
            if !repaired_once {
                repaired_once = true;
                convo.push(ChatMessage::new("user", REPAIR_PROMPT));
                continue;
            }
            // 修复后仍无效：强制总结轮（tools=None，走 on_delta 流式）。
            let summary = stream_forced_summary(client, &mut convo, cb, &mut total_usage)?;
            if !summary.trim().is_empty() && !looks_like_tool_echo(&summary, &last_tool_args) {
                return Ok(ReactOutcome {
                    answer: summary,
                    hits: all_hits,
                    sub_steps: all_sub_steps,
                    interrupted: turn.interrupted,
                    awaiting_user: false,
                    usage: total_usage,
                });
            }
            // 仍失败：确定性兜底文案，保证 UI 永远有可见文字（泄漏内容不返回）。
            let fallback = fallback_summary(&tool_names, step_no);
            (cb.on_delta)(&fallback);
            return Ok(ReactOutcome {
                answer: fallback,
                hits: all_hits,
                sub_steps: all_sub_steps,
                interrupted: turn.interrupted,
                awaiting_user: false,
                usage: total_usage,
            });
        }

        // 记录本轮工具调用，供泄漏检测与兜底文案使用。
        last_tool_args = turn
            .tool_calls
            .iter()
            .map(|call| call.arguments.clone())
            .collect();
        tool_names.extend(turn.tool_calls.iter().map(|call| call.name.clone()));

        convo.push(ChatMessage::assistant_with_tool_calls(
            turn.content.clone(),
            assistant_tool_calls_payload(&turn.tool_calls),
        ));

        // 计划提醒：复杂任务跑了 3 步还没建计划 → 注入一次提醒（软性引导）。
        if !plan_reminder_done
            && step_no >= 3
            && plan.is_none()
            && !turn.tool_calls.is_empty()
            && kind == AgentKind::Core
        {
            plan_reminder_done = true;
            convo.push(ChatMessage::new(
                "user",
                "【系统提示】本任务已执行多步仍未建立计划。建议先用 plan 工具创建 DAG 计划（节点 + 依赖边），按「就绪节点」推进，完成一个就 update 一个；可派发的节点用 spawn_agent 交给子代理。简单任务可忽略此提醒。",
            ));
        }

        // ask_user 本地拦截（与 plan 同一位置/风格）：把结构化交互推给前端
        // 卡片，然后本轮立即结束等待用户回答 —— 不执行同轮其它工具，也不再
        // 调用 LLM。无交互通道（子代理/后台任务）时不做拦截，交回运行时兜底。
        if cb.on_interact.is_some() {
            if let Some(call) = turn.tool_calls.iter().find(|call| call.name == "ask_user") {
                let view = parse_interaction(&call.arguments);
                let query = primary_query(&call.arguments);
                if let Some(on_interact) = cb.on_interact {
                    on_interact(&view);
                }
                (cb.on_step)(StepInfo::plain(step_no as u32, "ask_user", &query));
                // 记账（events.jsonl，best-effort）：与普通工具调用一致留痕。
                if let Ok(dir) = ctx.db.data_dir.lock() {
                    let root = dir.join("conversations").join(&ctx.session_id);
                    let _ = crate::infra::store::append_event(
                        &root,
                        serde_json::json!({
                            "ev": "step",
                            "agent": ctx.agent_label,
                            "step": step_no,
                            "tool": call.name,
                            "args_preview": query,
                            "ok": true,
                        }),
                    );
                }
                // 模型可见结果（本轮不会再发 LLM 请求，仅作调用记录）。
                let _pending = ToolOutput::text("已向用户展示交互卡片，本轮结束等待回答");
                return Ok(ReactOutcome {
                    answer: String::new(),
                    hits: all_hits,
                    sub_steps: all_sub_steps,
                    interrupted: false,
                    awaiting_user: true,
                    usage: total_usage,
                });
            }
        }

        // finish 本地拦截：模型显式宣告完成 → 提交 summary 作为最终回答，
        // 立即结束本轮（剩余预算不再消耗，也不再强制总结）。
        if let Some(call) = turn.tool_calls.iter().find(|call| call.name == "finish") {
            let summary = serde_json::from_str::<serde_json::Value>(&call.arguments)
                .ok()
                .and_then(|value| value.get("summary").and_then(|text| text.as_str()).map(str::to_string))
                .unwrap_or_default();
            (cb.on_step)(StepInfo::plain(step_no as u32, "finish", ""));
            if let Ok(dir) = ctx.db.data_dir.lock() {
                let root = dir.join("conversations").join(&ctx.session_id);
                let _ = crate::infra::store::append_event(
                    &root,
                    serde_json::json!({
                        "ev": "step",
                        "agent": ctx.agent_label,
                        "step": step_no,
                        "tool": "finish",
                        "args_preview": "",
                        "ok": true,
                    }),
                );
            }
            let answer = if summary.trim().is_empty() {
                "已完成。".to_string()
            } else {
                summary
            };
            (cb.on_delta)(&answer);
            return Ok(ReactOutcome {
                answer,
                hits: all_hits,
                sub_steps: all_sub_steps,
                interrupted: false,
                awaiting_user: false,
                usage: total_usage,
            });
        }

        // plan 工具本地拦截：计划是 react_loop 的运行时状态机，不经 registry
        // 并发执行；其余工具照常批量执行。
        let mut plan_results: Vec<(ToolCallReq, ToolOutput)> = Vec::new();
        let mut exec_calls: Vec<ToolCallReq> = Vec::new();
        for call in &turn.tool_calls {
            if call.name == "plan" {
                let output = apply_plan(&mut plan, &call.arguments, ctx, step_no as u32);
                if let Some(snapshot) = plan.as_ref().map(PlanState::snapshot) {
                    if let Some(on_plan) = cb.on_plan {
                        on_plan(&snapshot);
                    }
                }
                let query = primary_query(&call.arguments);
                (cb.on_step)(StepInfo::plain(step_no as u32, "plan", &query));
                plan_results.push((call.clone(), output));
            } else {
                exec_calls.push(call.clone());
            }
        }
        for executed in harness().runtime.execute(ctx, &exec_calls) {
            let call = &executed.call;
            let mut outcome = match executed.outcome {
                Ok(outcome) => outcome,
                // Runtime already isolates errors; this arm exists for
                // future non-isolated failures.
                Err(error) => registry::ToolOutput::text(format!("工具执行失败: {error}")),
            };

            let query = primary_query(&call.arguments);
            // 输入/输出截断后发给前端，供展开查看；耗时由执行计时得出。
            let input_preview = preview_chars(&call.arguments, 4_000);
            let output_preview = preview_chars(&outcome.content, 4_000);
            let duration_ms = executed.duration_ms.round() as u64;
            (cb.on_step)(StepInfo {
                step: step_no as u32,
                action: call.name.as_str(),
                query: &query,
                input: &input_preview,
                output: &output_preview,
                duration_ms,
            });

            // Traceability streams (plan/1.0.10-AgentMemory §4): every tool
            // call lands in events.jsonl; failures additionally into
            // errors.jsonl with a resolvable detail span. Best-effort —
            // store failures never fail the turn.
            let tool_failed = outcome.content.starts_with("工具执行失败");
            if tool_failed {
                // 错误处理纪律：把原始报错直接抛给用户是不合格的；提示模型先反思修复。
                outcome.content.push_str(
                    "\n\n（系统提醒：工具调用失败。请先分析原因（参数/路径/权限/依赖/网络），\
                     自行修复或换一种方式重试；不要直接把原始报错当答复发给用户。\
                     多次尝试仍失败时，再说明尝试过什么、根因判断与可选方案。）",
                );
            }
            if let Ok(dir) = ctx.db.data_dir.lock() {
                let root = dir.join("conversations").join(&ctx.session_id);
                let _ = crate::infra::store::append_event(
                    &root,
                    serde_json::json!({
                        "ev": "step",
                        "agent": ctx.agent_label,
                        "step": step_no,
                        "tool": call.name,
                        "args_preview": query,
                        "ok": !tool_failed,
                    }),
                );
                if tool_failed {
                    let _ = crate::infra::store::append_error(
                        &root,
                        &ctx.session_id,
                        step_no as u32,
                        &ctx.agent_label,
                        "tool",
                        &outcome.content,
                        &outcome.content,
                    );
                }
            }

            // Repetition gate: the identical tool with byte-identical
            // arguments three times in one run triggers a steering nudge
            // instead of burning the remaining budget.
            let key = (call.name.clone(), call.arguments.clone());
            let count = tool_call_counts
                .entry(key)
                .and_modify(|count| *count += 1)
                .or_insert(1);
            if *count == REPEAT_LIMIT {
                convo.push(ChatMessage::new(
                    "user",
                    "【系统提示】检测到同一工具与相同参数被重复调用多次。请停止重复：更换检索角度、改用其他工具，或直接基于已有信息总结回答。",
                ));
            }

            // 视觉附件：工具命中图片文档时带原图（数据 URL），随工具结果
            // 进入多模态消息（仅视觉模型 + 开关开启时非空）。
            let tool_images = std::mem::take(&mut outcome.images);
            all_hits.extend(outcome.hits.iter().cloned());
            all_sub_steps.extend(outcome.sub_steps.iter().cloned());
            convo.push(ChatMessage::tool_result_with_images(
                call.id.clone(),
                outcome.content,
                tool_images,
            ));

            // Nested-agent steps surface as their own step frames so the UI
            // shows them under the same generating bubble.
            for sub in &outcome.sub_steps {
                let detail = if sub.preview.is_empty() {
                    sub.query.clone()
                } else {
                    format!("{} — {}", sub.query, sub.preview)
                };
                let sub_action = format!("{}·{}", call.name, sub.action);
                (cb.on_step)(StepInfo::plain(step_no as u32, &sub_action, &detail));
            }
        }

        // plan 工具结果以 tool 消息入列（渲染文本 = 当前计划清单）。
        for (call, output) in plan_results {
            convo.push(ChatMessage::tool_result(call.id.clone(), output.content));
        }

        // 预算尾段提醒：还剩 2 步时提示模型收尾（只提醒一次）。
        if !budget_nudge_done && max_steps >= 4 && step_no + 2 == max_steps {
            budget_nudge_done = true;
            convo.push(ChatMessage::new(
                "user",
                format!(
                    "【系统】本轮步数预算还剩 2 步。请优先完成手头关键写入/检索，                     然后用 finish 提交最终答复（或直接输出最终回答）；不要开启新的长任务。                     （当前预算 {max_steps} 步）"
                ),
            ));
        }

        // 预算到期但计划未完成 → 自动续期（最多 2 次，硬上限 64 步）。
        if step_no >= max_steps && extensions < 2 {
            let plan_unfinished = plan.as_ref().is_some_and(|state| {
                let snapshot = state.snapshot();
                snapshot.total > 0 && snapshot.done < snapshot.total
            });
            if plan_unfinished {
                let extra = (base_max_steps / 2).max(6);
                let extended = (max_steps + extra).min(hard_cap);
                if extended > max_steps {
                    extensions += 1;
                    max_steps = extended;
                    convo.push(ChatMessage::new(
                        "user",
                        format!(
                            "【系统】计划还有未完成节点，步数预算已自动扩展到 {max_steps} 步                             （第 {extensions} 次续期）。请优先推进就绪节点，完成后用 finish 收尾。"
                        ),
                    ));
                }
            }
        }
    }

    // Budget exhausted: force a tool-free closing answer.
    if cb.stopped() {
        return Ok(ReactOutcome {
            answer: String::new(),
            hits: all_hits,
            sub_steps: all_sub_steps,
            interrupted: true,
            awaiting_user: false,
            usage: total_usage,
        });
    }
    // 预算用尽：强制总结轮 + 泄漏检测 + 确定性兜底（泄漏内容绝不返回）。
    let summary = stream_forced_summary(client, &mut convo, cb, &mut total_usage)?;
    let answer = if !summary.trim().is_empty() && !looks_like_tool_echo(&summary, &last_tool_args) {
        summary
    } else {
        let fallback = fallback_summary(&tool_names, max_steps);
        (cb.on_delta)(&fallback);
        fallback
    };
    Ok(ReactOutcome {
        answer,
        hits: all_hits,
        sub_steps: all_sub_steps,
        interrupted: false,
        awaiting_user: false,
        usage: total_usage,
    })
}

/// 截断一段文本到 N 个字符（用于步骤输入/输出预览）。
fn preview_chars(text: &str, limit: usize) -> String {
    let length = text.chars().count();
    if length <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}\n…[截断，共 {length} 字]")
}

/// Build the assistant request-shape tool_calls array for the conversation.
fn assistant_tool_calls_payload(turn_tool_calls: &[ToolCallReq]) -> serde_json::Value {
    serde_json::Value::Array(
        turn_tool_calls
            .iter()
            .map(|call| {
                serde_json::json!({
                    "id": call.id,
                    "type": "function",
                    "function": { "name": call.name, "arguments": call.arguments }
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assistant_payload_matches_request_shape() {
        let payload = assistant_tool_calls_payload(&[ToolCallReq {
            id: "i".into(),
            name: "vector_search".into(),
            arguments: "{}".into(),
        }]);
        assert_eq!(payload[0]["type"], "function");
        assert_eq!(payload[0]["function"]["name"], "vector_search");
    }

    #[test]
    fn tool_echo_detection_flags_special_markers_and_protocol() {
        assert!(looks_like_tool_echo("正文<|tool▁calls|>", &[]));
        assert!(looks_like_tool_echo("<|end▁of▁sentence|>", &[]));
        assert!(looks_like_tool_echo("前言 <｜begin▁of▁sentence｜>", &[]));
        assert!(looks_like_tool_echo(
            r#"{"tool_calls":[{"id":"a","type":"function","function":{"name":"x","arguments":"{}"}}]}"#,
            &[]
        ));
    }

    #[test]
    fn tool_echo_detection_flags_raw_args_and_parsed_long_values() {
        let long_body = "## 8.1 研究计划\n".repeat(12);
        let raw_args = serde_json::json!({
            "action": "write",
            "section": "8 预期成果",
            "content": long_body,
        })
        .to_string();
        assert!(looks_like_tool_echo(&raw_args, &[raw_args.clone()]));
        // 参数里解析出的长字符串值被当成正文（真实线上案例形态）。
        let echoed = format!("write\n## 8.1 研究计划\n{long_body}");
        assert!(looks_like_tool_echo(&echoed, &[raw_args.clone()]));
        // 与上一轮参数无关的长文本不算泄漏。
        assert!(!looks_like_tool_echo(
            &"这是正常的总结文本，说明已写入第 8 节与参考文献。".repeat(4),
            &[raw_args]
        ));
    }

    #[test]
    fn tool_echo_detection_keeps_normal_and_empty_text() {
        assert!(!looks_like_tool_echo("", &[]));
        assert!(!looks_like_tool_echo("   ", &[]));
        assert!(!looks_like_tool_echo(
            "已完成开题报告第 8 节与参考文献的写入，产物位于写作页的初稿文档，下一步请审阅。",
            &[]
        ));
        // 正常讨论里出现 tool_calls 字眼但句子是自然语言 → 不误判。
        assert!(!looks_like_tool_echo(
            "tool_calls 是模型调用工具时的协议字段，这里只是解释它的含义。",
            &[]
        ));
    }

    #[test]
    fn fallback_summary_mentions_tools_and_steps() {
        let text = fallback_summary(
            &["academic_manuscript".to_string(), "academic_manuscript".to_string()],
            3,
        );
        assert!(text.contains("共 3 步"), "{text}");
        assert!(text.contains("academic_manuscript"), "{text}");
        assert!(text.contains("写作"), "{text}");
        assert!(text.contains("重新生成"), "{text}");
    }
}

#[cfg(test)]
mod intensity_tests {
    use super::intensity_directive;

    #[test]
    fn intensity_directives_are_distinct_and_ordered() {
        let levels: Vec<&str> = [1.0_f32, 2.0, 3.0, 4.0]
            .into_iter()
            .filter_map(intensity_directive)
            .collect();
        assert_eq!(levels.len(), 4, "each intensity has a directive");
        let mut unique = levels.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 4, "directives differ per level");
        assert!(levels[0].contains("轻"));
        assert!(levels[3].contains("极致"));
        assert!(intensity_directive(0.0).is_none());
        assert!(intensity_directive(9.0).is_some());
        // 连续值落在两个档位之间时仍然稳定归到较低档。
        assert!(intensity_directive(2.4).unwrap().contains("标准"));
        assert!(intensity_directive(2.6).unwrap().contains("加强"));
    }
}

/// 回合内上下文压缩（对齐 Claude Code 的 auto-compact）。
///
/// 触发条件：估算 token 超过阈值（按字符估算，中文约 0.75 token/字）。
/// 策略：
/// 1. 只从**用户消息边界**切开（保证 tool 结果不会失去它的 tool_call）；
/// 2. 用对话模型把旧段压成 ≤400 字摘要，替换旧段；
/// 3. 模型调用失败时退回确定性截断（旧 tool 结果留 600 字），保证不阻塞；
/// 4. 返回一行压缩说明，由调用方作为 step 事件展示给用户。
fn compact_convo_if_needed(
    convo: &mut Vec<ChatMessage>,
    client: &ChatClient,
) -> Option<String> {
    const TOKEN_THRESHOLD: usize = 80_000;
    const KEEP_RECENT: usize = 8;
    const TOOL_HEAD: usize = 600;
    const ASSISTANT_HEAD: usize = 300;

    let estimated_tokens: usize = convo
        .iter()
        .map(|message| message.content.chars().count())
        .sum::<usize>()
        * 3
        / 4;
    if estimated_tokens <= TOKEN_THRESHOLD || convo.len() <= KEEP_RECENT + 2 {
        return None;
    }

    // 从最近的第 KEEP_RECENT 条往前找「用户消息」作为安全切点：
    // 工具结果（tool）依赖前面的 assistant tool_calls，不能从中间切断。
    let mut split_at = convo.len().saturating_sub(KEEP_RECENT);
    while split_at > 1 && convo[split_at].role != "user" {
        split_at -= 1;
    }
    if split_at <= 1 || convo.len() - split_at < 2 {
        return None;
    }

    let old_segment: String = convo[1..split_at]
        .iter()
        .map(|message| format!("[{}] {}", message.role, message.content))
        .collect::<Vec<_>>()
        .join("\n");
    let old_chars = old_segment.chars().count();
    if old_chars < 2_000 {
        return None;
    }

    let summarized = client
        .complete_turn(
            std::time::Duration::from_secs(25),
            &[
                ChatMessage::new(
                    "system",
                    "你是对话压缩器。把下面的多轮对话压缩成不超过 400 字的要点摘要：\
                     保留用户目标、已确认的事实/结论、已产出的文件与路径、未完成事项。\
                     只输出摘要本身，不要解释。",
                ),
                ChatMessage::new("user", old_segment),
            ],
        )
        .ok()
        .map(|summary| summary.trim().to_string())
        .filter(|summary| !summary.is_empty());

    match summarized {
        Some(summary) => {
            let tail: Vec<ChatMessage> = convo.split_off(split_at);
            convo.truncate(1); // 只留 system prompt
            convo.push(ChatMessage::new(
                "system",
                format!(
                    "【上下文压缩摘要（更早的 {} 字对话已折叠，不是本轮内容）】\n{summary}",
                    old_chars
                ),
            ));
            convo.extend(tail);
            Some(format!("压缩早期对话：{} 字 → 摘要（保留最近 {KEEP_RECENT} 条）", old_chars))
        }
        None => {
            // 兜底：不改变消息结构，只截断旧消息正文。
            let compacted = truncate_old_messages(convo, split_at, TOOL_HEAD, ASSISTANT_HEAD);
            (compacted > 0).then(|| format!("截断 {compacted} 条旧消息（摘要模型不可用，降级处理）"))
        }
    }
}

/// 兜底截断：不改变消息结构，只裁掉旧消息正文（tool 结果 600 字 / assistant 300 字）。
fn truncate_old_messages(
    convo: &mut [ChatMessage],
    split_at: usize,
    tool_head: usize,
    assistant_head: usize,
) -> usize {
    let mut compacted = 0usize;
    for (index, message) in convo.iter_mut().enumerate() {
        if index == 0 || index >= split_at {
            continue;
        }
        let limit = match message.role.as_str() {
            "tool" => tool_head,
            "assistant" => assistant_head,
            _ => continue,
        };
        let length = message.content.chars().count();
        if length <= limit {
            continue;
        }
        let head: String = message.content.chars().take(limit).collect();
        message.content = format!("{head}\n…[上下文压缩：省略 {} 字]", length - limit);
        compacted += 1;
    }
    compacted
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    #[test]
    fn truncate_old_messages_keeps_recent_and_shrinks_old() {
        let mut convo = vec![ChatMessage::new("system", "sys")];
        for _ in 0..4 {
            convo.push(ChatMessage::new("tool", "x".repeat(10_000)));
            convo.push(ChatMessage::new("assistant", "y".repeat(10_000)));
        }
        convo.push(ChatMessage::new("user", "last question"));
        let split_at = convo.len() - 1;
        let compacted = truncate_old_messages(&mut convo, split_at, 600, 300);
        assert_eq!(compacted, 8, "all old tool/assistant messages shrink");
        assert!(convo[1].content.contains("上下文压缩"), "old tool result compacted");
        assert_eq!(convo.last().expect("last").content, "last question");
        assert_eq!(convo.first().expect("system").content, "sys");
    }
}
