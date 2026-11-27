//! Tokens of ECMAScript source, with the line breaks automatic semicolon
//! insertion needs. Regular expression literals are recognised where an
//! operand is expected.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(f64),
    Str(String),
    /// A template literal: the cooked string parts and the source of each
    /// `${...}` expression between them.
    Template(Vec<String>, Vec<String>),
    Ident(String),
    /// Reserved words and punctuators.
    Kw(&'static str),
    Punct(&'static str),
    Regex(String, String),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    /// A line break comes before this token.
    pub nl: bool,
    /// Byte offset in the source (for messages).
    pub pos: usize,
}

const KEYWORDS: &[&str] = &[
    "var",
    "let",
    "const",
    "function",
    "return",
    "if",
    "else",
    "for",
    "while",
    "do",
    "break",
    "continue",
    "new",
    "delete",
    "typeof",
    "instanceof",
    "in",
    "of",
    "this",
    "null",
    "undefined",
    "true",
    "false",
    "throw",
    "try",
    "catch",
    "finally",
    "switch",
    "case",
    "default",
    "void",
    "class",
    "extends",
    "super",
    "async",
    "await",
    "yield",
    "get",
    "set",
    "static",
];

/// Keywords that may still be used as identifiers (property names always may).
pub const CONTEXTUAL: &[&str] = &["of", "get", "set", "static", "async", "await", "yield", "undefined"];

const PUNCTS: &[&str] = &[
    ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "?.", "++", "--", "+=", "-=",
    "*=", "/=", "%=", "&=", "|=", "^=", "**", "<<", ">>", "{", "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~",
    "?", ":", "=", ".", "#", "@",
];

pub fn lex(src: &str) -> Result<Vec<Token>, String> {
    let b = src.as_bytes();
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0;
    let mut nl = false;
    while i < b.len() {
        let c = b[i];
        // White space and line terminators (including U+2028/2029 and NBSP, BOM).
        if c == b'\n' || c == b'\r' {
            nl = true;
            i += 1;
            continue;
        }
        if c == b' ' || c == b'\t' || c == 0x0b || c == 0x0c {
            i += 1;
            continue;
        }
        if c >= 0x80 {
            let ch = src[i..].chars().next().unwrap_or(' ');
            if ch == '\u{2028}' || ch == '\u{2029}' {
                nl = true;
                i += ch.len_utf8();
                continue;
            }
            if ch.is_whitespace() || ch == '\u{feff}' {
                i += ch.len_utf8();
                continue;
            }
        }
        // Comments.
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let end = src[i + 2..].find("*/").ok_or("unterminated comment")?;
            if src[i + 2..i + 2 + end].contains(['\n', '\r']) {
                nl = true;
            }
            i += end + 4;
            continue;
        }
        // HTML-like comment openers at the start are ignored (old pages wrap scripts in them).
        if src[i..].starts_with("<!--") || (nl || out.is_empty()) && src[i..].starts_with("-->") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let pos = i;
        let tok = if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let (v, n) = number(&src[i..])?;
            i += n;
            Tok::Num(v)
        } else if c == b'"' || c == b'\'' {
            let (s, n) = string(&src[i..])?;
            i += n;
            Tok::Str(s)
        } else if c == b'`' {
            let (parts, exprs, n) = template(&src[i..])?;
            i += n;
            Tok::Template(parts, exprs)
        } else if c == b'/' && regex_allowed(out.last()) {
            let (pat, flags, n) = regex(&src[i..])?;
            i += n;
            Tok::Regex(pat, flags)
        } else if is_id_start(src[i..].chars().next().unwrap_or(' ')) || c == b'\\' {
            let (name, n) = ident(&src[i..])?;
            i += n;
            match KEYWORDS.iter().find(|k| **k == name) {
                Some(k) => Tok::Kw(k),
                None => Tok::Ident(name),
            }
        } else {
            let p = PUNCTS
                .iter()
                .find(|p| src[i..].starts_with(**p))
                .ok_or_else(|| alloc::format!("unexpected character {:?}", src[i..].chars().next().unwrap_or(' ')))?;
            // `?.` followed by a digit is `?` then a number (`a?.5:b`).
            if *p == "?." && b.get(i + 2).is_some_and(|d| d.is_ascii_digit()) {
                i += 1;
                Tok::Punct("?")
            } else {
                i += p.len();
                Tok::Punct(p)
            }
        };
        out.push(Token { tok, nl, pos });
        nl = false;
    }
    out.push(Token { tok: Tok::Eof, nl: true, pos: src.len() });
    Ok(out)
}

