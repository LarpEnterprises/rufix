//! Camera and framing.

use crate::math::Vec3;
use crate::scene::Scene;

/// Pinhole camera in the stick's local space.
pub struct Frame {
    pub origin: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// Tangent of the half vertical field of view.
    pub tan_half: f32,
}

impl Frame {
    pub fn ray_dir(&self, x: f32, y: f32) -> Vec3 {
        (self.forward * 1.0 + self.right * (x * self.tan_half) + self.up * (y * self.tan_half))
            .normalize()
    }

    /// Equivalent focal length on a 36 mm sensor, for logging.
    pub fn focal_length_mm(&self) -> f32 {
        18.0 / self.tan_half
    }
}

/// Frames the stick the way the old Blender scene did: the camera sits in front
/// of and above it, aims at the centre of the model and the model spans `fill`
/// of the frame.
pub fn frame(scene: &Scene, fill: f32) -> Frame {
    // Same offset the Blender camera had relative to its target.
    let offset = Vec3::new(0.6, -11.5, 2.35);

    let points = scene.world_points();
    let min = points
        .iter()
        .fold(Vec3::splat(f32::INFINITY), |acc, &p| acc.min(p));
    let max = points
        .iter()
        .fold(Vec3::splat(f32::NEG_INFINITY), |acc, &p| acc.max(p));
    let center = (min + max) * 0.5;
    let eye = center + offset;

    let forward = (center - eye).normalize();
    let right = forward.cross(Vec3::Z).normalize();
    let up = right.cross(forward);

    let mut max_tan = 0.0f32;
    for p in &points {
        let dir = *p - eye;
        let along = dir.dot(forward);
        if along <= 1e-4 {
            continue;
        }
        let perp = (dir - forward * along).length();
        max_tan = max_tan.max(perp / along);
    }
    let tan_half = (max_tan / fill.max(0.1)).max(1e-3);

    // Everything is rendered in local space, so pull the camera in.
    let rt = scene.rot.transpose();
    Frame {
        origin: rt.mul_vec(eye),
        forward: rt.mul_vec(forward),
        right: rt.mul_vec(right),
        up: rt.mul_vec(up),
        tan_half,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_fits_the_stick() {
        let scene = crate::scene::build(1.7, 0.9);
        let frame = frame(&scene, 0.9);
        assert!(
            frame.tan_half > 0.05 && frame.tan_half < 0.3,
            "tan_half={}",
            frame.tan_half
        );
        assert!(frame.focal_length_mm() > 60.0 && frame.focal_length_mm() < 350.0);
        // The camera looks down at the stick from in front of it.
        assert!(frame.forward.y > 0.5);
    }
}
