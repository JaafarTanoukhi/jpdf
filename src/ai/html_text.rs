//! Small in-tree HTML → readable text converter for the AI web tools.
//!
//! Keeps the useful structure of a page (headings, paragraphs, lists, links,
//! tables, code blocks, image URLs) while dropping scripts, styles, page chrome
//! and hidden elements. MediaWiki/Parsoid `<math>` elements are replaced by
//! the original TeX carried in their `data-mw` attribute (falling back to a
//! MathML `application/x-tex` annotation), so formulas reach the model as
//! `$...$` / `$$...$$` instead of MathML trees.

use std::borrow::Cow;
use std::collections::HashSet;

/// Readable result of converting one HTML document.
#[derive(Debug, Default)]
pub struct HtmlPage {
    pub title: Option<String>,
    pub text: String,
    /// Absolute http(s) image URLs found on the page, in document order.
    pub images: Vec<String>,
}

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Elements whose whole subtree is page chrome or non-text content.
const SKIP_TAGS: &[&str] = &[
    "script", "style", "svg", "noscript", "template", "nav", "footer", "dialog", "canvas",
    "iframe", "head", "select", "textarea",
];

/// Elements whose content is raw text: never tokenize tags inside them.
const RAW_SKIP_TAGS: &[&str] = &["script", "style"];

/// Class tokens whose subtrees are skipped (MediaWiki chrome, hidden widgets).
const SKIP_CLASSES: &[&str] = &[
    "navbox",
    "vertical-navbox",
    "mw-editsection",
    "mw-references-wrap",
    "reflist",
    "noprint",
    "mw-jump-link",
    "mw-indicators",
    "printfooter",
    "catlinks",
    "reference",
    // MediaWiki Vector 2022 chrome that wraps the article body.
    "mw-portlet",
    "vector-dropdown",
    "vector-header",
    "vector-header-container",
    "vector-page-tools",
    "vector-column-start",
    "vector-column-end",
    "vector-toc",
    "vector-sitenotice-container",
];

const MAX_IMAGES: usize = 40;

#[derive(Debug, Clone)]
struct Tag {
    name: String,
    attrs: Vec<(String, String)>,
    self_closing: bool,
    /// Index just past the closing `>`.
    end: usize,
}

