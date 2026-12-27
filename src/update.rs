//! Update checking and the in-place self-updater (modeled on EtherDrop).
//!
//! Flow: 500 ms after launch, and whenever the user asks from Settings, jpdf
//! asks GitHub for the latest release of `JaafarTanoukhi/jpdf`. Releases are
//! compared as stable `vMAJOR.MINOR.PATCH` versions; an update never installs
//! an older release. A newer release must include the `jpdf.exe` asset.
//!
//! With the user's approval the updater prefers chained binary patches
//! (`jpdf-patch-v<source>-to-v<target>.bin`, one per release from the previous
//! version). Each step is downloaded into a hidden staging folder next to the
//! running executable, verified against GitHub's size/SHA-256 digest, applied
//! to the current exe bytes, and the next patch's source hash must match the
//! reconstructed file. When the installed version is too old for a complete
//! chain, the patches would download at least as many bytes as the full exe, or
//! any patch check fails, it falls back to the full `jpdf.exe` asset.
//! The final exe is verified against GitHub's size and SHA-256 digest and an
//! `MZ` header, then a hidden PowerShell script waits for jpdf to exit, swaps
//! `jpdf.exe` in place (restoring the backup on failure) and starts the new
//! executable again.

use crate::http;
use crate::patch;
use crate::sha256::{Sha256, hex_digest};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Public GitHub repository that hosts releases and the `jpdf.exe` asset.
pub const GITHUB_REPOSITORY: &str = "JaafarTanoukhi/jpdf";
/// Fixed release asset name the updater downloads (like EtherDrop.exe).
pub const RELEASE_ASSET: &str = "jpdf.exe";
/// Binary patch asset prefix/suffix; full name:
/// `jpdf-patch-v<source>-to-v<target>.bin`.
pub const PATCH_ASSET_PREFIX: &str = "jpdf-patch-";
pub const PATCH_ASSET_SUFFIX: &str = ".bin";
/// Compiled into the binary from `Cargo.toml` (and mirrored in release notes).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Shown offline, on first launch of a version, and after an up-to-date check.
pub const BUNDLED_RELEASE_NOTES: &str = include_str!("../RELEASE_NOTES.md");

/// Inno Setup uninstall entry created by `installer/jpdf.iss` (per-user HKCU).
/// The updater keeps `DisplayVersion` in sync after an in-place update.
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{B6F1D0E2-7A4C-4E39-9C58-3D2A6F8B1E47}_is1";

