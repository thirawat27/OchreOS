//! HTML parsing: tokenizer and tree construction.

pub mod entities;
pub mod tokenizer;
mod tree;

use crate::Limits;
use crate::dom::Document;

/// Parses an HTML document. Never fails: any input gives a tree with `html`,
/// `head` and `body` elements (unless `max_nodes` is tiny).
pub fn parse_html(src: &str, limits: &Limits) -> Document {
    tree::build(src, limits)
}
