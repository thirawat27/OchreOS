//! A tab: one page with its history, its load in progress, and how it
//! answers the pointer and keys over the page. Also the strip of tabs.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use abi::{Event, Rect, ev, key, mods};
use gfx::{Canvas, Theme, color};
use ui::{Style, fonts, tr};

use crate::engine;
use crate::loader::{Done, Job, Kind, Pool, Resource};
use crate::net::{Security, resolve};
use crate::pages::{self, HOME};
use crate::search;

/// How a navigation moves through the history once its page shows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    /// A new page: the current one goes on the back list.
    Push,
    /// Instead of the current page (a reload, a script's redirect, the first page).
    Replace,
    /// The last page of the back list.
    Back,
    /// The first page of the forward list.
    Forward,
}

/// Generations of loads, unique over all tabs.
static GENERATION: AtomicU64 = AtomicU64::new(1);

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
    early_images: Vec<(Resource, engine::Decoded)>,
    /// Resources asked for and finished (for the status bar).
    total: usize,
    finished: usize,
    shown: bool,
}

/// What the page asked the window for, besides redrawing.
#[derive(Default)]
pub struct Outcome {
    /// Go somewhere in this tab.
    pub go: Option<(String, Nav)>,
    /// Open this address in a new tab behind the current one.
    pub new_tab: Option<String>,
}

/// What a right click on the page asked for.
enum PageAction {
    Back,
    Forward,
    Reload,
    Open(String),
    OpenInTab(String),
}

pub struct Tab {
    pub url: String,
    pub sec: Security,
    pub title: String,
    pub page: engine::Page,
    pub lay: Option<engine::Laid>,
    lay_w: i32,
    pub back: Vec<String>,
    pub fwd: Vec<String>,
    pub scroll: i32,
    pub hover_link: Option<String>,
    /// The last `alert()` of the page, shown in the status bar.
    pub alert: Option<String>,
    pub viewport: (i32, i32),
    load: Option<Load>,
    /// Shown in the status bar ("Stopped").
    pub status: Option<String>,
}

impl Tab {
    pub fn new() -> Tab {
        Tab {
            url: String::new(),
            sec: Security::Local,
            title: tr("New tab"),
            page: engine::prepare("", HOME, (1000, 600), &|_| None),
            lay: None,
            lay_w: 0,
            back: Vec::new(),
            fwd: Vec::new(),
            scroll: 0,
            hover_link: None,
            alert: None,
            viewport: (1000, 600),
            load: None,
            status: None,
        }
    }

    /// The generation of the load in progress, if any.
    pub fn generation(&self) -> Option<u64> {
        self.load.as_ref().map(|l| l.generation)
    }

    pub fn loading(&self) -> bool {
        self.load.is_some()
    }

    /// What the address bar shows for this tab: the page, or the page being opened.
    pub fn address(&self) -> &str {
        let u = self.load.as_ref().map_or(self.url.as_str(), |l| l.url.as_str());
        if u == HOME { "" } else { u }
    }

    /// After scripts ran: show alerts and report a navigation the page asked for.
    pub fn after_scripts(&mut self) -> Option<String> {
        engine::drain_console(&mut self.page);
        let d = self.page.script.dom();
        if let Some(a) = d.alerts.drain(..).last() {
            rt::println!("browser: alert: {}", a);
            self.alert = Some(a);
        }
        let nav = d.navigate.take();
        if let Some(t) = self.page.doc().title().filter(|t| !t.trim().is_empty()) {
            self.title = t;
        }
        nav.map(|u| resolve(&self.page.base, &u))
    }

    /// Whether the page has JavaScript timers waiting.
    pub fn wants_js_timer(&self) -> bool {
        self.page.script.next_timer().is_some()
    }

    /// Run the page's due timers; returns a navigation they asked for.
    pub fn tick_scripts(&mut self) -> Option<String> {
        if !self.wants_js_timer() {
            return None;
        }
        self.page.script.tick(engine::now_ms());
        if self.page.script.take_dirty() {
            self.lay = None;
        }
        self.after_scripts()
    }

