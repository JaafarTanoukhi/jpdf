//! DPAPI-protected local storage for AI provider credentials and ChatGPT
//! account profiles. Chat content lives in SQLite; secrets never do.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::crypto;
use super::util::{now_unix_secs, random_uuid_v4};

fn process_lock() -> &'static Mutex<()> {
    static PROCESS_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    PROCESS_LOCK.get_or_init(|| Mutex::new(()))
}

const FILE_MAGIC: &[u8; 7] = b"JPDFAI1";
const LOCK_STALE_AFTER: Duration = Duration::from_secs(120);
const LOCK_WAIT_AFTER: Duration = Duration::from_secs(45);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileStatus {
    #[default]
    Disconnected,
    Connected,
    ReauthRequired,
}

/// A refresh exchange that returned new credentials but whose ID token has not
/// been identity-checked yet. Persisted so a rotated refresh token is never lost
/// when the JWKS endpoint or the app is interrupted mid-refresh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PendingRefresh {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    #[serde(default)]
    pub earliest_refresh_at: Option<i64>,
    pub scopes: Vec<String>,
    pub id_token: String,
    pub received_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatGptProfile {
    pub id: String,
    pub label: String,
    pub client_id: String,
    #[serde(default)]
    pub status: ProfileStatus,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub profile_id_token: Option<String>,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub earliest_refresh_at: Option<i64>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub saved_at: i64,
    #[serde(default)]
    pub pending_refresh: Option<PendingRefresh>,
}

impl ChatGptProfile {
    pub fn sharing_enabled(&self) -> bool {
        self.status == ProfileStatus::Connected
            && self.access_token.is_some()
            && self
                .scopes
                .iter()
                .any(|scope| scope == "chatgpt.tokens.use.direct")
    }

    pub fn display_label(&self) -> String {
        self.email
            .clone()
            .or_else(|| self.name.clone())
            .unwrap_or_else(|| self.label.clone())
    }