impl Tag {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

struct SkipFrame {
    tag: String,
    depth: usize,
}

struct LinkBuf {
    text: String,
    pending_space: bool,
    url: String,
}

struct Converter {
    base_url: String,
    out: String,
    pending_space: bool,
    skip: Vec<SkipFrame>,
    in_pre: bool,
    pre_buf: String,
    link: Option<LinkBuf>,
    row_has_cell: bool,
    images: Vec<String>,
    seen_images: HashSet<String>,
}

/// Convert an HTML document to readable text with headings (`#`), list items
/// (`- `), Markdown links, pipe-separated table rows, fenced code blocks,
/// `$...$` / `$$...$$` math and a list of absolute image URLs.
pub fn html_to_text(html: &str, base_url: &str) -> HtmlPage {
    let title = extract_title(html);
    // When a page marks its main content with <main> and it holds real text,
    // ignore site chrome (headers, sidebars, language lists) around it.
    let content = main_content(html).unwrap_or(html);
    let mut conv = Converter {
        base_url: base_url.to_string(),
        out: String::new(),
        pending_space: false,
        skip: Vec::new(),
        in_pre: false,
        pre_buf: String::new(),
        link: None,
        row_has_cell: false,
        images: Vec::new(),
        seen_images: HashSet::new(),
    };
    let bytes = content.as_bytes();
    let len = content.len();
    let mut i = 0usize;
    while i < len {
        if bytes[i] != b'<' {
            let next = content[i..].find('<').map(|p| i + p).unwrap_or(len);
            conv.text(&content[i..next]);
            i = next;
            continue;
        }
        let rest = &content[i..];
        if rest.starts_with("<!--") {
            i = content[i + 4..]
                .find("-->")
                .map(|p| i + 4 + p + 3)
                .unwrap_or(len);
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            i = content[i..].find('>').map(|p| i + p + 1).unwrap_or(len);
            continue;
        }
        if rest.starts_with("</") {
            let Some((name, end)) = parse_close_tag(content, i) else {
                conv.text("<");
                i += 1;
                continue;
            };
            conv.end_tag(&name);
            i = end;
            continue;
        }
        let Some(tag) = parse_open_tag(content, i) else {
            conv.text("<");
            i += 1;
            continue;
        };
        if RAW_SKIP_TAGS.contains(&tag.name.as_str()) {
            // Raw text elements may contain `<` in scripts/styles; jump to
            // the matching close tag instead of tokenizing their content.
            if tag.self_closing {
                i = tag.end;
                continue;
            }
            let close_needle = format!("</{}", tag.name);
            i = match find_ci(content, &close_needle, tag.end) {
                Some(pos) => content[pos..].find('>').map(|p| pos + p + 1).unwrap_or(len),
                None => len,
            };
            continue;
        }
        if tag.name == "math" {
            // Skip the MathML subtree in one lookahead; it is only needed for
            // the annotation fallback when no data-mw TeX exists.
            let close = find_ci(content, "</math", tag.end);
            let inner_end = close.unwrap_or(len);
            if !tag.self_closing {
                conv.math(&tag, &content[tag.end..inner_end]);
            }
            i = match close {
                Some(pos) => content[pos..].find('>').map(|p| pos + p + 1).unwrap_or(len),
                None => len,
            };
            continue;
        }
        conv.start_tag(&tag);
        i = tag.end;
    }
    HtmlPage {
        title,
        text: conv.finish(),
        images: conv.images,
    }
}

/// Inner HTML of the first `<main>` element that contains a meaningful amount
/// of text (at least 200 chars after stripping tags).
fn main_content(html: &str) -> Option<&str> {
    let mut position = 0usize;
    while let Some(start) = find_ci(html, "<main", position) {
        let after = html.as_bytes().get(start + 5).copied();
        let Some(open_relative) = html[start..].find('>') else {
            break;
        };
        let open_end = start + open_relative + 1;
        if !matches!(after, Some(byte) if byte.is_ascii_whitespace() || byte == b'>') {
            position = start + 5;
            continue;
        }
        let Some(close) = find_ci(html, "</main>", open_end) else {
            break;
        };
        let inner = &html[open_end..close];
        if strip_tags(inner).chars().count() >= 200 {
            return Some(inner);
        }
        position = close + "</main>".len();
    }
    None
}

/// Strip tags, decode entities and collapse whitespace in a short fragment
/// (search-result snippets, anchor text, titles).
pub fn strip_tags(fragment: &str) -> String {
    let bytes = fragment.as_bytes();
    let mut out = String::new();
    let mut pending = false;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if fragment[i..].starts_with("<!--") {
                i = fragment[i + 4..]
                    .find("-->")
                    .map(|p| i + 4 + p + 3)
                    .unwrap_or(bytes.len());
                continue;
            }
            let tag_start = matches!(
                bytes.get(i + 1),
                Some(byte) if byte.is_ascii_alphabetic() || *byte == b'/' || *byte == b'!'
            );
            if tag_start {
                match fragment[i..].find('>') {
                    Some(p) => {
                        i += p + 1;
                        continue;
                    }
                    None => break,
                }
            }
        }
        // A bare `<` that doesn't open a tag is literal text; include it.
        let search_from = if bytes[i] == b'<' { i + 1 } else { i };
        let next = fragment[search_from..]
            .find('<')
            .map(|p| search_from + p)
            .unwrap_or(bytes.len());
        let chunk = &fragment[i..next];
        if chunk.contains('&') {
            let decoded = decode_entities(chunk);
            push_collapsed_into(&mut out, &mut pending, &decoded);
        } else {
            push_collapsed_into(&mut out, &mut pending, chunk);
        }
        i = next;
    }
    out.trim().to_string()
}

/// Collapse every whitespace run to a single space and trim the ends.
pub fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out
}

fn extract_title(html: &str) -> Option<String> {
    let start = find_ci(html, "<title", 0)?;
    let open_end = html[start..].find('>').map(|p| start + p + 1)?;
    let end = find_ci(html, "</title", open_end).unwrap_or(html.len());
    let raw = html.get(open_end..end.max(open_end))?;
    let title = collapse_whitespace(&decode_entities(raw));
    let title: String = title.chars().take(300).collect();
    if title.is_empty() { None } else { Some(title) }
}

