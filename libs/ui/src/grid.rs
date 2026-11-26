//! The `Grid` widget (a sortable table with
//! column headers, icons, selection, hover, keyboard navigation and
//! scrolling).

use alloc::string::String;
use alloc::vec::Vec;

use crate::{Canvas, Event, Icon, Rect, Style, Theme, color, ev, key, line_height, measure, text, text_styled};

pub use gfx::layout::{Size, column, row};

// ---- grid ------------------------------------------------------------------------------

pub struct GridColumn {
    pub title: String,
    pub size: Size,
    pub align_right: bool,
}

impl GridColumn {
    pub fn new(title: &str, size: Size) -> GridColumn {
        GridColumn { title: String::from(title), size, align_right: false }
    }
    pub fn right(mut self) -> GridColumn {
        self.align_right = true;
        self
    }
}

#[derive(Clone)]
pub struct GridRow {
    /// Stable identity (selection survives re-sorting and refreshes).
    pub id: u64,
    pub icon: Option<Icon>,
    pub cells: Vec<String>,
    /// Numeric sort keys per column; NaN sorts that column by its text.
    pub keys: Vec<f64>,
    /// Optional emphasis per cell (0..1), drawn as an accent tint (e.g. CPU load).
    pub heat: Vec<f32>,
}

impl GridRow {
    pub fn new(id: u64, cells: Vec<String>) -> GridRow {
        GridRow { id, icon: None, cells, keys: Vec::new(), heat: Vec::new() }
    }
}

pub enum GridEvent {
    None,
    Selected(u64),
    Activated(u64),
    Context(u64, i32, i32),
    Sorted,
}

pub struct Grid {
    pub rect: Rect,
    pub columns: Vec<GridColumn>,
    pub rows: Vec<GridRow>,
    pub selected: Option<u64>,
    pub hover: Option<usize>,
    pub scroll: i32,
    pub row_h: i32,
    pub header_h: i32,
    /// (column, descending)
    pub sort: Option<(usize, bool)>,
}

impl Grid {
    pub fn new(r: Rect, columns: Vec<GridColumn>) -> Grid {
        Grid { rect: r, columns, rows: Vec::new(), selected: None, hover: None, scroll: 0, row_h: 34, header_h: 34, sort: None }
    }

    fn col_rects(&self) -> Vec<Rect> {
        let sizes: Vec<Size> = self.columns.iter().map(|c| c.size).collect();
        row(Rect::new(self.rect.x + 8, self.rect.y, self.rect.w - 22, self.header_h), 8, &sizes)
    }

    fn body(&self) -> Rect {
        Rect::new(self.rect.x, self.rect.y + self.header_h, self.rect.w, self.rect.h - self.header_h)
    }

    fn max_scroll(&self) -> i32 {
        (self.rows.len() as i32 * self.row_h - self.body().h + 4).max(0)
    }

    fn index_at(&self, y: i32) -> Option<usize> {
        let b = self.body();
        if y < b.y || y >= b.bottom() {
            return None;
        }
        let i = ((y - b.y + self.scroll) / self.row_h) as usize;
        if i < self.rows.len() { Some(i) } else { None }
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected.and_then(|id| self.rows.iter().position(|r| r.id == id))
    }

    /// Replace the rows (keeps selection by id and re-applies the sort).
    pub fn set_rows(&mut self, rows: Vec<GridRow>) {
        self.rows = rows;
        if self.selected.is_some() && self.selected_index().is_none() {
            self.selected = None;
        }
        self.apply_sort();
        self.scroll = self.scroll.min(self.max_scroll());
    }

    pub fn apply_sort(&mut self) {
        let Some((c, desc)) = self.sort else { return };
        self.rows.sort_by(|a, b| {
            let ka = a.keys.get(c).copied().unwrap_or(f64::NAN);
            let kb = b.keys.get(c).copied().unwrap_or(f64::NAN);
            let ord = if !ka.is_nan() && !kb.is_nan() {
                ka.partial_cmp(&kb).unwrap_or(core::cmp::Ordering::Equal)
            } else {
                let ta = a.cells.get(c).map(|s| s.to_lowercase()).unwrap_or_default();
                let tb = b.cells.get(c).map(|s| s.to_lowercase()).unwrap_or_default();
                ta.cmp(&tb)
            };
            if desc { ord.reverse() } else { ord }
        });
    }

    pub fn ensure_visible(&mut self, i: usize) {
        let y = i as i32 * self.row_h;
        let h = self.body().h;
        if y < self.scroll {
            self.scroll = y;
        }
        if y + self.row_h > self.scroll + h {
            self.scroll = y + self.row_h - h;
        }
    }

