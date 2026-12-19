//! The jpdf app icon: a rounded tile with a red geometric J and a baseline bar.
//!
//! Two colour variants share the same geometry:
//! - [`Variant::Dark`] (the exe/installer icon and dark mode): charcoal tile,
//!   red J, white baseline.
//! - [`Variant::Light`] (light mode): the tile and baseline are inverted —
//!   white tile with a neutral hairline ring, the same red J, charcoal baseline.
//!
//! Drawn procedurally so one source feeds every consumer: the runtime window
//! icon ([`app_icon`] / [`app_icon_variant`]), the in-app logo textures and the
//! embedded Windows icon (`assets/jpdf.ico`, regenerated with
//! `cargo run --release --example gen_icon`).

use eframe::egui::IconData;

/// Dark-variant tile colour (#181818).
pub const TILE: [u8; 3] = [0x18, 0x18, 0x18];
/// Brand mark red (#E5484D) in both variants.
pub const MARK: [u8; 3] = [0xE5, 0x48, 0x4D];
/// Baseline bar (white) in the dark variant.
pub const BAR: [u8; 3] = [0xFF, 0xFF, 0xFF];
/// Light-variant tile (white) and baseline/border (charcoal and neutral gray).
pub const LIGHT_TILE: [u8; 3] = [0xFF, 0xFF, 0xFF];
pub const LIGHT_BAR: [u8; 3] = [0x18, 0x18, 0x18];
pub const LIGHT_BORDER: [u8; 3] = [0xC9, 0xC9, 0xC9];

/// Which colour variant of the same logo geometry to draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Dark,
    Light,
}

/// Geometry is authored on a 64-unit grid and scaled to any output size.
const GRID: f32 = 64.0;
const TILE_RADIUS: f32 = 10.0;
/// Inset ring width of the light tile's hairline border on the 64-unit grid.
const LIGHT_BORDER_INSET: f32 = 3.0;
/// The J outline is scaled by 0.9 and shifted by (3.2, -0.8) on the grid.
const J_SCALE: f32 = 0.9;
const J_OFFSET: (f32, f32) = (3.2, -0.8);
/// Baseline bar: x 19..45, y 52.5..55.7, radius 1.6 on the grid.
const BAR_RECT: (f32, f32, f32, f32) = (19.0, 52.5, 45.0, 55.7);
const BAR_RADIUS: f32 = 1.6;

/// Render the default (dark) icon as straight-alpha RGBA at `size` × `size`
/// pixels (4×4 supersampled).
pub fn icon_rgba(size: usize) -> Vec<u8> {
    icon_rgba_variant(size, Variant::Dark)
}

/// Render a colour variant of the icon as straight-alpha RGBA at `size` ×
/// `size` pixels (4×4 supersampled).
pub fn icon_rgba_variant(size: usize, variant: Variant) -> Vec<u8> {
    const SUPERSAMPLE: usize = 4;
    let mut rgba = vec![0_u8; size * size * 4];
    if size == 0 {
        return rgba;
    }
    let samples = (SUPERSAMPLE * SUPERSAMPLE) as f32;
    let scale = GRID / size as f32;
    let j = j_polygon();
    let tile = match variant {
        Variant::Dark => TILE,
        Variant::Light => LIGHT_TILE,
    };
    let bar = match variant {
        Variant::Dark => BAR,
        Variant::Light => LIGHT_BAR,
    };
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0.0_f32; 3];
            let mut covered = 0_u32;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let px = (x as f32 + (sx as f32 + 0.5) / SUPERSAMPLE as f32) * scale;
                    let py = (y as f32 + (sy as f32 + 0.5) / SUPERSAMPLE as f32) * scale;
                    if !inside_rounded_square(px, py, GRID, TILE_RADIUS) {
                        continue;
                    }
                    covered += 1;
                    let color = if inside_rounded_rect(px, py, BAR_RECT, BAR_RADIUS) {
                        bar
                    } else if inside_j(px, py, &j) {
                        MARK
                    } else if variant == Variant::Light
                        && !inside_rounded_square_inset(
                            px,
                            py,
                            GRID,
                            TILE_RADIUS,
                            LIGHT_BORDER_INSET,
                        )
                    {
                        LIGHT_BORDER
                    } else {
                        tile
                    };
                    sum[0] += color[0] as f32;
                    sum[1] += color[1] as f32;
                    sum[2] += color[2] as f32;
                }
            }
            if covered == 0 {
                continue;
            }
            let index = (y * size + x) * 4;
            let cover = covered as f32;
            rgba[index] = (sum[0] / cover).round() as u8;
            rgba[index + 1] = (sum[1] / cover).round() as u8;
            rgba[index + 2] = (sum[2] / cover).round() as u8;
            rgba[index + 3] = (cover / samples * 255.0).round() as u8;
        }
    }
    rgba
}

/// Window icon passed to eframe (64 px, dark variant).
pub fn app_icon() -> IconData {
    app_icon_variant(Variant::Dark)
}

/// Window icon for a specific colour variant (64 px).
pub fn app_icon_variant(variant: Variant) -> IconData {
    const SIZE: usize = 64;
    IconData {
        rgba: icon_rgba_variant(SIZE, variant),
        width: SIZE as u32,
        height: SIZE as u32,
    }
}

/// Straight RGBA bitmap for the in-app logo texture (premultiplied by egui).
pub fn logo_texture_rgba(variant: Variant) -> (usize, Vec<u8>) {
    const SIZE: usize = 64;
    (SIZE, icon_rgba_variant(SIZE, variant))
}

