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
    /// Install a signal handler: `(signal, handler, restorer)` -> previous handler.
    /// `handler` is [`sig::DFL`](crate::sig::DFL), [`sig::IGN`](crate::sig::IGN) or a user
    /// address; `restorer` (called when the handler returns) must issue `SIG_RETURN`.
    pub const SIG_ACTION: usize = 17;
    /// Change the calling thread's blocked signals: `(how, set)` -> previous set
    /// (`how` from [`sig`](crate::sig): `BLOCK`, `UNBLOCK`, `SETMASK`).
    pub const SIG_MASK: usize = 18;
    /// Return from a signal handler (only valid from the restorer).
    pub const SIG_RETURN: usize = 19;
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
    /// Wait until descriptors are ready: `(*mut [PollFd](crate::PollFd), count, timeout_ms)`
    /// -> number of entries with events (`timeout_ms` = `usize::MAX` waits forever, 0 never
    /// waits). At most [`poll::MAX_FDS`](crate::poll::MAX_FDS) entries.
    pub const POLL: usize = 44;
    /// Duplicate a descriptor onto the lowest free number: `(fd)` -> new fd.
    pub const DUP: usize = 45;
    /// Descriptor control: `(fd, cmd, arg)`, `cmd` from [`fcntl`](crate::fcntl).
    pub const FCNTL: usize = 46;
    /// Set the size of an open file: `(fd, size)`. Growing fills with zeros.
    pub const FTRUNCATE: usize = 47;
    /// [`Stat`](crate::Stat) of an open file: `(fd, *mut Stat)`.
    pub const FSTAT: usize = 48;
    /// Change the working directory: `(path, path_len)`.
    pub const CHDIR: usize = 49;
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
    /// Compositor statistics: `(*mut WmStats)` -> 0.
    pub const WM_STATS: usize = 64;
    /// `win_set_cursor(id, shape)`: the pointer shape ([`crate::cursor`]) over
    /// the window's client area. Unknown shapes: `EINVAL`.
    pub const WIN_SET_CURSOR: usize = 65;
    /// `NOTIFY(title, title_len, body, body_len, action, action_len)` -> id.
    /// Shown as a toast (unless Do Not Disturb is on) and kept in the list;
    /// clicking the toast starts the action (`program [argument]`). Title
    /// ≤ 100 characters, body ≤ 500, action ≤ 256 bytes; more than 10 posts
    /// a minute from one process: `EAGAIN`.
    pub const NOTIFY: usize = 66;
    /// `NOTIFY_LIST(buf, len)` -> full length of the list as text, newest
    /// first: `id \t unix time \t app \t title \t body` lines (line breaks
    /// in the body as `\r`).
    pub const NOTIFY_LIST: usize = 67;
    /// `NOTIFY_CLEAR(id)`: remove one notification, or all with 0.
    pub const NOTIFY_CLEAR: usize = 68;
    /// `LOCK_SCREEN()`: lock the screen (as Win+L does).
    pub const LOCK_SCREEN: usize = 69;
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
    /// Send a signal to a process: `(pid, signal)`. Signal 0 only checks that it exists.
    pub const SIG_SEND: usize = 104;
    /// The working directory: `(buf, len)` -> its length (`ERANGE` if `len` is too small).
    pub const GETCWD: usize = 105;
    /// Create a symbolic link: `(target, target_len, link_path, link_path_len)`.
    pub const SYMLINK: usize = 106;
    /// A link's target: `(path, path_len, buf, len)` -> its length (`ERANGE` if `len` is too small).
    pub const READLINK: usize = 107;
    /// Like `STAT`, but a symbolic link as the last component is described itself
    /// (`is_link` set): `(path, path_len, *mut Stat)`.
    pub const LSTAT: usize = 108;
    /// New shared memory object of `len` bytes (zero-filled): `(len)` -> descriptor.
    /// Pass the descriptor to a child at spawn to share it.
    pub const SHM_CREATE: usize = 109;
    /// Map a descriptor: `(fd, len, prot, offset)` -> address. Shared memory is
    /// mapped shared; a regular file is copied into a private area.
    pub const MMAP_FD: usize = 110;
    /// Listen for local connections under a name: `(name, name_len, backlog)`
    /// -> descriptor. Names are their own space (not files), at most
    /// [`local::MAX_NAME`](crate::local::MAX_NAME) bytes; `EADDRINUSE` if taken.
    pub const LOCAL_LISTEN: usize = 111;
    /// Connect to a listening name: `(name, name_len, flags)` -> descriptor of
    /// a two-way byte stream. `ECONNREFUSED` if nobody listens, `EAGAIN` if its
    /// queue is full.
    pub const LOCAL_CONNECT: usize = 112;
    /// Take the next connection of a listener: `(fd, flags)` -> descriptor.
    /// Waits unless `local::NONBLOCK` (`EAGAIN`); a signal ends the wait (`EINTR`).
    pub const LOCAL_ACCEPT: usize = 113;
    /// A connected pair of local sockets: `(*mut [u32; 2], flags)`.
    pub const SOCKETPAIR: usize = 114;
    /// Process id of the other end of a connected local socket: `(fd)`.
    pub const LOCAL_PEER: usize = 115;
    /// New pseudo-terminal: `(*mut [u32; 2], flags)` <- (master, slave);
    /// `flags`: [`pty::MASTER_NONBLOCK`](crate::pty::MASTER_NONBLOCK). The program
    /// that shows the terminal keeps the master; the slave becomes the
    /// standard I/O of the programs running in it.
    pub const PTY_OPEN: usize = 116;
    /// Pseudo-terminal control on either end: `(fd, pty::cmd, arg)`. `ENOTTY`
    /// on anything else, which is also how a program learns it is not on a terminal.
    pub const PTY_CTL: usize = 117;
    /// `()` -> the caller's user id.
    pub const GETUID: usize = 118;
    /// `()` -> the caller's group id.
    pub const GETGID: usize = 119;
    /// `(uid)`: only root may change it (to anything); others only to itself.
    /// Children spawned afterwards inherit it.
    pub const SETUID: usize = 120;
    /// `(gid)`: as `SETUID`.
    pub const SETGID: usize = 121;
    /// `(path, path_len, mode)`: permission bits (`0o7777` at most); owner or root.
    pub const CHMOD: usize = 122;
    /// `(path, path_len, uid, gid)`: root only; [`user::KEEP`](crate::user::KEEP)
    /// leaves one unchanged.
    pub const CHOWN: usize = 123;
    /// `(password, len)`: become root, for programs like `sudo`. The password
    /// is the caller's own, and its account must be an administrator.
    /// `EACCES` when wrong or when no password is set; every failure waits a
    /// moment so passwords cannot be tried quickly.
    pub const ELEVATE: usize = 124;
    /// `(old, old_len, new, new_len)`: change the caller's own password
    /// (`old` empty when none is set yet; `new` empty removes it).
    pub const PASSWD: usize = 125;
    /// `(uid, *mut u8, len)` -> length of the account name of `uid`
    /// (`ENOENT` for an unknown id).
    pub const USER_NAME: usize = 126;
    /// `(*mut PowerInfo)`: power button, batteries, AC adapter and lid as
    /// ACPI reports them.
    pub const POWER_INFO: usize = 130;
    /// `(*mut u8, len)` -> length of a text list of the whole disks, one per
    /// line: `name\tsectors\tflags\tmodel`, flags letters from
    /// [`crate::disk`] (`-` for none).
    pub const DISK_LIST: usize = 131;
    /// `(name, name_len, flags)` -> descriptor for raw access to a whole disk
    /// (`open::READ`/`open::WRITE`); offsets and lengths must be multiples of
    /// 512 (`EINVAL`). Root only (`EPERM`); `ENOENT` for an unknown disk;
    /// `EBUSY` for the disk the system was started from, a disk with a
    /// mounted volume, or one already open for writing.
    pub const DISK_OPEN: usize = 132;
    /// `(which, offset, *mut u8, len)` -> bytes copied from a file the boot
    /// loader loaded ([`crate::boot_file`]); `len` 0 gives its size.
    /// `EINVAL` for an unknown `which`, `ENOENT` if it was not loaded.
    pub const BOOT_FILE: usize = 133;
    /// `(fd, port)` -> the port: give a socket its local port (0: a free one).
    /// `EADDRINUSE` if a bound socket of the same kind has it; `EINVAL` if the
    /// socket is already bound or connected.
    pub const NET_BIND: usize = 140;
    /// `(fd, backlog)`: a bound TCP socket waits for connections; `backlog`
    /// (1..=[`crate::sock::MAX_BACKLOG`]) connections may wait to be accepted.
    pub const NET_LISTEN: usize = 141;
    /// `(fd, *mut SockAddr or 0, timeout_ms)` -> descriptor of the next
    /// connection to a listening socket (its peer written to the address).
    /// `timeout_ms` 0: `EAGAIN` when none is waiting; `usize::MAX`: no limit.
    pub const NET_ACCEPT: usize = 142;
    /// `(fd, *const u8, len, *const SockAddr)` -> bytes sent: one UDP datagram
    /// (at most [`crate::sock::MAX_DATAGRAM`] bytes) to an address; binds a free
    /// port first if the socket has none.
    pub const NET_SENDTO: usize = 143;
    /// `(fd, *mut u8, len, *mut SockAddr or 0, timeout_ms)` -> bytes received:
    /// the next datagram on a bound UDP socket (a longer one is cut to `len`;
    /// a connected socket takes only its peer's). Timeout as `NET_ACCEPT`.
    pub const NET_RECVFROM: usize = 144;
    /// `(fd, *mut SockAddr)`: the socket's local address and port.
    pub const NET_SOCKNAME: usize = 145;
    /// `(fd, option, value)`: [`crate::sock::OPT_RECV_TIMEOUT`] /
    /// [`crate::sock::OPT_SEND_TIMEOUT`] in ms (`usize::MAX`: none; 0 is
    /// `EINVAL`; sockets start with 30 s), or [`crate::sock::OPT_NONBLOCK`]
    /// 0/1 (reads, sends and accepts give `EAGAIN` instead of waiting).
    pub const NET_SETOPT: usize = 146;
    /// `(fd, how)`: [`crate::sock::SHUT_READ`], [`crate::sock::SHUT_WRITE`]
    /// or [`crate::sock::SHUT_BOTH`] on a connected TCP socket (`ENOTCONN`
    /// if not connected).
    pub const NET_SHUTDOWN: usize = 147;
}

