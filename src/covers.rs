//! Background rendering of first-page cover thumbnails for the library grid.
//!
//! One persistent worker thread renders covers on request (keeping its own
//! hayro caches), so the library stays instant even for large books.

use hayro::hayro_interpret::{InterpreterSettings, hayro_syntax::Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

/// Cover bounds in pixels; tall or huge first pages must stay thumbnail-sized.
const COVER_WIDTH: f32 = 320.0;
const COVER_HEIGHT: f32 = 480.0;

fn cover_scale(width: f32, height: f32) -> f32 {
    (COVER_WIDTH / width).min(COVER_HEIGHT / height).min(8.0)
}

/// What a background render of a cover is for.
pub struct CoverResult {
    pub key: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Handle to the cover worker. Requests are deduplicated by the caller.
pub struct CoverLoader {
    jobs: Sender<(String, String)>,
    results: Receiver<CoverResult>,
    paused: Arc<(Mutex<bool>, Condvar)>,
    _worker: thread::JoinHandle<()>,
}

impl CoverLoader {
    /// Spawn the worker thread. `wake` is called whenever a cover is ready
    /// (typically `egui::Context::request_repaint`).
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (jobs_tx, jobs_rx) = mpsc::channel::<(String, String)>();
        let (results_tx, results_rx) = mpsc::channel::<CoverResult>();
        let paused = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_paused = paused.clone();
        let worker = thread::Builder::new()
            .name("jpdf-covers".to_string())
            .spawn(move || {
                let interpreter = InterpreterSettings::default();
                let settings = RenderSettings::default();
                while let Ok((key, path)) = jobs_rx.recv() {
                    // Don't steal disk/CPU from the reader's page renders.
                    {
                        let (lock, ready) = &*worker_paused;
                        let mut guard = lock.lock().unwrap();
                        while *guard {
                            guard = ready.wait(guard).unwrap();
                        }
                    }
                    let Ok(bytes) = std::fs::read(&path) else {
                        continue;
                    };
                    let Ok(pdf) = Pdf::new(bytes) else {
                        continue;
                    };
                    let Some(page) = pdf.pages().first() else {
                        continue;
                    };
                    let (width, height) = page.render_dimensions();
                    if !(width.is_finite() && height.is_finite() && width > 1.0 && height > 1.0) {
                        continue;
                    }
                    let scale = cover_scale(width, height);
                    // Fresh cache per book (one page is rendered per document).
                    let cache = RenderCache::new();
                    let pixmap = render(
                        page,
                        &cache,
                        &interpreter,
                        &settings,
                        &PixmapSettings {
                            x_scale: scale,
                            y_scale: scale,
                            bg_color: WHITE,
                        },
                    );
                    let width = pixmap.width() as u32;
                    let height = pixmap.height() as u32;
                    let _ = results_tx.send(CoverResult {
                        key,
                        width,
                        height,
                        // Move the premultiplied RGBA buffer out instead of copying it.
                        rgba: pixmap.take_rgba8(
                            hayro::vello_cpu::peniko::ImageAlphaType::AlphaPremultiplied,
                        ),
                    });
                    wake();
                }
            })
            .expect("failed to spawn cover worker");
        CoverLoader {
            jobs: jobs_tx,
            results: results_rx,
            paused,
            _worker: worker,
        }
    }

    /// Pause or resume background cover rendering (paused while a book is open).
    pub fn set_paused(&self, paused: bool) {
        let (lock, ready) = &*self.paused;
        *lock.lock().unwrap() = paused;
        if !paused {
            ready.notify_all();
        }
    }

    /// Queue a cover render (first page) for a path under `key`.
    pub fn request(&self, key: &str, path: &str) {
        let _ = self.jobs.send((key.to_string(), path.to_string()));
    }

    /// Non-blocking poll for a finished cover.
    pub fn try_recv(&self) -> Option<CoverResult> {
        self.results.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_scale_respects_both_dimensions() {
        for (width, height) in [
            (612.0, 792.0),
            (100.0, 10_000.0),
            (10_000.0, 100.0),
            (200_000.0, 200_000.0),
            (10_000_000.0, 10_000_000.0),
            (100_000_000.0, 200_000.0),
        ] {
            let scale = cover_scale(width, height);
            assert!(scale.is_finite() && scale > 0.0);
            assert!(width * scale <= COVER_WIDTH + 0.01);
            assert!(height * scale <= COVER_HEIGHT + 0.01);
            assert!(width * scale >= 0.1 && height * scale >= 0.1);
        }
    }
}
