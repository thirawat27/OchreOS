//! Selectors (Selectors Level 3 plus `:is()`/`:where()`/`:not()` with compound
//! arguments from Level 4): parsing, specificity and matching.

use alloc::string::String;
use alloc::vec::Vec;

use super::tokenizer::Tok;
use crate::dom::{Document, NodeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Eq,
    Includes,
    Dash,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Simple {
    Id(String),
    Class(String),
    Attr {
        name: String,
        op: AttrOp,
        value: String,
        ci: bool,
    },
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    /// `:nth-child(an+b)` (or `:nth-last-child` when `last`).
    Nth {
        a: i32,
        b: i32,
        last: bool,
    },
    Root,
    Empty,
    Link,
    Checked,
    Disabled,
    Enabled,
    /// Valid but never matches here: `:hover`, `:focus`, pseudo-elements, ...
    Never,
    Not(Vec<Compound>),
    Is(Vec<Compound>),
    /// Like `Is` with zero specificity.
    Where(Vec<Compound>),
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Compound {
    /// Lowercase type selector; `None` for `*` or no type.
    pub tag: Option<String>,
    pub items: Vec<Simple>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comb {
    Descendant,
    Child,
    Next,
    Later,
}

/// A complex selector stored right to left: `parts[0]` is the subject and
/// `combs[i]` joins `parts[i]` to `parts[i + 1]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    pub parts: Vec<Compound>,
    pub combs: Vec<Comb>,
    /// Specificity packed as `a << 16 | b << 8 | c` (each part saturated at 255).
    pub spec: u32,
}

fn pack(a: u32, b: u32, c: u32) -> u32 {
    a.min(255) << 16 | b.min(255) << 8 | c.min(255)
}

fn compound_spec(c: &Compound) -> (u32, u32, u32) {
    let (mut a, mut b, mut cc) = (0, 0, c.tag.is_some() as u32);
    for s in &c.items {
        match s {
            Simple::Id(_) => a += 1,
            Simple::Not(l) | Simple::Is(l) => {
                let m = l.iter().map(compound_spec).max().unwrap_or((0, 0, 0));
                a += m.0;
                b += m.1;
                cc += m.2;
            }
            Simple::Where(_) => {}
            _ => b += 1,
        }
    }
    (a, b, cc)
}

// ---- parsing ----

struct P<'a> {
    t: &'a [Tok],
    i: usize,
}

impl P<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(Tok::Ws)) {
            self.i += 1;
        }
    }
}

/// Parses a selector list; `None` if any selector in it is invalid (the whole rule is dropped).
pub fn parse_list(toks: &[Tok], max_len: usize) -> Option<Vec<Selector>> {
    let mut out = Vec::new();
    for part in split_commas(toks) {
        out.push(parse_complex(part, max_len)?);
    }
    Some(out)
}

fn parse_complex(toks: &[Tok], max_len: usize) -> Option<Selector> {
    let mut p = P { t: toks, i: 0 };
    let mut parts = Vec::new();
    let mut combs = Vec::new();
    p.skip_ws();
    loop {
        let c = parse_compound(&mut p, true)?;
        parts.push(c);
        if parts.len() > max_len {
            return None;
        }
        let had_ws = matches!(p.peek(), Some(Tok::Ws));
        p.skip_ws();
        let comb = match p.peek() {
            None => break,
            Some(Tok::Delim('>')) => Comb::Child,
            Some(Tok::Delim('+')) => Comb::Next,
            Some(Tok::Delim('~')) => Comb::Later,
            _ if had_ws => Comb::Descendant,
            _ => return None,
        };
        if comb != Comb::Descendant {
            p.i += 1;
            p.skip_ws();
        }
        combs.push(comb);
    }
    parts.reverse();
    combs.reverse();
    let (mut a, mut b, mut c) = (0, 0, 0);
    for part in &parts {
        let s = compound_spec(part);
        a += s.0;
        b += s.1;
        c += s.2;
    }
    Some(Selector { parts, combs, spec: pack(a, b, c) })
}

fn tok_text(t: &Tok, s: &mut String) {
    use core::fmt::Write;
    match t {
        Tok::Number(v, _) => {
            // `n+1` tokenizes as `n` then `+1`: keep the sign.
            if s.ends_with('n') && *v >= 0.0 {
                s.push('+');
            }
            let _ = write!(s, "{}", *v as i64);
        }
        Tok::Dimension(v, u) => {
            let _ = write!(s, "{}{}", *v as i64, u);
        }
        Tok::Ident(i) => s.push_str(&i.to_ascii_lowercase()),
        Tok::Delim(c) => s.push(*c),
        _ => s.push('?'),
    }
}

