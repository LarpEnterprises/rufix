//! Hand-drawn stroke font for the ASCII Tux.
//!
//! Only the glyphs the Tux needs are defined. Every stroke is a line segment
//! in cell-width units (x: 0..1 across the cell, y: 0..CELL_HEIGHT down the
//! cell), and the mask is pre-computed once from the distance to those
//! segments. That gives the thin, pad-printed look of the original and needs no
//! font file on the build machine.

/// Cell height in cell widths. Matches the tall, airy monospace spacing of a
/// text block printed on the stick.
pub const CELL_HEIGHT: f32 = 2.1;

/// Stroke half width in cell units.
const HALF_WIDTH: f32 = 0.040;

/// Coverage samples per cell edge.
const CELL_SAMPLES: usize = 96;

/// The classic low-resolution ASCII Tux, exactly as it was printed before.
pub const TUX: [&str; 7] = [
    "    .--.   ",
    "   |o_o |  ",
    "   |:_/ |  ",
    "  //   \\ \\ ",
    " (|     | )",
    "/'\\_   _/`\\",
    "\\___)=(___/",
];

/// A single glyph: line segments given in cell units.
struct Glyph {
    segments: &'static [(f32, f32, f32, f32)],
    circles: &'static [(f32, f32, f32)],
}

// Vertical metrics, in cell units (1 unit = one cell width).
const ASCENDER: f32 = 0.30;
const DESCENDER: f32 = 1.78;
const X_HEIGHT_MID: f32 = 1.02;

const SPACE: Glyph = Glyph {
    segments: &[],
    circles: &[],
};
const DOT: Glyph = Glyph {
    segments: &[],
    circles: &[(0.50, 1.64, 0.075)],
};
const APOSTROPHE: Glyph = Glyph {
    segments: &[(0.56, 0.30, 0.46, 0.54)],
    circles: &[],
};
const GRAVE: Glyph = Glyph {
    segments: &[(0.42, 0.30, 0.54, 0.54)],
    circles: &[],
};
const HYPHEN: Glyph = Glyph {
    segments: &[(0.24, X_HEIGHT_MID - 0.08, 0.76, X_HEIGHT_MID - 0.08)],
    circles: &[],
};
const UNDERSCORE: Glyph = Glyph {
    segments: &[(0.12, 1.58, 0.88, 1.58)],
    circles: &[],
};
const EQUALS: Glyph = Glyph {
    segments: &[
        (0.20, X_HEIGHT_MID - 0.16, 0.80, X_HEIGHT_MID - 0.16),
        (0.20, X_HEIGHT_MID + 0.12, 0.80, X_HEIGHT_MID + 0.12),
    ],
    circles: &[],
};
const BAR: Glyph = Glyph {
    segments: &[(0.50, ASCENDER, 0.50, DESCENDER)],
    circles: &[],
};
const SLASH: Glyph = Glyph {
    segments: &[(0.22, DESCENDER, 0.78, ASCENDER)],
    circles: &[],
};
const BACKSLASH: Glyph = Glyph {
    segments: &[(0.22, ASCENDER, 0.78, DESCENDER)],
    circles: &[],
};
const COLON: Glyph = Glyph {
    segments: &[],
    circles: &[(0.50, 0.82, 0.075), (0.50, 1.28, 0.075)],
};
const LOWER_O: Glyph = Glyph {
    segments: &[],
    circles: &[(0.50, X_HEIGHT_MID, 0.33)],
};
const PAREN_OPEN: Glyph = Glyph {
    segments: &[
        (0.70, 0.36, 0.56, 0.50),
        (0.56, 0.50, 0.48, 0.70),
        (0.48, 0.70, 0.48, 1.34),
        (0.48, 1.34, 0.56, 1.54),
        (0.56, 1.54, 0.70, 1.68),
    ],
    circles: &[],
};
const PAREN_CLOSE: Glyph = Glyph {
    segments: &[
        (0.30, 0.36, 0.44, 0.50),
        (0.44, 0.50, 0.52, 0.70),
        (0.52, 0.70, 0.52, 1.34),
        (0.52, 1.34, 0.44, 1.54),
        (0.44, 1.54, 0.30, 1.68),
    ],
    circles: &[],
};