/// Block-level tags that implicitly close an unclosed `<a>`.
fn breaks_link_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "main"
            | "header"
            | "aside"
            | "ul"
            | "ol"
            | "blockquote"
            | "table"
            | "dl"
            | "figure"
            | "figcaption"
            | "details"
            | "summary"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "dt"
            | "dd"
            | "tr"
            | "pre"
    )
}

impl Converter {
    fn text(&mut self, raw: &str) {
        let decoded = if raw.contains('&') {
            Cow::Owned(decode_entities(raw))
        } else {
            Cow::Borrowed(raw)
        };
        if self.in_pre {
            self.pre_buf.push_str(&decoded);
            return;
        }
        if !self.skip.is_empty() {
            return;
        }
        if let Some(link) = self.link.as_mut() {
            push_collapsed_into(&mut link.text, &mut link.pending_space, &decoded);
        } else {
            push_collapsed_into(&mut self.out, &mut self.pending_space, &decoded);
        }
    }

    fn block(&mut self) {
        if self.link.is_some() {
            return;
        }
        self.pending_space = false;
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        if self.out.is_empty() {
            return;
        }
        if !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        if !self.out.ends_with("\n\n") {
            self.out.push('\n');
        }
    }

    fn line_break(&mut self) {
        if self.link.is_some() {
            return;
        }
        self.pending_space = false;
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        if self.out.is_empty() {
            return;
        }
        if !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    fn push_marker(&mut self, marker: &str) {
        self.pending_space = false;
        self.out.push_str(marker);
    }

    fn push_literal(&mut self, literal: &str) {
        if let Some(link) = self.link.as_mut() {
            push_collapsed_into(&mut link.text, &mut link.pending_space, literal);
            return;
        }
        if self.pending_space {
            if !self.out.is_empty() && !self.out.ends_with('\n') && !self.out.ends_with(' ') {
                self.out.push(' ');
            }
            self.pending_space = false;
        }
        self.out.push_str(literal);
    }

    fn start_tag(&mut self, tag: &Tag) {
        let name = tag.name.as_str();
        if self.in_pre {
            if name == "br" {
                self.pre_buf.push('\n');
            }
            return;
        }
        if self.link.is_some() && breaks_link_block(name) {
            self.finish_link();
        }
        let void = tag.self_closing || VOID_TAGS.contains(&name);
        if let Some(frame) = self.skip.last_mut() {
            if name == frame.tag && !void {
                frame.depth += 1;
            }
            return;
        }
        if !void && (SKIP_TAGS.contains(&name) || is_hidden(tag) || has_skip_class(tag)) {
            self.skip.push(SkipFrame {
                tag: name.to_string(),
                depth: 1,
            });
            return;
        }
        match name {
            "br" => self.line_break(),
            "p" | "div" | "section" | "article" | "main" | "header" | "aside" | "ul" | "ol"
            | "blockquote" | "table" | "dl" | "figure" | "figcaption" | "details" | "summary" => {
                self.block()
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.block();
                let level = (name.as_bytes()[1] - b'0') as usize;
                self.out.push_str(&"#".repeat(level));
                self.out.push(' ');
                self.pending_space = false;
            }
            "li" => {
                self.line_break();
                self.push_marker("- ");
            }
            "dt" | "dd" => self.line_break(),
            "tr" => {
                self.line_break();
                self.row_has_cell = false;
            }
            "td" | "th" => {
                if self.row_has_cell {
                    self.pending_space = false;
                    self.out.push_str(" | ");
                } else {
                    self.row_has_cell = true;
                }
            }
            "a" => {
                if !void
                    && self.link.is_none()
                    && let Some(href) = tag.attr("href")
                    && let Some(url) = resolve_url(&self.base_url, href)
                {
                    self.link = Some(LinkBuf {
                        text: String::new(),
                        pending_space: false,
                        url,
                    });
                }
            }
            "img" => {
                if let Some(src) = tag.attr("src").or_else(|| tag.attr("data-src"))
                    && let Some(url) = resolve_url(&self.base_url, src)
                    && self.images.len() < MAX_IMAGES
                    && self.seen_images.insert(url.clone())
                {
                    self.images.push(url);
                }
            }
            "pre" => {
                self.block();
                self.in_pre = true;
                self.pre_buf.clear();
            }
            _ => {}
        }
    }

    fn end_tag(&mut self, name: &str) {
        if self.in_pre {
            if name == "pre" {
                self.finish_pre();
            }
            return;
        }
        if let Some(frame) = self.skip.last_mut() {
            if name == frame.tag {
                frame.depth = frame.depth.saturating_sub(1);
                if frame.depth == 0 {
                    self.skip.pop();
                }
            }
            return;
        }
        if self.link.is_some() && breaks_link_block(name) {
            self.finish_link();
        }
        match name {
            "p" | "div" | "section" | "article" | "main" | "header" | "aside" | "ul" | "ol"
            | "blockquote" | "table" | "dl" | "figure" | "figcaption" | "details" | "summary"
            | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.block(),
            "li" | "tr" | "dt" | "dd" => self.line_break(),
            "a" => self.finish_link(),
            "pre" => self.finish_pre(),
            _ => {}
        }
    }

    fn finish_link(&mut self) {
        let Some(link) = self.link.take() else {
            return;
        };
        let text = link.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.pending_space && !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push(' ');
        }
        self.pending_space = link.pending_space;
        if text == link.url {
            self.out.push_str(&link.url);
        } else {
            self.out.push('[');
            self.out.push_str(&text);
            self.out.push_str("](");
            self.out.push_str(&link.url);
            self.out.push(')');
        }
    }