const API_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// `JPDF_UPDATE_API_URL` overrides the latest-release endpoint for tests/visual
/// checks; the releases list (used for multi-step patch chains) is derived from
/// it (`.../releases/latest` -> `.../releases?per_page=100`) unless
/// `JPDF_UPDATE_RELEASES_URL` overrides that endpoint too.
fn release_api_url() -> String {
    if let Ok(url) = std::env::var("JPDF_UPDATE_API_URL") {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    format!("https://api.github.com/repos/{GITHUB_REPOSITORY}/releases/latest")
}

fn release_list_api_url() -> String {
    if let Ok(url) = std::env::var("JPDF_UPDATE_RELEASES_URL") {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(url) = std::env::var("JPDF_UPDATE_API_URL") {
        let trimmed = url.trim();
        if let Some(prefix) = trimmed.strip_suffix("/latest") {
            return format!("{prefix}?per_page=100");
        }
    }
    format!("https://api.github.com/repos/{GITHUB_REPOSITORY}/releases?per_page=100")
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

/// Canonical bare version string for a parsed version tuple (`1.2.3`).
fn format_version(version: [u64; 3]) -> String {
    format!("{}.{}.{}", version[0], version[1], version[2])
}

/// Release asset name for the binary patch from `source_version` to
/// `target_version` (a leading `v` is ignored).
pub fn patch_asset_name(source_version: &str, target_version: &str) -> String {
    format!(
        "{PATCH_ASSET_PREFIX}v{}-to-v{}{PATCH_ASSET_SUFFIX}",
        source_version.trim().trim_start_matches('v'),
        target_version.trim().trim_start_matches('v')
    )
}

/// Parse `jpdf-patch-v<source>-to-v<target>.bin` into source/target versions.
fn parse_patch_asset_name(name: &str) -> Option<([u64; 3], [u64; 3])> {
    let rest = name
        .strip_prefix(PATCH_ASSET_PREFIX)?
        .strip_suffix(PATCH_ASSET_SUFFIX)?;
    let (source, target) = rest.split_once("-to-")?;
    let source = version_tuple(source.strip_prefix('v')?).ok()?;
    let target = version_tuple(target.strip_prefix('v')?).ok()?;
    (source < target).then_some((source, target))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub digest: Option<String>,
}

/// One binary patch asset published on a release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchAsset {
    pub source_version: [u64; 3],
    pub target_version: [u64; 3],
    pub asset: ReleaseAsset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestRelease {
    /// Release tag as published, e.g. `v0.2.0`.
    pub version: String,
    pub notes: String,
    pub asset: Option<ReleaseAsset>,
    /// Patch assets published on this release; normally one from the previous
    /// release's version.
    pub patch_assets: Vec<PatchAsset>,
}

/// One step of a verified patch chain.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PatchStep {
    source_version: [u64; 3],
    target_version: [u64; 3],
    asset: ReleaseAsset,
}

/// Minimal release record used to assemble multi-release patch chains.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ReleaseInfo {
    version: [u64; 3],
    patch_assets: Vec<PatchAsset>,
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
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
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

impl RawAsset {
    fn into_release_asset(self) -> ReleaseAsset {
        ReleaseAsset {
            name: self.name,
            url: self.browser_download_url,
            size: self.size,
            digest: self.digest.filter(|digest| !digest.is_empty()),
        }
    }
}

/// Split a release's assets into the full executable and its binary patches.
fn release_assets(assets: Vec<RawAsset>) -> (Option<ReleaseAsset>, Vec<PatchAsset>) {
    let mut main = None;
    let mut patches = Vec::new();
    for raw in assets {
        let asset = raw.into_release_asset();
        if asset.name == RELEASE_ASSET {
            if main.is_none() {
                main = Some(asset);
            }
        } else if let Some((source_version, target_version)) = parse_patch_asset_name(&asset.name) {
            patches.push(PatchAsset {
                source_version,
                target_version,
                asset,
            });
        }
    }
    (main, patches)
}

/// Parse the GitHub API `/releases/latest` payload. A newer release without
/// the `jpdf.exe` asset is an error, matching EtherDrop's missing-asset rule.
fn parse_release(body: &str, current_version: &str) -> Result<LatestRelease, String> {
    let raw: RawRelease = serde_json::from_str(body)
        .map_err(|error| format!("Couldn't read GitHub's release information: {error}"))?;
    let tag_version = version_tuple(&raw.tag_name)?;
    let (asset, patch_assets) = release_assets(raw.assets);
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
        patch_assets,
    })
}

/// Parse the GitHub API `/releases` list for patch-chain discovery. Drafts,
/// prereleases and non-semver tags are ignored; releases with no patch assets
/// still participate so a missing intermediate release breaks the chain
/// cleanly (falling back to the full executable).
fn parse_release_list(body: &str) -> Result<Vec<ReleaseInfo>, String> {
    let raw: Vec<RawRelease> = serde_json::from_str(body)
        .map_err(|error| format!("Couldn't read GitHub's release list: {error}"))?;
    let mut releases = Vec::new();
    for release in raw {
        if release.draft || release.prerelease {
            continue;
        }
        let Ok(version) = version_tuple(&release.tag_name) else {
            continue;
        };
        let (_, patch_assets) = release_assets(release.assets);
        releases.push(ReleaseInfo {
            version,
            patch_assets,
        });
    }
    Ok(releases)
}

fn fetch_release_list() -> Result<Vec<ReleaseInfo>, String> {
    let agent = user_agent();
    let headers = [
        ("Accept", "application/vnd.github+json"),
        ("User-Agent", agent.as_str()),
    ];
    let response = http::get(&release_list_api_url(), &headers, API_TIMEOUT)?;
    let body = String::from_utf8_lossy(&response.body);
    if response.status == 404 {
        return Ok(Vec::new());
    }
    if !(200..300).contains(&response.status) {
        let detail = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|value| {
                value
                    .get("message")
                    .and_then(|message| message.as_str())
                    .map(str::to_string)
            })
            .map(|message| message.trim().to_string())
            .filter(|message| !message.is_empty());
        return Err(match detail {
            Some(detail) => format!("GitHub returned HTTP {}: {detail}", response.status),
            None => format!("GitHub returned HTTP {}.", response.status),
        });
    }
    parse_release_list(&body)
}

