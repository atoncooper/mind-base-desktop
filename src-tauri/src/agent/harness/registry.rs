//! Tool registry — the desktop counterpart of app/tools/{base,registry}.py.
//!
//! Every capability an agent can invoke registers one [`LocalTool`]: a wire
//! spec (name / description / JSON-schema parameters) plus an `execute` that
//! receives the per-turn [`ToolContext`]. The OpenAI `tools` array sent to
//! the model is generated from registered specs — never hand-maintained.
//!
//! Mirrors the backend contract where a tool returns `{"content": str,
//! **extras}`: extras ride out of [`ToolOutput`] as provenance hits or
//! nested-agent steps.

use serde_json::Value;

use crate::knowledge::ingest::KnowledgeHit;

/// Nested agent progress surfaced through `delegate_to_agent`.
#[derive(Debug, Clone)]
pub(crate) struct SubStep {
    pub action: String,
    pub query: String,
    pub preview: String,
}

/// Normalized tool result: model-facing text plus structured extras.
#[derive(Debug, Clone, Default)]
pub(crate) struct ToolOutput {
    pub content: String,
    pub hits: Vec<KnowledgeHit>,
    pub sub_steps: Vec<SubStep>,
    /// Vision attachments (image data URLs) — carried onto the tool-result
    /// message for vision-capable models (视觉模型读图).
    pub images: Vec<String>,
}

impl ToolOutput {
    pub(crate) fn text(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            ..Default::default()
        }
    }
}

/// One spawn request: everything needed to mint a worker at run time. The
/// lead agent fills this in through its spawn_agent / spawn_team tools.
#[derive(Debug, Clone)]
pub(crate) struct SpawnRequest {
    pub role: String,
    pub instructions: String,
    /// Self-contained task brief — workers never see the chat history.
    pub task: String,
    /// Optional tool allow-list (None = the default worker set).
    pub tools: Option<Vec<String>>,
    pub max_steps: Option<usize>,
    /// Detached runs return an agent id immediately and land in the task board.
    pub background: bool,
    /// Depth of the *caller*; the runner increments it for the child.
    pub depth: u32,
    /// 调用者的 run id（空 = 主 Agent），用于前端团队树。
    pub parent_id: String,
    /// 后台任务最长运行秒数；None/0 = 不限（默认由任务预算 600s 控制）。
    pub max_runtime_secs: Option<u64>,
}

/// Result of one spawn: either the finished answer or a background agent id.
#[derive(Debug, Clone)]
pub(crate) struct SpawnOutcome {
    pub agent_id: String,
    pub role: String,
    pub answer: String,
    pub sub_steps: Vec<SubStep>,
    pub background: bool,
    /// 后台子代理的检查点 id（= 任务 id）；主代理可在回合结束后用它取回上下文+结果。
    pub checkpoint_id: Option<String>,
}

/// Reentrant spawn channel installed by whoever runs an agent that is allowed
/// to delegate further. Replaces v1's fixed-roster DelegateFn.
pub(crate) type SpawnFn =
    dyn Fn(SpawnRequest) -> Result<SpawnOutcome, String> + Send + Sync + 'static;

/// Per-turn resources every tool may touch.
///
/// Owned (clonable) rather than borrowed so every tool call can be dispatched
/// onto its own thread with a hard timeout (see `harness::runtime`). `Db` is
/// cheap to clone (internally `Arc`), and the two clients are shared behind
/// `Arc`. Network-capable tools resolve their own locking windows (embed
/// outside the lock, store inside).
#[derive(Clone)]
pub(crate) struct ToolContext {
    pub db: crate::infra::db::Db,
    /// Absent when no DashScope key is configured — embedding-backed tools
    /// self-report unavailability instead of failing the whole turn.
    pub embed_client: Option<std::sync::Arc<crate::llm::embeddings::EmbedClient>>,
    /// Present when a conversational provider is configured — needed by tools
    /// that themselves call an LLM (compressed-summary generation).
    pub chat_client: Option<std::sync::Arc<crate::llm::client::ChatClient>>,
    pub session_id: String,
    /// Which agent's ReAct loop this context serves — scopes agent-owned
    /// resources (load_prompt reads this agent's own prompt tree).
    pub agent: crate::agent::agents::AgentKind,
    /// Human/UI identity of this run (role name for workers).
    pub agent_label: String,
    /// 本次运行的唯一 id（主 Agent = "main"），spawn 时记录父子关系。
    pub run_id: String,
    /// Prompt tree this run reads (main / worker / a legacy specialist name).
    pub agent_dir: String,
    /// Spawn channel — present while this run may delegate further (lead, and
    /// workers below the depth cap). None means no spawning here.
    pub spawn: Option<std::sync::Arc<SpawnFn>>,
    /// Depth of this run (0 = lead); children inherit depth + 1.
    pub spawn_depth: u32,
    /// Thinking intensity (1.0 = light … 4.0 = max, continuous): scales the
    /// step budget and appends a matching directive to the lead prompt.
    pub intensity: f32,
    /// Project folder bound to the conversation (Codex-style workspace).
    /// When set, relative file paths / shell cwd / git repo resolve here
    /// instead of the private agent-files sandbox.
    pub workspace: Option<std::path::PathBuf>,
}

