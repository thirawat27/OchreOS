//! CSS: tokenizer, style sheet parser with error recovery (CSS Syntax Level 3,
//! "Parsing"), selectors, values, properties and the user-agent style sheet.

pub mod props;
pub mod selector;
pub mod tokenizer;
pub mod ua;
pub mod values;

use alloc::string::String;
use alloc::vec::Vec;

use crate::Limits;
use props::{Decl, parse_declaration};
use selector::Selector;
use tokenizer::{Tok, tokenize};

/// A style rule: selectors, declarations and the `@media` block it sits in.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub decls: Vec<Decl>,
    /// Index into [`Stylesheet::media`], if inside `@media`.
    pub media: Option<usize>,
}

/// One media query: `[not|only] type and (feature) and ...`.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaQuery {
    pub not: bool,
    /// The media type matches the screen (`all`, `screen` or none given).
    pub type_ok: bool,
    pub conds: Vec<MediaCond>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediaCond {
    MinWidth(f32),
    MaxWidth(f32),
    /// Strict forms of the range syntax: `width > N`, `width < N`.
    GtWidth(f32),
    LtWidth(f32),
    MinHeight(f32),
    MaxHeight(f32),
    Const(bool),
}

/// A comma-separated media query list, nested in `parent` if any.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaList {
    pub queries: Vec<MediaQuery>,
    pub parent: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    pub media: Vec<MediaList>,
    /// URLs of `@import` rules (not resolved), in order.
    pub imports: Vec<String>,
}

/// Viewport height assumed for `height` media features.
pub const ASSUMED_VIEWPORT_H: f32 = 768.0;

impl MediaQuery {
    pub fn matches(&self, w: f32, h: f32) -> bool {
        let ok = self.type_ok
            && self.conds.iter().all(|c| match *c {
                MediaCond::MinWidth(v) => w >= v,
                MediaCond::MaxWidth(v) => w <= v,
                MediaCond::GtWidth(v) => w > v,
                MediaCond::LtWidth(v) => w < v,
                MediaCond::MinHeight(v) => h >= v,
                MediaCond::MaxHeight(v) => h <= v,
                MediaCond::Const(b) => b,
            });
        ok != self.not
    }
}

impl Stylesheet {
    /// Whether the `@media` list `m` (and its parents) match a viewport.
    pub fn media_matches(&self, m: Option<usize>, w: f32, h: f32) -> bool {
        let mut cur = m;
        let mut guard = 0;
        while let Some(i) = cur {
            let Some(l) = self.media.get(i) else { return false };
            if !l.queries.iter().any(|q| q.matches(w, h)) {
                return false;
            }
            cur = l.parent;
            guard += 1;
            if guard > 64 {
                return false;
            }
        }
        true
    }
}

/// Parses a style sheet with the default limits.
pub fn parse_stylesheet(src: &str) -> Stylesheet {
    parse_stylesheet_with(src, &Limits::default())
}

/// Nested `@media` blocks followed; deeper ones are skipped.
const MAX_MEDIA_NESTING: usize = 16;

/// Index just past the block or function opened at `toks[i]` (matched with
/// nesting; unclosed blocks end at the end of input).
fn skip_block(toks: &[Tok], mut i: usize) -> usize {
    let mut stack: Vec<u8> = Vec::new();
    while i < toks.len() {
        match &toks[i] {
            Tok::LBrace => stack.push(b'}'),
            Tok::LBracket => stack.push(b']'),
            Tok::LParen | Tok::Function(_) => stack.push(b')'),
            t @ (Tok::RBrace | Tok::RBracket | Tok::RParen) => {
                let want = match t {
                    Tok::RBrace => b'}',
                    Tok::RBracket => b']',
                    _ => b')',
                };
                if stack.last() == Some(&want) {
                    stack.pop();
                }
            }
            _ => {}
        }
        i += 1;
        if stack.is_empty() {
            return i;
        }
    }
    i
}

/// From `i`, the index of the first top-level token in `stop` (or the end).
fn find_top(toks: &[Tok], mut i: usize, stop: impl Fn(&Tok) -> bool) -> usize {
    while i < toks.len() {
        let t = &toks[i];
        if stop(t) {
            return i;
        }
        match t {
            Tok::LBrace | Tok::LBracket | Tok::LParen | Tok::Function(_) => i = skip_block(toks, i),
            _ => i += 1,
        }
    }
    i
}

