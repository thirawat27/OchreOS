//! 3D Studio: real-time software 3D. Lit models (torus knot, the Ochre
//! emblem, planets, a cube cluster) rendered with a z-buffer and per-pixel
//! Blinn-Phong + rim lighting in 64-bit colour. Drag to orbit, wheel to zoom,
//! pick a material colour, toggle auto-rotation.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key};
use gfx::g3d::{self, Mat4, Material, Mesh, Renderer, v3};
use gfx::{Canvas, Px};
use ui::{Button, Icon, Segmented, Style, Window, color, tr};

rt::entry!(main);

const SIDE_W: i32 = 236;

struct Model {
    parts: Vec<(Mesh, Mat4, Option<u32>)>, // mesh, local transform, fixed colour (None = user colour)
}

fn build(scene: usize) -> Model {
    match scene {
        0 => Model { parts: alloc::vec![(Mesh::torus_knot(2.0, 3.0, 1.55, 0.32, 220, 18), Mat4::IDENTITY, None)] },
        1 => {
            // The Ochre emblem: a ring with a sun inside.
            let ring = Mesh::torus(1.25, 0.24, 36);
            let sun = Mesh::sphere(0.55, 24);
            Model { parts: alloc::vec![(ring, Mat4::rotate_x(g3d::PI / 2.0), None), (sun, Mat4::translate(0.62, 0.62, 0.0), Some(0xffc864)),] }
        }
        2 => {
            // Planet with a ring and a moon.
            let planet = Mesh::sphere(1.0, 30);
            let ring = Mesh::torus(1.75, 0.06, 40);
            let moon = Mesh::sphere(0.28, 16);
            Model {
                parts: alloc::vec![
                    (planet, Mat4::IDENTITY, None),
                    (ring, Mat4::rotate_z(0.35).mul(&Mat4::scale(1.0, 0.25, 1.0)), Some(0xe6d2b4)),
                    (moon, Mat4::translate(2.4, 0.6, -0.4), Some(0xc8ccd4)),
                ],
            }
        }
        _ => {
            // A 3x3x3 cluster of rounded-looking cubes.
            let mut parts = Vec::new();
            let palette = [0xd9822b, 0x0f9d9a, 0x5b5bd6, 0xd6457a, 0x5b9a3c, 0xf2c14e];
            let mut k = 0;
            for x in -1..=1 {
                for y in -1..=1 {
                    for z in -1..=1 {
                        if (x + y + z) % 2 != 0 {
                            continue;
                        }
                        parts.push((Mesh::cube(0.72), Mat4::translate(x as f32 * 0.85, y as f32 * 0.85, z as f32 * 0.85), Some(palette[k % palette.len()])));
                        k += 1;
                    }
                }
            }
            Model { parts }
        }
    }
}

fn background(c: &mut Canvas, r: Rect, dark: bool) {
    let (top, bot) = if dark { (0x1c2030, 0x07080c) } else { (0xf4f1ec, 0xc9ced8) };
    c.gradient_v(r, color::hex(top), color::hex(bot));
    // soft spotlight behind the model
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h * 45 / 100;
    for i in (1..=10).rev() {
        let rad = r.h * i / 18;
        c.circle(cx, cy, rad, color::alpha(color::hex(if dark { 0x4a5a8a } else { 0xffffff }), if dark { 7 } else { 14 }));
    }
}

/// Contact shadow: a soft ellipse on the floor under the model.
fn floor_shadow(c: &mut Canvas, cx: i32, cy: i32, rw: i32, rh: i32) {
    for i in 0..24 {
        let k = 24 - i;
        let w = rw * k / 24;
        let h = rh * k / 24;
        c.ellipse(Rect::new(cx - w, cy - h, w * 2, h * 2), color::alpha16(color::BLACK, 900), true);
    }
}