/// Flags in [`sys::DISK_LIST`] lines.
pub mod disk {
    /// Removable (USB).
    pub const REMOVABLE: char = 'r';
    /// The system was started from it.
    pub const BOOT: char = 'b';
    /// A volume on it is mounted.
    pub const MOUNTED: char = 'm';
}

/// Files for [`sys::BOOT_FILE`].
pub mod boot_file {
    /// The kernel executable.
    pub const KERNEL: usize = 0;
    /// The initial RAM disk (`initrd.tar`).
    pub const INITRD: usize = 1;
}

/// Values of [`sys::BOOT_MODE`].
pub mod boot_mode {
    pub const NORMAL: isize = 0;
    /// Boot menu entry "recovery".
    pub const RECOVERY: isize = 1;
    /// Boot menu entry "install".
    pub const INSTALL: isize = 2;
}

/// Users and permissions.
pub mod user {
    /// The administrator account.
    pub const ROOT: u32 = 0;
    /// The account the desktop runs as (`user`, an administrator).
    pub const DEFAULT_UID: u32 = 1000;
    pub const DEFAULT_GID: u32 = 1000;
    /// `CHOWN`: leave this id unchanged.
    pub const KEEP: u32 = u32::MAX;
    /// Longest password accepted.
    pub const MAX_PASSWORD: usize = 256;
    /// Permission bits: read, write, execute (search for directories) for
    /// the owner, the group and others, then set-id and sticky bits.
    pub const S_IRUSR: u16 = 0o400;
    pub const S_IWUSR: u16 = 0o200;
    pub const S_IXUSR: u16 = 0o100;
    /// In a directory: only a file's owner (or root) may remove or rename it.
    pub const S_ISVTX: u16 = 0o1000;
}

