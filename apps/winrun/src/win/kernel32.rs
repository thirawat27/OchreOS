//! kernel32.dll: files, console, memory, processes and threads, time,
//! synchronisation, environment and module functions.
//!
//! All functions use the Windows x64 calling convention. BOOL results are
//! 1 / 0; on failure the last error is set (see [`super::fail`]).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use super::handles::{self, Kind, Obj, WaitKind, Waitable};
use super::{cstr, cstring, error, fail, heap, set_last_error, to_ochre_path, wstring};
use crate::host;
use rt::sync::Mutex;

pub const TRUE: u32 = 1;
pub const FALSE: u32 = 0;

// ---- handle I/O (shared with the C runtime) -------------------------------------------

/// Write to a handle (console, file or NUL). Returns bytes written or a Win32 error.
pub fn handle_write(h: usize, data: &[u8]) -> Result<usize, u32> {
    match handles::kind(h) {
        Some(Kind::Console(1 | 2)) => {
            host::write(data);
            Ok(data.len())
        }
        Some(Kind::Console(_)) => Err(error::ACCESS_DENIED),
        Some(Kind::File { fd, append }) => {
            if append {
                rt::sys::call3(rt::sys::SEEK, fd, 0, abi::seek::END);
            }
            let r = rt::sys::call3(rt::sys::WRITE, fd, data.as_ptr() as usize, data.len());
            if r < 0 { Err(super::win_error(r)) } else { Ok(r as usize) }
        }
        Some(Kind::Null) => Ok(data.len()),
        _ => Err(error::INVALID_HANDLE),
    }
}

/// Read from a handle. Console input waits for a whole line ("cooked" mode).
pub fn handle_read(h: usize, buf: &mut [u8]) -> Result<usize, u32> {
    match handles::kind(h) {
        Some(Kind::Console(0)) => Ok(host::read_line(buf)),
        Some(Kind::Console(_)) => Err(error::ACCESS_DENIED),
        Some(Kind::File { fd, .. }) => {
            let r = rt::sys::call3(rt::sys::READ, fd, buf.as_mut_ptr() as usize, buf.len());
            if r < 0 { Err(super::win_error(r)) } else { Ok(r as usize) }
        }
        Some(Kind::Null) => Ok(0),
        _ => Err(error::INVALID_HANDLE),
    }
}

/// Seek a file handle (`whence` as abi::seek). Returns the new position.
pub fn handle_seek(h: usize, off: i64, whence: usize) -> Result<u64, u32> {
    match handles::kind(h) {
        Some(Kind::File { fd, .. }) => {
            if whence == abi::seek::SET && off < 0 {
                return Err(error::NEGATIVE_SEEK);
            }
            let r = rt::sys::call3(rt::sys::SEEK, fd, off as usize, whence);
            if r < 0 { Err(super::win_error(r)) } else { Ok(r as u64) }
        }
        Some(Kind::Console(_)) | Some(Kind::Null) => Ok(0),
        _ => Err(error::INVALID_HANDLE),
    }
}

/// Size of a file handle.
pub fn handle_size(h: usize) -> Result<u64, u32> {
    let cur = handle_seek(h, 0, abi::seek::CUR)?;
    let end = handle_seek(h, 0, abi::seek::END)?;
    handle_seek(h, cur as i64, abi::seek::SET)?;
    Ok(end)
}

pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_APPEND_DATA: u32 = 4;
const FILE_WRITE_DATA: u32 = 2;
pub const CREATE_NEW: u32 = 1;
pub const CREATE_ALWAYS: u32 = 2;
pub const OPEN_EXISTING: u32 = 3;
pub const OPEN_ALWAYS: u32 = 4;
pub const TRUNCATE_EXISTING: u32 = 5;
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;

/// Open a file by Windows path. `append` makes every write go to the end.
pub fn open_file(name: &str, access: u32, disposition: u32, flags: u32, append: bool) -> Result<usize, u32> {
    let upper = name.to_ascii_uppercase();
    let base = upper.rsplit(['\\', '/']).next().unwrap_or("");
    match base {
        "CONOUT$" | "CON" => return Ok(handles::STDOUT),
        "CONIN$" => return Ok(handles::STDIN),
        "NUL" => return Ok(handles::insert(Obj::Null)),
        _ => {}
    }
    let path = to_ochre_path(name);
    let st = rt::fs::stat(&path).ok();
    let exists = st.is_some();
    match disposition {
        CREATE_NEW if exists => return Err(error::FILE_EXISTS),
        OPEN_EXISTING | TRUNCATE_EXISTING if !exists => return Err(error::FILE_NOT_FOUND),
        CREATE_NEW | CREATE_ALWAYS | OPEN_EXISTING | OPEN_ALWAYS | TRUNCATE_EXISTING => {}
        _ => return Err(error::INVALID_PARAMETER),
    }
    let mut fl = 0;
    let write = access & (GENERIC_WRITE | FILE_WRITE_DATA | FILE_APPEND_DATA | 0x1000_0000) != 0;
    let read = access & (GENERIC_READ | 1 | 0x1000_0000) != 0 || !write;
    if read {
        fl |= abi::open::READ;
    }
    if write {
        fl |= abi::open::WRITE;
    }
    if st.as_ref().is_some_and(|s| s.is_dir != 0) {
        fl = abi::open::READ | abi::open::DIRECTORY;
    } else {
        if !exists {
            fl |= abi::open::CREATE | abi::open::WRITE;
        }
        if exists && (disposition == CREATE_ALWAYS || disposition == TRUNCATE_EXISTING) {
            fl |= abi::open::TRUNCATE | abi::open::WRITE;
        }
    }
    let r = rt::sys::call3(rt::sys::OPEN, path.as_ptr() as usize, path.len(), fl);
    if r < 0 {
        return Err(super::win_error(r));
    }
    if exists && (disposition == CREATE_ALWAYS || disposition == OPEN_ALWAYS) {
        set_last_error(error::ALREADY_EXISTS);
    } else {
        set_last_error(0);
    }
    let append = append || (access & FILE_APPEND_DATA != 0 && access & (FILE_WRITE_DATA | GENERIC_WRITE) == 0);
    Ok(handles::insert(Obj::File { fd: r as usize, path, append, delete_on_close: flags & FILE_FLAG_DELETE_ON_CLOSE != 0 }))
}

// ---- files ----------------------------------------------------------------------------

fn create_file(name: String, access: u32, disposition: u32, flags: u32) -> usize {
    match open_file(&name, access, disposition, flags, false) {
        Ok(h) => h,
        Err(e) => fail(e, handles::INVALID),
    }
}

unsafe extern "win64" fn CreateFileA(name: *const u8, access: u32, _share: u32, _sec: usize, disp: u32, flags: u32, _tmpl: usize) -> usize {
    create_file(unsafe { cstring(name) }, access, disp, flags)
}

unsafe extern "win64" fn CreateFileW(name: *const u16, access: u32, _share: u32, _sec: usize, disp: u32, flags: u32, _tmpl: usize) -> usize {
    create_file(unsafe { wstring(name) }, access, disp, flags)
}

unsafe extern "win64" fn CloseHandle(h: usize) -> u32 {
    if handles::close(h) { TRUE } else { fail(error::INVALID_HANDLE, FALSE) }
}