fn inside_j(x: f32, y: f32, polygon: &[(f32, f32)]) -> bool {
    let gx = (x - J_OFFSET.0) / J_SCALE;
    let gy = (y - J_OFFSET.1) / J_SCALE;
    inside_polygon(gx, gy, polygon)
}

/// The geometric J as a closed polygon on the 64-unit grid (cubic beziers
/// flattened into 24 segments each).
fn j_polygon() -> Vec<(f32, f32)> {
    const STEPS: usize = 24;
    fn cubic(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32), t: f32) -> (f32, f32) {
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        (
            a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0,
            a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1,
        )
    }
    let mut pts = vec![(36.0, 12.0), (48.0, 12.0), (48.0, 37.0)];
    for (p0, p1, p2, p3) in [
        ((48.0, 37.0), (48.0, 47.5), (41.5, 54.0), (31.0, 54.0)),
        ((31.0, 54.0), (22.5, 54.0), (16.5, 49.5), (14.0, 42.5)),
    ] {
        for i in 1..=STEPS {
            pts.push(cubic(p0, p1, p2, p3, i as f32 / STEPS as f32));
        }
    }
    pts.push((24.5, 39.0));
    for (p0, p1, p2, p3) in [
        ((24.5, 39.0), (26.0, 42.5), (28.5, 44.0), (31.5, 44.0)),
        ((31.5, 44.0), (34.5, 44.0), (36.0, 42.0), (36.0, 38.0)),
    ] {
        for i in 1..=STEPS {
            pts.push(cubic(p0, p1, p2, p3, i as f32 / STEPS as f32));
        }
    }
    pts
}

fn inside_rounded_square(x: f32, y: f32, size: f32, radius: f32) -> bool {
    let half = size / 2.0;
    let inner = half - radius;
    let (dx, dy) = ((x - half).abs() - inner, (y - half).abs() - inner);
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    outside <= radius
}

/// `inside_rounded_square` inset by `inset` on every side (used for the light
/// variant's hairline border ring).
fn inside_rounded_square_inset(x: f32, y: f32, size: f32, radius: f32, inset: f32) -> bool {
    let center = size / 2.0;
    let half = center - inset;
    let inner_radius = (radius - inset).max(0.0);
    let inner = half - inner_radius;
    let (dx, dy) = ((x - center).abs() - inner, (y - center).abs() - inner);
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    outside <= inner_radius
}

fn inside_rounded_rect(x: f32, y: f32, rect: (f32, f32, f32, f32), radius: f32) -> bool {
    let (x0, y0, x1, y1) = rect;
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    let cx = x.clamp(x0 + radius, x1 - radius);
    let cy = y.clamp(y0 + radius, y1 - radius);
    (x - cx).powi(2) + (y - cy).powi(2) <= radius * radius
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
    fn icon_is_transparent_in_corners_with_red_j_and_white_baseline_on_charcoal() {
        let icon = icon_rgba(64);
        assert_eq!(icon.len(), 64 * 64 * 4);
        let px = |x: usize, y: usize| {
            let i = (y * 64 + x) * 4;
            [icon[i], icon[i + 1], icon[i + 2], icon[i + 3]]
        };
        // Rounded corner: outside the tile.
        assert_eq!(px(0, 0)[3], 0, "corner must be transparent");
        // Tile interior away from the mark (10, 10): opaque charcoal.
        assert_eq!(px(10, 10), [TILE[0], TILE[1], TILE[2], 255]);
        // J stem (40, 20): opaque mark red.
        assert_eq!(px(40, 20), [MARK[0], MARK[1], MARK[2], 255]);
        // Baseline bar (32, 54): opaque white.
        assert_eq!(px(32, 54), [BAR[0], BAR[1], BAR[2], 255]);
        // Rounded corner coverage is anti-aliased, not binary.
        let edge = px(2, 3);
        assert!(
            edge[3] > 0 && edge[3] < 255,
            "corner edge alpha {}",
            edge[3]
        );
        for size in [16, 24, 32, 48, 96, 256] {
            assert_eq!(icon_rgba(size).len(), size * size * 4);
        }
    }

    #[test]
    fn light_variant_inverts_tile_and_baseline_keeping_the_red_j() {
        let icon = icon_rgba_variant(64, Variant::Light);
        assert_eq!(icon.len(), 64 * 64 * 4);
        let px = |x: usize, y: usize| {
            let i = (y * 64 + x) * 4;
            [icon[i], icon[i + 1], icon[i + 2], icon[i + 3]]
        };
        assert_eq!(px(0, 0)[3], 0, "corner must be transparent");
        // Tile interior (10, 10): white.
        assert_eq!(
            px(10, 10),
            [LIGHT_TILE[0], LIGHT_TILE[1], LIGHT_TILE[2], 255]
        );
        // Border ring on the left edge (1, 32): neutral hairline.
        assert_eq!(
            px(1, 32),
            [LIGHT_BORDER[0], LIGHT_BORDER[1], LIGHT_BORDER[2], 255]
        );
        // J stem (40, 20): same mark red.
        assert_eq!(px(40, 20), [MARK[0], MARK[1], MARK[2], 255]);
        // Baseline bar (32, 54): charcoal.
        assert_eq!(px(32, 54), [LIGHT_BAR[0], LIGHT_BAR[1], LIGHT_BAR[2], 255]);
        for size in [16, 24, 32, 48, 96, 256] {
            assert_eq!(
                icon_rgba_variant(size, Variant::Light).len(),
                size * size * 4
            );
        }
    }
}
