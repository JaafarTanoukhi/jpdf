//! Update checking and the in-place self-updater (modeled on EtherDrop).
//!
//! Flow: 500 ms after launch, and whenever the user asks from Settings, jpdf
//! asks GitHub for the latest release of `JaafarTanoukhi/jpdf`. Releases are
//! compared as stable `vMAJOR.MINOR.PATCH` versions; an update never installs
//! an older release. A newer release must include the `jpdf.exe` asset.
//!
//! With the user's approval the asset is streamed into a hidden staging folder
//! next to the running executable, verified against GitHub's size, SHA-256
//! digest (when the API supplies one) and an `MZ` header, and then a hidden
//! PowerShell script waits for jpdf to exit, swaps `jpdf.exe` in place
//! (restoring the backup on failure) and starts the new executable again.

use crate::http;
use crate::sha256::{Sha256, hex_digest};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Public GitHub repository that hosts releases and the `jpdf.exe` asset.
pub const GITHUB_REPOSITORY: &str = "JaafarTanoukhi/jpdf";
/// Fixed release asset name the updater downloads (like EtherDrop.exe).
pub const RELEASE_ASSET: &str = "jpdf.exe";
/// Compiled into the binary from `Cargo.toml` (and mirrored in release notes).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Shown offline, on first launch of a version, and after an up-to-date check.
pub const BUNDLED_RELEASE_NOTES: &str = include_str!("../RELEASE_NOTES.md");

/// Inno Setup uninstall entry created by `installer/jpdf.iss` (per-user HKCU).
/// The updater keeps `DisplayVersion` in sync after an in-place update.
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{B6F1D0E2-7A4C-4E39-9C58-3D2A6F8B1E47}_is1";

