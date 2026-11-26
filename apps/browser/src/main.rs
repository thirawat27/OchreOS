//! Browser: a text-mode web browser. Fetches pages over HTTP and HTTPS (or
//! opens local files), parses HTML into styled text runs (headings, paragraphs,
//! lists, links, bold, pre, quotes, horizontal rules), lays them out with
//! word wrap (Thai at dictionary word boundaries) and lets you follow links
//! with back / forward history.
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

// ---- document model ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Heading(u8),
    Pre,
    Quote,
}

#[derive(Clone)]
struct Span {
    text: String,
    bold: bool,
    link: Option<String>,
}

#[derive(Clone)]
enum Block {
    Para { kind: Kind, spans: Vec<Span>, indent: i32, bullet: Option<String> },
    Rule,
}

struct Doc {
    title: String,
    blocks: Vec<Block>,
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "copy" => '©',
        "reg" => '®',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "laquo" => '«',
        "raquo" => '»',
        "middot" => '·',
        "bull" => '•',
        "rsquo" => '’',
        "lsquo" => '‘',
        "rdquo" => '”',
        "ldquo" => '“',
        "times" => '×',
        "deg" => '°',
        "euro" => '€',
        "pound" => '£',
        "yen" => '¥',
        "cent" => '¢',
        "sect" => '§',
        "para" => '¶',
        "plusmn" => '±',
        "divide" => '÷',
        "frac12" => '½',
        "frac14" => '¼',
        "frac34" => '¾',
        "trade" => '™',
        "larr" => '←',
        "rarr" => '→',
        "uarr" => '↑',
        "darr" => '↓',
        "harr" => '↔',
        "lArr" => '⇐',
        "rArr" => '⇒',
        "check" => '✓',
        "hearts" => '♥',
        "star" => '☆',
        "minus" => '−',
        "le" => '≤',
        "ge" => '≥',
        "ne" => '≠',
        "infin" => '∞',
        "shy" => '\u{ad}',
        "zwj" => '\u{200d}',
        "zwnj" => '\u{200c}',
        "thinsp" => '\u{2009}',
        "ensp" => '\u{2002}',
        "emsp" => '\u{2003}',
        _ => {
            if let Some(h) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                return u32::from_str_radix(h, 16).ok().and_then(char::from_u32);
            }
            if let Some(d) = name.strip_prefix('#') {
                return d.parse().ok().and_then(char::from_u32);
            }
            return None;
        }
    })
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match rest[1..].find(';').filter(|&j| j <= 10) {
            Some(j) => match entity(&rest[1..1 + j]) {
                Some(c) => {
                    out.push(c);
                    rest = &rest[j + 2..];
                }
                None => {
                    out.push('&');
                    rest = &rest[1..];
                }
            },
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = low[from..].find(name) {
        let i = from + i;
        let before_ok = i == 0 || low.as_bytes()[i - 1].is_ascii_whitespace();
        let after = low[i + name.len()..].trim_start();
        if before_ok && after.starts_with('=') {
            let off = tag.len() - after.len() + 1;
            let v = tag[off..].trim_start();
            let val = if let Some(q) = v.chars().next().filter(|c| *c == '"' || *c == '\'') {
                v[1..].split(q).next().unwrap_or("")
            } else {
                v.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or("")
            };
            return Some(decode_entities(val));
        }
        from = i + name.len();
    }
    None
}

struct Builder {
    blocks: Vec<Block>,
    cur: Vec<Span>,
    kind: Kind,
    bold: u32,
    link: Option<String>,
    indent: i32,
    bullet: Option<String>,
    lists: Vec<Option<u32>>, // None = ul, Some(n) = ol counter
    title: String,
}

impl Builder {
    fn flush(&mut self) {
        let has_text = self.cur.iter().any(|s| !s.text.trim().is_empty());
        if has_text {
            // trim leading space of the first span
            if self.kind != Kind::Pre
                && let Some(f) = self.cur.first_mut()
            {
                f.text = f.text.trim_start().to_string();
            }
            self.blocks.push(Block::Para { kind: self.kind, spans: core::mem::take(&mut self.cur), indent: self.indent, bullet: self.bullet.take() });
        } else {
            self.cur.clear();
        }
    }
    fn text(&mut self, t: &str) {
        let t = if self.kind == Kind::Pre {
            t.to_string()
        } else {
            let mut s = String::new();
            let mut space = false;
            for c in t.chars() {
                if c.is_whitespace() {
                    space = true;
                } else {
                    if space {
                        s.push(' ');
                    }
                    space = false;
                    s.push(c);
                }
            }
            if space {
                s.push(' ');
            }
            s
        };
        if t.is_empty() {
            return;
        }
        let bold = self.bold > 0 || matches!(self.kind, Kind::Heading(_));
        match self.cur.last_mut() {
            Some(l) if l.bold == bold && l.link == self.link => l.text.push_str(&t),
            _ => self.cur.push(Span { text: t, bold, link: self.link.clone() }),
        }
    }
}

