//! PDF document outline (bookmarks / table of contents) extraction.
//!
//! The outline is a tree of items hanging off the catalog's `/Outlines` dict.
//! Each item has a title and an optional destination (a page plus an optional
//! view position), which is flattened here into pre-order entries so the UI
//! can draw and filter the tree without touching hayro.

use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::dict::Dict;
use hayro::hayro_syntax::object::{Array, MaybeRef, Name, Object, ObjectIdentifier};
use hayro::hayro_syntax::page::Rotation;
use std::collections::{HashMap, HashSet};

/// Upper bound on outline entries kept for the UI (protects against cyclic or
/// pathologically large outline trees).
pub const MAX_OUTLINE_ENTRIES: usize = 5000;
const MAX_OUTLINE_DEPTH: usize = 24;
const MAX_TITLE_CHARS: usize = 300;

/// One outline (bookmark / chapter) entry in pre-order.
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineEntry {
    pub title: String,
    /// Nesting depth, 0 for top-level entries.
    pub depth: usize,
    /// Zero-based destination page, when the entry resolves to one.
    pub page: Option<usize>,
    /// Normalized vertical destination position from the top of the displayed
    /// natural page (0 = page top), when the destination specifies one.
    pub top: Option<f32>,
    /// Index of the parent entry in the flat entry list.
    pub parent: Option<usize>,
    /// True when this entry has child entries that are present in the list.
    pub has_children: bool,
}

/// Outline item before destination resolution (keeps the raw destination
/// object so named destinations can be resolved in one batched tree walk).
struct RawOutlineEntry<'a> {
    title: String,
    depth: usize,
    parent: Option<usize>,
    has_children: bool,
    dest: Option<Object<'a>>,
}

/// Cheap check for whether the document has a readable `/Outlines` tree.
pub fn has_outline(pdf: &Pdf) -> bool {
    let root_id = pdf.xref().root_id();
    pdf.xref()
        .get::<Dict>(root_id)
        .and_then(|catalog| catalog.get::<Dict>(b"Outlines"))
        .and_then(|outlines| outlines.get::<Dict>(b"First"))
        .is_some()
}

/// Read the document outline of `pdf`. Returns an empty list when the document
/// has no outline or the outline cannot be read.
pub fn parse_outline(pdf: &Pdf) -> Vec<OutlineEntry> {
    parse_outline_limited(pdf, MAX_OUTLINE_ENTRIES)
}

/// Read at most `limit` outline entries (used by the AI `get_outline` tool to
/// stop parsing once its reply cap is reached).
pub fn parse_outline_limited(pdf: &Pdf, limit: usize) -> Vec<OutlineEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let root_id = pdf.xref().root_id();
    let Some(catalog) = pdf.xref().get::<Dict>(root_id) else {
        return Vec::new();
    };
    let Some(outlines) = catalog.get::<Dict>(b"Outlines") else {
        return Vec::new();
    };
    let Some(first) = outlines.get::<Dict>(b"First") else {
        return Vec::new();
    };
    let mut visited = HashSet::new();
    if let Some(id) = outlines.obj_id() {
        visited.insert(id);
    }
    let mut raw = Vec::new();
    collect_raw(&first, 0, None, &mut visited, limit, &mut raw);
    let names = collect_named_destinations(&catalog, &raw);
    let mut pages = PageResolver::new(pdf);
    raw.into_iter()
        .map(|item| {
            let resolved = item
                .dest
                .as_ref()
                .and_then(|dest| resolve_dest(dest, &names, &mut pages, 0));
            OutlineEntry {
                title: item.title,
                depth: item.depth,
                page: resolved.map(|(page, _)| page),
                top: resolved.and_then(|(_, top)| top),
                parent: item.parent,
                has_children: item.has_children,
            }
        })
        .collect()
}

