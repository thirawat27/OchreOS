//! Repair & Recovery: what the automatic disk check did at startup, disk
//! check and repair of /home and /usb, system file verification against
//! /sys/manifest.txt, resetting settings, restoring the standard home
//! folders, clearing temporary files and the crash reports in /home/logs.
//!
//! Started by init instead of the desktop when the system boots with the
//! "recovery" menu entry (`recovery --boot`); then it can restart normally
//! or continue to the desktop (exit code 0). `recovery <page>` opens a page
//! directly (startup, disk, system, reset, crashes). `recovery --crash-test`
//! crashes on purpose (to test crash reports).
#![no_std]
#![no_main]

extern crate alloc;

mod ops;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Event, Rect, ev};
use ui::{Button, Checkbox, Icon, ListEvent, ListItem, ListView, NavList, Segmented, Style, TextArea, Window, color, dialog, tr};

use ops::{FileState, VolumeReport};

rt::entry!(main);

const NAV_W: i32 = 248;
const PAD: i32 = 32;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Startup,
    Disk,
    System,
    Reset,
    Crashes,
}

const PAGES: [Page; 5] = [Page::Startup, Page::Disk, Page::System, Page::Reset, Page::Crashes];

fn page_info(p: Page) -> (Icon, &'static str) {
    match p {
        Page::Startup => (Icon::Recovery, "Startup repair"),
        Page::Disk => (Icon::Disk, "Check disk"),
        Page::System => (Icon::Logo, "System files"),
        Page::Reset => (Icon::Restart, "Reset & clean up"),
        Page::Crashes => (Icon::Warning, "Crash reports"),
    }
}

/// Status line under a page's buttons: (text, is an error).
type Status = Option<(String, bool)>;

struct App {
    w: i32,
    h: i32,
    boot: bool,
    page: Page,
    nav: NavList,
    // startup
    startup: Vec<VolumeReport>,
    startup_list: ListView,
    restart: Button,
    desktop: Button,
    // disk
    volumes: Vec<ops::Volume>,
    vol_pick: Segmented,
    check: Button,
    repair: Button,
    save_lost: Checkbox,
    disk: Option<VolumeReport>,
    disk_list: ListView,
    // system files
    verify: Button,
    sys: Option<ops::SysCheck>,
    sys_list: ListView,
    // reset & clean up
    reset: Button,
    folders: Button,
    clean: Button,
    reset_status: Status,
    // crashes
    crashes: Vec<ops::CrashReport>,
    crash_list: ListView,
    crash_view: TextArea,
    open_crash: Button,
    delete_crashes: Button,
    /// Shown over the page while a long operation runs.
    busy: Option<String>,
}

