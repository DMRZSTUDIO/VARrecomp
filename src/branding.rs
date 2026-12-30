//! Application mark, creator logo and help mascot.
//! No image files are read at runtime; these bytes travel inside the EXE.

use anyhow::{Context, Result, bail, ensure};
use eframe::egui::{ColorImage, IconData};
use std::io::Cursor;

const PNG_BYTES: &[u8] = include_bytes!("../assets/varrecomp.png");
const MAX_DIMENSION: u32 = 4096;

fn decode_png(bytes: &[u8]) -> Result<IconData> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().context("Read embedded icon PNG")?;
    let info = reader.info();
    ensure!(
        info.width > 0
            && info.height > 0
            && info.width <= MAX_DIMENSION
            && info.height <= MAX_DIMENSION,
        "Embedded icon dimensions are not supported"
    );
    ensure!(
        info.animation_control.is_none(),
        "The application icon must be a still PNG"
    );
    let output_len = reader
        .output_buffer_size()
        .context("Embedded icon output size overflow")?;
    let mut pixels = vec![0; output_len];
    let output = reader
        .next_frame(&mut pixels)
        .context("Decode embedded icon PNG")?;
    ensure!(
        output.bit_depth == png::BitDepth::Eight,
        "Icon pixels must decode to 8-bit channels"
    );
    let pixels = &pixels[..output.buffer_size()];
    let mut rgba = Vec::with_capacity(output.width as usize * output.height as usize * 4);
    match output.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(pixels),
        png::ColorType::Rgb => {
            for rgb in pixels.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for pair in pixels.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[pair[0], pair[0], pair[0], pair[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for &gray in pixels {
                rgba.extend_from_slice(&[gray, gray, gray, 255]);
            }
        }
        png::ColorType::Indexed => bail!("Indexed icon was not expanded by the PNG decoder"),
    }
    ensure!(
        rgba.len() == output.width as usize * output.height as usize * 4,
        "Embedded icon has inconsistent pixel data"
    );
    Ok(IconData {
        rgba,
        width: output.width,
        height: output.height,
    })
}

/// Unmultiplied RGBA data for the native taskbar/title-bar/window icon.
pub fn load_icon_data() -> Result<IconData> {
    decode_png(PNG_BYTES)
}

fn color_image(bytes: &[u8]) -> Result<ColorImage> {
    let icon = decode_png(bytes)?;
    Ok(ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    ))
}

/// UI callers should create each texture once on first use and reuse it.
pub fn load_color_image() -> Result<ColorImage> {
    color_image(PNG_BYTES)
}

pub fn creator_image() -> Result<ColorImage> {
    color_image(include_bytes!("../assets/dmrz.png"))
}

pub fn professor_image() -> Result<ColorImage> {
    color_image(include_bytes!("../assets/professor.png"))
}

pub fn native_options(size: [f32; 2]) -> eframe::NativeOptions {
    // Assets are compiled into the executable, never loaded from the user's
    // working directory. A corrupt build must not silently use another icon.
    let icon = load_icon_data().expect("Embedded VARrecomp icon must be valid");
    eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size(size)
            .with_min_inner_size([900.0, 600.0])
            .with_drag_and_drop(true)
            .with_icon(icon),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_png_is_square_transparent_and_has_visible_artwork() {
        let icon = load_icon_data().unwrap();
        assert_eq!(icon.width, icon.height);
        assert!(icon.width >= 256 && icon.width.is_multiple_of(4));
        assert!(
            icon.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] == 0)
        );
        assert!(
            icon.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] >= 250)
        );
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
    }

    #[test]
    fn help_assets_keep_opaque_square_logo_and_full_alpha_mascot() {
        let logo = creator_image().unwrap();
        assert_eq!(logo.size, [128, 128]);
        assert!(logo.pixels.iter().all(|p| p.a() == 255));

        // Apply watermark opacity only in the UI, not in the embedded asset.
        let professor = professor_image().unwrap();
        assert_eq!(professor.size, [424, 424]);
        assert!(professor.pixels.iter().any(|p| p.a() == 255));
        for corner in [(0, 0), (423, 0), (0, 423), (423, 423)] {
            assert!(professor[corner].a() <= 2);
        }
    }

    #[test]
    fn header_and_viewport_use_the_same_dimensions_and_alpha() {
        let icon = load_icon_data().unwrap();
        let image = load_color_image().unwrap();
        assert_eq!(image.size, [icon.width as usize, icon.height as usize]);
        for (color, rgba) in image.pixels.iter().zip(icon.rgba.as_chunks::<4>().0) {
            assert_eq!(color.a(), rgba[3]);
        }
    }

    #[test]
    fn decoder_rejects_corrupt_png_and_expands_rgb_without_losing_channels() {
        assert!(decode_png(b"not a PNG").is_err());
        let mut encoded = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut encoded, 1, 1);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_color(png::ColorType::Rgb);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[12, 34, 56]).unwrap();
            writer.finish().unwrap();
        }
        let icon = decode_png(&encoded).unwrap();
        assert_eq!(icon.rgba, [12, 34, 56, 255]);
    }

    #[test]
    fn windows_ico_contains_bounded_frames_for_common_dpi_sizes() {
        let bytes = include_bytes!("../assets/varrecomp.ico");
        assert!(bytes.len() >= 6);
        assert_eq!(&bytes[..4], &[0, 0, 1, 0]);
        let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
        assert!(count >= 7);
        let directory_end = 6 + count * 16;
        assert!(directory_end <= bytes.len());
        let mut sizes = Vec::new();
        let mut ranges = Vec::new();
        for entry in bytes[6..directory_end].as_chunks::<16>().0 {
            let width = if entry[0] == 0 { 256 } else { entry[0] as u16 };
            let height = if entry[1] == 0 { 256 } else { entry[1] as u16 };
            assert_eq!(width, height);
            let length = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
            let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            assert!(length > 0 && offset >= directory_end);
            assert!(
                offset
                    .checked_add(length)
                    .is_some_and(|end| end <= bytes.len())
            );
            sizes.push(width);
            ranges.push((offset, offset + length));
            let decoded = decode_png(&bytes[offset..offset + length]).unwrap();
            assert_eq!(decoded.width, u32::from(width));
            assert_eq!(decoded.height, u32::from(height));
            assert!(
                decoded
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[3] < 8)
            );
        }
        ranges.sort_unstable();
        assert!(ranges.windows(2).all(|pair| pair[0].1 <= pair[1].0));
        for required in [16, 24, 32, 48, 64, 128, 256] {
            assert!(sizes.contains(&required), "Missing {required}px icon frame");
        }
    }
}
