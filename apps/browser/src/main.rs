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
mod search;

rt::entry!(main);

const TOOLBAR_H: i32 = 56;
const STATUS_H: i32 = 28;
const HOME: &str = "about:home";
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

/// Resolve a link against the page URL.
fn resolve(base: &str, href: &str) -> String {
    let href = href.trim();
    if href.starts_with("http://") || href.starts_with("https://") || href.starts_with("about:") || href.starts_with("file:") {
        return href.to_string();
    }
    if href.starts_with("//") {
        let scheme = if base.starts_with("https://") { "https" } else { "http" };
        return format!("{}:{}", scheme, href);
    }
    if base.starts_with('/') || base.starts_with("file:") {
        let b = base.trim_start_matches("file://");
        let dir = &b[..b.rfind('/').unwrap_or(0)];
        return if href.starts_with('/') { href.to_string() } else { format!("{}/{}", dir, href) };
    }
    let (scheme_host, path) = match base.find("://") {
        Some(i) => match base[i + 3..].find('/') {
            Some(j) => (&base[..i + 3 + j], &base[i + 3 + j..]),
            None => (base, "/"),
        },
        None => (base, "/"),
    };
    if href.starts_with('/') {
        return format!("{}{}", scheme_host, href);
    }
    if href.starts_with('#') {
        return base.to_string();
    }
    let dir = &path[..path.rfind('/').map(|i| i + 1).unwrap_or(1)];
    format!("{}{}{}", scheme_host, dir, href)
}

fn home_page() -> String {
    format!(
        "<title>{}</title><h1>Ochre Browser</h1><p>{}</p><h2>{}</h2><ul>\
<li><a href=\"https://example.com/\">example.com</a></li>\
<li><a href=\"http://info.cern.ch/\">info.cern.ch — {}</a></li>\
<li><a href=\"http://neverssl.com/\">neverssl.com</a></li>\
<li><a href=\"http://10.0.2.2:8000/\">10.0.2.2:8000 ({})</a></li>\
<li><a href=\"https://10.0.2.2:8443/\">https://10.0.2.2:8443 ({})</a></li></ul>\
<h2>{}</h2><p>{}</p><blockquote>{}</blockquote><hr><p><b>Ochre OS</b> · {}</p>",
        tr("New tab"),
        tr("A fast, text-first web browser. Type an address above and press Enter."),
        tr("Try these"),
        tr("the first website"),
        tr("QEMU host"),
        tr("QEMU host, secure"),
        tr("Tips"),
        tr(
            "Secure (HTTPS) sites show a lock in the address bar. To trust a private certificate authority, copy its .pem file to /home/certs. Alt+Left goes back, F5 reloads, Ctrl+L focuses the address bar."
        ),
        "สวัสดีครับ ยินดีต้อนรับสู่เบราว์เซอร์ของ Ochre ข้อความภาษาไทยจะตัดคำตามพจนานุกรมโดยอัตโนมัติ",
        abi::VERSION
    )
}

fn error_page(url: &str, msg: &str) -> String {
    format!(
        "<title>{}</title><h1>{}</h1><p>{}</p><pre>{}</pre><p><a href=\"about:home\">{}</a></p>",
        tr("Cannot open page"),
        tr("This page can't be reached"),
        msg,
        esc(url),
        tr("Go to the start page")
    )
}

/// How the current page was loaded (shown next to the address bar).
#[derive(Clone, Copy)]
enum Security {
    /// The start page or a local file.
    Local,
    /// Plain HTTP.
    Plain,
    /// HTTPS with a verified certificate (all the way to the final URL).
    Secure(rt::net::SessionInfo),
    /// HTTPS that failed (certificate or handshake problem): the error page is shown.
    Broken,
}

/// A loaded page: the final URL (after redirects), its HTML and how it was loaded.
struct Page {
    url: String,
    html: String,
    sec: Security,
}

fn page(url: &str, html: String, sec: Security) -> Page {
    Page { url: url.to_string(), html, sec }
}

/// Escape text for inclusion in generated HTML.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The warning shown instead of a site whose certificate failed verification.
fn cert_error_page(url: &str, kind: rt::net::TlsErrorKind, detail: &str) -> String {
    use rt::net::TlsErrorKind as K;
    let why = match kind {
        K::CertUntrusted => tr("The certificate is not trusted: it was not issued by a certificate authority this computer trusts (it may be self-signed)."),
        K::CertExpired => tr("The certificate has expired."),
        K::CertNotYetValid => tr("The certificate is not valid yet. Check that the date and time are correct."),
        K::CertNameMismatch => tr("The certificate was issued for a different site (name mismatch)."),
        K::NoClock => tr("The system clock is not set, so the certificate cannot be checked."),
        _ => tr("The certificate is invalid."),
    };
    // Only an unknown issuer can be fixed by trusting another authority.
    let hint = if kind == K::CertUntrusted {
        format!(
            "<p>{}</p>",
            tr("If this is your own server with a private certificate authority, copy the authority's certificate (.pem) to /home/certs and reload.")
        )
    } else {
        String::new()
    };
    format!(
        "<title>{}</title><h1>{}</h1><p><b>{}</b></p><p>{}</p><pre>{}\n{}</pre>{}<p><a href=\"about:home\">{}</a></p>",
        tr("Not secure"),
        tr("Your connection is not secure"),
        why,
        tr("Someone may be trying to impersonate the site, so Ochre did not load it."),
        esc(url),
        esc(detail),
        hint,
        tr("Go to the start page")
    )
}

