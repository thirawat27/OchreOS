//! Terminal with the Ochre shell.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key, mods};
use ui::widgets::EditBuf;
use ui::{Px, Style, Window, color, fonts, tr};

rt::entry!(main);

const SIZE: f32 = 13.5;
const MAX_LINES: usize = 3000;

#[derive(Clone)]
struct Line {
    text: String,
    color: u8, // 0 normal, 1 accent, 2 error, 3 dim, 4 dir, 5 ok
}

struct Term {
    lines: Vec<Line>,
    input: EditBuf,
    history: Vec<String>,
    hist_pos: Option<usize>,
    cwd: String,
    scroll: i32,                                   // lines scrolled up from the bottom
    sel: Option<((usize, usize), (usize, usize))>, // (line, byte) start/end of mouse selection
    selecting: bool,
    ping: Option<PingJob>,
    job: Option<Job>,
    /// Text rows and columns that fit the window (the job's terminal size).
    grid: (u16, u16),
}

/// A program running in the foreground on a pseudo-terminal: its output is
/// shown as it arrives and typed lines (or, in raw mode, keys) go to it.
struct Job {
    pid: u32,
    name: String,
    /// The terminal's master end, for typing (a copy of `out`).
    stdin: Option<usize>,
    /// The terminal's master end, for reading the program's output.
    out: usize,
    /// Output after the last newline (shown on the input row, e.g. a prompt).
    pending: String,
    /// Partial UTF-8 sequence at the end of the last read.
    partial: Vec<u8>,
    /// Inside an ANSI escape sequence that is being skipped.
    esc: u8,
}

/// Timer that polls a running job's output.
const JOB_TIMER: u32 = 2;

struct PingJob {
    ip: [u8; 4],
    host: String,
    seq: u16,
    count: u16,
    ok: u16,
}

const BG: u32 = 0x16181d;

fn palette(c: u8, t: &ui::Theme) -> Px {
    match c {
        1 => t.accent_hover,
        2 => color::hex(0xff6b6b),
        3 => color::hex(0x8b93a3),
        4 => color::hex(0x6cb6ff),
        5 => color::hex(0x7ee8a5),
        _ => color::hex(0xe6e8ee),
    }
}

impl Term {
    fn print(&mut self, s: &str, c: u8) {
        for l in s.split('\n') {
            self.lines.push(Line { text: l.replace('\t', "    ").replace('\r', ""), color: c });
        }
        if self.lines.len() > MAX_LINES {
            let n = self.lines.len() - MAX_LINES;
            self.lines.drain(..n);
        }
        self.scroll = 0;
    }
    fn out(&mut self, s: &str) {
        self.print(s, 0);
    }
    fn err(&mut self, s: &str) {
        self.print(s, 2);
    }
    fn prompt(&self) -> String {
        match &self.job {
            Some(j) => j.pending.clone(),
            None => alloc::format!("ochre:{}$ ", self.cwd),
        }
    }
    fn abs(&self, p: &str) -> String {
        if p.starts_with('/') {
            return normalize(p);
        }
        normalize(&rt::fs::join(&self.cwd, p))
    }
}

fn normalize(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            x => parts.push(x),
        }
    }
    alloc::format!("/{}", parts.join("/"))
}

fn errstr(e: isize) -> &'static str {
    abi::err::name(e)
}

fn main() -> i32 {
    let mut win = Window::with_flags("Terminal", -1, -1, 780, 480, abi::win::CENTER | abi::win::RESIZABLE | abi::win::GLASS);
    let mut t = Term {
        lines: Vec::new(),
        input: EditBuf::default(),
        history: Vec::new(),
        hist_pos: None,
        cwd: String::from("/home"),
        scroll: 0,
        sel: None,
        selecting: false,
        ping: None,
        job: None,
        grid: (24, 80),
    };
    let info = rt::sysinfo();
    t.print(&alloc::format!("Ochre OS 0.1 — {} · {} CPUs · {} MB RAM", if info.arch == 1 { "x86_64" } else { "AArch64" }, info.ncpu, info.total_mem >> 20), 1);
    t.print("Type 'help' for a list of commands.", 3);
    t.out("");

    ui::App::run(&mut win, |win, e| {
        // Polling a quiet job must not redraw the window every tick.
        if e.kind == ev::TIMER && e.code == JOB_TIMER && !pump(&mut t) {
            return true;
        }
        // Key releases change nothing: skip the redraw (keeps typing snappy).
        if e.kind == ev::KEY_UP {
            return true;
        }
        handle(win, &mut t, e);
        draw(win, &mut t);
        true
    })
}

fn cell_h() -> i32 {
    fonts().line_height(SIZE)
}

fn text_area(win: &Window) -> Rect {
    Rect::new(14, 10, win.width - 28, win.height - 20)
}

fn visible_rows(win: &Window) -> usize {
    (text_area(win).h / cell_h()).max(1) as usize
}

/// All rows to display: history lines + the prompt line.
fn rows(t: &Term) -> usize {
    t.lines.len() + 1
}

fn first_row(win: &Window, t: &Term) -> usize {
    let vis = visible_rows(win);
    let total = rows(t);
    total.saturating_sub(vis).saturating_sub(t.scroll as usize)
}

fn hit(win: &Window, t: &Term, x: i32, y: i32) -> (usize, usize) {
    let ta = text_area(win);
    let row = (first_row(win, t) + ((y - ta.y).max(0) / cell_h()) as usize).min(t.lines.len().saturating_sub(1));
    let line = t.lines.get(row).map(|l| l.text.as_str()).unwrap_or("");
    (row, fonts().hit_test(line, SIZE, Style::Mono, x - ta.x))
}

fn selected_text(t: &Term) -> String {
    let Some((a, b)) = t.sel else { return String::new() };
    let (s, e) = if a <= b { (a, b) } else { (b, a) };
    let mut out = String::new();
    for (r, line) in t.lines.iter().enumerate().take(e.0 + 1).skip(s.0) {
        let l = &line.text;
        let from = if r == s.0 { s.1.min(l.len()) } else { 0 };
        let to = if r == e.0 { e.1.min(l.len()) } else { l.len() };
        if from < to {
            out.push_str(&l[from..to]);
        }
        if r != e.0 {
            out.push('\n');
        }
    }
    out
}

