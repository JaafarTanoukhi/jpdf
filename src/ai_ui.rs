//! Chat/UI helpers for the AI tab: history parsing into renderable entries,
//! lightweight Markdown rendering and image thumbnail caching.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontId, RichText, Sense, TextFormat, TextureHandle,
    TextureOptions, Ui, pos2, vec2,
};
use serde_json::Value;

use crate::ai::responses::{FileAttachmentHeader, ImageAttachment, parse_file_attachment_header};
use crate::ai::workflow::{
    AI_IMAGE_ITEM_TYPE, HIDDEN_TURN_ITEM_TYPE, HIDDEN_USER_ITEM_TYPE, PRESENTATION_ITEM_TYPE,
    PresentationDeck, QUIZ_ATTEMPT_ITEM_TYPE, QUIZ_SETUP_ITEM_TYPE, STEER_USER_ITEM_TYPE,
};
use crate::find::byte_matches;
use crate::icons::{Icon, paint_icon};
use crate::theme::{self, Palette, fonts};
use crate::widgets::paint_truncated;

#[derive(Clone, Debug)]
pub enum ChatEntry {
    User {
        text: String,
        images: Vec<ImageAttachment>,
        files: Vec<FileAttachmentHeader>,
    },
    Assistant {
        text: String,
        reasoning: String,
        /// Wall-clock time for the completed assistant turn, when recorded.
        duration_ms: Option<u64>,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
        output_text: Option<String>,
        output_images: usize,
        is_error: bool,
    },
    /// A completed `@presentation` deck, played from its card in the chat.
    Presentation(Arc<PresentationDeck>),
    /// A `@quiz` setup card with its permanent Start quiz button.
    QuizSetup { quiz_id: String },
    /// One saved `@quiz` attempt (live or finished).
    QuizAttempt { quiz_id: String, attempt_id: String },
    /// An image shown by the assistant through a visual tool.
    Image {
        image: ImageAttachment,
        caption: Option<String>,
        source: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub struct LiveTool {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug)]
pub struct LiveTurn {
    pub turn_id: u64,
    pub started_at: Instant,
    pub text: String,
    pub reasoning: String,
    pub tools: Vec<LiveTool>,
}

impl LiveTurn {
    pub fn new(turn_id: u64) -> Self {
        Self {
            turn_id,
            started_at: Instant::now(),
            text: String::new(),
            reasoning: String::new(),
            tools: Vec::new(),
        }
    }
}

/// Human-readable elapsed time for the Working/Worked header (minimum 1s).
pub fn format_elapsed_ms(ms: u64) -> String {
    let secs = (ms / 1000).max(1);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    }
}

pub fn text_from_content(content: &Value) -> (String, Vec<ImageAttachment>) {
    let (text, images) = content_parts(content);
    (text, materialize_images(images))
}

fn materialize_images(images: Vec<(&str, &str)>) -> Vec<ImageAttachment> {
    images
        .into_iter()
        .map(|(mime, data)| ImageAttachment::new("Image", mime, data))
        .collect()
}

// Tool rows need only the count. Borrow payloads so parsing history doesn't
// copy and rehash every previous page render that never appears in the UI.
fn content_parts(content: &Value) -> (String, Vec<(&str, &str)>) {
    match content {
        Value::String(text) => (text.clone(), Vec::new()),
        Value::Array(parts) => {
            let mut texts = Vec::new();
            let mut images = Vec::new();
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("input_text") | Some("output_text") | Some("text") => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            texts.push(text);
                        }
                    }
                    Some("input_image") => {
                        if let Some(url) = part.get("image_url").and_then(Value::as_str)
                            && let Some(image) = ImageAttachment::data_url_parts(url)
                        {
                            images.push(image);
                        }
                    }
                    Some("refusal") => {
                        if let Some(text) = part.get("refusal").and_then(Value::as_str) {
                            texts.push(text);
                        }
                    }
                    _ => {}
                }
            }
            (texts.join("\n"), images)
        }
        _ => (String::new(), Vec::new()),
    }
}

/// Split a persisted user content array into the question text, image
/// attachments and file attachment chips. Attached-file `input_text` blocks
/// keep their header for the chip and never dump file contents into the chat.
pub fn user_content_from_content(
    content: &Value,
) -> (String, Vec<ImageAttachment>, Vec<FileAttachmentHeader>) {
    match content {
        Value::String(text) => (text.clone(), Vec::new(), Vec::new()),
        Value::Array(parts) => {
            let mut texts = Vec::new();
            let mut images = Vec::new();
            let mut files = Vec::new();
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("input_text") | Some("output_text") | Some("text") => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            if let Some(header) = parse_file_attachment_header(text) {
                                files.push(header);
                            } else {
                                texts.push(text.to_string());
                            }
                        }
                    }
                    Some("input_image") => {
                        if let Some(url) = part.get("image_url").and_then(Value::as_str)
                            && let Some(image) =
                                ImageAttachment::from_data_url("Attached image", url)
                        {
                            images.push(image);
                        }
                    }
                    Some("refusal") => {
                        if let Some(text) = part.get("refusal").and_then(Value::as_str) {
                            texts.push(text.to_string());
                        }
                    }
                    _ => {}
                }
            }
            (texts.join("\n"), images, files)
        }
        _ => (String::new(), Vec::new(), Vec::new()),
    }
}

/// Turn persisted Responses input items into the chat transcript shown in the
/// AI tab.
pub fn parse_history(history: &[Value]) -> Vec<ChatEntry> {
    let mut entries: Vec<ChatEntry> = Vec::new();
    let mut assistant_run: Option<(String, String)> = None;
    let mut tool_index: HashMap<String, usize> = HashMap::new();
    let mut last_assistant_index: Option<usize> = None;
    let mut hidden_turn = false;
    let mut turn_entry_start = 0usize;
    let mut steer_insert_index = 0usize;
    let mut pending_steer_user = false;
    let visual_calls: HashSet<&str> = history
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some(AI_IMAGE_ITEM_TYPE))
        .filter_map(|item| item.get("call_id").and_then(Value::as_str))
        .collect();
    let mut visual_images: HashMap<String, Vec<ImageAttachment>> = HashMap::new();

    fn suppress_workflow_prose(entries: &mut [ChatEntry]) {
        for entry in entries {
            if let ChatEntry::Assistant {
                text,
                reasoning,
                duration_ms,
            } = entry
            {
                text.clear();
                if reasoning.trim().is_empty() {
                    *duration_ms = None;
                }
            }
        }
    }

    let flush_assistant = |entries: &mut Vec<ChatEntry>,
                           run: &mut Option<(String, String)>,
                           last_assistant_index: &mut Option<usize>| {
        if let Some((reasoning, text)) = run.take()
            && (!reasoning.trim().is_empty() || !text.trim().is_empty())
        {
            entries.push(ChatEntry::Assistant {
                text,
                reasoning,
                duration_ms: None,
            });
            *last_assistant_index = Some(entries.len() - 1);
        }
    };

    for item in history {
        let item_type = item.get("type").and_then(Value::as_str);
        if item_type == Some(HIDDEN_TURN_ITEM_TYPE) {
            flush_assistant(&mut entries, &mut assistant_run, &mut last_assistant_index);
            last_assistant_index = None;
            hidden_turn = true;
            continue;
        }
        if item_type == Some(HIDDEN_USER_ITEM_TYPE) {
            continue;
        }
        if item_type == Some(STEER_USER_ITEM_TYPE) {
            pending_steer_user = true;
            continue;
        }
        if item_type == Some(PRESENTATION_ITEM_TYPE) {
            flush_assistant(&mut entries, &mut assistant_run, &mut last_assistant_index);
            suppress_workflow_prose(&mut entries[turn_entry_start..]);
            last_assistant_index = None;
            hidden_turn = false;
            if let Some(deck) = item
                .get("deck")
                .and_then(|value| serde_json::from_value::<PresentationDeck>(value.clone()).ok())
            {
                entries.push(ChatEntry::Presentation(Arc::new(deck)));
            }
            continue;
        }
        if item_type == Some(QUIZ_SETUP_ITEM_TYPE) {
            flush_assistant(&mut entries, &mut assistant_run, &mut last_assistant_index);
            suppress_workflow_prose(&mut entries[turn_entry_start..]);
            last_assistant_index = None;
            hidden_turn = false;
            if let Some(quiz_id) = item.get("quiz_id").and_then(Value::as_str) {
                entries.push(ChatEntry::QuizSetup {
                    quiz_id: quiz_id.to_string(),
                });
            }
            continue;
        }
        if item_type == Some(QUIZ_ATTEMPT_ITEM_TYPE) {
            flush_assistant(&mut entries, &mut assistant_run, &mut last_assistant_index);
            last_assistant_index = None;
            hidden_turn = false;
            if let (Some(quiz_id), Some(attempt_id)) = (
                item.get("quiz_id").and_then(Value::as_str),
                item.get("attempt_id").and_then(Value::as_str),
            ) {
                entries.push(ChatEntry::QuizAttempt {
                    quiz_id: quiz_id.to_string(),
                    attempt_id: attempt_id.to_string(),
                });
            }
            continue;
        }
        if hidden_turn {
            if item.get("role").and_then(Value::as_str) == Some("user") {
                hidden_turn = false;
            } else {
                continue;
            }
        }
        if item_type == Some(AI_IMAGE_ITEM_TYPE) {
            if let Some(call_id) = item.get("call_id").and_then(Value::as_str)
                && let Some(images) = visual_images.remove(call_id)
            {
                let caption = item
                    .get("caption")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let source = item
                    .get("source")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                for image in images {
                    entries.push(ChatEntry::Image {
                        image,
                        caption: caption.clone(),
                        source: source.clone(),
                    });
                }
            }
            continue;
        }
        if item_type == Some("additional_tools") {
            continue;
        }
        if item_type == Some(crate::ai::responses::TURN_TIMING_ITEM_TYPE) {
            flush_assistant(&mut entries, &mut assistant_run, &mut last_assistant_index);
            if let (Some(duration_ms), Some(index)) = (
                item.get("duration_ms").and_then(Value::as_u64),
                last_assistant_index,
            ) && let Some(ChatEntry::Assistant {
                duration_ms: slot, ..
            }) = entries.get_mut(index)
            {
                *slot = Some(duration_ms);
            }
            continue;
        }
        if item_type == Some("reasoning") {
            let mut chunks = Vec::new();
            for field in ["summary", "content"] {
                if let Some(parts) = item.get(field).and_then(Value::as_array) {
                    for part in parts {
                        if let Some(text) = part.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            chunks.push(text.to_string());
                        }
                    }
                }
            }
            let reasoning = chunks.join("\n");
            let reasoning = crate::ai::responses::strip_dsml_markup(&reasoning);
            if reasoning.trim().is_empty() {
                continue;
            }
            if let Some((existing, _)) = assistant_run.as_mut() {
                if !existing.is_empty() {
                    existing.push_str("\n\n");
                }
                existing.push_str(&reasoning);
            } else {
                assistant_run = Some((reasoning, String::new()));
            }
            continue;
        }
        if item_type == Some("message")
            || item.get("role").and_then(Value::as_str) == Some("assistant")
        {
            if item.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let (text, _) = content_parts(item.get("content").unwrap_or(&Value::Null));
            let text = crate::ai::responses::strip_dsml_markup(&text);
            if text.trim().is_empty() {
                continue;
            }
            if let Some((_, existing_text)) = assistant_run.as_mut() {
                if !existing_text.is_empty() {
                    existing_text.push_str("\n\n");
                }
                existing_text.push_str(&text);
            } else {
                assistant_run = Some((String::new(), text));
            }
            continue;
        }
        if item_type == Some("function_call") {
            flush_assistant(&mut entries, &mut assistant_run, &mut last_assistant_index);
            let call_id = item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            if name == crate::ai::tools::TITLE_TOOL_NAME || crate::ai::tools::is_hidden_tool(&name)
            {
                continue;
            }
            let arguments = match item.get("arguments") {
                Some(Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            };
            tool_index.insert(call_id.clone(), entries.len());
            entries.push(ChatEntry::ToolCall {
                call_id,
                name,
                arguments,
                output_text: None,
                output_images: 0,
                is_error: false,
            });
            continue;
        }
        if item_type == Some("function_call_output") {
            let call_id = item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let (text, images) = content_parts(item.get("output").unwrap_or(&Value::Null));
            let image_count = images.len();
            if visual_calls.contains(call_id.as_str()) && !images.is_empty() {
                visual_images.insert(call_id.clone(), materialize_images(images));
            }
            let is_error = text.starts_with("Error:");
            let text = if is_error {
                text.strip_prefix("Error: ").unwrap_or(&text).to_string()
            } else {
                text
            };
            if let Some(index) = tool_index.get(&call_id).copied()
                && let Some(ChatEntry::ToolCall {
                    output_text,
                    output_images,
                    is_error: entry_error,
                    ..
                }) = entries.get_mut(index)
            {
                *output_text = Some(text);
                *output_images = image_count;
                *entry_error = is_error;
            }
            continue;
        }
        match item.get("role").and_then(Value::as_str) {
            Some("user") => {
                flush_assistant(&mut entries, &mut assistant_run, &mut last_assistant_index);
                let steer_user = std::mem::take(&mut pending_steer_user);
                if !steer_user {
                    last_assistant_index = None;
                }
                let (text, images, files) =
                    user_content_from_content(item.get("content").unwrap_or(&Value::Null));
                if !text.trim().is_empty() || !images.is_empty() || !files.is_empty() {
                    let user = ChatEntry::User {
                        text,
                        images,
                        files,
                    };
                    if steer_user {
                        let insert_at = steer_insert_index.min(entries.len());
                        entries.insert(insert_at, user);
                        for index in tool_index.values_mut() {
                            if *index >= insert_at {
                                *index += 1;
                            }
                        }
                        if let Some(last) = last_assistant_index
                            && last >= insert_at
                        {
                            last_assistant_index = Some(last + 1);
                        }
                        steer_insert_index = insert_at + 1;
                    } else {
                        entries.push(user);
                        steer_insert_index = entries.len();
                        turn_entry_start = entries.len();
                    }
                }
            }
            Some("assistant") => {
                let (text, _) = content_parts(item.get("content").unwrap_or(&Value::Null));
                let text = crate::ai::responses::strip_dsml_markup(&text);
                if !text.trim().is_empty() {
                    if let Some((_, existing_text)) = assistant_run.as_mut() {
                        if !existing_text.is_empty() {
                            existing_text.push_str("\n\n");
                        }
                        existing_text.push_str(&text);
                    } else {
                        assistant_run = Some((String::new(), text));
                    }
                }
            }
            _ => {}
        }
    }
    flush_assistant(&mut entries, &mut assistant_run, &mut last_assistant_index);
    entries
}

pub fn image_hash(image: &ImageAttachment) -> u64 {
    image.hash
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum ImageKey {
    Thumbnail(u64),
    Lightbox(u64),
}

struct DecodedImage {
    source: [usize; 2],
    pixels: egui::ColorImage,
}

/// Bounded LRU shared by thumbnails and the larger, on-demand lightbox.
/// Up to two workers decode and downsample before the UI uploads textures.
#[derive(Default)]
pub struct ImageTextureCache {
    entries: HashMap<ImageKey, (Option<TextureHandle>, usize)>,
    order: VecDeque<ImageKey>,
    pending: HashSet<ImageKey>,
    queue: VecDeque<(ImageKey, ImageAttachment)>,
    receivers: Vec<(ImageKey, Receiver<Option<DecodedImage>>)>,
    byte_total: usize,
    sizes: HashMap<u64, [usize; 2]>,
    wanted: HashMap<ImageKey, u64>,
    frame: u64,
}

const MAX_CACHED_AI_IMAGES: usize = 24;
/// GPU/RAM budget for cached decoded image textures (RGBA8 bytes).
const MAX_CACHED_AI_IMAGE_BYTES: usize = 128 * 1024 * 1024;
const MAX_AI_IMAGE_DECODERS: usize = 2;
const THUMBNAIL_SIDE: usize = 1024;
const LIGHTBOX_SIDE: usize = 4096;

impl ImageTextureCache {
    fn touch(&mut self, key: ImageKey) {
        if let Some(index) = self.order.iter().position(|entry| *entry == key) {
            self.order.remove(index);
        }
        self.order.push_back(key);
    }

    fn get(&mut self, key: ImageKey) -> Option<Option<TextureHandle>> {
        let entry = self.entries.get(&key).map(|(handle, _)| handle.clone())?;
        self.touch(key);
        Some(entry)
    }

    fn insert(&mut self, key: ImageKey, handle: Option<TextureHandle>) {
        let bytes = handle.as_ref().map_or(0, |texture| {
            let [width, height] = texture.resolution();
            width.saturating_mul(height).saturating_mul(4)
        });
        if let Some((_, old_bytes)) = self.entries.insert(key, (handle, bytes)) {
            self.byte_total = self.byte_total.saturating_sub(old_bytes);
        }
        self.byte_total = self.byte_total.saturating_add(bytes);
        self.touch(key);
        while self.entries.len() > MAX_CACHED_AI_IMAGES
            || (self.byte_total > MAX_CACHED_AI_IMAGE_BYTES && self.entries.len() > 1)
        {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some((_, evicted_bytes)) = self.entries.remove(&oldest) {
                self.byte_total = self.byte_total.saturating_sub(evicted_bytes);
            }
        }
    }

    fn still_wanted(&self, key: ImageKey) -> bool {
        self.wanted
            .get(&key)
            .is_some_and(|frame| self.frame.saturating_sub(*frame) <= 2)
    }

    fn start_queued(&mut self, ctx: &egui::Context) {
        while self.receivers.len() < MAX_AI_IMAGE_DECODERS {
            let Some((key, image)) = self.queue.pop_front() else {
                break;
            };
            if !self.still_wanted(key) {
                self.pending.remove(&key);
                continue;
            }
            let (tx, rx) = mpsc::channel();
            let wake = ctx.clone();
            let side = match key {
                ImageKey::Thumbnail(_) => THUMBNAIL_SIDE,
                ImageKey::Lightbox(_) => LIGHTBOX_SIDE,
            }
            .min(ctx.input(|input| input.max_texture_side));
            match std::thread::Builder::new()
                .name("jpdf-ai-image".to_string())
                .spawn(move || {
                    let _ = tx.send(decode_image(&image, side as u32));
                    wake.request_repaint();
                }) {
                Ok(_) => self.receivers.push((key, rx)),
                Err(_) => {
                    self.pending.remove(&key);
                    self.insert(key, None);
                }
            }
        }
    }

    /// Advance one UI frame and upload finished visible decodes.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.frame = self.frame.wrapping_add(1);
        let mut dropped = Vec::new();
        let frame = self.frame;
        self.queue.retain(|(key, _)| {
            let keep = self
                .wanted
                .get(key)
                .is_some_and(|last| frame.saturating_sub(*last) <= 2);
            if !keep {
                dropped.push(*key);
            }
            keep
        });
        for key in dropped {
            self.pending.remove(&key);
        }
        self.wanted
            .retain(|_, last| frame.saturating_sub(*last) <= 2);
        // Release the large texture after the lightbox closes.
        self.order.retain(|key| {
            if matches!(key, ImageKey::Lightbox(_)) && !self.wanted.contains_key(key) {
                if let Some((_, bytes)) = self.entries.remove(key) {
                    self.byte_total -= bytes;
                }
                return false;
            }
            true
        });
        self.poll_completions(ctx);
    }

    fn poll_completions(&mut self, ctx: &egui::Context) {
        let mut index = 0;
        while index < self.receivers.len() {
            let state = match self.receivers[index].1.try_recv() {
                Ok(value) => Some(value),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
            };
            let Some(decoded) = state else {
                index += 1;
                continue;
            };
            let (key, _) = self.receivers.swap_remove(index);
            self.pending.remove(&key);
            if self.still_wanted(key) {
                let handle = decoded.map(|image| {
                    if let ImageKey::Thumbnail(hash) = key {
                        // Keep geometry longer than textures, but not forever.
                        if self.sizes.len() >= 4096 {
                            self.sizes.retain(|hash, _| {
                                self.entries.contains_key(&ImageKey::Thumbnail(*hash))
                            });
                        }
                        self.sizes.insert(hash, image.source);
                    }
                    ctx.load_texture(
                        format!("jpdf-ai-{key:?}"),
                        image.pixels,
                        TextureOptions::LINEAR,
                    )
                });
                self.insert(key, handle);
            }
            self.start_queued(ctx);
        }
    }
}

