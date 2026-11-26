//! Window server (in the kernel).
//!
//! Applications draw into a buffer shared with the kernel and call
//! `win_present` with the damaged rectangle. The compositor redraws only
//! damaged regions into a back buffer (window frames, taskbar and cursor are
//! drawn here) and copies them to the screen at up to 60 frames per second.

pub mod display;
mod draw;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::input::{self, InputEvent};
use crate::mm::paging::flags;
use crate::mm::{PAGE_SIZE, frame, kvm, user};
use crate::proc;
use crate::sched::{self, Mutex, WaitQueue};
use abi::win::{BORDER, TASKBAR_H, TITLE_H};
use abi::{Event, Rect, WinCreate, err, ev, key, mods, win};
use display::Display;

static WQ: WaitQueue = WaitQueue::new();
static PENDING: AtomicBool = AtomicBool::new(false);
static PANICKED: AtomicBool = AtomicBool::new(false);
static WM: Mutex<Option<Wm>> = Mutex::new(None);
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static SCREEN_W: AtomicU32 = AtomicU32::new(0);
static SCREEN_H: AtomicU32 = AtomicU32::new(0);
/// Raw framebuffer pointer for the panic console.
static PANIC_FB: crate::sync::SpinLock<Option<(usize, usize)>> = crate::sync::SpinLock::new(None);

const FRAME_NS: u64 = 16_666_666;
const DOUBLE_CLICK_NS: u64 = 400_000_000;

pub struct Window {
    pub id: u32,
    pub pid: u32,
    pub title: String,
    /// Outer rectangle (frame included) in screen coordinates.
    pub rect: Rect,
    pub flags: u32,
    pub cw: i32,
    pub ch: i32,
    pub stride: i32,
    frames: Vec<usize>,
    kva: usize,
    pub minimized: bool,
    pub maximized: Option<Rect>,
    pub user_va: usize,
    /// Kernel-owned message box: (message, button rect pressed?)
    msgbox: Option<String>,
}

