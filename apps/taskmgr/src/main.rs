//! Task Manager: processes with CPU and memory use (End task), and live
//! performance graphs for every CPU core and for memory.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::{Event, ProcInfo, Rect, ev, key};
use ui::{Button, Icon, ListItem, ListView, Segmented, Style, Window, color, dialog, tr};

rt::entry!(main);

const W: i32 = 900;
const H: i32 = 600;
const HISTORY: usize = 60;
const TICK_MS: u64 = 1000;

fn cstr(b: &[u8]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

struct Sample {
    at: u64,
    procs: Vec<ProcInfo>,
    cpus: Vec<abi::CpuStat>,
}

fn sample() -> Sample {
    Sample { at: rt::time::uptime_ms(), procs: rt::proc::ps(), cpus: rt::cpu_stats() }
}

struct Row {
    pid: u32,
    name: String,
    cpu: f32,
    mem_kb: u64,
    threads: u32,
    state: u32,
    core: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Cpu,
    Mem,
    Name,
}

struct Mgr {
    prev: Sample,
    rows: Vec<Row>,
    core_hist: Vec<Vec<f32>>, // per core, 0..1
    mem_hist: Vec<f32>,
    total_hist: Vec<f32>,
    sort: Sort,
}

impl Mgr {
    fn update(&mut self) {
        let now = sample();
        let dt = (now.at - self.prev.at).max(1) as f32;
        let ncpu = now.cpus.len().max(1) as f32;
        let mut rows = Vec::new();
        for p in &now.procs {
            if p.state == 3 {
                continue;
            }
            let before = self.prev.procs.iter().find(|q| q.pid == p.pid).map(|q| q.cpu_ms).unwrap_or(p.cpu_ms);
            let cpu = ((p.cpu_ms.saturating_sub(before)) as f32 / dt / ncpu * 100.0).min(100.0);
            rows.push(Row { pid: p.pid, name: cstr(&p.name), cpu, mem_kb: p.mem_kb, threads: p.threads, state: p.state, core: p.cpu });
        }
        match self.sort {
            Sort::Cpu => rows.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(core::cmp::Ordering::Equal).then(b.mem_kb.cmp(&a.mem_kb))),
            Sort::Mem => rows.sort_by(|a, b| b.mem_kb.cmp(&a.mem_kb)),
            Sort::Name => rows.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        }
        self.rows = rows;
        if self.core_hist.len() != now.cpus.len() {
            self.core_hist = alloc::vec![alloc::vec![0.0; HISTORY]; now.cpus.len()];
        }
        let mut total = 0.0;
        for (i, c) in now.cpus.iter().enumerate() {
            let p = self.prev.cpus.get(i).copied().unwrap_or(*c);
            let busy = c.busy_ms.saturating_sub(p.busy_ms) as f32;
            let idle = c.idle_ms.saturating_sub(p.idle_ms) as f32;
            let u = if busy + idle > 0.0 { busy / (busy + idle) } else { 0.0 };
            total += u;
            let h = &mut self.core_hist[i];
            h.remove(0);
            h.push(u);
        }
        self.total_hist.remove(0);
        self.total_hist.push(total / ncpu);
        let si = rt::sysinfo();
        self.mem_hist.remove(0);
        self.mem_hist.push(if si.total_mem > 0 { 1.0 - si.free_mem as f32 / si.total_mem as f32 } else { 0.0 });
        self.prev = now;
    }
}

fn graph(c: &mut gfx::Canvas, t: &gfx::Theme, r: Rect, hist: &[f32], col: gfx::Px, label: &str, value: &str) {
    c.round_rect(r, 10, t.surface);
    c.round_rect_outline(r, 10, t.border);
    let g = Rect::new(r.x + 12, r.y + 34, r.w - 24, r.h - 46);
    // grid
    for i in 1..4 {
        c.hline(g.x, g.y + g.h * i / 4, g.w, color::alpha(t.text, 18));
    }
    let n = hist.len();
    if n >= 2 {
        let px = |i: usize| g.x + (i as i32 * (g.w - 1)) / (n as i32 - 1);
        let py = |v: f32| g.bottom() - 1 - (v.clamp(0.0, 1.0) * (g.h - 2) as f32) as i32;
        // area fill (vertical gradient-ish: translucent accent)
        for x in g.x..g.right() {
            let fi = (x - g.x) as f32 * (n - 1) as f32 / (g.w - 1).max(1) as f32;
            let i0 = (fi as usize).min(n - 2);
            let f = fi - i0 as f32;
            let v = hist[i0] * (1.0 - f) + hist[i0 + 1] * f;
            let y = py(v);
            let hh = g.bottom() - y;
            if hh > 0 {
                c.fill_rect(Rect::new(x, y, 1, hh), color::alpha(col, 46));
            }
        }
        for i in 0..n - 1 {
            c.line(px(i), py(hist[i]), px(i + 1), py(hist[i + 1]), col, 2);
        }
    }
    ui::text_styled(c, r.x + 12, r.y + 10, label, 13.0, Style::Bold, t.text);
    let vw = ui::measure(value);
    ui::text(c, r.right() - vw - 12, r.y + 10, value, t.text2);
}

