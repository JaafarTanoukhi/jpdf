//! Core data types shared by the viewer, the markup tools and storage.
//!
//! Marks (highlights, notes and ink) are stored in normalized page coordinates
//! (`0.0..=1.0`) relative to the page's natural viewport, i.e. after applying the
//! page's own `/Rotate` entry but before the user's rotation. This mirrors the
//! Rawan's Concour viewer so marks stay glued to the same spot at every zoom
//! level and rotation.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Named colors used for marks (same palette as Rawan's Concour).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MarkColor {
    Yellow,
    Green,
    Blue,
    Pink,
    Orange,
    Red,
    Black,
}

impl MarkColor {
    pub const ALL: [MarkColor; 7] = [
        MarkColor::Yellow,
        MarkColor::Green,
        MarkColor::Blue,
        MarkColor::Pink,
        MarkColor::Orange,
        MarkColor::Red,
        MarkColor::Black,
    ];

    pub fn name(self) -> &'static str {
        match self {
            MarkColor::Yellow => "yellow",
            MarkColor::Green => "green",
            MarkColor::Blue => "blue",
            MarkColor::Pink => "pink",
            MarkColor::Orange => "orange",
            MarkColor::Red => "red",
            MarkColor::Black => "black",
        }
    }

    /// RGB hex values from the site's `PDF_COLORS`.
    pub fn rgb(self) -> [u8; 3] {
        match self {
            MarkColor::Yellow => [0xf6, 0xc9, 0x45],
            MarkColor::Green => [0x63, 0xd6, 0x8f],
            MarkColor::Blue => [0x6e, 0xab, 0xf4],
            MarkColor::Pink => [0xf2, 0x8a, 0xb8],
            MarkColor::Orange => [0xfb, 0xab, 0x60],
            MarkColor::Red => [0xef, 0x5b, 0x5b],
            MarkColor::Black => [0x27, 0x34, 0x4b],
        }
    }

    pub fn parse(name: &str) -> Option<MarkColor> {
        Some(match name {
            "yellow" => MarkColor::Yellow,
            "green" => MarkColor::Green,
            "blue" => MarkColor::Blue,
            "pink" => MarkColor::Pink,
            "orange" => MarkColor::Orange,
            "red" => MarkColor::Red,
            "black" => MarkColor::Black,
            _ => return None,
        })
    }

    /// Highlighter palette: 5 colors.
    pub fn highlight_palette() -> &'static [MarkColor] {
        &[
            MarkColor::Yellow,
            MarkColor::Green,
            MarkColor::Blue,
            MarkColor::Pink,
            MarkColor::Orange,
        ]
    }

    /// Sticky-note palette: 4 colors.
    pub fn note_palette() -> &'static [MarkColor] {
        &[
            MarkColor::Yellow,
            MarkColor::Green,
            MarkColor::Blue,
            MarkColor::Pink,
        ]
    }

    /// Pen palette: 4 colors.
    pub fn pen_palette() -> &'static [MarkColor] {
        &[
            MarkColor::Red,
            MarkColor::Blue,
            MarkColor::Black,
            MarkColor::Green,
        ]
    }

    pub fn capitalize(self) -> &'static str {
        match self {
            MarkColor::Yellow => "Yellow",
            MarkColor::Green => "Green",
            MarkColor::Blue => "Blue",
            MarkColor::Pink => "Pink",
            MarkColor::Orange => "Orange",
            MarkColor::Red => "Red",
            MarkColor::Black => "Black",
        }
    }
}

/// Rotation in degrees: always 0, 90, 180 or 270.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rotation(u16);

impl Rotation {
    pub const ZERO: Rotation = Rotation(0);

    pub fn from_degrees(degrees: i32) -> Rotation {
        Rotation(degrees.rem_euclid(360) as u16 / 90 * 90)
    }

    pub fn degrees(self) -> u16 {
        self.0
    }

    pub fn swapped(self) -> bool {
        !self.0.is_multiple_of(180)
    }

    pub fn rotated(self, delta: i32) -> Rotation {
        Rotation::from_degrees(self.0 as i32 + delta)
    }

