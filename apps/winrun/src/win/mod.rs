//! Win32 API shims: state shared by the DLL modules, string and path helpers,
//! and import resolution.
//!
//! Every exported function is an `extern "win64"` Rust function whose address
//! is written into the program's import address table. Variadic C functions
//! (printf, scanf, ...) go through small naked trampolines (`asm.rs`) that
//! spill the four register arguments next to the stack arguments so the Rust
//! side can walk them like a Windows `va_list`.
//!
//! Strings: the "ANSI" code page is UTF-8 (`GetACP` returns 65001), so the
//! `...A` functions take and return UTF-8, and `...W` functions convert from
//! and to UTF-16.

// Shim functions keep their Win32 / C runtime names.
#![allow(non_snake_case)]

pub mod asm;
pub mod crt;
pub mod fmt;
pub mod handles;
pub mod heap;
pub mod kernel32;
pub mod misc;
pub mod user32;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use rt::sync::Mutex;

/// Win32 error codes used by the shims.
#[allow(dead_code)]
pub mod error {
    pub const SUCCESS: u32 = 0;
    pub const INVALID_FUNCTION: u32 = 1;
    pub const FILE_NOT_FOUND: u32 = 2;
    pub const PATH_NOT_FOUND: u32 = 3;
    pub const TOO_MANY_OPEN_FILES: u32 = 4;
    pub const ACCESS_DENIED: u32 = 5;
    pub const INVALID_HANDLE: u32 = 6;
    pub const NOT_ENOUGH_MEMORY: u32 = 8;
    pub const NO_MORE_FILES: u32 = 18;
    pub const WRITE_PROTECT: u32 = 19;
    pub const NOT_SUPPORTED: u32 = 50;
    pub const FILE_EXISTS: u32 = 80;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const BROKEN_PIPE: u32 = 109;
    pub const INSUFFICIENT_BUFFER: u32 = 122;
    pub const CALL_NOT_IMPLEMENTED: u32 = 120;
    pub const MOD_NOT_FOUND: u32 = 126;
    pub const PROC_NOT_FOUND: u32 = 127;
    pub const DIR_NOT_EMPTY: u32 = 145;
    pub const ALREADY_EXISTS: u32 = 183;
    pub const ENVVAR_NOT_FOUND: u32 = 203;
    pub const NO_UNICODE_TRANSLATION: u32 = 1113;
    pub const INVALID_ADDRESS: u32 = 487;
    pub const DISK_FULL: u32 = 112;
    pub const HANDLE_EOF: u32 = 38;
    pub const NEGATIVE_SEEK: u32 = 131;
    pub const TIMEOUT: u32 = 1460;
}

static LAST_ERROR: AtomicU32 = AtomicU32::new(0);

pub fn set_last_error(e: u32) {
    LAST_ERROR.store(e, Ordering::Relaxed);
}

pub fn last_error() -> u32 {
    LAST_ERROR.load(Ordering::Relaxed)
}

/// Map an Ochre errno (negative syscall result) to a Win32 error code.
pub fn win_error(e: isize) -> u32 {
    use abi::err::*;
    match -e {
        ENOENT => error::FILE_NOT_FOUND,
        ENOTDIR => error::PATH_NOT_FOUND,
        EPERM | EISDIR => error::ACCESS_DENIED,
        EROFS => error::WRITE_PROTECT,
        EEXIST => error::FILE_EXISTS,
        ENOSPC => error::DISK_FULL,
        EMFILE | ENFILE => error::TOO_MANY_OPEN_FILES,
        ENOMEM => error::NOT_ENOUGH_MEMORY,
        EBADF => error::INVALID_HANDLE,
        ENOTEMPTY => error::DIR_NOT_EMPTY,
        EINVAL => error::INVALID_PARAMETER,
        ENOSYS => error::CALL_NOT_IMPLEMENTED,
        _ => error::ACCESS_DENIED,
    }
}

/// Fail with a Win32 error: sets the last error and returns `v`.
pub fn fail<T>(e: u32, v: T) -> T {
    set_last_error(e);
    v
}

