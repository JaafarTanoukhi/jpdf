//! Local persistence: SQLite database in the user's app-data folder holding
//! the library (recent books + reading positions), marks and settings.

use crate::history::UndoCategories;
use crate::model::{
    Annotation, AnnotationKind, LayoutMode, MarkColor, NormPoint, NormRect, Rotation,
    ScrollDirection, ZoomMode,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Default cache budget for rendered pages, in megabytes.
pub const DEFAULT_CACHE_MB: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    #[default]
    Light,
    Dark,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DefaultZoom {
    #[default]
    FitWidth,
    FitHeight,
    Actual,
}

impl DefaultZoom {
    pub fn label(self) -> &'static str {
        match self {
            DefaultZoom::FitWidth => "Fit width",
            DefaultZoom::FitHeight => "Fit height",
            DefaultZoom::Actual => "100%",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MarkGrouping {
    #[default]
    ByMark,
    ByPage,
}

/// Default behavior when importing PDFs/folders into the Library folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ImportPreference {
    #[default]
    Ask,
    Shortcut,
    Copy,
}

/// User preferences, editable from the settings window and stored as one JSON row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Reopen books at the last page read.
    pub resume_last_position: bool,
    /// Reopen books with their last zoom, layout and rotation. When off, the
    /// defaults below are used for every book.
    pub remember_view: bool,
    /// Reopen each book with its remembered tabs, splits, pop-outs and pages.
    /// When off, books open as a fresh single view and remembered layouts are
    /// discarded and no longer updated.
    pub remember_tabs: bool,
    /// Restore the last open workspace at launch. Off always starts in the
    /// Library.
    pub reopen_last_session: bool,
    /// How imports into the Library folder are added by default.
    pub import_preference: ImportPreference,
    /// Keep the Recents folder (shortcuts to quick-opened PDFs). When off the
    /// folder stays on disk but is hidden and nothing new is added to it.
    pub recents_enabled: bool,
    pub default_zoom: DefaultZoom,
    pub default_layout: LayoutMode,
    /// Reading direction for continuous Scroll layout in new books.
    pub default_scroll_direction: ScrollDirection,
    pub theme: ThemePref,
    /// Memory budget for cached page bitmaps.
    pub cache_budget_mb: u32,
    /// Keep more than one bookmark per book.
    pub multiple_bookmarks: bool,
    /// Default grouping of the Marks drawer (also toggled from the drawer).
    pub group_marks_by: MarkGrouping,
    /// Which action categories participate in app undo/redo ("Undo/Redo applies on").
    pub undo_categories: UndoCategories,
    /// Last selected AI provider (`chatgpt` / `opencode-go`) and model.
    pub ai_default_provider: String,
    pub ai_default_model: String,
    /// Default reasoning effort for new AI conversations (empty = Auto).
    pub ai_default_effort: String,
    /// Model ids the user hid from each provider's model picker.
    pub ai_chatgpt_disabled_models: Vec<String>,
    pub ai_opencode_go_disabled_models: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            resume_last_position: true,
            remember_view: true,
            remember_tabs: true,
            reopen_last_session: false,
            import_preference: ImportPreference::Ask,
            recents_enabled: true,
            default_zoom: DefaultZoom::FitWidth,
            default_layout: LayoutMode::Scroll,
            default_scroll_direction: ScrollDirection::Vertical,
            theme: ThemePref::Light,
            cache_budget_mb: DEFAULT_CACHE_MB,
            multiple_bookmarks: false,
            group_marks_by: MarkGrouping::ByMark,
            undo_categories: UndoCategories::default(),
            ai_default_provider: String::new(),
            ai_default_model: String::new(),
            ai_default_effort: String::new(),
            ai_chatgpt_disabled_models: Vec::new(),
            ai_opencode_go_disabled_models: Vec::new(),
        }
    }
}

impl Settings {
    /// Clamp values into safe ranges (used after loading from disk and from the UI).
    pub fn sanitized(mut self) -> Self {
        self.cache_budget_mb = self.cache_budget_mb.clamp(32, 2048);
        self
    }

    pub fn default_zoom_mode(&self) -> ZoomMode {
        match self.default_zoom {
            DefaultZoom::FitWidth => ZoomMode::Width,
            DefaultZoom::FitHeight => ZoomMode::Height,
            DefaultZoom::Actual => ZoomMode::Custom(1.0),
        }
    }
}

/// A book tracked in the local library.
#[derive(Clone, Debug)]
pub struct BookRecord {
    pub id: i64,
    pub path: String,
    pub title: String,
    pub page_count: usize,
    pub last_page: usize,
    pub zoom: ZoomMode,
    pub layout: LayoutMode,
    pub rotation: Rotation,
    pub scroll_direction: ScrollDirection,
    pub added_at: i64,
    pub last_opened_at: i64,
}

/// Metadata for one AI conversation, always attached to one PDF book path.
#[derive(Clone, Debug, PartialEq)]
pub struct AiConversationRecord {
    pub id: String,
    pub book_path: String,
    pub book_title: String,
    pub title: String,
    /// Provider id string (`chatgpt` / `opencode-go`).
    pub provider: String,
    pub model: String,
    /// Provider-reported reasoning effort value; empty means Auto.
    pub effort: String,
    /// Stable provider session id (sent as `x-opencode-session` for Go).
    pub session_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// One conversation matched by [`Storage::ai_search_conversations`].
#[derive(Clone, Debug, PartialEq)]
pub struct AiConversationSearchResult {
    pub record: AiConversationRecord,
    /// Single-line excerpt around the first content match (None for title-only matches).
    pub snippet: Option<String>,
    /// True when the query matched the conversation title (exact or substring).
    pub title_match: bool,
    /// Number of non-overlapping content matches (0 for title-only matches).
    pub match_count: usize,
}

/// Maximum characters kept in one conversation's local search index, and the
/// maximum number of history parts kept for its `search_text` column.
pub const MAX_AI_SEARCH_TEXT_CHARS: usize = 400_000;
/// Maximum number of results returned by a non-empty conversation search.
pub const MAX_AI_SEARCH_RESULTS: usize = 50;

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Folder holding the database. Respects `JPDF_DATA_DIR` for tests and portable setups.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("JPDF_DATA_DIR") {
        return PathBuf::from(dir);
    }
    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("jpdf");
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("jpdf");
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("jpdf");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local").join("share").join("jpdf");
    }
    PathBuf::from(".jpdf")
}

pub fn db_path() -> PathBuf {
    data_dir().join("jpdf.db")
}

