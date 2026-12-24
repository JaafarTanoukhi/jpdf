//! Text extraction for the selectable text layer.
//!
//! We run hayro's interpreter with a custom [`Device`] that records every glyph
//! together with its bounding box in natural page points (top-left origin, after
//! the page's own `/Rotate`). The viewer uses this for text selection, copying
//! and converting a selection into a highlight annotation.
//!
//! Glyph strings are packed into one buffer per page and glyphs are fixed-size
//! records pointing into it, so a dense page costs ~32 bytes per glyph plus the
//! text itself (instead of a heap allocation per glyph).

use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, SoftMask, interpret_page,
};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{Affine, BezPath, Point, Shape};
use std::collections::HashMap;
use std::ops::Range;

/// An axis-aligned rectangle in natural page points (top-left origin).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl PageRect {
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        PageRect {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }

    pub fn width(self) -> f32 {
        self.x1 - self.x0
    }

    pub fn height(self) -> f32 {
        self.y1 - self.y0
    }

    pub fn union(self, other: PageRect) -> PageRect {
        PageRect {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }

    /// Euclidean distance from a point to the rectangle (0 inside).
    pub fn distance_to(self, x: f32, y: f32) -> f32 {
        let dx = (self.x0 - x).max(0.0).max(x - self.x1);
        let dy = (self.y0 - y).max(0.0).max(y - self.y1);
        (dx * dx + dy * dy).sqrt()
    }

    /// Intersect with the page area `[0, width] x [0, height]`.
    fn clamped(self, width: f32, height: f32) -> Option<PageRect> {
        let x0 = self.x0.max(0.0);
        let y0 = self.y0.max(0.0);
        let x1 = self.x1.min(width);
        let y1 = self.y1.min(height);
        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some(PageRect { x0, y0, x1, y1 })
        }
    }
}

/// One glyph of the text layer. The glyph's characters live in the owning
/// [`TextPage`]'s packed buffer; read them with [`TextPage::glyph_text`].
#[derive(Clone, Copy, Debug)]
pub struct TextGlyph {
    /// Bounding box in natural page points; a degenerate box marks a blank
    /// (whitespace) glyph. Read it through [`TextGlyph::rect`].
    bbox: PageRect,
    /// Y coordinate of the text baseline in natural page points.
    pub baseline_y: f32,
    /// Font size in page points (approximate em height).
    pub em: f32,
    text_start: u32,
    text_len: u32,
}

impl TextGlyph {
    /// Bounding box in natural page points, or `None` for whitespace/blank glyphs.
    pub fn rect(&self) -> Option<PageRect> {
        let bbox = self.bbox;
        (bbox.x1 > bbox.x0 && bbox.y1 > bbox.y0).then_some(bbox)
    }

    fn text_range(&self) -> Range<usize> {
        self.text_start as usize..(self.text_start + self.text_len) as usize
    }
}

/// Selectable text of one page.
#[derive(Clone, Debug, Default)]
pub struct TextPage {
    pub glyphs: Vec<TextGlyph>,
    /// All glyph strings of the page concatenated into one buffer.
    text: String,
    pub width: f32,
    pub height: f32,
}

/// Result of selecting a range of glyphs.
#[derive(Clone, Debug, Default)]
pub struct TextSelection {
    pub text: String,
    /// One merged rectangle per selected line segment, in natural page points.
    pub rects: Vec<PageRect>,
}

impl TextPage {
    /// Number of glyphs on the page.
    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    /// The characters of glyph `index` (usually a single char; ligatures may
    /// hold several). Empty for an out-of-range index.
    pub fn glyph_text(&self, index: usize) -> &str {
        self.glyphs
            .get(index)
            .and_then(|glyph| self.text.get(glyph.text_range()))
            .unwrap_or("")
    }

