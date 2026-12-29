What's new in jpdf v1.0.4

- Add a Chapters panel that reads embedded PDF outlines with nested bookmarks, active-chapter tracking and destination jumps
- Add tab context menus with Close tab, Close other tabs, Close all tabs and Duplicate tab
- Add Ctrl+Tab and Ctrl+Shift+Tab to cycle tabs in layout reading order (top-left to bottom-right, wrapping at both ends, with related pop-out windows after main workspace tabs)
- Open AI chat as a full-height right column, restore the exact layout when toggled and open new chats next to their source tab
- Make tab operations undoable and redoable, restoring closed tabs with their view, tool, colours and completed attachments
- Retry model loading when opening chats and load provider status at startup
- Keep PDF opening fast: chapters parse off the main thread, named destinations resolve in one pass, large outlines are virtualized and page layout lookups are faster
- Fix chapter jumps on rotated pages, hidden-tab restore edge cases and pop-out tab actions
- Open PDFs from Windows Explorer in one persistent, uncrowned Free Workspace that keeps its tabs and splits when the window closes; drag a PDF out into its own window
- Restore only the requested and visible PDFs when reopening a saved Free Workspace (on by default) or Library workspace (off by default), loading hidden tabs when selected
- Open Quick open from the + picker in the selected pane and keep tabs, splits and focus in place when adding a book to the Library
- Fix regular pop-out window sizing and flicker
- Keep marks, progress, views, conversations and remembered layouts attached to books moved, renamed or grouped in the Library, including name collisions
- Keep a custom Library folder intact when uninstalling removes app data, avoid following junctions, and avoid data loss when a cross-volume move fails
- Restore add-to-Library and closed-document undo history reliably, and keep unconfirmed AI marks unconfirmed when undo restores them
- Release parsed PDFs, closed quiz data and obsolete image decodes promptly; keep AI thumbnails decoded only while visible and support images up to 32 MP with bounded textures
- Speed up Find in long PDFs with a compact per-page match index and streamed page extraction
- Keep page texture memory within its budget without repeated re-rendering, and bound cover thumbnail dimensions
