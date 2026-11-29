//! Pointer geometry shared by the window server: which edge of a window the
//! pointer grabs, how a window's rectangle follows a resize drag, and the
//! artwork of every pointer shape ([`abi::cursor`]).

use crate::Rect;
use abi::cursor;

/// Grab band outside a window's frame where the pointer resizes it.
pub const GRAB: i32 = 6;
/// Part of the band inside the frame that still resizes.
pub const INNER: i32 = 4;
/// Distance from a corner, along each side, that grabs both sides.
pub const CORNER: i32 = 16;

/// Sides of a window grabbed by a resize (a bit set of `LEFT`, `RIGHT`,
/// `TOP`, `BOTTOM`; corners have two).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edge(pub u8);

impl Edge {
    pub const LEFT: u8 = 1;
    pub const RIGHT: u8 = 2;
    pub const TOP: u8 = 4;
    pub const BOTTOM: u8 = 8;

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    fn has(self, side: u8) -> bool {
        self.0 & side != 0
    }
    /// The pointer shape shown while this edge is grabbed or hovered.
    pub fn shape(self) -> u32 {
        let (h, v) = (self.has(Self::LEFT) || self.has(Self::RIGHT), self.has(Self::TOP) || self.has(Self::BOTTOM));
        match (h, v) {
            (true, false) => cursor::RESIZE_EW,
            (false, true) => cursor::RESIZE_NS,
            (true, true) if self.has(Self::LEFT) == self.has(Self::TOP) => cursor::RESIZE_NWSE,
            (true, true) => cursor::RESIZE_NESW,
            (false, false) => cursor::ARROW,
        }
    }
}

/// The edge of `r` that a press at (x, y) grabs: the band reaches `GRAB`
/// pixels outside the rectangle and `INNER` pixels inside it; near a corner
/// (within `CORNER` along a side) both sides are grabbed. Empty elsewhere.
pub fn resize_edge(r: Rect, x: i32, y: i32) -> Edge {
    let outer = Rect::new(r.x - GRAB, r.y - GRAB, r.w + 2 * GRAB, r.h + 2 * GRAB);
    if !outer.contains(x, y) || r.inset(INNER).contains(x, y) {
        return Edge(0);
    }
    let (left, right) = (x < r.x + INNER, x >= r.right() - INNER);
    let (top, bottom) = (y < r.y + INNER, y >= r.bottom() - INNER);
    let near_left_or_right = left || right;
    let near_top_or_bottom = top || bottom;
    let mut e = 0;
    if left || (near_top_or_bottom && x < r.x + CORNER) {
        e |= Edge::LEFT;
    } else if right || (near_top_or_bottom && x >= r.right() - CORNER) {
        e |= Edge::RIGHT;
    }
    if top || (near_left_or_right && y < r.y + CORNER) {
        e |= Edge::TOP;
    } else if bottom || (near_left_or_right && y >= r.bottom() - CORNER) {
        e |= Edge::BOTTOM;
    }
    Edge(e)
}

/// Which window a press at (x, y) resizes, given windows from the top down
/// as (outer rectangle, can be resized). The topmost window whose
/// rectangle holds the point decides: its edge if it can be resized and the
/// point is in its band, else nothing. Above that, the outer band of a
/// resizable window takes the press; bands of windows that cannot be
/// resized are ignored.
pub fn band_owner(windows_top_down: &[(Rect, bool)], x: i32, y: i32) -> Option<(usize, Edge)> {
    for (i, &(r, resizable)) in windows_top_down.iter().enumerate() {
        let e = if resizable { resize_edge(r, x, y) } else { Edge(0) };
        if r.contains(x, y) {
            return (!e.is_empty()).then_some((i, e));
        }
        if !e.is_empty() {
            return Some((i, e));
        }
    }
    None
}

