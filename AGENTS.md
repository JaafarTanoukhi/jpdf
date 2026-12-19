# AGENTS.md — working on jpdf

jpdf is a native desktop PDF reader for university books (Rust, egui/eframe 0.38 on
wgpu, hayro 0.10, SQLite via rusqlite). This file is binding for anyone — human or
agent — changing the UI, features or performance-sensitive code.

Read `docs/UI_DESIGN.md` for the research behind the visual system and the full
token rationale. Source of truth for tokens is **`src/theme.rs`**; source of truth
for components is **`src/widgets.rs`**.

## Parallel sessions — automatic worktrees and landing

Multiple chat sessions may work on jpdf at the same time. Every session follows
this protocol on its own; the user should never have to ask for isolation,
landing or cleanup.

### 1. Isolate before editing

- Run `git status --short --branch` and `git worktree list --porcelain` first.
  The **main checkout** is the first `worktree` entry (the folder the user opens).
  It stays on `master` and is never edited directly by a task session.
- If the session starts in the main checkout, create an isolated worktree and
  branch before changing anything (`<slug>` = short kebab-case task name):
  `git worktree add ../jpdf-worktrees/<slug> -b feat/<slug> master`
  (create `../jpdf-worktrees` first if needed; the path is relative to the main
  checkout).
- Move the session into that worktree when the harness supports it (OpenCode:
  worktree create + session move). Otherwise do every read, edit and shell command
  against the worktree path. If the session is already in a linked worktree, stay
  there and use its current branch.
- Never switch branches, reset, stash, commit or run repo-wide `cargo fmt` in the
  main checkout. Format only files you changed, keep diffs focused, and never
  revert another branch's work, so parallel changes merge cleanly.

### 2. Prepare the landing (inside your worktree)

When the task is done:

1. Merge the current `master` into your branch (`git merge master`), resolve any
   conflicts here, and commit the merge. Resolve by preserving both features'
   intent; if two features conflict semantically, prefer the composition that
   satisfies every rule in this file.
2. Run `cargo check --all-targets` (0 warnings) and `cargo test`. Only a green
   branch may land; never loosen a budget, delete or skip a test, or bypass the
   design-system tests.

### 3. Land on `master` automatically, one session at a time

Landing is serialized with an atomic lock directory at
`<git-common-dir>/jpdf-merge.lock`, where `<git-common-dir>` is the absolute path
from `git rev-parse --path-format=absolute --git-common-dir`.

1. Acquire the lock by creating the directory atomically: `New-Item -ItemType
   Directory -Path <lock>` (PowerShell) or `mkdir <lock>` (bash). If it already
   exists, wait a few seconds and retry for up to 10 minutes. A lock older than
   15 minutes is stale (crashed session): rename it aside, delete it, and retry.
   Never delete a fresh lock.
2. Read the main worktree path from the first `worktree` line of
   `git worktree list --porcelain`. While holding the lock, verify the main
   checkout is on `master` and clean (`git status --porcelain` empty). If it is
   not (the user is mid-edit there), do not touch it: release the lock and report
   what blocked the landing, leaving your branch intact.
3. In the main checkout run `git merge --ff-only <your-branch>`. If it succeeds,
   release the lock and continue. If it fails because `master` moved, release the
   lock, return to step 2 in your worktree (merge `master`, resolve, retest), and
   retry landing.
4. Always remove the lock directory when done, including on failure.
5. Clean up: move the session back to the main checkout if it was moved, then
   `git worktree remove --force <worktree>` (only ignored `target/` artifacts are
   discarded) and `git branch -d <your-branch>`.
6. Report to the user what landed: branch, one-line summary, checks and tests run.

If a merge cannot be completed automatically while keeping all tests green, abort
cleanly (never leave a half-merged `master`), leave the worktree and branch in
place, and report the exact conflict or failing test so the user can decide.
Never force-push, never land a red branch, never resolve conflicts in the main
checkout.

## Commands

```sh
cargo check --all-targets          # must finish with 0 warnings
cargo test                         # 62 tests: 48 lib + 5 engine + 6 perf + 3 real books
python -m unittest discover -s tests -p "test_*.py" -v   # 5 release-script tests
cargo build --release --bin jpdf --bin jpdf-cli
```

- The `test` profile is `opt-level = 3`; perf budgets in `tests/performance.rs`,
  `tests/real_books.rs`, `src/viewer.rs` tests and `src/theme.rs` tests are
  **regression gates**, not suggestions. Do not loosen a budget to make a test pass.
- The real-books test reads the Analysis and Mechanics PDFs from `../Rawan Quizzes/`
  when present and skips itself otherwise.
- Visual changes must be checked in **both light and dark themes**, in the library,
  settings page, viewer, marks drawer, note popover and selection bar. GUI
  automation scripts live outside the repo; at minimum run the app
  (`JPDF_DATA_DIR` points it at a throw-away database) and look at it.

## Non-negotiable product behaviour

