//! Design tokens, typography and egui styling for jpdf.
//!
//! Identity: "Charcoal & Red" — a plain 2018–2020 desktop tool. Neutral gray
//! chrome on a slightly darker desk, near-black ink, one signal red, bundled
//! Source Sans 3 for every label and title, and Consolas for shortcut hints.
//! See `docs/UI_DESIGN.md` for the full rationale and the banned-pattern list.
//! Every colour and font used by UI code comes from this module; the tests at
//! the bottom enforce WCAG contrast for the token pairs the interface relies on.

use crate::storage::ThemePref;
use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, Stroke, TextStyle, Theme, ThemePreference, Visuals,
};

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    /// Stage behind the pages; also the background of library/settings pages.
    pub desk: Color32,
    /// Chrome planes: bars, rail, drawer, popovers, settings groups, sidebar.
    pub surface: Color32,
    /// Inset wells: segmented tracks, subtle fills, progress tracks.
    pub surface_alt: Color32,
    /// Text inputs.
    pub input_bg: Color32,
    /// Structural 1px rules and borders.
    pub hairline: Color32,
    /// Row separators and subtle rules.
    pub hairline_soft: Color32,
    /// Primary text, titles and active labels.
    pub ink: Color32,
    /// Body text.
    pub text: Color32,
    /// Secondary text and resting icons.
    pub muted: Color32,
    /// Disabled controls only.
    pub faint: Color32,
    /// Hover wash on surfaces.
    pub hover: Color32,
    /// Pressed wash.
    pub pressed: Color32,
    /// Signal red: primary buttons, active indicators, progress, focus.
    pub accent: Color32,
    pub accent_hover: Color32,
    /// Accent used as text/icon colour on surfaces.
    pub accent_text: Color32,
    /// Background of active items (tool, nav row, tab).
    pub accent_soft: Color32,
    pub accent_soft_border: Color32,
    /// Text/icons placed on an accent fill.
    pub on_accent: Color32,
    pub danger: Color32,
    pub danger_bg: Color32,
    pub danger_border: Color32,
    /// Positive feedback and correct quiz answers.
    pub success: Color32,
    pub success_bg: Color32,
    pub success_border: Color32,
    /// Focus pulse on annotations (attention signal, not decoration).
    pub amber: Color32,
    /// Text selection overlay.
    pub selection: Color32,
    pub scrollbar: Color32,
    pub scrollbar_hover: Color32,
    /// Shadow colour for the page sheet on the desk.
    pub page_shadow: Color32,
    /// Hairline around the page sheet.
    pub page_border: Color32,
    /// Paper white: page sheets, cover cards, the white ring on note pins. Pages
    /// stay white in both themes, so these uses need a constant token.
    pub paper: Color32,
    /// Ink drawn on top of note pins (sits on the user's note colour, not on a
    /// theme surface, so it is fixed in both themes).
    pub pin_ink: Color32,
    /// Eraser-hover strokes and outlines drawn on top of white page sheets.
    pub danger_page: Color32,
    /// Backdrop behind modal dialogs (dims the app without hiding it).
    pub scrim: Color32,
}

