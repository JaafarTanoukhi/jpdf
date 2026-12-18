# jpdf — UI research & design system

This document records the research behind jpdf's visual identity and the rules of
the design system. It is the reference for `AGENTS.md`. Read both before changing
any UI.

---

## 1. Research: why AI-generated UIs look AI-generated

### 1.1 The mechanism

Across the 2026 "design slop" literature the cause is consistently described the
same way: when a model fills in taste decisions nobody made, it returns the
**statistical median of its training data** (Signs of AI Design; Adrian Krebs,
*Scoring Show HN submissions for AI design patterns*, Apr 2026; 925Studios,
*AI Slop Fonts and Gradients*, Jun 2026; Solo Design Studio, *AI design slop:
the tells*, Jun 2026).

Four compounding forces (Signs of AI Design, "Why models converge"):

1. **Statistical averaging** — unspecified decisions collapse to the most common
   pattern in the corpus.
2. **Toolchain defaults** — a narrow web stack (Tailwind, shadcn/ui, Lucide,
   Framer Motion) supplies the defaults that generators emit verbatim.
3. **Preference tuning** — models are tuned toward flattering, smooth, centered,
   saturated output; it removes the boring regions that real work contains.
4. **Feedback loop** — generated sites get indexed, become training data, and
   concentrate the bias further.

Krebs scored 1,590 Show HN pages with deterministic checks for 16 AI patterns:
**22 % scored high (4+ patterns), 32 % medium** — and the median pattern list is
short enough to memorise (below). Impeccable ships a 69-pattern catalog;
TailThemes measured seven independently generated themes and found the *same
five failures in the same order* (scores clustered at 6.5/10).

### 1.2 The taxonomy of tells (what to never ship)

From Krebs, Signs of AI Design (Parts I & VII), Impeccable, Hallmark, 925Studios
and TailThemes:

**Typography**
- Inter / Geist / Space Grotesk / Instrument Serif used unchosen, everywhere.
- One family, one weight, flat hierarchy, tiny tracked all-caps section labels.
- Huge italic serif hero headline or a single italic serif "accent word".
- Monospace body copy as decoration.

**Color**
- Purple → indigo gradients, gradient text, neon-on-dark glow, colored box-shadows.
- Cream/beige "tasteful" palette as a reflex (post-purple migration), then emerald
  as the "when purple is banned" fallback.
- Low-contrast body text on dark backgrounds; timid evenly-weighted palettes.
- Two accents that are the same hue nudged a few degrees (TailThemes: <20° apart
  is one colour pretending to be two).

**Layout**
- Centered hero: eyebrow pill/badge → oversized headline → subtitle → two CTAs.
- Three identical feature cards, each with an icon tile awkwardly stacked above
  a heading; bento grids as the "safe alternative"; numbered 01/02/03 kickers.
- `rounded-2xl` on everything; ghost cards (1 px border **and** wide soft shadow);
  cards inside cards; thick colored left/top borders on ordinary cards;
  glassmorphism with nothing to see through.
