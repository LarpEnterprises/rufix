//! Classic light-grey, monochrome design tokens for Rufix.
//!
//! The palette follows the Win32/Rufus look: `#F0F0F0` surfaces, black text,
//! crisp 1–2px bevels, white input wells and a single red reserved for
//! destructive actions. There is no colour accent and no rounding.

use gpui::{rgb, Hsla};

/// Humanist sans used for UI labels, values and body copy.
pub const FONT_SANS: &str = "DejaVu Sans";

/// Monospace used for identifiers, device paths and status readouts.
pub const FONT_MONO: &str = "DejaVu Sans Mono";

// Text sizes (px).
pub const TEXT_LABEL: f32 = 11.0;
pub const TEXT_BODY: f32 = 12.0;
pub const TEXT_TITLE: f32 = 13.0;

// Spacing scale (px).
pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;
pub const SPACE_5: f32 = 24.0;

// Layout metrics (px).
pub const CONTROL_H: f32 = 32.0;
pub const SEGMENT_H: f32 = 28.0;
pub const ROW_H: f32 = 32.0;
pub const DEVICE_ROW_H: f32 = 48.0;
pub const TOPBAR_H: f32 = 44.0;
pub const FOOTER_H: f32 = 56.0;
pub const LABEL_W: f32 = 132.0;
pub const CONTENT_MAX_W: f32 = 760.0;
pub const GUTTER: f32 = 16.0;

/// Raw hex values. These are the single source of truth for the palette and
/// are also used by the contrast tests.
pub mod hex {
    /// Window background and button faces.
    pub const CANVAS: u32 = 0xF0F0F0;
    /// Top bar, footer and hover wash.
    pub const PANEL: u32 = 0xE4E4E4;
    /// Slightly deeper hover wash.
    pub const HOVER: u32 = 0xE0E0E0;
    /// Pressed button face.
    pub const PRESSED: u32 = 0xD0D0D0;
    /// Input and list wells.
    pub const WHITE: u32 = 0xFFFFFF;
    /// Structural dividers.
    pub const RULE: u32 = 0xC8C8C8;
    /// Simple control outlines.
    pub const LINE: u32 = 0x8A8A8A;
    /// Outer bevel, top/left.
    pub const HIGHLIGHT: u32 = 0xFFFFFF;
    /// Inner bevel, top/left.
    pub const LIGHT: u32 = 0xDFDFDF;
    /// Inner bevel, bottom/right.
    pub const SHADOW: u32 = 0x808080;
    /// Outer bevel, bottom/right.
    pub const DARK: u32 = 0x000000;
    /// Primary text.
    pub const TEXT: u32 = 0x111111;
    /// Secondary text (`6.5:1` on the canvas).
    pub const MUTED: u32 = 0x555555;
    /// Destructive actions only (`5.8:1` on the canvas).
    pub const DANGER: u32 = 0xB42318;
    /// Hover shade for a black primary button.
    pub const PRIMARY_HOVER: u32 = 0x333333;
    /// Hover shade for the red destructive button.
    pub const DANGER_HOVER: u32 = 0x9A1C13;
    /// Text on black or red fills.
    pub const INVERSE: u32 = 0xF0F0F0;
}

fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

/// Window background and button faces.
pub fn canvas() -> Hsla {
    color(hex::CANVAS)
}

/// Top bar, footer and hover wash.
pub fn panel() -> Hsla {
    color(hex::PANEL)
}

/// Slightly deeper hover wash.
pub fn hover() -> Hsla {
    color(hex::HOVER)
}

/// Pressed button face.
pub fn pressed() -> Hsla {
    color(hex::PRESSED)
}

/// Input and list wells.
pub fn white() -> Hsla {
    color(hex::WHITE)
}

/// Structural dividers.
pub fn rule() -> Hsla {
    color(hex::RULE)
}

/// Simple control outlines.
pub fn line() -> Hsla {
    color(hex::LINE)
}

/// Outer bevel, top/left.
pub fn highlight() -> Hsla {
    color(hex::HIGHLIGHT)
}

/// Inner bevel, top/left.
pub fn light() -> Hsla {
    color(hex::LIGHT)
}

/// Inner bevel, bottom/right.
pub fn shadow() -> Hsla {
    color(hex::SHADOW)
}

/// Outer bevel, bottom/right.
pub fn dark() -> Hsla {
    color(hex::DARK)
}

/// Primary text.
pub fn text() -> Hsla {
    color(hex::TEXT)
}

/// Secondary text, labels and metadata.
pub fn muted() -> Hsla {
    color(hex::MUTED)
}

/// Destructive red. Reserved for actions that erase data.
pub fn danger() -> Hsla {
    color(hex::DANGER)
}

/// Text colour on black or red fills.
pub fn inverse() -> Hsla {
    color(hex::INVERSE)
}