fn decode_image(image: &ImageAttachment, side: u32) -> Option<DecodedImage> {
    use image::ImageDecoder;

    // Check the encoded size first, before allocating up to 48 MiB of bytes.
    if image.base64.len() > 64 * 1024 * 1024 || side == 0 {
        return None;
    }
    let bytes = crate::ai::util::base64_decode(&image.base64).ok()?;
    let format = image::guess_format(&bytes).ok()?;
    if !matches!(
        format,
        image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || u64::from(width) * u64::from(height) > crate::ai::web_image::MAX_WEB_IMAGE_PIXELS
    {
        return None;
    }
    // Match ImageReader::decode's buffer reservation after checking the header.
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    if width.max(height) > side {
        decoded = decoded.thumbnail(side, side);
    }
    let rgba = decoded.into_rgba8();
    Some(DecodedImage {
        source: [width as usize, height as usize],
        pixels: egui::ColorImage::from_rgba_unmultiplied(
            [rgba.width() as usize, rgba.height() as usize],
            rgba.as_raw(),
        ),
    })
}

pub fn image_pending(cache: &ImageTextureCache, image: &ImageAttachment) -> bool {
    cache.pending.contains(&ImageKey::Lightbox(image.hash))
}

pub fn image_texture(
    ctx: &egui::Context,
    cache: &mut ImageTextureCache,
    image: &ImageAttachment,
) -> Option<TextureHandle> {
    let preview = cache.get(ImageKey::Thumbnail(image.hash)).flatten();
    if let Some(texture) = &preview
        && cache.sizes.get(&image.hash) == Some(&texture.resolution())
    {
        return preview;
    }
    // Keep the modal interactive during the larger decode.
    request_texture(ctx, cache, image, ImageKey::Lightbox(image.hash)).or(preview)
}

fn request_texture(
    ctx: &egui::Context,
    cache: &mut ImageTextureCache,
    image: &ImageAttachment,
    key: ImageKey,
) -> Option<TextureHandle> {
    cache.poll_completions(ctx);
    cache.wanted.insert(key, cache.frame);
    if let Some(entry) = cache.get(key) {
        return entry;
    }
    if cache.pending.insert(key) {
        cache.queue.push_back((key, image.clone()));
        cache.start_queued(ctx);
    }
    ctx.request_repaint_after(Duration::from_millis(30));
    None
}

fn thumbnail_display_size(source: [usize; 2], max_width: f32, max_height: f32) -> egui::Vec2 {
    let size = egui::vec2(source[0].max(1) as f32, source[1].max(1) as f32);
    let scale = (max_width / size.x)
        .min(max_height / size.y)
        .clamp(0.0, 1.0);
    size * scale
}

pub fn paint_image_thumbnail(
    ui: &mut Ui,
    ctx: &egui::Context,
    cache: &mut ImageTextureCache,
    image: &ImageAttachment,
    max_width: f32,
    max_height: f32,
) -> bool {
    // Reserve the thumbnail's box even before decoding so offscreen images
    // keep stable scroll geometry without requesting textures.
    let known = cache.sizes.get(&image.hash).copied();
    let source = known.unwrap_or([1200, 900]);
    let display = thumbnail_display_size(source, max_width, max_height);
    let (rect, _) = ui.allocate_exact_size(display, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return false;
    }
    if let Some(texture) = request_texture(ctx, cache, image, ImageKey::Thumbnail(image.hash)) {
        let response = ui.put(
            rect,
            egui::Image::new(egui::load::SizedTexture::new(texture.id(), rect.size()))
                .corner_radius(2.0)
                .sense(Sense::click()),
        );
        response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("View image")
            .clicked()
    } else {
        let pal = theme::active_palette(ctx);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(2), pal.surface_alt);
        let label = format!("{} · {}", image.name, format_bytes(image.approx_bytes()));
        let galley = painter.layout(
            label,
            theme::fonts::ui(11.5),
            pal.muted,
            (rect.width() - 16.0).max(1.0),
        );
        painter.galley(rect.center() - galley.size() * 0.5, galley, pal.muted);
        false
    }
}

fn format_bytes(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes / 1024).max(1))
    } else {
        format!("{bytes} B")
    }
}

// ---------------------------------------------------------------------------
// Minimal Markdown rendering
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// LaTeX math rendering (dependency-free)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MathScript {
    Super,
    Sub,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct MathRun {
    text: String,
    bold: bool,
    italic: bool,
    mono: bool,
    big: bool,
    script: Option<MathScript>,
}

impl MathRun {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AtomKind {
    Operand,
    Function,
    Prefix,
    Open,
    Close,
    Operator,
    Punct,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SymKind {
    Operand,
    Function,
    Prefix,
    Open,
    Close,
    Operator,
    Punct,
    Sign,
}

#[derive(Clone, Copy, Debug)]
struct SymbolDef {
    text: &'static str,
    mono: bool,
    bold: bool,
    italic: bool,
    big: bool,
    kind: SymKind,
}

impl SymbolDef {
    const fn new(text: &'static str, mono: bool, kind: SymKind) -> Self {
        Self {
            text,
            mono,
            bold: false,
            italic: false,
            big: false,
            kind,
        }
    }

    const fn op(text: &'static str) -> Self {
        Self::new(text, false, SymKind::Operator)
    }

    const fn op_mono(text: &'static str) -> Self {
        Self::new(text, true, SymKind::Operator)
    }

    const fn operand(text: &'static str) -> Self {
        Self::new(text, false, SymKind::Operand)
    }

    const fn operand_mono(text: &'static str) -> Self {
        Self::new(text, true, SymKind::Operand)
    }

    const fn func(text: &'static str) -> Self {
        Self::new(text, false, SymKind::Function)
    }

    const fn prefix(text: &'static str) -> Self {
        Self::new(text, false, SymKind::Prefix)
    }

    const fn prefix_mono(text: &'static str) -> Self {
        Self::new(text, true, SymKind::Prefix)
    }

    const fn punct(text: &'static str) -> Self {
        Self::new(text, false, SymKind::Punct)
    }

    const fn sign(text: &'static str, mono: bool) -> Self {
        Self::new(text, mono, SymKind::Sign)
    }

    const fn bold(text: &'static str) -> Self {
        Self::new(text, false, SymKind::Operand)
    }

    const fn big_op(text: &'static str, mono: bool) -> Self {
        Self {
            text,
            mono,
            bold: false,
            italic: false,
            big: true,
            kind: SymKind::Operator,
        }
    }

    const fn styled(
        text: &'static str,
        mono: bool,
        bold: bool,
        italic: bool,
        kind: SymKind,
    ) -> Self {
        Self {
            text,
            mono,
            bold,
            italic,
            big: false,
            kind,
        }
    }
}

/// Symbols that Source Sans 3 and Ubuntu-Light lack but the bundled/shortcut
/// monospace stack (Consolas, Hack) covers. Everything else is chosen from
/// glyphs the UI sans stack actually contains.
const MONO_CHARS: &str = "∪∈∉∋∌∅⊆⊂⊇⊃⊊⊋⊄⊅⊈⊉↦∧∨∓∘⋯∐∬∭∇⊕⊗⊙∠∴∵∼≃≅∝≢≦≧≨≩≺≻≼≽⊀⊁⋃⋂⋄⋅⋆⊤⟂⊎⊍⊏⊐⊑⊒∸∹∺∻∗↚↛≄≇≮≯≰≱≁≉≲≳≴≵≶≷≸≹≔≕≖≗≘≙≚≛≜≝≞≟≭⇔⊔⊓⌊⌋⌈⌉";

fn char_needs_mono(ch: char) -> bool {
    MONO_CHARS.contains(ch)
}

fn command_symbol(name: &str) -> Option<SymbolDef> {
    Some(match name {
        // Misc symbols commonly emitted in explanations.
        "therefore" => SymbolDef::op_mono("\u{2234}"),
        "because" => SymbolDef::op_mono("\u{2235}"),
        // Greek
        "alpha" => SymbolDef::operand("α"),
        "beta" => SymbolDef::operand("β"),
        "gamma" => SymbolDef::operand("γ"),
        "delta" => SymbolDef::operand("δ"),
        "epsilon" | "varepsilon" => SymbolDef::operand("ε"),
        "zeta" => SymbolDef::operand("ζ"),
        "eta" => SymbolDef::operand("η"),
        "theta" => SymbolDef::operand("θ"),
        "vartheta" => SymbolDef::operand("ϑ"),
        "iota" => SymbolDef::operand("ι"),
        "kappa" | "varkappa" => SymbolDef::operand("κ"),
        "lambda" => SymbolDef::operand("λ"),
        "mu" => SymbolDef::operand("μ"),
        "nu" => SymbolDef::operand("ν"),
        "xi" => SymbolDef::operand("ξ"),
        "omicron" => SymbolDef::operand("ο"),
        "pi" | "varpi" => SymbolDef::operand("π"),
        "rho" | "varrho" => SymbolDef::operand("ρ"),
        "sigma" => SymbolDef::operand("σ"),
        "varsigma" => SymbolDef::operand("ς"),
        "tau" => SymbolDef::operand("τ"),
        "upsilon" => SymbolDef::operand("υ"),
        "phi" | "varphi" => SymbolDef::operand("φ"),
        "chi" => SymbolDef::operand("χ"),
        "psi" => SymbolDef::operand("ψ"),
        "omega" => SymbolDef::operand("ω"),
        "Gamma" | "varGamma" => SymbolDef::operand("Γ"),
        "Delta" | "varDelta" => SymbolDef::operand("Δ"),
        "Theta" | "varTheta" => SymbolDef::operand("Θ"),
        "Lambda" | "varLambda" => SymbolDef::operand("Λ"),
        "Xi" | "varXi" => SymbolDef::operand("Ξ"),
        "Pi" | "varPi" => SymbolDef::operand("Π"),
        "Sigma" | "varSigma" => SymbolDef::operand("Σ"),
        "Upsilon" | "varUpsilon" => SymbolDef::operand("Υ"),
        "Phi" | "varPhi" => SymbolDef::operand("Φ"),
        "Psi" | "varPsi" => SymbolDef::operand("Ψ"),
        "Omega" | "varOmega" => SymbolDef::operand("Ω"),
        // Sets and logic
        "setminus" | "smallsetminus" => SymbolDef::op("\\"),
        "cup" => SymbolDef::op_mono("∪"),
        "cap" => SymbolDef::op("∩"),
        "bigcup" => SymbolDef::big_op("⋃", true),
        "bigcap" => SymbolDef::big_op("⋂", true),
        "bigsqcup" => SymbolDef::big_op("⊔", true),
        "biguplus" => SymbolDef::big_op("⊎", true),
        "bigvee" => SymbolDef::big_op("∨", true),
        "bigwedge" => SymbolDef::big_op("∧", true),
        "bigoplus" => SymbolDef::big_op("⊕", true),
        "bigotimes" => SymbolDef::big_op("⊗", true),
        "bigodot" => SymbolDef::big_op("⊙", true),
        "sum" => SymbolDef::big_op("∑", false),
        "prod" => SymbolDef::big_op("∏", false),
        "coprod" => SymbolDef::big_op("∐", true),
        "int" | "oint" | "oiint" => SymbolDef::big_op("∫", false),
        "iint" => SymbolDef::big_op("∬", true),
        "iiint" => SymbolDef::big_op("∭", true),
        "in" => SymbolDef::op_mono("∈"),
        "notin" => SymbolDef::op_mono("∉"),
        "ni" | "owns" => SymbolDef::op_mono("∋"),
        "subset" => SymbolDef::op_mono("⊂"),
        "supset" => SymbolDef::op_mono("⊃"),
        "subseteq" => SymbolDef::op_mono("⊆"),
        "supseteq" => SymbolDef::op_mono("⊇"),
        "subsetneq" => SymbolDef::op_mono("⊊"),
        "supsetneq" => SymbolDef::op_mono("⊋"),
        "nsubseteq" => SymbolDef::op_mono("⊈"),
        "nsupseteq" => SymbolDef::op_mono("⊉"),
        "nsubset" => SymbolDef::op_mono("⊄"),
        "nsupset" => SymbolDef::op_mono("⊅"),
        "emptyset" | "varnothing" => SymbolDef::operand_mono("∅"),
        "forall" => SymbolDef::prefix("∀"),
        "exists" => SymbolDef::prefix("∃"),
        "nexists" => SymbolDef::prefix_mono("∄"),
        "neg" | "lnot" => SymbolDef::prefix("¬"),
        "wedge" | "land" => SymbolDef::op_mono("∧"),
        "vee" | "lor" => SymbolDef::op_mono("∨"),
        "oplus" => SymbolDef::op_mono("⊕"),
        "otimes" => SymbolDef::op_mono("⊗"),
        "odot" => SymbolDef::op_mono("⊙"),
        // Relations and arrows
        "times" => SymbolDef::op("×"),
        "cdot" => SymbolDef::op("·"),
        "ast" => SymbolDef::op_mono("∗"),
        "star" => SymbolDef::op_mono("⋆"),
        "div" => SymbolDef::op("÷"),
        "pm" => SymbolDef::sign("±", false),
        "mp" => SymbolDef::sign("∓", true),
        "to" | "rightarrow" | "longrightarrow" => SymbolDef::op("→"),
        "leftarrow" | "gets" | "longleftarrow" => SymbolDef::op("←"),
        "leftrightarrow" | "longleftrightarrow" => SymbolDef::op("↔"),
        "Rightarrow" | "implies" | "Longrightarrow" => SymbolDef::op("⇒"),
        "Leftarrow" | "Longleftarrow" => SymbolDef::op("⇐"),
        "Leftrightarrow" | "iff" | "Longleftrightarrow" => SymbolDef::op_mono("⇔"),
        "mapsto" | "longmapsto" => SymbolDef::op_mono("↦"),
        "uparrow" => SymbolDef::op("↑"),
        "downarrow" => SymbolDef::op("↓"),
        "Uparrow" => SymbolDef::op("⇑"),
        "Downarrow" => SymbolDef::op("⇓"),
        "nrightarrow" => SymbolDef::op_mono("↛"),
        "nleftarrow" => SymbolDef::op_mono("↚"),
        "le" | "leq" => SymbolDef::op("≤"),
        "leqslant" => SymbolDef::op_mono("≦"),
        "ge" | "geq" => SymbolDef::op("≥"),
        "geqslant" => SymbolDef::op_mono("≧"),
        "ne" | "neq" => SymbolDef::op("≠"),
        "approx" => SymbolDef::op("≈"),
        "equiv" => SymbolDef::op("≡"),
        "sim" => SymbolDef::op_mono("∼"),
        "simeq" => SymbolDef::op_mono("≃"),
        "cong" => SymbolDef::op_mono("≅"),
        "propto" => SymbolDef::op_mono("∝"),
        "ll" => SymbolDef::op("<<"),
        "gg" => SymbolDef::op(">>"),
        "prec" => SymbolDef::op_mono("≺"),
        "succ" => SymbolDef::op_mono("≻"),
        "preceq" => SymbolDef::op_mono("≼"),
        "succeq" => SymbolDef::op_mono("≽"),
        "nless" => SymbolDef::op_mono("≮"),
        "ngtr" => SymbolDef::op_mono("≯"),
        "nleq" => SymbolDef::op_mono("≰"),
        "ngeq" => SymbolDef::op_mono("≱"),
        "nsim" => SymbolDef::op_mono("≁"),
        "ncong" => SymbolDef::op_mono("≄"),
        "napprox" => SymbolDef::op_mono("≉"),
        "parallel" => SymbolDef::op("‖"),
        "perp" | "bot" => SymbolDef::op_mono("⟂"),
        "mid" => SymbolDef::op("|"),
        "vdash" => SymbolDef::op_mono("⊢"),
        "dashv" => SymbolDef::op_mono("⊣"),
        "colon" => SymbolDef::punct(":"),
        "langle" => SymbolDef::new("⟨", false, SymKind::Open),
        "rangle" => SymbolDef::new("⟩", false, SymKind::Close),
        "lbrace" => SymbolDef::new("{", false, SymKind::Open),
        "rbrace" => SymbolDef::new("}", false, SymKind::Close),
        "lbrack" => SymbolDef::new("[", false, SymKind::Open),
        "rbrack" => SymbolDef::new("]", false, SymKind::Close),
        "lvert" => SymbolDef::new("|", false, SymKind::Open),
        "rvert" => SymbolDef::new("|", false, SymKind::Close),
        "lVert" => SymbolDef::new("‖", false, SymKind::Open),
        "rVert" => SymbolDef::new("‖", false, SymKind::Close),
        "vert" => SymbolDef::operand("|"),
        "Vert" => SymbolDef::operand("‖"),
        "lfloor" => SymbolDef::new("⌊", true, SymKind::Open),
        "rfloor" => SymbolDef::new("⌋", true, SymKind::Close),
        "lceil" => SymbolDef::new("⌈", true, SymKind::Open),
        "rceil" => SymbolDef::new("⌉", true, SymKind::Close),
        // Misc symbols
        "infty" => SymbolDef::operand("∞"),
        "partial" => SymbolDef::prefix("∂"),
        "nabla" => SymbolDef::prefix_mono("∇"),
        "ell" => SymbolDef::operand("ℓ"),
        "hbar" => SymbolDef::operand("ħ"),
        "Re" => SymbolDef::operand("Re"),
        "Im" => SymbolDef::operand("Im"),
        "aleph" => SymbolDef::operand("aleph"),
        "wp" => SymbolDef::operand("wp"),
        "angle" => SymbolDef::operand_mono("∠"),
        "triangle" => SymbolDef::operand("△"),
        "square" | "Box" => SymbolDef::operand("□"),
        "diamond" | "lozenge" => SymbolDef::operand_mono("⋄"),
        "degree" => SymbolDef::operand("°"),
        "circ" => SymbolDef::op_mono("∘"),
        "bullet" => SymbolDef::operand("•"),
        "prime" => SymbolDef::operand("′"),
        "ldots" | "dots" | "dotsc" | "dotsb" => SymbolDef::operand("…"),
        "cdots" | "dotsm" => SymbolDef::operand_mono("⋯"),
        "vdots" | "ddots" => SymbolDef::operand("..."),
        "top" => SymbolDef::operand_mono("⊤"),
        // Standard functions
        "sin" => SymbolDef::func("sin"),
        "cos" => SymbolDef::func("cos"),
        "tan" => SymbolDef::func("tan"),
        "cot" => SymbolDef::func("cot"),
        "sec" => SymbolDef::func("sec"),
        "csc" => SymbolDef::func("csc"),
        "arcsin" => SymbolDef::func("arcsin"),
        "arccos" => SymbolDef::func("arccos"),
        "arctan" => SymbolDef::func("arctan"),
        "sinh" => SymbolDef::func("sinh"),
        "cosh" => SymbolDef::func("cosh"),
        "tanh" => SymbolDef::func("tanh"),
        "coth" => SymbolDef::func("coth"),
        "log" => SymbolDef::func("log"),
        "ln" => SymbolDef::func("ln"),
        "lg" => SymbolDef::func("lg"),
        "exp" => SymbolDef::func("exp"),
        "lim" => SymbolDef::func("lim"),
        "limsup" => SymbolDef::func("lim sup"),
        "liminf" => SymbolDef::func("lim inf"),
        "max" => SymbolDef::func("max"),
        "min" => SymbolDef::func("min"),
        "sup" => SymbolDef::func("sup"),
        "inf" => SymbolDef::func("inf"),
        "det" => SymbolDef::func("det"),
        "dim" => SymbolDef::func("dim"),
        "ker" => SymbolDef::func("ker"),
        "deg" => SymbolDef::func("deg"),
        "gcd" => SymbolDef::func("gcd"),
        "arg" => SymbolDef::func("arg"),
        "hom" => SymbolDef::func("hom"),
        "Pr" => SymbolDef::func("Pr"),
        "mod" | "bmod" => SymbolDef::func("mod"),
        _ => return None,
    })
}

fn plain_char_symbol(ch: char) -> Option<SymbolDef> {
    Some(match ch {
        '(' => SymbolDef::new("(", false, SymKind::Open),
        '[' => SymbolDef::new("[", false, SymKind::Open),
        '⟨' => SymbolDef::new("⟨", false, SymKind::Open),
        '⟦' => SymbolDef::new("⟦", false, SymKind::Open),
        ')' => SymbolDef::new(")", false, SymKind::Close),
        ']' => SymbolDef::new("]", false, SymKind::Close),
        '⟩' => SymbolDef::new("⟩", false, SymKind::Close),
        '⟧' => SymbolDef::new("⟧", false, SymKind::Close),
        '⌊' => SymbolDef::new("⌊", true, SymKind::Open),
        '⌈' => SymbolDef::new("⌈", true, SymKind::Open),
        '⌋' => SymbolDef::new("⌋", true, SymKind::Close),
        '⌉' => SymbolDef::new("⌉", true, SymKind::Close),
        ',' => SymbolDef::punct(","),
        ';' => SymbolDef::punct(";"),
        ':' => SymbolDef::punct(":"),
        '+' => SymbolDef::sign("+", false),
        '-' | '−' => SymbolDef::sign("−", false),
        '±' => SymbolDef::sign("±", false),
        '∓' => SymbolDef::sign("∓", true),
        '*' => SymbolDef::op("·"),
        '×' => SymbolDef::op("×"),
        '/' => SymbolDef::op("/"),
        '·' => SymbolDef::op("·"),
        '⋅' => SymbolDef::op_mono("⋅"),
        '∙' => SymbolDef::op("∙"),
        '÷' => SymbolDef::op("÷"),
        '=' => SymbolDef::op("="),
        '<' => SymbolDef::op("<"),
        '>' => SymbolDef::op(">"),
        '≤' => SymbolDef::op("≤"),
        '≥' => SymbolDef::op("≥"),
        '≠' => SymbolDef::op("≠"),
        '≈' => SymbolDef::op("≈"),
        '≡' => SymbolDef::op("≡"),
        '→' => SymbolDef::op("→"),
        '←' => SymbolDef::op("←"),
        '↔' => SymbolDef::op("↔"),
        '⇒' => SymbolDef::op("⇒"),
        '⇐' => SymbolDef::op("⇐"),
        '⇔' => SymbolDef::op_mono("⇔"),
        '↦' => SymbolDef::op_mono("↦"),
        '∩' => SymbolDef::op("∩"),
        '∪' => SymbolDef::op_mono("∪"),
        '∖' => SymbolDef::op("\\"),
        '∈' => SymbolDef::op_mono("∈"),
        '∉' => SymbolDef::op_mono("∉"),
        '∋' => SymbolDef::op_mono("∋"),
        '∌' => SymbolDef::op_mono("∌"),
        '⊆' => SymbolDef::op_mono("⊆"),
        '⊂' => SymbolDef::op_mono("⊂"),
        '⊇' => SymbolDef::op_mono("⊇"),
        '⊃' => SymbolDef::op_mono("⊃"),
        '⊊' => SymbolDef::op_mono("⊊"),
        '⊋' => SymbolDef::op_mono("⊋"),
        '⊄' => SymbolDef::op_mono("⊄"),
        '⊅' => SymbolDef::op_mono("⊅"),
        '⊈' => SymbolDef::op_mono("⊈"),
        '⊉' => SymbolDef::op_mono("⊉"),
        '∧' => SymbolDef::op_mono("∧"),
        '∨' => SymbolDef::op_mono("∨"),
        '⊕' => SymbolDef::op_mono("⊕"),
        '⊗' => SymbolDef::op_mono("⊗"),
        '⊙' => SymbolDef::op_mono("⊙"),
        '∘' => SymbolDef::op_mono("∘"),
        '∼' => SymbolDef::op_mono("∼"),
        '≃' => SymbolDef::op_mono("≃"),
        '≅' => SymbolDef::op_mono("≅"),
        '∝' => SymbolDef::op_mono("∝"),
        '≢' => SymbolDef::op_mono("≢"),
        '∥' => SymbolDef::op("‖"),
        '⊥' => SymbolDef::op_mono("⟂"),
        '∣' => SymbolDef::op_mono("∣"),
        '≪' => SymbolDef::op("<<"),
        '≫' => SymbolDef::op(">>"),
        '∑' => SymbolDef::big_op("∑", false),
        '∏' => SymbolDef::big_op("∏", false),
        '∐' => SymbolDef::big_op("∐", true),
        '∫' => SymbolDef::big_op("∫", false),
        '∬' => SymbolDef::big_op("∬", true),
        '∭' => SymbolDef::big_op("∭", true),
        '∮' => SymbolDef::big_op("∫", false),
        '⋃' => SymbolDef::big_op("⋃", true),
        '⋂' => SymbolDef::big_op("⋂", true),
        '⋁' => SymbolDef::big_op("∨", true),
        '⋀' => SymbolDef::big_op("∧", true),
        '⨆' => SymbolDef::big_op("⊔", true),
        '⨅' => SymbolDef::big_op("⊓", true),
        '⨄' => SymbolDef::big_op("⊎", true),
        '⨁' => SymbolDef::big_op("⊕", true),
        '⨂' => SymbolDef::big_op("⊗", true),
        '∅' => SymbolDef::operand_mono("∅"),
        '∞' => SymbolDef::operand("∞"),
        '∀' => SymbolDef::operand("∀"),
        '∃' => SymbolDef::operand("∃"),
        '∄' => SymbolDef::operand_mono("∄"),
        '¬' => SymbolDef::operand("¬"),
        '∂' => SymbolDef::operand("∂"),
        '∇' => SymbolDef::operand_mono("∇"),
        'ℓ' => SymbolDef::operand("ℓ"),
        'ħ' => SymbolDef::operand("ħ"),
        '…' => SymbolDef::operand("…"),
        '⋯' => SymbolDef::operand_mono("⋯"),
        '⋮' | '⋱' => SymbolDef::operand("..."),
        '√' => SymbolDef::operand("√"),
        '∠' => SymbolDef::operand_mono("∠"),
        '△' => SymbolDef::operand("△"),
        '□' => SymbolDef::operand("□"),
        '°' => SymbolDef::operand("°"),
        '•' => SymbolDef::operand("•"),
        '′' => SymbolDef::operand("′"),
        '″' => SymbolDef::operand("″"),
        '‴' => SymbolDef::operand_mono("‴"),
        '‖' => SymbolDef::operand("‖"),
        '⊤' => SymbolDef::operand_mono("⊤"),
        'ℝ' => SymbolDef::bold("R"),
        'ℕ' => SymbolDef::bold("N"),
        'ℤ' => SymbolDef::bold("Z"),
        'ℚ' => SymbolDef::bold("Q"),
        'ℂ' => SymbolDef::bold("C"),
        'ℰ' => SymbolDef::styled("E", false, false, true, SymKind::Operand),
        'ℱ' => SymbolDef::styled("F", false, false, true, SymKind::Operand),
        'ℒ' => SymbolDef::styled("L", false, false, true, SymKind::Operand),
        'ℳ' => SymbolDef::styled("M", false, false, true, SymKind::Operand),
        'ℋ' => SymbolDef::styled("H", false, false, true, SymKind::Operand),
        'ℬ' => SymbolDef::styled("B", false, false, true, SymKind::Operand),
        'ℐ' => SymbolDef::styled("I", false, false, true, SymKind::Operand),
        'ℛ' => SymbolDef::styled("R", false, false, true, SymKind::Operand),
        _ => return None,
    })
}

fn superscript_char(ch: char) -> Option<char> {
    Some(match ch {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' | '−' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'a' => 'ᵃ',
        'b' => 'ᵇ',
        'c' | 'C' => 'ᶜ',
        'd' => 'ᵈ',
        'e' => 'ᵉ',
        'f' | 'F' => 'ᶠ',
        'g' => 'ᵍ',
        'h' => 'ʰ',
        'i' => 'ⁱ',
        'j' => 'ʲ',
        'k' => 'ᵏ',
        'l' => 'ˡ',
        'm' => 'ᵐ',
        'n' | 'N' => 'ⁿ',
        'o' => 'ᵒ',
        'p' => 'ᵖ',
        'r' => 'ʳ',
        's' | 'S' => 'ˢ',
        't' => 'ᵗ',
        'u' => 'ᵘ',
        'v' => 'ᵛ',
        'w' => 'ʷ',
        'x' | 'X' => 'ˣ',
        'y' => 'ʸ',
        'z' | 'Z' => 'ᶻ',
        'A' => 'ᴬ',
        'B' => 'ᴮ',
        'D' => 'ᴰ',
        'E' => 'ᴱ',
        'G' => 'ᴳ',
        'H' => 'ᴴ',
        'I' => 'ᴵ',
        'J' => 'ᴶ',
        'K' => 'ᴷ',
        'L' => 'ᴸ',
        'M' => 'ᴹ',
        'O' => 'ᴼ',
        'P' => 'ᴾ',
        'R' => 'ᴿ',
        'T' => 'ᵀ',
        'U' => 'ᵁ',
        'V' => 'ⱽ',
        'W' => 'ᵂ',
        _ => return None,
    })
}

fn subscript_char(ch: char) -> Option<char> {
    Some(match ch {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' | '−' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        _ => return None,
    })
}

fn merge_math_runs(runs: Vec<MathRun>) -> Vec<MathRun> {
    let mut merged: Vec<MathRun> = Vec::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && last.bold == run.bold
            && last.italic == run.italic
            && last.mono == run.mono
            && last.big == run.big
            && last.script == run.script
        {
            last.text.push_str(&run.text);
            continue;
        }
        merged.push(run);
    }
    merged
}

fn apply_script_style(runs: Vec<MathRun>, sup: bool) -> Vec<MathRun> {
    if runs.iter().all(|run| run.text.trim().is_empty()) {
        return Vec::new();
    }
    let joined: String = runs.iter().map(|run| run.text.as_str()).collect();
    let mapped: Option<String> = joined
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .map(|ch| {
            if sup {
                superscript_char(ch)
            } else {
                subscript_char(ch)
            }
        })
        .collect();
    if let Some(mapped) = mapped
        && !mapped.is_empty()
    {
        let first = runs.first();
        return vec![MathRun {
            text: mapped,
            bold: first.is_some_and(|run| run.bold),
            italic: first.is_some_and(|run| run.italic),
            mono: false,
            big: false,
            script: None,
        }];
    }
    runs.into_iter()
        .map(|mut run| {
            run.script = Some(if sup {
                MathScript::Super
            } else {
                MathScript::Sub
            });
            run.big = false;
            run
        })
        .collect()
}

fn runs_text(runs: &[MathRun]) -> String {
    runs.iter()
        .map(|run| run.text.as_str())
        .collect::<String>()
        .trim()
        .to_string()
}

fn wrapped_in_parens(text: &str) -> bool {
    let trimmed = text.trim();
    if !trimmed.starts_with('(') || !trimmed.ends_with(')') {
        return false;
    }
    let mut depth = 0i32;
    for (index, ch) in trimmed.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 && index + ch.len_utf8() != trimmed.len() {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

const OPERATOR_CHARS: &str = "+−-=<>≤≥≠≈≡,;/ ";

fn frac_needs_parens(text: &str, denominator: bool) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || wrapped_in_parens(trimmed) {
        return false;
    }
    if trimmed.chars().any(|ch| OPERATOR_CHARS.contains(ch)) {
        return true;
    }
    if denominator
        && trimmed.chars().count() > 1
        && trimmed.chars().any(|ch| ch.is_ascii_digit())
        && trimmed.chars().any(|ch| ch.is_alphabetic())
    {
        return true;
    }
    false
}

fn frac_runs(num: Vec<MathRun>, den: Vec<MathRun>) -> Vec<MathRun> {
    let num_text = runs_text(&num);
    let den_text = runs_text(&den);
    let mut runs = Vec::new();
    if frac_needs_parens(&num_text, false) {
        runs.push(MathRun::plain("("));
        runs.extend(num);
        runs.push(MathRun::plain(")"));
    } else {
        runs.extend(num);
    }
    runs.push(MathRun::plain("/"));
    if frac_needs_parens(&den_text, true) {
        runs.push(MathRun::plain("("));
        runs.extend(den);
        runs.push(MathRun::plain(")"));
    } else {
        runs.extend(den);
    }
    merge_math_runs(runs)
}

fn is_script_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x02B0..=0x02FF
            | 0x1D2C..=0x1D6A
            | 0x1D9B..=0x1DBF
            | 0x2070..=0x209F
            | 0x2C7C
    ) || matches!(ch, '′' | '″')
}

