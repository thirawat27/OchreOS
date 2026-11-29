//! A small web engine: HTML into a DOM, CSS into style sheets, the cascade,
//! layout into boxes and a display list a renderer can draw.
//!
//! Written from the WHATWG HTML Living Standard (tokenization and tree
//! construction, simplified), CSS Syntax Level 3, Selectors Level 3/4, CSS 2.1
//! (cascade, box model, visual formatting) and the CSS Flexbox and Color
//! specifications. Scripts are kept in the DOM but never run.
//!
//! Input may be hostile. Every stage has limits ([`Limits`]): input size, DOM
//! nodes, nesting depth (deeper content is attached at the limit), CSS rules and
//! selector length. Nothing recurses deeper than a fixed bound, no input makes
//! it panic, and all work is linear or close to it in the input size.
//!
//! ```text
//! let doc = web::parse_html(html, &web::Limits::default());
//! let sheets: Vec<_> = css_texts.iter().map(|s| web::parse_stylesheet(s)).collect();
//! let layout = web::layout(&doc, &sheets, 800, &mut measurer);
//! for item in web::display_list(&layout) { /* draw */ }
//! ```
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod css;
pub mod data_url;
pub mod dom;
pub mod html;
pub mod layout;
pub mod paint;
pub mod script;
pub mod select;
pub mod style;

pub use css::values::Color;
pub use css::{Stylesheet, parse_declarations, parse_stylesheet, parse_stylesheet_with};
pub use data_url::data_url;
pub use dom::{Attr, Document, Node, NodeData, NodeId, StyleSource};
pub use html::parse_html;
pub use layout::{Layout, layout};
pub use paint::{DisplayItem, Rect, display_list, node_at, node_boxes};
pub use script::ScriptHost;

use alloc::vec::Vec;

/// Bounds on the work any input can cause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Bytes of HTML or CSS looked at; the rest is ignored.
    pub max_input: usize,
    /// DOM nodes; parsing stops when reached (the document is marked truncated).
    pub max_nodes: usize,
    /// Depth of open elements; deeper elements are attached at this depth.
    pub max_depth: usize,
    /// Attributes kept per element.
    pub max_attrs: usize,
    /// Style rules kept per style sheet.
    pub max_css_rules: usize,
    /// Compound selectors in one complex selector (`a b > c` is 3); longer selectors are dropped.
    pub max_selector_len: usize,
    /// Depth of the box tree; deeper boxes are laid out in their ancestor at this depth.
    pub max_layout_depth: usize,
    /// Selector matching steps for a whole document; past it only the
    /// user-agent sheet is matched (bounds rules × elements).
    pub max_match_work: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_input: 16 << 20,
            max_nodes: 100_000,
            max_depth: 512,
            max_attrs: 64,
            max_css_rules: 20_000,
            max_selector_len: 32,
            max_layout_depth: 96,
            max_match_work: 20_000_000,
        }
    }
}

/// Text measurement and line breaking, supplied by the renderer.
pub trait TextMeasure {
    /// Advance width in pixels of `text` in the given font.
    fn width(&mut self, text: &str, px: f32, bold: bool, italic: bool, mono: bool) -> i32;
    /// Height of one line of text at `px` for `line-height: normal`.
    fn line_height(&mut self, px: f32) -> i32;
    /// Byte offsets in `text` where a line may break (a break before that
    /// offset). The default allows a break after each space; a renderer can add
    /// dictionary breaks (Thai, for instance). Offsets must be char boundaries,
    /// ascending, and in `1..text.len()`; others are ignored.
    fn break_points(&mut self, text: &str, out: &mut Vec<usize>) {
        default_break_points(text, out)
    }
    /// Natural size of an image, if the renderer knows it already.
    fn image_size(&mut self, _src: &str) -> Option<(i32, i32)> {
        None
    }
}

/// Break opportunities after each run of spaces.
pub fn default_break_points(text: &str, out: &mut Vec<usize>) {
    let b = text.as_bytes();
    for i in 1..b.len() {
        if b[i - 1] == b' ' && b[i] != b' ' {
            out.push(i);
        }
    }
}

/// The longest prefix of `s` of at most `max` bytes that ends on a char boundary.
pub(crate) fn truncate_str(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
