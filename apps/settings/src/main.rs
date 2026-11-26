//! Settings: personalisation (theme, accent, wallpaper, effects), display
//! resolution, sound, network status, date & time, language & keyboard,
//! mouse and system information. Changes apply immediately and persist in
//! /home/settings.ini. `settings <page>` opens a page directly
//! (personalization, display, sound, network, time, language, mouse, about).
//! About has a button that opens Repair & Recovery.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, config, ev};
use ui::{Button, Icon, ListEvent, ListItem, ListView, NavList, Segmented, Slider, Style, Toggle, Window, color, dialog, tr};

rt::entry!(main);

const W: i32 = 960;
const H: i32 = 640;
const NAV_W: i32 = 248;
const PAD: i32 = 32;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Personalization,
    Display,
    Sound,
    Network,
    Time,
    Language,
    Mouse,
    About,
}

const PAGES: [Page; 8] = [Page::Personalization, Page::Display, Page::Sound, Page::Network, Page::Time, Page::Language, Page::Mouse, Page::About];

fn page_info(p: Page) -> (Icon, &'static str) {
    match p {
        Page::Personalization => (Icon::Paint, "Personalization"),
        Page::Display => (Icon::Image, "Display"),
        Page::Sound => (Icon::Music, "Sound"),
        Page::Network => (Icon::Browser, "Network"),
        Page::Time => (Icon::TaskManager, "Date & time"),
        Page::Language => (Icon::Document, "Language & keyboard"),
        Page::Mouse => (Icon::App, "Mouse"),
        Page::About => (Icon::Info, "About"),
    }
}

const TIMEZONES: [(i64, &str); 24] = [
    (-600, "Honolulu"),
    (-480, "Los Angeles, Vancouver"),
    (-360, "Mexico City, Chicago"),
    (-300, "New York, Toronto"),
    (-180, "São Paulo, Buenos Aires"),
    (0, "London, Lisbon, UTC"),
    (60, "Paris, Berlin, Rome"),
    (120, "Athens, Cairo, Helsinki"),
    (180, "Moscow, Istanbul, Riyadh"),
    (240, "Dubai"),
    (300, "Karachi, Tashkent"),
    (330, "New Delhi, Mumbai"),
    (345, "Kathmandu"),
    (360, "Dhaka, Almaty"),
    (390, "Yangon"),
    (420, "Bangkok, Hanoi, Jakarta"),
    (480, "Singapore, Beijing, Perth"),
    (540, "Tokyo, Seoul"),
    (570, "Adelaide, Darwin"),
    (600, "Sydney, Melbourne"),
    (660, "Nouméa"),
    (720, "Auckland, Fiji"),
    (780, "Nukuʻalofa"),
    (840, "Kiritimati"),
];

/// Offered display sizes. Widths are multiples of 8 (the Bochs/QEMU standard VGA
/// refuses others, so 1360 rather than 1366); 16:9 first in each size class.
const RESOLUTIONS: [(u32, u32); 10] =
    [(1024, 768), (1280, 720), (1280, 800), (1360, 768), (1440, 900), (1600, 900), (1680, 1050), (1920, 1080), (1920, 1200), (2560, 1440)];
/// The default (16:9).
const RECOMMENDED: (u32, u32) = (1600, 900);

/// Wallpaper preview from /sys/wallpapers/<name>-thumb.png, scaled to w x h.
fn thumbnail(kind: i64, w: i32, h: i32) -> Vec<u64> {
    let name = gfx::wallpaper::NAMES[kind as usize].to_ascii_lowercase();
    let mut out = alloc::vec![color::hex(0x888888); (w * h) as usize];
    if let Some((iw, ih, px)) = rt::fs::read(&alloc::format!("/sys/wallpapers/{}-thumb.png", name)).ok().and_then(|d| image::decode_png64(&d).ok()) {
        let mut c = gfx::Canvas::new(&mut out, w, h, w);
        c.blit_scaled(&px, iw as i32, ih as i32, Rect::new(0, 0, w, h), false);
    }
    out
}

fn tz_label(off: i64, city: &str) -> String {
    let sign = if off < 0 { '-' } else { '+' };
    format!("(UTC{}{:02}:{:02})  {}", sign, off.abs() / 60, off.abs() % 60, city)
}

