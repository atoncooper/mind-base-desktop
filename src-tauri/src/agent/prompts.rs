//! Filesystem-backed agent prompts — the desktop port's editable prompt
//! layer, mirroring the skills pack pattern (scan, never join user input).
//!
//! Layout: `<data>/prompts/<agent>/**\*.md` — one directory tree per agent
//! (`chat` / `memory` / `note` / `code` / `search`). Each tree has a
//! mandatory `base.md` (injected into the system prompt every turn); every
//! other `*.md` is a *loadable* prompt the model pulls on demand via the
//! `load_prompt` tool (the system prompt only carries a name + description
//! index — progressive disclosure).
//!
//! Bundled defaults are compiled in with `include_str!` and seeded on
//! startup; user edits win, a deleted file falls back to the bundled content
//! at read time (and is re-seeded on next start). Files are read per turn,
//! so edits apply to the very next message — no restart.

use std::path::{Path, PathBuf};

use crate::agent::agents::AgentKind;

const PROMPTS_DIR_NAME: &str = "prompts";

/// Bundled defaults: `(agent dir, relative path, content)`. The base.md
/// entries must stay in sync with the per-agent prompts in `agents.rs`.
const BUNDLED: &[(&str, &str, &str)] = &[
    // core：唯一面向用户的 agent；worker：core 派发的子代理。
    // 目录：code/ 写代码与规约、common/ 通用模式（排版/数学/可视化…）、research/ 科研、work/ 交付与日常。
    ("core", "base.md", include_str!("../../prompts/core/base.md")),
    ("core", "code/写代码.md", include_str!("../../prompts/core/code/写代码.md")),
    ("core", "code/单元测试.md", include_str!("../../prompts/core/code/单元测试.md")),
    ("core", "code/命名与常量.md", include_str!("../../prompts/core/code/命名与常量.md")),
    ("core", "code/安全规范.md", include_str!("../../prompts/core/code/安全规范.md")),
    ("core", "code/工程结构与依赖.md", include_str!("../../prompts/core/code/工程结构与依赖.md")),
    ("core", "code/并发规范.md", include_str!("../../prompts/core/code/并发规范.md")),
    ("core", "code/异常与日志.md", include_str!("../../prompts/core/code/异常与日志.md")),
    ("core", "code/数据库规范.md", include_str!("../../prompts/core/code/数据库规范.md")),
    ("core", "code/编码风格.md", include_str!("../../prompts/core/code/编码风格.md")),
    ("core", "common/可视化.md", include_str!("../../prompts/core/common/可视化.md")),
    ("core", "common/学习计划.md", include_str!("../../prompts/core/common/学习计划.md")),
    ("core", "common/快速问答.md", include_str!("../../prompts/core/common/快速问答.md")),
    ("core", "common/排版规范.md", include_str!("../../prompts/core/common/排版规范.md")),
    ("core", "common/数学.md", include_str!("../../prompts/core/common/数学.md")),
    ("core", "common/联网委托.md", include_str!("../../prompts/core/common/联网委托.md")),
    ("core", "research/科研.md", include_str!("../../prompts/core/research/科研.md")),
    ("core", "work/ppt生成.md", include_str!("../../prompts/core/work/ppt生成.md")),
    ("core", "work/word文档.md", include_str!("../../prompts/core/work/word文档.md")),
    ("core", "work/文档交付.md", include_str!("../../prompts/core/work/文档交付.md")),
    ("core", "work/日常对话.md", include_str!("../../prompts/core/work/日常对话.md")),
    ("worker", "base.md", include_str!("../../prompts/worker/base.md")),
];

