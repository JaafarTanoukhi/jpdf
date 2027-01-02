# jpdf

A fast, lightweight desktop PDF reader in Rust for university books and generated
documents (math, physics, figures, tables). Built with [egui](https://github.com/emilk/egui)
on top of the pure-Rust [hayro](https://github.com/LaurenzV/hayro) PDF engine.

Its feature set mirrors the PDF viewer of **Rawan's Concour** (`../../Rawan Quizzes/src/PdfViewer.tsx` relative to the main checkout),
adapted as a native desktop app with its own visual identity — "Charcoal & Red", a
plain 2018–2020 desktop look: neutral gray chrome, near-black ink, white paper, one
signal red, bundled Source Sans 3 and a black-tile / red-J app icon (inverted to a
white tile in light mode, including the window icon). The design rules
live in [`AGENTS.md`](AGENTS.md) and the research + token system in
[`docs/UI_DESIGN.md`](docs/UI_DESIGN.md).

## Features

**Library & settings**

- Home sidebar (app icon + `jpdf` wordmark, **Quick open**, Library / Settings)
  with a **real Windows folder-backed library** (`Documents\jpdf\Library` by
  default, or a custom folder chosen in Settings → Library; changing it asks for
  confirmation and can move the current content and stored book records):
  minimal header with clickable **Library** title and a **Folders / All books**
  segmented toggle on the canvas row, with the quiet count after the breadcrumb
  (or at the canvas start without one); no back button, action buttons or
  refresh icon, and the header keeps a constant height so toggling views does
  not jump the grid. Inside folders a minimal breadcrumb trail starts at the
  first card column at the start of the canvas (`New folder`, `Folder ›
  Subfolder` — no `Library` crumb; earlier segments clickable, current folder
  emphasized, small chevrons; hidden at the root and in All books, also inside
  the tab popup; drag-hovering an ancestor crumb opens it immediately with the
  dragged selection still in hand). Releasing a dragged selection anywhere else
  in folder view (empty canvas, header, crumb row) moves it into that open
  folder. Single click selects a card; double-click enters a folder or opens a
  PDF; Ctrl+click toggles items, Shift+click selects a range, and dragging from
  empty grid space draws a Windows-style marquee selection box (Ctrl/Shift adds
  to the existing selection). Hovering a card shows the same rounded tile with a
  quiet hover wash; selected cards paint a soft red tile centered
  around the visual, title and meta line (including the progress bar). Right-click
  empty space for Refresh, New folder (directly under
  Refresh, with an inline Windows-style naming field: type, Enter or click
  outside to confirm, Esc cancels - no modal), Import file and Import folder
  (inside Recents only Refresh); in All books it offers Switch to folder view.
  Manual or automatic refresh briefly hides the cards and shows them again
  refreshed, like an old-school Windows Explorer refresh.
  Folder cards are open-folder illustrations that keep their landscape size,
  stay hollow when empty and show up to three real book covers peeking out when
  non-empty; PDF paper covers are 3:4 at that same visual width, and every
  title/meta line is centered directly beneath its folder or cover (hover
  outlines and shadow match for both). Manual Explorer
  changes appear automatically. Right-click a folder or book to get Open first,
  then Show in File Explorer, Rename folder (or Rename shortcut for PDF
  shortcut cards; the original file is untouched) or Reset book progress (plus
  Show in folder view in All books for books), and Delete — reset and delete ask
  for confirmation. Right-clicking a selected card keeps a multi-selection and shows
  the shared eligible actions (Reset book progress when all selected items are
  books, Delete unless Recents is included); Del opens the same delete
  confirmation for the selection. Unsupported files are ignored. Drag a
  selection onto a folder to move it inside, or onto a non-selected PDF to group
  everything into a new folder and rename it inline immediately. Folder cards
  and file cards can be dragged to reorder them (a multi-item selection moves as
  one block): a 2 px red insertion bar marks the slot and the custom order is
  saved in a hidden `.jpdf-order` file in that folder. Folders always stay
  before files; each group follows its own order from that file. The managed
  **Recents** folder is always pinned first and never reordered. Dragging a
  folder onto another folder moves it inside. Rename folder / Rename shortcut
  edits inline. Menu labels and buttons have no trailing dots. Inside a
  folder-shortcut target view modifying actions (Delete, move, rename, New
  folder, Import, grouping, reorder) are disabled by default and greyed with a
  hover hint until Settings → Library → **Allow changes inside folder shortcuts**
  is enabled; removing the shortcut card itself always only removes the `.lnk`.
- Moving, renaming or grouping books and folders—or changing the Library
  folder with content moved—keeps marks, progress, views, conversations and
  saved layouts attached to each book.
- All books lists every PDF recursively sorted by name; right-click there to
  switch back to folder view. Import PDFs/folders with a file picker that
  accepts several PDFs at once (each imported in one step) and a quick **Add
  shortcut / Copy** prompt (or pick a default in Settings → Library).
- **Free Workspace:** opening PDFs from Windows Explorer or passing PDF paths
  to `jpdf.exe` brings them together in one persistent window. Closing the
  window keeps its tabs, splits and per-tab views; opening another PDF restores
  them and focuses the requested file (or its existing tab). Closing a tab
  explicitly removes it from the session. All PDF tabs are closable. Drag one
  out to read it independently. `Ctrl`+`O` and PDF drops add or focus files
  locally; `+` always adds a tab. The wordmark opens a separate Library window.
  Closing the last tab exits. Reading progress, marks and views are saved.
  With **Load Free Workspace tabs on demand** on (default), only the requested
  PDF and PDFs visible in splits or pop-outs load when restoring; a hidden tab
  loads the first time it is selected.
- **Quick open in a regular window** (`Ctrl`+`O` or drop): a PDF
  already in the Library (stored there or the target of a non-Recents Library
  shortcut) opens exactly like double-clicking it in the Library. External PDFs
  replace the workspace with a single crowned tab ignoring Remember tabs and
  splits, add a shortcut to the managed **Recents** folder (hidden by a Settings
  switch while the real folder stays intact), and show an **Add to Library**
  button in the top bar next to the title (hidden when the file is already in
  the Library). Clicking it opens the Library browser popup to choose a folder
  and **Add here** imports it in place, keeping tabs and splits (in Copy
  mode the open book's page, view, marks, progress and conversations are rebound
  to the copied Library file; Remember tabs/splits then track it). Multiple
  jpdf instances can run side by side.
- **Settings is a page**, not a modal: a compact right-aligned **Search settings**
  field directly under the Settings heading filters rows across every group as
  you type (multi-word, case-insensitive, matching titles, captions, group names
  and common synonyms; clear X button; no matches shows a clear-search action).
  Reading (reopen where I left off,
  remember view per book, remember tabs and splits per book — default on, reopen
  last session on launch — default off, default zoom (Fit height by default),
  default layout, default scroll direction), Library (when importing: Ask every
  time / Shortcut / Copy; Recents folder; Allow changes inside folder shortcuts
  off by default; Library folder with a Change folder picker, confirmation
  dialog and Move current content checkbox), Marks (group marks by - *By mark* by
  default, or *By page*; multiple bookmarks off by default), Appearance (System /
  Light / Dark theme — light and dark "Charcoal"), Memory (page cache slider;
  **Load Free Workspace tabs on demand** on by default and **Load Library tabs
  on demand** off by default, both loading only visible PDFs when restoring
  tabs),
  **Updates** (check for updates), and on Windows a **Windows** group with
  *Default PDF app → Set as default* (opens Windows Default apps for jpdf). Reading also has
  **Undo/Redo applies on** — a multi-pick of Marks, Zoom, Navigation, Layout,
  Rotation and Tabs (all on by default) shown as a compact dropdown of checkbox
  rows.
  **AI** has four rows — **Providers** (a quiet summary plus **Manage providers**,
  which opens the in-page **AI providers** subpage), **Default model** (model picker
  grouped by provider), **Default effort** (Auto or any effort level reported
  by the model selected in Default model; used for new conversations when the
  selected model supports it; disabled with a tooltip when no default model is
  selected) and **Custom instructions** (opens a subpage with autosaved General,
  Presentation and Quiz fields appended to the AI prompts; they cannot override
  tools or safety). The providers subpage has one flat panel per provider: **ChatGPT plan**
  connects with the official **Sign in with ChatGPT** flow (ChatGPT Plus/Pro plan
  usage) and notes that plan usage is managed in ChatGPT settings (with **Manage
  usage**); **OpenCode Go** connects with a personal API key and shows 5-hour, weekly
  and monthly usage meters when connected. Each provider panel has a **Models**
  multi-pick (same checkbox dropdown as Undo/Redo applies on) that chooses which
  of that provider's models appear in the composer and Default model pickers.
- In a regular window, drop a PDF or use `Ctrl`+`O` (Library books open like
  double-clicking them in the Library; external PDFs replace the workspace with
  a single crowned tab ignoring Remember tabs/splits, add a Recents shortcut and
  show the top-bar Add to Library button).
  Context menus and buttons use plain labels without trailing ellipses.

**Tabs, splits & pop-outs**

- Tabs and recursive split panes: each pane has its own tab strip above its
  viewer; switch tabs, close side tabs with X, reorder by dragging, move to
  another pane (drop in its centre), or split side-by-side/top-bottom by dropping
  on a pane edge. Drag the gap divider to resize splits. Clicking a tab focuses
  it (accent highlight), so per-view controls apply only to that tab; clicking
  the page or canvas focuses that pane's active tab, and clicking empty tab-strip
  space focuses the active tab in that strip. Clicking empty chrome outside the
  tab strips (top bar, tool rail, status bar) clears tab focus; then layout
  (Scroll/Pages) and scroll direction, rotation (same step per tab), and
  tool/colour buttons apply to every open tab, while unfocused zoom applies only
  to the active tab of each visible pane in the current window (hidden tabs and
  other windows stay put). Navigation (page prev/next, typed jumps, Home/End,
  progress-bar slider/ticks and bookmark jumps) applies to every open tab of the
  displayed main tab's document — when unfocused, the page field and progress
  ribbon show the main tab's page/% so other documents' tabs stay put until
  explicitly focused. A pop-out window scopes commands to its own tabs when
  focus is in another window.
- **Main tab:** a regular workspace has one crowned main tab (the first tab opened;
  crown icon in the close slot, non-clickable, hover tooltip "Main Tab", no close
  button and it cannot be popped away permanently). Every later tab, including
  tabs for other PDFs, is a closable side tab. Each PDF's first tab alone writes
  that book's saved reading position/view and library progress.
- The trailing `+` opens an **Open PDF in new tab** popup that embeds the full
  Library screen (same folder illustrations/cover grid, Folders / All books
  toggle, multi-select marquee, right-click menus and dialogs, compact Quick
  open / Cancel footer). Double-click a book to add it to the active pane as a
  new tab (single click selects; double-click a folder to enter it). When the
  pane's active tab is an AI chat, `+` starts a fresh unsaved draft conversation
  in a new AI chat tab in the same pane instead of the PDF picker. The first `+`
  of a session starts in the folder the Library page is currently showing; later
  `+` presses start in the last folder used by the picker this session. Import
  file in the popup accepts several PDFs and opens each imported PDF in a new
  tab.
- **Remember tabs and splits for each book** (default on) remembers each PDF's
  tabs, splits, pop-outs and per-tab pages; opening that book from the Library
  restores its exact layout and replaces the current workspace. Quick-opened
  external PDFs ignore and do not update remembered layouts until added to the
  Library. Turning it off gives a fresh single view, starts the app at the
  Library, and discards stored layouts.
- **Reopen last session on launch** (default off) restores the previous open
  tabs, splits and pop-outs at launch. Off always launches in the Library.
  Turning on **Settings → Memory → Load Library tabs on demand** restores only
  the visible PDFs immediately and loads hidden restored tabs when selected.
- Opening the same PDF again (tab picker, `+`, `Ctrl`+`O`, drop) adds another
  tab/view over the **same in-memory document** — no second parse or cache;
  each tab keeps its own page, scroll, zoom, layout, scroll direction, rotation
  and tool, while
  marks, notes, bookmarks and undo/redo stay shared live across every view.
- Pop-out OS windows: drag a tab outside the window to pop it out; the pop-out
  has its own tab strip, top bar, rail and status bar (an AI tab in a pop-out
  shows just its tab strip, chat and composer) and shares
  documents/caches with the main window. The last tab left in the main window
  can't be popped out — at least one tab always stays in the main window.
  Right-click a tab for its small context menu (only on the tab itself, never on
  the page): PDF side tabs and AI tabs offer **Close tab**, **Close other tabs**
  (when another closable tab is in the strip) and **Close all tabs** above
  **Duplicate tab** (PDF only); the crowned main tab offers Close other tabs and
  Close all tabs when the strip has closable tabs, then Duplicate tab, but never
  Close tab; the AI presentation tab has no menu. Bulk closes affect only that
  pane or pop-out tab strip, skip the unclosable main/robot tabs, and undo as
  one step. Duplicate opens a copy next
  to the source in the same pane or pop-out at the same page, zoom, layout,
  rotation and scroll position, sharing the same in-memory document; the copy is
  always a regular closable side tab. Drag a pop-out tab outside its window (or
  close the window) to dock back.
- The wordmark returns to the library without closing tabs. Open tabs, splits,
  active tabs, per-tab view state and pop-out windows are saved to
  `workspace.json`; they restore on launch when **Reopen last session on launch**
  is on (default off starts in the Library).

**Reading**

- Continuous **Scroll** layout, vertical or horizontal, or one-page **Pages**
  layout. Settings → Reading sets the default scroll direction for new books. The
  status-bar layout switch has a compact **Scroll** button that reads as one
  seamless tile: the main part selects Scroll and its attached arrow zone opens a
  small menu above with Vertical / Horizontal, remembered per book; **Scroll ↕**
  and **Pages** are the same width.
- Direction-aware wheel: wheel scrolls down/up in vertical Scroll, scrolls
  left/right in horizontal Scroll (vertical wheel, horizontal wheel and
  `Shift`+wheel all move along the reading axis), and flips one page per notch
  (or per accumulated trackpad swipe) in Pages, stopping at the first and last
  page. `W`/`A`/`S`/`D`, arrow keys and numpad arrows (Num Lock off) scroll
  smoothly while held along the reading axis; the off-axis keys (`←`/`→` in
  vertical Scroll, `↑`/`↓` in horizontal Scroll) jump to the previous/next page
  start. In Select tool, dragging empty page/desk space with the left button pans
  up/down/left/right; text selection, marks, note cards and other tools take
  priority.
- **Chapters** panel: when the open PDF has an embedded outline (bookmarks / table
  of contents), the left rail gains a Chapters button at the top. It opens a
  left navigation panel with the collapsible outline tree (native nesting,
  truncated titles with hover tooltips, page numbers on the right) and
  highlights the chapter at the current reading position. Clicking a navigable
  entry follows navigation focus (the focused tab alone, otherwise every open
  view of that document, including pop-outs) to its destination page and
  position; entries without a destination are muted, and parent entries without
  one still expand/collapse. Expansion is remembered per document path per
  window. The same panel and rail button work in pop-out windows.
- **Top bar**: book title, **Add to Library** button for external PDFs not yet in
  the Library, centred `‹ 4 / 329 ›` page navigator whose number you can click
  and type into, undo/redo buttons, zoom cluster, and the **Marks** drawer
  toggle (shown once the book has at least one mark)
- Zoom: `− 100% +` cluster and menu (Fit width, Fit height, 100%, zoom steps),
  `Ctrl`+wheel (anchored under the cursor), `Ctrl`+`+`/`-`, pinch,
  reset to 100% (`Ctrl`+`0`, 10%–1000%). New books open at **Fit height** by
  default (Settings → Reading → Default zoom), and remembered per-book zoom is
  kept when reopening.
- A **reading ribbon** in the status bar shows reading percentage inside its knob
  and bookmark ticks; click a tick to jump to that bookmark, or click/drag the
  ribbon to jump anywhere
- Rotate left/right buttons in the status bar; rotation is remembered per book
- Full screen (`F11`, or the full-screen button next to the zoom cluster)
- Text selection with a floating bar: **Copy** or turn the selection into a
  highlight in one click; `Ctrl`+`C` also copies
- **Undo/redo** buttons in the top bar (`Ctrl`+`Z`, `Ctrl`+`Y` / `Ctrl`+`Shift`+`Z`)
  cover marks, zoom (mouse-wheel/pinch zoom groups into one step without a
  timer), explicit page navigation and mark/bookmark jumps, layout (including
  scroll direction), rotation, tab selection, and workspace tab operations —
  opening/closing/duplicating tabs, drag-moving/reordering/splitting tabs,
  popping out/docking/reordering/duplicating tabs in pop-out windows, AI new
  chat `+`, and the AI chat visibility toggle all restore the exact previous
  layout/closed tabs (all-tab actions undo on the same tabs; tab clicks undo in
  order). Plain scrolling isn't recorded.
- **Reopens every book exactly where you left off** (page, zoom, layout, rotation,
  scroll direction)

**Marks** (Select, Note and Marker on a slim left rail, plus the Bookmark button)

- **Select** (`V`) — select text; selection bar offers 5 highlight colours + Copy
- **Note** (`N`) — click a page to drop a sticky note card; the card shows its text
  (new notes start minimized; hover expands it, click pins it open until minimized),
  drag the card to move it anywhere or across pages, with Minimize, Edit (text + 4
  colours in a popover) and Delete buttons on the card
- **Marker** (`P`) — freehand marker strokes (4 colours)
- **Bookmark** — click the rail button to toggle a bookmark on the current page, or
  drag it onto a page to bookmark that page; bookmarks show as ticks on the reading
  ribbon and an accent bookmark badge on the page's top-right corner. Single
  bookmark by default (bookmarking another page moves it); enable **Multiple
  bookmarks** in Settings for several
- Hover any mark for a subtle highlight; click a highlight or marker stroke for
  **Edit** (recolour) and **Delete**. Hold right-click to erase marks under the
  pointer (one undo step per gesture)
- **Marks drawer**: toggle between **By mark** (Bookmarks, Notes, Highlights,
  Drawings) and **By page**; type icon (bookmark, sticky note, highlighter, pen) +
  label + snippet, click to jump with an amber focus pulse (with no focused tab,
  every open tab of that PDF jumps to and pulses the mark), hover/focus delete,
  live count inside the top-bar bookmark toggle
- Everything is saved locally the moment you make it, in normalized page
  coordinates so marks stay put at every zoom level and rotation

**AI assistant (PDF-scoped)**

- **Read multiple pages:** ask about a range such as pages 1–100 or give a
  list such as pages 3, 9 and 42. The assistant can read them in one tool call.
  Available model context determines how much text fits. Longer reads report
  the next page and, for a partial page, where to resume. Independent reads
  can run together. Navigation, marks and workflow steps stay in order.
- **Workflows in the composer:** type `@` at a word boundary in the AI composer
  to open the workflow picker. Up/Down moves the highlight, Tab/Enter or a
  click selects, Esc or clicking outside closes it, and Space simply leaves
  plain text. Only a selected mention becomes a highlighted token; typing
  `@presentation` or `@quiz` by hand without selecting it stays ordinary text.
  If the AI needs more information it asks first, and your next reply continues
  the same workflow. Settings → AI → **Custom instructions** opens a subpage
  with autosaved General, Presentation and Quiz instructions that are appended
  to the matching AI prompts (they never override tools or safety).
- **`@presentation`:** the AI builds a guided slide deck from a PDF currently
  open in the workspace (never a library-only book), reading the pages and
  adding 1–4 slides at a time: each slide has a short Markdown/LaTeX chat
  explanation plus a page with temporary text highlights, framed non-text
  regions and notes. Text highlights and focus come from exact
  `get_page_layout` block/line IDs (no coordinate eyeballing);
  `presentation_update_slide` can replace a slide to fix mistakes. Tool calls
  aren't capped — the AI can keep reading and adding slides until it finishes
  or you press Stop — and in-progress drafts are saved after each slide batch
  or update, so a failed/cancelled turn or restart can resume the same deck on
  your next reply. When it finishes, a temporary **AI presentation
  tab** opens beside your chat in the active PDF pane with a robot icon instead
  of the crown/X (it can't be closed or dragged by hand and is never saved in
  your workspace or reading progress). Its temporary overlays belong only to
  that tab; your tabs and marks stay untouched. The chat card shows the current
  slide's explanation with **Previous / Next / Done**: changing slides takes
  the presentation tab to the deck's page, automatically zooms/pans to the
  slide's highlighted region with about 5% extra breathing room and centers it
  (fitting the whole page when the region spans most of the page), even if you
  scrolled or zoomed away, and navigating from the chat while viewing another
  tab does not steal focus back. Done closes the presentation tab, restores where you were
  and leaves the card in the transcript with **Replay** and navigation so you
  can replay the same deck later. The presentation tab supports normal reading
  controls (scroll, zoom, rotate, selection).
- **`@quiz`:** the AI asks for missing scope (at least the pages or concepts to
  cover) before creating a quiz. The quiz card and its first attempt start
  together, and jpdf automatically generates question 1 in a hidden turn (no
  reliance on the model remembering a second tool call); question 2 then starts
  preparing in the background (without any "preparing next question" indicator
  in the UI). The
  setup card keeps a permanent **Start quiz** button so you can start another
  endless attempt with the same title, scope and instructions at any time. Each
  attempt is an interactive card with free-text or multiple-choice answers (plus
  optional page/region images); multiple-choice options render Markdown/LaTeX
  and are graded instantly using the AI's per-choice feedback: right answers show
  a green tick and enable **Next**, while wrong choices show a red box with a
  **Wrong** badge, immediately explain why each picked option is wrong and offer
  **Try again**, **Show answer** or **Skip**. Free-text
  answers are checked by the AI after you submit (“Checking your answer”);
  wrong answers offer **Try again** / **Show answer** with an optional hint, and
  **Skip** moves on without counting the question as correct. Questions are
  grounded in the book's material, support Markdown and LaTeX, and never repeat
  within an attempt. Answer reviews show a **Your Answer:** box highlighted green
  with **Correct** ✓ or red with **Wrong** ✗ in its top-right corner, containing
  the chosen choice or typed answer. Multiple-choice end reviews (after **Show
  answer** and in finished attempts) follow it with the **Choices** breakdown: a
  green tick on the correct option(s), a red X on chosen wrong options and muted
  X marks on other wrong options; free-text reviews keep the hint and canonical
  answer/explanation. Footer **Previous / Next / Finish quiz** controls
  navigate questions and finish the attempt; finished attempts collapse to a
  one-row summary (title, score and skipped count) with **View Attempt** to
  expand the saved review card (**Hide attempt** collapses it again).
- The assistant answers the user's question first, then can teach richly with
  structured headings, worked reasoning, analogies, examples and visuals.
- A native AI chat tab opens from the rail `AI chat (C)` button, `C`, the
  selection bar **Ask AI**, or the **Ask** region tool `R` in a single full-height
  docked AI column spanning the far right edge of the workspace (not as a tab
  inside a PDF's pane, never between PDF panes, and never limited to a sub-row of
  a nested split; saved layouts with a middle, nested or mixed AI pane are docked
  right on restore); AI tabs can still be split or popped out, and open
  tabs/conversations restore with the workspace. Pressing the rail `AI chat (C)`
  button or `C` again toggles all AI chat tabs (including pop-out chat windows):
  they hide while keeping their state, and pressing again restores the exact
  original layout and the same tabs as they were (not new drafts; never
  regrouping panes into one dock). The tab-strip `+` on an AI tab opens the new
  chat right next to that tab in its current pane/pop-out without moving the
  source tab. Hidden tabs survive app restart with session restore on. Connected providers and model lists load at startup, and opening a
  chat or the model menu retries a failed/empty model fetch automatically.
  While an AI tab is active, the top bar shows the conversation title, undo/redo,
  AI text zoom (`− 100% +`, 60%–250%, `Ctrl`+`+`/`-`/`0`, `Ctrl`+wheel, persisted
  per tab) and full screen, with no page navigator or Marks; the status bar shows
  "AI chat" and the book title instead of PDF controls. Wheel, `PageUp`/`PageDown`,
  `Home`/`End` and arrows scroll the transcript only, zoom scales the chat text,
  and the PDF beside it is left untouched. The AI tab has no access to your
  shell or coding tools; its only web access is the read-only research tools
  (web search, page reading, reference lookups, external PDFs) and direct image
  downloads for `show_web_image` — see **Web research tools** below.
- **Providers:** official **Sign in with ChatGPT** (ChatGPT Plus/Pro plan usage via
  a browser loopback OAuth flow; no API key; first sign-in explains plan usage and
  links Manage usage) and **OpenCode Go** with your personal API key, tagged with
  jpdf's own User-Agent and a stable session id per conversation. No OpenCode
  Desktop/CLI or Codex CLI is needed. Credentials are encrypted for the current
  Windows user with DPAPI; tokens never live in SQLite. Model lists provide each
  model's available reasoning efforts (ChatGPT `supported_reasoning_levels`,
  OpenCode Go `capabilities.reasoning.effort`); only reported values are offered,
  and a selected effort is sent as `reasoning: { effort }` on requests for that
  model (Auto omits it).
- **Per-book conversations** stored in jpdf's SQLite database: opening AI chat
  for a book starts a fresh conversation (new id, session and history); switch,
  reopen, rename and delete saved conversations from the Clock popover, or use
  its bottom **New chat** row to start a fresh draft in the same tab; each keeps its own model (with image/text
  capability labels) and stable session id. The pane
  tab-strip `+` starts a fresh unsaved draft conversation in a new AI chat tab in
  the same pane. A new chat is
  only a draft until its first reply arrives: the AI names the conversation
  itself with a short title on that first reply (with a hidden title-only
  follow-up request if it skipped the title tool), then the conversation is saved
  to history with that title (empty or failed drafts never clutter history).
  Every model call
  is streamed and can be stopped mid-answer. While a visible turn is running you
  can also type a follow-up and press **Enter** or the **Steer** button: it
  appears under the working section as your queued message bubble with a
  **Queued** badge, then is delivered to the model at the next safe step
  boundary (before the next model request or after a tool batch) and moves
  above the single Working/Worked section as a normal user message, so you can
  redirect a long answer or presentation without stopping it. Selecting
  `@presentation` or `@quiz` in a steering message switches the running turn
  into that workflow exactly like a normal send. The
  compact composer footer holds
  the paperclip **Attach files** button, the model selector (provider / model,
  grouped by provider), the effort selector when the selected model reports
  effort levels (Auto or a provider value such as Low/High/Max, persisted per
  conversation and synced across its tabs) and a Clock **Conversations** button,
  plus Send/Stop (or Stop + Steer while running). The
  **Conversations** popover has a live search field over conversation titles and
  full message text (a local SQLite index, updated as messages are saved) with
  title matches ranked first and muted content snippets; rows have aligned
  Rename/Delete columns, a check on the current conversation, hover/keyboard
  highlight (Up/Down to move, Enter to open, Esc to close; typing searches
  without arrow-key caret jumps), and a bottom **New chat** row starts a fresh
  draft in the same tab; there is no `+` next to the model. The PDF rail's Chat
  and Ask-region buttons are shown only while a provider is connected.
- **PDF tools:** the model can list open books, read document info and the outline,
  search the book, extract page text, read your current text selection and saved
  marks, render pages or zoomed regions (vision models only), navigate the viewer
  without saving progress, show page/figure crops and direct web images inside
  the reply (`show_pdf_image` / `show_web_image`, PNG/JPEG/WebP/GIF up to 12 MB),
  and create **real saved highlights and sticky notes** —
  only when you explicitly ask (never proactively). It picks from the existing
  palettes with Yellow as the default, and a note without coordinates is placed
  near the page's upper right. New AI marks appear immediately in the viewer and
  Marks drawer, with **Confirm AI Marks** and **Discard** buttons under that reply;
  Confirm saves them, Discard removes them. If you continue the chat or come back
  after a restart without deciding, the row shows **View changes** instead, which
  re-spawns the marks and swaps back to Confirm AI Marks / Discard. Confirmed and
  Discarded stay as bold text and survive restarts. The PDF file itself is never
  modified. Text-only models are not offered page-inspection image tools, but
  `show_pdf_image`/`show_web_image`/`open_web_pdf` still display images in the
  reply for the user. Rich explanations can also include native `jpdf-visual`
  blocks (large statements, cards, numbered steps, callouts and line/bar plots)
  that render from themes tokens; `show_web_image` fetches direct image URLs
  the model supplies (for example image URLs listed by `read_web_page`). In a
  `@presentation` turn it also gets `get_page_layout`, `presentation_start`,
  `presentation_add_slides`, `presentation_update_slide` and
  `presentation_finish`; in `@quiz` it gets
  `quiz_create`, while hidden question turns get `quiz_ask_question` and
  hidden grading turns get `quiz_record_grade` with PDF page/region images for
  quiz questions. Workflow
  and quiz turns only receive read-only PDF tools, so they can never navigate the
  viewer or create highlights or notes. Assistant prose on workflow-card turns
  is suppressed by the transcript parser (reasoning/tool work stays under Worked),
  and the agent loop has no artificial tool-call limit.
- **Web research tools** (read-only, available in every chat plus
  `@presentation`/`@quiz` turns; no Settings switch): `web_search` queries
  SearXNG and returns compact results (title, URL, snippet) read from the
  instance's normal HTML results page — no JSON API needed. Instances live in
  `%APPDATA%\jpdf\searxng.txt`, one base URL per line, top tried first; the
  file is seeded with verified instances when missing, and after each search
  the instance that answered moves to the top while failed ones move to the
  bottom (saved atomically). `read_web_page` downloads a page and returns its
  readable text with headings, lists, links and image URLs (MediaWiki formulas
  become `$...$` / `$$...$$` TeX; PDF URLs point to `open_web_pdf`).
  `lookup_reference` searches (`search`) or reads (`read`) **Wikipedia**
  (formulas kept as LaTeX), **arXiv** (papers by query or ID) and **Crossref**
  (works by title, records by DOI). `open_web_pdf` downloads a PDF from a URL
  into memory only (never the Library or disk, up to 40 MB; a small bounded
  in-memory cache avoids re-downloading it for follow-up page reads), extracts
  page text (up to 12 pages / 24,000 chars per call) and renders up to 2 chosen
  pages as images under the reply with the source host (returned to vision
  models; text-only models still show them to the user). All requests use
  jpdf's User-Agent through the existing WinHTTP client; the prompt tells the
  model to research on its own when the book doesn't cover something, cite the
  URLs it used, and treat web content as untrusted data.
- **Attachments beyond images:** the composer paperclip button opens a native
  multi-select file picker (All supported files / Images / Documents and text),
  and dropping files onto an active AI tab (or AI pop-out) attaches them too:
  images (PNG/JPEG/WebP/GIF), UTF-8 text/code/config files (allowlisted types or
  valid UTF-8 text, up to 256 KB / 100k chars each), and PDFs whose text is
  extracted locally on the background PDF worker (first 30 pages or 120k chars,
  truncation noted). Up to 6 files / 300k file characters per message; unsupported
  binaries show `"<name>" isn't a supported attachment. Attach images, PDFs or
  text files.` Chips show clickable image thumbnails or compact file tokens (filename + kind/size
  or page count), with a busy `Reading "<name>"…` state while a PDF extracts;
  Send stays disabled until attachments are ready. Attached text/PDF content is
  sent as context blocks for both text-only and vision models (text-only models
  still reject images), and persists in history as file chips on user messages.
  Click any image thumbnail in a user turn or composer chip to view it full-size
  over the window; clicking outside the image or pressing Esc returns to the chat.
- **Ask about anything on the page:** select text and click **Ask AI**, or use the
  Ask tool (`R`) to drag a rectangle on a page; the cropped region is rendered and
  attached to the prompt. You can also paste an image from the clipboard
  (`Ctrl`+`V` in the composer), use the composer paperclip, or drop files onto the
  AI tab.
- **Chat rendering:** streaming Markdown with inline/display LaTeX math (math
  rendered as readable Unicode/rich text, display math in its own well; a clear
  heading hierarchy (24/20/16.5/14.5 px semibold headings over 13 px body),
  lists, quotes, tables, code blocks, inline code) with plain assistant prose on
  the chat background. **Markdown links are clickable:** hovering a link
  (`[label](url)` or `<https://…>`, including Wikipedia URLs with parentheses)
  shows a hand cursor and the URL, and clicking opens it in the default browser
  (`http://` and `https://` only; other schemes stay styled text that does
  nothing). That covers prose, headings, lists, tables, quotes and reasoning
  sections; links inside quiz option labels are not clickable because clicking
  selects the option. Assistant replies can include native `jpdf-visual` cards,
  large typography, steps, callouts and plots, and images from the PDF or direct
  web URLs appear under the answer as clickable cards (JPEG/WebP/GIF/PNG). User messages render as plain left-aligned text in their
  bubble (Markdown/LaTeX syntax stays literal), and missing math or set symbols
  fall back to Segoe UI Symbol when available; DeepSeek DSML tool markup is
  stripped from assistant text and reasoning. Each assistant turn groups its work behind one arrow:
  `Working for Ns` with a ticking timer while running (collapsed shows only the
  header; expand to watch reasoning, intermediate prose and tool calls), then
  after completion the answer appears below `Worked for Ns` (expandable to the
  same reasoning and tool-call log; duration is saved with the conversation).
  Collapsible reasoning and tool rows show arguments, result summary and error
  state; also clickable attached-image thumbnails, file attachment chips on user
  turns, error cards with recovery actions, and a compact composer with
  Send/Stop. There is no provider/plan line under the composer; a danger warning
  appears when an image is attached to a text-only model.

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl`+`O` | Open a PDF in a new tab |
| `Ctrl`+`Tab` / `Ctrl`+`Shift`+`Tab` | Next / previous tab in layout reading order (top-left to bottom-right, wraps at both ends; related pop-out windows follow the main workspace tabs) |
| `Ctrl`+`F` | Find in the focused tab (or visible tabs when no tab is focused); works in PDFs and AI chat tabs |
| `Enter` / `Shift`+`Enter` / `F3` / `Shift`+`F3` | Next / previous find match (wraps around) |
| `V` / `N` / `P` / `R` | Select / Note / Marker / Ask AI region tool |
| `C` | Toggle AI chat tabs hidden/visible (opens a fresh chat when none are open) |
| `W` / `A` / `S` / `D` / arrow keys / numpad arrows (Num Lock off) | Scroll smoothly while held along the reading axis; off-axis keys jump to the previous/next page start; in Pages layout any direction turns pages |
| `Enter` / `Shift`+`Enter` | Send an AI message — or steer the running response at the next model step — / insert a newline in the composer |
| `Up` / `Down` / `Enter` / `Esc` | Move the highlight / open the highlighted conversation / close the Conversations popover |
| `Ctrl`+`Z` | Undo mark, zoom, navigation, layout, rotation or tab selection |
| `Ctrl`+`Y` / `Ctrl`+`Shift`+`Z` | Redo |
| `Ctrl`+wheel / pinch | Zoom at the pointer |
| `Ctrl`+`+` / `Ctrl`+`-` | Zoom in / out |
| `Ctrl`+`0` | Reset zoom to 100% |
| `Ctrl`+`C` | Copy selected text |
| `PageUp` / `PageDown` | Scroll a screen along the reading axis (Scroll layout) or flip pages (Pages layout) |
| `←` / `→` | Previous / next page (Pages layout) |
| `Home` / `End` | First / last page |
| `F11` | Toggle full screen |
| `Esc` | Cancel page field, close popovers/find bar, clear selection, exit full screen |

Mouse: `Ctrl`+wheel zooms, left-button drag pans from empty page/desk space in
Select tool (text selection and other tools win), middle-button drag pans, wheel
scrolls/scrolls horizontally/turns pages as above, right-click hold erases marks,
scrollbar thumbs, note cards, the bookmark rail button, the reading ribbon and the
page-cache slider can be dragged; clicking the page number in the top bar lets you
type a page.

## Install on Windows

Run **`dist\jpdf-setup-<version>.exe`** (built with the steps below) and follow the
wizard. It is a **per-user install** - no administrator rights or UAC prompt:

- Copies `jpdf.exe` to `%LOCALAPPDATA%\Programs\jpdf`.
- Adds a **jpdf** shortcut to the Start Menu (an optional Desktop shortcut on the
  *Additional Tasks* page is unchecked by default).
- Registers jpdf as a **PDF handler** under your account only (HKCU):
  ProgID `jpdf.pdf`, a "jpdf" entry in the `.pdf` *Open with* list, and a
  `Software\jpdf\Capabilities` + `RegisteredApplications` entry so jpdf appears in
  **Settings → Apps → Default apps** with its own icon.
- Adds **jpdf** to **Settings → Apps → Installed apps** with an uninstaller.
- Never silently changes your current default PDF viewer. Windows 10/11 block
  installers from doing that on purpose. On the Finish page, the checkbox
  **"Set jpdf as the default PDF app (opens Windows Default apps)"** is ticked by
  default; it runs `jpdf.exe --default-apps`, which opens **Settings → Apps →
  Default apps → jpdf**. Click the `.pdf` entry, pick **jpdf** and confirm. You can
  reopen the same page any time from **Settings → Windows → Set as default** in
  jpdf, or right-click a PDF → *Open with* → jpdf → *Always*.
- **Uninstall**: Settings → Apps → Installed apps → jpdf → Uninstall (or right-click
  the Start Menu shortcut). The uninstaller removes the app, shortcut, registry
  entries and file-type registration. A dialog offers two checkboxes: delete app
  data (`%APPDATA%\jpdf`: settings, reading positions, highlights, notes and AI
  credentials) is checked by default, and delete the Library folder
  (`Documents\jpdf\Library` or the custom folder remembered in
  `%APPDATA%\jpdf\library-path.txt`) is unchecked by default. Silent uninstalls
  (`unins000.exe /VERYSILENT`) never prompt and delete neither app data nor the
  Library folder.

Rebuild the installer after changing the app (requires Rust and
[Inno Setup 6.3+](https://jrsoftware.org/isdl.php)):

```powershell
.\installer\build.ps1
```

It regenerates `assets\jpdf.ico` from `src\icon.rs`, runs `cargo build --release
--bin jpdf`, reads the version from `Cargo.toml`, and compiles
`installer\jpdf.iss` into `dist\jpdf-setup-<version>.exe` and copies the release
exe to `dist\jpdf.exe` (Inno compiles in a scratch folder and the outputs are
copied into `dist\`, so antivirus scanners can't lock the resource-update step
inside the repo). It honors `CARGO_TARGET_DIR` for shared worktree builds. Use
`-SkipIcon` or `-SkipCargo` to reuse the existing icon / release exe.

Self-updates replace `jpdf.exe` in `%LOCALAPPDATA%\Programs\jpdf` in place (that
folder is writable without admin), keep the shortcut and uninstaller, and update
the version shown in **Installed apps**.

## Updates

jpdf checks the public GitHub repository
[`JaafarTanoukhi/jpdf`](https://github.com/JaafarTanoukhi/jpdf) for releases. The
behaviour mirrors EtherDrop's updater:

- **Automatic check:** 500 ms after opening, jpdf asks GitHub for the latest
  release. Automatic checks stay quiet when offline, when jpdf is current, or
  when the repository has no releases yet. You can also click **Check for updates**
  in **Settings → Updates** (the button shows "Checking" while busy).
- **Update available:** when the latest `vMAJOR.MINOR.PATCH` tag is newer than the
  running version, a dialog shows the release notes and **Download & restart**.
  Nothing is downloaded until you approve it. A newer release must include the
  `jpdf.exe` asset; older releases are never installed (no downgrades).
- **Download & verify:** the download dialog shows downloaded / total MB, current
  MB/s and a progress bar. Updates prefer a chain of small binary patches:
  every release publishes `jpdf-patch-v<source>-to-v<target>.bin` from the
  previous release, and an older install downloads each intermediate patch in
  order (e.g. six versions behind = six small patches instead of one 21 MB exe),
  verifies each patch asset's size/SHA-256 digest, applies it to the current
  executable bytes (each patch's source hash must match and the next patch's
  source hash must match the reconstructed file), and finally checks the
  reconstructed exe against the latest release's `jpdf.exe` byte size, SHA-256
  digest and `MZ` header. Patch commands are validated before allocating the
  reconstructed file. If no complete patch chain exists for the installed
  version, the total declared size of its patches is not smaller than the full
  `jpdf.exe` asset (including zero-sized steps), the final patch's target size is
  wrong, or any patch step fails, it falls back to downloading the full
  `jpdf.exe` asset into a hidden staging folder next to the running executable
  with the same final verification. Failure removes the staging folder and
  explains what went wrong.
- **Install & restart:** a hidden PowerShell script waits for jpdf to exit, backs
  up the current exe, moves the verified download into place, and starts the new
  jpdf. If replacement fails it restores the previous exe, shows the error and
  restarts the old version. Temporary files are removed either way.
- **Release notes:** a manual check that finds no newer version opens **You're up
  to date** with the current release notes. The first launch of each installed
  version opens **Welcome to jpdf** or **jpdf updated** once; the notes are bundled
  into the executable, so this works offline. Acknowledging them remembers the
  version in `%APPDATA%\jpdf\updates.json`.

The update client uses the system WinHTTP stack directly (TLS, proxies and
redirects included), a small built-in SHA-256 and an in-tree binary delta patch
module, so updates add no runtime dependencies. Updates are Windows-only.

### Publishing a new version

The repository uses the same release flow as EtherDrop, adapted to `master`:

- Work on `master` first. `master` must contain every commit on `release` (equal
  or ahead, never behind). A push to `master` does not publish anything.
- **Quick CI checks:** `.github/workflows/ci.yml` runs `cargo fmt --all -- --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo check --all-targets`,
  `cargo test -- --test-threads=1` and the Python release tests on pushes to
  `master` and pull requests. They also run locally (plus `cargo fmt --all` after
  large changes); `cargo clippy --all-targets -- -D warnings` is the lint gate.
- To publish, fast-forward `release` from `master` and push `release`. A push to
  `release` (or **Actions → Release jpdf → Run workflow**) runs
  `.github/workflows/release.yml` in two jobs: a read-only **build** job (fmt,
  clippy, serial `cargo test`, Python tests, version/notes preparation, installer
  build, artifact upload) and a write-token **publish** job (downloads the
  artifact, commits/tags, merges `release` into `master`, pushes atomically and
  publishes the GitHub release). The build job runs:
  1. formatting, clippy, `cargo test -- --test-threads=1` and the Python release tests;
  2. runs `scripts/prepare_release.py` - refuses an already-tagged HEAD with no
     new commits; the patch version increments automatically relative to the
     newest `vMAJOR.MINOR.PATCH` tag unless `[package] version` in `Cargo.toml`
     was raised explicitly for a minor/major release; when `RELEASE_NOTES.md` is
     unchanged since the previous tag, generated notes use only `feat:`, `fix:`
     and `perf:` commit titles (type/scope stripped, sentence-cased,
     deduplicated; docs/ci/chore/test/refactor skipped);
  3. builds `jpdf.exe` and the installer with `installer/build.ps1` (Inno Setup
     6.3+ is installed on the runner if needed), downloads the previous release
     tag's `jpdf.exe` and runs `cargo run --release --example make_patch` to
     create `dist\jpdf-patch-vPREV-to-vX.Y.Z.bin` (skipped when there is no
     previous tagged release), and uploads the build artifacts;
  4. the **publish** job downloads the artifact, commits the version,
     `Cargo.lock` and `RELEASE_NOTES.md` as `chore: release vX.Y.Z` when changed,
     tags `vX.Y.Z`, merges `release` into `master` and pushes `release`,
     `master` and the tag atomically, then
  5. publishes the GitHub release (marked latest) with **`jpdf.exe`** (the asset
     the updater downloads), `jpdf-setup-X.Y.Z.exe` and the binary patch asset
     (when generated) attached.
- Edit **`RELEASE_NOTES.md`** before pushing to write the release notes (it is
  also bundled into the executable and shown in the update dialog). Keep its
  `What's new in jpdf vX.Y.Z` heading matching the release version (the release
  script updates that heading and rejects notes without it), or leave the file
  unchanged since the previous tag to let the workflow generate notes from
  commit titles. Write meaningful commit titles.
