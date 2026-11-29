//! Browser: fetches pages over HTTP and HTTPS (or opens local files) and renders
//! them with libs/web: a real HTML parser builds the DOM, the page's CSS (inline
//! `<style>`, `style=""` and linked style sheets) is cascaded, block and inline
//! boxes are laid out (Thai wrapped at dictionary word boundaries) and painted
//! with images. Links are followed with back / forward history. No JavaScript.
//!
//! HTTPS uses `rt::http`, which always verifies the server certificate (Mozilla's
//! roots plus the user's certificates in /home/certs). A certificate problem shows
//! a warning page instead of the site; there is no way to continue anyway. The
//! address bar shows a lock and "Secure" for verified HTTPS, "Not secure" for HTTP.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key, mods};
use gfx::Px;
use ui::{Button, Icon, Style, TextBox, Window, color, fonts, tr};

mod engine;
mod loader;
mod net;
mod pages;
mod search;

use loader::{Done, Job, Kind, Pool};
use net::{Security, resolve};
use pages::HOME;

rt::entry!(main);

const TOOLBAR_H: i32 = 56;
const STATUS_H: i32 = 28;
/// Left edge of the security badge; the address field follows it.
const ADDR_X: i32 = 170;
/// Verified-HTTPS green.
const SECURE_GREEN: Px = gfx::color::hex(0x2e9d4f);

// ---- security badge ------------------------------------------------------------------

fn security_label(sec: Security) -> Option<String> {
    match sec {
        Security::Local => None,
        Security::Plain | Security::Broken => Some(tr("Not secure")),
        Security::Secure(_) => Some(tr("Secure")),
    }
}

/// Width of the badge left of the address field (0 for local pages).
fn security_badge_width(sec: Security) -> i32 {
    match security_label(sec) {
        Some(l) => 22 + fonts().measure(&l, ui::FONT_SIZE, Style::Regular) + 12,
        None => 0,
    }
}

/// A small padlock: shackle (closed, or open for insecure pages) over a body.
fn draw_lock(c: &mut gfx::Canvas, x: i32, y: i32, col: Px, open: bool) {
    let sx = if open { x + 6 } else { x + 3 };
    c.round_rect_outline(Rect::new(sx, y, 9, 11), 4, col);
    c.round_rect_outline(Rect::new(sx + 1, y + 1, 7, 9), 3, col);
    c.round_rect(Rect::new(x, y + 6, 15, 11), 2, col);
}

/// "Secure" with a closed green lock, or "Not secure" with an open lock (red after a
/// failed HTTPS connection).
fn draw_security_badge(c: &mut gfx::Canvas, t: &gfx::Theme, x: i32, y: i32, sec: Security) {
    let Some(label) = security_label(sec) else { return };
    let (col, open) = match sec {
        Security::Secure(_) => (SECURE_GREEN, false),
        Security::Broken => (t.danger, true),
        _ => (t.text2, true),
    };
    draw_lock(c, x + 2, y + 8, col, open);
    ui::text(c, x + 22, y + 9, &label, col);
}

// ---- app ------------------------------------------------------------------------------

/// What a right click on the page asked for.
enum PageAction {
    Back,
    Forward,
    Reload,
    Open(String),
}

/// Right click on the page: Open link and Copy link address over a link,
/// else Back, Forward and Reload.
fn page_menu(e: &Event, link: Option<String>) -> Option<PageAction> {
    if let Some(l) = link {
        return match ui::popup_menu(e, &[&tr("Open link"), &tr("Copy link address")])? {
            0 => Some(PageAction::Open(l)),
            _ => {
                rt::win::clip_set(&l);
                None
            }
        };
    }
    let items = [format!("{}\tAlt+Left", tr("Back")), format!("{}\tAlt+Right", tr("Forward")), format!("{}\tF5", tr("Reload"))];
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    match ui::popup_menu(e, &refs)? {
        0 => Some(PageAction::Back),
        1 => Some(PageAction::Forward),
        _ => Some(PageAction::Reload),
    }
}

/// How a navigation moves through the history once its page shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Nav {
    /// A new page: the current one goes on the back list.
    Push,
    /// Instead of the current page (a reload, a script's redirect, the first page).
    Replace,
    /// The last page of the back list.
    Back,
    /// The first page of the forward list.
    Forward,
}

