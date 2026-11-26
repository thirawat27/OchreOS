//! Renders the built-in wallpapers into assets/wallpapers as 16-bit PNGs
//! (full size and a thumbnail for Settings). The OS only loads these files.
//!
//!     cargo run --release -p gfx --example wallpapers

use std::path::Path;

fn main() {
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/wallpapers");
    std::fs::create_dir_all(&out).unwrap();
    let (w, h) = (1920, 1200);
    for (kind, name) in gfx::wallpaper::NAMES.iter().enumerate() {
        let px = gfx::wallpaper::render(kind as i64, w, h);
        let png = image::encode_png16(w as u32, h as u32, &px);
        std::fs::write(out.join(format!("{}.png", name.to_lowercase())), &png).unwrap();
        let tw = 280;
        let th = 175;
        let thumb = gfx::wallpaper::render(kind as i64, tw, th);
        std::fs::write(out.join(format!("{}-thumb.png", name.to_lowercase())), image::encode_png16(tw as u32, th as u32, &thumb)).unwrap();
        println!("{name}: {} KB", png.len() / 1024);
    }
}