Keep all existing features working: library with rendered cover cards, resume page,
per-book view memory, Scroll/Pages layouts, zoom range 10%–1000% (buttons, `Ctrl`+wheel
anchored at pointer, pinch, fit width/height, 100%), rotation buttons in the
status bar (rotation remembered per book), full screen (`F11` and the zoom menu),
text selection & copy,
highlights (5 colours, select text then pick a colour), sticky note cards (4 colours;
hover expands, click pins open, drag moves across pages, Minimize/Edit/Delete on the
card, editor popover), marker (4 colours), bookmarks (rail button click + drag onto a
page; single by default, multiple via Settings; ticks on the reading ribbon),
subtle hover highlight on any mark with an Edit (recolour) / Delete bar for
highlights and marker strokes, right-click hold-to-erase with a red halo preview,
mark undo/redo (buttons + `Ctrl`+Z / `Ctrl`+Y / `Ctrl`+Shift+Z), text-selection
highlight bar, marks drawer (By mark default — Bookmarks, Notes, Highlights,
Drawings — or By page; jump + focus pulse + delete; button hidden until a mark
exists), settings (resume, remember view, default zoom, default layout, group
marks by, multiple bookmarks, Light/Dark/System, page-cache budget), drag & drop,
keyboard shortcuts.

Marks are stored in normalized natural-page coordinates; rendering rotation is applied
at paint time only. The Analysis Book's text layer is garbled because of the PDF's own
Type 3 fonts — treat that as expected, not a bug in jpdf.

## Design identity (do not drift)

jpdf is **"Charcoal & Red — a plain desktop tool"** (the 2018–2020 VS Code / Discord /
Acrobat Reader DC family): neutral gray chrome on a darker neutral desk, near-black
ink, white paper pages, one signal red, bundled Source Sans 3 everywhere (no serif),
Consolas for shortcut hints, compact 4 px controls and flat hairline panels. The earlier
warm cream + Georgia "Lamplight" identity was the "tasteful AI" palette and is gone; do
not drift back toward cream/beige/terracotta, serif titles, oversized rounded cards or
floating pill chrome. The top bar and right dock are intentionally pane-shaped so opening
the same PDF in multiple windows and adding an AI assistant tab beside Marks stays natural.

### Hard rules (mechanical)

1. **Tokens only.** Every colour, font, radius, margin and shell measurement comes
   from `theme.rs` (`Palette`, `fonts::*`, `metrics::*`) or existing `widgets.rs`
   components. Never write a raw hex / `Color32::from_rgb` / `Color32::from_white_alpha`
   for chrome in `app.rs` or `viewer.rs`. Content colours (`MarkColor::rgb()`, paper
   white for pages) and OS viewport title are the only exceptions. If a new colour is
   genuinely needed: add it to both palettes in `theme.rs`, give it a documented role,
   add a contrast assertion in `theme::tests`, and update `docs/UI_DESIGN.md`.
2. **One accent.** Signal red (`accent` #C62F28 light / #C93A3F dark; `on_accent` is
   white in both themes). Its jobs: primary button, active tool/nav/tab, progress
   fill, focus. No purple/indigo/violet, no emerald fallback, no orange/terracotta, no
   second chrome accent. Highlighter/pen colours are *user content*, never UI
   decoration. `theme::tests::accent_is_red_not_purple_or_green` guards the hue.
3. **Contrast floor.** Every text/background pair used by the UI meets WCAG AA
   (4.5:1 normal text, 3:1 large text and essential icons), verified in
   `theme::tests::text_tokens_meet_wcag_aa`. `faint` is for disabled states only.
   Chrome tokens stay neutral gray (R/G/B spread ≤ 2) in both themes
   (`chrome_stays_neutral_gray`), and `surface` vs `desk` must remain visibly separate
   (`chrome_planes_separate_from_the_desk`).
4. **Radii** only `2` (page marks and thin progress bars), `4` (buttons, inputs, menu
   hover, rail/toolbar buttons, segmented, cards, panels, toasts), `6` (popovers, note
   editor, update modal). No pills/capsules for containers or buttons. Switches are
   the only round track.
5. **Spacing** from the scale 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 28, 32, 36,
   40. No ad-hoc "just push it 7 px" values.
6. **Elevation is earned.** Shadows only on floating surfaces (menus, popovers,
   selection bar, toast, note editor) and material objects (page sheets, book covers).
   Bars, rail, drawer, sidebar, settings panels and library grid cells are flat,
   separated by tone and 1 px hairlines.
7. **One loud moment per view.** Library/Settings: one 24 px semibold sans screen
   title, then quiet chrome. Viewer: the document is the loud element; the chrome
   stays thin (48 px top bar, 48 px rail, 32 px status bar).
8. **Real typefaces with jobs.** Bundled Source Sans 3 (`assets/fonts/`, OFL, loaded
   with `include_bytes!`): `fonts::ui` = Regular for controls/body/captions;
   `fonts::ui_medium` = SemiBold for buttons, labels, screen titles, book/card titles,
   drawer and modal headings; `fonts::ui_bold` = Bold for the lowercase `jpdf`
   wordmark; `fonts::mono` = Consolas (from `%WINDIR%\Fonts` when present, bundled
   monospace fallback) for keyboard shortcut hints only. No serif or italic face is
   shipped; no Inter, Geist, Space Grotesk, Instrument Serif, no all-caps tracked
   labels, no mono body copy. Keep `system_font_fallback: false` and never enable
   eframe's `system_fonts` feature.
9. **Sentence case copy.** Terse, concrete, no exclamation marks, no emoji, no
   marketing ("effortless", "seamless", "unlock", "supercharge"), no em-dash cadence,
   no invented stats. Numbers and units are concrete ("Page 4 of 586", "256 MB").
   Buttons are verb phrases. Ellipsis (…) on actions that open something.
