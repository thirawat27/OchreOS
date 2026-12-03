//! Window server (in the kernel).
//!
//! Applications draw into a 64-bit-per-pixel buffer shared with the kernel
//! and call `win_present` with the damaged rectangle. The compositor redraws
//! only damaged regions into a 64-bit back buffer — wallpaper, soft shadows,
//! frosted-glass surfaces, rounded window frames, the floating dock and the
//! cursor — and converts them to the screen format with dithering, at up to
//! 60 frames per second.

mod anim;
mod bootscreen;
pub mod display;
mod draw;
mod lock;
mod notify;
mod switcher;
mod sysmenu;
mod wallpaper;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::input::{self, InputEvent};
use crate::mm::paging::flags;
use crate::mm::{PAGE_SIZE, frame, kvm, user};
use crate::proc;
use crate::sched::{self, Mutex, WaitQueue};
use abi::win::{BORDER, RADIUS, TASKBAR_H, TITLE_H};
use abi::{Event, Rect, WinCreate, err, ev, key, mods, win};
use display::Display;
use gfx::pointer::Edge;
use gfx::{Px, color};

static WQ: WaitQueue = WaitQueue::new();
static PENDING: AtomicBool = AtomicBool::new(false);
static PANICKED: AtomicBool = AtomicBool::new(false);
static WM: Mutex<Option<Wm>> = Mutex::new(None);
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static SCREEN_W: AtomicU32 = AtomicU32::new(0);
static SCREEN_H: AtomicU32 = AtomicU32::new(0);
/// Linear framebuffer for the panic console: (address, stride in pixels, width, height).
static PANIC_FB: crate::sync::SpinLock<Option<(usize, usize, usize, usize)>> = crate::sync::SpinLock::new(None);

const FRAME_NS: u64 = 16_666_666;
const DOUBLE_CLICK_NS: u64 = 400_000_000;
/// Margin around windows reserved for the drop shadow.
const SHADOW: i32 = 24;

/// Largest window corner radius (bounds the corner anti-aliasing buffer).
const MAX_RADIUS: usize = 24;

/// Space above the dock used by magnified icons and tooltips.
const DOCK_EXTRA: i32 = 84;

/// Applications pinned to the dock.
const PINNED: [&str; 6] = ["files", "terminal", "notepad", "browser", "calc", "settings"];

pub struct Window {
    pub id: u32,
    pub pid: u32,
    pub app: String,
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
    msgbox: Option<String>,
    /// The app has presented at least one frame.
    presented: bool,
    /// Pointer shape over the client area (`WIN_SET_CURSOR`).
    cursor: u32,
    /// This is the window menu of that window (title-bar right click).
    sysmenu: Option<u32>,
}

