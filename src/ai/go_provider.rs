//! OpenCode Go subscription gateway (OpenAI Responses, personal API key).

use serde_json::Value;

use super::models::{ModelInfo, ProviderId};
use crate::http;

pub const BASE_URL: &str = "https://opencode.ai/inference/go";
pub const RESPONSES_PATH: &str = "/openai/v1/responses";
pub const USER_AGENT: &str = concat!("jpdf/", env!("CARGO_PKG_VERSION"));
const API_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Base URL for OpenCode Go. `JPDF_AI_GO_BASE_URL` is a testing hook used by
/// local mock servers (mirrors `JPDF_UPDATE_API_URL`); normal builds use the
/// official gateway.
pub fn base_url() -> String {
    if let Ok(url) = std::env::var("JPDF_AI_GO_BASE_URL") {
        let trimmed = url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    BASE_URL.to_string()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoMeter {
    pub status: String,
    pub percent: u32,
    pub resets_at: String,
}

impl GoMeter {
    pub fn limited(&self) -> bool {
        self.status == "rate-limited"
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoUsage {
    pub rolling: GoMeter,
    pub weekly: GoMeter,
    pub monthly: GoMeter,
}

pub fn responses_url() -> String {
    format!("{}{RESPONSES_PATH}", base_url())
}

pub fn models_url() -> String {
    format!("{}/v1/models", base_url())
}

pub fn usage_url() -> String {
    format!("{}/v1/usage", base_url())
}

pub fn list_models(api_key: &str) -> Result<Vec<ModelInfo>, String> {
    let auth = format!("Bearer {}", api_key.trim());
    let url = models_url();
    let response = http::get(
        &url,
        &[
            ("Authorization", auth.as_str()),
            ("Accept", "application/json"),
            ("User-Agent", USER_AGENT),
        ],
        API_TIMEOUT,
    )?;
    if response.status != 200 {
        return Err(error_message(response.status, &response.body));
    }
    parse_models(&response.body)
}

pub fn usage(api_key: &str) -> Result<GoUsage, String> {
    let auth = format!("Bearer {}", api_key.trim());
    let url = usage_url();
    let response = http::get(
        &url,
        &[
            ("Authorization", auth.as_str()),
            ("Accept", "application/json"),
            ("User-Agent", USER_AGENT),
        ],
        API_TIMEOUT,
    )?;
    if response.status != 200 {
        return Err(error_message(response.status, &response.body));
    }
    parse_usage(&response.body)
}

pub fn parse_models(body: &[u8]) -> Result<Vec<ModelInfo>, String> {
    let data: Value = serde_json::from_slice(body)
        .map_err(|_| "OpenCode Go returned an unexpected model list.".to_string())?;
    let entries = data
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| data.get("models").and_then(Value::as_array))
        .ok_or_else(|| "OpenCode Go returned an unexpected model list.".to_string())?;
    let mut models = Vec::new();
    for entry in entries {
        let kind = entry.get("type").and_then(Value::as_str).unwrap_or("chat");
        if kind != "chat" {
            continue;
        }
        let Some(id) = entry.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(id)
            .to_string();
        let supports_tools = match entry.get("capabilities").and_then(|caps| caps.get("tools")) {
            Some(Value::Bool(value)) => *value,
            Some(Value::Object(object)) => object
                .get("supported")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            _ => true,
        };
        let supports_images = entry
            .get("modalities")
            .and_then(|modalities| modalities.get("input"))
            .and_then(Value::as_array)
            .is_some_and(|inputs| {
                inputs.iter().any(|input| {
                    input
                        .as_str()
                        .is_some_and(|value| value == "image" || value.starts_with("image/"))
                })
            });
        let effort_values = |values: Option<&Value>| -> Vec<String> {
            values
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut reasoning_efforts = {
            let reasoning = entry
                .get("capabilities")
                .and_then(|caps| caps.get("reasoning"));
            let supported = reasoning
                .and_then(|reasoning| reasoning.get("supported"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if supported {
                effort_values(reasoning.and_then(|reasoning| reasoning.get("effort")))
            } else {
                Vec::new()
            }
        };
        if reasoning_efforts.is_empty()
            && let Some(options) = entry.get("reasoning_options").and_then(Value::as_array)
            && let Some(option) = options
                .iter()
                .find(|option| option.get("type").and_then(Value::as_str) == Some("effort"))
        {
            reasoning_efforts = effort_values(option.get("values"));
        }
        let limit = entry.get("limit");
        let context_window = limit
            .and_then(|limit| limit.get("context"))
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| value.min(u32::MAX as f64) as u32);
        let max_output = limit
            .and_then(|limit| limit.get("output"))
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|value| value.min(u32::MAX as f64) as u32);
        models.push(ModelInfo {
            provider: ProviderId::OpenCodeGo,
            id: id.to_string(),
            name,
            supports_tools,
            supports_images,
            context_window,
            max_output,
            reasoning_efforts,
        });
    }
    Ok(models)
}

pub fn parse_usage(body: &[u8]) -> Result<GoUsage, String> {
    let data: Value = serde_json::from_slice(body)
        .map_err(|_| "OpenCode Go returned unexpected usage information.".to_string())?;
    let usage = data
        .get("usage")
        .ok_or_else(|| "OpenCode Go returned unexpected usage information.".to_string())?;
    let meter = |name: &str| -> Result<GoMeter, String> {
        let entry = usage
            .get(name)
            .ok_or_else(|| "OpenCode Go usage is missing a meter.".to_string())?;
        let status = entry
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("ok")
            .to_string();
        let percent = entry
            .get("percent")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .clamp(0.0, 100.0)
            .round() as u32;
        let resets_at = entry
            .get("resetsAt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Ok(GoMeter {
            status,
            percent,
            resets_at,
        })
    };
    Ok(GoUsage {
        rolling: meter("rolling")?,
        weekly: meter("weekly")?,
        monthly: meter("monthly")?,
    })
}

fn error_message(status: u32, body: &[u8]) -> String {
    let detail = serde_json::from_slice::<Value>(body).ok().and_then(|json| {
        let error = json.get("error");
        error
            .and_then(|error| {
                error
                    .get("message")
                    .or(Some(error))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .or_else(|| {
                json.get("detail")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
    });
    match (status, detail) {
        (401, _) => "OpenCode Go rejected the API key. Create a personal API key in the OpenCode Console and try again.".to_string(),
        (403, Some(detail)) if !detail.is_empty() => format!("OpenCode Go refused the request: {detail}"),
        (403, _) => "OpenCode Go refused the request. Check that the workspace has an active Go subscription.".to_string(),
        (_, Some(detail)) if !detail.is_empty() => format!("OpenCode Go returned HTTP {status}: {detail}"),
        _ => format!("OpenCode Go returned HTTP {status}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_models_with_capabilities() {
        let body = br#"{
            "object": "list",
            "data": [
                {
                    "id": "deepseek-v4.1-flash",
                    "name": "DeepSeek V4.1 Flash",
                    "type": "chat",
                    "limit": {"context": 128000, "output": 16384},
                    "capabilities": {"tools": {"supported": true}, "reasoning": {"supported": true, "toggle": true, "effort": ["low", "high", "max"]}},
                    "modalities": {"input": ["text"], "output": ["text"]}
                },
                {
                    "id": "qwen3.8-omni",
                    "type": "chat",
                    "capabilities": {"tools": {"supported": true}},
                    "modalities": {"input": ["text", "image/png"], "output": ["text"]},
                    "reasoning_options": [{"type": "effort", "values": ["minimal", "medium", "high"]}]
                },
                {"id": "embed-1", "type": "embedding"},
                {"id": "text-only", "type": "chat", "capabilities": {"tools": {"supported": false}}}
            ]
        }"#;
        let models = parse_models(body).unwrap();
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].id, "deepseek-v4.1-flash");
        assert_eq!(models[0].provider, ProviderId::OpenCodeGo);
        assert!(models[0].supports_tools);
        assert!(!models[0].supports_images);
        assert_eq!(models[0].context_window, Some(128000));
        assert_eq!(models[0].reasoning_efforts, vec!["low", "high", "max"]);
        assert_eq!(models[1].name, "qwen3.8-omni");
        assert!(models[1].supports_images);
        assert_eq!(
            models[1].reasoning_efforts,
            vec!["minimal", "medium", "high"]
        );
        assert!(!models[2].supports_tools);
        assert!(models[2].reasoning_efforts.is_empty());
    }

    #[test]
    fn parses_usage_meters() {
        let body = br#"{
            "usage": {
                "rolling": {"status": "ok", "percent": 30, "resetsAt": "2026-11-21T15:00:00.000Z"},
                "weekly": {"status": "rate-limited", "percent": 100, "resetsAt": "2026-11-23T00:00:00.000Z"},
                "monthly": {"status": "ok", "percent": 50, "resetsAt": "2026-12-01T00:00:00.000Z"}
            }
        }"#;
        let usage = parse_usage(body).unwrap();
        assert_eq!(usage.rolling.percent, 30);
        assert!(!usage.rolling.limited());
        assert_eq!(usage.weekly.percent, 100);
        assert!(usage.weekly.limited());
        assert_eq!(usage.monthly.percent, 50);
    }

    #[test]
    fn formats_gateway_errors() {
        let body = br#"{"type":"error","error":{"type":"EntitlementError","message":"OpenCode Go subscription required."}}"#;
        let message = error_message(403, body);
        assert!(message.contains("OpenCode Go subscription required."));
        assert!(error_message(401, b"").contains("rejected the API key"));
    }
}