/// Layout measurements of the app shell (logical pixels). See
/// `docs/UI_DESIGN.md` §2.4.
pub mod metrics {
    pub const TOPBAR_HEIGHT: f32 = 48.0;
    pub const STATUSBAR_HEIGHT: f32 = 32.0;
    pub const RAIL_WIDTH: f32 = 48.0;
    /// Left chapters/outline navigation panel, between the rail and the stage.
    pub const CHAPTERS_WIDTH: f32 = 280.0;
    pub const DRAWER_WIDTH: f32 = 296.0;
    pub const SIDEBAR_WIDTH: f32 = 204.0;
    /// Per-pane tab strip above every viewer stage.
    pub const TABSTRIP_HEIGHT: f32 = 32.0;
    /// Gap between split panes; the divider hit target sits in the middle.
    pub const SPLIT_GAP: f32 = 6.0;
    /// Tab widths (the strip shrinks tabs toward the minimum when crowded).
    pub const TAB_MIN_WIDTH: f32 = 64.0;
    pub const TAB_MAX_WIDTH: f32 = 208.0;
    /// Close-button hit area inside a tab.
    pub const TAB_CLOSE_SIZE: f32 = 20.0;
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// Apply `alpha` (0..=1) to a color.
pub fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    let [r, g, b, _] = color.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        // "Charcoal" — the night theme.
        Palette {
            dark: true,
            desk: rgb(0x1A1A1A),
            surface: rgb(0x222222),
            surface_alt: rgb(0x2B2B2B),
            input_bg: rgb(0x181818),
            hairline: rgb(0x3B3B3B),
            hairline_soft: rgb(0x2E2E2E),
            ink: rgb(0xEDEDED),
            text: rgb(0xD0D0D0),
            muted: rgb(0x9C9C9C),
            faint: rgb(0x5E5E5E),
            hover: rgb(0x2E2E2E),
            pressed: rgb(0x393939),
            accent: rgb(0xC93A3F),
            accent_hover: rgb(0xB83237),
            accent_text: rgb(0xFF7A70),
            accent_soft: rgb(0x3A2123),
            accent_soft_border: rgb(0x5A3033),
            on_accent: rgb(0xFFFFFF),
            danger: rgb(0xF08A7B),
            danger_bg: rgb(0x3A1E1A),
            danger_border: rgb(0x623630),
            success: rgb(0x7AD69D),
            success_bg: rgb(0x1C3827),
            success_border: rgb(0x315C43),
            amber: rgb(0xE9A23B),
            selection: Color32::from_rgba_unmultiplied(255, 122, 112, 76),
            scrollbar: Color32::from_rgba_unmultiplied(237, 237, 237, 52),
            scrollbar_hover: Color32::from_rgba_unmultiplied(237, 237, 237, 110),
            page_shadow: Color32::from_rgba_unmultiplied(0, 0, 0, 130),
            page_border: rgb(0x3B3B3B),
            paper: Color32::WHITE,
            pin_ink: rgb(0x222A36),
            danger_page: rgb(0xE5484D),
            scrim: Color32::from_rgba_unmultiplied(0, 0, 0, 168),
        }
    } else {
        // "Charcoal" — the daylight theme.
        Palette {
            dark: false,
            desk: rgb(0xE4E4E4),
            surface: rgb(0xF3F3F3),
            surface_alt: rgb(0xE8E8E8),
            input_bg: rgb(0xFFFFFF),
            hairline: rgb(0xD0D0D0),
            hairline_soft: rgb(0xE0E0E0),
            ink: rgb(0x1E1E1E),
            text: rgb(0x333333),
            muted: rgb(0x616161),
            faint: rgb(0x9B9B9B),
            hover: rgb(0xE6E6E6),
            pressed: rgb(0xDADADA),
            accent: rgb(0xC62F28),
            accent_hover: rgb(0xAF2620),
            accent_text: rgb(0xB02A24),
            accent_soft: rgb(0xF7E2E0),
            accent_soft_border: rgb(0xEAC2BE),
            on_accent: rgb(0xFFFFFF),
            danger: rgb(0xA3231D),
            danger_bg: rgb(0xFBE9E7),
            danger_border: rgb(0xEFC5C1),
            success: rgb(0x1E6B3A),
            success_bg: rgb(0xE8F5EC),
            success_border: rgb(0xBDDCC8),
            amber: rgb(0xC98A07),
            selection: Color32::from_rgba_unmultiplied(198, 47, 40, 52),
            scrollbar: Color32::from_rgba_unmultiplied(30, 30, 30, 64),
            scrollbar_hover: Color32::from_rgba_unmultiplied(30, 30, 30, 120),
            page_shadow: Color32::from_rgba_unmultiplied(0, 0, 0, 56),
            page_border: rgb(0xC9C9C9),
            paper: Color32::WHITE,
            pin_ink: rgb(0x222A36),
            danger_page: rgb(0xC22B1F),
            scrim: Color32::from_rgba_unmultiplied(0, 0, 0, 88),
        }
    }
}