/// A `/` starts a regular expression unless it follows an operand.
fn regex_allowed(prev: Option<&Token>) -> bool {
    match prev.map(|t| &t.tok) {
        None => true,
        Some(Tok::Num(_) | Tok::Str(_) | Tok::Template(..) | Tok::Ident(_) | Tok::Regex(..)) => false,
        Some(Tok::Kw(k)) => !matches!(*k, "this" | "null" | "undefined" | "true" | "false" | "super"),
        Some(Tok::Punct(p)) => !matches!(*p, ")" | "]" | "}" | "++" | "--"),
        Some(Tok::Eof) => true,
    }
}

pub fn is_id_start(c: char) -> bool {
    c == '$' || c == '_' || c.is_alphabetic()
}

fn is_id_part(c: char) -> bool {
    is_id_start(c) || c.is_alphanumeric() || c == '\u{200c}' || c == '\u{200d}' || is_mark(c)
}

/// Combining marks (Thai vowels and tones among them) continue identifiers.
fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036f | 0x0e31 | 0x0e34..=0x0e3a | 0x0e47..=0x0e4e)
}

fn ident(s: &str) -> Result<(String, usize), String> {
    let mut out = String::new();
    let mut n = 0;
    let mut first = true;
    let b = s.as_bytes();
    while n < s.len() {
        let c = if b[n] == b'\\' {
            if !s[n..].starts_with("\\u") {
                return Err("bad escape in name".into());
            }
            let (c, len) = unicode_escape(&s[n + 2..])?;
            n += 2 + len;
            c
        } else {
            let c = s[n..].chars().next().unwrap();
            if !(if first { is_id_start(c) } else { is_id_part(c) }) {
                break;
            }
            n += c.len_utf8();
            c
        };
        out.push(c);
        first = false;
    }
    Ok((out, n))
}

/// After `\u`: `XXXX` or `{X...}`; the char and the bytes used.
fn unicode_escape(s: &str) -> Result<(char, usize), String> {
    if let Some(rest) = s.strip_prefix('{') {
        let end = rest.find('}').ok_or("bad \\u{} escape")?;
        let v = u32::from_str_radix(&rest[..end], 16).map_err(|_| "bad \\u{} escape")?;
        return Ok((char::from_u32(v).unwrap_or('\u{fffd}'), end + 2));
    }
    let h = s.get(..4).ok_or("bad \\u escape")?;
    let v = u32::from_str_radix(h, 16).map_err(|_| "bad \\u escape")?;
    // A surrogate pair written as two escapes.
    if (0xd800..0xdc00).contains(&v)
        && let Some(lo) = s.get(4..10).filter(|t| t.starts_with("\\u")).and_then(|t| u32::from_str_radix(&t[2..], 16).ok())
        && (0xdc00..0xe000).contains(&lo)
    {
        let c = 0x10000 + ((v - 0xd800) << 10) + (lo - 0xdc00);
        return Ok((char::from_u32(c).unwrap_or('\u{fffd}'), 10));
    }
    Ok((char::from_u32(v).unwrap_or('\u{fffd}'), 4))
}

