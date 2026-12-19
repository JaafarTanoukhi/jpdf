//! PDF engine: document probing with hayro plus a background worker pool that
//! renders pages to RGBA bitmaps and extracts text layers.
//!
//! Each worker thread keeps its own [`Pdf`] handle and hayro caches for the
//! document it's currently working on, so fonts/images/outlines parsed for one
//! page are reused when rendering other pages of the same book.

pub mod text;

use hayro::hayro_interpret::{InterpreterCache, InterpreterSettings};
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

/// Maximum pixels we render for a single page (16 MP, same budget the site uses).
pub const MAX_PAGE_PIXELS: u64 = 16_000_000;
/// Maximum texture dimension on either axis.
pub const MAX_TEXTURE_DIM: u32 = 8192;

/// Natural page dimensions in PDF points (after the page's own `/Rotate`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageInfo {
    pub width: f32,
    pub height: f32,
}

impl PageInfo {
    /// Displayed dimensions after applying the user's rotation.
    pub fn displayed(&self, rotation_swaps_axes: bool) -> (f32, f32) {
        if rotation_swaps_axes {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

/// Basic information about an opened PDF.
#[derive(Clone, Debug)]
pub struct DocumentInfo {
    pub pages: Vec<PageInfo>,
}

impl DocumentInfo {
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }
}

/// Validate PDF bytes and read the dimensions of every page.
pub fn probe(bytes: &Arc<Vec<u8>>) -> Result<DocumentInfo, String> {
    let pdf = Pdf::new(bytes.clone()).map_err(|err| format!("This PDF couldn't be opened ({err})."))?;
    let mut pages = Vec::new();
    for page in pdf.pages().iter() {
        let (width, height) = page.render_dimensions();
        pages.push(PageInfo {
            width: if width.is_finite() { width.max(1.0) } else { 612.0 },
            height: if height.is_finite() { height.max(1.0) } else { 792.0 },
        });
    }
    if pages.is_empty() {
        return Err("This PDF has no pages.".to_string());
    }
    Ok(DocumentInfo { pages })
}

/// Round a physical scale (pixels per PDF point) to 0.5% steps so small zoom
/// jitters reuse the same cached bitmap.
pub fn quantize_scale(scale: f32) -> f32 {
    if !scale.is_finite() || scale <= 0.0 {
        return 1.0;
    }
    ((scale * 200.0).round() / 200.0).clamp(0.02, 64.0)
}

fn quantize_scale_down(scale: f32) -> f32 {
    if !scale.is_finite() || scale <= 0.0 {
        return 1.0;
    }
    ((scale * 200.0).floor() / 200.0).clamp(0.02, 64.0)
}

fn pixel_dims(info: &PageInfo, scale: f32) -> (u32, u32) {
    // Matches hayro's own `(width * x_scale) as u16` truncation.
    let width = ((info.width * scale) as u32).max(1);
    let height = ((info.height * scale) as u32).max(1);
    (width, height)
}

/// Decide the bitmap size for a page. Returns the effective (quantized, capped)
/// scale and the pixel dimensions. The result never exceeds [`MAX_PAGE_PIXELS`]
/// or [`MAX_TEXTURE_DIM`].
pub fn render_target(info: &PageInfo, target_scale: f32) -> (f32, u32, u32) {
    let mut scale = quantize_scale(target_scale);
    let (mut width, mut height) = pixel_dims(info, scale);
    if width as u64 * height as u64 > MAX_PAGE_PIXELS
        || width > MAX_TEXTURE_DIM
        || height > MAX_TEXTURE_DIM
    {
        let area = info.width as f64 * info.height as f64;
        let by_area = (MAX_PAGE_PIXELS as f64 / (area * scale as f64 * scale as f64)).sqrt();
        let by_dim = MAX_TEXTURE_DIM as f64 / (info.width.max(info.height) as f64 * scale as f64);
        let factor = by_area.min(by_dim).min(1.0) as f32;
        // Slightly undershoot so rounding never pushes us back over the cap.
        scale = quantize_scale_down(scale * factor * 0.995);
        (width, height) = pixel_dims(info, scale);
        let mut guard = 0;
        while (width as u64 * height as u64 > MAX_PAGE_PIXELS
            || width > MAX_TEXTURE_DIM
            || height > MAX_TEXTURE_DIM)
            && guard < 64
        {
            scale *= 0.97;
            (width, height) = pixel_dims(info, scale);
            guard += 1;
        }
    }
    (scale, width, height)
}

/// Identifies a rendered page bitmap: page index (0-based) + pixel size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RenderKey {
    pub page: usize,
    pub px_w: u32,
    pub px_h: u32,
}

/// A rendered page bitmap in premultiplied RGBA8 (opaque: white background).
#[derive(Debug)]
pub struct RenderedPage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Render time spent on the worker thread.
    pub millis: f32,
}

