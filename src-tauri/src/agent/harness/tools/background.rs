//! 后台任务工具：把「脚本 / 项目服务 / 任意程序」作为后台进程跑起来。
//!
//! 与其它概念的区别：
//! - 后台任务 = 本工具启动的**独立进程**（shell 脚本、Python/Node 程序、项目 dev server…），
//!   立即返回、持续在后台运行，可查输出、可停止；
//! - 执行命令 = run_command（同步、有超时、等待结果）；
//! - 后台 Agent = spawn_agent(background=true)，属于「团队」，不是后台任务。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use super::common::spec;
use super::super::registry::{LocalTool, ToolContext, ToolOutput, ToolSpec};

/// 按扩展名推断解释器；返回 (program, 额外参数前缀)。
fn infer_interpreter(file: &Path) -> (String, Vec<String>) {
    let ext = file
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "ps1" => ("pwsh".to_string(), vec!["-NoProfile".into(), "-NoLogo".into(), "-File".into()]),
        "sh" | "bash" => ("bash".to_string(), Vec::new()),
        "py" => ("python".to_string(), Vec::new()),
        "js" | "mjs" | "cjs" => ("node".to_string(), Vec::new()),
        "cmd" | "bat" => ("cmd".to_string(), vec!["/C".into()]),
        _ => (file.to_string_lossy().to_string(), Vec::new()),
    }
}

fn explicit_interpreter(name: &str) -> Option<(String, Vec<String>)> {
    match name {
        "pwsh" => Some(("pwsh".to_string(), vec!["-NoProfile".into(), "-NoLogo".into(), "-File".into()])),
        "bash" => Some(("bash".to_string(), Vec::new())),
        "python" => Some(("python".to_string(), Vec::new())),
        "node" => Some(("node".to_string(), Vec::new())),
        "cmd" => Some(("cmd".to_string(), vec!["/C".into()])),
        _ => None,
    }
}

/// 解析并校验路径：允许工作区或应用数据目录内的文件。
fn resolve_path(ctx: &ToolContext, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("file 不能为空".to_string());
    }
    let base = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        super::navigation::current_dir(ctx)?.join(raw)
    };
    let resolved = std::fs::canonicalize(&base)
        .map_err(|err| format!("文件不存在或不可访问（{}）：{err}", base.display()))?;
    let data_dir = ctx
        .db
        .data_dir
        .lock()
        .map_err(|err| format!("failed to acquire data dir lock: {err}"))?
        .clone();
    let in_data = std::fs::canonicalize(&data_dir)
        .map(|root| resolved.starts_with(&root))
        .unwrap_or(false);
    let in_workspace = ctx
        .workspace
        .as_deref()
        .and_then(|workspace| std::fs::canonicalize(workspace).ok())
        .map(|root| resolved.starts_with(&root))
        .unwrap_or(false);
    if !in_data && !in_workspace {
        return Err("路径越界：后台任务只能运行工作区或应用数据目录内的文件".to_string());
    }
    if !resolved.is_file() {
        return Err(format!("不是文件：{}", resolved.display()));
    }
    Ok(resolved)
}

pub(crate) struct RunBackgroundTool;

