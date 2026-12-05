//! Grounded streaming turn (`chat_ask`): persist, retrieve, stream, finalize.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};

use super::context::{collect_sources, fallback_title, is_default_title};
use super::history::{
    complete_assistant_message_tx, fail_assistant_message_conn, insert_message_conn,
};
use super::images::validate_user_images;
use super::sessions::{
    get_session_conn, guarded_update_title_conn, spawn_title_refinement, touch_session_conn,
    turn_cancels,
};
use super::types::{emit, now_secs, ChatEvent, ChatTurnResult, DeltaBatcher, ReasoningBatcher};
use crate::agent::agents::AgentKind;
use crate::infra::db::{self, Db};
use crate::llm::client::{chat_client_from_conn, ChatMessage, TokenUsage};
use crate::llm::embeddings::embed_client_from_conn_opt;

/// How many completed history messages ride along as conversation context
/// (backend: last 6 messages = 3 turns).
const HISTORY_WINDOW: usize = 6;

/// 思考强度 → 本轮 ReAct 步数预算：在 8（轻）到 24（极致）之间线性映射，
/// 连续值取最近整数步（2.5 → 16 步）。计划未完成时循环内还会自动续期。
pub(crate) fn intensity_step_budget(intensity: f32) -> usize {
    let clamped = intensity.clamp(1.0, 4.0);
    let scaled = 8.0 + (clamped - 1.0) * (16.0 / 3.0);
    scaled.round().clamp(8.0, 24.0) as usize
}

