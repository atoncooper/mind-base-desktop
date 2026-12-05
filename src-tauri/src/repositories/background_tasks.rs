//! 后台任务（run_background 进程 / run_command 命令）的持久化账本。
//!
//! 「后台任务」是运行时单元注册表里的短生命周期记录：进程结束、被释放或
//! 应用重启后，内存里就查不到了。这里把每一次登记、pid、日志路径和结束
//! 状态落到 SQLite，形成可按会话查询的历史；记录带 `session_id`，因此
//! 每个会话只看得到自己发起的任务，不会串会话。
//!
//! 表结构见 `infra::db::schema` 的 `background_tasks`：
//! - `status`：running | exited | failed | stopped | timeout | interrupted
//! - `kind`：background（run_background 进程）| command（run_command 命令）
//! - 日志正文不入库，只存 stdout/stderr 文件路径，面板按需读尾部。

use rusqlite::{params, Connection, OptionalExtension};

/// 一条后台任务历史记录（UI 口径：camelCase）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTaskRecord {
    pub task_id: String,
    pub session_id: String,
    pub kind: String,
    pub label: String,
    pub owner: String,
    pub pid: Option<u32>,
    pub status: String,
    pub exit_code: Option<i32>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub stdout_path: Option<String>,
    pub stderr_path: Option<String>,
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<BackgroundTaskRecord> {
    Ok(BackgroundTaskRecord {
        task_id: row.get(0)?,
        session_id: row.get(1)?,
        kind: row.get(2)?,
        label: row.get(3)?,
        owner: row.get(4)?,
        pid: row.get(5)?,
        status: row.get(6)?,
        exit_code: row.get(7)?,
        started_at: row.get(8)?,
        finished_at: row.get(9)?,
        stdout_path: row
            .get::<_, Option<String>>(10)?
            .filter(|path| !path.is_empty()),
        stderr_path: row
            .get::<_, Option<String>>(11)?
            .filter(|path| !path.is_empty()),
    })
}

const SELECT_COLUMNS: &str = "task_id, session_id, kind, label, owner, pid, status, exit_code, \
     started_at, finished_at, stdout_path, stderr_path";

/// 登记一条任务（同一 id 重登记会覆盖，用于重启后接管遗留进程）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_started(
    conn: &Connection,
    task_id: &str,
    session_id: &str,
    kind: &str,
    label: &str,
    owner: &str,
    pid: Option<u32>,
    started_at: i64,
    stdout_path: Option<&str>,
    stderr_path: Option<&str>,
) -> Result<(), String> {
    // 列是 NOT NULL DEFAULT ''，显式传空串而不是 NULL（INSERT 不吃 DEFAULT）。
    let stdout_path = stdout_path.unwrap_or("");
    let stderr_path = stderr_path.unwrap_or("");
    conn.execute(
        "INSERT OR REPLACE INTO background_tasks(
             task_id, session_id, kind, label, owner, pid, status, exit_code,
             started_at, finished_at, stdout_path, stderr_path)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, 'running', NULL, ?7, NULL, ?8, ?9)",
        params![
            task_id,
            session_id,
            kind,
            label,
            owner,
            pid,
            started_at,
            stdout_path,
            stderr_path
        ],
    )
    .map_err(|err| format!("failed to record background task: {err}"))?;
    Ok(())
}

/// 进程 spawn 成功后补写 pid（未拿到 pid 前先占位登记）。
pub(crate) fn set_pid(conn: &Connection, task_id: &str, pid: u32) -> Result<(), String> {
    conn.execute(
        "UPDATE background_tasks SET pid = ?2 WHERE task_id = ?1",
        params![task_id, pid],
    )
    .map_err(|err| format!("failed to record background task pid: {err}"))?;
    Ok(())
}

/// 补写 stdout / stderr 日志文件路径（供历史里回看输出）。
pub(crate) fn set_output_paths(
    conn: &Connection,
    task_id: &str,
    stdout_path: &str,
    stderr_path: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE background_tasks SET stdout_path = ?2, stderr_path = ?3 WHERE task_id = ?1",
        params![task_id, stdout_path, stderr_path],
    )
    .map_err(|err| format!("failed to record background task log paths: {err}"))?;
    Ok(())
}

/// 标记结束：status 为 exited / failed / stopped / timeout / interrupted。
pub(crate) fn mark_finished(
    conn: &Connection,
    task_id: &str,
    status: &str,
    exit_code: Option<i32>,
    finished_at: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE background_tasks
         SET status = ?2, exit_code = ?3, finished_at = ?4
         WHERE task_id = ?1",
        params![task_id, status, exit_code, finished_at],
    )
    .map_err(|err| format!("failed to finish background task record: {err}"))?;
    Ok(())
}

