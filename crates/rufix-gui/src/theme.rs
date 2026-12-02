//! Clean, minimal dark-neutral theme for Rufix.
//!
//! A single calm palette: deep slate canvas, lifted card surfaces, hairline
//! borders, readable text and one accent colour, plus the three semantic
//! colours used for success, warnings and destructive actions.

use gpui::{rgb, Hsla};

/// Raw hex values, handy for reference and for tests.
pub mod hex {
    pub const CANVAS: u32 = 0x0E1116;
    pub const SURFACE: u32 = 0x161B22;
    pub const SURFACE_SECONDARY: u32 = 0x1D2430;
    pub const BORDER: u32 = 0x2A3342;
    pub const TEXT: u32 = 0xF0F4F8;
    pub const MUTED: u32 = 0x8B98AB;
    pub const ACCENT: u32 = 0x3B82F6;
    pub const SUCCESS: u32 = 0x22C55E;
    pub const WARNING: u32 = 0xF59E0B;
    pub const DESTRUCTIVE: u32 = 0xEF4444;
}

fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Deep slate application background.
pub fn canvas() -> Hsla {
    color(hex::CANVAS)
}

/// Lifted card surface.
pub fn surface() -> Hsla {
    color(hex::SURFACE)
}

/// Secondary surface for inset controls, chips and inputs.
pub fn surface_secondary() -> Hsla {
    color(hex::SURFACE_SECONDARY)
}

/// Subtle 1px hairline border.
pub fn border() -> Hsla {
    color(hex::BORDER)
}

/// Crisp primary text.
pub fn text() -> Hsla {
    color(hex::TEXT)
}

/// Muted secondary text.
pub fn muted() -> Hsla {
    color(hex::MUTED)
}

/// Calm primary accent.
pub fn accent() -> Hsla {
    color(hex::ACCENT)
}

/// Success green.
pub fn success() -> Hsla {
    color(hex::SUCCESS)
}

/// Warning amber.
pub fn warning() -> Hsla {
    color(hex::WARNING)
}

/// Destructive red.
pub fn destructive() -> Hsla {
    color(hex::DESTRUCTIVE)
}

/// A translucent version of a palette colour (for hover states, overlays,
/// selected pills, etc.).
pub fn faded(color: Hsla, alpha: f32) -> Hsla {
    color.opacity(alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_maps_to_expected_hex_values() {
        assert_eq!(u32::from(gpui::rgb(hex::CANVAS)), 0x0E1116FF);
        assert_eq!(u32::from(gpui::rgb(hex::SURFACE)), 0x161B22FF);
        assert_eq!(u32::from(gpui::rgb(hex::BORDER)), 0x2A3342FF);
        assert_eq!(u32::from(gpui::rgb(hex::ACCENT)), 0x3B82F6FF);
        assert_eq!(u32::from(gpui::rgb(hex::DESTRUCTIVE)), 0xEF4444FF);
    }

    #[test]
    fn faded_reduces_alpha() {
        let a = faded(accent(), 0.25);
        assert!((a.a - 0.25).abs() < 1e-6);
        assert!(a.a < accent().a);
    }
}
