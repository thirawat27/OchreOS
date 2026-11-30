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
use ui::{Button, Icon, Style, TextBox, Window, fonts, tr};

mod engine;
mod findbar;
mod loader;
mod net;
mod pages;
mod search;
mod store;
mod suggest;
mod tab;

use loader::Pool;
use net::Security;
use pages::HOME;
use tab::{Nav, StripHit, Tab};

rt::entry!(main);

/// The toolbar sits under the tab strip.
const TOOLBAR_Y: i32 = tab::STRIP_H;
const TOOLBAR_H: i32 = 56;
/// Everything above the page.
const CHROME_H: i32 = TOOLBAR_Y + TOOLBAR_H;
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

/// Window timers: the pages' JavaScript timers, and collecting what the
/// loader threads finished (only while a page loads).
const JS_TIMER: u32 = 7;
const LOAD_TIMER: u32 = 8;

/// Height of the bookmarks bar (shown on the new-tab page).
const BMBAR_H: i32 = 34;

/// Open `url` in `tab`: the history and bookmarks pages (and their remove
/// and clear links) are written here; anything else is loaded.
fn open(tab: &mut Tab, pool: &Pool, store: &mut store::Store, url: &str, nav: Nav) {
    let (page, query) = url.split_once('?').unwrap_or((url, ""));
    if page != pages::HISTORY_URL && page != pages::BOOKMARKS_URL {
        tab.navigate(pool, url, nav);
        return;
    }
    let removed = query.strip_prefix("remove=").map(search::decode);
    if page == pages::HISTORY_URL {
        if query == "clear" {
            store.history.clear();
            store.save_history();
        } else if let Some(u) = &removed {
            store.history.remove(u);
            store.save_history();
        }
    } else if let Some(u) = &removed {
        store.bookmarks.remove(u);
        store.save_bookmarks();
    }
    // An action reloads the list in place.
    let nav = if query.is_empty() { nav } else { Nav::Replace };
    let doc = if page == pages::HISTORY_URL { pages::history(&store.history) } else { pages::bookmarks(&store.bookmarks) };
    tab.show_generated(pool, doc, nav);
}

/// A new tab opening `url` (the start page for `HOME`).
fn new_tab(pool: &Pool, store: &mut store::Store, url: &str, viewport: (i32, i32), count_after: usize) -> Tab {
    let mut t = Tab::new();
    t.viewport = viewport;
    open(&mut t, pool, store, url, Nav::Replace);
    rt::println!("browser: tab opened {}", count_after);
    t
}

/// The chips of the bookmarks bar: (rect, index), as many as fit.
fn bookmark_chips(w: i32, y: i32, b: &browserdata::Bookmarks) -> Vec<(Rect, usize)> {
    let mut x = 10;
    let mut out = Vec::new();
    for (i, m) in b.items.iter().enumerate() {
        let label = if m.title.trim().is_empty() { m.url.as_str() } else { m.title.as_str() };
        let cw = (fonts().measure(label, ui::FONT_SIZE, Style::Regular) + 20).min(180);
        if x + cw > w - 10 {
            break;
        }
        out.push((Rect::new(x, y + 4, cw, BMBAR_H - 8), i));
        x += cw + 4;
    }
    out
}

/// A five-pointed star centred at (cx, cy), filled or as an outline.
fn draw_star(c: &mut gfx::Canvas, cx: i32, cy: i32, r: i32, filled: bool, col: gfx::Px) {
    let pts: Vec<(f32, f32)> = (0..10)
        .map(|i| {
            let rad = if i % 2 == 0 { r as f32 } else { r as f32 * 0.45 };
            let a = -core::f32::consts::FRAC_PI_2 + i as f32 * core::f32::consts::PI / 5.0;
            (cx as f32 + rad * libm_cos(a), cy as f32 + rad * libm_sin(a))
        })
        .collect();
    if filled {
        for y in cy - r..=cy + r {
            for x in cx - r..=cx + r {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let mut inside = false;
                let mut j = pts.len() - 1;
                for i in 0..pts.len() {
                    let (a, b) = (pts[i], pts[j]);
                    if (a.1 > py) != (b.1 > py) && px < (b.0 - a.0) * (py - a.1) / (b.1 - a.1) + a.0 {
                        inside = !inside;
                    }
                    j = i;
                }
                if inside {
                    c.set(x, y, col);
                }
            }
        }
    }
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        c.line(a.0 as i32, a.1 as i32, b.0 as i32, b.1 as i32, col, 1);
    }
}

