//! Official Sign in with ChatGPT (open-source flow): dynamic client
//! registration, loopback PKCE OAuth, JWKS-verified ID tokens, DPAPI-protected
//! profiles, rotating refresh tokens, model discovery and Responses requests.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::crypto;
use super::models::{ModelInfo, ProviderId};
use super::store::{AiSecrets, ChatGptProfile, CredentialStore, PendingRefresh, ProfileStatus};
use super::util;
use crate::http::{self, CancelToken};

pub const ISSUER: &str = "https://auth.openai.com";
pub const RESOURCE: &str = "https://api.openai.com/v1";
pub const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub const SHARING_SCOPE: &str = "chatgpt.tokens.use.direct";
pub const APP_NAME: &str = "jpdf";
pub const USAGE_URL: &str = "https://chatgpt.com/settings/usage";
const CALLBACK_PATH: &str = "/auth/callback";
const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
const USER_AGENT: &str = concat!("jpdf/", env!("CARGO_PKG_VERSION"));
const API_TIMEOUT: Duration = Duration::from_secs(30);
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 20 } else { 600 });

#[derive(Clone, Debug)]
pub struct ChatGptEndpoints {
    pub issuer: String,
    pub authorize: String,
    pub token: String,
    pub revoke: Option<String>,
    pub jwks: String,
    pub models: String,
    pub responses: String,
}

impl ChatGptEndpoints {
    pub fn production() -> Result<Self, String> {
        static CACHE: OnceLock<Mutex<Option<ChatGptEndpoints>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(None));
        let mut guard = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(endpoints) = guard.clone() {
            return Ok(endpoints);
        }
        let url = format!("{ISSUER}/.well-known/openid-configuration");
        let response = http::get(
            &url,
            &[("Accept", "application/json"), ("User-Agent", USER_AGENT)],
            API_TIMEOUT,
        )?;
        if response.status != 200 {
            return Err(format!(
                "ChatGPT sign-in configuration couldn't be loaded (HTTP {}).",
                response.status
            ));
        }
        let data: Value = serde_json::from_slice(&response.body)
            .map_err(|_| "ChatGPT sign-in configuration is invalid.".to_string())?;
        let endpoints = parse_discovery(
            &data,
            "https://api.openai.com/v1/models",
            "https://api.openai.com/v1/responses",
        )?;
        *guard = Some(endpoints.clone());
        Ok(endpoints)
    }
}

fn parse_discovery(
    data: &Value,
    models: &str,
    responses: &str,
) -> Result<ChatGptEndpoints, String> {
    let issuer = data.get("issuer").and_then(Value::as_str).unwrap_or("");
    if issuer != ISSUER {
        return Err("ChatGPT sign-in configuration couldn't be verified.".to_string());
    }
    let same_origin = |value: &str| -> bool {
        let Some(rest) = value.strip_prefix("https://") else {
            return false;
        };
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        host.eq_ignore_ascii_case("auth.openai.com")
    };
    let field = |name: &str| -> Result<String, String> {
        let value = data
            .get(name)
            .and_then(Value::as_str)
            .ok_or_else(|| "ChatGPT sign-in configuration is incomplete.".to_string())?;
        if !same_origin(value) {
            return Err(
                "ChatGPT sign-in configuration points to an unexpected server.".to_string(),
            );
        }
        Ok(value.to_string())
    };
    let authorize = field("authorization_endpoint")?;
    let token = field("token_endpoint")?;
    let jwks = field("jwks_uri")?;
    let revoke = data
        .get("revocation_endpoint")
        .and_then(Value::as_str)
        .map(|value| {
            if same_origin(value) {
                Ok(value.to_string())
            } else {
                Err("ChatGPT sign-in configuration points to an unexpected server.".to_string())
            }
        })
        .transpose()?;
    Ok(ChatGptEndpoints {
        issuer: ISSUER.to_string(),
        authorize,
        token,
        revoke,
        jwks,
        models: models.to_string(),
        responses: responses.to_string(),
    })
}

#[derive(Clone, Debug, Default)]
pub struct SignInOptions {
    /// Reauthorize or reconnect this saved profile (defaults to the active one).
    pub profile_id: Option<String>,
    /// Register an additional ChatGPT account instead of the active one.
    pub new_profile: bool,
    /// Explicitly ask for the ChatGPT plan usage permission again.
    pub reconsent: bool,
}

/// Interactive sign-in driven from the UI thread's background worker.
pub fn sign_in(
    store: &CredentialStore,
    options: SignInOptions,
    cancel: &CancelToken,
) -> Result<ChatGptProfile, String> {
    let endpoints = ChatGptEndpoints::production()?;
    sign_in_with(store, &endpoints, options, cancel, &|url| {
        crate::shell::open_url(url);
        Ok(())
    })
}

