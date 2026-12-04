//! The USB stick model, its materials, lights and ray queries.

use crate::glyphs::{TextMask, CELL_HEIGHT};
use crate::math::{Mat3, Ray, Rng, Vec3};
use crate::sdf::Sdf;

pub const BODY_W: f32 = 1.0;
pub const BODY_D: f32 = 0.36;
pub const PLUG_W: f32 = 0.62;
pub const PLUG_D: f32 = 0.24;
pub const PLUG_H: f32 = 0.62;

#[derive(Clone, Copy, Debug)]
pub struct Material {
    pub albedo: Vec3,
    pub roughness: f32,
    pub metallic: f32,
}

impl Material {
    pub fn dielectric(albedo: Vec3, roughness: f32) -> Self {
        Self {
            albedo,
            roughness,
            metallic: 0.0,
        }
    }

    pub fn metal(albedo: Vec3, roughness: f32) -> Self {
        Self {
            albedo,
            roughness,
            metallic: 1.0,
        }
    }
}

/// The pad-printed Tux on the body's front face.
#[derive(Clone, Copy, Debug)]
pub struct Decal {
    pub x0: f32,
    pub x1: f32,
    pub z0: f32,
    pub z1: f32,
    pub ink: Vec3,
    pub ink_roughness: f32,
}

impl Decal {
    /// Coverage of the printed ink at a point on the front face, `0..=1`.
    pub fn coverage(&self, text: &TextMask, p: Vec3) -> f32 {
        if p.x < self.x0 || p.x > self.x1 || p.z < self.z0 || p.z > self.z1 {
            return 0.0;
        }
        let u = (p.x - self.x0) / (self.x1 - self.x0);
        let v = (self.z1 - p.z) / (self.z1 - self.z0);
        text.sample(u, v)
    }
}

pub struct Shape {
    pub sdf: Sdf,
    pub material: Material,
    pub decal: Option<Decal>,
}

pub struct Hit {
    pub p: Vec3,
    pub n: Vec3,
    pub material: Material,
    pub decal: Option<Decal>,
}

pub struct AreaLight {
    pub center: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub half_w: f32,
    pub half_h: f32,
    pub normal: Vec3,
    pub color: Vec3,
    pub power: f32,
}

impl AreaLight {
    pub fn sample(&self, rng: &mut Rng) -> Vec3 {
        let a = rng.range(-1.0, 1.0) * self.half_w;
        let b = rng.range(-1.0, 1.0) * self.half_h;
        self.center + self.right * a + self.up * b
    }
}

pub struct Scene {
    /// Stick rotation, local space -> world space.
    pub rot: Mat3,
    pub shapes: Vec<Shape>,
    pub lights: Vec<AreaLight>,
    pub text: TextMask,
    /// Linear multiplier applied before tone mapping.
    pub exposure: f32,
}

impl Scene {
    pub fn world_points(&self) -> Vec<Vec3> {
        let mut points = Vec::new();
        for shape in &self.shapes {
            for corner in shape.sdf.bounds.corners() {
                points.push(self.rot.mul_vec(corner));
            }
        }
        points
    }

    pub fn hit(&self, ray: Ray, t_max: f32) -> Option<Hit> {
        let mut best: Option<(f32, usize)> = None;
        let mut closest = t_max;
        for (index, shape) in self.shapes.iter().enumerate() {
            if let Some(t) = shape.sdf.march(ray.origin, ray.dir, closest) {
                if t < closest {
                    closest = t;
                    best = Some((t, index));
                }
            }
        }
        best.map(|(t, index)| {
            let shape = &self.shapes[index];
            let p = ray.at(t);
            Hit {
                p,
                n: shape.sdf.normal(p),
                material: shape.material,
                decal: shape.decal,
            }
        })
    }