fn main() -> i32 {
    let mut win = Window::with_flags(&tr("Task Manager"), -1, -1, W, H, abi::win::CENTER | abi::win::RESIZABLE);
    let mut m = Mgr { prev: sample(), rows: Vec::new(), core_hist: Vec::new(), mem_hist: alloc::vec![0.0; HISTORY], total_hist: alloc::vec![0.0; HISTORY], sort: Sort::Cpu };
    rt::time::sleep_ms(200);
    m.update();
    let mut tabs = Segmented::new(Rect::new(16, 12, 260, 34), &[&tr("Processes"), &tr("Performance")], 0);
    let mut list = ListView::new(Rect::new(16, 92, W - 32, H - 160));
    list.row_h = 34;
    let mut end = Button::new(W - 136, H - 54, 120, 36, &tr("End task")).with_icon(Icon::Close);
    let mut selected_pid: Option<u32> = None;
    rt::win::timer_set(win.id(), TICK_MS);
    let headers = [(tr("Name"), 0), (tr("PID"), 1), (tr("CPU"), 2), (tr("Memory"), 3), (tr("Threads"), 4)];

    ui::App::run(&mut win, |win, e: &Event| {
        let (w, h) = (win.width, win.height);
        list.rect = Rect::new(16, 92, w - 32, h - 160);
        end.rect = Rect::new(w - 136, h - 54, 120, 36);
        let cols = [list.rect.x + 52, list.rect.x + w / 2 - 60, list.rect.x + w / 2 + 40, list.rect.x + w / 2 + 150, list.rect.x + w / 2 + 290];
        if e.kind == ev::TIMER {
            rt::win::timer_set(win.id(), TICK_MS);
            m.update();
        }
        tabs.event(e);
        if tabs.selected == 0 {
            let dbl = win.is_double_click(e);
            list.event(e, dbl);
            if let Some(i) = list.selected {
                selected_pid = m.rows.get(i).map(|r| r.pid);
            }
            if e.kind == ev::MOUSE_DOWN && e.y >= 62 && e.y < 90 {
                if e.x >= cols[3] - 10 && e.x < cols[4] - 10 {
                    m.sort = Sort::Mem;
                } else if e.x >= cols[2] - 10 && e.x < cols[3] - 10 {
                    m.sort = Sort::Cpu;
                } else if e.x < cols[1] {
                    m.sort = Sort::Name;
                }
                m.update();
            }
            let do_end = end.event(e) || (e.kind == ev::KEY_DOWN && e.code == key::DELETE);
            if do_end {
                if let Some(pid) = selected_pid {
                    let name = m.rows.iter().find(|r| r.pid == pid).map(|r| r.name.clone()).unwrap_or_default();
                    if name == "desktop" || pid <= 1 {
                        dialog::error(&tr("Task Manager"), &tr("This system process cannot be ended."));
                    } else if rt::proc::kill(pid).is_err() {
                        dialog::error(&tr("Task Manager"), &format!("{} {}", tr("Cannot end"), name));
                    } else {
                        selected_pid = None;
                        rt::time::sleep_ms(50);
                        m.update();
                    }
                }
            }
        }
        // rows -> list items
        list.items = m
            .rows
            .iter()
            .map(|r| ListItem { icon: Some(ui::icons::for_app(&r.name)), text: r.name.clone(), detail: String::new(), extra: String::new() })
            .collect();
        list.selected = selected_pid.and_then(|p| m.rows.iter().position(|r| r.pid == p));

        // ---- paint ----
        let t = win.theme;
        let mut c = win.canvas();
        c.clear(t.bg);
        tabs.draw(&mut c, &t);
        let si = rt::sysinfo();
        let summary = format!("{} {}   ·   CPU {:.0}%   ·   {} {}", m.rows.len(), tr("processes"), m.total_hist[HISTORY - 1] * 100.0, tr("Memory"), dialog::human_size(si.total_mem - si.free_mem));
        let sw = ui::measure(&summary);
        ui::text(&mut c, w - sw - 20, 21, &summary, t.text2);
        if tabs.selected == 0 {
            // header
            for (i, (label, _)) in headers.iter().enumerate() {
                let active = (i == 0 && m.sort == Sort::Name) || (i == 2 && m.sort == Sort::Cpu) || (i == 3 && m.sort == Sort::Mem);
                let x = if i == 0 { list.rect.x + 12 } else { cols[i] };
                let s = if active { format!("{} ▾", label) } else { label.clone() };
                ui::text_styled(&mut c, x, 68, &s, 13.0, if active { Style::Bold } else { Style::Regular }, if active { t.text } else { t.text2 });
            }
            c.round_rect(list.rect, 8, t.surface);
            list.cols = (cols[1] - list.rect.x, 0);
            list.draw(&mut c, &t);
            // numeric columns drawn over the list rows
            let old = c.clip();
            c.set_clip(list.rect.intersect(&old));
            for (i, r) in m.rows.iter().enumerate() {
                let y = list.rect.y + i as i32 * list.row_h - list.scroll + (list.row_h - ui::line_height()) / 2;
                if y > list.rect.bottom() {
                    break;
                }
                let heat = (r.cpu / 50.0).min(1.0);
                if r.cpu >= 1.0 {
                    let cr = Rect::new(cols[2] - 8, y - 6, 80, ui::line_height() + 12);
                    c.round_rect(cr, 5, color::alpha(t.accent, (30.0 + heat * 120.0) as u8));
                }
                let state = match r.state {
                    0 => "",
                    2 => "  ·  zz",
                    _ => "",
                };
                ui::text(&mut c, cols[1], y, &format!("{}", r.pid), t.text2);
                ui::text(&mut c, cols[2], y, &format!("{:.1}%", r.cpu), t.text);
                ui::text(&mut c, cols[3], y, &dialog::human_size(r.mem_kb * 1024), t.text);
                ui::text(&mut c, cols[4], y, &format!("{}  ·  CPU {}{}", r.threads, r.core, state), t.text2);
            }
            c.set_clip(old);
            end.enabled = selected_pid.is_some();
            end.draw(&mut c, &t);
        } else {
            // performance: overall CPU + memory on top, then one graph per core
            let top = Rect::new(16, 62, w - 32, 170);
            let half = (top.w - 12) / 2;
            let cpu_now = m.total_hist[HISTORY - 1] * 100.0;
            graph(&mut c, &t, Rect::new(top.x, top.y, half, top.h), &m.total_hist, t.accent, &tr("CPU (all cores)"), &format!("{:.0}%  ·  {} {}", cpu_now, si.ncpu, tr("cores")));
            let mem_used = si.total_mem - si.free_mem;
            graph(
                &mut c,
                &t,
                Rect::new(top.x + half + 12, top.y, half, top.h),
                &m.mem_hist,
                color::hex(0x8b5cf6),
                &tr("Memory"),
                &format!("{} / {}", dialog::human_size(mem_used), dialog::human_size(si.total_mem)),
            );
            let n = m.core_hist.len().max(1) as i32;
            let per_row = if n <= 4 { n } else { (n + 1) / 2 };
            let rows = (n + per_row - 1) / per_row;
            let gy = top.bottom() + 12;
            let gh = ((h - gy - 16) / rows - 12).max(60);
            let gw = (w - 32 - (per_row - 1) * 12) / per_row;
            for (i, hist) in m.core_hist.iter().enumerate() {
                let i = i as i32;
                let r = Rect::new(16 + (i % per_row) * (gw + 12), gy + (i / per_row) * (gh + 12), gw, gh);
                let now = hist[HISTORY - 1] * 100.0;
                let runnable = m.prev.cpus.get(i as usize).map(|c| c.runnable).unwrap_or(0);
                graph(&mut c, &t, r, hist, color::hex(0x0ea5e9), &format!("CPU {}", i), &format!("{:.0}%  ·  {} {}", now, runnable, tr("ready")));
            }
        }
        win.invalidate_all();
        true
    })
}
