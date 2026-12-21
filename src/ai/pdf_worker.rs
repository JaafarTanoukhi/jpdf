//! Background PDF worker for AI tools. It parses/renders on its own thread so
//! AI exploration never touches the viewer's GPU texture cache or blocks the UI.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;

use hayro::hayro_interpret::{InterpreterCache, InterpreterSettings};
use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::dict::Dict;
use hayro::hayro_syntax::object::{Array, Object, ObjectIdentifier};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

use super::overlay::{OverlayKind, OverlayMark};
use super::responses::{ImageAttachment, ToolResultContent};
use super::tools::{ToolReply, ToolReplySender};
use crate::engine::text::{TextPage, extract_text};
use crate::engine::{PageInfo, render_target};
use crate::model::{NormPoint, NormRect, clamp_to_page};

const MAX_TEXT_CHARS: usize = 24_000;
const MAX_OUTLINE_ENTRIES: usize = 300;
const MAX_RENDER_DIM: u32 = 4096;
const MAX_RENDER_PIXELS: u64 = 12_000_000;
const MAX_SEARCH_RESULTS: usize = 20;
/// Attachment extraction limits (PDF files attached from the composer).
pub const MAX_ATTACHMENT_PDF_PAGES: usize = 30;
pub const MAX_ATTACHMENT_PDF_CHARS: usize = 120_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfAttachmentError {
    Read,
    Open,
    NoText,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PdfAttachmentText {
    pub text: String,
    /// Pages processed (capped by `MAX_ATTACHMENT_PDF_PAGES`).
    pub pages_read: usize,
    pub total_pages: usize,
    pub truncated: bool,
}

pub enum PdfJob {
    Outline {
        path: String,
        reply: ToolReplySender,
    },
    PageText {
        path: String,
        page: usize,
        reply: ToolReplySender,
    },
    RenderPage {
        path: String,
        page: usize,
        max_width: Option<u32>,
        reply: ToolReplySender,
    },
    RenderRegion {
        path: String,
        page: usize,
        rect: NormRect,
        max_width: Option<u32>,
        reply: ToolReplySender,
    },
    Search {
        path: String,
        query: String,
        max_results: usize,
        reply: ToolReplySender,
    },
    HighlightText {
        path: String,
        page: usize,
        text: String,
        reply: ToolReplySender,
    },
    ExtractAttachment {
        path: String,
        reply: Sender<Result<PdfAttachmentText, PdfAttachmentError>>,
    },
}

impl PdfJob {
    fn run(self) {
        match self {
            PdfJob::Outline { path, reply } => {
                let result = job_outline(&path);
                let _ = reply.send(result);
            }
            PdfJob::PageText { path, page, reply } => {
                let result = job_page_text(&path, page);
                let _ = reply.send(result);
            }
            PdfJob::RenderPage {
                path,
                page,
                max_width,
                reply,
            } => {
                let result = job_render_page(&path, page, max_width);
                let _ = reply.send(result);
            }
            PdfJob::RenderRegion {
                path,
                page,
                rect,
                max_width,
                reply,
            } => {
                let result = job_render_region(&path, page, rect, max_width);
                let _ = reply.send(result);
            }
            PdfJob::Search {
                path,
                query,
                max_results,
                reply,
            } => {
                let result = job_search(&path, &query, max_results);
                let _ = reply.send(result);
            }
            PdfJob::HighlightText {
                path,
                page,
                text,
                reply,
            } => {
                let result = job_highlight_text(&path, page, &text);
                let _ = reply.send(result);
            }
            PdfJob::ExtractAttachment { path, reply } => {
                let result = job_extract_attachment(&path);
                let _ = reply.send(result);
            }
        }
    }
}

/// Handle to the single AI PDF worker thread.
pub struct PdfWorker {
    jobs: Sender<PdfJob>,
    _worker: thread::JoinHandle<()>,
}

impl PdfWorker {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (jobs_tx, jobs_rx) = mpsc::channel::<PdfJob>();
        let worker = thread::Builder::new()
            .name("jpdf-ai-pdf".to_string())
            .spawn(move || {
                while let Ok(job) = jobs_rx.recv() {
                    job.run();
                    wake();
                }
            })
            .expect("failed to spawn AI PDF worker");
        Self {
            jobs: jobs_tx,
            _worker: worker,
        }
    }

    pub fn request(&self, job: PdfJob) {
        let _ = self.jobs.send(job);
    }
}

