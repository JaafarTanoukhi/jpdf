//! Real-folder library: the Library page mirrors a normal Windows folder
//! holding user folders, PDF copies and `.lnk` shortcuts. Supported files are
//! PDFs; unsupported entries are ignored. Shortcut targets are read and written
//! through the Windows Shell Link COM interfaces (no extra crates).

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

static CUSTOM_ROOT: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();

/// Hidden per-folder file storing a custom folder order: one on-disk folder
/// entry name per line, in display order. Dot files are skipped by `scan_dir`.
pub const ORDER_FILE: &str = ".jpdf-order";
/// Hidden marker inside the Library root used by the uninstaller to verify a
/// folder before offering recursive deletion.
pub const LIBRARY_MARKER: &str = ".jpdf-library";

/// Read the custom folder order stored in `dir` (empty when absent).
pub fn read_folder_order(dir: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(dir.join(ORDER_FILE)) else {
        return Vec::new();
    };
    text.lines()
        .map(|line| line.trim_start_matches('\u{feff}').trim())
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Write the custom folder order in `dir`; removes the hidden file when empty.
pub fn write_folder_order(dir: &Path, names: &[String]) -> Result<(), String> {
    let path = dir.join(ORDER_FILE);
    if names.is_empty() {
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|error| format!("Couldn't update folder order: {error}"))?;
        }
        return Ok(());
    }
    let mut contents = names.join("\n");
    contents.push('\n');
    std::fs::write(&path, contents).map_err(|error| format!("Couldn't save folder order: {error}"))
}

/// Return the full folder order after removing `dragged` folders and inserting
/// them as a block at `insert_at` (an index in the remaining list, clamped).
/// Dragged folders keep their relative order from `folders`.
pub fn reordered_folder_names_many(
    folders: &[String],
    dragged: &[String],
    insert_at: usize,
) -> Vec<String> {
    let is_dragged = |name: &str| dragged.iter().any(|d| name.eq_ignore_ascii_case(d));
    let mut names: Vec<String> = folders
        .iter()
        .filter(|name| !is_dragged(name))
        .cloned()
        .collect();
    let block: Vec<String> = folders
        .iter()
        .filter(|name| is_dragged(name))
        .cloned()
        .collect();
    for (at, name) in (insert_at.min(names.len())..).zip(block) {
        names.insert(at, name);
    }
    names
}

/// Return the full folder order after removing `dragged` and inserting it at
/// `insert_at` (an index in the remaining list, clamped).
pub fn reordered_folder_names(folders: &[String], dragged: &str, insert_at: usize) -> Vec<String> {
    reordered_folder_names_many(folders, &[dragged.to_string()], insert_at)
}

/// Keep a ranked folder's slot when it is renamed inside the app.
pub fn rename_in_folder_order(parent: &Path, old_name: &str, new_name: &str) {
    if !parent.join(ORDER_FILE).is_file() {
        return;
    }
    let mut order = read_folder_order(parent);
    let mut changed = false;
    for name in &mut order {
        if name.eq_ignore_ascii_case(old_name) {
            *name = new_name.to_string();
            changed = true;
        }
    }
    if changed {
        let _ = write_folder_order(parent, &order);
    }
}

/// Drop a folder from its parent's custom order after a delete or move.
pub fn remove_from_folder_order(parent: &Path, name: &str) {
    if !parent.join(ORDER_FILE).is_file() {
        return;
    }
    let order = read_folder_order(parent);
    let original_len = order.len();
    let filtered: Vec<String> = order
        .into_iter()
        .filter(|entry| !entry.eq_ignore_ascii_case(name))
        .collect();
    if filtered.len() != original_len {
        let _ = write_folder_order(parent, &filtered);
    }
}

/// One visible item in a Library folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryEntry {
    /// Display name without the `.pdf`/`.lnk` extension.
    pub name: String,
    /// Physical path inside the current folder (the `.lnk` for shortcuts).
    pub path: PathBuf,
    /// Resolved target (same as `path` for real folders/PDFs).
    pub target: PathBuf,
    /// Normalized target path used for storage, settings and cover lookups.
    pub key: String,
    pub is_dir: bool,
    pub shortcut: bool,
    pub missing: bool,
}

impl LibraryEntry {
    fn new(
        name: String,
        path: PathBuf,
        target: PathBuf,
        is_dir: bool,
        shortcut: bool,
        missing: bool,
    ) -> Self {
        let key = crate::storage::normalize_path(&target);
        LibraryEntry {
            name,
            path,
            target,
            key,
            is_dir,
            shortcut,
            missing,
        }
    }
}

/// Root of the real Library folder. Uses Documents\jpdf\Library on Windows so
/// clearing app caches never touches it; `JPDF_DATA_DIR` (tests/portable) keeps
/// the Library inside that isolated folder instead. A custom setting overrides
/// the default Documents location.
pub fn default_library_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("JPDF_DATA_DIR") {
        return PathBuf::from(dir).join("Library");
    }
    documents_dir().join("jpdf").join("Library")
}

/// Resolve the `Settings.library_folder` string into an effective path.
pub fn resolve_library_folder(setting: &str) -> PathBuf {
    if std::env::var_os("JPDF_DATA_DIR").is_some() || setting.trim().is_empty() {
        return default_library_root();
    }
    PathBuf::from(setting.trim())
}

pub fn set_custom_root(path: Option<PathBuf>) {
    let lock = CUSTOM_ROOT.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = path;
    }
}

pub fn library_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("JPDF_DATA_DIR") {
        return PathBuf::from(dir).join("Library");
    }
    if let Some(root) = CUSTOM_ROOT
        .get_or_init(|| RwLock::new(None))
        .read()
        .ok()
        .and_then(|guard| guard.clone())
    {
        return root;
    }
    default_library_root()
}

/// Small marker file the uninstaller reads to know which Library folder to
/// offer to delete (custom folders are not discoverable from the uninstaller).
pub fn library_root_marker_path() -> PathBuf {
    crate::storage::data_dir().join("library-path.txt")
}

pub fn write_library_root_marker(root: &Path) {
    let path = library_root_marker_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, root.to_string_lossy().as_bytes());
}

pub type LibraryMoves = Vec<(PathBuf, PathBuf)>;

