//! Performance regression tests.
//!
//! These tests run under a plain `cargo test` (the `test` profile is compiled
//! with `opt-level = 3`, see `Cargo.toml`). They build synthetic PDF fixtures
//! that mimic the demanding kinds of pages jpdf is made for — dense text,
//! math/graph-heavy vector pages and photo/figure pages — and assert that the
//! engine stays within time budgets calibrated against the current
//! implementation.
//!
//! The budgets are deliberately generous (roughly 3x the measured times on a
//! development laptop) so they don't flake on slower machines, while still
//! catching real regressions such as a 2x slowdown, a broken worker pool, lost
//! caching or accidental O(n^2) work. Run with `--nocapture` to see the actual
//! numbers:
//!
//! ```text
//! cargo test --test performance -- --nocapture
//! ```
//!
//! Real university books (Analysis, Mechanics) are exercised in
//! `tests/real_books.rs` when those files are present next to this repository.

use hayro::hayro_interpret::{InterpreterSettings, hayro_syntax::Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use jpdf::engine::{RenderKey, RenderManager, RenderResult, probe, render_target};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Budgets (milliseconds unless noted). Calibrated at ~3x the measured times.
// ---------------------------------------------------------------------------

/// Dense text page (two columns, ~6,000 glyphs, 900 px wide): median render time.
const TEXT_PAGE_MEDIAN_MS: f64 = 22.0;
/// Dense text page: first render after opening the document (cold caches).
const TEXT_PAGE_COLD_MS: f64 = 35.0;
/// Math/graph-heavy vector page (~1,200 painted paths, 900 px wide): median.
const VECTOR_PAGE_MEDIAN_MS: f64 = 55.0;
/// Math/graph-heavy vector page: first (cold) render.
const VECTOR_PAGE_COLD_MS: f64 = 70.0;
/// Photo/figure page (image XObject + charts, 900 px wide): median.
const FIGURE_PAGE_MEDIAN_MS: f64 = 32.0;
/// Photo/figure page: first (cold) render.
const FIGURE_PAGE_COLD_MS: f64 = 50.0;
/// Wall time for the worker pool to render 12 mixed pages at 900 px wide.
const POOL_12_PAGES_WALL_MS: f64 = 150.0;
/// Text extraction of a dense text page (fresh caches, like a worker does).
const TEXT_EXTRACT_MEDIAN_MS: f64 = 25.0;
/// Probing a 5000-entry direct-destination outline (open-time outline parse).
/// Measured ~104 ms (hayro parses each entry dict); ~3x headroom.
const OUTLINE_5000_MEDIAN_MS: f64 = 320.0;
/// Probing a 5000-entry outline whose destinations all come from one name tree.
/// Measured ~29 ms; ~4x headroom (the old per-entry linear name-tree scan took
/// seconds at this size).
const NAMED_OUTLINE_5000_MEDIAN_MS: f64 = 120.0;
/// Required speedup of the worker pool over sequential rendering on the same
/// machine (only checked when at least 2 workers are available).
const POOL_MIN_SPEEDUP: f64 = 1.3;

// ---------------------------------------------------------------------------
// Timing helpers
// ---------------------------------------------------------------------------

/// Perf tests in this binary take turns so they don't steal CPU from each other.
static PERF_LOCK: Mutex<()> = Mutex::new(());

fn perf_guard() -> MutexGuard<'static, ()> {
    PERF_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

fn format_ms(values: &[f64]) -> String {
    values
        .iter()
        .map(|v| format!("{v:.1}"))
        .collect::<Vec<_>>()
        .join(", ")
}

// ---------------------------------------------------------------------------
// Synthetic PDF fixtures
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum Kind {
    /// Two-column dense text, ~6,000 glyphs, mixed fonts.
    Text,
    /// Math/graph-like page: hundreds of strokes, blobs, circles, clips, alpha.
    Vector,
    /// Figure page: raw RGB image XObject drawn twice (once with alpha blend)
    /// plus grid lines and labels.
    Figure,
}

/// Deterministic pseudo-random numbers (no external crates needed).
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(0x2545_F491_4F6C_DD1D))
    }

    fn next(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % bound.max(1)
    }

    fn unit(&mut self) -> f32 {
        self.next(10_000) as f32 / 10_000.0
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }
}