10. **State comes from the ramp.** Rest, hover (`hover` wash), pressed (`pressed`),
    active (`accent_soft` + `accent_soft_border` + `accent_text`, plus a second
    non-colour cue such as the rail's 2 px edge bar or the nav bar), disabled
    (`faint`). Never invent per-component hover/active colours. Focus ring/accent is
    reserved for keyboard-focused text fields and the app's accent jobs.
11. **Accessibility & input hygiene.** Every icon-only control has a tooltip naming
    it (and its shortcut where one exists). No emoji as icons. No meaning carried by
    colour alone. No hover-revealed control may be *conditionally registered*: if a
    hover-revealed button overlaps the hover area (drawer row delete, library card
    delete), register its `ui.interact`/response every frame and only gate the
    *painting* on hover/focus, otherwise egui's hit-test makes the parent lose hover
    and the button flickers/vanishes. Never let a popover/overlay click fall through
    to the document (see `popover_block`/`blocked` in `viewer.rs`/`app.rs`).
12. **Motion is functional.** 100 ms ease only; no entrance animations, bounce,
    elastic, parallax, pulsing status dots. The only intentional animation is the
    amber focus pulse when jumping to a mark from the drawer.

### Banned list (ship nothing from here)

- Purple/indigo/violet gradients, gradient text, neon-on-dark glow, coloured
  box-shadow, glassmorphism/blur, decorative orbs/mesh backgrounds, sparkles glyph.
- Emoji anywhere. Icon tiles stacked above headings. Three identical feature cards.
  Stat rows. 01/02/03 step kickers. Eyebrow pills above titles. Oversized italic
  serif headline words.
- Warm cream / beige / stone desks, terracotta accents, Georgia or any editorial
  serif, the "warm paper" reflex palette, emerald accent.
- `rounded-2xl` everything, nested cards, coloured left/top border stripes as
  decoration, 1 px border + wide soft shadow on ordinary content.
- Placeholder fonts, OS-fallback-only typography, lazy loading masks, generic
  "effortless PDF reading" copy, generic book pictograms for the app icon.
- New dependencies, eframe/egui features, fonts or colours added without updating
  `theme.rs`, the tests and `docs/UI_DESIGN.md`.

## Where things live

| File | Responsibility |
| --- | --- |
| `src/theme.rs` | `Palette` tokens, `metrics::*`, `fonts::*` (bundled Source Sans 3 + Consolas hints), `install_fonts`, egui `Visuals` + style, WCAG helpers and design-system tests. |
| `src/widgets.rs` | Standard components: `button`, `icon_button`, `rail_button`, `toolbar_button`, `segmented`, `switch`, `swatch_dot`, `menu_item`, `popover_frame`, `paint_truncated`, `paint_clamped`, width helpers. |
| `src/icons.rs` | 24-unit vector icons painted with egui shapes. Add new icons here (update `Icon::COUNT`). |
| `src/app.rs` | Shell: home sidebar + library + settings pages (including Updates); viewer top bar/menus, rail, marks drawer, status bar + reading ribbon; update modal and check/download state machine; shortcuts; persistence glue; toast. |
| `src/viewer.rs` | Stage painting, layout/anchor math, scroll engine, texture/text caches, selection, markup tools, note popover, selection bar, scrollbars. |
| `src/covers.rs` | One background worker that renders first-page cover bitmaps for the library. |
| `src/icon.rs` | Procedural app icon (rounded tile + red geometric J + baseline) in two colour variants: dark (charcoal tile, white baseline) and light (inverted: white tile, hairline ring, charcoal baseline; same red J). Feeds the theme-matched in-app wordmark textures, the runtime window/taskbar icon (follows the theme), `assets/jpdf.ico` (dark variant), the exe resource and the installer. |
| `src/shell.rs` | Windows shell hand-off: opens `ms-settings:defaultapps?registeredAppUser=jpdf` via `ShellExecuteW` (no window, no console flash). `REGISTERED_APP_NAME` must match the installer's `RegisteredApplications` value name. |
| `src/update.rs` | Update rules: GitHub release parsing, strict `vMAJOR.MINOR.PATCH` comparison, bundled release notes, `updates.json` state, verified download + staging, PowerShell updater script + hidden launch. |
| `src/http.rs` + `src/sha256.rs` | WinHTTP FFI client (TLS, system proxy, redirects, 64 KiB streaming) and a dependency-free SHA-256 for asset digest checks. Other OSes get a clear error. |
| `src/engine/` | Worker pool, generation-aware job queue, hayro wrapper, compact text layer. |
| `src/model.rs`, `src/storage.rs` | Marks, rotations, zoom/layout types, SQLite schema/API. |
| `build.rs` + `assets/jpdf.ico` + `examples/gen_icon.rs` | Build-time Windows resources (icon + version info via build-only `winresource`); `cargo run --release --example gen_icon` regenerates the multi-size `.ico` from `src/icon.rs`. |
| `assets/fonts/` | Bundled Source Sans 3 Regular / SemiBold / Bold (OFL, licence in `OFL.txt`) embedded into `jpdf.exe` by `theme::install_fonts`. |
| `installer/jpdf.iss` + `installer/build.ps1` | Inno Setup 6 per-user installer (PDF handler registration, uninstaller, default-app prompt) and one-command build to `dist/jpdf-setup-<version>.exe`. |
| `RELEASE_NOTES.md` | Notes for the upcoming release; bundled into `jpdf.exe` (offline release notes) and published as the GitHub release body. |
| `scripts/prepare_release.py` + `tests/test_release.py` | Release prep (patch auto-bump, Cargo.toml version, generated notes if unchanged) and its Python unit tests. |
| `.github/workflows/release.yml` | Push to `release` (or manual dispatch): tests, prepares version/notes, builds `jpdf.exe` + installer, tags, syncs `master`, publishes GitHub release assets. |

### Layout metrics (`theme::metrics`)

`TOPBAR_HEIGHT 48`, `STATUSBAR_HEIGHT 32`, `RAIL_WIDTH 48`, `DRAWER_WIDTH 296`,
`SIDEBAR_WIDTH 204`. Stage: `PAGE_PAD 20`, `PAGE_GAP 12`, `SCROLLBAR_GUTTER 14`
(viewer). Library grid: side margin `clamp((avail-980)/2, 28, 160)`, min card 168,
max 5 columns, cards grow to 214 px when there are fewer books, 3:4 paper cards with
aspect-fit rendered covers; settings column max 680 px, row height 60 px.

### Component recipes

- **Buttons:** `widgets::button` kinds `Primary` (signal red + white label, one
  accent action per view; e.g. Save, empty-library Open PDF), `Secondary` (surface +
  hairline; e.g. Reset to defaults), `Ghost` (Copy, tertiary), `Danger` (Delete
  note). The sidebar's "Open PDF…" button is the custom `open_pdf_button` (4 px
  radius) with its `Ctrl O` hint in Consolas.