    pub fn clockwise(self) -> Rotation {
        self.rotated(90)
    }

    pub fn counter_clockwise(self) -> Rotation {
        self.rotated(-90)
    }
}

/// Layout used to lay pages out inside the reading stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutMode {
    /// Continuous vertical scroll through every page.
    #[default]
    Scroll,
    /// One page at a time.
    Paged,
}

impl LayoutMode {
    pub fn name(self) -> &'static str {
        match self {
            LayoutMode::Scroll => "scroll",
            LayoutMode::Paged => "paged",
        }
    }

    pub fn parse(name: &str) -> LayoutMode {
        match name {
            "paged" => LayoutMode::Paged,
            _ => LayoutMode::Scroll,
        }
    }
}

/// Reading direction for the continuous Scroll layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollDirection {
    /// Pages stack top to bottom.
    #[default]
    Vertical,
    /// Pages sit side by side from left to right.
    Horizontal,
}

impl ScrollDirection {
    pub fn name(self) -> &'static str {
        match self {
            ScrollDirection::Vertical => "vertical",
            ScrollDirection::Horizontal => "horizontal",
        }
    }

    pub fn parse(name: &str) -> ScrollDirection {
        match name {
            "horizontal" => ScrollDirection::Horizontal,
            _ => ScrollDirection::Vertical,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ScrollDirection::Vertical => "Vertical",
            ScrollDirection::Horizontal => "Horizontal",
        }
    }
}

/// How the scale of pages is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
pub enum ZoomMode {
    /// Fit the widest page to the stage width.
    #[default]
    Width,
    /// Fit the tallest page to the stage height.
    Height,
    /// Manual scale factor (1.0 = 100%).
    Custom(f32),
}

pub const MIN_SCALE: f32 = 0.1;
pub const MAX_SCALE: f32 = 10.0;

pub fn clamp_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(MIN_SCALE, MAX_SCALE)
    } else {
        1.0
    }
}

/// A point in normalized page coordinates (`0..=1`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NormPoint {
    pub x: f32,
    pub y: f32,
}

/// A rectangle in normalized page coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NormRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NormRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> NormRect {
        NormRect { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    pub fn union(self, other: NormRect) -> NormRect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        NormRect::new(x, y, right - x, bottom - y)
    }

    /// Grow the rectangle by `margin` on every side (clamped to `0..=1`).
    pub fn grow(self, margin: f32) -> NormRect {
        let x = (self.x - margin).max(0.0);
        let y = (self.y - margin).max(0.0);
        let right = (self.right() + margin).min(1.0);
        let bottom = (self.bottom() + margin).min(1.0);
        NormRect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
    }
}

/// Clamp and round a normalized rectangle to the page, returning `None` when
/// nothing visible remains (mirrors the site's highlight rectangle validation).
pub fn clamp_to_page(rect: NormRect) -> Option<NormRect> {
    if !rect.x.is_finite() || !rect.y.is_finite() || !rect.w.is_finite() || !rect.h.is_finite() {
        return None;
    }
    let round = |value: f32| ((value.clamp(0.0, 1.0)) * 100_000.0).round() / 100_000.0;
    let x = round(rect.x);
    let y = round(rect.y);
    let w = round(rect.w).min(1.0 - x);
    let h = round(rect.h).min(1.0 - y);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some(NormRect::new(x, y, w, h))
}

/// Rotate a normalized point by the user rotation (display space).
pub fn rotate_point(point: NormPoint, rotation: Rotation) -> NormPoint {
    let (x, y) = (point.x, point.y);
    match rotation.degrees() {
        90 => NormPoint { x: 1.0 - y, y: x },
        180 => NormPoint {
            x: 1.0 - x,
            y: 1.0 - y,
        },
        270 => NormPoint { x: y, y: 1.0 - x },
        _ => point,
    }
}

