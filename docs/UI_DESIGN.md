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

## 2. Design direction: "Charcoal & Red — a plain desktop tool"

The first pass at a non-generic identity ("Lamplight") used warm cream paper, Georgia
serif titles and a terracotta accent — which is itself the 2025–26 "tasteful AI" palette.
The shipped identity is deliberately the opposite: it looks like a focused desktop
application from **2018–2020** (VS Code, Discord, Acrobat Reader DC). Neutral gray chrome
on a slightly darker neutral desk, near-black ink, white paper pages, one signal red, a
normal UI sans with no editorial serif, compact 4 px controls, flat hairline panels and
tight shadows. It is a study instrument, not a marketing page.

| Decision | Value | Why it is not the AI default |
| --- | --- | --- |
| Typeface | Bundled **Source Sans 3** (Regular / SemiBold / Bold) + **Consolas** (system) for shortcut hints only | Adobe's own open-source humanist sans — the closest legal match to Acrobat's Adobe Clean (2018–2020). Not Inter/Geist/Space Grotesk/Instrument Serif; no serif or italic accent words. Bundled via `include_bytes!` so metrics and rendering are identical on every machine. |
| Signature accent | **Signal red** (#C62F28 light / #C93A3F dark) | One red with explicit jobs: primary action, active state, progress, focus. Not indigo/purple, not emerald, not warm terracotta. |
| Surface model | **Neutral gray planes on a darker neutral desk**; white paper pages | `chrome_stays_neutral_gray` enforces R≈G≈B on every chrome token; `chrome_planes_separate_from_the_desk` enforces tone separation. No cream, no tinted glass, no glows. |
| Shape | Small radii: `2` bars/marks, `4` controls/cards/panels, `6` popovers/modals | Tools, not pills or `rounded-2xl` blobs. |
| Density | 24 px semibold screen titles (Library / Settings), compact controls, flat hairline panels | Desktop-application rhythm; the document stays the loud element in the viewer. |
| Chrome layout | Window-level top bar + left sidebar or tool rail + right dock (Marks and the AI assistant tab) | Pane-based layout so opening the same PDF in another window and adding a right-hand AI assistant pane fit naturally. |
| Logo | Near-black rounded tile, red geometric **J**, white baseline; lowercase `jpdf` wordmark in Source Sans 3 Bold | An app identity, not a generic book pictogram. |
| Copy | Terse, concrete, sentence case, no exclamation marks | "Quick open", "Import PDF…", "Add shortcut", "Marks saved". No "effortlessly", no title-case-everything. |

It is explicitly **not** a reskin of Rawan's Concour. Feature parity is kept
(view, zoom, rotate, fullscreen, scroll/paged, highlight/note/marker, bookmarks, undo/redo, right-click erase,
marks list, settings, resume, copy); the presentation is new.

### 2.1 Colour tokens

Light ("Charcoal"):

| Token | Hex | Role |
| --- | --- | --- |
| `desk` | `#E4E4E4` | Stage behind pages; library & settings background |
| `surface` | `#F3F3F3` | Chrome planes: bars, rail, drawer, sidebar, panels, popovers |
| `surface_alt` | `#E8E8E8` | Inset wells: segmented tracks, progress tracks |
| `input_bg` | `#FFFFFF` | Text inputs |
| `hairline` | `#D0D0D0` | Structural 1 px rules, borders |
| `hairline_soft` | `#E0E0E0` | Row separators, subtle rules |
| `ink` | `#1E1E1E` | Primary text, titles, wordmark |
| `text` | `#333333` | Body text |
| `muted` | `#616161` | Secondary text, icons at rest |
| `faint` | `#9B9B9B` | Disabled only |
| `hover` | `#E6E6E6` | Hover wash on surfaces |
| `pressed` | `#DADADA` | Pressed wash |
| `accent` | `#C62F28` | Signal red: primary buttons, active bar, progress fill, focus |
| `accent_hover` | `#AF2620` | Primary button hover / pressed |
| `accent_text` | `#B02A24` | Accent text/icons on light surfaces (contrast-checked) |
| `accent_soft` | `#F7E2E0` | Active item background |
| `accent_soft_border` | `#EAC2BE` | Active item border where needed |
| `on_accent` | `#FFFFFF` | Text/icons on accent fill |
| `danger` / `danger_bg` / `danger_border` | `#A3231D` / `#FBE9E7` / `#EFC5C1` | Errors, destructive actions, wrong quiz answers |
| `success` / `success_bg` / `success_border` | `#1E6B3A` / `#E8F5EC` / `#BDDCC8` | Positive feedback, correct quiz answers |
| `amber` | `#C98A07` | Focus pulse on annotations (attention signal, not decoration) |
| `selection` | `rgba(198,47,40,0.20)` | Text selection overlay |
| `scrollbar` / `scrollbar_hover` | `rgba(30,30,30,0.25)` / `0.47` | Scrollbar thumbs |
| `page_shadow` | `rgba(0,0,0,0.22)` | Page sheet / cover shadow |
| `page_border` | `#C9C9C9` | Hairline around the page sheet and cover card |
| `paper` | `#FFFFFF` | Constant paper white: page sheets, cover cards, note card base (pages stay white in both themes) |
| `pin_ink` | `#222A36` | Sticky-note card ink and icons (sits on the user's note colour, not on a theme surface) |
| `danger_page` | `#C22B1F` | Right-click erase halo drawn on white page sheets (light) |
| `scrim` | `rgba(0,0,0,0.35)` | Backdrop behind update modals (dims the app without hiding it) |

Dark ("Charcoal"):

| Token | Hex |
| --- | --- |
| `desk` | `#1A1A1A` |
| `surface` | `#222222` |
| `surface_alt` | `#2B2B2B` |
| `input_bg` | `#181818` |
| `hairline` / `hairline_soft` | `#3B3B3B` / `#2E2E2E` |
| `ink` / `text` / `muted` / `faint` | `#EDEDED` / `#D0D0D0` / `#9C9C9C` / `#5E5E5E` |
| `hover` / `pressed` | `#2E2E2E` / `#393939` |
| `accent` / `accent_hover` | `#C93A3F` / `#B83237` |
| `accent_text` | `#FF7A70` |
| `accent_soft` / `accent_soft_border` | `#3A2123` / `#5A3033` |
| `on_accent` | `#FFFFFF` |
| `danger` / `danger_bg` / `danger_border` | `#F08A7B` / `#3A1E1A` / `#623630` |
| `success` / `success_bg` / `success_border` | `#7AD69D` / `#1C3827` / `#315C43` |
| `amber` | `#E9A23B` |
| `selection` | `rgba(255,122,112,0.30)` |
| `scrollbar` / `scrollbar_hover` | `rgba(237,237,237,0.20)` / `0.43` |
| `page_shadow` | `rgba(0,0,0,0.51)` |
| `page_border` | `#3B3B3B` |
| `paper` / `pin_ink` | same as light |
| `danger_page` | `#E5484D` (brighter so eraser-hover stays readable on white pages in the dark theme) |
| `scrim` | `rgba(0,0,0,0.66)` | Backdrop behind update modals in the dark theme |

Brand icon colours are fixed constants in `src/icon.rs`, not theme tokens. The dark
variant (exe/installer icon, dark mode) is a charcoal tile `#181818`, red J `#E5484D`,
white baseline `#FFFFFF`. The light variant (light mode) inverts the tile and baseline
of the same geometry: white tile with a `#C9C9C9` hairline ring, the same red J, and a
charcoal `#181818` baseline.

Rules enforced by `theme::tests`:
- Every text/background pair used by the UI meets **WCAG AA** (≥ 4.5:1 for
  normal text; ≥ 3:1 for large text and essential icons).
- Chrome tokens stay **neutral gray** (R/G/B spread ≤ 2) in both themes.
- `surface` vs `desk` differs visibly so chrome planes separate from the desk
  without borders everywhere.
- Exactly one red accent hue; the highlighter/pen colours are **content**
  colours (user data), never used for UI decoration.

### 2.2 Typography

- **UI sans**: Source Sans 3, bundled in the executable from `assets/fonts/`
  (`include_bytes!`, OFL licence alongside): Regular (`SourceSans3-Regular.ttf`,
  Proportional family), SemiBold (`SourceSans3-SemiBold.ttf`, family
  `jpdf-ui-medium`) and Bold (`SourceSans3-Bold.ttf`, family `jpdf-ui-bold`).
  Never Inter/Geist/Space Grotesk/Instrument Serif, and no serif or italic face is
  shipped at all.
- **Roles**: `fonts::ui` = body, controls, captions; `fonts::ui_medium` = buttons,
  labels, screen titles, book/card titles, drawer & modal headings; `fonts::ui_bold`
  = the lowercase `jpdf` wordmark and heavy emphasis.
- **Mono**: Consolas (`consola.ttf`) loaded from `%WINDIR%\Fonts` when present,
  falling back to egui's bundled monospace — for keyboard shortcut hints
  (e.g. `F11`), AI code blocks and expanded tool-call JSON, never for body copy.
- **Source**: `theme::install_fonts` registers the bundled faces with egui's
  bundled fonts as glyph fallback and appends `%WINDIR%\Fonts\seguisym.ttf`
  (when present) to every family for math/set symbols Source Sans 3 lacks
  (`∅`, `⊂`, `⊆`, `∈`, `∪`, …); `system_font_fallback` stays `false` (no
  fontique scan). Math symbols missing from Source Sans 3 / Ubuntu-Light use
  the `mono` stack (Consolas, Hack) per run, and symbols absent from every app
  font fall back to covered alternatives (`\setminus` → `\`, `\bigsqcup` → `⊔`,
  `\mathbb{R}` → semibold `R`, `\mathcal{E}` → slanted `E`).

Scale (px): 10–10.5 (kbd hints), 11.5–12 (meta/captions), 13 (body/controls),
14–15 (card & top-bar titles, semibold), 19 (drawer / modal headings, semibold),
20–22 (wordmark, bold), 21–24 (screen titles, semibold). Rules: at most three
visual sizes per screen area; sentence case for labels and headings (no tracked
all-caps); concrete numerals for page counts.

### 2.3 Shape, spacing, elevation

- Radii: `2` marks and thin progress bars, `4` buttons, inputs, menu items, rail /
  toolbar buttons, segmented controls, cards, panels and toasts, `6` popovers, note
  editor and update modal. Nothing larger.
- Spacing scale: 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 28, 32, 36, 40. No arbitrary values.
- Elevation: only popovers/menus/modals (shadow offset 4, blur 12), the page sheet
  on the desk (6-step soft shadow), book covers (3-step tight shadow) and the
  floating selection bar. Bars, rail, drawer, sidebar, settings panels are **flat**
  and separated by hairlines and tone.
- Hover wash + active accent-soft are the only state backgrounds. State colours
  come from tokens, never per-component alpha guesses.

### 2.4 App shell & layout

**Viewer**

```
┌────────────────────────────────────────────────────────────────────────────┐
│ Top bar 48  [icon jpdf] Title   ↶ ↷  ‹ 4 / 586 ›   − 100% + │ ♭3 Marks     │
├──────┬───────────────────────────────────────────────────────┬─────────────┤
│ Rail │ Tab strip 32  [4 pages.pdf ×] [+]                     │  Marks      │
│ 48   ├───────────────────────────────────────────────────────┤  drawer 296 │
│ tools│                desk (pages centred)                    │  By mark |  │
│ ─    │                                                       │  By page    │
│ book │                                                       │             │
│ ─    │                                                       │             │
│ dots │                                                       │             │
├──────┴───────────────────────────────────────────────────────┴─────────────┤
│ Status bar 32 [Scroll|↕][Pages] ↺ ↻  ───●─── 12% ────     Marks saved      │
└────────────────────────────────────────────────────────────────────────────┘
```

- **Top bar**: custom-painted absolute layout: wordmark button (→ Library) with
  the app icon tile + `jpdf` in Source Sans 3 Bold 20 px, hairline, book title in
  `ui_medium` 14 px truncated before the centre cluster (full title + path on hover).
  Centred page navigator
  `‹` / `4 / 329` / `›`; clicking the page label turns it into an inline field
  (input bg, 1 px accent border, 4 px radius) that selects the current number so
  typing replaces it; Enter or blur commits and clamps, Esc cancels. Right cluster:
  Undo / Redo 30 px icon buttons (disabled = faint; tooltips include
  `Ctrl+Z` / `Ctrl+Y`; enabled from the unified app history stack), no divider,
  zoom group `− 100% +` in one 30 px
  inset control (surface_alt, radius 4), a 30 px full-screen icon button right
  beside it (tooltip "Full screen (F11)" / "Exit full screen (F11)"), and — only
  once the book has at least one mark — a hairline divider + Marks toggle (wider
  bookmark icon with the count inside it, followed by the `Marks` label; active =
  accent_soft tile + hairline). There is no View menu.
  - Zoom menu (200 px `popover_frame`): Fit width ✓, Fit height ✓, Actual size
    (100%) ✓, divider, Zoom in, Zoom out. Full screen lives on the dedicated
    button and `F11`.
- **Left rail**: at the top, only when the active PDF has an embedded outline, a
  36 px `List` chapters toggle ("Show chapters"/"Hide chapters"; active = accent
  tile + edge bar) with a hairline under it; then Select, Note, Marker (36 px
  targets, 40 px pitch; active =
  accent-soft tile + 2 px accent bar on the rail's left edge + accent icon), a
  hairline, the Bookmark button (36 px, active when the current page is
  bookmarked; click toggles it, dragging it onto a page bookmarks that page), a
  hairline, then — only when at least one AI provider is connected — the 36 px
  `Chat` "AI chat (C)" toggle (active while any AI chat tab is visible; click or
  `C` hides all AI chat tabs and clicking again restores them as they were,
  including pop-out windows) followed by the 36 px `Scan` "Ask AI about a
  region (R)" button and another hairline (both icons and that hairline are
  omitted with no provider connected; connected provider state loads at app
  startup), then the 26 px palette dots of the active
  colour tool only (4 note, 4 marker). Keyboard: V, N, P.
- **Status bar** (32 px): Rotate left 30 px icon button, layout switch
  (`[Scroll|↕][Pages]` track): a compact **Scroll** button that reads as one
  button (no divider line; "Scroll" label and the 14 px ↕/↔ arrow icon separated
  by only 2 px, inside 6 px content padding) plus **Pages**; the full
  **Scroll ↕** and **Pages** buttons are always the same width.
  The active layout has a raised `surface` tile + `hairline`; the active Scroll
  tile spans both zones, and hover/open states use `hover`/`pressed` washes from
  the ramp (inactive Scroll hovers the whole button). Clicking the direction zone
  opens a small 168 px `popover_frame` menu **above** it (`RectAlign::TOP_START`,
  6 px gap) with 28 px `menu_item` rows "Vertical" and "Horizontal" (chevron
  icons, check on the current direction); picking either selects that direction
  and activates Scroll in one undoable Layout action. Tooltip on the direction
  zone: "Scroll direction: Vertical" / "Horizontal". Remembered per book. Then
  Rotate right 30 px icon button; reading ribbon
  centre (track in hairline, accent fill, 24 px paper knob with 2 px accent ring
  showing the reading percentage inside, 15 px accent halo on hover/drag, small
  bookmark-logo markers on the track that jump to their page when clicked,
  tooltip "Page N of M · drag to jump"); status text right. When no tab is
  focused, the page/ribbon values come from the active document's main tab
  viewer; rotate buttons, Scroll/Pages, scroll direction and layout apply to
  every open tab (same layout/direction, each rotated by the same step), zoom
  applies only to the active tabs of visible panes in the current window, while
  navigation (slider/ticks/bookmark jumps, page prev/next, typed jumps, Home/End,
  PageUp/PageDown) applies to every open tab of the displayed main tab's
  document only — tabs of other documents must be focused explicitly. See the
  interaction rules below for the exact status order.
- **Chapters panel**: flat `surface` left panel, `CHAPTERS_WIDTH` 280 px, between
  the rail and the stage with a 1 px right hairline (also in pop-out windows).
  Header "Chapters" (`ui_medium` 19 px) + close X (tooltip "Close chapters",
  52 px header + hairline, matching Marks). Scrollable tree of 28 px rows with
  6 px horizontal inset tiles: 14 px indent per depth (capped at 10), 18 px
  ChevronRight/ChevronDown twisty for parents, single-line truncated `ui` 12.5
  titles with hover tooltip and right-aligned muted 11 px page numbers; the
  active entry uses `accent_soft` + `accent_text` `ui_medium`; entries without a
  destination are muted. Clicking a navigable entry follows navigation focus (the
  focused tab alone, otherwise every open view of the document, including
  pop-outs) to its page and optional destination top; entries without a
  destination only toggle parents. Expansion is remembered per document path per
  window, defaulting to the path of the current entry on first open.
- **Marks drawer**: header "Marks" (`ui_medium` 19 px) + close (no subtitle);
  By mark / By page segmented toggle (Bound to Settings → Marks → Group marks
  by, default By mark). By page groups marks under `Page N` with a trailing
  hairline, sorted by page. By mark groups under Bookmarks, Notes, Highlights,
  Drawings (in that order), sorted by page within each group. Each row shows a
  type icon (bookmark ribbon, sticky note, highlighter, pen), type label and a
  2-line snippet; hover wash reveals delete (kept visible on the focused row);
  click jumps & pulses the mark with the amber ring (with no focused tab, every
  open tab of that mark's document jumps and pulses; tabs on other documents
  stay put). Delete buttons stay
  registered interactively every frame — only their painting is gated — so
  hovering the delete button cannot cancel the row's hover state (same rule on
  library cards).
- **Sticky note cards**: notes are small paper-tinted cards anchored to page
  coordinates (pal.pin_ink text; tint from the note colour over `paper`).
  Collapsed width 190 px showing up to 3 clamped lines; hover or pin expands to
  280 px with a header (colour dot + Minimize / Edit / Delete 22 px icon buttons
  with tooltips) and the full text (capped height, scrolls inside when long).
  Clicking pins the card open until minimized; a newly saved note starts minimized
  (hover expansion suppressed until the pointer leaves it); dragging the card moves
  it freely, including across pages. Hovering only slightly deepens the colour
  tint/border.
- **Note popover**: opened from a card's Edit button (or saving a new note); 6 px
  surface frame with 12 px padding and single popover shadow; title "New note"/
  "Edit note" + 30 px close button; 4 note colour dots; focused multiline text
  area; footer with Delete (danger ghost, existing notes only) and Save (primary;
  enabled only with text). Esc or outside focus change does not lose text — Save
  commits, X discards.
- **Bookmark page badge:** every bookmarked page draws a 24×24 px `accent` badge
  (4 px radius) with a white (`on_accent`) 14 px `Icon::Bookmark` at 10 px inset
  from the displayed page sheet's top-right corner; painted after the page bitmap
  and upright regardless of rotation, in every pane/pop-out view (shared
  document). It does not capture pointer events; the reading-ribbon tick and
  rail Bookmark toggle remain.
- **Mark actions**: hovering any highlight, marker stroke or note card applies a
  subtle brighten/bolden of the mark's own colour (no halo). Clicking a highlight
  or marker stroke opens a floating `popover_frame` with Edit and Delete
  buttons; Edit swaps them for the mark's colour dots (5 highlight, 4 marker) so
  it can be recoloured. Holding right-click acts as an eraser over marks under the
  pointer (red `danger_page` halo preview while held; one undo step per gesture).
  Undo/redo is the unified app history: mark edits (add, move, recolour, edit,
  delete, bookmarks) plus zoom, explicit navigation/mark jumps, layout, rotation
  and tab selection (see the interaction rules below).
- **Find bar** (`find_bar_ui`): floating `popover_frame` (6 px radius, popover
  shadow) centered horizontally at the top of the workspace (below the pane tab
  strip), 366 px wide: 30 px `input_bg` search field (1 px `accent` when focused,
  `hairline_soft` otherwise, `Search` icon, 13 px `ink` text, placeholder "Find
  in page"/"Find in chat"/"Find"), 58 px centered muted 11.5 px counter
  (`current/total`, `Searching`, `No results`), 30 px `icon_button`s Previous
  (`ChevronUp`, "Previous match (Shift+Enter)"), Next (`ChevronDown`, "Next
  match (Enter)") disabled without matches, and Close (`X`, "Close find (Esc)").
  One global query; targets the focused tab, or visible pane tabs when no tab
  is focused (pop-out scoped); focusing a tab in another window moves the bar
  there. PDF matches: all matches filled with `accent` alpha 0.24 dark / 0.17
  light, current match alpha 0.46 / 0.35 plus 1.5 px `accent` outline; scrolling
  reveals the match and page changes update reading progress (no undo entry).
  AI tabs highlight matching runs in user bubbles / assistant final prose with
  `accent_soft` background (normal) or `accent` + `on_accent` (current) and
  scroll the transcript to the current message; reasoning, tool rows, collapsed
  work and workflow cards are not searched.
- **Selection bar** (Select tool): once a drag selection is released, a compact
  `popover_frame` (6 px radius) floats centred above the selection (below it when there is no
  room): 5 highlighter colour dots + hairline divider + Copy. Choosing a dot commits
  that colour as a highlight and clears the selection; Copy copies the text and
  shows "Text copied to clipboard." in the status bar. It is hidden while dragging,
  while a note editor is open, and for whitespace-only selections.
- **Stage**: neutral gray desk; pages are white sheets with a 6-step layered soft shadow and
  1 px hairline; 12 px gap between sheets, 20 px padding; slim 6 px overlay
  scrollbars. Scroll layout stacks pages vertically or side by side horizontally
  (the other axis is centered when there is room). In Select tool, dragging empty
  page/desk space with the left button pans up/down/left/right (3 px threshold,
  `Grabbing` cursor); text selection, sticky note drag, mark hits, note/marker
  tools, scrollbars and floating popovers claim the press first. Floating items
  above pages are sticky note cards, the mark actions bar, the note popover and the
  selection bar.
- Annotation palette (user data, unchanged): highlighter yellow `#F6C945`,
  green `#63D68F`, blue `#6EABF4`, pink `#F28AB8`, orange `#FBAB60`; marker red
  `#EF5B5B`, blue `#6EABF4`, black `#27344B`, green `#63D68F`.

**Workspace: tabs, splits and pop-outs**

- **Free Workspace:** Explorer and command-line PDF launches share one
  persistent, uncrowned, global window. Opening a PDF from Explorer restores
  the saved tabs, splits and per-tab views and focuses that file (reusing its
  tab if already open); each PDF uses an ordinary closable tab. Closing the
  window keeps the free workspace in `free-workspace.json`; closing a tab
  removes it from the session, and closing the last tab exits. `Ctrl`+`O` and
  PDF drops use this behavior locally; `+` always adds a tab. Dragging a PDF
  out starts an independent uncrowned window at its page and view without
  restoring or modifying the global Free Workspace session. The wordmark
  opens Library separately. When **Settings → Memory → Load Free Workspace tabs
  on demand** is on (default), restoring creates metadata-only tabs: the
  requested PDF and active PDFs of visible pane splits/pop-outs load before
  first paint, and each hidden tab loads when selected. Turning the switch off
  loads every restored PDF immediately, including tabs already restored as
  deferred. Book progress, marks and views remain
  shared and saved; detached windows save only book state. The crown, pop-out
  and regular session rules below describe regular windows.

- The central stage is a recursive `LayoutNode` tree (`src/workspace.rs`): leaf
  panes sit side by side (`SplitAxis::Horizontal`) or stacked top/bottom
  (`Vertical`) with a 6 px `SPLIT_GAP` between them; the gap shows the desk with
  a 1 px `hairline` divider from `Workspace::layout`. Hovering or dragging a
  divider thickens it to 2 px `accent` and shows `ResizeHorizontal` /
  `ResizeVertical`; ratio is clamped 12–88%.
- **Per-pane tab strip** (32 px `TABSTRIP_HEIGHT`, `surface` fill, bottom
  `hairline`): tabs are 4 px-radius controls between `TAB_MIN_WIDTH 64` and
  `TAB_MAX_WIDTH 208` (natural width = title width at `ui_medium` 12.5 + 44 px
  trailing control slot; all tabs reserve the slot and shrink together when
  crowded). Title truncated; the workspace has one
  **main tab** (the first tab opened; plain title; a 13 px `Crown` icon always sits in the close slot
  — `accent_text` on the active pane tab, `muted` otherwise — with a hover-only
  response and tooltip "Main Tab", no hover wash or pointing-hand cursor so it
  doesn't read as clickable; it cannot be closed or popped away permanently).
  Every later tab, including tabs for other PDFs, is a closable side tab with X.
  Each PDF also keeps one progress-writing tab (its first tab) that alone writes
  the book's saved reading page/view and library progress. Side
  tabs register a 20 px `TAB_CLOSE_SIZE` close hit
  target every frame (painted on the active tab and hover/focus; tooltip "Close
  tab"). A trailing 26 px `+` icon button opens the **Open PDF in new tab**
  popup, which embeds the full Library browser (see Library); when the pane's
  active tab is an AI chat, the same `+` instead opens a fresh unsaved draft
  conversation in a new AI tab right beside it in the pane (new conversation and
  session ids, default model/effort, empty history and composer; tooltip "Start
  a new chat") and never opens the PDF picker.
  - Focused tab (the clicked tab): `accent_soft` fill, 1 px
    `accent_soft_border`, `accent_text` `ui_medium` 12.5 title, 2 px `accent`
    bottom bar.
  - Selected tab without view focus (or inactive pane): `surface_alt` fill, 1 px
    `hairline_soft`, `ink` `ui_medium` title. Clicking a tab focuses it (all
    per-view controls affect only it). Clicking the document stage/page/canvas
    focuses that pane's active tab; clicking empty tab-strip space focuses the
    active tab in that strip; clicking empty chrome outside the tab strips - top
    bar, tool rail or status bar - clears focus from all tabs. With no focused
    tab zoom (wheel/pinch/shortcuts/zoom cluster/menu/Fit modes, same relative
    step) applies only to the active tabs of visible panes in the originating
    window (hidden tabs and other windows stay put; a pop-out's unfocused zoom
    affects only its active tab), while layout Scroll/Pages and scroll direction,
    rotate left/right (same
    rotation step) and rail tool/colour buttons apply to every open tab.
    Navigation (reading-ribbon
    slider/ticks/bookmark jumps, page prev/next, typed page jumps, Home/End,
    PageUp/PageDown) applies to every open tab of the displayed main tab's
    document only; tabs of other documents stay put unless focused explicitly.
    When unfocused, the top bar page navigator/zoom % and status bar ribbon/page
    values show that document's main tab viewer; focused/active tab otherwise. A
    pop-out window scopes commands to its own tabs if focus is in another window.
    Selecting a mark row in the Marks drawer follows the same focus rule: with
    a focused tab only that tab jumps to and pulses the mark; with no focused tab
    every open tab showing that mark's document (main + pop-outs) jumps to and
    pulses it, skipping tabs on other documents.
    Undo/redo is one chronological app-wide history (`src/history.rs`): shared
    mark edits, scoped view snapshots (the exact tabs an action changed; all-tab
    actions undo on all those tabs), workspace tab layout snapshots
    (`HistoryEntry::Tabs`: opening/closing/duplicating tabs, drag move/reorder/
    split, pop-out/dock, pop-out tab duplicate/reorder, AI new-chat `+` next to
    its source tab, AI chat visibility toggle — restoring the exact previous
    workspace/closed PDF+AI tabs one entry per user action), and tab/workspace
    selection changes (active pane/tab, pop-out active tab and `zoom_focus`;
    always recorded). Selecting a tab is undoable, so all-tab zoom → all-tab
    navigate → click a tab → focused zoom undoes as focused zoom, tab selection,
    all-tab navigation, all-tab zoom. Continuous wheel/pinch zoom and ribbon
    scrubbing coalesce lazily without a timer (same tab set merges until another
    action, selection, click, non-zoom scroll, key press or undo/redo closes the
    gesture). Simple scrolling is not recorded. "Undo/Redo applies on" gates
    Marks, Zoom, Navigation, Layout, Rotation and Tabs (unchecked categories are
    not recorded and their entries are pruned); adding/removing marks, drawer
    toggle and fullscreen stay document/global actions on the active tab/window.
    Clicking controls/settings keeps focus.
  - Inactive tab: transparent, `muted` `ui` 12.5 title; hover wash `hover` +
    `ink`; dragged tab gets `pressed` wash. A floating `surface` ghost chip with
    a hairline and the title follows the pointer while dragging.
- **Tab drag & drop:** drag a tab within its strip to reorder, drop it in another
  pane's strip to move/insert, drop in the centre of a pane stage to move it
  there (source pane collapses when it becomes empty), or drop on a stage edge
  band (outer 25%, `DROP_EDGE_FRACTION`) to split that pane on that side. While
  dragging, the drop preview is painted over the panes: a 2 px `accent`
  insertion line in strips; a 2 px `accent` border + translucent `accent_soft`
  fill over the target stage half for edges, or over the whole stage for centre;
  dropping outside the window creates a new OS pop-out window with the tab
  (refused when it is the last tab in the main workspace, so at least one tab
  always remains in the main window; a toast explains it, and restored/remapped
  layouts bring one tab back to the main workspace).
  Right-clicking the tab itself (never the page stage) opens a 190 px context
  menu (`popover_frame`, 28 px `menu_item` rows with icons): PDF side tabs and
  AI tabs offer **Close tab**, **Close other tabs** (when another closable tab
  exists in the strip) and **Close all tabs** above Duplicate tab (PDF only);
  the crowned main tab never offers Close tab, though it can Close other tabs /
  Close all tabs for the strip's closable tabs; the robot presentation tab has
  no menu. Close other tabs keeps the right-clicked tab and makes it active;
  both bulk actions affect only the originating pane or pop-out window, skip
  the unclosable main/robot tabs, and undo as one step. Duplicate copies the
  view (page, zoom, layout, rotation, scroll position, tool) into a regular
  closable side tab right after the source in the same pane/pop-out, over the
  same shared document. `Ctrl`+`Tab` / `Ctrl`+`Shift`+`Tab` step forward /
  backward with wrap-around through every tab in comic reading order: main
  panes sorted top-to-bottom then left-to-right from the split layout (a 2x2
  grid reads TL, TR, BL, BR), tabs in each strip left-to-right, then related
  pop-out windows after the main workspace (sorted top-left to bottom-right,
  strip order inside each). Switching to a tab in another window focuses that
  window; changes are undoable selection steps.
- **Pop-out windows:** in-process `ViewportBuilder` immediate OS viewports
  sharing the same `Document`s/caches. Each has its own 32 px tab strip (no `+`),
  top bar (`TOPBAR_HEIGHT`, no wordmark or Marks drawer toggle; title, page
  navigator, undo/redo, zoom cluster/menu, full screen), left rail, status bar
  and stage. An AI tab in a pop-out window uses only its 32 px tab strip, chat
  and composer (no PDF chrome and no separate AI top bar). Their tab strips
  support reordering and dock-back by dragging a tab outside the window (or
  closing the window docks main tabs back); bounds are persisted and restored.
- **Shell focus:** the active pane of the main workspace drives the single top
  bar, status bar and keyboard shortcuts. When that pane's active tab is a PDF
  the shell shows PDF chrome (page navigator, PDF zoom/menu, Marks, reading
  ribbon); when it is an AI tab it shows AI chrome instead (conversation title,
  transcript zoom/menu, "AI chat" status bar; see AI tab below). The top bar and
  status bar keep the same fixed heights so the stage rectangle stays constant.
  Clicking any
  pane stage or tab activates that pane (and the clicked tab). The
  remaining panes still render with their own view state; marks/undo/notes are
  shared live through the document. Closing the last tab in the main workspace
  returns to the library; pop-out windows keep running until closed/docked.
- **Shared `Document`:** one in-memory `Document` per normalized PDF path
  (`src/document.rs`) owns book info, marks, mark-history routing into the
  app-wide 100-step history (`attach_history`), dirty/save
  state, LRU page texture cache, 64-page text cache and failed sets. Every tab,
  pane and pop-out view shares it via `Rc<RefCell<Document>>`; opening the same
  PDF again reuses it without re-reading, probing, re-parsing or duplicating
  caches. Views only keep per-tab camera/tool/transient UI state.
- Workspace state (split tree/ratios, panes/tabs/active tabs, active pane, pop-out
  windows/bounds and each tab's path/page/zoom/layout/rotation/scroll direction) persists to
  `workspace.json` in the data folder and restores on launch only when Settings
  → Reading → **Remember tabs and splits for each book** and **Reopen last
  session on launch** are both on (the launch switch defaults off, so launch
  always starts in the Library); missing/failed files are dropped with a toast.
  With **Memory → Load Library tabs on demand** on, restored workspace and
  per-book layout tabs start metadata-only so only visible PDFs load at first
  paint; hidden tabs load when selected. Off by default loads all restored
  tabs immediately.
  Remember tabs also snapshots each Library PDF's own
  tabs/splits/pop-outs/pages in SQLite (`book_layouts`): opening that
  PDF from the Library restores its saved layout and replaces the workspace.
  Quick-opened external PDFs stay untracked until added to the Library.
  With Remember tabs off the app starts at the Library, opens single fresh views,
  and discards/stops updating stored layouts.

**Library**

- Left sidebar 204 px (surface): app icon tile (24 px) + `jpdf` wordmark in
  `ui_bold` 22 px, primary **Quick open** button (no ellipsis; accent, radius 4;
  no printed shortcut hint, tooltip names `Ctrl+O`), nav items **Library** and
  **Settings** (active = accent-soft + 2 px accent bar + accent icon/text; no
  Workspace row). The viewer top-bar wordmark returns to the library without
  closing open tabs.
- **Real folder source of truth:** the page mirrors `Documents\jpdf\Library`
  (`$JPDF_DATA_DIR\Library` when set): real subfolders, PDF copies and Windows
  `.lnk` shortcuts (created/read through Shell Link COM, no extra crates);
  unsupported files are ignored. Manual Explorer edits appear automatically (rescanned
  about every 800 ms while the Library is visible) and via Refresh in the
  right-click menu. Manual Refresh (Library and tab picker) and automatic
  external-change refreshes flash the grid: items disappear for 100 ms (header
  and scroll height stay put) and reappear refreshed; other mutations refresh
  without the flash.
- **Minimal header:** constant 102 px height across Folders / All books (no grid
  jump when toggling): a 24 px `Library` title row (clickable to return to the
  root when inside a folder or in All books; hover `accent_text`), then a canvas
  row 10 px lower than before (16 px below the title bottom) aligned to the
  grid's visual bounds (`library_grid_metrics` slot padding).
  Breadcrumbs start at the first folder column; the quiet count ("0 items"/
  "1 item"/"N items" in folders, "0 books"/"1 book"/"N books" in All books) sits
  12 px after the breadcrumb (or at the canvas start when no crumbs are shown);
  the `Folders` / `All books` segmented control ends the canvas row. No back
  button, top-right action buttons or Refresh icon.
- **Breadcrumbs:** shown only inside a folder in Folders view (`nav.len() > 1`,
  hidden at the root and in All books), on the canvas row starting at the first
  folder column (`library_breadcrumbs_ui`) — no `Library` crumb: `New folder`,
  `Folder › Subfolder` at 12 px with small `ChevronRight` separators (16 px
  slots). Earlier segments are `muted` `ui` links (hover `accent_text` + pointer,
  or `accent_text` + `accent_soft` wash while a dragged selection hovers them) that
  truncate the navigation back to that folder; dragging a selection over an
  ancestor crumb opens that folder immediately while the drag stays active (ghost
  and item stay in hand). Releasing anywhere else in folder view outside a card
  (empty canvas, header, crumb row) moves the selection into the open folder;
  dropping into its own parent is a no-op. The drag-hover latch stays held until the pointer
  leaves the crumb row (or the drag ends), so reflowed `…` trails cannot cascade.
  The current folder is `ui_medium` `ink` (truncated to the available width
  before the count/toggle). Overlong paths keep trailing folders with a leading
  `…`. The same row is embedded in the tab `+` popup.
- **Folder view:** grid of column slots (min 168 px, max 5 columns, cap 214 px):
  the managed Recents folder always first, then other folders in the current
  folder's hidden `.jpdf-order` order (unranked/new folders follow alphabetically),
  then PDFs in that same order file's rank (unranked PDFs follow alphabetically;
  folders always stay before files). Visual items use 78% of the
  slot width (the old folder size): folders are landscape open-folder
  illustrations (`paint_library_folder`) — tabbed `surface` back, hollow `desk`
  interior, front flap; empty folders show the hollow opening, non-empty folders
  show up to 3 paper covers peeking out behind the flap (rendered covers, or
  paper + accent rule while rendering; previews collected recursively up to 3);
  folder height is 0.82 × width, lower flap top at 64% of folder height, with
  larger 1/2/3-cover spreads so covers stay legible. PDF covers are 3:4 paper at
  the same visual width (no longer 214 px wide) with aspect-fit rendered covers,
  `paint_library_card_shadow` 3-step shadow, title/meta and progress bar.
  Row heights = tallest visual in the row + 82 px text; visuals sit on a shared
  shelf bottom, and titles (`paint_centered_clamped`, `ui_medium` 14 px, 2 lines
  max), meta (`paint_centered_truncated`, 11.5 px) and the progress bar are
- **Selection and marquee:** single-click selects a card (plain replaces, Ctrl
  toggles, Shift selects the inclusive range from the anchor, Ctrl+Shift adds a
  range); double-click enters a folder or opens a book. Dragging from empty grid
  space draws a Windows-style selection rectangle (`pal.accent` 1 px border with
  translucent fill) and live-selects intersecting cards; Ctrl/Shift keeps the
  base selection. Hovering an unselected card paints the same rounded tile with
  `hover` fill + 1 px `hairline` border (`paint_library_card_tile`); selected
  cards switch to an `accent_soft` fill + 1 px `accent_soft_border` tile (4 px
  radius) visually centered around the visual, title and meta line (including
  the progress bar when shown). Right-clicking an
  unselected card selects only it; right-clicking a selected card keeps the
  selection for the shared menu; right-clicking empty space clears the selection
  and opens the background menu. Del opens the selection's delete confirmation.
  Hovering a folder or file gives the
  same 1 px `muted` outline and deeper shadow. Shortcuts carry the 22 px
  `surface` badge with `ArrowUpRight` bottom-left. No hover delete buttons.
- **Right-click menus** (`Popup::context_menu`, 220 px, `popover_frame`, 28 px
  `menu_item`s with icons, plain labels without trailing ellipses): empty space
  in folder view → Refresh (Refresh), New folder (FolderPlus), divider, Import
  file (BookOpen), Import folder (FolderOpen); inside Recents only Refresh.
  Refresh and automatic external-change refreshes hide the grid items for
  100 ms and repaint the refreshed grid; the header and scroll height stay put.
  Empty space in All books → Switch to folder view (Folder). Single folder or
  book cards → Open first (FolderOpen / BookOpen; hidden for missing items), then
  Show in File Explorer (FolderOpen), Rename folder (PenLine) for folders /
  Rename shortcut for PDF shortcut cards, or Reset book progress (Undo) for
  books, then a divider and Delete
  folder/Remove shortcut (folders; hidden for Recents) or Delete (Trash; books);
  in All books also Show in folder view (Folder) after Open. A multi-selection
  opens one shared menu with only eligible actions: Reset book progress when
  every selected item is a book, Delete unless the managed Recents folder is
  selected (when nothing is eligible no menu opens). Delete/reset open confirmation
  modals (Delete/Reset + Cancel); batch selections read "Delete N items?" /
  "Remove N shortcuts?" and name the items, reset reads "Return N books to page 1
  next time they open."; Delete book on a shortcut explains the
  original stays; Reset progress returns the book to page 1 and keeps marks,
  and also resets stored layout pages/live tabs. Inside a folder-shortcut target
  view modifying actions are greyed (`faint`) with `menu_item_disabled` rows;
  hovering shows the tooltip "Enable changes inside folder shortcuts in Settings
  → Library." until the setting is enabled, while the shortcut card itself can
  always be removed/renamed as a `.lnk`.
- **Inline folder naming/rename (Windows-style, no modals):** New folder creates
  `New folder` (unique) on disk immediately, then the folder card title becomes a
  focused 26 px input (`input_bg`, `accent` 1 px border, `ui_medium` 13.5) with
  the current name selected; Enter or clicking outside commits, Esc cancels back
  to the on-disk name, validation errors toast and keep the editor focused with
  the text selected. Drag-grouping opens the same inline editor on the new
  folder. Folder context menu Rename folder starts it prefilled. Typing edits
  live; other card clicks/navigation and context menus are suppressed while
  editing so an outside click only commits.
- **All books view:** every PDF recursively under Library (deduplicated by
  target, sorted by name), using the same shared-width paper cards with centered
  titles/meta; double-click opens the book's workspace, single click and
  Ctrl/Shift/marquee selection work like folder view, and Show in folder view
  navigates folder view to its containing folder (including Recents when shown).
- **Import and drag & drop:** native pickers then Settings → Library → **When
  importing** ask prompt (Add shortcut / Copy) or automatic behavior. Drag & drop:
  a chip follows the pointer (`item name` or `N items` for a multi-selection);
  valid target gets a 2 px accent border; drop a selection on a folder card to
  move every item inside; drop on a non-selected PDF card to create `New folder`
  containing the whole selection + that file and start the inline rename editor
  on the new folder. Folders are draggable too (not Recents or missing
  folders and PDF shortcut cards): hovering in the grid outside cards shows a
  2 px accent insertion bar at the nearest slot of that kind; dropping writes the
  combined on-disk order (excluding Recents) to `.jpdf-order` in the open folder
  (a multi-item selection of the same kind inserts as one block in visible
  order; folders always sort before files); dropping a folder on another
  folder card moves it inside. Hovering an ancestor crumb while dragging a
  selection opens that folder immediately and releasing elsewhere in folder view
  moves the selection into the open folder (same-parent drops are no-ops).
  Rename keeps a ranked folder's slot and delete/move removes it from the source
  order file. Batch move/group/delete toast counts the affected items.
- **Recents:** managed `Recents` folder in the root holds shortcuts to PDFs
  opened outside the Library (Quick open / `Ctrl`+`O`, file drop, Windows
  double-click, Quick open in the tab popup) and is always the first folder in
  the root regardless of `.jpdf-order`. Nothing can be imported, created
  or dragged into it; items are shortcuts, context menus hide deletion of the
  folder itself, empty state "No recent files yet". Settings → Library → Recents
  folder hides it and stops adding shortcuts while the real folder and shortcuts
  stay intact.
- **Open panel (`+`):** `egui::Modal` sized to the window (content up to 1040 px
  wide / 720 px tall, 20 px inner margin, 6 px radius, popover shadow) with a
  compact `ui_medium` 20 px heading "Open PDF in new tab" above the shared
  Library browser (same header, full folder illustration/cover cards at main
  sizes, Folders / All books toggle, drag/drop, right-click menus, dialogs
  stacked above). Footer: Quick open (Secondary, FolderOpen; no ellipsis) left,
  Cancel (Ghost) right. Double-click a PDF opens it in a new tab and closes the
  popup; double-click a folder navigates; single click, Ctrl/Shift, the marquee,
  shared context menus and Del work as on the Library page. Import file accepts
  several PDFs, imports all and opens each in a new tab; Import folder/New
  folder/Refresh/delete/reset work inside the popup. The same modal is the Add
  to Library destination picker (heading "Add to Library" + muted `Choose a
  folder for "<name>"`, footer Primary Add here + Ghost Cancel; starts in the
  current Library page folder; disabled in Recents/shortcut targets without
  changes enabled). Esc or Cancel closes. The first `+` of a session starts in
  the folder the Library page is showing; later `+` presses start at the last
  picker folder this session (fallback: active book's Library folder).
- Empty states: quiet centred block — 44 px app icon / icon, `ui_medium` 21 px
  title, muted hint "Right-click to import a PDF or create a folder." (Recents:
  "No recent files yet"; All books: "No books yet"). Header count reads "0
  items" / "1 item" / "N items" (or "0 books" / "1 book" / "N books").
- Double-clicking a Library folder enters it; double-clicking a PDF card opens
  its workspace (restoring the book's remembered layout and replacing the
  current workspace); single click selects. Recents alone never establishes
  Library membership. In the `+` picker, Quick open and Recents both add to
  the active pane. Regular window Quick open of a PDF already in the
  Library (stored there or the target of a non-Recents Library shortcut)
  behaves exactly like that double-click. Quick open of an external PDF
  replaces the workspace with a single crowned tab ignoring Remember
  tabs/splits, adds a Recents shortcut, and shows a 30 px Secondary `Add to
  Library` button next to the book title (hidden when the file is already in the
  Library). Each window follows its active PDF, including pop-outs. Clicking
  opens the destination picker in the main window. Add here keeps the tabs,
  splits, focus and crown in place, rebinding the open document,
  DB record, layouts and conversations to the copied Library path in Copy mode
  (or tracking the original in Shortcut mode) so page, view, marks and progress
  survive; Remember tabs/splits then keeps tracking it.
- **Settings is a page, not a modal window**: same sidebar (Settings active),
  "Settings" heading in `ui_medium` 24 px unchanged (no subtitle), centred column
  (max 680 px), groups as flat panels (radius 4, hairline, no shadow) with 60 px
  hairline-separated rows: title (ui_medium 13.5) + caption (ui 12 muted, single
  line, truncated with tooltip-free ellipsis at the minimum window) on the left,
  right-aligned control on the right. Directly under the heading sits a compact
  right-aligned search field (170×30 px at full column width, 150–170 px
  responsive, starting around the column's 3/4 mark and ending at its right
  edge; `input_bg`, radius 4, `hairline_soft` border turning `accent` when
  focused, muted "Search settings" hint 12.5 px, Search icon and an X clear
  button when nonempty) that filters rows across all groups as you type with
  case-insensitive multi-token matching over group, title, caption and hidden
  keywords; matching panels keep only matching rows with the divider on the
  last visible row, empty groups collapse, and no matches shows a centered
  Search icon, "No settings match.", "Try another search or clear the field."
  and a Ghost "Clear search" button while the footer stays. The query clears
  when leaving Settings.
  - Reading: switches Reopen where I left off, Remember view for each book,
    Remember tabs and splits for each book (all on by default), Reopen last
    session on launch (default off), **Undo/Redo
    applies on** multi-pick button (caption "Choose which actions undo and redo
    restore.": 220×30 secondary-style button summarizing all/selected categories,
    opening a 224 px popover of 28 px `check_item` rows with 14 px radius-4
    checkboxes on the right for Marks, Zoom, Navigation, Layout, Rotation, Tabs —
    all checked by default; rows toggle in place), Default zoom
    segmented (Fit width / Fit height / 100%; Fit height default), Default layout segmented (Scroll /
    Pages), Default scroll direction segmented (Vertical / Horizontal, default
    Vertical). Captions: "Jump to the last page you were reading.", "Restore zoom,
    layout, rotation and scroll direction per book.", "Reopen each book with its
    tabs, splits and pop-outs.", "Restore open tabs, splits and pop-outs at
    launch. Off starts in the Library.", "Choose which actions undo and redo restore.",
    "For new books, and when a book has no saved view.", "Continuous scroll or one
    page at a time.", "Direction for Scroll layout in new books."
  - Library: When importing segmented (Ask every time default / Shortcut / Copy;
    caption "Ask every time, add a shortcut, or copy into the Library folder."),
    Recents folder switch (default on; "Collect shortcuts to PDFs opened from
    outside the Library."), Allow changes inside folder shortcuts switch (default
    off; caption "Delete, move, rename or import files inside folder shortcut
    folders."), and Library folder row (path caption + Secondary "Change"
    button opening a folder picker, then the 430 px confirmation modal "Change
    Library folder?" with `No` / primary `Yes` and a "Move current content to
    the new path" checkbox default on).
  - Marks: Group marks by segmented (By mark / By page; default By mark; shared
    with the Marks drawer toggle) and a Multiple bookmarks switch (default off;
    keeps more than one bookmark per book).
  - AI: four rows — `Providers` (quiet single-line summary caption:
    "No providers connected." / "ChatGPT plan connected." / "OpenCode Go
    connected." / "ChatGPT plan and OpenCode Go connected." / "ChatGPT plan
    needs sign-in."; right-aligned Secondary "Manage providers" button opening
    the AI providers subpage; inactive/disconnected leftover ChatGPT
    registrations don't count), `Default model` (236 px secondary-style
    dropdown opening a 292 px scrollable model popover grouped by provider with
    `Name` + `Images` / `Text` caption and a Ghost "Refresh models" action),
    and `Default effort` (caption "Used for new AI conversations when the model
    supports it."; 160 px same-style dropdown showing Auto or the friendly
    effort label, opening a 176 px popover of menu rows: Auto + the efforts
    reported by the selected Default model in canonical order Minimal, Low,
    Medium, High, Extra high, Max then custom names, checked current; empty
    state "No effort options reported for this model."; disabled/greyed with
    hover tooltip "Choose a default model first." when no default model is
    selected; changing Default model clears an unsupported effort; stored as
    `Settings.ai_default_effort`, empty = Auto and seeds new drafts only when
    the draft's model matches the selected Default model and reports that
    effort), and `Custom instructions` (caption "Extra guidance for chat,
    presentations and quizzes." plus Secondary "Edit" opening the Custom
    instructions subpage).
    Connecting Go verifies the key against models + usage before saving.
  - AI custom instructions subpage (in-page Settings screen, not a modal; same
    sidebar, 680 px centred column, vertical scroll): Ghost "Back to settings"
    (`ChevronLeft`) above the `ui_medium` 24 px "Custom instructions" title +
    muted 12.5 px tagline "Extra guidance for chat, presentations and quizzes.";
    one flat `settings_panel` with 14 px inner margin containing three
    `input_bg` multiline fields (General, Presentation, Quiz) with `ui_medium`
    labels, muted captions, `None` hints and 14 px gaps; changes save
    automatically (footer note "Changes are saved automatically and apply to
    the next AI reply.").
  - AI providers subpage (in-page Settings screen, not a modal; same sidebar,
    680 px centred column, vertical scroll): Ghost "Back to settings"
    (`ChevronLeft`) above the `ui_medium` 24 px "AI providers" title + muted
    12.5 px tagline "Connect providers and review usage."; Back (or the sidebar
    Settings row) returns to the main Settings page. One flat panel per
    provider (`settings_panel` + `setting_row` + 14 px-padded body):
    - `ChatGPT plan`: connected + plan usage enabled — `<email> — ChatGPT plan
      usage enabled` with Secondary "Disconnect" (Manage usage moves to the
      note row); connected with
      sharing disabled — `<email> — plan usage disabled` with Secondary
      "Disconnect" and Primary "Enable plan usage"; disconnected or reauth
      required — "Use your ChatGPT Plus or Pro plan in jpdf." (or "Sign in to
      use your ChatGPT Plus or Pro plan.") + Primary "Continue with ChatGPT";
      pending sign-in — "Waiting for browser sign-in. Finish in your browser."
      + Secondary "Cancel"; inline danger error line on failure. A muted 12 px
      body row: "ChatGPT plan usage isn't available through the API. Use
      Manage usage to open ChatGPT settings." with a right-aligned Ghost
      "Manage usage" button when plan usage is enabled (opens
      `chatgpt.com/settings/usage`); plan usage is not exposed via the API, so
      there are no invented meters.
    - `OpenCode Go`: disconnected — "Use your Go subscription with a personal
      API key from the OpenCode Console." with masked `input_bg` key field
      (`oc_sk_...`) + Secondary "Connect" (disabled "Checking…" while busy) and
      inline danger key error; connected — "Connected with a personal API key.
      Usage counts toward your Go allowance." + Secondary "Disconnect" and a
      14 px-padded body with three 5 px radius-2 meter bars (5-hour limit,
      Weekly limit, Monthly limit; accent fill, danger when limited, "N% used"
      / "N% used · limit reached"), plus "Loading usage…" and inline error
      states.
    - Both panels end with a `Models` settings row (same 220 px multi-pick
      dropdown as `Undo/Redo applies on`): summary "All models" / "None" /
      comma-separated enabled names opens a 224 px popover of `check_item` rows
      for the provider's models (toggled in place inside a 320 px-max vertical
      scroll list with the Ghost "Refresh models" button pinned below; loading,
      error and "No models available." render inside the popover). Unchecked
      models are hidden from the composer and Default model pickers and from
      automatic model selection. Disconnected/not-ready providers show a
      disabled "No models" button with a caption explaining what to
      connect/enable first.
  - `@presentation` / `@quiz` cards in the AI transcript reuse the same flat
    surface + 1 px hairline + radius 4 panel, `Robot` accent icon header, muted
    meta line and standard buttons:
    - Presentation card: deck title, "Slide N of M · Page P" (or "Finished ·
      Page P"), optional slide title, Markdown explanation and footer Previous
      / Next (Done on the last slide; Replay + Previous after finishing).
      Text highlights and focus are resolved from exact `get_page_layout`
      block/line IDs; freeform rectangles are only for non-text regions.
      In-progress presentation drafts are persisted after every accepted slide
      batch or `presentation_update_slide` replacement and resumed on the next
      message after a failed/cancelled turn or restart.
    - Quiz setup card: title + "Quiz", scope/instructions Markdown and the
      always-visible Primary "Start quiz" button. The backend creates the first
      attempt when the authoring turn ends and starts question 1 as a hidden
      turn automatically; the attempt card shows "Preparing the first question"
      until question 1 arrives, then the next question starts prefetching
      silently.
    - Quiz attempt card: title + "Question N of M" / "Finished · N of M
      correct" (plus skipped count), Markdown question, optional 2 px-radius
      PDF images, free-text `input_bg` field (no helper caption) or 4 px
      Markdown/LaTeX option
      rows with 14 px check squares (selected accent-soft + check), Primary
      Submit and Secondary/Ghost Skip. Submitted answers show a 4 px
      `Your Answer:` box tinted `success_bg` / `success_border` with a
      top-right green (`success`) `Correct` + Check, or `danger_bg` /
      `danger_border` with top-right red (`danger`) `Wrong` + X (neutral
      `surface_alt` / `hairline_soft` while grading or skipped). Correct
      enables Next; wrong shows per-choice feedback hint (or the selected
      option's explanation) below the box with Secondary "Try again" / "Show
      answer" and Ghost "Skip". A small functional loading row (accent `Robot`
      + `AcademicCap` icon with three stepping dots, 90 ms repaints) shows only
      "Checking your answer" while free-text grading runs or "Preparing the
      first question" while an attempt has no question yet; background
      next-question prefetching is silent and never shows "Preparing the next
      question". Footer Secondary Previous / Next and Ghost
      "Finish quiz" (or "Finished" label and Previous/Next in review). Finished
      attempts collapse to a one-row summary card (Robot icon, title, score +
      skipped count, Secondary "View Attempt"); expanding shows the saved
      review with Previous/Next and Ghost "Hide attempt". Reviews and end
      states use the same tinted `Your Answer:` box with the user's actual
      answer (chosen option text for multiple choice, typed answer for
      free-text; Skipped / No answer when absent) and its top-right Correct /
      Wrong status. Free-text review also keeps hint, canonical answer and
      explanation; multiple-choice end states (after "Show answer" and in
      finished review) show the "Choices" breakdown with each option's
      explanation, a red (`danger`) X on chosen wrong options, a green
      (`success`) Check on correct options and a muted X on unchosen wrong
      options.
  - Appearance: Theme segmented (System / Light / Dark) — changes apply and persist
    immediately.
  - Memory: Page cache log slider (64–2048 MB, step 16, readout box "N MB");
    **Load Free Workspace tabs on demand** switch (default on) and **Load
    Library tabs on demand** switch (default off), both captioned "Load only
    visible PDFs when restoring tabs." Restored hidden tabs are metadata-only
    until selected; the requested/visible PDFs load immediately and active
    panes/pop-outs stay readable. Search keywords include lazy, restore,
    session, hidden, background, RAM.
  - Windows (Windows builds only): "Default PDF app" / "Open Windows Default apps
    to choose jpdf for PDF files." / secondary button "Set as default" with the
    `ArrowUpRight` icon. Clicking calls `shell::open_default_apps()` — Windows does
    not let apps set a default handler silently, so this opens Settings → Apps →
    Default apps → jpdf for the user to confirm.
  - Updates: "Check for updates" / "Version {APP_VERSION} · checks GitHub at launch and
    from here." / secondary button "Check for updates" (disabled "Checking" while
    a check runs). This is the only manual update control; there is no button on
    the library or sidebar. The automatic check runs 500 ms after launch, quietly.
  - Footer: secondary "Reset to defaults" button + "Library file · <path>" in muted
    11.5 px (truncated; full path on hover).
  - The Settings page is reachable from the home sidebar (the wordmark returns to
    the library, where Settings lives).
- **AI tab**: a workspace tab kind (per-pane 32 px tab strip, drag to
  reorder/move/split/pop out, closable, restored from `workspace.json` with its
  conversation id and per-tab `zoom`). Rail Chat and `C` toggle all AI chat tabs:
  visible tabs (wherever their panes sit and in any pop-out AI windows) hide
  while staying alive, and toggling again restores the exact original layout
  (splits, panes, ratios, tab order, active pane/tab/`zoom_focus`, pop-out
  windows/bounds/slots) and the same tabs rather than creating new ones or
  regrouping into one dock; with none open they open a fresh draft chat. Hidden
  tabs are saved as `hidden_ai` in `workspace.json` (full original + stripped
  workspaces) and stay hidden after restart until toggled back; closing the last
  main PDF tab discards them. Selection-bar "Ask AI" and the Ask-region tool
  restore hidden tabs, open a fresh chat and send the crop/prompt. New AI chats
  open in a single full-height docked AI column spanning the far right edge of
  the main workspace: an existing right-edge AI-only column is reused, otherwise
  the whole layout is wrapped in a horizontal split with the old workspace on
  the left and the AI pane on the far right (never the active pane when another
  pane sits further right, and never nested inside a vertical sub-split/row).
  The dock takes half of the rightmost pane's width when created fresh (or keeps
  a relocated AI-only pane's width). Once open, AI tabs can be freely dragged/
  split/moved anywhere and restored workspaces preserve that exact layout (no
  automatic re-docking). The pane tab-strip `+` on an AI tab starts a fresh
  unsaved draft conversation in a new AI tab right after the source tab in its
  current pane (or pop-out) without moving/re-docking the source tab (new
  conversation/session ids, default model/effort, empty history/composer;
  tooltip "Start a new chat"); PDF-active panes keep the Open PDF in new tab
  picker and pop-out AI strips hide `+`. There is no new-chat `+` near the model
  or composer. AI pop-out windows use only the 32 px tab strip, chat and composer
  (Ctrl+wheel zooms the transcript).
  When the active pane's active tab is an AI tab, the main window shows AI chrome
  at the same plane sizes: 48 px top bar with wordmark, conversation title,
  app-wide undo/redo, a 108 px `− 100% +` transcript zoom cluster (60%–250% in
  10% steps, persisted as `SavedAiTab.zoom`), AI zoom menu (`Actual size (100%)`,
  divider, `Zoom in`, `Zoom out`) and the full-screen toggle — no page navigator
  or Marks toggle. The 32 px status bar shows a `Chat` icon + "AI chat" on the
  left and the truncated book title on the right, with no rotate/layout/reading
  ribbon. Clicking the PDF pane restores the PDF chrome; an AI-only workspace
  (no PDF tab) keeps only a minimal 48 px `surface` wordmark bar. Zoom controls,
  zoom menu, `Ctrl`+wheel/pinch, `Ctrl`+`+`/`-`/`0` and keyboard scroll keys
  (`PageUp`/`PageDown`/`Home`/`End`, arrows) apply only to the focused AI
  transcript and never to the PDF pane; zoom scales transcript Markdown (body,
  headings, lists, quotes, tables, code, math), user text, reasoning and tool
  calls while the composer stays fixed. Scroll keys adjust the chat ScrollArea
  (clamped to its measured max offset; sticky-bottom suspended for explicit
  commands). Clicking empty chrome/status bar clears tab focus as elsewhere.
  New AI chats are in-memory drafts (`saved = false`, generated conversation +
  session ids) and do not appear in the conversations popover or SQLite until
  their first reply completes. On that first turn the agent offers the hidden
  `set_conversation_title` tool with a one-line prompt instruction; the model
  calls it with a 3–6 word title (sanitized to one line, ≤ 60 chars), it is
  suppressed from live/parsed tool rows, and `TitleSuggested` updates every tab
  of that conversation (no prompt-derived fallback; manual rename wins). On
  `Completed` the draft is inserted into `ai_conversations` with that AI title
  and saved with its history and AI mark proposals; if the first turn finishes without a
  title tool call, the agent performs one hidden title-only follow-up request
  before `Completed` so the draft still gets an AI title (never added to the
  visible history); cancelled/failed drafts stay unsaved.
  Duplicate tabs of one conversation keep the same history/title/saved state
  live across `HistoryUpdated`/`Completed`/title events; only one turn in that
  conversation may run at a time.
  The stage is `desk` with a 780 px content column (up to 240 px side padding):
  user turns are right-aligned `surface_alt` + `hairline` cards with 4 px radius
  and 10 px padding (plain `Align::Min` left-aligned text that keeps
  Markdown/LaTeX literal, newlines preserved, clickable attached-image thumbnails up
  to 220 × 180 that open the image lightbox, attached files as non-removable
  42 px `surface_alt` + `hairline_soft`
  chips with a 16 px `BookOpen` (PDF) / `FileText` icon, truncated 12 px
  `ui_medium` filename and muted 11 px `kind · detail` caption such as
  `PDF · 12 pages` / `Text · 4 KB`); assistant turns render plainly on the desk
  column (no card, border or inner padding). Each assistant turn is wrapped in
  one outer collapsible work section: while running `Working for Ns` (muted
  ui_medium 12.5 px, live ticking timer, closed by default; expanded shows the
  turn's `Reasoning` blocks, intermediate prose and tool call rows); after
  completion the final Markdown answer renders below `Worked for Ns`
  (expandable to the same work log; duration persisted as a local-only
  `jpdf_turn_timing` history item stripped from provider requests; turns without
  a timing item show `Worked`). When a turn used an AI mark-creation tool, a row
  sits below the reply: while the pending marks are spawned it shows a Primary
  `Confirm AI Marks` button next to a Secondary `Discard` button; if the marks
  were unspawned (after continuing the chat, closing the book or restarting) it
  shows a Secondary `View changes` button instead. Clicking View changes re-spawns
  the pending marks as real marks and swaps back to Confirm AI Marks / Discard.
  Confirmed renders bold `accent_text` "Confirmed"; Discarded renders bold muted
  "Discarded". Pending AI marks are visible in the viewer/drawer but excluded
  from SQLite until confirmed; Discard removes them as one undoable step. Inside work, reasoning sections are collapsible
  (`Reasoning`, muted 12 px, closed by default) and tool calls
  are collapsible rows (`Tool name · Done/Failed/Running…`, danger header on
  errors) whose body shows pretty JSON `mono` arguments and the result summary
  (or "Waiting for the tool result…"). Markdown: 13 px body, `ui_medium`
  heading hierarchy H1 24 / H2 20 / H3 16.5 / H4 14.5 / H5 13.5 / H6 13 px
  (H5/H6 muted), extra space before/after headings (H1 10+6, H2 8+4, H3 6+3,
  H4-6 4+2), 6 px paragraph spacing and 2 px list spacing; plain lists, block
  quotes (2 px `hairline` rule) and tables (hairline row rules); only fenced code blocks and display math blocks are `input_bg`
  wells with a 1 px `hairline_soft` border, 4 px radius and 10 px padding (`mono`
  12 px for code, centered 15 px math for `\[…\]` / `$$…$$`), inline code chips
  (`input_bg`, 1 px `hairline_soft`, 4 px radius), inline math (`\(…\)` /
  `$…$`) in the surrounding 13 px UI font with raised/lowered scripts and `mono`
  fallback glyphs for symbols Source Sans 3 lacks; links are `accent_text`.
  Assistant replies may include validated `jpdf-visual` blocks rendered with the
  same tokens: `statement` (large 22-30 px semibold takeaway in a flat
  `surface_alt` 4 px panel + `hairline_soft`), `cards` (1-3 muted tag / 14.5 px
  title / 12.5 px body columns, up to 12 items), `steps` (numbered `accent_soft`
  badges + cards, horizontal when 3 fit), `callout` (flat panel with full
  Markdown body) and `plot` (line/bar chart in a flat panel, `hairline_soft`
  grid, `accent`/`ink`/`muted` series, 10 px muted axis ticks, legend swatches).
  Invalid visual JSON falls back to a normal code block. Visual tool images
  (`show_pdf_image`, `show_web_image`) render under the final answer as flat
  `surface_alt` 4 px cards with `hairline_soft` border, clickable image (up to
  620 px wide / 420 px tall scaled), 12.5 px `ui_medium` ink caption and 11 px
  muted source line; multiple images stack vertically. Live turns stream into the expanded `Working for Ns` contents (intermediate
  Markdown body, reasoning, tool arguments and running/done tool rows) while the
  collapsed header shows only the arrow, `Working` and its timer. Transcript zoom
  (60%–250% per AI tab) scales all of these chat fonts and their Markdown vitals
  (headings, body, code/math wells, tables, quotes, lists, user text, reasoning,
  tool rows and Working/Worked headers), with the composer/chrome
  left at fixed size. Errors sit in a `danger_bg` + `danger_border` 4 px card with
  "Manage usage" (plan limit) and/or "Open AI settings" (auth/model) buttons
  (attachment errors share this card, joined by newlines).
  - **Conversations popover** (`conversations_popover_ui`, hosted by the
    composer's Clock Conversations button): 372 px outer `popover_frame` (360 px
    content, 6 px padding). Top: a 30 px `input_bg` search field (4 px radius,
    1 px `hairline_soft` / `accent` when focused, 14 px `Search` icon left,
    single-line 12.5 px `Search conversations` hint, 30 px X "Clear search" icon
    button when non-empty) matching titles and full message text live via the
    local SQLite `search_text` index (ranked exact title > title substring >
    content matches; snippets are a collapsed single-line muted 11.5 px excerpt
    around the first content match; title-only matches have no snippet). Below:
    vertical ScrollArea max 360 px of 2 px-gapped rows — 32 px normal, 46 px with
    a snippet. Every row is a full-row click target with 4 px radius; a 28 px
    left slot holds a 13 px `Check` in `accent_text` on the current conversation
    (titles always align at +28 px); fixed 30 px Rename (`PenLine`, "Rename
    conversation") and Delete (`Trash`, "Delete conversation") icon columns sit
    right-aligned with 4 px outer padding and are always registered. Hover paints
    a `hover` wash and updates the keyboard highlight (when the pointer moves);
    the highlighted row uses `accent_soft` fill + `accent_soft_border` hairline
    with `accent_text` `ui_medium` title. Keyboard starts on the current
    conversation (or first result), Up/Down moves it clamped (consumed before the
    search field so the caret never jumps), Enter opens the highlighted result,
    Esc closes; the popover resets search/highlight state when closed. Below the
    results (or empty state) sits a hairline divider and a 28 px full-width
    `New chat` menu row with a left `Plus` icon; clicking it closes the popover
    and starts a fresh draft conversation in the same tab (new id, session id,
    default model/effort, empty history/composer; keeps the tab, pane and split;
    refuses with the running-turn toast while a response is in flight). Empty
    states: "No conversations yet." / "No matching conversations.".
  The composer is a `surface` bottom panel with a 1 px top hairline and up to
  780 px content width. Its `input_bg` container (1 px `hairline_soft`, `accent`
  when focused, 4 px radius, 8 px padding) holds attachment chips (`surface_alt`,
  `hairline_soft`, 4 px radius: clickable 42 px image thumbnails with a 28 px X
  "Remove image", or compact file tokens with a 16 px `BookOpen` / `FileText` icon,
  truncated 12 px `ui_medium` name, muted 11 px kind/size caption and 28 px X
  "Remove attachment"; PDFs extracting show `Reading "<name>"…` and disable Send
  until ready), a multiline 13 px text box ("Ask about this book", 2 rows), and
  a compact 28 px footer row. Accepted steering messages appear below the
  Working/Worked section in the transcript as the user's right-aligned
  `surface_alt` bubble with a small `surface` + `hairline` "Queued" badge
  overlapping its top edge; when the agent consumes them they move above the
  single Working/Worked section as normal user bubbles (with `jpdf_steer_user`
  markers keeping the turn's work in one log). The composer no longer shows
  pending-steer chips. There is no provider/plan context line. Footer
  left: 28×28
  `Paperclip` "Attach files" icon button (native multi-select dialog: All
  supported files / Images / Documents and text; disabled while a turn runs), a
  compact model selector (`Provider / Model` in `ui` 12.5 px — muted "Choose
  model" or selected model in `accent_text`, `ChevronDown`; open state
  `accent_soft` tile; opens a 292 px `popover_frame` above, grouped by provider
  with `Images` / `Text` captions, current check, loading/error states and "Open
  AI settings" when no model is available), an optional effort selector when
  the selected model reports effort values (same 28 px / 12.5 px style, min
  56 px wide: label Auto muted or friendly provider value in `accent_text` such
  as Max or Extra high, `ChevronDown`; tooltip "Effort: Max" / "Effort: Auto
  (model default)"; open state `accent_soft` tile; opens a right-aligned 160 px
  `popover_frame` above with menu rows Auto + the model's provider-reported
  efforts in order, checked current; hidden for models with no reported
  efforts and dropped when the pane is too narrow for model + effort + Clock +
  Send; picking a value syncs every tab of the conversation and persists in
  `ai_conversations.effort`; changing models keeps a still-reported value,
  otherwise falls back to the Settings default when supported, else Auto), and
  a 28×28 Clock icon button
  (tooltip "Conversations"; opens the conversations popover above; no title
  text or chevron). Footer right: 28×28 Primary Send (signal accent,
  tooltip "Send", disabled accent_soft/faint) or Secondary Stop (tooltip "Stop")
  while a turn runs. For a visible running turn the footer reserves two right
  slots: Secondary Stop beside a Primary Send-icon Steer button (tooltip "Steer
  response (Enter)", disabled when the composer is empty or attachments are not
  ready); hidden quiz turns keep a single Stop. There is no new-chat `+` in the composer; New chat lives at
  the bottom of the conversations popover. Widths adapt and
  labels truncate so narrow 840×560 windows and split panes never clip. Below
  the footer, only danger "This model doesn't accept images." appears when an
  image is attached to a text-only model (which still accepts text/PDF files).
  Files can also be dropped onto an active AI tab
  or AI pop-out; images can be pasted with Ctrl+V. Empty/unconnected states use
  a flat `surface` setup card with "Open AI settings". First ChatGPT sign-in shows a 430 px
  `egui::Modal` ("You're using your ChatGPT plan", "Got it" Primary + "Manage
  usage" Ghost); rename/delete conversations use 430 px modals with 24 px
  padding, 6 px radius, `popover_shadow`. No pills, gradients, spinners or
  entrance animations.
  - **AI image lightbox**: clicking a decodable PNG/JPEG/WebP/GIF image thumbnail
    (transcript user turn, assistant reply image card, or composer attachment
    chip) opens a foreground `egui::Modal` over
    `pal.scrim` (`ai_image_lightbox_ui`, tracked per window/tab) showing the
    image fitted inside the current window with 32 px padding and capped at its
    native display size, 4 px radius + 1 px `hairline`. Content wraps the image
    tightly: clicking the image itself does nothing; clicking the dimmed backdrop
    outside it or pressing Esc closes. While open it blocks stage/PDF pointer
    input and keyboard/wheel shortcuts in that window; AI pop-out windows render
    it in the pop-out viewport. Undecodable or unsupported images keep their flat
    placeholder and are not clickable.
- **AI presentation overlays & Ask tool**: `@presentation` slide overlays are the
  only temporary overlays left; they are painted on the robot presentation tab's
  shared stage after marks using only tokens — rectangles use 2 px `accent`
  stroke + 8% accent fill with an optional `surface` label chip
  (`ui_medium` 11.5, `accent_soft_border`), highlights use 20% accent fills,
  notes use `surface` cards with `ui` 12 px `ink` and an `accent` hairline.
  They live only in the presentation robot tab and never enter the PDF or
  saved marks. The rail adds a 36 px `Chat` toggle button "AI chat (C)" (active
  while AI chat tabs are visible; hides/reopens all AI chat tabs) followed by a
  36 px `Scan` button "Ask AI about a region (R)" after Bookmark, both hidden
  (with their trailing hairline) when no provider is connected; the selection bar
  adds a Ghost "Ask AI" button with `Chat`; dragging with the Ask tool paints a
  1.5 px `accent` marquee with 10% fill, and the finished crop is rendered at
  up to 1400 px and attached to the composer with a page/region prompt.
- **Update modal** (`egui::Modal`): backdrop `pal.scrim`; surface panel at the
  window centre, 560 px wide, surface fill, 1 px hairline, 6 px radius, 24 px
  inner margin, single popover shadow. Header: `ui_medium` 22 px title left, 30 px close
  X right (all states except Downloading, which cannot be dismissed). Muted 12.5 px
  subtitle; flat notes well (`input_bg`, 1 px `hairline_soft`, 4 px radius, 12 px
  padding, 280 px fixed-height vertical ScrollArea, 12.5 px body text); muted
  info line; right-aligned footer buttons (Primary next to a Ghost "Not now" on
  the update prompt). States and copy:
  - "Update available" — `jpdf v{tag} · Installed v{APP_VERSION}` — release notes
    body (from GitHub; fallback "No update notes were provided.") — "jpdf will
    close briefly, install the update, and reopen." — **Download & restart**,
    Not now.
  - "Updating jpdf" — progress line in ui_medium 13 px (`0.0 / 19.5 MB · 0.0 MB/s`,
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
- **App icon**: a rounded tile with a red geometric J (#E5484D) and a baseline bar,
  drawn procedurally in `src/icon.rs` in two colour variants of the same geometry:
  dark (charcoal #181818 tile, white baseline) and light (inverted: white tile with a
  #C9C9C9 hairline ring, charcoal baseline; J stays red). The in-app wordmark
  (sidebar, top bar, empty state) uses the variant matching the active theme, the
  runtime window/taskbar icon is updated via `ViewportCommand::Icon` (ICON_SMALL)
  and, on Windows, `shell::sync_window_icon` sends `WM_SETICON` for both
  `ICON_BIG` and `ICON_SMALL` on every jpdf top-level window (main + pop-outs)
  whenever the theme changes or a pop-out window is created, so the taskbar
  icon follows live; and the multi-size `assets/jpdf.ico` (dark variant) is embedded into
  `jpdf.exe` and used by the Inno Setup installer, the `.pdf` file-type `DefaultIcon`,
  and Windows Settings → Default apps. No gradient, no sparkle, no generic book
  pictogram.

### 2.5 Interaction rules

- Tooltips on every icon-only control (name + shortcut where one exists).
- Menus: 28 px rows, 15 px icon, label 13 px, shortcut in mono 11 px on the
  right, check mark for toggles. Menus close on selection, Escape or outside
  click.
- Default zoom / layout captions updated as above; the Page cache caption is
  "Memory kept for rendered pages (more speeds up revisits)."
- **Status bar**: Rotate left button, layout switch (Scroll / Pages), Rotate right
  button; reading ribbon filling the middle (thin page-position track;
  knob at `(page-1)/(count-1)` showing the percentage inside; bookmark-logo
  markers click to jump; click or drag anywhere else on it to scrub straight to
  that page — in the live app the knob quantises to pages as you drag); status
  message right-aligned (priority: save error in danger → "Saving marks…" →
  "Marks saved" → notice → "Text selected · Ctrl+C copies" → empty). Status text
  truncates at 320 px with a hover tooltip for the full message.
- **Current page rule**: while scrolling, the current page is the one whose centre
  is nearest the viewport's centre along the reading axis (vertical centre in
  vertical Scroll, horizontal centre in horizontal Scroll; so focusing a mark
  near the top of a page no longer flips the indicator to the previous page).
- **Wheel & drag rules**: vertical Scroll applies the wheel directly; horizontal
  Scroll folds vertical wheel, horizontal wheel and `Shift`+wheel onto the
  horizontal reading axis; Pages ignores smooth panning and turns one page per
  wheel notch (lines/pages) or per accumulated 120 pt trackpad swipe, clamped at
  the first/last page. `PageUp`/`PageDown` scroll a viewport along the reading
  axis in Scroll and flip pages in Pages. Left-button drag pans from free space
  in Select tool; all existing tools/selections claim the pointer first.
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
2. Inter, Geist, Space Grotesk, Instrument Serif, Georgia or any new font not in the
   typography tokens; all-caps tracked labels; serif / italic accent words; warm
   cream, beige or terracotta chrome.
3. Emoji as icons or in copy. Icon tiles stacked above headings. Three-card
   feature rows. Stat rows. 01/02/03 step markers. Eyebrow badges above titles.
4. Radii outside {2, 4, 6}; pill-shaped containers; cards nested in cards;
   1 px border combined with a wide soft shadow on ordinary content.
5. Coloured left/top border stripes as decoration.
6. Colours, font sizes or spacing values not coming from `theme.rs` tokens.
7. Invented per-component hover/active colours (use token ramps).
8. Uniform density: every screen must have one clear primary element (screen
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
