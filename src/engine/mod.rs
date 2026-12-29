//! PDF engine: document probing with hayro plus a background worker pool that
//! renders pages to RGBA bitmaps and extracts text layers.
//!
//! Each worker thread keeps its own [`Pdf`] handle and hayro caches for the
//! document it's currently working on, so fonts/images/outlines parsed for one
//! page are reused when rendering other pages of the same book.

pub mod outline;
pub mod text;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
pub use outline::OutlineEntry;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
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
    /// Flattened document outline (chapters / bookmarks), in reading order.
    /// Empty while an outline parse is still pending (see [`probe_open`]).
    pub outline: Vec<OutlineEntry>,
    /// Whether the PDF has an `/Outlines` tree with a first entry, known
    /// immediately from [`probe_open`] even before entries are parsed.
    pub has_outline: bool,
}

impl DocumentInfo {
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }
}

fn collect_pages(pdf: &Pdf) -> Result<Vec<PageInfo>, String> {
    let mut pages = Vec::with_capacity(pdf.pages().len());
    for page in pdf.pages().iter() {
        let (width, height) = page.render_dimensions();
        pages.push(PageInfo {
            width: if width.is_finite() {
                width.max(1.0)
            } else {
                612.0
            },
            height: if height.is_finite() {
                height.max(1.0)
            } else {
                792.0
            },
        });
    }
    if pages.is_empty() {
        return Err("This PDF has no pages.".to_string());
    }
    Ok(pages)
}

/// Validate PDF bytes, read every page size and parse the document outline.
pub fn probe(bytes: &Arc<Vec<u8>>) -> Result<DocumentInfo, String> {
    let pdf =
        Pdf::new(bytes.clone()).map_err(|err| format!("This PDF couldn't be opened ({err})."))?;
    let pages = collect_pages(&pdf)?;
    let outline = outline::parse_outline(&pdf);
    let has_outline = !outline.is_empty();
    Ok(DocumentInfo {
        pages,
        outline,
        has_outline,
    })
}

/// Open-path probe: reads page sizes and only checks whether an outline is
/// present, leaving outline entry parsing to [`parse_outline_bytes`] on a
/// background thread so PDF opening never waits on chapters extraction.
pub fn probe_open(bytes: &Arc<Vec<u8>>) -> Result<DocumentInfo, String> {
    let pdf =
        Pdf::new(bytes.clone()).map_err(|err| format!("This PDF couldn't be opened ({err})."))?;
    let pages = collect_pages(&pdf)?;
    let has_outline = outline::has_outline(&pdf);
    Ok(DocumentInfo {
        pages,
        outline: Vec::new(),
        has_outline,
    })
}

/// Parse the outline of `bytes` from a fresh PDF handle (background worker for
/// [`probe_open`] results).
pub fn parse_outline_bytes(bytes: &Arc<Vec<u8>>) -> Vec<OutlineEntry> {
    Pdf::new(bytes.clone())
        .map(|pdf| outline::parse_outline(&pdf))
        .unwrap_or_default()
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
    /// One priority heap per open generation, so a worker holding parsed caches
    /// for one document drains that document first.
    heaps: HashMap<u64, BinaryHeap<QueueEntry>>,
    /// Generations that are currently open in the UI.
    active: HashSet<u64>,
    closed: bool,
    /// Workers holding parsed per-document caches for each generation (busy or
    /// waiting for work).
    warm_active: HashMap<u64, usize>,
    /// Warm workers blocked waiting for the next job, per generation.
    warm_waiting: HashMap<u64, usize>,
    /// Cold workers blocked waiting for any job.
    cold_waiting: usize,
}