fn open_pdf(path: &str) -> Result<Pdf, String> {
    let bytes = std::fs::read(path)
        .map_err(|_| "Couldn't read the PDF file for this conversation.".to_string())?;
    Pdf::new(bytes).map_err(|_| "This PDF couldn't be opened.".to_string())
}

fn page_index(pdf: &Pdf, page: usize) -> Result<usize, String> {
    let count = pdf.pages().len();
    if page == 0 || page > count {
        return Err(format!("Page {page} is out of range (the document has {count} pages)."));
    }
    Ok(page - 1)
}

fn plain_text(page: &TextPage) -> String {
    if page.is_empty() {
        return String::new();
    }
    page.selection(0, page.len() - 1)
        .map(|selection| selection.text)
        .unwrap_or_default()
}

fn job_page_text(path: &str, page: usize) -> ToolReply {
    let pdf = match open_pdf(path) {
        Ok(pdf) => pdf,
        Err(message) => return ToolReply::error(message),
    };
    let index = match page_index(&pdf, page) {
        Ok(index) => index,
        Err(message) => return ToolReply::error(message),
    };
    let Some(text_page) = extract_text(&pdf, index) else {
        return ToolReply::error(format!("Page {page} couldn't be read."));
    };
    let mut text = plain_text(&text_page);
    if text.trim().is_empty() {
        return ToolReply::text(format!(
            "Page {page} has no extractable text layer. It may be a scanned or image-only page."
        ));
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        text = text.chars().take(MAX_TEXT_CHARS).collect();
        text.push_str("\n[text truncated]");
    }
    ToolReply::text(format!(
        "Page {page} text ({:.0} x {:.0} pt):\n{text}",
        text_page.width, text_page.height
    ))
}

fn extract_attachment_text_with_limits(
    path: &str,
    max_pages: usize,
    max_chars: usize,
) -> Result<PdfAttachmentText, PdfAttachmentError> {
    let bytes = std::fs::read(path).map_err(|_| PdfAttachmentError::Read)?;
    let pdf = Pdf::new(bytes).map_err(|_| PdfAttachmentError::Open)?;
    let total_pages = pdf.pages().len();
    let page_limit = max_pages.min(total_pages);
    let mut pages: Vec<String> = Vec::new();
    let mut total_chars = 0usize;
    let mut pages_read = 0usize;
    let mut truncated = false;
    for index in 0..page_limit {
        pages_read = index + 1;
        let Some(text_page) = extract_text(&pdf, index) else {
            continue;
        };
        let plain = plain_text(&text_page);
        let trimmed = plain.trim();
        if trimmed.is_empty() {
            continue;
        }
        let remaining = max_chars.saturating_sub(total_chars);
        if remaining == 0 {
            truncated = true;
            break;
        }
        let char_count = trimmed.chars().count();
        if char_count > remaining {
            let piece: String = trimmed.chars().take(remaining).collect();
            pages.push(piece);
            truncated = true;
            break;
        }
        pages.push(trimmed.to_string());
        total_chars += char_count;
    }
    if pages.is_empty() {
        return Err(PdfAttachmentError::NoText);
    }
    if pages_read < total_pages {
        truncated = true;
    }
    let mut text = pages.join("\n\n");
    if truncated {
        text.push_str("\n[extracted text truncated]");
    }
    Ok(PdfAttachmentText {
        text,
        pages_read,
        total_pages,
        truncated,
    })
}