fn collect_raw<'a>(
    item: &Dict<'a>,
    depth: usize,
    parent: Option<usize>,
    visited: &mut HashSet<ObjectIdentifier>,
    limit: usize,
    entries: &mut Vec<RawOutlineEntry<'a>>,
) {
    if depth > MAX_OUTLINE_DEPTH {
        return;
    }
    let mut current = Some(item.clone());
    let mut guard = 0usize;
    while let Some(entry) = current {
        if entries.len() >= limit || guard >= limit {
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
                Object::String(text) => Some(decode_outline_title(text.as_bytes())),
                _ => None,
            })
            .unwrap_or_else(|| "(untitled)".to_string());
        let dest = entry_destination(&entry);
        let index = entries.len();
        entries.push(RawOutlineEntry {
            title,
            depth,
            parent,
            has_children: false,
            dest,
        });
        if depth < MAX_OUTLINE_DEPTH
            && entries.len() < limit
            && let Some(child) = entry.get::<Dict>(b"First")
        {
            let before = entries.len();
            collect_raw(&child, depth + 1, Some(index), visited, limit, entries);
            entries[index].has_children = entries.len() > before;
        }
        current = entry.get::<Dict>(b"Next");
    }
}

/// Destination of an outline item: `/Dest` when present and non-null, else the
/// `/D` of a local GoTo action (other action kinds such as remote GoToR or
/// Launch must not be resolved against local named destinations).
fn entry_destination<'a>(entry: &Dict<'a>) -> Option<Object<'a>> {
    if let Some(dest) = entry.get::<Object>(b"Dest")
        && !matches!(dest, Object::Null(_))
    {
        return Some(dest);
    }
    let action = entry.get::<Dict>(b"A")?;
    if let Some(kind) = action.get::<Name>(b"S")
        && kind.as_ref() != b"GoTo"
    {
        return None;
    }
    action
        .get::<Object>(b"D")
        .filter(|dest| !matches!(dest, Object::Null(_)))
}

/// PDFDocEncoding single-byte mapping for the ranges that differ from Latin-1
/// (PDF 32000-1 Annex D.2).
fn pdf_doc_char(byte: u8) -> char {
    match byte {
        0x18 => '\u{02D8}',
        0x19 => '\u{02C7}',
        0x1A => '\u{02C6}',
        0x1B => '\u{02D9}',
        0x1C => '\u{02DD}',
        0x1D => '\u{02DB}',
        0x1E => '\u{02DA}',
        0x1F => '\u{02DC}',
        0x80 => '\u{2022}',
        0x81 => '\u{2020}',
        0x82 => '\u{2021}',
        0x83 => '\u{2026}',
        0x84 => '\u{2014}',
        0x85 => '\u{2013}',
        0x86 => '\u{0192}',
        0x87 => '\u{2044}',
        0x88 => '\u{2039}',
        0x89 => '\u{203A}',
        0x8A => '\u{2212}',
        0x8B => '\u{2030}',
        0x8C => '\u{201E}',
        0x8D => '\u{201C}',
        0x8E => '\u{201D}',
        0x8F => '\u{2018}',
        0x90 => '\u{2019}',
        0x91 => '\u{201A}',
        0x92 => '\u{2122}',
        0x93 => '\u{FB01}',
        0x94 => '\u{FB02}',
        0x95 => '\u{0141}',
        0x96 => '\u{0152}',
        0x97 => '\u{0160}',
        0x98 => '\u{0178}',
        0x99 => '\u{017D}',
        0x9A => '\u{0131}',
        0x9B => '\u{0142}',
        0x9C => '\u{0153}',
        0x9D => '\u{0161}',
        0x9E => '\u{017E}',
        0xA0 => '\u{20AC}',
        _ => byte as char,
    }
}

struct TitleBuilder {
    out: String,
    chars: usize,
    pending_space: bool,
    truncated: bool,
}

impl TitleBuilder {
    fn new() -> Self {
        Self {
            out: String::new(),
            chars: 0,
            pending_space: false,
            truncated: false,
        }
    }

    fn push(&mut self, ch: char) {
        if self.truncated {
            return;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !self.out.is_empty() {
                self.pending_space = true;
            }
            return;
        }
        if ch == '\u{200B}' || ch == '\u{FEFF}' {
            return;
        }
        if self.chars >= MAX_TITLE_CHARS {
            self.truncated = true;
            return;
        }
        if self.pending_space {
            self.out.push(' ');
            self.chars += 1;
            self.pending_space = false;
            if self.chars >= MAX_TITLE_CHARS {
                self.truncated = true;
                return;
            }
        }
        self.out.push(ch);
        self.chars += 1;
    }

