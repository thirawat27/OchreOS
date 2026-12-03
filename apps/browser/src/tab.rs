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
use crate::net::{FetchOutcome, Security, resolve};
use crate::pages::{self, HOME};
use crate::search;
use web::select::{self, TextPos};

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
    /// Images that came before the page was shown, and their pixels.
    early_images: Vec<(Resource, engine::Decoded)>,
    early_pixels: u64,
    /// Every resource asked for (kind, key), so those a script adds later
    /// are fetched too.
    known: Vec<(Kind, String)>,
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
    /// Open the find bar.
    pub open_find: bool,
}

/// Zoom levels in percent; 100 % is `ZOOM_DEFAULT`.
const ZOOMS: [u32; 10] = [50, 67, 80, 90, 100, 110, 125, 150, 175, 200];
const ZOOM_DEFAULT: usize = 4;
/// Width of the scroll bars' grab area.
const BAR: i32 = 12;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarDrag {
    /// Vertical: pointer y and scroll when the drag began.
    V(i32, i32),
    H(i32, i32),
}

/// What a right click on the page asked for.
enum PageAction {
    Back,
    Forward,
    Reload,
    Open(String),
    OpenInTab(String),
    Copy,
    SelectAll,
    Find,
    Zoom(i32),
    ZoomReset,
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
    /// Sideways scroll (page pixels), when the page is wider than the view.
    pub scroll_x: i32,
    zoom: usize,
    /// Selected text (anchor, focus), and whether the mouse is still selecting.
    sel: Option<(TextPos, TextPos)>,
    selecting: bool,
    /// Matches of the find bar's text, and the current one.
    finds: Vec<(TextPos, TextPos)>,
    find_cur: usize,
    /// What the find bar looks for (found again after every layout).
    find_needle: String,
    bar_drag: Option<BarDrag>,
    /// Script redirects followed in a row (a loop stops at `MAX_REDIRECTS`).
    redirects: u8,
    /// A page that loaded, to go into the history (url, title).
    pub visited: Option<(String, String)>,
}