fn job_extract_attachment(path: &str) -> Result<PdfAttachmentText, PdfAttachmentError> {
    extract_attachment_text_with_limits(path, MAX_ATTACHMENT_PDF_PAGES, MAX_ATTACHMENT_PDF_CHARS)
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| format!("Couldn't encode the page image ({error})."))?;
        writer
            .write_image_data(rgba)
            .map_err(|error| format!("Couldn't encode the page image ({error})."))?;
    }
    Ok(out)
}

fn render_page_rgba(pdf: &Pdf, index: usize, target_scale: f32) -> Result<(u32, u32, Vec<u8>), String> {
    let page = pdf.pages().get(index).ok_or_else(|| "Page is out of range.".to_string())?;
    let (width_pt, height_pt) = page.render_dimensions();
    if !(width_pt.is_finite() && height_pt.is_finite() && width_pt > 1.0 && height_pt > 1.0) {
        return Err("This page has invalid dimensions.".to_string());
    }
    let info = PageInfo {
        width: width_pt,
        height: height_pt,
    };
    let (scale, _, _) = render_target(&info, target_scale);
    let cache = RenderCache::new();
    let pixmap = render(
        page,
        &cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: scale,
            y_scale: scale,
            bg_color: WHITE,
        },
    );
    Ok((
        pixmap.width() as u32,
        pixmap.height() as u32,
        pixmap.data_as_u8_slice().to_vec(),
    ))
}

fn job_render_page(path: &str, page: usize, max_width: Option<u32>) -> ToolReply {
    let pdf = match open_pdf(path) {
        Ok(pdf) => pdf,
        Err(message) => return ToolReply::error(message),
    };
    let index = match page_index(&pdf, page) {
        Ok(index) => index,
        Err(message) => return ToolReply::error(message),
    };
    let Some(pdf_page) = pdf.pages().get(index) else {
        return ToolReply::error(format!("Page {page} couldn't be read."));
    };
    let (width_pt, _) = pdf_page.render_dimensions();
    if !(width_pt.is_finite() && width_pt > 1.0) {
        return ToolReply::error("This page has invalid dimensions.".to_string());
    }
    let target_width = max_width.unwrap_or(1200).clamp(600, 2048) as f32;
    match render_page_rgba(&pdf, index, target_width / width_pt) {
        Ok((width, height, rgba)) => match encode_png(width, height, &rgba) {
            Ok(png) => {
                let image = ImageAttachment::from_png_bytes(format!("page-{page}.png"), &png);
                ToolReply {
                    result: ToolResultContent {
                        text: format!("Rendered page {page} as a {width} x {height} px image."),
                        images: vec![image],
                        is_error: false,
                    },
                    overlays: Vec::new(),
                }
            }
            Err(message) => ToolReply::error(message),
        },
        Err(message) => ToolReply::error(message),
    }
}

