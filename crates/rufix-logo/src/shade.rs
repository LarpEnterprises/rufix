//! Shading: direct light sampling, a single glossy or diffuse bounce, and the
//! studio environment.

use crate::math::{reflect, tangent_basis, Ray, Rng, Vec3};
use crate::scene::Hit;

use std::f32::consts::PI;

impl super::scene::Scene {
    /// Radiance arriving along `ray`. Used for secondary rays; camera rays go
    /// through `hit` so the transparent background stays transparent.
    pub fn radiance(&self, ray: Ray, rng: &mut Rng, depth: u32) -> Vec3 {
        match self.hit(ray, 1e9) {
            Some(hit) => self.shade(&hit, ray, rng, depth),
            None => self.environment(ray),
        }
    }

    pub fn shade(&self, hit: &Hit, ray: Ray, rng: &mut Rng, depth: u32) -> Vec3 {
        let p = hit.p;
        let n = hit.n;
        let v = -ray.dir;
        let ndv = n.dot(v).max(1e-4);

        let mut albedo = hit.material.albedo;
        let mut roughness = hit.material.roughness;
        let mut metallic = hit.material.metallic;

        if let Some(decal) = hit.decal {
            if n.y < -0.5 {
                let coverage = decal.coverage(&self.text, p);
                if coverage > 0.0 {
                    albedo = albedo.lerp(decal.ink, coverage);
                    roughness = roughness + (decal.ink_roughness - roughness) * coverage;
                    metallic *= 1.0 - coverage;
                }
            }
        }

        let f0 = if metallic > 0.5 {
            albedo
        } else {
            Vec3::splat(0.04)
        };

        let mut out = Vec3::ZERO;

        // Electric lights: sampled directly for diffuse and moderately glossy
        // surfaces. Metals get their highlights from the bounce below instead,
        // which is far less noisy for narrow lobes.
        if metallic < 0.5 {
            out += self.direct(p, n, v, albedo, roughness, f0, rng);
        }

        let epsilon = n * 1.5e-3;
        if metallic > 0.5 {
            if depth > 0 {
                let (dir, weight) = sample_ggx(n, v, roughness, f0, rng);
                if dir.dot(n) > 0.0 {
                    out += self.radiance(Ray::new(p + epsilon, dir), rng, depth - 1) * weight;
                }
            } else {
                let mirror = reflect(ray.dir, n);
                out += self.environment(Ray::new(p + epsilon, mirror)) * fresnel_schlick(f0, ndv);
            }
        } else {
            // A sharp environment sheen reads as a soft plastic highlight.
            let mirror = reflect(ray.dir, n);
            out += self.environment(Ray::new(p + epsilon, mirror)) * fresnel_schlick(f0, ndv) * 0.7;
            if depth > 0 {
                let dir = cosine_hemisphere(n, rng);
                out += self.radiance(Ray::new(p + epsilon, dir), rng, depth - 1) * albedo;
            }
        }

        out
    }

    fn direct(
        &self,
        p: Vec3,
        n: Vec3,
        v: Vec3,
        albedo: Vec3,
        roughness: f32,
        f0: Vec3,
        rng: &mut Rng,
    ) -> Vec3 {
        let mut sum = Vec3::ZERO;
        for light in &self.lights {
            let sample = light.sample(rng);
            let to_light = sample - p;
            let dist2 = to_light.dot(to_light);
            if dist2 < 1e-6 {
                continue;
            }
            let dist = dist2.sqrt();
            let l = to_light * (1.0 / dist);
            let cos_light = (-l).dot(light.normal);
            if cos_light <= 0.0 {
                continue;
            }
            let cos_surface = n.dot(l);
            if cos_surface <= 0.0 {
                continue;
            }
            if self.occluded(p + n * 2.0e-3, l, dist - 4.0e-3) {
                continue;
            }
            let irradiance = light.color * (light.power / PI * cos_light * cos_surface / dist2);
            let brdf = albedo * (1.0 / PI) + ggx_brdf(n, v, l, roughness, f0);
            sum += irradiance * brdf;
        }
        sum
    }