fn main() -> i32 {
    let mut win = Window::resizable(&tr("3D Studio"), 1000, 640);
    let names = [tr("Torus knot"), tr("Ochre emblem"), tr("Planet"), tr("Cubes")];
    let mut scene_sel = Segmented::new(Rect::new(16, 92, SIDE_W - 32, 34), &[&names[0], &names[1]], 0);
    let mut scene_sel2 = Segmented::new(Rect::new(16, 132, SIDE_W - 32, 34), &[&names[2], &names[3]], 0);
    scene_sel2.selected = usize::MAX;
    let mut scene = 0usize;
    let mut model = build(scene);
    let mut auto = Button::new(16, 0, SIDE_W - 32, 36, &tr("Pause rotation")).with_icon(Icon::Pause);
    let mut reset = Button::new(16, 0, SIDE_W - 32, 36, &tr("Reset view")).with_icon(Icon::Refresh);
    let swatches: [u32; 8] = [0xd9822b, 0x0f9d9a, 0x5b5bd6, 0xd6457a, 0x5b9a3c, 0xe8e8ec, 0x2b2f38, 0xc0a062];
    let mut mat_color = swatches[0];
    let mut yaw = 0.6f32;
    let mut pitch = 0.35f32;
    let mut dist = 6.5f32;
    let mut spin = true;
    let mut drag: Option<(i32, i32, f32, f32)> = None;
    let mut renderer = Renderer::new(64, 64);
    let mut last_ms = rt::time::uptime_ms();
    let mut fps = 0.0f32;
    let mut frame_ms = 0u64;
    rt::win::timer_set(win.id(), 33);

    ui::App::run(&mut win, |win, e: &Event| {
        let (w, h) = (win.width, win.height);
        let view = Rect::new(SIDE_W, 0, w - SIDE_W, h);
        auto.rect.y = 230;
        reset.rect.y = 272;
        let sw_y = 360;
        let sw_rect = |i: usize| Rect::new(16 + (i as i32 % 4) * 52, sw_y + (i as i32 / 4) * 44, 40, 36);
        if scene_sel.event(e) {
            scene = scene_sel.selected;
            scene_sel2.selected = usize::MAX;
            model = build(scene);
        }
        if scene_sel2.event(e) {
            scene = 2 + scene_sel2.selected;
            scene_sel.selected = usize::MAX;
            model = build(scene);
        }
        if auto.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::SPACE) {
            spin = !spin;
        }
        if reset.event(e) {
            yaw = 0.6;
            pitch = 0.35;
            dist = 6.5;
        }
        match e.kind {
            ev::MOUSE_DOWN if view.contains(e.x, e.y) => drag = Some((e.x, e.y, yaw, pitch)),
            ev::MOUSE_DOWN => {
                if let Some(i) = (0..swatches.len()).find(|&i| sw_rect(i).contains(e.x, e.y)) {
                    mat_color = swatches[i];
                }
            }
            ev::MOUSE_MOVE => {
                if let Some((sx, sy, y0, p0)) = drag {
                    yaw = y0 + (e.x - sx) as f32 * 0.01;
                    pitch = (p0 + (e.y - sy) as f32 * 0.01).clamp(-1.4, 1.4);
                }
            }
            ev::MOUSE_UP => drag = None,
            ev::WHEEL => dist = (dist + e.code as i32 as f32 * 0.4).clamp(3.0, 14.0),
            ev::KEY_DOWN => match e.code {
                key::LEFT => yaw -= 0.15,
                key::RIGHT => yaw += 0.15,
                key::UP => pitch = (pitch - 0.1).max(-1.4),
                key::DOWN => pitch = (pitch + 0.1).min(1.4),
                key::EQUAL | key::KP_PLUS => dist = (dist - 0.5).max(3.0),
                key::MINUS | key::KP_MINUS => dist = (dist + 0.5).min(14.0),
                _ => {}
            },
            _ => {}
        }
        let now = rt::time::uptime_ms();
        if e.kind == ev::TIMER {
            rt::win::timer_set(win.id(), 33);
            if spin && drag.is_none() {
                yaw += (now - last_ms) as f32 * 0.0006;
            }
            let dt = (now - last_ms).max(1) as f32;
            fps = fps * 0.85 + (1000.0 / dt) * 0.15;
        }
        last_ms = now;
        auto.label = if spin { tr("Pause rotation") } else { tr("Rotate") };
        auto.icon = Some(if spin { Icon::Pause } else { Icon::Play });

        // ---- render ----
        let t = win.theme;
        let t0 = rt::time::uptime_ms();
        if renderer.w != view.w || renderer.h != view.h {
            renderer.resize(view.w, view.h);
        }
        renderer.clear_depth();
        let (sy, cy) = g3d::sincos(yaw);
        let (sp, cp) = g3d::sincos(pitch);
        let eye = v3(dist * cp * sy, dist * sp, dist * cp * cy);
        renderer.view = Mat4::look_at(eye, v3(0.0, 0.0, 0.0), v3(0.0, 1.0, 0.0));
        let mut c = win.canvas();
        background(&mut c, view, t.dark);
        floor_shadow(
            &mut c,
            view.x + view.w / 2,
            view.y + view.h * 80 / 100,
            (view.w as f32 * 1.6 / dist * 1.6) as i32,
            (view.h as f32 * 0.25 / dist * 1.6) as i32,
        );
        let wobble = Mat4::rotate_y(now as f32 * 0.0004 * if scene == 3 { 1.0 } else { 0.0 });
        for (mesh, local, fixed) in &model.parts {
            let mut m = Material::new(fixed.unwrap_or(mat_color));
            if fixed.is_some() && scene == 1 {
                m.specular = 0.9;
                m.rim = 0.2;
            }
            let model_m = wobble.mul(local);
            let old = c.clip();
            c.set_clip(view.intersect(&old));
            renderer.draw(&mut c, view.x, view.y, mesh, &model_m, &m);
            c.set_clip(old);
        }
        frame_ms = rt::time::uptime_ms() - t0;

        // ---- side panel (glass) ----
        let side = Rect::new(0, 0, SIDE_W, h);
        c.fill_rect(side, color::alpha(t.bg, if t.dark { 150 } else { 130 }));
        c.vline(SIDE_W, 0, h, t.border);
        ui::icons::draw(&mut c, Icon::Cube, 16, 18, 40);
        ui::text_styled(&mut c, 66, 20, &tr("3D Studio"), 17.0, Style::Bold, t.text);
        ui::text(&mut c, 66, 42, &tr("Software renderer"), t.text2);
        ui::text_styled(&mut c, 16, 70, &tr("Model"), 12.0, Style::Bold, t.text2);
        scene_sel.draw(&mut c, &t);
        scene_sel2.draw(&mut c, &t);
        ui::text_styled(&mut c, 16, 208, &tr("View"), 12.0, Style::Bold, t.text2);
        auto.draw(&mut c, &t);
        reset.draw(&mut c, &t);
        ui::text_styled(&mut c, 16, sw_y - 24, &tr("Material"), 12.0, Style::Bold, t.text2);
        for (i, col) in swatches.iter().enumerate() {
            let r = sw_rect(i);
            let shade = |rgb: u32, k: f32| -> Px {
                let ch = |s: u32| (((rgb >> s) & 0xff) as f32 * k).min(255.0) as u32;
                color::hex(ch(16) << 16 | ch(8) << 8 | ch(0))
            };
            c.round_rect(r, 10, shade(*col, 1.0));
            c.round_rect(Rect::new(r.x, r.y, r.w, r.h / 2), 10, color::alpha(color::WHITE, 40));
            if *col == mat_color {
                c.round_rect_outline(Rect::new(r.x - 3, r.y - 3, r.w + 6, r.h + 6), 12, t.accent);
            }
        }
        let tris: u32 = renderer.triangles;
        let stats = [
            format!("{:.0} fps", fps),
            format!("{} {}", tris, tr("triangles")),
            format!("{} ms / {}", frame_ms, tr("frame")),
            format!("{}×{} · 64-bit", view.w, view.h),
        ];
        for (i, s) in stats.iter().enumerate() {
            ui::text(&mut c, 16, h - 110 + i as i32 * 22, s, t.text2);
        }
        ui::text(&mut c, view.x + 16, h - 30, &tr("Drag to orbit · Wheel to zoom · Space to pause"), color::alpha(t.text, 150));
        win.invalidate_all();
        true
    })
}
