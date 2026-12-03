//! Win95-style GUI toolkit for Ochre applications.
//!
//! ```ignore
//! let mut win = ui::Window::new("Hello", 300, 200);
//! ui::App::run(&mut win, |win, ev| { win.clear(); /* draw */ true });
//! ```
#![no_std]

extern crate alloc;

pub mod dialog;
pub mod grid;
pub mod popup;
pub mod tooltip;
pub mod widgets;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

pub use abi::{Event, Rect, ev, key, mods};
pub use gfx::icons::{self, Icon};
pub use gfx::{Canvas, Px, Theme, color};
pub use grid::*;
pub use popup::popup_menu;
pub use text::Style;
pub use text::wordbreak;
pub use widgets::*;

// ---- global state (applications are single-threaded on the UI side) -------------

struct Global<T>(UnsafeCell<Option<T>>);
unsafe impl<T> Sync for Global<T> {}

static FONTS: Global<text::FontSet> = Global(UnsafeCell::new(None));
static DICT_TEXT: Global<&'static str> = Global(UnsafeCell::new(None));
static DICT: Global<text::Dict<'static>> = Global(UnsafeCell::new(None));
static STRINGS: Global<Vec<(String, String)>> = Global(UnsafeCell::new(None));
#[allow(clippy::type_complexity)]
static ICONS: Global<Vec<(String, i32, Option<&'static icons::Bitmap>)>> = Global(UnsafeCell::new(None));

/// Icon loader for applications: reads /sys/icons/<name>-<size>.png once
/// and keeps the decoded bitmap for the lifetime of the program.
fn icon_loader(name: &str, size: i32) -> Option<&'static icons::Bitmap> {
    let cache = unsafe { &mut *ICONS.0.get() }.get_or_insert_with(Vec::new);
    if let Some(e) = cache.iter().find(|e| e.1 == size && e.0 == name) {
        return e.2;
    }
    let bmp = rt::fs::read(&icons::path(name, size))
        .ok()
        .and_then(|d| image::decode(&d).ok())
        .map(|im| &*alloc::boxed::Box::leak(alloc::boxed::Box::new(icons::bitmap_from_argb8(im.width, im.height, &im.pixels))));
    cache.push((String::from(name), size, bmp));
    bmp
}

fn load_static(path: &str) -> &'static [u8] {
    match rt::fs::read(path) {
        Ok(v) => alloc::boxed::Box::leak(v.into_boxed_slice()),
        Err(_) => &[],
    }
}

/// The Chinese, Japanese and Korean font, read the first time it is needed.
fn cjk_font() -> &'static [u8] {
    load_static("/sys/fonts/NotoSansCJK-Regular.otf")
}

/// The shared font set (loaded from /sys/fonts on first use).
#[allow(clippy::mut_from_ref)]
pub fn fonts() -> &'static mut text::FontSet {
    let g = unsafe { &mut *FONTS.0.get() };
    if g.is_none() {
        *g = Some(text::FontSet::new(&text::FontData {
            regular: load_static("/sys/fonts/NotoSans-Regular.ttf"),
            bold: load_static("/sys/fonts/NotoSans-Bold.ttf"),
            mono: load_static("/sys/fonts/NotoSansMono-Regular.ttf"),
            thai: load_static("/sys/fonts/NotoSansThai-Regular.ttf"),
            thai_bold: load_static("/sys/fonts/NotoSansThai-Bold.ttf"),
            cjk: Some(cjk_font),
        }));
    }
    g.as_mut().unwrap()
}

/// Thai word dictionary for line breaking (loaded lazily).
pub fn dict() -> Option<&'static text::Dict<'static>> {
    let d = unsafe { &mut *DICT.0.get() };
    if d.is_none() {
        let t = unsafe { &mut *DICT_TEXT.0.get() };
        if t.is_none() {
            let bytes = load_static("/sys/dict/thai-words.txt");
            *t = Some(core::str::from_utf8(bytes).unwrap_or(""));
        }
        *d = Some(text::Dict::new(t.unwrap()));
    }
    d.as_ref().filter(|d| !d.is_empty())
}