/// `an+b` from its tokens.
fn parse_nth(toks: &[Tok]) -> Option<(i32, i32)> {
    let mut s = String::new();
    for t in toks {
        if !t.is_ws() {
            tok_text(t, &mut s);
        }
    }
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let num = |x: &str| -> Option<i32> {
        if x.is_empty() || x.len() > 9 {
            return None;
        }
        x.parse::<i32>().ok()
    };
    match s.find('n') {
        None => Some((0, num(s.strip_prefix('+').unwrap_or(&s))?)),
        Some(k) => {
            let a = match &s[..k] {
                "" | "+" => 1,
                "-" => -1,
                x => num(x.strip_prefix('+').unwrap_or(x))?,
            };
            let rest = &s[k + 1..];
            let b = match rest {
                "" => 0,
                _ if rest.starts_with('+') => num(&rest[1..])?,
                _ if rest.starts_with('-') => -num(&rest[1..])?,
                _ => return None,
            };
            Some((a, b))
        }
    }
}

/// Tokens of a function's arguments: `p.i` is just after the function token;
/// returns them and moves past the matching `)`.
fn fn_args<'a>(p: &mut P<'a>) -> Option<&'a [Tok]> {
    let start = p.i;
    let mut depth = 1usize;
    while let Some(t) = p.t.get(p.i) {
        match t {
            Tok::Function(_) | Tok::LParen => depth += 1,
            Tok::RParen => {
                depth -= 1;
                if depth == 0 {
                    let a = &p.t[start..p.i];
                    p.i += 1;
                    return Some(a);
                }
            }
            _ => {}
        }
        p.i += 1;
    }
    None
}

