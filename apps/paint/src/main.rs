//! Paint: pencil, brush, eraser, line, rectangle, ellipse, fill and colour
//! picker tools, a 16-colour palette (left click = primary, right click =
//! secondary), brush sizes, undo/redo, and PNG open/save.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, button, ev, key, mods};
use gfx::{Canvas, Px};
use ui::{Button, Icon, Style, Window, color, dialog, tr};

rt::entry!(main);

const TOOLBAR_H: i32 = 64;
const STATUS_H: i32 = 30;

const PALETTE: [u32; 16] = [
    0x000000, 0x7f7f7f, 0x880015, 0xed1c24, 0xff7f27, 0xfff200, 0x22b14c, 0x00a2e8, //
    0xffffff, 0xc3c3c3, 0xb97a57, 0xffaec9, 0xffc90e, 0xefe4b0, 0xb5e61d, 0x3f48cc,
];

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Pencil,
    Brush,
    Eraser,
    Line,
    Rect,
    Ellipse,
    Fill,
    Picker,
}

const TOOLS: [(Tool, &str); 8] = [
    (Tool::Pencil, "Pencil"),
    (Tool::Brush, "Brush"),
    (Tool::Eraser, "Eraser"),
    (Tool::Line, "Line"),
    (Tool::Rect, "Rectangle"),
    (Tool::Ellipse, "Ellipse"),
    (Tool::Fill, "Fill"),
    (Tool::Picker, "Colour picker"),
];

struct Image {
    w: i32,
    h: i32,
    px: Vec<Px>,
}

impl Image {
    fn new(w: i32, h: i32) -> Image {
        Image { w, h, px: alloc::vec![color::WHITE; (w * h) as usize] }
    }
    fn canvas(&mut self) -> Canvas<'_> {
        Canvas::new(&mut self.px, self.w, self.h, self.w)
    }
}

struct Paint {
    img: Image,
    undo: Vec<Vec<Px>>,
    redo: Vec<Vec<Px>>,
    tool: Tool,
    size: i32,
    primary: Px,
    secondary: Px,
    drawing: Option<(i32, i32, i32, i32, Px)>, // start x,y, last x,y, colour
    preview: Option<Vec<Px>>,
    path: Option<String>,
    modified: bool,
    view: Rect,
    cursor: (i32, i32),
    fill_stack: Vec<(i32, i32)>,
}

