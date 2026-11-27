//! Character references (HTML "named character references" subset and
//! numeric references with the specification's replacement rules).

/// (name without `&` and `;`, replacement, matches without `;` (legacy)).
const NAMED: &[(&str, &str, bool)] = &[
    ("amp", "&", true),
    ("AMP", "&", true),
    ("lt", "<", true),
    ("LT", "<", true),
    ("gt", ">", true),
    ("GT", ">", true),
    ("quot", "\"", true),
    ("QUOT", "\"", true),
    ("apos", "'", false),
    ("nbsp", "\u{a0}", true),
    ("copy", "\u{a9}", true),
    ("COPY", "\u{a9}", true),
    ("reg", "\u{ae}", true),
    ("REG", "\u{ae}", true),
    ("deg", "\u{b0}", true),
    ("times", "\u{d7}", true),
    ("divide", "\u{f7}", true),
    ("laquo", "\u{ab}", true),
    ("raquo", "\u{bb}", true),
    ("middot", "\u{b7}", true),
    ("sect", "\u{a7}", true),
    ("para", "\u{b6}", true),
    ("plusmn", "\u{b1}", true),
    ("frac12", "\u{bd}", true),
    ("frac14", "\u{bc}", true),
    ("frac34", "\u{be}", true),
    ("cent", "\u{a2}", true),
    ("pound", "\u{a3}", true),
    ("yen", "\u{a5}", true),
    ("micro", "\u{b5}", true),
    ("shy", "\u{ad}", true),
    ("iexcl", "\u{a1}", true),
    ("iquest", "\u{bf}", true),
    ("auml", "\u{e4}", true),
    ("ouml", "\u{f6}", true),
    ("uuml", "\u{fc}", true),
    ("Auml", "\u{c4}", true),
    ("Ouml", "\u{d6}", true),
    ("Uuml", "\u{dc}", true),
    ("szlig", "\u{df}", true),
    ("eacute", "\u{e9}", true),
    ("egrave", "\u{e8}", true),
    ("aacute", "\u{e1}", true),
    ("agrave", "\u{e0}", true),
    ("ccedil", "\u{e7}", true),
    ("ntilde", "\u{f1}", true),
    ("hellip", "\u{2026}", false),
    ("mdash", "\u{2014}", false),
    ("ndash", "\u{2013}", false),
    ("lsquo", "\u{2018}", false),
    ("rsquo", "\u{2019}", false),
    ("ldquo", "\u{201c}", false),
    ("rdquo", "\u{201d}", false),
    ("sbquo", "\u{201a}", false),
    ("bdquo", "\u{201e}", false),
    ("bull", "\u{2022}", false),
    ("euro", "\u{20ac}", false),
    ("trade", "\u{2122}", false),
    ("larr", "\u{2190}", false),
    ("uarr", "\u{2191}", false),
    ("rarr", "\u{2192}", false),
    ("darr", "\u{2193}", false),
    ("harr", "\u{2194}", false),
    ("minus", "\u{2212}", false),
    ("le", "\u{2264}", false),
    ("ge", "\u{2265}", false),
    ("ne", "\u{2260}", false),
    ("infin", "\u{221e}", false),
    ("prime", "\u{2032}", false),
    ("Prime", "\u{2033}", false),
    ("thinsp", "\u{2009}", false),
    ("ensp", "\u{2002}", false),
    ("emsp", "\u{2003}", false),
    ("zwnj", "\u{200c}", false),
    ("zwj", "\u{200d}", false),
    ("lrm", "\u{200e}", false),
    ("rlm", "\u{200f}", false),
    ("dagger", "\u{2020}", false),
    ("Dagger", "\u{2021}", false),
    ("permil", "\u{2030}", false),
    ("lsaquo", "\u{2039}", false),
    ("rsaquo", "\u{203a}", false),
    ("hearts", "\u{2665}", false),
];

/// Longest named reference at the start of `s` (after the `&`): (replacement,
/// bytes consumed, whether it ended with `;`).
pub fn match_named(s: &str) -> Option<(&'static str, usize, bool)> {
    let mut best: Option<(&'static str, usize, bool)> = None;
    for &(name, rep, legacy) in NAMED {
        if !s.starts_with(name) {
            continue;
        }
        let semi = s.as_bytes().get(name.len()) == Some(&b';');
        let len = name.len() + semi as usize;
        if (semi || legacy) && best.is_none_or(|b| len > b.1) {
            best = Some((rep, len, semi));
        }
    }
    best
}

/// The character for numeric reference value `v` (already capped at 0x110000).
pub fn numeric(v: u32) -> char {
    const C1: [u32; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C,
        0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
    ];
    let v = match v {
        0 => 0xFFFD,
        0x80..=0x9F => C1[(v - 0x80) as usize],
        _ => v,
    };
    // Surrogates and values past U+10FFFF are not characters: from_u32 refuses them.
    char::from_u32(v).unwrap_or('\u{FFFD}')
}
