//! Small DLLs and leftovers: ntdll, advapi32, shell32, bcrypt, winmm, ole32.
//!
//! Only functions that console programs commonly import are here; anything
//! else resolves to the logging stub in `mod.rs`.

use alloc::vec::Vec;

use super::{error, fail, heap, set_last_error, wstring};

const TRUE: u32 = 1;
const FALSE: u32 = 0;

// ---- ntdll ----------------------------------------------------------------------------

/// No unwind information is provided: callers that walk the stack stop at once.
unsafe extern "win64" fn RtlLookupFunctionEntry(_pc: u64, _base: *mut u64, _hist: usize) -> usize {
    0
}

unsafe extern "win64" fn RtlVirtualUnwind(_t: u32, _b: u64, _pc: u64, _f: usize, _ctx: usize, _h: usize, _e: usize, _p: usize) -> usize {
    0
}

/// CONTEXT is 1232 bytes; it is cleared (registers are not captured).
unsafe extern "win64" fn RtlCaptureContext(ctx: *mut u8) {
    if !ctx.is_null() {
        unsafe { core::ptr::write_bytes(ctx, 0, 1232) };
    }
}

unsafe extern "win64" fn RtlUnwindEx(_frame: usize, _target: usize, rec: usize, _ret: usize, _ctx: usize, _h: usize) {
    let code = if rec != 0 { unsafe { *(rec as *const u32) } } else { 0 };
    rt::println!("winrun: RtlUnwindEx: exception unwinding is not supported (code {:#x})", code);
    crate::host::write(b"\r\nThe program uses exceptions (C++ throw or SEH), which winrun does not support.\r\n");
    super::kernel32::exit_process(code.max(1))
}

/// RTL_OSVERSIONINFOW: 10.0.19045.
unsafe extern "win64" fn RtlGetVersion(out: *mut u32) -> i32 {
    if !out.is_null() {
        unsafe {
            *out.add(1) = 10;
            *out.add(2) = 0;
            *out.add(3) = 19045;
            *out.add(4) = 2;
        }
    }
    0
}

unsafe extern "win64" fn RtlNtStatusToDosError(s: u32) -> u32 {
    if s == 0 { 0 } else { error::INVALID_FUNCTION }
}

unsafe extern "win64" fn NtCurrentTeb() -> usize {
    super::with_process(|p| p.teb).unwrap_or(0)
}

/// Not implemented NT services fail with STATUS_NOT_IMPLEMENTED.
unsafe extern "win64" fn nt_not_implemented() -> u32 {
    0xC000_0002
}

pub fn lookup_ntdll(name: &str) -> Option<usize> {
    Some(match name {
        "RtlLookupFunctionEntry" => RtlLookupFunctionEntry as *const () as usize,
        "RtlVirtualUnwind" => RtlVirtualUnwind as *const () as usize,
        "RtlCaptureContext" => RtlCaptureContext as *const () as usize,
        "RtlUnwindEx" | "RtlUnwind" => RtlUnwindEx as *const () as usize,
        "RtlGetVersion" => RtlGetVersion as *const () as usize,
        "RtlNtStatusToDosError" => RtlNtStatusToDosError as *const () as usize,
        "NtCurrentTeb" => NtCurrentTeb as *const () as usize,
        "NtQueryInformationProcess" | "NtQuerySystemInformation" | "NtQueryObject" | "NtSetInformationThread" => nt_not_implemented as *const () as usize,
        _ => return super::kernel32::lookup(name),
    })
}

/// kernel32 exports that live in ntdll on real Windows.
pub fn lookup_kernel32_extra(name: &str) -> Option<usize> {
    match name {
        "RtlLookupFunctionEntry" | "RtlVirtualUnwind" | "RtlCaptureContext" | "RtlUnwindEx" | "RtlUnwind" => lookup_ntdll(name),
        _ => None,
    }
}

// ---- advapi32 -------------------------------------------------------------------------

/// RtlGenRandom (exported as SystemFunction036), used by rand_s.
unsafe extern "win64" fn SystemFunction036(buf: *mut u8, n: u32) -> u8 {
    if buf.is_null() {
        return 0;
    }
    rt::random_fill(unsafe { core::slice::from_raw_parts_mut(buf, n as usize) });
    1
}

unsafe extern "win64" fn GetUserNameA(buf: *mut u8, n: *mut u32) -> u32 {
    if n.is_null() {
        return FALSE;
    }
    let cap = unsafe { *n } as usize;
    unsafe { *n = 5 };
    if cap < 5 || buf.is_null() {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { super::put_cstr_trunc(buf, cap, b"user") };
    TRUE
}

unsafe extern "win64" fn GetUserNameW(buf: *mut u16, n: *mut u32) -> u32 {
    if n.is_null() {
        return FALSE;
    }
    let cap = unsafe { *n } as usize;
    unsafe { *n = 5 };
    if cap < 5 || buf.is_null() {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { super::put_wstr_trunc(buf, cap, "user") };
    TRUE
}

/// There is no registry: every key is missing.
unsafe extern "win64" fn reg_missing() -> u32 {
    error::FILE_NOT_FOUND
}

unsafe extern "win64" fn reg_ok() -> u32 {
    0
}

unsafe extern "win64" fn CryptAcquireContextA(prov: *mut usize, _c: usize, _p: usize, _t: u32, _f: u32) -> u32 {
    if !prov.is_null() {
        unsafe { *prov = 1 };
    }
    TRUE
}

unsafe extern "win64" fn CryptGenRandom(_prov: usize, n: u32, buf: *mut u8) -> u32 {
    unsafe { SystemFunction036(buf, n) as u32 }
}

unsafe extern "win64" fn ret_true() -> u32 {
    TRUE
}

// ---- bcrypt ---------------------------------------------------------------------------

unsafe extern "win64" fn BCryptGenRandom(_alg: usize, buf: *mut u8, n: u32, _f: u32) -> u32 {
    unsafe { SystemFunction036(buf, n) };
    0
}

// ---- shell32 --------------------------------------------------------------------------

/// Split a command line the way CommandLineToArgvW does.
fn split_args(cmd: &str) -> Vec<alloc::string::String> {
    let mut out = Vec::new();
    let mut cur = alloc::string::String::new();
    let mut in_quotes = false;
    let mut have = false;
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            let mut n = 0;
            while i < chars.len() && chars[i] == '\\' {
                n += 1;
                i += 1;
            }
            if i < chars.len() && chars[i] == '"' {
                for _ in 0..n / 2 {
                    cur.push('\\');
                }
                if n % 2 == 1 {
                    cur.push('"');
                    i += 1;
                }
            } else {
                for _ in 0..n {
                    cur.push('\\');
                }
            }
            have = true;
            continue;
        }
        if c == '"' {
            in_quotes = !in_quotes;
            have = true;
        } else if (c == ' ' || c == '\t') && !in_quotes {
            if have {
                out.push(core::mem::take(&mut cur));
                have = false;
            }
        } else {
            cur.push(c);
            have = true;
        }
        i += 1;
    }
    if have {
        out.push(cur);
    }
    out
}