    /// Every glyph's text concatenated in paint order (diagnostics and tests).
    pub fn all_text(&self) -> String {
        let mut out = String::with_capacity(self.text.len());
        for index in 0..self.glyphs.len() {
            out.push_str(self.glyph_text(index));
        }
        out
    }

    /// Heap bytes held by this page (packed text + glyph records); used by the
    /// memory regression tests.
    pub fn memory_bytes(&self) -> usize {
        self.text.capacity() + self.glyphs.capacity() * std::mem::size_of::<TextGlyph>()
    }

    /// Index of the glyph closest to `(x, y)` in natural page points, within `max_dist`.
    pub fn nearest_glyph(&self, x: f32, y: f32, max_dist: f32) -> Option<usize> {
        if max_dist.is_nan() || max_dist < 0.0 {
            return None;
        }
        let max_dist_sq = max_dist * max_dist;
        let mut best: Option<(usize, f32)> = None;
        for (idx, glyph) in self.glyphs.iter().enumerate() {
            let Some(rect) = glyph.rect() else {
                continue;
            };
            let dx = (rect.x0 - x).max(0.0).max(x - rect.x1);
            let dy = (rect.y0 - y).max(0.0).max(y - rect.y1);
            let dist_sq = dx * dx + dy * dy;
            if dist_sq <= max_dist_sq && best.is_none_or(|(_, d)| dist_sq < d) {
                best = Some((idx, dist_sq));
            }
        }
        best.map(|(idx, _)| idx)
    }

    /// Build the selection between two glyph indexes (inclusive, either order).
    pub fn selection(&self, a: usize, b: usize) -> Option<TextSelection> {
        self.select_range(a, b, true)
    }

    fn selection_rects(&self, a: usize, b: usize) -> Vec<PageRect> {
        self.select_range(a, b, false)
            .map(|selection| selection.rects)
            .unwrap_or_default()
    }

    fn select_range(&self, a: usize, b: usize, include_text: bool) -> Option<TextSelection> {
        if self.glyphs.is_empty() {
            return None;
        }
        let lo = a.min(b).min(self.glyphs.len() - 1);
        let hi = a.max(b).min(self.glyphs.len() - 1);
        let mut text = String::new();
        let mut rects: Vec<PageRect> = Vec::new();
        let mut prev: Option<&TextGlyph> = None;
        let mut prev_visible: Option<&TextGlyph> = None;
        let mut has_visible = false;

        for (offset, glyph) in self.glyphs[lo..=hi].iter().enumerate() {
            let glyph_text = if include_text {
                self.glyph_text(lo + offset)
            } else {
                ""
            };
            let rect = glyph.rect();
            let line_tol = prev_visible
                .map(|p| 0.45 * p.em.max(glyph.em).max(1.0))
                .unwrap_or(0.0);
            let line_break = prev_visible.is_some_and(|p| {
                (glyph.baseline_y - p.baseline_y).abs() > line_tol
                    // A large horizontal jump also means a new line (e.g. columns).
                    || rect.is_some_and(|r| {
                        p.rect().is_some_and(|pr| {
                            let gap = (r.x0 - pr.x1).max(pr.x0 - r.x1);
                            gap > 6.0 * p.em.max(glyph.em).max(1.0)
                        })
                    })
            });

            if include_text {
                if let Some(p) = prev {
                    if line_break && prev_visible.is_some() {
                        // Only break before a glyph that actually carries text.
                        if !text.is_empty() && !text.ends_with('\n') {
                            text.push('\n');
                        }
                    } else if let (Some(pr), Some(gr)) = (p.rect(), rect) {
                        let gap = (gr.x0 - pr.x1).max(pr.x0 - gr.x1);
                        let em = p.em.min(glyph.em).max(1.0);
                        if gap > 0.25 * em
                            && !text.ends_with(' ')
                            && !text.ends_with('\n')
                            && !glyph_text.starts_with(' ')
                        {
                            text.push(' ');
                        }
                    }
                }
                text.push_str(glyph_text);
            }

            if let Some(rect) = rect {
                let merge = match (prev_visible.and_then(|p| p.rect()), rects.last()) {
                    (Some(pr), Some(last)) if !line_break && has_visible => {
                        let gap = (rect.x0 - pr.x1).max(pr.x0 - rect.x1);
                        let em = glyph.em.max(1.0);
                        // Merge across word spaces so a highlighted line is one rectangle.
                        gap <= 0.65 * em || (rect.x0 <= last.x1 && rect.x1 >= last.x0)
                    }
                    _ => false,
                };
                if merge {
                    if let Some(last) = rects.last_mut() {
                        *last = last.union(rect);
                    }
                } else {
                    rects.push(rect);
                }
                prev_visible = Some(glyph);
                has_visible = true;
            }
            prev = Some(glyph);
        }

        // Trim trailing spaces/newlines that carry no visual meaning.
        while text.ends_with(' ') || text.ends_with('\n') {
            text.pop();
        }
        if rects.is_empty() && text.is_empty() {
            return None;
        }
        Some(TextSelection { text, rects })
    }

