//! 工作区 git 改动统计：用于对话里的「已编辑文件」卡片。
//!
//! 统计范围 = 工作树相对 HEAD 的所有未提交改动：
//! - 已跟踪文件的暂存 / 未暂存增删（git diff --numstat / --cached --numstat）
//! - 未跟踪文件（git ls-files --others --exclude-standard），按行数计为新增
//!
//! 这样无论是 agent 的 write_file、还是 run_command 里跑的脚本，只要改了文件都能统计到。

use std::collections::BTreeMap;
use std::process::Command;

use serde::Serialize;

/// 单个文件的增删统计。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitFileChange {
    pub path: String,
    pub added: i64,
    pub removed: i64,
    /// M = 修改，A = 新增，D = 删除
    pub status: String,
}

const MAX_FILES: usize = 200;
const MAX_UNTRACKED_LINES: usize = 20000;

fn run_git(dir: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|err| format!("无法执行 git：{err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git 失败：{}", stderr.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// 解析 numstat 输出（"added\tremoved\tpath"），二进制文件记 0/0。
fn parse_numstat(text: &str, into: &mut BTreeMap<String, (i64, i64)>) {
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let added = parts.next().unwrap_or("0");
        let removed = parts.next().unwrap_or("0");
        let path = parts.next().unwrap_or("").trim();
        if path.is_empty() {
            continue;
        }
        let added = added.parse::<i64>().unwrap_or(0);
        let removed = removed.parse::<i64>().unwrap_or(0);
        let entry = into.entry(path.to_string()).or_insert((0, 0));
        entry.0 += added;
        entry.1 += removed;
    }
}

fn count_lines(path: &std::path::Path) -> i64 {
    let Ok(content) = std::fs::read_to_string(path) else {
        return 0;
    };
    let lines = content.lines().count() as i64;
    lines.min(MAX_UNTRACKED_LINES as i64)
}

/// 会话开始时的 git 基线。
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct GitBaseline {
    /// 基线 commit（stash create 的提交，或 HEAD）。
    pub commit: String,
    /// 基线时已存在的未跟踪文件。
    #[serde(default)]
    pub untracked: Vec<String>,
}

/// 采集当前工作区的基线（不改动工作树）。
pub fn capture_baseline(path: &str) -> GitBaseline {
    let commit = run_git(path, &["stash", "create"])
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .or_else(|| run_git(path, &["rev-parse", "HEAD"]).ok().map(|t| t.trim().to_string()))
        .unwrap_or_default();
    let untracked = run_git(path, &["ls-files", "--others", "--exclude-standard"])
        .map(|text| text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    GitBaseline { commit, untracked }
}

/// 收集一个工作区的 git 改动；不是 git 仓库时返回空列表。
pub fn collect(path: &str, baseline: Option<&GitBaseline>) -> Result<Vec<GitFileChange>, String> {
    if path.trim().is_empty() {
        return Ok(Vec::new());
    }
    let inside = run_git(path, &["rev-parse", "--is-inside-work-tree"])?;
    if inside.trim() != "true" {
        return Ok(Vec::new());
    }

    let mut changes: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    match baseline {
        // 有基线：只统计基线之后的改动（含 staged / unstaged / 删除）。
        Some(base) if !base.commit.is_empty() => {
            parse_numstat(&run_git(path, &["diff", "--numstat", &base.commit])?, &mut changes);
        }
        _ => {
            parse_numstat(&run_git(path, &["diff", "--numstat"])?, &mut changes);
            parse_numstat(&run_git(path, &["diff", "--cached", "--numstat"])?, &mut changes);
        }
    }

    // 未跟踪文件：基线之后新出现的才计为新增。
    let untracked = run_git(path, &["ls-files", "--others", "--exclude-standard"])?;
    let known: std::collections::HashSet<&str> = baseline
        .map(|base| base.untracked.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let mut untracked_now: std::collections::HashSet<String> = std::collections::HashSet::new();
    for rel in untracked.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if known.contains(rel) {
            continue;
        }
        untracked_now.insert(rel.to_string());
        let full = std::path::Path::new(path).join(rel);
        let lines = count_lines(&full);
        changes.insert(rel.to_string(), (lines, 0));
    }

    let mut rows: Vec<GitFileChange> = changes
        .into_iter()
        .filter(|(_, (added, removed))| *added > 0 || *removed > 0)
        .map(|(path, (added, removed))| GitFileChange {
            status: if untracked_now.contains(&path) { "A" } else { "M" }.to_string(),
            path,
            added,
            removed,
        })
        .collect();
    rows.sort_by(|a, b| (b.added + b.removed).cmp(&(a.added + a.removed)));
    rows.truncate(MAX_FILES);
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_numstat_accumulates_per_path() {
        let mut map = BTreeMap::new();
        parse_numstat("3\t1\tsrc/a.rs\n-\t-\timg.png\n", &mut map);
        parse_numstat("2\t0\tsrc/a.rs\n", &mut map);
        assert_eq!(map.get("src/a.rs"), Some(&(5, 1)));
        assert_eq!(map.get("img.png"), Some(&(0, 0)));
    }

    #[test]
    fn empty_path_is_a_noop() {
        assert!(collect("", None).unwrap().is_empty());
    }
}

/// 单文件在会话基线前后的内容（用于右侧 diff 查看器）。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub old: String,
    pub new: String,
    /// A = 新增，M = 修改，D = 删除
    pub status: String,
}

/// 读取某个文件在基线 commit 与当前工作树中的内容。
pub fn file_diff(path: &str, baseline: Option<&GitBaseline>, file: &str) -> Result<FileDiff, String> {
    let clean = file.trim();
    if clean.is_empty() {
        return Err("文件路径为空".to_string());
    }
    let commit = baseline.map(|base| base.commit.as_str()).unwrap_or("");
    let old = if commit.is_empty() {
        String::new()
    } else {
        run_git(path, &["show", &format!("{commit}:{clean}")]).unwrap_or_default()
    };
    let full = std::path::Path::new(path).join(clean);
    let new = std::fs::read_to_string(&full).unwrap_or_default();
    let status = if old.is_empty() && !new.is_empty() {
        "A"
    } else if !old.is_empty() && new.is_empty() {
        "D"
    } else {
        "M"
    };
    Ok(FileDiff {
        old,
        new,
        status: status.to_string(),
    })
}
