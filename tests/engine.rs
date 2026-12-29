//! End-to-end checks of the engine: probe, background render manager and text
//! extraction, using a small handcrafted PDF (no external fixtures needed).

use jpdf::engine::{
    RenderKey, RenderManager, RenderResult, parse_outline_bytes, probe, probe_open, render_target,
};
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
    assert!(probe_open(&bytes).is_err());
}

#[test]
fn probe_open_defers_outline_entries_to_the_background_parser() {
    let bytes = Arc::new(build_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] >>".to_string(),
        "<< /Type /Outlines /First 5 0 R /Last 5 0 R >>".to_string(),
        "<< /Title (Chapter) /Parent 4 0 R /Dest [3 0 R /Fit] >>".to_string(),
    ]));
    let info = probe_open(&bytes).expect("open probe");
    assert!(info.has_outline);
    assert!(info.outline.is_empty(), "open path must not parse entries");
    let sync = probe(&bytes).expect("sync probe");
    assert!(sync.has_outline);
    assert_eq!(sync.outline.len(), 1);
    let outline = parse_outline_bytes(&bytes);
    assert_eq!(outline.len(), 1);
    assert_eq!(outline[0].title, "Chapter");
    assert_eq!(outline[0].page, Some(0));

    let plain = Arc::new(sample_pdf());
    let info = probe_open(&plain).expect("plain probe");
    assert!(!info.has_outline);
    assert!(info.outline.is_empty());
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
        assert!(
            rect.x0 >= -0.01 && rect.y0 >= -0.01 && rect.x1 <= 300.01 && rect.y1 <= 400.01,
            "{rect:?}"
        );
    }
    let first = (0..text.len())
        .find(|&index| text.glyph_text(index) == "H")
        .expect("H glyph");
    let last = text.glyphs.len() - 1;
    let selection = text.selection(first, last).expect("selection");
    assert!(
        selection.text.contains("Hello PDF"),
        "text: {:?}",
        selection.text
    );
    assert!(
        selection.rects.len() >= 2,
        "two text lines expected, got {:?}",
        selection.rects
    );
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
    assert!(engine.request_render_for(generation, key, scale, 0));
    // The same bitmap is never queued twice.
    assert!(!engine.request_render_for(generation, key, scale, 0));
    assert!(engine.request_text_for(generation, 0, 0));
    assert!(!engine.request_text_for(generation, 0, 0));

    let mut page: Option<Result<jpdf::engine::RenderedPage, String>> = None;
    let mut text = None;
    let deadline = Instant::now() + Duration::from_secs(20);
    while (page.is_none() || text.is_none()) && Instant::now() < deadline {
        for result in engine.drain() {
            match result {
                RenderResult::Page {
                    generation: g,
                    key: k,
                    result,
                } => {
                    assert_eq!(g, generation);
                    assert_eq!(k, key);
                    page = Some(result);
                }
                RenderResult::Text {
                    generation: g,
                    page: p,
                    result,
                } => {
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
    assert!(
        page.rgba.chunks_exact(4).all(|px| px[3] == 255),
        "opaque white background"
    );
    // Plenty of non-white pixels (text + blue rectangle).
    let non_white = page
        .rgba
        .chunks_exact(4)
        .filter(|px| px[0] < 240 || px[1] < 240 || px[2] < 240)
        .count();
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
    assert!(
        edge[2] > 150 && edge[0] < 120,
        "expected blue stroke pixel, got {edge:?}"
    );

    let text_page = text.expect("text result").expect("text ok");
    let joined = text_page.all_text();
    assert!(joined.contains("Hello PDF"), "joined: {joined:?}");
}

#[test]
fn render_completion_wakes_the_ui_thread() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let bytes = Arc::new(sample_pdf());
    let info = probe(&bytes).expect("probe");
    let woke = Arc::new(AtomicUsize::new(0));
    let counter = woke.clone();
    let mut engine = RenderManager::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    });
    let generation = engine.open_document(bytes);
    let (scale, px_w, px_h) = render_target(&info.pages[0], 1.0);
    let key = RenderKey {
        page: 0,
        px_w,
        px_h,
    };
    assert!(engine.request_render_for(generation, key, scale, 0));
    let deadline = Instant::now() + Duration::from_secs(20);
    while woke.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        woke.load(Ordering::Relaxed) > 0,
        "a finished render must request a repaint from the UI thread"
    );
    let results = engine.drain();
    assert!(results.iter().any(|result| matches!(
        result,
        RenderResult::Page { generation: g, key: k, result: Ok(_) } if *g == generation && *k == key
    )));
}

#[test]
fn closing_a_document_drops_old_results() {
    let bytes = Arc::new(sample_pdf());
    let info = probe(&bytes).expect("probe");
    let mut engine = RenderManager::new(|| {});
    let generation = engine.open_document(bytes.clone());
    assert_eq!(generation, 1);
    let (scale, px_w, px_h) = render_target(&info.pages[0], 1.0);
    let key = RenderKey {
        page: 0,
        px_w,
        px_h,
    };
    assert!(engine.request_render_for(generation, key, scale, 0));
    assert!(engine.request_text_for(generation, 0, 0));
    engine.close_generation(generation);
    assert!(!engine.is_generation_open(generation));
    assert!(!engine.request_render_for(generation, key, scale, 0));
    assert!(!engine.request_text_for(generation, 0, 0));
    // Results from the closed generation are never delivered.
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline {
        assert!(engine.drain().is_empty());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!engine.has_pending());
}

