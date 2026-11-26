//! user32.dll: message boxes (shown as Ochre dialogs by the UI thread) and a
//! few helpers. Windows, window classes, messages and GDI are not provided.

use alloc::string::String;

use super::asm::variadic;
use super::fmt::{self, Va};
use super::{cstr, cstring, wstring};
use crate::host;

const MB_TYPEMASK: u32 = 0xf;

/// Show a message box and return the Win32 ID of the button pressed.
fn message_box(text: String, title: String, style: u32) -> i32 {
    if style & MB_TYPEMASK > 6 {
        return 0;
    }
    let title = if title.is_empty() { String::from("Error") } else { title };
    host::message_box(title, text, style) as i32
}

unsafe extern "win64" fn MessageBoxA(_w: usize, text: *const u8, title: *const u8, style: u32) -> i32 {
    unsafe { message_box(cstring(text), cstring(title), style) }
}

unsafe extern "win64" fn MessageBoxW(_w: usize, text: *const u16, title: *const u16, style: u32) -> i32 {
    unsafe { message_box(wstring(text), wstring(title), style) }
}

unsafe extern "win64" fn MessageBoxExA(w: usize, text: *const u8, title: *const u8, style: u32, _lang: u16) -> i32 {
    unsafe { MessageBoxA(w, text, title, style) }
}

unsafe extern "win64" fn MessageBoxExW(w: usize, text: *const u16, title: *const u16, style: u32, _lang: u16) -> i32 {
    unsafe { MessageBoxW(w, text, title, style) }
}

unsafe extern "win64" fn MessageBeep(_t: u32) -> u32 {
    1
}

unsafe extern "win64" fn GetSystemMetrics(i: i32) -> i32 {
    let s = rt::win::screen_info();
    match i {
        0 | 16 | 78 => s.width as i32,                                  // SM_CXSCREEN, SM_CXFULLSCREEN, SM_CXVIRTUALSCREEN
        1 | 17 | 79 => s.height as i32 - abi::win::TASKBAR_H,          // SM_CYSCREEN, ...
        80 => 1,                                                        // SM_CMONITORS
        _ => 0,
    }
}

unsafe extern "win64" fn null_window() -> usize {
    0
}

/// wsprintfA(buf, fmt, ...): at most 1024 characters.
unsafe extern "win64" fn wsprintf_a_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(cstr(*a.add(1) as *const u8), &mut Va(a.add(2)), false);
        let n = out.len().min(1023);
        super::put_cstr_trunc(*a as *mut u8, n + 1, &out[..n]);
        n as u64
    }
}

unsafe extern "win64" fn wsprintf_w_impl(a: *const u64) -> u64 {
    unsafe {
        let out = fmt::format(&wstring(*a.add(1) as *const u16).into_bytes(), &mut Va(a.add(2)), true);
        let s = String::from_utf8_lossy(&out);
        let n = s.encode_utf16().count().min(1023);
        super::put_wstr_trunc(*a as *mut u16, n + 1, &s);
        n as u64
    }
}

variadic! {
    wsprintfA => wsprintf_a_impl;
    wsprintfW => wsprintf_w_impl;
}

unsafe extern "win64" fn wvsprintfA(buf: *mut u8, f: *const u8, va: *const u64) -> i32 {
    let out = unsafe { fmt::format(cstr(f), &mut Va(va), false) };
    let n = out.len().min(1023);
    unsafe { super::put_cstr_trunc(buf, n + 1, &out[..n]) };
    n as i32
}

unsafe extern "win64" fn CharUpperA(s: *mut u8) -> usize {
    if (s as usize) < 0x10000 {
        return (s as u8).to_ascii_uppercase() as usize;
    }
    let n = unsafe { cstr(s) }.len();
    for i in 0..n {
        unsafe { *s.add(i) = (*s.add(i)).to_ascii_uppercase() };
    }
    s as usize
}

unsafe extern "win64" fn CharLowerA(s: *mut u8) -> usize {
    if (s as usize) < 0x10000 {
        return (s as u8).to_ascii_lowercase() as usize;
    }
    let n = unsafe { cstr(s) }.len();
    for i in 0..n {
        unsafe { *s.add(i) = (*s.add(i)).to_ascii_lowercase() };
    }
    s as usize
}

pub fn lookup(name: &str) -> Option<usize> {
    Some(match name {
        "MessageBoxA" => MessageBoxA as *const () as usize,
        "MessageBoxW" => MessageBoxW as *const () as usize,
        "MessageBoxExA" => MessageBoxExA as *const () as usize,
        "MessageBoxExW" => MessageBoxExW as *const () as usize,
        "MessageBeep" => MessageBeep as *const () as usize,
        "GetSystemMetrics" => GetSystemMetrics as *const () as usize,
        "GetDesktopWindow" | "GetForegroundWindow" | "GetActiveWindow" => null_window as *const () as usize,
        "wsprintfA" => wsprintfA as *const () as usize,
        "wsprintfW" => wsprintfW as *const () as usize,
        "wvsprintfA" => wvsprintfA as *const () as usize,
        "CharUpperA" => CharUpperA as *const () as usize,
        "CharLowerA" => CharLowerA as *const () as usize,
        _ => return None,
    })
}