pub fn sign_in_with(
    store: &CredentialStore,
    endpoints: &ChatGptEndpoints,
    options: SignInOptions,
    cancel: &CancelToken,
    open_browser: &dyn Fn(&str) -> Result<(), String>,
) -> Result<ChatGptProfile, String> {
    let host_id = store.host_id()?;
    let initial = store.load()?;
    let profile_id = if options.new_profile {
        util::random_uuid_v4()?
    } else if let Some(id) = options
        .profile_id
        .clone()
        .or_else(|| initial.active_profile.clone())
    {
        id
    } else {
        util::random_uuid_v4()?
    };
    let initial_existing = initial.profile(&profile_id).cloned();
    let mut last_error: Option<String> = None;

    for attempt in 0..2 {
        let secrets = store.load()?;
        let existing = secrets.profile(&profile_id).cloned();
        let has_registration = existing
            .as_ref()
            .is_some_and(|profile| !profile.client_id.is_empty());
        let state = util::random_token(32)?;
        let nonce = util::random_token(32)?;
        let verifier = util::random_token(32)?;
        let challenge = {
            let mut hasher = crate::sha256::Sha256::new();
            hasher.update(verifier.as_bytes());
            util::base64url_encode(&hasher.finalize())
        };

        let listener = CallbackListener::bind()?;
        let redirect_uri = listener.redirect_uri();

        let client_param = if has_registration {
            existing.as_ref().unwrap().client_id.as_str()
        } else {
            DYNAMIC_CLIENT_ID
        };
        let mut params: Vec<(&str, String)> = vec![
            ("client_id", client_param.to_string()),
            ("response_type", "code".to_string()),
            ("redirect_uri", redirect_uri.clone()),
            ("scope", SCOPES.to_string()),
            ("resource", RESOURCE.to_string()),
            ("state", state.clone()),
            ("nonce", nonce.clone()),
            ("code_challenge_method", "S256".to_string()),
            ("code_challenge", challenge),
            ("ext_agent_host_id", host_id.clone()),
        ];
        if !has_registration {
            params.push(("agent_name_hint", APP_NAME.to_string()));
        }
        if let Some(email) = existing
            .as_ref()
            .and_then(|profile| profile.email.clone())
            .filter(|email| !email.is_empty())
        {
            params.push(("login_hint", email));
        }
        if options.reconsent {
            params.push(("prompt", "consent".to_string()));
        }
        let query = params
            .iter()
            .map(|(key, value)| format!("{}={}", util::url_encode(key), util::url_encode(value)))
            .collect::<Vec<_>>()
            .join("&");
        let authorize_url = format!("{}?{query}", endpoints.authorize);
        open_browser(&authorize_url)?;

        let callback = match listener.wait(&state, cancel) {
            Ok(callback) => callback,
            Err(error) => {
                if error == "cancelled" {
                    return Err("ChatGPT sign-in was cancelled.".to_string());
                }
                return Err(error);
            }
        };

        let issued_client_id = match (&callback.client_id, existing.as_ref()) {
            (Some(returned), Some(profile)) => {
                if *returned != profile.client_id {
                    return Err(
                        "ChatGPT returned a different app registration for this account. Try signing in again."
                            .to_string(),
                    );
                }
                returned.clone()
            }
            (Some(returned), None) => {
                if !is_valid_client_id(returned) {
                    return Err(
                        "ChatGPT did not complete app registration. Try signing in again."
                            .to_string(),
                    );
                }
                returned.clone()
            }
            (None, Some(profile)) => profile.client_id.clone(),
            (None, None) => {
                return Err(
                    "ChatGPT did not complete app registration. Try signing in again.".to_string(),
                );
            }
        };
        if !is_valid_client_id(&issued_client_id) {
            return Err(
                "ChatGPT did not complete app registration. Try signing in again.".to_string(),
            );
        }

        // Keep the issued client ID even if the one-time code exchange fails or
        // the app closes: reauthorization then reuses the same registration.
        if existing.is_none() {
            let label = secrets.unique_label(None);
            store.update(|secrets| {
                if secrets.profile(&profile_id).is_none() {
                    secrets
                        .active_profile
                        .get_or_insert_with(|| profile_id.clone());
                    secrets.profiles.push(ChatGptProfile {
                        id: profile_id.clone(),
                        label,
                        client_id: issued_client_id.clone(),
                        status: ProfileStatus::Disconnected,
                        subject: None,
                        name: None,
                        email: None,
                        profile_id_token: None,
                        access_token: None,
                        refresh_token: None,
                        expires_at: 0,
                        earliest_refresh_at: None,
                        scopes: Vec::new(),
                        saved_at: util::now_unix_secs(),
                        pending_refresh: None,
                    });
                }
                Ok(())
            })?;
        }

        let exchange = token_request(
            endpoints,
            &[
                ("grant_type", "authorization_code"),
                ("client_id", issued_client_id.as_str()),
                ("code", callback.code.as_str()),
                ("code_verifier", verifier.as_str()),
                ("redirect_uri", redirect_uri.as_str()),
                ("resource", RESOURCE),
            ],
        );
        let data = match exchange {
            Ok(data) => data,
            Err(error) if error.is_invalid_grant() && attempt == 0 => {
                last_error = Some(error.user_message());
                continue;
            }
            Err(error) => return Err(error.user_message()),
        };
        let id_token = match data.get("id_token").and_then(Value::as_str) {
            Some(token) if !token.is_empty() => token.to_string(),
            _ => {
                return Err(
                    "ChatGPT did not return a verifiable identity. Try signing in again."
                        .to_string(),
                );
            }
        };
        let tokens = parse_token_response(&data, true)?;
        let identity =
            match verify_id_token(endpoints, &id_token, &issued_client_id, Some(&nonce), None) {
                Ok(identity) => identity,
                Err(IdentityError::Unavailable(message)) => {
                    return Err(format!(
                        "{message} Your app registration was kept; try signing in again shortly."
                    ));
                }
                Err(IdentityError::Invalid(message)) => return Err(message),
            };
        let expected_subject = existing
            .as_ref()
            .or(initial_existing.as_ref())
            .and_then(|profile| profile.subject.clone());
        if let Some(expected) = expected_subject
            && expected != identity.subject
        {
            return Err(
                "This sign-in returned a different ChatGPT account. Choose the original account or add a separate profile."
                    .to_string(),
            );
        }
        let saved = store.update(|secrets| {
            let label = secrets
                .profile(&profile_id)
                .map(|profile| profile.label.clone())
                .unwrap_or_else(|| secrets.unique_label(None));
            let profile = ChatGptProfile {
                id: profile_id.clone(),
                label,
                client_id: issued_client_id.clone(),
                status: ProfileStatus::Connected,
                subject: Some(identity.subject.clone()),
                name: identity.name.clone(),
                email: identity.email.clone(),
                profile_id_token: Some(id_token.clone()),
                access_token: Some(tokens.access_token.clone().unwrap_or_default()),
                refresh_token: tokens.refresh_token.clone(),
                expires_at: tokens.expires_at.unwrap_or(0),
                earliest_refresh_at: tokens.earliest_refresh_at,
                scopes: tokens.scopes.clone(),
                saved_at: util::now_unix_secs(),
                pending_refresh: None,
            };
            secrets
                .profiles
                .retain(|existing| existing.id != profile_id);
            secrets.profiles.push(profile.clone());
            secrets.active_profile = Some(profile_id.clone());
            Ok(profile)
        })?;
        return Ok(saved);
    }
    Err(last_error
        .unwrap_or_else(|| "ChatGPT sign-in could not be completed. Try again.".to_string()))
}

fn is_valid_client_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value != DYNAMIC_CLIENT_ID
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

struct OAuthCallback {
    code: String,
    client_id: Option<String>,
}

struct CallbackListener {
    listener: TcpListener,
    port: u16,
}

impl CallbackListener {
    fn bind() -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| {
            format!("Couldn't start the local ChatGPT sign-in listener ({error}).")
        })?;
        let port = listener
            .local_addr()
            .map_err(|error| {
                format!("Couldn't start the local ChatGPT sign-in listener ({error}).")
            })?
            .port();
        listener.set_nonblocking(true).map_err(|error| {
            format!("Couldn't start the local ChatGPT sign-in listener ({error}).")
        })?;
        Ok(Self { listener, port })
    }

    fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}{CALLBACK_PATH}", self.port)
    }

    fn wait(&self, expected_state: &str, cancel: &CancelToken) -> Result<OAuthCallback, String> {
        let deadline = Instant::now() + SIGN_IN_TIMEOUT;
        loop {
            if cancel.is_cancelled() {
                return Err("cancelled".to_string());
            }
            if Instant::now() > deadline {
                return Err("ChatGPT sign-in timed out. Try again.".to_string());
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) =
                        handle_callback_connection(stream, self.port, expected_state)?
                    {
                        return Ok(result);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(error) => {
                    return Err(format!(
                        "The local ChatGPT sign-in listener stopped ({error})."
                    ));
                }
            }
        }
    }
}

/// Returns `Ok(None)` for unrelated requests (favicon, wrong state) that must
/// not consume the pending sign-in attempt.
fn handle_callback_connection(
    mut stream: TcpStream,
    port: u16,
    expected_state: &str,
) -> Result<Option<OAuthCallback>, String> {
    // On Windows an accepted socket inherits the listener's non-blocking mode;
    // switch it back so the read loop can wait for the browser's request.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 2048];
    let deadline = Instant::now() + Duration::from_secs(5);
    while !buffer.windows(4).any(|window| window == b"\r\n\r\n")
        && buffer.len() < 16 * 1024
        && Instant::now() < deadline
    {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => buffer.extend_from_slice(&chunk[..count]),
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                break;
            }
            Err(_) => return Ok(None),
        }
    }
    let head = String::from_utf8_lossy(&buffer);
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let host_ok = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("host") && value.trim() == format!("127.0.0.1:{port}")
        })
    });
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if method != "GET" || path != CALLBACK_PATH || !host_ok {
        respond(&mut stream, 404, "Not found");
        return Ok(None);
    }
    let pairs = parse_query_pairs(query);
    let states: Vec<&str> = pairs
        .iter()
        .filter(|(key, _)| key == "state")
        .map(|(_, value)| value.as_str())
        .collect();
    let state_ok = states.len() == 1
        && util::constant_time_eq(states[0].as_bytes(), expected_state.as_bytes());
    if !state_ok {
        respond(
            &mut stream,
            400,
            "Invalid sign-in state. Return to the browser tab that started sign-in.",
        );
        return Ok(None);
    }
    respond(
        &mut stream,
        200,
        "Return to your app. The app will finish checking your ChatGPT connection. You can close this tab.",
    );
    if let Some((_, error)) = pairs.iter().find(|(key, _)| key == "error") {
        let detail = pairs
            .iter()
            .find(|(key, _)| key == "error_description")
            .map(|(_, value)| value.as_str())
            .unwrap_or("");
        return Err(describe_callback_error(error, detail));
    }
    let codes: Vec<&str> = pairs
        .iter()
        .filter(|(key, _)| key == "code")
        .map(|(_, value)| value.as_str())
        .collect();
    if codes.len() != 1 || codes[0].is_empty() {
        return Err("ChatGPT did not complete app registration. Try signing in again.".to_string());
    }
    let client_ids: Vec<&str> = pairs
        .iter()
        .filter(|(key, _)| key == "client_id")
        .map(|(_, value)| value.as_str())
        .collect();
    let client_id = match client_ids.len() {
        0 => None,
        1 => Some(client_ids[0].to_string()),
        _ => {
            return Err(
                "ChatGPT did not complete app registration. Try signing in again.".to_string(),
            );
        }
    };
    Ok(Some(OAuthCallback {
        code: codes[0].to_string(),
        client_id,
    }))
}

fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let body = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>jpdf</title><style>body{{font:17px system-ui;max-width:32rem;margin:18vh auto;padding:24px;color:#202123}}h1{{font-size:26px}}</style><h1>jpdf</h1><p>{}</p></html>",
        html_escape(message)
    );
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn parse_query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            (
                util::percent_decode(key).unwrap_or_else(|_| key.to_string()),
                util::percent_decode(value).unwrap_or_else(|_| value.to_string()),
            )
        })
        .collect()
}

fn describe_callback_error(error: &str, detail: &str) -> String {
    match error {
        "access_denied" => {
            if detail.is_empty() {
                "ChatGPT sign-in was cancelled or denied.".to_string()
            } else {
                format!("ChatGPT sign-in was cancelled or denied: {detail}")
            }
        }
        other => {
            if detail.is_empty() {
                format!("ChatGPT sign-in failed ({other}).")
            } else {
                format!("ChatGPT sign-in failed ({other}): {detail}")
            }
        }
    }
}

#[derive(Debug)]
struct OAuthError {
    message: String,
    code: Option<String>,
    network: bool,
    status: Option<u16>,
}

impl OAuthError {
    fn is_invalid_grant(&self) -> bool {
        self.code.as_deref() == Some("invalid_grant")
    }

    fn user_message(&self) -> String {
        if self.network {
            return "Couldn't reach ChatGPT. Check your connection and try again.".to_string();
        }
        if self.is_invalid_grant() {
            return "The ChatGPT sign-in code expired or was already used. Try signing in again."
                .to_string();
        }
        if self.message.is_empty() {
            match self.status {
                Some(status) => format!("ChatGPT returned HTTP {status}."),
                None => "ChatGPT sign-in failed. Try again.".to_string(),
            }
        } else {
            self.message.clone()
        }
    }

    fn is_unusable_refresh_token(&self) -> bool {
        matches!(
            self.code.as_deref(),
            Some(
                "invalid_grant"
                    | "invalid_refresh_token"
                    | "token_expired"
                    | "refresh_token_expired"
                    | "refresh_token_invalidated"
                    | "refresh_token_reused"
            )
        )
    }
}