    /// Lowercased, whitespace-collapsed text used for document search, with
    /// the same gap/line spacing rules as [`Self::selection`].
    fn search_chars_and_glyphs(&self) -> (Vec<char>, Vec<usize>) {
        let mut chars: Vec<char> = Vec::new();
        let mut glyphs: Vec<usize> = Vec::new();
        let mut last_space = true;
        let mut prev: Option<&TextGlyph> = None;
        let mut prev_visible: Option<&TextGlyph> = None;

        for (index, glyph) in self.glyphs.iter().enumerate() {
            let glyph_text = self.glyph_text(index);
            let rect = glyph.rect();
            let line_tol = prev_visible
                .map(|p| 0.45 * p.em.max(glyph.em).max(1.0))
                .unwrap_or(0.0);
            let line_break = prev_visible.is_some_and(|p| {
                (glyph.baseline_y - p.baseline_y).abs() > line_tol
                    || rect.is_some_and(|r| {
                        p.rect().is_some_and(|pr| {
                            let gap = (r.x0 - pr.x1).max(pr.x0 - r.x1);
                            gap > 6.0 * p.em.max(glyph.em).max(1.0)
                        })
                    })
            });

            if let Some(p) = prev {
                if line_break && prev_visible.is_some() {
                    push_search_space(&mut chars, &mut glyphs, index, &mut last_space);
                } else if let (Some(pr), Some(gr)) = (p.rect(), rect) {
                    let gap = (gr.x0 - pr.x1).max(pr.x0 - gr.x1);
                    let em = p.em.min(glyph.em).max(1.0);
                    if gap > 0.25 * em
                        && !glyph_text.chars().next().is_some_and(char::is_whitespace)
                    {
                        push_search_space(&mut chars, &mut glyphs, index, &mut last_space);
                    }
                }
            }
            for ch in glyph_text.chars() {
                if ch.is_whitespace() {
                    push_search_space(&mut chars, &mut glyphs, index, &mut last_space);
                } else {
                    for lower in ch.to_lowercase() {
                        chars.push(lower);
                        glyphs.push(index);
                        last_space = false;
                    }
                }
            }
            if rect.is_some() {
                prev_visible = Some(glyph);
            }
            prev = Some(glyph);
        }
        while chars.last() == Some(&' ') {
            chars.pop();
            glyphs.pop();
        }
        (chars, glyphs)
    }

    /// Normalized searchable text of the page (see [`normalize_search_text`]).
    pub fn search_text(&self) -> String {
        let (chars, _) = self.search_chars_and_glyphs();
        chars.into_iter().collect()
    }

