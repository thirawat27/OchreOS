//! Ochre kernel <-> userspace ABI.
//!
//! Everything here is `#[repr(C)]` and shared verbatim by the kernel and by
//! applications (through `rt`). Syscall convention:
//!
//! * x86_64:  `syscall`, number in `rax`, args in `rdi rsi rdx r10 r8 r9`, result in `rax`.
//! * aarch64: `svc #0`,  number in `x8`,  args in `x0..x5`,               result in `x0`.
//!
//! Results are `isize`; negative values are `-errno` (see [`err`]).
#![no_std]

/// Syscall numbers.
pub mod sys {
    // process
    pub const EXIT: usize = 1;
    pub const SPAWN: usize = 2;
    pub const KILL: usize = 3;
    pub const WAIT: usize = 4;
    pub const GETPID: usize = 5;
    pub const YIELD: usize = 6;
    pub const SLEEP: usize = 7;
    pub const THREAD_CREATE: usize = 8;
    pub const THREAD_EXIT: usize = 9;
    pub const PS: usize = 10;
    pub const FUTEX_WAIT: usize = 11;
    pub const FUTEX_WAKE: usize = 12;
    pub const GETARGS: usize = 13;
    pub const GETTID: usize = 14;
    /// Set process flags (bit 0: do not show a crash dialog for this process).
    pub const PROC_FLAGS: usize = 15;
    /// Spawn with stdio descriptors and a working directory:
    /// (path, path_len, args, args_len, *const [`SpawnEx`](crate::SpawnEx)) -> pid.
    pub const SPAWN_EX: usize = 16;
    // memory
    pub const MMAP: usize = 20;
    pub const MUNMAP: usize = 21;
    /// Change the permissions of mapped memory (W^X still enforced).
    pub const MPROTECT: usize = 22;
    // files
    pub const OPEN: usize = 30;
    pub const READ: usize = 31;
    pub const WRITE: usize = 32;
    pub const CLOSE: usize = 33;
    pub const SEEK: usize = 34;
    pub const READDIR: usize = 35;
    pub const MKDIR: usize = 36;
    pub const UNLINK: usize = 37;
    pub const RENAME: usize = 38;
    pub const STAT: usize = 39;
    pub const FSYNC: usize = 40;
    pub const MOUNTS: usize = 41;
    /// Create a pipe: (*mut [u32; 2] (read fd, write fd), flags: [`pipe`](crate::pipe)).
    pub const PIPE: usize = 42;
    /// Make descriptor `new` refer to what `old` refers to: (old, new) -> new.
    pub const DUP2: usize = 43;
    // windows
    pub const WIN_CREATE: usize = 50;
    pub const WIN_PRESENT: usize = 51;
    pub const WIN_DESTROY: usize = 52;
    pub const EVENT_WAIT: usize = 53;
    pub const WIN_SET_TITLE: usize = 54;
    pub const WIN_MOVE: usize = 55;
    pub const CLIP_SET: usize = 56;
    pub const CLIP_GET: usize = 57;
    pub const SCREEN_INFO: usize = 58;
    pub const SCREEN_CAPTURE: usize = 59;
    pub const WIN_RESIZE: usize = 60;
    pub const WM_CONFIG: usize = 61;
    pub const WIN_INFO: usize = 62;
    pub const TIMER_SET: usize = 63;
    // network
    pub const SOCKET: usize = 70;
    pub const CONNECT: usize = 71;
    pub const SEND: usize = 72;
    pub const RECV: usize = 73;
    pub const RESOLVE: usize = 74;
    pub const NET_INFO: usize = 75;
    pub const PING: usize = 76;
    /// PING6(addr: *const [u8; 16], seq, timeout_ms) -> RTT in µs (ICMPv6 echo).
    pub const PING6: usize = 77;
    /// NET_INFO6(out: *mut NetInfo6): the interface's IPv6 addresses and router.
    pub const NET_INFO6: usize = 78;
    // audio
    pub const AUDIO_OPEN: usize = 80;
    pub const AUDIO_WRITE: usize = 81;
    pub const AUDIO_INFO: usize = 82;
    pub const AUDIO_VOLUME: usize = 83;
    // system
    pub const TIME: usize = 90;
    pub const UPTIME: usize = 91;
    pub const SYSINFO: usize = 92;
    pub const SHUTDOWN: usize = 93;
    pub const REBOOT: usize = 94;
    pub const DMESG: usize = 95;
    pub const LOG: usize = 96;
    pub const SET_TIME: usize = 97;
    pub const CONFIG_GET: usize = 98;
    pub const CONFIG_SET: usize = 99;
    pub const CPU_STATS: usize = 100;
    /// Fill a buffer with cryptographically secure random bytes.
    pub const GETRANDOM: usize = 101;
    /// Check (and optionally repair) the FAT or ext4 volume mounted at a path:
    /// `(path, path_len, flags, out, out_len)`, flags from [`disk_check`](super::disk_check).
    /// Writes the report text to `out` (truncated) and returns its full length.
    pub const DISK_CHECK: usize = 102;
    /// Boot mode: 0 = normal, 1 = recovery (kernel command line `recovery`).
    pub const BOOT_MODE: usize = 103;
}

