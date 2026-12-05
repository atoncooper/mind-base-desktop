//! Conversation context tools: recent/full history plus lazily generated compressed summaries.

use rusqlite::{Connection, OptionalExtension};
use serde_json::json;

use super::common::{lock_err, now_secs_helper, optional_int, spec};
use super::super::registry::{LocalTool, ToolContext, ToolOutput, ToolSpec};

/// Recent-context default/caps (backend: n_messages clamps).
const RECENT_DEFAULT: i64 = 20;
const RECENT_MAX: i64 = 500;
const FULL_HISTORY_DEFAULT: i64 = 50;
const MESSAGE_SNIPPET_CHARS: usize = 600;
/// Compressed summaries regenerate once more than this many messages exist.
const SUMMARY_TRIGGER_COUNT: i64 = 12;

// ---------------------------------------------------------------------------
// Context trio (memory agent's storage tools)
// ---------------------------------------------------------------------------

struct ContextMessage {
    role: String,
    content: String,
}

fn fetch_recent_messages(
    conn: &Connection,
    session_id: &str,
    limit: i64,
) -> Result<Vec<ContextMessage>, String> {
    let mut statement = conn
        .prepare(
            "SELECT role, content FROM (
                 SELECT role, content, created_at FROM chat_messages
                 WHERE chat_session_id = ?1 AND status = 'completed'
                 ORDER BY created_at DESC LIMIT ?2
             ) ORDER BY created_at ASC",
        )
        .map_err(|err| format!("failed to read history: {err}"))?;
    let rows = statement
        .query_map(rusqlite::params![session_id, limit], |row| {
            Ok(ContextMessage {
                role: row.get(0)?,
                content: row.get(1)?,
            })
        })
        .map_err(|err| format!("failed to query history: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to map history: {err}"))
}


/// 同话题段内的完成消息（摘要只覆盖当前话题，避免把旧话题揉进摘要）。
fn fetch_epoch_messages(
    conn: &Connection,
    session_id: &str,
    limit: i64,
    epoch: i64,
) -> Result<Vec<ContextMessage>, String> {
    let mut statement = conn
        .prepare(
            "SELECT role, content FROM (
                 SELECT role, content, created_at FROM chat_messages
                 WHERE chat_session_id = ?1 AND status = 'completed' AND epoch = ?3
                 ORDER BY created_at DESC LIMIT ?2
             ) ORDER BY created_at ASC",
        )
        .map_err(|err| format!("failed to read history: {err}"))?;
    let rows = statement
        .query_map(rusqlite::params![session_id, limit, epoch], |row| {
            Ok(ContextMessage {
                role: row.get(0)?,
                content: row.get(1)?,
            })
        })
        .map_err(|err| format!("failed to query history: {err}"))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("failed to map history: {err}"))
}

fn role_label(role: &str) -> &'static str {
    match role {
        "user" => "用户",
        "assistant" => "助手",
        _ => "系统",
    }
}