- **Wordmark:** the app icon tile (24 px sidebar / 20 px top bar / 44 px empty
  state) + lowercase `jpdf` in `fonts::ui_bold` (22 / 20 px), painted by
  `paint_wordmark` in `app.rs`. The tile is the dark variant in dark mode and the
  inverted light variant (white tile, charcoal baseline, red J) in light mode; the
  runtime window/taskbar icon follows the theme too.
- **Top bar:** custom-painted absolute layout so the wordmark/title, centred page
  navigator and right cluster (Undo / Redo · `− 100% +` · Marks when the book has
  marks) stay aligned at 840 px width. Book title is `ui_medium` 14 px, truncated.
  Page number is an inline `TextEdit` that selects the current number on open;
  Enter or blur commits, Esc cancels. There is no View menu; the zoom menu is an
  `egui::Popup` (`popover_frame`, `menu_item`, `menu_divider`) containing Fit
  width / Fit height / Actual size / Zoom in / Zoom out / Full screen (`F11`).
  The Marks button is omitted until at least one annotation (or bookmark) exists.
- **Tool rail:** 36 px `rail_button`s (Select V, Note N, Marker P), hairline,
  Bookmark button (click toggles current page, drag onto a page bookmarks it),
  hairline, then 26 px `swatch_dot`s for the active annotation tool only (4 note,
  4 marker).
- **Marks drawer:** header "Marks" + close only; By mark / By page segmented
  toggle bound to `Settings.group_marks_by` (default By mark). By mark groups:
  Bookmarks, Notes, Highlights, Drawings (sorted by page within a group); By page
  groups under `Page N`. Rows show the mark-type icon (Bookmark / StickyNote /
  Highlighter / PenLine), type label (ui_medium) and 2-line clamped snippet;
  delete revealed on hover/focus. Reading-ribbon bookmark markers use the
  bookmark icon on a small surface disc, not a plain dash.
- **Selection bar:** floating `popover_frame` above a finished Select-tool selection
  with 5 highlight dots + Copy; hidden while dragging, whitespace-only, or editing a
  note. Clicking a dot commits a highlight directly.
- **Sticky note cards:** paper-toned cards drawn on the page (pal.pin_ink text;
  collapsed width 190 px, 3 clamped lines; hover or pinned expands to 280 px with
  a header of Minimize / Edit / Delete icon buttons and full text, capped height
  and inner wheel scroll when long). Hovering only slightly deepens tint/border;
  click pins open until minimized; drag moves the card anywhere including across
  pages. Right-click erase and undo/redo treat a card as a mark.
- **Mark actions bar:** clicking a highlight or marker stroke shows a floating
  `popover_frame` with Edit and Delete; Edit swaps to that mark's colour dots.
  Hover highlight is a minimal brighten/bolden of the mark colour itself (no
  halo); right-click hold shows the `danger_page` red halo and erases marks under
  the pointer as one undo step.
- **Note popover:** 6 px surface frame, 12 px padding, header + close, 4 note colour
  dots, focused multiline text area, Delete (left) + Save primary (right).
- **Library cards:** 3:4 paper (`pal.paper`), 4 px radius, hairline, tight 3-step
  shadow that deepens on hover, semibold sans title (`ui_medium` 14 px, 2 lines max,
  word wrap), concrete meta line (`ui` 11.5 px; "Page 4 of 586" / "N pages" /
  "File missing"), and a thin accent progress bar under the meta line once a book
  has been read past page 1. Missing covers show "File not found" in `danger` and
  are not clickable. Remove button appears top-right on hover.
- **Settings page:** flat panels (radius 4, hairline, no shadow), 60 px rows
  with title + caption and a right-aligned control (`switch`, `segmented`,
  `cache_slider`). Group labels are sentence-case muted ui_medium, not all-caps.
  Groups: Reading (two switches, Default zoom, Default layout), Marks (Group marks
  by: By mark default / By page; Multiple bookmarks switch default off),
  Appearance (Theme),
  Memory (Page cache), Windows (Default PDF app → "Set as default…"), and Updates
  ("Check for updates" / "Version X · checks GitHub at launch and from here." /
  secondary button "Check for updates", switching to a disabled "Checking…" while
  a check is in flight). Update UI lives in Settings only — do not add another
  check button to the library or sidebar.
