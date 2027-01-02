//! Reading external PDFs from http(s) URLs in memory for the AI tools.
//!
//! Nothing is saved to disk or opened in jpdf's tabs. Downloaded bytes stay in
//! a small bounded in-memory cache so follow-up page reads of the same URL
//! don't download the file again.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hayro::hayro_syntax::Pdf;

use super::pdf_worker::{encode_png, plain_text, render_page_rgba};
use super::responses::{ImageAttachment, ToolResultContent};
use super::web_research::{looks_like_pdf, normalize_http_url};
use crate::engine::text::extract_text;
use crate::http::{self, CancelToken};

/// Upper bound for one downloaded PDF.
pub const MAX_WEB_PDF_BYTES: usize = 40 * 1024 * 1024;
/// Pages whose text can be extracted in one call.
pub const MAX_WEB_PDF_PAGES_PER_CALL: usize = 12;
/// Pages that can be rendered as images in one call.
pub const MAX_WEB_PDF_SHOW_PAGES: usize = 2;
/// Total extracted text returned by one call.
pub const MAX_WEB_PDF_TEXT_CHARS: usize = 24_000;

const MAX_CACHED_PDFS: usize = 3;
const MAX_CACHED_BYTES: usize = 72 * 1024 * 1024;
const RENDER_WIDTH: f32 = 1400.0;
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
const USER_AGENT: &str = concat!("jpdf/", env!("CARGO_PKG_VERSION"));

#[derive(Default)]
struct CacheInner {
    entries: VecDeque<(String, Arc<Vec<u8>>)>,
    bytes: usize,
}

/// Bounded in-memory LRU cache of downloaded PDFs keyed by URL.
#[derive(Clone, Default)]
pub struct ExternalPdfCache {
    inner: Arc<Mutex<CacheInner>>,
}

impl ExternalPdfCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn get(&self, url: &str) -> Option<Arc<Vec<u8>>> {
        let mut inner = self.inner.lock().ok()?;
        let position = inner.entries.iter().position(|(key, _)| key == url)?;
        let entry = inner.entries.remove(position)?;
        let bytes = Arc::clone(&entry.1);
        inner.entries.push_front(entry);
        Some(bytes)
    }

    fn insert(&self, url: String, bytes: Arc<Vec<u8>>) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if let Some(position) = inner.entries.iter().position(|(key, _)| key == &url)
            && let Some((_, old)) = inner.entries.remove(position)
        {
            inner.bytes = inner.bytes.saturating_sub(old.len());
        }
        inner.bytes += bytes.len();
        inner.entries.push_front((url, bytes));
        while inner.entries.len() > MAX_CACHED_PDFS
            || (inner.bytes > MAX_CACHED_BYTES && inner.entries.len() > 1)
        {
            let Some((_, old)) = inner.entries.pop_back() else {
                break;
            };
            inner.bytes = inner.bytes.saturating_sub(old.len());
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct OpenWebPdfRequest {
    pub url: String,
    /// 1-based pages whose text to extract; empty reads from page 1.
    pub pages: Vec<usize>,
    /// 1-based pages to render as images.
    pub show_pages: Vec<usize>,
}

fn dedup_pages(pages: &[usize]) -> Vec<usize> {
    let mut seen = HashSet::new();
    pages
        .iter()
        .copied()
        .filter(|page| seen.insert(*page))
        .collect()
}

fn check_page(page: usize, page_count: usize) -> Result<(), String> {
    if page == 0 || page > page_count {
        return Err(format!(
            "Page {page} is out of range (the PDF has {page_count} pages)."
        ));
    }
    Ok(())
}

fn download_pdf(url: &str, cancel: Option<&CancelToken>) -> Result<Vec<u8>, String> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err("Cancelled by the user.".to_string());
    }
    let headers = [
        ("User-Agent", USER_AGENT),
        ("Accept", "application/pdf,*/*;q=0.5"),
    ];
    let mut bytes = Vec::new();
    let mut too_large = false;
    let result = http::stream_request(
        "GET",
        url,
        &headers,
        None,
        FETCH_TIMEOUT,
        cancel,
        &mut |status| {
            if (200..300).contains(&status) {
                Ok(())
            } else {
                Err(format!("The PDF URL returned HTTP {status}."))
            }
        },
        &mut |chunk| {
            if bytes.len() + chunk.len() > MAX_WEB_PDF_BYTES {
                too_large = true;
                return Err("The PDF is larger than 40 MB.".to_string());
            }
            bytes.extend_from_slice(chunk);
            Ok(())
        },
    );
    if too_large {
        return Err("The PDF is larger than 40 MB.".to_string());
    }
    if let Err(error) = result {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err("Cancelled by the user.".to_string());
        }
        return Err(format!("Couldn't download the PDF: {error}"));
    }
    if bytes.is_empty() {
        return Err("The PDF URL returned no data.".to_string());
    }
    if !looks_like_pdf(&bytes) {
        return Err("The URL didn't return a PDF file.".to_string());
    }
    Ok(bytes)
}