fn parse(html: &str, base: &str) -> Doc {
    let mut b = Builder {
        blocks: Vec::new(),
        cur: Vec::new(),
        kind: Kind::Text,
        bold: 0,
        link: None,
        indent: 0,
        bullet: None,
        lists: Vec::new(),
        title: String::new(),
    };
    let mut rest = html;
    // Inside an element whose text is not page content: scripts, styles, form
    // drop-downs (every <option> would show as text) and SVG (its <title> is a tooltip).
    let mut skip: Option<&str> = None;
    let mut in_title = false;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            if skip.is_none() {
                b.text(&decode_entities(rest));
            }
            break;
        };
        let txt = &rest[..lt];
        if skip.is_none() && !txt.is_empty() {
            let d = decode_entities(txt);
            if in_title {
                b.title.push_str(d.trim());
            } else {
                b.text(&d);
            }
        }
        rest = &rest[lt..];
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map(|i| &rest[i + 3..]).unwrap_or("");
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        let tag = &rest[1..gt];
        rest = &rest[gt + 1..];
        let closing = tag.starts_with('/');
        let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        if let Some(s) = skip {
            if closing && name == s {
                skip = None;
            }
            continue;
        }
        match (name.as_str(), closing) {
            ("script", false) => skip = Some("script"),
            ("style", false) => skip = Some("style"),
            ("select", false) => skip = Some("select"),
            ("svg", false) if !tag.trim_end().ends_with('/') => skip = Some("svg"),
            ("template", false) => skip = Some("template"),
            // Only the document's own (first) title.
            ("title", false) => in_title = b.title.is_empty(),
            ("title", true) => in_title = false,
            ("br", _) => {
                let k = b.kind;
                b.flush();
                b.kind = k;
            }
            (
                "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "nav" | "table" | "tr" | "form" | "dl" | "dt" | "dd" | "figure" | "center",
                _,
            ) => b.flush(),
            ("td" | "th", false) => b.text(" "),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => {
                b.flush();
                b.kind = Kind::Heading(name.as_bytes()[1] - b'0');
            }
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) => {
                b.flush();
                b.kind = Kind::Text;
            }
            ("pre", false) => {
                b.flush();
                b.kind = Kind::Pre;
            }
            ("pre", true) => {
                b.flush();
                b.kind = Kind::Text;
            }
            ("blockquote", false) => {
                b.flush();
                b.kind = Kind::Quote;
                b.indent += 1;
            }
            ("blockquote", true) => {
                b.flush();
                b.kind = Kind::Text;
                b.indent = (b.indent - 1).max(0);
            }
            ("ul", false) | ("ol", false) => {
                b.flush();
                b.lists.push(if name == "ol" { Some(0) } else { None });
                b.indent += 1;
            }
            ("ul", true) | ("ol", true) => {
                b.flush();
                b.lists.pop();
                b.indent = (b.indent - 1).max(0);
            }
            ("li", false) => {
                b.flush();
                let bullet = match b.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}.", n)
                    }
                    _ => "•".to_string(),
                };
                b.bullet = Some(bullet);
            }
            ("li", true) => b.flush(),
            ("hr", _) => {
                b.flush();
                b.blocks.push(Block::Rule);
            }
            ("b" | "strong", false) => b.bold += 1,
            ("b" | "strong", true) => b.bold = b.bold.saturating_sub(1),
            ("a", false) => b.link = attr(tag, "href").map(|h| search::unwrap_redirect(&h).unwrap_or_else(|| resolve(base, &h))),
            ("a", true) => b.link = None,
            ("img", _) => {
                if let Some(alt) = attr(tag, "alt").filter(|a| !a.is_empty()) {
                    b.text(&format!("[{}]", alt));
                }
            }
            _ => {}
        }
    }
    b.flush();
    let title = if b.title.is_empty() { base.to_string() } else { b.title.clone() };
    Doc { title, blocks: b.blocks }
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
                E::Net(x) if *x == -abi::err::ENOSYS || *x == -abi::err::ENODEV => tr("No network connection."),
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

// ---- layout ---------------------------------------------------------------------------

struct Piece {
    x: i32,
    y: i32,
    text: String,
    size: f32,
    style: Style,
    color: Px,
    link: Option<usize>, // index into links
    underline: bool,
}

