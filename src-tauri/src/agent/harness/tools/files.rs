//! General file-system tools (read_file / write_file / list_dir) and the shared path-sandbox helpers.

use std::path::{Component, Path, PathBuf};

use serde_json::{json, Value};

use super::common::spec;
use super::super::registry::{LocalTool, ToolContext, ToolOutput, ToolSpec};

// ---------------------------------------------------------------------------
// General file-system tools (read / write / list — the agent's hands)
// ---------------------------------------------------------------------------

/// 单文件读取上限：简历/文档/代码足够，防误读巨型二进制拖爆上下文。
const FILE_READ_CAP: u64 = 2 * 1024 * 1024;
/// 单次写入上限。
const FILE_WRITE_CAP: usize = 8 * 1024 * 1024;
/// 目录列举条目上限。
const LIST_DIR_CAP: usize = 200;

/// 工具层唯一的文件系统边界（read_file / write_file / list_dir 共用）。
///
/// - 相对路径 → `<data_dir>/agent-files/<agent>/<rel>`（保留原始设计：每个
///   agent 一个落笔区，避免不同 agent 的同名相对路径互相覆盖）；
/// - 绝对路径 → 先做词法规约（`.` / `..`），把已存在的前缀 canonicalize
///   （解析符号链接）后再校验，结果必须仍位于 `<data_dir>` 之内；
/// - 任何越界统一返回中文错误，绝不把路径逃逸交给上层。
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                // pop() 在只剩根/前缀时返回 false —— 此时 .. 无处可退，直接丢弃。
                let _ = out.pop();
            }
            Component::Normal(segment) => out.push(segment),
        }
    }
    out
}

/// canonicalize 最近的已存在祖先，再把不存在的尾段拼回去 —— 这样还没落盘的
/// 目标文件也能获得符号链接安全的真实路径。
fn canonicalize_with_missing_tail(path: &Path) -> Result<PathBuf, String> {
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(&existing) {
            Ok(mut resolved) => {
                for segment in tail.iter().rev() {
                    resolved.push(segment);
                }
                return Ok(resolved);
            }
            Err(_) => match existing.file_name().map(|name| name.to_os_string()) {
                Some(name) => {
                    tail.push(name);
                    if !existing.pop() {
                        return Err("无法解析路径（没有可用的祖先目录）".to_string());
                    }
                }
                None => return Err("无法解析路径（没有可用的祖先目录）".to_string()),
            },
        }
    }
}

const PATH_ESCAPE_MESSAGE: &str = "路径越界：只能访问应用数据目录内的文件";

/// `exports/`（或 `exports\\`）前缀 → 文件库根下的相对路径。
///
/// 返回值统一用 `/` 作为分隔符：Windows 风格的反斜杠在 macOS / Linux 上
/// 也要能落到同样的子目录，而不是变成文件名的一部分。
fn strip_exports_prefix(raw: &str) -> Option<String> {
    let rest = raw
        .strip_prefix("exports/")
        .or_else(|| raw.strip_prefix("exports\\"))?;
    let rest = rest.trim_start_matches(['/', '\\']);
    if rest.is_empty() {
        None
    } else {
        Some(rest.replace('\\', "/"))
    }
}

/// Pure half of `resolve_agent_path` — testable without a `Db`.
pub(super) fn resolve_agent_path_in(
    data_dir: &Path,
    agent: &str,
    raw: &str,
) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("path 不能为空".to_string());
    }
    let raw_path = Path::new(raw);
    // 三套边界：相对路径默认锁在本 agent 的落笔区（agent-files/<agent>/），
    // `exports/` 前缀的产物写进统一文件库（<data>/exports，前端「文件库」直接可见），
    // 绝对路径锁在 data_dir。
    let (candidate, scope) = if raw_path.is_absolute() {
        (lexical_normalize(raw_path), data_dir.to_path_buf())
    } else if let Some(rest) = strip_exports_prefix(raw) {
        let library_root = data_dir.join("exports");
        (
            lexical_normalize(&library_root.join(&rest)),
            library_root,
        )
    } else {
        let agent_root = data_dir.join("agent-files").join(agent);
        (
            lexical_normalize(&agent_root.join(raw_path)),
            agent_root.to_path_buf(),
        )
    };

    // 边界目录必须存在；不存在时按需建出来，保证 canonicalize 可判定。
    if !data_dir.exists() {
        std::fs::create_dir_all(data_dir)
            .map_err(|err| format!("创建数据目录失败（{}）：{err}", data_dir.display()))?;
    }
    if !scope.exists() {
        std::fs::create_dir_all(&scope)
            .map_err(|err| format!("创建目录失败（{}）：{err}", scope.display()))?;
    }
    let root = std::fs::canonicalize(&scope)
        .map_err(|err| format!("无法解析目录（{}）：{err}", scope.display()))?;
    let resolved = canonicalize_with_missing_tail(&candidate)?;
    if resolved.starts_with(&root) {
        Ok(candidate)
    } else {
        Err(PATH_ESCAPE_MESSAGE.to_string())
    }
}

