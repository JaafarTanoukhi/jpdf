//! Shared OpenAI Responses API layer used by both subscription providers.
//! Provider-specific authentication, endpoints and tool placement stay in the
//! provider modules; request/response shapes and SSE parsing live here.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use super::chatgpt::ChatGptEndpoints;
use super::go_provider;
use super::models::ProviderId;
use super::tools::ToolSpec;
use super::util;
use crate::http::{self, CancelToken};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
const USER_AGENT: &str = concat!("jpdf/", env!("CARGO_PKG_VERSION"));
const STREAM_STOP: &str = "__jpdf_stream_stop__";

/// Shared string serde helper so payload clones (undo/history snapshots,
/// workflow copies) stay O(1) instead of duplicating large base64/text data.
mod arc_str {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::sync::Arc;

    pub fn serialize<S: Serializer>(value: &Arc<str>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(value)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<str>, D::Error> {
        String::deserialize(deserializer).map(Arc::from)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub name: String,
    pub media_type: String,
    #[serde(with = "arc_str")]
    pub base64: Arc<str>,
    /// Stable content hash computed once so texture lookup never hashes the
    /// base64 payload again.
    pub hash: u64,
}

fn image_content_hash(media_type: &str, base64: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    media_type.hash(&mut hasher);
    base64.hash(&mut hasher);
    hasher.finish()
}

impl ImageAttachment {
    pub fn new(
        name: impl Into<String>,
        media_type: impl Into<String>,
        base64: impl Into<Arc<str>>,
    ) -> Self {
        let media_type = media_type.into();
        let base64 = base64.into();
        let hash = image_content_hash(&media_type, &base64);
        Self {
            name: name.into(),
            media_type,
            base64,
            hash,
        }
    }

    pub fn from_png_bytes(name: impl Into<String>, bytes: &[u8]) -> Self {
        Self::new(name, "image/png", util::base64_encode(bytes))
    }

    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.media_type, &*self.base64)
    }

    pub fn from_data_url(name: impl Into<String>, data_url: &str) -> Option<Self> {
        let (media_type, data) = Self::data_url_parts(data_url)?;
        Some(Self::new(name, media_type, data))
    }

    pub(crate) fn data_url_parts(data_url: &str) -> Option<(&str, &str)> {
        let rest = data_url.strip_prefix("data:")?;
        let (meta, data) = rest.split_once(',')?;
        let media_type = meta.strip_suffix(";base64")?;
        if !media_type.starts_with("image/") || data.is_empty() {
            return None;
        }
        Some((media_type, data))
    }

    pub fn approx_bytes(&self) -> usize {
        self.base64.len() * 3 / 4
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAttachment {
    pub name: String,
    /// Short kind shown in chips and the model header ("PDF" or "Text").
    pub kind: String,
    /// Short caption shown after the kind ("12 pages", "4 KB").
    pub detail: String,
    /// Extracted plain text sent as an input_text block.
    #[serde(with = "arc_str")]
    pub text: Arc<str>,
}

impl FileAttachment {
    pub fn header_line(&self) -> String {
        format!(
            "{ATTACHED_FILE_PREFIX}{}\" ({} · {}):",
            self.name, self.kind, self.detail
        )
    }

    /// Model-visible block: the recognizable header line followed by the
    /// extracted content. `parse_history` splits the header back into a chip.
    pub fn block_text(&self) -> String {
        format!("{}\n{}", self.header_line(), self.text)
    }
}

/// Text of an attached-file block's header, kept for transcript chips without
/// loading the file contents into the chat bubble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileAttachmentHeader {
    pub name: String,
    pub kind: String,
    pub detail: String,
}

pub const ATTACHED_FILE_PREFIX: &str = "Attached file \"";

/// Recognize the first line produced by [`FileAttachment::header_line`] in a
/// persisted user `input_text` part.
pub fn parse_file_attachment_header(text: &str) -> Option<FileAttachmentHeader> {
    let rest = text.strip_prefix(ATTACHED_FILE_PREFIX)?;
    let (name, after_name) = rest.split_once("\" (")?;
    let (first_line, _body) = after_name.split_once('\n')?;
    let meta = first_line.strip_suffix("):")?;
    let (kind, detail) = meta.split_once(" · ")?;
    if name.is_empty() || kind.is_empty() || detail.is_empty() {
        return None;
    }
    Some(FileAttachmentHeader {
        name: name.to_string(),
        kind: kind.to_string(),
        detail: detail.to_string(),
    })
}

#[derive(Clone, Debug, Default)]
pub struct ToolResultContent {
    pub text: String,
    pub images: Vec<ImageAttachment>,
    pub is_error: bool,
}

impl ToolResultContent {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
            is_error: true,
        }
    }
}

pub fn user_input_item(text: &str, images: &[ImageAttachment], files: &[FileAttachment]) -> Value {
    if images.is_empty() && files.is_empty() {
        json!({ "role": "user", "content": text })
    } else {
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(json!({ "type": "input_text", "text": text }));
        }
        for file in files {
            content.push(json!({ "type": "input_text", "text": file.block_text() }));
        }
        for image in images {
            content.push(json!({
                "type": "input_image",
                "image_url": image.data_url(),
                "detail": "auto"
            }));
        }
        json!({ "role": "user", "content": content })
    }
}

pub fn function_call_output_item(call_id: &str, result: &ToolResultContent) -> Value {
    let text = if result.is_error && !result.text.starts_with("Error:") {
        format!("Error: {}", result.text)
    } else {
        result.text.clone()
    };
    let output = if result.images.is_empty() {
        Value::String(text)
    } else {
        let mut parts = vec![json!({ "type": "input_text", "text": text })];
        for image in &result.images {
            parts.push(json!({
                "type": "input_image",
                "image_url": image.data_url(),
                "detail": "auto"
            }));
        }
        Value::Array(parts)
    };
    let mut item = json!({
        "type": "function_call_output",
        "call_id": call_id,
        "output": null
    });
    item["output"] = output;
    item
}

pub fn assistant_partial_item(text: &str) -> Value {
    json!({ "role": "assistant", "content": text })
}

/// Local-only history item recording how long a completed assistant turn took.
/// Stripped from provider requests by `prepare_input`.
pub const TURN_TIMING_ITEM_TYPE: &str = "jpdf_turn_timing";

pub fn turn_timing_item(duration_ms: u64) -> Value {
    json!({ "type": TURN_TIMING_ITEM_TYPE, "duration_ms": duration_ms })
}