/// 已重命名/废弃的内置提示词：数据目录里仍是旧版内容时自动删除，避免重复。
const RETIRED: &[&str] = &[
    // 旧版根目录文件（已迁到子目录）
    "core/代码任务.md",
    "core/深度研究.md",
    "core/文档交付.md",
    "core/日常工作.md",
    "core/可视化.md",
    "core/数学.md",
    "core/快速问答.md",
    "core/学习计划.md",
    "core/联网委托.md",
    "core/视频解析.md",
    // main → core 改名前的遗留
    "main/代码任务.md",
    "main/深度研究.md",
    "main/文档交付.md",
    "main/日常工作.md",
    "main/work/日常工作.md",
    "main/可视化.md",
    "main/数学.md",
    "main/快速问答.md",
    "main/学习计划.md",
    "main/联网委托.md",
    "main/视频解析.md",
    // code/common → common（与 code 同级）
    "core/code/common/可视化.md",
    "core/code/common/学习计划.md",
    "core/code/common/快速问答.md",
    "core/code/common/数学.md",
    "core/code/common/联网委托.md",
    "core/code/common/视频解析.md",
    "core/common/视频解析.md",
    "core/视频解析.md",
];

/// 已重命名/废弃的内置提示词：数据目录里仍是旧版内容时自动删除，避免重复。


/// 已重命名/废弃的内置提示词：数据目录里仍是旧版内容时自动删除，避免重复。


pub(crate) fn prompts_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(PROMPTS_DIR_NAME)
}

const MANIFEST_NAME: &str = ".bundled.json";

/// FNV-1a 64：稳定的内容指纹（跨进程/跨版本一致，只用于判断「用户是否改过」）。
fn content_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn read_manifest(dir: &Path) -> std::collections::HashMap<String, u64> {
    let path = dir.join(MANIFEST_NAME);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return std::collections::HashMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn write_manifest(dir: &Path, manifest: &std::collections::HashMap<String, u64>) {
    let path = dir.join(MANIFEST_NAME);
    match serde_json::to_string_pretty(manifest) {
        Ok(raw) => {
            if let Err(err) = std::fs::write(&path, raw) {
                eprintln!("[PROMPTS] cannot write manifest {}: {err}", path.display());
            }
        }
        Err(err) => eprintln!("[PROMPTS] cannot encode manifest: {err}"),
    }
}

/// Seed bundled prompt files.
///
/// - 文件不存在 → 写入内置默认值；
/// - 文件存在且内容仍是「上次内置版本」（指纹＝清单里的值）→ 升级为新内置版本；
/// - 文件存在但用户改过 → 保留用户内容，只更新清单里的内置指纹；
/// - 用户删掉的文件下次启动会重新出现。
///
/// 这样提示词随版本更新能真正到达用户，又不会覆盖用户自己的修改。
pub(crate) fn seed_defaults(data_dir: &Path) {
    migrate_legacy_dir(data_dir);
    seed_with(data_dir, BUNDLED);
}

/// 旧版本把核心提示词放在 prompts/main，启动时迁移到 prompts/core。
fn migrate_legacy_dir(data_dir: &Path) {
    let dir = prompts_dir(data_dir);
    let legacy = dir.join("main");
    let target = dir.join("core");
    if legacy.is_dir() && !target.exists() {
        if let Err(err) = std::fs::rename(&legacy, &target) {
            eprintln!("[PROMPTS] cannot migrate prompts/main: {err}");
        } else {
            crate::infra::logging::info("prompts", "已把 prompts/main 迁移为 prompts/core");
        }
    }
    // 清单里的键也要跟着改名，否则 core/base.md 会被当成「用户改过」而不升级。
    let mut manifest = read_manifest(&dir);
    if manifest.is_empty() {
        return;
    }
    let renamed: Vec<String> = manifest
        .keys()
        .filter_map(|key| key.strip_prefix("main/").map(|rest| format!("core/{rest}")))
        .collect();
    let mut changed = false;
    for key in renamed {
        let rest = key.trim_start_matches("core/").to_string();
        if let Some(hash) = manifest.remove(&format!("main/{rest}")) {
            manifest.insert(key, hash);
            changed = true;
        }
    }
    if changed {
        write_manifest(&dir, &manifest);
    }
}

fn seed_with(data_dir: &Path, bundled: &[(&str, &str, &str)]) {
    let dir = prompts_dir(data_dir);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        eprintln!("[PROMPTS] cannot create {}: {err}", dir.display());
        return;
    }
    let mut manifest = read_manifest(&dir);
    // 首次启用清单（旧版本没有 .bundled.json）：把已存在的文件视为内置默认值，
    // 这样提示词首次升级能真正落地；之后才以清单指纹判断用户是否改过。
    let first_run = manifest.is_empty();
    for (agent, rel, content) in bundled {
        let key = format!("{agent}/{rel}");
        let path = dir.join(agent).join(rel);
        let bundled_hash = content_hash(content);
        match std::fs::read_to_string(&path) {
            Ok(existing) => {
                let existing_hash = content_hash(&existing);
                let pristine =
                    first_run || manifest.get(&key).copied() == Some(existing_hash);
                if pristine && existing_hash != bundled_hash {
                    if let Err(err) = std::fs::write(&path, content) {
                        eprintln!("[PROMPTS] cannot upgrade {}: {err}", path.display());
                        continue;
                    }
                    crate::infra::logging::info(
                        "prompts",
                        &format!("提示词已更新到内置版本：{key}"),
                    );
                }
                manifest.insert(key, bundled_hash);
            }
            Err(_) => {
                if let Some(parent) = path.parent() {
                    if let Err(err) = std::fs::create_dir_all(parent) {
                        eprintln!("[PROMPTS] cannot create {}: {err}", parent.display());
                        continue;
                    }
                }
                if let Err(err) = std::fs::write(&path, content) {
                    eprintln!("[PROMPTS] cannot seed {}: {err}", path.display());
                    continue;
                }
                manifest.insert(key, bundled_hash);
            }
        }
    }
    cleanup_retired(&dir, &mut manifest);
    write_manifest(&dir, &manifest);
}

