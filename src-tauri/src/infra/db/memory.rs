//! Session cascade deletion (transcript / summaries / findings / background tasks).

use rusqlite::Connection;

/// Delete one chat session and every memory layer bound to it (plan/
/// 1.0.10-AgentMemory §8.5): transcript, summaries, summary documents and
/// blackboard findings must not outlive their session as orphans.
pub(crate) fn delete_session_cascade(conn: &Connection, session_id: &str) -> Result<(), String> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|err| format!("failed to begin transaction: {err}"))?;
    for (table, column) in [
        ("chat_messages", "chat_session_id"),
        ("session_summaries", "session_id"),
        ("session_findings", "session_id"),
        // 后台任务历史按会话隔离：会话删除后记录一并清掉，不留下无主任务。
        ("background_tasks", "session_id"),
    ] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE {column} = ?1"),
            rusqlite::params![session_id],
        )
        .map_err(|err| format!("failed to delete from {table}: {err}"))?;
    }
    tx.execute(
        "DELETE FROM chat_sessions WHERE chat_session_id = ?1",
        rusqlite::params![session_id],
    )
    .map_err(|err| format!("failed to delete chat session: {err}"))?;
    tx.commit()
        .map_err(|err| format!("failed to commit delete: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::infra::db::SCHEMA_SQL;

    #[test]
    fn session_delete_cascades_every_memory_layer() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        conn.execute_batch(SCHEMA_SQL).expect("schema");
        let now: i64 = 1_700_000_000;
        conn.execute(
            "INSERT INTO chat_sessions(chat_session_id, title, status, created_at, updated_at)
             VALUES('s1', 't', 'active', ?1, ?1)",
            rusqlite::params![now],
        )
        .expect("session");
        for table in [
            "chat_messages",
            "session_summaries",
            "session_findings",
            "background_tasks",
        ] {
            let sql = match table {
                "chat_messages" => format!(
                    "INSERT INTO {table}(msg_id, chat_session_id, role, content, status, created_at)
                     VALUES('m1', 's1', 'user', 'hi', 'completed', {now})"
                ),
                "session_findings" => format!(
                    "INSERT INTO {table}(session_id, agent, topic, finding, created_at)
                     VALUES('s1', 'code', 'topic', 'finding', {now})"
                ),
                "session_summaries" => format!(
                    "INSERT INTO {table}(session_id, summary, kept_count, compressed_count, updated_at, message_count)
                     VALUES('s1', 's', 0, 0, {now}, 2)"
                ),
                "background_tasks" => format!(
                    "INSERT INTO {table}(task_id, session_id, kind, label, started_at)
                     VALUES('run-1', 's1', 'background', 'dev server', {now})"
                ),
                _ => unreachable!("unexpected table in cascade test: {table}"),
            };
            conn.execute(&sql, [])
                .unwrap_or_else(|err| panic!("{table}: {err}"));
        }

        delete_session_cascade(&conn, "s1").expect("cascade");

        for table in [
            "chat_sessions",
            "chat_messages",
            "session_summaries",
            "session_findings",
            "background_tasks",
        ] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .expect("count");
            assert_eq!(count, 0, "{table} must be emptied by cascade delete");
        }
    }
}