/// Messages sent back from workers to the UI thread.
pub enum RenderResult {
    Page {
        generation: u64,
        key: RenderKey,
        result: Result<RenderedPage, String>,
    },
    Text {
        generation: u64,
        page: usize,
        result: Result<text::TextPage, String>,
    },
}

// ---------------------------------------------------------------------------
// Job queue
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum JobKind {
    Render { scale: f32, key: RenderKey },
    Text,
}

struct Job {
    generation: u64,
    page: usize,
    bytes: Arc<Vec<u8>>,
    priority: i64,
    kind: JobKind,
}

struct QueueEntry {
    priority: i64,
    seq: u64,
    job: Job,
}

impl PartialEq for QueueEntry {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}
impl Eq for QueueEntry {}
impl PartialOrd for QueueEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for QueueEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap is a max-heap; invert so the smallest priority pops first.
        other
            .priority
            .cmp(&self.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct QueueInner {
    heap: BinaryHeap<QueueEntry>,
    closed: bool,
    /// Generation of the document currently open in the UI. Workers keep their
    /// parsed document and hayro caches only while this matches the generation
    /// they are serving; when it moves on they release everything.
    generation: u64,
    /// Workers with parsed per-document caches for `warm_generation`.
    warm_generation: u64,
    warm_active: usize,
    /// Warm workers blocked waiting for the next job.
    warm_waiting: usize,
}

struct JobQueue {
    inner: Mutex<QueueInner>,
    /// Wakes unparsed workers (they must parse the PDF before serving).
    ready: Condvar,
    /// Wakes warm workers that already hold the parsed document and caches.
    warm_ready: Condvar,
    next_seq: AtomicU64,
}

impl JobQueue {
    fn new() -> Self {
        JobQueue {
            inner: Mutex::new(QueueInner {
                heap: BinaryHeap::new(),
                closed: false,
                generation: 0,
                warm_generation: 0,
                warm_active: 0,
                warm_waiting: 0,
            }),
            ready: Condvar::new(),
            warm_ready: Condvar::new(),
            next_seq: AtomicU64::new(0),
        }
    }

    fn push(&self, job: Job) {
        let seq = self.next_seq.fetch_add(1, AtomicOrdering::Relaxed);
        let entry = QueueEntry {
            priority: job.priority,
            seq,
            job,
        };
        let mut inner = self.inner.lock().unwrap();
        if inner.closed || entry.job.generation != inner.generation {
            return;
        }
        inner.heap.push(entry);
        // Prefer an idle worker that already parsed this document. Only wake a
        // cold worker (which must parse the whole PDF first) on the initial
        // burst or when the queued work clearly exceeds the warm workers.
        let wake_warm = inner.warm_waiting > 0;
        let wake_cold = !wake_warm
            && (inner.warm_active == 0 || inner.heap.len() > inner.warm_active);
        drop(inner);
        if wake_warm {
            self.warm_ready.notify_one();
        }
        if wake_cold {
            self.ready.notify_one();
        }
    }

    /// Switch to a new document generation: queued work for the previous
    /// document is dropped immediately, and workers idle on the old document
    /// wake up and release their parsed document and caches.
    fn set_generation(&self, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.generation = generation;
        inner.warm_generation = generation;
        inner.warm_active = 0;
        inner.warm_waiting = 0;
        inner.heap.clear();
        drop(inner);
        self.ready.notify_all();
        self.warm_ready.notify_all();
    }

    fn current_generation(&self) -> u64 {
        self.inner.lock().unwrap().generation
    }

    /// Register a worker that now holds parsed caches for `generation`.
    fn warm_enter(&self, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        if inner.generation != generation {
            return;
        }
        if inner.warm_generation != generation {
            inner.warm_generation = generation;
            inner.warm_active = 0;
            inner.warm_waiting = 0;
        }
        inner.warm_active += 1;
    }

    fn warm_exit(&self, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        if inner.warm_generation == generation {
            inner.warm_active = inner.warm_active.saturating_sub(1);
        }
    }

    /// Pop the most urgent job, blocking until one is available.
    /// Returns `None` once the queue is closed and empty.
    fn pop(&self) -> Option<Job> {
        let mut inner = self.inner.lock().unwrap();
        loop {
            if let Some(entry) = inner.heap.pop() {
                return Some(entry.job);
            }
            if inner.closed {
                return None;
            }
            inner = self.ready.wait(inner).unwrap();
        }
    }

    /// Pop the next job of `generation`, blocking while that document stays
    /// current. Returns `None` when the document is closed or replaced (or the
    /// queue shuts down) so the caller drops its per-document caches.
    fn pop_for_generation(&self, generation: u64) -> Option<Job> {
        let mut inner = self.inner.lock().unwrap();
        loop {
            if inner.generation != generation {
                return None;
            }
            if let Some(entry) = inner.heap.pop() {
                return Some(entry.job);
            }
            if inner.closed {
                return None;
            }
            inner.warm_waiting += 1;
            inner = self.warm_ready.wait(inner).unwrap();
            inner.warm_waiting = inner.warm_waiting.saturating_sub(1);
        }
    }

    fn close(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.closed = true;
        drop(inner);
        self.ready.notify_all();
        self.warm_ready.notify_all();
    }

    /// Remove queued (not yet started) jobs of `generation` that `keep`
    /// rejects, returning them. In-flight jobs are unaffected.
    fn retain_queued(&self, generation: u64, keep: impl Fn(&Job) -> bool) -> Vec<Job> {
        let mut inner = self.inner.lock().unwrap();
        if inner.generation != generation {
            return Vec::new();
        }
        let heap = std::mem::take(&mut inner.heap);
        let mut kept = Vec::with_capacity(heap.len());
        let mut dropped = Vec::new();
        for entry in heap.into_vec() {
            if keep(&entry.job) {
                kept.push(entry);
            } else {
                dropped.push(entry.job);
            }
        }
        inner.heap = BinaryHeap::from(kept);
        dropped
    }
}

// ---------------------------------------------------------------------------
// Worker threads
// ---------------------------------------------------------------------------

fn worker_main(queue: Arc<JobQueue>, tx: Sender<RenderResult>, wake: Arc<dyn Fn() + Send + Sync>) {
    loop {
        let Some(first) = queue.pop() else {
            break;
        };
        // Safety net: work for a document that has since been closed/replaced.
        if first.generation != queue.current_generation() {
            continue;
        }
        run_document(&queue, &tx, &wake, first);
    }
}

/// Work through jobs for one document while keeping hayro's caches alive.
/// Returns as soon as the document is closed or another one is opened, which
/// drops the parsed document and its caches (fonts, outlines, decoded images).
fn run_document(
    queue: &Arc<JobQueue>,
    tx: &Sender<RenderResult>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    first: Job,
) {
    let generation = first.generation;
    let pdf = match Pdf::new(first.bytes.clone()) {
        Ok(pdf) => pdf,
        Err(err) => {
            let message = format!("This PDF couldn't be opened ({err}).");
            send_failure(tx, wake, &first, &message);
            while let Some(next) = queue.pop_for_generation(generation) {
                send_failure(tx, wake, &next, &message);
            }
            return;
        }
    };

    let interpreter_cache = InterpreterCache::new();
    let render_cache = RenderCache::new();
    let interpreter_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();

    queue.warm_enter(generation);
    let mut job = Some(first);
    while let Some(current) = job.take() {
        process_job(
            &pdf,
            &interpreter_cache,
            &render_cache,
            &interpreter_settings,
            &render_settings,
            tx,
            &current,
        );
        job = queue.pop_for_generation(generation);
    }
    queue.warm_exit(generation);
}

fn send_failure(
    tx: &Sender<RenderResult>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    job: &Job,
    message: &str,
) {
    let result = match &job.kind {
        JobKind::Render { key, .. } => RenderResult::Page {
            generation: job.generation,
            key: *key,
            result: Err(message.to_string()),
        },
        JobKind::Text => RenderResult::Text {
            generation: job.generation,
            page: job.page,
            result: Err(message.to_string()),
        },
    };
    let _ = tx.send(result);
    wake();
}

fn process_job<'a>(
    pdf: &'a Pdf,
    interpreter_cache: &InterpreterCache<'a>,
    render_cache: &RenderCache<'a>,
    interpreter_settings: &InterpreterSettings,
    render_settings: &RenderSettings,
    tx: &Sender<RenderResult>,
    job: &Job,
) {
    let _ = interpreter_cache;
    match &job.kind {
        JobKind::Render { scale, key } => {
            let start = Instant::now();
            let result = match pdf.pages().get(job.page) {
                Some(page) => {
                    let pixmap = render(
                        page,
                        render_cache,
                        interpreter_settings,
                        render_settings,
                        &PixmapSettings {
                            x_scale: *scale,
                            y_scale: *scale,
                            bg_color: WHITE,
                        },
                    );
                    Ok(RenderedPage {
                        width: pixmap.width() as u32,
                        height: pixmap.height() as u32,
                        rgba: pixmap.data_as_u8_slice().to_vec(),
                        millis: start.elapsed().as_secs_f32() * 1000.0,
                    })
                }
                None => Err("This page couldn't be displayed.".to_string()),
            };
            let _ = tx.send(RenderResult::Page {
                generation: job.generation,
                key: *key,
                result,
            });
        }
        JobKind::Text => {
            let result = text::extract_text(pdf, job.page)
                .ok_or_else(|| "This page has no text layer.".to_string());
            let _ = tx.send(RenderResult::Text {
                generation: job.generation,
                page: job.page,
                result,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Render manager (UI side handle)
// ---------------------------------------------------------------------------

/// Handle used by the UI thread to schedule work and collect results.
pub struct RenderManager {
    queue: Arc<JobQueue>,
    results: Receiver<RenderResult>,
    workers: Vec<JoinHandle<()>>,
    generation: u64,
    bytes: Option<Arc<Vec<u8>>>,
    pending_pages: HashSet<RenderKey>,
    pending_text: HashSet<usize>,
}

impl RenderManager {
    /// Spawn the worker pool. `wake` is called whenever a result is ready
    /// (typically `egui::Context::request_repaint`).
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let queue = Arc::new(JobQueue::new());
        let (tx, results) = mpsc::channel();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let parallelism = thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        // Leave one core for the UI thread; cap at 8 to bound peak memory use.
        let worker_count = parallelism.saturating_sub(1).clamp(1, 8);
        let mut workers = Vec::with_capacity(worker_count);
        for index in 0..worker_count {
            let queue = queue.clone();
            let tx = tx.clone();
            let wake = wake.clone();
            let handle = thread::Builder::new()
                .name(format!("jpdf-render-{index}"))
                .spawn(move || worker_main(queue, tx, wake))
                .expect("failed to spawn render worker");
            workers.push(handle);
        }
        RenderManager {
            queue,
            results,
            workers,
            generation: 0,
            bytes: None,
            pending_pages: HashSet::new(),
            pending_text: HashSet::new(),
        }
    }

    pub fn worker_count(&self) -> usize {
        self.workers.len()
    }

    /// Start a new document generation; queued jobs of older documents are ignored
    /// by workers and dropped when their results come back.
    pub fn open_document(&mut self, bytes: Arc<Vec<u8>>) -> u64 {
        self.generation += 1;
        self.bytes = Some(bytes);
        self.pending_pages.clear();
        self.pending_text.clear();
        // Drops queued jobs of the previous document and makes idle workers
        // release their parsed document and caches right away.
        self.queue.set_generation(self.generation);
        self.generation
    }

    /// Close the current document: queued and in-flight work is discarded and
    /// workers free their parsed document and caches.
    pub fn close_document(&mut self) {
        self.generation += 1;
        self.bytes = None;
        self.pending_pages.clear();
        self.pending_text.clear();
        self.queue.set_generation(self.generation);
    }

    /// Queue a page render. Lower `priority` values render first.
    /// Returns `false` if the same bitmap is already queued or no document is open.
    pub fn request_render(&mut self, key: RenderKey, scale: f32, priority: i64) -> bool {
        let Some(bytes) = &self.bytes else {
            return false;
        };
        if !self.pending_pages.insert(key) {
            return false;
        }
        self.queue.push(Job {
            generation: self.generation,
            page: key.page,
            bytes: bytes.clone(),
            priority,
            kind: JobKind::Render { scale, key },
        });
        true
    }

    /// Queue text extraction for a page.
    pub fn request_text(&mut self, page: usize, priority: i64) -> bool {
        let Some(bytes) = &self.bytes else {
            return false;
        };
        if !self.pending_text.insert(page) {
            return false;
        }
        self.queue.push(Job {
            generation: self.generation,
            page,
            bytes: bytes.clone(),
            priority,
            kind: JobKind::Text,
        });
        true
    }

    /// Drop queued (not yet started) render/text jobs outside the currently
    /// desired sets, so skipping pages can't leave a backlog of stale work.
    /// Returns text pages whose queued extraction was cancelled.
    pub fn retain_desired(
        &mut self,
        pages: &HashSet<RenderKey>,
        text_pages: &HashSet<usize>,
    ) -> Vec<usize> {
        let dropped = self.queue.retain_queued(self.generation, |job| match &job.kind {
            JobKind::Render { key, .. } => pages.contains(key),
            JobKind::Text => text_pages.contains(&job.page),
        });
        let mut dropped_text = Vec::new();
        for job in dropped {
            match &job.kind {
                JobKind::Render { key, .. } => {
                    self.pending_pages.remove(key);
                }
                JobKind::Text => {
                    self.pending_text.remove(&job.page);
                    dropped_text.push(job.page);
                }
            }
        }
        dropped_text
    }

    pub fn is_page_pending(&self, key: &RenderKey) -> bool {
        self.pending_pages.contains(key)
    }

    pub fn is_text_pending(&self, page: usize) -> bool {
        self.pending_text.contains(&page)
    }

    pub fn has_pending(&self) -> bool {
        !self.pending_pages.is_empty() || !self.pending_text.is_empty()
    }

    /// Collect all finished results for the current document.
    pub fn drain(&mut self) -> Vec<RenderResult> {
        let mut out = Vec::new();
        while let Ok(result) = self.results.try_recv() {
            match &result {
                RenderResult::Page { generation, key, .. } => {
                    if *generation != self.generation {
                        continue;
                    }
                    self.pending_pages.remove(key);
                }
                RenderResult::Text { generation, page, .. } => {
                    if *generation != self.generation {
                        continue;
                    }
                    self.pending_text.remove(page);
                }
            }
            out.push(result);
        }
        out
    }
}

impl Drop for RenderManager {
    fn drop(&mut self) {
        self.queue.close();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(width: f32, height: f32) -> PageInfo {
        PageInfo { width, height }
    }

    #[test]
    fn render_target_quantizes_scale() {
        let info = page(612.0, 792.0);
        let (scale, w, h) = render_target(&info, 1.001);
        assert_eq!(scale, 1.0);
        assert_eq!(w, 612);
        assert_eq!(h, 792);
        let (scale, _, _) = render_target(&info, 1.0 * 1.25);
        assert!((scale - 1.25).abs() < 1e-6);
    }

    #[test]
    fn render_target_caps_large_pages() {
        let info = page(612.0, 792.0);
        let (scale, w, h) = render_target(&info, 20.0);
        assert!(w as u64 * h as u64 <= MAX_PAGE_PIXELS);
        assert!(w <= MAX_TEXTURE_DIM && h <= MAX_TEXTURE_DIM);
        assert!(scale < 20.0);
        // Effective scale still matches the pixel size.
        assert_eq!(w, (info.width * scale) as u32);
        assert_eq!(h, (info.height * scale) as u32);
    }

    #[test]
    fn render_target_handles_weird_dimensions() {
        let info = page(1.0, 5000.0);
        let (scale, w, h) = render_target(&info, 4.0);
        assert!(w >= 1 && h >= 1);
        assert!(w <= MAX_TEXTURE_DIM && h <= MAX_TEXTURE_DIM);
        assert!(w as u64 * h as u64 <= MAX_PAGE_PIXELS);
        assert!(scale > 0.0);
    }

    #[test]
    fn quantize_is_stable_for_bad_input() {
        assert_eq!(quantize_scale(f32::NAN), 1.0);
        assert_eq!(quantize_scale(-3.0), 1.0);
        assert!(quantize_scale(0.0001) >= 0.02);
    }

    #[test]
    fn queue_drops_stale_queued_jobs() {
        let queue = JobQueue::new();
        queue.set_generation(7);
        let bytes = Arc::new(Vec::new());
        let key = |page: usize| RenderKey {
            page,
            px_w: 10,
            px_h: 10,
        };
        let render_job = |page: usize| Job {
            generation: 7,
            page,
            bytes: bytes.clone(),
            priority: page as i64,
            kind: JobKind::Render {
                scale: 1.0,
                key: key(page),
            },
        };
        let text_job = |page: usize| Job {
            generation: 7,
            page,
            bytes: bytes.clone(),
            priority: page as i64,
            kind: JobKind::Text,
        };
        queue.push(render_job(1));
        queue.push(render_job(2));
        queue.push(text_job(3));
        queue.push(text_job(4));

        let dropped = queue.retain_queued(7, |job| match &job.kind {
            JobKind::Render { key, .. } => key.page == 2,
            JobKind::Text => job.page == 4,
        });
        let mut dropped_pages: Vec<usize> = dropped.iter().map(|job| job.page).collect();
        dropped_pages.sort();
        assert_eq!(dropped_pages, vec![1, 3]);

        // A stale generation can't prune the live queue.
        assert!(queue.retain_queued(8, |_| false).is_empty());

        let first = queue.pop_for_generation(7).expect("kept render job");
        let second = queue.pop_for_generation(7).expect("kept text job");
        let mut kept_pages = vec![first.page, second.page];
        kept_pages.sort();
        assert_eq!(kept_pages, vec![2, 4]);
        queue.close();
        assert!(queue.pop_for_generation(7).is_none());
    }
}
