//! Vector icons drawn directly with egui's painter on a 24-unit grid
//! (Lucide-style strokes), so the binary stays small and icons are crisp.

use eframe::egui::{
    Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2,
    vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    FolderOpen,
    BookOpen,
    ChevronLeft,
    ChevronRight,
    ZoomIn,
    ZoomOut,
    FitWidth,
    FitHeight,
    ScrollVertical,
    ScrollHorizontal,
    RotateCcw,
    RotateCw,
    Lock,
    Unlock,
    PanelRight,
    Fullscreen,
    ExitFullscreen,
    Settings,
    Select,
    Highlighter,
    StickyNote,
    PenLine,
    Eraser,
    X,
    Trash,
    Check,
    Copy,
    ArrowRight,
    Rows3,
    Square,
    Minus,
    Plus,
    Gear,
    Bookmark,
    ChevronDown,
    ChevronUp,
    ArrowUpRight,
    Undo,
    Redo,
    Columns,
    Pin,
    Crown,
    Folder,
    FolderPlus,
    Refresh,
    Clock,
    Chat,
    Send,
    Stop,
    Scan,
    Search,
    Paperclip,
    FileText,
    /// AI presentation tab badge and workflow cards.
    Robot,
    /// Quiz loading indicator and exam cards.
    AcademicCap,
}

impl Icon {
    /// Total number of icons (keeps exhaustive matches honest in tests).
    pub const COUNT: usize = 55;
}

/// Paint a wider bookmark outline with a numeric count centered inside it
/// (used by the top-bar Marks button).
pub fn paint_bookmark_count(
    painter: &Painter,
    rect: Rect,
    color: Color32,
    text: &str,
    font: FontId,
) {
    let k = rect.width().min(rect.height()) / 24.0;
    let origin = pos2(rect.center().x - 12.0 * k, rect.center().y - 12.0 * k);
    let p = |x: f32, y: f32| pos2(origin.x + x * k, origin.y + y * k);
    painter.add(Shape::line(
        vec![
            p(3.8, 3.8),
            p(20.2, 3.8),
            p(20.2, 21.0),
            p(12.0, 16.2),
            p(3.8, 21.0),
            p(3.8, 3.8),
        ],
        Stroke::new(1.6, color),
    ));
    painter.text(p(12.0, 9.6), Align2::CENTER_CENTER, text, font, color);
}

