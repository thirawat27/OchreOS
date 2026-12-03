//! Hex Viewer: a file shown 16 bytes per row, offset, hex and printable
//! text side by side. Only the rows on screen are read (the file is read in
//! 64 KiB pieces around the view, so even a disk image opens at once). The
//! search field takes text, or hex bytes with a leading `0x` (`0x7f454c46`);
//! `@1f40` goes to an offset.
//!
//! `hexview FILE` opens a file; `hexview --dump FILE OFFSET LEN` prints rows
//! (for tests).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Button, ScrollBar, Style, TextBox, Window, tr};

rt::entry!(main);

const PIECE: u64 = 64 * 1024;

/// A file read in pieces as they are needed.
struct Source {
    path: String,
    size: u64,
    piece: Option<(u64, Vec<u8>)>,
}

impl Source {
    fn open(path: &str) -> Result<Source, String> {
        let st = rt::fs::stat(path).map_err(|e| format!("{path}: {}", abi::err::name(e)))?;
        if st.is_dir != 0 {
            return Err(format!("{path} is a folder"));
        }
        Ok(Source { path: path.to_string(), size: st.size, piece: None })
    }

    /// The byte at `off` (None past the end or on a read error).
    fn byte(&mut self, off: u64) -> Option<u8> {
        if off >= self.size {
            return None;
        }
        let start = off / PIECE * PIECE;
        if self.piece.as_ref().is_none_or(|p| p.0 != start) {
            let f = rt::fs::File::open(&self.path, abi::open::READ).ok()?;
            f.seek(start as i64, abi::seek::SET).ok()?;
            let mut buf = alloc::vec![0u8; PIECE as usize];
            let mut got = 0;
            while got < buf.len() {
                match f.read(&mut buf[got..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got += n,
                }
            }
            buf.truncate(got);
            self.piece = Some((start, buf));
        }
        let p = self.piece.as_ref()?;
        p.1.get((off - p.0) as usize).copied()
    }

    /// First offset at or after `from` where `needle` starts.
    fn find(&mut self, needle: &[u8], from: u64) -> Option<u64> {
        if needle.is_empty() {
            return None;
        }
        let mut off = from;
        // Bounded: a search never reads more than 64 MiB.
        let end = self.size.min(from + (64 << 20));
        while off + needle.len() as u64 <= end {
            if (0..needle.len()).all(|k| self.byte(off + k as u64) == Some(needle[k])) {
                return Some(off);
            }
            off += 1;
        }
        None
    }
}

fn row_text(src: &mut Source, off: u64) -> String {
    let mut hex = String::new();
    let mut txt = String::new();
    for k in 0..16 {
        match src.byte(off + k) {
            Some(b) => {
                hex.push_str(&format!("{b:02x} "));
                txt.push(if (0x20..0x7f).contains(&b) { b as char } else { '.' });
            }
            None => hex.push_str("   "),
        }
        if k == 7 {
            hex.push(' ');
        }
    }
    format!("{off:08x}  {hex} {txt}")
}

/// What a search string asks for: bytes to find, or an offset to go to.
enum Query {
    Bytes(Vec<u8>),
    Offset(u64),
}

fn parse_query(q: &str) -> Option<Query> {
    let q = q.trim();
    if let Some(h) = q.strip_prefix('@') {
        return u64::from_str_radix(h.trim_start_matches("0x"), 16).ok().map(Query::Offset);
    }
    if let Some(h) = q.strip_prefix("0x") {
        let h: String = h.chars().filter(|c| !c.is_whitespace()).collect();
        if h.is_empty() || !h.len().is_multiple_of(2) {
            return None;
        }
        let bytes: Option<Vec<u8>> = (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok()).collect();
        return bytes.map(Query::Bytes);
    }
    (!q.is_empty()).then(|| Query::Bytes(q.as_bytes().to_vec()))
}

fn log(s: &str) {
    rt::log(&format!("hexview: {s}"));
}

fn cli_dump(args: &[String]) -> i32 {
    let (Some(path), Some(off), Some(len)) = (args.get(1), args.get(2).and_then(|s| s.parse::<u64>().ok()), args.get(3).and_then(|s| s.parse::<u64>().ok()))
    else {
        rt::println!("usage: hexview --dump FILE OFFSET LEN");
        return 2;
    };
    let mut src = match Source::open(path) {
        Ok(s) => s,
        Err(e) => {
            log(&format!("refused: {e}"));
            return 1;
        }
    };
    let mut o = off / 16 * 16;
    while o < (off + len).min(src.size) {
        rt::println!("{}", row_text(&mut src, o));
        o += 16;
    }
    log(&format!("dumped {} of {} bytes", len.min(src.size.saturating_sub(off)), src.size));
    0
}

const WIN_W: i32 = 760;
const WIN_H: i32 = 560;
const TOP: i32 = 64;
const ROW_H: i32 = 22;

fn main() -> i32 {
    let args = rt::args();
    if args.first().map(|s| s.as_str()) == Some("--dump") {
        return cli_dump(&args);
    }
    let mut src: Option<Source> = None;
    let mut error = String::new();
    let open = |p: &str, src: &mut Option<Source>, error: &mut String| match Source::open(p) {
        Ok(s) => {
            log(&format!("opened {} ({} bytes)", p, s.size));
            *src = Some(s);
            error.clear();
        }
        Err(e) => *error = e,
    };
    if let Some(p) = args.first() {
        open(p, &mut src, &mut error);
    }
    let mut open_btn = Button::new(16, 14, 90, 34, &tr("Open…"));
    let mut search = TextBox::new(116, 14, 360, 34).with_placeholder(&tr("Find text, 0x bytes or @offset"));
    let mut bar = ScrollBar::new(Rect::new(WIN_W - 16, TOP, 12, WIN_H - TOP - 8));
    let mut top: u64 = 0;
    let mut mark: Option<(u64, usize)> = None;
    let rows = ((WIN_H - TOP - 8) / ROW_H) as u64;
    let mut win = Window::new(&tr("Hex Viewer"), WIN_W, WIN_H);
    ui::App::run(&mut win, |win, e| {
        if e.kind == ev::KEY_DOWN && e.code == key::ESCAPE {
            return false;
        }
        if (open_btn.event(e) || ui::is_ctrl(e, b'o'))
            && let Some(p) = ui::dialog::open_file(&tr("Open a file"), "/home", &[])
        {
            open(&p, &mut src, &mut error);
            top = 0;
            mark = None;
        }
        let total_rows = src.as_ref().map_or(0, |s| s.size.div_ceil(16));
        let max_top = total_rows.saturating_sub(rows);
        if e.kind == ev::KEY_DOWN && e.code == key::ENTER && search.focused {
            if let (Some(s), Some(q)) = (src.as_mut(), parse_query(search.text())) {
                match q {
                    Query::Offset(o) if o < s.size => {
                        top = (o / 16).min(max_top);
                        mark = Some((o, 1));
                    }
                    Query::Offset(o) => error = format!("{} {o:#x}", tr("Past the end:")),
                    Query::Bytes(b) => {
                        let from = mark.map_or(0, |m| m.0 + 1);
                        match s.find(&b, from).or_else(|| s.find(&b, 0)) {
                            Some(o) => {
                                top = (o / 16).saturating_sub(2).min(max_top);
                                mark = Some((o, b.len()));
                                error.clear();
                                log(&format!("found {} bytes at {o:#x}", b.len()));
                            }
                            None => error = tr("Not found"),
                        }
                    }
                }
            }
        } else {
            search.event(e);
        }
        match e.kind {
            ev::WHEEL => top = (top as i64 + e.code as i32 as i64 * 3).clamp(0, max_top as i64) as u64,
            ev::KEY_DOWN if !search.focused || matches!(e.code, key::DOWN | key::UP) => match e.code {
                key::DOWN => top = (top + 1).min(max_top),
                key::UP => top = top.saturating_sub(1),
                key::HOME => top = 0,
                key::END => top = max_top,
                _ => {}
            },
            _ => {}
        }
        bar.total = total_rows.min(i32::MAX as u64) as i32;
        bar.page = rows as i32;
        bar.pos = top.min(i32::MAX as u64) as i32;
        if bar.event(e) {
            top = bar.pos as u64;
        }
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        open_btn.draw(&mut c, &t);
        search.draw(&mut c, &t);
        if let Some(s) = src.as_mut() {
            let name = s.path.rsplit('/').next().unwrap_or("").to_string();
            ui::text(&mut c, 490, 22, &ui::elide(&format!("{name} · {} bytes", s.size), WIN_W - 510), t.text2);
            let mono = Style::Mono;
            for r in 0..rows {
                let off = (top + r) * 16;
                if off >= s.size {
                    break;
                }
                let y = TOP + r as i32 * ROW_H;
                if let Some((m, n)) = mark
                    && m < off + 16
                    && m + n as u64 > off
                {
                    c.fill_rect(Rect::new(8, y - 2, WIN_W - 32, ROW_H), t.selection);
                }
                let line = row_text(s, off);
                ui::text_styled(&mut c, 14, y, &line, 13.0, mono, if r % 2 == 0 { t.text } else { t.text2 });
            }
        } else {
            ui::text_center(&mut c, Rect::new(0, 200, WIN_W, 40), &tr("Open a file to look inside it"), t.text2);
        }
        if !error.is_empty() {
            ui::text(&mut c, 16, WIN_H - 26, &error, t.danger);
        }
        bar.draw(&mut c, &t);
        true
    })
}
