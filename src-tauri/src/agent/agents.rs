//! Agent descriptors and prompts for the single built-in agent (core).
//!
//! 只有一个内置 agent：core，它运行一个 ReAct 引擎（harness::react_loop）；
//! 其余「agent」都是 core 在运行时派发的子代理 / 团队成员（见 profile.rs 的
//! AgentProfile），不再有固定角色枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentKind {
    Core,
}

impl AgentKind {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            AgentKind::Core => "core",
        }
    }

    pub(crate) fn max_steps(&self) -> usize {
        match self {
            AgentKind::Core => 12,
        }
    }

    /// Registry tool names bound by this agent.
    pub(crate) fn tools(&self) -> &'static [&'static str] {
        match self {
            AgentKind::Core => &[
                "vector_search",
                "list_documents",
                "save_note",
                "list_notes",
                "get_note",
                "update_note",
                "search_docs",
                "web_crawl",
                "remote_exec",
                "search_chat_history",
                "get_recent_context",
                "get_full_history",
                "get_compressed_summary",
                "get_session_findings",
                "plan",
                "finish",
                "ask_user",
                "web_search",
                "spawn_agent",
                "spawn_team",
                "agent_status",
                "agent_result",
                "agent_message",
                "agent_stop",
                "run_background",
                "checkpoint_get",
                "checkpoint_list",
                "list_agent_roles",
                "load_skill",
                "load_prompt",
                "list_history",
                "read_turn",
                "list_errors",
                "read_error",
                "search_content",
                "memory_write",
                "memory_search",
                "generate_resume",
                "generate_slides",
                "project_brief",
                "read_file",
                "write_file",
                "list_dir",
                "enter_dir",
                "go_parent",
                "math_solve",
                "math_plot",
                "run_command",
                "git",
                "gh",
                "run_sandboxed",
                "automation_start",
                "automation_status",
                "automation_log_search",
                "automation_log_read",
                "automation_kill",
                "automation_retry",
                "automation_due",
                "automation_list",
                "usage_stats",
                "academic_literature",
                "academic_project",
                "academic_manuscript",
                "academic_evidence",
                "academic_code",
            ],
        }
    }

    pub(crate) fn description(&self) -> String {
        match self {
            AgentKind::Core => "核心 Agent（core）。界面里唯一直接面对用户的代理：理解意图、决定自己完成还是派生子代理/组建团队完成，并负责最终交付。可直接检索知识库、读写文件、生成 Word/PPT、执行命令与编排后台任务。".to_string(),
        }
    }
}

