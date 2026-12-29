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

/// Settings JSON revision; bump when an old saved default needs rewriting.
pub const SETTINGS_VERSION: u32 = 1;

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
    FitWidth,
    #[default]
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
    /// Allow deleting/moving/renaming/importing files inside folder shortcut
    /// target views. Off by default; deleting the shortcut card itself is
    /// always allowed and only removes the shortcut.
    pub allow_shortcut_folder_changes: bool,
    /// Custom Library folder path; empty uses Documents\jpdf\Library.
    pub library_folder: String,
    pub default_zoom: DefaultZoom,
    pub default_layout: LayoutMode,
    /// Reading direction for continuous Scroll layout in new books.
    pub default_scroll_direction: ScrollDirection,
    pub theme: ThemePref,
    /// Memory budget for cached page bitmaps.
    pub cache_budget_mb: u32,
    #[serde(default = "default_lazy_free_tabs")]
    pub lazy_free_tabs: bool,
    #[serde(default)]
    pub lazy_library_tabs: bool,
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
    /// Extra guidance appended to every AI conversation's system prompt.
    #[serde(default)]
    pub ai_custom_instructions: String,
    /// Extra guidance appended to @presentation workflow prompts.
    #[serde(default)]
    pub ai_presentation_instructions: String,
    /// Extra guidance appended to @quiz workflow prompts.
    #[serde(default)]
    pub ai_quiz_instructions: String,
    /// Settings JSON revision (absent in older databases).
    #[serde(default)]
    pub version: u32,
}

