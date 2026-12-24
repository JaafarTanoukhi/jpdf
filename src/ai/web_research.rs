//! AI web research tools: SearXNG web search, web page reading and reference
//! lookups (Wikipedia, arXiv, Crossref). All requests go through the existing
//! WinHTTP client (`crate::http`) with jpdf's User-Agent; nothing here contacts
//! the network in tests.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;

use super::html_text;
use super::util;
use crate::http::{self, CancelToken};

/// Seed instances written to a fresh `searxng.txt`. Only instances verified to
/// serve readable search results are listed here.
pub const SEED_SEARXNG_INSTANCES: &[&str] = &["https://searxng.world"];

pub const MAX_PAGE_TEXT_CHARS: usize = 30_000;
pub const MAX_REFERENCE_CHARS: usize = 24_000;
const MAX_SEARCH_RESULTS: usize = 10;
const MAX_SEARCH_BYTES: usize = 600_000;
const MAX_PAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_API_BYTES: usize = 4 * 1024 * 1024;
const MAX_RAW_FALLBACK_CHARS: usize = 6_000;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(20);
const PAGE_TIMEOUT: Duration = Duration::from_secs(25);
const API_TIMEOUT: Duration = Duration::from_secs(25);
pub(crate) const USER_AGENT: &str = concat!("jpdf/", env!("CARGO_PKG_VERSION"));
const MAX_INSTANCE_LINES: usize = 64;

// ---------------------------------------------------------------------------
// Shared HTTP helpers
// ---------------------------------------------------------------------------

fn fetch_bytes(
    url: &str,
    accept: &str,
    max_bytes: usize,
    timeout: Duration,
    cancel: Option<&CancelToken>,
) -> Result<(u32, Vec<u8>), String> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err("Cancelled by the user.".to_string());
    }
    let headers = [("User-Agent", USER_AGENT), ("Accept", accept)];
    let mut bytes = Vec::new();
    let mut too_large = false;
    let result = http::stream_request(
        "GET",
        url,
        &headers,
        None,
        timeout,
        cancel,
        &mut |_| Ok(()),
        &mut |chunk| {
            if bytes.len() + chunk.len() > max_bytes {
                too_large = true;
                return Err("response too large".to_string());
            }
            bytes.extend_from_slice(chunk);
            Ok(())
        },
    );
    if too_large {
        return Err(format!(
            "The response is larger than {} KB.",
            max_bytes / 1024
        ));
    }
    match result {
        Ok((status, _)) => Ok((status, bytes)),
        Err(error) => {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return Err("Cancelled by the user.".to_string());
            }
            // WinHTTP errors already read like sentences; keep them short.
            Err(format!("the request failed ({error})"))
        }
    }
}

fn fetch_json(url: &str, cancel: Option<&CancelToken>) -> Result<Value, String> {
    let (status, bytes) = fetch_bytes(url, "application/json", MAX_API_BYTES, API_TIMEOUT, cancel)?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    serde_json::from_slice(&bytes).map_err(|_| "the server returned invalid JSON".to_string())
}

fn decode_body(bytes: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(bytes);
    if lossy.matches('\u{FFFD}').count() <= 8 {
        return lossy.into_owned();
    }
    // Mostly non-UTF-8: assume windows-1252 like a browser would.
    bytes.iter().map(|&byte| cp1252_char(byte)).collect()
}

fn cp1252_char(byte: u8) -> char {
    match byte {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8a => 'Š',
        0x8b => '‹',
        0x8c => 'Œ',
        0x8e => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9a => 'š',
        0x9b => '›',
        0x9c => 'œ',
        0x9e => 'ž',
        0x9f => 'Ÿ',
        other => char::from(other),
    }
}

pub(super) fn normalize_http_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("The URL is missing.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("The URL must start with http:// or https://.".to_string());
    }
    let rest = &trimmed[trimmed.find("://").unwrap_or(0) + 3..];
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err("The URL has no host.".to_string());
    }
    Ok(trimmed.to_string())
}

/// Take at most `max` characters, returning `(text, truncated)`.
fn cap_chars(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        (text.to_string(), false)
    } else {
        (text.chars().take(max).collect(), true)
    }
}

// ---------------------------------------------------------------------------
// SearXNG instance list (`searxng.txt`) and web search
// ---------------------------------------------------------------------------

static NEXT_SAVE_TMP: AtomicU64 = AtomicU64::new(0);

fn normalize_instance_url(line: &str) -> Option<String> {
    let trimmed = line.trim().trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let rest = &trimmed[trimmed.find("://")? + 3..];
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

fn parse_instance_lines(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(url) = normalize_instance_url(line) else {
            continue;
        };
        if !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&url))
        {
            out.push(url);
        }
        if out.len() >= MAX_INSTANCE_LINES {
            break;
        }
    }
    out
}

/// Read `searxng.txt`, seeding it with the built-in verified list when the
/// file is missing or has no valid entries.
pub fn load_searxng_instances(path: &Path) -> Vec<String> {
    let parsed = std::fs::read_to_string(path)
        .map(|text| parse_instance_lines(&text))
        .unwrap_or_default();
    if !parsed.is_empty() {
        return parsed;
    }
    let seeds: Vec<String> = SEED_SEARXNG_INSTANCES
        .iter()
        .map(|instance| instance.to_string())
        .collect();
    let _ = save_searxng_instances(path, &seeds);
    seeds
}

