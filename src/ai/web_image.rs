//! Fetching and validating web images shown in AI replies.
//!
//! Uses the system WinHTTP client (`crate::http`) with no new networking
//! dependencies; decoding/display happens later through the bounded image
//! texture cache. Only direct PNG, JPEG, WebP and GIF URLs are accepted.

use std::io::Cursor;
use std::time::Duration;

use super::responses::ImageAttachment;
use super::util;
use crate::http::{self, CancelToken};

/// Upper bound for a downloaded image before base64 encoding.
pub const MAX_WEB_IMAGE_BYTES: usize = 12 * 1024 * 1024;
/// Upper bound on decoded pixel count.
pub const MAX_WEB_IMAGE_PIXELS: u64 = 32_000_000;
const MAX_WEB_IMAGE_SIDE: u32 = 12_000;
const FETCH_TIMEOUT: Duration = Duration::from_secs(25);

pub struct FetchedImage {
    pub image: ImageAttachment,
    pub width: u32,
    pub height: u32,
    pub format: &'static str,
}

/// Fetch one direct image URL and prepare an [`ImageAttachment`] for the
/// transcript. Rejects non-http(s), non-image, oversized and malformed images
/// with a concise message suitable for a tool error.
pub fn fetch(url: &str, cancel: Option<&CancelToken>) -> Result<FetchedImage, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("The image URL is missing.".to_string());
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err("The image URL must start with http:// or https://.".to_string());
    }
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err("Cancelled by the user.".to_string());
    }
    let ua = format!("jpdf/{}", env!("CARGO_PKG_VERSION"));
    let headers = [
        ("User-Agent", ua.as_str()),
        (
            "Accept",
            "image/png,image/jpeg,image/webp,image/gif,*/*;q=0.5",
        ),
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
                Err(format!("The image URL returned HTTP {status}."))
            }
        },
        &mut |chunk| {
            if bytes.len() + chunk.len() > MAX_WEB_IMAGE_BYTES {
                too_large = true;
                return Err("The image is larger than 12 MB.".to_string());
            }
            bytes.extend_from_slice(chunk);
            Ok(())
        },
    );
    if too_large {
        return Err("The image is larger than 12 MB.".to_string());
    }
    if let Err(error) = result {
        if cancel.is_some_and(CancelToken::is_cancelled) {
            return Err("Cancelled by the user.".to_string());
        }
        return Err(format!("Couldn't download the image: {error}"));
    }
    if bytes.is_empty() {
        return Err("The image URL returned no data.".to_string());
    }
    let format = image::guess_format(&bytes).map_err(|_| {
        "The URL didn't return a supported image (PNG, JPEG, WebP or GIF).".to_string()
    })?;
    let (media_type, extension, label) = match format {
        image::ImageFormat::Png => ("image/png", "png", "PNG"),
        image::ImageFormat::Jpeg => ("image/jpeg", "jpg", "JPEG"),
        image::ImageFormat::WebP => ("image/webp", "webp", "WebP"),
        image::ImageFormat::Gif => ("image/gif", "gif", "GIF"),
        _ => {
            return Err(
                "The URL didn't return a supported image (PNG, JPEG, WebP or GIF).".to_string(),
            );
        }
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_WEB_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_WEB_IMAGE_SIDE);
    limits.max_alloc = Some(256 * 1024 * 1024);
    let mut reader = image::ImageReader::with_format(Cursor::new(&bytes), format);
    reader.limits(limits);
    let (width, height) = reader
        .into_dimensions()
        .map_err(|_| "The downloaded file isn't a valid image.".to_string())?;
    if width == 0 || height == 0 || width as u64 * height as u64 > MAX_WEB_IMAGE_PIXELS {
        return Err(format!(
            "The image is too large ({width} x {height} px; the limit is 32 megapixels)."
        ));
    }
    let name = file_name_from_url(url, extension);
    Ok(FetchedImage {
        image: ImageAttachment::new(name, media_type, util::base64_encode(&bytes)),
        width,
        height,
        format: label,
    })
}

/// Human-readable source label shown under a fetched image.
pub fn source_label(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or(authority)
        .split(':')
        .next()
        .unwrap_or(authority);
    let host = host.trim().trim_start_matches("www.");
    if host.is_empty() {
        return "Web".to_string();
    }
    let host: String = host.chars().take(48).collect();
    host
}

fn file_name_from_url(url: &str, extension: &str) -> String {
    let without_scheme = url
        .trim()
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url.trim());
    let path = without_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let candidate = path.rsplit('/').next().unwrap_or("");
    let cleaned: String = candidate
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
        .take(60)
        .collect();
    if cleaned.is_empty() || cleaned.chars().all(|ch| ch == '.') {
        format!("web-image.{extension}")
    } else if cleaned.contains('.') {
        cleaned
    } else {
        format!("{cleaned}.{extension}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn tiny_png() -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, 2, 2);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[255u8; 16]).unwrap();
        }
        out
    }

    #[test]
    fn fetches_a_direct_image_url() {
        let png = tiny_png();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = png.clone();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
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
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        });
        let url = format!("http://{addr}/assets/pic.png?sig=1");
        let fetched = fetch(&url, None).expect("PNG should fetch");
        assert_eq!(fetched.image.media_type, "image/png");
        assert_eq!((fetched.width, fetched.height), (2, 2));
        assert_eq!(fetched.format, "PNG");
        assert_eq!(fetched.image.name, "pic.png");
        assert_eq!(source_label(&url), "127.0.0.1");
        handle.join().unwrap();
    }

    #[test]
    fn rejects_non_http_urls_before_networking() {
        assert!(fetch("", None).is_err());
        assert!(fetch("file:///C:/pic.png", None).is_err());
        assert!(fetch("ftp://example.com/pic.png", None).is_err());
    }
}
