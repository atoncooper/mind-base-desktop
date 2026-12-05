//! Plan state machine behind the `plan` tool: a small directed acyclic graph.
//!
//! 节点 = 一项可检查的工作，边 = 依赖（node.deps 指向必须先完成的节点）。
//! 运行时负责校验（唯一 id、依赖存在、无环），并把「就绪节点」算出来给模型，
//! 模型据此决定自己做还是 spawn_agent 派发。子代理各自持有自己的 DAG。

use std::collections::{HashMap, HashSet, VecDeque};

use super::{ToolContext, ToolOutput};

/// One node of the plan graph (frontend-facing).
#[derive(Debug, Clone, serde::Serialize)]
pub struct PlanNodeView {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub deps: Vec<String>,
    pub status: String, // pending | in_progress | done | failed | skipped
    #[serde(default)]
    pub note: String,
    /// 建议执行者：main / worker（子代理）。
    #[serde(default)]
    pub agent: String,
}

/// Serialized snapshot of the current plan (frontend-facing shape).
#[derive(Debug, Clone, serde::Serialize)]
pub struct PlanSnapshot {
    pub version: u32,
    pub nodes: Vec<PlanNodeView>,
    pub done: usize,
    pub total: usize,
    /// 依赖已满足、可以立刻做的节点 id。
    pub ready: Vec<String>,
    /// 依赖成环（正常不会出现；防御性字段）。
    pub has_cycle: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlanStatus {
    Pending,
    InProgress,
    Done,
    Failed,
    Skipped,
}

impl PlanStatus {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            "skipped" => Some(Self::Skipped),
            _ => None,
        }
    }
    fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
    fn finished(&self) -> bool {
        matches!(self, Self::Done | Self::Skipped)
    }
    fn mark(&self) -> &'static str {
        match self {
            Self::Pending => "·",
            Self::InProgress => "▶",
            Self::Done => "✓",
            Self::Failed => "✗",
            Self::Skipped => "⊘",
        }
    }
}

#[derive(Debug, Clone)]
struct PlanNode {
    id: String,
    title: String,
    detail: String,
    deps: Vec<String>,
    status: PlanStatus,
    note: String,
    agent: String,
}

/// Per-run plan state — created via the plan tool, mutated as the run
/// proceeds, logged as checkpoint events.
#[derive(Debug, Clone, Default)]
pub(super) struct PlanState {
    version: u32,
    nodes: Vec<PlanNode>,
    replans: u32,
}

impl PlanState {
    fn done_count(&self) -> usize {
        self.nodes.iter().filter(|node| node.status.finished()).count()
    }

    /// 依赖已满足、尚未开始的节点。
    fn ready_ids(&self) -> Vec<String> {
        let done: HashSet<&str> = self
            .nodes
            .iter()
            .filter(|node| node.status.finished())
            .map(|node| node.id.as_str())
            .collect();
        self.nodes
            .iter()
            .filter(|node| node.status == PlanStatus::Pending)
            .filter(|node| node.deps.iter().all(|dep| done.contains(dep.as_str())))
            .map(|node| node.id.clone())
            .collect()
    }

    fn has_cycle(&self) -> bool {
        matches!(topo_order(&self.nodes), Err(_))
    }

    pub(super) fn snapshot(&self) -> PlanSnapshot {
        PlanSnapshot {
            version: self.version,
            total: self.nodes.len(),
            done: self.done_count(),
            ready: self.ready_ids(),
            has_cycle: self.has_cycle(),
            nodes: self
                .nodes
                .iter()
                .map(|node| PlanNodeView {
                    id: node.id.clone(),
                    title: node.title.clone(),
                    detail: node.detail.clone(),
                    deps: node.deps.clone(),
                    status: node.status.as_str().to_string(),
                    note: node.note.clone(),
                    agent: node.agent.clone(),
                })
                .collect(),
        }
    }

