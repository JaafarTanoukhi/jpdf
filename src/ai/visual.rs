//! Native rich visuals for AI replies: validated `jpdf-visual` JSON blocks
//! rendered as typography, cards, steps, callouts and charts with theme tokens.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Layout, Margin, Rect, RichText, Sense, Stroke, Ui,
    pos2, vec2,
};
use serde::Deserialize;

use crate::ai_ui::{
    SearchHighlight, inline_label_fonts_search, inline_label_search, inline_visible_text,
    markdown_ui_scaled_inner, markdown_visible_text,
};
use crate::theme::{self, Palette, fonts};

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum VisualBlock {
    Statement {
        #[serde(default)]
        label: Option<String>,
        text: String,
        #[serde(default)]
        detail: Option<String>,
    },
    Cards {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        columns: Option<u8>,
        items: Vec<VisualCard>,
    },
    Steps {
        #[serde(default)]
        title: Option<String>,
        items: Vec<VisualStep>,
    },
    Callout {
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        title: Option<String>,
        body: String,
    },
    Plot {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        x_label: Option<String>,
        #[serde(default)]
        y_label: Option<String>,
        #[serde(default)]
        chart: VisualPlotChart,
        #[serde(default)]
        x: Option<Vec<f64>>,
        series: Vec<VisualSeries>,
    },
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualCard {
    #[serde(default)]
    tag: Option<String>,
    title: String,
    #[serde(default)]
    body: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualStep {
    title: String,
    #[serde(default)]
    body: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualPlotChart {
    #[default]
    Line,
    Bar,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualSeries {
    #[serde(default)]
    name: Option<String>,
    values: Vec<f64>,
}

fn check_required(text: &str, max: usize, what: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(format!("{what} must not be empty."));
    }
    if trimmed.chars().count() > max {
        return Err(format!("{what} is longer than {max} characters."));
    }
    Ok(())
}

fn check_optional(text: &Option<String>, max: usize, what: &str) -> Result<(), String> {
    if let Some(text) = text
        && text.chars().count() > max
    {
        return Err(format!("{what} is longer than {max} characters."));
    }
    Ok(())
}

fn validate(block: &VisualBlock) -> Result<(), String> {
    match block {
        VisualBlock::Statement {
            label,
            text,
            detail,
        } => {
            check_optional(label, 80, "Statement label")?;
            check_required(text, 400, "Statement text")?;
            check_optional(detail, 600, "Statement detail")?;
        }
        VisualBlock::Cards {
            title,
            columns,
            items,
        } => {
            check_optional(title, 160, "Cards title")?;
            if let Some(columns) = columns
                && !(1..=3).contains(columns)
            {
                return Err("Cards columns must be 1, 2 or 3.".to_string());
            }
            if items.is_empty() || items.len() > 12 {
                return Err("Cards needs 1 to 12 items.".to_string());
            }
            for (index, item) in items.iter().enumerate() {
                check_optional(&item.tag, 40, &format!("Card {} tag", index + 1))?;
                check_required(&item.title, 120, &format!("Card {} title", index + 1))?;
                check_optional(
                    &Some(item.body.clone()),
                    600,
                    &format!("Card {} body", index + 1),
                )?;
            }
        }
        VisualBlock::Steps { title, items } => {
            check_optional(title, 160, "Steps title")?;
            if items.is_empty() || items.len() > 8 {
                return Err("Steps needs 1 to 8 items.".to_string());
            }
            for (index, item) in items.iter().enumerate() {
                check_required(&item.title, 120, &format!("Step {} title", index + 1))?;
                check_optional(
                    &Some(item.body.clone()),
                    600,
                    &format!("Step {} body", index + 1),
                )?;
            }
        }
        VisualBlock::Callout { label, title, body } => {
            check_optional(label, 80, "Callout label")?;
            check_optional(title, 160, "Callout title")?;
            check_required(body, 2400, "Callout body")?;
        }
        VisualBlock::Plot {
            title,
            x_label,
            y_label,
            x,
            series,
            ..
        } => {
            check_optional(title, 160, "Plot title")?;
            check_optional(x_label, 80, "Plot x_label")?;
            check_optional(y_label, 80, "Plot y_label")?;
            if series.is_empty() || series.len() > 4 {
                return Err("Plot needs 1 to 4 series.".to_string());
            }
            let point_count = series
                .first()
                .map(|series| series.values.len())
                .unwrap_or(0);
            if !(2..=200).contains(&point_count) {
                return Err("Plot series needs 2 to 200 values.".to_string());
            }
            if let Some(x) = x {
                if x.len() != point_count {
                    return Err("Plot x must have the same length as every series.".to_string());
                }
                if x.iter().any(|value| !value.is_finite()) {
                    return Err("Plot x values must be finite numbers.".to_string());
                }
                if x.windows(2).any(|pair| pair[1] <= pair[0]) {
                    return Err("Plot x values must be strictly increasing.".to_string());
                }
            }
            for (index, item) in series.iter().enumerate() {
                check_optional(&item.name, 80, &format!("Plot series {} name", index + 1))?;
                if item.values.len() != point_count {
                    return Err("Plot series must all have the same length.".to_string());
                }
                if item.values.iter().any(|value| !value.is_finite()) {
                    return Err("Plot values must be finite numbers.".to_string());
                }
            }
        }
    }
    Ok(())
}

/// Parse and validate a `jpdf-visual` JSON body. Invalid blocks are rejected
/// so the Markdown renderer can fall back to showing the code block.
pub fn parse_visual_block(json: &str) -> Result<VisualBlock, String> {
    let block: VisualBlock =
        serde_json::from_str(json).map_err(|error| format!("Invalid visual JSON: {error}"))?;
    validate(&block)?;
    Ok(block)
}

/// Visible text of a parsed visual block for find-in-chat matching.
pub fn visible_text(block: &VisualBlock) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut push_inline = |text: &str| {
        let visible = inline_visible_text(text);
        if !visible.trim().is_empty() {
            parts.push(visible);
        }
    };
    match block {
        VisualBlock::Statement {
            label,
            text,
            detail,
        } => {
            if let Some(label) = label {
                push_inline(label);
            }
            push_inline(text);
            if let Some(detail) = detail {
                push_inline(detail);
            }
        }
        VisualBlock::Cards { title, items, .. } => {
            if let Some(title) = title {
                push_inline(title);
            }
            for item in items {
                if let Some(tag) = &item.tag {
                    push_inline(tag);
                }
                push_inline(&item.title);
                push_inline(&item.body);
            }
        }
        VisualBlock::Steps { title, items } => {
            if let Some(title) = title {
                push_inline(title);
            }
            for item in items {
                push_inline(&item.title);
                push_inline(&item.body);
            }
        }
        VisualBlock::Callout { label, title, body } => {
            if let Some(label) = label {
                push_inline(label);
            }
            if let Some(title) = title {
                push_inline(title);
            }
            let visible = markdown_visible_text(body);
            if !visible.trim().is_empty() {
                parts.push(visible);
            }
        }
        VisualBlock::Plot {
            title,
            x_label,
            y_label,
            series,
            ..
        } => {
            if let Some(title) = title {
                push_inline(title);
            }
            if let Some(label) = y_label {
                push_inline(label);
            }
            if let Some(label) = x_label {
                push_inline(label);
            }
            for item in series {
                if let Some(name) = &item.name {
                    push_inline(name);
                }
            }
        }
    }
    parts.join("\n")
}

fn series_color(pal: &Palette, index: usize) -> Color32 {
    match index {
        0 => pal.accent,
        1 => pal.ink,
        2 => pal.muted,
        _ => theme::with_alpha(pal.accent, 0.55),
    }
}

pub fn format_axis_number(value: f64) -> String {
    if !value.is_finite() || value.abs() < 1e-12 {
        return "0".to_string();
    }
    let abs = value.abs();
    if !(0.001..100_000.0).contains(&abs) {
        return format!("{value:.1e}");
    }
    let digits = if abs >= 100.0 {
        0
    } else if abs >= 10.0 {
        1
    } else if abs >= 1.0 {
        2
    } else {
        3
    };
    let mut text = format!("{value:.digits$}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    text
}

fn title_ui(
    ui: &mut Ui,
    pal: &Palette,
    title: &str,
    scale: f32,
    search: Option<&mut SearchHighlight<'_>>,
) {
    if title.trim().is_empty() {
        return;
    }
    let size = 15.0 * scale;
    inline_label_fonts_search(
        ui,
        pal,
        title.trim(),
        fonts::ui_medium(size),
        fonts::ui_medium(size),
        size,
        pal.ink,
        search,
    );
    ui.add_space(6.0 * scale);
}

fn step_badge_ui(ui: &mut Ui, pal: &Palette, scale: f32, number: usize) {
    let margin = (2.0 * scale).round().clamp(1.0, 8.0) as i8;
    egui::Frame::NONE
        .fill(pal.accent_soft)
        .stroke(Stroke::new(1.0, pal.accent_soft_border))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(7, margin))
        .show(ui, |ui| {
            ui.label(
                RichText::new(number.to_string())
                    .font(fonts::ui_medium(11.5 * scale))
                    .color(pal.accent_text),
            );
        });
}

fn card_ui(
    ui: &mut Ui,
    pal: &Palette,
    width: f32,
    scale: f32,
    card: &VisualCard,
    mut search: Option<&mut SearchHighlight<'_>>,
) {
    let pad = (12.0 * scale).round().clamp(4.0, 34.0) as i8;
    egui::Frame::NONE
        .fill(pal.surface_alt)
        .stroke(Stroke::new(1.0, pal.hairline_soft))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(pad))
        .show(ui, |ui| {
            let inner = (width - 2.0 * pad as f32 - 2.0).max(60.0);
            ui.set_width(inner);
            if let Some(tag) = card
                .tag
                .as_deref()
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
            {
                ui.label(
                    RichText::new(tag)
                        .font(fonts::ui_medium(10.5 * scale))
                        .color(pal.accent_text),
                );
                ui.add_space(4.0 * scale);
            }
            let title_size = 14.5 * scale;
            inline_label_fonts_search(
                ui,
                pal,
                card.title.trim(),
                fonts::ui_medium(title_size),
                fonts::ui_medium(title_size),
                title_size,
                pal.ink,
                search.as_deref_mut(),
            );
            if !card.body.trim().is_empty() {
                ui.add_space(5.0 * scale);
                inline_label_search(
                    ui,
                    pal,
                    card.body.trim(),
                    12.5 * scale,
                    12.5 * scale,
                    pal.text,
                    search,
                );
            }
        });
}

fn step_text_ui(
    ui: &mut Ui,
    pal: &Palette,
    width: f32,
    scale: f32,
    step: &VisualStep,
    mut search: Option<&mut SearchHighlight<'_>>,
) {
    ui.set_width(width);
    let title_size = 14.0 * scale;
    inline_label_fonts_search(
        ui,
        pal,
        step.title.trim(),
        fonts::ui_medium(title_size),
        fonts::ui_medium(title_size),
        title_size,
        pal.ink,
        search.as_deref_mut(),
    );
    if !step.body.trim().is_empty() {
        ui.add_space(4.0 * scale);
        inline_label_search(
            ui,
            pal,
            step.body.trim(),
            12.5 * scale,
            12.5 * scale,
            pal.text,
            search,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn plot_ui(
    ui: &mut Ui,
    pal: &Palette,
    title: Option<&str>,
    x_label: Option<&str>,
    y_label: Option<&str>,
    chart: VisualPlotChart,
    x: Option<&[f64]>,
    series: &[VisualSeries],
    scale: f32,
    search: Option<&mut SearchHighlight<'_>>,
) {
    let outer = ui.available_width();
    let pad = (14.0 * scale).round().clamp(4.0, 36.0) as i8;
    egui::Frame::NONE
        .fill(pal.surface_alt)
        .stroke(Stroke::new(1.0, pal.hairline_soft))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(pad))
        .show(ui, |ui| {
            let inner = (outer - 2.0 * pad as f32 - 2.0).max(120.0);
            ui.set_width(inner);
            if let Some(title) = title.filter(|title| !title.trim().is_empty()) {
                title_ui(ui, pal, title, scale, search);
            }
            if let Some(label) = y_label.filter(|label| !label.trim().is_empty()) {
                ui.label(
                    RichText::new(label.trim())
                        .font(fonts::ui(10.5 * scale))
                        .color(pal.muted),
                );
                ui.add_space(2.0 * scale);
            }
            let point_count = series
                .first()
                .map(|series| series.values.len())
                .unwrap_or(0);
            let xs: Vec<f64> = match x {
                Some(xs) => xs.to_vec(),
                None => (0..point_count).map(|index| index as f64).collect(),
            };
            let x_min = xs.first().copied().unwrap_or(0.0);
            let x_max = xs.last().copied().unwrap_or(1.0);
            let mut y_min = f64::INFINITY;
            let mut y_max = f64::NEG_INFINITY;
            for item in series {
                for value in &item.values {
                    y_min = y_min.min(*value);
                    y_max = y_max.max(*value);
                }
            }
            if matches!(chart, VisualPlotChart::Bar) {
                y_min = y_min.min(0.0);
                y_max = y_max.max(0.0);
            }
            if !(y_min.is_finite() && y_max.is_finite()) {
                y_min = 0.0;
                y_max = 1.0;
            }
            if (y_max - y_min).abs() < 1e-9 {
                let pad_y = y_max.abs().max(1.0) * 0.5;
                y_min -= pad_y;
                y_max += pad_y;
            } else {
                let pad_y = (y_max - y_min) * 0.08;
                y_min -= pad_y;
                y_max += pad_y;
            }
            let plot_h = (190.0 * scale).clamp(130.0, 360.0);
            let (rect, _) = ui.allocate_exact_size(vec2(inner, plot_h), Sense::hover());
            let left_m = (44.0 * scale).clamp(30.0, 76.0);
            let right_m = (8.0 * scale).min(24.0);
            let top_m = (8.0 * scale).min(24.0);
            let bottom_m = (22.0 * scale).clamp(16.0, 48.0);
            let graph = Rect::from_min_max(
                rect.min + vec2(left_m, top_m),
                rect.max - vec2(right_m, bottom_m),
            );
            if graph.width() > 12.0 && graph.height() > 12.0 {
                let painter = ui.painter().with_clip_rect(ui.clip_rect());
                for step in 0..=4 {
                    let t = step as f32 / 4.0;
                    let value = y_max - (y_max - y_min) * t as f64;
                    let y = graph.top() + graph.height() * t;
                    painter.line_segment(
                        [pos2(graph.left(), y), pos2(graph.right(), y)],
                        Stroke::new(1.0, pal.hairline_soft),
                    );
                    painter.text(
                        pos2(graph.left() - 6.0 * scale, y),
                        Align2::RIGHT_CENTER,
                        format_axis_number(value),
                        fonts::ui(10.0 * scale),
                        pal.muted,
                    );
                }
                for step in 0..=4 {
                    let t = step as f32 / 4.0;
                    let value = x_min + (x_max - x_min) * t as f64;
                    let x = graph.left() + graph.width() * t;
                    if step > 0 && step < 4 {
                        painter.line_segment(
                            [pos2(x, graph.top()), pos2(x, graph.bottom())],
                            Stroke::new(1.0, pal.hairline_soft),
                        );
                    }
                    painter.text(
                        pos2(x, graph.bottom() + 4.0 * scale),
                        Align2::CENTER_TOP,
                        format_axis_number(value),
                        fonts::ui(10.0 * scale),
                        pal.muted,
                    );
                }
                painter.line_segment(
                    [graph.left_bottom(), graph.right_bottom()],
                    Stroke::new(1.0, pal.hairline),
                );
                painter.line_segment(
                    [graph.left_top(), graph.left_bottom()],
                    Stroke::new(1.0, pal.hairline),
                );
                let x_span = (x_max - x_min).max(1e-9);
                let y_span = (y_max - y_min).max(1e-9);
                let map_x =
                    |value: f64| graph.left() + ((value - x_min) / x_span) as f32 * graph.width();
                let map_y = |value: f64| {
                    graph.bottom() - ((value - y_min) / y_span) as f32 * graph.height()
                };
                match chart {
                    VisualPlotChart::Line => {
                        for (index, item) in series.iter().enumerate() {
                            let color = series_color(pal, index);
                            let points: Vec<egui::Pos2> = xs
                                .iter()
                                .zip(item.values.iter())
                                .map(|(x, y)| pos2(map_x(*x), map_y(*y)))
                                .collect();
                            for pair in points.windows(2) {
                                painter.line_segment(
                                    [pair[0], pair[1]],
                                    Stroke::new((2.0 * scale).clamp(1.5, 4.0), color),
                                );
                            }
                            for point in points {
                                painter.circle_filled(point, (2.4 * scale).clamp(1.5, 5.0), color);
                            }
                        }
                    }
                    VisualPlotChart::Bar => {
                        let slots = point_count.max(1);
                        let slot_w = graph.width() / slots as f32;
                        let group_w = slot_w * 0.74;
                        let bar_w = (group_w / series.len().max(1) as f32).max(1.2);
                        let base = map_y(0.0);
                        for point in 0..point_count {
                            for (index, item) in series.iter().enumerate() {
                                let color = series_color(pal, index);
                                let x0 = graph.left()
                                    + slot_w * point as f32
                                    + (slot_w - group_w) * 0.5
                                    + bar_w * index as f32;
                                let y = map_y(item.values[point]);
                                let top = y.min(base);
                                let bottom = y.max(base);
                                if bottom - top >= 0.5 {
                                    let bar = Rect::from_min_max(
                                        pos2(x0, top),
                                        pos2(x0 + (bar_w - 1.0).max(1.0), bottom),
                                    );
                                    painter.rect_filled(
                                        bar,
                                        CornerRadius::same(1),
                                        theme::with_alpha(color, 0.82),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            ui.add_space(4.0 * scale);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(12.0 * scale, 4.0 * scale);
                for (index, item) in series.iter().enumerate() {
                    let Some(name) = item
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                    else {
                        continue;
                    };
                    let color = series_color(pal, index);
                    let (swatch, _) =
                        ui.allocate_exact_size(vec2(14.0 * scale, 4.0 * scale), Sense::hover());
                    if matches!(chart, VisualPlotChart::Bar) {
                        ui.painter().rect_filled(
                            swatch,
                            CornerRadius::same(1),
                            theme::with_alpha(color, 0.82),
                        );
                    } else {
                        ui.painter().line_segment(
                            [swatch.left_center(), swatch.right_center()],
                            Stroke::new((2.0 * scale).clamp(1.5, 4.0), color),
                        );
                    }
                    ui.label(
                        RichText::new(name)
                            .font(fonts::ui(11.5 * scale))
                            .color(pal.muted),
                    );
                }
            });
            if let Some(x_label) = x_label.filter(|label| !label.trim().is_empty()) {
                ui.add_space(2.0 * scale);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(x_label.trim())
                            .font(fonts::ui(11.0 * scale))
                            .color(pal.muted),
                    );
                });
            }
        });
    ui.add_space(8.0 * scale);
}

/// Render a validated visual block with the current palette and transcript zoom.
pub fn render_visual_block(
    ui: &mut Ui,
    pal: &Palette,
    block: &VisualBlock,
    scale: f32,
    search: Option<&mut SearchHighlight<'_>>,
) {
    let mut search = search;
    match block {
        VisualBlock::Statement {
            label,
            text,
            detail,
        } => {
            let outer = ui.available_width();
            let pad = (18.0 * scale).round().clamp(6.0, 42.0) as i8;
            egui::Frame::NONE
                .fill(pal.surface_alt)
                .stroke(Stroke::new(1.0, pal.hairline_soft))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::same(pad))
                .show(ui, |ui| {
                    let inner = (outer - 2.0 * pad as f32 - 2.0).max(80.0);
                    ui.set_width(inner);
                    if let Some(label) = label
                        .as_deref()
                        .map(str::trim)
                        .filter(|label| !label.is_empty())
                    {
                        ui.label(
                            RichText::new(label)
                                .font(fonts::ui_medium(11.0 * scale))
                                .color(pal.accent_text),
                        );
                        ui.add_space(6.0 * scale);
                    }
                    let text = text.trim();
                    let size = if text.chars().count() > 90 {
                        22.0
                    } else {
                        30.0
                    } * scale;
                    inline_label_fonts_search(
                        ui,
                        pal,
                        text,
                        fonts::ui_medium(size),
                        fonts::ui_medium(size),
                        size,
                        pal.ink,
                        search.as_deref_mut(),
                    );
                    if let Some(detail) = detail
                        .as_deref()
                        .map(str::trim)
                        .filter(|detail| !detail.is_empty())
                    {
                        ui.add_space(8.0 * scale);
                        inline_label_search(
                            ui,
                            pal,
                            detail,
                            13.0 * scale,
                            13.0 * scale,
                            pal.muted,
                            search.as_deref_mut(),
                        );
                    }
                });
            ui.add_space(8.0 * scale);
        }
        VisualBlock::Cards {
            title,
            columns,
            items,
        } => {
            if let Some(title) = title.as_deref() {
                title_ui(ui, pal, title, scale, search.as_deref_mut());
            }
            let desired_columns = columns
                .unwrap_or(if items.len() == 1 { 1 } else { 2 })
                .clamp(1, 3) as usize;
            let gap = 8.0 * scale;
            let avail = ui.available_width();
            let min_col = (150.0 * scale).max(120.0);
            let fit_columns = (((avail + gap) / (min_col + gap)).floor() as usize).clamp(1, 3);
            let columns = desired_columns.min(fit_columns).min(items.len().max(1));
            let col_w = ((avail - gap * (columns - 1) as f32) / columns as f32).max(80.0);
            for row in items.chunks(columns) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for card in row {
                        ui.allocate_ui_with_layout(
                            vec2(col_w, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(col_w);
                                card_ui(ui, pal, col_w, scale, card, search.as_deref_mut());
                            },
                        );
                    }
                });
                ui.add_space(gap);
            }
        }
        VisualBlock::Steps { title, items } => {
            if let Some(title) = title.as_deref() {
                title_ui(ui, pal, title, scale, search.as_deref_mut());
            }
            let horizontal = items.len() <= 3 && ui.available_width() >= 540.0;
            if horizontal {
                let gap = 8.0 * scale;
                let avail = ui.available_width();
                let columns = items.len().max(1);
                let col_w = ((avail - gap * (columns - 1) as f32) / columns as f32).max(80.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (index, step) in items.iter().enumerate() {
                        ui.allocate_ui_with_layout(
                            vec2(col_w, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_width(col_w);
                                let pad = (12.0 * scale).round().clamp(4.0, 34.0) as i8;
                                egui::Frame::NONE
                                    .fill(pal.surface_alt)
                                    .stroke(Stroke::new(1.0, pal.hairline_soft))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::same(pad))
                                    .show(ui, |ui| {
                                        let inner = (col_w - 2.0 * pad as f32 - 2.0).max(60.0);
                                        ui.set_width(inner);
                                        step_badge_ui(ui, pal, scale, index + 1);
                                        ui.add_space(6.0 * scale);
                                        step_text_ui(
                                            ui,
                                            pal,
                                            inner,
                                            scale,
                                            step,
                                            search.as_deref_mut(),
                                        );
                                    });
                            },
                        );
                    }
                });
                ui.add_space(gap);
            } else {
                let pad = (12.0 * scale).round().clamp(4.0, 34.0) as i8;
                for (index, step) in items.iter().enumerate() {
                    egui::Frame::NONE
                        .fill(pal.surface_alt)
                        .stroke(Stroke::new(1.0, pal.hairline_soft))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::same(pad))
                        .show(ui, |ui| {
                            let inner = (ui.available_width() - 2.0 * pad as f32).max(80.0);
                            let text_w = (inner - (36.0 * scale)).max(80.0);
                            ui.set_width(inner);
                            ui.horizontal_top(|ui| {
                                step_badge_ui(ui, pal, scale, index + 1);
                                ui.add_space(6.0 * scale);
                                ui.allocate_ui_with_layout(
                                    vec2(text_w, 0.0),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        step_text_ui(
                                            ui,
                                            pal,
                                            text_w,
                                            scale,
                                            step,
                                            search.as_deref_mut(),
                                        );
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0 * scale);
                }
            }
            ui.add_space(2.0 * scale);
        }
        VisualBlock::Callout { label, title, body } => {
            let outer = ui.available_width();
            let pad = (14.0 * scale).round().clamp(4.0, 36.0) as i8;
            egui::Frame::NONE
                .fill(pal.surface_alt)
                .stroke(Stroke::new(1.0, pal.hairline_soft))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::same(pad))
                .show(ui, |ui| {
                    let inner = (outer - 2.0 * pad as f32 - 2.0).max(80.0);
                    ui.set_width(inner);
                    if let Some(label) = label
                        .as_deref()
                        .map(str::trim)
                        .filter(|label| !label.is_empty())
                    {
                        ui.label(
                            RichText::new(label)
                                .font(fonts::ui_medium(10.5 * scale))
                                .color(pal.accent_text),
                        );
                        ui.add_space(4.0 * scale);
                    }
                    if let Some(title) = title.as_deref().filter(|title| !title.trim().is_empty()) {
                        let size = 14.5 * scale;
                        inline_label_fonts_search(
                            ui,
                            pal,
                            title.trim(),
                            fonts::ui_medium(size),
                            fonts::ui_medium(size),
                            size,
                            pal.ink,
                            search.as_deref_mut(),
                        );
                        ui.add_space(4.0 * scale);
                    }
                    markdown_ui_scaled_inner(ui, pal, body.trim(), scale, search.as_deref_mut());
                });
            ui.add_space(8.0 * scale);
        }
        VisualBlock::Plot {
            title,
            x_label,
            y_label,
            chart,
            x,
            series,
        } => {
            plot_ui(
                ui,
                pal,
                title.as_deref(),
                x_label.as_deref(),
                y_label.as_deref(),
                *chart,
                x.as_deref(),
                series,
                scale,
                search,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    fn collect_text(shape: &egui::epaint::Shape, out: &mut String) {
        match shape {
            egui::epaint::Shape::Text(text) => {
                out.push_str(&text.galley.job.text);
                out.push('\n');
            }
            egui::epaint::Shape::Vec(list) => {
                for child in list {
                    collect_text(child, out);
                }
            }
            _ => {}
        }
    }

    fn render(pal: &Palette, block: &VisualBlock, scale: f32) -> String {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(820.0, 1800.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(760.0);
            render_visual_block(ui, pal, block, scale, None);
        });
        let mut text = String::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut text);
        }
        output.textures_delta.clear();
        text
    }

    #[test]
    fn validates_all_visual_kinds_and_rejects_bad_data() {
        let statement = parse_visual_block(
            r#"{"kind":"statement","label":"Key idea","text":"$E = mc^2$","detail":"Mass and energy are equivalent."}"#,
        )
        .unwrap();
        assert!(matches!(statement, VisualBlock::Statement { .. }));

        let cards = parse_visual_block(
            r#"{"kind":"cards","title":"Two kinds","columns":2,"items":[{"tag":"A","title":"First","body":"One"},{"title":"Second"}]}"#,
        )
        .unwrap();
        assert!(matches!(cards, VisualBlock::Cards { items, .. } if items.len() == 2));

        let steps = parse_visual_block(
            r#"{"kind":"steps","title":"Process","items":[{"title":"Start","body":"Begin"},{"title":"Finish"}]}"#,
        )
        .unwrap();
        assert!(matches!(steps, VisualBlock::Steps { items, .. } if items.len() == 2));

        let callout = parse_visual_block(
            r#"{"kind":"callout","label":"Note","title":"Watch out","body":"- First\n- Second"}"#,
        )
        .unwrap();
        assert!(matches!(callout, VisualBlock::Callout { .. }));

        let plot = parse_visual_block(
            r#"{"kind":"plot","title":"Growth","x_label":"x","y_label":"y","chart":"bar","x":[0,1,2],"series":[{"name":"A","values":[0,2,4]}]}"#,
        )
        .unwrap();
        assert!(matches!(plot, VisualBlock::Plot { .. }));

        assert!(parse_visual_block(r#"{"kind":"unknown"}"#).is_err());
        assert!(parse_visual_block(r#"{"kind":"statement","text":""}"#).is_err());
        assert!(
            parse_visual_block(r#"{"kind":"cards","columns":4,"items":[{"title":"A"}]}"#).is_err()
        );
        assert!(parse_visual_block(r#"{"kind":"steps","items":[]}"#).is_err());
        assert!(
            parse_visual_block(r#"{"kind":"plot","x":[1,1],"series":[{"values":[1,2]}]}"#).is_err()
        );
        assert!(
            parse_visual_block(r#"{"kind":"plot","series":[{"values":[1,2]},{"values":[1]}]}"#)
                .is_err()
        );
        assert!(parse_visual_block(r#"{"kind":"statement","text":"Hi","extra":1}"#).is_err());
    }

    #[test]
    fn renders_visuals_in_both_themes_and_exposes_their_text() {
        let blocks = [
            parse_visual_block(
                r#"{"kind":"statement","label":"Takeaway","text":"A large **idea**","detail":"Supporting detail"}"#,
            )
            .unwrap(),
            parse_visual_block(
                r#"{"kind":"cards","title":"Grid","columns":2,"items":[{"tag":"One","title":"Alpha","body":"First body"},{"title":"Beta","body":"Second body"}]}"#,
            )
            .unwrap(),
            parse_visual_block(
                r#"{"kind":"steps","title":"Flow","items":[{"title":"Step A","body":"Do A"},{"title":"Step B","body":"Do B"}]}"#,
            )
            .unwrap(),
            parse_visual_block(
                r#"{"kind":"callout","label":"Tip","title":"Remember","body":"Use **math** $x^2$."}"#,
            )
            .unwrap(),
            parse_visual_block(
                r#"{"kind":"plot","title":"Function","x_label":"Time","y_label":"Value","chart":"line","x":[0,1,2],"series":[{"name":"Series","values":[0,1,4]}]}"#,
            )
            .unwrap(),
        ];
        for dark in [false, true] {
            let pal = theme::palette(dark);
            for block in &blocks {
                let rendered = render(&pal, block, 1.0);
                let visible = visible_text(block);
                assert!(!visible.trim().is_empty());
                for needle in [
                    "Takeaway",
                    "Alpha",
                    "Second body",
                    "Step B",
                    "Remember",
                    "Series",
                ] {
                    if visible.contains(needle) {
                        assert!(rendered.contains(needle), "missing {needle} in {rendered}");
                    }
                }
            }
        }
    }

    #[test]
    fn plot_helpers_and_scaled_rendering_work() {
        assert_eq!(format_axis_number(0.0), "0");
        assert_eq!(format_axis_number(-0.0), "0");
        assert_eq!(format_axis_number(2.5), "2.5");
        assert_eq!(format_axis_number(1000.0), "1000");
        let block = parse_visual_block(
            r#"{"kind":"plot","title":"Bars","chart":"bar","x":[1,2,3],"series":[{"name":"One","values":[1,-2,3]}]}"#,
        )
        .unwrap();
        let rendered = render(&theme::palette(false), &block, 1.5);
        assert!(rendered.contains("Bars"));
    }
}
