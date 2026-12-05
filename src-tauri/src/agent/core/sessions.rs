//! Chat session lifecycle: list/create/rename/delete, turn cancellation,
//! and best-effort title naming.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use super::context::{sanitize_title, TITLE_MAX_CHARS};
use super::types::{emit, ChatEvent, ChatSessionRow};
use crate::infra::db::{self, Db};
use crate::llm::client::{ChatClient, ChatMessage};

/// Wall-clock cap for the LLM title refinement call.
const TITLE_TIMEOUT: Duration = Duration::from_secs(8);

/// In-flight turn cancellation flags keyed by chat session id. The harness
/// turn lock guarantees at most one live turn per session, so a session key
/// unambiguously names the turn to abort.
static TURN_CANCELS: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();

pub(super) fn turn_cancels() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    TURN_CANCELS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Abort the in-flight turn of one session.
///
/// 除了置取消标志，还要立刻把 UI 侧状态收干净：正在跑的回合可能卡在一次
/// 长耗时模型调用里，短时间不会自己结束；如果只等它自然收尾，用户会一直
/// 停在「生成中」。这里同步做三件事：
/// 1) 置取消标志（回合在下一个检查点停下）；
/// 2) 把仍处于 pending 的助手消息标成 failed（"已手动停止"），刷新历史即可看到；
/// 3) 清掉实时快照与 live agent，前端轮询不会再恢复出「生成中」。
#[tauri::command]
pub async fn stop_chat(app: AppHandle, session_id: String) -> bool {
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return false;
    }
    let had_flag = turn_cancels()
        .lock()
        .map(|map| {
            map.get(&session_id).is_some_and(|flag| {
                flag.store(true, Ordering::Relaxed);
                true
            })
        })
        .unwrap_or(false);

    let db = app.state::<Db>();
    let cleaned = crate::repositories::chat::messages::fail_pending_assistant(&db, &session_id).unwrap_or(0);
    crate::agent::core::live::clear(&session_id);
    crate::agent::harness::live_agents::finish(&session_id, "core", false);
    had_flag || cleaned > 0
}

/// Epoch seconds → `YYYY-MM-DD` (UTC date), used by history citations.
/// Civil-from-days algorithm — no chrono dependency.
pub(crate) fn epoch_to_date(epoch_secs: i64) -> String {
    let secs = if epoch_secs < 0 { 0 } else { epoch_secs };
    let z = secs / 86_400 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

/// 手动开启新话题段：之后的消息不再自动带入旧话题的历史/摘要，
/// 但旧内容仍可用 list_history / read_turn / get_recent_context 查询。
#[tauri::command]
pub fn chat_new_topic(db: State<'_, Db>, session_id: String) -> Result<i64, String> {
    crate::repositories::chat::sessions::bump_context_epoch(&db, session_id.trim())
}


// 会话相关的 SQL 全部在 repositories/sessions.rs；这里只保留命令与薄封装。
pub(crate) use crate::repositories::chat::sessions::{
    get_session_conn, guarded_update_title_conn, insert_session_conn, list_sessions_conn,
    set_workspace_conn, touch_session_conn, workspace_of_conn,
};

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn chat_sessions_list(db: State<'_, Db>) -> Result<Vec<ChatSessionRow>, String> {
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    list_sessions_conn(&conn)
}

#[tauri::command]
pub fn chat_session_create(
    db: State<'_, Db>,
    title: Option<String>,
    workspace_dir: Option<String>,
    research_project_id: Option<String>,
) -> Result<ChatSessionRow, String> {
    let session_id = db::local_id();
    let title = match title {
        Some(title) if !title.trim().is_empty() => title.trim().to_string(),
        _ => "新对话".to_string(),
    };
    // A bound workspace must be an existing directory; reject early so a typo
    // never silently degrades into the private agent-files sandbox.
    let workspace = normalize_workspace(workspace_dir.as_deref())?;
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    let research = research_project_id
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    // 工作区是 git 仓库时记录基线，之后只统计本次会话的改动。
    let baseline = if workspace.is_empty() {
        String::new()
    } else {
        serde_json::to_string(&crate::workspace::git_changes::capture_baseline(&workspace))
            .unwrap_or_default()
    };
    insert_session_conn(&conn, &session_id, &title, &workspace, &research, &baseline)?;
    if !workspace.is_empty() {
        // Best-effort: keep the workspace recency list in sync with bindings.
        if let Err(err) = crate::workspace::workspaces::upsert_conn(&conn, &workspace) {
            eprintln!("[WORKSPACE] upsert failed: {err}");
        }
    }
    get_session_conn(&conn, &session_id)?.ok_or_else(|| "会话创建失败".to_string())
}

/// Bind (or clear, with an empty string) the project folder of one session.
/// The bound folder becomes the agents' working directory for this session:
/// relative file paths, run_command cwd and git repo default to it.
#[tauri::command]
pub fn chat_session_set_workspace(
    db: State<'_, Db>,
    session_id: String,
    workspace_dir: String,
) -> Result<ChatSessionRow, String> {
    let workspace = normalize_workspace(Some(&workspace_dir))?;
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    if !set_workspace_conn(&conn, &session_id, &workspace)? {
        return Err("会话不存在".to_string());
    }
    if !workspace.is_empty() {
        if let Err(err) = crate::workspace::workspaces::upsert_conn(&conn, &workspace) {
            eprintln!("[WORKSPACE] upsert failed: {err}");
        }
    }
    get_session_conn(&conn, &session_id)?.ok_or_else(|| "会话不存在".to_string())
}

fn normalize_workspace(raw: Option<&str>) -> Result<String, String> {
    let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(String::new());
    };
    let path = std::path::PathBuf::from(raw);
    if !path.is_dir() {
        return Err(format!("工作目录不存在或不是文件夹：{}", path.display()));
    }
    Ok(crate::workspace::workspaces::plain_path(&path))
}