pub fn theme() -> Theme {
    gfx::theme_from_config(rt::config_get(abi::config::THEME))
}

/// Whether years are shown in the Buddhist era (Thai, unless Settings
/// chose the Christian era).
pub fn buddhist_era() -> bool {
    lang() == 1 && rt::config_get(abi::config::ERA_CE) == 0
}

/// A Christian-era year as it is shown (Buddhist era when [`buddhist_era`]).
pub fn year(y: i32) -> i32 {
    if buddhist_era() { y + 543 } else { y }
}

/// Current UI language: 0 English, 1 Thai.
pub fn lang() -> u32 {
    rt::config_get(abi::config::LANGUAGE) as u32
}

/// Translate a UI string (English key) using /sys/lang/th.txt when Thai is selected.
pub fn tr(s: &str) -> String {
    if lang() != 1 {
        return String::from(s);
    }
    let table = unsafe { &mut *STRINGS.0.get() };
    if table.is_none() {
        let mut v = Vec::new();
        if let Ok(txt) = rt::fs::read_to_string("/sys/lang/th.txt") {
            for line in txt.lines() {
                if let Some((k, val)) = line.split_once('=') {
                    v.push((String::from(k.trim()), String::from(val.trim())));
                }
            }
        }
        *table = Some(v);
    }
    table.as_ref().unwrap().iter().find(|(k, _)| k == s).map(|(_, v)| v.clone()).unwrap_or_else(|| String::from(s))
}

/// Reset cached translations (after a language change).
pub fn reload_strings() {
    unsafe { *STRINGS.0.get() = None };
}

pub const FONT_SIZE: f32 = 13.0;

pub fn text(c: &mut Canvas, x: i32, y: i32, s: &str, color: Px) -> i32 {
    fonts().draw(c, x, y, s, FONT_SIZE, Style::Regular, color)
}

pub fn text_styled(c: &mut Canvas, x: i32, y: i32, s: &str, px: f32, style: Style, color: Px) -> i32 {
    fonts().draw(c, x, y, s, px, style, color)
}

pub fn measure(s: &str) -> i32 {
    fonts().measure(s, FONT_SIZE, Style::Regular)
}

/// `s`, shortened with "…" so it is at most `max_w` pixels wide in the
/// regular UI font (cut at a character boundary).
pub fn elide(s: &str, max_w: i32) -> alloc::string::String {
    if measure(s) <= max_w {
        return s.into();
    }
    let ends: alloc::vec::Vec<usize> = s.char_indices().map(|(i, _)| i).skip(1).chain(core::iter::once(s.len())).collect();
    // The longest prefix that fits with the ellipsis (binary search: width grows with length).
    let (mut lo, mut hi) = (0usize, ends.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if measure(&alloc::format!("{}…", &s[..ends[mid - 1]])) <= max_w { lo = mid } else { hi = mid - 1 }
    }
    if lo == 0 { "…".into() } else { alloc::format!("{}…", s[..ends[lo - 1]].trim_end()) }
}

pub fn line_height() -> i32 {
    fonts().line_height(FONT_SIZE)
}

/// Text centred in a rectangle.
pub fn text_center(c: &mut Canvas, r: Rect, s: &str, color: Px) {
    let w = measure(s);
    let h = line_height();
    text(c, r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, s, color);
}

// ---- windows ------------------------------------------------------------------------

pub struct Window {
    pub raw: rt::win::RawWindow,
    pub width: i32,
    pub height: i32,
    pub theme: Theme,
    dirty: Rect,
    pub focused: bool,
    clicks: gfx::pointer::ClickCounter,
    pub click_count: u32,
    glass: bool,
    /// Set by an event handler on `CLOSE` to keep the window open (e.g. the
    /// user cancelled a "save changes?" prompt).
    pub cancel_close: bool,
    /// Private back buffer: apps draw here and `present` copies the changed
    /// area to the shared surface, so the compositor never shows a
    /// half-drawn frame.
    back: Vec<Px>,
    /// `canvas()` was used since the last `present`: if nothing was
    /// invalidated, the whole window is presented (an app that forgets to
    /// invalidate still shows what it drew; apps that invalidate only the
    /// part they changed keep their smaller updates).
    drawn: bool,
}

