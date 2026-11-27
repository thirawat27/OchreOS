//! The cascade (CSS Cascading and Inheritance): matching rules, ordering by
//! origin, importance, specificity and source order, then computing values
//! with inheritance.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::css::props::{Decl, NPROPS, Prop, Value};
use crate::css::selector::{MatchCtx, Selector, Simple, matches};
use crate::css::values::{Color, Len, attr_color};
use crate::css::{Stylesheet, parse_declarations};
use crate::dom::{Document, NodeData, NodeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    None,
    Block,
    Inline,
    InlineBlock,
    ListItem,
    Flex,
    InlineFlex,
    Table,
    InlineTable,
    TableRow,
    TableCell,
    TableRowGroup,
    TableCaption,
    TableColumn,
    /// The element generates no box; its children take its place.
    Contents,
}

impl Display {
    /// Laid out as a block-level box.
    pub fn is_block_level(self) -> bool {
        matches!(self, Display::Block | Display::ListItem | Display::Flex | Display::Table | Display::TableRow | Display::TableRowGroup | Display::TableCaption)
    }
}

/// A computed size: lengths are px; percentages are resolved during layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sz {
    Auto,
    Px(f32),
    Pct(f32),
    /// `none` (max sizes only).
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Px(f32),
    Factor(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Right,
    Center,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Pre,
    NoWrap,
    PreWrap,
    PreLine,
}

impl WhiteSpace {
    pub fn collapses_spaces(self) -> bool {
        matches!(self, WhiteSpace::Normal | WhiteSpace::NoWrap | WhiteSpace::PreLine)
    }
    pub fn keeps_newlines(self) -> bool {
        matches!(self, WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::PreLine)
    }
    pub fn wraps(self) -> bool {
        matches!(self, WhiteSpace::Normal | WhiteSpace::PreWrap | WhiteSpace::PreLine)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListStyle {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
    DecimalLeadingZero,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    End,
    Center,
    Stretch,
    Baseline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VAlign {
    Baseline,
    Top,
    Middle,
    Bottom,
    Sub,
    Super,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Upper,
    Lower,
    Capitalize,
}

/// Computed style of one element.
#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub display: Display,
    pub color: Color,
    pub background: Color,
    pub font_size: f32,
    pub weight: u16,
    pub italic: bool,
    pub mono: bool,
    pub text_align: TextAlign,
    pub underline: bool,
    pub strike: bool,
    pub text_transform: TextTransform,
    pub line_height: LineHeight,
    pub width: Sz,
    pub height: Sz,
    pub min_width: Sz,
    pub max_width: Sz,
    pub min_height: Sz,
    pub max_height: Sz,
    /// Top, right, bottom, left.
    pub margin: [Sz; 4],
    pub padding: [Sz; 4],
    /// Used border widths (0 where the style is none).
    pub border_width: [f32; 4],
    pub border_style: [BorderStyle; 4],
    pub border_color: [Color; 4],
    pub border_box: bool,
    pub white_space: WhiteSpace,
    pub list_style: ListStyle,
    pub visible: bool,
    pub flex_column: bool,
    pub flex_reverse: bool,
    pub flex_wrap: bool,
    pub justify: Justify,
    pub align_items: Align,
    pub align_self: Option<Align>,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Sz,
    pub row_gap: Sz,
    pub column_gap: Sz,
    pub border_spacing: f32,
    pub border_collapse: bool,
    pub vertical_align: VAlign,
    pub text_indent: Sz,
    pub float: bool,
    pub positioned_out: bool,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            display: Display::Inline,
            color: Color::BLACK,
            background: Color::TRANSPARENT,
            font_size: 16.0,
            weight: 400,
            italic: false,
            mono: false,
            text_align: TextAlign::Left,
            underline: false,
            strike: false,
            text_transform: TextTransform::None,
            line_height: LineHeight::Normal,
            width: Sz::Auto,
            height: Sz::Auto,
            min_width: Sz::Auto,
            max_width: Sz::None,
            min_height: Sz::Px(0.0),
            max_height: Sz::None,
            margin: [Sz::Px(0.0); 4],
            padding: [Sz::Px(0.0); 4],
            border_width: [3.0; 4],
            border_style: [BorderStyle::None; 4],
            border_color: [Color::BLACK; 4],
            border_box: false,
            white_space: WhiteSpace::Normal,
            list_style: ListStyle::Disc,
            visible: true,
            flex_column: false,
            flex_reverse: false,
            flex_wrap: false,
            justify: Justify::Start,
            align_items: Align::Stretch,
            align_self: None,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Sz::Auto,
            row_gap: Sz::Px(0.0),
            column_gap: Sz::Px(0.0),
            border_spacing: 0.0,
            border_collapse: false,
            vertical_align: VAlign::Baseline,
            text_indent: Sz::Px(0.0),
            float: false,
            positioned_out: false,
        }
    }
}