/// `DISK_CHECK` flags. The report is text: a `volume` line
/// (`volume\t<mount>\t<device 'label'>\t<reason>\ttime=<unix>`), a `summary`
/// line of tab-separated `key=value` fields (mode, files, dirs, clusters,
/// free, bad, lost, cluster_size, dirty, problems, fixed; ext4 volumes add
/// `fs=ext4`, inodes, free_inodes, journal, errors and report blocks as
/// clusters and files moved to lost+found as lost), then one
/// `issue\t<kind>\t<fixed 0/1>\t<path>\t<detail>` line per problem.
pub mod disk_check {
    /// Repair the problems found (otherwise only check).
    pub const REPAIR: usize = 1;
    /// Free lost clusters instead of saving them as `/FOUND.000/FILEnnnn.CHK`
    /// (FAT only; ext4 always moves lost files to `/lost+found`).
    pub const FREE_LOST: usize = 2;
}

/// Error numbers (returned negated).
pub mod err {
    pub const EPERM: isize = 1;
    pub const ENOENT: isize = 2;
    pub const ESRCH: isize = 3;
    pub const EINTR: isize = 4;
    pub const EIO: isize = 5;
    pub const E2BIG: isize = 7;
    pub const ENOEXEC: isize = 8;
    pub const EBADF: isize = 9;
    pub const ECHILD: isize = 10;
    pub const EAGAIN: isize = 11;
    pub const ENOMEM: isize = 12;
    pub const EFAULT: isize = 14;
    pub const EBUSY: isize = 16;
    pub const EEXIST: isize = 17;
    pub const EXDEV: isize = 18;
    pub const ENODEV: isize = 19;
    pub const ENOTDIR: isize = 20;
    pub const EISDIR: isize = 21;
    pub const EINVAL: isize = 22;
    pub const ENFILE: isize = 23;
    pub const EMFILE: isize = 24;
    pub const ENOSPC: isize = 28;
    pub const ESPIPE: isize = 29;
    pub const EROFS: isize = 30;
    pub const EPIPE: isize = 32;
    pub const ERANGE: isize = 34;
    pub const ENAMETOOLONG: isize = 36;
    pub const ENOSYS: isize = 38;
    pub const ENOTEMPTY: isize = 39;
    pub const ETIMEDOUT: isize = 110;
    pub const ECONNREFUSED: isize = 111;
    pub const EHOSTUNREACH: isize = 113;
    pub const ENOTCONN: isize = 107;
    pub const ENETDOWN: isize = 100;