/// `start` with the sides in `e` moved by (dx, dy). A side that would make
/// the rectangle smaller than `min_w` x `min_h` stops there; the opposite
/// side never moves.
pub fn resize_rect(start: Rect, e: Edge, dx: i32, dy: i32, min_w: i32, min_h: i32) -> Rect {
    let (mut l, mut t, mut r, mut b) = (start.x, start.y, start.right(), start.bottom());
    if e.has(Edge::LEFT) {
        l = l.saturating_add(dx).min(r - min_w);
    } else if e.has(Edge::RIGHT) {
        r = r.saturating_add(dx).max(l + min_w);
    }
    if e.has(Edge::TOP) {
        t = t.saturating_add(dy).min(b - min_h);
    } else if e.has(Edge::BOTTOM) {
        b = b.saturating_add(dy).max(t + min_h);
    }
    Rect::new(l, t, r - l, b - t)
}

/// [`resize_rect`], with the top side never above `top` (the top of the
/// work area: a title bar must stay reachable).
pub fn resize_rect_within(start: Rect, e: Edge, dx: i32, dy: i32, min_w: i32, min_h: i32, top: i32) -> Rect {
    let r = resize_rect(start, e, dx, dy, min_w, min_h);
    if e.has(Edge::TOP) && r.y < top {
        let b = r.bottom();
        return Rect::new(r.x, top, r.w, (b - top).max(min_h));
    }
    r
}

/// Where a window resized from `start` by edge `e` goes once its size is
/// known to be `w` x `h` (it may be smaller than asked, e.g. when its pixel
/// buffer is full): the sides that were not dragged stay where they were.
pub fn place_resized(start: Rect, e: Edge, w: i32, h: i32) -> Rect {
    let x = if e.has(Edge::LEFT) { start.right() - w } else { start.x };
    let y = if e.has(Edge::TOP) { start.bottom() - h } else { start.y };
    Rect::new(x, y, w, h)
}

/// Where a `w` x `h` tooltip goes for the pointer at (px, py) on a
/// `sw` x `sh` screen: below the pointer's image, or above it when there
/// is no room below, never on the pointer (it would take the pointer away
/// from the control it describes).
pub fn tooltip_place(px: i32, py: i32, w: i32, h: i32, sw: i32, sh: i32) -> (i32, i32) {
    const BELOW: i32 = 22;
    const ABOVE: i32 = 6;
    let y = if py + BELOW + h <= sh { py + BELOW } else { py - ABOVE - h };
    (px.clamp(0, (sw - w).max(0)), y.max(0))
}

/// Where a `w` x `h` menu opened at the pointer (px, py) goes on a
/// `sw` x `sh` screen: right of and below the pointer, flipped to the left
/// or above when it would not fit, and never off the screen.
pub fn menu_place(px: i32, py: i32, w: i32, h: i32, sw: i32, sh: i32) -> (i32, i32) {
    let x = if px + w > sw { px - w } else { px };
    let y = if py + h > sh { py - h } else { py };
    (x.clamp(0, (sw - w).max(0)), y.clamp(0, (sh - h).max(0)))
}

/// Longest pause between the clicks of a double or triple click.
pub const MULTI_CLICK_MS: u64 = 400;
/// Farthest the pointer may move between them.
pub const MULTI_CLICK_SLOP: i32 = 4;

/// Counts double and triple clicks: presses of the same button close in
/// time and place; the count goes 1, 2, 3 and starts again.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClickCounter {
    /// (time in ms, x, y, button) of the last press.
    last: Option<(u64, i32, i32, u32)>,
    count: u32,
}

impl ClickCounter {
    /// Record a press at `now_ms`; returns its click count (1, 2 or 3).
    pub fn press(&mut self, now_ms: u64, x: i32, y: i32, button: u32) -> u32 {
        let near = self.last.is_some_and(|(t, lx, ly, b)| {
            b == button && now_ms >= t && now_ms - t < MULTI_CLICK_MS && (x - lx).abs() <= MULTI_CLICK_SLOP && (y - ly).abs() <= MULTI_CLICK_SLOP
        });
        self.count = if near && self.count < 3 { self.count + 1 } else { 1 };
        self.last = Some((now_ms, x, y, button));
        self.count
    }
}

// ---- artwork: '1' outline, '2' fill, ' ' transparent -------------------------------

#[rustfmt::skip]
const ARROW_ART: [&str; 20] = [
    "1",
    "11",
    "121",
    "1221",
    "12221",
    "122221",
    "1222221",
    "12222221",
    "122222221",
    "1222222221",
    "12222222221",
    "122222222221",
    "1222222111111",
    "1222122221",
    "122112221",
    "1211 12221",
    "11   12221",
    "1     12221",
    "       1221",
    "        11",
];

