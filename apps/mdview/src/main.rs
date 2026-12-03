//! Markdown Reader: shows a Markdown file laid out. Understood: headings
//! (`#` to `###`), paragraphs (lines joined), `-`/`*`/`1.` lists, `>`
//! quotes, fenced code blocks, horizontal rules, and `**bold**` for whole
//! words. Everything else is shown as written. Text is wrapped to the window
//! and laid out again when it is resized; the wheel, the keys and the scroll
//! bar move through it.
//!
//! `mdview FILE` opens a file; `mdview --outline FILE` prints the headings
//! and counts the blocks (for tests).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Button, ScrollBar, Style, Window, tr};

rt::entry!(main);

#[derive(Debug, PartialEq, Eq)]
enum Block {
    Heading(u8, String),
    Para(String),
    Item(String, String),
    Quote(String),
    Code(Vec<String>),
    Rule,
}

fn parse(src: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut para = String::new();
    let mut code: Option<Vec<String>> = None;
    let flush = |para: &mut String, out: &mut Vec<Block>| {
        if !para.trim().is_empty() {
            out.push(Block::Para(core::mem::take(para).trim().to_string()));
        }
        para.clear();
    };
    for raw in src.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim_start().starts_with("```") {
            match code.take() {
                Some(c) => out.push(Block::Code(c)),
                None => {
                    flush(&mut para, &mut out);
                    code = Some(Vec::new());
                }
            }
            continue;
        }
        if let Some(c) = code.as_mut() {
            c.push(line.replace('\t', "    "));
            continue;
        }
        let t = line.trim();
        if t.is_empty() {
            flush(&mut para, &mut out);
            continue;
        }
        let hashes = t.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ') {
            flush(&mut para, &mut out);
            out.push(Block::Heading(hashes.min(3) as u8, t[hashes..].trim().to_string()));
        } else if t == "---" || t == "***" || t == "___" {
            flush(&mut para, &mut out);
            out.push(Block::Rule);
        } else if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
            flush(&mut para, &mut out);
            out.push(Block::Item("•".into(), rest.to_string()));
        } else if let Some((n, rest)) = t.split_once(". ").filter(|(n, _)| !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit())) {
            flush(&mut para, &mut out);
            out.push(Block::Item(format!("{n}."), rest.to_string()));
        } else if let Some(rest) = t.strip_prefix('>') {
            flush(&mut para, &mut out);
            out.push(Block::Quote(rest.trim().to_string()));
        } else {
            if !para.is_empty() {
                para.push(' ');
            }
            para.push_str(t);
        }
    }
    if let Some(c) = code {
        out.push(Block::Code(c));
    }
    flush(&mut para, &mut out);
    out
}

/// Text without Markdown marks for display: `**`, `__`, backticks and link
/// targets (`[text](url)` shows `text`).
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find("](").and_then(|j| after[j + 2..].find(')').map(|k| (j, j + 2 + k))) {
            Some((j, end)) => {
                out.push_str(&after[..j]);
                rest = &after[end + 1..];
            }
            None => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.replace("**", "").replace("__", "").replace('`', "")
}

fn log(s: &str) {
    rt::log(&format!("mdview: {s}"));
}

/// One laid-out line: text, x, height, size, style, kind of colour.
struct Line {
    text: String,
    x: i32,
    h: i32,
    px: f32,
    style: Style,
    muted: bool,
    code: bool,
}

fn layout(blocks: &[Block], width: i32) -> Vec<Line> {
    let f = ui::fonts();
    let code_lh = f.line_height(13.0) + 3;
    let mut lines = Vec::new();
    let mut put = |text: &str, x: i32, px: f32, style: Style, muted: bool, gap: i32, lines: &mut Vec<Line>| {
        let w = width - x;
        let ranges = f.wrap(text, px, style, w.max(40), None);
        let lh = f.line_height(px) + 4;
        let n = ranges.len();
        for (k, (a, b)) in ranges.into_iter().enumerate() {
            let h = if k + 1 == n { lh + gap } else { lh };
            lines.push(Line { text: text[a..b].trim_end().to_string(), x, h, px, style, muted, code: false });
        }
        if n == 0 {
            lines.push(Line { text: String::new(), x, h: lh + gap, px, style, muted, code: false });
        }
    };
    for b in blocks {
        match b {
            Block::Heading(level, t) => {
                let px = [0.0, 26.0, 21.0, 17.0][*level as usize];
                put(&plain(t), 0, px, Style::Bold, false, 8, &mut lines);
            }
            Block::Para(t) => {
                // A paragraph that is all **bold** is shown bold.
                let bold = t.starts_with("**") && t.ends_with("**") && t.len() > 4;
                put(&plain(t), 0, 15.0, if bold { Style::Bold } else { Style::Regular }, false, 10, &mut lines);
            }
            Block::Item(mark, t) => {
                lines.push(Line { text: mark.clone(), x: 6, h: 0, px: 15.0, style: Style::Bold, muted: true, code: false });
                put(&plain(t), 30, 15.0, Style::Regular, false, 4, &mut lines);
            }
            Block::Quote(t) => put(&plain(t), 18, 15.0, Style::Regular, true, 8, &mut lines),
            Block::Code(c) => {
                let lh = code_lh;
                for (k, l) in c.iter().enumerate() {
                    let gap = if k + 1 == c.len() { 12 } else { 0 };
                    lines.push(Line { text: l.clone(), x: 12, h: lh + gap, px: 13.0, style: Style::Mono, muted: false, code: true });
                }
            }
            Block::Rule => lines.push(Line { text: String::from("---"), x: 0, h: 20, px: 1.0, style: Style::Regular, muted: true, code: false }),
        }
    }
    lines
}