fn job_render_region(path: &str, page: usize, rect: NormRect, max_width: Option<u32>) -> ToolReply {
    let pdf = match open_pdf(path) {
        Ok(pdf) => pdf,
        Err(message) => return ToolReply::error(message),
    };
    let index = match page_index(&pdf, page) {
        Ok(index) => index,
        Err(message) => return ToolReply::error(message),
    };
    let Some(rect) = clamp_to_page(rect) else {
        return ToolReply::error("The requested region is empty or outside the page.");
    };
    if rect.w < 0.005 || rect.h < 0.005 {
        return ToolReply::error("The requested region is too small to render.");
    }
    let Some(pdf_page) = pdf.pages().get(index) else {
        return ToolReply::error(format!("Page {page} couldn't be read."));
    };
    let (width_pt, _) = pdf_page.render_dimensions();
    if !(width_pt.is_finite() && width_pt > 1.0) {
        return ToolReply::error("This page has invalid dimensions.".to_string());
    }
    let target_crop_width = max_width.unwrap_or(1200).clamp(600, 2048) as f32;
    let desired_page_width = (target_crop_width / rect.w).min(MAX_RENDER_DIM as f32);
    match render_page_rgba(&pdf, index, desired_page_width / width_pt) {
        Ok((width, height, rgba)) => {
            let x0 = ((rect.x * width as f32).floor() as u32).min(width.saturating_sub(1));
            let y0 = ((rect.y * height as f32).floor() as u32).min(height.saturating_sub(1));
            let x1 = ((rect.right() * width as f32).ceil() as u32).clamp(x0 + 1, width);
            let y1 = ((rect.bottom() * height as f32).ceil() as u32).clamp(y0 + 1, height);
            let crop_w = x1 - x0;
            let crop_h = y1 - y0;
            if crop_w == 0 || crop_h == 0 || crop_w as u64 * crop_h as u64 > MAX_RENDER_PIXELS {
                return ToolReply::error("The requested region couldn't be rendered.");
            }
            let mut cropped = Vec::with_capacity(crop_w as usize * crop_h as usize * 4);
            for row in y0..y1 {
                let start = ((row * width + x0) * 4) as usize;
                let end = start + crop_w as usize * 4;
                cropped.extend_from_slice(&rgba[start..end]);
            }
            match encode_png(crop_w, crop_h, &cropped) {
                Ok(png) => {
                    let image =
                        ImageAttachment::from_png_bytes(format!("page-{page}-region.png"), &png);
                    ToolReply {
                        result: ToolResultContent {
                            text: format!(
                                "Rendered region x={:.3} y={:.3} w={:.3} h={:.3} on page {page} as a {crop_w} x {crop_h} px image.",
                                rect.x, rect.y, rect.w, rect.h
                            ),
                            images: vec![image],
                            is_error: false,
                        },
                        overlays: Vec::new(),
                    }
                }
                Err(message) => ToolReply::error(message),
            }
        }
        Err(message) => ToolReply::error(message),
    }
}

fn normalize_search_text(text: &str) -> (Vec<char>, Vec<usize>) {
    let mut chars = Vec::new();
    let mut map = Vec::new();
    let mut last_space = true;
    for (index, ch) in text.chars().enumerate() {
        if ch.is_whitespace() {
            if !last_space {
                chars.push(' ');
                map.push(index);
                last_space = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                chars.push(lower);
                map.push(index);
                last_space = false;
            }
        }
    }
    while chars.last() == Some(&' ') {
        chars.pop();
        map.pop();
    }
    (chars, map)
}

fn job_search(path: &str, query: &str, max_results: usize) -> ToolReply {
    let query = query.trim();
    if query.is_empty() {
        return ToolReply::error("Search query is empty.");
    }
    let max_results = max_results.clamp(1, MAX_SEARCH_RESULTS);
    let pdf = match open_pdf(path) {
        Ok(pdf) => pdf,
        Err(message) => return ToolReply::error(message),
    };
    let (needle, _) = normalize_search_text(query);
    if needle.is_empty() {
        return ToolReply::error("Search query is empty.");
    }
    let mut hits = Vec::new();
    let page_count = pdf.pages().len();
    for page_index in 0..page_count {
        if hits.len() >= max_results {
            break;
        }
        let Some(text_page) = extract_text(&pdf, page_index) else { continue };
        let plain = plain_text(&text_page);
        if plain.is_empty() {
            continue;
        }
        let (haystack, map) = normalize_search_text(&plain);
        let mut start = 0usize;
        while start + needle.len() <= haystack.len() {
            let Some(offset) = haystack[start..]
                .windows(needle.len())
                .position(|window| window == needle.as_slice())
            else {
                break;
            };
            let match_start = start + offset;
            let match_end = match_start + needle.len() - 1;
            let original_start = map[match_start];
            let original_end = map[match_end];
            let original_chars: Vec<char> = plain.chars().collect();
            let from = original_start.saturating_sub(70);
            let to = (original_end + 1 + 90).min(original_chars.len());
            let mut snippet: String = original_chars[from..to].iter().collect();
            snippet = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
            let prefix = if from > 0 { "…" } else { "" };
            let suffix = if to < original_chars.len() { "…" } else { "" };
            hits.push(format!("Page {}: {prefix}{snippet}{suffix}", page_index + 1));
            if hits.len() >= max_results {
                break;
            }
            start = match_end + 1;
        }
    }
    if hits.is_empty() {
        ToolReply::text(format!("No matches for \"{query}\" in this document."))
    } else {
        ToolReply::text(format!(
            "Found {} match{} for \"{query}\":\n{}",
            hits.len(),
            if hits.len() == 1 { "" } else { "es" },
            hits.join("\n")
        ))
    }
}