impl Window {
    /// A normal framed window centred on screen.
    pub fn new(title: &str, w: i32, h: i32) -> Window {
        Window::with_flags(title, -1, -1, w, h, abi::win::CENTER)
    }

    pub fn resizable(title: &str, w: i32, h: i32) -> Window {
        Window::with_flags(title, -1, -1, w, h, abi::win::CENTER | abi::win::RESIZABLE)
    }

    pub fn with_flags(title: &str, x: i32, y: i32, w: i32, h: i32, flags: u32) -> Window {
        icons::set_loader(icon_loader);
        let raw = rt::win::create(title, x, y, w as u32, h as u32, flags).unwrap_or_else(|e| {
            rt::println!("ui: cannot create window: {}", abi::err::name(e));
            rt::proc::exit(1)
        });
        let (w, h) = if flags & abi::win::DESKTOP != 0 {
            let s = rt::win::screen_info();
            (s.width as i32, s.height as i32 - abi::win::TASKBAR_H)
        } else {
            (w, h)
        };
        Window {
            raw,
            width: w,
            height: h,
            theme: theme(),
            dirty: Rect::default(),
            focused: true,
            clicks: gfx::pointer::ClickCounter::default(),
            click_count: 1,
            glass: flags & abi::win::GLASS != 0,
            cancel_close: false,
            back: Vec::new(),
            drawn: false,
        }
    }

    pub fn id(&self) -> u32 {
        self.raw.id
    }

    pub fn canvas(&mut self) -> Canvas<'_> {
        self.drawn = true;
        let stride = self.raw.stride as usize;
        let need = stride * self.height.max(1) as usize;
        if self.back.len() < need {
            // Start from what is on screen so partial redraws stay correct.
            let old = self.back.len();
            self.back.resize(need, 0);
            let cap = self.raw.cap / 8;
            let n = need.min(cap);
            if old < n {
                unsafe { core::ptr::copy_nonoverlapping(self.raw.buf.add(old), self.back.as_mut_ptr().add(old), n - old) };
            }
        }
        Canvas::new(&mut self.back, self.width, self.height, stride as i32)
    }

    /// Glass windows (`abi::win::GLASS`) should fill with a translucent background.
    pub fn is_glass(&self) -> bool {
        self.glass
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    /// Mark a region as changed; it is presented after the event handler returns.
    pub fn invalidate(&mut self, r: Rect) {
        self.dirty = self.dirty.union(&r);
    }

    pub fn invalidate_all(&mut self) {
        self.dirty = self.bounds();
    }

    pub fn present(&mut self) {
        if core::mem::take(&mut self.drawn) && self.dirty.is_empty() {
            self.dirty = self.bounds();
        }
        if !self.dirty.is_empty() {
            let r = self.dirty.intersect(&self.bounds());
            let stride = self.raw.stride as usize;
            let cap = self.raw.cap / 8;
            if !r.is_empty() && !self.back.is_empty() {
                for y in r.y..r.bottom() {
                    let o = y as usize * stride + r.x as usize;
                    if o + r.w as usize > self.back.len() || o + r.w as usize > cap {
                        break;
                    }
                    unsafe { core::ptr::copy_nonoverlapping(self.back.as_ptr().add(o), self.raw.buf.add(o), r.w as usize) };
                }
            }
            rt::win::present(self.raw.id, self.dirty);
            self.dirty = Rect::default();
        }
    }

    pub fn present_all(&mut self) {
        self.invalidate_all();
        self.present();
    }

    /// Fill the window with its background (translucent for glass windows).
    pub fn clear(&mut self) {
        let f = if self.glass { color::alpha(self.theme.bg, if self.theme.dark { 150 } else { 120 }) } else { self.theme.bg };
        self.canvas().clear(f);
        self.invalidate_all();
    }

    pub fn set_title(&self, t: &str) {
        rt::win::set_title(self.raw.id, t);
    }

    pub fn resize(&mut self, w: i32, h: i32) {
        if rt::win::resize(self.raw.id, w as u32, h as u32).is_ok() {
            self.width = w;
            self.height = h;
        }
    }

    pub fn move_to(&self, x: i32, y: i32) {
        rt::win::move_to(self.raw.id, x, y);
    }

    /// Update internal state for events that concern the window itself.
    /// Returns false when the window should close.
    pub fn track(&mut self, e: &Event) -> bool {
        match e.kind {
            ev::RESIZE => {
                self.width = e.x;
                self.height = e.y;
                self.invalidate_all();
            }
            ev::FOCUS => self.focused = true,
            ev::BLUR => self.focused = false,
            ev::SETTINGS_CHANGED => {
                self.theme = theme();
                reload_strings();
                self.invalidate_all();
            }
            ev::MOUSE_DOWN => self.click_count = self.clicks.press(rt::time::uptime_ms(), e.x, e.y, e.code),
            _ => {}
        }
        true
    }

    /// [`track`](Self::track) the event and write the click count (1, 2, 3)
    /// into `ch` of a `MOUSE_DOWN`, where widgets read it with [`click_count`].
    pub fn stamp(&mut self, e: &mut Event) {
        self.track(e);
        if e.kind == ev::MOUSE_DOWN {
            e.ch = self.click_count;
        }
    }

    pub fn is_double_click(&self, e: &Event) -> bool {
        e.kind == ev::MOUSE_DOWN && self.click_count >= 2
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        rt::win::destroy(self.raw.id);
    }
}