fn build_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn stream_object(extra_dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< /Length {} {extra_dict}>>\nstream\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream");
    out
}

/// Raw 640x480 RGB test image (a smooth gradient with a checker pattern).
fn image_object() -> Vec<u8> {
    let (w, h) = (640usize, 480usize);
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let r = ((x * 255) / (w - 1)) as u8;
            let g = ((y * 255) / (h - 1)) as u8;
            let b = (((x / 20 + y / 20) % 2) * 170 + 40) as u8;
            data.extend_from_slice(&[r, g, b]);
        }
    }
    stream_object(
        &format!(
            "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 "
        ),
        &data,
    )
}

fn text_page_content(seed: u64) -> String {
    const WORDS: &[&str] = &[
        "energy",
        "system",
        "particle",
        "motion",
        "field",
        "vector",
        "matrix",
        "integral",
        "function",
        "limit",
        "series",
        "proof",
        "theorem",
        "space",
        "curve",
        "surface",
        "graph",
        "value",
        "constant",
        "measure",
        "average",
        "velocity",
        "force",
        "mass",
        "point",
        "radius",
        "angle",
        "axis",
        "cell",
        "tissue",
        "organ",
        "membrane",
        "protein",
        "reaction",
        "solution",
        "element",
        "bond",
        "charge",
        "current",
        "potential",
        "wave",
        "signal",
        "model",
    ];
    let mut rng = Rng::new(seed);
    let mut content = String::with_capacity(16 * 1024);
    for column in 0..2 {
        let x = if column == 0 { 42.0 } else { 322.0 };
        for line in 0..58 {
            let heading = line % 15 == 0;
            let (font, size, limit) = if heading {
                ("F2", 10.5, 38)
            } else if line % 4 == 0 {
                ("F3", 9.0, 58)
            } else {
                ("F1", 9.0, 60)
            };
            let mut text = String::with_capacity(limit);
            while text.len() + 12 < limit {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(WORDS[rng.next(WORDS.len() as u64) as usize]);
            }
            let y = 756 - line * 12;
            writeln!(
                content,
                "BT /{font} {size} Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET"
            )
            .unwrap();
        }
    }
    content
}

fn circle_path(out: &mut String, cx: f32, cy: f32, r: f32) {
    let k = 0.552_284_8 * r;
    write!(out, "{:.2} {:.2} m ", cx + r, cy).unwrap();
    write!(
        out,
        "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c ",
        cx + r,
        cy + k,
        cx + k,
        cy + r,
        cx,
        cy + r
    )
    .unwrap();
    write!(
        out,
        "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c ",
        cx - k,
        cy + r,
        cx - r,
        cy + k,
        cx - r,
        cy
    )
    .unwrap();
    write!(
        out,
        "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c ",
        cx - r,
        cy - k,
        cx - k,
        cy - r,
        cx,
        cy - r
    )
    .unwrap();
    write!(
        out,
        "{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c ",
        cx + k,
        cy - r,
        cx + r,
        cy - k,
        cx + r,
        cy
    )
    .unwrap();
}

