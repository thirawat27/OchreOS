//! Regular expressions: patterns compiled to instructions for a backtracking
//! matcher with an explicit stack (no recursion on the input) and a step
//! limit (a pattern that would backtrack for ages fails instead).
//!
//! Supported: literals and escapes, `.`, classes (`[a-z]`, `[^...]`, `\d \w
//! \s` and their negations), anchors `^ $ \b \B`, groups (capturing,
//! `(?:...)`, named `(?<n>...)`), alternation, quantifiers `* + ? {n} {n,}
//! {n,m}` greedy and lazy, backreferences `\1` / `\k<n>`, lookahead and
//! lookbehind, flags `g i m s y` (`u` accepted).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Most steps one match attempt from one start position may take.
pub const STEP_LIMIT: usize = 200_000;
/// Largest repetition count expanded by `{n,m}`.
const MAX_REPEAT: u32 = 1000;
/// Most instructions in a compiled pattern.
const MAX_PROGRAM: usize = 100_000;

#[derive(Debug, Clone)]
enum ClassItem {
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

#[derive(Debug, Clone)]
enum Node {
    Char(char),
    Any,
    Class(Vec<ClassItem>, bool),
    Start,
    End,
    WordB(bool),
    Group(Box<Node>, Option<usize>),
    Alt(Vec<Node>),
    Concat(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>, bool),
    BackRef(usize),
    Look(Box<Node>, bool, bool),
}

#[derive(Debug, Clone)]
enum Inst {
    Char(char),
    Any,
    Class(usize),
    Start,
    End,
    WordB(bool),
    Split(usize, usize),
    Jmp(usize),
    Save(usize),
    BackRef(usize),
    /// Lookaround: the sub-program [start, end), ahead or behind, negated.
    Look(usize, usize, bool, bool),
    /// Remember the position in register r / fail unless it moved since.
    Mark(usize),
    Progress(usize),
    Match,
}

#[derive(Debug)]
pub struct Regex {
    prog: Vec<Inst>,
    classes: Vec<(Vec<ClassItem>, bool)>,
    pub groups: usize,
    pub names: Vec<(String, usize)>,
    regs: usize,
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub sticky: bool,
    pub source: String,
    pub flags: String,
}

struct Parser<'a> {
    s: &'a [char],
    i: usize,
    groups: usize,
    names: Vec<(String, usize)>,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn alt(&mut self) -> Result<Node, String> {
        self.depth += 1;
        if self.depth > 200 {
            return Err(String::from("regular expression nested too deeply"));
        }
        let mut alts = vec![self.concat()?];
        while self.eat('|') {
            alts.push(self.concat()?);
        }
        self.depth -= 1;
        Ok(if alts.len() == 1 { alts.pop().unwrap() } else { Node::Alt(alts) })
    }

