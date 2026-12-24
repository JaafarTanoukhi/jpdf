//! Background PDF worker for AI tools. It parses/renders on its own thread so
//! AI exploration never touches the viewer's GPU texture cache or blocks the UI.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::SystemTime;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::dict::Dict;
use hayro::hayro_syntax::object::{Array, Object, ObjectIdentifier};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};

use super::overlay::{OverlayKind, OverlayMark};
use super::responses::{ImageAttachment, ToolResultContent};
use super::tools::{ToolReply, ToolReplySender};
use super::workflow::{PresentationSlide, SlideInput};
use crate::engine::text::{PageRect, TextPage, extract_text};
use crate::engine::{PageInfo, render_target};
use crate::model::{NormPoint, NormRect, clamp_to_page};

const MAX_TEXT_CHARS: usize = 24_000;
const MAX_LAYOUT_CHARS: usize = 24_000;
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
    PageLayout {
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
    ResolveHighlightText {
        path: String,
        page: usize,
        text: String,
        reply: Sender<Result<Vec<NormRect>, String>>,
    },
    ExtractAttachment {
        path: String,
        reply: Sender<Result<PdfAttachmentText, PdfAttachmentError>>,
    },
    /// Resolve a batch of presentation slides (validate pages, locate text
    /// highlights, clamp rectangles and place notes).
    ResolveSlides {
        path: String,
        slides: Vec<SlideInput>,
        reply: Sender<Vec<Result<PresentationSlide, String>>>,
    },
    /// Render a full page or region crop for a quiz question card.
    RenderQuizImage {
        path: String,
        page: usize,
        rect: Option<NormRect>,
        max_width: u32,
        reply: Sender<Result<ImageAttachment, String>>,
    },
    /// Drop the cached parsed PDF at the end of an AI turn.
    ClearCache,
}