pub struct App;

impl App {
    /// Run an event loop. The handler is called with every event for this
    /// window (and with a synthetic `ev::NONE` event first, for the initial
    /// paint). Return `false` to quit. `CLOSE` quits unless the handler
    /// sets `win.cancel_close`. Events for the program's other windows are
    /// dropped.
    pub fn run(win: &mut Window, handler: impl FnMut(&mut Window, &Event) -> bool) -> i32 {
        Self::run_loop(win, false, handler)
    }

    /// [`run`](Self::run) for a window shown while another loop of the
    /// program waits (a menu, a dialog): events that are not this window's
    /// (timers, a child's exit, settings, resizes of the window below...)
    /// are kept for the loop below instead of being dropped.
    pub fn run_modal(win: &mut Window, handler: impl FnMut(&mut Window, &Event) -> bool) -> i32 {
        Self::run_loop(win, true, handler)
    }

    fn run_loop(win: &mut Window, modal: bool, mut handler: impl FnMut(&mut Window, &Event) -> bool) -> i32 {
        // The loop below keeps the pointer shape it asked for.
        let saved_cursor = core::mem::replace(&mut cursor_state().1, abi::cursor::ARROW);
        let r = Self::loop_body(win, modal, &mut handler);
        cursor_state().1 = saved_cursor;
        r
    }

    fn loop_body(win: &mut Window, modal: bool, handler: &mut impl FnMut(&mut Window, &Event) -> bool) -> i32 {
        let first = Event::default();
        if !handler(win, &first) {
            return 0;
        }
        win.invalidate_all();
        win.present();
        loop {
            // A modal loop reads only new events: the ones it kept are for
            // the loop below (reading them back would only keep them again).
            let got = if modal { rt::win::event_wait(None) } else { next_event(None) };
            let Some(mut e) = got else { continue };
            if e.kind == ev::TIMER && e.code == tooltip::TIMER_ID {
                tooltip::fire();
                continue;
            }
            let ours = e.window == win.id();
            if modal && !ours {
                defer(e);
                continue;
            }
            if !ours && e.window != 0 && e.kind != ev::TIMER && e.kind != ev::SETTINGS_CHANGED && e.kind != ev::CHILD_EXIT {
                continue;
            }
            if matches!(e.kind, ev::MOUSE_DOWN | ev::KEY_DOWN | ev::BLUR | ev::CLOSE | ev::WHEEL) {
                tooltip::hide();
            }
            win.stamp(&mut e);
            if e.kind == ev::MOUSE_MOVE {
                want_cursor(abi::cursor::ARROW);
            }
            let keep = handler(win, &e);
            show_cursor(win.id());
            win.present();
            if !keep || (e.kind == ev::CLOSE && ours && !core::mem::take(&mut win.cancel_close)) {
                return 0;
            }
        }
    }
}