impl Style {
    pub fn bold(&self) -> bool {
        self.weight >= 600
    }

    /// A style for an anonymous box inside `parent`: inherited properties only.
    pub fn anonymous(parent: &Style, display: Display) -> Style {
        let mut s = Style::default();
        inherit_into(&mut s, parent);
        s.display = display;
        s
    }
}

fn inherit_into(s: &mut Style, p: &Style) {
    s.color = p.color;
    s.font_size = p.font_size;
    s.weight = p.weight;
    s.italic = p.italic;
    s.mono = p.mono;
    s.text_align = p.text_align;
    s.underline = p.underline;
    s.strike = p.strike;
    s.text_transform = p.text_transform;
    s.line_height = p.line_height;
    s.white_space = p.white_space;
    s.list_style = p.list_style;
    s.visible = p.visible;
    s.border_spacing = p.border_spacing;
    s.border_collapse = p.border_collapse;
    s.text_indent = p.text_indent;
}

fn is_inherited(p: Prop) -> bool {
    use Prop::*;
    matches!(
        p,
        Color
            | FontSize
            | FontWeight
            | FontStyle
            | FontFamily
            | TextAlign
            | TextTransform
            | LineHeight
            | WhiteSpace
            | ListStyleType
            | Visibility
            | BorderSpacing
            | BorderCollapse
            | TextIndent
    )
}

// ---- rule index ----

struct Entry<'a> {
    sel: &'a Selector,
    decls: &'a [Decl],
    order: u32,
}

struct Index<'a> {
    origin: u8,
    by_id: BTreeMap<&'a str, Vec<Entry<'a>>>,
    by_class: BTreeMap<&'a str, Vec<Entry<'a>>>,
    by_tag: BTreeMap<&'a str, Vec<Entry<'a>>>,
    rest: Vec<Entry<'a>>,
}

impl<'a> Index<'a> {
    fn new(sheet: &'a Stylesheet, origin: u8, order: &mut u32, vw: f32, vh: f32) -> Self {
        let mut ix = Index { origin, by_id: BTreeMap::new(), by_class: BTreeMap::new(), by_tag: BTreeMap::new(), rest: Vec::new() };
        for r in &sheet.rules {
            *order += 1;
            if !sheet.media_matches(r.media, vw, vh) {
                continue;
            }
            for sel in &r.selectors {
                let e = Entry { sel, decls: &r.decls, order: *order };
                let subj = &sel.parts[0];
                if let Some(id) = subj.items.iter().find_map(|s| if let Simple::Id(i) = s { Some(i.as_str()) } else { None }) {
                    ix.by_id.entry(id).or_default().push(e);
                } else if let Some(c) = subj.items.iter().find_map(|s| if let Simple::Class(i) = s { Some(i.as_str()) } else { None }) {
                    ix.by_class.entry(c).or_default().push(e);
                } else if let Some(t) = &subj.tag {
                    ix.by_tag.entry(t.as_str()).or_default().push(e);
                } else {
                    ix.rest.push(e);
                }
            }
        }
        ix
    }
}

/// Origins of rules in the index (presentational hints and `style`
/// attributes are applied separately, between and after these).
const UA: u8 = 0;
const AUTHOR: u8 = 2;

/// Computed styles of every element; `None` for elements in `display: none` subtrees.
pub struct Styles {
    pub styles: Vec<Style>,
    /// Style index per node (`u32::MAX` if none). Text nodes use their parent's.
    pub of_node: Vec<u32>,
}

impl Styles {
    pub fn get(&self, n: NodeId) -> Option<&Style> {
        let i = *self.of_node.get(n)?;
        self.styles.get(i as usize)
    }
}