impl LocalTool for RunBackgroundTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_RUN_BACKGROUND
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let action = value
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("start");
        match action {
            "list" => {
                // 只看本会话的后台任务：运行中的来自注册表，历史来自账本。
                let running: Vec<_> = crate::agent::harness::runtime_units::list()
                    .into_iter()
                    .filter(|unit| unit.kind == "background" && unit.session_id == ctx.session_id)
                    .collect();
                let history = {
                    let conn = ctx
                        .db
                        .conn
                        .lock()
                        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
                    crate::repositories::background_tasks::list_history_conn(
                        &conn,
                        &ctx.session_id,
                        10,
                    )?
                };
                if running.is_empty() && history.is_empty() {
                    return Ok(ToolOutput::text("当前会话没有后台任务记录。"));
                }
                let mut lines: Vec<String> = Vec::new();
                if !running.is_empty() {
                    lines.push("【运行中】".to_string());
                    for unit in running {
                        lines.push(format!(
                            "- [{}] {} · pid {} · 已运行 {}s",
                            unit.id,
                            unit.label,
                            unit.pid
                                .map(|pid| pid.to_string())
                                .unwrap_or_else(|| "-".to_string()),
                            unit.elapsed_secs
                        ));
                    }
                }
                if !history.is_empty() {
                    lines.push("【已结束（本会话历史）】".to_string());
                    for row in history {
                        lines.push(format!(
                            "- [{}] {} · {} · 运行 {}s · 日志 {}",
                            row.task_id,
                            row.label,
                            row.status,
                            row.finished_at
                                .map(|end| (end - row.started_at).max(0))
                                .unwrap_or(0),
                            row.stdout_path.as_deref().unwrap_or("（无）")
                        ));
                    }
                }
                Ok(ToolOutput::text(format!(
                    "【后台任务（进程）· 仅当前会话】\n{}",
                    lines.join("\n")
                )))
            }
            "output" => {
                let id = value
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or("output 需要 id")?;
                // 运行中的优先；已结束的从历史账本取日志路径（仍可回看）。
                let running = crate::agent::harness::runtime_units::list()
                    .into_iter()
                    .find(|unit| {
                        unit.id == id
                            && unit.kind == "background"
                            && unit.session_id == ctx.session_id
                    });
                let (status, elapsed, stdout_path, stderr_path) = if let Some(unit) = running {
                    (
                        "运行中".to_string(),
                        unit.elapsed_secs,
                        unit.stdout_path,
                        unit.stderr_path,
                    )
                } else {
                    let conn = ctx
                        .db
                        .conn
                        .lock()
                        .map_err(|err| format!("failed to acquire database lock: {err}"))?;
                    let record = crate::repositories::background_tasks::get_conn(&conn, id)?
                        .ok_or_else(|| format!("后台任务不存在或已结束：{id}"))?;
                    drop(conn);
                    if record.session_id != ctx.session_id {
                        return Err("该后台任务不属于当前会话".to_string());
                    }
                    let elapsed = record
                        .finished_at
                        .map(|end| (end - record.started_at).max(0) as u64)
                        .unwrap_or(0);
                    (
                        record.status,
                        elapsed,
                        record.stdout_path,
                        record.stderr_path,
                    )
                };
                let tail = |path: Option<&String>| -> String {
                    let Some(path) = path else { return String::new() };
                    let Ok(bytes) = std::fs::read(path) else { return String::new() };
                    let start = bytes.len().saturating_sub(8192);
                    String::from_utf8_lossy(&bytes[start..]).to_string()
                };
                let stdout = tail(stdout_path.as_ref());
                let stderr = tail(stderr_path.as_ref());
                Ok(ToolOutput::text(format!(
                    "【后台任务 {id} · {status} · 运行 {elapsed}s】\n--- stdout 尾部 ---\n{stdout}\n--- stderr 尾部 ---\n{stderr}"
                )))
            }
            "stop" => {
                let id = value
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or("stop 需要 id")?;
                // 只允许停止本会话发起的后台任务：跨会话释放属于越权误杀。
                let unit = crate::agent::harness::runtime_units::list()
                    .into_iter()
                    .find(|unit| unit.id == id && unit.kind == "background");
                match unit {
                    Some(unit) if unit.session_id == ctx.session_id => {
                        crate::agent::harness::runtime_units::stop(id)?;
                        Ok(ToolOutput::text(format!("已停止后台任务 {id}")))
                    }
                    Some(_) => Err("该后台任务不属于当前会话，不能在这里停止".to_string()),
                    None => Err(format!("后台任务不在运行中或不存在：{id}")),
                }
            }
            _ => {
                let file = value
                    .get("file")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or("start 需要 file（要运行的脚本/程序路径）")?;
                let path = resolve_path(ctx, file)?;
                let cwd = value
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(|raw| resolve_path(ctx, raw))
                    .transpose()?
                    .unwrap_or_else(|| path.parent().map(Path::to_path_buf).unwrap_or_default());
                let args: Vec<String> = value
                    .get("args")
                    .and_then(|v| v.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let interpreter = value
                    .get("interpreter")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .and_then(explicit_interpreter);
                let (program, mut prefix) = interpreter.unwrap_or_else(|| infer_interpreter(&path));
                let mut command_args = Vec::new();
                command_args.append(&mut prefix);
                if program != path.to_string_lossy().to_string() {
                    command_args.push(path.to_string_lossy().to_string());
                }
                command_args.extend(args.iter().cloned());
                let budget = value
                    .get("max_runtime_secs")
                    .and_then(|v| v.as_u64())
                    .filter(|secs| *secs > 0)
                    .map(Duration::from_secs);
                let log_dir = crate::toolkit::process::log_root(&ctx.db.data_dir.lock().map_err(|err| format!("data dir lock: {err}"))?.clone());
                let label: String = format!("{} {}", path.file_name().and_then(|v| v.to_str()).unwrap_or("script"), args.join(" "));
                let run = crate::toolkit::process::spawn_detached(
                    &program,
                    &command_args,
                    &cwd,
                    &log_dir,
                    "background",
                    &ctx.session_id,
                    label.trim(),
                    budget,
                )?;
                Ok(ToolOutput::text(format!(
                    "已在后台启动：{program} {args}\n- 后台任务 id: {id}\n- pid: {pid}\n- 日志: {stdout}\n- 时长上限: {limit}\n\n它作为独立进程继续运行；用 action=list 查看、action=output 看输出、action=stop 停止。这不是后台 Agent，也不占用本轮对话。",
                    program = program,
                    args = command_args.join(" "),
                    id = run.unit_id,
                    pid = run.pid,
                    stdout = run.stdout_path.display(),
                    limit = budget.map(|d| format!("{}s", d.as_secs())).unwrap_or_else(|| "不限".to_string()),
                )))
            }
        }
    }
}

static SPEC_RUN_BACKGROUND: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "run_background",
        "后台任务工具：把脚本 / 项目 / 程序作为**独立进程**在后台运行（不是后台 Agent、也不是 run_command）。start: 指定 file（.ps1/.sh/.py/.js/.cmd 或可执行文件）立即返回任务 id，进程持续运行；list/output/stop 管理这些后台进程。任务按会话隔离：list/output/stop 只作用于当前会话；已结束的任务保留历史记录，output 仍能回看日志尾部。max_runtime_secs=0 表示不限时长（默认不限）。",
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["start", "list", "output", "stop"], "description": "start（默认）/ list / output / stop" },
                "file": { "type": "string", "description": "start：要运行的文件（相对当前目录或绝对路径，必须在工作区/数据目录内）" },
                "args": { "type": "array", "items": { "type": "string" }, "description": "start：传给脚本/程序的参数" },
                "cwd": { "type": "string", "description": "start：工作目录（默认脚本所在目录）" },
                "interpreter": { "type": "string", "enum": ["pwsh", "bash", "python", "node", "cmd"], "description": "start：显式指定解释器；省略则按扩展名推断" },
                "max_runtime_secs": { "type": "integer", "description": "start：最长运行秒数；0/省略 = 不限" },
                "id": { "type": "string", "description": "output/stop：后台任务 id" }
            }
        }),
    )
});
