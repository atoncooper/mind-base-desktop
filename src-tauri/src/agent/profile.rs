//! Agent profiles (v2) — one lead agent plus dynamically spawned workers.
//!
//! The v1 design hard-coded seven specialist kinds (chat / memory / note /
//! code / search / academic / research) each with a fixed tool subset and a
//! fixed system prompt. v2 keeps exactly one user-facing agent (lead) and
//! lets it mint workers at run time: a role name, free-form instructions, an
//! explicit tool allow-list and a step budget. Complex work fans out into a
//! team (see spawn_team), and long work runs in the background.
//!
//! Structural caps are enforced here rather than hinted at in the prompt:
//! spawn depth (lead -> worker -> grandchild) and team width.

/// lead = 0, its children = 1, grandchildren = 2. Depth 2 may not spawn.
pub(crate) const MAX_SPAWN_DEPTH: u32 = 3;
/// Widest team the lead may fan out to in one call.
pub(crate) const MAX_TEAM_MEMBERS: usize = 4;
/// Default step budget for a spawned worker.
pub(crate) const WORKER_STEPS: usize = 12;
pub(crate) const WORKER_MAX_STEPS: usize = 30;

/// Tools every worker may use unless the lead narrows or widens the list.
///
/// Deliberately excludes the orchestration tools (spawn_*, agent_*) and the
/// user-facing ask_user: a worker has no user to ask.
pub(crate) const WORKER_TOOLS: &[&str] = &[
    "vector_search",
    "list_documents",
    "search_content",
    "search_chat_history",
    "get_session_findings",
    "web_search",
    "web_crawl",
    "search_docs",
    "read_file",
    "write_file",
    "list_dir",
    "memory_search",
    "plan",
    "load_skill",
    "load_prompt",
];

/// One spawned agent run.
#[derive(Debug, Clone)]
pub(crate) struct AgentProfile {
    /// Role name shown in the UI and used as the persistence identity.
    pub name: String,
    /// Working style / discipline handed to the model.
    pub instructions: String,
    /// Tool allow-list, already validated against the registry.
    pub tools: Vec<String>,
    pub max_steps: usize,
    /// Depth of this run: 0 = lead, 1 = child, 2 = grandchild.
    pub depth: u32,
}

impl AgentProfile {
    pub(crate) fn worker(
        name: &str,
        instructions: &str,
        requested_tools: Option<&[String]>,
        max_steps: Option<usize>,
        depth: u32,
    ) -> Self {
        let tools = match requested_tools {
            Some(list) if !list.is_empty() => list.to_vec(),
            _ => WORKER_TOOLS.iter().map(|s| (*s).to_string()).collect(),
        };
        Self {
            name: normalize_name(name),
            instructions: instructions.trim().to_string(),
            tools,
            max_steps: max_steps.unwrap_or(WORKER_STEPS).clamp(2, WORKER_MAX_STEPS),
            depth,
        }
    }

    /// May this run itself spawn another agent?
    pub(crate) fn can_spawn(&self) -> bool {
        self.depth < MAX_SPAWN_DEPTH
    }

    /// Tools actually bound for this run, filtered by what the registry has.
    pub(crate) fn bound_tools(&self) -> Vec<&'static str> {
        let registered = crate::agent::harness::harness().tool_names();
        self.tools
            .iter()
            .filter_map(|wanted| {
                registered
                    .iter()
                    .find(|name| **name == wanted.as_str())
                    .copied()
            })
            .collect()
    }
}

/// Role names land in the UI, in logs and in the agents column of persisted
/// turns — keep them short, plain and stable.
fn normalize_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_lowercase();
    let clipped: String = trimmed.chars().take(24).collect();
    if clipped.is_empty() {
        "worker".to_string()
    } else {
        clipped
    }
}

/// System prompt of a spawned worker: bundled worker base + the role
/// instructions the lead wrote + the (self-contained) task.
pub(crate) fn worker_system_prompt(base_md: &str, profile: &AgentProfile, task: &str) -> String {
    let instructions = if profile.instructions.is_empty() {
        "（主 Agent 未指定额外工作方式：按通用子代理纪律执行。）"
    } else {
        profile.instructions.as_str()
    };
    format!(
        "{base}\n\n\
         ## 你的角色\n{role}\n\n\
         ## 角色要求\n{instructions}\n\n\
         ## 任务书\n{task}\n\n\
         ## 交付\n\
         只输出结论与交付物，不要寒暄；任务书要求写文件时真的写文件并给出文件名。",
        base = base_md.trim(),
        role = profile.name,
        instructions = instructions,
        task = task.trim()
    )
}

/// Built-in role presets — the lead may name one of these instead of writing
/// instructions from scratch (spawn_agent accepts role_preset).
pub(crate) struct RolePreset {
    pub name: &'static str,
    pub when: &'static str,
    pub instructions: &'static str,
    pub tools: &'static [&'static str],
}

