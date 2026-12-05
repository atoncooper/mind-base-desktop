//! Per-agent system prompt assembly: base prompt loading + bound-tool schema.

use super::harness;
use super::registry::ToolContext;

/// Schema restricted to one run's bound tool subset (a built-in kind's list
/// or a spawned worker's allow-list).
pub(super) fn schema_for_tools(tools: &[&str]) -> serde_json::Value {
    harness().runtime.schema_for_names(tools)
}

/// Read the run's mandatory base prompt from its data-dir tree
/// (<data>/prompts/<agent>/base.md, bundled fallback when missing).
/// agent is a prompt-tree name: core for the lead, worker for spawned workers.
pub(super) fn base_prompt_dir(ctx: &ToolContext, agent: &str) -> Result<String, String> {
    let dir = ctx
        .db
        .data_dir
        .lock()
        .map_err(|err| format!("failed to acquire data dir lock: {err}"))?;
    Ok(crate::agent::prompts::load_base(&dir, agent))
}

#[cfg(test)]
mod tests {
    use crate::agent::agents::AgentKind;

    #[test]
    fn lead_binds_spawn_tools_workers_do_not() {
        assert!(AgentKind::Core.tools().contains(&"spawn_agent"));
        assert!(AgentKind::Core.tools().contains(&"spawn_team"));
        assert!(AgentKind::Core.tools().contains(&"spawn_agent"));
        assert!(!AgentKind::Core.tools().contains(&"delegate_to_agent"));
    }
}