/// Write the instance list atomically (unique temp file + rename).
pub fn save_searxng_instances(path: &Path, instances: &[String]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut body = String::from(
        "# SearXNG instances for jpdf web search, in priority order.\n\
         # One base URL per line; blank lines and lines starting with # are ignored.\n\
         # jpdf moves the instance that answered to the top and failed ones to the bottom.\n",
    );
    for instance in instances {
        body.push_str(instance);
        body.push('\n');
    }
    let stamp = NEXT_SAVE_TMP.fetch_add(1, Ordering::SeqCst);
    let tmp = path.with_extension(format!("tmp-{}-{stamp}", std::process::id()));
    std::fs::write(&tmp, body)
        .map_err(|error| format!("Couldn't write the SearXNG instance list ({error})."))?;
    std::fs::rename(&tmp, path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("Couldn't save the SearXNG instance list ({error}).")
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchHit {
    title: String,
    url: String,
    snippet: String,
}

/// Pull a named attribute out of a single tag string like `<a href="...">`.
fn tag_attr(tag: &str, wanted: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut i = 1usize;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        if bytes[i] == b'/' {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        let name = tag[start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let value_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                value = tag[value_start..i].to_string();
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let value_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                value = tag[value_start..i].to_string();
            }
        }
        if name == wanted {
            return Some(html_text::decode_entities(&value));
        }
    }
    None
}

fn parse_search_article(block: &str, base_url: &str) -> Option<SearchHit> {
    let lower = block.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut position = 0usize;
    let mut url: Option<String> = None;
    let mut title = String::new();
    while let Some(relative) = lower[position..].find("<a") {
        let start = position + relative;
        match bytes.get(start + 2) {
            Some(byte) if byte.is_ascii_whitespace() || *byte == b'>' => {}
            _ => {
                position = start + 2;
                continue;
            }
        }
        let Some(open_relative) = lower[start..].find('>') else {
            break;
        };
        let open_end = start + open_relative;
        let tag = &block[start..=open_end];
        if let Some(href) = tag_attr(tag, "href")
            && let Some(resolved) = html_text::resolve_url(base_url, &href)
            && (resolved.starts_with("http://") || resolved.starts_with("https://"))
        {
            let close = lower[open_end..]
                .find("</a")
                .map(|p| open_end + p)
                .unwrap_or(block.len());
            title =
                html_text::collapse_whitespace(&html_text::strip_tags(&block[open_end + 1..close]));
            url = Some(resolved);
            break;
        }
        position = open_end + 1;
    }
    let url = url?;
    if title.is_empty() {
        title = url.clone();
    }
    let mut snippet = String::new();
    if let Some(p_start) = lower.find("<p")
        && let Some(open_relative) = lower[p_start..].find('>')
    {
        let open_end = p_start + open_relative;
        let close = lower[open_end..]
            .find("</p")
            .map(|p| open_end + p)
            .unwrap_or(block.len());
        snippet =
            html_text::collapse_whitespace(&html_text::strip_tags(&block[open_end + 1..close]));
    }
    Some(SearchHit {
        title,
        url,
        snippet,
    })
}

/// Parse a SearXNG HTML results page. `Some(empty)` means a valid
/// "no results" page; `None` means the response wasn't a results page at all
/// (bot check, block page, error page).
fn parse_searxng_page(html: &str, base_url: &str) -> Option<Vec<SearchHit>> {
    let mut hits = Vec::new();
    let mut position = 0usize;
    while let Some(start) = html_text::find_ci(html, "<article", position) {
        let after = html.as_bytes().get(start + "<article".len()).copied();
        let Some(open_relative) = html[start..].find('>') else {
            break;
        };
        let open_end = start + open_relative;
        let Some(close) = html_text::find_ci(html, "</article>", open_end) else {
            break;
        };
        position = close + "</article>".len();
        if !matches!(after, Some(byte) if byte.is_ascii_whitespace() || byte == b'>') {
            continue;
        }
        let open_tag = html[start..=open_end].to_ascii_lowercase();
        if !open_tag.contains("result") {
            continue;
        }
        if let Some(hit) = parse_search_article(&html[open_end + 1..close], base_url) {
            hits.push(hit);
        }
    }
    if !hits.is_empty() {
        return Some(hits);
    }
    if html_text::find_ci(html, "no-results", 0).is_some()
        || html_text::find_ci(html, "no results found", 0).is_some()
    {
        Some(Vec::new())
    } else {
        None
    }
}

fn format_search_results(
    query: &str,
    instance: &str,
    hits: &[SearchHit],
    max_results: usize,
) -> String {
    let host = super::web_image::source_label(instance);
    if hits.is_empty() {
        return format!("No results found for \"{query}\" (via {host}).");
    }
    let mut out = format!("Web results for \"{query}\" (via {host}):\n");
    for (index, hit) in hits.iter().take(max_results).enumerate() {
        let (snippet, truncated) = cap_chars(&hit.snippet, 280);
        out.push_str(&format!("\n{}. {}\n   {}\n", index + 1, hit.title, hit.url));
        if !snippet.is_empty() {
            out.push_str(&format!(
                "   {snippet}{}\n",
                if truncated { "..." } else { "" }
            ));
        }
    }
    if hits.len() > max_results {
        out.push_str(&format!(
            "\n({} more results not shown.)\n",
            hits.len() - max_results
        ));
    }
    out.trim_end().to_string()
}

/// Search the web through the SearXNG instances listed in `list_path`
/// (`searxng.txt`, one base URL per line, top tried first). Reads the normal
/// HTML results page. On success the instance that answered moves to the top
/// of the file and the failed ones move to the bottom; the updated order is
/// saved back atomically.
pub fn web_search(
    query: &str,
    max_results: usize,
    list_path: &Path,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let query = html_text::collapse_whitespace(query);
    if query.is_empty() {
        return Err("Search query is empty.".to_string());
    }
    let max_results = max_results.clamp(1, MAX_SEARCH_RESULTS);
    let instances = load_searxng_instances(list_path);
    let mut failed: Vec<(String, String)> = Vec::new();
    for base in &instances {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err("Cancelled by the user.".to_string());
        }
        let url = format!("{base}/search?q={}", util::url_encode(&query));
        let outcome = fetch_bytes(
            &url,
            "text/html,application/xhtml+xml",
            MAX_SEARCH_BYTES,
            SEARCH_TIMEOUT,
            cancel,
        )
        .and_then(|(status, bytes)| {
            if !(200..300).contains(&status) {
                return Err(format!("HTTP {status}"));
            }
            let html = decode_body(&bytes);
            parse_searxng_page(&html, base).ok_or_else(|| {
                "the response wasn't a search results page (block or bot-check page)".to_string()
            })
        });
        match outcome {
            Ok(hits) => {
                let mut order = vec![base.clone()];
                for instance in &instances {
                    if instance != base && !failed.iter().any(|(name, _)| name == instance) {
                        order.push(instance.clone());
                    }
                }
                for (name, _) in &failed {
                    order.push(name.clone());
                }
                if order != instances {
                    let _ = save_searxng_instances(list_path, &order);
                }
                return Ok(format_search_results(&query, base, &hits, max_results));
            }
            Err(reason) => failed.push((base.clone(), reason)),
        }
    }
    let details = failed
        .iter()
        .map(|(name, reason)| format!("{name}: {reason}"))
        .collect::<Vec<_>>()
        .join("; ");
    Err(format!(
        "Web search failed on every SearXNG instance ({details})."
    ))
}

// ---------------------------------------------------------------------------
// read_web_page
// ---------------------------------------------------------------------------

pub(super) fn looks_like_pdf(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    head.windows(5).any(|window| window == b"%PDF-")
}

fn looks_like_html(body: &str) -> bool {
    let head: String = body
        .chars()
        .take(2048)
        .collect::<String>()
        .to_ascii_lowercase();
    head.contains("<!doctype html")
        || head.contains("<html")
        || head.contains("<head")
        || head.contains("<body")
        || head.contains("<article")
        || head.contains("<div")
        || head.contains("<p ")
        || head.contains("<p>")
}