/// Relative paths resolve from the agent's current directory (enter_dir /
/// go_parent), still bounded by the workspace / private sandbox.
fn resolve_relative_from_cwd(ctx: &ToolContext, raw: &str) -> Result<PathBuf, String> {
    let cwd = super::navigation::current_dir(ctx)?;
    let scope = super::navigation::boundary_root(ctx)?;
    let candidate = lexical_normalize(&cwd.join(raw));
    let resolved = canonicalize_with_missing_tail(&candidate)?;
    if resolved.starts_with(&scope) {
        Ok(candidate)
    } else {
        Err(PATH_ESCAPE_MESSAGE.to_string())
    }
}

/// Resolve a tool-supplied path. Three modes, in priority order:
/// 1. `exports/` prefix → the shared file library (`<data>/exports`);
/// 2. a bound conversation workspace → relative paths live in the project,
///    absolute paths must stay inside the project (or the data dir, so the
///    library and logs stay reachable);
/// 3. no workspace → the private `agent-files/<agent>/` sandbox.
fn resolve_agent_path(ctx: &ToolContext, raw: &str) -> Result<PathBuf, String> {
    let data_dir = ctx
        .db
        .data_dir
        .lock()
        .map_err(|err| format!("failed to acquire data dir lock: {err}"))?
        .clone();
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("path 不能为空".to_string());
    }
    if let Some(rest) = strip_exports_prefix(raw) {
        return resolve_under(&data_dir, &data_dir.join("exports"), &rest, &data_dir);
    }
    if Path::new(raw).is_absolute() {
        return match ctx.workspace.as_deref() {
            Some(workspace) => resolve_in_workspace(workspace, &data_dir, raw),
            None => resolve_agent_path_in(&data_dir, &ctx.agent_label, raw),
        };
    }
    // 相对路径：优先相对「当前目录」（enter_dir / go_parent 维护）。
    resolve_relative_from_cwd(ctx, raw)
}

/// Relative path under `root`, refusing anything that escapes `root`.
fn resolve_under(
    data_dir: &Path,
    root: &Path,
    raw: &str,
    _data_scope: &Path,
) -> Result<PathBuf, String> {
    if !data_dir.exists() {
        std::fs::create_dir_all(data_dir)
            .map_err(|err| format!("创建数据目录失败（{}）：{err}", data_dir.display()))?;
    }
    if !root.exists() {
        std::fs::create_dir_all(root)
            .map_err(|err| format!("创建目录失败（{}）：{err}", root.display()))?;
    }
    let candidate = lexical_normalize(&root.join(raw));
    let canonical_root = std::fs::canonicalize(root)
        .map_err(|err| format!("无法解析目录（{}）：{err}", root.display()))?;
    let resolved = canonicalize_with_missing_tail(&candidate)?;
    if resolved.starts_with(&canonical_root) {
        Ok(candidate)
    } else {
        Err(PATH_ESCAPE_MESSAGE.to_string())
    }
}