fn job_highlight_text(path: &str, page: usize, needle: &str) -> ToolReply {
    let needle = needle.trim();
    if needle.is_empty() {
        return ToolReply::error("No text was given to highlight.");
    }
    let pdf = match open_pdf(path) {
        Ok(pdf) => pdf,
        Err(message) => return ToolReply::error(message),
    };
    let index = match page_index(&pdf, page) {
        Ok(index) => index,
        Err(message) => return ToolReply::error(message),
    };
    let Some(text_page) = extract_text(&pdf, index) else {
        return ToolReply::error(format!("Page {page} couldn't be read."));
    };
    if text_page.is_empty() {
        return ToolReply::error(format!("Page {page} has no text layer to highlight."));
    }
    // Build a whitespace-collapsed lowercase haystack mapped to glyph indices.
    let mut haystack: Vec<char> = Vec::new();
    let mut glyph_map: Vec<usize> = Vec::new();
    let mut last_space = true;
    for glyph_index in 0..text_page.len() {
        for ch in text_page.glyph_text(glyph_index).chars() {
            if ch.is_whitespace() {
                if !last_space {
                    haystack.push(' ');
                    glyph_map.push(glyph_index);
                    last_space = true;
                }
            } else {
                for lower in ch.to_lowercase() {
                    haystack.push(lower);
                    glyph_map.push(glyph_index);
                    last_space = false;
                }
            }
        }
    }
    while haystack.last() == Some(&' ') {
        haystack.pop();
        glyph_map.pop();
    }
    let (needle_chars, _) = normalize_search_text(needle);
    if needle_chars.is_empty() || needle_chars.len() > haystack.len() {
        return ToolReply::error(format!("Couldn't find \"{needle}\" on page {page}."));
    }
    let Some(offset) = haystack
        .windows(needle_chars.len())
        .position(|window| window == needle_chars.as_slice())
    else {
        return ToolReply::error(format!("Couldn't find \"{needle}\" on page {page}."));
    };
    let start_glyph = glyph_map[offset];
    let end_glyph = glyph_map[offset + needle_chars.len() - 1];
    let Some(selection) = text_page.selection(start_glyph, end_glyph) else {
        return ToolReply::error(format!("Couldn't select \"{needle}\" on page {page}."));
    };
    if selection.rects.is_empty() {
        return ToolReply::error(format!("Couldn't find \"{needle}\" on page {page}."));
    }
    let width = text_page.width.max(1.0);
    let height = text_page.height.max(1.0);
    let mut rects = Vec::new();
    for rect in selection.rects {
        let norm = NormRect::new(
            rect.x0 / width,
            rect.y0 / height,
            (rect.x1 - rect.x0) / width,
            (rect.y1 - rect.y0) / height,
        );
        if let Some(norm) = clamp_to_page(norm) {
            rects.push(norm);
        }
    }
    if rects.is_empty() {
        return ToolReply::error(format!("Couldn't highlight \"{needle}\" on page {page}."));
    }
    let matched = selection.text.split_whitespace().collect::<Vec<_>>().join(" ");
    ToolReply {
        result: ToolResultContent::text(format!("Highlighted \"{matched}\" on page {page}.")),
        overlays: vec![OverlayMark {
            page,
            kind: OverlayKind::Highlight { rects },
        }],
    }
}

// ---------------------------------------------------------------------------
// Outline (table of contents)
// ---------------------------------------------------------------------------

fn decode_pdf_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).to_string();
    }
    bytes.iter().map(|byte| *byte as char).collect()
}