// ---- process information -------------------------------------------------------------

/// Facts about the running program, fixed after loading.
pub struct Process {
    /// Ochre path of the .exe.
    pub exe: String,
    /// Image base and size.
    pub base: usize,
    pub size: usize,
    /// Command line in UTF-8 and UTF-16 (NUL-terminated, never freed).
    pub cmdline_a: usize,
    pub cmdline_w: usize,
    /// argv for __getmainargs (NUL-terminated arrays of C strings).
    pub argc: i32,
    pub argv_a: usize,
    pub argv_w: usize,
    /// Fake thread environment block (see loader.rs).
    pub teb: usize,
}

pub static PROCESS: Mutex<Option<Process>> = Mutex::new(None);

/// Run `f` with the process facts (they are always set before any shim runs).
pub fn with_process<R>(f: impl FnOnce(&Process) -> R) -> Option<R> {
    PROCESS.lock().as_ref().map(f)
}

pub fn image_base() -> usize {
    with_process(|p| p.base).unwrap_or(0)
}

/// Current directory (Ochre path, no trailing slash except for "/").
pub static CWD: Mutex<String> = Mutex::new(String::new());

/// Environment variables (name, value).
pub static ENV: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

pub fn getenv(name: &str) -> Option<String> {
    ENV.lock().iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
}

pub fn setenv(name: &str, value: Option<&str>) {
    let mut env = ENV.lock();
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    if let Some(v) = value {
        env.push((String::from(name), String::from(v)));
    }
}

/// Initialise command line, environment and current directory.
pub fn init_process(exe: &str, args: &[String], base: usize, size: usize, teb: usize) {
    let winexe = to_windows_path(exe);
    let mut cmd = quote_arg(&winexe);
    let mut argv: Vec<String> = alloc::vec![winexe.clone()];
    for a in args {
        cmd.push(' ');
        cmd.push_str(&quote_arg(a));
        argv.push(a.clone());
    }
    let cmdline_a = leak_cstr(cmd.as_bytes());
    let cmdline_w = leak_wstr(&cmd);
    let ptrs_a: Vec<usize> = argv.iter().map(|a| leak_cstr(a.as_bytes())).chain(core::iter::once(0)).collect();
    let ptrs_w: Vec<usize> = argv.iter().map(|a| leak_wstr(a)).chain(core::iter::once(0)).collect();
    let argv_a = Box::leak(ptrs_a.into_boxed_slice()).as_ptr() as usize;
    let argv_w = Box::leak(ptrs_w.into_boxed_slice()).as_ptr() as usize;
    *PROCESS.lock() = Some(Process { exe: String::from(exe), base, size, cmdline_a, cmdline_w, argc: argv.len() as i32, argv_a, argv_w, teb });
    let dir = match exe.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(i) => String::from(&exe[..i]),
    };
    *CWD.lock() = dir;
    let mut env = ENV.lock();
    for (k, v) in [
        ("ALLUSERSPROFILE", "C:\\home"),
        ("APPDATA", "C:\\home"),
        ("COMPUTERNAME", "OCHRE"),
        ("HOMEDRIVE", "C:"),
        ("HOMEPATH", "\\home"),
        ("LOCALAPPDATA", "C:\\home"),
        ("NUMBER_OF_PROCESSORS", "1"),
        ("OS", "Windows_NT"),
        ("PATH", "C:\\sys\\apps;C:\\home\\apps"),
        ("PROCESSOR_ARCHITECTURE", "AMD64"),
        ("SystemDrive", "C:"),
        ("SystemRoot", "C:\\sys"),
        ("TEMP", "C:\\tmp"),
        ("TMP", "C:\\tmp"),
        ("USERNAME", "user"),
        ("USERPROFILE", "C:\\home"),
        ("windir", "C:\\sys"),
    ] {
        env.push((String::from(k), String::from(v)));
    }
    let n = rt::sysinfo().ncpu.max(1);
    if let Some(e) = env.iter_mut().find(|(k, _)| k == "NUMBER_OF_PROCESSORS") {
        e.1 = alloc::format!("{}", n);
    }
}