    pub fn occluded(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> bool {
        self.shapes
            .iter()
            .any(|shape| shape.sdf.march(origin, dir, max_dist).is_some())
    }
}

fn rgb(r: f32, g: f32, b: f32) -> Vec3 {
    Vec3::new(r, g, b)
}

/// Build the stick in local space, with the lights pulled into that space too.
pub fn build(length: f32, exposure: f32) -> Scene {
    let rot = Mat3::from_euler_xyz(
        (-18.0f32).to_radians(),
        (-20.0f32).to_radians(),
        (-12.0f32).to_radians(),
    );
    let rot_t = rot.transpose();

    let top = length * 0.5;
    let plug_z = top + 0.04 + PLUG_H * 0.5;

    let plastic = Material::dielectric(rgb(0.70, 0.70, 0.68), 0.52);
    let seam = Material::dielectric(rgb(0.03, 0.03, 0.032), 0.8);
    let inside = Material::dielectric(rgb(0.02, 0.02, 0.022), 0.6);
    let tongue = Material::dielectric(rgb(0.75, 0.75, 0.73), 0.42);
    let gold = Material::metal(rgb(1.0, 0.76, 0.34), 0.25);
    let metal = Material::metal(rgb(0.80, 0.80, 0.82), 0.30);

    let mut shapes = Vec::new();

    // Body: a rounded block cut in two by a hairline parting seam.
    let body = Sdf::rounded(Vec3::new(BODY_W * 0.5, BODY_D * 0.5, length * 0.5), 0.06);
    let seam_cutter = Sdf::rect(Vec3::new(BODY_W + 0.5, 0.003, length * 0.5 + 0.5));
    let cell_w = BODY_W * 0.74 / 11.0;
    let block_h = 7.0 * cell_w * CELL_HEIGHT;
    let block_center = -0.01 * length;
    shapes.push(Shape {
        sdf: Sdf::difference(body, seam_cutter),
        material: plastic,
        decal: Some(Decal {
            x0: -BODY_W * 0.74 * 0.5,
            x1: BODY_W * 0.74 * 0.5,
            z0: block_center - block_h * 0.5,
            z1: block_center + block_h * 0.5,
            ink: rgb(0.012, 0.012, 0.014),
            ink_roughness: 0.55,
        }),
    });

    // The dark core that shows through the parting seam. It stays well inside
    // the rounded outline so no sharp corner pokes through the bevel.
    shapes.push(Shape {
        sdf: Sdf::rounded(
            Vec3::new(BODY_W * 0.5 - 0.06, 0.027, length * 0.5 - 0.06),
            0.05,
        ),
        material: seam,
        decal: None,
    });

    // Collar where the plug leaves the body.
    shapes.push(Shape {
        sdf: Sdf::rounded(Vec3::new(0.35, 0.16, 0.04), 0.025).translated(Vec3::new(
            0.0,
            0.0,
            top + 0.02,
        )),
        material: plastic,
        decal: None,
    });

    // USB-A plug: hollow shell, open at the tip, with two square latch holes
    // on each side.
    let outer = Sdf::rounded(Vec3::new(PLUG_W * 0.5, PLUG_D * 0.5, PLUG_H * 0.5), 0.004)
        .translated(Vec3::new(0.0, 0.0, plug_z));
    let inner = Sdf::between(
        Vec3::new(
            -PLUG_W * 0.5 + 0.014,
            -PLUG_D * 0.5 + 0.014,
            plug_z - PLUG_H * 0.5 + 0.014,
        ),
        Vec3::new(
            PLUG_W * 0.5 - 0.014,
            PLUG_D * 0.5 - 0.014,
            plug_z + PLUG_H * 0.5 + 1.0,
        ),
    );
    let mut shell = Sdf::difference(outer, inner);
    for x in [-0.13f32, 0.13] {
        let hole =
            Sdf::rect(Vec3::new(0.05, 0.3, 0.05)).translated(Vec3::new(x, 0.0, plug_z + 0.1));
        shell = Sdf::difference(shell, hole);
    }
    shapes.push(Shape {
        sdf: shell,
        material: metal,
        decal: None,
    });

    // Inside the plug: dark cavity, plastic tongue with four gold contacts.
    shapes.push(Shape {
        sdf: Sdf::rect(Vec3::new(
            PLUG_W * 0.5 - 0.015,
            PLUG_D * 0.5 - 0.015,
            PLUG_H * 0.5 - 0.025,
        ))
        .translated(Vec3::new(0.0, 0.0, plug_z - 0.03)),
        material: inside,
        decal: None,
    });
    let tongue_d = (PLUG_D - 0.03) * 0.45;
    let tongue_y = (PLUG_D - 0.03) * 0.5 - tongue_d * 0.5;
    shapes.push(Shape {
        sdf: Sdf::rect(Vec3::new(
            PLUG_W * 0.5 - 0.015,
            tongue_d * 0.5,
            PLUG_H * 0.5 - 0.02,
        ))
        .translated(Vec3::new(0.0, tongue_y, plug_z - 0.02)),
        material: tongue,
        decal: None,
    });
    for i in 0..4 {
        let x = -0.18 + i as f32 * 0.12;
        shapes.push(Shape {
            sdf: Sdf::rect(Vec3::new(0.035, 0.002, 0.15)).translated(Vec3::new(
                x,
                tongue_y - tongue_d * 0.5 - 0.002,
                plug_z + 0.08,
            )),
            material: gold,
            decal: None,
        });
    }

    let mut scene = Scene {
        rot,
        shapes,
        lights: Vec::new(),
        text: TextMask::tux(),
        exposure,
    };

    // Studio lighting, mirroring the softbox setup of the original render.
    let target = Vec3::new(0.0, 0.0, 0.3);
    let mut light = |loc: Vec3, power: f32, size_x: f32, size_y: f32, color: Vec3| {
        let forward = (target - loc).normalize();
        let right = forward.cross(Vec3::Z).normalize();
        let up = right.cross(forward);
        scene.lights.push(AreaLight {
            center: rot_t.mul_vec(loc),
            right: rot_t.mul_vec(right),
            up: rot_t.mul_vec(up),
            half_w: size_x * 0.5,
            half_h: size_y * 0.5,
            normal: rot_t.mul_vec(forward),
            color,
            power,
        });
    };
    light(
        Vec3::new(-6.5, -1.5, 5.0),
        520.0,
        3.0,
        4.0,
        rgb(1.0, 0.97, 0.92),
    );
    light(
        Vec3::new(4.5, 3.5, 2.0),
        420.0,
        0.6,
        6.0,
        rgb(0.95, 0.97, 1.0),
    );
    light(
        Vec3::new(0.0, -1.0, 7.0),
        180.0,
        5.0,
        0.8,
        rgb(1.0, 1.0, 1.0),
    );
    light(
        Vec3::new(3.5, -6.0, -1.5),
        90.0,
        6.0,
        3.0,
        rgb(0.94, 0.96, 1.0),
    );
    light(
        Vec3::new(-5.0, 3.0, -1.0),
        150.0,
        0.6,
        5.0,
        rgb(1.0, 1.0, 1.0),
    );

    scene
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Rng;

    fn brightness(c: Vec3) -> f32 {
        (c.x + c.y + c.z) / 3.0
    }

    #[test]
    fn plug_front_face_is_metal_and_shaded() {
        let scene = build(1.7, 1.0);
        let plug_z = 1.7 * 0.5 + 0.04 + PLUG_H * 0.5;
        // Straight at the plug's front wall, in local space.
        let ray = Ray::new(Vec3::new(0.0, -4.0, plug_z), Vec3::new(0.0, 1.0, 0.0));
        let hit = scene.hit(ray, 1e9).expect("plug front wall must be hit");
        assert!(hit.material.metallic > 0.5);
        assert!(
            hit.n.y < -0.9,
            "normal should face the camera, got {:?}",
            hit.n
        );

        let mut rng = Rng::new(7);
        let mut sum = Vec3::ZERO;
        for _ in 0..64 {
            sum += scene.shade(&hit, ray, &mut rng, 1);
        }
        assert!(brightness(sum) > 0.05, "metal must not render black");
    }

    #[test]
    fn tux_decal_is_dark() {
        let scene = build(1.7, 1.0);
        let decal = scene.shapes[0].decal.expect("body carries the decal");
        // Middle of the "|" glyph on the second Tux row.
        let u = 3.5 / 11.0;
        let v = (1.0 + 1.0 / 2.1) / 7.0;
        let ink_p = Vec3::new(
            decal.x0 + u * (decal.x1 - decal.x0),
            -0.18,
            decal.z1 - v * (decal.z1 - decal.z0),
        );
        let plain_p = Vec3::new(0.34, -0.18, decal.z1 - 0.1 * (decal.z1 - decal.z0));
        assert_eq!(decal.coverage(&scene.text, ink_p), 1.0);
        assert_eq!(decal.coverage(&scene.text, plain_p), 0.0);

        let ray = Ray::new(Vec3::new(0.0, -4.0, 0.266), Vec3::new(0.0, 1.0, 0.0));
        let mut rng = Rng::new(3);
        let shade_at = |p: Vec3, rng: &mut Rng| {
            let hit = Hit {
                p,
                n: Vec3::new(0.0, -1.0, 0.0),
                material: scene.shapes[0].material,
                decal: Some(decal),
            };
            scene.shade(&hit, ray, rng, 1)
        };
        let ink = shade_at(ink_p, &mut rng);
        let plain = shade_at(plain_p, &mut rng);
        assert!(
            brightness(ink) < brightness(plain) * 0.2,
            "ink {ink:?} should be much darker than plastic {plain:?}"
        );
    }
}
