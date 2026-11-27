//! The display list: absolute drawing commands in paint order (backgrounds
//! and borders of a box, then its content), plus link areas.

use alloc::string::String;
use alloc::vec::Vec;

use crate::css::values::Color;
use crate::layout::{BoxId, FragKind, Inner, Layout};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && (x as i64) < self.x as i64 + self.w as i64 && (y as i64) < self.y as i64 + self.h as i64
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DisplayItem {
    /// A filled rectangle.
    Rect { x: i32, y: i32, w: i32, h: i32, color: Color },
    /// Borders of the box (x, y, w, h); widths and colors are top, right, bottom, left.
    Border { x: i32, y: i32, w: i32, h: i32, widths: [i32; 4], colors: [Color; 4] },
    /// A run of text; (x, y) is the top left of its line box, `h` that line's height.
    Text { x: i32, y: i32, w: i32, h: i32, text: String, px: f32, bold: bool, italic: bool, mono: bool, color: Color, underline: bool, strike: bool },
    /// An image to draw scaled into (x, y, w, h); `src` is not resolved.
    Image { x: i32, y: i32, w: i32, h: i32, src: String },
    /// A clickable area (not drawn).
    Link { rect: Rect, href: String },
}

fn c32(v: i64) -> i32 {
    v.clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2) as i32
}

fn rect(x: i64, y: i64, w: i64, h: i64) -> Rect {
    Rect { x: c32(x), y: c32(y), w: c32(w.max(0)), h: c32(h.max(0)) }
}

