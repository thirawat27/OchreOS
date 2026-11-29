//! Raw window-system calls (most apps use the `ui` crate instead).

use abi::{Event, Rect, ScreenInfo, WinCreate, WinInfo};

use crate::sys::{self, call1, call2, call3, check};

pub struct RawWindow {
    pub id: u32,
    pub buf: *mut u64,
    pub stride: u32,
    pub width: u32,
    pub height: u32,
    pub cap: usize,
}

pub fn create(title: &str, x: i32, y: i32, w: u32, h: u32, flags: u32) -> Result<RawWindow, isize> {
    let mut a = WinCreate { x, y, w, h, flags, title_ptr: title.as_ptr() as usize, title_len: title.len(), ..Default::default() };
    check(call1(sys::WIN_CREATE, &mut a as *mut WinCreate as usize))?;
    Ok(RawWindow { id: a.out_id, buf: a.out_buf as *mut u64, stride: a.out_stride, width: w, height: h, cap: a.out_cap })
}

pub fn present(id: u32, r: Rect) {
    call2(sys::WIN_PRESENT, id as usize, &r as *const Rect as usize);
}

pub fn destroy(id: u32) {
    call1(sys::WIN_DESTROY, id as usize);
}

pub fn set_title(id: u32, title: &str) {
    call3(sys::WIN_SET_TITLE, id as usize, title.as_ptr() as usize, title.len());
}

/// Pointer shape ([`abi::cursor`]) over the window's client area.
pub fn set_cursor(id: u32, shape: u32) {
    call2(sys::WIN_SET_CURSOR, id as usize, shape as usize);
}

pub fn move_to(id: u32, x: i32, y: i32) {
    call3(sys::WIN_MOVE, id as usize, x as usize, y as usize);
}

pub fn resize(id: u32, w: u32, h: u32) -> Result<(), isize> {
    check(call3(sys::WIN_RESIZE, id as usize, w as usize, h as usize)).map(|_| ())
}

/// Wait for the next event; `timeout_ms = None` waits forever. Returns None on timeout.
pub fn event_wait(timeout_ms: Option<u64>) -> Option<Event> {
    let mut e = Event::default();
    let t = timeout_ms.map(|t| t as usize).unwrap_or(usize::MAX);
    let r = call2(sys::EVENT_WAIT, &mut e as *mut Event as usize, t);
    if r > 0 { Some(e) } else { None }
}

/// Fire an `ev::TIMER` event with `code = id` every `ms` milliseconds (0 stops it).
pub fn timer_set(id: u32, ms: u64) {
    call2(sys::TIMER_SET, id as usize, ms as usize);
}

pub fn clip_set(text: &str) {
    call2(sys::CLIP_SET, text.as_ptr() as usize, text.len());
}

pub fn clip_get() -> alloc::string::String {
    let mut buf = alloc::vec![0u8; 64 * 1024];
    let n = call2(sys::CLIP_GET, buf.as_mut_ptr() as usize, buf.len());
    buf.truncate(n.max(0) as usize);
    alloc::string::String::from_utf8_lossy(&buf).into_owned()
}

/// What the compositor has done since boot (frames, time spent, pixels).
pub fn wm_stats() -> abi::WmStats {
    let mut s = abi::WmStats::default();
    call1(sys::WM_STATS, &mut s as *mut abi::WmStats as usize);
    s
}

pub fn screen_info() -> ScreenInfo {
    let mut s = ScreenInfo::default();
    call1(sys::SCREEN_INFO, &mut s as *mut ScreenInfo as usize);
    s
}

/// Copy the composed screen into `buf` (width*height 64-bit pixels).
pub fn screen_capture(buf: &mut [u64]) -> Result<usize, isize> {
    check(call2(sys::SCREEN_CAPTURE, buf.as_mut_ptr() as usize, buf.len()))
}

pub fn windows() -> alloc::vec::Vec<WinInfo> {
    let mut v = alloc::vec![WinInfo::default(); 64];
    let n = call2(sys::WIN_INFO, v.as_mut_ptr() as usize, v.len());
    v.truncate((n.max(0) as usize).min(64));
    v
}

/// Window manager control (desktop / settings only): `op` from abi::config.
pub fn wm_config(op: usize, value: usize) -> isize {
    call2(sys::WM_CONFIG, op, value)
}