/// Download a web page and return its readable text with structure
/// (headings, lists, links, image URLs). PDF URLs are reported so the model
/// can use `open_web_pdf` instead.
pub fn read_web_page(url: &str, cancel: Option<&CancelToken>) -> Result<String, String> {
    let url = normalize_http_url(url)?;
    let (status, bytes) = fetch_bytes(
        &url,
        "text/html,application/xhtml+xml,application/xml;q=0.9,text/plain;q=0.8,*/*;q=0.5",
        MAX_PAGE_BYTES,
        PAGE_TIMEOUT,
        cancel,
    )
    .map_err(|error| {
        if error == "Cancelled by the user." {
            error
        } else {
            format!("Couldn't load the page: {error}.")
        }
    })?;
    if !(200..300).contains(&status) {
        return Err(format!("The page returned HTTP {status}."));
    }
    if bytes.is_empty() {
        return Err("The page returned no data.".to_string());
    }
    if looks_like_pdf(&bytes) {
        return Ok(format!(
            "The URL points to a PDF file ({:.1} MB). Call open_web_pdf with this URL to read it.",
            bytes.len() as f64 / 1_048_576.0
        ));
    }
    if bytes.iter().take(1024).any(|&byte| byte == 0) {
        return Err("The URL didn't return a readable web page or text file.".to_string());
    }
    let body = decode_body(&bytes);
    if !looks_like_html(&body) {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return Err("The page returned no text.".to_string());
        }
        let (text, truncated) = cap_chars(trimmed, MAX_PAGE_TEXT_CHARS);
        return Ok(format!(
            "URL: {url}\nPlain text ({} bytes):\n\n{text}{}",
            bytes.len(),
            if truncated {
                "\n\n[text truncated]"
            } else {
                ""
            }
        ));
    }
    let page = html_text::html_to_text(&body, &url);
    let mut out = String::new();
    out.push_str(&format!("URL: {url}\n"));
    if let Some(title) = page.title.as_deref() {
        out.push_str(&format!("Title: {title}\n"));
    }
    if page.text.chars().count() < 40 && body.len() > 400 {
        let (raw, truncated) = cap_chars(body.trim(), MAX_RAW_FALLBACK_CHARS);
        out.push_str(&format!(
            "\nThis page has almost no readable text without JavaScript. Raw HTML{}:\n```html\n{raw}\n```",
            if truncated { " (first 6,000 characters)" } else { "" }
        ));
        return Ok(out);
    }
    let (text, truncated) = cap_chars(&page.text, MAX_PAGE_TEXT_CHARS);
    out.push('\n');
    out.push_str(&text);
    if truncated {
        out.push_str("\n\n[page text truncated]");
    }
    if !page.images.is_empty() {
        out.push_str(
            "\n\nImages on this page (pass a direct image URL to show_web_image to display one):\n",
        );
        for image in page.images.iter().take(12) {
            out.push_str(&format!("- {image}\n"));
        }
    }
    Ok(out.trim_end().to_string())
}

// ---------------------------------------------------------------------------
// lookup_reference: Wikipedia, arXiv, Crossref
// ---------------------------------------------------------------------------

/// Base endpoints for the reference lookups; tests point these at loopback
/// mock servers.
#[derive(Clone, Debug)]
pub struct ReferenceEndpoints {
    /// Wikipedia base, e.g. `https://en.wikipedia.org` (no trailing slash).
    pub wikipedia_base: String,
    /// arXiv API endpoint, e.g. `https://export.arxiv.org/api/query`.
    pub arxiv_api: String,
    /// Crossref works endpoint, e.g. `https://api.crossref.org/works`.
    pub crossref_api: String,
}

impl Default for ReferenceEndpoints {
    fn default() -> Self {
        Self {
            wikipedia_base: "https://en.wikipedia.org".to_string(),
            arxiv_api: "https://export.arxiv.org/api/query".to_string(),
            crossref_api: "https://api.crossref.org/works".to_string(),
        }
    }
}

/// Search or read Wikipedia, arXiv or Crossref.
pub fn lookup_reference(
    endpoints: &ReferenceEndpoints,
    source: &str,
    action: &str,
    query: &str,
    max_results: usize,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("The reference query is empty.".to_string());
    }
    let max_results = max_results.clamp(1, MAX_SEARCH_RESULTS);
    let source = source.trim().to_ascii_lowercase();
    let action = action.trim().to_ascii_lowercase();
    match (source.as_str(), action.as_str()) {
        ("wikipedia", "search") => wikipedia_search(endpoints, query, max_results, cancel),
        ("wikipedia", "read") => wikipedia_read(endpoints, query, cancel),
        ("arxiv", "search") => arxiv_search(endpoints, query, max_results, cancel),
        ("arxiv", "read") => arxiv_read(endpoints, query, cancel),
        ("crossref", "search") => crossref_search(endpoints, query, max_results, cancel),
        ("crossref", "read") => crossref_read(endpoints, query, cancel),
        (source, "search" | "read") => Err(format!(
            "Unknown reference source \"{source}\". Use wikipedia, arxiv or crossref."
        )),
        (_, action) => Err(format!(
            "Unknown reference action \"{action}\". Use search or read."
        )),
    }
}

fn wikipedia_page_url(base: &str, title: &str) -> String {
    format!(
        "{}/wiki/{}",
        base.trim_end_matches('/'),
        util::url_encode(&title.trim().replace(' ', "_"))
    )
}

fn wikipedia_title_from_query(query: &str) -> String {
    let query = query.trim();
    if let Some(position) = query.find("/wiki/") {
        let tail = &query[position + "/wiki/".len()..];
        let tail = tail.split(['?', '#']).next().unwrap_or(tail);
        if let Ok(decoded) = util::percent_decode(tail) {
            return decoded.replace('_', " ").trim().to_string();
        }
    }
    query.replace('_', " ")
}

fn wikipedia_search(
    endpoints: &ReferenceEndpoints,
    query: &str,
    max_results: usize,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let base = endpoints.wikipedia_base.trim_end_matches('/');
    let url = format!(
        "{base}/w/api.php?action=query&list=search&srsearch={}&srlimit={max_results}&srnamespace=0&format=json",
        util::url_encode(query)
    );
    let json =
        fetch_json(&url, cancel).map_err(|error| format!("Wikipedia search failed ({error})."))?;
    if let Some(info) = json.pointer("/error/info").and_then(Value::as_str) {
        return Err(format!("Wikipedia: {info}"));
    }
    let items = json
        .pointer("/query/search")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        return Ok(format!("No Wikipedia articles found for \"{query}\"."));
    }
    let mut out = format!("Wikipedia search results for \"{query}\":\n");
    for (index, item) in items.iter().take(max_results).enumerate() {
        let title = item["title"].as_str().unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let snippet = html_text::collapse_whitespace(&html_text::strip_tags(
            item["snippet"].as_str().unwrap_or(""),
        ));
        let (snippet, truncated) = cap_chars(&snippet, 240);
        out.push_str(&format!(
            "\n{}. {}\n   {}\n",
            index + 1,
            title,
            wikipedia_page_url(base, title)
        ));
        if !snippet.is_empty() {
            out.push_str(&format!(
                "   {snippet}{}\n",
                if truncated { "..." } else { "" }
            ));
        }
    }
    Ok(out.trim_end().to_string())
}

