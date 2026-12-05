//! Workspaces: the project folders the user has opened (Codex-style).
//!
//! A workspace is the folder a conversation is developed in. The list is only
//! a recency index for the UI — the binding itself lives on the session
//! (`chat_sessions.workspace_dir`), so tools keep resolving a plain path.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use tauri::State;

use crate::infra::db::{self, Db};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRow {
    pub id: String,
    pub name: String,
    pub path: String,
    pub created_at: i64,
    pub last_opened_at: i64,
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Strip the Windows verbatim prefix so stored paths match what users type and
/// what sessions store ("D:\\code\\x", not "\\\\?\\D:\\code\\x").
pub(crate) fn plain_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy().to_string();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    raw
}

/// Display name of a folder: its last path segment.
pub(crate) fn default_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let segment = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    if segment.is_empty() {
        trimmed.to_string()
    } else {
        segment.to_string()
    }
}

fn row_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkspaceRow> {
    Ok(WorkspaceRow {
        id: row.get(0)?,
        name: row.get(1)?,
        path: row.get(2)?,
        created_at: row.get(3)?,
        last_opened_at: row.get(4)?,
    })
}

pub(crate) fn list_conn(conn: &Connection) -> Result<Vec<WorkspaceRow>, String> {
    let mut statement = conn
        .prepare(
            "SELECT id, name, path, created_at, last_opened_at FROM workspaces
             ORDER BY last_opened_at DESC, name ASC",
        )
        .map_err(|err| format!("failed to list workspaces: {err}"))?;
    let rows = statement
        .query_map([], row_from)
        .map_err(|err| format!("failed to query workspaces: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read workspaces: {err}"))
}

/// Register (or refresh) a folder as a workspace and mark it most recent.
pub(crate) fn upsert_conn(conn: &Connection, path: &str) -> Result<WorkspaceRow, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("workspace 路径不能为空".to_string());
    }
    let now = now_secs();
    conn.execute(
        "INSERT INTO workspaces(id, name, path, created_at, last_opened_at)
         VALUES(?1, ?2, ?3, ?4, ?4)
         ON CONFLICT(path) DO UPDATE SET last_opened_at = excluded.last_opened_at",
        params![db::local_id(), default_name(path), path, now],
    )
    .map_err(|err| format!("failed to upsert workspace: {err}"))?;
    get_by_path_conn(conn, path)?.ok_or_else(|| "workspace 写入失败".to_string())
}

fn get_by_path_conn(conn: &Connection, path: &str) -> Result<Option<WorkspaceRow>, String> {
    conn.query_row(
        "SELECT id, name, path, created_at, last_opened_at FROM workspaces WHERE path = ?1",
        params![path],
        row_from,
    )
    .optional()
    .map_err(|err| format!("failed to read workspace: {err}"))
}

#[tauri::command]
pub fn workspace_list(db: State<'_, Db>) -> Result<Vec<WorkspaceRow>, String> {
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    list_conn(&conn)
}

/// Open a folder as a workspace: validates it, records recency, returns the row.
#[tauri::command]
pub fn workspace_open(db: State<'_, Db>, path: String) -> Result<WorkspaceRow, String> {
    let folder = std::path::PathBuf::from(path.trim());
    if !folder.is_dir() {
        return Err(format!("文件夹不存在：{}", folder.display()));
    }
    let canonical = std::fs::canonicalize(&folder)
        .map(|path| plain_path(&path))
        .unwrap_or_else(|_| plain_path(&folder));
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    upsert_conn(&conn, &canonical)
}

#[tauri::command]
pub fn workspace_rename(db: State<'_, Db>, id: String, name: String) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("名称不能为空".to_string());
    }
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    let updated = conn
        .execute(
            "UPDATE workspaces SET name = ?2 WHERE id = ?1",
            params![id, name],
        )
        .map_err(|err| format!("failed to rename workspace: {err}"))?;
    if updated == 0 {
        return Err("工作区不存在".to_string());
    }
    Ok(())
}

/// Forget a workspace from the recency list (never touches files on disk).
#[tauri::command]
pub fn workspace_remove(db: State<'_, Db>, id: String) -> Result<(), String> {
    let conn = db
        .conn
        .lock()
        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
    conn.execute("DELETE FROM workspaces WHERE id = ?1", params![id])
        .map_err(|err| format!("failed to remove workspace: {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_conn() -> (Connection, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("mbwsp-{}", db::local_id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let mut conn = Connection::open_in_memory().expect("open");
        crate::infra::db::schema_for_tests(&mut conn).expect("schema");
        (conn, dir)
    }

    #[test]
    fn names_come_from_the_folder_and_upsert_refreshes_recency() {
        assert_eq!(default_name("D:/code/app"), "app");
        assert_eq!(default_name("/home/me/proj/"), "proj");

        let (conn, dir) = temp_conn();
        let path = dir.to_string_lossy().to_string();
        let first = upsert_conn(&conn, &path).expect("upsert");
        assert_eq!(first.path, path);
        // Same path twice stays one row.
        let second = upsert_conn(&conn, &path).expect("upsert again");
        assert_eq!(first.id, second.id);
        assert_eq!(list_conn(&conn).expect("list").len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