#[rustfmt::skip]
const TEXT_ART: [&str; 18] = [
    "1111111",
    "1222221",
    "1112111",
    "  121",
    "  121",
    "  121",
    "  121",
    "  121",
    "  121",
    "  121",
    "  121",
    "  121",
    "  121",
    "  121",
    "  121",
    "1112111",
    "1222221",
    "1111111",
];

#[rustfmt::skip]
const HAND_ART: [&str; 19] = [
    "     11",
    "    1221",
    "    1221",
    "    1221",
    "    1221",
    "    1221111",
    "    1221221111",
    "    12212212211",
    " 11 122122122121",
    "1221122222222221",
    "1222122222222221",
    " 122222222222221",
    "  12222222222221",
    "  1222222222221",
    "   122222222221",
    "   12222222221",
    "    122222221",
    "    122222221",
    "    111111111",
];

#[rustfmt::skip]
const BUSY_ART: [&str; 18] = [
    "1111111111111",
    "1222222222221",
    "1111111111111",
    " 12222222221",
    " 12222222221",
    "  122222221",
    "   1222221",
    "    12221",
    "     121",
    "     121",
    "    12221",
    "   1222221",
    "  122222221",
    " 12222222221",
    " 12222222221",
    "1111111111111",
    "1222222222221",
    "1111111111111",
];

#[rustfmt::skip]
const RESIZE_EW_ART: [&str; 11] = [
    "    111     111",
    "   1121     1211",
    "  11221     12211",
    " 112221     122211",
    "1122221111111222211",
    "1222222222222222221",
    "1122221111111222211",
    " 112221     122211",
    "  11221     12211",
    "   1121     1211",
    "    111     111",
];
#[rustfmt::skip]
const RESIZE_NS_ART: [&str; 19] = [
    "        111",
    "       11211",
    "      1122211",
    "     112222211",
    "    11222222211",
    "    12222222221",
    "    11111211111",
    "        121",
    "        121",
    "        121",
    "        121",
    "        121",
    "    11111211111",
    "    12222222221",
    "    11222222211",
    "     112222211",
    "      1122211",
    "       11211",
    "        111",
];
#[rustfmt::skip]
const RESIZE_NWSE_ART: [&str; 19] = [
    "11111111",
    "12222221",
    "12222211",
    "1222211",
    "1222211",
    "12211211",
    "121111211",
    "111  11211",
    "      11211",
    "       11211",
    "        11211",
    "         11211  111",
    "          112111121",
    "           11211221",
    "            1122221",
    "            1122221",
    "           11222221",
    "           12222221",
    "           11111111",
];
#[rustfmt::skip]
const RESIZE_NESW_ART: [&str; 19] = [
    "           11111111",
    "           12222221",
    "           11222221",
    "            1122221",
    "            1122221",
    "           11211221",
    "          112111121",
    "         11211  111",
    "        11211",
    "       11211",
    "      11211",
    "111  11211",
    "121111211",
    "12211211",
    "1222211",
    "1222211",
    "12222211",
    "12222221",
    "11111111",
];
#[rustfmt::skip]
const MOVE_ART: [&str; 19] = [
    "        111",
    "       11211",
    "      1122211",
    "     112222211",
    "    11222222211",
    "   1122222222211",
    "  112211121112211",
    " 112221 121 122211",
    "1122221112111222211",
    "1222222222222222221",
    "1122221112111222211",
    " 112221 121 122211",
    "  112211121112211",
    "   1122222222211",
    "    11222222211",
    "     112222211",
    "      1122211",
    "       11211",
    "        111",
];
#[rustfmt::skip]
const NOT_ALLOWED_ART: [&str; 17] = [
    "      1111111",
    "    11122222111",
    "   1122222222211",
    "  112211111112211",
    "  1222211   11221",
    " 112122211   11211",
    " 1221122211   1221",
    " 12211122211  1221",
    " 1221 1122211 1221",
    " 1221  11222111221",
    " 1221   1122211221",
    " 11211   112221211",
    "  12211   1122221",
    "  112211111112211",
    "   1122222222211",
    "    11122222111",
    "      1111111",
];