impl PdfJob {
    fn run(self, cache: &mut WorkerCache) {
        match self {
            PdfJob::Outline { path, reply } => {
                let result = job_outline(cache, &path);
                let _ = reply.send(result);
            }
            PdfJob::PageText { path, page, reply } => {
                let result = job_page_text(cache, &path, page);
                let _ = reply.send(result);
            }
            PdfJob::PageLayout { path, page, reply } => {
                let result = job_page_layout(cache, &path, page);
                let _ = reply.send(result);
            }
            PdfJob::RenderPage {
                path,
                page,
                max_width,
                reply,
            } => {
                let result = job_render_page(cache, &path, page, max_width);
                let _ = reply.send(result);
            }
            PdfJob::RenderRegion {
                path,
                page,
                rect,
                max_width,
                reply,
            } => {
                let result = job_render_region(cache, &path, page, rect, max_width);
                let _ = reply.send(result);
            }
            PdfJob::Search {
                path,
                query,
                max_results,
                reply,
            } => {
                let result = job_search(cache, &path, &query, max_results);
                let _ = reply.send(result);
            }
            PdfJob::ResolveHighlightText {
                path,
                page,
                text,
                reply,
            } => {
                let result = job_resolve_highlight_text(cache, &path, page, &text);
                let _ = reply.send(result);
            }
            PdfJob::ExtractAttachment { path, reply } => {
                let result = job_extract_attachment(&path);
                let _ = reply.send(result);
            }
            PdfJob::ResolveSlides {
                path,
                slides,
                reply,
            } => {
                let result = job_resolve_slides(cache, &path, &slides);
                let _ = reply.send(result);
            }
            PdfJob::RenderQuizImage {
                path,
                page,
                rect,
                max_width,
                reply,
            } => {
                let result = job_render_quiz_image(cache, &path, page, rect, max_width);
                let _ = reply.send(result);
            }
            PdfJob::ClearCache => cache.clear(),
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
                let mut cache = WorkerCache::new();
                while let Ok(job) = jobs_rx.recv() {
                    job.run(&mut cache);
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

const AI_TEXT_CACHE_PAGES: usize = 8;

#[derive(Default)]
struct TextPageCache {
    pages: HashMap<usize, Arc<TextPage>>,
    order: VecDeque<usize>,
}

impl TextPageCache {
    fn clear(&mut self) {
        self.pages.clear();
        self.order.clear();
    }

    fn get(&mut self, pdf: &Pdf, index: usize) -> Option<Arc<TextPage>> {
        if let Some(page) = self.pages.get(&index) {
            let page = Arc::clone(page);
            if let Some(position) = self.order.iter().position(|entry| *entry == index) {
                self.order.remove(position);
            }
            self.order.push_back(index);
            return Some(page);
        }
        let page = Arc::new(extract_text(pdf, index)?);
        while self.pages.len() >= AI_TEXT_CACHE_PAGES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.pages.remove(&oldest);
        }
        self.order.push_back(index);
        self.pages.insert(index, Arc::clone(&page));
        Some(page)
    }
}

/// Parsed PDF and extracted text pages kept by the worker for the current
/// turn/path so consecutive tools (get_page_text, search, render, highlight,
/// outline) don't re-read and re-parse the file for every call. Cleared at the
/// end of the turn.
struct WorkerCache {
    path: String,
    len: u64,
    modified: Option<SystemTime>,
    pdf: Option<Pdf>,
    text: TextPageCache,
}

impl WorkerCache {
    fn new() -> Self {
        WorkerCache {
            path: String::new(),
            len: 0,
            modified: None,
            pdf: None,
            text: TextPageCache::default(),
        }
    }

    fn clear(&mut self) {
        self.pdf = None;
        self.path.clear();
        self.len = 0;
        self.modified = None;
        self.text.clear();
    }

    fn ensure_pdf(&mut self, path: &str) -> Result<(), String> {
        let meta = std::fs::metadata(path)
            .map_err(|_| "Couldn't read the PDF file for this conversation.".to_string())?;
        let modified = meta.modified().ok();
        let stale = self.pdf.is_none()
            || self.path != path
            || self.len != meta.len()
            || self.modified != modified;
        if stale {
            self.clear();
            let bytes = std::fs::read(path)
                .map_err(|_| "Couldn't read the PDF file for this conversation.".to_string())?;
            let pdf = Pdf::new(bytes).map_err(|_| "This PDF couldn't be opened.".to_string())?;
            self.path = path.to_string();
            self.len = meta.len();
            self.modified = modified;
            self.pdf = Some(pdf);
        }
        Ok(())
    }
}

fn page_index(pdf: &Pdf, page: usize) -> Result<usize, String> {
    let count = pdf.pages().len();
    if page == 0 || page > count {
        return Err(format!(
            "Page {page} is out of range (the document has {count} pages)."
        ));
    }
    Ok(page - 1)
}

pub(super) fn plain_text(page: &TextPage) -> String {
    if page.is_empty() {
        return String::new();
    }
    page.selection(0, page.len() - 1)
        .map(|selection| selection.text)
        .unwrap_or_default()
}

fn job_page_text(cache: &mut WorkerCache, path: &str, page: usize) -> ToolReply {
    if let Err(message) = cache.ensure_pdf(path) {
        return ToolReply::error(message);
    }
    let WorkerCache { pdf, text, .. } = cache;
    let pdf = pdf.as_ref().expect("cached PDF");
    let index = match page_index(pdf, page) {
        Ok(index) => index,
        Err(message) => return ToolReply::error(message),
    };
    let Some(text_page) = text.get(pdf, index) else {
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

#[derive(Clone, Debug)]
struct LayoutLine {
    rect: NormRect,
    text: String,
}

#[derive(Clone, Debug)]
struct LayoutBlock {
    /// Indices into `PageLayout::lines`.
    lines: Vec<usize>,
}

#[derive(Clone, Debug)]
struct PageLayout {
    page: usize,
    lines: Vec<LayoutLine>,
    blocks: Vec<LayoutBlock>,
}

impl PageLayout {
    fn line_id(&self, index: usize) -> String {
        format!("p{}:l{}", self.page, index + 1)
    }

    fn block_id(&self, index: usize) -> String {
        format!("p{}:b{}", self.page, index + 1)
    }

    fn block_rect(&self, block: &LayoutBlock) -> NormRect {
        union_rects(block.lines.iter().map(|index| self.lines[*index].rect))
    }

    fn target_lines(&self, target: &str) -> Result<Vec<usize>, String> {
        let target = target.trim();
        let prefix = format!("p{}:", self.page);
        let Some(rest) = target.strip_prefix(&prefix) else {
            return Err(format!(
                "Unknown target \"{target}\" for page {}. Use an ID returned by get_page_layout({}).",
                self.page, self.page
            ));
        };
        if let Some(number) = rest.strip_prefix('l') {
            if let Ok(number) = number.parse::<usize>()
                && number >= 1
                && number <= self.lines.len()
            {
                return Ok(vec![number - 1]);
            }
        } else if let Some(number) = rest.strip_prefix('b')
            && let Ok(number) = number.parse::<usize>()
            && number >= 1
            && number <= self.blocks.len()
        {
            return Ok(self.blocks[number - 1].lines.clone());
        }
        Err(format!(
            "Unknown target \"{target}\" for page {}. Use an ID returned by get_page_layout({}).",
            self.page, self.page
        ))
    }

    fn target_rects(&self, targets: &[String]) -> Result<Vec<NormRect>, String> {
        let mut rects = Vec::new();
        for target in targets {
            for line_index in self.target_lines(target)? {
                let rect = self.lines[line_index].rect;
                if !rects.contains(&rect) {
                    rects.push(rect);
                }
            }
        }
        if rects.is_empty() {
            return Err(format!(
                "No text targets were given for page {}.",
                self.page
            ));
        }
        Ok(rects)
    }

    fn target_rect(&self, target: &str) -> Result<NormRect, String> {
        let rects = self.target_rects(std::slice::from_ref(&target.to_string()))?;
        Ok(union_rects(rects.into_iter()))
    }
}

fn union_rects(mut rects: impl Iterator<Item = NormRect>) -> NormRect {
    let first = rects.next().expect("at least one rectangle");
    rects.fold(first, NormRect::union)
}

struct LineBuilder {
    rect: PageRect,
    text: String,
    last_visible: Option<(PageRect, f32, f32)>,
    last_was_space: bool,
}

fn finish_line(builder: LineBuilder, width: f32, height: f32, out: &mut Vec<LayoutLine>) {
    let text = builder.text.trim().to_string();
    if text.is_empty() {
        return;
    }
    let width = width.max(1.0);
    let height = height.max(1.0);
    let rect = NormRect::new(
        builder.rect.x0 / width,
        builder.rect.y0 / height,
        builder.rect.width() / width,
        builder.rect.height() / height,
    );
    if let Some(rect) = clamp_to_page(rect) {
        out.push(LayoutLine { rect, text });
    }
}

fn build_page_layout(page: usize, text_page: &TextPage) -> PageLayout {
    let mut lines: Vec<LayoutLine> = Vec::new();
    let mut current: Option<LineBuilder> = None;
    for index in 0..text_page.len() {
        let glyph = &text_page.glyphs[index];
        let glyph_text = text_page.glyph_text(index);
        let Some(rect) = glyph.rect() else {
            if let Some(cur) = current.as_mut() {
                for ch in glyph_text.chars() {
                    if ch.is_whitespace() && !cur.last_was_space && !cur.text.is_empty() {
                        cur.text.push(' ');
                        cur.last_was_space = true;
                    }
                }
            }
            continue;
        };
        let em = glyph.em.max(1.0);
        let should_break = current
            .as_ref()
            .and_then(|cur| cur.last_visible)
            .is_some_and(|(prev_rect, prev_baseline, prev_em)| {
                let line_tol = 0.45 * prev_em.max(em);
                let gap = (rect.x0 - prev_rect.x1).max(prev_rect.x0 - rect.x1);
                (glyph.baseline_y - prev_baseline).abs() > line_tol || gap > 6.0 * prev_em.max(em)
            });
        if should_break && let Some(cur) = current.take() {
            finish_line(cur, text_page.width, text_page.height, &mut lines);
        }
        let cur = current.get_or_insert_with(|| LineBuilder {
            rect,
            text: String::new(),
            last_visible: None,
            last_was_space: true,
        });
        if let Some((prev_rect, _, prev_em)) = cur.last_visible {
            let gap = (rect.x0 - prev_rect.x1).max(prev_rect.x0 - rect.x1);
            let glyph_starts_space = glyph_text.chars().next().is_some_and(char::is_whitespace);
            if gap > 0.25 * prev_em.min(em)
                && !cur.last_was_space
                && !cur.text.is_empty()
                && !glyph_starts_space
            {
                cur.text.push(' ');
                cur.last_was_space = true;
            }
        }
        for ch in glyph_text.chars() {
            if ch.is_whitespace() {
                if !cur.last_was_space && !cur.text.is_empty() {
                    cur.text.push(' ');
                    cur.last_was_space = true;
                }
            } else {
                cur.text.push(ch);
                cur.last_was_space = false;
            }
        }
        cur.rect = cur.rect.union(rect);
        cur.last_visible = Some((rect, glyph.baseline_y, em));
    }
    if let Some(cur) = current {
        finish_line(cur, text_page.width, text_page.height, &mut lines);
    }

    let mut gaps: Vec<f32> = lines
        .windows(2)
        .map(|pair| pair[1].rect.y - pair[0].rect.bottom())
        .filter(|gap| *gap >= 0.0)
        .collect();
    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_gap = gaps.get(gaps.len() / 2).copied().unwrap_or(0.0);
    let max_block_gap = (median_gap * 2.2).max(0.004);
    let mut blocks: Vec<LayoutBlock> = Vec::new();
    for (line_index, line) in lines.iter().enumerate() {
        let attach = blocks.last().and_then(|block| {
            let prev_index = *block.lines.last()?;
            let prev = &lines[prev_index];
            let height = prev.rect.h.max(line.rect.h).max(0.004);
            let gap = line.rect.y - prev.rect.bottom();
            let overlap =
                (prev.rect.right().min(line.rect.right()) - prev.rect.x.max(line.rect.x)).max(0.0);
            let min_width = prev.rect.w.min(line.rect.w).max(0.001);
            (gap >= -0.35 * height
                && gap <= 0.8 * height
                && gap <= max_block_gap
                && overlap / min_width >= 0.45)
                .then_some(())
        });
        if attach.is_some() {
            if let Some(block) = blocks.last_mut() {
                block.lines.push(line_index);
            }
        } else {
            blocks.push(LayoutBlock {
                lines: vec![line_index],
            });
        }
    }
    PageLayout {
        page,
        lines,
        blocks,
    }
}

fn page_layout(
    cache: &mut WorkerCache,
    path: &str,
    page: usize,
) -> Result<(Arc<TextPage>, PageLayout), String> {
    cache.ensure_pdf(path)?;
    let WorkerCache { pdf, text, .. } = cache;
    let pdf = pdf.as_ref().expect("cached PDF");
    let index = page_index(pdf, page)?;
    let Some(text_page) = text.get(pdf, index) else {
        return Err(format!("Page {page} couldn't be read."));
    };
    let layout = build_page_layout(page, &text_page);
    Ok((text_page, layout))
}

fn job_page_layout(cache: &mut WorkerCache, path: &str, page: usize) -> ToolReply {
    let (text_page, layout) = match page_layout(cache, path, page) {
        Ok(value) => value,
        Err(message) => return ToolReply::error(message),
    };
    if layout.lines.is_empty() {
        return ToolReply::text(format!(
            "Page {page} has no extractable text layer. Use rectangles for figures or regions on this page."
        ));
    }
    let mut out = format!(
        "Page {page} layout ({:.0} x {:.0} pt). Use these exact IDs in presentation highlights and focus:\n",
        text_page.width, text_page.height
    );
    let mut out_chars = out.chars().count();
    let mut truncated = false;
    for (block_index, block) in layout.blocks.iter().enumerate() {
        let rect = layout.block_rect(block);
        let first = layout.line_id(block.lines[0]);
        let last = layout.line_id(*block.lines.last().unwrap_or(&block.lines[0]));
        let block_line = if first == last {
            format!("line {first}")
        } else {
            format!("lines {first}-{last}")
        };
        let header = format!(
            "{}  x={:.4} y={:.4} w={:.4} h={:.4}  {block_line}\n",
            layout.block_id(block_index),
            rect.x,
            rect.y,
            rect.w,
            rect.h
        );
        let header_chars = header.chars().count();
        if out_chars + header_chars > MAX_LAYOUT_CHARS {
            truncated = true;
            break;
        }
        out.push_str(&header);
        out_chars += header_chars;
        for line_index in &block.lines {
            let line = &layout.lines[*line_index];
            let text = super::html_text::collapse_whitespace(&line.text);
            let line_text = format!(
                "  {}  x={:.4} y={:.4} w={:.4} h={:.4}  \"{}\"\n",
                layout.line_id(*line_index),
                line.rect.x,
                line.rect.y,
                line.rect.w,
                line.rect.h,
                text
            );
            let line_chars = line_text.chars().count();
            if out_chars + line_chars > MAX_LAYOUT_CHARS {
                truncated = true;
                break;
            }
            out.push_str(&line_text);
            out_chars += line_chars;
        }
        if truncated {
            break;
        }
    }
    if truncated {
        out.push_str("[layout truncated]\n");
    }
    ToolReply::text(out)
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

pub(super) fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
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

pub(super) fn render_page_rgba(
    pdf: &Pdf,
    index: usize,
    target_scale: f32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let page = pdf
        .pages()
        .get(index)
        .ok_or_else(|| "Page is out of range.".to_string())?;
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

fn job_render_page(
    cache: &mut WorkerCache,
    path: &str,
    page: usize,
    max_width: Option<u32>,
) -> ToolReply {
    if let Err(message) = cache.ensure_pdf(path) {
        return ToolReply::error(message);
    }
    let pdf = cache.pdf.as_ref().expect("cached PDF");
    let index = match page_index(pdf, page) {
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
    match render_page_rgba(pdf, index, target_width / width_pt) {
        Ok((width, height, rgba)) => match encode_png(width, height, &rgba) {
            Ok(png) => {
                let image = ImageAttachment::from_png_bytes(format!("page-{page}.png"), &png);
                ToolReply {
                    result: ToolResultContent {
                        text: format!("Rendered page {page} as a {width} x {height} px image."),
                        images: vec![image],
                        is_error: false,
                    },
                }
            }
            Err(message) => ToolReply::error(message),
        },
        Err(message) => ToolReply::error(message),
    }
}

fn job_render_region(
    cache: &mut WorkerCache,
    path: &str,
    page: usize,
    rect: NormRect,
    max_width: Option<u32>,
) -> ToolReply {
    if let Err(message) = cache.ensure_pdf(path) {
        return ToolReply::error(message);
    }
    let pdf = cache.pdf.as_ref().expect("cached PDF");
    let index = match page_index(pdf, page) {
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
    match render_page_rgba(pdf, index, desired_page_width / width_pt) {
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

fn job_search(cache: &mut WorkerCache, path: &str, query: &str, max_results: usize) -> ToolReply {
    let query = query.trim();
    if query.is_empty() {
        return ToolReply::error("Search query is empty.");
    }
    let max_results = max_results.clamp(1, MAX_SEARCH_RESULTS);
    if let Err(message) = cache.ensure_pdf(path) {
        return ToolReply::error(message);
    }
    let WorkerCache { pdf, text, .. } = cache;
    let pdf = pdf.as_ref().expect("cached PDF");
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
        let Some(text_page) = text.get(pdf, page_index) else {
            continue;
        };
        let plain = plain_text(&text_page);
        if plain.is_empty() {
            continue;
        }
        let (haystack, map) = normalize_search_text(&plain);
        let original_chars: Vec<char> = plain.chars().collect();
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
            let from = original_start.saturating_sub(70);
            let to = (original_end + 1 + 90).min(original_chars.len());
            let snippet: String = original_chars[from..to].iter().collect();
            let snippet = super::html_text::collapse_whitespace(&snippet);
            let prefix = if from > 0 { "…" } else { "" };
            let suffix = if to < original_chars.len() { "…" } else { "" };
            hits.push(format!(
                "Page {}: {prefix}{snippet}{suffix}",
                page_index + 1
            ));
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

fn job_render_quiz_image(
    cache: &mut WorkerCache,
    path: &str,
    page: usize,
    rect: Option<NormRect>,
    max_width: u32,
) -> Result<ImageAttachment, String> {
    let width = max_width.clamp(400, 1600);
    let reply = match rect {
        Some(rect) => job_render_region(cache, path, page, rect, Some(width)),
        None => job_render_page(cache, path, page, Some(width)),
    };
    if reply.result.is_error {
        return Err(reply.result.text);
    }
    reply
        .result
        .images
        .into_iter()
        .next()
        .ok_or_else(|| "The page couldn't be rendered as an image.".to_string())
}

fn default_note_point(anchor: Option<NormRect>, index: usize) -> NormPoint {
    let offset = index as f32 * 0.12;
    match anchor {
        Some(rect) => NormPoint {
            x: (rect.x + rect.w + 0.02).clamp(0.05, 0.72),
            y: (rect.y + 0.02 + offset).clamp(0.04, 0.84),
        },
        None => NormPoint {
            x: 0.68,
            y: (0.08 + offset).clamp(0.04, 0.84),
        },
    }
}

fn resolve_one_slide(
    cache: &mut WorkerCache,
    input: &SlideInput,
) -> Result<PresentationSlide, String> {
    let needs_layout = input.focus.is_some() || !input.highlights.is_empty();
    let layout = if needs_layout {
        let WorkerCache { pdf, text, .. } = &mut *cache;
        let pdf = pdf
            .as_ref()
            .ok_or_else(|| "The PDF couldn't be opened.".to_string())?;
        let index = page_index(pdf, input.page)?;
        let Some(text_page) = text.get(pdf, index) else {
            return Err(format!("Page {} couldn't be read.", input.page));
        };
        let layout = build_page_layout(input.page, &text_page);
        if layout.lines.is_empty() {
            return Err(format!(
                "Page {} has no extractable text layer. Use rectangles for figures or regions instead.",
                input.page
            ));
        }
        Some(layout)
    } else {
        None
    };
    let layout = layout.as_ref();
    let mut overlays = Vec::new();
    let mut focus_rect: Option<NormRect> = None;
    let mut content_rect: Option<NormRect> = None;
    let mut include_content = |rect: NormRect| {
        content_rect = Some(match content_rect {
            Some(existing) => existing.union(rect),
            None => rect,
        });
    };
    if let Some(target) = &input.focus {
        let layout = layout.expect("layout for focus target");
        let rect = layout.target_rect(target)?;
        focus_rect = Some(rect);
        include_content(rect);
    }
    for highlight in &input.highlights {
        let layout = layout.expect("layout for highlight targets");
        let rects = layout.target_rects(&highlight.targets)?;
        let union = union_rects(rects.iter().copied());
        if focus_rect.is_none() {
            focus_rect = Some(union);
        }
        include_content(union);
        overlays.push(OverlayMark {
            page: input.page,
            kind: OverlayKind::Highlight { rects },
        });
    }
    for rectangle in &input.rectangles {
        if focus_rect.is_none() {
            focus_rect = Some(rectangle.rect);
        }
        include_content(rectangle.rect);
        overlays.push(OverlayMark {
            page: input.page,
            kind: OverlayKind::Rectangle {
                rect: rectangle.rect,
                label: rectangle.label.clone(),
            },
        });
    }
    let mut first_note_point = None;
    for (note_index, note) in input.notes.iter().enumerate() {
        let point = note
            .point
            .unwrap_or_else(|| default_note_point(focus_rect, note_index));
        first_note_point.get_or_insert(point);
        overlays.push(OverlayMark {
            page: input.page,
            kind: OverlayKind::Note {
                point,
                text: note.text.clone(),
            },
        });
    }
    let focus = if let Some(rect) = focus_rect {
        Some(NormPoint {
            x: (rect.x + rect.w * 0.5).clamp(0.0, 1.0),
            y: (rect.y + rect.h * 0.5).clamp(0.0, 1.0),
        })
    } else {
        first_note_point
    };
    Ok(PresentationSlide {
        title: input.title.clone(),
        explanation: input.explanation.clone(),
        page: input.page,
        overlays,
        focus,
        fit_region: content_rect,
    })
}

fn job_resolve_slides(
    cache: &mut WorkerCache,
    path: &str,
    slides: &[SlideInput],
) -> Vec<Result<PresentationSlide, String>> {
    if let Err(message) = cache.ensure_pdf(path) {
        return slides.iter().map(|_| Err(message.clone())).collect();
    }
    slides
        .iter()
        .map(|slide| resolve_one_slide(cache, slide))
        .collect()
}

fn job_resolve_highlight_text(
    cache: &mut WorkerCache,
    path: &str,
    page: usize,
    needle: &str,
) -> Result<Vec<NormRect>, String> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Err("No text was given to highlight.".to_string());
    }
    cache.ensure_pdf(path)?;
    let WorkerCache { pdf, text, .. } = cache;
    let pdf = pdf.as_ref().expect("cached PDF");
    let index = page_index(pdf, page)?;
    let Some(text_page) = text.get(pdf, index) else {
        return Err(format!("Page {page} couldn't be read."));
    };
    if text_page.is_empty() {
        return Err(format!("Page {page} has no text layer to highlight."));
    }
    highlight_text_rects(&text_page, page, needle)
}

fn highlight_text_rects(
    text_page: &TextPage,
    page: usize,
    needle: &str,
) -> Result<Vec<NormRect>, String> {
    let needle = needle.trim();
    if needle.is_empty() {
        return Err("No text was given to highlight.".to_string());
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
        return Err(format!("Couldn't find \"{needle}\" on page {page}."));
    }
    let Some(offset) = haystack
        .windows(needle_chars.len())
        .position(|window| window == needle_chars.as_slice())
    else {
        return Err(format!("Couldn't find \"{needle}\" on page {page}."));
    };
    let start_glyph = glyph_map[offset];
    let end_glyph = glyph_map[offset + needle_chars.len() - 1];
    let Some(selection) = text_page.selection(start_glyph, end_glyph) else {
        return Err(format!("Couldn't select \"{needle}\" on page {page}."));
    };
    if selection.rects.is_empty() {
        return Err(format!("Couldn't find \"{needle}\" on page {page}."));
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
        return Err(format!("Couldn't highlight \"{needle}\" on page {page}."));
    }
    Ok(rects)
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

fn object_page_index(
    object: &Object<'_>,
    page_ids: &HashMap<ObjectIdentifier, usize>,
) -> Option<usize> {
    match object {
        Object::Array(array) => {
            let first = array.raw_iter().next()?;
            let id = match first {
                hayro::hayro_syntax::object::MaybeRef::Ref(object_ref) => object_ref.into(),
                hayro::hayro_syntax::object::MaybeRef::NotRef(Object::Dict(dict)) => {
                    dict.obj_id()?
                }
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
        if let Some(id) = entry.obj_id()
            && !visited.insert(id)
        {
            break;
        }
        let title = entry
            .get::<Object>(b"Title")
            .and_then(|object| match object {
                Object::String(text) => Some(decode_pdf_string(text.as_bytes())),
                _ => None,
            })
            .unwrap_or_else(|| "(untitled)".to_string());
        let dest = entry.get::<Object>(b"Dest").or_else(|| {
            entry
                .get::<Dict>(b"A")
                .and_then(|action| action.get::<Object>(b"D"))
        });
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

fn job_outline(cache: &mut WorkerCache, path: &str) -> ToolReply {
    if let Err(message) = cache.ensure_pdf(path) {
        return ToolReply::error(message);
    }
    let pdf = cache.pdf.as_ref().expect("cached PDF");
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
        pdf,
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
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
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

    fn layout_pdf() -> Vec<u8> {
        let content = "BT /F1 12 Tf 20 360 Td (First line) Tj 0 -15 Td (Second line) Tj 0 -40 Td (Another block) Tj ET";
        build_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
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
        let mut cache = WorkerCache::new();
        let reply = job_page_text(&mut cache, &path, 1);
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert!(
            reply.result.text.contains("Hello PDF"),
            "{}",
            reply.result.text
        );
        let reply = job_page_text(&mut cache, &path, 2);
        assert!(
            reply.result.text.contains("Second Page"),
            "{}",
            reply.result.text
        );
        let reply = job_page_text(&mut cache, &path, 3);
        assert!(reply.result.is_error);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn searches_and_highlights_text() {
        let path = temp_pdf("search", &sample_pdf());
        let mut cache = WorkerCache::new();
        let reply = job_search(&mut cache, &path, "second page", 5);
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert!(
            reply.result.text.contains("Page 2"),
            "{}",
            reply.result.text
        );
        let reply = job_search(&mut cache, &path, "missing phrase", 5);
        assert!(
            reply.result.text.contains("No matches"),
            "{}",
            reply.result.text
        );

        let rects = job_resolve_highlight_text(&mut cache, &path, 1, "Hello PDF").unwrap();
        assert!(!rects.is_empty());
        assert!(job_resolve_highlight_text(&mut cache, &path, 1, "not there").is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn provides_exact_layout_targets_for_slides() {
        let path = temp_pdf("layout", &layout_pdf());
        let mut cache = WorkerCache::new();
        let reply = job_page_layout(&mut cache, &path, 1);
        assert!(!reply.result.is_error, "{}", reply.result.text);
        for expected in [
            "p1:b1",
            "p1:l1",
            "p1:l2",
            "p1:b2",
            "p1:l3",
            "First line",
            "Another block",
        ] {
            assert!(
                reply.result.text.contains(expected),
                "{}",
                reply.result.text
            );
        }
        let (_, layout) = page_layout(&mut cache, &path, 1).unwrap();
        assert_eq!(layout.blocks.len(), 2);
        assert_eq!(layout.blocks[0].lines, vec![0, 1]);
        assert_eq!(layout.blocks[1].lines, vec![2]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn resolves_presentation_slides_and_renders_quiz_images() {
        let path = temp_pdf("workflow", &layout_pdf());
        let mut cache = WorkerCache::new();
        let (_, layout) = page_layout(&mut cache, &path, 1).unwrap();
        let block_rects = layout.target_rects(&["p1:b1".to_string()]).unwrap();
        let line_rect = layout.target_rects(&["p1:l3".to_string()]).unwrap();
        let slides = vec![
            crate::ai::workflow::SlideInput {
                title: Some("Intro".to_string()),
                explanation: "Read the opening.".to_string(),
                page: 1,
                focus: None,
                highlights: vec![
                    crate::ai::workflow::SlideHighlightInput {
                        targets: vec!["p1:b1".to_string()],
                    },
                    crate::ai::workflow::SlideHighlightInput {
                        targets: vec!["p1:l3".to_string()],
                    },
                ],
                rectangles: vec![crate::ai::workflow::SlideRectInput {
                    rect: NormRect::new(0.05, 0.05, 0.8, 0.25),
                    label: Some("Header".to_string()),
                }],
                notes: vec![crate::ai::workflow::SlideNoteInput {
                    text: "Remember this".to_string(),
                    point: None,
                }],
            },
            crate::ai::workflow::SlideInput {
                title: None,
                explanation: "Second page.".to_string(),
                page: 1,
                focus: Some("p1:l3".to_string()),
                highlights: vec![],
                rectangles: vec![],
                notes: vec![],
            },
        ];
        let results = job_resolve_slides(&mut cache, &path, &slides);
        assert_eq!(results.len(), 2);
        let first = results[0].as_ref().unwrap();
        assert_eq!(first.page, 1);
        assert_eq!(first.overlays.len(), 4);
        assert!(first.focus.is_some());
        match &first.overlays[0].kind {
            OverlayKind::Highlight { rects } => assert_eq!(rects, &block_rects),
            other => panic!("unexpected first overlay {other:?}"),
        }
        match &first.overlays[1].kind {
            OverlayKind::Highlight { rects } => assert_eq!(rects, &line_rect),
            other => panic!("unexpected second overlay {other:?}"),
        }
        assert!(
            first
                .fit_region
                .is_some_and(|rect| rect.w > 0.5 && rect.h > 0.1),
            "slides carry the union of their highlights/rectangles for auto-fit"
        );
        let second = results[1].as_ref().unwrap();
        assert_eq!(second.fit_region, Some(line_rect[0]));
        let focus = second.focus.unwrap();
        let expected = line_rect[0];
        assert!((focus.x - (expected.x + expected.w * 0.5)).abs() < 0.0001);
        assert!((focus.y - (expected.y + expected.h * 0.5)).abs() < 0.0001);

        let bad = vec![crate::ai::workflow::SlideInput {
            title: None,
            explanation: "Missing target.".to_string(),
            page: 1,
            focus: None,
            highlights: vec![crate::ai::workflow::SlideHighlightInput {
                targets: vec!["p1:l99".to_string()],
            }],
            rectangles: vec![],
            notes: vec![],
        }];
        let bad_results = job_resolve_slides(&mut cache, &path, &bad);
        let error = bad_results[0].as_ref().unwrap_err();
        assert!(error.contains("Unknown target"), "{error}");
        let wrong_page = vec![crate::ai::workflow::SlideInput {
            title: None,
            explanation: "Wrong page target.".to_string(),
            page: 1,
            focus: None,
            highlights: vec![crate::ai::workflow::SlideHighlightInput {
                targets: vec!["p2:l1".to_string()],
            }],
            rectangles: vec![],
            notes: vec![],
        }];
        assert!(job_resolve_slides(&mut cache, &path, &wrong_page)[0].is_err());

        let full = job_render_quiz_image(&mut cache, &path, 1, None, 800).unwrap();
        assert_eq!(full.media_type, "image/png");
        assert!(full.approx_bytes() > 100);
        let crop = job_render_quiz_image(
            &mut cache,
            &path,
            1,
            Some(NormRect::new(0.0, 0.0, 0.5, 0.5)),
            800,
        )
        .unwrap();
        assert_eq!(crop.media_type, "image/png");
        assert!(job_render_quiz_image(&mut cache, &path, 9, None, 800).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn renders_page_and_region_pngs() {
        let path = temp_pdf("render", &sample_pdf());
        let mut cache = WorkerCache::new();
        let reply = job_render_page(&mut cache, &path, 1, Some(600));
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert_eq!(reply.result.images.len(), 1);
        assert_eq!(&reply.result.images[0].media_type, "image/png");
        assert!(reply.result.images[0].approx_bytes() > 100);
        let reply = job_render_region(
            &mut cache,
            &path,
            1,
            NormRect::new(0.0, 0.0, 0.5, 0.5),
            Some(600),
        );
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert!(
            reply.result.text.contains("Rendered region"),
            "{}",
            reply.result.text
        );
        assert_eq!(reply.result.images.len(), 1);
        let reply = job_render_region(
            &mut cache,
            &path,
            1,
            NormRect::new(0.0, 0.0, 0.0, 0.0),
            None,
        );
        assert!(reply.result.is_error);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn reads_outline_entries_with_pages() {
        let path = temp_pdf("outline", &sample_pdf());
        let mut cache = WorkerCache::new();
        let reply = job_outline(&mut cache, &path);
        assert!(!reply.result.is_error, "{}", reply.result.text);
        assert!(
            reply.result.text.contains("Chapter 1"),
            "{}",
            reply.result.text
        );
        assert!(
            reply.result.text.contains("page 1"),
            "{}",
            reply.result.text
        );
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
        assert_eq!(
            job_extract_attachment(&blank),
            Err(PdfAttachmentError::NoText)
        );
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