#[tauri::command]
pub fn chat_session_rename(
    db: State<'_, Db>,
    session_id: String,
    title: String,
) -> Result<(), String> {
    let title = title.trim().to_string();
    if title.is_empty() {
        return Err("标题不能为空".to_string());
    }
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    let updated = crate::repositories::chat::sessions::rename_session_conn(&conn, &session_id, &title)?;
    if !updated {
        return Err("会话不存在".to_string());
    }
    Ok(())
}

#[tauri::command]
pub fn chat_session_delete(db: State<'_, Db>, session_id: String) -> Result<(), String> {
    // 会话删除 = 该会话的后台任务一起释放：否则它们会变成没有面板能看到的孤儿进程。
    crate::agent::harness::runtime_units::stop_all_for_session(&session_id);
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    // Cascades to summaries / summary docs / blackboard findings — no memory
    // layer may outlive its session (plan/1.0.10-AgentMemory §8.5).
    crate::infra::db::delete_session_cascade(&conn, &session_id)
}

/// Best-effort LLM title refinement off the hot path: generates a short
/// Chinese title from the first user message and applies it only while the
/// session still carries a default name.
pub(super) fn spawn_title_refinement(
    handle: AppHandle,
    client: ChatClient,
    channel: Channel<ChatEvent>,
    session_id: String,
    first_message: String,
) {
    // Routed through the scheduler queue: transient timeouts get classified
    // exponential-backoff retries for free.
    let submitted = crate::agent::harness::harness()
        .scheduler
        .submit("title-refine", move || {
            let system = "你是聊天标题生成器。请根据用户的第一条消息生成一个简短中文标题。                      只输出标题本身，不要解释，不要引号，不超过18个中文字符。                      如果是代码或技术问题，突出技术对象。";
            let messages = [ChatMessage::new("system", system), ChatMessage::new("user", &first_message)];

            // 直连失败自动走代理（与对话流一致），否则被墙网络下命名永远失败。
            let parsed = client.complete_turn(TITLE_TIMEOUT, &messages)?;
            let title = sanitize_title(&parsed);
            if title.is_empty() || title.chars().count() > TITLE_MAX_CHARS {
                return Err("生成的标题无效".to_string());
            }
            let db = handle.state::<Db>();
            let applied = crate::repositories::chat::sessions::apply_default_title(&db, &session_id, &title);
            if applied {
                emit(&ChatEvent::Title { title }, &channel);
            }
            Ok(String::new())
        });

    // Queue-full is fine for an auxiliary task — the instant fallback title
    // was already applied before this ran.
    if let Err(error) = submitted {
        eprintln!("[TITLE] refinement not scheduled: {error}");
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::normalize_workspace;

    #[test]
    fn normalize_workspace_rejects_missing_and_files() {
        assert_eq!(normalize_workspace(None).unwrap(), "");
        assert_eq!(normalize_workspace(Some("   ")).unwrap(), "");
        assert!(normalize_workspace(Some("Z:/definitely/not/here")).is_err());

        let dir = std::env::temp_dir().join(format!("mbws-{}", crate::infra::db::local_id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let bound = normalize_workspace(Some(dir.to_str().unwrap())).expect("dir ok");
        assert_eq!(bound, dir.to_string_lossy());

        let file = dir.join("a.txt");
        std::fs::write(&file, "x").expect("write");
        assert!(normalize_workspace(Some(file.to_str().unwrap())).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