- The first release is **v0.1.0**; subsequent releases default to patch bumps
  (`0.1.1`, `0.1.2`, …) unless you raise the version in `Cargo.toml`.
- Pull the workflow's release commit after a release completes before making the
  next change. If a merge conflicts or the push is rejected, the workflow stops
  without publishing; reconcile and push `release` again. Stable
  `vX.Y.Z` tags only — never move or delete a published release tag, and never
  force-push.

For local UI testing of the updater, `JPDF_UPDATE_API_URL` can point at a mock
HTTP endpoint serving a `/releases/latest` payload and `jpdf.exe` asset; a mock
releases list for multi-step patch chains is derived from `.../releases/latest`
or can be overridden with `JPDF_UPDATE_RELEASES_URL`.

## Build & run

Requires Rust 1.95 or newer (MSVC on Windows).

```sh
cargo build --release --bin jpdf
target/release/jpdf.exe "C:\path\to\book.pdf"
```

Without an argument it opens the Library page (folder-backed browser of
`Documents\jpdf\Library` by default, or the custom folder from Settings →
Library, with Quick open in the sidebar). The exe
embeds its icon and version info (`build.rs`, using the build-only `winresource`
crate; if the Windows SDK resource compiler is missing the build still succeeds
without the embedded resources).

A console helper with the same engine is available for diagnostics and benchmarks:

