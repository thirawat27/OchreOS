//! The document tree: an arena of nodes linked by index.

use alloc::string::String;
use alloc::vec::Vec;

use crate::Limits;

/// Index of a node in [`Document::nodes`]. The document node is 0.
pub type NodeId = usize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    /// Lowercase name.
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeData {
    Document,
    Doctype(String),
    /// Lowercase tag name and attributes in source order (duplicates dropped).
    Element {
        name: String,
        attrs: Vec<Attr>,
    },
    Text(String),
    Comment(String),
}

#[derive(Clone, Debug)]
pub struct Node {
    pub data: NodeData,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
}

/// A style sheet referenced by the document, in document order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StyleSource {
    /// Contents of a `<style>` element.
    Inline(String),
    /// `href` of a `<link rel=stylesheet>` (not resolved against the base URL).
    Link(String),
}

#[derive(Clone, Debug)]
pub struct Document {
    pub nodes: Vec<Node>,
    pub limits: Limits,
    /// True if a limit cut the document short.
    pub truncated: bool,
}

impl Document {
    pub fn new(limits: Limits) -> Document {
        let root = Node { data: NodeData::Document, parent: None, first_child: None, last_child: None, prev_sibling: None, next_sibling: None };
        Document { nodes: alloc::vec![root], limits, truncated: false }
    }