/// Math / graph-like page: lots of stroked cubic curves, filled blobs, circles,
/// translucent shapes and clipped groups — the kind of content in notation-heavy
/// math books and physics diagrams.
fn vector_page_content(seed: u64) -> String {
    let mut rng = Rng::new(seed ^ 0xABCD);
    let mut content = String::with_capacity(128 * 1024);

    // Faint graph-paper grid.
    for i in 0..=26 {
        let x = 34.0 + i as f32 * 21.0;
        writeln!(
            content,
            "0.86 0.88 0.92 RG 0.4 w {x:.1} 40 m {x:.1} 752 l S"
        )
        .unwrap();
    }
    for i in 0..=32 {
        let y = 40.0 + i as f32 * 22.0;
        writeln!(
            content,
            "0.86 0.88 0.92 RG 0.4 w 34 {y:.1} m 580 {y:.1} l S"
        )
        .unwrap();
    }

    // Stroked multi-segment curves.
    for _ in 0..420 {
        let (r, g, b) = (
            rng.range(0.05, 0.75),
            rng.range(0.05, 0.75),
            rng.range(0.05, 0.75),
        );
        let width = rng.range(0.5, 1.8);
        let mut x = rng.range(40.0, 520.0);
        let mut y = rng.range(60.0, 720.0);
        write!(
            content,
            "q {r:.3} {g:.3} {b:.3} RG {width:.2} w {x:.1} {y:.1} m "
        )
        .unwrap();
        for _ in 0..3 {
            let x1 = (x + rng.range(-20.0, 45.0)).clamp(36.0, 576.0);
            let y1 = (y + rng.range(-45.0, 45.0)).clamp(44.0, 748.0);
            let x2 = (x1 + rng.range(-20.0, 45.0)).clamp(36.0, 576.0);
            let y2 = (y1 + rng.range(-45.0, 45.0)).clamp(44.0, 748.0);
            x = (x2 + rng.range(5.0, 35.0)).clamp(36.0, 576.0);
            y = (y2 + rng.range(-45.0, 45.0)).clamp(44.0, 748.0);
            write!(content, "{x1:.1} {y1:.1} {x2:.1} {y2:.1} {x:.1} {y:.1} c ").unwrap();
        }
        content.push_str("S Q\n");
    }

    // Filled glyph-like blobs.
    for _ in 0..380 {
        let (r, g, b) = (
            rng.range(0.05, 0.9),
            rng.range(0.05, 0.9),
            rng.range(0.05, 0.9),
        );
        let x = rng.range(44.0, 560.0);
        let y = rng.range(60.0, 730.0);
        write!(content, "q {r:.3} {g:.3} {b:.3} rg {x:.1} {y:.1} m ").unwrap();
        for _ in 0..3 {
            let x1 = x + rng.range(-16.0, 16.0);
            let y1 = y + rng.range(-16.0, 16.0);
            let x2 = x + rng.range(-18.0, 18.0);
            let y2 = y + rng.range(-18.0, 18.0);
            let x3 = x + rng.range(-22.0, 22.0);
            let y3 = y + rng.range(-22.0, 22.0);
            write!(
                content,
                "{x1:.1} {y1:.1} {x2:.1} {y2:.1} {x3:.1} {y3:.1} c "
            )
            .unwrap();
        }
        content.push_str("h f Q\n");
    }

    // Circles, half of them translucent (ExtGState /GS1: ca 0.55, Multiply).
    for index in 0..160 {
        let cx = rng.range(70.0, 540.0);
        let cy = rng.range(90.0, 700.0);
        let radius = rng.range(5.0, 30.0);
        let (r, g, b) = (
            rng.range(0.1, 0.95),
            rng.range(0.1, 0.95),
            rng.range(0.1, 0.95),
        );
        if index % 2 == 0 {
            write!(content, "q /GS1 gs {r:.3} {g:.3} {b:.3} rg ").unwrap();
        } else {
            write!(content, "q {r:.3} {g:.3} {b:.3} RG 1.2 w ").unwrap();
        }
        circle_path(&mut content, cx, cy, radius);
        content.push_str(if index % 2 == 0 { "h f Q\n" } else { "S Q\n" });
    }

    // Clipped groups of small strokes.
    for _ in 0..26 {
        let x = rng.range(40.0, 480.0);
        let y = rng.range(60.0, 640.0);
        let w = rng.range(50.0, 110.0);
        let h = rng.range(50.0, 110.0);
        write!(content, "q {x:.1} {y:.1} {w:.1} {h:.1} re W n ").unwrap();
        for _ in 0..8 {
            let x1 = rng.range(x, x + w);
            let y1 = rng.range(y, y + h);
            let x2 = rng.range(x, x + w);
            let y2 = rng.range(y, y + h);
            let (r, g, b) = (
                rng.range(0.1, 0.85),
                rng.range(0.1, 0.85),
                rng.range(0.1, 0.85),
            );
            write!(
                content,
                "{r:.3} {g:.3} {b:.3} RG 1 w {x1:.1} {y1:.1} m {x2:.1} {y2:.1} l S "
            )
            .unwrap();
        }
        content.push_str("Q\n");
    }

    // Small labels.
    for index in 0..24 {
        let x = 46.0 + (index % 6) as f32 * 88.0;
        let y = 66.0 + (index / 6) as f32 * 226.0;
        writeln!(
            content,
            "1 0 0 1 {x:.1} {y:.1} Tm BT /F1 7 Tf (x{index} = 12.5) Tj ET"
        )
        .unwrap();
    }
    content
}

