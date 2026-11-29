//! Photos: view PNG and BMP images. Fit to window or zoom (wheel, +/-, 0 for
//! 100 %), drag to pan, arrow keys for the previous / next image in the
//! folder, R to rotate. A floating glass toolbar holds the same commands.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key, mods};
use ui::{Button, Icon, Style, Window, color, dialog, tr};

rt::entry!(main);

struct Picture {
    w: i32,
    h: i32,
    px: Vec<u64>,
}

fn load(path: &str) -> Result<Picture, String> {
    let data = rt::fs::read(path).map_err(|e| abi::err::name(e).to_string())?;
    let img = image::decode(&data).map_err(|_| tr("Unsupported or damaged image"))?;
    let px = img.pixels.iter().map(|&p| color::argb8(p)).collect();
    Ok(Picture { w: img.width as i32, h: img.height as i32, px })
}

fn rotate(p: &Picture) -> Picture {
    let (w, h) = (p.w as usize, p.h as usize);
    let mut out = alloc::vec![0u64; w * h];
    for y in 0..h {
        for x in 0..w {
            // clockwise: (x, y) -> (h - 1 - y, x)
            out[x * h + (h - 1 - y)] = p.px[y * w + x];
        }
    }
    Picture { w: p.h, h: p.w, px: out }
}

