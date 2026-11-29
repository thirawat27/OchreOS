//! The window menu opened by a right click on a title bar: Minimize,
//! Maximize / Restore, Always on top, Close. It is a borderless popup owned
//! by the window server and drawn by it, like the crash message box.

use alloc::vec::Vec;

use abi::{Rect, win};
use gfx::{Canvas, Theme, color};
use text::{FontSet, Style};

/// Height of one row.
pub const ROW: i32 = 32;
/// Space above the first and below the last row.
pub const PAD: i32 = 4;
/// Width of the menu.
pub const WIDTH: i32 = 220;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Minimize,
    Maximize,
    Restore,
    /// Always on top; `true` when the window already is.
    OnTop(bool),
    Close,
}

/// The rows offered for a window with these flags.
pub fn items(flags: u32, maximized: bool) -> Vec<Item> {
    let mut v = Vec::new();
    if flags & win::DIALOG == 0 {
        v.push(Item::Minimize);
    }
    if flags & win::RESIZABLE != 0 {
        v.push(if maximized { Item::Restore } else { Item::Maximize });
    }
    v.push(Item::OnTop(flags & win::TOPMOST != 0));
    v.push(Item::Close);
    v
}

pub fn label(item: Item, thai: bool) -> &'static str {
    match (item, thai) {
        (Item::Minimize, false) => "Minimize",
        (Item::Minimize, true) => "ย่อหน้าต่าง",
        (Item::Maximize, false) => "Maximize",
        (Item::Maximize, true) => "ขยายเต็มจอ",
        (Item::Restore, false) => "Restore",
        (Item::Restore, true) => "คืนขนาดเดิม",
        (Item::OnTop(_), false) => "Always on top",
        (Item::OnTop(_), true) => "อยู่บนสุดเสมอ",
        (Item::Close, false) => "Close",
        (Item::Close, true) => "ปิด",
    }
}

/// Size of a menu with `n` rows.
pub fn height(n: usize) -> i32 {
    n as i32 * ROW + 2 * PAD
}

/// The row at client y, if any.
pub fn row_at(n: usize, y: i32) -> Option<usize> {
    let r = (y - PAD).div_euclid(ROW);
    (y >= PAD && (r as usize) < n).then_some(r as usize)
}

/// Where a menu opened at the pointer (x, y) goes on a w x h screen: below
/// and right of the pointer, flipped when it would not fit.
pub fn place(x: i32, y: i32, mh: i32, sw: i32, sh: i32) -> (i32, i32) {
    let mx = if x + WIDTH > sw { (x - WIDTH).max(0) } else { x };
    let my = if y + mh > sh { (y - mh).max(0) } else { y };
    (mx, my)
}

pub fn draw(c: &mut Canvas, fonts: &mut FontSet, t: &Theme, items: &[Item], hover: Option<usize>, thai: bool) {
    let (w, h) = (c.width, c.height);
    c.clear(t.surface);
    c.rect(Rect::new(0, 0, w, h), t.border);
    let lh = fonts.line_height(13.0);
    for (i, &it) in items.iter().enumerate() {
        let row = Rect::new(PAD, PAD + i as i32 * ROW, w - 2 * PAD, ROW);
        if hover == Some(i) {
            c.round_rect(row, 5, t.surface_hover);
        }
        if let Item::OnTop(true) = it {
            fonts.draw(c, row.x + 10, row.y + (ROW - lh) / 2, "✓", 13.0, Style::Bold, t.accent);
        }
        let col = if it == Item::Close { color::hex(0xc42b1c) } else { t.text };
        fonts.draw(c, row.x + 32, row.y + (ROW - lh) / 2, label(it, thai), 13.0, Style::Regular, col);
    }
}
