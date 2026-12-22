//! Regenerate `assets/jpdf.ico` from the same procedural icon the app uses
//! for its window (`jpdf::icon`).
//!
//! Usage: `cargo run --release --example gen_icon`
//!
//! The ICO stores classic 32-bit bottom-up DIB entries for 16–128 px (accepted
//! everywhere, including Inno Setup's SetupIconFile) and a PNG entry for 256 px.

use std::path::PathBuf;

/// Sizes stored in the icon.
const SIZES: [u32; 8] = [16, 24, 32, 40, 48, 64, 128, 256];

/// A 32-bit icon image: BITMAPINFOHEADER + bottom-up BGRA pixels + 1-bit mask.
fn dib_entry(size: u32, rgba: &[u8]) -> Vec<u8> {
    let n = size as usize;
    let mask_row = n.div_ceil(32) * 4;
    let xor_len = n * n * 4;
    let and_len = mask_row * n;
    let mut out = Vec::with_capacity(40 + xor_len + and_len);

    // BITMAPINFOHEADER (height doubles to cover the XOR + AND masks).
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(xor_len as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // resolution + palette fields

    // XOR bitmap: bottom-up rows of BGRA (straight alpha, as icons expect).
    for y in (0..n).rev() {
        for x in 0..n {
            let i = (y * n + x) * 4;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    // AND mask: 1 = transparent for legacy contexts, 0 = opaque.
    for y in (0..n).rev() {
        let mut row = vec![0u8; mask_row];
        for x in 0..n {
            if rgba[(y * n + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&row);
    }
    out
}

fn png_entry(size: u32) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("PNG header");
        writer
            .write_image_data(&jpdf::icon::icon_rgba(size as usize))
            .expect("PNG data");
    }
    out
}

fn main() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    std::fs::create_dir_all(&dir).expect("create assets dir");
    let path = dir.join("jpdf.ico");

    // Payloads: DIB for <= 128 px, PNG for 256 px.
    let images: Vec<(u32, Vec<u8>)> = SIZES
        .iter()
        .map(|&size| {
            let rgba = jpdf::icon::icon_rgba(size as usize);
            let data = if size >= 256 {
                png_entry(size)
            } else {
                dib_entry(size, &rgba)
            };
            (size, data)
        })
        .collect();

    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, data) in &images {
        let dimension = if *size >= 256 { 0u8 } else { *size as u8 }; // 0 means 256
        ico.push(dimension);
        ico.push(dimension);
        ico.push(0); // palette colours
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &images {
        ico.extend_from_slice(data);
    }
    std::fs::write(&path, &ico).expect("write jpdf.ico");
    println!("wrote {} ({} bytes)", path.display(), ico.len());
}