impl App {
    fn new(w: i32, h: i32, boot: bool) -> App {
        let c = Rect::new(NAV_W + PAD, 92, w - NAV_W - PAD * 2, h - 92 - PAD);
        let items = PAGES
            .iter()
            .map(|p| {
                let (i, s) = page_info(*p);
                (i, tr(s))
            })
            .collect();
        let volumes = ops::disk_volumes();
        let labels: Vec<String> = volumes.iter().map(|v| v.mount.clone()).collect();
        let label_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
        let seg_w = (label_refs.len() as i32 * 110).max(110);
        let mut crash_view = TextArea::new(Rect::new(c.x, c.y + 300, c.w, c.h - 300));
        crash_view.read_only = true;
        crash_view.mono = true;
        crash_view.focused = false;
        crash_view.size = 12.0;
        let mut app = App {
            w,
            h,
            boot,
            page: Page::Startup,
            nav: NavList::new(Rect::new(12, 92, NAV_W - 24, h - 100), items),
            startup: Vec::new(),
            startup_list: ListView::new(Rect::new(c.x + 8, c.y + 150, c.w - 16, c.h - 158)),
            restart: Button::new(c.right() - 16 - 190, c.y + 64, 190, 34, &tr("Restart normally")).with_icon(Icon::Restart).primary(),
            desktop: Button::new(c.right() - 16 - 190 - 12 - 190, c.y + 64, 190, 34, &tr("Continue to desktop")),
            vol_pick: Segmented::new(Rect::new(c.right() - 16 - seg_w, c.y + 16, seg_w, 34), &label_refs, 0),
            volumes,
            check: Button::new(c.x + 16, c.y + 84, 150, 34, &tr("Check")).with_icon(Icon::Search),
            repair: Button::new(c.x + 178, c.y + 84, 150, 34, &tr("Repair")).primary(),
            save_lost: Checkbox::new(c.x + 346, c.y + 90, &tr("Save lost data in FOUND.000"), true),
            disk: None,
            disk_list: ListView::new(Rect::new(c.x + 8, c.y + 236, c.w - 16, c.h - 244)),
            verify: Button::new(c.x + 16, c.y + 84, 210, 34, &tr("Verify system files")).with_icon(Icon::Search).primary(),
            sys: None,
            sys_list: ListView::new(Rect::new(c.x + 8, c.y + 226, c.w - 16, c.h - 234 - 110)),
            reset: Button::new(c.right() - 16 - 170, c.y + 18, 170, 34, &tr("Reset settings")),
            folders: Button::new(c.right() - 16 - 170, c.y + 94, 170, 34, &tr("Restore folders")),
            clean: Button::new(c.right() - 16 - 170, c.y + 170, 170, 34, &tr("Clear")),
            reset_status: None,
            crashes: Vec::new(),
            crash_list: ListView::new(Rect::new(c.x + 8, c.y + 62, c.w - 16, 220)),
            crash_view,
            open_crash: Button::new(c.right() - 16 - 130, c.y + 14, 130, 32, &tr("Open")),
            delete_crashes: Button::new(c.right() - 16 - 130 - 10 - 130, c.y + 14, 130, 32, &tr("Delete all")),
            busy: None,
        };
        for l in [&mut app.startup_list, &mut app.disk_list, &mut app.sys_list, &mut app.crash_list] {
            l.row_h = 32;
        }
        app.disk_list.cols = (app.disk_list.rect.w - 120, 0);
        app.crash_list.cols = (200, 420);
        app.sys_list.cols = (app.sys_list.rect.w - 150, 0);
        app.load_startup();
        app.load_crashes();
        app
    }

    fn content(&self) -> Rect {
        Rect::new(NAV_W + PAD, 92, self.w - NAV_W - PAD * 2, self.h - 92 - PAD)
    }

    fn load_startup(&mut self) {
        let text = rt::fs::read_to_string(ops::STARTUP_REPORT).unwrap_or_default();
        self.startup = ops::parse_reports(&text);
        self.startup_list.items.clear();
        for v in &self.startup {
            let mut it = ListItem::new(&v.mount);
            it.icon = Some(if v.error.is_some() || v.fixed() < v.problems() { Icon::Warning } else { Icon::Disk });
            it.detail = volume_summary(v);
            self.startup_list.items.push(it);
            for i in &v.issues {
                self.startup_list.items.push(issue_item(i));
            }
        }
        self.startup_list.cols = (170, 0);
    }

    fn load_crashes(&mut self) {
        self.crashes = ops::crash_reports();
        self.crash_list.items = self
            .crashes
            .iter()
            .map(|r| {
                let mut it = ListItem::new(&r.when);
                it.icon = Some(Icon::Document);
                it.detail = r.app.clone();
                it.extra = r.reason.clone();
                it
            })
            .collect();
        self.crash_list.selected = if self.crashes.is_empty() { None } else { Some(0) };
        self.show_crash();
    }

