//! Tiny HTTPS client for update checks and downloads.
//!
//! Calls the system WinHTTP stack (via FFI) so HTTPS, system proxies,
//! certificate validation and redirects work without linking any HTTP or TLS
//! crates. jpdf releases and the updater are Windows-only.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A buffered HTTP response.
pub struct Response {
    pub status: u32,
    pub body: Vec<u8>,
}

/// A flag a worker thread can poll to stop a streaming request. Cancellation is
/// checked between socket reads; the transfer also aborts as soon as the sink
/// returns an error.
#[derive(Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Buffered GET request. Any HTTP status is returned as `Ok`; callers interpret it.
pub fn get(url: &str, headers: &[(&str, &str)], timeout: Duration) -> Result<Response, String> {
    request("GET", url, headers, None, timeout)
}

/// Buffered request with an optional body (JSON, form data, or raw bytes).
/// Any HTTP status is returned as `Ok`; callers interpret it.
pub fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<Response, String> {
    let mut response_body = Vec::new();
    let (status, _total) = perform(
        method,
        url,
        headers,
        body,
        timeout,
        None,
        &mut |_| Ok(()),
        &mut |chunk| {
            response_body.extend_from_slice(chunk);
            Ok(())
        },
    )?;
    Ok(Response {
        status,
        body: response_body,
    })
}

