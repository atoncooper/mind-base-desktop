//! 会话相关的数据访问：列表、创建、改名、工作区绑定、文件编辑统计、git 基线。

use rusqlite::{params, Connection, OptionalExtension};

use crate::agent::core::context::DEFAULT_TITLES;
use crate::agent::core::types::{now_secs, ChatSessionRow};
use crate::infra::db::Db;

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatSessionRow> {
    Ok(ChatSessionRow {
        chat_session_id: row.get(0)?,
        title: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        last_message_at: row.get(4)?,
        workspace_dir: row.get(5)?,
        research_project_id: row.get(6)?,
    })
}

pub(crate) fn list_sessions_conn(conn: &Connection) -> Result<Vec<ChatSessionRow>, String> {
    let mut statement = conn
        .prepare(
            "SELECT chat_session_id, title, created_at, updated_at, last_message_at, workspace_dir, research_project_id
             FROM chat_sessions WHERE status = 'active'
             ORDER BY updated_at DESC",
        )
        .map_err(|err| format!("failed to list chat sessions: {err}"))?;
    let rows = statement
        .query_map([], row_to_session)
        .map_err(|err| format!("failed to query chat sessions: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read chat sessions: {err}"))
}

pub(crate) fn get_session_conn(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<ChatSessionRow>, String> {
    conn.query_row(
        "SELECT chat_session_id, title, created_at, updated_at, last_message_at, workspace_dir, research_project_id
         FROM chat_sessions WHERE chat_session_id = ?1 AND status = 'active'",
        params![session_id],
        row_to_session,
    )
    .optional()
    .map_err(|err| format!("failed to read chat session: {err}"))
}

pub(crate) fn insert_session_conn(
    conn: &Connection,
    session_id: &str,
    title: &str,
    workspace_dir: &str,
    research_project_id: &str,
    git_baseline: &str,
) -> Result<(), String> {
    let now = now_secs();
    conn.execute(
        "INSERT INTO chat_sessions(chat_session_id, title, status, created_at, updated_at, workspace_dir, research_project_id, git_baseline)
         VALUES(?1, ?2, 'active', ?3, ?3, ?4, ?5, ?6)",
        params![session_id, title, now, workspace_dir, research_project_id, git_baseline],
    )
    .map_err(|err| format!("failed to create chat session: {err}"))?;
    Ok(())
}

/// Bind (or clear) the project folder of one session.
pub(crate) fn set_workspace_conn(
    conn: &Connection,
    session_id: &str,
    workspace_dir: &str,
) -> Result<bool, String> {
    let updated = conn
        .execute(
            "UPDATE chat_sessions SET workspace_dir = ?2, updated_at = ?3
             WHERE chat_session_id = ?1 AND status = 'active'",
            params![session_id, workspace_dir, now_secs()],
        )
        .map_err(|err| format!("failed to bind workspace: {err}"))?;
    Ok(updated > 0)
}

/// Workspace bound to one session (None when unbound or session missing).
pub(crate) fn workspace_of_conn(conn: &Connection, session_id: &str) -> Option<std::path::PathBuf> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT workspace_dir FROM chat_sessions WHERE chat_session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let raw = raw.unwrap_or_default();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = std::path::PathBuf::from(trimmed);
    if path.is_dir() {
        Some(path)
    } else {
        None
    }
}

/// 用户显式改名（返回是否命中会话）。
pub(crate) fn rename_session_conn(conn: &Connection, session_id: &str, title: &str) -> Result<bool, String> {
    let updated = conn
        .execute(
            "UPDATE chat_sessions SET title = ?2, updated_at = ?3
             WHERE chat_session_id = ?1 AND status = 'active'",
            params![session_id, title, now_secs()],
        )
        .map_err(|err| format!("failed to rename chat session: {err}"))?;
    Ok(updated > 0)
}

