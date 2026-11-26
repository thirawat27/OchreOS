//! Browser: a text-mode web browser. Fetches pages over HTTP/1.0 (or opens
//! local files), parses HTML into styled text runs (headings, paragraphs,
//! lists, links, bold, pre, quotes, horizontal rules), lays them out with
//! word wrap (Thai at dictionary word boundaries) and lets you follow links
//! with back / forward history.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key, mods};
use gfx::Px;
use ui::{Button, Icon, Style, TextBox, Window, color, fonts, tr};

rt::entry!(main);

const TOOLBAR_H: i32 = 56;
const STATUS_H: i32 = 28;
const HOME: &str = "about:home";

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
            if self.kind != Kind::Pre {
                if let Some(f) = self.cur.first_mut() {
                    f.text = f.text.trim_start().to_string();
                }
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
    let mut b = Builder { blocks: Vec::new(), cur: Vec::new(), kind: Kind::Text, bold: 0, link: None, indent: 0, bullet: None, lists: Vec::new(), title: String::new() };
    let mut rest = html;
    let mut skip: Option<&str> = None; // inside <script>/<style>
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
            ("title", false) => in_title = true,
            ("title", true) => in_title = false,
            ("br", _) => {
                let k = b.kind;
                b.flush();
                b.kind = k;
            }
            ("p" | "div" | "section" | "article" | "header" | "footer" | "main" | "nav" | "table" | "tr" | "form" | "dl" | "dt" | "dd" | "figure" | "center", _) => b.flush(),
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
            ("a", false) => b.link = attr(tag, "href").map(|h| resolve(base, &h)),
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
        return format!("http:{}", href);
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
<li><a href=\"http://example.com/\">example.com</a></li>\
<li><a href=\"http://info.cern.ch/\">info.cern.ch — {}</a></li>\
<li><a href=\"http://neverssl.com/\">neverssl.com</a></li>\
<li><a href=\"http://10.0.2.2:8000/\">10.0.2.2:8000 ({})</a></li></ul>\
<h2>{}</h2><p>{}</p><blockquote>{}</blockquote><hr><p><b>Ochre OS</b> · {}</p>",
        tr("New tab"),
        tr("A fast, text-first web browser. Type an address above and press Enter."),
        tr("Try these"),
        tr("the first website"),
        tr("QEMU host"),
        tr("Tips"),
        tr("Pages load over HTTP. Secure (HTTPS) sites are not supported yet. Alt+Left goes back, F5 reloads, Ctrl+L focuses the address bar."),
        "สวัสดีครับ ยินดีต้อนรับสู่เบราว์เซอร์ของ Ochre ข้อความภาษาไทยจะตัดคำตามพจนานุกรมโดยอัตโนมัติ",
        abi::VERSION
    )
}

fn error_page(url: &str, msg: &str) -> String {
    format!("<title>{}</title><h1>{}</h1><p>{}</p><pre>{}</pre><p><a href=\"about:home\">{}</a></p>", tr("Cannot open page"), tr("This page can't be reached"), msg, url, tr("Go to the start page"))
}

