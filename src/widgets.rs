//! Design-system widgets for the jpdf UI.
//!
//! Every control is drawn from the tokens in [`crate::theme`]; components never
//! invent their own colours, radii or fonts (see `docs/UI_DESIGN.md`).

use crate::icons::{Icon, paint_bookmark_count, paint_icon};
use crate::model::{LayoutMode, MarkColor, ScrollDirection};
use crate::theme::{Palette, fonts, popover_shadow};
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Id, Layout, Popup, PopupCloseBehavior,
    PopupKind, Pos2, Rect, RectAlign, Response, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};

pub fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

fn hover_cursor(ui: &Ui, response: &Response) {
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
}

/// 30×30 icon-only button used in the top bar and small actions.
/// Active state: accent-soft tile with an accent icon.
pub fn icon_button(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    tooltip: &str,
    active: bool,
    enabled: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::splat(30.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let hovered = enabled && response.hovered();
    let radius = CornerRadius::same(4);
    let fg = if !enabled {
        pal.faint
    } else if active {
        painter.rect_filled(rect, radius, pal.accent_soft);
        painter.rect_stroke(
            rect.shrink(0.5),
            radius,
            Stroke::new(1.0, pal.accent_soft_border),
            StrokeKind::Inside,
        );
        pal.accent_text
    } else if hovered {
        painter.rect_filled(rect, radius, pal.hover);
        pal.ink
    } else {
        pal.muted
    };
    paint_icon(
        &painter,
        Rect::from_center_size(rect.center(), Vec2::splat(17.0)),
        icon,
        fg,
        1.6,
    );
    if enabled {
        hover_cursor(ui, &response);
    }
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// 28×28 icon-only button for compact control rows (the AI composer footer).
/// Same state painting as [`icon_button`] at a tighter size.
pub fn compact_icon_button(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    tooltip: &str,
    active: bool,
    enabled: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::splat(28.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let hovered = enabled && response.hovered();
    let radius = CornerRadius::same(4);
    let fg = if !enabled {
        pal.faint
    } else if active {
        painter.rect_filled(rect, radius, pal.accent_soft);
        painter.rect_stroke(
            rect.shrink(0.5),
            radius,
            Stroke::new(1.0, pal.accent_soft_border),
            StrokeKind::Inside,
        );
        pal.accent_text
    } else if hovered {
        painter.rect_filled(rect, radius, pal.hover);
        pal.ink
    } else {
        pal.muted
    };
    paint_icon(
        &painter,
        Rect::from_center_size(rect.center(), Vec2::splat(15.0)),
        icon,
        fg,
        1.6,
    );
    if enabled {
        hover_cursor(ui, &response);
    }
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// 36×36 button for the left tool rail, drawn into an explicit rectangle so
/// the active accent bar can sit on the rail's left edge. Active state = soft
/// accent tile + 2 px accent bar (two cues, not colour alone).
pub fn rail_button(
    ui: &mut Ui,
    pal: &Palette,
    rect: Rect,
    id: Id,
    icon: Icon,
    tooltip: &str,
    active: bool,
) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let radius = CornerRadius::same(4);
    let fg = if active {
        painter.rect_filled(rect, radius, pal.accent_soft);
        // Edge indicator: a second, non-colour cue at the rail's left edge.
        let bar = Rect::from_min_size(
            pos2(rect.min.x - 6.0, rect.center().y - 9.0),
            vec2(2.0, 18.0),
        );
        painter.rect_filled(bar, CornerRadius::same(1), pal.accent);
        pal.accent_text
    } else if response.hovered() {
        painter.rect_filled(rect, radius, pal.hover);
        pal.ink
    } else {
        pal.text
    };
    paint_icon(
        &painter,
        Rect::from_center_size(rect.center(), Vec2::splat(18.0)),
        icon,
        fg,
        1.65,
    );
    if response.hovered() {
        hover_cursor(ui, &response);
    }
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// Round colour dot for annotation palettes.
pub fn swatch_dot(
    ui: &mut Ui,
    pal: &Palette,
    color: MarkColor,
    selected: bool,
    tooltip: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let center = rect.center();
    let [r, g, b] = color.rgb();
    let fill = Color32::from_rgb(r, g, b);
    if response.hovered() {
        painter.circle_filled(center, 13.0, pal.hover);
    }
    painter.circle_filled(center, 8.5, fill);
    painter.circle_stroke(center, 8.0, Stroke::new(1.0, Color32::from_black_alpha(38)));
    if selected {
        painter.circle_stroke(center, 11.5, Stroke::new(1.6, pal.ink));
    }
    hover_cursor(ui, &response);
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one accent action of a view.
    Primary,
    /// Paper button with a hairline border.
    Secondary,
    /// Text-only button for tertiary actions.
    Ghost,
    /// Destructive action.
    Danger,
}

/// Width of a labelled [`button`] without allocating it (for laying out a
/// button in a fixed rectangle or aligning the footer).
pub fn button_width(ui: &Ui, label: &str, icon: Option<Icon>, min_width: f32) -> f32 {
    let label_width = text_width(ui, label, fonts::ui_medium(13.0));
    let icon_width = if icon.is_some() { 15.0 } else { 0.0 };
    let gap = if icon.is_some() { 6.0 } else { 0.0 };
    (icon_width + gap + label_width + 24.0)
        .max(min_width)
        .max(30.0)
}

/// Labelled button (30 px tall, 4 px radius).
pub fn button(
    ui: &mut Ui,
    pal: &Palette,
    label: &str,
    icon: Option<Icon>,
    kind: ButtonKind,
    enabled: bool,
    min_width: f32,
) -> Response {
    let height = 30.0;
    let pad = 12.0;
    let icon_size = 15.0;
    let font = fonts::ui_medium(13.0);
    let label_width = text_width(ui, label, font.clone());
    let icon_width = if icon.is_some() { icon_size } else { 0.0 };
    let gap = if icon.is_some() { 6.0 } else { 0.0 };
    let width = (icon_width + gap + label_width + pad * 2.0)
        .max(min_width)
        .max(height);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
    let hovered = enabled && response.hovered();
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let radius = CornerRadius::same(4);

    let (fill, border, fg) = match kind {
        ButtonKind::Primary => {
            if !enabled {
                (pal.accent_soft, None, pal.faint)
            } else if hovered {
                (pal.accent_hover, None, pal.on_accent)
            } else {
                (pal.accent, None, pal.on_accent)
            }
        }
        ButtonKind::Secondary => {
            let fill = if !enabled {
                pal.surface_alt
            } else if hovered {
                pal.hover
            } else {
                pal.surface
            };
            (
                fill,
                Some(pal.hairline),
                if enabled { pal.ink } else { pal.faint },
            )
        }
        ButtonKind::Ghost => (
            if hovered {
                pal.hover
            } else {
                Color32::TRANSPARENT
            },
            None,
            if enabled { pal.text } else { pal.faint },
        ),
        ButtonKind::Danger => (
            if hovered {
                pal.danger_bg
            } else {
                Color32::TRANSPARENT
            },
            Some(pal.danger_border),
            if enabled { pal.danger } else { pal.faint },
        ),
    };
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if let Some(border) = border {
        painter.rect_stroke(
            rect.shrink(0.5),
            radius,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
    }
    let content = icon_width + gap + label_width;
    let mut x = rect.center().x - content / 2.0;
    if let Some(icon) = icon {
        paint_icon(
            &painter,
            Rect::from_center_size(
                pos2(x + icon_size / 2.0, rect.center().y),
                Vec2::splat(icon_size),
            ),
            icon,
            fg,
            1.65,
        );
        x += icon_size + gap;
    }
    painter.text(
        pos2(x, rect.center().y),
        eframe::egui::Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    if enabled {
        hover_cursor(ui, &response);
    }
    response
}

/// 28×28 square icon action button for compact rows (AI composer Send/Stop).
/// Same fills/borders as [`button`]; tooltip names the action.
pub fn compact_action_button(
    ui: &mut Ui,
    pal: &Palette,
    icon: Icon,
    tooltip: &str,
    kind: ButtonKind,
    enabled: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::splat(28.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = enabled && response.hovered();
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let radius = CornerRadius::same(4);
    let (fill, border, fg) = match kind {
        ButtonKind::Primary => {
            if !enabled {
                (pal.accent_soft, None, pal.faint)
            } else if hovered {
                (pal.accent_hover, None, pal.on_accent)
            } else {
                (pal.accent, None, pal.on_accent)
            }
        }
        ButtonKind::Secondary => {
            let fill = if !enabled {
                pal.surface_alt
            } else if hovered {
                pal.hover
            } else {
                pal.surface
            };
            (
                fill,
                Some(pal.hairline),
                if enabled { pal.ink } else { pal.faint },
            )
        }
        ButtonKind::Ghost => (
            if hovered {
                pal.hover
            } else {
                Color32::TRANSPARENT
            },
            None,
            if enabled { pal.text } else { pal.faint },
        ),
        ButtonKind::Danger => (
            if hovered {
                pal.danger_bg
            } else {
                Color32::TRANSPARENT
            },
            Some(pal.danger_border),
            if enabled { pal.danger } else { pal.faint },
        ),
    };
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if let Some(border) = border {
        painter.rect_stroke(
            rect.shrink(0.5),
            radius,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
    }
    paint_icon(
        &painter,
        Rect::from_center_size(rect.center(), Vec2::splat(15.0)),
        icon,
        fg,
        1.7,
    );
    if enabled {
        hover_cursor(ui, &response);
    }
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// Width [`segmented`] will occupy for these options.
pub fn segmented_width<T>(ui: &Ui, options: &[(T, &str)]) -> f32 {
    if options.is_empty() {
        return 0.0;
    }
    let font = fonts::ui_medium(12.5);
    let seg_w = options
        .iter()
        .map(|(_, label)| text_width(ui, label, font.clone()) + 24.0)
        .fold(44.0_f32, f32::max)
        .ceil();
    seg_w * options.len() as f32 + 4.0
}

/// Inset segmented control (surface_alt track, raised paper segment for the
/// active option). Returns `Some(value)` when the user picks another option.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &Palette,
    options: &[(T, &str)],
    selected: T,
) -> Option<T> {
    if options.is_empty() {
        return None;
    }
    let font = fonts::ui(12.5);
    let font_active = fonts::ui_medium(12.5);
    let seg_w = options
        .iter()
        .map(|(_, label)| text_width(ui, label, font_active.clone()) + 24.0)
        .fold(44.0_f32, f32::max)
        .ceil();
    let total_w = seg_w * options.len() as f32 + 4.0;
    let (rect, _) = ui.allocate_exact_size(vec2(total_w, 26.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let radius = CornerRadius::same(4);
    painter.rect_filled(rect, radius, pal.surface_alt);
    painter.rect_stroke(
        rect.shrink(0.5),
        radius,
        Stroke::new(1.0, pal.hairline_soft),
        StrokeKind::Inside,
    );
    let mut picked = None;
    for (index, (value, label)) in options.iter().enumerate() {
        let seg = Rect::from_min_size(
            pos2(rect.min.x + 2.0 + index as f32 * seg_w, rect.min.y + 2.0),
            vec2(seg_w, rect.size().y - 4.0),
        );
        let response = ui.interact(
            seg,
            ui.scope_id().with(("segmented", index, label)),
            Sense::click(),
        );
        let active = *value == selected;
        if active {
            painter.rect_filled(seg, CornerRadius::same(3), pal.surface);
            painter.rect_stroke(
                seg.shrink(0.5),
                CornerRadius::same(3),
                Stroke::new(1.0, pal.hairline),
                StrokeKind::Inside,
            );
        } else if response.hovered() {
            painter.rect_filled(seg, CornerRadius::same(3), pal.hover);
        }
        let color = if active || response.hovered() {
            pal.ink
        } else {
            pal.muted
        };
        painter.text(
            seg.center(),
            eframe::egui::Align2::CENTER_CENTER,
            *label,
            if active {
                font_active.clone()
            } else {
                font.clone()
            },
            color,
        );
        if !active {
            hover_cursor(ui, &response);
            if response.clicked() {
                picked = Some(*value);
            }
        }
    }
    picked
}

const SCROLL_ARROW_ICON: f32 = 14.0;
/// Visual gap between the "Scroll" label and the arrow icon.
const SCROLL_ARROW_GAP: f32 = 2.0;
const SCROLL_SIDE_PAD_X: f32 = 6.0;
const PAGES_LABEL_PAD_X: f32 = 12.0;

fn scroll_layout_button_widths(ui: &Ui) -> (f32, f32) {
    let font = fonts::ui_medium(12.5);
    let scroll_text_w = text_width(ui, "Scroll", font.clone());
    let scroll_w = scroll_text_w + SCROLL_ARROW_GAP + SCROLL_ARROW_ICON + SCROLL_SIDE_PAD_X * 2.0;
    let pages_w = (text_width(ui, "Pages", font) + PAGES_LABEL_PAD_X * 2.0).max(44.0);
    let button_w = scroll_w.ceil().max(pages_w.ceil());
    (button_w, scroll_text_w)
}

/// Width [`scroll_layout_switch`] will occupy.
pub fn scroll_layout_switch_width(ui: &Ui) -> f32 {
    scroll_layout_button_widths(ui).0 * 2.0 + 4.0
}

/// Result of interacting with the status-bar layout switch.
#[derive(Default)]
pub struct ScrollLayoutSwitchResult {
    /// A layout segment (Scroll main part or Pages) was picked.
    pub layout: Option<LayoutMode>,
    /// A scroll direction was picked from the split dropdown.
    pub direction: Option<ScrollDirection>,
}

/// Status-bar layout switch with a compact **Scroll** button: the main part
/// selects Scroll, and its arrow icon (2 px right of the label) opens a small
/// menu above with Vertical / Horizontal. Both zones share one active tile with
/// no divider line and both full buttons are the same width, so they read as
/// one control. `menu_open` is the persistent popup state.
pub fn scroll_layout_switch(
    ui: &mut Ui,
    pal: &Palette,
    layout: LayoutMode,
    direction: ScrollDirection,
    menu_open: &mut bool,
) -> ScrollLayoutSwitchResult {
    let mut result = ScrollLayoutSwitchResult::default();
    let (button_w, scroll_text_w) = scroll_layout_button_widths(ui);
    let total_w = scroll_layout_switch_width(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(total_w, 26.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let outer_radius = CornerRadius::same(4);
    painter.rect_filled(rect, outer_radius, pal.surface_alt);
    painter.rect_stroke(
        rect.shrink(0.5),
        outer_radius,
        Stroke::new(1.0, pal.hairline_soft),
        StrokeKind::Inside,
    );

    let inner_y = rect.min.y + 2.0;
    let inner_h = rect.height() - 4.0;
    let x0 = rect.min.x + 2.0;
    let scroll_button = Rect::from_min_size(pos2(x0, inner_y), vec2(button_w, inner_h));
    let pages = Rect::from_min_size(pos2(x0 + button_w, inner_y), vec2(button_w, inner_h));
    let scroll_content_w = scroll_text_w + SCROLL_ARROW_GAP + SCROLL_ARROW_ICON;
    let scroll_content_left = scroll_button.min.x + ((button_w - scroll_content_w) * 0.5).floor();
    let scroll_text_right = scroll_content_left + scroll_text_w;
    let scroll_icon_left = scroll_text_right + SCROLL_ARROW_GAP;
    let scroll_icon_center = pos2(
        scroll_icon_left + SCROLL_ARROW_ICON * 0.5,
        scroll_button.center().y,
    );
    let scroll_main = Rect::from_min_max(
        scroll_button.min,
        pos2(scroll_icon_left, scroll_button.max.y),
    );
    let scroll_arrow = Rect::from_min_max(
        pos2(scroll_icon_left, scroll_button.min.y),
        scroll_button.max,
    );

    let scroll_resp = ui.interact(
        scroll_main,
        ui.scope_id().with("scroll-layout-scroll"),
        Sense::click(),
    );
    let direction_tip = format!("Scroll direction: {}", direction.label());
    let arrow_resp = ui
        .interact(
            scroll_arrow,
            ui.scope_id().with("scroll-layout-direction"),
            Sense::click(),
        )
        .on_hover_text(direction_tip);
    let pages_resp = ui.interact(
        pages,
        ui.scope_id().with("scroll-layout-pages"),
        Sense::click(),
    );

    let scroll_active = layout == LayoutMode::Scroll;
    let pages_active = layout == LayoutMode::Paged;
    let mut is_open = if arrow_resp.clicked() {
        !*menu_open
    } else {
        *menu_open
    };

    let seg_radius = CornerRadius::same(3);
    if scroll_active {
        painter.rect_filled(scroll_button, seg_radius, pal.surface);
        if is_open {
            painter.rect_filled(
                scroll_arrow,
                CornerRadius {
                    nw: 0,
                    ne: 3,
                    sw: 0,
                    se: 3,
                },
                pal.pressed,
            );
        } else if arrow_resp.hovered() {
            painter.rect_filled(
                scroll_arrow,
                CornerRadius {
                    nw: 0,
                    ne: 3,
                    sw: 0,
                    se: 3,
                },
                pal.hover,
            );
        }
        painter.rect_stroke(
            scroll_button.shrink(0.5),
            seg_radius,
            Stroke::new(1.0, pal.hairline),
            StrokeKind::Inside,
        );
    } else {
        if is_open {
            painter.rect_filled(scroll_button, seg_radius, pal.pressed);
        } else if scroll_resp.hovered() || arrow_resp.hovered() {
            painter.rect_filled(scroll_button, seg_radius, pal.hover);
        }
    }
    if pages_active {
        painter.rect_filled(pages, seg_radius, pal.surface);
        painter.rect_stroke(
            pages.shrink(0.5),
            seg_radius,
            Stroke::new(1.0, pal.hairline),
            StrokeKind::Inside,
        );
    } else if pages_resp.hovered() {
        painter.rect_filled(pages, seg_radius, pal.hover);
    }

    let scroll_color = if scroll_active || scroll_resp.hovered() || arrow_resp.hovered() || is_open
    {
        pal.ink
    } else {
        pal.muted
    };
    painter.text(
        pos2(scroll_content_left, scroll_button.center().y),
        eframe::egui::Align2::LEFT_CENTER,
        "Scroll",
        if scroll_active {
            fonts::ui_medium(12.5)
        } else {
            fonts::ui(12.5)
        },
        scroll_color,
    );
    let direction_icon = match direction {
        ScrollDirection::Vertical => Icon::ScrollVertical,
        ScrollDirection::Horizontal => Icon::ScrollHorizontal,
    };
    let arrow_color = if scroll_active || is_open || arrow_resp.hovered() {
        pal.ink
    } else {
        pal.muted
    };
    paint_icon(
        &painter,
        Rect::from_center_size(scroll_icon_center, Vec2::splat(SCROLL_ARROW_ICON)),
        direction_icon,
        arrow_color,
        1.6,
    );
    let pages_color = if pages_active || pages_resp.hovered() {
        pal.ink
    } else {
        pal.muted
    };
    painter.text(
        pages.center(),
        eframe::egui::Align2::CENTER_CENTER,
        "Pages",
        if pages_active {
            fonts::ui_medium(12.5)
        } else {
            fonts::ui(12.5)
        },
        pages_color,
    );

    if !scroll_active {
        hover_cursor(ui, &scroll_resp);
    }
    hover_cursor(ui, &arrow_resp);
    if !pages_active {
        hover_cursor(ui, &pages_resp);
    }
    if !scroll_active && scroll_resp.clicked() {
        result.layout = Some(LayoutMode::Scroll);
    }
    if !pages_active && pages_resp.clicked() {
        result.layout = Some(LayoutMode::Paged);
    }

    // Small dropdown above the direction part; picking an entry also closes it.
    let menu_w = 168.0;
    let mut picked_direction = None;
    Popup::from_response(&arrow_resp)
        .open_bool(&mut is_open)
        .kind(PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .align(RectAlign::TOP_START)
        .gap(6.0)
        .width(menu_w)
        .frame(popover_frame(pal))
        .show(|ui| {
            ui.set_width(menu_w - 12.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            for option in [ScrollDirection::Vertical, ScrollDirection::Horizontal] {
                let icon = match option {
                    ScrollDirection::Vertical => Icon::ScrollVertical,
                    ScrollDirection::Horizontal => Icon::ScrollHorizontal,
                };
                if menu_item(
                    ui,
                    pal,
                    Some(icon),
                    option.label(),
                    None,
                    Some(option == direction),
                )
                .clicked()
                {
                    picked_direction = Some(option);
                }
            }
        });
    if let Some(option) = picked_direction {
        result.direction = Some(option);
        is_open = false;
    }
    *menu_open = is_open;
    result
}

/// On/off switch for settings rows. Returns true when toggled.
pub fn switch(ui: &mut Ui, pal: &Palette, on: &mut bool, tooltip: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(36.0, 24.0), Sense::click());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let track = Rect::from_center_size(rect.center(), vec2(32.0, 18.0));
    let radius = CornerRadius::same(9);
    let hovered = response.hovered();
    let (fill, knob) = if *on {
        (
            if hovered {
                pal.accent_hover
            } else {
                pal.accent
            },
            pal.on_accent,
        )
    } else {
        (
            if hovered { pal.hover } else { pal.surface_alt },
            pal.surface,
        )
    };
    painter.rect_filled(track, radius, fill);
    painter.rect_stroke(
        track.shrink(0.5),
        radius,
        Stroke::new(1.0, if *on { fill } else { pal.hairline }),
        StrokeKind::Inside,
    );
    let knob_x = if *on {
        track.max.x - 9.0
    } else {
        track.min.x + 9.0
    };
    let knob_center = pos2(knob_x, track.center().y);
    // An "on" knob is white on the signal-red fill; the "off" knob is surface with a hairline.
    if *on {
        painter.circle_filled(knob_center, 6.0, knob);
    } else {
        painter.circle_filled(knob_center, 6.5, pal.surface);
        painter.circle_stroke(knob_center, 6.0, Stroke::new(1.0, pal.hairline));
    }
    hover_cursor(ui, &response);
    let response = if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    };
    if response.clicked() {
        *on = !*on;
        true
    } else {
        false
    }
}

/// Row inside a popover menu. Returns the clickable response.
pub fn menu_item(
    ui: &mut Ui,
    pal: &Palette,
    icon: Option<Icon>,
    label: &str,
    shortcut: Option<&str>,
    checked: Option<bool>,
) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let hovered = response.hovered();
    if hovered {
        painter.rect_filled(rect, CornerRadius::same(4), pal.hover);
    }
    let fg = if hovered { pal.ink } else { pal.text };
    let mut x = rect.min.x + 8.0;
    if let Some(icon) = icon {
        paint_icon(
            &painter,
            Rect::from_center_size(pos2(x + 7.5, rect.center().y), Vec2::splat(15.0)),
            icon,
            if hovered { pal.ink } else { pal.muted },
            1.55,
        );
        x += 15.0 + 8.0;
    }
    painter.text(
        pos2(x, rect.center().y),
        eframe::egui::Align2::LEFT_CENTER,
        label,
        fonts::ui(13.0),
        fg,
    );
    if let Some(shortcut) = shortcut {
        painter.text(
            pos2(rect.max.x - 8.0, rect.center().y),
            eframe::egui::Align2::RIGHT_CENTER,
            shortcut,
            fonts::mono(10.5),
            pal.muted,
        );
    } else if checked == Some(true) {
        paint_icon(
            &painter,
            Rect::from_center_size(pos2(rect.max.x - 16.0, rect.center().y), Vec2::splat(14.0)),
            Icon::Check,
            pal.accent_text,
            1.8,
        );
    }
    hover_cursor(ui, &response);
    response
}

/// Disabled row inside a popover menu, showing a tooltip on hover.
pub fn menu_item_disabled(
    ui: &mut Ui,
    pal: &Palette,
    icon: Option<Icon>,
    label: &str,
    tooltip: &str,
) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let mut x = rect.min.x + 8.0;
    if let Some(icon) = icon {
        paint_icon(
            &painter,
            Rect::from_center_size(pos2(x + 7.5, rect.center().y), Vec2::splat(15.0)),
            icon,
            pal.faint,
            1.55,
        );
        x += 15.0 + 8.0;
    }
    painter.text(
        pos2(x, rect.center().y),
        eframe::egui::Align2::LEFT_CENTER,
        label,
        fonts::ui(13.0),
        pal.faint,
    );
    response.on_hover_text(tooltip)
}

/// Checkable row for a multi-pick popover list (settings "Undo/Redo applies
/// on"). Shows a 14 px checkbox square on the right; returns the clickable
/// response.
pub fn check_item(ui: &mut Ui, pal: &Palette, label: &str, checked: bool) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click());
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    let hovered = response.hovered();
    if hovered {
        painter.rect_filled(rect, CornerRadius::same(4), pal.hover);
    }
    let fg = if hovered { pal.ink } else { pal.text };
    painter.text(
        pos2(rect.min.x + 8.0, rect.center().y),
        eframe::egui::Align2::LEFT_CENTER,
        label,
        fonts::ui(13.0),
        fg,
    );
    let box_rect =
        Rect::from_center_size(pos2(rect.max.x - 16.0, rect.center().y), Vec2::splat(14.0));
    if checked {
        painter.rect_filled(box_rect, CornerRadius::same(4), pal.accent);
        paint_icon(
            &painter,
            box_rect.shrink(1.5),
            Icon::Check,
            pal.on_accent,
            1.75,
        );
    } else {
        painter.rect_filled(box_rect, CornerRadius::same(4), pal.surface_alt);
        painter.rect_stroke(
            box_rect.shrink(0.5),
            CornerRadius::same(4),
            Stroke::new(1.0, pal.hairline),
            StrokeKind::Inside,
        );
    }
    hover_cursor(ui, &response);
    response
}

/// A thin horizontal rule inside a popover menu.
pub fn menu_divider(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
    let y = rect.center().y.round() + 0.5;
    ui.painter().line_segment(
        [pos2(rect.min.x + 6.0, y), pos2(rect.max.x - 6.0, y)],
        Stroke::new(1.0, pal.hairline_soft),
    );
}

/// Shared sizing for [`toolbar_button`] and [`toolbar_button_width`]. Bookmark
/// buttons carrying a badge use a wider icon so the count fits inside; a 3-char
/// badge ("99+") gets a little more room.
fn toolbar_button_badge_icon_size(icon: Option<Icon>, badge: Option<usize>) -> f32 {
    match (icon, badge.filter(|n| *n > 0)) {
        (Some(Icon::Bookmark), Some(n)) if badge_label(n).len() >= 3 => 24.0,
        (Some(Icon::Bookmark), Some(_)) => 22.0,
        _ => 15.0,
    }
}

/// Width of a [`toolbar_button`] for the given label/icon/badge.
pub fn toolbar_button_width(ui: &Ui, label: &str, icon: Option<Icon>, badge: Option<usize>) -> f32 {
    let mut w = 20.0; // 10 px padding each side
    if icon.is_some() {
        w += toolbar_button_badge_icon_size(icon, badge) + 6.0;
    }
    w += text_width(ui, label, fonts::ui_medium(13.0));
    w.max(30.0)
}

fn badge_label(count: usize) -> String {
    if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    }
}

/// 30 px labelled toolbar button painted into an explicit rectangle (used by
/// the top bar so its groups can be centred precisely). `active` gives the
/// accent-soft tile + hairline, the same active language as the rail. A badge
/// count is drawn inside a wider bookmark icon instead of beside the label.
#[allow(clippy::too_many_arguments)]
pub fn toolbar_button(
    ui: &mut Ui,
    pal: &Palette,
    rect: Rect,
    id: Id,
    icon: Option<Icon>,
    label: &str,
    badge: Option<usize>,
    active: bool,
    tooltip: &str,
) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    let hovered = response.hovered();
    let radius = CornerRadius::same(4);
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    if active {
        painter.rect_filled(rect, radius, pal.accent_soft);
        painter.rect_stroke(
            rect.shrink(0.5),
            radius,
            Stroke::new(1.0, pal.accent_soft_border),
            StrokeKind::Inside,
        );
    } else if hovered {
        painter.rect_filled(rect, radius, pal.hover);
    }
    let fg = if active {
        pal.accent_text
    } else if hovered {
        pal.ink
    } else {
        pal.text
    };
    let label_font = fonts::ui_medium(13.0);
    let label_w = text_width(ui, label, label_font.clone());
    let badge_text = badge.filter(|n| *n > 0).map(badge_label);
    let icon_size = toolbar_button_badge_icon_size(icon, badge);
    let icon_w = if icon.is_some() { icon_size + 6.0 } else { 0.0 };
    let mut x = rect.center().x - (icon_w + label_w) * 0.5;
    if let Some(icon) = icon {
        let icon_rect = Rect::from_center_size(
            pos2(x + icon_size * 0.5, rect.center().y),
            Vec2::splat(icon_size),
        );
        if icon == Icon::Bookmark
            && let Some(text) = badge_text.as_deref()
        {
            let font = match text.len() {
                1 => fonts::ui_medium(10.5),
                2 => fonts::ui_medium(9.0),
                _ => fonts::ui_medium(8.0),
            };
            paint_bookmark_count(&painter, icon_rect, fg, text, font);
        } else {
            paint_icon(&painter, icon_rect, icon, fg, 1.6);
        }
        x += icon_w;
    }
    painter.text(
        pos2(x, rect.center().y),
        eframe::egui::Align2::LEFT_CENTER,
        label,
        label_font,
        fg,
    );
    if hovered {
        hover_cursor(ui, &response);
    }
    if tooltip.is_empty() {
        response
    } else {
        response.on_hover_text(tooltip)
    }
}

/// Frame for floating surfaces (popovers, selection bar, note editor).
pub fn popover_frame(pal: &Palette) -> eframe::egui::Frame {
    eframe::egui::Frame::NONE
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.hairline))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(eframe::egui::Margin::same(6))
        .shadow(popover_shadow(pal))
}

/// Small accent count badge (drawn on top of an icon button).
pub fn paint_count_badge(
    painter: &eframe::egui::Painter,
    center: Pos2,
    count: usize,
    pal: &Palette,
) {
    if count == 0 {
        return;
    }
    let text = if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    };
    let font = fonts::ui_medium(9.0);
    let text_w = painter
        .layout_no_wrap(text.clone(), font.clone(), pal.on_accent)
        .size()
        .x;
    let radius = (text_w / 2.0 + 4.0).max(7.0);
    // Paper halo so the badge stays legible over the icon.
    painter.circle_filled(center, radius + 1.5, pal.surface);
    painter.circle_filled(center, radius, pal.accent);
    painter.text(
        center,
        eframe::egui::Align2::CENTER_CENTER,
        text,
        font,
        pal.on_accent,
    );
}

/// Paint a single truncated line of text. Returns the size of the painted galley.
pub fn paint_truncated(
    painter: &eframe::egui::Painter,
    pos: Pos2,
    max_width: f32,
    text: &str,
    font: FontId,
    color: Color32,
) -> Vec2 {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let size = galley.size();
    painter.galley(pos, galley, color);
    size
}

/// Paint a single truncated line of text centered on `center_x`.
pub fn paint_centered_truncated(
    painter: &eframe::egui::Painter,
    center_x: f32,
    y: f32,
    max_width: f32,
    text: &str,
    font: FontId,
    color: Color32,
) -> Vec2 {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.halign = Align::Center;
    job.wrap = TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let size = galley.size();
    painter.galley(pos2(center_x, y), galley, color);
    size
}

/// Paint wrapped text clamped to `max_rows` lines, centered on `center_x`.
#[allow(clippy::too_many_arguments)]
pub fn paint_centered_clamped(
    painter: &eframe::egui::Painter,
    center_x: f32,
    y: f32,
    max_width: f32,
    max_rows: usize,
    text: &str,
    font: FontId,
    color: Color32,
) -> Vec2 {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, max_width);
    job.halign = Align::Center;
    job.wrap.max_rows = max_rows;
    job.wrap.overflow_character = Some('…');
    let galley = painter.layout_job(job);
    let size = galley.size();
    painter.galley(pos2(center_x, y), galley, color);
    size
}

/// Paint wrapped text clamped to `max_rows` lines with an ellipsis. Returns its size.
pub fn paint_clamped(
    painter: &eframe::egui::Painter,
    pos: Pos2,
    max_width: f32,
    max_rows: usize,
    text: &str,
    font: FontId,
    color: Color32,
) -> Vec2 {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, max_width);
    job.wrap.max_rows = max_rows;
    job.wrap.overflow_character = Some('…');
    let galley = painter.layout_job(job);
    let size = galley.size();
    painter.galley(pos, galley, color);
    size
}
