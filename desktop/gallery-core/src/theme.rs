//! Color roles from Android `DESIGN.md` / `colors.xml`.
//! Do not invent a new visual language for the desktop shell.

/// Main surface (`gallery_surface`).
pub const SURFACE: ColorRgb = ColorRgb::new(0x14, 0x17, 0x15);
/// Raised surfaces (`gallery_surface_container` / `gallery_container`).
pub const SURFACE_RAISED: ColorRgb = ColorRgb::new(0x1D, 0x22, 0x1E);
/// Green accent (`gallery_primary`).
pub const ACCENT: ColorRgb = ColorRgb::new(0xBD, 0xC9, 0xA4);
/// Main text (`gallery_foreground`).
pub const TEXT: ColorRgb = ColorRgb::new(0xE8, 0xEC, 0xE5);
/// Selected destination (`gallery_primary_container`).
pub const SELECTED: ColorRgb = ColorRgb::new(0x30, 0x3A, 0x29);
/// Muted supporting text (`gallery_muted`).
pub const MUTED: ColorRgb = ColorRgb::new(0xAD, 0xB5, 0xAA);
/// Outline (`gallery_outline`).
pub const OUTLINE: ColorRgb = ColorRgb::new(0x35, 0x3C, 0x35);
/// Text/icons on accent (`gallery_on_primary`).
pub const ON_ACCENT: ColorRgb = ColorRgb::new(0x19, 0x20, 0x12);

/// Simple sRGB color without pulling in a graphics crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorRgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl ColorRgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn to_rgba(self) -> [u8; 4] {
        [self.r, self.g, self.b, 255]
    }

    /// egui / glow style 0..=1 floats.
    pub fn to_f32(self) -> [f32; 3] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_tokens_match_colors_xml() {
        assert_eq!(SURFACE, ColorRgb::new(0x14, 0x17, 0x15));
        assert_eq!(SURFACE_RAISED, ColorRgb::new(0x1D, 0x22, 0x1E));
        assert_eq!(ACCENT, ColorRgb::new(0xBD, 0xC9, 0xA4));
        assert_eq!(TEXT, ColorRgb::new(0xE8, 0xEC, 0xE5));
        assert_eq!(SELECTED, ColorRgb::new(0x30, 0x3A, 0x29));
    }
}