pub fn parse_stylesheet_with(src: &str, limits: &Limits) -> Stylesheet {
    let src = crate::truncate_str(src, limits.max_input);
    let toks = tokenize(src);
    let mut sheet = Stylesheet::default();
    // Open @media blocks: (media index or None for a skipped block).
    let mut stack: Vec<Option<usize>> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            Tok::Ws | Tok::Cdo | Tok::Cdc | Tok::Semicolon => i += 1,
            Tok::RBrace => {
                stack.pop();
                i += 1;
            }
            Tok::AtKeyword(name) => {
                let name = name.to_ascii_lowercase();
                let end = find_top(&toks, i + 1, |t| matches!(t, Tok::Semicolon | Tok::LBrace | Tok::RBrace));
                let prelude = &toks[i + 1..end];
                match toks.get(end) {
                    Some(Tok::LBrace) if name == "media" && stack.len() < MAX_MEDIA_NESTING => {
                        let parent = stack.iter().rev().find_map(|m| *m);
                        sheet.media.push(MediaList { queries: parse_media_list(prelude), parent });
                        stack.push(Some(sheet.media.len() - 1));
                        i = end + 1;
                    }
                    Some(Tok::LBrace) if matches!(name.as_str(), "supports" | "layer" | "document" | "-moz-document") && stack.len() < MAX_MEDIA_NESTING => {
                        // Rules inside are used as if the condition held.
                        stack.push(stack.last().copied().flatten());
                        i = end + 1;
                    }
                    Some(Tok::LBrace) => i = skip_block(&toks, end),
                    Some(Tok::RBrace) => i = end,
                    _ => {
                        if name == "import" {
                            if let Some(u) = prelude.iter().find_map(|t| match t {
                                Tok::Url(u) | Tok::Str(u) => Some(u.clone()),
                                _ => None,
                            }) {
                                sheet.imports.push(u);
                            }
                        }
                        i = end + 1;
                    }
                }
            }
            _ => {
                let nested = !stack.is_empty();
                let end = find_top(&toks, i, |t| matches!(t, Tok::LBrace) || (nested && matches!(t, Tok::RBrace)));
                if end >= toks.len() {
                    break;
                }
                if toks[end] == Tok::RBrace {
                    // The enclosing block ends before this rule got a body.
                    i = end;
                    continue;
                }
                let block_end = skip_block(&toks, end);
                let body_end = if matches!(toks.get(block_end.wrapping_sub(1)), Some(Tok::RBrace)) && block_end - 1 > end { block_end - 1 } else { block_end };
                let prelude = &toks[i..end];
                if sheet.rules.len() < limits.max_css_rules {
                    if let Some(sel) = selector::parse_list(values::trim(prelude), limits.max_selector_len) {
                        let decls = parse_decl_list(&toks[end + 1..body_end.max(end + 1)]);
                        if !decls.is_empty() {
                            let media = stack.iter().rev().find_map(|m| *m);
                            // A skipped (deeply nested) block has no entry: its rules are dropped.
                            if stack.len() < MAX_MEDIA_NESTING {
                                sheet.rules.push(Rule { selectors: sel, decls, media });
                            }
                        }
                    }
                }
                i = block_end;
            }
        }
    }
    sheet
}

/// Parses the contents of a declaration block (or a `style` attribute).
pub fn parse_decl_list(toks: &[Tok]) -> Vec<Decl> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            Tok::Ws | Tok::Semicolon => i += 1,
            Tok::Ident(name) => {
                let end = find_top(toks, i, |t| matches!(t, Tok::Semicolon));
                let decl = &toks[i + 1..end];
                let mut j = 0;
                while j < decl.len() && decl[j].is_ws() {
                    j += 1;
                }
                if decl.get(j) == Some(&Tok::Colon) && !name.starts_with("--") {
                    let mut value = values::trim(&decl[j + 1..]);
                    let mut important = false;
                    if let [rest @ .., Tok::Delim('!'), Tok::Ident(imp)] | [rest @ .., Tok::Delim('!'), Tok::Ws, Tok::Ident(imp)] = value {
                        if imp.eq_ignore_ascii_case("important") {
                            important = true;
                            value = values::trim(rest);
                        }
                    }
                    // A nested block in a value makes it invalid.
                    if !value.iter().any(|t| matches!(t, Tok::LBrace | Tok::BadStr | Tok::BadUrl)) {
                        parse_declaration(&name.to_ascii_lowercase(), value, important, &mut out);
                    }
                }
                i = end + 1;
            }
            _ => {
                // Not a declaration (a nested rule, an at-rule): skip to `;` or past a block.
                let end = find_top(toks, i, |t| matches!(t, Tok::Semicolon | Tok::LBrace));
                i = if matches!(toks.get(end), Some(Tok::LBrace)) { skip_block(toks, end) } else { end + 1 };
            }
        }
    }
    out
}

/// Parses `style="..."` contents.
pub fn parse_declarations(src: &str) -> Vec<Decl> {
    let src = crate::truncate_str(src, Limits::default().max_input);
    parse_decl_list(&tokenize(src))
}

fn media_len(t: &[Tok]) -> Option<f32> {
    let t = values::trim(t);
    match t {
        [Tok::Dimension(v, u)] => {
            let v = values::clampf(*v);
            match u.as_str() {
                "px" => Some(v),
                "em" | "rem" => Some(v * 16.0),
                "pt" => Some(v * 4.0 / 3.0),
                _ => None,
            }
        }
        [Tok::Number(v, _)] if *v == 0.0 => Some(0.0),
        _ => None,
    }
}