    pub fn root(&self) -> NodeId {
        0
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id]
    }

    /// Creates a detached node.
    pub fn create(&mut self, data: NodeData) -> NodeId {
        self.nodes.push(Node { data, parent: None, first_child: None, last_child: None, prev_sibling: None, next_sibling: None });
        self.nodes.len() - 1
    }

    /// Appends detached node `c` as the last child of `p`.
    pub fn append(&mut self, p: NodeId, c: NodeId) {
        let last = self.nodes[p].last_child;
        self.nodes[c].parent = Some(p);
        self.nodes[c].prev_sibling = last;
        self.nodes[c].next_sibling = None;
        match last {
            Some(l) => self.nodes[l].next_sibling = Some(c),
            None => self.nodes[p].first_child = Some(c),
        }
        self.nodes[p].last_child = Some(c);
    }

    /// Inserts detached node `c` into `p` before its child `before`.
    pub fn insert_before(&mut self, p: NodeId, c: NodeId, before: NodeId) {
        let prev = self.nodes[before].prev_sibling;
        self.nodes[c].parent = Some(p);
        self.nodes[c].prev_sibling = prev;
        self.nodes[c].next_sibling = Some(before);
        self.nodes[before].prev_sibling = Some(c);
        match prev {
            Some(q) => self.nodes[q].next_sibling = Some(c),
            None => self.nodes[p].first_child = Some(c),
        }
    }

    /// Unlinks `c` from its parent (it keeps its children).
    pub fn detach(&mut self, c: NodeId) {
        let Some(p) = self.nodes[c].parent else { return };
        let (prev, next) = (self.nodes[c].prev_sibling, self.nodes[c].next_sibling);
        match prev {
            Some(q) => self.nodes[q].next_sibling = next,
            None => self.nodes[p].first_child = next,
        }
        match next {
            Some(q) => self.nodes[q].prev_sibling = prev,
            None => self.nodes[p].last_child = prev,
        }
        let n = &mut self.nodes[c];
        n.parent = None;
        n.prev_sibling = None;
        n.next_sibling = None;
    }

    /// Moves all children of `from` to the end of `to`.
    pub fn move_children(&mut self, from: NodeId, to: NodeId) {
        while let Some(c) = self.nodes[from].first_child {
            self.detach(c);
            self.append(to, c);
        }
    }

    /// Children of `id` in order.
    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children { doc: self, next: self.nodes[id].first_child }
    }

    /// `id` and all its descendants in document order (no recursion).
    pub fn descendants(&self, id: NodeId) -> Descendants<'_> {
        Descendants { doc: self, root: id, next: Some(id) }
    }

    /// Lowercase tag name if `id` is an element.
    pub fn tag(&self, id: NodeId) -> Option<&str> {
        match &self.nodes[id].data {
            NodeData::Element { name, .. } => Some(name),
            _ => None,
        }
    }

    pub fn is_element(&self, id: NodeId, name: &str) -> bool {
        self.tag(id) == Some(name)
    }

    pub fn attrs(&self, id: NodeId) -> &[Attr] {
        match &self.nodes[id].data {
            NodeData::Element { attrs, .. } => attrs,
            _ => &[],
        }
    }

    /// Value of attribute `name` (lowercase) of element `id`.
    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.attrs(id).iter().find(|a| a.name == name).map(|a| a.value.as_str())
    }

    pub fn text(&self, id: NodeId) -> Option<&str> {
        match &self.nodes[id].data {
            NodeData::Text(t) => Some(t),
            _ => None,
        }
    }

    /// Concatenated text of all descendant text nodes.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut s = String::new();
        for d in self.descendants(id) {
            if let Some(t) = self.text(d) {
                s.push_str(t);
            }
        }
        s
    }

    /// First element named `name` in document order.
    pub fn find(&self, name: &str) -> Option<NodeId> {
        self.descendants(0).find(|&d| self.is_element(d, name))
    }

    /// All elements named `name` in document order.
    pub fn find_all(&self, name: &str) -> Vec<NodeId> {
        self.descendants(0).filter(|&d| self.is_element(d, name)).collect()
    }

    pub fn html(&self) -> Option<NodeId> {
        self.children(0).find(|&c| self.is_element(c, "html"))
    }

    pub fn head(&self) -> Option<NodeId> {
        let h = self.html()?;
        self.children(h).find(|&c| self.is_element(c, "head"))
    }

    pub fn body(&self) -> Option<NodeId> {
        let h = self.html()?;
        self.children(h).find(|&c| self.is_element(c, "body"))
    }

    /// The first `<title>`'s text with white space collapsed.
    pub fn title(&self) -> Option<String> {
        let t = self.find("title")?;
        Some(collapse_ws(&self.text_content(t)))
    }

    /// `href` of the first `<base>`, if any.
    pub fn base_href(&self) -> Option<&str> {
        self.descendants(0).filter(|&d| self.is_element(d, "base")).find_map(|d| self.attr(d, "href"))
    }

    /// `<style>` contents and `<link rel=stylesheet href>` in document order.
    pub fn style_sources(&self) -> Vec<StyleSource> {
        let mut v = Vec::new();
        for d in self.descendants(0) {
            match self.tag(d) {
                Some("style") => v.push(StyleSource::Inline(self.text_content(d))),
                Some("link") => {
                    let rel = self.attr(d, "rel").unwrap_or("");
                    let is_sheet = rel.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case("stylesheet"));
                    let alternate = rel.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case("alternate"));
                    if is_sheet
                        && !alternate
                        && let Some(h) = self.attr(d, "href")
                    {
                        v.push(StyleSource::Link(String::from(h.trim())));
                    }
                }
                _ => {}
            }
        }
        v
    }

    /// `href`s of `<link rel=stylesheet>`.
    pub fn stylesheet_links(&self) -> Vec<String> {
        self.style_sources()
            .into_iter()
            .filter_map(|s| match s {
                StyleSource::Link(h) => Some(h),
                _ => None,
            })
            .collect()
    }

    /// Contents of the `<style>` elements.
    pub fn style_texts(&self) -> Vec<String> {
        self.style_sources()
            .into_iter()
            .filter_map(|s| match s {
                StyleSource::Inline(h) => Some(h),
                _ => None,
            })
            .collect()
    }

    /// Is `<script>` element `id` a classic script (run by the page; modules,
    /// JSON and templates are not)?
    pub fn is_classic_script(&self, id: NodeId) -> bool {
        let kind = self.attr(id, "type").unwrap_or("").trim().to_ascii_lowercase();
        kind.is_empty() || kind == "text/javascript" || kind == "application/javascript" || kind == "text/ecmascript"
    }

    /// `src` of every classic `<script>` in document order (for fetching
    /// them before the scripts run).
    pub fn script_sources(&self) -> Vec<String> {
        self.descendants(0)
            .filter(|&d| self.is_element(d, "script") && self.is_classic_script(d))
            .filter_map(|d| self.attr(d, "src"))
            .map(|s| String::from(s.trim()))
            .collect()
    }

    /// `src` of every `<img>` in document order (duplicates kept).
    pub fn image_sources(&self) -> Vec<String> {
        self.descendants(0).filter(|&d| self.is_element(d, "img")).filter_map(|d| self.attr(d, "src")).map(|s| String::from(s.trim())).collect()
    }

    /// Depth of `id` (the document is 0).
    pub fn depth(&self, mut id: NodeId) -> usize {
        let mut n = 0;
        while let Some(p) = self.nodes[id].parent {
            n += 1;
            id = p;
        }
        n
    }
}