fn sqrt_needs_parens(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || wrapped_in_parens(trimmed) {
        return false;
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if chars.as_str().is_empty() {
        return false;
    }
    if !is_script_char(first) && trimmed.chars().skip(1).all(is_script_char) {
        return false;
    }
    if trimmed.chars().all(|ch| ch.is_ascii_digit() || ch == '.') {
        return false;
    }
    true
}

fn sqrt_runs(index: Option<Vec<MathRun>>, radicand: Vec<MathRun>) -> Vec<MathRun> {
    let text = runs_text(&radicand);
    if text.is_empty() {
        return Vec::new();
    }
    let mut runs = Vec::new();
    if let Some(index) = index
        && !index.is_empty()
    {
        runs.extend(apply_script_style(index, true));
    }
    runs.push(MathRun::plain("√"));
    if sqrt_needs_parens(&text) {
        runs.push(MathRun::plain("("));
        runs.extend(radicand);
        runs.push(MathRun::plain(")"));
    } else {
        runs.extend(radicand);
    }
    merge_math_runs(runs)
}

fn apply_combining(runs: Vec<MathRun>, mark: char) -> Vec<MathRun> {
    let runs = runs
        .into_iter()
        .map(|mut run| {
            let mut text = String::new();
            for ch in run.text.chars() {
                text.push(ch);
                if !ch.is_whitespace() {
                    text.push(mark);
                }
            }
            run.text = text;
            run
        })
        .collect();
    merge_math_runs(runs)
}

fn negate_symbol(text: &str) -> Option<SymbolDef> {
    Some(match text {
        "=" => SymbolDef::op("≠"),
        "∈" => SymbolDef::op_mono("∉"),
        "∋" => SymbolDef::op_mono("∌"),
        "⊂" => SymbolDef::op_mono("⊄"),
        "⊃" => SymbolDef::op_mono("⊅"),
        "⊆" => SymbolDef::op_mono("⊈"),
        "⊇" => SymbolDef::op_mono("⊉"),
        "≡" => SymbolDef::op_mono("≢"),
        "∼" => SymbolDef::op_mono("≁"),
        "≈" => SymbolDef::op_mono("≉"),
        "≃" => SymbolDef::op_mono("≄"),
        "≅" => SymbolDef::op_mono("≇"),
        "<" => SymbolDef::op_mono("≮"),
        ">" => SymbolDef::op_mono("≯"),
        "≤" => SymbolDef::op_mono("≰"),
        "≥" => SymbolDef::op_mono("≱"),
        _ => return None,
    })
}

fn push_plain_text_run(runs: &mut Vec<MathRun>, plain: &mut String) {
    if !plain.is_empty() {
        runs.push(MathRun::plain(std::mem::take(plain)));
    }
}

fn text_runs(raw: &str) -> Vec<MathRun> {
    let chars: Vec<char> = raw.chars().collect();
    let mut runs: Vec<MathRun> = Vec::new();
    let mut plain = String::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '\\' {
            index += 1;
            if index >= chars.len() {
                break;
            }
            let next = chars[index];
            if next.is_ascii_alphabetic() {
                let start = index;
                while index < chars.len() && chars[index].is_ascii_alphabetic() {
                    index += 1;
                }
                let name: String = chars[start..index].iter().collect();
                if let Some(def) = command_symbol(&name) {
                    push_plain_text_run(&mut runs, &mut plain);
                    runs.push(MathRun {
                        text: def.text.to_string(),
                        mono: def.mono,
                        ..Default::default()
                    });
                } else {
                    plain.push_str(&name);
                }
            } else {
                index += 1;
                match next {
                    '{' | '}' | '%' | '$' | '_' | '&' | '#' => plain.push(next),
                    ',' | ';' | ':' | ' ' => plain.push(' '),
                    '!' => {}
                    '\\' => plain.push(' '),
                    other => plain.push(other),
                }
            }
        } else if ch == '~' {
            plain.push(' ');
            index += 1;
        } else {
            plain.push(ch);
            index += 1;
        }
    }
    push_plain_text_run(&mut runs, &mut plain);
    merge_math_runs(runs)
}

struct MathBuilder {
    out: Vec<MathRun>,
    last: Option<AtomKind>,
    pending_space: bool,
}

impl MathBuilder {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            last: None,
            pending_space: false,
        }
    }

    fn needs_space_before(&self, kind: AtomKind) -> bool {
        let Some(last) = self.last else {
            return false;
        };
        match kind {
            AtomKind::Close | AtomKind::Punct => false,
            AtomKind::Open => matches!(last, AtomKind::Operator | AtomKind::Punct),
            AtomKind::Operator => !matches!(last, AtomKind::Open),
            AtomKind::Prefix => !matches!(last, AtomKind::Open),
            AtomKind::Function => !matches!(last, AtomKind::Open | AtomKind::Prefix),
            AtomKind::Operand => match last {
                AtomKind::Open | AtomKind::Prefix => false,
                AtomKind::Operator | AtomKind::Punct | AtomKind::Function => true,
                AtomKind::Operand | AtomKind::Close => self.pending_space,
            },
        }
    }

    fn ensure_gap(&mut self, count: usize) {
        if self.out.is_empty() {
            return;
        }
        let ends_space = self
            .out
            .last()
            .is_some_and(|run| run.text.ends_with(char::is_whitespace));
        if !ends_space {
            self.out.push(MathRun::plain(" ".repeat(count.max(1))));
        }
    }

    fn push_space(&mut self, count: usize) {
        self.ensure_gap(count);
    }

    fn push_symbol(
        &mut self,
        kind: AtomKind,
        text: &str,
        mono: bool,
        big: bool,
        bold: bool,
        italic: bool,
    ) {
        if text.is_empty() {
            return;
        }
        if self.needs_space_before(kind) {
            self.ensure_gap(1);
        }
        self.out.push(MathRun {
            text: text.to_string(),
            bold,
            italic,
            mono,
            big,
            script: None,
        });
        self.last = Some(kind);
        self.pending_space = false;
    }

    fn push_def(&mut self, def: SymbolDef) {
        let kind = match def.kind {
            SymKind::Sign => match self.last {
                Some(AtomKind::Operand | AtomKind::Close | AtomKind::Function) => {
                    AtomKind::Operator
                }
                _ => AtomKind::Operand,
            },
            SymKind::Operand => AtomKind::Operand,
            SymKind::Function => AtomKind::Function,
            SymKind::Prefix => AtomKind::Prefix,
            SymKind::Open => AtomKind::Open,
            SymKind::Close => AtomKind::Close,
            SymKind::Operator => AtomKind::Operator,
            SymKind::Punct => AtomKind::Punct,
        };
        self.push_symbol(kind, def.text, def.mono, def.big, def.bold, def.italic);
    }

    fn push_atomic(&mut self, kind: AtomKind, runs: Vec<MathRun>) {
        if runs.is_empty() {
            return;
        }
        if self.needs_space_before(kind) {
            self.ensure_gap(1);
        }
        self.out.extend(runs);
        self.last = Some(kind);
        self.pending_space = false;
    }

    fn attach_script(&mut self, runs: Vec<MathRun>, sup: bool) {
        let runs = apply_script_style(runs, sup);
        if runs.is_empty() {
            return;
        }
        if let Some(last) = self.out.last_mut() {
            while last.text.ends_with(' ') {
                last.text.pop();
            }
        }
        self.out.extend(runs);
        self.pending_space = false;
    }

    fn push_newline(&mut self) {
        if let Some(last) = self.out.last_mut() {
            while last.text.ends_with(' ') {
                last.text.pop();
            }
        }
        if !self.out.is_empty() {
            self.out.push(MathRun::plain("\n"));
        }
        self.last = None;
        self.pending_space = false;
    }

    fn finish(mut self) -> Vec<MathRun> {
        if let Some(first) = self.out.first_mut() {
            first.text = first.text.trim_start().to_string();
        }
        if let Some(last) = self.out.last_mut() {
            last.text = last.text.trim_end().to_string();
        }
        merge_math_runs(self.out)
    }
}

fn push_plain_char(b: &mut MathBuilder, ch: char) {
    if let Some(def) = plain_char_symbol(ch) {
        b.push_def(def);
    } else {
        b.push_symbol(
            AtomKind::Operand,
            &ch.to_string(),
            char_needs_mono(ch),
            false,
            false,
            false,
        );
    }
}

const MAX_MATH_DEPTH: usize = 48;

struct MathParser {
    chars: Vec<char>,
    pos: usize,
    display: bool,
    depth: usize,
}