/// A page being loaded.
struct Load {
    generation: u64,
    /// What was asked for.
    url: String,
    nav: Nav,
    /// The document, once it came, while its scripts and style sheets come.
    doc: Option<pages::Doc>,
    texts_due: usize,
    texts: Vec<(String, String)>,
    images_due: usize,
    /// Images that came before the page was shown.
    early_images: Vec<(loader::Resource, engine::Decoded)>,
    /// Resources asked for and finished (for the status bar).
    total: usize,
    finished: usize,
    shown: bool,
}

struct Browser {
    url: String,
    sec: Security,
    title: String,
    page: engine::Page,
    lay: Option<engine::Laid>,
    back: Vec<String>,
    fwd: Vec<String>,
    scroll: i32,
    hover_link: Option<String>,
    /// The last `alert()` of the page, shown in the status bar.
    alert: Option<String>,
    viewport: (i32, i32),
    load: Option<Load>,
    /// Generation of the newest load; results of older ones are dropped.
    generation: u64,
    /// Shown in the status bar ("Stopped").
    status: Option<String>,
}

/// Window timers: the page's JavaScript timers, and collecting what the
/// loader threads finished (only while a page loads).
const JS_TIMER: u32 = 7;
const LOAD_TIMER: u32 = 8;

impl Browser {
    /// After scripts ran: show alerts, start or stop the timer tick, and
    /// report a navigation the page asked for.
    fn after_scripts(&mut self) -> Option<String> {
        engine::drain_console(&mut self.page);
        let d = self.page.script.dom();
        if let Some(a) = d.alerts.drain(..).last() {
            rt::println!("browser: alert: {}", a);
            self.alert = Some(a);
        }
        let nav = d.navigate.take();
        rt::win::timer_set(JS_TIMER, if self.page.script.next_timer().is_some() { 20 } else { 0 });
        if let Some(t) = self.page.doc().title().filter(|t| !t.trim().is_empty()) {
            self.title = t;
        }
        nav.map(|u| resolve(&self.page.base, &u))
    }

    /// Start loading `url`; the current page stays until the new one is ready.
    fn navigate(&mut self, pool: &Pool, url: &str, nav: Nav) {
        self.generation += 1;
        pool.cancel_below(self.generation);
        self.status = None;
        if url == HOME || url.is_empty() {
            self.load = None;
            rt::win::timer_set(LOAD_TIMER, 0);
            self.show(pool, pages::home(), nav, &[]);
            return;
        }
        self.load = Some(Load {
            generation: self.generation,
            url: url.to_string(),
            nav,
            doc: None,
            texts_due: 0,
            texts: Vec::new(),
            images_due: 0,
            early_images: Vec::new(),
            total: 1,
            finished: 0,
            shown: false,
        });
        pool.submit(self.generation, Job::Document(url.to_string()));
        rt::win::timer_set(LOAD_TIMER, 30);
    }

    /// Stop the page being loaded (the current page stays).
    fn stop(&mut self, pool: &Pool) {
        if let Some(l) = self.load.take() {
            rt::println!("browser: stopped {}", l.url);
            self.generation += 1;
            pool.cancel_below(self.generation);
            rt::win::timer_set(LOAD_TIMER, 0);
            self.status = Some(tr("Stopped"));
        }
    }