/// Right click: Copy (with a selection), Paste, Select all, Clear.
fn context_menu(t: &mut Term, e: &Event) {
    let has_sel = !selected_text(t).is_empty();
    let mut acts: Vec<u8> = Vec::new();
    let mut items: Vec<String> = Vec::new();
    if has_sel {
        acts.push(0);
        items.push(tr("Copy"));
    }
    acts.extend([1, 9, 2, 9, 3]);
    items.extend([tr("Paste"), String::from("-"), tr("Select all"), String::from("-"), tr("Clear")]);
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    match ui::popup_menu(e, &refs).map(|i| acts[i]) {
        Some(0) => {
            rt::win::clip_set(&selected_text(t));
            t.sel = None;
        }
        Some(1) => {
            let s = rt::win::clip_get();
            t.input.insert(&s.replace(['\r', '\n'], " "));
        }
        Some(2) => {
            let last = t.lines.len().saturating_sub(1);
            let end = t.lines.last().map_or(0, |l| l.text.len());
            t.sel = Some(((0, 0), (last, end)));
        }
        Some(3) => {
            t.lines.clear();
            t.sel = None;
            t.scroll = 0;
        }
        _ => {}
    }
}

fn handle(win: &mut Window, t: &mut Term, e: &Event) {
    // Keep the job's terminal size in step with the window (SIGWINCH on change).
    let cw = fonts().x_of("M", SIZE, Style::Mono, 1).max(1);
    let grid = (visible_rows(win).min(4096) as u16, (text_area(win).w / cw).clamp(1, 4096) as u16);
    if grid != t.grid {
        t.grid = grid;
        if let Some(j) = &t.job {
            let _ = rt::pty::set_size(j.out, grid.0, grid.1);
        }
    }
    match e.kind {
        ev::KEY_DOWN => {
            let ctrl = e.mods & mods::CTRL != 0;
            let shift = e.mods & mods::SHIFT != 0;
            if ctrl && e.code == key::letter(b'c') && (shift || t.sel.is_some()) {
                let s = selected_text(t);
                if !s.is_empty() {
                    rt::win::clip_set(&s);
                }
                t.sel = None;
                return;
            }
            if t.job.is_some() && job_key(t, e) {
                return;
            }
            if ctrl && e.code == key::letter(b'c') {
                if t.ping.take().is_some() {
                    rt::win::timer_set(1, 0);
                }
                let p = t.prompt();
                t.print(&alloc::format!("{}{}^C", p, t.input.text), 3);
                t.input.set("");
                return;
            }
            if ctrl && e.code == key::letter(b'l') {
                t.lines.clear();
                return;
            }
            if ctrl && shift && e.code == key::letter(b'v') {
                let s = rt::win::clip_get();
                t.input.insert(&s.replace(['\r', '\n'], " "));
                return;
            }
            match e.code {
                key::ENTER | key::KP_ENTER => {
                    let cmd = core::mem::take(&mut t.input.text);
                    t.input.cursor = 0;
                    let p = t.prompt();
                    t.print(&alloc::format!("{}{}", p, cmd), 1);
                    if !cmd.trim().is_empty() {
                        if t.history.last() != Some(&cmd) {
                            t.history.push(cmd.clone());
                        }
                        run(win, t, cmd.trim());
                    }
                    t.hist_pos = None;
                    t.sel = None;
                }
                key::UP => {
                    if t.history.is_empty() {
                        return;
                    }
                    let i = match t.hist_pos {
                        None => t.history.len() - 1,
                        Some(0) => 0,
                        Some(i) => i - 1,
                    };
                    t.hist_pos = Some(i);
                    let h = t.history[i].clone();
                    t.input.set(&h);
                }
                key::DOWN => match t.hist_pos {
                    Some(i) if i + 1 < t.history.len() => {
                        t.hist_pos = Some(i + 1);
                        let h = t.history[i + 1].clone();
                        t.input.set(&h);
                    }
                    _ => {
                        t.hist_pos = None;
                        t.input.set("");
                    }
                },
                key::PAGEUP => t.scroll = (t.scroll + visible_rows(win) as i32 - 1).min(rows(t) as i32),
                key::PAGEDOWN => t.scroll = (t.scroll - visible_rows(win) as i32 + 1).max(0),
                key::TAB => complete(t),
                _ => {
                    t.input.common_key(e, false);
                    t.scroll = 0;
                }
            }
        }
        ev::WHEEL => {
            let d = e.code as i32;
            t.scroll = (t.scroll - d * 3).clamp(0, rows(t).saturating_sub(visible_rows(win)) as i32);
        }
        ev::MOUSE_DOWN if e.code == abi::button::LEFT => {
            let p = hit(win, t, e.x, e.y);
            let line = t.lines.get(p.0).map(|l| l.text.as_str()).unwrap_or("");
            match ui::click_count(e) {
                2 => {
                    let (a, b) = ui::wordbreak::word_at_caret(line, p.1, ui::dict());
                    t.sel = Some(((p.0, a), (p.0, b)));
                }
                3 => t.sel = Some(((p.0, 0), (p.0, line.len()))),
                _ => {
                    t.sel = Some((p, p));
                    t.selecting = true;
                }
            }
        }
        ev::MOUSE_DOWN if e.code == abi::button::RIGHT => context_menu(t, e),
        ev::MOUSE_MOVE if t.selecting => {
            let p = hit(win, t, e.x, e.y);
            if let Some((a, _)) = t.sel {
                t.sel = Some((a, p));
            }
        }
        ev::MOUSE_UP => {
            t.selecting = false;
            if let Some((a, b)) = t.sel
                && a == b
            {
                t.sel = None;
            }
        }
        ev::TIMER if e.code == 1 => ping_tick(t),
        ev::CHILD_EXIT if t.job.as_ref().is_some_and(|j| j.pid == e.code) => job_exited(t, e.x),
        _ => {}
    }
}

const COMMANDS: [&str; 37] = [
    "help", "ps", "kill", "run", "ls", "cat", "mem", "uptime", "echo", "clear", "dmesg", "cd", "pwd", "mkdir", "rm", "mv", "cp", "touch", "write", "date",
    "df", "ping", "http", "ip", "uname", "power", "history", "shutdown", "reboot", "lang", "theme", "open", "exit", "tz", "res", "ln", "readlink",
];