/// Walk releases from `current` to `latest`, requiring a patch asset on each
/// target release whose source matches the previous step's target version.
/// Returns an empty chain when any step is missing.
fn build_patch_chain(
    current: [u64; 3],
    latest: [u64; 3],
    releases: &[ReleaseInfo],
) -> Vec<PatchStep> {
    if current >= latest {
        return Vec::new();
    }
    let mut relevant: Vec<&ReleaseInfo> = releases
        .iter()
        .filter(|release| release.version > current && release.version <= latest)
        .collect();
    relevant.sort_by_key(|release| release.version);
    let mut chain = Vec::new();
    let mut at = current;
    while at < latest {
        let Some(step) = relevant.iter().find_map(|release| {
            release
                .patch_assets
                .iter()
                .find(|patch| {
                    patch.source_version == at
                        && patch.target_version == release.version
                        && patch.target_version > at
                        && patch.target_version <= latest
                })
                .map(|patch| PatchStep {
                    source_version: patch.source_version,
                    target_version: patch.target_version,
                    asset: patch.asset.clone(),
                })
        }) else {
            return Vec::new();
        };
        at = step.target_version;
        chain.push(step);
        if chain.len() > 64 {
            return Vec::new();
        }
    }
    chain
}

/// Resolve the patch chain from the running version to `release`, using the
/// latest release payload directly for a one-step update and the releases list
/// for multi-version chains.
fn resolve_patch_chain(current: &str, release: &LatestRelease) -> Vec<PatchStep> {
    resolve_patch_chain_with(current, release, fetch_release_list)
}

fn resolve_patch_chain_with(
    current: &str,
    release: &LatestRelease,
    fetch_releases: impl FnOnce() -> Result<Vec<ReleaseInfo>, String>,
) -> Vec<PatchStep> {
    let Ok(current) = version_tuple(current) else {
        return Vec::new();
    };
    let Ok(latest) = version_tuple(&release.version) else {
        return Vec::new();
    };
    if current >= latest {
        return Vec::new();
    }
    if let Some(patch) = release
        .patch_assets
        .iter()
        .find(|patch| patch.source_version == current && patch.target_version == latest)
    {
        return vec![PatchStep {
            source_version: current,
            target_version: latest,
            asset: patch.asset.clone(),
        }];
    }
    if release.patch_assets.is_empty() {
        return Vec::new();
    }
    match fetch_releases() {
        Ok(releases) => build_patch_chain(current, latest, &releases),
        Err(_) => Vec::new(),
    }
}

/// Download `asset` for `current_exe` into a hidden `.jpdf-update-*` folder
/// next to it, verify size/digest/executable header, and return the staging
/// folder. On any error the staging folder is removed before returning.
fn create_staging(current_exe: &Path) -> Result<PathBuf, String> {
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
    Ok(staging)
}