/// Workspace mode: the project root is the boundary for relative paths;
/// absolute paths may also target the data dir (library / logs).
fn resolve_in_workspace(
    workspace: &Path,
    data_dir: &Path,
    raw: &str,
) -> Result<PathBuf, String> {
    if !workspace.is_dir() {
        return Err(format!(
            "会话绑定的工作目录不存在：{}（可在顶部更换或解除绑定）",
            workspace.display()
        ));
    }
    let raw_path = Path::new(raw);
    if raw_path.is_absolute() {
        let candidate = lexical_normalize(raw_path);
        let resolved = canonicalize_with_missing_tail(&candidate)?;
        let in_project = std::fs::canonicalize(workspace)
            .map(|root| resolved.starts_with(&root))
            .unwrap_or(false);
        let in_data = std::fs::canonicalize(data_dir)
            .map(|root| resolved.starts_with(&root))
            .unwrap_or(false);
        if in_project || in_data {
            Ok(candidate)
        } else {
            Err("路径越界：绑定项目后只能访问项目目录内的文件（文件库 exports/ 仍可用）".to_string())
        }
    } else {
        resolve_under(data_dir, workspace, raw, data_dir)
    }
}

pub(crate) struct ReadFileTool;

impl LocalTool for ReadFileTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_READ_FILE
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let raw_path = value
            .get("path")
            .and_then(|p| p.as_str())
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or("path 不能为空")?;
        let offset = value.get("offset").and_then(|v| v.as_u64());
        let limit = value.get("limit").and_then(|v| v.as_u64());
        let path = resolve_agent_path(ctx, raw_path)?;
        // AI 生成的提示词/指令文档不属于用户交付物，禁止写入文件库（exports/）。
        {
            let data_dir = ctx
                .db
                .data_dir
                .lock()
                .map_err(|err| format!("failed to acquire data dir lock: {err}"))?
                .clone();
            let exports = data_dir.join("exports");
            if path.starts_with(&exports) {
                let name = raw_path.to_lowercase();
                let looks_like_prompt = name.contains("提示词")
                    || name.contains("prompt")
                    || name.contains("instruction")
                    || name.contains("system_message");
                if looks_like_prompt {
                    return Err("提示词不能写入文件库（exports/）：请写到工作区的 prompts/ 目录或直接回复给用户；文件库只放可交付产物".to_string());
                }
            }
        }
        let path = path.as_path();
        let metadata = std::fs::metadata(path)
            .map_err(|err| format!("无法读取文件信息（{}）：{err}", path.display()))?;
        if !metadata.is_file() {
            return Err(format!("{} 不是文件（目录请用 list_dir）", path.display()));
        }
        // 分段读取（大日志 / 大文件）：offset/limit 均以字节计，limit 上限 64KB。
        if offset.is_some() || limit.is_some() {
            let start = offset.unwrap_or(0);
            let want = limit.unwrap_or(64 * 1024).clamp(1, 64 * 1024);
            if start > metadata.len() {
                return Err(format!("offset {start} 超过文件大小 {}", metadata.len()));
            }
            let (text, total) = crate::infra::exec_log::read_slice(path, start, want as usize)?;
            if text.as_bytes().contains(&0) {
                return Err("这是二进制文件，无法按文本读取".to_string());
            }
            let read_bytes = want.min(total - start) as usize;
            let next = start + read_bytes as u64;
            let mut header = format!(
                "已读取 {}（offset={start}，读取 {read_bytes} 字节，文件共 {total} 字节）",
                path.display()
            );
            if next < total {
                header.push_str(&format!("；下一段 offset={next}"));
            }
            return Ok(ToolOutput::text(format!("{header}：\n{text}")));
        }
        if metadata.len() > FILE_READ_CAP {
            return Err(format!(
                "文件过大（{} 字节，上限 {}）：请带 offset/limit 分段读取，或先用 list_dir 确认目标",
                metadata.len(),
                FILE_READ_CAP
            ));
        }
        let bytes =
            std::fs::read(path).map_err(|err| format!("读取失败（{}）：{err}", path.display()))?;
        if bytes.contains(&0) {
            return Err("这是二进制文件，无法按文本读取".to_string());
        }
        let content = String::from_utf8_lossy(&bytes).to_string();
        let line_count = content.lines().count();
        Ok(ToolOutput::text(format!(
            "已读取 {}（{} 字符 / {line_count} 行）：
{content}",
            path.display(),
            content.chars().count()
        )))
    }
}

