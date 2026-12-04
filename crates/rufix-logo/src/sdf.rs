//! Signed distance primitives for the USB stick.
//!
//! The whole stick is built from a handful of rounded boxes and box
//! subtractions, which keeps the model exact enough for product-shot lighting
//! while avoiding a mesh/BVH pipeline.

use crate::math::Vec3;

#[derive(Clone, Copy, Debug)]
pub struct BBox {
    pub min: Vec3,
    pub max: Vec3,
}

impl BBox {
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    pub fn from_half(half: Vec3) -> Self {
        Self::new(-half, half)
    }

    pub fn translated(self, offset: Vec3) -> Self {
        Self::new(self.min + offset, self.max + offset)
    }

    pub fn corners(self) -> [Vec3; 8] {
        let (a, b) = (self.min, self.max);
        [
            Vec3::new(a.x, a.y, a.z),
            Vec3::new(b.x, a.y, a.z),
            Vec3::new(a.x, b.y, a.z),
            Vec3::new(b.x, b.y, a.z),
            Vec3::new(a.x, a.y, b.z),
            Vec3::new(b.x, a.y, b.z),
            Vec3::new(a.x, b.y, b.z),
            Vec3::new(b.x, b.y, b.z),
        ]
    }
}

pub enum SdfKind {
    Box { half: Vec3 },
    RoundBox { half: Vec3, radius: f32 },
    Difference { outer: Box<Sdf>, inner: Box<Sdf> },
    Translate { by: Vec3, inner: Box<Sdf> },
}

pub struct Sdf {
    pub kind: SdfKind,
    pub bounds: BBox,
}

impl Sdf {
    pub fn rect(half: Vec3) -> Self {
        Self {
            kind: SdfKind::Box { half },
            bounds: BBox::from_half(half),
        }
    }

    pub fn rounded(half: Vec3, radius: f32) -> Self {
        let r = radius.min(half.x).min(half.y).min(half.z);
        Self {
            kind: SdfKind::RoundBox { half, radius: r },
            bounds: BBox::from_half(half),
        }
    }

    /// Box between two corners, handy for cavities that run off one side.
    pub fn between(min: Vec3, max: Vec3) -> Self {
        let center = (min + max) * 0.5;
        let half = (max - min) * 0.5;
        Self::rect(half).translated(center)
    }

    pub fn difference(outer: Sdf, inner: Sdf) -> Self {
        let bounds = outer.bounds;
        Self {
            kind: SdfKind::Difference {
                outer: Box::new(outer),
                inner: Box::new(inner),
            },
            bounds,
        }
    }

    pub fn translated(self, by: Vec3) -> Self {
        let bounds = self.bounds.translated(by);
        Self {
            kind: SdfKind::Translate {
                by,
                inner: Box::new(self),
            },
            bounds,
        }
    }

    pub fn eval(&self, p: Vec3) -> f32 {
        match &self.kind {
            SdfKind::Box { half } => {
                let q = p.abs() - *half;
                q.max(Vec3::ZERO).length() + q.max_component().min(0.0)
            }
            SdfKind::RoundBox { half, radius } => {
                let q = p.abs() - *half + Vec3::splat(*radius);
                q.max(Vec3::ZERO).length() + q.max_component().min(0.0) - *radius
            }
            SdfKind::Difference { outer, inner } => outer.eval(p).max(-inner.eval(p)),
            SdfKind::Translate { by, inner } => inner.eval(p - *by),
        }
    }

    /// Sphere-trace a ray in the SDF's own space.
    pub fn march(&self, origin: Vec3, dir: Vec3, t_max: f32) -> Option<f32> {
        let (mut t, t_end) = ray_box(origin, dir, self.bounds)?;
        let t_end = t_end.min(t_max);
        if t < 0.0 {
            t = 0.0;
        }
        if t > t_end {
            return None;
        }
        for _ in 0..192 {
            let d = self.eval(origin + dir * t);
            if d < 2.0e-4 {
                return Some(t);
            }
            t += (d * 0.95).max(2.0e-5);
            if t > t_end {
                return None;
            }
        }
        None
    }

    /// Surface normal via the tetrahedron trick (four extra evaluations).
    pub fn normal(&self, p: Vec3) -> Vec3 {
        const E: f32 = 4.0e-4;
        const K: [Vec3; 4] = [
            Vec3::new(1.0, -1.0, -1.0),
            Vec3::new(-1.0, -1.0, 1.0),
            Vec3::new(-1.0, 1.0, -1.0),
            Vec3::new(1.0, 1.0, 1.0),
        ];
        let mut n = Vec3::ZERO;
        for k in K {
            n += k * self.eval(p + k * E);
        }
        n.normalize()
    }
}

fn ray_box(origin: Vec3, dir: Vec3, bounds: BBox) -> Option<(f32, f32)> {
    let inv = Vec3::new(1.0 / dir.x, 1.0 / dir.y, 1.0 / dir.z);
    let t_a = (bounds.min - origin) * inv;
    let t_b = (bounds.max - origin) * inv;
    let t_near = t_a.min(t_b);
    let t_far = t_a.max(t_b);
    let t_min = t_near.x.max(t_near.y).max(t_near.z);
    let t_max = t_far.x.min(t_far.y).min(t_far.z);
    if t_max >= t_min {
        Some((t_min, t_max))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_box_distance_and_normal() {
        let sdf = Sdf::rounded(Vec3::new(0.5, 0.2, 0.8), 0.05);
        assert!((sdf.eval(Vec3::ZERO) + 0.2).abs() < 1e-5);
        assert!(sdf.eval(Vec3::new(0.5, 0.0, 0.0)).abs() < 1e-5);
        assert!((sdf.eval(Vec3::new(0.55, 0.0, 0.0)) - 0.05).abs() < 1e-5);

        let n = sdf.normal(Vec3::new(0.5, 0.0, 0.0));
        assert!((n - Vec3::X).length() < 1e-3, "normal {n:?}");
    }

    #[test]
    fn difference_carves_a_slot() {
        let solid = Sdf::rect(Vec3::new(0.5, 0.5, 0.5));
        let slot = Sdf::rect(Vec3::new(0.5, 0.05, 0.5));
        let carved = Sdf::difference(solid, slot);
        assert!(carved.eval(Vec3::ZERO) > 0.0, "centre must be carved out");
        assert!(carved.eval(Vec3::new(0.4, 0.4, 0.4)) < 0.0);
    }
}