/// Figure page: an image XObject drawn twice (once translucent + multiplied),
/// chart grid, plotted lines and labels.
fn figure_page_content(seed: u64) -> String {
    let mut rng = Rng::new(seed ^ 0x5151);
    let mut content = String::with_capacity(8 * 1024);
    content.push_str("0.965 0.97 0.98 rg 0 0 612 792 re f\n");
    content.push_str("q 520 0 0 390 46 330 cm /Im1 Do Q\n");
    content.push_str("q /GS1 gs 0.8 0.25 -0.25 0.8 96 70 cm 380 0 0 270 0 0 cm /Im1 Do Q\n");
    for i in 0..=24 {
        let x = 46.0 + i as f32 * 21.66;
        writeln!(
            content,
            "0.76 0.79 0.84 RG 0.5 w {x:.1} 330 m {x:.1} 720 l S"
        )
        .unwrap();
    }
    for i in 0..=17 {
        let y = 330.0 + i as f32 * 22.94;
        writeln!(
            content,
            "0.76 0.79 0.84 RG 0.5 w 46 {y:.1} m 566 {y:.1} l S"
        )
        .unwrap();
    }
    for i in 0..12 {
        let x = 46.0 + i as f32 * 47.0;
        writeln!(
            content,
            "BT /F1 8 Tf 1 0 0 1 {x:.1} 314 Tm ({}) Tj ET",
            i * 5
        )
        .unwrap();
    }
    for _ in 0..26 {
        let (r, g, b) = (
            rng.range(0.1, 0.8),
            rng.range(0.1, 0.8),
            rng.range(0.1, 0.8),
        );
        let mut x = rng.range(60.0, 520.0);
        let mut y = rng.range(345.0, 700.0);
        write!(
            content,
            "q {r:.3} {g:.3} {b:.3} RG {:.2} w {x:.1} {y:.1} m ",
            rng.range(1.0, 2.4)
        )
        .unwrap();
        for _ in 0..5 {
            x = (x + rng.range(6.0, 30.0)).clamp(50.0, 560.0);
            y = (y + rng.range(-40.0, 40.0)).clamp(335.0, 715.0);
            write!(content, "{x:.1} {y:.1} l ").unwrap();
        }
        content.push_str("S Q\n");
    }
    content
}

/// Build a PDF with one page per entry of `pages` (shared fonts, image and
/// graphics state; each page gets its own content stream varied by page index).
fn build_document(pages: &[Kind]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(), // 1
        Vec::new(),                                    // 2 (Pages, filled in below)
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(), // 3 F1
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_vec(), // 4 F2
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>".to_vec(), // 5 F3
        image_object(),                                // 6 Im1
        b"<< /Type /ExtGState /ca 0.55 /CA 0.55 /BM /Multiply >>".to_vec(), // 7 GS1
    ];

    let mut kids = Vec::with_capacity(pages.len());
    for (index, kind) in pages.iter().enumerate() {
        let content = match kind {
            Kind::Text => text_page_content(index as u64 + 1),
            Kind::Vector => vector_page_content(index as u64 + 1),
            Kind::Figure => figure_page_content(index as u64 + 1),
        };
        let content_id = objects.len() + 1;
        objects.push(stream_object("", content.as_bytes()));
        let page_id = objects.len() + 1;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 3 0 R /F2 4 0 R /F3 5 0 R >> /XObject << /Im1 6 0 R >> /ExtGState << /GS1 7 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .into_bytes(),
        );
        kids.push(format!("{page_id} 0 R"));
    }
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 612 792] >>",
        kids.join(" "),
        pages.len()
    )
    .into_bytes();
    build_pdf(&objects)
}

// ---------------------------------------------------------------------------
// Rendering budgets
// ---------------------------------------------------------------------------

struct RenderMeasurement {
    cold_ms: f64,
    times: Vec<f64>,
    width: u32,
    height: u32,
    non_white: usize,
    total_pixels: usize,
    probe_ms: f64,
}

