//! HTML tokenizer (WHATWG HTML, "Tokenization"): the states that matter for
//! real pages. Parse errors are recovered as the specification says.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use super::entities;
use crate::dom::Attr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// Lowercase.
    pub name: String,
    pub attrs: Vec<Attr>,
    pub self_closing: bool,
}

impl Tag {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.name == name).map(|a| a.value.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Doctype(String),
    Start(Tag),
    End(String),
    Comment(String),
    /// A run of characters (never empty).
    Text(String),
    Eof,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Data,
    RcData,
    RawText,
    PlainText,
    TagOpen,
    EndTagOpen,
    TagName,
    BeforeAttrName,
    AttrName,
    AfterAttrName,
    BeforeAttrValue,
    AttrValueDq,
    AttrValueSq,
    AttrValueUnq,
    AfterAttrValueQuoted,
    SelfClosing,
    BogusComment,
    MarkupDecl,
    CommentStart,
    CommentStartDash,
    Comment,
    CommentEndDash,
    CommentEnd,
    CommentEndBang,
    Doctype,
    BeforeDoctypeName,
    DoctypeName,
    AfterDoctypeName,
}

pub struct Tokenizer<'a> {
    src: &'a str,
    pos: usize,
    state: State,
    queue: VecDeque<Token>,
    text: String,
    tag: Tag,
    end: bool,
    attr_name: String,
    attr_val: String,
    has_attr: bool,
    comment: String,
    doctype: String,
    last_start: String,
    max_attrs: usize,
    done: bool,
}

fn is_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | ' ')
}

impl<'a> Tokenizer<'a> {
    pub fn new(src: &'a str, max_attrs: usize) -> Self {
        Tokenizer {
            src,
            pos: 0,
            state: State::Data,
            queue: VecDeque::new(),
            text: String::new(),
            tag: Tag { name: String::new(), attrs: Vec::new(), self_closing: false },
            end: false,
            attr_name: String::new(),
            attr_val: String::new(),
            has_attr: false,
            comment: String::new(),
            doctype: String::new(),
            last_start: String::new(),
            max_attrs,
            done: false,
        }
    }

    /// Switches to a text state (RCDATA, RAWTEXT, PLAINTEXT) after a start tag.
    pub fn set_state(&mut self, s: State) {
        self.state = s;
    }

    pub fn next_token(&mut self) -> Token {
        loop {
            if let Some(t) = self.queue.pop_front() {
                return t;
            }
            if self.done {
                return Token::Eof;
            }
            self.step();
        }
    }

    fn getc(&mut self) -> Option<char> {
        let c = self.src[self.pos..].chars().next()?;
        self.pos += c.len_utf8();
        if c == '\r' {
            if self.src.as_bytes().get(self.pos) == Some(&b'\n') {
                self.pos += 1;
            }
            return Some('\n');
        }
        Some(c)
    }

    /// Reconsume: step back over `c` (a CR LF pair reads again as LF).
    fn back(&mut self, c: Option<char>) {
        if let Some(c) = c {
            self.pos -= if c == '\n' { 1 } else { c.len_utf8() };
        }
    }

    /// Copies bytes up to the next one in `stops` (or the end) into `out`.
    fn run(&mut self, stops: &[u8], to_attr: bool) {
        let b = self.src.as_bytes();
        let mut i = self.pos;
        while i < b.len() && !stops.contains(&b[i]) {
            i += 1;
        }
        if i > self.pos {
            let s = &self.src[self.pos..i];
            if to_attr {
                self.attr_val.push_str(s)
            } else {
                self.text.push_str(s)
            }
            self.pos = i;
        }
    }

    fn flush_text(&mut self) {
        if !self.text.is_empty() {
            self.queue.push_back(Token::Text(core::mem::take(&mut self.text)));
        }
    }

    fn new_tag(&mut self, end: bool) {
        self.tag = Tag { name: String::new(), attrs: Vec::new(), self_closing: false };
        self.end = end;
        self.has_attr = false;
    }

    fn start_attr(&mut self) {
        self.finish_attr();
        self.has_attr = true;
        self.attr_name.clear();
        self.attr_val.clear();
    }

    fn finish_attr(&mut self) {
        if !self.has_attr {
            return;
        }
        self.has_attr = false;
        if self.tag.attrs.len() < self.max_attrs && !self.tag.attrs.iter().any(|a| a.name == self.attr_name) {
            self.tag.attrs.push(Attr { name: core::mem::take(&mut self.attr_name), value: core::mem::take(&mut self.attr_val) });
        }
    }