static SPEC_READ_FILE: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "read_file",
        "读取应用数据目录内的一个文本文件（代码/笔记/文档/配置/执行日志等）。\
         整读上限 2MB；文件更大或只想看某一段时，传 offset/limit（字节，limit ≤ 65536）分段读取——\
         命令输出日志（<data_dir>/logs/exec/*.log）很大时用这种方式翻看，不要把整份日志塞进上下文。\
         path 可为绝对路径（必须位于应用数据目录内），或相对于本 agent 专属目录 agent-files/<agent>/ 的相对路径；目录外的路径（含 .. 越界）会被拒绝。",
        json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string", "description": "文件路径（应用数据目录内的绝对路径，或相对 agent-files 的相对路径）" },
                "offset": { "type": "integer", "minimum": 0, "description": "分段读取的起始字节偏移（默认 0）" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 65536, "description": "本次读取的字节数（默认 65536，上限 65536）" }
            }
        }),
    )
});

/// 粗略的行级增删统计：按行多重集合做贪心配对，O(n)。
/// 只用于展示「改了哪些文件、加了多少行」，不追求精确 diff。
fn line_stats(before: &str, after: &str) -> (i64, i64) {
    use std::collections::HashMap;
    if before == after {
        return (0, 0);
    }
    let mut old_counts: HashMap<&str, i64> = HashMap::new();
    for line in before.lines() {
        *old_counts.entry(line).or_insert(0) += 1;
    }
    let mut added = 0i64;
    for line in after.lines() {
        match old_counts.get_mut(line) {
            Some(count) if *count > 0 => *count -= 1,
            _ => added += 1,
        }
    }
    let removed = old_counts.values().filter(|count| **count > 0).sum::<i64>();
    (added, removed)
}

/// 记录一次文件写入到当前会话（同一路径累计）。
fn record_file_edit(ctx: &ToolContext, path: &std::path::Path, before: &str, after: &str) {
    let (added, removed) = line_stats(before, after);
    if added == 0 && removed == 0 {
        return;
    }
    // 展示路径：优先相对工作区，其次相对数据目录，最后绝对路径。
    let display = if let Some(workspace) = ctx.workspace.as_deref() {
        path.strip_prefix(workspace)
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
    } else {
        path.to_string_lossy().replace('\\', "/")
    };
    let Ok(conn) = ctx.db.conn.lock() else { return };
    let _ = conn.execute(
        "INSERT INTO chat_file_edits(session_id, path, added, removed, updated_at)
         VALUES(?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(session_id, path) DO UPDATE SET
           added = added + excluded.added,
           removed = removed + excluded.removed,
           updated_at = excluded.updated_at",
        rusqlite::params![ctx.session_id, display, added, removed, std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)],
    );
}

pub(crate) struct WriteFileTool;

impl LocalTool for WriteFileTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_WRITE_FILE
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let raw_path = value
            .get("path")
            .and_then(|p| p.as_str())
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or("path 不能为空")?;
        let content = value
            .get("content")
            .and_then(|c| c.as_str())
            .unwrap_or_default();
        let append = value.get("append").and_then(|a| a.as_bool()) == Some(true);
        if content.len() > FILE_WRITE_CAP {
            return Err(format!(
                "内容过大（{} 字节，上限 {FILE_WRITE_CAP}）",
                content.len()
            ));
        }
        // 路径统一受沙箱约束：相对路径落 <data_dir>/agent-files/，绝对路径
        // 必须仍在 data_dir 内——工具返回的绝对路径可直接用作回复中的文件链接。
        let path = resolve_agent_path(ctx, raw_path)?;
        if path.is_dir() {
            return Err(format!("{} 是目录，请给出完整的文件路径", path.display()));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("创建目录失败（{}）：{err}", parent.display()))?;
        }
        // 记录写入前后的内容，用于会话内的「已编辑文件」统计。
        let before = std::fs::read_to_string(&path).unwrap_or_default();
        let written = if append {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|err| format!("打开文件失败（{}）：{err}", path.display()))?;
            file.write_all(content.as_bytes())
                .map_err(|err| format!("写入失败：{err}"))?;
            content.len()
        } else {
            std::fs::write(&path, content)
                .map_err(|err| format!("写入失败（{}）：{err}", path.display()))?;
            content.len()
        };
        let after = if append { before.clone() + content } else { content.to_string() };
        record_file_edit(ctx, &path, &before, &after);
        Ok(ToolOutput::text(format!(
            "已{} {}（{written} 字节）。回复中生成文件链接时使用该绝对路径（反斜杠写成 /）。",
            if append { "追加写入" } else { "写入" },
            path.display()
        )))
    }
}