fn complete(t: &mut Term) {
    let s = t.input.text.clone();
    let (head, last) = match s.rfind(' ') {
        Some(i) => (&s[..=i], &s[i + 1..]),
        None => ("", s.as_str()),
    };
    let mut cands: Vec<String> = Vec::new();
    if head.is_empty() {
        cands = COMMANDS.iter().filter(|c| c.starts_with(last)).map(|c| c.to_string()).collect();
    } else {
        let (dir, prefix) = match last.rfind('/') {
            Some(i) => (&last[..=i], &last[i + 1..]),
            None => ("", last),
        };
        let path = if dir.is_empty() { t.cwd.clone() } else { t.abs(dir) };
        for d in rt::fs::read_dir(&path).unwrap_or_default() {
            if d.name().starts_with(prefix) {
                cands.push(alloc::format!("{}{}{}", dir, d.name(), if d.is_dir != 0 { "/" } else { "" }));
            }
        }
    }
    if cands.len() == 1 {
        let tail = if head.is_empty() { " " } else { "" };
        t.input.set(&alloc::format!("{}{}{}", head, cands[0], tail));
    } else if cands.len() > 1 {
        let p = t.prompt();
        t.print(&alloc::format!("{}{}", p, s), 1);
        t.out(&cands.join("  "));
        // common prefix
        let mut pre = cands[0].clone();
        for c in &cands {
            while !c.starts_with(&pre) {
                pre.pop();
            }
        }
        t.input.set(&alloc::format!("{}{}", head, pre));
    }
}

