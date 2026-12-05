//! 代理协调检查点：派发后台子代理时保存上下文快照，子代理结束后
//! 主代理可以用 checkpoint_id 取回「当时的上下文 + 子代理结果」继续协调。

use rusqlite::{params, Connection, OptionalExtension};

use crate::infra::db::Db;

/// 一个检查点（上下文快照 + 子代理结果）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCheckpoint {
    pub checkpoint_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub role: String,
    pub task: String,
    pub context: String,
    pub result: String,
    pub status: String,
    pub created_at: i64,
    pub finished_at: i64,
}

pub(crate) fn create_conn(
    conn: &Connection,
    checkpoint_id: &str,
    session_id: &str,
    agent_id: &str,
    role: &str,
    task: &str,
    context: &str,
    now: i64,
) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO agent_checkpoints(
             checkpoint_id, session_id, agent_id, role, task, context, result, status, created_at, finished_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, '', 'running', ?7, 0)",
        params![checkpoint_id, session_id, agent_id, role, task, context, now],
    )
    .map_err(|err| format!("failed to save checkpoint: {err}"))?;
    Ok(())
}

pub(crate) fn finish(db: &Db, checkpoint_id: &str, result: &str, status: &str, now: i64) {
    if let Ok(conn) = db.conn.lock() {
        let _ = conn.execute(
            "UPDATE agent_checkpoints
             SET result = ?2, status = ?3, finished_at = ?4
             WHERE checkpoint_id = ?1",
            params![checkpoint_id, result, status, now],
        );
    }
}

pub(crate) fn get_conn(conn: &Connection, checkpoint_id: &str) -> Result<Option<AgentCheckpoint>, String> {
    conn.query_row(
        "SELECT checkpoint_id, session_id, agent_id, role, task, context, result, status, created_at, finished_at
         FROM agent_checkpoints WHERE checkpoint_id = ?1",
        params![checkpoint_id],
        |row| {
            Ok(AgentCheckpoint {
                checkpoint_id: row.get(0)?,
                session_id: row.get(1)?,
                agent_id: row.get(2)?,
                role: row.get(3)?,
                task: row.get(4)?,
                context: row.get(5)?,
                result: row.get(6)?,
                status: row.get(7)?,
                created_at: row.get(8)?,
                finished_at: row.get(9)?,
            })
        },
    )
    .optional()
    .map_err(|err| format!("failed to read checkpoint: {err}"))
}

pub(crate) fn list_conn(conn: &Connection, session_id: &str, limit: i64) -> Result<Vec<AgentCheckpoint>, String> {
    let mut statement = conn
        .prepare(
            "SELECT checkpoint_id, session_id, agent_id, role, task, context, result, status, created_at, finished_at
             FROM agent_checkpoints WHERE session_id = ?1
             ORDER BY created_at DESC LIMIT ?2",
        )
        .map_err(|err| format!("failed to list checkpoints: {err}"))?;
    let rows = statement
        .query_map(params![session_id, limit], |row| {
            Ok(AgentCheckpoint {
                checkpoint_id: row.get(0)?,
                session_id: row.get(1)?,
                agent_id: row.get(2)?,
                role: row.get(3)?,
                task: row.get(4)?,
                context: row.get(5)?,
                result: row.get(6)?,
                status: row.get(7)?,
                created_at: row.get(8)?,
                finished_at: row.get(9)?,
            })
        })
        .map_err(|err| format!("failed to query checkpoints: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read checkpoints: {err}"))
}