/// Splits at commas outside parentheses.
fn split_commas(toks: &[Tok]) -> Vec<&[Tok]> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, t) in toks.iter().enumerate() {
        match t {
            Tok::Function(_) | Tok::LParen | Tok::LBracket => depth += 1,
            Tok::RParen | Tok::RBracket => depth = depth.saturating_sub(1),
            Tok::Comma if depth == 0 => {
                out.push(&toks[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&toks[start..]);
    out
}

fn compound_list(toks: &[Tok]) -> Option<Vec<Compound>> {
    let mut v = Vec::new();
    for part in split_commas(toks) {
        let mut q = P { t: part, i: 0 };
        q.skip_ws();
        let c = parse_compound(&mut q, false)?;
        q.skip_ws();
        if q.i != part.len() {
            return None;
        }
        v.push(c);
    }
    Some(v)
}

/// One compound selector. `top` is false inside `:not()`/`:is()` (they do not nest).
fn parse_compound(p: &mut P, top: bool) -> Option<Compound> {
    let mut c = Compound::default();
    let mut any = false;
    match p.peek() {
        Some(Tok::Ident(n)) => {
            c.tag = Some(n.to_ascii_lowercase());
            p.i += 1;
            any = true;
        }
        Some(Tok::Delim('*')) => {
            p.i += 1;
            any = true;
        }
        _ => {}
    }
    if matches!(p.peek(), Some(Tok::Delim('|'))) {
        return None;
    }
    loop {
        match p.peek() {
            Some(Tok::Hash(h, true)) => {
                c.items.push(Simple::Id(h.clone()));
                p.i += 1;
            }
            Some(Tok::Delim('.')) => {
                p.i += 1;
                match p.peek() {
                    Some(Tok::Ident(n)) => c.items.push(Simple::Class(n.clone())),
                    _ => return None,
                }
                p.i += 1;
            }
            Some(Tok::LBracket) => {
                p.i += 1;
                c.items.push(parse_attr(p)?);
            }
            Some(Tok::Colon) => {
                p.i += 1;
                let element = matches!(p.peek(), Some(Tok::Colon));
                if element {
                    p.i += 1;
                }
                let s = match p.peek()?.clone() {
                    Tok::Ident(n) => {
                        p.i += 1;
                        pseudo_ident(&n.to_ascii_lowercase(), element)?
                    }
                    Tok::Function(f) => {
                        p.i += 1;
                        let args = fn_args(p)?;
                        let f = f.to_ascii_lowercase();
                        if element {
                            return None;
                        }
                        match f.as_str() {
                            "not" if top => Simple::Not(compound_list(args)?),
                            "is" | "matches" | "-webkit-any" if top => Simple::Is(compound_list(args)?),
                            "where" if top => Simple::Where(compound_list(args)?),
                            "nth-child" | "nth-last-child" => {
                                let (a, b) = parse_nth(args)?;
                                Simple::Nth { a, b, last: f == "nth-last-child" }
                            }
                            "nth-of-type" | "nth-last-of-type" => {
                                parse_nth(args)?;
                                Simple::Never
                            }
                            "lang" | "dir" | "has" | "host" | "host-context" => Simple::Never,
                            _ => return None,
                        }
                    }
                    _ => return None,
                };
                c.items.push(s);
            }
            _ => break,
        }
        any = true;
    }
    if !any {
        return None;
    }
    Some(c)
}

fn pseudo_ident(n: &str, element: bool) -> Option<Simple> {
    let pe = matches!(n, "before" | "after" | "first-line" | "first-letter");
    if element {
        return match n {
            "before" | "after" | "first-line" | "first-letter" | "marker" | "placeholder" | "selection" | "backdrop" | "file-selector-button" => {
                Some(Simple::Never)
            }
            _ => None,
        };
    }
    Some(match n {
        _ if pe => Simple::Never,
        "first-child" => Simple::FirstChild,
        "last-child" => Simple::LastChild,
        "only-child" => Simple::OnlyChild,
        "first-of-type" => Simple::FirstOfType,
        "last-of-type" => Simple::LastOfType,
        "root" => Simple::Root,
        "empty" => Simple::Empty,
        "link" | "any-link" => Simple::Link,
        "checked" => Simple::Checked,
        "disabled" => Simple::Disabled,
        "enabled" => Simple::Enabled,
        "visited" | "hover" | "active" | "focus" | "focus-within" | "focus-visible" | "target" | "only-of-type" | "default" | "indeterminate" | "invalid"
        | "valid" | "required" | "optional" | "read-only" | "read-write" | "placeholder-shown" | "autofill" | "fullscreen" | "modal" | "defined" | "scope"
        | "playing" | "paused" | "open" | "closed" | "popover-open" | "user-invalid" | "user-valid" | "in-range" | "out-of-range" | "target-within" => {
            Simple::Never
        }
        _ => return None,
    })
}

fn parse_attr(p: &mut P) -> Option<Simple> {
    p.skip_ws();
    let name = match p.peek()? {
        Tok::Ident(n) => n.to_ascii_lowercase(),
        _ => return None,
    };
    p.i += 1;
    p.skip_ws();
    let op = match p.peek()? {
        Tok::RBracket => {
            p.i += 1;
            return Some(Simple::Attr { name, op: AttrOp::Exists, value: String::new(), ci: false });
        }
        Tok::Delim('=') => AttrOp::Eq,
        Tok::Delim(c @ ('~' | '|' | '^' | '$' | '*')) => {
            let op = match c {
                '~' => AttrOp::Includes,
                '|' => AttrOp::Dash,
                '^' => AttrOp::Prefix,
                '$' => AttrOp::Suffix,
                _ => AttrOp::Substring,
            };
            p.i += 1;
            if p.peek()? != &Tok::Delim('=') {
                return None;
            }
            op
        }
        _ => return None,
    };
    p.i += 1;
    p.skip_ws();
    let value = match p.peek()? {
        Tok::Ident(v) | Tok::Str(v) => v.clone(),
        _ => return None,
    };
    p.i += 1;
    p.skip_ws();
    let mut ci = false;
    if let Some(Tok::Ident(f)) = p.peek() {
        if f.eq_ignore_ascii_case("i") {
            ci = true;
        } else if !f.eq_ignore_ascii_case("s") {
            return None;
        }
        p.i += 1;
        p.skip_ws();
    }
    if p.peek()? != &Tok::RBracket {
        return None;
    }
    p.i += 1;
    Some(Simple::Attr { name, op, value, ci })
}

// ---- matching ----

/// Document data the matcher needs: element index among element siblings,
/// counted from the start and from the end.
pub struct MatchCtx<'a> {
    pub doc: &'a Document,
    pub index: Vec<u32>,
    pub rindex: Vec<u32>,
    /// Matching steps taken so far.
    pub work: core::cell::Cell<u64>,
}

impl<'a> MatchCtx<'a> {
    pub fn new(doc: &'a Document) -> Self {
        let n = doc.nodes.len();
        let mut index = alloc::vec![u32::MAX; n];
        let mut rindex = alloc::vec![u32::MAX; n];
        for p in 0..n {
            let mut k = 0u32;
            let mut c = doc.nodes[p].first_child;
            while let Some(x) = c {
                if doc.tag(x).is_some() {
                    index[x] = k;
                    k += 1;
                }
                c = doc.nodes[x].next_sibling;
            }
            let mut k = 0u32;
            let mut c = doc.nodes[p].last_child;
            while let Some(x) = c {
                if doc.tag(x).is_some() {
                    rindex[x] = k;
                    k += 1;
                }
                c = doc.nodes[x].prev_sibling;
            }
        }
        MatchCtx { doc, index, rindex, work: core::cell::Cell::new(0) }
    }

    fn parent_el(&self, e: NodeId) -> Option<NodeId> {
        let p = self.doc.nodes[e].parent?;
        self.doc.tag(p).map(|_| p)
    }

    fn prev_el(&self, e: NodeId) -> Option<NodeId> {
        let mut c = self.doc.nodes[e].prev_sibling;
        while let Some(x) = c {
            if self.doc.tag(x).is_some() {
                return Some(x);
            }
            c = self.doc.nodes[x].prev_sibling;
        }
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum M {
    Yes,
    /// Failed here; another element for an earlier part may still match.
    RetrySibling,
    /// Failed; only a different ancestor (through a descendant combinator) can help.
    RetryAncestor,
    /// Failed; nothing can help.
    No,
}

/// Steps through `~` siblings allowed per match (bounds hostile pages).
const SIBLING_BUDGET: u32 = 256;

pub fn matches(ctx: &MatchCtx, sel: &Selector, el: NodeId) -> bool {
    let mut budget = SIBLING_BUDGET;
    match_from(ctx, sel, 0, el, &mut budget) == M::Yes
}

fn match_from(ctx: &MatchCtx, sel: &Selector, i: usize, el: NodeId, budget: &mut u32) -> M {
    ctx.work.set(ctx.work.get().saturating_add(1));
    if !compound_matches(ctx, &sel.parts[i], el) {
        return M::RetrySibling;
    }
    if i + 1 == sel.parts.len() {
        return M::Yes;
    }
    let comb = sel.combs[i];
    let mut cand = match comb {
        Comb::Descendant | Comb::Child => ctx.parent_el(el),
        Comb::Next | Comb::Later => ctx.prev_el(el),
    };
    loop {
        let Some(e) = cand else {
            return match comb {
                Comb::Descendant | Comb::Child => M::No,
                _ => M::RetryAncestor,
            };
        };
        let r = match_from(ctx, sel, i + 1, e, budget);
        if r == M::Yes || r == M::No {
            return r;
        }
        match comb {
            Comb::Child => return M::RetryAncestor,
            Comb::Next => return r,
            Comb::Later => {
                if r == M::RetryAncestor {
                    return r;
                }
                if *budget == 0 {
                    return M::No;
                }
                *budget -= 1;
                cand = ctx.prev_el(e);
            }
            Comb::Descendant => cand = ctx.parent_el(e),
        }
    }
}

fn class_has(list: &str, c: &str) -> bool {
    list.split_ascii_whitespace().any(|w| w == c)
}

fn attr_match(v: &str, op: AttrOp, want: &str, ci: bool) -> bool {
    let eq = |a: &str, b: &str| if ci { a.eq_ignore_ascii_case(b) } else { a == b };
    match op {
        AttrOp::Exists => true,
        AttrOp::Eq => eq(v, want),
        AttrOp::Includes => !want.is_empty() && !want.contains(|c: char| c.is_ascii_whitespace()) && v.split_ascii_whitespace().any(|w| eq(w, want)),
        AttrOp::Dash => {
            eq(v, want) || (v.len() > want.len() && v.is_char_boundary(want.len()) && eq(&v[..want.len()], want) && v.as_bytes()[want.len()] == b'-')
        }
        AttrOp::Prefix => !want.is_empty() && v.len() >= want.len() && v.is_char_boundary(want.len()) && eq(&v[..want.len()], want),
        AttrOp::Suffix => {
            let k = v.len().wrapping_sub(want.len());
            !want.is_empty() && v.len() >= want.len() && v.is_char_boundary(k) && eq(&v[k..], want)
        }
        AttrOp::Substring => {
            if want.is_empty() {
                false
            } else if ci {
                v.to_ascii_lowercase().contains(&want.to_ascii_lowercase())
            } else {
                v.contains(want)
            }
        }
    }
}

fn nth(a: i32, b: i32, pos: u32) -> bool {
    // pos is 1-based; match if pos = a*n + b for some n >= 0.
    let (a, b, pos) = (a as i64, b as i64, pos as i64);
    if a == 0 {
        return pos == b;
    }
    let d = pos - b;
    d % a == 0 && d / a >= 0
}

/// Elements of the same type before (or after) `e`, at most a bounded scan.
fn same_type_sibling(ctx: &MatchCtx, e: NodeId, forward: bool) -> bool {
    let name = ctx.doc.tag(e);
    let mut c = if forward { ctx.doc.nodes[e].next_sibling } else { ctx.doc.nodes[e].prev_sibling };
    let mut steps = 0;
    while let Some(x) = c {
        if ctx.doc.tag(x) == name {
            return true;
        }
        steps += 1;
        if steps > SIBLING_BUDGET {
            return true;
        }
        c = if forward { ctx.doc.nodes[x].next_sibling } else { ctx.doc.nodes[x].prev_sibling };
    }
    false
}

pub fn compound_matches(ctx: &MatchCtx, c: &Compound, e: NodeId) -> bool {
    let doc = ctx.doc;
    let Some(name) = doc.tag(e) else { return false };
    if let Some(t) = &c.tag {
        if t != name {
            return false;
        }
    }
    for s in &c.items {
        let ok = match s {
            Simple::Id(id) => doc.attr(e, "id") == Some(id.as_str()),
            Simple::Class(cl) => doc.attr(e, "class").is_some_and(|l| class_has(l, cl)),
            Simple::Attr { name: an, op, value, ci } => {
                let ci = *ci || (an == "type" && *op == AttrOp::Eq);
                doc.attr(e, an).is_some_and(|v| attr_match(v, *op, value, ci))
            }
            Simple::FirstChild => ctx.index[e] == 0,
            Simple::LastChild => ctx.rindex[e] == 0,
            Simple::OnlyChild => ctx.index[e] == 0 && ctx.rindex[e] == 0,
            Simple::FirstOfType => !same_type_sibling(ctx, e, false),
            Simple::LastOfType => !same_type_sibling(ctx, e, true),
            Simple::Nth { a, b, last } => {
                let i = if *last { ctx.rindex[e] } else { ctx.index[e] };
                i != u32::MAX && nth(*a, *b, i + 1)
            }
            Simple::Root => doc.nodes[e].parent == Some(0),
            Simple::Empty => doc.children(e).all(|k| match &doc.nodes[k].data {
                crate::dom::NodeData::Element { .. } => false,
                crate::dom::NodeData::Text(t) => t.is_empty(),
                _ => true,
            }),
            Simple::Link => matches!(name, "a" | "area" | "link") && doc.attr(e, "href").is_some(),
            Simple::Checked => matches!(name, "input" | "option") && (doc.attr(e, "checked").is_some() || doc.attr(e, "selected").is_some()),
            Simple::Disabled => matches!(name, "input" | "button" | "select" | "textarea" | "option" | "fieldset") && doc.attr(e, "disabled").is_some(),
            Simple::Enabled => matches!(name, "input" | "button" | "select" | "textarea" | "option" | "fieldset") && doc.attr(e, "disabled").is_none(),
            Simple::Never => false,
            Simple::Not(l) => !l.iter().any(|x| compound_matches_leaf(ctx, x, e)),
            Simple::Is(l) | Simple::Where(l) => l.iter().any(|x| compound_matches_leaf(ctx, x, e)),
        };
        if !ok {
            return false;
        }
    }
    true
}

/// Compounds inside `:not()`/`:is()` cannot nest those again, so this stays shallow.
fn compound_matches_leaf(ctx: &MatchCtx, c: &Compound, e: NodeId) -> bool {
    if c.items.iter().any(|s| matches!(s, Simple::Not(_) | Simple::Is(_) | Simple::Where(_))) {
        return false;
    }
    compound_matches(ctx, c, e)
}
