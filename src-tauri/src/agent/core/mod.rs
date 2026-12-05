//! Conversation sessions + grounded streaming chat turns.
//!
//! Mirrors the backend's chat stack in local terms: `chat_sessions` /
//! `chat_messages` SQLite tables replace MySQL+Mongo; the SSE frame protocol
//! becomes a Tauri `Channel<ChatEvent>` (`chunk` → `sources` → `done`, with
//! `error` on failure and a `title` side-event for auto-naming). Retrieval
//! reuses the ingestion embedding client and vector store; the answer is one
//! streamed completion over [system, last-6-messages history, grounded user
//! turn], with 【文档标题】-style citations.
//!
//! 数据访问约定：本模块不写 SQL——所有 chat_sessions / chat_messages /
//! session_summary_docs 的读写都在 crate::repositories::chat::* 里。

pub(crate) mod context;
pub(crate) mod relevance;
mod history;
mod images;
mod sessions;
mod live;
mod streaming;
mod summary;
pub(crate) mod types;

// Commands are re-exported with the `#[tauri::command]` wrapper macros they
// generate, so `generate_handler!` keeps resolving them via this path.
pub use self::history::chat_history;
pub use self::history::{__cmd__chat_history, __tauri_command_name_chat_history};
pub use self::sessions::{
    chat_session_create, chat_session_delete, chat_session_rename,     chat_session_set_workspace,
};
pub use self::sessions::{chat_new_topic, chat_sessions_list, stop_chat};
pub(crate) use self::sessions::workspace_of_conn;
pub(crate) use crate::repositories::chat::sessions::{git_baseline_of, list_file_edits, FileEditRow};
pub use self::sessions::{
    __cmd__chat_session_create, __cmd__chat_session_delete, __cmd__chat_session_rename,
    __cmd__chat_session_set_workspace, __cmd__chat_sessions_list,
    __cmd__stop_chat,
    __tauri_command_name_chat_session_create, __tauri_command_name_chat_session_delete,
    __tauri_command_name_chat_session_rename, __tauri_command_name_chat_session_set_workspace,
    __tauri_command_name_chat_sessions_list, __tauri_command_name_stop_chat,
    __cmd__chat_new_topic, __tauri_command_name_chat_new_topic,
};
pub use self::streaming::chat_ask;
pub use self::streaming::{__cmd__chat_ask, __tauri_command_name_chat_ask};
pub use self::summary::{chat_summarize, chat_summary_get};
pub use self::summary::{
    __cmd__chat_summarize, __cmd__chat_summary_get, __tauri_command_name_chat_summarize,
    __tauri_command_name_chat_summary_get,
};
pub(crate) use self::context::format_context_blocks;
pub(crate) use self::live::chat_live_state;
#[doc(hidden)]
pub(crate) use self::live::{__cmd__chat_live_state, __tauri_command_name_chat_live_state};
pub(crate) use self::sessions::epoch_to_date;
