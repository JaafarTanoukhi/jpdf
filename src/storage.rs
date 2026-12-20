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
    /// When off, books open as a fresh single view and launch starts at the
    /// library; remembered layouts are discarded and no longer updated.
    pub remember_tabs: bool,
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
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            resume_last_position: true,
            remember_view: true,
            remember_tabs: true,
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
    /// Stable provider session id (sent as `x-opencode-session` for Go).
    pub session_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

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
    session_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ai_conversations_book ON ai_conversations(book_path, updated_at DESC);
CREATE TABLE IF NOT EXISTS ai_conversation_state (
    conversation_id TEXT PRIMARY KEY REFERENCES ai_conversations(id) ON DELETE CASCADE,
    history TEXT NOT NULL,
    overlays TEXT NOT NULL DEFAULT '[]'
);
PRAGMA user_version = 3;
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
        conn.execute_batch("PRAGMA user_version = 3;")?;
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
            "SELECT id, book_path, book_title, title, provider, model, session_id, created_at, updated_at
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
            "SELECT id, book_path, book_title, title, provider, model, session_id, created_at, updated_at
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
            session_id: row.get(6)?,
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
        })
    }

    pub fn ai_conversation(&self, id: &str) -> Option<AiConversationRecord> {
        self.conn
            .query_row(
                "SELECT id, book_path, book_title, title, provider, model, session_id, created_at, updated_at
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
            "INSERT INTO ai_conversations (id, book_path, book_title, title, provider, model, session_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                record.id,
                record.book_path,
                record.book_title,
                record.title,
                record.provider,
                record.model,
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
        let history = serde_json::to_string(history).unwrap_or_else(|_| "[]".to_string());
        let overlays = serde_json::to_string(overlays).unwrap_or_else(|_| "[]".to_string());
        self.conn.execute(
            "INSERT INTO ai_conversation_state (conversation_id, history, overlays)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(conversation_id) DO UPDATE SET history = excluded.history, overlays = excluded.overlays",
            params![id, history, overlays],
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
        custom.recents_enabled = false;
        custom.import_preference = ImportPreference::Copy;
        custom.ai_default_provider = "opencode-go".to_string();
        custom.ai_default_model = "gpt-6.2-sol".to_string();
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
        assert!(!loaded.recents_enabled);
        assert_eq!(loaded.import_preference, ImportPreference::Copy);
        assert_eq!(loaded.ai_default_provider, "opencode-go");
        assert_eq!(loaded.ai_default_model, "gpt-6.2-sol");
        assert!(!loaded.undo_categories.zoom);
        assert!(!loaded.undo_categories.navigation);
        assert!(loaded.undo_categories.marks);
        assert!(loaded.undo_categories.layout);
        assert!(loaded.undo_categories.rotation);
        // Older settings JSON without newer fields defaults them cleanly.
        let legacy: Settings = serde_json::from_str("{\"theme\":\"dark\"}").unwrap();
        assert_eq!(legacy.undo_categories, UndoCategories::default());
        assert_eq!(legacy.default_scroll_direction, ScrollDirection::Vertical);
        assert!(legacy.ai_default_provider.is_empty());
        assert!(legacy.ai_default_model.is_empty());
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
        let renamed = s.ai_conversation("conv_1").unwrap();
        assert_eq!(renamed.title, "Renamed");
        assert_eq!(renamed.provider, "opencode-go");
        assert_eq!(renamed.model, "glm-5");
        assert_eq!(renamed.updated_at, 31);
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
        assert_eq!(version, 3);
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