/// Inverse of [`rotate_point`].
pub fn unrotate_point(point: NormPoint, rotation: Rotation) -> NormPoint {
    let (x, y) = (point.x, point.y);
    match rotation.degrees() {
        90 => NormPoint { x: y, y: 1.0 - x },
        180 => NormPoint {
            x: 1.0 - x,
            y: 1.0 - y,
        },
        270 => NormPoint { x: 1.0 - y, y: x },
        _ => point,
    }
}

/// Rotate a normalized rectangle by the user rotation (display space).
pub fn rotate_rect(rect: NormRect, rotation: Rotation) -> NormRect {
    match rotation.degrees() {
        90 => NormRect::new(1.0 - rect.y - rect.h, rect.x, rect.h, rect.w),
        180 => NormRect::new(1.0 - rect.x - rect.w, 1.0 - rect.y - rect.h, rect.w, rect.h),
        270 => NormRect::new(rect.y, 1.0 - rect.x - rect.w, rect.h, rect.w),
        _ => rect,
    }
}

/// Inverse of [`rotate_rect`].
pub fn unrotate_rect(rect: NormRect, rotation: Rotation) -> NormRect {
    match rotation.degrees() {
        90 => NormRect::new(rect.y, 1.0 - rect.x - rect.w, rect.h, rect.w),
        180 => NormRect::new(1.0 - rect.x - rect.w, 1.0 - rect.y - rect.h, rect.w, rect.h),
        270 => NormRect::new(1.0 - rect.y - rect.h, rect.x, rect.h, rect.w),
        _ => rect,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum AnnotationKind {
    Highlight {
        rects: Vec<NormRect>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
    },
    Note {
        x: f32,
        y: f32,
        text: String,
    },
    Ink {
        points: Vec<NormPoint>,
    },
    Bookmark {},
}

/// A highlight, sticky note, ink stroke or bookmark on a page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: String,
    pub page: usize,
    pub color: MarkColor,
    #[serde(flatten)]
    pub kind: AnnotationKind,
}

impl Annotation {
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            AnnotationKind::Highlight { .. } => "highlight",
            AnnotationKind::Note { .. } => "note",
            AnnotationKind::Ink { .. } => "ink",
            AnnotationKind::Bookmark {} => "bookmark",
        }
    }

    pub fn label(&self) -> &'static str {
        match self.kind {
            AnnotationKind::Highlight { .. } => "Highlight",
            AnnotationKind::Note { .. } => "Note",
            AnnotationKind::Ink { .. } => "Drawing",
            AnnotationKind::Bookmark {} => "Bookmark",
        }
    }

    pub fn snippet(&self) -> String {
        match &self.kind {
            AnnotationKind::Highlight { text, .. } => {
                if text.is_empty() {
                    "Highlighted text".to_string()
                } else {
                    text.clone()
                }
            }
            AnnotationKind::Note { text, .. } => text.clone(),
            AnnotationKind::Ink { .. } => "Pen mark".to_string(),
            AnnotationKind::Bookmark {} => format!("Page {}", self.page),
        }
    }

    /// Vertical position in natural page space, used to sort marks on a page.
    pub fn page_position(&self) -> f32 {
        match &self.kind {
            AnnotationKind::Note { y, .. } => *y,
            AnnotationKind::Highlight { rects, .. } => rects.first().map(|r| r.y).unwrap_or(0.0),
            AnnotationKind::Ink { points } => points.first().map(|p| p.y).unwrap_or(0.0),
            AnnotationKind::Bookmark {} => 0.0,
        }
    }

    /// Bounding box in natural page space, if the mark has one (notes and bookmarks do not).
    pub fn bounds(&self) -> Option<NormRect> {
        match &self.kind {
            AnnotationKind::Highlight { rects, .. } => {
                rects.iter().copied().reduce(|acc, rect| acc.union(rect))
            }
            AnnotationKind::Ink { points } => {
                let mut iter = points.iter();
                let first = *iter.next()?;
                let (mut min_x, mut min_y, mut max_x, mut max_y) =
                    (first.x, first.y, first.x, first.y);
                for p in iter {
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);
                }
                Some(NormRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
            }
            AnnotationKind::Note { .. } | AnnotationKind::Bookmark {} => None,
        }
    }
}

