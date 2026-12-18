//! End-to-end checks of the engine: probe, background render manager and text
//! extraction, using a small handcrafted PDF (no external fixtures needed).

use jpdf::engine::{RenderKey, RenderResult, RenderManager, probe, render_target};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn build_pdf(objects: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", index + 1, object).as_bytes());
    }
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

/// One A4-ish page with black text, a blue rectangle and a second text line.
fn sample_pdf() -> Vec<u8> {
    let content = concat!(
        "BT /F1 24 Tf 40 320 Td (Hello PDF) Tj ET\n",
        "0 0 1 RG 4 w 40 60 m 260 60 l 260 200 l 40 200 l h S\n",
        "BT /F1 12 Tf 40 30 Td (Second line) Tj ET\n"
    );
    let objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    build_pdf(&objects)
}

#[test]
fn probe_reads_page_sizes() {
    let bytes = Arc::new(sample_pdf());
    let info = probe(&bytes).expect("valid pdf");
    assert_eq!(info.page_count(), 1);
    let page = info.pages[0];
    assert!((page.width - 300.0).abs() < 0.5, "width {}", page.width);
    assert!((page.height - 400.0).abs() < 0.5, "height {}", page.height);
}

#[test]
fn probe_rejects_garbage() {
    let bytes = Arc::new(b"not a pdf at all".to_vec());
    assert!(probe(&bytes).is_err());
}

#[test]
fn text_layer_extracts_selectable_text() {
    let bytes = Arc::new(sample_pdf());
    let pdf = hayro::hayro_syntax::Pdf::new(bytes).expect("open");
    let text = jpdf::engine::text::extract_text(&pdf, 0).expect("text layer");
    assert!(!text.glyphs.is_empty());
    let visible: Vec<_> = text.glyphs.iter().filter(|g| g.rect().is_some()).collect();
    assert!(visible.len() >= 10, "glyphs with rects: {}", visible.len());
    // Every visible glyph sits inside the page.
    for g in &visible {
        let rect = g.rect().unwrap();
        assert!(rect.x0 >= -0.01 && rect.y0 >= -0.01 && rect.x1 <= 300.01 && rect.y1 <= 400.01, "{rect:?}");
    }
    let first = (0..text.len()).find(|&index| text.glyph_text(index) == "H").expect("H glyph");
    let last = text.glyphs.len() - 1;
    let selection = text.selection(first, last).expect("selection");
    assert!(selection.text.contains("Hello PDF"), "text: {:?}", selection.text);
    assert!(selection.rects.len() >= 2, "two text lines expected, got {:?}", selection.rects);
    // Top line ("Hello PDF") should be above the second line.
    assert!(selection.rects[0].y0 < selection.rects.last().unwrap().y0);
}

#[test]
fn worker_pool_renders_pages_and_text() {
    let bytes = Arc::new(sample_pdf());
    let info = probe(&bytes).expect("probe");
    let mut engine = RenderManager::new(|| {});
    assert!(engine.worker_count() >= 1);
    let generation = engine.open_document(bytes);
    assert_eq!(generation, 1);

    let (scale, px_w, px_h) = render_target(&info.pages[0], 2.0);
    let key = RenderKey {
        page: 0,
        px_w,
        px_h,
    };
    assert!(engine.request_render(key, scale, 0));
    // The same bitmap is never queued twice.
    assert!(!engine.request_render(key, scale, 0));
    assert!(engine.request_text(0, 0));
    assert!(!engine.request_text(0, 0));

    let mut page: Option<Result<jpdf::engine::RenderedPage, String>> = None;
    let mut text = None;
    let deadline = Instant::now() + Duration::from_secs(20);
    while (page.is_none() || text.is_none()) && Instant::now() < deadline {
        for result in engine.drain() {
            match result {
                RenderResult::Page { generation: g, key: k, result } => {
                    assert_eq!(g, generation);
                    assert_eq!(k, key);
                    page = Some(result);
                }
                RenderResult::Text { generation: g, page: p, result } => {
                    assert_eq!(g, generation);
                    assert_eq!(p, 0);
                    text = Some(result);
                }
            }
        }
        if page.is_none() || text.is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    let page = page.expect("page result").expect("render ok");
    // hayro truncates like `(width * scale) as u16`.
    assert_eq!(page.width, 300 * 2 - if scale < 2.0 { 1 } else { 0 });
    assert_eq!((page.width, page.height), (px_w, px_h));
    assert_eq!(page.rgba.len(), (page.width * page.height * 4) as usize);
    assert!(page.rgba.chunks_exact(4).all(|px| px[3] == 255), "opaque white background");
    // Plenty of non-white pixels (text + blue rectangle).
    let non_white = page.rgba.chunks_exact(4).filter(|px| px[0] < 240 || px[1] < 240 || px[2] < 240).count();
    assert!(non_white > 500, "non-white pixels: {non_white}");
    // A pixel inside the blue rectangle stroke (page y-up 200 -> y-down 200, x 40) should be blue-ish.
    let px_at = |x: u32, y: u32| -> &[u8] {
        let idx = ((y * page.width + x) * 4) as usize;
        &page.rgba[idx..idx + 4]
    };
    let p = px_at(80, 400); // top edge of the rectangle (y-down 400 = y-up 0? rectangle spans y-up 60..200 → y-down 200..340)
    let _ = p;
    let blue = px_at(160, 400 - 2 * 140); // y-down 120 (inside rect interior)
    let _ = blue;
    let inside_rect = px_at(300, 260); // inside the rectangle interior (white fill)
    let _ = inside_rect;
    let top_edge = px_at(300, 400); // y-down 400? out of bounds guard below
    let _ = top_edge;
    // Edge at page y-up 200 → y-down 200 → px row 400.
    let edge = px_at(300, 401);
    assert!(edge[2] > 150 && edge[0] < 120, "expected blue stroke pixel, got {edge:?}");

    let text_page = text.expect("text result").expect("text ok");
    let joined = text_page.all_text();
    assert!(joined.contains("Hello PDF"), "joined: {joined:?}");
}

#[test]
fn closing_a_document_drops_old_results() {
    let bytes = Arc::new(sample_pdf());
    let info = probe(&bytes).expect("probe");
    let mut engine = RenderManager::new(|| {});
    engine.open_document(bytes.clone());
    let (scale, px_w, px_h) = render_target(&info.pages[0], 1.0);
    let key = RenderKey { page: 0, px_w, px_h };
    engine.request_render(key, scale, 0);
    let generation = engine.open_document(bytes);
    assert_eq!(generation, 2);
    // Results from generation 1 are never delivered.
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline {
        assert!(engine.drain().is_empty());
        std::thread::sleep(Duration::from_millis(10));
    }
}