fn default_lazy_free_tabs() -> bool {
    true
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
            allow_shortcut_folder_changes: false,
            library_folder: String::new(),
            default_zoom: DefaultZoom::FitHeight,
            default_layout: LayoutMode::Scroll,
            default_scroll_direction: ScrollDirection::Vertical,
            theme: ThemePref::Light,
            cache_budget_mb: DEFAULT_CACHE_MB,
            lazy_free_tabs: default_lazy_free_tabs(),
            lazy_library_tabs: false,
            multiple_bookmarks: false,
            group_marks_by: MarkGrouping::ByMark,
            undo_categories: UndoCategories::default(),
            ai_default_provider: String::new(),
            ai_default_model: String::new(),
            ai_default_effort: String::new(),
            ai_chatgpt_disabled_models: Vec::new(),
            ai_opencode_go_disabled_models: Vec::new(),
            ai_custom_instructions: String::new(),
            ai_presentation_instructions: String::new(),
            ai_quiz_instructions: String::new(),
            version: SETTINGS_VERSION,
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
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("jpdf");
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
    history TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ai_workflow_state (
    conversation_id TEXT NOT NULL,
    workflow_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (conversation_id, workflow_id)
);
CREATE TABLE IF NOT EXISTS ai_mark_proposals (
    conversation_id TEXT PRIMARY KEY REFERENCES ai_conversations(id) ON DELETE CASCADE,
    proposals TEXT NOT NULL
);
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
        Ok(Storage {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Open the default per-user database.
    pub fn open_default() -> rusqlite::Result<Storage> {
        Storage::open(&db_path())
    }

    /// In-memory database, for tests.
    pub fn open_in_memory() -> rusqlite::Result<Storage> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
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
            .query_row("SELECT value FROM settings WHERE key = 'app'", [], |row| {
                row.get(0)
            })
            .optional()
            .unwrap_or(None);
        let Some(json) = raw else {
            return Settings::default().sanitized();
        };
        match serde_json::from_str::<Settings>(&json) {
            Ok(mut settings) => {
                if settings.version < SETTINGS_VERSION {
                    // v1: first-open PDFs use Fit height instead of the old
                    // Fit width default (which showed ~200% on desktop windows).
                    if settings.version == 0 && settings.default_zoom == DefaultZoom::FitWidth {
                        settings.default_zoom = DefaultZoom::FitHeight;
                    }
                    settings.version = SETTINGS_VERSION;
                    let _ = self.save_settings(&settings);
                }
                settings.sanitized()
            }
            Err(_) => Settings::default().sanitized(),
        }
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

    // ----- per-book tab/split layouts ---------------------------------------

    /// All remembered book layouts as `(normalized path, serialized JSON)`.
    pub fn book_layouts(&self) -> Vec<(String, String)> {
        let Ok(mut stmt) = self.conn.prepare("SELECT path, layout FROM book_layouts") else {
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

    pub fn rename_ai_conversation(
        &self,
        id: &str,
        title: &str,
        updated_at: i64,
    ) -> rusqlite::Result<()> {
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
        self.conn.execute(
            "DELETE FROM ai_conversation_state WHERE conversation_id = ?1",
            params![id],
        )?;
        self.conn.execute(
            "DELETE FROM ai_workflow_state WHERE conversation_id = ?1",
            params![id],
        )?;
        self.conn.execute(
            "DELETE FROM ai_mark_proposals WHERE conversation_id = ?1",
            params![id],
        )?;
        self.conn
            .execute("DELETE FROM ai_conversations WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Persisted AI mark proposal groups for one conversation.
    pub fn load_ai_mark_proposals(
        &self,
        conversation_id: &str,
    ) -> Vec<crate::ai::marks::AiMarkProposal> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT proposals FROM ai_mark_proposals WHERE conversation_id = ?1",
                params![conversation_id],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        row.and_then(|raw| serde_json::from_str::<Vec<crate::ai::marks::AiMarkProposal>>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save_ai_mark_proposals(
        &self,
        conversation_id: &str,
        proposals: &[crate::ai::marks::AiMarkProposal],
    ) -> rusqlite::Result<()> {
        if proposals.is_empty() {
            self.conn.execute(
                "DELETE FROM ai_mark_proposals WHERE conversation_id = ?1",
                params![conversation_id],
            )?;
            return Ok(());
        }
        let raw = serde_json::to_string(proposals).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "INSERT INTO ai_mark_proposals (conversation_id, proposals)
             VALUES (?1, ?2)
             ON CONFLICT(conversation_id) DO UPDATE SET proposals = excluded.proposals",
            params![conversation_id, raw],
        )?;
        Ok(())
    }

    /// All persisted workflow rows for one conversation: `(workflow_id, kind, state JSON)`.
    pub fn ai_workflow_states(&self, conversation_id: &str) -> Vec<(String, String, String)> {
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT workflow_id, kind, state FROM ai_workflow_state
             WHERE conversation_id = ?1 ORDER BY workflow_id",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![conversation_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn save_ai_workflow_state(
        &self,
        conversation_id: &str,
        workflow_id: &str,
        kind: &str,
        state: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO ai_workflow_state (conversation_id, workflow_id, kind, state)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(conversation_id, workflow_id) DO UPDATE SET
                kind = excluded.kind,
                state = excluded.state",
            params![conversation_id, workflow_id, kind, state],
        )?;
        Ok(())
    }

    pub fn delete_ai_workflow_state(
        &self,
        conversation_id: &str,
        workflow_id: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM ai_workflow_state WHERE conversation_id = ?1 AND workflow_id = ?2",
            params![conversation_id, workflow_id],
        )?;
        Ok(())
    }

    pub fn delete_ai_workflow_states_for_conversation(
        &self,
        conversation_id: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM ai_workflow_state WHERE conversation_id = ?1",
            params![conversation_id],
        )?;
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
        let needle_text = query
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if needle_text.is_empty() {
            let Ok(mut stmt) = self.conn.prepare(
                "SELECT id, book_path, book_title, title, provider, model, effort, session_id, created_at, updated_at
                 FROM ai_conversations WHERE book_path = ?1 ORDER BY updated_at DESC, created_at DESC",
            ) else {
                return Vec::new();
            };
            return stmt
                .query_map(params![book_path], Self::row_to_ai_conversation)
                .map(|rows| {
                    rows.filter_map(|row| row.ok())
                        .map(|record| AiConversationSearchResult {
                            record,
                            snippet: None,
                            title_match: false,
                            match_count: 0,
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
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

    pub fn load_ai_conversation_state(&self, id: &str) -> Vec<serde_json::Value> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT history FROM ai_conversation_state WHERE conversation_id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        row.and_then(|history| serde_json::from_str::<Vec<serde_json::Value>>(&history).ok())
            .unwrap_or_default()
    }

    pub fn save_ai_conversation_state(
        &self,
        id: &str,
        history: &[serde_json::Value],
        updated_at: i64,
    ) -> rusqlite::Result<()> {
        let search_text = search_text_from_history(history);
        let history = serde_json::to_string(history).unwrap_or_else(|_| "[]".to_string());
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO ai_conversation_state (conversation_id, history)
             VALUES (?1, ?2)
             ON CONFLICT(conversation_id) DO UPDATE SET history = excluded.history",
            params![id, history],
        )?;
        tx.execute(
            "UPDATE ai_conversations SET search_text = ?2 WHERE id = ?1",
            params![id, search_text],
        )?;
        tx.execute(
            "UPDATE ai_conversations SET updated_at = ?2 WHERE id = ?1",
            params![id, updated_at],
        )?;
        tx.commit()?;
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
    pub fn touch_book(
        &self,
        path: &str,
        title: &str,
        page_count: usize,
    ) -> rusqlite::Result<BookRecord> {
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
        self.conn
            .query_row(
                &format!("SELECT {} FROM books WHERE path = ?1", Self::BOOK_COLUMNS),
                params![path],
                Self::row_to_book,
            )
            .optional()?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)
    }

    /// Move a book record (progress, view, annotations and per-book layout)
    /// from `old_path` to `new_path` without losing its history. If a record
    /// already exists at `new_path`, that record is returned unchanged.
    pub fn rekey_book(
        &self,
        old_path: &str,
        new_path: &str,
        title: &str,
        page_count: usize,
    ) -> rusqlite::Result<BookRecord> {
        let tx = self.conn.unchecked_transaction()?;
        let old_id: Option<i64> = tx
            .query_row(
                "SELECT id FROM books WHERE path = ?1",
                params![old_path],
                |row| row.get(0),
            )
            .optional()?;
        let new_exists: Option<i64> = tx
            .query_row(
                "SELECT id FROM books WHERE path = ?1",
                params![new_path],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = old_id
            && new_exists.is_none()
        {
            tx.execute(
                "UPDATE books SET path = ?2, title = ?3, page_count = ?4,
                    last_page = MIN(last_page, ?4)
                 WHERE id = ?1",
                params![id, new_path, title, page_count.max(1) as i64],
            )?;
            let layout: Option<String> = tx
                .query_row(
                    "SELECT layout FROM book_layouts WHERE path = ?1",
                    params![old_path],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(raw) = layout {
                let pair = [(old_path.to_string(), new_path.to_string())];
                let updated = rewrite_saved_layout_paths(&raw, &pair);
                tx.execute(
                    "DELETE FROM book_layouts WHERE path = ?1 AND path != ?2",
                    params![new_path, old_path],
                )?;
                tx.execute(
                    "UPDATE book_layouts SET path = ?2, layout = ?3 WHERE path = ?1",
                    params![old_path, new_path, updated],
                )?;
            }
            tx.execute(
                "UPDATE ai_conversations SET book_path = ?2 WHERE book_path = ?1",
                params![old_path, new_path],
            )?;
            Self::move_ai_document_paths(&tx, &[(old_path.to_string(), new_path.to_string())])?;
        }
        let record = tx.query_row(
            &format!("SELECT {} FROM books WHERE path = ?1", Self::BOOK_COLUMNS),
            params![new_path],
            Self::row_to_book,
        )?;
        tx.commit()?;
        Ok(record)
    }

    pub fn remove_book(&self, id: i64) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM books WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Rewrite stored book/layout/conversation paths after the Library folder
    /// was moved from `old_root` to `new_root`.
    pub fn move_library_paths(&self, old_root: &Path, new_root: &Path) -> rusqlite::Result<()> {
        self.move_paths(&[(normalize_path(old_root), normalize_path(new_root))])
    }

    /// Rewrite stored paths for moved or renamed files and folders. Each pair
    /// maps an old normalized path prefix to its actual destination.
    pub fn move_paths(&self, pairs: &[(String, String)]) -> rusqlite::Result<()> {
        // The caller already normalized these paths. Resolving the old name
        // again after a case-only rename would resolve to the new spelling.
        if pairs.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        let book_rows: Vec<(i64, String)> = {
            let mut stmt = tx.prepare("SELECT id, path FROM books")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        // Vacate every moving key before clearing stale destination records.
        // Otherwise A -> B, B -> C could cascade-delete B's annotations.
        // NUL is impossible in a Windows path, and these keys never commit.
        let mut books = Vec::new();
        for (id, path) in book_rows {
            if let Some(updated) = replace_stored_prefix(&path, pairs)
                && updated != path
            {
                tx.execute(
                    "UPDATE books SET path = char(0) || id WHERE id = ?1",
                    params![id],
                )?;
                books.push((id, updated));
            }
        }
        for (_, path) in &books {
            tx.execute("DELETE FROM books WHERE path = ?1", params![path])?;
        }
        for (id, path) in books {
            let title = title_from_path(&path);
            tx.execute(
                "UPDATE books SET path = ?2, title = ?3 WHERE id = ?1",
                params![id, path, title],
            )?;
        }
        let layout_rows: Vec<(String, String)> = {
            let mut stmt = tx.prepare("SELECT path, layout FROM book_layouts")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut layouts = Vec::new();
        for (path, layout) in layout_rows {
            if let Some(updated) = replace_stored_prefix(&path, pairs)
                && updated != path
            {
                tx.execute("DELETE FROM book_layouts WHERE path = ?1", params![path])?;
                layouts.push((updated, rewrite_saved_layout_paths(&layout, pairs)));
            }
        }
        for (path, _) in &layouts {
            tx.execute("DELETE FROM book_layouts WHERE path = ?1", params![path])?;
        }
        for (path, layout) in layouts {
            tx.execute(
                "INSERT INTO book_layouts(path, layout) VALUES (?1, ?2)",
                params![path, layout],
            )?;
        }
        let conversation_rows: Vec<(String, String)> = {
            let mut stmt = tx.prepare("SELECT id, book_path FROM ai_conversations")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        Self::move_ai_document_paths(&tx, pairs)?;
        for (id, path) in conversation_rows {
            if let Some(updated) = replace_stored_prefix(&path, pairs) {
                let title = title_from_path(&updated);
                tx.execute(
                    "UPDATE ai_conversations SET book_path = ?2, book_title = ?3 WHERE id = ?1",
                    params![id, updated, title],
                )?;
            }
        }
        tx.commit()
    }

    fn move_ai_document_paths(
        tx: &rusqlite::Transaction<'_>,
        pairs: &[(String, String)],
    ) -> rusqlite::Result<()> {
        let proposal_rows: Vec<(String, String)> = {
            let mut stmt =
                tx.prepare("SELECT conversation_id, proposals FROM ai_mark_proposals")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (conversation_id, raw) in proposal_rows {
            let Ok(mut groups) =
                serde_json::from_str::<Vec<crate::ai::marks::AiMarkProposal>>(&raw)
            else {
                continue;
            };
            let mut changed = false;
            for item in groups.iter_mut().flat_map(|group| group.marks.iter_mut()) {
                if let Some(updated) = replace_stored_prefix(&item.document_path, pairs) {
                    item.document_path = updated;
                    changed = true;
                }
            }
            if changed {
                let raw = serde_json::to_string(&groups)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                tx.execute(
                    "UPDATE ai_mark_proposals SET proposals = ?2 WHERE conversation_id = ?1",
                    params![conversation_id, raw],
                )?;
            }
        }
        // A presentation can target a different open book than its conversation.
        // Only rewrite local presentation fields, never user text or tool inputs.
        let mut drafts = tx.prepare(
            "SELECT conversation_id, workflow_id, state FROM ai_workflow_state
             WHERE kind = 'presentation_draft'",
        )?;
        let mut rows = drafts.query([])?;
        while let Some(row) = rows.next()? {
            let Ok(mut draft) =
                serde_json::from_str::<serde_json::Value>(&row.get::<_, String>(2)?)
            else {
                continue;
            };
            if rewrite_document_path(&mut draft, pairs) {
                tx.execute(
                    "UPDATE ai_workflow_state SET state = ?3
                     WHERE conversation_id = ?1 AND workflow_id = ?2",
                    params![row.get_ref(0)?, row.get_ref(1)?, draft.to_string()],
                )?;
            }
        }
        let mut histories = tx.prepare(
            "SELECT conversation_id, history FROM ai_conversation_state WHERE instr(history, ?1) > 0",
        )?;
        let mut rows = histories.query([crate::ai::workflow::PRESENTATION_ITEM_TYPE])?;
        while let Some(row) = rows.next()? {
            let Ok(mut history) =
                serde_json::from_str::<Vec<serde_json::Value>>(&row.get::<_, String>(1)?)
            else {
                continue;
            };
            if remap_presentation_history(&mut history, pairs) {
                let raw = serde_json::to_string(&history)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                tx.execute(
                    "UPDATE ai_conversation_state SET history = ?2 WHERE conversation_id = ?1",
                    params![row.get_ref(0)?, raw],
                )?;
            }
        }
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
    let mut hidden_turn = false;
    for item in history {
        if total >= MAX_AI_SEARCH_TEXT_CHARS {
            break;
        }
        let item_type = item.get("type").and_then(serde_json::Value::as_str);
        let role = item.get("role").and_then(serde_json::Value::as_str);
        if item_type == Some(crate::ai::workflow::HIDDEN_TURN_ITEM_TYPE) {
            hidden_turn = true;
            continue;
        }
        if matches!(
            item_type,
            Some(crate::ai::workflow::PRESENTATION_ITEM_TYPE)
                | Some(crate::ai::workflow::QUIZ_SETUP_ITEM_TYPE)
                | Some(crate::ai::workflow::QUIZ_ATTEMPT_ITEM_TYPE)
        ) {
            hidden_turn = false;
            continue;
        }
        if item_type == Some(crate::ai::workflow::HIDDEN_USER_ITEM_TYPE) {
            continue;
        }
        if role == Some("user") {
            hidden_turn = false;
        }
        if hidden_turn {
            continue;
        }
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
                            if let Some(text) = part.get("text").and_then(serde_json::Value::as_str)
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
    let mut collapsed = String::with_capacity(text.len().min(remaining));
    for word in text.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    if collapsed.is_empty() {
        return;
    }
    let len = collapsed.chars().count();
    let piece: String = if len > remaining {
        collapsed.chars().take(remaining).collect()
    } else {
        collapsed
    };
    let len = len.min(remaining);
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
    if text.is_ascii() && needle.iter().all(|ch| ch.is_ascii()) {
        let needle_bytes: Vec<u8> = needle.iter().map(|ch| *ch as u8).collect();
        let haystack = text.as_bytes();
        if needle_bytes.len() > haystack.len() {
            return None;
        }
        let mut count = 0usize;
        let mut first = None;
        let mut index = 0usize;
        while index + needle_bytes.len() <= haystack.len() {
            if haystack[index..index + needle_bytes.len()]
                .iter()
                .zip(&needle_bytes)
                .all(|(byte, expected)| byte.to_ascii_lowercase() == *expected)
            {
                count += 1;
                if first.is_none() {
                    first = Some(index);
                }
                index += needle_bytes.len();
            } else {
                index += 1;
            }
        }
        let first = first?;
        let end = first + needle_bytes.len() - 1;
        let from = first.saturating_sub(60);
        let to = (end + 1 + 80).min(text.len());
        let snippet = bounded_snippet(&text[from..to], from > 0, to < text.len());
        return Some(ContentMatch {
            count,
            first_pos: first,
            snippet,
        });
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
    let raw: String = chars[from..to].iter().collect();
    let snippet = bounded_snippet(&raw, from > 0, to < chars.len());
    Some(ContentMatch {
        count,
        first_pos: first,
        snippet,
    })
}

fn bounded_snippet(raw: &str, truncated_start: bool, truncated_end: bool) -> String {
    let mut collapsed = String::with_capacity(raw.len() + 2);
    for word in raw.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    if truncated_start {
        collapsed.insert(0, '…');
    }
    if truncated_end {
        collapsed.push('…');
    }
    if collapsed.chars().count() > 180 {
        collapsed = collapsed.chars().take(179).collect();
        collapsed.push('…');
    }
    collapsed
}

fn replace_stored_prefix(path: &str, mappings: &[(String, String)]) -> Option<String> {
    mappings.iter().find_map(|(old, new)| {
        if path.len() < old.len()
            || !path.is_char_boundary(old.len())
            || !path[..old.len()].eq_ignore_ascii_case(old)
        {
            return None;
        }
        let rest = &path[old.len()..];
        if rest.is_empty() {
            return Some(new.to_string());
        }
        (rest.starts_with('\\') || rest.starts_with('/')).then(|| format!("{new}{rest}"))
    })
}

fn rewrite_document_path(value: &mut serde_json::Value, pairs: &[(String, String)]) -> bool {
    let Some(updated) = value
        .get("document_path")
        .and_then(|path| path.as_str())
        .and_then(|path| replace_stored_prefix(path, pairs))
    else {
        return false;
    };
    value["document_path"] = serde_json::Value::String(updated);
    true
}

pub fn remap_presentation_history(
    history: &mut [serde_json::Value],
    pairs: &[(String, String)],
) -> bool {
    let mut changed = false;
    for item in history {
        if item["type"] == crate::ai::workflow::PRESENTATION_ITEM_TYPE
            && let Some(deck) = item.get_mut("deck")
        {
            changed |= rewrite_document_path(deck, pairs);
        }
    }
    changed
}

fn rewrite_saved_layout_paths(raw: &str, mappings: &[(String, String)]) -> String {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return raw.to_string();
    };
    let Some(tabs) = value.get_mut("tabs").and_then(|tabs| tabs.as_array_mut()) else {
        return raw.to_string();
    };
    let mut changed = false;
    for tab in tabs {
        let Some(object) = tab.as_object_mut() else {
            continue;
        };
        let Some(updated) = object
            .get("path")
            .and_then(|path| path.as_str())
            .and_then(|path| replace_stored_prefix(path, mappings))
        else {
            continue;
        };
        object.insert("path".to_string(), serde_json::Value::String(updated));
        changed = true;
    }
    if changed {
        value.to_string()
    } else {
        raw.to_string()
    }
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
    if let Some(stripped) = text.strip_prefix(r"\\?\")
        && stripped.as_bytes().get(1) == Some(&b':')
    {
        return stripped.to_string();
    }
    text
}

/// Normalize a path while preserving the leaf name's casing. Use for the
/// source side of a move or rename that already happened: on Windows a
/// case-only rename leaves the old spelling resolvable, so canonicalizing the
/// full path would return the new casing instead of the stored old key. The
/// parent directory still resolves through `canonicalize` so short (8.3) and
/// non-canonical directory spellings match stored keys.
pub fn normalize_lexical_path(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let resolved = match (absolute.parent(), absolute.file_name()) {
        (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
            std::fs::canonicalize(parent)
                .map(|parent| parent.join(name))
                .unwrap_or_else(|_| absolute.clone())
        }
        _ => absolute,
    };
    let text = resolved.to_string_lossy().into_owned();
    if let Some(stripped) = text.strip_prefix(r"\\?\")
        && stripped.as_bytes().get(1) == Some(&b':')
    {
        return stripped.to_string();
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
    if !value.is_finite() {
        return 0.0;
    }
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
    if !rect.x.is_finite() || !rect.y.is_finite() || !rect.w.is_finite() || !rect.h.is_finite() {
        return None;
    }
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
    fn ai_workflow_state_round_trip_and_delete() {
        let s = Storage::open_in_memory().unwrap();
        s.insert_ai_conversation(&AiConversationRecord {
            id: "conv_w".to_string(),
            book_path: r"C:\Books\Bio.pdf".to_string(),
            book_title: "Bio".to_string(),
            title: "Chat".to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt".to_string(),
            effort: String::new(),
            session_id: "ses".to_string(),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
        s.save_ai_workflow_state("conv_w", "quiz-1", "quiz_setup", r#"{"id":"quiz-1"}"#)
            .unwrap();
        s.save_ai_workflow_state("conv_w", "quiz-1", "quiz_setup", r#"{"id":"quiz-1","x":2}"#)
            .unwrap();
        s.save_ai_workflow_state("conv_w", "pending", "pending", r#"{"mode":"quiz"}"#)
            .unwrap();
        let rows = s.ai_workflow_states("conv_w");
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0],
            (
                "pending".to_string(),
                "pending".to_string(),
                r#"{"mode":"quiz"}"#.to_string()
            )
        );
        assert_eq!(
            rows[1],
            (
                "quiz-1".to_string(),
                "quiz_setup".to_string(),
                r#"{"id":"quiz-1","x":2}"#.to_string()
            )
        );
        s.delete_ai_workflow_state("conv_w", "pending").unwrap();
        assert_eq!(s.ai_workflow_states("conv_w").len(), 1);
        s.delete_ai_conversation("conv_w").unwrap();
        assert!(s.ai_workflow_states("conv_w").is_empty());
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
        assert_eq!(
            s.settings().default_scroll_direction,
            ScrollDirection::Vertical
        );
        let mut custom = Settings {
            resume_last_position: false,
            default_zoom: DefaultZoom::Actual,
            default_scroll_direction: ScrollDirection::Horizontal,
            theme: ThemePref::Dark,
            cache_budget_mb: 9999,
            multiple_bookmarks: true,
            group_marks_by: MarkGrouping::ByPage,
            remember_tabs: false,
            reopen_last_session: true,
            recents_enabled: false,
            import_preference: ImportPreference::Copy,
            ai_default_provider: "opencode-go".to_string(),
            ai_default_model: "gpt-6.2-sol".to_string(),
            ai_default_effort: "high".to_string(),
            ai_chatgpt_disabled_models: vec!["gpt-6.2-sol".to_string()],
            ai_opencode_go_disabled_models: vec!["glm-5".to_string(), "kimi-k2".to_string()],
            ..Default::default()
        };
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
    }

    #[test]
    fn old_fit_width_default_migrates_to_fit_height() {
        let s = Storage::open_in_memory().unwrap();
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old.as_object_mut().unwrap().remove("version");
        old["default_zoom"] = serde_json::json!("fitwidth");
        s.conn
            .execute(
                "INSERT INTO settings (key, value) VALUES ('app', ?1)",
                params![old.to_string()],
            )
            .unwrap();
        let loaded = s.settings();
        assert_eq!(loaded.default_zoom, DefaultZoom::FitHeight);
        assert_eq!(loaded.version, SETTINGS_VERSION);
        let raw: String = s
            .conn
            .query_row("SELECT value FROM settings WHERE key = 'app'", [], |row| {
                row.get(0)
            })
            .unwrap();
        let saved: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(saved["default_zoom"], "fitheight");
        assert_eq!(saved["version"], SETTINGS_VERSION);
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
        assert!(s.load_ai_conversation_state("conv_1").is_empty());
        s.save_ai_conversation_state("conv_1", &history, 40)
            .unwrap();
        assert_eq!(s.load_ai_conversation_state("conv_1"), history);
        assert_eq!(s.ai_conversation("conv_1").unwrap().updated_at, 40);

        s.save_ai_conversation_state("conv_1", &history[..1], 41)
            .unwrap();
        let loaded_history = s.load_ai_conversation_state("conv_1");
        assert_eq!(loaded_history.len(), 1);

        s.delete_ai_conversation("conv_1").unwrap();
        assert!(s.ai_conversation("conv_1").is_none());
        assert!(s.load_ai_conversation_state("conv_1").is_empty());
        assert_eq!(s.ai_conversations_for_book(r"C:\Books\Math.pdf").len(), 1);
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

        let image = crate::ai::responses::ImageAttachment::new(
            "crop.png",
            "image/png",
            "ZGVyaXZhdGl2ZSBzZWNyZXQ=",
        );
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
                (
                    "First derivative question",
                    "A derivative shows a slope. Derivative again.",
                    vec![],
                ),
                ("More derivative talk", "Yes, derivative.", vec![]),
            ]),
            31,
        )
        .unwrap();
        s.save_ai_conversation_state(
            "one",
            &history(vec![("A derivative appears once.", "Okay.", vec![])]),
            41,
        )
        .unwrap();
        s.save_ai_conversation_state(
            "image",
            &history(vec![("Pictures", "Attached.", vec![image])]),
            51,
        )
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
        assert!(
            snippet.contains("derivative") || snippet.contains("Derivative"),
            "{snippet}"
        );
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
            &history(vec![(
                "Completely different topic",
                "No old word here.",
                vec![],
            )]),
            70,
        )
        .unwrap();
        let old = s.ai_search_conversations(r"C:\Books\Math.pdf", "derivative");
        assert!(old.iter().all(|r| r.record.id != "many"), "{old:?}");
        let new = s.ai_search_conversations(r"C:\Books\Math.pdf", "different topic");
        assert!(
            new.iter()
                .any(|r| r.record.id == "many" && r.snippet.is_some())
        );

        // Deleting removes indexed rows with the conversation.
        s.delete_ai_conversation("exact").unwrap();
        let results = s.ai_search_conversations(r"C:\Books\Math.pdf", "derivative");
        assert!(results.iter().all(|r| r.record.id != "exact"));
    }

    #[test]
    fn per_book_layouts_round_trip() {
        let s = Storage::open_in_memory().unwrap();
        assert!(s.book_layouts().is_empty());
        s.save_book_layout(r"C:\Books\Math.pdf", r#"{"v":1}"#)
            .unwrap();
        s.save_book_layout(r"C:\Books\Math.pdf", r#"{"v":2}"#)
            .unwrap();
        s.save_book_layout(r"C:\Books\Bio.pdf", r#"{"v":3}"#)
            .unwrap();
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
    fn rekey_book_moves_progress_layouts_and_conversations() {
        let s = Storage::open_in_memory().unwrap();
        let old = r"C:\Outside\Book.pdf";
        let new = r"C:\Library\Book.pdf";
        let b = s.touch_book(old, "Book", 10).unwrap();
        s.save_progress(b.id, 7).unwrap();
        s.save_book_layout(old, r#"{"v":3,"tabs":[{"path":"C:\\Outside\\Book.pdf"}]}"#)
            .unwrap();
        let conversation = AiConversationRecord {
            id: "conv_rekey".to_string(),
            book_path: old.to_string(),
            book_title: "Book".to_string(),
            title: "Chat".to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt".to_string(),
            effort: String::new(),
            session_id: "ses_1".to_string(),
            created_at: 1,
            updated_at: 2,
        };
        s.insert_ai_conversation(&conversation).unwrap();

        let moved = s.rekey_book(old, new, "Book copy", 5).unwrap();
        assert_eq!(moved.id, b.id);
        assert_eq!(moved.path, new);
        assert_eq!(moved.title, "Book copy");
        assert_eq!(moved.page_count, 5);
        assert_eq!(
            moved.last_page, 5,
            "progress is clamped to the new page count"
        );
        assert!(s.book_by_path(old).is_none());
        assert_eq!(s.book_by_path(new).unwrap().id, b.id);
        assert_eq!(
            s.book_layouts(),
            vec![(
                new.to_string(),
                r#"{"tabs":[{"path":"C:\\Library\\Book.pdf"}],"v":3}"#.to_string()
            )]
        );
        assert_eq!(s.ai_conversation("conv_rekey").unwrap().book_path, new);

        // An existing destination record is never overwritten by a rekey.
        let other = s.touch_book(r"C:\Other\Old.pdf", "Old", 3).unwrap();
        let existing = s.touch_book(r"C:\Other\New.pdf", "New", 4).unwrap();
        let result = s
            .rekey_book(r"C:\Other\Old.pdf", r"C:\Other\New.pdf", "Old", 3)
            .unwrap();
        assert_eq!(result.id, existing.id);
        assert_eq!(s.book_by_path(r"C:\Other\New.pdf").unwrap().id, existing.id);
        assert_eq!(s.book_by_id(other.id).unwrap().path, r"C:\Other\Old.pdf");
    }

    #[test]
    fn move_library_paths_rewrites_stored_prefixes_only() {
        let s = Storage::open_in_memory().unwrap();
        let old = r"C:\OldLibrary";
        let new = r"C:\NewLibrary";
        let moved = s.touch_book(r"C:\OldLibrary\Sub\A.pdf", "A", 2).unwrap();
        let stale = s
            .touch_book(r"C:\NewLibrary\Sub\A.pdf", "Stale", 1)
            .unwrap();
        let sibling = s.touch_book(r"C:\OldLibrary2\B.pdf", "B", 2).unwrap();
        s.save_book_layout(
            r"C:\OldLibrary\Sub\A.pdf",
            r#"{"tabs":[{"path":"C:\\OldLibrary\\Sub\\A.pdf"}]}"#,
        )
        .unwrap();
        s.insert_ai_conversation(&AiConversationRecord {
            id: "conv_move".to_string(),
            book_path: r"C:\OldLibrary\Sub\A.pdf".to_string(),
            book_title: "A".to_string(),
            title: "Chat".to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt".to_string(),
            effort: String::new(),
            session_id: "ses".to_string(),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
        s.move_library_paths(Path::new(old), Path::new(new))
            .unwrap();
        assert_eq!(
            s.book_by_id(moved.id).unwrap().path,
            r"C:\NewLibrary\Sub\A.pdf"
        );
        assert!(s.book_by_id(stale.id).is_none());
        assert_eq!(
            s.book_layouts(),
            vec![(
                r"C:\NewLibrary\Sub\A.pdf".to_string(),
                r#"{"tabs":[{"path":"C:\\NewLibrary\\Sub\\A.pdf"}]}"#.to_string()
            )]
        );
        assert_eq!(
            s.ai_conversation("conv_move").unwrap().book_path,
            r"C:\NewLibrary\Sub\A.pdf"
        );
        assert_eq!(
            s.book_by_id(sibling.id).unwrap().path,
            r"C:\OldLibrary2\B.pdf"
        );
    }

    #[test]
    fn move_paths_refreshes_book_and_conversation_titles() {
        let s = Storage::open_in_memory().unwrap();
        let old = r"C:\Library\Old.pdf";
        let new = r"C:\Library\New.pdf";
        let book = s.touch_book(old, "Old", 3).unwrap();
        s.insert_ai_conversation(&AiConversationRecord {
            id: "conv_title".to_string(),
            book_path: old.to_string(),
            book_title: "Old".to_string(),
            title: "Chat".to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt".to_string(),
            effort: String::new(),
            session_id: "ses".to_string(),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
        s.move_paths(&[(old.to_string(), new.to_string())]).unwrap();
        assert_eq!(s.book_by_id(book.id).unwrap().title, "New");
        let conversation = s.ai_conversation("conv_title").unwrap();
        assert_eq!(conversation.book_path, new);
        assert_eq!(conversation.book_title, "New");
    }

    #[test]
    fn overlapping_moves_keep_both_book_ids_layouts_and_marks() {
        let mut s = Storage::open_in_memory().unwrap();
        let a = r"C:\Library\A.pdf";
        let b = r"C:\Library\B.pdf";
        let first = s.touch_book(a, "A", 3).unwrap();
        let second = s.touch_book(b, "B", 3).unwrap();
        s.replace_page_annotations(second.id, 2, &sample_annotations())
            .unwrap();
        s.save_book_layout(a, "first").unwrap();
        s.save_book_layout(b, "second").unwrap();
        s.move_paths(&[(a.into(), b.into()), (b.into(), a.into())])
            .unwrap();
        assert_eq!(s.book_by_path(a).unwrap().id, second.id);
        assert_eq!(s.book_by_path(b).unwrap().id, first.id);
        assert_eq!(s.annotations_for_book(second.id).len(), 3);
        let layouts = s.book_layouts();
        assert!(layouts.contains(&(a.into(), "second".into())));
        assert!(layouts.contains(&(b.into(), "first".into())));

        let collision = r"C:\Library\Merged.pdf";
        assert!(
            s.move_paths(&[(a.into(), collision.into()), (b.into(), collision.into())])
                .is_err()
        );
        assert_eq!(s.book_by_path(a).unwrap().id, second.id);
        assert_eq!(s.book_by_path(b).unwrap().id, first.id);
        assert_eq!(s.annotations_for_book(second.id).len(), 3);
    }

    #[test]
    fn case_only_rename_and_rekey_follow_presentation_targets_in_other_chats() {
        use serde_json::json;

        let s = Storage::open_in_memory().unwrap();
        let old = r"C:\Outside\Bio.pdf";
        let renamed = r"C:\OUTSIDE\Bio.pdf";
        let new = r"C:\Library\Bio.pdf";
        let book = s.touch_book(old, "Bio", 5).unwrap();
        let chat = test_conversation("chat", "Math", 1);
        s.insert_ai_conversation(&chat).unwrap();
        let deck = json!({"document_path":old, "title":"Biology"});
        let history = [
            json!({"type":"message", "content":old}),
            json!({"type":"jpdf_presentation", "deck":deck}),
        ];
        s.save_ai_conversation_state("chat", &history, 2).unwrap();
        s.save_ai_workflow_state("chat", "draft", "presentation_draft", &deck.to_string())
            .unwrap();
        s.move_paths(&[(r"C:\Outside".into(), r"C:\OUTSIDE".into())])
            .unwrap();
        assert_eq!(s.book_by_path(renamed).unwrap().id, book.id);
        assert_eq!(
            s.load_ai_conversation_state("chat")[1]["deck"]["document_path"],
            renamed
        );
        s.rekey_book(renamed, new, "Bio", 5).unwrap();
        let saved = s.load_ai_conversation_state("chat");
        assert_eq!(saved[0], history[0]);
        assert_eq!(saved[1]["deck"]["document_path"], new);
        let draft: serde_json::Value =
            serde_json::from_str(&s.ai_workflow_states("chat")[0].2).unwrap();
        assert_eq!(draft["document_path"], new);
        assert_eq!(s.ai_conversation("chat").unwrap().book_path, chat.book_path);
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
    fn normalize_path_strips_verbatim_prefix() {
        let p = normalize_path(Path::new(r"\\?\C:\Books\Math.pdf"));
        assert_eq!(p, r"C:\Books\Math.pdf");
        assert_eq!(
            normalize_lexical_path(Path::new(r"\\?\C:\Books\Book.pdf")),
            r"C:\Books\Book.pdf"
        );
    }

    #[test]
    fn normalize_lexical_path_resolves_parent_and_keeps_leaf_case() {
        let dir = std::env::temp_dir().join(format!(
            "jpdf-lexical-test-{}-{}",
            std::process::id(),
            crate::ai::util::now_unix_millis()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Book-Case.pdf");
        std::fs::write(&file, b"x").unwrap();
        let lexical = normalize_lexical_path(&file);
        assert!(lexical.ends_with("Book-Case.pdf"));
        assert_eq!(
            Path::new(&lexical)
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned()),
            Some(normalize_path(&dir))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ai_mark_proposals_round_trip_cascade_and_follow_book_paths() {
        use crate::ai::marks::{AiMarkProposal, AiMarkStatus};
        let s = Storage::open_in_memory().unwrap();
        let old = r"C:\OldLibrary\Math.pdf";
        let _book = s.touch_book(old, "Math", 10).unwrap();
        s.insert_ai_conversation(&AiConversationRecord {
            id: "conv_marks".to_string(),
            book_path: old.to_string(),
            book_title: "Math".to_string(),
            title: "Marks".to_string(),
            provider: "chatgpt".to_string(),
            model: "gpt".to_string(),
            effort: String::new(),
            session_id: "ses".to_string(),
            created_at: 1,
            updated_at: 1,
        })
        .unwrap();
        let mut proposal = AiMarkProposal {
            id: "marks-1".to_string(),
            call_ids: vec!["call_1".to_string()],
            status: AiMarkStatus::Pending,
            marks: sample_annotations()[..2]
                .iter()
                .map(|mark| crate::ai::marks::AiMarkProposalItem {
                    document_path: old.to_string(),
                    mark: mark.clone(),
                })
                .collect(),
        };
        assert!(s.load_ai_mark_proposals("conv_marks").is_empty());
        s.save_ai_mark_proposals("conv_marks", std::slice::from_ref(&proposal))
            .unwrap();
        assert_eq!(
            s.load_ai_mark_proposals("conv_marks"),
            vec![proposal.clone()]
        );
        proposal.status = AiMarkStatus::Confirmed;
        s.save_ai_mark_proposals("conv_marks", std::slice::from_ref(&proposal))
            .unwrap();
        assert_eq!(
            s.load_ai_mark_proposals("conv_marks")
                .first()
                .unwrap()
                .status,
            AiMarkStatus::Confirmed
        );
        let new = r"C:\NewLibrary\Math.pdf";
        s.move_library_paths(Path::new(r"C:\OldLibrary"), Path::new(r"C:\NewLibrary"))
            .unwrap();
        assert_eq!(
            s.load_ai_mark_proposals("conv_marks")[0].marks[0].document_path,
            new
        );
        s.save_ai_mark_proposals("conv_marks", &[]).unwrap();
        assert!(s.load_ai_mark_proposals("conv_marks").is_empty());
        s.save_ai_mark_proposals("conv_marks", std::slice::from_ref(&proposal))
            .unwrap();
        s.delete_ai_conversation("conv_marks").unwrap();
        assert!(s.load_ai_mark_proposals("conv_marks").is_empty());
    }
}
