//! Console helper for probing, rendering and benchmarking PDFs with the same
//! engine the app uses.
//!
//! ```text
//! jpdf-cli info  <pdf>
//! jpdf-cli text  <pdf> <page> [chars]
//! jpdf-cli render <pdf> <page> <width_px> <out.png>
//! jpdf-cli bench <pdf> [pages] [width_px]
//! ```

use hayro::hayro_interpret::{InterpreterSettings, hayro_syntax::Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use jpdf::engine::{probe_open, render_target};
use std::io::BufWriter;
use std::sync::Arc;
use std::time::Instant;

fn usage() -> ! {
    eprintln!(
        "usage:\n  jpdf-cli info <pdf>\n  jpdf-cli text <pdf> <page> [chars]\n  jpdf-cli render <pdf> <page> <width_px> <out.png>\n  jpdf-cli bench <pdf> [pages] [width_px]"
    );
    std::process::exit(2);
}

fn write_png(path: &str, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("create {path}: {e}"))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())
}

fn open(path: &str) -> (Arc<Vec<u8>>, jpdf::engine::DocumentInfo) {
    let bytes = Arc::new(std::fs::read(path).unwrap_or_else(|e| {
        eprintln!("couldn't read {path}: {e}");
        std::process::exit(1);
    }));
    let started = Instant::now();
    let info = probe_open(&bytes).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1);
    });
    println!(
        "{path}\n  pages: {}\n  probe: {:.2} ms",
        info.page_count(),
        started.elapsed().as_secs_f64() * 1000.0
    );
    (bytes, info)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        usage();
    };
    match command {
        "info" => {
            let Some(path) = args.get(1) else { usage() };
            let (_, info) = open(path);
            for (index, page) in info.pages.iter().enumerate() {
                if index < 12 || index + 1 == info.pages.len() {
                    println!(
                        "  page {}: {:.1} x {:.1} pt",
                        index + 1,
                        page.width,
                        page.height
                    );
                } else if index == 12 {
                    println!("  …");
                }
            }
        }
        "text" => {
            let (Some(path), Some(page_no)) = (args.get(1), args.get(2)) else {
                usage()
            };
            let page_index: usize = page_no.parse().expect("page number");
            let max_chars: usize = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(600);
            let (bytes, info) = open(path);
            let pdf = Pdf::new(bytes).expect("open pdf");
            let started = Instant::now();
            let Some(text) = jpdf::engine::text::extract_text(&pdf, page_index.saturating_sub(1))
            else {
                eprintln!("page has no text layer (1..={})", info.page_count());
                std::process::exit(1);
            };
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            println!(
                "  {} glyphs in {:.2} ms ({} visible)",
                text.glyphs.len(),
                ms,
                text.glyphs.iter().filter(|g| g.rect().is_some()).count()
            );
            let first_visible = text.glyphs.iter().position(|g| g.rect().is_some());
            let last_visible = text.glyphs.iter().rposition(|g| g.rect().is_some());
            if let (Some(first), Some(last)) = (first_visible, last_visible)
                && let Some(selection) = text.selection(first, last)
            {
                let snippet: String = selection.text.chars().take(max_chars).collect();
                println!(
                    "  {} line rects; selected text:\n{}",
                    selection.rects.len(),
                    snippet
                );
            }
        }
        "render" => {
            let (Some(path), Some(page_no), Some(width), Some(out)) =
                (args.get(1), args.get(2), args.get(3), args.get(4))
            else {
                usage()
            };
            let page_index: usize = page_no.parse().expect("page number");
            let width_px: f32 = width.parse().expect("width in px");
            let (bytes, info) = open(path);
            let Some(page_info) = info.pages.get(page_index.saturating_sub(1)) else {
                eprintln!("page out of range (1..={})", info.page_count());
                std::process::exit(1);
            };
            let target_scale = width_px / page_info.width;
            let (scale, px_w, px_h) = render_target(page_info, target_scale);
            let pdf = Pdf::new(bytes).expect("open pdf");
            let cache = RenderCache::new();
            let page = pdf.pages().get(page_index - 1).expect("page");
            let started = Instant::now();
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
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            println!(
                "  rendered page {page_no} at {:.3}x (wanted {px_w}x{px_h}, got {}x{}) in {:.1} ms",
                scale,
                pixmap.width(),
                pixmap.height(),
                ms
            );
            let text = jpdf::engine::text::extract_text(&pdf, page_index - 1);
            if let Some(text) = &text {
                println!("  text layer: {} glyphs", text.glyphs.len());
            }
            if let Err(error) = write_png(
                out,
                pixmap.width() as u32,
                pixmap.height() as u32,
                pixmap.data_as_u8_slice(),
            ) {
                eprintln!("{error}");
                std::process::exit(1);
            }
            println!("  wrote {out}");
        }
        "bench" => {
            let Some(path) = args.get(1) else { usage() };
            let pages: usize = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(12);
            let width_px: f32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(900.0);
            let (bytes, info) = open(path);
            let pdf = Pdf::new(bytes).expect("open pdf");
            let cache = RenderCache::new();
            let interpreter_settings = InterpreterSettings::default();
            let render_settings = RenderSettings::default();
            let count = info.page_count().min(pages);
            // Skip cover/front matter when the book is long enough.
            let start = if info.page_count() > 30 { 3 } else { 0 };
            let mut times = Vec::new();
            for offset in 0..count {
                let index = (start + offset) % info.page_count();
                let page_info = info.pages[index];
                let (scale, _, _) = render_target(&page_info, width_px / page_info.width);
                let page = pdf.pages().get(index).expect("page");
                let started = Instant::now();
                let pixmap = render(
                    page,
                    &cache,
                    &interpreter_settings,
                    &render_settings,
                    &PixmapSettings {
                        x_scale: scale,
                        y_scale: scale,
                        bg_color: WHITE,
                    },
                );
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                std::hint::black_box(&pixmap);
                times.push(ms);
                println!(
                    "  page {:>4}: {:>4}x{:<4} px  {:>7.1} ms",
                    index + 1,
                    pixmap.width(),
                    pixmap.height(),
                    ms
                );
            }
            let total: f64 = times.iter().sum();
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let median = times[times.len() / 2];
            println!(
                "  {} pages: total {:.0} ms, average {:.1} ms, median {:.1} ms, max {:.1} ms (width target {:.0} px, single worker)",
                times.len(),
                total,
                total / times.len() as f64,
                median,
                times.last().copied().unwrap_or(0.0),
                width_px
            );
            let text_started = Instant::now();
            let mut glyphs = 0;
            for offset in 0..count.min(4) {
                let index = (start + offset) % info.page_count();
                if let Some(text) = jpdf::engine::text::extract_text(&pdf, index) {
                    glyphs += text.glyphs.len();
                }
            }
            println!(
                "  text extraction: {glyphs} glyphs over {} pages in {:.1} ms",
                count.min(4),
                text_started.elapsed().as_secs_f64() * 1000.0
            );
        }
        _ => usage(),
    }
}
