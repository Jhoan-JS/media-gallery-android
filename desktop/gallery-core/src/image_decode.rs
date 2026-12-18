//! Still-image decode for thumbs / viewer (JPEG + PNG). No video codecs here.

use std::io::{self, BufRead, Read};

use crate::error::{Result, VaultError};

const VIEWER_EDGE: u32 = 2560;
const MAX_PNG_PIXELS: u32 = 32 * 1024 * 1024;
// Progressive JPEG retains full-image coefficients and lossless JPEG allocates
// full-resolution sample planes. Sequential DCT processes rows and scales as it decodes.
const MAX_BUFFERED_JPEG_PIXELS: u32 = 64 * 1024 * 1024;
const MAX_SCALED_JPEG_PREVIEW_PIXELS: u32 = 16 * 1024 * 1024;
// Bound the encoded work as well: JPEG can accumulate ICC segments before
// dimensions are known, and a visible job should not read a huge opaque file.
const MAX_PREVIEW_INPUT_BYTES: u64 = 128 * 1024 * 1024;
const PNG_SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";
const JPEG_SIGNATURE: [u8; 2] = [0xff, 0xd8];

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

/// Decode a JPEG or PNG preview without assembling the encoded original in RAM.
/// Supply a buffered reader so the decoder's small reads can reuse bytes.
pub fn decode_thumbnail_from_reader(reader: impl BufRead) -> Result<RgbaImage> {
    let mut reader = reader.take(MAX_PREVIEW_INPUT_BYTES);
    let mut signature = [0; PNG_SIGNATURE.len()];
    reader
        .read_exact(&mut signature[..2])
        .map_err(|error| image_io_error("image header", error))?;
    if signature[..2] == JPEG_SIGNATURE {
        let jpeg = signature[..2].chain(reader);
        return decode_jpeg(jpeg, PREVIEW_EDGE, Some(MAX_BUFFERED_JPEG_PIXELS));
    }
    if signature[..2] == PNG_SIGNATURE[..2] {
        reader
            .read_exact(&mut signature[2..])
            .map_err(|error| image_io_error("image header", error))?;
        if signature == PNG_SIGNATURE {
            return decode_png(signature.as_slice().chain(reader), PREVIEW_EDGE);
        }
    }
    Err(VaultError::Catalog(
        "format not decoded as image (need JPEG or PNG)".into(),
    ))
}

fn decode_image(bytes: &[u8], edge: u32) -> Result<RgbaImage> {
    if bytes.is_empty() {
        return Err(VaultError::InvalidChunk("empty image"));
    }
    // Soft cap — gallery refuses to assemble >32 MiB; decode is for thumbs / stills.
    if bytes.len() > 32 * 1024 * 1024 {
        return Err(VaultError::Catalog("image too large to decode".into()));
    }
    if bytes.starts_with(&PNG_SIGNATURE) {
        return decode_png(bytes, edge);
    }
    if bytes.starts_with(&JPEG_SIGNATURE) {
        return decode_jpeg(bytes, edge, None);
    }
    // Some connectors omit a sniffable header; try JPEG then PNG.
    decode_jpeg(bytes, edge, None)
        .or_else(|_| decode_png(bytes, edge))
        .map_err(|_| VaultError::Catalog("format not decoded as image (need JPEG or PNG)".into()))
}