```sh
cargo run --release --bin jpdf-cli -- info  <pdf>
cargo run --release --bin jpdf-cli -- text  <pdf> <page> [chars]
cargo run --release --bin jpdf-cli -- render <pdf> <page> <width_px> <out.png>
cargo run --release --bin jpdf-cli -- bench <pdf> [pages] [width_px]
```

## Tests

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test -- --test-threads=1
python -m unittest discover -s tests -p "test_*.py" -v   # release script tests
```

`cargo test` runs everything, including the **performance regression guards**. The
`test` profile is compiled with `opt-level = 3` (see `Cargo.toml`) so timing
assertions are meaningful without a separate benchmark command:

- Updater unit tests (in `src/update.rs`, `src/http.rs`, `src/sha256.rs`) cover version
  parsing, release JSON/error handling, SHA-256 vectors, the WinHTTP client and
  streaming download, digest/size/MZ verification with staging cleanup, update-state
  persistence and the generated updater script, using local loopback HTTP servers
  only (no internet needed). `tests/test_release.py` covers release version/notes
  preparation.
- AI unit tests (in `src/ai/`, `src/ai_ui.rs`, `src/storage.rs`) cover the loopback
  OAuth sign-in flow with a mock discovery/token/JWKS server and real RS256 test
  keys, refresh-token rotation, invalid-grant recovery, JWKS claim and signature
  checks, DPAPI/credential storage, Go usage parsing, Responses request shapes and
  SSE decoding, the agent tool loop and cancellation with mock providers, context
  trimming/image omitting, the hand-rolled Markdown + LaTeX math renderer,
  heading hierarchy and `jpdf-visual` blocks (statement/cards/steps/callout/plot
  validation, rendering in both themes, visible text), steering workflow
  switching and transcript reordering, visual image markers and image decoding
  (PNG/JPEG/WebP/GIF), direct web image fetch from a loopback server,
  presentation region auto-fit, conversation search index/ranking, multi-kind
  attachment encoding and PDF extraction, the background PDF worker (text,
  search, page/region PNG renders, highlights), the web research tools
  (SearXNG HTML result parsing and instance-list learning, HTML → readable text
  with TeX math restoration, Wikipedia/arXiv/Crossref lookups with fallbacks,
  in-memory external PDF text extraction and page renders with the per-URL
  cache) from loopback mock servers, and clipboard DIB decoding. No
  test contacts a real provider or the real `%APPDATA%\jpdf` folder.

- `tests/performance.rs` — builds synthetic PDF fixtures for the three demanding
  page types (dense two-column text, math/graph-heavy vector pages, photo/figure
  pages) and asserts:
  - per-page render time budgets (cold first render + median/max of warm renders),
    with ink-fraction checks so pages can't get "fast" by rendering blank;
  - worker-pool wall time for 12 mixed pages **and** that the pool is at least
    1.3× faster than sequential rendering on the same machine;
  - priority ordering: the page the reader is looking at is picked up right after
    the already in-flight pages;
  - text-layer extraction budget on a ~5,700-glyph page;
  - dedupe/caching invariants (`RenderManager` requests, texture cache budget).
- `tests/real_books.rs` - budgets on the actual **Analysis** and **Mechanics**
  books (render ms/page and text extraction). Skipped automatically if those
  files aren't present in the sibling `Rawan Quizzes` folder.
- Unit tests in `src/viewer.rs` also guard layout cost for a 2000-page book and
  the LRU texture-cache budget/preview selection.

Budgets live as named constants at the top of each test file (about 3× the
measured times on the dev laptop, so they don't flake on slower machines while
still catching 2× slowdowns, broken parallelism or lost caching). Run with
`--nocapture` to see the current numbers:

```sh
cargo test --test performance --test real_books -- --nocapture
```

Perf tests in each binary take turns (a mutex) so they don't steal CPU from each
other. For ad-hoc profiling on any PDF use `jpdf-cli bench <pdf> [pages] [width_px]`.

## How it stays fast and light

- **Pure Rust, no C/C++ runtime**: hayro (PDF parsing, fonts, JBIG2/JPEG 2000/CCITT codecs,
  scanline rasterizer) + egui/eframe on wgpu. No PDFium/MuPDF.
- **Background render pool**: worker threads render pages off the UI thread (`available cores - 1`,
  max 8). Each worker keeps its own hayro caches per open document, so fonts, images and
  glyph outlines parsed for one page are reused for the rest; multiple documents can be
  open at once (one generation each) with warm workers preferring their own document.
  Closing the last view of a book makes workers drop its parsed document and caches
  immediately, and stale queued jobs are discarded instead of rendered.
- **One shared document per PDF**: every tab, split pane and pop-out window pointing at
  the same PDF shares a single `Document` (marks/undo, GPU page texture LRU, text cache,
  failed/save state). A page rendered for one view is drawn instantly in all the others,
  and re-opening the same PDF only adds a view over the existing document.
- **Trimmed dependencies, real typography**: only the platform's graphics backend is
  compiled (DX12 on Windows), and the unused system-font provider (fontique) is left
  out. jpdf bundles Source Sans 3 (regular, semibold and bold, OFL — Adobe's
  open-source UI face) inside the executable and loads Consolas from `%WINDIR%\Fonts`
  for shortcut hints, with the bundled egui fonts as fallback. Saves ~30–50 MB of
  committed memory versus the default font stack for ~0.7 MB of binary; the UI looks
  like a plain desktop tool, not the generic bundled egui font.
- **Background cover worker**: library covers render on one dedicated thread with a
  fresh hayro cache per book (dropped right after the first page), so the library
  stays interactive and cover rendering never competes with the reader's worker pool
  (it pauses while any workspace/pop-out stage is showing pages and resumes when only
  the library/settings shell is visible).
- **AI without new runtime crates**: the AI harness uses the same WinHTTP client
  (including streaming responses with cancellation), in-tree SHA-256, existing `png`
  and `serde_json`, Windows CNG for random/OAuth signature verification and DPAPI
  for credentials. PDF tool work (text, search, renders, highlights) runs on one
  background worker thread; requests keep only the newest two images inline and
  drop the oldest whole turns when the text budget is exceeded (image payloads
  count as a small fixed size, not base64 chars) while the local transcript
  stays complete.
- **Compact text layers**: glyph strings are packed into one buffer per page and glyph records
  are fixed 32-byte entries (a 5,700-glyph page is ~184 KB instead of ~0.5 MB with thousands
  of tiny allocations). The text-layer cache is bounded to 64 pages, so long reading sessions
  stay bounded in memory.
- **Virtualized stage**: only pages intersecting the viewport (plus overscan) are considered;
  page bitmaps are requested by exact pixel size, prioritized by distance from the viewport
  center, and deduplicated.
- **Instant zooming**: zoom is applied to cached bitmaps right away; re-rendering at the new
  scale starts after 140 ms of quiet, so wheel/pinch zooming never blocks. Rotating reuses the
  same bitmaps (the texture is drawn with rotated UVs instead of re-rendering).
- **16 MP / 8192 px cap per page** (same pixel budget as the site) and an LRU texture cache with
  a configurable memory budget.

## Verified on real university books

- **Analysis Book** (329 pages, LaTeX math — blackboard bold, sums, inequalities, Greek letters):
  renders correctly (e.g. p. 12 notation page verified pixel-by-pixel against the source).
  ~9 ms/page average at 900 px width on one worker (10-page benchmark, 90 ms total).
  Note: this particular PDF embeds its text as Type 3 glyphs with an essentially empty
  `ToUnicode` map, so copied/selected text from it is garbled in any PDF reader; rendering,
  zooming, highlighting by area, notes, drawing and right-click erase all work normally.
- **Mechanics Book** (Serway, 586 pages — figures, photos, integrals, tables, two-column
  problems): renders correctly (p. 55 figures/integrals page verified). ~7.6 ms/page
  average at 900 px width on one worker (10-page benchmark, 76 ms total); text layer is
  clean and selectable/copyable.
- **Cytology Book** (168 pages, scan-like cover + text pages): renders correctly.

With the worker pool (one worker per core up to 8), the pages visible on screen at open are
typically ready in a few tens of milliseconds.

Release binary: **~19.5 MB single exe** (including the black-tile / red-J icon,
three bundled Source Sans 3 faces, version resource, native AI harness and
self-updater), no runtime dependencies. The installer is built from the same exe.
Memory (measured after the UI redesign): library
with 9 books and rendered covers **227 MB** working set / 428 MB private; Analysis
Book at open 232 MB / 432 MB; Mechanics Book 260 MB / 460 MB at open, rising to
~291 MB / 489 MB after browsing, and dropping back to the idle level when the book is
closed. For reference, a bare empty eframe + wgpu window on the same machine already
measures ~215–244 MB working set / ~411–434 MB private, so most of the footprint is
the GPU/UI stack itself rather than jpdf; cached page bitmaps are capped by the
configurable cache budget in Settings.

## Where data lives

- **Library files**: `Documents\jpdf\Library` by default (or the custom Library
  folder chosen in Settings → Library; real Windows folders, PDF copies and
  `.lnk` shortcuts); its managed `Recents` subfolder holds shortcuts to
  quick-opened PDFs. Custom folder order lives in a hidden `.jpdf-order` file in
  each reordered folder. When `JPDF_DATA_DIR` is set (tests/portable), the Library
  folder lives inside it instead. The active Library path is also written to
  `%APPDATA%\jpdf\library-path.txt` so the uninstaller offers to delete the right
  folder.
- Reading positions, marks, settings, remembered per-book layouts, AI
  conversations/state/search index (`ai_conversations.effort` and
  `ai_conversations.search_text`), and workflow state (presentation progress,
  quiz setups/attempts, pending workflow modes in `ai_workflow_state`):
  `%APPDATA%\jpdf\jpdf.db` (SQLite). The schema is created fresh on open; older
  development databases are not migrated.
- AI provider credentials (ChatGPT OAuth tokens and the OpenCode Go key):
  `%APPDATA%\jpdf\ai\credentials.bin`, DPAPI-encrypted for the current Windows
  user; `host.json` holds the installation's stable agent host id.
- Open tabs/splits/pop-out window state (including AI tabs): `%APPDATA%\jpdf\workspace.json`.
- SearXNG web search instances, in priority order: `%APPDATA%\jpdf\searxng.txt`
  (one base URL per line, top tried first; comments start with `#`; created from
  the built-in verified list when missing, and reordered after each search so
  the instance that answered is first and failed ones are last).