/// Pseudo-terminals (`PTY_OPEN`, `PTY_CTL`).
///
/// Bytes written to the master are the keyboard: in canonical mode they are
/// collected into lines (Backspace erases, Ctrl+U clears the line, Enter or
/// Ctrl+D hands the line over, Ctrl+D on an empty line is end of file), echoed
/// back if `ECHO`, and Ctrl+C / Ctrl+\ send `SIGINT` / `SIGQUIT` to the
/// foreground process if `ISIG`. Bytes written to the slave are the screen:
/// a newline becomes carriage return + newline if `ONLCR`.
pub mod pty {
    /// Mode bits.
    pub const ECHO: usize = 1;
    pub const ICANON: usize = 2;
    pub const ISIG: usize = 4;
    pub const ONLCR: usize = 8;
    /// Carriage return typed becomes a newline.
    pub const ICRNL: usize = 16;
    /// A new terminal's mode, as a Unix terminal starts.
    pub const DEFAULT_MODE: usize = ECHO | ICANON | ISIG | ONLCR | ICRNL;
    /// Longest line being typed in canonical mode; further characters are dropped.
    pub const MAX_LINE: usize = 4096;
    /// `PTY_OPEN` flag: reading the master returns `EAGAIN` instead of waiting.
    pub const MASTER_NONBLOCK: usize = 1;