impl Window {
    fn framed(&self) -> bool {
        self.flags & (win::BORDERLESS | win::DESKTOP) == 0
    }
    pub fn client(&self) -> Rect {
        if self.framed() {
            Rect::new(self.rect.x + BORDER, self.rect.y + TITLE_H, self.cw, self.ch)
        } else {
            Rect::new(self.rect.x, self.rect.y, self.cw, self.ch)
        }
    }
    fn pixels(&self) -> &[Px] {
        unsafe { core::slice::from_raw_parts(self.kva as *const Px, self.frames.len() * PAGE_SIZE / 8) }
    }
    #[allow(clippy::mut_from_ref)]
    fn pixels_mut(&self) -> &mut [Px] {
        unsafe { core::slice::from_raw_parts_mut(self.kva as *mut Px, self.frames.len() * PAGE_SIZE / 8) }
    }
    fn on_dock(&self) -> bool {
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
    fn has_shadow(&self) -> bool {
        (self.framed() && self.maximized.is_none()) || (self.flags & win::GLASS != 0 && !self.framed() && self.flags & win::DESKTOP == 0)
    }
    fn radius(&self) -> i32 {
        if self.maximized.is_some() {
            0
        } else if self.framed() {
            RADIUS
        } else if self.flags & win::GLASS != 0 {
            20
        } else {
            0
        }
    }
    /// Whether this window, as drawn, hides everything below it inside `r`:
    /// a framed window without glass is opaque except for its rounded
    /// corners (frame, title bar and client are all drawn opaque).
    fn hides(&self, r: &Rect) -> bool {
        if self.minimized || !self.framed() || self.flags & win::GLASS != 0 || !self.presented {
            return false;
        }
        let (w, rad) = (self.rect, self.radius());
        let inside = |o: Rect| r.x >= o.x && r.y >= o.y && r.right() <= o.right() && r.bottom() <= o.bottom();
        inside(Rect::new(w.x, w.y + rad, w.w, w.h - 2 * rad)) || inside(Rect::new(w.x + rad, w.y, w.w - 2 * rad, w.h))
    }

    /// Area affected by drawing this window (shadow included).
    fn paint_rect(&self) -> Rect {
        if self.has_shadow() {
            Rect::new(self.rect.x - SHADOW, self.rect.y - SHADOW, self.rect.w + 2 * SHADOW, self.rect.h + 2 * SHADOW + 8)
        } else {
            self.rect
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragKind {
    Move,
    /// Resizing by the sides in the edge.
    Resize(Edge),
}

/// A dragged window gliding towards where the pointer puts it: each frame
/// it covers part of the remaining distance (time constant `GLIDE_NS`), so
/// it moves smoothly even when frames are slow, and settles after release.
struct Glide {
    id: u32,
    x: f32,
    y: f32,
    tx: i32,
    ty: i32,
    last: u64,
}

const GLIDE_NS: f32 = 45_000_000.0;

/// Draw the hardware cursor of the display (virtio-gpu) instead of painting
/// the cursor into the picture: boot option `hwcursor`. Off by default,
/// because whether the host shows a guest's hardware cursor depends on the
/// emulator's display (with some it is never shown) and screenshots never
/// contain it.
pub static HW_CURSOR: AtomicBool = AtomicBool::new(false);

pub fn configure(cmdline: &str) {
    HW_CURSOR.store(cmdline.split_whitespace().any(|w| w == "hwcursor"), Ordering::Relaxed);
}

#[derive(Clone, Copy)]
struct Drag {
    id: u32,
    kind: DragKind,
    ox: i32,
    oy: i32,
    start: Rect,
}

/// Smallest outer size a window is resized to by dragging its edges.
const MIN_W: i32 = 160;
const MIN_H: i32 = 100;
/// Largest window width or height an application can ask for.
const MAX_WINDOW_SIDE: u32 = 4096;
/// Timers one process can have at a time (TIMER_SET).
const MAX_TIMERS_PER_PROCESS: usize = 64;

struct Timer {
    pid: u32,
    id: u32,
    interval: u64,
    next: u64,
}

/// What the pointer is over (for hover effects).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hover {
    None,
    Caption(u32, u8),
    Dock(usize),
    Tray(u8),
    MsgButton(u32),
    /// A row (or none, `u8::MAX`) of a window menu.
    Menu(u32, u8),
}

/// A window drawn as a 3D card during an animation.
struct Card {
    px: Vec<Px>,
    w: i32,
    h: i32,
    quad: [(f32, f32); 4],
    opacity: u32,
    high: bool,
    rad: i32,
}

pub struct DockItem {
    pub app: String,
    pub running: bool,
    pub focused: bool,
    pub rect: Rect,
}

pub struct Wm {
    display: Box<dyn Display>,
    pub w: i32,
    pub h: i32,
    back: Vec<Px>,
    wallpaper: Vec<Px>,
    backdrop: Vec<Px>,
    pub windows: Vec<Window>,
    focus: Option<u32>,
    cx: i32,
    cy: i32,
    buttons: u32,
    capture: Option<u32>,
    hover_win: Option<u32>,
    hover: Hover,
    pressed: Hover,
    drag: Option<Drag>,
    glide: Option<Glide>,
    damage: Vec<Rect>,
    hw_cursor: bool,
    /// Pointer shape shown now ([`abi::cursor`]).
    shape: u32,
    theme: gfx::Theme,
    pub fonts: text::FontSet,
    lang: u32,
    clipboard: String,
    timers: Vec<Timer>,
    last_click: (u64, i32, i32, u32),
    clock: String,
    frames: u64,
    stats: abi::WmStats,
    last_frame: u64,
    mouse_speed: i32,
    wallpaper_kind: i64,
    dark: bool,
    /// Animations and transparency effects enabled (config EFFECTS).
    effects: bool,
    anims: Vec<anim::Anim>,
    /// Dock magnification amount 0..1 (eases towards `dock_mag_target`).
    dock_mag: f32,
    dock_mag_target: f32,
    /// Apps launched from the dock that have no window yet (bounce).
    launching: Vec<(String, u64)>,
    /// The Alt+Tab 3D switcher, while open.
    switcher: Option<switcher::Switcher>,
    /// Snap target shown while a window is dragged to a screen edge.
    snap: Option<Rect>,
    /// Boot splash (until the desktop is up) or the power-off screen.
    boot: Option<bootscreen::BootScreen>,
    /// Notifications and their toasts.
    notes: notify::Notes,
    /// The lock screen, while the screen is locked.
    lock: Option<lock::Lock>,
    /// The Windows key is down and no other key was pressed with it (the
    /// Start menu opens when it is released alone; Win+L locks instead).
    gui_alone: bool,
}

static FONT_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/NotoSans-Regular.ttf");
static FONT_BOLD: &[u8] = include_bytes!("../../../assets/fonts/NotoSans-Bold.ttf");
static FONT_THAI: &[u8] = include_bytes!("../../../assets/fonts/NotoSansThai-Regular.ttf");
static FONT_THAI_BOLD: &[u8] = include_bytes!("../../../assets/fonts/NotoSansThai-Bold.ttf");

/// The CJK font straight from the initrd (no copy, no file system call, so
/// it can be fetched while the window server's lock is held).
fn cjk_font() -> &'static [u8] {
    crate::splash::initrd_file("fonts/NotoSansCJK-Regular.otf").unwrap_or(&[])
}

// ---- icon images -----------------------------------------------------------------

#[allow(clippy::type_complexity)]
static ICON_CACHE: Mutex<Vec<(String, i32, Option<&'static gfx::icons::Bitmap>)>> = Mutex::new(Vec::new());

/// Loads /sys/icons/<name>-<size>.png on first use and keeps it decoded.
fn icon_loader(name: &str, size: i32) -> Option<&'static gfx::icons::Bitmap> {
    let mut cache = ICON_CACHE.lock();
    if let Some(e) = cache.iter().find(|e| e.1 == size && e.0 == name) {
        return e.2;
    }
    let bmp = crate::fs::read_file(&gfx::icons::path(name, size))
        .ok()
        .and_then(|d| image::decode(&d).ok())
        .map(|im| &*Box::leak(Box::new(gfx::icons::bitmap_from_argb8(im.width, im.height, &im.pixels))));
    cache.push((String::from(name), size, bmp));
    bmp
}

// ---- public kernel API ----------------------------------------------------------

pub fn init(display: Box<dyn Display>) {
    let (w, h) = display.size();
    if let Some((p, s)) = display.linear_fb() {
        *PANIC_FB.lock() = Some((p as usize, s, w as usize, h as usize));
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

/// Wake the window server (for its helper threads: lock screen checks).
pub(super) fn wake() {
    kick();
}

pub fn layout_changed() {
    kick();
}

pub fn screen_size() -> (u32, u32) {
    (SCREEN_W.load(Ordering::Relaxed), SCREEN_H.load(Ordering::Relaxed))
}

pub fn panic_takeover() {
    PANICKED.store(true, Ordering::SeqCst);
    if let Some((p, stride, w, h)) = unsafe { *PANIC_FB.get_unchecked() } {
        crate::console::set_fb(p as *mut u32, w, h, stride);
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
    wm.notes.process_exited(pid);
    wm.damage_dock();
    drop(g);
    kick();
}

pub fn notify_crash(pid: u32, name: &str, kind: i32) {
    crate::recovery::crash_report(pid, name, kind);
    let mut g = WM.lock();
    let Some(wm) = g.as_mut() else { return };
    let th = wm.lang == 1;
    let msg = if th {
        alloc::format!("\"{}\" หยุดทำงานและถูกปิดโดยระบบ\nระบบส่วนอื่นยังทำงานตามปกติ\n\nสาเหตุ: {}  (pid {})", name, fault_th(kind), pid)
    } else {
        alloc::format!(
            "\"{}\" stopped working and was closed.\nThe rest of the system is not affected.\n\nReason: {}  (pid {})",
            name,
            abi::fault::name(kind),
            pid
        )
    };
    let title = if th { "แอปหยุดทำงาน" } else { "App stopped working" };
    wm.message_box(title, &msg);
    if let Some(d) = wm.windows.iter().find(|w| w.flags & win::DESKTOP != 0)
        && let Some(p) = proc::get(d.pid)
    {
        p.push_event(Event { kind: ev::APP_CRASH, code: pid, x: kind, window: d.id, ..Default::default() });
    }
    drop(g);
    kick();
}

fn fault_th(k: i32) -> &'static str {
    match k {
        abi::fault::PAGE_FAULT => "เข้าถึงหน่วยความจำที่ไม่ได้รับอนุญาต",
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
        for p in proc::all() {
            p.push_event(Event { kind: ev::SETTINGS_CHANGED, code: key, ..Default::default() });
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
    if !(640..=2560).contains(&w) || !(480..=1600).contains(&h) || !wm.display.set_mode(w, h) {
        return Err(-err::ENOSYS);
    }
    wm.resize_screen(w as i32, h as i32);
    drop(g);
    kick();
    Ok(())
}

/// Volumes were mounted or removed: tell every application.
/// Fade in the splash with a status line before the machine powers off or
/// restarts (called by the SHUTDOWN / REBOOT system calls).
pub fn power_screen(reboot: bool) {
    let img = crate::fs::read_file("/sys/boot/splash.png").ok().and_then(|d| image::decode(&d).ok());
    {
        let mut g = WM.lock();
        let Some(wm) = g.as_mut() else { return };
        let Some(img) = img else { return };
        let text = match (wm.lang == 1, reboot) {
            (true, true) => "กำลังรีสตาร์ท…",
            (true, false) => "กำลังปิดเครื่อง…",
            (false, true) => "Restarting…",
            (false, false) => "Shutting down…",
        };
        let px = wallpaper::from_image(&img, wm.w, wm.h);
        wm.boot = Some(bootscreen::BootScreen::new(px, wm.w, wm.h, crate::hal::now_ns(), text, true));
        wm.damage_all();
    }
    kick();
    // Let the fade-in and a few spinner turns show.
    sched::sleep_ms(1200);
}

pub fn usb_changed() {
    for p in proc::all() {
        p.push_event(Event { kind: ev::APPS_CHANGED, code: 1, ..Default::default() });
    }
}

/// Block until the window server is running (or 10 s passed).
pub fn wait_ready() {
    for _ in 0..1000 {
        if WM.lock().is_some() {
            return;
        }
        sched::sleep_ms(10);
    }
}

// ---- the WM thread ------------------------------------------------------------------

fn wm_main(display: Box<dyn Display>) {
    let (w, h) = display.size();
    let t0 = crate::hal::now_ns();
    gfx::icons::set_loader(icon_loader);
    let fonts = text::FontSet::new(&text::FontData {
        regular: FONT_REGULAR,
        bold: FONT_BOLD,
        mono: &[],
        thai: FONT_THAI,
        thai_bold: FONT_THAI_BOLD,
        cjk: Some(cjk_font),
    });
    let mut wm = Wm {
        display,
        w: w as i32,
        h: h as i32,
        back: alloc::vec![0; (w * h) as usize],
        wallpaper: Vec::new(),
        backdrop: Vec::new(),
        windows: Vec::new(),
        focus: None,
        cx: w as i32 / 2,
        cy: h as i32 / 2,
        buttons: 0,
        capture: None,
        hover_win: None,
        hover: Hover::None,
        pressed: Hover::None,
        drag: None,
        glide: None,
        damage: Vec::new(),
        hw_cursor: false,
        shape: abi::cursor::ARROW,
        theme: gfx::theme(false, 0),
        fonts,
        lang: 0,
        clipboard: String::new(),
        timers: Vec::new(),
        last_click: (0, 0, 0, 0),
        clock: String::new(),
        frames: 0,
        stats: abi::WmStats::default(),
        last_frame: 0,
        mouse_speed: 5,
        wallpaper_kind: -1,
        dark: false,
        effects: true,
        anims: Vec::new(),
        dock_mag: 0.0,
        dock_mag_target: 0.0,
        launching: Vec::new(),
        switcher: None,
        snap: None,
        boot: None,
        notes: notify::Notes::default(),
        lock: None,
        gui_alone: false,
    };
    // Show the boot splash first (before the slower wallpaper load), so the
    // screen is never black while the window server starts.
    if let Some(img) = crate::splash::take_image() {
        let px = wallpaper::from_image(&img, wm.w, wm.h);
        wm.boot = Some(bootscreen::BootScreen::new(px, wm.w, wm.h, crate::hal::now_ns(), "Starting Ochre…", false));
        wm.wallpaper = alloc::vec![color::OPAQUE; (wm.w * wm.h) as usize];
        wm.backdrop = wm.wallpaper.clone();
        wm.damage_all();
        wm.compose();
    }
    wm.apply_settings();
    wm.setup_cursor();
    wm.damage_all();
    klog!("wm: {}x{} on {} (64-bit colour), ready in {} ms", w, h, wm.display.name(), (crate::hal::now_ns() - t0) / 1_000_000);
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
            wm.tick_lock_and_toasts(now);
            let animating = wm.is_animating();
            if (!wm.damage.is_empty() || animating) && now >= wm.last_frame + FRAME_NS {
                wm.tick_anims(now);
                wm.compose();
                wm.last_frame = now;
            }
            let next_frame = if wm.damage.is_empty() && !wm.is_animating() { u64::MAX } else { wm.last_frame + FRAME_NS };
            let next_timer = wm.timers.iter().map(|t| t.next).min().unwrap_or(u64::MAX);
            let next_toast = wm.notes.next_change(now).unwrap_or(u64::MAX);
            deadline = next_frame.min(next_timer).min(next_toast).min(now + 1_000_000_000);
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
            let n = text::floor_char(&s, s.len().min(a[1]));
            user::copy_to_user(a[0], &s.as_bytes()[..n])?;
            return Ok(n as isize);
        }
        sys::WM_STATS => {
            let st = WM.lock().as_ref().map(|w| w.stats).ok_or(-err::ENODEV)?;
            user::write_val(a[0], &st)?;
            return Ok(0);
        }
        sys::SCREEN_INFO => {
            let g = WM.lock();
            let wm = g.as_ref().ok_or(-err::ENODEV)?;
            let i = abi::ScreenInfo { width: wm.w as u32, height: wm.h as u32, cursor_x: wm.cx, cursor_y: wm.cy, flags: wm.hw_cursor as u32, refresh: 60 };
            drop(g);
            user::write_val(a[0], &i)?;
            return Ok(0);
        }
        sys::NOTIFY => {
            let (title, body, action) = notify_args(&a)?;
            let quiet = crate::config::get(abi::config::DND) == 1;
            let mut g = WM.lock();
            let wm = g.as_mut().ok_or(-err::ENODEV)?;
            let now = crate::hal::now_ns();
            let id = wm.notes.post(p.pid, p.cred(), &p.name, &title, &body, &action, now, quiet).map_err(|_| {
                klog!("wm: notify rate limited (pid {} {})", p.pid, p.name);
                -err::EAGAIN
            })?;
            klog!("wm: notify {}\"{}\" from {}", if quiet { "(quiet) " } else { "" }, title, p.name);
            wm.add_damage(notify::Notes::area(wm.w));
            wm.notify_desktop();
            drop(g);
            kick();
            return Ok(id as isize);
        }
        sys::NOTIFY_LIST => {
            let s = WM.lock().as_ref().map(|w| w.notes.text()).unwrap_or_default();
            let n = text::floor_char(&s, s.len().min(a[1]));
            user::copy_to_user(a[0], &s.as_bytes()[..n])?;
            return Ok(s.len() as isize);
        }
        sys::NOTIFY_CLEAR => {
            let mut g = WM.lock();
            let wm = g.as_mut().ok_or(-err::ENODEV)?;
            if wm.notes.clear(a[0] as u32) {
                wm.add_damage(notify::Notes::area(wm.w));
                wm.notify_desktop();
            }
            drop(g);
            kick();
            return Ok(0);
        }
        sys::LOCK_SCREEN => {
            let mut g = WM.lock();
            let wm = g.as_mut().ok_or(-err::ENODEV)?;
            wm.lock_screen();
            drop(g);
            kick();
            return Ok(0);
        }
        sys::SCREEN_CAPTURE => {
            let g = WM.lock();
            let wm = g.as_ref().ok_or(-err::ENODEV)?;
            let n = (wm.w * wm.h) as usize;
            if a[1] < n {
                return Err(-err::EINVAL);
            }
            let copy = wm.back.clone();
            drop(g);
            user::write_slice(a[0], &copy)?;
            return Ok(n as isize);
        }
        _ => {}
    }
    let mut g = WM.lock();
    let wm = g.as_mut().ok_or(-err::ENODEV)?;
    let r = match num {
        sys::WIN_CREATE => {
            let mut wc: WinCreate = user::read_val(a[0])?;
            let title = user::read_str(wc.title_ptr, wc.title_len.min(256)).unwrap_or_default();
            let (id, va, stride, cap) = wm.create(p.pid, &p.name, &title, &wc, Some(&p))?;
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
            let first = !w.presented;
            if let Some(w) = wm.get_mut(id) {
                w.presented = true;
            }
            let w = wm.get(id).unwrap();
            if first && w.flags & win::DESKTOP != 0 {
                klog!("wm: desktop is up");
            }
            if !w.minimized {
                let c = w.client();
                let d = Rect::new(c.x.saturating_add(r.x.max(0)), c.y.saturating_add(r.y.max(0)), r.w, r.h).intersect(&c);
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
            let r = Rect::new(w.rect.x, w.rect.y, w.rect.w, TITLE_H);
            wm.add_damage(r);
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
        sys::WIN_SET_CURSOR => {
            let shape = a[1] as u32;
            if shape >= abi::cursor::COUNT {
                return Err(-err::EINVAL);
            }
            wm.get_owned_mut(a[0] as u32, p.pid)?.cursor = shape;
            wm.update_shape();
            Ok(0)
        }
        sys::CLIP_SET => {
            let b = user::read_bytes(a[0], a[1].min(256 * 1024))?;
            wm.clipboard = String::from_utf8_lossy(&b).into_owned();
            Ok(0)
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
                if wm.timers.iter().filter(|t| t.pid == p.pid).count() >= MAX_TIMERS_PER_PROCESS {
                    return Err(-err::EAGAIN);
                }
                let iv = (a[1] as u64).saturating_mul(1_000_000);
                wm.timers.push(Timer { pid: p.pid, id, interval: iv, next: crate::hal::now_ns().saturating_add(iv) });
            }
            Ok(0)
        }
        sys::WM_CONFIG => {
            // op 1: activate window a[1]; op 2: minimize a[1]; op 3: reload wallpaper
            match a[0] {
                1 => wm.activate(a[1] as u32),
                2 => wm.minimize(a[1] as u32),
                3 => {
                    wm.wallpaper_kind = -1;
                    wm.apply_settings();
                    wm.damage_all();
                }
                _ => return Err(-err::EINVAL),
            }
            Ok(0)
        }
        _ => Err(-err::ENOSYS),
    };
    drop(g);
    kick();
    r
}

/// The strings of `NOTIFY`: (title, body, action), each within its limit
/// (`EINVAL` past it; the title must not be empty).
fn notify_args(a: &[usize; 6]) -> Result<(String, String, String), isize> {
    // Up to 4 bytes a character.
    if a[1] == 0 || a[1] > notify::MAX_TITLE * 4 || a[3] > notify::MAX_BODY * 4 || a[5] > notify::MAX_ACTION {
        return Err(-err::EINVAL);
    }
    let title = user::read_str(a[0], a[1])?;
    let body = if a[3] > 0 { user::read_str(a[2], a[3])? } else { String::new() };
    let action = if a[5] > 0 { user::read_str(a[4], a[5])? } else { String::new() };
    if title.chars().count() > notify::MAX_TITLE || body.chars().count() > notify::MAX_BODY {
        return Err(-err::EINVAL);
    }
    Ok((title, body, action))
}

fn event_wait(p: &alloc::sync::Arc<proc::Process>, out: usize, timeout: usize) -> Result<isize, isize> {
    let deadline = if timeout == usize::MAX { None } else { Some(crate::hal::now_ns().saturating_add((timeout as u64).saturating_mul(1_000_000))) };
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

    fn damage_window(&mut self, id: u32) {
        if let Some(w) = self.get(id) {
            let r = w.paint_rect();
            self.add_damage(r);
        }
    }

    pub fn damage_all(&mut self) {
        self.damage.clear();
        self.damage.push(Rect::new(0, 0, self.w, self.h));
    }

    fn damage_dock(&mut self) {
        self.add_damage(Rect::new(0, self.h - TASKBAR_H - DOCK_EXTRA, self.w, TASKBAR_H + DOCK_EXTRA));
    }

    fn apply_settings(&mut self) {
        let tv = crate::config::get(abi::config::THEME);
        self.theme = gfx::theme_from_config(tv);
        self.dark = tv & 1 != 0;
        self.lang = crate::config::get(abi::config::LANGUAGE) as u32;
        self.mouse_speed = crate::config::get(abi::config::MOUSE_SPEED).clamp(1, 10) as i32;
        self.effects = crate::config::get(abi::config::EFFECTS) != 0;
        let wk = crate::config::get(abi::config::WALLPAPER);
        if wk != self.wallpaper_kind || self.wallpaper.len() != (self.w * self.h) as usize {
            self.wallpaper_kind = wk;
            self.load_wallpaper(wk);
        }
    }

    fn load_wallpaper(&mut self, kind: i64) {
        let t0 = crate::hal::now_ns();
        let mut wp = None;
        // Built-in wallpapers and the user's picture are image files; the
        // procedural renderer is only a fallback when the files are missing.
        let files: Vec<String> = if kind >= 100 {
            alloc::vec![String::from("/home/wallpaper.png"), String::from("/home/wallpaper.bmp")]
        } else {
            wallpaper::file_for(kind).into_iter().collect()
        };
        for f in files {
            let Ok(data) = crate::fs::read_file(&f) else { continue };
            if let Ok((iw, ih, px)) = image::decode_png64(&data) {
                wp = Some(wallpaper::cover64(&px, iw as i32, ih as i32, self.w, self.h));
            } else if let Ok(img) = image::decode(&data) {
                wp = Some(wallpaper::from_image(&img, self.w, self.h));
            }
            if wp.is_some() {
                break;
            }
        }
        self.wallpaper = wp.unwrap_or_else(|| wallpaper::render(if kind >= 100 { 0 } else { kind }, self.w, self.h));
        self.backdrop = wallpaper::blurred(&self.wallpaper, self.w, self.h);
        klog!("wm: wallpaper {} ready in {} ms", kind, (crate::hal::now_ns() - t0) / 1_000_000);
    }

    fn resize_screen(&mut self, w: i32, h: i32) {
        // The panic console writes to the framebuffer, which may have moved.
        if let Some((p, s)) = self.display.linear_fb() {
            *PANIC_FB.lock() = Some((p as usize, s, w as usize, h as usize));
        }
        self.w = w;
        self.h = h;
        self.back = alloc::vec![0; (w * h) as usize];
        SCREEN_W.store(w as u32, Ordering::Relaxed);
        SCREEN_H.store(h as u32, Ordering::Relaxed);
        self.cx = self.cx.min(w - 1);
        self.cy = self.cy.min(h - 1);
        self.load_wallpaper(self.wallpaper_kind);
        let wa = self.work_area();
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for id in ids {
            let flags = self.get(id).unwrap().flags;
            if flags & win::DESKTOP != 0 {
                let _ = self.resize_client(id, wa.w, wa.h);
            } else {
                let r = self.get(id).unwrap().rect;
                let nx = r.x.min(w - 80).max(0);
                let ny = r.y.min(h - TASKBAR_H - 40).max(0);
                self.get_mut(id).unwrap().rect = Rect::new(nx, ny, r.w, r.h);
            }
        }
        self.damage_all();
    }

    fn setup_cursor(&mut self) {
        if !HW_CURSOR.load(Ordering::Relaxed) {
            self.hw_cursor = false;
            return;
        }
        let img = draw::cursor_image(self.shape);
        let hot = draw::cursor_hot(self.shape);
        self.hw_cursor = self.display.set_cursor(&img, (hot.0 as u32, hot.1 as u32));
        if self.hw_cursor {
            self.display.move_cursor(self.cx, self.cy);
        }
    }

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

    #[allow(clippy::type_complexity)]
    fn create(
        &mut self,
        pid: u32,
        app: &str,
        title: &str,
        wc: &WinCreate,
        p: Option<&alloc::sync::Arc<proc::Process>>,
    ) -> Result<(u32, usize, i32, usize), isize> {
        let wa = self.work_area();
        let mut flags = wc.flags;
        if flags & win::DESKTOP != 0 && self.windows.iter().any(|w| w.flags & win::DESKTOP != 0) {
            flags &= !win::DESKTOP; // there is only one desktop
        }
        let (cw, ch) = if flags & win::DESKTOP != 0 { (wa.w, wa.h) } else { (wc.w.clamp(1, MAX_WINDOW_SIDE) as i32, wc.h.clamp(1, MAX_WINDOW_SIDE) as i32) };
        let resizable = flags & win::RESIZABLE != 0;
        let (stride, rows) = if resizable { (cw.max(self.w), ch.max(self.h)) } else { (cw, ch) };
        let bytes = (stride * rows) as usize * 8;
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
        let (ow, oh) = if framed { (cw + 2 * BORDER, ch + TITLE_H + BORDER) } else { (cw, ch) };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (x, y) = if flags & win::DESKTOP != 0 {
            (0, 0)
        } else if flags & win::CENTER != 0 || (wc.x < 0 && wc.y < 0) {
            let n = self.windows.iter().filter(|w| w.framed()).count() as i32 % 8;
            (((wa.w - ow) / 2 + n * 28 - 98).max(8), ((wa.h - oh) / 2 + n * 28 - 98).max(8))
        } else {
            (wc.x, wc.y)
        };
        let w = Window {
            id,
            pid,
            app: String::from(app),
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
            presented: false,
            cursor: abi::cursor::ARROW,
            sysmenu: None,
        };
        let cap = w.frames.len() * PAGE_SIZE;
        let fill = if flags & (win::DESKTOP | win::GLASS) != 0 { 0 } else { self.theme.bg };
        w.pixels_mut().fill(fill);
        if self.effects && flags & win::DESKTOP == 0 && (framed || flags & win::GLASS != 0) {
            let popup = flags & win::POPUP != 0 || !framed;
            let r = w.rect;
            self.start_anim(id, anim::Kind::Open, anim::open_from(r, popup), anim::Xf::rest(r), anim::OPEN_NS, None, r.w, r.h);
        }
        self.launching.retain(|(a, _)| a != app);
        self.windows.push(w);
        self.sort_layers();
        self.damage_window(id);
        if flags & (win::NO_FOCUS | win::DESKTOP) == 0 {
            self.set_focus(Some(id));
        }
        self.damage_dock();
        Ok((id, user_va, stride, cap))
    }

    fn sort_layers(&mut self) {
        self.windows.sort_by_key(|w| w.layer());
    }

    fn destroy(&mut self, id: u32) {
        let Some(i) = self.windows.iter().position(|w| w.id == id) else { return };
        let visible = !self.windows[i].minimized && self.windows[i].flags & win::DESKTOP == 0;
        if self.effects && visible && (self.windows[i].framed() || self.windows[i].flags & win::GLASS != 0) {
            let r = self.windows[i].rect;
            let popup = self.windows[i].flags & win::POPUP != 0 || !self.windows[i].framed();
            let high = self.windows[i].layer() == 2;
            let rad = self.windows[i].radius();
            // Replace a running open animation; keep its current state as the start.
            let now = crate::hal::now_ns();
            let from = self.anims.iter().find(|a| a.win == id).map(|a| a.current(now)).unwrap_or(anim::Xf::rest(r));
            self.anims.retain(|a| a.win != id);
            if let Some((px, gw, gh)) = self.snapshot(id) {
                let ghost = anim::Ghost { px, w: gw, h: gh, rad, high };
                self.start_anim(id, anim::Kind::Close, from, anim::close_to(r, popup), anim::CLOSE_NS, Some(ghost), r.w, r.h);
            }
        } else {
            self.anims.retain(|a| a.win != id);
        }
        let w = self.windows.remove(i);
        if w.user_va != 0
            && let Some(p) = proc::get(w.pid)
        {
            let _ = p.aspace.lock().unmap(w.user_va, w.frames.len() * PAGE_SIZE);
        }
        kvm::unmap_frames(w.kva, w.frames.len());
        for &f in &w.frames {
            frame::free(f);
        }
        self.add_damage(w.paint_rect());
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
        self.damage_dock();
        self.update_shape();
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
            self.damage_window(old);
            if self.get(old).is_some_and(|w| w.flags & win::POPUP != 0) {
                self.send(old, Event { kind: ev::CLOSE, ..Default::default() });
            }
        }
        self.focus = id;
        if let Some(new) = id {
            self.send(new, Event { kind: ev::FOCUS, ..Default::default() });
            self.damage_window(new);
            let pid = self.get(new).map(|w| w.pid).unwrap_or(0);
            sched::FOCUS_PID.store(pid, Ordering::Relaxed);
        }
        self.damage_dock();
    }

    fn raise(&mut self, id: u32) {
        if let Some(i) = self.windows.iter().position(|w| w.id == id) {
            let w = self.windows.remove(i);
            self.windows.push(w);
            self.sort_layers();
            self.damage_window(id);
        }
    }

    fn activate(&mut self, id: u32) {
        if let Some(w) = self.get_mut(id) {
            if w.minimized {
                w.minimized = false;
                let r = w.rect;
                let app = w.app.clone();
                self.send(id, Event { kind: ev::MINIMIZE, x: 0, ..Default::default() });
                if self.effects {
                    let target = self.dock_items().iter().find(|i| i.app == app).map(|i| i.rect).unwrap_or(Rect::new(r.x + r.w / 2, self.h - 40, 40, 40));
                    let now = crate::hal::now_ns();
                    let from = self.anims.iter().find(|a| a.win == id).map(|a| a.current(now)).unwrap_or(anim::dock_xf(r, target));
                    self.anims.retain(|a| a.win != id);
                    self.start_anim(id, anim::Kind::Restore, from, anim::Xf::rest(r), anim::RESTORE_NS, None, r.w, r.h);
                }
            }
        } else {
            return;
        }
        self.raise(id);
        self.set_focus(Some(id));
    }

    fn minimize(&mut self, id: u32) {
        if let Some(w) = self.get_mut(id) {
            w.minimized = true;
            let (r, app) = (w.rect, w.app.clone());
            if self.effects {
                let target = self.dock_items().iter().find(|i| i.app == app).map(|i| i.rect).unwrap_or(Rect::new(r.x + r.w / 2, self.h - 40, 40, 40));
                let now = crate::hal::now_ns();
                let from = self.anims.iter().find(|a| a.win == id).map(|a| a.current(now)).unwrap_or(anim::Xf::rest(r));
                self.anims.retain(|a| a.win != id);
                self.start_anim(id, anim::Kind::Minimize, from, anim::dock_xf(r, target), anim::MINIMIZE_NS, None, r.w, r.h);
            }
        } else {
            return;
        }
        self.damage_window(id);
        self.send(id, Event { kind: ev::MINIMIZE, x: 1, ..Default::default() });
        if self.focus == Some(id) {
            let next = self.windows.iter().rev().find(|w| !w.minimized && w.id != id && w.flags & (win::DESKTOP | win::NO_FOCUS) == 0).map(|w| w.id);
            self.set_focus(next);
        }
        self.damage_dock();
    }

    /// Where a window may stand (some of it stays reachable).
    fn clamp_pos(&self, id: u32, x: i32, y: i32) -> Option<(i32, i32)> {
        let win = self.get(id)?;
        Some((x.clamp(-win.rect.w + 60, self.w - 60), y.clamp(0, self.h - TASKBAR_H - 12)))
    }

    /// Move a dragged window towards (x, y): smoothly with effects on.
    fn glide_to(&mut self, id: u32, x: i32, y: i32) {
        let Some((tx, ty)) = self.clamp_pos(id, x, y) else { return };
        if !self.effects {
            self.glide = None;
            self.move_window(id, tx, ty);
            return;
        }
        match self.glide.as_mut() {
            Some(g) if g.id == id => {
                g.tx = tx;
                g.ty = ty;
            }
            _ => {
                let r = self.get(id).unwrap().rect;
                self.glide = Some(Glide { id, x: r.x as f32, y: r.y as f32, tx, ty, last: crate::hal::now_ns() });
            }
        }
    }

    fn tick_glide(&mut self, now: u64) {
        let Some(mut g) = self.glide.take() else { return };
        if self.get(g.id).is_none() {
            return;
        }
        let dt = now.saturating_sub(g.last).min(100_000_000) as f32;
        g.last = now;
        // First-order approach: the share of the distance covered this frame.
        let a = dt / (dt + GLIDE_NS);
        g.x += (g.tx as f32 - g.x) * a;
        g.y += (g.ty as f32 - g.y) * a;
        if gfx::g3d::abs(g.tx as f32 - g.x) < 0.75 && gfx::g3d::abs(g.ty as f32 - g.y) < 0.75 {
            self.move_window(g.id, g.tx, g.ty);
        } else {
            self.move_window(g.id, g.x as i32, g.y as i32);
            self.glide = Some(g);
        }
    }

    fn move_window(&mut self, id: u32, x: i32, y: i32) {
        let Some((nx, ny)) = self.clamp_pos(id, x, y) else { return };
        let win = self.get(id).unwrap();
        let old = win.paint_rect();
        let win = self.get_mut(id).unwrap();
        win.rect.x = nx;
        win.rect.y = ny;
        let new = win.paint_rect();
        self.add_damage(old);
        self.add_damage(new);
    }

    fn resize_client(&mut self, id: u32, cw: i32, ch: i32) -> Result<(), isize> {
        let win = self.get(id).ok_or(-err::EBADF)?;
        let old = win.paint_rect();
        let win = self.get_mut(id).unwrap();
        let cap_px = win.frames.len() * PAGE_SIZE / 8;
        let cw = cw.clamp(32, win.stride);
        let ch = ch.clamp(16, 4096);
        if (win.stride * ch) as usize > cap_px {
            return Err(-err::ENOMEM);
        }
        win.cw = cw;
        win.ch = ch;
        if win.framed() {
            win.rect.w = cw + 2 * BORDER;
            win.rect.h = ch + TITLE_H + BORDER;
        } else {
            win.rect.w = cw;
            win.rect.h = ch;
        }
        let new = win.paint_rect();
        self.add_damage(old);
        self.add_damage(new);
        self.send(id, Event { kind: ev::RESIZE, x: cw, y: ch, ..Default::default() });
        Ok(())
    }

    /// Snap a window to `target` (left/right half or the whole work area).
    /// Dragging it away later restores its previous size.
    fn snap_to(&mut self, id: u32, target: Rect) {
        let Some(w) = self.get(id) else { return };
        if w.flags & win::RESIZABLE == 0 {
            return;
        }
        let cur = w.rect;
        let restore = w.maximized.unwrap_or(cur);
        let old = w.paint_rect();
        let _ = self.resize_client(id, target.w - 2 * BORDER, target.h - TITLE_H - BORDER);
        self.move_window(id, target.x, target.y);
        if let Some(w) = self.get_mut(id) {
            w.maximized = Some(restore);
        }
        self.add_damage(old);
        if self.effects
            && let Some(nr) = self.get(id).map(|w| w.rect)
        {
            let mut from = anim::Xf::rest(cur);
            from.sx = cur.w as f32 / nr.w.max(1) as f32;
            from.sy = cur.h as f32 / nr.h.max(1) as f32;
            from.opacity = 0.7;
            self.anims.retain(|a| a.win != id);
            self.start_anim(id, anim::Kind::Maximize, from, anim::Xf::rest(nr), anim::MAXIMIZE_NS, None, nr.w, nr.h);
        }
    }

    fn toggle_maximize(&mut self, id: u32) {
        let wa = self.work_area();
        let Some(w) = self.get(id) else { return };
        if w.flags & win::RESIZABLE == 0 {
            return;
        }
        let (restore, cur) = (w.maximized, w.rect);
        let old = w.paint_rect();
        match restore {
            Some(r) => {
                self.get_mut(id).unwrap().maximized = None;
                let _ = self.resize_client(id, r.w - 2 * BORDER, r.h - TITLE_H - BORDER);
                self.move_window(id, r.x, r.y);
            }
            None => {
                self.get_mut(id).unwrap().maximized = Some(cur);
                let _ = self.resize_client(id, wa.w - 2 * BORDER, wa.h - TITLE_H - BORDER);
                self.move_window(id, 0, 0);
            }
        }
        self.add_damage(old);
        if self.effects
            && let Some(nr) = self.get(id).map(|w| w.rect)
        {
            let mut from = anim::Xf::rest(cur);
            from.sx = cur.w as f32 / nr.w.max(1) as f32;
            from.sy = cur.h as f32 / nr.h.max(1) as f32;
            from.opacity = 0.6;
            self.anims.retain(|a| a.win != id);
            self.start_anim(id, anim::Kind::Maximize, from, anim::Xf::rest(nr), anim::MAXIMIZE_NS, None, nr.w, nr.h);
        }
    }

    /// Kernel-owned dialog (crash reports).
    fn message_box(&mut self, title: &str, msg: &str) {
        let lines = msg.lines().count().max(1) as i32;
        let lh = self.fonts.line_height(13.0);
        let tw = msg.lines().map(|l| self.fonts.measure(l, 13.0, text::Style::Regular)).max().unwrap_or(100);
        let cw = (tw + 100).clamp(320, 640);
        let ch = lines * lh + 96;
        let wc = WinCreate { x: -1, y: -1, w: cw as u32, h: ch as u32, flags: win::CENTER | win::DIALOG | win::TOPMOST, ..Default::default() };
        if let Ok((id, _, _, _)) = self.create(0, "system", title, &wc, None) {
            if let Some(w) = self.get_mut(id) {
                w.msgbox = Some(String::from(msg));
            }
            self.render_msgbox(id);
        }
    }

    fn msgbox_button(w: &Window) -> Rect {
        Rect::new(w.cw - 112, w.ch - 50, 96, 34)
    }

    fn render_msgbox(&mut self, id: u32) {
        let theme = self.theme;
        let hover = self.hover == Hover::MsgButton(id);
        let pressed = self.pressed == Hover::MsgButton(id);
        let Some(w) = self.get(id) else { return };
        let Some(msg) = w.msgbox.clone() else { return };
        let (cw, ch, stride) = (w.cw, w.ch, w.stride);
        let btn = Self::msgbox_button(w);
        let (kva, len) = (w.kva, w.frames.len() * PAGE_SIZE / 8);
        let buf = unsafe { core::slice::from_raw_parts_mut(kva as *mut Px, len) };
        let mut c = gfx::Canvas::new(buf, cw, ch, stride);
        c.clear(theme.bg);
        c.set_rect(Rect::new(0, ch - 66, cw, 66), theme.surface_hover);
        c.hline(0, ch - 66, cw, theme.border);
        gfx::icons::draw(&mut c, gfx::icons::Icon::Error, 22, 18, 40);
        let lh = self.fonts.line_height(13.0);
        for (i, l) in msg.lines().enumerate() {
            self.fonts.draw(&mut c, 80, 20 + i as i32 * lh, l, 13.0, text::Style::Regular, theme.text);
        }
        draw::accent_button(&mut c, &mut self.fonts, btn, "OK", hover, pressed, &theme);
        let r = self.get(id).unwrap().client();
        self.add_damage(r);
    }

    // ---- dock ------------------------------------------------------------------------

    fn dock_items(&self) -> Vec<DockItem> {
        let mut items: Vec<DockItem> = Vec::new();
        let focus_app = self.focus.and_then(|f| self.get(f)).filter(|w| w.on_dock()).map(|w| w.app.clone());
        for p in PINNED {
            items.push(DockItem { app: String::from(p), running: false, focused: false, rect: Rect::default() });
        }
        let mut wins: Vec<&Window> = self.windows.iter().filter(|w| w.on_dock()).collect();
        wins.sort_by_key(|w| w.id);
        for w in wins {
            if let Some(it) = items.iter_mut().find(|i| i.app == w.app) {
                it.running = true;
            } else {
                items.push(DockItem { app: w.app.clone(), running: true, focused: false, rect: Rect::default() });
            }
        }
        for it in items.iter_mut() {
            it.focused = focus_app.as_deref() == Some(it.app.as_str());
        }
        let rects = draw::dock_layout(self.w, self.h, items.len());
        for (it, r) in items.iter_mut().zip(rects.items) {
            it.rect = r;
        }
        items
    }

    fn dock_click(&mut self, idx: usize) {
        if idx == 0 {
            self.send_start_menu();
            return;
        }
        let items = self.dock_items();
        let Some(it) = items.get(idx - 1) else { return };
        let app = it.app.clone();
        let mut wins: Vec<u32> = self.windows.iter().filter(|w| w.on_dock() && w.app == app).map(|w| w.id).collect();
        if wins.is_empty() {
            self.launch(app);
            return;
        }
        wins.sort();
        let focused_here = self.focus.is_some_and(|f| wins.contains(&f));
        if focused_here {
            if wins.len() > 1 {
                let cur = self.focus.unwrap();
                let i = wins.iter().position(|&w| w == cur).unwrap_or(0);
                self.activate(wins[(i + 1) % wins.len()]);
            } else {
                self.minimize(wins[0]);
            }
        } else {
            let top = self.windows.iter().rev().find(|w| wins.contains(&w.id)).map(|w| w.id).unwrap();
            self.activate(top);
        }
    }

    /// Start a new process of a dock app (the dock icon bounces until its window shows).
    fn launch(&mut self, app: String) {
        let path = alloc::format!("/sys/apps/{}", app);
        match proc::spawn(&path, &[], 0) {
            Ok(_) => {
                klog!("dock: started {}", app);
                if self.effects {
                    self.launching.retain(|(a, _)| *a != app);
                    self.launching.push((app, crate::hal::now_ns()));
                }
            }
            Err(e) => klog!("dock: cannot start {}: {}", app, abi::err::name(e)),
        }
    }

    // ---- window menu ------------------------------------------------------------------

    fn open_sysmenu(&mut self, target: u32, x: i32, y: i32) {
        self.close_popups_except(None);
        let Some(t) = self.get(target) else { return };
        let n = sysmenu::items(t.flags, t.maximized.is_some()).len();
        let mh = sysmenu::height(n);
        let (mx, my) = gfx::pointer::menu_place(x, y, sysmenu::WIDTH, mh, self.w, self.h);
        let flags = win::BORDERLESS | win::POPUP | win::TOPMOST | win::NO_TASKBAR;
        let wc = WinCreate { x: mx, y: my, w: sysmenu::WIDTH as u32, h: mh as u32, flags, ..Default::default() };
        if let Ok((id, _, _, _)) = self.create(0, "system", "menu", &wc, None) {
            if let Some(w) = self.get_mut(id) {
                w.sysmenu = Some(target);
                w.presented = true;
            }
            klog!("wm: window menu for {} ({} items)", target, n);
            self.render_sysmenu(id);
        }
    }

    fn render_sysmenu(&mut self, id: u32) {
        let theme = self.theme;
        let thai = self.lang == 1;
        let Some(w) = self.get(id) else { return };
        let Some(target) = w.sysmenu else { return };
        let Some(t) = self.get(target) else { return };
        let items = sysmenu::items(t.flags, t.maximized.is_some());
        let hover = match self.hover {
            Hover::Menu(m, r) if m == id && r != u8::MAX => Some(r as usize),
            _ => None,
        };
        let (cw, ch, stride, kva, len) = (w.cw, w.ch, w.stride, w.kva, w.frames.len() * PAGE_SIZE / 8);
        let buf = unsafe { core::slice::from_raw_parts_mut(kva as *mut Px, len) };
        let mut c = gfx::Canvas::new(buf, cw, ch, stride);
        sysmenu::draw(&mut c, &mut self.fonts, &theme, &items, hover, thai);
        let r = self.get(id).unwrap().client();
        self.add_damage(r);
    }

    /// Run row `row` of window menu `id` and close the menu.
    fn sysmenu_choose(&mut self, id: u32, row: usize) {
        let Some(target) = self.get(id).and_then(|w| w.sysmenu) else { return };
        self.destroy(id);
        let Some(t) = self.get(target) else { return };
        let Some(&item) = sysmenu::items(t.flags, t.maximized.is_some()).get(row) else { return };
        klog!("wm: window menu: {:?}", item);
        match item {
            sysmenu::Item::Minimize => self.minimize(target),
            sysmenu::Item::Maximize | sysmenu::Item::Restore => self.toggle_maximize(target),
            sysmenu::Item::OnTop(_) => {
                if let Some(w) = self.get_mut(target) {
                    w.flags ^= win::TOPMOST;
                }
                self.raise(target);
                self.set_focus(Some(target));
            }
            sysmenu::Item::Close => {
                if self.get(target).is_some_and(|w| w.msgbox.is_some()) {
                    self.destroy(target);
                } else {
                    self.send(target, Event { kind: ev::CLOSE, ..Default::default() });
                }
            }
        }
    }

    /// Send a window to the bottom of its layer (middle click on its title bar).
    fn lower(&mut self, id: u32) {
        let Some(i) = self.windows.iter().position(|w| w.id == id) else { return };
        let w = self.windows.remove(i);
        let layer = w.layer();
        let at = self.windows.iter().position(|o| o.layer() >= layer).unwrap_or(self.windows.len());
        self.windows.insert(at, w);
        self.damage_window(id);
        klog!("wm: lower {}", id);
        let next = self.windows.iter().rev().find(|w| !w.minimized && w.flags & (win::DESKTOP | win::NO_FOCUS) == 0).map(|w| w.id);
        self.set_focus(next);
    }

    // ---- input ----------------------------------------------------------------------

    fn window_at(&self, x: i32, y: i32) -> Option<u32> {
        self.windows.iter().rev().find(|w| !w.minimized && w.rect.contains(x, y)).map(|w| w.id)
    }

    fn handle_input(&mut self, e: InputEvent) {
        if self.lock.is_some() {
            self.locked_input(e);
            return;
        }
        match e {
            InputEvent::MouseRel { dx, dy, wheel } => {
                let s = self.mouse_speed;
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
            InputEvent::HWheel { d } => self.wheel_event(ev::HWHEEL, d),
        }
        self.update_shape();
    }

    fn cursor_rect(&self) -> Rect {
        let hot = draw::cursor_hot(self.shape);
        Rect::new(self.cx - hot.0 - 1, self.cy - hot.1 - 1, 34, 34)
    }

    /// The pointer shape for where the pointer is: the grabbed edge while
    /// resizing, the arrow while moving a window, else the shape the window
    /// under the pointer asked for over its client area.
    fn pointer_shape(&self) -> u32 {
        if let Some(d) = self.drag {
            return match d.kind {
                DragKind::Resize(e) => e.shape(),
                DragKind::Move => abi::cursor::ARROW,
            };
        }
        let (x, y) = (self.cx, self.cy);
        if self.hover != Hover::None || self.switcher.is_some() {
            return abi::cursor::ARROW;
        }
        if self.capture.is_none()
            && let Some((_, e)) = self.band_at(x, y)
        {
            return e.shape();
        }
        let Some(id) = self.capture.or_else(|| self.window_at(x, y)) else { return abi::cursor::ARROW };
        let Some(w) = self.get(id) else { return abi::cursor::ARROW };
        if w.minimized || !w.client().contains(x, y) || self.hover != Hover::None || self.switcher.is_some() {
            return abi::cursor::ARROW;
        }
        w.cursor
    }

    /// The window whose resize band is at (x, y), and the edge: see
    /// [`gfx::pointer::band_owner`]. Framed resizable windows have bands,
    /// also when snapped to half the screen, but not when maximized.
    fn band_at(&self, x: i32, y: i32) -> Option<(u32, Edge)> {
        let wa = self.work_area();
        let wins: Vec<(Rect, bool)> = self
            .windows
            .iter()
            .rev()
            .filter(|w| !w.minimized)
            .map(|w| {
                let full = w.maximized.is_some() && w.rect.w >= wa.w && w.rect.h >= wa.h;
                (w.rect, w.framed() && w.flags & win::RESIZABLE != 0 && w.msgbox.is_none() && !full)
            })
            .collect();
        let (i, e) = gfx::pointer::band_owner(&wins, x, y)?;
        let id = self.windows.iter().rev().filter(|w| !w.minimized).nth(i)?.id;
        Some((id, e))
    }

    /// Show the shape `pointer_shape` picks, if it changed.
    fn update_shape(&mut self) {
        let shape = self.pointer_shape();
        if shape == self.shape {
            return;
        }
        if self.hw_cursor {
            self.shape = shape;
            let hot = draw::cursor_hot(shape);
            self.display.set_cursor(&draw::cursor_image(shape), (hot.0 as u32, hot.1 as u32));
            self.display.move_cursor(self.cx, self.cy);
        } else {
            let old = self.cursor_rect();
            self.add_damage(old);
            self.shape = shape;
            let new = self.cursor_rect();
            self.add_damage(new);
        }
    }

    fn hover_at(&self, x: i32, y: i32) -> Hover {
        let over = self.window_at(x, y);
        let over_popup = over.and_then(|id| self.get(id)).is_some_and(|w| w.layer() == 2);
        if !over_popup {
            let layout = draw::dock_layout_fx(self.w, self.h, self.dock_items().len(), if self.effects { self.dock_mag } else { 0.0 }, x);
            if layout.launcher.contains(x, y) {
                return Hover::Dock(0);
            }
            for (i, r) in layout.items.iter().enumerate() {
                if r.contains(x, y) {
                    return Hover::Dock(i + 1);
                }
            }
            let tray = draw::tray_layout(self.w, self.h);
            for (i, r) in tray.iter().enumerate() {
                if r.contains(x, y) {
                    return Hover::Tray(i as u8);
                }
            }
        }
        if let Some(id) = over {
            let w = self.get(id).unwrap();
            if w.msgbox.is_some() && Self::msgbox_button(w).offset(w.client().x, w.client().y).contains(x, y) {
                return Hover::MsgButton(id);
            }
            if let Some(target) = w.sysmenu {
                let n = self.get(target).map_or(0, |t| sysmenu::items(t.flags, t.maximized.is_some()).len());
                let row = sysmenu::row_at(n, y - w.rect.y).map_or(u8::MAX, |r| r as u8);
                return Hover::Menu(id, row);
            }
            if w.framed() {
                for (k, b) in draw::caption_buttons(w.rect, w.flags).iter().enumerate() {
                    if let Some(b) = b
                        && b.contains(x, y)
                    {
                        return Hover::Caption(id, k as u8);
                    }
                }
            }
        }
        Hover::None
    }

    fn damage_hover(&mut self, h: Hover) {
        match h {
            Hover::Caption(id, _) => {
                if let Some(w) = self.get(id) {
                    let r = Rect::new(w.rect.x, w.rect.y, w.rect.w, TITLE_H);
                    self.add_damage(r);
                }
            }
            Hover::Dock(_) | Hover::Tray(_) => self.damage_dock(),
            Hover::MsgButton(id) => self.render_msgbox(id),
            Hover::Menu(id, _) => self.render_sysmenu(id),
            Hover::None => {}
        }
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
                DragKind::Move => {
                    if self.get(d.id).is_some_and(|w| w.maximized.is_some()) {
                        self.toggle_maximize(d.id);
                        let w = self.get(d.id).unwrap().rect.w;
                        self.drag = Some(Drag { ox: w / 2, ..d });
                    }
                    let d = self.drag.unwrap();
                    self.glide_to(d.id, x - d.ox, y - d.oy);
                    let resizable = self.get(d.id).is_some_and(|w| w.flags & win::RESIZABLE != 0);
                    let wa = self.work_area();
                    let zone = if !resizable {
                        None
                    } else if x <= 4 {
                        Some(Rect::new(wa.x, wa.y, wa.w / 2, wa.h))
                    } else if x >= self.w - 5 {
                        Some(Rect::new(wa.x + wa.w / 2, wa.y, wa.w - wa.w / 2, wa.h))
                    } else if y <= 4 {
                        Some(wa)
                    } else {
                        None
                    };
                    if zone != self.snap {
                        if let Some(old) = self.snap {
                            self.add_damage(old);
                        }
                        if let Some(new) = zone {
                            self.add_damage(new);
                        }
                        self.snap = zone;
                    }
                }
                DragKind::Resize(e) => {
                    let top = self.work_area().y;
                    let r = gfx::pointer::resize_rect_within(d.start, e, x - d.ox, y - d.oy, MIN_W, MIN_H, top);
                    if let Some(w) = self.get(d.id) {
                        // No larger than the window's pixel buffer holds.
                        let max_ch = (w.frames.len() * PAGE_SIZE / 8) as i32 / w.stride.max(1);
                        let (cw, ch) = ((r.w - 2 * BORDER).min(w.stride), (r.h - TITLE_H - BORDER).min(max_ch));
                        if (cw, ch) != (w.cw, w.ch) {
                            let _ = self.resize_client(d.id, cw, ch);
                        }
                    }
                    // The sides that were not dragged stay put, whatever size it got.
                    if let Some(w) = self.get(d.id) {
                        let p = gfx::pointer::place_resized(d.start, e, w.rect.w, w.rect.h);
                        if (p.x, p.y) != (w.rect.x, w.rect.y) {
                            self.move_window(d.id, p.x, p.y);
                        }
                    }
                }
            }
            return;
        }
        let over_dock = self.effects && y >= self.h - TASKBAR_H - 6 && {
            let l = draw::dock_layout(self.w, self.h, self.dock_items().len());
            x >= l.bar.x - 30 && x < l.bar.right() + 30
        };
        let target = if over_dock { 1.0 } else { 0.0 };
        if target != self.dock_mag_target || (over_dock && self.dock_mag > 0.0) {
            self.dock_mag_target = target;
            self.damage_dock();
        }
        let h = self.hover_at(x, y);
        if h != self.hover {
            let old = self.hover;
            self.hover = h;
            self.damage_hover(old);
            self.damage_hover(h);
        }
        let target = self.capture.or_else(|| self.window_at(x, y));
        if self.hover_win != target {
            if let Some(hw) = self.hover_win {
                self.send(hw, Event { kind: ev::MOUSE_LEAVE, ..Default::default() });
            }
            self.hover_win = target;
        }
        if let Some(id) = target {
            let c = self.get(id).unwrap().client();
            if c.contains(x, y) || self.capture == Some(id) {
                self.send(id, Event { kind: ev::MOUSE_MOVE, x: x - c.x, y: y - c.y, code: self.buttons, mods: input::modifiers(), ..Default::default() });
            }
        }
    }

    fn wheel(&mut self, d: i32) {
        self.wheel_event(ev::WHEEL, d);
    }

    /// A wheel event of `kind` (`WHEEL` or `HWHEEL`) to the window under the pointer.
    fn wheel_event(&mut self, kind: u16, d: i32) {
        if let Some(id) = self.window_at(self.cx, self.cy) {
            let c = self.get(id).unwrap().client();
            self.send(id, Event { kind, x: self.cx - c.x, y: self.cy - c.y, code: d as u32, mods: input::modifiers(), ..Default::default() });
        }
    }

    fn close_popups_except(&mut self, keep: Option<u32>) {
        let popups: Vec<u32> = self.windows.iter().filter(|w| w.flags & win::POPUP != 0 && Some(w.id) != keep && !w.minimized).map(|w| w.id).collect();
        for p in popups {
            if self.get(p).is_some_and(|w| w.pid == 0) {
                self.destroy(p);
                continue;
            }
            self.send(p, Event { kind: ev::CLOSE, ..Default::default() });
            self.minimize(p);
        }
    }

    fn mouse_down(&mut self, bit: u32) {
        let (x, y) = (self.cx, self.cy);
        if let Some((id, action, cred)) = self.notes.hit(self.w, x, y, crate::hal::now_ns()) {
            self.notes.dismiss(id);
            self.add_damage(notify::Notes::area(self.w));
            if bit == abi::button::LEFT {
                self.run_action(&action, cred);
            }
            return;
        }
        if let Some(sw) = self.switcher.as_mut() {
            match sw.card_at(x, y) {
                Some(i) => {
                    sw.sel = i;
                    self.close_switcher(true);
                }
                None => self.close_switcher(false),
            }
            let _ = bit;
            return;
        }
        let h = self.hover_at(x, y);
        self.pressed = h;
        match h {
            Hover::Dock(i) => {
                let launcher_open = self.windows.iter().any(|w| w.flags & win::POPUP != 0 && !w.minimized);
                self.close_popups_except(None);
                if bit == abi::button::LEFT && !(i == 0 && launcher_open) {
                    self.dock_click(i);
                } else if bit == abi::button::MIDDLE && i > 0 {
                    // A new window of the app, as other docks and taskbars do.
                    if let Some(it) = self.dock_items().get(i - 1) {
                        let app = it.app.clone();
                        self.launch(app);
                    }
                }
                self.damage_dock();
                return;
            }
            Hover::Tray(i) => {
                self.close_popups_except(None);
                match i {
                    0 => input::set_layout(input::LAYOUT.load(Ordering::Relaxed) ^ 1),
                    _ => {
                        // Network / volume open Quick Settings, the clock opens the calendar.
                        let tray = draw::tray_layout(self.w, self.h);
                        let anchor = (tray[3].right() + 2, tray[0].y - 14);
                        self.send_quick_panel(if i == 3 { 1 } else { 0 }, anchor);
                    }
                }
                self.damage_dock();
                return;
            }
            Hover::MsgButton(id) => {
                self.render_msgbox(id);
                self.capture = Some(id);
                return;
            }
            Hover::Menu(id, row) => {
                if row != u8::MAX {
                    self.sysmenu_choose(id, row as usize);
                }
                return;
            }
            Hover::Caption(id, _) => {
                self.raise(id);
                self.set_focus(Some(id));
                self.damage_hover(h);
                // Only the left button presses Close / Maximize / Minimize; the
                // others act as on the rest of the title bar.
                if bit != abi::button::LEFT {
                    self.pressed = Hover::None;
                    match bit {
                        abi::button::RIGHT => self.open_sysmenu(id, x, y),
                        abi::button::MIDDLE => self.lower(id),
                        _ => {}
                    }
                }
                return;
            }
            Hover::None => {}
        }
        if bit == abi::button::LEFT
            && let Some((id, edge)) = self.band_at(x, y)
        {
            self.close_popups_except(Some(id));
            self.raise(id);
            self.set_focus(Some(id));
            if let Some(w) = self.get_mut(id) {
                // A window snapped to half the screen keeps its new size.
                w.maximized = None;
            }
            let rect = self.get(id).unwrap().rect;
            klog!("wm: resize start {}", edge.0);
            self.drag = Some(Drag { id, kind: DragKind::Resize(edge), ox: x, oy: y, start: rect });
            return;
        }
        let Some(id) = self.window_at(x, y) else {
            self.close_popups_except(None);
            return;
        };
        self.close_popups_except(Some(id));
        let (rect, client, flags, framed, is_msgbox) = {
            let w = self.get(id).unwrap();
            (w.rect, w.client(), w.flags, w.framed(), w.msgbox.is_some())
        };
        if flags & win::NO_FOCUS == 0 {
            if flags & win::DESKTOP == 0 {
                self.raise(id);
            }
            self.set_focus(Some(id));
        }
        if framed && !client.contains(x, y) {
            if bit == abi::button::RIGHT && y < client.y && !is_msgbox {
                self.open_sysmenu(id, x, y);
                return;
            }
            if bit == abi::button::MIDDLE && y < client.y {
                self.lower(id);
                return;
            }
            if bit != abi::button::LEFT {
                return;
            }
            if y < client.y {
                let now = crate::hal::now_ns();
                if now - self.last_click.0 < DOUBLE_CLICK_NS && self.last_click.3 == id && (x - self.last_click.1).abs() < 5 {
                    self.toggle_maximize(id);
                    self.last_click = (0, 0, 0, 0);
                    return;
                }
                self.last_click = (now, x, y, id);
                self.drag = Some(Drag { id, kind: DragKind::Move, ox: x - rect.x, oy: y - rect.y, start: rect });
            }
            return;
        }
        if is_msgbox {
            return;
        }
        self.capture = Some(id);
        self.send(id, Event { kind: ev::MOUSE_DOWN, x: x - client.x, y: y - client.y, code: bit, mods: input::modifiers(), ..Default::default() });
    }

    fn mouse_up(&mut self, bit: u32) {
        let (x, y) = (self.cx, self.cy);
        // Drags and pressed title-bar or message buttons belong to the left
        // button: releasing another one must not finish them.
        if bit != abi::button::LEFT {
            self.client_mouse_up(bit);
            return;
        }
        let pressed = core::mem::replace(&mut self.pressed, Hover::None);
        if let Some(d) = self.drag.take() {
            if let Some(target) = self.snap.take() {
                self.glide = None;
                self.add_damage(target);
                if d.kind == DragKind::Move {
                    self.snap_to(d.id, target);
                }
                return;
            }
            if matches!(d.kind, DragKind::Resize(_))
                && let Some(w) = self.get(d.id)
            {
                let (cw, ch) = (w.cw, w.ch);
                self.send(d.id, Event { kind: ev::RESIZE, x: cw, y: ch, ..Default::default() });
            }
            return;
        }
        if let Hover::Caption(id, k) = pressed {
            if self.hover_at(x, y) == pressed {
                match k {
                    0 => {
                        if self.get(id).is_some_and(|w| w.msgbox.is_some()) {
                            self.destroy(id);
                        } else {
                            self.send(id, Event { kind: ev::CLOSE, ..Default::default() });
                        }
                    }
                    1 => self.toggle_maximize(id),
                    _ => self.minimize(id),
                }
            }
            self.damage_hover(pressed);
            return;
        }
        if let Hover::MsgButton(id) = pressed {
            self.capture = None;
            if self.hover_at(x, y) == pressed {
                self.destroy(id);
            } else {
                self.render_msgbox(id);
            }
            return;
        }
        self.client_mouse_up(bit);
    }

    /// A button release for the window holding the pointer capture.
    fn client_mouse_up(&mut self, bit: u32) {
        let (x, y) = (self.cx, self.cy);
        if let Some(id) = self.capture {
            if self.buttons == 0 {
                self.capture = None;
            }
            let Some(w) = self.get(id) else { return };
            let c = w.client();
            self.send(id, Event { kind: ev::MOUSE_UP, x: x - c.x, y: y - c.y, code: bit, mods: input::modifiers(), ..Default::default() });
        }
    }

    fn send_quick_panel(&self, which: u32, anchor: (i32, i32)) {
        if let Some(d) = self.windows.iter().find(|w| w.flags & win::DESKTOP != 0)
            && let Some(p) = proc::get(d.pid)
        {
            p.push_event(Event { kind: ev::QUICK_PANEL, window: d.id, code: which, x: anchor.0, y: anchor.1, ..Default::default() });
        }
    }

    fn send_start_menu(&self) {
        if let Some(d) = self.windows.iter().find(|w| w.flags & win::DESKTOP != 0)
            && let Some(p) = proc::get(d.pid)
        {
            p.push_event(Event { kind: ev::START_MENU, window: d.id, x: self.w / 2, y: self.h - TASKBAR_H, ..Default::default() });
        }
    }

    fn key(&mut self, code: u32, pressed: bool, m: u16, ch: u32) {
        let gui = code == key::LGUI || code == key::RGUI;
        if pressed && !gui {
            self.gui_alone = false;
        }
        // Win+L (by key position, so it works with the Thai layout too).
        if pressed && m & mods::GUI != 0 && code == key::A + 11 {
            self.lock_screen();
            return;
        }
        if gui && !pressed {
            // The Start menu opens when the key comes up alone (not after Win+L or Win+Up).
            if core::mem::take(&mut self.gui_alone) {
                let open = self.windows.iter().any(|w| w.flags & win::POPUP != 0 && !w.minimized);
                if open {
                    self.close_popups_except(None);
                } else {
                    self.send_start_menu();
                }
            }
            return;
        }
        if pressed
            && code == key::ESCAPE
            && let Some(f) = self.focus
            && self.get(f).is_some_and(|w| w.sysmenu.is_some())
        {
            self.destroy(f);
            return;
        }
        if self.switcher.is_some() {
            match (code, pressed) {
                (key::TAB, true) => {
                    let back = m & mods::SHIFT != 0;
                    self.switcher.as_mut().unwrap().step(if back { -1 } else { 1 });
                }
                (key::RIGHT, true) => self.switcher.as_mut().unwrap().step(1),
                (key::LEFT, true) => self.switcher.as_mut().unwrap().step(-1),
                (key::ENTER | key::KP_ENTER | key::SPACE, true) => self.close_switcher(true),
                (key::ESCAPE, true) => self.close_switcher(false),
                (key::LALT | key::RALT, false) => self.close_switcher(true),
                _ => {}
            }
            self.damage_all();
            kick();
            return;
        }
        if pressed {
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
                self.open_switcher(m & mods::SHIFT != 0);
                return;
            }
            if gui {
                self.gui_alone = true;
                return;
            }
            if code == key::ESCAPE && m & mods::CTRL != 0 {
                let open = self.windows.iter().any(|w| w.flags & win::POPUP != 0 && !w.minimized);
                if open {
                    self.close_popups_except(None);
                } else {
                    self.send_start_menu();
                }
                return;
            }
            if code == key::DELETE && m & mods::CTRL != 0 && m & mods::ALT != 0 {
                let _ = proc::spawn("/sys/apps/taskmgr", &[], 0);
                return;
            }
            if code == key::UP && m & mods::GUI != 0 {
                if let Some(f) = self.focus {
                    self.toggle_maximize(f);
                }
                return;
            }
        }
        let Some(f) = self.focus else { return };
        if self.get(f).is_some_and(|w| w.msgbox.is_some()) {
            if pressed && (code == key::ENTER || code == key::ESCAPE || code == key::SPACE) {
                self.destroy(f);
            }
            return;
        }
        let kind = if pressed { ev::KEY_DOWN } else { ev::KEY_UP };
        self.send(f, Event { kind, code, ch, mods: m, ..Default::default() });
    }

    fn run_timers(&mut self, now: u64) {
        let mut fire = Vec::new();
        for t in self.timers.iter_mut() {
            if now >= t.next {
                fire.push((t.pid, t.id));
                t.next = t.next.saturating_add(t.interval);
                if t.next <= now {
                    t.next = now.saturating_add(t.interval);
                }
            }
        }
        for (pid, id) in fire {
            if let Some(p) = proc::get(pid) {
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
        let (y, mo, d) = crate::time::ymd(t);
        // Short, readable date under the time: "Thu 26 Nov" / "พฤ. 26 พ.ย."
        let days = (t / 86400) as i64;
        let wd = ((days + 3).rem_euclid(7)) as usize; // 0 = Monday (1970-01-01 was a Thursday)
        let _ = y;
        let date = if self.lang == 1 {
            const D: [&str; 7] = ["จ.", "อ.", "พ.", "พฤ.", "ศ.", "ส.", "อา."];
            const M: [&str; 12] = ["ม.ค.", "ก.พ.", "มี.ค.", "เม.ย.", "พ.ค.", "มิ.ย.", "ก.ค.", "ส.ค.", "ก.ย.", "ต.ค.", "พ.ย.", "ธ.ค."];
            alloc::format!("{} {} {}", D[wd], d, M[(mo as usize - 1) % 12])
        } else {
            const D: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
            alloc::format!("{} {} {}", D[wd], d, M[(mo as usize - 1) % 12])
        };
        let s = if crate::config::get(abi::config::CLOCK_12H) == 1 {
            let h12 = if h % 12 == 0 { 12 } else { h % 12 };
            alloc::format!("{}:{:02} {}|{}", h12, m, if h < 12 { "AM" } else { "PM" }, date)
        } else {
            alloc::format!("{:02}:{:02}|{}", h, m, date)
        };
        if s != self.clock {
            self.clock = s;
            self.damage_dock();
        }
        static LAST_LAYOUT: AtomicU32 = AtomicU32::new(0);
        let l = input::LAYOUT.load(Ordering::Relaxed);
        if LAST_LAYOUT.swap(l, Ordering::Relaxed) != l {
            self.damage_dock();
        }
    }

    // ---- notifications and the lock screen ----------------------------------------------

    /// Tell the desktop the notification list changed (for its panel).
    fn notify_desktop(&self) {
        if let Some(d) = self.windows.iter().find(|w| w.flags & win::DESKTOP != 0)
            && let Some(p) = proc::get(d.pid)
        {
            p.push_event(Event { kind: ev::NOTIFICATIONS_CHANGED, window: d.id, ..Default::default() });
        }
    }

    /// Start a notification's action (`program [argument]`) as the user who
    /// posted it. Bare names are programs in /sys/apps or /home/apps.
    fn run_action(&mut self, action: &str, cred: crate::users::Cred) {
        let mut parts = action.splitn(2, ' ');
        let Some(prog) = parts.next().filter(|p| !p.is_empty() && !p.contains('/') && !p.contains("..")) else { return };
        let arg: Vec<String> = parts.next().map(|a| alloc::vec![String::from(a.trim())]).unwrap_or_default();
        let path = ["/sys/apps/", "/home/apps/"].iter().map(|d| alloc::format!("{d}{prog}")).find(|p| crate::fs::stat(p).is_ok());
        let Some(path) = path else {
            klog!("wm: notification action {} not found", prog);
            return;
        };
        let opts = proc::SpawnOpts { cred: Some(cred), ..Default::default() };
        match proc::spawn_ex(&path, &arg, 0, opts) {
            Ok(_) => klog!("wm: notification opened {}", prog),
            Err(e) => klog!("wm: notification action {}: {}", prog, abi::err::name(e)),
        }
    }

    /// Lock the screen over the running session.
    fn lock_screen(&mut self) {
        if self.lock.is_some() {
            return;
        }
        self.close_popups_except(None);
        if self.switcher.is_some() {
            self.close_switcher(false);
        }
        self.drag = None;
        self.capture = None;
        self.gui_alone = false;
        let uid = self.windows.iter().find(|w| w.flags & win::DESKTOP != 0).and_then(|d| proc::get(d.pid)).map_or(abi::user::DEFAULT_UID, |p| p.cred().uid);
        self.lock = Some(lock::Lock::new(uid));
        // The window with the keyboard does not see the keys typed now.
        if let Some(f) = self.focus {
            self.send(f, Event { kind: ev::BLUR, ..Default::default() });
        }
        klog!("wm: locked");
        self.damage_all();
    }

    /// Input while locked: keys go to the lock screen, the pointer moves,
    /// clicks and the wheel go nowhere.
    fn locked_input(&mut self, e: InputEvent) {
        let old = self.cursor_rect();
        match e {
            InputEvent::MouseRel { dx, dy, .. } => {
                self.cx = (self.cx + dx).clamp(0, self.w - 1);
                self.cy = (self.cy + dy).clamp(0, self.h - 1);
            }
            InputEvent::MouseAbs { x, y, .. } => {
                self.cx = (x as i64 * (self.w - 1) as i64 / 32767) as i32;
                self.cy = (y as i64 * (self.h - 1) as i64 / 32767) as i32;
            }
            InputEvent::Buttons { buttons } => self.buttons = buttons,
            InputEvent::Key { code, pressed: true, ch, .. } if self.lock.as_mut().is_some_and(|l| l.key(code, ch)) => self.damage_all(),
            _ => {}
        }
        if self.hw_cursor {
            self.display.move_cursor(self.cx, self.cy);
        } else {
            self.add_damage(old);
            let r = self.cursor_rect();
            self.add_damage(r);
        }
    }

    /// Finished lock screen checks, the lock screen clock, and toasts that went away.
    fn tick_lock_and_toasts(&mut self, now: u64) {
        if let Some(l) = self.lock.as_mut() {
            let (redraw, result) = l.poll();
            match result {
                Some(true) => {
                    let tries = l.tries();
                    self.lock = None;
                    klog!("wm: unlocked (after {} wrong tries)", tries);
                    if let Some(f) = self.focus {
                        self.send(f, Event { kind: ev::FOCUS, ..Default::default() });
                    }
                    self.damage_all();
                }
                _ if redraw => self.damage_all(),
                _ => {}
            }
            // The clock on the lock screen.
            static LAST_MIN: AtomicU32 = AtomicU32::new(u32::MAX);
            let m = (crate::time::local_time() / 60) as u32;
            if LAST_MIN.swap(m, Ordering::Relaxed) != m {
                self.damage_all();
            }
        }
        static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(u64::MAX);
        let next = self.notes.next_change(now).unwrap_or(u64::MAX);
        let prev = NEXT.swap(next, Ordering::Relaxed);
        if prev != next && prev <= now {
            // A toast expired: redraw where the toasts were.
            self.add_damage(notify::Notes::area(self.w));
        }
    }

    // ---- composition ------------------------------------------------------------------

    // ---- animations --------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn start_anim(&mut self, id: u32, kind: anim::Kind, from: anim::Xf, to: anim::Xf, dur: u64, ghost: Option<anim::Ghost>, w: i32, h: i32) {
        let start = crate::hal::now_ns();
        let q = anim::corners(w, h, &from);
        let last = anim::bbox(&q, SHADOW + 8);
        self.add_damage(last);
        self.anims.push(anim::Anim { win: id, kind, start, dur, from, to, ghost, w, h, last });
        kick();
    }

    fn is_animating(&self) -> bool {
        self.boot.is_some()
            || self.switcher.as_ref().is_some_and(|s| s.pos != s.sel as f32 || crate::hal::now_ns() < s.opened + 300_000_000)
            || !self.anims.is_empty()
            || gfx::g3d::abs(self.dock_mag - self.dock_mag_target) > 0.001
            || !self.launching.is_empty()
            || self.glide.is_some()
    }

    /// Advance animations: repaint where cards were and where they are now,
    /// and retire finished ones.
    fn tick_anims(&mut self, now: u64) {
        self.tick_glide(now);
        let mut dmg = Vec::new();
        for a in self.anims.iter_mut() {
            let (w, h) = match &a.ghost {
                Some(g) => (g.w, g.h),
                None => match self.windows.iter().find(|x| x.id == a.win) {
                    Some(win) => (win.rect.w, win.rect.h),
                    None => (a.w, a.h),
                },
            };
            let q = anim::corners(w, h, &a.current(now));
            let bb = anim::bbox(&q, SHADOW + 8);
            dmg.push(a.last);
            dmg.push(bb);
            a.last = bb;
        }
        let mut finished = Vec::new();
        self.anims.retain(|a| {
            if a.done(now) {
                finished.push((a.win, a.last, a.ghost.is_some()));
                false
            } else {
                true
            }
        });
        for r in dmg {
            self.add_damage(r);
        }
        for (id, last, _) in finished {
            self.add_damage(last);
            self.damage_window(id);
        }
        // Dock magnification eases towards its target; launch bounces.
        if gfx::g3d::abs(self.dock_mag - self.dock_mag_target) > 0.001 {
            let d = self.dock_mag_target - self.dock_mag;
            self.dock_mag = if gfx::g3d::abs(d) < 0.02 { self.dock_mag_target } else { self.dock_mag + d * 0.3 };
            self.damage_dock();
        }
        if !self.launching.is_empty() {
            self.launching.retain(|(_, t0)| now - t0 < 2_400_000_000);
            self.damage_dock();
        }
        if let Some(sw) = self.switcher.as_mut()
            && sw.tick(now)
        {
            self.damage_all();
        }
        self.tick_boot(now);
    }

    /// Advance the boot / power screen: spin, then fade into the desktop once
    /// it has drawn its first frame (or after 60 s without one). In recovery
    /// mode there is no desktop: the first window drawn (Repair & Recovery)
    /// ends the splash.
    fn tick_boot(&mut self, now: u64) {
        let recovery = crate::recovery::active();
        let desktop_up = self.windows.iter().any(|w| (recovery || w.flags & win::DESKTOP != 0) && w.presented);
        let Some(b) = self.boot.as_mut() else { return };
        match b.phase {
            bootscreen::Phase::Show => {
                let power = b.status.starts_with("Shutting") || b.status.starts_with("Restart") || b.status.starts_with("กำลัง");
                // Keep the splash up at least briefly so it never just flashes past.
                let shown_long_enough = now.saturating_sub(b.start) > bootscreen::MIN_SHOW_NS;
                if !power && ((desktop_up && shown_long_enough) || now.saturating_sub(b.start) > 60_000_000_000) {
                    b.phase = bootscreen::Phase::FadeOut(now);
                    self.damage_all();
                } else {
                    let r = b.activity_rect();
                    self.add_damage(r);
                }
            }
            bootscreen::Phase::FadeOut(t0) => {
                self.damage_all();
                if now.saturating_sub(t0) >= bootscreen::FADE_OUT_NS {
                    self.boot = None;
                    klog!("wm: boot screen done");
                }
            }
            bootscreen::Phase::FadeIn(t0) => {
                if now.saturating_sub(t0) >= bootscreen::FADE_IN_NS {
                    b.phase = bootscreen::Phase::Show;
                }
                self.damage_all();
            }
        }
    }

    // ---- 3D window switcher -------------------------------------------------------------

    fn open_switcher(&mut self, backwards: bool) {
        // Most recently used first (top of the stack).
        let ids: Vec<u32> = self.windows.iter().rev().filter(|w| w.on_dock()).map(|w| w.id).collect();
        let mut snaps = Vec::new();
        for id in ids {
            let (title, app) = match self.get(id) {
                Some(w) => (w.title.clone(), w.app.clone()),
                None => continue,
            };
            if let Some((px, w, h)) = self.snapshot(id) {
                let (px, w, h) = switcher::shrink(px, w, h);
                snaps.push(switcher::Snap { id, px, w, h, title, app });
            }
        }
        let n = snaps.len();
        let sel = if n < 2 {
            0
        } else if backwards {
            n - 1
        } else {
            1
        };
        let mut sw = switcher::Switcher::new(snaps, 0, crate::hal::now_ns());
        sw.sel = sel;
        sw.pos = 0.0;
        self.switcher = Some(sw);
        self.damage_all();
        kick();
    }

    fn close_switcher(&mut self, activate: bool) {
        if let Some(sw) = self.switcher.take() {
            klog!("wm: switcher: {}", sw.profile());
            if activate && let Some(id) = sw.selected_id() {
                self.activate(id);
            }
        }
        self.damage_all();
    }

    /// Render window `id` (frame included, no shadow) into its own buffer.
    fn snapshot(&mut self, id: u32) -> Option<(Vec<Px>, i32, i32)> {
        let rect = self.get(id)?.rect;
        let (w, h) = (rect.w, rect.h);
        if w <= 0 || h <= 0 || (w as i64 * h as i64) > 16 << 20 {
            return None;
        }
        let mut buf = alloc::vec![0u64; (w * h) as usize];
        self.get_mut(id)?.rect = Rect::new(0, 0, w, h);
        {
            let mut c = gfx::Canvas::new(&mut buf, w, h, w);
            self.draw_window(&mut c, id, &Rect::new(0, 0, w, h), true, false);
        }
        if let Some(win) = self.get_mut(id) {
            win.rect = rect;
        }
        Some((buf, w, h))
    }

    /// Snapshots and screen quads of everything being animated this frame.
    fn prepare_cards(&mut self) -> Vec<Card> {
        let now = crate::hal::now_ns();
        let mut out = Vec::new();
        let list: Vec<(usize, u32, bool)> = self.anims.iter().enumerate().map(|(i, a)| (i, a.win, a.ghost.is_some())).collect();
        for (i, id, is_ghost) in list {
            let xf = self.anims[i].current(now);
            let (px, w, h, rad, high) = if is_ghost {
                let g = self.anims[i].ghost.as_ref().unwrap();
                (g.px.clone(), g.w, g.h, g.rad, g.high)
            } else {
                let Some(win) = self.get(id) else { continue };
                let (rad, high) = (win.radius(), win.layer() == 2);
                let Some((px, w, h)) = self.snapshot(id) else { continue };
                (px, w, h, rad, high)
            };
            let quad = anim::corners(w, h, &xf);
            let opacity = (gfx::g3d::clamp01(xf.opacity) * 65535.0) as u32;
            out.push(Card { px, w, h, quad, opacity, high, rad });
        }
        out
    }

    fn draw_card(c: &mut gfx::Canvas, k: &Card, dark: bool) {
        if k.opacity == 0 {
            return;
        }
        let bb = anim::bbox(&k.quad, 0);
        let a = ((if dark { 150 } else { 64 }) * k.opacity / 65535) as u8;
        if a > 0 {
            c.shadow(bb, k.rad, SHADOW - 4, 8, color::alpha(color::BLACK, a));
        }
        gfx::g3d::textured_quad(c, &k.px, k.w, k.h, k.w, &k.quad, k.opacity);
    }

    /// Dock effects for this frame: magnification and launch bounces.
    fn dock_fx(&self, items: &[DockItem]) -> draw::DockFx {
        let now = crate::hal::now_ns();
        let bounce = self
            .launching
            .iter()
            .filter_map(|(app, t0)| items.iter().position(|it| it.app == *app).map(|i| (i + 1, anim::bounce((now - t0) as f32 / 1e9))))
            .collect();
        draw::DockFx { mag: if self.effects { self.dock_mag } else { 0.0 }, cursor_x: self.cx, bounce }
    }

    /// Draw window `id` clipped to `r`. `force` draws it even when
    /// minimized (for animations); `shadow` enables the drop shadow.
    fn draw_window(&mut self, c: &mut gfx::Canvas, id: u32, r: &Rect, force: bool, shadow: bool) {
        let theme = self.theme;
        let Some(win) = self.get(id) else { return };
        if (win.minimized && !force) || win.paint_rect().intersect(r).is_empty() {
            return;
        }
        let focused = self.focus == Some(win.id);
        let rad = win.radius();
        let rect = win.rect;
        if win.flags & win::DESKTOP != 0 {
            let cl = win.client();
            c.blit_blend(win.pixels(), cl.w, cl.h, win.stride, cl.x, cl.y);
            return;
        }
        if shadow && win.has_shadow() {
            let (size, alpha) = if focused { (SHADOW, if theme.dark { 170 } else { 70 }) } else { (SHADOW - 8, if theme.dark { 120 } else { 40 }) };
            c.shadow(rect, rad, size, if focused { 8 } else { 4 }, color::alpha(color::BLACK, alpha));
        }
        let glass = win.flags & win::GLASS != 0;
        if win.framed() {
            if glass {
                c.glass(rect, rad, &self.backdrop, self.w, color::alpha(theme.bg, 180));
            } else {
                c.round_rect(rect, rad, theme.bg | color::OPAQUE);
            }
            let tb = Rect::new(rect.x, rect.y, rect.w, TITLE_H);
            if focused {
                let old = c.clip();
                c.set_clip(tb.intersect(&old));
                c.glass(rect, rad, &self.backdrop, self.w, color::alpha(theme.bg, if theme.dark { 200 } else { 185 }));
                c.set_clip(old);
            }
        } else if glass {
            c.glass(rect, rad, &self.backdrop, self.w, 0);
        }
        let cl = win.client();
        let vis = cl.intersect(r).intersect(&c.clip());
        if !vis.is_empty() {
            let px = win.pixels();
            let blend = glass || !win.framed();
            let crad = (if win.framed() || glass { rad } else { 0 }).min(MAX_RADIUS as i32);
            for y in vis.y..vis.bottom() {
                let sy = y - cl.y;
                let so = (sy * win.stride + (vis.x - cl.x)) as usize;
                let d = (y * c.stride + vis.x) as usize;
                let src = &px[so..so + vis.w as usize];
                let from_bottom = cl.bottom() - 1 - y;
                let from_top = y - cl.y;
                let corner_dy = if crad > 0 && from_bottom < crad {
                    Some(crad - from_bottom - 1)
                } else if crad > 0 && !win.framed() && from_top < crad {
                    Some(crad - from_top - 1)
                } else {
                    None
                };
                // Keep what is under the corner pixels to anti-alias them.
                // Room for the largest corner radius used by any window (glass popups: 20).
                let mut under = [0u64; 2 * MAX_RADIUS];
                if corner_dy.is_some() {
                    for i in 0..crad as usize {
                        for (j, xx) in [cl.x + i as i32, cl.right() - 1 - i as i32].into_iter().enumerate() {
                            if xx >= vis.x && xx < vis.right() {
                                under[i * 2 + j] = c.buf[(y * c.stride + xx) as usize];
                            }
                        }
                    }
                }
                let dst = &mut c.buf[d..d + vis.w as usize];
                if blend {
                    gfx::blend_row(dst, src)
                } else {
                    dst.copy_from_slice(src)
                }
                if let Some(dy) = corner_dy {
                    for i in 0..crad {
                        let cov = gfx::Canvas::corner_cov(crad - i - 1, dy, crad);
                        if cov == 65535 {
                            continue;
                        }
                        for (j, xx) in [cl.x + i, cl.right() - 1 - i].into_iter().enumerate() {
                            if xx < vis.x || xx >= vis.right() {
                                continue;
                            }
                            let k = (xx - vis.x) as usize;
                            dst[k] = color::mix(under[i as usize * 2 + j], dst[k], cov);
                        }
                    }
                }
            }
        }
        if win.framed() {
            let w = self.get(id).unwrap();
            let hover = match self.hover {
                Hover::Caption(hid, k) if hid == id => Some(k),
                _ => None,
            };
            let pressed = match self.pressed {
                Hover::Caption(hid, k) if hid == id => Some(k),
                _ => None,
            };
            let title = w.title.clone();
            let app = w.app.clone();
            let flags = w.flags;
            draw::frame(c, &mut self.fonts, rect, rad, &title, &app, flags, focused, hover, pressed, &theme);
        } else if glass {
            c.round_rect_outline(rect, rad, theme.glass_edge);
        }
    }

    fn compose(&mut self) {
        let t0 = crate::hal::now_ns();
        let damage = core::mem::take(&mut self.damage);
        let pixels: u64 = damage.iter().map(|r| r.w.max(0) as u64 * r.h.max(0) as u64).sum();
        let (w, h) = (self.w, self.h);
        let animated: Vec<u32> = self.anims.iter().filter(|a| a.ghost.is_none()).map(|a| a.win).collect();
        let ids_low: Vec<u32> = self.windows.iter().filter(|x| x.layer() < 2 && !animated.contains(&x.id)).map(|x| x.id).collect();
        let ids_high: Vec<u32> = self.windows.iter().filter(|x| x.layer() == 2 && !animated.contains(&x.id)).map(|x| x.id).collect();
        let items = self.dock_items();
        let theme = self.theme;
        let cards = self.prepare_cards();
        let dock_fx = self.dock_fx(&items);
        for r in &damage {
            let mut back = core::mem::take(&mut self.back);
            {
                let mut c = gfx::Canvas::new(&mut back, w, h, w);
                c.set_clip(*r);
                // The switcher covers the whole screen with an opaque picture
                // made from a copy of the backdrop: nothing under it is seen.
                let under_hidden = self.switcher.is_some() || self.lock.is_some();
                let dragged = self.drag.map(|d| d.id);
                // Start at the topmost window that hides this whole area:
                // the wallpaper and the windows under it would be painted
                // over anyway.
                let first = ids_low.iter().rposition(|&id| Some(id) != dragged && self.get(id).is_some_and(|x| x.hides(r)));
                if under_hidden {
                    self.stats.occluded += 1;
                } else if first.is_none() {
                    c.blit(&self.wallpaper, w, h, w, 0, 0);
                } else {
                    self.stats.occluded += 1;
                }
                let low: &[u32] = if under_hidden { &[] } else { &ids_low[first.unwrap_or(0)..] };
                for &id in low {
                    if Some(id) == dragged
                        && let Some(sr) = self.snap
                    {
                        let pr = Rect::new(sr.x + 8, sr.y + 8, sr.w - 16, sr.h - 16);
                        c.shadow(pr, 14, 18, 6, color::alpha(color::BLACK, 50));
                        c.glass(pr, 14, &self.backdrop, w, color::alpha(theme.accent, 70));
                        c.round_rect_outline(pr, 14, color::alpha(theme.accent, 200));
                    }
                    self.draw_window(&mut c, id, r, false, true);
                }
                for card in cards.iter().filter(|k| !k.high && !under_hidden) {
                    Self::draw_card(&mut c, card, theme.dark);
                }
                let dock_area = Rect::new(0, h - TASKBAR_H - DOCK_EXTRA, w, TASKBAR_H + DOCK_EXTRA);
                if !under_hidden && !dock_area.intersect(r).is_empty() {
                    let lang = input::LAYOUT.load(Ordering::Relaxed);
                    draw::dock(&mut c, &mut self.fonts, &theme, w, h, &self.backdrop, &items, self.hover, self.pressed, self.lang, &dock_fx);
                    draw::tray(&mut c, &mut self.fonts, &theme, w, h, &self.backdrop, &self.clock, lang, self.hover);
                }
                let high: &[u32] = if under_hidden { &[] } else { &ids_high };
                for &id in high {
                    self.draw_window(&mut c, id, r, false, true);
                }
                for card in cards.iter().filter(|k| k.high && !under_hidden) {
                    Self::draw_card(&mut c, card, theme.dark);
                }
                if !under_hidden && !notify::Notes::area(w).intersect(r).is_empty() {
                    self.notes.draw(&mut c, &mut self.fonts, &theme, &self.backdrop, w, crate::hal::now_ns());
                }
                if let Some(l) = self.lock.as_ref() {
                    l.draw(&mut c, &mut self.fonts, &theme, &self.wallpaper, w, h, self.lang == 1);
                }
                if let Some(sw) = self.switcher.as_mut() {
                    let now = crate::hal::now_ns();
                    sw.draw(&mut c, w, h, &self.backdrop, &mut self.fonts, theme.dark, theme.accent, now);
                }
                let mut covered = false;
                if let Some(b) = self.boot.as_ref() {
                    let now = crate::hal::now_ns();
                    b.draw(&mut c, &mut self.fonts, now);
                    covered = b.alpha(now) >= 1.0;
                }
                if !covered && !self.hw_cursor && !self.cursor_rect().intersect(r).is_empty() {
                    draw::cursor(&mut c, self.cx, self.cy, self.shape);
                }
            }
            self.back = back;
            let tp = crate::hal::now_ns();
            self.display.present(&self.back, w as usize, *r);
            self.stats.present_ns_total += crate::hal::now_ns().saturating_sub(tp);
        }
        let tf = crate::hal::now_ns();
        self.display.flush();
        self.stats.flush_ns_total += crate::hal::now_ns().saturating_sub(tf);
        self.frames += 1;
        let dt = crate::hal::now_ns().saturating_sub(t0);
        let s = &mut self.stats;
        s.frames += 1;
        s.compose_ns_total = s.compose_ns_total.saturating_add(dt);
        s.compose_ns_max = s.compose_ns_max.max(dt);
        s.compose_ns_last = dt;
        s.pixels = s.pixels.saturating_add(pixels);
    }
}