fn cap_page_text(text: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        (text.to_string(), false)
    } else {
        (text.chars().take(max_chars).collect(), true)
    }
}

fn page_text_section(pdf: &Pdf, page: usize, max_chars: usize) -> (String, bool) {
    let Some(text_page) = extract_text(pdf, page - 1) else {
        return (format!("[Page {page} couldn't be read]\n"), false);
    };
    let text = plain_text(&text_page);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (
            "[No extractable text layer; the page may be scanned or image-only]\n".to_string(),
            false,
        );
    }
    let (section, cut) = cap_page_text(trimmed, max_chars);
    (format!("{section}\n"), cut)
}

fn push_page(body: &mut String, page: usize, section: &str) {
    body.push_str(&format!("--- Page {page} ---\n{section}"));
}

/// Download (or reuse the cached copy of) a PDF, extract page text and render
/// up to [`MAX_WEB_PDF_SHOW_PAGES`] chosen pages as PNG images.
pub fn open_web_pdf(
    request: &OpenWebPdfRequest,
    cache: &ExternalPdfCache,
    cancel: Option<&CancelToken>,
) -> Result<ToolResultContent, String> {
    let url = normalize_http_url(&request.url)?;
    let bytes = match cache.get(&url) {
        Some(bytes) => bytes,
        None => {
            let downloaded = Arc::new(download_pdf(&url, cancel)?);
            cache.insert(url.clone(), Arc::clone(&downloaded));
            downloaded
        }
    };
    let pdf = Pdf::new(Arc::clone(&bytes)).map_err(|_| {
        "This PDF couldn't be opened (it may be damaged or password-protected).".to_string()
    })?;
    let page_count = pdf.pages().len();
    if page_count == 0 {
        return Err("This PDF has no pages.".to_string());
    }
    let pages = dedup_pages(&request.pages);
    if pages.len() > MAX_WEB_PDF_PAGES_PER_CALL {
        return Err(format!(
            "Too many pages requested ({}); at most {MAX_WEB_PDF_PAGES_PER_CALL} pages can be read per call.",
            pages.len()
        ));
    }
    for &page in &pages {
        check_page(page, page_count)?;
    }
    let show_pages = dedup_pages(&request.show_pages);
    if show_pages.len() > MAX_WEB_PDF_SHOW_PAGES {
        return Err(format!(
            "At most {MAX_WEB_PDF_SHOW_PAGES} pages can be rendered per call."
        ));
    }
    for &page in &show_pages {
        check_page(page, page_count)?;
    }

    let mut out = format!("PDF: {url}\nPages: {page_count}\n");
    let mut body = String::new();
    let mut truncated = false;
    const SECTION_OVERHEAD: usize = 24;
    if pages.is_empty() {
        let last_available = page_count.min(MAX_WEB_PDF_PAGES_PER_CALL);
        let mut read_through = 0usize;
        for page in 1..=last_available {
            let remaining = MAX_WEB_PDF_TEXT_CHARS.saturating_sub(body.chars().count());
            if remaining <= SECTION_OVERHEAD {
                truncated = true;
                break;
            }
            let (section, cut) = page_text_section(&pdf, page, remaining - SECTION_OVERHEAD);
            push_page(&mut body, page, &section);
            read_through = page;
            if cut {
                truncated = true;
                break;
            }
        }
        if read_through < page_count {
            truncated = true;
        }
        if read_through > 0 && (read_through < page_count || truncated) {
            out.push_str(&format!(
                "Text below covers pages 1-{read_through} (limit: {MAX_WEB_PDF_TEXT_CHARS} characters). Call open_web_pdf again with pages [...] to read other pages.\n"
            ));
        }
    } else {
        let list = pages
            .iter()
            .map(|page| page.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "Text for page{} {list}.\n",
            if pages.len() == 1 { "" } else { "s" }
        ));
        for &page in &pages {
            let remaining = MAX_WEB_PDF_TEXT_CHARS.saturating_sub(body.chars().count());
            if remaining <= SECTION_OVERHEAD {
                truncated = true;
                out.push_str(&format!("[Skipped page {page}: text limit reached]\n"));
                continue;
            }
            let (section, cut) = page_text_section(&pdf, page, remaining - SECTION_OVERHEAD);
            push_page(&mut body, page, &section);
            if cut {
                truncated = true;
            }
        }
    }
    out.push('\n');
    out.push_str(body.trim_end());
    out.push('\n');
    if truncated {
        out.push_str("\n[text truncated]\n");
    }

    let mut images = Vec::new();
    for &page in &show_pages {
        let index = page - 1;
        let Some(pdf_page) = pdf.pages().get(index) else {
            return Err(format!("Page {page} couldn't be read."));
        };
        let (width_pt, _) = pdf_page.render_dimensions();
        if !(width_pt.is_finite() && width_pt > 1.0) {
            return Err("This page has invalid dimensions.".to_string());
        }
        let (width, height, pixmap) = render_page_rgba(&pdf, index, RENDER_WIDTH / width_pt)?;
        let png = encode_png(width, height, pixmap.data_as_u8_slice())?;
        images.push(ImageAttachment::from_png_bytes(
            format!("web-page-{page}.png"),
            &png,
        ));
        out.push_str(&format!(
            "Rendered page {page} as a {width} x {height} px image.\n"
        ));
    }
    Ok(ToolResultContent {
        text: out.trim_end().to_string(),
        images,
        is_error: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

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

    fn sample_pdf() -> Vec<u8> {
        let first = "BT /F1 18 Tf 20 350 Td (Hello PDF) Tj ET";
        let second = "BT /F1 18 Tf 20 350 Td (Second Page) Tj ET";
        build_pdf(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> /Contents 6 0 R >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> /Contents 7 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{first}\nendstream", first.len()),
            format!("<< /Length {} >>\nstream\n{second}\nendstream", second.len()),
        ])
    }

    struct MockServer {
        base: String,
        requests: Arc<AtomicUsize>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start(responses: Vec<(u16, &'static str, Vec<u8>)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock pdf server");
            let address = listener.local_addr().unwrap();
            let requests = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&requests);
            let handle = std::thread::spawn(move || {
                for (status, content_type, body) in responses {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    counter.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut raw = Vec::new();
                    let mut chunk = [0u8; 2048];
                    loop {
                        if raw.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(count) => raw.extend_from_slice(&chunk[..count]),
                        }
                    }
                    let reason = if status == 200 { "OK" } else { "Error" };
                    let head = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                }
            });
            Self {
                base: format!("http://{address}"),
                requests,
                handle: Some(handle),
            }
        }

        fn finish(mut self) -> usize {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
            self.requests.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn extracts_pages_and_renders_requested_pages() {
        let server = MockServer::start(vec![(200, "application/pdf", sample_pdf())]);
        let cache = ExternalPdfCache::new();
        let url = format!("{}/paper.pdf", server.base);
        let result = open_web_pdf(
            &OpenWebPdfRequest {
                url: url.clone(),
                pages: Vec::new(),
                show_pages: vec![2],
            },
            &cache,
            None,
        )
        .unwrap();
        assert!(!result.is_error);
        assert!(result.text.contains("Pages: 2"), "{}", result.text);
        assert!(
            result.text.contains("--- Page 1 ---\nHello PDF"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("--- Page 2 ---\nSecond Page"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("Rendered page 2 as a "),
            "{}",
            result.text
        );
        assert!(result.text.contains(" px image"), "{}", result.text);
        assert_eq!(result.images.len(), 1);
        assert_eq!(result.images[0].media_type, "image/png");
        assert!(
            result.images[0].base64.starts_with("iVBORw0KGgo"),
            "PNG signature expected"
        );
        assert_eq!(server.finish(), 1);

        // Same URL again: served from the cache, no new request.
        let result = open_web_pdf(
            &OpenWebPdfRequest {
                url,
                pages: vec![1],
                show_pages: Vec::new(),
            },
            &cache,
            None,
        )
        .unwrap();
        assert!(result.text.contains("Text for page 1."), "{}", result.text);
        assert!(result.text.contains("Hello PDF"), "{}", result.text);
        assert!(!result.text.contains("Second Page"), "{}", result.text);
        assert!(result.images.is_empty());
        assert_eq!(cache.inner.lock().unwrap().entries.len(), 1);
    }

    #[test]
    fn rejects_bad_urls_non_pdfs_and_out_of_range_pages() {
        let cache = ExternalPdfCache::new();
        for (bad, expected) in [
            ("", "missing"),
            (
                "ftp://example.com/a.pdf",
                "must start with http:// or https://",
            ),
            ("C:\\books\\a.pdf", "must start with http:// or https://"),
        ] {
            let error = open_web_pdf(
                &OpenWebPdfRequest {
                    url: bad.to_string(),
                    ..Default::default()
                },
                &cache,
                None,
            )
            .unwrap_err();
            assert!(error.contains(expected), "{bad}: {error}");
        }

        let html = MockServer::start(vec![(
            200,
            "text/html",
            b"<!doctype html><html><body>not a pdf</body></html>".to_vec(),
        )]);
        let error = open_web_pdf(
            &OpenWebPdfRequest {
                url: format!("{}/page", html.base),
                ..Default::default()
            },
            &cache,
            None,
        )
        .unwrap_err();
        assert!(error.contains("didn't return a PDF"), "{error}");
        assert_eq!(html.finish(), 1);

        let missing = MockServer::start(vec![(404, "text/plain", b"missing".to_vec())]);
        let error = open_web_pdf(
            &OpenWebPdfRequest {
                url: format!("{}/missing.pdf", missing.base),
                ..Default::default()
            },
            &cache,
            None,
        )
        .unwrap_err();
        assert!(error.contains("HTTP 404"), "{error}");
        assert_eq!(missing.finish(), 1);

        let server = MockServer::start(vec![(200, "application/pdf", sample_pdf())]);
        let url = format!("{}/paper.pdf", server.base);
        let error = open_web_pdf(
            &OpenWebPdfRequest {
                url: url.clone(),
                pages: vec![3],
                show_pages: Vec::new(),
            },
            &cache,
            None,
        )
        .unwrap_err();
        assert!(
            error.contains("Page 3 is out of range (the PDF has 2 pages)"),
            "{error}"
        );
        let result = open_web_pdf(
            &OpenWebPdfRequest {
                url,
                pages: Vec::new(),
                show_pages: vec![1, 2, 2, 1],
            },
            &cache,
            None,
        )
        .unwrap();
        assert_eq!(result.images.len(), 2);
        assert_eq!(server.finish(), 1);
    }
}