/// Walks the box tree in paint order without recursion.
fn walk(l: &Layout, items: &mut Vec<DisplayItem>, links: &mut Vec<(Rect, u32)>, paint: bool, mut nodes: Option<&mut Vec<(crate::dom::NodeId, Rect)>>) {
    let Some(root) = l.root else { return };
    if paint && !l.background.is_transparent() {
        items.push(DisplayItem::Rect { x: 0, y: 0, w: l.viewport_w, h: l.height.max(0), color: l.background });
    }
    let root_bg_transparent = l.styles[l.boxes[root].style as usize].background.is_transparent();
    let mut stack: Vec<(BoxId, i64, i64)> = alloc::vec![(root, l.boxes[root].x, l.boxes[root].y)];
    let link = |links: &mut Vec<(Rect, u32)>, items: &mut Vec<DisplayItem>, r: Rect, h: u32| {
        if r.w > 0 && r.h > 0 {
            links.push((r, h));
            if paint {
                if let Some(href) = l.hrefs.get(h as usize) {
                    items.push(DisplayItem::Link { rect: r, href: href.clone() });
                }
            }
        }
    };
    while let Some((id, ax, ay)) = stack.pop() {
        let b = &l.boxes[id];
        let st = &l.styles[b.style as usize];
        if let (Some(ns), Some(n)) = (nodes.as_deref_mut(), b.node)
            && b.inner != Inner::Inline
            && b.inner != Inner::Text
        {
            ns.push((n, rect(ax, ay, b.w, b.h)));
        }
        // The root's background (or the body's, when the root has none) is the canvas.
        let is_canvas = id == root
            || (root_bg_transparent
                && b.node.is_some()
                && l.boxes[root].children.first() == Some(&id)
                && !st.background.is_transparent()
                && st.background == l.background);
        if paint && st.visible && b.inner != Inner::Inline {
            if !st.background.is_transparent() && !is_canvas {
                items.push(DisplayItem::Rect { x: c32(ax), y: c32(ay), w: c32(b.w), h: c32(b.h), color: st.background });
            }
            if b.border.iter().any(|w| *w > 0) {
                let widths = [c32(b.border[0]), c32(b.border[1]), c32(b.border[2]), c32(b.border[3])];
                items.push(DisplayItem::Border { x: c32(ax), y: c32(ay), w: c32(b.w), h: c32(b.h), widths, colors: st.border_color });
            }
            if b.inner == Inner::Replaced {
                if let Some(src) = &b.src {
                    let (x, y) = (ax + b.border[3] + b.padding[3], ay + b.border[0] + b.padding[0]);
                    let w = b.w - b.border[1] - b.border[3] - b.padding[1] - b.padding[3];
                    let h = b.h - b.border[0] - b.border[2] - b.padding[0] - b.padding[2];
                    items.push(DisplayItem::Image { x: c32(x), y: c32(y), w: c32(w.max(0)), h: c32(h.max(0)), src: src.clone() });
                }
            }
        }
        if let Some(h) = b.href {
            if !b.inline_level || b.inner != Inner::Text {
                // Block-level links and atomic inlines inside links are clickable as a whole.
                if b.inner != Inner::Inline && b.inner != Inner::Text {
                    link(links, items, rect(ax, ay, b.w, b.h), h);
                }
            }
        }
        let (cx, cy) = (ax, ay + b.content_dy);
        if let Some(mk) = &b.marker {
            if let FragKind::Marker { text, style } = &mk.kind {
                let ms = &l.styles[*style as usize];
                if paint && ms.visible {
                    items.push(DisplayItem::Text {
                        x: c32(cx + mk.x),
                        y: c32(cy + mk.y),
                        w: c32(mk.w),
                        h: c32(mk.h),
                        text: text.clone(),
                        px: ms.font_size,
                        bold: ms.bold(),
                        italic: false,
                        mono: ms.mono,
                        color: ms.color,
                        underline: false,
                        strike: false,
                    });
                }
            }
        }
        let mut atomics = Vec::new();
        for f in &b.lines {
            match &f.kind {
                FragKind::Text { text, style, href, bg } => {
                    let ts = &l.styles[*style as usize];
                    let (x, y) = (cx + f.x, cy + f.y);
                    if paint && ts.visible {
                        if !bg.is_transparent() {
                            items.push(DisplayItem::Rect { x: c32(x), y: c32(y), w: c32(f.w), h: c32(f.h), color: *bg });
                        }
                        items.push(DisplayItem::Text {
                            x: c32(x),
                            y: c32(y),
                            w: c32(f.w),
                            h: c32(f.h),
                            text: text.clone(),
                            px: ts.font_size,
                            bold: ts.bold(),
                            italic: ts.italic,
                            mono: ts.mono,
                            color: ts.color,
                            underline: ts.underline,
                            strike: ts.strike,
                        });
                    }
                    if let Some(h) = href {
                        link(links, items, rect(x, y, f.w, f.h), *h);
                    }
                }
                FragKind::Atomic(c) => atomics.push(*c),
                FragKind::Marker { .. } => {}
            }
        }
        for &c in atomics.iter().rev() {
            stack.push((c, cx + l.boxes[c].x, cy + l.boxes[c].y));
        }
        for &c in b.children.iter().rev() {
            let k = &l.boxes[c];
            if !k.inline_level {
                stack.push((c, cx + k.x, cy + k.y));
            }
        }
    }
}

/// The drawing commands for a laid-out page, back to front.
pub fn display_list(layout: &Layout) -> Vec<DisplayItem> {
    let mut items = Vec::new();
    let mut links = Vec::new();
    walk(layout, &mut items, &mut links, true, None);
    items
}

/// Absolute link areas (used by [`Layout::link_at`]).
pub fn link_regions(layout: &Layout) -> Vec<(Rect, u32)> {
    let mut items = Vec::new();
    let mut links = Vec::new();
    walk(layout, &mut items, &mut links, false, None);
    links
}

/// Absolute border boxes of the elements that have one (blocks and atomic
/// inlines), parents before children.
pub fn node_boxes(layout: &Layout) -> Vec<(crate::dom::NodeId, Rect)> {
    let (mut items, mut links, mut nodes) = (Vec::new(), Vec::new(), Vec::new());
    walk(layout, &mut items, &mut links, false, Some(&mut nodes));
    nodes
}

/// The innermost element box under (x, y).
pub fn node_at(boxes: &[(crate::dom::NodeId, Rect)], x: i32, y: i32) -> Option<crate::dom::NodeId> {
    boxes.iter().rev().find(|(_, r)| r.contains(x, y)).map(|(n, _)| *n)
}