impl MathParser {
    fn new(input: &str, display: bool, depth: usize) -> Self {
        Self {
            chars: input.chars().collect(),
            pos: 0,
            display,
            depth,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_spaces(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    /// Consume the remaining group iteratively when the nesting limit is hit,
    /// emitting plain characters so malformed input cannot overflow the stack.
    fn consume_flat(&mut self, b: &mut MathBuilder, stop: Option<char>) {
        while let Some(ch) = self.peek() {
            self.pos += 1;
            if Some(ch) == stop {
                break;
            }
            if !ch.is_whitespace() {
                push_plain_char(b, ch);
            }
        }
    }

    fn parse_into(&mut self, b: &mut MathBuilder, stop: Option<char>) {
        if self.depth >= MAX_MATH_DEPTH {
            self.consume_flat(b, stop);
            return;
        }
        self.depth += 1;
        self.parse_into_inner(b, stop);
        self.depth -= 1;
    }

    fn parse_into_inner(&mut self, b: &mut MathBuilder, stop: Option<char>) {
        while let Some(ch) = self.peek() {
            if Some(ch) == stop {
                self.pos += 1;
                break;
            }
            match ch {
                '\\' => {
                    self.pos += 1;
                    self.parse_command(b);
                }
                '{' => {
                    self.pos += 1;
                    self.parse_into(b, Some('}'));
                }
                '}' => {
                    self.pos += 1;
                }
                '^' | '_' => {
                    self.pos += 1;
                    let runs = self.parse_argument();
                    if !runs.is_empty() {
                        b.attach_script(runs, ch == '^');
                    }
                }
                '&' | '~' => {
                    self.pos += 1;
                    b.pending_space = true;
                }
                '$' => {
                    self.pos += 1;
                }
                '\'' => {
                    self.pos += 1;
                    b.push_symbol(AtomKind::Operand, "′", false, false, false, false);
                }
                c if c.is_whitespace() => {
                    self.pos += 1;
                    b.pending_space = true;
                }
                _ => {
                    self.pos += 1;
                    push_plain_char(b, ch);
                }
            }
        }
    }

    fn parse_argument(&mut self) -> Vec<MathRun> {
        if self.depth >= MAX_MATH_DEPTH {
            let mut builder = MathBuilder::new();
            if let Some(ch) = self.peek() {
                self.pos += 1;
                push_plain_char(&mut builder, ch);
            }
            return builder.finish();
        }
        self.depth += 1;
        let runs = self.parse_argument_inner();
        self.depth -= 1;
        runs
    }

    fn parse_argument_inner(&mut self) -> Vec<MathRun> {
        self.skip_spaces();
        let mut builder = MathBuilder::new();
        match self.peek() {
            Some('{') => {
                self.pos += 1;
                self.parse_into(&mut builder, Some('}'));
            }
            Some('\\') => {
                self.pos += 1;
                self.parse_command(&mut builder);
            }
            Some(ch) => {
                self.pos += 1;
                push_plain_char(&mut builder, ch);
            }
            None => {}
        }
        builder.finish()
    }

    fn parse_optional_bracket_math(&mut self) -> Option<Vec<MathRun>> {
        if self.depth >= MAX_MATH_DEPTH {
            return None;
        }
        let saved = self.pos;
        self.skip_spaces();
        if self.peek() != Some('[') {
            self.pos = saved;
            return None;
        }
        self.pos += 1;
        let start = self.pos;
        let mut depth = 1usize;
        while let Some(ch) = self.peek() {
            match ch {
                '[' => {
                    depth += 1;
                    self.pos += 1;
                }
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    self.pos += 1;
                }
                _ => self.pos += 1,
            }
        }
        let end = self.pos;
        if self.peek() == Some(']') {
            self.pos += 1;
        }
        let raw: String = self.chars[start..end].iter().collect();
        Some(parse_math_depth(&raw, self.display, self.depth + 1))
    }

    fn parse_raw_group(&mut self) -> Option<String> {
        self.skip_spaces();
        if self.peek() != Some('{') {
            return None;
        }
        self.pos += 1;
        let mut depth = 1usize;
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            self.pos += 1;
            match ch {
                '{' => {
                    depth += 1;
                    out.push(ch);
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(out);
                    }
                    out.push(ch);
                }
                _ => out.push(ch),
            }
        }
        Some(out)
    }

    fn parse_command(&mut self, b: &mut MathBuilder) {
        let Some(first) = self.peek() else {
            return;
        };
        if !first.is_ascii_alphabetic() {
            self.pos += 1;
            match first {
                ',' | ';' | ':' | ' ' => b.push_space(1),
                '!' => {}
                '{' => b.push_symbol(AtomKind::Operand, "{", false, false, false, false),
                '}' => b.push_symbol(AtomKind::Operand, "}", false, false, false, false),
                '|' => b.push_symbol(AtomKind::Operand, "‖", false, false, false, false),
                '%' | '$' | '#' | '&' | '_' => {
                    b.push_symbol(
                        AtomKind::Operand,
                        &first.to_string(),
                        false,
                        false,
                        false,
                        false,
                    );
                }
                '\\' => {
                    if self.display {
                        b.push_newline();
                    } else {
                        b.pending_space = true;
                    }
                }
                other => {
                    b.push_symbol(
                        AtomKind::Operand,
                        &other.to_string(),
                        char_needs_mono(other),
                        false,
                        false,
                        false,
                    );
                }
            }
            return;
        }
        let start = self.pos;
        while self.peek().is_some_and(|ch| ch.is_ascii_alphabetic()) {
            self.pos += 1;
        }
        let name: String = self.chars[start..self.pos].iter().collect();
        if matches!(
            name.as_str(),
            "operatorname" | "lim" | "limsup" | "liminf" | "max" | "min" | "sup" | "inf"
        ) && self.peek() == Some('*')
        {
            self.pos += 1;
        }
        match name.as_str() {
            "left" | "right" | "middle" => {
                self.skip_spaces();
                if self.peek() == Some('.') {
                    self.pos += 1;
                }
            }
            "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "bigm" | "Bigl" | "Bigr"
            | "Bigm" | "biggl" | "biggr" | "biggm" | "Biggl" | "Biggr" | "Biggm" => {}
            "limits" | "nolimits" | "displaystyle" | "textstyle" | "scriptstyle"
            | "scriptscriptstyle" | "nonumber" | "notag" | "hline" | "allowbreak" | "mathstrut"
            | "strut" => {}
            "quad" => b.push_space(2),
            "qquad" => b.push_space(4),
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let num = self.parse_argument();
                let den = self.parse_argument();
                let runs = frac_runs(num, den);
                b.push_atomic(AtomKind::Operand, runs);
            }
            "sqrt" => {
                let index = self.parse_optional_bracket_math();
                let radicand = self.parse_argument();
                let runs = sqrt_runs(index, radicand);
                b.push_atomic(AtomKind::Operand, runs);
            }
            "binom" | "dbinom" | "tbinom" => {
                let n = self.parse_argument();
                let k = self.parse_argument();
                let mut runs = vec![MathRun::plain("(")];
                runs.extend(n);
                runs.push(MathRun::plain(" choose "));
                runs.extend(k);
                runs.push(MathRun::plain(")"));
                b.push_atomic(AtomKind::Operand, merge_math_runs(runs));
            }
            "text" | "textrm" | "textnormal" | "mbox" | "operatorname" => {
                if let Some(raw) = self.parse_raw_group() {
                    let runs = text_runs(raw.trim());
                    b.push_atomic(AtomKind::Operand, runs);
                }
            }
            "mathrm" | "mathup" | "mathit" | "textit" | "mathbf" | "textbf" | "boldsymbol"
            | "bm" | "mathbb" | "mathcal" | "mathscr" | "mathfrak" | "mathsf" | "mathtt" => {
                let mut runs = self.parse_argument();
                match name.as_str() {
                    "mathrm" | "mathup" => {
                        for run in &mut runs {
                            run.bold = false;
                            run.italic = false;
                        }
                    }
                    "mathit" | "textit" => {
                        for run in &mut runs {
                            run.bold = false;
                            run.italic = true;
                        }
                    }
                    "mathbf" | "textbf" | "boldsymbol" | "bm" | "mathbb" => {
                        for run in &mut runs {
                            run.bold = true;
                            run.italic = false;
                        }
                    }
                    "mathcal" | "mathscr" | "mathfrak" => {
                        for run in &mut runs {
                            run.bold = false;
                            run.italic = true;
                        }
                    }
                    "mathtt" => {
                        for run in &mut runs {
                            run.mono = true;
                        }
                    }
                    _ => {}
                }
                b.push_atomic(AtomKind::Operand, merge_math_runs(runs));
            }
            "hat" | "widehat" | "check" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, apply_combining(runs, '\u{0302}'));
            }
            "bar" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, apply_combining(runs, '\u{0304}'));
            }
            "overline" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, apply_combining(runs, '\u{0305}'));
            }
            "tilde" | "widetilde" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, apply_combining(runs, '\u{0303}'));
            }
            "dot" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, apply_combining(runs, '\u{0307}'));
            }
            "ddot" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, apply_combining(runs, '\u{0308}'));
            }
            "acute" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, apply_combining(runs, '\u{0301}'));
            }
            "grave" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, apply_combining(runs, '\u{0300}'));
            }
            "breve" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, apply_combining(runs, '\u{0306}'));
            }
            "vec" => {
                let mut runs = self.parse_argument();
                for run in &mut runs {
                    if !run.mono && !run.text.trim().is_empty() {
                        run.bold = true;
                    }
                }
                b.push_atomic(AtomKind::Operand, merge_math_runs(runs));
            }
            "begin" => {
                if let Some(env) = self.parse_raw_group() {
                    let env = env.trim().to_string();
                    if env == "array" {
                        let _ = self.parse_raw_group();
                    }
                    match env.as_str() {
                        "pmatrix" => b.push_symbol(AtomKind::Open, "(", false, false, false, false),
                        "bmatrix" => b.push_symbol(AtomKind::Open, "[", false, false, false, false),
                        "Bmatrix" => b.push_symbol(AtomKind::Open, "{", false, false, false, false),
                        "vmatrix" => b.push_symbol(AtomKind::Open, "|", false, false, false, false),
                        "Vmatrix" => b.push_symbol(AtomKind::Open, "‖", false, false, false, false),
                        "cases" => b.push_symbol(AtomKind::Open, "{", false, false, false, false),
                        _ => {}
                    }
                }
            }
            "end" => {
                if let Some(env) = self.parse_raw_group() {
                    match env.trim() {
                        "pmatrix" => {
                            b.push_symbol(AtomKind::Close, ")", false, false, false, false)
                        }
                        "bmatrix" => {
                            b.push_symbol(AtomKind::Close, "]", false, false, false, false)
                        }
                        "Bmatrix" | "cases" => {
                            b.push_symbol(AtomKind::Close, "}", false, false, false, false)
                        }
                        "vmatrix" => {
                            b.push_symbol(AtomKind::Close, "|", false, false, false, false)
                        }
                        "Vmatrix" => {
                            b.push_symbol(AtomKind::Close, "‖", false, false, false, false)
                        }
                        _ => {}
                    }
                }
            }
            "label" => {
                let _ = self.parse_raw_group();
            }
            "tag" => {
                if let Some(raw) = self.parse_raw_group() {
                    b.push_atomic(
                        AtomKind::Operand,
                        vec![MathRun::plain(format!(" ({})", raw.trim()))],
                    );
                }
            }
            "color" | "phantom" | "hphantom" | "vphantom" => {
                if name == "color" {
                    let _ = self.parse_raw_group();
                } else {
                    let _ = self.parse_argument();
                }
            }
            "textcolor" => {
                let _ = self.parse_raw_group();
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, runs);
            }
            "boxed" | "fbox" | "substack" => {
                let runs = self.parse_argument();
                b.push_atomic(AtomKind::Operand, runs);
            }
            "overset" | "underset" | "stackrel" => {
                let top = self.parse_argument();
                let base = self.parse_argument();
                let mut runs = top;
                runs.push(MathRun::plain(" "));
                runs.extend(base);
                b.push_atomic(AtomKind::Operand, merge_math_runs(runs));
            }
            "pmod" => {
                let arg = self.parse_argument();
                let mut runs = vec![MathRun::plain("(mod ")];
                runs.extend(arg);
                runs.push(MathRun::plain(")"));
                b.push_atomic(AtomKind::Operand, merge_math_runs(runs));
            }
            "not" => {
                let arg = self.parse_argument();
                let plain = runs_text(&arg);
                if let Some(def) = negate_symbol(&plain) {
                    b.push_def(def);
                } else {
                    let mut runs = vec![MathRun::plain("¬")];
                    runs.extend(arg);
                    b.push_atomic(AtomKind::Operand, merge_math_runs(runs));
                }
            }
            "xrightarrow" | "xleftarrow" | "xRightarrow" | "xLeftarrow" => {
                let _ = self.parse_optional_bracket_math();
                let label = self.parse_argument();
                let arrow = match name.as_str() {
                    "xrightarrow" => "→",
                    "xleftarrow" => "←",
                    "xRightarrow" => "⇒",
                    _ => "⇐",
                };
                let mut runs = vec![MathRun::plain(arrow)];
                runs.extend(label);
                b.push_atomic(AtomKind::Operand, merge_math_runs(runs));
            }
            "cr" => {
                if self.display {
                    b.push_newline();
                } else {
                    b.pending_space = true;
                }
            }
            _ => {
                if let Some(def) = command_symbol(&name) {
                    b.push_def(def);
                } else {
                    b.push_symbol(AtomKind::Function, &name, false, false, false, false);
                }
            }
        }
    }
}

fn parse_math(input: &str, display: bool) -> Vec<MathRun> {
    parse_math_depth(input, display, 0)
}

fn parse_math_depth(input: &str, display: bool, depth: usize) -> Vec<MathRun> {
    if depth > MAX_MATH_DEPTH {
        return vec![MathRun::plain(input)];
    }
    let mut parser = MathParser::new(input, display, depth);
    let mut builder = MathBuilder::new();
    parser.parse_into(&mut builder, None);
    builder.finish()
}

fn append_math_runs(
    job: &mut egui::text::LayoutJob,
    runs: &[MathRun],
    base_size: f32,
    color: Color32,
    display: bool,
) {
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let mut size = base_size;
        if run.script.is_some() {
            size *= 0.72;
        } else if display && run.big {
            size *= 1.25;
        }
        let font_id = if run.mono {
            fonts::mono(size)
        } else if run.bold {
            fonts::ui_medium(size)
        } else {
            fonts::ui(size)
        };
        let valign = match run.script {
            Some(MathScript::Super) => egui::Align::TOP,
            _ => egui::Align::BOTTOM,
        };
        job.append(
            &run.text,
            0.0,
            TextFormat {
                font_id,
                color,
                italics: run.italic,
                valign,
                ..Default::default()
            },
        );
    }
}

/// Mutable occurrence counter for find-in-chat highlighting while rendering
/// one visible message.
pub struct SearchHighlight<'a> {
    pub query: &'a str,
    pub current: Option<usize>,
    pub seen: usize,
}

impl<'a> SearchHighlight<'a> {
    pub fn new(query: &'a str, current: Option<usize>) -> Self {
        Self {
            query,
            current,
            seen: 0,
        }
    }
}

const BLOCK_SEPARATOR: char = '\u{FFFC}';

/// Split `job.sections` at the match byte ranges and paint match backgrounds.
fn apply_search_highlight(
    job: &mut egui::text::LayoutJob,
    search: &mut SearchHighlight<'_>,
    pal: &Palette,
) {
    if search.query.trim().is_empty() {
        return;
    }
    let ranges = byte_matches(&job.text, search.query);
    if ranges.is_empty() {
        return;
    }
    let mut styles = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let current = search.current == Some(search.seen);
        search.seen += 1;
        styles.push((start, end, current));
    }
    let mut sections = Vec::with_capacity(job.sections.len() + styles.len() * 2);
    for section in &job.sections {
        let sec_start = section.byte_range.start.0;
        let sec_end = section.byte_range.end.0;
        let mut cursor = sec_start;
        let mut first = true;
        let push = |sections: &mut Vec<egui::text::LayoutSection>,
                    range: std::ops::Range<usize>,
                    format: TextFormat,
                    first: &mut bool,
                    section: &egui::text::LayoutSection| {
            if range.is_empty() {
                return;
            }
            let mut piece = egui::text::LayoutSection::new(
                egui::epaint::text::ByteIndex(range.start)
                    ..egui::epaint::text::ByteIndex(range.end),
                format,
            );
            if *first {
                piece.leading_space = section.leading_space;
                piece.wrap_indent = section.wrap_indent;
                *first = false;
            }
            sections.push(piece);
        };
        for &(match_start, match_end, current) in &styles {
            if match_end <= sec_start || match_start >= sec_end {
                continue;
            }
            let start = match_start.max(sec_start).min(sec_end);
            let end = match_end.min(sec_end).max(start);
            if start > cursor {
                push(
                    &mut sections,
                    cursor..start,
                    section.format.clone(),
                    &mut first,
                    section,
                );
            }
            if end > start {
                let mut format = section.format.clone();
                format.background = if current { pal.accent } else { pal.accent_soft };
                format.color = if current { pal.on_accent } else { pal.ink };
                format.background_corner_radius = CornerRadius::same(2);
                push(&mut sections, start..end, format, &mut first, section);
            }
            cursor = cursor.max(end);
        }
        if cursor < sec_end {
            push(
                &mut sections,
                cursor..sec_end,
                section.format.clone(),
                &mut first,
                section,
            );
        }
    }
    job.sections = sections;
}

fn math_block_ui_search(
    ui: &mut Ui,
    pal: &Palette,
    latex: &str,
    scale: f32,
    search: Option<&mut SearchHighlight<'_>>,
) {
    let runs = parse_math(latex, true);
    if runs.is_empty() {
        return;
    }
    let pad = (10.0 * scale).round().clamp(2.0, 80.0) as i8;
    egui::Frame::NONE
        .fill(pal.input_bg)
        .stroke(egui::Stroke::new(1.0, pal.hairline_soft))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::same(pad))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            let mut job = egui::text::LayoutJob::default();
            append_math_runs(&mut job, &runs, 15.0 * scale, pal.text, true);
            if let Some(search) = search {
                apply_search_highlight(&mut job, search, pal);
            }
            job.halign = egui::Align::Center;
            job.wrap.max_width = width;
            job.wrap.break_anywhere = true;
            ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(job).selectable(true).wrap());
            });
        });
    ui.add_space(6.0 * scale);
}

fn find_dollar_close(after: &str) -> Option<usize> {
    let mut chars = after.char_indices();
    let mut prev: Option<char> = None;
    while let Some((index, ch)) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
            prev = Some('\\');
            continue;
        }
        if ch == '$' {
            let next = chars.clone().next().map(|(_, c)| c);
            let previous_ok = prev.is_some_and(|c| !c.is_whitespace());
            let next_ok = !next.is_some_and(|c| c.is_ascii_digit() || c == '$');
            if previous_ok && next_ok {
                return Some(index);
            }
            return None;
        }
        prev = Some(ch);
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisplayDelim {
    Bracket,
    DoubleDollar,
}

impl DisplayDelim {
    fn open(self) -> &'static str {
        match self {
            Self::Bracket => "\\[",
            Self::DoubleDollar => "$$",
        }
    }

    fn close(self) -> &'static str {
        match self {
            Self::Bracket => "\\]",
            Self::DoubleDollar => "$$",
        }
    }

    fn close_len(self) -> usize {
        self.close().len()
    }
}

fn find_display_math(line: &str) -> Option<(usize, DisplayDelim)> {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'`' => {
                if let Some(end) = line[index + 1..].find('`') {
                    index = index + 1 + end + 1;
                } else {
                    index += 1;
                }
            }
            b'\\' => {
                if index + 1 < bytes.len() && bytes[index + 1] == b'[' {
                    return Some((index, DisplayDelim::Bracket));
                }
                if index + 1 < bytes.len() {
                    let ch = line[index + 1..].chars().next().unwrap();
                    index += 1 + ch.len_utf8();
                } else {
                    index += 1;
                }
            }
            b'$' => {
                if index + 1 < bytes.len() && bytes[index + 1] == b'$' {
                    return Some((index, DisplayDelim::DoubleDollar));
                }
                index += 1;
            }
            _ => {
                let ch = line[index..].chars().next().unwrap();
                index += ch.len_utf8();
            }
        }
    }
    None
}

fn find_display_close(text: &str, delim: DisplayDelim) -> Option<usize> {
    text.find(delim.close())
}

fn collect_display_math<'a, I: Iterator<Item = &'a str>>(
    segment: &str,
    open_index: usize,
    delim: DisplayDelim,
    lines: &mut I,
) -> (String, Option<String>) {
    let after_open = &segment[open_index + delim.open().len()..];
    if let Some(close_index) = find_display_close(after_open, delim) {
        let content = after_open[..close_index].to_string();
        let trailing = &after_open[close_index + delim.close_len()..];
        let trailing = (!trailing.trim().is_empty()).then(|| trailing.to_string());
        return (content, trailing);
    }
    let mut content = after_open.to_string();
    for next_line in lines.by_ref() {
        content.push('\n');
        if let Some(close_index) = find_display_close(next_line, delim) {
            content.push_str(&next_line[..close_index]);
            let trailing = &next_line[close_index + delim.close_len()..];
            let trailing = (!trailing.trim().is_empty()).then(|| trailing.to_string());
            return (content, trailing);
        }
        content.push_str(next_line);
    }
    (content, None)
}

#[derive(Clone)]
struct InlineStyle {
    font_id: FontId,
    strong_font: FontId,
    mono_font: FontId,
    color: Color32,
    link_color: Color32,
    code_color: Color32,
    code_bg: Color32,
    code_stroke: Color32,
    italics: bool,
    underline: bool,
    strikethrough: bool,
}