    fn show_crash(&mut self) {
        let text = self.crash_list.selected.and_then(|i| self.crashes.get(i)).and_then(|r| rt::fs::read_to_string(&r.path).ok()).unwrap_or_default();
        self.crash_view.buf.text = text.replace('\r', "");
        self.crash_view.buf.cursor = 0;
        self.crash_view.buf.anchor = None;
        self.crash_view.scroll = 0;
        self.open_crash.enabled = self.crash_list.selected.is_some();
        self.delete_crashes.enabled = !self.crashes.is_empty();
    }

    /// Show a "working" note before a long operation.
    fn set_busy(&mut self, win: &mut Window, msg: &str) {
        self.busy = Some(msg.to_string());
        self.draw(win);
        win.present();
    }

    /// The selected volume is FAT (the "save lost data" option applies).
    fn selected_is_fat(&self) -> bool {
        self.volumes.get(self.vol_pick.selected).is_some_and(|v| v.kind.starts_with("fat"))
    }

    fn run_disk(&mut self, win: &mut Window, repair: bool) {
        let Some(mount) = self.volumes.get(self.vol_pick.selected).filter(|v| v.checkable()).map(|v| v.mount.clone()) else { return };
        if repair && !dialog::confirm(&tr("Repair"), &format!("{} {}?\n{}", tr("Repair the disk"), mount, tr("Close open files on it first."))) {
            return;
        }
        self.set_busy(win, &tr(if repair { "Repairing the disk…" } else { "Checking the disk…" }));
        let r = ops::check_volume(&mount, repair, self.save_lost.checked);
        self.busy = None;
        self.disk_list.items = r.issues.iter().map(issue_item).collect();
        self.disk_list.selected = None;
        self.disk_list.scroll = 0;
        self.disk = Some(r);
    }

    fn run_verify(&mut self, win: &mut Window) {
        self.set_busy(win, &tr("Verifying system files…"));
        let r = ops::verify_system();
        self.busy = None;
        self.sys_list.items = r
            .problems
            .iter()
            .map(|(s, p)| {
                let mut it = ListItem::new(p);
                it.icon = Some(if *s == FileState::Unexpected { Icon::Info } else { Icon::Warning });
                it.detail = tr(match s {
                    FileState::Modified => "Changed",
                    FileState::Missing => "Missing",
                    FileState::Unexpected => "Not in manifest",
                });
                it
            })
            .collect();
        self.sys_list.scroll = 0;
        self.sys = Some(r);
    }