/// 历史对话统一标注「距当前的时间距离」：最新一轮 = age 0，再往前 = 1、2…
///
/// 编号按**轮次**而不是消息：同一轮的用户提问与助手回答共享一个 age，
/// 避免模型把「上一条消息」误当成「上一次对话」。
fn render_messages(messages: &[ContextMessage]) -> String {
    // 先算每条消息属于第几轮（用户提问开启新一轮，助手回答跟随前一条用户消息），
    // 再换算成「距最新一轮的距离」：最新一轮 = 0。
    let total_rounds = messages
        .iter()
        .filter(|message| message.role == "user")
        .count()
        .max(1);
    let mut ages = Vec::with_capacity(messages.len());
    let mut round = 0usize;
    for message in messages {
        let index = if message.role == "user" {
            let current = round;
            round += 1;
            current
        } else {
            round.saturating_sub(1)
        };
        ages.push(total_rounds.saturating_sub(1) - index.min(total_rounds.saturating_sub(1)));
    }
    messages
        .iter()
        .zip(ages)
        .map(|(message, age)| {
            let trimmed: String = message
                .content
                .chars()
                .take(MESSAGE_SNIPPET_CHARS)
                .collect();
            format!("[age={age} · {}] {}", role_label(&message.role), trimmed)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 历史块统一说明：编号越大越早，不是会话顺序。
const AGE_LEGEND: &str = "说明：age=0 表示距当前最近的一轮对话，age=1 是再往前一轮，数字越大越早。\
编号按「轮次」计（同一轮的用户提问与助手回答共用一个 age），不代表消息排列顺序；\
引用时请写「第 N 轮之前（age=N）」，不要把它当成本轮内容。";

pub(crate) struct GetRecentContextTool;

impl LocalTool for GetRecentContextTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_RECENT_CONTEXT
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let n = optional_int(arguments, "n_messages").unwrap_or(RECENT_DEFAULT);
        let n = n.clamp(1, RECENT_MAX);
        let conn = ctx.db.conn.lock().map_err(lock_err)?;
        let messages = fetch_recent_messages(&conn, &ctx.session_id, n)?;
        Ok(ToolOutput::text(format!(
            "【最近对话记录 — 本地历史，不是本轮内容】\n{AGE_LEGEND}\n{}",
            render_messages(&messages)
        )))
    }
}

static SPEC_RECENT_CONTEXT: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "get_recent_context",
        "获取当前会话最近的对话记录（内存态）。",
        json!({
            "type": "object",
            "properties": {
                "n_messages": { "type": "integer", "description": "条数，默认 20" }
            }
        }),
    )
});

pub(crate) struct GetFullHistoryTool;

impl LocalTool for GetFullHistoryTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_FULL_HISTORY
    }

    fn execute(&self, ctx: &ToolContext, arguments: &str) -> Result<ToolOutput, String> {
        let n = optional_int(arguments, "n_messages").unwrap_or(FULL_HISTORY_DEFAULT);
        let n = n.clamp(1, RECENT_MAX);
        let conn = ctx.db.conn.lock().map_err(lock_err)?;
        let messages = fetch_recent_messages(&conn, &ctx.session_id, n)?;
        Ok(ToolOutput::text(format!(
            "【完整历史记录 — 本地历史，不是本轮内容】\n{AGE_LEGEND}\n{}",
            render_messages(&messages)
        )))
    }
}

static SPEC_FULL_HISTORY: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "get_full_history",
        "获取当前会话的完整历史记录（上限 500 条）。",
        json!({
            "type": "object",
            "properties": {
                "n_messages": { "type": "integer", "description": "条数，默认 50" }
            }
        }),
    )
});

// ---------------------------------------------------------------------------
// get_compressed_summary (+ lazy generation)
// ---------------------------------------------------------------------------