/// Shadow for floating surfaces only (menus, popovers, selection bar, modals).
pub fn popover_shadow(pal: &Palette) -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 4],
        blur: 12,
        spread: 0,
        color: Color32::from_black_alpha(if pal.dark { 104 } else { 34 }),
    }
}

/// Typography tokens. See `docs/UI_DESIGN.md` §2.2.
///
/// Every text face is bundled Source Sans 3 (Regular, SemiBold, Bold); shortcut
/// hints use Consolas when Windows provides it. Named families are registered
/// by [`install_fonts`].
pub mod fonts {
    use eframe::egui::{FontFamily, FontId};
    use std::sync::{Arc, OnceLock};

    const UI_MEDIUM: &str = "jpdf-ui-medium";
    const UI_BOLD: &str = "jpdf-ui-bold";
    const MONO: &str = "jpdf-mono";

    struct Families {
        ui_medium: FontFamily,
        ui_bold: FontFamily,
        mono: FontFamily,
    }

    fn families() -> &'static Families {
        static FAMILIES: OnceLock<Families> = OnceLock::new();
        FAMILIES.get_or_init(|| Families {
            ui_medium: FontFamily::Name(Arc::from(UI_MEDIUM)),
            ui_bold: FontFamily::Name(Arc::from(UI_BOLD)),
            mono: FontFamily::Name(Arc::from(MONO)),
        })
    }

    /// UI sans, regular weight (body, controls, captions).
    pub fn ui(size: f32) -> FontId {
        FontId::proportional(size)
    }

    /// UI sans, semibold weight (buttons, labels, titles, active states).
    pub fn ui_medium(size: f32) -> FontId {
        FontId::new(size, families().ui_medium.clone())
    }

    /// UI sans, bold weight — the "jpdf" wordmark and heavy emphasis.
    pub fn ui_bold(size: f32) -> FontId {
        FontId::new(size, families().ui_bold.clone())
    }

    /// Monospace — keyboard shortcut hints only (Consolas, bundled fallback).
    pub fn mono(size: f32) -> FontId {
        FontId::new(size, families().mono.clone())
    }
}