fn run(win: &mut Window, t: &mut Term, line: &str) {
    let args: Vec<&str> = line.split_whitespace().collect();
    let cmd = args[0];
    let rest = line[cmd.len()..].trim_start();
    match cmd {
        "help" => {
            t.print("Commands:", 1);
            for (c, d) in [
                ("help", "show this help"),
                ("ls [-l] [dir]", "list files (-l: permissions and owners)"),
                ("cd <dir> / pwd", "change / show directory"),
                ("cat <file>", "print a file"),
                ("write <file> <text>", "write text to a file"),
                ("mkdir, rm [-r], mv, cp, touch", "manage files"),
                ("ln -s <target> <link>, readlink", "symbolic links"),
                ("chmod <mode> <file>, chown <user> <file>", "permissions and owners"),
                ("whoami, id, passwd", "your account; set your password"),
                ("sudo <program> [args]", "run a program as root (asks your password)"),
                ("ps", "list processes"),
                ("kill [-SIG] <pid>", "send a signal (default TERM; -9 ends at once)"),
                ("run <app> [args]", "start an app in the background (e.g. run notepad)"),
                ("<program> [args]", "run a program here and show its output"),
                ("  Ctrl+C / Ctrl+D", "stop the program / end its input"),
                ("open <file>", "open a file with its app"),
                ("mem, df, uptime, uname, power", "system information"),
                ("dmesg", "kernel log"),
                ("date, tz <+7>", "date and time zone"),
                ("ip, ping|ping6 <host>, http get <http(s)://url>", "networking"),
                ("lang en|th, theme light|dark", "appearance"),
                ("res [WxH]", "show or set the screen resolution"),
                ("echo, clear, history", ""),
                ("shutdown, reboot, exit", ""),
            ] {
                t.out(&alloc::format!("  {:<34} {}", c, d));
            }
        }
        "clear" => t.lines.clear(),
        "exit" => rt::proc::exit(0),
        "echo" => t.out(rest),
        "pwd" => {
            let c = t.cwd.clone();
            t.out(&c);
        }
        "history" => {
            let h: Vec<String> = t.history.iter().enumerate().map(|(i, h)| alloc::format!("{:4}  {}", i + 1, h)).collect();
            for l in h {
                t.out(&l);
            }
        }
        "cd" => {
            let p = t.abs(args.get(1).copied().unwrap_or("/home"));
            match rt::fs::stat(&p) {
                Ok(s) if s.is_dir != 0 => t.cwd = p,
                Ok(_) => t.err(&alloc::format!("cd: {}: not a directory", p)),
                Err(e) => t.err(&alloc::format!("cd: {}: {}", p, errstr(e))),
            }
        }
        "ls" => {
            // `ls -l` adds permissions and owners.
            let long = args.get(1) == Some(&"-l");
            let p = t.abs(args.get(if long { 2 } else { 1 }).copied().unwrap_or("."));
            match rt::fs::read_dir(&p) {
                Ok(mut v) => {
                    v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name().cmp(b.name())));
                    let mut names: Vec<(u32, String)> = Vec::new();
                    let mut owner = |uid: u32| -> String {
                        if let Some((_, n)) = names.iter().find(|(u, _)| *u == uid) {
                            return n.clone();
                        }
                        let n = rt::user::name_of(uid).unwrap_or_else(|_| alloc::format!("{}", uid));
                        names.push((uid, n.clone()));
                        n
                    };
                    for d in v {
                        let full = rt::fs::join(&p, d.name());
                        if long {
                            let Ok(s) = rt::fs::lstat(&full) else { continue };
                            let kind = if s.is_link != 0 {
                                String::from("l") + &rt::user::mode_string(s.mode, false)[1..]
                            } else {
                                rt::user::mode_string(s.mode, s.is_dir != 0)
                            };
                            let size = if s.is_dir != 0 { String::from("-") } else { ui::dialog::human_size(s.size) };
                            let name = if s.is_link != 0 {
                                alloc::format!("{} -> {}", d.name(), rt::fs::read_link(&full).unwrap_or_default())
                            } else {
                                String::from(d.name())
                            };
                            t.out(&alloc::format!("  {} {:<8} {:<8} {:>10}  {}", kind, owner(s.uid), owner(s.gid), size, name));
                            continue;
                        }
                        if rt::fs::lstat(&full).is_ok_and(|s| s.is_link != 0) {
                            let target = rt::fs::read_link(&full).unwrap_or_default();
                            t.print(&alloc::format!("  {} -> {}", d.name(), target), 3);
                        } else if d.is_dir != 0 {
                            t.print(&alloc::format!("  {:<36} <dir>", alloc::format!("{}/", d.name())), 4);
                        } else {
                            t.out(&alloc::format!("  {:<36} {:>10}", d.name(), ui::dialog::human_size(d.size)));
                        }
                    }
                }
                Err(e) => t.err(&alloc::format!("ls: {}: {}", p, errstr(e))),
            }
        }
        "ln" => {
            // ln -s TARGET LINK (only symbolic links; the target is stored as written).
            let (Some(&"-s"), Some(target), Some(link)) = (args.get(1), args.get(2), args.get(3)) else {
                return t.err("usage: ln -s <target> <link>");
            };
            let l = t.abs(link);
            match rt::fs::symlink(target, &l) {
                Ok(()) => rt::println!("terminal: ln {} -> {}: ok", l, target),
                Err(e) => {
                    rt::println!("terminal: ln {} -> {}: {}", l, target, errstr(e));
                    t.err(&alloc::format!("ln: {}: {}", l, errstr(e)))
                }
            }
        }
        "readlink" => {
            let Some(a) = args.get(1) else { return t.err("usage: readlink <link>") };
            let l = t.abs(a);
            match rt::fs::read_link(&l) {
                Ok(target) => t.out(&target),
                Err(e) => t.err(&alloc::format!("readlink: {}: {}", l, errstr(e))),
            }
        }
        "cat" => {
            for a in &args[1..] {
                let p = t.abs(a);
                match rt::fs::read(&p) {
                    Ok(d) => {
                        let s = String::from_utf8_lossy(&d).into_owned();
                        t.out(s.trim_end_matches('\n'));
                    }
                    Err(e) => t.err(&alloc::format!("cat: {}: {}", p, errstr(e))),
                }
            }
        }
        "write" => {
            if args.len() < 2 {
                t.err("usage: write <file> <text>");
                return;
            }
            let p = t.abs(args[1]);
            let txt = rest[args[1].len()..].trim_start();
            let mut d = String::from(txt);
            d.push('\n');
            if let Err(e) = rt::fs::write(&p, d.as_bytes()) {
                t.err(&alloc::format!("write: {}", errstr(e)));
            }
        }
        "touch" => {
            for a in &args[1..] {
                let p = t.abs(a);
                if !rt::fs::exists(&p)
                    && let Err(e) = rt::fs::write(&p, b"")
                {
                    t.err(&alloc::format!("touch: {}: {}", p, errstr(e)));
                }
            }
        }
        "mkdir" => {
            for a in &args[1..] {
                let p = t.abs(a);
                if let Err(e) = rt::fs::mkdir(&p) {
                    t.err(&alloc::format!("mkdir: {}: {}", p, errstr(e)));
                }
            }
        }
        "rm" => {
            let recursive = args.contains(&"-r");
            for a in args[1..].iter().filter(|a| **a != "-r") {
                let p = t.abs(a);
                let r = if recursive { rt::fs::remove_all(&p) } else { rt::fs::remove(&p) };
                if let Err(e) = r {
                    t.err(&alloc::format!("rm: {}: {}", p, errstr(e)));
                }
            }
        }
        "mv" | "cp" => {
            if args.len() != 3 {
                t.err(&alloc::format!("usage: {} <from> <to>", cmd));
                return;
            }
            let from = t.abs(args[1]);
            let mut to = t.abs(args[2]);
            if rt::fs::stat(&to).map(|s| s.is_dir != 0).unwrap_or(false) {
                to = rt::fs::join(&to, from.rsplit('/').next().unwrap_or(""));
            }
            let r = if cmd == "cp" {
                rt::fs::copy(&from, &to)
            } else {
                rt::fs::rename(&from, &to)
                    .or_else(|e| if e == -abi::err::EXDEV { rt::fs::copy(&from, &to).and_then(|_| rt::fs::remove_all(&from)) } else { Err(e) })
            };
            if let Err(e) = r {
                t.err(&alloc::format!("{}: {}", cmd, errstr(e)));
            }
        }
        "ps" => {
            t.print(&alloc::format!("{:>5} {:>5} {:<16} {:>4} {:>8} {:>9} {:<7}", "PID", "PPID", "NAME", "CPU", "MEM", "TIME", "STATE"), 1);
            for p in rt::proc::ps() {
                let st = ["running", "ready", "sleep", "exiting"].get(p.state as usize).copied().unwrap_or("?");
                t.out(&alloc::format!("{:>5} {:>5} {:<16} {:>4} {:>6}KB {:>7}ms {:<7}", p.pid, p.ppid, p.name(), p.cpu, p.mem_kb, p.cpu_ms, st));
            }
        }
        "kill" => {
            // kill [-SIGNAL] PID...: SIGTERM by default; -9, -KILL, -SIGINT etc.
            let (s, pids) = match args.get(1) {
                Some(a) if a.starts_with('-') => match parse_signal(&a[1..]) {
                    Some(s) => (s, &args[2..]),
                    None => return t.err(&alloc::format!("kill: unknown signal '{}'", &a[1..])),
                },
                _ => (abi::sig::TERM, &args[1..]),
            };
            if pids.is_empty() {
                return t.err("usage: kill [-SIGNAL] <pid>...");
            }
            for a in pids {
                match a.parse::<u32>() {
                    Ok(pid) => match rt::signal::send(pid, s) {
                        Ok(()) => {
                            rt::println!("terminal: kill {} {}: ok", abi::sig::name(s), pid);
                            t.print(&alloc::format!("sent {} to {}", abi::sig::name(s), pid), 5)
                        }
                        Err(e) => {
                            rt::println!("terminal: kill {} {}: {}", abi::sig::name(s), pid, errstr(e));
                            t.err(&alloc::format!("kill: {}: {}", pid, errstr(e)))
                        }
                    },
                    Err(_) => t.err(&alloc::format!("kill: invalid pid '{}'", a)),
                }
            }
        }
        "run" | "open" => {
            if args.len() < 2 {
                t.err(&alloc::format!("usage: {} <app|file> [args]", cmd));
                return;
            }
            let (app, aargs): (String, Vec<String>) = if cmd == "open" {
                let p = t.abs(args[1]);
                let n = p.to_ascii_lowercase();
                let app = if n.ends_with(".png") || n.ends_with(".bmp") {
                    "imageview"
                } else if n.ends_with(".wav") {
                    "wavplay"
                } else if n.ends_with(".html") || n.ends_with(".htm") {
                    "browser"
                } else {
                    "notepad"
                };
                (app.to_string(), alloc::vec![p])
            } else {
                let a = args[1];
                let path = if a.contains('/') { t.abs(a) } else { a.to_string() };
                (path, split_args(rest).into_iter().skip(1).collect())
            };
            let av: Vec<&str> = aargs.iter().map(|s| s.as_str()).collect();
            match rt::proc::spawn_ex(&app, &av, &t.cwd, [-1; 3]) {
                Ok(pid) => t.print(&alloc::format!("started {} (pid {})", app, pid), 5),
                Err(e) => t.err(&alloc::format!("{}: {}: {}", cmd, app, errstr(e))),
            }
        }
        "mem" => {
            let i = rt::sysinfo();
            let used = i.total_mem - i.free_mem;
            t.out(&alloc::format!("Memory: {} MB used / {} MB total ({} MB free)", used >> 20, i.total_mem >> 20, i.free_mem >> 20));
            t.out(&alloc::format!("Kernel heap in use: {} KB", i.kernel_heap >> 10));
            let pct = (used * 40 / i.total_mem.max(1)) as usize;
            t.print(&alloc::format!("[{}{}]", "#".repeat(pct), ".".repeat(40 - pct)), 1);
        }
        "uptime" => {
            let ms = rt::time::uptime_ms();
            let s = ms / 1000;
            t.out(&alloc::format!("up {}h {}m {}s, {} processes", s / 3600, (s / 60) % 60, s % 60, rt::proc::ps().len()));
        }
        "uname" => {
            let i = rt::sysinfo();
            let v = core::str::from_utf8(&i.version).unwrap_or("").trim_end_matches('\0').to_string();
            t.out(&alloc::format!("{} {} ({} CPUs)", v, if i.arch == 1 { "x86_64" } else { "aarch64" }, i.ncpu));
        }
        "power" => {
            let p = rt::power_info();
            if p.objects == 0 {
                t.out("power: no ACPI tables (power button, battery and lid unknown)");
                return;
            }
            let battery = match (p.batteries, p.percent, p.battery_state) {
                (0, _, _) => String::from("no battery"),
                (_, 255, _) => String::from("battery (charge unknown)"),
                (_, pct, s) => alloc::format!("battery {}%{}", pct, ["", ", charging", ", discharging"][s.min(2) as usize]),
            };
            let ac = ["", ", AC adapter plugged in", ", AC adapter unplugged"][p.ac.min(2) as usize];
            let lid = ["", ", lid open", ", lid closed"][p.lid.min(2) as usize];
            let button = if p.power_button != 0 { "power button shuts down" } else { "no power button" };
            t.out(&alloc::format!("power: {}{}{}; {} ({} ACPI objects)", battery, ac, lid, button, p.objects));
            rt::println!("terminal: power: {} objects, button {}, batteries {}", p.objects, p.power_button, p.batteries);
        }
        "date" => {
            let (y, mo, d, h, mi, s) = rt::time::civil(rt::time::local_secs());
            let tz = rt::config_get(abi::config::TZ_OFFSET);
            t.out(&alloc::format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC{:+}:{:02}", y, mo, d, h, mi, s, tz / 60, (tz % 60).abs()));
        }
        "tz" => match args.get(1).and_then(|v| v.trim_start_matches('+').parse::<i64>().ok()) {
            Some(h) => {
                let _ = rt::config_set(abi::config::TZ_OFFSET, h * 60);
                t.out(&alloc::format!("time zone set to UTC{:+}", h));
            }
            None => t.err("usage: tz <hours, e.g. +7>"),
        },
        "dmesg" => {
            let log = rt::dmesg();
            let lines: Vec<&str> = log.lines().collect();
            let skip = lines.len().saturating_sub(400);
            for l in &lines[skip..] {
                t.print(l, 3);
            }
        }
        "df" => {
            let m = rt::fs::mounts();
            t.print(&alloc::format!("{:<10} {:<12} {}", "MOUNT", "DEVICE", "TYPE"), 1);
            for l in m.lines() {
                let p: Vec<&str> = l.split_whitespace().collect();
                if p.len() == 3 {
                    t.out(&alloc::format!("{:<10} {:<12} {}", p[0], p[1], p[2]));
                }
            }
        }
        "ip" => {
            let i = rt::net::info();
            if i.up == 0 {
                t.err("network: no network card");
                return;
            }
            let d = core::str::from_utf8(&i.driver).unwrap_or("").trim_end_matches('\0').to_string();
            t.out(&alloc::format!(
                "interface: {} mac {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                d,
                i.mac[0],
                i.mac[1],
                i.mac[2],
                i.mac[3],
                i.mac[4],
                i.mac[5]
            ));
            if i.has_ip != 0 {
                t.out(&alloc::format!("address:   {}/{}", rt::net::fmt_ip(i.ip), i.prefix));
                t.out(&alloc::format!("gateway:   {}", rt::net::fmt_ip(i.gateway)));
                t.out(&alloc::format!("dns:       {}", rt::net::fmt_ip(i.dns)));
            } else {
                t.out("address:   (waiting for DHCP)");
            }
            t.out(&alloc::format!("packets:   rx {} tx {}", i.rx_packets, i.tx_packets));
            let i6 = rt::net::info6();
            for n in 0..(i6.count as usize).min(i6.addrs.len()) {
                t.out(&alloc::format!("inet6:     {}/{}", rt::net::fmt_ip6(i6.addrs[n]), i6.prefix[n]));
            }
            if i6.flags & abi::NET6_ROUTER != 0 {
                t.out(&alloc::format!("router6:   {}", rt::net::fmt_ip6(i6.router)));
            }
        }
        "ping6" => {
            // ICMPv6 echo: a host name (AAAA record) or an IPv6 address.
            let Some(host) = args.get(1) else {
                t.err("usage: ping6 <host> [count]");
                return;
            };
            let count: u16 = args.get(2).and_then(|c| c.parse().ok()).unwrap_or(4).min(100);
            let ip = match rt::net::resolve_any(host) {
                Ok(rt::net::Addr::V6(ip)) => ip,
                Ok(_) => return t.err(&alloc::format!("ping6: {}: no IPv6 address", host)),
                Err(e) => return t.err(&alloc::format!("ping6: {}: {}", host, errstr(e))),
            };
            t.out(&alloc::format!("PING6 {} ({})", host, rt::net::fmt_ip6(ip)));
            let mut ok = 0;
            for seq in 0..count {
                match rt::net::ping6(ip, seq, 1000) {
                    Ok(us) => {
                        ok += 1;
                        t.out(&alloc::format!("reply from {}: seq={} time={}.{:03} ms", rt::net::fmt_ip6(ip), seq, us / 1000, us % 1000));
                    }
                    Err(e) => t.err(&alloc::format!("seq={}: {}", seq, errstr(e))),
                }
            }
            t.print(&alloc::format!("--- {} ping6 statistics: {} sent, {} received ---", host, count, ok), 1);
        }
        "ping" => {
            let Some(host) = args.get(1) else {
                t.err("usage: ping <host> [count]");
                return;
            };
            let count = args.get(2).and_then(|c| c.parse().ok()).unwrap_or(4);
            match rt::net::resolve(host) {
                Ok(ip) => {
                    t.out(&alloc::format!("PING {} ({})", host, rt::net::fmt_ip(ip)));
                    t.ping = Some(PingJob { ip, host: host.to_string(), seq: 0, count, ok: 0 });
                    ping_tick(t);
                    rt::win::timer_set(1, 1000);
                }
                Err(e) => t.err(&alloc::format!("ping: {}: {}", host, errstr(e))),
            }
        }
        "http" => {
            let url = if args.get(1) == Some(&"get") { args.get(2) } else { args.get(1) };
            let Some(url) = url else {
                t.err("usage: http get <url>");
                return;
            };
            t.print(&alloc::format!("GET {}", url), 3);
            // Pick up certificates added to /home/certs since the last request.
            rt::net::tls_reload_trust();
            draw(win, t);
            win.present();
            match rt::http::get(url) {
                Ok(r) => {
                    if r.url != *url {
                        t.print(&alloc::format!("-> {}", r.url), 3);
                    }
                    rt::println!("terminal: http: {} -> {} {} bytes, {}", r.url, r.status, r.body.len(), r.secure.map(|i| i.version).unwrap_or("not secure"));
                    match r.secure {
                        Some(i) => t.print(&alloc::format!("secure: {}, {}, certificate verified", i.version, i.suite), 5),
                        None => t.print("not secure (plain HTTP)", 3),
                    }
                    t.print(r.head.lines().next().unwrap_or(""), if r.status < 400 { 5 } else { 2 });
                    let body = r.body;
                    let s = String::from_utf8_lossy(&body).into_owned();
                    let lines: Vec<&str> = s.lines().collect();
                    for l in lines.iter().take(200) {
                        t.out(l);
                    }
                    if lines.len() > 200 {
                        t.print(&alloc::format!("... ({} more lines, {} bytes total)", lines.len() - 200, body.len()), 3);
                    }
                }
                Err(e) => {
                    rt::println!("terminal: http: {}: {}", url, e);
                    t.err(&alloc::format!("http: {}", e));
                }
            }
        }
        "lang" => {
            let v = match args.get(1) {
                Some(&"th") => 1,
                Some(&"en") => 0,
                _ => {
                    t.err("usage: lang en|th");
                    return;
                }
            };
            let _ = rt::config_set(abi::config::LANGUAGE, v);
            save_setting("language", v);
        }
        "theme" => {
            let cur = rt::config_get(abi::config::THEME);
            let v = match args.get(1) {
                Some(&"dark") => cur | 1,
                Some(&"light") => cur & !1,
                _ => {
                    t.err("usage: theme light|dark");
                    return;
                }
            };
            let _ = rt::config_set(abi::config::THEME, v);
            save_setting("theme", v);
        }
        "res" => {
            let cur = rt::config_get(abi::config::RESOLUTION);
            let Some(arg) = args.get(1) else {
                t.out(&alloc::format!("{}x{}", cur >> 16, cur & 0xffff));
                return;
            };
            let parsed = arg.split_once('x').and_then(|(w, h)| Some((w.parse::<i64>().ok()?, h.parse::<i64>().ok()?)));
            let Some((w, h)) = parsed else {
                t.err("usage: res <width>x<height>, e.g. res 1024x768");
                return;
            };
            match rt::config_set(abi::config::RESOLUTION, (w << 16) | h) {
                Ok(()) => {
                    rt::println!("terminal: res {}x{}: ok", w, h);
                    t.out(&alloc::format!("resolution set to {}x{}", w, h))
                }
                Err(e) => {
                    rt::println!("terminal: res {}x{}: refused", w, h);
                    t.err(&alloc::format!("res: {}x{}: {}", w, h, errstr(e)))
                }
            }
        }
        "shutdown" => rt::shutdown(),
        "reboot" => rt::reboot(),
        _ => {
            // Run it as a program in the foreground.
            let words = split_args(line);
            let av: Vec<&str> = words.iter().skip(1).map(|s| s.as_str()).collect();
            let path = if cmd.contains('/') { t.abs(cmd) } else { cmd.to_string() };
            match launch(t, &path, &av) {
                Ok(()) => {}
                Err(e) if e == -abi::err::ENOENT => t.err(&alloc::format!("{}: command not found (try 'help')", cmd)),
                Err(e) => t.err(&alloc::format!("{}: {}", cmd, errstr(e))),
            }
        }
    }
}

