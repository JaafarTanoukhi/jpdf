//! Chat/UI helpers for the AI tab: history parsing into renderable entries,
//! lightweight Markdown rendering and PNG thumbnail caching.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontId, RichText, Sense, TextFormat, TextureHandle,
    TextureOptions, Ui, pos2, vec2,
};
use serde_json::Value;

use crate::ai::responses::{FileAttachmentHeader, ImageAttachment, parse_file_attachment_header};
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
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
        output_text: Option<String>,
        output_images: usize,
        is_error: bool,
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
    pub text: String,
    pub reasoning: String,
    pub tools: Vec<LiveTool>,
}

impl LiveTurn {
    pub fn new(turn_id: u64) -> Self {
        Self {
            turn_id,
            text: String::new(),
            reasoning: String::new(),
            tools: Vec::new(),
        }
    }
}

pub fn text_from_content(content: &Value) -> (String, Vec<ImageAttachment>) {
    match content {
        Value::String(text) => (text.clone(), Vec::new()),
        Value::Array(parts) => {
            let mut texts = Vec::new();
            let mut images = Vec::new();
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("input_text") | Some("output_text") | Some("text") => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            texts.push(text.to_string());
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

    let flush_assistant = |entries: &mut Vec<ChatEntry>, run: &mut Option<(String, String)>| {
        if let Some((reasoning, text)) = run.take()
            && (!reasoning.trim().is_empty() || !text.trim().is_empty())
        {
            entries.push(ChatEntry::Assistant { text, reasoning });
        }
    };

    for item in history {
        let item_type = item.get("type").and_then(Value::as_str);
        if item_type == Some("additional_tools") {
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
        if item_type == Some("message") || item.get("role").and_then(Value::as_str) == Some("assistant") {
            if item.get("role").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let (text, _) = text_from_content(item.get("content").unwrap_or(&Value::Null));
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
            flush_assistant(&mut entries, &mut assistant_run);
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
            let (text, images) = text_from_content(item.get("output").unwrap_or(&Value::Null));
            let is_error = text.starts_with("Error:");
            let text = text.strip_prefix("Error: ").unwrap_or(&text).to_string();
            if let Some(index) = tool_index.get(&call_id).copied()
                && let Some(ChatEntry::ToolCall {
                    output_text,
                    output_images,
                    is_error: entry_error,
                    ..
                }) = entries.get_mut(index)
            {
                *output_text = Some(text);
                *output_images = images.len();
                *entry_error = is_error;
            }
            continue;
        }
        match item.get("role").and_then(Value::as_str) {
            Some("user") => {
                flush_assistant(&mut entries, &mut assistant_run);
                let (text, images, files) =
                    user_content_from_content(item.get("content").unwrap_or(&Value::Null));
                if !text.trim().is_empty() || !images.is_empty() || !files.is_empty() {
                    entries.push(ChatEntry::User {
                        text,
                        images,
                        files,
                    });
                }
            }
            Some("assistant") => {
                let (text, _) = text_from_content(item.get("content").unwrap_or(&Value::Null));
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
    flush_assistant(&mut entries, &mut assistant_run);
    entries
}

pub fn image_hash(image: &ImageAttachment) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    image.media_type.hash(&mut hasher);
    image.base64.hash(&mut hasher);
    hasher.finish()
}

fn decode_png_to_texture(ctx: &egui::Context, image: &ImageAttachment) -> Option<TextureHandle> {
    if image.media_type != "image/png" {
        return None;
    }
    let bytes = crate::ai::util::base64_decode(&image.base64).ok()?;
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    let data = &buffer[..info.buffer_size()];
    let width = info.width as usize;
    let height = info.height as usize;
    let color = match info.color_type {
        png::ColorType::Rgba => egui::ColorImage::from_rgba_unmultiplied([width, height], data),
        png::ColorType::Rgb => {
            let mut rgba = Vec::with_capacity(width * height * 4);
            for pixel in data.chunks_exact(3) {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
            egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba)
        }
        png::ColorType::Grayscale => {
            let mut rgba = Vec::with_capacity(width * height * 4);
            for value in data {
                rgba.extend_from_slice(&[*value, *value, *value, 255]);
            }
            egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba)
        }
        png::ColorType::GrayscaleAlpha => {
            let mut rgba = Vec::with_capacity(width * height * 4);
            for pixel in data.chunks_exact(2) {
                rgba.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
            egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba)
        }
        png::ColorType::Indexed => return None,
    };
    Some(ctx.load_texture(
        format!("jpdf-ai-image-{}", crate::ai::util::hex_encode(&image_hash(image).to_le_bytes())),
        color,
        TextureOptions::LINEAR,
    ))
}

pub fn image_texture(
    ctx: &egui::Context,
    cache: &mut HashMap<u64, Option<TextureHandle>>,
    image: &ImageAttachment,
) -> Option<TextureHandle> {
    let key = image_hash(image);
    if let Some(entry) = cache.get(&key) {
        return entry.clone();
    }
    let handle = decode_png_to_texture(ctx, image);
    cache.insert(key, handle.clone());
    handle
}

pub fn paint_image_thumbnail(
    ui: &mut Ui,
    ctx: &egui::Context,
    cache: &mut HashMap<u64, Option<TextureHandle>>,
    image: &ImageAttachment,
    max_width: f32,
    max_height: f32,
) {
    if let Some(texture) = image_texture(ctx, cache, image) {
        let size = texture.resolution_vec2();
        let scale = (max_width / size.x.max(1.0))
            .min(max_height / size.y.max(1.0))
            .min(1.0)
            .max(0.05);
        let display = size * scale;
        ui.add(
            egui::Image::new(egui::load::SizedTexture::new(texture.id(), display))
                .corner_radius(2.0),
        );
    } else {
        let label = format!("{} · {}", image.name, format_bytes(image.approx_bytes()));
        egui::Frame::NONE
            .fill(theme::active_palette(ctx).surface_alt)
            .corner_radius(2.0)
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.label(RichText::new(label).font(theme::fonts::ui(11.5)).color(theme::active_palette(ctx).muted));
            });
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

fn find_single_star(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'*' {
            continue;
        }
        let prev_star = index > 0 && bytes[index - 1] == b'*';
        let next_star = index + 1 < bytes.len() && bytes[index + 1] == b'*';
        if !prev_star && !next_star {
            return Some(index);
        }
    }
    None
}

fn inline_layout_job(
    text: &str,
    base_font: FontId,
    strong_font: FontId,
    color: Color32,
    code_color: Color32,
    code_bg: Color32,
    mono_font: FontId,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut rest = text;
    while !rest.is_empty() {
        let bold = rest.find("**");
        let code = rest.find('`');
        let italic = find_single_star(rest);
        let mut next: Option<(&str, usize)> = None;
        for (kind, candidate) in [("**", bold), ("`", code), ("*", italic)] {
            if let Some(index) = candidate
                && next.is_none_or(|(_, best)| index < best)
            {
                next = Some((kind, index));
            }
        }
        let Some((kind, index)) = next else {
            job.append(
                rest,
                0.0,
                TextFormat {
                    font_id: base_font.clone(),
                    color,
                    ..Default::default()
                },
            );
            break;
        };
        if index > 0 {
            job.append(
                &rest[..index],
                0.0,
                TextFormat {
                    font_id: base_font.clone(),
                    color,
                    ..Default::default()
                },
            );
        }
        if kind == "`" {
            let after = &rest[index + 1..];
            if let Some(end) = after.find('`') {
                job.append(
                    &after[..end],
                    0.0,
                    TextFormat {
                        font_id: mono_font.clone(),
                        color: code_color,
                        background: code_bg,
                        ..Default::default()
                    },
                );
                rest = &after[end + 1..];
            } else {
                job.append(
                    &rest[index..],
                    0.0,
                    TextFormat {
                        font_id: base_font.clone(),
                        color,
                        ..Default::default()
                    },
                );
                break;
            }
        } else if kind == "**" {
            let after = &rest[index + 2..];
            if let Some(end) = after.find("**") {
                job.append(
                    &after[..end],
                    0.0,
                    TextFormat {
                        font_id: strong_font.clone(),
                        color,
                        ..Default::default()
                    },
                );
                rest = &after[end + 2..];
            } else {
                job.append(
                    &rest[index..],
                    0.0,
                    TextFormat {
                        font_id: base_font.clone(),
                        color,
                        ..Default::default()
                    },
                );
                break;
            }
        } else {
            let after = &rest[index + 1..];
            if let Some(end) = find_single_star(after) {
                job.append(
                    &after[..end],
                    0.0,
                    TextFormat {
                        font_id: base_font.clone(),
                        color,
                        ..Default::default()
                    },
                );
                rest = &after[end + 1..];
            } else {
                job.append(
                    &rest[index..],
                    0.0,
                    TextFormat {
                        font_id: base_font.clone(),
                        color,
                        ..Default::default()
                    },
                );
                break;
            }
        }
    }
    job
}

fn inline_label_fonts(
    ui: &mut Ui,
    pal: &Palette,
    text: &str,
    base_font: FontId,
    strong_font: FontId,
    size: f32,
    color: Color32,
) {
    if text.trim().is_empty() {
        return;
    }
    let job = inline_layout_job(
        text,
        base_font,
        strong_font,
        color,
        pal.ink,
        pal.surface_alt,
        theme::fonts::mono((size - 1.0).max(10.0)),
    );
    ui.add(egui::Label::new(job).selectable(true).wrap());
}

fn inline_label(
    ui: &mut Ui,
    pal: &Palette,
    text: &str,
    size: f32,
    strong_size: f32,
    color: Color32,
) {
    inline_label_fonts(
        ui,
        pal,
        text,
        theme::fonts::ui(size),
        theme::fonts::ui_medium(strong_size),
        size,
        color,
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
    let digits = line.bytes().take_while(|byte| byte.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = line.get(digits..)?;
    let content = rest.strip_prefix(". ")?;
    Some((&line[..digits], content))
}

fn table_cells(line: &str) -> Vec<String> {
    let mut text = line.trim();
    if let Some(rest) = text.strip_prefix('|') {
        text = rest;
    }
    if let Some(rest) = text.strip_suffix('|') {
        text = rest;
    }
    text.split('|').map(|cell| cell.trim().to_string()).collect()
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
        || trimmed.starts_with('#')
        || trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with('>')
        || trimmed.contains('|')
        || is_horizontal_rule(trimmed)
        || ordered_list_item(trimmed).is_some()
}

fn hairline_ui(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, egui::Stroke::new(1.0, color));
}

fn table_ui(ui: &mut Ui, pal: &Palette, header: &[String], rows: &[Vec<String>]) {
    let cols = header
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if cols == 0 {
        return;
    }
    let col_w = (ui.available_width() / cols as f32).max(24.0);
    let render_row = |ui: &mut Ui, cells: &[String], is_header: bool| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for col in 0..cols {
                let cell = cells.get(col).map(String::as_str).unwrap_or("");
                ui.allocate_ui_with_layout(
                    vec2(col_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let cell_w = (col_w - 10.0).max(16.0);
                        ui.set_min_width(cell_w);
                        ui.set_max_width(cell_w);
                        if is_header {
                            inline_label_fonts(
                                ui,
                                pal,
                                cell,
                                fonts::ui_medium(12.0),
                                fonts::ui_medium(12.0),
                                12.0,
                                pal.ink,
                            );
                        } else {
                            inline_label(ui, pal, cell, 12.0, 12.0, pal.text);
                        }
                    },
                );
            }
        });
    };
    render_row(ui, header, true);
    ui.add_space(4.0);
    hairline_ui(ui, pal.hairline);
    ui.add_space(4.0);
    for row in rows {
        render_row(ui, row, false);
        ui.add_space(4.0);
        hairline_ui(ui, pal.hairline_soft);
        ui.add_space(4.0);
    }
}

/// Render model Markdown with jpdf typography: headings, paragraphs, lists,
/// blockquotes, tables, rules, inline code/bold/italic and fenced code blocks.
/// Plain text still renders cleanly.
pub fn markdown_ui(ui: &mut Ui, pal: &Palette, text: &str) {
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        if trimmed.trim_start().starts_with("```") {
            let mut code_lines = Vec::new();
            for next in lines.by_ref() {
                if next.trim_start().starts_with("```") {
                    break;
                }
                code_lines.push(next);
            }
            let code = code_lines.join("\n");
            egui::Frame::NONE
                .fill(pal.input_bg)
                .stroke(egui::Stroke::new(1.0, pal.hairline_soft))
                .corner_radius(egui::CornerRadius::same(4))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::horizontal()
                        .id_salt(("jpdf-ai-code", code.len(), code.as_ptr() as usize))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(code)
                                        .font(theme::fonts::mono(12.0))
                                        .color(pal.text),
                                )
                                .selectable(true)
                                .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        });
                });
            ui.add_space(6.0);
            continue;
        }
        let stripped = trimmed.trim_start();
        if stripped.is_empty() {
            ui.add_space(4.0);
            continue;
        }
        let heading_level = stripped.chars().take_while(|ch| *ch == '#').count();
        if heading_level > 0
            && heading_level <= 4
            && stripped.chars().nth(heading_level) == Some(' ')
        {
            let content = stripped[heading_level + 1..].trim();
            let size = match heading_level {
                1 => 17.0,
                2 => 15.5,
                3 => 14.0,
                _ => 13.5,
            };
            inline_label_fonts(
                ui,
                pal,
                content,
                fonts::ui_medium(size),
                fonts::ui_medium(size),
                size,
                pal.ink,
            );
            ui.add_space(2.0);
            continue;
        }
        if is_horizontal_rule(stripped) {
            ui.add_space(4.0);
            hairline_ui(ui, pal.hairline);
            ui.add_space(6.0);
            continue;
        }
        if stripped.contains('|')
            && let Some(next) = lines.peek()
            && is_table_separator(next.trim())
        {
            let header = table_cells(stripped);
            let separator = table_cells(next.trim());
            if !header.is_empty() && header.len() == separator.len() && header.len() <= 8 {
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
                table_ui(ui, pal, &header, &rows);
                ui.add_space(2.0);
                continue;
            }
        }
        if let Some(rest) = stripped.strip_prefix('>') {
            let mut quote = vec![rest.trim().to_string()];
            while let Some(next) = lines.peek() {
                let candidate = next.trim();
                let Some(rest) = candidate.strip_prefix('>') else {
                    break;
                };
                quote.push(rest.trim().to_string());
                lines.next();
            }
            let content = quote
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let frame = egui::Frame::NONE
                .inner_margin(egui::Margin {
                    left: 10,
                    right: 0,
                    top: 2,
                    bottom: 2,
                })
                .show(ui, |ui| {
                    inline_label(ui, pal, &content, 13.0, 13.0, pal.muted);
                });
            let rect = frame.response.rect;
            ui.painter().rect_filled(
                egui::Rect::from_min_size(
                    pos2(rect.min.x, rect.min.y + 2.0),
                    vec2(2.0, (rect.height() - 4.0).max(8.0)),
                ),
                CornerRadius::ZERO,
                pal.hairline,
            );
            ui.add_space(4.0);
            continue;
        }
        if let Some(rest) = stripped
            .strip_prefix("- ")
            .or_else(|| stripped.strip_prefix("* "))
        {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("\u{2022}")
                        .font(theme::fonts::ui(13.0))
                        .color(pal.muted),
                );
                inline_label(ui, pal, rest, 13.0, 13.0, pal.text);
            });
            continue;
        }
        if let Some((number, rest)) = ordered_list_item(stripped) {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.add_sized(
                    [18.0, 18.0],
                    egui::Label::new(
                        RichText::new(format!("{number}."))
                            .font(theme::fonts::ui(13.0))
                            .color(pal.muted),
                    ),
                );
                inline_label(ui, pal, rest, 13.0, 13.0, pal.text);
            });
            continue;
        }
        let mut paragraph = vec![stripped.to_string()];
        while let Some(next) = lines.peek() {
            let next_trimmed = next.trim();
            if is_block_start(next_trimmed) {
                break;
            }
            paragraph.push(next_trimmed.to_string());
            lines.next();
        }
        inline_label(ui, pal, &paragraph.join(" "), 13.0, 13.0, pal.text);
        ui.add_space(4.0);
    }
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
        "draw_rectangle" => "Draw rectangle".to_string(),
        "highlight_text" => "Highlight text".to_string(),
        "add_temporary_note" => "Add temporary note".to_string(),
        "clear_overlays" => "Clear temporary overlays".to_string(),
        other => other.replace('_', " "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            serde_json::json!({"role": "user", "content": "Plain legacy question"}),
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
            ChatEntry::User { text, images, files } => {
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
        assert!(matches!(&entries[1], ChatEntry::Assistant { text, .. } if text == "First answer."));
        match &entries[2] {
            ChatEntry::User { text, images, files } => {
                assert_eq!(text, "Plain legacy question");
                assert!(images.is_empty());
                assert!(files.is_empty());
            }
            other => panic!("unexpected legacy entry: {other:?}"),
        }
        match &entries[3] {
            ChatEntry::User { text, images, files } => {
                assert_eq!(text, "");
                assert!(images.is_empty());
                assert_eq!(files.len(), 1);
                assert_eq!(files[0].name, "only.txt");
            }
            other => panic!("unexpected file-only entry: {other:?}"),
        }
    }
}