/// 删除已重命名/废弃的内置提示词：只在文件内容仍是「上次内置版本」时删，
/// 用户改过的保留。
fn cleanup_retired(dir: &Path, manifest: &mut std::collections::HashMap<String, u64>) {
    for key in RETIRED {
        let path = dir.join(key);
        let Ok(existing) = std::fs::read_to_string(&path) else {
            manifest.remove(*key);
            continue;
        };
        let pristine = manifest.get(*key).copied() == Some(content_hash(&existing));
        manifest.remove(*key);
        if pristine {
            let _ = std::fs::remove_file(&path);
            crate::infra::logging::info("prompts", &format!("已移除废弃的内置提示词：{key}"));
        }
    }
}

/// Strip a leading BOM and the optional `---` frontmatter block, returning
/// `(description, body)`. Frontmatter keys other than `description` are
/// ignored; a file without frontmatter is all body (skills parity).
fn split_frontmatter(raw: &str) -> (Option<String>, &str) {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let text = text.trim_start();
    if let Some(rest) = text.strip_prefix("---") {
        if let Some((front, body)) = rest.split_once("---") {
            let mut description = None;
            for line in front.lines() {
                if let Some((key, value)) = line.split_once(':') {
                    if key.trim() == "description" {
                        description = Some(value.trim().to_string());
                    }
                }
            }
            return (description, body.trim_start());
        }
    }
    (None, text)
}

/// Prompt tree of a built-in run: the only built-in agent is core.
pub(crate) fn agent_dir(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Core => "core",
    }
}

fn bundled_base(agent: &str) -> &'static str {
    BUNDLED
        .iter()
        .find(|(dir, rel, _)| *dir == agent && *rel == "base.md")
        .map(|(_, _, content)| *content)
        .unwrap_or("")
}

/// The agent's mandatory base prompt: the data-dir `base.md` when readable
/// and non-empty, the bundled default otherwise. Read every turn — edits
/// apply to the next message without a restart.
pub(crate) fn load_base(data_dir: &Path, agent: &str) -> String {
    let path = prompts_dir(data_dir).join(agent).join("base.md");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        let (_, body) = split_frontmatter(&raw);
        let body = body.trim();
        if !body.is_empty() {
            return body.to_string();
        }
    }
    bundled_base(agent).to_string()
}