/// Streaming request. `on_status` sees the HTTP status before the body is
/// read (returning `Err` aborts the transfer, e.g. for non-2xx responses).
/// Each 64 KiB block read from the network is passed to `sink`; returns
/// `(http_status, bytes_read)`. A sink error aborts the transfer too.
pub fn download(
    url: &str,
    headers: &[(&str, &str)],
    timeout: Duration,
    on_status: &mut dyn FnMut(u32) -> Result<(), String>,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(u32, u64), String> {
    perform("GET", url, headers, None, timeout, None, on_status, sink)
}

/// Streaming request with an optional body and cancellation token.
#[allow(clippy::too_many_arguments)]
pub fn stream_request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout: Duration,
    cancel: Option<&CancelToken>,
    on_status: &mut dyn FnMut(u32) -> Result<(), String>,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(u32, u64), String> {
    perform(method, url, headers, body, timeout, cancel, on_status, sink)
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedUrl {
    secure: bool,
    host: String,
    port: u16,
    /// Path plus query string, always starting with `/`.
    path: String,
}

impl ParsedUrl {
    fn parse(url: &str) -> Result<Self, String> {
        let Some((scheme, rest)) = url.split_once("://") else {
            return Err("The URL is missing a scheme.".to_string());
        };
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            other => return Err(format!("Unsupported URL scheme: {other}.")),
        };
        let (authority, path) = {
            let split = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            let authority = &rest[..split];
            let tail = &rest[split..];
            let path = match tail.as_bytes().first() {
                None => "/".to_string(),
                Some(b'/') => tail.to_string(),
                Some(b'?') => format!("/{tail}"),
                Some(b'#') => "/".to_string(),
                _ => unreachable!("split is at '/', '?' or '#' or end"),
            };
            (authority, path)
        };
        if authority.is_empty() {
            return Err("The URL is missing a host.".to_string());
        }
        let authority = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let (host, port_text) = if let Some(bracketed) = authority.strip_prefix('[') {
            let Some((host, tail)) = bracketed.split_once(']') else {
                return Err("Invalid IPv6 host in URL.".to_string());
            };
            (host, tail.strip_prefix(':'))
        } else if let Some((host, port)) = authority.rsplit_once(':') {
            (host, Some(port))
        } else {
            (authority, None)
        };
        if host.is_empty() {
            return Err("The URL is missing a host.".to_string());
        }
        let port = match port_text {
            Some(text) if !text.is_empty() => text
                .parse::<u16>()
                .map_err(|_| "The URL has an invalid port.".to_string())?,
            _ => {
                if secure {
                    443
                } else {
                    80
                }
            }
        };
        Ok(Self {
            secure,
            host: host.to_string(),
            port,
            path,
        })
    }
}

mod windows {
    use super::ParsedUrl;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::time::Duration;

    type Handle = *mut c_void;

    const WINHTTP_ACCESS_TYPE_NO_PROXY: u32 = 1;
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    const WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS: u32 = 2;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;

    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(
            agent: *const u16,
            access_type: u32,
            proxy: *const u16,
            bypass: *const u16,
            flags: u32,
        ) -> Handle;
        fn WinHttpConnect(session: Handle, server: *const u16, port: u16, reserved: u32) -> Handle;
        fn WinHttpOpenRequest(
            connect: Handle,
            verb: *const u16,
            object_name: *const u16,
            version: *const u16,
            referrer: *const u16,
            accept_types: *const *const u16,
            flags: u32,
        ) -> Handle;
        fn WinHttpSetTimeouts(
            handle: Handle,
            resolve: i32,
            connect: i32,
            send: i32,
            receive: i32,
        ) -> i32;
        fn WinHttpSetOption(handle: Handle, option: u32, buffer: *mut c_void, length: u32) -> i32;
        fn WinHttpAddRequestHeaders(
            request: Handle,
            headers: *const u16,
            length: u32,
            modifiers: u32,
        ) -> i32;
        fn WinHttpSendRequest(
            request: Handle,
            headers: *const u16,
            headers_length: u32,
            optional: *mut c_void,
            optional_length: u32,
            total_length: u32,
            context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(request: Handle, reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(
            request: Handle,
            info_level: u32,
            name: *const u16,
            buffer: *mut c_void,
            buffer_length: *mut u32,
            index: *mut u32,
        ) -> i32;
        fn WinHttpQueryDataAvailable(request: Handle, available: *mut u32) -> i32;
        fn WinHttpReadData(
            request: Handle,
            buffer: *mut c_void,
            to_read: u32,
            read: *mut u32,
        ) -> i32;
        fn WinHttpCloseHandle(handle: Handle) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLastError() -> u32;
    }

    struct HandleGuard(Handle);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the handle was returned by WinHTTP and is closed once.
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn win_error(context: &str) -> String {
        // SAFETY: GetLastError has no preconditions.
        let code = unsafe { GetLastError() };
        let text = std::io::Error::from_raw_os_error(code as i32).to_string();
        let text = text.trim().trim_end_matches('.');
        format!("{context}: {text} (Windows error {code}).")
    }

    fn check(result: i32, context: &str) -> Result<(), String> {
        if result == 0 {
            Err(win_error(context))
        } else {
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn perform(
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout: Duration,
        cancel: Option<&super::CancelToken>,
        on_status: &mut dyn FnMut(u32) -> Result<(), String>,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(u32, u64), String> {
        let parsed = ParsedUrl::parse(url)?;
        let timeout_ms = timeout.as_millis().clamp(1, i32::MAX as u128) as i32;
        let agent = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
            .map(|(_, value)| *value)
            .unwrap_or("jpdf");
        let agent_w = wide(agent);
        let local_host = parsed.host.eq_ignore_ascii_case("localhost")
            || parsed.host == "127.0.0.1"
            || parsed.host == "::1";
        let access_type = if local_host {
            WINHTTP_ACCESS_TYPE_NO_PROXY
        } else {
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
        };
        // SAFETY: agent_w is a NUL-terminated UTF-16 buffer valid for the call.
        let session = HandleGuard(unsafe {
            WinHttpOpen(
                agent_w.as_ptr(),
                access_type,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        });
        if session.0.is_null() {
            return Err(win_error("Couldn't start WinHTTP"));
        }
        // SAFETY: session is a valid WinHTTP session handle.
        unsafe {
            WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms);
        }

        let host_w = wide(&parsed.host);
        // SAFETY: host_w is NUL-terminated UTF-16; session is valid.
        let connect =
            HandleGuard(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0) });
        if connect.0.is_null() {
            return Err(win_error("Couldn't prepare the connection"));
        }

        let verb_w = wide(method);
        let path_w = wide(&parsed.path);
        let flags = if parsed.secure {
            WINHTTP_FLAG_SECURE
        } else {
            0
        };
        // SAFETY: all string pointers are NUL-terminated UTF-16; connect is valid.
        let request = HandleGuard(unsafe {
            WinHttpOpenRequest(
                connect.0,
                verb_w.as_ptr(),
                path_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                flags,
            )
        });
        if request.0.is_null() {
            return Err(win_error("Couldn't create the HTTP request"));
        }
        // SAFETY: request is valid; timeouts apply to this request.
        unsafe {
            WinHttpSetTimeouts(request.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms);
        }
        // GitHub API and asset downloads redirect (e.g. github.com -> objects.githubusercontent.com).
        let mut policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        check(
            // SAFETY: request is valid; policy points to a live u32 for the call.
            unsafe {
                WinHttpSetOption(
                    request.0,
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    (&mut policy as *mut u32).cast::<c_void>(),
                    std::mem::size_of::<u32>() as u32,
                )
            },
            "Couldn't configure HTTP redirects",
        )?;

        if !headers.is_empty() {
            let mut text = String::new();
            for (name, value) in headers {
                text.push_str(name);
                text.push_str(": ");
                text.push_str(value);
                text.push_str("\r\n");
            }
            let header_w = wide(&text);
            let length = (header_w.len() - 1) as u32;
            // SAFETY: header_w is NUL-terminated UTF-16; length excludes the NUL.
            check(
                unsafe {
                    WinHttpAddRequestHeaders(
                        request.0,
                        header_w.as_ptr(),
                        length,
                        WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                    )
                },
                "Couldn't add the request headers",
            )?;
        }

        // SAFETY: request is valid; a non-empty body buffer stays alive for the
        // duration of the synchronous WinHttpSendRequest call.
        let body_len = body.map_or(0, |bytes| bytes.len() as u32);
        let body_ptr = body.map_or(std::ptr::null_mut(), |bytes| bytes.as_ptr() as *mut c_void);
        check(
            unsafe {
                WinHttpSendRequest(
                    request.0,
                    std::ptr::null(),
                    0,
                    body_ptr,
                    body_len,
                    body_len,
                    0,
                )
            },
            "Couldn't send the request",
        )?;
        // SAFETY: request was sent successfully.
        check(
            unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) },
            "Couldn't read the server response",
        )?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        // SAFETY: status/status_len are valid for the call; querying the numeric status code.
        check(
            unsafe {
                WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    std::ptr::null(),
                    (&mut status as *mut u32).cast::<c_void>(),
                    &mut status_len,
                    std::ptr::null_mut(),
                )
            },
            "Couldn't read the HTTP status",
        )?;
        on_status(status)?;

        let mut buffer = vec![0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            if cancel.is_some_and(|token| token.is_cancelled()) {
                return Err("The request was cancelled.".to_string());
            }
            let mut available: u32 = 0;
            // SAFETY: request is valid; available is a live out-pointer.
            check(
                unsafe { WinHttpQueryDataAvailable(request.0, &mut available) },
                "Couldn't read the response",
            )?;
            if available == 0 {
                break;
            }
            let to_read = available.min(buffer.len() as u32);
            let mut read: u32 = 0;
            // SAFETY: buffer has room for to_read bytes; read is a live out-pointer.
            check(
                unsafe {
                    WinHttpReadData(
                        request.0,
                        buffer.as_mut_ptr().cast::<c_void>(),
                        to_read,
                        &mut read,
                    )
                },
                "Couldn't read the response",
            )?;
            if read == 0 {
                break;
            }
            if cancel.is_some_and(|token| token.is_cancelled()) {
                return Err("The request was cancelled.".to_string());
            }
            sink(&buffer[..read as usize])?;
            total += read as u64;
        }
        Ok((status, total))
    }
}