/// Quote a command line argument the way CommandLineToArgvW expects.
fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return String::from(a);
    }
    let mut s = String::from("\"");
    let mut backslashes = 0;
    for c in a.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..backslashes * 2 + 1 {
                    s.push('\\');
                }
                backslashes = 0;
                s.push('"');
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            for _ in 0..backslashes {
                s.push('\\');
            }
            backslashes = 0;
            s.push(c);
        }
    }
    for _ in 0..backslashes * 2 {
        s.push('\\');
    }
    s.push('"');
    s
}

// ---- strings --------------------------------------------------------------------------

/// LLVM turns NUL-scanning loops into calls to the C `strlen`, which the
/// Ochre runtime does not provide; this is it (volatile reads keep the loop
/// from being turned into a call to itself).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(s: *const core::ffi::c_char) -> usize {
    let s = s as *const u8;
    let mut n = 0;
    while unsafe { core::ptr::read_volatile(s.add(n)) } != 0 {
        n += 1;
    }
    n
}

/// Copy bytes into a new NUL-terminated buffer that lives for the rest of the process.
pub fn leak_cstr(s: &[u8]) -> usize {
    let mut v = Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s);
    v.push(0);
    Box::leak(v.into_boxed_slice()).as_ptr() as usize
}

pub fn leak_wstr(s: &str) -> usize {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    Box::leak(v.into_boxed_slice()).as_ptr() as usize
}

/// A NUL-terminated byte string from the program (NULL gives an empty slice).
///
/// # Safety
/// `p` must be NULL or point to a NUL-terminated string.
pub unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

/// A NUL-terminated UTF-16 string from the program.
///
/// # Safety
/// `p` must be NULL or point to a NUL-terminated string.
pub unsafe fn wstr<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

/// # Safety
/// See [`cstr`].
pub unsafe fn cstring(p: *const u8) -> String {
    String::from_utf8_lossy(unsafe { cstr(p) }).into_owned()
}

/// # Safety
/// See [`wstr`].
pub unsafe fn wstring(p: *const u16) -> String {
    String::from_utf16_lossy(unsafe { wstr(p) })
}

/// Store `s` (plus a NUL) in a caller buffer of `cap` bytes, Windows style:
/// returns the length without the NUL on success, or the size needed
/// including the NUL when the buffer is too small.
///
/// # Safety
/// `buf` must be valid for `cap` bytes (or `cap` is 0).
pub unsafe fn put_cstr(buf: *mut u8, cap: usize, s: &[u8]) -> u32 {
    if buf.is_null() || cap < s.len() + 1 {
        set_last_error(error::INSUFFICIENT_BUFFER);
        return (s.len() + 1) as u32;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        *buf.add(s.len()) = 0;
    }
    s.len() as u32
}

/// UTF-16 version of [`put_cstr`]; `cap` counts characters.
///
/// # Safety
/// `buf` must be valid for `cap` UTF-16 units.
pub unsafe fn put_wstr(buf: *mut u16, cap: usize, s: &str) -> u32 {
    let w: Vec<u16> = s.encode_utf16().collect();
    if buf.is_null() || cap < w.len() + 1 {
        set_last_error(error::INSUFFICIENT_BUFFER);
        return (w.len() + 1) as u32;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), buf, w.len());
        *buf.add(w.len()) = 0;
    }
    w.len() as u32
}