    pub fn event(&mut self, e: &Event, double: bool) -> GridEvent {
        match e.kind {
            ev::MOUSE_MOVE => {
                self.hover = if self.rect.contains(e.x, e.y) { self.index_at(e.y) } else { None };
                GridEvent::None
            }
            ev::MOUSE_LEAVE => {
                self.hover = None;
                GridEvent::None
            }
            ev::MOUSE_DOWN if self.rect.contains(e.x, e.y) => {
                if e.y < self.rect.y + self.header_h {
                    // Header click: sort by that column, toggling direction.
                    if let Some(c) = self.col_rects().iter().position(|r| e.x >= r.x && e.x < r.right() + 8) {
                        let desc = match self.sort {
                            Some((sc, d)) if sc == c => !d,
                            // numbers default to largest first, text to A..Z
                            _ => self.rows.first().and_then(|r| r.keys.get(c)).is_some_and(|k| !k.is_nan()),
                        };
                        self.sort = Some((c, desc));
                        self.apply_sort();
                        return GridEvent::Sorted;
                    }
                    return GridEvent::None;
                }
                let Some(i) = self.index_at(e.y) else { return GridEvent::None };
                let id = self.rows[i].id;
                self.selected = Some(id);
                if e.code == abi::button::RIGHT {
                    GridEvent::Context(id, e.x, e.y)
                } else if double {
                    GridEvent::Activated(id)
                } else {
                    GridEvent::Selected(id)
                }
            }
            ev::WHEEL if self.rect.contains(e.x, e.y) => {
                self.scroll = (self.scroll + e.code as i32 * self.row_h * 2).clamp(0, self.max_scroll());
                GridEvent::None
            }
            ev::KEY_DOWN => {
                let n = self.rows.len();
                if n == 0 {
                    return GridEvent::None;
                }
                let page = (self.body().h / self.row_h).max(1) as usize;
                let cur = self.selected_index().unwrap_or(0);
                let new = match e.code {
                    key::UP => cur.saturating_sub(1),
                    key::DOWN => (cur + 1).min(n - 1),
                    key::HOME => 0,
                    key::END => n - 1,
                    key::PAGEUP => cur.saturating_sub(page),
                    key::PAGEDOWN => (cur + page).min(n - 1),
                    key::ENTER | key::KP_ENTER => return GridEvent::Activated(self.rows[cur].id),
                    _ => return GridEvent::None,
                };
                self.selected = Some(self.rows[new].id);
                self.ensure_visible(new);
                GridEvent::Selected(self.rows[new].id)
            }
            _ => GridEvent::None,
        }
    }

    pub fn draw(&self, c: &mut Canvas, t: &Theme) {
        let r = self.rect;
        let cols = self.col_rects();
        let lh = line_height();
        // header
        for (i, (col, cr)) in self.columns.iter().zip(cols.iter()).enumerate() {
            let active = self.sort.is_some_and(|(sc, _)| sc == i);
            let label = match self.sort {
                Some((sc, d)) if sc == i => alloc::format!("{} {}", col.title, if d { "▾" } else { "▴" }),
                _ => col.title.clone(),
            };
            let tw = measure(&label);
            let x = if col.align_right { cr.right() - tw - 4 } else { cr.x + 4 };
            text_styled(
                c,
                x,
                r.y + (self.header_h - lh) / 2,
                &label,
                13.0,
                if active { Style::Bold } else { Style::Regular },
                if active { t.text } else { t.text2 },
            );
        }
        let body = self.body();
        c.round_rect(body, 8, t.surface);
        let old = c.clip();
        c.set_clip(body.intersect(&old));
        let first = (self.scroll / self.row_h).max(0) as usize;
        let sel = self.selected_index();
        for i in first..self.rows.len() {
            let y = body.y + i as i32 * self.row_h - self.scroll;
            if y > body.bottom() {
                break;
            }
            let row = Rect::new(body.x + 4, y + 1, body.w - 8, self.row_h - 2);
            if sel == Some(i) {
                c.round_rect(row, 6, color::alpha(t.accent, if t.dark { 70 } else { 45 }));
                c.round_rect(Rect::new(row.x, row.y + row.h / 4, 3, row.h / 2), 1, t.accent);
            } else if self.hover == Some(i) {
                c.round_rect(row, 6, t.surface_hover);
            }
            let rr = &self.rows[i];
            let ty = y + (self.row_h - lh) / 2;
            for (k, cr) in cols.iter().enumerate() {
                let Some(cell) = rr.cells.get(k) else { continue };
                let mut x0 = cr.x + 4;
                if k == 0
                    && let Some(icon) = rr.icon
                {
                    let s = (self.row_h - 12).min(22);
                    crate::icons::draw(c, icon, x0, y + (self.row_h - s) / 2, s);
                    x0 += s + 10;
                }
                if let Some(&h) = rr.heat.get(k)
                    && h > 0.01
                {
                    let hr = Rect::new(cr.x - 2, y + 5, cr.w + 4, self.row_h - 10);
                    c.round_rect(hr, 5, color::alpha(t.accent, (25.0 + h.min(1.0) * 130.0) as u8));
                }
                let cell_clip = Rect::new(x0, row.y, cr.right() - x0, row.h).intersect(&body).intersect(&old);
                c.set_clip(cell_clip);
                let tw = measure(cell);
                let x = if self.columns[k].align_right { cr.right() - tw - 4 } else { x0 };
                text(c, x, ty, cell, if k == 0 { t.text } else { t.text2 });
                c.set_clip(body.intersect(&old));
            }
        }
        c.set_clip(old);
        let total = self.rows.len() as i32 * self.row_h;
        if total > body.h {
            let th = (body.h * body.h / total).max(24);
            let ty = body.y + (body.h - th) * self.scroll / self.max_scroll().max(1);
            c.round_rect(Rect::new(body.right() - 6, ty, 4, th), 2, color::alpha(t.text, 80));
        }
    }
}
