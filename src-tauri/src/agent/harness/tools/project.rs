//! project_brief 工具：工作区 AGENTS.md 的读 / 扫 / 写。
//!
//! 进入一个绑定工作区时，主 Agent 先调用 `action=read` 拿项目说明；缺失时用
//! `action=scan` 得到「核心代码清单」（跳过 node_modules / target / dist 等
//! 第三方与构建产物），派子代理分头阅读，最后 `action=write` 落盘 AGENTS.md。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::common::spec;
use super::super::registry::{LocalTool, ToolContext, ToolOutput, ToolSpec};

/// 扫描深度上限（从工作区根算起）。
const MAX_DEPTH: usize = 4;
/// 单次扫描返回的文件条数上限。
const MAX_FILES: usize = 120;
/// 单文件大小上限：超过视为生成物/资源，不列入阅读清单。
const MAX_FILE_BYTES: u64 = 512 * 1024;
/// AGENTS.md 读取上限（字符）。
const AGENTS_READ_CAP: usize = 40_000;

const IGNORED_DIRS: &[&str] = &[
    "node_modules", "target", "dist", "build", "out", "output", ".git", ".hg", ".svn",
    ".next", ".nuxt", ".svelte-kit", ".turbo", ".cache", ".venv", "venv", "env",
    "__pycache__", "vendor", "third_party", "third-party", "deps", "packages",
    "coverage", "obj", "bin", "Pods", "DerivedData", ".idea", ".vscode",
];

const SOURCE_EXT: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "swift",
    "c", "h", "cc", "cpp", "hpp", "cs", "rb", "php", "lua", "sh", "ps1", "sql",
    "css", "scss", "html", "vue", "svelte", "toml", "yaml", "yml", "json", "md",
];

const ENTRY_FILES: &[&str] = &[
    "package.json", "Cargo.toml", "pyproject.toml", "go.mod", "pom.xml",
    "build.gradle", "tsconfig.json", "vite.config.ts", "vite.config.js",
    "README.md", "readme.md", "main.rs", "lib.rs", "index.ts", "index.tsx",
    "main.ts", "app.py", "main.py", "manage.py", "main.go",
];

fn is_ignored_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    IGNORED_DIRS.iter().any(|ignored| ignored.to_ascii_lowercase() == lower)
}

fn is_source_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| SOURCE_EXT.iter().any(|known| known.eq_ignore_ascii_case(ext)))
        .unwrap_or(false)
}

fn is_entry_file(name: &str) -> bool {
    ENTRY_FILES.iter().any(|entry| entry.eq_ignore_ascii_case(name))
}

struct Found {
    rel: String,
    bytes: u64,
    lines: usize,
}

fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<Found>) {
    if depth > MAX_DEPTH || out.len() >= MAX_FILES * 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') && name != ".env.example" {
            continue;
        }
        if path.is_dir() {
            if is_ignored_dir(&name) {
                continue;
            }
            walk(root, &path, depth + 1, out);
            continue;
        }
        if !is_source_file(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() > MAX_FILE_BYTES {
            continue;
        }
        let lines = std::fs::read_to_string(&path)
            .map(|text| text.lines().count())
            .unwrap_or(0);
        let rel = path
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| name.clone());
        out.push(Found {
            rel,
            bytes: meta.len(),
            lines,
        });
    }
}

pub(crate) struct ProjectBriefTool;