    /// Radiance of an emitting softbox or, if no light is hit, the studio
    /// gradient. Lights are invisible to camera rays, only to reflections and
    /// bounces.
    pub fn environment(&self, ray: Ray) -> Vec3 {
        if let Some(radiance) = self.light_radiance(ray) {
            return radiance;
        }
        let world = self.rot.mul_vec(ray.dir);
        let t = (world.z * 0.5 + 0.5).clamp(0.0, 1.0).powf(1.7);
        let bottom = Vec3::new(0.035, 0.037, 0.045);
        let top = Vec3::new(0.60, 0.62, 0.70);
        bottom.lerp(top, t)
    }

    fn light_radiance(&self, ray: Ray) -> Option<Vec3> {
        let mut best: Option<(f32, Vec3)> = None;
        for light in &self.lights {
            let denom = ray.dir.dot(light.normal);
            if denom >= -1e-4 {
                continue;
            }
            let t = (light.center - ray.origin).dot(light.normal) / denom;
            if t <= 1e-4 {
                continue;
            }
            let local = ray.at(t) - light.center;
            if local.dot(light.right).abs() > light.half_w
                || local.dot(light.up).abs() > light.half_h
            {
                continue;
            }
            let area = 4.0 * light.half_w * light.half_h;
            let radiance = light.color * (light.power / (area * PI));
            if best.is_none_or(|(best_t, _)| t < best_t) {
                best = Some((t, radiance));
            }
        }
        best.map(|(_, radiance)| radiance)
    }
}

fn fresnel_schlick(f0: Vec3, cos_theta: f32) -> Vec3 {
    let m = (1.0 - cos_theta).clamp(0.0, 1.0);
    let f = m * m * m * m * m;
    f0 + (Vec3::ONE - f0) * f
}

fn ggx_brdf(n: Vec3, v: Vec3, l: Vec3, roughness: f32, f0: Vec3) -> Vec3 {
    let h = (v + l).normalize();
    let ndl = n.dot(l).max(0.0);
    let ndv = n.dot(v).max(0.0);
    let ndh = n.dot(h).max(0.0);
    let vdh = v.dot(h).max(0.0);
    if ndl <= 0.0 || ndv <= 0.0 {
        return Vec3::ZERO;
    }
    let a = (roughness * roughness).max(1e-3);
    let a2 = a * a;
    let denom = ndh * ndh * (a2 - 1.0) + 1.0;
    let d = a2 / (PI * denom * denom);
    let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    let g = (ndl / (ndl * (1.0 - k) + k)) * (ndv / (ndv * (1.0 - k) + k));
    let f = fresnel_schlick(f0, vdh);
    f * (d * g / (4.0 * ndl * ndv))
}

fn sample_ggx(n: Vec3, v: Vec3, roughness: f32, f0: Vec3, rng: &mut Rng) -> (Vec3, Vec3) {
    let a = (roughness * roughness).max(1e-3);
    let u1 = rng.f32();
    let u2 = rng.f32();
    let phi = std::f32::consts::TAU * u1;
    let cos_theta = ((1.0 - u2) / (1.0 + (a * a - 1.0) * u2)).sqrt();
    let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
    let (t, b) = tangent_basis(n);
    let h = (t * (phi.cos() * sin_theta) + b * (phi.sin() * sin_theta) + n * cos_theta).normalize();
    let weight = fresnel_schlick(f0, v.dot(h).max(0.0));
    (reflect(-v, h), weight)
}

fn cosine_hemisphere(n: Vec3, rng: &mut Rng) -> Vec3 {
    let (x, y) = rng.unit_in_disc();
    let z = (1.0 - x * x - y * y).max(0.0).sqrt();
    let (t, b) = tangent_basis(n);
    (t * x + b * y + n * z).normalize()
}