/// Wire identity of one registered tool.
#[derive(Debug, Clone)]
pub(crate) struct ToolSpec {
    pub name: &'static str,
    pub description: String,
    pub parameters: Value,
}

/// Behavior half of a tool. `Send + Sync` so each call can run on its own
/// thread (hard timeout in the runtime).
pub(crate) trait LocalTool: Send + Sync {
    fn spec(&self) -> &ToolSpec;
    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String>;
}

/// Registry keyed by tool name; late registration overwrites with a warning
/// (mirrors backend registry.register). Tools live behind `Arc` so a call can
/// be handed to a detached worker thread without borrowing the registry.
#[derive(Default)]
pub(crate) struct ToolRegistry {
    tools: Vec<std::sync::Arc<dyn LocalTool>>,
}

impl ToolRegistry {
    pub(crate) fn register(&mut self, tool: Box<dyn LocalTool>) {
        let tool: std::sync::Arc<dyn LocalTool> = std::sync::Arc::from(tool);
        let name = tool.spec().name;
        if self
            .tools
            .iter()
            .any(|existing| existing.spec().name == name)
        {
            eprintln!("[REGISTRY] tool `{name}` registered twice; overwriting");
            self.tools.retain(|existing| existing.spec().name != name);
        }
        self.tools.push(tool);
    }

    pub(crate) fn get(&self, name: &str) -> Option<std::sync::Arc<dyn LocalTool>> {
        self.tools
            .iter()
            .find(|tool| tool.spec().name == name)
            .cloned()
    }

    pub(crate) fn names(&self) -> Vec<&'static str> {
        self.tools.iter().map(|tool| tool.spec().name).collect()
    }

    /// Full wire specs of every registered tool (name + description) — used
    /// by the agent-status UI and the `harness_tools` command.
    pub(crate) fn specs(&self) -> Vec<ToolSpec> {
        self.tools.iter().map(|tool| tool.spec().clone()).collect()
    }
}

/// Parse the required string argument `name` out of raw tool arguments.
pub(crate) fn require_string_arg(arguments: &str, name: &str) -> Result<String, String> {
    let value: Value =
        serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
    let parsed = value
        .get(name)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or_default();
    if parsed.is_empty() {
        return Err(format!("工具参数缺少 {name}"));
    }
    Ok(parsed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct DummyTool {
        spec: ToolSpec,
    }
    impl LocalTool for DummyTool {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        fn execute(&self, _ctx: &ToolContext, _arguments: &str) -> Result<ToolOutput, String> {
            Ok(ToolOutput::text("ok"))
        }
    }

    fn dummy(name: &'static str) -> DummyTool {
        DummyTool {
            spec: ToolSpec {
                name,
                description: format!("{name} 描述"),
                parameters: json!({"type": "object", "properties": {}}),
            },
        }
    }

    #[test]
    fn registration_overwrites_and_lists() {
        let mut registry = ToolRegistry::default();
        registry.register(Box::new(dummy("alpha")));
        registry.register(Box::new(dummy("beta")));
        assert_eq!(registry.names(), vec!["alpha", "beta"]);

        // Same-name registration replaces rather than duplicates.
        registry.register(Box::new(dummy("alpha")));
        assert_eq!(registry.names(), vec!["beta", "alpha"]);
        assert!(registry.get("alpha").is_some());
        assert!(registry.get("missing").is_none());
    }

    #[test]
    fn require_string_arg_trims_and_rejects_empty() {
        assert_eq!(
            require_string_arg(r#"{"query": " 词 "}"#, "query").unwrap(),
            "词"
        );
        assert!(require_string_arg("{}", "query").is_err());
        assert!(require_string_arg("broken", "query").is_err());
    }
}