/// One `( ... )` media feature.
fn media_feature(t: &[Tok]) -> MediaCond {
    let t = values::trim(t);
    let colon = t.iter().position(|x| *x == Tok::Colon);
    if let Some(c) = colon {
        let name = match values::trim(&t[..c]) {
            [Tok::Ident(n)] => n.to_ascii_lowercase(),
            _ => return MediaCond::Const(false),
        };
        let val = &t[c + 1..];
        let l = media_len(val);
        let id = match values::trim(val) {
            [Tok::Ident(v)] => Some(v.to_ascii_lowercase()),
            _ => None,
        };
        return match (name.as_str(), l) {
            ("min-width", Some(v)) => MediaCond::MinWidth(v),
            ("max-width", Some(v)) => MediaCond::MaxWidth(v),
            ("min-device-width", Some(v)) => MediaCond::MinWidth(v),
            ("max-device-width", Some(v)) => MediaCond::MaxWidth(v),
            ("min-height", Some(v)) => MediaCond::MinHeight(v),
            ("max-height", Some(v)) => MediaCond::MaxHeight(v),
            _ => match (name.as_str(), id.as_deref()) {
                ("prefers-color-scheme", Some("light")) => MediaCond::Const(true),
                ("prefers-reduced-motion", Some("no-preference")) => MediaCond::Const(true),
                ("prefers-contrast", Some("no-preference")) => MediaCond::Const(true),
                ("orientation", Some("landscape")) => MediaCond::Const(true),
                ("hover", Some("none")) | ("pointer", Some("fine")) | ("any-pointer", Some("fine")) => MediaCond::Const(true),
                ("scripting", Some("none")) => MediaCond::Const(true),
                _ => MediaCond::Const(false),
            },
        };
    }
    // Range syntax: `width >= 600px`, `600px < width`, ...
    let parts: Vec<&Tok> = t.iter().filter(|x| !x.is_ws()).collect();
    let op_at = parts.iter().position(|x| matches!(x, Tok::Delim('<' | '>')));
    if let Some(k) = op_at {
        let ch = match parts[k] {
            Tok::Delim(c) => *c,
            _ => '?',
        };
        let eq = parts.get(k + 1) == Some(&&Tok::Delim('='));
        let rhs_at = k + 1 + eq as usize;
        let lhs = &parts[..k];
        let rhs = &parts[rhs_at.min(parts.len())..];
        let is_width = |s: &[&Tok]| matches!(s, [Tok::Ident(n)] if n.eq_ignore_ascii_case("width"));
        let val = |s: &[&Tok]| -> Option<f32> {
            match s {
                [x] => media_len(core::slice::from_ref(*x)),
                _ => None,
            }
        };
        let (gt, v) = if is_width(lhs) {
            (ch == '>', val(rhs))
        } else if is_width(rhs) {
            (ch == '<', val(lhs))
        } else {
            return MediaCond::Const(false);
        };
        let Some(v) = v else { return MediaCond::Const(false) };
        return match (gt, eq) {
            (true, true) => MediaCond::MinWidth(v),
            (true, false) => MediaCond::GtWidth(v),
            (false, true) => MediaCond::MaxWidth(v),
            (false, false) => MediaCond::LtWidth(v),
        };
    }
    match t {
        [Tok::Ident(n)] if matches!(n.to_ascii_lowercase().as_str(), "color" | "hover" | "pointer" | "any-hover" | "any-pointer") => {
            MediaCond::Const(n.eq_ignore_ascii_case("color"))
        }
        _ => MediaCond::Const(false),
    }
}

pub fn parse_media_list(t: &[Tok]) -> Vec<MediaQuery> {
    let mut out = Vec::new();
    if values::trim(t).is_empty() {
        out.push(MediaQuery { not: false, type_ok: true, conds: Vec::new() });
        return out;
    }
    for q in t.split(|x| *x == Tok::Comma) {
        let mut mq = MediaQuery { not: false, type_ok: true, conds: Vec::new() };
        let mut i = 0;
        let mut first = true;
        let mut bad = false;
        while i < q.len() {
            match &q[i] {
                Tok::Ws => i += 1,
                Tok::Ident(w) => {
                    let w = w.to_ascii_lowercase();
                    match w.as_str() {
                        "not" if first => mq.not = true,
                        "only" if first => {}
                        "and" if !first => {}
                        "all" | "screen" => {}
                        "print" | "speech" | "tv" | "projection" | "handheld" | "aural" | "braille" | "embossed" | "tty" => mq.type_ok = false,
                        _ => bad = true,
                    }
                    first = false;
                    i += 1;
                }
                Tok::LParen => {
                    let end = skip_block(q, i);
                    let inner_end = if end > i + 1 && q.get(end - 1) == Some(&Tok::RParen) { end - 1 } else { end };
                    mq.conds.push(media_feature(&q[i + 1..inner_end]));
                    first = false;
                    i = end;
                }
                _ => {
                    bad = true;
                    i += 1;
                }
            }
        }
        if bad {
            // An unknown query is "not all".
            mq = MediaQuery { not: false, type_ok: false, conds: Vec::new() };
        }
        out.push(mq);
    }
    out
}