    fn render(&self) -> String {
        let mut lines = vec![format!(
            "【任务计划 v{} · DAG · {}/{} 完成】",
            self.version,
            self.done_count(),
            self.nodes.len()
        )];
        // 依赖反向索引：who depends on me
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
        for node in &self.nodes {
            for dep in &node.deps {
                children.entry(dep.as_str()).or_default().push(node.id.as_str());
            }
        }
        for node in &self.nodes {
            let who = if node.agent.is_empty() { "core" } else { &node.agent };
            let mut line = format!("{} [{}] {} {}", node.status.mark(), node.id, node.title, who);
            if !node.deps.is_empty() {
                line.push_str(&format!("　依赖：{}", node.deps.join(", ")));
            }
            if let Some(next) = children.get(node.id.as_str()) {
                line.push_str(&format!("　后续：{}", next.join(", ")));
            }
            if !node.note.is_empty() {
                line.push_str(&format!("　—— {}", node.note));
            }
            lines.push(line);
        }
        let ready = self.ready_ids();
        if !ready.is_empty() {
            lines.push(format!("就绪（依赖已满足）：{}", ready.join(", ")));
        } else if self.done_count() == self.nodes.len() {
            lines.push("全部节点已完成。".to_string());
        }
        lines.join("\n")
    }
}

const PLAN_REVISE_LIMIT: u32 = 3;

/// 纯链式计划提示：每个节点最多一个前置、最多一个后继（3 个节点以上）。
/// 链式 DAG 看起来就是一条串联链表，除了确实只能串行的任务，一般都存在可并行部分。
fn chain_hint(nodes: &[PlanNode]) -> Option<String> {
    if nodes.len() < 3 {
        return None;
    }
    let mut children: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for node in nodes {
        for dep in &node.deps {
            *children.entry(dep.as_str()).or_insert(0) += 1;
        }
    }
    let single_parent = nodes.iter().all(|node| node.deps.len() <= 1);
    let single_child = nodes.iter().all(|node| children.get(node.id.as_str()).copied().unwrap_or(0) <= 1);
    if single_parent && single_child {
        Some(
            "提示：这次计划是纯链式（每个节点最多一个前置/后继），看起来像串联清单。\
             除非任务本身只能串行，否则请找出可以同时做的部分（例如多个检索、多个文件、多个验证），\
             拆成并行分支后再用 action=revise 重画；并行节点可以一起派给子代理。"
                .to_string(),
        )
    } else {
        None
    }
}

/// Kahn 拓扑排序；有环时返回环上剩下的节点 id。
fn topo_order(nodes: &[PlanNode]) -> Result<Vec<String>, Vec<String>> {
    let ids: HashSet<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
    let mut indegree: HashMap<&str, usize> = nodes.iter().map(|node| (node.id.as_str(), 0)).collect();
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for node in nodes {
        for dep in &node.deps {
            if !ids.contains(dep.as_str()) {
                continue;
            }
            *indegree.entry(node.id.as_str()).or_insert(0) += 1;
            children.entry(dep.as_str()).or_default().push(node.id.as_str());
        }
    }
    let mut queue: VecDeque<&str> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut order = Vec::new();
    while let Some(id) = queue.pop_front() {
        order.push(id.to_string());
        if let Some(next) = children.get(id) {
            for child in next {
                if let Some(degree) = indegree.get_mut(child) {
                    *degree = degree.saturating_sub(1);
                    if *degree == 0 {
                        queue.push_back(child);
                    }
                }
            }
        }
    }
    if order.len() == nodes.len() {
        Ok(order)
    } else {
        let remaining: Vec<String> = nodes
            .iter()
            .map(|node| node.id.clone())
            .filter(|id| !order.contains(id))
            .collect();
        Err(remaining)
    }
}

