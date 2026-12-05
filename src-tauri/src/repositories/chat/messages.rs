//! 消息相关的数据访问：写入/失败标记/完成事务/历史读取/最近消息。

use rusqlite::{params, Connection};

use crate::agent::core::types::{now_secs, usage_from_json, usage_to_json, ChatMessageRow, ChatSource};
use crate::infra::db::Db;
use crate::llm::client::{ChatMessage, TokenUsage};

pub(crate) fn insert_message_conn(
    conn: &Connection,
    msg_id: &str,
    session_id: &str,
    role: &str,
    content: &str,
    status: &str,
    model: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO chat_messages(msg_id, chat_session_id, role, content, status, sources, model, created_at)
         VALUES(?1, ?2, ?3, ?4, ?5, '[]', ?6, ?7)",
        params![msg_id, session_id, role, content, status, model, now_secs()],
    )
    .map_err(|err| format!("failed to save message: {err}"))?;
    Ok(())
}

pub(crate) fn fail_assistant_message_conn(
    conn: &Connection,
    msg_id: &str,
    error: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE chat_messages SET status = 'failed', error = ?2 WHERE msg_id = ?1",
        params![msg_id, error],
    )
    .map_err(|err| format!("failed to mark message failed: {err}"))?;
    Ok(())
}

/// 把会话里仍处于 pending 的助手消息标记为失败（停止/中断后的收尾）。
pub(crate) fn fail_pending_assistant(db: &Db, session_id: &str) -> Result<usize, String> {
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    conn.execute(
        "UPDATE chat_messages SET status = 'failed', error = ?2
         WHERE chat_session_id = ?1 AND role = 'assistant' AND status = 'pending'",
        params![session_id, "已手动停止本次生成"],
    )
    .map_err(|err| format!("failed to stop pending message: {err}"))
}

/// 全量对话记录（user + assistant，按时间升序），用于会话总结。
pub(crate) fn full_transcript_conn(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<(String, String)>, String> {
    let mut statement = conn
        .prepare(
            "SELECT role, content FROM chat_messages
             WHERE chat_session_id = ?1 AND status = 'completed'
               AND role IN ('user', 'assistant')
             ORDER BY created_at ASC",
        )
        .map_err(|err| format!("failed to load history: {err}"))?;
    let rows = statement
        .query_map(params![session_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|err| format!("failed to query history: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read history: {err}"))
}

/// 完整历史（前端 `chat_history` 命令用）。
pub(crate) fn list_messages_conn(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<ChatMessageRow>, String> {
    let mut statement = conn
        .prepare(
            "SELECT msg_id, chat_session_id, role, content, reasoning, status, sources, model, error, created_at, usage
             FROM chat_messages WHERE chat_session_id = ?1 ORDER BY created_at ASC",
        )
        .map_err(|err| format!("failed to load history: {err}"))?;
    let rows = statement
        .query_map(params![session_id], |row| {
            let sources_raw: String = row.get(6)?;
            let usage_raw: String = row.get(10)?;
            Ok(ChatMessageRow {
                msg_id: row.get(0)?,
                chat_session_id: row.get(1)?,
                role: row.get(2)?,
                content: row.get(3)?,
                reasoning: row.get(4)?,
                status: row.get(5)?,
                sources: serde_json::from_str(&sources_raw).unwrap_or(serde_json::json!([])),
                model: row.get(7)?,
                error: row.get(8)?,
                created_at: row.get(9)?,
                usage: usage_from_json(&usage_raw),
            })
        })
        .map_err(|err| format!("failed to query history: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read history: {err}"))
}

/// Persist the completed assistant message (content + sources + model +
/// aggregated usage + reasoning, plus the usage ledger row).
pub(crate) fn complete_assistant_message_tx(
    conn: &Connection,
    msg_id: &str,
    content: &str,
    sources: &[ChatSource],
    model: &str,
    usage: Option<TokenUsage>,
    reasoning: &str,
) -> Result<(), String> {
    let sources_json = serde_json::to_string(sources).unwrap_or_else(|_| "[]".to_string());
    let usage_json = usage_to_json(usage);
    conn.execute(
        "UPDATE chat_messages SET status = 'completed', content = ?2, sources = ?3, model = ?4,
             usage = ?5, reasoning = ?6
         WHERE msg_id = ?1",
        params![msg_id, content, sources_json, model, usage_json, reasoning],
    )
    .map_err(|err| format!("failed to complete message: {err}"))?;
    // Ledger: one row per completed turn, tagged with session/model.
    if let Some(usage) = usage {
        let session_id: String = conn
            .query_row(
                "SELECT chat_session_id FROM chat_messages WHERE msg_id = ?1",
                params![msg_id],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let _ = crate::infra::usage::record(conn, &session_id, "core", model, usage, None);
    }
    Ok(())
}

/// 删除会话最后一条助手消息（重新生成时替换旧回答）。
pub(crate) fn delete_last_assistant_message(conn: &Connection, session_id: &str) -> Result<(), String> {
    conn.execute(
        "DELETE FROM chat_messages WHERE msg_id = (
             SELECT msg_id FROM chat_messages
             WHERE chat_session_id = ?1 AND role = 'assistant'
             ORDER BY created_at DESC, rowid DESC LIMIT 1
         )",
        params![session_id],
    )
    .map_err(|err| format!("failed to replace previous answer: {err}"))?;
    Ok(())
}

/// 会话里已完成的消息条数（上下文压缩判断用）。
pub(crate) fn count_completed_conn(conn: &Connection, session_id: &str) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM chat_messages WHERE chat_session_id = ?1 AND status = 'completed'",
        params![session_id],
        |row| row.get(0),
    )
    .map_err(|err| format!("failed to count messages: {err}"))
}

/// 只取当前话题段内的最近完成消息（话题切换后旧段不再自动注入）。
pub(crate) fn recent_history_epoch_conn(
    conn: &Connection,
    session_id: &str,
    limit: usize,
    epoch: i64,
) -> Result<Vec<ChatMessage>, String> {
    let mut statement = conn
        .prepare(
            "SELECT role, content FROM (
                 SELECT role, content, created_at FROM chat_messages
                 WHERE chat_session_id = ?1 AND status = 'completed' AND epoch = ?3
                 ORDER BY created_at DESC LIMIT ?2
             ) ORDER BY created_at ASC",
        )
        .map_err(|err| format!("failed to read history: {err}"))?;
    let rows = statement
        .query_map(params![session_id, limit as i64, epoch], |row| {
            Ok(ChatMessage::new(
                row.get::<_, String>(0)?.as_str(),
                row.get::<_, String>(1)?,
            ))
        })
        .map_err(|err| format!("failed to query history: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to map history: {err}"))
}