- Uniform density: every band the same weight, generous whitespace everywhere,
  no rhythm (TailThemes failure #5: "nothing is loud, so nothing is quiet").

**Icons & motion**
- Emoji in place of icons; Lucide's five default picks (Sparkles, Zap, Shield…);
  the sparkle glyph on anything that is not AI (NN/g's icon study: users do not
  even read ✨ as "AI"; it is just herd adoption).
- The same fade-up on everything, bounce/elastic easing, motion with no purpose.

**Copy**
- Title Case Everywhere, em-dash density, "not just X, it's Y" cadence, emoji
  bullets, weightless superlatives ("effortless", "seamless", "supercharge",
  "unlock"), invented stats and testimonials, "In today's fast-paced world".

**Quality floor**
- Missing alt text, focus issues, keyboard traps, contrast failures.
  Aljedaani et al. 2026 (*Generated Inaccessible*): AI-generated interfaces met
  only **29 % of WCAG criteria** (contrast 26.8 %, use of colour 19.2 %);
  39 % of AI violations needed a major redesign. Saha & Mittal 2026:
  missing labels, bad ARIA, broken focus and keyboard navigation propagate
  through generated component libraries.

### 1.3 What research says about the root cause in models

- **Choudhary 2026** (*Generative AI and the Homogenization of Brand Identity*):
  the **Convergence Hypothesis** — AI brand outputs look alike across unrelated
  products (warm cream, earth tones, sans-serif, short taglines) because the model
  "produces the average visuals of the brands it has already seen"; it mimics the
  surface of authenticity without the substance.
- **Kamnerddee et al. 2024** (*AI-Driven Design Thinking*, InCIT): AI prototypes
  were creative and efficient but lacked the nuanced understanding required for
  human-centred design; SUS lower than human prototypes.
- **Li et al. 2025** (*LLM-as-Design-Critic*): exclusive LLM critiques correlated
  poorly with human design judgment (Spearman 0.19) compared to human critiques
  (0.56) — models do not reliably share human aesthetic priorities.
- **Semiotic usability study (Alfath & Yufiarti 2026)**: AI visuals reached
  *aesthetic* parity with human work but not *communicative* parity (SUS 71.4 vs
  81.2; the gap sat in Cultural Relevance and Intentionality Alignment).
- **Solo Design Studio (2026)**: written "be tasteful" guidance failed; it scored
  equal or worse than no guidance. Only a **mechanical gate** (rules + detector)
  reversed the slop — "rules hold the floor, taste sets the ceiling".

**Translation for this project**

1. Make explicit decisions for *every* token (type, colour, radius, spacing,
   elevation, motion, copy) and write them down.
2. Machine-check what can be checked: contrast ratios, token-only colours, no
   banned patterns, build/perf budgets. Written taste alone decays.
3. Never let a new component invent its own colours, radii or fonts.
4. Density needs contrast: one loud moment per screen, everything else quiet.
5. Each accent needs a named job; each surface separation must be visible
   (TailThemes: "every claim in a comment must be funded by a number").

### 1.4 What good reading / PDF tools do

From HCI classics and user reports about the tools people actually praise:

- **Preview.app** is repeatedly called the best PDF reader (HN, 2013–2025):
  instant open, quiet native chrome, gets out of the way, keeps OS conventions.
- **Skim / Zotero** are praised for highlighting and annotation as first-class
  deep-reading tools ("its annotations make it the best PDF reader for deep
  reading" — HN).
- **SumatraPDF**: lightweight, fast, auto-refreshes.
- **Sioyek** (keyboard-driven, for textbooks and papers): quick-open, table of
  contents, highlights, named marks/bookmarks, jumps.
- **NN/g — Progressive Disclosure (Nielsen, 2006)**: show the few important
  options first; advanced options on request; label the path clearly. Going
  beyond two levels hurts usability.
- **NN/g — Visual Hierarchy (Gordon, 2021)**: hierarchy comes from contrast,
  scale and grouping. No more than ~3 type sizes per context, few contrasting
  colours, at most two big elements; use the *squint test*; proximity groups
  related content, enclosure sparingly.
- **Direct manipulation / recognition over recall** (Shneiderman; Nielsen):
  controls stay visible where they act; state is readable at a glance.
- **Fitts's law**: primary navigation at edges; large hit targets; secondary
  actions close to what they act on.
- **Hick's law**: fewer choices at once — this is why the previous two-row
  toolbar with 16 visible buttons felt like a cockpit.
- **Spatial memory** (HN discussion on reading): readers remember *where* they
  are on a page and in a book. Page numbers, a visible progress ribbon and a
  page-shaped layout matter more than decorative chrome.
- **Contextual actions**: floating selection toolbars (Apple Books, Kindle,
  Readwise Reader) reduce tool switching for the most common annotation task.

---

## 2. Design direction: "Lamplight — a quiet reading desk"

jpdf is a **study and reading instrument**, not a SaaS dashboard. Its identity
comes from the material of study: paper, ink, bookbinder's cloth, a red ribbon
marker, lamplight on a desk at night. Deliberate, specific decisions:

| Decision | Value | Why it is not the AI default |
| --- | --- | --- |
| Typeface | **Segoe UI** (native Windows UI sans) + **Georgia** (editorial serif for titles) | Ships real faces with jobs: UI controls vs. editorial titles. No Inter/Geist/Instrument Serif. |
| Signature accent | **Oxblood red** (#9C3D26) | One accent with explicit jobs: primary action, active state, progress, focus. Not indigo/purple, not amber/cream, not emerald. |
| Surface model | **Desk vs. paper chrome**: warm stone desk behind pages, paper-white chrome planes | Separation is measurable (ΔL* ≥ 6); flat planes + hairlines, no glass, no glows, no ghost cards. |
| Shape | Small radii: 2 / 4 / 6 / 8 px | No `rounded-2xl` blobs; buttons and menus read as tools, not pills. |
| Density | One oversized editorial serif title per screen; everything else quiet and compact | Rhythmic density instead of uniform card padding. The document is the hero in the viewer. |
| Chrome layout | Top bar (identity, page navigation, zoom, drawer/menu) + tool rail + status bar with page ribbon; view controls behind popovers | Functional grouping, progressive disclosure; no 16-button cockpit toolbar. |
| Copy | Terse, concrete, sentence case, no exclamation marks | "Open PDF…", "Marks saved", "2 books". No "effortlessly", no title-case-everything. |

It is explicitly **not** a reskin of Rawan's Concour. Feature parity is kept
(view, zoom, rotate, lock, fullscreen, scroll/paged, highlight/note/pen/erase,
marks list, settings, resume, copy); the presentation is new.

### 2.1 Colour tokens

Light ("Paper & Ink"):

| Token | Hex | Role |
| --- | --- | --- |
| `desk` | `#E1DACC` | Stage behind pages; library & settings background |
| `surface` | `#FAF8F4` | Chrome planes: bars, rail, drawer, popovers, covers' chrome |
| `surface_alt` | `#F1EDE5` | Inset wells: segmented tracks, hovers |
| `input_bg` | `#FFFDF9` | Text inputs |
| `hairline` | `#D5CCBC` | Structural 1 px rules, borders |
| `hairline_soft` | `#E6DFD2` | Row separators, subtle rules |
| `ink` | `#221E19` | Primary text, editorial titles |
| `text` | `#3B352E` | Body text |
| `muted` | `#6B6256` | Secondary text, icons at rest |
| `faint` | `#9A9083` | Disabled only |
| `hover` | `#EFEAE1` | Hover wash on surfaces |
| `pressed` | `#E5DED1` | Pressed wash |
| `accent` | `#9C3D26` | Oxblood: primary buttons, active tool bar, progress fill, focus |
| `accent_hover` | `#84311E` | Primary button hover |
| `accent_text` | `#8E3520` | Accent text/icons on light surfaces (contrast-checked) |
| `accent_soft` | `#F3E2DA` | Active item background |
| `accent_soft_border` | `#E3C4B8` | Active item border where needed |
| `on_accent` | `#FFF8F3` | Text/icons on accent fill |
| `danger` / `danger_bg` / `danger_border` | `#A82A1F` / `#FBEDEA` / `#ECC6C0` | Errors, destructive actions |
| `amber` | `#C98A07` | Focus pulse on annotations (attention signal) |
| `selection` | `rgba(156,61,38,0.20)` | Text selection overlay |
| `scrollbar` / `scrollbar_hover` | `rgba(48,38,24,0.26)` / `0.46` | Scrollbar thumbs |
| `page_shadow` | `rgba(52,38,18,0.25)` | Page sheet / cover shadow |
| `page_border` | `#D8D0C2` | Hairline around the page sheet and cover card |
| `paper` | `#FFFFFF` | Constant paper white: page sheets, cover cards, note-pin border (pages stay white in both themes) |
| `pin_ink` | `#222A36` | Sticky-note glyph ink (sits on the user's note colour, not on a theme surface) |
| `danger_page` | `#C22B1F` | Eraser-hover outline drawn on white page sheets (light) |
| `scrim` | `rgba(34,30,25,0.33)` | Backdrop behind update modals (dims the app without hiding it) |

Dark ("Lamplight"):

| Token | Hex |
| --- | --- |
| `desk` | `#17130F` |
| `surface` | `#211C17` |
| `surface_alt` | `#2A241E` |
| `input_bg` | `#1A1612` |
| `hairline` / `hairline_soft` | `#3A3229` / `#2E2821` |
| `ink` / `text` / `muted` / `faint` | `#F1EADF` / `#D6CCBE` / `#A79C8D` / `#6E6459` |
| `hover` / `pressed` | `#2C251F` / `#342C25` |
| `accent` / `accent_hover` | `#C9603F` / `#DA7150` |
| `accent_text` | `#E99175` |
| `accent_soft` / `accent_soft_border` | `#3A241C` / `#5A382C` |
| `on_accent` | `#1D110B` |
| `danger` / `danger_bg` / `danger_border` | `#F08A7B` / `#3A1E1A` / `#623630` |
| `amber` | `#E9A23B` |
| `selection` | `rgba(233,145,117,0.30)` |
| `page_shadow` | `rgba(0,0,0,0.47)` |
| `page_border` | `#3A3229` |
| `paper` / `pin_ink` | same as light |
| `danger_page` | `#E85C45` (brighter so eraser-hover stays readable on white pages in the dark theme) |
| `scrim` | `rgba(8,6,4,0.59)` | Backdrop behind update modals in the dark theme |

Rules enforced by `theme::tests`:
- Every text/background pair used by the UI meets **WCAG AA** (≥ 4.5:1 for
  normal text; ≥ 3:1 for large text and essential icons).
- `surface` vs `desk` differs visibly (ΔL* ≥ 5) so chrome planes separate from
  the desk without borders everywhere.
- Exactly one accent hue (oxblood) for chrome; the highlighter/pen colours are
  **content** colours (user data), never used for UI decoration.

### 2.2 Typography

- **UI sans**: Segoe UI (regular `segoeui.ttf`, semibold `seguisb.ttf`) loaded
  from the Windows font directory at startup; falls back to the bundled egui
  fonts when unavailable. Never Inter/Geist/Space Grotesk.
- **Editorial serif**: Georgia: regular (`georgia.ttf`) and bold (`georgiab.ttf`),
  used for: wordmark "jpdf", screen titles ("Library", "Settings"), book titles
  (library cards, top bar, drawer heading), and the empty-library heading. Never
  for controls, labels, menus or body copy. No italic face is shipped — the
  "italic serif accent word" is a banned reflex, so there is nothing to reach for.
- **Mono**: egui's bundled monospace (Hack) only for keyboard shortcut hints
  (`Ctrl O`, `F11`), never for body copy.
- **Source**: Segoe UI + Georgia are loaded from `%WINDIR%\Fonts` by
  `theme::install_fonts`; if a file is missing that family falls back to the bundled
  egui fonts. `system_font_fallback` stays `false` (no fontique scan).

Scale (px): 11 (meta/kbd), 11.5, 12 (captions, secondary), 13 (body/controls),
13.5 (emphasised UI), 14.5–15 (card & top-bar titles), 21 (wordmark), 28–30
(screen titles). Rules: at most three visual sizes per screen area; sentence
case for labels and headings (no tracked all-caps); tabular numerals for page
counts (`FontTweak`/`TextStyle` not needed — Segoe UI digits are near-tabular;
page counters and zoom readouts use `ui_medium`).

### 2.3 Shape, spacing, elevation

- Radii: `2` page/marks, `4` buttons/menu items/inputs, `6` rail buttons,
  segmented controls, cards & groups, `8` popovers. Nothing above 10.
- Spacing scale: 2, 4, 6, 8, 12, 16, 20, 24, 32, 40. No arbitrary values.
- Elevation: only popovers/menus (shadow `popover`), the page sheet on the
  desk, book covers in the library, and the floating selection bar. Bars, rail,
  drawer, settings groups are **flat** and separated by hairlines and tone.
- Hover wash + active accent-soft are the only state backgrounds. State colours
  come from tokens, never per-component alpha guesses.

### 2.4 App shell & layout

**Viewer**

```
┌────────────────────────────────────────────────────────────────────────────┐
│ Top bar 48  [❙jpdf]  Book title serif      ‹  4 / 586  ›        − 100% + │  Marks  ⚙View │
├──────┬───────────────────────────────────────────────────────┬─────────────┤
│ Rail │                                                       │  Marks      │
│ 48   │                desk (pages centred)                    │  drawer 296 │
│ ▸    │                                                       │  grouped    │
│ tools│                                                       │  by page    │
│ +    │                                                       │             │
│ dot  │                                                       │             │
│ col  │                                                       │             │
├──────┴───────────────────────────────────────────────────────┴─────────────┤
│ Status bar 32   [Scroll | Pages]  ─────────●──────────────        Marks saved │
└────────────────────────────────────────────────────────────────────────────┘
```

- **Top bar**: custom-painted absolute layout: wordmark button (→ Library) with
  ribbon + `jpdf` in Georgia bold, hairline, book title in Georgia 14.5 truncated
  before the centre cluster (full title + path on hover). Centred page navigator
  `‹` / `4 / 329` / `›`; clicking the page label turns it into an inline field
  (input bg, 1 px accent border, 4 px radius) that selects the current number so
  typing replaces it; Enter or blur commits and clamps, Esc cancels. Right cluster:
  zoom group `− 100% +` in one 30 px inset control (surface_alt, radius 6), hairline
  divider, Marks toggle (label + count badge; active = accent_soft tile +
  hairline), View menu button. Zoom and View open `egui::Popup` menus (width 200 /
  236, `popover_frame`, 6 px gap, BOTTOM_END aligned):
  - Zoom: Fit width ✓, Fit height ✓, Actual size (100%) ✓, divider, Zoom in, Zoom
    out.
  - View: Rotate left, Rotate right, Lock rotation ✓ (toggle; stays open so the
    check is visible), divider, Full screen (`F11`), divider, Settings….
- **Left rail**: Select, Highlight, Note, Pen, Erase (36 px targets, 40 px pitch;
  active = accent-soft tile + 2 px accent bar on the rail's left edge + accent
  icon), then a hairline and the 26 px palette dots of the active colour tool only
  (5 highlight, 4 note, 4 pen). Keyboard: V, H, N, P, E.
- **Status bar** (32 px): layout switch left (segmented Scroll / Pages); reading
  ribbon centre (track in hairline, accent fill, 14 px paper knob with 2 px accent
  ring, 11 px accent halo on hover/drag, tooltip "Page N of M · drag to jump");
  status text right. See the interaction rules below for the exact status order.
- **Marks drawer**: header "Marks" (Georgia 19 px) + "N marks in this book" +
  close; marks grouped under `Page N` with a trailing hairline; each row shows a
  colour dot, type label (Highlight / Note / Drawing), 2-line snippet; hover wash
  reveals delete (kept visible on the focused row); click jumps & pulses the mark
  with the amber ring. Empty state explains how to make marks. Delete buttons stay
  registered interactively every frame — only their painting is gated — so hovering
  the delete button cannot cancel the row's hover state (same rule on library
  cards).
- **Selection bar** (Select tool): once a drag selection is released, a compact
  `popover_frame` floats centred above the selection (below it when there is no
  room): 5 highlighter colour dots + hairline divider + Copy. Choosing a dot commits
  that colour as a highlight and clears the selection; Copy copies the text and
  shows "Text copied to clipboard." in the status bar. It is hidden while dragging,
  while a note editor is open, and for whitespace-only selections.
- **Note popover**: 8 px surface frame with 12 px padding and single 6 px popover
  shadow; title "New note"/"Edit note" + 30 px close button; 4 note colour dots;
  focused multiline text area; footer with Delete (danger ghost, existing notes
  only) and Save (primary; enabled only with text). Esc or outside focus change does
  not lose text — Save commits, X discards.
- **Stage**: warm desk; pages are white sheets with a 6-step layered soft shadow and
  1 px hairline; 12 px gap between sheets, 20 px padding; slim 6 px overlay
  scrollbars; no floating widgets over the page. The only floating items above
  pages are the note popover and the selection bar.
- Annotation palette (user data, unchanged): highlighter yellow `#F6C945`,
  green `#63D68F`, blue `#6EABF4`, pink `#F28AB8`, orange `#FBAB60`; pen red
  `#EF5B5B`, blue `#6EABF4`, black `#27344B`, green `#63D68F`.

**Library**

- Left sidebar 204 px (surface): ribbon + `jpdf` wordmark, primary
  **Open PDF…** button (accent) with its `Ctrl O` hint, nav items **Library**
  and **Settings** (active = accent-soft + accent icon/text), footer "Books
  stay on this computer."
- Top padding 26 px. Books are shown as covers in a left-aligned grid (min card
  168 px, max 5 columns, cards never wider than 214 px; fewer books → larger cards):
  3:4 paper cards, layered soft shadow that deepens on hover, hairline in
  `page_border`, bottom reading ribbon (accent progress = last page / page count,
  shown once a book has been read past page 1), serif title clamped to 2 lines with
  *word* wrapping, and a concrete meta line ("Page 4 of 586" / "596 pages" /
  "File missing" in danger).
- Covers are rendered at 320 px width by one dedicated background worker
  (`src/covers.rs`, fresh hayro cache per book, dropped after rendering) and drawn
  aspect-fit (never stretched or cropped) on the white card; until a cover arrives
  the card shows a typographic placeholder (short accent rule + title in Georgia up
  to 5 lines). Missing files get a `surface_alt` card with "File not found" in
  danger and are not clickable.
- Hovering a card shows a 26 px paper circle with a trash icon at the cover's
  top-right ("Remove from library (keeps the file)"); clicking the rest of the card
  opens the book.
- Empty state: quiet centred block — ribbon mark, Georgia "Your library is empty",
  one muted line, primary "Open PDF…" button. Header count reads "No books yet".
- **Settings is a page, not a modal window**: same sidebar (Settings active),
  serif "Settings" heading + muted tagline "Reading, appearance and memory",
  centred column (max 680 px), groups as flat paper panels (radius 6, hairline, no
  shadow) with 60 px hairline-separated rows: title (ui_medium 13.5) + caption
  (ui 12 muted, single line, truncated with tooltip-free ellipsis at the minimum
  window) on the left, right-aligned control on the right.
  - Reading: two switches, Default zoom segmented (Fit width / Fit height / 100%),
    Default layout segmented (Scroll / Pages). Captions: "Jump to the last page you
    were reading.", "Restore zoom, layout and locked rotation per book.", "For new
    books, and when a book has no saved view.", "Continuous scroll or one page at
    a time."
  - Appearance: Theme segmented (System / Light / Dark) — changes apply and persist
    immediately.
  - Memory: Page cache log slider (64–2048 MB, step 16, readout box "N MB").
  - Windows (Windows builds only): "Default PDF app" / "Open Windows Default apps
    to choose jpdf for PDF files." / secondary button "Set as default…" with the
    `ArrowUpRight` icon. Clicking calls `shell::open_default_apps()` — Windows does
    not let apps set a default handler silently, so this opens Settings → Apps →
    Default apps → jpdf for the user to confirm.
  - Updates: "Check for updates" / "Version 0.1.0 · checks GitHub at launch and
    from here." / secondary button "Check for updates" (disabled "Checking…" while
    a check runs). This is the only manual update control; there is no button on
    the library or sidebar. The automatic check runs 500 ms after launch, quietly.
  - Footer: secondary "Reset to defaults" button + "Library file · <path>" in muted
    11.5 px (truncated; full path on hover).
  - The Settings page is reachable from the home sidebar and from the viewer's
    View menu (which closes the open book first, syncing progress and marks).
- **Update modal** (`egui::Modal`): backdrop `pal.scrim`; paper panel at the
  window centre, 560 px wide, surface fill, 1 px hairline, 8 px radius, 24 px
  inner margin, single popover shadow. Header: serif 22 px title left, 30 px close
  X right (all states except Downloading, which cannot be dismissed). Muted 12.5 px
  subtitle; flat notes well (`input_bg`, 1 px `hairline_soft`, 6 px radius, 12 px
  padding, 280 px fixed-height vertical ScrollArea, 12.5 px body text); muted
  info line; right-aligned footer buttons (Primary next to a Ghost "Not now" on
  the update prompt). States and copy:
  - "Update available" — `jpdf v{tag} · Installed v{APP_VERSION}` — release notes
    body (from GitHub; fallback "No update notes were provided.") — "jpdf will
    close briefly, install the update, and reopen." — **Download & restart**,
    Not now.
  - "Updating jpdf" — progress line in ui_medium 13 px (`0.0 / 7.5 MB · 0.0 MB/s`,
    1,000,000-byte MB, one decimal) — 6 px progress bar (hairline track, accent
    fill, radius 3, no animation) — "jpdf will restart when the download
    finishes.".
  - "You're up to date" / "Welcome to jpdf" / "jpdf updated" — subtitle "What's
    new in jpdf {APP_VERSION}" — notes well (GitHub notes when equal, otherwise
    bundled `RELEASE_NOTES.md`) — **Continue**.
  - "Couldn't update jpdf" — error message in body text — **Done**.
  Closing or acknowledging notes dialogs stores `seen_version` in `updates.json`;
  the modal owns the keyboard (viewer shortcuts are skipped, the viewer stage is
  blocked, Esc/backdrop close closable dialogs only).
- **App icon**: an oxblood rounded tile (#9C3D26) with a paper-white open book,
  drawn procedurally in `src/icon.rs`. The single geometry feeds the runtime window
  icon, the multi-size `assets/jpdf.ico` embedded into `jpdf.exe` and used by the
  Inno Setup installer, the `.pdf` file-type `DefaultIcon`, and the icon shown in
  Windows Settings → Default apps. No gradient, no letter tile, no sparkle.

### 2.5 Interaction rules

- Tooltips on every icon-only control (name + shortcut where one exists).
- Menus: 28 px rows, 15 px icon, label 13 px, shortcut in mono 11 px on the
  right, check mark for toggles. Menus close on selection, Escape or outside
  click.
- Default zoom / layout captions updated as above; the Page cache caption is
  "Memory kept for rendered pages (more speeds up revisits)."
- **Status bar**: layout switch left; reading ribbon filling the middle (thin
  page-position track; knob at `(page-1)/(count-1)`; click or drag anywhere on it
  to scrub straight to that page — in the live app the knob quantises to pages as
  you drag); status message right-aligned (priority: save error in danger → "Saving
  marks…" → "Marks saved" → notice → "Text selected · Ctrl+C copies" → empty).
  Status text truncates at 320 px with a hover tooltip for the full message.
- **Current page rule**: while scrolling, the current page is the one whose centre
  is nearest the viewport's vertical centre (so focusing a mark near the top of a
  page no longer flips the indicator to the previous page).
- **Resize anchoring**: when the stage changes size (window resize, drawer toggle),
  the page point at the old stage's top-left is kept in place only if that point
  was actually inside a page. In Paged mode the top-left usually sits in the desk
  padding; skipping the anchor then prevents the padding from being scrolled away.
- **Motion**: 100 ms ease only; state colour changes and the annotation focus pulse
  (2.4 s: two amber waves then fade). No bounce, no entrance animations, no
  decorative motion.
- Focus/active is always communicated by more than colour (background + rail bar /
  nav bar / underline + weight).
- Status feedback lives in the status bar; save errors also show as a danger chip
  in the status bar (truncated, full text on hover); transient app-level notices
  use an ink-chip toast above the status bar (dark chip on light theme, paper chip
  on dark theme) for 5.2 s.

### 2.6 Copy rules

- Sentence case everywhere; buttons are verb phrases ("Open PDF…", "Save",
  "Delete", "Reset to defaults").
- No exclamation marks, no emoji, no em-dash-heavy prose, no marketing words
  ("effortless", "seamless", "powerful", "unlock", "supercharge").
- Numbers and units are concrete: "Page 4 of 586", "596 MB", "2 books".
- Explain the function, not the vibe: "Memory kept for rendered pages."

### 2.7 Banned list (the "floor")

Never ship any of the following:

1. Purple/indigo/violet gradients, gradient text, glows, coloured shadows,
   glassmorphism/blur, decorative mesh/orb backgrounds, sparkles glyph.
2. Inter, Geist, Space Grotesk, Instrument Serif, or any new font not in the
   typography tokens; all-caps tracked labels; italic-serif accent words.
3. Emoji as icons or in copy. Icon tiles stacked above headings. Three-card
   feature rows. Stat rows. 01/02/03 step markers. Eyebrow badges above titles.
4. Radii outside {2, 4, 6, 8}; pill-shaped containers; cards nested in cards;
   1 px border combined with a wide soft shadow on ordinary content.
5. Coloured left/top border stripes as decoration.
6. Colours, font sizes or spacing values not coming from `theme.rs` tokens.
7. Invented per-component hover/active colours (use token ramps).
8. Uniform density: every screen must have one clear primary element (serif
   title or the document itself) and quiet supporting chrome.
9. Low-contrast text or icon-only-only meaning (WCAG AA enforced in tests).
10. Marketing copy, exclamation marks, Title Case Everything.

### 2.8 How to add a feature (checklist)

1. Name the job the control does and who uses it how often. Frequent → visible
   in the top bar / rail / status bar. Occasional → popover menu. Rare → Settings
   page or a dialog-free inline row.
2. Use only existing tokens (`theme::Palette`, `theme::fonts::*`, `widgets::*`).
   If a new token is truly required, add it to both palettes, document it in
   this file and keep `theme::tests` passing.
3. Build from the standard pieces: `icon_button`, `rail_button`, `button`,
   `segmented`, `switch`, `menu_item`, `swatch_dot`, `popover_frame`,
   `paint_truncated`. Don't hand-roll colours in components.
4. Copy follows §2.6 (sentence case, terse, concrete).
5. Add/adjust a test if it is mechanical (contrast, sizes, behaviour, perf).
6. Run `cargo test` (contrast + perf guards) and visually verify both themes.