    /// `PTY_CTL` commands.
    pub mod cmd {
        /// -> mode bits.
        pub const GET_MODE: usize = 1;
        /// `arg` = mode bits (unknown bits: `EINVAL`).
        pub const SET_MODE: usize = 2;
        /// -> `rows << 16 | cols`.
        pub const GET_SIZE: usize = 3;
        /// `arg` = `rows << 16 | cols` (each 1..=4096); sends `SIGWINCH` to the
        /// foreground process when it changes.
        pub const SET_SIZE: usize = 4;
        /// -> process that gets the terminal's signals (0: none).
        pub const GET_FG: usize = 5;
        /// `arg` = pid (0 for none; `ESRCH` if it does not exist).
        pub const SET_FG: usize = 6;
    }
}

/// Local (same machine) stream sockets: `LOCAL_*` calls and `SOCKETPAIR`.
pub mod local {
    /// Longest name (as a Unix-domain socket path).
    pub const MAX_NAME: usize = 108;
    /// Longest queue of connections waiting for `LOCAL_ACCEPT`.
    pub const MAX_BACKLOG: usize = 128;
    /// Flag: reads, writes and accepts return `EAGAIN` instead of waiting.
    pub const NONBLOCK: usize = 1;
}

/// `FCNTL` commands (values as on Linux).
pub mod fcntl {
    /// Duplicate onto the lowest free descriptor >= `arg`.
    pub const DUPFD: usize = 0;
    /// The descriptor's access flags ([`open`](crate::open) `READ`/`WRITE`/`APPEND`).
    pub const GETFL: usize = 3;
}

/// POSIX signals (numbers as on Linux, so a C library maps them one to one).
///
/// Default actions: `CHLD`, `CONT`, `URG` and `WINCH` are ignored; every other
/// signal ends the process (exit code `-signal`). `KILL` cannot be caught,
/// blocked or ignored. Stopping (`STOP`, `TSTP`, `TTIN`, `TTOU`) is not
/// supported: sending them gives `ENOSYS`.
pub mod sig {
    pub const HUP: u32 = 1;
    pub const INT: u32 = 2;
    pub const QUIT: u32 = 3;
    pub const ILL: u32 = 4;
    pub const TRAP: u32 = 5;
    pub const ABRT: u32 = 6;
    pub const BUS: u32 = 7;
    pub const FPE: u32 = 8;
    pub const KILL: u32 = 9;
    pub const USR1: u32 = 10;
    pub const SEGV: u32 = 11;
    pub const USR2: u32 = 12;
    pub const PIPE: u32 = 13;
    pub const ALRM: u32 = 14;
    pub const TERM: u32 = 15;
    pub const CHLD: u32 = 17;
    pub const CONT: u32 = 18;
    pub const STOP: u32 = 19;
    pub const TSTP: u32 = 20;
    pub const TTIN: u32 = 21;
    pub const TTOU: u32 = 22;
    pub const URG: u32 = 23;
    pub const WINCH: u32 = 28;
    /// Highest signal number.
    pub const MAX: u32 = 31;

