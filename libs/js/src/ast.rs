//! The syntax tree.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;

pub type Name = Rc<str>;

#[derive(Debug)]
pub enum Expr {
    Num(f64),
    Str(Name),
    Template(Vec<Name>, Vec<Expr>),
    Regex(Name, Name),
    Ident(Name),
    This,
    /// `super.x` / `super[x]` (the object) or `super(...)` (the call).
    Super,
    Null,
    Undefined,
    Bool(bool),
    Array(Vec<Option<Expr>>),
    Object(Vec<Prop>),
    Func(Rc<Func>),
    Class(Rc<Class>),
    Unary(&'static str, Box<Expr>),
    Update {
        op: &'static str,
        prefix: bool,
        target: Box<Expr>,
    },
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Logical(&'static str, Box<Expr>, Box<Expr>),
    Assign(&'static str, Box<Pat>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        optional: bool,
    },
    New(Box<Expr>, Vec<Expr>),
    Member {
        obj: Box<Expr>,
        prop: Key,
        optional: bool,
    },
    /// The end of an optional chain: a short-circuit inside gives undefined.
    Chain(Box<Expr>),
    Seq(Vec<Expr>),
    Spread(Box<Expr>),
}

/// A property key in a member expression or object literal.
#[derive(Debug)]
pub enum Key {
    Name(Name),
    Computed(Box<Expr>),
}

#[derive(Debug)]
pub enum PropKind {
    Init,
    Get,
    Set,
}

#[derive(Debug)]
pub enum Prop {
    KeyValue(Key, Expr, PropKind),
    Spread(Expr),
}

/// Binding and assignment targets.
#[derive(Debug)]
pub enum Pat {
    Id(Name),
    /// `{a, b: c = 1, ...rest}`.
    Obj(Vec<(Key, Pat, Option<Expr>)>, Option<Box<Pat>>),
    /// `[a, , b = 2, ...rest]`.
    Arr(Vec<Option<(Pat, Option<Expr>)>>, Option<Box<Pat>>),
    /// A member expression (assignment only).
    Expr(Box<Expr>),
}

#[derive(Debug)]
pub enum Body {
    Block(Vec<Stmt>),
    /// An arrow function's single expression.
    Expr(Box<Expr>),
}

#[derive(Debug)]
pub struct Func {
    pub name: Option<Name>,
    pub params: Vec<(Pat, Option<Expr>)>,
    pub rest: Option<Pat>,
    pub body: Body,
    pub arrow: bool,
    pub is_async: bool,
    /// Has `"use strict"` or is in a class (affects `this` for plain calls).
    pub strict: bool,
}

#[derive(Debug)]
pub struct ClassMember {
    pub key: Key,
    pub is_static: bool,
    pub kind: MemberKind,
}

#[derive(Debug)]
pub enum MemberKind {
    Method(Rc<Func>),
    Get(Rc<Func>),
    Set(Rc<Func>),
    Field(Option<Expr>),
}

#[derive(Debug)]
pub struct Class {
    pub name: Option<Name>,
    pub extends: Option<Expr>,
    pub ctor: Option<Rc<Func>>,
    pub members: Vec<ClassMember>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclKind {
    Var,
    Let,
    Const,
}

#[derive(Debug)]
pub enum ForInit {
    Decl(DeclKind, Vec<(Pat, Option<Expr>)>),
    Expr(Expr),
}

#[derive(Debug)]
pub enum Stmt {
    Expr(Expr),
    Decl(DeclKind, Vec<(Pat, Option<Expr>)>),
    Func(Rc<Func>),
    Class(Rc<Class>),
    Return(Option<Expr>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    Block(Vec<Stmt>),
    For {
        init: Option<ForInit>,
        test: Option<Expr>,
        update: Option<Expr>,
        body: Box<Stmt>,
    },
    /// `for (x in o)` / `for (const [k, v] of m)`.
    ForIn {
        decl: Option<DeclKind>,
        pat: Pat,
        obj: Expr,
        body: Box<Stmt>,
        of: bool,
    },
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Break(Option<Name>),
    Continue(Option<Name>),
    Throw(Expr),
    Try {
        block: Vec<Stmt>,
        param: Option<Pat>,
        handler: Option<Vec<Stmt>>,
        finalizer: Option<Vec<Stmt>>,
    },
    Switch(Expr, Vec<(Option<Expr>, Vec<Stmt>)>),
    Labeled(Name, Box<Stmt>),
    Empty,
}