fn fetch(url: &str) -> Page {
    if url == HOME || url.is_empty() {
        return page(HOME, home_page(), Security::Local);
    }
    if url.starts_with('/') || url.starts_with("file://") {
        let p = url.trim_start_matches("file://");
        return match rt::fs::read(p) {
            Ok(d) => {
                let s = String::from_utf8_lossy(&d).into_owned();
                let html = if p.ends_with(".html") || p.ends_with(".htm") { s } else { format!("<pre>{}</pre>", esc(&s)) };
                page(url, html, Security::Local)
            }
            Err(e) => page(url, error_page(url, abi::err::name(e)), Security::Local),
        };
    }
    let u = search::to_url(url);
    let typed_scheme = url.trim().contains("://");
    let mut got = rt::http::get(&u);
    // A bare name was tried over HTTPS first: fall back to plain HTTP when the
    // site does not speak HTTPS at all (not on certificate errors).
    if !typed_scheme && let (Some(rest), Err(e)) = (u.strip_prefix("https://"), &got) {
        let no_https = matches!(e, rt::http::Error::Net(x) if *x == -abi::err::ECONNREFUSED)
            || matches!(e, rt::http::Error::Tls(t) if t.kind() == rt::net::TlsErrorKind::Incompatible);
        if no_https {
            got = rt::http::get(&format!("http://{}", rest));
        }
    }
    match got {
        Ok(r) => {
            let text = String::from_utf8_lossy(&r.body).into_owned();
            // Google sends clients without JavaScript a page with no results:
            // show the same search from DuckDuckGo's script-free HTML version.
            if let Some(q) = search::google_query(&r.url).or_else(|| search::google_query(&u))
                && search::needs_javascript(&text)
            {
                rt::println!("browser: google needs javascript, searching duckduckgo for {:?}", q);
                let mut p = fetch(&search::fallback_url(&q));
                let note = format!(
                    "<p><i>{}</i></p>",
                    esc(&tr("Google search needs JavaScript, which this browser does not run. These results are from DuckDuckGo."))
                );
                p.html.insert_str(0, &note);
                return p;
            }
            let is_html = r.header("content-type").is_some_and(|c| c.to_ascii_lowercase().contains("text/html")) || text.trim_start().starts_with('<');
            let html = if is_html { text } else { format!("<pre>{}</pre>", esc(&text)) };
            let html = if r.status >= 400 && html.trim().is_empty() { error_page(&r.url, &format!("HTTP {}", r.status)) } else { html };
            let sec = match r.secure {
                Some(info) => Security::Secure(info),
                None => Security::Plain,
            };
            match sec {
                Security::Secure(i) => rt::println!("browser: loaded {} (secure, {}, {})", r.url, i.version, i.suite),
                _ => rt::println!("browser: loaded {} (not secure)", r.url),
            }
            page(&r.url, html, sec)
        }
        Err(e) => {
            rt::println!("browser: {}: {}", u, e);
            use rt::http::Error as E;
            let msg = match &e {
                E::Tls(t) if t.kind().is_certificate() => {
                    return page(&u, cert_error_page(&u, t.kind(), &format!("{}", t)), Security::Broken);
                }
                E::Tls(t) if t.kind() == rt::net::TlsErrorKind::Incompatible => {
                    format!("{} ({})", tr("A secure connection could not be set up: the server does not support a compatible protocol version or cipher."), t)
                }
                E::Tls(t) => format!("{} ({})", tr("The secure connection failed."), t),
                E::BadUrl => tr("The address is not valid."),
                E::TooManyRedirects => tr("Too many redirects."),
                E::Net(x) if *x == -abi::err::ENOSYS || *x == -abi::err::ENODEV || *x == -abi::err::ENETDOWN => tr("No network connection."),
                E::Net(x) if *x == -abi::err::ETIMEDOUT => tr("The connection timed out."),
                E::Net(x) if *x == -abi::err::ECONNREFUSED => tr("The server refused the connection."),
                E::Net(x) => format!("{} ({})", tr("Network error"), abi::err::name(*x)),
                other => format!("{}", other),
            };
            let sec = if u.starts_with("https://") { Security::Broken } else { Security::Plain };
            page(&u, error_page(&u, &esc(&msg)), sec)
        }
    }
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
}

/// Window timer that runs the page's JavaScript timers.
const JS_TIMER: u32 = 7;

impl Browser {
    /// The previous page, moving the current one to the forward list.
    fn back_target(&mut self) -> Option<(String, bool)> {
        let u = self.back.pop()?;
        let cur = core::mem::take(&mut self.url);
        self.fwd.push(cur);
        Some((u, false))
    }
    /// The next page, moving the current one to the back list.
    fn forward_target(&mut self) -> Option<(String, bool)> {
        let u = self.fwd.pop()?;
        let cur = core::mem::take(&mut self.url);
        self.back.push(cur);
        Some((u, false))
    }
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

