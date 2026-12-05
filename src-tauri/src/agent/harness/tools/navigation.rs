//! 目录导航工具（enter_dir / go_parent）：给 agent 一个「当前目录」，
//! 让 read_file / write_file / list_dir 的相对路径可以像 shell 一样逐层进入。
//!
//! - 当前目录按 (session, agent) 记住，跨回合保留；
//! - 边界：绑定工作区时锁定在项目内；未绑定时锁定在该 agent 的落笔区
//!   （data/agent-files/<agent>），不允许靠 .. 或绝对路径逃逸。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use super::common::spec;
use super::super::registry::{LocalTool, ToolContext, ToolOutput, ToolSpec};

/// 当前目录注册表：key = "<session>/<agent>"。
fn registry() -> &'static Mutex<HashMap<String, PathBuf>> {
    static CWD: OnceLock<Mutex<HashMap<String, PathBuf>>> = OnceLock::new();
    CWD.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(ctx: &ToolContext) -> String {
    format!("{}/{}", ctx.session_id, ctx.agent_label)
}

/// 该 agent 允许活动的根目录（工作区优先，否则私有落笔区）。
pub(crate) fn boundary_root(ctx: &ToolContext) -> Result<PathBuf, String> {
    if let Some(workspace) = ctx.workspace.as_deref() {
        return std::fs::canonicalize(workspace)
            .map_err(|err| format!("会话绑定的工作目录不可用：{err}"));
    }
    let data_dir = ctx
        .db
        .data_dir
        .lock()
        .map_err(|err| format!("failed to acquire data dir lock: {err}"))?
        .clone();
    let agent_root = data_dir.join("agent-files").join(&ctx.agent_label);
    std::fs::create_dir_all(&agent_root)
        .map_err(|err| format!("创建落笔区失败（{}）：{err}", agent_root.display()))?;
    std::fs::canonicalize(&agent_root).map_err(|err| format!("落笔区不可用：{err}"))
}

/// 当前目录（未设置或已失效时回退到边界根）。
pub(crate) fn current_dir(ctx: &ToolContext) -> Result<PathBuf, String> {
    let root = boundary_root(ctx)?;
    let stored = registry()
        .lock()
        .map_err(|err| format!("cwd 注册表被污染：{err}"))?
        .get(&key(ctx))
        .cloned();
    match stored {
        Some(path) if path.is_dir() && path.starts_with(&root) => Ok(path),
        _ => Ok(root),
    }
}

fn set_current_dir(ctx: &ToolContext, path: &Path) -> Result<(), String> {
    registry()
        .lock()
        .map_err(|err| format!("cwd 注册表被污染：{err}"))?
        .insert(key(ctx), path.to_path_buf());
    Ok(())
}

/// 目录内容摘要（进入/返回后立刻告诉模型看到了什么）。
fn describe_dir(dir: &Path) -> String {
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".DS_Store" {
                continue;
            }
            if entry.path().is_dir() {
                dirs.push(format!("{name}/"));
            } else {
                files.push(name);
            }
        }
    }
    dirs.sort();
    files.sort();
    let mut text = format!("当前目录：{}", dir.display());
    if !dirs.is_empty() {
        text.push_str("\n子目录：");
        text.push_str(&dirs.iter().take(30).cloned().collect::<Vec<_>>().join("  "));
    }
    if !files.is_empty() {
        text.push_str("\n文件：");
        text.push_str(&files.iter().take(30).cloned().collect::<Vec<_>>().join("  "));
    }
    if dirs.is_empty() && files.is_empty() {
        text.push_str("\n（空目录）");
    }
    text
}

/// 把工具传入的路径解析成边界内的真实目录。
fn resolve_dir(ctx: &ToolContext, raw: &str) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("path 不能为空".to_string());
    }
    let root = boundary_root(ctx)?;
    let base = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        current_dir(ctx)?.join(raw)
    };
    let mut normalized = PathBuf::new();
    for component in base.components() {
        match component {
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            std::path::Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    let resolved = std::fs::canonicalize(&normalized)
        .map_err(|err| format!("目录不存在或不可访问（{}）：{err}", normalized.display()))?;
    if !resolved.starts_with(&root) {
        return Err(format!("路径越界：只能在工作区内导航（当前边界 {}）", root.display()));
    }
    if !resolved.is_dir() {
        return Err(format!("不是目录：{}", resolved.display()));
    }
    Ok(resolved)
}

pub(crate) struct EnterDirTool;

impl LocalTool for EnterDirTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_ENTER_DIR
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let path = value
            .get("path")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or("path 不能为空")?;
        let dir = resolve_dir(ctx, path)?;
        set_current_dir(ctx, &dir)?;
        Ok(ToolOutput::text(format!("已进入目录。\n{}", describe_dir(&dir))))
    }
}

static SPEC_ENTER_DIR: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "enter_dir",
        "进入下级目录（或任意已存在的子目录）。进入后 read_file / write_file / list_dir 的相对路径都相对这个新目录解析。path 可用子目录名或工作区内的绝对路径；越界（.. 逃逸到工作区外）会被拒绝。返回新目录的内容摘要。",
        json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string", "description": "要进入的目录（相对当前目录或工作区内的绝对路径）" }
            }
        }),
    )
});

pub(crate) struct GoParentTool;

impl LocalTool for GoParentTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_GO_PARENT
    }

    fn execute(&self, ctx: &ToolContext, _arguments: &str) -> Result<ToolOutput, String> {
        let root = boundary_root(ctx)?;
        let current = current_dir(ctx)?;
        if current == root {
            return Ok(ToolOutput::text(format!(
                "已经在根目录，无法继续向上。\n{}",
                describe_dir(&current)
            )));
        }
        let parent = current
            .parent()
            .map(Path::to_path_buf)
            .filter(|parent| parent.starts_with(&root))
            .unwrap_or_else(|| root.clone());
        set_current_dir(ctx, &parent)?;
        Ok(ToolOutput::text(format!(
            "已返回上级目录。\n{}",
            describe_dir(&parent)
        )))
    }
}

static SPEC_GO_PARENT: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "go_parent",
        "返回上级目录（不会越过工作区根目录）。返回上一级后 read_file / write_file / list_dir 的相对路径随之变化；同时返回该目录的内容摘要。不需要参数。",
        json!({ "type": "object", "properties": {} }),
    )
});