const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

impl Document {
    /// Markup for the children of `id` (no recursion; text escaped).
    pub fn serialize(&self, id: NodeId) -> String {
        let mut out = String::new();
        let mut stack: Vec<(NodeId, bool)> = self.children(id).collect::<Vec<_>>().into_iter().rev().map(|c| (c, false)).collect();
        while let Some((n, closing)) = stack.pop() {
            if closing {
                if let Some(t) = self.tag(n) {
                    out.push_str("</");
                    out.push_str(t);
                    out.push('>');
                }
                continue;
            }
            match &self.nodes[n].data {
                NodeData::Element { name, attrs } => {
                    out.push('<');
                    out.push_str(name);
                    for a in attrs {
                        out.push(' ');
                        out.push_str(&a.name);
                        out.push_str("=\"");
                        for c in a.value.chars() {
                            match c {
                                '&' => out.push_str("&amp;"),
                                '"' => out.push_str("&quot;"),
                                c => out.push(c),
                            }
                        }
                        out.push('"');
                    }
                    out.push('>');
                    if VOID.contains(&name.as_str()) {
                        continue;
                    }
                    stack.push((n, true));
                    let kids: Vec<NodeId> = self.children(n).collect();
                    for &c in kids.iter().rev() {
                        stack.push((c, false));
                    }
                }
                NodeData::Text(t) => {
                    let raw = self.nodes[n]
                        .parent
                        .and_then(|p| self.tag(p))
                        .is_some_and(|p| matches!(p, "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext"));
                    for c in t.chars() {
                        match c {
                            '&' if !raw => out.push_str("&amp;"),
                            '<' if !raw => out.push_str("&lt;"),
                            '>' if !raw => out.push_str("&gt;"),
                            '\u{a0}' if !raw => out.push_str("&nbsp;"),
                            c => out.push(c),
                        }
                    }
                }
                NodeData::Comment(c) => {
                    out.push_str("<!--");
                    out.push_str(c);
                    out.push_str("-->");
                }
                NodeData::Doctype(d) => {
                    out.push_str("<!DOCTYPE ");
                    out.push_str(d);
                    out.push('>');
                }
                NodeData::Document => {}
            }
        }
        out
    }
}

pub struct Children<'a> {
    doc: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let c = self.next?;
        self.next = self.doc.nodes[c].next_sibling;
        Some(c)
    }
}

pub struct Descendants<'a> {
    doc: &'a Document,
    root: NodeId,
    next: Option<NodeId>,
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let cur = self.next?;
        let n = &self.doc.nodes[cur];
        self.next = if let Some(c) = n.first_child {
            Some(c)
        } else {
            let mut at = cur;
            loop {
                if at == self.root {
                    break None;
                }
                if let Some(s) = self.doc.nodes[at].next_sibling {
                    break Some(s);
                }
                match self.doc.nodes[at].parent {
                    Some(p) => at = p,
                    None => break None,
                }
            }
        };
        Some(cur)
    }
}

/// Collapses runs of ASCII white space to one space and trims the ends.
pub fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for w in s.split_ascii_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}
