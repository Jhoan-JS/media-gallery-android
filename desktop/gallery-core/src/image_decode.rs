//! Still-image decode for thumbs / viewer (JPEG + PNG). No video codecs here.

use crate::error::{Result, VaultError};

/// Decoded RGBA8 bitmap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Decode JPEG or PNG bytes into RGBA8. Rejects empty / oversized payloads.
pub fn decode_rgba(bytes: &[u8]) -> Result<RgbaImage> {
    if bytes.is_empty() {
        return Err(VaultError::InvalidChunk("empty image"));
    }
    // Soft cap — gallery refuses to assemble >32 MiB; decode is for thumbs / stills.
    if bytes.len() > 32 * 1024 * 1024 {
        return Err(VaultError::Catalog("image too large to decode".into()));
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']) {
        return decode_png(bytes);
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        return decode_jpeg(bytes);
    }
    // Some connectors omit a sniffable header; try JPEG then PNG.
    decode_jpeg(bytes).or_else(|_| decode_png(bytes)).map_err(|_| {
        VaultError::Catalog("format not decoded as image (need JPEG or PNG)".into())
    })
}

fn decode_jpeg(bytes: &[u8]) -> Result<RgbaImage> {
    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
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
    Ok(RgbaImage {
        width,
        height,
        pixels: rgba,
    })
}

fn decode_png(bytes: &[u8]) -> Result<RgbaImage> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| VaultError::Catalog(format!("png header: {e}")))?;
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
    Ok(RgbaImage {
        width,
        height,
        pixels: rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn rejects_garbage() {
        assert!(decode_rgba(b"not-an-image").is_err());
    }
}