/// Handle one `plan` tool call against the run's plan state machine.
/// Every mutation is logged as a checkpoint event (events.jsonl) and pushed
/// to the frontend via the on_plan callback.
pub(super) fn apply_plan(
    plan: &mut Option<PlanState>,
    arguments: &str,
    ctx: &ToolContext,
    step_no: u32,
) -> ToolOutput {
    let value: serde_json::Value = match serde_json::from_str(arguments) {
        Ok(value) => value,
        Err(err) => return ToolOutput::text(format!("plan 参数解析失败：{err}")),
    };
    let action = value.get("action").and_then(|a| a.as_str()).unwrap_or("");

    fn parse_nodes(value: &serde_json::Value) -> Result<Vec<PlanNode>, String> {
        let raw = value
            .get("nodes")
            .and_then(|nodes| nodes.as_array())
            .cloned()
            .or_else(|| value.get("steps").and_then(|steps| steps.as_array()).cloned())
            .unwrap_or_default();
        if raw.is_empty() {
            return Err("nodes 不能为空".to_string());
        }
        let mut nodes = Vec::new();
        for (index, item) in raw.iter().enumerate() {
            if let Some(text) = item.as_str() {
                // 兼容旧的 steps: ["..."]：顺序执行，自动串成链。
                let previous = nodes.last().map(|node: &PlanNode| node.id.clone());
                let id = format!("n{}", index + 1);
                let title = text.trim().to_string();
                if title.is_empty() {
                    continue;
                }
                nodes.push(PlanNode {
                    id,
                    title,
                    detail: String::new(),
                    deps: previous.into_iter().collect(),
                    status: PlanStatus::Pending,
                    note: String::new(),
                    agent: "core".to_string(),
                });
                continue;
            }
            let title = item
                .get("title")
                .or_else(|| item.get("desc"))
                .and_then(|t| t.as_str())
                .map(|t| t.trim().to_string())
                .unwrap_or_default();
            if title.is_empty() {
                continue;
            }
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| format!("n{}", index + 1));
            let deps = item
                .get("deps")
                .and_then(|deps| deps.as_array())
                .map(|deps| {
                    deps.iter()
                        .filter_map(|dep| dep.as_str())
                        .map(|dep| dep.trim().to_string())
                        .filter(|dep| !dep.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let detail = item
                .get("detail")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let agent = item
                .get("agent")
                .and_then(|v| v.as_str())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "core".to_string());
            nodes.push(PlanNode {
                id,
                title,
                detail,
                deps,
                status: PlanStatus::Pending,
                note: String::new(),
                agent,
            });
        }
        if nodes.is_empty() {
            return Err("nodes 不能为空（每项至少要有 title）".to_string());
        }
        // 唯一 id
        let mut seen = HashSet::new();
        for node in &nodes {
            if !seen.insert(node.id.clone()) {
                return Err(format!("节点 id 重复：{}", node.id));
            }
        }
        // 依赖必须存在
        for node in &nodes {
            for dep in &node.deps {
                if !seen.contains(dep) {
                    return Err(format!("节点 {} 依赖了不存在的节点 {}", node.id, dep));
                }
                if dep == &node.id {
                    return Err(format!("节点 {} 不能依赖自己", node.id));
                }
            }
        }
        // 无环
        if let Err(cycle) = topo_order(&nodes) {
            return Err(format!("计划存在环：{}", cycle.join(" → ")));
        }
        Ok(nodes)
    }

    fn log_checkpoint(ctx: &ToolContext, step_no: u32, what: &str, status: &str) {
        if let Ok(dir) = ctx.db.data_dir.lock() {
            let root = dir.join("conversations").join(&ctx.session_id);
            let _ = crate::infra::store::append_event(
                &root,
                serde_json::json!({
                    "ev": "checkpoint",
                    "agent": ctx.agent_label,
                    "step": step_no,
                    "what": what,
                    "status": status,
                }),
            );
        }
    }

    match action {
        "create" => {
            if plan.is_some() {
                return ToolOutput::text(
                    "计划已存在。调整节点用 action=revise；更新节点状态用 action=update。",
                );
            }
            let nodes = match parse_nodes(&value) {
                Ok(nodes) => nodes,
                Err(err) => return ToolOutput::text(err),
            };
            *plan = Some(PlanState {
                version: 1,
                nodes,
                replans: 0,
            });
            log_checkpoint(ctx, step_no, "created", "计划创建");
            let mut text = current_render(plan);
            if let Some(plan) = plan.as_ref() {
                if let Some(hint) = chain_hint(&plan.nodes) {
                    text.push_str("\n\n");
                    text.push_str(&hint);
                }
            }
            ToolOutput::text(text)
        }
        "update" => {
            let Some(state) = plan.as_mut() else {
                return ToolOutput::text("尚未创建计划（先用 action=create）");
            };
            // 支持 node=id，也支持旧的 step=序号（1 起）。
            let target = value
                .get("node")
                .and_then(|v| v.as_str())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .or_else(|| {
                    value
                        .get("step")
                        .and_then(|v| v.as_u64())
                        .and_then(|no| state.nodes.get((no as usize).saturating_sub(1)))
                        .map(|node| node.id.clone())
                });
            let Some(target) = target else {
                return ToolOutput::text("请用 node=<节点 id> 指定要更新的节点");
            };
            let Some(index) = state.nodes.iter().position(|node| node.id == target) else {
                let ids: Vec<&str> = state.nodes.iter().map(|node| node.id.as_str()).collect();
                return ToolOutput::text(format!("节点不存在：{target}（可用：{}）", ids.join(", ")));
            };
            let status = value
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("done");
            let Some(parsed) = PlanStatus::parse(status) else {
                return ToolOutput::text(format!(
                    "未知状态 {status}（pending|in_progress|done|failed|skipped）"
                ));
            };
            let note = value
                .get("note")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            state.nodes[index].status = parsed;
            state.nodes[index].note = note;
            log_checkpoint(ctx, step_no, &format!("node {target}"), status);
            ToolOutput::text(current_render(plan))
        }
        "revise" => {
            let Some(state) = plan.as_mut() else {
                return ToolOutput::text("尚未创建计划");
            };
            if state.replans >= PLAN_REVISE_LIMIT {
                return ToolOutput::text(
                    "计划修订次数已达上限（3 次）。请基于当前计划继续执行，或直接总结已完成的产出。",
                );
            }
            let nodes = match parse_nodes(&value) {
                Ok(nodes) => nodes,
                Err(err) => return ToolOutput::text(err),
            };
            state.replans += 1;
            state.version += 1;
            state.nodes = nodes;
            let reason = value
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            log_checkpoint(ctx, step_no, &format!("revised v{}", state.version), &reason);
            let mut text = current_render(plan);
            if let Some(plan) = plan.as_ref() {
                if let Some(hint) = chain_hint(&plan.nodes) {
                    text.push_str("\n\n");
                    text.push_str(&hint);
                }
            }
            ToolOutput::text(text)
        }
        other => ToolOutput::text(format!(
            "未知 action：{other}（create 创建 DAG / update 更新节点 / revise 修订）"
        )),
    }
}

fn current_render(plan: &Option<PlanState>) -> String {
    plan.as_ref().map(PlanState::render).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, deps: &[&str]) -> PlanNode {
        PlanNode {
            id: id.to_string(),
            title: id.to_string(),
            detail: String::new(),
            deps: deps.iter().map(|dep| dep.to_string()).collect(),
            status: PlanStatus::Pending,
            note: String::new(),
            agent: "core".to_string(),
        }
    }

    #[test]
    fn topo_order_accepts_diamond_and_rejects_cycles() {
        let nodes = vec![node("a", &[]), node("b", &["a"]), node("c", &["a"]), node("d", &["b", "c"])];
        let order = topo_order(&nodes).expect("dag");
        assert_eq!(order.len(), 4);
        assert!(order.iter().position(|id| id == "a") < order.iter().position(|id| id == "d"));

        let cyclic = vec![node("a", &["c"]), node("b", &["a"]), node("c", &["b"])];
        assert!(topo_order(&cyclic).is_err());
    }

    #[test]
    fn ready_nodes_follow_dependencies() {
        let mut state = PlanState {
            version: 1,
            nodes: vec![node("a", &[]), node("b", &["a"]), node("c", &["a", "b"])],
            replans: 0,
        };
        assert_eq!(state.ready_ids(), vec!["a".to_string()]);
        state.nodes[0].status = PlanStatus::Done;
        assert_eq!(state.ready_ids(), vec!["b".to_string()]);
        state.nodes[1].status = PlanStatus::Done;
        assert_eq!(state.ready_ids(), vec!["c".to_string()]);
        let snapshot = state.snapshot();
        assert_eq!(snapshot.done, 2);
        assert_eq!(snapshot.total, 3);
        assert!(!snapshot.has_cycle);
    }
}