fn cstr(b: &[u8]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

struct Thumb {
    rect: Rect,
    px: Vec<u64>,
    kind: i64,
}

struct App {
    page: Page,
    nav: NavList,
    // personalization
    mode: Segmented,
    accent_rects: Vec<Rect>,
    thumbs: Vec<Thumb>,
    browse: Button,
    effects: Toggle,
    // display
    res_list: ListView,
    res_msg: String,
    // sound
    volume: Slider,
    test_sound: Button,
    // time
    tz_list: ListView,
    // language
    lang: Segmented,
    // mouse
    speed: Slider,
    // about
    recovery: Button,
    hover_accent: Option<usize>,
    hover_thumb: Option<usize>,
}

fn content() -> Rect {
    Rect::new(NAV_W + PAD, 92, W - NAV_W - PAD * 2, H - 92 - PAD)
}

impl App {
    fn new() -> App {
        let c = content();
        let items = PAGES
            .iter()
            .map(|p| {
                let (i, s) = page_info(*p);
                (i, tr(s))
            })
            .collect();
        let theme_v = rt::config_get(config::THEME);
        let mut thumbs = Vec::new();
        for k in 0..gfx::wallpaper::NAMES.len() as i64 {
            let i = k as i32;
            let r = Rect::new(c.x + 16 + (i % 4) * 152, c.y + 184 + (i / 4) * 116, 140, 88);
            thumbs.push(Thumb { rect: r, px: thumbnail(k, r.w, r.h), kind: k });
        }
        let mut res_list = ListView::new(Rect::new(c.x + 16, c.y + 96, c.w - 32, 8 * 38));
        res_list.row_h = 38;
        let mut tz_list = ListView::new(Rect::new(c.x + 16, c.y + 104, c.w - 32, c.h - 120));
        tz_list.items = TIMEZONES.iter().map(|(o, c)| ListItem::new(&tz_label(*o, c))).collect();
        let tz = rt::config_get(config::TZ_OFFSET);
        tz_list.selected = TIMEZONES.iter().position(|t| t.0 == tz);
        if let Some(i) = tz_list.selected {
            tz_list.ensure_visible(i);
        }
        let mut app = App {
            page: Page::Personalization,
            nav: NavList::new(Rect::new(12, 92, NAV_W - 24, H - 100), items),
            mode: Segmented::new(Rect::new(c.right() - 16 - 220, c.y + 20, 220, 34), &[&tr("Light"), &tr("Dark")], (theme_v & 1) as usize),
            accent_rects: (0..gfx::ACCENTS.len() as i32).map(|i| Rect::new(c.right() - 16 - (gfx::ACCENTS.len() as i32 - i) * 40, c.y + 84, 30, 30)).collect(),
            thumbs,
            browse: Button::new(c.right() - 16 - 170, c.y + 140, 170, 32, &tr("Browse photos…")).with_icon(Icon::Folder),
            effects: Toggle::new(c.right() - 16 - 52, 0, "", rt::config_get(config::EFFECTS) != 0),
            res_list,
            res_msg: String::new(),
            volume: Slider::new(Rect::new(c.x + 64, c.y + 92, c.w - 160, 28), 0, 100, rt::config_get(config::VOLUME) as i32),
            test_sound: Button::new(c.x + 16, c.y + 150, 140, 34, &tr("Test sound")).with_icon(Icon::Play),
            tz_list,
            lang: Segmented::new(Rect::new(c.right() - 16 - 220, c.y + 20, 220, 34), &["English", "ไทย"], ui::lang() as usize),
            speed: Slider::new(Rect::new(c.x + 16, c.y + 80, c.w - 32, 28), 1, 10, rt::config_get(config::MOUSE_SPEED).clamp(1, 10) as i32),
            recovery: Button::new(c.right() - 16 - 200, c.y + 44, 200, 34, &tr("Repair & recovery")).with_icon(Icon::Recovery),
            hover_accent: None,
            hover_thumb: None,
        };
        app.effects.rect.y = app.effects_row().y + 20;
        app.fill_resolutions();
        app
    }

    /// The "Transparency & animation effects" row, below the Background card.
    /// Fixed by the layout: drawing must never move it (it used to slide down
    /// 4 pixels on every redraw until it left the window).
    fn effects_row(&self) -> Rect {
        let cr = content();
        let rows = (self.thumbs.len() as i32 + 3) / 4;
        Rect::new(cr.x, cr.y + 132 + 52 + rows * 116 + 14, cr.w, 66)
    }

    fn fill_resolutions(&mut self) {
        let si = rt::win::screen_info();
        let cur = (si.width, si.height);
        self.res_list.items = RESOLUTIONS
            .iter()
            .map(|&(w, h)| {
                let mut it = ListItem::new(&format!("{} × {}", w, h));
                if (w, h) == cur {
                    it.detail = tr("Current");
                }
                if (w, h) == RECOMMENDED {
                    it.extra = tr("Recommended");
                }
                it
            })
            .collect();
        if !RESOLUTIONS.contains(&cur) {
            let mut it = ListItem::new(&format!("{} × {}", cur.0, cur.1));
            it.detail = tr("Current");
            self.res_list.items.insert(0, it);
        }
        self.res_list.cols = (self.res_list.rect.w - 260, self.res_list.rect.w - 130);
        self.res_list.rect.h = self.res_list.items.len() as i32 * 38 + 4;
    }

    fn set(&mut self, name: &str, v: i64) -> bool {
        match rt::settings::set(name, v) {
            Ok(()) => true,
            Err(e) => {
                dialog::error(&tr("Settings"), &format!("{}: {}", tr("Cannot apply setting"), abi::err::name(e)));
                false
            }
        }
    }

    fn event(&mut self, win: &mut Window, e: &Event) {
        if self.nav.event(e) {
            self.page = PAGES[self.nav.selected];
            if self.page == Page::Display {
                self.fill_resolutions();
            }
        }
        match self.page {
            Page::Personalization => {
                if self.mode.event(e) {
                    let v = (rt::config_get(config::THEME) & !1) | self.mode.selected as i64;
                    self.set("theme", v);
                }
                if e.kind == ev::MOUSE_MOVE {
                    self.hover_accent = self.accent_rects.iter().position(|r| r.contains(e.x, e.y));
                    self.hover_thumb = self.thumbs.iter().position(|t| t.rect.contains(e.x, e.y));
                }
                if e.kind == ev::MOUSE_DOWN {
                    if let Some(i) = self.accent_rects.iter().position(|r| r.contains(e.x, e.y)) {
                        let v = (rt::config_get(config::THEME) & 1) | (i as i64) << 4;
                        self.set("theme", v);
                    }
                    if let Some(t) = self.thumbs.iter().find(|t| t.rect.contains(e.x, e.y)) {
                        let k = t.kind;
                        self.set("wallpaper", k);
                    }
                }
                if self.browse.event(e)
                    && let Some(p) = dialog::open_file(&tr("Choose a picture"), "/home/Pictures", &["png", "bmp"])
                {
                    let ok = match rt::fs::read(&p) {
                        Ok(data) if image::decode(&data).is_ok() => {
                            let dst = if p.to_ascii_lowercase().ends_with(".bmp") { "/home/wallpaper.bmp" } else { "/home/wallpaper.png" };
                            let _ = rt::fs::remove(if dst.ends_with("png") { "/home/wallpaper.bmp" } else { "/home/wallpaper.png" });
                            rt::fs::write(dst, &data).is_ok()
                        }
                        _ => false,
                    };
                    if ok {
                        self.set("wallpaper", 100);
                        rt::win::wm_config(3, 0);
                    } else {
                        dialog::error(&tr("Settings"), &tr("This picture cannot be used as a wallpaper."));
                    }
                }
                if self.effects.event(e) {
                    let v = self.effects.on as i64;
                    self.set("effects", v);
                }
            }
            Page::Display => {
                let dbl = win.is_double_click(e);
                if let ListEvent::Selected(i) | ListEvent::Activated(i) = self.res_list.event(e, dbl) {
                    let label = self.res_list.items[i].text.clone();
                    let mut parts = label.split(" × ");
                    let w: i64 = parts.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
                    let h: i64 = parts.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
                    match rt::config_set(config::RESOLUTION, (w << 16) | h) {
                        Ok(()) => {
                            rt::settings::store("resolution", (w << 16) | h);
                            self.res_msg = String::new();
                        }
                        Err(_) => {
                            self.res_msg = format!(
                                "{} {}",
                                tr("This display cannot use {size}.").replace("{size}", &format!("{} × {}", w, h)),
                                tr("Choose another size. (A plain firmware framebuffer cannot change size at all.)")
                            )
                        }
                    }
                    self.fill_resolutions();
                }
            }
            Page::Sound => {
                if self.volume.event(e) {
                    let v = self.volume.value as i64;
                    let _ = rt::config_set(config::VOLUME, v);
                    if e.kind == ev::MOUSE_UP {
                        rt::settings::store("volume", v);
                    }
                }
                if e.kind == ev::MOUSE_UP && self.volume.rect.contains(e.x, e.y) {
                    rt::settings::store("volume", self.volume.value as i64);
                }
                if self.test_sound.event(e) {
                    play_test_tone();
                }
            }
            Page::Time => {
                let dbl = win.is_double_click(e);
                if let ListEvent::Selected(i) | ListEvent::Activated(i) = self.tz_list.event(e, dbl) {
                    self.set("timezone", TIMEZONES[i].0);
                }
            }
            Page::Language => {
                if self.lang.event(e) {
                    let v = self.lang.selected as i64;
                    self.set("language", v);
                }
            }
            Page::Mouse => {
                if self.speed.event(e) {
                    let v = self.speed.value as i64;
                    let _ = rt::config_set(config::MOUSE_SPEED, v);
                    rt::settings::store("mouse_speed", v);
                }
            }
            Page::About => {
                if self.recovery.event(e)
                    && let Err(e) = rt::proc::spawn("recovery", &[])
                {
                    dialog::error(&tr("Settings"), &format!("{}: {}", tr("Cannot start app"), abi::err::name(e)));
                }
            }
            _ => {}
        }
        if e.kind == ev::SETTINGS_CHANGED {
            // Translations may have changed: rebuild the labels.
            let keep = (self.page, self.nav.selected);
            *self = App::new();
            self.page = keep.0;
            self.nav.selected = keep.1;
        }
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(color::TRANSPARENT);
        // Glass sidebar, solid content pane.
        let pane = Rect::new(NAV_W, 0, W - NAV_W, H);
        c.fill_rect(Rect::new(0, 0, NAV_W, H), color::alpha(t.bg, if t.dark { 120 } else { 110 }));
        c.fill_rect(pane, color::alpha(t.bg, 245));
        // Profile header in the sidebar.
        ui::icons::draw(&mut c, Icon::Logo, 20, 22, 44);
        ui::text_styled(&mut c, 76, 24, "Ochre", 16.0, Style::Bold, t.text);
        ui::text(&mut c, 76, 46, &tr("Local account"), t.text2);
        self.nav.draw(&mut c, &t);
        let (_, title) = page_info(self.page);
        ui::text_styled(&mut c, NAV_W + PAD, 30, &tr(title), 26.0, Style::Bold, t.text);
        let cr = content();
        match self.page {
            Page::Personalization => {
                let r1 = Rect::new(cr.x, cr.y, cr.w, 66);
                ui::card(&mut c, &t, r1, None);
                row_label(&mut c, &t, r1, &tr("Choose your mode"), &tr("Change the colours of apps and windows"));
                self.mode.draw(&mut c, &t);
                let r2 = Rect::new(cr.x, cr.y + 74, cr.w, 50);
                ui::card(&mut c, &t, r2, None);
                ui::text(&mut c, r2.x + 16, r2.y + (r2.h - ui::line_height()) / 2, &tr("Accent colour"), t.text);
                let cur_accent = ((rt::config_get(config::THEME) >> 4) & 0xf) as usize;
                for (i, r) in self.accent_rects.iter().enumerate() {
                    let r = r.offset(0, -4);
                    let col = color::hex(gfx::ACCENTS[i].1);
                    if i == cur_accent {
                        c.ring(r.x + r.w / 2, r.y + r.h / 2, r.w / 2 + 3, 2, t.text);
                    } else if self.hover_accent == Some(i) {
                        c.ring(r.x + r.w / 2, r.y + r.h / 2, r.w / 2 + 3, 2, t.text2);
                    }
                    c.circle(r.x + r.w / 2, r.y + r.h / 2, r.w / 2 - 1, col);
                }
                let rows = (self.thumbs.len() as i32 + 3) / 4;
                let r3 = Rect::new(cr.x, cr.y + 132, cr.w, 52 + rows * 116 + 8);
                ui::card(&mut c, &t, r3, Some(&tr("Background")));
                let cur_wp = rt::config_get(config::WALLPAPER);
                for (i, th) in self.thumbs.iter().enumerate() {
                    let r = th.rect;
                    c.shadow(r, 8, 8, 2, color::alpha(color::BLACK, 60));
                    // Rounded thumbnail: draw then mask corners with the card colour.
                    c.blit_rounded(&th.px, r.w, r.h, r.x, r.y, 8);
                    if th.kind == cur_wp {
                        c.round_rect_outline(r.offset(-3, -3).grow(6, 6), 10, t.accent);
                        c.round_rect_outline(r.offset(-2, -2).grow(4, 4), 9, t.accent);
                    } else if self.hover_thumb == Some(i) {
                        c.round_rect_outline(r.offset(-2, -2).grow(4, 4), 9, t.text2);
                    }
                    ui::text(&mut c, r.x, r.bottom() + 6, &tr(gfx::wallpaper::NAMES[i]), t.text2);
                }
                self.browse.draw(&mut c, &t);
                if cur_wp >= 100 {
                    let s = tr("Using your picture");
                    ui::text(&mut c, self.browse.rect.x - ui::measure(&s) - 14, self.browse.rect.y + 8, &s, t.accent);
                }
                let r4 = self.effects_row();
                ui::card(&mut c, &t, r4, None);
                row_label(&mut c, &t, r4, &tr("Transparency & animation effects"), &tr("Glass windows, blur and motion"));
                self.effects.draw(&mut c, &t);
            }
            Page::Display => {
                let si = rt::win::screen_info();
                let r1 = Rect::new(cr.x, cr.y, cr.w, 66);
                ui::card(&mut c, &t, r1, None);
                row_label(&mut c, &t, r1, &tr("Display resolution"), &format!("{} × {} · 64-bit colour (16 bits per channel)", si.width, si.height));
                let r2 = Rect::new(cr.x, cr.y + 76, cr.w, self.res_list.rect.h + 40);
                ui::card(&mut c, &t, r2, None);
                self.res_list.draw(&mut c, &t);
                if !self.res_msg.is_empty() {
                    let mut y = r2.bottom() + 14;
                    for line in wrap_simple(&self.res_msg, cr.w) {
                        ui::text(&mut c, cr.x + 4, y, &line, t.text2);
                        y += ui::line_height() + 2;
                    }
                }
            }
            Page::Sound => {
                let info = rt::audio::info();
                let r1 = Rect::new(cr.x, cr.y, cr.w, 66);
                ui::card(&mut c, &t, r1, None);
                let dev =
                    if info.present != 0 { format!("{} · {} Hz · {} ch", cstr(&info.driver), info.rate, info.channels) } else { tr("No audio device found") };
                row_label(&mut c, &t, r1, &tr("Output device"), &dev);
                let r2 = Rect::new(cr.x, cr.y + 76, cr.w, 120);
                ui::card(&mut c, &t, r2, None);
                ui::icons::draw_tinted(&mut c, Icon::Volume, r2.x + 18, self.volume.rect.y + 2, 24, t.text);
                self.volume.draw(&mut c, &t);
                ui::text_styled(&mut c, self.volume.rect.right() + 20, self.volume.rect.y + 5, &format!("{}", self.volume.value), 14.0, Style::Bold, t.text);
                self.test_sound.enabled = info.present != 0;
                self.test_sound.draw(&mut c, &t);
            }
            Page::Network => {
                let n = rt::net::info();
                let r1 = Rect::new(cr.x, cr.y, cr.w, 88);
                ui::card(&mut c, &t, r1, None);
                let (state, col) = if n.up == 0 {
                    (tr("Not connected"), color::hex(0xd13a3a))
                } else if n.has_ip == 0 {
                    (tr("Connecting…"), color::hex(0xe39a12))
                } else {
                    (tr("Connected"), color::hex(0x2f9e44))
                };
                ui::icons::draw(&mut c, Icon::Network, r1.x + 18, r1.y + 22, 44);
                ui::text_styled(&mut c, r1.x + 78, r1.y + 22, &tr("Ethernet"), 15.0, Style::Bold, t.text);
                c.circle(r1.x + 84, r1.y + 58, 5, col);
                ui::text(&mut c, r1.x + 96, r1.y + 50, &state, t.text2);
                let r2 = Rect::new(cr.x, cr.y + 98, cr.w, 250);
                ui::card(&mut c, &t, r2, Some(&tr("Properties")));
                let mac = n.mac.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(":");
                let ip = if n.has_ip != 0 { format!("{}/{}", rt::net::fmt_ip(n.ip), n.prefix) } else { "—".to_string() };
                let rows = [
                    (tr("IPv4 address"), ip),
                    (tr("Default gateway"), if n.has_ip != 0 { rt::net::fmt_ip(n.gateway) } else { "—".to_string() }),
                    (tr("DNS server"), if n.has_ip != 0 { rt::net::fmt_ip(n.dns) } else { "—".to_string() }),
                    (tr("Physical address (MAC)"), if n.up != 0 { mac } else { "—".to_string() }),
                    (tr("Adapter"), {
                        let d = cstr(&n.driver);
                        if d.is_empty() { "—".to_string() } else { d }
                    }),
                    (tr("Packets sent / received"), format!("{} / {}", n.tx_packets, n.rx_packets)),
                ];
                for (i, (k, v)) in rows.iter().enumerate() {
                    let y = r2.y + 48 + i as i32 * 32;
                    ui::text(&mut c, r2.x + 16, y, k, t.text2);
                    ui::text(&mut c, r2.x + 260, y, v, t.text);
                }
            }
            Page::Time => {
                let off = rt::config_get(config::TZ_OFFSET);
                let (y, mo, d, h, mi, s) = rt::time::civil(rt::time::local_secs());
                let year = if ui::lang() == 1 { y + 543 } else { y };
                let r1 = Rect::new(cr.x, cr.y, cr.w, 86);
                ui::card(&mut c, &t, r1, None);
                ui::text_styled(&mut c, r1.x + 18, r1.y + 14, &format!("{:02}:{:02}:{:02}", h, mi, s), 30.0, Style::Bold, t.text);
                ui::text(&mut c, r1.x + 20, r1.y + 56, &format!("{}/{:02}/{}", d, mo, year), t.text2);
                let city = TIMEZONES.iter().find(|z| z.0 == off).map(|z| z.1).unwrap_or("");
                let tz = tz_label(off, city);
                let tw = ui::measure(&tz);
                ui::text(&mut c, r1.right() - tw - 18, r1.y + 34, &tz, t.text2);
                let r2 = Rect::new(cr.x, cr.y + 94, cr.w, cr.h - 94);
                ui::card(&mut c, &t, r2, None);
                self.tz_list.draw(&mut c, &t);
            }
            Page::Language => {
                let r1 = Rect::new(cr.x, cr.y, cr.w, 66);
                ui::card(&mut c, &t, r1, None);
                row_label(&mut c, &t, r1, &tr("Display language"), &tr("Apps and menus use this language"));
                self.lang.draw(&mut c, &t);
                let r2 = Rect::new(cr.x, cr.y + 76, cr.w, 150);
                ui::card(&mut c, &t, r2, Some(&tr("Keyboard")));
                let layout = if rt::config_get(config::KBD_LAYOUT) == 1 { "ไทย เกษมณี (Kedmanee)" } else { "English (US)" };
                ui::text(&mut c, r2.x + 16, r2.y + 48, &format!("{}: {}", tr("Current layout"), layout), t.text);
                ui::text(&mut c, r2.x + 16, r2.y + 80, &tr("Press the ~ key (grave accent) to switch between English and Thai."), t.text2);
                ui::text(&mut c, r2.x + 16, r2.y + 108, &tr("The EN/TH indicator in the tray shows the active layout."), t.text2);
            }
            Page::Mouse => {
                let r1 = Rect::new(cr.x, cr.y, cr.w, 130);
                ui::card(&mut c, &t, r1, None);
                ui::text(&mut c, r1.x + 16, r1.y + 18, &tr("Pointer speed"), t.text);
                ui::text(&mut c, r1.x + 16, r1.y + 40, &tr("Applies to relative mice (PS/2, USB)"), t.text2);
                self.speed.draw(&mut c, &t);
            }
            Page::About => {
                let si = rt::sysinfo();
                let r1 = Rect::new(cr.x, cr.y, cr.w, 120);
                ui::card(&mut c, &t, r1, None);
                ui::icons::draw(&mut c, Icon::Logo, r1.x + 20, r1.y + 22, 76);
                ui::text_styled(&mut c, r1.x + 116, r1.y + 30, "Ochre OS", 24.0, Style::Bold, t.text);
                ui::text(&mut c, r1.x + 118, r1.y + 70, &format!("{} · {}", cstr(&si.version), tr("MIT licence")), t.text2);
                self.recovery.draw(&mut c, &t);
                let r2 = Rect::new(cr.x, cr.y + 130, cr.w, 230);
                ui::card(&mut c, &t, r2, Some(&tr("Device specifications")));
                let arch = if si.arch == 1 { "x86_64" } else { "AArch64 (ARMv8-A)" };
                let up = si.uptime_ms / 1000;
                let rows = [
                    (tr("Processor"), format!("{} · {} {}", arch, si.ncpu, tr("cores"))),
                    (tr("Memory"), format!("{} ({} {})", dialog::human_size(si.total_mem), dialog::human_size(si.free_mem), tr("available"))),
                    (tr("Kernel heap"), dialog::human_size(si.kernel_heap)),
                    (tr("Processes"), format!("{}", si.nproc)),
                    (tr("Uptime"), format!("{}:{:02}:{:02}", up / 3600, up / 60 % 60, up % 60)),
                    (tr("Graphics"), format!("{} × {} · 64-bit colour", rt::win::screen_info().width, rt::win::screen_info().height)),
                ];
                for (i, (k, v)) in rows.iter().enumerate() {
                    let y = r2.y + 48 + i as i32 * 29;
                    ui::text(&mut c, r2.x + 16, y, k, t.text2);
                    ui::text(&mut c, r2.x + 200, y, v, t.text);
                }
                let r3 = Rect::new(cr.x, cr.y + 370, cr.w, (cr.h - 370).min(130));
                if r3.h > 50 {
                    ui::card(&mut c, &t, r3, Some(&tr("Storage")));
                    let mut y = r3.y + 46;
                    for l in rt::fs::mounts().lines() {
                        if y + 20 > r3.bottom() {
                            break;
                        }
                        ui::text(&mut c, r3.x + 16, y, l, t.text2);
                        y += 24;
                    }
                }
            }
        }
        win.invalidate_all();
    }
}

fn row_label(c: &mut gfx::Canvas, t: &gfx::Theme, r: Rect, title: &str, sub: &str) {
    ui::text(c, r.x + 16, r.y + 14, title, t.text);
    ui::text(c, r.x + 16, r.y + 36, sub, t.text2);
}

fn wrap_simple(s: &str, w: i32) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in s.split(' ') {
        let cand = if line.is_empty() { word.to_string() } else { format!("{} {}", line, word) };
        if ui::measure(&cand) > w && !line.is_empty() {
            out.push(core::mem::take(&mut line));
            line = word.to_string();
        } else {
            line = cand;
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// A short two-note chime.
fn play_test_tone() {
    let Ok(s) = rt::audio::Stream::open(48000, 2) else { return };
    let mut buf = Vec::with_capacity(48000);
    for (f, ms) in [(660.0f32, 140), (880.0f32, 220)] {
        let n = 48 * ms;
        let mut ph = 0.0f32;
        for i in 0..n {
            let env = if i < 400 { i as f32 / 400.0 } else { 1.0 - (i - 400) as f32 / (n - 400) as f32 };
            // Parabolic sine approximation.
            let x = ph * 2.0 - 1.0;
            let v = 4.0 * x * (1.0 - if x < 0.0 { -x } else { x });
            let sample = (v * env * 9000.0) as i16;
            buf.push(sample);
            buf.push(sample);
            ph += f / 48000.0;
            if ph >= 1.0 {
                ph -= 1.0;
            }
        }
    }
    let _ = s.write_all(&buf);
}

fn main() -> i32 {
    let mut win = Window::with_flags(&tr("Settings"), -1, -1, W, H, abi::win::CENTER | abi::win::GLASS);
    let mut app = App::new();
    if let Some(a) = rt::args().first() {
        let p = match a.as_str() {
            "display" => Page::Display,
            "sound" => Page::Sound,
            "network" => Page::Network,
            "time" => Page::Time,
            "language" => Page::Language,
            "mouse" => Page::Mouse,
            "about" => Page::About,
            _ => Page::Personalization,
        };
        app.page = p;
        app.nav.selected = PAGES.iter().position(|x| *x == p).unwrap_or(0);
    }
    // Refresh live values (clock, network counters) once a second.
    rt::win::timer_set(win.id(), 1000);
    ui::App::run(&mut win, |win, e| {
        if e.kind == ev::TIMER {
            rt::win::timer_set(win.id(), 1000);
            if !matches!(app.page, Page::Time | Page::Network | Page::About) {
                return true;
            }
        }
        app.event(win, e);
        app.draw(win);
        true
    })
}
