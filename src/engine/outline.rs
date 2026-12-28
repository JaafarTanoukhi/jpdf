//! PDF document outline (bookmarks / table of contents) extraction.
//!
//! The outline is a tree of items hanging off the catalog's `/Outlines` dict.
//! Each item has a title and an optional destination (a page plus an optional
//! view position), which is flattened here into pre-order entries so the UI
//! can draw and filter the tree without touching hayro.

use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::dict::Dict;
use hayro::hayro_syntax::object::{Array, Object, ObjectIdentifier};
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

struct OutlinePage {
    crop_bottom: f32,
    crop_height: f32,
    /// Intrinsic `/Rotate` pages use rotated user space, so destination
    /// coordinates are not converted to a normalized top position.
    unrotated: bool,
}

/// Read the document outline of `pdf`. Returns an empty list when the document
/// has no outline or the outline cannot be read.
pub fn parse_outline(pdf: &Pdf) -> Vec<OutlineEntry> {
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
    let mut page_ids = HashMap::new();
    let mut pages = Vec::new();
    for (index, page) in pdf.pages().iter().enumerate() {
        if let Some(id) = page.raw().obj_id() {
            page_ids.insert(id, index);
        }
        let crop = page.intersected_crop_box();
        pages.push(OutlinePage {
            crop_bottom: crop.y0 as f32,
            crop_height: crop.height() as f32,
            unrotated: matches!(page.rotation(), Rotation::None),
        });
    }
    let mut entries = Vec::new();
    let mut visited = HashSet::new();
    if let Some(id) = outlines.obj_id() {
        visited.insert(id);
    }
    let mut budget = MAX_OUTLINE_ENTRIES;
    collect_outline(
        &catalog,
        &first,
        0,
        None,
        &page_ids,
        &pages,
        &mut visited,
        &mut entries,
        &mut budget,
    );
    entries
}

#[allow(clippy::too_many_arguments)]
fn collect_outline<'a>(
    catalog: &Dict<'a>,
    item: &Dict<'a>,
    depth: usize,
    parent: Option<usize>,
    page_ids: &HashMap<ObjectIdentifier, usize>,
    pages: &[OutlinePage],
    visited: &mut HashSet<ObjectIdentifier>,
    entries: &mut Vec<OutlineEntry>,
    budget: &mut usize,
) {
    if depth > MAX_OUTLINE_DEPTH {
        return;
    }
    let mut current = Some(item.clone());
    let mut guard = 0usize;
    while let Some(entry) = current {
        if *budget == 0 || guard > MAX_OUTLINE_ENTRIES {
            break;
        }
        guard += 1;
        if let Some(id) = entry.obj_id()
            && !visited.insert(id)
        {
            break;
        }
        *budget -= 1;
        let index = entries.len();
        let title = entry
            .get::<Object>(b"Title")
            .and_then(|object| match object {
                Object::String(text) => Some(decode_pdf_string(text.as_bytes())),
                _ => None,
            })
            .map(|title| sanitize_outline_title(&title))
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "(untitled)".to_string());
        let dest = entry.get::<Object>(b"Dest").or_else(|| {
            entry
                .get::<Dict>(b"A")
                .and_then(|action| action.get::<Object>(b"D"))
        });
        let target = dest.and_then(|dest| resolve_dest(catalog, &dest, page_ids, pages, 0));
        entries.push(OutlineEntry {
            title,
            depth,
            page: target.map(|(page, _)| page),
            top: target.and_then(|(_, top)| top),
            parent,
            has_children: false,
        });
        if depth < MAX_OUTLINE_DEPTH
            && *budget > 0
            && let Some(child) = entry.get::<Dict>(b"First")
        {
            let before = entries.len();
            collect_outline(
                catalog,
                &child,
                depth + 1,
                Some(index),
                page_ids,
                pages,
                visited,
                entries,
                budget,
            );
            entries[index].has_children = entries.len() > before;
        }
        current = entry.get::<Dict>(b"Next");
    }
}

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

/// Collapse whitespace/newlines and strip control characters so outline titles
/// fit a single UI row; very long titles are truncated with an ellipsis.
fn sanitize_outline_title(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = 0usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch == '\u{200B}' || ch == '\u{FEFF}' {
            continue;
        }
        if chars >= MAX_TITLE_CHARS {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            chars += 1;
            pending_space = false;
        }
        if chars >= MAX_TITLE_CHARS {
            truncated = true;
            break;
        }
        out.push(ch);
        chars += 1;
    }
    if truncated {
        out.push('…');
    }
    out.trim_end().to_string()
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

fn resolve_named_dest<'a>(catalog: &Dict<'a>, name: &str) -> Option<Object<'a>> {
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
    None
}

fn resolve_dest<'a>(
    catalog: &Dict<'a>,
    dest: &Object<'a>,
    page_ids: &HashMap<ObjectIdentifier, usize>,
    pages: &[OutlinePage],
    depth: usize,
) -> Option<(usize, Option<f32>)> {
    if depth > 8 {
        return None;
    }
    match dest {
        Object::Array(array) => array_destination(array, page_ids, pages),
        Object::Dict(dict) => {
            let inner = dict
                .get::<Object>(b"D")
                .or_else(|| dict.get::<Object>(b"Dest"))?;
            resolve_dest(catalog, &inner, page_ids, pages, depth + 1)
        }
        Object::String(name) => {
            let resolved = resolve_named_dest(catalog, &decode_pdf_string(name.as_bytes()))?;
            resolve_dest(catalog, &resolved, page_ids, pages, depth + 1)
        }
        Object::Name(name) => {
            let resolved = resolve_named_dest(catalog, name.as_str())?;
            resolve_dest(catalog, &resolved, page_ids, pages, depth + 1)
        }
        _ => None,
    }
}

/// Resolve an explicit destination array (`[page /Style …]`) to its page index
/// and optional normalized top position on that page.
fn array_destination(
    array: &Array<'_>,
    page_ids: &HashMap<ObjectIdentifier, usize>,
    pages: &[OutlinePage],
) -> Option<(usize, Option<f32>)> {
    let first = array.raw_iter().next()?;
    let page_id: ObjectIdentifier = match first {
        hayro::hayro_syntax::object::MaybeRef::Ref(object_ref) => object_ref.into(),
        hayro::hayro_syntax::object::MaybeRef::NotRef(Object::Dict(dict)) => dict.obj_id()?,
        _ => return None,
    };
    let page_index = *page_ids.get(&page_id)?;
    let items: Vec<Object> = array.iter::<Object>().collect();
    let top = items
        .get(1)
        .and_then(|style| match style {
            Object::Name(name) => match name.as_str() {
                // [page /XYZ left top zoom]
                "XYZ" => items.get(3),
                // [page /FitH top] and [page /FitBH top]
                "FitH" | "FitBH" => items.get(2),
                // [page /FitR left bottom right top]
                "FitR" => items.get(5),
                _ => None,
            },
            _ => None,
        })
        .and_then(|value| match value {
            Object::Number(number) => Some(number.as_f32()),
            _ => None,
        });
    let top = top.and_then(|top| {
        let page = pages.get(page_index)?;
        if !page.unrotated || page.crop_height <= 0.0 || !top.is_finite() {
            return None;
        }
        let y = (1.0 - (top - page.crop_bottom) / page.crop_height).clamp(0.0, 1.0);
        (y > 0.005).then_some(y)
    });
    Some((page_index, top))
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