    /// Show a document: move through the history, run its scripts with the
    /// texts fetched for it, and follow a script's redirect.
    fn show(&mut self, pool: &Pool, doc: pages::Doc, nav: Nav, texts: &[(String, String)]) {
        let old = core::mem::replace(&mut self.url, doc.url.clone());
        match nav {
            Nav::Push if !old.is_empty() => {
                self.back.push(old);
                self.fwd.clear();
            }
            Nav::Back => {
                self.back.pop();
                self.fwd.push(old);
            }
            Nav::Forward => {
                self.fwd.pop();
                self.back.push(old);
            }
            _ => {}
        }
        self.sec = doc.sec;
        self.page = engine::prepare(&doc.html, &doc.url, self.viewport, &|u| texts.iter().find(|(k, _)| k == u).map(|(_, t)| t.clone()));
        self.title = self.page.doc().title().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| doc.url.clone());
        self.lay = None;
        self.scroll = 0;
        self.hover_link = None;
        self.alert = None;
        // A page that navigates while loading (a redirect by script) goes on.
        if let Some(next) = self.after_scripts()
            && next != self.url
        {
            rt::println!("browser: script navigates to {}", next);
            self.navigate(pool, &next, Nav::Replace);
        }
    }

    /// Take what the loader threads finished for the current load. Returns
    /// whether anything changed.
    fn poll(&mut self, pool: &Pool) -> bool {
        let done = pool.take_done();
        let Some(mut l) = self.load.take() else { return false };
        let mut changed = false;
        for (generation, d) in done {
            if generation != l.generation {
                continue;
            }
            changed = true;
            match d {
                Done::Document(outcome, resources) => {
                    l.finished += 1;
                    for r in resources {
                        match r.kind {
                            Kind::Image => l.images_due += 1,
                            _ => l.texts_due += 1,
                        }
                        l.total += 1;
                        pool.submit(generation, Job::Resource(r));
                    }
                    l.doc = Some(pages::from_outcome(outcome));
                }
                Done::Text(r, got) => {
                    l.texts_due -= 1;
                    l.finished += 1;
                    if let Ok(t) = got {
                        l.texts.push((r.url, t));
                    }
                }
                Done::Image(r, got) => {
                    l.images_due -= 1;
                    l.finished += 1;
                    match got {
                        Ok(d) if l.shown => {
                            if self.page.add_image(&r.key, &r.url, d) {
                                self.lay = None;
                            }
                        }
                        Ok(d) => l.early_images.push((r, d)),
                        Err(m) if !m.is_empty() => rt::println!("browser: image {}{}", engine::shown_name(&r.url), m),
                        Err(_) => {}
                    }
                }
            }
            if !l.shown
                && l.texts_due == 0
                && let Some(doc) = l.doc.take()
            {
                l.shown = true;
                let texts = core::mem::take(&mut l.texts);
                self.show(pool, doc, l.nav, &texts);
                if self.load.is_some() {
                    // The page's script went somewhere else: that load goes on.
                    return true;
                }
                for (r, d) in core::mem::take(&mut l.early_images) {
                    self.page.add_image(&r.key, &r.url, d);
                }
            }
        }
        if l.shown && l.texts_due == 0 && l.images_due == 0 {
            rt::win::timer_set(LOAD_TIMER, 0);
        } else {
            self.load = Some(l);
        }
        changed
    }

    /// "Loading… 3 of 7" while a page loads.
    fn progress(&self) -> Option<String> {
        self.load.as_ref().map(|l| format!("{} {} / {}", tr("Loading…"), l.finished, l.total))
    }
}