/// Computes styles for `doc` against the UA sheet and `author` sheets.
pub fn compute(doc: &Document, ua: &Stylesheet, author: &[Stylesheet], vw: f32, vh: f32) -> Styles {
    let ctx = MatchCtx::new(doc);
    let mut order = 0u32;
    let mut sheets = Vec::with_capacity(author.len() + 1);
    sheets.push(Index::new(ua, UA, &mut order, vw, vh));
    for s in author {
        sheets.push(Index::new(s, AUTHOR, &mut order, vw, vh));
    }
    let mut out = Styles { styles: Vec::new(), of_node: alloc::vec![u32::MAX; doc.nodes.len()] };
    let root_style = Style::default();
    let mut root_fs = 16.0f32;
    let mut matched: Vec<(u8, u32, u32, &[Decl])> = Vec::new();
    let mut hints: Vec<Decl> = Vec::new();
    let mut inline: Vec<Decl>;
    let html = doc.html();

    // Preorder walk that can skip subtrees.
    let mut cur = doc.nodes[0].first_child;
    while let Some(n) = cur {
        let mut descend = false;
        let parent_idx = doc.nodes[n].parent.map_or(u32::MAX, |p| out.of_node[p]);
        let parent_ok = doc.nodes[n].parent == Some(0) || parent_idx != u32::MAX;
        match &doc.nodes[n].data {
            NodeData::Element { name, .. } if parent_ok => {
                let parent = if parent_idx == u32::MAX { &root_style } else { &out.styles[parent_idx as usize] };
                matched.clear();
                let over = ctx.work.get() > doc.limits.max_match_work;
                for ix in &sheets {
                    if over && ix.origin != UA {
                        continue;
                    }
                    let mut lists: Vec<&Vec<Entry>> = Vec::new();
                    lists.push(&ix.rest);
                    lists.extend(ix.by_tag.get(name.as_str()));
                    if let Some(id) = doc.attr(n, "id") {
                        lists.extend(ix.by_id.get(id));
                    }
                    if let Some(cl) = doc.attr(n, "class") {
                        let mut seen: Vec<&str> = Vec::new();
                        for c in cl.split_ascii_whitespace() {
                            if !seen.contains(&c) {
                                seen.push(c);
                                lists.extend(ix.by_class.get(c));
                            }
                        }
                    }
                    for l in lists {
                        for e in l {
                            if matches(&ctx, e.sel, n) {
                                matched.push((ix.origin, e.sel.spec, e.order, e.decls));
                            }
                        }
                    }
                }
                // Sorting and applying matched rules is work too.
                ctx.work.set(ctx.work.get().saturating_add(matched.len() as u64 * 8));
                hints.clear();
                presentational_hints(doc, n, name, &mut hints);
                inline = doc.attr(n, "style").map(parse_declarations).unwrap_or_default();
                let s = cascade(&mut matched, &hints, &inline, parent, html == Some(n), root_fs, vw, vh);
                if html == Some(n) {
                    root_fs = s.font_size;
                }
                if s.display != Display::None {
                    out.of_node[n] = out.styles.len() as u32;
                    out.styles.push(s);
                    descend = true;
                }
            }
            NodeData::Text(_) => {
                out.of_node[n] = parent_idx;
            }
            _ => {}
        }
        cur = if descend && doc.nodes[n].first_child.is_some() {
            doc.nodes[n].first_child
        } else {
            let mut at = n;
            loop {
                if let Some(s) = doc.nodes[at].next_sibling {
                    break Some(s);
                }
                match doc.nodes[at].parent {
                    Some(p) if p != 0 => at = p,
                    _ => break None,
                }
            }
        };
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn cascade(matched: &mut [(u8, u32, u32, &[Decl])], hints: &[Decl], inline: &[Decl], parent: &Style, is_root: bool, root_fs: f32, vw: f32, vh: f32) -> Style {
    let mut spec: [Option<&Value>; NPROPS] = [None; NPROPS];
    matched.sort_by_key(|m| (m.0, m.1, m.2));
    // Normal declarations: UA < hints < author < inline.
    let ua_end = matched.iter().position(|m| m.0 != UA).unwrap_or(matched.len());
    fn apply<'a>(spec: &mut [Option<&'a Value>; NPROPS], decls: &'a [Decl], important: bool) {
        for d in decls {
            if d.important == important {
                spec[d.prop as usize] = Some(&d.value);
            }
        }
    }
    for m in &matched[..ua_end] {
        apply(&mut spec, m.3, false);
    }
    apply(&mut spec, hints, false);
    for m in &matched[ua_end..] {
        apply(&mut spec, m.3, false);
    }
    apply(&mut spec, inline, false);
    // Important: author < inline < UA.
    for m in &matched[ua_end..] {
        apply(&mut spec, m.3, true);
    }
    apply(&mut spec, inline, true);
    for m in &matched[..ua_end] {
        apply(&mut spec, m.3, true);
    }
    compute_values(&spec, parent, is_root, root_fs, vw, vh)
}

fn px_of(l: Len, em: f32, root: f32, vw: f32, vh: f32) -> Option<f32> {
    Some(match l {
        Len::Px(v) => v,
        Len::Em(v) => v * em,
        Len::Rem(v) => v * root,
        Len::Vw(v) => v * vw / 100.0,
        Len::Vh(v) => v * vh / 100.0,
        _ => return None,
    })
}