    pub fn name(e: isize) -> &'static str {
        match e.unsigned_abs() as isize {
            EPERM => "operation not permitted",
            ENOENT => "no such file or directory",
            ESRCH => "no such process",
            EINTR => "interrupted",
            EIO => "I/O error",
            E2BIG => "argument list too long",
            ENOEXEC => "exec format error",
            EBADF => "bad file descriptor",
            ECHILD => "no child process",
            EAGAIN => "try again",
            ENOMEM => "out of memory",
            EFAULT => "bad address",
            EBUSY => "device busy",
            EEXIST => "file exists",
            EXDEV => "cross-device link",
            ENODEV => "no such device",
            ENOTDIR => "not a directory",
            EISDIR => "is a directory",
            EINVAL => "invalid argument",
            EMFILE => "too many open files",
            ENOSPC => "no space left on device",
            ESPIPE => "illegal seek",
            EROFS => "read-only file system",
            EPIPE => "broken pipe",
            ENAMETOOLONG => "name too long",
            ENOSYS => "not implemented",
            ENOTEMPTY => "directory not empty",
            ETIMEDOUT => "timed out",
            ECONNREFUSED => "connection refused",
            EHOSTUNREACH => "host unreachable",
            ENOTCONN => "not connected",
            ENETDOWN => "network is down",
            _ => "unknown error",
        }
    }
}

/// Flags for `open`.
pub mod open {
    pub const READ: usize = 1;
    pub const WRITE: usize = 2;
    pub const CREATE: usize = 4;
    pub const TRUNCATE: usize = 8;
    pub const APPEND: usize = 16;
    pub const DIRECTORY: usize = 32;
}

/// Flags for `PIPE`.
pub mod pipe {
    /// Reads from the read end return `EAGAIN` instead of waiting.
    pub const NONBLOCK_READ: usize = 1;
    /// Writes to the write end return `EAGAIN` (or a short count) instead of waiting.
    pub const NONBLOCK_WRITE: usize = 2;
}

/// Parameters of `SPAWN_EX`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SpawnEx {
    /// Descriptors of the caller that become 0, 1 and 2 of the new process
    /// (-1: none).
    pub stdio: [i32; 3],
    pub _pad: u32,
    /// Working directory of the new process (UTF-8, not NUL-terminated);
    /// length 0 for the default.
    pub cwd_ptr: u64,
    pub cwd_len: u64,
}

/// `whence` for `seek`.
pub mod seek {
    pub const SET: usize = 0;
    pub const CUR: usize = 1;
    pub const END: usize = 2;
}

/// Flags for `mmap`.
pub mod mmap {
    pub const READ: usize = 1;
    pub const WRITE: usize = 2;
    pub const EXEC: usize = 4;
}

/// Memory layout constants of a user address space.
pub mod layout {
    /// Lowest address an ELF may be linked at.
    pub const USER_MIN: usize = 0x0000_0000_0040_0000;
    /// Start of the region used by `mmap` and window buffers.
    pub const MMAP_BASE: usize = 0x0000_1000_0000_0000;
    /// Top of the main thread's stack (exclusive).
    pub const STACK_TOP: usize = 0x0000_7fff_ff00_0000;
    /// Size of a thread stack.
    pub const STACK_SIZE: usize = 1024 * 1024;
    /// Exclusive upper bound of user addresses.
    pub const USER_MAX: usize = 0x0000_8000_0000_0000;
}

/// Window flags for `win_create`.
pub mod win {
    /// No frame / title bar is drawn by the window server.
    pub const BORDERLESS: u32 = 1;
    /// Bottom-most full screen window (the desktop). Only one may exist.
    pub const DESKTOP: u32 = 2;
    /// Always above normal windows.
    pub const TOPMOST: u32 = 4;
    /// No taskbar button.
    pub const NO_TASKBAR: u32 = 8;
    /// User may resize it.
    pub const RESIZABLE: u32 = 16;
    /// Popup: destroyed by the server (with a CLOSE event) when it loses focus.
    pub const POPUP: u32 = 32;
    /// Ignore x/y and centre the window on screen.
    pub const CENTER: u32 = 64;
    /// Window does not accept focus (e.g. tooltips).
    pub const NO_FOCUS: u32 = 128;
    /// Minimize button hidden; dialog-style frame.
    pub const DIALOG: u32 = 256;
    /// Frosted glass: the server draws the blurred wallpaper behind the
    /// window and blends the client's (translucent) pixels on top.
    pub const GLASS: u32 = 512;