fn wikipedia_read(
    endpoints: &ReferenceEndpoints,
    query: &str,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let base = endpoints.wikipedia_base.trim_end_matches('/');
    let title = wikipedia_title_from_query(query);
    if title.is_empty() {
        return Err("The Wikipedia article title is missing.".to_string());
    }
    let title_param = title.replace(' ', "_");
    let rest_url = format!(
        "{base}/api/rest_v1/page/html/{}",
        util::url_encode(&title_param)
    );
    let mut rest_failure = String::new();
    let mut from_rest = false;
    let mut display_title = title.clone();
    let mut html = match fetch_bytes(
        &rest_url,
        "text/html; charset=utf-8",
        MAX_API_BYTES,
        API_TIMEOUT,
        cancel,
    ) {
        Ok((status, bytes)) if (200..300).contains(&status) && !bytes.is_empty() => {
            from_rest = true;
            decode_body(&bytes)
        }
        Ok((status, _)) => {
            rest_failure = format!("HTTP {status}");
            String::new()
        }
        Err(error) => {
            if error == "Cancelled by the user." {
                return Err(error);
            }
            rest_failure = error;
            String::new()
        }
    };
    if html.is_empty() {
        // The REST API is rate-limited more aggressively than the Action API;
        // fall back to action=parse for the rendered article HTML.
        let parse_url = format!(
            "{base}/w/api.php?action=parse&page={}&prop=text&format=json&formatversion=2&disableeditsection=1&redirects=1",
            util::url_encode(&title_param)
        );
        let json = fetch_json(&parse_url, cancel).map_err(|error| {
            format!("Couldn't read the Wikipedia article \"{title}\" ({rest_failure}; fallback: {error}).")
        })?;
        if let Some(info) = json.pointer("/error/info").and_then(Value::as_str) {
            return Err(format!("Wikipedia: {info}"));
        }
        if let Some(resolved_title) = json.pointer("/parse/title").and_then(Value::as_str) {
            display_title = resolved_title.to_string();
        }
        html = json
            .pointer("/parse/text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if html.trim().is_empty() {
            return Err(format!(
                "Wikipedia returned no article text for \"{title}\"."
            ));
        }
    }
    let page = html_text::html_to_text(&html, &format!("{base}/wiki/"));
    if from_rest && let Some(page_title) = page.title.as_deref() {
        let cleaned = page_title.trim();
        let cleaned = cleaned
            .strip_suffix(" - Wikipedia")
            .unwrap_or(cleaned)
            .trim();
        if !cleaned.is_empty() {
            display_title = cleaned.to_string();
        }
    }
    let text = page.text.trim();
    if text.is_empty() {
        return Err(format!(
            "The Wikipedia article \"{title}\" has no readable text."
        ));
    }
    let (text, truncated) = cap_chars(text, MAX_REFERENCE_CHARS);
    Ok(format!(
        "Wikipedia article: {display_title}\nURL: {}\n\n{text}{}",
        wikipedia_page_url(base, &display_title),
        if truncated {
            "\n\n[article truncated]"
        } else {
            ""
        }
    ))
}

// --- arXiv ------------------------------------------------------------------

/// Collect inner slices of `<tag ...>...</tag>` blocks (e.g. `<entry>`).
fn xml_blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let lower = xml.to_ascii_lowercase();
    let open_prefix = format!("<{}", tag.to_ascii_lowercase());
    let close = format!("</{}>", tag.to_ascii_lowercase());
    let mut out = Vec::new();
    let mut position = 0usize;
    while let Some(relative) = lower[position..].find(&open_prefix) {
        let start = position + relative;
        let after = lower.as_bytes().get(start + open_prefix.len()).copied();
        let open_end = match lower[start..].find('>') {
            Some(offset) => start + offset + 1,
            None => break,
        };
        if !matches!(after, Some(byte) if byte.is_ascii_whitespace() || byte == b'>') {
            position = start + open_prefix.len();
            continue;
        }
        let Some(close_relative) = lower[open_end..].find(&close) else {
            break;
        };
        out.push(&xml[open_end..open_end + close_relative]);
        position = open_end + close_relative + close.len();
    }
    out
}

fn xml_tag_text(block: &str, tag: &str) -> Option<String> {
    xml_blocks(block, tag).into_iter().next().map(|inner| {
        html_text::collapse_whitespace(&html_text::decode_entities(&html_text::strip_tags(inner)))
    })
}

fn xml_open_tag_attr(xml: &str, tag: &str, attr: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let prefix = format!("<{}", tag.to_ascii_lowercase());
    let mut position = 0usize;
    while let Some(relative) = lower[position..].find(&prefix) {
        let start = position + relative;
        let after = lower.as_bytes().get(start + prefix.len()).copied();
        let Some(open_relative) = lower[start..].find('>') else {
            break;
        };
        let open_end = start + open_relative;
        if matches!(after, Some(byte) if byte.is_ascii_whitespace() || byte == b'>')
            && let Some(value) = tag_attr(&xml[start..=open_end], attr)
        {
            return Some(value);
        }
        position = open_end + 1;
    }
    None
}

struct ArxivEntry {
    title: String,
    id: String,
    abs_url: String,
    pdf_url: Option<String>,
    authors: Vec<String>,
    published: String,
    primary_category: Option<String>,
    summary: String,
}

fn parse_arxiv_entry(entry: &str) -> Option<ArxivEntry> {
    let title = xml_tag_text(entry, "title")?;
    let id_field = xml_tag_text(entry, "id")?;
    let id = id_field
        .rsplit("/abs/")
        .next()
        .unwrap_or(&id_field)
        .trim()
        .to_string();
    let abs_url = format!("https://arxiv.org/abs/{id}");
    let summary = xml_tag_text(entry, "summary").unwrap_or_default();
    let published = xml_tag_text(entry, "published")
        .map(|date| date.chars().take(10).collect())
        .unwrap_or_default();
    let mut pdf_url = None;
    let lower = entry.to_ascii_lowercase();
    let mut position = 0usize;
    while let Some(relative) = lower[position..].find("<link") {
        let start = position + relative;
        let Some(open_relative) = lower[start..].find('>') else {
            break;
        };
        let open_end = start + open_relative;
        let tag = &entry[start..=open_end];
        if tag_attr(tag, "title").is_some_and(|title| title.eq_ignore_ascii_case("pdf"))
            && let Some(href) = tag_attr(tag, "href")
        {
            pdf_url = Some(href.replacen("http://", "https://", 1));
            break;
        }
        position = open_end + 1;
    }
    if pdf_url.is_none() && !id.is_empty() {
        pdf_url = Some(format!("https://arxiv.org/pdf/{id}"));
    }
    let authors: Vec<String> = xml_blocks(entry, "author")
        .into_iter()
        .filter_map(|author| xml_tag_text(author, "name"))
        .filter(|name| !name.is_empty())
        .collect();
    let primary_category = xml_open_tag_attr(entry, "arxiv:primary_category", "term")
        .or_else(|| xml_open_tag_attr(entry, "category", "term"));
    Some(ArxivEntry {
        title,
        id,
        abs_url,
        pdf_url,
        authors,
        published,
        primary_category,
        summary,
    })
}

fn format_authors(authors: &[String], max: usize) -> String {
    if authors.is_empty() {
        return String::new();
    }
    let mut joined = authors
        .iter()
        .take(max)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if authors.len() > max {
        joined.push_str(&format!(", et al. ({} authors)", authors.len()));
    }
    joined
}

fn arxiv_error(entry: &ArxivEntry) -> Option<String> {
    if entry.abs_url.contains("api/errors") || entry.title.eq_ignore_ascii_case("error") {
        Some(entry.summary.clone())
    } else {
        None
    }
}

