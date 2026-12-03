//! To-do: a list of tasks kept in `/home/.todo` (one task per line, `[x] `
//! or `[ ] ` in front). Type and press Enter to add; click the box to tick a
//! task off, the cross to remove it; "Clear done" removes every ticked task.
//! The file is written after every change (a new file, then renamed over
//! the old one, so a power cut leaves one or the other).
//!
//! From a terminal: `todo --add TEXT`, `todo --done N`, `todo --list`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use abi::{Rect, ev, key};
use ui::{Button, Icon, Style, TextBox, Window, icons, tr};

rt::entry!(main);

const FILE: &str = "/home/.todo";
/// Longest task, in characters, and most tasks kept.
const MAX_TEXT: usize = 200;
const MAX_TASKS: usize = 500;

#[derive(Clone, PartialEq, Eq, Debug)]
struct Task {
    done: bool,
    text: String,
}

fn parse(s: &str) -> Vec<Task> {
    s.lines()
        .filter_map(|l| {
            let (done, text) = if let Some(t) = l.strip_prefix("[x] ") {
                (true, t)
            } else if let Some(t) = l.strip_prefix("[ ] ") {
                (false, t)
            } else {
                (false, l)
            };
            let text = clean(text);
            (!text.is_empty()).then_some(Task { done, text })
        })
        .take(MAX_TASKS)
        .collect()
}

/// A task's text: no control characters, trimmed, at most MAX_TEXT characters.
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect::<String>().trim().to_string()
}

fn load() -> Vec<Task> {
    rt::fs::read_to_string(FILE).map(|s| parse(&s)).unwrap_or_default()
}

fn save(tasks: &[Task]) -> bool {
    let mut s = String::new();
    for t in tasks {
        s.push_str(if t.done { "[x] " } else { "[ ] " });
        s.push_str(&t.text);
        s.push('\n');
    }
    let tmp = format!("{FILE}.new");
    let ok = rt::fs::write(&tmp, s.as_bytes()).is_ok() && {
        let _ = rt::fs::remove(FILE);
        rt::fs::rename(&tmp, FILE).is_ok()
    };
    if !ok {
        log("cannot save the list");
    }
    ok
}

fn log(s: &str) {
    rt::log(&format!("todo: {s}"));
}

fn cli(args: &[String]) -> i32 {
    let mut tasks = load();
    match args.first().map(|s| s.as_str()) {
        Some("--add") => {
            let text = clean(&args[1..].join(" "));
            if text.is_empty() {
                log("refused an empty task");
                return 1;
            }
            if tasks.len() >= MAX_TASKS {
                log("refused: the list is full");
                return 1;
            }
            tasks.push(Task { done: false, text: text.clone() });
            if !save(&tasks) {
                return 1;
            }
            log(&format!("added \"{text}\" ({} tasks)", tasks.len()));
            0
        }
        Some("--done") => {
            let Some(n) = args.get(1).and_then(|s| s.parse::<usize>().ok()).filter(|&n| n >= 1 && n <= tasks.len()) else {
                log("refused: no such task");
                return 1;
            };
            tasks[n - 1].done = true;
            if !save(&tasks) {
                return 1;
            }
            log(&format!("done: \"{}\"", tasks[n - 1].text));
            0
        }
        Some("--list") => {
            for (i, t) in tasks.iter().enumerate() {
                rt::println!("{:>3}. [{}] {}", i + 1, if t.done { 'x' } else { ' ' }, t.text);
            }
            log(&format!("{} tasks, {} done", tasks.len(), tasks.iter().filter(|t| t.done).count()));
            0
        }
        _ => {
            rt::println!("usage: todo [--add TEXT | --done N | --list]");
            2
        }
    }
}

// ---- window ---------------------------------------------------------------------------------

const WIN_W: i32 = 520;
const WIN_H: i32 = 600;
const ROW: i32 = 44;
const LIST_Y: i32 = 128;

struct App {
    tasks: Vec<Task>,
    input: TextBox,
    add: Button,
    clear: Button,
    scroll: i32,
    hover: Option<usize>,
}

impl App {
    fn list_h(&self) -> i32 {
        WIN_H - LIST_Y - 56
    }
    fn max_scroll(&self) -> i32 {
        (self.tasks.len() as i32 * ROW - self.list_h()).max(0)
    }
    fn row_rect(&self, i: usize) -> Rect {
        Rect::new(20, LIST_Y + i as i32 * ROW - self.scroll, WIN_W - 40, ROW - 6)
    }
    fn index_at(&self, x: i32, y: i32) -> Option<usize> {
        if y < LIST_Y || y >= LIST_Y + self.list_h() {
            return None;
        }
        (0..self.tasks.len()).find(|&i| self.row_rect(i).contains(x, y))
    }