    /// Height of the title bar drawn by the window server.
    pub const TITLE_H: i32 = 32;
    /// Width of the window frame border.
    pub const BORDER: i32 = 1;
    /// Screen space reserved at the bottom for the floating dock.
    pub const TASKBAR_H: i32 = 76;
    /// Corner radius of normal windows.
    pub const RADIUS: i32 = 10;
}

/// Argument block for `win_create`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct WinCreate {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub flags: u32,
    pub _pad: u32,
    pub title_ptr: usize,
    pub title_len: usize,
    /// out: window id
    pub out_id: u32,
    /// out: pixels per row of the buffer
    pub out_stride: u32,
    /// out: address of the shared pixel buffer: one `u64` per pixel,
    /// 0xAAAA_RRRR_GGGG_BBBB (16 bits per channel, straight alpha).
    pub out_buf: usize,
    /// out: capacity of the buffer in bytes (allows resizing up to that)
    pub out_cap: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    // Edges saturate: rectangles also come from applications (WIN_PRESENT
    // damage), and an edge past i32::MAX must clip instead of wrapping.
    pub fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }
    pub fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        if x1 <= x0 || y1 <= y0 { Rect::default() } else { Rect::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)) }
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let x0 = self.x.min(o.x);
        let y0 = self.y.min(o.y);
        let x1 = self.right().max(o.right());
        let y1 = self.bottom().max(o.bottom());
        Rect::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
    }
    /// Grow by `dw` x `dh` keeping the origin (use with `offset` to inflate).
    pub fn grow(&self, dw: i32, dh: i32) -> Rect {
        Rect::new(self.x, self.y, self.w + dw, self.h + dh)
    }
    /// Shrink by `d` on every side.
    pub fn inset(&self, d: i32) -> Rect {
        Rect::new(self.x + d, self.y + d, self.w - 2 * d, self.h - 2 * d)
    }
    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

/// Event kinds delivered by `event_wait`.
pub mod ev {
    pub const NONE: u16 = 0;
    pub const KEY_DOWN: u16 = 1;
    pub const KEY_UP: u16 = 2;
    pub const MOUSE_MOVE: u16 = 3;
    pub const MOUSE_DOWN: u16 = 4;
    pub const MOUSE_UP: u16 = 5;
    pub const WHEEL: u16 = 6;
    /// The user clicked the close button (or the popup lost focus).
    pub const CLOSE: u16 = 7;
    pub const FOCUS: u16 = 8;
    pub const BLUR: u16 = 9;
    /// Window was resized; x/y hold the new client size.
    pub const RESIZE: u16 = 10;
    /// A timer set with `timer_set` fired. `code` = timer id.
    pub const TIMER: u16 = 11;
    /// (desktop only) The Start button was clicked. x,y = where to open the menu.
    pub const START_MENU: u16 = 12;
    /// (desktop only) A process crashed. `code` = pid. Use `ps` / dmesg for details;
    /// `x` = fault kind (see [`crate::fault`]).
    pub const APP_CRASH: u16 = 13;
    /// (desktop only) Installed applications changed.
    pub const APPS_CHANGED: u16 = 14;
    /// Settings changed (theme, language, ...). `code` = config key.
    pub const SETTINGS_CHANGED: u16 = 15;
    pub const MOUSE_LEAVE: u16 = 16;
    /// A child process exited. `code` = pid, `x` = exit status.
    pub const CHILD_EXIT: u16 = 17;
    /// Window was minimized (x=1) or restored (x=0).
    pub const MINIMIZE: u16 = 18;
    /// (desktop only) A tray item was clicked: `code` 0 = quick settings,
    /// 1 = calendar. x, y = anchor (bottom-right corner of the flyout).
    pub const QUICK_PANEL: u16 = 19;
}

/// Modifier bits in `Event::mods`.
pub mod mods {
    pub const SHIFT: u16 = 1;
    pub const CTRL: u16 = 2;
    pub const ALT: u16 = 4;
    pub const CAPS: u16 = 8;
    pub const GUI: u16 = 16;
    /// Thai layout active when the key was pressed.
    pub const THAI: u16 = 32;
}

/// Mouse buttons.
pub mod button {
    pub const LEFT: u32 = 1;
    pub const RIGHT: u32 = 2;
    pub const MIDDLE: u32 = 4;
}

