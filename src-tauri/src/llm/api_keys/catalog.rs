//! Provider catalog, default endpoints and model-list probes for the settings UI.

use tauri::State;

use crate::infra::db::Db;

use super::probe::{request_models, PROBE_TIMEOUT};
use super::proxy::egress_agents;
use super::status::read_raw_config;
use super::validation::validate_provider;

/// Path appended to an endpoint to reach its cheap auth-check resource;
/// listing models verifies the key without consuming tokens.
const PROBE_PATH: &str = "/models";

/// Official endpoint for a provider; empty string when unknown.
pub(crate) fn default_endpoint(provider: &str) -> &'static str {
    crate::llm::ai_providers::default_base(provider)
}

/// Join an endpoint (custom or default) with the probe path.
///
/// Trailing slashes on custom Base URLs must not produce `//models`.
///
/// The `asr` slot is special: its Base URL is a *transcription* endpoint (e.g.
/// `…/v1/audio/transcriptions` for OpenRouter, or the DashScope async endpoint)
/// which has no `/models` route. The probe rewrites it to a reachable
/// OpenAI-compatible model-list URL so "测试连接" validates the key/endpoint
/// without 404ing:
/// - DashScope async base → the compatible-mode models list.
/// - Any other base → strip a trailing `/audio/transcriptions`, ensure a `/v1`
///   (or at least an origin) prefix, then probe `…/models`.
pub(super) fn build_models_url(custom_base: &str, provider: &str) -> Option<String> {
    let base = if custom_base.trim().is_empty() {
        default_endpoint(provider).to_string()
    } else {
        custom_base.trim().trim_end_matches('/').to_string()
    };
    // custom 提供方没有默认端点：未填 Base URL 时无 probes 可打。
    if base.trim().is_empty() {
        return None;
    }

    if provider != "asr" {
        // Anthropic 协议的模型列表在 /v1/models 下（Base 自带 /v1 时不重复）。
        if crate::llm::ai_providers::protocol_of(provider)
            == crate::llm::ai_providers::ApiProtocol::AnthropicMessages
        {
            let probed = if base.ends_with("/v1") {
                base
            } else {
                format!("{base}/v1")
            };
            return Some(format!("{probed}{PROBE_PATH}"));
        }
        return Some(format!("{base}{PROBE_PATH}"));
    }

    // A WebSocket ASR endpoint speaks the duplex protocol, not an HTTP
    // `/models` route — there is no model list to probe. Its verdict comes
    // from the live real-time transcription probe instead.
    if base.starts_with("ws://") || base.starts_with("wss://") {
        return None;
    }

    // DashScope async ASR endpoint → use the compatible-mode model list.
    if base.contains("dashscope.aliyuncs.com/api/v1") {
        return Some("https://dashscope.aliyuncs.com/compatible-mode/v1/models".to_string());
    }

    // OpenAI-compatible ASR base: drop the transcription resource if present.
    let stripped = base
        .strip_suffix("/audio/transcriptions")
        .map(|s| s.to_string())
        .unwrap_or(base);
    let probed = if stripped.is_empty() || stripped == "/" {
        "https://api.openai.com/v1".to_string()
    } else if stripped.ends_with("/v1") {
        stripped
    } else {
        format!("{stripped}/v1")
    };
    Some(format!("{probed}{PROBE_PATH}"))
}

/// Live model ids ∪ catalog fallback, sorted and deduplicated.
fn merge_models(live: Vec<String>, catalog: &[&str]) -> Vec<String> {
    let mut merged = live;
    merged.extend(catalog.iter().map(|model| (*model).to_string()));
    merged.sort();
    merged.dedup();
    merged
}

/// 模型配置目录：设置页的数据源（含分组、协议、默认端点与推荐模型）。
#[tauri::command]
pub fn provider_catalog() -> Vec<crate::llm::ai_providers::ProviderDef> {
    crate::llm::ai_providers::PROVIDERS.to_vec()
}

/// 从提供方端点拉取可用模型列表（GET /models，按协议鉴权），供设置页选择。
#[tauri::command]
pub fn list_provider_models(provider: String, db: State<'_, Db>) -> Result<Vec<String>, String> {
    let provider = validate_provider(&provider)?;
    let (key, base_url) = {
        let conn = db
            .conn
            .lock()
            .map_err(|err| format!("failed to acquire database lock: {err}"))?;
        match read_raw_config(&conn, &provider)? {
            Some((key, base_url)) => (key, base_url),
            None => return Err("请先保存 API Key 再获取模型列表".to_string()),
        }
    };
    let Some(url) = build_models_url(&base_url, &provider) else {
        return Err("该端点不提供模型列表".to_string());
    };
    let protocol = crate::llm::ai_providers::protocol_of(&provider);
    let (primary, fallback) = egress_agents(PROBE_TIMEOUT, &url)?;
    let outcome = request_models(&primary, &url, &key, protocol).or_else(|first_err| {
        let fallback = fallback.ok_or_else(|| first_err.clone())?;
        request_models(&fallback, &url, &key, protocol)
            .map_err(|retry_err| format!("{first_err}; fallback: {retry_err}"))
    })?;
    let (status, ids) = outcome;
    if status != 200 {
        return Err(format!("获取模型列表失败（HTTP {status}）"));
    }
    let mut ids = ids.unwrap_or_default();
    ids.sort();
    ids.dedup();
    Ok(ids)
}