/// One heap block holding the pointer array followed by the strings (LocalFree frees it).
unsafe extern "win64" fn CommandLineToArgvW(cmd: *const u16, argc: *mut i32) -> usize {
    let line = unsafe { wstring(cmd) };
    let args = split_args(&line);
    let n = args.len();
    let wide: Vec<Vec<u16>> = args.iter().map(|a| a.encode_utf16().chain(core::iter::once(0)).collect()).collect();
    let strings: usize = wide.iter().map(|w| w.len() * 2).sum();
    let p = heap::alloc_block((n + 1) * 8 + strings, false);
    if p == 0 {
        return fail(error::NOT_ENOUGH_MEMORY, 0);
    }
    let mut s = p + (n + 1) * 8;
    for (i, w) in wide.iter().enumerate() {
        unsafe {
            *((p + i * 8) as *mut usize) = s;
            core::ptr::copy_nonoverlapping(w.as_ptr(), s as *mut u16, w.len());
        }
        s += w.len() * 2;
    }
    unsafe { *((p + n * 8) as *mut usize) = 0 };
    if !argc.is_null() {
        unsafe { *argc = n as i32 };
    }
    p
}

/// Known folders all map to /home (C:\home).
unsafe extern "win64" fn SHGetFolderPathA(_h: usize, _f: i32, _t: usize, _fl: u32, out: *mut u8) -> u32 {
    unsafe { super::put_cstr_trunc(out, 260, b"C:\\home") };
    0
}

unsafe extern "win64" fn SHGetFolderPathW(_h: usize, _f: i32, _t: usize, _fl: u32, out: *mut u16) -> u32 {
    unsafe { super::put_wstr_trunc(out, 260, "C:\\home") };
    0
}

// ---- winmm / ole32 --------------------------------------------------------------------

unsafe extern "win64" fn timeGetTime() -> u32 {
    rt::time::uptime_ms() as u32
}

/// COM is not available.
unsafe extern "win64" fn com_not_available() -> u32 {
    set_last_error(error::CALL_NOT_IMPLEMENTED);
    0x8000_4001 // E_NOTIMPL
}

/// DLLs (besides kernel32, the CRT, user32 and ntdll) that LoadLibrary pretends to load.
pub fn known_other_dll(name: &str) -> bool {
    let n = name.strip_suffix(".dll").unwrap_or(name);
    matches!(n, "advapi32" | "shell32" | "bcrypt" | "bcryptprimitives" | "winmm" | "ole32" | "oleaut32" | "cryptbase" | "shlwapi")
}

/// Functions of the other DLLs (looked up by name only).
pub fn lookup_other(name: &str) -> Option<usize> {
    Some(match name {
        "SystemFunction036" => SystemFunction036 as *const () as usize,
        "ProcessPrng" => SystemFunction036 as *const () as usize,
        "GetUserNameA" => GetUserNameA as *const () as usize,
        "GetUserNameW" => GetUserNameW as *const () as usize,
        "RegOpenKeyExA" | "RegOpenKeyExW" | "RegQueryValueExA" | "RegQueryValueExW" | "RegCreateKeyExA" | "RegCreateKeyExW" | "RegGetValueA" | "RegGetValueW" => {
            reg_missing as *const () as usize
        }
        "RegCloseKey" | "RegSetValueExA" | "RegSetValueExW" => reg_ok as *const () as usize,
        "CryptAcquireContextA" | "CryptAcquireContextW" => CryptAcquireContextA as *const () as usize,
        "CryptGenRandom" => CryptGenRandom as *const () as usize,
        "CryptReleaseContext" => ret_true as *const () as usize,
        "BCryptGenRandom" => BCryptGenRandom as *const () as usize,
        "CommandLineToArgvW" => CommandLineToArgvW as *const () as usize,
        "SHGetFolderPathA" => SHGetFolderPathA as *const () as usize,
        "SHGetFolderPathW" => SHGetFolderPathW as *const () as usize,
        "timeGetTime" => timeGetTime as *const () as usize,
        "timeBeginPeriod" | "timeEndPeriod" => reg_ok as *const () as usize,
        "CoInitialize" | "CoInitializeEx" | "CoCreateInstance" | "OleInitialize" => com_not_available as *const () as usize,
        "CoUninitialize" | "OleUninitialize" => reg_ok as *const () as usize,
        _ => return None,
    })
}