impl Window {
    fn framed(&self) -> bool {
        self.flags & (win::BORDERLESS | win::DESKTOP) == 0
    }
    pub fn client(&self) -> Rect {
        if self.framed() {
            Rect::new(self.rect.x + BORDER, self.rect.y + BORDER + TITLE_H, self.cw, self.ch)
        } else {
            Rect::new(self.rect.x, self.rect.y, self.cw, self.ch)
        }
    }
    fn pixels(&self) -> &[u32] {
        unsafe { core::slice::from_raw_parts(self.kva as *const u32, self.frames.len() * PAGE_SIZE / 4) }
    }
    #[allow(clippy::mut_from_ref)]
    fn pixels_mut(&self) -> &mut [u32] {
        unsafe { core::slice::from_raw_parts_mut(self.kva as *mut u32, self.frames.len() * PAGE_SIZE / 4) }
    }
    fn on_taskbar(&self) -> bool {
        self.flags & (win::NO_TASKBAR | win::DESKTOP | win::POPUP) == 0 && self.framed()
    }
    fn layer(&self) -> u8 {
        if self.flags & win::DESKTOP != 0 {
            0
        } else if self.flags & (win::TOPMOST | win::POPUP) != 0 {
            2
        } else {
            1
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragKind {
    Move,
    Resize,
}

#[derive(Clone, Copy)]
struct Drag {
    id: u32,
    kind: DragKind,
    ox: i32,
    oy: i32,
    start: Rect,
}

struct Timer {
    pid: u32,
    id: u32,
    interval: u64,
    next: u64,
}

pub struct Wm {
    display: Box<dyn Display>,
    pub w: i32,
    pub h: i32,
    back: Vec<u32>,
    pub windows: Vec<Window>, // z-order, bottom first
    focus: Option<u32>,
    cx: i32,
    cy: i32,
    buttons: u32,
    capture: Option<u32>,
    hover: Option<u32>,
    drag: Option<Drag>,
    damage: Vec<Rect>,
    hw_cursor: bool,
    theme: gfx::Theme,
    pub fonts: text::FontSet,
    lang: u32,
    clipboard: String,
    timers: Vec<Timer>,
    last_click: (u64, i32, i32, u32),
    taskbar_pressed: Option<u32>,
    start_pressed: bool,
    clock: String,
    frames: u64,
    last_frame: u64,
    mouse_speed: i32,
}

static FONT_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/NotoSans-Regular.ttf");
static FONT_BOLD: &[u8] = include_bytes!("../../../assets/fonts/NotoSans-Bold.ttf");
static FONT_THAI: &[u8] = include_bytes!("../../../assets/fonts/NotoSansThai-Regular.ttf");
static FONT_THAI_BOLD: &[u8] = include_bytes!("../../../assets/fonts/NotoSansThai-Bold.ttf");

// ---- public kernel API ----------------------------------------------------------

/// Start the window server on `display`.
pub fn init(display: Box<dyn Display>) {
    let (w, h) = display.size();
    if let Some((p, s)) = display.linear_fb() {
        *PANIC_FB.lock() = Some((p as usize, s));
    }
    SCREEN_W.store(w, Ordering::Relaxed);
    SCREEN_H.store(h, Ordering::Relaxed);
    sched::spawn_kernel("wm", move || wm_main(display));
}

pub fn input_ready() {
    PENDING.store(true, Ordering::Release);
    WQ.wake_all();
}

fn kick() {
    PENDING.store(true, Ordering::Release);
    WQ.wake_all();
}

pub fn layout_changed() {
    kick();
}

pub fn screen_size() -> (u32, u32) {
    (SCREEN_W.load(Ordering::Relaxed), SCREEN_H.load(Ordering::Relaxed))
}

pub fn panic_takeover() {
    PANICKED.store(true, Ordering::SeqCst);
    if let Some((p, s)) = unsafe { PANIC_FB.get_unchecked().clone() } {
        crate::console::set_fb(p as *mut u32);
        let _ = s;
    }
}

pub fn process_exited(pid: u32) {
    let mut g = WM.lock();
    let Some(wm) = g.as_mut() else { return };
    let ids: Vec<u32> = wm.windows.iter().filter(|w| w.pid == pid).map(|w| w.id).collect();
    for id in ids {
        wm.destroy(id);
    }
    wm.timers.retain(|t| t.pid != pid);
    drop(g);
    kick();
}

pub fn notify_crash(pid: u32, name: &str, kind: i32) {
    let mut g = WM.lock();
    let Some(wm) = g.as_mut() else { return };
    let th = wm.lang == 1;
    let msg = if th {
        alloc::format!("โปรแกรม \"{}\" (pid {}) ทำงานผิดพลาด\nและถูกปิดโดยระบบ\n\nสาเหตุ: {}", name, pid, fault_th(kind))
    } else {
        alloc::format!("\"{}\" (pid {}) has performed an illegal\noperation and will be shut down.\n\nReason: {}", name, pid, abi::fault::name(kind))
    };
    let title = if th { "ข้อผิดพลาดของโปรแกรม" } else { "Application Error" };
    wm.message_box(title, &msg);
    // Also tell the desktop (it may log or play a sound).
    if let Some(d) = wm.windows.iter().find(|w| w.flags & win::DESKTOP != 0) {
        if let Some(p) = proc::get(d.pid) {
            p.push_event(Event { kind: ev::APP_CRASH, code: pid, x: kind, window: d.id, ..Default::default() });
        }
    }
    drop(g);
    kick();
}

fn fault_th(k: i32) -> &'static str {
    match k {
        abi::fault::PAGE_FAULT => "เข้าถึงหน่วยความจำที่ไม่ได้รับอนุญาต (page fault)",
        abi::fault::PROTECTION => "ละเมิดการป้องกันหน่วยความจำ",
        abi::fault::ILLEGAL_INSTRUCTION => "คำสั่งที่ไม่ถูกต้อง",
        abi::fault::DIVIDE => "หารด้วยศูนย์",
        abi::fault::BAD_SYSCALL_POINTER => "ส่ง pointer ที่ไม่ถูกต้องให้เคอร์เนล",
        abi::fault::PANIC => "โปรแกรมหยุดทำงาน (panic)",
        _ => "ข้อผิดพลาดของ CPU",
    }
}

pub fn window_count(pid: u32) -> usize {
    WM.lock().as_ref().map(|w| w.windows.iter().filter(|x| x.pid == pid).count()).unwrap_or(0)
}

pub fn settings_changed(key: u32) {
    let mut g = WM.lock();
    if let Some(wm) = g.as_mut() {
        wm.apply_settings();
        let pids: Vec<u32> = proc::all().iter().map(|p| p.pid).collect();
        for pid in pids {
            if let Some(p) = proc::get(pid) {
                p.push_event(Event { kind: ev::SETTINGS_CHANGED, code: key, ..Default::default() });
            }
        }
        wm.damage_all();
    }
    drop(g);
    kick();
}

pub fn set_resolution(w: u32, h: u32) -> Result<(), isize> {
    let mut g = WM.lock();
    let wm = g.as_mut().ok_or(-err::ENODEV)?;
    if (w, h) == (wm.w as u32, wm.h as u32) {
        return Ok(());
    }
    if w < 640 || h < 480 || w > 2560 || h > 1600 || !wm.display.set_mode(w, h) {
        return Err(-err::ENOSYS);
    }
    wm.resize_screen(w as i32, h as i32);
    drop(g);
    kick();
    Ok(())
}

/// Replace the display backend (e.g. when virtio-gpu is found).
pub fn replace_display(d: Box<dyn Display>) {
    let mut g = WM.lock();
    if let Some(wm) = g.as_mut() {
        let (w, h) = d.size();
        wm.display = d;
        wm.resize_screen(w as i32, h as i32);
        wm.setup_cursor();
    }
}

// ---- the WM thread ------------------------------------------------------------------

fn wm_main(display: Box<dyn Display>) {
    let (w, h) = display.size();
    let t0 = crate::hal::now_ns();
    let fonts = text::FontSet::new(&text::FontData { regular: FONT_REGULAR, bold: FONT_BOLD, mono: &[], thai: FONT_THAI, thai_bold: FONT_THAI_BOLD });
    klog!("wm: {}x{} on {}, fonts loaded in {} ms", w, h, display.name(), (crate::hal::now_ns() - t0) / 1_000_000);
    let mut wm = Wm {
        display,
        w: w as i32,
        h: h as i32,
        back: alloc::vec![0; (w * h) as usize],
        windows: Vec::new(),
        focus: None,
        cx: w as i32 / 2,
        cy: h as i32 / 2,
        buttons: 0,
        capture: None,
        hover: None,
        drag: None,
        damage: Vec::new(),
        hw_cursor: false,
        theme: gfx::theme(0),
        fonts,
        lang: 0,
        clipboard: String::new(),
        timers: Vec::new(),
        last_click: (0, 0, 0, 0),
        taskbar_pressed: None,
        start_pressed: false,
        clock: String::new(),
        frames: 0,
        last_frame: 0,
        mouse_speed: 5,
    };
    wm.apply_settings();
    wm.setup_cursor();
    wm.damage_all();
    *WM.lock() = Some(wm);
    crate::log::CONSOLE_ECHO.store(false, Ordering::Relaxed);

    loop {
        if PANICKED.load(Ordering::Relaxed) {
            sched::sleep_ms(1000);
            continue;
        }
        let deadline;
        {
            let mut g = WM.lock();
            let wm = g.as_mut().unwrap();
            PENDING.store(false, Ordering::Release);
            while let Some(e) = input::pop() {
                wm.handle_input(e);
            }
            let now = crate::hal::now_ns();
            wm.run_timers(now);
            wm.update_clock();
            if !wm.damage.is_empty() && now >= wm.last_frame + FRAME_NS {
                wm.compose();
                wm.last_frame = now;
            }
            let next_frame = if wm.damage.is_empty() { u64::MAX } else { wm.last_frame + FRAME_NS };
            let next_timer = wm.timers.iter().map(|t| t.next).min().unwrap_or(u64::MAX);
            let clock_tick = now + 1_000_000_000;
            deadline = next_frame.min(next_timer).min(clock_tick);
        }
        WQ.wait_until_timeout(Some(deadline), || PENDING.load(Ordering::Acquire));
    }
}

// ---- syscalls -----------------------------------------------------------------------

pub fn syscall(num: usize, a: [usize; 6]) -> Result<isize, isize> {
    use abi::sys;
    let p = proc::current_process().ok_or(-err::EINVAL)?;
    match num {
        sys::EVENT_WAIT => return event_wait(&p, a[0], a[1]),
        sys::CLIP_GET => {
            let s = WM.lock().as_ref().map(|w| w.clipboard.clone()).unwrap_or_default();
            let n = s.len().min(a[1]);
            let n = text::floor_char(&s, n);
            user::copy_to_user(a[0], &s.as_bytes()[..n])?;
            return Ok(n as isize);
        }
        sys::SCREEN_INFO => {
            let g = WM.lock();
            let wm = g.as_ref().ok_or(-err::ENODEV)?;
            let i = abi::ScreenInfo { width: wm.w as u32, height: wm.h as u32, cursor_x: wm.cx, cursor_y: wm.cy, flags: wm.hw_cursor as u32, refresh: 60 };
            drop(g);
            user::write_val(a[0], &i)?;
            return Ok(0);
        }
        _ => {}
    }
    let mut g = WM.lock();
    let wm = g.as_mut().ok_or(-err::ENODEV)?;
    let r = match num {
        sys::WIN_CREATE => {
            let mut wc: WinCreate = user::read_val(a[0])?;
            let title = user::read_str(wc.title_ptr, wc.title_len.min(256)).unwrap_or_default();
            let (id, va, stride, cap) = wm.create(p.pid, &title, &wc, Some(&p))?;
            wc.out_id = id;
            wc.out_buf = va;
            wc.out_stride = stride as u32;
            wc.out_cap = cap;
            user::write_val(a[0], &wc)?;
            Ok(0)
        }
        sys::WIN_PRESENT => {
            let id = a[0] as u32;
            let r: Rect = if a[1] != 0 { user::read_val(a[1])? } else { Rect::new(0, 0, i32::MAX / 2, i32::MAX / 2) };
            let w = wm.get_owned(id, p.pid)?;
            if !w.minimized {
                let c = w.client();
                let d = Rect::new(c.x + r.x.max(0), c.y + r.y.max(0), r.w, r.h).intersect(&c);
                wm.add_damage(d);
            }
            Ok(0)
        }
        sys::WIN_DESTROY => {
            wm.get_owned(a[0] as u32, p.pid)?;
            wm.destroy(a[0] as u32);
            Ok(0)
        }
        sys::WIN_SET_TITLE => {
            let t = user::read_str(a[1], a[2].min(256))?;
            let w = wm.get_owned_mut(a[0] as u32, p.pid)?;
            w.title = t;
            let r = w.rect;
            wm.add_damage(r);
            wm.damage_taskbar();
            Ok(0)
        }
        sys::WIN_MOVE => {
            let id = a[0] as u32;
            wm.get_owned(id, p.pid)?;
            wm.move_window(id, a[1] as i32, a[2] as i32);
            Ok(0)
        }
        sys::WIN_RESIZE => {
            let id = a[0] as u32;
            wm.get_owned(id, p.pid)?;
            wm.resize_client(id, a[1] as i32, a[2] as i32).map(|_| 0)
        }
        sys::CLIP_SET => {
            let s = user::read_str(a[0], a[1].min(64 * 1024)).or_else(|_| user::read_bytes(a[0], a[1].min(64 * 1024)).map(|b| String::from_utf8_lossy(&b).into_owned()))?;
            wm.clipboard = s;
            Ok(0)
        }
        sys::SCREEN_CAPTURE => {
            let n = (wm.w * wm.h) as usize;
            if a[1] < n {
                return Err(-err::EINVAL);
            }
            let bytes = unsafe { core::slice::from_raw_parts(wm.back.as_ptr() as *const u8, n * 4) };
            let copy = bytes.to_vec();
            drop(g);
            user::copy_to_user(a[0], &copy)?;
            return Ok(n as isize);
        }
        sys::WIN_INFO => {
            let infos: Vec<abi::WinInfo> = wm
                .windows
                .iter()
                .map(|w| {
                    let mut i = abi::WinInfo { id: w.id, pid: w.pid, rect: w.rect, flags: w.flags, minimized: w.minimized as u32, ..Default::default() };
                    let t = w.title.as_bytes();
                    let n = t.len().min(63);
                    i.title[..n].copy_from_slice(&t[..n]);
                    i
                })
                .collect();
            drop(g);
            let n = infos.len().min(a[1]);
            user::write_slice(a[0], &infos[..n])?;
            return Ok(n as isize);
        }
        sys::TIMER_SET => {
            let id = a[0] as u32;
            wm.timers.retain(|t| !(t.pid == p.pid && t.id == id));
            if a[1] > 0 {
                let iv = (a[1] as u64).max(1) * 1_000_000;
                wm.timers.push(Timer { pid: p.pid, id, interval: iv, next: crate::hal::now_ns() + iv });
            }
            Ok(0)
        }
        sys::WM_CONFIG => Ok(0),
        _ => Err(-err::ENOSYS),
    };
    drop(g);
    kick();
    r
}

fn event_wait(p: &alloc::sync::Arc<proc::Process>, out: usize, timeout: usize) -> Result<isize, isize> {
    let deadline = if timeout == usize::MAX { None } else { Some(crate::hal::now_ns() + timeout as u64 * 1_000_000) };
    let mut ev = None;
    p.event_wq.wait_until_timeout(deadline, || {
        ev = p.events.lock().pop_front();
        ev.is_some()
    });
    match ev {
        Some(e) => {
            user::write_val(out, &e)?;
            Ok(1)
        }
        None => Ok(0),
    }
}

// ---- window management ----------------------------------------------------------------

impl Wm {
    fn work_area(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h - TASKBAR_H)
    }

    fn get(&self, id: u32) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }
    fn get_mut(&mut self, id: u32) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.id == id)
    }
    fn get_owned(&self, id: u32, pid: u32) -> Result<&Window, isize> {
        self.get(id).filter(|w| w.pid == pid).ok_or(-err::EBADF)
    }
    fn get_owned_mut(&mut self, id: u32, pid: u32) -> Result<&mut Window, isize> {
        self.get_mut(id).filter(|w| w.pid == pid).ok_or(-err::EBADF)
    }

    fn add_damage(&mut self, r: Rect) {
        let r = r.intersect(&Rect::new(0, 0, self.w, self.h));
        if r.is_empty() {
            return;
        }
        // Merge with an overlapping rect if the union is not much bigger.
        for d in self.damage.iter_mut() {
            let u = d.union(&r);
            if (u.w as i64 * u.h as i64) <= (d.w as i64 * d.h as i64 + r.w as i64 * r.h as i64) * 5 / 4 {
                *d = u;
                return;
            }
        }
        self.damage.push(r);
        if self.damage.len() > 24 {
            let mut u = Rect::default();
            for d in self.damage.drain(..) {
                u = u.union(&d);
            }
            self.damage.push(u);
        }
    }

    pub fn damage_all(&mut self) {
        self.damage.clear();
        self.damage.push(Rect::new(0, 0, self.w, self.h));
    }

    fn damage_taskbar(&mut self) {
        self.add_damage(Rect::new(0, self.h - TASKBAR_H, self.w, TASKBAR_H));
    }

    fn apply_settings(&mut self) {
        self.theme = gfx::theme(crate::config::get(abi::config::THEME) as usize);
        self.lang = crate::config::get(abi::config::LANGUAGE) as u32;
        self.mouse_speed = crate::config::get(abi::config::MOUSE_SPEED).clamp(1, 10) as i32;
    }

    fn resize_screen(&mut self, w: i32, h: i32) {
        self.w = w;
        self.h = h;
        self.back = alloc::vec![0; (w * h) as usize];
        SCREEN_W.store(w as u32, Ordering::Relaxed);
        SCREEN_H.store(h as u32, Ordering::Relaxed);
        self.cx = self.cx.min(w - 1);
        self.cy = self.cy.min(h - 1);
        let wa = self.work_area();
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for id in ids {
            let (flags, pid) = {
                let win = self.get(id).unwrap();
                (win.flags, win.pid)
            };
            if flags & win::DESKTOP != 0 {
                let _ = self.resize_client(id, wa.w, wa.h);
            } else {
                let r = self.get(id).unwrap().rect;
                let nx = r.x.min(w - 60).max(0);
                let ny = r.y.min(h - TASKBAR_H - 20).max(0);
                self.get_mut(id).unwrap().rect = Rect::new(nx, ny, r.w, r.h);
            }
            let _ = pid;
        }
        self.damage_all();
    }

    fn setup_cursor(&mut self) {
        let img = draw::cursor_image();
        self.hw_cursor = self.display.set_cursor(&img, 32, 32, (0, 0));
        if self.hw_cursor {
            self.display.move_cursor(self.cx, self.cy);
        }
    }

    /// Allocate frames for a window buffer of `bytes` and map them in the kernel.
    fn alloc_buffer(bytes: usize) -> Option<(Vec<usize>, usize)> {
        let pages = bytes.div_ceil(PAGE_SIZE).max(1);
        let mut frames = Vec::with_capacity(pages);
        for _ in 0..pages {
            match frame::alloc_zeroed() {
                Some(f) => frames.push(f),
                None => {
                    for f in frames {
                        frame::free(f);
                    }
                    return None;
                }
            }
        }
        let kva = kvm::map_frames(&frames, flags::WRITE)?;
        Some((frames, kva))
    }

    fn create(&mut self, pid: u32, title: &str, wc: &WinCreate, p: Option<&alloc::sync::Arc<proc::Process>>) -> Result<(u32, usize, i32, usize), isize> {
        let wa = self.work_area();
        let mut flags = wc.flags;
        let (cw, ch) = if flags & win::DESKTOP != 0 {
            if self.windows.iter().any(|w| w.flags & win::DESKTOP != 0) {
                flags &= !win::DESKTOP;
                (wc.w as i32, wc.h as i32)
            } else {
                (wa.w, wa.h)
            }
        } else {
            (wc.w.clamp(1, 4096) as i32, wc.h.clamp(1, 4096) as i32)
        };
        let resizable = flags & win::RESIZABLE != 0;
        let (stride, rows) = if resizable { (cw.max(self.w), ch.max(self.h)) } else { (cw, ch) };
        let bytes = (stride * rows) as usize * 4;
        let (frames, kva) = Self::alloc_buffer(bytes).ok_or(-err::ENOMEM)?;
        let user_va = match p {
            Some(p) => match p.aspace.lock().map_shared(&frames, flags::WRITE) {
                Ok(v) => v,
                Err(_) => {
                    kvm::unmap_frames(kva, frames.len());
                    for f in frames {
                        frame::free(f);
                    }
                    return Err(-err::ENOMEM);
                }
            },
            None => 0,
        };
        let framed = flags & (win::BORDERLESS | win::DESKTOP) == 0;
        let (ow, oh) = if framed { (cw + 2 * BORDER, ch + 2 * BORDER + TITLE_H) } else { (cw, ch) };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (x, y) = if flags & win::DESKTOP != 0 {
            (0, 0)
        } else if flags & win::CENTER != 0 || (wc.x < 0 && wc.y < 0) {
            // cascade from the centre
            let n = self.windows.iter().filter(|w| w.framed()).count() as i32 % 8;
            (((wa.w - ow) / 2 + n * 24 - 84).max(0), ((wa.h - oh) / 2 + n * 24 - 84).max(0))
        } else {
            (wc.x, wc.y)
        };
        let w = Window {
            id,
            pid,
            title: String::from(title),
            rect: Rect::new(x, y, ow, oh),
            flags,
            cw,
            ch,
            stride,
            frames,
            kva,
            minimized: false,
            maximized: None,
            user_va,
            msgbox: None,
        };
        let cap = w.frames.len() * PAGE_SIZE;
        // Fill with the window colour so the first frame is not black.
        let fill = if flags & win::DESKTOP != 0 { self.theme.desktop } else { self.theme.face };
        w.pixels_mut().fill(fill);
        let r = w.rect;
        self.windows.push(w);
        self.sort_layers();
        self.add_damage(r);
        if flags & (win::NO_FOCUS | win::DESKTOP) == 0 {
            self.set_focus(Some(id));
        }
        self.damage_taskbar();
        Ok((id, user_va, stride, cap))
    }

    fn sort_layers(&mut self) {
        self.windows.sort_by_key(|w| w.layer());
    }

    fn destroy(&mut self, id: u32) {
        let Some(i) = self.windows.iter().position(|w| w.id == id) else { return };
        let w = self.windows.remove(i);
        if w.user_va != 0 {
            if let Some(p) = proc::get(w.pid) {
                let _ = p.aspace.lock().unmap(w.user_va, w.frames.len() * PAGE_SIZE);
            }
        }
        kvm::unmap_frames(w.kva, w.frames.len());
        for &f in &w.frames {
            frame::free(f);
        }
        self.add_damage(w.rect);
        if self.capture == Some(id) {
            self.capture = None;
        }
        if self.drag.is_some_and(|d| d.id == id) {
            self.drag = None;
        }
        if self.focus == Some(id) {
            self.focus = None;
            let next = self.windows.iter().rev().find(|w| !w.minimized && w.flags & (win::DESKTOP | win::NO_FOCUS) == 0).map(|w| w.id);
            self.set_focus(next);
        }
        self.damage_taskbar();
    }

    fn send(&self, id: u32, mut e: Event) {
        let Some(w) = self.get(id) else { return };
        e.window = id;
        if w.pid == 0 {
            return;
        }
        if let Some(p) = proc::get(w.pid) {
            p.push_event(e);
        }
    }

    fn set_focus(&mut self, id: Option<u32>) {
        if self.focus == id {
            return;
        }
        if let Some(old) = self.focus {
            self.send(old, Event { kind: ev::BLUR, ..Default::default() });
            if let Some(w) = self.get(old) {
                let r = w.rect;
                self.add_damage(r);
            }
            // Popups close when they lose focus.
            if let Some(w) = self.get(old) {
                if w.flags & win::POPUP != 0 {
                    self.send(old, Event { kind: ev::CLOSE, ..Default::default() });
                }
            }
        }
        self.focus = id;
        if let Some(new) = id {
            self.send(new, Event { kind: ev::FOCUS, ..Default::default() });
            let (r, pid) = {
                let w = self.get(new).unwrap();
                (w.rect, w.pid)
            };
            self.add_damage(r);
            sched::FOCUS_PID.store(pid, Ordering::Relaxed);
        }
        self.damage_taskbar();
    }

    fn raise(&mut self, id: u32) {
        if let Some(i) = self.windows.iter().position(|w| w.id == id) {
            let w = self.windows.remove(i);
            let r = w.rect;
            self.windows.push(w);
            self.sort_layers();
            self.add_damage(r);
        }
    }

    fn activate(&mut self, id: u32) {
        if let Some(w) = self.get_mut(id) {
            if w.minimized {
                w.minimized = false;
                let r = w.rect;
                self.add_damage(r);
                self.send(id, Event { kind: ev::MINIMIZE, x: 0, ..Default::default() });
            }
        }
        self.raise(id);
        self.set_focus(Some(id));
    }

    fn minimize(&mut self, id: u32) {
        if let Some(w) = self.get_mut(id) {
            w.minimized = true;
            let r = w.rect;
            self.add_damage(r);
            self.send(id, Event { kind: ev::MINIMIZE, x: 1, ..Default::default() });
        }
        if self.focus == Some(id) {
            let next = self.windows.iter().rev().find(|w| !w.minimized && w.id != id && w.flags & (win::DESKTOP | win::NO_FOCUS) == 0).map(|w| w.id);
            self.set_focus(next);
        }
        self.damage_taskbar();
    }

    fn move_window(&mut self, id: u32, x: i32, y: i32) {
        let (w, h) = (self.w, self.h);
        if let Some(win) = self.get_mut(id) {
            let old = win.rect;
            let ny = y.clamp(-(win.rect.h - 20).max(0), h - TASKBAR_H - 8);
            let nx = x.clamp(-win.rect.w + 40, w - 40);
            win.rect.x = nx;
            win.rect.y = ny;
            let new = win.rect;
            self.add_damage(old);
            self.add_damage(new);
        }
    }

    fn resize_client(&mut self, id: u32, cw: i32, ch: i32) -> Result<(), isize> {
        let win = self.get_mut(id).ok_or(-err::EBADF)?;
        let cap_px = win.frames.len() * PAGE_SIZE / 4;
        let cw = cw.clamp(32, win.stride);
        let ch = ch.clamp(16, 4096);
        if (win.stride * ch) as usize > cap_px {
            return Err(-err::ENOMEM);
        }
        let old = win.rect;
        win.cw = cw;
        win.ch = ch;
        if win.framed() {
            win.rect.w = cw + 2 * BORDER;
            win.rect.h = ch + 2 * BORDER + TITLE_H;
        } else {
            win.rect.w = cw;
            win.rect.h = ch;
        }
        let new = win.rect;
        self.add_damage(old);
        self.add_damage(new);
        self.send(id, Event { kind: ev::RESIZE, x: cw, y: ch, ..Default::default() });
        Ok(())
    }

    fn toggle_maximize(&mut self, id: u32) {
        let wa = self.work_area();
        let Some(w) = self.get(id) else { return };
        if w.flags & win::RESIZABLE == 0 {
            return;
        }
        let (restore, cur) = (w.maximized, w.rect);
        match restore {
            Some(r) => {
                let _ = self.resize_client(id, r.w - 2 * BORDER, r.h - 2 * BORDER - TITLE_H);
                let w = self.get_mut(id).unwrap();
                w.maximized = None;
                self.move_window(id, r.x, r.y);
            }
            None => {
                self.get_mut(id).unwrap().maximized = Some(cur);
                let _ = self.resize_client(id, wa.w - 2 * BORDER, wa.h - 2 * BORDER - TITLE_H);
                self.move_window(id, 0, 0);
            }
        }
    }

    /// Kernel-owned message box (used for crash reports).
    fn message_box(&mut self, title: &str, msg: &str) {
        let lines = msg.lines().count().max(1) as i32;
        let lh = self.fonts.line_height(12.0);
        let tw = msg.lines().map(|l| self.fonts.measure(l, 12.0, text::Style::Regular)).max().unwrap_or(100);
        let cw = (tw + 90).clamp(260, 600);
        let ch = lines * lh + 70;
        let wc = WinCreate { x: -1, y: -1, w: cw as u32, h: ch as u32, flags: win::CENTER | win::DIALOG | win::TOPMOST, ..Default::default() };
        if let Ok((id, _, _, _)) = self.create(0, title, &wc, None) {
            if let Some(w) = self.get_mut(id) {
                w.msgbox = Some(String::from(msg));
            }
            self.render_msgbox(id, false);
        }
    }

    fn msgbox_button(w: &Window) -> Rect {
        Rect::new((w.cw - 80) / 2, w.ch - 36, 80, 26)
    }

    fn render_msgbox(&mut self, id: u32, pressed: bool) {
        let theme = self.theme;
        let Some(w) = self.get(id) else { return };
        let Some(msg) = w.msgbox.clone() else { return };
        let (cw, ch, stride) = (w.cw, w.ch, w.stride);
        let btn = Self::msgbox_button(w);
        let (kva, len) = (w.kva, w.frames.len() * PAGE_SIZE / 4);
        let buf = unsafe { core::slice::from_raw_parts_mut(kva as *mut u32, len) };
        let mut c = gfx::Canvas::new(buf, cw, ch, stride);
        c.clear(theme.face);
        draw::error_icon(&mut c, 18, 16);
        let lh = self.fonts.line_height(12.0);
        for (i, l) in msg.lines().enumerate() {
            self.fonts.draw(&mut c, 64, 16 + i as i32 * lh, l, 12.0, text::Style::Regular, theme.text);
        }
        draw::button(&mut c, &mut self.fonts, btn, "OK", pressed, true, &theme);
        let r = self.get(id).unwrap().client();
        self.add_damage(r);
    }

    // ---- input ----------------------------------------------------------------------

    fn window_at(&self, x: i32, y: i32) -> Option<u32> {
        self.windows.iter().rev().find(|w| !w.minimized && w.rect.contains(x, y)).map(|w| w.id)
    }

    fn taskbar_rect(&self) -> Rect {
        Rect::new(0, self.h - TASKBAR_H, self.w, TASKBAR_H)
    }

    fn handle_input(&mut self, e: InputEvent) {
        match e {
            InputEvent::MouseRel { dx, dy, wheel } => {
                let s = self.mouse_speed;
                // speed 5 = 1:1, with acceleration for fast movements
                let f = |d: i32| if d.abs() > 6 { d * (s + 3) / 6 } else { d * (s + 5) / 10 };
                self.move_cursor(self.cx + f(dx), self.cy + f(dy));
                if wheel != 0 {
                    self.wheel(wheel);
                }
            }
            InputEvent::MouseAbs { x, y, wheel } => {
                let nx = (x as i64 * (self.w - 1) as i64 / 32767) as i32;
                let ny = (y as i64 * (self.h - 1) as i64 / 32767) as i32;
                self.move_cursor(nx, ny);
                if wheel != 0 {
                    self.wheel(wheel);
                }
            }
            InputEvent::Buttons { buttons } => {
                let changed = buttons ^ self.buttons;
                self.buttons = buttons;
                for bit in [abi::button::LEFT, abi::button::RIGHT, abi::button::MIDDLE] {
                    if changed & bit != 0 {
                        if buttons & bit != 0 { self.mouse_down(bit) } else { self.mouse_up(bit) }
                    }
                }
            }
            InputEvent::Key { code, pressed, mods: m, ch } => self.key(code, pressed, m, ch),
        }
    }

    fn cursor_rect(&self) -> Rect {
        Rect::new(self.cx, self.cy, 12, 20)
    }

    fn move_cursor(&mut self, x: i32, y: i32) {
        let x = x.clamp(0, self.w - 1);
        let y = y.clamp(0, self.h - 1);
        if (x, y) == (self.cx, self.cy) {
            return;
        }
        if !self.hw_cursor {
            let old = self.cursor_rect();
            self.add_damage(old);
        }
        self.cx = x;
        self.cy = y;
        if self.hw_cursor {
            self.display.move_cursor(x, y);
        } else {
            let new = self.cursor_rect();
            self.add_damage(new);
        }
        if let Some(d) = self.drag {
            match d.kind {
                DragKind::Move => self.move_window(d.id, x - d.ox, y - d.oy),
                DragKind::Resize => {
                    let nw = (d.start.w + (x - d.ox)).max(120);
                    let nh = (d.start.h + (y - d.oy)).max(80);
                    if let Some(w) = self.get(d.id) {
                        let (cw, ch) = (nw - 2 * BORDER, nh - 2 * BORDER - TITLE_H);
                        if (cw, ch) != (w.cw, w.ch) {
                            let _ = self.resize_client(d.id, cw, ch);
                        }
                    }
                }
            }
            return;
        }
        let target = self.capture.or_else(|| self.window_at(x, y));
        if self.hover != target {
            if let Some(h) = self.hover {
                self.send(h, Event { kind: ev::MOUSE_LEAVE, ..Default::default() });
            }
            self.hover = target;
        }
        if let Some(id) = target {
            let c = self.get(id).unwrap().client();
            if c.contains(x, y) || self.capture == Some(id) {
                self.send(id, Event { kind: ev::MOUSE_MOVE, x: x - c.x, y: y - c.y, code: self.buttons, mods: input::modifiers(), ..Default::default() });
            }
        }
    }

    fn wheel(&mut self, d: i32) {
        let target = self.focus.filter(|&f| self.get(f).is_some_and(|w| w.rect.contains(self.cx, self.cy))).or_else(|| self.window_at(self.cx, self.cy));
        if let Some(id) = target {
            let c = self.get(id).unwrap().client();
            self.send(id, Event { kind: ev::WHEEL, x: self.cx - c.x, y: self.cy - c.y, code: d as u32, ..Default::default() });
        }
    }

    fn close_popups_except(&mut self, keep: Option<u32>) {
        let popups: Vec<u32> = self.windows.iter().filter(|w| w.flags & win::POPUP != 0 && Some(w.id) != keep && !w.minimized).map(|w| w.id).collect();
        for p in popups {
            self.send(p, Event { kind: ev::CLOSE, ..Default::default() });
            self.minimize(p);
        }
    }

    fn mouse_down(&mut self, bit: u32) {
        let (x, y) = (self.cx, self.cy);
        // Taskbar (unless a popup covers the point)
        let over = self.window_at(x, y);
        let popup_hit = over.is_some_and(|id| self.get(id).is_some_and(|w| w.flags & win::POPUP != 0 || w.layer() == 2));
        if self.taskbar_rect().contains(x, y) && !popup_hit {
            self.close_popups_except(None);
            if bit == abi::button::LEFT {
                self.taskbar_click(x, y);
            }
            return;
        }
        let Some(id) = over else {
            self.close_popups_except(None);
            return;
        };
        self.close_popups_except(Some(id));
        let (rect, client, flags, framed, is_msgbox) = {
            let w = self.get(id).unwrap();
            (w.rect, w.client(), w.flags, w.framed(), w.msgbox.is_some())
        };
        if flags & win::DESKTOP == 0 && flags & win::NO_FOCUS == 0 {
            self.raise(id);
            self.set_focus(Some(id));
        } else if flags & win::DESKTOP != 0 {
            self.set_focus(Some(id));
        }
        if is_msgbox {
            let w = self.get(id).unwrap();
            let b = Self::msgbox_button(w).offset(client.x, client.y);
            if b.contains(x, y) {
                self.render_msgbox(id, true);
                self.capture = Some(id);
            } else if framed && draw::close_button(rect).contains(x, y) {
                self.destroy(id);
            } else if framed && y < client.y {
                self.drag = Some(Drag { id, kind: DragKind::Move, ox: x - rect.x, oy: y - rect.y, start: rect });
            }
            return;
        }
        if framed && !client.contains(x, y) {
            if bit != abi::button::LEFT {
                return;
            }
            // Frame hit testing
            if draw::close_button(rect).contains(x, y) {
                self.send(id, Event { kind: ev::CLOSE, ..Default::default() });
                return;
            }
            if flags & win::DIALOG == 0 && draw::min_button(rect, flags).contains(x, y) {
                self.minimize(id);
                return;
            }
            if flags & win::RESIZABLE != 0 && draw::max_button(rect).contains(x, y) {
                self.toggle_maximize(id);
                return;
            }
            let resize_zone = flags & win::RESIZABLE != 0 && x >= rect.right() - 12 && y >= rect.bottom() - 12;
            if resize_zone {
                self.drag = Some(Drag { id, kind: DragKind::Resize, ox: x, oy: y, start: rect });
                return;
            }
            if y < client.y {
                // double click on title maximizes
                let now = crate::hal::now_ns();
                if now - self.last_click.0 < DOUBLE_CLICK_NS && self.last_click.3 == id && (x - self.last_click.1).abs() < 4 {
                    self.toggle_maximize(id);
                    self.last_click = (0, 0, 0, 0);
                    return;
                }
                self.last_click = (now, x, y, id);
                self.drag = Some(Drag { id, kind: DragKind::Move, ox: x - rect.x, oy: y - rect.y, start: rect });
            }
            return;
        }
        self.capture = Some(id);
        self.send(id, Event { kind: ev::MOUSE_DOWN, x: x - client.x, y: y - client.y, code: bit, mods: input::modifiers(), ..Default::default() });
    }

    fn mouse_up(&mut self, bit: u32) {
        let (x, y) = (self.cx, self.cy);
        if let Some(d) = self.drag.take() {
            if d.kind == DragKind::Resize {
                if let Some(w) = self.get(d.id) {
                    let (cw, ch) = (w.cw, w.ch);
                    self.send(d.id, Event { kind: ev::RESIZE, x: cw, y: ch, ..Default::default() });
                }
            }
            return;
        }
        if self.start_pressed {
            self.start_pressed = false;
            self.damage_taskbar();
        }
        if let Some(tb) = self.taskbar_pressed.take() {
            let _ = tb;
            self.damage_taskbar();
        }
        if let Some(id) = self.capture {
            if self.buttons == 0 {
                self.capture = None;
            }
            let Some(w) = self.get(id) else { return };
            let c = w.client();
            if w.msgbox.is_some() {
                let b = Self::msgbox_button(w).offset(c.x, c.y);
                if b.contains(x, y) {
                    self.destroy(id);
                } else {
                    self.render_msgbox(id, false);
                }
                return;
            }
            self.send(id, Event { kind: ev::MOUSE_UP, x: x - c.x, y: y - c.y, code: bit, mods: input::modifiers(), ..Default::default() });
        }
    }

    fn taskbar_windows(&self) -> Vec<(u32, Rect)> {
        let ids: Vec<u32> = {
            let mut v: Vec<&Window> = self.windows.iter().filter(|w| w.on_taskbar()).collect();
            v.sort_by_key(|w| w.id);
            v.iter().map(|w| w.id).collect()
        };
        draw::taskbar_layout(self.w, self.h, ids.len()).into_iter().zip(ids).map(|(r, id)| (id, r)).collect()
    }

    fn taskbar_click(&mut self, x: i32, y: i32) {
        if draw::start_button(self.h).contains(x, y) {
            self.start_pressed = true;
            self.damage_taskbar();
            if let Some(d) = self.windows.iter().find(|w| w.flags & win::DESKTOP != 0) {
                let (id, pid) = (d.id, d.pid);
                if let Some(p) = proc::get(pid) {
                    p.push_event(Event { kind: ev::START_MENU, window: id, x: 2, y: self.h - TASKBAR_H, ..Default::default() });
                }
            }
            return;
        }
        if draw::lang_rect(self.w, self.h).contains(x, y) {
            input::set_layout(input::LAYOUT.load(Ordering::Relaxed) ^ 1);
            self.damage_taskbar();
            return;
        }
        for (id, r) in self.taskbar_windows() {
            if r.contains(x, y) {
                self.taskbar_pressed = Some(id);
                let minimized = self.get(id).is_some_and(|w| w.minimized);
                if self.focus == Some(id) && !minimized {
                    self.minimize(id);
                } else {
                    self.activate(id);
                }
                return;
            }
        }
    }

    fn key(&mut self, code: u32, pressed: bool, m: u16, ch: u32) {
        if pressed {
            // Global shortcuts
            if code == key::PRINTSCREEN {
                let _ = proc::spawn("/sys/apps/shot", &[], 0);
                return;
            }
            if code == key::f(4) && m & mods::ALT != 0 {
                if let Some(f) = self.focus {
                    if self.get(f).is_some_and(|w| w.msgbox.is_some()) {
                        self.destroy(f);
                    } else {
                        self.send(f, Event { kind: ev::CLOSE, ..Default::default() });
                    }
                }
                return;
            }
            if code == key::TAB && m & mods::ALT != 0 {
                let list: Vec<u32> = self.windows.iter().filter(|w| w.on_taskbar()).map(|w| w.id).collect();
                if !list.is_empty() {
                    // The bottom-most normal window becomes the top one.
                    self.activate(list[0]);
                }
                return;
            }
            if (code == key::LGUI || code == key::RGUI) || (code == key::ESCAPE && m & mods::CTRL != 0) {
                if let Some(d) = self.windows.iter().find(|w| w.flags & win::DESKTOP != 0) {
                    if let Some(p) = proc::get(d.pid) {
                        p.push_event(Event { kind: ev::START_MENU, window: d.id, x: 2, y: self.h - TASKBAR_H, ..Default::default() });
                    }
                }
                return;
            }
            if code == key::DELETE && m & mods::CTRL != 0 && m & mods::ALT != 0 {
                let _ = proc::spawn("/sys/apps/taskmgr", &[], 0);
                return;
            }
        }
        let Some(f) = self.focus else { return };
        if let Some(w) = self.get(f) {
            if w.msgbox.is_some() {
                if pressed && (code == key::ENTER || code == key::ESCAPE || code == key::SPACE) {
                    self.destroy(f);
                }
                return;
            }
        }
        let kind = if pressed { ev::KEY_DOWN } else { ev::KEY_UP };
        self.send(f, Event { kind, code, ch, mods: m, ..Default::default() });
    }

    fn run_timers(&mut self, now: u64) {
        let mut fire = Vec::new();
        for t in self.timers.iter_mut() {
            if now >= t.next {
                fire.push((t.pid, t.id));
                t.next = now.max(t.next + t.interval);
                if t.next <= now {
                    t.next = now + t.interval;
                }
            }
        }
        for (pid, id) in fire {
            if let Some(p) = proc::get(pid) {
                // Do not pile up timer events if the app is slow.
                let has = p.events.lock().iter().any(|e| e.kind == ev::TIMER && e.code == id);
                if !has {
                    p.push_event(Event { kind: ev::TIMER, code: id, ..Default::default() });
                }
            }
        }
    }

    fn update_clock(&mut self) {
        let t = crate::time::local_time();
        let (h, m, _) = crate::time::hms(t);
        let s = alloc::format!("{:02}:{:02}", h, m);
        if s != self.clock {
            self.clock = s;
            self.damage_taskbar();
        }
        // Keyboard layout indicator
        static LAST_LAYOUT: AtomicU32 = AtomicU32::new(0);
        let l = input::LAYOUT.load(Ordering::Relaxed);
        if LAST_LAYOUT.swap(l, Ordering::Relaxed) != l {
            self.damage_taskbar();
        }
    }

    // ---- composition ------------------------------------------------------------------

    fn compose(&mut self) {
        let damage = core::mem::take(&mut self.damage);
        let (w, h) = (self.w, self.h);
        let theme = self.theme;
        for r in &damage {
            let mut back = core::mem::take(&mut self.back);
            {
                let mut c = gfx::Canvas::new(&mut back, w, h, w);
                c.set_clip(*r);
                // background if no desktop window covers it
                c.fill_rect(*r, theme.desktop);
                for win in self.windows.iter() {
                    if win.minimized || win.rect.intersect(r).is_empty() {
                        continue;
                    }
                    let focused = self.focus == Some(win.id);
                    if win.framed() {
                        draw::frame(&mut c, &mut self.fonts, win, focused, &theme);
                    }
                    let cl = win.client();
                    let vis = cl.intersect(r);
                    if !vis.is_empty() {
                        let px = win.pixels();
                        for y in vis.y..vis.bottom() {
                            let sy = y - cl.y;
                            let so = (sy * win.stride + (vis.x - cl.x)) as usize;
                            let d = (y * w + vis.x) as usize;
                            c.buf[d..d + vis.w as usize].copy_from_slice(&px[so..so + vis.w as usize]);
                        }
                    }
                }
                // Taskbar above normal windows, below popups.
                let tb = Rect::new(0, h - TASKBAR_H, w, TASKBAR_H);
                if !tb.intersect(r).is_empty() {
                    let buttons: Vec<(Rect, String, bool)> = self
                        .taskbar_windows()
                        .into_iter()
                        .map(|(id, br)| {
                            let wn = self.get(id).unwrap();
                            (br, wn.title.clone(), self.focus == Some(id) && !wn.minimized)
                        })
                        .collect();
                    let lang = input::LAYOUT.load(Ordering::Relaxed);
                    draw::taskbar(&mut c, &mut self.fonts, &theme, w, h, self.start_pressed, &buttons, &self.clock, lang, self.lang);
                    // Re-draw popups that overlap the taskbar.
                    for win in self.windows.iter().filter(|x| x.layer() == 2 && !x.minimized && !x.rect.intersect(&tb).is_empty()) {
                        let focused = self.focus == Some(win.id);
                        if win.framed() {
                            draw::frame(&mut c, &mut self.fonts, win, focused, &theme);
                        }
                        let cl = win.client();
                        c.blit(win.pixels(), cl.w, cl.h, win.stride, cl.x, cl.y);
                    }
                }
                if !self.hw_cursor && !self.cursor_rect().intersect(r).is_empty() {
                    draw::cursor(&mut c, self.cx, self.cy);
                }
            }
            self.back = back;
            self.display.present(&self.back, w as usize, *r);
        }
        self.display.flush();
        self.frames += 1;
    }
}

pub fn frames() -> u64 {
    WM.lock().as_ref().map(|w| w.frames).unwrap_or(0)
}