// Sine and cosine for the star (no floating-point library in no_std).
fn libm_sin(x: f32) -> f32 {
    // Range-reduce to [-pi, pi], then a 7th-order Taylor series.
    let pi = core::f32::consts::PI;
    let mut x = x % (2.0 * pi);
    if x > pi {
        x -= 2.0 * pi;
    } else if x < -pi {
        x += 2.0 * pi;
    }
    let x2 = x * x;
    x * (1.0 - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0))))
}

fn libm_cos(x: f32) -> f32 {
    libm_sin(x + core::f32::consts::FRAC_PI_2)
}

fn main() -> i32 {
    let mut win = Window::resizable(&tr("Browser"), 1000, 680);
    let pool = Pool::new();
    let mut store = store::Store::load();
    let start = rt::args().first().cloned().unwrap_or_else(|| HOME.to_string());
    let mut tabs: Vec<Tab> = alloc::vec![Tab::new()];
    let mut active = 0usize;
    open(&mut tabs[0], &pool, &mut store, &start, Nav::Replace);
    let y = TOOLBAR_Y + 12;
    let mut b_back = Button::new(10, y, 36, 32, "").subtle().with_icon(Icon::Back).with_tooltip(&tr("Back"));
    let mut b_fwd = Button::new(48, y, 36, 32, "").subtle().with_icon(Icon::Forward).with_tooltip(&tr("Forward"));
    let mut b_reload = Button::new(86, y, 36, 32, "").subtle().with_icon(Icon::Refresh).with_tooltip(&tr("Reload"));
    let mut b_home = Button::new(124, y, 36, 32, "").subtle().with_icon(Icon::Logo).with_tooltip(&tr("Home"));
    let mut addr = TextBox::new(ADDR_X, TOOLBAR_Y + 11, 600, 34).with_placeholder(&tr("Search or enter address"));
    // The address bar follows the active tab's address unless the user is typing.
    let mut shown_addr = (usize::MAX, String::new());
    let mut strip_hover: Option<StripHit> = None;
    let mut find = findbar::FindBar::new();
    let mut suggestions = suggest::Suggest::new();
    let (mut load_timer_on, mut js_timer_on) = (false, false);
    let mut last_title = String::new();

    ui::App::run(&mut win, |win, e: &Event| {
        let (w, h) = (win.width, win.height);
        // The bookmarks bar shows on the new-tab page (when there are bookmarks).
        let bm_bar = tabs[active].url == HOME && !store.bookmarks.items.is_empty();
        let top = CHROME_H + if bm_bar { BMBAR_H } else { 0 };
        let view = Rect::new(0, top, w, h - top - STATUS_H);
        for t in tabs.iter_mut() {
            t.viewport = (view.w, view.h);
        }
        // What the loader threads finished goes to the tab that asked.
        for (generation, d) in pool.take_done() {
            if let Some(t) = tabs.iter_mut().find(|t| t.generation() == Some(generation)) {
                t.accept(&pool, d);
            }
        }
        let mut go: Option<(String, Nav)> = None;
        let mut opened: Vec<String> = Vec::new();
        let mut open_blank = false;
        let mut close: Option<usize> = None;
        let mut switch_to: Option<usize> = None;
        let mut toggle_bm = false;
        // Every tab's JavaScript timers.
        if e.kind == ev::TIMER && e.code == JS_TIMER {
            for (i, t) in tabs.iter_mut().enumerate() {
                if let Some(u) = t.tick_scripts() {
                    if i == active {
                        go = Some((u, Nav::Push));
                    } else {
                        open(t, &pool, &mut store, &u, Nav::Push);
                    }
                }
            }
        }
        // The tab strip.
        match e.kind {
            ev::MOUSE_MOVE => strip_hover = if e.y < tab::STRIP_H { tab::strip_hit(w, tabs.len(), e.x, e.y) } else { None },
            ev::MOUSE_LEAVE => strip_hover = None,
            ev::MOUSE_DOWN if e.y < tab::STRIP_H => match (tab::strip_hit(w, tabs.len(), e.x, e.y), e.code) {
                (Some(StripHit::Tab(i)), abi::button::LEFT) => switch_to = Some(i),
                (Some(StripHit::Close(i)), abi::button::LEFT) => close = Some(i),
                (Some(StripHit::Tab(i) | StripHit::Close(i)), abi::button::MIDDLE) => close = Some(i),
                (Some(StripHit::Plus), abi::button::LEFT) => open_blank = true,
                _ => {}
            },
            _ => {}
        }
        // The find bar takes its events first.
        let find_took = find.event(e, view, &mut tabs[active]);
        // Tab, find and zoom keys.
        if e.kind == ev::KEY_DOWN && e.mods & mods::CTRL != 0 {
            let n = tabs.len();
            match e.code {
                c if c == key::letter(b'h') => go = Some((pages::HISTORY_URL.to_string(), Nav::Push)),
                c if c == key::letter(b'o') && e.mods & mods::SHIFT != 0 => go = Some((pages::BOOKMARKS_URL.to_string(), Nav::Push)),
                c if c == key::letter(b'd') => toggle_bm = true,
                c if c == key::letter(b'f') => {
                    addr.focused = false;
                    find.show(&mut tabs[active], view);
                }
                key::EQUAL | key::KP_PLUS => tabs[active].zoom_by(1),
                key::MINUS | key::KP_MINUS => tabs[active].zoom_by(-1),
                key::N0 => tabs[active].zoom_reset(),
                c if c == key::letter(b't') => open_blank = true,
                c if c == key::letter(b'w') => close = Some(active),
                key::TAB if e.mods & mods::SHIFT != 0 => switch_to = Some((active + n - 1) % n),
                key::TAB => switch_to = Some((active + 1) % n),
                c if (key::N1..key::N1 + 8).contains(&c) => switch_to = Some((c - key::N1) as usize),
                c if c == key::N1 + 8 => switch_to = Some(n - 1),
                _ => {}
            }
        }
        // Toolbar.
        let tab = &mut tabs[active];
        let badge_w = security_badge_width(tab.sec);
        addr.rect.x = ADDR_X + badge_w;
        addr.rect.w = w - addr.rect.x - 14 - 38;
        let star = Rect::new(addr.rect.right() + 4, addr.rect.y + 1, 32, 32);
        if e.kind == ev::MOUSE_DOWN && e.code == abi::button::LEFT && star.contains(e.x, e.y) {
            toggle_bm = true;
        }
        // The bookmarks bar: a click opens the page (a middle click, in a new tab).
        if bm_bar
            && e.kind == ev::MOUSE_DOWN
            && let Some(&(_, i)) = bookmark_chips(w, CHROME_H, &store.bookmarks).iter().find(|(r, _)| r.contains(e.x, e.y))
        {
            let u = store.bookmarks.items[i].url.clone();
            if e.code == abi::button::MIDDLE {
                opened.push(u);
            } else {
                go = Some((u, Nav::Push));
            }
        }
        if (b_back.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::LEFT))
            && let Some(u) = tab.back.last()
        {
            go = Some((u.clone(), Nav::Back));
        }
        if (b_fwd.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::RIGHT))
            && let Some(u) = tab.fwd.last()
        {
            go = Some((u.clone(), Nav::Forward));
        }
        if b_reload.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::f(5)) {
            if tab.loading() {
                tab.stop(&pool);
            } else {
                // Re-read /home/certs, so a certificate copied there just now takes effect.
                rt::net::tls_reload_trust();
                go = Some((tab.url.clone(), Nav::Replace));
            }
        }
        if b_home.event(e) {
            go = Some((HOME.to_string(), Nav::Push));
        }
        if e.kind == ev::KEY_DOWN && e.mods & mods::CTRL != 0 && e.code == key::letter(b'l') {
            addr.focused = true;
            addr.buf.select_all();
        }
        // Suggestions under the address bar take their keys and clicks first.
        let (sug_took, sug_go) = if addr.focused { suggestions.event(e, addr.rect) } else { (false, None) };
        if let Some(u) = sug_go {
            go = Some((u, Nav::Push));
            addr.focused = false;
        }
        if e.kind == ev::MOUSE_DOWN && !sug_took {
            addr.focused = addr.rect.contains(e.x, e.y);
        }
        if !sug_took {
            addr.event(e);
        }
        if addr.submitted(e) {
            let t = addr.text().trim().to_string();
            if !t.is_empty() {
                go = Some((t, Nav::Push));
            }
            addr.focused = false;
        }
        if addr.focused {
            suggestions.update(addr.text(), &store);
        } else {
            suggestions.clear();
        }
        // The page.
        let out = if find_took || sug_took { crate::tab::Outcome::default() } else { tab.page_event(e, view, !addr.focused && !find.typing(), &pool) };
        if go.is_none() {
            go = out.go;
        }
        opened.extend(out.new_tab);
        if out.open_find {
            find.show(tab, view);
        }
        if toggle_bm && (tab.url.starts_with("http://") || tab.url.starts_with("https://")) {
            let now = rt::time::now_ms() / 1000;
            if store.bookmarks.toggle(&tab.url, &tab.title, now) {
                rt::println!("browser: bookmarked {}", tab.url);
            } else {
                rt::println!("browser: bookmark removed {}", tab.url);
            }
            store.save_bookmarks();
        }
        if let Some((u, nav)) = go {
            addr.focused = false;
            open(tab, &pool, &mut store, &u, nav);
        }
        // Tabs opened, closed or switched to.
        for u in opened {
            let t = new_tab(&pool, &mut store, &u, (view.w, view.h), tabs.len() + 1);
            tabs.insert(active + 1, t);
        }
        if open_blank {
            tabs.push(new_tab(&pool, &mut store, HOME, (view.w, view.h), tabs.len() + 1));
            active = tabs.len() - 1;
            addr.set_text("");
            addr.focused = true;
            shown_addr.0 = usize::MAX;
        }
        if let Some(i) = close.filter(|&i| i < tabs.len()) {
            let t = tabs.remove(i);
            if let Some(g) = t.generation() {
                pool.cancel(g);
            }
            rt::println!("browser: tab closed {}", tabs.len());
            if tabs.is_empty() {
                tabs.push(new_tab(&pool, &mut store, HOME, (view.w, view.h), 1));
            }
            if i < active || active >= tabs.len() {
                active = active.saturating_sub(1).min(tabs.len() - 1);
            }
            addr.focused = false;
            shown_addr.0 = usize::MAX;
        }
        if let Some(i) = switch_to.filter(|&i| i < tabs.len()) {
            if find.open {
                find.hide(&mut tabs[active]);
            }
            active = i;
            addr.focused = false;
            shown_addr.0 = usize::MAX;
        }
        let tab = &mut tabs[active];
        if !addr.focused && (shown_addr.0 != active || shown_addr.1 != tab.address()) {
            addr.set_text(tab.address());
            shown_addr = (active, tab.address().to_string());
        }
        // Pages that loaded go into the history.
        let mut visited = false;
        for t in tabs.iter_mut() {
            if let Some((u, title)) = t.visited.take() {
                store.history.record(&u, &title, rt::time::now_ms() / 1000);
                visited = true;
            }
        }
        if visited {
            store.save_history();
        }
        // Timers run only while needed.
        let loading = tabs.iter().any(|t| t.loading());
        if loading != load_timer_on {
            rt::win::timer_set(LOAD_TIMER, if loading { 30 } else { 0 });
            load_timer_on = loading;
        }
        let js = tabs.iter().any(|t| t.wants_js_timer());
        if js != js_timer_on {
            rt::win::timer_set(JS_TIMER, if js { 20 } else { 0 });
            js_timer_on = js;
        }
        let tab = &mut tabs[active];
        let title = if tab.loading() { format!("{} — {}", tr("Loading…"), tr("Browser")) } else { format!("{} — {}", tab.title, tr("Browser")) };
        if title != last_title {
            win.set_title(&title);
            last_title = title;
        }

        // ---- paint ----
        let t = win.theme;
        let mut c = win.canvas();
        tabs[active].paint(&mut c, &t, view);
        find.draw(&mut c, &t, view, &tabs[active]);
        tab::draw_strip(&mut c, &t, w, &tabs, active, strip_hover);
        let tab = &tabs[active];
        // toolbar
        c.fill_rect(Rect::new(0, TOOLBAR_Y, w, TOOLBAR_H), t.bg);
        c.hline(0, CHROME_H - 1, w, t.border);
        b_back.enabled = !tab.back.is_empty();
        b_fwd.enabled = !tab.fwd.is_empty();
        // While a page loads, Reload is Stop.
        let (icon, tip) = if tab.loading() { (Icon::Stop, "Stop") } else { (Icon::Refresh, "Reload") };
        b_reload.icon = Some(icon);
        b_reload.tooltip = Some(tr(tip));
        for b in [&b_back, &b_fwd, &b_reload, &b_home] {
            b.draw(&mut c, &t);
        }
        addr.draw(&mut c, &t);
        draw_security_badge(&mut c, &t, ADDR_X, addr.rect.y, tab.sec);
        let star = Rect::new(addr.rect.right() + 4, addr.rect.y + 1, 32, 32);
        let marked = store.bookmarks.contains(&tab.url);
        draw_star(&mut c, star.x + 16, star.y + 16, 9, marked, if marked { t.accent } else { t.text2 });
        if bm_bar {
            c.fill_rect(Rect::new(0, CHROME_H, w, BMBAR_H), t.bg);
            c.hline(0, CHROME_H + BMBAR_H - 1, w, t.border);
            for (r, i) in bookmark_chips(w, CHROME_H, &store.bookmarks) {
                let m = &store.bookmarks.items[i];
                let mut label: String = if m.title.trim().is_empty() { m.url.clone() } else { m.title.clone() };
                while fonts().measure(&label, ui::FONT_SIZE, Style::Regular) > r.w - 20 && label.pop().is_some() {}
                c.round_rect(r, 6, t.surface_hover);
                ui::text(&mut c, r.x + 10, r.y + (r.h - ui::line_height()) / 2, &label, t.text);
            }
        }
        suggestions.draw(&mut c, &t, addr.rect);
        // status
        let sy = h - STATUS_H;
        c.fill_rect(Rect::new(0, sy, w, STATUS_H), t.bg);
        c.hline(0, sy, w, t.border);
        let status = match (&tab.hover_link, &tab.alert) {
            (Some(l), _) => l.clone(),
            _ if tab.loading() => tab.progress().unwrap_or_default(),
            (None, Some(a)) => format!("{}: {}", tr("Page says"), a),
            (None, None) => tab.status.clone().unwrap_or_else(|| tab.links_status()),
        };
        ui::text(&mut c, 12, sy + 6, &status, t.text2);
        let mut right = Vec::new();
        if tab.zoom_percent() != 100 {
            right.push(format!("{} %", tab.zoom_percent()));
        }
        if let Security::Secure(i) = tab.sec {
            right.push(format!("{} · {}", i.version, i.suite));
        }
        if !right.is_empty() {
            let s = right.join("   ·   ");
            let sw = fonts().measure(&s, ui::FONT_SIZE, Style::Regular);
            ui::text(&mut c, w - sw - 14, sy + 6, &s, t.text2);
        }
        win.invalidate_all();
        true
    })
}