/// Artwork of a pointer shape ([`abi::cursor`]) and its hot spot; unknown
/// shapes get the arrow.
pub fn shape_art(shape: u32) -> (&'static [&'static str], (i32, i32)) {
    match shape {
        cursor::TEXT => (&TEXT_ART, (3, 9)),
        cursor::HAND => (&HAND_ART, (5, 0)),
        cursor::MOVE => (&MOVE_ART, (9, 9)),
        cursor::RESIZE_EW => (&RESIZE_EW_ART, (9, 5)),
        cursor::RESIZE_NS => (&RESIZE_NS_ART, (9, 9)),
        cursor::RESIZE_NWSE => (&RESIZE_NWSE_ART, (9, 9)),
        cursor::RESIZE_NESW => (&RESIZE_NESW_ART, (9, 9)),
        cursor::BUSY => (&BUSY_ART, (6, 8)),
        cursor::NOT_ALLOWED => (&NOT_ALLOWED_ART, (9, 8)),
        _ => (&ARROW_ART, (0, 0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;

    #[test]
    fn edges_and_corners() {
        let r = Rect::new(100, 100, 400, 300);
        assert_eq!(resize_edge(r, 97, 250).0, Edge::LEFT);
        assert_eq!(resize_edge(r, 502, 250).0, Edge::RIGHT);
        assert_eq!(resize_edge(r, 300, 96).0, Edge::TOP);
        assert_eq!(resize_edge(r, 300, 403).0, Edge::BOTTOM);
        assert_eq!(resize_edge(r, 98, 98).0, Edge::LEFT | Edge::TOP);
        assert_eq!(resize_edge(r, 503, 398).0, Edge::RIGHT | Edge::BOTTOM);
        assert!(resize_edge(r, 300, 250).is_empty());
        assert!(resize_edge(r, 80, 250).is_empty());
    }

    #[test]
    fn resize_each_side() {
        let s = Rect::new(100, 100, 400, 300);
        assert_eq!(resize_rect(s, Edge(Edge::RIGHT), 50, 0, 160, 100), Rect::new(100, 100, 450, 300));
        assert_eq!(resize_rect(s, Edge(Edge::LEFT), -30, 0, 160, 100), Rect::new(70, 100, 430, 300));
        assert_eq!(resize_rect(s, Edge(Edge::TOP | Edge::LEFT), 10, 20, 160, 100), Rect::new(110, 120, 390, 280));
    }

    #[test]
    fn left_edge_clamps_without_moving_right() {
        let s = Rect::new(100, 100, 400, 300);
        let r = resize_rect(s, Edge(Edge::LEFT), 1000, 0, 160, 100);
        assert_eq!((r.w, r.right()), (160, 500));
        let r = resize_rect(s, Edge(Edge::TOP), 0, 1000, 160, 100);
        assert_eq!((r.h, r.bottom()), (100, 400));
    }

    #[test]
    fn every_shape_has_art_and_hot_spot_inside() {
        for s in 0..abi::cursor::COUNT {
            let (art, (hx, hy)) = shape_art(s);
            assert!(!art.is_empty() && art.len() <= 32 && art.iter().all(|r| r.len() <= 32), "shape {s}");
            assert!(hy >= 0 && (hy as usize) < art.len(), "shape {s}");
            assert!(hx >= 0 && (hx as usize) < art.iter().map(|r| r.len()).max().unwrap(), "shape {s}");
        }
    }

    #[test]
    fn topmost_band_wins() {
        // Window 0 on top at x 300..700; window 1 below at x 0..400.
        let wins = [(Rect::new(300, 100, 400, 300), true), (Rect::new(0, 100, 400, 300), true)];
        // Inside window 0's client area, right on window 1's right edge: no resize.
        assert_eq!(band_owner(&wins, 401, 250), None);
        // Window 0's left band (outside it, over window 1's client area).
        assert_eq!(band_owner(&wins, 296, 250), Some((0, Edge(Edge::LEFT))));
        // Window 1's left band, nothing above it.
        assert_eq!(band_owner(&wins, -3, 250), Some((1, Edge(Edge::LEFT))));
        // A window that cannot be resized neither resizes nor blocks the one below.
        let wins = [(Rect::new(300, 100, 400, 300), false), (Rect::new(0, 100, 296, 300), true)];
        assert_eq!(band_owner(&wins, 298, 250), Some((1, Edge(Edge::RIGHT))));
        assert_eq!(band_owner(&wins, 302, 250), None);
    }

    #[test]
    fn click_counts() {
        let mut c = ClickCounter::default();
        assert_eq!(c.press(1000, 10, 10, 1), 1);
        assert_eq!(c.press(1200, 12, 11, 1), 2);
        assert_eq!(c.press(1400, 12, 11, 1), 3);
        // A fourth click starts again.
        assert_eq!(c.press(1600, 12, 11, 1), 1);
        // Too late, too far, or another button: a new first click.
        assert_eq!(c.press(2100, 12, 11, 1), 1);
        assert_eq!(c.press(2200, 30, 11, 1), 1);
        assert_eq!(c.press(2300, 30, 11, 2), 1);
        assert_eq!(c.press(2400, 30, 11, 2), 2);
        // Time going backwards (a new clock) never counts as a quick click.
        assert_eq!(c.press(10, 30, 11, 2), 1);
    }

    #[test]
    fn menus_stay_on_screen() {
        // Room below and right: at the pointer.
        assert_eq!(menu_place(100, 100, 200, 150, 1600, 900), (100, 100));
        // Bottom-right corner: flipped above and to the left.
        assert_eq!(menu_place(1590, 880, 200, 150, 1600, 900), (1390, 730));
        // Too tall either way: kept on screen, from the top.
        assert_eq!(menu_place(10, 50, 200, 1000, 1600, 900), (10, 0));
        // Larger than the screen: at the origin.
        assert_eq!(menu_place(5, 5, 2000, 100, 1600, 900), (0, 5));
    }

    #[test]
    fn resized_window_keeps_its_fixed_sides() {
        let s = Rect::new(100, 100, 400, 300);
        // The window could only grow to 420 x 310 (its buffer is full):
        // dragging the left / top side must not slide it.
        assert_eq!(place_resized(s, Edge(Edge::LEFT), 420, 300), Rect::new(80, 100, 420, 300));
        assert_eq!(place_resized(s, Edge(Edge::TOP | Edge::LEFT), 420, 310), Rect::new(80, 90, 420, 310));
        assert_eq!(place_resized(s, Edge(Edge::RIGHT | Edge::BOTTOM), 420, 310), Rect::new(100, 100, 420, 310));
    }

    #[test]
    fn top_side_stops_at_the_top() {
        let s = Rect::new(100, 50, 400, 300);
        let r = resize_rect_within(s, Edge(Edge::TOP), 0, -200, 160, 100, 0);
        assert_eq!((r.y, r.bottom()), (0, 350));
        // Other sides are not limited by it.
        let r = resize_rect_within(s, Edge(Edge::BOTTOM), 0, 40, 160, 100, 0);
        assert_eq!(r, Rect::new(100, 50, 400, 340));
    }

    #[test]
    fn tooltips_never_cover_the_pointer() {
        // Room below: under the pointer.
        assert_eq!(tooltip_place(100, 100, 80, 28, 1600, 900), (100, 122));
        // At the bottom: above the pointer, not on it.
        let (x, y) = tooltip_place(100, 890, 80, 28, 1600, 900);
        assert!(y + 28 <= 890 - 2, "tooltip at {x},{y} covers the pointer");
        // At the right edge: kept on screen.
        let (x, _) = tooltip_place(1590, 100, 80, 28, 1600, 900);
        assert_eq!(x, 1520);
    }

    #[test]
    fn edge_shapes() {
        assert_eq!(Edge(Edge::LEFT).shape(), abi::cursor::RESIZE_EW);
        assert_eq!(Edge(Edge::BOTTOM).shape(), abi::cursor::RESIZE_NS);
        assert_eq!(Edge(Edge::LEFT | Edge::TOP).shape(), abi::cursor::RESIZE_NWSE);
        assert_eq!(Edge(Edge::RIGHT | Edge::TOP).shape(), abi::cursor::RESIZE_NESW);
    }
}