fn object_page_index(object: &Object<'_>, page_ids: &HashMap<ObjectIdentifier, usize>) -> Option<usize> {
    match object {
        Object::Array(array) => {
            let first = array.raw_iter().next()?;
            let id = match first {
                hayro::hayro_syntax::object::MaybeRef::Ref(object_ref) => object_ref.into(),
                hayro::hayro_syntax::object::MaybeRef::NotRef(Object::Dict(dict)) => dict.obj_id()?,
                _ => return None,
            };
            page_ids.get(&id).copied()
        }
        Object::Dict(dict) => {
            if let Some(dest) = dict.get::<Object>(b"D") {
                return object_page_index(&dest, page_ids);
            }
            if let Some(dest) = dict.get::<Object>(b"Dest") {
                return object_page_index(&dest, page_ids);
            }
            None
        }
        _ => None,
    }
}

fn lookup_name_tree<'a>(node: Dict<'a>, name: &str, depth: usize) -> Option<Object<'a>> {
    if depth > 16 {
        return None;
    }
    if let Some(names) = node.get::<Array>(b"Names") {
        let items: Vec<Object> = names.iter::<Object>().collect();
        for pair in items.chunks_exact(2) {
            if let Object::String(key) = &pair[0]
                && key.as_bytes() == name.as_bytes()
            {
                return Some(pair[1].clone());
            }
        }
    }
    if let Some(kids) = node.get::<Array>(b"Kids") {
        for kid in kids.iter::<Dict>() {
            if let Some(found) = lookup_name_tree(kid, name, depth + 1) {
                return Some(found);
            }
        }
    }
    None
}

fn resolve_named_dest<'a>(pdf: &'a Pdf, catalog: &Dict<'a>, name: &str) -> Option<Object<'a>> {
    if let Some(dests) = catalog.get::<Dict>(b"Dests")
        && let Some(found) = dests.get::<Object>(name.as_bytes())
    {
        return Some(found);
    }
    if let Some(names) = catalog.get::<Dict>(b"Names")
        && let Some(dest_tree) = names.get::<Dict>(b"Dests")
    {
        return lookup_name_tree(dest_tree, name, 0);
    }
    let _ = pdf;
    None
}

fn resolve_dest_page<'a>(
    pdf: &'a Pdf,
    catalog: &Dict<'a>,
    dest: &Object<'a>,
    page_ids: &HashMap<ObjectIdentifier, usize>,
    depth: usize,
) -> Option<usize> {
    if depth > 8 {
        return None;
    }
    match dest {
        Object::Array(_) | Object::Dict(_) => object_page_index(dest, page_ids),
        Object::String(name) => {
            let resolved = resolve_named_dest(pdf, catalog, &decode_pdf_string(name.as_bytes()))?;
            resolve_dest_page(pdf, catalog, &resolved, page_ids, depth + 1)
        }
        Object::Name(name) => {
            let resolved = resolve_named_dest(pdf, catalog, name.as_str())?;
            resolve_dest_page(pdf, catalog, &resolved, page_ids, depth + 1)
        }
        _ => None,
    }
}

fn collect_outline(
    pdf: &Pdf,
    catalog: &Dict<'_>,
    item: &Dict<'_>,
    depth: usize,
    page_ids: &HashMap<ObjectIdentifier, usize>,
    visited: &mut HashSet<ObjectIdentifier>,
    lines: &mut Vec<String>,
) {
    let mut current = Some(item.clone());
    let mut guard = 0;
    while let Some(entry) = current {
        if lines.len() >= MAX_OUTLINE_ENTRIES || guard > MAX_OUTLINE_ENTRIES {
            break;
        }
        guard += 1;
        if let Some(id) = entry.obj_id() {
            if !visited.insert(id) {
                break;
            }
        }
        let title = entry
            .get::<Object>(b"Title")
            .and_then(|object| match object {
                Object::String(text) => Some(decode_pdf_string(text.as_bytes())),
                _ => None,
            })
            .unwrap_or_else(|| "(untitled)".to_string());
        let dest = entry
            .get::<Object>(b"Dest")
            .or_else(|| entry.get::<Dict>(b"A").and_then(|action| action.get::<Object>(b"D")));
        let page = dest.and_then(|dest| resolve_dest_page(pdf, catalog, &dest, page_ids, 0));
        let indent = "  ".repeat(depth.min(8));
        match page {
            Some(index) => lines.push(format!("{indent}- {title} (page {})", index + 1)),
            None => lines.push(format!("{indent}- {title}")),
        }
        if let Some(child) = entry.get::<Dict>(b"First") {
            collect_outline(pdf, catalog, &child, depth + 1, page_ids, visited, lines);
        }
        current = entry.get::<Dict>(b"Next");
    }
}