impl Paint {
    fn origin(&self) -> (i32, i32) {
        (self.view.x + ((self.view.w - self.img.w) / 2).max(8), self.view.y + ((self.view.h - self.img.h) / 2).max(8))
    }
    fn to_img(&self, x: i32, y: i32) -> (i32, i32) {
        let (ox, oy) = self.origin();
        (x - ox, y - oy)
    }
    fn push_undo(&mut self) {
        self.undo.push(self.img.px.clone());
        if self.undo.len() > 30 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.modified = true;
    }
    fn stroke(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, col: Px) {
        let size = self.size;
        let tool = self.tool;
        let mut c = self.img.canvas();
        match tool {
            Tool::Pencil => c.line_hard(x0, y0, x1, y1, col, 1.max(size / 3)),
            Tool::Brush => {
                c.line(x0, y0, x1, y1, col, size);
                c.circle(x1, y1, size / 2, col);
            }
            Tool::Eraser => {
                let s = size * 2;
                // square eraser along the segment
                let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
                for i in 0..=steps {
                    let x = x0 + (x1 - x0) * i / steps;
                    let y = y0 + (y1 - y0) * i / steps;
                    c.set_rect(Rect::new(x - s / 2, y - s / 2, s, s), col);
                }
            }
            _ => {}
        }
    }
    fn shape(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, col: Px, filled: bool) {
        let size = self.size.max(1);
        let tool = self.tool;
        let mut c = self.img.canvas();
        let r = Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs() + 1, (y1 - y0).abs() + 1);
        match tool {
            Tool::Line => c.line(x0, y0, x1, y1, col, size),
            Tool::Rect => {
                if filled {
                    c.fill_rect(r, col);
                } else {
                    for i in 0..size {
                        c.rect(Rect::new(r.x + i, r.y + i, r.w - 2 * i, r.h - 2 * i), col);
                    }
                }
            }
            Tool::Ellipse => {
                if filled {
                    c.ellipse(r, col, true);
                } else {
                    for i in 0..size {
                        c.ellipse(Rect::new(r.x + i, r.y + i, r.w - 2 * i, r.h - 2 * i), col, false);
                    }
                }
            }
            _ => {}
        }
    }
    fn fill(&mut self, x: i32, y: i32, col: Px) {
        if self.fill_stack.is_empty() {
            self.fill_stack = alloc::vec![(0, 0); (self.img.w * self.img.h) as usize / 2 + 64];
        }
        let mut stack = core::mem::take(&mut self.fill_stack);
        self.img.canvas().flood_fill(x, y, col | color::OPAQUE, &mut stack);
        self.fill_stack = stack;
    }
    fn title(&self) -> String {
        let name = self.path.as_ref().and_then(|p| p.rsplit('/').next()).unwrap_or("Untitled").to_string();
        format!("{}{} — {}", if self.modified { "• " } else { "" }, name, tr("Paint"))
    }
    fn save(&mut self, ask: bool) -> bool {
        let path = match (&self.path, ask) {
            (Some(p), false) => p.clone(),
            _ => match dialog::save_file(&tr("Save as…"), "/home/Pictures", "Untitled.png") {
                Some(p) => {
                    if p.to_ascii_lowercase().ends_with(".png") {
                        p
                    } else {
                        format!("{}.png", p)
                    }
                }
                None => return false,
            },
        };
        let png = image::encode_png16(self.img.w as u32, self.img.h as u32, &self.img.px);
        match rt::fs::write(&path, &png) {
            Ok(()) => {
                self.path = Some(path);
                self.modified = false;
                true
            }
            Err(e) => {
                dialog::error(&tr("Paint"), &format!("{}\n{}", tr("Cannot save file"), abi::err::name(e)));
                false
            }
        }
    }
    fn open(&mut self, path: &str) {
        match rt::fs::read(path).ok().and_then(|d| image::decode(&d).ok()) {
            Some(im) => {
                let w = (im.width as i32).min(4096);
                let h = (im.height as i32).min(4096);
                let mut img = Image::new(w, h);
                for y in 0..h {
                    for x in 0..w {
                        let p = color::argb8(im.pixels[(y * im.width as i32 + x) as usize]);
                        img.px[(y * w + x) as usize] = gfx::blend_px(color::WHITE, p) | color::OPAQUE;
                    }
                }
                self.img = img;
                self.fill_stack.clear();
                self.undo.clear();
                self.redo.clear();
                self.path = Some(path.to_string());
                self.modified = false;
            }
            None => dialog::error(&tr("Paint"), &format!("{}\n{}", tr("Cannot open"), path)),
        }
    }
    fn confirm_discard(&mut self) -> bool {
        if !self.modified {
            return true;
        }
        match dialog::message(&tr("Paint"), &tr("Save changes to your picture?"), Icon::Warning, &[&tr("Save"), &tr("Don't save"), &tr("Cancel")]) {
            0 => self.save(false),
            1 => true,
            _ => false,
        }
    }
}

fn tool_icon(c: &mut Canvas, t: Tool, r: Rect, col: Px) {
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h / 2;
    match t {
        Tool::Pencil => {
            c.line(cx - 7, cy + 7, cx + 6, cy - 6, col, 3);
            c.line(cx - 8, cy + 8, cx - 6, cy + 6, col, 2);
        }
        Tool::Brush => {
            c.line(cx + 2, cy - 2, cx + 8, cy - 8, col, 3);
            c.circle(cx - 3, cy + 3, 5, col);
        }
        Tool::Eraser => {
            c.round_rect(Rect::new(cx - 9, cy - 5, 18, 10), 3, col);
            c.fill_rect(Rect::new(cx - 9, cy - 5, 6, 10), color::alpha(col, 120));
        }
        Tool::Line => c.line(cx - 8, cy + 7, cx + 8, cy - 7, col, 2),
        Tool::Rect => c.round_rect_outline(Rect::new(cx - 9, cy - 7, 18, 14), 1, col),
        Tool::Ellipse => c.ellipse(Rect::new(cx - 10, cy - 7, 20, 14), col, false),
        Tool::Fill => {
            c.round_rect(Rect::new(cx - 7, cy - 4, 12, 12), 2, col);
            c.circle(cx + 7, cy + 6, 2, col);
        }
        Tool::Picker => {
            c.line(cx - 7, cy + 7, cx + 3, cy - 3, col, 2);
            c.circle(cx + 5, cy - 5, 4, col);
        }
    }
}