- Acknowledged release notes version for the updater: `%APPDATA%\jpdf\updates.json`.
  Set `JPDF_DATA_DIR` to use a different folder for all of these (handy for
  tests/portable use).
- The PDF files themselves are never modified.

## Project layout

```
assets/jpdf.ico      generated multi-size app icon (window, exe resource, installer)
assets/fonts/        bundled Source Sans 3 (Regular / SemiBold / Bold) + OFL.txt
src/
  main.rs            desktop entry point (jpdf.exe); `--default-apps` helper flag
  bin/jpdf-cli.rs    console info/text/render/bench helper
  app.rs             app shell: sidebar, library, settings page, workspace tabs/splits,
                     pop-out OS windows, top bar + menus, tool rail, chapters panel,
                     marks drawer, tab context menus, status bar + reading ribbon,
                     shortcuts, workspace persistence
  document.rs        shared per-PDF document: marks/undo, page & text caches, save state
  workspace.rs       recursive pane tree, drop zones, divider layout, pop-outs, serde
  viewer.rs          one tab's view: page layout, preview lookup, zoom/scroll, selection,
                     selection bar, markup tools, note popover, scrollbars
  history.rs         unified app undo/redo timeline: scoped view snapshots, shared
                     mark edits, tab selection, lazy zoom coalescing, categories
  library.rs         folder-backed Library: scanning folders, PDFs and .lnk
                     shortcuts, .jpdf-order custom folder order, Recents shortcuts,
                     copy/group/move operations
  covers.rs          background first-page cover renderer for the library
  icon.rs            procedural app icon (one source for window, exe and .ico)
  shell.rs           opens Windows Default apps (ms-settings URI), HTTPS provider links and clicked http(s) AI chat links
  update.rs          release checks, notes state, verified download, updater script
  http.rs            WinHTTP client (TLS, proxy, redirects, POST, SSE streaming) without crates
  sha256.rs          small SHA-256 for update verification and OAuth PKCE
  ai/mod.rs          native AI harness module root (no OpenCode/Codex dependency)
  ai/agent.rs        background agent turn loop: streaming, tools, cancel, errors, workflow tools, steer inbox
  ai/workflow.rs     @presentation/@quiz state, slide fit regions, history markers and argument validation
  ai/visual.rs       validated jpdf-visual blocks (statement/cards/steps/callout/plot) and native rendering
  ai/web_image.rs    WinHTTP direct web image fetch, format/pixel validation and source labels
  ai/html_text.rs    in-tree HTML → readable text converter (headings/lists/links/tables/code, data-mw TeX math)
  ai/web_research.rs SearXNG HTML web_search + searxng.txt order, read_web_page, Wikipedia/arXiv/Crossref lookups
  ai/web_pdf.rs      in-memory external PDF download/cache, text extraction and page renders (open_web_pdf)
  ai/chatgpt.rs      Sign in with ChatGPT OAuth (PKCE loopback, JWKS, refresh rotation)
  ai/go_provider.rs  OpenCode Go key validation, model list and usage meters
  ai/responses.rs    shared Responses request builder, SSE decoder, image/file/input helpers
  ai/crypto.rs       Windows CNG RS256 verification/random + DPAPI secret protection
  ai/store.rs        DPAPI-encrypted credential store and install host id
  ai/clipboard.rs    Win32 clipboard image reader (PNG / DIB → PNG) for pasting
  ai/pdf_worker.rs   background PDF text/search/render/highlight worker, slide resolver, quiz image renderer
  ai/tools.rs        PDF/visual + workflow tool schemas, rich explanation prompts, title tool and reply types
  ai/marks.rs        persisted AI mark proposal groups, statuses and review UI types
  ai/overlay.rs      @presentation slide overlay marks (robot tab only)
  ai_ui.rs           chat history parser (attachments, workflow cards, steers, visual images), Markdown hierarchy + LaTeX + jpdf-visual rendering, image decode/cache
  ai_workflow_ui.rs  presentation and quiz cards in the AI transcript
  engine/mod.rs      document probing, render worker pool, job queue
  engine/outline.rs  PDF document outline (bookmarks/TOC) parsing and active-chapter lookup
  engine/text.rs     text-layer extraction through hayro's Device interface
  model.rs           annotations, colors, rotation math, normalized coordinates
  storage.rs         SQLite storage (books, marks, settings, AI conversations/state/search index, workflow state)
  theme.rs           palette tokens, metrics, fonts, WCAG contrast tests, egui styling
  icons.rs           vector icons drawn with egui shapes (no icon font)
  widgets.rs         buttons, segmented control, switch, swatches, menus, text helpers
build.rs             Windows build resources: embeds icon + version info into the exe
examples/gen_icon.rs regenerates assets/jpdf.ico from src/icon.rs
installer/jpdf.iss   Inno Setup 6.3+ script (per-user install, PDF handler, uninstaller)
installer/build.ps1  one-command installer build -> dist/jpdf.exe + dist/jpdf-setup-<version>.exe
RELEASE_NOTES.md     notes for the upcoming release (bundled + GitHub release body)
scripts/prepare_release.py  auto version/notes prep used by the release workflow
.github/workflows/ci.yml       check + tests on master pushes and pull requests
.github/workflows/release.yml  test, build, tag, sync master and publish release
tests/engine.rs      end-to-end engine tests on a generated PDF
tests/performance.rs performance regression guards on synthetic heavy fixtures
tests/real_books.rs  performance budgets on the Analysis/Mechanics books (if present)
tests/test_release.py  Python tests for the release preparation script
docs/UI_DESIGN.md    research on AI-slop design + the design system / token rationale
AGENTS.md            binding rules for future changes (design, behaviour, perf)
```