    fn finish_pre(&mut self) {
        self.in_pre = false;
        let content = self.pre_buf.trim_matches('\n').to_string();
        self.pre_buf.clear();
        if content.trim().is_empty() {
            return;
        }
        self.block();
        self.pending_space = false;
        self.out.push_str("```\n");
        self.out.push_str(&content);
        if !content.ends_with('\n') {
            self.out.push('\n');
        }
        self.out.push_str("```\n\n");
    }

    fn math(&mut self, tag: &Tag, inner: &str) {
        if self.in_pre || !self.skip.is_empty() {
            return;
        }
        let Some((tex, display)) = math_tex(tag, inner) else {
            return;
        };
        if display && self.link.is_none() {
            self.block();
            self.pending_space = false;
            self.out.push_str("$$\n");
            self.out.push_str(&tex);
            self.out.push_str("\n$$\n");
            self.block();
        } else {
            self.push_literal(&format!("${tex}$"));
        }
    }

    fn finish(&mut self) -> String {
        // Emit any link the page never closed so its text isn't dropped.
        self.finish_link();
        let mut lines: Vec<String> = Vec::new();
        let mut in_fence = false;
        for line in self.out.lines() {
            let line = line.trim_end();
            if line.trim_start().starts_with("```") {
                in_fence = !in_fence;
                lines.push(line.to_string());
                continue;
            }
            if in_fence {
                lines.push(line.to_string());
                continue;
            }
            let trimmed = line.trim();
            if !trimmed.is_empty() && trimmed.chars().all(|ch| ch == '#') {
                continue;
            }
            if line.is_empty() {
                if lines.last().is_some_and(|last| !last.is_empty()) {
                    lines.push(String::new());
                }
            } else {
                lines.push(line.trim_start().to_string());
            }
        }
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        lines.join("\n")
    }
}

fn push_collapsed_into(out: &mut String, pending_space: &mut bool, text: &str) {
    for ch in text.chars() {
        if ch.is_whitespace() {
            *pending_space = true;
            continue;
        }
        if *pending_space {
            if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                out.push(' ');
            }
            *pending_space = false;
        }
        out.push(ch);
    }
}

fn is_hidden(tag: &Tag) -> bool {
    tag.attrs.iter().any(|(name, value)| match name.as_str() {
        "hidden" => true,
        "aria-hidden" => value.trim().eq_ignore_ascii_case("true"),
        "style" => {
            let compact: String = value
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect::<String>()
                .to_ascii_lowercase();
            compact.contains("display:none") || compact.contains("visibility:hidden")
        }
        _ => false,
    })
}

fn has_skip_class(tag: &Tag) -> bool {
    tag.attr("class").is_some_and(|class| {
        class
            .split_whitespace()
            .any(|token| SKIP_CLASSES.contains(&token))
    })
}

