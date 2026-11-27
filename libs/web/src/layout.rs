//! Layout (CSS 2.1 visual formatting model, simplified; CSS Flexbox subset):
//! the box tree is built from the styled DOM, then block formatting
//! (with margin collapsing), inline formatting (line breaking, text-align),
//! replaced images, list markers, simple flex containers and automatic table
//! layout compute every box's position and size.
//!
//! Positions are relative: a block-level box is placed relative to its
//! parent's border box; line fragments and inline-level atomic boxes are
//! placed relative to the border box of the block container whose lines hold
//! them. [`crate::paint`] turns that into absolute coordinates.

use alloc::string::String;
use alloc::vec::Vec;

use crate::css::values::{Color, round};
use crate::css::{Stylesheet, parse_stylesheet, ua::UA_CSS};
use crate::dom::{Document, NodeData, NodeId};
use crate::style::{self, Align, Display, Justify, LineHeight, ListStyle, Style, Sz, TextAlign, TextTransform, VAlign, WhiteSpace};
use crate::{Limits, TextMeasure};

pub type BoxId = usize;

/// What a box contains and how it lays out its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inner {
    /// Block container (block or inline children, never both after fix-up).
    Flow,
    Flex,
    Table,
    RowGroup,
    Row,
    /// An inline box (`span`, `a`): its children are inline-level.
    Inline,
    Text,
    /// Replaced content: `img` (with `src`) or `svg`/`video`/`canvas`/`iframe`/`embed`.
    Replaced,
    Br,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FragKind {
    Text {
        text: String,
        style: u32,
        href: Option<u32>,
        bg: Color,
    },
    /// An atomic inline (inline-block, image, ...) laid out as box `id`.
    Atomic(BoxId),
    /// A list marker drawn in the style of its list item.
    Marker {
        text: String,
        style: u32,
    },
}

/// A piece of a line, relative to the owning block container's border box.
#[derive(Clone, Debug, PartialEq)]
pub struct Frag {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
    pub kind: FragKind,
}

#[derive(Clone, Debug)]
pub struct LBox {
    pub inner: Inner,
    /// Takes part in an inline formatting context (inline, text, br, atomic inlines).
    pub inline_level: bool,
    /// Index into [`Layout::styles`].
    pub style: u32,
    pub node: Option<NodeId>,
    /// Index into [`Layout::hrefs`] of the enclosing link.
    pub href: Option<u32>,
    pub text: String,
    pub src: Option<String>,
    pub children: Vec<BoxId>,
    /// Border box, relative (see the module documentation).
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
    pub margin: [i64; 4],
    pub border: [i64; 4],
    pub padding: [i64; 4],
    /// Line fragments when this box holds inline content.
    pub lines: Vec<Frag>,
    pub marker: Option<Frag>,
    /// Vertical offset of the content (table cells with `vertical-align`).
    pub content_dy: i64,
    /// Width and height used when the style says `auto` (form controls, replaced elements).
    pub default_size: (Option<i64>, Option<i64>),
    /// Columns spanned (table cells).
    pub colspan: u32,
    epoch: u32,
    intrinsic: Option<(i64, i64)>,
    pub anonymous: bool,
}

impl LBox {
    fn new(inner: Inner, inline_level: bool, style: u32, node: Option<NodeId>, href: Option<u32>) -> LBox {
        LBox {
            inner,
            inline_level,
            style,
            node,
            href,
            text: String::new(),
            src: None,
            children: Vec::new(),
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            margin: [0; 4],
            border: [0; 4],
            padding: [0; 4],
            lines: Vec::new(),
            marker: None,
            content_dy: 0,
            default_size: (None, None),
            colspan: 1,
            epoch: 0,
            intrinsic: None,
            anonymous: false,
        }
    }
}

/// The laid-out page.
pub struct Layout {
    pub boxes: Vec<LBox>,
    pub styles: Vec<Style>,
    pub hrefs: Vec<String>,
    pub root: Option<BoxId>,
    pub viewport_w: i32,
    /// Total page height in px.
    pub height: i32,
    /// Canvas color (the root's or the body's background).
    pub background: Color,
    /// Absolute link areas, in paint order.
    pub links: Vec<(crate::paint::Rect, u32)>,
}

impl Layout {
    pub fn height(&self) -> i32 {
        self.height
    }

    /// The link under (x, y), the topmost one if several overlap.
    pub fn link_at(&self, x: i32, y: i32) -> Option<&str> {
        self.links.iter().rev().find(|(r, _)| r.contains(x, y)).and_then(|(_, h)| self.hrefs.get(*h as usize)).map(|s| s.as_str())
    }
}

/// Largest coordinate kept anywhere in layout.
const MAX_COORD: i64 = 1 << 40;
/// Default size of an image whose size is unknown.
pub const DEFAULT_IMAGE: (i64, i64) = (32, 32);

fn px(v: f32) -> i64 {
    (round(v as f64) as i64).clamp(-MAX_COORD, MAX_COORD)
}

fn clampc(v: i64) -> i64 {
    v.clamp(-MAX_COORD, MAX_COORD)
}

fn resolve(s: Sz, base: i64) -> Option<i64> {
    match s {
        Sz::Px(v) => Some(px(v)),
        Sz::Pct(p) => Some(clampc((base as f64 * p as f64 / 100.0) as i64)),
        _ => None,
    }
}

fn resolve0(s: Sz, base: i64) -> i64 {
    resolve(s, base).unwrap_or(0)
}

/// Lays out `doc` with the user-agent sheet and `author_sheets` (in cascade
/// order) for a viewport `viewport_w` px wide.
pub fn layout(doc: &Document, author_sheets: &[Stylesheet], viewport_w: i32, m: &mut dyn TextMeasure) -> Layout {
    let vw = viewport_w.clamp(1, 1 << 20) as i64;
    let ua = parse_stylesheet(UA_CSS);
    let computed = style::compute(doc, &ua, author_sheets, vw as f32, crate::css::ASSUMED_VIEWPORT_H);
    let limits = doc.limits;
    let mut b = Builder { doc, styles: computed.styles, of_node: computed.of_node, boxes: Vec::new(), hrefs: Vec::new(), limits };
    let root = b.build();
    let Builder { styles, boxes, hrefs, .. } = b;
    let mut e = Engine { boxes, styles, m, space_w: Vec::new() };
    let mut height = 0i64;
    let mut background = Color::TRANSPARENT;
    if let Some(r) = root {
        e.fixup();
        e.layout_box(r, vw, None, true);
        let rm = e.boxes[r].margin;
        e.boxes[r].x = rm[3];
        e.boxes[r].y = rm[0];
        height = clampc(rm[0] + e.boxes[r].h + rm[2]);
        background = e.styles[e.boxes[r].style as usize].background;
        if background.is_transparent() {
            if let Some(&body) = e.boxes[r].children.iter().find(|&&c| e.boxes[c].node.is_some_and(|n| doc.is_element(n, "body"))) {
                background = e.styles[e.boxes[body].style as usize].background;
            }
        }
    }
    let mut lay = Layout {
        boxes: e.boxes,
        styles: e.styles,
        hrefs,
        root,
        viewport_w: vw as i32,
        height: height.clamp(0, i32::MAX as i64) as i32,
        background,
        links: Vec::new(),
    };
    lay.links = crate::paint::link_regions(&lay);
    lay
}

// ---- box tree construction ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    Container(BoxId),
    InlineEl(BoxId),
    Transparent,
}

struct Frame {
    kind: FrameKind,
    next: Option<NodeId>,
    depth: usize,
    href: Option<u32>,
    epoch: u32,
    counter: i64,
}

struct Builder<'a> {
    doc: &'a Document,
    styles: Vec<Style>,
    of_node: Vec<u32>,
    boxes: Vec<LBox>,
    hrefs: Vec<String>,
    limits: Limits,
}

