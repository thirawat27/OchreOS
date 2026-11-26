//! Pseudo-terminals (`PTY_OPEN`, `PTY_CTL`).
//!
//! A terminal has a master end (held by the program that draws it, e.g. the
//! Terminal app) and a slave end (standard I/O of the programs running in it).
//! Bytes written to the master are typed keys and pass through the line
//! discipline: canonical line editing, echo, Ctrl+C / Ctrl+\ as signals to the
//! foreground process, Ctrl+D as end of file. Bytes written to the slave are
//! output for the master, with newline translation.
//!
//! End of file typed on an empty line is kept as a position in the input
//! stream, so it reaches the reader after the lines typed before it and
//! before the ones typed after it.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use abi::{err, pty, sig};

use crate::mm::user;
use crate::proc::{self, FdObj};
use crate::sched::WaitQueue;
use crate::sync::SpinLock;

/// Bytes of output waiting for the master, and of typed input waiting for
/// the slave, at most.
const CAPACITY: usize = 64 * 1024;

const ALL_MODES: usize = pty::ECHO | pty::ICANON | pty::ISIG | pty::ONLCR | pty::ICRNL;

struct State {
    /// Typed input the slave may read (whole lines in canonical mode).
    input: VecDeque<u8>,
    /// Bytes ever put into `input`, and ever read from it.
    total_in: u64,
    consumed: u64,
    /// Ends of file typed, as positions in the input stream.
    eofs: VecDeque<u64>,
    /// The line being typed (canonical mode).
    line: Vec<u8>,
    /// Output waiting for the master.
    output: VecDeque<u8>,
    mode: usize,
    rows: u16,
    cols: u16,
    /// Process that gets the terminal's signals (0: none).
    fg: u32,
    masters: usize,
    slaves: usize,
}

impl State {
    fn push_input(&mut self, b: &[u8]) {
        let room = CAPACITY.saturating_sub(self.input.len());
        let n = b.len().min(room);
        self.input.extend(&b[..n]);
        self.total_in += n as u64;
    }

    fn echo(&mut self, b: &[u8]) {
        if self.mode & pty::ECHO != 0 {
            self.screen(b);
        }
    }

    /// Output toward the master (never blocks: what does not fit is dropped,
    /// as keys typed into a terminal nobody reads).
    fn screen(&mut self, b: &[u8]) {
        for &c in b {
            if self.output.len() + 2 > CAPACITY {
                return;
            }
            if c == b'\n' && self.mode & pty::ONLCR != 0 {
                self.output.push_back(b'\r');
            }
            self.output.push_back(c);
        }
    }

    /// Hand the line being typed to the reader.
    fn flush_line(&mut self) {
        let line = core::mem::take(&mut self.line);
        self.push_input(&line);
    }

    /// One typed byte through the line discipline; returns a signal to send.
    fn key(&mut self, mut c: u8) -> Option<u32> {
        if c == b'\r' && self.mode & pty::ICRNL != 0 {
            c = b'\n';
        }
        if self.mode & pty::ISIG != 0 && (c == 0x03 || c == 0x1c) {
            self.line.clear();
            self.echo(if c == 0x03 { b"^C\n" } else { b"^\\\n" });
            return Some(if c == 0x03 { sig::INT } else { sig::QUIT });
        }
        if self.mode & pty::ICANON == 0 {
            self.push_input(&[c]);
            self.echo(&[c]);
            return None;
        }
        match c {
            0x7f | 0x08 => {
                // Erase one character (all bytes of a UTF-8 sequence).
                while let Some(b) = self.line.pop() {
                    if b & 0xc0 != 0x80 {
                        self.echo(b"\x08 \x08");
                        break;
                    }
                }
            }
            0x15 => {
                // Ctrl+U: erase the whole line.
                let chars = self.line.iter().filter(|&&b| b & 0xc0 != 0x80).count();
                self.line.clear();
                for _ in 0..chars {
                    self.echo(b"\x08 \x08");
                }
            }
            0x04 => {
                // Ctrl+D: hand the line over as it is; on an empty line, end of file.
                if self.line.is_empty() {
                    if self.eofs.len() < 64 {
                        self.eofs.push_back(self.total_in);
                    }
                } else {
                    self.flush_line();
                }
            }
            b'\n' => {
                self.line.push(b'\n');
                self.flush_line();
                self.echo(b"\n");
            }
            _ => {
                if self.line.len() < pty::MAX_LINE {
                    self.line.push(c);
                    if c < 0x20 && c != b'\t' {
                        self.echo(&[b'^', c + 0x40]);
                    } else {
                        self.echo(&[c]);
                    }
                }
            }
        }
        None
    }