/// Recursively collect `(relative name, raw content)` for every `*.md` under
/// `root`, separators normalized to `/` so names are stable across platforms.
fn collect_md_files(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_md_files(root, &path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Some(rel) = path.strip_prefix(root).ok().and_then(|p| p.to_str()) else {
                continue;
            };
            out.push((rel.replace('\\', "/"), raw));
        }
    }
}

/// Digest of the agent's loadable prompts — relative name + frontmatter
/// description, base.md excluded. Subdirectories become part of the name
/// (`写作/简历`), which is the tree-management story. Empty string when
/// nothing is loadable (callers append nothing).
pub(crate) fn prompts_index(data_dir: &Path, agent: &str) -> String {
    let root = prompts_dir(data_dir).join(agent);
    let mut found = Vec::new();
    collect_md_files(&root, &root, &mut found);
    found.retain(|(rel, _)| rel != "base.md");
    found.sort_by(|a, b| a.0.cmp(&b.0));
    if found.is_empty() {
        return String::new();
    }
    let mut lines = Vec::new();
    for (rel, raw) in &found {
        let (description, _) = split_frontmatter(raw);
        let description = description.unwrap_or_else(|| "（无描述）".to_string());
        lines.push(format!(
            "- `{}`：{}",
            rel.trim_end_matches(".md"),
            description
        ));
    }
    format!(
        "以下提示词可用（本 agent 的专门指令）。当任务与某条提示词的描述相关时，\
         先用 load_prompt 载入完整内容并遵循：\n{}",
        lines.join("\n")
    )
}