/// Split a command line into words like a shell: whitespace separates,
/// '...' and "..." quote, a backslash escapes the next character.
fn split_args(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
                in_word = true;
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    out.push(core::mem::take(&mut cur));
                    in_word = false;
                }
            }
            (None, c) => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    out
}

/// Start a program as the foreground job on a new pseudo-terminal.
fn launch(t: &mut Term, path: &str, args: &[&str]) -> Result<(), isize> {
    if t.job.is_some() {
        return Err(-abi::err::EBUSY);
    }
    let (m, s) = rt::pty::open(rt::pty::MASTER_NONBLOCK)?;
    // A terminal as programs expect it: lines typed here come back through
    // the terminal's echo; a program that turns echo off (a password prompt)
    // gets input that is masked here and never shown.
    let _ = rt::pty::set_size(m, t.grid.0, t.grid.1);
    let keys = match rt::fs::dup(m) {
        Ok(k) => k,
        Err(e) => {
            rt::fs::close_fd(m);
            rt::fs::close_fd(s);
            return Err(e);
        }
    };
    let r = rt::proc::spawn_ex(path, args, &t.cwd, [s as i32, s as i32, s as i32]);
    // The child holds its own reference to the slave end.
    rt::fs::close_fd(s);
    match r {
        Ok(pid) => {
            // Ctrl+C, resizes and closing the window reach this program.
            let _ = rt::pty::set_foreground(m, pid);
            let name = String::from(path.rsplit('/').next().unwrap_or(path));
            t.job = Some(Job { pid, name, stdin: Some(keys), out: m, pending: String::new(), partial: Vec::new(), esc: 0 });
            rt::win::timer_set(JOB_TIMER, 30);
            Ok(())
        }
        Err(e) => {
            rt::fs::close_fd(keys);
            rt::fs::close_fd(m);
            Err(e)
        }
    }
}