fn roman(mut n: i64, upper: bool) -> String {
    const T: [(i64, &str); 13] =
        [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
    let mut s = String::new();
    if !(1..4000).contains(&n) {
        return alloc::format!("{n}");
    }
    for (v, r) in T {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    if upper { s.to_ascii_uppercase() } else { s }
}

fn alpha(n: i64, upper: bool) -> String {
    if n < 1 {
        return alloc::format!("{n}");
    }
    let mut n = n;
    let mut v = Vec::new();
    while n > 0 && v.len() < 16 {
        n -= 1;
        v.push(b'a' + (n % 26) as u8);
        n /= 26;
    }
    v.reverse();
    let s = String::from_utf8(v).unwrap_or_default();
    if upper { s.to_ascii_uppercase() } else { s }
}

/// Marker text for list item number `n`.
pub fn marker_text(ls: ListStyle, n: i64) -> Option<String> {
    Some(match ls {
        ListStyle::None => return None,
        ListStyle::Disc => String::from("\u{2022} "),
        ListStyle::Circle => String::from("\u{25e6} "),
        ListStyle::Square => String::from("\u{25aa} "),
        ListStyle::Decimal => alloc::format!("{n}. "),
        ListStyle::DecimalLeadingZero => alloc::format!("{n:02}. "),
        ListStyle::LowerAlpha => alloc::format!("{}. ", alpha(n, false)),
        ListStyle::UpperAlpha => alloc::format!("{}. ", alpha(n, true)),
        ListStyle::LowerRoman => alloc::format!("{}. ", roman(n, false)),
        ListStyle::UpperRoman => alloc::format!("{}. ", roman(n, true)),
    })
}

impl Builder<'_> {
    fn add(&mut self, b: LBox) -> BoxId {
        self.boxes.push(b);
        self.boxes.len() - 1
    }

    fn container_index(stack: &[Frame]) -> Option<usize> {
        stack.iter().rposition(|f| matches!(f.kind, FrameKind::Container(_)))
    }

    fn append_block(&mut self, stack: &[Frame], id: BoxId) {
        if let Some(ci) = Self::container_index(stack) {
            if let FrameKind::Container(c) = stack[ci].kind {
                self.boxes[c].children.push(id);
                self.boxes[c].epoch += 1;
            }
        }
    }

    /// Appends an inline-level box, re-creating inline ancestors split by a block.
    fn append_inline(&mut self, stack: &mut [Frame], id: BoxId) {
        let Some(ci) = Self::container_index(stack) else { return };
        let FrameKind::Container(c) = stack[ci].kind else { return };
        let epoch = self.boxes[c].epoch;
        let mut parent = c;
        for f in stack[ci + 1..].iter_mut() {
            if let FrameKind::InlineEl(b) = f.kind {
                if f.epoch != epoch {
                    let old = &self.boxes[b];
                    let mut nb = LBox::new(Inner::Inline, true, old.style, old.node, old.href);
                    nb.anonymous = true;
                    let nid = self.add(nb);
                    self.boxes[parent].children.push(nid);
                    f.kind = FrameKind::InlineEl(nid);
                    f.epoch = epoch;
                    parent = nid;
                } else {
                    parent = b;
                }
            }
        }
        self.boxes[parent].children.push(id);
    }

    fn text_box(&mut self, text: String, style: u32, href: Option<u32>) -> BoxId {
        let mut b = LBox::new(Inner::Text, true, style, None, href);
        b.text = text;
        self.add(b)
    }

    fn push_style(&mut self, s: Style) -> u32 {
        self.styles.push(s);
        (self.styles.len() - 1) as u32
    }

    fn build(&mut self) -> Option<BoxId> {
        let doc = self.doc;
        let html = doc.html()?;
        let rs = *self.of_node.get(html)?;
        if rs == u32::MAX {
            return None;
        }
        let root = self.add(LBox::new(Inner::Flow, false, rs, Some(html), None));
        let mut stack = alloc::vec![Frame { kind: FrameKind::Container(root), next: doc.nodes[html].first_child, depth: 1, href: None, epoch: 0, counter: 0 }];
        let max_depth = self.limits.max_layout_depth.max(2);
        while let Some(top) = stack.last_mut() {
            let Some(n) = top.next else {
                stack.pop();
                continue;
            };
            top.next = doc.nodes[n].next_sibling;
            let (depth, href) = (top.depth, top.href);
            let si = self.of_node[n];
            if si == u32::MAX {
                continue;
            }
            match &doc.nodes[n].data {
                NodeData::Text(t) => {
                    let id = self.text_box(t.clone(), si, href);
                    self.append_inline(&mut stack, id);
                }
                NodeData::Element { name, .. } => {
                    let name = name.as_str();
                    let st = &self.styles[si as usize];
                    if st.positioned_out && (matches!(st.width, Sz::Px(w) if w <= 1.0) || matches!(st.height, Sz::Px(h) if h <= 1.0)) {
                        // Visually hidden ("screen reader only") content.
                        continue;
                    }
                    let display = st.display;
                    let float = st.float;
                    let mut href = href;
                    if name == "a" || name == "area" {
                        if let Some(h) = doc.attr(n, "href") {
                            self.hrefs.push(String::from(h.trim()));
                            href = Some((self.hrefs.len() - 1) as u32);
                        }
                    }
                    let parent_inner = Self::container_index(&stack).and_then(|ci| match stack[ci].kind {
                        FrameKind::Container(c) => Some(self.boxes[c].inner),
                        _ => None,
                    });
                    if name == "br" {
                        let id = self.add(LBox::new(Inner::Br, true, si, Some(n), href));
                        self.append_inline(&mut stack, id);
                        continue;
                    }
                    if display == Display::TableColumn {
                        continue;
                    }
                    let replaced = matches!(name, "img" | "svg" | "video" | "canvas" | "iframe" | "embed")
                        || (name == "input" && doc.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("image")));
                    let block_level = display.is_block_level() && !float;
                    if replaced {
                        let mut b = LBox::new(Inner::Replaced, !block_level, si, Some(n), href);
                        if name == "img" || name == "input" {
                            b.src = Some(String::from(doc.attr(n, "src").unwrap_or("").trim()));
                        } else {
                            b.default_size = (Some(300), Some(150));
                        }
                        let id = self.add(b);
                        if block_level {
                            self.append_block(&stack, id)
                        } else {
                            self.append_inline(&mut stack, id)
                        }
                        continue;
                    }
                    if display == Display::Contents || depth >= max_depth {
                        let counter = stack.last().map_or(0, |f| f.counter);
                        stack.push(Frame { kind: FrameKind::Transparent, next: doc.nodes[n].first_child, depth, href, epoch: 0, counter });
                        continue;
                    }
                    if matches!(name, "input" | "select" | "textarea") {
                        self.form_control(&mut stack, n, name, si, href, depth);
                        continue;
                    }
                    let inner = match display {
                        Display::Flex | Display::InlineFlex => Inner::Flex,
                        Display::Table | Display::InlineTable => Inner::Table,
                        Display::TableRowGroup if matches!(parent_inner, Some(Inner::Table)) => Inner::RowGroup,
                        Display::TableRowGroup => Inner::Table,
                        Display::TableRow => Inner::Row,
                        Display::Inline => Inner::Inline,
                        _ => Inner::Flow,
                    };
                    let cell_in_row = display == Display::TableCell && matches!(parent_inner, Some(Inner::Row));
                    let atomic =
                        !cell_in_row && (float || matches!(display, Display::InlineBlock | Display::InlineFlex | Display::InlineTable | Display::TableCell));
                    let mut b = LBox::new(inner, inner == Inner::Inline || atomic, si, Some(n), href);
                    if matches!(name, "td" | "th") {
                        b.colspan = doc.attr(n, "colspan").and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(1).clamp(1, 1000);
                    }
                    // List markers count items of the nearest list.
                    let mut counter = 0;
                    if name == "ol" {
                        counter = doc.attr(n, "start").and_then(|s| s.trim().parse::<i64>().ok()).unwrap_or(1).clamp(-1 << 40, 1 << 40) - 1;
                    }
                    if display == Display::ListItem {
                        let pf = stack.last_mut().map(|f| {
                            f.counter = match doc.attr(n, "value").and_then(|v| v.trim().parse::<i64>().ok()) {
                                Some(v) => v.clamp(-1 << 40, 1 << 40),
                                None => f.counter.saturating_add(1),
                            };
                            f.counter
                        });
                        let st = &self.styles[si as usize];
                        if let Some(t) = marker_text(st.list_style, pf.unwrap_or(1)) {
                            b.marker = Some(Frag { x: 0, y: 0, w: 0, h: 0, kind: FragKind::Marker { text: t, style: si } });
                        }
                    }
                    let id = self.add(b);
                    let kind = if inner == Inner::Inline {
                        self.append_inline(&mut stack, id);
                        FrameKind::InlineEl(id)
                    } else {
                        if atomic {
                            self.append_inline(&mut stack, id);
                        } else {
                            self.append_block(&stack, id);
                        }
                        FrameKind::Container(id)
                    };
                    let epoch = Self::container_index(&stack)
                        .and_then(|ci| match stack[ci].kind {
                            FrameKind::Container(c) => Some(self.boxes[c].epoch),
                            _ => None,
                        })
                        .unwrap_or(0);
                    stack.push(Frame { kind, next: doc.nodes[n].first_child, depth: depth + 1, href, epoch, counter });
                }
                _ => {}
            }
        }
        Some(root)
    }

    /// `input`, `select` and `textarea` as inline-blocks holding their text.
    fn form_control(&mut self, stack: &mut Vec<Frame>, n: NodeId, name: &str, si: u32, href: Option<u32>, depth: usize) {
        let doc = self.doc;
        let st = self.styles[si as usize].clone();
        let em = st.font_size as f64;
        let mut b = LBox::new(Inner::Flow, !st.display.is_block_level(), si, Some(n), href);
        let mut text = String::new();
        let mut placeholder = false;
        let mut descend = false;
        match name {
            "input" => {
                let ty = doc.attr(n, "type").unwrap_or("text").trim().to_ascii_lowercase();
                let value = doc.attr(n, "value");
                match ty.as_str() {
                    "submit" | "button" | "reset" => {
                        text = String::from(value.unwrap_or(match ty.as_str() {
                            "submit" => "Submit",
                            "reset" => "Reset",
                            _ => "",
                        }))
                    }
                    "checkbox" | "radio" => {
                        b.default_size = (Some(13), Some(13));
                        if doc.attr(n, "checked").is_some() {
                            text = String::from(if ty == "checkbox" { "\u{2713}" } else { "\u{2022}" });
                        }
                    }
                    "file" => text = String::from("Choose file"),
                    _ => {
                        let size = doc.attr(n, "size").and_then(|s| s.trim().parse::<i64>().ok()).filter(|v| *v > 0).unwrap_or(20).min(1000);
                        b.default_size.0 = Some(px((size as f64 * em * 0.55) as f32));
                        match value {
                            Some(v) if !v.is_empty() => {
                                text = if ty == "password" { "\u{2022}".repeat(v.chars().count().min(256)) } else { String::from(v) };
                            }
                            _ => {
                                if let Some(p) = doc.attr(n, "placeholder") {
                                    text = String::from(p);
                                    placeholder = true;
                                }
                            }
                        }
                    }
                }
            }
            "select" => {
                let opts: Vec<NodeId> = doc.descendants(n).filter(|&d| doc.is_element(d, "option")).collect();
                let sel = opts.iter().copied().find(|&o| doc.attr(o, "selected").is_some()).or(opts.first().copied());
                if let Some(o) = sel {
                    text = crate::dom::collapse_ws(&doc.text_content(o));
                }
                text.push_str(" \u{25be}");
            }
            _ => {
                let cols = doc.attr(n, "cols").and_then(|s| s.trim().parse::<i64>().ok()).filter(|v| *v > 0).unwrap_or(20).min(1000);
                let rows = doc.attr(n, "rows").and_then(|s| s.trim().parse::<i64>().ok()).filter(|v| *v > 0).unwrap_or(2).min(1000);
                b.default_size = (Some(px((cols as f64 * em * 0.55) as f32)), Some(px((rows as f64 * em * 1.2) as f32)));
                descend = true;
            }
        }
        let id = self.add(b);
        if self.boxes[id].inline_level {
            self.append_inline(stack, id)
        } else {
            self.append_block(stack, id)
        }
        if !text.is_empty() {
            let ts = if placeholder {
                let mut p = st.clone();
                p.color = Color::rgb(117, 117, 117);
                p.display = Display::Inline;
                self.push_style(p)
            } else {
                si
            };
            let t = self.text_box(text, ts, href);
            self.boxes[id].children.push(t);
        }
        if descend {
            stack.push(Frame { kind: FrameKind::Container(id), next: doc.nodes[n].first_child, depth: depth + 1, href, epoch: 0, counter: 0 });
        }
    }
}