    fn finish(mut self) -> String {
        if self.truncated {
            self.out.push('…');
        }
        let len = self.out.trim_end().len();
        self.out.truncate(len);
        self.out
    }
}

/// Decode a PDF text string (UTF-16BE with BOM, UTF-8 with BOM, or byte text)
/// and normalize it into a single-line outline title in one pass.
fn decode_outline_title(bytes: &[u8]) -> String {
    let mut builder = TitleBuilder::new();
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units = rest
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]));
        for ch in char::decode_utf16(units) {
            builder.push(ch.unwrap_or('\u{FFFD}'));
            if builder.truncated {
                break;
            }
        }
    } else if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        for ch in String::from_utf8_lossy(rest).chars() {
            builder.push(ch);
            if builder.truncated {
                break;
            }
        }
    } else {
        for &byte in bytes {
            builder.push(pdf_doc_char(byte));
            if builder.truncated {
                break;
            }
        }
    }
    let title = builder.finish();
    if title.is_empty() {
        "(untitled)".to_string()
    } else {
        title
    }
}

fn collect_dest_names(dest: &Object<'_>, depth: usize, out: &mut HashSet<Vec<u8>>) {
    if depth > 8 {
        return;
    }
    match dest {
        Object::Array(_) => {}
        Object::Dict(dict) => {
            if let Some(inner) = dict
                .get::<Object>(b"D")
                .or_else(|| dict.get::<Object>(b"Dest"))
            {
                collect_dest_names(&inner, depth + 1, out);
            }
        }
        Object::String(name) => {
            out.insert(name.as_bytes().to_vec());
        }
        Object::Name(name) => {
            out.insert(name.as_ref().to_vec());
        }
        _ => {}
    }
}

/// Resolve every named destination referenced by the outline in a single pass
/// over the catalog's `/Dests` dict and `/Names /Dests` tree.
fn collect_named_destinations<'a>(
    catalog: &Dict<'a>,
    raw: &[RawOutlineEntry<'a>],
) -> HashMap<Vec<u8>, Object<'a>> {
    let mut wanted: HashSet<Vec<u8>> = HashSet::new();
    for entry in raw {
        if let Some(dest) = &entry.dest {
            collect_dest_names(dest, 0, &mut wanted);
        }
    }
    let mut found = HashMap::new();
    if wanted.is_empty() {
        return found;
    }
    if let Some(dests) = catalog.get::<Dict>(b"Dests") {
        for key in &wanted {
            if let Some(value) = dests.get::<Object>(key.as_slice()) {
                found.insert(key.clone(), value);
            }
        }
    }
    if found.len() < wanted.len()
        && let Some(names) = catalog.get::<Dict>(b"Names")
        && let Some(tree) = names.get::<Dict>(b"Dests")
    {
        let mut visited = HashSet::new();
        collect_name_tree(tree, 0, &wanted, &mut visited, &mut found);
    }
    found
}

fn collect_name_tree<'a>(
    node: Dict<'a>,
    depth: usize,
    wanted: &HashSet<Vec<u8>>,
    visited: &mut HashSet<ObjectIdentifier>,
    found: &mut HashMap<Vec<u8>, Object<'a>>,
) {
    if depth > 16 || found.len() >= wanted.len() {
        return;
    }
    if let Some(id) = node.obj_id()
        && !visited.insert(id)
    {
        return;
    }
    if let Some(names) = node.get::<Array>(b"Names") {
        let mut items = names.iter::<Object>();
        while let (Some(key), Some(value)) = (items.next(), items.next()) {
            if let Object::String(key) = key
                && wanted.contains(key.as_bytes())
                && !found.contains_key(key.as_bytes())
            {
                found.insert(key.as_bytes().to_vec(), value);
                if found.len() >= wanted.len() {
                    return;
                }
            }
        }
    }
    if let Some(kids) = node.get::<Array>(b"Kids") {
        for kid in kids.iter::<Dict>() {
            collect_name_tree(kid, depth + 1, wanted, visited, found);
            if found.len() >= wanted.len() {
                return;
            }
        }
    }
}