fn dsml_tag_name(body: &str) -> String {
    body.split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn dsml_is_calls_tag(name: &str) -> bool {
    matches!(name, "calls" | "function_calls" | "tool_calls")
}

fn dsml_tag_attr(body: &str, key: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{key}={quote}");
        if let Some(pos) = body.find(&needle) {
            let rest = &body[pos + needle.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

/// Known DeepSeek/OpenCode DSML marker variants (double/single fullwidth bar
/// and ASCII pipes). Providers have emitted both double and single forms.
const DSML_MARKERS: [&str; 4] = [
    "\u{ff5c}\u{ff5c}DSML\u{ff5c}\u{ff5c}",
    "\u{ff5c}DSML\u{ff5c}",
    "||DSML||",
    "|DSML|",
];

fn is_dsml_marker_prefix(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let lower = lower.strip_prefix('/').unwrap_or(&lower);
    if lower.is_empty() {
        return false;
    }
    if DSML_MARKERS
        .iter()
        .any(|marker| marker.to_ascii_lowercase().starts_with(lower))
        || DSML_MARKERS
            .iter()
            .any(|marker| lower.starts_with(marker.to_ascii_lowercase().as_str()))
    {
        return true;
    }
    // Bare `dsml...` (no pipe marker) only counts once the full marker word is
    // present, so ordinary text like `<d>` or `<ds>` isn't stripped.
    lower
        .trim_start_matches(['|', '\u{ff5c}'])
        .starts_with("dsml")
}

fn contains_dsml(text: &str) -> bool {
    text.as_bytes()
        .windows(4)
        .any(|window| window.eq_ignore_ascii_case(b"dsml"))
}

fn content_has_dsml(content: &Value) -> bool {
    match content {
        Value::String(text) => contains_dsml(text),
        Value::Array(parts) => parts.iter().any(part_has_dsml),
        _ => false,
    }
}

fn part_has_dsml(part: &Value) -> bool {
    part.get("text")
        .and_then(Value::as_str)
        .is_some_and(contains_dsml)
        || part
            .get("refusal")
            .and_then(Value::as_str)
            .is_some_and(contains_dsml)
}

/// Parse a DeepSeek DSML tag at byte offset `start`, returning the offset after
/// `>`, whether it is closing, and the trimmed tag body.
fn parse_dsml_tag(text: &str, start: usize) -> Option<(usize, bool, String)> {
    let after_lt = text.get(start..)?.strip_prefix('<')?;
    let (closing, after_slash) = match after_lt.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, after_lt),
    };
    let marker = DSML_MARKERS.iter().find(|marker| {
        after_slash
            .get(..marker.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(marker))
    })?;
    let body_start = start + 1 + if closing { 1 } else { 0 } + marker.len();
    let rel_end = text.get(body_start..)?.find('>')?;
    let body = text[body_start..body_start + rel_end].trim().to_string();
    Some((body_start + rel_end + 1, closing, body))
}

fn parse_dsml_invokes(block: &str, next_id: &mut usize) -> Vec<ToolCallRequest> {
    let mut calls = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = block[cursor..].find('<') {
        let tag_start = cursor + rel;
        let Some((tag_end, closing, body)) = parse_dsml_tag(block, tag_start) else {
            let ch = block[tag_start..].chars().next().unwrap_or('<');
            cursor = tag_start + ch.len_utf8();
            continue;
        };
        if closing || dsml_tag_name(&body) != "invoke" {
            cursor = tag_end;
            continue;
        }
        let Some(name) = dsml_tag_attr(&body, "name").filter(|name| !name.trim().is_empty()) else {
            cursor = tag_end;
            continue;
        };
        let mut params = serde_json::Map::new();
        let mut scan = tag_end;
        let mut invoke_end = block.len();
        while let Some(rel2) = block[scan..].find('<') {
            let pos = scan + rel2;
            let Some((end2, closing2, body2)) = parse_dsml_tag(block, pos) else {
                scan = pos + 1;
                continue;
            };
            let tag2 = dsml_tag_name(&body2);
            if closing2 && tag2 == "invoke" {
                invoke_end = end2;
                break;
            }
            if !closing2
                && tag2 == "parameter"
                && let Some(param_name) = dsml_tag_attr(&body2, "name")
            {
                let mut value_scan = end2;
                let mut value_end = None;
                while let Some(rel3) = block[value_scan..].find('<') {
                    let pos3 = value_scan + rel3;
                    if let Some((end3, closing3, body3)) = parse_dsml_tag(block, pos3) {
                        if closing3 && dsml_tag_name(&body3) == "parameter" {
                            value_end = Some((pos3, end3));
                            break;
                        }
                        value_scan = end3;
                    } else {
                        value_scan = pos3 + 1;
                    }
                }
                if let Some((raw_end, after)) = value_end {
                    let raw = &block[end2..raw_end];
                    let value = match dsml_tag_attr(&body2, "string").as_deref() {
                        Some("false") => serde_json::from_str::<Value>(raw.trim())
                            .unwrap_or_else(|_| Value::String(raw.to_string())),
                        _ => Value::String(raw.to_string()),
                    };
                    params.insert(param_name, value);
                    scan = after;
                    continue;
                }
            }
            scan = end2;
        }
        let call_id = format!("dsml_{}", *next_id);
        *next_id += 1;
        calls.push(ToolCallRequest {
            call_id,
            name,
            arguments: Value::Object(params).to_string(),
        });
        cursor = invoke_end.max(tag_end);
    }
    calls
}

/// Some providers (DeepSeek via OpenCode Go) may emit tool calls as DSML
/// markup inside assistant text, especially when tools are withheld on the
/// final answer-only request. Strip those blocks from visible text and turn
/// them into ordinary tool call requests.
pub fn extract_dsml_tool_calls(text: &str) -> (String, Vec<ToolCallRequest>) {
    let mut cleaned = String::with_capacity(text.len());
    let mut calls = Vec::new();
    let mut next_id = 0usize;
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find('<') {
        let start = cursor + rel;
        if let Some((tag_end, closing, body)) = parse_dsml_tag(text, start)
            && !closing
            && dsml_is_calls_tag(&dsml_tag_name(&body))
        {
            let mut scan = tag_end;
            let mut close = None;
            while let Some(rel2) = text[scan..].find('<') {
                let pos = scan + rel2;
                if let Some((end2, closing2, body2)) = parse_dsml_tag(text, pos)
                    && closing2
                    && dsml_is_calls_tag(&dsml_tag_name(&body2))
                {
                    close = Some((pos, end2));
                    break;
                }
                scan = pos + 1;
            }
            cleaned.push_str(&text[cursor..start]);
            if let Some((block_end, after_close)) = close {
                calls.extend(parse_dsml_invokes(&text[tag_end..block_end], &mut next_id));
                cursor = after_close;
            } else {
                calls.extend(parse_dsml_invokes(&text[tag_end..], &mut next_id));
                cursor = text.len();
            }
            continue;
        }
        let ch = text[start..].chars().next().unwrap_or('<');
        cleaned.push_str(&text[cursor..start]);
        cleaned.push(ch);
        cursor = start + ch.len_utf8();
    }
    cleaned.push_str(&text[cursor..]);
    let cleaned = if calls.is_empty() {
        text.to_string()
    } else {
        cleaned.trim().to_string()
    };
    (cleaned, calls)
}

/// Display/request-safe cleanup for assistant text: removes complete DSML
/// tool blocks, malformed `<...DSML...>` tags and dangling partial markers
/// (useful while streaming or for older stored transcripts).
pub fn strip_dsml_markup(text: &str) -> String {
    let normalized = if text.contains('\u{ff5c}') {
        text.replace('\u{ff5c}', "|")
    } else {
        text.to_string()
    };
    if !normalized.contains('<') {
        return normalized;
    }
    let (clean, _) = extract_dsml_tool_calls(&normalized);
    let mut out = String::with_capacity(clean.len());
    let mut cursor = 0usize;
    let mut segment_start = 0usize;
    while let Some(rel) = clean[cursor..].find('<') {
        let start = cursor + rel;
        if let Some((tag_end, _, _)) = parse_dsml_tag(&clean, start) {
            out.push_str(&clean[segment_start..start]);
            cursor = tag_end;
            segment_start = tag_end;
            continue;
        }
        let after = &clean[start + 1..];
        if let Some(rel_end) = after.find(['>', '\n']) {
            let end = start + 1 + rel_end;
            let has_gt = clean.as_bytes().get(end) == Some(&b'>');
            if (contains_dsml(&after[..rel_end]) && has_gt)
                || is_dsml_marker_prefix(&after[..rel_end])
            {
                out.push_str(&clean[segment_start..start]);
                cursor = end + if has_gt { 1 } else { 0 };
                segment_start = cursor;
                continue;
            }
        } else if is_dsml_marker_prefix(after) {
            out.push_str(&clean[segment_start..start]);
            cursor = clean.len();
            segment_start = cursor;
            break;
        }
        cursor = start + 1;
    }
    out.push_str(&clean[segment_start..]);
    if out == clean {
        clean
    } else {
        out.trim().to_string()
    }
}

fn clean_dsml_from_message_item(item: &mut Value) -> (Vec<ToolCallRequest>, bool) {
    let mut calls = Vec::new();
    let mut remove = false;
    let Some(content) = item.get_mut("content") else {
        return (calls, remove);
    };
    match content {
        Value::String(text) if contains_dsml(text) => {
            let original = text.clone();
            let (clean, extracted) = extract_dsml_tool_calls(&original);
            if !extracted.is_empty() || clean != original {
                calls.extend(extracted);
                if clean.trim().is_empty() {
                    remove = true;
                } else {
                    *text = clean;
                }
            }
        }
        Value::Array(parts) if parts.iter().any(part_has_dsml) => {
            let old = std::mem::take(parts);
            let mut kept = Vec::with_capacity(old.len());
            for mut part in old {
                let part_type = part.get("type").and_then(Value::as_str).unwrap_or("");
                let key = if part_type == "refusal" {
                    "refusal"
                } else {
                    "text"
                };
                let is_text =
                    matches!(part_type, "output_text" | "text" | "input_text" | "refusal");
                if is_text
                    && let Some(text) = part.get(key).and_then(Value::as_str).map(str::to_string)
                {
                    let (clean, extracted) = extract_dsml_tool_calls(&text);
                    if !extracted.is_empty() || clean != text {
                        calls.extend(extracted);
                        if clean.trim().is_empty() {
                            continue;
                        }
                        part[key] = Value::String(clean);
                    }
                }
                kept.push(part);
            }
            if kept.is_empty() {
                remove = true;
            } else {
                *parts = kept;
            }
        }
        _ => {}
    }
    (calls, remove)
}

/// Strip DSML tool-call markup from assistant output items and append synthetic
/// `function_call` items so they are replayed and executed like native calls.
pub fn extract_dsml_output_tool_calls(output_items: &mut Vec<Value>) -> Vec<ToolCallRequest> {
    let mut calls = Vec::new();
    let mut index = 0usize;
    while index < output_items.len() {
        if output_items[index].get("role").and_then(Value::as_str) != Some("assistant") {
            index += 1;
            continue;
        }
        let (item_calls, remove_item) = clean_dsml_from_message_item(&mut output_items[index]);
        if item_calls.is_empty() && !remove_item {
            index += 1;
            continue;
        }
        let insert_at = if remove_item {
            output_items.remove(index);
            index
        } else {
            index + 1
        };
        let mut inserted = 0usize;
        for mut call in item_calls {
            call.call_id = format!(
                "dsml_{}",
                util::random_uuid_v4().unwrap_or_else(|_| call.call_id.clone())
            );
            output_items.insert(
                insert_at + inserted,
                json!({
                    "type": "function_call",
                    "id": format!("dsml_fc_{}", call.call_id),
                    "call_id": call.call_id,
                    "name": call.name,
                    "arguments": call.arguments,
                }),
            );
            calls.push(call);
            inserted += 1;
        }
        index = insert_at + inserted;
    }
    calls
}

/// Upper bound on estimated input size, independent of the model window.
pub const MAX_INPUT_CHARS: usize = 400_000;

/// Estimate three UTF-8 bytes per token and leave one fifth for reasoning
/// and the answer. Model discovery doesn't always report a context window.
pub(super) fn history_budget(
    context: Option<u32>,
    instructions: &str,
    tools: &[ToolSpec],
) -> usize {
    let window = context.filter(|n| *n > 0).unwrap_or(96_000) as usize;
    let schemas: usize = tools
        .iter()
        .map(|spec| spec.name.len() + spec.description.len() + json_size(&spec.parameters) + 80)
        .sum();
    (window.saturating_mul(3) / 5 * 4)
        .min(MAX_INPUT_CHARS)
        .saturating_sub(instructions.len() + schemas + 512)
}
/// Only the newest few images stay inline in a request; older page renders and
/// attachments are replaced with a short placeholder so they don't consume the
/// context window or upload budget on every turn.
const RECENT_IMAGE_LIMIT: usize = 2;

fn prepare_item(item: &Value, supports_images: bool, keep: &mut usize) -> Option<Value> {
    let item_type = item.get("type").and_then(Value::as_str);
    if item_type == Some(TURN_TIMING_ITEM_TYPE) {
        return None;
    }
    if let Some(kind) = item_type
        && super::workflow::is_local_workflow_item_type(Some(kind))
    {
        if kind == super::workflow::HIDDEN_USER_ITEM_TYPE {
            let content = item.get("content").and_then(Value::as_str).unwrap_or("");
            if content.trim().is_empty() {
                return None;
            }
            return Some(json!({ "role": "user", "content": content }));
        }
        return None;
    }
    let mut cleaned_item: Option<Value> = None;
    if item.get("role").and_then(Value::as_str) == Some("assistant")
        && item.get("content").is_some_and(content_has_dsml)
    {
        let mut clone = item.clone();
        let (_, remove) = clean_dsml_from_message_item(&mut clone);
        if remove {
            return None;
        }
        cleaned_item = Some(clone);
    }
    let item = cleaned_item.as_ref().unwrap_or(item);
    let Value::Object(map) = item else {
        return Some(item.clone());
    };
    let container = match map.get("type").and_then(Value::as_str) {
        Some("function_call_output") => "output",
        _ => "content",
    };
    let Some(Value::Array(parts)) = map.get(container) else {
        return Some(item.clone());
    };
    if !parts
        .iter()
        .any(|part| part.get("type").and_then(Value::as_str) == Some("input_image"))
    {
        return Some(item.clone());
    }
    // Walk backwards so the newest images are the ones kept, cloning only the
    // images that actually stay inline instead of the whole base64 history.
    let mut prepared = Vec::with_capacity(parts.len());
    for part in parts.iter().rev() {
        if part.get("type").and_then(Value::as_str) == Some("input_image") {
            let replacement = if !supports_images {
                Some("[Image omitted: the selected model accepts text only]")
            } else if *keep > 0 {
                *keep -= 1;
                None
            } else {
                Some("[Earlier image omitted from context]")
            };
            match replacement {
                Some(text) => prepared.push(json!({ "type": "input_text", "text": text })),
                None => prepared.push(part.clone()),
            }
        } else {
            prepared.push(part.clone());
        }
    }
    prepared.reverse();
    let mut cloned = serde_json::Map::with_capacity(map.len());
    for (key, value) in map {
        if key == container {
            cloned.insert(key.clone(), Value::Array(std::mem::take(&mut prepared)));
        } else {
            cloned.insert(key.clone(), value.clone());
        }
    }
    Some(Value::Object(cloned))
}

fn json_size(value: &Value) -> usize {
    match value {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("input_image") {
                // Images are tokenized by dimensions; counting their base64
                // payload as text chars would evict earlier conversation turns.
                return 4096;
            }
            map.iter()
                .map(|(key, value)| key.chars().count() + 1 + json_size(value) + 1)
                .sum::<usize>()
                + 2
        }
        Value::Array(items) => items.iter().map(|item| json_size(item) + 1).sum::<usize>() + 2,
        Value::String(text) => text.len() + 2,
        Value::Number(number) => number.to_string().len(),
        Value::Bool(_) => 4,
        Value::Null => 4,
    }
}

/// Build the request input from the persisted transcript: keep only the newest
/// images, drop the oldest whole user turns when over budget, and replace
/// images with text when the selected model is text-only. User turns are
/// dropped as complete units so function calls and their outputs never split.
pub fn prepare_input(history: &[Value], supports_images: bool) -> Vec<Value> {
    prepare_input_with_budget(history, supports_images, MAX_INPUT_CHARS)
}

const OMITTED_RESULT: &str = "[Earlier tool result omitted to fit context. Read again if needed.]";

fn reclaimable_bytes(item: &Value) -> usize {
    if item
        .get("type")
        .is_some_and(|t| t == "function_call_output")
        && let Some(text) = item.get("output").and_then(Value::as_str)
        && text.len() > 1024
    {
        text.len() - OMITTED_RESULT.len()
    } else {
        0
    }
}

/// Only the newest turn is mandatory. Older tool payloads in it can be
/// replaced on the wire when a continuation needs room. Keep the call IDs.
pub(super) fn page_read_budget(input: &[Value], budget: usize) -> usize {
    let start = input
        .iter()
        .rposition(|item| item.get("role").is_some_and(|r| r == "user"))
        .unwrap_or(0);
    let mut remaining = budget.saturating_sub(512);
    for item in &input[start..] {
        remaining = remaining.saturating_sub(json_size(item) - reclaimable_bytes(item));
    }
    remaining
}

pub(super) fn input_size(input: &[Value]) -> usize {
    input.iter().map(json_size).sum()
}

pub(super) fn prepare_input_with_budget(
    history: &[Value],
    supports_images: bool,
    budget: usize,
) -> Vec<Value> {
    let mut keep = RECENT_IMAGE_LIMIT;
    let omitted = json!({
        "role": "user",
        "content": "[Earlier messages were omitted to fit the model's context window. Continue from the most recent exchange below.]"
    });
    let notice_size = json_size(&omitted);
    // Walk backwards, stopping at the first turn that cannot fit. In long
    // chats this avoids cloning every prior chapter just to discard it.
    let mut items = Vec::new();
    let mut used = 0;
    let mut complete = 0;
    for (index, item) in history.iter().enumerate().rev() {
        let Some(prepared) = prepare_item(item, supports_images, &mut keep) else {
            continue;
        };
        let user = prepared.get("role").is_some_and(|r| r == "user");
        used += json_size(&prepared);
        items.push(prepared);
        let available = budget.saturating_sub(if index > 0 { notice_size } else { 0 });
        if complete == 0 && user && used > available {
            for result in items.iter_mut().rev() {
                if used <= available {
                    break;
                }
                let bytes = reclaimable_bytes(result);
                if bytes > 0 {
                    used -= bytes;
                    result["output"] = Value::from(OMITTED_RESULT);
                }
            }
        }
        if complete > 0 && (used > budget || (user && used > available)) {
            items.truncate(complete);
            items.push(omitted);
            break;
        }
        if user {
            complete = items.len();
        }
    }
    items.reverse();
    items
}

pub fn generate_session_id() -> Result<String, String> {
    Ok(format!(
        "ses_{}",
        util::hex_encode(&util::random_bytes(16)?)
    ))
}

/// Build the provider-specific Responses request body. ChatGPT plan usage uses
/// developer `additional_tools` input items and never top-level fields that the
/// preview route rejects; OpenCode Go accepts standard top-level function tools.
pub fn build_request_body(
    provider: ProviderId,
    model: &str,
    instructions: &str,
    input: Vec<Value>,
    tools: &[ToolSpec],
    reasoning_effort: Option<&str>,
) -> Value {
    let functions: Vec<Value> = tools.iter().map(ToolSpec::function_json).collect();
    let reasoning_effort = reasoning_effort
        .map(str::trim)
        .filter(|effort| !effort.is_empty());
    let mut body = match provider {
        ProviderId::ChatGpt => {
            let mut full_input = Vec::with_capacity(input.len() + 1);
            if !functions.is_empty() {
                full_input.push(json!({
                    "type": "additional_tools",
                    "role": "developer",
                    "tools": functions
                }));
            }
            full_input.extend(input);
            let mut body = json!({
                "model": model,
                "instructions": instructions,
                "input": [],
                "store": false,
                "stream": true,
                "include": ["reasoning.encrypted_content"]
            });
            body["input"] = Value::Array(full_input);
            body
        }
        ProviderId::OpenCodeGo => {
            let mut body = json!({
                "model": model,
                "instructions": instructions,
                "input": [],
                "store": false,
                "stream": true,
                "include": ["reasoning.encrypted_content"]
            });
            body["input"] = Value::Array(input);
            if !functions.is_empty() {
                body["tools"] = Value::Array(functions);
            }
            body
        }
    };
    if let Some(effort) = reasoning_effort {
        body["reasoning"] = json!({"effort": effort});
    }
    body
}

pub struct RequestConfig {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

pub fn request_config(
    provider: ProviderId,
    access_token: &str,
    chatgpt_endpoints: Option<&ChatGptEndpoints>,
    session_id: &str,
) -> RequestConfig {
    let mut headers = vec![
        (
            "Authorization".to_string(),
            format!("Bearer {access_token}"),
        ),
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Accept".to_string(), "text/event-stream".to_string()),
        ("User-Agent".to_string(), USER_AGENT.to_string()),
    ];
    let url = match provider {
        ProviderId::ChatGpt => chatgpt_endpoints
            .map(|endpoints| endpoints.responses.clone())
            .unwrap_or_else(|| "https://api.openai.com/v1/responses".to_string()),
        ProviderId::OpenCodeGo => {
            headers.push(("x-opencode-session".to_string(), session_id.to_string()));
            go_provider::responses_url()
        }
    };
    RequestConfig { url, headers }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderErrorKind {
    Cancelled,
    Auth,
    UsageLimit,
    Ineligible,
    Unsupported,
    RateLimit,
    Network,
    InvalidStream,
    Incomplete,
    Server,
    Generic,
}

#[derive(Clone, Debug)]
pub struct ProviderError {
    pub kind: ProviderErrorKind,
    pub message: String,
    pub code: Option<String>,
    pub retryable: bool,
}

impl ProviderError {
    fn new(kind: ProviderErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            code: None,
            retryable: false,
        }
    }

    pub fn cancelled() -> Self {
        Self::new(ProviderErrorKind::Cancelled, "The response was cancelled.")
    }
}

#[derive(Clone, Debug)]
pub enum StreamEvent {
    TextDelta(String),
    ReasoningDelta(String),
    ToolCallStarted { call_id: String, name: String },
    ToolCallArgsDelta { call_id: String, delta: String },
    Completed { response: Value },
}

fn provider_label(provider: ProviderId) -> &'static str {
    match provider {
        ProviderId::ChatGpt => "ChatGPT",
        ProviderId::OpenCodeGo => "OpenCode Go",
    }
}

fn error_object_fields(detail: &Value) -> (Option<String>, Option<String>, Option<String>) {
    // Returns (code, message, param).
    if let Some(text) = detail.as_str() {
        return (Some(text.to_string()), Some(text.to_string()), None);
    }
    let code = detail
        .get("code")
        .or_else(|| detail.get("type"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let message = detail
        .get("message")
        .or_else(|| detail.get("error_description"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let param = detail
        .get("param")
        .and_then(Value::as_str)
        .map(str::to_string);
    (code, message, param)
}

/// Convert an HTTP error body or a streaming error object into a sanitized,
/// user-facing provider error with ChatGPT usage-limit recovery categories.
pub fn parse_provider_error(
    provider: ProviderId,
    status: u16,
    body: &[u8],
    stream_error: Option<&Value>,
) -> ProviderError {
    let parsed: Option<Value> = if let Some(error) = stream_error {
        Some(error.clone())
    } else {
        serde_json::from_slice::<Value>(body).ok()
    };
    let mut code = None;
    let mut message = None;
    let mut param = None;
    if let Some(json) = parsed.as_ref() {
        let detail = json.get("error").unwrap_or(json);
        let (c, m, p) = error_object_fields(detail);
        code = c;
        message = m;
        param = p;
        if code.is_none() {
            code = json.get("code").and_then(Value::as_str).map(str::to_string);
        }
        if message.is_none() {
            message = json
                .get("detail")
                .or_else(|| json.get("message"))
                .or_else(|| json.get("error_description"))
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    let label = provider_label(provider);
    let fallback = if status == 0 {
        format!("Couldn't reach {label}. Check your connection and try again.")
    } else {
        format!("{label} returned HTTP {status}.")
    };
    let code_ref = code.as_deref();
    let detail = message.clone().filter(|text| !text.is_empty());
    let mut error = ProviderError {
        kind: ProviderErrorKind::Generic,
        message: detail.unwrap_or(fallback),
        code: code.clone(),
        retryable: false,
    };

    if provider == ProviderId::ChatGpt {
        match code_ref {
            Some("subscription_sharing_usage_limit_exceeded") => {
                error.kind = ProviderErrorKind::UsageLimit;
                error.message = "ChatGPT plan usage limit reached. Review your plan or app limit in ChatGPT settings.".to_string();
                return error;
            }
            Some("subscription_sharing_usage_unavailable") => {
                error.kind = ProviderErrorKind::Server;
                error.retryable = true;
                error.message =
                    "ChatGPT plan usage couldn't be checked right now. Try again shortly."
                        .to_string();
                return error;
            }
            Some("subscription_sharing_user_not_eligible") => {
                error.kind = ProviderErrorKind::Ineligible;
                error.message =
                    "ChatGPT plan usage isn't available for this ChatGPT account or workspace."
                        .to_string();
                return error;
            }
            Some("subscription_sharing_unsupported_capability") => {
                error.kind = ProviderErrorKind::Unsupported;
                let extra = param
                    .as_deref()
                    .map(|param| format!(" ({param})"))
                    .unwrap_or_default();
                error.message = format!(
                    "The selected ChatGPT model doesn't support this request{extra}. Remove the unsupported input or choose another model."
                );
                return error;
            }
            Some("subscription_sharing_route_not_supported")
            | Some("chatpass_v2_scope_not_authorized")
            | Some("chatpass_v2_invalid_authorization_context") => {
                error.kind = ProviderErrorKind::Auth;
                error.message = "ChatGPT rejected this request for the current connection. Try signing in again in Settings → AI.".to_string();
                return error;
            }
            Some("subscription_sharing_invalid_user") => {
                error.kind = ProviderErrorKind::Auth;
                error.message =
                    "Your ChatGPT sign-in could not be used. Sign in again in Settings → AI."
                        .to_string();
                return error;
            }
            Some("subscription_sharing_user_unavailable") => {
                error.kind = ProviderErrorKind::Server;
                error.retryable = true;
                error.message =
                    "ChatGPT account information is temporarily unavailable. Try again shortly."
                        .to_string();
                return error;
            }
            _ => {}
        }
    }

    match status {
        401 => {
            error.kind = ProviderErrorKind::Auth;
            error.message = match provider {
                ProviderId::ChatGpt => {
                    "Your ChatGPT sign-in was rejected. Sign in again in Settings → AI.".to_string()
                }
                ProviderId::OpenCodeGo => {
                    "OpenCode Go rejected the API key. Update it in Settings → AI.".to_string()
                }
            };
        }
        403 => {
            error.kind = if provider == ProviderId::ChatGpt {
                ProviderErrorKind::Ineligible
            } else {
                ProviderErrorKind::Auth
            };
            if error.message.starts_with("ChatGPT returned HTTP")
                || error.message.starts_with("OpenCode Go returned HTTP")
                || error.message.starts_with("Couldn't reach")
            {
                error.message = match provider {
                    ProviderId::ChatGpt => "ChatGPT refused this request. Check your account, region or plan permissions in Settings → AI.".to_string(),
                    ProviderId::OpenCodeGo => "OpenCode Go refused this request. Check that the workspace has an active Go subscription.".to_string(),
                };
            }
        }
        429 => {
            if code_ref == Some("subscription_sharing_usage_limit_exceeded") {
                error.kind = ProviderErrorKind::UsageLimit;
                error.message = "ChatGPT plan usage limit reached. Review your plan or app limit in ChatGPT settings.".to_string();
            } else {
                error.kind = ProviderErrorKind::RateLimit;
                error.retryable = true;
                if error.message.starts_with("ChatGPT returned HTTP")
                    || error.message.starts_with("OpenCode Go returned HTTP")
                {
                    error.message = format!("{label} rate limit reached. Try again shortly.");
                }
            }
        }
        502..=504 if error.kind == ProviderErrorKind::Generic => {
            error.kind = ProviderErrorKind::Server;
            error.retryable = true;
        }
        400 | 404 | 422 if error.kind == ProviderErrorKind::Generic => {
            error.kind = ProviderErrorKind::Unsupported;
        }
        _ => {}
    }
    error
}

/// Incremental SSE decoder for Responses events.
const MAX_SSE_BUFFER_BYTES: usize = 64 * 1024 * 1024;

struct SseDecoder {
    bytes: Vec<u8>,
    data_lines: Vec<String>,
    event_name: Option<String>,
    calls: std::collections::HashMap<String, String>,
}

impl SseDecoder {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            data_lines: Vec::new(),
            event_name: None,
            calls: std::collections::HashMap::new(),
        }
    }

    fn feed(
        &mut self,
        chunk: &[u8],
        provider: ProviderId,
        emit: &mut dyn FnMut(StreamEvent),
    ) -> Result<(), ProviderError> {
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > MAX_SSE_BUFFER_BYTES {
            return Err(ProviderError::new(
                ProviderErrorKind::InvalidStream,
                "The response stream exceeded the buffering limit.",
            ));
        }
        let mut cursor = 0usize;
        while let Some(rel) = self.bytes[cursor..].iter().position(|byte| *byte == b'\n') {
            let end = cursor + rel;
            let mut line = self.bytes[cursor..end].to_vec();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            self.process_line(&line, provider, emit)?;
            cursor = end + 1;
        }
        if cursor > 0 {
            self.bytes.drain(..cursor);
        }
        Ok(())
    }

    fn finish(
        &mut self,
        provider: ProviderId,
        emit: &mut dyn FnMut(StreamEvent),
    ) -> Result<(), ProviderError> {
        if !self.bytes.is_empty() {
            let mut line = std::mem::take(&mut self.bytes);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            self.process_line(&line, provider, emit)?;
        }
        if !self.data_lines.is_empty() {
            self.dispatch(provider, emit)?;
        }
        Ok(())
    }

    fn process_line(
        &mut self,
        line: &[u8],
        provider: ProviderId,
        emit: &mut dyn FnMut(StreamEvent),
    ) -> Result<(), ProviderError> {
        if line.is_empty() {
            return self.dispatch(provider, emit);
        }
        let Ok(text) = std::str::from_utf8(line) else {
            return Err(ProviderError::new(
                ProviderErrorKind::InvalidStream,
                "The response stream contained invalid text.",
            ));
        };
        if text.starts_with(':') {
            return Ok(());
        }
        if let Some(rest) = text.strip_prefix("event:") {
            self.event_name = Some(rest.trim().to_string());
            return Ok(());
        }
        if let Some(rest) = text.strip_prefix("data:") {
            let value = rest.strip_prefix(' ').unwrap_or(rest);
            self.data_lines.push(value.to_string());
        }
        Ok(())
    }

    fn dispatch(
        &mut self,
        provider: ProviderId,
        emit: &mut dyn FnMut(StreamEvent),
    ) -> Result<(), ProviderError> {
        let event_name = self.event_name.take();
        if self.data_lines.is_empty() {
            return Ok(());
        }
        let data = self.data_lines.join("\n");
        self.data_lines.clear();
        if data.trim() == "[DONE]" {
            return Ok(());
        }
        let json: Value = serde_json::from_str(&data).map_err(|_| {
            ProviderError::new(
                ProviderErrorKind::InvalidStream,
                "The response stream contained an invalid event.",
            )
        })?;
        let event_type = json
            .get("type")
            .and_then(Value::as_str)
            .or(event_name.as_deref())
            .unwrap_or("");
        match event_type {
            "response.failed" => {
                let detail = json
                    .get("response")
                    .and_then(|response| response.get("error"))
                    .or_else(|| json.get("error"))
                    .unwrap_or(&json);
                let mut error = parse_provider_error(provider, 500, b"", Some(detail));
                if error.code.is_none() {
                    error.kind = ProviderErrorKind::Incomplete;
                    error.message = format!(
                        "{} stopped before completing the response. You can keep the partial text or try again.",
                        provider_label(provider)
                    );
                    error.retryable = true;
                }
                return Err(error);
            }
            "response.incomplete" => {
                return Err(ProviderError {
                    kind: ProviderErrorKind::Incomplete,
                    message: format!(
                        "{} stopped before completing the response. You can keep the partial text or try again.",
                        provider_label(provider)
                    ),
                    code: None,
                    retryable: true,
                });
            }
            "error" => {
                let detail = json.get("error").unwrap_or(&json);
                return Err(parse_provider_error(provider, 500, b"", Some(detail)));
            }
            "response.output_text.delta" => {
                if let Some(delta) = json.get("delta").and_then(Value::as_str) {
                    emit(StreamEvent::TextDelta(delta.to_string()));
                }
            }
            "response.reasoning_summary_text.delta"
            | "response.reasoning_text.delta"
            | "response.reasoning.delta" => {
                if let Some(delta) = json.get("delta").and_then(Value::as_str) {
                    emit(StreamEvent::ReasoningDelta(delta.to_string()));
                }
            }
            "response.output_item.added" => {
                if let Some(item) = json.get("item")
                    && item.get("type").and_then(Value::as_str) == Some("function_call")
                {
                    let item_id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let call_id = item
                        .get("call_id")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("id").and_then(Value::as_str))
                        .unwrap_or("")
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !call_id.is_empty() {
                        if !item_id.is_empty() {
                            self.calls.insert(item_id.clone(), call_id.clone());
                        }
                        emit(StreamEvent::ToolCallStarted {
                            call_id: call_id.clone(),
                            name,
                        });
                        if let Some(arguments) = item.get("arguments").and_then(Value::as_str)
                            && !arguments.is_empty()
                        {
                            emit(StreamEvent::ToolCallArgsDelta {
                                call_id,
                                delta: arguments.to_string(),
                            });
                        }
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(delta) = json.get("delta").and_then(Value::as_str) {
                    let item_id = json.get("item_id").and_then(Value::as_str).unwrap_or("");
                    let call_id = self
                        .calls
                        .get(item_id)
                        .cloned()
                        .unwrap_or_else(|| item_id.to_string());
                    emit(StreamEvent::ToolCallArgsDelta {
                        call_id,
                        delta: delta.to_string(),
                    });
                }
            }
            "response.completed" | "response.done" => {
                if let Some(response) = json.get("response") {
                    emit(StreamEvent::Completed {
                        response: response.clone(),
                    });
                }
            }
            _ => {}
        }
        let _ = provider;
        Ok(())
    }
}

/// Send a streamed Responses request and invoke `on_event` as deltas arrive.
/// Returns the completed `response` object only after `response.completed`.
pub fn stream_response(
    provider: ProviderId,
    config: &RequestConfig,
    body: &Value,
    cancel: &CancelToken,
    on_event: &mut dyn FnMut(StreamEvent),
) -> Result<Value, ProviderError> {
    let body_bytes = serde_json::to_vec(body).map_err(|error| {
        ProviderError::new(
            ProviderErrorKind::Generic,
            format!("Couldn't encode the AI request ({error})."),
        )
    })?;
    let headers: Vec<(&str, &str)> = config
        .headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let status_cell = std::cell::Cell::new(0u32);
    let mut decoder = SseDecoder::new();
    let mut error_body = Vec::new();
    let mut completed: Option<Value> = None;
    let mut stream_error: Option<ProviderError> = None;

    let result = http::stream_request(
        "POST",
        &config.url,
        &headers,
        Some(&body_bytes),
        REQUEST_TIMEOUT,
        Some(cancel),
        &mut |status| {
            status_cell.set(status);
            Ok(())
        },
        &mut |chunk| {
            let status = status_cell.get();
            if !(200..300).contains(&status) {
                if error_body.len() < 256 * 1024 {
                    error_body.extend_from_slice(chunk);
                }
                return Ok(());
            }
            let mut feed_error: Option<ProviderError> = None;
            let mut stop = false;
            let decode_result = decoder.feed(chunk, provider, &mut |event| match event {
                StreamEvent::Completed { response } => {
                    // Verify the structure before accepting completion.
                    if response.is_object() {
                        completed = Some(response.clone());
                        on_event(StreamEvent::Completed { response });
                        stop = true;
                    } else {
                        feed_error = Some(ProviderError::new(
                            ProviderErrorKind::InvalidStream,
                            "The response stream ended with an invalid completion event.",
                        ));
                        stop = true;
                    }
                }
                other => on_event(other),
            });
            if let Err(error) = decode_result {
                stream_error = Some(error);
                return Err(STREAM_STOP.to_string());
            }
            if let Some(error) = feed_error {
                stream_error = Some(error);
                return Err(STREAM_STOP.to_string());
            }
            if stop {
                return Err(STREAM_STOP.to_string());
            }
            Ok(())
        },
    );

    let status = status_cell.get();
    if status != 0 && !(200..300).contains(&status) {
        return Err(parse_provider_error(
            provider,
            status as u16,
            &error_body,
            None,
        ));
    }
    if let Some(error) = stream_error {
        return Err(error);
    }
    if let Some(response) = completed {
        return Ok(response);
    }
    let was_cancelled = cancel.is_cancelled()
        || result
            .as_ref()
            .is_err_and(|error| error.contains("cancelled"));
    if was_cancelled {
        return Err(ProviderError::cancelled());
    }
    match result {
        Ok(_) => {
            // Flush a trailing event that lacked a final newline.
            let mut finish_error = None;
            let mut finish_completed = None;
            let finish = decoder.finish(provider, &mut |event| match event {
                StreamEvent::Completed { response } => {
                    finish_completed = Some(response.clone());
                    on_event(StreamEvent::Completed { response });
                }
                other => on_event(other),
            });
            if let Err(error) = finish {
                finish_error = Some(error);
            }
            if let Some(error) = finish_error {
                return Err(error);
            }
            if let Some(response) = finish_completed {
                return Ok(response);
            }
            if cancel.is_cancelled() {
                return Err(ProviderError::cancelled());
            }
            Err(ProviderError {
                kind: ProviderErrorKind::Incomplete,
                message: "The response ended before completion. You can keep the partial text or try again.".to_string(),
                code: None,
                retryable: true,
            })
        }
        Err(error) => {
            if error == STREAM_STOP {
                return Err(stream_error.unwrap_or_else(|| ProviderError {
                    kind: ProviderErrorKind::Incomplete,
                    message: "The response ended before completion. You can keep the partial text or try again.".to_string(),
                    code: None,
                    retryable: true,
                }));
            }
            Err(parse_provider_error(provider, 0, b"", None))
        }
    }
}

pub fn response_output_items(response: &Value) -> Vec<Value> {
    response
        .get("output")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub fn response_text(response: &Value) -> String {
    let mut text = String::new();
    for item in response
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if item.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        if let Some(content) = item.get("content").and_then(Value::as_array) {
            for part in content {
                match part.get("type").and_then(Value::as_str) {
                    Some("output_text") => {
                        if let Some(chunk) = part.get("text").and_then(Value::as_str) {
                            text.push_str(chunk);
                        }
                    }
                    Some("refusal") => {
                        if let Some(chunk) = part.get("refusal").and_then(Value::as_str) {
                            text.push_str(chunk);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    text
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCallRequest {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}

pub fn response_tool_calls(response: &Value) -> Vec<ToolCallRequest> {
    let mut calls = Vec::new();
    for item in response
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            continue;
        }
        let Some(call_id) = item.get("call_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let arguments = match item.get("arguments") {
            Some(Value::String(text)) => text.clone(),
            Some(other) => other.to_string(),
            None => "{}".to_string(),
        };
        calls.push(ToolCallRequest {
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments,
        });
    }
    calls
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::tools::tool_specs;

    fn sample_sse() -> String {
        let events = [
            json!({"type":"response.created","response":{"id":"resp_1","status":"in_progress","output":[]}}),
            json!({"type":"response.reasoning_summary_text.delta","delta":"Let me check page 4."}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"fc_1","type":"function_call","call_id":"call_1","name":"get_page_text","arguments":""}}),
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"{\"page\":"}),
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_1","delta":"4}"}),
            json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[
                {"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"Let me check page 4."}]},
                {"type":"function_call","id":"fc_1","call_id":"call_1","name":"get_page_text","arguments":"{\"page\":4}"}
            ],"usage":{"total_tokens":42}}}),
        ];
        events
            .iter()
            .map(|event| {
                format!(
                    "event: {}\ndata: {}\n\n",
                    event["type"].as_str().unwrap(),
                    event
                )
            })
            .collect()
    }

    #[test]
    fn decoder_emits_streaming_events_and_completion() {
        let text = sample_sse();
        let mut decoder = SseDecoder::new();
        let mut events = Vec::new();
        // Feed in awkward byte chunks to exercise partial lines.
        for chunk in text.as_bytes().chunks(7) {
            decoder
                .feed(chunk, ProviderId::ChatGpt, &mut |event| events.push(event))
                .unwrap();
        }
        decoder
            .finish(ProviderId::ChatGpt, &mut |event| events.push(event))
            .unwrap();
        assert!(events.iter().any(|event| matches!(event, StreamEvent::ReasoningDelta(delta) if delta == "Let me check page 4.")));
        assert!(events.iter().any(|event| matches!(event, StreamEvent::ToolCallStarted { call_id, name } if call_id == "call_1" && name == "get_page_text")));
        let args: String = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ToolCallArgsDelta { call_id, delta } if call_id == "call_1" => {
                    Some(delta.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(args, "{\"page\":4}");
        let response = events
            .iter()
            .find_map(|event| match event {
                StreamEvent::Completed { response } => Some(response),
                _ => None,
            })
            .expect("completed event");
        assert_eq!(response_text(response), "");
        assert_eq!(
            response["output"][0]["summary"][0]["text"],
            "Let me check page 4."
        );
        let calls = response_tool_calls(response);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id, "call_1");
        assert_eq!(calls[0].name, "get_page_text");
        assert_eq!(calls[0].arguments, "{\"page\":4}");
        assert_eq!(response["usage"]["total_tokens"], 42);
    }

    #[test]
    fn text_delta_and_output_text_extraction() {
        let events = [
            json!({"type":"response.output_text.delta","delta":"Hello "}),
            json!({"type":"response.output_text.delta","delta":"world"}),
            json!({"type":"response.completed","response":{"output":[
                {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Hello world"}]}
            ]}}),
        ];
        let mut decoder = SseDecoder::new();
        let mut out = Vec::new();
        for event in &events {
            decoder
                .feed(
                    format!("data: {event}\n\n").as_bytes(),
                    ProviderId::OpenCodeGo,
                    &mut |event| out.push(event),
                )
                .unwrap();
        }
        let text: String = out
            .iter()
            .filter_map(|event| match event {
                StreamEvent::TextDelta(delta) => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Hello world");
        let response = out
            .iter()
            .find_map(|event| match event {
                StreamEvent::Completed { response } => Some(response),
                _ => None,
            })
            .unwrap();
        assert_eq!(response_text(response), "Hello world");
    }

    #[test]
    fn request_bodies_differ_only_in_tool_placement() {
        let tools = tool_specs(true);
        let input = vec![user_input_item("Explain this", &[], &[])];
        let chatgpt = build_request_body(
            ProviderId::ChatGpt,
            "gpt-6.2-sol",
            "sys",
            input.clone(),
            &tools,
            None,
        );
        assert!(chatgpt.get("tools").is_none());
        assert!(chatgpt.get("reasoning").is_none());
        assert_eq!(chatgpt["store"], false);
        assert_eq!(chatgpt["stream"], true);
        let first = &chatgpt["input"][0];
        assert_eq!(first["type"], "additional_tools");
        assert_eq!(first["role"], "developer");
        assert_eq!(first["tools"].as_array().unwrap().len(), tools.len());
        assert_eq!(chatgpt["input"][1]["role"], "user");
        let go = build_request_body(
            ProviderId::OpenCodeGo,
            "gpt-6.2-sol",
            "sys",
            input.clone(),
            &tools,
            None,
        );
        assert_eq!(go["tools"].as_array().unwrap().len(), tools.len());
        assert_eq!(go["input"].as_array().unwrap().len(), 1);
        assert_eq!(go["store"], false);
        assert_eq!(go["stream"], true);
        assert!(go.get("reasoning").is_none());

        let chatgpt_high = build_request_body(
            ProviderId::ChatGpt,
            "gpt-6.2-sol",
            "sys",
            input.clone(),
            &tools,
            Some("high"),
        );
        assert_eq!(chatgpt_high["reasoning"]["effort"], "high");
        let go_max = build_request_body(
            ProviderId::OpenCodeGo,
            "deepseek-v4.1-flash",
            "sys",
            input.clone(),
            &tools,
            Some("max"),
        );
        assert_eq!(go_max["reasoning"]["effort"], "max");
        let blank = build_request_body(
            ProviderId::OpenCodeGo,
            "deepseek-v4.1-flash",
            "sys",
            input,
            &tools,
            Some(" "),
        );
        assert!(blank.get("reasoning").is_none());

        let text_only = tool_specs(false);
        assert!(
            text_only
                .iter()
                .all(|tool| tool.name != "render_page" && tool.name != "render_region")
        );
        assert!(tools.iter().any(|tool| tool.name == "render_page"));
        assert!(tools.iter().any(|tool| tool.name == "render_region"));
    }

    #[test]
    fn user_and_tool_output_items_encode_images() {
        let image = ImageAttachment::new("crop.png", "image/png", "iVBORw0KGgo=");
        let item = user_input_item("What is this?", std::slice::from_ref(&image), &[]);
        assert_eq!(item["content"][0]["type"], "input_text");
        assert_eq!(item["content"][1]["type"], "input_image");
        assert_eq!(
            item["content"][1]["image_url"],
            "data:image/png;base64,iVBORw0KGgo="
        );
        let parsed = ImageAttachment::from_data_url(
            "again.png",
            item["content"][1]["image_url"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(parsed.media_type, "image/png");
        assert_eq!(parsed.base64.as_ref(), "iVBORw0KGgo=");
        let result = ToolResultContent {
            text: "Page 2".to_string(),
            images: vec![image],
            is_error: false,
        };
        let output = function_call_output_item("call_1", &result);
        assert_eq!(output["type"], "function_call_output");
        assert_eq!(output["output"][0]["type"], "input_text");
        assert_eq!(output["output"][1]["type"], "input_image");
        let plain = function_call_output_item("call_2", &ToolResultContent::text("ok"));
        assert_eq!(plain["output"], "ok");
        let headers = request_config(ProviderId::OpenCodeGo, "oc_sk_x", None, "ses_123");
        assert_eq!(
            headers.url,
            format!("{}/openai/v1/responses", crate::ai::go_provider::base_url())
        );
        assert!(
            headers
                .headers
                .iter()
                .any(|(name, value)| name == "x-opencode-session" && value == "ses_123")
        );
        assert!(
            headers
                .headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "Bearer oc_sk_x")
        );
    }

    #[test]
    fn user_input_items_encode_text_files_images_and_headers() {
        let image = ImageAttachment::new("crop.png", "image/png", "iVBORw0KGgo=");
        let file = FileAttachment {
            name: "notes.md".to_string(),
            kind: "Text".to_string(),
            detail: "4 KB".to_string(),
            text: "# Notes\nLine two".into(),
        };
        let item = user_input_item(
            "Summarize this",
            std::slice::from_ref(&image),
            std::slice::from_ref(&file),
        );
        let content = item["content"].as_array().unwrap();
        assert_eq!(content.len(), 3);
        assert_eq!(content[0]["type"], "input_text");
        assert_eq!(content[0]["text"], "Summarize this");
        assert_eq!(content[1]["type"], "input_text");
        assert_eq!(
            content[1]["text"],
            "Attached file \"notes.md\" (Text · 4 KB):\n# Notes\nLine two"
        );
        assert_eq!(content[2]["type"], "input_image");
        let header = parse_file_attachment_header(content[1]["text"].as_str().unwrap()).unwrap();
        assert_eq!(header.name, "notes.md");
        assert_eq!(header.kind, "Text");
        assert_eq!(header.detail, "4 KB");
        assert!(
            parse_file_attachment_header("Attached file \"notes.md\" (Text · 4 KB):").is_none()
        );
        assert!(
            parse_file_attachment_header("Attached file \"notes.md\" (Text · 4 KB):\nbody")
                .is_some()
        );
        assert!(parse_file_attachment_header("Attached image").is_none());

        // Attachments alone are still a valid user turn.
        let only_file = user_input_item("", &[], std::slice::from_ref(&file));
        let content = only_file["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "input_text");

        // Text-only models keep file blocks and replace images with text.
        let turn = user_input_item(
            "q",
            std::slice::from_ref(&image),
            std::slice::from_ref(&file),
        );
        let prepared = prepare_input(std::slice::from_ref(&turn), false);
        let parts = prepared[0]["content"].as_array().unwrap();
        assert!(parts.iter().all(|part| part["type"] != "input_image"));
        assert!(parts.iter().any(|part| {
            part["type"] == "input_text"
                && part["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Attached file \"notes.md\" (Text · 4 KB):"))
        }));

        // Large file blocks count toward the budget and drop whole old turns.
        let mut history = Vec::new();
        for round in 0..3 {
            let attached = FileAttachment {
                name: format!("notes{round}.txt"),
                kind: "Text".to_string(),
                detail: "2 KB".to_string(),
                text: "filler words ".repeat(150).into(),
            };
            history.push(user_input_item(
                &format!("question {round}"),
                &[],
                std::slice::from_ref(&attached),
            ));
            history.push(json!({"role": "assistant", "content": "answer"}));
        }
        let prepared = prepare_input_with_budget(&history, true, 2600);
        assert!(
            prepared[0]["content"]
                .as_str()
                .is_some_and(|text| text.contains("omitted"))
        );
        let body = &prepared[1..];
        assert_eq!(body.len() % 2, 0);
        for chunk in body.chunks(2) {
            assert_eq!(chunk[0]["role"], "user");
            assert!(chunk[0]["content"].as_array().unwrap().iter().any(|part| {
                part["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Attached file \""))
            }));
            assert_eq!(chunk[1]["role"], "assistant");
        }
    }

    #[test]
    fn prepare_input_strips_local_turn_timing_items() {
        let history = vec![
            user_input_item("Question", &[], &[]),
            json!({"role": "assistant", "content": "Answer"}),
            turn_timing_item(7000),
            user_input_item("Follow-up", &[], &[]),
        ];
        let prepared = prepare_input(&history, true);
        assert_eq!(prepared.len(), 3);
        assert!(prepared.iter().all(|item| {
            item.get("type").and_then(Value::as_str) != Some(TURN_TIMING_ITEM_TYPE)
        }));
        assert_eq!(prepared[0]["role"], "user");
        assert_eq!(prepared[1]["content"], "Answer");
        assert_eq!(prepared[2]["role"], "user");
    }

    #[test]
    fn prepare_input_strips_workflow_markers_and_converts_hidden_prompts() {
        let history = vec![
            user_input_item("Explain page 2", &[], &[]),
            crate::ai::workflow::presentation_history_item(
                &crate::ai::workflow::PresentationDeck {
                    id: "deck-1".to_string(),
                    title: "Deck".to_string(),
                    document_path: "C:\\Books\\Bio.pdf".to_string(),
                    document_title: "Bio".to_string(),
                    slides: Vec::new(),
                    created_at: 1,
                },
            ),
            crate::ai::workflow::quiz_setup_history_item("quiz-1"),
            crate::ai::workflow::hidden_turn_history_item(),
            crate::ai::workflow::hidden_user_history_item("Generate the next question."),
            json!({
                "type": "function_call",
                "call_id": "call_q",
                "name": "quiz_ask_question",
                "arguments": "{}"
            }),
            json!({
                "type": "function_call_output",
                "call_id": "call_q",
                "output": "Question 1 is shown."
            }),
            json!({"role": "assistant", "content": "internal note"}),
            crate::ai::workflow::quiz_attempt_history_item("quiz-1", "attempt-1"),
            crate::ai::workflow::hidden_user_history_item("Grade the answer."),
            user_input_item("Next visible question", &[], &[]),
        ];
        let prepared = prepare_input(&history, true);
        assert!(
            prepared.iter().all(|item| {
                item.get("type")
                    .and_then(Value::as_str)
                    .is_none_or(|kind| !kind.starts_with("jpdf_"))
            }),
            "{prepared:?}"
        );
        let user_texts: Vec<&str> = prepared
            .iter()
            .filter(|item| item.get("role").and_then(Value::as_str) == Some("user"))
            .filter_map(|item| item.get("content").and_then(Value::as_str))
            .collect();
        assert_eq!(
            user_texts,
            vec![
                "Explain page 2",
                "Generate the next question.",
                "Grade the answer.",
                "Next visible question"
            ]
        );
        assert!(
            prepared
                .iter()
                .any(|item| item["output"] == "Question 1 is shown.")
        );
        assert!(
            prepared
                .iter()
                .any(|item| item["content"] == "internal note")
        );
    }

    #[test]
    fn prepare_input_keeps_history_when_latest_images_are_large() {
        let big = ImageAttachment::new("page.png", "image/png", "A".repeat(600_000));
        let history = vec![
            user_input_item("first question", &[], &[]),
            json!({"role": "assistant", "content": "first answer"}),
            user_input_item("second question", std::slice::from_ref(&big), &[]),
            function_call_output_item(
                "call_big",
                &ToolResultContent {
                    text: "Rendered page.".to_string(),
                    images: vec![big.clone()],
                    is_error: false,
                },
            ),
        ];
        let prepared = prepare_input(&history, true);
        assert_eq!(prepared.len(), history.len());
        assert_eq!(prepared[0]["content"], "first question");
        assert!(prepared.iter().all(|item| {
            item.get("content")
                .and_then(Value::as_str)
                .is_none_or(|text| !text.contains("omitted"))
        }));
        let has_image = |item: &Value| {
            item.get("content")
                .or_else(|| item.get("output"))
                .and_then(Value::as_array)
                .is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|part| part.get("type").and_then(Value::as_str) == Some("input_image"))
                })
        };
        assert!(has_image(&prepared[2]));
        assert!(has_image(&prepared[3]));
    }

    #[test]
    fn extract_dsml_tool_calls_recovers_deepseek_tool_markup() {
        let p = "<\u{ff5c}\u{ff5c}DSML\u{ff5c}\u{ff5c}";
        let c = "</\u{ff5c}\u{ff5c}DSML\u{ff5c}\u{ff5c}";
        let markup = format!(
            "{p} calls>\n{p} invoke name=\"get_page_text\">\n{p} parameter name=\"page\" string=\"false\">11{c} parameter>\n{c} invoke>\n{p} invoke name=\"render_page\">\n{p} parameter name=\"page\" string=\"false\">5{c} parameter>\n{p} parameter name=\"label\" string=\"true\">cover{c} parameter>\n{c} invoke>\n{c} calls>"
        );
        let (clean, calls) = extract_dsml_tool_calls(&format!("Before.\n{markup}\nAfter."));
        assert!(!clean.contains("DSML"));
        assert!(clean.contains("Before."));
        assert!(clean.contains("After."));
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "get_page_text");
        let args: Value = serde_json::from_str(&calls[0].arguments).unwrap();
        assert_eq!(args["page"], 11);
        assert_eq!(calls[1].name, "render_page");
        let args: Value = serde_json::from_str(&calls[1].arguments).unwrap();
        assert_eq!(args["page"], 5);
        assert_eq!(args["label"], "cover");

        let mut output_items = vec![json!({
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": format!("Checking pages.\n{markup}")}]
        })];
        let calls = extract_dsml_output_tool_calls(&mut output_items);
        assert_eq!(calls.len(), 2);
        assert_eq!(output_items.len(), 3);
        assert_eq!(output_items[0]["role"], "assistant");
        let text = output_items[0]["content"][0]["text"].as_str().unwrap();
        assert_eq!(text, "Checking pages.");
        assert_eq!(output_items[1]["type"], "function_call");
        assert_eq!(output_items[1]["name"], "get_page_text");
        assert_eq!(output_items[2]["type"], "function_call");
        assert_ne!(output_items[1]["call_id"], output_items[2]["call_id"]);
    }

    #[test]
    fn dsml_single_fullwidth_marker_is_extracted_and_stripped() {
        let p = "<\u{ff5c}DSML\u{ff5c}";
        let c = "</\u{ff5c}DSML\u{ff5c}";
        let markup = format!(
            "{p} calls>\n{p} invoke name=\"render_page\">\n{p} parameter name=\"page\" string=\"false\">36{c} parameter>\n{c} invoke>\n{p} invoke name=\"render_page\">\n{p} parameter name=\"page\" string=\"false\">37{c} parameter>\n{c} invoke>\n{c} calls>"
        );
        let (clean, calls) = extract_dsml_tool_calls(&format!("Before {markup} after"));
        assert!(!clean.contains("DSML"));
        assert!(!clean.contains('\u{ff5c}'));
        assert_eq!(clean, "Before  after");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "render_page");
        assert_eq!(
            serde_json::from_str::<Value>(&calls[0].arguments).unwrap()["page"],
            36
        );

        let stored = format!("Checking pages.\n{markup}");
        assert_eq!(strip_dsml_markup(&stored), "Checking pages.");
        let partial = "Checking <\u{ff5c}DSML\u{ff5c} inv";
        assert_eq!(strip_dsml_markup(partial), "Checking");
        let malformed = "Before <DSML calls>unfinished";
        let cleaned = strip_dsml_markup(malformed);
        assert!(!cleaned.contains("DSML"));
        assert!(cleaned.contains("Before"));
        let lowercase =
            "Oops <|dsml| calls>\n<|dsml| invoke name=\"x\"></|dsml| invoke>\n</|dsml| calls> ok";
        assert_eq!(strip_dsml_markup(lowercase), "Oops  ok");
        assert_eq!(
            strip_dsml_markup("Use <d> and <ds> tags"),
            "Use <d> and <ds> tags"
        );
    }

    #[test]
    fn maps_subscription_errors_to_recovery_kinds() {
        let usage = parse_provider_error(
            ProviderId::ChatGpt,
            429,
            br#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"limit"}}"#,
            None,
        );
        assert_eq!(usage.kind, ProviderErrorKind::UsageLimit);
        assert!(usage.message.contains("ChatGPT plan usage limit"));
        let ineligible = parse_provider_error(
            ProviderId::ChatGpt,
            403,
            br#"{"error":{"code":"subscription_sharing_user_not_eligible"}}"#,
            None,
        );
        assert_eq!(ineligible.kind, ProviderErrorKind::Ineligible);
        let unsupported = parse_provider_error(
            ProviderId::ChatGpt,
            400,
            br#"{"error":{"code":"subscription_sharing_unsupported_capability","param":"tools"}}"#,
            None,
        );
        assert_eq!(unsupported.kind, ProviderErrorKind::Unsupported);
        assert!(unsupported.message.contains("tools"));
        let detail = parse_provider_error(
            ProviderId::ChatGpt,
            503,
            br#"{"detail":"routing disabled"}"#,
            None,
        );
        assert_eq!(detail.kind, ProviderErrorKind::Server);
        assert!(detail.retryable);
        assert!(detail.message.contains("routing disabled"));
        let go_unauthorized = parse_provider_error(ProviderId::OpenCodeGo, 401, b"", None);
        assert_eq!(go_unauthorized.kind, ProviderErrorKind::Auth);
        assert!(go_unauthorized.message.contains("rejected the API key"));
        let go_rate = parse_provider_error(ProviderId::OpenCodeGo, 429, b"", None);
        assert_eq!(go_rate.kind, ProviderErrorKind::RateLimit);
        assert!(go_rate.retryable);
    }

    #[test]
    fn session_ids_are_stable_format() {
        let id = generate_session_id().unwrap();
        assert!(id.starts_with("ses_"));
        assert_eq!(id.len(), 36);
        assert_ne!(generate_session_id().unwrap(), id);
    }

    #[test]
    fn prepare_input_keeps_newest_images_and_replaces_older_ones() {
        let image = ImageAttachment::new("crop.png", "image/png", "AAAA");
        let mut history = Vec::new();
        for turn in 0..4 {
            history.push(user_input_item(
                &format!("question {turn}"),
                std::slice::from_ref(&image),
                &[],
            ));
            history.push(function_call_output_item(
                &format!("call_{turn}"),
                &ToolResultContent {
                    text: format!("page {turn}"),
                    images: vec![image.clone()],
                    is_error: false,
                },
            ));
        }
        let prepared = prepare_input(&history, true);
        assert_eq!(prepared.len(), history.len());
        // The newest two images survive (tool output of turn 3 and user turn 3);
        // earlier images became text placeholders.
        let has_image = |item: &Value| {
            item.get("content")
                .or_else(|| item.get("output"))
                .and_then(Value::as_array)
                .is_some_and(|parts| {
                    parts
                        .iter()
                        .any(|part| part.get("type").and_then(Value::as_str) == Some("input_image"))
                })
        };
        assert!(has_image(&prepared[6]));
        assert!(has_image(&prepared[7]));
        assert!(!has_image(&prepared[4]));
        assert!(!has_image(&prepared[5]));
        assert!(!has_image(&prepared[0]));

        let text_only = prepare_input(&history, false);
        assert!(text_only.iter().all(|item| !has_image(item)));
        let output = &text_only[1]["output"];
        assert!(output.as_array().is_some_and(|parts| {
            parts
                .iter()
                .all(|part| part.get("type").and_then(Value::as_str) == Some("input_text"))
        }));
    }

    #[test]
    fn model_budget_counts_schemas_and_compacts_old_results_within_a_turn() {
        let tools = tool_specs(true);
        let small = history_budget(Some(32_000), "Read the book", &tools);
        let large = history_budget(Some(128_000), "Read the book", &tools);
        assert!(small < history_budget(None, "", &tools));
        assert!(small < history_budget(Some(32_000), "", &[]));
        assert!(large > small && large <= MAX_INPUT_CHARS);
        let mut history = vec![user_input_item("Read pages 1–100", &[], &[])];
        for id in ["a", "b"] {
            let room = page_read_budget(&history, small);
            assert!(room > small / 2 && room < small);
            history.push(json!({"type":"function_call","name":"get_page_text","call_id":id,"arguments":"{}"}));
            history.push(function_call_output_item(
                id,
                &ToolResultContent::text(id.repeat(room)),
            ));
        }
        let input = prepare_input_with_budget(&history, true, small);
        assert!(input_size(&input) <= small);
        assert_eq!(input.len(), 5);
        assert_eq!(input[0], history[0]);
        assert_eq!(input[2]["call_id"], "a");
        assert_eq!(input[2]["output"], OMITTED_RESULT);
        assert_eq!(input[4], history[4]);
        assert_eq!(prepare_input_with_budget(&history, true, large), history);
    }

    #[test]
    fn prepare_input_trims_oldest_turns_without_splitting_tool_pairs() {
        let mut history = Vec::new();
        for turn in 0..6 {
            history.push(user_input_item(&format!("question {turn}"), &[], &[]));
            history.push(json!({
                "type": "function_call",
                "call_id": format!("call_{turn}"),
                "name": "get_page_text",
                "arguments": "{}"
            }));
            history.push(function_call_output_item(
                &format!("call_{turn}"),
                &ToolResultContent::text("x".repeat(2_000)),
            ));
        }
        let prepared = prepare_input_with_budget(&history, true, 12_000);
        assert_eq!(prepared[0]["role"], "user");
        assert!(prepared[0]["content"].as_str().unwrap().contains("omitted"));
        assert_eq!(prepared[1]["role"], "user");
        // Turns were dropped at user boundaries: every remaining function_call
        // still has its matching function_call_output right after it.
        let body = &prepared[1..];
        assert_eq!(body.len() % 3, 0);
        for chunk in body.chunks(3) {
            assert_eq!(chunk[0]["role"], "user");
            assert_eq!(chunk[1]["type"], "function_call");
            assert_eq!(chunk[2]["type"], "function_call_output");
            assert_eq!(chunk[1]["call_id"], chunk[2]["call_id"]);
        }
        assert!(body.len() < history.len());
        // The latest turn is always kept even when it alone exceeds the budget.
        let prepared = prepare_input_with_budget(&history, true, 10);
        assert_eq!(prepared[0]["role"], "user");
        assert!(prepared[0]["content"].as_str().unwrap().contains("omitted"));
        assert_eq!(prepared.len(), 4);
    }

    #[test]
    fn tool_errors_are_marked_in_history_outputs() {
        let output = function_call_output_item(
            "call_err",
            &ToolResultContent::error("Page 99 is out of range."),
        );
        assert_eq!(output["output"], "Error: Page 99 is out of range.");
    }

    #[test]
    fn prepare_input_strips_ai_image_markers() {
        let history = vec![
            user_input_item("Show page 2", &[], &[]),
            crate::ai::workflow::ai_image_history_item(
                "call_img",
                Some("A figure"),
                Some("Page 2"),
            ),
        ];
        let prepared = prepare_input(&history, true);
        assert_eq!(prepared.len(), 1);
        assert_eq!(prepared[0]["content"], "Show page 2");
        assert!(
            !prepared
                .iter()
                .any(|item| item["type"] == crate::ai::workflow::AI_IMAGE_ITEM_TYPE)
        );
    }
}