unsafe extern "win64" fn ReadFile(h: usize, buf: *mut u8, n: u32, read: *mut u32, _ov: usize) -> u32 {
    if !read.is_null() {
        unsafe { *read = 0 };
    }
    if buf.is_null() && n > 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let b = unsafe { core::slice::from_raw_parts_mut(buf, n as usize) };
    match handle_read(h, b) {
        Ok(k) => {
            if !read.is_null() {
                unsafe { *read = k as u32 };
            }
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

unsafe extern "win64" fn WriteFile(h: usize, buf: *const u8, n: u32, written: *mut u32, _ov: usize) -> u32 {
    if !written.is_null() {
        unsafe { *written = 0 };
    }
    if buf.is_null() && n > 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let b = unsafe { core::slice::from_raw_parts(buf, n as usize) };
    match handle_write(h, b) {
        Ok(k) => {
            if !written.is_null() {
                unsafe { *written = k as u32 };
            }
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

unsafe extern "win64" fn GetFileSize(h: usize, high: *mut u32) -> u32 {
    match handle_size(h) {
        Ok(s) => {
            if !high.is_null() {
                unsafe { *high = (s >> 32) as u32 };
            }
            set_last_error(0);
            s as u32
        }
        Err(e) => fail(e, u32::MAX),
    }
}

unsafe extern "win64" fn GetFileSizeEx(h: usize, out: *mut i64) -> u32 {
    match handle_size(h) {
        Ok(s) => {
            if !out.is_null() {
                unsafe { *out = s as i64 };
            }
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

unsafe extern "win64" fn SetFilePointer(h: usize, lo: i32, hi: *mut i32, method: u32) -> u32 {
    let off = if hi.is_null() { lo as i64 } else { ((unsafe { *hi } as i64) << 32) | (lo as u32 as i64) };
    match handle_seek(h, off, method as usize) {
        Ok(p) => {
            if !hi.is_null() {
                unsafe { *hi = (p >> 32) as i32 };
            }
            set_last_error(0);
            p as u32
        }
        Err(e) => fail(e, u32::MAX),
    }
}

unsafe extern "win64" fn SetFilePointerEx(h: usize, off: i64, newpos: *mut i64, method: u32) -> u32 {
    match handle_seek(h, off, method as usize) {
        Ok(p) => {
            if !newpos.is_null() {
                unsafe { *newpos = p as i64 };
            }
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

unsafe extern "win64" fn FlushFileBuffers(h: usize) -> u32 {
    if let Some(Kind::File { fd, .. }) = handles::kind(h) {
        rt::sys::call1(rt::sys::FSYNC, fd);
    }
    TRUE
}

unsafe extern "win64" fn SetEndOfFile(_h: usize) -> u32 {
    fail(error::NOT_SUPPORTED, FALSE)
}

const FILE_TYPE_DISK: u32 = 1;
const FILE_TYPE_CHAR: u32 = 2;

unsafe extern "win64" fn GetFileType(h: usize) -> u32 {
    match handles::kind(h) {
        Some(Kind::Console(_)) | Some(Kind::Null) => FILE_TYPE_CHAR,
        Some(Kind::File { .. }) => FILE_TYPE_DISK,
        _ => fail(error::INVALID_HANDLE, 0),
    }
}

fn ochre_result(r: rt::fs::Result<()>) -> u32 {
    match r {
        Ok(()) => TRUE,
        Err(e) => fail(super::win_error(e), FALSE),
    }
}

unsafe extern "win64" fn DeleteFileA(name: *const u8) -> u32 {
    ochre_result(rt::fs::remove(&to_ochre_path(&unsafe { cstring(name) })))
}

unsafe extern "win64" fn DeleteFileW(name: *const u16) -> u32 {
    ochre_result(rt::fs::remove(&to_ochre_path(&unsafe { wstring(name) })))
}

unsafe extern "win64" fn CreateDirectoryA(name: *const u8, _sec: usize) -> u32 {
    let p = to_ochre_path(&unsafe { cstring(name) });
    if rt::fs::exists(&p) {
        return fail(error::ALREADY_EXISTS, FALSE);
    }
    ochre_result(rt::fs::mkdir(&p))
}

unsafe extern "win64" fn CreateDirectoryW(name: *const u16, _sec: usize) -> u32 {
    let p = to_ochre_path(&unsafe { wstring(name) });
    if rt::fs::exists(&p) {
        return fail(error::ALREADY_EXISTS, FALSE);
    }
    ochre_result(rt::fs::mkdir(&p))
}

unsafe extern "win64" fn RemoveDirectoryA(name: *const u8) -> u32 {
    ochre_result(rt::fs::remove(&to_ochre_path(&unsafe { cstring(name) })))
}

unsafe extern "win64" fn RemoveDirectoryW(name: *const u16) -> u32 {
    ochre_result(rt::fs::remove(&to_ochre_path(&unsafe { wstring(name) })))
}

fn move_file(from: &str, to: &str, replace: bool) -> u32 {
    let (f, t) = (to_ochre_path(from), to_ochre_path(to));
    if rt::fs::exists(&t) {
        if !replace {
            return fail(error::ALREADY_EXISTS, FALSE);
        }
        let _ = rt::fs::remove(&t);
    }
    ochre_result(rt::fs::rename(&f, &t))
}

unsafe extern "win64" fn MoveFileA(a: *const u8, b: *const u8) -> u32 {
    unsafe { move_file(&cstring(a), &cstring(b), false) }
}

unsafe extern "win64" fn MoveFileW(a: *const u16, b: *const u16) -> u32 {
    unsafe { move_file(&wstring(a), &wstring(b), false) }
}

unsafe extern "win64" fn MoveFileExA(a: *const u8, b: *const u8, flags: u32) -> u32 {
    unsafe { move_file(&cstring(a), &cstring(b), flags & 1 != 0) }
}

unsafe extern "win64" fn MoveFileExW(a: *const u16, b: *const u16, flags: u32) -> u32 {
    unsafe { move_file(&wstring(a), &wstring(b), flags & 1 != 0) }
}

fn copy_file(from: &str, to: &str, fail_if_exists: u32) -> u32 {
    let (f, t) = (to_ochre_path(from), to_ochre_path(to));
    if fail_if_exists != 0 && rt::fs::exists(&t) {
        return fail(error::FILE_EXISTS, FALSE);
    }
    ochre_result(rt::fs::copy(&f, &t))
}

unsafe extern "win64" fn CopyFileA(a: *const u8, b: *const u8, fe: u32) -> u32 {
    unsafe { copy_file(&cstring(a), &cstring(b), fe) }
}

unsafe extern "win64" fn CopyFileW(a: *const u16, b: *const u16, fe: u32) -> u32 {
    unsafe { copy_file(&wstring(a), &wstring(b), fe) }
}

pub const FILE_ATTRIBUTE_READONLY: u32 = 1;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;

fn attributes(st: &abi::Stat) -> u32 {
    let mut a = if st.is_dir != 0 { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_ARCHIVE };
    if st.read_only != 0 {
        a |= FILE_ATTRIBUTE_READONLY;
    }
    a
}

fn file_attributes(name: &str) -> u32 {
    match rt::fs::stat(&to_ochre_path(name)) {
        Ok(st) => attributes(&st),
        Err(e) => fail(super::win_error(e), u32::MAX),
    }
}

unsafe extern "win64" fn GetFileAttributesA(name: *const u8) -> u32 {
    file_attributes(&unsafe { cstring(name) })
}

unsafe extern "win64" fn GetFileAttributesW(name: *const u16) -> u32 {
    file_attributes(&unsafe { wstring(name) })
}

/// WIN32_FILE_ATTRIBUTE_DATA: attributes, three FILETIMEs, size high/low (36 bytes).
unsafe fn attr_data(name: &str, out: *mut u8) -> u32 {
    let st = match rt::fs::stat(&to_ochre_path(name)) {
        Ok(s) => s,
        Err(e) => return fail(super::win_error(e), FALSE),
    };
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let ft = super::filetime_from_unix(st.mtime);
    unsafe {
        core::ptr::write_bytes(out, 0, 36);
        (out as *mut u32).write_unaligned(attributes(&st));
        for k in 0..3 {
            (out.add(4 + k * 8) as *mut u64).write_unaligned(ft);
        }
        (out.add(28) as *mut u32).write_unaligned((st.size >> 32) as u32);
        (out.add(32) as *mut u32).write_unaligned(st.size as u32);
    }
    TRUE
}

unsafe extern "win64" fn GetFileAttributesExA(name: *const u8, _lvl: u32, out: *mut u8) -> u32 {
    unsafe { attr_data(&cstring(name), out) }
}

unsafe extern "win64" fn GetFileAttributesExW(name: *const u16, _lvl: u32, out: *mut u8) -> u32 {
    unsafe { attr_data(&wstring(name), out) }
}

unsafe extern "win64" fn SetFileAttributesA(_name: *const u8, _a: u32) -> u32 {
    TRUE
}

unsafe extern "win64" fn SetFileAttributesW(_name: *const u16, _a: u32) -> u32 {
    TRUE
}

unsafe extern "win64" fn GetFileTime(h: usize, c: *mut u64, a: *mut u64, w: *mut u64) -> u32 {
    let Some(path) = handles::file_path(h) else { return fail(error::INVALID_HANDLE, FALSE) };
    let t = rt::fs::stat(&path).map(|s| super::filetime_from_unix(s.mtime)).unwrap_or(0);
    for p in [c, a, w] {
        if !p.is_null() {
            unsafe { p.write_unaligned(t) };
        }
    }
    TRUE
}

/// Match a file name against a Windows wildcard pattern (`*`, `?`), ignoring case.
pub fn wildcard(pat: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n) = (0, 0);
    let (mut star, mut mark) = (usize::MAX, 0);
    while n < name.len() {
        if p < pat.len() && (pat[p] == b'?' || pat[p].eq_ignore_ascii_case(&name[n])) {
            p += 1;
            n += 1;
        } else if p < pat.len() && pat[p] == b'*' {
            star = p;
            p += 1;
            mark = n;
        } else if star != usize::MAX {
            p = star + 1;
            mark += 1;
            n = mark;
        } else {
            return false;
        }
    }
    while p < pat.len() && (pat[p] == b'*' || pat[p] == b'.') {
        p += 1;
    }
    p == pat.len()
}

fn find_first(pattern: &str) -> Result<usize, u32> {
    let full = to_ochre_path(pattern);
    let (dir, pat) = match full.rfind('/') {
        Some(0) => (String::from("/"), String::from(&full[1..])),
        Some(i) => (String::from(&full[..i]), String::from(&full[i + 1..])),
        None => (String::from("/"), full.clone()),
    };
    let pat = if pat == "*.*" { String::from("*") } else { pat };
    let list = rt::fs::read_dir(&dir).map_err(super::win_error)?;
    let mut entries = Vec::new();
    if dir != "/" {
        for d in [".", ".."] {
            if wildcard(pat.as_bytes(), d.as_bytes()) {
                entries.push(handles::FoundFile { name: String::from(d), size: 0, mtime: 0, dir: true });
            }
        }
    }
    for e in list {
        if wildcard(pat.as_bytes(), e.name().as_bytes()) {
            entries.push(handles::FoundFile { name: String::from(e.name()), size: e.size, mtime: e.mtime, dir: e.is_dir != 0 });
        }
    }
    if entries.is_empty() {
        return Err(error::FILE_NOT_FOUND);
    }
    Ok(handles::insert(Obj::Find { entries, pos: 0 }))
}

/// Fill WIN32_FIND_DATAA (`wide = false`) or WIN32_FIND_DATAW.
unsafe fn fill_find_data(out: *mut u8, f: &handles::FoundFile, wide: bool) {
    let total = if wide { 592 } else { 320 };
    unsafe {
        core::ptr::write_bytes(out, 0, total);
        let attr = if f.dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_ARCHIVE };
        (out as *mut u32).write_unaligned(attr);
        let ft = super::filetime_from_unix(f.mtime);
        for k in 0..3 {
            (out.add(4 + k * 8) as *mut u64).write_unaligned(ft);
        }
        (out.add(28) as *mut u32).write_unaligned((f.size >> 32) as u32);
        (out.add(32) as *mut u32).write_unaligned(f.size as u32);
        if wide {
            super::put_wstr_trunc(out.add(44) as *mut u16, 260, &f.name);
        } else {
            super::put_cstr_trunc(out.add(44), 260, f.name.as_bytes());
        }
    }
}

unsafe fn find_next(h: usize, out: *mut u8, wide: bool) -> u32 {
    let next = handles::with(h, |o| match o {
        Obj::Find { entries, pos } => {
            let r = entries.get(*pos).cloned();
            *pos += 1;
            Some(r)
        }
        _ => None,
    })
    .flatten();
    match next {
        Some(Some(f)) => {
            if !out.is_null() {
                unsafe { fill_find_data(out, &f, wide) };
            }
            TRUE
        }
        Some(None) => fail(error::NO_MORE_FILES, FALSE),
        None => fail(error::INVALID_HANDLE, FALSE),
    }
}

unsafe fn find_first_common(pattern: String, out: *mut u8, wide: bool) -> usize {
    match find_first(&pattern) {
        Ok(h) => {
            unsafe { find_next(h, out, wide) };
            h
        }
        Err(e) => fail(e, handles::INVALID),
    }
}

unsafe extern "win64" fn FindFirstFileA(pat: *const u8, out: *mut u8) -> usize {
    unsafe { find_first_common(cstring(pat), out, false) }
}

unsafe extern "win64" fn FindFirstFileW(pat: *const u16, out: *mut u8) -> usize {
    unsafe { find_first_common(wstring(pat), out, true) }
}

unsafe extern "win64" fn FindFirstFileExA(pat: *const u8, _lvl: u32, out: *mut u8, _op: u32, _f: usize, _fl: u32) -> usize {
    unsafe { find_first_common(cstring(pat), out, false) }
}

unsafe extern "win64" fn FindFirstFileExW(pat: *const u16, _lvl: u32, out: *mut u8, _op: u32, _f: usize, _fl: u32) -> usize {
    unsafe { find_first_common(wstring(pat), out, true) }
}

unsafe extern "win64" fn FindNextFileA(h: usize, out: *mut u8) -> u32 {
    unsafe { find_next(h, out, false) }
}

unsafe extern "win64" fn FindNextFileW(h: usize, out: *mut u8) -> u32 {
    unsafe { find_next(h, out, true) }
}

unsafe extern "win64" fn FindClose(h: usize) -> u32 {
    if handles::close(h) { TRUE } else { fail(error::INVALID_HANDLE, FALSE) }
}

// ---- directories and paths ------------------------------------------------------------

fn cwd_windows() -> String {
    super::to_windows_path(&super::CWD.lock())
}

unsafe extern "win64" fn GetCurrentDirectoryA(n: u32, buf: *mut u8) -> u32 {
    unsafe { super::put_cstr(buf, n as usize, cwd_windows().as_bytes()) }
}

unsafe extern "win64" fn GetCurrentDirectoryW(n: u32, buf: *mut u16) -> u32 {
    unsafe { super::put_wstr(buf, n as usize, &cwd_windows()) }
}

pub fn set_cwd(name: &str) -> bool {
    let p = to_ochre_path(name);
    match rt::fs::stat(&p) {
        Ok(st) if st.is_dir != 0 => {
            *super::CWD.lock() = p;
            true
        }
        Ok(_) => fail(error::PATH_NOT_FOUND, false),
        Err(e) => fail(super::win_error(e), false),
    }
}

unsafe extern "win64" fn SetCurrentDirectoryA(name: *const u8) -> u32 {
    set_cwd(&unsafe { cstring(name) }) as u32
}

unsafe extern "win64" fn SetCurrentDirectoryW(name: *const u16) -> u32 {
    set_cwd(&unsafe { wstring(name) }) as u32
}

/// Absolute Windows form of a path, and the offset of its file part.
fn full_path(name: &str) -> (String, usize) {
    let w = super::to_windows_path(&to_ochre_path(name));
    let file = w.rfind('\\').map(|i| i + 1).unwrap_or(0);
    (w, file)
}

unsafe extern "win64" fn GetFullPathNameA(name: *const u8, n: u32, buf: *mut u8, file: *mut usize) -> u32 {
    let (w, f) = full_path(&unsafe { cstring(name) });
    let r = unsafe { super::put_cstr(buf, n as usize, w.as_bytes()) };
    if !file.is_null() && r < n {
        unsafe { *file = if f < w.len() { buf as usize + f } else { 0 } };
    }
    r
}

unsafe extern "win64" fn GetFullPathNameW(name: *const u16, n: u32, buf: *mut u16, file: *mut usize) -> u32 {
    let (w, f) = full_path(&unsafe { wstring(name) });
    let r = unsafe { super::put_wstr(buf, n as usize, &w) };
    if !file.is_null() && r < n {
        let off = w[..f].encode_utf16().count();
        unsafe { *file = if f < w.len() { buf as usize + off * 2 } else { 0 } };
    }
    r
}

unsafe extern "win64" fn GetTempPathA(n: u32, buf: *mut u8) -> u32 {
    unsafe { super::put_cstr(buf, n as usize, b"C:\\tmp\\") }
}

unsafe extern "win64" fn GetTempPathW(n: u32, buf: *mut u16) -> u32 {
    unsafe { super::put_wstr(buf, n as usize, "C:\\tmp\\") }
}

static TEMP_COUNTER: AtomicU32 = AtomicU32::new(1);

fn temp_name(dir: &str, prefix: &str, unique: u32) -> String {
    let u = if unique != 0 { unique } else { TEMP_COUNTER.fetch_add(1, Ordering::Relaxed) + (rt::time::uptime_ms() as u32 & 0xfff0) };
    let p: String = prefix.chars().take(3).collect();
    let mut d = String::from(dir);
    if !d.ends_with('\\') && !d.ends_with('/') {
        d.push('\\');
    }
    alloc::format!("{}{}{:X}.tmp", d, p, u & 0xffff)
}

unsafe extern "win64" fn GetTempFileNameA(dir: *const u8, pre: *const u8, unique: u32, out: *mut u8) -> u32 {
    let n = unsafe { temp_name(&cstring(dir), &cstring(pre), unique) };
    if unique == 0 {
        let _ = rt::fs::write(&to_ochre_path(&n), b"");
    }
    unsafe { super::put_cstr_trunc(out, 260, n.as_bytes()) };
    1
}

unsafe extern "win64" fn GetTempFileNameW(dir: *const u16, pre: *const u16, unique: u32, out: *mut u16) -> u32 {
    let n = unsafe { temp_name(&wstring(dir), &wstring(pre), unique) };
    if unique == 0 {
        let _ = rt::fs::write(&to_ochre_path(&n), b"");
    }
    unsafe { super::put_wstr_trunc(out, 260, &n) };
    1
}

unsafe extern "win64" fn GetWindowsDirectoryA(buf: *mut u8, n: u32) -> u32 {
    unsafe { super::put_cstr(buf, n as usize, b"C:\\sys") }
}

unsafe extern "win64" fn GetWindowsDirectoryW(buf: *mut u16, n: u32) -> u32 {
    unsafe { super::put_wstr(buf, n as usize, "C:\\sys") }
}

unsafe extern "win64" fn GetDriveTypeA(_root: *const u8) -> u32 {
    3 // DRIVE_FIXED
}

unsafe extern "win64" fn GetDriveTypeW(_root: *const u16) -> u32 {
    3
}

unsafe extern "win64" fn GetLogicalDrives() -> u32 {
    if rt::fs::exists("/usb") { 0b1100 } else { 0b100 }
}

unsafe extern "win64" fn GetDiskFreeSpaceExA(_root: *const u8, free: *mut u64, total: *mut u64, tfree: *mut u64) -> u32 {
    let i = rt::sysinfo();
    for (p, v) in [(free, i.free_mem), (total, i.total_mem), (tfree, i.free_mem)] {
        if !p.is_null() {
            unsafe { p.write_unaligned(v) };
        }
    }
    TRUE
}

// ---- console --------------------------------------------------------------------------

unsafe extern "win64" fn GetStdHandle(which: u32) -> usize {
    match which as i32 {
        -10 => handles::STDIN,
        -11 => handles::STDOUT,
        -12 => handles::STDERR,
        _ => fail(error::INVALID_HANDLE, handles::INVALID),
    }
}

unsafe extern "win64" fn SetStdHandle(_which: u32, _h: usize) -> u32 {
    TRUE
}

unsafe extern "win64" fn WriteConsoleA(h: usize, buf: *const u8, n: u32, written: *mut u32, _r: usize) -> u32 {
    unsafe { WriteFile(h, buf, n, written, 0) }
}

unsafe extern "win64" fn WriteConsoleW(h: usize, buf: *const u16, n: u32, written: *mut u32, _r: usize) -> u32 {
    if buf.is_null() && n > 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let s = String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(buf, n as usize) });
    if let Err(e) = handle_write(h, s.as_bytes()) {
        return fail(e, FALSE);
    }
    if !written.is_null() {
        unsafe { *written = n };
    }
    TRUE
}

unsafe extern "win64" fn ReadConsoleA(h: usize, buf: *mut u8, n: u32, read: *mut u32, _c: usize) -> u32 {
    unsafe { ReadFile(h, buf, n, read, 0) }
}

unsafe extern "win64" fn ReadConsoleW(h: usize, buf: *mut u16, n: u32, read: *mut u32, _c: usize) -> u32 {
    if !matches!(handles::kind(h), Some(Kind::Console(0))) {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    let mut tmp = alloc::vec![0u8; n as usize];
    let k = host::read_line(&mut tmp);
    let s = String::from_utf8_lossy(&tmp[..k]);
    let mut i = 0;
    for u in s.encode_utf16() {
        if i >= n as usize {
            break;
        }
        unsafe { *buf.add(i) = u };
        i += 1;
    }
    if !read.is_null() {
        unsafe { *read = i as u32 };
    }
    TRUE
}

unsafe extern "win64" fn GetConsoleMode(h: usize, mode: *mut u32) -> u32 {
    match handles::kind(h) {
        Some(Kind::Console(n)) => {
            if !mode.is_null() {
                unsafe { *mode = if n == 0 { 0x1f7 } else { 0x7 } };
            }
            TRUE
        }
        _ => fail(error::INVALID_HANDLE, FALSE),
    }
}

unsafe extern "win64" fn SetConsoleMode(h: usize, mode: u32) -> u32 {
    if let Some(Kind::Console(0)) = handles::kind(h) {
        // Without ENABLE_LINE_INPUT the program reads single keys.
        host::CONSOLE.lock().raw_mode = mode & 2 == 0;
    }
    TRUE
}

unsafe extern "win64" fn SetConsoleTitleA(t: *const u8) -> u32 {
    let mut h = host::HOST.lock();
    h.title = unsafe { cstring(t) };
    h.title_changed = true;
    TRUE
}

unsafe extern "win64" fn SetConsoleTitleW(t: *const u16) -> u32 {
    let mut h = host::HOST.lock();
    h.title = unsafe { wstring(t) };
    h.title_changed = true;
    TRUE
}

unsafe extern "win64" fn GetConsoleTitleA(buf: *mut u8, n: u32) -> u32 {
    let t = host::HOST.lock().title.clone();
    unsafe { super::put_cstr_trunc(buf, n as usize, t.as_bytes()) };
    t.len().min(n.saturating_sub(1) as usize) as u32
}

unsafe extern "win64" fn GetConsoleTitleW(buf: *mut u16, n: u32) -> u32 {
    let t = host::HOST.lock().title.clone();
    unsafe { super::put_wstr_trunc(buf, n as usize, &t) };
    t.encode_utf16().count().min(n.saturating_sub(1) as usize) as u32
}

unsafe extern "win64" fn AllocConsole() -> u32 {
    host::HOST.lock().console = true;
    TRUE
}

unsafe extern "win64" fn FreeConsole() -> u32 {
    TRUE
}

unsafe extern "win64" fn GetConsoleWindow() -> usize {
    if host::HOST.lock().console { 0x7ff0_0001_0000 } else { 0 }
}

unsafe extern "win64" fn SetConsoleTextAttribute(_h: usize, attr: u16) -> u32 {
    let mut c = host::CONSOLE.lock();
    c.attr = attr as u8;
    TRUE
}

/// CONSOLE_SCREEN_BUFFER_INFO for an 80x25 window at the end of the buffer.
unsafe extern "win64" fn GetConsoleScreenBufferInfo(h: usize, out: *mut i16) -> u32 {
    if !matches!(handles::kind(h), Some(Kind::Console(1 | 2))) {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let c = host::CONSOLE.lock();
    let row = (c.lines.len().saturating_sub(1)).min(24) as i16;
    let v: [i16; 11] = [80, 25, c.col.min(79) as i16, row, c.attr as i16, 0, 0, 79, 24, 80, 25];
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), out, 11) };
    TRUE
}

unsafe extern "win64" fn SetConsoleCursorPosition(_h: usize, pos: u32) -> u32 {
    let (x, y) = ((pos & 0xffff) as u16 as usize, (pos >> 16) as u16 as usize);
    let mut c = host::CONSOLE.lock();
    if x == 0 && y == 0 {
        // Programs "clear the screen" by filling it and moving home.
        c.clear();
    } else {
        c.col = x;
    }
    TRUE
}

unsafe extern "win64" fn FillConsoleOutputCharacterA(_h: usize, _ch: u8, len: u32, pos: u32, written: *mut u32) -> u32 {
    if pos == 0 && len >= 80 * 25 {
        host::CONSOLE.lock().clear();
    }
    if !written.is_null() {
        unsafe { *written = len };
    }
    TRUE
}

unsafe extern "win64" fn FillConsoleOutputCharacterW(h: usize, ch: u16, len: u32, pos: u32, written: *mut u32) -> u32 {
    unsafe { FillConsoleOutputCharacterA(h, ch as u8, len, pos, written) }
}

unsafe extern "win64" fn FillConsoleOutputAttribute(_h: usize, _a: u16, len: u32, _pos: u32, written: *mut u32) -> u32 {
    if !written.is_null() {
        unsafe { *written = len };
    }
    TRUE
}

unsafe extern "win64" fn SetConsoleCursorInfo(_h: usize, _i: usize) -> u32 {
    TRUE
}

unsafe extern "win64" fn GetConsoleCursorInfo(_h: usize, info: *mut u32) -> u32 {
    if !info.is_null() {
        unsafe {
            *info = 25;
            *info.add(1) = 1;
        }
    }
    TRUE
}

unsafe extern "win64" fn FlushConsoleInputBuffer(_h: usize) -> u32 {
    let mut c = host::CONSOLE.lock();
    c.keys.clear();
    c.input.clear();
    TRUE
}

unsafe extern "win64" fn GetNumberOfConsoleInputEvents(_h: usize, n: *mut u32) -> u32 {
    let k = host::read_key(false, false).is_some() as u32;
    if !n.is_null() {
        unsafe { *n = k };
    }
    TRUE
}

/// Fill one INPUT_RECORD (20 bytes) as a key-down event.
unsafe fn key_record(out: *mut u8, k: u32) {
    let (ch, vk) = if k >= 0x1_0000 { (0u16, hid_to_vk(k - 0x1_0000)) } else { (k as u16, char_vk(k)) };
    unsafe {
        core::ptr::write_bytes(out, 0, 20);
        (out as *mut u16).write_unaligned(1); // KEY_EVENT
        (out.add(4) as *mut u32).write_unaligned(1); // bKeyDown
        (out.add(8) as *mut u16).write_unaligned(1); // repeat count
        (out.add(10) as *mut u16).write_unaligned(vk);
        (out.add(14) as *mut u16).write_unaligned(ch);
    }
}

fn char_vk(c: u32) -> u16 {
    match c {
        0x61..=0x7a => (c - 0x20) as u16,
        0x30..=0x39 | 0x41..=0x5a | 0x20 => c as u16,
        0x0d => 0x0d,
        0x08 => 0x08,
        0x1b => 0x1b,
        0x09 => 0x09,
        _ => 0,
    }
}

/// Virtual-key code for a HID key without a character (arrows etc.).
fn hid_to_vk(code: u32) -> u16 {
    match code {
        0x4f => 0x27, // right
        0x50 => 0x25, // left
        0x51 => 0x28, // down
        0x52 => 0x26, // up
        0x4a => 0x24, // home
        0x4d => 0x23, // end
        0x4b => 0x21, // page up
        0x4e => 0x22, // page down
        0x49 => 0x2d, // insert
        0x4c => 0x2e, // delete
        0x3a..=0x45 => (0x70 + code - 0x3a) as u16, // F1..F12
        _ => 0,
    }
}

unsafe fn read_input(out: *mut u8, n: u32, read: *mut u32, remove: bool) -> u32 {
    let mut got = 0;
    if n > 0 && !out.is_null() {
        if let Some(k) = host::read_key(remove, remove) {
            unsafe { key_record(out, k) };
            got = 1;
        }
    }
    if !read.is_null() {
        unsafe { *read = got };
    }
    TRUE
}

unsafe extern "win64" fn ReadConsoleInputA(_h: usize, out: *mut u8, n: u32, read: *mut u32) -> u32 {
    unsafe { read_input(out, n, read, true) }
}

unsafe extern "win64" fn PeekConsoleInputA(_h: usize, out: *mut u8, n: u32, read: *mut u32) -> u32 {
    unsafe { read_input(out, n, read, false) }
}

unsafe extern "win64" fn SetConsoleCtrlHandler(_f: usize, _add: u32) -> u32 {
    TRUE
}

unsafe extern "win64" fn GetConsoleCP() -> u32 {
    65001
}

unsafe extern "win64" fn SetConsoleCP(_cp: u32) -> u32 {
    TRUE
}

// ---- memory ---------------------------------------------------------------------------

pub const PROCESS_HEAP: usize = 0x7ff0_0000_1000;
const HEAP_ZERO_MEMORY: u32 = 8;

unsafe extern "win64" fn GetProcessHeap() -> usize {
    PROCESS_HEAP
}

unsafe extern "win64" fn GetProcessHeaps(n: u32, out: *mut usize) -> u32 {
    if n > 0 && !out.is_null() {
        unsafe { *out = PROCESS_HEAP };
    }
    1
}

unsafe extern "win64" fn HeapCreate(_opt: u32, _init: usize, _max: usize) -> usize {
    handles::insert(Obj::Heap)
}

unsafe extern "win64" fn HeapDestroy(h: usize) -> u32 {
    handles::close(h) as u32
}

unsafe extern "win64" fn HeapAlloc(_h: usize, flags: u32, size: usize) -> usize {
    let p = heap::alloc_block(size, flags & HEAP_ZERO_MEMORY != 0);
    if p == 0 { fail(error::NOT_ENOUGH_MEMORY, 0) } else { p }
}

unsafe extern "win64" fn HeapFree(_h: usize, _flags: u32, p: usize) -> u32 {
    heap::free_block(p) as u32
}

unsafe extern "win64" fn HeapReAlloc(_h: usize, flags: u32, p: usize, size: usize) -> usize {
    let old = heap::block_size(p).unwrap_or(0);
    let n = heap::realloc_block(p, size.max(1), false);
    if n != 0 && flags & HEAP_ZERO_MEMORY != 0 && size > old {
        unsafe { core::ptr::write_bytes((n + old) as *mut u8, 0, size - old) };
    }
    if n == 0 { fail(error::NOT_ENOUGH_MEMORY, 0) } else { n }
}

unsafe extern "win64" fn HeapSize(_h: usize, _flags: u32, p: usize) -> usize {
    heap::block_size(p).unwrap_or(usize::MAX)
}

unsafe extern "win64" fn HeapValidate(_h: usize, _f: u32, _p: usize) -> u32 {
    TRUE
}

unsafe extern "win64" fn HeapSetInformation(_h: usize, _c: u32, _i: usize, _l: usize) -> u32 {
    TRUE
}

unsafe extern "win64" fn LocalAlloc(flags: u32, size: usize) -> usize {
    let p = heap::alloc_block(size, flags & 0x40 != 0);
    if p == 0 { fail(error::NOT_ENOUGH_MEMORY, 0) } else { p }
}

unsafe extern "win64" fn LocalFree(p: usize) -> usize {
    heap::free_block(p);
    0
}

unsafe extern "win64" fn LocalReAlloc(p: usize, size: usize, _flags: u32) -> usize {
    heap::realloc_block(p, size.max(1), false)
}

unsafe extern "win64" fn GlobalLock(p: usize) -> usize {
    p
}

unsafe extern "win64" fn GlobalUnlock(_p: usize) -> u32 {
    TRUE
}

unsafe extern "win64" fn GlobalSize(p: usize) -> usize {
    heap::block_size(p).unwrap_or(0)
}

// Page protection constants.
pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_WRITECOPY: u32 = 0x08;
pub const PAGE_EXECUTE: u32 = 0x10;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_RELEASE: u32 = 0x8000;
const MEM_FREE: u32 = 0x10000;
const MEM_PRIVATE: u32 = 0x20000;
const MEM_IMAGE: u32 = 0x100_0000;

/// Ochre mapping flags for a Windows protection. W^X is enforced, so
/// writable+executable requests become writable only.
pub fn ochre_prot(p: u32) -> usize {
    use abi::mmap::*;
    match p & 0xff {
        PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY => READ | WRITE,
        PAGE_EXECUTE | PAGE_EXECUTE_READ => READ | EXEC,
        _ => READ,
    }
}

/// Change protection of a page-aligned range; falls back to page by page
/// when the range spans several kernel areas.
pub fn protect_range(start: usize, len: usize, prot: usize) -> bool {
    if rt::mprotect(start, len, prot).is_ok() {
        return true;
    }
    let mut a = start;
    let mut ok = true;
    while a < start + len {
        ok &= rt::mprotect(a, 4096, prot).is_ok();
        a += 4096;
    }
    ok
}

/// Memory obtained with VirtualAlloc: (base, size, protection).
static REGIONS: Mutex<Vec<(usize, usize, u32)>> = Mutex::new(Vec::new());

/// Per-page Windows protection of the loaded image (index = page number).
pub static IMAGE_PROT: Mutex<Vec<u32>> = Mutex::new(Vec::new());

unsafe extern "win64" fn VirtualAlloc(addr: usize, size: usize, kind: u32, prot: u32) -> usize {
    if size == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    if addr != 0 {
        // Committing inside a region reserved earlier: Ochre memory is always committed.
        let regions = REGIONS.lock();
        if let Some(r) = regions.iter().find(|r| addr >= r.0 && addr + size <= r.0 + r.1) {
            let _ = r;
            return addr & !0xfff;
        }
        if kind & MEM_RESERVE == 0 {
            return fail(error::INVALID_ADDRESS, 0);
        }
        // A fixed address cannot be honoured; let the caller retry without one.
        return fail(error::INVALID_ADDRESS, 0);
    }
    if kind & (MEM_COMMIT | MEM_RESERVE) == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let len = (size + 0xffff) & !0xffff;
    let Some(p) = rt::heap::mmap(len, abi::mmap::READ | abi::mmap::WRITE) else { return fail(error::NOT_ENOUGH_MEMORY, 0) };
    if ochre_prot(prot) != abi::mmap::READ | abi::mmap::WRITE {
        let _ = rt::mprotect(p, len, ochre_prot(prot));
    }
    if prot & 0xff == PAGE_EXECUTE_READWRITE {
        super::log_once("VirtualAlloc(PAGE_EXECUTE_READWRITE): memory is writable but not executable (W^X)");
    }
    REGIONS.lock().push((p, len, prot));
    p
}

unsafe extern "win64" fn VirtualFree(addr: usize, _size: usize, kind: u32) -> u32 {
    if kind & MEM_RELEASE == 0 {
        return TRUE; // decommit: keep the memory
    }
    let mut regions = REGIONS.lock();
    match regions.iter().position(|r| r.0 == addr) {
        Some(i) => {
            let (b, l, _) = regions.remove(i);
            rt::heap::munmap(b, l);
            TRUE
        }
        None => fail(error::INVALID_ADDRESS, FALSE),
    }
}

unsafe extern "win64" fn VirtualProtect(addr: usize, size: usize, prot: u32, old: *mut u32) -> u32 {
    let start = addr & !0xfff;
    let end = (addr + size.max(1) + 0xfff) & !0xfff;
    let base = super::image_base();
    let image_size = super::with_process(|p| p.size).unwrap_or(0);
    let prev;
    if start >= base && end <= base + image_size {
        let mut t = IMAGE_PROT.lock();
        let first = (start - base) / 4096;
        prev = t.get(first).copied().unwrap_or(PAGE_READWRITE);
        for p in first..(end - base) / 4096 {
            if let Some(e) = t.get_mut(p) {
                *e = prot;
            }
        }
    } else {
        let mut regions = REGIONS.lock();
        match regions.iter_mut().find(|r| start >= r.0 && end <= r.0 + r.1) {
            Some(r) => {
                prev = r.2;
                r.2 = prot;
            }
            None => return fail(error::INVALID_ADDRESS, FALSE),
        }
    }
    if prot & 0xff == PAGE_EXECUTE_READWRITE {
        super::log_once("VirtualProtect(PAGE_EXECUTE_READWRITE): made writable only (W^X)");
    }
    if !protect_range(start, end - start, ochre_prot(prot)) {
        return fail(error::INVALID_ADDRESS, FALSE);
    }
    if !old.is_null() {
        unsafe { *old = prev };
    }
    TRUE
}

/// Fill MEMORY_BASIC_INFORMATION (48 bytes).
unsafe extern "win64" fn VirtualQuery(addr: usize, out: *mut u8, len: usize) -> usize {
    if out.is_null() || len < 48 {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    let page = addr & !0xfff;
    let base = super::image_base();
    let image_size = super::with_process(|p| p.size).unwrap_or(0);
    let (alloc_base, region_base, region_size, prot, state, ty) = if page >= base && page < base + image_size {
        let t = IMAGE_PROT.lock();
        let i = (page - base) / 4096;
        let p = t.get(i).copied().unwrap_or(PAGE_READONLY);
        let mut j = i;
        while j < t.len() && t[j] == p {
            j += 1;
        }
        (base, page, (j - i) * 4096, p, MEM_COMMIT, MEM_IMAGE)
    } else if let Some(r) = REGIONS.lock().iter().find(|r| page >= r.0 && page < r.0 + r.1) {
        (r.0, page, r.0 + r.1 - page, r.2, MEM_COMMIT, MEM_PRIVATE)
    } else {
        (page, page, 4096, PAGE_READWRITE, MEM_COMMIT, MEM_PRIVATE)
    };
    let _ = MEM_FREE;
    unsafe {
        core::ptr::write_bytes(out, 0, 48);
        (out as *mut usize).write_unaligned(region_base);
        (out.add(8) as *mut usize).write_unaligned(alloc_base);
        (out.add(16) as *mut u32).write_unaligned(prot);
        (out.add(24) as *mut usize).write_unaligned(region_size);
        (out.add(32) as *mut u32).write_unaligned(state);
        (out.add(36) as *mut u32).write_unaligned(prot);
        (out.add(40) as *mut u32).write_unaligned(ty);
    }
    48
}

unsafe extern "win64" fn FlushInstructionCache(_p: usize, _a: usize, _l: usize) -> u32 {
    TRUE
}

/// MEMORYSTATUSEX (64 bytes).
unsafe extern "win64" fn GlobalMemoryStatusEx(out: *mut u8) -> u32 {
    if out.is_null() {
        return FALSE;
    }
    let i = rt::sysinfo();
    let load = if i.total_mem > 0 { 100 - (i.free_mem * 100 / i.total_mem) as u32 } else { 0 };
    unsafe {
        core::ptr::write_bytes(out.add(4), 0, 60);
        (out.add(4) as *mut u32).write_unaligned(load);
        (out.add(8) as *mut u64).write_unaligned(i.total_mem);
        (out.add(16) as *mut u64).write_unaligned(i.free_mem);
        (out.add(24) as *mut u64).write_unaligned(i.total_mem);
        (out.add(32) as *mut u64).write_unaligned(i.free_mem);
        (out.add(40) as *mut u64).write_unaligned(1 << 47);
        (out.add(48) as *mut u64).write_unaligned(1 << 46);
    }
    TRUE
}

// ---- processes and threads ------------------------------------------------------------

/// Flush C runtime streams, record the exit code and end the program thread.
pub fn exit_process(code: u32) -> ! {
    super::crt::flush_all();
    host::program_exited(code);
    loop {
        rt::sys::call0(rt::sys::THREAD_EXIT);
    }
}

unsafe extern "win64" fn ExitProcess(code: u32) {
    exit_process(code)
}

unsafe extern "win64" fn TerminateProcess(h: usize, code: u32) -> u32 {
    if h == handles::CURRENT_PROCESS {
        exit_process(code);
    }
    fail(error::ACCESS_DENIED, FALSE)
}

unsafe extern "win64" fn GetCurrentProcess() -> usize {
    handles::CURRENT_PROCESS
}

unsafe extern "win64" fn GetCurrentThread() -> usize {
    handles::CURRENT_THREAD
}

unsafe extern "win64" fn GetCurrentProcessId() -> u32 {
    rt::proc::getpid()
}

unsafe extern "win64" fn GetCurrentThreadId() -> u32 {
    super::tid()
}

unsafe extern "win64" fn GetExitCodeProcess(h: usize, code: *mut u32) -> u32 {
    if h == handles::CURRENT_PROCESS && !code.is_null() {
        unsafe { *code = 259 }; // STILL_ACTIVE
        return TRUE;
    }
    fail(error::INVALID_HANDLE, FALSE)
}

unsafe extern "win64" fn GetCommandLineA() -> usize {
    super::with_process(|p| p.cmdline_a).unwrap_or(0)
}

unsafe extern "win64" fn GetCommandLineW() -> usize {
    super::with_process(|p| p.cmdline_w).unwrap_or(0)
}

/// STARTUPINFOA / STARTUPINFOW (104 bytes): no window position, standard handles.
unsafe extern "win64" fn GetStartupInfoA(out: *mut u8) {
    if out.is_null() {
        return;
    }
    unsafe {
        core::ptr::write_bytes(out, 0, 104);
        (out as *mut u32).write_unaligned(104);
        (out.add(80) as *mut usize).write_unaligned(handles::STDIN);
        (out.add(88) as *mut usize).write_unaligned(handles::STDOUT);
        (out.add(96) as *mut usize).write_unaligned(handles::STDERR);
    }
}

/// A thread started by CreateThread (or the program's main thread).
struct ThreadStart {
    start: usize,
    param: usize,
    done: Arc<Waitable>,
}

extern "C" fn thread_entry(arg: usize) -> ! {
    let t: Box<ThreadStart> = unsafe { Box::from_raw(arg as *mut ThreadStart) };
    let code = unsafe { super::asm::call1(t.start, t.param as u64) } as u32;
    thread_finished(&t.done, code);
    loop {
        rt::sys::call0(rt::sys::THREAD_EXIT);
    }
}

fn thread_finished(w: &Waitable, code: u32) {
    {
        let mut s = w.state.lock();
        s.count = 1;
        s.code = code;
    }
    w.notify();
}

/// Threads created by the program: tid -> completion object (for ExitThread).
static THREADS: Mutex<Vec<(u32, Arc<Waitable>)>> = Mutex::new(Vec::new());

/// Start a Windows thread at `start(param)` with a stack of `stack` bytes.
pub fn spawn_thread(start: usize, param: usize, stack: usize) -> Result<(u32, Arc<Waitable>), u32> {
    let stack = stack.clamp(256 * 1024, 256 << 20).next_multiple_of(4096);
    let base = rt::heap::mmap(stack, abi::mmap::READ | abi::mmap::WRITE).ok_or(error::NOT_ENOUGH_MEMORY)?;
    let done = Waitable::new(WaitKind::Thread, 0);
    let arg = Box::into_raw(Box::new(ThreadStart { start, param, done: done.clone() })) as usize;
    // Keep 64 bytes free above the first frame (Windows home space + alignment).
    let r = rt::sys::call3(rt::sys::THREAD_CREATE, thread_entry as *const () as usize, base + stack - 64, arg);
    if r < 0 {
        drop(unsafe { Box::from_raw(arg as *mut ThreadStart) });
        rt::heap::munmap(base, stack);
        return Err(error::NOT_ENOUGH_MEMORY);
    }
    THREADS.lock().push((r as u32, done.clone()));
    super::set_stack_bounds(base, base + stack);
    Ok((r as u32, done))
}

unsafe extern "win64" fn CreateThread(_sec: usize, stack: usize, start: usize, param: usize, _flags: u32, tid: *mut u32) -> usize {
    if start == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    match spawn_thread(start, param, if stack == 0 { 1 << 20 } else { stack }) {
        Ok((t, w)) => {
            if !tid.is_null() {
                unsafe { *tid = t };
            }
            handles::insert(Obj::Wait(w))
        }
        Err(e) => fail(e, 0),
    }
}

unsafe extern "win64" fn ExitThread(code: u32) {
    let me = super::tid();
    let w = THREADS.lock().iter().find(|t| t.0 == me).map(|t| t.1.clone());
    match w {
        Some(w) => thread_finished(&w, code),
        None => exit_process(code), // the main thread
    }
    loop {
        rt::sys::call0(rt::sys::THREAD_EXIT);
    }
}

unsafe extern "win64" fn GetExitCodeThread(h: usize, code: *mut u32) -> u32 {
    match handles::kind(h) {
        Some(Kind::Wait(w)) => {
            let s = w.state.lock();
            if !code.is_null() {
                unsafe { *code = if s.count > 0 { s.code } else { 259 } };
            }
            TRUE
        }
        _ => fail(error::INVALID_HANDLE, FALSE),
    }
}

unsafe extern "win64" fn SetThreadPriority(_h: usize, _p: i32) -> u32 {
    TRUE
}

unsafe extern "win64" fn GetThreadPriority(_h: usize) -> i32 {
    0
}

unsafe extern "win64" fn SwitchToThread() -> u32 {
    rt::proc::yield_now();
    TRUE
}

unsafe extern "win64" fn Sleep(ms: u32) {
    if ms == 0 {
        rt::proc::yield_now();
    } else {
        rt::time::sleep_ms(ms as u64);
    }
}

unsafe extern "win64" fn SleepEx(ms: u32, _alertable: u32) -> u32 {
    unsafe { Sleep(ms) };
    0
}

// ---- waiting and synchronisation objects ----------------------------------------------

const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_FAILED: u32 = u32::MAX;

unsafe extern "win64" fn WaitForSingleObject(h: usize, ms: u32) -> u32 {
    match handles::kind(h) {
        Some(Kind::Wait(w)) => {
            if w.wait(super::tid(), ms) {
                WAIT_OBJECT_0
            } else {
                WAIT_TIMEOUT
            }
        }
        Some(Kind::Console(_)) | Some(Kind::File { .. }) => WAIT_OBJECT_0,
        _ if h == handles::CURRENT_PROCESS => {
            unsafe { Sleep(ms) };
            WAIT_TIMEOUT
        }
        _ => fail(error::INVALID_HANDLE, WAIT_FAILED),
    }
}

unsafe extern "win64" fn WaitForSingleObjectEx(h: usize, ms: u32, _a: u32) -> u32 {
    unsafe { WaitForSingleObject(h, ms) }
}

unsafe extern "win64" fn WaitForMultipleObjects(n: u32, hs: *const usize, all: u32, ms: u32) -> u32 {
    if n == 0 || n > 64 || hs.is_null() {
        return fail(error::INVALID_PARAMETER, WAIT_FAILED);
    }
    let list: Vec<usize> = (0..n as usize).map(|i| unsafe { *hs.add(i) }).collect();
    let mut objs = Vec::new();
    for &h in &list {
        match handles::kind(h) {
            Some(Kind::Wait(w)) => objs.push(w),
            _ => return fail(error::INVALID_HANDLE, WAIT_FAILED),
        }
    }
    let me = super::tid();
    let deadline = if ms == u32::MAX { u64::MAX } else { rt::time::uptime_ms() + ms as u64 };
    let mut acquired = alloc::vec![false; objs.len()];
    loop {
        if all != 0 {
            for (i, o) in objs.iter().enumerate() {
                if !acquired[i] {
                    acquired[i] = o.try_acquire(me);
                }
            }
            if acquired.iter().all(|&a| a) {
                return WAIT_OBJECT_0;
            }
        } else {
            for (i, o) in objs.iter().enumerate() {
                if o.try_acquire(me) {
                    return WAIT_OBJECT_0 + i as u32;
                }
            }
        }
        if rt::time::uptime_ms() >= deadline {
            return WAIT_TIMEOUT;
        }
        rt::time::sleep_ms(2);
    }
}

unsafe extern "win64" fn WaitForMultipleObjectsEx(n: u32, hs: *const usize, all: u32, ms: u32, _a: u32) -> u32 {
    unsafe { WaitForMultipleObjects(n, hs, all, ms) }
}

fn new_waitable(kind: WaitKind, count: u32, owner: u32) -> usize {
    let w = Waitable::new(kind, count);
    if owner != 0 {
        let mut s = w.state.lock();
        s.owner = owner;
        s.recursion = 1;
    }
    handles::insert(Obj::Wait(w))
}

unsafe extern "win64" fn CreateEventA(_sec: usize, manual: u32, initial: u32, _name: usize) -> usize {
    new_waitable(if manual != 0 { WaitKind::ManualEvent } else { WaitKind::AutoEvent }, (initial != 0) as u32, 0)
}

unsafe extern "win64" fn CreateEventExA(_sec: usize, _name: usize, flags: u32, _access: u32) -> usize {
    new_waitable(if flags & 1 != 0 { WaitKind::ManualEvent } else { WaitKind::AutoEvent }, (flags & 2 != 0) as u32, 0)
}

fn with_wait(h: usize, f: impl FnOnce(&mut handles::WaitState) -> bool) -> u32 {
    match handles::kind(h) {
        Some(Kind::Wait(w)) => {
            let ok = f(&mut w.state.lock());
            w.notify();
            if ok { TRUE } else { fail(error::ACCESS_DENIED, FALSE) }
        }
        _ => fail(error::INVALID_HANDLE, FALSE),
    }
}

unsafe extern "win64" fn SetEvent(h: usize) -> u32 {
    with_wait(h, |s| {
        s.count = 1;
        true
    })
}

unsafe extern "win64" fn ResetEvent(h: usize) -> u32 {
    with_wait(h, |s| {
        s.count = 0;
        true
    })
}

unsafe extern "win64" fn CreateMutexA(_sec: usize, owned: u32, _name: usize) -> usize {
    new_waitable(WaitKind::Mutex, 0, if owned != 0 { super::tid() } else { 0 })
}

unsafe extern "win64" fn ReleaseMutex(h: usize) -> u32 {
    let me = super::tid();
    with_wait(h, |s| {
        if s.owner != me {
            return false;
        }
        s.recursion = s.recursion.saturating_sub(1);
        if s.recursion == 0 {
            s.owner = 0;
        }
        true
    })
}

unsafe extern "win64" fn CreateSemaphoreA(_sec: usize, initial: i32, max: i32, _name: usize) -> usize {
    new_waitable(WaitKind::Semaphore { max: max.max(1) as u32 }, initial.max(0) as u32, 0)
}

unsafe extern "win64" fn CreateSemaphoreExA(_sec: usize, initial: i32, max: i32, _name: usize, _f: u32, _a: u32) -> usize {
    unsafe { CreateSemaphoreA(0, initial, max, 0) }
}

unsafe extern "win64" fn ReleaseSemaphore(h: usize, n: i32, prev: *mut i32) -> u32 {
    with_wait(h, |s| {
        if !prev.is_null() {
            unsafe { *prev = s.count as i32 };
        }
        let max = match s.kind {
            WaitKind::Semaphore { max } => max,
            _ => return false,
        };
        let new = s.count.saturating_add(n.max(0) as u32);
        if new > max {
            return false;
        }
        s.count = new;
        true
    })
}

fn futex_wait(addr: usize, seen: u32, ms: u32) {
    rt::sys::call3(rt::sys::FUTEX_WAIT, addr, seen as usize, if ms == u32::MAX { usize::MAX } else { ms as usize });
}

fn futex_wake(addr: usize, n: usize) {
    rt::sys::call2(rt::sys::FUTEX_WAKE, addr, n);
}

// CRITICAL_SECTION (40 bytes): DebugInfo @0, LockCount @8 (our futex word:
// 0 free, 1 locked, 2 contended), RecursionCount @12, OwningThread @16,
// LockSemaphore @24, SpinCount @32. All-zero memory is a valid, free lock.

unsafe fn cs_word<'a>(cs: usize) -> &'a AtomicU32 {
    unsafe { &*((cs + 8) as *const AtomicU32) }
}

pub unsafe extern "win64" fn InitializeCriticalSection(cs: usize) {
    if cs != 0 {
        unsafe { core::ptr::write_bytes(cs as *mut u8, 0, 40) };
    }
}

unsafe extern "win64" fn InitializeCriticalSectionAndSpinCount(cs: usize, _spin: u32) -> u32 {
    unsafe { InitializeCriticalSection(cs) };
    TRUE
}

unsafe extern "win64" fn InitializeCriticalSectionEx(cs: usize, _spin: u32, _f: u32) -> u32 {
    unsafe { InitializeCriticalSection(cs) };
    TRUE
}

pub unsafe extern "win64" fn EnterCriticalSection(cs: usize) {
    if cs == 0 {
        return;
    }
    let me = super::tid() as usize;
    unsafe {
        let owner = &*((cs + 16) as *const AtomicUsize);
        let rec = &*((cs + 12) as *const AtomicU32);
        if owner.load(Ordering::Acquire) == me {
            rec.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let w = cs_word(cs);
        if w.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            while w.swap(2, Ordering::Acquire) != 0 {
                futex_wait(cs + 8, 2, u32::MAX);
            }
        }
        owner.store(me, Ordering::Release);
        rec.store(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn TryEnterCriticalSection(cs: usize) -> u32 {
    if cs == 0 {
        return FALSE;
    }
    let me = super::tid() as usize;
    unsafe {
        let owner = &*((cs + 16) as *const AtomicUsize);
        let rec = &*((cs + 12) as *const AtomicU32);
        if owner.load(Ordering::Acquire) == me {
            rec.fetch_add(1, Ordering::Relaxed);
            return TRUE;
        }
        if cs_word(cs).compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
            owner.store(me, Ordering::Release);
            rec.store(1, Ordering::Relaxed);
            return TRUE;
        }
    }
    FALSE
}

pub unsafe extern "win64" fn LeaveCriticalSection(cs: usize) {
    if cs == 0 {
        return;
    }
    unsafe {
        let owner = &*((cs + 16) as *const AtomicUsize);
        let rec = &*((cs + 12) as *const AtomicU32);
        if owner.load(Ordering::Acquire) != super::tid() as usize {
            return; // not ours: ignore rather than corrupt the lock
        }
        if rec.fetch_sub(1, Ordering::Relaxed) > 1 {
            return;
        }
        owner.store(0, Ordering::Release);
        if cs_word(cs).swap(0, Ordering::Release) == 2 {
            futex_wake(cs + 8, 1);
        }
    }
}

unsafe extern "win64" fn DeleteCriticalSection(_cs: usize) {}

// Slim reader/writer locks: one futex word (shared mode is exclusive here).

unsafe extern "win64" fn InitializeSRWLock(l: *mut usize) {
    if !l.is_null() {
        unsafe { *l = 0 };
    }
}

unsafe extern "win64" fn AcquireSRWLockExclusive(l: usize) {
    let w = unsafe { &*(l as *const AtomicU32) };
    if w.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        while w.swap(2, Ordering::Acquire) != 0 {
            futex_wait(l, 2, u32::MAX);
        }
    }
}

unsafe extern "win64" fn ReleaseSRWLockExclusive(l: usize) {
    let w = unsafe { &*(l as *const AtomicU32) };
    if w.swap(0, Ordering::Release) == 2 {
        futex_wake(l, 1);
    }
}

unsafe extern "win64" fn TryAcquireSRWLockExclusive(l: usize) -> u8 {
    let w = unsafe { &*(l as *const AtomicU32) };
    w.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() as u8
}

// Condition variables: the word is a sequence number bumped on every wake.

unsafe extern "win64" fn InitializeConditionVariable(cv: *mut usize) {
    if !cv.is_null() {
        unsafe { *cv = 0 };
    }
}

unsafe fn cv_sleep(cv: usize, ms: u32, unlock: impl FnOnce(), relock: impl FnOnce()) -> u32 {
    let w = unsafe { &*(cv as *const AtomicU32) };
    let seen = w.load(Ordering::Acquire);
    let t0 = rt::time::uptime_ms();
    unlock();
    futex_wait(cv, seen, ms);
    relock();
    if ms != u32::MAX && w.load(Ordering::Acquire) == seen && rt::time::uptime_ms() - t0 >= ms as u64 {
        return fail(error::TIMEOUT, FALSE);
    }
    TRUE
}

unsafe extern "win64" fn SleepConditionVariableCS(cv: usize, cs: usize, ms: u32) -> u32 {
    unsafe { cv_sleep(cv, ms, || LeaveCriticalSection(cs), || EnterCriticalSection(cs)) }
}

unsafe extern "win64" fn SleepConditionVariableSRW(cv: usize, l: usize, ms: u32, _f: u32) -> u32 {
    unsafe { cv_sleep(cv, ms, || ReleaseSRWLockExclusive(l), || AcquireSRWLockExclusive(l)) }
}

unsafe extern "win64" fn WakeConditionVariable(cv: usize) {
    unsafe { &*(cv as *const AtomicU32) }.fetch_add(1, Ordering::Release);
    futex_wake(cv, 1);
}

unsafe extern "win64" fn WakeAllConditionVariable(cv: usize) {
    unsafe { &*(cv as *const AtomicU32) }.fetch_add(1, Ordering::Release);
    futex_wake(cv, usize::MAX);
}

/// One-time initialisation: word 0 = not started, 1 = running, 2 = done.
unsafe extern "win64" fn InitOnceExecuteOnce(once: usize, f: usize, param: usize, ctx: usize) -> u32 {
    let w = unsafe { &*(once as *const AtomicU32) };
    loop {
        match w.compare_exchange(0, 1, Ordering::Acquire, Ordering::Acquire) {
            Ok(_) => {
                let ok = unsafe { super::asm::call3(f, once as u64, param as u64, ctx as u64) } as u32;
                w.store(if ok != 0 { 2 } else { 0 }, Ordering::Release);
                futex_wake(once, usize::MAX);
                return ok;
            }
            Err(2) => return TRUE,
            Err(_) => futex_wait(once, 1, 10),
        }
    }
}

// Interlocked singly linked lists (SLIST_HEADER is 16 bytes; we keep the
// first entry pointer in the first word and a global lock).
static SLIST_LOCK: Mutex<()> = Mutex::new(());

unsafe extern "win64" fn InitializeSListHead(h: *mut u64) {
    if !h.is_null() {
        unsafe { core::ptr::write_bytes(h, 0, 2) };
    }
}

unsafe extern "win64" fn InterlockedPushEntrySList(h: *mut usize, e: *mut usize) -> usize {
    let _g = SLIST_LOCK.lock();
    unsafe {
        let old = *h;
        *e = old;
        *h = e as usize;
        *(h.add(1) as *mut u16) = (*(h.add(1) as *mut u16)).wrapping_add(1);
        old
    }
}

unsafe extern "win64" fn InterlockedPopEntrySList(h: *mut usize) -> usize {
    let _g = SLIST_LOCK.lock();
    unsafe {
        let first = *h;
        if first != 0 {
            *h = *(first as *const usize);
            *(h.add(1) as *mut u16) = (*(h.add(1) as *mut u16)).wrapping_sub(1);
        }
        first
    }
}

unsafe extern "win64" fn InterlockedFlushSList(h: *mut usize) -> usize {
    let _g = SLIST_LOCK.lock();
    unsafe {
        let first = *h;
        *h = 0;
        *(h.add(1) as *mut u16) = 0;
        first
    }
}

// ---- thread local storage -------------------------------------------------------------

const TLS_SLOTS: usize = 1088;
/// Slots handed out by TlsAlloc / FlsAlloc.
static TLS_USED: Mutex<Vec<bool>> = Mutex::new(Vec::new());
/// Values per thread: (tid, slots).
static TLS_VALUES: Mutex<Vec<(u32, Vec<usize>)>> = Mutex::new(Vec::new());

unsafe extern "win64" fn TlsAlloc() -> u32 {
    let mut used = TLS_USED.lock();
    if used.is_empty() {
        used.resize(TLS_SLOTS, false);
    }
    match used.iter().position(|&u| !u) {
        Some(i) => {
            used[i] = true;
            super::TLS_NEXT.fetch_add(1, Ordering::Relaxed);
            // A fresh slot reads as NULL in every thread.
            for (_, v) in TLS_VALUES.lock().iter_mut() {
                if let Some(x) = v.get_mut(i) {
                    *x = 0;
                }
            }
            i as u32
        }
        None => fail(error::NOT_ENOUGH_MEMORY, u32::MAX),
    }
}

unsafe extern "win64" fn TlsFree(i: u32) -> u32 {
    match TLS_USED.lock().get_mut(i as usize) {
        Some(u) if *u => {
            *u = false;
            TRUE
        }
        _ => fail(error::INVALID_PARAMETER, FALSE),
    }
}

unsafe extern "win64" fn TlsGetValue(i: u32) -> usize {
    if i as usize >= TLS_SLOTS {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let me = super::tid();
    set_last_error(0);
    TLS_VALUES.lock().iter().find(|t| t.0 == me).and_then(|t| t.1.get(i as usize).copied()).unwrap_or(0)
}

unsafe extern "win64" fn TlsSetValue(i: u32, v: usize) -> u32 {
    if i as usize >= TLS_SLOTS {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let me = super::tid();
    let mut t = TLS_VALUES.lock();
    let idx = match t.iter().position(|t| t.0 == me) {
        Some(x) => x,
        None => {
            t.push((me, alloc::vec![0; TLS_SLOTS]));
            t.len() - 1
        }
    };
    t[idx].1[i as usize] = v;
    TRUE
}

unsafe extern "win64" fn FlsAlloc(_cb: usize) -> u32 {
    unsafe { TlsAlloc() }
}

// ---- time -----------------------------------------------------------------------------

unsafe extern "win64" fn GetTickCount() -> u32 {
    rt::time::uptime_ms() as u32
}

unsafe extern "win64" fn GetTickCount64() -> u64 {
    rt::time::uptime_ms()
}

unsafe extern "win64" fn QueryPerformanceCounter(out: *mut i64) -> u32 {
    if out.is_null() {
        return FALSE;
    }
    unsafe { *out = rt::time::uptime_ns() as i64 };
    TRUE
}

unsafe extern "win64" fn QueryPerformanceFrequency(out: *mut i64) -> u32 {
    if out.is_null() {
        return FALSE;
    }
    unsafe { *out = 1_000_000_000 };
    TRUE
}

unsafe extern "win64" fn GetSystemTimeAsFileTime(out: *mut u64) {
    if !out.is_null() {
        unsafe { out.write_unaligned(super::filetime_now()) };
    }
}

/// SYSTEMTIME from a Unix time in milliseconds.
pub fn systemtime(ms: u64) -> [u16; 8] {
    let (y, mo, d, h, mi, s) = rt::time::civil(ms / 1000);
    let dow = ((ms / 1000 / 86400 + 4) % 7) as u16; // 1970-01-01 was a Thursday
    [y as u16, mo as u16, dow, d as u16, h as u16, mi as u16, s as u16, (ms % 1000) as u16]
}

unsafe fn put_systemtime(out: *mut u16, ms: u64) {
    if !out.is_null() {
        let st = systemtime(ms);
        unsafe { core::ptr::copy_nonoverlapping(st.as_ptr(), out, 8) };
    }
}

/// Local time offset in milliseconds.
pub fn tz_offset_ms() -> i64 {
    rt::config_get(abi::config::TZ_OFFSET) * 60_000
}

unsafe extern "win64" fn GetSystemTime(out: *mut u16) {
    unsafe { put_systemtime(out, rt::time::now_ms()) };
}

unsafe extern "win64" fn GetLocalTime(out: *mut u16) {
    unsafe { put_systemtime(out, (rt::time::now_ms() as i64 + tz_offset_ms()).max(0) as u64) };
}

unsafe extern "win64" fn FileTimeToSystemTime(ft: *const u64, out: *mut u16) -> u32 {
    if ft.is_null() {
        return FALSE;
    }
    let t = unsafe { ft.read_unaligned() };
    let ms = t.saturating_sub(super::EPOCH_DIFF) / 10_000;
    unsafe { put_systemtime(out, ms) };
    TRUE
}

unsafe extern "win64" fn FileTimeToLocalFileTime(ft: *const u64, out: *mut u64) -> u32 {
    if ft.is_null() || out.is_null() {
        return FALSE;
    }
    let t = unsafe { ft.read_unaligned() } as i64 + tz_offset_ms() * 10_000;
    unsafe { out.write_unaligned(t.max(0) as u64) };
    TRUE
}

unsafe extern "win64" fn SystemTimeToFileTime(st: *const u16, out: *mut u64) -> u32 {
    if st.is_null() || out.is_null() {
        return FALSE;
    }
    let s = unsafe { core::slice::from_raw_parts(st, 8) };
    let days = super::crt::days_from_civil(s[0] as i64, s[1] as i64, s[3] as i64);
    let secs = days * 86400 + s[4] as i64 * 3600 + s[5] as i64 * 60 + s[6] as i64;
    let ft = (secs.max(0) as u64) * 10_000_000 + s[7] as u64 * 10_000 + super::EPOCH_DIFF;
    unsafe { out.write_unaligned(ft) };
    TRUE
}

/// TIME_ZONE_INFORMATION (172 bytes): only the bias is filled in.
unsafe extern "win64" fn GetTimeZoneInformation(out: *mut u8) -> u32 {
    if !out.is_null() {
        unsafe {
            core::ptr::write_bytes(out, 0, 172);
            (out as *mut i32).write_unaligned(-(rt::config_get(abi::config::TZ_OFFSET) as i32));
        }
    }
    0 // TIME_ZONE_ID_UNKNOWN
}

// ---- environment ----------------------------------------------------------------------

fn get_env_a(name: &str, buf: *mut u8, n: u32) -> u32 {
    match super::getenv(name) {
        Some(v) => unsafe { super::put_cstr(buf, n as usize, v.as_bytes()) },
        None => fail(error::ENVVAR_NOT_FOUND, 0),
    }
}

unsafe extern "win64" fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, n: u32) -> u32 {
    get_env_a(&unsafe { cstring(name) }, buf, n)
}

unsafe extern "win64" fn GetEnvironmentVariableW(name: *const u16, buf: *mut u16, n: u32) -> u32 {
    match super::getenv(&unsafe { wstring(name) }) {
        Some(v) => unsafe { super::put_wstr(buf, n as usize, &v) },
        None => fail(error::ENVVAR_NOT_FOUND, 0),
    }
}

unsafe extern "win64" fn SetEnvironmentVariableA(name: *const u8, v: *const u8) -> u32 {
    let val = if v.is_null() { None } else { Some(unsafe { cstring(v) }) };
    super::setenv(&unsafe { cstring(name) }, val.as_deref());
    TRUE
}

unsafe extern "win64" fn SetEnvironmentVariableW(name: *const u16, v: *const u16) -> u32 {
    let val = if v.is_null() { None } else { Some(unsafe { wstring(v) }) };
    super::setenv(&unsafe { wstring(name) }, val.as_deref());
    TRUE
}

fn env_block() -> String {
    let mut s = String::new();
    for (k, v) in super::ENV.lock().iter() {
        s.push_str(k);
        s.push('=');
        s.push_str(v);
        s.push('\0');
    }
    s.push('\0');
    s
}

unsafe extern "win64" fn GetEnvironmentStringsA() -> usize {
    let b = env_block();
    heap_copy(b.as_bytes())
}

unsafe extern "win64" fn GetEnvironmentStringsW() -> usize {
    let w: Vec<u16> = env_block().encode_utf16().collect();
    let p = heap::alloc_block(w.len() * 2, false);
    if p != 0 {
        unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), p as *mut u16, w.len()) };
    }
    p
}

fn heap_copy(b: &[u8]) -> usize {
    let p = heap::alloc_block(b.len(), false);
    if p != 0 {
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len()) };
    }
    p
}

unsafe extern "win64" fn FreeEnvironmentStringsA(p: usize) -> u32 {
    heap::free_block(p);
    TRUE
}

fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) => {
                match super::getenv(&after[..j]) {
                    Some(v) => out.push_str(&v),
                    None => {
                        out.push('%');
                        out.push_str(&after[..j]);
                        out.push('%');
                    }
                }
                rest = &after[j + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

unsafe extern "win64" fn ExpandEnvironmentStringsA(s: *const u8, buf: *mut u8, n: u32) -> u32 {
    let e = expand_env(&unsafe { cstring(s) });
    let need = e.len() as u32 + 1;
    if !buf.is_null() && n >= need {
        unsafe { super::put_cstr_trunc(buf, n as usize, e.as_bytes()) };
    }
    need
}

unsafe extern "win64" fn ExpandEnvironmentStringsW(s: *const u16, buf: *mut u16, n: u32) -> u32 {
    let e = expand_env(&unsafe { wstring(s) });
    let need = e.encode_utf16().count() as u32 + 1;
    if !buf.is_null() && n >= need {
        unsafe { super::put_wstr_trunc(buf, n as usize, &e) };
    }
    need
}

// ---- modules --------------------------------------------------------------------------

fn module_by_name(name: &str) -> Option<usize> {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let lower = base.to_ascii_lowercase();
    let exe = super::with_process(|p| p.exe.rsplit('/').next().unwrap_or("").to_ascii_lowercase()).unwrap_or_default();
    if lower == exe || lower.strip_suffix(".exe").is_some_and(|s| exe.strip_suffix(".exe") == Some(s)) {
        return Some(super::image_base());
    }
    match super::module_for(&lower) {
        super::Module::Other => {
            if super::misc::known_other_dll(&lower) {
                Some(super::module_handle(super::Module::Other))
            } else {
                None
            }
        }
        m => Some(super::module_handle(m)),
    }
}

unsafe extern "win64" fn GetModuleHandleA(name: *const u8) -> usize {
    if name.is_null() {
        return super::image_base();
    }
    module_by_name(&unsafe { cstring(name) }).unwrap_or_else(|| fail(error::MOD_NOT_FOUND, 0))
}

unsafe extern "win64" fn GetModuleHandleW(name: *const u16) -> usize {
    if name.is_null() {
        return super::image_base();
    }
    module_by_name(&unsafe { wstring(name) }).unwrap_or_else(|| fail(error::MOD_NOT_FOUND, 0))
}

unsafe extern "win64" fn GetModuleHandleExA(flags: u32, name: usize, out: *mut usize) -> u32 {
    let h = if name == 0 || flags & 4 != 0 {
        super::image_base()
    } else {
        module_by_name(&unsafe { cstring(name as *const u8) }).unwrap_or(0)
    };
    if !out.is_null() {
        unsafe { *out = h };
    }
    if h == 0 { fail(error::MOD_NOT_FOUND, FALSE) } else { TRUE }
}

unsafe extern "win64" fn GetModuleHandleExW(flags: u32, name: usize, out: *mut usize) -> u32 {
    let h = if name == 0 || flags & 4 != 0 {
        super::image_base()
    } else {
        module_by_name(&unsafe { wstring(name as *const u16) }).unwrap_or(0)
    };
    if !out.is_null() {
        unsafe { *out = h };
    }
    if h == 0 { fail(error::MOD_NOT_FOUND, FALSE) } else { TRUE }
}

fn module_file_name(h: usize) -> Option<String> {
    if h == 0 || h == super::image_base() {
        return super::with_process(|p| super::to_windows_path(&p.exe));
    }
    let m = super::module_from_handle(h)?;
    Some(String::from(match m {
        super::Module::Kernel32 => "C:\\sys\\kernel32.dll",
        super::Module::Crt => "C:\\sys\\msvcrt.dll",
        super::Module::User32 => "C:\\sys\\user32.dll",
        super::Module::Ntdll => "C:\\sys\\ntdll.dll",
        super::Module::Other => "C:\\sys\\shim.dll",
    }))
}

unsafe extern "win64" fn GetModuleFileNameA(h: usize, buf: *mut u8, n: u32) -> u32 {
    let Some(name) = module_file_name(h) else { return fail(error::MOD_NOT_FOUND, 0) };
    unsafe { super::put_cstr_trunc(buf, n as usize, name.as_bytes()) };
    if (name.len() as u32) >= n {
        set_last_error(error::INSUFFICIENT_BUFFER);
        return n;
    }
    name.len() as u32
}

unsafe extern "win64" fn GetModuleFileNameW(h: usize, buf: *mut u16, n: u32) -> u32 {
    let Some(name) = module_file_name(h) else { return fail(error::MOD_NOT_FOUND, 0) };
    unsafe { super::put_wstr_trunc(buf, n as usize, &name) };
    let len = name.encode_utf16().count() as u32;
    if len >= n {
        set_last_error(error::INSUFFICIENT_BUFFER);
        return n;
    }
    len
}

fn load_library(name: &str) -> usize {
    match module_by_name(name) {
        Some(h) => h,
        None => {
            rt::println!("winrun: LoadLibrary({}) failed: no such DLL", name);
            fail(error::MOD_NOT_FOUND, 0)
        }
    }
}

unsafe extern "win64" fn LoadLibraryA(name: *const u8) -> usize {
    load_library(&unsafe { cstring(name) })
}

unsafe extern "win64" fn LoadLibraryW(name: *const u16) -> usize {
    load_library(&unsafe { wstring(name) })
}

unsafe extern "win64" fn LoadLibraryExA(name: *const u8, _f: usize, _fl: u32) -> usize {
    load_library(&unsafe { cstring(name) })
}

unsafe extern "win64" fn LoadLibraryExW(name: *const u16, _f: usize, _fl: u32) -> usize {
    load_library(&unsafe { wstring(name) })
}

unsafe extern "win64" fn FreeLibrary(_h: usize) -> u32 {
    TRUE
}

unsafe extern "win64" fn GetProcAddress(h: usize, name: usize) -> usize {
    if name < 0x10000 {
        return fail(error::PROC_NOT_FOUND, 0); // by ordinal
    }
    let n = unsafe { cstring(name as *const u8) };
    let found = if h == super::image_base() {
        crate::loader::find_export(&n)
    } else {
        super::module_from_handle(h).and_then(|m| super::lookup(m, &n))
    };
    found.unwrap_or_else(|| fail(error::PROC_NOT_FOUND, 0))
}

// ---- errors and debugging -------------------------------------------------------------

unsafe extern "win64" fn GetLastError() -> u32 {
    super::last_error()
}

unsafe extern "win64" fn SetLastError(e: u32) {
    set_last_error(e)
}

static ERROR_MODE: AtomicU32 = AtomicU32::new(0);

unsafe extern "win64" fn SetErrorMode(m: u32) -> u32 {
    ERROR_MODE.swap(m, Ordering::Relaxed)
}

unsafe extern "win64" fn GetErrorMode() -> u32 {
    ERROR_MODE.load(Ordering::Relaxed)
}

fn error_text(code: u32) -> String {
    let t = match code {
        0 => "The operation completed successfully.",
        1 => "Incorrect function.",
        2 => "The system cannot find the file specified.",
        3 => "The system cannot find the path specified.",
        5 => "Access is denied.",
        6 => "The handle is invalid.",
        8 => "Not enough memory resources are available to process this command.",
        18 => "There are no more files.",
        80 => "The file exists.",
        87 => "The parameter is incorrect.",
        120 => "This function is not supported on this system.",
        122 => "The data area passed to a system call is too small.",
        126 => "The specified module could not be found.",
        127 => "The specified procedure could not be found.",
        183 => "Cannot create a file when that file already exists.",
        _ => return alloc::format!("Error {}.\r\n", code),
    };
    alloc::format!("{}\r\n", t)
}

const FORMAT_MESSAGE_ALLOCATE_BUFFER: u32 = 0x100;
const FORMAT_MESSAGE_FROM_STRING: u32 = 0x400;

unsafe extern "win64" fn FormatMessageA(flags: u32, src: usize, id: u32, _lang: u32, buf: *mut u8, n: u32, _args: usize) -> u32 {
    let text = if flags & FORMAT_MESSAGE_FROM_STRING != 0 { unsafe { cstring(src as *const u8) } } else { error_text(id) };
    if buf.is_null() {
        return 0;
    }
    if flags & FORMAT_MESSAGE_ALLOCATE_BUFFER != 0 {
        let p = heap::alloc_block(text.len() + 1, false);
        unsafe {
            super::put_cstr_trunc(p as *mut u8, text.len() + 1, text.as_bytes());
            *(buf as *mut usize) = p;
        }
        return text.len() as u32;
    }
    if (n as usize) <= text.len() {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    unsafe { super::put_cstr_trunc(buf, n as usize, text.as_bytes()) };
    text.len() as u32
}

unsafe extern "win64" fn FormatMessageW(flags: u32, src: usize, id: u32, _lang: u32, buf: *mut u16, n: u32, _args: usize) -> u32 {
    let text = if flags & FORMAT_MESSAGE_FROM_STRING != 0 { unsafe { wstring(src as *const u16) } } else { error_text(id) };
    if buf.is_null() {
        return 0;
    }
    let len = text.encode_utf16().count();
    if flags & FORMAT_MESSAGE_ALLOCATE_BUFFER != 0 {
        let p = heap::alloc_block((len + 1) * 2, false);
        unsafe {
            super::put_wstr_trunc(p as *mut u16, len + 1, &text);
            *(buf as *mut usize) = p;
        }
        return len as u32;
    }
    if (n as usize) <= len {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    unsafe { super::put_wstr_trunc(buf, n as usize, &text) };
    len as u32
}

unsafe extern "win64" fn IsDebuggerPresent() -> u32 {
    FALSE
}

unsafe extern "win64" fn OutputDebugStringA(s: *const u8) {
    rt::println!("winrun: debug: {}", unsafe { cstring(s) }.trim_end());
}

unsafe extern "win64" fn OutputDebugStringW(s: *const u16) {
    rt::println!("winrun: debug: {}", unsafe { wstring(s) }.trim_end());
}

unsafe extern "win64" fn DebugBreak() {
    rt::println!("winrun: DebugBreak called");
    exit_process(0x8000_0003)
}

static UNHANDLED_FILTER: AtomicUsize = AtomicUsize::new(0);

unsafe extern "win64" fn SetUnhandledExceptionFilter(f: usize) -> usize {
    UNHANDLED_FILTER.swap(f, Ordering::Relaxed)
}

unsafe extern "win64" fn UnhandledExceptionFilter(_p: usize) -> i32 {
    1 // EXCEPTION_EXECUTE_HANDLER
}

unsafe extern "win64" fn AddVectoredExceptionHandler(_first: u32, f: usize) -> usize {
    f.max(1)
}

unsafe extern "win64" fn RemoveVectoredExceptionHandler(_h: usize) -> u32 {
    TRUE
}

/// No structured exception dispatch: report and end the program.
unsafe extern "win64" fn RaiseException(code: u32, _flags: u32, _n: u32, _args: usize) {
    rt::println!("winrun: RaiseException({:#x}): exceptions are not supported, exiting", code);
    let msg = alloc::format!("\r\nThe program raised exception {:#010x}, which winrun cannot handle.\r\n", code);
    host::write(msg.as_bytes());
    exit_process(code)
}

unsafe extern "win64" fn Beep(_f: u32, _d: u32) -> u32 {
    TRUE
}

// ---- system information ---------------------------------------------------------------

/// SYSTEM_INFO (48 bytes).
unsafe extern "win64" fn GetSystemInfo(out: *mut u8) {
    if out.is_null() {
        return;
    }
    let n = rt::sysinfo().ncpu.max(1);
    unsafe {
        core::ptr::write_bytes(out, 0, 48);
        (out as *mut u16).write_unaligned(9); // PROCESSOR_ARCHITECTURE_AMD64
        (out.add(4) as *mut u32).write_unaligned(4096);
        (out.add(8) as *mut usize).write_unaligned(0x10000);
        (out.add(16) as *mut usize).write_unaligned(0x7fff_ffff_0000);
        (out.add(24) as *mut usize).write_unaligned(if n >= 64 { usize::MAX } else { (1usize << n) - 1 });
        (out.add(32) as *mut u32).write_unaligned(n);
        (out.add(36) as *mut u32).write_unaligned(8664); // PROCESSOR_AMD_X8664
        (out.add(40) as *mut u32).write_unaligned(0x10000);
        (out.add(44) as *mut u16).write_unaligned(6);
    }
}

unsafe extern "win64" fn GetVersion() -> u32 {
    // Windows 10 (10.0, build 19045) as GetVersion encodes it.
    (19045 << 16) | 10
}

/// OSVERSIONINFO(EX)A/W: version 10.0.19045, platform NT.
unsafe fn version_info(out: *mut u32) -> u32 {
    if out.is_null() {
        return FALSE;
    }
    unsafe {
        *out.add(1) = 10;
        *out.add(2) = 0;
        *out.add(3) = 19045;
        *out.add(4) = 2;
    }
    TRUE
}

unsafe extern "win64" fn GetVersionExA(out: *mut u32) -> u32 {
    unsafe { version_info(out) }
}

unsafe extern "win64" fn GetVersionExW(out: *mut u32) -> u32 {
    unsafe { version_info(out) }
}

unsafe extern "win64" fn IsProcessorFeaturePresent(f: u32) -> u32 {
    // SSE, SSE2, SSE3, NX, RDTSC, CMPXCHG16B, 64-bit compare exchange.
    matches!(f, 3 | 6 | 7 | 8 | 10 | 12 | 13 | 17) as u32
}

unsafe extern "win64" fn GetComputerNameA(buf: *mut u8, n: *mut u32) -> u32 {
    if n.is_null() {
        return FALSE;
    }
    let cap = unsafe { *n } as usize;
    if cap < 6 {
        unsafe { *n = 6 };
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        super::put_cstr_trunc(buf, cap, b"OCHRE");
        *n = 5;
    }
    TRUE
}

unsafe extern "win64" fn GetComputerNameW(buf: *mut u16, n: *mut u32) -> u32 {
    if n.is_null() {
        return FALSE;
    }
    let cap = unsafe { *n } as usize;
    if cap < 6 {
        unsafe { *n = 6 };
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        super::put_wstr_trunc(buf, cap, "OCHRE");
        *n = 5;
    }
    TRUE
}

// ---- code pages and strings -----------------------------------------------------------

/// Whether a code page is treated as UTF-8 (the "ANSI" code page is UTF-8).
fn is_utf8(cp: u32) -> bool {
    matches!(cp, 0 | 1 | 2 | 3 | 65001)
}

pub unsafe extern "win64" fn MultiByteToWideChar(cp: u32, _flags: u32, src: *const u8, len: i32, dst: *mut u16, cap: i32) -> i32 {
    if src.is_null() {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let bytes = if len < 0 {
        let s = unsafe { cstr(src) };
        unsafe { core::slice::from_raw_parts(src, s.len() + 1) }
    } else {
        unsafe { core::slice::from_raw_parts(src, len as usize) }
    };
    let units: Vec<u16> = if is_utf8(cp) {
        String::from_utf8_lossy(bytes).encode_utf16().collect()
    } else {
        bytes.iter().map(|&b| b as u16).collect() // Latin-1
    };
    if cap == 0 {
        return units.len() as i32;
    }
    if dst.is_null() || (cap as usize) < units.len() {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    unsafe { core::ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len()) };
    units.len() as i32
}

pub unsafe extern "win64" fn WideCharToMultiByte(cp: u32, _flags: u32, src: *const u16, len: i32, dst: *mut u8, cap: i32, _def: usize, used: *mut u32) -> i32 {
    if src.is_null() {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let units = if len < 0 {
        let s = unsafe { super::wstr(src) };
        unsafe { core::slice::from_raw_parts(src, s.len() + 1) }
    } else {
        unsafe { core::slice::from_raw_parts(src, len as usize) }
    };
    if !used.is_null() {
        unsafe { *used = 0 };
    }
    let bytes: Vec<u8> = if is_utf8(cp) {
        String::from_utf16_lossy(units).into_bytes()
    } else {
        units.iter().map(|&u| if u < 256 { u as u8 } else { b'?' }).collect()
    };
    if cap == 0 {
        return bytes.len() as i32;
    }
    if dst.is_null() || (cap as usize) < bytes.len() {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
    bytes.len() as i32
}

unsafe extern "win64" fn GetACP() -> u32 {
    65001
}

unsafe extern "win64" fn IsValidCodePage(cp: u32) -> u32 {
    matches!(cp, 65001 | 1252 | 437 | 28591 | 20127) as u32
}

unsafe extern "win64" fn IsDBCSLeadByteEx(_cp: u32, _b: u8) -> u32 {
    FALSE
}

unsafe extern "win64" fn IsDBCSLeadByte(_b: u8) -> u32 {
    FALSE
}

/// CPINFO (20 bytes): MaxCharSize, DefaultChar[2], LeadByte[12].
unsafe extern "win64" fn GetCPInfo(cp: u32, out: *mut u8) -> u32 {
    if out.is_null() {
        return FALSE;
    }
    unsafe {
        core::ptr::write_bytes(out, 0, 20);
        (out as *mut u32).write_unaligned(if is_utf8(cp) { 4 } else { 1 });
        *out.add(4) = b'?';
    }
    TRUE
}

unsafe extern "win64" fn GetUserDefaultLCID() -> u32 {
    if ui_lang_thai() { 0x041e } else { 0x0409 }
}

unsafe extern "win64" fn GetUserDefaultUILanguage() -> u16 {
    if ui_lang_thai() { 0x041e } else { 0x0409 }
}

fn ui_lang_thai() -> bool {
    rt::config_get(abi::config::LANGUAGE) == 1
}

unsafe extern "win64" fn GetLocaleInfoA(_lcid: u32, _t: u32, buf: *mut u8, n: i32) -> i32 {
    if n > 0 && !buf.is_null() {
        unsafe { *buf = 0 };
    }
    1
}

unsafe extern "win64" fn GetLocaleInfoW(_lcid: u32, _t: u32, buf: *mut u16, n: i32) -> i32 {
    if n > 0 && !buf.is_null() {
        unsafe { *buf = 0 };
    }
    1
}

unsafe extern "win64" fn lstrlenA(s: *const u8) -> i32 {
    unsafe { cstr(s) }.len() as i32
}

unsafe extern "win64" fn lstrlenW(s: *const u16) -> i32 {
    unsafe { super::wstr(s) }.len() as i32
}

unsafe extern "win64" fn lstrcpyA(d: *mut u8, s: *const u8) -> *mut u8 {
    let src = unsafe { cstr(s) };
    unsafe {
        core::ptr::copy(src.as_ptr(), d, src.len());
        *d.add(src.len()) = 0;
    }
    d
}

unsafe extern "win64" fn lstrcpyW(d: *mut u16, s: *const u16) -> *mut u16 {
    let src = unsafe { super::wstr(s) };
    unsafe {
        core::ptr::copy(src.as_ptr(), d, src.len());
        *d.add(src.len()) = 0;
    }
    d
}

unsafe extern "win64" fn lstrcatA(d: *mut u8, s: *const u8) -> *mut u8 {
    let n = unsafe { cstr(d) }.len();
    unsafe { lstrcpyA(d.add(n), s) };
    d
}

unsafe extern "win64" fn lstrcatW(d: *mut u16, s: *const u16) -> *mut u16 {
    let n = unsafe { super::wstr(d) }.len();
    unsafe { lstrcpyW(d.add(n), s) };
    d
}

fn cmp_ord(a: impl Iterator<Item = u32>, b: impl Iterator<Item = u32>) -> i32 {
    match a.cmp(b) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }
}

unsafe extern "win64" fn lstrcmpA(a: *const u8, b: *const u8) -> i32 {
    unsafe { cmp_ord(cstr(a).iter().map(|&c| c as u32), cstr(b).iter().map(|&c| c as u32)) }
}

unsafe extern "win64" fn lstrcmpiA(a: *const u8, b: *const u8) -> i32 {
    unsafe { cmp_ord(cstr(a).iter().map(|c| c.to_ascii_lowercase() as u32), cstr(b).iter().map(|c| c.to_ascii_lowercase() as u32)) }
}

unsafe extern "win64" fn lstrcmpW(a: *const u16, b: *const u16) -> i32 {
    unsafe { cmp_ord(super::wstr(a).iter().map(|&c| c as u32), super::wstr(b).iter().map(|&c| c as u32)) }
}

fn wlower(c: u16) -> u32 {
    char::from_u32(c as u32).map(|ch| ch.to_lowercase().next().unwrap_or(ch) as u32).unwrap_or(c as u32)
}

unsafe extern "win64" fn lstrcmpiW(a: *const u16, b: *const u16) -> i32 {
    unsafe { cmp_ord(super::wstr(a).iter().map(|&c| wlower(c)), super::wstr(b).iter().map(|&c| wlower(c))) }
}

/// CompareStringW / CompareStringEx results: 1 less, 2 equal, 3 greater.
unsafe extern "win64" fn CompareStringW(_lcid: u32, flags: u32, a: *const u16, na: i32, b: *const u16, nb: i32) -> i32 {
    let sa = if na < 0 { unsafe { super::wstr(a) } } else { unsafe { core::slice::from_raw_parts(a, na as usize) } };
    let sb = if nb < 0 { unsafe { super::wstr(b) } } else { unsafe { core::slice::from_raw_parts(b, nb as usize) } };
    let r = if flags & 1 != 0 {
        cmp_ord(sa.iter().map(|&c| wlower(c)), sb.iter().map(|&c| wlower(c)))
    } else {
        cmp_ord(sa.iter().map(|&c| c as u32), sb.iter().map(|&c| c as u32))
    };
    r + 2
}

macro_rules! exports {
    ($($name:literal => $f:expr,)*) => {
        /// Address of a kernel32 export implemented here.
        pub fn lookup(name: &str) -> Option<usize> {
            Some(match name {
                $($name => $f as *const () as usize,)*
                _ => return None,
            })
        }
    };
}

exports! {
    "AcquireSRWLockExclusive" => AcquireSRWLockExclusive,
    "AcquireSRWLockShared" => AcquireSRWLockExclusive,
    "AddVectoredExceptionHandler" => AddVectoredExceptionHandler,
    "AllocConsole" => AllocConsole,
    "Beep" => Beep,
    "CloseHandle" => CloseHandle,
    "CompareStringW" => CompareStringW,
    "CopyFileA" => CopyFileA,
    "CopyFileW" => CopyFileW,
    "CreateDirectoryA" => CreateDirectoryA,
    "CreateDirectoryW" => CreateDirectoryW,
    "CreateEventA" => CreateEventA,
    "CreateEventW" => CreateEventA,
    "CreateEventExA" => CreateEventExA,
    "CreateEventExW" => CreateEventExA,
    "CreateFileA" => CreateFileA,
    "CreateFileW" => CreateFileW,
    "CreateMutexA" => CreateMutexA,
    "CreateMutexW" => CreateMutexA,
    "CreateSemaphoreA" => CreateSemaphoreA,
    "CreateSemaphoreW" => CreateSemaphoreA,
    "CreateSemaphoreExA" => CreateSemaphoreExA,
    "CreateSemaphoreExW" => CreateSemaphoreExA,
    "CreateThread" => CreateThread,
    "DebugBreak" => DebugBreak,
    "DeleteCriticalSection" => DeleteCriticalSection,
    "DeleteFileA" => DeleteFileA,
    "DeleteFileW" => DeleteFileW,
    "EnterCriticalSection" => EnterCriticalSection,
    "ExitProcess" => ExitProcess,
    "ExitThread" => ExitThread,
    "ExpandEnvironmentStringsA" => ExpandEnvironmentStringsA,
    "ExpandEnvironmentStringsW" => ExpandEnvironmentStringsW,
    "FileTimeToLocalFileTime" => FileTimeToLocalFileTime,
    "FileTimeToSystemTime" => FileTimeToSystemTime,
    "FillConsoleOutputAttribute" => FillConsoleOutputAttribute,
    "FillConsoleOutputCharacterA" => FillConsoleOutputCharacterA,
    "FillConsoleOutputCharacterW" => FillConsoleOutputCharacterW,
    "FindClose" => FindClose,
    "FindFirstFileA" => FindFirstFileA,
    "FindFirstFileW" => FindFirstFileW,
    "FindFirstFileExA" => FindFirstFileExA,
    "FindFirstFileExW" => FindFirstFileExW,
    "FindNextFileA" => FindNextFileA,
    "FindNextFileW" => FindNextFileW,
    "FlsAlloc" => FlsAlloc,
    "FlsFree" => TlsFree,
    "FlsGetValue" => TlsGetValue,
    "FlsSetValue" => TlsSetValue,
    "FlushConsoleInputBuffer" => FlushConsoleInputBuffer,
    "FlushFileBuffers" => FlushFileBuffers,
    "FlushInstructionCache" => FlushInstructionCache,
    "FormatMessageA" => FormatMessageA,
    "FormatMessageW" => FormatMessageW,
    "FreeConsole" => FreeConsole,
    "FreeEnvironmentStringsA" => FreeEnvironmentStringsA,
    "FreeEnvironmentStringsW" => FreeEnvironmentStringsA,
    "FreeLibrary" => FreeLibrary,
    "GetACP" => GetACP,
    "GetCommandLineA" => GetCommandLineA,
    "GetCommandLineW" => GetCommandLineW,
    "GetComputerNameA" => GetComputerNameA,
    "GetComputerNameW" => GetComputerNameW,
    "GetConsoleCP" => GetConsoleCP,
    "GetConsoleCursorInfo" => GetConsoleCursorInfo,
    "GetConsoleMode" => GetConsoleMode,
    "GetConsoleOutputCP" => GetConsoleCP,
    "GetConsoleScreenBufferInfo" => GetConsoleScreenBufferInfo,
    "GetConsoleTitleA" => GetConsoleTitleA,
    "GetConsoleTitleW" => GetConsoleTitleW,
    "GetConsoleWindow" => GetConsoleWindow,
    "GetCPInfo" => GetCPInfo,
    "GetCurrentDirectoryA" => GetCurrentDirectoryA,
    "GetCurrentDirectoryW" => GetCurrentDirectoryW,
    "GetCurrentProcess" => GetCurrentProcess,
    "GetCurrentProcessId" => GetCurrentProcessId,
    "GetCurrentThread" => GetCurrentThread,
    "GetCurrentThreadId" => GetCurrentThreadId,
    "GetDiskFreeSpaceExA" => GetDiskFreeSpaceExA,
    "GetDiskFreeSpaceExW" => GetDiskFreeSpaceExA,
    "GetDriveTypeA" => GetDriveTypeA,
    "GetDriveTypeW" => GetDriveTypeW,
    "GetEnvironmentStrings" => GetEnvironmentStringsA,
    "GetEnvironmentStringsA" => GetEnvironmentStringsA,
    "GetEnvironmentStringsW" => GetEnvironmentStringsW,
    "GetEnvironmentVariableA" => GetEnvironmentVariableA,
    "GetEnvironmentVariableW" => GetEnvironmentVariableW,
    "GetErrorMode" => GetErrorMode,
    "GetExitCodeProcess" => GetExitCodeProcess,
    "GetExitCodeThread" => GetExitCodeThread,
    "GetFileAttributesA" => GetFileAttributesA,
    "GetFileAttributesW" => GetFileAttributesW,
    "GetFileAttributesExA" => GetFileAttributesExA,
    "GetFileAttributesExW" => GetFileAttributesExW,
    "GetFileSize" => GetFileSize,
    "GetFileSizeEx" => GetFileSizeEx,
    "GetFileTime" => GetFileTime,
    "GetFileType" => GetFileType,
    "GetFullPathNameA" => GetFullPathNameA,
    "GetFullPathNameW" => GetFullPathNameW,
    "GetLastError" => GetLastError,
    "GetLocalTime" => GetLocalTime,
    "GetLocaleInfoA" => GetLocaleInfoA,
    "GetLocaleInfoW" => GetLocaleInfoW,
    "GetLogicalDrives" => GetLogicalDrives,
    "GetModuleFileNameA" => GetModuleFileNameA,
    "GetModuleFileNameW" => GetModuleFileNameW,
    "GetModuleHandleA" => GetModuleHandleA,
    "GetModuleHandleW" => GetModuleHandleW,
    "GetModuleHandleExA" => GetModuleHandleExA,
    "GetModuleHandleExW" => GetModuleHandleExW,
    "GetNativeSystemInfo" => GetSystemInfo,
    "GetNumberOfConsoleInputEvents" => GetNumberOfConsoleInputEvents,
    "GetOEMCP" => GetACP,
    "GetProcAddress" => GetProcAddress,
    "GetProcessHeap" => GetProcessHeap,
    "GetProcessHeaps" => GetProcessHeaps,
    "GetStartupInfoA" => GetStartupInfoA,
    "GetStartupInfoW" => GetStartupInfoA,
    "GetStdHandle" => GetStdHandle,
    "GetSystemDirectoryA" => GetWindowsDirectoryA,
    "GetSystemDirectoryW" => GetWindowsDirectoryW,
    "GetSystemInfo" => GetSystemInfo,
    "GetSystemTime" => GetSystemTime,
    "GetSystemTimeAsFileTime" => GetSystemTimeAsFileTime,
    "GetSystemTimePreciseAsFileTime" => GetSystemTimeAsFileTime,
    "GetSystemWindowsDirectoryA" => GetWindowsDirectoryA,
    "GetSystemWindowsDirectoryW" => GetWindowsDirectoryW,
    "GetTempFileNameA" => GetTempFileNameA,
    "GetTempFileNameW" => GetTempFileNameW,
    "GetTempPathA" => GetTempPathA,
    "GetTempPathW" => GetTempPathW,
    "GetTempPath2A" => GetTempPathA,
    "GetTempPath2W" => GetTempPathW,
    "GetThreadPriority" => GetThreadPriority,
    "GetTickCount" => GetTickCount,
    "GetTickCount64" => GetTickCount64,
    "GetTimeZoneInformation" => GetTimeZoneInformation,
    "GetUserDefaultLCID" => GetUserDefaultLCID,
    "GetUserDefaultUILanguage" => GetUserDefaultUILanguage,
    "GetVersion" => GetVersion,
    "GetVersionExA" => GetVersionExA,
    "GetVersionExW" => GetVersionExW,
    "GetWindowsDirectoryA" => GetWindowsDirectoryA,
    "GetWindowsDirectoryW" => GetWindowsDirectoryW,
    "GlobalAlloc" => LocalAlloc,
    "GlobalFree" => LocalFree,
    "GlobalLock" => GlobalLock,
    "GlobalMemoryStatusEx" => GlobalMemoryStatusEx,
    "GlobalReAlloc" => LocalReAlloc,
    "GlobalSize" => GlobalSize,
    "GlobalUnlock" => GlobalUnlock,
    "HeapAlloc" => HeapAlloc,
    "HeapCreate" => HeapCreate,
    "HeapDestroy" => HeapDestroy,
    "HeapFree" => HeapFree,
    "HeapReAlloc" => HeapReAlloc,
    "HeapSetInformation" => HeapSetInformation,
    "HeapSize" => HeapSize,
    "HeapValidate" => HeapValidate,
    "InitializeConditionVariable" => InitializeConditionVariable,
    "InitializeCriticalSection" => InitializeCriticalSection,
    "InitializeCriticalSectionAndSpinCount" => InitializeCriticalSectionAndSpinCount,
    "InitializeCriticalSectionEx" => InitializeCriticalSectionEx,
    "InitializeSListHead" => InitializeSListHead,
    "InitializeSRWLock" => InitializeSRWLock,
    "InitOnceExecuteOnce" => InitOnceExecuteOnce,
    "InterlockedFlushSList" => InterlockedFlushSList,
    "InterlockedPopEntrySList" => InterlockedPopEntrySList,
    "InterlockedPushEntrySList" => InterlockedPushEntrySList,
    "IsDBCSLeadByte" => IsDBCSLeadByte,
    "IsDBCSLeadByteEx" => IsDBCSLeadByteEx,
    "IsDebuggerPresent" => IsDebuggerPresent,
    "IsProcessorFeaturePresent" => IsProcessorFeaturePresent,
    "IsValidCodePage" => IsValidCodePage,
    "LeaveCriticalSection" => LeaveCriticalSection,
    "LoadLibraryA" => LoadLibraryA,
    "LoadLibraryExA" => LoadLibraryExA,
    "LoadLibraryExW" => LoadLibraryExW,
    "LoadLibraryW" => LoadLibraryW,
    "LocalAlloc" => LocalAlloc,
    "LocalFree" => LocalFree,
    "LocalReAlloc" => LocalReAlloc,
    "lstrcatA" => lstrcatA,
    "lstrcatW" => lstrcatW,
    "lstrcmpA" => lstrcmpA,
    "lstrcmpW" => lstrcmpW,
    "lstrcmpiA" => lstrcmpiA,
    "lstrcmpiW" => lstrcmpiW,
    "lstrcpyA" => lstrcpyA,
    "lstrcpyW" => lstrcpyW,
    "lstrlenA" => lstrlenA,
    "lstrlenW" => lstrlenW,
    "MoveFileA" => MoveFileA,
    "MoveFileExA" => MoveFileExA,
    "MoveFileExW" => MoveFileExW,
    "MoveFileW" => MoveFileW,
    "MultiByteToWideChar" => MultiByteToWideChar,
    "OutputDebugStringA" => OutputDebugStringA,
    "OutputDebugStringW" => OutputDebugStringW,
    "PeekConsoleInputA" => PeekConsoleInputA,
    "PeekConsoleInputW" => PeekConsoleInputA,
    "QueryPerformanceCounter" => QueryPerformanceCounter,
    "QueryPerformanceFrequency" => QueryPerformanceFrequency,
    "RaiseException" => RaiseException,
    "ReadConsoleA" => ReadConsoleA,
    "ReadConsoleInputA" => ReadConsoleInputA,
    "ReadConsoleInputW" => ReadConsoleInputA,
    "ReadConsoleW" => ReadConsoleW,
    "ReadFile" => ReadFile,
    "ReleaseMutex" => ReleaseMutex,
    "ReleaseSemaphore" => ReleaseSemaphore,
    "ReleaseSRWLockExclusive" => ReleaseSRWLockExclusive,
    "ReleaseSRWLockShared" => ReleaseSRWLockExclusive,
    "RemoveDirectoryA" => RemoveDirectoryA,
    "RemoveDirectoryW" => RemoveDirectoryW,
    "RemoveVectoredExceptionHandler" => RemoveVectoredExceptionHandler,
    "ResetEvent" => ResetEvent,
    "SetConsoleCP" => SetConsoleCP,
    "SetConsoleCtrlHandler" => SetConsoleCtrlHandler,
    "SetConsoleCursorInfo" => SetConsoleCursorInfo,
    "SetConsoleCursorPosition" => SetConsoleCursorPosition,
    "SetConsoleMode" => SetConsoleMode,
    "SetConsoleOutputCP" => SetConsoleCP,
    "SetConsoleTextAttribute" => SetConsoleTextAttribute,
    "SetConsoleTitleA" => SetConsoleTitleA,
    "SetConsoleTitleW" => SetConsoleTitleW,
    "SetCurrentDirectoryA" => SetCurrentDirectoryA,
    "SetCurrentDirectoryW" => SetCurrentDirectoryW,
    "SetEndOfFile" => SetEndOfFile,
    "SetEnvironmentVariableA" => SetEnvironmentVariableA,
    "SetEnvironmentVariableW" => SetEnvironmentVariableW,
    "SetErrorMode" => SetErrorMode,
    "SetEvent" => SetEvent,
    "SetFileAttributesA" => SetFileAttributesA,
    "SetFileAttributesW" => SetFileAttributesW,
    "SetFilePointer" => SetFilePointer,
    "SetFilePointerEx" => SetFilePointerEx,
    "SetLastError" => SetLastError,
    "SetStdHandle" => SetStdHandle,
    "SetThreadPriority" => SetThreadPriority,
    "SetUnhandledExceptionFilter" => SetUnhandledExceptionFilter,
    "Sleep" => Sleep,
    "SleepConditionVariableCS" => SleepConditionVariableCS,
    "SleepConditionVariableSRW" => SleepConditionVariableSRW,
    "SleepEx" => SleepEx,
    "SwitchToThread" => SwitchToThread,
    "SystemTimeToFileTime" => SystemTimeToFileTime,
    "TerminateProcess" => TerminateProcess,
    "TlsAlloc" => TlsAlloc,
    "TlsFree" => TlsFree,
    "TlsGetValue" => TlsGetValue,
    "TlsSetValue" => TlsSetValue,
    "TryAcquireSRWLockExclusive" => TryAcquireSRWLockExclusive,
    "TryAcquireSRWLockShared" => TryAcquireSRWLockExclusive,
    "TryEnterCriticalSection" => TryEnterCriticalSection,
    "UnhandledExceptionFilter" => UnhandledExceptionFilter,
    "VirtualAlloc" => VirtualAlloc,
    "VirtualFree" => VirtualFree,
    "VirtualProtect" => VirtualProtect,
    "VirtualQuery" => VirtualQuery,
    "WaitForMultipleObjects" => WaitForMultipleObjects,
    "WaitForMultipleObjectsEx" => WaitForMultipleObjectsEx,
    "WaitForSingleObject" => WaitForSingleObject,
    "WaitForSingleObjectEx" => WaitForSingleObjectEx,
    "WakeAllConditionVariable" => WakeAllConditionVariable,
    "WakeConditionVariable" => WakeConditionVariable,
    "WideCharToMultiByte" => WideCharToMultiByte,
    "WriteConsoleA" => WriteConsoleA,
    "WriteConsoleW" => WriteConsoleW,
    "WriteFile" => WriteFile,
}
