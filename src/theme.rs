//! Design tokens, typography and egui styling for jpdf.
//!
//! Identity: "Lamplight — a quiet reading desk". Warm paper chrome on a stone
//! desk, ink-coloured text, a single oxblood accent, Segoe UI for controls and
//! Georgia for editorial titles. See `docs/UI_DESIGN.md` for the full rationale
//! and the banned-pattern list. Every colour and font used by UI code comes
//! from this module; the tests at the bottom enforce WCAG contrast for the
//! token pairs the interface relies on.

use crate::storage::ThemePref;
use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, Stroke, TextStyle, Theme, ThemePreference, Visuals,
};

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    /// Stage behind the pages; also the background of library/settings pages.
    pub desk: Color32,
    /// Chrome planes: bars, rail, drawer, popovers, settings groups.
    pub surface: Color32,
    /// Inset wells: segmented tracks, subtle fills.
    pub surface_alt: Color32,
    /// Text inputs.
    pub input_bg: Color32,
    /// Structural 1px rules and borders.
    pub hairline: Color32,
    /// Row separators and subtle rules.
    pub hairline_soft: Color32,
    /// Primary text and editorial titles.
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
    /// Oxblood accent: primary buttons, active indicators, progress, focus.
    pub accent: Color32,
    pub accent_hover: Color32,
    /// Accent used as text/icon colour on surfaces.
    pub accent_text: Color32,
    /// Background of active items (tool, nav row).
    pub accent_soft: Color32,
    pub accent_soft_border: Color32,
    /// Text/icons placed on an accent fill.
    pub on_accent: Color32,
    pub danger: Color32,
    pub danger_bg: Color32,
    pub danger_border: Color32,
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
    pub const DRAWER_WIDTH: f32 = 296.0;
    pub const SIDEBAR_WIDTH: f32 = 204.0;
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
        // "Lamplight" — the night desk.
        Palette {
            dark: true,
            desk: rgb(0x17130F),
            surface: rgb(0x211C17),
            surface_alt: rgb(0x2A241E),
            input_bg: rgb(0x1A1612),
            hairline: rgb(0x3A3229),
            hairline_soft: rgb(0x2E2821),
            ink: rgb(0xF1EADF),
            text: rgb(0xD6CCBE),
            muted: rgb(0xA79C8D),
            faint: rgb(0x6E6459),
            hover: rgb(0x2C251F),
            pressed: rgb(0x342C25),
            accent: rgb(0xC9603F),
            accent_hover: rgb(0xDA7150),
            accent_text: rgb(0xE99175),
            accent_soft: rgb(0x3A241C),
            accent_soft_border: rgb(0x5A382C),
            on_accent: rgb(0x180E09),
            danger: rgb(0xF08A7B),
            danger_bg: rgb(0x3A1E1A),
            danger_border: rgb(0x623630),
            amber: rgb(0xE9A23B),
            selection: Color32::from_rgba_unmultiplied(233, 145, 117, 76),
            scrollbar: Color32::from_rgba_unmultiplied(240, 225, 205, 52),
            scrollbar_hover: Color32::from_rgba_unmultiplied(240, 225, 205, 110),
            page_shadow: Color32::from_rgba_unmultiplied(0, 0, 0, 120),
            page_border: rgb(0x3A3229),
            paper: Color32::WHITE,
            pin_ink: rgb(0x222A36),
            danger_page: rgb(0xE85C45),
            scrim: Color32::from_rgba_unmultiplied(8, 6, 4, 150),
        }
    } else {
        // "Paper & Ink" — the daylight desk.
        Palette {
            dark: false,
            desk: rgb(0xE1DACC),
            surface: rgb(0xFAF8F4),
            surface_alt: rgb(0xF1EDE5),
            input_bg: rgb(0xFFFDF9),
            hairline: rgb(0xD5CCBC),
            hairline_soft: rgb(0xE6DFD2),
            ink: rgb(0x221E19),
            text: rgb(0x3B352E),
            muted: rgb(0x635A4E),
            faint: rgb(0x9A9083),
            hover: rgb(0xEFEAE1),
            pressed: rgb(0xE5DED1),
            accent: rgb(0x9C3D26),
            accent_hover: rgb(0x84311E),
            accent_text: rgb(0x8E3520),
            accent_soft: rgb(0xF3E2DA),
            accent_soft_border: rgb(0xE3C4B8),
            on_accent: rgb(0xFFF8F3),
            danger: rgb(0xA82A1F),
            danger_bg: rgb(0xFBEDEA),
            danger_border: rgb(0xECC6C0),
            amber: rgb(0xC98A07),
            selection: Color32::from_rgba_unmultiplied(156, 61, 38, 52),
            scrollbar: Color32::from_rgba_unmultiplied(48, 38, 24, 64),
            scrollbar_hover: Color32::from_rgba_unmultiplied(48, 38, 24, 120),
            page_shadow: Color32::from_rgba_unmultiplied(52, 38, 18, 64),
            page_border: rgb(0xD8D0C2),
            paper: Color32::WHITE,
            pin_ink: rgb(0x222A36),
            danger_page: rgb(0xC22B1F),
            scrim: Color32::from_rgba_unmultiplied(34, 30, 25, 84),
        }
    }
}