/// Fault kinds reported with APP_CRASH.
pub mod fault {
    pub const PAGE_FAULT: i32 = 1;
    pub const PROTECTION: i32 = 2;
    pub const ILLEGAL_INSTRUCTION: i32 = 3;
    pub const DIVIDE: i32 = 4;
    pub const BAD_SYSCALL_POINTER: i32 = 5;
    pub const PANIC: i32 = 6;
    pub const OTHER: i32 = 7;

    pub fn name(k: i32) -> &'static str {
        match k {
            PAGE_FAULT => "page fault",
            PROTECTION => "protection fault",
            ILLEGAL_INSTRUCTION => "illegal instruction",
            DIVIDE => "divide error",
            BAD_SYSCALL_POINTER => "bad pointer passed to the kernel",
            PANIC => "panic",
            _ => "fault",
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Event {
    pub kind: u16,
    pub mods: u16,
    pub window: u32,
    pub x: i32,
    pub y: i32,
    /// Key code (USB HID usage, see [`key`]) or button mask or extra data.
    pub code: u32,
    /// Unicode scalar for key events (0 if none).
    pub ch: u32,
}

/// Key codes: USB HID keyboard usage IDs.
pub mod key {
    pub const A: u32 = 0x04;
    pub const Z: u32 = 0x1d;
    pub const N1: u32 = 0x1e;
    pub const N0: u32 = 0x27;
    pub const ENTER: u32 = 0x28;
    pub const ESCAPE: u32 = 0x29;
    pub const BACKSPACE: u32 = 0x2a;
    pub const TAB: u32 = 0x2b;
    pub const SPACE: u32 = 0x2c;
    pub const MINUS: u32 = 0x2d;
    pub const EQUAL: u32 = 0x2e;
    pub const LBRACKET: u32 = 0x2f;
    pub const RBRACKET: u32 = 0x30;
    pub const BACKSLASH: u32 = 0x31;
    pub const SEMICOLON: u32 = 0x33;
    pub const APOSTROPHE: u32 = 0x34;
    pub const GRAVE: u32 = 0x35;
    pub const COMMA: u32 = 0x36;
    pub const DOT: u32 = 0x37;
    pub const SLASH: u32 = 0x38;
    pub const CAPSLOCK: u32 = 0x39;
    pub const F1: u32 = 0x3a;
    pub const F12: u32 = 0x45;
    pub const PRINTSCREEN: u32 = 0x46;
    pub const SCROLLLOCK: u32 = 0x47;
    pub const PAUSE: u32 = 0x48;
    pub const INSERT: u32 = 0x49;
    pub const HOME: u32 = 0x4a;
    pub const PAGEUP: u32 = 0x4b;
    pub const DELETE: u32 = 0x4c;
    pub const END: u32 = 0x4d;
    pub const PAGEDOWN: u32 = 0x4e;
    pub const RIGHT: u32 = 0x4f;
    pub const LEFT: u32 = 0x50;
    pub const DOWN: u32 = 0x51;
    pub const UP: u32 = 0x52;
    pub const NUMLOCK: u32 = 0x53;
    pub const KP_SLASH: u32 = 0x54;
    pub const KP_STAR: u32 = 0x55;
    pub const KP_MINUS: u32 = 0x56;
    pub const KP_PLUS: u32 = 0x57;
    pub const KP_ENTER: u32 = 0x58;
    pub const KP_1: u32 = 0x59;
    pub const KP_0: u32 = 0x62;
    pub const KP_DOT: u32 = 0x63;
    pub const MENU: u32 = 0x65;
    pub const LCTRL: u32 = 0xe0;
    pub const LSHIFT: u32 = 0xe1;
    pub const LALT: u32 = 0xe2;
    pub const LGUI: u32 = 0xe3;
    pub const RCTRL: u32 = 0xe4;
    pub const RSHIFT: u32 = 0xe5;
    pub const RALT: u32 = 0xe6;
    pub const RGUI: u32 = 0xe7;

    pub const fn f(n: u32) -> u32 {
        F1 + n - 1
    }
    pub const fn letter(c: u8) -> u32 {
        A + (c.to_ascii_lowercase() - b'a') as u32
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    /// 0 running, 1 ready, 2 blocked, 3 zombie
    pub state: u32,
    /// CPU the main thread last ran on
    pub cpu: u32,
    pub threads: u32,
    pub windows: u32,
    /// Resident memory in KiB
    pub mem_kb: u64,
    /// Accumulated CPU time in milliseconds
    pub cpu_ms: u64,
    pub name: [u8; 32],
}

impl ProcInfo {
    pub fn name(&self) -> &str {
        let n = self.name.iter().position(|&b| b == 0).unwrap_or(32);
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SysInfo {
    pub total_mem: u64,
    pub free_mem: u64,
    pub kernel_heap: u64,
    pub uptime_ms: u64,
    pub ncpu: u32,
    pub nproc: u32,
    pub arch: u32, // 1 = x86_64, 2 = aarch64
    pub _pad: u32,
    pub version: [u8; 32],
}

/// Per-CPU busy time, returned by `cpu_stats` (one entry per CPU).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CpuStat {
    pub busy_ms: u64,
    pub idle_ms: u64,
    pub runnable: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DirEntry {
    pub size: u64,
    pub mtime: u64,
    pub is_dir: u8,
    pub name_len: u8,
    pub name: [u8; 255],
    pub _pad: [u8; 5],
}

impl Default for DirEntry {
    fn default() -> Self {
        DirEntry { size: 0, mtime: 0, is_dir: 0, name_len: 0, name: [0; 255], _pad: [0; 5] }
    }
}

impl DirEntry {
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len as usize]).unwrap_or("?")
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Stat {
    pub size: u64,
    /// Unix time in seconds
    pub mtime: u64,
    pub is_dir: u8,
    pub read_only: u8,
    pub _pad: [u8; 6],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ScreenInfo {
    pub width: u32,
    pub height: u32,
    pub cursor_x: i32,
    pub cursor_y: i32,
    /// Bit 0: hardware GPU (virtio-gpu) active
    pub flags: u32,
    pub refresh: u32,
}

/// Information about a window (for taskbar-like tools).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WinInfo {
    pub id: u32,
    pub pid: u32,
    pub rect: Rect,
    pub flags: u32,
    pub minimized: u32,
    pub title: [u8; 64],
}

impl Default for WinInfo {
    fn default() -> Self {
        WinInfo { id: 0, pid: 0, rect: Rect::default(), flags: 0, minimized: 0, title: [0; 64] }
    }
}

/// `wm_config` / `config_get` / `config_set` keys.
pub mod config {
    /// 0 = English, 1 = Thai
    pub const LANGUAGE: usize = 1;
    /// Theme: bit 0 = dark mode, bits 4..8 = accent colour index.
    pub const THEME: usize = 2;
    /// Timezone offset in minutes east of UTC.
    pub const TZ_OFFSET: usize = 3;
    /// Wallpaper: 0 = Dunes, 1 = Night, 2 = Aurora, 3 = Plain, 100 = /home/wallpaper.png
    pub const WALLPAPER: usize = 4;
    /// Animations / transparency effects (1 = on).
    pub const EFFECTS: usize = 9;
    /// Display mode: (w << 16) | h
    pub const RESOLUTION: usize = 5;
    /// Keyboard layout currently active (0 = US, 1 = Kedmanee)
    pub const KBD_LAYOUT: usize = 6;
    /// Master volume 0..100
    pub const VOLUME: usize = 7;
    /// Mouse speed 1..10
    pub const MOUSE_SPEED: usize = 8;
}

/// Socket kinds.
pub mod sock {
    pub const TCP: usize = 1;
    pub const UDP: usize = 2;
    /// CONNECT's fourth argument: the second argument is a pointer to a
    /// 16-byte IPv6 address instead of an IPv4 address in a `u32`
    /// (0 or `AF_INET` keep the IPv4 meaning).
    pub const AF_INET: usize = 4;
    pub const AF_INET6: usize = 6;
    /// RESOLVE's fourth argument: the output buffer is 16 bytes and may
    /// receive an IPv6 address (AAAA record) when the name has no IPv4
    /// address. The call then returns 4 (address in the first 4 bytes) or 6.
    pub const RESOLVE_ANY: usize = 1;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NetInfo {
    pub up: u32,
    pub has_ip: u32,
    pub ip: [u8; 4],
    pub prefix: u32,
    pub gateway: [u8; 4],
    pub dns: [u8; 4],
    pub mac: [u8; 6],
    pub _pad: [u8; 2],
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub driver: [u8; 16],
}

/// IPv6 state of the network interface (NET_INFO6).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NetInfo6 {
    /// Number of valid entries in `addrs` / `prefix`.
    pub count: u32,
    /// `NET6_*` flags.
    pub flags: u32,
    /// Interface addresses: the link-local one first, then SLAAC ones.
    pub addrs: [[u8; 16]; 4],
    pub prefix: [u8; 4],
    /// Default router learned from router advertisements (if `NET6_ROUTER`).
    pub router: [u8; 16],
}

/// `NetInfo6::flags`: a default router is known.
pub const NET6_ROUTER: u32 = 1;
/// `NetInfo6::flags`: an address was configured from a router advertisement.
pub const NET6_SLAAC: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioInfo {
    pub present: u32,
    pub rate: u32,
    pub channels: u32,
    pub volume: u32,
    pub driver: [u8; 16],
}

pub const VERSION: &str = "Ochre 0.1";

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rect_ops() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert_eq!(a.intersect(&b), Rect::new(5, 5, 5, 5));
        assert_eq!(a.union(&b), Rect::new(0, 0, 15, 15));
        assert!(a.intersect(&Rect::new(20, 20, 1, 1)).is_empty());
    }
    #[test]
    fn rect_edges_saturate() {
        // A damage rectangle from an application must clip, not wrap.
        let huge = Rect::new(100, 100, i32::MAX, i32::MAX);
        assert_eq!(huge.right(), i32::MAX);
        assert_eq!(huge.bottom(), i32::MAX);
        let screen = Rect::new(0, 0, 1280, 800);
        assert_eq!(huge.intersect(&screen), Rect::new(100, 100, 1180, 700));
        assert!(huge.contains(i32::MAX - 1, 200));
        let far = Rect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        let u = far.union(&huge);
        assert!(u.w >= 0 && u.h >= 0);
        assert!(Rect::new(5, 5, -3, 10).is_empty());
        assert!(Rect::new(5, 5, -3, 10).intersect(&screen).is_empty());
    }
    #[test]
    fn no_hidden_padding() {
        // Structs copied to user space must not carry uninitialised padding
        // (kernel memory would leak through it): every byte is a named field.
        assert_eq!(core::mem::size_of::<SpawnEx>(), 3 * 4 + 4 + 8 + 8);
        assert_eq!(core::mem::size_of::<ProcInfo>(), 6 * 4 + 8 + 8 + 32);
        assert_eq!(core::mem::size_of::<SysInfo>(), 4 * 8 + 4 * 4 + 32);
        assert_eq!(core::mem::size_of::<CpuStat>(), 8 + 8 + 4 + 4);
        assert_eq!(core::mem::size_of::<Stat>(), 8 + 8 + 1 + 1 + 6);
        assert_eq!(core::mem::size_of::<ScreenInfo>(), 6 * 4);
        assert_eq!(core::mem::size_of::<WinInfo>(), 4 + 4 + 16 + 4 + 4 + 64);
        assert_eq!(core::mem::size_of::<NetInfo>(), 4 + 4 + 4 + 4 + 4 + 4 + 6 + 2 + 8 + 8 + 16);
        assert_eq!(core::mem::size_of::<NetInfo6>(), 4 + 4 + 64 + 4 + 16);
        assert_eq!(core::mem::size_of::<AudioInfo>(), 4 * 4 + 16);
        assert_eq!(core::mem::size_of::<Rect>(), 16);
    }
    #[test]
    fn sizes() {
        assert_eq!(core::mem::size_of::<Event>(), 24);
        assert_eq!(core::mem::size_of::<DirEntry>(), 280);
    }
}