/// Load the bundled Source Sans 3 faces (and system Consolas for hints) into
/// egui's font definitions. Missing system faces fall back silently to the
/// bundled egui fonts.
pub fn install_fonts(ctx: &egui::Context) {
    use eframe::egui::{FontData, FontDefinitions};
    use std::path::PathBuf;
    use std::sync::Arc;

    const SS3_REGULAR: &[u8] = include_bytes!("../assets/fonts/SourceSans3-Regular.ttf");
    const SS3_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/SourceSans3-SemiBold.ttf");
    const SS3_BOLD: &[u8] = include_bytes!("../assets/fonts/SourceSans3-Bold.ttf");

    let mut defs = FontDefinitions::default();
    let fallback = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mono_fallback = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    defs.font_data.insert(
        "jpdf-ss3-regular".into(),
        Arc::new(FontData::from_static(SS3_REGULAR)),
    );
    defs.font_data.insert(
        "jpdf-ss3-semibold".into(),
        Arc::new(FontData::from_static(SS3_SEMIBOLD)),
    );
    defs.font_data.insert(
        "jpdf-ss3-bold".into(),
        Arc::new(FontData::from_static(SS3_BOLD)),
    );

    // Symbol fallback for math/Greek/set notation the bundled sans lacks
    // (e.g. ∅, ⊂). Loaded from Windows when available; never used for text
    // that Source Sans 3 already covers.
    let font_dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("Fonts");
    let mut symbol_fallback = Vec::new();
    if let Ok(data) = std::fs::read(font_dir.join("seguisym.ttf")) {
        defs.font_data.insert(
            "jpdf-segoe-symbol".into(),
            Arc::new(FontData::from_owned(data)),
        );
        symbol_fallback.push("jpdf-segoe-symbol".to_string());
    }

    // Body / controls (regular). Bundled egui fonts cover anything missing.
    let mut regular = vec!["jpdf-ss3-regular".to_string()];
    regular.extend(symbol_fallback.iter().cloned());
    regular.extend(fallback.iter().cloned());
    defs.families.insert(FontFamily::Proportional, regular);

    // Semibold: titles, labels, active states. Falls back to Regular first so
    // missing glyphs keep the same weight class.
    let mut medium = vec![
        "jpdf-ss3-semibold".to_string(),
        "jpdf-ss3-regular".to_string(),
    ];
    medium.extend(symbol_fallback.iter().cloned());
    medium.extend(fallback.iter().cloned());
    defs.families
        .insert(FontFamily::Name(Arc::from("jpdf-ui-medium")), medium);

    // Bold: wordmark and heavy emphasis.
    let mut bold = vec!["jpdf-ss3-bold".to_string(), "jpdf-ss3-semibold".to_string()];
    bold.extend(symbol_fallback.iter().cloned());
    bold.extend(fallback.iter().cloned());
    defs.families
        .insert(FontFamily::Name(Arc::from("jpdf-ui-bold")), bold);

    // Shortcut hints: Consolas from %WINDIR%\Fonts when available, otherwise
    // the bundled egui monospace.
    let mut mono = Vec::new();
    if let Ok(data) = std::fs::read(font_dir.join("consola.ttf")) {
        defs.font_data
            .insert("jpdf-consolas".into(), Arc::new(FontData::from_owned(data)));
        mono.push("jpdf-consolas".to_string());
    }
    mono.extend(symbol_fallback);
    mono.extend(mono_fallback.iter().cloned());
    defs.families
        .insert(FontFamily::Name(Arc::from("jpdf-mono")), mono);

    ctx.set_fonts(defs);
}

fn visuals_for(dark: bool) -> Visuals {
    let p = palette(dark);
    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.dark_mode = dark;
    v.override_text_color = Some(p.text);
    v.panel_fill = p.surface;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.hairline);
    v.window_corner_radius = CornerRadius::same(6);
    v.menu_corner_radius = CornerRadius::same(4);
    v.window_shadow = popover_shadow(&p);
    v.popup_shadow = popover_shadow(&p);
    v.extreme_bg_color = p.input_bg;
    v.text_edit_bg_color = Some(p.input_bg);
    v.faint_bg_color = p.surface_alt;
    v.hyperlink_color = p.accent_text;
    v.error_fg_color = p.danger;
    v.warn_fg_color = p.amber;
    v.selection.bg_fill = p.selection;
    v.selection.stroke = Stroke::new(1.0, p.accent_text);

    let set = |w: &mut egui::style::WidgetVisuals,
               fill: Color32,
               weak: Color32,
               stroke: Color32,
               fg: Color32| {
        w.bg_fill = fill;
        w.weak_bg_fill = weak;
        w.bg_stroke = Stroke::new(1.0, stroke);
        w.fg_stroke = Stroke::new(1.0, fg);
        w.corner_radius = CornerRadius::same(4);
    };
    set(
        &mut v.widgets.noninteractive,
        p.surface,
        p.surface,
        p.hairline_soft,
        p.text,
    );
    set(
        &mut v.widgets.inactive,
        p.input_bg,
        p.surface_alt,
        p.hairline,
        p.text,
    );
    set(&mut v.widgets.hovered, p.hover, p.hover, p.hairline, p.ink);
    set(
        &mut v.widgets.active,
        p.pressed,
        p.accent_soft,
        p.accent,
        p.ink,
    );
    set(&mut v.widgets.open, p.hover, p.hover, p.hairline, p.ink);
    v
}

