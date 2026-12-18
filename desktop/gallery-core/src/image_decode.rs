//! Still-image decode for thumbs / viewer (JPEG + PNG). No video codecs here.

use crate::error::{Result, VaultError};

const VIEWER_EDGE: u32 = 2560;
const MAX_PNG_PIXELS: u32 = 32 * 1024 * 1024;

/// Decoded RGBA8 bitmap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Decode JPEG or PNG bytes into RGBA8. Rejects empty / oversized payloads.
pub fn decode_rgba(bytes: &[u8]) -> Result<RgbaImage> {
    decode_image(bytes, VIEWER_EDGE)
}

/// Decode a grid preview without retaining a viewer-sized RGBA texture.
pub fn decode_thumbnail(bytes: &[u8]) -> Result<RgbaImage> {
    decode_image(bytes, PREVIEW_EDGE)
}

fn decode_image(bytes: &[u8], edge: u32) -> Result<RgbaImage> {
    if bytes.is_empty() {
        return Err(VaultError::InvalidChunk("empty image"));
    }
    // Soft cap — gallery refuses to assemble >32 MiB; decode is for thumbs / stills.
    if bytes.len() > 32 * 1024 * 1024 {
        return Err(VaultError::Catalog("image too large to decode".into()));
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']) {
        return decode_png(bytes, edge);
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        return decode_jpeg(bytes, edge);
    }
    // Some connectors omit a sniffable header; try JPEG then PNG.
    decode_jpeg(bytes, edge)
        .or_else(|_| decode_png(bytes, edge))
        .map_err(|_| VaultError::Catalog("format not decoded as image (need JPEG or PNG)".into()))
}

