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
}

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
    let mut launcher = Launcher { win: None, search: search_box(), hover: None, power_hover: false, power_menu: ui::Menu::new(&[]), filtered: Vec::new() };
    let mut last_apps_sig = apps_signature();
    let mut panel: Option<panels::Panel> = None;
    rt::win::timer_set(1, 2000);
    draw_desktop(&mut desk, &icons_on_desk, selected);
    desk.present_all();
    rt::println!("desktop: ready");

    loop {
        let Some(mut e) = rt::win::event_wait(None) else { continue };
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
        if let Some(id) = lid
            && e.window == id
        {
            if e.kind == ev::MOUSE_MOVE {
                ui::want_cursor(abi::cursor::ARROW);
            }
            if !launcher_event(&mut launcher, &apps, &e) {
                launcher.win = None;
            } else {
                ui::show_cursor(id);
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
                    desktop_menu(&e, hit.map(|i| &icons_on_desk[i].entry));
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

/// Right click on the desktop: Open for an icon; else open the Terminal or
/// Files, or Settings at Personalization or Display.
fn desktop_menu(e: &Event, icon: Option<&AppEntry>) {
    if let Some(app) = icon {
        let open = alloc::format!("{}\tEnter", tr("Open"));
        if ui::popup_menu(e, &[&open]) == Some(0) {
            launch(app);
        }
        return;
    }
    let items = [tr("Open Terminal"), tr("Open Files"), String::from("-"), tr("Personalize"), tr("Display settings")];
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    let (path, args): (&str, &[&str]) = match ui::popup_menu(e, &refs) {
        Some(0) => ("/sys/apps/terminal", &[]),
        Some(1) => ("/sys/apps/files", &[]),
        Some(3) => ("/sys/apps/settings", &[]),
        Some(4) => ("/sys/apps/settings", &["display"]),
        _ => return,
    };
    if let Err(err) = rt::proc::spawn(path, args) {
        rt::println!("desktop: cannot start {}: {}", path, abi::err::name(err));
    }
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

fn build_desktop_icons(apps: &[AppEntry]) -> Vec<DeskIcon> {
    let wanted = ["files", "terminal", "browser", "notepad", "settings"];
    let mut v = Vec::new();
    let mut y = 18;
    for w in wanted {
        if let Some(a) = apps.iter().find(|a| a.name == w) {
            v.push(DeskIcon { entry: a.clone(), rect: Rect::new(14, y, 84, 84) });
            y += 92;
        }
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
        let tw = ui::measure(&d.entry.title);
        let tx = r.x + (r.w - tw) / 2;
        // text with a soft shadow for legibility on any wallpaper
        ui::text(&mut c, tx + 1, r.y + 58, &d.entry.title, color::alpha(color::BLACK, 160));
        ui::text(&mut c, tx, r.y + 57, &d.entry.title, color::WHITE);
    }
    let _ = t;
}

// ---- launcher -------------------------------------------------------------------------

fn grid_rect(i: usize) -> Rect {
    let cols = 6;
    let cw = (LW - 40) / cols;
    Rect::new(20 + (i as i32 % cols) * cw, 116 + (i as i32 / cols) * 104, cw, 98)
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
    l.power_menu = ui::Menu::new(&[&tr("Restart"), &tr("Shut down")]);
    render_launcher(l, apps);
}

fn filter(l: &mut Launcher, apps: &[AppEntry]) {
    let q = l.search.text().to_lowercase();
    l.filtered = (0..apps.len()).filter(|&i| q.is_empty() || apps[i].title.to_lowercase().contains(&q) || apps[i].name.contains(&q)).collect();
}

fn render_launcher(l: &mut Launcher, apps: &[AppEntry]) {
    filter(l, apps);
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
    let grid_bottom = lhh - FOOTER_H - 6;
    for (k, &i) in l.filtered.iter().enumerate() {
        let r = grid_rect(k);
        if r.bottom() > grid_bottom {
            break;
        }
        if l.hover == Some(k) {
            c.round_rect(r.inset(4), 14, if t.dark { color::alpha(color::WHITE, 20) } else { color::alpha(color::WHITE, 190) });
        }
        let a = &apps[i];
        icons::draw(&mut c, a.icon, r.x + (r.w - 56) / 2, r.y + 8, 56);
        let title = &a.title;
        let tw = ui::measure(title).min(r.w - 8);
        let old = c.clip();
        c.set_clip(Rect::new(r.x + 4, r.y, r.w - 8, r.h).intersect(&old));
        ui::text(&mut c, r.x + (r.w - tw) / 2, r.y + 70, title, t.text);
        c.set_clip(old);
    }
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

/// Returns false to close the launcher.
fn launcher_event(l: &mut Launcher, apps: &[AppEntry], e: &Event) -> bool {
    if e.kind == ev::CLOSE {
        return false;
    }
    let (consumed, choice) = l.power_menu.event(e);
    if let Some(i) = choice {
        if i == 0 {
            rt::reboot();
        } else {
            rt::shutdown();
        }
    }
    if consumed {
        render_launcher(l, apps);
        return true;
    }
    if l.search.event(e) {
        l.hover = None;
        render_launcher(l, apps);
        return true;
    }
    match e.kind {
        ev::MOUSE_MOVE => {
            let h = (0..l.filtered.len()).find(|&k| grid_rect(k).contains(e.x, e.y));
            let ph = power_rect().contains(e.x, e.y);
            if h != l.hover || ph != l.power_hover {
                l.hover = h;
                l.power_hover = ph;
                render_launcher(l, apps);
            }
        }
        ev::MOUSE_DOWN => {
            if power_rect().contains(e.x, e.y) {
                l.power_menu.open_at(power_rect().x - 120, power_rect().y - 80, LW, lh());
                render_launcher(l, apps);
                return true;
            }
            if let Some(k) = (0..l.filtered.len()).find(|&k| grid_rect(k).contains(e.x, e.y)) {
                launch(&apps[l.filtered[k]]);
                return false;
            }
        }
        ev::KEY_DOWN => {
            if e.code == key::ESCAPE {
                return false;
            }
            if e.code == key::ENTER
                && let Some(&i) = l.filtered.first()
            {
                launch(&apps[i]);
                return false;
            }
        }
        _ => {}
    }
    true
}