/// Move everything inside `old_root` into `new_root` (used when changing the
/// Library folder with "Move current content" checked). Falls back to
/// copy+delete across volumes and renames conflicts uniquely.
pub fn move_library_contents(old_root: &Path, new_root: &Path) -> Result<LibraryMoves, String> {
    let old_abs = absolute(old_root);
    let new_abs = absolute(new_root);
    if same_path(&old_abs, &new_abs) {
        return Ok(Vec::new());
    }
    // Compare lexically-normalized absolute paths: canonicalizing the existing
    // folder but not the new one could turn a short (8.3) path into its long
    // form and miss a nested target, which would make the move recurse into
    // itself.
    if path_is_within(&new_abs, &old_abs) || path_is_within(&old_abs, &new_abs) {
        return Err("Choose a folder outside the current Library folder.".to_string());
    }
    let created_new = !new_abs.exists();
    std::fs::create_dir_all(&new_abs)
        .map_err(|error| format!("Couldn't create {}: {error}", new_abs.display()))?;
    if !old_abs.try_exists().map_err(|error| error.to_string())? {
        return Ok(Vec::new());
    }
    let result = (|| {
        let old = std::fs::canonicalize(&old_abs).map_err(|error| error.to_string())?;
        let new = std::fs::canonicalize(&new_abs).map_err(|error| error.to_string())?;
        if path_is_within(&old, &new) || path_is_within(&new, &old) {
            return Err("Choose a folder outside the current Library folder.".to_string());
        }
        move_children(&old_abs, &new_abs, true)
    })();
    if result.is_err() && created_new {
        let _ = std::fs::remove_dir(&new_abs);
    }
    result
}

/// Restore the exact original paths, including items from different parents.
/// Keep trying after an error, and tell the caller where to recover files.
pub fn rollback_moves(moves: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let mut failure = None;
    for (src, dest) in moves.iter().rev() {
        let restore = || {
            if let Some(parent) = src.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            move_path(dest, src)
        };
        if let Err(error) = restore() {
            failure.get_or_insert_with(|| {
                format!(
                    "Couldn't restore {} from {}: {error}",
                    src.display(),
                    dest.display()
                )
            });
        }
    }
    failure.map_or(Ok(()), Err)
}

fn rollback_error(moves: &[(PathBuf, PathBuf)], error: String) -> String {
    match rollback_moves(moves) {
        Ok(()) => error,
        Err(failure) => format!("{error} {failure}"),
    }
}

/// Never remove a source tree recursively after copying. An entry could have
/// appeared since enumeration, or deletion could fail halfway through.
fn move_children(src: &Path, dest: &Path, merge: bool) -> Result<LibraryMoves, String> {
    let entries = std::fs::read_dir(src)
        .and_then(|read| read.collect::<std::io::Result<Vec<_>>>())
        .map_err(|error| format!("Couldn't read {}: {error}", src.display()))?;
    let mut moves = Vec::new();
    let result = (|| {
        for entry in entries {
            let path = entry.path();
            let target = if merge {
                move_entry_into(&path, dest)?
            } else {
                let target = dest.join(entry.file_name());
                move_path(&path, &target)?;
                target
            };
            moves.push((path, target));
        }
        std::fs::remove_dir(src)
            .map_err(|error| format!("Couldn't remove {}: {error}", src.display()))
    })();
    result.map_err(|error| rollback_error(&moves, error))?;
    Ok(moves)
}

fn move_path(src: &Path, dest: &Path) -> Result<(), String> {
    let kind = std::fs::symlink_metadata(src)
        .map_err(|error| format!("Couldn't inspect {}: {error}", src.display()))?
        .file_type();
    if !kind.is_file() && !kind.is_dir() {
        return Err(format!(
            "Couldn't move {}: unsupported file type.",
            src.display()
        ));
    }
    match win::rename_new(src, dest) {
        Ok(()) => return Ok(()),
        Err(error) if error.raw_os_error() == Some(17) => {} // ERROR_NOT_SAME_DEVICE
        Err(error) => return Err(format!("Couldn't move {}: {error}", src.display())),
    }
    if kind.is_dir() {
        std::fs::create_dir(dest)
            .map_err(|error| format!("Couldn't create {}: {error}", dest.display()))?;
        if let Err(error) = move_children(src, dest, false) {
            let _ = std::fs::remove_dir(dest);
            return Err(error);
        }
    } else {
        win::copy_new(src, dest)?;
        if let Err(error) = std::fs::remove_file(src) {
            let _ = std::fs::remove_file(dest);
            return Err(format!("Couldn't move {}: {error}", src.display()));
        }
    }
    Ok(())
}

fn documents_dir() -> PathBuf {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetFolderPathW(
            hwnd: *mut c_void,
            csidl: i32,
            token: *mut c_void,
            flags: u32,
            path: *mut u16,
        ) -> i32;
    }
    const CSIDL_PERSONAL: i32 = 0x0005;
    const CSIDL_FLAG_CREATE: u32 = 0x8000;
    let mut buf = [0u16; 260];
    // SAFETY: `buf` is a valid writable MAX_PATH UTF-16 buffer.
    let hr = unsafe {
        SHGetFolderPathW(
            std::ptr::null_mut(),
            CSIDL_PERSONAL,
            std::ptr::null_mut(),
            CSIDL_FLAG_CREATE,
            buf.as_mut_ptr(),
        )
    };
    if hr >= 0 {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if len > 0 {
            return PathBuf::from(std::ffi::OsString::from_wide(&buf[..len]));
        }
    }
    fallback_documents_dir()
}

fn fallback_documents_dir() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Documents");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Documents");
    }
    crate::storage::data_dir()
}

/// Create the root folder if needed and return it.
pub fn ensure_root() -> Result<PathBuf, String> {
    let root = library_root();
    std::fs::create_dir_all(&root)
        .map_err(|error| format!("Couldn't create {}: {error}", root.display()))?;
    let marker = root.join(LIBRARY_MARKER);
    if !marker.is_file() {
        let _ = std::fs::write(&marker, b"jpdf Library\n");
    }
    Ok(root)
}