fn arxiv_search(
    endpoints: &ReferenceEndpoints,
    query: &str,
    max_results: usize,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let search_query = if query.contains(':')
        || query.contains(" AND ")
        || query.contains(" OR ")
        || query.contains(" ANDNOT ")
    {
        query.to_string()
    } else {
        format!("all:{query}")
    };
    let url = format!(
        "{}?search_query={}&start=0&max_results={max_results}",
        endpoints.arxiv_api,
        util::url_encode(&search_query)
    );
    let (status, bytes) = fetch_bytes(
        &url,
        "application/atom+xml,application/xml;q=0.9,*/*;q=0.5",
        MAX_API_BYTES,
        API_TIMEOUT,
        cancel,
    )
    .map_err(|error| format!("arXiv search failed ({error})."))?;
    if !(200..300).contains(&status) {
        return Err(format!("arXiv search failed (HTTP {status})."));
    }
    let feed = decode_body(&bytes);
    let entries: Vec<ArxivEntry> = xml_blocks(&feed, "entry")
        .into_iter()
        .filter_map(parse_arxiv_entry)
        .collect();
    if entries.is_empty() {
        return Ok(format!("No arXiv papers found for \"{query}\"."));
    }
    let mut out = format!("arXiv search results for \"{query}\":\n");
    let mut shown = 0usize;
    for entry in &entries {
        if let Some(message) = arxiv_error(entry) {
            return Err(format!("arXiv: {message}"));
        }
        if shown >= max_results {
            break;
        }
        shown += 1;
        let (summary, truncated) = cap_chars(&entry.summary, 500);
        out.push_str(&format!("\n{shown}. {}\n", entry.title));
        let authors = format_authors(&entry.authors, 5);
        if !authors.is_empty() {
            out.push_str(&format!("   Authors: {authors}\n"));
        }
        let category = entry
            .primary_category
            .as_deref()
            .map(|category| format!(" · {category}"))
            .unwrap_or_default();
        out.push_str(&format!(
            "   arXiv: {} · {}{}\n",
            entry.id, entry.published, category
        ));
        out.push_str(&format!("   Abs: {}\n", entry.abs_url));
        if let Some(pdf) = &entry.pdf_url {
            out.push_str(&format!("   PDF: {pdf}\n"));
        }
        if !summary.is_empty() {
            out.push_str(&format!(
                "   Abstract: {summary}{}\n",
                if truncated { "..." } else { "" }
            ));
        }
    }
    Ok(out.trim_end().to_string())
}

fn arxiv_id_from_query(query: &str) -> String {
    let trimmed = query.trim();
    for marker in ["/abs/", "/pdf/"] {
        if let Some(position) = trimmed.find(marker) {
            let tail = &trimmed[position + marker.len()..];
            let tail = tail.split(['?', '#']).next().unwrap_or(tail);
            let tail = tail.strip_suffix(".pdf").unwrap_or(tail);
            return tail.trim().trim_end_matches('/').to_string();
        }
    }
    trimmed.trim_end_matches(".pdf").to_string()
}

fn arxiv_read(
    endpoints: &ReferenceEndpoints,
    query: &str,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let id = arxiv_id_from_query(query);
    if id.is_empty() {
        return Err("The arXiv ID is missing.".to_string());
    }
    let url = format!("{}?id_list={}", endpoints.arxiv_api, util::url_encode(&id));
    let (status, bytes) = fetch_bytes(
        &url,
        "application/atom+xml,application/xml;q=0.9,*/*;q=0.5",
        MAX_API_BYTES,
        API_TIMEOUT,
        cancel,
    )
    .map_err(|error| format!("arXiv lookup failed ({error})."))?;
    if !(200..300).contains(&status) {
        return Err(format!("arXiv lookup failed (HTTP {status})."));
    }
    let feed = decode_body(&bytes);
    let Some(entry) = xml_blocks(&feed, "entry")
        .into_iter()
        .filter_map(parse_arxiv_entry)
        .next()
    else {
        return Err(format!("No arXiv paper found for \"{id}\"."));
    };
    if let Some(message) = arxiv_error(&entry) {
        return Err(format!("arXiv: {message}"));
    }
    let (summary, truncated) = cap_chars(&entry.summary, 4_000);
    let mut out = format!("arXiv paper: {}\n", entry.title);
    let authors = format_authors(&entry.authors, 12);
    if !authors.is_empty() {
        out.push_str(&format!("Authors: {authors}\n"));
    }
    let category = entry
        .primary_category
        .as_deref()
        .map(|category| format!(" · {category}"))
        .unwrap_or_default();
    out.push_str(&format!(
        "arXiv: {} · {}{}\n",
        entry.id, entry.published, category
    ));
    out.push_str(&format!("Abstract URL: {}\n", entry.abs_url));
    if let Some(pdf) = &entry.pdf_url {
        out.push_str(&format!("PDF URL: {pdf}\n"));
    }
    out.push_str(&format!(
        "\nAbstract:\n{summary}{}",
        if truncated { "..." } else { "" }
    ));
    Ok(out)
}

// --- Crossref ---------------------------------------------------------------

fn crossref_title(item: &Value) -> String {
    let raw = item["title"]
        .as_array()
        .and_then(|titles| titles.first())
        .and_then(Value::as_str)
        .or_else(|| item["title"].as_str())
        .unwrap_or("");
    html_text::collapse_whitespace(&html_text::strip_tags(raw))
}

fn crossref_container(item: &Value) -> String {
    item["container-title"]
        .as_array()
        .and_then(|titles| titles.first())
        .and_then(Value::as_str)
        .map(|title| html_text::collapse_whitespace(&html_text::strip_tags(title)))
        .unwrap_or_default()
}

fn crossref_year(item: &Value) -> Option<i64> {
    for key in ["issued", "published-print", "published-online", "created"] {
        if let Some(year) = item[key]["date-parts"][0][0].as_i64() {
            return Some(year);
        }
    }
    None
}

fn crossref_authors(item: &Value) -> String {
    let Some(list) = item["author"].as_array() else {
        return String::new();
    };
    let names: Vec<String> = list
        .iter()
        .filter_map(|author| {
            let given = author["given"].as_str().unwrap_or("").trim();
            let family = author["family"].as_str().unwrap_or("").trim();
            let name = match (given.is_empty(), family.is_empty()) {
                (false, false) => format!("{given} {family}"),
                (true, false) => family.to_string(),
                (false, true) => given.to_string(),
                (true, true) => String::new(),
            };
            (!name.is_empty()).then_some(name)
        })
        .collect();
    format_authors(&names, 4)
}

