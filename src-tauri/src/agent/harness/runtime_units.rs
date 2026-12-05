//! 运行时单元注册表：AI 触发的后台任务（run_background 进程）与终端命令
//! 统一登记、可查、可停。
//!
//! 「线程管理」的落点：任何 agent 派生出来的长活都在这里留一条记录，UI 可按
//! 会话查看并中止，且有限流上限，避免 AI 一次开几十个进程把机器拖垮。后台
//! 子代理属于「团队」，由 harness::tasks 管理，不在这里登记。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// 同时允许运行的终端命令数量上限。
pub const MAX_RUNNING_COMMANDS: usize = 4;
/// 同时允许运行的后台进程数量上限（脚本 / 项目服务等，独立于 agent）。
pub const MAX_RUNNING_BACKGROUND: usize = 8;
/// 任何命令绝对空闲上限（超过即释放）。
pub const ABSOLUTE_IDLE_SECS: i64 = 1800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Command,
    /// 后台进程：run_background 启动的脚本/项目/服务（与同步命令区分）。
    Background,
}

impl Unit {
    /// 记录年龄：没有活动记录时回退到创建时间。
    fn created_or_now(&self) -> i64 {
        if self.last_used > 0 { self.last_used } else { self.started_at }
    }
}

impl UnitKind {
    fn as_str(self) -> &'static str {
        match self {
            UnitKind::Command => "command",
            UnitKind::Background => "background",
        }
    }
}

#[derive(Debug, Clone)]
struct Unit {
    id: String,
    kind: UnitKind,
    label: String,
    session_id: String,
    /// 申请方：agent run id（main / backend-3 …）。
    owner: String,
    pid: Option<u32>,
    started_at: i64,
    /// 最近一次活动（输出/心跳）时间，空闲回收用。
    last_used: i64,
    /// 命令的 stdout / stderr 日志文件（Agent 单元为空）：供后台任务面板看输出。
    stdout_path: Option<String>,
    stderr_path: Option<String>,
}

/// UI-facing snapshot.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeUnitView {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub session_id: String,
    /// 申请方（agent run id）。
    pub owner: String,
    pub pid: Option<u32>,
    pub started_at: i64,
    pub elapsed_secs: u64,
    /// 空闲秒数（距上次活动）。
    pub idle_secs: u64,
    /// 命令输出日志（相对路径；Agent 单元为空）。
    pub stdout_path: Option<String>,
    pub stderr_path: Option<String>,
}