fn sz(l: Len, em: f32, root: f32, vw: f32, vh: f32) -> Sz {
    match l {
        Len::Auto => Sz::Auto,
        Len::None => Sz::None,
        Len::Pct(v) => Sz::Pct(v),
        l => Sz::Px(px_of(l, em, root, vw, vh).unwrap_or(0.0).clamp(-1.0e7, 1.0e7)),
    }
}

fn compute_values(spec: &[Option<&Value>; NPROPS], parent: &Style, is_root: bool, root_fs: f32, vw: f32, vh: f32) -> Style {
    let mut s = Style::default();
    inherit_into(&mut s, parent);
    // Underlines propagate to descendants; `text-decoration` itself only adds.
    s.underline = parent.underline;
    s.strike = parent.strike;
    let root = if is_root { 16.0 } else { root_fs };
    // Resolve inherit/initial/unset to a value or "keep" (inherited or initial).
    let get = |p: Prop| -> Option<&Value> {
        match spec[p as usize] {
            Some(Value::Unset) => None,
            Some(Value::Inherit) if !is_inherited(p) => Some(&Value::Inherit),
            Some(Value::Inherit) => None,
            v => v,
        }
    };
    let initial = Style::default();
    // Font size first: em units elsewhere refer to it.
    match get(Prop::FontSize) {
        Some(Value::Len(l)) => {
            s.font_size = match *l {
                Len::Pct(v) => parent.font_size * v / 100.0,
                Len::Em(v) => parent.font_size * v,
                l => px_of(l, parent.font_size, root, vw, vh).unwrap_or(parent.font_size),
            }
        }
        Some(Value::Kw("smaller")) => s.font_size = parent.font_size / 1.2,
        Some(Value::Kw("larger")) => s.font_size = parent.font_size * 1.2,
        Some(Value::Initial) => s.font_size = 16.0,
        _ => {}
    }
    s.font_size = s.font_size.clamp(0.0, 10000.0);
    let em = s.font_size;
    match get(Prop::Color) {
        Some(Value::Color(c)) => s.color = *c,
        Some(Value::Initial) => s.color = Color::BLACK,
        _ => {}
    }
    for p in crate::css::props::ALL_PROPS.iter().copied() {
        let Some(v) = get(p) else { continue };
        if matches!(p, Prop::FontSize | Prop::Color) {
            continue;
        }
        // `inherit` of a non-inherited property, or `initial`.
        let v = match v {
            Value::Inherit => {
                copy_prop(&mut s, parent, p);
                continue;
            }
            Value::Initial => {
                copy_prop(&mut s, &initial, p);
                continue;
            }
            v => v,
        };
        apply_value(&mut s, p, v, parent, em, root, vw, vh);
    }
    for i in 0..4 {
        if s.border_style[i] == BorderStyle::None {
            s.border_width[i] = 0.0;
        }
    }
    // Border colors default to currentColor.
    for i in 0..4 {
        let p = [Prop::BorderTopColor, Prop::BorderRightColor, Prop::BorderBottomColor, Prop::BorderLeftColor][i];
        match get(p) {
            Some(Value::Color(_)) => {}
            Some(Value::Inherit) => s.border_color[i] = parent.border_color[i],
            _ => s.border_color[i] = s.color,
        }
    }
    if matches!(get(Prop::BackgroundColor), Some(Value::CurrentColor)) {
        s.background = s.color;
    }
    if is_root {
        s.display = match s.display {
            Display::Inline
            | Display::InlineBlock
            | Display::TableCell
            | Display::TableRow
            | Display::TableRowGroup
            | Display::TableCaption
            | Display::TableColumn => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineTable => Display::Table,
            d => d,
        };
    }
    if matches!(parent.display, Display::Flex | Display::InlineFlex) && !is_root {
        s.display = match s.display {
            Display::Inline | Display::InlineBlock | Display::TableCell => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineTable => Display::Table,
            d => d,
        };
    }
    s
}