fn resolve_dest<'a>(
    dest: &Object<'a>,
    names: &HashMap<Vec<u8>, Object<'a>>,
    pages: &mut PageResolver<'a>,
    depth: usize,
) -> Option<(usize, Option<f32>)> {
    if depth > 8 {
        return None;
    }
    match dest {
        Object::Array(array) => pages.resolve_array(array),
        Object::Dict(dict) => {
            let inner = dict
                .get::<Object>(b"D")
                .or_else(|| dict.get::<Object>(b"Dest"))?;
            resolve_dest(&inner, names, pages, depth + 1)
        }
        Object::String(name) => {
            let resolved = names.get(name.as_bytes())?;
            resolve_dest(resolved, names, pages, depth + 1)
        }
        Object::Name(name) => {
            let resolved = names.get(name.as_ref())?;
            resolve_dest(resolved, names, pages, depth + 1)
        }
        _ => None,
    }
}

struct PageResolver<'a> {
    pdf: &'a Pdf,
    page_ids: Option<HashMap<ObjectIdentifier, usize>>,
}

impl<'a> PageResolver<'a> {
    fn new(pdf: &'a Pdf) -> Self {
        Self {
            pdf,
            page_ids: None,
        }
    }

    fn page_ids(&mut self) -> &HashMap<ObjectIdentifier, usize> {
        if self.page_ids.is_none() {
            let mut ids = HashMap::with_capacity(self.pdf.pages().len());
            for (index, page) in self.pdf.pages().iter().enumerate() {
                if let Some(id) = page.raw().obj_id() {
                    ids.insert(id, index);
                }
            }
            self.page_ids = Some(ids);
        }
        self.page_ids.as_ref().expect("page ids")
    }

    /// Resolve an explicit destination array (`[page /Style …]`) to its page
    /// index and optional normalized top position on that page.
    fn resolve_array(&mut self, array: &Array<'a>) -> Option<(usize, Option<f32>)> {
        let mut raw = array.raw_iter();
        let first = raw.next()?;
        let page_index = match first {
            MaybeRef::Ref(object_ref) => *self.page_ids().get(&object_ref.into())?,
            MaybeRef::NotRef(Object::Dict(dict)) => *self.page_ids().get(&dict.obj_id()?)?,
            MaybeRef::NotRef(Object::Number(number)) => {
                let value = number.as_f32();
                if value < 0.0 || value.fract() != 0.0 {
                    return None;
                }
                let index = value as usize;
                if index >= self.pdf.pages().len() {
                    return None;
                }
                index
            }
            _ => return None,
        };
        // Read the view style and optional top value directly from the raw
        // array entries so the leading page reference is never resolved and
        // parsed again (the common case: inline names/numbers).
        let style = raw.next();
        let top = match style {
            Some(MaybeRef::NotRef(Object::Name(name))) => {
                let style: &[u8] = name.as_ref();
                let value = if style == b"XYZ" {
                    // [page /XYZ left top zoom]
                    raw.nth(1)
                } else if style == b"FitH" || style == b"FitBH" {
                    // [page /FitH top] and [page /FitBH top]
                    raw.next()
                } else if style == b"FitR" {
                    // [page /FitR left bottom right top]
                    raw.nth(3)
                } else {
                    None
                };
                match value {
                    Some(MaybeRef::NotRef(Object::Number(number))) => {
                        self.page_top(page_index, number.as_f32())
                    }
                    Some(MaybeRef::Ref(_)) => {
                        return self.resolve_array_indirect_tail(array, page_index);
                    }
                    _ => None,
                }
            }
            Some(MaybeRef::Ref(_)) => {
                return self.resolve_array_indirect_tail(array, page_index);
            }
            _ => None,
        };
        Some((page_index, top))
    }

    /// Rare fallback when the destination style or top coordinate is an
    /// indirect reference.
    fn resolve_array_indirect_tail(
        &self,
        array: &Array<'a>,
        page_index: usize,
    ) -> Option<(usize, Option<f32>)> {
        let mut rest = array.iter::<Object>().skip(1);
        let top_object = match rest.next()? {
            Object::Name(name) => {
                let style: &[u8] = name.as_ref();
                if style == b"XYZ" {
                    rest.nth(1)
                } else if style == b"FitH" || style == b"FitBH" {
                    rest.next()
                } else if style == b"FitR" {
                    rest.nth(3)
                } else {
                    None
                }
            }
            _ => None,
        };
        let top = match top_object {
            Some(Object::Number(number)) => self.page_top(page_index, number.as_f32()),
            _ => None,
        };
        Some((page_index, top))
    }

