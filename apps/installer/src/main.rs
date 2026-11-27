//! Install Ochre OS: pick a disk, confirm, and the installer partitions it
//! (GPT: EFI system partition + ext4 `/home`), copies the boot loader and
//! the system to it and formats `/home` (see `ops`). The installed disk
//! starts through UEFI.
//!
//! Started by init instead of the desktop when the system boots with the
//! "Install Ochre OS" menu entry (`installer --boot`, as root). Closing the
//! window (or Cancel) continues to the live desktop without touching any
//! disk.
//!
//! From a terminal (as root, e.g. with `sudo`): `installer --list` shows
//! the disks and why one cannot be used; `installer --install <disk> --yes`
//! installs without asking.
#![no_std]
#![no_main]

extern crate alloc;

mod ops;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, Rect, ev};
use ui::{Button, Icon, ListEvent, ListItem, ListView, Style, Window, color, dialog, tr};

rt::entry!(main);

const PAD: i32 = 32;

enum State {
    Pick,
    Busy(String, u32),
    Done(String),
    Failed(String),
}

struct App {
    w: i32,
    h: i32,
    disks: Vec<rt::Disk>,
    list: ListView,
    install: Button,
    close: Button,
    restart: Button,
    state: State,
}

fn log(s: &str) {
    rt::log(&format!("installer: {s}"));
}

impl App {
    fn new(w: i32, h: i32) -> App {
        let mut a = App {
            w,
            h,
            disks: Vec::new(),
            list: ListView::new(Rect::new(PAD + 8, 200, w - PAD * 2 - 16, h - 200 - 100)),
            install: Button::new(w - PAD - 200, h - PAD - 38, 200, 38, &tr("Erase and install")).with_icon(Icon::Disk).primary(),
            close: Button::new(w - PAD - 200 - 12 - 150, h - PAD - 38, 150, 38, &tr("Cancel")),
            restart: Button::new(w - PAD - 200, h - PAD - 38, 200, 38, &tr("Restart")).with_icon(Icon::Restart).primary(),
            state: State::Pick,
        };
        a.list.row_h = 44;
        a.list.cols = (260, 160);
        a.load();
        a
    }

    fn load(&mut self) {
        self.disks = rt::disks();
        self.list.items = self
            .disks
            .iter()
            .map(|d| {
                let mut it = ListItem::new(&d.name);
                let why = ops::unusable(d);
                it.icon = Some(if why.is_some() {
                    Icon::Warning
                } else if d.has(abi::disk::REMOVABLE) {
                    Icon::Usb
                } else {
                    Icon::Disk
                });
                it.detail = if d.model.is_empty() { ops::size(d.bytes()) } else { format!("{} · {}", ops::size(d.bytes()), d.model) };
                it.extra = match &why {
                    Some(w) => format!("{}: {}", tr("Cannot be used"), tr(w)),
                    None => tr("Ready"),
                };
                log(&format!("disk {} ({}): {}", d.name, ops::size(d.bytes()), why.as_deref().unwrap_or("ready")));
                it
            })
            .collect();
        self.list.selected = self.disks.iter().position(|d| ops::unusable(d).is_none());
    }

    fn selected(&self) -> Option<&rt::Disk> {
        self.list.selected.and_then(|i| self.disks.get(i)).filter(|d| ops::unusable(d).is_none())
    }

    fn start(&mut self, win: &mut Window) {
        let Some(d) = self.selected().cloned() else { return };
        let q = format!(
            "{} {} ({})?\n{}",
            tr("Erase everything on"),
            d.name,
            ops::size(d.bytes()),
            tr("All files on this disk will be lost. Ochre OS is then installed on it.")
        );
        if !dialog::confirm(&tr("Install Ochre OS"), &q) {
            log(&format!("cancelled; nothing was written to {}", d.name));
            return;
        }
        log(&format!("installing on {}", d.name));
        let r = {
            let mut progress = |step: &str, pct: u32| {
                log(&format!("{pct}% {step}"));
                self.state = State::Busy(tr(step), pct);
                self.draw(win);
                win.present();
            };
            ops::install(&d.name, &mut progress)
        };
        self.state = match r {
            Ok(()) => {
                log(&format!("installed on {}", d.name));
                State::Done(d.name.clone())
            }
            Err(e) => {
                log(&format!("failed: {e}"));
                State::Failed(e)
            }
        };
    }

