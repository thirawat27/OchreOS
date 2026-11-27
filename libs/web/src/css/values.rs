//! CSS values: colors (CSS Color Level 4 syntaxes), lengths and numbers.

use super::tokenizer::Tok;

/// An sRGB color with alpha (not premultiplied).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Color = Color { r: 0, g: 0, b: 0, a: 255 };
    pub const WHITE: Color = Color { r: 255, g: 255, b: 255, a: 255 };

    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { r, g, b, a: 255 }
    }

    pub const fn hex(v: u32) -> Color {
        Color { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8, a: 255 }
    }

    /// `0xAARRGGBB`.
    pub fn to_argb(self) -> u32 {
        (self.a as u32) << 24 | (self.r as u32) << 16 | (self.g as u32) << 8 | self.b as u32
    }

    pub fn is_transparent(self) -> bool {
        self.a == 0
    }
}

const NAMED: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff),
    ("antiquewhite", 0xfaebd7),
    ("aqua", 0x00ffff),
    ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4),
    ("black", 0x000000),
    ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2),
    ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e),
    ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c),
    ("cyan", 0x00ffff),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400),
    ("darkgrey", 0xa9a9a9),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222),
    ("floralwhite", 0xfffaf0),
    ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xadff2f),
    ("grey", 0x808080),
    ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082),
    ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90),
    ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0),
    ("lime", 0x00ff00),
    ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("navy", 0x000080),
    ("oldlace", 0xfdf5e6),
    ("olive", 0x808000),
    ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500),
    ("orangered", 0xff4500),
    ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("pink", 0xffc0cb),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("purple", 0x800080),
    ("rebeccapurple", 0x663399),
    ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4),
    ("tan", 0xd2b48c),
    ("teal", 0x008080),
    ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee),
    ("wheat", 0xf5deb3),
    ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00),
    ("yellowgreen", 0x9acd32),
];

/// A named color (case-insensitive), including `transparent`.
pub fn named_color(name: &str) -> Option<Color> {
    if name.eq_ignore_ascii_case("transparent") {
        return Some(Color::TRANSPARENT);
    }
    NAMED.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|&(_, v)| Color::hex(v))
}

/// A legacy HTML color attribute value (`bgcolor`, `<font color>`): named or hex with or without `#`.
pub fn attr_color(s: &str) -> Option<Color> {
    let s = s.trim();
    if let Some(c) = named_color(s) {
        return Some(c);
    }
    let h = s.strip_prefix('#').unwrap_or(s);
    hex_color(h)
}

pub fn hex_color(h: &str) -> Option<Color> {
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let d = |i: usize| u8::from_str_radix(&h[i..i + 1], 16).unwrap_or(0);
    let dd = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0);
    Some(match h.len() {
        3 => Color { r: d(0) * 17, g: d(1) * 17, b: d(2) * 17, a: 255 },
        4 => Color { r: d(0) * 17, g: d(1) * 17, b: d(2) * 17, a: d(3) * 17 },
        6 => Color { r: dd(0), g: dd(2), b: dd(4), a: 255 },
        8 => Color { r: dd(0), g: dd(2), b: dd(4), a: dd(6) },
        _ => return None,
    })
}

pub(crate) fn abs(v: f64) -> f64 {
    if v < 0.0 { -v } else { v }
}

/// `floor` without `std` (exact for |v| < 2^52; larger values are integers already).
pub(crate) fn floor(v: f64) -> f64 {
    if !v.is_finite() || abs(v) >= 4.5e15 {
        return v;
    }
    let t = v as i64 as f64;
    if t > v { t - 1.0 } else { t }
}

/// Rounds half away from zero; NaN gives 0 and huge values saturate.
pub(crate) fn round(v: f64) -> f64 {
    if !v.is_finite() {
        return if v.is_nan() { 0.0 } else { v };
    }
    if v >= 0.0 { floor(v + 0.5) } else { -floor(-v + 0.5) }
}

fn clamp_u8(v: f64) -> u8 {
    if v.is_nan() {
        return 0;
    }
    round(v.clamp(0.0, 255.0)) as u8
}

/// Component tokens of a color function: numbers/percentages/`none`, the
/// separators already removed. Returns (values, slash position, legacy commas).
fn fn_args(args: &[Tok]) -> Option<([Option<&Tok>; 4], usize)> {
    let mut v: [Option<&Tok>; 4] = [None; 4];
    let mut n = 0;
    let mut slash = 0;
    let mut commas = 0;
    let mut last_comma = true;
    for t in args {
        match t {
            Tok::Ws => {}
            Tok::Comma => {
                if last_comma {
                    return None;
                }
                commas += 1;
                last_comma = true;
            }
            Tok::Delim('/') => {
                if slash != 0 || n != 3 || commas != 0 {
                    return None;
                }
                slash = n;
            }
            t => {
                if n == 4 {
                    return None;
                }
                v[n] = Some(t);
                n += 1;
                last_comma = false;
            }
        }
    }
    if commas > 0 && (commas + 1 != n || last_comma) {
        return None;
    }
    if n < 3 || (n == 4 && commas == 0 && slash == 0) {
        return None;
    }
    Some((v, n))
}

fn alpha(t: Option<&Tok>) -> Option<u8> {
    match t {
        None => Some(255),
        Some(Tok::Number(v, _)) => Some(clamp_u8(v.clamp(0.0, 1.0) * 255.0)),
        Some(Tok::Percentage(v)) => Some(clamp_u8(v.clamp(0.0, 100.0) / 100.0 * 255.0)),
        Some(Tok::Ident(s)) if s.eq_ignore_ascii_case("none") => Some(0),
        _ => None,
    }
}