    fn changed(&mut self) {
        save(&self.tasks);
        self.scroll = self.scroll.clamp(0, self.max_scroll());
    }

    fn add_task(&mut self) {
        let text = clean(self.input.text());
        if text.is_empty() || self.tasks.len() >= MAX_TASKS {
            return;
        }
        self.tasks.push(Task { done: false, text });
        self.input.set_text("");
        self.changed();
        self.scroll = self.max_scroll();
        log(&format!("added a task ({} in all)", self.tasks.len()));
    }

    fn event(&mut self, e: &abi::Event) -> bool {
        if e.kind == ev::KEY_DOWN && e.code == key::ENTER && self.input.focused {
            self.add_task();
            return true;
        }
        if self.input.event(e) {
            return true;
        }
        if self.add.event(e) {
            self.add_task();
        }
        if self.clear.event(e) {
            let before = self.tasks.len();
            self.tasks.retain(|t| !t.done);
            if self.tasks.len() != before {
                log(&format!("cleared {} done tasks", before - self.tasks.len()));
                self.changed();
            }
        }
        match e.kind {
            ev::WHEEL => self.scroll = (self.scroll + e.code as i32 * ROW).clamp(0, self.max_scroll()),
            ev::MOUSE_MOVE => self.hover = self.index_at(e.x, e.y),
            ev::MOUSE_DOWN => {
                if let Some(i) = self.index_at(e.x, e.y) {
                    let r = self.row_rect(i);
                    if e.x >= r.right() - 40 {
                        self.tasks.remove(i);
                        self.hover = None;
                    } else {
                        self.tasks[i].done = !self.tasks[i].done;
                    }
                    self.changed();
                }
            }
            ev::KEY_DOWN if e.code == key::ESCAPE => return false,
            _ => {}
        }
        true
    }

    fn draw(&mut self, win: &mut Window) {
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        ui::text_styled(&mut c, 20, 18, &tr("To-do"), 26.0, Style::Bold, t.text);
        let left = self.tasks.iter().filter(|x| !x.done).count();
        let sub = format!("{} {}", left, tr("left to do"));
        ui::text(&mut c, 20, 54, &sub, t.text2);
        self.input.draw(&mut c, &t);
        self.add.draw(&mut c, &t);
        let view = Rect::new(0, LIST_Y, WIN_W, self.list_h());
        let old = c.clip();
        c.set_clip(view.intersect(&old));
        for (i, task) in self.tasks.iter().enumerate() {
            let r = self.row_rect(i);
            if r.bottom() < LIST_Y || r.y > view.bottom() {
                continue;
            }
            c.round_rect(r, 10, if self.hover == Some(i) { t.surface_hover } else { t.surface });
            let b = Rect::new(r.x + 12, r.y + (r.h - 20) / 2, 20, 20);
            if task.done {
                c.round_rect(b, 6, t.accent);
                c.hline(b.x + 5, b.y + 10, 4, t.on_accent);
                for k in 0..7 {
                    c.fill_rect(Rect::new(b.x + 8 + k, b.y + 13 - k, 2, 2), t.on_accent);
                }
            } else {
                c.round_rect_outline(b, 6, t.border_strong);
            }
            let text = ui::elide(&task.text, r.w - 100);
            ui::text(&mut c, r.x + 44, r.y + (r.h - ui::line_height()) / 2, &text, if task.done { t.text_disabled } else { t.text });
            if task.done {
                let w = ui::measure(&text);
                c.hline(r.x + 44, r.y + r.h / 2, w, t.text_disabled);
            }
            if self.hover == Some(i) {
                icons::draw_tinted(&mut c, Icon::Close, r.right() - 30, r.y + (r.h - 16) / 2, 16, t.text2);
            }
        }
        c.set_clip(old);
        if self.tasks.is_empty() {
            ui::text_center(&mut c, Rect::new(0, LIST_Y + 40, WIN_W, 40), &tr("Nothing to do. Add a task above."), t.text2);
        }
        self.clear.draw(&mut c, &t);
    }
}

fn main() -> i32 {
    let args = rt::args();
    if !args.is_empty() {
        return cli(&args);
    }
    let mut app = App {
        tasks: load(),
        input: TextBox::new(20, 80, WIN_W - 150, 36).with_placeholder(&tr("Add a task")),
        add: Button::new(WIN_W - 120, 80, 100, 36, &tr("Add")).primary(),
        clear: Button::new(20, WIN_H - 48, 140, 34, &tr("Clear done")),
        scroll: 0,
        hover: None,
    };
    app.input.focused = true;
    let mut win = Window::new(&tr("To-do"), WIN_W, WIN_H);
    log(&format!("ready with {} tasks", app.tasks.len()));
    ui::App::run(&mut win, |win, e| {
        if !app.event(e) {
            return false;
        }
        app.draw(win);
        true
    })
}