#[test]
fn multiple_documents_render_independently() {
    let bytes = Arc::new(sample_pdf());
    let info = probe(&bytes).expect("probe");
    let mut engine = RenderManager::new(|| {});
    let first = engine.open_document(bytes.clone());
    let second = engine.open_document(bytes);
    assert_eq!((first, second), (1, 2));
    assert!(engine.is_generation_open(first));
    assert!(engine.is_generation_open(second));

    let (scale, px_w, px_h) = render_target(&info.pages[0], 2.0);
    let key = RenderKey {
        page: 0,
        px_w,
        px_h,
    };
    // Pending dedupe is per document.
    assert!(engine.request_render_for(first, key, scale, 0));
    assert!(!engine.request_render_for(first, key, scale, 0));
    assert!(engine.request_render_for(second, key, scale, 0));
    assert!(!engine.request_render_for(second, key, scale, 0));
    assert!(engine.request_text_for(first, 0, 0));
    assert!(!engine.request_text_for(first, 0, 0));
    assert!(engine.request_text_for(second, 0, 0));
    assert!(!engine.request_text_for(second, 0, 0));

    let mut pages = 0;
    let mut texts = 0;
    let mut seen_first_page = false;
    let mut seen_second_page = false;
    let mut seen_first_text = false;
    let mut seen_second_text = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while (!seen_first_page || !seen_second_page || !seen_first_text || !seen_second_text)
        && Instant::now() < deadline
    {
        for result in engine.drain() {
            match result {
                RenderResult::Page {
                    generation,
                    key: k,
                    result,
                } => {
                    assert_eq!(k, key);
                    let page = result.expect("render ok");
                    assert_eq!((page.width, page.height), (px_w, px_h));
                    assert_eq!(page.rgba.len(), (page.width * page.height * 4) as usize);
                    match generation {
                        g if g == first => {
                            assert!(!seen_first_page, "duplicate first page");
                            seen_first_page = true;
                        }
                        g if g == second => {
                            assert!(!seen_second_page, "duplicate second page");
                            seen_second_page = true;
                        }
                        other => panic!("unexpected generation {other}"),
                    }
                    pages += 1;
                }
                RenderResult::Text {
                    generation,
                    page,
                    result,
                } => {
                    assert_eq!(page, 0);
                    let text_page = result.expect("text ok");
                    assert!(text_page.all_text().contains("Hello PDF"));
                    match generation {
                        g if g == first => {
                            assert!(!seen_first_text, "duplicate first text");
                            seen_first_text = true;
                        }
                        g if g == second => {
                            assert!(!seen_second_text, "duplicate second text");
                            seen_second_text = true;
                        }
                        other => panic!("unexpected generation {other}"),
                    }
                    texts += 1;
                }
            }
        }
        if !(seen_first_page && seen_second_page && seen_first_text && seen_second_text) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(
        seen_first_page && seen_second_page,
        "page results: first={seen_first_page}, second={seen_second_page}"
    );
    assert!(
        seen_first_text && seen_second_text,
        "text results: first={seen_first_text}, second={seen_second_text}"
    );
    assert_eq!((pages, texts), (2, 2));
    assert!(!engine.has_pending());

    // Closing one document leaves the other open and working.
    let (scale, px_w, px_h) = render_target(&info.pages[0], 1.0);
    let key = RenderKey {
        page: 0,
        px_w,
        px_h,
    };
    assert!(engine.request_render_for(first, key, scale, -100));
    assert!(engine.request_text_for(first, 0, -100));
    assert!(engine.request_render_for(second, key, scale, 0));
    assert!(engine.request_text_for(second, 0, 0));
    engine.close_generation(first);
    assert!(!engine.is_generation_open(first));
    assert!(engine.is_generation_open(second));
    assert!(!engine.request_render_for(first, key, scale, 0));
    assert!(!engine.request_text_for(first, 0, 0));
    assert!(engine.has_pending());

    let mut got_page = false;
    let mut got_text = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while (!got_page || !got_text) && Instant::now() < deadline {
        for result in engine.drain() {
            match result {
                RenderResult::Page {
                    generation,
                    key: k,
                    result,
                } => {
                    assert_eq!(generation, second, "results from closed generation leaked");
                    assert_eq!(k, key);
                    result.expect("second render ok");
                    got_page = true;
                }
                RenderResult::Text {
                    generation,
                    page,
                    result,
                } => {
                    assert_eq!(generation, second, "results from closed generation leaked");
                    assert_eq!(page, 0);
                    assert!(
                        result
                            .expect("second text ok")
                            .all_text()
                            .contains("Hello PDF")
                    );
                    got_text = true;
                }
            }
        }
        if !got_page || !got_text {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(
        got_page && got_text,
        "second document should still render after closing the first"
    );
    assert!(
        !engine.has_pending(),
        "closed generation's pending work should be cleared"
    );
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        engine.drain().is_empty(),
        "no late results from the closed generation"
    );

    engine.close_generation(second);
    assert!(!engine.is_generation_open(second));
    assert!(!engine.request_render_for(second, key, scale, 0));
    assert!(!engine.has_pending());
}