/// Hover shade for a black primary button.
pub fn primary_hover() -> Hsla {
    color(hex::PRIMARY_HOVER)
}

/// Hover shade for the red destructive button.
pub fn danger_hover() -> Hsla {
    color(hex::DANGER_HOVER)
}

/// Background of a selected list row: black inversion.
pub fn selected_bg() -> Hsla {
    color(hex::DARK)
}

/// Text on a selected list row.
pub fn selected_text() -> Hsla {
    color(hex::INVERSE)
}

/// A translucent version of a palette colour (modal overlays only).
pub fn faded(color: Hsla, alpha: f32) -> Hsla {
    color.opacity(alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance of an sRGB channel in `0..=255`.
    fn channel_luminance(channel: u8) -> f32 {
        let c = f32::from(channel) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn relative_luminance(hex: u32) -> f32 {
        let r = channel_luminance(((hex >> 16) & 0xFF) as u8);
        let g = channel_luminance(((hex >> 8) & 0xFF) as u8);
        let b = channel_luminance((hex & 0xFF) as u8);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    /// WCAG 2.x contrast ratio between two packed `0xRRGGBB` colours.
    fn contrast_ratio(a: u32, b: u32) -> f32 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (lighter, darker) = if la >= lb { (la, lb) } else { (lb, la) };
        (lighter + 0.05) / (darker + 0.05)
    }

    #[test]
    fn palette_maps_to_expected_hex_values() {
        assert_eq!(u32::from(gpui::rgb(hex::CANVAS)), 0xF0F0F0FF);
        assert_eq!(u32::from(gpui::rgb(hex::PANEL)), 0xE4E4E4FF);
        assert_eq!(u32::from(gpui::rgb(hex::WHITE)), 0xFFFFFFFF);
        assert_eq!(u32::from(gpui::rgb(hex::RULE)), 0xC8C8C8FF);
        assert_eq!(u32::from(gpui::rgb(hex::LINE)), 0x8A8A8AFF);
        assert_eq!(u32::from(gpui::rgb(hex::TEXT)), 0x111111FF);
        assert_eq!(u32::from(gpui::rgb(hex::MUTED)), 0x555555FF);
        assert_eq!(u32::from(gpui::rgb(hex::DANGER)), 0xB42318FF);
        assert_eq!(u32::from(gpui::rgb(hex::INVERSE)), 0xF0F0F0FF);
    }

    #[test]
    fn palette_meets_wcag_contrast_targets() {
        assert!(
            contrast_ratio(hex::TEXT, hex::CANVAS) >= 7.0,
            "text on canvas must reach AAA: {}",
            contrast_ratio(hex::TEXT, hex::CANVAS)
        );
        assert!(
            contrast_ratio(hex::MUTED, hex::CANVAS) >= 4.5,
            "muted on canvas must reach AA: {}",
            contrast_ratio(hex::MUTED, hex::CANVAS)
        );
        assert!(
            contrast_ratio(hex::DANGER, hex::CANVAS) >= 4.5,
            "danger on canvas must reach AA: {}",
            contrast_ratio(hex::DANGER, hex::CANVAS)
        );
        assert!(
            contrast_ratio(hex::INVERSE, hex::TEXT) >= 7.0,
            "inverse on text must reach AAA: {}",
            contrast_ratio(hex::INVERSE, hex::TEXT)
        );
        assert!(
            contrast_ratio(hex::INVERSE, hex::DANGER) >= 4.5,
            "inverse on danger must reach AA: {}",
            contrast_ratio(hex::INVERSE, hex::DANGER)
        );
        assert!(
            contrast_ratio(hex::LINE, hex::CANVAS) >= 3.0,
            "control borders must reach 3:1: {}",
            contrast_ratio(hex::LINE, hex::CANVAS)
        );
    }

    #[test]
    fn surfaces_are_ordered_canvas_lightest() {
        let canvas = relative_luminance(hex::CANVAS);
        let panel = relative_luminance(hex::PANEL);
        let hover = relative_luminance(hex::HOVER);
        assert!(panel < canvas, "panel must sit below the canvas");
        assert!(hover < panel, "hover must deepen the panel");
        assert!(relative_luminance(hex::LINE) < relative_luminance(hex::RULE));
        assert!(relative_luminance(hex::RULE) < relative_luminance(hex::CANVAS));
    }

    #[test]
    fn bevel_colours_are_ordered() {
        assert!(relative_luminance(hex::DARK) < relative_luminance(hex::SHADOW));
        assert!(relative_luminance(hex::SHADOW) < relative_luminance(hex::LIGHT));
        assert!(relative_luminance(hex::LIGHT) < relative_luminance(hex::HIGHLIGHT));
    }

    #[test]
    fn faded_reduces_alpha() {
        let a = faded(text(), 0.25);
        assert!((a.a - 0.25).abs() < 1e-6);
        assert!(a.a < text().a);
    }
}