/// Shadow for floating surfaces only (menus, popovers, selection bar).
pub fn popover_shadow(pal: &Palette) -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 6],
        blur: 20,
        spread: 0,
        color: Color32::from_black_alpha(if pal.dark { 120 } else { 38 }),
    }
}

/// Typography tokens. See `docs/UI_DESIGN.md` §2.2.
///
/// UI text uses the Proportional family (Segoe UI when installed, bundled
/// fallback otherwise). Semibold and the Georgia editorial face are separate
/// named families registered by [`install_fonts`].
pub mod fonts {
    use eframe::egui::{FontFamily, FontId};
    use std::sync::{Arc, OnceLock};

    const UI_MEDIUM: &str = "jpdf-ui-medium";
    const SERIF: &str = "jpdf-serif";
    const SERIF_BOLD: &str = "jpdf-serif-bold";

    struct Families {
        ui_medium: FontFamily,
        serif: FontFamily,
        serif_bold: FontFamily,
    }

    fn families() -> &'static Families {
        static FAMILIES: OnceLock<Families> = OnceLock::new();
        FAMILIES.get_or_init(|| Families {
            ui_medium: FontFamily::Name(Arc::from(UI_MEDIUM)),
            serif: FontFamily::Name(Arc::from(SERIF)),
            serif_bold: FontFamily::Name(Arc::from(SERIF_BOLD)),
        })
    }

    /// UI sans, regular weight.
    pub fn ui(size: f32) -> FontId {
        FontId::proportional(size)
    }

    /// UI sans, semibold weight (titles, active states, emphasis).
    pub fn ui_medium(size: f32) -> FontId {
        FontId::new(size, families().ui_medium.clone())
    }

    /// Editorial serif (Georgia), regular.
    pub fn serif(size: f32) -> FontId {
        FontId::new(size, families().serif.clone())
    }

    /// Editorial serif, bold — wordmark and screen titles.
    pub fn serif_bold(size: f32) -> FontId {
        FontId::new(size, families().serif_bold.clone())
    }

    /// Monospace — keyboard shortcut hints only.
    pub fn mono(size: f32) -> FontId {
        FontId::monospace(size)
    }
}

/// Load the Windows system UI/editorial fonts into egui's font definitions.
/// Falls back silently to the bundled fonts when a file is missing.
pub fn install_fonts(ctx: &egui::Context) {
    use eframe::egui::{FontData, FontDefinitions};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    fn load(dir: &Path, file: &str) -> Option<Arc<FontData>> {
        std::fs::read(dir.join(file))
            .ok()
            .map(|data| Arc::new(FontData::from_owned(data)))
    }

    let mut defs = FontDefinitions::default();
    let fallback = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let font_dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("Fonts");

    let segoe = load(&font_dir, "segoeui.ttf");
    let segoe_semibold = load(&font_dir, "seguisb.ttf");
    let georgia = load(&font_dir, "georgia.ttf");
    let georgia_bold = load(&font_dir, "georgiab.ttf");

    // UI sans (regular). Segoe UI covers Latin/Greek/Cyrillic; the bundled
    // fonts remain the fallback for anything missing.
    if let Some(data) = segoe {
        defs.font_data.insert("jpdf-segoe-ui".into(), data);
        let mut list = vec!["jpdf-segoe-ui".to_string()];
        list.extend(fallback.iter().cloned());
        defs.families.insert(FontFamily::Proportional, list);
    }

    // UI sans (semibold): titles, buttons, active states. Falls back to the
    // regular face first so missing semibold glyphs don't jump to another style.
    let mut medium = Vec::new();
    if let Some(data) = segoe_semibold {
        defs.font_data.insert("jpdf-segoe-ui-semibold".into(), data);
        medium.push("jpdf-segoe-ui-semibold".to_string());
    }
    if defs.font_data.contains_key("jpdf-segoe-ui") {
        medium.push("jpdf-segoe-ui".to_string());
    }
    medium.extend(fallback.iter().cloned());
    defs.families
        .insert(FontFamily::Name(Arc::from("jpdf-ui-medium")), medium);

    // Editorial serif (Georgia) for wordmark, screen titles and book titles.
    let mut register_serif = |family: &str, key: &str, data: Option<Arc<FontData>>, fallback: &Vec<String>| {
        let mut list = Vec::new();
        if let Some(data) = data {
            defs.font_data.insert(key.to_string(), data);
            list.push(key.to_string());
        }
        list.extend(fallback.iter().cloned());
        defs.families
            .insert(FontFamily::Name(Arc::from(family)), list);
    };
    register_serif("jpdf-serif", "jpdf-georgia", georgia, &fallback);
    register_serif("jpdf-serif-bold", "jpdf-georgia-bold", georgia_bold, &fallback);

    ctx.set_fonts(defs);
}