    /// All non-overlapping case-insensitive matches of `query` on the page,
    /// each as the natural-page rectangles to highlight.
    pub fn search_matches(&self, query: &str) -> Vec<Vec<PageRect>> {
        let needle_string = normalize_search_text(query);
        if needle_string.is_empty() {
            return Vec::new();
        }
        let needle: Vec<char> = needle_string.chars().collect();
        let (haystack, glyph_map) = self.search_chars_and_glyphs();
        let mut matches = Vec::new();
        let mut index = 0;
        while index + needle.len() <= haystack.len() {
            if haystack[index..index + needle.len()] == needle[..] {
                let a = glyph_map[index];
                let b = glyph_map[index + needle.len() - 1];
                let rects = self.selection_rects(a.min(b), a.max(b));
                if !rects.is_empty() {
                    matches.push(rects);
                }
                index += needle.len();
            } else {
                index += 1;
            }
        }
        matches
    }
}

fn push_search_space(
    chars: &mut Vec<char>,
    glyphs: &mut Vec<usize>,
    glyph_index: usize,
    last_space: &mut bool,
) {
    if !chars.is_empty() && !*last_space {
        chars.push(' ');
        glyphs.push(glyph_index);
        *last_space = true;
    }
}

/// Lowercase `text` and collapse whitespace runs to single spaces (leading and
/// trailing spaces removed). Used for PDF/chat find queries and texts.
pub fn normalize_search_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            last_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Count non-overlapping matches of an already-normalized `needle` inside an
/// already-normalized `haystack`.
pub fn count_search_matches(haystack: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let mut count = 0;
    let mut offset = 0;
    while offset <= haystack.len() {
        let Some(found) = haystack[offset..].find(needle) else {
            break;
        };
        count += 1;
        offset += found + needle.len();
    }
    count
}

/// Extract the text layer of page `page_index` (0-based).
pub fn extract_text(pdf: &Pdf, page_index: usize) -> Option<TextPage> {
    let page = pdf.pages().get(page_index)?;
    let (width, height) = page.render_dimensions();
    let settings = InterpreterSettings::default();
    let cache = InterpreterCache::new();
    let transform = page.initial_transform(true).to_kurbo();
    let bbox = hayro::kurbo::Rect::new(0.0, 0.0, width as f64, height as f64);
    let mut context = Context::new(transform, bbox, &cache, pdf.xref(), settings);
    let mut collector = Collector {
        width,
        height,
        glyphs: Vec::new(),
        text: String::new(),
        recent: [RecentGlyph::default(); RECENT_GLYPHS],
        recent_len: 0,
        recent_next: 0,
        outline_boxes: HashMap::new(),
    };
    interpret_page(page, &mut context, &mut collector);
    let Collector {
        mut glyphs,
        mut text,
        ..
    } = collector;
    // Drop growth slack so cached text layers hold only what they need.
    glyphs.shrink_to_fit();
    text.shrink_to_fit();
    Some(TextPage {
        glyphs,
        text,
        width,
        height,
    })
}

/// Number of recently recorded visible glyphs kept for fake-bold dedupe.
const RECENT_GLYPHS: usize = 48;

/// A recently recorded visible glyph, pointing into [`Collector::text`].
#[derive(Clone, Copy, Default)]
struct RecentGlyph {
    text_start: u32,
    text_len: u32,
    /// Glyph origin in half-points (x * 2, y * 2, rounded).
    kx: i32,
    ky: i32,
}

struct Collector {
    width: f32,
    height: f32,
    glyphs: Vec<TextGlyph>,
    /// Packed glyph strings, referenced by `TextGlyph::text_start/text_len`.
    text: String,
    /// Recently recorded visible glyphs, used to drop duplicates caused by
    /// fake-bold text (fill + stroke of the same run). A fixed-size ring buffer
    /// of ranges into `text`, so checking and remembering allocate nothing.
    recent: [RecentGlyph; RECENT_GLYPHS],
    recent_len: usize,
    recent_next: usize,
    /// Glyph-space outline boxes keyed by `GlyphIdentifier::glyph_key`, so
    /// repeated glyphs on a page reuse one outline extraction and
    /// bounding-box pass instead of rebuilding the outline for every glyph.
    outline_boxes: HashMap<u128, Option<hayro::kurbo::Rect>>,
}