fn crossref_search(
    endpoints: &ReferenceEndpoints,
    query: &str,
    max_results: usize,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let separator = if endpoints.crossref_api.contains('?') {
        '&'
    } else {
        '?'
    };
    let url = format!(
        "{}{separator}query={}&rows={max_results}&select=DOI,title,author,issued,container-title,URL",
        endpoints.crossref_api,
        util::url_encode(query)
    );
    let json =
        fetch_json(&url, cancel).map_err(|error| format!("Crossref search failed ({error})."))?;
    let items = json
        .pointer("/message/items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if items.is_empty() {
        return Ok(format!("No Crossref works found for \"{query}\"."));
    }
    let mut out = format!("Crossref search results for \"{query}\":\n");
    for (index, item) in items.iter().take(max_results).enumerate() {
        let title = crossref_title(item);
        let doi = item["DOI"].as_str().unwrap_or("");
        out.push_str(&format!(
            "\n{}. {}\n",
            index + 1,
            if title.is_empty() {
                "(untitled)"
            } else {
                &title
            }
        ));
        let authors = crossref_authors(item);
        if !authors.is_empty() {
            out.push_str(&format!("   Authors: {authors}\n"));
        }
        let mut meta: Vec<String> = Vec::new();
        if let Some(year) = crossref_year(item) {
            meta.push(year.to_string());
        }
        let container = crossref_container(item);
        if !container.is_empty() {
            meta.push(container);
        }
        if !meta.is_empty() {
            out.push_str(&format!("   {}\n", meta.join(" · ")));
        }
        if !doi.is_empty() {
            out.push_str(&format!("   DOI: {doi} · https://doi.org/{doi}\n"));
        }
    }
    Ok(out.trim_end().to_string())
}

fn normalize_doi(query: &str) -> String {
    let trimmed = query.trim();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
    ] {
        if lower.starts_with(prefix) {
            return trimmed[prefix.len()..].trim().to_string();
        }
    }
    if lower.starts_with("doi:") {
        return trimmed[4..].trim().to_string();
    }
    trimmed.to_string()
}

