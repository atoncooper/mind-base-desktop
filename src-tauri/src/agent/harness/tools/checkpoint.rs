//! 代理检查点工具：取回「派发后台子代理时的上下文快照 + 子代理结果」，
//! 让主代理在回合结束、用户继续对话之后，仍能重新加载检查点继续协调。

use serde_json::{json, Value};

use super::common::spec;
use super::super::registry::{LocalTool, ToolContext, ToolOutput, ToolSpec};

pub(crate) struct CheckpointGetTool;

impl LocalTool for CheckpointGetTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_CHECKPOINT_GET
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let value: Value =
            serde_json::from_str(arguments).map_err(|err| format!("工具参数解析失败：{err}"))?;
        let checkpoint_id = value
            .get("checkpoint_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .ok_or("checkpoint_id 不能为空")?;
        let conn = ctx.db.conn.lock().map_err(|err| format!("数据库锁失败：{err}"))?;
        let checkpoint = crate::repositories::checkpoint::get_conn(&conn, checkpoint_id)?
            .ok_or_else(|| format!("检查点不存在：{checkpoint_id}"))?;
        drop(conn);
        if checkpoint.session_id != ctx.session_id {
            return Err("该检查点不属于当前会话，不能跨会话恢复".to_string());
        }
        let status_text = match checkpoint.status.as_str() {
            "running" => "仍在运行（子代理长任务未结束）",
            "done" => "已完成",
            "failed" => "已失败",
            "cancelled" => "已取消",
            other => other,
        };
        let mut text = format!(
            "【检查点 {id} · {role} · {status}】\n任务：{task}\n\n派发时的上下文快照：\n{context}",
            id = checkpoint.checkpoint_id,
            role = checkpoint.role,
            status = status_text,
            task = checkpoint.task,
            context = if checkpoint.context.trim().is_empty() {
                "（无）".to_string()
            } else {
                checkpoint.context.clone()
            },
        );
        if checkpoint.result.trim().is_empty() {
            text.push_str("\n\n子代理结果：尚未产出（仍在后台运行，可继续等待或先做别的事）");
        } else {
            text.push_str(&format!("\n\n子代理结果：\n{}", checkpoint.result));
        }
        text.push_str("\n\n用法：这是派发时刻的上下文 + 子代理最终结果；需要继续协调时把它当成新的起点：说明已完成什么、下一步是什么，必要时再派生或追问。");
        Ok(ToolOutput::text(text))
    }
}

static SPEC_CHECKPOINT_GET: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "checkpoint_get",
        "取回后台子代理的检查点：派发时记录的上下文快照 + 子代理当前/最终结果 + 状态；主代理回合结束或用户继续对话后用它重新加载现场继续协调。checkpoint_id 在 spawn_agent(background=true) 的返回里；子代理仍在跑时也可查看进度。",
        json!({
            "type": "object",
            "required": ["checkpoint_id"],
            "properties": {
                "checkpoint_id": { "type": "string", "description": "派发后台子代理时返回的检查点 id" }
            }
        }),
    )
});

pub(crate) struct CheckpointListTool;

impl LocalTool for CheckpointListTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_CHECKPOINT_LIST
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let limit = serde_json::from_str::<Value>(arguments)
            .ok()
            .and_then(|value| value.get("limit").and_then(|v| v.as_i64()))
            .unwrap_or(20)
            .clamp(1, 100);
        let conn = ctx.db.conn.lock().map_err(|err| format!("数据库锁失败：{err}"))?;
        let rows = crate::repositories::checkpoint::list_conn(&conn, &ctx.session_id, limit)?;
        if rows.is_empty() {
            return Ok(ToolOutput::text("本会话还没有代理检查点。"));
        }
        let lines: Vec<String> = rows
            .iter()
            .map(|row| {
                format!(
                    "- [{} · {} · {}] {}：{}",
                    row.checkpoint_id,
                    row.role,
                    row.status,
                    row.task.chars().take(60).collect::<String>(),
                    if row.result.trim().is_empty() {
                        "（无结果）".to_string()
                    } else {
                        row.result.chars().take(80).collect::<String>()
                    }
                )
            })
            .collect();
        Ok(ToolOutput::text(format!(
            "【本会话代理检查点（新→旧）】\n{}",
            lines.join("\n")
        )))
    }
}

static SPEC_CHECKPOINT_LIST: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "checkpoint_list",
        "列出本会话所有后台子代理检查点（id / 角色 / 状态 / 任务 / 结果摘要），用于找回之前派发的长任务。",
        json!({
            "type": "object",
            "properties": { "limit": { "type": "integer", "description": "条数，默认 20" } }
        }),
    )
});