const SCHEMA: &str = "
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS books (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    page_count INTEGER NOT NULL,
    last_page INTEGER NOT NULL DEFAULT 1,
    zoom TEXT NOT NULL DEFAULT 'width',
    custom_scale REAL NOT NULL DEFAULT 1.0,
    layout TEXT NOT NULL DEFAULT 'scroll',
    rotation INTEGER NOT NULL DEFAULT 0,
    added_at INTEGER NOT NULL,
    last_opened_at INTEGER NOT NULL,
    scroll_direction TEXT NOT NULL DEFAULT 'vertical'
);
CREATE TABLE IF NOT EXISTS annotations (
    id TEXT PRIMARY KEY,
    book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    page INTEGER NOT NULL,
    kind TEXT NOT NULL,
    color TEXT NOT NULL,
    data TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_annotations_book_page ON annotations(book_id, page);
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS book_layouts (
    path TEXT PRIMARY KEY,
    layout TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ai_conversations (
    id TEXT PRIMARY KEY,
    book_path TEXT NOT NULL,
    book_title TEXT NOT NULL,
    title TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    effort TEXT NOT NULL DEFAULT '',
    session_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    search_text TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_ai_conversations_book ON ai_conversations(book_path, updated_at DESC);
CREATE TABLE IF NOT EXISTS ai_conversation_state (
    conversation_id TEXT PRIMARY KEY REFERENCES ai_conversations(id) ON DELETE CASCADE,
    history TEXT NOT NULL,
    overlays TEXT NOT NULL DEFAULT '[]'
);
PRAGMA user_version = 5;
";

pub struct Storage {
    conn: Connection,
    path: PathBuf,
}

impl Storage {
    /// Open (creating if needed) the database at `path`.
    pub fn open(path: &Path) -> rusqlite::Result<Storage> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        // Multiple jpdf instances may share one data folder; wait briefly
        // instead of failing when another instance holds the write lock.
        conn.busy_timeout(std::time::Duration::from_secs(3))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        conn.execute_batch(SCHEMA)?;
        Self::migrate(&conn)?;
        Ok(Storage {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Bring databases created by older versions up to the current schema.
    fn migrate(conn: &Connection) -> rusqlite::Result<()> {
        if !Self::column_exists(conn, "books", "scroll_direction")? {
            conn.execute_batch(
                "ALTER TABLE books ADD COLUMN scroll_direction TEXT NOT NULL DEFAULT 'vertical';",
            )?;
        }
        if !Self::column_exists(conn, "ai_conversations", "search_text")? {
            conn.execute_batch(
                "ALTER TABLE ai_conversations ADD COLUMN search_text TEXT NOT NULL DEFAULT '';",
            )?;
            Self::backfill_ai_search_text(conn)?;
        }
        if !Self::column_exists(conn, "ai_conversations", "effort")? {
            conn.execute_batch(
                "ALTER TABLE ai_conversations ADD COLUMN effort TEXT NOT NULL DEFAULT '';",
            )?;
        }
        conn.execute_batch("PRAGMA user_version = 5;")?;
        Ok(())
    }

    /// Fill `search_text` for conversations created before the search index
    /// column existed, parsing each stored history defensively.
    fn backfill_ai_search_text(conn: &Connection) -> rusqlite::Result<()> {
        let Ok(mut stmt) = conn.prepare(
            "SELECT c.id, s.history FROM ai_conversations c
             LEFT JOIN ai_conversation_state s ON s.conversation_id = c.id
             WHERE c.search_text = ''",
        ) else {
            return Ok(());
        };
        let rows: Vec<(String, Option<String>)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map(|rows| rows.filter_map(|row| row.ok()).collect())
            .unwrap_or_default();
        for (id, history) in rows {
            let Some(history) = history else { continue };
            let Ok(parsed) = serde_json::from_str::<Vec<serde_json::Value>>(&history) else {
                continue;
            };
            let text = search_text_from_history(&parsed);
            if text.is_empty() {
                continue;
            }
            let _ = conn.execute(
                "UPDATE ai_conversations SET search_text = ?2 WHERE id = ?1",
                params![id, text],
            );
        }
        Ok(())
    }

    fn column_exists(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(1)?;
            if name == column {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Open the default per-user database.
    pub fn open_default() -> rusqlite::Result<Storage> {
        Storage::open(&db_path())
    }

    /// In-memory database, for tests.
    pub fn open_in_memory() -> rusqlite::Result<Storage> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        conn.execute_batch(SCHEMA)?;
        Self::migrate(&conn)?;
        Ok(Storage {
            conn,
            path: PathBuf::from(":memory:"),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    // ----- settings ---------------------------------------------------------

    pub fn settings(&self) -> Settings {
        let raw: Option<String> = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = 'app'", [], |row| row.get(0))
            .optional()
            .unwrap_or(None);
        raw.and_then(|json| serde_json::from_str::<Settings>(&json).ok())
            .unwrap_or_default()
            .sanitized()
    }

    pub fn save_settings(&self, settings: &Settings) -> rusqlite::Result<()> {
        let json = serde_json::to_string(settings).unwrap_or_else(|_| "{}".to_string());
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES ('app', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![json],
        )?;
        Ok(())
    }

    // ----- small metadata flags (e.g. one-time library migration) -----------

    pub fn meta(&self, key: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ----- per-book tab/split layouts ---------------------------------------

    /// All remembered book layouts as `(normalized path, serialized JSON)`.
    pub fn book_layouts(&self) -> Vec<(String, String)> {
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT path, layout FROM book_layouts")
        else {
            return Vec::new();
        };
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }

    pub fn save_book_layout(&self, path: &str, layout: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO book_layouts (path, layout) VALUES (?1, ?2)
             ON CONFLICT(path) DO UPDATE SET layout = excluded.layout",
            params![path, layout],
        )?;
        Ok(())
    }

    pub fn delete_book_layout(&self, path: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM book_layouts WHERE path = ?1", params![path])?;
        Ok(())
    }

    pub fn clear_book_layouts(&self) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM book_layouts", [])?;
        Ok(())
    }

    // ----- AI conversations -------------------------------------------------

    pub fn ai_conversations_for_book(&self, book_path: &str) -> Vec<AiConversationRecord> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, book_path, book_title, title, provider, model, effort, session_id, created_at, updated_at
             FROM ai_conversations WHERE book_path = ?1 ORDER BY updated_at DESC, created_at DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![book_path], Self::row_to_ai_conversation)
            .map(|rows| rows.filter_map(|row| row.ok()).collect())
            .unwrap_or_default()
    }

    pub fn ai_all_conversations(&self) -> Vec<AiConversationRecord> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, book_path, book_title, title, provider, model, effort, session_id, created_at, updated_at
             FROM ai_conversations ORDER BY updated_at DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], Self::row_to_ai_conversation)
            .map(|rows| rows.filter_map(|row| row.ok()).collect())
            .unwrap_or_default()
    }

    fn row_to_ai_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<AiConversationRecord> {
        Ok(AiConversationRecord {
            id: row.get(0)?,
            book_path: row.get(1)?,
            book_title: row.get(2)?,
            title: row.get(3)?,
            provider: row.get(4)?,
            model: row.get(5)?,
            effort: row.get(6)?,
            session_id: row.get(7)?,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
        })
    }

    pub fn ai_conversation(&self, id: &str) -> Option<AiConversationRecord> {
        self.conn
            .query_row(
                "SELECT id, book_path, book_title, title, provider, model, effort, session_id, created_at, updated_at
                 FROM ai_conversations WHERE id = ?1",
                params![id],
                Self::row_to_ai_conversation,
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn insert_ai_conversation(&self, record: &AiConversationRecord) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO ai_conversations (id, book_path, book_title, title, provider, model, effort, session_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                record.id,
                record.book_path,
                record.book_title,
                record.title,
                record.provider,
                record.model,
                record.effort,
                record.session_id,
                record.created_at,
                record.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn rename_ai_conversation(&self, id: &str, title: &str, updated_at: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE ai_conversations SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, title, updated_at],
        )?;
        Ok(())
    }

    pub fn set_ai_conversation_model(
        &self,
        id: &str,
        provider: &str,
        model: &str,
        updated_at: i64,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE ai_conversations SET provider = ?2, model = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, provider, model, updated_at],
        )?;
        Ok(())
    }

    pub fn set_ai_conversation_effort(
        &self,
        id: &str,
        effort: &str,
        updated_at: i64,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE ai_conversations SET effort = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, effort, updated_at],
        )?;
        Ok(())
    }

    pub fn touch_ai_conversation(&self, id: &str, updated_at: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE ai_conversations SET updated_at = ?2 WHERE id = ?1",
            params![id, updated_at],
        )?;
        Ok(())
    }

    pub fn delete_ai_conversation(&self, id: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM ai_conversation_state WHERE conversation_id = ?1", params![id])?;
        self.conn
            .execute("DELETE FROM ai_conversations WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Case-insensitive local search over conversation titles and the
    /// persisted `search_text` index. Title matches rank first (exact title,
    /// then title substring, then content), followed by content match count,
    /// earliest match position and finally `updated_at DESC`.
    pub fn ai_search_conversations(
        &self,
        book_path: &str,
        query: &str,
    ) -> Vec<AiConversationSearchResult> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, book_path, book_title, title, provider, model, effort, session_id, created_at, updated_at, search_text
             FROM ai_conversations WHERE book_path = ?1 ORDER BY updated_at DESC, created_at DESC",
        ) else {
            return Vec::new();
        };
        let rows: Vec<(AiConversationRecord, String)> = stmt
            .query_map(params![book_path], |row| {
                Ok((
                    Self::row_to_ai_conversation(row)?,
                    row.get::<_, String>(10)?,
                ))
            })
            .map(|rows| rows.filter_map(|row| row.ok()).collect())
            .unwrap_or_default();
        let needle_text = query
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if needle_text.is_empty() {
            return rows
                .into_iter()
                .map(|(record, _)| AiConversationSearchResult {
                    record,
                    snippet: None,
                    title_match: false,
                    match_count: 0,
                })
                .collect();
        }
        let needle: Vec<char> = needle_text.chars().collect();
        let mut ranked: Vec<RankedConversation> = Vec::new();
        for (record, search_text) in rows {
            let title_lower = record
                .title
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            let exact_title = title_lower == needle_text;
            let title_contains = title_lower.contains(&needle_text);
            let content = find_content_match(&search_text, &needle);
            if !exact_title && !title_contains && content.is_none() {
                continue;
            }
            let (class, count, first_pos, match_count) = if exact_title {
                (
                    0u8,
                    0usize,
                    0usize,
                    content.as_ref().map_or(0, |matched| matched.count),
                )
            } else if title_contains {
                (
                    1u8,
                    0usize,
                    0usize,
                    content.as_ref().map_or(0, |matched| matched.count),
                )
            } else {
                let matched = content.as_ref().expect("content match was checked");
                (2u8, matched.count, matched.first_pos, matched.count)
            };
            ranked.push(RankedConversation {
                class,
                count,
                first_pos,
                result: AiConversationSearchResult {
                    record,
                    snippet: content.map(|matched| matched.snippet),
                    title_match: exact_title || title_contains,
                    match_count,
                },
            });
        }
        ranked.sort_by(|a, b| {
            a.class
                .cmp(&b.class)
                .then_with(|| b.count.cmp(&a.count))
                .then_with(|| a.first_pos.cmp(&b.first_pos))
                .then_with(|| b.result.record.updated_at.cmp(&a.result.record.updated_at))
                .then_with(|| b.result.record.created_at.cmp(&a.result.record.created_at))
                .then_with(|| a.result.record.id.cmp(&b.result.record.id))
        });
        ranked
            .into_iter()
            .take(MAX_AI_SEARCH_RESULTS)
            .map(|entry| entry.result)
            .collect()
    }

    pub fn load_ai_conversation_state(&self, id: &str) -> (Vec<serde_json::Value>, Vec<crate::ai::overlay::OverlayMark>) {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT history, overlays FROM ai_conversation_state WHERE conversation_id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        let Some((history, overlays)) = row else {
            return (Vec::new(), Vec::new());
        };
        let history = serde_json::from_str::<Vec<serde_json::Value>>(&history).unwrap_or_default();
        let overlays = serde_json::from_str::<Vec<crate::ai::overlay::OverlayMark>>(&overlays).unwrap_or_default();
        (history, overlays)
    }

    pub fn save_ai_conversation_state(
        &self,
        id: &str,
        history: &[serde_json::Value],
        overlays: &[crate::ai::overlay::OverlayMark],
        updated_at: i64,
    ) -> rusqlite::Result<()> {
        let search_text = search_text_from_history(history);
        let history = serde_json::to_string(history).unwrap_or_else(|_| "[]".to_string());
        let overlays = serde_json::to_string(overlays).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "INSERT INTO ai_conversation_state (conversation_id, history, overlays)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(conversation_id) DO UPDATE SET history = excluded.history, overlays = excluded.overlays",
            params![id, history, overlays],
        )?;
        self.conn.execute(
            "UPDATE ai_conversations SET search_text = ?2 WHERE id = ?1",
            params![id, search_text],
        )?;
        self.touch_ai_conversation(id, updated_at)?;
        Ok(())
    }

    // ----- books ------------------------------------------------------------

    fn row_to_book(row: &rusqlite::Row<'_>) -> rusqlite::Result<BookRecord> {
        let zoom: String = row.get(5)?;
        let custom_scale: f64 = row.get(6)?;
        let layout: String = row.get(7)?;
        let rotation: i64 = row.get(8)?;
        let scroll_direction: String = row.get(11)?;
        let zoom = match zoom.as_str() {
            "height" => ZoomMode::Height,
            "custom" => ZoomMode::Custom(custom_scale as f32),
            _ => ZoomMode::Width,
        };
        let page_count = row.get::<_, i64>(3)?.max(0) as usize;
        let last_page = (row.get::<_, i64>(4)?.max(1) as usize).min(page_count.max(1));
        Ok(BookRecord {
            id: row.get(0)?,
            path: row.get(1)?,
            title: row.get(2)?,
            page_count,
            last_page,
            zoom,
            layout: LayoutMode::parse(&layout),
            rotation: Rotation::from_degrees(rotation as i32),
            scroll_direction: ScrollDirection::parse(&scroll_direction),
            added_at: row.get(9)?,
            last_opened_at: row.get(10)?,
        })
    }

    const BOOK_COLUMNS: &'static str = "id, path, title, page_count, last_page, zoom, custom_scale, layout, rotation, added_at, last_opened_at, scroll_direction";

    pub fn book_by_path(&self, path: &str) -> Option<BookRecord> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM books WHERE path = ?1", Self::BOOK_COLUMNS),
                params![path],
                Self::row_to_book,
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn book_by_id(&self, id: i64) -> Option<BookRecord> {
        self.conn
            .query_row(
                &format!("SELECT {} FROM books WHERE id = ?1", Self::BOOK_COLUMNS),
                params![id],
                Self::row_to_book,
            )
            .optional()
            .ok()
            .flatten()
    }

    /// All books, most recently opened first.
    pub fn books(&self) -> Vec<BookRecord> {
        let Ok(mut stmt) = self.conn.prepare(&format!(
            "SELECT {} FROM books ORDER BY last_opened_at DESC, id DESC",
            Self::BOOK_COLUMNS
        )) else {
            return Vec::new();
        };
        stmt.query_map([], Self::row_to_book)
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }

    /// Insert a book or refresh its metadata; returns the stored record.
    /// Existing reading progress and view preferences are preserved.
    pub fn touch_book(&self, path: &str, title: &str, page_count: usize) -> rusqlite::Result<BookRecord> {
        let now = now_unix();
        let page_count = page_count.max(1);
        self.conn.execute(
            "INSERT INTO books (path, title, page_count, added_at, last_opened_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(path) DO UPDATE SET
                title = excluded.title,
                page_count = excluded.page_count,
                last_opened_at = excluded.last_opened_at,
                last_page = MIN(books.last_page, excluded.page_count)",
            params![path, title, page_count as i64, now],
        )?;
        Ok(self
            .book_by_path(path)
            .expect("book row exists right after upsert"))
    }

    pub fn remove_book(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM books WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Save the last-read page (1-based).
    pub fn save_progress(&self, book_id: i64, page: usize) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE books SET last_page = ?2, last_opened_at = ?3 WHERE id = ?1",
            params![book_id, page.max(1) as i64, now_unix()],
        )?;
        Ok(())
    }

    pub fn reset_progress(&self, path: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE books SET last_page = 1 WHERE path = ?1",
            params![path],
        )?;
        Ok(())
    }

    /// Save the per-book view state (zoom, layout, rotation, scroll direction).
    pub fn save_view(
        &self,
        book_id: i64,
        zoom: ZoomMode,
        layout: LayoutMode,
        rotation: Rotation,
        scroll_direction: ScrollDirection,
    ) -> rusqlite::Result<()> {
        let (zoom_name, custom_scale) = match zoom {
            ZoomMode::Width => ("width", 1.0_f32),
            ZoomMode::Height => ("height", 1.0_f32),
            ZoomMode::Custom(scale) => ("custom", scale),
        };
        self.conn.execute(
            "UPDATE books SET zoom = ?2, custom_scale = ?3, layout = ?4, rotation = ?5, scroll_direction = ?6 WHERE id = ?1",
            params![
                book_id,
                zoom_name,
                custom_scale as f64,
                layout.name(),
                rotation.degrees() as i64,
                scroll_direction.name()
            ],
        )?;
        Ok(())
    }

    // ----- annotations ------------------------------------------------------

    /// All marks for a book, ordered by page and position.
    pub fn annotations_for_book(&self, book_id: i64) -> Vec<Annotation> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT id, page, color, data FROM annotations WHERE book_id = ?1 ORDER BY page, rowid",
        ) else {
            return Vec::new();
        };
        let rows = stmt.query_map(params![book_id], |row| {
            let id: String = row.get(0)?;
            let page: i64 = row.get(1)?;
            let color: String = row.get(2)?;
            let data: String = row.get(3)?;
            Ok((id, page, color, data))
        });
        let Ok(rows) = rows else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for row in rows.flatten() {
            let (id, page, color, data) = row;
            let Some(color) = MarkColor::parse(&color) else {
                continue;
            };
            let Ok(kind) = serde_json::from_str::<AnnotationKind>(&data) else {
                continue;
            };
            if page < 1 {
                continue;
            }
            out.push(Annotation {
                id,
                page: page as usize,
                color,
                kind,
            });
        }
        out.sort_by(|a, b| {
            a.page
                .cmp(&b.page)
                .then(a.page_position().total_cmp(&b.page_position()))
        });
        out
    }

    /// Replace all marks of one page with `annotations` (same model as the site's
    /// per-page save endpoint).
    pub fn replace_page_annotations(
        &mut self,
        book_id: i64,
        page: usize,
        annotations: &[Annotation],
    ) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM annotations WHERE book_id = ?1 AND page = ?2",
            params![book_id, page as i64],
        )?;
        let now = now_unix();
        {
            let mut stmt = tx.prepare(
                "INSERT INTO annotations (id, book_id, page, kind, color, data, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for annotation in annotations {
                let data = serde_json::to_string(&annotation.kind).unwrap_or_default();
                stmt.execute(params![
                    annotation.id,
                    book_id,
                    page as i64,
                    annotation.kind_name(),
                    annotation.color.name(),
                    data,
                    now
                ])?;
            }
        }
        tx.commit()
    }

    /// Delete a single mark.
    pub fn delete_annotation(&self, id: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM annotations WHERE id = ?1", params![id])?;
        Ok(())
    }
}