    fn concat(&mut self) -> Result<Node, String> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom()?;
            items.push(self.quant(atom)?);
        }
        Ok(Node::Concat(items))
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        if start == self.i {
            return None;
        }
        self.s[start..self.i].iter().collect::<String>().parse().ok()
    }

    fn quant(&mut self, atom: Node) -> Result<Node, String> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                let save = self.i;
                self.i += 1;
                let Some(a) = self.number() else {
                    self.i = save;
                    return Ok(atom);
                };
                let b = if self.eat(',') { self.number() } else { Some(a) };
                if !self.eat('}') {
                    // Not a quantifier: a literal brace.
                    self.i = save;
                    return Ok(atom);
                }
                if b.is_some_and(|b| b < a) {
                    return Err(String::from("numbers out of order in {} quantifier"));
                }
                self.i -= 1;
                (a.min(MAX_REPEAT), b.map(|b| b.min(MAX_REPEAT)))
            }
            _ => return Ok(atom),
        };
        self.i += 1;
        if matches!(atom, Node::Start | Node::End | Node::WordB(_)) {
            return Err(String::from("nothing to repeat"));
        }
        let greedy = !self.eat('?');
        Ok(Node::Repeat(Box::new(atom), min, max, greedy))
    }

    fn atom(&mut self) -> Result<Node, String> {
        let c = self.peek().ok_or("unexpected end")?;
        self.i += 1;
        Ok(match c {
            '.' => Node::Any,
            '^' => Node::Start,
            '$' => Node::End,
            '(' => {
                let mut cap = None;
                if self.eat('?') {
                    if self.eat(':') {
                    } else if self.eat('=') || self.eat('!') {
                        let neg = self.s[self.i - 1] == '!';
                        let inner = self.alt()?;
                        if !self.eat(')') {
                            return Err(String::from("unterminated group"));
                        }
                        return Ok(Node::Look(Box::new(inner), true, neg));
                    } else if self.eat('<') {
                        if self.eat('=') || self.eat('!') {
                            let neg = self.s[self.i - 1] == '!';
                            let inner = self.alt()?;
                            if !self.eat(')') {
                                return Err(String::from("unterminated group"));
                            }
                            return Ok(Node::Look(Box::new(inner), false, neg));
                        }
                        let mut name = String::new();
                        while let Some(c) = self.peek() {
                            self.i += 1;
                            if c == '>' {
                                break;
                            }
                            name.push(c);
                        }
                        self.groups += 1;
                        self.names.push((name, self.groups));
                        cap = Some(self.groups);
                    } else {
                        return Err(String::from("invalid group"));
                    }
                } else {
                    self.groups += 1;
                    cap = Some(self.groups);
                }
                let inner = self.alt()?;
                if !self.eat(')') {
                    return Err(String::from("unterminated group"));
                }
                Node::Group(Box::new(inner), cap)
            }
            ')' => return Err(String::from("unmatched ')'")),
            '[' => self.class()?,
            '*' | '+' | '?' => return Err(String::from("nothing to repeat")),
            '\\' => self.escape(false)?,
            c => Node::Char(c),
        })
    }

    fn escape(&mut self, in_class: bool) -> Result<Node, String> {
        let c = self.peek().ok_or("\\ at end of pattern")?;
        self.i += 1;
        Ok(match c {
            'd' => Node::Class(vec![ClassItem::Digit(true)], false),
            'D' => Node::Class(vec![ClassItem::Digit(false)], false),
            'w' => Node::Class(vec![ClassItem::Word(true)], false),
            'W' => Node::Class(vec![ClassItem::Word(false)], false),
            's' => Node::Class(vec![ClassItem::Space(true)], false),
            'S' => Node::Class(vec![ClassItem::Space(false)], false),
            'b' if in_class => Node::Char('\u{8}'),
            'b' => Node::WordB(true),
            'B' => Node::WordB(false),
            'n' => Node::Char('\n'),
            'r' => Node::Char('\r'),
            't' => Node::Char('\t'),
            'v' => Node::Char('\u{b}'),
            'f' => Node::Char('\u{c}'),
            '0' => Node::Char('\0'),
            'x' => {
                let h: String = self.s.get(self.i..self.i + 2).map(|s| s.iter().collect()).unwrap_or_default();
                match u32::from_str_radix(&h, 16) {
                    Ok(v) => {
                        self.i += 2;
                        Node::Char(char::from_u32(v).unwrap_or('\u{fffd}'))
                    }
                    Err(_) => Node::Char('x'),
                }
            }
            'u' => {
                if self.eat('{') {
                    let start = self.i;
                    while self.peek().is_some_and(|c| c != '}') {
                        self.i += 1;
                    }
                    let h: String = self.s[start..self.i].iter().collect();
                    self.eat('}');
                    Node::Char(u32::from_str_radix(&h, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}'))
                } else {
                    let h: String = self.s.get(self.i..self.i + 4).map(|s| s.iter().collect()).unwrap_or_default();
                    match u32::from_str_radix(&h, 16) {
                        Ok(v) => {
                            self.i += 4;
                            Node::Char(char::from_u32(v).unwrap_or('\u{fffd}'))
                        }
                        Err(_) => Node::Char('u'),
                    }
                }
            }
            'k' if !in_class && self.peek() == Some('<') => {
                self.i += 1;
                let mut name = String::new();
                while let Some(c) = self.peek() {
                    self.i += 1;
                    if c == '>' {
                        break;
                    }
                    name.push(c);
                }
                // Resolved after parsing (names may come later); kept as a marker.
                Node::Group(Box::new(Node::Concat(Vec::new())), None).and_named_ref(&name, &self.names)
            }
            d @ '1'..='9' if !in_class => {
                let mut v = d.to_digit(10).unwrap();
                while let Some(x) = self.peek().and_then(|c| c.to_digit(10)) {
                    v = v * 10 + x;
                    self.i += 1;
                }
                Node::BackRef(v as usize)
            }
            c => Node::Char(c),
        })
    }

    fn class(&mut self) -> Result<Node, String> {
        let neg = self.eat('^');
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let c = self.peek().ok_or("unterminated character class")?;
            if c == ']' && !first {
                self.i += 1;
                break;
            }
            if c == ']' {
                // `[]` matches nothing, `[^]` anything.
                self.i += 1;
                break;
            }
            first = false;
            self.i += 1;
            let lo = if c == '\\' {
                match self.escape(true)? {
                    Node::Char(ch) => ch,
                    Node::Class(mut it, _) => {
                        items.append(&mut it);
                        continue;
                    }
                    _ => continue,
                }
            } else {
                c
            };
            if self.peek() == Some('-') && self.s.get(self.i + 1).is_some_and(|&c| c != ']') {
                self.i += 1;
                let c2 = self.peek().ok_or("unterminated character class")?;
                self.i += 1;
                let hi = if c2 == '\\' {
                    match self.escape(true)? {
                        Node::Char(ch) => ch,
                        Node::Class(mut it, _) => {
                            items.push(ClassItem::Range(lo, lo));
                            items.push(ClassItem::Range('-', '-'));
                            items.append(&mut it);
                            continue;
                        }
                        _ => continue,
                    }
                } else {
                    c2
                };
                if hi < lo {
                    return Err(String::from("range out of order in character class"));
                }
                items.push(ClassItem::Range(lo, hi));
            } else {
                items.push(ClassItem::Range(lo, lo));
            }
        }
        Ok(Node::Class(items, neg))
    }
}