// ---- layout ----

struct Engine<'m> {
    boxes: Vec<LBox>,
    styles: Vec<Style>,
    m: &'m mut dyn TextMeasure,
    /// Cached width of a space per style.
    space_w: Vec<(u32, i64)>,
}

/// A set of adjoining margins: the largest positive plus the most negative.
#[derive(Clone, Copy, Default)]
struct Margins {
    pos: i64,
    neg: i64,
}

impl Margins {
    fn add(&mut self, m: i64) {
        self.pos = self.pos.max(m);
        self.neg = self.neg.min(m);
    }
    fn value(self) -> i64 {
        self.pos + self.neg
    }
}

enum Item {
    Text { text: String, style: u32, href: Option<u32>, bg: Color },
    Atomic(BoxId),
    Break,
}

struct Piece {
    item: usize,
    start: usize,
    end: usize,
    w: i64,
    /// A line may break before this piece.
    brk: bool,
    /// A forced break follows.
    forced: bool,
}

impl Engine<'_> {
    fn st(&self, id: BoxId) -> &Style {
        &self.styles[self.boxes[id].style as usize]
    }

    fn text_width(&mut self, s: &str, style: u32) -> i64 {
        if s.is_empty() {
            return 0;
        }
        let st = &self.styles[style as usize];
        let (fs, b, i, mo) = (st.font_size, st.bold(), st.italic, st.mono);
        self.m.width(s, fs, b, i, mo).max(0) as i64
    }

    fn space_width(&mut self, style: u32) -> i64 {
        if let Some(&(_, w)) = self.space_w.iter().find(|(s, _)| *s == style) {
            return w;
        }
        let w = self.text_width(" ", style);
        if self.space_w.len() > 64 {
            self.space_w.clear();
        }
        self.space_w.push((style, w));
        w
    }

    /// (line height, ascent) of text in `style`.
    fn text_metrics(&mut self, style: u32) -> (i64, i64) {
        let st = &self.styles[style as usize];
        let (fs, lh) = (st.font_size, st.line_height);
        let normal = (self.m.line_height(fs).max(0) as i64).min(MAX_COORD);
        let l = match lh {
            LineHeight::Normal => normal,
            LineHeight::Factor(f) => px(fs * f),
            LineHeight::Px(v) => px(v),
        }
        .max(0);
        let a = normal * 4 / 5;
        let asc = a + (l - normal) / 2;
        (l, asc)
    }

    // ---- fix-up: anonymous blocks ----

    fn fixup(&mut self) {
        let n = self.boxes.len();
        for id in 0..n {
            let inner = self.boxes[id].inner;
            if matches!(inner, Inner::Inline | Inner::Text | Inner::Br | Inner::Replaced) {
                continue;
            }
            let kids = &self.boxes[id].children;
            let any_inline = kids.iter().any(|&c| self.boxes[c].inline_level);
            let any_block = kids.iter().any(|&c| !self.boxes[c].inline_level);
            let wrap = match inner {
                Inner::Flow => any_inline && any_block,
                _ => any_inline,
            };
            if !wrap {
                continue;
            }
            let kids = core::mem::take(&mut self.boxes[id].children);
            let mut out = Vec::with_capacity(kids.len());
            let mut run: Vec<BoxId> = Vec::new();
            let parent_style = self.boxes[id].style;
            let href = self.boxes[id].href;
            let flush = |e: &mut Self, run: &mut Vec<BoxId>, out: &mut Vec<BoxId>| {
                if run.is_empty() {
                    return;
                }
                let blank = run.iter().all(|&c| {
                    let b = &e.boxes[c];
                    b.inner == Inner::Text && e.styles[b.style as usize].white_space.collapses_spaces() && b.text.bytes().all(|x| x.is_ascii_whitespace())
                });
                if blank && inner != Inner::Flow {
                    run.clear();
                    return;
                }
                let s = Style::anonymous(&e.styles[parent_style as usize], Display::Block);
                e.styles.push(s);
                let mut b = LBox::new(Inner::Flow, false, (e.styles.len() - 1) as u32, None, href);
                b.anonymous = true;
                b.children = core::mem::take(run);
                e.boxes.push(b);
                out.push(e.boxes.len() - 1);
            };
            for c in kids {
                if self.boxes[c].inline_level {
                    run.push(c);
                } else {
                    flush(self, &mut run, &mut out);
                    out.push(c);
                }
            }
            flush(self, &mut run, &mut out);
            self.boxes[id].children = out;
        }
    }

    // ---- box model ----

    fn edges(&mut self, id: BoxId, cb_w: i64) {
        let st = self.st(id).clone();
        let b = &mut self.boxes[id];
        for i in 0..4 {
            b.margin[i] = resolve0(st.margin[i], cb_w);
            b.padding[i] = resolve0(st.padding[i], cb_w).max(0);
            b.border[i] = if st.border_style[i] == style::BorderStyle::None { 0 } else { px(st.border_width[i]).max(0) };
        }
    }

    fn h_extra(&self, id: BoxId) -> i64 {
        let b = &self.boxes[id];
        b.padding[1] + b.padding[3] + b.border[1] + b.border[3]
    }

    fn v_extra(&self, id: BoxId) -> i64 {
        let b = &self.boxes[id];
        b.padding[0] + b.padding[2] + b.border[0] + b.border[2]
    }

    /// Specified border-box width from `width` (None if auto).
    fn spec_width(&self, id: BoxId, cb_w: i64) -> Option<i64> {
        let st = self.st(id);
        let w = resolve(st.width, cb_w).or(self.boxes[id].default_size.0.map(|w| if st.border_box { w + self.h_extra(id) } else { w }))?;
        Some(if st.border_box { w.max(self.h_extra(id)) } else { w.max(0) + self.h_extra(id) })
    }

    fn clamp_width(&self, id: BoxId, w: i64, cb_w: i64) -> i64 {
        let st = self.st(id);
        let ex = if st.border_box { 0 } else { self.h_extra(id) };
        let mut w = w;
        if let Some(mx) = resolve(st.max_width, cb_w) {
            w = w.min(mx.max(0) + ex);
        }
        if let Some(mn) = resolve(st.min_width, cb_w) {
            w = w.max(mn + ex);
        }
        w.max(self.h_extra(id))
    }

    fn clamp_height(&self, id: BoxId, h: i64) -> i64 {
        let st = self.st(id);
        let ex = if st.border_box { 0 } else { self.v_extra(id) };
        let mut h = h;
        if let Some(mx) = resolve(st.max_height, 0).filter(|_| !matches!(st.max_height, Sz::Pct(_))) {
            h = h.min(mx.max(0) + ex);
        }
        if let Some(mn) = resolve(st.min_height, 0).filter(|_| !matches!(st.min_height, Sz::Pct(_))) {
            h = h.max(mn + ex);
        }
        h.max(self.v_extra(id))
    }

    /// Lays out box `id` in a containing block `cb_w` wide. `forced` fixes
    /// the border-box width; `bfc` marks a formatting-context root (its child
    /// margins do not collapse through it).
    fn layout_box(&mut self, id: BoxId, cb_w: i64, forced: Option<i64>, bfc: bool) {
        self.edges(id, cb_w);
        let st = self.st(id).clone();
        let inline = self.boxes[id].inline_level;
        let shrink = inline || st.float;
        // Width.
        let w = if let Some(f) = forced {
            f.max(self.h_extra(id))
        } else if self.boxes[id].inner == Inner::Replaced {
            self.replaced_size(id, cb_w).0 + self.h_extra(id)
        } else if let Some(w) = self.spec_width(id, cb_w) {
            self.clamp_width(id, w, cb_w)
        } else {
            let m = self.boxes[id].margin;
            let avail = (cb_w - m[1] - m[3]).max(0);
            if shrink || self.boxes[id].inner == Inner::Table {
                let (mn, mx) = self.intrinsic(id);
                let mm = m[1] + m[3];
                let fit = (mx - mm).min(avail.max(mn - mm));
                self.clamp_width(id, fit, cb_w)
            } else {
                self.clamp_width(id, avail, cb_w)
            }
        };
        let w = clampc(w);
        self.boxes[id].w = w;
        // Auto horizontal margins center a block-level box.
        if !inline && forced.is_none() {
            let free = cb_w - w;
            match (st.margin[3] == Sz::Auto, st.margin[1] == Sz::Auto) {
                (true, true) => {
                    let l = (free / 2).max(0);
                    self.boxes[id].margin[3] = l;
                    self.boxes[id].margin[1] = free - l;
                }
                (true, false) => self.boxes[id].margin[3] = free - self.boxes[id].margin[1],
                (false, true) => self.boxes[id].margin[1] = free - self.boxes[id].margin[3],
                _ => {}
            }
        }
        let content_w = (w - self.h_extra(id)).max(0);
        let content_h = match self.boxes[id].inner {
            Inner::Replaced => self.replaced_size(id, cb_w).1,
            Inner::Flex => self.layout_flex(id, content_w),
            Inner::Table | Inner::RowGroup | Inner::Row => self.layout_table(id, content_w),
            _ => {
                let has_inline = self.boxes[id].children.iter().any(|&c| self.boxes[c].inline_level);
                if has_inline {
                    self.layout_inline(id, content_w)
                } else {
                    let escape = !bfc && !inline && !st.float;
                    self.layout_blocks(id, content_w, escape)
                }
            }
        };
        let auto_h = content_h + self.v_extra(id);
        let h = match resolve(st.height, 0).filter(|_| !matches!(st.height, Sz::Pct(_))).or(self.boxes[id].default_size.1) {
            Some(h) if st.border_box => h.max(self.v_extra(id)),
            Some(h) => h.max(0) + self.v_extra(id),
            None => auto_h,
        };
        self.boxes[id].h = clampc(self.clamp_height(id, h));
        self.place_marker(id);
    }

    fn place_marker(&mut self, id: BoxId) {
        let Some(mut mk) = self.boxes[id].marker.take() else { return };
        if let FragKind::Marker { text, style } = &mk.kind {
            let (text, style) = (text.clone(), *style);
            let w = self.text_width(&text, style);
            let (lh, _) = self.text_metrics(style);
            let b = &self.boxes[id];
            let left = b.border[3] + b.padding[3];
            let first_child_line = b.children.first().map(|&c| {
                let k = &self.boxes[c];
                k.y + k.content_dy + k.lines.first().map_or(k.border[0] + k.padding[0], |f| f.y)
            });
            let top = b.lines.first().map(|f| f.y).or(first_child_line).unwrap_or(b.border[0] + b.padding[0]);
            mk.x = left - w;
            mk.y = top;
            mk.w = w;
            mk.h = lh;
        }
        self.boxes[id].marker = Some(mk);
    }

    /// Content size of a replaced box.
    fn replaced_size(&mut self, id: BoxId, cb_w: i64) -> (i64, i64) {
        let b = &self.boxes[id];
        let st = &self.styles[b.style as usize];
        let natural = match &b.src {
            Some(s) => self.m.image_size(s).map(|(w, h)| (w.max(0) as i64, h.max(0) as i64)),
            None => None,
        };
        let b = &self.boxes[id];
        let st2 = st.clone();
        let ex_w = if st2.border_box { b.padding[1] + b.padding[3] + b.border[1] + b.border[3] } else { 0 };
        let ex_h = if st2.border_box { b.padding[0] + b.padding[2] + b.border[0] + b.border[2] } else { 0 };
        let sw = resolve(st2.width, cb_w).map(|w| (w - ex_w).max(0));
        let sh = resolve(st2.height, 0).filter(|_| !matches!(st2.height, Sz::Pct(_))).map(|h| (h - ex_h).max(0));
        let (dw, dh) = natural.unwrap_or(match b.default_size {
            (Some(w), Some(h)) => (w, h),
            _ => DEFAULT_IMAGE,
        });
        let ratio = |a: i64, num: i64, den: i64| if den > 0 { clampc((a as i128 * num as i128 / den as i128) as i64) } else { a };
        let (mut w, mut h) = match (sw, sh) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, ratio(w, dh, dw)),
            (None, Some(h)) => (ratio(h, dw, dh), h),
            (None, None) => (dw, dh),
        };
        if let Some(mx) = resolve(st2.max_width, cb_w) {
            let mx = (mx - ex_w).max(0);
            if w > mx {
                if sh.is_none() {
                    h = ratio(mx, h, w);
                }
                w = mx;
            }
        }
        (w.max(0), h.max(0))
    }

    /// Block-level children stacked vertically with collapsing margins.
    /// Returns the content height. With `escape`, the first child's top margin
    /// and the last child's bottom margin collapse through this box.
    fn layout_blocks(&mut self, id: BoxId, content_w: i64, escape: bool) -> i64 {
        let kids = self.boxes[id].children.clone();
        let (bt, pt, bb, pb) = {
            let b = &self.boxes[id];
            (b.border[0], b.padding[0], b.border[2], b.padding[2])
        };
        let left = self.boxes[id].border[3] + self.boxes[id].padding[3];
        let top = bt + pt;
        let st = self.st(id).clone();
        let mut escaping = escape && bt == 0 && pt == 0;
        let mut own_top = Margins::default();
        own_top.add(self.boxes[id].margin[0]);
        let mut cursor = top;
        let mut pending = Margins::default();
        for c in kids {
            self.layout_box(c, content_w, None, false);
            let (mt, mb, h) = (self.boxes[c].margin[0], self.boxes[c].margin[2], self.boxes[c].h);
            self.boxes[c].x = left + self.boxes[c].margin[3];
            pending.add(mt);
            if h == 0 {
                pending.add(mb);
                self.boxes[c].y = cursor + pending.value();
                continue;
            }
            if escaping {
                own_top.add(pending.value());
                escaping = false;
                self.boxes[c].y = cursor;
            } else {
                self.boxes[c].y = cursor + pending.value();
            }
            cursor = clampc(self.boxes[c].y + h);
            pending = Margins::default();
            pending.add(mb);
        }
        if escaping {
            own_top.add(pending.value());
            self.boxes[id].margin[0] = own_top.value();
            return 0;
        }
        self.boxes[id].margin[0] = own_top.value();
        if escape && bb == 0 && pb == 0 && st.height == Sz::Auto {
            let mut own_bottom = Margins::default();
            own_bottom.add(self.boxes[id].margin[2]);
            own_bottom.add(pending.value());
            self.boxes[id].margin[2] = own_bottom.value();
            cursor - top
        } else {
            cursor + pending.value() - top
        }
    }

    // ---- inline formatting ----

    fn transform(text: &str, t: TextTransform, prev_space: bool) -> String {
        match t {
            TextTransform::None => String::from(text),
            TextTransform::Upper => text.to_uppercase(),
            TextTransform::Lower => text.to_lowercase(),
            TextTransform::Capitalize => {
                let mut s = String::with_capacity(text.len());
                let mut start = prev_space;
                for c in text.chars() {
                    if start && c.is_alphabetic() {
                        s.extend(c.to_uppercase());
                    } else {
                        s.push(c);
                    }
                    start = c.is_whitespace();
                }
                s
            }
        }
    }

    /// The inline-level content of `id` in order, white space processed.
    fn gather(&mut self, id: BoxId) -> Vec<Item> {
        let mut items = Vec::new();
        let mut prev_space = true;
        let mut stack: Vec<(BoxId, usize, Color)> = alloc::vec![(id, 0, Color::TRANSPARENT)];
        while let Some(top) = stack.last_mut() {
            let (owner, i, bg) = *top;
            let Some(&c) = self.boxes[owner].children.get(i) else {
                stack.pop();
                continue;
            };
            top.1 += 1;
            match self.boxes[c].inner {
                Inner::Text => {
                    let style = self.boxes[c].style;
                    let st = &self.styles[style as usize];
                    let (ws, tt) = (st.white_space, st.text_transform);
                    let raw = &self.boxes[c].text;
                    let mut s = String::with_capacity(raw.len());
                    if ws.collapses_spaces() {
                        for ch in raw.chars() {
                            if ch == '\n' && ws == WhiteSpace::PreLine {
                                while s.ends_with(' ') {
                                    s.pop();
                                }
                                s.push('\n');
                                prev_space = true;
                            } else if matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c') {
                                if !prev_space {
                                    s.push(' ');
                                    prev_space = true;
                                }
                            } else {
                                s.push(ch);
                                prev_space = false;
                            }
                        }
                    } else {
                        let mut col = 0usize;
                        for ch in raw.chars() {
                            match ch {
                                '\t' => {
                                    let n = 8 - col % 8;
                                    for _ in 0..n {
                                        s.push(' ');
                                    }
                                    col += n;
                                }
                                '\r' => {}
                                '\n' => {
                                    s.push('\n');
                                    col = 0;
                                }
                                c => {
                                    s.push(c);
                                    col += 1;
                                }
                            }
                        }
                        prev_space = false;
                    }
                    if s.is_empty() {
                        continue;
                    }
                    let s = if tt == TextTransform::None { s } else { Self::transform(&s, tt, true) };
                    let href = self.boxes[c].href;
                    items.push(Item::Text { text: s, style, href, bg });
                }
                Inner::Inline => {
                    let b = self.st(c).background;
                    let bg = if b.is_transparent() { bg } else { b };
                    if stack.len() < 4096 {
                        stack.push((c, 0, bg));
                    }
                }
                Inner::Br => {
                    items.push(Item::Break);
                    prev_space = true;
                }
                _ => {
                    items.push(Item::Atomic(c));
                    prev_space = false;
                }
            }
        }
        items
    }

    /// Splits text items at break opportunities and forced breaks.
    fn pieces(&mut self, items: &[Item]) -> Vec<Piece> {
        let mut out: Vec<Piece> = Vec::new();
        let mut bp = Vec::new();
        let mut prev_wraps_space = false;
        for (k, it) in items.iter().enumerate() {
            match it {
                Item::Text { text, style, .. } => {
                    let ws = self.styles[*style as usize].white_space;
                    let wraps = ws.wraps();
                    let mut first = true;
                    let mut line_start = 0;
                    let bytes = text.as_bytes();
                    loop {
                        let line_end = if ws.keeps_newlines() { text[line_start..].find('\n').map_or(text.len(), |e| line_start + e) } else { text.len() };
                        let seg = &text[line_start..line_end];
                        bp.clear();
                        if wraps && !seg.is_empty() {
                            self.m.break_points(seg, &mut bp);
                        }
                        let mut last = 0;
                        let mut cuts: Vec<usize> = Vec::new();
                        for &p in &bp {
                            if p > last && p < seg.len() && seg.is_char_boundary(p) {
                                cuts.push(p);
                                last = p;
                            }
                        }
                        cuts.push(seg.len());
                        let mut s0 = 0;
                        for &e in &cuts {
                            if e == s0 && !(e == 0 && line_end < text.len()) {
                                continue;
                            }
                            let brk = if first { prev_wraps_space || out.is_empty() } else { s0 != 0 || line_start != 0 };
                            let w = self.text_width(&seg[s0..e], *style);
                            out.push(Piece { item: k, start: line_start + s0, end: line_start + e, w, brk, forced: false });
                            first = false;
                            s0 = e;
                        }
                        if line_end >= text.len() {
                            break;
                        }
                        // A forced break at the newline.
                        match out.last_mut() {
                            Some(p) if p.item == k => p.forced = true,
                            _ => out.push(Piece { item: k, start: line_start, end: line_start, w: 0, brk: false, forced: true }),
                        }
                        line_start = line_end + 1;
                        first = false;
                        if line_start >= text.len() {
                            break;
                        }
                    }
                    prev_wraps_space = wraps && bytes.last() == Some(&b' ');
                    if let Some(p) = out.last_mut() {
                        if p.item != k {
                            prev_wraps_space = false;
                        }
                    }
                }
                Item::Atomic(_) => {
                    out.push(Piece { item: k, start: 0, end: 0, w: 0, brk: true, forced: false });
                    prev_wraps_space = true;
                }
                Item::Break => {
                    match out.last_mut() {
                        Some(p) if !p.forced => p.forced = true,
                        _ => out.push(Piece { item: k, start: 0, end: 0, w: 0, brk: false, forced: true }),
                    }
                    prev_wraps_space = true;
                }
            }
        }
        out
    }

    /// Outer width of an atomic inline (after it has been laid out or measured).
    fn atomic_outer(&self, c: BoxId) -> i64 {
        let b = &self.boxes[c];
        b.w + b.margin[1] + b.margin[3]
    }

    fn layout_inline(&mut self, id: BoxId, content_w: i64) -> i64 {
        let items = self.gather(id);
        // Atomic inlines are laid out first; their size is fixed by now.
        for it in &items {
            if let Item::Atomic(c) = it {
                self.layout_box(*c, content_w, None, true);
            }
        }
        let mut pieces = self.pieces(&items);
        for p in pieces.iter_mut() {
            if let Item::Atomic(c) = items[p.item] {
                p.w = self.atomic_outer(c);
            }
        }
        let st = self.st(id).clone();
        let cstyle = self.boxes[id].style;
        let (strut_h, strut_a) = self.text_metrics(cstyle);
        let indent = resolve0(st.text_indent, content_w);
        let (left, top) = {
            let b = &self.boxes[id];
            (b.border[3] + b.padding[3], b.border[0] + b.padding[0])
        };

        struct Line {
            frags: Vec<(usize, usize, usize, i64, i64)>,
            forced: bool,
        }
        // Each frag: (item, start, end, x, w).
        let mut lines: Vec<Line> = Vec::new();
        let mut cur = Line { frags: Vec::new(), forced: false };
        let mut x = indent;
        let mut i = 0;
        while i < pieces.len() {
            // The word: pieces up to the next break opportunity.
            let mut j = i + 1;
            while j < pieces.len() && !pieces[j].brk && !pieces[j - 1].forced {
                j += 1;
            }
            let word_w: i64 = pieces[i..j].iter().map(|p| p.w).sum();
            // Trailing collapsible spaces do not count against the line.
            let last = &pieces[j - 1];
            let trail = match &items[last.item] {
                Item::Text { text, style, .. } if self.styles[*style as usize].white_space.wraps() => {
                    let n = text[last.start..last.end].bytes().rev().take_while(|b| *b == b' ').count() as i64;
                    n * self.space_width(*style)
                }
                _ => 0,
            };
            let start_x = if lines.is_empty() { indent } else { 0 };
            if !cur.frags.is_empty() && x > start_x && x + word_w - trail > content_w {
                lines.push(core::mem::replace(&mut cur, Line { frags: Vec::new(), forced: false }));
                x = 0;
            }
            for p in &pieces[i..j] {
                let at_start = cur.frags.is_empty();
                let (mut s, e) = (p.start, p.end);
                // Collapsible spaces at the start of a line go away.
                if at_start {
                    if let Item::Text { text, style, .. } = &items[p.item] {
                        if self.styles[*style as usize].white_space.collapses_spaces() {
                            while s < e && text.as_bytes()[s] == b' ' {
                                s += 1;
                            }
                        }
                    }
                }
                let w = if s == p.start {
                    p.w
                } else if let Item::Text { text, style, .. } = &items[p.item] {
                    let t = String::from(&text[s..e]);
                    self.text_width(&t, *style)
                } else {
                    p.w
                };
                if s < e || matches!(items[p.item], Item::Atomic(_)) {
                    match cur.frags.last_mut() {
                        Some(f) if f.0 == p.item && f.2 == s => {
                            f.2 = e;
                            f.4 += w;
                        }
                        _ => cur.frags.push((p.item, s, e, x, w)),
                    }
                    x += w;
                }
                if p.forced {
                    cur.forced = true;
                    lines.push(core::mem::replace(&mut cur, Line { frags: Vec::new(), forced: false }));
                    x = 0;
                }
            }
            i = j;
        }
        lines.push(cur);
        // Build fragments: trim trailing spaces, align, compute vertical metrics.
        let mut out = Vec::new();
        let mut y = top;
        for mut line in lines {
            // Drop trailing collapsible spaces.
            while let Some(f) = line.frags.last_mut() {
                let Item::Text { text, style, .. } = &items[f.0] else { break };
                if !self.styles[*style as usize].white_space.collapses_spaces() && self.styles[*style as usize].white_space != WhiteSpace::PreWrap {
                    break;
                }
                let t = &text[f.1..f.2];
                let trimmed = t.trim_end_matches(' ');
                if trimmed.len() == t.len() {
                    break;
                }
                f.2 = f.1 + trimmed.len();
                let style = *style;
                let tt = String::from(trimmed);
                f.4 = self.text_width(&tt, style);
                if f.1 == f.2 {
                    line.frags.pop();
                } else {
                    break;
                }
            }
            let empty = line.frags.is_empty();
            if empty && !line.forced {
                continue;
            }
            let line_w = line.frags.last().map_or(0, |f| f.3 + f.4);
            let dx = match st.text_align {
                TextAlign::Right => (content_w - line_w).max(0),
                TextAlign::Center => ((content_w - line_w) / 2).max(0),
                _ => 0,
            };
            // Vertical metrics.
            let mut asc = strut_a;
            let mut desc = strut_h - strut_a;
            let mut metrics = Vec::with_capacity(line.frags.len());
            for f in &line.frags {
                let (h, a) = match &items[f.0] {
                    Item::Text { style, .. } => self.text_metrics(*style),
                    Item::Atomic(c) => {
                        let b = &self.boxes[*c];
                        let h = b.h + b.margin[0] + b.margin[2];
                        let va = self.styles[b.style as usize].vertical_align;
                        let a = if va == VAlign::Middle { h / 2 + strut_a / 3 } else { h };
                        (h, a)
                    }
                    Item::Break => (0, 0),
                };
                asc = asc.max(a);
                desc = desc.max(h - a);
                metrics.push((h, a));
            }
            for (f, (h, a)) in line.frags.iter().zip(metrics) {
                let fx = left + f.3 + dx;
                let fy = y + asc - a;
                match &items[f.0] {
                    Item::Text { text, style, href, bg } => {
                        out.push(Frag {
                            x: fx,
                            y: fy,
                            w: f.4,
                            h,
                            kind: FragKind::Text { text: String::from(&text[f.1..f.2]), style: *style, href: *href, bg: *bg },
                        });
                    }
                    Item::Atomic(c) => {
                        let (ml, mt) = (self.boxes[*c].margin[3], self.boxes[*c].margin[0]);
                        self.boxes[*c].x = fx + ml;
                        self.boxes[*c].y = fy + mt;
                        out.push(Frag { x: fx, y: fy, w: f.4, h, kind: FragKind::Atomic(*c) });
                    }
                    Item::Break => {}
                }
            }
            y = clampc(y + asc + desc);
        }
        self.boxes[id].lines = out;
        y - top
    }

    // ---- intrinsic widths ----

    /// (min-content, max-content) outer widths (margins included).
    fn intrinsic(&mut self, id: BoxId) -> (i64, i64) {
        if let Some(v) = self.boxes[id].intrinsic {
            return v;
        }
        let v = self.intrinsic_calc(id, false);
        self.boxes[id].intrinsic = Some(v);
        v
    }

    /// Intrinsic widths; with `content_only` a specified width is ignored.
    fn intrinsic_calc(&mut self, id: BoxId, content_only: bool) -> (i64, i64) {
        let saved = (self.boxes[id].margin, self.boxes[id].border, self.boxes[id].padding);
        self.edges(id, 0);
        let st = self.st(id).clone();
        let margins = self.boxes[id].margin[1].max(0) + self.boxes[id].margin[3].max(0);
        let ex = self.h_extra(id);
        let v = if let (Sz::Px(_), Some(w), false) = (st.width, self.spec_width(id, 0), content_only) {
            let w = self.clamp_width(id, w, 0);
            (w + margins, w + margins)
        } else if let (Sz::Auto, Some(w), false) = (st.width, self.boxes[id].default_size.0, content_only) {
            let w = w + ex;
            (w + margins, w + margins)
        } else {
            let (mn, mx) = match self.boxes[id].inner {
                Inner::Replaced => {
                    let w = self.replaced_size(id, 0).0;
                    if matches!(st.width, Sz::Pct(_)) || matches!(st.max_width, Sz::Pct(_)) { (0, w) } else { (w, w) }
                }
                Inner::Flex => {
                    let kids = self.boxes[id].children.clone();
                    let gap = resolve0(st.column_gap, 0);
                    let (mut mn, mut mx) = (0i64, 0i64);
                    for (k, c) in kids.iter().enumerate() {
                        let (a, b) = self.intrinsic(*c);
                        if st.flex_column {
                            mn = mn.max(a);
                            mx = mx.max(b);
                        } else {
                            let g = if k > 0 { gap } else { 0 };
                            mn = if st.flex_wrap { mn.max(a) } else { mn + a + g };
                            mx += b + g;
                        }
                    }
                    (mn, mx)
                }
                Inner::Table | Inner::RowGroup | Inner::Row => {
                    let (cols_min, cols_max, sp) = self.table_columns(id);
                    let n = cols_min.len() as i64;
                    let s = sp * (n + 1);
                    (cols_min.iter().sum::<i64>() + s, cols_max.iter().sum::<i64>() + s)
                }
                _ => {
                    if self.boxes[id].children.iter().any(|&c| self.boxes[c].inline_level) {
                        self.inline_intrinsic(id)
                    } else {
                        let kids = self.boxes[id].children.clone();
                        let (mut mn, mut mx) = (0i64, 0i64);
                        for c in kids {
                            let (a, b) = self.intrinsic(c);
                            mn = mn.max(a);
                            mx = mx.max(b);
                        }
                        (mn, mx)
                    }
                }
            };
            let mn = self.clamp_width(id, mn + ex, 0);
            let mx = self.clamp_width(id, mx.max(mn - ex) + ex, 0);
            (clampc(mn + margins), clampc(mx.max(mn) + margins))
        };
        (self.boxes[id].margin, self.boxes[id].border, self.boxes[id].padding) = saved;
        v
    }

    fn inline_intrinsic(&mut self, id: BoxId) -> (i64, i64) {
        let items = self.gather(id);
        let mut pieces = self.pieces(&items);
        for p in pieces.iter_mut() {
            if let Item::Atomic(c) = items[p.item] {
                p.w = -1 - c as i64;
            }
        }
        let (mut mn, mut mx) = (0i64, 0i64);
        let (mut word, mut line) = (0i64, 0i64);
        for p in &pieces {
            let (wmin, wmax) = if p.w < 0 {
                let c = (-1 - p.w) as usize;
                self.intrinsic(c)
            } else {
                (p.w, p.w)
            };
            if p.brk {
                mn = mn.max(word);
                word = 0;
            }
            let trail = match &items[p.item] {
                Item::Text { text, style, .. } => {
                    let n = text[p.start..p.end].bytes().rev().take_while(|b| *b == b' ').count() as i64;
                    n * self.space_width(*style)
                }
                _ => 0,
            };
            word += wmin;
            mn = mn.max(word - trail);
            line += wmax;
            mx = mx.max(line - trail);
            if p.forced {
                mn = mn.max(word - trail);
                word = 0;
                line = 0;
            }
        }
        mn = mn.max(word);
        let st = self.st(id);
        let indent = resolve0(st.text_indent, 0).max(0);
        (mn, mx + indent)
    }

    // ---- flex ----

    fn layout_flex(&mut self, id: BoxId, content_w: i64) -> i64 {
        let st = self.st(id).clone();
        let mut kids = self.boxes[id].children.clone();
        if st.flex_reverse {
            kids.reverse();
        }
        let (left, top) = {
            let b = &self.boxes[id];
            (b.border[3] + b.padding[3], b.border[0] + b.padding[0])
        };
        let col_gap = resolve0(st.column_gap, content_w).max(0);
        let row_gap = resolve0(st.row_gap, content_w).max(0);
        let def_h = resolve(st.height, 0).filter(|_| !matches!(st.height, Sz::Pct(_))).map(|h| if st.border_box { (h - self.v_extra(id)).max(0) } else { h });
        if st.flex_column {
            // Items stacked; stretched to the container width unless aligned.
            let mut y = top;
            let mut sizes = Vec::new();
            for &c in &kids {
                let align = self.st(c).align_self.unwrap_or(st.align_items);
                let stretch = align == Align::Stretch && self.st(c).width == Sz::Auto;
                self.edges(c, content_w);
                let m = self.boxes[c].margin;
                let forced = if stretch { Some((content_w - m[1] - m[3]).max(0)) } else { None };
                if forced.is_none() && self.st(c).width == Sz::Auto {
                    let (mn, mx) = self.intrinsic(c);
                    let w = (mx - m[1] - m[3]).min((content_w - m[1] - m[3]).max(mn - m[1] - m[3]));
                    self.layout_box(c, content_w, Some(w.max(0)), true);
                } else {
                    self.layout_box(c, content_w, forced, true);
                }
                let m = self.boxes[c].margin;
                let w = self.boxes[c].w;
                let x = match align {
                    Align::Center => left + (content_w - w - m[1] - m[3]) / 2 + m[3],
                    Align::End => left + content_w - w - m[1],
                    _ => left + m[3],
                };
                self.boxes[c].x = x;
                sizes.push(self.boxes[c].h + m[0] + m[2]);
            }
            let total: i64 = sizes.iter().sum::<i64>() + row_gap * (kids.len() as i64 - 1).max(0);
            let mut free = def_h.map_or(0, |h| h - total);
            if free > 0 {
                let grow: f64 = kids.iter().map(|&c| self.st(c).flex_grow as f64).sum();
                if grow > 0.0 {
                    for (k, &c) in kids.iter().enumerate() {
                        let g = self.st(c).flex_grow as f64;
                        let add = (free as f64 * g / grow) as i64;
                        self.boxes[c].h += add;
                        sizes[k] += add;
                    }
                    free = 0;
                }
            }
            let (y0, between) = justify(st.justify, free.max(0), kids.len());
            y += y0;
            for (k, &c) in kids.iter().enumerate() {
                let mt = self.boxes[c].margin[0];
                self.boxes[c].y = y + mt;
                y += sizes[k] + if k + 1 < kids.len() { row_gap + between } else { 0 };
            }
            return def_h.unwrap_or((y - top).max(0));
        }
        // Row direction: hypothetical sizes, then lines, grow/shrink, align.
        let mut base = Vec::with_capacity(kids.len());
        for &c in &kids {
            self.edges(c, content_w);
            let cs = self.st(c).clone();
            let m = self.boxes[c].margin;
            let mm = m[1] + m[3];
            let b = match resolve(cs.flex_basis, content_w) {
                Some(b) => {
                    if cs.border_box {
                        b.max(self.h_extra(c))
                    } else {
                        b + self.h_extra(c)
                    }
                }
                None => match self.spec_width(c, content_w) {
                    Some(w) => w,
                    None => {
                        let (_, mx) = self.intrinsic(c);
                        mx - mm
                    }
                },
            };
            let b = self.clamp_width(c, b, content_w);
            // The automatic minimum size is the content's min-content width.
            let min = if cs.min_width == Sz::Auto { (self.intrinsic_calc(c, true).0 - mm).min(b) } else { self.clamp_width(c, 0, content_w) };
            base.push((b, mm, min, cs.flex_grow as f64, cs.flex_shrink as f64));
        }
        // Lines.
        let mut lines: Vec<(usize, usize)> = Vec::new();
        let mut s = 0;
        let mut acc = 0i64;
        for k in 0..kids.len() {
            let outer = base[k].0 + base[k].1;
            if st.flex_wrap && k > s && acc + col_gap + outer > content_w {
                lines.push((s, k));
                s = k;
                acc = 0;
            }
            acc += outer + if k > s { col_gap } else { 0 };
        }
        lines.push((s, kids.len()));
        let mut y = top;
        for (li, &(a, b)) in lines.iter().enumerate() {
            if a == b {
                continue;
            }
            let n = (b - a) as i64;
            let used: i64 = base[a..b].iter().map(|x| x.0 + x.1).sum::<i64>() + col_gap * (n - 1);
            let free = content_w - used;
            let mut widths: Vec<i64> = base[a..b].iter().map(|x| x.0).collect();
            if free > 0 {
                let g: f64 = base[a..b].iter().map(|x| x.3).sum();
                if g > 0.0 {
                    for (k, x) in base[a..b].iter().enumerate() {
                        widths[k] += (free as f64 * x.3 / g) as i64;
                    }
                }
            } else if free < 0 {
                let sh: f64 = base[a..b].iter().map(|x| x.4 * x.0 as f64).sum();
                if sh > 0.0 {
                    for (k, x) in base[a..b].iter().enumerate() {
                        let cut = (-free as f64 * x.4 * x.0 as f64 / sh) as i64;
                        widths[k] = (widths[k] - cut).max(x.2).max(0);
                    }
                }
            }
            for (k, &c) in kids[a..b].iter().enumerate() {
                self.layout_box(c, content_w, Some(widths[k]), true);
            }
            let used: i64 = kids[a..b].iter().map(|&c| self.boxes[c].w + self.boxes[c].margin[1] + self.boxes[c].margin[3]).sum::<i64>() + col_gap * (n - 1);
            let mut free = (content_w - used).max(0);
            // Auto margins take the free space first.
            let autos: i64 =
                kids[a..b].iter().map(|&c| self.st(c).margin.iter().enumerate().filter(|(i, m)| (*i == 1 || *i == 3) && **m == Sz::Auto).count() as i64).sum();
            let auto_each = if autos > 0 && free > 0 { free / autos } else { 0 };
            if autos > 0 {
                free = 0;
            }
            let (x0, between) = justify(st.justify, free, (b - a) as usize);
            let line_h = if lines.len() == 1 && def_h.is_some() {
                def_h.unwrap_or(0)
            } else {
                kids[a..b].iter().map(|&c| self.boxes[c].h + self.boxes[c].margin[0] + self.boxes[c].margin[2]).max().unwrap_or(0)
            };
            let mut x = left + x0;
            for &c in &kids[a..b] {
                let cs = self.st(c).clone();
                if cs.margin[3] == Sz::Auto {
                    x += auto_each;
                }
                let m = self.boxes[c].margin;
                self.boxes[c].x = x + m[3];
                let align = cs.align_self.unwrap_or(st.align_items);
                let oh = self.boxes[c].h + m[0] + m[2];
                let dy = match align {
                    Align::Center => (line_h - oh) / 2,
                    Align::End => line_h - oh,
                    Align::Stretch => {
                        if cs.height == Sz::Auto {
                            self.boxes[c].h = self.clamp_height(c, (line_h - m[0] - m[2]).max(self.boxes[c].h));
                        }
                        0
                    }
                    _ => 0,
                };
                self.boxes[c].y = y + dy + m[0];
                x += self.boxes[c].w + m[1] + m[3] + col_gap + between;
                if cs.margin[1] == Sz::Auto {
                    x += auto_each;
                }
            }
            y += line_h + if li + 1 < lines.len() { row_gap } else { 0 };
        }
        (y - top).max(0)
    }

    // ---- tables ----

    /// Rows of a table-like box: (row id, row group id or none).
    fn table_rows(&self, id: BoxId) -> Vec<(BoxId, Option<BoxId>)> {
        let b = &self.boxes[id];
        if b.inner == Inner::Row {
            return alloc::vec![(id, None)];
        }
        let mut rows = Vec::new();
        for &c in &b.children {
            match self.boxes[c].inner {
                Inner::Row => rows.push((c, None)),
                Inner::RowGroup => {
                    for &r in &self.boxes[c].children {
                        rows.push((r, Some(c)));
                    }
                }
                _ => {}
            }
        }
        rows
    }

    fn cells(&self, row: BoxId) -> Vec<BoxId> {
        if self.boxes[row].inner == Inner::Row { self.boxes[row].children.clone() } else { alloc::vec![row] }
    }

    /// Column minimum and maximum widths, and the border spacing.
    fn table_columns(&mut self, id: BoxId) -> (Vec<i64>, Vec<i64>, i64) {
        let st = self.st(id).clone();
        let sp = if st.border_collapse { 0 } else { px(st.border_spacing) };
        let rows = self.table_rows(id);
        let mut mn: Vec<i64> = Vec::new();
        let mut mx: Vec<i64> = Vec::new();
        let mut spans = Vec::new();
        for &(r, _) in &rows {
            let mut col = 0;
            for c in self.cells(r) {
                let span = self.boxes[c].colspan as usize;
                let (a, b) = self.intrinsic(c);
                if col + span > mn.len() {
                    mn.resize(col + span, 0);
                    mx.resize(col + span, 0);
                }
                if span == 1 {
                    mn[col] = mn[col].max(a);
                    mx[col] = mx[col].max(b);
                } else {
                    spans.push((col, span, a, b));
                }
                col += span;
                if mn.len() > 1000 {
                    break;
                }
            }
        }
        for (col, span, a, b) in spans {
            let inner = sp * (span as i64 - 1);
            let have_min: i64 = mn[col..col + span].iter().sum::<i64>() + inner;
            let have_max: i64 = mx[col..col + span].iter().sum::<i64>() + inner;
            if a > have_min {
                let add = (a - have_min) / span as i64;
                for v in &mut mn[col..col + span] {
                    *v += add;
                }
            }
            if b > have_max {
                let add = (b - have_max) / span as i64;
                for v in &mut mx[col..col + span] {
                    *v += add;
                }
            }
        }
        for k in 0..mn.len() {
            mx[k] = mx[k].max(mn[k]);
        }
        (mn, mx, sp)
    }

    fn layout_table(&mut self, id: BoxId, content_w: i64) -> i64 {
        let (mn, mx, sp) = self.table_columns(id);
        let n = mn.len();
        let (left, top) = {
            let b = &self.boxes[id];
            (b.border[3] + b.padding[3], b.border[0] + b.padding[0])
        };
        let total_min: i64 = mn.iter().sum::<i64>() + sp * (n as i64 + 1);
        let total_max: i64 = mx.iter().sum::<i64>() + sp * (n as i64 + 1);
        let auto_w = self.st(id).width == Sz::Auto && self.boxes[id].inner == Inner::Table;
        let target = if auto_w { content_w.min(total_max).max(total_min) } else { content_w.max(total_min) };
        let mut widths = mn.clone();
        if n > 0 {
            if target >= total_max {
                let extra = target - total_max;
                let sum_max: i64 = mx.iter().sum();
                for k in 0..n {
                    widths[k] = mx[k] + if sum_max > 0 { (extra as i128 * mx[k] as i128 / sum_max as i128) as i64 } else { extra / n as i64 };
                }
            } else if total_max > total_min {
                let f = (target - total_min) as f64 / (total_max - total_min) as f64;
                for k in 0..n {
                    widths[k] = mn[k] + ((mx[k] - mn[k]) as f64 * f) as i64;
                }
            }
        }
        let table_w = widths.iter().sum::<i64>() + sp * (n as i64 + 1);
        let kids = self.boxes[id].children.clone();
        let mut y = top;
        // Captions and other non-row children go above, full width.
        for &c in &kids {
            if !matches!(self.boxes[c].inner, Inner::Row | Inner::RowGroup) {
                self.layout_box(c, table_w, None, true);
                let m = self.boxes[c].margin;
                self.boxes[c].x = left + m[3];
                self.boxes[c].y = y + m[0];
                y += self.boxes[c].h + m[0] + m[2];
            }
        }
        let rows = self.table_rows(id);
        let standalone = self.boxes[id].inner == Inner::Row;
        y += sp;
        let mut group_start: Vec<(BoxId, i64)> = Vec::new();
        for &(r, g) in &rows {
            if let Some(g) = g {
                if !group_start.iter().any(|x| x.0 == g) {
                    group_start.push((g, y));
                    self.edges(g, table_w);
                    self.boxes[g].x = left;
                    self.boxes[g].y = y;
                    self.boxes[g].w = table_w;
                }
            }
            if !standalone {
                self.edges(r, table_w);
            }
            let cells = self.cells(r);
            let mut x = sp;
            let mut col = 0;
            let mut row_h = 0i64;
            for &c in &cells {
                let span = self.boxes[c].colspan as usize;
                let end = (col + span).min(n);
                let w = widths.get(col..end).map_or(0, |s| s.iter().sum::<i64>()) + sp * (end.saturating_sub(col) as i64 - 1).max(0);
                self.layout_box(c, table_w, Some(w), true);
                self.boxes[c].x = x;
                self.boxes[c].y = 0;
                row_h = row_h.max(self.boxes[c].h);
                x += w + sp;
                col = end;
            }
            if let Some(h) = resolve(self.st(r).height, 0).filter(|_| !standalone) {
                row_h = row_h.max(h);
            }
            for &c in &cells {
                let natural = self.boxes[c].h;
                let va = self.st(c).vertical_align;
                self.boxes[c].content_dy = match va {
                    VAlign::Middle => (row_h - natural) / 2,
                    VAlign::Bottom => row_h - natural,
                    _ => 0,
                };
                self.boxes[c].h = row_h;
            }
            if standalone {
                // The row is the table: cells sit directly in it.
                for &c in &cells {
                    self.boxes[c].x += left;
                    self.boxes[c].y += y;
                }
            } else {
                let gy = g.and_then(|g| group_start.iter().find(|x| x.0 == g)).map_or(0, |x| x.1);
                self.boxes[r].x = if g.is_some() { 0 } else { left };
                self.boxes[r].y = y - gy;
                self.boxes[r].w = table_w;
                self.boxes[r].h = row_h;
            }
            y += row_h + sp;
            if let Some(g) = g {
                let gy = group_start.iter().find(|x| x.0 == g).map_or(y, |x| x.1);
                self.boxes[g].h = y - sp - gy;
            }
        }
        if rows.is_empty() {
            y -= sp;
        }
        (y - top).max(0)
    }
}

/// Start offset and extra space between items for `justify-content`.
fn justify(j: Justify, free: i64, n: usize) -> (i64, i64) {
    let n = n as i64;
    match j {
        Justify::End => (free, 0),
        Justify::Center => (free / 2, 0),
        Justify::SpaceBetween if n > 1 => (0, free / (n - 1)),
        Justify::SpaceAround if n > 0 => (free / (2 * n), free / n),
        Justify::SpaceEvenly if n > 0 => (free / (n + 1), free / (n + 1)),
        _ => (0, 0),
    }
}