/// Whether the running program reads a line with echo off (a password).
fn secret_input(t: &Term) -> bool {
    t.job.as_ref().and_then(|j| j.stdin).is_some_and(|fd| rt::pty::mode(fd).is_ok_and(|m| m & rt::pty::ECHO == 0 && m & rt::pty::ICANON != 0))
}

/// Bytes a key sends to a program that reads raw keys (`ICANON` off).
fn raw_key_bytes(e: &Event) -> Vec<u8> {
    let ctrl = e.mods & mods::CTRL != 0;
    let seq: &[u8] = match e.code {
        key::ENTER | key::KP_ENTER => b"\r",
        key::BACKSPACE => b"\x7f",
        key::TAB => b"\t",
        key::ESCAPE => b"\x1b",
        key::UP => b"\x1b[A",
        key::DOWN => b"\x1b[B",
        key::RIGHT => b"\x1b[C",
        key::LEFT => b"\x1b[D",
        key::HOME => b"\x1b[H",
        key::END => b"\x1b[F",
        key::DELETE => b"\x1b[3~",
        c if ctrl && (key::A..key::A + 26).contains(&c) => return alloc::vec![(c - key::A + 1) as u8],
        _ => b"",
    };
    if !seq.is_empty() {
        return seq.to_vec();
    }
    match char::from_u32(e.ch) {
        Some(ch) if e.ch != 0 => {
            let mut b = [0u8; 4];
            ch.encode_utf8(&mut b).as_bytes().to_vec()
        }
        _ => Vec::new(),
    }
}