fn math_tex(tag: &Tag, inner: &str) -> Option<(String, bool)> {
    let mut display = tag.attr("display") == Some("block")
        || tag.attr("class").is_some_and(|class| {
            class
                .split_whitespace()
                .any(|token| token == "mwe-math-element-block")
        });
    if let Some(data_mw) = tag.attr("data-mw")
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(data_mw)
    {
        if value.pointer("/attrs/display").and_then(|v| v.as_str()) == Some("block") {
            display = true;
        }
        if let Some(extsrc) = value.pointer("/body/extsrc").and_then(|v| v.as_str()) {
            let tex = clean_tex(extsrc);
            if !tex.is_empty() {
                return Some((tex, display));
            }
        }
    }
    let lower = inner.to_ascii_lowercase();
    let mut search = 0;
    while let Some(offset) = lower[search..].find("<annotation") {
        let start = search + offset;
        let Some(open_rel) = lower[start..].find('>') else {
            break;
        };
        let open_end = start + open_rel;
        if lower[start..=open_end].contains("application/x-tex") {
            let content_start = open_end + 1;
            let Some(close_rel) = lower[content_start..].find("</annotation") else {
                break;
            };
            let tex = clean_tex(&decode_entities(
                &inner[content_start..content_start + close_rel],
            ));
            if !tex.is_empty() {
                return Some((tex, display));
            }
        }
        search = open_end + 1;
    }
    None
}

/// Trim surrounding whitespace and Wikipedia's `\textstyle` / `\displaystyle`
/// size prefixes, which jpdf's Math renderer doesn't understand.
fn clean_tex(raw: &str) -> String {
    let mut tex = raw.trim();
    loop {
        let stripped = tex
            .strip_prefix("{\\displaystyle ")
            .and_then(|rest| rest.strip_suffix('}'))
            .or_else(|| {
                tex.strip_prefix("{\\textstyle ")
                    .and_then(|rest| rest.strip_suffix('}'))
            })
            .or_else(|| tex.strip_prefix("\\displaystyle"))
            .or_else(|| tex.strip_prefix("\\textstyle"));
        match stripped {
            Some(rest) => tex = rest.trim(),
            None => break,
        }
    }
    tex.to_string()
}

/// Resolve an `href`/`src` against the page URL; only http(s) results are
/// returned (`#fragments`, `javascript:`, `data:` and `mailto:` are skipped).
pub fn resolve_url(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let lower = href.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(href.to_string());
    }
    if lower.starts_with('#')
        || lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:")
        || lower.starts_with("about:")
    {
        return None;
    }
    let (scheme, rest) = base.split_once("://")?;
    let scheme = if scheme.eq_ignore_ascii_case("http") {
        "http"
    } else {
        "https"
    };
    if href.starts_with("//") {
        return Some(format!("{scheme}:{href}"));
    }
    let (authority, base_path) = match rest.find(['/', '?', '#']) {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return None;
    }
    if href.starts_with('/') {
        return Some(format!("{scheme}://{authority}{href}"));
    }
    let path_end = href.find(['?', '#']).unwrap_or(href.len());
    let path = &href[..path_end];
    let suffix = &href[path_end..];
    let base_dir = match base_path.find(['?', '#']) {
        Some(index) => &base_path[..index],
        None => base_path,
    };
    let base_dir = match base_dir.rfind('/') {
        Some(index) => &base_dir[..=index],
        None => "/",
    };
    let joined = format!("{base_dir}{path}");
    let normalized = normalize_dot_segments(&joined);
    Some(format!("{scheme}://{authority}{normalized}{suffix}"))
}

fn normalize_dot_segments(path: &str) -> String {
    let trailing_slash = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    let mut out = String::from("/");
    out.push_str(&segments.join("/"));
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out
}

