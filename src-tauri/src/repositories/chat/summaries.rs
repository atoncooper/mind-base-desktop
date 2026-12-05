//! 会话总结的数据访问：读取最新一份 / 落库覆盖。

use rusqlite::{params, Connection, OptionalExtension};

use crate::agent::core::types::now_secs;
use crate::infra::db::Db;

/// One persisted summary document (desktop keeps the latest per session).
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummaryDoc {
    pub session_id: String,
    pub content: String,
    pub message_count: i64,
    /// Epoch seconds of the last generation.
    pub created_at: i64,
}

/// Latest persisted summary of one session; `None` = never generated.
pub(crate) fn get_summary_conn(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<SessionSummaryDoc>, String> {
    conn.query_row(
        "SELECT session_id, summary, message_count, updated_at
         FROM session_summaries WHERE session_id = ?1",
        params![session_id],
        |row| {
            Ok(SessionSummaryDoc {
                session_id: row.get(0)?,
                content: row.get(1)?,
                message_count: row.get(2)?,
                created_at: row.get(3)?,
            })
        },
    )
    .optional()
    .map_err(|err| format!("failed to read summary: {err}"))
}

/// 落库（同会话覆盖）。
pub(crate) fn save_summary(db: &Db, session_id: &str, content: &str, message_count: i64) -> Result<(), String> {
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    conn.execute(
        "INSERT INTO session_summaries(session_id, summary, kept_count, compressed_count, updated_at, message_count)
         VALUES(?1, ?2, 0, ?3, ?4, ?3)
         ON CONFLICT(session_id) DO UPDATE SET
           summary = excluded.summary,
           compressed_count = excluded.compressed_count,
           message_count = excluded.message_count,
           updated_at = excluded.updated_at",
        params![session_id, content, message_count, now_secs()],
    )
    .map_err(|err| format!("failed to persist summary: {err}"))?;
    Ok(())
}

/// 读取摘要并带出话题段编号（用于判断能否注入当前话题段）。
pub(crate) fn latest_summary_epoch_conn(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<(String, i64, i64)>, String> {
    conn.query_row(
        "SELECT summary, compressed_count, epoch FROM session_summaries WHERE session_id = ?1",
        params![session_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?)),
    )
    .optional()
    .map_err(|err| format!("failed to read summary: {err}"))
}
