//! Supported properties: parsing declared values and expanding shorthands
//! into longhands.

use alloc::vec::Vec;

use super::tokenizer::Tok;
use super::values::{Color, Len, clampf, length, parse_color, trim};

macro_rules! props {
    ($($p:ident),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub enum Prop { $($p),* }
        pub const ALL_PROPS: &[Prop] = &[$(Prop::$p),*];
    };
}

props!(
    Display,
    Color,
    BackgroundColor,
    FontSize,
    FontWeight,
    FontStyle,
    FontFamily,
    TextAlign,
    TextDecoration,
    TextTransform,
    LineHeight,
    Width,
    Height,
    MinWidth,
    MaxWidth,
    MinHeight,
    MaxHeight,
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    BorderTopWidth,
    BorderRightWidth,
    BorderBottomWidth,
    BorderLeftWidth,
    BorderTopStyle,
    BorderRightStyle,
    BorderBottomStyle,
    BorderLeftStyle,
    BorderTopColor,
    BorderRightColor,
    BorderBottomColor,
    BorderLeftColor,
    BoxSizing,
    WhiteSpace,
    ListStyleType,
    Visibility,
    FlexDirection,
    FlexWrap,
    JustifyContent,
    AlignItems,
    AlignSelf,
    FlexGrow,
    FlexShrink,
    FlexBasis,
    RowGap,
    ColumnGap,
    BorderSpacing,
    BorderCollapse,
    VerticalAlign,
    TextIndent,
    Float,
    Position,
);

pub const NPROPS: usize = ALL_PROPS.len();

