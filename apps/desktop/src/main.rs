//! The desktop shell: desktop icons, the launcher (start menu) and power
//! options. Also applies the saved settings at boot.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev, key, win};
use ui::{Icon, Style, TextBox, Window, color, icons, tr};

mod panels;

rt::entry!(main);

/// Built-in apps shown in the launcher, in order.
const BUILTIN: [&str; 21] = [
    "files",
    "terminal",
    "notepad",
    "browser",
    "calc",
    "clock",
    "calendar",
    "settings",
    "store",
    "paint",
    "imageview",
    "wavplay",
    "archives",
    "disks",
    "logs",
    "charmap",
    "taskmgr",
    "manual",
    "recovery",
    "mines",
    "snake",
];

#[derive(Clone)]
struct AppEntry {
    name: String,
    path: String,
    title: String,
    icon: Icon,
}

struct DeskIcon {
    entry: AppEntry,
    rect: Rect,
}

struct Launcher {
    win: Option<Window>,
    search: TextBox,
    hover: Option<usize>,
    power_hover: bool,
    power_menu: ui::Menu,
    filtered: Vec<usize>,
    /// Scroll offset of the app grid as drawn, and where it is gliding to.
    scroll: i32,
    target: i32,
    bar: ui::ScrollBar,
    /// The app chosen with the arrow keys (index into `filtered`).
    sel: Option<usize>,
}

impl Launcher {
    fn new() -> Launcher {
        Launcher {
            win: None,
            search: search_box(),
            hover: None,
            power_hover: false,
            power_menu: ui::Menu::new(&[]),
            filtered: Vec::new(),
            scroll: 0,
            target: 0,
            bar: ui::ScrollBar::new(bar_rect()),
            sel: None,
        }
    }
}

/// Timer of the launcher's scroll animation (an id no window has).
const ANIM_TIMER: u32 = 0xffff_0001;
/// One animation step (about 60 frames a second).
const ANIM_MS: u64 = 16;
/// Height of one row of the app grid.
const ROW_H: i32 = 104;
const COLS: usize = 6;
/// Top of the app grid (below the search field and the header).
const GRID_TOP: i32 = 108;

/// Where pinned desktop icons are kept (app names, one per line).
const PINS: &str = "/home/.desktop/pins";
/// Desktop icons of a fresh system.
const DEFAULT_PINS: [&str; 5] = ["files", "terminal", "browser", "notepad", "settings"];

const LW: i32 = 680;

fn lh() -> i32 {
    let s = rt::win::screen_info();
    (s.height as i32 - abi::win::TASKBAR_H - 24).min(600)
}

const SEARCH: Rect = Rect::new(24, 24, LW - 48, 44);
const FOOTER_H: i32 = 72;

/// Programs that are not shown in the launcher (system helpers and
/// command-line tools).
const HIDDEN: [&str; 10] = ["desktop", "selftest", "shot", "sudo", "chmod", "chown", "id", "whoami", "passwd", "pkg"];

fn scan_apps() -> Vec<AppEntry> {
    let lang = ui::lang();
    let mut v = Vec::new();
    // Every program in /sys/apps: the curated order first, then the rest
    // alphabetically (system helpers are hidden).
    let mut names: Vec<String> = rt::fs::read_dir("/sys/apps").unwrap_or_default().iter().filter(|d| d.is_dir == 0).map(|d| d.name().to_string()).collect();
    names.retain(|n| !HIDDEN.contains(&n.as_str()));
    names.sort_by_key(|n| (BUILTIN.iter().position(|b| b == n).unwrap_or(usize::MAX), n.clone()));
    for n in names {
        let p = alloc::format!("/sys/apps/{}", n);
        v.push(AppEntry { title: icons::app_name(&n, lang).to_string(), icon: icons::for_app(&n), path: p, name: n });
    }
    // Installed apps (SDK) in /home/apps
    for d in rt::fs::read_dir("/home/apps").unwrap_or_default() {
        if d.is_dir != 0 {
            continue;
        }
        let n = d.name().to_string();
        // Apps from the App Store carry their title (in English and Thai).
        let title = rt::fs::read_to_string(&alloc::format!("/home/apps/.pkg/{n}/PACKAGE"))
            .ok()
            .and_then(|t| pkg::parse_manifest(&t).ok())
            .filter(|m| m.name == n)
            .map(|m| m.title_in(if lang == 1 { "th" } else { "en" }).to_string())
            .unwrap_or_else(|| n.clone());
        v.push(AppEntry { path: alloc::format!("/home/apps/{}", n), title, icon: icons::for_app(&n), name: n });
    }
    v
}

