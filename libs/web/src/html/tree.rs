//! Tree construction (WHATWG HTML, "Tree construction"), simplified: the
//! insertion modes up to "in body" are kept; table modes are folded into "in
//! body" with foster parenting; the adoption agency algorithm and the list of
//! active formatting elements follow the specification.

use alloc::string::String;
use alloc::vec::Vec;

use super::tokenizer::{State, Tag, Token, Tokenizer};
use crate::Limits;
use crate::dom::{Attr, Document, NodeData, NodeId};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Initial,
    BeforeHead,
    InHead,
    AfterHead,
    InBody,
    /// Inside an RCDATA or RAWTEXT element.
    Text,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Default,
    ListItem,
    Button,
    Table,
}

enum Fmt {
    Marker,
    El(NodeId, Tag),
}

/// Most entries kept in the list of active formatting elements.
const MAX_AFE: usize = 48;

const SPECIAL: &[&str] = &[
    "address",
    "applet",
    "area",
    "article",
    "aside",
    "base",
    "basefont",
    "bgsound",
    "blockquote",
    "body",
    "br",
    "button",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "iframe",
    "img",
    "input",
    "keygen",
    "li",
    "link",
    "listing",
    "main",
    "marquee",
    "menu",
    "meta",
    "nav",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "ol",
    "p",
    "param",
    "plaintext",
    "pre",
    "script",
    "search",
    "section",
    "select",
    "source",
    "style",
    "summary",
    "table",
    "tbody",
    "td",
    "template",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
    "wbr",
    "xmp",
];
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "search",
    "section",
    "summary",
    "ul",
];
const BLOCK_ENDS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "button",
    "center",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "listing",
    "main",
    "menu",
    "nav",
    "ol",
    "pre",
    "search",
    "section",
    "summary",
    "ul",
];
const FORMATTING: &[&str] = &["a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u"];
const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
const IMPLIED_END: &[&str] = &["dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt", "rtc"];
const TABLE_CTX: &[&str] = &["table", "tbody", "tfoot", "thead", "tr"];
const TABLE_STRUCT: &[&str] = &["caption", "col", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr", "table", "style", "script", "template"];
/// Elements holding only text: they may be pushed past the depth limit.
const TEXT_ONLY: &[&str] = &["title", "textarea", "style", "script", "xmp", "iframe", "noembed", "noframes", "plaintext"];
const MARKERS: &[&str] = &["td", "th", "caption", "applet", "marquee", "object", "template"];

struct Builder {
    doc: Document,
    open: Vec<NodeId>,
    afe: Vec<Fmt>,
    mode: Mode,
    orig_mode: Mode,
    html: Option<NodeId>,
    head: Option<NodeId>,
    body: Option<NodeId>,
    skip_lf: bool,
    foster: bool,
    stopped: bool,
    max_depth: usize,
    max_nodes: usize,
}

pub fn build(src: &str, limits: &Limits) -> Document {
    let cut = crate::truncate_str(src, limits.max_input);
    let mut doc = Document::new(*limits);
    doc.truncated = cut.len() < src.len();
    let mut b = Builder {
        doc,
        open: Vec::new(),
        afe: Vec::new(),
        mode: Mode::Initial,
        orig_mode: Mode::Initial,
        html: None,
        head: None,
        body: None,
        skip_lf: false,
        foster: false,
        stopped: false,
        max_depth: limits.max_depth.max(3),
        max_nodes: limits.max_nodes.max(4),
    };
    let mut tok = Tokenizer::new(cut, limits.max_attrs);
    loop {
        let t = tok.next_token();
        if t == Token::Eof {
            break;
        }
        let mut next = Some(t);
        // A token is reprocessed at most a few times (mode changes only go forward).
        let mut guard = 0;
        while let Some(t) = next.take() {
            next = b.step(t, &mut tok);
            guard += 1;
            if b.stopped || guard > 8 {
                break;
            }
        }
        if b.stopped {
            break;
        }
    }
    b.finish();
    b.doc
}

fn in_list(name: &str, list: &[&str]) -> bool {
    list.contains(&name)
}

fn split_ws(s: &str) -> (&str, &str) {
    let n = s.bytes().take_while(|b| matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')).count();
    (&s[..n], &s[n..])
}

fn tag(name: &str) -> Tag {
    Tag { name: String::from(name), attrs: Vec::new(), self_closing: false }
}

impl Builder {
    fn name(&self, id: NodeId) -> &str {
        self.doc.tag(id).unwrap_or("")
    }

    fn cur(&self) -> NodeId {
        self.open.last().copied().unwrap_or(0)
    }

    fn cur_is(&self, names: &[&str]) -> bool {
        !self.open.is_empty() && in_list(self.name(self.cur()), names)
    }

    fn new_node(&mut self, data: NodeData) -> Option<NodeId> {
        if self.doc.nodes.len() >= self.max_nodes {
            self.stopped = true;
            self.doc.truncated = true;
            return None;
        }
        Some(self.doc.create(data))
    }

    /// The appropriate place for inserting a node: (parent, insert before).
    fn place(&self) -> (NodeId, Option<NodeId>) {
        let cur = self.cur();
        if self.foster && in_list(self.name(cur), TABLE_CTX) {
            if let Some(i) = self.open.iter().rposition(|&n| self.name(n) == "table") {
                let t = self.open[i];
                return match self.doc.nodes[t].parent {
                    Some(p) => (p, Some(t)),
                    None => (self.open[i.saturating_sub(1)], None),
                };
            }
        }
        (cur, None)
    }

    fn put(&mut self, id: NodeId, at: (NodeId, Option<NodeId>)) {
        match at.1 {
            Some(b) => self.doc.insert_before(at.0, id, b),
            None => self.doc.append(at.0, id),
        }
    }

    /// Inserts an element at the appropriate place; pushes it if `push` and the
    /// depth allows. Returns the node and whether it was pushed.
    fn insert(&mut self, t: &Tag, push: bool) -> Option<(NodeId, bool)> {
        let id = self.new_node(NodeData::Element { name: t.name.clone(), attrs: t.attrs.clone() })?;
        let at = self.place();
        self.put(id, at);
        let pushed = push && (self.open.len() < self.max_depth || in_list(&t.name, TEXT_ONLY));
        if pushed {
            self.open.push(id);
        }
        Some((id, pushed))
    }

    fn insert_text(&mut self, s: &str) {
        let (p, before) = self.place();
        let prev = match before {
            Some(b) => self.doc.nodes[b].prev_sibling,
            None => self.doc.nodes[p].last_child,
        };
        if let Some(prev) = prev {
            if let NodeData::Text(t) = &mut self.doc.nodes[prev].data {
                t.push_str(s);
                return;
            }
        }
        if let Some(id) = self.new_node(NodeData::Text(String::from(s))) {
            self.put(id, (p, before));
        }
    }

    fn insert_comment(&mut self, s: String) {
        let at = if self.open.is_empty() { (0, None) } else { self.place() };
        if let Some(id) = self.new_node(NodeData::Comment(s)) {
            self.put(id, at);
        }
    }

    fn merge_attrs(&mut self, id: Option<NodeId>, t: &Tag) {
        let Some(id) = id else { return };
        if let NodeData::Element { attrs, .. } = &mut self.doc.nodes[id].data {
            for a in &t.attrs {
                if !attrs.iter().any(|b| b.name == a.name) {
                    attrs.push(Attr { name: a.name.clone(), value: a.value.clone() });
                }
            }
        }
    }

    fn pop(&mut self) {
        if let Some(n) = self.open.pop() {
            if in_list(self.name(n), MARKERS) {
                self.clear_afe_to_marker();
            }
        }
    }

    fn pop_until(&mut self, names: &[&str]) {
        while let Some(&n) = self.open.last() {
            let hit = in_list(self.name(n), names);
            self.pop();
            if hit {
                break;
            }
        }
    }

    fn pop_to_ctx(&mut self, names: &[&str]) {
        while !self.open.is_empty() && !self.cur_is(names) && !self.cur_is(&["html", "template"]) {
            self.pop();
        }
    }

    fn boundary(&self, name: &str, s: Scope) -> bool {
        match s {
            Scope::Table => in_list(name, &["html", "table", "template"]),
            _ => {
                in_list(name, &["applet", "caption", "html", "table", "td", "th", "marquee", "object", "template"])
                    || (s == Scope::ListItem && in_list(name, &["ol", "ul"]))
                    || (s == Scope::Button && name == "button")
            }
        }
    }

    fn in_scope(&self, targets: &[&str], s: Scope) -> bool {
        for &n in self.open.iter().rev() {
            let name = self.name(n);
            if in_list(name, targets) {
                return true;
            }
            if self.boundary(name, s) {
                return false;
            }
        }
        false
    }

    fn node_in_scope(&self, id: NodeId) -> bool {
        for &n in self.open.iter().rev() {
            if n == id {
                return true;
            }
            if self.boundary(self.name(n), Scope::Default) {
                return false;
            }
        }
        false
    }

    fn gen_implied(&mut self, except: Option<&str>) {
        while self.cur_is(IMPLIED_END) && Some(self.name(self.cur())) != except {
            self.pop();
        }
    }

    fn close_p(&mut self) {
        if self.in_scope(&["p"], Scope::Button) {
            self.gen_implied(Some("p"));
            self.pop_until(&["p"]);
        }
    }

    fn close_cell(&mut self) {
        if self.in_scope(&["td", "th"], Scope::Table) {
            self.gen_implied(None);
            self.pop_until(&["td", "th"]);
        }
        if self.in_scope(&["caption"], Scope::Table) {
            self.pop_until(&["caption"]);
        }
    }

    // ---- active formatting elements ----

    fn clear_afe_to_marker(&mut self) {
        while let Some(e) = self.afe.pop() {
            if matches!(e, Fmt::Marker) {
                break;
            }
        }
    }

    fn push_marker(&mut self) {
        self.afe.push(Fmt::Marker);
        if self.afe.len() > MAX_AFE {
            self.afe.remove(0);
        }
    }

    fn push_afe(&mut self, id: NodeId, t: &Tag) {
        let start = self.afe.iter().rposition(|e| matches!(e, Fmt::Marker)).map_or(0, |i| i + 1);
        let same: Vec<usize> = (start..self.afe.len())
            .filter(|&i| match &self.afe[i] {
                Fmt::El(_, u) => u.name == t.name && u.attrs.len() == t.attrs.len() && u.attrs.iter().all(|a| t.attrs.contains(a)),
                _ => false,
            })
            .collect();
        if same.len() >= 3 {
            self.afe.remove(same[0]);
        }
        self.afe.push(Fmt::El(id, t.clone()));
        if self.afe.len() > MAX_AFE {
            self.afe.remove(0);
        }
    }

    fn afe_pos(&self, id: NodeId) -> Option<usize> {
        self.afe.iter().position(|e| matches!(e, Fmt::El(n, _) if *n == id))
    }

    fn reconstruct(&mut self) {
        if self.open.len() >= self.max_depth {
            return;
        }
        let mut i = self.afe.len();
        while i > 0 {
            match &self.afe[i - 1] {
                Fmt::Marker => break,
                Fmt::El(n, _) if self.open.contains(n) => break,
                _ => i -= 1,
            }
        }
        for j in i..self.afe.len() {
            let t = match &self.afe[j] {
                Fmt::El(_, t) => t.clone(),
                Fmt::Marker => continue,
            };
            match self.insert(&t, true) {
                Some((id, true)) => self.afe[j] = Fmt::El(id, t),
                _ => break,
            }
        }
    }

    /// The adoption agency algorithm for end tag `subject`.
    fn adopt(&mut self, subject: &str) {
        let cur = self.cur();
        if self.name(cur) == subject && self.afe_pos(cur).is_none() {
            self.pop();
            return;
        }
        for _ in 0..8 {
            let start = self.afe.iter().rposition(|e| matches!(e, Fmt::Marker)).map_or(0, |i| i + 1);
            let Some(fi) = (start..self.afe.len()).rev().find(|&i| matches!(&self.afe[i], Fmt::El(_, t) if t.name == subject)) else {
                self.any_other_end(subject);
                return;
            };
            let (fe, fe_tag) = match &self.afe[fi] {
                Fmt::El(n, t) => (*n, t.clone()),
                Fmt::Marker => return,
            };
            let Some(si) = self.open.iter().position(|&n| n == fe) else {
                self.afe.remove(fi);
                return;
            };
            if !self.node_in_scope(fe) {
                return;
            }
            let Some(fb_i) = (si + 1..self.open.len()).find(|&i| in_list(self.name(self.open[i]), SPECIAL)) else {
                self.open.truncate(si);
                self.afe.remove(fi);
                return;
            };
            let fb = self.open[fb_i];
            let common = if si > 0 { self.open[si - 1] } else { 0 };
            let mut bookmark = fi;
            let mut node_i = fb_i;
            let mut last = fb;
            let mut inner = 0;
            loop {
                inner += 1;
                node_i -= 1;
                let node = self.open[node_i];
                if node == fe {
                    break;
                }
                let mut ap = self.afe_pos(node);
                if inner > 3 {
                    if let Some(p) = ap {
                        self.afe.remove(p);
                        if p < bookmark {
                            bookmark -= 1;
                        }
                        ap = None;
                    }
                }
                let Some(p) = ap else {
                    self.open.remove(node_i);
                    continue;
                };
                let t = match &self.afe[p] {
                    Fmt::El(_, t) => t.clone(),
                    Fmt::Marker => break,
                };
                let Some(new) = self.new_node(NodeData::Element { name: t.name.clone(), attrs: t.attrs.clone() }) else { return };
                self.afe[p] = Fmt::El(new, t);
                self.open[node_i] = new;
                if last == fb {
                    bookmark = p + 1;
                }
                self.doc.detach(last);
                self.doc.append(new, last);
                last = new;
            }
            // Insert `last` at the appropriate place with `common` as the target.
            self.doc.detach(last);
            if in_list(self.name(common), TABLE_CTX) {
                let at = self.place_for(common);
                self.put(last, at);
            } else {
                self.doc.append(common, last);
            }
            let Some(new) = self.new_node(NodeData::Element { name: fe_tag.name.clone(), attrs: fe_tag.attrs.clone() }) else { return };
            self.doc.move_children(fb, new);
            self.doc.append(fb, new);
            if let Some(p) = self.afe_pos(fe) {
                self.afe.remove(p);
                if p < bookmark {
                    bookmark -= 1;
                }
            }
            self.afe.insert(bookmark.min(self.afe.len()), Fmt::El(new, fe_tag));
            if let Some(p) = self.open.iter().position(|&n| n == fe) {
                self.open.remove(p);
            }
            if let Some(p) = self.open.iter().position(|&n| n == fb) {
                self.open.insert(p + 1, new);
            }
        }
    }

    /// Foster-parenting place relative to table-context node `target`.
    fn place_for(&self, target: NodeId) -> (NodeId, Option<NodeId>) {
        if let Some(i) = self.open.iter().rposition(|&n| self.name(n) == "table") {
            let t = self.open[i];
            if let Some(p) = self.doc.nodes[t].parent {
                return (p, Some(t));
            }
        }
        (target, None)
    }

    fn any_other_end(&mut self, name: &str) {
        for i in (0..self.open.len()).rev() {
            let n = self.open[i];
            if self.name(n) == name {
                self.gen_implied(Some(name));
                while self.open.len() > i {
                    self.pop();
                }
                return;
            }
            if in_list(self.name(n), SPECIAL) {
                return;
            }
        }
    }

    // ---- modes ----

    fn ensure_html(&mut self) -> bool {
        if self.html.is_none() {
            let Some((id, _)) = self.insert(&tag("html"), true) else { return false };
            self.html = Some(id);
        }
        true
    }

    fn step(&mut self, t: Token, tok: &mut Tokenizer) -> Option<Token> {
        let skip = core::mem::take(&mut self.skip_lf);
        match self.mode {
            Mode::Initial => match t {
                Token::Doctype(name) => {
                    if let Some(id) = self.new_node(NodeData::Doctype(name)) {
                        self.doc.append(0, id);
                    }
                    None
                }
                Token::Comment(c) => {
                    self.insert_comment(c);
                    None
                }
                Token::Text(s) => {
                    let (_, rest) = split_ws(&s);
                    if rest.is_empty() {
                        return None;
                    }
                    let rest = String::from(rest);
                    self.ensure_html();
                    self.mode = Mode::BeforeHead;
                    Some(Token::Text(rest))
                }
                Token::Start(tg) if tg.name == "html" => {
                    if let Some((id, _)) = self.insert(&tg, true) {
                        self.html = Some(id);
                    }
                    self.mode = Mode::BeforeHead;
                    None
                }
                Token::End(ref n) if !in_list(n, &["head", "body", "html", "br"]) => None,
                t => {
                    self.ensure_html();
                    self.mode = Mode::BeforeHead;
                    Some(t)
                }
            },
            Mode::BeforeHead => match t {
                Token::Text(s) => {
                    let (_, rest) = split_ws(&s);
                    if rest.is_empty() {
                        return None;
                    }
                    let rest = String::from(rest);
                    self.implied_head();
                    Some(Token::Text(rest))
                }
                Token::Comment(c) => {
                    self.insert_comment(c);
                    None
                }
                Token::Doctype(_) => None,
                Token::Start(tg) if tg.name == "html" => {
                    self.merge_attrs(self.html, &tg);
                    None
                }
                Token::Start(tg) if tg.name == "head" => {
                    if let Some((id, _)) = self.insert(&tg, true) {
                        self.head = Some(id);
                    }
                    self.mode = Mode::InHead;
                    None
                }
                Token::End(ref n) if !in_list(n, &["head", "body", "html", "br"]) => None,
                t => {
                    self.implied_head();
                    Some(t)
                }
            },
            Mode::InHead => match t {
                Token::Text(s) => {
                    let (_, rest) = split_ws(&s);
                    if rest.is_empty() {
                        return None;
                    }
                    let rest = String::from(rest);
                    self.leave_head();
                    Some(Token::Text(rest))
                }
                Token::Comment(c) => {
                    self.insert_comment(c);
                    None
                }
                Token::Doctype(_) => None,
                Token::Start(tg) if tg.name == "html" => {
                    self.merge_attrs(self.html, &tg);
                    None
                }
                Token::Start(tg) if tg.name == "head" => None,
                Token::Start(tg) if self.head_start(&tg, tok) => None,
                Token::End(ref n) if n == "head" => {
                    self.leave_head();
                    None
                }
                Token::End(ref n) if !in_list(n, &["body", "html", "br"]) => None,
                t => {
                    self.leave_head();
                    Some(t)
                }
            },
            Mode::AfterHead => match t {
                Token::Text(s) => {
                    let (_, rest) = split_ws(&s);
                    if rest.is_empty() {
                        return None;
                    }
                    let rest = String::from(rest);
                    self.implied_body();
                    Some(Token::Text(rest))
                }
                Token::Comment(c) => {
                    self.insert_comment(c);
                    None
                }
                Token::Doctype(_) => None,
                Token::Start(tg) if tg.name == "html" => {
                    self.merge_attrs(self.html, &tg);
                    None
                }
                Token::Start(tg) if tg.name == "body" => {
                    if let Some((id, _)) = self.insert(&tg, true) {
                        self.body = Some(id);
                    }
                    self.mode = Mode::InBody;
                    None
                }
                Token::Start(tg) if in_list(&tg.name, &["head", "frameset"]) => None,
                Token::Start(tg) if in_list(&tg.name, &["base", "basefont", "bgsound", "link", "meta", "noframes", "script", "style", "title"]) => {
                    if let Some(h) = self.head {
                        self.open.push(h);
                        self.head_start(&tg, tok);
                        self.open.retain(|&n| n != h);
                    }
                    None
                }
                Token::End(ref n) if !in_list(n, &["body", "html", "br"]) => None,
                t => {
                    self.implied_body();
                    Some(t)
                }
            },
            Mode::Text => {
                match t {
                    Token::Text(s) => {
                        let s = if skip { s.strip_prefix('\n').unwrap_or(&s) } else { &s };
                        if !s.is_empty() {
                            self.insert_text(s);
                        }
                    }
                    Token::End(_) => {
                        self.pop();
                        self.mode = self.orig_mode;
                    }
                    _ => {}
                }
                None
            }
            Mode::InBody => {
                if self.cur_is(&["colgroup"]) && !matches!(&t, Token::Start(tg) if tg.name == "col") {
                    self.pop();
                }
                self.in_body(t, tok, skip)
            }
        }
    }

    fn implied_head(&mut self) {
        if let Some((id, _)) = self.insert(&tag("head"), true) {
            self.head = Some(id);
        }
        self.mode = Mode::InHead;
    }

    fn leave_head(&mut self) {
        if let Some(h) = self.head {
            if let Some(i) = self.open.iter().position(|&n| n == h) {
                self.open.truncate(i);
            }
        }
        self.mode = Mode::AfterHead;
    }

    fn implied_body(&mut self) {
        if let Some((id, _)) = self.insert(&tag("body"), true) {
            self.body = Some(id);
        }
        self.mode = Mode::InBody;
    }

    /// Start tags handled by the "in head" rules; false if `tg` is not one.
    fn head_start(&mut self, tg: &Tag, tok: &mut Tokenizer) -> bool {
        match tg.name.as_str() {
            "base" | "basefont" | "bgsound" | "link" | "meta" => {
                self.insert(tg, false);
            }
            "title" => self.text_element(tg, tok, State::RcData),
            "style" | "noframes" | "script" => self.text_element(tg, tok, State::RawText),
            _ => return false,
        }
        true
    }

    /// Inserts an RCDATA/RAWTEXT element and switches to the text mode.
    fn text_element(&mut self, tg: &Tag, tok: &mut Tokenizer, state: State) {
        tok.set_state(state);
        if let Some((_, true)) = self.insert(tg, true) {
            if self.mode != Mode::Text {
                self.orig_mode = self.mode;
            }
            self.mode = Mode::Text;
        }
    }

    fn in_body(&mut self, t: Token, tok: &mut Tokenizer, skip_lf: bool) -> Option<Token> {
        let table_ctx = self.cur_is(TABLE_CTX);
        match t {
            Token::Text(s) => {
                let s = if skip_lf { s.strip_prefix('\n').unwrap_or(&s) } else { &s };
                if s.is_empty() {
                    return None;
                }
                if table_ctx {
                    if split_ws(s).1.is_empty() {
                        self.insert_text(s);
                        return None;
                    }
                    self.foster = true;
                }
                self.reconstruct();
                self.insert_text(s);
                self.foster = false;
                None
            }
            Token::Comment(c) => {
                self.insert_comment(c);
                None
            }
            Token::Doctype(_) | Token::Eof => None,
            Token::Start(tg) => {
                self.foster = table_ctx && !in_list(&tg.name, TABLE_STRUCT);
                let r = self.start_tag(tg, tok, table_ctx);
                self.foster = false;
                r
            }
            Token::End(name) => {
                self.foster = table_ctx && !in_list(&name, TABLE_STRUCT);
                self.end_tag(&name, tok);
                self.foster = false;
                None
            }
        }
    }

    fn start_tag(&mut self, mut tg: Tag, tok: &mut Tokenizer, table_ctx: bool) -> Option<Token> {
        let name = tg.name.clone();
        let n = name.as_str();
        match n {
            "html" => self.merge_attrs(self.html, &tg),
            "body" => self.merge_attrs(self.body, &tg),
            "head" | "frameset" => {}
            "base" | "basefont" | "bgsound" | "link" | "meta" | "title" | "style" | "script" | "noframes" => {
                self.head_start(&tg, tok);
            }
            _ if in_list(n, BLOCKS) => {
                self.close_p();
                self.insert(&tg, true);
            }
            _ if in_list(n, HEADINGS) => {
                self.close_p();
                if self.cur_is(HEADINGS) {
                    self.pop();
                }
                self.insert(&tg, true);
            }
            "pre" | "listing" => {
                self.close_p();
                self.insert(&tg, true);
                self.skip_lf = true;
            }
            "form" => {
                self.close_p();
                self.insert(&tg, true);
            }
            "li" | "dd" | "dt" => {
                let same: &[&str] = if n == "li" { &["li"] } else { &["dd", "dt"] };
                for i in (0..self.open.len()).rev() {
                    let node = self.name(self.open[i]);
                    if in_list(node, same) {
                        let node = String::from(node);
                        self.gen_implied(Some(&node));
                        self.pop_until(&[node.as_str()]);
                        break;
                    }
                    if in_list(node, SPECIAL) && !in_list(node, &["address", "div", "p"]) {
                        break;
                    }
                }
                self.close_p();
                self.insert(&tg, true);
            }
            "plaintext" => {
                self.close_p();
                self.insert(&tg, true);
                tok.set_state(State::PlainText);
            }
            "button" => {
                if self.in_scope(&["button"], Scope::Default) {
                    self.gen_implied(None);
                    self.pop_until(&["button"]);
                }
                self.reconstruct();
                self.insert(&tg, true);
            }
            "a" => {
                let start = self.afe.iter().rposition(|e| matches!(e, Fmt::Marker)).map_or(0, |i| i + 1);
                let old = (start..self.afe.len()).find_map(|i| match &self.afe[i] {
                    Fmt::El(id, t) if t.name == "a" => Some(*id),
                    _ => None,
                });
                if let Some(old) = old {
                    self.adopt("a");
                    if let Some(p) = self.afe_pos(old) {
                        self.afe.remove(p);
                    }
                    self.open.retain(|&x| x != old);
                }
                self.reconstruct();
                if let Some((id, true)) = self.insert(&tg, true) {
                    self.push_afe(id, &tg);
                }
            }
            "nobr" | "b" | "big" | "code" | "em" | "font" | "i" | "s" | "small" | "strike" | "strong" | "tt" | "u" => {
                self.reconstruct();
                if n == "nobr" && self.in_scope(&["nobr"], Scope::Default) {
                    self.adopt("nobr");
                    self.reconstruct();
                }
                if let Some((id, true)) = self.insert(&tg, true) {
                    self.push_afe(id, &tg);
                }
            }
            "applet" | "marquee" | "object" => {
                self.reconstruct();
                if let Some((_, true)) = self.insert(&tg, true) {
                    self.push_marker();
                }
            }
            "table" => {
                if table_ctx {
                    if self.in_scope(&["table"], Scope::Table) {
                        self.pop_until(&["table"]);
                        return Some(Token::Start(tg));
                    }
                    return None;
                }
                self.close_p();
                self.insert(&tg, true);
            }
            "area" | "br" | "embed" | "img" | "image" | "keygen" | "wbr" | "input" => {
                if n == "image" {
                    tg.name = String::from("img");
                }
                self.reconstruct();
                self.insert(&tg, false);
            }
            "param" | "source" | "track" => {
                self.insert(&tg, false);
            }
            "hr" => {
                self.close_p();
                self.insert(&tg, false);
            }
            "textarea" => {
                self.text_element(&tg, tok, State::RcData);
                self.skip_lf = true;
            }
            "xmp" | "iframe" | "noembed" => {
                if n == "xmp" {
                    self.close_p();
                }
                self.reconstruct();
                self.text_element(&tg, tok, State::RawText);
            }
            "optgroup" | "option" => {
                if self.cur_is(&["option"]) {
                    self.pop();
                }
                if n == "optgroup" && self.cur_is(&["optgroup"]) {
                    self.pop();
                }
                self.reconstruct();
                self.insert(&tg, true);
            }
            "select" => {
                if self.in_scope(&["select"], Scope::Default) {
                    self.pop_until(&["select"]);
                }
                self.reconstruct();
                self.insert(&tg, true);
            }
            "caption" | "colgroup" | "col" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" => {
                if !self.in_scope(&["table"], Scope::Table) {
                    return None;
                }
                match n {
                    "caption" | "colgroup" => {
                        self.close_cell();
                        self.pop_to_ctx(&["table"]);
                        if let Some((_, true)) = self.insert(&tg, true) {
                            if n == "caption" {
                                self.push_marker();
                            }
                        }
                    }
                    "col" => {
                        if !self.cur_is(&["colgroup"]) {
                            self.close_cell();
                            self.pop_to_ctx(&["table"]);
                            self.insert(&tag("colgroup"), true);
                        }
                        self.insert(&tg, false);
                    }
                    "tbody" | "thead" | "tfoot" => {
                        self.close_cell();
                        self.pop_to_ctx(&["table"]);
                        self.insert(&tg, true);
                    }
                    "tr" => {
                        self.close_cell();
                        self.pop_to_ctx(&["tbody", "thead", "tfoot", "table"]);
                        if self.cur_is(&["table"]) {
                            self.insert(&tag("tbody"), true);
                        }
                        self.insert(&tg, true);
                    }
                    _ => {
                        self.close_cell();
                        self.pop_to_ctx(&["tr", "tbody", "thead", "tfoot", "table"]);
                        if self.cur_is(&["table"]) {
                            self.insert(&tag("tbody"), true);
                        }
                        if self.cur_is(&["tbody", "thead", "tfoot"]) {
                            self.insert(&tag("tr"), true);
                        }
                        if let Some((_, true)) = self.insert(&tg, true) {
                            self.push_marker();
                        }
                    }
                }
            }
            _ => {
                self.reconstruct();
                let foreign = n == "svg" || n == "math" || self.open.iter().any(|&o| matches!(self.name(o), "svg" | "math"));
                self.insert(&tg, !(foreign && tg.self_closing));
            }
        }
        None
    }

    fn end_tag(&mut self, n: &str, tok: &mut Tokenizer) {
        match n {
            "body" | "html" => {}
            _ if in_list(n, BLOCK_ENDS) => {
                if self.in_scope(&[n], Scope::Default) {
                    self.gen_implied(None);
                    self.pop_until(&[n]);
                }
            }
            "form" => {
                if self.in_scope(&["form"], Scope::Default) {
                    self.gen_implied(None);
                    self.pop_until(&["form"]);
                }
            }
            "p" => {
                if !self.in_scope(&["p"], Scope::Button) {
                    self.insert(&tag("p"), true);
                }
                self.close_p();
            }
            "li" => {
                if self.in_scope(&["li"], Scope::ListItem) {
                    self.gen_implied(Some("li"));
                    self.pop_until(&["li"]);
                }
            }
            "dd" | "dt" => {
                if self.in_scope(&[n], Scope::Default) {
                    self.gen_implied(Some(n));
                    self.pop_until(&[n]);
                }
            }
            _ if in_list(n, HEADINGS) => {
                if self.in_scope(HEADINGS, Scope::Default) {
                    self.gen_implied(None);
                    self.pop_until(HEADINGS);
                }
            }
            _ if in_list(n, FORMATTING) => self.adopt(n),
            "applet" | "marquee" | "object" => {
                if self.in_scope(&[n], Scope::Default) {
                    self.gen_implied(None);
                    self.pop_until(&[n]);
                }
            }
            "br" => {
                self.start_tag(tag("br"), tok, false);
            }
            "table" | "tbody" | "thead" | "tfoot" | "tr" | "caption" => {
                if self.in_scope(&[n], Scope::Table) {
                    self.pop_until(&[n]);
                }
            }
            "td" | "th" => {
                if self.in_scope(&[n], Scope::Table) {
                    self.gen_implied(None);
                    self.pop_until(&[n]);
                }
            }
            "colgroup" | "col" => {}
            _ => self.any_other_end(n),
        }
    }

    /// Makes sure html, head and body exist.
    fn finish(&mut self) {
        if self.stopped && self.body.is_some() {
            return;
        }
        let saved = self.stopped;
        self.stopped = false;
        if self.ensure_html() {
            if self.head.is_none() {
                if let Some(id) = self.new_node(NodeData::Element { name: String::from("head"), attrs: Vec::new() }) {
                    let html = self.html.unwrap_or(0);
                    match self.doc.nodes[html].first_child {
                        Some(f) => self.doc.insert_before(html, id, f),
                        None => self.doc.append(html, id),
                    }
                    self.head = Some(id);
                }
            }
            if self.body.is_none() {
                if let Some(id) = self.new_node(NodeData::Element { name: String::from("body"), attrs: Vec::new() }) {
                    self.doc.append(self.html.unwrap_or(0), id);
                    self.body = Some(id);
                }
            }
        }
        self.stopped = saved;
    }
}