fn measure_page(kind: Kind, width_px: f32, samples: usize) -> RenderMeasurement {
    let bytes = Arc::new(build_document(&[kind]));
    let started = Instant::now();
    let info = probe(&bytes).expect("probe generated pdf");
    let probe_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(info.page_count(), 1);

    let pdf = Pdf::new(bytes).expect("open generated pdf");
    let cache = RenderCache::new();
    let interpreter = InterpreterSettings::default();
    let render_settings = RenderSettings::default();
    let page = pdf.pages().first().expect("page 0");
    let page_info = info.pages[0];
    let (scale, want_w, want_h) = render_target(&page_info, width_px / page_info.width);
    assert!(
        (880..=900).contains(&want_w),
        "unexpected render width {want_w}"
    );

    // Cold render: the first page of a document, with empty caches.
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
    let cold_ms = started.elapsed().as_secs_f64() * 1000.0;
    let (w, h) = (pixmap.width() as u32, pixmap.height() as u32);
    assert_eq!(
        (w, h),
        (want_w, want_h),
        "rendered size differs from requested"
    );
    let pixels = pixmap.data_as_u8_slice();
    let non_white = pixels
        .chunks_exact(4)
        .filter(|px| px[0] < 240 || px[1] < 240 || px[2] < 240)
        .count();
    let total_pixels = (w as usize) * (h as usize);

    // Warm renders: steady-state page turns with hayro's per-worker caches.
    let mut times = Vec::with_capacity(samples);
    let mut checksum = 0usize;
    for _ in 0..samples {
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
        checksum ^= pixmap
            .data_as_u8_slice()
            .iter()
            .map(|&b| b as usize)
            .sum::<usize>();
    }
    std::hint::black_box(checksum);

    RenderMeasurement {
        cold_ms,
        times,
        width: w,
        height: h,
        non_white,
        total_pixels,
        probe_ms,
    }
}

fn assert_page_budget(
    name: &str,
    kind: Kind,
    median_budget_ms: f64,
    cold_budget_ms: f64,
    min_ink_fraction: f64,
) {
    let measurement = measure_page(kind, 900.0, 7);
    let med = median(&measurement.times);
    let avg = measurement.times.iter().sum::<f64>() / measurement.times.len() as f64;
    let max = measurement.times.iter().cloned().fold(0.0, f64::max);
    let ink = measurement.non_white as f64 / measurement.total_pixels as f64;
    println!(
        "[perf] {name}: {}x{} px | probe {:.1} ms | cold {:.1} ms | warm avg {:.1} ms, median {:.1} ms, max {:.1} ms | ink {:.1}% | samples [{}]",
        measurement.width,
        measurement.height,
        measurement.probe_ms,
        measurement.cold_ms,
        avg,
        med,
        max,
        100.0 * ink,
        format_ms(&measurement.times)
    );
    assert!(
        ink >= min_ink_fraction && ink < 0.98,
        "{name}: fixture should render real content, ink fraction {ink:.3}"
    );
    assert!(
        measurement.cold_ms <= cold_budget_ms,
        "{name}: cold render took {:.1} ms (budget {cold_budget_ms} ms)",
        measurement.cold_ms
    );
    assert!(
        med <= median_budget_ms,
        "{name}: median render took {med:.1} ms (budget {median_budget_ms} ms) — renderer regression?"
    );
    assert!(
        max <= median_budget_ms * 2.5,
        "{name}: worst sample took {max:.1} ms (budget {:.1} ms) — unstable frame time?",
        median_budget_ms * 2.5
    );
}

#[test]
fn dense_text_page_render_within_budget() {
    let _guard = perf_guard();
    assert_page_budget(
        "dense text page",
        Kind::Text,
        TEXT_PAGE_MEDIAN_MS,
        TEXT_PAGE_COLD_MS,
        0.02,
    );
}

#[test]
fn vector_heavy_page_render_within_budget() {
    let _guard = perf_guard();
    assert_page_budget(
        "vector-heavy page",
        Kind::Vector,
        VECTOR_PAGE_MEDIAN_MS,
        VECTOR_PAGE_COLD_MS,
        0.03,
    );
}