/// Events a modal loop kept for the loop below it.
static DEFERRED: Global<VecDeque<Event>> = Global(UnsafeCell::new(None));

fn deferred() -> &'static mut VecDeque<Event> {
    unsafe { (*DEFERRED.0.get()).get_or_insert_with(VecDeque::new) }
}

/// Keep an event for the loop below a modal one. Pointer and keyboard input
/// meant for other windows is stale by the time that loop runs and is
/// dropped; a timer already waiting is not queued twice.
fn defer(e: Event) {
    let input = matches!(e.kind, ev::MOUSE_MOVE | ev::MOUSE_DOWN | ev::MOUSE_UP | ev::MOUSE_LEAVE | ev::WHEEL | ev::HWHEEL | ev::KEY_DOWN | ev::KEY_UP);
    let q = deferred();
    if input || (e.kind == ev::TIMER && q.iter().any(|d| d.kind == ev::TIMER && d.code == e.code)) || q.len() >= 256 {
        return;
    }
    q.push_back(e);
}

/// The next event of the program: one a modal loop kept first, else from
/// the window server (`None` on a timeout). Programs with their own event
/// loop use this instead of `rt::win::event_wait`.
pub fn next_event(timeout_ms: Option<u64>) -> Option<Event> {
    deferred().pop_front().or_else(|| rt::win::event_wait(timeout_ms))
}

/// Click count (1, 2, 3) of a `MOUSE_DOWN` stamped by [`Window::stamp`]
/// (as `App::run` does); 0 for other events.
pub fn click_count(e: &Event) -> u32 {
    if e.kind == ev::MOUSE_DOWN { e.ch.max(1) } else { 0 }
}

/// (window, pointer shape) last sent to the window server, and the shape
/// asked for while handling the current event.
static CURSOR: Global<(Vec<(u32, u32)>, u32)> = Global(UnsafeCell::new(None));

fn cursor_state() -> &'static mut (Vec<(u32, u32)>, u32) {
    unsafe { (*CURSOR.0.get()).get_or_insert_with(|| (Vec::new(), abi::cursor::ARROW)) }
}

/// Ask for a pointer shape ([`abi::cursor`]) for the rest of this event:
/// widgets call it on `MOUSE_MOVE` while the pointer is over them. Each
/// pointer move starts again from the arrow.
pub fn want_cursor(shape: u32) {
    cursor_state().1 = shape;
}

/// Send the wanted shape for window `id` if it is not the one it shows.
pub fn show_cursor(id: u32) {
    let st = cursor_state();
    let want = st.1;
    match st.0.iter_mut().find(|(w, _)| *w == id) {
        Some((_, shown)) if *shown == want => return,
        Some((_, shown)) => *shown = want,
        None => {
            if want == abi::cursor::ARROW {
                // A new window starts with the arrow.
                st.0.push((id, want));
                return;
            }
            if st.0.len() >= 32 {
                st.0.remove(0);
            }
            st.0.push((id, want));
        }
    }
    rt::win::set_cursor(id, want);
}

/// Is this key event Ctrl+<letter>?
pub fn is_ctrl(e: &Event, letter: u8) -> bool {
    e.kind == ev::KEY_DOWN && e.mods & mods::CTRL != 0 && e.code == key::letter(letter)
}