/// Generate a compressed summary of the session's older messages via the
/// chat model. Best-effort: any failure returns Err and the tool reports it
/// back to the calling agent instead of aborting the turn.
fn generate_summary(
    ctx: &ToolContext,
    chat_client: &crate::llm::client::ChatClient,
) -> Result<String, String> {
    let (older_text, kept_count, compressed_count, epoch) = {
        let conn = ctx.db.conn.lock().map_err(lock_err)?;
        let epoch = crate::repositories::chat::sessions::context_epoch_conn(&conn, &ctx.session_id)?;
        // 摘要只覆盖当前话题段：跨话题的摘要会把旧话题揉进新话题（混淆来源）。
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM chat_messages WHERE chat_session_id = ?1 AND status = 'completed' AND epoch = ?2",
                rusqlite::params![&ctx.session_id, epoch],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| format!("failed to count messages: {err}"))?
            .unwrap_or_default();
        if total <= SUMMARY_TRIGGER_COUNT {
            return Err("当前话题消息不多，无需压缩摘要".to_string());
        }
        let messages = fetch_epoch_messages(&conn, &ctx.session_id, total.min(200), epoch)?;
        if messages.len() <= 6 {
            return Err("当前话题消息不多，无需压缩摘要".to_string());
        }
        let split_at = messages.len() - 6;
        let older = &messages[..split_at];
        let text = render_messages(older);
        (text, total - older.len() as i64, older.len() as i64, epoch)
    };

    let messages = [
        crate::llm::client::ChatMessage::new(
            "system",
            "你是对话摘要器。把提供的对话压缩为不超过300字的要点摘要，\
             保留关键事实、结论与未尽事项。只输出摘要本身。",
        ),
        crate::llm::client::ChatMessage::new("user", older_text),
    ];
    // 直连失败自动走代理（与对话流一致）。
    let summary = chat_client.complete_turn(std::time::Duration::from_secs(30), &messages)?;

    let conn = ctx.db.conn.lock().map_err(lock_err)?;
    conn.execute(
        "INSERT INTO session_summaries(session_id, summary, kept_count, compressed_count, updated_at, epoch)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(session_id) DO UPDATE SET
             summary = excluded.summary,
             kept_count = excluded.kept_count,
             compressed_count = excluded.compressed_count,
             updated_at = excluded.updated_at,
             epoch = excluded.epoch",
        rusqlite::params![
            &ctx.session_id,
            summary,
            kept_count,
            compressed_count,
            now_secs_helper(),
            epoch
        ],
    )
    .map_err(|err| format!("failed to store summary: {err}"))?;
    Ok(summary)
}


/// A cached summary is considered stale once this many new messages piled
/// up after it was generated (plan/1.0.10-AgentMemory Phase 3).
const SUMMARY_STALE_AFTER: i64 = 10;

pub(crate) struct GetCompressedSummaryTool;

impl LocalTool for GetCompressedSummaryTool {
    fn spec(&self) -> &ToolSpec {
        &SPEC_COMPRESSED_SUMMARY
    }

    fn execute(&self, ctx: &ToolContext, _arguments: &str) -> Result<ToolOutput, String> {
        // (summary, kept_count, total) — kept_count is the message count at
        // generation time; a pile-up of newer messages makes it stale.
        let cached: Option<(String, i64, i64)> = {
            let conn = ctx.db.conn.lock().map_err(lock_err)?;
            conn.query_row(
                "SELECT s.summary, s.kept_count,
                        (SELECT COUNT(*) FROM chat_messages
                         WHERE chat_session_id = s.session_id AND status = 'completed')
                 FROM session_summaries s WHERE s.session_id = ?1",
                rusqlite::params![&ctx.session_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|err| format!("failed to read summary: {err}"))?
        };

        match cached {
            // Fresh enough: serve the cache.
            Some((summary, kept_count, total)) if total - kept_count < SUMMARY_STALE_AFTER => Ok(
                ToolOutput::text(format!("【历史记忆 — 本地缓存】\n{summary}")),
            ),
            // Stale or absent: regenerate when a chat client is available.
            other => {
                let Some(chat_client) = ctx.chat_client.as_deref() else {
                    return match other {
                        Some((summary, kept_count, total)) => Ok(ToolOutput::text(format!(
                            "【历史记忆 — 压缩摘要（已过期：摘要覆盖到第 {kept_count} 条，其后有 {} 条新消息，当前无法重新生成）】\n{summary}",
                            total - kept_count
                        ))),
                        None => Ok(ToolOutput::text(
                            "【历史记忆 — 压缩摘要】暂无缓存摘要，且当前无法生成。".to_string(),
                        )),
                    };
                };
                let summary = generate_summary(ctx, chat_client)?;
                Ok(ToolOutput::text(format!(
                    "【历史记忆 — 压缩摘要（覆盖更早的轮次，不是本轮内容）】\n说明：摘要覆盖的是 recent 窗口之前的旧对话（age 较大的轮次），只作背景；引用时说明来自「历史摘要」。\n{summary}"
                )))
            }
        }
    }
}

static SPEC_COMPRESSED_SUMMARY: std::sync::LazyLock<ToolSpec> = std::sync::LazyLock::new(|| {
    spec(
        "get_compressed_summary",
        "获取更早对话的压缩摘要（首次调用时会自动生成并缓存）。",
        json!({ "type": "object", "properties": {} }),
    )
});

#[cfg(test)]
mod age_tests {
    use super::*;