impl Collector {
    fn glyph_visible(&self, text: &str, kx: i32, ky: i32) -> bool {
        !self.recent[..self.recent_len].iter().any(|entry| {
            (entry.kx - kx).abs() <= 1
                && (entry.ky - ky).abs() <= 1
                && self.text.get(
                    entry.text_start as usize..entry.text_start as usize + entry.text_len as usize,
                ) == Some(text)
        })
    }

    fn remember(&mut self, text_start: u32, text_len: u32, kx: i32, ky: i32) {
        let entry = RecentGlyph {
            text_start,
            text_len,
            kx,
            ky,
        };
        if self.recent_len < RECENT_GLYPHS {
            self.recent[self.recent_len] = entry;
            self.recent_len += 1;
        } else {
            self.recent[self.recent_next] = entry;
            self.recent_next = (self.recent_next + 1) % RECENT_GLYPHS;
        }
    }
}

impl<'a> Device<'a> for Collector {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}

    fn push_clip_path(&mut self, _: &ClipPath) {}

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }

    fn draw_glyph_run(&mut self, glyph_run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        let mut char_buf = [0u8; 4];
        // Resolving a glyph's Unicode text can allocate and do a glyph-name
        // lookup. A GlyphRun comes from one font state, so each char code maps
        // to the same text for the whole run; borrow it from the cache instead
        // of allocating per glyph.
        let mut unicode_cache: Vec<(u32, Option<BfString>)> = Vec::new();
        for glyph in glyph_run.glyphs() {
            let code = glyph.char_code();
            let index = match unicode_cache.iter().position(|(cached, _)| *cached == code) {
                Some(index) => index,
                None => {
                    unicode_cache.push((code, glyph.as_unicode()));
                    unicode_cache.len() - 1
                }
            };
            let unicode = &unicode_cache[index].1;
            let text: &str = match unicode {
                Some(BfString::Char(c)) => c.encode_utf8(&mut char_buf),
                Some(BfString::String(s)) => s,
                None => "\u{FFFD}",
            };
            if text.is_empty() {
                continue;
            }
            let tf = props.transform * glyph.transform();
            let origin = tf * Point::ZERO;
            let (ox, oy) = (origin.x as f32, origin.y as f32);
            // Em size in page points: the transform maps glyph space (1000 units
            // per em) to page points.
            let [_, _, c, d, _, _] = tf.as_coeffs();
            let em = ((c * c + d * d).sqrt() * 1000.0) as f32;
            let em = if em.is_finite() && em > 0.0 { em } else { 1.0 };

            let blank = text.chars().all(char::is_whitespace);
            let bbox = if blank {
                PageRect::new(0.0, 0.0, 0.0, 0.0)
            } else {
                let raw: hayro::kurbo::Rect = match &**glyph {
                    Glyph::Outline(outline) => {
                        // Extract each distinct glyph outline at most once per page.
                        let key = outline.identifier().glyph_key();
                        let glyph_box = *self.outline_boxes.entry(key).or_insert_with(|| {
                            let bbox = outline.outline().bounding_box();
                            (bbox.width() > 0.0 || bbox.height() > 0.0).then_some(bbox)
                        });
                        if let Some(bbox) = glyph_box {
                            tf.transform_rect_bbox(bbox)
                        } else {
                            // No outline (e.g. space-like glyph with visible text): use metrics box.
                            logical_box(tf, 500.0)
                        }
                    }
                    Glyph::Type3(type3) => {
                        let advance = type3.advance_width().unwrap_or(500.0) as f64;
                        logical_box(tf, advance)
                    }
                };
                PageRect::new(raw.x0 as f32, raw.y0 as f32, raw.x1 as f32, raw.y1 as f32)
                    .clamped(self.width, self.height)
                    .unwrap_or(PageRect::new(0.0, 0.0, 0.0, 0.0))
            };

            let kx = (ox * 2.0).round() as i32;
            let ky = (oy * 2.0).round() as i32;
            if !blank && !self.glyph_visible(text, kx, ky) {
                continue;
            }
            let text_start = self.text.len() as u32;
            self.text.push_str(text);
            let text_len = self.text.len() as u32 - text_start;
            if !blank {
                self.remember(text_start, text_len, kx, ky);
            }
            self.glyphs.push(TextGlyph {
                bbox,
                baseline_y: oy,
                em,
                text_start,
                text_len,
            });
        }
    }

    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}

    fn pop_clip(&mut self) {}

    fn pop_transparency_group(&mut self) {}
}