const API_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// `JPDF_UPDATE_API_URL` overrides the API endpoint for tests/visual checks.
fn release_api_url() -> String {
    if let Ok(url) = std::env::var("JPDF_UPDATE_API_URL") {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    format!("https://api.github.com/repos/{GITHUB_REPOSITORY}/releases/latest")
}

pub fn user_agent() -> String {
    format!("jpdf/{APP_VERSION}")
}

/// Strict `[v]MAJOR.MINOR.PATCH` parsing (same rule as EtherDrop).
pub fn version_tuple(value: &str) -> Result<[u64; 3], String> {
    let parts = value
        .strip_prefix('v')
        .unwrap_or(value)
        .split('.')
        .collect::<Vec<_>>();
    if parts.len() != 3
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(
            "Release versions must use vMAJOR.MINOR.PATCH, for example v1.0.1.".to_string(),
        );
    }
    let mut out = [0u64; 3];
    for (slot, part) in out.iter_mut().zip(parts) {
        *slot = part.parse::<u64>().map_err(|_| {
            "Release versions must use vMAJOR.MINOR.PATCH, for example v1.0.1.".to_string()
        })?;
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestRelease {
    /// Release tag as published, e.g. `v0.2.0`.
    pub version: String,
    pub notes: String,
    pub asset: Option<ReleaseAsset>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DownloadProgress {
    pub done: u64,
    pub total: u64,
    /// Bytes per second over the last reporting interval.
    pub speed: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateState {
    /// Last app version whose release notes have been shown and acknowledged.
    pub seen_version: Option<String>,
}

/// Folder holding `updates.json` (same folder as the library database; honors
/// `JPDF_DATA_DIR`).
pub fn state_path() -> PathBuf {
    crate::storage::data_dir().join("updates.json")
}

pub fn load_update_state() -> UpdateState {
    load_state_from(&state_path())
}

pub fn load_state_from(path: &Path) -> UpdateState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_update_state(state: &UpdateState) -> Result<(), String> {
    save_state_to(&state_path(), state)
}

pub fn save_state_to(path: &Path, state: &UpdateState) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Couldn't save update state: {error}"))?;
    }
    let json = serde_json::to_string(state).map_err(|error| error.to_string())?;
    std::fs::write(path, json).map_err(|error| format!("Couldn't save update state: {error}"))
}

/// Release notes bundled into the executable (works offline).
pub fn bundled_release_notes() -> String {
    BUNDLED_RELEASE_NOTES.trim().to_string()
}

/// Ask GitHub for the latest release. `Ok(None)` means the repository has no
/// releases yet (HTTP 404), which is treated as "no update".
pub fn latest_release() -> Result<Option<LatestRelease>, String> {
    let agent = user_agent();
    let headers = [
        ("Accept", "application/vnd.github+json"),
        ("User-Agent", agent.as_str()),
    ];
    let response = http::get(&release_api_url(), &headers, API_TIMEOUT)?;
    let body = String::from_utf8_lossy(&response.body);
    interpret_release_response(response.status, &body, APP_VERSION)
}

fn interpret_release_response(
    status: u32,
    body: &str,
    current_version: &str,
) -> Result<Option<LatestRelease>, String> {
    if status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        let detail = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|value| {
                value
                    .get("message")
                    .and_then(|m| m.as_str())
                    .map(str::to_string)
            })
            .map(|message| message.trim().to_string())
            .filter(|message| !message.is_empty());
        return Err(match detail {
            Some(detail) => format!("GitHub returned HTTP {status}: {detail}"),
            None => format!("GitHub returned HTTP {status}."),
        });
    }
    parse_release(body, current_version).map(Some)
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

/// Parse the GitHub API `/releases/latest` payload. A newer release without
/// the `jpdf.exe` asset is an error, matching EtherDrop's missing-asset rule.
fn parse_release(body: &str, current_version: &str) -> Result<LatestRelease, String> {
    let raw: RawRelease = serde_json::from_str(body)
        .map_err(|error| format!("Couldn't read GitHub's release information: {error}"))?;
    let tag_version = version_tuple(&raw.tag_name)?;
    let asset = raw
        .assets
        .into_iter()
        .find(|asset| asset.name == RELEASE_ASSET)
        .map(|asset| ReleaseAsset {
            name: asset.name,
            url: asset.browser_download_url,
            size: asset.size,
            digest: asset.digest.filter(|digest| !digest.is_empty()),
        });
    if tag_version > version_tuple(current_version)? && asset.is_none() {
        return Err(format!(
            "The latest release does not contain {RELEASE_ASSET} yet."
        ));
    }
    let notes = raw
        .body
        .as_deref()
        .map(str::trim)
        .filter(|notes| !notes.is_empty())
        .unwrap_or("No update notes were provided.")
        .to_string();
    Ok(LatestRelease {
        version: raw.tag_name,
        notes,
        asset,
    })
}

/// Download `asset` for `current_exe` into a hidden `.jpdf-update-*` folder
/// next to it, verify size/digest/executable header, and return the staging
/// folder. On any error the staging folder is removed before returning.
pub fn download_update(
    asset: &ReleaseAsset,
    current_exe: &Path,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, String> {
    let parent = current_exe
        .parent()
        .ok_or_else(|| "The running executable has no folder for the update.".to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let staging = parent.join(format!(".jpdf-update-{}-{stamp}", std::process::id()));
    std::fs::create_dir(&staging)
        .map_err(|error| format!("Couldn't create the update folder: {error}"))?;
    match download_into(&staging, asset, &mut on_progress) {
        Ok(()) => Ok(staging),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            Err(error)
        }
    }
}

fn download_into(
    staging: &Path,
    asset: &ReleaseAsset,
    on_progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), String> {
    const INCOMPLETE: &str = "The update download is incomplete. Please try again.";
    let download_path = staging.join(RELEASE_ASSET);
    let mut file = std::fs::File::create(&download_path)
        .map_err(|error| format!("Couldn't create the update file: {error}"))?;
    let total = asset.size;
    let mut hasher = Sha256::new();
    let mut done: u64 = 0;
    let mut last_report = Instant::now();
    let mut last_done: u64 = 0;
    on_progress(DownloadProgress {
        done: 0,
        total,
        speed: 0.0,
    });

    let agent = user_agent();
    let headers = [("User-Agent", agent.as_str())];
    let (_status, _bytes) = {
        let mut on_status = |status: u32| -> Result<(), String> {
            if (200..300).contains(&status) {
                Ok(())
            } else {
                Err(format!("GitHub returned HTTP {status}."))
            }
        };
        let mut sink = |chunk: &[u8]| -> Result<(), String> {
            if done.saturating_add(chunk.len() as u64) > total {
                return Err(INCOMPLETE.to_string());
            }
            file.write_all(chunk)
                .map_err(|error| format!("Couldn't save the update download: {error}"))?;
            hasher.update(chunk);
            done += chunk.len() as u64;
            let now = Instant::now();
            let elapsed = now.duration_since(last_report).as_secs_f64();
            if elapsed >= 0.25 || done == total {
                let speed = (done - last_done) as f64 / elapsed.max(0.001);
                on_progress(DownloadProgress { done, total, speed });
                last_report = now;
                last_done = done;
            }
            Ok(())
        };
        http::download(
            &asset.url,
            &headers,
            DOWNLOAD_TIMEOUT,
            &mut on_status,
            &mut sink,
        )?
    };
    drop(file);
    if done != total || done == 0 {
        return Err(INCOMPLETE.to_string());
    }
    if let Some(expected) = &asset.digest {
        let actual = format!("sha256:{}", hex_digest(&hasher.finalize()));
        if expected != &actual {
            return Err("The update checksum does not match the GitHub release.".to_string());
        }
    }
    let mut head = [0u8; 2];
    let mut downloaded = std::fs::File::open(&download_path)
        .map_err(|error| format!("Couldn't open the update download: {error}"))?;
    downloaded
        .read_exact(&mut head)
        .map_err(|_| "The downloaded update is not a Windows executable.".to_string())?;
    if &head != b"MZ" {
        return Err("The downloaded update is not a Windows executable.".to_string());
    }
    Ok(())
}

/// PowerShell literal escaping for single-quoted strings.
fn ps_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

const UPDATER_SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$target = @TARGET@
$staging = @STAGING@
$download = @DOWNLOAD@
$backup = Join-Path $staging 'previous.exe'
$cleanup = $true
try {
    Wait-Process -Id @PID@ -ErrorAction SilentlyContinue
    $replaced = $false
    for ($attempt = 0; $attempt -lt 60; $attempt++) {
        try { Move-Item -LiteralPath $target -Destination $backup; $replaced = $true; break }
        catch { Start-Sleep -Milliseconds 500 }
    }
    if (-not $replaced) { throw 'The current executable is still locked or its folder is not writable.' }
    Move-Item -LiteralPath $download -Destination $target
    $uninstallKey = @UNINSTALL_KEY@
    if (Test-Path -LiteralPath $uninstallKey) {
        try { Set-ItemProperty -LiteralPath $uninstallKey -Name 'DisplayVersion' -Value @VERSION@ -ErrorAction Stop } catch { }
    }
    Start-Process -FilePath $target -WorkingDirectory (Split-Path -LiteralPath $target)
} catch {
    $failure = $_.Exception.Message
    if (Test-Path -LiteralPath $backup) {
        try {
            if (Test-Path -LiteralPath $target) { Remove-Item -LiteralPath $target -Force }
            Move-Item -LiteralPath $backup -Destination $target
        } catch { $cleanup = $false; $failure += "`nPrevious executable retained at: " + $backup }
    }
    Add-Type -AssemblyName System.Windows.Forms
    [System.Windows.Forms.MessageBox]::Show($failure, 'jpdf update failed') | Out-Null
    if (Test-Path -LiteralPath $target) {
        Start-Process -FilePath $target -WorkingDirectory (Split-Path -LiteralPath $target)
    }
} finally {
    if ($cleanup) { Remove-Item -LiteralPath $staging -Recurse -Force }
}
"#;

fn fill_template(template: &str, replacements: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len() + 64);
    let mut rest = template;
    while let Some(position) = rest.find('@') {
        out.push_str(&rest[..position]);
        let candidate = &rest[position..];
        if let Some((placeholder, value)) = replacements
            .iter()
            .find(|(placeholder, _)| candidate.starts_with(placeholder))
        {
            out.push_str(value);
            rest = &candidate[placeholder.len()..];
        } else {
            out.push('@');
            rest = &candidate[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Render the hidden updater script for `staging` replacing `current_exe`.
/// `version` (e.g. `v0.2.0`) is written to the installer's uninstall entry.
pub fn updater_script(staging: &Path, current_exe: &Path, version: &str, pid: u32) -> String {
    let download = staging.join(RELEASE_ASSET);
    let uninstall_key = format!(r"HKCU:\{UNINSTALL_KEY}");
    let replacements = [
        ("@TARGET@", ps_literal(&current_exe.to_string_lossy())),
        ("@STAGING@", ps_literal(&staging.to_string_lossy())),
        ("@DOWNLOAD@", ps_literal(&download.to_string_lossy())),
        ("@UNINSTALL_KEY@", ps_literal(&uninstall_key)),
        ("@VERSION@", ps_literal(version)),
        ("@PID@", pid.to_string()),
    ];
    fill_template(UPDATER_SCRIPT, &replacements)
}

/// Write the updater script into the staging folder and launch it hidden.
/// The caller must then close the app so the script can replace `jpdf.exe`.
pub fn launch_updater(staging: &Path, current_exe: &Path, version: &str) -> Result<(), String> {
    let script_path = staging.join("update.ps1");
    let script = updater_script(staging, current_exe, version, std::process::id());
    // UTF-8 with BOM so Windows PowerShell 5.1 reads non-ASCII paths correctly.
    let mut bytes = Vec::with_capacity(script.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(script.as_bytes());
    std::fs::write(&script_path, bytes)
        .map_err(|error| format!("Couldn't write the update script: {error}"))?;
    spawn_updater(&script_path, current_exe.parent())
}

fn spawn_updater(script: &Path, folder: Option<&Path>) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = std::process::Command::new("powershell.exe");
    command
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(script)
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(folder) = folder {
        command.current_dir(folder);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Couldn't start the updater: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    fn release_json(tag: &str, body: Option<&str>, assets: serde_json::Value) -> String {
        let mut value = serde_json::json!({ "tag_name": tag, "assets": assets });
        if let Some(body) = body {
            value["body"] = serde_json::Value::String(body.to_string());
        }
        value.to_string()
    }

    fn asset_json(name: &str, url: &str, size: usize, digest: Option<&str>) -> serde_json::Value {
        let mut asset = serde_json::json!({
            "name": name,
            "browser_download_url": url,
            "size": size,
        });
        if let Some(digest) = digest {
            asset["digest"] = serde_json::Value::String(digest.to_string());
        }
        asset
    }

    fn sha256_digest(data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(data);
        format!("sha256:{}", hex_digest(&hasher.finalize()))
    }

    #[test]
    fn numeric_versions_and_rejected_tags() {
        assert!(version_tuple("v1.10.0").unwrap() > version_tuple("v1.9.0").unwrap());
        assert_eq!(version_tuple("0.1.0").unwrap(), [0, 1, 0]);
        assert_eq!(version_tuple("v2.0.3").unwrap(), [2, 0, 3]);
        for bad in ["v1.0", "v1.0.1-beta", "latest", "", "v1..2", "v1.0.x"] {
            assert!(version_tuple(bad).is_err(), "{bad} should be rejected");
        }
        assert!(
            version_tuple("v1.0")
                .unwrap_err()
                .contains("vMAJOR.MINOR.PATCH")
        );
    }

    #[test]
    fn new_release_and_no_downgrades() {
        let data = b"MZtest executable";
        let digest = sha256_digest(data);
        let body = release_json(
            "v1.0.1",
            Some("Improved folder transfers."),
            serde_json::json!([asset_json(
                "jpdf.exe",
                "https://github.com/example/jpdf.exe",
                data.len(),
                Some(&digest)
            )]),
        );
        let release = parse_release(&body, "1.0.0").unwrap();
        assert_eq!(release.version, "v1.0.1");
        assert_eq!(release.notes, "Improved folder transfers.");
        let asset = release.asset.unwrap();
        assert_eq!(asset.name, "jpdf.exe");
        assert_eq!(asset.url, "https://github.com/example/jpdf.exe");
        assert_eq!(asset.size, data.len() as u64);
        assert_eq!(asset.digest.as_deref(), Some(digest.as_str()));

        // Same or older versions are still returned so a manual check can show
        // the current notes, but they never require an asset.
        let same = parse_release(
            &release_json("v1.0.0", Some("Old notes"), serde_json::json!([])),
            "1.0.0",
        )
        .unwrap();
        assert_eq!(same.version, "v1.0.0");
        assert_eq!(same.notes, "Old notes");
        assert!(same.asset.is_none());
        let older = parse_release(
            &release_json("v0.9.0", None, serde_json::json!([])),
            "1.0.0",
        )
        .unwrap();
        assert_eq!(older.version, "v0.9.0");
        assert_eq!(older.notes, "No update notes were provided.");
    }

    #[test]
    fn missing_asset_on_newer_release_is_an_error() {
        let body = release_json("v1.0.1", Some("Notes"), serde_json::json!([]));
        let error = parse_release(&body, "1.0.0").unwrap_err();
        assert!(error.contains("does not contain jpdf.exe"), "{error}");
        // A different asset name does not satisfy the requirement.
        let body = release_json(
            "v1.0.1",
            Some("Notes"),
            serde_json::json!([asset_json(
                "jpdf-setup.exe",
                "https://example.test/x",
                10,
                None
            )]),
        );
        assert!(
            parse_release(&body, "1.0.0")
                .unwrap_err()
                .contains("does not contain")
        );
    }

    #[test]
    fn empty_or_missing_body_uses_default_notes() {
        let empty = parse_release(
            &release_json("v1.0.0", Some("   "), serde_json::json!([])),
            "1.0.0",
        )
        .unwrap();
        assert_eq!(empty.notes, "No update notes were provided.");
        let null = parse_release(
            &release_json("v1.0.0", None, serde_json::json!([])),
            "1.0.0",
        )
        .unwrap();
        assert_eq!(null.notes, "No update notes were provided.");
    }

    #[test]
    fn release_response_statuses() {
        assert_eq!(
            interpret_release_response(404, "{}", "1.0.0").unwrap(),
            None
        );
        let forbidden =
            interpret_release_response(403, r#"{"message":"API rate limit exceeded"}"#, "1.0.0")
                .unwrap_err();
        assert!(forbidden.contains("HTTP 403"), "{forbidden}");
        assert!(forbidden.contains("API rate limit exceeded"), "{forbidden}");
        let plain = interpret_release_response(500, "oops", "1.0.0").unwrap_err();
        assert_eq!(plain, "GitHub returned HTTP 500.");
        let ok = interpret_release_response(
            200,
            &release_json("v1.0.1", Some("Notes"), serde_json::json!([])),
            "1.0.0",
        );
        // Missing asset on a newer release still fails at the parse stage.
        assert!(ok.unwrap_err().contains("does not contain"));
        let same = interpret_release_response(
            200,
            &release_json("v1.0.0", Some("Notes"), serde_json::json!([])),
            "1.0.0",
        )
        .unwrap()
        .unwrap();
        assert_eq!(same.version, "v1.0.0");
    }

    #[test]
    fn update_state_persistence() {
        let dir = test_dir("state");
        let path = dir.join("updates.json");
        assert_eq!(load_state_from(&path), UpdateState::default());
        save_state_to(
            &path,
            &UpdateState {
                seen_version: Some("0.1.0".to_string()),
            },
        )
        .unwrap();
        assert_eq!(
            load_state_from(&path),
            UpdateState {
                seen_version: Some("0.1.0".to_string())
            }
        );
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load_state_from(&path), UpdateState::default());
        assert!(state_path().ends_with("updates.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn test_dir(name: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "jpdf-update-test-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct Server {
        base: String,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl Server {
        fn start<F>(connections: usize, handler: F) -> Self
        where
            F: Fn(&str) -> Vec<u8> + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
            let addr = listener.local_addr().expect("test server addr");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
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
                            let text = String::from_utf8_lossy(&buf).to_string();
                            let path = text
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_string();
                            let response = handler(&path);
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
                handle: Some(handle),
            }
        }

        fn finish(mut self) {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn http_response(status: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    fn serve_body(status: &'static str, body: Vec<u8>) -> Server {
        let body = Arc::new(Mutex::new(Some(body)));
        Server::start(1, move |_| {
            let data = body.lock().unwrap().take().unwrap_or_default();
            http_response(status, &data)
        })
    }

    fn asset_for(url: &str, data: &[u8], digest: Option<String>) -> ReleaseAsset {
        ReleaseAsset {
            name: RELEASE_ASSET.to_string(),
            url: url.to_string(),
            size: data.len() as u64,
            digest,
        }
    }

    #[test]
    fn download_writes_and_verifies_asset() {
        let dir = test_dir("download-ok");
        let target = dir.join("jpdf.exe");
        std::fs::write(&target, b"old executable").unwrap();
        let data = b"MZ test executable bytes".repeat(40);
        let digest = sha256_digest(&data);
        let server = serve_body("200 OK", data.clone());
        let asset = asset_for(&format!("{}/asset", server.base), &data, Some(digest));
        let mut progress = Vec::new();
        let staging =
            download_update(&asset, &target, |event| progress.push(event)).expect("download");
        assert!(staging.starts_with(&dir));
        assert!(
            staging
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".jpdf-update-")
        );
        assert_eq!(std::fs::read(staging.join("jpdf.exe")).unwrap(), data);
        assert_eq!(std::fs::read(&target).unwrap(), b"old executable");
        assert_eq!(progress.first().unwrap().done, 0);
        assert_eq!(progress.first().unwrap().total, data.len() as u64);
        let last = progress.last().unwrap();
        assert_eq!(last.done, data.len() as u64);
        assert_eq!(last.total, data.len() as u64);
        assert!(last.speed >= 0.0);
        server.finish();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_rejects_bad_data_and_cleans_up() {
        let dir = test_dir("download-bad");
        let target = dir.join("jpdf.exe");
        std::fs::write(&target, b"old").unwrap();
        let check_cleaned = |dir: &Path, target: &Path| {
            let entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            assert_eq!(entries, vec![target.to_path_buf()]);
        };

        // Wrong checksum: valid size and MZ header, digest of different bytes.
        let data = b"MZgood executable".to_vec();
        let server = serve_body("200 OK", data.clone());
        let asset = asset_for(
            &format!("{}/asset", server.base),
            &data,
            Some(sha256_digest(b"other")),
        );
        let error = download_update(&asset, &target, |_| {}).unwrap_err();
        assert!(error.contains("checksum does not match"), "{error}");
        check_cleaned(&dir, &target);
        server.finish();

        // Not a Windows executable.
        let data = b"XXnot an executable".to_vec();
        let server = serve_body("200 OK", data.clone());
        let asset = asset_for(&format!("{}/asset", server.base), &data, None);
        let error = download_update(&asset, &target, |_| {}).unwrap_err();
        assert!(error.contains("not a Windows executable"), "{error}");
        check_cleaned(&dir, &target);
        server.finish();

        // Incomplete: release says more bytes than the response contains.
        let data = b"MZshort".to_vec();
        let server = serve_body("200 OK", data.clone());
        let mut asset = asset_for(&format!("{}/asset", server.base), &data, None);
        asset.size += 50;
        let error = download_update(&asset, &target, |_| {}).unwrap_err();
        assert!(error.contains("incomplete"), "{error}");
        check_cleaned(&dir, &target);
        server.finish();

        // Larger than the release asset.
        let data = b"MZthis response is too long".to_vec();
        let server = serve_body("200 OK", data.clone());
        let mut asset = asset_for(&format!("{}/asset", server.base), &data, None);
        asset.size -= 4;
        let error = download_update(&asset, &target, |_| {}).unwrap_err();
        assert!(error.contains("incomplete"), "{error}");
        check_cleaned(&dir, &target);
        server.finish();

        // HTTP error from the asset host.
        let server = serve_body("404 Not Found", b"missing".to_vec());
        let asset = asset_for(&format!("{}/asset", server.base), b"MZx", None);
        let error = download_update(&asset, &target, |_| {}).unwrap_err();
        assert_eq!(error, "GitHub returned HTTP 404.");
        check_cleaned(&dir, &target);
        server.finish();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn updater_script_quotes_paths_and_swaps_exe() {
        let staging = Path::new(r"C:\Users\O'Brien\AppData\Local\Programs\jpdf\.jpdf-update-1");
        let target = Path::new(r"C:\Users\O'Brien\AppData\Local\Programs\jpdf\jpdf.exe");
        let script = updater_script(staging, target, "v0.2.0", 4242);
        assert!(
            !script.contains('@'),
            "all placeholders must be substituted: {script}"
        );
        assert!(
            script.contains(r"$target = 'C:\Users\O''Brien\AppData\Local\Programs\jpdf\jpdf.exe'")
        );
        assert!(script.contains(
            r"$staging = 'C:\Users\O''Brien\AppData\Local\Programs\jpdf\.jpdf-update-1'"
        ));
        assert!(script.contains(
            r"$download = 'C:\Users\O''Brien\AppData\Local\Programs\jpdf\.jpdf-update-1\jpdf.exe'"
        ));
        assert!(script.contains("Wait-Process -Id 4242 -ErrorAction SilentlyContinue"));
        assert!(script.contains("Move-Item -LiteralPath $target -Destination $backup"));
        assert!(script.contains("Move-Item -LiteralPath $download -Destination $target"));
        assert!(script.contains("-Destination $backup"));
        assert!(script.contains("Move-Item -LiteralPath $backup -Destination $target"));
        assert!(script.contains("'jpdf update failed'"));
        assert!(script.contains("-Value 'v0.2.0'"));
        assert!(script.contains(&format!(r"HKCU:\{UNINSTALL_KEY}")));
        assert!(script.contains("Remove-Item -LiteralPath $staging -Recurse -Force"));
        assert!(script.contains("Start-Process -FilePath $target"));

        // Placeholder-like text inside a user path is not substituted again.
        let tricky_target = Path::new(r"C:\Users\@VERSION@\@PID@\@TARGET@\jpdf.exe");
        let script = updater_script(staging, tricky_target, "v0.3.0", 7);
        assert!(script.contains(r"$target = 'C:\Users\@VERSION@\@PID@\@TARGET@\jpdf.exe'"));
        assert!(script.contains("Wait-Process -Id 7 -ErrorAction SilentlyContinue"));
        assert!(script.contains("-Value 'v0.3.0'"));
    }
}