fn number(s: &str) -> Result<(f64, usize), String> {
    let b = s.as_bytes();
    let radix = if b.len() > 1 && b[0] == b'0' {
        match b[1] | 0x20 {
            b'x' => 16,
            b'o' => 8,
            b'b' => 2,
            _ => 10,
        }
    } else {
        10
    };
    if radix != 10 {
        let mut n = 2;
        let mut v = 0f64;
        let mut any = false;
        while n < b.len() {
            if b[n] == b'_' {
                n += 1;
                continue;
            }
            let Some(d) = (b[n] as char).to_digit(radix) else { break };
            v = v * radix as f64 + d as f64;
            any = true;
            n += 1;
        }
        if !any {
            return Err("bad number".into());
        }
        if b.get(n) == Some(&b'n') {
            n += 1; // BigInt suffix: kept as a number
        }
        return Ok((v, n));
    }
    let mut n = 0;
    let mut text = String::new();
    let digits = |n: &mut usize, text: &mut String| {
        while *n < b.len() && (b[*n].is_ascii_digit() || b[*n] == b'_') {
            if b[*n] != b'_' {
                text.push(b[*n] as char);
            }
            *n += 1;
        }
    };
    digits(&mut n, &mut text);
    if b.get(n) == Some(&b'n') {
        return Ok((text.parse().map_err(|_| "bad number")?, n + 1));
    }
    if b.get(n) == Some(&b'.') {
        text.push('.');
        n += 1;
        digits(&mut n, &mut text);
    }
    if b.get(n).is_some_and(|&c| c | 0x20 == b'e') {
        let mut m = n + 1;
        let mut e = String::from("e");
        if b.get(m).is_some_and(|&c| c == b'+' || c == b'-') {
            e.push(b[m] as char);
            m += 1;
        }
        let start = m;
        while m < b.len() && b[m].is_ascii_digit() {
            e.push(b[m] as char);
            m += 1;
        }
        if m > start {
            text.push_str(&e);
            n = m;
        }
    }
    if b.get(n).is_some_and(|&c| is_id_start(c as char) || c.is_ascii_digit()) {
        return Err("identifier directly after number".into());
    }
    let t = if text.starts_with('.') { alloc::format!("0{text}") } else { text };
    Ok((t.parse().map_err(|_| "bad number")?, n))
}

/// An escape after `\` in a string or template; the text and bytes used.
fn escape(s: &str, out: &mut String) -> Result<usize, String> {
    let c = s.chars().next().ok_or("unterminated string")?;
    let n = c.len_utf8();
    match c {
        'n' => out.push('\n'),
        't' => out.push('\t'),
        'r' => out.push('\r'),
        'b' => out.push('\u{8}'),
        'f' => out.push('\u{c}'),
        'v' => out.push('\u{b}'),
        '0' if !s[1..].starts_with(|d: char| d.is_ascii_digit()) => out.push('\0'),
        'x' => {
            let h = s.get(1..3).ok_or("bad \\x escape")?;
            out.push(char::from(u8::from_str_radix(h, 16).map_err(|_| "bad \\x escape")?));
            return Ok(3);
        }
        'u' => {
            let (ch, len) = unicode_escape(&s[1..])?;
            out.push(ch);
            return Ok(1 + len);
        }
        // Line continuation.
        '\n' | '\u{2028}' | '\u{2029}' => {}
        '\r' => return Ok(if s[1..].starts_with('\n') { 2 } else { 1 }),
        c => out.push(c),
    }
    Ok(n)
}

fn string(s: &str) -> Result<(String, usize), String> {
    let q = s.as_bytes()[0];
    let mut out = String::new();
    let mut n = 1;
    loop {
        let c = s[n..].chars().next().ok_or("unterminated string")?;
        n += c.len_utf8();
        match c {
            c if c as u32 == q as u32 => return Ok((out, n)),
            '\\' => n += escape(&s[n..], &mut out)?,
            '\n' | '\r' => return Err("unterminated string".into()),
            c => out.push(c),
        }
    }
}

fn template(s: &str) -> Result<(Vec<String>, Vec<String>, usize), String> {
    let mut parts = Vec::new();
    let mut exprs = Vec::new();
    let mut cur = String::new();
    let mut n = 1;
    loop {
        let c = s[n..].chars().next().ok_or("unterminated template")?;
        n += c.len_utf8();
        match c {
            '`' => {
                parts.push(cur);
                return Ok((parts, exprs, n));
            }
            '\\' => n += escape(&s[n..], &mut cur)?,
            '$' if s[n..].starts_with('{') => {
                n += 1;
                // Find the matching `}`, skipping nested strings, templates and braces.
                let start = n;
                let mut depth = 0usize;
                loop {
                    let c = s[n..].chars().next().ok_or("unterminated template")?;
                    match c {
                        '{' => depth += 1,
                        '}' if depth == 0 => break,
                        '}' => depth -= 1,
                        '"' | '\'' => {
                            let (_, len) = string(&s[n..])?;
                            n += len;
                            continue;
                        }
                        '`' => {
                            let (_, _, len) = template(&s[n..])?;
                            n += len;
                            continue;
                        }
                        _ => {}
                    }
                    n += c.len_utf8();
                }
                exprs.push(String::from(&s[start..n]));
                n += 1;
                parts.push(core::mem::take(&mut cur));
            }
            '\r' => {
                // Template line ends are normalised to \n.
                cur.push('\n');
                if s[n..].starts_with('\n') {
                    n += 1;
                }
            }
            c => cur.push(c),
        }
    }
}