impl QueueInner {
    /// Pop the most urgent job across all generations, optionally skipping one.
    fn pop_any(&mut self, exclude: Option<u64>) -> Option<Job> {
        let mut best: Option<(u64, i64, u64)> = None;
        for (&generation, heap) in &self.heaps {
            if Some(generation) == exclude {
                continue;
            }
            let Some(top) = heap.peek() else {
                continue;
            };
            let better = match best {
                None => true,
                Some((_, priority, seq)) => {
                    top.priority < priority || (top.priority == priority && top.seq < seq)
                }
            };
            if better {
                best = Some((generation, top.priority, top.seq));
            }
        }
        let (generation, _, _) = best?;
        let entry = self.heaps.get_mut(&generation)?.pop()?;
        if self
            .heaps
            .get(&generation)
            .is_some_and(|heap| heap.is_empty())
        {
            self.heaps.remove(&generation);
        }
        Some(entry.job)
    }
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
                heaps: HashMap::new(),
                active: HashSet::new(),
                closed: false,
                warm_active: HashMap::new(),
                warm_waiting: HashMap::new(),
                cold_waiting: 0,
            }),
            ready: Condvar::new(),
            warm_ready: Condvar::new(),
            next_seq: AtomicU64::new(0),
        }
    }

    /// Register a newly opened document generation.
    fn open_generation(&self, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            return;
        }
        inner.active.insert(generation);
        inner.heaps.entry(generation).or_default();
    }

    /// Close one document generation: drop its queued jobs and stats and wake
    /// workers so idle ones release their parsed document and caches.
    fn close_generation(&self, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.active.remove(&generation);
        inner.heaps.remove(&generation);
        inner.warm_active.remove(&generation);
        inner.warm_waiting.remove(&generation);
        drop(inner);
        self.ready.notify_all();
        self.warm_ready.notify_all();
    }

    fn is_active(&self, generation: u64) -> bool {
        self.inner.lock().unwrap().active.contains(&generation)
    }

    fn push(&self, job: Job) {
        let seq = self.next_seq.fetch_add(1, AtomicOrdering::Relaxed);
        let generation = job.generation;
        let entry = QueueEntry {
            priority: job.priority,
            seq,
            job,
        };
        let mut inner = self.inner.lock().unwrap();
        if inner.closed || !inner.active.contains(&generation) {
            return;
        }
        let heap_len = {
            let heap = inner.heaps.entry(generation).or_default();
            heap.push(entry);
            heap.len()
        };
        // Prefer an idle worker that already parsed this document. Only wake a
        // cold worker (which must parse the whole PDF first) on the initial
        // burst for a generation or when the queued work exceeds its warm
        // workers.
        let idle_warm = inner.warm_waiting.values().any(|&count| count > 0);
        let warm_active = inner.warm_active.get(&generation).copied().unwrap_or(0);
        let wake_warm = idle_warm;
        let wake_cold =
            !wake_warm && inner.cold_waiting > 0 && (warm_active == 0 || heap_len > warm_active);
        drop(inner);
        if wake_warm {
            self.warm_ready.notify_all();
        }
        if wake_cold {
            self.ready.notify_one();
        }
    }

    /// Register a worker that now holds parsed caches for `generation`.
    /// Returns `false` if that generation is no longer open.
    fn warm_enter(&self, generation: u64) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if !inner.active.contains(&generation) {
            return false;
        }
        *inner.warm_active.entry(generation).or_insert(0) += 1;
        true
    }

    fn warm_exit(&self, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        let remove = if let Some(count) = inner.warm_active.get_mut(&generation) {
            *count = count.saturating_sub(1);
            *count == 0
        } else {
            false
        };
        if remove {
            inner.warm_active.remove(&generation);
        }
    }

    /// Pop the most urgent job, blocking until one is available.
    /// Returns `None` once the queue is closed and empty.
    fn pop(&self) -> Option<Job> {
        let mut inner = self.inner.lock().unwrap();
        loop {
            if let Some(job) = inner.pop_any(None) {
                return Some(job);
            }
            if inner.closed {
                return None;
            }
            inner.cold_waiting += 1;
            inner = self.ready.wait(inner).unwrap();
            inner.cold_waiting = inner.cold_waiting.saturating_sub(1);
        }
    }

    /// Pop the next job for `generation`: prefer queued work of that document,
    /// otherwise hand back a job from another generation so the caller can drop
    /// its caches and re-parse. Blocks while warm and idle, and returns `None`
    /// when the document closes or the queue shuts down.
    fn pop_for_generation(&self, generation: u64) -> Option<Job> {
        let mut inner = self.inner.lock().unwrap();
        loop {
            if !inner.active.contains(&generation) {
                return None;
            }
            let popped = inner.heaps.get_mut(&generation).and_then(|heap| heap.pop());
            if let Some(entry) = popped {
                if inner
                    .heaps
                    .get(&generation)
                    .is_some_and(|heap| heap.is_empty())
                {
                    inner.heaps.remove(&generation);
                }
                return Some(entry.job);
            }
            if let Some(job) = inner.pop_any(Some(generation)) {
                return Some(job);
            }
            if inner.closed {
                return None;
            }
            *inner.warm_waiting.entry(generation).or_insert(0) += 1;
            inner = self.warm_ready.wait(inner).unwrap();
            let remove = if let Some(count) = inner.warm_waiting.get_mut(&generation) {
                *count = count.saturating_sub(1);
                *count == 0
            } else {
                false
            };
            if remove {
                inner.warm_waiting.remove(&generation);
            }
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
        if !inner.active.contains(&generation) {
            return Vec::new();
        }
        let Some(heap) = inner.heaps.remove(&generation) else {
            return Vec::new();
        };
        let mut kept = Vec::with_capacity(heap.len());
        let mut dropped = Vec::new();
        for entry in heap.into_vec() {
            if keep(&entry.job) {
                kept.push(entry);
            } else {
                dropped.push(entry.job);
            }
        }
        if !kept.is_empty() {
            inner.heaps.insert(generation, BinaryHeap::from(kept));
        }
        dropped
    }
}