fn hue(t: &Tok) -> Option<f64> {
    let deg = match t {
        Tok::Number(v, _) => *v,
        Tok::Dimension(v, u) => match u.as_str() {
            "deg" => *v,
            "rad" => v * 180.0 / core::f64::consts::PI,
            "grad" => v * 0.9,
            "turn" => v * 360.0,
            _ => return None,
        },
        Tok::Ident(s) if s.eq_ignore_ascii_case("none") => 0.0,
        _ => return None,
    };
    if !deg.is_finite() {
        return Some(0.0);
    }
    Some(deg - 360.0 * floor(deg / 360.0))
}

fn pct(t: &Tok, legacy: bool) -> Option<f64> {
    match t {
        Tok::Percentage(v) => Some(v.clamp(0.0, 100.0) / 100.0),
        Tok::Number(v, _) if !legacy => Some(v.clamp(0.0, 100.0) / 100.0),
        Tok::Ident(s) if !legacy && s.eq_ignore_ascii_case("none") => Some(0.0),
        _ => None,
    }
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let f = |n: f64| {
        let k = (n + h / 30.0) - 12.0 * floor((n + h / 30.0) / 12.0);
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (f(0.0), f(8.0), f(4.0))
}

/// `rgb()`, `rgba()`, `hsl()` or `hsla()` with its argument tokens.
pub fn color_function(name: &str, args: &[Tok]) -> Option<Color> {
    let (v, n) = fn_args(args)?;
    let legacy = args.iter().any(|t| matches!(t, Tok::Comma));
    let a = if n == 4 { alpha(v[3])? } else { 255 };
    match name.to_ascii_lowercase().as_str() {
        "rgb" | "rgba" => {
            let mut c = [0u8; 3];
            let mut kinds = [0u8; 3];
            for i in 0..3 {
                let t = v[i]?;
                (c[i], kinds[i]) = match t {
                    Tok::Number(x, _) => (clamp_u8(*x), 1),
                    Tok::Percentage(x) => (clamp_u8(x.clamp(0.0, 100.0) / 100.0 * 255.0), 2),
                    Tok::Ident(s) if !legacy && s.eq_ignore_ascii_case("none") => (0, 0),
                    _ => return None,
                };
            }
            // The legacy syntax may not mix numbers and percentages.
            if legacy && (kinds[0] != kinds[1] || kinds[1] != kinds[2]) {
                return None;
            }
            Some(Color { r: c[0], g: c[1], b: c[2], a })
        }
        "hsl" | "hsla" => {
            let h = hue(v[0]?)?;
            let s = pct(v[1]?, legacy)?;
            let l = pct(v[2]?, legacy)?;
            let (r, g, b) = hsl_to_rgb(h, s, l);
            Some(Color { r: clamp_u8(r * 255.0), g: clamp_u8(g * 255.0), b: clamp_u8(b * 255.0), a })
        }
        _ => None,
    }
}

/// Parses a color from component tokens (white space around it allowed).
/// `currentcolor` is not handled here.
pub fn parse_color(toks: &[Tok]) -> Option<Color> {
    let toks = trim(toks);
    match toks {
        [Tok::Ident(s)] => named_color(s),
        [Tok::Hash(h, _)] => hex_color(h),
        [Tok::Function(f), args @ .., Tok::RParen] => color_function(f, args),
        _ => None,
    }
}

/// Strips leading and trailing white space tokens.
pub fn trim(mut t: &[Tok]) -> &[Tok] {
    while let [Tok::Ws, rest @ ..] = t {
        t = rest;
    }
    while let [rest @ .., Tok::Ws] = t {
        t = rest;
    }
    t
}

/// A length or percentage before computation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Len {
    Px(f32),
    Em(f32),
    Rem(f32),
    Pct(f32),
    Vw(f32),
    Vh(f32),
    Auto,
    /// `none` (max-width/max-height).
    None,
}

/// Largest magnitude kept for any length, in px.
pub const MAX_PX: f64 = 1.0e7;

pub(crate) fn clampf(v: f64) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-MAX_PX, MAX_PX) as f32 }
}

/// A `<length>` or `<percentage>` token. Unitless zero is a length.
pub fn length(t: &Tok) -> Option<Len> {
    Some(match t {
        Tok::Number(v, _) if *v == 0.0 => Len::Px(0.0),
        Tok::Percentage(v) => Len::Pct(clampf(*v)),
        Tok::Dimension(v, u) => {
            let v = *v;
            match u.as_str() {
                "px" => Len::Px(clampf(v)),
                "em" => Len::Em(clampf(v)),
                "rem" => Len::Rem(clampf(v)),
                "ex" | "ch" => Len::Em(clampf(v * 0.5)),
                "pt" => Len::Px(clampf(v * 4.0 / 3.0)),
                "pc" => Len::Px(clampf(v * 16.0)),
                "in" => Len::Px(clampf(v * 96.0)),
                "cm" => Len::Px(clampf(v * 96.0 / 2.54)),
                "mm" => Len::Px(clampf(v * 96.0 / 25.4)),
                "q" => Len::Px(clampf(v * 96.0 / 101.6)),
                "vw" | "vi" => Len::Vw(clampf(v)),
                "vh" | "vb" | "vmin" | "vmax" | "svh" | "lvh" | "dvh" => Len::Vh(clampf(v)),
                _ => return None,
            }
        }
        _ => return None,
    })
}