    /// Handler values with a special meaning.
    pub const DFL: usize = 0;
    pub const IGN: usize = 1;

    /// `SIG_MASK` operations.
    pub const BLOCK: usize = 0;
    pub const UNBLOCK: usize = 1;
    pub const SETMASK: usize = 2;

    /// Bit of `s` in a signal set.
    pub const fn bit(s: u32) -> u64 {
        1 << s
    }

    /// Ignored when no handler is installed.
    pub const fn default_ignored(s: u32) -> bool {
        matches!(s, CHLD | CONT | URG | WINCH)
    }

    /// Stop signals (not supported).
    pub const fn is_stop(s: u32) -> bool {
        matches!(s, STOP | TSTP | TTIN | TTOU)
    }

    pub fn name(s: u32) -> &'static str {
        match s {
            HUP => "SIGHUP",
            INT => "SIGINT",
            QUIT => "SIGQUIT",
            ILL => "SIGILL",
            TRAP => "SIGTRAP",
            ABRT => "SIGABRT",
            BUS => "SIGBUS",
            FPE => "SIGFPE",
            KILL => "SIGKILL",
            USR1 => "SIGUSR1",
            SEGV => "SIGSEGV",
            USR2 => "SIGUSR2",
            PIPE => "SIGPIPE",
            ALRM => "SIGALRM",
            TERM => "SIGTERM",
            CHLD => "SIGCHLD",
            CONT => "SIGCONT",
            STOP => "SIGSTOP",
            TSTP => "SIGTSTP",
            TTIN => "SIGTTIN",
            TTOU => "SIGTTOU",
            URG => "SIGURG",
            WINCH => "SIGWINCH",
            _ => "signal",
        }
    }

    /// The signal a CPU fault raises (`fault` kinds from [`crate::fault`]).
    pub fn for_fault(kind: i32) -> Option<u32> {
        match kind {
            crate::fault::PAGE_FAULT | crate::fault::PROTECTION => Some(SEGV),
            crate::fault::ILLEGAL_INSTRUCTION => Some(ILL),
            crate::fault::DIVIDE => Some(FPE),
            _ => None,
        }
    }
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
    /// Permission denied (e.g. mapping a file not opened for reading).
    pub const EACCES: isize = 13;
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
    /// Too many symbolic links in a path (a loop).
    pub const ELOOP: isize = 40;
    pub const ENOSYS: isize = 38;
    pub const ENOTEMPTY: isize = 39;
    pub const ETIMEDOUT: isize = 110;
    pub const ECONNREFUSED: isize = 111;
    pub const EHOSTUNREACH: isize = 113;
    pub const ENOTCONN: isize = 107;
    /// Not a socket (or not the kind of socket the call needs).
    pub const ENOTSOCK: isize = 88;
    /// The local socket name is already listened on.
    pub const EADDRINUSE: isize = 98;
    /// Not a terminal (`PTY_CTL` on another kind of descriptor).
    pub const ENOTTY: isize = 25;
    pub const ENETDOWN: isize = 100;

    pub fn name(e: isize) -> &'static str {
        match e.unsigned_abs() as isize {
            EPERM => "operation not permitted",
            EACCES => "permission denied",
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
            ELOOP => "too many levels of symbolic links",
            ENOSYS => "not implemented",
            ENOTEMPTY => "directory not empty",
            ETIMEDOUT => "timed out",
            ECONNREFUSED => "connection refused",
            EHOSTUNREACH => "host unreachable",
            ENOTCONN => "not connected",
            ENOTSOCK => "not a socket",
            EADDRINUSE => "address in use",
            ENOTTY => "not a terminal",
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

/// `POLL` events (values as on Linux).
pub mod poll {
    /// Data to read (or end of file: reading will not block).
    pub const IN: u16 = 0x001;
    /// Writing will not block.
    pub const OUT: u16 = 0x004;
    /// Error condition (always reported).
    pub const ERR: u16 = 0x008;
    /// The other end is gone (always reported).
    pub const HUP: u16 = 0x010;
    /// Not an open descriptor (always reported).
    pub const NVAL: u16 = 0x020;
    /// Largest number of entries per call.
    pub const MAX_FDS: usize = 256;
}

/// One `POLL` entry. A negative `fd` is skipped (`revents` 0).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollFd {
    pub fd: i32,
    pub events: u16,
    pub revents: u16,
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
    /// Size of the main thread's stack (filled lazily: unused pages cost nothing).
    /// Interpreters such as the Browser's JavaScript recurse deeply.
    pub const STACK_SIZE: usize = 8 * 1024 * 1024;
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
    /// Vertical wheel: `code` = steps as `i32`, positive when the wheel is
    /// turned towards the user (scroll down); x/y = pointer in the window.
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
    /// Horizontal wheel or tilt: `code` = steps as `i32`, positive to the
    /// right; x/y as for `WHEEL`.
    pub const HWHEEL: u16 = 20;
    /// (desktop only) The notification list changed.
    pub const NOTIFICATIONS_CHANGED: u16 = 21;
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

/// Pointer shapes for `WIN_SET_CURSOR` (the window server also uses the
/// resize shapes over window edges).
pub mod cursor {
    pub const ARROW: u32 = 0;
    /// Text I-beam.
    pub const TEXT: u32 = 1;
    /// Pointing hand (links).
    pub const HAND: u32 = 2;
    pub const MOVE: u32 = 3;
    /// Left-right resize.
    pub const RESIZE_EW: u32 = 4;
    /// Up-down resize.
    pub const RESIZE_NS: u32 = 5;
    /// Top-left to bottom-right resize.
    pub const RESIZE_NWSE: u32 = 6;
    /// Top-right to bottom-left resize.
    pub const RESIZE_NESW: u32 = 7;
    pub const BUSY: u32 = 8;
    pub const NOT_ALLOWED: u32 = 9;
    /// Number of shapes; ids from here on are refused.
    pub const COUNT: u32 = 10;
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
    /// Owner and group.
    pub uid: u32,
    pub gid: u32,
    /// Permission bits (`0o7777` at most; see [`user`](crate::user)).
    pub mode: u16,
    pub is_dir: u8,
    pub read_only: u8,
    /// A symbolic link (only seen by calls that do not follow links).
    pub is_link: u8,
    pub _pad: [u8; 3],
}

/// What ACPI reports about power (`POWER_INFO`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PowerInfo {
    /// Named objects in the ACPI namespace (0: no ACPI, e.g. a device-tree boot).
    pub objects: u32,
    /// 1 if presses of a power button are handled (they shut down cleanly).
    pub power_button: u8,
    /// Batteries present.
    pub batteries: u8,
    /// Charge of the first battery in percent (255: unknown or no battery).
    pub percent: u8,
    /// 1 charging, 2 discharging, 0 neither or unknown.
    pub battery_state: u8,
    /// AC adapter: 0 none found, 1 plugged in, 2 unplugged.
    pub ac: u8,
    /// Lid: 0 none, 1 open, 2 closed.
    pub lid: u8,
    pub _pad: [u8; 2],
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

/// What the compositor has done since boot (`WM_STATS`): frames composed,
/// time spent composing them (nanoseconds), pixels redrawn.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WmStats {
    pub frames: u64,
    pub compose_ns_total: u64,
    pub compose_ns_max: u64,
    pub compose_ns_last: u64,
    pub pixels: u64,
    /// Of `compose_ns_total`: converting to the display's format and copying
    /// out (`present`), and handing the frame to the display (`flush`, e.g.
    /// a virtio-gpu transfer).
    pub present_ns_total: u64,
    pub flush_ns_total: u64,
    /// Redrawn areas that a window hid completely (nothing under it drawn).
    pub occluded: u64,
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
    /// The tray clock in 12-hour form (1) instead of 24-hour (0).
    pub const CLOCK_12H: usize = 10;
    /// Years in the Christian era (1) even in Thai, instead of the Buddhist era (0).
    pub const ERA_CE: usize = 11;
    /// Do Not Disturb (1): notifications are kept without showing a toast.
    pub const DND: usize = 12;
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
    /// Most connections a listening socket keeps waiting.
    pub const MAX_BACKLOG: usize = 16;
    /// Largest UDP datagram sent or received (no IP fragmentation).
    pub const MAX_DATAGRAM: usize = 1472;
    /// `NET_SETOPT` options.
    pub const OPT_RECV_TIMEOUT: usize = 1;
    pub const OPT_SEND_TIMEOUT: usize = 2;
    pub const OPT_NONBLOCK: usize = 3;
    /// `NET_SHUTDOWN` directions.
    pub const SHUT_READ: usize = 0;
    pub const SHUT_WRITE: usize = 1;
    pub const SHUT_BOTH: usize = 2;
}