struct Layout {
    pieces: Vec<Piece>,
    rules: Vec<(i32, i32)>,       // y, x
    quotes: Vec<(i32, i32, i32)>, // x, y0, y1
    links: Vec<String>,
    height: i32,
    width: i32,
}

fn layout(doc: &Doc, width: i32, t: &gfx::Theme) -> Layout {
    let mut out = Layout { pieces: Vec::new(), rules: Vec::new(), quotes: Vec::new(), links: Vec::new(), height: 0, width };
    let margin = 28;
    let maxw = width.min(920);
    let left0 = if width > maxw { (width - maxw) / 2 } else { 0 } + margin;
    let right = left0 + maxw - 2 * margin;
    let mut y = 24;
    let dict = ui::dict();
    for blk in &doc.blocks {
        match blk {
            Block::Rule => {
                y += 10;
                out.rules.push((y, left0));
                y += 14;
            }
            Block::Para { kind, spans, indent, bullet } => {
                let (size, style, gap_before, gap_after) = match kind {
                    Kind::Heading(1) => (28.0, Style::Bold, 18, 10),
                    Kind::Heading(2) => (21.0, Style::Bold, 14, 6),
                    Kind::Heading(_) => (17.0, Style::Bold, 10, 4),
                    Kind::Pre => (13.0, Style::Mono, 6, 6),
                    _ => (15.0, Style::Regular, 4, 8),
                };
                y += gap_before;
                let left = left0 + indent * 26;
                let lh = fonts().line_height(size) + if *kind == Kind::Pre { 1 } else { 5 };
                let y_start = y;
                if let Some(bl) = bullet {
                    let bw = fonts().measure(bl, size, Style::Regular);
                    out.pieces.push(Piece { x: left - bw - 8, y, text: bl.clone(), size, style: Style::Regular, color: t.text2, link: None, underline: false });
                }
                let mut x = left;
                for sp in spans {
                    let link_idx = sp.link.as_ref().map(|l| {
                        out.links.push(l.clone());
                        out.links.len() - 1
                    });
                    let st = if *kind == Kind::Pre {
                        Style::Mono
                    } else if sp.bold {
                        Style::Bold
                    } else {
                        style
                    };
                    let col = if link_idx.is_some() {
                        t.accent
                    } else if *kind == Kind::Quote {
                        t.text2
                    } else {
                        t.text
                    };
                    if *kind == Kind::Pre {
                        for (li, line) in sp.text.split('\n').enumerate() {
                            if li > 0 {
                                y += lh;
                                x = left;
                            }
                            let line = line.replace('\t', "    ");
                            if !line.is_empty() {
                                let w = fonts().measure(&line, size, st);
                                out.pieces.push(Piece { x, y, text: line, size, style: st, color: col, link: link_idx, underline: false });
                                x += w;
                            }
                        }
                        continue;
                    }
                    // word pieces at break opportunities
                    let text = &sp.text;
                    let mut cuts = text::wordbreak::breaks(text, if text.chars().any(text::thai::is_thai) { dict } else { None });
                    cuts.retain(|&c| c > 0 && c < text.len());
                    cuts.push(text.len());
                    let mut start = 0;
                    for &cut in &cuts {
                        let word = &text[start..cut];
                        start = cut;
                        if word.is_empty() {
                            continue;
                        }
                        let trimmed = word.trim_end();
                        let w_trim = fonts().measure(trimmed, size, st);
                        if x + w_trim > right && x > left {
                            y += lh;
                            x = left;
                            if word.trim().is_empty() {
                                continue;
                            }
                        }
                        let word = if x == left { word.trim_start() } else { word };
                        let w = fonts().measure(word, size, st);
                        out.pieces.push(Piece { x, y, text: word.to_string(), size, style: st, color: col, link: link_idx, underline: link_idx.is_some() });
                        x += w;
                    }
                }
                y += lh;
                if *kind == Kind::Quote {
                    out.quotes.push((left - 14, y_start - 2, y));
                }
                y += gap_after;
            }
        }
    }
    out.height = y + 40;
    out
}

// ---- app ------------------------------------------------------------------------------

struct Browser {
    url: String,
    sec: Security,
    doc: Doc,
    lay: Option<Layout>,
    back: Vec<String>,
    fwd: Vec<String>,
    scroll: i32,
    hover_link: Option<usize>,
}

impl Browser {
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
        self.doc = parse(&p.html, &p.url);
        self.lay = None;
        self.scroll = 0;
        self.hover_link = None;
    }
}

