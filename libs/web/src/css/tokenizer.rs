//! CSS tokenizer (CSS Syntax Module Level 3, section 4).

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Function(String),
    AtKeyword(String),
    /// Value and whether it is an "id" hash (would start an identifier).
    Hash(String, bool),
    Str(String),
    BadStr,
    Url(String),
    BadUrl,
    Delim(char),
    /// Value and whether it was written as an integer.
    Number(f64, bool),
    Percentage(f64),
    /// Value and unit (lowercased).
    Dimension(f64, String),
    Ws,
    Cdo,
    Cdc,
    Colon,
    Semicolon,
    Comma,
    LBracket,
    RBracket,
    LParen,
    RParen,
    LBrace,
    RBrace,
}

impl Tok {
    pub fn is_ws(&self) -> bool {
        matches!(self, Tok::Ws)
    }
    /// The identifier, if this is one (case kept).
    pub fn ident(&self) -> Option<&str> {
        match self {
            Tok::Ident(s) => Some(s),
            _ => None,
        }
    }
}

struct Lexer<'a> {
    s: &'a str,
    pos: usize,
    out: Vec<Tok>,
}

fn name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c as u32 >= 0x80
}

fn name_char(c: char) -> bool {
    name_start(c) || c.is_ascii_digit() || c == '-'
}

fn valid_escape(a: Option<char>, b: Option<char>) -> bool {
    a == Some('\\') && b.is_some_and(|b| b != '\n')
}

fn starts_ident(a: Option<char>, b: Option<char>, c: Option<char>) -> bool {
    match a {
        Some('-') => b.is_some_and(|b| name_start(b) || b == '-') || valid_escape(b, c),
        Some('\\') => valid_escape(a, b),
        Some(a) => name_start(a),
        None => false,
    }
}

fn starts_number(a: Option<char>, b: Option<char>, c: Option<char>) -> bool {
    match a {
        Some('+' | '-') => b.is_some_and(|b| b.is_ascii_digit()) || (b == Some('.') && c.is_some_and(|c| c.is_ascii_digit())),
        Some('.') => b.is_some_and(|b| b.is_ascii_digit()),
        Some(a) => a.is_ascii_digit(),
        None => false,
    }
}