/// A socket address for the `NET_*` calls.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SockAddr {
    /// [`sock::AF_INET`] (address in the first 4 bytes of `ip`) or [`sock::AF_INET6`].
    pub family: u32,
    pub port: u16,
    pub _pad: u16,
    pub ip: [u8; 16],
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

/// Longest path (in bytes) a system call accepts, and the longest symbolic
/// link target. The C library's `PATH_MAX` is the same value.
pub const MAX_PATH: usize = 4096;

#[cfg(test)]
mod tests {
    #[test]
    fn signals() {
        use super::sig;
        // Numbers match Linux (a C library relies on it).
        assert_eq!((sig::INT, sig::KILL, sig::SEGV, sig::TERM, sig::CHLD), (2, 9, 11, 15, 17));
        assert_eq!(sig::bit(sig::MAX), 1 << 31);
        assert!(sig::default_ignored(sig::CHLD) && sig::default_ignored(sig::WINCH));
        assert!(!sig::default_ignored(sig::TERM) && !sig::default_ignored(sig::KILL));
        assert!(sig::is_stop(sig::STOP) && sig::is_stop(sig::TSTP) && !sig::is_stop(sig::CONT));
        assert_eq!(sig::for_fault(super::fault::PAGE_FAULT), Some(sig::SEGV));
        assert_eq!(sig::for_fault(super::fault::PROTECTION), Some(sig::SEGV));
        assert_eq!(sig::for_fault(super::fault::ILLEGAL_INSTRUCTION), Some(sig::ILL));
        assert_eq!(sig::for_fault(super::fault::DIVIDE), Some(sig::FPE));
        // A bad system-call pointer or a panic is not something a handler can fix.
        assert_eq!(sig::for_fault(super::fault::BAD_SYSCALL_POINTER), None);
        assert_eq!(sig::for_fault(super::fault::PANIC), None);
        assert_eq!(sig::name(sig::USR1), "SIGUSR1");
        assert_eq!(sig::name(99), "signal");
    }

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
        assert_eq!(core::mem::size_of::<PollFd>(), 4 + 2 + 2);
        assert_eq!(core::mem::size_of::<ProcInfo>(), 6 * 4 + 8 + 8 + 32);
        assert_eq!(core::mem::size_of::<SysInfo>(), 4 * 8 + 4 * 4 + 32);
        assert_eq!(core::mem::size_of::<CpuStat>(), 8 + 8 + 4 + 4);
        assert_eq!(core::mem::size_of::<PowerInfo>(), 4 + 6 + 2);
        assert_eq!(core::mem::size_of::<Stat>(), 8 + 8 + 4 + 4 + 2 + 1 + 1 + 1 + 3);
        assert_eq!(core::mem::size_of::<ScreenInfo>(), 6 * 4);
        assert_eq!(core::mem::size_of::<WmStats>(), 8 * 8);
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