    fn emit_tag(&mut self) {
        self.finish_attr();
        self.flush_text();
        let tag = core::mem::replace(&mut self.tag, Tag { name: String::new(), attrs: Vec::new(), self_closing: false });
        if self.end {
            self.queue.push_back(Token::End(tag.name));
        } else {
            self.last_start.clone_from(&tag.name);
            self.queue.push_back(Token::Start(tag));
        }
        self.state = State::Data;
    }

    fn emit_comment(&mut self) {
        self.flush_text();
        self.queue.push_back(Token::Comment(core::mem::take(&mut self.comment)));
    }

    fn emit_doctype(&mut self) {
        self.flush_text();
        self.queue.push_back(Token::Doctype(core::mem::take(&mut self.doctype)));
    }

    fn eof(&mut self) {
        self.flush_text();
        self.done = true;
    }

    /// After `&`: decodes a character reference into the text or the attribute value.
    fn char_ref(&mut self, in_attr: bool) {
        let src: &'a str = self.src;
        let rest = &src[self.pos..];
        let b = rest.as_bytes();
        let out = |s: &mut Self, c: &str| if in_attr { s.attr_val.push_str(c) } else { s.text.push_str(c) };
        if b.first() == Some(&b'#') {
            let hex = matches!(b.get(1), Some(b'x' | b'X'));
            let start = if hex { 2 } else { 1 };
            let mut i = start;
            let mut v: u32 = 0;
            while i < b.len() {
                let d = match (b[i] as char).to_digit(if hex { 16 } else { 10 }) {
                    Some(d) => d,
                    None => break,
                };
                v = (v * if hex { 16 } else { 10 } + d).min(0x110000);
                i += 1;
            }
            if i == start {
                out(self, "&");
                return;
            }
            if b.get(i) == Some(&b';') {
                i += 1;
            }
            self.pos += i;
            let mut buf = [0u8; 4];
            let c = entities::numeric(v);
            out(self, c.encode_utf8(&mut buf));
            return;
        }
        match entities::match_named(rest) {
            Some((rep, len, semi)) => {
                let next = b.get(len).copied().unwrap_or(0);
                if in_attr && !semi && (next == b'=' || next.is_ascii_alphanumeric()) {
                    out(self, "&");
                } else {
                    self.pos += len;
                    out(self, rep);
                }
            }
            None => out(self, "&"),
        }
    }

    /// After `<` in RCDATA/RAWTEXT: an end tag for the open element, or text.
    fn text_end_tag(&mut self) {
        let rest = &self.src.as_bytes()[self.pos..];
        let n = self.last_start.len();
        let ok = rest.first() == Some(&b'/')
            && rest.len() > n
            && rest[1..=n].eq_ignore_ascii_case(self.last_start.as_bytes())
            && matches!(rest.get(n + 1), Some(b'\t' | b'\n' | b'\x0c' | b'\r' | b' ' | b'/' | b'>'));
        if ok {
            self.pos += 1 + n;
            self.new_tag(true);
            self.tag.name.clone_from(&self.last_start);
            self.state = State::TagName;
        } else {
            self.text.push('<');
        }
    }