    pub fn clear_credentials(&mut self, status: ProfileStatus) {
        self.access_token = None;
        self.refresh_token = None;
        self.profile_id_token = None;
        self.pending_refresh = None;
        self.expires_at = 0;
        self.earliest_refresh_at = None;
        self.scopes.clear();
        self.status = status;
        self.saved_at = now_unix_secs();
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AiSecrets {
    #[serde(default)]
    pub profiles: Vec<ChatGptProfile>,
    #[serde(default)]
    pub active_profile: Option<String>,
    #[serde(default)]
    pub go_api_key: Option<String>,
    #[serde(default)]
    pub chatgpt_plan_notice_seen: bool,
}

impl AiSecrets {
    pub fn active_profile(&self) -> Option<&ChatGptProfile> {
        let id = self.active_profile.as_deref()?;
        self.profiles.iter().find(|profile| profile.id == id)
    }

    pub fn active_profile_mut(&mut self) -> Option<&mut ChatGptProfile> {
        let id = self.active_profile.clone()?;
        self.profiles.iter_mut().find(|profile| profile.id == id)
    }

    pub fn profile(&self, id: &str) -> Option<&ChatGptProfile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    pub fn profile_mut(&mut self, id: &str) -> Option<&mut ChatGptProfile> {
        self.profiles.iter_mut().find(|profile| profile.id == id)
    }

    pub fn unique_label(&self, preferred: Option<&str>) -> String {
        let used: Vec<&str> = self
            .profiles
            .iter()
            .map(|profile| profile.label.as_str())
            .collect();
        if let Some(preferred) = preferred {
            let trimmed = preferred.trim();
            if !trimmed.is_empty() && trimmed.len() <= 100 && !used.contains(&trimmed) {
                return trimmed.to_string();
            }
        }
        let base = preferred
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or("ChatGPT account");
        for number in 1.. {
            let candidate = if number == 1 {
                base.to_string()
            } else {
                format!("{base} ({number})")
            };
            if !used.contains(&candidate.as_str()) {
                return candidate;
            }
        }
        unreachable!()
    }
}

pub fn ai_dir() -> PathBuf {
    crate::storage::data_dir().join("ai")
}

/// Handle to the encrypted credential file and the installation's host ID.
#[derive(Clone)]
pub struct CredentialStore {
    dir: PathBuf,
}

impl CredentialStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn default_store() -> Self {
        Self::new(ai_dir())
    }

    fn secrets_path(&self) -> PathBuf {
        self.dir.join("credentials.bin")
    }

    fn host_path(&self) -> PathBuf {
        self.dir.join("host.json")
    }

    fn lock_path(&self) -> PathBuf {
        self.dir.join(".credentials.lock")
    }

    /// Read the decrypted secrets; a missing file is an empty store.
    pub fn load(&self) -> Result<AiSecrets, String> {
        let path = self.secrets_path();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AiSecrets::default());
            }
            Err(error) => {
                return Err(format!(
                    "Saved AI credentials couldn't be read ({}).",
                    error.kind()
                ));
            }
        };
        if bytes.len() < FILE_MAGIC.len() || &bytes[..FILE_MAGIC.len()] != FILE_MAGIC {
            return Err("Saved AI credentials have an unsupported format.".to_string());
        }
        let plaintext = crypto::dpapi_unprotect(&bytes[FILE_MAGIC.len()..]).map_err(|_| {
            "Saved AI credentials couldn't be decrypted for this Windows user.".to_string()
        })?;
        let secrets: AiSecrets = serde_json::from_slice(&plaintext).map_err(|_| {
            "Saved AI credentials are damaged. Disconnect and reconnect the provider.".to_string()
        })?;
        Ok(secrets)
    }

    pub fn save(&self, secrets: &AiSecrets) -> Result<(), String> {
        fs::create_dir_all(&self.dir)
            .map_err(|error| format!("Couldn't create the AI data folder ({error})."))?;
        let json = serde_json::to_vec(secrets)
            .map_err(|error| format!("Couldn't serialize AI credentials ({error})."))?;
        let protected = crypto::dpapi_protect(&json)?;
        let mut bytes = Vec::with_capacity(FILE_MAGIC.len() + protected.len());
        bytes.extend_from_slice(FILE_MAGIC);
        bytes.extend_from_slice(&protected);
        atomic_write(&self.secrets_path(), &bytes)
    }

    /// Run `operation` with the store locked across threads and processes,
    /// saving the result when the closure succeeds.
    pub fn update<T>(
        &self,
        operation: impl FnOnce(&mut AiSecrets) -> Result<T, String>,
    ) -> Result<T, String> {
        let _process_guard = process_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        fs::create_dir_all(&self.dir)
            .map_err(|error| format!("Couldn't create the AI data folder ({error})."))?;
        let _file_lock = FileLock::acquire(&self.lock_path())?;
        let mut secrets = self.load()?;
        let result = operation(&mut secrets)?;
        self.save(&secrets)?;
        Ok(result)
    }

    /// Stable per-installation host ID (`urn:uuid:...`), created on first use.
    pub fn host_id(&self) -> Result<String, String> {
        let _process_guard = process_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        fs::create_dir_all(&self.dir)
            .map_err(|error| format!("Couldn't create the AI data folder ({error})."))?;
        let path = self.host_path();
        match fs::read_to_string(&path) {
            Ok(raw) => {
                let value: serde_json::Value = serde_json::from_str(&raw)
                    .map_err(|_| "The saved AI host identity is damaged.".to_string())?;
                let id = value
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| "The saved AI host identity is damaged.".to_string())?;
                if !is_valid_host_id(id) {
                    return Err("The saved AI host identity is invalid.".to_string());
                }
                return Ok(id.to_string());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "Couldn't read the saved AI host identity ({error})."
                ));
            }
        }
        let id = format!("urn:uuid:{}", random_uuid_v4()?);
        let json = serde_json::json!({ "version": 1, "id": id });
        let bytes = serde_json::to_vec(&json).map_err(|error| error.to_string())?;
        atomic_write(&path, &bytes)?;
        Ok(id)
    }
}

fn is_valid_host_id(id: &str) -> bool {
    let Some(uuid) = id.strip_prefix("urn:uuid:") else {
        return false;
    };
    let parts: Vec<&str> = uuid.split('-').collect();
    if parts.len() != 5
        || parts.iter().map(|part| part.len()).collect::<Vec<_>>() != vec![8, 4, 4, 4, 12]
        || !uuid
            .bytes()
            .all(|byte| byte == b'-' || byte.is_ascii_hexdigit())
    {
        return false;
    }
    parts[2].starts_with('4')
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "The AI storage path has no parent folder.".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Couldn't create the AI data folder ({error})."))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("ai");
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = parent.join(format!(".{name}.{}.{unique}.tmp", std::process::id()));
    let write_result = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| format!("Couldn't write the AI credential file ({error})."))?;
        file.write_all(bytes)
            .map_err(|error| format!("Couldn't write the AI credential file ({error})."))?;
        file.sync_all()
            .map_err(|error| format!("Couldn't flush the AI credential file ({error})."))?;
        drop(file);
        fs::rename(&temp, path)
            .map_err(|error| format!("Couldn't replace the AI credential file ({error})."))?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_result
}