fn parse_oauth_error(
    status: u16,
    body: &[u8],
    network: bool,
    transport: Option<String>,
) -> OAuthError {
    if network {
        return OAuthError {
            message: String::new(),
            code: None,
            network: true,
            status: None,
        };
    }
    let Ok(json) = serde_json::from_slice::<Value>(body) else {
        return OAuthError {
            message: if status >= 400 {
                String::new()
            } else {
                transport.unwrap_or_else(|| "ChatGPT returned an invalid response.".to_string())
            },
            code: None,
            network: false,
            status: Some(status),
        };
    };
    let mut code = None;
    let mut message = None;
    if let Some(error) = json.get("error") {
        if let Some(text) = error.as_str() {
            code = Some(text.to_string());
        } else if error.is_object() {
            code = error
                .get("code")
                .or_else(|| error.get("type"))
                .and_then(Value::as_str)
                .map(str::to_string);
            message = error
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    if code.is_none() {
        code = json.get("code").and_then(Value::as_str).map(str::to_string);
    }
    if message.is_none() {
        message = json
            .get("error_description")
            .or_else(|| json.get("detail"))
            .or_else(|| json.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    if code.is_none() && status >= 400 {
        code = json
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    let message = match (message, code.as_deref()) {
        (Some(message), _) if !message.is_empty() => message,
        (_, Some("invalid_grant")) => {
            "The ChatGPT sign-in code expired or was already used. Try signing in again."
                .to_string()
        }
        (_, Some("access_denied")) => "ChatGPT sign-in was cancelled or denied.".to_string(),
        _ => String::new(),
    };
    OAuthError {
        message,
        code,
        network: false,
        status: Some(status),
    }
}

fn token_request(
    endpoints: &ChatGptEndpoints,
    params: &[(&str, &str)],
) -> Result<Value, OAuthError> {
    let body_text = util::form_body(params);
    let response = http::request(
        "POST",
        &endpoints.token,
        &[
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Accept", "application/json"),
            ("User-Agent", USER_AGENT),
        ],
        Some(body_text.as_bytes()),
        API_TIMEOUT,
    );
    let response = match response {
        Ok(response) => response,
        Err(_) => {
            return Err(parse_oauth_error(0, b"", true, None));
        }
    };
    if response.status != 200 {
        return Err(parse_oauth_error(
            response.status as u16,
            &response.body,
            false,
            None,
        ));
    }
    serde_json::from_slice(&response.body).map_err(|_| {
        parse_oauth_error(
            response.status as u16,
            &response.body,
            false,
            Some("ChatGPT returned an invalid token response. Try signing in again.".to_string()),
        )
    })
}

#[derive(Clone, Debug)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_at: Option<i64>,
    earliest_refresh_at: Option<i64>,
    scopes: Vec<String>,
}

fn parse_token_response(data: &Value, require_refresh: bool) -> Result<TokenResponse, String> {
    let scope_text = data.get("scope").and_then(Value::as_str).ok_or_else(|| {
        "ChatGPT did not confirm the granted permissions. Please sign in again.".to_string()
    })?;
    let scopes: Vec<String> = scope_text.split_whitespace().map(str::to_string).collect();
    let mut access_token = None;
    let mut refresh_token = None;
    let mut expires_at = None;
    let mut earliest_refresh_at = None;
    let access_value = data.get("access_token").and_then(Value::as_str);
    if let Some(access) = access_value.filter(|value| !value.is_empty()) {
        let token_type = data.get("token_type").and_then(Value::as_str).unwrap_or("");
        let expires_in = data.get("expires_in").and_then(Value::as_f64);
        let needs_refresh = require_refresh || scopes.iter().any(|scope| scope == "offline_access");
        if !token_type.eq_ignore_ascii_case("bearer")
            || !expires_in.is_some_and(|seconds| seconds.is_finite() && seconds > 0.0)
            || data
                .get("refresh_token")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
                && needs_refresh
        {
            return Err(
                "ChatGPT returned incomplete credentials. Please sign in again.".to_string(),
            );
        }
        let expires_in = expires_in.unwrap_or(3600.0) as i64;
        access_token = Some(access.to_string());
        refresh_token = data
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        expires_at = Some(util::now_unix_secs() + expires_in);
        earliest_refresh_at = data.get("earliest_refresh_at").and_then(parse_timestamp_ms);
    } else if require_refresh
        || scopes.iter().any(|scope| scope == "offline_access")
        || scopes.iter().any(|scope| scope == SHARING_SCOPE)
    {
        return Err(
            "ChatGPT did not return the requested credentials. Please sign in again.".to_string(),
        );
    }
    Ok(TokenResponse {
        access_token,
        refresh_token,
        expires_at,
        earliest_refresh_at,
        scopes,
    })
}

fn parse_timestamp_ms(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_f64() {
        return Some((number * 1000.0) as i64);
    }
    let text = value.as_str()?;
    parse_rfc3339_secs(text).map(|seconds| seconds * 1000)
}

fn parse_rfc3339_secs(text: &str) -> Option<i64> {
    // Accepts `YYYY-MM-DDTHH:MM:SS[.frac]Z` (and +00:00), enough for token expiry fields.
    let text = text.trim();
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = text.get(range)?;
        if !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        part.parse::<i64>().ok()
    };
    let year = digits(0..4)?;
    let month = digits(5..7)?;
    let day = digits(8..10)?;
    let hour = digits(11..13)?;
    let minute = digits(14..16)?;
    let second = digits(17..19)?;
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    // Days since Unix epoch (civil date algorithm by Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

#[derive(Debug)]
enum IdentityError {
    Invalid(String),
    Unavailable(String),
}

#[derive(Clone, Debug)]
pub struct VerifiedIdentity {
    pub subject: String,
    pub name: Option<String>,
    pub email: Option<String>,
}

fn verify_id_token(
    endpoints: &ChatGptEndpoints,
    id_token: &str,
    client_id: &str,
    expected_nonce: Option<&str>,
    received_at_ms: Option<i64>,
) -> Result<VerifiedIdentity, IdentityError> {
    let parts: Vec<&str> = id_token.split('.').collect();
    if parts.len() != 3 {
        return Err(IdentityError::Invalid(
            "The ChatGPT identity could not be verified. Please sign in again.".to_string(),
        ));
    }
    let header: Value = util::base64url_decode(parts[0])
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| IdentityError::Invalid("The ChatGPT identity is invalid.".to_string()))?;
    let payload: Value = util::base64url_decode(parts[1])
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| IdentityError::Invalid("The ChatGPT identity is invalid.".to_string()))?;
    let signature = util::base64url_decode(parts[2])
        .map_err(|_| IdentityError::Invalid("The ChatGPT identity is invalid.".to_string()))?;
    let alg = header.get("alg").and_then(Value::as_str).unwrap_or("");
    if alg != "RS256" {
        return Err(IdentityError::Invalid(
            "The ChatGPT identity uses an unsupported signature.".to_string(),
        ));
    }
    let kid = header.get("kid").and_then(Value::as_str);

    let keys = fetch_jwks(endpoints)?;
    let candidates: Vec<&JwkKey> = keys
        .iter()
        .filter(|key| {
            key.kty == "RSA"
                && key.alg.as_deref().is_none_or(|alg| alg == "RS256")
                && key.use_.as_deref().is_none_or(|value| value == "sig")
        })
        .filter(|key| match kid {
            Some(kid) => key.kid.as_deref() == Some(kid),
            None => true,
        })
        .collect();
    if candidates.len() != 1 {
        return Err(IdentityError::Invalid(
            "The ChatGPT identity could not be verified. Please sign in again.".to_string(),
        ));
    }
    let key = candidates[0];
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let valid = crypto::verify_rs256(&key.n, &key.e, signing_input.as_bytes(), &signature)
        .map_err(|_| {
            IdentityError::Unavailable(
                "ChatGPT identity verification is temporarily unavailable.".to_string(),
            )
        })?;
    if !valid {
        return Err(IdentityError::Invalid(
            "The ChatGPT identity could not be verified. Please sign in again.".to_string(),
        ));
    }

    let invalid = || {
        IdentityError::Invalid(
            "The ChatGPT identity could not be verified. Please sign in again.".to_string(),
        )
    };
    let issuer = payload
        .get("iss")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    if issuer != endpoints.issuer {
        return Err(invalid());
    }
    let aud_ok = match payload.get("aud") {
        Some(Value::String(value)) => value == client_id,
        Some(Value::Array(values)) => {
            values.iter().any(|value| value.as_str() == Some(client_id))
                && (values.len() == 1
                    || payload.get("azp").and_then(Value::as_str) == Some(client_id))
        }
        _ => false,
    };
    if !aud_ok {
        return Err(invalid());
    }
    if let Some(azp) = payload.get("azp")
        && azp.as_str() != Some(client_id)
    {
        return Err(invalid());
    }
    let now = received_at_ms
        .map(|ms| ms / 1000)
        .unwrap_or_else(util::now_unix_secs);
    let exp = payload
        .get("exp")
        .and_then(Value::as_i64)
        .ok_or_else(invalid)?;
    if exp <= now - 5 {
        return Err(invalid());
    }
    if payload.get("iat").and_then(Value::as_i64).is_none() {
        return Err(invalid());
    }
    let subject = payload
        .get("sub")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid)?
        .to_string();
    if let Some(expected) = expected_nonce
        && payload.get("nonce").and_then(Value::as_str) != Some(expected)
    {
        return Err(invalid());
    }
    Ok(VerifiedIdentity {
        subject,
        name: payload
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string),
        email: payload
            .get("email")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

struct JwkKey {
    kty: String,
    kid: Option<String>,
    alg: Option<String>,
    use_: Option<String>,
    n: String,
    e: String,
}

fn fetch_jwks(endpoints: &ChatGptEndpoints) -> Result<Vec<JwkKey>, IdentityError> {
    let response = http::get(
        &endpoints.jwks,
        &[("Accept", "application/json"), ("User-Agent", USER_AGENT)],
        Duration::from_secs(15),
    )
    .map_err(|_| {
        IdentityError::Unavailable(
            "ChatGPT identity verification is temporarily unavailable.".to_string(),
        )
    })?;
    if response.status != 200 {
        return Err(IdentityError::Unavailable(
            "ChatGPT identity verification is temporarily unavailable.".to_string(),
        ));
    }
    let data: Value = serde_json::from_slice(&response.body).map_err(|_| {
        IdentityError::Unavailable(
            "ChatGPT identity verification is temporarily unavailable.".to_string(),
        )
    })?;
    let keys = data.get("keys").and_then(Value::as_array).ok_or_else(|| {
        IdentityError::Unavailable(
            "ChatGPT identity verification is temporarily unavailable.".to_string(),
        )
    })?;
    let mut parsed = Vec::new();
    for key in keys {
        let Some(kty) = key.get("kty").and_then(Value::as_str) else {
            continue;
        };
        let Some(n) = key.get("n").and_then(Value::as_str) else {
            continue;
        };
        let Some(e) = key.get("e").and_then(Value::as_str) else {
            continue;
        };
        parsed.push(JwkKey {
            kty: kty.to_string(),
            kid: key.get("kid").and_then(Value::as_str).map(str::to_string),
            alg: key.get("alg").and_then(Value::as_str).map(str::to_string),
            use_: key.get("use").and_then(Value::as_str).map(str::to_string),
            n: n.to_string(),
            e: e.to_string(),
        });
    }
    Ok(parsed)
}

/// Return a valid ChatGPT plan access token for the active profile, refreshing
/// it (and persisting token rotation) when needed.
pub fn access_token(store: &CredentialStore) -> Result<String, String> {
    let endpoints = ChatGptEndpoints::production()?;
    access_token_with(store, &endpoints, None)
}

pub fn access_token_with(
    store: &CredentialStore,
    endpoints: &ChatGptEndpoints,
    profile_id: Option<&str>,
) -> Result<String, String> {
    store.update(|secrets| {
        let id = profile_id
            .map(str::to_string)
            .or_else(|| secrets.active_profile.clone())
            .ok_or_else(|| "Sign in with ChatGPT to continue.".to_string())?;
        let sharing_not_enabled = || {
            "You are signed in, but ChatGPT plan usage is disabled. Enable it in Settings → AI, then try again."
                .to_string()
        };
        let sign_in_required = || "Your ChatGPT connection expired. Sign in again in Settings → AI.".to_string();
        let clear_and_fail = |secrets: &mut AiSecrets, message: String| -> Result<String, String> {
            if let Some(profile) = secrets.profile_mut(&id) {
                profile.clear_credentials(ProfileStatus::ReauthRequired);
            }
            let _ = store.save(secrets);
            Err(message)
        };
        let now_secs = util::now_unix_secs();
        let now_ms = now_secs * 1000;

        let snapshot = secrets.profile(&id).cloned().ok_or_else(sign_in_required)?;
        if snapshot.status != ProfileStatus::Connected {
            return Err(sign_in_required());
        }
        if !snapshot.scopes.iter().any(|scope| scope == SHARING_SCOPE) {
            return Err(sharing_not_enabled());
        }

        // Finish a checkpointed refresh first; this can recover after a crash
        // or a temporary JWKS outage without losing the rotated refresh token.
        if let Some(pending) = snapshot.pending_refresh.clone() {
            match verify_id_token(
                endpoints,
                &pending.id_token,
                &snapshot.client_id,
                None,
                Some(pending.received_at),
            ) {
                Ok(identity) => {
                    if snapshot.subject.as_deref() != Some(identity.subject.as_str()) {
                        return clear_and_fail(
                            secrets,
                            "The refreshed ChatGPT identity does not match this profile. Sign in again."
                                .to_string(),
                        );
                    }
                    if let Some(profile) = secrets.profile_mut(&id) {
                        profile.access_token = Some(pending.access_token);
                        profile.refresh_token = Some(pending.refresh_token);
                        profile.expires_at = pending.expires_at;
                        profile.earliest_refresh_at = pending.earliest_refresh_at;
                        profile.scopes = pending.scopes;
                        profile.profile_id_token = Some(pending.id_token);
                        profile.pending_refresh = None;
                        profile.saved_at = now_secs;
                    }
                }
                Err(IdentityError::Unavailable(message)) => return Err(message),
                Err(IdentityError::Invalid(_)) => return clear_and_fail(secrets, sign_in_required()),
            }
        }

        let current = secrets.profile(&id).cloned().ok_or_else(sign_in_required)?;
        let needs_refresh = current.access_token.is_none()
            || current.expires_at.saturating_sub(60) <= now_secs
            || current.refresh_token.is_none();
        if needs_refresh {
            if let Some(earliest) = current.earliest_refresh_at
                && earliest > now_ms
            {
                return Err("Your ChatGPT connection can't refresh yet. Try again shortly.".to_string());
            }
            let Some(refresh_token) = current.refresh_token.clone() else {
                return clear_and_fail(secrets, sign_in_required());
            };
            let previous_scopes = current.scopes.clone();
            let data = match token_request(
                endpoints,
                &[
                    ("grant_type", "refresh_token"),
                    ("client_id", current.client_id.as_str()),
                    ("refresh_token", refresh_token.as_str()),
                    ("resource", RESOURCE),
                ],
            ) {
                Ok(data) => data,
                Err(error) if error.network => {
                    return Err("Couldn't reach ChatGPT to renew the connection. Check your connection and try again.".to_string());
                }
                Err(error) if error.is_unusable_refresh_token() => {
                    return clear_and_fail(secrets, sign_in_required());
                }
                Err(error) => {
                    if error.status == Some(400) || error.status == Some(401) {
                        return clear_and_fail(secrets, error.user_message());
                    }
                    return Err(error.user_message());
                }
            };
            let mut data_for_parse = data.clone();
            if data.get("scope").is_none()
                && let Some(object) = data_for_parse.as_object_mut()
            {
                object.insert("scope".to_string(), Value::String(previous_scopes.join(" ")));
            }
            let tokens = match parse_token_response(&data_for_parse, true) {
                Ok(tokens) => tokens,
                Err(message) => return clear_and_fail(secrets, message),
            };
            let new_access = tokens.access_token.clone().ok_or_else(sign_in_required)?;
            let new_refresh = tokens.refresh_token.clone().ok_or_else(sign_in_required)?;
            let new_expires = tokens.expires_at.unwrap_or(0);
            let new_id_token = data
                .get("id_token")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            if let Some(id_token) = new_id_token {
                let received_at = util::now_unix_millis();
                // Persist the rotated refresh token before identity verification:
                // a crash or JWKS outage must not lose the only valid replacement.
                if let Some(profile) = secrets.profile_mut(&id) {
                    profile.pending_refresh = Some(PendingRefresh {
                        access_token: new_access.clone(),
                        refresh_token: new_refresh.clone(),
                        expires_at: new_expires,
                        earliest_refresh_at: tokens.earliest_refresh_at,
                        scopes: tokens.scopes.clone(),
                        id_token: id_token.clone(),
                        received_at,
                    });
                    profile.saved_at = now_secs;
                }
                store.save(secrets)?;
                match verify_id_token(
                    endpoints,
                    &id_token,
                    &current.client_id,
                    None,
                    Some(received_at),
                ) {
                    Ok(identity) => {
                        if current.subject.as_deref() != Some(identity.subject.as_str()) {
                            return clear_and_fail(
                                secrets,
                                "The refreshed ChatGPT identity does not match this profile. Sign in again."
                                    .to_string(),
                            );
                        }
                        if let Some(profile) = secrets.profile_mut(&id) {
                            profile.access_token = Some(new_access);
                            profile.refresh_token = Some(new_refresh);
                            profile.expires_at = new_expires;
                            profile.earliest_refresh_at = tokens.earliest_refresh_at;
                            profile.scopes = tokens.scopes;
                            profile.profile_id_token = Some(id_token);
                            profile.pending_refresh = None;
                            profile.saved_at = now_secs;
                        }
                    }
                    Err(IdentityError::Unavailable(message)) => {
                        return Err(format!(
                            "{message} Your connection has been preserved; try again shortly."
                        ));
                    }
                    Err(IdentityError::Invalid(_)) => return clear_and_fail(secrets, sign_in_required()),
                }
            } else if let Some(profile) = secrets.profile_mut(&id) {
                profile.access_token = Some(new_access);
                profile.refresh_token = Some(new_refresh);
                profile.expires_at = new_expires;
                profile.earliest_refresh_at = tokens.earliest_refresh_at;
                profile.scopes = tokens.scopes;
                profile.saved_at = now_secs;
            }
        }

        let final_profile = secrets.profile(&id).cloned().ok_or_else(sign_in_required)?;
        if !final_profile.scopes.iter().any(|scope| scope == SHARING_SCOPE) {
            let _ = store.save(secrets);
            return Err(sharing_not_enabled());
        }
        if final_profile.expires_at <= util::now_unix_secs() {
            let _ = store.save(secrets);
            return Err("Your ChatGPT connection was renewed but the new token already expired. Try the request again.".to_string());
        }
        final_profile.access_token.ok_or_else(sign_in_required)
    })
}

/// Disconnect the active (or given) profile: revoke the renewable session when
/// possible, then clear local credentials while keeping the registration.
pub fn disconnect(
    store: &CredentialStore,
    profile_id: Option<&str>,
) -> Result<Option<String>, String> {
    let endpoints = ChatGptEndpoints::production();
    disconnect_with(store, profile_id, endpoints.as_ref().ok())
}

fn disconnect_with(
    store: &CredentialStore,
    profile_id: Option<&str>,
    endpoints: Option<&ChatGptEndpoints>,
) -> Result<Option<String>, String> {
    let mut revocation_failed = false;
    let result = store.update(|secrets| {
        let id = profile_id
            .map(str::to_string)
            .or_else(|| secrets.active_profile.clone())
            .ok_or_else(|| "No ChatGPT account is connected.".to_string())?;
        let Some(profile) = secrets.profile(&id).cloned() else {
            return Ok(());
        };
        let token = profile
            .pending_refresh
            .as_ref()
            .map(|pending| pending.refresh_token.clone())
            .or_else(|| profile.refresh_token.clone());
        if let Some(token) = token {
            match endpoints
                .and_then(|endpoints| endpoints.revoke.as_ref().map(|revoke| (revoke, endpoints)))
            {
                Some((revoke, endpoints)) => {
                    if !revoke_token(revoke, &profile.client_id, &token) {
                        revocation_failed = true;
                    }
                    let _ = endpoints;
                }
                None => revocation_failed = true,
            }
        }
        if let Some(profile) = secrets.profile_mut(&id) {
            profile.clear_credentials(ProfileStatus::Disconnected);
        }
        Ok(())
    });
    match result {
        Ok(()) if revocation_failed => Ok(Some(
            "Local ChatGPT credentials were removed, but remote sign-out couldn't be confirmed. You can disconnect jpdf in ChatGPT settings.".to_string(),
        )),
        Ok(()) => Ok(None),
        Err(error) => Err(error),
    }
}

fn revoke_token(revoke_url: &str, client_id: &str, refresh_token: &str) -> bool {
    let body = util::form_body(&[
        ("token", refresh_token),
        ("token_type_hint", "refresh_token"),
        ("client_id", client_id),
    ]);
    for attempt in 0..2 {
        let response = http::request(
            "POST",
            revoke_url,
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("User-Agent", USER_AGENT),
            ],
            Some(body.as_bytes()),
            Duration::from_secs(10),
        );
        match response {
            Ok(response) if response.status == 200 => return true,
            Ok(response) if response.status >= 500 && attempt == 0 => {
                std::thread::sleep(Duration::from_millis(300));
            }
            Ok(_) => return false,
            Err(_) if attempt == 0 => {
                std::thread::sleep(Duration::from_millis(300));
            }
            Err(_) => return false,
        }
    }
    false
}

/// Model picker entries for the signed-in ChatGPT account.
pub fn list_models(
    endpoints: &ChatGptEndpoints,
    access_token: &str,
) -> Result<Vec<ModelInfo>, String> {
    let auth = format!("Bearer {access_token}");
    let response = http::get(
        &endpoints.models,
        &[
            ("Authorization", auth.as_str()),
            ("Accept", "application/json"),
            ("User-Agent", USER_AGENT),
        ],
        API_TIMEOUT,
    )?;
    if response.status != 200 {
        return Err(model_error(response.status, &response.body));
    }
    parse_models(&response.body)
}

fn parse_models(body: &[u8]) -> Result<Vec<ModelInfo>, String> {
    let data: Value = serde_json::from_slice(body)
        .map_err(|_| "ChatGPT returned an unexpected model list. Try again.".to_string())?;
    let mut models = Vec::new();
    if let Some(entries) = data.get("models").and_then(Value::as_array) {
        for entry in entries {
            if entry.get("visibility").and_then(Value::as_str) != Some("list") {
                continue;
            }
            let Some(slug) = entry.get("slug").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            let Some(name) = entry
                .get("display_name")
                .and_then(Value::as_str)
                .map(str::trim)
            else {
                continue;
            };
            if slug.is_empty() || name.is_empty() || slug.len() > 200 || name.len() > 200 {
                continue;
            }
            let reasoning_efforts = entry
                .get("supported_reasoning_levels")
                .and_then(Value::as_array)
                .map(|levels| {
                    levels
                        .iter()
                        .filter_map(|level| {
                            level.get("effort").and_then(Value::as_str).map(str::trim)
                        })
                        .filter(|effort| !effort.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            models.push(ModelInfo {
                provider: ProviderId::ChatGpt,
                id: slug.to_string(),
                name: name.to_string(),
                supports_tools: true,
                supports_images: true,
                context_window: entry
                    .get("context_window")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n > 0),
                max_output: None,
                reasoning_efforts,
            });
        }
    }
    Ok(models)
}

fn model_error(status: u32, body: &[u8]) -> String {
    let detail = serde_json::from_slice::<Value>(body).ok().and_then(|json| {
        json.get("error")
            .and_then(|error| error.get("message").or(Some(error)))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                json.get("detail")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
    });
    match detail {
        Some(detail) if !detail.is_empty() => format!("ChatGPT returned HTTP {status}: {detail}"),
        _ => format!("ChatGPT returned HTTP {status}."),
    }
}

/// Validation helper used by the settings UI before saving a profile.
pub fn profile_needs_sign_in(profile: &ChatGptProfile) -> bool {
    profile.status != ProfileStatus::Connected || !profile.sharing_enabled()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::crypto::test_support::SigningKey;
    use std::sync::Arc;

    struct MockHttp {
        url: String,
        requests: Arc<Mutex<Vec<(String, String, String)>>>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockHttp {
        fn start<F>(count: usize, handler: F) -> Self
        where
            F: Fn(&str, &str, &str) -> (u16, String) + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
            let addr = listener.local_addr().unwrap();
            let requests = Arc::new(Mutex::new(Vec::new()));
            let recorded = Arc::clone(&requests);
            let handle = std::thread::spawn(move || {
                for _ in 0..count {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut raw = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        if raw.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => raw.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&raw).to_string();
                    let content_length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    let header_end = raw
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .map(|index| index + 4)
                        .unwrap_or(raw.len());
                    while raw.len() < header_end + content_length {
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => raw.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let request_line = head.lines().next().unwrap_or("");
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or("").to_string();
                    let path = parts.next().unwrap_or("").to_string();
                    let body = String::from_utf8_lossy(&raw[header_end..]).to_string();
                    recorded
                        .lock()
                        .unwrap()
                        .push((method.clone(), path.clone(), body.clone()));
                    let (status, response_body) = handler(&method, &path, &body);
                    let reason = if status == 200 { "OK" } else { "Error" };
                    let head = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response_body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(response_body.as_bytes());
                    let _ = stream.flush();
                }
            });
            Self {
                url: format!("http://{addr}"),
                requests,
                handle: Some(handle),
            }
        }

        fn finish(mut self) -> Vec<(String, String, String)> {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
            self.requests.lock().unwrap().clone()
        }
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jpdf-chatgpt-{name}-{}-{}",
            std::process::id(),
            util::now_unix_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn signed_jwt(key: &SigningKey, header: Value, payload: Value) -> String {
        let header = util::base64url_encode(serde_json::to_string(&header).unwrap().as_bytes());
        let payload = util::base64url_encode(serde_json::to_string(&payload).unwrap().as_bytes());
        let input = format!("{header}.{payload}");
        let signature = key.sign(input.as_bytes());
        format!("{input}.{}", util::base64url_encode(&signature))
    }

    #[test]
    fn dynamic_sign_in_flow_registers_verifies_identity_and_saves_profile() {
        let key = Arc::new(SigningKey::generate());
        let id_token_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&id_token_slot);
        let jwk_n = key.jwk_n.clone();
        let jwk_e = key.jwk_e.clone();
        let server = MockHttp::start(2, move |method, path, body| {
            if method == "GET" && path == "/jwks" {
                let jwks = serde_json::json!({
                    "keys": [{"kty":"RSA","kid":"k1","alg":"RS256","use":"sig","n": jwk_n, "e": jwk_e}]
                });
                (200, jwks.to_string())
            } else if method == "POST" && path == "/oauth/token" {
                assert!(body.contains("grant_type=authorization_code"), "{body}");
                assert!(body.contains("code=one_time_code"), "{body}");
                assert!(body.contains("client_id=oaiapp_test123"), "{body}");
                assert!(body.contains("code_verifier="), "{body}");
                assert!(
                    body.contains("resource=https%3A%2F%2Fapi.openai.com%2Fv1"),
                    "{body}"
                );
                let id_token = slot.lock().unwrap().clone().expect("id token");
                (
                    200,
                    serde_json::json!({
                        "access_token": "access_1",
                        "refresh_token": "refresh_1",
                        "id_token": id_token,
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "scope": SCOPES
                    })
                    .to_string(),
                )
            } else {
                (404, "{}".to_string())
            }
        });
        let endpoints = ChatGptEndpoints {
            issuer: server.url.clone(),
            authorize: format!("{}/authorize", server.url),
            token: format!("{}/oauth/token", server.url),
            revoke: Some(format!("{}/revoke", server.url)),
            jwks: format!("{}/jwks", server.url),
            models: format!("{}/v1/models", server.url),
            responses: format!("{}/v1/responses", server.url),
        };
        let dir = temp_dir("signin");
        let store = CredentialStore::new(&dir);
        let cancel = CancelToken::new();
        let opened: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let opened_closure = Arc::clone(&opened);
        let endpoints_ref = &endpoints;
        let key_closure = Arc::clone(&key);
        let id_token_closure = Arc::clone(&id_token_slot);
        let open_browser = move |url: &str| -> Result<(), String> {
            *opened_closure.lock().unwrap() = Some(url.to_string());
            let prefix = format!("{}?", endpoints_ref.authorize);
            let query = url
                .strip_prefix(&prefix)
                .ok_or_else(|| "unexpected authorize URL".to_string())?;
            let pairs = parse_query_pairs(query);
            let get = |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default()
            };
            assert_eq!(get("client_id"), DYNAMIC_CLIENT_ID);
            assert_eq!(get("agent_name_hint"), APP_NAME);
            assert_eq!(get("response_type"), "code");
            assert_eq!(get("scope"), SCOPES);
            assert_eq!(get("resource"), RESOURCE);
            assert_eq!(get("code_challenge_method"), "S256");
            assert!(get("ext_agent_host_id").starts_with("urn:uuid:"));
            assert!(!get("code_challenge").is_empty());
            let redirect = get("redirect_uri");
            let state = get("state");
            let nonce = get("nonce");
            let now = util::now_unix_secs();
            let id_token = signed_jwt(
                &key_closure,
                serde_json::json!({"alg":"RS256","kid":"k1","typ":"JWT"}),
                serde_json::json!({
                    "iss": endpoints_ref.issuer,
                    "aud": "oaiapp_test123",
                    "sub": "user_123",
                    "email": "reader@example.com",
                    "name": "Reader",
                    "iat": now,
                    "exp": now + 3600,
                    "nonce": nonce
                }),
            );
            *id_token_closure.lock().unwrap() = Some(id_token);
            let callback_host = redirect
                .strip_prefix("http://")
                .ok_or_else(|| "unexpected redirect URI".to_string())?
                .split('/')
                .next()
                .unwrap_or("")
                .to_string();
            if callback_host.is_empty() {
                return Err("unexpected redirect URI".to_string());
            }
            let addr = callback_host;
            let target = format!(
                "{}?code=one_time_code&state={}&client_id=oaiapp_test123",
                redirect,
                util::url_encode(&state)
            );
            std::thread::spawn(move || {
                if let Ok(mut stream) = std::net::TcpStream::connect(&addr) {
                    let path = target
                        .strip_prefix(&format!("http://{addr}"))
                        .unwrap_or("/auth/callback");
                    let request =
                        format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
                    let _ = stream.write_all(request.as_bytes());
                    let _ = stream.flush();
                    let mut buffer = [0u8; 256];
                    let _ = stream.read(&mut buffer);
                }
            });
            Ok(())
        };
        let profile = sign_in_with(
            &store,
            &endpoints,
            SignInOptions::default(),
            &cancel,
            &open_browser,
        )
        .unwrap();
        assert_eq!(profile.status, ProfileStatus::Connected);
        assert_eq!(profile.client_id, "oaiapp_test123");
        assert_eq!(profile.subject.as_deref(), Some("user_123"));
        assert_eq!(profile.email.as_deref(), Some("reader@example.com"));
        assert_eq!(profile.access_token.as_deref(), Some("access_1"));
        assert_eq!(profile.refresh_token.as_deref(), Some("refresh_1"));
        assert!(profile.sharing_enabled());
        let opened = opened.lock().unwrap().clone().unwrap();
        assert!(opened.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A"));
        assert!(opened.contains("code_challenge_method=S256"));
        let saved = store.load().unwrap();
        assert_eq!(saved.active_profile.as_deref(), Some(profile.id.as_str()));
        assert_eq!(saved.profiles.len(), 1);
        assert!(!saved.chatgpt_plan_notice_seen);

        let requests = server.finish();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].1, "/oauth/token");
        assert_eq!(requests[1].0, "GET");
        assert_eq!(requests[1].1, "/jwks");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_rotates_tokens_and_saves_new_credentials() {
        let key = Arc::new(SigningKey::generate());
        let id_token_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let slot = Arc::clone(&id_token_slot);
        let jwk_n = key.jwk_n.clone();
        let jwk_e = key.jwk_e.clone();
        let server = MockHttp::start(2, move |method, path, body| {
            if method == "GET" && path == "/jwks" {
                let jwks = serde_json::json!({
                    "keys": [{"kty":"RSA","kid":"k1","alg":"RS256","use":"sig","n": jwk_n, "e": jwk_e}]
                });
                (200, jwks.to_string())
            } else if method == "POST" && path == "/oauth/token" {
                assert!(body.contains("grant_type=refresh_token"), "{body}");
                assert!(body.contains("refresh_token=old_refresh"), "{body}");
                assert!(body.contains("client_id=oaiapp_test"), "{body}");
                let id_token = slot.lock().unwrap().clone();
                (
                    200,
                    serde_json::json!({
                        "access_token": "new_access",
                        "refresh_token": "new_refresh",
                        "id_token": id_token,
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "scope": SCOPES
                    })
                    .to_string(),
                )
            } else {
                (404, "{}".to_string())
            }
        });
        let endpoints = ChatGptEndpoints {
            issuer: server.url.clone(),
            authorize: format!("{}/authorize", server.url),
            token: format!("{}/oauth/token", server.url),
            revoke: Some(format!("{}/revoke", server.url)),
            jwks: format!("{}/jwks", server.url),
            models: format!("{}/v1/models", server.url),
            responses: format!("{}/v1/responses", server.url),
        };
        let now = util::now_unix_secs();
        let id_token = signed_jwt(
            &key,
            serde_json::json!({"alg":"RS256","kid":"k1","typ":"JWT"}),
            serde_json::json!({
                "iss": endpoints.issuer,
                "aud": "oaiapp_test",
                "sub": "user_1",
                "iat": now,
                "exp": now + 3600
            }),
        );
        *id_token_slot.lock().unwrap() = id_token;
        let dir = temp_dir("refresh");
        let store = CredentialStore::new(&dir);
        store
            .update(|secrets| {
                secrets.active_profile = Some("p1".to_string());
                secrets.profiles.push(ChatGptProfile {
                    id: "p1".to_string(),
                    label: "ChatGPT".to_string(),
                    client_id: "oaiapp_test".to_string(),
                    status: ProfileStatus::Connected,
                    subject: Some("user_1".to_string()),
                    name: Some("Reader".to_string()),
                    email: Some("reader@example.com".to_string()),
                    profile_id_token: None,
                    access_token: Some("old_access".to_string()),
                    refresh_token: Some("old_refresh".to_string()),
                    expires_at: now - 30,
                    earliest_refresh_at: None,
                    scopes: SCOPES.split_whitespace().map(str::to_string).collect(),
                    saved_at: now - 1000,
                    pending_refresh: None,
                });
                Ok(())
            })
            .unwrap();
        let token = access_token_with(&store, &endpoints, None).unwrap();
        assert_eq!(token, "new_access");
        let saved = store.load().unwrap();
        let profile = saved.active_profile().unwrap();
        assert_eq!(profile.access_token.as_deref(), Some("new_access"));
        assert_eq!(profile.refresh_token.as_deref(), Some("new_refresh"));
        assert!(profile.expires_at > now);
        assert!(profile.pending_refresh.is_none());
        assert_eq!(profile.status, ProfileStatus::Connected);
        let requests = server.finish();
        assert_eq!(requests[0].1, "/oauth/token");
        assert_eq!(requests[1].1, "/jwks");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_grant_clears_credentials_and_requires_sign_in() {
        let server = MockHttp::start(1, |_method, path, _body| {
            assert_eq!(path, "/oauth/token");
            (
                400,
                r#"{"error":"invalid_grant","error_description":"refresh token expired"}"#
                    .to_string(),
            )
        });
        let endpoints = ChatGptEndpoints {
            issuer: server.url.clone(),
            authorize: format!("{}/authorize", server.url),
            token: format!("{}/oauth/token", server.url),
            revoke: None,
            jwks: format!("{}/jwks", server.url),
            models: format!("{}/v1/models", server.url),
            responses: format!("{}/v1/responses", server.url),
        };
        let now = util::now_unix_secs();
        let dir = temp_dir("invalid-grant");
        let store = CredentialStore::new(&dir);
        store
            .update(|secrets| {
                secrets.active_profile = Some("p1".to_string());
                secrets.profiles.push(ChatGptProfile {
                    id: "p1".to_string(),
                    label: "ChatGPT".to_string(),
                    client_id: "oaiapp_test".to_string(),
                    status: ProfileStatus::Connected,
                    subject: Some("user_1".to_string()),
                    name: None,
                    email: None,
                    profile_id_token: None,
                    access_token: None,
                    refresh_token: Some("dead_refresh".to_string()),
                    expires_at: now - 30,
                    earliest_refresh_at: None,
                    scopes: SCOPES.split_whitespace().map(str::to_string).collect(),
                    saved_at: now - 1000,
                    pending_refresh: None,
                });
                Ok(())
            })
            .unwrap();
        let error = access_token_with(&store, &endpoints, None).unwrap_err();
        assert!(error.contains("Sign in again"), "{error}");
        let saved = store.load().unwrap();
        let profile = saved.active_profile().unwrap();
        assert_eq!(profile.status, ProfileStatus::ReauthRequired);
        assert!(profile.refresh_token.is_none());
        assert!(profile.access_token.is_none());
        let requests = server.finish();
        assert_eq!(requests.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_id_token_enforces_signature_and_claims() {
        let key = SigningKey::generate();
        let jwk_n = key.jwk_n.clone();
        let jwk_e = key.jwk_e.clone();
        let server = MockHttp::start(6, move |method, path, _body| {
            assert_eq!((method, path), ("GET", "/jwks"));
            let jwks = serde_json::json!({
                "keys": [{
                    "kty": "RSA",
                    "kid": "k1",
                    "alg": "RS256",
                    "use": "sig",
                    "n": jwk_n,
                    "e": jwk_e
                }]
            });
            (200, jwks.to_string())
        });
        let endpoints = ChatGptEndpoints {
            issuer: server.url.clone(),
            authorize: format!("{}/authorize", server.url),
            token: format!("{}/oauth/token", server.url),
            revoke: None,
            jwks: format!("{}/jwks", server.url),
            models: format!("{}/v1/models", server.url),
            responses: format!("{}/v1/responses", server.url),
        };
        let now = util::now_unix_secs();
        let header = serde_json::json!({"alg":"RS256","kid":"k1","typ":"JWT"});
        let payload = |nonce: &str, aud: &str, exp: i64, sub: &str| {
            serde_json::json!({
                "iss": endpoints.issuer,
                "aud": aud,
                "sub": sub,
                "email": "reader@example.com",
                "name": "Reader",
                "iat": now,
                "exp": exp,
                "nonce": nonce
            })
        };
        let valid = signed_jwt(
            &key,
            header.clone(),
            payload("nonce_1", "oaiapp_client", now + 3600, "user_1"),
        );
        let identity =
            verify_id_token(&endpoints, &valid, "oaiapp_client", Some("nonce_1"), None).unwrap();
        assert_eq!(identity.subject, "user_1");
        assert_eq!(identity.email.as_deref(), Some("reader@example.com"));
        assert_eq!(identity.name.as_deref(), Some("Reader"));

        let wrong_nonce = signed_jwt(
            &key,
            header.clone(),
            payload("other", "oaiapp_client", now + 3600, "user_1"),
        );
        assert!(matches!(
            verify_id_token(
                &endpoints,
                &wrong_nonce,
                "oaiapp_client",
                Some("nonce_1"),
                None
            ),
            Err(IdentityError::Invalid(_))
        ));
        let wrong_aud = signed_jwt(
            &key,
            header.clone(),
            payload("nonce_1", "someone_else", now + 3600, "user_1"),
        );
        assert!(matches!(
            verify_id_token(
                &endpoints,
                &wrong_aud,
                "oaiapp_client",
                Some("nonce_1"),
                None
            ),
            Err(IdentityError::Invalid(_))
        ));
        let expired = signed_jwt(
            &key,
            header.clone(),
            payload("nonce_1", "oaiapp_client", now - 60, "user_1"),
        );
        assert!(matches!(
            verify_id_token(&endpoints, &expired, "oaiapp_client", Some("nonce_1"), None),
            Err(IdentityError::Invalid(_))
        ));
        let unknown_kid = signed_jwt(
            &key,
            serde_json::json!({"alg":"RS256","kid":"k9","typ":"JWT"}),
            payload("nonce_1", "oaiapp_client", now + 3600, "user_1"),
        );
        assert!(matches!(
            verify_id_token(
                &endpoints,
                &unknown_kid,
                "oaiapp_client",
                Some("nonce_1"),
                None
            ),
            Err(IdentityError::Invalid(_))
        ));
        let mut tampered = valid.clone();
        let signature_start = tampered.rfind('.').unwrap() + 1;
        let middle = signature_start + (tampered.len() - signature_start) / 2;
        let replacement = if tampered.as_bytes()[middle] == b'A' {
            "B"
        } else {
            "A"
        };
        tampered.replace_range(middle..middle + 1, replacement);
        assert!(matches!(
            verify_id_token(
                &endpoints,
                &tampered,
                "oaiapp_client",
                Some("nonce_1"),
                None
            ),
            Err(IdentityError::Invalid(_))
        ));
        assert_eq!(server.finish().len(), 6);
    }

    #[test]
    fn parses_discovery_and_rejects_other_origins() {
        let data = serde_json::json!({
            "issuer": ISSUER,
            "authorization_endpoint": format!("{ISSUER}/api/accounts/authorize"),
            "token_endpoint": format!("{ISSUER}/api/accounts/oauth/token"),
            "revocation_endpoint": format!("{ISSUER}/api/accounts/oauth/revoke"),
            "jwks_uri": format!("{ISSUER}/.well-known/jwks.json"),
        });
        let endpoints = parse_discovery(
            &data,
            "https://api.openai.com/v1/models",
            "https://api.openai.com/v1/responses",
        )
        .unwrap();
        assert_eq!(endpoints.issuer, ISSUER);
        assert_eq!(
            endpoints.revoke.as_deref(),
            Some("https://auth.openai.com/api/accounts/oauth/revoke")
        );
        let mut bad = data.clone();
        bad["jwks_uri"] = Value::String("https://evil.example/jwks.json".to_string());
        assert!(parse_discovery(&bad, "m", "r").is_err());
        let mut wrong_issuer = data.clone();
        wrong_issuer["issuer"] = Value::String("https://evil.example".to_string());
        assert!(parse_discovery(&wrong_issuer, "m", "r").is_err());
    }

    #[test]
    fn token_response_validation() {
        let data = serde_json::json!({
            "access_token": "access",
            "refresh_token": "refresh",
            "id_token": "id",
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
            "earliest_refresh_at": "2099-01-01T00:00:00Z"
        });
        let tokens = parse_token_response(&data, true).unwrap();
        assert_eq!(tokens.access_token.as_deref(), Some("access"));
        assert_eq!(tokens.refresh_token.as_deref(), Some("refresh"));
        assert!(tokens.scopes.iter().any(|scope| scope == SHARING_SCOPE));
        assert!(tokens.earliest_refresh_at.unwrap() > 4_000_000_000_000);
        let missing_refresh = serde_json::json!({
            "access_token": "access",
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": "openid offline_access"
        });
        assert!(parse_token_response(&missing_refresh, true).is_err());
        let identity_only = serde_json::json!({
            "id_token": "id",
            "scope": "openid profile email"
        });
        let tokens = parse_token_response(&identity_only, false).unwrap();
        assert!(tokens.access_token.is_none());
    }

    #[test]
    fn timestamp_and_rfc3339_parsing() {
        assert_eq!(parse_rfc3339_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_secs("2026-01-01T00:00:00Z"), Some(1767225600));
        assert_eq!(
            parse_timestamp_ms(&serde_json::json!(1234.5)),
            Some(1_234_500)
        );
        assert!(parse_rfc3339_secs("not a date").is_none());
    }

    #[test]
    fn parses_list_models() {
        let body = br#"{
            "models": [
                {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2 Sol", "visibility": "list", "context_window": 128000,
                 "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}, {"effort": "high"}, {"effort": "xhigh"}]},
                {"slug": "hidden-model", "display_name": "Hidden", "visibility": "hidden"},
                {"slug": "gpt-6.1-sol", "display_name": "GPT-6.1 Sol", "visibility": "list"}
            ]
        }"#;
        let models = parse_models(body).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gpt-6.2-sol");
        assert_eq!(models[0].context_window, Some(128000));
        assert_eq!(models[1].context_window, None);
        assert_eq!(models[0].provider, ProviderId::ChatGpt);
        assert!(models[0].supports_tools && models[0].supports_images);
        assert_eq!(
            models[0].reasoning_efforts,
            vec!["low", "medium", "high", "xhigh"]
        );
        assert!(models[1].reasoning_efforts.is_empty());
        assert_eq!(models[1].name, "GPT-6.1 Sol");
    }

    #[test]
    fn parses_oauth_errors() {
        let error = parse_oauth_error(
            400,
            br#"{"error":"invalid_grant","error_description":"expired"}"#,
            false,
            None,
        );
        assert!(error.is_invalid_grant());
        assert!(error.is_unusable_refresh_token());
        let error = parse_oauth_error(
            429,
            br#"{"error":{"code":"rate_limit","message":"Slow down"}}"#,
            false,
            None,
        );
        assert_eq!(error.code.as_deref(), Some("rate_limit"));
        assert_eq!(error.user_message(), "Slow down");
        let error = parse_oauth_error(503, b"<html>down</html>", false, None);
        assert_eq!(error.user_message(), "ChatGPT returned HTTP 503.");
        let error = parse_oauth_error(0, b"", true, None);
        assert!(error.network);
    }

    #[test]
    fn callback_query_parsing_handles_encoding() {
        let pairs = parse_query_pairs(
            "code=abc%2B123&state=s&client_id=oaiapp_x&scope=chatgpt.tokens.use.direct+email",
        );
        assert_eq!(pairs[0], ("code".to_string(), "abc+123".to_string()));
        assert_eq!(pairs[3].1, "chatgpt.tokens.use.direct email");
    }

    #[test]
    fn client_id_validation() {
        assert!(is_valid_client_id("oaiapp_abc-123"));
        assert!(!is_valid_client_id("dynamic_agent_client"));
        assert!(!is_valid_client_id(""));
        assert!(!is_valid_client_id("bad id"));
    }
}