    /// Returns false to close the installer.
    fn event(&mut self, win: &mut Window, e: &Event) -> bool {
        match self.state {
            State::Pick | State::Failed(_) => {
                let dbl = win.is_double_click(e);
                let activated = matches!(self.list.event(e, dbl), ListEvent::Activated(_));
                self.install.enabled = self.selected().is_some();
                if (self.install.event(e) || activated) && self.install.enabled {
                    self.start(win);
                }
                if self.close.event(e) || (e.kind == ev::KEY_DOWN && e.code == abi::key::ESCAPE) {
                    log("closed without installing");
                    return false;
                }
            }
            State::Done(_) => {
                if self.restart.event(e) || (e.kind == ev::KEY_DOWN && e.code == abi::key::ENTER) {
                    rt::reboot();
                }
                if self.close.event(e) {
                    return false;
                }
            }
            State::Busy(..) => {}
        }
        true
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let (w, h) = (self.w, self.h);
        let mut c = win.canvas();
        c.clear(color::TRANSPARENT);
        c.fill_rect(Rect::new(0, 0, w, h), color::alpha(t.bg, 245));
        ui::icons::draw(&mut c, Icon::Logo, PAD, 28, 48);
        ui::text_styled(&mut c, PAD + 64, 30, &tr("Install Ochre OS"), 26.0, Style::Bold, t.text);
        ui::text(&mut c, PAD + 64, 64, &tr("The installed disk starts with UEFI firmware."), t.text2);
        match &self.state {
            State::Pick | State::Failed(_) => {
                let r = Rect::new(PAD, 110, w - PAD * 2, h - 110 - 90);
                ui::card(&mut c, &t, r, Some(&tr("Choose the disk to install on")));
                ui::text(&mut c, r.x + 16, r.y + 44, &tr("The whole disk is used: a boot partition and /home."), t.text2);
                self.list.rect = Rect::new(r.x + 8, r.y + 76, r.w - 16, r.h - 84);
                self.list.draw(&mut c, &t);
                if self.disks.is_empty() {
                    ui::text(&mut c, r.x + 16, r.y + 90, &tr("No disk found."), t.text2);
                }
                if let State::Failed(e) = &self.state {
                    ui::text(&mut c, PAD, h - PAD - 64, &format!("{}: {}", tr("Installation failed"), e), t.danger);
                }
                self.install.enabled = self.selected().is_some();
                self.install.draw(&mut c, &t);
                self.close.draw(&mut c, &t);
            }
            State::Busy(step, pct) => {
                let r = Rect::new(PAD, 110, w - PAD * 2, 150);
                ui::card(&mut c, &t, r, Some(&tr("Installing…")));
                ui::text(&mut c, r.x + 16, r.y + 50, step, t.text);
                let bar = Rect::new(r.x + 16, r.y + 90, r.w - 32, 12);
                c.round_rect(bar, 6, t.border);
                c.round_rect(Rect::new(bar.x, bar.y, (bar.w * *pct as i32 / 100).max(12), bar.h), 6, t.accent);
            }
            State::Done(name) => {
                let r = Rect::new(PAD, 110, w - PAD * 2, 150);
                ui::card(&mut c, &t, r, None);
                ui::text_styled(&mut c, r.x + 16, r.y + 20, &format!("{} {}", tr("Ochre OS is installed on"), name), 16.0, Style::Bold, t.text);
                ui::text(&mut c, r.x + 16, r.y + 54, &tr("Remove the installation medium, then restart."), t.text2);
                self.restart.draw(&mut c, &t);
                self.close.draw(&mut c, &t);
            }
        }
    }
}

/// Command-line use; returns the exit code.
fn cli(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--list") {
        for d in rt::disks() {
            let why = ops::unusable(&d);
            rt::println!("{}\t{}\t{}", d.name, ops::size(d.bytes()), why.as_deref().unwrap_or("ready"));
        }
        return 0;
    }
    let Some(i) = args.iter().position(|a| a == "--install") else {
        rt::println!("usage: installer [--list | --install <disk> --yes]");
        return 2;
    };
    let Some(name) = args.get(i + 1).filter(|a| !a.starts_with("--")) else {
        rt::println!("installer: --install needs a disk name (see --list)");
        return 2;
    };
    if !args.iter().any(|a| a == "--yes") {
        rt::println!("installer: this erases everything on {name}; add --yes to go on");
        return 2;
    }
    let mut progress = |step: &str, pct: u32| rt::println!("{pct:3}% {step}");
    match ops::install(name, &mut progress) {
        Ok(()) => {
            rt::println!("installer: installed on {name}");
            0
        }
        Err(e) => {
            rt::println!("installer: {e}");
            1
        }
    }
}

fn main() -> i32 {
    let args = rt::args();
    if args.iter().any(|a| a.starts_with("--") && a != "--boot") {
        return cli(&args);
    }
    let boot = args.iter().any(|a| a == "--boot") && rt::install_mode();
    if boot {
        // No desktop runs yet: apply the language and theme here.
        rt::settings::apply_all();
        ui::reload_strings();
    }
    let si = rt::win::screen_info();
    let w = (si.width as i32 - 80).clamp(640, 960);
    let h = (si.height as i32 - abi::win::TASKBAR_H - 80).clamp(480, 640);
    let mut win = Window::with_flags(&tr("Install Ochre OS"), -1, -1, w, h, abi::win::CENTER | abi::win::GLASS);
    let mut app = App::new(w, h);
    log("ready");
    ui::App::run(&mut win, |win, e| {
        if !app.event(win, e) {
            return false;
        }
        app.draw(win);
        true
    })
}