fn main() -> i32 {
    let mut win = Window::resizable(&tr("Browser"), 1000, 680);
    let mut br = Browser {
        url: String::new(),
        sec: Security::Local,
        doc: Doc { title: String::new(), blocks: Vec::new() },
        lay: None,
        back: Vec::new(),
        fwd: Vec::new(),
        scroll: 0,
        hover_link: None,
    };
    let start = rt::args().first().cloned().unwrap_or_else(|| HOME.to_string());
    br.load(&start, false);
    let mut b_back = Button::new(10, 12, 36, 32, "").subtle().with_icon(Icon::Back);
    let mut b_fwd = Button::new(48, 12, 36, 32, "").subtle().with_icon(Icon::Forward);
    let mut b_reload = Button::new(86, 12, 36, 32, "").subtle().with_icon(Icon::Refresh);
    let mut b_home = Button::new(124, 12, 36, 32, "").subtle().with_icon(Icon::Logo);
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
        let mut go: Option<(String, bool)> = None;
        if (b_back.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::LEFT))
            && let Some(u) = br.back.pop()
        {
            let cur = core::mem::take(&mut br.url);
            br.fwd.push(cur);
            go = Some((u, false));
        }
        if (b_fwd.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::RIGHT))
            && let Some(u) = br.fwd.pop()
        {
            let cur = core::mem::take(&mut br.url);
            br.back.push(cur);
            go = Some((u, false));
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
        // content interaction
        if br.lay.is_none() || lay_w != w {
            let t = win.theme;
            br.lay = Some(layout(&br.doc, w, &t));
            lay_w = w;
        }
        let lay = br.lay.as_ref().unwrap();
        let max_scroll = (lay.height - view.h).max(0);
        let link_at = |x: i32, y: i32, scroll: i32| -> Option<usize> {
            if !view.contains(x, y) {
                return None;
            }
            let dy = y - view.y + scroll;
            lay.pieces
                .iter()
                .find(|p| {
                    p.link.is_some() && x >= p.x && dy >= p.y && dy < p.y + fonts().line_height(p.size) && x < p.x + fonts().measure(&p.text, p.size, p.style)
                })
                .and_then(|p| p.link)
        };
        match e.kind {
            ev::WHEEL if view.contains(e.x, e.y) => br.scroll = (br.scroll + e.code as i32 * 60).clamp(0, max_scroll),
            ev::MOUSE_MOVE => br.hover_link = link_at(e.x, e.y, br.scroll),
            ev::MOUSE_DOWN => {
                if let Some(l) = link_at(e.x, e.y, br.scroll) {
                    go = Some((lay.links[l].clone(), true));
                }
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
        if let Some((u, push)) = go {
            // show a "loading" state first
            win.set_title(&format!("{} — {}", tr("Loading…"), tr("Browser")));
            br.load(&u, push);
            addr.set_text(if br.url == HOME { "" } else { &br.url });
            let t = win.theme;
            br.lay = Some(layout(&br.doc, w, &t));
        }
        let title = format!("{} — {}", br.doc.title, tr("Browser"));
        if title != last_title {
            win.set_title(&title);
            last_title = title;
        }

        // ---- paint ----
        let t = win.theme;
        let lay = br.lay.as_ref().unwrap();
        let mut c = win.canvas();
        c.fill_rect(view, t.surface);
        let old = c.clip();
        c.set_clip(view.intersect(&old));
        let oy = view.y - br.scroll;
        for (y, x) in &lay.rules {
            c.hline(*x, oy + y, (lay.width - 2 * x).max(40), t.border);
        }
        for (x, y0, y1) in &lay.quotes {
            c.round_rect(Rect::new(*x, oy + y0, 3, y1 - y0), 1, color::alpha(t.accent, 160));
        }
        for p in &lay.pieces {
            let y = oy + p.y;
            if y > view.bottom() || y + 40 < view.y {
                continue;
            }
            let hovered = p.link.is_some() && p.link == br.hover_link;
            let col = if hovered { t.accent_hover } else { p.color };
            let pw = fonts().draw(&mut c, p.x, y, &p.text, p.size, p.style, col);
            if p.underline {
                let lh = fonts().line_height(p.size);
                c.hline(p.x, y + lh - 2, pw, color::alpha(col, if hovered { 255 } else { 110 }));
            }
        }
        c.set_clip(old);
        // scrollbar
        if lay.height > view.h {
            let th = (view.h * view.h / lay.height).max(30);
            let ty = view.y + (view.h - th) * br.scroll / (lay.height - view.h).max(1);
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
        let status = match br.hover_link {
            Some(l) => lay.links[l].clone(),
            None => match lay.links.len() {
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
