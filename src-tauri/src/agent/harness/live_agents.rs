//! 运行中 agent 的实时视图 + 轻量消息总线：
//! - 每个 agent 一条记录（主 Agent / 子代理 / 孙代理），带父子关系、当前状态、自己的 DAG；
//! - 记录生存期内的取消标记（撤销 = 临时工解雇，子代理在步边界退出）；
//! - 会话内邮箱：agent 之间互发消息，在步边界注入对方的对话。

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};

use super::PlanSnapshot;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveAgentView {
    pub id: String,
    pub label: String,
    pub role: String,
    pub status: String,
    pub action: String,
    pub status_text: String,
    pub step: u32,
    pub depth: u32,
    pub parent_id: String,
    pub task: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanSnapshot>,
    pub started_at: u64,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
struct LiveAgent {
    view: LiveAgentView,
    session_id: String,
    order: u64,
    inbox: VecDeque<String>,
}

thread_local! {
    static CURRENT_RUN: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// 当前线程正在运行的 agent run id（spawn 时用来记录父子关系）。
pub(crate) fn current_id() -> Option<String> {
    CURRENT_RUN.with(|slot| slot.borrow().clone())
}

/// 在某次运行期间设置当前 run id（离开时恢复）。
pub(crate) fn with_current<T>(id: &str, f: impl FnOnce() -> T) -> T {
    let previous = CURRENT_RUN.with(|slot| slot.replace(Some(id.to_string())));
    let out = f();
    CURRENT_RUN.with(|slot| {
        *slot.borrow_mut() = previous;
    });
    out
}

fn registry() -> &'static Mutex<HashMap<String, LiveAgent>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, LiveAgent>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn next_order() -> u64 {
    static COUNTER: OnceLock<Mutex<u64>> = OnceLock::new();
    let counter = COUNTER.get_or_init(|| Mutex::new(0));
    let mut guard = counter.lock().unwrap_or_else(|err| err.into_inner());
    *guard += 1;
    *guard
}

pub(crate) fn unique_id(label: &str) -> String {
    format!("{}-{}", label, next_order())
}

/// 把工具名翻译成给人看的状态。
pub(crate) fn describe_action(action: &str) -> String {
    let text = match action {
        "plan" => "正在制定 / 更新计划",
        "spawn_agent" => "正在派生子代理",
        "spawn_team" => "正在组建团队",
        "vector_search" => "正在检索知识库",
        "list_documents" => "正在盘点素材",
        "web_search" => "正在联网搜索",
        "web_crawl" => "正在抓取网页",
        "search_docs" => "正在查文档",
        "read_file" => "正在读取文件",
        "write_file" => "正在写入文件",
        "list_dir" => "正在查看目录",
        "run_command" => "正在执行命令",
        "git" => "正在处理版本控制",
        "math_solve" => "正在计算",
        "math_plot" => "正在绘图",
        "save_note" | "update_note" => "正在写笔记",
        "agent_message" => "正在与其他 agent 沟通",
        "agent_status" | "agent_result" => "正在查看团队进度",
        "" => "准备中…",
        other => return format!("正在执行 {other}"),
    };
    text.to_string()
}

pub(crate) fn start(
    session_id: &str,
    id: &str,
    label: &str,
    role: &str,
    depth: u32,
    parent_id: &str,
    task: &str,
) {
    let order = next_order();
    let task = task.trim();
    let task = if task.chars().count() > 80 {
        format!("{}…", task.chars().take(80).collect::<String>())
    } else {
        task.to_string()
    };
    let view = LiveAgentView {
        id: id.to_string(),
        label: label.to_string(),
        role: role.to_string(),
        status: "running".to_string(),
        action: String::new(),
        status_text: "准备中…".to_string(),
        step: 0,
        depth,
        parent_id: parent_id.to_string(),
        task,
        plan: None,
        started_at: now_secs(),
        cancelled: false,
    };
    let mut guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    guard.insert(
        format!("{session_id}/{id}"),
        LiveAgent {
            view,
            session_id: session_id.to_string(),
            order,
            inbox: VecDeque::new(),
        },
    );
}

pub(crate) fn set_step(session_id: &str, id: &str, step: u32, action: &str) {
    let mut guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    if let Some(agent) = guard.get_mut(&format!("{session_id}/{id}")) {
        agent.view.step = step;
        agent.view.action = action.to_string();
        agent.view.status_text = describe_action(action);
        if agent.view.status != "running" && !agent.view.cancelled {
            agent.view.status = "running".to_string();
        }
    }
}

pub(crate) fn set_plan(session_id: &str, id: &str, plan: &PlanSnapshot) {
    let mut guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    if let Some(agent) = guard.get_mut(&format!("{session_id}/{id}")) {
        agent.view.plan = Some(plan.clone());
        if agent.view.status == "running" {
            agent.view.status_text = format!("按计划执行（{}/{}）", plan.done, plan.total);
        }
    }
}

pub(crate) fn finish(session_id: &str, id: &str, ok: bool) {
    let mut guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    if let Some(agent) = guard.get_mut(&format!("{session_id}/{id}")) {
        if agent.view.cancelled {
            agent.view.status = "cancelled".to_string();
            agent.view.status_text = "已撤销".to_string();
        } else {
            agent.view.status = if ok { "done" } else { "failed" }.to_string();
            agent.view.status_text = if ok { "已完成" } else { "执行失败" }.to_string();
        }
    }
}

pub(crate) fn cancel(session_id: &str, id: &str) {
    // 显式撤销：这个 agent 申请的命令一并终止（正常运行结束不杀，避免误杀 dev server）。
    super::runtime_units::kill_owned(session_id, id);
    let mut guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    if let Some(agent) = guard.get_mut(&format!("{session_id}/{id}")) {
        agent.view.cancelled = true;
        if agent.view.status == "running" {
            agent.view.status_text = "正在撤销…".to_string();
        }
    }
}

pub(crate) fn is_cancelled(session_id: &str, id: &str) -> bool {
    let guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    guard
        .get(&format!("{session_id}/{id}"))
        .map(|agent| agent.view.cancelled)
        .unwrap_or(false)
}

pub(crate) fn list(session_id: &str) -> Vec<LiveAgentView> {
    let guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    let mut rows: Vec<(u64, LiveAgentView)> = guard
        .values()
        .filter(|agent| agent.session_id == session_id)
        .map(|agent| (agent.order, agent.view.clone()))
        .collect();
    rows.sort_by_key(|(order, _)| *order);
    rows.into_iter().map(|(_, view)| view).collect()
}

/// 只清理已结束的记录，保留仍在运行的 agent。
///
/// 主代理回合结束时子代理可能还在跑长任务；如果直接 clear，会让它从列表消失、
/// 结果也找不回来。新回合开始只清「已完成/失败/撤销」的旧记录。
pub(crate) fn clear_finished(session_id: &str) {
    let mut guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    guard.retain(|_, agent| agent.session_id != session_id || agent.view.status == "running");
}

pub(crate) fn send_message(session_id: &str, to: &str, from: &str, text: &str) -> bool {
    let mut guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    let key = format!("{session_id}/{to}");
    let Some(agent) = guard.get_mut(&key) else {
        return false;
    };
    agent.view.status_text = format!("收到来自 {from} 的消息");
    agent.inbox.push_back(format!("【来自 {from}】{text}"));
    true
}

pub(crate) fn drain_messages(session_id: &str, id: &str) -> Vec<String> {
    let mut guard = registry().lock().unwrap_or_else(|err| err.into_inner());
    let Some(agent) = guard.get_mut(&format!("{session_id}/{id}")) else {
        return Vec::new();
    };
    agent.inbox.drain(..).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试专用：整会话清空（生产代码只需要 clear_finished）。
    fn clear_all(session_id: &str) {
        let mut guard = registry().lock().unwrap_or_else(|err| err.into_inner());
        guard.retain(|_, agent| agent.session_id != session_id);
    }

    #[test]
    fn tracks_tree_status_and_inbox() {
        clear_all("s1");
        start("s1", "core", "主 Agent", "core", 0, "", "");
        start("s1", "backend-1", "backend", "worker", 1, "core", "实现登录接口");
        set_step("s1", "backend-1", 2, "write_file");
        assert_eq!(list("s1")[1].status_text, "正在写入文件");
        assert_eq!(list("s1")[1].parent_id, "core");
        assert!(send_message("s1", "backend-1", "core", "先做注册接口"));
        assert_eq!(drain_messages("s1", "backend-1").len(), 1);
        cancel("s1", "backend-1");
        assert!(is_cancelled("s1", "backend-1"));
        finish("s1", "backend-1", false);
        let rows = list("s1");
        assert_eq!(rows[1].status, "cancelled");
        clear_all("s1");
        assert!(list("s1").is_empty());
    }
}