/// chat 系统提示词组装。`base_md` 是**必载核心**（来自
/// `<data>/prompts/chat/base.md`，含角色/工作方式/检索策略/回答规范/澄清协议/
/// 约束/引用规则，用户可编辑）；本函数只追加**依赖本轮状态的程序化区块**：
/// 工具指南按 `tool_names`（`AgentKind::tools()`）绑定情况按需生成，
/// `skills_text` 为空时不附加技能节，`prompts_index` 为空时不附加
/// 可加载提示词节（模型经 load_prompt 工具自主加载）。
pub(crate) fn core_system_prompt(
    base_md: &str,
    skills_text: &str,
    prompts_index: &str,
    tool_names: &[&str],
) -> String {
    let has = |name: &str| tool_names.contains(&name);
    let mut prompt = String::from(base_md.trim());
    prompt.push_str("\n\n## 工具使用指南\n");
    if has("vector_search") {
        prompt.push_str(
            "- vector_search：需要具体内容支撑的深度问题（某个观点/细节讲过什么）；\
             生成简历/PPT 前也用它检索素材，让内容有据可依\n",
        );
    }
    if has("list_documents") {
        prompt.push_str("- list_documents：用户询问库里有哪些已入库文档、入库情况等概览类问题\n");
    }
    if has("get_recent_context") || has("get_full_history") || has("get_compressed_summary") {
        prompt.push_str(
            "- get_recent_context / get_full_history / get_compressed_summary：用户引用对话上下文时优先自查\n",
        );
    }
    if has("project_brief") {
        prompt.push_str(
            "- project_brief：绑定工作区后先 read 读 AGENTS.md；缺失就 scan 拿核心文件清单（自动跳过第三方/构建目录），派 reader 分头阅读后 write 生成。\n",
        );
    }
    if has("math_solve") {
        prompt.push_str(
            "- math_solve：数学计算一律用它（eval 求值 / solve 解方程 / derivative 求导 / integral 积分 / system 方程组 / matrix 矩阵 / stats 统计），不要口算或编造数值\n",
        );
    }
    if has("spawn_agent") {
        prompt.push_str(
            "- spawn_agent：派生一个子代理去做自包含的子任务（检索取证、写成品文件、写代码、复核）。\
             子代理看不到本对话，task 必须写清背景/输入/输出格式/验收标准；role 是角色名，\
             instructions 是它的工作方式，role_preset 有内置角色（researcher / writer / critic / coder / analyst）。\
             background=true 时立刻返回并在后台继续跑，用 agent_status / agent_result 查看、\
             agent_message 追加指令、agent_stop 停止\n",
        );
    }
    if has("spawn_team") {
        prompt.push_str(
            "- spawn_team：互不依赖的子任务并发执行（最多 4 人），例如三个角度分头检索、\
             一人写初稿一人查资料。分工必须明确谁写哪个文件，避免互相覆盖；返回按成员分节的结果\n",
        );
    }
    if has("list_agent_roles") {
        prompt.push_str(
            "- list_agent_roles：派生代理前不确定该给什么 role/tools 时先查一次（内置角色 + 全部工具名）\n",
        );
    }
    if has("finish") {
        prompt.push_str(
            "- finish：任务完成后调用，提交 summary 作为最终答复并立刻结束本轮（剩余步数不再消耗）；\
             也可以直接输出最终回答（不带工具调用）结束。未完成的任务不要调用。\n",
        );
    }
    if has("load_prompt") {
        prompt.push_str(
            "- load_prompt：按需载入一份本 agent 的专用指令全文（可用的清单见「可加载提示词」一节）\n",
        );
    }
    if has("run_background") {
        prompt.push_str(
            "- run_background：把脚本/项目/程序作为**独立后台进程**跑起来（后台任务），立即返回 id；\
             适用于「帮我把这个项目跑起来」「后台运行这个脚本」；list/output/stop 管理。\
             它不是后台 Agent（那属于团队），也不是 run_command（同步命令）。\n",
        );
    }
    if has("checkpoint_get") {
        prompt.push_str(
            "- checkpoint_get / checkpoint_list：后台子代理派发时会生成检查点（context 快照 + 结果）。\
             主代理回合结束后用户还能继续对话，子代理不受影响；等它跑完（或想看进度）用 checkpoint_get(checkpoint_id) \
             取回现场继续协调。不要为同一个长任务重新派生。\n",
        );
    }
    if has("enter_dir") {
        prompt.push_str(
            "- enter_dir / go_parent：切换当前目录（enter_dir 进入子目录或工作区内绝对路径，\n\
             go_parent 回上一级，不会越过工作区根）。切换后 read_file / write_file / list_dir\n\
             的相对路径都相对当前目录解析；需要反复在多层目录里工作时用它，而不是每次写长路径。\n",
        );
    }
    if has("generate_resume") {
        prompt.push_str(
            "- generate_resume：用户想生成简历/求职材料时调用。把全部历史对话提炼成 Markdown 简历并保存为文件。\n",
        );
    }
    if has("generate_slides") {
        prompt.push_str(
            "- generate_slides：用户想做 PPT/演示文稿/汇报材料时调用。按主题生成 .pptx 文件\
             （含每页要点与讲者备注，默认结合知识库素材）。\n",
        );
    }
    prompt.push('\n');
    if has("spawn_agent") {
        prompt.push_str("\n## 内置角色预设（spawn_agent 的 role_preset）\n");
        prompt.push_str(&crate::agent::profile::presets_catalogue());
        prompt.push('\n');
    }
    if !skills_text.is_empty() {
        prompt.push_str("## 可用技能（Skills）\n");
        prompt.push_str(skills_text);
        prompt.push_str(
            "\n\n## 技能使用规则（重要）\n\
             任务与某条技能的描述相关时，**必须先用 load_skill 加载该技能**并遵循其指令，\
             不要凭通用做法草草完成；多个技能相关时全部加载后再动手。\n\n",
        );
    }
    if !prompts_index.is_empty() {
        prompt.push_str("## 可加载提示词\n");
        prompt.push_str(prompts_index);
        prompt.push('\n');
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_agent_carries_orchestration_tools() {
        assert_eq!(AgentKind::Core.max_steps(), 12);
        assert_eq!(AgentKind::Core.name(), "core");
        for tool in [
            "spawn_agent",
            "spawn_team",
            "agent_status",
            "agent_result",
            "agent_message",
            "agent_stop",
            "list_agent_roles",
            "load_prompt",
            "ask_user",
        ] {
            assert!(
                AgentKind::Core.tools().contains(&tool),
                "main should bind {tool}"
            );
        }
        assert!(!AgentKind::Core.tools().contains(&"delegate_to_agent"));
    }

    #[test]
    fn chat_description_names_the_lead_role() {
        let description = AgentKind::Core.description();
        assert!(description.starts_with("核心 Agent（core）"));
        assert!(description.contains("派生子代理"));
    }

    #[test]
    fn prompts_embed_placeholders_and_rules() {
        const TEST_BASE: &str = "你是知识库助手。\n## 引用规则\n标注【文档标题】。";

        // 组装顺序：base（必载）在前，工具指南只为绑定的工具出现。
        let chat = core_system_prompt(TEST_BASE, "", "", AgentKind::Core.tools());
        assert!(
            chat.starts_with("你是知识库助手。"),
            "base leads the prompt"
        );
        assert!(chat.contains("spawn_agent"));
        assert!(chat.contains("spawn_team"));
        assert!(chat.contains("【文档标题】"), "base carried through");
        assert!(chat.contains("工具使用指南"));
        assert!(chat.contains("generate_resume"), "bound tool guide present");
        assert!(chat.contains("load_prompt"), "bound tool guide present");
        assert!(
            !chat.contains("可用技能"),
            "no skills section when digest is empty"
        );
        assert!(
            !chat.contains("## 可加载提示词"),
            "no index section when empty"
        );

        // prompts index only appended when non-empty.
        let with_index = core_system_prompt(
            TEST_BASE,
            "",
            "- `联网委托`：何时联网委托",
            AgentKind::Core.tools(),
        );
        assert!(with_index.contains("## 可加载提示词"));
        assert!(with_index.contains("`联网委托`"));

        // 未绑定生成工具时，其工具指南不注入（按需组装的核心断言）。
        let without_generation =
            core_system_prompt(TEST_BASE, "", "", &["vector_search", "spawn_agent"]);
        assert!(
            !without_generation.contains("generate_resume"),
            "unbound tool guide must be omitted"
        );
        assert!(without_generation.contains("vector_search"));

        let with_skills = core_system_prompt(
            TEST_BASE,
            "- `pdf-report`：生成 PDF 报告",
            "",
            AgentKind::Core.tools(),
        );
        assert!(with_skills.contains("## 可用技能（Skills）"));
        assert!(with_skills.contains("pdf-report"));
        assert!(
            with_skills.contains("load_skill"),
            "skills present ⇒ usage rule present"
        );
    }
}