/// Script redirects followed one after another at most.
const MAX_REDIRECTS: u8 = 5;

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
            scroll_x: 0,
            zoom: ZOOM_DEFAULT,
            sel: None,
            selecting: false,
            finds: Vec::new(),
            find_cur: 0,
            find_needle: String::new(),
            bar_drag: None,
            redirects: 0,
            visited: None,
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
        if let Some(a) = d.alerts.drain(..).next_back() {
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

    /// Start loading `url` (the user asked); the current page stays until
    /// the new one is ready.
    pub fn navigate(&mut self, pool: &Pool, url: &str, nav: Nav) {
        self.redirects = 0;
        self.start_load(pool, url, nav);
    }

    fn start_load(&mut self, pool: &Pool, url: &str, nav: Nav) {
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
            early_pixels: 0,
            known: Vec::new(),
            total: 1,
            finished: 0,
            shown: false,
        });
        pool.submit(generation, Job::Document(url.to_string()));
    }

    /// Show a page the Browser wrote (history, bookmarks), at once.
    pub fn show_generated(&mut self, pool: &Pool, doc: pages::Doc, nav: Nav) {
        if let Some(l) = self.load.take() {
            pool.cancel(l.generation);
        }
        self.redirects = 0;
        self.status = None;
        self.show(pool, doc, nav, &[]);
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
        if doc.ok && (doc.url.starts_with("http://") || doc.url.starts_with("https://")) {
            self.visited = Some((doc.url.clone(), self.title.clone()));
        }
        self.lay = None;
        self.scroll = 0;
        self.scroll_x = 0;
        self.sel = None;
        self.finds.clear();
        self.find_needle.clear();
        self.hover_link = None;
        self.alert = None;
        // A page that navigates while loading (a redirect by script) goes on.
        if let Some(next) = self.after_scripts()
            && next != self.url
        {
            if self.redirects >= MAX_REDIRECTS {
                rt::println!("browser: too many script redirects, stopped at {}", self.url);
                return;
            }
            self.redirects += 1;
            rt::println!("browser: script navigates to {}", next);
            self.start_load(pool, &next, Nav::Replace);
        }
    }

    /// A result of this tab's load (the caller matched its generation).
    pub fn accept(&mut self, pool: &Pool, d: Done) {
        let Some(mut l) = self.load.take() else { return };
        match d {
            Done::Document(FetchOutcome::Download { url, saved }, _) => {
                // Not a page: the current one stays.
                self.status = Some(match saved {
                    Ok((path, n)) => {
                        rt::println!("browser: downloaded {} ({} bytes)", path, n);
                        let name = path.rsplit('/').next().unwrap_or(&path);
                        let _ = rt::win::notify(&tr("Download complete"), name, "files /home/Downloads");
                        format!("{} {}", tr("Downloaded"), path)
                    }
                    Err(e) => {
                        rt::println!("browser: download of {} failed: {}", url, abi::err::name(e));
                        format!("{}: {}", tr("Download failed"), abi::err::name(e))
                    }
                });
                return;
            }
            Done::Document(outcome, resources) => {
                l.finished += 1;
                for r in resources {
                    match r.kind {
                        Kind::Image => l.images_due += 1,
                        _ => l.texts_due += 1,
                    }
                    l.total += 1;
                    l.known.push((r.kind, r.key.clone()));
                    pool.submit(l.generation, Job::Resource(r));
                }
                l.doc = Some(pages::from_outcome(outcome));
            }
            Done::Text(r, got) => {
                l.texts_due = l.texts_due.saturating_sub(1);
                l.finished += 1;
                match got {
                    // A style sheet a script added: the page is styled again.
                    Ok(t) if l.shown && r.kind == Kind::Sheet => {
                        self.page.add_sheet(&r.url, &t);
                        self.lay = None;
                    }
                    Ok(t) => l.texts.push((r.url, t)),
                    Err(_) => {}
                }
            }
            Done::Image(r, got) => {
                l.images_due = l.images_due.saturating_sub(1);
                l.finished += 1;
                match got {
                    Ok(d) if l.shown => {
                        if self.page.add_image(&r.key, &r.url, d) {
                            self.lay = None;
                        }
                    }
                    Ok(d) => {
                        // Held until the page shows: within the page's image memory.
                        let need = u64::from(d.pw) * u64::from(d.ph);
                        if l.early_pixels + need > engine::PAGE_PIXELS {
                            rt::println!("browser: image {} skipped: page image memory used up", engine::shown_name(&r.url));
                        } else {
                            l.early_pixels += need;
                            l.early_images.push((r, d));
                        }
                    }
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
                // The page's script went somewhere else: that load goes on,
                // this one's images are not wanted.
                pool.cancel(l.generation);
                return;
            }
            for (r, d) in core::mem::take(&mut l.early_images) {
                self.page.add_image(&r.key, &r.url, d);
            }
            // Images and style sheets the page's scripts added.
            for r in engine::late_resources(&self.page, &l.known) {
                match r.kind {
                    Kind::Image => l.images_due += 1,
                    _ => l.texts_due += 1,
                }
                l.total += 1;
                l.known.push((r.kind, r.key.clone()));
                pool.submit(l.generation, Job::Resource(r));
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

    /// The zoom factor.
    pub fn zoom(&self) -> f32 {
        ZOOMS[self.zoom] as f32 / 100.0
    }

    /// The zoom in percent.
    pub fn zoom_percent(&self) -> u32 {
        ZOOMS[self.zoom]
    }

    /// One zoom step in (`+1`) or out (`-1`).
    pub fn zoom_by(&mut self, step: i32) {
        self.zoom = (self.zoom as i32 + step).clamp(0, ZOOMS.len() as i32 - 1) as usize;
        rt::println!("browser: zoom {}%", self.zoom_percent());
    }

    pub fn zoom_reset(&mut self) {
        self.zoom = ZOOM_DEFAULT;
        rt::println!("browser: zoom {}%", self.zoom_percent());
    }

    /// Page width for a view `view_w` screen pixels wide.
    fn css_width(&self, view_w: i32) -> i32 {
        ((view_w - BAR) as f32 / self.zoom()) as i32
    }

    /// Lay the page out for a view `view_w` wide, if it changed.
    /// A new layout keeps the reading position (as a fraction of the page
    /// when its width changed, e.g. by zooming), drops the selection (its
    /// positions belong to the old layout) and finds the find bar's text again.
    pub fn ensure_layout(&mut self, view_w: i32) {
        let width = self.css_width(view_w);
        if self.lay.is_none() || self.lay_w != width {
            let frac = self.lay.as_ref().filter(|_| self.lay_w != width).map(|l| self.scroll as f32 / l.layout.height().max(1) as f32);
            let lay = engine::lay_out(&mut self.page, width);
            if let Some(f) = frac {
                self.scroll = (f * lay.layout.height() as f32) as i32;
            }
            if !self.find_needle.is_empty() {
                self.finds = select::find_all(&lay.items, &self.find_needle);
                self.find_cur = self.find_cur.min(self.finds.len().saturating_sub(1));
            }
            self.lay = Some(lay);
            self.lay_w = width;
            self.sel = None;
            self.selecting = false;
        }
    }

    /// Page coordinates of a window point over the view.
    fn to_page(&self, view: Rect, x: i32, y: i32) -> (i32, i32) {
        let z = self.zoom();
        (((x - view.x) as f32 / z) as i32 + self.scroll_x, ((y - view.y) as f32 / z) as i32 + self.scroll)
    }

    /// Largest scroll down and sideways (page pixels).
    fn max_scroll(&self, view: Rect) -> (i32, i32) {
        let z = self.zoom();
        let Some(lay) = self.lay.as_ref() else { return (0, 0) };
        let (vw, vh) = (((view.w - BAR) as f32 / z) as i32, (view.h as f32 / z) as i32);
        ((lay.layout.height() - vh).max(0), (lay.width - vw).max(0))
    }

    fn clamp_scroll(&mut self, view: Rect) {
        let (my, mx) = self.max_scroll(view);
        self.scroll = self.scroll.clamp(0, my);
        self.scroll_x = self.scroll_x.clamp(0, mx);
    }

    /// The scroll bars' thumbs (window coordinates), if the page needs them.
    fn bars(&self, view: Rect) -> (Option<Rect>, Option<Rect>) {
        let (my, mx) = self.max_scroll(view);
        let z = self.zoom();
        let Some(lay) = self.lay.as_ref() else { return (None, None) };
        let v = (my > 0).then(|| {
            let total = (lay.layout.height() as f32 * z) as i32;
            let th = (view.h * view.h / total.max(1)).clamp(30, view.h);
            let ty = view.y + (view.h - th) * self.scroll / my.max(1);
            Rect::new(view.right() - BAR, ty, BAR, th)
        });
        let h = (mx > 0).then(|| {
            let total = (lay.width as f32 * z) as i32;
            let tw = (view.w * view.w / total.max(1)).clamp(30, view.w);
            let tx = view.x + (view.w - BAR - tw) * self.scroll_x / mx.max(1);
            Rect::new(tx, view.bottom() - BAR, tw, BAR)
        });
        (v, h)
    }

    /// Select everything on the page.
    pub fn select_all(&mut self) {
        let Some(lay) = self.lay.as_ref() else { return };
        let texts: Vec<(usize, usize)> = lay
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| if let web::DisplayItem::Text { text, .. } = it { Some((i, text.len())) } else { None })
            .collect();
        if let (Some(&(a, _)), Some(&(b, len))) = (texts.first(), texts.last()) {
            self.sel = Some((TextPos { item: a, byte: 0 }, TextPos { item: b, byte: len }));
        }
    }

    /// The selected text, if any.
    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.sel?;
        let s = select::selected_text(&self.lay.as_ref()?.items, a, b);
        (!s.is_empty()).then_some(s)
    }

    /// Copy the selection to the clipboard.
    pub fn copy(&self) {
        if let Some(s) = self.selected_text() {
            rt::win::clip_set(&s);
        }
    }

    /// Find `needle` on the page; returns how many matches. The first is current.
    pub fn find(&mut self, needle: &str, view: Rect) -> usize {
        self.ensure_layout(view.w);
        self.find_needle = needle.to_string();
        self.finds = self.lay.as_ref().map(|l| select::find_all(&l.items, needle)).unwrap_or_default();
        self.find_cur = 0;
        rt::println!("browser: find {:?}: {}", needle, self.finds.len());
        self.show_find(view);
        self.finds.len()
    }

    /// Move to the next (`+1`) or previous (`-1`) match.
    pub fn find_step(&mut self, step: i32, view: Rect) {
        let n = self.finds.len() as i32;
        if n > 0 {
            self.find_cur = (self.find_cur as i32 + step).rem_euclid(n) as usize;
            self.show_find(view);
        }
    }

    pub fn clear_find(&mut self) {
        self.finds.clear();
        self.find_needle.clear();
    }

    /// "2 of 5", or "No results".
    pub fn find_status(&self) -> String {
        if self.finds.is_empty() { tr("No results") } else { format!("{} / {}", self.find_cur + 1, self.finds.len()) }
    }

    /// Scroll so the current match is in view.
    fn show_find(&mut self, view: Rect) {
        let Some(&(a, b)) = self.finds.get(self.find_cur) else { return };
        let Some(lay) = self.lay.as_ref() else { return };
        let r = select::selection_rects(&lay.items, a, b, &mut engine::Measure { images: &self.page.images });
        if let Some(r) = r.first() {
            let vh = (view.h as f32 / self.zoom()) as i32;
            if r.y < self.scroll || r.y + r.h > self.scroll + vh {
                self.scroll = r.y - vh / 3;
            }
            self.clamp_scroll(view);
        }
    }

    /// Is a page point over a text run?
    fn over_text(&self, px: i32, py: i32) -> bool {
        self.lay.as_ref().is_some_and(|l| {
            l.items.iter().any(|it| matches!(it, web::DisplayItem::Text { x, y, w, h, .. } if px >= *x && px < x + w && py >= *y && py < y + h))
        })
    }

    /// The pointer and keys over the page (`view` in window coordinates).
    /// `keys` is false while the address bar has the keyboard.
    pub fn page_event(&mut self, e: &Event, view: Rect, keys: bool, pool: &Pool) -> Outcome {
        let mut out = Outcome::default();
        self.ensure_layout(view.w);
        let (px, py) = self.to_page(view, e.x, e.y);
        // The scroll bars take the pointer first.
        let (vbar, hbar) = self.bars(view);
        match e.kind {
            ev::MOUSE_DOWN if e.code == abi::button::LEFT && e.x >= view.right() - BAR && view.contains(e.x, e.y) && vbar.is_some() => {
                let t = vbar.unwrap();
                if t.contains(e.x, e.y) {
                    self.bar_drag = Some(BarDrag::V(e.y, self.scroll));
                } else {
                    let page = (view.h as f32 / self.zoom()) as i32 - 40;
                    self.scroll += if e.y < t.y { -page } else { page };
                    self.clamp_scroll(view);
                }
                return out;
            }
            ev::MOUSE_DOWN if e.code == abi::button::LEFT && hbar.is_some_and(|t| t.contains(e.x, e.y)) => {
                self.bar_drag = Some(BarDrag::H(e.x, self.scroll_x));
                return out;
            }
            ev::MOUSE_MOVE if self.bar_drag.is_some() => {
                let (my, mx) = self.max_scroll(view);
                match self.bar_drag.unwrap() {
                    BarDrag::V(y0, s0) => {
                        let room = (view.h - vbar.map_or(30, |t| t.h)).max(1);
                        self.scroll = s0 + (e.y - y0) * my / room;
                    }
                    BarDrag::H(x0, s0) => {
                        let room = (view.w - BAR - hbar.map_or(30, |t| t.w)).max(1);
                        self.scroll_x = s0 + (e.x - x0) * mx / room;
                    }
                }
                self.clamp_scroll(view);
                return out;
            }
            ev::MOUSE_UP if self.bar_drag.is_some() => {
                self.bar_drag = None;
                return out;
            }
            _ => {}
        }
        // A click goes to the page's scripts first; a link is followed unless
        // a handler called preventDefault().
        let mut prevented = false;
        let left_down = e.kind == ev::MOUSE_DOWN && e.code == abi::button::LEFT;
        if left_down
            && view.contains(e.x, e.y)
            && let Some(lay) = self.lay.as_ref()
            && let Some(n) = web::node_at(&lay.boxes, px, py)
        {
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
        self.ensure_layout(view.w);
        // What the pointer is over, worked out before the tab changes.
        let in_view = view.contains(e.x, e.y);
        let (link, hit, word, over_text) = {
            let lay = self.lay.as_ref().unwrap();
            let link = lay
                .layout
                .link_at(px, py)
                .filter(|h| in_view && !h.trim_start().to_ascii_lowercase().starts_with("javascript:"))
                .map(|h| search::unwrap_redirect(h).unwrap_or_else(|| resolve(&self.page.base, h)));
            let mut m = engine::Measure { images: &self.page.images };
            let hit = select::text_at(&lay.items, px, py, &mut m);
            let word = hit.filter(|_| ui::click_count(e) == 2).map(|p| {
                let mut bounds = |t: &str, b: usize| text::wordbreak::word_at_caret(t, b, ui::dict());
                select::word_at(&lay.items, p, &mut bounds)
            });
            (link, hit, word, in_view && self.over_text(px, py))
        };
        let ctrl = e.mods & mods::CTRL != 0;
        // A right click's choice, carried out once the layout is no longer borrowed.
        let mut menu_choice: Option<PageAction> = None;
        let mut new_sel = self.sel;
        match e.kind {
            ev::WHEEL if view.contains(e.x, e.y) && ctrl => self.zoom_by(if (e.code as i32) < 0 { 1 } else { -1 }),
            ev::WHEEL if view.contains(e.x, e.y) && e.mods & mods::SHIFT != 0 => self.scroll_x += e.code as i32 * 60,
            ev::WHEEL if view.contains(e.x, e.y) => self.scroll += e.code as i32 * 60,
            ev::HWHEEL if view.contains(e.x, e.y) => self.scroll_x += e.code as i32 * 60,
            ev::MOUSE_MOVE => {
                if self.selecting
                    && let (Some((a, _)), Some(p)) = (self.sel, hit)
                {
                    new_sel = Some((a, p));
                }
                self.hover_link = link.clone();
                if self.hover_link.is_some() && !self.selecting {
                    ui::want_cursor(abi::cursor::HAND);
                } else if self.selecting || over_text {
                    ui::want_cursor(abi::cursor::TEXT);
                }
            }
            ev::MOUSE_UP => {
                self.selecting = false;
                if self.sel.is_some_and(|(a, b)| a == b) {
                    new_sel = None;
                }
            }
            ev::MOUSE_DOWN if left_down && !prevented && out.go.is_none() && in_view => {
                if let Some(l) = link {
                    // Ctrl+click opens the link in a new tab, as a middle click does.
                    if ctrl {
                        out.new_tab = Some(l);
                    } else {
                        out.go = Some((l, Nav::Push));
                    }
                } else if let Some(p) = hit.filter(|_| over_text || ui::click_count(e) == 1) {
                    new_sel = match ui::click_count(e) {
                        2 => word,
                        3 => Some((TextPos { item: p.item, byte: 0 }, TextPos { item: p.item, byte: usize::MAX })),
                        _ => {
                            self.selecting = true;
                            Some((p, p))
                        }
                    };
                } else {
                    new_sel = None;
                }
            }
            ev::MOUSE_DOWN if e.code == abi::button::MIDDLE => out.new_tab = link,
            ev::MOUSE_DOWN if e.code == abi::button::RIGHT && view.contains(e.x, e.y) => {
                menu_choice = page_menu(e, link, self.selected_text().is_some());
            }
            ev::KEY_DOWN if keys && ctrl => match e.code {
                c if c == key::letter(b'c') => self.copy(),
                c if c == key::letter(b'a') => menu_choice = Some(PageAction::SelectAll),
                _ => {}
            },
            ev::KEY_DOWN if keys => {
                let page = (view.h as f32 / self.zoom()) as i32 - 40;
                match e.code {
                    key::DOWN => self.scroll += 40,
                    key::UP => self.scroll -= 40,
                    key::RIGHT if e.mods & mods::ALT == 0 => self.scroll_x += 40,
                    key::LEFT if e.mods & mods::ALT == 0 => self.scroll_x -= 40,
                    key::PAGEDOWN | key::SPACE => self.scroll += page,
                    key::PAGEUP => self.scroll -= page,
                    key::HOME => self.scroll = 0,
                    key::END => self.scroll = i32::MAX / 2,
                    key::BACKSPACE => out.go = self.back.last().map(|u| (u.clone(), Nav::Back)),
                    key::ESCAPE => self.stop(pool),
                    _ => {}
                }
            }
            _ => {}
        }
        // A triple click's line: up to the end of its run.
        self.sel = new_sel.map(|(a, mut b)| {
            if let Some(web::DisplayItem::Text { text, .. }) = self.lay.as_ref().and_then(|l| l.items.get(b.item)) {
                b.byte = b.byte.min(text.len());
            }
            (a, b)
        });
        match menu_choice {
            Some(PageAction::Back) => out.go = self.back.last().map(|u| (u.clone(), Nav::Back)).or(out.go),
            Some(PageAction::Forward) => out.go = self.fwd.last().map(|u| (u.clone(), Nav::Forward)).or(out.go),
            Some(PageAction::Reload) => {
                rt::net::tls_reload_trust();
                out.go = Some((self.url.clone(), Nav::Replace));
            }
            Some(PageAction::Open(l)) => out.go = Some((l, Nav::Push)),
            Some(PageAction::OpenInTab(l)) => out.new_tab = Some(l),
            Some(PageAction::Copy) => self.copy(),
            Some(PageAction::SelectAll) => self.select_all(),
            Some(PageAction::Find) => out.open_find = true,
            Some(PageAction::Zoom(step)) => self.zoom_by(step),
            Some(PageAction::ZoomReset) => self.zoom_reset(),
            None => {}
        }
        self.ensure_layout(view.w);
        self.clamp_scroll(view);
        out
    }

    /// Paint the page into `view` (window coordinates), with the selection,
    /// the find bar's matches and the scroll bars.
    pub fn paint(&mut self, c: &mut Canvas, t: &Theme, view: Rect) {
        self.ensure_layout(view.w);
        self.clamp_scroll(view);
        let z = self.zoom();
        let lay = self.lay.as_ref().unwrap();
        c.fill_rect(view, lay.canvas);
        let old = c.clip();
        c.set_clip(view.intersect(&old));
        let (ox, oy) = (view.x - (self.scroll_x as f32 * z) as i32, view.y - (self.scroll as f32 * z) as i32);
        engine::paint(c, lay, &self.page.images, ox, oy, z, self.hover_link.as_deref());
        let mut m = engine::Measure { images: &self.page.images };
        let scaled = |r: &web::Rect| {
            Rect::new(ox + (r.x as f32 * z) as i32, oy + (r.y as f32 * z) as i32, (r.w as f32 * z + 0.99) as i32, (r.h as f32 * z + 0.99) as i32)
        };
        for (i, &(a, b)) in self.finds.iter().enumerate() {
            let col = if i == self.find_cur { color::alpha(color::rgb(255, 150, 30), 150) } else { color::alpha(color::rgb(255, 220, 40), 120) };
            for r in select::selection_rects(&lay.items, a, b, &mut m) {
                c.fill_rect(scaled(&r), col);
            }
        }
        if let Some((a, b)) = self.sel {
            for r in select::selection_rects(&lay.items, a, b, &mut m) {
                c.fill_rect(scaled(&r), color::alpha(t.accent, 90));
            }
        }
        c.set_clip(old);
        let (vbar, hbar) = self.bars(view);
        for (bar, vertical) in [(vbar, true), (hbar, false)] {
            if let Some(r) = bar {
                let dragging = self.bar_drag.is_some_and(|d| matches!(d, BarDrag::V(..)) == vertical);
                let a = if dragging { 150 } else { 90 };
                let thumb = if vertical { Rect::new(r.x + 3, r.y + 2, r.w - 6, r.h - 4) } else { Rect::new(r.x + 2, r.y + 3, r.w - 4, r.h - 6) };
                c.round_rect(thumb, 3, color::alpha(t.text, a));
            }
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
/// address over a link; else Copy (with a selection), Back, Forward,
/// Reload, Select all, Find in page and the zoom.
fn page_menu(e: &Event, link: Option<String>, has_selection: bool) -> Option<PageAction> {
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
    let mut acts: Vec<Option<PageAction>> = Vec::new();
    let mut items: Vec<String> = Vec::new();
    if has_selection {
        acts.extend([Some(PageAction::Copy), None]);
        items.extend([format!("{}\tCtrl+C", tr("Copy")), String::from("-")]);
    }
    acts.extend([
        Some(PageAction::Back),
        Some(PageAction::Forward),
        Some(PageAction::Reload),
        None,
        Some(PageAction::SelectAll),
        Some(PageAction::Find),
        None,
        Some(PageAction::Zoom(1)),
        Some(PageAction::Zoom(-1)),
        Some(PageAction::ZoomReset),
    ]);
    items.extend([
        format!("{}\tAlt+Left", tr("Back")),
        format!("{}\tAlt+Right", tr("Forward")),
        format!("{}\tF5", tr("Reload")),
        String::from("-"),
        format!("{}\tCtrl+A", tr("Select all")),
        format!("{}\tCtrl+F", tr("Find in page…")),
        String::from("-"),
        format!("{}\tCtrl+=", tr("Zoom in")),
        format!("{}\tCtrl+−", tr("Zoom out")),
        format!("{}\tCtrl+0", tr("Reset zoom")),
    ]);
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    let i = ui::popup_menu(e, &refs)?;
    acts.into_iter().nth(i).flatten()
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
