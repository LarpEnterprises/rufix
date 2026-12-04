//! Renders the Rufix logo and the hicolor app icons with a small CPU ray
//! tracer, replacing the old Blender script.
//!
//! ```text
//! cargo run --release -p rufix-logo -- \
//!     --out packaging/logo/rufix-logo.png --icons packaging/appimage/icons
//! ```

mod camera;
mod glyphs;
mod math;
mod render;
mod scene;
mod sdf;
mod shade;

use std::io::BufWriter;
use std::path::{Path, PathBuf};

use clap::Parser;

use crate::camera::Frame;
use crate::scene::Scene;

/// Standard hicolor icon theme sizes for the app icon.
const ICON_SIZES: [u32; 6] = [512, 256, 128, 64, 48, 32];

#[derive(Parser)]
#[command(
    name = "rufix-logo",
    about = "Render the Rufix logo: a white USB stick with an ASCII Tux printed on it"
)]
struct Args {
    /// Output PNG path.
    #[arg(long, default_value = "rufix-logo.png")]
    out: PathBuf,

    /// Render resolution in pixels (square).
    #[arg(long, default_value_t = 1024)]
    size: u32,

    /// Samples per pixel.
    #[arg(long, default_value_t = 512)]
    samples: u32,

    /// Also write rufix-<N>.png app icons at the hicolor sizes into this
    /// directory.
    #[arg(long, value_name = "DIR")]
    icons: Option<PathBuf>,

    /// Body length; the width is 1.0 and the plug adds about 0.65.
    #[arg(long, default_value_t = 1.7)]
    length: f32,

    /// Share of the frame the stick spans along its longest side.
    #[arg(long, default_value_t = 0.9)]
    fill: f32,

    /// Linear exposure applied before tone mapping.
    #[arg(long, default_value_t = 0.9)]
    exposure: f32,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    let scene = scene::build(args.length, args.exposure);
    let frame = camera::frame(&scene, args.fill);
    eprintln!(
        "camera: {:.0} mm equivalent, stick {:.2} units long, {} lights",
        frame.focal_length_mm(),
        args.length,
        scene.lights.len()
    );

    render_png(&scene, &frame, args.size, args.samples, &args.out)?;

    if let Some(dir) = &args.icons {
        std::fs::create_dir_all(dir)?;
        for size in ICON_SIZES {
            render_png(
                &scene,
                &frame,
                size,
                args.samples,
                &dir.join(format!("rufix-{size}.png")),
            )?;
        }
    }

    Ok(())
}

fn render_png(
    scene: &Scene,
    frame: &Frame,
    size: u32,
    samples: u32,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let started = std::time::Instant::now();
    let pixels = render::render(scene, frame, size, size, samples);
    let elapsed = started.elapsed().as_secs_f32();

    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), size, size);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&pixels)?;
    writer.finish()?;

    eprintln!(
        "wrote {} ({size}x{size}, {samples} spp, {elapsed:.1}s)",
        path.display()
    );
    Ok(())
}