pub(crate) fn find_ci(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    let hay = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || from >= hay.len() || hay.len() - from < needle.len() {
        return None;
    }
    let first = needle[0].to_ascii_lowercase();
    let mut i = from;
    while i + needle.len() <= hay.len() {
        if hay[i].to_ascii_lowercase() == first
            && hay[i..i + needle.len()]
                .iter()
                .zip(needle)
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_open_tag(html: &str, start: usize) -> Option<Tag> {
    let bytes = html.as_bytes();
    let mut i = start + 1;
    if i >= bytes.len() || !bytes[i].is_ascii_alphabetic() {
        return None;
    }
    let name_start = i;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':')
    {
        i += 1;
    }
    let name = html[name_start..i].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let mut self_closing = false;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'>' => {
                i += 1;
                break;
            }
            b'/' => {
                self_closing = true;
                i += 1;
                continue;
            }
            _ => {}
        }
        let attr_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'>' | b'/')
        {
            i += 1;
        }
        if i == attr_start {
            i += 1;
            continue;
        }
        let attr_name = html[attr_start..i].to_ascii_lowercase();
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
                value = html[value_start..i].to_string();
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                let value_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                value = html[value_start..i].to_string();
            }
        }
        let value = if value.contains('&') {
            decode_entities(&value)
        } else {
            value
        };
        attrs.push((attr_name, value));
    }
    Some(Tag {
        name,
        attrs,
        self_closing,
        end: i,
    })
}

fn parse_close_tag(html: &str, start: usize) -> Option<(String, usize)> {
    let bytes = html.as_bytes();
    let mut i = start + 2;
    if i >= bytes.len() || !bytes[i].is_ascii_alphabetic() {
        return None;
    }
    let name_start = i;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':')
    {
        i += 1;
    }
    let name = html[name_start..i].to_ascii_lowercase();
    let end = html[i..]
        .find('>')
        .map(|p| i + p + 1)
        .unwrap_or(bytes.len());
    Some((name, end))
}