- **Update modal:** `egui::Modal` (backdrop `pal.scrim`), surface frame with 1 px
  hairline, 6 px radius, 24 px margin, popover shadow, 560 px wide. `ui_medium`
  22 px title + 30 px close X (all states except Downloading, which is not
  closable); muted 12.5 px subtitle; 280 px notes well (`input_bg`, hairline_soft,
  radius 4, 12 px padding, vertical ScrollArea); muted info line; footer buttons
  right-aligned (Primary "Download & restart" / "Continue" / "Done"; Ghost "Not now"
  beside Download & restart). Downloading shows the semibold title, ui_medium 13 px
  progress text (`0.0 / 7.5 MB · 0.0 MB/s`, 1_000_000-byte MB), a 6 px hairline
  track with accent fill (radius 3, no animation), and "jpdf will restart when the
  download finishes.". Titles: "Update available", "Updating jpdf", "You're up to
  date", "Welcome to jpdf" / "jpdf updated" (first launch of a version),
  "Couldn't update jpdf" (errors). Subtitles: `jpdf {tag} · Installed v{version}`
  (update) or `What's new in jpdf {version}` (notes). Do not add spinners, glows,
  gradients or entrance animations to the modal.

### Layout behaviour rules (viewer)

- Current page while scrolling in Scroll layout = the page whose centre is nearest
  the viewport's vertical centre. Do not go back to "first partially visible page".
- On stage resize (window resize, drawer/rail toggle), re-anchor the page point at the
  old stage's top-left **only if that point was actually inside the page**; if it was
  in the desk padding (normal in Paged mode), leave scroll untouched.
- The page sheet is white paper in both themes with a 1 px `page_border` hairline and
  a layered soft shadow (6 steps). Do not reintroduce blur/glow.
- Textures are requested by exact pixel size and deduplicated; zoom re-renders after
  140 ms. Keep this behaviour.

## Performance & memory invariants

Previous memory work is load-bearing; keep it intact:

- Windows builds wgpu with only `dx12, parking_lot`; eframe's default features stay
  off; `system_font_fallback: false`. Source Sans 3 (Regular / SemiBold / Bold) is
  bundled via `include_bytes!` from `assets/fonts/`; Consolas for shortcut hints is
  loaded from `%WINDIR%\Fonts` when present. Bundled egui fonts remain the fallback.
  Release profile: LTO, strip, panic=abort.
- `engine::RenderManager`: generation-aware `JobQueue` (`set_generation` clears stale
  jobs); `open_document`/`close_document` bump the generation; workers drop the parsed
  `Pdf` and hayro caches on close/switch. Never hold parsed documents beyond the
  active book. The viewer reports its desired visible render keys and text pages
  every frame; `retain_desired` drops queued (not in-flight) render/text jobs outside
  those sets so rapid page skipping can't build a stale render backlog (cancelled
  text pages are removed from `text_requested` so they re-request when revisited).
  Render results for pages no longer desired are dropped before GPU upload. Text
  extraction is requested only for on-screen pages while the Select tool is active
  and always queues behind page renders. Idle workers that already parsed the
  document are preferred over cold workers (which would have to re-parse the PDF).
- `TextPage` stores packed text + fixed 32-byte `TextGlyph`s; `MAX_CACHED_TEXT_PAGES
  = 64` in the viewer; a 5,700-glyph page ≈ 184 KB. Keep `memory_bytes()` tiny.
- Viewer texture cache is LRU and must respect the configured page-cache budget
  (minimum 16 MB, default 256 MB, 64 MB–2 GB in Settings); `best_preview` picks the
  nearest cached bitmap while zooming; layout cost for a 2,000-page book must stay
  within its test budget.
- `covers.rs` renders 320 px-wide first-page bitmaps on one dedicated background
  thread with a fresh `RenderCache` per book (dropped after the page renders); failed
  or missing books are never retried in a loop. Covers stay in `cover_textures` until
  the book is removed from the library. The cover worker pauses while a document is
  open (and new covers are only queued when no viewer is active) so background cover
  reads never compete with page rendering.
- Release binary budget: keep `jpdf.exe` around 17.1 MB (16.4 MB + ~0.7 MB for the
  three bundled Source Sans 3 faces), `jpdf-cli` around 6.2 MB. Do not add runtime
  dependencies, eframe/egui features, fonts or colours without a measured reason.
  The updater uses only system WinHTTP + an in-tree SHA-256 (no HTTP/TLS crates).
  `winresource` is a Windows-only **build** dependency (never linked into the app);
  `build.rs` must keep degrading to a warning if the Windows SDK resource compiler
  is unavailable.
  Current measured footprint: library (9 books with covers) ~227 MB WS / 428 MB
  private; Analysis at open ~232/432; Mechanics ~260/460 at open, ~291/489 after
  browsing. The bare eframe+wgpu window floor is ~215–244 MB WS, so this is near the
  stack minimum.

## Windows installer & shell integration

The installer is part of the product; keep it in sync with the app.

