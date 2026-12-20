//! Read an image from the Windows clipboard (PNG or CF_DIB/CF_DIBV5) without
//! adding an image or clipboard crate.

pub struct ClipboardImage {
    pub media_type: &'static str,
    pub bytes: Vec<u8>,
}

#[cfg(target_os = "windows")]
pub fn read_image() -> Option<ClipboardImage> {
    use std::ffi::c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(handle: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(handle: *mut c_void) -> i32;
        fn GlobalSize(handle: *mut c_void) -> usize;
    }

    fn wide(text: &str) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn clipboard_bytes(format: u32) -> Option<Vec<u8>> {
        // SAFETY: all clipboard and global-memory handles are used within the
        // open clipboard section and released before returning.
        unsafe {
            if IsClipboardFormatAvailable(format) == 0 {
                return None;
            }
            let handle = GetClipboardData(format);
            if handle.is_null() {
                return None;
            }
            let size = GlobalSize(handle);
            if size == 0 || size > 64 * 1024 * 1024 {
                return None;
            }
            let pointer = GlobalLock(handle) as *const u8;
            if pointer.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(pointer, size).to_vec();
            GlobalUnlock(handle);
            Some(bytes)
        }
    }

    let mut opened = false;
    for _ in 0..5 {
        // SAFETY: passing a null owner opens the clipboard for this thread.
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            opened = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !opened {
        return None;
    }
    let result = (|| {
        let png_name = wide("PNG");
        // SAFETY: png_name is NUL-terminated UTF-16.
        let png_format = unsafe { RegisterClipboardFormatW(png_name.as_ptr()) };
        if png_format != 0
            && let Some(bytes) = clipboard_bytes(png_format)
            && bytes.starts_with(&[0x89, b'P', b'N', b'G'])
        {
            return Some(ClipboardImage {
                media_type: "image/png",
                bytes,
            });
        }
        const CF_DIB: u32 = 8;
        const CF_DIBV5: u32 = 17;
        for format in [CF_DIBV5, CF_DIB] {
            if let Some(bytes) = clipboard_bytes(format)
                && let Some((width, height, rgba)) = decode_dib(&bytes)
                && let Ok(png) = encode_png(width, height, &rgba)
            {
                return Some(ClipboardImage {
                    media_type: "image/png",
                    bytes: png,
                });
            }
        }
        None
    })();
    // SAFETY: the clipboard was opened above and is closed exactly once.
    unsafe {
        CloseClipboard();
    }
    result
}

#[cfg(not(target_os = "windows"))]
pub fn read_image() -> Option<ClipboardImage> {
    None
}

pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Encode an egui clipboard image (used when egui-winit delivers
/// `Event::PasteImage`) as PNG bytes for the provider request.
pub fn encode_color_image(
    width: usize,
    height: usize,
    pixels: &[eframe::egui::Color32],
) -> Option<Vec<u8>> {
    if width == 0
        || height == 0
        || width > 16_384
        || height > 16_384
        || pixels.len() != width.checked_mul(height)?
    {
        return None;
    }
    let mut rgba = Vec::with_capacity(pixels.len() * 4);
    for pixel in pixels {
        rgba.extend_from_slice(&pixel.to_srgba_unmultiplied());
    }
    encode_png(width as u32, height as u32, &rgba).ok()
}

/// Decode a packed DIB (BITMAPINFOHEADER family) into top-down RGBA8.
pub fn decode_dib(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if data.len() < 40 {
        return None;
    }
    let u32_at = |offset: usize| -> Option<u32> {
        data.get(offset..offset + 4)
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    let u16_at = |offset: usize| -> Option<u16> {
        data.get(offset..offset + 2)
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
    };
    let header_size = u32_at(0)? as usize;
    if header_size < 40 || header_size > data.len() {
        return None;
    }
    let width = u32_at(4)? as i32;
    let height_raw = u32_at(8)? as i32;
    let bpp = u16_at(14)?;
    let compression = u32_at(16)?;
    if width <= 0 || height_raw == 0 || width > 16_384 || height_raw.unsigned_abs() > 16_384 {
        return None;
    }
    let top_down = height_raw < 0;
    let height = height_raw.unsigned_abs();
    let width = width as u32;
    let mut red_mask = 0u32;
    let mut green_mask = 0u32;
    let mut blue_mask = 0u32;
    if compression == 3 {
        if header_size >= 52 {
            red_mask = u32_at(40)?;
            green_mask = u32_at(44)?;
            blue_mask = u32_at(48)?;
        } else if header_size == 40 {
            if data.len() < 52 {
                return None;
            }
            red_mask = u32_at(40)?;
            green_mask = u32_at(44)?;
            blue_mask = u32_at(48)?;
        }
    }
    let palette_bytes = if bpp <= 8 {
        let entries = if compression == 3 { 0 } else { 1usize << bpp };
        entries * 4
    } else {
        0
    };
    let masks_bytes = if compression == 3 && header_size == 40 { 12 } else { 0 };
    let pixel_offset = header_size
        .checked_add(masks_bytes)?
        .checked_add(palette_bytes)?;
    if pixel_offset > data.len() {
        return None;
    }
    let bytes_per_pixel = match (bpp, compression) {
        (24, 0) => 3usize,
        (32, 0) | (32, 3) => 4usize,
        _ => return None,
    };
    let row_stride = ((width as usize * bpp as usize + 31) / 32) * 4;
    let pixel_bytes = row_stride.checked_mul(height as usize)?;
    if pixel_offset.checked_add(pixel_bytes)? > data.len() {
        return None;
    }
    let channel = |value: u32, mask: u32| -> u8 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let max = mask >> shift;
        let raw = (value & mask) >> shift;
        ((raw as u64 * 255 / max.max(1) as u64).min(255)) as u8
    };
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for row in 0..height as usize {
        let source_row = if top_down {
            row
        } else {
            height as usize - 1 - row
        };
        let start = pixel_offset + source_row * row_stride;
        for x in 0..width as usize {
            let offset = start + x * bytes_per_pixel;
            let (r, g, b) = match (bpp, compression) {
                (24, _) => (data[offset + 2], data[offset + 1], data[offset]),
                (32, 0) => (data[offset + 2], data[offset + 1], data[offset]),
                (32, 3) => {
                    let value = u32::from_le_bytes([
                        data[offset],
                        data[offset + 1],
                        data[offset + 2],
                        data[offset + 3],
                    ]);
                    (
                        channel(value, red_mask),
                        channel(value, green_mask),
                        channel(value, blue_mask),
                    )
                }
                _ => (0, 0, 0),
            };
            let target = (row * width as usize + x) * 4;
            rgba[target] = r;
            rgba[target + 1] = g;
            rgba[target + 2] = b;
            rgba[target + 3] = 255;
        }
    }
    Some((width, height, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_color_image_as_png() {
        let pixels = vec![
            eframe::egui::Color32::from_rgba_unmultiplied(255, 0, 0, 255),
            eframe::egui::Color32::from_rgba_unmultiplied(0, 255, 0, 255),
            eframe::egui::Color32::from_rgba_unmultiplied(0, 0, 255, 255),
            eframe::egui::Color32::from_rgba_unmultiplied(255, 255, 255, 255),
        ];
        let png = encode_color_image(2, 2, &pixels).expect("png");
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
        assert!(encode_color_image(0, 2, &pixels).is_none());
        assert!(encode_color_image(3, 2, &pixels).is_none());
    }

    #[test]
    fn decodes_bottom_up_24_bit_dib() {
        // 2x2 pixels: bottom row blue, green (BGR), top row red, white.
        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&2i32.to_le_bytes());
        dib[8..12].copy_from_slice(&2i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        // Row padded to 8 bytes for 2 pixels (6 bytes + 2 padding).
        dib.extend_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0]); // bottom: blue, green
        dib.extend_from_slice(&[0, 0, 255, 255, 255, 255, 0, 0]); // top: red, white
        let (width, height, rgba) = decode_dib(&dib).unwrap();
        assert_eq!((width, height), (2, 2));
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]); // top-left red
        assert_eq!(&rgba[4..8], &[255, 255, 255, 255]); // top-right white
        assert_eq!(&rgba[8..12], &[0, 0, 255, 255]); // bottom-left blue
        assert_eq!(&rgba[12..16], &[0, 255, 0, 255]); // bottom-right green
    }

    #[test]
    fn decodes_top_down_32_bit_bitfields_dib() {
        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&1i32.to_le_bytes());
        dib[8..12].copy_from_slice(&(-1i32).to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib[16..20].copy_from_slice(&3u32.to_le_bytes());
        dib.extend_from_slice(&0x00ff_0000u32.to_le_bytes());
        dib.extend_from_slice(&0x0000_ff00u32.to_le_bytes());
        dib.extend_from_slice(&0x0000_00ffu32.to_le_bytes());
        dib.extend_from_slice(&[0x20, 0x40, 0x80, 0xff]);
        let (_, _, rgba) = decode_dib(&dib).unwrap();
        assert_eq!(&rgba[0..4], &[0x80, 0x40, 0x20, 255]);
    }
}