fn main() -> i32 {
    let mut win = Window::resizable(&tr("Browser"), 1000, 680);
    let mut br = Browser {
        url: String::new(),
        sec: Security::Local,
        title: String::new(),
        page: engine::prepare("", HOME, (1000, 600), &|_| None),
        lay: None,
        back: Vec::new(),
        fwd: Vec::new(),
        scroll: 0,
        hover_link: None,
        alert: None,
        viewport: (1000, 600),
        load: None,
        generation: 0,
        status: None,
    };
    let pool = Pool::new();
    let start = rt::args().first().cloned().unwrap_or_else(|| HOME.to_string());
    br.navigate(&pool, &start, Nav::Replace);
    let mut b_back = Button::new(10, 12, 36, 32, "").subtle().with_icon(Icon::Back).with_tooltip(&tr("Back"));
    let mut b_fwd = Button::new(48, 12, 36, 32, "").subtle().with_icon(Icon::Forward).with_tooltip(&tr("Forward"));
    let mut b_reload = Button::new(86, 12, 36, 32, "").subtle().with_icon(Icon::Refresh).with_tooltip(&tr("Reload"));
    let mut b_home = Button::new(124, 12, 36, 32, "").subtle().with_icon(Icon::Logo).with_tooltip(&tr("Home"));
    let mut addr = TextBox::new(ADDR_X, 11, 600, 34).with_placeholder(&tr("Search or enter address"));
    addr.set_text(if start == HOME { "" } else { &start });
    let mut shown_url = br.url.clone();
    let mut lay_w = 0;
    let mut last_title = String::new();

    ui::App::run(&mut win, |win, e: &Event| {
        let (w, h) = (win.width, win.height);
        let badge_w = security_badge_width(br.sec);
        addr.rect.x = ADDR_X + badge_w;
        addr.rect.w = w - addr.rect.x - 14;
        let view = Rect::new(0, TOOLBAR_H, w, h - TOOLBAR_H - STATUS_H);
        br.viewport = (view.w, view.h);
        let mut go: Option<(String, Nav)> = None;
        // What the loader threads finished (timed while loading, and on any event).
        br.poll(&pool);
        if br.url != shown_url && !addr.focused {
            addr.set_text(if br.url == HOME { "" } else { &br.url });
            shown_url = br.url.clone();
        }
        // The page's timers.
        if e.kind == ev::TIMER && e.code == JS_TIMER {
            br.page.script.tick(engine::now_ms());
            if br.page.script.take_dirty() {
                br.lay = None;
            }
            if let Some(u) = br.after_scripts() {
                go = Some((u, Nav::Push));
            }
        }
        if (b_back.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::LEFT))
            && let Some(u) = br.back.last()
        {
            go = Some((u.clone(), Nav::Back));
        }
        if (b_fwd.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::RIGHT))
            && let Some(u) = br.fwd.last()
        {
            go = Some((u.clone(), Nav::Forward));
        }
        let loading = br.load.is_some();
        if b_reload.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::f(5)) {
            if loading {
                br.stop(&pool);
            } else {
                // Re-read /home/certs, so a certificate copied there just now takes effect.
                rt::net::tls_reload_trust();
                go = Some((br.url.clone(), Nav::Replace));
            }
        }
        if b_home.event(e) {
            go = Some((HOME.to_string(), Nav::Push));
        }
        if e.kind == ev::KEY_DOWN && e.mods & mods::CTRL != 0 && e.code == key::letter(b'l') {
            addr.focused = true;
            addr.buf.select_all();
        }
        if e.kind == ev::MOUSE_DOWN {
            addr.focused = addr.rect.contains(e.x, e.y);
        }
        addr.event(e);
        if addr.submitted(e) {
            let t = addr.text().trim().to_string();
            if !t.is_empty() {
                go = Some((t, Nav::Push));
            }
            addr.focused = false;
        }
        // A click goes to the page's scripts first; a link is followed unless
        // a handler called preventDefault().
        let mut prevented = false;
        let left_down = e.kind == ev::MOUSE_DOWN && e.code == abi::button::LEFT;
        if left_down
            && view.contains(e.x, e.y)
            && let Some(lay) = br.lay.as_ref()
        {
            let (px, py) = (e.x - view.x, e.y - view.y + br.scroll);
            if let Some(n) = web::node_at(&lay.boxes, px, py) {
                let extra =
                    [("clientX", js::Value::Num((e.x - view.x) as f64)), ("clientY", js::Value::Num((e.y - view.y) as f64)), ("button", js::Value::Num(0.0))];
                prevented = br.page.script.dispatch(n, "click", Some(&extra));
                if br.page.script.take_dirty() {
                    br.lay = None;
                }
                if let Some(u) = br.after_scripts() {
                    go = Some((u, Nav::Push));
                }
            }
        }
        // content interaction
        if br.lay.is_none() || lay_w != w {
            br.lay = Some(engine::lay_out(&mut br.page, w));
            lay_w = w;
        }
        let lay = br.lay.as_ref().unwrap();
        let page_h = lay.layout.height();
        let max_scroll = (page_h - view.h).max(0);
        let base = br.page.base.clone();
        let link_at = |x: i32, y: i32, scroll: i32| -> Option<String> {
            if !view.contains(x, y) {
                return None;
            }
            let href = lay.layout.link_at(x - view.x, y - view.y + scroll)?;
            if href.trim_start().to_ascii_lowercase().starts_with("javascript:") {
                return None;
            }
            Some(search::unwrap_redirect(href).unwrap_or_else(|| resolve(&base, href)))
        };
        // A right click's choice, carried out once the layout is no longer borrowed.
        let mut menu_choice: Option<PageAction> = None;
        match e.kind {
            ev::WHEEL if view.contains(e.x, e.y) => br.scroll = (br.scroll + e.code as i32 * 60).clamp(0, max_scroll),
            ev::MOUSE_MOVE => {
                br.hover_link = link_at(e.x, e.y, br.scroll);
                if br.hover_link.is_some() {
                    ui::want_cursor(abi::cursor::HAND);
                }
            }
            ev::MOUSE_DOWN if left_down && !prevented && go.is_none() => {
                if let Some(l) = link_at(e.x, e.y, br.scroll) {
                    go = Some((l, Nav::Push));
                }
            }
            ev::MOUSE_DOWN if e.code == abi::button::RIGHT && view.contains(e.x, e.y) => {
                menu_choice = page_menu(e, link_at(e.x, e.y, br.scroll));
            }
            ev::KEY_DOWN if !addr.focused => match e.code {
                key::DOWN => br.scroll = (br.scroll + 40).min(max_scroll),
                key::UP => br.scroll = (br.scroll - 40).max(0),
                key::PAGEDOWN | key::SPACE => br.scroll = (br.scroll + view.h - 40).min(max_scroll),
                key::PAGEUP => br.scroll = (br.scroll - view.h + 40).max(0),
                key::HOME => br.scroll = 0,
                key::END => br.scroll = max_scroll,
                key::BACKSPACE => {
                    if let Some(u) = br.back.last() {
                        go = Some((u.clone(), Nav::Back));
                    }
                }
                key::ESCAPE => br.stop(&pool),
                _ => {}
            },
            _ => {}
        }
        match menu_choice {
            Some(PageAction::Back) => go = br.back.last().map(|u| (u.clone(), Nav::Back)).or(go),
            Some(PageAction::Forward) => go = br.fwd.last().map(|u| (u.clone(), Nav::Forward)).or(go),
            Some(PageAction::Reload) => {
                rt::net::tls_reload_trust();
                go = Some((br.url.clone(), Nav::Replace));
            }
            Some(PageAction::Open(l)) => go = Some((l, Nav::Push)),
            None => {}
        }
        if let Some((u, nav)) = go {
            addr.set_text(if u == HOME { "" } else { &u });
            addr.focused = false;
            br.navigate(&pool, &u, nav);
            shown_url = br.url.clone();
        }
        if br.lay.is_none() || lay_w != w {
            br.lay = Some(engine::lay_out(&mut br.page, w));
            lay_w = w;
        }
        let title = match br.load {
            Some(_) => format!("{} — {}", tr("Loading…"), tr("Browser")),
            None => format!("{} — {}", br.title, tr("Browser")),
        };
        if title != last_title {
            win.set_title(&title);
            last_title = title;
        }

        // ---- paint ----
        let t = win.theme;
        let lay = br.lay.as_ref().unwrap();
        let mut c = win.canvas();
        c.fill_rect(view, lay.canvas);
        let old = c.clip();
        c.set_clip(view.intersect(&old));
        engine::paint(&mut c, lay, &br.page.images, view.x, view.y - br.scroll, br.hover_link.as_deref());
        c.set_clip(old);
        // scrollbar
        if page_h > view.h {
            let th = (view.h * view.h / page_h).max(30);
            let ty = view.y + (view.h - th) * br.scroll / (page_h - view.h).max(1);
            c.round_rect(Rect::new(w - 8, ty, 5, th), 2, color::alpha(t.text, 80));
        }
        // toolbar
        c.fill_rect(Rect::new(0, 0, w, TOOLBAR_H), t.bg);
        c.hline(0, TOOLBAR_H - 1, w, t.border);
        b_back.enabled = !br.back.is_empty();
        b_fwd.enabled = !br.fwd.is_empty();
        // While a page loads, Reload is Stop.
        let (icon, tip) = if br.load.is_some() { (Icon::Stop, "Stop") } else { (Icon::Refresh, "Reload") };
        b_reload.icon = Some(icon);
        b_reload.tooltip = Some(tr(tip));
        for b in [&b_back, &b_fwd, &b_reload, &b_home] {
            b.draw(&mut c, &t);
        }
        addr.draw(&mut c, &t);
        draw_security_badge(&mut c, &t, ADDR_X, addr.rect.y, br.sec);
        // status
        let sy = h - STATUS_H;
        c.fill_rect(Rect::new(0, sy, w, STATUS_H), t.bg);
        c.hline(0, sy, w, t.border);
        let status = match (&br.hover_link, &br.alert) {
            (Some(l), _) => l.clone(),
            _ if br.load.is_some() => br.progress().unwrap_or_default(),
            (None, Some(a)) => format!("{}: {}", tr("Page says"), a),
            (None, None) if br.status.is_some() => br.status.clone().unwrap_or_default(),
            (None, None) => match lay.layout.links.len() {
                0 => tr("No links"),
                1 => tr("1 link"),
                n => format!("{} {}", n, tr("links")),
            },
        };
        ui::text(&mut c, 12, sy + 6, &status, t.text2);
        if let Security::Secure(i) = br.sec {
            let s = format!("{} · {}", i.version, i.suite);
            let sw = fonts().measure(&s, ui::FONT_SIZE, Style::Regular);
            ui::text(&mut c, w - sw - 14, sy + 6, &s, t.text2);
        }
        win.invalidate_all();
        true
    })
}
