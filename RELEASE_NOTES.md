What's new in jpdf v1.0.5

- Open PDFs from Windows Explorer in one persistent, uncrowned Free Workspace that keeps its tabs and splits when the window closes; drag a PDF out into its own window
- Restore only the requested and visible PDFs when reopening a saved Free Workspace (on by default) or Library workspace (off by default), loading hidden tabs when selected
- Add Close other tabs and Close all tabs to tab context menus, with distinct icons, scoped to the originating pane or pop-out window and undone in one step
- Add Ctrl+Tab and Ctrl+Shift+Tab to cycle tabs in layout reading order, wrapping at both ends and following related pop-out windows
- Open Quick open from the + picker in the selected pane and keep tabs, splits and focus in place when adding a book to the Library
- Fix regular pop-out window sizing and flicker
- Keep marks, progress, views, conversations and remembered layouts attached to books moved, renamed or grouped in the Library, including case-only renames and name collisions
- Keep a custom Library folder intact when uninstalling removes app data, avoid following junctions, and avoid data loss when a cross-volume move fails
- Restore add-to-Library and closed-document undo history reliably, and keep unconfirmed AI marks unconfirmed when undo restores them
- Release parsed PDFs, closed quiz data and obsolete image decodes promptly; keep AI thumbnails decoded only while visible and support images up to 32 MP with bounded textures
- Rewrite in-memory AI presentation targets, drafts and history when a book is moved or renamed
- Speed up Find in long PDFs with a compact per-page match index and streamed page extraction, and keep the selected match aligned when pages finish out of order
- Keep page texture memory within its budget without repeated re-rendering, and bound cover thumbnail dimensions
- Keep the wordmark Library window from overwriting the saved workspace, and load deferred tabs immediately when on-demand loading is turned off
- Speed up per-frame tab strip, workspace and Library drawing and page request planning, and show normal pop-out windows again when cycling into a minimized one