static UNITS: OnceLock<Mutex<HashMap<String, Unit>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<String, Unit>> {
    UNITS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 后台任务历史账本（SQLite，按会话隔离）。`init` 时注入；未初始化
/// （单元测试等）时只写内存注册表，历史落库静默跳过。
static DB: OnceLock<crate::infra::db::Db> = OnceLock::new();

fn with_conn(f: impl FnOnce(&rusqlite::Connection)) {
    let Some(db) = DB.get() else {
        return;
    };
    let Ok(conn) = db.conn.lock() else {
        return;
    };
    f(&conn);
}

fn record_started(unit: &Unit) {
    with_conn(|conn| {
        if let Err(err) = crate::repositories::background_tasks::record_started(
            conn,
            &unit.id,
            &unit.session_id,
            unit.kind.as_str(),
            &unit.label,
            &unit.owner,
            unit.pid,
            unit.started_at,
            unit.stdout_path.as_deref(),
            unit.stderr_path.as_deref(),
        ) {
            crate::infra::logging::warn("process", &err);
        }
    });
}

fn record_pid(id: &str, pid: u32) {
    with_conn(|conn| {
        let _ = crate::repositories::background_tasks::set_pid(conn, id, pid);
    });
}

fn record_output_paths(id: &str, stdout: &std::path::Path, stderr: &std::path::Path) {
    with_conn(|conn| {
        let _ = crate::repositories::background_tasks::set_output_paths(
            conn,
            id,
            &stdout.to_string_lossy(),
            &stderr.to_string_lossy(),
        );
    });
}

fn record_finished(id: &str, status: &str, exit_code: Option<i32>) {
    with_conn(|conn| {
        let _ = crate::repositories::background_tasks::mark_finished(
            conn,
            id,
            status,
            exit_code,
            now_secs(),
        );
    });
}

fn running_of(kind: UnitKind) -> usize {
    registry()
        .lock()
        .map(|map| map.values().filter(|unit| unit.kind == kind).count())
        .unwrap_or(0)
}

/// 以指定 owner（agent run id）申请一个进程/任务名额。
pub fn register_owned(
    kind: UnitKind,
    label: &str,
    session_id: &str,
    owner: &str,
    pid: Option<u32>,
) -> Result<String, String> {
    let id = format!("run-{}", &crate::infra::db::local_id()[..10]);
    register_with_id_owned(&id, kind, label, session_id, owner, pid)?;
    Ok(id)
}

/// 当前线程所属的 agent run id（管理员据此判断申请方是否还活着）。
pub fn default_owner() -> String {
    crate::agent::harness::live_agents::current_id().unwrap_or_else(|| "core".to_string())
}

/// 用指定 id 登记（恢复上次运行接管的进程时沿用原 id）。
pub fn register_with_id_owned(
    id: &str,
    kind: UnitKind,
    label: &str,
    session_id: &str,
    owner: &str,
    pid: Option<u32>,
) -> Result<(), String> {
    let limit = match kind {
        UnitKind::Command => MAX_RUNNING_COMMANDS,
        UnitKind::Background => MAX_RUNNING_BACKGROUND,
    };
    if running_of(kind) >= limit {
        let what = match kind {
            UnitKind::Command => "终端命令",
            UnitKind::Background => "后台进程",
        };
        return Err(format!(
            "同时运行的{what}已达上限（{limit} 个），请先停止或等待完成"
        ));
    }
    let now = now_secs();
    let unit = Unit {
        id: id.to_string(),
        kind,
        label: label.trim().chars().take(160).collect(),
        session_id: session_id.to_string(),
        owner: owner.to_string(),
        pid,
        started_at: now,
        last_used: now,
        stdout_path: None,
        stderr_path: None,
    };
    if let Ok(mut map) = registry().lock() {
        map.insert(id.to_string(), unit.clone());
    }
    persist();
    // 历史账本：登记即落库，之后 pid/日志/结束状态逐步补写。
    record_started(&unit);
    Ok(())
}

/// 命令 spawn 之后补写 pid（进程树终止用）。
/// 命令启动后登记 stdout / stderr 日志路径（后台任务面板用于展开查看输出）。
pub fn set_output_paths(id: &str, stdout: &std::path::Path, stderr: &std::path::Path) {
    if let Ok(mut map) = registry().lock() {
        if let Some(unit) = map.get_mut(id) {
            unit.stdout_path = Some(stdout.to_string_lossy().to_string());
            unit.stderr_path = Some(stderr.to_string_lossy().to_string());
            unit.last_used = now_secs();
        }
    }
    record_output_paths(id, stdout, stderr);
}

pub fn set_pid(id: &str, pid: u32) {
    if let Ok(mut map) = registry().lock() {
        if let Some(unit) = map.get_mut(id) {
            unit.pid = Some(pid);
            unit.last_used = now_secs();
        }
    }
    persist();
    record_pid(id, pid);
}

/// 心跳：命令有输出 / 任务有进展时刷新空闲计时。
pub fn touch(id: &str) {
    if let Ok(mut map) = registry().lock() {
        if let Some(unit) = map.get_mut(id) {
            unit.last_used = now_secs();
        }
    }
}

/// 单元结束（正常退出）时移除登记，历史记为 exited。
pub fn finish(id: &str) {
    finish_with(id, "exited", None);
}

/// 带结果地结束一个单元：从「运行中」面板移除，同时把结束状态写进历史账本。
///
/// `status` 取 exited / failed / stopped / timeout；`exit_code` 能拿到就记，
/// 被信号杀掉或未拿到时传 None。
pub fn finish_with(id: &str, status: &str, exit_code: Option<i32>) {
    // 只有「本次调用真正把单元从运行中移除」时才写结束状态：进程被手动
    // 释放后，后台监视线程随后也会看到子进程退出再调一次，若无条件写库会
    // 把 stopped 覆盖成 exited。existed=false 说明结束态已经记过了。
    let existed = registry()
        .lock()
        .map(|mut map| map.remove(id).is_some())
        .unwrap_or(false);
    persist();
    if existed {
        record_finished(id, status, exit_code);
    }
}

/// 当前所有运行中的单元，按开始时间倒序。
pub fn list() -> Vec<RuntimeUnitView> {
    let now = now_secs();
    let mut rows: Vec<RuntimeUnitView> = registry()
        .lock()
        .map(|map| {
            map.values()
                .map(|unit| RuntimeUnitView {
                    id: unit.id.clone(),
                    kind: unit.kind.as_str().to_string(),
                    label: unit.label.clone(),
                    session_id: unit.session_id.clone(),
                    owner: unit.owner.clone(),
                    pid: unit.pid,
                    started_at: unit.started_at,
                    elapsed_secs: (now - unit.started_at).max(0) as u64,
                    idle_secs: (now - unit.last_used).max(0) as u64,
                    stdout_path: unit.stdout_path.clone(),
                    stderr_path: unit.stderr_path.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    rows.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    rows
}

/// 停止一个单元：要求已拿到 pid，然后杀整个进程树并记为 stopped。
pub fn stop(id: &str) -> Result<(), String> {
    let unit = registry()
        .lock()
        .ok()
        .and_then(|map| map.get(id).cloned())
        .ok_or_else(|| "该任务已结束".to_string())?;
    let pid = unit.pid.ok_or_else(|| "该任务没有可终止的进程".to_string())?;
    kill_process_tree(pid);
    finish_with(id, "stopped", None);
    Ok(())
}

/// 只停止某个会话发起的任务（后台任务面板按会话隔离，避免误杀其它会话）。
pub fn stop_all_for_session(session_id: &str) -> usize {
    let ids: Vec<String> = registry()
        .lock()
        .map(|map| {
            map.values()
                .filter(|unit| unit.session_id == session_id)
                .map(|unit| unit.id.clone())
                .collect()
        })
        .unwrap_or_default();
    let mut stopped = 0;
    for id in ids {
        if stop(&id).is_ok() {
            stopped += 1;
        }
    }
    stopped
}

/// 停止全部。
pub fn stop_all() -> usize {
    let ids: Vec<String> = registry()
        .lock()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    let mut stopped = 0;
    for id in ids {
        if stop(&id).is_ok() {
            stopped += 1;
        }
    }
    stopped
}

fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::process::{Command, Stdio};
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        use std::process::{Command, Stdio};
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

// ---------------------------------------------------------------------------
// 管理员（process admin）：记录册 + 空闲回收 + 退出清理
// ---------------------------------------------------------------------------

/// 记录册所在的数据目录（启动时 init 设置）。
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

fn ledger_path() -> Option<PathBuf> {
    DATA_DIR.get().map(|dir| dir.join("process-ledger.json"))
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LedgerEntry {
    id: String,
    kind: String,
    label: String,
    session_id: String,
    owner: String,
    pid: Option<u32>,
    started_at: i64,
    /// 日志路径：重启接管后仍可在面板里回看输出（旧记录册没有这两个字段）。
    #[serde(default)]
    stdout_path: Option<String>,
    #[serde(default)]
    stderr_path: Option<String>,
}

/// 把当前记录册写到磁盘（崩溃后下次启动据此清理孤儿进程）。
fn persist() {
    let Some(path) = ledger_path() else {
        return;
    };
    let Ok(map) = registry().lock() else {
        return;
    };
    let entries: Vec<LedgerEntry> = map
        .values()
        .map(|unit| LedgerEntry {
            id: unit.id.clone(),
            kind: unit.kind.as_str().to_string(),
            label: unit.label.clone(),
            session_id: unit.session_id.clone(),
            owner: unit.owner.clone(),
            pid: unit.pid,
            started_at: unit.started_at,
            stdout_path: unit.stdout_path.clone(),
            stderr_path: unit.stderr_path.clone(),
        })
        .collect();
    if let Ok(raw) = serde_json::to_string_pretty(&entries) {
        let _ = std::fs::write(path, raw);
    }
}

/// 历史保留窗口：30 天；每个会话最多保留 200 条已结束记录。
const HISTORY_RETENTION_SECS: i64 = 30 * 24 * 60 * 60;
const HISTORY_KEEP_PER_SESSION: i64 = 200;

/// 启动管理员：接上历史账本、清理上次遗留的进程、启动空闲回收线程。
pub fn init(data_dir: &std::path::Path, db: crate::infra::db::Db) {
    let _ = DATA_DIR.set(data_dir.to_path_buf());
    let _ = DB.set(db);
    // 先把上次运行遗留的 running 记录标成 interrupted（子进程句柄已丢），
    // 下一句 recover_leftovers 再把仍存活、能从记录册接管的进程恢复成 running。
    with_conn(|conn| {
        let now = now_secs();
        let _ = crate::repositories::background_tasks::reconcile(conn, now);
        let _ = crate::repositories::background_tasks::prune(
            conn,
            now - HISTORY_RETENTION_SECS,
            HISTORY_KEEP_PER_SESSION,
        );
    });
    recover_leftovers();
    let _ = std::thread::Builder::new()
        .name("process-admin".to_string())
        .spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(30));
            reap_stale();
            persist();
        });
}

/// 上次运行崩溃/被杀时留下的进程：按记录册逐个接管，避免成为孤儿。
///
/// - 上一轮遗留的进程**不自动杀**：它们可能仍在正常运行（用户正在用的 dev
///   server / 后台任务）；
/// - 接管时保留原来的单元 id、会话、申请方与日志路径，所以它仍然只出现在
///   **发起它的那个会话**的后台任务面板里；历史账本里被 reconcile 标成
///   interrupted 的记录同时恢复成 running；
/// - pid 已死的记录保持 interrupted，作为历史保留。
fn recover_leftovers() {
    let Some(path) = ledger_path() else {
        return;
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return;
    };
    let entries: Vec<LedgerEntry> = serde_json::from_str(&raw).unwrap_or_default();
    if entries.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let mut recovered: Vec<Unit> = Vec::new();
    if let Ok(mut map) = registry().lock() {
        for entry in &entries {
            let Some(pid) = entry.pid else {
                continue;
            };
            let kind = match entry.kind.as_str() {
                "command" => UnitKind::Command,
                "background" => UnitKind::Background,
                _ => continue,
            };
            if !pid_alive(pid) {
                continue;
            }
            let unit = Unit {
                id: entry.id.clone(),
                kind,
                label: format!("[上次遗留] {}", entry.label),
                session_id: if entry.session_id.trim().is_empty() {
                    "legacy".to_string()
                } else {
                    entry.session_id.clone()
                },
                owner: if entry.owner.trim().is_empty() {
                    "legacy".to_string()
                } else {
                    entry.owner.clone()
                },
                pid: Some(pid),
                started_at: entry.started_at,
                last_used: now_secs(),
                stdout_path: entry.stdout_path.clone(),
                stderr_path: entry.stderr_path.clone(),
            };
            map.insert(unit.id.clone(), unit.clone());
            recovered.push(unit);
        }
    }
    if !recovered.is_empty() {
        // 历史账本里刚被标记 interrupted 的活进程恢复成 running。
        for unit in &recovered {
            record_started(unit);
        }
        crate::infra::logging::info(
            "process",
            &format!(
                "已接管上次运行遗留的 {} 个进程（按会话保留在后台任务面板）",
                recovered.len()
            ),
        );
        // 重写记录册：只留真正接管的活进程，死进程不再重复扫描。
        persist();
    }
}

/// 空闲回收：owner 已不在运行（或空闲过久）的命令/任务直接释放。
/// 返回被释放的 id。
/// 巡检记录册：只清理「进程已经不在」的残留记录，**不杀仍在运行的进程**。
/// 正在运行的代码进程（编译、测试、dev server）即使长时间没有输出，
/// 也不属于孤儿，继续保留，等它自然结束或被显式释放。
pub fn reap_stale() -> Vec<String> {
    let now = now_secs();
    let candidates: Vec<(String, Option<u32>, i64)> = registry()
        .lock()
        .map(|map| {
            map.values()
                .filter(|unit| {
                    // 命令：pid 消失即作废；后台进程：没有监视线程的（例如重启
                    // 接管的遗留进程）也在这里发现退出，历史才不会永远 running。
                    unit.kind == UnitKind::Command || unit.kind == UnitKind::Background
                })
                .map(|unit| (unit.id.clone(), unit.pid, now - unit.created_or_now()))
                .collect()
        })
        .unwrap_or_default();
    let mut removed = Vec::new();
    for (id, pid, age) in candidates {
        // pid 已消失 → 记录作废；从未拿到 pid 且过了很久 → 视为未启动成功。
        // 后台进程没有空闲上限（dev server 可以一直跑），只按 pid 存活判断。
        let stale = match pid {
            Some(pid) => !pid_alive(pid),
            None => age >= ABSOLUTE_IDLE_SECS,
        };
        if stale {
            finish_with(&id, "exited", None);
            removed.push(id);
        }
    }
    if !removed.is_empty() {
        crate::infra::logging::info(
            "process",
            &format!("管理员清理了 {} 条已结束的进程记录", removed.len()),
        );
    }
    removed
}

/// 某个 agent 被撤销 / 结束时，杀掉它申请的命令（这是显式终止，不算误杀）。
pub fn kill_owned(session_id: &str, owner: &str) -> usize {
    let ids: Vec<(String, Option<u32>)> = registry()
        .lock()
        .map(|map| {
            map.values()
                .filter(|unit| {
                    unit.kind == UnitKind::Command
                        && unit.session_id == session_id
                        && unit.owner == owner
                })
                .map(|unit| (unit.id.clone(), unit.pid))
                .collect()
        })
        .unwrap_or_default();
    let mut killed = 0;
    for (id, pid) in &ids {
        if let Some(pid) = pid {
            kill_process_tree(*pid);
        }
        finish(id);
        killed += 1;
    }
    killed
}

/// Windows: tasklist 探测 pid 是否还活着；Unix: kill -0。
pub(crate) fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use std::process::{Command, Stdio};
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output();
        return output
            .map(|out| {
                let text = String::from_utf8_lossy(&out.stdout);
                text.to_ascii_lowercase().contains(&format!("\"{pid}\""))
                    || text.contains(&format!(",{pid},"))
            })
            .unwrap_or(true);
    }
    #[cfg(not(windows))]
    {
        use std::process::Stdio;
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(true)
    }
}
#[cfg(test)]
pub(crate) fn set_last_used_for_test(id: &str, idle_secs: i64) {
    if let Ok(mut map) = registry().lock() {
        if let Some(unit) = map.get_mut(id) {
            unit.last_used = now_secs() - idle_secs;
        }
    }
}

/// 应用退出：杀掉所有命令进程（后台进程 / 后台 Agent 由生命周期自然结束）。
///
/// 只清理命令单元并标记 stopped；`run_background` 的进程是有意长驻的
/// （dev server / 训练任务），记录册保留它们，下次启动可整体接管，历史账本
/// 里则按会话继续可见。
pub fn shutdown_all() {
    let commands: Vec<(String, u32)> = registry()
        .lock()
        .map(|map| {
            map.values()
                .filter(|unit| unit.kind == UnitKind::Command)
                .filter_map(|unit| unit.pid.map(|pid| (unit.id.clone(), pid)))
                .collect()
        })
        .unwrap_or_default();
    for (id, pid) in commands {
        record_finished(&id, "stopped", None);
        kill_process_tree(pid);
        if let Ok(mut map) = registry().lock() {
            map.remove(&id);
        }
    }
    // 保留后台任务的记录册（不要 remove 文件）：下次启动 recover_leftovers
    // 会把仍存活的进程按原会话接管回来。
    persist();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试串行化：注册表是全局的，并行跑会互相占满槽位。
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn register_unit(kind: UnitKind, label: &str, session: &str) -> Result<String, String> {
        register_owned(kind, label, session, "test-owner", None)
    }

    #[cfg(windows)]
    #[test]
    fn running_process_is_not_an_orphan() {
        let _g = guard();
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("mb-admin-{}", crate::infra::db::local_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).expect("log dir");
        let cwd = dir.clone();
        let logs2 = logs.clone();
        let handle = std::thread::spawn(move || {
            crate::toolkit::process::run_to_files_tracked(
                "powershell",
                &[
                    "-NoProfile".to_string(),
                    "-Command".to_string(),
                    "Start-Sleep -Milliseconds 1200".to_string(),
                ],
                &cwd,
                Duration::from_secs(10),
                &logs2,
                "admin-test",
                Some(("s-admin-orphan", "long-build")),
            )
        });
        // 等它真正跑起来（拿到 pid），并取出管理员给它的记录 id
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut unit_id = None;
        while Instant::now() < deadline {
            if let Some(unit) = list()
                .into_iter()
                .find(|unit| unit.pid.is_some() && unit.session_id == "s-admin-orphan")
            {
                unit_id = Some(unit.id);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let unit_id = unit_id.expect("command should be registered with a pid");
        // 假装很久没输出：进程仍在运行 → 不得回收
        set_last_used_for_test(&unit_id, ABSOLUTE_IDLE_SECS + 60);
        let reaped = reap_stale();
        assert!(!reaped.contains(&unit_id), "running process must survive");
        let capture = handle.join().expect("thread").expect("command ok");
        assert!(!capture.timed_out);
        let _ = std::fs::remove_dir_all(&dir);
        finish(&unit_id);
    }

    #[cfg(windows)]
    #[test]
    fn kill_owned_terminates_commands_of_revoked_agent() {
        let _g = guard();
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("mb-own-{}", crate::infra::db::local_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).expect("log dir");
        let cwd = dir.clone();
        let logs2 = logs.clone();
        let handle = std::thread::spawn(move || {
            crate::toolkit::process::run_to_files_tracked(
                "powershell",
                &[
                    "-NoProfile".to_string(),
                    "-Command".to_string(),
                    "Start-Sleep -Seconds 20".to_string(),
                ],
                &cwd,
                Duration::from_secs(60),
                &logs2,
                "owned-test",
                Some(("s-owner", "sleep-20")),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut pid_seen = false;
        while Instant::now() < deadline {
            if list().iter().any(|unit| unit.pid.is_some() && unit.owner == "core") {
                pid_seen = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(pid_seen, "command should register with owner");
        let killed = kill_owned("s-owner", &default_owner());
        assert!(killed >= 1, "owned command should be killed");
        std::thread::sleep(Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = handle;
    }

    #[test]
    fn command_cap_is_enforced_and_released() {
        let _g = guard();
        let mut ids = Vec::new();
        // 逐条登记直到触发上限（不受其它残留影响）。
        loop {
            match register_unit(UnitKind::Command, "cap-probe", "s") {
                Ok(id) => ids.push(id),
                Err(err) => {
                    assert!(err.contains("上限"), "unexpected error: {err}");
                    break;
                }
            }
            assert!(ids.len() <= MAX_RUNNING_COMMANDS, "cap never fired");
        }
        assert_eq!(ids.len(), MAX_RUNNING_COMMANDS);
        for id in ids {
            finish(&id);
        }
        let again = register_unit(UnitKind::Command, "again", "s").expect("register after release");
        finish(&again);
    }

    #[cfg(windows)]
    #[test]
    fn tracked_command_registers_and_finishes() {
        let _g = guard();
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("mb-rt-{}", crate::infra::db::local_id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).expect("log dir");
        let cwd = dir.clone();
        let logs2 = logs.clone();
        let handle = std::thread::spawn(move || {
            crate::toolkit::process::run_to_files_tracked(
                "powershell",
                &[
                    "-NoProfile".to_string(),
                    "-Command".to_string(),
                    "Start-Sleep -Milliseconds 800".to_string(),
                ],
                &cwd,
                Duration::from_secs(10),
                &logs2,
                "rt-test",
                Some(("session-rt", "sleep-800ms")),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = false;
        while Instant::now() < deadline {
            if list().iter().any(|unit| unit.label == "sleep-800ms") {
                seen = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(seen, "command should be registered while running");
        let capture = handle.join().expect("thread").expect("command ok");
        assert!(!capture.timed_out);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if !list().iter().any(|unit| unit.label == "sleep-800ms") {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(
            !list().iter().any(|unit| unit.label == "sleep-800ms"),
            "command should be unregistered after exit"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_and_finish_roundtrip() {
        let _g = guard();
        let id = register_unit(UnitKind::Background, "demo task", "session-1").expect("register");
        let row = list()
            .into_iter()
            .find(|unit| unit.id == id)
            .expect("unit listed");
        assert_eq!(row.kind, "background");
        assert_eq!(row.label, "demo task");
        finish(&id);
        assert!(!list().iter().any(|unit| unit.id == id));
    }
}