/// Cross-process lock file with stale-lock recovery.
struct FileLock {
    path: PathBuf,
}

impl FileLock {
    fn acquire(path: &Path) -> Result<Self, String> {
        let started = Instant::now();
        loop {
            match OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(_) => {
                    return Ok(Self {
                        path: path.to_path_buf(),
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if is_stale_lock(path) {
                        let _ = fs::remove_file(path);
                        continue;
                    }
                    if started.elapsed() > LOCK_WAIT_AFTER {
                        return Err(
                            "Another jpdf instance is updating AI credentials. Try again shortly."
                                .to_string(),
                        );
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => {
                    return Err(format!("Couldn't lock AI credential storage ({error})."));
                }
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn is_stale_lock(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .map(|age| age > LOCK_STALE_AFTER)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(name: &str) -> (CredentialStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "jpdf-ai-store-{name}-{}-{}",
            std::process::id(),
            now_unix_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        (CredentialStore::new(&dir), dir)
    }

    #[test]
    fn secrets_round_trip_encrypted() {
        let (store, dir) = temp_store("roundtrip");
        assert!(store.load().unwrap().profiles.is_empty());
        store
            .update(|secrets| {
                secrets.go_api_key = Some("oc_sk_test_key".to_string());
                secrets.profiles.push(ChatGptProfile {
                    id: "profile-1".to_string(),
                    label: "ChatGPT account".to_string(),
                    client_id: "oaiapp_test".to_string(),
                    status: ProfileStatus::Connected,
                    subject: Some("subject-1".to_string()),
                    name: Some("Test User".to_string()),
                    email: Some("user@example.com".to_string()),
                    profile_id_token: Some("id-token".to_string()),
                    access_token: Some("access-token".to_string()),
                    refresh_token: Some("refresh-token".to_string()),
                    expires_at: 12345,
                    earliest_refresh_at: Some(12000),
                    scopes: vec![
                        "chatgpt.tokens.use.direct".to_string(),
                        "offline_access".to_string(),
                    ],
                    saved_at: 1000,
                    pending_refresh: None,
                });
                secrets.active_profile = Some("profile-1".to_string());
                Ok(())
            })
            .unwrap();
        let raw = fs::read(dir.join("credentials.bin")).unwrap();
        assert!(raw.starts_with(FILE_MAGIC));
        assert!(!raw.windows(12).any(|window| window == b"oc_sk_test_k"));
        let loaded = store.load().unwrap();
        assert_eq!(loaded.go_api_key.as_deref(), Some("oc_sk_test_key"));
        assert_eq!(loaded.active_profile.as_deref(), Some("profile-1"));
        let profile = loaded.active_profile().unwrap();
        assert_eq!(profile.email.as_deref(), Some("user@example.com"));
        assert!(profile.sharing_enabled());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_id_is_stable_and_valid() {
        let (store, dir) = temp_store("hostid");
        let first = store.host_id().unwrap();
        assert!(first.starts_with("urn:uuid:"));
        assert!(is_valid_host_id(&first));
        assert_eq!(store.host_id().unwrap(), first);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_file_is_rejected() {
        let (store, dir) = temp_store("tamper");
        store
            .update(|secrets| {
                secrets.go_api_key = Some("key".to_string());
                Ok(())
            })
            .unwrap();
        let path = dir.join("credentials.bin");
        let mut raw = fs::read(&path).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0xff;
        fs::write(&path, raw).unwrap();
        assert!(store.load().is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_labels_avoid_collisions() {
        let mut secrets = AiSecrets::default();
        secrets.profiles.push(ChatGptProfile {
            id: "1".to_string(),
            label: "ChatGPT account".to_string(),
            client_id: "x".to_string(),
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
            saved_at: 0,
            pending_refresh: None,
        });
        assert_eq!(secrets.unique_label(None), "ChatGPT account (2)");
        assert_eq!(secrets.unique_label(Some("Work")), "Work");
    }
}