/// 模型列表缓存：`GET /models` 可能很慢（OpenRouter 400+ 条），按
/// `provider|base_url` 缓存 10 分钟，分页请求只切片、不重复打网络。
struct ModelsCacheEntry {
    at: std::time::Instant,
    models: Vec<String>,
}

const MODELS_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(600);

fn models_cache() -> &'static std::sync::Mutex<std::collections::HashMap<String, ModelsCacheEntry>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, ModelsCacheEntry>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn cache_key(provider: &str, base_url: &str) -> String {
    format!("{provider}|{base_url}")
}

fn read_cache(provider: &str, base_url: &str) -> Option<Vec<String>> {
    let cache = models_cache().lock().ok()?;
    let entry = cache.get(&cache_key(provider, base_url))?;
    if entry.at.elapsed() > MODELS_CACHE_TTL {
        return None;
    }
    Some(entry.models.clone())
}

fn write_cache(provider: &str, base_url: &str, models: &[String]) {
    if let Ok(mut cache) = models_cache().lock() {
        cache.insert(
            cache_key(provider, base_url),
            ModelsCacheEntry {
                at: std::time::Instant::now(),
                models: models.to_vec(),
            },
        );
    }
}

/// 拉取（或读缓存）某个提供方的完整模型清单：实时 `GET /models` ∪ 目录推荐。
/// 返回 `(models, from_cache)`。
fn load_models(
    provider: &str,
    key: &str,
    base_url: &str,
    refresh: bool,
) -> (Vec<String>, bool) {
    if !refresh {
        if let Some(models) = read_cache(provider, base_url) {
            return (models, true);
        }
    }

    let mut live: Vec<String> = Vec::new();
    if let Some(url) = build_models_url(base_url, provider) {
        let protocol = crate::llm::ai_providers::protocol_of(provider);
        if let Ok((primary, fallback)) = egress_agents(PROBE_TIMEOUT, &url) {
            let outcome = request_models(&primary, &url, key, protocol).or_else(|first_err| {
                let Some(fallback) = fallback.as_ref() else {
                    return Err(first_err);
                };
                request_models(fallback, &url, key, protocol)
            });
            if let Ok((200, Some(ids))) = outcome {
                live = ids;
            }
        }
    }

    let catalog = crate::llm::ai_providers::find(provider)
        .map(|def| def.models)
        .unwrap_or(&[]);
    let merged = merge_models(live, catalog);
    if !merged.is_empty() {
        write_cache(provider, base_url, &merged);
    }
    (merged, false)
}

/// 某个提供方的模型候选：实时 `GET /models` ∪ 目录推荐清单（完整列表）。
///
/// 与 `list_provider_models` 的区别：**不要求先存 key**——OpenCode Zen / Go 的
/// 模型列表是公开端点，没有 key 也能拉到；其它提供方无 key 时请求会失败，
/// 此时退回目录里的静态清单，保证选择器永远有内容可展示。
#[tauri::command]
pub fn provider_models(provider: String, db: State<'_, Db>) -> Result<Vec<String>, String> {
    let provider = validate_provider(&provider)?;
    let (key, base_url) = {
        let conn = db
            .conn
            .lock()
            .map_err(|err| format!("failed to acquire database lock: {err}"))?;
        read_raw_config(&conn, &provider)?.unwrap_or_default()
    };
    let (models, _) = load_models(&provider, &key, &base_url, false);
    if models.is_empty() {
        return Err("没有可用的模型列表：该端点不支持 /models，且目录里没有推荐模型".to_string());
    }
    Ok(models)
}

/// 分页模型列表：只返回 `[offset, offset+limit)` 这一段，并支持 `query` 过滤。
///
/// 完整清单仍由一次 `/models` 得到（提供方不支持分页），但会缓存 10 分钟：
/// 首次展开某提供方时拉一次，之后「加载更多」/搜索都只在内存里切片，
/// 不会再打网络；`refresh=true` 可强制重拉。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelsPage {
    pub models: Vec<String>,
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub has_more: bool,
    /// true = 这次没有打网络，直接用了缓存。
    pub cached: bool,
}