/// Configure egui styles and colors for the chosen theme preference.
pub fn apply(ctx: &egui::Context, pref: ThemePref) {
    let preference = match pref {
        ThemePref::Light => ThemePreference::Light,
        ThemePref::Dark => ThemePreference::Dark,
        ThemePref::System => ThemePreference::System,
    };
    ctx.set_theme(preference);
    ctx.set_visuals_of(Theme::Light, visuals_for(false));
    ctx.set_visuals_of(Theme::Dark, visuals_for(true));
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(TextStyle::Body, fonts::ui(13.0));
        style
            .text_styles
            .insert(TextStyle::Button, fonts::ui_medium(13.0));
        style.text_styles.insert(TextStyle::Small, fonts::ui(11.5));
        style
            .text_styles
            .insert(TextStyle::Heading, fonts::ui_medium(22.0));
        style
            .text_styles
            .insert(TextStyle::Monospace, fonts::mono(11.0));
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.menu_margin = egui::Margin::same(4);
        style.animation_time = 0.10;
        // Chrome text is UI, not content: dragging over labels must not start
        // a text selection.
        style.interaction.selectable_labels = false;
    });
}

/// Resolve the palette for the theme egui currently uses.
pub fn active_palette(ctx: &egui::Context) -> Palette {
    palette(ctx.theme() == Theme::Dark)
}

// ---------------------------------------------------------------------------
// WCAG contrast helpers (used by the design-system tests below)
// ---------------------------------------------------------------------------

