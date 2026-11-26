//! State shared between the thread that runs the Windows program and the UI
//! thread: the console text buffer, typed input, message box requests and
//! the program's exit status.
//!
//! The program thread never touches the window system. It appends to the
//! console buffer and posts requests; the UI thread polls this state about
//! 30 times a second (and on every input event), draws, and answers. Blocking
//! calls (reading a line, waiting for a message box) sleep on a futex.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use rt::sync::Mutex;

/// One character cell: a character and its console attribute
/// (low nibble foreground, high nibble background, Windows colour indices).
#[derive(Clone, Copy)]
pub struct Cell {
    pub ch: char,
    pub attr: u8,
}

pub const DEFAULT_ATTR: u8 = 0x07;
const MAX_LINES: usize = 5000;
const MAX_KEYS: usize = 256;

pub struct Console {
    /// Logical lines (never empty: the last one is the line being written).
    pub lines: Vec<Vec<Cell>>,
    /// Cursor column in the last line.
    pub col: usize,
    pub attr: u8,
    /// Something changed since the UI last drew.
    pub dirty: bool,
    /// Bytes of completed input lines, each ending in "\r\n".
    pub input: VecDeque<u8>,
    /// Ctrl+Z was entered: the next read returns end of file.
    pub eof: bool,
    /// Keys for _getch / ReadConsoleInput (Unicode scalar or 0x1_0000 + HID code).
    pub keys: VecDeque<u32>,
    /// The program reads single keys: typing goes to `keys` only.
    pub raw_mode: bool,
    /// Bytes of an incomplete UTF-8 sequence from the last write.
    partial: Vec<u8>,
    /// ANSI escape sequence being parsed (after ESC).
    esc: Option<Vec<u8>>,
    /// Total lines dropped from the top (keeps scroll positions stable).
    pub dropped: usize,
}

impl Console {
    pub const fn new() -> Console {
        Console {
            lines: Vec::new(),
            col: 0,
            attr: DEFAULT_ATTR,
            dirty: false,
            input: VecDeque::new(),
            eof: false,
            keys: VecDeque::new(),
            raw_mode: false,
            partial: Vec::new(),
            esc: None,
            dropped: 0,
        }
    }

    fn cur(&mut self) -> &mut Vec<Cell> {
        if self.lines.is_empty() {
            self.lines.push(Vec::new());
        }
        self.lines.last_mut().unwrap()
    }

    fn newline(&mut self) {
        self.lines.push(Vec::new());
        self.col = 0;
        if self.lines.len() > MAX_LINES {
            let n = self.lines.len() - MAX_LINES;
            self.lines.drain(..n);
            self.dropped += n;
        }
    }

    fn put(&mut self, ch: char) {
        let attr = self.attr;
        let col = self.col;
        let line = self.cur();
        if col < line.len() {
            line[col] = Cell { ch, attr };
        } else {
            while line.len() < col {
                line.push(Cell { ch: ' ', attr });
            }
            line.push(Cell { ch, attr });
        }
        self.col += 1;
    }

    fn control(&mut self, c: char) {
        match c {
            '\n' => self.newline(),
            '\r' => self.col = 0,
            '\t' => {
                let n = 8 - self.col % 8;
                for _ in 0..n {
                    self.put(' ');
                }
            }
            '\x08' => self.col = self.col.saturating_sub(1),
            '\x07' => {} // bell
            _ => {}
        }
    }

    /// Append program output (UTF-8; invalid sequences become U+FFFD).
    pub fn write(&mut self, bytes: &[u8]) {
        let mut data = core::mem::take(&mut self.partial);
        data.extend_from_slice(bytes);
        let mut rest: &[u8] = &data;
        while !rest.is_empty() {
            match core::str::from_utf8(rest) {
                Ok(s) => {
                    self.write_str(s);
                    break;
                }
                Err(e) => {
                    let (good, bad) = rest.split_at(e.valid_up_to());
                    self.write_str(unsafe { core::str::from_utf8_unchecked(good) });
                    match e.error_len() {
                        Some(n) => {
                            self.write_str("\u{fffd}");
                            rest = &bad[n..];
                        }
                        None => {
                            // incomplete sequence at the end: keep it for the next write
                            self.partial = bad.to_vec();
                            break;
                        }
                    }
                }
            }
        }
        self.dirty = true;
    }