fn clean_staging(staging: &Path) {
    if let Ok(read) = std::fs::read_dir(staging) {
        for entry in read.flatten() {
            let path = entry.path();
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
}

/// Download `asset` for `current_exe` into a hidden `.jpdf-update-*` folder
/// next to it, verify size/digest/executable header, and return the staging
/// folder. On any error the staging folder is removed before returning.
pub fn download_update(
    asset: &ReleaseAsset,
    current_exe: &Path,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, String> {
    let staging = create_staging(current_exe)?;
    match download_into(&staging, asset, &mut on_progress) {
        Ok(()) => Ok(staging),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            Err(error)
        }
    }
}

/// Sum a chain's download size, rejecting empty chains, zero-sized steps and
/// overflow so malformed metadata always prefers the full executable.
fn patch_chain_total(chain: &[PatchStep]) -> Option<u64> {
    if chain.is_empty() || chain.iter().any(|step| step.asset.size == 0) {
        return None;
    }
    chain
        .iter()
        .try_fold(0u64, |total, step| total.checked_add(step.asset.size))
}

/// True when the whole patch chain transfers fewer bytes than downloading the
/// full executable asset.
fn patch_chain_is_smaller(chain: &[PatchStep], full_size: u64) -> bool {
    patch_chain_total(chain).is_some_and(|total| total < full_size)
}

/// Download the update for `release`, preferring a verified chain of binary
/// patches from `APP_VERSION` whose total size is smaller than the full
/// `jpdf.exe` asset. Falls back to the full asset when the chain is missing,
/// not smaller, or any patch step fails validation.
pub fn download_update_for_release(
    release: &LatestRelease,
    current_exe: &Path,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, String> {
    let Some(asset) = release.asset.as_ref() else {
        return Err(format!(
            "The latest release does not contain {RELEASE_ASSET} yet."
        ));
    };
    let staging = create_staging(current_exe)?;
    let result = (|| -> Result<(), String> {
        let chain = resolve_patch_chain(APP_VERSION, release);
        if patch_chain_is_smaller(&chain, asset.size)
            && let Ok(current) = std::fs::read(current_exe)
            && apply_patch_chain(&staging, current, release, &chain, &mut on_progress).is_ok()
        {
            return Ok(());
        }
        clean_staging(&staging);
        download_into(&staging, asset, &mut on_progress)
    })();
    match result {
        Ok(()) => Ok(staging),
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            Err(error)
        }
    }
}

fn apply_patch_chain(
    staging: &Path,
    mut current: Vec<u8>,
    release: &LatestRelease,
    chain: &[PatchStep],
    on_progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), String> {
    let Some(full_asset) = release.asset.as_ref() else {
        return Err(format!(
            "The latest release does not contain {RELEASE_ASSET} yet."
        ));
    };
    let Some(total) = patch_chain_total(chain) else {
        return Err("The update patch chain is invalid.".to_string());
    };
    let mut expected_source = chain[0].source_version;
    let mut base = 0u64;
    for (index, step) in chain.iter().enumerate() {
        if step.source_version != expected_source {
            return Err("The update patch chain is broken.".to_string());
        }
        let patch_path = staging.join(format!(".jpdf-patch-{index}.bin"));
        {
            let mut report = |progress: DownloadProgress| {
                on_progress(DownloadProgress {
                    done: base.saturating_add(progress.done),
                    total,
                    speed: progress.speed,
                });
            };
            download_asset_to(&step.asset, &patch_path, &mut report)?;
        }
        let patch_bytes = std::fs::read(&patch_path)
            .map_err(|error| format!("Couldn't read the update patch: {error}"))?;
        let _ = std::fs::remove_file(&patch_path);
        let metadata = patch::patch_metadata(&patch_bytes)?;
        if metadata.source_version != format_version(step.source_version)
            || metadata.target_version != format_version(step.target_version)
        {
            return Err("The update patch is for another version.".to_string());
        }
        if index + 1 == chain.len() && metadata.target_size != full_asset.size {
            return Err("The update patch produced an unexpected file size.".to_string());
        }
        current = patch::apply_patch(&current, &patch_bytes)?;
        base = base.saturating_add(step.asset.size);
        expected_source = step.target_version;
    }
    let latest = version_tuple(&release.version)?;
    if expected_source != latest {
        return Err("The update patch chain is incomplete.".to_string());
    }
    if current.len() as u64 != full_asset.size {
        return Err("The update patch produced an unexpected file size.".to_string());
    }
    if let Some(expected) = &full_asset.digest {
        let actual = format!("sha256:{}", hex_digest(&patch::sha256_bytes(&current)));
        if expected != &actual {
            return Err("The update checksum does not match the GitHub release.".to_string());
        }
    }
    if current.len() < 2 || &current[..2] != b"MZ" {
        return Err("The downloaded update is not a Windows executable.".to_string());
    }
    let download_path = staging.join(RELEASE_ASSET);
    std::fs::write(&download_path, &current)
        .map_err(|error| format!("Couldn't save the update download: {error}"))?;
    Ok(())
}

fn download_asset_to(
    asset: &ReleaseAsset,
    dest: &Path,
    on_progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), String> {
    const INCOMPLETE: &str = "The update download is incomplete. Please try again.";
    let mut file = std::fs::File::create(dest)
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
    Ok(())
}

fn download_into(
    staging: &Path,
    asset: &ReleaseAsset,
    on_progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), String> {
    let download_path = staging.join(RELEASE_ASSET);
    download_asset_to(asset, &download_path, on_progress)?;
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

    fn sample_executable(len: usize, seed: u64) -> Vec<u8> {
        let mut data = Vec::with_capacity(len);
        data.extend_from_slice(b"MZ");
        let mut state = seed.max(1);
        while data.len() < len {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            data.push((state >> 33) as u8);
        }
        data.truncate(len);
        data
    }

    #[test]
    fn patch_asset_names_and_release_metadata() {
        assert_eq!(
            patch_asset_name("v1.0.1", "1.0.2"),
            "jpdf-patch-v1.0.1-to-v1.0.2.bin"
        );
        assert_eq!(
            parse_patch_asset_name("jpdf-patch-v1.0.1-to-v1.0.2.bin"),
            Some(([1, 0, 1], [1, 0, 2]))
        );
        assert!(parse_patch_asset_name("jpdf-patch-v1.0.2-to-v1.0.1.bin").is_none());
        assert!(parse_patch_asset_name("jpdf-patch-v1.0.1-to-v1.0.1.bin").is_none());
        assert!(parse_patch_asset_name("jpdf-patch-bad.bin").is_none());
        assert!(parse_patch_asset_name("jpdf.exe").is_none());

        let patch_data = b"patchbytes";
        let body = release_json(
            "v1.0.2",
            Some("Notes"),
            serde_json::json!([
                asset_json("jpdf.exe", "https://example.test/jpdf.exe", 100, None),
                asset_json(
                    "jpdf-patch-v1.0.1-to-v1.0.2.bin",
                    "https://example.test/patch",
                    patch_data.len(),
                    Some(&sha256_digest(patch_data)),
                ),
                asset_json("jpdf-patch-bad.bin", "https://example.test/bad", 1, None),
            ]),
        );
        let release = parse_release(&body, "1.0.1").unwrap();
        assert_eq!(release.patch_assets.len(), 1);
        let patch = &release.patch_assets[0];
        assert_eq!(patch.source_version, [1, 0, 1]);
        assert_eq!(patch.target_version, [1, 0, 2]);
        assert_eq!(patch.asset.name, "jpdf-patch-v1.0.1-to-v1.0.2.bin");
        assert_eq!(patch.asset.url, "https://example.test/patch");
        assert_eq!(patch.asset.size, patch_data.len() as u64);

        let direct = resolve_patch_chain("1.0.1", &release);
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].source_version, [1, 0, 1]);
        assert_eq!(direct[0].target_version, [1, 0, 2]);

        let older = resolve_patch_chain_with("1.0.0", &release, || Ok(Vec::new()));
        assert!(older.is_empty());
    }

    #[test]
    fn patch_chain_walks_intermediate_releases() {
        let release_entry = |tag: &str, patch_name: Option<&str>| {
            let mut assets = vec![asset_json(
                "jpdf.exe",
                &format!("https://example.test/{tag}/jpdf.exe"),
                100,
                None,
            )];
            if let Some(name) = patch_name {
                assets.push(asset_json(
                    name,
                    &format!("https://example.test/{tag}/patch"),
                    10,
                    None,
                ));
            }
            serde_json::json!({
                "tag_name": tag,
                "draft": false,
                "prerelease": false,
                "assets": assets,
            })
        };
        let list = serde_json::to_string(&serde_json::json!([
            release_entry("v1.0.4", Some("jpdf-patch-v1.0.3-to-v1.0.4.bin")),
            release_entry("v1.0.3", Some("jpdf-patch-v1.0.2-to-v1.0.3.bin")),
            release_entry("v1.0.2", Some("jpdf-patch-v1.0.1-to-v1.0.2.bin")),
            release_entry("v1.0.1", None),
        ]))
        .unwrap();
        let releases = parse_release_list(&list).unwrap();
        let chain = build_patch_chain([1, 0, 1], [1, 0, 4], &releases);
        assert_eq!(chain.len(), 3);
        let sources: Vec<_> = chain.iter().map(|step| step.source_version).collect();
        let targets: Vec<_> = chain.iter().map(|step| step.target_version).collect();
        assert_eq!(sources, vec![[1, 0, 1], [1, 0, 2], [1, 0, 3]]);
        assert_eq!(targets, vec![[1, 0, 2], [1, 0, 3], [1, 0, 4]]);
        assert_eq!(chain[0].asset.url, "https://example.test/v1.0.2/patch");
        assert_eq!(chain[2].asset.url, "https://example.test/v1.0.4/patch");

        // A gap in the chain (no patch from 1.0.0) falls back to the full exe.
        assert!(build_patch_chain([1, 0, 0], [1, 0, 4], &releases).is_empty());
        let broken = parse_release_list(
            &serde_json::to_string(&serde_json::json!([
                release_entry("v1.0.3", Some("jpdf-patch-v1.0.2-to-v1.0.3.bin")),
                release_entry("v1.0.2", None),
                release_entry("v1.0.1", None),
            ]))
            .unwrap(),
        )
        .unwrap();
        assert!(build_patch_chain([1, 0, 1], [1, 0, 3], &broken).is_empty());

        // Drafts and prereleases never participate in a chain.
        let mut draft = release_entry("v1.0.5", Some("jpdf-patch-v1.0.4-to-v1.0.5.bin"));
        draft["draft"] = serde_json::Value::Bool(true);
        let mut pre = release_entry("v1.0.6", Some("jpdf-patch-v1.0.5-to-v1.0.6.bin"));
        pre["prerelease"] = serde_json::Value::Bool(true);
        let filtered =
            parse_release_list(&serde_json::to_string(&serde_json::json!([draft, pre])).unwrap())
                .unwrap();
        assert!(filtered.is_empty());

        // A latest release with only its previous patch forces the releases
        // list lookup for older installs.
        let latest_body =
            release_entry("v1.0.4", Some("jpdf-patch-v1.0.3-to-v1.0.4.bin")).to_string();
        let latest = parse_release(&latest_body, "1.0.1").unwrap();
        let resolved = resolve_patch_chain_with("1.0.1", &latest, || Ok(releases.clone()));
        assert_eq!(resolved.len(), 3);
        assert_eq!(resolved[0].source_version, [1, 0, 1]);
        assert_eq!(resolved[2].target_version, [1, 0, 4]);
    }

    #[test]
    fn patch_chain_download_applies_steps_and_progress() {
        let dir = test_dir("patch-chain");
        let staging = dir.join(".jpdf-update-test");
        std::fs::create_dir(&staging).unwrap();
        let old = sample_executable(8192, 11);
        let mut mid = old.clone();
        mid.splice(2000..2000, [0xAA, 0xBB, 0xCC]);
        mid[5000] ^= 0x33;
        let mut new = mid.clone();
        new.splice(6000..6000, [1, 2, 3, 4]);
        new[100] ^= 0x77;
        let patch_one = patch::create_patch(&old, &mid, "1.0.1", "1.0.2").unwrap();
        let patch_two = patch::create_patch(&mid, &new, "1.0.2", "1.0.3").unwrap();
        let server = Server::start(2, {
            let patch_one = patch_one.clone();
            let patch_two = patch_two.clone();
            move |path| match path {
                "/patch-one" => http_response("200 OK", &patch_one),
                "/patch-two" => http_response("200 OK", &patch_two),
                _ => http_response("404 Not Found", b"missing"),
            }
        });
        let step_one = PatchStep {
            source_version: [1, 0, 1],
            target_version: [1, 0, 2],
            asset: ReleaseAsset {
                name: "jpdf-patch-v1.0.1-to-v1.0.2.bin".to_string(),
                url: format!("{}/patch-one", server.base),
                size: patch_one.len() as u64,
                digest: Some(sha256_digest(&patch_one)),
            },
        };
        let step_two = PatchStep {
            source_version: [1, 0, 2],
            target_version: [1, 0, 3],
            asset: ReleaseAsset {
                name: "jpdf-patch-v1.0.2-to-v1.0.3.bin".to_string(),
                url: format!("{}/patch-two", server.base),
                size: patch_two.len() as u64,
                digest: Some(sha256_digest(&patch_two)),
            },
        };
        let release = LatestRelease {
            version: "v1.0.3".to_string(),
            notes: "Notes".to_string(),
            asset: Some(ReleaseAsset {
                name: RELEASE_ASSET.to_string(),
                url: "https://example.test/unused".to_string(),
                size: new.len() as u64,
                digest: Some(sha256_digest(&new)),
            }),
            patch_assets: Vec::new(),
        };
        let mut progress = Vec::new();
        apply_patch_chain(&staging, old, &release, &[step_one, step_two], &mut |p| {
            progress.push(p)
        })
        .unwrap();
        assert_eq!(std::fs::read(staging.join(RELEASE_ASSET)).unwrap(), new);
        let files: Vec<String> = std::fs::read_dir(&staging)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(files, vec![RELEASE_ASSET.to_string()]);
        let expected_total = (patch_one.len() + patch_two.len()) as u64;
        assert_eq!(progress.first().unwrap().total, expected_total);
        assert!(progress.iter().all(|event| event.total == expected_total));
        assert_eq!(progress.last().unwrap().done, expected_total);
        server.finish();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_release_uses_direct_patch_and_falls_back_to_full_exe() {
        let current = version_tuple(APP_VERSION).unwrap();
        let mut next = current;
        next[2] += 1;
        let next_version = format_version(next);
        let next_tag = format!("v{next_version}");
        let old = sample_executable(4096, 5);
        let mut new = old.clone();
        new.splice(1200..1200, [0x42; 16]);
        new[2000] ^= 0x99;
        let patch_data = patch::create_patch(&old, &new, APP_VERSION, &next_version).unwrap();
        let patch_name = patch_asset_name(APP_VERSION, &next_version);

        // Patch path: only the small patch is fetched and applied.
        let server = Server::start(1, {
            let patch_data = patch_data.clone();
            let new = new.clone();
            move |path| match path {
                "/patch" => http_response("200 OK", &patch_data),
                "/full" => http_response("200 OK", &new),
                _ => http_response("404 Not Found", b"missing"),
            }
        });
        let body = release_json(
            &next_tag,
            Some("Notes"),
            serde_json::json!([
                asset_json(
                    RELEASE_ASSET,
                    &format!("{}/full", server.base),
                    new.len(),
                    Some(&sha256_digest(&new)),
                ),
                asset_json(
                    &patch_name,
                    &format!("{}/patch", server.base),
                    patch_data.len(),
                    Some(&sha256_digest(&patch_data)),
                ),
            ]),
        );
        let release = parse_release(&body, APP_VERSION).unwrap();
        let dir = test_dir("patch-direct");
        let target = dir.join(RELEASE_ASSET);
        std::fs::write(&target, &old).unwrap();
        let mut progress = Vec::new();
        let staging = download_update_for_release(&release, &target, |p| progress.push(p)).unwrap();
        assert_eq!(std::fs::read(staging.join(RELEASE_ASSET)).unwrap(), new);
        assert_eq!(progress.last().unwrap().total, patch_data.len() as u64);
        assert_eq!(std::fs::read(&target).unwrap(), old);
        server.finish();
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&dir);

        // Wrong installed bytes: patch fails validation and the full exe is
        // downloaded instead.
        let server = Server::start(2, {
            let patch_data = patch_data.clone();
            let new = new.clone();
            move |path| match path {
                "/patch" => http_response("200 OK", &patch_data),
                "/full" => http_response("200 OK", &new),
                _ => http_response("404 Not Found", b"missing"),
            }
        });
        let body = release_json(
            &next_tag,
            Some("Notes"),
            serde_json::json!([
                asset_json(
                    RELEASE_ASSET,
                    &format!("{}/full", server.base),
                    new.len(),
                    Some(&sha256_digest(&new)),
                ),
                asset_json(
                    &patch_name,
                    &format!("{}/patch", server.base),
                    patch_data.len(),
                    Some(&sha256_digest(&patch_data)),
                ),
            ]),
        );
        let release = parse_release(&body, APP_VERSION).unwrap();
        let dir = test_dir("patch-fallback");
        let target = dir.join(RELEASE_ASSET);
        let mut wrong = old.clone();
        wrong[10] ^= 0xFF;
        std::fs::write(&target, &wrong).unwrap();
        let mut progress = Vec::new();
        let staging = download_update_for_release(&release, &target, |p| progress.push(p)).unwrap();
        assert_eq!(std::fs::read(staging.join(RELEASE_ASSET)).unwrap(), new);
        assert_eq!(progress.last().unwrap().total, new.len() as u64);
        assert_eq!(progress.last().unwrap().done, new.len() as u64);
        server.finish();
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_chain_not_smaller_than_full_exe_downloads_full_directly() {
        let step = |size: u64| PatchStep {
            source_version: [1, 0, 1],
            target_version: [1, 0, 2],
            asset: ReleaseAsset {
                name: "jpdf-patch-v1.0.1-to-v1.0.2.bin".to_string(),
                url: "https://example.test/patch".to_string(),
                size,
                digest: None,
            },
        };
        assert!(patch_chain_is_smaller(&[step(10), step(20)], 31));
        assert!(!patch_chain_is_smaller(&[step(10), step(20)], 30));
        assert!(!patch_chain_is_smaller(&[step(10), step(21)], 30));
        assert!(!patch_chain_is_smaller(&[step(0)], 10));
        assert!(!patch_chain_is_smaller(&[step(0), step(10)], 100));
        assert!(!patch_chain_is_smaller(&[step(10), step(0)], 100));
        assert!(!patch_chain_is_smaller(&[], 10));
        assert!(!patch_chain_is_smaller(
            &[step(u64::MAX), step(1)],
            u64::MAX
        ));
        assert!(!patch_chain_is_smaller(&[step(1)], 0));

        let current = version_tuple(APP_VERSION).unwrap();
        let mut next = current;
        next[2] += 1;
        let next_version = format_version(next);
        let next_tag = format!("v{next_version}");
        let old = sample_executable(4096, 7);
        let mut new = old.clone();
        new.splice(1200..1200, [0x42; 16]);
        new[2000] ^= 0x99;
        let patch_data = patch::create_patch(&old, &new, APP_VERSION, &next_version).unwrap();
        let patch_name = patch_asset_name(APP_VERSION, &next_version);

        // Equal or larger patch totals skip the chain without fetching any patch.
        for patch_size in [new.len(), new.len() + 1] {
            let requested = Arc::new(Mutex::new(Vec::new()));
            let server = Server::start(1, {
                let new = new.clone();
                let requested = Arc::clone(&requested);
                move |path| {
                    requested.lock().unwrap().push(path.to_string());
                    match path {
                        "/full" => http_response("200 OK", &new),
                        _ => http_response("404 Not Found", b"missing"),
                    }
                }
            });
            let body = release_json(
                &next_tag,
                Some("Notes"),
                serde_json::json!([
                    asset_json(
                        RELEASE_ASSET,
                        &format!("{}/full", server.base),
                        new.len(),
                        Some(&sha256_digest(&new)),
                    ),
                    asset_json(
                        &patch_name,
                        &format!("{}/patch", server.base),
                        patch_size,
                        Some(&sha256_digest(&patch_data)),
                    ),
                ]),
            );
            let release = parse_release(&body, APP_VERSION).unwrap();
            let dir = test_dir("patch-size-guard");
            let target = dir.join(RELEASE_ASSET);
            std::fs::write(&target, &old).unwrap();
            let mut progress = Vec::new();
            let staging =
                download_update_for_release(&release, &target, |p| progress.push(p)).unwrap();
            assert_eq!(std::fs::read(staging.join(RELEASE_ASSET)).unwrap(), new);
            assert_eq!(progress.first().unwrap().total, new.len() as u64);
            assert_eq!(progress.last().unwrap().done, new.len() as u64);
            assert_eq!(progress.last().unwrap().total, new.len() as u64);
            assert_eq!(*requested.lock().unwrap(), vec!["/full"]);
            server.finish();
            let _ = std::fs::remove_dir_all(&staging);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn patch_with_wrong_final_size_falls_back_to_full_exe() {
        let current = version_tuple(APP_VERSION).unwrap();
        let mut next = current;
        next[2] += 1;
        let next_version = format_version(next);
        let next_tag = format!("v{next_version}");
        let old = sample_executable(4096, 9);
        let mut new = old.clone();
        new.splice(1200..1200, [0x42; 16]);
        new[2000] ^= 0x99;
        let patch_data = patch::create_patch(&old, &new, APP_VERSION, &next_version).unwrap();
        let mut mismatched = patch_data.clone();
        // Header layout: magic (10), source size (8), target size (8).
        mismatched[18..26].copy_from_slice(&(new.len() as u64 + 1).to_le_bytes());
        let patch_name = patch_asset_name(APP_VERSION, &next_version);

        let requested = Arc::new(Mutex::new(Vec::new()));
        let server = Server::start(2, {
            let mismatched = mismatched.clone();
            let new = new.clone();
            let requested = Arc::clone(&requested);
            move |path| {
                requested.lock().unwrap().push(path.to_string());
                match path {
                    "/patch" => http_response("200 OK", &mismatched),
                    "/full" => http_response("200 OK", &new),
                    _ => http_response("404 Not Found", b"missing"),
                }
            }
        });
        let body = release_json(
            &next_tag,
            Some("Notes"),
            serde_json::json!([
                asset_json(
                    RELEASE_ASSET,
                    &format!("{}/full", server.base),
                    new.len(),
                    Some(&sha256_digest(&new)),
                ),
                asset_json(
                    &patch_name,
                    &format!("{}/patch", server.base),
                    mismatched.len(),
                    Some(&sha256_digest(&mismatched)),
                ),
            ]),
        );
        let release = parse_release(&body, APP_VERSION).unwrap();
        let dir = test_dir("patch-final-size");
        let target = dir.join(RELEASE_ASSET);
        std::fs::write(&target, &old).unwrap();
        let mut progress = Vec::new();
        let staging = download_update_for_release(&release, &target, |p| progress.push(p)).unwrap();
        assert_eq!(std::fs::read(staging.join(RELEASE_ASSET)).unwrap(), new);
        assert_eq!(progress.last().unwrap().done, new.len() as u64);
        assert_eq!(progress.last().unwrap().total, new.len() as u64);
        assert_eq!(*requested.lock().unwrap(), vec!["/patch", "/full"]);
        let files: Vec<String> = std::fs::read_dir(&staging)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(files, vec![RELEASE_ASSET.to_string()]);
        server.finish();
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