pub fn is_pdf(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

pub fn is_lnk(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
}

fn display_stem(path: &Path) -> String {
    if is_lnk(path) {
        path.file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| path.to_string_lossy().to_string())
    } else {
        path.file_stem()
            .or_else(|| path.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string())
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn entry_disk_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn order_position(order: &[String], disk_name: &str) -> Option<usize> {
    order
        .iter()
        .position(|name| name.eq_ignore_ascii_case(disk_name))
}

/// Sort entries: the managed Recents folder first regardless of the order
/// file, then folders in `.jpdf-order` order (unranked folders follow
/// alphabetically), then PDFs in `.jpdf-order` order (unranked PDFs follow
/// alphabetically).
fn sort_library_entries(entries: &mut [LibraryEntry], dir: &Path, recents: &Path) {
    let order = read_folder_order(dir);
    entries.sort_by(|a, b| {
        let a_recents = a.is_dir && same_path(&a.path, recents);
        let b_recents = b.is_dir && same_path(&b.path, recents);
        let a_rank = order_position(&order, &entry_disk_name(&a.path));
        let b_rank = order_position(&order, &entry_disk_name(&b.path));
        b_recents
            .cmp(&a_recents)
            .then_with(|| b.is_dir.cmp(&a.is_dir))
            .then_with(|| match (a_rank, b_rank) {
                (Some(a_rank), Some(b_rank)) => a_rank.cmp(&b_rank),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            })
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// List the supported entries of `dir`: the managed Recents folder first, then
/// other folders (custom `.jpdf-order` order, remaining folders alphabetically),
/// then PDFs alphabetically. Unsupported files and broken/non-PDF shortcuts are
/// ignored.
pub fn scan_dir(dir: &Path) -> Vec<LibraryEntry> {
    scan_dir_with_recents(dir, &recents_dir())
}

fn scan_dir_with_recents(dir: &Path, recents: &Path) -> Vec<LibraryEntry> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for item in read.flatten() {
        let path = item.path();
        let file_name = item.file_name().to_string_lossy().to_string();
        if file_name.starts_with('.') {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            // Broken shortcut/not accessible symlink: still try .lnk below.
            if is_lnk(&path)
                && let Some(target) = resolve_shortcut(&path)
            {
                let missing = !target.exists();
                let is_dir = target.is_dir();
                if is_dir || is_pdf(&target) {
                    entries.push(LibraryEntry::new(
                        display_stem(&path),
                        path.clone(),
                        target,
                        is_dir,
                        true,
                        missing,
                    ));
                }
            }
            continue;
        };
        if meta.is_dir() {
            entries.push(LibraryEntry::new(
                file_name,
                path.clone(),
                path,
                true,
                false,
                false,
            ));
        } else if is_pdf(&path) {
            entries.push(LibraryEntry::new(
                display_stem(&path),
                path.clone(),
                path,
                false,
                false,
                false,
            ));
        } else if is_lnk(&path)
            && let Some(target) = resolve_shortcut(&path)
        {
            let is_dir = target.is_dir();
            let missing = !target.exists();
            if is_dir || is_pdf(&target) {
                entries.push(LibraryEntry::new(
                    display_stem(&path),
                    path.clone(),
                    target,
                    is_dir,
                    true,
                    missing,
                ));
            }
        }
    }
    sort_library_entries(&mut entries, dir, recents);
    entries
}

/// A PDF entry found while walking the Library tree for the All books view.
#[derive(Clone, Debug)]
pub struct NestedBook {
    pub entry: LibraryEntry,
    /// Relative folders from the Library root: display name, physical path,
    /// and whether the folder is a shortcut target (or inside one).
    pub folders: Vec<(String, PathBuf, bool)>,
}

fn path_key(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_lowercase()
}

/// Up to `max` PDF targets inside `dir` (including nested folders) for folder
/// cover previews. Cycles via folder shortcuts are guarded by a visited set.
pub fn preview_pdfs(dir: &Path, max: usize) -> Vec<PathBuf> {
    fn walk(
        dir: &Path,
        max: usize,
        depth: usize,
        visited: &mut HashSet<String>,
        out: &mut Vec<PathBuf>,
    ) {
        if depth > 4 || out.len() >= max {
            return;
        }
        let key = path_key(dir);
        if !visited.insert(key) {
            return;
        }
        let entries = scan_dir(dir);
        let mut subfolders = Vec::new();
        for entry in entries {
            if out.len() >= max {
                break;
            }
            if entry.is_dir {
                if !entry.missing {
                    subfolders.push(entry.target);
                }
            } else if !entry.missing {
                out.push(entry.target);
            }
        }
        for sub in subfolders {
            if out.len() >= max {
                break;
            }
            walk(&sub, max, depth + 1, visited, out);
        }
    }
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    walk(dir, max, 0, &mut visited, &mut out);
    out
}

/// Recursively collect every PDF entry under the Library root for the
/// All books view. When `include_recents` is false the managed Recents folder
/// is skipped; cycles and shortcut loops are guarded by a visited set.
pub fn walk_books(root: &Path, include_recents: bool) -> Vec<NestedBook> {
    fn walk(
        dir: &Path,
        folders: &mut Vec<(String, PathBuf, bool)>,
        in_shortcut_target: bool,
        include_recents: bool,
        depth: usize,
        visited: &mut HashSet<String>,
        out: &mut Vec<NestedBook>,
    ) {
        if depth > 8 {
            return;
        }
        let key = path_key(dir);
        if !visited.insert(key) {
            return;
        }
        for entry in scan_dir(dir) {
            if entry.is_dir {
                if entry.missing {
                    continue;
                }
                if depth == 0 && !include_recents && is_recents_dir(&entry.path) {
                    continue;
                }
                let shortcut_root = in_shortcut_target || entry.shortcut;
                folders.push((entry.name.clone(), entry.target.clone(), shortcut_root));
                walk(
                    &entry.target,
                    folders,
                    shortcut_root,
                    include_recents,
                    depth + 1,
                    visited,
                    out,
                );
                folders.pop();
            } else {
                out.push(NestedBook {
                    entry,
                    folders: folders.clone(),
                });
            }
        }
    }
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    let mut folders = Vec::new();
    walk(
        root,
        &mut folders,
        false,
        include_recents,
        0,
        &mut visited,
        &mut out,
    );
    out
}

/// The managed Recents folder inside the Library root.
pub fn recents_dir() -> PathBuf {
    library_root().join("Recents")
}

fn same_path(a: &Path, b: &Path) -> bool {
    let a = std::path::absolute(a).unwrap_or_else(|_| a.to_path_buf());
    let b = std::path::absolute(b).unwrap_or_else(|_| b.to_path_buf());
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

pub fn is_recents_dir(path: &Path) -> bool {
    same_path(path, &recents_dir())
}

/// True when `path` is a PDF stored in the Library folder or the target of a
/// PDF shortcut inside the Library (excluding the managed Recents folder).
pub fn book_in_library(path: &Path) -> bool {
    let root = library_root();
    let abs = absolute(path);
    if path_is_within(&abs, &root) && !path_is_within(&abs, &recents_dir()) {
        return true;
    }
    if !std::fs::metadata(&abs).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let normalized = crate::storage::normalize_path(path);
    walk_books(&root, false).into_iter().any(|book| {
        crate::storage::normalize_path(&book.entry.target).eq_ignore_ascii_case(&normalized)
    })
}

pub fn ensure_recents() -> Result<PathBuf, String> {
    let dir = recents_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("Couldn't create {}: {error}", dir.display()))?;
    Ok(dir)
}

/// Add a shortcut to a quick-opened PDF in the Recents folder. Existing
/// shortcut to the same file is reused (never duplicated).
pub fn add_recent_shortcut(path: &Path) -> Result<PathBuf, String> {
    if !is_pdf(path) {
        return Err("Only PDF files can be added to Recents.".to_string());
    }
    let dir = ensure_recents()?;
    let target = absolute(path);
    if let Ok(read) = std::fs::read_dir(&dir) {
        for item in read.flatten() {
            let lnk = item.path();
            if !is_lnk(&lnk) {
                continue;
            }
            if let Some(existing) = resolve_shortcut(&lnk)
                && same_path(&existing, &target)
            {
                return Ok(lnk);
            }
        }
    }
    let stem = display_stem(&target);
    let dest = unique_child(&dir, &format!("{stem}.lnk"), false)?;
    create_shortcut(&dest, &target)?;
    Ok(dest)
}

/// Create a fresh uniquely-named folder under `parent`.
pub fn create_unique_folder(parent: &Path, base_name: &str) -> Result<PathBuf, String> {
    let dest = unique_child(parent, base_name, true)?;
    std::fs::create_dir(&dest).map_err(|error| format!("Couldn't create folder: {error}"))?;
    Ok(dest)
}

/// True when `path` already lives directly inside `dest_dir`.
pub fn is_same_parent(path: &Path, dest_dir: &Path) -> bool {
    path.parent()
        .is_some_and(|parent| same_path(parent, dest_dir))
}

/// Case-insensitive containment check on absolute path components.
fn path_is_within(path: &Path, ancestor: &Path) -> bool {
    fn parts(path: &Path) -> Vec<String> {
        absolute(path)
            .components()
            .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    }
    let path_parts = parts(path);
    let ancestor_parts = parts(ancestor);
    !ancestor_parts.is_empty() && path_parts.starts_with(&ancestor_parts)
}

pub fn move_entry_into(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    let name = src
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| "The item has no name.".to_string())?;
    // Dropping an item back into its own folder is a no-op (not a rename).
    if is_same_parent(src, dest_dir) {
        return Ok(src.to_path_buf());
    }
    let is_dir = src.is_dir();
    if is_dir && path_is_within(dest_dir, src) {
        return Err("A folder can't be moved inside itself.".to_string());
    }
    let dest = unique_child(dest_dir, &name, is_dir)?;
    move_path(src, &dest)?;
    Ok(dest)
}

/// Drag one or more entries onto another: create a new "New folder" in
/// `parent`, move every item inside, and return the new folder path (the
/// caller prompts to rename). Rolls back moved items if any move fails.
pub fn group_entries_into_new_folder(parent: &Path, items: &[PathBuf]) -> Result<PathBuf, String> {
    group_entries_with_moves(parent, items).map(|(folder, _)| folder)
}

/// A drag from another folder may have the same name as the drop target.
pub fn group_entries_with_moves(
    parent: &Path,
    items: &[PathBuf],
) -> Result<(PathBuf, LibraryMoves), String> {
    if items.is_empty() {
        return Err("Nothing to group.".to_string());
    }
    let folder = create_unique_folder(parent, "New folder")?;
    let mut moved = Vec::new();
    for item in items {
        match move_entry_into(item, &folder) {
            Ok(dest) => moved.push((item.clone(), dest)),
            Err(error) => {
                let error = rollback_error(&moved, error);
                let _ = std::fs::remove_dir(&folder);
                return Err(error);
            }
        }
    }
    Ok((folder, moved))
}

/// Drag one PDF onto another: create a new "New folder" in `parent`, move both
/// files inside, and return the new folder path (the caller prompts to rename).
pub fn group_files_into_new_folder(
    parent: &Path,
    first: &Path,
    second: &Path,
) -> Result<PathBuf, String> {
    group_entries_into_new_folder(parent, &[first.to_path_buf(), second.to_path_buf()])
}

/// Pick a non-colliding name in `parent` (Windows-style "Name (2).ext").
fn unique_child(parent: &Path, name: &str, is_dir: bool) -> Result<PathBuf, String> {
    let available = |path: &Path| match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(format!("Couldn't inspect {}: {error}", path.display())),
    };
    let first = parent.join(name);
    if available(&first)? {
        return Ok(first);
    }
    for n in 2..10_000 {
        let candidate_name = if is_dir {
            format!("{name} ({n})")
        } else {
            let path = Path::new(name);
            match (
                path.file_stem().and_then(|s| s.to_str()),
                path.extension().and_then(|e| e.to_str()),
            ) {
                (Some(stem), Some(ext)) => format!("{stem} ({n}).{ext}"),
                (Some(stem), None) => format!("{stem} ({n})"),
                _ => format!("{name} ({n})"),
            }
        };
        let candidate = parent.join(candidate_name);
        if available(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(format!("Couldn't find an unused name for {name}."))
}

/// Copy a PDF from anywhere into `dest_dir`, keeping its file name.
pub fn copy_pdf_into(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    if !is_pdf(src) {
        return Err("Only PDF files can be added to the Library.".to_string());
    }
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| "The file has no name.".to_string())?;
    let dest = unique_child(dest_dir, &name, false)?;
    win::copy_new(src, &dest)?;
    Ok(dest)
}

/// Create a Windows `.lnk` shortcut to a PDF inside `dest_dir`.
pub fn create_pdf_shortcut_into(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    if !is_pdf(src) {
        return Err("Only PDF files can be added to the Library.".to_string());
    }
    let stem = display_stem(src);
    let dest = unique_child(dest_dir, &format!("{stem}.lnk"), false)?;
    create_shortcut(&dest, &absolute(src))?;
    Ok(dest)
}

/// Create a Windows `.lnk` shortcut to a folder inside `dest_dir`.
pub fn create_folder_shortcut_into(src_dir: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    if !src_dir.is_dir() {
        return Err("The selected folder no longer exists.".to_string());
    }
    let name = src_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| "The folder has no name.".to_string())?;
    let dest = unique_child(dest_dir, &format!("{name}.lnk"), false)?;
    create_shortcut(&dest, &absolute(src_dir))?;
    Ok(dest)
}

/// Copy an entire folder tree into `dest_dir` (all files and subfolders), using
/// a non-colliding name when something with that name already exists.
pub fn copy_folder_into(src_dir: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    if !src_dir.is_dir() {
        return Err("The selected folder no longer exists.".to_string());
    }
    let name = src_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| "The folder has no name.".to_string())?;
    let dest = unique_child(dest_dir, &name, true)?;
    copy_tree(src_dir, &dest)?;
    Ok(dest)
}

fn copy_tree(src: &Path, dest: &Path) -> Result<(), String> {
    // Never descend into a destination created inside the source tree.
    if path_is_within(dest, src) {
        return Err("A folder can't be copied inside itself.".to_string());
    }
    std::fs::create_dir(dest)
        .map_err(|error| format!("Couldn't create {}: {error}", dest.display()))?;
    let result = copy_children(src, dest);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    result
}

fn copy_children(src: &Path, dest: &Path) -> Result<(), String> {
    let read = std::fs::read_dir(src)
        .map_err(|error| format!("Couldn't read {}: {error}", src.display()))?;
    for item in read {
        let item = item.map_err(|error| format!("Couldn't read {}: {error}", src.display()))?;
        let path = item.path();
        let target = dest.join(item.file_name());
        let kind = item
            .file_type()
            .map_err(|error| format!("Couldn't inspect {}: {error}", path.display()))?;
        if kind.is_symlink() {
            return Err(format!(
                "Couldn't copy {}: symbolic links aren't supported.",
                path.display()
            ));
        }
        if kind.is_dir() {
            copy_tree(&path, &target)?;
        } else if kind.is_file() {
            win::copy_new(&path, &target)?;
        } else {
            return Err(format!(
                "Couldn't copy {}: unsupported file type.",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Delete a file or folder tree from the Library.
pub fn delete_entry(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|error| format!("Couldn't find {}: {error}", path.display()))?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
            .map_err(|error| format!("Couldn't delete {}: {error}", path.display()))
    } else {
        std::fs::remove_file(path)
            .map_err(|error| format!("Couldn't delete {}: {error}", path.display()))
    }
}

/// Resolve a `.lnk` shortcut to its target path.
pub fn resolve_shortcut(path: &Path) -> Option<PathBuf> {
    win::resolve(path)
}

/// Write a `.lnk` shortcut at `shortcut_path` pointing at `target`.
pub fn create_shortcut(shortcut_path: &Path, target: &Path) -> Result<(), String> {
    win::create(shortcut_path, target)
}

mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const CLSID_SHELLLINK: Guid = Guid {
        data1: 0x0002_1401,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    const IID_ISHELLLINKW: Guid = Guid {
        data1: 0x0002_14F9,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    const IID_IPERSISTFILE: Guid = Guid {
        data1: 0x0000_010b,
        data2: 0,
        data3: 0,
        data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
    };
    const CLSCTX_INPROC_SERVER: u32 = 1;
    const COINIT_APARTMENTTHREADED: u32 = 2;
    const STGM_READ: u32 = 0;
    const SLR_NO_UI: u32 = 0x1;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            outer: *mut c_void,
            clsctx: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    struct Com {
        uninit: bool,
    }
    impl Com {
        fn new() -> Self {
            // SAFETY: plain COM initialization on the calling thread.
            let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
            Com { uninit: hr >= 0 }
        }
    }
    impl Drop for Com {
        fn drop(&mut self) {
            if self.uninit {
                // SAFETY: balances the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct ComPtr(*mut c_void);
    impl Drop for ComPtr {
        fn drop(&mut self) {
            if self.0.is_null() {
                return;
            }
            // SAFETY: `self.0` is a live COM interface pointer.
            unsafe {
                let vtable = *(self.0 as *const *const *const c_void);
                let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*vtable.add(2));
                release(self.0);
            }
        }
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    // The standard rename and copy APIs replace existing files on Windows.
    // A name chosen by unique_child can become occupied before we use it.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(src: *const u16, dest: *const u16, flags: u32) -> i32;
        fn CopyFileW(src: *const u16, dest: *const u16, fail_if_exists: i32) -> i32;
    }

    pub fn rename_new(src: &Path, dest: &Path) -> std::io::Result<()> {
        let (src, dest) = (wide_path(src), wide_path(dest));
        // SAFETY: both paths are NUL-terminated and live through the call.
        if unsafe { MoveFileExW(src.as_ptr(), dest.as_ptr(), 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn copy_new(src: &Path, dest: &Path) -> Result<(), String> {
        let (from, to) = (wide_path(src), wide_path(dest));
        // SAFETY: both paths are NUL-terminated and live through the call.
        if unsafe { CopyFileW(from.as_ptr(), to.as_ptr(), 1) } == 0 {
            let error = std::io::Error::last_os_error();
            return Err(format!("Couldn't copy {}: {error}", src.display()));
        }
        Ok(())
    }

    unsafe fn query_interface(ptr: *mut c_void, iid: &Guid) -> Option<*mut c_void> {
        // SAFETY: `ptr` is a live COM interface pointer with a standard vtable.
        unsafe {
            let vtable = *(ptr as *const *const *const c_void);
            let qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vtable.add(0));
            let mut out: *mut c_void = std::ptr::null_mut();
            if qi(ptr, iid, &mut out) == 0 && !out.is_null() {
                Some(out)
            } else {
                None
            }
        }
    }

    unsafe fn get_path(link: *mut c_void) -> Option<PathBuf> {
        // SAFETY: IShellLinkW vtable slot 3 is GetPath.
        unsafe {
            let vtable = *(link as *const *const *const c_void);
            let get: unsafe extern "system" fn(
                *mut c_void,
                *mut u16,
                i32,
                *mut c_void,
                u32,
            ) -> i32 = std::mem::transmute(*vtable.add(3));
            let mut buf = vec![0u16; 32_768];
            if get(
                link,
                buf.as_mut_ptr(),
                buf.len() as i32,
                std::ptr::null_mut(),
                0,
            ) != 0
            {
                return None;
            }
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if len == 0 {
                return None;
            }
            Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
        }
    }

    pub fn resolve(path: &Path) -> Option<PathBuf> {
        let _com = Com::new();
        let mut link: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid CLSIDs/GUIDs and out-pointer.
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_SHELLLINK,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_ISHELLLINKW,
                &mut link,
            )
        };
        if hr != 0 || link.is_null() {
            return None;
        }
        let link = ComPtr(link);
        // SAFETY: `link` is a live IShellLinkW.
        let persist = unsafe { query_interface(link.0, &IID_IPERSISTFILE) }?;
        let persist = ComPtr(persist);
        let path_w = wide_path(path);
        // SAFETY: IPersistFile::Load is vtable slot 5 (slot 4 is IsDirty);
        // buffer is NUL-terminated.
        let loaded = unsafe {
            let vtable = *(persist.0 as *const *const *const c_void);
            let load: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32 =
                std::mem::transmute(*vtable.add(5));
            load(persist.0, path_w.as_ptr(), STGM_READ) == 0
        };
        if !loaded {
            return None;
        }
        // SAFETY: `link` still refers to the loaded ShellLink.
        let mut target = unsafe { get_path(link.0) };
        if target.as_ref().is_none_or(|t| !t.exists()) {
            // Let the shell resolve relative paths; no UI, no network search.
            unsafe {
                let vtable = *(link.0 as *const *const *const c_void);
                let resolve: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> i32 =
                    std::mem::transmute(*vtable.add(19));
                let _ = resolve(link.0, std::ptr::null_mut(), SLR_NO_UI);
                if let Some(resolved) = get_path(link.0) {
                    target = Some(resolved);
                }
            }
        }
        target
    }

    pub fn create(shortcut_path: &Path, target: &Path) -> Result<(), String> {
        let _com = Com::new();
        let mut link: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid CLSIDs/GUIDs and out-pointer.
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_SHELLLINK,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_ISHELLLINKW,
                &mut link,
            )
        };
        if hr != 0 || link.is_null() {
            return Err(format!(
                "Couldn't create the shortcut (0x{:08X}).",
                hr as u32
            ));
        }
        let link = ComPtr(link);
        // SAFETY: `link` is a live IShellLinkW; vtable slot 20 is SetPath.
        let hr = unsafe {
            let vtable = *(link.0 as *const *const *const c_void);
            let set_path: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
                std::mem::transmute(*vtable.add(20));
            let target_w = wide_path(target);
            set_path(link.0, target_w.as_ptr())
        };
        if hr != 0 {
            return Err(format!(
                "Couldn't set the shortcut target (0x{:08X}).",
                hr as u32
            ));
        }
        // SAFETY: `link` is a live IShellLinkW.
        let persist = unsafe { query_interface(link.0, &IID_IPERSISTFILE) }
            .ok_or_else(|| "Couldn't save the shortcut.".to_string())?;
        let persist = ComPtr(persist);
        let path_w = wide_path(shortcut_path);
        if let Some(parent) = shortcut_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("Couldn't create {}: {error}", parent.display()))?;
        }
        // SAFETY: IPersistFile::Save is vtable slot 6; path is NUL-terminated.
        let hr = unsafe {
            let vtable = *(persist.0 as *const *const *const c_void);
            let save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                std::mem::transmute(*vtable.add(6));
            save(persist.0, path_w.as_ptr(), 1)
        };
        if hr != 0 {
            return Err(format!("Couldn't save the shortcut (0x{:08X}).", hr as u32));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "jpdf-library-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scan_sorts_folders_first_and_ignores_unsupported_files() {
        let dir = temp_dir("scan");
        std::fs::create_dir_all(dir.join("Zeta")).unwrap();
        std::fs::create_dir_all(dir.join("alpha")).unwrap();
        std::fs::write(dir.join("Note.txt"), b"not a pdf").unwrap();
        std::fs::write(dir.join("Math.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(dir.join("bio.PDF"), b"%PDF-1.4").unwrap();
        // A shortcut to a text file must be ignored.
        create_shortcut(&dir.join("ignored.lnk"), &dir.join("Note.txt")).unwrap();

        let entries = scan_dir(&dir);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(entries[0].is_dir && entries[1].is_dir);
        assert_eq!(entries[0].name, "alpha");
        assert_eq!(entries[1].name, "Zeta");
        assert!(entries[2..].iter().all(|e| !e.is_dir));
        assert!(names.contains(&"Math"));
        assert!(names.contains(&"bio"));
        assert!(!names.contains(&"Note"));
        assert!(!names.contains(&"ignored"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn folder_order_file_controls_folder_sort_before_pdfs() {
        let dir = temp_dir("order-scan");
        for name in ["Alpha", "Beta", "Zeta"] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        std::fs::write(dir.join("Math.pdf"), b"%PDF-1.4").unwrap();
        write_folder_order(
            &dir,
            &["Zeta".to_string(), "Alpha".to_string(), "Gone".to_string()],
        )
        .unwrap();
        // New folders not listed in the order file follow ranked folders.
        std::fs::create_dir_all(dir.join("Gamma")).unwrap();

        let entries = scan_dir(&dir);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Zeta", "Alpha", "Beta", "Gamma", "Math"]);
        assert!(!names.contains(&ORDER_FILE));
        assert!(entries[4..].iter().all(|entry| !entry.is_dir));

        // Rewriting an empty order removes the hidden file.
        write_folder_order(&dir, &[]).unwrap();
        assert!(!dir.join(ORDER_FILE).exists());
        let alphabetical: Vec<String> = scan_dir(&dir)
            .into_iter()
            .filter(|entry| entry.is_dir)
            .map(|entry| entry.name)
            .collect();
        assert_eq!(alphabetical, vec!["Alpha", "Beta", "Gamma", "Zeta"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn order_file_orders_pdfs_after_folders() {
        let dir = temp_dir("file-order");
        for name in ["Alpha", "Zeta"] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        for name in ["a.pdf", "b.pdf", "c.pdf"] {
            std::fs::write(dir.join(name), b"%PDF-1.4").unwrap();
        }
        write_folder_order(
            &dir,
            &[
                "Zeta".to_string(),
                "Alpha".to_string(),
                "c.pdf".to_string(),
                "a.pdf".to_string(),
            ],
        )
        .unwrap();
        let entries = scan_dir(&dir);
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, vec!["Zeta", "Alpha", "c", "a", "b"]);
        assert!(entries[0].is_dir && entries[1].is_dir);
        assert!(entries[2..].iter().all(|entry| !entry.is_dir));

        // Renaming/removing a PDF shortcut keeps the order file in sync.
        rename_in_folder_order(&dir, "c.pdf", "renamed.lnk");
        remove_from_folder_order(&dir, "a.pdf");
        assert_eq!(
            read_folder_order(&dir),
            vec![
                "Zeta".to_string(),
                "Alpha".to_string(),
                "renamed.lnk".to_string()
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recents_folder_is_always_first_even_with_custom_order() {
        let dir = temp_dir("order-recents");
        let recents = dir.join("Recents");
        for path in [&recents, &dir.join("Alpha"), &dir.join("Zeta")] {
            std::fs::create_dir_all(path).unwrap();
        }
        write_folder_order(&dir, &["Zeta".to_string(), "Alpha".to_string()]).unwrap();
        let entries = scan_dir_with_recents(&dir, &recents);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Recents", "Zeta", "Alpha"]);

        // Even an order file that lists Recents elsewhere keeps it pinned first.
        write_folder_order(
            &dir,
            &[
                "Alpha".to_string(),
                "Recents".to_string(),
                "Zeta".to_string(),
            ],
        )
        .unwrap();
        let entries = scan_dir_with_recents(&dir, &recents);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Recents", "Alpha", "Zeta"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn order_helpers_track_reorder_rename_remove_and_self_move() {
        let folders = vec!["Alpha".to_string(), "Beta".to_string(), "Gamma".to_string()];
        assert_eq!(
            reordered_folder_names(&folders, "Gamma", 0),
            vec!["Gamma", "Alpha", "Beta"]
        );
        assert_eq!(
            reordered_folder_names(&folders, "Alpha", 99),
            vec!["Beta", "Gamma", "Alpha"]
        );
        assert_eq!(
            reordered_folder_names(&folders, "Beta", 1),
            vec!["Alpha", "Beta", "Gamma"]
        );
        assert_eq!(
            reordered_folder_names_many(&folders, &["Alpha".into(), "Gamma".into()], 1),
            vec!["Beta", "Alpha", "Gamma"]
        );
        assert_eq!(
            reordered_folder_names_many(&folders, &["Beta".into(), "Gamma".into()], 0),
            vec!["Beta", "Gamma", "Alpha"]
        );

        let dir = temp_dir("order-maintenance");
        std::fs::create_dir_all(dir.join("Alpha")).unwrap();
        std::fs::create_dir_all(dir.join("Beta")).unwrap();
        std::fs::create_dir_all(dir.join("Beta").join("Nested")).unwrap();
        write_folder_order(&dir, &folders).unwrap();
        rename_in_folder_order(&dir, "Beta", "Beta 2");
        assert_eq!(
            read_folder_order(&dir),
            vec![
                "Alpha".to_string(),
                "Beta 2".to_string(),
                "Gamma".to_string()
            ]
        );
        remove_from_folder_order(&dir, "Gamma");
        assert_eq!(
            read_folder_order(&dir),
            vec!["Alpha".to_string(), "Beta 2".to_string()]
        );

        // Moving a folder into itself or its own descendant is rejected.
        let beta = dir.join("Beta");
        assert!(move_entry_into(&beta, &beta).is_err());
        assert!(move_entry_into(&beta, &beta.join("Nested")).is_err());
        assert!(beta.is_dir());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pdf_shortcut_round_trips_and_is_listed_as_shortcut() {
        let dir = temp_dir("shortcut");
        let target_dir = temp_dir("shortcut-target");
        let target = target_dir.join("Physics.pdf");
        std::fs::write(&target, b"%PDF-1.4").unwrap();
        let library = dir.join("Library");
        std::fs::create_dir_all(&library).unwrap();

        let lnk = create_pdf_shortcut_into(&target, &library).unwrap();
        assert_eq!(lnk.file_name().unwrap().to_string_lossy(), "Physics.lnk");
        let canonical_lower = |path: &Path| {
            std::fs::canonicalize(path)
                .unwrap()
                .to_string_lossy()
                .to_lowercase()
        };
        let resolved = resolve_shortcut(&lnk).unwrap();
        assert_eq!(canonical_lower(&resolved), canonical_lower(&target));

        let entries = scan_dir(&library);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].shortcut);
        assert!(!entries[0].is_dir);
        assert_eq!(entries[0].name, "Physics");
        assert!(entries[0].target.is_absolute());
        assert_eq!(
            canonical_lower(&entries[0].target),
            canonical_lower(&target)
        );

        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&target_dir).unwrap();
    }

    #[test]
    fn preview_and_walk_cover_nested_folders() {
        let dir = temp_dir("walk");
        std::fs::create_dir_all(dir.join("Alpha").join("Nested")).unwrap();
        std::fs::create_dir_all(dir.join("Empty")).unwrap();
        std::fs::write(dir.join("Root.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(
            dir.join("Alpha").join("Nested").join("Deep.pdf"),
            b"%PDF-1.4",
        )
        .unwrap();
        let root_books = walk_books(&dir, true);
        assert_eq!(root_books.len(), 2);
        assert!(
            root_books
                .iter()
                .any(|b| b.entry.name == "Deep" && b.folders.len() == 2)
        );
        assert!(
            root_books
                .iter()
                .any(|b| b.entry.name == "Root" && b.folders.is_empty())
        );
        assert_eq!(preview_pdfs(&dir.join("Empty"), 3).len(), 0);
        assert_eq!(preview_pdfs(&dir, 3).len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copy_and_unique_names_do_not_overwrite() {
        let dir = temp_dir("copy");
        let src_dir = temp_dir("copy-src");
        let src = src_dir.join("Book.pdf");
        std::fs::write(&src, b"one").unwrap();
        let first = copy_pdf_into(&src, &dir).unwrap();
        let second = copy_pdf_into(&src, &dir).unwrap();
        assert_eq!(first.file_name().unwrap().to_string_lossy(), "Book.pdf");
        assert_eq!(
            second.file_name().unwrap().to_string_lossy(),
            "Book (2).pdf"
        );
        assert_eq!(std::fs::read(&first).unwrap(), b"one");

        let folder = src_dir.join("Course");
        std::fs::create_dir_all(folder.join("Week 1")).unwrap();
        std::fs::write(folder.join("Week 1").join("Slides.pdf"), b"pdf").unwrap();
        std::fs::write(folder.join("syllabus.docx"), b"doc").unwrap();
        let copied = copy_folder_into(&folder, &dir).unwrap();
        assert!(copied.join("Week 1").join("Slides.pdf").exists());
        // The entire folder is copied; unsupported files are simply ignored by the UI.
        assert!(copied.join("syllabus.docx").exists());

        // Moving a file into a folder and grouping two PDFs uses unique folders.
        let moved = move_entry_into(&first, &copied).unwrap();
        assert!(moved.exists());
        let a = dir.join("A.pdf");
        let b = dir.join("B.pdf");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let grouped = group_files_into_new_folder(&dir, &a, &b).unwrap();
        assert_eq!(grouped.file_name().unwrap().to_string_lossy(), "New folder");
        assert!(grouped.join("A.pdf").exists() && grouped.join("B.pdf").exists());
        assert!(!a.exists() && !b.exists());

        let c = dir.join("C.pdf");
        let d = dir.join("D.pdf");
        std::fs::write(&c, b"c").unwrap();
        std::fs::write(&d, b"d").unwrap();
        let grouped_many = group_entries_into_new_folder(&dir, &[c.clone(), d.clone()]).unwrap();
        assert_eq!(
            grouped_many.file_name().unwrap().to_string_lossy(),
            "New folder (2)"
        );
        assert!(grouped_many.join("C.pdf").exists() && grouped_many.join("D.pdf").exists());

        // Moving a file into its own folder is a no-op (no "file (2)" rename).
        let same = temp_dir("move-same-parent");
        let stay = same.join("Stay.pdf");
        std::fs::write(&stay, b"stay").unwrap();
        assert_eq!(move_entry_into(&stay, &same).unwrap(), stay);
        assert!(stay.exists());
        assert_eq!(std::fs::read_dir(&same).unwrap().count(), 1);
        std::fs::remove_dir_all(&same).unwrap();

        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&src_dir).unwrap();
    }

    #[test]
    fn move_library_contents_moves_tree_and_rejects_nested_target() {
        let base = temp_dir("move-library");
        let old_root = base.join("Old");
        let new_root = base.join("New");
        std::fs::create_dir_all(old_root.join("Course").join("Week 1")).unwrap();
        std::fs::write(old_root.join("A.pdf"), b"a").unwrap();
        std::fs::write(old_root.join("Course").join("Week 1").join("B.pdf"), b"b").unwrap();

        assert!(move_library_contents(&old_root, &old_root.join("Nested")).is_err());
        // Existing destination names get a unique mapping that callers can use
        // to rewrite paths without merging unrelated PDFs.
        std::fs::create_dir_all(&new_root).unwrap();
        std::fs::write(new_root.join("A.pdf"), b"existing").unwrap();
        let moves = move_library_contents(&old_root, &new_root).unwrap();
        let moved_a = moves
            .iter()
            .find(|(old, _)| old.file_name().is_some_and(|name| name == "A.pdf"))
            .map(|(_, new)| new.clone())
            .unwrap();
        assert_eq!(moved_a.file_name().unwrap(), "A (2).pdf");
        assert!(!old_root.exists());
        assert_eq!(std::fs::read(new_root.join("A.pdf")).unwrap(), b"existing");
        assert_eq!(std::fs::read(&moved_a).unwrap(), b"a");
        assert_eq!(
            std::fs::read(new_root.join("Course").join("Week 1").join("B.pdf")).unwrap(),
            b"b"
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn failed_group_restores_same_named_files_to_their_original_parents() {
        let base = temp_dir("group-rollback");
        let sub = base.join("Sub");
        std::fs::create_dir(&sub).unwrap();
        let a = sub.join("Book.pdf");
        let b = base.join("Book.pdf");
        std::fs::write(&a, b"first").unwrap();
        std::fs::write(&b, b"second").unwrap();
        let mut items = vec![a.clone(), b.clone(), base.join("Missing.pdf")];
        assert!(group_entries_with_moves(&base, &items).is_err());
        assert_eq!(std::fs::read(&a).unwrap(), b"first");
        assert_eq!(std::fs::read(&b).unwrap(), b"second");
        assert!(!base.join("New folder").exists());

        items.pop();
        let (folder, moves) = group_entries_with_moves(&base, &items).unwrap();
        assert_eq!(moves[0], (a, folder.join("Book.pdf")));
        assert_eq!(moves[1], (b, folder.join("Book (2).pdf")));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn rollback_does_not_overwrite_a_recreated_source() {
        let base = temp_dir("restore-collision");
        let src = base.join("Book.pdf");
        let dest = base.join("Moved.pdf");
        std::fs::write(&src, b"replacement").unwrap();
        std::fs::write(&dest, b"original").unwrap();
        let error = rollback_moves(&[(src.clone(), dest.clone())]).unwrap_err();
        assert!(error.contains("Moved.pdf"));
        assert!(win::copy_new(&dest, &src).is_err());
        assert_eq!(std::fs::read(&src).unwrap(), b"replacement");
        assert_eq!(std::fs::read(&dest).unwrap(), b"original");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn locked_file_aborts_library_move_without_partial_copies() {
        use std::os::windows::fs::OpenOptionsExt;

        let base = temp_dir("move-locked");
        let old = base.join("Old");
        let new = base.join("New");
        std::fs::create_dir(&old).unwrap();
        std::fs::create_dir(&new).unwrap();
        std::fs::write(old.join("A.pdf"), b"first").unwrap();
        std::fs::write(old.join("B.pdf"), b"second").unwrap();
        std::fs::write(new.join("A.pdf"), b"existing").unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ, no FILE_SHARE_DELETE
            .open(old.join("B.pdf"))
            .unwrap();
        assert!(move_library_contents(&old, &new).is_err());
        drop(locked);
        assert_eq!(std::fs::read(old.join("A.pdf")).unwrap(), b"first");
        assert_eq!(std::fs::read(old.join("B.pdf")).unwrap(), b"second");
        assert_eq!(std::fs::read(new.join("A.pdf")).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(&new).unwrap().count(), 1);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn copy_tree_never_merges_into_an_occupied_destination() {
        let base = temp_dir("copy-collision");
        let src = base.join("Source");
        let dest = base.join("Target");
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir(&dest).unwrap();
        std::fs::write(src.join("A.pdf"), b"source").unwrap();
        std::fs::write(dest.join("A.pdf"), b"target").unwrap();
        assert!(copy_tree(&src, &dest).is_err());
        assert_eq!(std::fs::read(dest.join("A.pdf")).unwrap(), b"target");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn copy_tree_refuses_to_copy_a_folder_into_itself() {
        let base = temp_dir("copy-into-self");
        let src = base.join("Src");
        std::fs::create_dir_all(src.join("Course")).unwrap();
        std::fs::write(src.join("A.pdf"), b"a").unwrap();

        let error = copy_tree(&src, &src.join("Nested")).unwrap_err();
        assert!(error.contains("inside itself"), "{error}");
        assert!(!src.join("Nested").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