    fn step(&mut self) {
        use State::*;
        match self.state {
            Data => {
                self.run(b"<&\r\0", false);
                match self.getc() {
                    None => self.eof(),
                    Some('&') => self.char_ref(false),
                    Some('<') => self.state = TagOpen,
                    Some('\0') => {}
                    Some(c) => self.text.push(c),
                }
            }
            RcData | RawText => {
                let rc = self.state == RcData;
                self.run(if rc { b"<&\r\0" } else { b"<\r\0" }, false);
                match self.getc() {
                    None => self.eof(),
                    Some('&') if rc => self.char_ref(false),
                    Some('<') => self.text_end_tag(),
                    Some('\0') => self.text.push('\u{FFFD}'),
                    Some(c) => self.text.push(c),
                }
            }
            PlainText => {
                self.run(b"\r\0", false);
                match self.getc() {
                    None => self.eof(),
                    Some('\0') => self.text.push('\u{FFFD}'),
                    Some(c) => self.text.push(c),
                }
            }
            TagOpen => match self.getc() {
                Some('!') => self.state = MarkupDecl,
                Some('/') => self.state = EndTagOpen,
                Some(c) if c.is_ascii_alphabetic() => {
                    self.new_tag(false);
                    self.back(Some(c));
                    self.state = TagName;
                }
                Some('?') => {
                    self.comment.clear();
                    self.back(Some('?'));
                    self.state = BogusComment;
                }
                None => {
                    self.text.push('<');
                    self.eof();
                }
                c => {
                    self.text.push('<');
                    self.back(c);
                    self.state = Data;
                }
            },
            EndTagOpen => match self.getc() {
                Some(c) if c.is_ascii_alphabetic() => {
                    self.new_tag(true);
                    self.back(Some(c));
                    self.state = TagName;
                }
                Some('>') => self.state = Data,
                None => {
                    self.text.push_str("</");
                    self.eof();
                }
                c => {
                    self.comment.clear();
                    self.back(c);
                    self.state = BogusComment;
                }
            },
            TagName => match self.getc() {
                Some(c) if is_ws(c) => self.state = BeforeAttrName,
                Some('/') => self.state = SelfClosing,
                Some('>') => self.emit_tag(),
                Some('\0') => self.tag.name.push('\u{FFFD}'),
                Some(c) => self.tag.name.push(c.to_ascii_lowercase()),
                None => self.eof(),
            },
            BeforeAttrName => match self.getc() {
                Some(c) if is_ws(c) => {}
                c @ (Some('/' | '>') | None) => {
                    self.back(c);
                    self.state = AfterAttrName;
                }
                Some('=') => {
                    self.start_attr();
                    self.attr_name.push('=');
                    self.state = AttrName;
                }
                c => {
                    self.start_attr();
                    self.back(c);
                    self.state = AttrName;
                }
            },
            AttrName => match self.getc() {
                c @ (Some('\t' | '\n' | '\x0c' | ' ' | '/' | '>') | None) => {
                    self.back(c);
                    self.state = AfterAttrName;
                }
                Some('=') => self.state = BeforeAttrValue,
                Some('\0') => self.attr_name.push('\u{FFFD}'),
                Some(c) => self.attr_name.push(c.to_ascii_lowercase()),
            },
            AfterAttrName => match self.getc() {
                Some(c) if is_ws(c) => {}
                Some('/') => self.state = SelfClosing,
                Some('=') => self.state = BeforeAttrValue,
                Some('>') => self.emit_tag(),
                None => self.eof(),
                c => {
                    self.start_attr();
                    self.back(c);
                    self.state = AttrName;
                }
            },
            BeforeAttrValue => match self.getc() {
                Some(c) if is_ws(c) => {}
                Some('"') => self.state = AttrValueDq,
                Some('\'') => self.state = AttrValueSq,
                Some('>') => self.emit_tag(),
                c => {
                    self.back(c);
                    self.state = AttrValueUnq;
                }
            },
            AttrValueDq | AttrValueSq => {
                let q = if self.state == AttrValueDq { '"' } else { '\'' };
                self.run(if q == '"' { b"\"&\r\0" } else { b"'&\r\0" }, true);
                match self.getc() {
                    Some(c) if c == q => self.state = AfterAttrValueQuoted,
                    Some('&') => self.char_ref(true),
                    Some('\0') => self.attr_val.push('\u{FFFD}'),
                    Some(c) => self.attr_val.push(c),
                    None => self.eof(),
                }
            }
            AttrValueUnq => match self.getc() {
                Some(c) if is_ws(c) => self.state = BeforeAttrName,
                Some('&') => self.char_ref(true),
                Some('>') => self.emit_tag(),
                Some('\0') => self.attr_val.push('\u{FFFD}'),
                Some(c) => self.attr_val.push(c),
                None => self.eof(),
            },
            AfterAttrValueQuoted => match self.getc() {
                Some(c) if is_ws(c) => self.state = BeforeAttrName,
                Some('/') => self.state = SelfClosing,
                Some('>') => self.emit_tag(),
                None => self.eof(),
                c => {
                    self.back(c);
                    self.state = BeforeAttrName;
                }
            },
            SelfClosing => match self.getc() {
                Some('>') => {
                    self.tag.self_closing = true;
                    self.emit_tag();
                }
                None => self.eof(),
                c => {
                    self.back(c);
                    self.state = BeforeAttrName;
                }
            },
            BogusComment => match self.getc() {
                Some('>') => {
                    self.emit_comment();
                    self.state = Data;
                }
                Some('\0') => self.comment.push('\u{FFFD}'),
                Some(c) => self.comment.push(c),
                None => {
                    self.emit_comment();
                    self.eof();
                }
            },
            MarkupDecl => {
                let rest = &self.src.as_bytes()[self.pos..];
                self.comment.clear();
                if rest.starts_with(b"--") {
                    self.pos += 2;
                    self.state = CommentStart;
                } else if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"doctype") {
                    self.pos += 7;
                    self.doctype.clear();
                    self.state = Doctype;
                } else if rest.starts_with(b"[CDATA[") {
                    self.pos += 7;
                    self.comment.push_str("[CDATA[");
                    self.state = BogusComment;
                } else {
                    self.state = BogusComment;
                }
            }
            CommentStart => match self.getc() {
                Some('-') => self.state = CommentStartDash,
                Some('>') => {
                    self.emit_comment();
                    self.state = Data;
                }
                c => {
                    self.back(c);
                    self.state = Comment;
                }
            },
            CommentStartDash => match self.getc() {
                Some('-') => self.state = CommentEnd,
                Some('>') => {
                    self.emit_comment();
                    self.state = Data;
                }
                None => {
                    self.emit_comment();
                    self.eof();
                }
                c => {
                    self.comment.push('-');
                    self.back(c);
                    self.state = Comment;
                }
            },
            Comment => {
                let b = self.src.as_bytes();
                let mut i = self.pos;
                while i < b.len() && !matches!(b[i], b'-' | b'\r' | b'\0') {
                    i += 1;
                }
                self.comment.push_str(&self.src[self.pos..i]);
                self.pos = i;
                match self.getc() {
                    Some('-') => self.state = CommentEndDash,
                    Some('\0') => self.comment.push('\u{FFFD}'),
                    Some(c) => self.comment.push(c),
                    None => {
                        self.emit_comment();
                        self.eof();
                    }
                }
            }
            CommentEndDash => match self.getc() {
                Some('-') => self.state = CommentEnd,
                None => {
                    self.emit_comment();
                    self.eof();
                }
                c => {
                    self.comment.push('-');
                    self.back(c);
                    self.state = Comment;
                }
            },
            CommentEnd => match self.getc() {
                Some('>') => {
                    self.emit_comment();
                    self.state = Data;
                }
                Some('!') => self.state = CommentEndBang,
                Some('-') => self.comment.push('-'),
                None => {
                    self.emit_comment();
                    self.eof();
                }
                c => {
                    self.comment.push_str("--");
                    self.back(c);
                    self.state = Comment;
                }
            },
            CommentEndBang => match self.getc() {
                Some('-') => {
                    self.comment.push_str("--!");
                    self.state = CommentEndDash;
                }
                Some('>') => {
                    self.emit_comment();
                    self.state = Data;
                }
                None => {
                    self.emit_comment();
                    self.eof();
                }
                c => {
                    self.comment.push_str("--!");
                    self.back(c);
                    self.state = Comment;
                }
            },
            Doctype => match self.getc() {
                Some(c) if is_ws(c) => self.state = BeforeDoctypeName,
                None => {
                    self.emit_doctype();
                    self.eof();
                }
                c => {
                    self.back(c);
                    self.state = BeforeDoctypeName;
                }
            },
            BeforeDoctypeName => match self.getc() {
                Some(c) if is_ws(c) => {}
                Some('>') => {
                    self.emit_doctype();
                    self.state = Data;
                }
                None => {
                    self.emit_doctype();
                    self.eof();
                }
                Some('\0') => {
                    self.doctype.push('\u{FFFD}');
                    self.state = DoctypeName;
                }
                Some(c) => {
                    self.doctype.push(c.to_ascii_lowercase());
                    self.state = DoctypeName;
                }
            },
            DoctypeName => match self.getc() {
                Some(c) if is_ws(c) => self.state = AfterDoctypeName,
                Some('>') => {
                    self.emit_doctype();
                    self.state = Data;
                }
                None => {
                    self.emit_doctype();
                    self.eof();
                }
                Some('\0') => self.doctype.push('\u{FFFD}'),
                Some(c) => self.doctype.push(c.to_ascii_lowercase()),
            },
            // Public and system identifiers are skipped; `>` ends the token even inside quotes.
            AfterDoctypeName => match self.getc() {
                Some('>') => {
                    self.emit_doctype();
                    self.state = Data;
                }
                None => {
                    self.emit_doctype();
                    self.eof();
                }
                _ => {}
            },
        }
    }
}

/// All tokens of `src` (for tests and tools).
pub fn tokenize(src: &str) -> Vec<Token> {
    let mut t = Tokenizer::new(src, 64);
    let mut v = Vec::new();
    loop {
        match t.next_token() {
            Token::Eof => break,
            tok => {
                // Raw text elements switch state as the tree builder would.
                if let Token::Start(tag) = &tok {
                    match tag.name.as_str() {
                        "title" | "textarea" => t.set_state(State::RcData),
                        "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" => t.set_state(State::RawText),
                        "plaintext" => t.set_state(State::PlainText),
                        _ => {}
                    }
                }
                v.push(tok);
            }
        }
    }
    v
}