fn main() -> i32 {
    let mut win = Window::resizable(&tr("Paint"), 1000, 680);
    let mut p = Paint {
        img: Image::new(800, 500),
        undo: Vec::new(),
        redo: Vec::new(),
        tool: Tool::Brush,
        size: 6,
        primary: color::hex(0x1f2937),
        secondary: color::WHITE,
        drawing: None,
        preview: None,
        path: None,
        modified: false,
        view: Rect::default(),
        cursor: (-1, -1),
        fill_stack: Vec::new(),
    };
    if let Some(a) = rt::args().first() {
        p.open(a);
    }
    let mut btn_new = Button::new(10, 14, 36, 36, "").subtle().with_icon(Icon::Plus).with_tooltip(&tr("New"));
    let mut btn_open = Button::new(48, 14, 36, 36, "").subtle().with_icon(Icon::Folder).with_tooltip(&tr("Open"));
    let mut btn_save = Button::new(86, 14, 36, 36, "").subtle().with_icon(Icon::Document).with_tooltip(&tr("Save"));
    let mut btn_undo = Button::new(130, 14, 36, 36, "").subtle().with_icon(Icon::Back).with_tooltip(&tr("Undo"));
    let mut btn_redo = Button::new(168, 14, 36, 36, "").subtle().with_icon(Icon::Forward).with_tooltip(&tr("Redo"));
    let tool_x0 = 222;
    let tool_rect = |i: usize| Rect::new(tool_x0 + i as i32 * 40, 14, 36, 36);
    let sizes = [2, 4, 6, 10, 16, 24];
    let size_x0 = tool_x0 + 8 * 40 + 18;
    let size_rect = |i: usize| Rect::new(size_x0 + i as i32 * 32, 14, 30, 36);
    let mut hover_tool: Option<usize> = None;
    let mut last_title = String::new();

    ui::App::run(&mut win, |win, e: &Event| {
        let (w, h) = (win.width, win.height);
        p.view = Rect::new(0, TOOLBAR_H, w, h - TOOLBAR_H - STATUS_H);
        let pal_x0 = w - 16 * 26 - 70;
        let pal_rect = |i: usize| Rect::new(pal_x0 + 62 + (i as i32 % 8) * 26, 10 + (i as i32 / 8) * 24, 22, 20);
        let shift = e.mods & mods::SHIFT != 0;
        if e.kind == ev::CLOSE {
            if !p.confirm_discard() {
                win.cancel_close = true;
            }
            return true;
        }
        // toolbar
        if btn_new.event(e) && p.confirm_discard() {
            p.img = Image::new(800, 500);
            p.fill_stack.clear();
            p.undo.clear();
            p.redo.clear();
            p.path = None;
            p.modified = false;
        }
        if btn_open.event(e)
            && p.confirm_discard()
            && let Some(path) = dialog::open_file(&tr("Open"), "/home/Pictures", &["png", "bmp"])
        {
            p.open(&path);
        }
        if btn_save.event(e) {
            p.save(false);
        }
        let ctrl = e.kind == ev::KEY_DOWN && e.mods & mods::CTRL != 0;
        let do_undo = btn_undo.event(e) || (ctrl && e.code == key::letter(b'z') && !shift);
        let do_redo = btn_redo.event(e) || (ctrl && (e.code == key::letter(b'y') || (e.code == key::letter(b'z') && shift)));
        if do_undo && let Some(prev) = p.undo.pop() {
            let cur = core::mem::replace(&mut p.img.px, prev);
            p.redo.push(cur);
        }
        if do_redo && let Some(next) = p.redo.pop() {
            let cur = core::mem::replace(&mut p.img.px, next);
            p.undo.push(cur);
        }
        if ctrl && e.code == key::letter(b's') {
            p.save(shift);
        }
        if e.kind == ev::KEY_DOWN && !ctrl {
            let k = match e.ch as u8 {
                b'p' => Some(Tool::Pencil),
                b'b' => Some(Tool::Brush),
                b'e' => Some(Tool::Eraser),
                b'l' => Some(Tool::Line),
                b'r' => Some(Tool::Rect),
                b'o' => Some(Tool::Ellipse),
                b'f' => Some(Tool::Fill),
                b'i' => Some(Tool::Picker),
                b'[' => {
                    p.size = (p.size - 1).max(1);
                    None
                }
                b']' => {
                    p.size = (p.size + 1).min(64);
                    None
                }
                _ => None,
            };
            if let Some(t) = k {
                p.tool = t;
            }
        }
        if e.kind == ev::MOUSE_MOVE {
            hover_tool = (0..TOOLS.len()).find(|&i| tool_rect(i).contains(e.x, e.y));
        }
        if e.kind == ev::MOUSE_DOWN && e.y < TOOLBAR_H {
            if let Some(i) = (0..TOOLS.len()).find(|&i| tool_rect(i).contains(e.x, e.y)) {
                p.tool = TOOLS[i].0;
            }
            if let Some(i) = (0..sizes.len()).find(|&i| size_rect(i).contains(e.x, e.y)) {
                p.size = sizes[i];
            }
            if let Some(i) = (0..16).find(|&i| pal_rect(i).contains(e.x, e.y)) {
                let col = color::hex(PALETTE[i]);
                if e.code == button::RIGHT { p.secondary = col } else { p.primary = col }
            }
            // click on the primary/secondary swatches swaps them
            if Rect::new(pal_x0, 10, 48, 44).contains(e.x, e.y) {
                core::mem::swap(&mut p.primary, &mut p.secondary);
            }
        }
        // drawing
        let (ix, iy) = p.to_img(e.x, e.y);
        if matches!(e.kind, ev::MOUSE_MOVE | ev::MOUSE_DOWN) {
            p.cursor = if p.view.contains(e.x, e.y) { (ix, iy) } else { (-1, -1) };
        }
        match e.kind {
            ev::MOUSE_DOWN if p.view.contains(e.x, e.y) => {
                let col = if e.code == button::RIGHT { p.secondary } else { p.primary };
                let in_img = ix >= 0 && iy >= 0 && ix < p.img.w && iy < p.img.h;
                match p.tool {
                    Tool::Picker => {
                        if in_img {
                            let c = p.img.px[(iy * p.img.w + ix) as usize];
                            if e.code == button::RIGHT { p.secondary = c } else { p.primary = c }
                        }
                    }
                    Tool::Fill => {
                        if in_img {
                            p.push_undo();
                            p.fill(ix, iy, col);
                        }
                    }
                    Tool::Pencil | Tool::Brush | Tool::Eraser => {
                        p.push_undo();
                        let col = if p.tool == Tool::Eraser { if e.code == button::RIGHT { p.primary } else { p.secondary } } else { col };
                        p.stroke(ix, iy, ix, iy, col);
                        p.drawing = Some((ix, iy, ix, iy, col));
                    }
                    _ => {
                        p.push_undo();
                        p.preview = Some(p.img.px.clone());
                        p.drawing = Some((ix, iy, ix, iy, col));
                    }
                }
            }
            ev::MOUSE_MOVE => {
                if let Some((sx, sy, lx, ly, col)) = p.drawing {
                    match p.tool {
                        Tool::Pencil | Tool::Brush | Tool::Eraser => {
                            p.stroke(lx, ly, ix, iy, col);
                        }
                        _ => {
                            if let Some(base) = &p.preview {
                                p.img.px.copy_from_slice(base);
                            }
                            let (mut ex, mut ey) = (ix, iy);
                            if shift {
                                // constrain: square / circle / 45° lines
                                let d = (ex - sx).abs().max((ey - sy).abs());
                                if p.tool == Tool::Line {
                                    if (ex - sx).abs() < (ey - sy).abs() / 2 {
                                        ex = sx
                                    } else if (ey - sy).abs() < (ex - sx).abs() / 2 {
                                        ey = sy
                                    } else {
                                        ex = sx + d * (ex - sx).signum();
                                        ey = sy + d * (ey - sy).signum();
                                    }
                                } else {
                                    ex = sx + d * (ex - sx).signum();
                                    ey = sy + d * (ey - sy).signum();
                                }
                            }
                            p.shape(sx, sy, ex, ey, col, e.mods & mods::CTRL != 0);
                        }
                    }
                    p.drawing = Some((sx, sy, ix, iy, col));
                }
            }
            ev::MOUSE_UP => {
                p.drawing = None;
                p.preview = None;
            }
            _ => {}
        }
        let title = p.title();
        if title != last_title {
            win.set_title(&title);
            last_title = title;
        }

        // ---- paint ----
        let t = win.theme;
        let (ox, oy) = p.origin();
        let mut c = win.canvas();
        // workspace
        c.fill_rect(p.view, if t.dark { color::hex(0x1b1c20) } else { color::hex(0xe7e9ee) });
        let ir = Rect::new(ox, oy, p.img.w, p.img.h);
        let old = c.clip();
        c.set_clip(p.view.intersect(&old));
        c.shadow(ir, 2, 14, 4, color::alpha(color::BLACK, 70));
        c.blit(&p.img.px, p.img.w, p.img.h, p.img.w, ox, oy);
        // brush outline
        if p.cursor.0 >= 0 && matches!(p.tool, Tool::Brush | Tool::Eraser) {
            let (cx, cy) = (ox + p.cursor.0, oy + p.cursor.1);
            let s = if p.tool == Tool::Eraser { p.size * 2 } else { p.size };
            c.round_rect_outline(
                Rect::new(cx - s / 2, cy - s / 2, s.max(2), s.max(2)),
                if p.tool == Tool::Brush { s / 2 } else { 0 },
                color::alpha(color::hex(0x808080), 200),
            );
        }
        c.set_clip(old);
        // toolbar (frosted)
        c.fill_rect(Rect::new(0, 0, w, TOOLBAR_H), t.bg);
        c.hline(0, TOOLBAR_H - 1, w, t.border);
        btn_undo.enabled = !p.undo.is_empty();
        btn_redo.enabled = !p.redo.is_empty();
        for b in [&btn_new, &btn_open, &btn_save, &btn_undo, &btn_redo] {
            b.draw(&mut c, &t);
        }
        for (i, (tool, _)) in TOOLS.iter().enumerate() {
            let r = tool_rect(i);
            if *tool == p.tool {
                c.round_rect(r, 8, color::alpha(t.accent, if t.dark { 90 } else { 60 }));
                c.round_rect_outline(r, 8, color::alpha(t.accent, 200));
            } else if hover_tool == Some(i) {
                c.round_rect(r, 8, t.surface_hover);
            }
            tool_icon(&mut c, *tool, r, t.text);
        }
        for (i, s) in sizes.iter().enumerate() {
            let r = size_rect(i);
            if *s == p.size {
                c.round_rect(r, 6, t.surface_hover);
            }
            c.circle(r.x + r.w / 2, r.y + r.h / 2, (*s / 2).clamp(1, 11), t.text);
        }
        // colours: primary over secondary, then the palette
        c.round_rect(Rect::new(pal_x0 + 18, 26, 28, 28), 6, p.secondary | color::OPAQUE);
        c.round_rect_outline(Rect::new(pal_x0 + 18, 26, 28, 28), 6, t.border);
        c.round_rect(Rect::new(pal_x0 + 4, 10, 28, 28), 6, p.primary | color::OPAQUE);
        c.round_rect_outline(Rect::new(pal_x0 + 4, 10, 28, 28), 6, t.border);
        for (i, col) in PALETTE.iter().enumerate() {
            let r = pal_rect(i);
            c.round_rect(r, 5, color::hex(*col));
            c.round_rect_outline(r, 5, color::alpha(t.text, 50));
        }
        // status bar
        let sy = h - STATUS_H;
        c.fill_rect(Rect::new(0, sy, w, STATUS_H), t.bg);
        c.hline(0, sy, w, t.border);
        let tool_name = tr(TOOLS.iter().find(|x| x.0 == p.tool).map(|x| x.1).unwrap_or(""));
        let pos = if p.cursor.0 >= 0 && p.cursor.0 < p.img.w && p.cursor.1 >= 0 && p.cursor.1 < p.img.h {
            format!("{}, {} px", p.cursor.0, p.cursor.1)
        } else {
            String::new()
        };
        ui::text_styled(&mut c, 14, sy + 7, &tool_name, 13.0, Style::Bold, t.text);
        ui::text(&mut c, 140, sy + 7, &format!("{} {} px", tr("Size"), p.size), t.text2);
        ui::text(&mut c, 260, sy + 7, &pos, t.text2);
        let dim = format!("{} × {} px", p.img.w, p.img.h);
        ui::text(&mut c, w - ui::measure(&dim) - 16, sy + 7, &dim, t.text2);
        win.invalidate_all();
        true
    })
}