- **Shape:** `installer/jpdf.iss` (Inno Setup 6.3+) + `installer/build.ps1`.
  `.\installer\build.ps1` regenerates `assets/jpdf.ico`, builds `jpdf.exe`, reads
  the version from `Cargo.toml` and compiles `dist\jpdf-setup-<version>.exe`
  (`dist/` is git-ignored). ISCC compiles into a scratch folder outside the repo
  and the result is copied into `dist\`: antivirus/workspace filters can lock a
  freshly written setup exe inside the repo and make Inno's resource-update step
  fail with `EndUpdateResource failed (110)`. The script retries briefly too.
- **Per-user only by design:** `PrivilegesRequired=lowest`, `DefaultDirName={autopf}\jpdf`
  resolves to `%LOCALAPPDATA%\Programs\jpdf`; no HKLM, no admin/UAC; HKCU registry
  writes only. AppId `{B6F1D0E2-7A4C-4E39-9C58-3D2A6F8B1E47}` is permanent — changing
  it breaks upgrades/uninstall of existing installs. Start Menu shortcut in
  `{userprograms}\jpdf.lnk`; Desktop shortcut task is unchecked by default.
- **PDF registration (HKCU, all `uninsdelete*`):** ProgID `jpdf.pdf`
  (`DefaultIcon` = `{app}\jpdf.exe,0`, `shell\open\command` = `"{app}\jpdf.exe" "%1"`),
  `.pdf\OpenWithProgids\jpdf.pdf`, `Software\Classes\Applications\jpdf.exe`
  (FriendlyAppName, DefaultIcon, shell open, SupportedTypes `.pdf`), and
  `Software\jpdf\Capabilities` (ApplicationName/Description/Icon, FileAssociations
  `.pdf = jpdf.pdf`, MIMEAssociations) referenced from
  `Software\RegisteredApplications\jpdf`. **Never write `UserChoice`** (hash-protected
  and hostile to hand-editing) and never overwrite the user's current default.
- **Default-app flow:** Windows can't be told silently to switch defaults. The
  Finish page lists two `[Run]` postinstall entries: checked "Set jpdf as the default
  PDF app (opens Windows Default apps)" → `jpdf.exe --default-apps`, and unchecked
  "Launch jpdf". `--default-apps` (handled before any window in `src/main.rs`) calls
  `shell::open_default_apps()`, which ShellExecuteWs
  `ms-settings:defaultapps?registeredAppUser=jpdf` (the value name under
  `RegisteredApplications` must stay `jpdf` == `shell::REGISTERED_APP_NAME`). On
  Win11 this lands on Apps → Default apps → jpdf with the `.pdf` row (icon included).
  The in-app Settings → Windows → "Set as default…" button opens the same page.
- **Uninstall:** Inno removes files, unins000.*, shortcut, registry keys and the
  Apps & Features entry (`UninstallDisplayIcon={app}\jpdf.exe`). `[Code]
  CurUninstallStepChanged` shows a Yes/No prompt (default **No**) offering to also
  delete `%APPDATA%\jpdf`; silent uninstalls (`UninstallSilent`) skip the prompt and
  always keep reading data. Never make data deletion the default.
- **Icon pipeline:** edit `src/icon.rs`, run `cargo run --release --example gen_icon`
  (writes `assets/jpdf.ico`: DIB entries 16–128 px + PNG 256 px), commit the `.ico`,
  rebuild release (build.rs embeds icon + version fields) and rebuild the installer
  (`SetupIconFile` + exe `DefaultIcon`). All consumers share the one black-tile /
  red-J geometry.
- **Verification when touched:** `.\installer\build.ps1`; silent install
  (`jpdf-setup-*.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART`); check
  `%LOCALAPPDATA%\Programs\jpdf\jpdf.exe` version info + embedded icon, Start Menu
  shortcut, every HKCU registry value above, the Uninstall entry (DisplayName jpdf,
  DisplayVersion, Publisher, DisplayIcon, UninstallString, QuietUninstallString);
  launch the installed app with a throw-away `JPDF_DATA_DIR`; verify
  `jpdf.exe --default-apps` / the in-app button opens Settings → Default apps → jpdf;
  uninstall and confirm app/shortcut/registry gone and `%APPDATA%\jpdf` kept.
  Automated tests must never launch the app against the real `%APPDATA%\jpdf`.

## Updates & releases

Update checks and the in-place self-updater mirror EtherDrop (`../EtherDrop`).
Keep the behaviour contract intact:

- **Repository & versioning:** releases come from public GitHub repo
  `JaafarTanoukhi/jpdf` (`update::GITHUB_REPOSITORY`), asset name `jpdf.exe`
  (`update::RELEASE_ASSET`), version rules `vMAJOR.MINOR.PATCH` only (numeric
  compare, no pre-release strings; invalid tags are an error). Never downgrade:
  an update installs only when the latest tag is greater than `APP_VERSION`
  (`CARGO_PKG_VERSION`). A newer release without the `jpdf.exe` asset is an
  error ("The latest release does not contain jpdf.exe yet."). HTTP 404 from the
  releases API means "no releases yet" (no update, not an error). First release
  is v0.1.0; normal releases auto-increment the patch.
- **Check flow (EtherDrop parity):** automatic check 500 ms after launch (quiet
  when offline, up to date, or 404). Manual check only from Settings → Updates
  ("Check for updates", disabled "Checking…" while busy); there is no button on
  the library or sidebar. While a check is busy or the dialog is open, timers /
  offers retry after 1 s. Manual check with no newer release opens "You're up to
  date" with the latest release's notes if its tag equals the current version,
  otherwise with the bundled notes. Automatic check failures are silent; manual
  check errors and all download errors open "Couldn't update jpdf" with the
  message and a Done button. All checks after the user approves only:
  downloading starts exclusively from the "Download & restart" button.
- **Release notes state:** first launch of each installed version (no
  `seen_version` or a different one) shows the bundled `RELEASE_NOTES.md` 300 ms
  after launch as "Welcome to jpdf" (first time) or "jpdf updated". Closing
  `WhatsNew` or `UpToDate` saves `seen_version = APP_VERSION` to
  `updates.json` in `storage::data_dir()` (`%APPDATA%\jpdf\updates.json`;
  honors `JPDF_DATA_DIR`). Notes are bundled via `include_str!`, so they work
  offline. Update modals defer while another update dialog is open.
- **Download & verification:** stream the asset in 64 KiB blocks to a hidden
  `.jpdf-update-<pid>-<nanos>` staging folder next to the running `jpdf.exe`
  (the per-user install folder is writable), reporting progress at most every
  0.25 s (`{done:.1} / {total:.1} MB · {speed:.1} MB/s`, MB = 1,000,000 bytes;
  first event 0 / total / 0). Require 2xx status (checked before the body is
  read), exact nonzero byte count equal to the asset size, a matching
  `sha256:<hex>` when GitHub supplies `digest`, and an `MZ` header. Remove the
  staging folder on any failure; the running exe must never be touched until
  verification succeeds and the user approves.
- **Self-update:** after a verified download write `update.ps1` (UTF-8 with BOM
  for PowerShell 5.1) into staging and launch `powershell.exe -NoProfile
  -ExecutionPolicy Bypass -WindowStyle Hidden -File <script>` with
  `CREATE_NO_WINDOW`, then close jpdf (`ViewportCommand::Close`) so the script can
  proceed. Script contract (mirrors EtherDrop): wait for the app PID, retry
  `Move-Item target → staging\previous.exe` up to 60 × 500 ms, move the download
  into `jpdf.exe`, update `DisplayVersion` on the installer's HKCU uninstall key
  if present, start the new exe; on any error restore the backup, keep it and
  mention its path when restoration fails, show a MessageBox titled "jpdf update
  failed", restart the restored exe; cleanup staging in `finally` when safe. Paths
  are PowerShell single-quote escaped (`'` doubled). The updater must remain a
  transient script, not a separately installed executable.