    fn event(&mut self, win: &mut Window, e: &Event) {
        if self.nav.event(e) {
            self.page = PAGES[self.nav.selected];
            match self.page {
                Page::Startup => self.load_startup(),
                Page::Crashes => self.load_crashes(),
                _ => {}
            }
        }
        let dbl = win.is_double_click(e);
        match self.page {
            Page::Startup => {
                let _ = self.startup_list.event(e, dbl);
                if self.boot {
                    if self.restart.event(e) {
                        self.set_busy(win, &tr("Restarting…"));
                        rt::reboot();
                    }
                    if self.desktop.event(e) {
                        rt::proc::exit(0);
                    }
                }
            }
            Page::Disk => {
                self.vol_pick.event(e);
                if self.selected_is_fat() {
                    self.save_lost.event(e);
                }
                let _ = self.disk_list.event(e, dbl);
                if self.check.event(e) {
                    self.run_disk(win, false);
                }
                if self.repair.event(e) {
                    self.run_disk(win, true);
                }
            }
            Page::System => {
                let _ = self.sys_list.event(e, dbl);
                if self.verify.event(e) {
                    self.run_verify(win);
                }
            }
            Page::Reset => {
                if self.reset.event(e)
                    && dialog::confirm(&tr("Reset settings"), &tr("Reset the theme, wallpaper, time zone, sound and mouse settings to their defaults?"))
                {
                    self.reset_status = Some(match ops::reset_settings() {
                        Ok(b) if b.is_empty() => (tr("Settings reset to their defaults."), false),
                        Ok(b) => (format!("{} {} {}", tr("Settings reset to their defaults."), tr("Backup:"), b), false),
                        Err(e) => (format!("{}: {}", tr("Cannot reset the settings"), abi::err::name(e)), true),
                    });
                }
                if self.folders.event(e) {
                    self.reset_status = Some(match ops::restore_folders() {
                        Ok(v) if v.is_empty() => (tr("All standard folders are present."), false),
                        Ok(v) => (format!("{} {}", tr("Created:"), v.join(", ")), false),
                        Err(e) => (format!("{}: {}", tr("Cannot restore the folders"), abi::err::name(e)), true),
                    });
                }
                if self.clean.event(e) {
                    let (n, bytes, failed) = ops::clear_temp();
                    let mut s = format!("{} {} ({})", tr("Removed temporary items:"), n, dialog::human_size(bytes));
                    if failed > 0 {
                        s.push_str(&format!(", {} {}", failed, tr("could not be removed")));
                    }
                    self.reset_status = Some((s, failed > 0));
                }
            }
            Page::Crashes => {
                if let ListEvent::Selected(_) | ListEvent::Activated(_) = self.crash_list.event(e, dbl) {
                    self.show_crash();
                }
                self.crash_view.event(e);
                if self.open_crash.event(e)
                    && let Some(r) = self.crash_list.selected.and_then(|i| self.crashes.get(i))
                {
                    let _ = rt::proc::spawn("notepad", &[&r.path]);
                }
                if self.delete_crashes.event(e) && dialog::confirm(&tr("Crash reports"), &tr("Delete all crash reports?")) {
                    ops::delete_crash_reports();
                    self.load_crashes();
                }
            }
        }
        if e.kind == ev::SETTINGS_CHANGED {
            // Language or theme changed: rebuild the labels.
            let keep = (self.page, self.nav.selected, self.reset_status.take());
            *self = App::new(self.w, self.h, self.boot);
            self.page = keep.0;
            self.nav.selected = keep.1;
            self.reset_status = keep.2;
        }
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let (w, h) = (self.w, self.h);
        let mut c = win.canvas();
        c.clear(color::TRANSPARENT);
        c.fill_rect(Rect::new(0, 0, NAV_W, h), color::alpha(t.bg, if t.dark { 120 } else { 110 }));
        c.fill_rect(Rect::new(NAV_W, 0, w - NAV_W, h), color::alpha(t.bg, 245));
        ui::icons::draw(&mut c, Icon::Recovery, 20, 22, 44);
        ui::text_styled(&mut c, 76, 24, &tr("Repair & Recovery"), 15.0, Style::Bold, t.text);
        ui::text(&mut c, 76, 46, &tr(if self.boot { "Recovery mode" } else { "Ochre OS" }), t.text2);
        self.nav.draw(&mut c, &t);
        let (_, title) = page_info(self.page);
        ui::text_styled(&mut c, NAV_W + PAD, 30, &tr(title), 26.0, Style::Bold, t.text);
        let cr = self.content();
        match self.page {
            Page::Startup => {
                // In recovery mode the card also holds the restart buttons.
                let r1 = Rect::new(cr.x, cr.y, cr.w, if self.boot { 114 } else { 70 });
                ui::card(&mut c, &t, r1, None);
                let (head, sub) = if self.boot {
                    (tr("Ochre started in recovery mode"), tr("The desktop was not started. Repair what you need, then restart."))
                } else {
                    (tr("Recovery tools"), tr("To start in recovery mode, choose \"recovery\" in the boot menu."))
                };
                row_label(&mut c, &t, r1, &head, &sub);
                if self.boot {
                    self.desktop.draw(&mut c, &t);
                    self.restart.draw(&mut c, &t);
                }
                let r2 = Rect::new(cr.x, r1.bottom() + 12, cr.w, cr.bottom() - r1.bottom() - 12);
                ui::card(&mut c, &t, r2, Some(&tr("Automatic disk check at startup")));
                let any_unclean = self.startup.iter().any(|v| matches!(v.reason.as_str(), "unclean" | "journal"));
                let any_errors = self.startup.iter().any(|v| matches!(v.reason.as_str(), "errors" | "checksum" | "mount-failed"));
                let home_ext4 = self.volumes.iter().any(|v| v.mount == "/home" && v.kind == "ext4");
                let note = if self.startup.is_empty() && home_ext4 {
                    tr("/home is ext4: it is checked at startup when it was not shut down cleanly or had errors. It was fine this time.")
                } else if self.startup.is_empty() {
                    tr("No disk was checked at startup (no /home disk).")
                } else if any_errors {
                    tr("Errors were found on a disk; it was checked and repaired before use.")
                } else if any_unclean {
                    tr("A disk was not shut down cleanly (power loss or crash) and was checked and repaired.")
                } else {
                    tr("The disks were shut down cleanly.")
                };
                ui::text(&mut c, r2.x + 16, r2.y + 40, &note, t.text2);
                self.startup_list.rect.y = r2.y + 70;
                self.startup_list.rect.h = r2.bottom() - 8 - self.startup_list.rect.y;
                self.startup_list.draw(&mut c, &t);
            }
            Page::Disk => {
                let r1 = Rect::new(cr.x, cr.y, cr.w, 140);
                ui::card(&mut c, &t, r1, None);
                if self.volumes.is_empty() {
                    row_label(&mut c, &t, r1, &tr("No disk to check"), &tr("Connect a disk (/home or a USB drive)."));
                    self.check.enabled = false;
                    self.repair.enabled = false;
                } else {
                    let v = &self.volumes[self.vol_pick.selected.min(self.volumes.len() - 1)];
                    let sub = if v.kind == "ext4" {
                        format!("{} · {} · {}", v.source, v.kind, tr("lost files are moved to lost+found"))
                    } else if v.checkable() {
                        format!("{} · {}", v.source, v.kind)
                    } else {
                        format!("{} · {} · {}", v.source, v.kind, tr("checking is available for FAT disks only"))
                    };
                    row_label(&mut c, &t, r1, &tr("Disk"), &sub);
                    self.check.enabled = v.checkable();
                    self.repair.enabled = v.checkable();
                    self.vol_pick.draw(&mut c, &t);
                }
                self.check.draw(&mut c, &t);
                self.repair.draw(&mut c, &t);
                if self.selected_is_fat() {
                    self.save_lost.draw(&mut c, &t);
                }
                let r2 = Rect::new(cr.x, cr.y + 152, cr.w, cr.h - 152);
                ui::card(&mut c, &t, r2, Some(&tr("Result")));
                match &self.disk {
                    None => {
                        ui::text(&mut c, r2.x + 16, r2.y + 44, &tr("Check finds problems without changing anything. Repair fixes them."), t.text2);
                    }
                    Some(r) => {
                        let (msg, bad) = disk_verdict(r);
                        c.circle(r2.x + 22, r2.y + 52, 6, if bad { color::hex(0xe39a12) } else { color::hex(0x2f9e44) });
                        ui::text_styled(&mut c, r2.x + 36, r2.y + 43, &msg, 14.0, Style::Bold, t.text);
                        if r.error.is_none() && r.field("fs") == "ext4" {
                            let stats = format!(
                                "{} {} · {} {} · {} {} · {} {}",
                                r.num("files"),
                                tr("files"),
                                r.num("dirs"),
                                tr("folders"),
                                dialog::human_size(r.num("free") * r.num("cluster_size")),
                                tr("free"),
                                r.num("lost"),
                                tr("moved to lost+found")
                            );
                            ui::text(&mut c, r2.x + 36, r2.y + 66, &stats, t.text2);
                        } else if r.error.is_none() {
                            let stats = format!(
                                "{} {} · {} {} · {} {} · {} {}",
                                r.num("files"),
                                tr("files"),
                                r.num("dirs"),
                                tr("folders"),
                                dialog::human_size(r.num("free") * r.num("cluster_size")),
                                tr("free"),
                                r.num("lost"),
                                tr("lost clusters")
                            );
                            ui::text(&mut c, r2.x + 36, r2.y + 66, &stats, t.text2);
                        }
                    }
                }
                self.disk_list.rect.y = r2.y + 92;
                self.disk_list.rect.h = r2.bottom() - 8 - self.disk_list.rect.y;
                self.disk_list.draw(&mut c, &t);
            }
            Page::System => {
                let r1 = Rect::new(cr.x, cr.y, cr.w, 140);
                ui::card(&mut c, &t, r1, None);
                row_label(&mut c, &t, r1, &tr("Verify the files in /sys"), &tr("Compares every system file with the SHA-256 checksums in /sys/manifest.txt."));
                self.verify.draw(&mut c, &t);
                let r2 = Rect::new(cr.x, cr.y + 152, cr.w, cr.h - 152 - 112);
                ui::card(&mut c, &t, r2, Some(&tr("Result")));
                match &self.sys {
                    None => {
                        ui::text(&mut c, r2.x + 16, r2.y + 44, &tr("Not verified yet."), t.text2);
                    }
                    Some(s) if s.no_manifest => {
                        c.circle(r2.x + 22, r2.y + 52, 6, color::hex(0xd13a3a));
                        ui::text_styled(&mut c, r2.x + 36, r2.y + 43, &tr("The manifest /sys/manifest.txt is missing."), 14.0, Style::Bold, t.text);
                    }
                    Some(s) => {
                        let bad = s.problems.iter().any(|p| p.0 != FileState::Unexpected);
                        let msg = if bad {
                            format!("{} {}", s.problems.iter().filter(|p| p.0 != FileState::Unexpected).count(), tr("system files are damaged or missing"))
                        } else {
                            tr("All system files are intact")
                        };
                        c.circle(r2.x + 22, r2.y + 52, 6, if bad { color::hex(0xd13a3a) } else { color::hex(0x2f9e44) });
                        ui::text_styled(&mut c, r2.x + 36, r2.y + 43, &msg, 14.0, Style::Bold, t.text);
                        let stats = format!(
                            "{} {} ({}) · {} {} · {} ms · {}",
                            s.checked,
                            tr("files checked"),
                            dialog::human_size(s.bytes),
                            s.ok,
                            tr("intact"),
                            s.ms,
                            s.system
                        );
                        ui::text(&mut c, r2.x + 36, r2.y + 66, &stats, t.text2);
                    }
                }
                self.sys_list.rect.y = r2.y + 92;
                self.sys_list.rect.h = r2.bottom() - 8 - self.sys_list.rect.y;
                self.sys_list.draw(&mut c, &t);
                let r3 = Rect::new(cr.x, r2.bottom() + 12, cr.w, cr.bottom() - r2.bottom() - 12);
                ui::card(&mut c, &t, r3, Some(&tr("How to fix damaged system files")));
                let help = tr(
                    "System files live in the read-only boot image, so they cannot be repaired here. Rebuild the image (cargo gom build) or write it to the boot disk again. Your files in /home are not affected. If only your settings cause problems, use Reset & clean up.",
                );
                let mut y = r3.y + 38;
                for line in wrap(&help, r3.w - 32) {
                    if y + ui::line_height() > r3.bottom() {
                        break;
                    }
                    ui::text(&mut c, r3.x + 16, y, &line, t.text2);
                    y += ui::line_height() + 2;
                }
            }
            Page::Reset => {
                let rows = [
                    (
                        &self.reset,
                        tr("Reset settings"),
                        tr("Theme, wallpaper, time zone, sound and mouse go back to their defaults. A backup is saved as /home/settings.ini.bak."),
                    ),
                    (&self.folders, tr("Restore the standard folders"), tr("Creates Documents, Pictures, Music and apps in /home if they are missing.")),
                    (&self.clean, tr("Clear temporary files"), {
                        let (n, bytes) = ops::temp_usage();
                        format!("{} /tmp: {} ({})", tr("Removes the contents of"), n, dialog::human_size(bytes))
                    }),
                ];
                for (i, (btn, head, sub)) in rows.iter().enumerate() {
                    let r = Rect::new(cr.x, cr.y + i as i32 * 76, cr.w, 68);
                    ui::card(&mut c, &t, r, None);
                    ui::text(&mut c, r.x + 16, r.y + 14, head, t.text);
                    let sub_w = btn.rect.x - r.x - 32;
                    let lines = wrap(sub, sub_w);
                    for (j, l) in lines.iter().take(2).enumerate() {
                        ui::text(&mut c, r.x + 16, r.y + 34 + j as i32 * 16, l, t.text2);
                    }
                    btn.draw(&mut c, &t);
                }
                if let Some((s, err)) = &self.reset_status {
                    let y = cr.y + 3 * 76 + 8;
                    let col = if *err { color::hex(0xd13a3a) } else { color::hex(0x2f9e44) };
                    c.circle(cr.x + 8, y + 9, 5, col);
                    let mut yy = y;
                    for l in wrap(s, cr.w - 32) {
                        ui::text(&mut c, cr.x + 22, yy, &l, t.text);
                        yy += ui::line_height() + 2;
                    }
                }
            }
            Page::Crashes => {
                let r1 = Rect::new(cr.x, cr.y, cr.w, 290);
                ui::card(&mut c, &t, r1, None);
                let head = if self.crashes.is_empty() {
                    tr("No app has crashed.")
                } else {
                    format!("{}: {} ({})", tr("Crash reports"), self.crashes.len(), tr("the newest 20 are kept"))
                };
                ui::text(&mut c, r1.x + 16, r1.y + 20, &head, t.text);
                self.open_crash.draw(&mut c, &t);
                self.delete_crashes.draw(&mut c, &t);
                self.crash_list.draw(&mut c, &t);
                let r2 = Rect::new(cr.x, cr.y + 300, cr.w, cr.h - 300);
                ui::card(&mut c, &t, r2, None);
                if !self.crash_view.buf.text.is_empty() {
                    self.crash_view.draw(&mut c, &t);
                } else {
                    ui::text(&mut c, r2.x + 16, r2.y + 16, &tr("When an app crashes, a report is saved in /home/logs."), t.text2);
                }
            }
        }
        if let Some(msg) = &self.busy {
            let r = Rect::new(NAV_W + (w - NAV_W) / 2 - 170, h / 2 - 40, 340, 80);
            c.shadow(r, 12, 16, 4, color::alpha(color::BLACK, 90));
            c.round_rect(r, 12, t.surface);
            c.round_rect_outline(r, 12, t.border);
            ui::text_center(&mut c, r, msg, t.text);
        }
        win.invalidate_all();
    }
}

