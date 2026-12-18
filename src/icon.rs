//! The jpdf app icon: a paper-white open book on the oxblood ribbon tile.
//!
//! Drawn procedurally so one source feeds every consumer: the runtime window
//! icon ([`app_icon`]), the embedded Windows exe icon and installer icon
//! (`assets/jpdf.ico`, regenerated with `cargo run --release --example gen_icon`).

use eframe::egui::IconData;

/// Oxblood tile colour — matches `theme::palette(false).accent` (#9C3D26).
const ACCENT: [u8; 3] = [0x9C, 0x3D, 0x26];

const LEFT_PAGE: [(f32, f32); 6] = [
    (14.0, 21.0),
    (29.0, 17.5),
    (31.0, 19.0),
    (31.0, 46.5),
    (29.0, 45.0),
    (14.0, 48.0),
];
const RIGHT_PAGE: [(f32, f32); 6] = [
    (50.0, 21.0),
    (35.0, 17.5),
    (33.0, 19.0),
    (33.0, 46.5),
    (35.0, 45.0),
    (50.0, 48.0),
];

/// Render the icon as straight-alpha RGBA at `size` × `size` pixels
/// (3×3 supersampled; geometry is authored on a 64-unit grid).
pub fn icon_rgba(size: usize) -> Vec<u8> {
    const SUPERSAMPLE: usize = 3;
    let mut rgba = vec![0_u8; size * size * 4];
    if size == 0 {
        return rgba;
    }
    let samples = (SUPERSAMPLE * SUPERSAMPLE) as f32;
    let scale = 64.0 / size as f32;
    let blend = |a: u8, b: u8, t: f32| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    for y in 0..size {
        for x in 0..size {
            let mut tile = 0_u32;
            let mut pages = 0_u32;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let px = (x as f32 + (sx as f32 + 0.5) / SUPERSAMPLE as f32) * scale;
                    let py = (y as f32 + (sy as f32 + 0.5) / SUPERSAMPLE as f32) * scale;
                    if inside_rounded_square(px, py, 64.0, 15.0) {
                        tile += 1;
                    }
                    if inside_polygon(px, py, &LEFT_PAGE) || inside_polygon(px, py, &RIGHT_PAGE) {
                        pages += 1;
                    }
                }
            }
            let tile_a = tile as f32 / samples;
            let page_a = pages as f32 / samples;
            let index = (y * size + x) * 4;
            rgba[index] = blend(ACCENT[0], 255, page_a);
            rgba[index + 1] = blend(ACCENT[1], 255, page_a);
            rgba[index + 2] = blend(ACCENT[2], 255, page_a);
            rgba[index + 3] = (tile_a * 255.0).round() as u8;
        }
    }
    rgba
}

/// Window icon passed to eframe (64 px).
pub fn app_icon() -> IconData {
    const SIZE: usize = 64;
    IconData {
        rgba: icon_rgba(SIZE),
        width: SIZE as u32,
        height: SIZE as u32,
    }
}

fn inside_rounded_square(x: f32, y: f32, size: f32, radius: f32) -> bool {
    let half = size / 2.0;
    let inner = half - radius;
    let (dx, dy) = ((x - half).abs() - inner, (y - half).abs() - inner);
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    outside <= radius
}

fn inside_polygon(x: f32, y: f32, polygon: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let (xi, yi) = polygon[i];
        let (xj, yj) = polygon[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_transparent_in_corners_and_has_white_pages_on_oxblood() {
        let icon = icon_rgba(64);
        assert_eq!(icon.len(), 64 * 64 * 4);
        let px = |x: usize, y: usize| {
            let i = (y * 64 + x) * 4;
            [icon[i], icon[i + 1], icon[i + 2], icon[i + 3]]
        };
        // Rounded corner: outside the tile.
        assert_eq!(px(0, 0)[3], 0, "corner must be transparent");
        // Left page interior (20, 40): opaque paper white.
        assert_eq!(px(20, 40), [255, 255, 255, 255]);
        // Tile below the pages (10, 58): opaque oxblood accent.
        assert_eq!(px(10, 58), [ACCENT[0], ACCENT[1], ACCENT[2], 255]);
        for size in [16, 24, 32, 48, 256] {
            assert_eq!(icon_rgba(size).len(), size * size * 4);
        }
    }
}