    #[test]
    fn render_messages_numbers_rounds_newest_first() {
        let messages = vec![
            ContextMessage { role: "user".into(), content: "q1".into() },
            ContextMessage { role: "assistant".into(), content: "a1".into() },
            ContextMessage { role: "user".into(), content: "q2".into() },
            ContextMessage { role: "assistant".into(), content: "a2".into() },
        ];
        let text = render_messages(&messages);
        assert!(text.contains("[age=1 · 用户] q1"), "oldest round gets age=1: {text}");
        assert!(text.contains("[age=1 · 助手] a1"), "assistant shares the round age");
        assert!(text.contains("[age=0 · 用户] q2"), "latest round gets age=0");
        assert!(text.contains("[age=0 · 助手] a2"));
    }
}

/// 自动刷新「更早对话摘要」：消息数超过触发阈值、且摘要落后于窗口时，
/// 用对话模型把窗口之前的旧消息压缩成 ≤300 字摘要并落库。
///
/// 每轮成功结束后由后台调度器调用（不阻塞本轮）；失败只记录不影响对话。
pub(crate) fn refresh_summary_if_needed(
    db: &crate::infra::db::Db,
    session_id: &str,
) -> Result<(), String> {
    let (older_text, compressed_count, epoch) = {
        let conn = db.conn.lock().map_err(lock_err)?;
        let epoch = crate::repositories::chat::sessions::context_epoch_conn(&conn, session_id)?;
        let total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM chat_messages WHERE chat_session_id = ?1 AND status = 'completed' AND epoch = ?2",
                rusqlite::params![session_id, epoch],
                |row| row.get(0),
            )
            .map_err(|err| format!("failed to count messages: {err}"))?;
        if total <= SUMMARY_TRIGGER_COUNT {
            return Ok(());
        }
        if let Ok(Some((_, compressed, summary_epoch))) =
            crate::repositories::chat::summaries::latest_summary_epoch_conn(&conn, session_id)
        {
            if summary_epoch == epoch && compressed >= total - 6 {
                return Ok(());
            }
        }
        let messages = fetch_epoch_messages(&conn, session_id, total.min(200), epoch)?;
        let split_at = messages.len().saturating_sub(6);
        let older = &messages[..split_at];
        (render_messages(older), older.len() as i64, epoch)
    };
    if older_text.trim().is_empty() {
        return Ok(());
    }
    let client = {
        let conn = db.conn.lock().map_err(lock_err)?;
        crate::llm::client::chat_client_from_conn(&conn)?
            .ok_or_else(|| "未配置对话模型，跳过摘要".to_string())?
    };
    let summary = client.complete_turn(
        std::time::Duration::from_secs(30),
        &[
            crate::llm::client::ChatMessage::new(
                "system",
                "你是对话摘要器。把提供的对话压缩为不超过300字的要点摘要，\
                 保留关键事实、结论与未尽事项。只输出摘要本身。",
            ),
            crate::llm::client::ChatMessage::new("user", older_text),
        ],
    )?;
    if summary.trim().is_empty() {
        return Ok(());
    }
    let conn = db.conn.lock().map_err(lock_err)?;
    conn.execute(
        "INSERT INTO session_summaries(session_id, summary, kept_count, compressed_count, updated_at, message_count, epoch)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(session_id) DO UPDATE SET
             summary = excluded.summary,
             kept_count = excluded.kept_count,
             compressed_count = excluded.compressed_count,
             updated_at = excluded.updated_at,
             message_count = excluded.message_count,
             epoch = excluded.epoch",
        rusqlite::params![session_id, summary, 6_i64, compressed_count, now_secs_helper(), compressed_count + 6, epoch],
    )
    .map_err(|err| format!("failed to persist summary: {err}"))?;
    Ok(())
}