/// One line per volume for the startup list.
fn volume_summary(v: &VolumeReport) -> String {
    if let Some(e) = &v.error {
        return format!("{} ({})", tr("The check failed"), e);
    }
    let why = match v.reason.as_str() {
        "unclean" => tr("not shut down cleanly"),
        "errors" => tr("errors were recorded"),
        "journal" => tr("after journal recovery"),
        "checksum" => tr("checksum errors"),
        "mount-failed" => tr("could not be mounted"),
        "user" => tr("checked by you"),
        _ => tr("routine check"),
    };
    let what = if v.problems() == 0 {
        tr("no problems")
    } else if v.repaired() {
        format!("{} {}, {} {}", v.problems(), tr("problems"), v.fixed(), tr("repaired"))
    } else {
        format!("{} {}", v.problems(), tr("problems found"))
    };
    format!("{} · {} · {}", v.source, why, what)
}

fn disk_verdict(r: &VolumeReport) -> (String, bool) {
    if let Some(e) = &r.error {
        return (format!("{}: {}", tr("The check failed"), e), true);
    }
    let n = r.problems();
    if n == 0 {
        (tr("No problems found"), false)
    } else if r.repaired() {
        let left = n - r.fixed();
        if left == 0 {
            (format!("{} {}", n, tr("problems found and repaired")), false)
        } else {
            (format!("{} {}, {} {}", n, tr("problems"), left, tr("could not be repaired")), true)
        }
    } else {
        (format!("{} {} — {}", n, tr("problems found"), tr("press Repair to fix them")), true)
    }
}