pub(crate) const ROLE_PRESETS: &[RolePreset] = &[
    RolePreset {
        name: "researcher",
        when: "需要从知识库/网页查事实、找依据、多角度搜集材料时",
        instructions: "你是检索型子代理。先把问题拆成 2-4 个查询角度，分别检索，再合并。\
每条结论必须带来源（知识库标题或 URL）；互相矛盾的材料要并列呈现，不要私自取舍。\
不要写成品文稿，只交付结构化事实清单。",
        tools: &[
            "vector_search",
            "list_documents",
            "search_content",
            "web_search",
            "web_crawl",
            "search_docs",
        ],
    },
    RolePreset {
        name: "writer",
        when: "需要产出 Word/PPT/Markdown 等成品文件时",
        instructions: "你是写作型子代理。严格按任务书的结构、页数/字数交付，先把骨架列出来再逐节写。\
成品必须用文件工具真正落盘（不要只贴在回复里），正文避免空话与堆砌形容词。\
交付时说明文件路径、章节/页数、以及哪些地方需要用户补数据。",
        tools: &["vector_search", "read_file", "write_file", "list_dir"],
    },
    RolePreset {
        name: "critic",
        when: "成品需要复核、挑错、按标准验收时",
        instructions: "你是审查型子代理。逐条对照任务书给出的验收标准打分，指出具体位置的具体问题\
（引用原文片段），并给出可直接执行的修改建议。不要重写全文，除非任务书要求。\
结论用「通过 / 需修改 / 不合格」三档之一收尾。",
        tools: &["read_file", "vector_search", "search_content"],
    },
    RolePreset {
        name: "coder",
        when: "需要写代码、改代码、解释实现时",
        instructions: "你是编码型子代理。先读现有代码再动手；改动尽量小且自成一体。\
交付：改了什么（文件 + 函数）、为什么这么改、如何验证（命令或测试）。\
没运行过的验证不要声称已通过。",
        tools: &["read_file", "write_file", "list_dir", "run_command"],
    },
    RolePreset {
        name: "analyst",
        when: "需要处理数据、算指标、做表格时",
        instructions: "你是数据型子代理。先说明数据口径（行数、缺失、字段含义），再算指标。\
所有数字来自实际读取的文件，不估算。结论用表格给出，并注明异常值。",
        tools: &["read_file", "write_file", "list_dir", "vector_search"],
    },
];

pub(crate) fn preset(name: &str) -> Option<&'static RolePreset> {
    ROLE_PRESETS.iter().find(|preset| preset.name == name)
}

/// Compact catalogue rendered into the lead's system prompt so the model
/// knows which presets exist without an extra tool round-trip.
pub(crate) fn presets_catalogue() -> String {
    ROLE_PRESETS
        .iter()
        .map(|preset| format!("- {}：{}", preset.name, preset.when))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_normalized_and_bounded() {
        assert_eq!(normalize_name("  Deck Writer!! "), "deck-writer");
        assert_eq!(normalize_name("---"), "worker");
        assert_eq!(normalize_name(""), "worker");
        assert!(normalize_name(&"很长的角色名字".repeat(10)).chars().count() <= 24);
    }

    #[test]
    fn worker_defaults_and_clamps() {
        let profile = AgentProfile::worker("w", "教学", None, None, 1);
        assert_eq!(profile.max_steps, WORKER_STEPS);
        assert!(profile.tools.iter().any(|t| t == "read_file"));
        assert!(profile.tools.iter().all(|t| t != "ask_user"));
        assert!(profile.tools.iter().all(|t| !t.starts_with("spawn_")));

        let clamped = AgentProfile::worker("w", "", Some(&["read_file".to_string()]), Some(999), 1);
        assert_eq!(clamped.max_steps, WORKER_MAX_STEPS);
        assert_eq!(clamped.tools, vec!["read_file".to_string()]);
    }

    #[test]
    fn depth_cap_blocks_grandchild_spawning() {
        assert!(AgentProfile::worker("a", "", None, None, 0).can_spawn());
        assert!(AgentProfile::worker("b", "", None, None, 1).can_spawn());
        assert!(!AgentProfile::worker("c", "", None, None, MAX_SPAWN_DEPTH).can_spawn());
    }

    #[test]
    fn prompt_carries_role_instructions_and_task() {
        let profile = AgentProfile::worker("deck-writer", "每页不超过 5 条", None, None, 1);
        let prompt = worker_system_prompt("子代理铁律", &profile, "做 8 页季度汇报");
        assert!(prompt.starts_with("子代理铁律"));
        assert!(prompt.contains("deck-writer"));
        assert!(prompt.contains("每页不超过 5 条"));
        assert!(prompt.contains("做 8 页季度汇报"));
    }

    #[test]
    fn presets_are_named_and_unique() {
        assert!(preset("researcher").is_some());
        assert!(preset("nope").is_none());
        let mut names: Vec<&str> = ROLE_PRESETS.iter().map(|p| p.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ROLE_PRESETS.len());
        assert!(presets_catalogue().contains("researcher"));
    }
}