    pub fn write_str(&mut self, s: &str) {
        for c in s.chars() {
            if let Some(seq) = self.esc.as_mut() {
                seq.push(c as u32 as u8);
                let done = seq.len() > 32 || (seq.len() == 1 && c != '[') || (seq.len() > 1 && c.is_ascii_alphabetic());
                if done {
                    let seq = self.esc.take().unwrap_or_default();
                    self.ansi(&seq);
                }
                continue;
            }
            match c {
                '\x1b' => self.esc = Some(Vec::new()),
                c if (c as u32) < 0x20 => self.control(c),
                c => self.put(c),
            }
        }
        self.dirty = true;
    }

    /// A small subset of VT sequences: colours (SGR), erase line, clear screen.
    fn ansi(&mut self, seq: &[u8]) {
        if seq.first() != Some(&b'[') || seq.len() < 2 {
            return;
        }
        let cmd = seq[seq.len() - 1];
        let params: Vec<u32> = core::str::from_utf8(&seq[1..seq.len() - 1])
            .unwrap_or("")
            .split(';')
            .map(|p| p.parse().unwrap_or(0))
            .collect();
        const MAP: [u8; 8] = [0, 4, 2, 6, 1, 5, 3, 7];
        match cmd {
            b'm' => {
                for &p in &params {
                    let fg = self.attr & 0x0f;
                    let bg = self.attr & 0xf0;
                    self.attr = match p {
                        0 => DEFAULT_ATTR,
                        1 => self.attr | 0x08,
                        22 => self.attr & !0x08,
                        7 => (fg << 4) | (bg >> 4),
                        30..=37 => bg | MAP[(p - 30) as usize] | (fg & 0x08),
                        39 => bg | 0x07,
                        40..=47 => fg | (MAP[(p - 40) as usize] << 4),
                        49 => fg,
                        90..=97 => bg | MAP[(p - 90) as usize] | 0x08,
                        100..=107 => fg | ((MAP[(p - 100) as usize] | 0x08) << 4),
                        _ => self.attr,
                    };
                }
            }
            b'K' => {
                let col = self.col;
                self.cur().truncate(col);
            }
            b'J' if params.first() == Some(&2) || params.first() == Some(&3) => self.clear(),
            b'G' => self.col = params.first().copied().unwrap_or(1).saturating_sub(1) as usize,
            _ => {}
        }
    }

    pub fn clear(&mut self) {
        self.dropped += self.lines.len();
        self.lines.clear();
        self.lines.push(Vec::new());
        self.col = 0;
        self.dirty = true;
    }

    /// Plain text of the whole buffer (for copying).
    pub fn text(&self) -> String {
        let mut s = String::new();
        for (i, l) in self.lines.iter().enumerate() {
            if i > 0 {
                s.push('\n');
            }
            s.extend(l.iter().map(|c| c.ch));
        }
        s
    }
}

pub static CONSOLE: Mutex<Console> = Mutex::new(Console::new());
/// Bumped (and futex-woken) whenever input arrives.
pub static INPUT_SEQ: AtomicU32 = AtomicU32::new(0);

fn futex_wait(word: &AtomicU32, seen: u32, ms: Option<u64>) {
    rt::sys::call3(rt::sys::FUTEX_WAIT, word as *const AtomicU32 as usize, seen as usize, ms.map(|m| m as usize).unwrap_or(usize::MAX));
}

fn futex_wake(word: &AtomicU32) {
    word.fetch_add(1, Ordering::Release);
    rt::sys::call2(rt::sys::FUTEX_WAKE, word as *const AtomicU32 as usize, usize::MAX);
}

/// Program output.
pub fn write(bytes: &[u8]) {
    let no_console = {
        let h = HOST.lock();
        h.gui && !h.console
    };
    if no_console {
        // GUI programs have no console unless they call AllocConsole.
        if let Ok(s) = core::str::from_utf8(bytes) {
            rt::print!("{}", s);
        }
        return;
    }
    CONSOLE.lock().write(bytes);
}