/// A signal given as a number (`9`) or a name (`KILL`, `SIGKILL`, `kill`).
fn parse_signal(s: &str) -> Option<u32> {
    if let Ok(n) = s.parse::<u32>() {
        return (1..=abi::sig::MAX).contains(&n).then_some(n);
    }
    let up = s.to_ascii_uppercase();
    let name = up.strip_prefix("SIG").unwrap_or(&up);
    (1..=abi::sig::MAX).find(|&n| abi::sig::name(n) != "signal" && &abi::sig::name(n)[3..] == name)
}

/// Keys while a job runs. Returns true if the key was consumed.
fn job_key(t: &mut Term, e: &Event) -> bool {
    let ctrl = e.mods & mods::CTRL != 0;
    let Some(j) = t.job.as_mut() else { return false };
    // A program that switched the terminal to raw mode gets every key as typed.
    if let Some(fd) = j.stdin
        && rt::pty::mode(fd).is_ok_and(|m| m & rt::pty::ICANON == 0)
    {
        let b = raw_key_bytes(e);
        if !b.is_empty() {
            let _ = rt::fs::write_fd(fd, &b);
        }
        return true;
    }
    if ctrl && e.code == key::letter(b'c') {
        // Through the terminal: SIGINT to the program, which may catch it.
        let keys = j.stdin;
        let echo = keys.is_some_and(|fd| rt::pty::mode(fd).is_ok_and(|m| m & rt::pty::ECHO != 0));
        if echo {
            // The terminal echoes "^C" and a newline after what was typed.
            j.pending.push_str(&t.input.text);
        } else {
            let line = alloc::format!("{}^C", j.pending);
            j.pending.clear();
            t.print(&line, 3);
        }
        if let Some(fd) = keys {
            let _ = rt::fs::write_fd(fd, b"\x03");
        }
        t.input.set("");
        return true;
    }
    if ctrl && e.code == key::letter(b'd') {
        // End of input (the line typed so far goes first).
        if let Some(fd) = j.stdin {
            let mut b = core::mem::take(&mut t.input.text).into_bytes();
            t.input.cursor = 0;
            b.push(0x04);
            let _ = rt::fs::write_fd(fd, &b);
        }
        return true;
    }
    if e.code == key::ENTER || e.code == key::KP_ENTER {
        let text = core::mem::take(&mut t.input.text);
        t.input.cursor = 0;
        let mut data = text.into_bytes();
        data.push(b'\n');
        // The line appears through the terminal's echo (none for a password).
        let sent = match j.stdin {
            Some(fd) => rt::fs::write_fd(fd, &data).map(|n| n == data.len()).unwrap_or(false),
            None => false,
        };
        if !sent {
            t.err("(input not delivered: the program's input is closed or full)");
        }
        return true;
    }
    false
}