impl LocalTool for ProjectBriefTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_PROJECT
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let action = value
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("read");
        let workspace: PathBuf = ctx
            .workspace
            .clone()
            .ok_or_else(|| "当前对话没有绑定工作区：先让用户选择项目文件夹，再用 project_brief".to_string())?;
        if !workspace.is_dir() {
            return Err(format!("工作区不存在：{}", workspace.display()));
        }
        let agents_md = workspace.join("AGENTS.md");

        match action {
            "read" => match std::fs::read_to_string(&agents_md) {
                Ok(text) => {
                    let truncated = text.chars().count() > AGENTS_READ_CAP;
                    let body: String = text.chars().take(AGENTS_READ_CAP).collect();
                    Ok(ToolOutput::text(format!(
                        "## AGENTS.md 已存在（{} 字节）\n{}{}\n\n后续按这份说明理解项目；若发现与代码不一致，用 project_brief action=write 更新。",
                        text.len(),
                        body,
                        if truncated { "\n…（已截断）" } else { "" }
                    )))
                }
                Err(_) => Ok(ToolOutput::text(format!(
                    "## AGENTS.md 缺失\n工作区：{}\n\n下一步：1) 调 project_brief action=scan 拿到核心代码清单；2) 派 1-3 个 reader 分头阅读（跳过第三方目录）；3) 汇总后用 action=write 生成 AGENTS.md。",
                    workspace.display()
                ))),
            },
            "scan" => {
                let mut found = Vec::new();
                walk(&workspace, &workspace, 0, &mut found);
                // 入口/配置文件优先，其余按行数降序。
                found.sort_by(|a, b| {
                    let a_entry = is_entry_file(Path::new(&a.rel).file_name().and_then(|n| n.to_str()).unwrap_or(""));
                    let b_entry = is_entry_file(Path::new(&b.rel).file_name().and_then(|n| n.to_str()).unwrap_or(""));
                    b_entry.cmp(&a_entry).then(b.lines.cmp(&a.lines))
                });
                found.truncate(MAX_FILES);
                let total = found.len();
                let mut text = format!(
                    "## 工作区核心文件（{total} 个，已跳过 node_modules/target/dist 等第三方与构建目录）\n"
                );
                for file in &found {
                    text.push_str(&format!(
                        "- {}（{} 行，{} KB）\n",
                        file.rel,
                        file.lines,
                        (file.bytes as f64 / 1024.0).round() as u64
                    ));
                }
                text.push_str(
                    "\n建议：按目录分组派给不同的 reader（每人 3-8 个文件），让它们各自返回「模块职责 / 关键类型与函数 / 依赖关系 / 约定」；不要阅读第三方库源码。",
                );
                Ok(ToolOutput::text(text))
            }
            "write" => {
                let content = value
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if content.is_empty() {
                    return Err("content 不能为空：写入 AGENTS.md 的正文".to_string());
                }
                if content.len() > 200_000 {
                    return Err("AGENTS.md 过大（>200KB）：保留项目概览与关键约定即可".to_string());
                }
                std::fs::write(&agents_md, content)
                    .map_err(|err| format!("写入 AGENTS.md 失败：{err}"))?;
                Ok(ToolOutput::text(format!(
                    "已写入 {}（{} 字节）。后续对话会先读它；有新认识时用 action=write 覆盖更新。",
                    agents_md.display(),
                    content.len()
                )))
            }
            other => Err(format!("未知 action：{other}（read | scan | write）")),
        }
    }
}

static SPEC_PROJECT: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "project_brief",
        "工作区项目说明（AGENTS.md）的读 / 扫 / 写：read 读取现有 AGENTS.md；\
         scan 列出核心源码文件（自动跳过 node_modules/target/dist 等第三方与构建目录）；\
         write 用汇总内容生成 AGENTS.md。进入绑定工作区时先 read，缺失则 scan→阅读→汇总→write。",
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": { "type": "string", "enum": ["read", "scan", "write"] },
                "content": { "type": "string", "description": "写入 AGENTS.md 的正文（action=write）" }
            }
        }),
    )
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_third_party_and_build_dirs() {
        for name in ["node_modules", "target", "dist", "build", "vendor", ".next", "venv", "__pycache__"] {
            assert!(is_ignored_dir(name), "{name} should be ignored");
        }
        for name in ["src", "crates", "app", "lib"] {
            assert!(!is_ignored_dir(name), "{name} should be scanned");
        }
    }

    #[test]
    fn detects_source_files_by_extension() {
        for name in ["main.rs", "app.tsx", "utils.py", "Cargo.toml", "README.md", "styles.css"] {
            assert!(is_source_file(name), "{name} should count");
        }
        for name in ["logo.png", "data.bin", "archive.zip", "font.woff2"] {
            assert!(!is_source_file(name), "{name} should not count");
        }
    }

    #[test]
    fn entry_files_are_recognised() {
        assert!(is_entry_file("package.json"));
        assert!(is_entry_file("Cargo.toml"));
        assert!(is_entry_file("main.rs"));
        assert!(!is_entry_file("random.ts"));
    }
}