fn glyph(c: char) -> &'static Glyph {
    match c {
        '.' => &DOT,
        '\'' => &APOSTROPHE,
        '`' => &GRAVE,
        '-' => &HYPHEN,
        '_' => &UNDERSCORE,
        '=' => &EQUALS,
        '|' => &BAR,
        '/' => &SLASH,
        '\\' => &BACKSLASH,
        ':' => &COLON,
        'o' => &LOWER_O,
        '(' => &PAREN_OPEN,
        ')' => &PAREN_CLOSE,
        _ => &SPACE,
    }
}

/// A pre-computed coverage map of the whole Tux block.
pub struct TextMask {
    pub width: usize,
    pub height: usize,
    /// Row-major coverage in `0..=1`.
    pub data: Vec<f32>,
}

impl TextMask {
    pub fn tux() -> Self {
        let cols = TUX[0].chars().count();
        let rows = TUX.len();
        let width = cols * CELL_SAMPLES;
        let height = (rows as f32 * CELL_HEIGHT * CELL_SAMPLES as f32).round() as usize;
        let mut data = vec![0.0f32; width * height];
        let texel = 1.0 / CELL_SAMPLES as f32;

        for (row, line) in TUX.iter().enumerate() {
            for (col, ch) in line.chars().enumerate() {
                let g = glyph(ch);
                if g.segments.is_empty() && g.circles.is_empty() {
                    continue;
                }
                let origin_x = col as f32;
                let origin_y = row as f32 * CELL_HEIGHT;
                // Only touch the texels of this cell (plus one for AA).
                let x0 = (col * CELL_SAMPLES).saturating_sub(2);
                let x1 = ((col + 1) * CELL_SAMPLES + 2).min(width);
                let y0 = (origin_y * CELL_SAMPLES as f32) as usize;
                let y1 = ((origin_y + CELL_HEIGHT) * CELL_SAMPLES as f32).ceil() as usize;
                let y1 = y1.min(height);

                for y in y0..y1 {
                    let py = (y as f32 + 0.5) * texel;
                    for x in x0..x1 {
                        let px = (x as f32 + 0.5) * texel;
                        // Bring this texel into the glyph's local cell space.
                        let lx = px - origin_x;
                        let ly = py - origin_y;
                        let d = glyph_distance(g, lx, ly);
                        let coverage = ((HALF_WIDTH - d) / texel + 0.5).clamp(0.0, 1.0);
                        if coverage > 0.0 {
                            data[y * width + x] = coverage;
                        }
                    }
                }
            }
        }

        Self {
            width,
            height,
            data,
        }
    }

    /// Bilinear sample with `u` running left to right, `v` top to bottom.
    pub fn sample(&self, u: f32, v: f32) -> f32 {
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return 0.0;
        }
        let fx = u * (self.width - 1) as f32;
        let fy = v * (self.height - 1) as f32;
        let x0 = fx as usize;
        let y0 = fy as usize;
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;
        let a = self.at(x0, y0) * (1.0 - tx) + self.at(x1, y0) * tx;
        let b = self.at(x0, y1) * (1.0 - tx) + self.at(x1, y1) * tx;
        a * (1.0 - ty) + b * ty
    }

    fn at(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.width + x]
    }
}

fn glyph_distance(g: &Glyph, x: f32, y: f32) -> f32 {
    let mut best = f32::INFINITY;
    for &(x0, y0, x1, y1) in g.segments {
        best = best.min(segment_distance(x, y, x0, y0, x1, y1));
    }
    for &(cx, cy, r) in g.circles {
        let d = ((x - cx) * (x - cx) + (y - cy) * (y - cy)).sqrt();
        best = best.min((d - r).abs());
    }
    best
}

fn segment_distance(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = x0 + dx * t;
    let cy = y0 + dy * t;
    ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tux_mask_has_strokes() {
        let mask = TextMask::tux();
        // More than a hairline, less than a solid block.
        let lit = mask.data.iter().filter(|&&v| v > 0.5).count() as f32;
        let share = lit / mask.data.len() as f32;
        assert!((0.005..0.08).contains(&share), "lit share {share}");

        // The vertical bar on the second Tux row is solid.
        let u = 3.5 / 11.0;
        let v = (1.0 + 1.0 / CELL_HEIGHT) / 7.0;
        assert!(
            mask.sample(u, v) > 0.9,
            "bar coverage {}",
            mask.sample(u, v)
        );

        // The leading spaces of the first row stay empty.
        assert_eq!(mask.sample(0.04, 0.04), 0.0);
    }
}