struct RankedConversation {
    class: u8,
    count: usize,
    first_pos: usize,
    result: AiConversationSearchResult,
}

struct ContentMatch {
    count: usize,
    first_pos: usize,
    snippet: String,
}

/// Build the plain-text search index for a persisted conversation history.
/// Keeps user/assistant message text (including attached-file text blocks),
/// skips image data, tool calls/results, reasoning and malformed parts, and
/// caps the total stored characters.
pub fn search_text_from_history(history: &[serde_json::Value]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut total = 0usize;
    for item in history {
        if total >= MAX_AI_SEARCH_TEXT_CHARS {
            break;
        }
        let item_type = item.get("type").and_then(serde_json::Value::as_str);
        let role = item.get("role").and_then(serde_json::Value::as_str);
        if !matches!(role, Some("user") | Some("assistant")) {
            continue;
        }
        if matches!(
            item_type,
            Some("function_call")
                | Some("function_call_output")
                | Some("reasoning")
                | Some("additional_tools")
        ) {
            continue;
        }
        let Some(content) = item.get("content") else {
            continue;
        };
        match content {
            serde_json::Value::String(text) => push_search_part(&mut parts, &mut total, text),
            serde_json::Value::Array(content_parts) => {
                for part in content_parts {
                    match part.get("type").and_then(serde_json::Value::as_str) {
                        Some("input_text") | Some("output_text") | Some("text") => {
                            if let Some(text) =
                                part.get("text").and_then(serde_json::Value::as_str)
                            {
                                push_search_part(&mut parts, &mut total, text);
                            }
                        }
                        Some("refusal") => {
                            if let Some(text) =
                                part.get("refusal").and_then(serde_json::Value::as_str)
                            {
                                push_search_part(&mut parts, &mut total, text);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    parts.join("\n")
}

fn push_search_part(parts: &mut Vec<String>, total: &mut usize, text: &str) {
    let remaining = MAX_AI_SEARCH_TEXT_CHARS.saturating_sub(*total);
    if remaining == 0 {
        return;
    }
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return;
    }
    let piece: String = collapsed.chars().take(remaining).collect();
    let len = piece.chars().count();
    if len == 0 {
        return;
    }
    *total += len;
    parts.push(piece);
}

fn lowercase_with_map(text: &str) -> (Vec<char>, Vec<usize>) {
    let mut lower = Vec::new();
    let mut origin = Vec::new();
    for (index, ch) in text.chars().enumerate() {
        for mapped in ch.to_lowercase() {
            lower.push(mapped);
            origin.push(index);
        }
    }
    (lower, origin)
}

fn find_content_match(text: &str, needle: &[char]) -> Option<ContentMatch> {
    if needle.is_empty() || text.is_empty() {
        return None;
    }
    let (haystack, origin) = lowercase_with_map(text);
    if needle.len() > haystack.len() {
        return None;
    }
    let mut count = 0usize;
    let mut first_lower = None;
    let mut index = 0usize;
    while index + needle.len() <= haystack.len() {
        if &haystack[index..index + needle.len()] == needle {
            count += 1;
            if first_lower.is_none() {
                first_lower = Some(index);
            }
            index += needle.len();
        } else {
            index += 1;
        }
    }
    let first = first_lower?;
    let chars: Vec<char> = text.chars().collect();
    let start = origin[first].min(chars.len().saturating_sub(1));
    let end = origin[first + needle.len() - 1].min(chars.len().saturating_sub(1));
    let from = start.saturating_sub(60);
    let to = (end + 1 + 80).min(chars.len());
    let mut snippet = chars[from..to].iter().collect::<String>();
    snippet = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    if from > 0 {
        snippet.insert(0, '…');
    }
    if to < chars.len() {
        snippet.push('…');
    }
    if snippet.chars().count() > 180 {
        snippet = snippet.chars().take(179).collect();
        snippet.push('…');
    }
    Some(ContentMatch {
        count,
        first_pos: first,
        snippet,
    })
}

/// Normalize a path string for library lookups (absolute, forward slashes kept as-is).
pub fn normalize_path(path: &Path) -> String {
    let absolute = std::fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });
    let text = absolute.to_string_lossy().into_owned();
    // Strip the Windows verbatim prefix (`\\?\C:\...`) so paths look normal and
    // match what file dialogs / drag-and-drop give us.
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        if stripped.as_bytes().get(1) == Some(&b':') {
            return stripped.to_string();
        }
    }
    text
}

/// Derive a display title from a PDF path (file stem).
pub fn title_from_path(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled".to_string())
}

/// Validation helpers shared by the markup tools (limits mirror the site).
pub mod limits {
    pub const MAX_NOTE_CHARS: usize = 2000;
    pub const MAX_HIGHLIGHT_TEXT: usize = 2000;
    pub const MAX_RECTS_PER_HIGHLIGHT: usize = 100;
    pub const MAX_INK_POINTS: usize = 2000;
    pub const LIVE_INK_POINTS: usize = 1500;
    pub const MAX_ANNOTATIONS_PER_PAGE: usize = 200;
}

/// Clamp and round a normalized coordinate the way the site stores it.
pub fn round_norm(value: f32) -> f32 {
    let clamped = value.clamp(0.0, 1.0);
    (clamped * 100_000.0).round() / 100_000.0
}

pub fn clamp_point(point: NormPoint) -> NormPoint {
    NormPoint {
        x: round_norm(point.x),
        y: round_norm(point.y),
    }
}

/// Validate and normalize a rectangle coming from gesture input.
pub fn normalize_rect(rect: NormRect) -> Option<NormRect> {
    let x = round_norm(rect.x);
    let y = round_norm(rect.y);
    let w = round_norm(rect.w).min(1.0 - x);
    let h = round_norm(rect.h).min(1.0 - y);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some(NormRect::new(x, y, w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_annotations() -> Vec<Annotation> {
        let a = Annotation {
            id: "a1".into(),
            page: 2,
            color: MarkColor::Yellow,
            kind: AnnotationKind::Highlight {
                rects: vec![NormRect::new(0.1, 0.2, 0.3, 0.04)],
                text: "Hello".into(),
            },
        };
        let b = Annotation {
            id: "b1".into(),
            page: 2,
            color: MarkColor::Pink,
            kind: AnnotationKind::Note {
                x: 0.5,
                y: 0.5,
                text: "Remember this".into(),
            },
        };
        let c = Annotation {
            id: "c1".into(),
            page: 2,
            color: MarkColor::Blue,
            kind: AnnotationKind::Ink {
                points: vec![NormPoint { x: 0.1, y: 0.1 }, NormPoint { x: 0.2, y: 0.3 }],
            },
        };
        vec![a, b, c]
    }

    #[test]
    fn settings_round_trip_with_defaults() {
        let s = Storage::open_in_memory().unwrap();
        assert_eq!(s.settings(), Settings::default());
        assert!(!s.settings().multiple_bookmarks);
        assert_eq!(s.settings().group_marks_by, MarkGrouping::ByMark);
        assert!(s.settings().remember_tabs);
        assert!(!s.settings().reopen_last_session);
        assert!(s.settings().recents_enabled);
        assert_eq!(s.settings().import_preference, ImportPreference::Ask);
        assert_eq!(s.settings().undo_categories, UndoCategories::default());
        assert_eq!(s.settings().default_scroll_direction, ScrollDirection::Vertical);
        let mut custom = Settings::default();
        custom.resume_last_position = false;
        custom.default_zoom = DefaultZoom::Actual;
        custom.default_scroll_direction = ScrollDirection::Horizontal;
        custom.theme = ThemePref::Dark;
        custom.cache_budget_mb = 9999;
        custom.multiple_bookmarks = true;
        custom.group_marks_by = MarkGrouping::ByPage;
        custom.remember_tabs = false;
        custom.reopen_last_session = true;
        custom.recents_enabled = false;
        custom.import_preference = ImportPreference::Copy;
        custom.ai_default_provider = "opencode-go".to_string();
        custom.ai_default_model = "gpt-6.2-sol".to_string();
        custom.ai_default_effort = "high".to_string();
        custom.ai_chatgpt_disabled_models = vec!["gpt-6.2-sol".to_string()];
        custom.ai_opencode_go_disabled_models = vec!["glm-5".to_string(), "kimi-k2".to_string()];
        custom.undo_categories.zoom = false;
        custom.undo_categories.navigation = false;
        s.save_settings(&custom).unwrap();
        let loaded = s.settings();
        assert!(!loaded.resume_last_position);
        assert_eq!(loaded.default_zoom, DefaultZoom::Actual);
        assert_eq!(loaded.default_scroll_direction, ScrollDirection::Horizontal);
        assert_eq!(loaded.theme, ThemePref::Dark);
        assert_eq!(loaded.cache_budget_mb, 2048);
        assert!(loaded.multiple_bookmarks);
        assert_eq!(loaded.group_marks_by, MarkGrouping::ByPage);
        assert!(!loaded.remember_tabs);
        assert!(loaded.reopen_last_session);
        assert!(!loaded.recents_enabled);
        assert_eq!(loaded.import_preference, ImportPreference::Copy);
        assert_eq!(loaded.ai_default_provider, "opencode-go");
        assert_eq!(loaded.ai_default_model, "gpt-6.2-sol");
        assert_eq!(loaded.ai_default_effort, "high");
        assert_eq!(loaded.ai_chatgpt_disabled_models, vec!["gpt-6.2-sol"]);
        assert_eq!(
            loaded.ai_opencode_go_disabled_models,
            vec!["glm-5", "kimi-k2"]
        );
        assert!(!loaded.undo_categories.zoom);
        assert!(!loaded.undo_categories.navigation);
        assert!(loaded.undo_categories.marks);
        assert!(loaded.undo_categories.layout);
        assert!(loaded.undo_categories.rotation);
        // Older settings JSON without newer fields defaults them cleanly.
        let legacy: Settings = serde_json::from_str("{\"theme\":\"dark\"}").unwrap();
        assert!(!legacy.reopen_last_session);
        assert_eq!(legacy.undo_categories, UndoCategories::default());
        assert_eq!(legacy.default_scroll_direction, ScrollDirection::Vertical);
        assert!(legacy.ai_default_provider.is_empty());
        assert!(legacy.ai_default_model.is_empty());
        assert!(legacy.ai_default_effort.is_empty());
        assert!(legacy.ai_chatgpt_disabled_models.is_empty());
        assert!(legacy.ai_opencode_go_disabled_models.is_empty());
    }

    #[test]
    fn ai_conversations_and_state_round_trip() {
        let s = Storage::open_in_memory().unwrap();
        assert!(s.ai_all_conversations().is_empty());
        let record = |id: &str, book: &str, title: &str, updated_at: i64| AiConversationRecord {
            id: id.to_string(),
            book_path: book.to_string(),
            book_title: "Book".to_string(),
            title: title.to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt-6.2-sol".to_string(),
            effort: "medium".to_string(),
            session_id: format!("ses_{id}"),
            created_at: 1,
            updated_at,
        };
        let first = record("conv_1", r"C:\Books\Math.pdf", "First", 10);
        let second = record("conv_2", r"C:\Books\Math.pdf", "Second", 20);
        let other = record("conv_3", r"C:\Books\Bio.pdf", "Other", 15);
        s.insert_ai_conversation(&first).unwrap();
        s.insert_ai_conversation(&second).unwrap();
        s.insert_ai_conversation(&other).unwrap();

        let math = s.ai_conversations_for_book(r"C:\Books\Math.pdf");
        assert_eq!(
            math.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec!["conv_2", "conv_1"]
        );
        assert_eq!(s.ai_all_conversations().len(), 3);

        s.rename_ai_conversation("conv_1", "Renamed", 30).unwrap();
        s.set_ai_conversation_model("conv_1", "opencode-go", "glm-5", 31)
            .unwrap();
        s.set_ai_conversation_effort("conv_1", "max", 32).unwrap();
        let renamed = s.ai_conversation("conv_1").unwrap();
        assert_eq!(renamed.title, "Renamed");
        assert_eq!(renamed.provider, "opencode-go");
        assert_eq!(renamed.model, "glm-5");
        assert_eq!(renamed.effort, "max");
        assert_eq!(renamed.updated_at, 32);
        assert_eq!(
            s.ai_conversations_for_book(r"C:\Books\Math.pdf")[0].id,
            "conv_1"
        );

        let history = vec![
            serde_json::json!({"role": "user", "content": "Explain page 2"}),
            serde_json::json!({"role": "assistant", "content": "Page 2 covers ..."}),
        ];
        let overlays = vec![
            crate::ai::overlay::OverlayMark {
                page: 2,
                kind: crate::ai::overlay::OverlayKind::Rectangle {
                    rect: crate::model::NormRect::new(0.1, 0.2, 0.3, 0.1),
                    label: Some("Key equation".to_string()),
                },
            },
            crate::ai::overlay::OverlayMark {
                page: 2,
                kind: crate::ai::overlay::OverlayKind::Note {
                    point: crate::model::NormPoint { x: 0.5, y: 0.5 },
                    text: "Remember this".to_string(),
                },
            },
        ];
        assert_eq!(s.load_ai_conversation_state("conv_1").0.len(), 0);
        s.save_ai_conversation_state("conv_1", &history, &overlays, 40)
            .unwrap();
        let (loaded_history, loaded_overlays) = s.load_ai_conversation_state("conv_1");
        assert_eq!(loaded_history, history);
        assert_eq!(loaded_overlays, overlays);
        assert_eq!(s.ai_conversation("conv_1").unwrap().updated_at, 40);

        s.save_ai_conversation_state("conv_1", &history[..1], &[], 41)
            .unwrap();
        let (loaded_history, loaded_overlays) = s.load_ai_conversation_state("conv_1");
        assert_eq!(loaded_history.len(), 1);
        assert!(loaded_overlays.is_empty());

        s.delete_ai_conversation("conv_1").unwrap();
        assert!(s.ai_conversation("conv_1").is_none());
        assert_eq!(s.load_ai_conversation_state("conv_1").0.len(), 0);
        assert_eq!(s.ai_conversations_for_book(r"C:\Books\Math.pdf").len(), 1);
    }

    #[test]
    fn older_databases_gain_ai_tables() {
        let path = std::env::temp_dir().join(format!(
            "jpdf-ai-migration-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE books (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    path TEXT NOT NULL UNIQUE,
                    title TEXT NOT NULL,
                    page_count INTEGER NOT NULL,
                    last_page INTEGER NOT NULL DEFAULT 1,
                    zoom TEXT NOT NULL DEFAULT 'width',
                    custom_scale REAL NOT NULL DEFAULT 1.0,
                    layout TEXT NOT NULL DEFAULT 'scroll',
                    rotation INTEGER NOT NULL DEFAULT 0,
                    added_at INTEGER NOT NULL,
                    last_opened_at INTEGER NOT NULL,
                    scroll_direction TEXT NOT NULL DEFAULT 'vertical'
                );
                PRAGMA user_version = 2;",
            )
            .unwrap();
        }
        let s = Storage::open(&path).unwrap();
        s.insert_ai_conversation(&AiConversationRecord {
            id: "conv_old".to_string(),
            book_path: r"C:\Books\Legacy.pdf".to_string(),
            book_title: "Legacy".to_string(),
            title: "Question".to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt-6.2-sol".to_string(),
            effort: String::new(),
            session_id: "ses_old".to_string(),
            created_at: 1,
            updated_at: 2,
        })
        .unwrap();
        assert_eq!(s.ai_all_conversations().len(), 1);
        let version: i64 = s
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 5);
        drop(s);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    fn test_conversation(id: &str, title: &str, updated_at: i64) -> AiConversationRecord {
        AiConversationRecord {
            id: id.to_string(),
            book_path: r"C:\Books\Math.pdf".to_string(),
            book_title: "Math".to_string(),
            title: title.to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt-6.2-sol".to_string(),
            effort: String::new(),
            session_id: format!("ses_{id}"),
            created_at: 1,
            updated_at,
        }
    }

    #[test]
    fn ai_search_ranks_titles_then_content_and_skips_image_data() {
        let s = Storage::open_in_memory().unwrap();
        s.insert_ai_conversation(&test_conversation("exact", "Derivative", 10))
            .unwrap();
        s.insert_ai_conversation(&test_conversation("title", "Derivative rules", 20))
            .unwrap();
        s.insert_ai_conversation(&test_conversation("many", "Limits", 30))
            .unwrap();
        s.insert_ai_conversation(&test_conversation("one", "Integrals", 40))
            .unwrap();
        s.insert_ai_conversation(&test_conversation("image", "Pictures", 50))
            .unwrap();
        let mut other_book = test_conversation("other_book", "Derivative", 60);
        other_book.book_path = r"C:\Books\Bio.pdf".to_string();
        s.insert_ai_conversation(&other_book).unwrap();

        let image = crate::ai::responses::ImageAttachment {
            name: "crop.png".to_string(),
            media_type: "image/png".to_string(),
            base64: "ZGVyaXZhdGl2ZSBzZWNyZXQ=".to_string(),
        };
        let history = |turns: Vec<(&str, &str, Vec<crate::ai::responses::ImageAttachment>)>| {
            let mut items = Vec::new();
            for (user, assistant, images) in turns {
                items.push(crate::ai::responses::user_input_item(user, &images, &[]));
                items.push(serde_json::json!({"role": "assistant", "content": assistant}));
            }
            items
        };
        s.save_ai_conversation_state(
            "many",
            &history(vec![
                ("First derivative question", "A derivative shows a slope. Derivative again.", vec![]),
                ("More derivative talk", "Yes, derivative.", vec![]),
            ]),
            &[],
            31,
        )
        .unwrap();
        s.save_ai_conversation_state(
            "one",
            &history(vec![("A derivative appears once.", "Okay.", vec![])]),
            &[],
            41,
        )
        .unwrap();
        s.save_ai_conversation_state("image", &history(vec![("Pictures", "Attached.", vec![image])]), &[], 51)
            .unwrap();
        // Rename/delete/model updates keep working alongside the index.
        s.rename_ai_conversation("image", "Pictures", 52).unwrap();
        s.set_ai_conversation_model("image", "opencode-go", "glm-5", 53)
            .unwrap();

        let results = s.ai_search_conversations(r"C:\Books\Math.pdf", "  DERIVATIVE ");
        let ids: Vec<&str> = results.iter().map(|r| r.record.id.as_str()).collect();
        // Exact title > title substring > content (more matches first, then
        // earlier match and updated_at order). Other books are excluded.
        assert_eq!(ids, vec!["exact", "title", "many", "one"]);
        assert!(results[0].title_match);
        assert!(results[0].snippet.is_none());
        assert!(results[1].title_match);
        assert!(!results[2].title_match);
        let snippet = results[2].snippet.as_deref().unwrap();
        assert!(snippet.contains("derivative") || snippet.contains("Derivative"), "{snippet}");
        assert!(results[2].snippet.is_some());
        assert_eq!(results[2].match_count, 5);
        assert_eq!(results[3].match_count, 1);
        assert_eq!(results[0].match_count, 0);
        assert!(snippet.chars().count() <= 180);
        assert!(!snippet.contains('\n'));
        assert!(!results.iter().any(|r| r.record.id == "other_book"));

        // Base64 image data never enters search_text or matches a query.
        let results = s.ai_search_conversations(r"C:\Books\Math.pdf", "ZGVyaXZhdGl2ZSBzZWNyZXQ");
        assert!(results.is_empty());
        let stored: String = s
            .conn
            .query_row(
                "SELECT search_text FROM ai_conversations WHERE id = 'image'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!stored.contains("ZGVyaXZhdGl2ZSBzZWNyZXQ"));
        assert!(stored.contains("Attached."));

        // Case-insensitive title match and empty query ordering (updated_at DESC).
        let title_hits = s.ai_search_conversations(r"C:\Books\Math.pdf", "limits");
        assert_eq!(title_hits.len(), 1);
        assert_eq!(title_hits[0].record.id, "many");
        assert_eq!(title_hits[0].match_count, 0);
        let all = s.ai_search_conversations(r"C:\Books\Math.pdf", "   ");
        let all_ids: Vec<&str> = all.iter().map(|r| r.record.id.as_str()).collect();
        assert_eq!(all_ids, vec!["image", "one", "many", "title", "exact"]);
        assert!(all.iter().all(|r| r.snippet.is_none() && !r.title_match));

        // Saving a new state replaces the indexed content.
        s.save_ai_conversation_state(
            "many",
            &history(vec![("Completely different topic", "No old word here.", vec![])]),
            &[],
            70,
        )
        .unwrap();
        let old = s.ai_search_conversations(r"C:\Books\Math.pdf", "derivative");
        assert!(old.iter().all(|r| r.record.id != "many"), "{old:?}");
        let new = s.ai_search_conversations(r"C:\Books\Math.pdf", "different topic");
        assert!(new.iter().any(|r| r.record.id == "many" && r.snippet.is_some()));

        // Deleting removes indexed rows with the conversation.
        s.delete_ai_conversation("exact").unwrap();
        let results = s.ai_search_conversations(r"C:\Books\Math.pdf", "derivative");
        assert!(results.iter().all(|r| r.record.id != "exact"));
    }

    #[test]
    fn migration_backfills_search_text_for_existing_conversations() {
        let path = std::env::temp_dir().join(format!(
            "jpdf-ai-search-backfill-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE ai_conversations (
                    id TEXT PRIMARY KEY,
                    book_path TEXT NOT NULL,
                    book_title TEXT NOT NULL,
                    title TEXT NOT NULL,
                    provider TEXT NOT NULL,
                    model TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                CREATE TABLE ai_conversation_state (
                    conversation_id TEXT PRIMARY KEY,
                    history TEXT NOT NULL,
                    overlays TEXT NOT NULL DEFAULT '[]'
                );
                INSERT INTO ai_conversations VALUES
                    ('conv_a', 'C:\\Books\\Old.pdf', 'Old', 'Legacy chat', 'chatgpt', 'gpt-6.2-sol', 'ses_a', 1, 5),
                    ('conv_b', 'C:\\Books\\Old.pdf', 'Old', 'Malformed', 'chatgpt', 'gpt-6.2-sol', 'ses_b', 1, 6),
                    ('conv_c', 'C:\\Books\\Old.pdf', 'Old', 'Title only', 'chatgpt', 'gpt-6.2-sol', 'ses_c', 1, 7);
                INSERT INTO ai_conversation_state VALUES
                    ('conv_a', '[{\"role\":\"user\",\"content\":\"Explain eigenvectors in chapter four\"},{\"role\":\"assistant\",\"content\":null}]', '[]'),
                    ('conv_b', 'not json at all', '[]');
                PRAGMA user_version = 3;",
            )
            .unwrap();
        }
        let s = Storage::open(&path).unwrap();
        let version: i64 = s
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 5);
        let results = s.ai_search_conversations(r"C:\Books\Old.pdf", "eigenvectors");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].record.id, "conv_a");
        assert!(results[0].record.effort.is_empty());
        assert!(results[0].snippet.as_deref().unwrap().contains("eigenvectors"));
        let by_title = s.ai_search_conversations(r"C:\Books\Old.pdf", "title only");
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].record.id, "conv_c");
        assert!(by_title[0].title_match);
        // Malformed history rows are skipped without breaking the migration.
        assert_eq!(s.ai_all_conversations().len(), 3);
        drop(s);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn per_book_layouts_and_meta_round_trip() {
        let s = Storage::open_in_memory().unwrap();
        assert!(s.book_layouts().is_empty());
        s.save_book_layout(r"C:\Books\Math.pdf", r#"{"v":1}"#).unwrap();
        s.save_book_layout(r"C:\Books\Math.pdf", r#"{"v":2}"#).unwrap();
        s.save_book_layout(r"C:\Books\Bio.pdf", r#"{"v":3}"#).unwrap();
        let mut layouts = s.book_layouts();
        layouts.sort();
        assert_eq!(
            layouts,
            vec![
                (r"C:\Books\Bio.pdf".to_string(), r#"{"v":3}"#.to_string()),
                (r"C:\Books\Math.pdf".to_string(), r#"{"v":2}"#.to_string()),
            ]
        );
        s.delete_book_layout(r"C:\Books\Bio.pdf").unwrap();
        assert_eq!(s.book_layouts().len(), 1);
        s.clear_book_layouts().unwrap();
        assert!(s.book_layouts().is_empty());
        assert!(s.meta("library_fs_v1").is_none());
        s.set_meta("library_fs_v1", "1").unwrap();
        assert_eq!(s.meta("library_fs_v1").as_deref(), Some("1"));
    }

    #[test]
    fn bookmark_annotations_round_trip() {
        let mut s = Storage::open_in_memory().unwrap();
        let b = s.touch_book(r"C:\Books\Bio.pdf", "Bio", 10).unwrap();
        let bookmark = Annotation {
            id: "bm1".into(),
            page: 3,
            color: MarkColor::Red,
            kind: AnnotationKind::Bookmark {},
        };
        s.replace_page_annotations(b.id, 3, &[bookmark]).unwrap();
        let loaded = s.annotations_for_book(b.id);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "bm1");
        assert_eq!(loaded[0].label(), "Bookmark");
        assert_eq!(loaded[0].snippet(), "Page 3");
        assert!(matches!(loaded[0].kind, AnnotationKind::Bookmark {}));
    }

    #[test]
    fn books_round_trip_and_progress_persists() {
        let s = Storage::open_in_memory().unwrap();
        let b = s.touch_book(r"C:\Books\Math.pdf", "Math", 300).unwrap();
        assert_eq!(b.last_page, 1);
        assert_eq!(b.page_count, 300);
        s.save_progress(b.id, 42).unwrap();
        s.save_view(
            b.id,
            ZoomMode::Custom(1.5),
            LayoutMode::Paged,
            Rotation::from_degrees(90),
            ScrollDirection::Horizontal,
        )
        .unwrap();
        let again = s.touch_book(r"C:\Books\Math.pdf", "Math", 300).unwrap();
        assert_eq!(again.last_page, 42);
        assert_eq!(again.zoom, ZoomMode::Custom(1.5));
        assert_eq!(again.layout, LayoutMode::Paged);
        assert_eq!(again.rotation.degrees(), 90);
        assert_eq!(again.scroll_direction, ScrollDirection::Horizontal);
        assert_eq!(s.books().len(), 1);
        s.reset_progress(r"C:\Books\Math.pdf").unwrap();
        let reset = s.book_by_id(b.id).unwrap();
        assert_eq!(reset.last_page, 1);
        assert_eq!(reset.zoom, ZoomMode::Custom(1.5));
        s.remove_book(b.id).unwrap();
        assert!(s.books().is_empty());
    }

    #[test]
    fn annotations_are_replaced_per_page() {
        let mut s = Storage::open_in_memory().unwrap();
        let b = s.touch_book(r"C:\Books\Bio.pdf", "Bio", 10).unwrap();
        let marks = sample_annotations();
        s.replace_page_annotations(b.id, 2, &marks).unwrap();
        let loaded = s.annotations_for_book(b.id);
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].id, "c1"); // ink has y=0.1, highlight 0.2, note 0.5
        // Replace page 2 with a single mark; others must disappear.
        s.replace_page_annotations(b.id, 2, &marks[..1]).unwrap();
        let loaded = s.annotations_for_book(b.id);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "a1");
        // Deleting the book cascades to marks.
        s.remove_book(b.id).unwrap();
        assert!(s.annotations_for_book(b.id).is_empty());
    }

    #[test]
    fn old_databases_gain_scroll_direction_with_vertical_default() {
        let path = std::env::temp_dir().join(format!(
            "jpdf-scroll-direction-migration-{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE books (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    path TEXT NOT NULL UNIQUE,
                    title TEXT NOT NULL,
                    page_count INTEGER NOT NULL,
                    last_page INTEGER NOT NULL DEFAULT 1,
                    zoom TEXT NOT NULL DEFAULT 'width',
                    custom_scale REAL NOT NULL DEFAULT 1.0,
                    layout TEXT NOT NULL DEFAULT 'scroll',
                    rotation INTEGER NOT NULL DEFAULT 0,
                    added_at INTEGER NOT NULL,
                    last_opened_at INTEGER NOT NULL
                );
                INSERT INTO books (path, title, page_count, added_at, last_opened_at)
                VALUES ('C:\\Books\\Old.pdf', 'Old', 10, 0, 0);",
            )
            .unwrap();
        }
        let s = Storage::open(&path).unwrap();
        let old = s.book_by_path(r"C:\Books\Old.pdf").unwrap();
        assert_eq!(old.scroll_direction, ScrollDirection::Vertical);
        let b = s.touch_book(r"C:\Books\New.pdf", "New", 5).unwrap();
        assert_eq!(b.scroll_direction, ScrollDirection::Vertical);
        s.save_view(
            b.id,
            ZoomMode::Width,
            LayoutMode::Scroll,
            Rotation::ZERO,
            ScrollDirection::Horizontal,
        )
        .unwrap();
        assert_eq!(
            s.book_by_id(b.id).unwrap().scroll_direction,
            ScrollDirection::Horizontal
        );
        drop(s);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn normalize_path_strips_verbatim_prefix() {
        let p = normalize_path(Path::new(r"\\?\C:\Books\Math.pdf"));
        assert_eq!(p, r"C:\Books\Math.pdf");
    }
}