// ---------------------------------------------------------------------------
// Worker threads
// ---------------------------------------------------------------------------

fn worker_main(queue: Arc<JobQueue>, tx: Sender<RenderResult>, wake: Arc<dyn Fn() + Send + Sync>) {
    let mut next = queue.pop();
    while let Some(first) = next {
        // Safety net: work for a document that has since been closed.
        if !queue.is_active(first.generation) {
            next = queue.pop();
            continue;
        }
        next = match run_document(&queue, &tx, &wake, first) {
            // Work for another document: `run_document` has already dropped
            // its parsed document and caches, so loop to parse the new one.
            Some(job) => Some(job),
            None => queue.pop(),
        };
    }
}

/// Work through jobs for one document while keeping hayro's caches alive.
/// Returns a job for another document (if one is queued) after dropping the
/// parsed document and its caches, or `None` when the document was closed or
/// the queue shut down.
fn run_document(
    queue: &Arc<JobQueue>,
    tx: &Sender<RenderResult>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    first: Job,
) -> Option<Job> {
    let generation = first.generation;
    let pdf = match Pdf::new(first.bytes.clone()) {
        Ok(pdf) => pdf,
        Err(err) => {
            let message = format!("This PDF couldn't be opened ({err}).");
            let mut current = first;
            loop {
                send_failure(tx, wake, &current, &message);
                match queue.pop_for_generation(generation) {
                    Some(next) if next.generation == generation => current = next,
                    Some(other) => return Some(other),
                    None => return None,
                }
            }
        }
    };

    let render_cache = RenderCache::new();
    let interpreter_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();

    if !queue.warm_enter(generation) {
        return None;
    }
    let mut current = first;
    loop {
        process_job(
            &pdf,
            &render_cache,
            &interpreter_settings,
            &render_settings,
            tx,
            wake,
            &current,
        );
        match queue.pop_for_generation(generation) {
            Some(next) if next.generation == generation => current = next,
            Some(other) => {
                queue.warm_exit(generation);
                return Some(other);
            }
            None => {
                queue.warm_exit(generation);
                return None;
            }
        }
    }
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
    render_cache: &RenderCache<'a>,
    interpreter_settings: &InterpreterSettings,
    render_settings: &RenderSettings,
    tx: &Sender<RenderResult>,
    wake: &Arc<dyn Fn() + Send + Sync>,
    job: &Job,
) {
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
                    let width = pixmap.width() as u32;
                    let height = pixmap.height() as u32;
                    Ok(RenderedPage {
                        width,
                        height,
                        // Move the premultiplied RGBA buffer out instead of copying it.
                        rgba: pixmap.take_rgba8(
                            hayro::vello_cpu::peniko::ImageAlphaType::AlphaPremultiplied,
                        ),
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
            wake();
        }
        JobKind::Text => {
            let result = text::extract_text(pdf, job.page)
                .ok_or_else(|| "This page has no text layer.".to_string());
            let _ = tx.send(RenderResult::Text {
                generation: job.generation,
                page: job.page,
                result,
            });
            wake();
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
    documents: HashMap<u64, Arc<Vec<u8>>>,
    pending_pages: HashSet<(u64, RenderKey)>,
    pending_text: HashSet<(u64, usize)>,
    /// Results received from workers but not yet handed to the UI (per-frame
    /// upload cap); their pending entries stay set so they are not re-queued.
    ready: VecDeque<RenderResult>,
}

impl RenderManager {
    /// Spawn the worker pool. `wake` is called whenever a result is ready
    /// (typically `egui::Context::request_repaint`).
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let queue = Arc::new(JobQueue::new());
        let (tx, results) = mpsc::channel();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let parallelism = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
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
            documents: HashMap::new(),
            pending_pages: HashSet::new(),
            pending_text: HashSet::new(),
            ready: VecDeque::new(),
        }
    }

    pub fn worker_count(&self) -> usize {
        self.workers.len()
    }

    /// Open a new document with a unique monotonically increasing generation
    /// id. Other open documents stay open.
    pub fn open_document(&mut self, bytes: Arc<Vec<u8>>) -> u64 {
        self.generation += 1;
        let generation = self.generation;
        self.documents.insert(generation, bytes);
        self.queue.open_generation(generation);
        generation
    }

    /// Close one document: its queued and in-flight results are discarded and
    /// workers release its parsed document and caches. Other documents stay open.
    pub fn close_generation(&mut self, generation: u64) {
        if self.documents.remove(&generation).is_none() {
            return;
        }
        self.queue.close_generation(generation);
        self.pending_pages.retain(|(g, _)| *g != generation);
        self.pending_text.retain(|(g, _)| *g != generation);
        self.ready.retain(|result| match result {
            RenderResult::Page { generation: g, .. } | RenderResult::Text { generation: g, .. } => {
                *g != generation
            }
        });
    }

    pub fn is_generation_open(&self, generation: u64) -> bool {
        self.documents.contains_key(&generation)
    }

    /// Queue a page render for a specific open document. Lower `priority`
    /// values render first. Returns `false` if the same bitmap is already
    /// queued or the document is not open.
    pub fn request_render_for(
        &mut self,
        generation: u64,
        key: RenderKey,
        scale: f32,
        priority: i64,
    ) -> bool {
        let Some(bytes) = self.documents.get(&generation).cloned() else {
            return false;
        };
        if !self.pending_pages.insert((generation, key)) {
            return false;
        }
        self.queue.push(Job {
            generation,
            page: key.page,
            bytes,
            priority,
            kind: JobKind::Render { scale, key },
        });
        true
    }

    /// Queue text extraction for a specific open document.
    pub fn request_text_for(&mut self, generation: u64, page: usize, priority: i64) -> bool {
        let Some(bytes) = self.documents.get(&generation).cloned() else {
            return false;
        };
        if !self.pending_text.insert((generation, page)) {
            return false;
        }
        self.queue.push(Job {
            generation,
            page,
            bytes,
            priority,
            kind: JobKind::Text,
        });
        true
    }

    /// Drop queued (not yet started) render/text jobs outside the desired sets
    /// across all open documents, so skipping pages can't leave a backlog of
    /// stale work. Returns cancelled text `(generation, page)` pairs.
    pub fn retain_desired_multi(
        &mut self,
        pages: &HashSet<(u64, RenderKey)>,
        text_pages: &HashSet<(u64, usize)>,
    ) -> Vec<(u64, usize)> {
        if self.pending_pages.is_empty() && self.pending_text.is_empty() {
            return Vec::new();
        }
        let generations: Vec<u64> = self.documents.keys().copied().collect();
        let mut dropped_text = Vec::new();
        for generation in generations {
            let dropped = self.queue.retain_queued(generation, |job| match &job.kind {
                JobKind::Render { key, .. } => pages.contains(&(job.generation, *key)),
                JobKind::Text => text_pages.contains(&(job.generation, job.page)),
            });
            for job in dropped {
                match &job.kind {
                    JobKind::Render { key, .. } => {
                        self.pending_pages.remove(&(job.generation, *key));
                    }
                    JobKind::Text => {
                        self.pending_text.remove(&(job.generation, job.page));
                        dropped_text.push((job.generation, job.page));
                    }
                }
            }
        }
        dropped_text
    }

    pub fn has_pending(&self) -> bool {
        !self.pending_pages.is_empty() || !self.pending_text.is_empty() || !self.ready.is_empty()
    }

    /// True when finished results are buffered for the next UI frames.
    pub fn has_ready_results(&self) -> bool {
        !self.ready.is_empty()
    }

    /// Collect all finished results for currently open documents.
    pub fn drain(&mut self) -> Vec<RenderResult> {
        self.drain_limited(usize::MAX)
    }

    /// Collect finished results, returning at most `max_pages` page bitmaps so
    /// the UI can cap GPU uploads per frame. Extra page results stay buffered
    /// (and stay marked pending, so views don't re-queue them).
    pub fn drain_limited(&mut self, max_pages: usize) -> Vec<RenderResult> {
        while let Ok(result) = self.results.try_recv() {
            self.ready.push_back(result);
        }
        let mut out = Vec::new();
        let mut pages = 0usize;
        while let Some(result) = self.ready.pop_front() {
            match &result {
                RenderResult::Page {
                    generation, key, ..
                } => {
                    if !self.documents.contains_key(generation) {
                        continue;
                    }
                    if pages >= max_pages {
                        self.ready.push_front(result);
                        break;
                    }
                    self.pending_pages.remove(&(*generation, *key));
                    pages += 1;
                }
                RenderResult::Text {
                    generation, page, ..
                } => {
                    if !self.documents.contains_key(generation) {
                        continue;
                    }
                    self.pending_text.remove(&(*generation, *page));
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
        queue.open_generation(7);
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

    #[test]
    fn queue_isolates_generations_and_closes_one() {
        let queue = JobQueue::new();
        queue.open_generation(1);
        queue.open_generation(2);
        let bytes = Arc::new(Vec::new());
        let job = |generation: u64, page: usize, priority: i64| Job {
            generation,
            page,
            bytes: bytes.clone(),
            priority,
            kind: JobKind::Text,
        };
        queue.push(job(1, 10, 50));
        queue.push(job(2, 20, 0));
        queue.push(job(2, 21, 1));

        // A worker warm on generation 1 prefers generation 1, even when
        // generation 2 has a more urgent job.
        let own = queue.pop_for_generation(1).expect("own generation job");
        assert_eq!((own.generation, own.page), (1, 10));
        // With generation 1 empty, it is handed generation 2's most urgent job.
        let other = queue.pop_for_generation(1).expect("other generation job");
        assert_eq!((other.generation, other.page), (2, 20));

        // Work for an inactive generation is ignored.
        queue.push(job(3, 30, 0));
        queue.close_generation(2);
        assert!(!queue.is_active(2));
        assert!(queue.pop_for_generation(2).is_none());
        queue.push(job(2, 22, 0));
        assert!(queue.pop_for_generation(2).is_none());

        // Generation 1 is still unaffected.
        queue.close();
        assert!(queue.pop_for_generation(1).is_none());
    }
}