    /// Start loading `url`; the current page stays until the new one is ready.
    pub fn navigate(&mut self, pool: &Pool, url: &str, nav: Nav) {
        if let Some(l) = self.load.take() {
            pool.cancel(l.generation);
        }
        self.status = None;
        if url == HOME || url.is_empty() {
            self.show(pool, pages::home(), nav, &[]);
            return;
        }
        let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
        self.load = Some(Load {
            generation,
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
        pool.submit(generation, Job::Document(url.to_string()));
    }

    /// Stop the page being loaded (the current page stays).
    pub fn stop(&mut self, pool: &Pool) {
        if let Some(l) = self.load.take() {
            rt::println!("browser: stopped {}", l.url);
            pool.cancel(l.generation);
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

    /// A result of this tab's load (the caller matched its generation).
    pub fn accept(&mut self, pool: &Pool, d: Done) {
        let Some(mut l) = self.load.take() else { return };
        match d {
            Done::Document(outcome, resources) => {
                l.finished += 1;
                for r in resources {
                    match r.kind {
                        Kind::Image => l.images_due += 1,
                        _ => l.texts_due += 1,
                    }
                    l.total += 1;
                    pool.submit(l.generation, Job::Resource(r));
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
                return;
            }
            for (r, d) in core::mem::take(&mut l.early_images) {
                self.page.add_image(&r.key, &r.url, d);
            }
        }
        if !(l.shown && l.texts_due == 0 && l.images_due == 0) {
            self.load = Some(l);
        }
    }

    /// "Loading… 3 / 7" while a page loads.
    pub fn progress(&self) -> Option<String> {
        self.load.as_ref().map(|l| format!("{} {} / {}", tr("Loading…"), l.finished, l.total))
    }

    /// Lay the page out for a view `width` wide, if it changed.
    pub fn ensure_layout(&mut self, width: i32) {
        if self.lay.is_none() || self.lay_w != width {
            self.lay = Some(engine::lay_out(&mut self.page, width));
            self.lay_w = width;
        }
    }

    /// The pointer and keys over the page (`view` in window coordinates).
    /// `keys` is false while the address bar has the keyboard.
    pub fn page_event(&mut self, e: &Event, view: Rect, keys: bool, pool: &Pool) -> Outcome {
        let mut out = Outcome::default();
        // A click goes to the page's scripts first; a link is followed unless
        // a handler called preventDefault().
        let mut prevented = false;
        let left_down = e.kind == ev::MOUSE_DOWN && e.code == abi::button::LEFT;
        if left_down
            && view.contains(e.x, e.y)
            && let Some(lay) = self.lay.as_ref()
        {
            let (px, py) = (e.x - view.x, e.y - view.y + self.scroll);
            if let Some(n) = web::node_at(&lay.boxes, px, py) {
                let extra =
                    [("clientX", js::Value::Num((e.x - view.x) as f64)), ("clientY", js::Value::Num((e.y - view.y) as f64)), ("button", js::Value::Num(0.0))];
                prevented = self.page.script.dispatch(n, "click", Some(&extra));
                if self.page.script.take_dirty() {
                    self.lay = None;
                }
                if let Some(u) = self.after_scripts() {
                    out.go = Some((u, Nav::Push));
                }
            }
        }
        self.ensure_layout(view.w);
        let lay = self.lay.as_ref().unwrap();
        let max_scroll = (lay.layout.height() - view.h).max(0);
        let base = self.page.base.clone();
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
            ev::WHEEL if view.contains(e.x, e.y) => self.scroll = (self.scroll + e.code as i32 * 60).clamp(0, max_scroll),
            ev::MOUSE_MOVE => {
                self.hover_link = link_at(e.x, e.y, self.scroll);
                if self.hover_link.is_some() {
                    ui::want_cursor(abi::cursor::HAND);
                }
            }
            ev::MOUSE_DOWN if left_down && !prevented && out.go.is_none() => {
                if let Some(l) = link_at(e.x, e.y, self.scroll) {
                    // Ctrl+click opens the link in a new tab, as a middle click does.
                    if e.mods & mods::CTRL != 0 {
                        out.new_tab = Some(l);
                    } else {
                        out.go = Some((l, Nav::Push));
                    }
                }
            }
            ev::MOUSE_DOWN if e.code == abi::button::MIDDLE => out.new_tab = link_at(e.x, e.y, self.scroll),
            ev::MOUSE_DOWN if e.code == abi::button::RIGHT && view.contains(e.x, e.y) => {
                menu_choice = page_menu(e, link_at(e.x, e.y, self.scroll));
            }
            ev::KEY_DOWN if keys => match e.code {
                key::DOWN => self.scroll = (self.scroll + 40).min(max_scroll),
                key::UP => self.scroll = (self.scroll - 40).max(0),
                key::PAGEDOWN | key::SPACE => self.scroll = (self.scroll + view.h - 40).min(max_scroll),
                key::PAGEUP => self.scroll = (self.scroll - view.h + 40).max(0),
                key::HOME => self.scroll = 0,
                key::END => self.scroll = max_scroll,
                key::BACKSPACE => out.go = self.back.last().map(|u| (u.clone(), Nav::Back)),
                key::ESCAPE => self.stop(pool),
                _ => {}
            },
            _ => {}
        }
        match menu_choice {
            Some(PageAction::Back) => out.go = self.back.last().map(|u| (u.clone(), Nav::Back)).or(out.go),
            Some(PageAction::Forward) => out.go = self.fwd.last().map(|u| (u.clone(), Nav::Forward)).or(out.go),
            Some(PageAction::Reload) => {
                rt::net::tls_reload_trust();
                out.go = Some((self.url.clone(), Nav::Replace));
            }
            Some(PageAction::Open(l)) => out.go = Some((l, Nav::Push)),
            Some(PageAction::OpenInTab(l)) => out.new_tab = Some(l),
            None => {}
        }
        out
    }

    /// Paint the page into `view` (window coordinates), with its scroll bar.
    pub fn paint(&mut self, c: &mut Canvas, t: &Theme, view: Rect) {
        self.ensure_layout(view.w);
        let lay = self.lay.as_ref().unwrap();
        c.fill_rect(view, lay.canvas);
        let old = c.clip();
        c.set_clip(view.intersect(&old));
        engine::paint(c, lay, &self.page.images, view.x, view.y - self.scroll, self.hover_link.as_deref());
        c.set_clip(old);
        let page_h = lay.layout.height();
        if page_h > view.h {
            let th = (view.h * view.h / page_h).max(30);
            let ty = view.y + (view.h - th) * self.scroll / (page_h - view.h).max(1);
            c.round_rect(Rect::new(view.right() - 8, ty, 5, th), 2, color::alpha(t.text, 80));
        }
    }

    /// The status bar text when nothing else is shown.
    pub fn links_status(&self) -> String {
        match self.lay.as_ref().map_or(0, |l| l.layout.links.len()) {
            0 => tr("No links"),
            1 => tr("1 link"),
            n => format!("{} {}", n, tr("links")),
        }
    }
}

/// Right click on the page: Open link, Open link in new tab and Copy link
/// address over a link, else Back, Forward and Reload.
fn page_menu(e: &Event, link: Option<String>) -> Option<PageAction> {
    if let Some(l) = link {
        return match ui::popup_menu(e, &[&tr("Open link"), &tr("Open link in new tab"), &tr("Copy link address")])? {
            0 => Some(PageAction::Open(l)),
            1 => Some(PageAction::OpenInTab(l)),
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

// ---- the strip of tabs ---------------------------------------------------------------

/// Height of the tab strip.
pub const STRIP_H: i32 = 36;
const TAB_MAX_W: i32 = 220;
const PLUS_W: i32 = 36;

/// Rectangles of `n` tabs and of the "+" button in a strip `w` wide.
pub fn strip_layout(w: i32, n: usize) -> (Vec<Rect>, Rect) {
    let avail = (w - 8 - PLUS_W - 8).max(40);
    let tw = (avail / n.max(1) as i32).clamp(40, TAB_MAX_W);
    let tabs: Vec<Rect> = (0..n).map(|i| Rect::new(8 + i as i32 * tw, 6, tw - 4, STRIP_H - 6)).collect();
    let px = tabs.last().map_or(8, |r| r.right() + 6);
    (tabs, Rect::new(px, 8, PLUS_W - 8, STRIP_H - 12))
}

/// The close button of a tab.
pub fn close_rect(tab: Rect) -> Rect {
    Rect::new(tab.right() - 26, tab.y + (tab.h - 20) / 2, 20, 20)
}

/// What a point of the strip is over.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StripHit {
    Tab(usize),
    Close(usize),
    Plus,
}

pub fn strip_hit(w: i32, n: usize, x: i32, y: i32) -> Option<StripHit> {
    let (tabs, plus) = strip_layout(w, n);
    if plus.contains(x, y) {
        return Some(StripHit::Plus);
    }
    let i = tabs.iter().position(|r| r.contains(x, y))?;
    Some(if close_rect(tabs[i]).contains(x, y) && tabs[i].w >= 80 { StripHit::Close(i) } else { StripHit::Tab(i) })
}

/// Draw the strip: tab titles (a spinner dot while loading), the active tab
/// joined to the toolbar, close buttons on the active and hovered tabs, "+".
pub fn draw_strip(c: &mut Canvas, t: &Theme, w: i32, tabs: &[Tab], active: usize, hover: Option<StripHit>) {
    c.fill_rect(Rect::new(0, 0, w, STRIP_H), t.surface_hover);
    let (rects, plus) = strip_layout(w, tabs.len());
    for (i, (tab, r)) in tabs.iter().zip(&rects).enumerate() {
        let hovered = matches!(hover, Some(StripHit::Tab(j) | StripHit::Close(j)) if j == i);
        if i == active {
            c.round_rect(Rect::new(r.x, r.y, r.w, r.h + 8), 8, t.bg);
        } else if hovered {
            c.round_rect(*r, 8, color::alpha(t.bg, 150));
        }
        let show_close = (i == active || hovered) && r.w >= 80;
        let text_w = r.w - 20 - if show_close { 26 } else { 0 };
        let mut title: String = tab.title.clone();
        while !title.is_empty() && fonts().measure(&title, ui::FONT_SIZE, Style::Regular) > text_w {
            title.pop();
        }
        if title.len() < tab.title.len() && title.len() > 1 {
            title.pop();
            title.push('…');
        }
        let ty = r.y + (r.h - ui::line_height()) / 2;
        if tab.loading() {
            c.circle(r.x + 10, ty + ui::line_height() / 2, 3, t.accent);
        }
        ui::text(c, r.x + 18, ty, &title, if i == active { t.text } else { t.text2 });
        if show_close {
            let cr = close_rect(*r);
            if hover == Some(StripHit::Close(i)) {
                c.round_rect(cr, 10, color::alpha(t.text, 30));
            }
            let (cx, cy) = (cr.x + cr.w / 2, cr.y + cr.h / 2);
            c.line(cx - 4, cy - 4, cx + 4, cy + 4, t.text2, 1);
            c.line(cx + 4, cy - 4, cx - 4, cy + 4, t.text2, 1);
        }
    }
    if hover == Some(StripHit::Plus) {
        c.round_rect(plus, 6, color::alpha(t.text, 25));
    }
    let (cx, cy) = (plus.x + plus.w / 2, plus.y + plus.h / 2);
    c.fill_rect(Rect::new(cx - 6, cy, 13, 1), t.text2);
    c.fill_rect(Rect::new(cx, cy - 6, 1, 13), t.text2);
}