fn cli_outline(path: &str) -> i32 {
    let Ok(src) = rt::fs::read_to_string(path) else {
        log(&format!("refused: cannot read {path}"));
        return 1;
    };
    let blocks = parse(&src);
    for b in &blocks {
        if let Block::Heading(l, t) = b {
            rt::println!("{}{}", "  ".repeat(*l as usize - 1), plain(t));
        }
    }
    let count = |f: fn(&Block) -> bool| blocks.iter().filter(|b| f(b)).count();
    log(&format!(
        "{} headings, {} paragraphs, {} list items, {} code blocks",
        count(|b| matches!(b, Block::Heading(..))),
        count(|b| matches!(b, Block::Para(_))),
        count(|b| matches!(b, Block::Item(..))),
        count(|b| matches!(b, Block::Code(_)))
    ));
    0
}

const TOP: i32 = 60;
const MARGIN: i32 = 28;

fn main() -> i32 {
    let args = rt::args();
    if args.first().map(|s| s.as_str()) == Some("--outline") {
        return args.get(1).map_or(2, |p| cli_outline(p));
    }
    let mut path = args.first().cloned();
    let mut blocks = path.as_deref().and_then(|p| rt::fs::read_to_string(p).ok()).map(|s| parse(&s)).unwrap_or_default();
    let mut win = Window::with_flags(&tr("Markdown Reader"), 0, 0, 760, 620, abi::win::RESIZABLE | abi::win::CENTER);
    let (mut w, mut h) = (760, 620);
    let mut lines = layout(&blocks, w - 2 * MARGIN - 16);
    let mut scroll = 0;
    let mut open = Button::new(16, 12, 100, 34, &tr("Open…"));
    let mut bar = ScrollBar::new(Rect::new(w - 16, TOP, 12, h - TOP - 8));
    if let Some(p) = &path {
        log(&format!("opened {p}: {} blocks", blocks.len()));
    }
    ui::App::run(&mut win, |win, e| {
        if e.kind == ev::KEY_DOWN && e.code == key::ESCAPE {
            return false;
        }
        if e.kind == ev::RESIZE {
            (w, h) = (e.x, e.y);
            lines = layout(&blocks, w - 2 * MARGIN - 16);
            bar.rect = Rect::new(w - 16, TOP, 12, h - TOP - 8);
        }
        if (open.event(e) || ui::is_ctrl(e, b'o'))
            && let Some(p) = ui::dialog::open_file(&tr("Open a Markdown file"), "/home", &["md", "markdown", "txt"])
        {
            match rt::fs::read_to_string(&p) {
                Ok(s) => {
                    blocks = parse(&s);
                    lines = layout(&blocks, w - 2 * MARGIN - 16);
                    scroll = 0;
                    log(&format!("opened {p}: {} blocks", blocks.len()));
                    path = Some(p);
                }
                Err(err) => ui::dialog::error(&tr("Cannot open the file"), abi::err::name(err)),
            }
        }
        let total: i32 = lines.iter().map(|l| l.h).sum::<i32>() + 40;
        let view = h - TOP;
        let max = (total - view).max(0);
        match e.kind {
            ev::WHEEL => scroll += e.code as i32 * 60,
            ev::KEY_DOWN => match e.code {
                key::DOWN => scroll += 40,
                key::UP => scroll -= 40,
                key::HOME => scroll = 0,
                key::END => scroll = max,
                _ if char::from_u32(e.ch) == Some(' ') => scroll += view - 40,
                _ => {}
            },
            _ => {}
        }
        bar.total = total;
        bar.page = view;
        bar.pos = scroll.clamp(0, max);
        if bar.event(e) {
            scroll = bar.pos;
        }
        scroll = scroll.clamp(0, max);
        if let Some(p) = &path {
            win.set_title(&format!("{} — {}", p.rsplit('/').next().unwrap_or(p), tr("Markdown Reader")));
        }
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        let old = c.clip();
        c.set_clip(Rect::new(0, TOP - 4, w, h - TOP + 4).intersect(&old));
        let mut y = TOP - scroll + 8;
        for l in &lines {
            if y + l.h >= TOP - 4 && y <= h {
                if l.code {
                    c.fill_rect(Rect::new(MARGIN + 4, y - 2, w - 2 * MARGIN - 24, l.h + 1), t.surface);
                }
                if l.text == "---" && l.px == 1.0 {
                    c.hline(MARGIN, y + 9, w - 2 * MARGIN - 16, t.border);
                } else {
                    if l.muted && l.x == 18 {
                        c.fill_rect(Rect::new(MARGIN + 4, y - 2, 3, l.h), t.accent);
                    }
                    ui::text_styled(&mut c, MARGIN + l.x, y, &l.text, l.px, l.style, if l.muted { t.text2 } else { t.text });
                }
            }
            y += l.h;
        }
        c.set_clip(old);
        c.fill_rect(Rect::new(0, 0, w, TOP - 4), t.bg);
        open.draw(&mut c, &t);
        if lines.is_empty() {
            ui::text_center(&mut c, Rect::new(0, 200, w, 40), &tr("Open a Markdown file to read it"), t.text2);
        }
        bar.draw(&mut c, &t);
        true
    })
}
