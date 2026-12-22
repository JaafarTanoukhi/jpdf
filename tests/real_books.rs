//! Performance regression checks on the real university books (Analysis and
//! Mechanics) that live in the `Rawan Quizzes` folder in the workspace root.
//!
//! The checks are skipped (and pass) when the books are not present, so the
//! suite still runs on machines without them. Run with `--nocapture` to see the
//! measured numbers:
//!
//! ```text
//! cargo test --test real_books -- --nocapture
//! ```

use hayro::hayro_interpret::{InterpreterSettings, hayro_syntax::Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use jpdf::engine::{probe, render_target};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// Perf tests in this binary take turns so they don't steal CPU from each other.
static PERF_LOCK: Mutex<()> = Mutex::new(());

fn perf_guard() -> MutexGuard<'static, ()> {
    PERF_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// Budgets (milliseconds). Measured baseline at 900 px width on one worker:
// Analysis ~9 ms/page, Mechanics ~7.6 ms/page; budgets leave ~3-4x headroom.
const ANALYSIS_AVG_BUDGET_MS: f64 = 35.0;
const ANALYSIS_MEDIAN_BUDGET_MS: f64 = 40.0;
const MECHANICS_AVG_BUDGET_MS: f64 = 30.0;
const MECHANICS_MEDIAN_BUDGET_MS: f64 = 32.0;
const MECHANICS_TEXT_TOTAL_BUDGET_MS: f64 = 80.0;

fn book_path(relative: &str) -> Option<PathBuf> {
    let relative = Path::new("Rawan Quizzes/Schools/Concour/Semester 1/courses").join(relative);
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .map(|dir| dir.join(&relative))
        .find(|path| path.is_file())
}

/// Render `pages` consecutive pages starting at `first_page` (1-based) at
/// `width_px` with a single RenderCache. Returns (avg, median, max, probe_ms).
fn bench_book_pages(
    relative: &str,
    first_page: usize,
    pages: usize,
    width_px: f32,
) -> Option<(f64, f64, f64, f64)> {
    let path = book_path(relative)?;
    let bytes = Arc::new(std::fs::read(&path).expect("read book"));
    let started = Instant::now();
    let info = probe(&bytes).expect("probe book");
    let probe_ms = started.elapsed().as_secs_f64() * 1000.0;
    let pdf = Pdf::new(bytes).expect("open book");
    let cache = RenderCache::new();
    let interpreter = InterpreterSettings::default();
    let render_settings = RenderSettings::default();

    let mut times = Vec::new();
    for offset in 0..pages {
        let index = first_page.saturating_sub(1) + offset;
        if index >= info.page_count() {
            break;
        }
        let page_info = info.pages[index];
        let (scale, _, _) = render_target(&page_info, width_px / page_info.width);
        let page = pdf.pages().get(index).expect("page");
        let started = Instant::now();
        let pixmap = render(
            page,
            &cache,
            &interpreter,
            &render_settings,
            &PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            },
        );
        times.push(started.elapsed().as_secs_f64() * 1000.0);
        // Guard against "fast because blank" regressions.
        let ink = pixmap
            .data_as_u8_slice()
            .chunks_exact(4)
            .filter(|px| px[0] < 235 || px[1] < 235 || px[2] < 235)
            .count();
        assert!(
            ink > 500,
            "{relative}: page {} rendered (almost) blank ({ink} ink pixels)",
            index + 1
        );
    }
    assert!(!times.is_empty(), "{relative}: no pages rendered");
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg = times.iter().sum::<f64>() / times.len() as f64;
    let median = times[times.len() / 2];
    let max = *times.last().unwrap();
    Some((avg, median, max, probe_ms))
}

#[test]
fn analysis_book_math_pages_stay_fast() {
    let _guard = perf_guard();
    let Some((avg, median, max, probe_ms)) =
        bench_book_pages("Analysis/Analysis Book.pdf", 4, 10, 900.0)
    else {
        eprintln!(
            "[perf] Analysis Book not found next to the repository — skipping real-book check"
        );
        return;
    };
    println!(
        "[perf] Analysis Book (math notation, 900 px, single worker): probe {probe_ms:.1} ms | avg {avg:.1} ms/page, median {median:.1} ms, max {max:.1} ms"
    );
    assert!(
        avg <= ANALYSIS_AVG_BUDGET_MS,
        "Analysis Book average page render {avg:.1} ms exceeds budget {ANALYSIS_AVG_BUDGET_MS} ms — renderer regression?"
    );
    assert!(
        median <= ANALYSIS_MEDIAN_BUDGET_MS,
        "Analysis Book median page render {median:.1} ms exceeds budget {ANALYSIS_MEDIAN_BUDGET_MS} ms — renderer regression?"
    );
}

#[test]
fn mechanics_book_figure_pages_stay_fast() {
    let _guard = perf_guard();
    let Some((avg, median, max, probe_ms)) =
        bench_book_pages("Mechanics/Mechanics Book.pdf", 4, 10, 900.0)
    else {
        eprintln!(
            "[perf] Mechanics Book not found next to the repository — skipping real-book check"
        );
        return;
    };
    println!(
        "[perf] Mechanics Book (physics figures, 900 px, single worker): probe {probe_ms:.1} ms | avg {avg:.1} ms/page, median {median:.1} ms, max {max:.1} ms"
    );
    assert!(
        avg <= MECHANICS_AVG_BUDGET_MS,
        "Mechanics Book average page render {avg:.1} ms exceeds budget {MECHANICS_AVG_BUDGET_MS} ms — renderer regression?"
    );
    assert!(
        median <= MECHANICS_MEDIAN_BUDGET_MS,
        "Mechanics Book median page render {median:.1} ms exceeds budget {MECHANICS_MEDIAN_BUDGET_MS} ms — renderer regression?"
    );
}

#[test]
fn mechanics_book_text_extraction_stays_fast() {
    let _guard = perf_guard();
    let Some(path) = book_path("Mechanics/Mechanics Book.pdf") else {
        eprintln!(
            "[perf] Mechanics Book not found next to the repository — skipping real-book check"
        );
        return;
    };
    let bytes = Arc::new(std::fs::read(&path).expect("read book"));
    let pdf = Pdf::new(bytes).expect("open book");
    let started = Instant::now();
    let mut glyphs = 0usize;
    for page_index in 3..7 {
        let text = jpdf::engine::text::extract_text(&pdf, page_index).expect("text layer");
        glyphs += text.glyphs.len();
    }
    let total_ms = started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[perf] Mechanics Book text extraction: {glyphs} glyphs over 4 pages in {total_ms:.1} ms"
    );
    assert!(
        glyphs >= 5000,
        "Mechanics Book text extraction returned only {glyphs} glyphs — extraction regression?"
    );
    assert!(
        total_ms <= MECHANICS_TEXT_TOTAL_BUDGET_MS,
        "Mechanics Book text extraction took {total_ms:.1} ms (budget {MECHANICS_TEXT_TOTAL_BUDGET_MS} ms)"
    );
}