fn copy_prop(s: &mut Style, from: &Style, p: Prop) {
    use Prop::*;
    let side = |a: Prop| p as usize - a as usize;
    match p {
        Display => s.display = from.display,
        Color => s.color = from.color,
        BackgroundColor => s.background = from.background,
        FontSize => s.font_size = from.font_size,
        FontWeight => s.weight = from.weight,
        FontStyle => s.italic = from.italic,
        FontFamily => s.mono = from.mono,
        TextAlign => s.text_align = from.text_align,
        TextDecoration => {
            s.underline = from.underline;
            s.strike = from.strike;
        }
        TextTransform => s.text_transform = from.text_transform,
        LineHeight => s.line_height = from.line_height,
        Width => s.width = from.width,
        Height => s.height = from.height,
        MinWidth => s.min_width = from.min_width,
        MaxWidth => s.max_width = from.max_width,
        MinHeight => s.min_height = from.min_height,
        MaxHeight => s.max_height = from.max_height,
        MarginTop | MarginRight | MarginBottom | MarginLeft => s.margin[side(MarginTop)] = from.margin[side(MarginTop)],
        PaddingTop | PaddingRight | PaddingBottom | PaddingLeft => s.padding[side(PaddingTop)] = from.padding[side(PaddingTop)],
        BorderTopWidth | BorderRightWidth | BorderBottomWidth | BorderLeftWidth => {
            s.border_width[side(BorderTopWidth)] = from.border_width[side(BorderTopWidth)]
        }
        BorderTopStyle | BorderRightStyle | BorderBottomStyle | BorderLeftStyle => {
            s.border_style[side(BorderTopStyle)] = from.border_style[side(BorderTopStyle)]
        }
        BorderTopColor | BorderRightColor | BorderBottomColor | BorderLeftColor => {
            s.border_color[side(BorderTopColor)] = from.border_color[side(BorderTopColor)]
        }
        BoxSizing => s.border_box = from.border_box,
        WhiteSpace => s.white_space = from.white_space,
        ListStyleType => s.list_style = from.list_style,
        Visibility => s.visible = from.visible,
        FlexDirection => {
            s.flex_column = from.flex_column;
            s.flex_reverse = from.flex_reverse;
        }
        FlexWrap => s.flex_wrap = from.flex_wrap,
        JustifyContent => s.justify = from.justify,
        AlignItems => s.align_items = from.align_items,
        AlignSelf => s.align_self = from.align_self,
        FlexGrow => s.flex_grow = from.flex_grow,
        FlexShrink => s.flex_shrink = from.flex_shrink,
        FlexBasis => s.flex_basis = from.flex_basis,
        RowGap => s.row_gap = from.row_gap,
        ColumnGap => s.column_gap = from.column_gap,
        BorderSpacing => s.border_spacing = from.border_spacing,
        BorderCollapse => s.border_collapse = from.border_collapse,
        VerticalAlign => s.vertical_align = from.vertical_align,
        TextIndent => s.text_indent = from.text_indent,
        Float => s.float = from.float,
        Position => s.positioned_out = from.positioned_out,
    }
}