fn fetch(url: &str) -> (String, String) {
    // returns (final url, html)
    if url == HOME || url.is_empty() {
        return (HOME.to_string(), home_page());
    }
    if url.starts_with("https://") {
        return (url.to_string(), error_page(url, &tr("Secure (HTTPS) connections are not supported yet. Try the http:// address.")));
    }
    if url.starts_with('/') || url.starts_with("file://") {
        let p = url.trim_start_matches("file://");
        return match rt::fs::read(p) {
            Ok(d) => {
                let s = String::from_utf8_lossy(&d).into_owned();
                let html = if p.ends_with(".html") || p.ends_with(".htm") { s } else { format!("<pre>{}</pre>", s.replace('&', "&amp;").replace('<', "&lt;")) };
                (url.to_string(), html)
            }
            Err(e) => (url.to_string(), error_page(url, abi::err::name(e))),
        };
    }
    let mut u = if url.contains("://") { url.to_string() } else { format!("http://{}", url) };
    for _ in 0..5 {
        match rt::net::http_get(&u) {
            Ok((code, head, body)) => {
                if (300..400).contains(&code) {
                    if let Some(loc) = head.lines().find(|l| l.to_ascii_lowercase().starts_with("location:")) {
                        let loc = loc[9..].trim();
                        let next = resolve(&u, loc);
                        if next.starts_with("https://") {
                            return (next.clone(), error_page(&next, &tr("The site redirected to a secure (HTTPS) address, which is not supported yet.")));
                        }
                        u = next;
                        continue;
                    }
                }
                let text = String::from_utf8_lossy(&body).into_owned();
                let is_html = head.to_ascii_lowercase().contains("text/html") || text.trim_start().starts_with('<');
                let html = if is_html { text } else { format!("<pre>{}</pre>", text.replace('&', "&amp;").replace('<', "&lt;")) };
                if code >= 400 && html.trim().is_empty() {
                    return (u.clone(), error_page(&u, &format!("HTTP {}", code)));
                }
                return (u, html);
            }
            Err(e) => {
                let msg = match e {
                    x if x == -abi::err::ENOSYS || x == -abi::err::ENODEV => tr("No network connection."),
                    x if x == -abi::err::ETIMEDOUT => tr("The connection timed out."),
                    x if x == -abi::err::ECONNREFUSED => tr("The server refused the connection."),
                    _ => format!("{} ({})", tr("Network error"), abi::err::name(e)),
                };
                return (u.clone(), error_page(&u, &msg));
            }
        }
    }
    (u.clone(), error_page(&u, &tr("Too many redirects.")))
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
    rules: Vec<(i32, i32)>,     // y, x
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
                    let st = if *kind == Kind::Pre { Style::Mono } else if sp.bold { Style::Bold } else { style };
                    let col = if link_idx.is_some() { t.accent } else if *kind == Kind::Quote { t.text2 } else { t.text };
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
    doc: Doc,
    lay: Option<Layout>,
    back: Vec<String>,
    fwd: Vec<String>,
    scroll: i32,
    hover_link: Option<usize>,
}

impl Browser {
    fn load(&mut self, url: &str, push: bool) {
        let (final_url, html) = fetch(url);
        if push && !self.url.is_empty() {
            let old = core::mem::replace(&mut self.url, final_url.clone());
            self.back.push(old);
            self.fwd.clear();
        } else {
            self.url = final_url.clone();
        }
        self.doc = parse(&html, &final_url);
        self.lay = None;
        self.scroll = 0;
        self.hover_link = None;
    }
}

fn main() -> i32 {
    let mut win = Window::resizable(&tr("Browser"), 1000, 680);
    let mut br = Browser { url: String::new(), doc: Doc { title: String::new(), blocks: Vec::new() }, lay: None, back: Vec::new(), fwd: Vec::new(), scroll: 0, hover_link: None };
    let start = rt::args().first().cloned().unwrap_or_else(|| HOME.to_string());
    br.load(&start, false);
    let mut b_back = Button::new(10, 12, 36, 32, "").subtle().with_icon(Icon::Back);
    let mut b_fwd = Button::new(48, 12, 36, 32, "").subtle().with_icon(Icon::Forward);
    let mut b_reload = Button::new(86, 12, 36, 32, "").subtle().with_icon(Icon::Refresh);
    let mut b_home = Button::new(124, 12, 36, 32, "").subtle().with_icon(Icon::Logo);
    let mut addr = TextBox::new(170, 11, 600, 34).with_placeholder(&tr("Search or enter address"));
    addr.set_text(if br.url == HOME { "" } else { &br.url });
    let mut lay_w = 0;
    let mut last_title = String::new();

    ui::App::run(&mut win, |win, e: &Event| {
        let (w, h) = (win.width, win.height);
        addr.rect.w = w - 170 - 14;
        let view = Rect::new(0, TOOLBAR_H, w, h - TOOLBAR_H - STATUS_H);
        let mut go: Option<(String, bool)> = None;
        if b_back.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::LEFT) {
            if let Some(u) = br.back.pop() {
                let cur = core::mem::take(&mut br.url);
                br.fwd.push(cur);
                go = Some((u, false));
            }
        }
        if b_fwd.event(e) || (e.kind == ev::KEY_DOWN && e.mods & mods::ALT != 0 && e.code == key::RIGHT) {
            if let Some(u) = br.fwd.pop() {
                let cur = core::mem::take(&mut br.url);
                br.back.push(cur);
                go = Some((u, false));
            }
        }
        if b_reload.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::f(5)) {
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
            lay.pieces.iter().find(|p| p.link.is_some() && x >= p.x && dy >= p.y && dy < p.y + fonts().line_height(p.size) && x < p.x + fonts().measure(&p.text, p.size, p.style)).and_then(|p| p.link)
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
        if br.url.starts_with("http://") && !addr.focused {
            ui::text(&mut c, addr.rect.right() - 92, addr.rect.y + 9, &tr("Not secure"), t.text2);
        }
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
        win.invalidate_all();
        true
    })
}