/// Decode named and numeric HTML character references.
pub fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let mut replaced = false;
        if let Some(semi) = tail
            .as_bytes()
            .iter()
            .take(40)
            .position(|&byte| byte == b';')
        {
            let body = &tail[1..semi];
            if let Some(decoded) = decode_entity_body(body) {
                out.push_str(&decoded);
                rest = &tail[semi + 1..];
                replaced = true;
            }
        }
        if !replaced {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

fn decode_entity_body(body: &str) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    if let Some(number) = body.strip_prefix('#') {
        let code = if let Some(hex) = number.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            number.parse::<u32>().ok()?
        };
        let ch = char::from_u32(code)?;
        if ch == '\0' || (ch.is_control() && !matches!(ch, '\n' | '\t')) {
            return None;
        }
        return Some(ch.to_string());
    }
    let named = match body {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" | "ensp" | "emsp" | "thinsp" | "shy" => " ",
        "ndash" => "–",
        "mdash" => "—",
        "hellip" => "…",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "sbquo" => "‚",
        "bdquo" => "„",
        "laquo" => "«",
        "raquo" => "»",
        "lsaquo" => "‹",
        "rsaquo" => "›",
        "middot" => "·",
        "bull" => "•",
        "times" => "×",
        "divide" => "÷",
        "plusmn" => "±",
        "minus" => "−",
        "deg" => "°",
        "micro" => "µ",
        "frac12" => "½",
        "frac14" => "¼",
        "frac34" => "¾",
        "sup1" => "¹",
        "sup2" => "²",
        "sup3" => "³",
        "le" => "≤",
        "ge" => "≥",
        "ne" => "≠",
        "asymp" => "≈",
        "infin" => "∞",
        "rarr" => "→",
        "larr" => "←",
        "harr" => "↔",
        "uarr" => "↑",
        "darr" => "↓",
        "rArr" => "⇒",
        "lArr" => "⇐",
        "hArr" => "⇔",
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "theta" => "θ",
        "lambda" => "λ",
        "mu" => "μ",
        "pi" => "π",
        "sigma" => "σ",
        "phi" => "φ",
        "psi" => "ψ",
        "omega" => "ω",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "dagger" => "†",
        "Dagger" => "‡",
        "permil" => "‰",
        "euro" => "€",
        "pound" => "£",
        "yen" => "¥",
        "cent" => "¢",
        "sect" => "§",
        "para" => "¶",
        _ => return None,
    };
    Some(named.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_structure_links_lists_and_images() {
        let html = r#"<html><head><title>My &amp; Page</title><style>.x{color:red}</style></head><body>
            <nav><a href="/nav">Navigation</a></nav>
            <article>
              <h1>Main Title</h1>
              <p>Hello <b>world</b> &amp; <a href="/docs/page">docs</a>.</p>
              <ul><li>One</li><li>Two</li></ul>
              <img src="pic.png" alt="pic"><img src="https://cdn.example.com/a.jpg">
            </article>
            <script>var x = "a < b"; document.write("<p>no</p>");</script>
            <footer>Footer junk</footer>
        </body></html>"#;
        let page = html_to_text(html, "https://example.com/start");
        assert_eq!(page.title.as_deref(), Some("My & Page"));
        assert!(page.text.contains("# Main Title"), "{}", page.text);
        assert!(
            page.text
                .contains("Hello world & [docs](https://example.com/docs/page)."),
            "{}",
            page.text
        );
        assert!(page.text.contains("- One\n- Two"), "{}", page.text);
        assert!(!page.text.contains("Navigation"), "{}", page.text);
        assert!(!page.text.contains("Footer junk"), "{}", page.text);
        assert!(!page.text.contains("var x"), "{}", page.text);
        assert_eq!(
            page.images,
            vec![
                "https://example.com/pic.png".to_string(),
                "https://cdn.example.com/a.jpg".to_string()
            ]
        );
    }

    #[test]
    fn restores_tex_from_wikipedia_math_elements() {
        let inline = r#"<p>Inline <math class="mwe-math-element mwe-math-element-inline" data-mw='{"name":"math","attrs":{},"body":{"extsrc":"\\textstyle ax^2 + bx + c = 0"}}'><mrow><mi>a</mi><mi>x</mi></mrow></math> formula.</p>"#;
        let page = html_to_text(inline, "https://en.wikipedia.org/wiki/Quadratic_formula");
        assert!(
            page.text.contains("Inline $ax^2 + bx + c = 0$ formula."),
            "{}",
            page.text
        );
        let display = r#"<math display="block" data-mw='{"name":"math","attrs":{"display":"block"},"body":{"extsrc":"\nx = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}\n"}}'><mrow><mi>x</mi></mrow></math>"#;
        let page = html_to_text(display, "https://en.wikipedia.org/wiki/Quadratic_formula");
        assert_eq!(
            page.text,
            "$$\nx = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}\n$$"
        );
        // MathML annotation fallback (no data-mw).
        let annotated = r#"<math><semantics><mrow><mi>x</mi></mrow><annotation encoding="application/x-tex">{\displaystyle x^2 + 1}</annotation></semantics></math>"#;
        let page = html_to_text(annotated, "https://example.com/");
        assert_eq!(page.text, "$x^2 + 1$");
    }

    #[test]
    fn skips_hidden_elements_and_page_chrome_classes() {
        let html = r#"<div hidden>secret</div><div style="display: none">hidden</div>
            <p>Visible <sup class="reference">[1]</sup> text<span aria-hidden="true">icon</span>.</p>
            <div class="navbox">Navbox junk</div>"#;
        let page = html_to_text(html, "https://en.wikipedia.org/wiki/X");
        assert_eq!(page.text, "Visible text.");
    }

    #[test]
    fn renders_tables_and_code_blocks() {
        let html = r#"<table><tr><th>Name</th><th>Value</th></tr><tr><td>Alpha</td><td>1</td></tr></table>
            <pre><code>fn main() {
    let x = a &lt; b;
}</code></pre>"#;
        let page = html_to_text(html, "https://example.com/");
        assert!(page.text.contains("Name | Value"), "{}", page.text);
        assert!(page.text.contains("Alpha | 1"), "{}", page.text);
        assert!(
            page.text
                .contains("```\nfn main() {\n    let x = a < b;\n}\n```"),
            "{}",
            page.text
        );
    }

    #[test]
    fn handles_scripts_with_comparison_operators_and_self_closing_tags() {
        let html = r#"<p>Before</p><script>if (a < b && c > d) { s = "<p>no</p>"; }</script><p>After</p><img src="x.png" />"#;
        let page = html_to_text(html, "https://example.com/dir/page.html");
        assert_eq!(page.text, "Before\n\nAfter");
        assert_eq!(
            page.images,
            vec!["https://example.com/dir/x.png".to_string()]
        );
    }

    #[test]
    fn strips_tags_and_decodes_entities() {
        assert_eq!(
            strip_tags(r#"<span class="searchmatch">Photo</span>synthesis &amp; more"#),
            "Photosynthesis & more"
        );
        assert_eq!(
            decode_entities("&lt;x&gt; &#65; &#x42; &nbsp; &unknown; &amp"),
            "<x> A B   &unknown; &amp"
        );
        assert_eq!(
            strip_tags("if x < y then z > w and <b>bold</b>"),
            "if x < y then z > w and bold"
        );
    }

    #[test]
    fn decode_entities_handles_multibyte_text_near_the_entity_limit() {
        let text = format!("&bogus {} more &amp; done", "−".repeat(30));
        let decoded = decode_entities(&text);
        assert!(decoded.starts_with("&bogus "), "{decoded}");
        assert!(decoded.ends_with(" & done"), "{decoded}");
    }

    #[test]
    fn resolves_relative_urls() {
        let base = "https://en.wikipedia.org/wiki/Photosynthesis";
        assert_eq!(
            resolve_url(base, "Chlorophyll").as_deref(),
            Some("https://en.wikipedia.org/wiki/Chlorophyll")
        );
        assert_eq!(
            resolve_url(base, "/wiki/Leaf?x=1#top").as_deref(),
            Some("https://en.wikipedia.org/wiki/Leaf?x=1#top")
        );
        assert_eq!(
            resolve_url(base, "//cdn.example.com/a.png").as_deref(),
            Some("https://cdn.example.com/a.png")
        );
        assert_eq!(
            resolve_url("https://example.com/a/b/c.html", "../d/e.html?q=1").as_deref(),
            Some("https://example.com/a/d/e.html?q=1")
        );
        assert_eq!(resolve_url(base, "#cite_note-1"), None);
        assert_eq!(resolve_url(base, "javascript:void(0)"), None);
        assert_eq!(resolve_url(base, "mailto:a@b.c"), None);
        assert_eq!(
            resolve_url(base, "https://other.example/x").as_deref(),
            Some("https://other.example/x")
        );
    }

    #[test]
    fn prefers_main_content_over_site_chrome() {
        let filler = "Plants convert light into chemical energy. ".repeat(8);
        let html = format!(
            r#"<html><head><title>Leaf</title></head><body>
            <header>Site header junk</header>
            <aside>Sidebar junk</aside>
            <main><h1>Leaf</h1><p>{filler}</p></main>
            <footer>Footer junk</footer></body></html>"#
        );
        let page = html_to_text(&html, "https://example.com/leaf");
        assert!(page.text.contains("# Leaf"), "{}", page.text);
        assert!(
            page.text
                .contains("Plants convert light into chemical energy."),
            "{}",
            page.text
        );
        assert!(!page.text.contains("junk"), "{}", page.text);

        // A tiny <main> (e.g. an app shell) falls back to the whole page.
        let shell = r#"<html><body><main>Loading…</main><article><p>Real article text lives outside main.</p></article></body></html>"#;
        let page = html_to_text(shell, "https://example.com/");
        assert!(
            page.text.contains("Real article text lives outside main."),
            "{}",
            page.text
        );
    }

    #[test]
    fn keeps_wikipedia_style_links_and_display_math_separate() {
        let html = r#"<section><h2><span class="mw-headline">Derivation</span></h2>
            <p>See <a href="./Completing_the_square">completing the square</a>.</p></section>"#;
        let page = html_to_text(html, "https://en.wikipedia.org/wiki/Quadratic_formula");
        assert!(page.text.contains("## Derivation"), "{}", page.text);
        assert!(
            page.text.contains(
                "[completing the square](https://en.wikipedia.org/wiki/Completing_the_square)"
            ),
            "{}",
            page.text
        );
    }

    #[test]
    fn unclosed_and_self_closing_anchors_do_not_swallow_text() {
        let unclosed = r#"<p>See <a href="/docs">the docs and more text</p>"#;
        let page = html_to_text(unclosed, "https://example.com/");
        assert!(
            page.text
                .contains("[the docs and more text](https://example.com/docs)"),
            "{}",
            page.text
        );

        let self_closing = r#"<p>Before <a href="/docs"/> after</p>"#;
        let page = html_to_text(self_closing, "https://example.com/");
        assert!(page.text.contains("Before"), "{}", page.text);
        assert!(page.text.contains("after"), "{}", page.text);
    }
}