fn issue_item(i: &ops::Issue) -> ListItem {
    let mut it = ListItem::new(&format!("{}: {} ({})", tr(ops::kind_label(&i.kind)), i.path, i.detail));
    it.icon = Some(if i.fixed { Icon::Info } else { Icon::Warning });
    it.detail = tr(if i.fixed { "Repaired" } else { "Found" });
    it
}

fn row_label(c: &mut gfx::Canvas, t: &gfx::Theme, r: Rect, title: &str, sub: &str) {
    ui::text(c, r.x + 16, r.y + 14, title, t.text);
    ui::text(c, r.x + 16, r.y + 36, sub, t.text2);
}

/// Break text into lines at most `w` pixels wide (at spaces; Thai text
/// without spaces is broken by character).
fn wrap(s: &str, w: i32) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in s.split(' ') {
        let cand = if line.is_empty() { word.to_string() } else { format!("{} {}", line, word) };
        if ui::measure(&cand) <= w || line.is_empty() && ui::measure(word) <= w {
            line = cand;
            continue;
        }
        if !line.is_empty() {
            out.push(core::mem::take(&mut line));
        }
        // A word wider than the line: split it by characters.
        for ch in word.chars() {
            line.push(ch);
            if ui::measure(&line) > w {
                line.pop();
                out.push(core::mem::take(&mut line));
                line.push(ch);
            }
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

fn main() -> i32 {
    let args = rt::args();
    if args.iter().any(|a| a == "--crash-test") {
        rt::log("recovery: crashing on purpose (--crash-test)");
        // SAFETY: not safe at all, on purpose: the kernel stops the app
        // with a page fault and writes a crash report.
        unsafe { core::ptr::write_volatile(8 as *mut u32, 1) };
    }
    let boot = args.iter().any(|a| a == "--boot") && rt::recovery_mode();
    if boot {
        // No desktop runs in recovery mode: apply the language and theme here.
        rt::settings::apply_all();
        ui::reload_strings();
    }
    let si = rt::win::screen_info();
    let (w, h) = if boot {
        // Nearly full screen, clear of the dock.
        ((si.width as i32 - 80).clamp(640, 1100), (si.height as i32 - abi::win::TASKBAR_H - 80).clamp(480, 720))
    } else {
        (980, 660)
    };
    let mut win = Window::with_flags(&tr("Repair & Recovery"), -1, -1, w, h, abi::win::CENTER | abi::win::GLASS);
    let mut app = App::new(w, h, boot);
    let start = args.iter().find(|a| !a.starts_with("--")).map(|a| match a.as_str() {
        "disk" => Page::Disk,
        "system" => Page::System,
        "reset" => Page::Reset,
        "crashes" => Page::Crashes,
        _ => Page::Startup,
    });
    if let Some(p) = start {
        app.page = p;
        app.nav.selected = PAGES.iter().position(|x| *x == p).unwrap_or(0);
    }
    rt::log("recovery: ready");
    ui::App::run(&mut win, |win, e| {
        app.event(win, e);
        app.draw(win);
        true
    })
}