/// Show what the running job wrote since the last call. Returns false
/// when there was nothing to read.
fn pump(t: &mut Term) -> bool {
    let mut buf = [0u8; 4096];
    let mut got = false;
    // A bounded amount per tick keeps the window responsive.
    for _ in 0..16 {
        let Some(j) = t.job.as_mut() else { return got };
        let n = match rt::fs::read_fd(j.out, &mut buf) {
            Ok(n) if n > 0 => n,
            _ => return got, // nothing now (EAGAIN) or end of output
        };
        got = true;
        let mut bytes = core::mem::take(&mut j.partial);
        bytes.extend_from_slice(&buf[..n]);
        // Keep an incomplete UTF-8 sequence for the next read.
        let valid = match core::str::from_utf8(&bytes) {
            Ok(_) => bytes.len(),
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => bytes.len(),
        };
        j.partial = bytes.split_off(valid);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let mut done: Vec<String> = Vec::new();
        for c in text.chars() {
            // Skip ANSI escape sequences (colours, cursor movement).
            match (j.esc, c) {
                (0, '\x1b') => j.esc = 1,
                (1, '[') => j.esc = 2,
                (1, _) => j.esc = 0,
                (2, c) if ('\x40'..='\x7e').contains(&c) => j.esc = 0,
                (2, _) => {}
                (_, '\n') => done.push(core::mem::take(&mut j.pending)),
                (_, '\r') => {}
                (_, '\x08') => {
                    j.pending.pop();
                }
                (_, c) if c >= ' ' || c == '\t' => j.pending.push(c),
                _ => {}
            }
        }
        for l in done {
            t.print(&l, 0);
        }
    }
    got
}

/// The job's process ended: show the rest of its output and the status.
fn job_exited(t: &mut Term, code: i32) {
    rt::win::timer_set(JOB_TIMER, 0);
    // All writers are gone now, so this reads up to end of file.
    for _ in 0..64 {
        if !pump(t) {
            break;
        }
    }
    let Some(j) = t.job.take() else { return };
    if !j.pending.is_empty() {
        t.print(&j.pending, 0);
    }
    if let Some(fd) = j.stdin {
        rt::fs::close_fd(fd);
    }
    rt::fs::close_fd(j.out);
    match code {
        0 => {}
        c if c <= -100 => t.err(&alloc::format!("{}: crashed ({})", j.name, crash_name(-(c + 100)))),
        -9 => t.print(&alloc::format!("{}: killed", j.name), 3),
        c => t.err(&alloc::format!("{}: exit status {}", j.name, c)),
    }
}

fn crash_name(kind: i32) -> &'static str {
    abi::fault::name(kind)
}

fn save_setting(k: &str, v: i64) {
    rt::settings::store(k, v);
}

fn ping_tick(t: &mut Term) {
    let Some(mut job) = t.ping.take() else {
        rt::win::timer_set(1, 0);
        return;
    };
    if job.seq >= job.count {
        rt::win::timer_set(1, 0);
        rt::println!("terminal: ping {}: {} sent, {} received", job.host, job.count, job.ok);
        t.print(&alloc::format!("--- {} ping statistics: {} sent, {} received ---", job.host, job.count, job.ok), 1);
        return;
    }
    match rt::net::ping(job.ip, job.seq, 900) {
        Ok(us) => {
            job.ok += 1;
            t.out(&alloc::format!("reply from {}: seq={} time={}.{:03} ms", rt::net::fmt_ip(job.ip), job.seq, us / 1000, us % 1000));
        }
        Err(e) => t.err(&alloc::format!("seq={}: {}", job.seq, errstr(e))),
    }
    job.seq += 1;
    t.ping = Some(job);
}

fn draw(win: &mut Window, t: &mut Term) {
    let th = win.theme;
    let ta = text_area(win);
    let (w, h) = (win.width, win.height);
    let ch = cell_h();
    let first = first_row(win, t);
    let vis = visible_rows(win);
    let prompt = t.prompt();
    let sel = t.sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
    let mut c = win.canvas();
    c.clear(color::alpha(color::hex(BG), 228));
    let old = c.clip();
    c.set_clip(ta.intersect(&old));
    for i in 0..vis {
        let row = first + i;
        let y = ta.y + i as i32 * ch;
        if row < t.lines.len() {
            let l = &t.lines[row];
            if let Some((s, e)) = sel
                && row >= s.0
                && row <= e.0
            {
                let a = if row == s.0 { s.1.min(l.text.len()) } else { 0 };
                let b = if row == e.0 { e.1.min(l.text.len()) } else { l.text.len() };
                let xa = fonts().x_of(&l.text, SIZE, Style::Mono, a);
                let xb = fonts().x_of(&l.text, SIZE, Style::Mono, b) + if row != e.0 { 6 } else { 0 };
                c.fill_rect(Rect::new(ta.x + xa, y, xb - xa, ch), color::alpha(th.accent, 120));
            }
            fonts().draw(&mut c, ta.x, y, &l.text, SIZE, Style::Mono, palette(l.color, &th));
        } else if row == t.lines.len() {
            let pw = fonts().draw(&mut c, ta.x, y, &prompt, SIZE, Style::Mono, palette(1, &th));
            let inp = &t.input;
            if let Some((a, b)) = inp.selection() {
                let xa = fonts().x_of(&inp.text, SIZE, Style::Mono, a);
                let xb = fonts().x_of(&inp.text, SIZE, Style::Mono, b);
                c.fill_rect(Rect::new(ta.x + pw + xa, y, xb - xa, ch), color::alpha(th.accent, 120));
            }
            // A program reading a password (echo off): show dots, never the text.
            let secret = secret_input(t);
            let shown = if secret { "\u{2022}".repeat(inp.text.chars().count()) } else { inp.text.clone() };
            let cur = if secret { shown.len() } else { inp.cursor };
            fonts().draw(&mut c, ta.x + pw, y, &shown, SIZE, Style::Mono, palette(0, &th));
            let cx = fonts().x_of(&shown, SIZE, Style::Mono, cur);
            c.fill_rect(Rect::new(ta.x + pw + cx, y + 2, 8, ch - 3), color::alpha(th.accent_hover, 180));
        }
    }
    c.set_clip(old);
    // scroll indicator
    let total = rows(t);
    if total > vis {
        let th_h = (h - 16) * vis as i32 / total as i32;
        let pos = (h - 16 - th_h) * first as i32 / (total - vis).max(1) as i32;
        c.round_rect(Rect::new(w - 7, 8 + pos, 4, th_h.max(20)), 2, color::alpha(color::WHITE, 70));
    }
    win.invalidate_all();
}