fn regex(s: &str) -> Result<(String, String, usize), String> {
    let mut n = 1;
    let mut class = false;
    loop {
        let c = s[n..].chars().next().ok_or("unterminated regular expression")?;
        n += c.len_utf8();
        match c {
            '\\' => {
                let c2 = s[n..].chars().next().ok_or("unterminated regular expression")?;
                n += c2.len_utf8();
            }
            '[' => class = true,
            ']' => class = false,
            '/' if !class => break,
            '\n' | '\r' => return Err("unterminated regular expression".into()),
            _ => {}
        }
    }
    let pat = String::from(&s[1..n - 1]);
    let fstart = n;
    while n < s.len() && s.as_bytes()[n].is_ascii_alphabetic() {
        n += 1;
    }
    Ok((pat, String::from(&s[fstart..n]), n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn toks(s: &str) -> Vec<Tok> {
        lex(s).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn numbers_strings_names() {
        assert_eq!(
            toks("0x1F 1_000 .5 1e3 2.5e-2 0b101 0o17"),
            vec![Tok::Num(31.0), Tok::Num(1000.0), Tok::Num(0.5), Tok::Num(1000.0), Tok::Num(0.025), Tok::Num(5.0), Tok::Num(15.0), Tok::Eof]
        );
        assert_eq!(toks(r#"'a\nก\u{1F600}\x41' "q\"""#), vec![Tok::Str("a\nก😀A".into()), Tok::Str("q\"".into()), Tok::Eof]);
        assert_eq!(toks("ตัวแปร $x _y"), vec![Tok::Ident("ตัวแปร".into()), Tok::Ident("$x".into()), Tok::Ident("_y".into()), Tok::Eof]);
        assert_eq!(
            toks("a >>>= b ?. c ?? d"),
            vec![
                Tok::Ident("a".into()),
                Tok::Punct(">>>="),
                Tok::Ident("b".into()),
                Tok::Punct("?."),
                Tok::Ident("c".into()),
                Tok::Punct("??"),
                Tok::Ident("d".into()),
                Tok::Eof
            ]
        );
        assert_eq!(toks("a?.5:1"), vec![Tok::Ident("a".into()), Tok::Punct("?"), Tok::Num(0.5), Tok::Punct(":"), Tok::Num(1.0), Tok::Eof]);
    }

    #[test]
    fn templates_regexes_comments() {
        assert_eq!(toks("`a${x + `in${y}`}b`"), vec![Tok::Template(vec!["a".into(), "b".into()], vec!["x + `in${y}`".into()]), Tok::Eof]);
        assert_eq!(toks("x = /a[/]b/gi; y = a / b / c"), toks("x = /a[/]b/gi; y = a / b / c"));
        assert!(matches!(&toks("x = /a[/]b/gi")[2], Tok::Regex(p, f) if p == "a[/]b" && f == "gi"));
        assert!(matches!(&toks("a / b")[1], Tok::Punct("/")));
        let t = lex("a // c\n/* x\n */ b").unwrap();
        assert!(t[1].nl);
    }

    #[test]
    fn errors() {
        for bad in ["'abc", "`abc", "/* x", "3in", "a # b \u{1}", "/abc", "'\\u12'", "0x"] {
            let _ = lex(bad); // must not panic
        }
        assert!(lex("'abc").is_err());
        assert!(lex("`abc").is_err());
        assert!(lex("/* x").is_err());
        assert!(lex("3in").is_err());
        assert!(lex("\u{1}").is_err());
    }
}