- **Networking without new crates:** `src/http.rs` calls system WinHTTP
  (`winhttp.dll`) via FFI for HTTPS, TLS, system proxy and automatic redirects
  (GitHub asset downloads redirect to another host); `User-Agent: jpdf/<ver>`,
  `Accept: application/vnd.github+json` on the API request; 15 s API timeout,
  30 s download timeout. `src/sha256.rs` is a small in-tree SHA-256 (standard
  test vectors). Do not add reqwest/ureq/rustls/sha2 crates; non-Windows builds
  return "Updates are only supported on Windows.".
- **Testing hook:** `JPDF_UPDATE_API_URL` overrides only the latest-release API
  URL (used by local mock servers for visual/E2E checks). Never remove the
  default derived from `GITHUB_REPOSITORY`, and never leave a real install/test
  flow pointing at a fake repository. Never publish tags/releases or push to
  the GitHub remote unless the user explicitly asks.
- **UI:** Settings → Updates row and the update modal are specified in the
  component recipes and `docs/UI_DESIGN.md`. The modal uses `egui::Modal` with
  `pal.scrim`; keep the app stage blocked (full-window `blocked` rect) while a
  modal is open so raw pointer handling in the viewer cannot select or draw
  through it, and skip viewer shortcuts while it is open (Esc closes closable
  dialogs only). The Downloading state is not closable.
- **Release pipeline:** `.github/workflows/release.yml` triggers on pushes to the
  `release` branch and manual dispatch. It runs `cargo test` and the Python
  release tests, runs `scripts/prepare_release.py` (auto patch bump relative to
  the newest `vX.Y.Z` tag unless `Cargo.toml` was raised for a minor/major;
  writes the version into `[package]`; regenerates `RELEASE_NOTES.md` from commit
  titles only when the file is unchanged since the previous tag), verifies
  `Cargo.toml` via `cargo metadata`, ensures Inno Setup 6, runs
  `installer/build.ps1`, copies `target\release\jpdf.exe` to `dist\jpdf.exe`,
  commits `Cargo.toml`/`Cargo.lock`/`RELEASE_NOTES.md` as `chore: release vX` when
  needed, tags `vX`, merges `release` into `master`, pushes release + master + tag
  atomically, and publishes the GitHub release (latest) with `jpdf.exe` and
  `jpdf-setup-X.exe`. Keep `master` ahead of or equal to `release`; work on
  `master`, push it first, then fast-forward `release`; never force-push or
  rewrite a published tag. Edit `RELEASE_NOTES.md` for deliberate notes (keep its
  "What's new in jpdf vX.Y.Z" heading consistent with the release version) or
  leave it unchanged to let the workflow generate notes from commit titles.
  `tests/test_release.py` must stay green. Local test updates use
  `cargo test`, Python tests, `installer/build.ps1`, and mock update servers.

### GitHub remote, pushing & publishing

