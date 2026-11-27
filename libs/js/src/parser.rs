//! Recursive-descent parser with precedence climbing, automatic semicolon
//! insertion and a nesting limit (deeply nested input is refused instead of
//! exhausting the stack).

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::*;
use crate::lexer::{CONTEXTUAL, Tok, Token, lex};

/// Deepest nesting of expressions and statements accepted.
pub const MAX_DEPTH: usize = 120;

pub struct Parser {
    toks: Vec<Token>,
    i: usize,
    depth: usize,
    /// Inside a function (for `return`) and in a strict context.
    in_func: bool,
    strict: bool,
}

pub type PResult<T> = Result<T, String>;
/// Parameters and an optional rest parameter.
type Params = (Vec<(Pat, Option<Expr>)>, Option<Pat>);

pub fn parse_program(src: &str) -> PResult<Vec<Stmt>> {
    let toks = lex(src)?;
    let mut p = Parser { toks, i: 0, depth: 0, in_func: false, strict: false };
    p.strict = p.directive_strict();
    let mut out = Vec::new();
    while !p.at_eof() {
        out.push(p.stmt()?);
    }
    Ok(out)
}

/// One expression (template `${...}` parts), nested `depth` deep already.
pub fn parse_expression(src: &str, depth: usize) -> PResult<Expr> {
    let toks = lex(src)?;
    let mut p = Parser { toks, i: 0, depth, in_func: true, strict: false };
    let e = p.expr()?;
    if !p.at_eof() {
        return Err(p.unexpected());
    }
    Ok(e)
}