/// Load one loadable prompt's full body by relative name — the backticked
/// token in the index (`联网委托`, `写作/简历`). Matched against a scan of
/// the agent's tree (user input is never joined into a path, so traversal
/// is structurally impossible); falls back to the bundled default when the
/// file is missing on disk.
pub(crate) fn read_prompt_body(
    data_dir: &Path,
    agent: &str,
    name: &str,
) -> Result<String, String> {
    let wanted = name.trim().trim_end_matches(".md");
    if wanted.is_empty() {
        return Err("提示词名称不能为空".to_string());
    }
    let root = prompts_dir(data_dir).join(agent);
    let mut found = Vec::new();
    collect_md_files(&root, &root, &mut found);
    for (rel, raw) in found {
        if rel.trim_end_matches(".md") == wanted {
            let (_, body) = split_frontmatter(&raw);
            return Ok(format!("# 提示词：{wanted}\n\n{}", body.trim()));
        }
    }
    let wanted_file = format!("{wanted}.md");
    for (dir, rel, content) in BUNDLED {
        if *dir == agent && *rel == wanted_file {
            let (_, body) = split_frontmatter(content);
            return Ok(format!("# 提示词：{wanted}\n\n{}", body.trim()));
        }
    }
    Err(format!(
        "未找到提示词 `{name}`；可用清单见系统提示中的「可加载提示词」"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mb-prompts-test-{}-{}",
                std::process::id(),
                tag
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn frontmatter_split_handles_bom_and_optional_block() {
        let (desc, body) = split_frontmatter("\u{feff}---\ndescription: 检索策略\n---\n\n正文");
        assert_eq!(desc.as_deref(), Some("检索策略"));
        assert_eq!(body.trim(), "正文");

        let (desc, body) = split_frontmatter("没有 frontmatter 的正文");
        assert_eq!(desc, None);
        assert_eq!(body.trim(), "没有 frontmatter 的正文");
    }

    #[test]
    fn seed_creates_missing_files_and_never_overwrites() {
        let temp = TempDir::new("seed");
        seed_defaults(&temp.0);
        let base = temp.0.join("prompts").join("core").join("base.md");
        assert!(base.is_file(), "bundled base seeded");

        // User edits win: a modified file is left untouched by re-seeding.
        std::fs::write(&base, "用户自定义内容").expect("edit base");
        seed_defaults(&temp.0);
        assert_eq!(
            std::fs::read_to_string(&base).expect("read back"),
            "用户自定义内容"
        );
    }

    #[test]
    fn seed_upgrades_pristine_defaults_but_keeps_user_edits() {
        let temp = TempDir::new("sync");
        let bundled_v1: &[(&str, &str, &str)] = &[("core", "base.md", "v1 内置")];
        seed_with(&temp.0, bundled_v1);
        let base = temp.0.join("prompts").join("core").join("base.md");
        assert_eq!(std::fs::read_to_string(&base).expect("read"), "v1 内置");

        // 未修改 → 升级到 v2
        let bundled_v2: &[(&str, &str, &str)] = &[("core", "base.md", "v2 内置")];
        seed_with(&temp.0, bundled_v2);
        assert_eq!(std::fs::read_to_string(&base).expect("read"), "v2 内置");

        // 用户改过 → 保留用户内容，再升级也不覆盖
        std::fs::write(&base, "用户自己写的").expect("edit");
        let bundled_v3: &[(&str, &str, &str)] = &[("core", "base.md", "v3 内置")];
        seed_with(&temp.0, bundled_v3);
        assert_eq!(std::fs::read_to_string(&base).expect("read"), "用户自己写的");
    }

    #[test]
    fn load_base_reads_user_edit_and_falls_back_to_bundled() {
        let temp = TempDir::new("base");
        // No file -> bundled default of the lead tree.
        let fallback = load_base(&temp.0, "core");
        assert!(fallback.contains("核心 Agent"), "bundled core base used");

        // User edit replaces it verbatim (empty file also falls back).
        let base = prompts_dir(&temp.0).join("core").join("base.md");
        std::fs::create_dir_all(base.parent().expect("parent")).expect("mkdir");
        std::fs::write(&base, "---\ndescription: 忽略\n---\n自定义核心规则").expect("write");
        assert_eq!(load_base(&temp.0, "core"), "自定义核心规则");
        std::fs::write(&base, "").expect("empty");
        assert!(load_base(&temp.0, "core").contains("核心 Agent"));

        // The worker tree has its own bundled base.
        assert!(load_base(&temp.0, "worker").contains("子代理"));
    }

    #[test]
    fn index_lists_nested_prompts_and_excludes_base() {
        let temp = TempDir::new("index");
        let lead_dir = prompts_dir(&temp.0).join("core");
        std::fs::create_dir_all(lead_dir.join("写作")).expect("mkdir");
        std::fs::write(lead_dir.join("base.md"), "必载核心，不该出现在索引里").expect("write base");
        std::fs::write(
            lead_dir.join("联网委托.md"),
            "---\ndescription: 联网委托细则\n---\n正文",
        )
        .expect("write loadable");
        std::fs::write(
            lead_dir.join("写作").join("简历.md"),
            "无 frontmatter 也应被发现",
        )
        .expect("write nested");

        let index = prompts_index(&temp.0, "core");
        assert!(index.contains("联网委托"));
        assert!(index.contains("写作/简历"), "nested tree path as name");
        assert!(index.contains("（无描述）"));
        assert!(!index.contains("base"), "base.md excluded");

        // An agent without loadable prompts yields an empty digest.
        assert_eq!(prompts_index(&temp.0, "worker"), "");
    }

    #[test]
    fn read_prompt_body_scans_tree_and_falls_back_to_bundled() {
        let temp = TempDir::new("read");
        // Bundled fallback without any seeded file.
        assert!(!read_prompt_body(&temp.0, "core", "common/联网委托")
            .expect("bundled fallback")
            .is_empty());
        // Unknown name errors without panicking on traversal-looking input.
        assert!(read_prompt_body(&temp.0, "core", "../../etc/passwd").is_err());
        assert!(read_prompt_body(&temp.0, "core", "  ").is_err());

        // Disk content wins over the bundled default once seeded.
        let nested = prompts_dir(&temp.0).join("core").join("写作");
        std::fs::create_dir_all(&nested).expect("mkdir");
        std::fs::write(nested.join("简历.md"), "自定义简历规则").expect("write");
        let body = read_prompt_body(&temp.0, "core", "写作/简历.md").expect("nested read");
        assert!(body.contains("自定义简历规则"));
        assert!(body.starts_with("# 提示词：写作/简历"));
    }
}