fn siblings(path: &str) -> Vec<String> {
    let dir = match path.rfind('/') {
        Some(0) => "/".to_string(),
        Some(i) => path[..i].to_string(),
        None => return Vec::new(),
    };
    let mut v: Vec<String> = rt::fs::read_dir(&dir)
        .map(|l| {
            l.iter()
                .filter(|e| e.is_dir == 0)
                .map(|e| e.name().to_string())
                .filter(|n| {
                    let n = n.to_ascii_lowercase();
                    n.ends_with(".png") || n.ends_with(".bmp")
                })
                .map(|n| rt::fs::join(&dir, &n))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|a| a.to_lowercase());
    v
}

struct Viewer {
    path: String,
    pic: Option<Picture>,
    error: Option<String>,
    zoom: f32, // 0 = fit
    pan: (i32, i32),
    drag: Option<(i32, i32, i32, i32)>,
    list: Vec<String>,
}

impl Viewer {
    fn open(&mut self, path: &str) {
        self.path = path.to_string();
        match load(path) {
            Ok(p) => {
                self.pic = Some(p);
                self.error = None;
            }
            Err(e) => {
                self.pic = None;
                self.error = Some(e);
            }
        }
        self.zoom = 0.0;
        self.pan = (0, 0);
        self.list = siblings(path);
    }
    fn step(&mut self, d: i32) {
        if self.list.len() < 2 {
            return;
        }
        let i = self.list.iter().position(|p| *p == self.path).unwrap_or(0) as i32;
        let n = self.list.len() as i32;
        let p = self.list[((i + d) % n + n) as usize % n as usize].clone();
        self.open(&p);
    }
    fn fit_scale(&self, area: Rect) -> f32 {
        match &self.pic {
            Some(p) => ((area.w - 40) as f32 / p.w as f32).min((area.h - 40) as f32 / p.h as f32).min(1.0),
            None => 1.0,
        }
    }
    fn scale(&self, area: Rect) -> f32 {
        if self.zoom == 0.0 { self.fit_scale(area) } else { self.zoom }
    }
    fn set_zoom(&mut self, z: f32, area: Rect) {
        let z = z.clamp(0.05, 16.0);
        let fit = self.fit_scale(area);
        let old = self.scale(area);
        self.zoom = if (z - fit).abs() < 0.01 { 0.0 } else { z };
        let k = self.scale(area) / old;
        self.pan = ((self.pan.0 as f32 * k) as i32, (self.pan.1 as f32 * k) as i32);
    }
    fn image_rect(&self, area: Rect) -> Rect {
        let Some(p) = &self.pic else { return Rect::default() };
        let s = self.scale(area);
        let w = ((p.w as f32 * s) as i32).max(1);
        let h = ((p.h as f32 * s) as i32).max(1);
        Rect::new(area.x + (area.w - w) / 2 + self.pan.0, area.y + (area.h - h) / 2 + self.pan.1, w, h)
    }
}

const BAR_W: i32 = 420;
const BAR_H: i32 = 48;

fn main() -> i32 {
    let mut win = Window::resizable(&tr("Photos"), 980, 680);
    let mut v = Viewer { path: String::new(), pic: None, error: None, zoom: 0.0, pan: (0, 0), drag: None, list: Vec::new() };
    match rt::args().first() {
        Some(p) => v.open(p),
        None => match dialog::open_file(&tr("Open"), "/home/Pictures", &["png", "bmp"]) {
            Some(p) => v.open(&p),
            None => return 0,
        },
    }
    let mut prev = Button::new(0, 0, 40, 36, "").subtle().with_icon(Icon::Back).with_tooltip(&tr("Previous"));
    let mut next = Button::new(0, 0, 40, 36, "").subtle().with_icon(Icon::Forward).with_tooltip(&tr("Next"));
    let mut zout = Button::new(0, 0, 40, 36, "−").subtle().with_tooltip(&tr("Zoom out"));
    let mut zin = Button::new(0, 0, 40, 36, "+").subtle().with_tooltip(&tr("Zoom in"));
    let mut fit = Button::new(0, 0, 64, 36, &tr("Fit")).subtle();
    let mut rot = Button::new(0, 0, 40, 36, "").subtle().with_icon(Icon::Refresh).with_tooltip(&tr("Rotate"));
    let mut open = Button::new(0, 0, 40, 36, "").subtle().with_icon(Icon::Folder).with_tooltip(&tr("Open"));

    ui::App::run(&mut win, |win, e: &Event| {
        let area = Rect::new(0, 0, win.width, win.height);
        let bar = Rect::new((win.width - BAR_W) / 2, win.height - BAR_H - 16, BAR_W, BAR_H);
        let mut x = bar.x + 8;
        for b in [&mut open, &mut prev, &mut zout] {
            b.rect = Rect::new(x, bar.y + 6, b.rect.w, 36);
            x += b.rect.w + 4;
        }
        let zoom_label = Rect::new(x, bar.y + 6, 64, 36);
        x += 68;
        for b in [&mut zin, &mut next, &mut fit, &mut rot] {
            b.rect = Rect::new(x, bar.y + 6, b.rect.w, 36);
            x += b.rect.w + 4;
        }
        if prev.event(e) {
            v.step(-1);
        }
        if next.event(e) {
            v.step(1);
        }
        if zin.event(e) {
            let z = v.scale(area) * 1.25;
            v.set_zoom(z, area);
        }
        if zout.event(e) {
            let z = v.scale(area) / 1.25;
            v.set_zoom(z, area);
        }
        if fit.event(e) {
            v.zoom = 0.0;
            v.pan = (0, 0);
        }
        if rot.event(e)
            && let Some(p) = &v.pic
        {
            v.pic = Some(rotate(p));
        }
        if open.event(e)
            && let Some(p) = dialog::open_file(&tr("Open"), &v.path, &["png", "bmp"])
        {
            v.open(&p);
        }
        let on_bar = bar.contains(e.x, e.y);
        match e.kind {
            ev::KEY_DOWN => match e.code {
                key::LEFT | key::PAGEUP => v.step(-1),
                key::RIGHT | key::PAGEDOWN | key::SPACE => v.step(1),
                key::EQUAL | key::KP_PLUS => {
                    let z = v.scale(area) * 1.25;
                    v.set_zoom(z, area)
                }
                key::MINUS | key::KP_MINUS => {
                    let z = v.scale(area) / 1.25;
                    v.set_zoom(z, area)
                }
                key::N0 => {
                    if e.mods & mods::CTRL != 0 {
                        v.zoom = 0.0;
                        v.pan = (0, 0);
                    } else {
                        v.set_zoom(1.0, area)
                    }
                }
                c if c == key::letter(b'r') => {
                    if let Some(p) = &v.pic {
                        v.pic = Some(rotate(p));
                    }
                }
                key::ESCAPE => return false,
                _ => {}
            },
            ev::WHEEL if !on_bar => {
                let z = if (e.code as i32) < 0 { v.scale(area) * 1.15 } else { v.scale(area) / 1.15 };
                v.set_zoom(z, area);
            }
            ev::MOUSE_DOWN if !on_bar && e.code == abi::button::RIGHT => {
                let items = [
                    format!("{}\t+", tr("Zoom in")),
                    format!("{}\t−", tr("Zoom out")),
                    format!("{}\tCtrl+0", tr("Fit")),
                    format!("{}\t0", tr("Actual size")),
                    String::from("-"),
                    format!("{}\tR", tr("Rotate")),
                    String::from("-"),
                    format!("{}\t←", tr("Previous")),
                    format!("{}\t→", tr("Next")),
                    String::from("-"),
                    tr("Open"),
                ];
                let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
                match ui::popup_menu(e, &refs) {
                    Some(0) => {
                        let z = v.scale(area) * 1.25;
                        v.set_zoom(z, area)
                    }
                    Some(1) => {
                        let z = v.scale(area) / 1.25;
                        v.set_zoom(z, area)
                    }
                    Some(2) => {
                        v.zoom = 0.0;
                        v.pan = (0, 0);
                    }
                    Some(3) => v.set_zoom(1.0, area),
                    Some(5) => {
                        if let Some(p) = &v.pic {
                            v.pic = Some(rotate(p));
                        }
                    }
                    Some(7) => v.step(-1),
                    Some(8) => v.step(1),
                    Some(10) => {
                        if let Some(p) = dialog::open_file(&tr("Open"), &v.path, &["png", "bmp"]) {
                            v.open(&p);
                        }
                    }
                    _ => {}
                }
            }
            ev::MOUSE_DOWN if !on_bar && e.code == abi::button::LEFT => {
                if win.is_double_click(e) {
                    if v.zoom == 0.0 {
                        v.set_zoom(1.0, area)
                    } else {
                        v.zoom = 0.0;
                        v.pan = (0, 0)
                    }
                } else {
                    v.drag = Some((e.x, e.y, v.pan.0, v.pan.1));
                }
            }
            ev::MOUSE_MOVE => {
                if let Some((sx, sy, px, py)) = v.drag {
                    v.pan = (px + e.x - sx, py + e.y - sy);
                }
            }
            ev::MOUSE_UP => v.drag = None,
            _ => {}
        }
        let name = v.path.rsplit('/').next().unwrap_or("").to_string();
        let title = match &v.pic {
            Some(p) => format!("{} ({}×{}) — {}", name, p.w, p.h, tr("Photos")),
            None => format!("{} — {}", name, tr("Photos")),
        };
        win.set_title(&title);

        // ---- paint ----
        let t = win.theme;
        let scale = v.scale(area);
        let ir = v.image_rect(area);
        let mut c = win.canvas();
        c.clear(if t.dark { color::hex(0x161618) } else { color::hex(0xf2f2f4) });
        match &v.pic {
            Some(p) => {
                c.shadow(ir, 4, 18, 6, color::alpha(color::BLACK, if t.dark { 160 } else { 70 }));
                c.checker(ir, 10);
                if (scale - 1.0).abs() < 0.001 {
                    c.blit_blend(&p.px, p.w, p.h, p.w, ir.x, ir.y);
                } else {
                    c.blit_scaled(&p.px, p.w, p.h, ir, true);
                }
            }
            None => {
                let msg = v.error.clone().unwrap_or_default();
                ui::icons::draw(&mut c, Icon::Image, area.w / 2 - 32, area.h / 2 - 70, 64);
                ui::text_center(&mut c, Rect::new(0, area.h / 2 + 6, area.w, 30), &msg, t.text2);
            }
        }
        // floating toolbar
        c.shadow(bar, 14, 16, 4, color::alpha(color::BLACK, 90));
        c.round_rect(bar, 14, color::alpha(t.surface, if t.dark { 215 } else { 230 }));
        c.round_rect_outline(bar, 14, color::alpha(color::WHITE, if t.dark { 30 } else { 160 }));
        prev.enabled = v.list.len() > 1;
        next.enabled = v.list.len() > 1;
        for b in [&open, &prev, &zout, &zin, &next, &fit, &rot] {
            b.draw(&mut c, &t);
        }
        let zs = format!("{}%", (scale * 100.0 + 0.5) as i32);
        ui::text_styled(&mut c, zoom_label.x + (zoom_label.w - ui::measure(&zs)) / 2, zoom_label.y + 9, &zs, 13.0, Style::Bold, t.text);
        if v.list.len() > 1 {
            let i = v.list.iter().position(|p| *p == v.path).unwrap_or(0);
            let s = format!("{} / {}", i + 1, v.list.len());
            let w = ui::measure(&s) + 20;
            let r = Rect::new(area.w - w - 16, 16, w, 28);
            c.round_rect(r, 14, color::alpha(t.surface, 200));
            ui::text_center(&mut c, r, &s, t.text2);
        }
        win.invalidate_all();
        true
    })
}