/// A typical text bounding box in glyph space (1000 units per em, y up).
fn logical_box(tf: Affine, advance: f64) -> hayro::kurbo::Rect {
    let box_rect = hayro::kurbo::Rect::new(0.0, -220.0, advance.max(1.0), 800.0);
    tf.transform_rect_bbox(box_rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    type GlyphSpec<'a> = (&'a str, Option<PageRect>, f32, f32);

    fn glyph(
        text: &str,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        baseline: f32,
        em: f32,
    ) -> GlyphSpec<'_> {
        (text, Some(PageRect::new(x0, y0, x1, y1)), baseline, em)
    }

    fn blank(text: &str, baseline: f32, em: f32) -> GlyphSpec<'_> {
        (text, None, baseline, em)
    }

    fn page_with(glyphs: Vec<GlyphSpec<'_>>, width: f32, height: f32) -> TextPage {
        let mut text = String::new();
        let mut records = Vec::with_capacity(glyphs.len());
        for (glyph_text, rect, baseline_y, em) in glyphs {
            let text_start = text.len() as u32;
            text.push_str(glyph_text);
            let text_len = text.len() as u32 - text_start;
            records.push(TextGlyph {
                bbox: rect.unwrap_or(PageRect::new(0.0, 0.0, 0.0, 0.0)),
                baseline_y,
                em,
                text_start,
                text_len,
            });
        }
        TextPage {
            glyphs: records,
            text,
            width,
            height,
        }
    }

    #[test]
    fn glyph_records_stay_compact() {
        // The text layer cache keeps dozens of pages in memory; glyph records
        // must stay a fixed small size with the strings packed in one buffer.
        assert!(
            std::mem::size_of::<TextGlyph>() <= 32,
            "TextGlyph grew to {} bytes (budget 32)",
            std::mem::size_of::<TextGlyph>()
        );
        let specs: Vec<GlyphSpec<'_>> = (0..1000)
            .map(|i| blank("a", 10.0 + i as f32, 10.0))
            .collect();
        let page = page_with(specs, 600.0, 800.0);
        assert_eq!(page.glyphs.len(), 1000);
        assert_eq!(page.glyph_text(999), "a");
        assert!(
            page.memory_bytes() <= 40_000,
            "1000 single-char glyphs should use ~33 KB, used {} bytes",
            page.memory_bytes()
        );
    }

    #[test]
    fn glyph_text_handles_multibyte_unicode() {
        let page = page_with(
            vec![
                glyph("ℝ", 10.0, 10.0, 22.0, 22.0, 20.0, 12.0),
                glyph("≤", 23.0, 10.0, 33.0, 22.0, 20.0, 12.0),
                glyph("fi", 34.0, 10.0, 44.0, 22.0, 20.0, 12.0),
            ],
            100.0,
            100.0,
        );
        assert_eq!(page.glyph_text(0), "ℝ");
        assert_eq!(page.glyph_text(1), "≤");
        assert_eq!(page.glyph_text(2), "fi");
        assert_eq!(page.glyph_text(3), "");
        assert_eq!(page.all_text(), "ℝ≤fi");
        let selection = page.selection(0, 2).unwrap();
        assert_eq!(selection.text, "ℝ≤fi");
        assert_eq!(selection.rects.len(), 1);
    }

    #[test]
    fn rect_distance_and_union() {
        let r = PageRect::new(10.0, 10.0, 20.0, 20.0);
        assert_eq!(r.distance_to(15.0, 15.0), 0.0);
        assert!((r.distance_to(23.0, 14.0) - 3.0).abs() < 1e-5);
        let u = r.union(PageRect::new(0.0, 12.0, 5.0, 14.0));
        assert_eq!(u, PageRect::new(0.0, 10.0, 20.0, 20.0));
    }

    #[test]
    fn selection_of_a_line_merges_rects() {
        let page = page_with(
            vec![
                glyph("H", 10.0, 10.0, 18.0, 22.0, 20.0, 12.0),
                glyph("i", 19.0, 10.0, 22.0, 22.0, 20.0, 12.0),
                blank(" ", 20.0, 12.0),
                glyph("!", 28.0, 10.0, 31.0, 22.0, 20.0, 12.0),
            ],
            100.0,
            100.0,
        );
        let sel = page.selection(0, 3).unwrap();
        assert_eq!(sel.text, "Hi !");
        assert_eq!(sel.rects.len(), 1);
        assert_eq!(sel.rects[0], PageRect::new(10.0, 10.0, 31.0, 22.0));
    }

    #[test]
    fn selection_across_lines_adds_newline_and_rects() {
        let page = page_with(
            vec![
                glyph("A", 10.0, 10.0, 20.0, 22.0, 20.0, 12.0),
                glyph("B", 21.0, 10.0, 31.0, 22.0, 20.0, 12.0),
                glyph("C", 10.0, 40.0, 20.0, 52.0, 50.0, 12.0),
            ],
            100.0,
            100.0,
        );
        let sel = page.selection(0, 2).unwrap();
        assert_eq!(sel.text, "AB\nC");
        assert_eq!(sel.rects.len(), 2);
    }

    #[test]
    fn selection_reversed_and_clamped() {
        let page = page_with(
            vec![
                glyph("A", 10.0, 10.0, 20.0, 22.0, 20.0, 12.0),
                glyph("B", 21.0, 10.0, 31.0, 22.0, 20.0, 12.0),
            ],
            100.0,
            100.0,
        );
        let sel = page.selection(5, 0).unwrap();
        assert_eq!(sel.text, "AB");
        assert!(page.selection(0, 0).unwrap().text == "A");
    }

    #[test]
    fn nearest_glyph_skips_blank_glyphs() {
        let page = page_with(
            vec![
                blank(" ", 20.0, 12.0),
                glyph("A", 10.0, 10.0, 20.0, 22.0, 20.0, 12.0),
            ],
            100.0,
            100.0,
        );
        assert_eq!(page.nearest_glyph(2.0, 15.0, 5.0), None);
        assert_eq!(page.nearest_glyph(12.0, 15.0, 5.0), Some(1));
    }

    #[test]
    fn search_text_and_matches_follow_selection_spacing() {
        let page = page_with(
            vec![
                glyph("Open", 10.0, 10.0, 32.0, 22.0, 20.0, 12.0),
                glyph("under", 38.0, 10.0, 66.0, 22.0, 20.0, 12.0),
                glyph("closed", 10.0, 40.0, 52.0, 52.0, 50.0, 12.0),
            ],
            100.0,
            100.0,
        );
        let text = page.search_text();
        assert_eq!(text, "open under closed");
        let selection = page.selection(0, 2).unwrap();
        assert_eq!(super::normalize_search_text(&selection.text), text);
        let matches = page.search_matches("under CLOSED");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].len(), 2);
        assert_eq!(page.search_matches("open under").len(), 1);
        assert!(page.search_matches("missing").is_empty());
        assert_eq!(super::count_search_matches(&text, "o"), 2);
        assert_eq!(super::count_search_matches(&text, "closed"), 1);
    }
}