fn visuals_for(dark: bool) -> Visuals {
    let p = palette(dark);
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };
    v.dark_mode = dark;
    v.override_text_color = Some(p.text);
    v.panel_fill = p.surface;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.hairline);
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(6);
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

    let set = |w: &mut egui::style::WidgetVisuals, fill: Color32, weak: Color32, stroke: Color32, fg: Color32| {
        w.bg_fill = fill;
        w.weak_bg_fill = weak;
        w.bg_stroke = Stroke::new(1.0, stroke);
        w.fg_stroke = Stroke::new(1.0, fg);
        w.corner_radius = CornerRadius::same(4);
    };
    set(&mut v.widgets.noninteractive, p.surface, p.surface, p.hairline_soft, p.text);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(6);
    set(&mut v.widgets.inactive, p.input_bg, p.surface_alt, p.hairline, p.text);
    set(&mut v.widgets.hovered, p.hover, p.hover, p.hairline, p.ink);
    set(&mut v.widgets.active, p.pressed, p.accent_soft, p.accent, p.ink);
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
        style.text_styles.insert(TextStyle::Button, fonts::ui_medium(13.0));
        style.text_styles.insert(TextStyle::Small, fonts::ui(11.5));
        style.text_styles.insert(TextStyle::Heading, fonts::serif_bold(22.0));
        style.text_styles.insert(TextStyle::Monospace, fonts::mono(11.0));
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.menu_margin = egui::Margin::same(4);
        style.animation_time = 0.10;
        // Chrome text is lab, not content: dragging over labels must not start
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
            assert_contrast(&pal, pal.muted, pal.surface_alt, 4.5, "muted on surface_alt");
            assert_contrast(&pal, pal.accent_text, pal.surface, 4.5, "accent text on surface");
            assert_contrast(&pal, pal.accent_text, pal.accent_soft, 4.5, "accent text on active item");
            assert_contrast(&pal, pal.accent_text, pal.desk, 4.5, "accent text on desk");
            assert_contrast(&pal, pal.on_accent, pal.accent, 4.5, "label on primary button");
            assert_contrast(&pal, pal.on_accent, pal.accent_hover, 4.5, "label on primary button hover");
            assert_contrast(&pal, pal.danger, pal.surface, 4.5, "danger text on surface");
            assert_contrast(&pal, pal.danger, pal.danger_bg, 4.5, "danger text on danger background");
            // Icon-only / non-text indicators need 3:1.
            assert_contrast(&pal, pal.accent, pal.surface, 3.0, "accent icon on surface");
            assert_contrast(&pal, pal.accent, pal.desk, 3.0, "progress ribbon on desk");
            assert_contrast(&pal, pal.accent_text, pal.accent_soft, 3.0, "active icon on active item");
        }
    }

    #[test]
    fn chrome_planes_separate_from_the_desk() {
        // TailThemes' failure #2: an idea that never reaches the token value.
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
    fn accent_is_oxblood_not_purple_or_green() {
        // The accent is a deliberate oxblood decision. Guard against drifting
        // back to indigo/violet (hue ~250-290) or emerald (~150) defaults.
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
                    (5.0..=30.0).contains(&h),
                    "accent hue drifted to {h:.1}° — keep the oxblood accent"
                );
            }
        }
    }

    #[test]
    fn sans_and_serif_have_distinct_roles() {
        // Mechanical guard for the typography decision: font helpers must not
        // collapse to one family handle.
        assert_ne!(
            format!("{:?}", fonts::ui(13.0)),
            format!("{:?}", fonts::ui_medium(13.0))
        );
        assert_ne!(
            format!("{:?}", fonts::serif(20.0)),
            format!("{:?}", fonts::ui(20.0))
        );
        assert!(!format!("{:?}", fonts::serif_bold(20.0)).contains("Proportional"));
    }
}