impl InlineStyle {
    fn format(&self) -> TextFormat {
        TextFormat {
            font_id: self.font_id.clone(),
            color: self.color,
            italics: self.italics,
            underline: if self.underline {
                egui::Stroke::new(1.0, self.color)
            } else {
                egui::Stroke::NONE
            },
            strikethrough: if self.strikethrough {
                egui::Stroke::new(1.0, self.color)
            } else {
                egui::Stroke::NONE
            },
            ..Default::default()
        }
    }

    fn code_format(&self) -> TextFormat {
        TextFormat {
            font_id: self.mono_font.clone(),
            color: self.code_color,
            background: self.code_bg,
            background_margin: egui::Margin::symmetric(4, 1),
            background_corner_radius: egui::CornerRadius::same(4),
            background_stroke: egui::Stroke::new(1.0, self.code_stroke),
            ..Default::default()
        }
    }
}

fn char_at(text: &str, index: usize) -> Option<char> {
    text.get(index..)?.chars().next()
}

fn char_before(text: &str, index: usize) -> Option<char> {
    text.get(..index)?.chars().next_back()
}

fn is_markdown_escapable(ch: char) -> bool {
    ch.is_ascii_punctuation()
}

fn with_italic(style: &InlineStyle) -> InlineStyle {
    let mut next = style.clone();
    next.italics = true;
    next
}

fn with_bold(style: &InlineStyle) -> InlineStyle {
    let mut next = style.clone();
    next.font_id = style.strong_font.clone();
    next
}

fn find_unescaped(text: &str, from: usize, marker: &str) -> Option<usize> {
    let mut i = from;
    while i + marker.len() <= text.len() {
        if text.as_bytes()[i] == b'\\'
            && let Some(ch) = char_at(text, i + 1)
        {
            i += 1 + ch.len_utf8();
            continue;
        }
        if text[i..].starts_with(marker) {
            return Some(i);
        }
        i += char_at(text, i).map(char::len_utf8).unwrap_or(1);
    }
    None
}

fn find_single_star_close(text: &str, from: usize) -> Option<usize> {
    let mut i = from;
    while i < text.len() {
        let ch = char_at(text, i)?;
        if ch == '\\' {
            if let Some(next) = char_at(text, i + 1) {
                i += 1 + next.len_utf8();
                continue;
            }
        } else if ch == '*' {
            if text[i..].starts_with("**") {
                i += 2;
                continue;
            }
            let prev_ok = char_before(text, i).is_some_and(|c| !c.is_whitespace());
            let next_ok = char_at(text, i + 1).is_none_or(|c| !c.is_alphanumeric());
            if prev_ok && next_ok {
                return Some(i);
            }
        }
        i += ch.len_utf8();
    }
    None
}

fn resolve_math_at(text: &str, start: usize) -> Option<(usize, Vec<MathRun>, bool)> {
    let rest = &text[start..];
    let (open_len, close, display) = if rest.starts_with("\\(") {
        (2, "\\)", false)
    } else if rest.starts_with("\\[") {
        (2, "\\]", true)
    } else if rest.starts_with("$$") {
        (2, "$$", true)
    } else if let Some(after) = rest.strip_prefix('$') {
        let next = char_at(rest, 1)?;
        if next.is_whitespace() || next == '$' {
            return None;
        }
        let end = find_dollar_close(after)?;
        let content = &after[..end];
        if content.trim().is_empty() {
            return None;
        }
        return Some((start + 1 + end + 1, parse_math(content, false), false));
    } else {
        return None;
    };
    let after = &rest[open_len..];
    let end = after.find(close)?;
    let content = &after[..end];
    if content.trim().is_empty() {
        return None;
    }
    Some((
        start + open_len + end + close.len(),
        parse_math(content, display),
        display,
    ))
}

/// One clickable link inside an inline Markdown [`egui::text::LayoutJob`]:
/// `start..end` are character offsets (not bytes) into `job.text`, matching
/// egui's galley glyph indexing.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LinkSpan {
    start: usize,
    end: usize,
    url: String,
}

/// Parse `[label](destination)` starting at `start` (`text[start] == '['`).
/// Returns `(label_end, destination, next_index)` where the label is
/// `text[start + 1..label_end]` and the destination is trimmed, without
/// surrounding `<...>` or an optional title. Parentheses inside the
/// destination are balanced, so URLs like `.../Matrix_(mathematics)` stay
/// intact.
fn parse_markdown_link(text: &str, start: usize) -> Option<(usize, &str, usize)> {
    let label_end = start + 1 + text[start + 1..].find("](")?;
    let url_start = label_end + 2;
    let rest = &text[url_start..];
    if let Some(after_angle) = rest.strip_prefix('<') {
        let close = after_angle.find('>')?;
        let destination = &after_angle[..close];
        let tail = &after_angle[close + 1..];
        let close_paren = tail.find(')')?;
        let next = url_start + 1 + close + 1 + close_paren + 1;
        return Some((label_end, destination.trim(), next));
    }
    let mut depth = 1usize;
    let mut destination_end: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut i = url_start;
    while i < text.len() {
        let ch = char_at(text, i)?;
        if ch == '\\'
            && destination_end.is_none()
            && let Some(next) = char_at(text, i + 1)
        {
            i += 1 + next.len_utf8();
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
        } else if destination_end.is_some() && (ch == '"' || ch == '\'') {
            quote = Some(ch);
        } else {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let end = destination_end.unwrap_or(i);
                        return Some((label_end, text[url_start..end].trim(), i + 1));
                    }
                }
                ch if ch.is_whitespace() && destination_end.is_none() => {
                    destination_end = Some(i);
                }
                _ => {}
            }
        }
        i += ch.len_utf8();
    }
    None
}

/// Whether a Markdown link destination is an openable http(s) URL (same rules
/// as `shell::open_web_url`: non-empty host, no whitespace or control chars).
fn is_web_destination(url: &str) -> bool {
    let url = url.trim();
    if url.is_empty() || url.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|rest| !rest.split(['/', '?', '#']).next().unwrap_or("").is_empty())
}

fn append_inline_markdown(
    job: &mut egui::text::LayoutJob,
    text: &str,
    style: &InlineStyle,
    links: &mut Vec<LinkSpan>,
) {
    let mut plain = String::new();
    let mut i = 0usize;
    let flush = |job: &mut egui::text::LayoutJob, plain: &mut String| {
        if !plain.is_empty() {
            job.append(plain, 0.0, style.format());
            plain.clear();
        }
    };
    while i < text.len() {
        let ch = char_at(text, i).unwrap_or('\0');
        if let Some((next, runs, display)) = resolve_math_at(text, i) {
            flush(job, &mut plain);
            append_math_runs(job, &runs, style.font_id.size, style.color, display);
            i = next;
            continue;
        }
        match ch {
            '\\' => {
                if let Some(next) = char_at(text, i + 1)
                    && is_markdown_escapable(next)
                {
                    flush(job, &mut plain);
                    job.append(&text[i + 1..i + 1 + next.len_utf8()], 0.0, style.format());
                    i += 1 + next.len_utf8();
                    continue;
                }
                plain.push(ch);
                i += ch.len_utf8();
            }
            '`' => {
                let ticks = text[i..].bytes().take_while(|byte| *byte == b'`').count();
                let marker = &text[i..i + ticks];
                if let Some(end) = find_unescaped(text, i + ticks, marker) {
                    let inner = &text[i + ticks..end];
                    flush(job, &mut plain);
                    job.append(inner, 0.0, style.code_format());
                    i = end + ticks;
                    continue;
                }
                plain.push(ch);
                i += ch.len_utf8();
            }
            '*' => {
                if text[i..].starts_with("***")
                    && let Some(end) = find_unescaped(text, i + 3, "***")
                    && !text[i + 3..end].trim().is_empty()
                {
                    flush(job, &mut plain);
                    let mut strong_italic = with_bold(&with_italic(style));
                    strong_italic.strong_font = style.strong_font.clone();
                    append_inline_markdown(job, &text[i + 3..end], &strong_italic, links);
                    i = end + 3;
                    continue;
                }
                if text[i..].starts_with("**")
                    && char_at(text, i + 2).is_some_and(|c| !c.is_whitespace())
                    && let Some(end) = find_unescaped(text, i + 2, "**")
                    && !text[i + 2..end].trim().is_empty()
                {
                    flush(job, &mut plain);
                    append_inline_markdown(job, &text[i + 2..end], &with_bold(style), links);
                    i = end + 2;
                    continue;
                }
                let flush_ok = char_at(text, i + 1).is_some_and(|c| !c.is_whitespace())
                    && char_before(text, i).is_none_or(|c| !c.is_alphanumeric());
                if flush_ok
                    && let Some(end) = find_single_star_close(text, i + 1)
                    && !text[i + 1..end].trim().is_empty()
                {
                    flush(job, &mut plain);
                    append_inline_markdown(job, &text[i + 1..end], &with_italic(style), links);
                    i = end + 1;
                    continue;
                }
                plain.push(ch);
                i += ch.len_utf8();
            }
            '_' => {
                if text[i..].starts_with("__")
                    && char_at(text, i + 2).is_some_and(|c| !c.is_whitespace())
                    && char_before(text, i).is_none_or(|c| !c.is_alphanumeric())
                    && let Some(end) = find_unescaped(text, i + 2, "__")
                    && !text[i + 2..end].trim().is_empty()
                {
                    flush(job, &mut plain);
                    append_inline_markdown(job, &text[i + 2..end], &with_bold(style), links);
                    i = end + 2;
                    continue;
                }
                let single_ok = char_at(text, i + 1).is_some_and(|c| !c.is_whitespace())
                    && char_before(text, i).is_none_or(|c| !c.is_alphanumeric());
                if single_ok
                    && let Some(end) = find_unescaped(text, i + 1, "_")
                    && char_before(text, end).is_some_and(|c| !c.is_whitespace())
                    && char_at(text, end + 1).is_none_or(|c| !c.is_alphanumeric())
                    && !text[i + 1..end].trim().is_empty()
                {
                    flush(job, &mut plain);
                    append_inline_markdown(job, &text[i + 1..end], &with_italic(style), links);
                    i = end + 1;
                    continue;
                }
                plain.push(ch);
                i += ch.len_utf8();
            }
            '~' if text[i..].starts_with("~~") => {
                if let Some(end) = find_unescaped(text, i + 2, "~~")
                    && !text[i + 2..end].trim().is_empty()
                {
                    flush(job, &mut plain);
                    let mut struck = style.clone();
                    struck.strikethrough = true;
                    append_inline_markdown(job, &text[i + 2..end], &struck, links);
                    i = end + 2;
                    continue;
                }
                plain.push(ch);
                i += ch.len_utf8();
            }
            '!' if text[i..].starts_with("![") => {
                if let Some(label_end) = text[i + 2..].find("](")
                    && let Some(url_end) = text[i + 2 + label_end + 2..].find(')')
                {
                    let alt = &text[i + 2..i + 2 + label_end];
                    flush(job, &mut plain);
                    let mut image_style = style.clone();
                    image_style.italics = true;
                    image_style.color = style.link_color;
                    append_inline_markdown(job, alt, &image_style, links);
                    i = i + 2 + label_end + 2 + url_end + 1;
                    continue;
                }
                plain.push(ch);
                i += ch.len_utf8();
            }
            '[' => {
                if let Some((label_end, url, next)) = parse_markdown_link(text, i) {
                    let label = &text[i + 1..label_end];
                    flush(job, &mut plain);
                    let mut link_style = style.clone();
                    link_style.underline = true;
                    link_style.color = style.link_color;
                    let start_char = job.text.chars().count();
                    append_inline_markdown(job, label, &link_style, links);
                    let end_char = job.text.chars().count();
                    if end_char > start_char && is_web_destination(url) {
                        links.push(LinkSpan {
                            start: start_char,
                            end: end_char,
                            url: url.to_string(),
                        });
                    }
                    i = next;
                    continue;
                }
                plain.push(ch);
                i += ch.len_utf8();
            }
            '<' if text[i..].starts_with("<http://") || text[i..].starts_with("<https://") => {
                if let Some(end) = text[i + 1..].find('>') {
                    flush(job, &mut plain);
                    let url = &text[i + 1..i + 1 + end];
                    let mut link_style = style.clone();
                    link_style.underline = true;
                    link_style.color = style.link_color;
                    link_style.font_id = style.font_id.clone();
                    let start_char = job.text.chars().count();
                    job.append(url, 0.0, link_style.format());
                    let end_char = job.text.chars().count();
                    if end_char > start_char && is_web_destination(url) {
                        links.push(LinkSpan {
                            start: start_char,
                            end: end_char,
                            url: url.to_string(),
                        });
                    }
                    i = i + 1 + end + 1;
                    continue;
                }
                plain.push(ch);
                i += ch.len_utf8();
            }
            '\u{ff5c}' => {
                plain.push('|');
                i += ch.len_utf8();
            }
            _ => {
                plain.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    flush(job, &mut plain);
}

#[allow(clippy::too_many_arguments)]
fn inline_layout_job_with_links(
    text: &str,
    base_font: FontId,
    strong_font: FontId,
    color: Color32,
    link_color: Color32,
    code_color: Color32,
    code_bg: Color32,
    code_stroke: Color32,
    mono_font: FontId,
) -> (egui::text::LayoutJob, Vec<LinkSpan>) {
    let normalized;
    let text = if text.contains('\u{ff5c}') {
        normalized = text.replace('\u{ff5c}', "|");
        normalized.as_str()
    } else {
        text
    };
    let mut job = egui::text::LayoutJob::default();
    let style = InlineStyle {
        font_id: base_font,
        strong_font,
        mono_font,
        color,
        link_color,
        code_color,
        code_bg,
        code_stroke,
        italics: false,
        underline: false,
        strikethrough: false,
    };
    let mut links = Vec::new();
    append_inline_markdown(&mut job, text, &style, &mut links);
    (job, links)
}

#[allow(clippy::too_many_arguments)]
fn inline_layout_job(
    text: &str,
    base_font: FontId,
    strong_font: FontId,
    color: Color32,
    link_color: Color32,
    code_color: Color32,
    code_bg: Color32,
    code_stroke: Color32,
    mono_font: FontId,
) -> egui::text::LayoutJob {
    inline_layout_job_with_links(
        text,
        base_font,
        strong_font,
        color,
        link_color,
        code_color,
        code_bg,
        code_stroke,
        mono_font,
    )
    .0
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn inline_label_fonts_search(
    ui: &mut Ui,
    pal: &Palette,
    text: &str,
    base_font: FontId,
    strong_font: FontId,
    size: f32,
    color: Color32,
    search: Option<&mut SearchHighlight<'_>>,
) {
    if text.trim().is_empty() {
        return;
    }
    let (mut job, links) = inline_layout_job_with_links(
        text,
        base_font,
        strong_font,
        color,
        pal.accent_text,
        pal.ink,
        pal.input_bg,
        pal.hairline_soft,
        theme::fonts::mono((size - 1.0).max(8.0)),
    );
    job.wrap.break_anywhere = true;
    if let Some(search) = search {
        apply_search_highlight(&mut job, search, pal);
    }
    if links.is_empty() {
        ui.add(egui::Label::new(job).selectable(true).wrap());
        return;
    }
    let galley = wrapped_label_galley(ui, job);
    let response = ui.add(egui::Label::new(Arc::clone(&galley)).selectable(true));
    if let Some(url) = clicked_inline_link(ui, &response, &galley, &links) {
        crate::shell::open_web_url(url);
    }
}

/// Lay out a wrapping label job the way `egui::Label::wrap` would, so the same
/// galley can be handed to the label for painting/selection and reused here
/// for link hit-testing.
fn wrapped_label_galley(ui: &mut Ui, mut job: egui::text::LayoutJob) -> Arc<egui::Galley> {
    let available_width = ui.available_width();
    if ui.layout().main_dir() == egui::Direction::LeftToRight
        && ui.layout().main_wrap()
        && available_width.is_finite()
    {
        let cursor = ui.cursor();
        let first_row_indentation = available_width - ui.available_size_before_wrap().x;
        job.wrap.max_width = available_width;
        job.first_row_min_height = cursor.height();
        job.halign = egui::Align::LEFT;
        job.justify = false;
        if let Some(first_section) = job.sections.first_mut() {
            first_section.leading_space = first_row_indentation;
        }
    } else {
        job.wrap.max_width = available_width;
        job.halign = ui.layout().horizontal_placement();
        job.justify = ui.layout().horizontal_justify();
    }
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

/// Index into `links` of the link whose glyph covers `pos` (galley-local
/// coordinates), if any. Uses the laid-out glyph rectangles, so clicks map to
/// the exact character under the pointer.
fn link_at(pos: egui::Vec2, galley: &egui::Galley, links: &[LinkSpan]) -> Option<usize> {
    let mut row_start = 0usize;
    for row in &galley.rows {
        let rect = row.rect();
        if pos.y >= rect.top() && pos.y < rect.bottom() {
            for (index, glyph) in row.glyphs.iter().enumerate() {
                let left = row.pos.x + glyph.pos.x;
                let right = left + glyph.advance_width;
                if pos.x >= left && pos.x < right {
                    let char_index = row_start + index;
                    return links
                        .iter()
                        .position(|span| char_index >= span.start && char_index < span.end);
                }
            }
            return None;
        }
        row_start += row.glyphs.len() + usize::from(row.ends_with_newline);
    }
    None
}

/// Hand cursor + URL tooltip while hovering an inline link, and return the URL
/// when a link is clicked. Only http(s) destinations are stored as
/// [`LinkSpan`]s, so nothing else can be returned.
fn clicked_inline_link<'a>(
    ui: &Ui,
    response: &egui::Response,
    galley: &egui::Galley,
    links: &'a [LinkSpan],
) -> Option<&'a str> {
    if !response.hovered() {
        return None;
    }
    let pointer = ui.ctx().pointer_hover_pos()?;
    if !response.rect.contains(pointer) {
        return None;
    }
    let galley_pos = if galley.job.halign == egui::Align::Center {
        response.rect.center_top()
    } else if galley.job.halign == egui::Align::RIGHT {
        response.rect.right_top()
    } else {
        response.rect.left_top()
    };
    let index = link_at(pointer - galley_pos, galley, links)?;
    let link = links.get(index)?;
    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    egui::Tooltip::always_open(
        ui.ctx().clone(),
        response.layer_id,
        response.id.with("jpdf-ai-link-tooltip"),
        egui::PopupAnchor::Pointer,
    )
    .show(|ui| {
        ui.label(link.url.as_str());
    });
    response.clicked().then_some(link.url.as_str())
}

/// Build a wrapped inline Markdown/LaTeX text layout job (used by quiz
/// options so bold, inline code, math and Unicode symbols render correctly).
pub fn inline_markdown_job(
    text: &str,
    pal: &Palette,
    base_size: f32,
    strong_size: f32,
    color: Color32,
) -> egui::text::LayoutJob {
    let mut job = inline_layout_job(
        text,
        theme::fonts::ui(base_size),
        theme::fonts::ui_medium(strong_size),
        color,
        pal.accent_text,
        pal.ink,
        pal.input_bg,
        pal.hairline_soft,
        theme::fonts::mono((base_size - 1.0).max(8.0)),
    );
    job.wrap.break_anywhere = true;
    job
}

/// Render user-typed text without interpreting Markdown syntax, preserving
/// newlines and wrapping long unbroken words.
pub fn plain_text_ui_scaled(ui: &mut Ui, text: &str, scale: f32, color: Color32) {
    let scale = if scale.is_finite() {
        scale.clamp(0.5, 3.0)
    } else {
        1.0
    };
    let normalized;
    let text = if text.contains('\u{ff5c}') {
        normalized = text.replace('\u{ff5c}', "|");
        normalized.as_str()
    } else {
        text
    };
    let mut job = egui::text::LayoutJob::simple(
        text.to_string(),
        theme::fonts::ui(13.0 * scale),
        color,
        f32::INFINITY,
    );
    job.wrap.break_anywhere = true;
    ui.add(egui::Label::new(job).selectable(true).wrap());
}

pub fn plain_text_ui_scaled_find(
    ui: &mut Ui,
    pal: &Palette,
    text: &str,
    scale: f32,
    color: Color32,
    query: &str,
    current: Option<usize>,
) {
    let scale = if scale.is_finite() {
        scale.clamp(0.5, 3.0)
    } else {
        1.0
    };
    let normalized;
    let text = if text.contains('\u{ff5c}') {
        normalized = text.replace('\u{ff5c}', "|");
        normalized.as_str()
    } else {
        text
    };
    let mut job = egui::text::LayoutJob::simple(
        text.to_string(),
        theme::fonts::ui(13.0 * scale),
        color,
        f32::INFINITY,
    );
    let mut search = SearchHighlight::new(query, current);
    apply_search_highlight(&mut job, &mut search, pal);
    job.wrap.break_anywhere = true;
    ui.add(egui::Label::new(job).selectable(true).wrap());
}

pub(crate) fn inline_label_search(
    ui: &mut Ui,
    pal: &Palette,
    text: &str,
    size: f32,
    strong_size: f32,
    color: Color32,
    search: Option<&mut SearchHighlight<'_>>,
) {
    inline_label_fonts_search(
        ui,
        pal,
        text,
        theme::fonts::ui(size),
        theme::fonts::ui_medium(strong_size),
        size,
        color,
        search,
    );
}

fn is_horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < 3 {
        return false;
    }
    let first = trimmed.as_bytes()[0];
    matches!(first, b'-' | b'*' | b'_') && trimmed.bytes().all(|byte| byte == first)
}

fn ordered_list_item(line: &str) -> Option<(&str, &str)> {
    let digits = line
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let rest = line.get(digits..)?;
    let content = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    Some((&line[..digits], content))
}

fn table_cells(line: &str) -> Vec<String> {
    let mut text = line.trim();
    if let Some(rest) = text.strip_prefix('|') {
        text = rest;
    }
    if let Some(rest) = text.strip_suffix('|')
        && !text.ends_with("\\|")
    {
        text = rest;
    }
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            current.push(chars.next().unwrap_or('|'));
        } else if ch == '|' {
            cells.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    cells.push(current.trim().to_string());
    cells
}

fn is_table_separator(line: &str) -> bool {
    let cells = table_cells(line);
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let core = cell.trim_matches(':').trim();
            core.len() >= 3 && core.bytes().all(|byte| byte == b'-')
        })
}

