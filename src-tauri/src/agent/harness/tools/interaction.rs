//! Runtime-intercepted interaction tools: plan (task checkpoints) and ask_user (structured prompts).

use serde_json::json;

use super::common::spec;
use super::super::registry::{LocalTool, ToolContext, ToolOutput, ToolSpec};

// ---------------------------------------------------------------------------
// plan — task planning tool (复杂任务的计划/检查点机制)。调用在 react_loop
// 中被本地拦截（运行时状态机）；此处的 execute 仅作兜底，正常不会触达。
// ---------------------------------------------------------------------------

pub(crate) struct PlanTool;

impl LocalTool for PlanTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_PLAN
    }

    fn execute(&self, _ctx: &ToolContext, _arguments: &str) -> Result<ToolOutput, String> {
        Err("plan 由运行时处理".to_string())
    }
}

static SPEC_PLAN: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "plan",
        "创建与执行有向无环图（DAG）计划：节点是工作项，deps 是必须先完成的依赖。\
         action=create 建图（节点带 id/title/deps/agent），action=update 按 id 更新节点状态，\
         action=revise 失败后重画剩余图（需 reason，最多 3 次）。\
         创建后按「就绪节点」依次执行：自己做，或 spawn_agent 派给子代理（节点 agent 写 worker）。\
         子代理也可以用自己的 plan 画自己的 DAG。计划实时展示给用户。",
        json!({
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": { "type": "string", "description": "create | update | revise" },
                "nodes": {
                    "type": "array",
                    "description": "DAG 节点（create/revise 必填）；节点 id 唯一，deps 引用其它节点 id",
                    "items": {
                        "type": "object",
                        "required": ["title"],
                        "properties": {
                            "id": { "type": "string", "description": "短 id（如 n1/research），缺省自动 n1..nN" },
                            "title": { "type": "string", "description": "一句话说清这一步做什么" },
                            "detail": { "type": "string", "description": "可选：产出物或验收标准" },
                            "deps": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "依赖的节点 id（必须先完成）"
                            },
                            "agent": {
                                "type": "string",
                                "description": "执行者：main（自己做）或 worker（spawn_agent 派发），默认 main"
                            }
                        }
                    }
                },
                "node": { "type": "string", "description": "要更新的节点 id（update 时必填）" },
                "step": { "type": "integer", "description": "兼容旧用法：节点序号（1 起）" },
                "status": {
                    "type": "string",
                    "description": "节点状态：pending | in_progress | done | failed | skipped"
                },
                "note": { "type": "string", "description": "备注（失败原因、产出路径、子代理名）" },
                "reason": { "type": "string", "description": "修订原因（revise 时必填）" }
            }
        }),
    )
});

// ---------------------------------------------------------------------------
// ask_user — 结构化用户交互（澄清 / 确认 / 表单）。与 plan 一样，调用在
// react_loop 中被本地拦截：构造 InteractionView 推给前端卡片、本轮立即结束
// 等用户回答；此处的 execute 仅作兜底，正常不会触达。
// ---------------------------------------------------------------------------

pub(crate) struct AskUserTool;

impl LocalTool for AskUserTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_ASK_USER
    }

    fn execute(&self, _ctx: &ToolContext, _arguments: &str) -> Result<ToolOutput, String> {
        Err("ask_user 由运行时处理".to_string())
    }
}

static SPEC_ASK_USER: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "ask_user",
        "向用户发起结构化交互（澄清 / 确认 / 表单），前端渲染为可点击卡片（支持多选勾选）。                   需要用户补充关键信息（clarify）、写操作前需要确认（confirm）、或一次收集多个字段（form）时调用；                   调用后**本轮立即结束**，等用户回答后再继续。一次只发起一个交互，不要替用户作答，         也不要在回复正文里重复卡片里的问题。",
        json!({
            "type": "object",
            "required": ["kind", "question"],
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": ["clarify", "confirm", "form"],
                    "description": "clarify=澄清提问（带选项）；confirm=写操作前确认（确认卡片）；form=多字段表单（一次收集）"
                },
                "question": {
                    "type": "string",
                    "description": "问题/确认文案，一句话说清要用户决定什么"
                },
                "options": {
                    "type": "array",
                    "description": "clarify/confirm 的候选选项（用户点击后其 value 作为下一条消息发送）",
                    "items": {
                        "type": "object",
                        "required": ["label", "value"],
                        "properties": {
                            "label": { "type": "string", "description": "按钮/选项文案" },
                            "value": { "type": "string", "description": "规范化答案（点击后作为下一条用户消息）" }
                        }
                    }
                },
                "fields": {
                    "type": "array",
                    "description": "kind=form 时的字段列表",
                    "items": {
                        "type": "object",
                        "required": ["name", "label"],
                        "properties": {
                            "name": { "type": "string", "description": "字段标识" },
                            "label": { "type": "string", "description": "字段展示名" },
                            "type": { "type": "string", "enum": ["text", "email", "datetime", "select"] },
                            "required": { "type": "boolean", "description": "是否必填（默认 false）" },
                            "options": {
                                "type": "array",
                                "description": "type=select 时的候选选项",
                                "items": {
                                    "type": "object",
                                    "required": ["label", "value"],
                                    "properties": {
                                        "label": { "type": "string" },
                                        "value": { "type": "string" }
                                    }
                                }
                            }
                        }
                    }
                },
                "multi": {
                    "type": "boolean",
                    "description": "options 是否多选：true 时前端显示勾选框，用户可一次选多个再提交"
                },
                "context": {
                    "type": "string",
                    "description": "补充背景：为什么问、确认后会发生什么"
                }
            }
        }),
    )
});

// ---------------------------------------------------------------------------
// finish — 显式结束信号（与「直接输出最终回答」等价）。复杂任务里模型可能
// 一直调工具不收敛；给它一个明确的「我完成了」出口，由 react_loop 拦截并
// 以 summary 作为本轮最终回答，剩余预算不再消耗。
// ---------------------------------------------------------------------------

pub(crate) struct FinishTool;

impl LocalTool for FinishTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_FINISH
    }

    fn execute(&self, _ctx: &ToolContext, _arguments: &str) -> Result<ToolOutput, String> {
        Err("finish 由运行时处理".to_string())
    }
}

static SPEC_FINISH: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "finish",
        "任务完成时调用：提交最终答复并立即结束本轮，剩余步数不再消耗。\
         适用于「已经做完但还想再调工具」的场景；直接输出最终回答（不调用工具）同样会结束本轮。\
         summary 写面向用户的结论：做了什么、产物在哪、下一步建议。",
        json!({
            "type": "object",
            "required": ["summary"],
            "properties": {
                "summary": {
                    "type": "string",
                    "description": "最终答复（给用户看的完成说明）"
                }
            }
        }),
    )
});