fn crossref_read(
    endpoints: &ReferenceEndpoints,
    query: &str,
    cancel: Option<&CancelToken>,
) -> Result<String, String> {
    let doi = normalize_doi(query);
    if doi.is_empty() {
        return Err("The DOI is missing.".to_string());
    }
    let url = format!(
        "{}/{}",
        endpoints.crossref_api.trim_end_matches('/'),
        util::url_encode(&doi)
    );
    let json = fetch_json(&url, cancel)
        .map_err(|error| format!("Crossref lookup failed for DOI \"{doi}\" ({error})."))?;
    let item = &json["message"];
    if !item.is_object() {
        return Err(format!("No Crossref record found for DOI \"{doi}\"."));
    }
    let title = crossref_title(item);
    let mut out = format!(
        "Crossref record: {}\n",
        if title.is_empty() {
            "(untitled)"
        } else {
            &title
        }
    );
    let authors = crossref_authors(item);
    if !authors.is_empty() {
        out.push_str(&format!("Authors: {authors}\n"));
    }
    let container = crossref_container(item);
    if !container.is_empty() {
        out.push_str(&format!("Journal: {container}\n"));
    }
    if let Some(year) = crossref_year(item) {
        out.push_str(&format!("Year: {year}\n"));
    }
    let volume = item["volume"].as_str().unwrap_or("");
    let issue = item["issue"].as_str().unwrap_or("");
    let page = item["page"].as_str().unwrap_or("");
    if !volume.is_empty() || !issue.is_empty() || !page.is_empty() {
        let mut parts = Vec::new();
        if !volume.is_empty() {
            parts.push(format!("volume {volume}"));
        }
        if !issue.is_empty() {
            parts.push(format!("issue {issue}"));
        }
        if !page.is_empty() {
            parts.push(format!("pages {page}"));
        }
        out.push_str(&format!("Citation: {}\n", parts.join(", ")));
    }
    if let Some(publisher) = item["publisher"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
    {
        out.push_str(&format!("Publisher: {publisher}\n"));
    }
    out.push_str(&format!("DOI: {doi}\nURL: https://doi.org/{doi}\n"));
    Ok(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    struct MockServer {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start(responses: Vec<(u16, &'static str, String)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
            let address = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let recorded = Arc::clone(&requests);
            let handle = std::thread::spawn(move || {
                for (status, content_type, body) in responses {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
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
                    if let Some(first) = String::from_utf8_lossy(&raw).lines().next() {
                        recorded.lock().unwrap().push(first.to_string());
                    }
                    let reason = match status {
                        200 => "OK",
                        429 => "Too Many Requests",
                        500 => "Internal Server Error",
                        _ => "Status",
                    };
                    let head = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body.as_bytes());
                    let _ = stream.flush();
                }
            });
            Self {
                base: format!("http://{address}"),
                requests,
                handle: Some(handle),
            }
        }

        fn finish(mut self) -> Vec<String> {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
            self.requests.lock().unwrap().clone()
        }
    }

    fn temp_list(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jpdf-web-research-{name}-{}-{}",
            std::process::id(),
            util::now_unix_millis()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("searxng.txt")
    }

    const SEARX_HTML: &str = r#"<!doctype html><html><head><title>photosynthesis - instance</title></head><body>
        <article class="result results_links web-result">
          <h3 class="result__title"><a class="result__a result-link" rel="nofollow" href="https://en.wikipedia.org/wiki/Photosynthesis">Photosynthesis</a></h3>
          <a class="result__url" href="https://en.wikipedia.org/wiki/Photosynthesis">https://en.wikipedia.org/wiki/Photosynthesis</a>
          <p class="result__snippet content">Photosynthesis is a system of biological processes by which plants convert light.</p>
        </article>
        <article class="result results_links web-result">
          <h3 class="result__title"><a class="result__a" href="https://example.org/leaf">Leaf structure &amp; function</a></h3>
          <p class="result__snippet content">A second snippet.</p>
        </article>
    </body></html>"#;

    const CHALLENGE_HTML: &str = "<!doctype html><html><head><title>Verifying your browser…</title></head><body><div id=\"challenge\">Please wait</div></body></html>";

    #[test]
    fn searxng_list_seeds_round_trips_and_skips_junk() {
        let path = temp_list("seed");
        let loaded = load_searxng_instances(&path);
        assert_eq!(loaded, vec!["https://searxng.world".to_string()]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# SearXNG instances"));
        assert!(text.contains("https://searxng.world\n"));

        std::fs::write(
            &path,
            "# comment\n\nhttps://a.example/\nnot a url\nftp://bad.example\nhttps://A.example\nhttps://b.example/searx/\n",
        )
        .unwrap();
        assert_eq!(
            load_searxng_instances(&path),
            vec![
                "https://a.example".to_string(),
                "https://b.example/searx".to_string()
            ]
        );

        let order = vec![
            "https://b.example".to_string(),
            "https://a.example".to_string(),
        ];
        save_searxng_instances(&path, &order).unwrap();
        assert_eq!(load_searxng_instances(&path), order);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn web_search_parses_html_results() {
        let server = MockServer::start(vec![(200, "text/html", SEARX_HTML.to_string())]);
        let path = temp_list("search-basic");
        save_searxng_instances(&path, std::slice::from_ref(&server.base)).unwrap();
        let output = web_search("photosynthesis", 5, &path, None).unwrap();
        assert!(
            output.contains("1. Photosynthesis\n   https://en.wikipedia.org/wiki/Photosynthesis"),
            "{output}"
        );
        assert!(output.contains("convert light."), "{output}");
        assert!(
            output.contains("2. Leaf structure & function\n   https://example.org/leaf"),
            "{output}"
        );
        assert!(output.contains("via 127.0.0.1"), "{output}");
        let requests = server.finish();
        assert!(
            requests[0].starts_with("GET /search?q=photosynthesis "),
            "{requests:?}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn web_search_falls_back_and_moves_success_up_failures_down() {
        let bad = MockServer::start(vec![(500, "text/html", "server error".to_string())]);
        let challenge = MockServer::start(vec![(200, "text/html", CHALLENGE_HTML.to_string())]);
        let good = MockServer::start(vec![
            (200, "text/html", SEARX_HTML.to_string()),
            (200, "text/html", SEARX_HTML.to_string()),
        ]);
        let path = temp_list("search-learning");
        let original = vec![bad.base.clone(), challenge.base.clone(), good.base.clone()];
        save_searxng_instances(&path, &original).unwrap();

        let output = web_search("photosynthesis", 1, &path, None).unwrap();
        assert!(output.contains("1. Photosynthesis"), "{output}");
        assert!(!output.contains("2. Leaf"), "{output}");
        assert!(output.contains("1 more result"), "{output}");
        assert_eq!(
            load_searxng_instances(&path),
            vec![good.base.clone(), bad.base.clone(), challenge.base.clone()]
        );

        // The learned order starts with the working instance: no more requests
        // reach the failed ones.
        let output = web_search("photosynthesis", 2, &path, None).unwrap();
        assert!(output.contains("2. Leaf structure"), "{output}");
        let _ = bad.finish();
        let _ = challenge.finish();
        let requests = good.finish();
        assert_eq!(requests.len(), 2);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn web_search_reports_no_results_and_total_failure() {
        let empty = MockServer::start(vec![(
            200,
            "text/html",
            "<html><body><div class=\"no-results\">No results found.</div></body></html>"
                .to_string(),
        )]);
        let path = temp_list("search-empty");
        save_searxng_instances(&path, std::slice::from_ref(&empty.base)).unwrap();
        let output = web_search("zzzznotarealquery", 5, &path, None).unwrap();
        assert!(output.contains("No results found"), "{output}");
        assert_eq!(load_searxng_instances(&path), vec![empty.base.clone()]);
        let _ = empty.finish();

        let blocked = MockServer::start(vec![(200, "text/html", CHALLENGE_HTML.to_string())]);
        save_searxng_instances(&path, std::slice::from_ref(&blocked.base)).unwrap();
        let error = web_search("photosynthesis", 5, &path, None).unwrap_err();
        assert!(
            error.contains("failed on every SearXNG instance"),
            "{error}"
        );
        assert!(error.contains("wasn't a search results page"), "{error}");
        let _ = blocked.finish();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn read_web_page_returns_readable_text_links_and_images() {
        let body = r#"<!doctype html><html><head><title>Leaf Notes</title></head><body>
            <nav>menu junk</nav>
            <h1>Leaf Notes</h1>
            <p>Plants use <a href="/wiki/Chlorophyll">chlorophyll</a> to absorb light.</p>
            <ul><li>Light</li><li>Water</li></ul>
            <img src="/img/leaf.png">
            <script>track("noise")</script>
        </body></html>"#
            .to_string();
        let server = MockServer::start(vec![(200, "text/html", body)]);
        let output = read_web_page(&format!("{}/leaf", server.base), None).unwrap();
        assert!(output.contains("Title: Leaf Notes"), "{output}");
        assert!(output.contains("# Leaf Notes"), "{output}");
        assert!(
            output.contains(&format!("[chlorophyll]({}/wiki/Chlorophyll)", server.base)),
            "{output}"
        );
        assert!(output.contains("- Light\n- Water"), "{output}");
        assert!(
            output.contains(&format!("- {}/img/leaf.png", server.base)),
            "{output}"
        );
        assert!(!output.contains("menu junk"), "{output}");
        assert!(!output.contains("noise"), "{output}");
        let _ = server.finish();
    }

    #[test]
    fn read_web_page_detects_pdfs_and_rejects_bad_urls() {
        assert!(read_web_page("file:///C:/a.html", None).is_err());
        assert!(read_web_page("", None).is_err());
        let server = MockServer::start(vec![(
            200,
            "application/pdf",
            "%PDF-1.4\nbinary body".to_string(),
        )]);
        let output = read_web_page(&format!("{}/paper.pdf", server.base), None).unwrap();
        assert!(output.contains("Call open_web_pdf"), "{output}");
        let _ = server.finish();

        let missing = MockServer::start(vec![(404, "text/html", "not found".to_string())]);
        let error = read_web_page(&format!("{}/missing", missing.base), None).unwrap_err();
        assert!(error.contains("HTTP 404"), "{error}");
        let _ = missing.finish();
    }

    #[test]
    fn reads_wikipedia_search_and_article_with_tex_math() {
        let search_json = serde_json::json!({
            "query": {
                "search": [
                    {"title": "Quadratic formula", "snippet": "<span class=\"searchmatch\">Quadratic</span> formula &amp; roots"}
                ]
            }
        })
        .to_string();
        let article_html = r#"<html><body><section><h2>Derivation</h2>
            <p>The roots are <math class="mwe-math-element" data-mw='{"name":"math","attrs":{},"body":{"extsrc":"\\textstyle x = \\frac{-b}{2a}"}}'><mrow><mi>x</mi></mrow></math>.</p>
            </section></body></html>"#
            .to_string();
        let server = MockServer::start(vec![
            (200, "application/json", search_json),
            (200, "text/html", article_html),
        ]);
        let endpoints = ReferenceEndpoints {
            wikipedia_base: server.base.clone(),
            arxiv_api: format!("{}/api/query", server.base),
            crossref_api: format!("{}/works", server.base),
        };
        let search = lookup_reference(
            &endpoints,
            "Wikipedia",
            "Search",
            "quadratic formula",
            5,
            None,
        )
        .unwrap();
        assert!(search.contains("1. Quadratic formula"), "{search}");
        assert!(
            search.contains(&format!("{}/wiki/Quadratic_formula", server.base)),
            "{search}"
        );
        assert!(search.contains("Quadratic formula & roots"), "{search}");

        let article = lookup_reference(
            &endpoints,
            "wikipedia",
            "read",
            "Quadratic_formula",
            5,
            None,
        )
        .unwrap();
        assert!(
            article.contains("Wikipedia article: Quadratic_formula")
                || article.contains("Wikipedia article: Quadratic formula"),
            "{article}"
        );
        assert!(article.contains("## Derivation"), "{article}");
        assert!(
            article.contains("$x = \\frac{-b}{2a}$"),
            "math should be restored as TeX: {article}"
        );
        let requests = server.finish();
        assert!(requests[0].contains("list=search"), "{requests:?}");
        assert!(
            requests[0].contains("srsearch=quadratic%20formula"),
            "{requests:?}"
        );
        assert!(
            requests[1].starts_with("GET /api/rest_v1/page/html/Quadratic_formula "),
            "{requests:?}"
        );
    }

    #[test]
    fn wikipedia_read_falls_back_to_action_parse_when_rest_is_limited() {
        let parse_json = serde_json::json!({
            "parse": {
                "title": "Quadratic formula",
                "text": "<div class=\"mw-parser-output\"><p>Fallback text with <b>roots</b>.</p></div>"
            }
        })
        .to_string();
        let server = MockServer::start(vec![
            (429, "text/html", "too many requests".to_string()),
            (200, "application/json", parse_json),
        ]);
        let endpoints = ReferenceEndpoints {
            wikipedia_base: server.base.clone(),
            arxiv_api: format!("{}/api/query", server.base),
            crossref_api: format!("{}/works", server.base),
        };
        let article = lookup_reference(
            &endpoints,
            "wikipedia",
            "read",
            "Quadratic formula",
            5,
            None,
        )
        .unwrap();
        assert!(
            article.contains("Wikipedia article: Quadratic formula"),
            "{article}"
        );
        assert!(article.contains("Fallback text with roots."), "{article}");
        let requests = server.finish();
        assert!(requests[1].contains("action=parse"), "{requests:?}");
        assert!(
            requests[1].contains("page=Quadratic_formula"),
            "{requests:?}"
        );
    }

    #[test]
    fn reads_arxiv_search_and_paper_by_id() {
        let feed = r#"<?xml version="1.0" encoding="UTF-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom" xmlns:arxiv="http://arxiv.org/schemas/atom">
          <entry>
            <id>http://arxiv.org/abs/2301.12345v2</id>
            <published>2023-01-28T00:00:00Z</published>
            <title>Quantum   Entanglement in
              Small Systems</title>
            <summary>We study entanglement &amp; its limits.</summary>
            <author><name>A. Researcher</name></author>
            <author><name>B. Coauthor</name></author>
            <arxiv:primary_category term="quant-ph"/>
            <category term="quant-ph"/>
            <link title="pdf" href="http://arxiv.org/pdf/2301.12345v2" rel="related"/>
          </entry>
        </feed>"#
            .to_string();
        let server = MockServer::start(vec![
            (200, "application/atom+xml", feed.clone()),
            (200, "application/atom+xml", feed),
        ]);
        let endpoints = ReferenceEndpoints {
            wikipedia_base: server.base.clone(),
            arxiv_api: format!("{}/api/query", server.base),
            crossref_api: format!("{}/works", server.base),
        };
        let search = lookup_reference(
            &endpoints,
            "arxiv",
            "search",
            "quantum entanglement",
            3,
            None,
        )
        .unwrap();
        assert!(
            search.contains("1. Quantum Entanglement in Small Systems"),
            "{search}"
        );
        assert!(
            search.contains("Authors: A. Researcher, B. Coauthor"),
            "{search}"
        );
        assert!(
            search.contains("arXiv: 2301.12345v2 · 2023-01-28 · quant-ph"),
            "{search}"
        );
        assert!(
            search.contains("PDF: https://arxiv.org/pdf/2301.12345v2"),
            "{search}"
        );
        assert!(search.contains("entanglement & its limits"), "{search}");

        let paper = lookup_reference(
            &endpoints,
            "arxiv",
            "read",
            "https://arxiv.org/abs/2301.12345",
            3,
            None,
        )
        .unwrap();
        assert!(
            paper.contains("arXiv paper: Quantum Entanglement in Small Systems"),
            "{paper}"
        );
        assert!(
            paper.contains("PDF URL: https://arxiv.org/pdf/2301.12345v2"),
            "{paper}"
        );
        let requests = server.finish();
        assert!(
            requests[0].contains("search_query=all%3Aquantum%20entanglement"),
            "{requests:?}"
        );
        assert!(requests[1].contains("id_list=2301.12345"), "{requests:?}");
    }

    #[test]
    fn arxiv_error_feed_becomes_clear_error() {
        let feed = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><entry>
            <id>http://arxiv.org/api/errors#incorrect_id_format_for_1234</id>
            <title>Error</title><summary>incorrect id format for 1234</summary>
            </entry></feed>"#
            .to_string();
        let server = MockServer::start(vec![(200, "application/atom+xml", feed)]);
        let endpoints = ReferenceEndpoints {
            wikipedia_base: server.base.clone(),
            arxiv_api: format!("{}/api/query", server.base),
            crossref_api: format!("{}/works", server.base),
        };
        let error = lookup_reference(&endpoints, "arxiv", "read", "1234", 3, None).unwrap_err();
        assert!(error.contains("incorrect id format for 1234"), "{error}");
        let _ = server.finish();
    }

    #[test]
    fn searches_and_reads_crossref_works() {
        let search_json = serde_json::json!({
            "status": "ok",
            "message": {"items": [{
                "DOI": "10.1000/xyz",
                "title": ["Quantum <i>entanglement</i> today"],
                "author": [{"given": "Ada", "family": "Lovelace"}, {"family": "Turing"}],
                "issued": {"date-parts": [[2024, 5, 1]]},
                "container-title": ["Journal of Tests"]
            }]}
        })
        .to_string();
        let record_json = serde_json::json!({
            "status": "ok",
            "message": {
                "DOI": "10.1000/xyz",
                "title": ["Quantum entanglement today"],
                "author": [{"given": "Ada", "family": "Lovelace"}],
                "issued": {"date-parts": [[2024]]},
                "container-title": ["Journal of Tests"],
                "volume": "12",
                "issue": "3",
                "page": "100-110",
                "publisher": "Test Press"
            }
        })
        .to_string();
        let server = MockServer::start(vec![
            (200, "application/json", search_json),
            (200, "application/json", record_json),
        ]);
        let endpoints = ReferenceEndpoints {
            wikipedia_base: server.base.clone(),
            arxiv_api: format!("{}/api/query", server.base),
            crossref_api: format!("{}/works", server.base),
        };
        let search = lookup_reference(
            &endpoints,
            "crossref",
            "search",
            "quantum entanglement",
            5,
            None,
        )
        .unwrap();
        assert!(search.contains("1. Quantum entanglement today"), "{search}");
        assert!(search.contains("Authors: Ada Lovelace, Turing"), "{search}");
        assert!(search.contains("2024 · Journal of Tests"), "{search}");
        assert!(
            search.contains("DOI: 10.1000/xyz · https://doi.org/10.1000/xyz"),
            "{search}"
        );

        let record = lookup_reference(
            &endpoints,
            "crossref",
            "read",
            "https://doi.org/10.1000/xyz",
            5,
            None,
        )
        .unwrap();
        assert!(
            record.contains("Crossref record: Quantum entanglement today"),
            "{record}"
        );
        assert!(record.contains("Journal: Journal of Tests"), "{record}");
        assert!(
            record.contains("Citation: volume 12, issue 3, pages 100-110"),
            "{record}"
        );
        assert!(record.contains("Publisher: Test Press"), "{record}");
        let requests = server.finish();
        assert!(requests[0].contains("/works?query="), "{requests:?}");
        assert!(
            requests[1].starts_with("GET /works/10.1000%2Fxyz "),
            "{requests:?}"
        );
    }

    #[test]
    fn lookup_reference_rejects_unknown_source_and_action() {
        let endpoints = ReferenceEndpoints::default();
        assert!(lookup_reference(&endpoints, "britannica", "search", "x", 3, None).is_err());
        assert!(lookup_reference(&endpoints, "wikipedia", "browse", "x", 3, None).is_err());
        assert!(lookup_reference(&endpoints, "wikipedia", "search", "   ", 3, None).is_err());
    }
}