#[tauri::command]
pub fn provider_models_page(
    provider: String,
    offset: Option<u32>,
    limit: Option<u32>,
    query: Option<String>,
    refresh: Option<bool>,
    db: State<'_, Db>,
) -> Result<ProviderModelsPage, String> {
    let provider = validate_provider(&provider)?;
    let (key, base_url) = {
        let conn = db
            .conn
            .lock()
            .map_err(|err| format!("failed to acquire database lock: {err}"))?;
        read_raw_config(&conn, &provider)?.unwrap_or_default()
    };
    let (all, cached) = load_models(&provider, &key, &base_url, refresh.unwrap_or(false));
    if all.is_empty() {
        return Err("没有可用的模型列表：该端点不支持 /models，且目录里没有推荐模型".to_string());
    }

    let (models, total, offset, limit, has_more) = slice_page(
        &all,
        query.as_deref().unwrap_or_default(),
        offset.unwrap_or(0) as usize,
        limit.unwrap_or(50) as usize,
    );
    Ok(ProviderModelsPage {
        models,
        total,
        offset,
        limit,
        has_more,
        cached,
    })
}

/// Pure paging half: filter by `query` (case-insensitive), then slice.
fn slice_page(
    all: &[String],
    query: &str,
    offset: usize,
    limit: usize,
) -> (Vec<String>, usize, usize, usize, bool) {
    let needle = query.trim().to_lowercase();
    let filtered: Vec<&String> = if needle.is_empty() {
        all.iter().collect()
    } else {
        all.iter()
            .filter(|model| model.to_lowercase().contains(&needle))
            .collect()
    };
    let limit = limit.clamp(1, 200);
    let total = filtered.len();
    let start = offset.min(total);
    let end = (start + limit).min(total);
    (
        filtered[start..end]
            .iter()
            .map(|model| (*model).clone())
            .collect(),
        total,
        start,
        limit,
        end < total,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_page_pages_filters_and_reports_more() {
        let all: Vec<String> = (1..=120).map(|n| format!("model-{n:03}")).collect();
        let (page, total, offset, limit, more) = slice_page(&all, "", 0, 50);
        assert_eq!((page.len(), total, offset, limit, more), (50, 120, 0, 50, true));
        assert_eq!(page[0], "model-001");

        let (page, total, offset, _, more) = slice_page(&all, "", 100, 50);
        assert_eq!((page.len(), total, offset, more), (20, 120, 100, false));

        // Filter runs before slicing: total is the match count.
        let (page, total, _, _, more) = slice_page(&all, "MODEL-01", 0, 5);
        assert_eq!(total, 10, "model-010..019 match");
        assert_eq!(page.len(), 5);
        assert!(more);

        // Offset beyond the end yields an empty page rather than panicking.
        let (page, total, offset, _, more) = slice_page(&all, "", 999, 50);
        assert!(page.is_empty());
        assert_eq!((total, offset, more), (120, 120, false));
    }

    #[test]
    fn merge_models_keeps_live_and_catalog_without_duplicates() {
        let merged = merge_models(
            vec!["glm-5.3".to_string(), "big-pickle".to_string()],
            &["big-pickle", "claude-sonnet-5-5"],
        );
        assert_eq!(merged, vec!["big-pickle", "claude-sonnet-5-5", "glm-5.3"]);
    }

    #[test]
    fn anthropic_probe_urls_use_v1_models() {
        assert_eq!(
            build_models_url("", "anthropic"),
            Some("https://api.anthropic.com/v1/models".to_string())
        );
        assert_eq!(
            build_models_url("https://api.minimax.io/anthropic", "minimax"),
            Some("https://api.minimax.io/anthropic/v1/models".to_string())
        );
        assert_eq!(
            build_models_url("", "kimi-coding"),
            Some("https://api.kimi.com/coding/v1/models".to_string())
        );
    }

    #[test]
    fn models_url_uses_default_when_custom_empty() {
        assert_eq!(
            build_models_url("", "dashscope"),
            Some("https://dashscope.aliyuncs.com/compatible-mode/v1/models".to_string())
        );
    }

    #[test]
    fn models_url_trims_trailing_slash_and_joins() {
        assert_eq!(
            build_models_url("https://proxy.local/v1/", "openrouter"),
            Some("https://proxy.local/v1/models".to_string())
        );
    }

    #[test]
    fn asr_probe_url_rewrites_transcription_endpoint() {
        // OpenRouter transcription base → strip the resource, probe the models list.
        assert_eq!(
            build_models_url("https://openrouter.ai/api/v1/audio/transcriptions", "asr",),
            Some("https://openrouter.ai/api/v1/models".to_string())
        );
        // DashScope async base → compatible-mode models list.
        assert_eq!(
            build_models_url("https://dashscope.aliyuncs.com/api/v1", "asr"),
            Some("https://dashscope.aliyuncs.com/compatible-mode/v1/models".to_string())
        );
        // An already /v1 OpenAI-compatible ASR base is only joined with /models.
        assert_eq!(
            build_models_url("https://proxy.local/v1", "asr"),
            Some("https://proxy.local/v1/models".to_string())
        );
        // A WebSocket ASR endpoint has no HTTP model list → None.
        assert_eq!(
            build_models_url("wss://dashscope.aliyuncs.com/api-ws/v1/inference/", "asr"),
            None
        );
    }
}
