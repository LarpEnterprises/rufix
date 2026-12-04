//! Render loop, tone mapping and PNG output.

use crate::camera::Frame;
use crate::math::{hash3, Ray, Rng, Vec3};
use crate::scene::Scene;

/// One bounce beyond the primary hit is enough: the environment and the
/// softboxes carry the rest.
const MAX_DEPTH: u32 = 1;

pub fn render(scene: &Scene, frame: &Frame, width: u32, height: u32, samples: u32) -> Vec<u8> {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let samples = samples.max(1);
    let mut color = vec![Vec3::ZERO; w * h];
    let mut alpha = vec![0.0f32; w * h];

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(h)
        .max(1);
    let rows_per = h.div_ceil(threads);

    std::thread::scope(|scope| {
        let mut row_start = 0usize;
        for (band_color, band_alpha) in color
            .chunks_mut(rows_per * w)
            .zip(alpha.chunks_mut(rows_per * w))
        {
            let first = row_start;
            row_start += rows_per;
            scope.spawn(move || {
                let rows = rows_per.min(h.saturating_sub(first));
                for row in 0..rows {
                    let y = first + row;
                    for x in 0..w {
                        let mut sum = Vec3::ZERO;
                        let mut hits = 0.0f32;
                        let mut rng = Rng::new(hash3(x as u32, y as u32, 0x9e37));
                        for _sample in 0..samples {
                            let jx = rng.f32();
                            let jy = rng.f32();
                            let sx = ((x as f32 + jx) / w as f32) * 2.0 - 1.0;
                            let sy = 1.0 - ((y as f32 + jy) / h as f32) * 2.0;
                            let ray = Ray::new(frame.origin, frame.ray_dir(sx, sy));
                            if let Some(hit) = scene.hit(ray, 1e9) {
                                sum += scene.shade(&hit, ray, &mut rng, MAX_DEPTH);
                                hits += 1.0;
                            }
                        }
                        let inv = 1.0 / samples as f32;
                        band_color[row * w + x] = sum * inv;
                        band_alpha[row * w + x] = hits * inv;
                    }
                }
            });
        }
    });

    let mut out = vec![0u8; w * h * 4];
    for i in 0..w * h {
        let a = alpha[i];
        let radiance = if a > 0.0 { color[i] / a } else { Vec3::ZERO };
        let mapped = radiance * scene.exposure;
        out[i * 4] = to_byte(encode_srgb(tonemap(mapped.x)));
        out[i * 4 + 1] = to_byte(encode_srgb(tonemap(mapped.y)));
        out[i * 4 + 2] = to_byte(encode_srgb(tonemap(mapped.z)));
        out[i * 4 + 3] = to_byte(a.clamp(0.0, 1.0));
    }
    out
}

fn to_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Narkowicz' fitted ACES curve: a gentle filmic rolloff that keeps the white
/// plastic from clipping harshly.
fn tonemap(x: f32) -> f32 {
    let x = x.max(0.0);
    (x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)
}

fn encode_srgb(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}