/// 某个会话已经结束的任务，按开始时间倒序。
pub(crate) fn list_history_conn(
    conn: &Connection,
    session_id: &str,
    limit: i64,
) -> Result<Vec<BackgroundTaskRecord>, String> {
    let sql = format!(
        "SELECT {SELECT_COLUMNS} FROM background_tasks
         WHERE session_id = ?1 AND status <> 'running'
         ORDER BY started_at DESC LIMIT ?2"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|err| format!("failed to list background task history: {err}"))?;
    let rows = statement
        .query_map(params![session_id, limit], row_to_record)
        .map_err(|err| format!("failed to query background task history: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to read background task history: {err}"))
}

/// 按 id 取一条（运行中或历史）记录。
pub(crate) fn get_conn(
    conn: &Connection,
    task_id: &str,
) -> Result<Option<BackgroundTaskRecord>, String> {
    let sql = format!("SELECT {SELECT_COLUMNS} FROM background_tasks WHERE task_id = ?1");
    conn.query_row(&sql, params![task_id], row_to_record)
        .optional()
        .map_err(|err| format!("failed to read background task: {err}"))
}

/// 启动时把上次进程遗留的 running 记录标记为 interrupted（应用重启后
/// 这些任务的子进程句柄已经丢了，不能再假装它们还在跑）。
pub(crate) fn reconcile(conn: &Connection, now: i64) -> Result<usize, String> {
    conn.execute(
        "UPDATE background_tasks SET status = 'interrupted', finished_at = ?1
         WHERE status = 'running'",
        params![now],
    )
    .map_err(|err| format!("failed to reconcile background tasks: {err}"))
}

/// 历史记录清理：按时间保留 + 每会话条数上限，避免长期使用无限增长。
pub(crate) fn prune(
    conn: &Connection,
    cutoff: i64,
    keep_per_session: i64,
) -> Result<usize, String> {
    let mut removed = conn
        .execute(
            "DELETE FROM background_tasks WHERE started_at < ?1 AND status <> 'running'",
            params![cutoff],
        )
        .map_err(|err| format!("failed to prune background task history: {err}"))?;
    removed += conn
        .execute(
            "DELETE FROM background_tasks WHERE task_id IN (
                 SELECT task_id FROM (
                     SELECT task_id,
                            ROW_NUMBER() OVER (
                                PARTITION BY session_id ORDER BY started_at DESC, rowid DESC
                            ) AS seq
                     FROM background_tasks WHERE status <> 'running'
                 ) WHERE seq > ?1
             )",
            params![keep_per_session],
        )
        .map_err(|err| format!("failed to cap background task history: {err}"))?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_conn() -> Connection {
        let conn = Connection::open_in_memory().expect("in-memory db");
        conn.execute_batch(crate::infra::db::SCHEMA_SQL)
            .expect("schema");
        conn
    }

    fn start(conn: &Connection, id: &str, session: &str, started_at: i64) {
        record_started(
            conn,
            id,
            session,
            "background",
            "dev server",
            "run-1",
            None,
            started_at,
            Some("/tmp/out.log"),
            Some("/tmp/err.log"),
        )
        .expect("record");
    }

    #[test]
    fn history_is_isolated_per_session() {
        let conn = fresh_conn();
        start(&conn, "t1", "s1", 100);
        start(&conn, "t2", "s2", 200);
        mark_finished(&conn, "t1", "exited", Some(0), 160).expect("finish");

        let s1 = list_history_conn(&conn, "s1", 20).expect("s1");
        assert_eq!(s1.len(), 1);
        assert_eq!(s1[0].task_id, "t1");
        assert_eq!(s1[0].status, "exited");
        assert_eq!(s1[0].exit_code, Some(0));
        assert_eq!(s1[0].stdout_path.as_deref(), Some("/tmp/out.log"));

        let s2 = list_history_conn(&conn, "s2", 20).expect("s2");
        assert!(s2.is_empty(), "running tasks are not history yet");
    }

    #[test]
    fn get_returns_live_record_and_reconcile_marks_interrupted() {
        let conn = fresh_conn();
        start(&conn, "t1", "s1", 100);
        set_pid(&conn, "t1", 4242).expect("pid");
        set_output_paths(&conn, "t1", "/tmp/o", "/tmp/e").expect("paths");
        let live = get_conn(&conn, "t1").expect("get").expect("row");
        assert_eq!(live.status, "running");
        assert_eq!(live.pid, Some(4242));

        let marked = reconcile(&conn, 999).expect("reconcile");
        assert_eq!(marked, 1);
        let stale = get_conn(&conn, "t1").expect("get").expect("row");
        assert_eq!(stale.status, "interrupted");
        assert_eq!(stale.finished_at, Some(999));
    }

    #[test]
    fn prune_keeps_recent_history_and_never_drops_running_rows() {
        let conn = fresh_conn();
        for index in 0..6 {
            let id = format!("old-{index}");
            start(&conn, &id, "s1", 100 + index);
            mark_finished(&conn, &id, "exited", Some(0), 100 + index).expect("finish");
        }
        // 运行中的任务即使很旧也不能被时间淘汰。
        start(&conn, "live", "s1", 10);

        let removed = prune(&conn, 104, 100).expect("prune by age");
        assert_eq!(removed, 4);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM background_tasks", [], |row| row.get(0))
            .expect("count");
        assert_eq!(kept, 3, "two recent history rows + one running row");

        let conn = fresh_conn();
        for index in 0..6 {
            let id = format!("t-{index}");
            start(&conn, &id, "s1", 100 + index);
            mark_finished(&conn, &id, "exited", Some(0), 100 + index).expect("finish");
        }
        let removed = prune(&conn, 0, 3).expect("prune by cap");
        assert_eq!(removed, 3);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM background_tasks", [], |row| row.get(0))
            .expect("count");
        assert_eq!(kept, 3);
    }
}