impl Lexer<'_> {
    fn peek(&self, n: usize) -> Option<char> {
        self.s[self.pos..].chars().nth(n)
    }
    fn next(&mut self) -> Option<char> {
        let c = self.s[self.pos..].chars().next()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    /// After a `\`: the escaped code point.
    fn escape(&mut self) -> char {
        let Some(c) = self.next() else { return '\u{FFFD}' };
        if !c.is_ascii_hexdigit() {
            return c;
        }
        let mut v = c.to_digit(16).unwrap_or(0);
        for _ in 0..5 {
            match self.peek(0).and_then(|d| d.to_digit(16)) {
                Some(d) => {
                    v = v * 16 + d;
                    self.pos += 1;
                }
                None => break,
            }
        }
        if matches!(self.peek(0), Some(' ' | '\t' | '\n')) {
            self.pos += 1;
        }
        if v == 0 { '\u{FFFD}' } else { char::from_u32(v).unwrap_or('\u{FFFD}') }
    }

    fn name(&mut self) -> String {
        let mut s = String::new();
        loop {
            match self.peek(0) {
                Some(c) if name_char(c) => {
                    s.push(c);
                    self.pos += c.len_utf8();
                }
                Some('\\') if valid_escape(Some('\\'), self.peek(1)) => {
                    self.pos += 1;
                    s.push(self.escape());
                }
                _ => return s,
            }
        }
    }

    fn number(&mut self) -> (f64, bool) {
        let start = self.pos;
        let b = self.s.as_bytes();
        let mut i = self.pos;
        let mut int = true;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i + 1 < b.len() && b[i] == b'.' && b[i + 1].is_ascii_digit() {
            int = false;
            i += 1;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
            let mut j = i + 1;
            if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                j += 1;
            }
            if j < b.len() && b[j].is_ascii_digit() {
                int = false;
                i = j;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
        }
        self.pos = i;
        let repr = &self.s[start..i];
        let v: f64 = repr.parse().unwrap_or(0.0);
        (if v.is_nan() { 0.0 } else { v }, int)
    }

    fn numeric(&mut self) -> Tok {
        let (v, int) = self.number();
        if starts_ident(self.peek(0), self.peek(1), self.peek(2)) {
            let mut u = self.name();
            u.make_ascii_lowercase();
            Tok::Dimension(v, u)
        } else if self.peek(0) == Some('%') {
            self.pos += 1;
            Tok::Percentage(v)
        } else {
            Tok::Number(v, int)
        }
    }

    fn string(&mut self, q: char) -> Tok {
        let mut s = String::new();
        loop {
            match self.next() {
                None => return Tok::Str(s),
                Some(c) if c == q => return Tok::Str(s),
                Some('\n') => {
                    self.pos -= 1;
                    return Tok::BadStr;
                }
                Some('\\') => match self.peek(0) {
                    None => {}
                    Some('\n') => self.pos += 1,
                    Some(_) => s.push(self.escape()),
                },
                Some(c) => s.push(c),
            }
        }
    }

    fn bad_url_rest(&mut self) {
        loop {
            match self.next() {
                None | Some(')') => return,
                Some('\\') if self.peek(0).is_some() => {
                    self.escape();
                }
                _ => {}
            }
        }
    }

    fn url(&mut self) -> Tok {
        let mut s = String::new();
        while matches!(self.peek(0), Some(' ' | '\t' | '\n')) {
            self.pos += 1;
        }
        loop {
            match self.next() {
                None | Some(')') => return Tok::Url(s),
                Some(' ' | '\t' | '\n') => {
                    while matches!(self.peek(0), Some(' ' | '\t' | '\n')) {
                        self.pos += 1;
                    }
                    return match self.peek(0) {
                        None => Tok::Url(s),
                        Some(')') => {
                            self.pos += 1;
                            Tok::Url(s)
                        }
                        _ => {
                            self.bad_url_rest();
                            Tok::BadUrl
                        }
                    };
                }
                Some('"' | '\'' | '(') => {
                    self.bad_url_rest();
                    return Tok::BadUrl;
                }
                Some(c) if (c as u32) < 0x20 && c != '\t' || c == '\x7f' => {
                    self.bad_url_rest();
                    return Tok::BadUrl;
                }
                Some('\\') => {
                    if self.peek(0).is_some_and(|c| c != '\n') {
                        s.push(self.escape());
                    } else {
                        self.bad_url_rest();
                        return Tok::BadUrl;
                    }
                }
                Some(c) => s.push(c),
            }
        }
    }

    fn ident_like(&mut self) -> Tok {
        let n = self.name();
        if self.peek(0) == Some('(') {
            self.pos += 1;
            if n.eq_ignore_ascii_case("url") {
                let save = self.pos;
                while matches!(self.peek(0), Some(' ' | '\t' | '\n')) {
                    self.pos += 1;
                }
                if matches!(self.peek(0), Some('"' | '\'')) {
                    self.pos = save;
                    return Tok::Function(n);
                }
                self.pos = save;
                return self.url();
            }
            return Tok::Function(n);
        }
        Tok::Ident(n)
    }

    fn token(&mut self) -> Option<Tok> {
        let c = self.peek(0)?;
        let (c1, c2) = (self.peek(1), self.peek(2));
        let t = match c {
            ' ' | '\t' | '\n' => {
                while matches!(self.peek(0), Some(' ' | '\t' | '\n')) {
                    self.pos += 1;
                }
                Tok::Ws
            }
            '"' | '\'' => {
                self.pos += 1;
                self.string(c)
            }
            '#' => {
                if c1.is_some_and(name_char) || valid_escape(c1, c2) {
                    self.pos += 1;
                    let id = starts_ident(self.peek(0), self.peek(1), self.peek(2));
                    Tok::Hash(self.name(), id)
                } else {
                    self.pos += 1;
                    Tok::Delim('#')
                }
            }
            '(' | ')' | '[' | ']' | '{' | '}' | ',' | ':' | ';' => {
                self.pos += 1;
                match c {
                    '(' => Tok::LParen,
                    ')' => Tok::RParen,
                    '[' => Tok::LBracket,
                    ']' => Tok::RBracket,
                    '{' => Tok::LBrace,
                    '}' => Tok::RBrace,
                    ',' => Tok::Comma,
                    ':' => Tok::Colon,
                    _ => Tok::Semicolon,
                }
            }
            '+' | '.' if starts_number(Some(c), c1, c2) => self.numeric(),
            '-' if starts_number(Some(c), c1, c2) => self.numeric(),
            '-' if c1 == Some('-') && c2 == Some('>') => {
                self.pos += 3;
                Tok::Cdc
            }
            '-' if starts_ident(Some(c), c1, c2) => self.ident_like(),
            '<' if self.s[self.pos..].starts_with("<!--") => {
                self.pos += 4;
                Tok::Cdo
            }
            '@' if starts_ident(c1, c2, self.peek(3)) => {
                self.pos += 1;
                Tok::AtKeyword(self.name())
            }
            '\\' if valid_escape(Some(c), c1) => self.ident_like(),
            _ if c.is_ascii_digit() => self.numeric(),
            _ if name_start(c) => self.ident_like(),
            _ => {
                self.pos += c.len_utf8();
                Tok::Delim(c)
            }
        };
        Some(t)
    }
}

/// Preprocesses (newlines, NUL) and tokenizes `src`. Comments are dropped.
pub fn tokenize(src: &str) -> Vec<Tok> {
    let mut s = String::with_capacity(src.len());
    let mut it = src.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                if it.peek() == Some(&'\n') {
                    it.next();
                }
                s.push('\n');
            }
            '\x0c' => s.push('\n'),
            '\0' => s.push('\u{FFFD}'),
            c => s.push(c),
        }
    }
    let mut l = Lexer { s: &s, pos: 0, out: Vec::new() };
    while l.pos < l.s.len() {
        if l.s[l.pos..].starts_with("/*") {
            match l.s[l.pos + 2..].find("*/") {
                Some(e) => l.pos += 2 + e + 2,
                None => l.pos = l.s.len(),
            }
            continue;
        }
        match l.token() {
            Some(t) => l.out.push(t),
            None => break,
        }
    }
    l.out
}