static SPEC_WRITE_FILE: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "write_file",
        "把文本内容写入应用数据目录内的文件（覆盖或追加，自动创建父目录）。\
         path 以 exports/ 开头时写进统一文件库（用户可在「文件库」页直接看到，交付 Word/PPT/Markdown 等成品就用这个前缀）；\
         其余相对路径落在本 agent 专属目录 agent-files/<agent>/ 下；绝对路径必须位于应用数据目录内，越界（含 .. 逃逸）会被拒绝。\
         工具返回写入的绝对路径——生成类代码交付用它把代码写入文件，并在回复中输出 \
         [文件名](绝对路径) 形式的链接（路径反斜杠写成 /）。\
         覆盖已有文件前先向用户确认。",
        json!({
            "type": "object",
            "required": ["path", "content"],
            "properties": {
                "path": { "type": "string", "description": "目标文件路径：exports/<文件名> 进文件库；或相对 agent-files/<agent>/ 的相对路径；或数据目录内的绝对路径" },
                "content": { "type": "string", "description": "要写入的完整文本内容" },
                "append": { "type": "boolean", "description": "true=追加到文件末尾（默认覆盖）" }
            }
        }),
    )
});

pub(crate) struct ListDirTool;

impl LocalTool for ListDirTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_LIST_DIR
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let raw_path = value
            .get("path")
            .and_then(|p| p.as_str())
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or("path 不能为空")?;
        let path = resolve_agent_path(ctx, raw_path)?;
        let entries = std::fs::read_dir(&path)
            .map_err(|err| format!("无法列出目录（{}）：{err}", path.display()))?;
        let mut lines: Vec<String> = Vec::new();
        for entry in entries.take(LIST_DIR_CAP + 1) {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            if lines.len() == LIST_DIR_CAP {
                lines.push(format!("…（超过 {LIST_DIR_CAP} 项，已截断）"));
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            match entry.metadata() {
                Ok(meta) if meta.is_dir() => lines.push(format!("[目录] {name}")),
                Ok(meta) => lines.push(format!("[文件] {name}（{} 字节）", meta.len())),
                Err(_) => lines.push(format!("[?] {name}")),
            }
        }
        if lines.is_empty() {
            return Ok(ToolOutput::text(format!("{} 是空目录", path.display())));
        }
        Ok(ToolOutput::text(format!(
            "{}：
{}",
            path.display(),
            lines.join(
                "
"
            )
        )))
    }
}

static SPEC_LIST_DIR: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "list_dir",
        "列出应用数据目录内一个目录的文件与子目录（上限 200 项）。                  path 可为绝对路径（必须位于应用数据目录内），或相对于本 agent 专属目录 agent-files/<agent>/ 的相对路径；                  越界路径会被拒绝。用于探测位置、寻找文件，或确认保存路径是否存在。",
        json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string", "description": "目录路径（应用数据目录内的绝对路径，或相对 agent-files 的相对路径）" }
            }
        }),
    )
});

#[cfg(test)]
mod tests {
    use super::*;