/// Read console input in "cooked" mode (like ReadFile on a console handle):
/// waits for a complete line and returns at most `buf.len()` bytes of it,
/// including the "\r\n". Returns 0 at end of file (Ctrl+Z).
pub fn read_line(buf: &mut [u8]) -> usize {
    if buf.is_empty() {
        return 0;
    }
    loop {
        let seen = INPUT_SEQ.load(Ordering::Acquire);
        {
            let mut c = CONSOLE.lock();
            c.raw_mode = false;
            if let Some(pos) = c.input.iter().position(|&b| b == b'\n') {
                let n = (pos + 1).min(buf.len());
                for (i, b) in c.input.drain(..n).enumerate() {
                    buf[i] = b;
                }
                return n;
            }
            if c.eof {
                c.eof = false;
                return 0;
            }
        }
        if HOST.lock().closing {
            return 0;
        }
        futex_wait(&INPUT_SEQ, seen, None);
    }
}

/// Wait for one key press (for _getch). `wait = false` only peeks.
pub fn read_key(wait: bool, remove: bool) -> Option<u32> {
    loop {
        let seen = INPUT_SEQ.load(Ordering::Acquire);
        {
            let mut c = CONSOLE.lock();
            c.raw_mode = true;
            if let Some(&k) = c.keys.front() {
                if remove {
                    c.keys.pop_front();
                }
                return Some(k);
            }
        }
        if !wait || HOST.lock().closing {
            return None;
        }
        futex_wait(&INPUT_SEQ, seen, None);
    }
}

/// UI side: the user pressed Enter on `line` (or Ctrl+Z for end of file).
pub fn submit_line(line: &str, eof: bool) {
    {
        let mut c = CONSOLE.lock();
        let attr = c.attr;
        c.attr = 0x0f;
        c.write_str(line);
        c.attr = attr;
        if eof {
            c.write_str("^Z");
            c.eof = true;
        } else {
            c.input.extend(line.as_bytes());
            c.input.extend(b"\r\n");
        }
        c.write_str("\n");
    }
    futex_wake(&INPUT_SEQ);
}

/// UI side: a key for _getch/_kbhit.
pub fn submit_key(k: u32) {
    {
        let mut c = CONSOLE.lock();
        if c.keys.len() < MAX_KEYS {
            c.keys.push_back(k);
        }
    }
    futex_wake(&INPUT_SEQ);
}

// ---- process status and requests ---------------------------------------------------------

/// A MessageBox the program asked for.
pub struct MsgBox {
    pub title: String,
    pub text: String,
    pub style: u32,
}

pub struct Host {
    /// GUI-subsystem program (no console window unless AllocConsole).
    pub gui: bool,
    /// A console window should be shown.
    pub console: bool,
    /// Title for the console window (SetConsoleTitle).
    pub title: String,
    pub title_changed: bool,
    /// Exit code once the program has finished.
    pub exited: Option<u32>,
    /// Pending message box and its answer.
    pub msgbox: Option<MsgBox>,
    pub msg_answer: Option<u32>,
    /// The window is closing: blocked reads return immediately.
    pub closing: bool,
}

pub static HOST: Mutex<Host> = Mutex::new(Host {
    gui: false,
    console: false,
    title: String::new(),
    title_changed: false,
    exited: None,
    msgbox: None,
    msg_answer: None,
    closing: false,
});
static HOST_SEQ: AtomicU32 = AtomicU32::new(0);

/// Program side: show a message box and wait for the button pressed (Win32 ID).
pub fn message_box(title: String, text: String, style: u32) -> u32 {
    {
        let mut h = HOST.lock();
        h.msg_answer = None;
        h.msgbox = Some(MsgBox { title, text, style });
    }
    loop {
        let seen = HOST_SEQ.load(Ordering::Acquire);
        if let Some(a) = HOST.lock().msg_answer.take() {
            return a;
        }
        futex_wait(&HOST_SEQ, seen, None);
    }
}

/// UI side: answer the pending message box.
pub fn answer_message_box(id: u32) {
    HOST.lock().msg_answer = Some(id);
    futex_wake(&HOST_SEQ);
}

/// Program side: the program finished with `code`. The thread then exits.
pub fn program_exited(code: u32) {
    let mut h = HOST.lock();
    if h.exited.is_none() {
        h.exited = Some(code);
        rt::println!("winrun: program exited with code {}", code as i32);
    }
}