fn is_block_start(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty()
        || trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
        || trimmed.starts_with('#')
        || trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("+ ")
        || trimmed.starts_with('>')
        || is_horizontal_rule(trimmed)
        || ordered_list_item(trimmed).is_some()
        || find_display_math(trimmed).is_some()
}

fn hairline_ui(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(1.0, color),
    );
}

fn table_ui(
    ui: &mut Ui,
    pal: &Palette,
    header: &[String],
    rows: &[Vec<String>],
    scale: f32,
    mut search: Option<&mut SearchHighlight<'_>>,
) {
    let cols = header
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if cols == 0 {
        return;
    }
    let size = 12.0 * scale;
    let gap = 4.0 * scale;
    let pad = 10.0 * scale;
    let col_w = (ui.available_width() / cols as f32).max(24.0);
    let mut render_row = |ui: &mut Ui, cells: &[String], is_header: bool| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for col in 0..cols {
                let cell = cells.get(col).map(String::as_str).unwrap_or("");
                ui.allocate_ui_with_layout(
                    vec2(col_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let cell_w = (col_w - pad).max(16.0);
                        ui.set_min_width(cell_w);
                        ui.set_max_width(cell_w);
                        if is_header {
                            inline_label_fonts_search(
                                ui,
                                pal,
                                cell,
                                fonts::ui_medium(size),
                                fonts::ui_medium(size),
                                size,
                                pal.ink,
                                search.as_deref_mut(),
                            );
                        } else {
                            inline_label_search(
                                ui,
                                pal,
                                cell,
                                size,
                                size,
                                pal.text,
                                search.as_deref_mut(),
                            );
                        }
                    },
                );
            }
        });
    };
    render_row(ui, header, true);
    ui.add_space(gap);
    hairline_ui(ui, pal.hairline);
    ui.add_space(gap);
    for row in rows {
        render_row(ui, row, false);
        ui.add_space(gap);
        hairline_ui(ui, pal.hairline_soft);
        ui.add_space(gap);
    }
}

/// Render model Markdown with jpdf typography: headings, paragraphs, lists,
/// blockquotes, tables, rules, inline code/bold/italic and fenced code blocks.
/// Plain text still renders cleanly.
pub fn markdown_ui(ui: &mut Ui, pal: &Palette, text: &str) {
    markdown_ui_scaled(ui, pal, text, 1.0);
}

/// Markdown renderer scaled for AI transcript zoom.
pub fn markdown_ui_scaled(ui: &mut Ui, pal: &Palette, text: &str, scale: f32) {
    markdown_ui_scaled_inner(ui, pal, text, scale, None);
}

/// Model Markdown renderer with find highlighting for a visible AI message.
pub fn markdown_ui_scaled_find(
    ui: &mut Ui,
    pal: &Palette,
    text: &str,
    scale: f32,
    query: &str,
    current: Option<usize>,
) {
    let mut search = SearchHighlight::new(query, current);
    markdown_ui_scaled_inner(ui, pal, text, scale, Some(&mut search));
}

pub(crate) fn markdown_ui_scaled_inner(
    ui: &mut Ui,
    pal: &Palette,
    text: &str,
    scale: f32,
    mut search: Option<&mut SearchHighlight<'_>>,
) {
    let scale = if scale.is_finite() {
        scale.clamp(0.5, 3.0)
    } else {
        1.0
    };
    let normalized;
    let text = if text.contains('\u{ff5c}') {
        normalized = text.replace('\u{ff5c}', "|");
        normalized.as_str()
    } else {
        text
    };
    let body = 13.0 * scale;
    let mut emitted = false;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        let fence_start = trimmed.trim_start();
        let fence = fence_start
            .strip_prefix("```")
            .map(|rest| ("```", rest.trim()))
            .or_else(|| {
                fence_start
                    .strip_prefix("~~~")
                    .map(|rest| ("~~~", rest.trim()))
            });
        if let Some((fence, info)) = fence {
            let mut code_lines = Vec::new();
            for next in lines.by_ref() {
                if next.trim_start().starts_with(fence) {
                    break;
                }
                code_lines.push(next);
            }
            let code = code_lines.join("\n");
            if info.eq_ignore_ascii_case("jpdf-visual")
                && let Ok(block) = crate::ai::visual::parse_visual_block(&code)
            {
                crate::ai::visual::render_visual_block(
                    ui,
                    pal,
                    &block,
                    scale,
                    search.as_deref_mut(),
                );
                emitted = true;
                continue;
            }
            let pad = (10.0 * scale).round().clamp(2.0, 80.0) as i8;
            let code_hash = {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                code.hash(&mut hasher);
                hasher.finish()
            };
            egui::Frame::NONE
                .fill(pal.input_bg)
                .stroke(egui::Stroke::new(1.0, pal.hairline_soft))
                .corner_radius(egui::CornerRadius::same(4))
                .inner_margin(egui::Margin::same(pad))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::horizontal()
                        .id_salt(("jpdf-ai-code", code_hash, code.len()))
                        .show(ui, |ui| {
                            let mut job = egui::text::LayoutJob::simple(
                                code.clone(),
                                theme::fonts::mono(12.0 * scale),
                                pal.text,
                                f32::INFINITY,
                            );
                            if let Some(search) = search.as_deref_mut() {
                                apply_search_highlight(&mut job, search, pal);
                            }
                            job.wrap.max_width = f32::INFINITY;
                            ui.add(
                                egui::Label::new(job)
                                    .selectable(true)
                                    .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        });
                });
            ui.add_space(6.0 * scale);
            emitted = true;
            continue;
        }
        let indent_len = trimmed.len() - trimmed.trim_start().len();
        let indent_level = (indent_len / 2).min(4);
        let stripped = trimmed.trim_start();
        if stripped.is_empty() {
            ui.add_space(4.0 * scale);
            continue;
        }
        let heading_level = stripped.chars().take_while(|ch| *ch == '#').count();
        if heading_level > 0
            && heading_level <= 6
            && stripped.chars().nth(heading_level) == Some(' ')
        {
            let mut content = stripped[heading_level + 1..].trim();
            let without_hashes = content.trim_end_matches('#');
            if without_hashes.len() < content.len() && without_hashes.ends_with(' ') {
                content = without_hashes.trim_end();
            }
            let (size, before, after) = match heading_level {
                1 => (24.0, 10.0, 6.0),
                2 => (20.0, 8.0, 4.0),
                3 => (16.5, 6.0, 3.0),
                4 => (14.5, 4.0, 2.0),
                5 => (13.5, 4.0, 2.0),
                _ => (13.0, 4.0, 2.0),
            };
            if emitted {
                ui.add_space(before * scale);
            }
            let size = size * scale;
            let color = if heading_level >= 5 {
                pal.muted
            } else {
                pal.ink
            };
            inline_label_fonts_search(
                ui,
                pal,
                content,
                fonts::ui_medium(size),
                fonts::ui_medium(size),
                size,
                color,
                search.as_deref_mut(),
            );
            ui.add_space(after * scale);
            emitted = true;
            continue;
        }
        if is_horizontal_rule(stripped) {
            ui.add_space(4.0 * scale);
            hairline_ui(ui, pal.hairline);
            ui.add_space(6.0 * scale);
            emitted = true;
            continue;
        }
        if stripped.contains('|')
            && let Some(next) = lines.peek()
            && is_table_separator(next.trim())
        {
            let header = table_cells(stripped);
            let separator = table_cells(next.trim());
            if !header.is_empty() && header.len() == separator.len() {
                lines.next();
                let mut rows = Vec::new();
                while let Some(next) = lines.peek() {
                    let candidate = next.trim();
                    if candidate.is_empty() || !candidate.contains('|') {
                        break;
                    }
                    rows.push(table_cells(candidate));
                    lines.next();
                }
                table_ui(ui, pal, &header, &rows, scale, search.as_deref_mut());
                ui.add_space(2.0 * scale);
                emitted = true;
                continue;
            }
        }
        if let Some(rest) = stripped.strip_prefix('>') {
            let mut quote_lines = Vec::new();
            let mut first = true;
            loop {
                let current = if first {
                    first = false;
                    rest
                } else {
                    let Some(next) = lines.peek() else {
                        break;
                    };
                    let candidate = next.trim_start();
                    let Some(rest) = candidate.strip_prefix('>') else {
                        break;
                    };
                    rest
                };
                let piece = current.strip_prefix(' ').unwrap_or(current).trim_end();
                quote_lines.push(piece.to_string());
                if !first {
                    lines.next();
                }
            }
            let content = quote_lines.join("\n");
            let pad_y = (2.0 * scale).round().clamp(0.0, 20.0) as i8;
            let pad_x = (10.0 * scale).round().clamp(0.0, 60.0) as i8;
            let frame = egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: pad_x,
                    right: 0,
                    top: pad_y,
                    bottom: pad_y,
                })
                .show(ui, |ui| {
                    let reasoning_pal = Palette {
                        text: pal.muted,
                        ink: pal.muted,
                        accent_text: pal.accent_text,
                        ..*pal
                    };
                    markdown_ui_scaled_inner(
                        ui,
                        &reasoning_pal,
                        &content,
                        scale,
                        search.as_deref_mut(),
                    );
                });
            let rect = frame.response.rect;
            let bar_w = (2.0 * scale).max(1.0);
            let bar_y = 2.0 * scale;
            ui.painter().rect_filled(
                egui::Rect::from_min_size(
                    pos2(rect.min.x, rect.min.y + bar_y),
                    vec2(bar_w, (rect.height() - bar_y * 2.0).max(8.0)),
                ),
                CornerRadius::ZERO,
                pal.hairline,
            );
            ui.add_space(4.0 * scale);
            emitted = true;
            continue;
        }
        if let Some(rest) = stripped
            .strip_prefix("- ")
            .or_else(|| stripped.strip_prefix("* "))
            .or_else(|| stripped.strip_prefix("+ "))
        {
            ui.horizontal_top(|ui| {
                ui.add_space((6.0 + indent_level as f32 * 14.0) * scale);
                ui.label(
                    RichText::new("\u{2022}")
                        .font(theme::fonts::ui(body))
                        .color(pal.muted),
                );
                inline_label_search(ui, pal, rest, body, body, pal.text, search.as_deref_mut());
            });
            ui.add_space(2.0 * scale);
            emitted = true;
            continue;
        }
        if let Some((number, rest)) = ordered_list_item(stripped) {
            ui.horizontal_top(|ui| {
                ui.add_space((6.0 + indent_level as f32 * 14.0) * scale);
                let box_size = (18.0 * scale).max(10.0);
                ui.add_sized(
                    [box_size, box_size],
                    egui::Label::new(
                        RichText::new(format!("{number}."))
                            .font(theme::fonts::ui(body))
                            .color(pal.muted),
                    ),
                );
                inline_label_search(ui, pal, rest, body, body, pal.text, search.as_deref_mut());
            });
            ui.add_space(2.0 * scale);
            emitted = true;
            continue;
        }
        if find_display_math(stripped).is_some() {
            let mut segment = stripped.to_string();
            loop {
                let Some((open_index, delim)) = find_display_math(&segment) else {
                    let prose = segment.trim();
                    if !prose.is_empty() {
                        inline_label_search(
                            ui,
                            pal,
                            prose,
                            body,
                            body,
                            pal.text,
                            search.as_deref_mut(),
                        );
                        ui.add_space(4.0 * scale);
                        emitted = true;
                    }
                    break;
                };
                let prefix = segment[..open_index].trim();
                if !prefix.is_empty() {
                    inline_label_search(
                        ui,
                        pal,
                        prefix,
                        body,
                        body,
                        pal.text,
                        search.as_deref_mut(),
                    );
                    ui.add_space(4.0 * scale);
                    emitted = true;
                }
                let (content, trailing) =
                    collect_display_math(&segment, open_index, delim, &mut lines);
                if !content.trim().is_empty() {
                    math_block_ui_search(ui, pal, &content, scale, search.as_deref_mut());
                    emitted = true;
                }
                match trailing {
                    Some(next) => segment = next,
                    None => break,
                }
            }
            continue;
        }
        let mut paragraph = vec![stripped.to_string()];
        while let Some(next) = lines.peek() {
            if is_block_start(next) {
                break;
            }
            paragraph.push(next.trim_start().to_string());
            lines.next();
        }
        inline_label_search(
            ui,
            pal,
            &paragraph.join("\n"),
            body,
            body,
            pal.text,
            search.as_deref_mut(),
        );
        ui.add_space(6.0 * scale);
        emitted = true;
    }
}

/// Visible text of one inline Markdown run (after emphasis, code and LaTeX
/// conversion), matching the text placed in the rendered [`LayoutJob`].
pub(crate) fn inline_visible_text(text: &str) -> String {
    inline_layout_job(
        text,
        fonts::ui(13.0),
        fonts::ui_medium(13.0),
        Color32::BLACK,
        Color32::BLACK,
        Color32::BLACK,
        Color32::BLACK,
        Color32::BLACK,
        fonts::mono(12.0),
    )
    .text
}

fn push_visible_block(out: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    out.push_str(text);
    out.push(BLOCK_SEPARATOR);
}

/// Plain visible text of a rendered Markdown message (headings, paragraphs,
/// lists, quotes, tables, code blocks and math), with block separators so a
/// find match never spans two separately laid-out blocks. Used to count chat
/// matches without rendering.
pub fn markdown_visible_text(text: &str) -> String {
    let normalized;
    let text = if text.contains('\u{ff5c}') {
        normalized = text.replace('\u{ff5c}', "|");
        normalized.as_str()
    } else {
        text
    };
    let mut out = String::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        let fence_start = trimmed.trim_start();
        let fence = fence_start
            .strip_prefix("```")
            .map(|rest| ("```", rest.trim()))
            .or_else(|| {
                fence_start
                    .strip_prefix("~~~")
                    .map(|rest| ("~~~", rest.trim()))
            });
        if let Some((fence, info)) = fence {
            let mut code_lines = Vec::new();
            for next in lines.by_ref() {
                if next.trim_start().starts_with(fence) {
                    break;
                }
                code_lines.push(next);
            }
            let code = code_lines.join("\n");
            if info.eq_ignore_ascii_case("jpdf-visual")
                && let Ok(block) = crate::ai::visual::parse_visual_block(&code)
            {
                push_visible_block(&mut out, &crate::ai::visual::visible_text(&block));
            } else {
                push_visible_block(&mut out, &code);
            }
            continue;
        }
        let stripped = trimmed.trim_start();
        if stripped.is_empty() {
            continue;
        }
        let heading_level = stripped.chars().take_while(|ch| *ch == '#').count();
        if heading_level > 0
            && heading_level <= 6
            && stripped.chars().nth(heading_level) == Some(' ')
        {
            let mut content = stripped[heading_level + 1..].trim();
            let without_hashes = content.trim_end_matches('#');
            if without_hashes.len() < content.len() && without_hashes.ends_with(' ') {
                content = without_hashes.trim_end();
            }
            push_visible_block(&mut out, &inline_visible_text(content));
            continue;
        }
        if is_horizontal_rule(stripped) {
            continue;
        }
        if stripped.contains('|')
            && let Some(next) = lines.peek()
            && is_table_separator(next.trim())
        {
            let header = table_cells(stripped);
            let separator = table_cells(next.trim());
            if !header.is_empty() && header.len() == separator.len() {
                lines.next();
                let mut rows = Vec::new();
                while let Some(next) = lines.peek() {
                    let candidate = next.trim();
                    if candidate.is_empty() || !candidate.contains('|') {
                        break;
                    }
                    rows.push(table_cells(candidate));
                    lines.next();
                }
                for cell in header.iter().chain(rows.iter().flatten()) {
                    push_visible_block(&mut out, &inline_visible_text(cell));
                }
                continue;
            }
        }
        if let Some(rest) = stripped.strip_prefix('>') {
            let mut quote_lines = Vec::new();
            let mut first = true;
            loop {
                let current = if first {
                    first = false;
                    rest
                } else {
                    let Some(next) = lines.peek() else {
                        break;
                    };
                    let candidate = next.trim_start();
                    let Some(rest) = candidate.strip_prefix('>') else {
                        break;
                    };
                    rest
                };
                let piece = current.strip_prefix(' ').unwrap_or(current).trim_end();
                quote_lines.push(piece.to_string());
                if !first {
                    lines.next();
                }
            }
            let content = markdown_visible_text(&quote_lines.join("\n"));
            if !content.is_empty() {
                out.push_str(&content);
                out.push(BLOCK_SEPARATOR);
            }
            continue;
        }
        if let Some(rest) = stripped
            .strip_prefix("- ")
            .or_else(|| stripped.strip_prefix("* "))
            .or_else(|| stripped.strip_prefix("+ "))
        {
            push_visible_block(&mut out, &inline_visible_text(rest));
            continue;
        }
        if let Some((_, rest)) = ordered_list_item(stripped) {
            push_visible_block(&mut out, &inline_visible_text(rest));
            continue;
        }
        if find_display_math(stripped).is_some() {
            let mut segment = stripped.to_string();
            loop {
                let Some((open_index, delim)) = find_display_math(&segment) else {
                    let prose = segment.trim();
                    if !prose.is_empty() {
                        push_visible_block(&mut out, &inline_visible_text(prose));
                    }
                    break;
                };
                let prefix = segment[..open_index].trim();
                if !prefix.is_empty() {
                    push_visible_block(&mut out, &inline_visible_text(prefix));
                }
                let (content, trailing) =
                    collect_display_math(&segment, open_index, delim, &mut lines);
                if !content.trim().is_empty() {
                    let runs = parse_math(&content, true);
                    push_visible_block(&mut out, &runs_text(&runs));
                }
                match trailing {
                    Some(next) => segment = next,
                    None => break,
                }
            }
            continue;
        }
        let mut paragraph = vec![stripped.to_string()];
        while let Some(next) = lines.peek() {
            if is_block_start(next) {
                break;
            }
            paragraph.push(next.trim_start().to_string());
            lines.next();
        }
        push_visible_block(&mut out, &inline_visible_text(&paragraph.join("\n")));
    }
    out
}

pub fn format_json_pretty(text: &str) -> String {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or_else(|| text.to_string())
}

