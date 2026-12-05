//! The `chat_history` query command; message persistence helpers are
//! re-exported from repositories/chat/messages.rs.

use tauri::State;

use super::types::ChatMessageRow;
use crate::infra::db::Db;

// 消息相关的 SQL 全部在 repositories/messages.rs。
pub(crate) use crate::repositories::chat::messages::{
    complete_assistant_message_tx, fail_assistant_message_conn, insert_message_conn,
    list_messages_conn,
};

#[tauri::command]
pub fn chat_history(db: State<'_, Db>, session_id: String) -> Result<Vec<ChatMessageRow>, String> {
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    list_messages_conn(&conn, &session_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    use rusqlite::Connection;

    fn memory_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("memory db");
        conn.execute_batch(crate::infra::db::SCHEMA_SQL)
            .expect("apply schema");
        conn
    }

    #[test]
    fn reasoning_defaults_empty_and_roundtrips_on_complete() {
        let conn = memory_conn();
        insert_message_conn(
            &conn,
            "m1",
            "s1",
            "assistant",
            "",
            "pending",
            "deepseek-reasoner",
        )
        .expect("insert pending message");
        let rows = list_messages_conn(&conn, "s1").expect("list messages");
        assert_eq!(rows[0].reasoning, "", "insert 默认空 reasoning");

        complete_assistant_message_tx(
            &conn,
            "m1",
            "最终回答",
            &[],
            "deepseek-reasoner",
            None,
            "先分析问题，再作答",
        )
        .expect("complete assistant message");
        let rows = list_messages_conn(&conn, "s1").expect("list messages");
        assert_eq!(rows[0].content, "最终回答");
        assert_eq!(rows[0].reasoning, "先分析问题，再作答");

        // 当前话题段的最近消息只取 role/content：推理不进入模型上下文。
        let history = crate::repositories::chat::messages::recent_history_epoch_conn(&conn, "s1", 6, 0)
            .expect("recent history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].content, "最终回答");
        assert_eq!(history[0].role, "assistant");
    }
}