/// Relative luminance of a colour (WCAG 2.x definition).
pub fn relative_luminance(color: Color32) -> f32 {
    fn linear(channel: u8) -> f32 {
        let c = channel as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    let [r, g, b, _] = color.to_srgba_unmultiplied();
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// WCAG contrast ratio between two opaque colours (1.0 .. 21.0).
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_contrast(pal: &Palette, fg: Color32, bg: Color32, min: f32, what: &str) {
        let ratio = contrast_ratio(fg, bg);
        assert!(
            ratio >= min,
            "{} ({what}): contrast {ratio:.2}:1 is below {min}:1",
            if pal.dark { "dark" } else { "light" }
        );
    }

    #[test]
    fn text_tokens_meet_wcag_aa() {
        for pal in [palette(false), palette(true)] {
            // Normal text pairs actually used by the UI.
            assert_contrast(&pal, pal.ink, pal.surface, 7.0, "ink on surface");
            assert_contrast(&pal, pal.ink, pal.desk, 7.0, "ink on desk (library titles)");
            assert_contrast(&pal, pal.ink, pal.hover, 7.0, "ink on hover wash");
            assert_contrast(&pal, pal.ink, pal.surface_alt, 7.0, "ink on surface_alt");
            assert_contrast(&pal, pal.text, pal.surface, 4.5, "text on surface");
            assert_contrast(&pal, pal.text, pal.input_bg, 4.5, "text in inputs");
            assert_contrast(&pal, pal.text, pal.desk, 4.5, "text on desk");
            assert_contrast(&pal, pal.muted, pal.surface, 4.5, "muted on surface");
            assert_contrast(&pal, pal.muted, pal.desk, 4.5, "muted on desk");
            assert_contrast(
                &pal,
                pal.muted,
                pal.surface_alt,
                4.5,
                "muted on surface_alt",
            );
            assert_contrast(
                &pal,
                pal.accent_text,
                pal.surface,
                4.5,
                "accent text on surface",
            );
            assert_contrast(
                &pal,
                pal.accent_text,
                pal.accent_soft,
                4.5,
                "accent text on active item",
            );
            assert_contrast(
                &pal,
                pal.muted,
                pal.accent_soft,
                4.5,
                "muted secondary text on active item",
            );
            assert_contrast(&pal, pal.accent_text, pal.desk, 4.5, "accent text on desk");
            assert_contrast(
                &pal,
                pal.on_accent,
                pal.accent,
                4.5,
                "label on primary button",
            );
            assert_contrast(
                &pal,
                pal.on_accent,
                pal.accent_hover,
                4.5,
                "label on primary button hover",
            );
            assert_contrast(&pal, pal.danger, pal.surface, 4.5, "danger text on surface");
            assert_contrast(
                &pal,
                pal.danger,
                pal.danger_bg,
                4.5,
                "danger text on danger background",
            );
            assert_contrast(
                &pal,
                pal.success,
                pal.surface,
                4.5,
                "success text on surface",
            );
            assert_contrast(
                &pal,
                pal.success,
                pal.success_bg,
                4.5,
                "success text on success background",
            );
            assert_contrast(
                &pal,
                pal.muted,
                pal.success_bg,
                4.5,
                "muted text on success background",
            );
            // Icon-only / non-text indicators need 3:1.
            assert_contrast(&pal, pal.accent, pal.surface, 3.0, "accent icon on surface");
            assert_contrast(&pal, pal.accent, pal.desk, 3.0, "accent marker on desk");
            assert_contrast(
                &pal,
                pal.accent_text,
                pal.accent_soft,
                3.0,
                "active icon on active item",
            );
        }
    }

    #[test]
    fn chrome_planes_separate_from_the_desk() {
        // The surface and the desk must be visibly different in both themes.
        for pal in [palette(false), palette(true)] {
            let ratio = contrast_ratio(pal.surface, pal.desk);
            assert!(
                ratio >= 1.08,
                "{}: surface vs desk contrast {ratio:.3} — chrome would melt into the desk",
                if pal.dark { "dark" } else { "light" }
            );
        }
    }

    #[test]
    fn chrome_stays_neutral_gray() {
        // The 2018–2020 desktop identity is neutral gray / black / white chrome.
        // Guard against drifting back to warm cream or tinted surfaces.
        for pal in [palette(false), palette(true)] {
            for (name, color) in [
                ("desk", pal.desk),
                ("surface", pal.surface),
                ("surface_alt", pal.surface_alt),
                ("input_bg", pal.input_bg),
                ("hairline", pal.hairline),
                ("hairline_soft", pal.hairline_soft),
                ("hover", pal.hover),
                ("pressed", pal.pressed),
            ] {
                let [r, g, b, _] = color.to_srgba_unmultiplied();
                let spread = r.max(g).max(b) - r.min(g).min(b);
                assert!(
                    spread <= 2,
                    "{} {name} drifted to rgb({r},{g},{b}) — keep chrome neutral gray",
                    if pal.dark { "dark" } else { "light" }
                );
            }
        }
    }

    #[test]
    fn accent_is_red_not_purple_or_green() {
        // The accent is one signal red. Guard against drifting back to
        // indigo/violet (hue ~250-290) or emerald (~150) defaults.
        fn hue(color: Color32) -> f32 {
            let [r, g, b, _] = color.to_srgba_unmultiplied();
            let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let delta = max - min;
            if delta < 1e-6 {
                return 0.0;
            }
            let h = if max == r {
                60.0 * (((g - b) / delta) % 6.0)
            } else if max == g {
                60.0 * ((b - r) / delta + 2.0)
            } else {
                60.0 * ((r - g) / delta + 4.0)
            };
            (h + 360.0) % 360.0
        }
        for pal in [palette(false), palette(true)] {
            for color in [pal.accent, pal.accent_hover, pal.accent_text] {
                let h = hue(color);
                assert!(
                    !(25.0..=345.0).contains(&h),
                    "accent hue drifted to {h:.1}° — keep the signal red"
                );
            }
        }
    }

    #[test]
    fn font_weights_have_distinct_roles() {
        // Mechanical guard for the typography decision: regular, semibold,
        // bold and mono must resolve to distinct families.
        assert_ne!(
            format!("{:?}", fonts::ui(13.0)),
            format!("{:?}", fonts::ui_medium(13.0))
        );
        assert_ne!(
            format!("{:?}", fonts::ui_medium(20.0)),
            format!("{:?}", fonts::ui_bold(20.0))
        );
        assert!(!format!("{:?}", fonts::ui_bold(20.0)).contains("Proportional"));
        assert!(!format!("{:?}", fonts::mono(11.0)).contains("Proportional"));
    }
}