    fn test_data_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mindbase-fs-{tag}-{}", crate::infra::db::local_id()));
        std::fs::create_dir_all(dir.join("agent-files")).expect("create test data dir");
        dir
    }

    #[test]
    fn resolve_agent_path_anchors_relative_and_blocks_escape() {
        let dir = test_data_dir("paths");
        // 相对路径锚定在本 agent 专属目录 agent-files/<agent>/
        assert_eq!(
            resolve_agent_path_in(&dir, "code", "main.py").expect("rel"),
            dir.join("agent-files").join("code").join("main.py")
        );
        assert_eq!(
            resolve_agent_path_in(&dir, "code", "auth/main.py").expect("nested"),
            dir.join("agent-files").join("code").join("auth").join("main.py")
        );
        // 原始隔离语义：不同 agent 的同名相对路径落点不同
        assert_ne!(
            resolve_agent_path_in(&dir, "code", "main.py").expect("code"),
            resolve_agent_path_in(&dir, "chat", "main.py").expect("chat")
        );
        // 相对路径的 .. 不能逃出本 agent 目录
        assert_eq!(
            resolve_agent_path_in(&dir, "code", "../escape.py").unwrap_err(),
            PATH_ESCAPE_MESSAGE
        );
        // data_dir 内的绝对路径放行（exports 是 data_dir 子目录）
        let inside = dir.join("exports").join("report.md");
        assert_eq!(
            resolve_agent_path_in(&dir, "code", inside.to_str().unwrap()).expect("abs inside"),
            inside
        );
        // data_dir 之外的绝对路径（含 .. 逃逸）一律拒绝
        let escaping = dir
            .join("agent-files")
            .join("..")
            .join("..")
            .join("escape.py");
        assert_eq!(
            resolve_agent_path_in(&dir, "code", escaping.to_str().unwrap()).unwrap_err(),
            PATH_ESCAPE_MESSAGE
        );
        let outside = std::env::temp_dir().join("mindbase-outside.txt");
        assert_eq!(
            resolve_agent_path_in(&dir, "code", outside.to_str().unwrap()).unwrap_err(),
            PATH_ESCAPE_MESSAGE
        );
        // 空路径直接拒绝
        assert!(resolve_agent_path_in(&dir, "code", "   ").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exports_prefix_routes_into_the_library() {
        let dir = test_data_dir("exports");
        let resolved = resolve_agent_path_in(&dir, "writer", "exports/简历 v1.md").expect("library path");
        assert_eq!(resolved, dir.join("exports").join("简历 v1.md"));
        // Nested folders and the Windows separator form work too.
        assert_eq!(
            resolve_agent_path_in(&dir, "writer", "exports\\resume\\a.docx").expect("nested"),
            dir.join("exports").join("resume").join("a.docx")
        );
        // Traversal out of the library is still refused.
        assert!(resolve_agent_path_in(&dir, "writer", "exports/../secret.md").is_err());
        assert!(strip_exports_prefix("exports").is_none());
        assert!(strip_exports_prefix("exports/").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lexical_normalize_folds_dot_segments() {
        let dir = test_data_dir("normalize");
        let normalized =
            lexical_normalize(&dir.join("agent-files").join("a").join("..").join("b.txt"));
        assert_eq!(normalized, dir.join("agent-files").join("b.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod workspace_mode_tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mbws-{name}-{}", crate::infra::db::local_id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn workspace_bound_paths_stay_in_the_project() {
        let data = temp("data");
        let project = temp("project");
        std::fs::create_dir_all(project.join("src")).expect("mkdir src");
        std::fs::write(project.join("src").join("main.rs"), "fn main() {}").expect("write");

        // Relative paths resolve inside the project.
        let relative = resolve_in_workspace(&project, &data, "src/main.rs").expect("relative");
        assert_eq!(relative, project.join("src").join("main.rs"));

        // Absolute paths inside the project are allowed…
        let inside = resolve_in_workspace(&project, &data, project.join("src/main.rs").to_str().unwrap())
            .expect("absolute inside");
        assert!(inside.starts_with(&project));

        // …and anything else is refused.
        let outside = temp("outside");
        std::fs::write(outside.join("secret.txt"), "x").expect("write");
        assert!(resolve_in_workspace(&project, &data, outside.join("secret.txt").to_str().unwrap()).is_err());

        // Traversal out of the project is refused too.
        assert!(resolve_in_workspace(&project, &data, "../escape.txt").is_err());

        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&project);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn exports_prefix_still_reaches_the_library_when_bound() {
        let data = temp("data2");
        let project = temp("project2");
        // strip + resolve_under mirror what resolve_agent_path does for exports/.
        let rest = strip_exports_prefix("exports/report.md").expect("prefix");
        let target = resolve_under(&data, &data.join("exports"), &rest, &data).expect("library");
        assert_eq!(target, data.join("exports").join("report.md"));
        // Traversal out of the library root is refused at the resolve_under layer.
        assert!(resolve_under(&data, &data.join("exports"), "../x.md", &data).is_err());
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&project);
    }
}