fn decode_jpeg(
    reader: impl Read,
    edge: u32,
    max_buffered_pixels: Option<u32>,
) -> Result<RgbaImage> {
    let mut decoder = jpeg_decoder::Decoder::new(reader);
    decoder.set_max_decoding_buffer_size(64 * 1024 * 1024);
    decoder
        .read_info()
        .map_err(|error| jpeg_error("jpeg header", error))?;
    let info = decoder
        .info()
        .ok_or_else(|| VaultError::Catalog("jpeg missing info".into()))?;
    if info.coding_process != jpeg_decoder::CodingProcess::DctSequential
        && max_buffered_pixels
            .is_some_and(|limit| u32::from(info.width) * u32::from(info.height) > limit)
    {
        return Err(VaultError::Catalog(
            "JPEG exceeds the source pixel budget".into(),
        ));
    }
    let longest = u32::from(info.width.max(info.height));
    if longest > edge {
        let width = ((u32::from(info.width) * edge / longest).max(1)) as u16;
        let height = ((u32::from(info.height) * edge / longest).max(1)) as u16;
        decoder
            .scale(width, height)
            .map_err(|error| jpeg_error("jpeg scale", error))?;
    }
    if max_buffered_pixels.is_some()
        && decoder.info().is_some_and(|info| {
            u32::from(info.width) * u32::from(info.height) > MAX_SCALED_JPEG_PREVIEW_PIXELS
        })
    {
        return Err(VaultError::Catalog(
            "JPEG exceeds the decoded pixel budget".into(),
        ));
    }
    let pixels = decoder
        .decode()
        .map_err(|error| jpeg_error("jpeg decode", error))?;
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

fn decode_png(reader: impl Read, edge: u32) -> Result<RgbaImage> {
    let mut decoder = png::Decoder::new(reader);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|error| png_error("png header", error))?;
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
        .map_err(|error| png_error("png frame", error))?;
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

fn jpeg_error(stage: &str, error: jpeg_decoder::Error) -> VaultError {
    match error {
        jpeg_decoder::Error::Io(error) => image_io_error(stage, error),
        error => VaultError::Catalog(format!("{stage}: {error}")),
    }
}

fn png_error(stage: &str, error: png::DecodingError) -> VaultError {
    match error {
        png::DecodingError::IoError(error) => image_io_error(stage, error),
        error => VaultError::Catalog(format!("{stage}: {error}")),
    }
}

fn image_io_error(stage: &str, error: io::Error) -> VaultError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        VaultError::Catalog(format!("{stage}: {error}"))
    } else {
        VaultError::Io(error)
    }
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
    fn streaming_thumbnail_reads_a_large_jpeg_without_draining_trailing_bytes() {
        let mut bytes = encode_jpeg(&noisy_image(3072, 1536), 95).unwrap();
        let jpeg_end = bytes.len();
        assert!(jpeg_end > 2 * 1024 * 1024);
        let expected = decode_thumbnail(&bytes).unwrap();
        bytes.resize(jpeg_end + 2 * 1024 * 1024, 0);

        let mut input = io::Cursor::new(bytes);
        let image = decode_thumbnail_from_reader(io::BufReader::new(&mut input)).unwrap();
        assert_eq!((image.width, image.height), (384, 192));
        assert_eq!(image, expected);
        assert!(input.position() <= (jpeg_end + 8 * 1024) as u64);
    }

    #[test]
    fn streaming_thumbnail_downscales_a_png_larger_than_two_mib() {
        let original = noisy_image(1280, 720);
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, original.width, original.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&original.pixels).unwrap();
            writer.finish().unwrap();
        }
        assert!(
            bytes.len() > 2 * 1024 * 1024,
            "fixture: {} bytes",
            bytes.len()
        );
        let input = io::BufReader::with_capacity(4096, bytes.as_slice());
        let image = decode_thumbnail_from_reader(input).unwrap();
        assert_eq!((image.width, image.height), (384, 216));
        assert_eq!(image, decode_thumbnail(&bytes).unwrap());
    }

    #[test]
    fn streaming_png_matches_slice_with_a_reader_shorter_than_the_signature() {
        let bytes = include_bytes!("testdata_1x1.png");
        let input = io::BufReader::with_capacity(1, bytes.as_slice());
        assert_eq!(
            decode_thumbnail_from_reader(input).unwrap(),
            decode_thumbnail(bytes).unwrap()
        );
        assert!(matches!(
            decode_thumbnail_from_reader(&bytes[..6]),
            Err(VaultError::Catalog(_))
        ));
    }

    #[test]
    fn streaming_decoder_preserves_a_reader_failure() {
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _out: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "synthetic read failure",
                ))
            }
        }
        for signature in [JPEG_SIGNATURE.as_slice(), PNG_SIGNATURE.as_slice()] {
            let input = io::BufReader::new(signature.chain(FailingReader));
            assert!(matches!(
                decode_thumbnail_from_reader(input),
                Err(VaultError::Io(error)) if error.kind() == io::ErrorKind::TimedOut
            ));
        }
    }

    #[test]
    fn streaming_jpeg_limits_full_frame_coding_without_capping_sequential_dimensions() {
        let mut jpeg = encode_jpeg(&noisy_image(16, 16), 80).unwrap();
        let sof0 = jpeg
            .windows(2)
            .position(|pair| pair == [0xff, 0xc0])
            .unwrap();
        jpeg[sof0 + 5..sof0 + 7].copy_from_slice(&12_000u16.to_be_bytes());
        jpeg[sof0 + 7..sof0 + 9].copy_from_slice(&12_000u16.to_be_bytes());
        // Stop at the frame header so the test checks size policy without
        // creating a 144 MP fixture or decoding its fabricated scan data.
        let header_bytes = u16::from_be_bytes([jpeg[sof0 + 2], jpeg[sof0 + 3]]);
        jpeg.truncate(sof0 + 2 + usize::from(header_bytes));
        assert!(matches!(
            decode_thumbnail_from_reader(jpeg.as_slice()),
            Err(VaultError::Catalog(error)) if error.starts_with("jpeg decode:")
        ));
        jpeg[sof0 + 1] = 0xc2;
        assert!(matches!(
            decode_thumbnail_from_reader(jpeg.as_slice()),
            Err(VaultError::Catalog(error)) if error == "JPEG exceeds the source pixel budget"
        ));
        jpeg[sof0 + 1] = 0xc0;
        jpeg[sof0 + 5..sof0 + 7].copy_from_slice(&40_000u16.to_be_bytes());
        jpeg[sof0 + 7..sof0 + 9].copy_from_slice(&40_000u16.to_be_bytes());
        assert!(matches!(
            decode_thumbnail_from_reader(jpeg.as_slice()),
            Err(VaultError::Catalog(error)) if error == "JPEG exceeds the decoded pixel budget"
        ));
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