fn name(s: &str) -> Name {
    Rc::from(s)
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.i].tok
    }
    fn peek_at(&self, k: usize) -> &Tok {
        &self.toks[(self.i + k).min(self.toks.len() - 1)].tok
    }
    fn nl_before(&self) -> bool {
        self.toks[self.i].nl
    }
    fn at_eof(&self) -> bool {
        matches!(self.peek(), Tok::Eof)
    }
    fn bump(&mut self) -> Tok {
        let t = self.toks[self.i].tok.clone();
        if self.i < self.toks.len() - 1 {
            self.i += 1;
        }
        t
    }
    fn is_p(&self, p: &str) -> bool {
        matches!(self.peek(), Tok::Punct(q) if *q == p)
    }
    fn is_k(&self, k: &str) -> bool {
        matches!(self.peek(), Tok::Kw(q) if *q == k)
    }
    fn eat_p(&mut self, p: &str) -> bool {
        if self.is_p(p) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn eat_k(&mut self, k: &str) -> bool {
        if self.is_k(k) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn unexpected(&self) -> String {
        let t = &self.toks[self.i];
        match &t.tok {
            Tok::Eof => String::from("unexpected end of input"),
            tok => format!("unexpected {} at {}", describe(tok), t.pos),
        }
    }
    fn expect_p(&mut self, p: &str) -> PResult<()> {
        if self.eat_p(p) { Ok(()) } else { Err(format!("expected '{p}' but found {}", self.unexpected().trim_start_matches("unexpected "))) }
    }
    /// A statement ends: `;`, or a line break, `}` or the end (automatic insertion).
    fn semi(&mut self) -> PResult<()> {
        if self.eat_p(";") || self.is_p("}") || self.at_eof() || self.nl_before() {
            return Ok(());
        }
        Err(self.unexpected())
    }
    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { Err(String::from("program nested too deeply")) } else { Ok(()) }
    }

    /// An identifier (contextual keywords allowed).
    fn ident(&mut self) -> PResult<Name> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.bump();
                Ok(name(&s))
            }
            Tok::Kw(k) if CONTEXTUAL.contains(&k) => {
                self.bump();
                Ok(name(k))
            }
            _ => Err(self.unexpected()),
        }
    }
    fn is_ident(&self) -> bool {
        matches!(self.peek(), Tok::Ident(_)) || matches!(self.peek(), Tok::Kw(k) if CONTEXTUAL.contains(k))
    }
    /// Any name after `.` (keywords allowed), or `#private`.
    fn prop_name(&mut self) -> PResult<Name> {
        if self.eat_p("#") {
            let n = self.prop_name()?;
            return Ok(name(&format!("#{n}")));
        }
        match self.bump() {
            Tok::Ident(s) => Ok(name(&s)),
            Tok::Kw(k) => Ok(name(k)),
            Tok::Eof => Err(self.unexpected()),
            _ => {
                self.i -= 1;
                Err(self.unexpected())
            }
        }
    }

    fn directive_strict(&self) -> bool {
        matches!(&self.toks[self.i].tok, Tok::Str(s) if s == "use strict")
    }

    // ---- statements ---------------------------------------------------------------

    fn block(&mut self) -> PResult<Vec<Stmt>> {
        self.expect_p("{")?;
        let mut out = Vec::new();
        while !self.eat_p("}") {
            if self.at_eof() {
                return Err(self.unexpected());
            }
            out.push(self.stmt()?);
        }
        Ok(out)
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        self.enter()?;
        let r = self.stmt_inner();
        self.depth -= 1;
        r
    }

    fn stmt_inner(&mut self) -> PResult<Stmt> {
        match self.peek().clone() {
            Tok::Punct("{") => Ok(Stmt::Block(self.block()?)),
            Tok::Punct(";") => {
                self.bump();
                Ok(Stmt::Empty)
            }
            Tok::Kw("var") => self.decl_stmt(DeclKind::Var),
            Tok::Kw("const") => self.decl_stmt(DeclKind::Const),
            // `let` as a declaration (not `let` used as a name).
            Tok::Kw("let")
                if matches!(self.peek_at(1), Tok::Ident(_) | Tok::Punct("[") | Tok::Punct("{"))
                    || matches!(self.peek_at(1), Tok::Kw(k) if CONTEXTUAL.contains(k)) =>
            {
                self.decl_stmt(DeclKind::Let)
            }
            Tok::Kw("function") => {
                self.bump();
                Ok(Stmt::Func(self.function(false, true)?))
            }
            Tok::Kw("async") if matches!(self.peek_at(1), Tok::Kw("function")) && !self.toks[self.i + 1].nl => {
                self.bump();
                self.bump();
                Ok(Stmt::Func(self.function(true, true)?))
            }
            Tok::Kw("class") => {
                self.bump();
                Ok(Stmt::Class(self.class(true)?))
            }
            Tok::Kw("return") => {
                self.bump();
                if !self.in_func {
                    return Err(String::from("return outside a function"));
                }
                let e = if self.is_p(";") || self.is_p("}") || self.at_eof() || self.nl_before() { None } else { Some(self.expr()?) };
                self.semi()?;
                Ok(Stmt::Return(e))
            }
            Tok::Kw("if") => {
                self.bump();
                self.expect_p("(")?;
                let c = self.expr()?;
                self.expect_p(")")?;
                let a = Box::new(self.stmt()?);
                let b = if self.eat_k("else") { Some(Box::new(self.stmt()?)) } else { None };
                Ok(Stmt::If(c, a, b))
            }
            Tok::Kw("while") => {
                self.bump();
                self.expect_p("(")?;
                let c = self.expr()?;
                self.expect_p(")")?;
                Ok(Stmt::While(c, Box::new(self.stmt()?)))
            }
            Tok::Kw("do") => {
                self.bump();
                let body = Box::new(self.stmt()?);
                if !self.eat_k("while") {
                    return Err(self.unexpected());
                }
                self.expect_p("(")?;
                let c = self.expr()?;
                self.expect_p(")")?;
                self.eat_p(";");
                Ok(Stmt::DoWhile(body, c))
            }
            Tok::Kw("for") => self.for_stmt(),
            Tok::Kw("break") | Tok::Kw("continue") => {
                let is_break = self.is_k("break");
                self.bump();
                let label = if self.is_ident() && !self.nl_before() { Some(self.ident()?) } else { None };
                self.semi()?;
                Ok(if is_break { Stmt::Break(label) } else { Stmt::Continue(label) })
            }
            Tok::Kw("throw") => {
                self.bump();
                if self.nl_before() {
                    return Err(String::from("line break after throw"));
                }
                let e = self.expr()?;
                self.semi()?;
                Ok(Stmt::Throw(e))
            }
            Tok::Kw("try") => {
                self.bump();
                let block = self.block()?;
                let (mut param, mut handler, mut finalizer) = (None, None, None);
                if self.eat_k("catch") {
                    if self.eat_p("(") {
                        param = Some(self.binding_pat()?);
                        self.expect_p(")")?;
                    }
                    handler = Some(self.block()?);
                }
                if self.eat_k("finally") {
                    finalizer = Some(self.block()?);
                }
                if handler.is_none() && finalizer.is_none() {
                    return Err(String::from("try without catch or finally"));
                }
                Ok(Stmt::Try { block, param, handler, finalizer })
            }
            Tok::Kw("switch") => {
                self.bump();
                self.expect_p("(")?;
                let d = self.expr()?;
                self.expect_p(")")?;
                self.expect_p("{")?;
                let mut cases = Vec::new();
                let mut seen_default = false;
                while !self.eat_p("}") {
                    let test = if self.eat_k("case") {
                        Some(self.expr()?)
                    } else if self.eat_k("default") {
                        if seen_default {
                            return Err(String::from("two default clauses"));
                        }
                        seen_default = true;
                        None
                    } else {
                        return Err(self.unexpected());
                    };
                    self.expect_p(":")?;
                    let mut body = Vec::new();
                    while !self.is_k("case") && !self.is_k("default") && !self.is_p("}") {
                        if self.at_eof() {
                            return Err(self.unexpected());
                        }
                        body.push(self.stmt()?);
                    }
                    cases.push((test, body));
                }
                Ok(Stmt::Switch(d, cases))
            }
            Tok::Ident(_) if matches!(self.peek_at(1), Tok::Punct(":")) => {
                let l = self.ident()?;
                self.bump();
                Ok(Stmt::Labeled(l, Box::new(self.stmt()?)))
            }
            _ => {
                let e = self.expr()?;
                self.semi()?;
                Ok(Stmt::Expr(e))
            }
        }
    }

    fn decl_list(&mut self, kind: DeclKind, no_in: bool) -> PResult<Vec<(Pat, Option<Expr>)>> {
        let mut out = Vec::new();
        loop {
            let p = self.binding_pat()?;
            let init = if self.eat_p("=") { Some(self.assign(no_in)?) } else { None };
            if init.is_none() && kind == DeclKind::Const && !no_in {
                return Err(String::from("const without a value"));
            }
            out.push((p, init));
            if !self.eat_p(",") {
                return Ok(out);
            }
        }
    }

    fn decl_stmt(&mut self, kind: DeclKind) -> PResult<Stmt> {
        self.bump();
        let d = self.decl_list(kind, false)?;
        self.semi()?;
        Ok(Stmt::Decl(kind, d))
    }

    fn for_stmt(&mut self) -> PResult<Stmt> {
        self.bump();
        if self.is_k("await") {
            return Err(String::from("for await is not supported"));
        }
        self.expect_p("(")?;
        let mut init = None;
        if !self.is_p(";") {
            let kind = match self.peek() {
                Tok::Kw("var") => Some(DeclKind::Var),
                Tok::Kw("let") => Some(DeclKind::Let),
                Tok::Kw("const") => Some(DeclKind::Const),
                _ => None,
            };
            if let Some(kind) = kind {
                self.bump();
                let pat = self.binding_pat()?;
                if self.is_k("of") || self.is_k("in") {
                    let of = self.is_k("of");
                    self.bump();
                    let obj = if of { self.assign(false)? } else { self.expr()? };
                    self.expect_p(")")?;
                    let body = Box::new(self.stmt()?);
                    return Ok(Stmt::ForIn { decl: Some(kind), pat, obj, body, of });
                }
                let first_init = if self.eat_p("=") { Some(self.assign(true)?) } else { None };
                let mut list = alloc::vec![(pat, first_init)];
                if self.eat_p(",") {
                    list.extend(self.decl_list(kind, true)?);
                }
                init = Some(ForInit::Decl(kind, list));
            } else {
                let e = self.expr_no_in()?;
                if self.is_k("of") || self.is_k("in") {
                    let of = self.is_k("of");
                    self.bump();
                    let pat = to_pat(e)?;
                    let obj = if of { self.assign(false)? } else { self.expr()? };
                    self.expect_p(")")?;
                    let body = Box::new(self.stmt()?);
                    return Ok(Stmt::ForIn { decl: None, pat, obj, body, of });
                }
                init = Some(ForInit::Expr(e));
            }
        }
        self.expect_p(";")?;
        let test = if self.is_p(";") { None } else { Some(self.expr()?) };
        self.expect_p(";")?;
        let update = if self.is_p(")") { None } else { Some(self.expr()?) };
        self.expect_p(")")?;
        let body = Box::new(self.stmt()?);
        Ok(Stmt::For { init, test, update, body })
    }

    // ---- patterns -----------------------------------------------------------------

    fn binding_pat(&mut self) -> PResult<Pat> {
        self.enter()?;
        let r = self.binding_pat_inner();
        self.depth -= 1;
        r
    }

    fn binding_pat_inner(&mut self) -> PResult<Pat> {
        if self.eat_p("[") {
            let mut items = Vec::new();
            let mut rest = None;
            while !self.eat_p("]") {
                if self.eat_p(",") {
                    items.push(None);
                    continue;
                }
                if self.eat_p("...") {
                    rest = Some(Box::new(self.binding_pat()?));
                    self.eat_p(",");
                    self.expect_p("]")?;
                    break;
                }
                let p = self.binding_pat()?;
                let d = if self.eat_p("=") { Some(self.assign(false)?) } else { None };
                items.push(Some((p, d)));
                if !self.is_p("]") {
                    self.expect_p(",")?;
                }
            }
            return Ok(Pat::Arr(items, rest));
        }
        if self.eat_p("{") {
            let mut props = Vec::new();
            let mut rest = None;
            while !self.eat_p("}") {
                if self.eat_p("...") {
                    rest = Some(Box::new(Pat::Id(self.ident()?)));
                    self.eat_p(",");
                    self.expect_p("}")?;
                    break;
                }
                let key = self.prop_key()?;
                let p = if self.eat_p(":") {
                    self.binding_pat()?
                } else {
                    match &key {
                        Key::Name(n) => Pat::Id(n.clone()),
                        Key::Computed(_) => return Err(self.unexpected()),
                    }
                };
                let d = if self.eat_p("=") { Some(self.assign(false)?) } else { None };
                props.push((key, p, d));
                if !self.is_p("}") {
                    self.expect_p(",")?;
                }
            }
            return Ok(Pat::Obj(props, rest));
        }
        Ok(Pat::Id(self.ident()?))
    }

    /// A key in an object literal or pattern.
    fn prop_key(&mut self) -> PResult<Key> {
        match self.peek().clone() {
            Tok::Str(s) => {
                self.bump();
                Ok(Key::Name(name(&s)))
            }
            Tok::Num(n) => {
                self.bump();
                Ok(Key::Name(name(&crate::value::num_to_string(n))))
            }
            Tok::Punct("[") => {
                self.bump();
                let e = self.assign(false)?;
                self.expect_p("]")?;
                Ok(Key::Computed(Box::new(e)))
            }
            _ => Ok(Key::Name(self.prop_name()?)),
        }
    }

    // ---- functions and classes ----------------------------------------------------

    fn params(&mut self) -> PResult<Params> {
        self.expect_p("(")?;
        let mut ps = Vec::new();
        let mut rest = None;
        while !self.eat_p(")") {
            if self.eat_p("...") {
                rest = Some(self.binding_pat()?);
                self.eat_p(",");
                self.expect_p(")")?;
                break;
            }
            let p = self.binding_pat()?;
            let d = if self.eat_p("=") { Some(self.assign(false)?) } else { None };
            ps.push((p, d));
            if !self.is_p(")") {
                self.expect_p(",")?;
            }
        }
        Ok((ps, rest))
    }

    fn func_body(&mut self) -> PResult<(Vec<Stmt>, bool)> {
        let (old_f, old_s) = (self.in_func, self.strict);
        self.in_func = true;
        self.expect_p("{")?;
        if self.directive_strict() {
            self.strict = true;
        }
        let strict = self.strict;
        let mut out = Vec::new();
        let r = loop {
            if self.eat_p("}") {
                break Ok(());
            }
            if self.at_eof() {
                break Err(self.unexpected());
            }
            match self.stmt() {
                Ok(s) => out.push(s),
                Err(e) => break Err(e),
            }
        };
        self.in_func = old_f;
        self.strict = old_s;
        r.map(|_| (out, strict))
    }

    /// After `function`: optional `*` (refused), name, parameters and body.
    fn function(&mut self, is_async: bool, need_name: bool) -> PResult<Rc<Func>> {
        if self.is_p("*") {
            return Err(String::from("generator functions are not supported"));
        }
        let fname = if self.is_ident() {
            Some(self.ident()?)
        } else if need_name {
            return Err(self.unexpected());
        } else {
            None
        };
        let (params, rest) = self.params()?;
        let (body, strict) = self.func_body()?;
        Ok(Rc::new(Func { name: fname, params, rest, body: Body::Block(body), arrow: false, is_async, strict }))
    }

    fn method(&mut self, key_name: Option<Name>, is_async: bool) -> PResult<Rc<Func>> {
        if self.is_p("*") {
            return Err(String::from("generator methods are not supported"));
        }
        let (params, rest) = self.params()?;
        let (body, strict) = self.func_body()?;
        Ok(Rc::new(Func { name: key_name, params, rest, body: Body::Block(body), arrow: false, is_async, strict: strict || self.strict }))
    }

    fn class(&mut self, need_name: bool) -> PResult<Rc<Class>> {
        let cname = if self.is_ident() {
            Some(self.ident()?)
        } else if need_name {
            return Err(self.unexpected());
        } else {
            None
        };
        let extends = if self.eat_k("extends") { Some(self.lhs()?) } else { None };
        self.expect_p("{")?;
        let old = self.strict;
        self.strict = true;
        let mut ctor = None;
        let mut members = Vec::new();
        let r: PResult<()> = (|| {
            while !self.eat_p("}") {
                if self.eat_p(";") {
                    continue;
                }
                if self.at_eof() {
                    return Err(self.unexpected());
                }
                let is_static = self.is_k("static") && !matches!(self.peek_at(1), Tok::Punct("(") | Tok::Punct("="));
                if is_static {
                    self.bump();
                    if self.is_p("{") {
                        return Err(String::from("static blocks are not supported"));
                    }
                }
                let mut is_async = false;
                let mut kind = 0; // 0 method/field, 1 get, 2 set
                if self.is_k("async") && !matches!(self.peek_at(1), Tok::Punct("(") | Tok::Punct("=")) && !self.toks[self.i + 1].nl {
                    self.bump();
                    is_async = true;
                } else if (self.is_k("get") || self.is_k("set"))
                    && !matches!(self.peek_at(1), Tok::Punct("(") | Tok::Punct("=") | Tok::Punct(";") | Tok::Punct("}"))
                {
                    kind = if self.is_k("get") { 1 } else { 2 };
                    self.bump();
                }
                let key = self.prop_key()?;
                let key_name = match &key {
                    Key::Name(n) => Some(n.clone()),
                    _ => None,
                };
                if self.is_p("(") {
                    let f = self.method(key_name.clone(), is_async)?;
                    if kind == 0 && !is_static && key_name.as_deref() == Some("constructor") {
                        ctor = Some(f);
                        continue;
                    }
                    let mk = match kind {
                        1 => MemberKind::Get(f),
                        2 => MemberKind::Set(f),
                        _ => MemberKind::Method(f),
                    };
                    members.push(ClassMember { key, is_static, kind: mk });
                } else {
                    // A field.
                    let init = if self.eat_p("=") {
                        let of = self.in_func;
                        self.in_func = true;
                        let e = self.assign(false);
                        self.in_func = of;
                        Some(e?)
                    } else {
                        None
                    };
                    self.semi()?;
                    members.push(ClassMember { key, is_static, kind: MemberKind::Field(init) });
                }
            }
            Ok(())
        })();
        self.strict = old;
        r?;
        Ok(Rc::new(Class { name: cname, extends, ctor, members }))
    }

    // ---- expressions --------------------------------------------------------------

    pub fn expr(&mut self) -> PResult<Expr> {
        let e = self.assign(false)?;
        if self.is_p(",") {
            let mut v = alloc::vec![e];
            while self.eat_p(",") {
                v.push(self.assign(false)?);
            }
            return Ok(Expr::Seq(v));
        }
        Ok(e)
    }

    fn expr_no_in(&mut self) -> PResult<Expr> {
        let e = self.assign(true)?;
        if self.is_p(",") {
            let mut v = alloc::vec![e];
            while self.eat_p(",") {
                v.push(self.assign(true)?);
            }
            return Ok(Expr::Seq(v));
        }
        Ok(e)
    }

    /// Whether the tokens from here form arrow function parameters `( ... ) =>`.
    fn arrow_ahead(&self) -> bool {
        let mut k = self.i;
        if !matches!(self.toks[k].tok, Tok::Punct("(")) {
            return false;
        }
        let mut depth = 0i32;
        while k < self.toks.len() {
            match self.toks[k].tok {
                Tok::Punct("(") | Tok::Punct("[") | Tok::Punct("{") => depth += 1,
                Tok::Punct(")") | Tok::Punct("]") | Tok::Punct("}") => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(self.toks.get(k + 1).map(|t| &t.tok), Some(Tok::Punct("=>"))) && !self.toks[k + 1].nl;
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
            k += 1;
        }
        false
    }

    fn arrow_body(&mut self, params: Vec<(Pat, Option<Expr>)>, rest: Option<Pat>, is_async: bool) -> PResult<Expr> {
        self.expect_p("=>")?;
        let body = if self.is_p("{") {
            let (b, _) = self.func_body()?;
            Body::Block(b)
        } else {
            let of = self.in_func;
            self.in_func = true;
            let e = self.assign(false);
            self.in_func = of;
            Body::Expr(Box::new(e?))
        };
        Ok(Expr::Func(Rc::new(Func { name: None, params, rest, body, arrow: true, is_async, strict: self.strict })))
    }

    fn assign(&mut self, no_in: bool) -> PResult<Expr> {
        self.enter()?;
        let r = self.assign_inner(no_in);
        self.depth -= 1;
        r
    }

    fn assign_inner(&mut self, no_in: bool) -> PResult<Expr> {
        // Arrow functions.
        if self.is_k("async") && !self.toks[self.i + 1].nl {
            let save = self.i;
            self.bump();
            if self.is_ident() && matches!(self.peek_at(1), Tok::Punct("=>")) {
                let p = self.ident()?;
                return self.arrow_body(alloc::vec![(Pat::Id(p), None)], None, true);
            }
            if self.arrow_ahead() {
                let (ps, rest) = self.params()?;
                return self.arrow_body(ps, rest, true);
            }
            self.i = save;
        }
        if self.is_ident() && matches!(self.peek_at(1), Tok::Punct("=>")) && !self.toks[self.i + 1].nl {
            let p = self.ident()?;
            return self.arrow_body(alloc::vec![(Pat::Id(p), None)], None, false);
        }
        if self.arrow_ahead() {
            let (ps, rest) = self.params()?;
            return self.arrow_body(ps, rest, false);
        }
        if self.is_k("yield") {
            return Err(String::from("yield is not supported"));
        }
        let lhs = self.cond(no_in)?;
        if let Tok::Punct(op) = self.peek().clone()
            && matches!(op, "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "**=" | "<<=" | ">>=" | ">>>=" | "&=" | "|=" | "^=" | "&&=" | "||=" | "??=")
        {
            self.bump();
            let target = if op == "=" {
                to_pat(lhs)?
            } else {
                match lhs {
                    Expr::Ident(n) => Pat::Id(n),
                    e @ Expr::Member { .. } => Pat::Expr(Box::new(e)),
                    _ => return Err(String::from("invalid assignment target")),
                }
            };
            let rhs = self.assign(no_in)?;
            return Ok(Expr::Assign(op, Box::new(target), Box::new(rhs)));
        }
        Ok(lhs)
    }

    fn cond(&mut self, no_in: bool) -> PResult<Expr> {
        let c = self.binary(0, no_in)?;
        if self.eat_p("?") {
            let a = self.assign(false)?;
            self.expect_p(":")?;
            let b = self.assign(no_in)?;
            return Ok(Expr::Cond(Box::new(c), Box::new(a), Box::new(b)));
        }
        Ok(c)
    }

    fn binop(&self, no_in: bool) -> Option<(&'static str, u8)> {
        let (op, prec) = match self.peek() {
            Tok::Punct(p) => (
                *p,
                match *p {
                    "??" => 1,
                    "||" => 2,
                    "&&" => 3,
                    "|" => 4,
                    "^" => 5,
                    "&" => 6,
                    "==" | "!=" | "===" | "!==" => 7,
                    "<" | ">" | "<=" | ">=" => 8,
                    "<<" | ">>" | ">>>" => 9,
                    "+" | "-" => 10,
                    "*" | "/" | "%" => 11,
                    "**" => 12,
                    _ => return None,
                },
            ),
            Tok::Kw("instanceof") => ("instanceof", 8),
            Tok::Kw("in") if !no_in => ("in", 8),
            _ => return None,
        };
        Some((op, prec))
    }

    fn binary(&mut self, min: u8, no_in: bool) -> PResult<Expr> {
        self.enter()?;
        let mut lhs = self.unary()?;
        while let Some((op, prec)) = self.binop(no_in) {
            // Operators binding less tightly than `min` belong to an outer level
            // (the right operand of a left-associative operator starts at prec + 1).
            if prec < min {
                break;
            }
            self.bump();
            // `**` is right-associative.
            let rhs = if op == "**" { self.binary(prec, no_in)? } else { self.binary(prec + 1, no_in)? };
            lhs = match op {
                "&&" | "||" | "??" => Expr::Logical(op, Box::new(lhs), Box::new(rhs)),
                _ => Expr::Binary(op, Box::new(lhs), Box::new(rhs)),
            };
            if self.depth > MAX_DEPTH {
                return Err(String::from("program nested too deeply"));
            }
        }
        self.depth -= 1;
        Ok(lhs)
    }

    fn unary(&mut self) -> PResult<Expr> {
        self.enter()?;
        let r = self.unary_inner();
        self.depth -= 1;
        r
    }

    fn unary_inner(&mut self) -> PResult<Expr> {
        match self.peek().clone() {
            Tok::Punct(op @ ("!" | "~" | "+" | "-")) => {
                self.bump();
                let e = self.unary()?;
                if self.is_p("**") {
                    return Err(String::from("unary operator before ** needs parentheses"));
                }
                Ok(Expr::Unary(op, Box::new(e)))
            }
            Tok::Kw(op @ ("typeof" | "void" | "delete")) => {
                self.bump();
                Ok(Expr::Unary(op, Box::new(self.unary()?)))
            }
            Tok::Kw("await") if self.in_func => {
                self.bump();
                Ok(Expr::Unary("await", Box::new(self.unary()?)))
            }
            Tok::Punct(op @ ("++" | "--")) => {
                self.bump();
                let t = self.unary()?;
                check_update_target(&t)?;
                Ok(Expr::Update { op, prefix: true, target: Box::new(t) })
            }
            _ => {
                let e = self.lhs()?;
                if let Tok::Punct(op @ ("++" | "--")) = self.peek().clone()
                    && !self.nl_before()
                {
                    self.bump();
                    check_update_target(&e)?;
                    return Ok(Expr::Update { op, prefix: false, target: Box::new(e) });
                }
                Ok(e)
            }
        }
    }

    fn args(&mut self) -> PResult<Vec<Expr>> {
        self.expect_p("(")?;
        let mut out = Vec::new();
        while !self.eat_p(")") {
            if self.eat_p("...") {
                out.push(Expr::Spread(Box::new(self.assign(false)?)));
            } else {
                out.push(self.assign(false)?);
            }
            if !self.is_p(")") {
                self.expect_p(",")?;
            }
        }
        Ok(out)
    }

    /// Member accesses, calls and `new`.
    fn lhs(&mut self) -> PResult<Expr> {
        let mut e = if self.eat_k("new") {
            if self.is_p(".") {
                return Err(String::from("new.target is not supported"));
            }
            self.enter()?;
            let callee = self.member_only();
            self.depth -= 1;
            let callee = callee?;
            let args = if self.is_p("(") { self.args()? } else { Vec::new() };
            Expr::New(Box::new(callee), args)
        } else {
            self.primary()?
        };
        let mut chained = false;
        let depth0 = self.depth;
        let r = loop {
            // Each link nests the tree one deeper.
            if let Err(e) = self.enter() {
                break Err(e);
            }
            if self.eat_p(".") {
                let n = self.prop_name()?;
                e = Expr::Member { obj: Box::new(e), prop: Key::Name(n), optional: false };
            } else if self.eat_p("?.") {
                chained = true;
                if self.is_p("(") {
                    let args = self.args()?;
                    e = Expr::Call { callee: Box::new(e), args, optional: true };
                } else if self.eat_p("[") {
                    let k = self.expr()?;
                    self.expect_p("]")?;
                    e = Expr::Member { obj: Box::new(e), prop: Key::Computed(Box::new(k)), optional: true };
                } else {
                    let n = self.prop_name()?;
                    e = Expr::Member { obj: Box::new(e), prop: Key::Name(n), optional: true };
                }
            } else if self.eat_p("[") {
                let k = self.expr()?;
                self.expect_p("]")?;
                e = Expr::Member { obj: Box::new(e), prop: Key::Computed(Box::new(k)), optional: false };
            } else if self.is_p("(") {
                let args = self.args()?;
                e = Expr::Call { callee: Box::new(e), args, optional: false };
            } else if matches!(self.peek(), Tok::Template(..)) {
                break Err(String::from("tagged templates are not supported"));
            } else {
                break Ok(());
            }
        };
        self.depth = depth0;
        r?;
        Ok(if chained { Expr::Chain(Box::new(e)) } else { e })
    }

    /// The callee of `new`: member accesses only (no calls).
    fn member_only(&mut self) -> PResult<Expr> {
        let mut e = if self.eat_k("new") {
            let c = self.member_only()?;
            let args = if self.is_p("(") { self.args()? } else { Vec::new() };
            Expr::New(Box::new(c), args)
        } else {
            self.primary()?
        };
        loop {
            if self.eat_p(".") {
                let n = self.prop_name()?;
                e = Expr::Member { obj: Box::new(e), prop: Key::Name(n), optional: false };
            } else if self.eat_p("[") {
                let k = self.expr()?;
                self.expect_p("]")?;
                e = Expr::Member { obj: Box::new(e), prop: Key::Computed(Box::new(k)), optional: false };
            } else {
                return Ok(e);
            }
        }
    }

    fn primary(&mut self) -> PResult<Expr> {
        match self.bump() {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Str(s) => Ok(Expr::Str(name(&s))),
            Tok::Template(parts, srcs) => {
                let mut exprs = Vec::new();
                for s in srcs {
                    self.enter()?;
                    let e = parse_expression(&s, self.depth);
                    self.depth -= 1;
                    exprs.push(e?);
                }
                Ok(Expr::Template(parts.iter().map(|p| name(p)).collect(), exprs))
            }
            Tok::Regex(p, f) => Ok(Expr::Regex(name(&p), name(&f))),
            Tok::Ident(s) => Ok(Expr::Ident(name(&s))),
            Tok::Kw("this") => Ok(Expr::This),
            Tok::Kw("super") => Ok(Expr::Super),
            Tok::Kw("null") => Ok(Expr::Null),
            Tok::Kw("undefined") => Ok(Expr::Undefined),
            Tok::Kw("true") => Ok(Expr::Bool(true)),
            Tok::Kw("false") => Ok(Expr::Bool(false)),
            Tok::Kw("function") => Ok(Expr::Func(self.function(false, false)?)),
            Tok::Kw("async") if self.is_k("function") => {
                self.bump();
                Ok(Expr::Func(self.function(true, false)?))
            }
            Tok::Kw("class") => Ok(Expr::Class(self.class(false)?)),
            Tok::Kw(k) if CONTEXTUAL.contains(&k) => Ok(Expr::Ident(name(k))),
            Tok::Punct("(") => {
                let e = self.expr()?;
                self.expect_p(")")?;
                Ok(e)
            }
            Tok::Punct("[") => {
                let mut items = Vec::new();
                while !self.eat_p("]") {
                    if self.eat_p(",") {
                        items.push(None);
                        continue;
                    }
                    let e = if self.eat_p("...") { Expr::Spread(Box::new(self.assign(false)?)) } else { self.assign(false)? };
                    items.push(Some(e));
                    if !self.is_p("]") {
                        self.expect_p(",")?;
                    }
                }
                Ok(Expr::Array(items))
            }
            Tok::Punct("{") => self.object(),
            Tok::Eof => Err(self.unexpected()),
            _ => {
                self.i -= 1;
                Err(self.unexpected())
            }
        }
    }

    fn object(&mut self) -> PResult<Expr> {
        let mut props = Vec::new();
        while !self.eat_p("}") {
            if self.eat_p("...") {
                props.push(Prop::Spread(self.assign(false)?));
            } else {
                let mut is_async = false;
                let mut kind = PropKind::Init;
                if self.is_k("async") && !matches!(self.peek_at(1), Tok::Punct(",") | Tok::Punct(":") | Tok::Punct("(") | Tok::Punct("}")) {
                    self.bump();
                    is_async = true;
                } else if (self.is_k("get") || self.is_k("set"))
                    && !matches!(self.peek_at(1), Tok::Punct(",") | Tok::Punct(":") | Tok::Punct("(") | Tok::Punct("}"))
                {
                    kind = if self.is_k("get") { PropKind::Get } else { PropKind::Set };
                    self.bump();
                }
                let shorthand_ok = self.is_ident();
                let key = self.prop_key()?;
                let key_name = match &key {
                    Key::Name(n) => Some(n.clone()),
                    _ => None,
                };
                if self.is_p("(") {
                    let f = self.method(key_name, is_async)?;
                    props.push(Prop::KeyValue(key, Expr::Func(f), kind));
                } else if !matches!(kind, PropKind::Init) || is_async {
                    return Err(self.unexpected());
                } else if self.eat_p(":") {
                    props.push(Prop::KeyValue(key, self.assign(false)?, PropKind::Init));
                } else if shorthand_ok && let Some(n) = key_name {
                    // `{a}` and, in patterns, `{a = 1}` (kept as an assignment to rewrite).
                    if self.eat_p("=") {
                        let d = self.assign(false)?;
                        props.push(Prop::KeyValue(key, Expr::Assign("=", Box::new(Pat::Id(n)), Box::new(d)), PropKind::Init));
                    } else {
                        props.push(Prop::KeyValue(key, Expr::Ident(n), PropKind::Init));
                    }
                } else {
                    return Err(self.unexpected());
                }
            }
            if !self.is_p("}") {
                self.expect_p(",")?;
            }
        }
        Ok(Expr::Object(props))
    }
}

fn check_update_target(e: &Expr) -> PResult<()> {
    match e {
        Expr::Ident(_) | Expr::Member { .. } => Ok(()),
        _ => Err(String::from("invalid increment target")),
    }
}

/// An expression on the left of `=` (or in `for ... of`) as a pattern.
pub fn to_pat(e: Expr) -> PResult<Pat> {
    Ok(match e {
        Expr::Ident(n) => Pat::Id(n),
        e @ Expr::Member { .. } => Pat::Expr(Box::new(e)),
        Expr::Array(items) => {
            let mut out = Vec::new();
            let mut rest = None;
            let n = items.len();
            for (i, it) in items.into_iter().enumerate() {
                match it {
                    None => out.push(None),
                    Some(Expr::Spread(inner)) if i + 1 == n => rest = Some(Box::new(to_pat(*inner)?)),
                    Some(Expr::Assign("=", p, d)) => out.push(Some((*p, Some(*d)))),
                    Some(e) => out.push(Some((to_pat(e)?, None))),
                }
            }
            Pat::Arr(out, rest)
        }
        Expr::Object(props) => {
            let mut out = Vec::new();
            let mut rest = None;
            for p in props {
                match p {
                    Prop::Spread(e) => rest = Some(Box::new(to_pat(e)?)),
                    Prop::KeyValue(k, Expr::Assign("=", p, d), PropKind::Init) => out.push((k, *p, Some(*d))),
                    Prop::KeyValue(k, v, PropKind::Init) => out.push((k, to_pat(v)?, None)),
                    _ => return Err(String::from("invalid destructuring target")),
                }
            }
            Pat::Obj(out, rest)
        }
        _ => return Err(String::from("invalid assignment target")),
    })
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Num(n) => format!("number {n}"),
        Tok::Str(_) => String::from("string"),
        Tok::Template(..) => String::from("template"),
        Tok::Ident(s) => format!("'{s}'"),
        Tok::Kw(k) | Tok::Punct(k) => format!("'{k}'"),
        Tok::Regex(..) => String::from("regular expression"),
        Tok::Eof => String::from("end of input"),
    }
}