pub(crate) fn touch_session_conn(conn: &Connection, session_id: &str) -> Result<(), String> {
    conn.execute(
        "UPDATE chat_sessions SET updated_at = ?2, last_message_at = ?2 WHERE chat_session_id = ?1",
        params![session_id, now_secs()],
    )
    .map_err(|err| format!("failed to touch chat session: {err}"))?;
    Ok(())
}

/// Update the title only while it still carries a default name — an explicit
/// user rename always wins (mirrors backend `update_title_if_default`).
pub(crate) fn guarded_update_title_conn(conn: &Connection, session_id: &str, title: &str) -> bool {
    let placeholders = DEFAULT_TITLES
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "UPDATE chat_sessions SET title = ?1
         WHERE chat_session_id = ?2 AND status = 'active' AND title IN ({placeholders})"
    );
    let mut args: Vec<&dyn rusqlite::ToSql> = vec![&title, &session_id];
    for default in &DEFAULT_TITLES {
        args.push(default);
    }
    matches!(conn.execute(&sql, args.as_slice()), Ok(updated) if updated > 0)
}

/// 仅当会话仍是默认标题时改名（标题精修用）。内部自行加锁。
pub(crate) fn apply_default_title(db: &Db, session_id: &str, title: &str) -> bool {
    let Ok(conn) = db.conn.lock() else {
        return false;
    };
    guarded_update_title_conn(&conn, session_id, title)
}

/// 会话内单个文件的增删统计。
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEditRow {
    pub path: String,
    pub added: i64,
    pub removed: i64,
    pub updated_at: i64,
}

/// 本会话修改过的文件（行级增删累计），供对话里的「已编辑文件」卡片展示。
pub(crate) fn list_file_edits(db: &Db, session_id: &str) -> Result<Vec<FileEditRow>, String> {
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    let mut statement = conn
        .prepare(
            "SELECT path, added, removed, updated_at FROM chat_file_edits
             WHERE session_id = ?1 ORDER BY updated_at DESC",
        )
        .map_err(|err| format!("failed to list file edits: {err}"))?;
    let rows = statement
        .query_map(params![session_id], |row| {
            Ok(FileEditRow {
                path: row.get(0)?,
                added: row.get(1)?,
                removed: row.get(2)?,
                updated_at: row.get(3)?,
            })
        })
        .map_err(|err| format!("failed to query file edits: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read file edits: {err}"))
}

/// 读取会话的 git 基线（无则 None）。
pub(crate) fn git_baseline_of(
    db: &Db,
    session_id: &str,
) -> Option<crate::workspace::git_changes::GitBaseline> {
    let conn = db.conn.lock().ok()?;
    let raw: Option<String> = conn
        .query_row(
            "SELECT git_baseline FROM chat_sessions WHERE chat_session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let raw = raw?;
    if raw.trim().is_empty() {
        return None;
    }
    serde_json::from_str(&raw).ok()
}

/// 当前话题段编号（0 = 首段）。
pub(crate) fn context_epoch_conn(conn: &Connection, session_id: &str) -> Result<i64, String> {
    conn.query_row(
        "SELECT context_epoch FROM chat_sessions WHERE chat_session_id = ?1",
        params![session_id],
        |row| row.get(0),
    )
    .optional()
    .map(|value| value.unwrap_or(0))
    .map_err(|err| format!("failed to read context epoch: {err}"))
}

/// 话题切换：段号 +1，返回新段号。
pub(crate) fn bump_context_epoch(db: &Db, session_id: &str) -> Result<i64, String> {
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    conn.execute(
        "UPDATE chat_sessions SET context_epoch = context_epoch + 1 WHERE chat_session_id = ?1",
        params![session_id],
    )
    .map_err(|err| format!("failed to bump context epoch: {err}"))?;
    context_epoch_conn(&conn, session_id)
}

/// 把某条消息归入指定话题段。
pub(crate) fn set_message_epoch_conn(
    conn: &Connection,
    msg_id: &str,
    epoch: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE chat_messages SET epoch = ?2 WHERE msg_id = ?1",
        params![msg_id, epoch],
    )
    .map_err(|err| format!("failed to tag message epoch: {err}"))?;
    Ok(())
}