fn job_outline(path: &str) -> ToolReply {
    let pdf = match open_pdf(path) {
        Ok(pdf) => pdf,
        Err(message) => return ToolReply::error(message),
    };
    let root_id = pdf.xref().root_id();
    let Some(catalog) = pdf.xref().get::<Dict>(root_id) else {
        return ToolReply::text("This document has no outline.".to_string());
    };
    let Some(outlines) = catalog.get::<Dict>(b"Outlines") else {
        return ToolReply::text("This document has no outline.".to_string());
    };
    let Some(first) = outlines.get::<Dict>(b"First") else {
        return ToolReply::text("This document has no outline.".to_string());
    };
    let mut page_ids = HashMap::new();
    for (index, page) in pdf.pages().iter().enumerate() {
        if let Some(id) = page.raw().obj_id() {
            page_ids.insert(id, index);
        }
    }
    let mut lines = Vec::new();
    let mut visited = HashSet::new();
    if let Some(id) = outlines.obj_id() {
        visited.insert(id);
    }
    collect_outline(
        &pdf,
        &catalog,
        &first,
        0,
        &page_ids,
        &mut visited,
        &mut lines,
    );
    if lines.is_empty() {
        ToolReply::text("This document has no outline entries.".to_string())
    } else {
        ToolReply::text(format!("Outline:\n{}", lines.join("\n")))
    }
}