/// Copy as much of `s` as fits (truncating) into a fixed-size char array, NUL-terminated.
///
/// # Safety
/// `buf` must be valid for `cap` bytes.
pub unsafe fn put_cstr_trunc(buf: *mut u8, cap: usize, s: &[u8]) {
    if cap == 0 || buf.is_null() {
        return;
    }
    let n = s.len().min(cap - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
}

/// # Safety
/// `buf` must be valid for `cap` UTF-16 units.
pub unsafe fn put_wstr_trunc(buf: *mut u16, cap: usize, s: &str) {
    if cap == 0 || buf.is_null() {
        return;
    }
    let mut n = 0;
    for u in s.encode_utf16() {
        if n + 1 >= cap {
            break;
        }
        unsafe { *buf.add(n) = u };
        n += 1;
    }
    unsafe { *buf.add(n) = 0 };
}

// ---- paths ----------------------------------------------------------------------------

/// Translate a Windows path (`C:\home\a.txt`, `..\b`, `/home/x`) to an Ochre path.
/// Drive C: is the Ochre root and D: is the USB stick (`/usb`); relative paths
/// are resolved against the current directory.
pub fn to_ochre_path(p: &str) -> String {
    let mut s: String = p.replace('\\', "/");
    for pre in ["//?/", "//./"] {
        if let Some(r) = s.strip_prefix(pre) {
            s = String::from(r);
        }
    }
    let b = s.as_bytes();
    let abs: String = if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        let rest = &s[2..];
        let root = if b[0].eq_ignore_ascii_case(&b'd') { "/usb" } else { "" };
        if rest.starts_with('/') {
            alloc::format!("{}{}", root, rest)
        } else {
            // "C:foo" is relative to the current directory of that drive.
            alloc::format!("{}/{}", if root.is_empty() { CWD.lock().clone() } else { String::from(root) }, rest)
        }
    } else if s.starts_with('/') {
        s.clone()
    } else {
        let cwd = CWD.lock().clone();
        alloc::format!("{}/{}", cwd, s)
    };
    normalize(&abs)
}

/// Collapse `.`, `..` and repeated slashes.
pub fn normalize(p: &str) -> String {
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
    let mut out = String::from("/");
    out.push_str(&parts.join("/"));
    // Windows ignores trailing dots and spaces in file names.
    while out.len() > 1 && (out.ends_with('.') || out.ends_with(' ')) && !out.ends_with("/.") {
        out.pop();
    }
    out
}

/// An Ochre path as Windows sees it (`/home/a.txt` -> `C:\home\a.txt`).
pub fn to_windows_path(p: &str) -> String {
    if let Some(r) = p.strip_prefix("/usb") {
        if r.is_empty() || r.starts_with('/') {
            return alloc::format!("D:{}", if r.is_empty() { "\\" } else { "" }) + &r.replace('/', "\\");
        }
    }
    alloc::format!("C:{}", p.replace('/', "\\"))
}

// ---- time -----------------------------------------------------------------------------

/// 100 ns intervals between 1601-01-01 and 1970-01-01.
pub const EPOCH_DIFF: u64 = 116_444_736_000_000_000;

pub fn filetime_now() -> u64 {
    rt::time::now_ms() * 10_000 + EPOCH_DIFF
}

pub fn filetime_from_unix(secs: u64) -> u64 {
    secs * 10_000_000 + EPOCH_DIFF
}

// ---- import resolution ----------------------------------------------------------------

/// Which shim module serves a DLL name (lower case, without ".dll").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Module {
    Kernel32,
    Crt,
    User32,
    Ntdll,
    Other,
}

pub fn module_for(dll: &str) -> Module {
    let d = dll.to_ascii_lowercase();
    let d = d.strip_suffix(".dll").unwrap_or(&d);
    if d == "kernel32" || d == "kernelbase" || d.starts_with("api-ms-win-core-") {
        Module::Kernel32
    } else if d == "msvcrt" || d == "ucrtbase" || d.starts_with("api-ms-win-crt-") || d.starts_with("msvcr") || d == "crtdll" {
        Module::Crt
    } else if d == "user32" {
        Module::User32
    } else if d == "ntdll" {
        Module::Ntdll
    } else {
        Module::Other
    }
}

/// Fake module handles returned by GetModuleHandle/LoadLibrary for the shim DLLs.
pub const MODULE_HANDLE_BASE: usize = 0x7ff0_0000_0000;

pub fn module_handle(m: Module) -> usize {
    MODULE_HANDLE_BASE + 0x10000 * (m as usize + 1)
}

pub fn module_from_handle(h: usize) -> Option<Module> {
    [Module::Kernel32, Module::Crt, Module::User32, Module::Ntdll, Module::Other].into_iter().find(|&m| module_handle(m) == h)
}