fn decode_jpeg(bytes: &[u8], edge: u32) -> Result<RgbaImage> {
    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_max_decoding_buffer_size(64 * 1024 * 1024);
    decoder
        .read_info()
        .map_err(|e| VaultError::Catalog(format!("jpeg header: {e}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| VaultError::Catalog("jpeg missing info".into()))?;
    let longest = u32::from(info.width.max(info.height));
    if longest > edge {
        let width = ((u32::from(info.width) * edge / longest).max(1)) as u16;
        let height = ((u32::from(info.height) * edge / longest).max(1)) as u16;
        decoder
            .scale(width, height)
            .map_err(|e| VaultError::Catalog(format!("jpeg scale: {e}")))?;
    }
    let pixels = decoder
        .decode()
        .map_err(|e| VaultError::Catalog(format!("jpeg decode: {e}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| VaultError::Catalog("jpeg missing info".into()))?;
    let width = info.width as u32;
    let height = info.height as u32;
    let rgba = match info.pixel_format {
        jpeg_decoder::PixelFormat::L8 => pixels
            .into_iter()
            .flat_map(|y| [y, y, y, 255])
            .collect::<Vec<_>>(),
        jpeg_decoder::PixelFormat::RGB24 => pixels
            .chunks(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect::<Vec<_>>(),
        jpeg_decoder::PixelFormat::L16 | jpeg_decoder::PixelFormat::CMYK32 => {
            return Err(VaultError::Catalog("unsupported jpeg pixel format".into()));
        }
    };
    if rgba.len() != (width as usize) * (height as usize) * 4 {
        return Err(VaultError::Catalog("jpeg rgba size mismatch".into()));
    }
    Ok(scale_max_edge(
        &RgbaImage {
            width,
            height,
            pixels: rgba,
        },
        edge,
    ))
}

fn decode_png(bytes: &[u8], edge: u32) -> Result<RgbaImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|e| VaultError::Catalog(format!("png header: {e}")))?;
    let (width, height) = reader.info().size();
    if width
        .checked_mul(height)
        .is_none_or(|pixels| pixels > MAX_PNG_PIXELS)
    {
        return Err(VaultError::Catalog(
            "PNG exceeds the decoded pixel budget".into(),
        ));
    }
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| VaultError::Catalog(format!("png frame: {e}")))?;
    let width = info.width;
    let height = info.height;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => buf[..info.buffer_size()]
            .chunks(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::Grayscale => buf[..info.buffer_size()]
            .iter()
            .flat_map(|&y| [y, y, y, 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf[..info.buffer_size()]
            .chunks(2)
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        png::ColorType::Indexed => {
            return Err(VaultError::Catalog("indexed png not supported".into()));
        }
    };
    if rgba.len() != (width as usize) * (height as usize) * 4 {
        return Err(VaultError::Catalog("png rgba size mismatch".into()));
    }
    Ok(scale_max_edge(
        &RgbaImage {
            width,
            height,
            pixels: rgba,
        },
        edge,
    ))
}

/// Android `MediaCache.PREVIEW_EDGE`.
const PREVIEW_EDGE: u32 = 384;
/// Android `previewBytes` JPEG quality.
const PREVIEW_QUALITY: u8 = 80;

/// Android `previewBytes`: long edge ≤ 384, JPEG quality 80, one 128 KiB chunk.
///
/// A smaller frame is stored at its real size (never upscaled). A larger frame
/// is area-averaged down to 384 — not nearest-neighbor, and not halved again
/// just to squeeze a PNG into the chunk.
pub fn encode_preview(image: &RgbaImage) -> Result<Vec<u8>> {
    if image.width == 0 || image.height == 0 {
        return Err(VaultError::Catalog("empty video still".into()));
    }
    let scaled = scale_max_edge(image, PREVIEW_EDGE);
    // Quality steps only. Dropping the edge is what made high-detail clips blurry.
    for quality in [PREVIEW_QUALITY, 60, 45, 30, 20, 12] {
        let jpeg = encode_jpeg(&scaled, quality)?;
        if jpeg.len() <= crate::CHUNK_BYTES as usize {
            return Ok(jpeg);
        }
    }
    Err(VaultError::InvalidChunk("thumbnail size"))
}

/// Area-average downscale. Frames already within `edge` are returned unchanged.
fn scale_max_edge(src: &RgbaImage, edge: u32) -> RgbaImage {
    let max_dim = src.width.max(src.height).max(1);
    if max_dim <= edge {
        return src.clone();
    }
    let w = (u64::from(src.width) * u64::from(edge) / u64::from(max_dim)).max(1) as u32;
    let h = (u64::from(src.height) * u64::from(edge) / u64::from(max_dim)).max(1) as u32;
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        let y0 = ((u64::from(y) * u64::from(src.height)) / u64::from(h)) as u32;
        let y1 = ((u64::from(y + 1) * u64::from(src.height)) / u64::from(h)) as u32;
        let y1 = y1.max(y0.saturating_add(1)).min(src.height);
        for x in 0..w {
            let x0 = ((u64::from(x) * u64::from(src.width)) / u64::from(w)) as u32;
            let x1 = ((u64::from(x + 1) * u64::from(src.width)) / u64::from(w)) as u32;
            let x1 = x1.max(x0.saturating_add(1)).min(src.width);
            let mut acc = [0u64; 4];
            let mut count = 0u64;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let si = ((sy * src.width + sx) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += u64::from(src.pixels[si + c]);
                    }
                    count += 1;
                }
            }
            let di = ((y * w + x) * 4) as usize;
            let count = count.max(1);
            for c in 0..4 {
                pixels[di + c] = (acc[c] / count) as u8;
            }
        }
    }
    RgbaImage {
        width: w,
        height: h,
        pixels,
    }
}

fn encode_jpeg(image: &RgbaImage, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut out, quality);
    encoder
        .encode(
            &image.pixels,
            image.width as u16,
            image.height as u16,
            jpeg_encoder::ColorType::Rgba,
        )
        .map_err(|e| VaultError::Catalog(format!("jpeg encode: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_indexed_png_with_transparency() {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_palette(vec![12, 34, 56]);
        encoder.set_trns(vec![128]);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0]).unwrap();
        writer.finish().unwrap();
        let img = decode_rgba(&bytes).unwrap();
        assert_eq!(img.pixels, [12, 34, 56, 128]);
    }

    #[test]
    fn decodes_jpeg() {
        let bytes = include_bytes!("testdata_demo.jpg");
        let img = decode_rgba(bytes).unwrap();
        assert!(img.width >= 1 && img.height >= 1);
        assert_eq!(img.pixels.len(), (img.width * img.height * 4) as usize);
    }

    #[test]
    fn decodes_png() {
        let bytes = include_bytes!("testdata_1x1.png");
        let img = decode_rgba(bytes).unwrap();
        assert_eq!((img.width, img.height), (1, 1));
        assert_eq!(img.pixels.len(), 4);
    }

    #[test]
    fn grid_thumbnail_downscales_a_large_compressed_jpeg() {
        let image = RgbaImage {
            width: 1280,
            height: 640,
            pixels: vec![128; 1280 * 640 * 4],
        };
        let bytes = encode_jpeg(&image, 80).unwrap();
        assert!(bytes.len() <= crate::CHUNK_BYTES as usize);
        let thumbnail = decode_thumbnail(&bytes).unwrap();
        assert_eq!((thumbnail.width, thumbnail.height), (384, 192));
        assert_eq!(decode_rgba(&bytes).unwrap().width, 1280);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode_rgba(b"not-an-image").is_err());
    }

    #[test]
    fn preview_png_roundtrip_fits_one_chunk() {
        let image = RgbaImage {
            width: 800,
            height: 200,
            pixels: vec![40u8; 800 * 200 * 4],
        };
        let png = encode_preview(&image).unwrap();
        assert!(png.starts_with(&[0xff, 0xd8]));
        assert!(png.len() <= crate::CHUNK_BYTES as usize);
        let back = decode_rgba(&png).unwrap();
        assert!(back.width <= 384 && back.height <= 384);
        assert_eq!(back.width.max(back.height), 384);
    }

    #[test]
    fn high_detail_preview_stays_384_and_is_not_stretched() {
        // Photographic noise does not fit in a 128 KiB PNG at 384 px, so the
        // old encoder halved the edge until it did. Android stores a JPEG
        // (quality 80) at PREVIEW_EDGE and never upscales a smaller frame.
        let big = noisy_image(960, 540);
        let bytes = encode_preview(&big).unwrap();
        assert!(
            bytes.starts_with(&[0xff, 0xd8]),
            "preview must be a JPEG still, got {:02x?}",
            &bytes[..bytes.len().min(8)]
        );
        assert!(bytes.len() <= crate::CHUNK_BYTES as usize);
        let back = decode_rgba(&bytes).unwrap();
        assert_eq!(
            back.width.max(back.height),
            384,
            "long edge {}x{} — high-detail still was crushed",
            back.width,
            back.height
        );
        let ratio = back.width as f32 / back.height as f32;
        assert!(
            (ratio - 960.0 / 540.0).abs() < 0.05,
            "aspect stretched: {ratio}"
        );

        let small = noisy_image(120, 80);
        let small_bytes = encode_preview(&small).unwrap();
        let small_back = decode_rgba(&small_bytes).unwrap();
        assert_eq!(
            (small_back.width, small_back.height),
            (120, 80),
            "smaller-than-384 frame was scaled"
        );
    }

    fn noisy_image(width: u32, height: u32) -> RgbaImage {
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let mut state = 0x1234_5678u32;
        for px in pixels.chunks_mut(4) {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            px[0] = (state >> 16) as u8;
            px[1] = (state >> 8) as u8;
            px[2] = state as u8;
            px[3] = 255;
        }
        RgbaImage {
            width,
            height,
            pixels,
        }
    }
}