trait NamedRef {
    fn and_named_ref(self, name: &str, names: &[(String, usize)]) -> Node;
}
impl NamedRef for Node {
    fn and_named_ref(self, name: &str, names: &[(String, usize)]) -> Node {
        match names.iter().find(|(n, _)| n == name) {
            Some((_, g)) => Node::BackRef(*g),
            None => self,
        }
    }
}

struct Compiler {
    prog: Vec<Inst>,
    classes: Vec<(Vec<ClassItem>, bool)>,
    regs: usize,
}

impl Compiler {
    fn emit(&mut self, i: Inst) -> Result<usize, String> {
        if self.prog.len() >= MAX_PROGRAM {
            return Err(String::from("regular expression too large"));
        }
        self.prog.push(i);
        Ok(self.prog.len() - 1)
    }

    fn node(&mut self, n: &Node) -> Result<(), String> {
        match n {
            Node::Char(c) => {
                self.emit(Inst::Char(*c))?;
            }
            Node::Any => {
                self.emit(Inst::Any)?;
            }
            Node::Class(items, neg) => {
                self.classes.push((items.clone(), *neg));
                self.emit(Inst::Class(self.classes.len() - 1))?;
            }
            Node::Start => {
                self.emit(Inst::Start)?;
            }
            Node::End => {
                self.emit(Inst::End)?;
            }
            Node::WordB(b) => {
                self.emit(Inst::WordB(*b))?;
            }
            Node::BackRef(g) => {
                self.emit(Inst::BackRef(*g))?;
            }
            Node::Group(inner, cap) => {
                if let Some(g) = cap {
                    self.emit(Inst::Save(2 * g))?;
                }
                self.node(inner)?;
                if let Some(g) = cap {
                    self.emit(Inst::Save(2 * g + 1))?;
                }
            }
            Node::Concat(items) => {
                for i in items {
                    self.node(i)?;
                }
            }
            Node::Alt(alts) => {
                let mut jumps = Vec::new();
                for (k, a) in alts.iter().enumerate() {
                    if k + 1 < alts.len() {
                        let split = self.emit(Inst::Split(0, 0))?;
                        self.node(a)?;
                        jumps.push(self.emit(Inst::Jmp(0))?);
                        let next = self.prog.len();
                        self.prog[split] = Inst::Split(split + 1, next);
                    } else {
                        self.node(a)?;
                    }
                }
                let end = self.prog.len();
                for j in jumps {
                    self.prog[j] = Inst::Jmp(end);
                }
            }
            Node::Look(inner, ahead, neg) => {
                let at = self.emit(Inst::Look(0, 0, *ahead, *neg))?;
                let start = self.prog.len();
                self.node(inner)?;
                self.emit(Inst::Match)?;
                let end = self.prog.len();
                self.prog[at] = Inst::Look(start, end, *ahead, *neg);
            }
            Node::Repeat(inner, min, max, greedy) => {
                for _ in 0..*min {
                    self.node(inner)?;
                }
                match max {
                    Some(max) => {
                        // Optional copies: each may be skipped.
                        let mut splits = Vec::new();
                        for _ in *min..*max {
                            let s = self.emit(Inst::Split(0, 0))?;
                            splits.push(s);
                            self.node(inner)?;
                        }
                        let end = self.prog.len();
                        for s in splits {
                            self.prog[s] = if *greedy { Inst::Split(s + 1, end) } else { Inst::Split(end, s + 1) };
                        }
                    }
                    None => {
                        // L: split body/out; body; progress check; jmp L.
                        let r = self.regs;
                        self.regs += 1;
                        let l = self.emit(Inst::Split(0, 0))?;
                        self.emit(Inst::Mark(r))?;
                        self.node(inner)?;
                        self.emit(Inst::Progress(r))?;
                        self.emit(Inst::Jmp(l))?;
                        let end = self.prog.len();
                        self.prog[l] = if *greedy { Inst::Split(l + 1, end) } else { Inst::Split(end, l + 1) };
                    }
                }
            }
        }
        Ok(())
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn fold(c: char, icase: bool) -> char {
    if icase { c.to_lowercase().next().unwrap_or(c) } else { c }
}

impl Regex {
    pub fn new(source: &str, flags: &str) -> Result<Regex, String> {
        let mut seen = String::new();
        for f in flags.chars() {
            if !"gimsuyd".contains(f) || seen.contains(f) {
                return Err(alloc::format!("invalid regular expression flags '{flags}'"));
            }
            seen.push(f);
        }
        let chars: Vec<char> = source.chars().collect();
        let mut p = Parser { s: &chars, i: 0, groups: 0, names: Vec::new(), depth: 0 };
        let node = p.alt()?;
        if p.i < chars.len() {
            return Err(String::from("unmatched ')'"));
        }
        let mut c = Compiler { prog: Vec::new(), classes: Vec::new(), regs: 0 };
        c.emit(Inst::Save(0))?;
        c.node(&node)?;
        c.emit(Inst::Save(1))?;
        c.emit(Inst::Match)?;
        Ok(Regex {
            prog: c.prog,
            classes: c.classes,
            groups: p.groups,
            names: p.names,
            regs: c.regs,
            global: flags.contains('g'),
            ignore_case: flags.contains('i'),
            multiline: flags.contains('m'),
            dot_all: flags.contains('s'),
            sticky: flags.contains('y'),
            source: String::from(source),
            flags: String::from(flags),
        })
    }

    fn class_match(&self, k: usize, c: char) -> bool {
        let (items, neg) = &self.classes[k];
        let test = |c: char| {
            items.iter().any(|it| match it {
                ClassItem::Range(a, b) => *a <= c && c <= *b,
                ClassItem::Digit(p) => c.is_ascii_digit() == *p,
                ClassItem::Word(p) => is_word(c) == *p,
                ClassItem::Space(p) => (c.is_whitespace() || c == '\u{feff}') == *p,
            })
        };
        let hit = test(c) || (self.ignore_case && (test(c.to_lowercase().next().unwrap_or(c)) || test(c.to_uppercase().next().unwrap_or(c))));
        hit != *neg
    }

    /// Match starting exactly at `start` (chars); the group spans (char positions).
    pub fn match_at(&self, text: &[char], start: usize) -> Option<Vec<Option<(usize, usize)>>> {
        let mut steps = 0;
        let slots = vec![usize::MAX; 2 * (self.groups + 1)];
        let regs = vec![usize::MAX; self.regs];
        let (slots, _) = self.run(text, 0, self.prog.len(), start, slots, regs, &mut steps, true)?;
        Some(
            (0..=self.groups)
                .map(|g| if slots[2 * g] != usize::MAX && slots[2 * g + 1] != usize::MAX { Some((slots[2 * g], slots[2 * g + 1])) } else { None })
                .collect(),
        )
    }

    /// First match at or after `start` (only at `start` when sticky).
    pub fn exec(&self, text: &[char], start: usize) -> Option<Vec<Option<(usize, usize)>>> {
        if self.sticky {
            return self.match_at(text, start);
        }
        (start..=text.len()).find_map(|s| self.match_at(text, s))
    }

    /// Run the program from `pc` to a Match (or `end`), backtracking; the
    /// slots on success. `forward` false matches lookbehind backwards.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        text: &[char],
        pc0: usize,
        _end: usize,
        pos0: usize,
        slots: Vec<usize>,
        regs: Vec<usize>,
        steps: &mut usize,
        forward: bool,
    ) -> Option<(Vec<usize>, usize)> {
        let mut stack: Vec<(usize, usize, Vec<usize>, Vec<usize>)> = vec![(pc0, pos0, slots, regs)];
        while let Some((mut pc, mut pos, mut slots, mut regs)) = stack.pop() {
            loop {
                *steps += 1;
                if *steps > STEP_LIMIT {
                    return None;
                }
                // The char under the cursor (before it when matching backwards).
                let cur = if forward { text.get(pos).copied() } else { pos.checked_sub(1).and_then(|p| text.get(p).copied()) };
                let adv = |p: usize| if forward { p + 1 } else { p - 1 };
                match &self.prog[pc] {
                    Inst::Match => return Some((slots, pos)),
                    Inst::Char(c) => match cur {
                        Some(x) if fold(x, self.ignore_case) == fold(*c, self.ignore_case) => {
                            pos = adv(pos);
                            pc += 1;
                        }
                        _ => break,
                    },
                    Inst::Any => match cur {
                        Some(x) if self.dot_all || !matches!(x, '\n' | '\r' | '\u{2028}' | '\u{2029}') => {
                            pos = adv(pos);
                            pc += 1;
                        }
                        _ => break,
                    },
                    Inst::Class(k) => match cur {
                        Some(x) if self.class_match(*k, x) => {
                            pos = adv(pos);
                            pc += 1;
                        }
                        _ => break,
                    },
                    Inst::Start => {
                        if pos == 0 || (self.multiline && matches!(text[pos - 1], '\n' | '\r')) {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::End => {
                        if pos == text.len() || (self.multiline && matches!(text[pos], '\n' | '\r')) {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::WordB(want) => {
                        let a = pos > 0 && is_word(text[pos - 1]);
                        let b = pos < text.len() && is_word(text[pos]);
                        if (a != b) == *want {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Split(a, b) => {
                        stack.push((*b, pos, slots.clone(), regs.clone()));
                        pc = *a;
                    }
                    Inst::Jmp(t) => pc = *t,
                    Inst::Save(s) => {
                        // Groups record (start, end) in text order whichever way we match.
                        let s = if forward { *s } else { *s ^ 1 };
                        if s < slots.len() {
                            slots[s] = pos;
                        }
                        pc += 1;
                    }
                    Inst::Mark(r) => {
                        regs[*r] = pos;
                        pc += 1;
                    }
                    Inst::Progress(r) => {
                        if regs[*r] == pos {
                            break;
                        }
                        pc += 1;
                    }
                    Inst::BackRef(g) => {
                        let (s, e) = (slots.get(2 * g).copied().unwrap_or(usize::MAX), slots.get(2 * g + 1).copied().unwrap_or(usize::MAX));
                        if s == usize::MAX || e == usize::MAX || e < s {
                            pc += 1; // an unset group matches empty
                            continue;
                        }
                        let len = e - s;
                        let ok = if forward {
                            pos + len <= text.len() && (0..len).all(|i| fold(text[s + i], self.ignore_case) == fold(text[pos + i], self.ignore_case))
                        } else {
                            pos >= len && (0..len).all(|i| fold(text[s + i], self.ignore_case) == fold(text[pos - len + i], self.ignore_case))
                        };
                        if !ok {
                            break;
                        }
                        pos = if forward { pos + len } else { pos - len };
                        pc += 1;
                    }
                    Inst::Look(start, end, ahead, neg) => {
                        let r = self.run(text, *start, *end, pos, slots.clone(), regs.clone(), steps, *ahead);
                        match (r, neg) {
                            (Some((s, _)), false) => {
                                slots = s;
                                pc = *end;
                            }
                            (None, true) => pc = *end,
                            _ => break,
                        }
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(p: &str, f: &str, t: &str) -> Option<(usize, usize)> {
        let r = Regex::new(p, f).unwrap();
        let chars: Vec<char> = t.chars().collect();
        r.exec(&chars, 0).and_then(|g| g[0])
    }

    #[test]
    fn matches() {
        assert_eq!(find("b+", "", "abbbc"), Some((1, 4)));
        assert_eq!(find("b+?", "", "abbbc"), Some((1, 2)));
        assert_eq!(find("^a.c$", "", "abc"), Some((0, 3)));
        assert_eq!(find("\\d{2,3}", "", "x12345"), Some((1, 4)));
        assert_eq!(find("[a-c]+", "i", "xxABCd"), Some((2, 5)));
        assert_eq!(find("cat|dog", "", "hotdog"), Some((3, 6)));
        assert_eq!(find("\\bfoo\\b", "", "a foo b"), Some((2, 5)));
        assert_eq!(find("(a)\\1", "", "xaa"), Some((1, 3)));
        assert_eq!(find("a(?=b)", "", "acab"), Some((2, 3)));
        assert_eq!(find("a(?!b)", "", "abac"), Some((2, 3)));
        assert_eq!(find("(?<=\\$)\\d+", "", "cost $42"), Some((6, 8)));
        assert_eq!(find("^b", "m", "a\nb"), Some((2, 3)));
        assert_eq!(find("(a*)*b", "", "aaab"), Some((0, 4)));
        assert_eq!(find("ไทย", "", "ภาษาไทย"), Some((4, 7)));
        assert_eq!(find("x{2}", "", "x{2}"), None);
        assert_eq!(find("a{,2}", "", "a{,2}"), Some((0, 5)));
        let r = Regex::new("(?<y>\\d{4})-(\\d\\d)", "").unwrap();
        let chars: Vec<char> = "on 2024-05".chars().collect();
        let g = r.exec(&chars, 0).unwrap();
        assert_eq!(g[1], Some((3, 7)));
        assert_eq!(g[2], Some((8, 10)));
        assert_eq!(r.names, [(String::from("y"), 1)]);
    }

    #[test]
    fn refusals_and_limits() {
        for bad in ["(", ")", "[a", "*a", "a{3,1}", "(?x)", "\\", "[z-a]"] {
            assert!(Regex::new(bad, "").is_err(), "{bad}");
        }
        assert!(Regex::new("a", "gg").is_err());
        assert!(Regex::new("a", "q").is_err());
        // Catastrophic backtracking stops at the step limit instead of hanging.
        let r = Regex::new("(a+)+$", "").unwrap();
        let t: Vec<char> = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab".chars().collect();
        let start = std::time::Instant::now();
        assert!(r.exec(&t, 0).is_none());
        assert!(start.elapsed().as_secs() < 20);
        // Deep nesting and huge counts are refused.
        assert!(Regex::new(&"(".repeat(500), "").is_err());
        assert!(Regex::new("(?:(?:a{1000}){1000}){1000}", "").is_err());
    }
}