/// Address of an exported function or variable, if a shim implements it.
pub fn lookup(m: Module, name: &str) -> Option<usize> {
    match m {
        Module::Kernel32 => kernel32::lookup(name).or_else(|| misc::lookup_kernel32_extra(name)),
        Module::Crt => crt::lookup(name),
        Module::User32 => user32::lookup(name),
        Module::Ntdll => misc::lookup_ntdll(name).or_else(|| crt::lookup_ntdll_crt(name)),
        Module::Other => misc::lookup_other(name),
    }
}

/// Unimplemented functions that the program called (for the final report).
pub static MISSING_CALLED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Describes one unresolved import; its address is baked into a stub thunk.
struct Unknown {
    name: String,
    called: AtomicU32,
}

/// Entered (via a thunk) when the program calls an import no shim implements:
/// log it once, set ERROR_CALL_NOT_IMPLEMENTED and return 0.
unsafe extern "win64" fn unknown_called(info: *const Unknown) -> usize {
    let u = unsafe { &*info };
    if u.called.swap(1, Ordering::Relaxed) == 0 {
        rt::println!("winrun: unimplemented {} called, returning 0", u.name);
        MISSING_CALLED.lock().push(u.name.clone());
    }
    set_last_error(error::CALL_NOT_IMPLEMENTED);
    0
}

/// Executable stub thunks for unresolved imports. Each is
/// `mov rcx, info; mov rax, unknown_called; jmp rax` (22 bytes).
pub struct ThunkPage {
    base: usize,
    used: usize,
}

const THUNK_SIZE: usize = 24;
pub const THUNK_PAGE: usize = 64 * 1024;

impl ThunkPage {
    pub fn new() -> Option<ThunkPage> {
        rt::heap::mmap(THUNK_PAGE, abi::mmap::READ | abi::mmap::WRITE).map(|base| ThunkPage { base, used: 0 })
    }

    /// A stub for `dll!name`, or None when the page is full.
    pub fn stub(&mut self, label: String) -> Option<usize> {
        if self.used + THUNK_SIZE > THUNK_PAGE {
            return None;
        }
        let info = Box::leak(Box::new(Unknown { name: label, called: AtomicU32::new(0) })) as *const Unknown as u64;
        let target = unknown_called as *const () as u64;
        let p = self.base + self.used;
        let mut code = [0u8; THUNK_SIZE];
        code[0] = 0x48;
        code[1] = 0xb9;
        code[2..10].copy_from_slice(&info.to_le_bytes());
        code[10] = 0x48;
        code[11] = 0xb8;
        code[12..20].copy_from_slice(&target.to_le_bytes());
        code[20] = 0xff;
        code[21] = 0xe0;
        code[22] = 0xcc;
        code[23] = 0xcc;
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), p as *mut u8, THUNK_SIZE) };
        self.used += THUNK_SIZE;
        Some(p)
    }

    /// Make the thunks executable (and read-only).
    pub fn seal(self) -> bool {
        rt::mprotect(self.base, THUNK_PAGE, abi::mmap::READ | abi::mmap::EXEC).is_ok()
    }
}

/// Log a message once per distinct text.
pub fn log_once(msg: &'static str) {
    static SEEN: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut s = SEEN.lock();
    if !s.contains(&msg) {
        s.push(msg);
        rt::println!("winrun: {}", msg);
    }
}

/// Record the first (main) thread's stack in the emulated TEB
/// (NT_TIB.StackBase / StackLimit); later threads share the TEB and keep it.
pub fn set_stack_bounds(low: usize, high: usize) {
    let Some(teb) = with_process(|p| p.teb) else { return };
    if teb == 0 {
        return;
    }
    unsafe {
        let base = (teb + 8) as *mut usize;
        if *base == 0 {
            *base = high;
            *((teb + 16) as *mut usize) = low;
        }
    }
}

/// Number of TLS slots (TlsAlloc) handed out.
pub static TLS_NEXT: AtomicUsize = AtomicUsize::new(0);

/// Current thread id (Ochre tid).
pub fn tid() -> u32 {
    rt::sys::call0(rt::sys::GETTID) as u32
}
