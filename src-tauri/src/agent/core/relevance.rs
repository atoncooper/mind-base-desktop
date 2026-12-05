//! 会话相关性判定：开新回合前用一个**独立的模型调用**判断本轮问题
//! 和之前几轮是否相关，避免把无关历史直接灌进主对话造成「记忆混淆」。
//!
//! 判定器不共享主对话上下文（独立 system + 候选轮次摘要），只输出 JSON：
//! topic_changed / related[{age,score,summary}]。

use std::time::Duration;

use serde_json::Value;

use crate::llm::client::{ChatClient, ChatMessage};

/// 判定器超时：只是小分类任务，慢就放弃（返回 None，主流程退回默认行为）。
const JUDGE_TIMEOUT: Duration = Duration::from_secs(12);
/// 每个历史轮次送进判定器的最大字符数。
const TURN_PREVIEW_CHARS: usize = 240;

#[derive(Debug, Clone)]
pub(crate) struct RelatedTurn {
    pub age: usize,
    pub score: u32,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub(crate) struct RelevanceReport {
    pub topic_changed: bool,
    pub related: Vec<RelatedTurn>,
}

/// 把消息序列按轮次分组（用户消息开启一轮，最多取 back 轮）。
fn turns_from_messages(messages: &[ChatMessage], back: usize) -> Vec<(usize, String)> {
    let mut turns: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for message in messages {
        if message.role == "user" {
            if let Some(text) = current.take() {
                turns.push(text);
            }
            current = Some(truncate(&message.content, TURN_PREVIEW_CHARS));
        } else if message.role == "assistant" {
            if let Some(text) = current.as_mut() {
                text.push(char::from(10));
                text.push_str(&truncate(&message.content, TURN_PREVIEW_CHARS));
            }
        }
    }
    if let Some(text) = current {
        turns.push(text);
    }
    let total = turns.len();
    let skip = total.saturating_sub(back);
    turns
        .into_iter()
        .skip(skip)
        .enumerate()
        .map(|(index, text)| (total - skip - 1 - index, text))
        .collect()
}

fn truncate(text: &str, limit: usize) -> String {
    let length = text.chars().count();
    if length <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}…")
}

/// 从模型回复里抠出 JSON（容忍 ```json 包裹或前后解释文字）。
fn parse_report(raw: &str) -> Option<RelevanceReport> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end <= start {
        return None;
    }
    let value: Value = serde_json::from_str(&raw[start..=end]).ok()?;
    let topic_changed = value
        .get("topic_changed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut related: Vec<RelatedTurn> = value
        .get("related")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let age = item.get("age").and_then(|v| v.as_u64())? as usize;
                    let score = item
                        .get("score")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(50)
                        .min(100) as u32;
                    let summary = item
                        .get("summary")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    Some(RelatedTurn { age, score, summary })
                })
                .collect()
        })
        .unwrap_or_default();
    related.sort_by_key(|turn| std::cmp::Reverse(turn.score));
    related.truncate(4);
    Some(RelevanceReport {
        topic_changed,
        related,
    })
}

/// 独立判定：本轮问题与最近若干轮是否相关。失败返回 None（不阻塞主流程）。
pub(crate) fn classify(
    client: &ChatClient,
    question: &str,
    history: &[ChatMessage],
) -> Option<RelevanceReport> {
    let turns = turns_from_messages(history, 4);
    if turns.is_empty() || question.trim().is_empty() {
        return None;
    }
    let candidates = turns
        .iter()
        .map(|(age, text)| format!("[age={age}] {text}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let system = "你是会话相关性判定器。判定「当前问题」是否属于**同一个任务/同一份产物**（不能只看用词相似）。\
年龄编号 age 越小越近（0 = 最近一轮）。只输出 JSON，不要解释：\
{\"topic_changed\": true/false, \"related\": [{\"age\": 0, \"score\": 0-100, \"summary\": \"一句话\"}]}。\
规则：判断标准是「交付物/任务目标是否相同」——同一份笔记、同一个项目、同一个文件的迭代才算延续；只有需要参考的轮次才列入 related（score ≥ 50，最多 4 条，按相关度降序）；\
只是主题相近（都在聊数学/都在聊代码）但交付物不同，也要判 topic_changed=true；新话题时 related 可为空。";
    let user = format!("当前问题：{question}\n\n历史轮次：\n{candidates}");
    let raw = client
        .complete_turn(
            JUDGE_TIMEOUT,
            &[
                ChatMessage::new("system", system),
                ChatMessage::new("user", user),
            ],
        )
        .ok()?;
    parse_report(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_report_with_code_fence_and_sorts_by_score() {
        let raw = "```json\n{\"topic_changed\": false, \"related\": [{\"age\": 2, \"score\": 60, \"summary\": \"b\"}, {\"age\": 1, \"score\": 91, \"summary\": \"a\"}], \"rationale\": \"continues\"}\n```";
        let report = parse_report(raw).expect("parsed");
        assert!(!report.topic_changed);
        assert_eq!(report.related[0].age, 1);
        assert_eq!(report.related[0].score, 91);
        assert_eq!(report.related[1].age, 2);
    }

    #[test]
    fn topic_change_marks_changed_and_turns_group_by_user() {
        let messages = vec![
            ChatMessage::new("user", "q1"),
            ChatMessage::new("assistant", "a1"),
            ChatMessage::new("user", "q2"),
            ChatMessage::new("assistant", "a2"),
        ];
        let turns = turns_from_messages(&messages, 4);
        assert_eq!(turns.len(), 2);
        assert!(turns[1].1.contains("q2"));
        let report = parse_report("{\"topic_changed\": true, \"related\": [], \"rationale\": \"new\"}").expect("parsed");
        assert!(report.topic_changed);
        assert!(report.related.is_empty());
    }
}