- **Remote & auth:** `origin` is `https://github.com/JaafarTanoukhi/jpdf.git` —
  public repo, default branch `master`, Actions enabled (default workflow
  permissions `read`; `release.yml` declares `permissions: contents: write` and
  publishes with the runner's `gh`). HTTPS pushes authenticate through Git
  Credential Manager's stored GitHub login; set
  `$env:GCM_INTERACTIVE = 'never'` in scripts. `gh` is not installed locally, so
  query GitHub through the REST API. To get the stored token without printing
  it, run `"protocol=https`nhost=github.com`n`n" | git credential fill` with
  `GCM_INTERACTIVE=never`; its `password=` line is the token (`username=` is the
  account). Send `Authorization: Bearer <token>`,
  `Accept: application/vnd.github+json`, `User-Agent: jpdf-release`. Never echo
  the credential/token or write it to a file.
- **Publish only when asked:** never push, dispatch, tag or publish unless the
  user explicitly asks; committing locally triggers nothing. To release from a
  clean, green `master` (ahead of or equal to `release`): `git push origin
  master`, then fast-forward the remote `release` branch without switching
  local branches: `git push origin master:refs/heads/release`. Pushing `master`
  alone never triggers a release; pushing `release` does. Never
  `--force`/`--force-with-lease`; if rejected because `release` is ahead,
  reconcile `master` first. Manual dispatch:
  `POST /repos/JaafarTanoukhi/jpdf/actions/workflows/release.yml/dispatches`
  with `{"ref":"release"}`.
- **Watch the run:** `release.yml` runs on `windows-latest` (concurrency group
  `jpdf-release`, `cancel-in-progress: false`). Wait ~4 s after pushing
  `release`, then `GET /repos/JaafarTanoukhi/jpdf/actions/runs?per_page=5`, pick
  the run with `name == "Release jpdf"` and `head_branch == "release"`, and
  poll `GET .../actions/runs/{id}` about every 10 s until `status ==
  "completed"`; check `GET .../actions/runs/{id}/jobs` for step results. Expect
  ~12 min, with "Build jpdf.exe and installer" as the long step. Steps: Test
  app and release versioning (`cargo test` + Python tests) → Prepare version
  and release notes (`scripts/prepare_release.py`: patch bump relative to the
  newest tag unless `Cargo.toml` was raised; regenerates notes from non-release
  commit titles only if `RELEASE_NOTES.md` is unchanged since the previous tag)
  → Verify prepared version (`cargo metadata`) → Ensure Inno Setup 6 is
  available (choco fallback) → Build jpdf.exe and installer
  (`installer/build.ps1`, copy to `dist\jpdf.exe`) → Commit, tag, and sync
  master (commit `Cargo.toml`/`Cargo.lock`/`RELEASE_NOTES.md` as
  `chore: release vX` only when changed, tag `vX`, fetch `origin/master`, merge
  `release` into it, `git push --atomic origin release master vX`) → Publish
  release (`gh release create vX dist\jpdf.exe dist\jpdf-setup-X.exe
  --verify-tag --title "jpdf vX" --notes-file RELEASE_NOTES.md --latest`). Any
  test, build, merge or push failure stops the run before publishing; never
  report a release until the run is `completed`/`success`.
- **Verify & sync after publishing:** `GET /releases/latest` must return the new
  `vX` tag with `draft: false`, `prerelease: false`, title `jpdf vX`, the notes
  body, and both assets (`jpdf.exe`, `jpdf-setup-X.exe`) with sizes and
  `sha256:` digests; `git ls-remote origin` must list `master`, `release` and
  `refs/tags/vX`. Fetch `origin` and fast-forward local `master` to
  `origin/master` if the workflow created a release commit (none is created
  when the version and notes were already prepared). Optionally confirm live:
  a temp-data manual Settings → Updates check opens "You're up to date" with
  the published notes, and a temp-copy self-update downloads the published
  asset URL and verifies its digest. Never point test downloads at the real
  `%APPDATA%\jpdf` or installed app; clean up temp data/staging/installs.
- **History:** v0.1.0 (2026-12-19) is the first published release — run
  50455118367 succeeded; `master`, `release` and tag `v0.1.0` are at `5d80ce8`
  with no release commit; assets `jpdf.exe` (17,211,392 bytes,
  `sha256:08b8d8898f2eac54c1e85b44326df6a6aa0e39b1fd19fd4fad1a7da4b4d7f593`)
  and `jpdf-setup-0.1.0.exe` (7.55 MB). Since `v0.1.0` is tagged, the next
  `release` push publishes `v0.1.1` unless `Cargo.toml` is raised for a
  minor/major bump. Pull the release commit before making the next change.

## How to add or change a feature (checklist)

1. **Name the job.** Who uses it, how often? Frequent → top bar, rail, status bar.
   Occasional → popover from the zoom/Marks area or the card/selection bars. Rare → Settings page or an
   inline row. Prefer progressive disclosure over adding a 17th visible button.
2. **Reuse tokens and components;** if you need a new token, add it to both palettes,
   document it here and in `docs/UI_DESIGN.md`, and extend `theme::tests`.
3. **Copy check:** sentence case, verb phrase, concrete. No banned phrases.
4. **Interaction check:** tooltips on icon-only controls; disabled = `faint`;
   hover-revealed overlapping controls stay registered (rule 11); popovers never leak
   clicks to the page; keyboard path exists for anything frequent.
5. **Behaviour check:** persistence (page, view, marks, settings) still round-trips
   through `Storage`; feature parity list above still holds.
6. **Guard it:** add/extend a mechanical test when the rule can be checked (contrast,
   layout cost, cache bounds, behaviour). Add/adjust perf guards if the hot path
   changed.
7. **Verify:** `cargo check --all-targets` (0 warnings), `cargo test`, release build,
   then run the app and inspect both themes at 1560×1000 and at minimum 840×560
   logical: library (empty/many/missing), settings, viewer (scroll & pages), drawer,
   note popover, selection bar, menus.

If a shortcut is documented in README, it must be implemented in
`JpdfApp::handle_shortcuts` (tool keys V/N/P, `Ctrl`+`Z`/`Ctrl`+`Y` undo/redo, `Ctrl`+`O`, `Ctrl`+`C`,
`Ctrl`+`0`, `Ctrl`+`+`/`-`, arrows, PageUp/PageDown, Home/End, F11, Esc).