// Keep imports used only by tooling/tests quiet on platforms where no job needs them yet.
#[allow(dead_code)]
fn _keep_types(_: Arc<Vec<u8>>, _: InterpreterCache, _: NormPoint) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_pdf(objects: &[String]) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", index + 1, object).as_bytes());
        }
        let xref_start = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in &offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_start}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    fn sample_pdf() -> Vec<u8> {
        build_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> /Contents 7 0 R >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 8 0 R >>".to_string(),
            "<< /Type /Outlines /First 9 0 R /Last 9 0 R /Count 1 >>".to_string(),
            "<< /Length 44 >>\nstream\nBT /F1 18 Tf 20 350 Td (Hello PDF) Tj ET\nendstream".to_string(),
            "<< /Length 44 >>\nstream\nBT /F1 18 Tf 20 350 Td (Second Page) Tj ET\nendstream".to_string(),
            "<< /Title (Chapter 1) /Parent 6 0 R /Dest [3 0 R /XYZ 0 400 0] >>".to_string(),
        ])
    }

    fn temp_pdf(name: &str, bytes: &[u8]) -> String {
        let path = std::env::temp_dir().join(format!(
            "jpdf-ai-pdf-{name}-{}-{}.pdf",
            std::process::id(),
            crate::ai::util::now_unix_millis()
        ));
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().to_string()
    }

    #[test]
    fn extracts_page_text_and_reports_empty_pages() {
        let path = temp_pdf("text", &sample_pdf());
        let reply = job_page_text(&path, 1);
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert!(reply.result.text.contains("Hello PDF"), "{}", reply.result.text);
        let reply = job_page_text(&path, 2);
        assert!(reply.result.text.contains("Second Page"), "{}", reply.result.text);
        let reply = job_page_text(&path, 3);
        assert!(reply.result.is_error);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn searches_and_highlights_text() {
        let path = temp_pdf("search", &sample_pdf());
        let reply = job_search(&path, "second page", 5);
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert!(reply.result.text.contains("Page 2"), "{}", reply.result.text);
        let reply = job_search(&path, "missing phrase", 5);
        assert!(reply.result.text.contains("No matches"), "{}", reply.result.text);

        let reply = job_highlight_text(&path, 1, "Hello PDF");
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert_eq!(reply.overlays.len(), 1);
        assert_eq!(reply.overlays[0].page, 1);
        match &reply.overlays[0].kind {
            OverlayKind::Highlight { rects } => assert!(!rects.is_empty()),
            other => panic!("unexpected overlay {other:?}"),
        }
        let reply = job_highlight_text(&path, 1, "not there");
        assert!(reply.result.is_error);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn renders_page_and_region_pngs() {
        let path = temp_pdf("render", &sample_pdf());
        let reply = job_render_page(&path, 1, Some(600));
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert_eq!(reply.result.images.len(), 1);
        assert_eq!(&reply.result.images[0].media_type, "image/png");
        assert!(reply.result.images[0].approx_bytes() > 100);
        let reply = job_render_region(
            &path,
            1,
            NormRect::new(0.0, 0.0, 0.5, 0.5),
            Some(600),
        );
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert!(reply.result.text.contains("Rendered region"), "{}", reply.result.text);
        assert_eq!(reply.result.images.len(), 1);
        let reply = job_render_region(&path, 1, NormRect::new(0.0, 0.0, 0.0, 0.0), None);
        assert!(reply.result.is_error);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn reads_outline_entries_with_pages() {
        let path = temp_pdf("outline", &sample_pdf());
        let reply = job_outline(&path);
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert!(reply.result.text.contains("Chapter 1"), "{}", reply.result.text);
        assert!(reply.result.text.contains("page 1"), "{}", reply.result.text);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn extracts_attachment_text_with_limits_and_errors() {
        let path = temp_pdf("attach", &sample_pdf());
        let extracted = job_extract_attachment(&path).unwrap();
        assert!(!extracted.truncated);
        assert_eq!(extracted.pages_read, 2);
        assert_eq!(extracted.total_pages, 2);
        assert!(extracted.text.contains("Hello PDF"), "{}", extracted.text);
        assert!(extracted.text.contains("Second Page"), "{}", extracted.text);
        assert!(!extracted.text.contains("truncated"));

        // Page cap keeps the first page and notes the rest were skipped.
        let one_page = extract_attachment_text_with_limits(&path, 1, 120_000).unwrap();
        assert!(one_page.truncated);
        assert_eq!(one_page.pages_read, 1);
        assert_eq!(one_page.total_pages, 2);
        assert!(one_page.text.contains("Hello PDF"));
        assert!(!one_page.text.contains("Second Page"));
        assert!(one_page.text.contains("[extracted text truncated]"));

        // Character cap cuts mid-page and notes truncation.
        let short = extract_attachment_text_with_limits(&path, 30, 5).unwrap();
        assert!(short.truncated);
        assert!(short.text.starts_with("Hello"));
        assert!(short.text.ends_with("[extracted text truncated]"));
        let _ = std::fs::remove_file(path);

        // Scanned/image-only PDFs report no text layer.
        let blank = temp_pdf(
            "blank",
            &build_pdf(&[
                "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>".to_string(),
            ]),
        );
        assert_eq!(job_extract_attachment(&blank), Err(PdfAttachmentError::NoText));
        let _ = std::fs::remove_file(blank);

        // Missing or invalid files have distinct errors.
        let missing = std::env::temp_dir().join(format!(
            "jpdf-ai-pdf-missing-{}-{}.pdf",
            std::process::id(),
            crate::ai::util::now_unix_millis()
        ));
        assert_eq!(
            job_extract_attachment(&missing.to_string_lossy()),
            Err(PdfAttachmentError::Read)
        );
        let invalid = temp_pdf("invalid", b"not a pdf at all");
        assert_eq!(
            job_extract_attachment(&invalid),
            Err(PdfAttachmentError::Open)
        );
        let _ = std::fs::remove_file(invalid);
    }
}