fn apply_settings() {
    rt::settings::apply_all();
}

fn launch(e: &AppEntry) {
    if let Err(err) = rt::proc::spawn(&e.path, &[]) {
        ui::dialog::error(&tr("Cannot start app"), &alloc::format!("{}: {}", e.title, abi::err::name(err)));
    }
}

fn main() -> i32 {
    apply_settings();
    let mut desk = Window::with_flags("Desktop", 0, 0, 0, 0, win::DESKTOP | win::BORDERLESS);
    let mut apps = scan_apps();
    let mut icons_on_desk = build_desktop_icons(&apps);
    let mut selected: Option<usize> = None;
    let mut launcher = Launcher::new();
    let mut last_apps_sig = apps_signature();
    let mut panel: Option<panels::Panel> = None;
    rt::win::timer_set(1, 2000);
    draw_desktop(&mut desk, &icons_on_desk, selected);
    desk.present_all();
    rt::println!("desktop: ready");

    loop {
        let Some(mut e) = ui::next_event(None) else { continue };
        let lid = launcher.win.as_ref().map(|w| w.id());
        if e.kind == ev::QUICK_PANEL {
            let same = matches!((&panel, e.code), (Some(panels::Panel::Quick(_)), 0) | (Some(panels::Panel::Calendar(_)), 1));
            panel = None;
            launcher.win = None;
            if !same {
                panel = Some(if e.code == 1 {
                    panels::Panel::Calendar(panels::Calendar::open((e.x, e.y)))
                } else {
                    panels::Panel::Quick(panels::Quick::open((e.x, e.y)))
                });
            }
            continue;
        }
        if let Some(p) = panel.as_mut()
            && (e.window == p.window_id() || (e.kind == ev::TIMER && e.code == p.window_id()))
        {
            if !p.event(&e) {
                panel = None;
            }
            continue;
        }
        if e.kind == ev::TIMER && e.code == ANIM_TIMER {
            if launcher.win.is_some() {
                animate(&mut launcher);
                render_launcher(&mut launcher, &apps);
            } else {
                rt::win::timer_set(ANIM_TIMER, 0);
            }
            continue;
        }
        if e.kind == ev::TIMER {
            let sig = apps_signature();
            if sig != last_apps_sig {
                last_apps_sig = sig;
                apps = scan_apps();
                icons_on_desk = build_desktop_icons(&apps);
                draw_desktop(&mut desk, &icons_on_desk, selected);
                desk.present_all();
                if launcher.win.is_some() {
                    render_launcher(&mut launcher, &apps);
                }
            }
            continue;
        }
        if e.kind == ev::SETTINGS_CHANGED {
            desk.track(&e);
            if let Some(p) = panel.as_mut() {
                p.refresh();
            }
            apps = scan_apps();
            icons_on_desk = build_desktop_icons(&apps);
            draw_desktop(&mut desk, &icons_on_desk, selected);
            desk.present_all();
            if launcher.win.is_some() {
                launcher.win = None;
            }
            continue;
        }
        if e.kind == ev::START_MENU {
            panel = None;
            if launcher.win.is_some() {
                launcher.win = None;
            } else {
                open_launcher(&mut launcher, &apps);
            }
            continue;
        }
        if e.kind == ev::APP_CRASH {
            continue;
        }
        if e.kind == ev::NOTIFICATIONS_CHANGED {
            if let Some(panels::Panel::Quick(q)) = panel.as_mut() {
                q.reload_notes();
            }
            continue;
        }
        if let Some(id) = lid
            && e.window == id
        {
            if e.kind == ev::MOUSE_MOVE {
                ui::want_cursor(abi::cursor::ARROW);
            }
            match launcher_event(&mut launcher, &apps, &e) {
                Some(LauncherAction::Close) => launcher.win = None,
                Some(LauncherAction::PinsChanged) => {
                    icons_on_desk = build_desktop_icons(&apps);
                    selected = None;
                    draw_desktop(&mut desk, &icons_on_desk, selected);
                    desk.present_all();
                }
                None => ui::show_cursor(id),
            }
            continue;
        }
        if e.window == desk.id() {
            desk.stamp(&mut e);
            match e.kind {
                ev::MOUSE_DOWN if e.code == abi::button::RIGHT => {
                    let hit = icons_on_desk.iter().position(|i| i.rect.contains(e.x, e.y));
                    if hit != selected {
                        selected = hit;
                        draw_desktop(&mut desk, &icons_on_desk, selected);
                        desk.present_all();
                    }
                    if desktop_menu(&e, hit.map(|i| &icons_on_desk[i].entry)) {
                        icons_on_desk = build_desktop_icons(&apps);
                        selected = None;
                        draw_desktop(&mut desk, &icons_on_desk, selected);
                        desk.present_all();
                    }
                }
                ev::MOUSE_DOWN => {
                    let hit = icons_on_desk.iter().position(|i| i.rect.contains(e.x, e.y));
                    if desk.is_double_click(&e)
                        && let Some(i) = hit
                    {
                        launch(&icons_on_desk[i].entry);
                    }
                    if hit != selected {
                        selected = hit;
                        draw_desktop(&mut desk, &icons_on_desk, selected);
                        desk.present_all();
                    }
                }
                ev::KEY_DOWN if e.code == key::ENTER => {
                    if let Some(i) = selected {
                        launch(&icons_on_desk[i].entry);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Right click on the desktop: Open or Remove from desktop for an icon; else
/// open the Terminal or Files, or Settings at Personalization or Display.
/// Returns true when the pinned icons changed.
fn desktop_menu(e: &Event, icon: Option<&AppEntry>) -> bool {
    if let Some(app) = icon {
        let open = alloc::format!("{}\tEnter", tr("Open"));
        let unpin = tr("Remove from desktop");
        match ui::popup_menu(e, &[&open, &unpin]) {
            Some(0) => launch(app),
            Some(1) => return set_pinned(&app.name, false),
            _ => {}
        }
        return false;
    }
    let items = [tr("Open Terminal"), tr("Open Files"), String::from("-"), tr("Personalize"), tr("Display settings")];
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    let (path, args): (&str, &[&str]) = match ui::popup_menu(e, &refs) {
        Some(0) => ("/sys/apps/terminal", &[]),
        Some(1) => ("/sys/apps/files", &[]),
        Some(3) => ("/sys/apps/settings", &[]),
        Some(4) => ("/sys/apps/settings", &["display"]),
        _ => return false,
    };
    if let Err(err) = rt::proc::spawn(path, args) {
        rt::println!("desktop: cannot start {}: {}", path, abi::err::name(err));
    }
    false
}

// ---- pinned desktop icons ----------------------------------------------------------------

/// The pinned apps in order: the saved list, or the defaults when nothing
/// was saved yet. Names that are not plain app names are skipped.
fn pins() -> Vec<String> {
    match rt::fs::read_to_string(PINS) {
        Ok(t) => t.lines().map(str::trim).filter(|n| valid_app_name(n)).map(String::from).collect(),
        Err(_) => DEFAULT_PINS.iter().map(|s| s.to_string()).collect(),
    }
}

fn valid_app_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.') && !n.starts_with('.')
}

/// Pin or unpin `name`; writes the list (new file, then rename). Returns
/// true when the list changed and was saved.
fn set_pinned(name: &str, on: bool) -> bool {
    let mut list = pins();
    let had = list.iter().any(|n| n == name);
    if had == on || !valid_app_name(name) {
        return false;
    }
    if on {
        list.push(name.to_string());
    } else {
        list.retain(|n| n != name);
    }
    let mut text = String::new();
    for n in &list {
        text.push_str(n);
        text.push('\n');
    }
    if !rt::fs::exists("/home/.desktop") && rt::fs::mkdir("/home/.desktop").is_err() {
        rt::println!("desktop: cannot save pinned apps");
        return false;
    }
    let tmp = alloc::format!("{PINS}.new");
    let saved = rt::fs::write(&tmp, text.as_bytes()).is_ok() && {
        let _ = rt::fs::remove(PINS);
        rt::fs::rename(&tmp, PINS).is_ok()
    };
    if !saved {
        rt::println!("desktop: cannot save pinned apps");
        return false;
    }
    rt::println!("desktop: {} {}", if on { "pinned" } else { "unpinned" }, name);
    true
}

fn apps_signature() -> u64 {
    let mut h = 0u64;
    for d in rt::fs::read_dir("/home/apps").unwrap_or_default() {
        for b in d.name().bytes() {
            h = h.wrapping_mul(31).wrapping_add(b as u64);
        }
        h = h.wrapping_add(d.size);
    }
    h
}

/// The pinned apps as icons, in columns from the top left (a new column
/// when one reaches the taskbar). Pins of apps that are not installed any
/// more are left out.
fn build_desktop_icons(apps: &[AppEntry]) -> Vec<DeskIcon> {
    let s = rt::win::screen_info();
    let bottom = s.height as i32 - abi::win::TASKBAR_H - 8;
    let mut v = Vec::new();
    let (mut x, mut y) = (14, 18);
    for w in pins() {
        let Some(a) = apps.iter().find(|a| a.name == w) else { continue };
        if y + 84 > bottom && y > 18 {
            x += 96;
            y = 18;
        }
        v.push(DeskIcon { entry: a.clone(), rect: Rect::new(x, y, 84, 84) });
        y += 92;
    }
    v
}

fn draw_desktop(desk: &mut Window, icons_v: &[DeskIcon], selected: Option<usize>) {
    let t = desk.theme;
    let mut c = desk.canvas();
    c.clear(0);
    for (i, d) in icons_v.iter().enumerate() {
        let r = d.rect;
        if selected == Some(i) {
            c.round_rect(r, 8, color::alpha(color::WHITE, 70));
            c.round_rect_outline(r, 8, color::alpha(color::WHITE, 140));
        }
        icons::draw(&mut c, d.entry.icon, r.x + 20, r.y + 8, 44);
        let title = ui::elide(&d.entry.title, r.w - 4);
        let tw = ui::measure(&title);
        let tx = r.x + (r.w - tw) / 2;
        // text with a soft shadow for legibility on any wallpaper
        ui::text(&mut c, tx + 1, r.y + 58, &title, color::alpha(color::BLACK, 160));
        ui::text(&mut c, tx, r.y + 57, &title, color::WHITE);
    }
    let _ = t;
}

// ---- launcher -------------------------------------------------------------------------

/// What a launcher event asks the desktop to do.
enum LauncherAction {
    Close,
    PinsChanged,
}

fn grid_bottom() -> i32 {
    lh() - FOOTER_H - 6
}

/// The visible part of the app grid.
fn grid_view() -> Rect {
    Rect::new(0, GRID_TOP, LW, grid_bottom() - GRID_TOP)
}

fn bar_rect() -> Rect {
    Rect::new(LW - 18, GRID_TOP + 4, 10, grid_bottom() - GRID_TOP - 8)
}

/// Cell `i` of the grid in content coordinates (before scrolling).
fn grid_cell(i: usize) -> Rect {
    let cw = (LW - 48) / COLS as i32;
    Rect::new(20 + (i % COLS) as i32 * cw, GRID_TOP + 6 + (i / COLS) as i32 * ROW_H, cw, ROW_H - 6)
}

fn content_height(n: usize) -> i32 {
    (n.div_ceil(COLS) as i32 * ROW_H + 12).max(0)
}

fn max_scroll(l: &Launcher) -> i32 {
    (content_height(l.filtered.len()) - grid_view().h).max(0)
}

impl Launcher {
    /// Cell `k` on screen, with the scroll applied.
    fn cell(&self, k: usize) -> Rect {
        let r = grid_cell(k);
        Rect::new(r.x, r.y - self.scroll, r.w, r.h)
    }

    /// The app under a point, if it is inside the visible grid.
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        if !grid_view().contains(x, y) || self.bar.rect.contains(x, y) && max_scroll(self) > 0 {
            return None;
        }
        (0..self.filtered.len()).find(|&k| self.cell(k).contains(x, y))
    }

    /// Glide to `target` (clamped); the animation timer moves the grid there.
    fn scroll_to(&mut self, target: i32) {
        self.target = target.clamp(0, max_scroll(self));
        if self.target != self.scroll {
            rt::win::timer_set(ANIM_TIMER, ANIM_MS);
        }
    }

    /// Scroll just enough that cell `k` is fully visible.
    fn reveal(&mut self, k: usize) {
        let r = grid_cell(k);
        let v = grid_view();
        if r.y - self.target < v.y {
            self.scroll_to(r.y - v.y - 6);
        } else if r.bottom() - self.target > v.bottom() {
            self.scroll_to(r.bottom() - v.bottom() + 6);
        }
    }
}

/// One animation step: a third of the way left (ease-out), at least 2 px.
fn animate(l: &mut Launcher) {
    let d = l.target - l.scroll;
    if d.abs() <= 2 {
        l.scroll = l.target;
        rt::win::timer_set(ANIM_TIMER, 0);
        rt::println!("desktop: start menu scrolled to {}", l.scroll);
        return;
    }
    let step = d / 3;
    l.scroll += if step == 0 { d.signum() * 2 } else { step };
}

fn power_rect() -> Rect {
    Rect::new(LW - 64, lh() - FOOTER_H + 16, 40, 40)
}

/// The search field drawn inside the launcher's search pill.
fn search_box() -> TextBox {
    let mut t = TextBox::new(SEARCH.x + 40, SEARCH.y + 3, SEARCH.w - 52, SEARCH.h - 6).with_placeholder(&tr("Type to search apps"));
    t.flat = true;
    t
}

fn open_launcher(l: &mut Launcher, apps: &[AppEntry]) {
    let s = rt::win::screen_info();
    let x = (s.width as i32 - LW) / 2;
    let y = s.height as i32 - abi::win::TASKBAR_H - lh() - 8;
    let w = Window::with_flags(&tr("Start"), x, y, LW, lh(), win::BORDERLESS | win::POPUP | win::TOPMOST | win::NO_TASKBAR | win::GLASS);
    l.win = Some(w);
    l.search = search_box();
    l.search.focused = true;
    l.hover = None;
    l.sel = None;
    l.scroll = 0;
    l.target = 0;
    l.bar = ui::ScrollBar::new(bar_rect());
    l.power_menu = ui::Menu::new(&[&tr("Lock"), &tr("Restart"), &tr("Shut down")]);
    render_launcher(l, apps);
    rt::println!("desktop: start menu with {} apps", apps.len());
}

fn filter(l: &mut Launcher, apps: &[AppEntry]) {
    let q = l.search.text().to_lowercase();
    l.filtered = (0..apps.len()).filter(|&i| q.is_empty() || apps[i].title.to_lowercase().contains(&q) || apps[i].name.contains(&q)).collect();
    if l.sel.is_some_and(|s| s >= l.filtered.len()) {
        l.sel = None;
    }
    l.target = l.target.clamp(0, max_scroll(l));
    l.scroll = l.scroll.clamp(0, max_scroll(l));
}

fn render_launcher(l: &mut Launcher, apps: &[AppEntry]) {
    filter(l, apps);
    l.bar.total = content_height(l.filtered.len());
    l.bar.page = grid_view().h;
    l.bar.pos = l.scroll;
    let maxs = max_scroll(l);
    let Some(w) = l.win.as_mut() else { return };
    let t = w.theme;
    let (lw, lhh) = (LW, lh());
    let mut c = w.canvas();
    // Frosted panel (the window server blurs what is behind it).
    c.clear(color::TRANSPARENT);
    let panel = Rect::new(0, 0, lw, lhh);
    c.round_rect(panel, 20, if t.dark { color::alpha(color::hex(0x1b1c21), 200) } else { color::alpha(color::hex(0xf7f5f2), 214) });
    c.round_rect_outline(panel, 20, if t.dark { color::alpha(color::WHITE, 30) } else { color::alpha(color::WHITE, 190) });
    // Search pill
    c.round_rect(SEARCH, 22, if t.dark { color::alpha(color::WHITE, 18) } else { color::alpha(color::WHITE, 230) });
    c.round_rect_outline(SEARCH, 22, if t.dark { color::alpha(color::WHITE, 36) } else { color::alpha(color::BLACK, 26) });
    ui::icons::draw_tinted(&mut c, Icon::Search, SEARCH.x + 16, SEARCH.y + 12, 20, t.text2);
    l.search.draw(&mut c, &t);
    let header = if l.search.text().is_empty() { tr("All apps") } else { tr("Best matches") };
    ui::text_styled(&mut c, 30, 88, &header, 13.0, Style::Bold, t.text);
    let count = alloc::format!("{}", l.filtered.len());
    ui::text_styled(&mut c, lw - 30 - ui::measure(&count), 88, &count, 12.0, Style::Regular, t.text2);
    // The grid, clipped to its view; only rows that show are drawn.
    let view = grid_view();
    let old = c.clip();
    c.set_clip(view.intersect(&old));
    let first = (l.scroll / ROW_H) as usize * COLS;
    for k in first..l.filtered.len() {
        let r = grid_cell(k);
        let r = Rect::new(r.x, r.y - l.scroll, r.w, r.h);
        if r.y > view.bottom() {
            break;
        }
        let picked = l.hover == Some(k) || l.sel == Some(k);
        if picked {
            c.round_rect(r.inset(4), 14, if t.dark { color::alpha(color::WHITE, 20) } else { color::alpha(color::WHITE, 190) });
        }
        if l.sel == Some(k) {
            c.round_rect_outline(r.inset(4), 14, color::alpha(t.accent, 200));
        }
        let a = &apps[l.filtered[k]];
        icons::draw(&mut c, a.icon, r.x + (r.w - 56) / 2, r.y + 8, 56);
        let title = ui::elide(&a.title, r.w - 10);
        let tw = ui::measure(&title);
        ui::text(&mut c, r.x + (r.w - tw) / 2, r.y + 70, &title, t.text);
    }
    c.set_clip(old);
    // Soft edges where rows scroll under the header and the footer.
    let bg = if t.dark { color::hex(0x1b1c21) } else { color::hex(0xf7f5f2) };
    if l.scroll > 0 {
        for i in 0..10 {
            c.hline(12, view.y + i, lw - 24, color::alpha(bg, (150 - i * 15) as u8));
        }
    }
    if l.scroll < maxs {
        for i in 0..10 {
            c.hline(12, view.bottom() - 1 - i, lw - 24, color::alpha(bg, (150 - i * 15) as u8));
        }
    }
    l.bar.draw(&mut c, &t);
    if l.filtered.is_empty() {
        let msg = tr("No apps match your search");
        ui::text_center(&mut c, Rect::new(0, 120, lw, 60), &msg, t.text2);
    }
    // Footer: account + power
    let fy = lhh - FOOTER_H;
    c.hline(20, fy, lw - 40, if t.dark { color::alpha(color::WHITE, 22) } else { color::alpha(color::BLACK, 18) });
    icons::draw(&mut c, Icon::Logo, 24, fy + 16, 40);
    ui::text_styled(&mut c, 74, fy + 18, "Ochre", 14.0, Style::Bold, t.text);
    let info = rt::sysinfo();
    let sub = alloc::format!("{} · {} CPU · {} MB", if info.arch == 1 { "x86_64" } else { "AArch64" }, info.ncpu, info.total_mem >> 20);
    ui::text_styled(&mut c, 74, fy + 40, &sub, 11.0, Style::Regular, t.text2);
    let pr = power_rect();
    if l.power_hover {
        c.circle(pr.x + pr.w / 2, pr.y + pr.h / 2, pr.w / 2, if t.dark { color::alpha(color::WHITE, 24) } else { color::alpha(color::BLACK, 16) });
    }
    ui::icons::draw_tinted(&mut c, Icon::Power, pr.x + 10, pr.y + 10, 20, t.text);
    l.power_menu.draw(&mut c, &t);
    w.invalidate_all();
    w.present();
}

/// Right click on an app in the launcher: Open, Pin to / Remove from desktop.
fn app_menu(e: &Event, app: &AppEntry) -> Option<LauncherAction> {
    let pinned = pins().contains(&app.name);
    let open = tr("Open");
    let pin = if pinned { tr("Remove from desktop") } else { tr("Pin to desktop") };
    match ui::popup_menu(e, &[&open, &pin]) {
        Some(0) => {
            launch(app);
            Some(LauncherAction::Close)
        }
        Some(1) if set_pinned(&app.name, !pinned) => Some(LauncherAction::PinsChanged),
        _ => None,
    }
}

/// Move the keyboard choice by `d` cells.
fn step_selection(l: &mut Launcher, d: i32) {
    let n = l.filtered.len() as i32;
    if n == 0 {
        return;
    }
    let k = match l.sel {
        None => 0,
        Some(s) => (s as i32 + d).clamp(0, n - 1),
    } as usize;
    l.sel = Some(k);
    l.reveal(k);
}

/// Handle an event for the launcher window; `None` keeps it open as it is.
fn launcher_event(l: &mut Launcher, apps: &[AppEntry], e: &Event) -> Option<LauncherAction> {
    if e.kind == ev::CLOSE {
        return Some(LauncherAction::Close);
    }
    let (consumed, choice) = l.power_menu.event(e);
    match choice {
        Some(0) => {
            rt::win::lock_screen();
            return Some(LauncherAction::Close);
        }
        Some(1) => rt::reboot(),
        Some(2) => rt::shutdown(),
        _ => {}
    }
    if consumed {
        render_launcher(l, apps);
        return None;
    }
    // Arrow keys choose an app (left and right only while the search is
    // empty, otherwise they move the text cursor).
    if e.kind == ev::KEY_DOWN {
        let empty = l.search.text().is_empty();
        let d = match e.code {
            key::UP => Some(-(COLS as i32)),
            key::DOWN => Some(COLS as i32),
            key::LEFT if empty => Some(-1),
            key::RIGHT if empty => Some(1),
            _ => None,
        };
        if let Some(d) = d {
            step_selection(l, d);
            render_launcher(l, apps);
            return None;
        }
    }
    if l.bar.event(e) {
        l.scroll = l.bar.pos;
        l.target = l.bar.pos;
        render_launcher(l, apps);
        return None;
    }
    if l.search.event(e) {
        l.hover = None;
        l.sel = None;
        l.scroll = 0;
        l.target = 0;
        render_launcher(l, apps);
        return None;
    }
    match e.kind {
        ev::WHEEL => {
            // One notch moves one row, gliding there.
            l.scroll_to(l.target + e.code as i32 * ROW_H);
            l.hover = None;
        }
        ev::MOUSE_MOVE => {
            let h = l.hit(e.x, e.y);
            let ph = power_rect().contains(e.x, e.y);
            if h != l.hover || ph != l.power_hover {
                l.hover = h;
                l.power_hover = ph;
                render_launcher(l, apps);
            }
        }
        ev::MOUSE_DOWN if e.code == abi::button::RIGHT => {
            if let Some(k) = l.hit(e.x, e.y) {
                let app = apps[l.filtered[k]].clone();
                let r = app_menu(e, &app);
                render_launcher(l, apps);
                return r;
            }
        }
        ev::MOUSE_DOWN => {
            if power_rect().contains(e.x, e.y) {
                l.power_menu.open_at(power_rect().x - 120, power_rect().y - 112, LW, lh());
                render_launcher(l, apps);
                return None;
            }
            if let Some(k) = l.hit(e.x, e.y) {
                launch(&apps[l.filtered[k]]);
                return Some(LauncherAction::Close);
            }
        }
        ev::KEY_DOWN => {
            if e.code == key::ESCAPE {
                return Some(LauncherAction::Close);
            }
            if e.code == key::ENTER
                && let Some(&i) = l.sel.and_then(|s| l.filtered.get(s)).or(l.filtered.first())
            {
                launch(&apps[i]);
                return Some(LauncherAction::Close);
            }
        }
        _ => {}
    }
    None
}