/// Paint `icon` centered inside `rect`.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32, width: f32) {
    let k = rect.width().min(rect.height()) / 24.0;
    let origin = pos2(rect.center().x - 12.0 * k, rect.center().y - 12.0 * k);
    let p = |x: f32, y: f32| pos2(origin.x + x * k, origin.y + y * k);
    let stroke = Stroke::new(width, color);
    let line = |pts: Vec<Pos2>| {
        if pts.len() >= 2 {
            painter.add(Shape::line(pts, stroke));
        }
    };
    let seg = |x1: f32, y1: f32, x2: f32, y2: f32| {
        painter.line_segment([p(x1, y1), p(x2, y2)], stroke);
    };
    let circle = |cx: f32, cy: f32, r: f32| {
        painter.circle_stroke(p(cx, cy), r * k, stroke);
    };
    let arc = |cx: f32, cy: f32, r: f32, start: f32, sweep: f32| -> Vec<Pos2> {
        let n = ((sweep.abs() / 9.0).ceil() as usize).max(4);
        (0..=n)
            .map(|i| {
                let a = (start + sweep * i as f32 / n as f32).to_radians();
                p(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    };
    let rounded_rect = |x0: f32, y0: f32, x1: f32, y1: f32, radius: f32| {
        painter.rect_stroke(
            Rect::from_min_max(p(x0, y0), p(x1, y1)),
            CornerRadius::same((radius * k).round().clamp(0.0, 255.0) as u8),
            stroke,
            StrokeKind::Middle,
        );
    };
    let arrow_head = |tip: Pos2, dir: eframe::egui::Vec2, len: f32| {
        let len_px = len * k;
        let dir = dir.normalized();
        let back = -dir;
        for sign in [-1.0_f32, 1.0] {
            let (s, c) = (sign * 0.58).sin_cos();
            let wing = tip + vec2(back.x * c - back.y * s, back.x * s + back.y * c) * len_px;
            painter.line_segment([tip, wing], stroke);
        }
    };

    match icon {
        Icon::FolderOpen => {
            line(vec![
                p(3.5, 19.5),
                p(3.5, 6.0),
                p(8.8, 6.0),
                p(11.0, 8.6),
                p(17.6, 8.6),
                p(17.6, 11.2),
            ]);
            line(vec![
                p(3.5, 19.5),
                p(6.5, 11.8),
                p(20.8, 11.8),
                p(17.9, 19.5),
                p(3.5, 19.5),
            ]);
        }
        Icon::BookOpen => {
            line(vec![
                p(12.0, 6.6),
                p(8.5, 4.8),
                p(4.5, 4.2),
                p(3.0, 4.5),
                p(3.0, 18.4),
                p(4.5, 18.1),
                p(8.5, 18.7),
                p(12.0, 20.5),
            ]);
            line(vec![
                p(12.0, 6.6),
                p(15.5, 4.8),
                p(19.5, 4.2),
                p(21.0, 4.5),
                p(21.0, 18.4),
                p(19.5, 18.1),
                p(15.5, 18.7),
                p(12.0, 20.5),
            ]);
            seg(12.0, 6.6, 12.0, 20.5);
        }
        Icon::ChevronLeft => line(vec![p(15.0, 5.5), p(8.5, 12.0), p(15.0, 18.5)]),
        Icon::ChevronRight => line(vec![p(9.0, 5.5), p(15.5, 12.0), p(9.0, 18.5)]),
        Icon::Search => {
            circle(10.6, 10.6, 6.4);
            seg(15.4, 15.4, 20.2, 20.2);
        }
        Icon::ZoomIn | Icon::ZoomOut => {
            circle(10.8, 10.8, 6.6);
            seg(15.6, 15.6, 20.4, 20.4);
            seg(7.9, 10.8, 13.7, 10.8);
            if icon == Icon::ZoomIn {
                seg(10.8, 7.9, 10.8, 13.7);
            }
        }
        Icon::FitWidth => {
            seg(3.5, 12.0, 20.5, 12.0);
            line(vec![p(7.2, 8.2), p(3.5, 12.0), p(7.2, 15.8)]);
            line(vec![p(16.8, 8.2), p(20.5, 12.0), p(16.8, 15.8)]);
        }
        Icon::FitHeight => {
            seg(12.0, 3.5, 12.0, 20.5);
            line(vec![p(8.2, 7.2), p(12.0, 3.5), p(15.8, 7.2)]);
            line(vec![p(8.2, 16.8), p(12.0, 20.5), p(15.8, 16.8)]);
        }
        Icon::ScrollVertical => {
            line(vec![p(8.2, 9.0), p(12.0, 5.2), p(15.8, 9.0)]);
            line(vec![p(8.2, 15.0), p(12.0, 18.8), p(15.8, 15.0)]);
        }
        Icon::ScrollHorizontal => {
            line(vec![p(9.0, 8.2), p(5.2, 12.0), p(9.0, 15.8)]);
            line(vec![p(15.0, 8.2), p(18.8, 12.0), p(15.0, 15.8)]);
        }
        Icon::RotateCw | Icon::RotateCcw => {
            let sweep = if icon == Icon::RotateCw {
                300.0
            } else {
                -300.0
            };
            let start = if icon == Icon::RotateCw { -50.0 } else { 230.0 };
            let pts = arc(12.0, 12.3, 7.4, start, sweep);
            if let Some(&tip) = pts.last() {
                let end = (start + sweep).to_radians();
                let dir = if sweep > 0.0 {
                    vec2(-end.sin(), end.cos())
                } else {
                    vec2(end.sin(), -end.cos())
                };
                arrow_head(tip, dir, 3.3);
            }
            line(pts);
        }
        Icon::Lock => {
            rounded_rect(5.0, 10.8, 19.0, 20.6, 2.2);
            let mut pts = vec![p(8.2, 10.8), p(8.2, 8.2)];
            pts.extend(arc(12.0, 8.2, 3.8, 180.0, 180.0));
            pts.push(p(15.8, 10.8));
            line(pts);
        }
        Icon::Unlock => {
            rounded_rect(5.0, 10.8, 19.0, 20.6, 2.2);
            let mut pts = vec![p(8.2, 10.8), p(8.2, 7.6)];
            pts.extend(arc(12.0, 7.6, 3.8, 180.0, 142.0));
            line(pts);
        }
        Icon::PanelRight => {
            rounded_rect(3.4, 4.4, 20.6, 19.6, 2.6);
            seg(15.0, 4.4, 15.0, 19.6);
        }
        Icon::Fullscreen => {
            line(vec![p(4.0, 9.2), p(4.0, 4.0), p(9.2, 4.0)]);
            line(vec![p(14.8, 4.0), p(20.0, 4.0), p(20.0, 9.2)]);
            line(vec![p(20.0, 14.8), p(20.0, 20.0), p(14.8, 20.0)]);
            line(vec![p(9.2, 20.0), p(4.0, 20.0), p(4.0, 14.8)]);
        }
        Icon::ExitFullscreen => {
            line(vec![p(9.2, 4.0), p(9.2, 9.2), p(4.0, 9.2)]);
            line(vec![p(14.8, 4.0), p(14.8, 9.2), p(20.0, 9.2)]);
            line(vec![p(20.0, 14.8), p(14.8, 14.8), p(14.8, 20.0)]);
            line(vec![p(4.0, 14.8), p(9.2, 14.8), p(9.2, 20.0)]);
        }
        Icon::Settings => {
            seg(4.0, 7.0, 20.0, 7.0);
            seg(15.0, 4.4, 15.0, 9.6);
            seg(4.0, 12.0, 20.0, 12.0);
            seg(8.6, 9.4, 8.6, 14.6);
            seg(4.0, 17.0, 20.0, 17.0);
            seg(13.6, 14.4, 13.6, 19.6);
        }
        Icon::Select => line(vec![
            p(5.0, 3.2),
            p(6.1, 19.2),
            p(10.0, 15.3),
            p(12.8, 21.0),
            p(15.4, 19.7),
            p(12.6, 14.2),
            p(18.2, 14.1),
            p(5.0, 3.2),
        ]),
        Icon::Highlighter => {
            line(vec![
                p(9.0, 11.0),
                p(3.6, 16.4),
                p(3.6, 20.2),
                p(11.8, 20.2),
                p(14.9, 17.1),
            ]);
            line(vec![
                p(21.6, 12.0),
                p(17.2, 16.4),
                p(14.6, 16.4),
                p(9.6, 11.4),
                p(9.6, 8.8),
                p(14.2, 4.2),
                p(21.6, 12.0),
            ]);
        }
        Icon::StickyNote => {
            rounded_rect(4.0, 4.0, 20.0, 20.0, 3.0);
            line(vec![p(15.0, 4.0), p(15.0, 9.0), p(20.0, 9.0)]);
        }
        Icon::PenLine => {
            line(vec![p(12.0, 20.2), p(21.0, 20.2)]);
            line(vec![
                p(14.6, 4.6),
                p(19.0, 9.0),
                p(8.4, 19.6),
                p(4.2, 20.0),
                p(4.6, 15.8),
                p(14.6, 4.6),
            ]);
            seg(13.0, 6.2, 17.4, 10.6);
        }
        Icon::Eraser => {
            line(vec![
                p(7.4, 20.2),
                p(3.4, 16.2),
                p(13.0, 6.6),
                p(18.8, 12.4),
                p(13.0, 20.2),
            ]);
            seg(7.4, 20.2, 21.0, 20.2);
            seg(5.2, 11.4, 14.0, 20.2);
        }
        Icon::X => {
            seg(6.0, 6.0, 18.0, 18.0);
            seg(18.0, 6.0, 6.0, 18.0);
        }
        Icon::Trash => {
            seg(4.0, 6.8, 20.0, 6.8);
            line(vec![p(9.0, 6.8), p(9.0, 4.2), p(15.0, 4.2), p(15.0, 6.8)]);
            line(vec![p(6.2, 6.8), p(7.2, 20.0), p(16.8, 20.0), p(17.8, 6.8)]);
            seg(10.2, 10.6, 10.2, 16.4);
            seg(13.8, 10.6, 13.8, 16.4);
        }
        Icon::Check => line(vec![p(5.0, 12.6), p(10.0, 17.6), p(19.0, 6.6)]),
        Icon::Copy => {
            rounded_rect(8.0, 8.0, 20.0, 20.0, 2.4);
            line(vec![
                p(5.6, 15.4),
                p(3.4, 15.4),
                p(3.4, 3.4),
                p(15.4, 3.4),
                p(15.4, 5.6),
            ]);
        }
        Icon::ArrowRight => {
            seg(4.0, 12.0, 20.0, 12.0);
            line(vec![p(14.4, 6.6), p(19.8, 12.0), p(14.4, 17.4)]);
        }
        Icon::Rows3 => {
            seg(4.5, 6.0, 19.5, 6.0);
            seg(4.5, 12.0, 19.5, 12.0);
            seg(4.5, 18.0, 19.5, 18.0);
        }
        Icon::Square => {
            rounded_rect(4.2, 4.2, 19.8, 19.8, 2.6);
        }
        Icon::Minus => seg(5.5, 12.0, 18.5, 12.0),
        Icon::Plus => {
            seg(5.5, 12.0, 18.5, 12.0);
            seg(12.0, 5.5, 12.0, 18.5);
        }
        Icon::Gear => {
            // A simple cog: inner hub, outer ring and eight radial teeth.
            circle(12.0, 12.0, 3.0);
            circle(12.0, 12.0, 6.6);
            for index in 0..8 {
                let angle = (index as f32 * 45.0).to_radians();
                let (sin, cos) = angle.sin_cos();
                painter.line_segment(
                    [
                        p(12.0 + 6.6 * cos, 12.0 + 6.6 * sin),
                        p(12.0 + 9.4 * cos, 12.0 + 9.4 * sin),
                    ],
                    stroke,
                );
            }
        }
        Icon::Bookmark => line(vec![
            p(6.5, 4.2),
            p(17.5, 4.2),
            p(17.5, 20.0),
            p(12.0, 15.4),
            p(6.5, 20.0),
            p(6.5, 4.2),
        ]),
        Icon::ChevronDown => line(vec![p(6.0, 9.5), p(12.0, 15.5), p(18.0, 9.5)]),
        Icon::ChevronUp => line(vec![p(6.0, 14.5), p(12.0, 8.5), p(18.0, 14.5)]),
        Icon::ArrowUpRight => {
            seg(6.5, 17.5, 17.0, 7.0);
            line(vec![p(9.5, 7.0), p(17.0, 7.0), p(17.0, 14.5)]);
        }
        Icon::Undo => {
            line(vec![p(9.5, 4.5), p(4.5, 9.5), p(9.5, 14.5)]);
            line(vec![p(4.5, 9.5), p(14.5, 9.5)]);
            line(arc(14.5, 14.5, 5.0, -90.0, 180.0));
            line(vec![p(14.5, 19.5), p(11.0, 19.5)]);
        }
        Icon::Redo => {
            line(vec![p(14.5, 4.5), p(19.5, 9.5), p(14.5, 14.5)]);
            line(vec![p(19.5, 9.5), p(9.5, 9.5)]);
            line(arc(9.5, 14.5, 5.0, -90.0, -180.0));
            line(vec![p(9.5, 19.5), p(13.0, 19.5)]);
        }
        Icon::Columns => {
            rounded_rect(3.5, 4.5, 20.5, 19.5, 2.2);
            seg(12.0, 4.5, 12.0, 19.5);
        }
        Icon::Pin => {
            // Pushpin: cap, flared body/base and needle.
            seg(9.0, 4.5, 15.0, 4.5);
            line(vec![
                p(10.4, 4.5),
                p(10.4, 9.4),
                p(6.8, 13.4),
                p(17.2, 13.4),
                p(13.6, 9.4),
                p(13.6, 4.5),
            ]);
            seg(12.0, 13.4, 12.0, 20.0);
        }
        Icon::Crown => {
            line(vec![
                p(4.2, 16.8),
                p(4.8, 7.4),
                p(9.2, 11.8),
                p(12.0, 5.2),
                p(14.8, 11.8),
                p(19.2, 7.4),
                p(19.8, 16.8),
                p(4.2, 16.8),
            ]);
            seg(5.4, 20.0, 18.6, 20.0);
        }
        Icon::Folder => {
            line(vec![
                p(3.5, 19.0),
                p(3.5, 6.0),
                p(9.0, 6.0),
                p(11.2, 8.8),
                p(20.5, 8.8),
                p(20.5, 19.0),
                p(3.5, 19.0),
            ]);
        }
        Icon::FolderPlus => {
            line(vec![
                p(3.5, 19.0),
                p(3.5, 6.0),
                p(9.0, 6.0),
                p(11.2, 8.8),
                p(20.5, 8.8),
                p(20.5, 19.0),
                p(3.5, 19.0),
            ]);
            seg(9.0, 13.9, 15.0, 13.9);
            seg(12.0, 10.9, 12.0, 16.9);
        }
        Icon::Refresh => {
            let end = 240.0_f32.to_radians();
            let pts = arc(12.0, 12.0, 7.2, -60.0, 300.0);
            if let Some(&tip) = pts.last() {
                arrow_head(tip, vec2(-end.sin(), end.cos()), 3.3);
            }
            line(pts);
        }
        Icon::Clock => {
            circle(12.0, 12.0, 7.6);
            seg(12.0, 7.6, 12.0, 12.0);
            seg(12.0, 12.0, 15.4, 14.0);
        }
        Icon::Chat => {
            rounded_rect(4.0, 4.5, 20.0, 17.0, 3.0);
            line(vec![p(8.6, 17.0), p(8.6, 20.6), p(12.8, 17.0)]);
            seg(8.0, 9.4, 16.0, 9.4);
            seg(8.0, 12.4, 13.4, 12.4);
        }
        Icon::Send => {
            line(vec![
                p(20.5, 3.8),
                p(3.5, 10.6),
                p(10.6, 13.4),
                p(13.4, 20.5),
                p(20.5, 3.8),
            ]);
            seg(20.5, 3.8, 10.6, 13.4);
        }
        Icon::Stop => {
            painter.rect_filled(
                Rect::from_min_max(p(6.2, 6.2), p(17.8, 17.8)),
                CornerRadius::same(2),
                color,
            );
        }
        Icon::Scan => {
            line(vec![p(3.5, 8.5), p(3.5, 4.5), p(8.5, 4.5)]);
            line(vec![p(15.5, 4.5), p(20.5, 4.5), p(20.5, 8.5)]);
            line(vec![p(20.5, 15.5), p(20.5, 19.5), p(15.5, 19.5)]);
            line(vec![p(8.5, 19.5), p(3.5, 19.5), p(3.5, 15.5)]);
            seg(8.0, 12.0, 16.0, 12.0);
        }
        Icon::Paperclip => {
            // Upright paperclip: outer bottom loop, top turn and inner arm.
            let mut path = vec![p(6.5, 8.5), p(6.5, 16.0)];
            path.extend(arc(11.75, 16.0, 5.25, 180.0, -180.0));
            path.push(p(17.0, 7.0));
            path.extend(arc(13.25, 7.0, 3.75, 0.0, -180.0));
            path.push(p(9.5, 14.5));
            line(path);
        }
        Icon::FileText => {
            rounded_rect(5.0, 3.2, 19.0, 20.8, 2.4);
            seg(8.2, 9.2, 15.8, 9.2);
            seg(8.2, 12.8, 15.8, 12.8);
            seg(8.2, 16.4, 13.0, 16.4);
        }
        Icon::Robot => {
            // Simple robot face: antenna, rounded head, two eyes and a mouth.
            rounded_rect(4.4, 7.6, 19.6, 19.6, 3.4);
            seg(12.0, 7.6, 12.0, 5.4);
            painter.circle_filled(p(12.0, 4.0), 1.35 * k, color);
            painter.circle_filled(p(9.1, 12.4), 1.25 * k, color);
            painter.circle_filled(p(14.9, 12.4), 1.25 * k, color);
            seg(8.8, 16.1, 15.2, 16.1);
            seg(4.4, 11.6, 2.6, 11.6);
            seg(19.6, 11.6, 21.4, 11.6);
        }
        Icon::AcademicCap => {
            // Mortarboard diamond, cap underside and tassel.
            line(vec![
                p(12.0, 4.0),
                p(21.3, 8.1),
                p(12.0, 12.2),
                p(2.7, 8.1),
                p(12.0, 4.0),
            ]);
            line(vec![
                p(7.7, 10.0),
                p(7.7, 15.4),
                p(12.0, 17.4),
                p(16.3, 15.4),
                p(16.3, 10.0),
            ]);
            seg(20.2, 8.7, 20.2, 15.3);
            painter.circle_filled(p(20.2, 16.2), 1.05 * k, color);
        }
    }
}