/// A declared value of one longhand.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Inherit,
    Initial,
    Unset,
    Len(Len),
    Color(Color),
    CurrentColor,
    /// A keyword from the property's list (lowercase).
    Kw(&'static str),
    Num(f32),
    /// Font weight 1..=1000.
    Weight(u16),
    /// `font-family`: whether it selects a monospace font.
    Mono(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decl {
    pub prop: Prop,
    pub value: Value,
    pub important: bool,
}

const DISPLAY: &[&str] = &[
    "none",
    "block",
    "inline",
    "inline-block",
    "list-item",
    "flex",
    "inline-flex",
    "table",
    "inline-table",
    "table-row",
    "table-cell",
    "table-row-group",
    "table-header-group",
    "table-footer-group",
    "table-caption",
    "table-column",
    "table-column-group",
    "contents",
    "grid",
    "inline-grid",
    "flow-root",
    "run-in",
];
const BORDER_STYLE: &[&str] = &["none", "hidden", "solid", "dashed", "dotted", "double", "groove", "ridge", "inset", "outset"];
const LIST_STYLE: &[&str] = &[
    "disc",
    "circle",
    "square",
    "decimal",
    "decimal-leading-zero",
    "lower-alpha",
    "upper-alpha",
    "lower-latin",
    "upper-latin",
    "lower-roman",
    "upper-roman",
    "none",
];
const JUSTIFY: &[&str] =
    &["normal", "flex-start", "start", "left", "flex-end", "end", "right", "center", "space-between", "space-around", "space-evenly", "stretch"];
const ALIGN: &[&str] = &["normal", "flex-start", "start", "self-start", "flex-end", "end", "self-end", "center", "baseline", "stretch"];

/// The keyword in `list` matching `t`, if `t` is an identifier.
fn kw(t: &[Tok], list: &[&'static str]) -> Option<&'static str> {
    match trim(t) {
        [Tok::Ident(s)] => list.iter().copied().find(|k| k.eq_ignore_ascii_case(s)),
        _ => None,
    }
}

fn ident<'a>(t: &'a [Tok]) -> Option<&'a str> {
    match trim(t) {
        [Tok::Ident(s)] => Some(s),
        _ => None,
    }
}

fn is_ident(t: &[Tok], k: &str) -> bool {
    ident(t).is_some_and(|s| s.eq_ignore_ascii_case(k))
}

fn num(t: &[Tok]) -> Option<f32> {
    match trim(t) {
        [Tok::Number(v, _)] => Some(clampf(*v)),
        _ => None,
    }
}

fn len_pct(t: &[Tok], neg: bool) -> Option<Len> {
    match trim(t) {
        [t] => {
            let l = length(t)?;
            let v = match l {
                Len::Px(v) | Len::Em(v) | Len::Rem(v) | Len::Pct(v) | Len::Vw(v) | Len::Vh(v) => v,
                _ => 0.0,
            };
            if !neg && v < 0.0 {
                return None;
            }
            Some(l)
        }
        _ => None,
    }
}

fn color_value(t: &[Tok]) -> Option<Value> {
    if is_ident(t, "currentcolor") {
        return Some(Value::CurrentColor);
    }
    parse_color(t).map(Value::Color)
}

fn border_width(t: &[Tok]) -> Option<Value> {
    if let Some(k) = kw(t, &["thin", "medium", "thick"]) {
        return Some(Value::Len(Len::Px(match k {
            "thin" => 1.0,
            "medium" => 3.0,
            _ => 5.0,
        })));
    }
    match len_pct(t, false)? {
        Len::Pct(_) => None,
        l => Some(Value::Len(l)),
    }
}

fn font_size(t: &[Tok]) -> Option<Value> {
    if let Some(k) = kw(t, &["xx-small", "x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large", "smaller", "larger"]) {
        let px = match k {
            "xx-small" => 9.0,
            "x-small" => 10.0,
            "small" => 13.0,
            "medium" => 16.0,
            "large" => 18.0,
            "x-large" => 24.0,
            "xx-large" => 32.0,
            "xxx-large" => 48.0,
            _ => return Some(Value::Kw(k)),
        };
        return Some(Value::Len(Len::Px(px)));
    }
    len_pct(t, false).map(Value::Len)
}

fn font_weight(t: &[Tok]) -> Option<Value> {
    if let Some(k) = kw(t, &["normal", "bold", "bolder", "lighter"]) {
        return Some(match k {
            "normal" => Value::Weight(400),
            "bold" => Value::Weight(700),
            k => Value::Kw(k),
        });
    }
    let v = num(t)?;
    if (1.0..=1000.0).contains(&v) { Some(Value::Weight(v as u16)) } else { None }
}

/// Whether a `font-family` list selects a monospace face (the first family
/// recognized as either monospace or proportional decides).
fn font_family(t: &[Tok]) -> Option<Value> {
    let mut any = false;
    for fam in t.split(|x| *x == Tok::Comma) {
        let mut name = alloc::string::String::new();
        for x in trim(fam) {
            match x {
                Tok::Ident(s) | Tok::Str(s) => {
                    if !name.is_empty() {
                        name.push(' ');
                    }
                    name.push_str(s);
                }
                Tok::Ws => {}
                _ => return None,
            }
        }
        if name.is_empty() {
            return None;
        }
        any = true;
        let n = name.to_ascii_lowercase();
        if n.contains("mono") || n.contains("courier") || n.contains("consol") || n.contains("menlo") || n.contains("monaco") || n.ends_with(" code") {
            return Some(Value::Mono(true));
        }
        const PROP: &[&str] = &[
            "serif",
            "sans-serif",
            "system-ui",
            "cursive",
            "fantasy",
            "ui-sans-serif",
            "ui-serif",
            "ui-rounded",
            "-apple-system",
            "blinkmacsystemfont",
            "arial",
            "helvetica",
            "helvetica neue",
            "times",
            "times new roman",
            "georgia",
            "verdana",
            "tahoma",
            "segoe ui",
            "roboto",
            "ubuntu",
            "cantarell",
            "open sans",
            "noto sans",
            "noto serif",
            "lucida grande",
            "inter",
            "trebuchet ms",
            "dejavu sans",
            "dejavu serif",
            "liberation sans",
            "liberation serif",
        ];
        if PROP.contains(&n.as_str()) {
            return Some(Value::Mono(false));
        }
    }
    any.then_some(Value::Mono(false))
}

/// Splits on top-level white space; functions and blocks stay whole.
fn components(t: &[Tok]) -> Vec<&[Tok]> {
    component_ranges(t).into_iter().map(|(a, b)| &t[a..b]).collect()
}

fn component_ranges(t: &[Tok]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    for (i, x) in t.iter().enumerate() {
        match x {
            Tok::Function(_) | Tok::LParen | Tok::LBracket | Tok::LBrace => {
                depth += 1;
                start.get_or_insert(i);
            }
            Tok::RParen | Tok::RBracket | Tok::RBrace => {
                depth = depth.saturating_sub(1);
                start.get_or_insert(i);
            }
            Tok::Ws if depth == 0 => {
                if let Some(s) = start.take() {
                    out.push((s, i));
                }
            }
            _ => {
                start.get_or_insert(i);
            }
        }
    }
    if let Some(s) = start {
        out.push((s, t.len()));
    }
    out
}

/// Longhand parser for one property.
fn longhand(p: Prop, t: &[Tok]) -> Option<Value> {
    use Prop::*;
    let k = |list: &[&'static str]| kw(t, list).map(Value::Kw);
    match p {
        Display => {
            let v = kw(t, DISPLAY);
            if v.is_none() {
                // Two-keyword forms that matter: `block flow`, `inline flex`, ...
                let c = components(t);
                if c.len() == 2 {
                    let (a, b) = (ident(c[0])?.to_ascii_lowercase(), ident(c[1])?.to_ascii_lowercase());
                    let one = match (a.as_str(), b.as_str()) {
                        ("block", "flow") | ("block", "flow-root") => "block",
                        ("inline", "flow") => "inline",
                        ("inline", "flow-root") => "inline-block",
                        ("block", "flex") => "flex",
                        ("inline", "flex") => "inline-flex",
                        ("block", "table") => "table",
                        ("inline", "table") => "inline-table",
                        _ => return None,
                    };
                    return Some(Value::Kw(one));
                }
            }
            v.map(Value::Kw)
        }
        Color | BackgroundColor | BorderTopColor | BorderRightColor | BorderBottomColor | BorderLeftColor => color_value(t),
        FontSize => font_size(t),
        FontWeight => font_weight(t),
        FontStyle => k(&["normal", "italic", "oblique"]),
        FontFamily => font_family(t),
        TextAlign => match kw(
            t,
            &["left", "right", "center", "justify", "start", "end", "-webkit-center", "-moz-center", "match-parent", "-webkit-left", "-webkit-right"],
        )? {
            "-webkit-center" | "-moz-center" => Some(Value::Kw("center")),
            "-webkit-left" => Some(Value::Kw("left")),
            "-webkit-right" => Some(Value::Kw("right")),
            "match-parent" => Some(Value::Inherit),
            v => Some(Value::Kw(v)),
        },
        TextDecoration => {
            let mut line = None;
            for c in components(t) {
                match kw(c, &["none", "underline", "line-through", "overline", "solid", "double", "dotted", "dashed", "wavy", "blink"]) {
                    Some("none") => line = line.or(Some("none")),
                    Some("underline") => line = Some("underline"),
                    Some("line-through") => {
                        if line != Some("underline") {
                            line = Some("line-through")
                        }
                    }
                    Some(_) => {}
                    None => {
                        color_value(c)?;
                    }
                }
            }
            Some(Value::Kw(line.unwrap_or("none")))
        }
        TextTransform => k(&["none", "uppercase", "lowercase", "capitalize"]),
        LineHeight => {
            if is_ident(t, "normal") {
                return Some(Value::Kw("normal"));
            }
            if let Some(v) = num(t) {
                return (v >= 0.0).then_some(Value::Num(v));
            }
            len_pct(t, false).map(Value::Len)
        }
        Width | Height => {
            if let Some(v) = kw(t, &["auto", "min-content", "max-content", "fit-content"]) {
                return Some(if v == "auto" { Value::Len(Len::Auto) } else { Value::Kw(v) });
            }
            len_pct(t, false).map(Value::Len)
        }
        MinWidth | MinHeight => {
            if is_ident(t, "auto") {
                return Some(Value::Len(Len::Auto));
            }
            len_pct(t, false).map(Value::Len)
        }
        MaxWidth | MaxHeight => {
            if is_ident(t, "none") {
                return Some(Value::Len(Len::None));
            }
            len_pct(t, false).map(Value::Len)
        }
        MarginTop | MarginRight | MarginBottom | MarginLeft => {
            if is_ident(t, "auto") {
                return Some(Value::Len(Len::Auto));
            }
            len_pct(t, true).map(Value::Len)
        }
        PaddingTop | PaddingRight | PaddingBottom | PaddingLeft => len_pct(t, false).map(Value::Len),
        BorderTopWidth | BorderRightWidth | BorderBottomWidth | BorderLeftWidth => border_width(t),
        BorderTopStyle | BorderRightStyle | BorderBottomStyle | BorderLeftStyle => k(BORDER_STYLE),
        BoxSizing => k(&["content-box", "border-box"]),
        WhiteSpace => match kw(t, &["normal", "pre", "nowrap", "pre-wrap", "pre-line", "break-spaces"])? {
            "break-spaces" => Some(Value::Kw("pre-wrap")),
            v => Some(Value::Kw(v)),
        },
        ListStyleType => k(LIST_STYLE),
        Visibility => k(&["visible", "hidden", "collapse"]),
        FlexDirection => k(&["row", "row-reverse", "column", "column-reverse"]),
        FlexWrap => k(&["nowrap", "wrap", "wrap-reverse"]),
        JustifyContent => k(JUSTIFY),
        AlignItems => k(ALIGN),
        AlignSelf => {
            if is_ident(t, "auto") {
                return Some(Value::Kw("auto"));
            }
            k(ALIGN)
        }
        FlexGrow | FlexShrink => num(t).filter(|v| *v >= 0.0).map(Value::Num),
        FlexBasis => {
            if let Some(v) = kw(t, &["auto", "content"]) {
                return Some(if v == "auto" { Value::Len(Len::Auto) } else { Value::Kw(v) });
            }
            len_pct(t, false).map(Value::Len)
        }
        RowGap | ColumnGap => {
            if is_ident(t, "normal") {
                return Some(Value::Len(Len::Px(0.0)));
            }
            len_pct(t, false).map(Value::Len)
        }
        BorderSpacing => {
            let c = components(t);
            if c.is_empty() || c.len() > 2 {
                return None;
            }
            match len_pct(c[0], false)? {
                Len::Pct(_) => None,
                l => Some(Value::Len(l)),
            }
        }
        BorderCollapse => k(&["collapse", "separate"]),
        VerticalAlign => {
            if let Some(v) = kw(t, &["baseline", "sub", "super", "text-top", "text-bottom", "middle", "top", "bottom"]) {
                return Some(Value::Kw(v));
            }
            len_pct(t, true).map(|_| Value::Kw("baseline"))
        }
        TextIndent => len_pct(t, true).map(Value::Len),
        Float => k(&["left", "right", "none", "inline-start", "inline-end"]),
        Position => k(&["static", "relative", "absolute", "fixed", "sticky"]),
    }
}

fn sides(first: Prop) -> [Prop; 4] {
    let i = ALL_PROPS.iter().position(|p| *p == first).unwrap_or(0);
    [ALL_PROPS[i], ALL_PROPS[i + 1], ALL_PROPS[i + 2], ALL_PROPS[i + 3]]
}

/// The longhands a property name sets, or `None` if unsupported.
fn longhands(name: &str) -> Option<Vec<Prop>> {
    use Prop::*;
    let one = |p| Some(alloc::vec![p]);
    match name {
        "margin" => Some(sides(MarginTop).to_vec()),
        "padding" => Some(sides(PaddingTop).to_vec()),
        "border-width" => Some(sides(BorderTopWidth).to_vec()),
        "border-style" => Some(sides(BorderTopStyle).to_vec()),
        "border-color" => Some(sides(BorderTopColor).to_vec()),
        "border" => {
            let mut v = sides(BorderTopWidth).to_vec();
            v.extend_from_slice(&sides(BorderTopStyle));
            v.extend_from_slice(&sides(BorderTopColor));
            Some(v)
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let s = ["border-top", "border-right", "border-bottom", "border-left"].iter().position(|x| *x == name)?;
            Some(alloc::vec![sides(BorderTopWidth)[s], sides(BorderTopStyle)[s], sides(BorderTopColor)[s]])
        }
        "background" => one(BackgroundColor),
        "font" => Some(alloc::vec![FontStyle, FontWeight, FontSize, LineHeight, FontFamily]),
        "list-style" => one(ListStyleType),
        "flex" => Some(alloc::vec![FlexGrow, FlexShrink, FlexBasis]),
        "flex-flow" => Some(alloc::vec![FlexDirection, FlexWrap]),
        "gap" | "grid-gap" => Some(alloc::vec![RowGap, ColumnGap]),
        "text-decoration-line" => one(TextDecoration),
        "word-wrap" | "overflow-wrap" => None,
        _ => {
            let p = match name {
                "display" => Display,
                "color" => Color,
                "background-color" => BackgroundColor,
                "font-size" => FontSize,
                "font-weight" => FontWeight,
                "font-style" => FontStyle,
                "font-family" => FontFamily,
                "text-align" => TextAlign,
                "text-decoration" => TextDecoration,
                "text-transform" => TextTransform,
                "line-height" => LineHeight,
                "width" => Width,
                "height" => Height,
                "min-width" => MinWidth,
                "max-width" => MaxWidth,
                "min-height" => MinHeight,
                "max-height" => MaxHeight,
                "margin-top" => MarginTop,
                "margin-right" => MarginRight,
                "margin-bottom" => MarginBottom,
                "margin-left" => MarginLeft,
                "padding-top" => PaddingTop,
                "padding-right" => PaddingRight,
                "padding-bottom" => PaddingBottom,
                "padding-left" => PaddingLeft,
                "border-top-width" => BorderTopWidth,
                "border-right-width" => BorderRightWidth,
                "border-bottom-width" => BorderBottomWidth,
                "border-left-width" => BorderLeftWidth,
                "border-top-style" => BorderTopStyle,
                "border-right-style" => BorderRightStyle,
                "border-bottom-style" => BorderBottomStyle,
                "border-left-style" => BorderLeftStyle,
                "border-top-color" => BorderTopColor,
                "border-right-color" => BorderRightColor,
                "border-bottom-color" => BorderBottomColor,
                "border-left-color" => BorderLeftColor,
                "box-sizing" => BoxSizing,
                "white-space" => WhiteSpace,
                "list-style-type" => ListStyleType,
                "visibility" => Visibility,
                "flex-direction" => FlexDirection,
                "flex-wrap" => FlexWrap,
                "justify-content" => JustifyContent,
                "align-items" => AlignItems,
                "align-self" => AlignSelf,
                "flex-grow" => FlexGrow,
                "flex-shrink" => FlexShrink,
                "flex-basis" => FlexBasis,
                "row-gap" | "grid-row-gap" => RowGap,
                "column-gap" | "grid-column-gap" => ColumnGap,
                "border-spacing" => BorderSpacing,
                "border-collapse" => BorderCollapse,
                "vertical-align" => VerticalAlign,
                "text-indent" => TextIndent,
                "float" => Float,
                "position" => Position,
                _ => return None,
            };
            one(p)
        }
    }
}

fn four(c: &[&[Tok]], f: impl Fn(&[Tok]) -> Option<Value>) -> Option<[Value; 4]> {
    if c.is_empty() || c.len() > 4 {
        return None;
    }
    let v: Vec<Value> = c.iter().map(|x| f(x)).collect::<Option<Vec<_>>>()?;
    let g = |i: usize| v[i].clone();
    Some(match v.len() {
        1 => [g(0), g(0), g(0), g(0)],
        2 => [g(0), g(1), g(0), g(1)],
        3 => [g(0), g(1), g(2), g(1)],
        _ => [g(0), g(1), g(2), g(3)],
    })
}

/// Parses `name: value` (name lowercase, value without `!important`) and
/// appends the longhand declarations. Returns false if invalid or unsupported.
pub fn parse_declaration(name: &str, value: &[Tok], important: bool, out: &mut Vec<Decl>) -> bool {
    let Some(props) = longhands(name) else { return false };
    let value = trim(value);
    if value.is_empty() {
        return false;
    }
    let push = |out: &mut Vec<Decl>, p: Prop, v: Value| out.push(Decl { prop: p, value: v, important });
    if let Some(g) = kw(value, &["inherit", "initial", "unset", "revert", "revert-layer"]) {
        let v = match g {
            "inherit" => Value::Inherit,
            "initial" => Value::Initial,
            _ => Value::Unset,
        };
        for p in props {
            push(out, p, v.clone());
        }
        return true;
    }
    if props.len() == 1 && !matches!(name, "background" | "list-style" | "text-decoration-line") {
        return match longhand(props[0], value) {
            Some(v) => {
                push(out, props[0], v);
                true
            }
            None => false,
        };
    }
    let c = components(value);
    let vals: Vec<(Prop, Value)> = match name {
        "margin" | "padding" => {
            let neg = name == "margin";
            let f = |t: &[Tok]| {
                if neg && is_ident(t, "auto") {
                    return Some(Value::Len(Len::Auto));
                }
                len_pct(t, neg).map(Value::Len)
            };
            let Some(v) = four(&c, f) else { return false };
            props.into_iter().zip(v).collect()
        }
        "border-width" | "border-style" | "border-color" => {
            let Some(v) = four(&c, |t| longhand(props[0], t)) else { return false };
            props.into_iter().zip(v).collect()
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let (mut w, mut s, mut col) = (None, None, None);
            if c.len() > 3 {
                return false;
            }
            for x in &c {
                if w.is_none() {
                    if let Some(v) = border_width(x) {
                        w = Some(v);
                        continue;
                    }
                }
                if s.is_none() {
                    if let Some(v) = kw(x, BORDER_STYLE) {
                        s = Some(Value::Kw(v));
                        continue;
                    }
                }
                if col.is_none() {
                    if let Some(v) = color_value(x) {
                        col = Some(v);
                        continue;
                    }
                }
                return false;
            }
            let w = w.unwrap_or(Value::Len(Len::Px(3.0)));
            let s = s.unwrap_or(Value::Kw("none"));
            let col = col.unwrap_or(Value::CurrentColor);
            let n = props.len() / 3;
            let mut v = Vec::new();
            for (i, p) in props.into_iter().enumerate() {
                v.push((p, [w.clone(), s.clone(), col.clone()][i / n].clone()));
            }
            v
        }
        "background" => {
            // Only the color is used; every other layer part resets to its initial value.
            let mut col = Value::Color(Color::TRANSPARENT);
            for x in value.split(|t| *t == Tok::Comma).next_back().map(components).unwrap_or_default() {
                if let Some(v) = color_value(x) {
                    col = v;
                }
            }
            alloc::vec![(Prop::BackgroundColor, col)]
        }
        "list-style" => {
            let mut ty = None;
            for x in &c {
                if let Some(v) = kw(x, LIST_STYLE) {
                    if v != "none" || ty.is_none() {
                        ty = Some(v);
                    }
                }
            }
            alloc::vec![(Prop::ListStyleType, Value::Kw(ty.unwrap_or("disc")))]
        }
        "text-decoration-line" => match longhand(Prop::TextDecoration, value) {
            Some(v) => alloc::vec![(Prop::TextDecoration, v)],
            None => return false,
        },
        "flex" => {
            let (g, s, b) = match c.len() {
                1 if is_ident(c[0], "none") => (0.0, 0.0, Value::Len(Len::Auto)),
                1 if is_ident(c[0], "auto") => (1.0, 1.0, Value::Len(Len::Auto)),
                1 => match num(c[0]) {
                    Some(g) if g >= 0.0 => (g, 1.0, Value::Len(Len::Pct(0.0))),
                    _ => match longhand(Prop::FlexBasis, c[0]) {
                        Some(b) => (1.0, 1.0, b),
                        None => return false,
                    },
                },
                2 | 3 => {
                    let Some(g) = num(c[0]).filter(|v| *v >= 0.0) else { return false };
                    let (s, bi) = match num(c[1]) {
                        Some(s) if s >= 0.0 => (s, 2),
                        _ => (1.0, 1),
                    };
                    let b = match c.get(bi) {
                        Some(x) => match longhand(Prop::FlexBasis, x) {
                            Some(b) => b,
                            None => return false,
                        },
                        None => Value::Len(Len::Pct(0.0)),
                    };
                    if bi + 1 < c.len() {
                        return false;
                    }
                    (g, s, b)
                }
                _ => return false,
            };
            alloc::vec![(Prop::FlexGrow, Value::Num(g)), (Prop::FlexShrink, Value::Num(s)), (Prop::FlexBasis, b)]
        }
        "flex-flow" => {
            let (mut d, mut w) = (Value::Kw("row"), Value::Kw("nowrap"));
            for x in &c {
                if let Some(v) = longhand(Prop::FlexDirection, x) {
                    d = v;
                } else if let Some(v) = longhand(Prop::FlexWrap, x) {
                    w = v;
                } else {
                    return false;
                }
            }
            alloc::vec![(Prop::FlexDirection, d), (Prop::FlexWrap, w)]
        }
        "gap" | "grid-gap" => {
            if c.is_empty() || c.len() > 2 {
                return false;
            }
            let Some(r) = longhand(Prop::RowGap, c[0]) else { return false };
            let col = match c.get(1) {
                Some(x) => match longhand(Prop::ColumnGap, x) {
                    Some(v) => v,
                    None => return false,
                },
                None => r.clone(),
            };
            alloc::vec![(Prop::RowGap, r), (Prop::ColumnGap, col)]
        }
        "font" => match parse_font(value) {
            Some(v) => v,
            None => return false,
        },
        _ => return false,
    };
    for (p, v) in vals {
        push(out, p, v);
    }
    true
}

/// `font: [style || weight || variant || stretch] size[/line-height] family`.
fn parse_font(t: &[Tok]) -> Option<Vec<(Prop, Value)>> {
    if let Some(_sys) = kw(t, &["caption", "icon", "menu", "message-box", "small-caption", "status-bar"]) {
        return None;
    }
    let mut i = 0;
    let mut style = Value::Kw("normal");
    let mut weight = Value::Weight(400);
    let toks = trim(t);
    let ranges = component_ranges(toks);
    let c: Vec<&[Tok]> = ranges.iter().map(|&(a, b)| &toks[a..b]).collect();
    let mut size = None;
    let mut lh = Value::Kw("normal");
    while i < c.len() {
        let x = c[i];
        if let Some(v) = kw(x, &["italic", "oblique"]) {
            style = Value::Kw(v);
        } else if let Some(v) = font_weight(x) {
            weight = v;
        } else if kw(x, &["normal", "small-caps", "condensed", "expanded", "semi-condensed", "semi-expanded"]).is_some() {
        } else {
            break;
        }
        i += 1;
    }
    // Size, with an optional `/line-height` either inside this component or after it.
    let x = *c.get(i)?;
    let slash = x.iter().position(|t| *t == Tok::Delim('/'));
    let (sz, lh_t): (&[Tok], Option<&[Tok]>) = match slash {
        Some(k) => (&x[..k], if k + 1 < x.len() { Some(&x[k + 1..]) } else { None }),
        None => (x, None),
    };
    size = size.or(font_size(sz));
    let size = size?;
    i += 1;
    let mut lh_tok = lh_t;
    if slash.is_some() && lh_tok.is_none() {
        lh_tok = c.get(i).copied();
        i += 1;
    } else if slash.is_none() && c.get(i).is_some_and(|y| y.first() == Some(&Tok::Delim('/'))) {
        let y = c[i];
        if y.len() > 1 {
            lh_tok = Some(&y[1..]);
            i += 1;
        } else {
            lh_tok = c.get(i + 1).copied();
            i += 2;
        }
    }
    if let Some(l) = lh_tok {
        lh = longhand(Prop::LineHeight, l)?;
    }
    // The family is everything after: find where component i starts in `toks`.
    let off = ranges.get(i)?.0;
    let fam = font_family(&toks[off..])?;
    Some(alloc::vec![(Prop::FontStyle, style), (Prop::FontWeight, weight), (Prop::FontSize, size), (Prop::LineHeight, lh), (Prop::FontFamily, fam)])
}