    fn page_top(&self, page_index: usize, top: f32) -> Option<f32> {
        if !top.is_finite() {
            return None;
        }
        let page = self.pdf.pages().get(page_index)?;
        if !matches!(page.rotation(), Rotation::None) {
            return None;
        }
        let crop = page.intersected_crop_box();
        let height = crop.height() as f32;
        if height <= 0.0 {
            return None;
        }
        let bottom = crop.y0 as f32;
        let y = (1.0 - (top - bottom) / height).clamp(0.0, 1.0);
        (y > 0.005).then_some(y)
    }
}

/// Index of the outline entry that best represents the current reading
/// position: `page` is 1-based and `page_y` is the normalized natural
/// y-from-top of the page point being read. The deepest/last entry in reading
/// order at or before that position wins; entries without a destination never
/// match.
pub fn active_entry(outline: &[OutlineEntry], page: usize, page_y: f32) -> Option<usize> {
    let current = page.saturating_sub(1);
    let y = page_y.clamp(0.0, 1.0) + 0.01;
    let mut best: Option<(usize, f32, usize)> = None;
    for (index, entry) in outline.iter().enumerate() {
        let Some(entry_page) = entry.page else {
            continue;
        };
        if entry_page > current {
            continue;
        }
        let top = entry.top.unwrap_or(0.0);
        if entry_page == current && top > y {
            continue;
        }
        let key = (entry_page, top, index);
        if best.is_none_or(|best| key >= best) {
            best = Some(key);
        }
    }
    best.map(|(_, _, index)| index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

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

    fn outline_pdf() -> Vec<u8> {
        build_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R /Dests 12 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> /Contents 7 0 R >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 8 0 R >>".to_string(),
            "<< /Type /Outlines /First 9 0 R /Last 11 0 R /Count 3 >>".to_string(),
            "<< /Length 44 >>\nstream\nBT /F1 18 Tf 20 350 Td (Hello PDF) Tj ET\nendstream".to_string(),
            "<< /Length 44 >>\nstream\nBT /F1 18 Tf 20 350 Td (Second Page) Tj ET\nendstream".to_string(),
            "<< /Title (Chapter\\n  1) /Parent 6 0 R /Next 11 0 R /First 10 0 R /Last 10 0 R /Dest [3 0 R /XYZ 0 400 0] >>".to_string(),
            "<< /Title (1.1 Section) /Parent 9 0 R /Dest [3 0 R /FitH 200] >>".to_string(),
            "<< /Title (Chapter 2) /Parent 6 0 R /A << /S /GoTo /D (chap2) >> >>".to_string(),
            "<< /chap2 [5 0 R /XYZ 0 100 0] >>".to_string(),
        ])
    }

    #[test]
    fn parses_nested_outline_with_destinations_and_positions() {
        let bytes = Arc::new(outline_pdf());
        let pdf = Pdf::new(bytes).expect("valid PDF");
        let outline = parse_outline(&pdf);
        assert_eq!(outline.len(), 3);

        assert_eq!(outline[0].title, "Chapter 1");
        assert_eq!(outline[0].depth, 0);
        assert_eq!(outline[0].page, Some(0));
        assert_eq!(outline[0].top, None, "page-top destinations have no offset");
        assert_eq!(outline[0].parent, None);
        assert!(outline[0].has_children);

        assert_eq!(outline[1].title, "1.1 Section");
        assert_eq!(outline[1].depth, 1);
        assert_eq!(outline[1].page, Some(0));
        assert_eq!(outline[1].top, Some(0.5));
        assert_eq!(outline[1].parent, Some(0));
        assert!(!outline[1].has_children);

        assert_eq!(outline[2].title, "Chapter 2");
        assert_eq!(outline[2].depth, 0);
        assert_eq!(outline[2].page, Some(1));
        assert_eq!(outline[2].top, Some(0.75));
        assert_eq!(outline[2].parent, None);
        assert!(!outline[2].has_children);
    }

    #[test]
    fn resolves_named_destinations_from_name_tree_and_dest_styles() {
        let bytes = Arc::new(build_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /Outlines 6 0 R /Names << /Dests 13 0 R >> >>"
                .to_string(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /CropBox [10 20 290 380] >>"
                .to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Rotate 90 >>".to_string(),
            "<< /Type /Outlines /First 9 0 R /Last 12 0 R /Count 4 >>".to_string(),
            "null".to_string(),
            "null".to_string(),
            "<< /Title (Tree A) /Parent 6 0 R /Next 10 0 R /A << /S /GoTo /D (a) >> >>".to_string(),
            "<< /Title (Tree B) /Parent 6 0 R /Next 11 0 R /Dest /b >>".to_string(),
            "<< /Title (Tree C) /Parent 6 0 R /Next 12 0 R /Dest [3 0 R /FitR 0 0 300 110] >>"
                .to_string(),
            "<< /Title (Rotated) /Parent 6 0 R /Dest [5 0 R /FitH 100] >>".to_string(),
            "<< /Kids [14 0 R] >>".to_string(),
            "<< /Limits [(a) (b)] /Names [(a) [3 0 R /XYZ 0 380 0] (b) [3 0 R /FitBH 290]] >>"
                .to_string(),
        ]));
        let pdf = Pdf::new(bytes).expect("valid PDF");
        let outline = parse_outline(&pdf);
        assert_eq!(outline.len(), 4);
        assert_eq!(outline[0].page, Some(0));
        assert_eq!(outline[0].top, None, "top-aligned XYZ has no offset");
        assert_eq!(outline[1].page, Some(0));
        assert_eq!(outline[1].top, Some(0.25));
        // FitR top = 110 on a crop box [10 20 290 380] (height 360):
        // y = 1 - (110 - 20) / 360 = 0.75.
        assert_eq!(outline[2].page, Some(0));
        assert_eq!(outline[2].top, Some(0.75));
        assert_eq!(outline[3].page, Some(1));
        assert_eq!(outline[3].top, None, "rotated pages skip top positions");
    }

    #[test]
    fn title_decoding_normalizes_and_truncates() {
        let long = "A".repeat(400);
        let bytes = Arc::new(build_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>".to_string(),
            "null".to_string(),
            "<< /Type /Outlines /First 6 0 R /Last 10 0 R /Count 5 >>".to_string(),
            // UTF-16BE "Hi &="
            "<< /Title <FEFF0048006900200026003D> /Next 7 0 R /Dest [3 0 R /Fit] >>".to_string(),
            "<< /Title (   \\n\\t  ) /Next 8 0 R /Dest [3 0 R /Fit] >>".to_string(),
            format!("<< /Title ({long}) /Next 9 0 R /Dest [3 0 R /Fit] >>"),
            // UTF-16BE "Has\u{200B}zero" (zero-width space removed).
            "<< /Title <FEFF004800610073200B007A00650072006F> /Next 10 0 R /Dest [3 0 R /Fit] >>"
                .to_string(),
            // PDFDocEncoding 0x84 is an em dash and must not be stripped.
            "<< /Title (1 \\204 Intro) /Dest [3 0 R /Fit] >>".to_string(),
        ]));
        let pdf = Pdf::new(bytes).expect("valid PDF");
        let outline = parse_outline(&pdf);
        assert_eq!(outline.len(), 5);
        assert_eq!(outline[0].title, "Hi &=");
        assert_eq!(outline[1].title, "(untitled)");
        assert_eq!(outline[2].title.chars().count(), MAX_TITLE_CHARS + 1);
        assert!(outline[2].title.ends_with('…'));
        assert_eq!(outline[3].title, "Haszero");
        assert_eq!(outline[4].title, "1 — Intro");
    }

    #[test]
    fn caps_entries_depth_and_cycles() {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>".to_string(),
            "null".to_string(),
            "<< /Type /Outlines /First 6 0 R /Last 6 0 R >>".to_string(),
        ];
        // 30 nested levels (objects 6..35): each entry has a child one level deeper.
        for level in 0..30 {
            let id = 6 + level;
            let next = if level < 29 {
                format!(" /First {} 0 R", id + 1)
            } else {
                String::new()
            };
            objects.push(format!(
                "<< /Title (Level {level}) /Parent {} 0 R{next} /Dest [3 0 R /Fit] >>",
                if level == 0 { 5 } else { id - 1 }
            ));
        }
        let bytes = Arc::new(build_pdf(&objects));
        let pdf = Pdf::new(bytes).expect("valid PDF");
        let outline = parse_outline(&pdf);
        assert_eq!(outline.len(), MAX_OUTLINE_DEPTH + 1);
        assert_eq!(
            outline.iter().map(|entry| entry.depth).max(),
            Some(MAX_OUTLINE_DEPTH)
        );
        assert_eq!(outline[0].title, "Level 0");
        assert_eq!(
            outline.last().unwrap().title,
            format!("Level {MAX_OUTLINE_DEPTH}")
        );
        assert!(outline[0].has_children);
        assert!(!outline.last().unwrap().has_children);
    }

    #[test]
    fn stops_on_cyclic_sibling_chain() {
        let bytes = Arc::new(build_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>".to_string(),
            "null".to_string(),
            "<< /Type /Outlines /First 6 0 R /Last 7 0 R >>".to_string(),
            "<< /Title (One) /Next 7 0 R /Dest [3 0 R /Fit] >>".to_string(),
            "<< /Title (Two) /Next 6 0 R /Dest [3 0 R /Fit] >>".to_string(),
        ]));
        let pdf = Pdf::new(bytes).expect("valid PDF");
        let outline = parse_outline(&pdf);
        assert_eq!(outline.len(), 2);
        assert_eq!(outline[0].title, "One");
        assert_eq!(outline[1].title, "Two");
    }

    #[test]
    fn caps_flat_outline_entries_at_the_limit() {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>".to_string(),
            "null".to_string(),
            "<< /Type /Outlines /First 6 0 R /Last 6005 0 R >>".to_string(),
        ];
        for index in 0..MAX_OUTLINE_ENTRIES + 10 {
            let id = 6 + index;
            let next = if index + 1 < MAX_OUTLINE_ENTRIES + 10 {
                format!(" /Next {} 0 R", id + 1)
            } else {
                String::new()
            };
            objects.push(format!(
                "<< /Title (Entry {index}) /Parent 5 0 R{next} /Dest [3 0 R /Fit] >>"
            ));
        }
        let bytes = Arc::new(build_pdf(&objects));
        let pdf = Pdf::new(bytes).expect("valid PDF");
        let outline = parse_outline(&pdf);
        assert_eq!(outline.len(), MAX_OUTLINE_ENTRIES);
        assert_eq!(outline[0].title, "Entry 0");
        assert_eq!(outline[MAX_OUTLINE_ENTRIES - 1].page, Some(0));
        let limited = parse_outline_limited(&pdf, 3);
        assert_eq!(limited.len(), 3);
        assert_eq!(limited[2].title, "Entry 2");
    }

    #[test]
    fn active_entry_follows_reading_order() {
        let outline = vec![
            OutlineEntry {
                title: "No destination".to_string(),
                depth: 0,
                page: None,
                top: None,
                parent: None,
                has_children: false,
            },
            OutlineEntry {
                title: "Chapter 1".to_string(),
                depth: 0,
                page: Some(0),
                top: None,
                parent: None,
                has_children: false,
            },
            OutlineEntry {
                title: "1.1 Section".to_string(),
                depth: 1,
                page: Some(0),
                top: None,
                parent: Some(1),
                has_children: false,
            },
            OutlineEntry {
                title: "2.1 Newton's Laws".to_string(),
                depth: 1,
                page: Some(4),
                top: None,
                parent: Some(3),
                has_children: false,
            },
            OutlineEntry {
                title: "2.2 Friction".to_string(),
                depth: 1,
                page: Some(4),
                top: Some(0.3),
                parent: Some(3),
                has_children: false,
            },
        ];
        // Page top selects the first entry on the page, not a lower section.
        assert_eq!(active_entry(&outline, 1, 0.0), Some(2));
        assert_eq!(active_entry(&outline, 3, 0.0), Some(2));
        assert_eq!(active_entry(&outline, 5, 0.0), Some(3));
        // Scrolling past a lower destination on the same page activates it.
        assert_eq!(active_entry(&outline, 5, 0.35), Some(4));
        assert_eq!(active_entry(&outline, 9, 0.0), Some(4));
    }
}