    /// Bytes the slave may read now (up to the next end of file), and whether
    /// an end of file is due.
    fn readable(&self) -> (usize, bool) {
        let limit = match self.eofs.front() {
            Some(&e) => (e - self.consumed) as usize,
            None => self.input.len(),
        };
        let n = limit.min(self.input.len());
        (n, n == 0 && self.eofs.front() == Some(&self.consumed))
    }
}

pub struct Pty {
    st: SpinLock<State>,
    /// Woken on every change of either direction or of the ends.
    wq: WaitQueue,
}

impl Pty {
    fn changed(&self) {
        self.wq.wake_all();
        crate::poll::notify();
    }
}

/// One end of a terminal, shared by every descriptor that refers to it.
pub struct PtyEnd {
    pty: Arc<Pty>,
    master: bool,
    nonblock: bool,
}

impl core::fmt::Debug for PtyEnd {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "PtyEnd({})", if self.master { "master" } else { "slave" })
    }
}

fn send_signal(pid: u32, s: u32) {
    if pid != 0
        && let Some(p) = proc::get(pid)
    {
        crate::signal::raise(&p, s);
    }
}

impl PtyEnd {
    /// `READ`: the master reads output; the slave reads typed input.
    pub fn read_user(&self, buf: usize, len: usize) -> Result<isize, isize> {
        if len == 0 {
            return Ok(0);
        }
        let p = &self.pty;
        let mut out = Vec::new();
        let mut eof = false;
        let master = self.master;
        let mut take = || -> bool {
            let mut s = p.st.lock();
            if master {
                if !s.output.is_empty() {
                    let n = s.output.len().min(len).min(CAPACITY);
                    out.extend(s.output.drain(..n));
                    return true;
                }
                if s.slaves == 0 {
                    eof = true;
                    return true;
                }
                return false;
            }
            let (n, due) = s.readable();
            if n > 0 {
                let mut n = n.min(len).min(CAPACITY);
                if s.mode & pty::ICANON != 0
                    && let Some(i) = s.input.iter().take(n).position(|&b| b == b'\n')
                {
                    n = i + 1; // one line per read
                }
                out.extend(s.input.drain(..n));
                s.consumed += n as u64;
                return true;
            }
            if due {
                s.eofs.pop_front();
                eof = true;
                return true;
            }
            if s.masters == 0 {
                eof = true; // hung up
                return true;
            }
            false
        };
        if self.nonblock {
            if !take() {
                return Err(-err::EAGAIN);
            }
        } else {
            let woke = p.wq.wait_until_timeout(None, || take() || crate::signal::deliverable());
            if !woke || (out.is_empty() && !eof) {
                return Err(-err::EINTR);
            }
        }
        if !out.is_empty() {
            p.changed();
        }
        user::copy_to_user(buf, &out)?;
        Ok(out.len() as isize)
    }

    /// `WRITE`: the master types; the slave writes to the screen.
    pub fn write_user(&self, buf: usize, len: usize) -> Result<isize, isize> {
        let p = &self.pty;
        if self.master {
            let mut done = 0;
            while done < len {
                let n = (len - done).min(CAPACITY);
                let data = user::read_bytes(buf + done, n)?;
                let mut signals = Vec::new();
                let fg = {
                    let mut s = p.st.lock();
                    for &c in &data {
                        if let Some(sg) = s.key(c) {
                            signals.push(sg);
                        }
                    }
                    s.fg
                };
                for sg in signals {
                    send_signal(fg, sg);
                }
                p.changed();
                done += n;
            }
            return Ok(len as isize);
        }
        // Slave: wait while the master has not read enough.
        let mut done = 0;
        while done < len {
            let n = (len - done).min(4096);
            let data = user::read_bytes(buf + done, n)?;
            let mut hung_up = false;
            let mut put = || -> bool {
                let mut s = p.st.lock();
                if s.masters == 0 {
                    hung_up = true;
                    return true;
                }
                if s.output.len() + 2 * data.len() > CAPACITY {
                    return false;
                }
                s.screen(&data);
                true
            };
            let ok = if self.nonblock {
                put()
            } else {
                let mut signalled = false;
                let woke = p.wq.wait_until_timeout(None, || {
                    put() || {
                        signalled = crate::signal::deliverable();
                        signalled
                    }
                });
                woke && !signalled
            };
            if hung_up {
                return if done > 0 { Ok(done as isize) } else { Err(-err::EIO) };
            }
            if !ok {
                let e = if self.nonblock { -err::EAGAIN } else { -err::EINTR };
                return if done > 0 { Ok(done as isize) } else { Err(e) };
            }
            p.changed();
            done += n;
        }
        Ok(done as isize)
    }