fn align_kw(k: &str) -> Align {
    match k {
        "flex-start" | "start" | "self-start" => Align::Start,
        "flex-end" | "end" | "self-end" => Align::End,
        "center" => Align::Center,
        "baseline" => Align::Baseline,
        _ => Align::Stretch,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_value(s: &mut Style, p: Prop, v: &Value, parent: &Style, em: f32, root: f32, vw: f32, vh: f32) {
    use Prop::*;
    let l = |v: &Value| match v {
        Value::Len(l) => Some(sz(*l, em, root, vw, vh)),
        _ => None,
    };
    let side = |a: Prop| p as usize - a as usize;
    match (p, v) {
        (Display, Value::Kw(k)) => {
            s.display = match *k {
                "none" => self::Display::None,
                "block" | "flow-root" | "grid" | "run-in" => self::Display::Block,
                "inline" => self::Display::Inline,
                "inline-block" | "inline-grid" => self::Display::InlineBlock,
                "list-item" => self::Display::ListItem,
                "flex" => self::Display::Flex,
                "inline-flex" => self::Display::InlineFlex,
                "table" => self::Display::Table,
                "inline-table" => self::Display::InlineTable,
                "table-row" => self::Display::TableRow,
                "table-cell" => self::Display::TableCell,
                "table-row-group" | "table-header-group" | "table-footer-group" => self::Display::TableRowGroup,
                "table-caption" => self::Display::TableCaption,
                "table-column" | "table-column-group" => self::Display::TableColumn,
                "contents" => self::Display::Contents,
                _ => s.display,
            }
        }
        (BackgroundColor, Value::Color(c)) => s.background = *c,
        (FontWeight, Value::Weight(w)) => s.weight = *w,
        (FontWeight, Value::Kw("bolder")) => {
            s.weight = if parent.weight < 350 {
                400
            } else if parent.weight < 550 {
                700
            } else {
                900
            }
        }
        (FontWeight, Value::Kw("lighter")) => {
            s.weight = if parent.weight < 550 {
                100
            } else if parent.weight < 750 {
                400
            } else {
                700
            }
        }
        (FontStyle, Value::Kw(k)) => s.italic = *k != "normal",
        (FontFamily, Value::Mono(m)) => s.mono = *m,
        (TextAlign, Value::Kw(k)) => {
            s.text_align = match *k {
                "right" | "end" => self::TextAlign::Right,
                "center" => self::TextAlign::Center,
                "justify" => self::TextAlign::Justify,
                _ => self::TextAlign::Left,
            }
        }
        (TextDecoration, Value::Kw(k)) => match *k {
            "underline" => s.underline = true,
            "line-through" => s.strike = true,
            _ => {}
        },
        (TextTransform, Value::Kw(k)) => {
            s.text_transform = match *k {
                "uppercase" => self::TextTransform::Upper,
                "lowercase" => self::TextTransform::Lower,
                "capitalize" => self::TextTransform::Capitalize,
                _ => self::TextTransform::None,
            }
        }
        (LineHeight, Value::Kw(_)) => s.line_height = self::LineHeight::Normal,
        (LineHeight, Value::Num(n)) => s.line_height = self::LineHeight::Factor(*n),
        (LineHeight, Value::Len(l)) => {
            s.line_height = self::LineHeight::Px(match *l {
                Len::Pct(v) => em * v / 100.0,
                l => px_of(l, em, root, vw, vh).unwrap_or(em),
            })
        }
        (Width, Value::Kw(_)) => s.width = Sz::Auto,
        (Height, Value::Kw(_)) => s.height = Sz::Auto,
        (Width, v) => s.width = l(v).unwrap_or(s.width),
        (Height, v) => s.height = l(v).unwrap_or(s.height),
        (MinWidth, v) => s.min_width = l(v).unwrap_or(s.min_width),
        (MinHeight, v) => s.min_height = l(v).map(|x| if x == Sz::Auto { Sz::Px(0.0) } else { x }).unwrap_or(s.min_height),
        (MaxWidth, v) => s.max_width = l(v).unwrap_or(s.max_width),
        (MaxHeight, v) => s.max_height = l(v).unwrap_or(s.max_height),
        (MarginTop | MarginRight | MarginBottom | MarginLeft, v) => {
            if let Some(x) = l(v) {
                s.margin[side(MarginTop)] = x;
            }
        }
        (PaddingTop | PaddingRight | PaddingBottom | PaddingLeft, v) => {
            if let Some(x) = l(v) {
                s.padding[side(PaddingTop)] = x;
            }
        }
        (BorderTopWidth | BorderRightWidth | BorderBottomWidth | BorderLeftWidth, v) => {
            if let Some(Sz::Px(x)) = l(v) {
                s.border_width[side(BorderTopWidth)] = x.max(0.0);
            }
        }
        (BorderTopStyle | BorderRightStyle | BorderBottomStyle | BorderLeftStyle, Value::Kw(k)) => {
            let i = side(BorderTopStyle);
            s.border_style[i] = match *k {
                "solid" => BorderStyle::Solid,
                "dashed" => BorderStyle::Dashed,
                "dotted" => BorderStyle::Dotted,
                "double" => BorderStyle::Double,
                "groove" => BorderStyle::Groove,
                "ridge" => BorderStyle::Ridge,
                "inset" => BorderStyle::Inset,
                "outset" => BorderStyle::Outset,
                _ => BorderStyle::None,
            };
        }
        (BorderTopColor | BorderRightColor | BorderBottomColor | BorderLeftColor, Value::Color(c)) => s.border_color[side(BorderTopColor)] = *c,
        (BoxSizing, Value::Kw(k)) => s.border_box = *k == "border-box",
        (WhiteSpace, Value::Kw(k)) => {
            s.white_space = match *k {
                "pre" => self::WhiteSpace::Pre,
                "nowrap" => self::WhiteSpace::NoWrap,
                "pre-wrap" => self::WhiteSpace::PreWrap,
                "pre-line" => self::WhiteSpace::PreLine,
                _ => self::WhiteSpace::Normal,
            }
        }
        (ListStyleType, Value::Kw(k)) => {
            s.list_style = match *k {
                "none" => ListStyle::None,
                "circle" => ListStyle::Circle,
                "square" => ListStyle::Square,
                "decimal" => ListStyle::Decimal,
                "decimal-leading-zero" => ListStyle::DecimalLeadingZero,
                "lower-alpha" | "lower-latin" => ListStyle::LowerAlpha,
                "upper-alpha" | "upper-latin" => ListStyle::UpperAlpha,
                "lower-roman" => ListStyle::LowerRoman,
                "upper-roman" => ListStyle::UpperRoman,
                _ => ListStyle::Disc,
            }
        }
        (Visibility, Value::Kw(k)) => s.visible = *k == "visible",
        (FlexDirection, Value::Kw(k)) => {
            s.flex_column = k.starts_with("column");
            s.flex_reverse = k.ends_with("reverse");
        }
        (FlexWrap, Value::Kw(k)) => s.flex_wrap = *k != "nowrap",
        (JustifyContent, Value::Kw(k)) => {
            s.justify = match *k {
                "flex-end" | "end" | "right" => Justify::End,
                "center" => Justify::Center,
                "space-between" => Justify::SpaceBetween,
                "space-around" => Justify::SpaceAround,
                "space-evenly" => Justify::SpaceEvenly,
                _ => Justify::Start,
            }
        }
        (AlignItems, Value::Kw(k)) => s.align_items = align_kw(k),
        (AlignSelf, Value::Kw(k)) => s.align_self = if *k == "auto" { None } else { Some(align_kw(k)) },
        (FlexGrow, Value::Num(n)) => s.flex_grow = *n,
        (FlexShrink, Value::Num(n)) => s.flex_shrink = *n,
        (FlexBasis, Value::Kw(_)) => s.flex_basis = Sz::Auto,
        (FlexBasis, v) => s.flex_basis = l(v).unwrap_or(s.flex_basis),
        (RowGap, v) => s.row_gap = l(v).unwrap_or(s.row_gap),
        (ColumnGap, v) => s.column_gap = l(v).unwrap_or(s.column_gap),
        (BorderSpacing, v) => {
            if let Some(Sz::Px(x)) = l(v) {
                s.border_spacing = x.max(0.0);
            }
        }
        (BorderCollapse, Value::Kw(k)) => s.border_collapse = *k == "collapse",
        (VerticalAlign, Value::Kw(k)) => {
            s.vertical_align = match *k {
                "top" | "text-top" => VAlign::Top,
                "middle" => VAlign::Middle,
                "bottom" | "text-bottom" => VAlign::Bottom,
                "sub" => VAlign::Sub,
                "super" => VAlign::Super,
                _ => VAlign::Baseline,
            }
        }
        (TextIndent, v) => s.text_indent = l(v).unwrap_or(s.text_indent),
        (Float, Value::Kw(k)) => s.float = matches!(*k, "left" | "right" | "inline-start" | "inline-end"),
        (Position, Value::Kw(k)) => s.positioned_out = matches!(*k, "absolute" | "fixed"),
        _ => {}
    }
}

// ---- presentational hints (HTML "Rendering": attributes that map to CSS) ----

fn dim_attr(v: &str) -> Option<Len> {
    let v = v.trim();
    let digits: String = v.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    if digits.is_empty() {
        return None;
    }
    let n: f64 = digits.parse().ok()?;
    let n = crate::css::values::clampf(n);
    Some(if v[digits.len()..].starts_with('%') { Len::Pct(n) } else { Len::Px(n) })
}

fn ancestor_table(doc: &Document, n: NodeId) -> Option<NodeId> {
    let mut c = doc.nodes[n].parent;
    for _ in 0..4 {
        let p = c?;
        if doc.is_element(p, "table") {
            return Some(p);
        }
        c = doc.nodes[p].parent;
    }
    None
}

fn presentational_hints(doc: &Document, n: NodeId, name: &str, out: &mut Vec<Decl>) {
    let mut push = |prop: Prop, value: Value| out.push(Decl { prop, value, important: false });
    let attr = |a: &str| doc.attr(n, a);
    if let Some(a) = attr("align") {
        if matches!(name, "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "td" | "th" | "tr" | "caption" | "thead" | "tbody" | "tfoot") {
            let k = match a.trim().to_ascii_lowercase().as_str() {
                "center" | "middle" => Some("center"),
                "right" => Some("right"),
                "left" => Some("left"),
                "justify" => Some("justify"),
                _ => None,
            };
            if let Some(k) = k {
                push(Prop::TextAlign, Value::Kw(k));
            }
        } else if name == "table" && a.trim().eq_ignore_ascii_case("center") {
            push(Prop::MarginLeft, Value::Len(Len::Auto));
            push(Prop::MarginRight, Value::Len(Len::Auto));
        }
    }
    if let Some(c) = attr("bgcolor").and_then(attr_color) {
        if matches!(name, "body" | "table" | "tr" | "td" | "th" | "thead" | "tbody" | "tfoot") {
            push(Prop::BackgroundColor, Value::Color(c));
        }
    }
    if name == "body" {
        if let Some(c) = attr("text").and_then(attr_color) {
            push(Prop::Color, Value::Color(c));
        }
    }
    if matches!(name, "table" | "td" | "th" | "img" | "col" | "hr" | "iframe" | "video" | "canvas" | "embed" | "object" | "svg") {
        if let Some(l) = attr("width").and_then(dim_attr) {
            push(Prop::Width, Value::Len(l));
        }
    }
    if matches!(name, "table" | "td" | "th" | "tr" | "img" | "iframe" | "video" | "canvas" | "embed" | "object" | "svg") {
        if let Some(l) = attr("height").and_then(dim_attr) {
            push(Prop::Height, Value::Len(l));
        }
    }
    if matches!(name, "td" | "th" | "tr") {
        if let Some(v) = attr("valign") {
            let k = match v.trim().to_ascii_lowercase().as_str() {
                "top" => "top",
                "bottom" => "bottom",
                "baseline" => "baseline",
                _ => "middle",
            };
            push(Prop::VerticalAlign, Value::Kw(k));
        }
        if attr("nowrap").is_some() {
            push(Prop::WhiteSpace, Value::Kw("nowrap"));
        }
    }
    if name == "table" {
        if let Some(b) = attr("border") {
            let w = dim_attr(b).map_or(1.0, |l| if let Len::Px(v) = l { v } else { 1.0 });
            if w > 0.0 {
                for p in [Prop::BorderTopWidth, Prop::BorderRightWidth, Prop::BorderBottomWidth, Prop::BorderLeftWidth] {
                    push(p, Value::Len(Len::Px(w)));
                }
                for p in [Prop::BorderTopStyle, Prop::BorderRightStyle, Prop::BorderBottomStyle, Prop::BorderLeftStyle] {
                    push(p, Value::Kw("outset"));
                }
                for p in [Prop::BorderTopColor, Prop::BorderRightColor, Prop::BorderBottomColor, Prop::BorderLeftColor] {
                    push(p, Value::Color(Color::rgb(128, 128, 128)));
                }
            }
        }
        if let Some(Len::Px(v)) = attr("cellspacing").and_then(dim_attr) {
            push(Prop::BorderSpacing, Value::Len(Len::Px(v)));
        }
    }
    if matches!(name, "td" | "th") {
        if let Some(t) = ancestor_table(doc, n) {
            if let Some(Len::Px(v)) = doc.attr(t, "cellpadding").and_then(dim_attr) {
                for p in [Prop::PaddingTop, Prop::PaddingRight, Prop::PaddingBottom, Prop::PaddingLeft] {
                    push(p, Value::Len(Len::Px(v)));
                }
            }
            if doc.attr(t, "border").and_then(dim_attr).is_some_and(|l| l != Len::Px(0.0)) {
                for p in [Prop::BorderTopWidth, Prop::BorderRightWidth, Prop::BorderBottomWidth, Prop::BorderLeftWidth] {
                    push(p, Value::Len(Len::Px(1.0)));
                }
                for p in [Prop::BorderTopStyle, Prop::BorderRightStyle, Prop::BorderBottomStyle, Prop::BorderLeftStyle] {
                    push(p, Value::Kw("inset"));
                }
                for p in [Prop::BorderTopColor, Prop::BorderRightColor, Prop::BorderBottomColor, Prop::BorderLeftColor] {
                    push(p, Value::Color(Color::rgb(128, 128, 128)));
                }
            }
        }
    }
    if name == "font" {
        if let Some(c) = attr("color").and_then(attr_color) {
            push(Prop::Color, Value::Color(c));
        }
        if let Some(sv) = attr("size") {
            let sv = sv.trim();
            let (rel, digits) = match sv.as_bytes().first() {
                Some(b'+') => (1, &sv[1..]),
                Some(b'-') => (-1, &sv[1..]),
                _ => (0, sv),
            };
            if let Ok(k) = digits.parse::<i32>() {
                let k = if rel == 0 { k } else { 3 + rel * k };
                let px = [10.0, 13.0, 16.0, 18.0, 24.0, 32.0, 48.0][(k.clamp(1, 7) - 1) as usize];
                push(Prop::FontSize, Value::Len(Len::Px(px)));
            }
        }
        if let Some(f) = attr("face") {
            let f = f.to_ascii_lowercase();
            if f.contains("mono") || f.contains("courier") {
                push(Prop::FontFamily, Value::Mono(true));
            }
        }
    }
    if matches!(name, "ol" | "ul" | "li") {
        if let Some(t) = attr("type") {
            let k = match t.trim() {
                "1" => Some("decimal"),
                "a" => Some("lower-alpha"),
                "A" => Some("upper-alpha"),
                "i" => Some("lower-roman"),
                "I" => Some("upper-roman"),
                x if x.eq_ignore_ascii_case("disc") => Some("disc"),
                x if x.eq_ignore_ascii_case("circle") => Some("circle"),
                x if x.eq_ignore_ascii_case("square") => Some("square"),
                x if x.eq_ignore_ascii_case("none") => Some("none"),
                _ => None,
            };
            if let Some(k) = k {
                push(Prop::ListStyleType, Value::Kw(k));
            }
        }
    }
    if name == "hr" && attr("noshade").is_some() {
        for p in [Prop::BorderTopStyle, Prop::BorderRightStyle, Prop::BorderBottomStyle, Prop::BorderLeftStyle] {
            push(p, Value::Kw("solid"));
        }
    }
}