/// Generate a unique id for a mark (timestamp + counter + process entropy).
pub fn new_mark_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    // Mix with the stack address of a local to add a little per-process entropy.
    let local = 0u8;
    let entropy = (&local as *const u8 as usize) as u64;
    let mixed = nanos ^ count.rotate_left(17) ^ entropy.rotate_left(33);
    format!("m-{nanos:x}-{count:x}-{:x}", mixed & 0xffff_ffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_demand_tab_settings_round_trip_independently() {
        let storage = crate::storage::Storage::open_in_memory().unwrap();
        let mut settings = storage.settings();
        assert!(settings.lazy_free_tabs);
        assert!(!settings.lazy_library_tabs);
        settings.lazy_free_tabs = false;
        storage.save_settings(&settings).unwrap();
        assert_eq!(storage.settings(), settings);
        settings.lazy_library_tabs = true;
        storage.save_settings(&settings).unwrap();
        assert_eq!(storage.settings(), settings);
    }

    #[test]
    fn older_settings_get_on_demand_tab_defaults() {
        let settings = crate::storage::Settings {
            remember_tabs: false,
            ..Default::default()
        };
        let mut json = serde_json::to_value(&settings).unwrap();
        let fields = json.as_object_mut().unwrap();
        fields.remove("lazy_free_tabs");
        fields.remove("lazy_library_tabs");
        let restored: crate::storage::Settings = serde_json::from_value(json).unwrap();
        assert_eq!(restored, settings);
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-6
    }

    fn rects_approx(a: NormRect, b: NormRect) -> bool {
        approx(a.x, b.x) && approx(a.y, b.y) && approx(a.w, b.w) && approx(a.h, b.h)
    }

    #[test]
    fn rotation_round_trips() {
        let point = NormPoint { x: 0.21, y: 0.77 };
        let rect = NormRect::new(0.13, 0.27, 0.31, 0.42);
        for deg in [0, 90, 180, 270] {
            let rot = Rotation::from_degrees(deg);
            let p = rotate_point(point, rot);
            let back = unrotate_point(p, rot);
            assert!(
                approx(back.x, point.x) && approx(back.y, point.y),
                "point {deg}"
            );

            let r = rotate_rect(rect, rot);
            let back = unrotate_rect(r, rot);
            assert!(rects_approx(back, rect), "rect {deg}");
        }
    }

    #[test]
    fn rotation_never_escapes_the_unit_square() {
        let point = NormPoint { x: 0.21, y: 0.77 };
        let rect = NormRect::new(0.13, 0.27, 0.31, 0.42);
        for deg in [90, 180, 270] {
            let rot = Rotation::from_degrees(deg);
            let p = rotate_point(point, rot);
            assert!((0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y));
            let r = rotate_rect(rect, rot);
            assert!(
                r.x >= 0.0 && r.y >= 0.0 && r.right() <= 1.0 + 1e-5 && r.bottom() <= 1.0 + 1e-5
            );
        }
    }

    #[test]
    fn rotation_normalizes_degrees() {
        assert_eq!(Rotation::from_degrees(450).degrees(), 90);
        assert_eq!(Rotation::from_degrees(-90).degrees(), 270);
        assert_eq!(Rotation::from_degrees(360).degrees(), 0);
    }

    #[test]
    fn mark_ids_are_unique() {
        let a = new_mark_id();
        let b = new_mark_id();
        assert_ne!(a, b);
    }

    #[test]
    fn clamp_to_page_rejects_non_finite_rects() {
        assert!(clamp_to_page(NormRect::new(f32::NAN, 0.1, 0.2, 0.2)).is_none());
        assert!(clamp_to_page(NormRect::new(0.1, f32::INFINITY, 0.2, 0.2)).is_none());
        assert!(clamp_to_page(NormRect::new(0.1, 0.2, f32::NAN, 0.2)).is_none());
        assert!(clamp_to_page(NormRect::new(0.1, 0.2, 0.2, f32::NEG_INFINITY)).is_none());
    }
}