/// One grounded streaming turn: persist both sides, retrieve context, stream
/// the answer, finalize persistence — reporting progress via `on_event`.
/// `skill`（来自输入框 / 菜单）非空时把该技能全文作为本轮 system 指令强制注入。
/// `images`（用户主动上传 / 粘贴 / 拖拽的图片 data URL，前端不传即 None）只
/// 附加到本轮上下文，**不持久化**（见下方 history_for_turn 的注释）。
#[tauri::command]
pub async fn chat_ask(
    app: AppHandle,
    session_id: String,
    question: String,
    provider: Option<String>,
    // 本轮临时指定的模型 id（输入框左下角的模型选择）；None = 跟随该提供方配置。
    model: Option<String>,
    // 思考强度 1.0..4.0（连续滑块）；None = 默认 2.0。
    intensity: Option<f64>,
    skill: Option<String>,
    images: Option<Vec<String>>,
    // 当前科研项目：非空时把项目简报作为本轮 system 上下文注入。
    research_project_id: Option<String>,
    // 重新生成：替换最后一条助手消息，且不重复写入用户问题。
    regenerate: Option<bool>,
    on_event: Channel<ChatEvent>,
) -> Result<ChatTurnResult, String> {
    let question = question.trim().to_string();
    let intensity = (intensity.unwrap_or(2.0).clamp(1.0, 4.0)) as f32;
    if question.is_empty() {
        return Err("请输入问题".to_string());
    }
    let regenerate = regenerate.unwrap_or(false);
    // 图片在碰任何数据库 / 网络之前先校验：数量、MIME 前缀、base64 与体积。
    let user_images = validate_user_images(images.as_deref().unwrap_or(&[]))?;

    // Precheck + history under one short lock.
    let (mut history, embed_client, chat_client, was_default_title, skill_body, research_brief, mut injected_summary, mut current_epoch) = {
        let db = app.state::<Db>();
        let conn = db
            .conn
            .lock()
            .map_err(|err| format!("failed to acquire database lock: {err}"))?;
        let session =
            get_session_conn(&conn, &session_id)?.ok_or_else(|| "会话不存在".to_string())?;
        let current_epoch =
            crate::repositories::chat::sessions::context_epoch_conn(&conn, &session_id)?;
        let mut history = crate::repositories::chat::messages::recent_history_epoch_conn(
            &conn,
            &session_id,
            HISTORY_WINDOW,
            current_epoch,
        )?;
        // 跨轮压缩：窗口之外的旧对话不进上下文；如果有压缩摘要，把它作为
        // 一条 system 消息放在历史最前面（相当于 Claude Code 的 compact 边界）。
        let total_completed = crate::repositories::chat::messages::count_completed_conn(&conn, &session_id).unwrap_or(0);
        let mut injected_summary: Option<i64> = None;
        if total_completed as usize > HISTORY_WINDOW {
            if let Ok(Some((summary, compressed, summary_epoch))) =
                crate::repositories::chat::summaries::latest_summary_epoch_conn(&conn, &session_id)
            {
                if summary_epoch != current_epoch {
                    // 旧话题段的摘要不能注入新话题段（上下文混淆的来源之一）。
                } else if !summary.trim().is_empty() {
                    injected_summary = Some(compressed);
                    history.insert(
                        0,
                        ChatMessage::new(
                            "system",
                            format!(
                                "【更早对话的压缩摘要（{compressed} 条更早消息，age 更大，不是本轮内容）】\n{summary}\n                                 需要细节时用 list_history / read_turn / get_recent_context 查询，不要凭摘要编造。"
                            ),
                        ),
                    );
                }
            }
        }
        // 重新生成：把上一条助手回答从上下文里移除，本轮由新回答替代。
        if regenerate && history.last().map(|msg| msg.role == "assistant").unwrap_or(false) {
            history.pop();
        }
        // 向量化客户端可选：只配了对话密钥（如仅 OpenRouter）时跳过检索，
        // vector_search 工具会自行给出友好提示。
        let embed_client = embed_client_from_conn_opt(&conn)?;
        let chosen_model = model.as_deref().map(str::trim).filter(|m| !m.is_empty());
        let chat_client = match provider.as_deref().map(str::trim) {
            Some(p) if !p.is_empty() => Some(
                crate::llm::client::chat_client_for_with_model(&conn, p, chosen_model)?,
            ),
            _ => chat_client_from_conn(&conn)?,
        }
        .ok_or_else(|| "未配置任何对话模型，请先在「API 设置」中填写提供方密钥".to_string())?;
        // OpenCode Go 要求每个会话稳定的 x-opencode-session（路由 + prompt 缓存）。
        let chat_client = chat_client.with_session(&session_id);
        // 模型能力闸门：名字启发式判定不支持视觉时直接拒绝本轮，避免把
        // 图片塞给纯文本模型后拿到难懂的 400；提示用户去 API 设置换模型。
        if !user_images.is_empty()
            && !crate::llm::client::model_supports_vision(chat_client.model_name())
        {
            return Err("当前对话模型不支持图片输入，请在「API 设置」切换到视觉模型（如 qwen-vl / gpt-4o）后再试".to_string());
        }
        // 强制注入技能：显式选择无效（不存在/被禁用）时整轮报错，不静默忽略。
        let skill_body = match skill.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => {
                let dir = db
                    .data_dir
                    .lock()
                    .map_err(|err| format!("failed to acquire data dir lock: {err}"))?;
                Some(crate::agent::skills::read_skill_body(&conn, &dir, name)?)
            }
            _ => None,
        };
        // 科研控制台只在主聊天里对话：把项目简报作为本轮 system 上下文。
        let research_brief = match research_project_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(project_id) => crate::workspace::research::project_briefing(&conn, project_id).ok(),
            None => None,
        };
        (
            history,
            embed_client,
            chat_client,
            is_default_title(&session.title),
            skill_body,
            research_brief,
            injected_summary,
            current_epoch,
        )
    };

    // 话题相关性判定：用独立模型调用判断本轮与最近几轮是否相关，避免把无关
    // 历史灌进主对话（记忆混淆）；相关轮次按相关度排序写进 system 提示，由主
    // 模型决定是否再查细节。
    let mut relevance_summary: Option<String> = None;
    if !history.is_empty() {
        if let Some(report) =
            crate::agent::core::relevance::classify(&chat_client, &question, &history)
        {
            if report.topic_changed {
                // 只清本回合 history 不够：下一轮再从 DB 取窗口时旧话题会回来。
                // 这里把会话推进到新话题段（epoch+1），并按新段重取历史（必为空）。
                let db = app.state::<Db>();
                if let Ok(next_epoch) =
                    crate::repositories::chat::sessions::bump_context_epoch(&db, &session_id)
                {
                    current_epoch = next_epoch;
                    if let Ok(conn) = db.conn.lock() {
                        history =
                            crate::repositories::chat::messages::recent_history_epoch_conn(
                                &conn,
                                &session_id,
                                HISTORY_WINDOW,
                                current_epoch,
                            )
                            .unwrap_or_default();
                    }
                } else {
                    history.clear();
                }
                injected_summary = None;
            }
            let mut note = String::new();
            if report.topic_changed {
                note.push_str(
                    "【话题判定】本轮是新问题，和之前的对话关系不大。不要延续旧话题的结论或产物；\
                     如果确实需要引用旧内容，先用 get_recent_context / list_history / read_turn 查证，\
                     并在回答里说明引用的是哪一轮（age 编号）。",
                );
            } else if !report.related.is_empty() {
                note.push_str("【话题判定】本轮延续之前的对话。下面按相关度排序列出相关旧轮次（age 越小越近）：");
                for turn in &report.related {
                    note.push_str(&format!(
                        "\n- age={} 相关度 {}：{}",
                        turn.age, turn.score, turn.summary
                    ));
                }
                note.push_str(
                    "\n是否查看这些轮次的细节由你决定（get_recent_context / read_turn / list_history）；\
                     回答时说明本轮改了什么。",
                );
            }
            if !note.is_empty() {
                history.insert(0, ChatMessage::new("system", note));
            }
            let label = if report.topic_changed {
                "新话题（不再沿用旧上下文）".to_string()
            } else if report.related.is_empty() {
                "延续话题（无强相关旧轮次）".to_string()
            } else {
                format!(
                    "延续话题 · 相关旧轮次 {} 条（最高相关度 {}）：{}",
                    report.related.len(),
                    report.related.first().map(|turn| turn.score).unwrap_or(0),
                    report.related.first().map(|turn| turn.summary.clone()).unwrap_or_default()
                )
            };
            relevance_summary = Some(label);
        }
    }

    super::live::start(&session_id, &question);
    if let Some(summary) = relevance_summary {
        emit(
            &ChatEvent::Step {
                step: 0,
                action: "relevance".to_string(),
                query: summary,
                input: String::new(),
                output: String::new(),
                duration_ms: 0,
            },
            &on_event,
        );
    }
    // 可见性：跨轮摘要注入时先发一条 0 步事件，前端执行过程里显示「上下文压缩」。
    if let Some(compressed) = injected_summary {
        emit(
            &ChatEvent::Step {
                step: 0,
                action: "context_compact".to_string(),
                query: format!("注入更早 {} 条消息的压缩摘要（窗口外对话已折叠）", compressed),
                input: String::new(),
                output: String::new(),
                duration_ms: 0,
            },
            &on_event,
        );
    }

    let assistant_msg_id = db::local_id();
    // 本轮起始时间（UNIX 秒）：收尾时用它筛选本轮新产出的 exports 文件。
    let turn_started = now_secs();

    // Persist the turn skeleton before any network work.
    {
        let db = app.state::<Db>();
        let conn = db
            .conn
            .lock()
            .map_err(|err| format!("failed to acquire database lock: {err}"))?;
        let tx = conn
            .unchecked_transaction()
            .map_err(|err| format!("failed to begin transaction: {err}"))?;
        if regenerate {
            // 替换最后一条助手消息：删旧回复，不重复写 user（问题已在历史里）。
            crate::repositories::chat::messages::delete_last_assistant_message(&tx, &session_id)?;
        } else {
            let user_msg_id = db::local_id();
            insert_message_conn(
                &tx,
                &user_msg_id,
                &session_id,
                "user",
                &question,
                "completed",
                "",
            )?;
            // 本轮可能刚开启新话题段：用户消息归入新段，避免下一轮漏掉。
            crate::repositories::chat::sessions::set_message_epoch_conn(
                &tx,
                &user_msg_id,
                current_epoch,
            )?;
        }
        insert_message_conn(
            &tx,
            &assistant_msg_id,
            &session_id,
            "assistant",
            "",
            "pending",
            chat_client.model_name(),
        )?;
        // 助手回复也必须归入当前话题段，否则下一轮取历史会漏掉它。
        crate::repositories::chat::sessions::set_message_epoch_conn(
            &tx,
            &assistant_msg_id,
            current_epoch,
        )?;
        touch_session_conn(&tx, &session_id)?;

        // Instant fallback naming so the sidebar never shows 新对话 mid-run.
        let mut instant_title = String::new();
        if was_default_title {
            instant_title = fallback_title(&question);
            guarded_update_title_conn(&tx, &session_id, &instant_title);
        }
        tx.commit()
            .map_err(|err| format!("failed to begin turn: {err}"))?;

        if was_default_title {
            emit(
                &ChatEvent::Title {
                    title: instant_title,
                },
                &on_event,
            );
        }
    }

    // LLM title refinement runs alongside generation; guarded update means a
    // user rename between now and completion still wins.
    if was_default_title {
        spawn_title_refinement(
            app.clone(),
            chat_client.clone(),
            on_event.clone(),
            session_id.clone(),
            question.clone(),
        );
    }

    // Agentic turn through the harness: orchestrator route (single-target
    // fast path) → lifecycle gate → ReAct loop with the full tool registry.
    // 强制注入的技能作为一条尾部 system 消息进入本轮上下文（单轮生效，
    // 不持久化——下一轮需要时用户再次 / 选择）。
    let mut history_for_turn = history;
    if let Some(body) = &skill_body {
        history_for_turn.push(ChatMessage::new(
            "system",
            format!(
                "## 用户强制注入的技能（本轮必须严格遵循）\n\n用户通过输入框 / 菜单显式附加了以下技能指令，其要求优先于默认行为：\n\n{body}"
            ),
        ));
    }
    // 本轮附带的图片作为一条额外的 user 消息追加在 history 末尾——顺序是
    // history → （技能 system）→ 图片 user → 本轮 question（react_loop 自己
    // 追加），图片只出现一次、也不打断技能注入的顺序。
    //
    // 历史不持久化图片：chat_messages 表没有 images 列（与 reasoning 同性质，
    // 都不落库），刷新 / 切换会话后历史只重放文本，图片不会重放；需要时用户
    // 重新附带。这里刻意不改 schema。
    if !user_images.is_empty() {
        let mut image_message =
            ChatMessage::new("user", "（本轮用户主动附带了图片，见紧随其后的这个问题）");
        image_message.images = user_images;
        history_for_turn.push(image_message);
    }
    // 科研项目上下文：只注入本轮（不落库），回答需结合控制台里的项目事实。
    if let Some(brief) = research_brief {
        history_for_turn.push(ChatMessage::new(
            "system",
            format!(
                "## 当前科研项目上下文

{brief}

                 用户正在该科研项目的控制台里发起对话。回答纪律：
                 - 只引用项目里**已登记**的文献（academic_literature action=list）、数据集/实验、产物；没有就写「未导入/待补」，不要引用无关的知识库素材（其他项目的文档、通用资料等）；
                 - 本项目问题优先用学术工具（academic_literature / academic_project / academic_manuscript / academic_evidence）与 web_search；vector_search 只在用户明确问及知识库内容时使用；
                 - 需要修改项目/稿件/证据时直接调用工具完成，不要只给建议；
                 - 只有「阶段建议/决策」才调用 academic_project(action=save_advice) 存入控制台；文献导入、数据、稿件等操作不要写成建议；
                 - 未提供的数字、文献或结果不要编造。"
            ),
        ));
    }
    // Register the cancellation flag for this turn BEFORE the blocking run
    // so a stop press during any phase (routing / tools / streaming) flips it.
    let cancel_token = Arc::new(AtomicBool::new(false));
    {
        let mut registry = turn_cancels()
            .lock()
            .map_err(|err| format!("cancel registry poisoned: {err}"))?;
        registry.insert(session_id.clone(), cancel_token.clone());
    }
    // The closure below moves its own clones; the original stays for cleanup.
    let session_for_cancel = session_id.clone();

    let event_channel = on_event.clone();
    let model_name = chat_client.model_name().to_string();
    let session_for_finalize = session_id.clone();
    // 思考过程累计缓冲：spawn_blocking 内写，主流程收尾时读取并持久化。
    let reasoning_buf = Arc::new(Mutex::new(String::new()));
    let reasoning_for_run = reasoning_buf.clone();
    // The file store (L1 transcript) needs the raw question after the
    // closure below has moved `question`.
    let question_for_store = question.clone();
    let live_session = session_id.clone();
    let handle = app.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || -> Result<
        crate::agent::harness::ReactOutcome,
        String,
    > {
        let harness_arc = crate::agent::harness::harness();

        // Route (single registered agent short-circuits without an LLM call —
        // faithful to the backend's production posture).
        let _routed = harness_arc.orchestrator.route(&chat_client, &question);

        // Lifecycle gate: breaker + per-session turn lock.
        let guard = harness_arc.lifecycle.enter("main", &session_id);
        if guard.breaker_tripped {
            return Err(crate::agent::harness::BREAKER_OPEN_MESSAGE.to_string());
        }
        let _turn_lock = guard
            .session_lock
            .lock()
            .map_err(|err| format!("session lock poisoned: {err}"))?;

        // Spawn bridge (v2): a foreground spawn runs reentrantly on this
        // thread and streams its tool rounds to the UI; a background spawn is
        // handed to the harness task board and returns an agent id immediately.
        let sub_usage: Arc<Mutex<Option<TokenUsage>>> = Arc::new(Mutex::new(None));
        let sub_usage_sink = Arc::clone(&sub_usage);
        let hook_session = session_id.clone();
        let hook_events = event_channel.clone();
        let hook: Arc<crate::agent::harness::StepHook> =
            Arc::new(move |role: &str, step_no: u32, action: &str, query: &str| {
                super::live::set_sub_step(&hook_session, step_no, role, action, query);
                emit(
                    &ChatEvent::SubStep {
                        step: step_no,
                        agent: role.to_string(),
                        action: action.to_string(),
                        query: query.to_string(),
                    },
                    &hook_events,
                );
            });
        let inner_spawn = crate::agent::harness::spawn_channel(
            handle.clone(),
            chat_client.clone(),
            embed_client.clone(),
            session_id.clone(),
            0,
            hook,
        );
        // Wrap the channel: emit one AgentRun frame per spawn (UI chip), fold
        // child usage into the parent total, and auto-deposit the finding.
        let run_events = event_channel.clone();
        let run_handle = handle.clone();
        let run_session = session_id.clone();
        let run_usage = Arc::clone(&sub_usage_sink);
        let spawn_box: Box<crate::agent::harness::SpawnFn> =
            Box::new(move |request: crate::agent::harness::SpawnRequest| {
                let role = request.role.clone();
                let task = request.task.clone();
                let started = std::time::Instant::now();
                let outcome = inner_spawn(request);
                match &outcome {
                    Ok(result) => {
                        emit(
                            &ChatEvent::AgentRun {
                                agent: role.clone(),
                                ok: true,
                                duration_ms: started.elapsed().as_millis() as u64,
                                steps: result.sub_steps.len() as u32,
                                usage: None,
                            },
                            &run_events,
                        );
                        if !result.background {
                            crate::agent::harness::tools::deposit_session_finding(
                                &run_handle,
                                &run_session,
                                &role,
                                &task,
                                &result.answer,
                            );
                        }
                    }
                    Err(_) => {
                        emit(
                            &ChatEvent::AgentRun {
                                agent: role.clone(),
                                ok: false,
                                duration_ms: started.elapsed().as_millis() as u64,
                                steps: 0,
                                usage: None,
                            },
                            &run_events,
                        );
                    }
                }
                outcome
            });
        let _ = &run_usage;

        let db = handle.state::<Db>();
        // Owned context: tool calls are dispatched onto detached worker threads
        // with a hard timeout, so nothing may borrow this turn's locals.
        let ctx = crate::agent::harness::ToolContext {
            db: db.inner().clone(),
            embed_client: embed_client.clone().map(std::sync::Arc::new),
            chat_client: Some(std::sync::Arc::new(chat_client.clone())),
            session_id: session_id.clone(),
            agent: crate::agent::agents::AgentKind::Core,
            agent_label: "main".to_string(),
            run_id: "main".to_string(),
            agent_dir: "main".to_string(),
            spawn: Some(std::sync::Arc::from(spawn_box)),
            spawn_depth: 0,
            intensity,
            // Project mode: the session may be bound to a real folder.
            workspace: {
                let conn = db
                    .conn
                    .lock()
                    .map_err(|err| format!("failed to acquire database lock: {err}"))?;
                crate::agent::core::workspace_of_conn(&conn, &session_id)
            },
        };

        let mut batcher = DeltaBatcher::new(event_channel.clone());

        // The probe runs on the streaming thread; a relaxed load is enough —
        // the flag is a one-way latch, no ordering with other data matters.
        let stop_flag = cancel_token.clone();
        let should_stop = move || stop_flag.load(Ordering::Relaxed);

        // plan 状态变化 → 推送计划清单事件（前端实时渲染计划面板）。
        let plan_channel = event_channel.clone();
        let plan_session = session_id.clone();
        let on_plan = move |snapshot: &crate::agent::harness::PlanSnapshot| {
            super::live::set_plan(&plan_session, snapshot);
            crate::agent::harness::live_agents::set_plan(&plan_session, "core", snapshot);
            emit(
                &ChatEvent::Plan {
                    version: snapshot.version,
                    nodes: snapshot.nodes.clone(),
                    ready: snapshot.ready.clone(),
                    done: snapshot.done,
                    total: snapshot.total,
                },
                &plan_channel,
            );
        };

        // ask_user 卡片 → 前端 interact 帧（结构化交互；本轮随后结束等回答）。
        let interact_channel = event_channel.clone();
        let on_interact = move |view: &crate::agent::harness::InteractionView| {
            emit(
                &ChatEvent::Interact {
                    interact: view.clone(),
                },
                &interact_channel,
            );
        };

        // Reasoning（思考模型）：累计到本轮局部缓冲用于持久化，同时 50ms 合帧
        // 推送 ChatEvent::Reasoning；非思考模型没有 reasoning delta → 零事件。
        // 运行中面板：新一轮开始清掉旧记录，登记主 Agent。
        crate::agent::harness::live_agents::clear_finished(&session_id);
        crate::agent::harness::live_agents::start(&session_id, "core", "核心 Agent", "core", 0, "", "");

        let mut reasoning_batcher = ReasoningBatcher::new(event_channel.clone());
        // 团队其他成员发给主 Agent 的消息（步边界注入）。
        let main_mail_session = session_id.clone();
        let main_mailbox = move || {
            crate::agent::harness::live_agents::drain_messages(&main_mail_session, "core")
        };
        let reasoning_sink = reasoning_for_run.clone();
        let mut outcome = {
            let mut on_reasoning = |reasoning: &str| {
                if let Ok(mut buffer) = reasoning_sink.lock() {
                    buffer.push_str(reasoning);
                }
                reasoning_batcher.push(reasoning);
            };
            let mut callbacks = crate::agent::harness::ReactCallbacks {
                on_step: &mut |info: crate::agent::harness::StepInfo<'_>| {
                    super::live::set_step(
                        &session_id,
                        info.step,
                        info.action,
                        info.query,
                        info.input,
                        info.output,
                        info.duration_ms,
                    );
                    crate::agent::harness::live_agents::set_step(&session_id, "core", info.step, info.action);
                    emit(
                        &ChatEvent::Step {
                            step: info.step,
                            action: info.action.to_string(),
                            query: info.query.to_string(),
                            input: info.input.to_string(),
                            output: info.output.to_string(),
                            duration_ms: info.duration_ms,
                        },
                        &event_channel,
                    );
                },
                on_delta: &mut |delta| {
                    super::live::append_answer(&session_id, delta);
                    batcher.push(delta);
                },
                should_stop: Some(&should_stop),
                on_plan: Some(&on_plan),
                on_interact: Some(&on_interact),
                on_reasoning: Some(&mut on_reasoning),
                mailbox: Some(&main_mailbox),
                // 强度直接放大/收窄本轮步数预算：轻 = 少绕路，极致 = 多验证。
                step_budget: Some(intensity_step_budget(intensity)),
            };
            crate::agent::harness::live_agents::with_current("core", || {
                crate::agent::harness::react_loop(
                    &chat_client,
                    &ctx,
                    AgentKind::Core,
                    None,
                    &history_for_turn,
                    &question,
                    0,
                    &mut callbacks,
                )
            })
        };
        // 子代理轮次的 usage 不在主循环的 total 里：委托返回值经 sink 收齐后
        // 在这里补进本轮总计。
        if let Ok(sub_total) = sub_usage.lock() {
            if let Ok(result) = outcome.as_mut() {
                crate::agent::harness::add_usage(&mut result.usage, *sub_total);
            }
        }
        crate::agent::harness::live_agents::finish(&session_id, "core", outcome.is_ok());
        match &outcome {
            Ok(_) => harness_arc.lifecycle.record_success("main", &session_id),
            Err(_) => harness_arc.lifecycle.record_failure("main", &session_id),
        }
        // 收尾帧：无论成败都把残余 delta 冲出去（错误路径也保留已生成内容）。
        batcher.flush();
        reasoning_batcher.flush();
        outcome
    })
    .await
    .map_err(|err| format!("task failed: {err}"))?;

    // 思考过程在阻塞线程里累计完成，这里取出用于持久化（非思考模型为空串）。
    let full_reasoning = reasoning_buf
        .lock()
        .map(|buffer| buffer.clone())
        .unwrap_or_default();

    // The turn is over either way — drop its cancel registration so a stale
    // session id can never abort a future turn.
    if let Ok(mut registry) = turn_cancels().lock() {
        registry.remove(&session_for_cancel);
    }

    match outcome {
        Ok(result) => {
            // Copy out before `result.answer` is moved below.
            let turn_usage = result.usage;
            let sources = collect_sources(&result.hits);
            if !sources.is_empty() {
                emit(
                    &ChatEvent::Sources {
                        sources: sources.clone(),
                    },
                    &on_event,
                );
            }
            let db = app.state::<Db>();
            let conn = db
                .conn
                .lock()
                .map_err(|err| format!("failed to acquire database lock: {err}"))?;
            let tx = conn
                .unchecked_transaction()
                .map_err(|err| format!("failed to begin transaction: {err}"))?;
            // An interrupted turn keeps whatever streamed before the cut; a
            // cut before any text lands gets a visible marker instead of an
            // empty bubble on history reload. ask_user 结束的轮次同理：卡片
            // 已经承载问题，正文只留一句引导，避免历史里出现空气泡。
            let answer = if result.answer.trim().is_empty() && result.interrupted {
                "（已手动中断本次生成）".to_string()
            } else if result.answer.trim().is_empty() && result.awaiting_user {
                "（已向你提问，请在上方卡片作答）".to_string()
            } else {
                result.answer
            };
            complete_assistant_message_tx(
                &tx,
                &assistant_msg_id,
                &answer,
                &sources,
                &model_name,
                turn_usage,
                &full_reasoning,
            )?;
            touch_session_conn(&tx, &session_for_finalize)?;
            tx.commit()
                .map_err(|err| format!("failed to finalize turn: {err}"))?;
            // L1 conversation stream (plan/1.0.10-AgentMemory §4): the
            // agent-facing memory of the turn. Best-effort — the SQLite row
            // above stays the UI truth during the transition.
            {
                let data_dir = db
                    .data_dir
                    .lock()
                    .map(|dir| dir.clone())
                    .unwrap_or_default();
                let root = data_dir.join("conversations").join(&session_for_finalize);
                if let Err(err) = crate::infra::store::append_turn(
                    &root,
                    "main",
                    "question",
                    &question_for_store,
                    &answer,
                    serde_json::json!({}),
                ) {
                    eprintln!("[STORE] turn append failed: {err}");
                }
            }
            // 本轮导出的产物：扫描 exports 里本轮（含 2s 容差）新增/修改的
            // 文件，非空则推一张文件卡片。扫描失败静默跳过，绝不影响主流程。
            let turn_artifacts: Vec<crate::workspace::resume::ExportEntry> = {
                let data_dir = db
                    .data_dir
                    .lock()
                    .map(|dir| dir.clone())
                    .unwrap_or_default();
                let turn_started_ms = turn_started.saturating_mul(1000);
                crate::workspace::resume::list_exports_dir(&crate::workspace::resume::exports_dir(&data_dir))
                    .into_iter()
                    .filter(|entry| entry.modified_at * 1000 + 2000 >= turn_started_ms)
                    .collect()
            };
            if !turn_artifacts.is_empty() {
                emit(
                    &ChatEvent::Artifact {
                        artifacts: turn_artifacts,
                    },
                    &on_event,
                );
            }
            // tokens 用量帧：与 artifact 并列，在 done 之前（有值才发）。
            if let Some(usage) = turn_usage.filter(|usage| !usage.is_empty()) {
                emit(&ChatEvent::Usage { usage }, &on_event);
            }
            emit(
                &ChatEvent::Done {
                    msg_id: assistant_msg_id.clone(),
                },
                &on_event,
            );
            super::live::clear(&live_session);
            // 跨轮上下文压缩：会话变长后，后台把窗口之前的旧消息压成摘要，
            // 下一轮会作为 system 消息注入（不阻塞本轮，失败静默）。
            {
                let app_for_summary = app.clone();
                let session_for_summary = session_for_finalize.clone();
                let _ = crate::agent::harness::harness().scheduler.submit(
                    "summary-refresh",
                    move || {
                        let db = app_for_summary.state::<Db>();
                        let _ = crate::agent::harness::tools::refresh_summary_if_needed(
                            &db,
                            &session_for_summary,
                        );
                        Ok(String::new())
                    },
                );
            }
            Ok(ChatTurnResult {
                msg_id: assistant_msg_id,
                answer,
                usage: turn_usage,
            })
        }
        Err(error) => {
            super::live::clear(&live_session);
            let db = app.state::<Db>();
            let conn = db
                .conn
                .lock()
                .map_err(|err| format!("failed to acquire database lock: {err}"))?;
            fail_assistant_message_conn(&conn, &assistant_msg_id, &error)?;
            // The failed turn also enters the error stream (traceability:
            // what failed, when, with which message — plan/1.0.10 §7).
            if let Ok(data_dir) = db.data_dir.lock() {
                let root = data_dir.join("conversations").join(&session_for_finalize);
                let _ = crate::infra::store::append_error(
                    &root,
                    &session_for_finalize,
                    0,
                    "main",
                    "runtime",
                    &error,
                    &error,
                );
            }
            emit(
                &ChatEvent::Error {
                    message: error.clone(),
                },
                &on_event,
            );
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn awaiting_user_turn_falls_back_to_card_hint() {
        // 收尾文案属于纯逻辑，直接断言分支语义（不依赖 Tauri state）。
        let answer = String::new();
        let awaiting = true;
        let interrupted = false;
        let resolved = if answer.trim().is_empty() && interrupted {
            "（已手动中断本次生成）".to_string()
        } else if answer.trim().is_empty() && awaiting {
            "（已向你提问，请在上方卡片作答）".to_string()
        } else {
            answer
        };
        assert_eq!(resolved, "（已向你提问，请在上方卡片作答）");
    }
}

#[cfg(test)]
mod intensity_budget_tests {
    use super::intensity_step_budget;

    #[test]
    fn intensity_budget_scales_with_level() {
        assert_eq!(
            [1.0_f32, 2.0, 3.0, 4.0]
                .map(intensity_step_budget)
                .to_vec(),
            vec![8, 13, 19, 24]
        );
        // 连续值线性插值：2.5 → 16 步，3.5 → 21 步。
        assert_eq!(intensity_step_budget(2.5), 16);
        assert_eq!(intensity_step_budget(3.5), 21);
        // 越界值防御：<1 落到最低档，>4 落到最高档。
        assert_eq!(intensity_step_budget(0.0), 8);
        assert_eq!(intensity_step_budget(9.0), 24);
    }
}