    pub fn poll_events(&self) -> u16 {
        use abi::poll::{ERR, HUP, IN, OUT};
        let s = self.pty.st.lock();
        if self.master {
            let mut e = OUT;
            if !s.output.is_empty() {
                e |= IN;
            }
            if s.slaves == 0 {
                e |= IN | HUP;
            }
            e
        } else {
            let mut e = 0;
            let (n, due) = s.readable();
            if n > 0 || due {
                e |= IN;
            }
            if s.masters == 0 {
                e |= IN | HUP | ERR;
            } else if s.output.len() < CAPACITY / 2 {
                e |= OUT;
            }
            e
        }
    }

    /// `PTY_CTL` on this end.
    pub fn ctl(&self, cmd: usize, arg: usize) -> Result<isize, isize> {
        use pty::cmd::*;
        let p = &self.pty;
        let mut winch = 0;
        let r = {
            let mut s = p.st.lock();
            match cmd {
                GET_MODE => Ok(s.mode as isize),
                SET_MODE => {
                    if arg & !ALL_MODES != 0 {
                        return Err(-err::EINVAL);
                    }
                    if s.mode & pty::ICANON != 0 && arg & pty::ICANON == 0 {
                        // Leaving line mode: what was typed so far is input now.
                        s.flush_line();
                    }
                    s.mode = arg;
                    Ok(0)
                }
                GET_SIZE => Ok(((s.rows as isize) << 16) | s.cols as isize),
                SET_SIZE => {
                    let (rows, cols) = (arg >> 16, arg & 0xffff);
                    if arg >> 32 != 0 || !(1..=4096).contains(&rows) || !(1..=4096).contains(&cols) {
                        return Err(-err::EINVAL);
                    }
                    if (rows as u16, cols as u16) != (s.rows, s.cols) {
                        s.rows = rows as u16;
                        s.cols = cols as u16;
                        winch = s.fg;
                    }
                    Ok(0)
                }
                GET_FG => Ok(s.fg as isize),
                SET_FG => {
                    if arg > u32::MAX as usize {
                        return Err(-err::EINVAL);
                    }
                    drop(s);
                    if arg != 0 && proc::get(arg as u32).is_none() {
                        return Err(-err::ESRCH);
                    }
                    p.st.lock().fg = arg as u32;
                    Ok(0)
                }
                _ => Err(-err::EINVAL),
            }
        };
        send_signal(winch, sig::WINCH);
        p.changed();
        r
    }
}

impl Drop for PtyEnd {
    fn drop(&mut self) {
        let hangup = {
            let mut s = self.pty.st.lock();
            if self.master {
                s.masters -= 1;
                if s.masters == 0 {
                    // Nobody will read the screen any more.
                    s.output = VecDeque::new();
                    s.fg
                } else {
                    0
                }
            } else {
                s.slaves -= 1;
                0
            }
        };
        // The terminal went away: its foreground program gets SIGHUP.
        send_signal(hangup, sig::HUP);
        self.pty.changed();
    }
}

/// `PTY_OPEN(out, flags)`: `flags` = `pty::MASTER_NONBLOCK` makes master
/// reads and slave-side waits return `EAGAIN` on the master instead.
pub fn sys_open(out: usize, flags: usize) -> Result<isize, isize> {
    if flags & !pty::MASTER_NONBLOCK != 0 {
        return Err(-err::EINVAL);
    }
    let p = proc::current_process().ok_or(-err::ESRCH)?;
    let t = Arc::new(Pty {
        st: SpinLock::named(
            "pty",
            State {
                input: VecDeque::new(),
                total_in: 0,
                consumed: 0,
                eofs: VecDeque::new(),
                line: Vec::new(),
                output: VecDeque::new(),
                mode: pty::DEFAULT_MODE,
                rows: 24,
                cols: 80,
                fg: 0,
                masters: 1,
                slaves: 1,
            },
        ),
        wq: WaitQueue::new(),
    });
    let m = Arc::new(PtyEnd { pty: t.clone(), master: true, nonblock: flags & pty::MASTER_NONBLOCK != 0 });
    let s = Arc::new(PtyEnd { pty: t, master: false, nonblock: false });
    let fm = p.alloc_fd(FdObj::Pty(m))?;
    let fs = match p.alloc_fd(FdObj::Pty(s)) {
        Ok(f) => f,
        Err(e) => {
            let _ = p.take_fd(fm);
            return Err(e);
        }
    };
    if let Err(f) = user::write_val(out, &[fm as u32, fs as u32]) {
        let _ = p.take_fd(fm);
        let _ = p.take_fd(fs);
        return Err(f.into());
    }
    Ok(0)
}

/// `PTY_CTL(fd, cmd, arg)`.
pub fn sys_ctl(fd: usize, cmd: usize, arg: usize) -> Result<isize, isize> {
    match proc::current_process().ok_or(-err::ESRCH)?.get_fd(fd)? {
        FdObj::Pty(e) => e.ctl(cmd, arg),
        _ => Err(-err::ENOTTY),
    }
}