pub fn model_picker_row(
    ui: &mut Ui,
    pal: &Palette,
    name: &str,
    capability: &str,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    if response.hovered() {
        painter.rect_filled(rect, CornerRadius::same(4), pal.hover);
    }
    let check_w = if selected { 18.0 } else { 0.0 };
    let cap_galley = painter.layout_no_wrap(capability.to_string(), fonts::ui(11.5), pal.muted);
    let cap_w = cap_galley.size().x;
    let cap_x = rect.max.x - 10.0 - check_w - cap_w;
    painter.galley(
        pos2(cap_x, rect.center().y - cap_galley.size().y * 0.5),
        cap_galley,
        pal.muted,
    );
    let text_color = if selected { pal.accent_text } else { pal.ink };
    let font = if selected {
        fonts::ui_medium(12.5)
    } else {
        fonts::ui(12.5)
    };
    let max_text = (cap_x - 8.0 - (rect.min.x + 8.0)).max(20.0);
    paint_truncated(
        &painter,
        pos2(rect.min.x + 8.0, rect.center().y - 8.5),
        max_text,
        name,
        font,
        text_color,
    );
    if selected {
        paint_icon(
            &painter,
            egui::Rect::from_center_size(
                pos2(rect.max.x - 13.0, rect.center().y),
                vec2(14.0, 14.0),
            ),
            Icon::Check,
            pal.accent_text,
            1.7,
        );
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn humanize_tool_name(name: &str) -> String {
    match name {
        "list_open_documents" => "List open documents".to_string(),
        "get_document_info" => "Read document info".to_string(),
        "get_outline" => "Read outline".to_string(),
        "search_document" => "Search document".to_string(),
        "get_page_text" => "Read page text".to_string(),
        "render_page" => "View page image".to_string(),
        "render_region" => "View page region".to_string(),
        "get_selection" => "Read selection".to_string(),
        "get_marks" => "Read marks".to_string(),
        "navigate_to_page" => "Go to page".to_string(),
        "add_highlight" => "Add highlight".to_string(),
        "add_note" => "Add note".to_string(),
        "web_search" => "Search the web".to_string(),
        "read_web_page" => "Read web page".to_string(),
        "lookup_reference" => "Look up reference".to_string(),
        "open_web_pdf" => "Open web PDF".to_string(),
        other => other.replace('_', " "),
    }
}

impl ChatEntry {
    #[cfg(test)]
    fn clone_user_text(&self) -> Option<String> {
        match self {
            ChatEntry::User { text, .. } => Some(text.clone()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn math_text(input: &str, display: bool) -> String {
        runs_text(&parse_math(input, display))
    }

    fn collect_shape_text(shape: &egui::epaint::Shape, out: &mut String) {
        match shape {
            egui::epaint::Shape::Text(text) => {
                out.push_str(&text.galley.job.text);
                out.push('\n');
            }
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_shape_text(shape, out);
                }
            }
            _ => {}
        }
    }

    fn collect_shape_rects(shape: &egui::epaint::Shape, out: &mut Vec<(Color32, Color32, f32)>) {
        match shape {
            egui::epaint::Shape::Rect(rect) => {
                out.push((rect.fill, rect.stroke.color, rect.stroke.width));
            }
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_shape_rects(shape, out);
                }
            }
            _ => {}
        }
    }

    fn render_markdown_full(pal: &Palette, text: &str) -> (String, Vec<(Color32, Color32, f32)>) {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(780.0, 2400.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(780.0);
            markdown_ui(ui, pal, text);
        });
        let mut out = String::new();
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            collect_shape_text(&clipped.shape, &mut out);
            collect_shape_rects(&clipped.shape, &mut rects);
        }
        output.textures_delta.clear();
        (out, rects)
    }

    fn render_markdown(pal: &Palette, text: &str) -> String {
        render_markdown_full(pal, text).0
    }

    #[test]
    fn math_handles_set_identities_and_big_operators() {
        let runs = parse_math(r"\mathcal E", false);
        assert_eq!(runs_text(&runs), "E");
        assert!(runs.iter().all(|run| run.italic));

        let runs = parse_math(r"A\setminus B=A\cap B^c=\bigsqcup_{j} (A\cap C_j).", true);
        let text = runs_text(&runs);
        assert_eq!(text, "A \\ B = A ∩ Bᶜ = ⊔j (A ∩ Cj).");
        assert!(
            runs.iter()
                .any(|run| run.text == "⊔" && run.mono && run.big)
        );
        assert!(
            runs.iter()
                .any(|run| run.text == "j" && run.script == Some(MathScript::Sub))
        );
        for raw in ["\\setminus", "\\cap", "\\bigsqcup", "^", "_", "{", "}"] {
            assert!(!text.contains(raw), "raw LaTeX leaked: {raw} in {text}");
        }

        assert_eq!(math_text(r"x\in A\cup\varnothing", false), "x ∈ A ∪ ∅");
        assert_eq!(math_text(r"\mathbb{R}^n", false), "Rⁿ");
        let runs = parse_math(r"\mathbb{R}", false);
        assert!(runs.iter().any(|run| run.text == "R" && run.bold));
    }

    #[test]
    fn math_handles_scripts_fracs_and_sqrt() {
        let text = math_text(
            r"x^2 + y^{-1} + A_{n} + C_j + \frac{a+b}{2x} + \sqrt{x^2+1}",
            false,
        );
        assert_eq!(text, "x² + y⁻¹ + An + Cj + (a + b)/(2x) + √(x² + 1)");
        assert!(!text.contains('^') && !text.contains('_') && !text.contains('{'));
        assert_eq!(math_text(r"\frac{1}{2}", false), "1/2");
        assert_eq!(math_text(r"\sqrt{x}", false), "√x");
        assert_eq!(math_text(r"\sqrt[3]{x}", false), "³√x");
        assert_eq!(math_text(r"\bigsqcup_{j}", true), "⊔j");

        let runs = parse_math(r"A_{ij}", false);
        assert!(
            runs.iter()
                .any(|run| run.text == "ij" && run.script == Some(MathScript::Sub))
        );
        let runs = parse_math(r"x^{2n+1}", false);
        assert_eq!(runs_text(&runs), "x²ⁿ⁺¹");
        assert!(runs.iter().all(|run| run.script.is_none()));
    }

    #[test]
    fn math_handles_greek_text_and_unknown_commands() {
        assert_eq!(math_text(r"\alpha + \beta = \Gamma", false), "α + β = Γ");
        assert_eq!(math_text(r"\text{if } x > 0", false), "if x > 0");
        assert_eq!(math_text(r"\foo{bar}", false), "foo bar");
        assert_eq!(math_text(r"\hat{x}", false), "x\u{0302}");
        let runs = parse_math(r"\vec{F}", false);
        assert!(runs.iter().any(|run| run.text == "F" && run.bold));
        assert_eq!(math_text(r"\frac{\partial f}{\partial x}", true), "∂f/∂x");
    }

    #[test]
    fn inline_layout_renders_inline_math_and_keeps_markdown() {
        let pal = theme::palette(false);
        let job = inline_layout_job(
            r"Let \(\mathcal E\) be a set, $A\setminus B=A\cap B^c$ and $x^2_1$ with **bold**, *italic*, and `code`.",
            fonts::ui(13.0),
            fonts::ui_medium(13.0),
            pal.text,
            pal.accent_text,
            pal.ink,
            pal.input_bg,
            pal.hairline_soft,
            fonts::mono(12.0),
        );
        assert_eq!(
            job.text,
            "Let E be a set, A \\ B = A ∩ Bᶜ and x²₁ with bold, italic, and code."
        );
        for raw in ["\\(", "\\)", "$", "\\setminus", "\\cap"] {
            assert!(!job.text.contains(raw), "raw token {raw} in {}", job.text);
        }
        assert!(
            job.sections
                .iter()
                .any(|section| section.format.font_id == fonts::ui_medium(13.0))
        );
        assert!(
            job.sections
                .iter()
                .any(|section| section.format.background == pal.input_bg)
        );
    }

    #[test]
    fn inline_layout_keeps_currency_and_unmatched_markers() {
        let pal = theme::palette(false);
        let job = inline_layout_job(
            "It costs $5 and $10 for $x^2$ (2 * 3), then $y$.",
            fonts::ui(13.0),
            fonts::ui_medium(13.0),
            pal.text,
            pal.accent_text,
            pal.ink,
            pal.input_bg,
            pal.hairline_soft,
            fonts::mono(12.0),
        );
        assert_eq!(job.text, "It costs $5 and $10 for x² (2 * 3), then y.");
    }

    #[test]
    fn inline_markdown_handles_emphasis_escapes_and_math_symbols() {
        let pal = theme::palette(false);
        let job = inline_markdown_job(
            "2*3*4 and 4*5, *real italic*, **bold *nested* bold**, \\*literal\\*, `a*b`, ∅ ⊂ X, [docs](https://example.com), ~~gone~~, $\\varnothing \\subseteq X$",
            &pal,
            13.0,
            13.0,
            pal.text,
        );
        let text = &job.text;
        assert!(text.contains("2*3*4 and 4*5"), "{text}");
        assert!(text.contains("real italic"), "{text}");
        assert!(text.contains("bold nested bold"), "{text}");
        assert!(text.contains("*literal*"), "{text}");
        assert!(text.contains("a*b"), "{text}");
        assert!(text.contains("∅ ⊂ X"), "{text}");
        assert!(text.contains("docs"), "{text}");
        assert!(!text.contains("https://example.com"), "{text}");
        assert!(text.contains("gone"), "{text}");
        assert!(
            job.sections
                .iter()
                .filter(|section| section.format.italics)
                .count()
                >= 2,
            "italic formatting must be applied, not stripped: {text}"
        );
        assert!(
            job.sections
                .iter()
                .any(|section| section.format.strikethrough != egui::Stroke::NONE),
            "strikethrough missing"
        );
        assert!(
            job.sections
                .iter()
                .any(|section| section.format.color == pal.accent_text),
            "link should use the accent text token"
        );
    }

    #[test]
    fn markdown_link_spans_keep_urls_and_balanced_parentheses() {
        let pal = theme::palette(false);
        let text = "See [arXiv:2511.02864](https://arxiv.org/abs/2511.02864), [Matrix (math)](https://en.wikipedia.org/wiki/Matrix_(mathematics)), [titled](https://example.com/a \"A (title)\"), <https://example.org/auto>, [**bold** link](https://bold.example/x), and [bad](javascript:alert(1)).";
        let (job, links) = inline_layout_job_with_links(
            text,
            fonts::ui(13.0),
            fonts::ui_medium(13.0),
            pal.text,
            pal.accent_text,
            pal.ink,
            pal.input_bg,
            pal.hairline_soft,
            fonts::mono(12.0),
        );
        let chars: Vec<char> = job.text.chars().collect();
        let span_text = |span: &LinkSpan| chars[span.start..span.end].iter().collect::<String>();
        assert_eq!(links.len(), 5, "{links:?}\n{}", job.text);
        assert_eq!(span_text(&links[0]), "arXiv:2511.02864");
        assert_eq!(links[0].url, "https://arxiv.org/abs/2511.02864");
        assert_eq!(span_text(&links[1]), "Matrix (math)");
        assert_eq!(
            links[1].url,
            "https://en.wikipedia.org/wiki/Matrix_(mathematics)"
        );
        assert_eq!(span_text(&links[2]), "titled");
        assert_eq!(links[2].url, "https://example.com/a");
        assert_eq!(span_text(&links[3]), "https://example.org/auto");
        assert_eq!(links[3].url, "https://example.org/auto");
        assert_eq!(span_text(&links[4]), "bold link");
        assert_eq!(links[4].url, "https://bold.example/x");
        assert!(job.text.contains("and bad."), "{}", job.text);
        for link in &links {
            assert!(link.start < link.end && link.end <= chars.len());
            assert!(
                !link.url.contains("javascript:"),
                "non-http destination must not become clickable: {link:?}"
            );
        }
        assert!(is_web_destination("https://example.com/a"));
        assert!(is_web_destination("HTTP://example.com"));
        for rejected in [
            "",
            "javascript:alert(1)",
            "ftp://example.com/file",
            "file:///C:/x",
            "https://",
            "https:///path",
            "https://example.com/a b",
            "relative/path",
        ] {
            assert!(!is_web_destination(rejected), "{rejected:?}");
        }
    }

    #[test]
    fn link_at_hits_the_exact_glyphs_of_a_link_label() {
        let pal = theme::palette(false);
        let (mut job, links) = inline_layout_job_with_links(
            "Go to [the paper](https://arxiv.org/abs/2511.02864) now.",
            fonts::ui(13.0),
            fonts::ui_medium(13.0),
            pal.text,
            pal.accent_text,
            pal.ink,
            pal.input_bg,
            pal.hairline_soft,
            fonts::mono(12.0),
        );
        job.wrap.break_anywhere = true;
        job.wrap.max_width = 400.0;
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].url, "https://arxiv.org/abs/2511.02864");
        let ctx = egui::Context::default();
        let mut laid_out = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            laid_out = Some(ui.fonts_mut(|fonts| fonts.layout_job(job.clone())));
        });
        output.textures_delta.clear();
        let galley = laid_out.expect("galley");
        let row = galley.rows.first().expect("a text row");
        let y = row.rect().center().y;
        let centre_x = |index: usize| {
            let glyph = &row.glyphs[index];
            row.pos.x + glyph.pos.x + glyph.advance_width * 0.5
        };
        assert_eq!(links[0].start, 6);
        assert_eq!(links[0].end, 15);
        // Every glyph of "the paper" is inside the link, including the very
        // left and right pixels of the first and last glyph.
        for index in links[0].start..links[0].end {
            let glyph = &row.glyphs[index];
            let left = row.pos.x + glyph.pos.x;
            let right = left + glyph.advance_width;
            assert_eq!(
                link_at(vec2(left + 0.1, y), &galley, &links),
                Some(0),
                "left edge of glyph {index}"
            );
            assert_eq!(
                link_at(vec2(right - 0.1, y), &galley, &links),
                Some(0),
                "right edge of glyph {index}"
            );
        }
        // The space before and the word after are not part of the link.
        assert_eq!(link_at(vec2(centre_x(5), y), &galley, &links), None);
        assert_eq!(link_at(vec2(centre_x(15), y), &galley, &links), None);
        assert_eq!(link_at(vec2(centre_x(0), y), &galley, &links), None);
        // Vertical positions outside the row do not hit.
        assert_eq!(
            link_at(
                vec2(centre_x(6), row.rect().bottom() + 2.0),
                &galley,
                &links
            ),
            None
        );
    }

    #[test]
    fn clicking_a_markdown_link_reports_its_url() {
        let pal = theme::palette(false);
        let (mut job, links) = inline_layout_job_with_links(
            "Go to [the paper](https://arxiv.org/abs/2511.02864) now.",
            fonts::ui(13.0),
            fonts::ui_medium(13.0),
            pal.text,
            pal.accent_text,
            pal.ink,
            pal.input_bg,
            pal.hairline_soft,
            fonts::mono(12.0),
        );
        job.wrap.break_anywhere = true;
        assert_eq!(links.len(), 1);
        let ctx = egui::Context::default();
        let run = |events: Vec<egui::Event>,
                   anchor: &mut Option<egui::Pos2>,
                   other: &mut Option<egui::Pos2>,
                   clicked: &mut Option<String>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(600.0, 200.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let galley = wrapped_label_galley(ui, job.clone());
                let response = ui.add(egui::Label::new(Arc::clone(&galley)).selectable(true));
                let row = &galley.rows[0];
                if anchor.is_none() {
                    let glyph = &row.glyphs[links[0].start + 2];
                    let local = vec2(
                        row.pos.x + glyph.pos.x + glyph.advance_width * 0.5,
                        row.rect().center().y,
                    );
                    *anchor = Some(response.rect.min + local);
                    let first = &row.glyphs[0];
                    let local = vec2(
                        row.pos.x + first.pos.x + first.advance_width * 0.5,
                        row.rect().center().y,
                    );
                    *other = Some(response.rect.min + local);
                }
                if let Some(url) = clicked_inline_link(ui, &response, &galley, &links) {
                    *clicked = Some(url.to_string());
                }
            });
            output.textures_delta.clear();
        };
        let press = |pos: egui::Pos2, pressed: bool| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let mut anchor = None;
        let mut other = None;
        let mut clicked = None;
        run(Vec::new(), &mut anchor, &mut other, &mut clicked);
        let anchor = anchor.expect("link anchor");
        let other = other.expect("non-link anchor");

        // Press and release on the link reports that link's URL on release.
        let mut seen_anchor: Option<egui::Pos2> = None;
        let mut seen_other: Option<egui::Pos2> = None;
        run(
            press(anchor, true),
            &mut seen_anchor,
            &mut seen_other,
            &mut clicked,
        );
        assert_eq!(clicked, None, "nothing opens on press alone");
        run(press(anchor, false), &mut None, &mut None, &mut clicked);
        assert_eq!(clicked.as_deref(), Some("https://arxiv.org/abs/2511.02864"));

        // Press and release on ordinary text reports no link.
        clicked = None;
        run(
            press(other, true),
            &mut seen_anchor,
            &mut seen_other,
            &mut clicked,
        );
        run(
            press(other, false),
            &mut seen_anchor,
            &mut seen_other,
            &mut clicked,
        );
        assert_eq!(clicked, None);
    }

    #[test]
    fn markdown_visible_text_matches_highlighted_rendering() {
        let text = "## Heading **bold**\n\nHello *world* with $x^2$ and `code`.\n\n- one item\n\n> quoted angle\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n```\nlet x = 1;\n```\n\n$$\n\\alpha + \\beta\n$$";
        let visible = markdown_visible_text(text);
        assert!(visible.contains("Heading bold"), "{visible}");
        assert!(
            visible.contains("Hello world with x² and code."),
            "{visible}"
        );
        assert!(visible.contains("one item"), "{visible}");
        assert!(visible.contains("quoted angle"), "{visible}");
        assert!(visible.contains("let x = 1;"), "{visible}");
        assert!(visible.contains("α + β"), "{visible}");
        assert!(!visible.contains("**"), "{visible}");
        assert_eq!(crate::find::count_matches(&visible, "world"), 1);
        assert_eq!(crate::find::count_matches(&visible, "angle"), 1);

        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let pal = theme::palette(false);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(700.0, 900.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            ui.set_width(680.0);
            markdown_ui_scaled_find(
                ui,
                &pal,
                "Hello **bold world** and another world.",
                1.0,
                "world",
                Some(0),
            );
        });
        let mut backgrounds = Vec::new();
        fn collect_bg(shape: &egui::epaint::Shape, out: &mut Vec<Color32>) {
            match shape {
                egui::epaint::Shape::Text(text) => {
                    for section in &text.galley.job.sections {
                        out.push(section.format.background);
                    }
                }
                egui::epaint::Shape::Vec(list) => {
                    for child in list {
                        collect_bg(child, out);
                    }
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            collect_bg(&clipped.shape, &mut backgrounds);
        }
        output.textures_delta.clear();
        assert!(backgrounds.contains(&pal.accent), "current match highlight");
        assert!(
            backgrounds.contains(&pal.accent_soft),
            "other match highlight"
        );
    }

    #[test]
    fn display_math_collection_handles_same_line_and_multiline() {
        let mut lines = ["x + y", "\\]", "after"].into_iter();
        let (content, trailing) = collect_display_math("\\[", 0, DisplayDelim::Bracket, &mut lines);
        assert_eq!(content.trim(), "x + y");
        assert_eq!(trailing, None);
        assert_eq!(lines.next(), Some("after"));

        let mut no_lines = std::iter::empty();
        let (content, trailing) = collect_display_math(
            "Result \\[ x = 1 \\] done",
            7,
            DisplayDelim::Bracket,
            &mut no_lines,
        );
        assert_eq!(content.trim(), "x = 1");
        assert_eq!(trailing.as_deref(), Some(" done"));

        let mut lines = ["a = b", "c = d", "$$", "tail"].into_iter();
        let (content, trailing) =
            collect_display_math("$$", 0, DisplayDelim::DoubleDollar, &mut lines);
        assert_eq!(content.trim(), "a = b\nc = d");
        assert_eq!(trailing, None);
        assert_eq!(lines.next(), Some("tail"));
    }

    #[test]
    fn markdown_renders_display_math_and_plain_prose() {
        let pal = theme::palette(false);
        let out = render_markdown(
            &pal,
            "Here is the identity:\n\\[ A\\setminus B=A\\cap B^c=\\bigsqcup_{j} (A\\cap C_j). \\]\nAfter.",
        );
        assert!(out.contains("Here is the identity:"));
        assert!(out.contains("A \\ B = A ∩ Bᶜ = ⊔j (A ∩ Cj)."));
        assert!(out.contains("After."));
        assert!(!out.contains("\\["));
        assert!(!out.contains("\\bigsqcup"));

        let out = render_markdown(&pal, "Compute:\n$$\nA\\setminus B\n= A\\cap B^c\n$$\nDone.");
        assert!(out.contains("Compute:"));
        assert!(out.contains("A \\ B = A ∩ Bᶜ"));
        assert!(out.contains("Done."));
        assert!(!out.contains("$$"));

        let out = render_markdown(&pal, "Before \\[ x^2 + y^2 = z^2 \\] after.");
        assert!(out.contains("Before"));
        assert!(out.contains("x² + y² = z²"));
        assert!(out.contains("after."));
        assert!(!out.contains("\\["));

        let (out, rects) = render_markdown_full(&pal, "\\[ x^2 + y^2 = z^2 \\]");
        assert!(out.contains("x² + y² = z²"));
        assert!(
            rects.iter().any(|(fill, stroke, width)| {
                *fill == pal.input_bg && *stroke == pal.hairline_soft && (*width - 1.0).abs() < 0.01
            }),
            "display math should sit in an input_bg well with a hairline_soft border"
        );

        let (out, rects) = render_markdown_full(&pal, "Plain assistant prose with no box.");
        assert!(out.contains("Plain assistant prose with no box."));
        assert!(
            !rects.iter().any(|(fill, _, _)| {
                *fill == pal.input_bg || *fill == pal.surface || *fill == pal.surface_alt
            }),
            "plain assistant prose must not be wrapped in a card"
        );
    }

    #[test]
    fn markdown_keeps_code_blocks_tables_and_quotes() {
        let pal = theme::palette(false);
        let markdown = "| Set | Symbol |\n| --- | --- |\n| Union | $\\cup$ |\n\n```\n\\(not math\\)\n```\n\n> quote with $x^2$\n\n- item $\\alpha$\n1. first $\\beta$";
        let out = render_markdown(&pal, markdown);
        assert!(out.contains("Set"));
        assert!(out.contains("Symbol"));
        assert!(out.contains("Union"));
        assert!(out.contains("∪"));
        assert!(!out.contains("---"));
        assert!(out.contains("\\(not math\\)"));
        assert!(out.contains("quote with x²"));
        assert!(out.contains("item α"));
        assert!(out.contains("first β"));
    }

    #[test]
    fn markdown_streams_unclosed_display_math() {
        let pal = theme::palette(false);
        let out = render_markdown(&pal, "Working:\n\\[\nA\\cap B");
        assert!(out.contains("Working:"));
        assert!(out.contains("A ∩ B"));
        assert!(!out.contains("\\["));
    }

    #[test]
    fn parse_history_separates_file_chips_from_question_text() {
        let history = vec![
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "input_text", "text": "Compare these."},
                    {"type": "input_text", "text": "Attached file \"notes.md\" (Text · 4 KB):\nsecret file body"},
                    {"type": "input_text", "text": "Attached file \"chapter.pdf\" (PDF · 3 pages):\npage one text"},
                    {"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgo="}
                ]
            }),
            serde_json::json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "First answer."}]
            }),
            serde_json::json!({"role": "user", "content": "Plain question"}),
            serde_json::json!({
                "role": "user",
                "content": [
                    {"type": "input_text", "text": "Attached file \"only.txt\" (Text · 9 B):\ncontents"}
                ]
            }),
        ];
        let entries = parse_history(&history);
        assert_eq!(entries.len(), 4);
        match &entries[0] {
            ChatEntry::User {
                text,
                images,
                files,
            } => {
                assert_eq!(text, "Compare these.");
                assert_eq!(images.len(), 1);
                assert_eq!(files.len(), 2);
                assert_eq!(files[0].name, "notes.md");
                assert_eq!(files[0].kind, "Text");
                assert_eq!(files[0].detail, "4 KB");
                assert_eq!(files[1].name, "chapter.pdf");
                assert_eq!(files[1].detail, "3 pages");
                assert!(!text.contains("secret file body"));
                assert!(!text.contains("page one text"));
            }
            other => panic!("unexpected first entry: {other:?}"),
        }
        assert!(
            matches!(&entries[1], ChatEntry::Assistant { text, .. } if text == "First answer.")
        );
        match &entries[2] {
            ChatEntry::User {
                text,
                images,
                files,
            } => {
                assert_eq!(text, "Plain question");
                assert!(images.is_empty());
                assert!(files.is_empty());
            }
            other => panic!("unexpected plain entry: {other:?}"),
        }
        match &entries[3] {
            ChatEntry::User {
                text,
                images,
                files,
            } => {
                assert_eq!(text, "");
                assert!(images.is_empty());
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].name, "only.txt");
            }
            other => panic!("unexpected file-only entry: {other:?}"),
        }
    }

    #[test]
    fn math_parser_handles_deep_nesting_without_overflow() {
        let input = format!("{}x{}", "\\frac{1}{".repeat(200), "}".repeat(200));
        let runs = parse_math(&input, false);
        assert!(runs.iter().any(|run| run.text.contains('x')));
    }

    #[test]
    fn parse_history_hides_the_title_tool_call() {
        let history = vec![
            serde_json::json!({"role": "user", "content": "Explain the proof."}),
            serde_json::json!({
                "type": "function_call",
                "call_id": "call_t",
                "name": crate::ai::tools::TITLE_TOOL_NAME,
                "arguments": "{\"title\":\"Cardiac cycle proof\"}"
            }),
            serde_json::json!({
                "type": "function_call_output",
                "call_id": "call_t",
                "output": "Conversation title recorded."
            }),
            serde_json::json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "Here is the proof."}]
            }),
        ];
        let entries = parse_history(&history);
        assert_eq!(entries.len(), 2);
        assert!(matches!(&entries[0], ChatEntry::User { .. }));
        assert!(
            matches!(&entries[1], ChatEntry::Assistant { text, .. } if text == "Here is the proof.")
        );
    }

    #[test]
    fn parse_history_attaches_turn_timing_and_formats_elapsed() {
        let history = vec![
            serde_json::json!({"role": "user", "content": "Check page 4."}),
            serde_json::json!({
                "type": "reasoning",
                "summary": [{"type": "summary_text", "text": "Look up the page."}]
            }),
            serde_json::json!({
                "type": "function_call",
                "call_id": "call_1",
                "name": "get_page_text",
                "arguments": "{\"page\":4}"
            }),
            serde_json::json!({
                "type": "function_call_output",
                "call_id": "call_1",
                "output": "Page 4 text."
            }),
            serde_json::json!({
                "role": "assistant",
                "content": "The answer is on page 4."
            }),
            crate::ai::responses::turn_timing_item(7000),
            serde_json::json!({"role": "user", "content": "Next."}),
            serde_json::json!({"role": "assistant", "content": "Second answer."}),
        ];
        let entries = parse_history(&history);
        assert_eq!(entries.len(), 6);
        match &entries[3] {
            ChatEntry::Assistant {
                text, duration_ms, ..
            } => {
                assert_eq!(text, "The answer is on page 4.");
                assert_eq!(*duration_ms, Some(7000));
            }
            other => panic!("unexpected final assistant entry: {other:?}"),
        }
        match &entries[5] {
            ChatEntry::Assistant {
                text, duration_ms, ..
            } => {
                assert_eq!(text, "Second answer.");
                assert_eq!(*duration_ms, None);
            }
            other => panic!("unexpected second assistant entry: {other:?}"),
        }
        assert_eq!(format_elapsed_ms(0), "1s");
        assert_eq!(format_elapsed_ms(7_400), "7s");
        assert_eq!(format_elapsed_ms(65_000), "1m 5s");
        assert_eq!(format_elapsed_ms(3_600_000), "1h 0m");
    }

    #[test]
    fn parse_history_renders_workflow_cards_and_hides_hidden_turns() {
        let deck = crate::ai::workflow::PresentationDeck {
            id: "deck-1".to_string(),
            title: "Proof walkthrough".to_string(),
            document_path: r"C:\Books\Bio.pdf".to_string(),
            document_title: "Bio".to_string(),
            slides: vec![crate::ai::workflow::PresentationSlide {
                title: Some("Start".to_string()),
                explanation: "Look at the definition.".to_string(),
                page: 3,
                overlays: Vec::new(),
                focus: None,
                fit_region: None,
            }],
            created_at: 1,
        };
        let history = vec![
            serde_json::json!({"role": "user", "content": "@presentation explain it"}),
            serde_json::json!({"type": "reasoning", "summary": [{"text": "Planning the deck"}]}),
            serde_json::json!({"role": "assistant", "content": "Here is the deck."}),
            crate::ai::workflow::presentation_history_item(&deck),
            crate::ai::workflow::quiz_setup_history_item("quiz-1"),
            crate::ai::workflow::hidden_turn_history_item(),
            crate::ai::workflow::hidden_user_history_item("Generate question 1"),
            serde_json::json!({
                "type": "function_call",
                "call_id": "call_q1",
                "name": "quiz_ask_question",
                "arguments": "{}"
            }),
            serde_json::json!({
                "type": "function_call_output",
                "call_id": "call_q1",
                "output": "Question 1 is shown."
            }),
            serde_json::json!({"role": "assistant", "content": "hidden internal text"}),
            crate::ai::workflow::quiz_attempt_history_item("quiz-1", "attempt-1"),
            crate::ai::workflow::hidden_turn_history_item(),
            crate::ai::workflow::hidden_user_history_item("Grade the answer"),
            serde_json::json!({"role": "assistant", "content": "hidden grade text"}),
            serde_json::json!({"role": "user", "content": "Visible follow-up"}),
            serde_json::json!({"role": "assistant", "content": "Visible reply"}),
            crate::ai::workflow::quiz_attempt_history_item("quiz-1", "attempt-2"),
        ];
        let entries = parse_history(&history);
        assert_eq!(entries.len(), 8, "{entries:?}");
        assert!(
            matches!(&entries[0], ChatEntry::User { text, .. } if text == "@presentation explain it")
        );
        assert!(
            matches!(
                &entries[1],
                ChatEntry::Assistant {
                    text,
                    reasoning,
                    ..
                } if text.is_empty() && reasoning == "Planning the deck"
            ),
            "workflow card turns suppress assistant prose but keep the work log: {:?}",
            entries[1]
        );
        match &entries[2] {
            ChatEntry::Presentation(parsed) => {
                assert_eq!(parsed.id, "deck-1");
                assert_eq!(parsed.slides.len(), 1);
                assert_eq!(parsed.slides[0].page, 3);
            }
            other => panic!("unexpected deck entry: {other:?}"),
        }
        assert!(matches!(&entries[3], ChatEntry::QuizSetup { quiz_id } if quiz_id == "quiz-1"));
        assert!(
            matches!(&entries[4], ChatEntry::QuizAttempt { quiz_id, attempt_id } if quiz_id == "quiz-1" && attempt_id == "attempt-1")
        );
        assert!(matches!(&entries[5], ChatEntry::User { text, .. } if text == "Visible follow-up"));
        assert!(
            matches!(&entries[6], ChatEntry::Assistant { text, .. } if text == "Visible reply")
        );
        assert!(
            matches!(&entries[7], ChatEntry::QuizAttempt { quiz_id, attempt_id } if quiz_id == "quiz-1" && attempt_id == "attempt-2")
        );
        let dump = format!("{entries:?}");
        assert!(!dump.contains("hidden internal text"));
        assert!(!dump.contains("hidden grade text"));
        assert!(!dump.contains("quiz_ask_question"));
        assert!(!dump.contains("Question 1 is shown"));
    }

    #[test]
    fn scaled_markdown_scales_fonts() {
        fn collect_fonts(shape: &egui::epaint::Shape, out: &mut Vec<egui::FontId>) {
            match shape {
                egui::epaint::Shape::Text(text) => {
                    for section in &text.galley.job.sections {
                        out.push(section.format.font_id.clone());
                    }
                }
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect_fonts(shape, out);
                    }
                }
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let pal = theme::palette(false);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(780.0, 1200.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(780.0);
            markdown_ui_scaled(
                ui,
                &pal,
                "# Heading\n\nBody with **bold** and $x$.\n\n```\ncode\n```",
                1.5,
            );
        });
        let mut fonts = Vec::new();
        for clipped in &output.shapes {
            collect_fonts(&clipped.shape, &mut fonts);
        }
        output.textures_delta.clear();
        assert!(fonts.contains(&fonts::ui(19.5)), "{fonts:?}");
        assert!(fonts.contains(&fonts::ui_medium(19.5)), "{fonts:?}");
        assert!(fonts.contains(&fonts::ui_medium(36.0)), "{fonts:?}");
        assert!(fonts.contains(&fonts::mono(18.0)), "{fonts:?}");
    }

    #[test]
    fn markdown_headings_expose_real_size_hierarchy() {
        fn collect_fonts(shape: &egui::epaint::Shape, out: &mut Vec<egui::FontId>) {
            match shape {
                egui::epaint::Shape::Text(text) => {
                    for section in &text.galley.job.sections {
                        out.push(section.format.font_id.clone());
                    }
                }
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect_fonts(shape, out);
                    }
                }
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let pal = theme::palette(false);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(780.0, 1600.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(780.0);
            markdown_ui_scaled(
                ui,
                &pal,
                "# One\n\n## Two\n\n### Three\n\n#### Four\n\nBody.",
                1.0,
            );
        });
        let mut fonts = Vec::new();
        for clipped in &output.shapes {
            collect_fonts(&clipped.shape, &mut fonts);
        }
        output.textures_delta.clear();
        assert!(fonts.contains(&fonts::ui_medium(24.0)), "{fonts:?}");
        assert!(fonts.contains(&fonts::ui_medium(20.0)), "{fonts:?}");
        assert!(fonts.contains(&fonts::ui_medium(16.5)), "{fonts:?}");
        assert!(fonts.contains(&fonts::ui_medium(14.5)), "{fonts:?}");
        assert!(fonts.contains(&fonts::ui(13.0)), "{fonts:?}");
    }

    #[test]
    fn markdown_renders_jpdf_visual_blocks_and_visible_text() {
        let markdown = "## Diagram\n\n```jpdf-visual\n{\"kind\":\"cards\",\"title\":\"Parts\",\"items\":[{\"title\":\"Alpha\",\"body\":\"First *part*\"}]}\n```\n\nAfter.";
        let visible = markdown_visible_text(markdown);
        assert!(visible.contains("Diagram"), "{visible}");
        assert!(visible.contains("Parts"), "{visible}");
        assert!(visible.contains("Alpha"), "{visible}");
        assert!(visible.contains("First part"), "{visible}");
        assert!(visible.contains("After."), "{visible}");
        assert!(!visible.contains("\"kind\""), "{visible}");
        let pal = theme::palette(false);
        let (rendered, _) = render_markdown_full(&pal, markdown);
        assert!(rendered.contains("Diagram"), "{rendered}");
        assert!(rendered.contains("Parts"), "{rendered}");
        assert!(rendered.contains("Alpha"), "{rendered}");
        assert!(!rendered.contains("\"kind\""), "{rendered}");

        let invalid = "```jpdf-visual\n{\"kind\":\"nope\"}\n```";
        let visible = markdown_visible_text(invalid);
        assert!(visible.contains("\"kind\""), "{visible}");
        let (rendered, _) = render_markdown_full(&pal, invalid);
        assert!(rendered.contains("nope"), "{rendered}");
    }

    #[test]
    fn parse_history_places_consumed_steer_above_the_work_run() {
        let history = vec![
            serde_json::json!({"role": "user", "content": "Explain."}),
            serde_json::json!({"role": "assistant", "content": "First thought."}),
            serde_json::json!({
                "type": "function_call",
                "call_id": "call_1",
                "name": "get_outline",
                "arguments": "{}"
            }),
            serde_json::json!({
                "type": "function_call_output",
                "call_id": "call_1",
                "output": "outline"
            }),
            crate::ai::workflow::steer_user_history_item(),
            serde_json::json!({"role": "user", "content": "Focus on chapter 2."}),
            serde_json::json!({"role": "assistant", "content": "Final answer."}),
            crate::ai::responses::turn_timing_item(7000),
        ];
        let entries = parse_history(&history);
        assert_eq!(entries.len(), 5, "{entries:?}");
        assert_eq!(entries[0].clone_user_text().as_deref(), Some("Explain."));
        assert_eq!(
            entries[1].clone_user_text().as_deref(),
            Some("Focus on chapter 2."),
            "the consumed steer sits above the turn's work"
        );
        assert!(matches!(
            &entries[2],
            ChatEntry::Assistant { text, .. } if text == "First thought."
        ));
        assert!(matches!(&entries[3], ChatEntry::ToolCall { .. }));
        assert!(matches!(
            &entries[4],
            ChatEntry::Assistant {
                text,
                duration_ms,
                ..
            } if text == "Final answer." && *duration_ms == Some(7000)
        ));
    }

    #[test]
    fn parse_history_turns_visual_tool_images_into_transcript_entries() {
        let history = vec![
            serde_json::json!({"role": "user", "content": "Show the figure."}),
            serde_json::json!({
                "type": "function_call",
                "call_id": "call_img",
                "name": "show_pdf_image",
                "arguments": "{\"page\":4,\"caption\":\"A figure\"}"
            }),
            serde_json::json!({
                "type": "function_call_output",
                "call_id": "call_img",
                "output": [
                    {"type": "input_text", "text": "Rendered page 4."},
                    {"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgo="}
                ]
            }),
            crate::ai::workflow::ai_image_history_item(
                "call_img",
                Some("A figure"),
                Some("Page 4"),
            ),
            serde_json::json!({"role": "assistant", "content": "Here is the figure."}),
        ];
        let entries = parse_history(&history);
        let image = entries
            .iter()
            .find_map(|entry| match entry {
                ChatEntry::Image {
                    image,
                    caption,
                    source,
                } => Some((image, caption, source)),
                _ => None,
            })
            .expect("visual image entry");
        assert_eq!(image.0.media_type, "image/png");
        assert_eq!(image.0.base64.as_ref(), "iVBORw0KGgo=");
        assert_eq!(image.1.as_deref(), Some("A figure"));
        assert_eq!(image.2.as_deref(), Some("Page 4"));
        assert!(entries.iter().any(|entry| {
            matches!(entry, ChatEntry::ToolCall { output_images, .. } if *output_images == 1)
        }));
        assert!(
            entries
                .iter()
                .any(|entry| matches!(entry, ChatEntry::Assistant { text, .. } if text == "Here is the figure."))
        );
    }

    #[test]
    fn tool_image_counts_borrow_the_history_payload() {
        let output = serde_json::json!([
            {"type": "input_text", "text": "Rendered."},
            {"type": "input_image", "image_url": "data:image/jpeg;base64,AABB"},
            {"type": "input_image", "image_url": "data:image/png;base64,"}
        ]);
        let (text, images) = content_parts(&output);
        assert_eq!(text, "Rendered.");
        assert_eq!(images, [("image/jpeg", "AABB")]);
        let url = output[1]["image_url"].as_str().unwrap();
        assert_eq!(
            images[0].1.as_ptr(),
            url.split_once(',').unwrap().1.as_ptr()
        );
    }

    #[test]
    fn stale_queued_image_decodes_are_released() {
        let ctx = egui::Context::default();
        let mut cache = ImageTextureCache::default();
        let gif = ImageAttachment::new(
            "pixel.gif",
            "image/gif",
            "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7",
        );
        cache.frame = 10;
        let key = ImageKey::Thumbnail(gif.hash);
        cache.wanted.insert(key, 1);
        cache.pending.insert(key);
        cache.queue.push_back((key, gif));
        cache.poll(&ctx);
        assert!(cache.queue.is_empty());
        assert!(!cache.pending.contains(&key));
        // A later visible pass can request the same image again.
        assert!(cache.pending.insert(key));
    }

    #[test]
    fn large_source_is_downsampled_before_thumbnail_upload() {
        // A solid 1-bit PNG exercises the previous >16 MP regression cheaply.
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 4096, 4096);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::One);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&vec![0; 4096 * 512]).unwrap();
        }
        let image = ImageAttachment::from_png_bytes("large.png", &png);
        let decoded = decode_image(&image, THUMBNAIL_SIDE as u32).unwrap();
        assert_eq!(decoded.source, [4096, 4096]);
        assert_eq!(decoded.pixels.resolution(), [1024, 1024]);
        assert_eq!(
            thumbnail_display_size(decoded.source, 42.0, 42.0),
            vec2(42.0, 42.0)
        );
    }

    #[test]
    fn lightbox_releases_only_its_larger_texture() {
        let ctx = egui::Context::default();
        let mut cache = ImageTextureCache::default();
        let thumbnail = ImageKey::Thumbnail(42);
        let lightbox = ImageKey::Lightbox(42);
        for (key, side) in [(thumbnail, 2), (lightbox, 8)] {
            let image = egui::ColorImage::filled([side, side], Color32::WHITE);
            cache.insert(
                key,
                Some(ctx.load_texture("image", image, TextureOptions::LINEAR)),
            );
            cache.wanted.insert(key, 0);
        }
        assert_eq!(cache.byte_total, (4 + 64) * 4);
        for _ in 0..3 {
            cache.poll(&ctx);
        }
        assert_eq!(cache.byte_total, 4 * 4);
        assert!(cache.get(lightbox).is_none());
        assert!(cache.get(thumbnail).flatten().is_some());
    }

    #[test]
    fn decode_image_supports_non_png_formats() {
        let gif = ImageAttachment::new(
            "pixel.gif",
            "image/gif",
            "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7",
        );
        let decoded = decode_image(&gif, THUMBNAIL_SIDE as u32).expect("gif decodes");
        assert_eq!(decoded.pixels.resolution(), [1, 1]);
        let unknown = ImageAttachment::new("file.bin", "image/tiff", "AAAA");
        assert!(decode_image(&unknown, THUMBNAIL_SIDE as u32).is_none());
    }
}