use windows::perform;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    struct Server {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl Server {
        fn start<F>(connections: usize, handler: F) -> Self
        where
            F: Fn(&str, &str) -> Vec<u8> + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
            let addr = listener.local_addr().expect("test server addr");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let requests = Arc::new(Mutex::new(Vec::new()));
            let recorded = Arc::clone(&requests);
            let handle = thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut served = 0;
                while served < connections && Instant::now() < deadline {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            served += 1;
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                            let mut buf = Vec::new();
                            let mut chunk = [0u8; 1024];
                            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                match stream.read(&mut chunk) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                                }
                            }
                            if let Some(end) =
                                buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
                            {
                                let head = String::from_utf8_lossy(&buf[..end]).to_string();
                                let content_length = head
                                    .lines()
                                    .find_map(|line| {
                                        let (name, value) = line.split_once(':')?;
                                        name.eq_ignore_ascii_case("content-length")
                                            .then(|| value.trim().parse::<usize>().ok())
                                            .flatten()
                                    })
                                    .unwrap_or(0);
                                while buf.len() < end + content_length {
                                    match stream.read(&mut chunk) {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                                    }
                                }
                            }
                            let text = String::from_utf8_lossy(&buf).to_string();
                            let path = text
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_string();
                            recorded.lock().unwrap().push(text.clone());
                            let response = handler(&path, &text);
                            let _ = stream.write_all(&response);
                            let _ = stream.flush();
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Server {
                base: format!("http://{addr}"),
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

    fn response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let mut head = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (name, value) in headers {
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        let mut out = head.into_bytes();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn parses_urls() {
        assert_eq!(
            ParsedUrl::parse("https://api.github.com/repos/a/b/releases/latest").unwrap(),
            ParsedUrl {
                secure: true,
                host: "api.github.com".to_string(),
                port: 443,
                path: "/repos/a/b/releases/latest".to_string(),
            }
        );
        assert_eq!(
            ParsedUrl::parse("http://127.0.0.1:8123/asset?x=1").unwrap(),
            ParsedUrl {
                secure: false,
                host: "127.0.0.1".to_string(),
                port: 8123,
                path: "/asset?x=1".to_string(),
            }
        );
        assert_eq!(
            ParsedUrl::parse("https://example.com").unwrap(),
            ParsedUrl {
                secure: true,
                host: "example.com".to_string(),
                port: 443,
                path: "/".to_string(),
            }
        );
        assert_eq!(
            ParsedUrl::parse("https://example.com?x=1").unwrap(),
            ParsedUrl {
                secure: true,
                host: "example.com".to_string(),
                port: 443,
                path: "/?x=1".to_string(),
            }
        );
        assert_eq!(
            ParsedUrl::parse("http://example.com:8080#frag").unwrap(),
            ParsedUrl {
                secure: false,
                host: "example.com".to_string(),
                port: 8080,
                path: "/".to_string(),
            }
        );
        for bad in [
            "ftp://example.com/x",
            "example.com/x",
            "http:///x",
            "http://example.com:notaport/x",
        ] {
            assert!(ParsedUrl::parse(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn get_follows_redirect_and_sends_headers() {
        let server = Server::start(2, |path, _| match path {
            "/start" => response("302 Found", &[("Location", "/final")], b""),
            "/final" => response(
                "200 OK",
                &[("Content-Type", "application/json")],
                br#"{"ok":true}"#,
            ),
            _ => response("404 Not Found", &[], b"missing"),
        });
        let url = format!("{}/start", server.base);
        let response = get(
            &url,
            &[
                ("Accept", "application/vnd.github+json"),
                ("User-Agent", "jpdf/0.1.0"),
            ],
            Duration::from_secs(5),
        )
        .expect("GET should succeed");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, br#"{"ok":true}"#);
        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        let first = requests[0].to_ascii_lowercase();
        assert!(first.starts_with("get /start "), "{first}");
        assert!(first.contains("user-agent: jpdf/0.1.0"), "{first}");
        assert!(
            first.contains("accept: application/vnd.github+json"),
            "{first}"
        );
        assert!(requests[1].starts_with("GET /final "), "{}", requests[1]);
    }

    #[test]
    fn get_returns_http_errors_as_statuses() {
        let server = Server::start(1, |_, _| {
            response("404 Not Found", &[], br#"{"message":"Not Found"}"#)
        });
        let response = get(
            &format!("{}/releases/latest", server.base),
            &[("User-Agent", "jpdf/0.1.0")],
            Duration::from_secs(5),
        )
        .expect("HTTP 404 is still a response");
        assert_eq!(response.status, 404);
        assert_eq!(response.body, br#"{"message":"Not Found"}"#);
        server.finish();
    }

    #[test]
    fn download_streams_every_block() {
        let body: Vec<u8> = (0..200_000u32).map(|i| (i * 31 % 251) as u8).collect();
        let expected = body.clone();
        let server = Server::start(1, move |_, _| response("200 OK", &[], &body));
        let mut received = Vec::new();
        let mut calls = 0usize;
        let (status, total) = download(
            &format!("{}/asset", server.base),
            &[("User-Agent", "jpdf/0.1.0")],
            Duration::from_secs(5),
            &mut |status| {
                if status == 200 {
                    Ok(())
                } else {
                    Err(format!("unexpected status {status}"))
                }
            },
            &mut |chunk| {
                calls += 1;
                received.extend_from_slice(chunk);
                Ok(())
            },
        )
        .expect("download should succeed");
        assert_eq!(status, 200);
        assert_eq!(total, expected.len() as u64);
        assert!(calls >= 2, "expected multiple 64 KiB reads, got {calls}");
        assert_eq!(received, expected);
        server.finish();
    }

    #[test]
    fn download_sink_error_stops_transfer() {
        let body = vec![42u8; 300_000];
        let server = Server::start(1, move |_, _| response("200 OK", &[], &body));
        let error = download(
            &format!("{}/asset", server.base),
            &[],
            Duration::from_secs(5),
            &mut |_| Ok(()),
            &mut |_| Err("stop here".to_string()),
        )
        .expect_err("sink error must abort the transfer");
        assert_eq!(error, "stop here");
        server.finish();
    }

    #[test]
    fn post_sends_body_and_headers() {
        let server = Server::start(1, |_, _| {
            response(
                "200 OK",
                &[("Content-Type", "application/json")],
                br#"{"ok":true}"#,
            )
        });
        let response = request(
            "POST",
            &format!("{}/v1/responses", server.base),
            &[
                ("Content-Type", "application/json"),
                ("Authorization", "Bearer token"),
                ("User-Agent", "jpdf/0.1.2"),
            ],
            Some(br#"{"model":"test"}"#),
            Duration::from_secs(5),
        )
        .expect("POST should succeed");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, br#"{"ok":true}"#);
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert!(request.starts_with("POST /v1/responses "), "{request}");
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer token")
        );
        assert!(request.contains(r#"{"model":"test"}"#), "{request}");
    }

    #[test]
    fn cancelled_stream_stops() {
        let server = Server::start(1, |_, _| response("404 Not Found", &[], b"missing"));
        let cancel = CancelToken::new();
        cancel.cancel();
        let error = stream_request(
            "GET",
            &format!("{}/stream", server.base),
            &[],
            None,
            Duration::from_secs(5),
            Some(&cancel),
            &mut |_| Ok(()),
            &mut |_| Ok(()),
        )
        .expect_err("a cancelled request must stop");
        assert!(error.contains("cancelled"), "{error}");
        server.finish();
    }

    #[test]
    fn download_status_gate_rejects_before_body() {
        let server = Server::start(1, |_, _| response("404 Not Found", &[], b"missing"));
        let mut sink_called = false;
        let error = download(
            &format!("{}/asset", server.base),
            &[],
            Duration::from_secs(5),
            &mut |status| {
                if status == 200 {
                    Ok(())
                } else {
                    Err(format!("GitHub returned HTTP {status}."))
                }
            },
            &mut |_| {
                sink_called = true;
                Ok(())
            },
        )
        .expect_err("non-2xx status must abort before body");
        assert_eq!(error, "GitHub returned HTTP 404.");
        assert!(!sink_called);
        server.finish();
    }
}