    fn load(&mut self, url: &str, push: bool) {
        let p = fetch(url);
        if push && !self.url.is_empty() {
            let old = core::mem::replace(&mut self.url, p.url.clone());
            self.back.push(old);
            self.fwd.clear();
        } else {
            self.url = p.url.clone();
        }
        self.sec = p.sec;
        self.page = engine::prepare(&p.html, &p.url, self.viewport);
        self.title = self.page.doc().title().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| p.url.clone());
        self.lay = None;
        self.scroll = 0;
        self.hover_link = None;
        self.alert = None;
        // A page that navigates while loading (a redirect by script) goes on once.
        if let Some(next) = self.after_scripts()
            && next != self.url
        {
            rt::println!("browser: script navigates to {}", next);
            let p = fetch(&next);
            self.url = p.url.clone();
            self.sec = p.sec;
            self.page = engine::prepare(&p.html, &p.url, self.viewport);
            self.title = self.page.doc().title().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| p.url.clone());
            let _ = self.after_scripts();
        }
    }
}

fn main() -> i32 {
    let mut win = Window::resizable(&tr("Browser"), 1000, 680);
    let mut br = Browser {
        url: String::new(),
        sec: Security::Local,
        title: String::new(),
        page: engine::prepare("", HOME, (1000, 600)),
        lay: None,
        back: Vec::new(),
        fwd: Vec::new(),
        scroll: 0,
        hover_link: None,
        alert: None,
        viewport: (1000, 600),
    };
    let start = rt::args().first().cloned().unwrap_or_else(|| HOME.to_string());
    br.load(&start, false);
    let mut b_back = Button::new(10, 12, 36, 32, "").subtle().with_icon(Icon::Back).with_tooltip(&tr("Back"));
    let mut b_fwd = Button::new(48, 12, 36, 32, "").subtle().with_icon(Icon::Forward).with_tooltip(&tr("Forward"));
    let mut b_reload = Button::new(86, 12, 36, 32, "").subtle().with_icon(Icon::Refresh).with_tooltip(&tr("Reload"));
    let mut b_home = Button::new(124, 12, 36, 32, "").subtle().with_icon(Icon::Logo).with_tooltip(&tr("Home"));
    let mut addr = TextBox::new(ADDR_X, 11, 600, 34).with_placeholder(&tr("Search or enter address"));
    addr.set_text(if br.url == HOME { "" } else { &br.url });
    let mut lay_w = 0;
    let mut last_title = String::new();

    ui::App::run(&mut win, |win, e: &Event| {
        let (w, h) = (win.width, win.height);
        let badge_w = security_badge_width(br.sec);
        addr.rect.x = ADDR_X + badge_w;
        addr.rect.w = w - addr.rect.x - 14;
        let view = Rect::new(0, TOOLBAR_H, w, h - TOOLBAR_H - STATUS_H);
        br.viewport = (view.w, view.h);
        let mut go: Option<(String, bool)> = None;
        // The page's timers.
        if e.kind == ev::TIMER && e.code == JS_TIMER {
            br.page.script.tick(engine::now_ms());
            if br.page.script.take_dirty() {
                br.lay = None;
            }
            if let Some(u) = br.after_scripts() {
                go = Some((u, true));
            }
        }
        if (b_back.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::LEFT))
            && let Some(t) = br.back_target()
        {
            go = Some(t);
        }
        if (b_fwd.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::RIGHT))
            && let Some(t) = br.forward_target()
        {
            go = Some(t);
        }
        if b_reload.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::f(5)) {
            // Re-read /home/certs, so a certificate copied there just now takes effect.
            rt::net::tls_reload_trust();
            go = Some((br.url.clone(), false));
        }
        if b_home.event(e) {
            go = Some((HOME.to_string(), true));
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
                go = Some((t, true));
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
                    go = Some((u, true));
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
                    go = Some((l, true));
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
                    if let Some(u) = br.back.pop() {
                        let cur = core::mem::take(&mut br.url);
                        br.fwd.push(cur);
                        go = Some((u, false));
                    }
                }
                _ => {}
            },
            _ => {}
        }
        match menu_choice {
            Some(PageAction::Back) => go = br.back_target().or(go),
            Some(PageAction::Forward) => go = br.forward_target().or(go),
            Some(PageAction::Reload) => {
                rt::net::tls_reload_trust();
                go = Some((br.url.clone(), false));
            }
            Some(PageAction::Open(l)) => go = Some((l, true)),
            None => {}
        }
        if let Some((u, push)) = go {
            // show a "loading" state first
            win.set_title(&format!("{} — {}", tr("Loading…"), tr("Browser")));
            br.load(&u, push);
            addr.set_text(if br.url == HOME { "" } else { &br.url });
            br.lay = Some(engine::lay_out(&mut br.page, w));
        }
        let title = format!("{} — {}", br.title, tr("Browser"));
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
            (None, Some(a)) => format!("{}: {}", tr("Page says"), a),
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