#[test]
fn figure_page_render_within_budget() {
    let _guard = perf_guard();
    assert_page_budget(
        "figure page",
        Kind::Figure,
        FIGURE_PAGE_MEDIAN_MS,
        FIGURE_PAGE_COLD_MS,
        0.10,
    );
}

// ---------------------------------------------------------------------------
// Worker pool: throughput, dedupe and priority ordering
// ---------------------------------------------------------------------------

fn wait_for_pages(
    engine: &mut RenderManager,
    expected: usize,
    timeout: Duration,
) -> Vec<(RenderKey, Result<jpdf::engine::RenderedPage, String>)> {
    let deadline = Instant::now() + timeout;
    let mut results = Vec::with_capacity(expected);
    while results.len() < expected && Instant::now() < deadline {
        for result in engine.drain() {
            if let RenderResult::Page { key, result, .. } = result {
                results.push((key, result));
            }
        }
        if results.len() < expected {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    results
}

fn mixed_pages(count: usize) -> Vec<Kind> {
    (0..count)
        .map(|index| match index % 3 {
            0 => Kind::Text,
            1 => Kind::Vector,
            _ => Kind::Figure,
        })
        .collect()
}

#[test]
fn worker_pool_renders_mixed_pages_faster_than_sequentially() {
    let _guard = perf_guard();
    let pages = mixed_pages(12);
    let bytes = Arc::new(build_document(&pages));
    let info = probe(&bytes).expect("probe");
    assert_eq!(info.page_count(), 12);

    // Sequential baseline: one thread, fresh caches, same pages and pixel sizes.
    let mut sequential_ms = 0.0;
    {
        let pdf = Pdf::new(bytes.clone()).expect("open");
        let cache = RenderCache::new();
        let interpreter = InterpreterSettings::default();
        let render_settings = RenderSettings::default();
        for index in 0..12 {
            let page_info = info.pages[index];
            let (scale, _, _) = render_target(&page_info, 900.0 / page_info.width);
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
            sequential_ms += started.elapsed().as_secs_f64() * 1000.0;
            std::hint::black_box(pixmap.width());
        }
    }

    // Parallel: queue all pages on the render manager.
    let mut engine = RenderManager::new(|| {});
    let generation = engine.open_document(bytes);
    let started = Instant::now();
    for index in 0..12 {
        let page_info = info.pages[index];
        let (scale, px_w, px_h) = render_target(&page_info, 900.0 / page_info.width);
        let key = RenderKey {
            page: index,
            px_w,
            px_h,
        };
        // Urgent pages first, duplicate requests are ignored.
        assert!(engine.request_render_for(generation, key, scale, index as i64));
        assert!(!engine.request_render_for(generation, key, scale, -100));
    }
    let results = wait_for_pages(&mut engine, 12, Duration::from_secs(30));
    let parallel_wall = started.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(results.len(), 12, "timed out waiting for the worker pool");
    let mut seen = vec![false; 12];
    for (key, result) in results {
        let page = result.unwrap_or_else(|error| panic!("page {} failed: {error}", key.page));
        assert_eq!((page.width, page.height), (key.px_w, key.px_h));
        assert!(
            page.rgba.chunks_exact(4).any(|px| px[0] < 240),
            "page {} is blank",
            key.page
        );
        seen[key.page] = true;
    }
    assert!(
        seen.iter().all(|&ok| ok),
        "not every page was rendered: {seen:?}"
    );

    let workers = engine.worker_count();
    let speedup = sequential_ms / parallel_wall.max(0.001);
    println!(
        "[perf] worker pool ({workers} workers, 12 mixed pages at 900 px): sequential {sequential_ms:.1} ms | parallel wall {parallel_wall:.1} ms | speedup {speedup:.2}x"
    );
    assert!(
        parallel_wall <= POOL_12_PAGES_WALL_MS,
        "worker pool took {parallel_wall:.1} ms for 12 pages (budget {POOL_12_PAGES_WALL_MS} ms)"
    );
    if workers >= 2 {
        assert!(
            speedup >= POOL_MIN_SPEEDUP,
            "worker pool speedup {speedup:.2}x is below {POOL_MIN_SPEEDUP}x — pages are probably being rendered sequentially"
        );
    }
}

#[test]
fn worker_pool_prioritises_the_page_the_reader_is_looking_at() {
    let _guard = perf_guard();
    // 14 heavy vector pages queued with "worse" priorities, then page 0 with the
    // best priority. Because there are more queued pages than workers, page 0
    // must be picked up as soon as the first worker frees up.
    let pages = vec![Kind::Vector; 14];
    let bytes = Arc::new(build_document(&pages));
    let info = probe(&bytes).expect("probe");
    let mut engine = RenderManager::new(|| {});
    let workers = engine.worker_count();
    let generation = engine.open_document(bytes);

    let mut keys = Vec::new();
    for index in 0..14 {
        let page_info = info.pages[index];
        let (scale, px_w, px_h) = render_target(&page_info, 900.0 / page_info.width);
        keys.push((
            RenderKey {
                page: index,
                px_w,
                px_h,
            },
            scale,
        ));
    }
    for (index, (key, scale)) in keys.iter().enumerate().skip(1) {
        assert!(engine.request_render_for(generation, *key, *scale, 100 + index as i64));
    }
    let started = Instant::now();
    assert!(engine.request_render_for(generation, keys[0].0, keys[0].1, 0));

    let results = wait_for_pages(&mut engine, 14, Duration::from_secs(30));
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(results.len(), 14, "timed out waiting for pages");
    let position = results
        .iter()
        .position(|(key, _)| key.page == 0)
        .expect("page 0 was rendered");
    println!(
        "[perf] priority queue ({workers} workers): best-priority page arrived at position {} of 14 (limit {}), in {:.1} ms",
        position + 1,
        workers + 1,
        elapsed
    );
    assert!(
        position < workers + 1,
        "best-priority page arrived at position {} but should arrive within the first {} results — priority queue broken?",
        position + 1,
        workers + 1
    );
}

// ---------------------------------------------------------------------------
// Text layer extraction
// ---------------------------------------------------------------------------

#[test]
fn dense_text_page_extraction_within_budget() {
    let _guard = perf_guard();
    let bytes = Arc::new(build_document(&[Kind::Text]));
    let pdf = Pdf::new(bytes).expect("open generated pdf");
    let mut times = Vec::new();
    let mut glyph_count = 0;
    let mut line_rects = 0;
    let mut layer_bytes = 0;
    for _ in 0..4 {
        let started = Instant::now();
        let page = jpdf::engine::text::extract_text(&pdf, 0).expect("text layer");
        times.push(started.elapsed().as_secs_f64() * 1000.0);
        glyph_count = page.len();
        layer_bytes = page.memory_bytes();
        let first = page
            .glyphs
            .iter()
            .position(|g| g.rect().is_some())
            .expect("visible glyphs");
        let last = page
            .glyphs
            .iter()
            .rposition(|g| g.rect().is_some())
            .expect("visible glyphs");
        let selection = page.selection(first, last).expect("selection");
        line_rects = selection.rects.len();
        assert!(
            selection.text.len() > 2000,
            "selection text unexpectedly short"
        );
    }
    let med = median(&times);
    println!(
        "[perf] text extraction: {glyph_count} glyphs, {line_rects} selection line rects, {:.0} KB cached layer, median {med:.2} ms, samples [{}]",
        layer_bytes as f64 / 1024.0,
        format_ms(&times)
    );
    // Memory guard: glyphs must stay compact fixed-size records with packed
    // strings (a String per glyph used to cost >2x this per page).
    assert!(
        layer_bytes <= 256 * 1024,
        "dense text layer uses {} KB, budget is 256 KB — glyph storage regression?",
        layer_bytes / 1024
    );
    assert!(
        glyph_count >= 4500,
        "text fixture unexpectedly small ({glyph_count} glyphs) — extraction may be skipping glyphs"
    );
    assert!(
        line_rects >= 80,
        "expected line rects for the two-column page, got {line_rects}"
    );
    assert!(
        med <= TEXT_EXTRACT_MEDIAN_MS,
        "text extraction took {med:.1} ms for {glyph_count} glyphs (budget {TEXT_EXTRACT_MEDIAN_MS} ms)"
    );
}

// ---------------------------------------------------------------------------
// Chapter outline parsing (engine::probe / probe's outline pass)
// ---------------------------------------------------------------------------

fn outline_pdf(entries: usize, named: bool) -> Vec<u8> {
    let first_entry = 5usize;
    let last_entry = first_entry + entries - 1;
    let tree_id = first_entry + entries;
    let mut objects: Vec<Vec<u8>> = Vec::new();
    let catalog = if named {
        format!(
            "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R /Names << /Dests {tree_id} 0 R >> >>"
        )
    } else {
        "<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>".to_string()
    };
    objects.push(catalog.into_bytes());
    objects.push(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    objects.push(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_vec());
    objects.push(
        format!("<< /Type /Outlines /First {first_entry} 0 R /Last {last_entry} 0 R >>")
            .into_bytes(),
    );
    for index in 0..entries {
        let id = first_entry + index;
        let next = if index + 1 < entries {
            format!(" /Next {} 0 R", id + 1)
        } else {
            String::new()
        };
        let dest = if named {
            format!("(d{index})")
        } else {
            format!("[3 0 R /FitH {}]", 700 - (index % 600))
        };
        objects.push(
            format!("<< /Title (Chapter {index}) /Parent 4 0 R{next} /Dest {dest} >>").into_bytes(),
        );
    }
    if named {
        let mut names = String::new();
        for index in 0..entries {
            write!(
                &mut names,
                " (d{index}) [3 0 R /FitH {}]",
                700 - (index % 600)
            )
            .unwrap();
        }
        objects.push(
            format!(
                "<< /Limits [(d0) (d{})] /Names [{names}] >>",
                entries.saturating_sub(1)
            )
            .into_bytes(),
        );
    }
    build_pdf(&objects)
}

fn measure_probe_outline(bytes: &Arc<Vec<u8>>, samples: usize) -> (usize, usize, Vec<f64>) {
    // Warm up once so the fixture and system caches are hot.
    let info = probe(bytes).expect("probe outline fixture");
    let outline_len = info.outline.len();
    let resolved = info
        .outline
        .iter()
        .filter(|entry| entry.page.is_some())
        .count();
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let started = Instant::now();
        let info = probe(bytes).expect("probe outline fixture");
        std::hint::black_box(&info.outline);
        times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    (outline_len, resolved, times)
}

#[test]
fn outline_parsing_of_5000_entries_stays_fast() {
    let _guard = perf_guard();
    let bytes = Arc::new(outline_pdf(5000, false));
    let (len, resolved, times) = measure_probe_outline(&bytes, 5);
    assert_eq!(len, 5000);
    assert_eq!(resolved, 5000);
    let med = median(&times);
    println!(
        "[perf] outline probe (5000 direct entries): median {med:.2} ms, samples [{}]",
        format_ms(&times)
    );
    assert!(
        med <= OUTLINE_5000_MEDIAN_MS,
        "probing a 5000-entry outline took {med:.2} ms (budget {OUTLINE_5000_MEDIAN_MS} ms)"
    );
}

#[test]
fn named_destination_outlines_resolve_linearly() {
    let _guard = perf_guard();
    let small_bytes = Arc::new(outline_pdf(500, true));
    let (small_len, small_resolved, small_times) = measure_probe_outline(&small_bytes, 5);
    assert_eq!(small_len, 500);
    assert_eq!(small_resolved, 500);
    let large_bytes = Arc::new(outline_pdf(5000, true));
    let (large_len, large_resolved, large_times) = measure_probe_outline(&large_bytes, 5);
    assert_eq!(large_len, 5000);
    assert_eq!(large_resolved, 5000);
    let small = median(&small_times);
    let large = median(&large_times);
    println!(
        "[perf] named-destination outline probe: 500 entries median {small:.2} ms, 5000 entries median {large:.2} ms"
    );
    assert!(
        large <= NAMED_OUTLINE_5000_MEDIAN_MS,
        "probing a 5000-entry named-destination outline took {large:.2} ms (budget {NAMED_OUTLINE_5000_MEDIAN_MS} ms)"
    );
    assert!(
        large <= small * 30.0 + 4.0,
        "named-destination resolution scaled super-linearly: 500 entries {small:.2} ms vs 5000 entries {large:.2} ms"
    );
}
