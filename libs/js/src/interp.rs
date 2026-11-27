//! The evaluator: a heap of objects (collected by mark and sweep between
//! tasks), scopes as heap objects so closures can keep them, and a
//! tree-walking interpreter with a step budget and a call depth limit.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::any::Any;

use crate::ast::*;
use crate::value::*;

/// Deepest JavaScript call nesting (each call uses Rust stack).
pub const MAX_CALL_DEPTH: usize = 90;
/// Most live objects (an out-of-memory error past it).
pub const MAX_OBJECTS: usize = 2_000_000;
/// Longest string a script can build.
pub const MAX_STRING: usize = 16 << 20;
/// Most elements an array may hold.
pub const MAX_ARRAY: usize = 8_000_000;
/// An index this far past an array's end is stored as a plain property.
const SPARSE_GAP: usize = 100_000;

/// How a statement or expression ended other than normally.
#[derive(Debug)]
pub enum Ctl {
    Throw(Value),
    Return(Value),
    Break(Option<Name>),
    Continue(Option<Name>),
    /// An optional chain met null or undefined.
    Short,
    /// Stopped for good (budget, memory): not catchable by the script.
    Halt(String),
}

pub type Res = Result<Value, Ctl>;

pub type NativeFn = fn(&mut Interp, Value, Vec<Value>, &NativeCall) -> Res;

/// Extra information for a native function.
pub struct NativeCall {
    /// Data attached when the function was made.
    pub data: Value,
    /// Called with `new` (the object being built is `this`).
    pub is_new: bool,
    /// The function object itself.
    pub callee: ObjId,
}

#[derive(Clone)]
pub enum Slot {
    Data { v: Value, enumerable: bool, writable: bool },
    Accessor { get: Option<ObjId>, set: Option<ObjId>, enumerable: bool },
}

#[derive(Default)]
pub struct Props {
    list: Vec<(Name, Slot)>,
    index: Option<BTreeMap<Name, usize>>,
}

impl Props {
    pub fn find(&self, k: &str) -> Option<usize> {
        match &self.index {
            Some(ix) => ix.get(k).copied(),
            None => self.list.iter().position(|(n, _)| &**n == k),
        }
    }
    pub fn get(&self, k: &str) -> Option<&Slot> {
        self.find(k).map(|i| &self.list[i].1)
    }
    pub fn set(&mut self, k: Name, s: Slot) {
        match self.find(&k) {
            Some(i) => self.list[i].1 = s,
            None => {
                if let Some(ix) = &mut self.index {
                    ix.insert(k.clone(), self.list.len());
                }
                self.list.push((k, s));
                if self.index.is_none() && self.list.len() > 12 {
                    self.index = Some(self.list.iter().enumerate().map(|(i, (n, _))| (n.clone(), i)).collect());
                }
            }
        }
    }
    pub fn remove(&mut self, k: &str) -> bool {
        match self.find(k) {
            Some(i) => {
                self.list.remove(i);
                if self.index.is_some() {
                    self.index = Some(self.list.iter().enumerate().map(|(i, (n, _))| (n.clone(), i)).collect());
                }
                true
            }
            None => false,
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = &(Name, Slot)> {
        self.list.iter()
    }
}

pub struct Binding {
    pub name: Name,
    pub v: Value,
    pub mutable: bool,
    pub init: bool,
}

pub struct FuncCtx {
    pub this: Value,
    pub this_init: bool,
    pub func: ObjId,
    pub args: Rc<Vec<Value>>,
    pub home: Option<ObjId>,
    /// In a class constructor: the class whose fields `super()` initialises.
    pub class_obj: Option<ObjId>,
}

pub struct Scope {
    pub vars: Vec<Binding>,
    pub parent: Option<ObjId>,
    pub ctx: Option<FuncCtx>,
}

#[derive(Clone)]
pub struct Closure {
    pub func: Rc<Func>,
    pub env: ObjId,
    /// Object whose prototype `super.x` looks in.
    pub home: Option<ObjId>,
    /// Class constructors: the class, its parent and the scope of its definition.
    pub class: Option<Rc<Class>>,
    pub parent: Option<Value>,
}

pub enum PromiseState {
    Pending(Vec<(Value, Value, ObjId)>),
    Fulfilled(Value),
    Rejected(Value),
}

pub enum Kind {
    Ordinary,
    Array(Vec<Value>),
    Func(Closure),
    Native(NativeFn, Value),
    Bound(Value, Value, Vec<Value>),
    Prim(Value),
    Error,
    Date(f64),
    RegExp(Rc<crate::regex::Regex>),
    Map(Vec<(Value, Value)>),
    Set(Vec<Value>),
    Scope(Scope),
    Promise(PromiseState),
    /// An object of the embedding program (a DOM node, ...).
    Host(u64),
}

pub struct Obj {
    pub kind: Kind,
    pub proto: Option<ObjId>,
    pub props: Props,
    pub extensible: bool,
    mark: bool,
}

#[derive(Default, Clone, Copy)]
pub struct Protos {
    pub object: ObjId,
    pub function: ObjId,
    pub array: ObjId,
    pub string: ObjId,
    pub number: ObjId,
    pub boolean: ObjId,
    pub error: ObjId,
    pub type_error: ObjId,
    pub range_error: ObjId,
    pub reference_error: ObjId,
    pub syntax_error: ObjId,
    pub date: ObjId,
    pub regexp: ObjId,
    pub map: ObjId,
    pub set: ObjId,
    pub promise: ObjId,
}

pub struct Interp {
    heap: Vec<Option<Obj>>,
    free: Vec<ObjId>,
    live: usize,
    pub global: ObjId,
    pub global_scope: ObjId,
    pub protos: Protos,
    pub steps: u64,
    pub step_limit: u64,
    depth: usize,
    /// Data of the embedding program (the DOM).
    pub host: Option<Box<dyn Any>>,
    /// Objects the embedding program keeps (listeners, timers).
    pub roots: Vec<Value>,
    /// Lines written by `console.*`.
    pub console: Vec<String>,
    pub microtasks: VecDeque<(Value, Vec<Value>)>,
    /// Milliseconds since 1970 (set by the embedding program).
    pub now_ms: f64,
    /// `setTimeout` / `setInterval`, run by the embedding program with [`Interp::run_timers`].
    pub timers: Vec<Timer>,
    next_timer: u32,
    /// Random number state (Math.random).
    pub rng: u64,
}

pub struct Timer {
    pub id: u32,
    pub due: f64,
    pub every: Option<f64>,
    pub f: Value,
    pub args: Vec<Value>,
}

fn n(s: &str) -> Name {
    Rc::from(s)
}

impl Interp {
    pub fn new() -> Interp {
        let mut it = Interp {
            heap: Vec::new(),
            free: Vec::new(),
            live: 0,
            global: 0,
            global_scope: 0,
            protos: Protos::default(),
            steps: 0,
            step_limit: 50_000_000,
            depth: 0,
            host: None,
            roots: Vec::new(),
            console: Vec::new(),
            microtasks: VecDeque::new(),
            now_ms: 0.0,
            timers: Vec::new(),
            next_timer: 1,
            rng: 0x9e37_79b9_7f4a_7c15,
        };
        let object = it.alloc_raw(Kind::Ordinary, None);
        it.protos.object = object;
        let function = it.alloc_raw(Kind::Native(|_, _, _, _| Ok(Value::Undefined), Value::Undefined), Some(object));
        it.protos.function = function;
        it.global = it.alloc_raw(Kind::Ordinary, Some(object));
        it.global_scope = it.alloc_raw(Kind::Scope(Scope { vars: Vec::new(), parent: None, ctx: None }), None);
        crate::builtins::install(&mut it);
        it
    }

    // ---- heap ---------------------------------------------------------------------

    fn alloc_raw(&mut self, kind: Kind, proto: Option<ObjId>) -> ObjId {
        let o = Obj { kind, proto, props: Props::default(), extensible: true, mark: false };
        self.live += 1;
        match self.free.pop() {
            Some(id) => {
                self.heap[id as usize] = Some(o);
                id
            }
            None => {
                self.heap.push(Some(o));
                (self.heap.len() - 1) as ObjId
            }
        }
    }

    pub fn alloc(&mut self, kind: Kind, proto: Option<ObjId>) -> Result<ObjId, Ctl> {
        if self.live >= MAX_OBJECTS {
            return Err(Ctl::Halt(String::from("out of memory: too many objects")));
        }
        Ok(self.alloc_raw(kind, proto))
    }

    pub fn obj(&self, id: ObjId) -> &Obj {
        self.heap[id as usize].as_ref().expect("live object")
    }
    pub fn obj_mut(&mut self, id: ObjId) -> &mut Obj {
        self.heap[id as usize].as_mut().expect("live object")
    }
    pub fn live_objects(&self) -> usize {
        self.live
    }

    pub fn new_object(&mut self) -> Result<ObjId, Ctl> {
        let p = self.protos.object;
        self.alloc(Kind::Ordinary, Some(p))
    }
    pub fn new_array(&mut self, v: Vec<Value>) -> Res {
        let p = self.protos.array;
        Ok(Value::Obj(self.alloc(Kind::Array(v), Some(p))?))
    }
    pub fn native(&mut self, name: &str, len: usize, f: NativeFn, data: Value) -> Result<ObjId, Ctl> {
        let p = self.protos.function;
        let id = self.alloc(Kind::Native(f, data), Some(p))?;
        let o = self.obj_mut(id);
        o.props.set(n("name"), Slot::Data { v: Value::str(name), enumerable: false, writable: false });
        o.props.set(n("length"), Slot::Data { v: Value::Num(len as f64), enumerable: false, writable: false });
        Ok(id)
    }
    /// Define a non-enumerable method.
    pub fn method(&mut self, on: ObjId, name: &str, len: usize, f: NativeFn) {
        let id = self.native(name, len, f, Value::Undefined).expect("startup");
        self.obj_mut(on).props.set(n(name), Slot::Data { v: Value::Obj(id), enumerable: false, writable: true });
    }
    /// Define a getter (and optional setter) implemented natively.
    pub fn accessor(&mut self, on: ObjId, name: &str, get: NativeFn, set: Option<NativeFn>) {
        let g = self.native(name, 0, get, Value::Undefined).expect("startup");
        let s = set.map(|f| self.native(name, 1, f, Value::Undefined).expect("startup"));
        self.obj_mut(on).props.set(n(name), Slot::Accessor { get: Some(g), set: s, enumerable: false });
    }
    pub fn define(&mut self, on: ObjId, name: &str, v: Value) {
        self.obj_mut(on).props.set(n(name), Slot::Data { v, enumerable: false, writable: true });
    }
    pub fn put(&mut self, on: ObjId, name: &str, v: Value) {
        self.obj_mut(on).props.set(n(name), Slot::Data { v, enumerable: true, writable: true });
    }

    /// Free every object not reachable from the globals, the embedding
    /// program's roots or queued tasks. Only between tasks (no script running).
    pub fn collect(&mut self) {
        if self.depth > 0 {
            return;
        }
        for o in self.heap.iter_mut().flatten() {
            o.mark = false;
        }
        let mut stack: Vec<ObjId> = vec![self.global, self.global_scope, self.protos.object, self.protos.function];
        let p = self.protos;
        stack.extend([
            p.array,
            p.string,
            p.number,
            p.boolean,
            p.error,
            p.type_error,
            p.range_error,
            p.reference_error,
            p.syntax_error,
            p.date,
            p.regexp,
            p.map,
            p.set,
            p.promise,
        ]);
        let push_v = |v: &Value, s: &mut Vec<ObjId>| {
            if let Value::Obj(o) = v {
                s.push(*o);
            }
        };
        for v in &self.roots {
            push_v(v, &mut stack);
        }
        for t in &self.timers {
            push_v(&t.f, &mut stack);
            for a in &t.args {
                push_v(a, &mut stack);
            }
        }
        for (f, args) in &self.microtasks {
            push_v(f, &mut stack);
            for a in args {
                push_v(a, &mut stack);
            }
        }
        while let Some(id) = stack.pop() {
            let Some(o) = self.heap.get_mut(id as usize).and_then(|o| o.as_mut()) else { continue };
            if o.mark {
                continue;
            }
            o.mark = true;
            if let Some(p) = o.proto {
                stack.push(p);
            }
            for (_, s) in o.props.iter() {
                match s {
                    Slot::Data { v, .. } => push_v(v, &mut stack),
                    Slot::Accessor { get, set, .. } => stack.extend(get.iter().chain(set.iter())),
                }
            }
            match &o.kind {
                Kind::Array(v) | Kind::Set(v) => v.iter().for_each(|x| push_v(x, &mut stack)),
                Kind::Map(m) => m.iter().for_each(|(a, b)| {
                    push_v(a, &mut stack);
                    push_v(b, &mut stack);
                }),
                Kind::Func(c) => {
                    stack.push(c.env);
                    stack.extend(c.home);
                    if let Some(p) = &c.parent {
                        push_v(p, &mut stack);
                    }
                }
                Kind::Native(_, d) | Kind::Prim(d) => push_v(d, &mut stack),
                Kind::Bound(f, t, a) => {
                    push_v(f, &mut stack);
                    push_v(t, &mut stack);
                    a.iter().for_each(|x| push_v(x, &mut stack));
                }
                Kind::Scope(sc) => {
                    sc.vars.iter().for_each(|b| push_v(&b.v, &mut stack));
                    stack.extend(sc.parent);
                    if let Some(c) = &sc.ctx {
                        push_v(&c.this, &mut stack);
                        stack.push(c.func);
                        stack.extend(c.home);
                        stack.extend(c.class_obj);
                        c.args.iter().for_each(|x| push_v(x, &mut stack));
                    }
                }
                Kind::Promise(PromiseState::Pending(w)) => w.iter().for_each(|(a, b, p)| {
                    push_v(a, &mut stack);
                    push_v(b, &mut stack);
                    stack.push(*p);
                }),
                Kind::Promise(PromiseState::Fulfilled(v) | PromiseState::Rejected(v)) => push_v(v, &mut stack),
                _ => {}
            }
        }
        for (i, slot) in self.heap.iter_mut().enumerate() {
            if slot.as_ref().is_some_and(|o| !o.mark) {
                *slot = None;
                self.free.push(i as ObjId);
                self.live -= 1;
            }
        }
    }

    // ---- errors -------------------------------------------------------------------

    pub fn make_error(&mut self, proto: ObjId, msg: &str) -> Value {
        match self.alloc(Kind::Error, Some(proto)) {
            Ok(id) => {
                self.define(id, "message", Value::str(msg));
                Value::Obj(id)
            }
            Err(_) => Value::str(msg),
        }
    }
    pub fn type_error(&mut self, msg: &str) -> Ctl {
        let p = self.protos.type_error;
        Ctl::Throw(self.make_error(p, msg))
    }
    pub fn range_error(&mut self, msg: &str) -> Ctl {
        let p = self.protos.range_error;
        Ctl::Throw(self.make_error(p, msg))
    }
    pub fn reference_error(&mut self, msg: &str) -> Ctl {
        let p = self.protos.reference_error;
        Ctl::Throw(self.make_error(p, msg))
    }
    pub fn syntax_error(&mut self, msg: &str) -> Ctl {
        let p = self.protos.syntax_error;
        Ctl::Throw(self.make_error(p, msg))
    }

    fn tick(&mut self) -> Result<(), Ctl> {
        self.steps += 1;
        if self.steps > self.step_limit {
            return Err(Ctl::Halt(String::from("script took too long")));
        }
        Ok(())
    }

    // ---- conversions --------------------------------------------------------------

    pub fn to_string(&mut self, v: &Value) -> Result<Rc<str>, Ctl> {
        Ok(match v {
            Value::Str(s) => s.clone(),
            Value::Undefined => n("undefined"),
            Value::Null => n("null"),
            Value::Bool(b) => n(if *b { "true" } else { "false" }),
            Value::Num(x) => n(&num_to_string(*x)),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "string")?;
                return self.to_string(&p);
            }
        })
    }

    pub fn to_number(&mut self, v: &Value) -> Result<f64, Ctl> {
        Ok(match v {
            Value::Num(x) => *x,
            Value::Undefined => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => *b as u8 as f64,
            Value::Str(s) => str_to_num(s),
            Value::Obj(_) => {
                let p = self.to_primitive(v, "number")?;
                return self.to_number(&p);
            }
        })
    }

    pub fn to_primitive(&mut self, v: &Value, hint: &str) -> Res {
        let Value::Obj(id) = v else { return Ok(v.clone()) };
        if let Kind::Prim(p) = &self.obj(*id).kind {
            return Ok(p.clone());
        }
        if let Kind::Date(t) = self.obj(*id).kind
            && hint == "number"
        {
            return Ok(Value::Num(t));
        }
        let order: [&str; 2] = if hint == "string" || matches!(self.obj(*id).kind, Kind::Date(_)) { ["toString", "valueOf"] } else { ["valueOf", "toString"] };
        for m in order {
            let f = self.get(v, m)?;
            if self.is_callable(&f) {
                let r = self.call(&f, v.clone(), Vec::new())?;
                if !matches!(r, Value::Obj(_)) {
                    return Ok(r);
                }
            }
        }
        Err(self.type_error("cannot convert object to a primitive value"))
    }

    pub fn to_object(&mut self, v: &Value) -> Result<ObjId, Ctl> {
        match v {
            Value::Obj(o) => Ok(*o),
            Value::Undefined | Value::Null => Err(self.type_error("cannot convert undefined or null to an object")),
            p => {
                let proto = self.proto_of_primitive(p);
                self.alloc(Kind::Prim(p.clone()), Some(proto))
            }
        }
    }

    fn proto_of_primitive(&self, v: &Value) -> ObjId {
        match v {
            Value::Str(_) => self.protos.string,
            Value::Num(_) => self.protos.number,
            Value::Bool(_) => self.protos.boolean,
            _ => self.protos.object,
        }
    }

    pub fn key(&mut self, v: &Value) -> Result<Name, Ctl> {
        match v {
            Value::Str(s) => Ok(s.clone()),
            Value::Num(x) if is_int(*x) && *x >= 0.0 && *x < 1e15 => Ok(n(&format!("{}", *x as u64))),
            v => self.to_string(v),
        }
    }

    pub fn is_callable(&self, v: &Value) -> bool {
        match v {
            Value::Obj(o) => matches!(self.obj(*o).kind, Kind::Func(_) | Kind::Native(..) | Kind::Bound(..)),
            _ => false,
        }
    }

    pub fn type_of(&self, v: &Value) -> &'static str {
        match v {
            Value::Undefined => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Obj(_) if self.is_callable(v) => "function",
            Value::Obj(_) => "object",
        }
    }

    // ---- properties ---------------------------------------------------------------

    /// Own property (arrays and string wrappers answer indices and length).
    pub fn own(&self, id: ObjId, k: &str) -> Option<Slot> {
        let o = self.obj(id);
        match &o.kind {
            Kind::Array(v) => {
                if k == "length" {
                    return Some(Slot::Data { v: Value::Num(v.len() as f64), enumerable: false, writable: true });
                }
                if let Some(i) = array_index(k)
                    && i < v.len()
                {
                    return Some(Slot::Data { v: v[i].clone(), enumerable: true, writable: true });
                }
            }
            Kind::Prim(Value::Str(s)) => {
                if k == "length" {
                    return Some(Slot::Data { v: Value::Num(utf16_len(s) as f64), enumerable: false, writable: false });
                }
                if let Some(i) = array_index(k)
                    && i < utf16_len(s)
                {
                    return Some(Slot::Data { v: Value::str(&utf16_slice(s, i, i + 1)), enumerable: true, writable: false });
                }
            }
            _ => {}
        }
        o.props.get(k).cloned()
    }

    /// Find a property along the prototype chain.
    pub fn lookup(&self, mut id: ObjId, k: &str) -> Option<Slot> {
        for _ in 0..10_000 {
            if let Some(s) = self.own(id, k) {
                return Some(s);
            }
            id = self.obj(id).proto?;
        }
        None
    }

    pub fn get(&mut self, base: &Value, k: &str) -> Res {
        let id = match base {
            Value::Obj(o) => *o,
            Value::Str(s) => {
                if k == "length" {
                    return Ok(Value::Num(utf16_len(s) as f64));
                }
                if let Some(i) = array_index(k) {
                    return Ok(if i < utf16_len(s) { Value::str(&utf16_slice(s, i, i + 1)) } else { Value::Undefined });
                }
                self.protos.string
            }
            Value::Num(_) => self.protos.number,
            Value::Bool(_) => self.protos.boolean,
            Value::Undefined | Value::Null => {
                let what = if matches!(base, Value::Null) { "null" } else { "undefined" };
                return Err(self.type_error(&format!("cannot read properties of {what} (reading '{k}')")));
            }
        };
        match self.lookup(id, k) {
            Some(Slot::Data { v, .. }) => Ok(v),
            Some(Slot::Accessor { get: Some(g), .. }) => self.call(&Value::Obj(g), base.clone(), Vec::new()),
            _ => Ok(Value::Undefined),
        }
    }

    pub fn get_v(&mut self, base: &Value, k: &Value) -> Res {
        let k = self.key(k)?;
        self.get(base, &k)
    }

    pub fn set(&mut self, base: &Value, k: &str, v: Value) -> Result<(), Ctl> {
        let id = match base {
            Value::Obj(o) => *o,
            Value::Undefined | Value::Null => {
                let what = if matches!(base, Value::Null) { "null" } else { "undefined" };
                return Err(self.type_error(&format!("cannot set properties of {what} (setting '{k}')")));
            }
            // Primitives: setting is ignored (no setters on their prototypes here).
            _ => return Ok(()),
        };
        // Arrays: indices and length.
        if let Kind::Array(arr) = &mut self.obj_mut(id).kind {
            if k == "length" {
                let len = match &v {
                    Value::Num(x) if *x >= 0.0 && is_int(*x) && *x <= MAX_ARRAY as f64 => *x as usize,
                    _ => return Err(self.range_error("invalid array length")),
                };
                arr.resize(len, Value::Undefined);
                return Ok(());
            }
            // Writes far past the end (sparse arrays) become ordinary properties
            // instead of allocating every element in between.
            if let Some(i) = array_index(k).filter(|&i| i < arr.len() + SPARSE_GAP) {
                if i >= MAX_ARRAY {
                    return Err(self.range_error("array too large"));
                }
                if i >= arr.len() {
                    arr.resize(i + 1, Value::Undefined);
                }
                arr[i] = v;
                return Ok(());
            }
        }
        match self.lookup(id, k) {
            Some(Slot::Accessor { set: Some(s), .. }) => {
                self.call(&Value::Obj(s), base.clone(), vec![v])?;
                Ok(())
            }
            Some(Slot::Accessor { set: None, .. }) => Ok(()),
            Some(Slot::Data { writable: false, .. }) => Ok(()),
            _ => {
                let o = self.obj_mut(id);
                match o.props.find(k) {
                    Some(i) => {
                        if let Slot::Data { v: old, .. } = &mut o.props.list[i].1 {
                            *old = v;
                        }
                    }
                    None if o.extensible => o.props.set(n(k), Slot::Data { v, enumerable: true, writable: true }),
                    None => {}
                }
                Ok(())
            }
        }
    }

    pub fn set_v(&mut self, base: &Value, k: &Value, v: Value) -> Result<(), Ctl> {
        let k = self.key(k)?;
        self.set(base, &k, v)
    }

    /// Own enumerable string keys in order (indices first for arrays and strings).
    pub fn own_keys(&self, id: ObjId) -> Vec<Name> {
        let o = self.obj(id);
        let mut out = Vec::new();
        match &o.kind {
            Kind::Array(v) => out.extend((0..v.len()).map(|i| n(&format!("{i}")))),
            Kind::Prim(Value::Str(s)) => out.extend((0..utf16_len(s)).map(|i| n(&format!("{i}")))),
            _ => {}
        }
        // Integer-like keys first, ascending, then the rest in insertion order.
        let mut ints: Vec<(usize, Name)> = Vec::new();
        let mut rest = Vec::new();
        for (k, s) in o.props.iter() {
            let en = match s {
                Slot::Data { enumerable, .. } | Slot::Accessor { enumerable, .. } => *enumerable,
            };
            if !en {
                continue;
            }
            match array_index(k) {
                Some(i) => ints.push((i, k.clone())),
                None => rest.push(k.clone()),
            }
        }
        ints.sort_by_key(|(i, _)| *i);
        out.extend(ints.into_iter().map(|(_, k)| k));
        out.extend(rest);
        out
    }

    pub fn has_property(&self, id: ObjId, k: &str) -> bool {
        self.lookup(id, k).is_some()
    }

    pub fn delete(&mut self, id: ObjId, k: &str) -> bool {
        if let Kind::Array(v) = &mut self.obj_mut(id).kind
            && let Some(i) = array_index(k)
        {
            if i < v.len() {
                v[i] = Value::Undefined;
            }
            return true;
        }
        self.obj_mut(id).props.remove(k);
        true
    }

    // ---- scopes -------------------------------------------------------------------

    fn scope(&self, id: ObjId) -> &Scope {
        match &self.obj(id).kind {
            Kind::Scope(s) => s,
            _ => unreachable!("not a scope"),
        }
    }
    fn scope_mut(&mut self, id: ObjId) -> &mut Scope {
        match &mut self.obj_mut(id).kind {
            Kind::Scope(s) => s,
            _ => unreachable!("not a scope"),
        }
    }
    fn new_scope(&mut self, parent: ObjId, ctx: Option<FuncCtx>) -> Result<ObjId, Ctl> {
        self.alloc(Kind::Scope(Scope { vars: Vec::new(), parent: Some(parent), ctx }), None)
    }

    fn declare(&mut self, scope: ObjId, name: &Name, v: Value, mutable: bool, init: bool) {
        // Top-level `var` and functions become properties of the global object
        // (a `let`/`const`/`class` there already has its own binding).
        if scope == self.global_scope && mutable && init && !self.scope(scope).vars.iter().any(|b| b.name == *name) {
            let g = self.global;
            let o = self.obj_mut(g);
            match o.props.find(name) {
                Some(i) => o.props.list[i].1 = Slot::Data { v, enumerable: true, writable: true },
                None => o.props.set(name.clone(), Slot::Data { v, enumerable: true, writable: true }),
            }
            return;
        }
        let sc = self.scope_mut(scope);
        match sc.vars.iter_mut().find(|b| b.name == *name) {
            Some(b) => {
                b.v = v;
                b.mutable = mutable;
                b.init = init;
            }
            None => sc.vars.push(Binding { name: name.clone(), v, mutable, init }),
        }
    }

    /// The scope and index of a binding.
    fn resolve(&self, mut scope: ObjId, name: &str) -> Option<(ObjId, usize)> {
        loop {
            let sc = self.scope(scope);
            if let Some(i) = sc.vars.iter().position(|b| &*b.name == name) {
                return Some((scope, i));
            }
            scope = sc.parent?;
        }
    }

    fn lookup_var(&mut self, scope: ObjId, name: &Name) -> Res {
        if let Some((s, i)) = self.resolve(scope, name) {
            let b = &self.scope(s).vars[i];
            if !b.init {
                return Err(self.reference_error(&format!("cannot access '{name}' before initialization")));
            }
            return Ok(b.v.clone());
        }
        if &**name == "arguments"
            && let Some(ctx) = self.func_ctx(scope)
        {
            let args = (*self.scope(ctx).ctx.as_ref().unwrap().args).clone();
            return self.new_array(args);
        }
        let g = self.global;
        if self.has_property(g, name) {
            return self.get(&Value::Obj(g), name);
        }
        Err(self.reference_error(&format!("{name} is not defined")))
    }

    fn assign_var(&mut self, scope: ObjId, name: &Name, v: Value) -> Result<(), Ctl> {
        if let Some((s, i)) = self.resolve(scope, name) {
            let b = &mut self.scope_mut(s).vars[i];
            if !b.init {
                return Err(self.reference_error(&format!("cannot access '{name}' before initialization")));
            }
            if !b.mutable {
                return Err(self.type_error(&format!("assignment to constant variable '{name}'")));
            }
            b.v = v;
            return Ok(());
        }
        // Sloppy mode: assigning an undeclared name makes a global.
        let g = self.global;
        self.set(&Value::Obj(g), name, v)
    }

    /// The nearest scope with a function context (not arrows).
    fn func_ctx(&self, mut scope: ObjId) -> Option<ObjId> {
        loop {
            let sc = self.scope(scope);
            if sc.ctx.is_some() {
                return Some(scope);
            }
            scope = sc.parent?;
        }
    }

    fn this_value(&mut self, scope: ObjId) -> Res {
        match self.func_ctx(scope) {
            Some(s) => {
                let c = self.scope(s).ctx.as_ref().unwrap();
                if !c.this_init {
                    return Err(self.reference_error("must call super() before using 'this'"));
                }
                Ok(c.this.clone())
            }
            None => Ok(Value::Obj(self.global)),
        }
    }

    // ---- running ------------------------------------------------------------------

    /// Run a program in the global scope; the value of its last expression statement.
    pub fn run(&mut self, src: &str) -> Result<Value, Value> {
        let prog = match crate::parser::parse_program(src) {
            Ok(p) => p,
            Err(e) => {
                let p = self.protos.syntax_error;
                return Err(self.make_error(p, &e));
            }
        };
        let prog = Rc::new(prog);
        let gs = self.global_scope;
        let r = (|| {
            self.hoist(&prog, gs, true)?;
            let mut last = Value::Undefined;
            for s in prog.iter() {
                if let Some(v) = self.exec(s, gs)? {
                    last = v;
                }
            }
            Ok(last)
        })();
        self.depth = 0;
        let r = match r {
            Ok(v) => Ok(v),
            Err(Ctl::Throw(v)) => Err(v),
            Err(Ctl::Halt(m)) => Err(Value::str(&m)),
            Err(Ctl::Return(v)) => Ok(v),
            Err(_) => Ok(Value::Undefined),
        };
        self.run_microtasks();
        r
    }

    /// Call a function from the embedding program (event handler, timer).
    pub fn call_from_host(&mut self, f: &Value, this: Value, args: Vec<Value>) -> Result<Value, Value> {
        let r = self.call(f, this, args);
        self.depth = 0;
        let r = match r {
            Ok(v) => Ok(v),
            Err(Ctl::Throw(v)) => Err(v),
            Err(Ctl::Halt(m)) => Err(Value::str(&m)),
            Err(_) => Ok(Value::Undefined),
        };
        self.run_microtasks();
        r
    }

    /// Add a timer; its id.
    pub fn add_timer(&mut self, f: Value, delay: f64, every: bool, args: Vec<Value>) -> Result<u32, Ctl> {
        if self.timers.len() >= 10_000 {
            return Err(self.range_error("too many timers"));
        }
        let id = self.next_timer;
        self.next_timer = self.next_timer.wrapping_add(1).max(1);
        let d = if delay.is_finite() { delay.clamp(0.0, 2_147_483_647.0) } else { 0.0 };
        let d = if every { d.max(4.0) } else { d };
        self.timers.push(Timer { id, due: self.now_ms + d, every: every.then_some(d), f, args });
        Ok(id)
    }

    /// When the next timer is due (ms since 1970).
    pub fn next_timer_due(&self) -> Option<f64> {
        self.timers.iter().map(|t| t.due).fold(None, |a: Option<f64>, d| Some(a.map_or(d, |a| a.min(d))))
    }

    /// Run the timers due at `now_ms` (at most `max` callbacks); errors go to the console.
    pub fn run_timers(&mut self, now_ms: f64, max: usize) -> usize {
        self.now_ms = now_ms;
        let mut ran = 0;
        while ran < max {
            let Some(i) = self.timers.iter().enumerate().filter(|(_, t)| t.due <= now_ms).min_by(|a, b| a.1.due.total_cmp(&b.1.due)).map(|(i, _)| i) else {
                break;
            };
            let (f, args, id) = {
                let t = &mut self.timers[i];
                (t.f.clone(), t.args.clone(), t.id)
            };
            match self.timers[i].every {
                Some(d) => self.timers[i].due = now_ms + d,
                None => {
                    self.timers.remove(i);
                }
            }
            self.steps = 0;
            if let Err(e) = self.call_from_host(&f, Value::Undefined, args) {
                let m = self.describe_error(&e);
                self.console.push(format!("error: {m}"));
                // A timer that halts (too long) is not run again.
                if let Some(t) = self.timers.iter().position(|t| t.id == id) {
                    self.timers.remove(t);
                }
            }
            ran += 1;
        }
        ran
    }

    pub fn run_microtasks(&mut self) {
        let mut n = 0;
        while let Some((f, args)) = self.microtasks.pop_front() {
            n += 1;
            if n > 100_000 {
                self.microtasks.clear();
                self.console.push(String::from("error: too many promise reactions"));
                break;
            }
            if let Err(e) = self.call(&f, Value::Undefined, args) {
                if let Ctl::Halt(m) = e {
                    self.console.push(format!("error: {m}"));
                    self.microtasks.clear();
                }
                self.depth = 0;
            }
        }
    }

    /// A readable form of an exception (for the console).
    pub fn describe_error(&mut self, v: &Value) -> String {
        if let Value::Obj(id) = v
            && matches!(self.obj(*id).kind, Kind::Error)
        {
            let name = self.get(v, "name").ok().and_then(|x| self.to_string(&x).ok()).unwrap_or_else(|| n("Error"));
            let msg = self.get(v, "message").ok().and_then(|x| self.to_string(&x).ok()).unwrap_or_else(|| n(""));
            return if msg.is_empty() { name.to_string() } else { format!("{name}: {msg}") };
        }
        self.display(v)
    }

    /// `console.log` form of a value.
    pub fn display(&mut self, v: &Value) -> String {
        let mut seen = Vec::new();
        self.display_inner(v, 0, &mut seen)
    }

    fn display_inner(&mut self, v: &Value, depth: usize, seen: &mut Vec<ObjId>) -> String {
        match v {
            Value::Str(s) if depth > 0 => quote(s),
            Value::Obj(id) => {
                let id = *id;
                if seen.contains(&id) {
                    return String::from("[Circular]");
                }
                if depth > 3 {
                    return String::from("[Object]");
                }
                if self.is_callable(v) {
                    let name = self.get(v, "name").ok().and_then(|x| self.to_string(&x).ok()).unwrap_or_else(|| n(""));
                    return format!("[Function: {}]", if name.is_empty() { "anonymous" } else { &name });
                }
                seen.push(id);
                let s = match &self.obj(id).kind {
                    Kind::Array(a) => {
                        let a = a.clone();
                        let parts: Vec<String> = a.iter().take(100).map(|x| self.display_inner(x, depth + 1, seen)).collect();
                        format!("[ {} ]", parts.join(", "))
                    }
                    Kind::Error => self.describe_error(v),
                    _ => {
                        let keys = self.own_keys(id);
                        let mut parts = Vec::new();
                        for k in keys.iter().take(50) {
                            let x = self.get(v, k).unwrap_or(Value::Undefined);
                            parts.push(format!("{k}: {}", self.display_inner(&x, depth + 1, seen)));
                        }
                        if parts.is_empty() { String::from("{}") } else { format!("{{ {} }}", parts.join(", ")) }
                    }
                };
                seen.pop();
                s
            }
            v => self.to_string(v).map(|s| s.to_string()).unwrap_or_default(),
        }
    }

    // ---- hoisting -----------------------------------------------------------------

    /// Declare `var`s (and, with `funcs`, function declarations) of a body
    /// in `scope`, and the lexical declarations of its top level.
    fn hoist(&mut self, body: &[Stmt], scope: ObjId, vars: bool) -> Result<(), Ctl> {
        if vars {
            let mut names = Vec::new();
            collect_vars(body, &mut names);
            for name in names {
                if self.scope(scope).vars.iter().any(|b| b.name == name) {
                    continue;
                }
                if scope == self.global_scope {
                    let g = self.global;
                    if !self.obj(g).props.find(&name).is_some() {
                        self.declare(scope, &name, Value::Undefined, true, true);
                    }
                } else {
                    self.declare(scope, &name, Value::Undefined, true, true);
                }
            }
        }
        self.hoist_lexical(body, scope)
    }

    fn hoist_lexical(&mut self, body: &[Stmt], scope: ObjId) -> Result<(), Ctl> {
        for s in body {
            match s {
                Stmt::Decl(k @ (DeclKind::Let | DeclKind::Const), list) => {
                    for (p, _) in list {
                        let mut names = Vec::new();
                        pat_names(p, &mut names);
                        for name in names {
                            self.declare_lexical(scope, &name, *k == DeclKind::Let);
                        }
                    }
                }
                Stmt::Class(c) => {
                    if let Some(name) = &c.name {
                        self.declare_lexical(scope, name, true);
                    }
                }
                _ => {}
            }
        }
        // Function declarations are initialised before the block runs.
        for s in body {
            if let Stmt::Func(f) = s {
                let fv = self.make_closure(f.clone(), scope, None)?;
                let name = f.name.clone().unwrap_or_else(|| n(""));
                self.declare(scope, &name, fv, true, true);
            }
        }
        Ok(())
    }

    fn declare_lexical(&mut self, scope: ObjId, name: &Name, mutable: bool) {
        let sc = self.scope_mut(scope);
        match sc.vars.iter_mut().find(|b| b.name == *name) {
            Some(b) => {
                b.init = false;
                b.mutable = mutable;
            }
            None => sc.vars.push(Binding { name: name.clone(), v: Value::Undefined, mutable, init: false }),
        }
    }

    pub fn make_closure(&mut self, f: Rc<Func>, env: ObjId, home: Option<ObjId>) -> Res {
        let pf = self.protos.function;
        let arrow = f.arrow;
        let fname = f.name.clone().unwrap_or_else(|| n(""));
        let nparams = f.params.iter().take_while(|(_, d)| d.is_none()).count();
        let id = self.alloc(Kind::Func(Closure { func: f, env, home, class: None, parent: None }), Some(pf))?;
        self.obj_mut(id).props.set(n("name"), Slot::Data { v: Value::Str(fname), enumerable: false, writable: false });
        self.obj_mut(id).props.set(n("length"), Slot::Data { v: Value::Num(nparams as f64), enumerable: false, writable: false });
        if !arrow {
            let proto = self.new_object()?;
            self.define(proto, "constructor", Value::Obj(id));
            self.obj_mut(id).props.set(n("prototype"), Slot::Data { v: Value::Obj(proto), enumerable: false, writable: true });
        }
        Ok(Value::Obj(id))
    }

    // ---- statements ---------------------------------------------------------------

    /// Run statements in a new block scope if any of them declares lexically.
    fn exec_block(&mut self, body: &[Stmt], scope: ObjId) -> Result<Option<Value>, Ctl> {
        let needs = body.iter().any(|s| matches!(s, Stmt::Decl(DeclKind::Let | DeclKind::Const, _) | Stmt::Class(_) | Stmt::Func(_)));
        let sc = if needs {
            let s = self.new_scope(scope, None)?;
            self.hoist_lexical(body, s)?;
            s
        } else {
            scope
        };
        let mut last = None;
        for s in body {
            if let Some(v) = self.exec(s, sc)? {
                last = Some(v);
            }
        }
        Ok(last)
    }

    fn exec(&mut self, s: &Stmt, scope: ObjId) -> Result<Option<Value>, Ctl> {
        self.tick()?;
        match s {
            Stmt::Expr(e) => Ok(Some(self.eval(e, scope)?)),
            Stmt::Decl(kind, list) => {
                for (p, init) in list {
                    let v = match init {
                        Some(e) => {
                            let v = self.eval(e, scope)?;
                            self.name_anonymous(&v, p);
                            v
                        }
                        None if *kind == DeclKind::Var => continue,
                        None => Value::Undefined,
                    };
                    self.bind_pat(p, v, scope, Some(*kind))?;
                }
                Ok(None)
            }
            Stmt::Func(_) => Ok(None),
            Stmt::Class(c) => {
                let v = self.make_class(c, scope)?;
                if let Some(name) = &c.name {
                    self.declare(scope, name, v, true, true);
                }
                Ok(None)
            }
            Stmt::Return(e) => {
                let v = match e {
                    Some(e) => self.eval(e, scope)?,
                    None => Value::Undefined,
                };
                Err(Ctl::Return(v))
            }
            Stmt::If(c, a, b) => {
                let cv = self.eval(c, scope)?;
                if cv.truthy() {
                    self.exec(a, scope)
                } else if let Some(b) = b {
                    self.exec(b, scope)
                } else {
                    Ok(None)
                }
            }
            Stmt::Block(b) => self.exec_block(b, scope),
            Stmt::Empty => Ok(None),
            Stmt::Throw(e) => {
                let v = self.eval(e, scope)?;
                Err(Ctl::Throw(v))
            }
            Stmt::Try { block, param, handler, finalizer } => {
                let mut r = self.exec_block(block, scope);
                if let (Err(Ctl::Throw(ex)), Some(h)) = (&r, handler) {
                    let ex = ex.clone();
                    let sc = self.new_scope(scope, None)?;
                    if let Some(p) = param {
                        self.bind_pat(p, ex, sc, Some(DeclKind::Let))?;
                    }
                    r = self.exec_block(h, sc);
                }
                if let Some(f) = finalizer {
                    // A halt is never interrupted by `finally`.
                    if matches!(r, Err(Ctl::Halt(_))) {
                        return r;
                    }
                    self.exec_block(f, scope)?;
                }
                r
            }
            Stmt::Labeled(l, body) => match self.exec_loop_labeled(body, scope, Some(l)) {
                Err(Ctl::Break(Some(b))) if b == *l => Ok(None),
                r => r,
            },
            Stmt::While(..) | Stmt::DoWhile(..) | Stmt::For { .. } | Stmt::ForIn { .. } => self.exec_loop_labeled(s, scope, None),
            Stmt::Break(l) => Err(Ctl::Break(l.clone())),
            Stmt::Continue(l) => Err(Ctl::Continue(l.clone())),
            Stmt::Switch(d, cases) => {
                let dv = self.eval(d, scope)?;
                let sc = self.new_scope(scope, None)?;
                let all: Vec<&Stmt> = cases.iter().flat_map(|(_, b)| b.iter()).collect();
                for s in &all {
                    if let Stmt::Decl(k @ (DeclKind::Let | DeclKind::Const), list) = s {
                        for (p, _) in list {
                            let mut names = Vec::new();
                            pat_names(p, &mut names);
                            for name in names {
                                self.declare_lexical(sc, &name, *k == DeclKind::Let);
                            }
                        }
                    }
                }
                let mut start = None;
                for (i, (t, _)) in cases.iter().enumerate() {
                    if let Some(t) = t {
                        let tv = self.eval(t, sc)?;
                        if tv.strict_eq(&dv) {
                            start = Some(i);
                            break;
                        }
                    }
                }
                let start = start.or_else(|| cases.iter().position(|(t, _)| t.is_none()));
                if let Some(st) = start {
                    for (_, body) in &cases[st..] {
                        for s in body {
                            match self.exec(s, sc) {
                                Err(Ctl::Break(None)) => return Ok(None),
                                Err(e) => return Err(e),
                                Ok(_) => {}
                            }
                        }
                    }
                }
                Ok(None)
            }
        }
    }

    /// Loops (labelled or not). `continue label` matching this loop continues it.
    fn exec_loop_labeled(&mut self, s: &Stmt, scope: ObjId, label: Option<&Name>) -> Result<Option<Value>, Ctl> {
        // Handles break/continue for the loop body: Ok(true) to stop the loop.
        // The value of the last body run is the loop's value.
        let last = core::cell::RefCell::new(None);
        let body_done = |r: Result<Option<Value>, Ctl>| -> Result<bool, Ctl> {
            match r {
                Ok(v) => {
                    if v.is_some() {
                        *last.borrow_mut() = v;
                    }
                    Ok(false)
                }
                Err(Ctl::Break(None)) => Ok(true),
                Err(Ctl::Continue(None)) => Ok(false),
                Err(Ctl::Continue(Some(l))) if Some(&l) == label => Ok(false),
                Err(e) => Err(e),
            }
        };
        match s {
            Stmt::While(c, body) => {
                loop {
                    self.tick()?;
                    if !self.eval(c, scope)?.truthy() {
                        break;
                    }
                    if body_done(self.exec(body, scope))? {
                        break;
                    }
                }
                Ok(last.take())
            }
            Stmt::DoWhile(body, c) => {
                loop {
                    self.tick()?;
                    if body_done(self.exec(body, scope))? {
                        break;
                    }
                    if !self.eval(c, scope)?.truthy() {
                        break;
                    }
                }
                Ok(last.take())
            }
            Stmt::For { init, test, update, body } => {
                let mut sc = self.new_scope(scope, None)?;
                let mut per_iter: Vec<Name> = Vec::new();
                match init {
                    Some(ForInit::Decl(kind, list)) => {
                        if *kind != DeclKind::Var {
                            for (p, _) in list {
                                pat_names(p, &mut per_iter);
                            }
                        }
                        for (p, e) in list {
                            let v = match e {
                                Some(e) => self.eval(e, sc)?,
                                None => Value::Undefined,
                            };
                            self.bind_pat(p, v, sc, Some(*kind))?;
                        }
                    }
                    Some(ForInit::Expr(e)) => {
                        self.eval(e, sc)?;
                    }
                    None => {}
                }
                loop {
                    self.tick()?;
                    if let Some(t) = test
                        && !self.eval(t, sc)?.truthy()
                    {
                        break;
                    }
                    if body_done(self.exec(body, sc))? {
                        break;
                    }
                    // `let` bindings are fresh for every iteration (closures keep their own).
                    if !per_iter.is_empty() {
                        let next = self.new_scope(scope, None)?;
                        let vals: Vec<(Name, Value, bool)> = self.scope(sc).vars.iter().map(|b| (b.name.clone(), b.v.clone(), b.mutable)).collect();
                        for (nm, v, m) in vals {
                            self.scope_mut(next).vars.push(Binding { name: nm, v, mutable: m, init: true });
                        }
                        sc = next;
                    }
                    if let Some(u) = update {
                        self.eval(u, sc)?;
                    }
                }
                Ok(last.take())
            }
            Stmt::ForIn { decl, pat, obj, body, of } => {
                let ov = self.eval(obj, scope)?;
                let items: Vec<Value> = if *of {
                    self.iterate(&ov)?
                } else {
                    match &ov {
                        Value::Undefined | Value::Null => Vec::new(),
                        v => {
                            let id = self.to_object(v)?;
                            // Enumerable keys along the prototype chain.
                            let mut keys: Vec<Name> = Vec::new();
                            let mut cur = Some(id);
                            let mut guard = 0;
                            while let Some(c) = cur {
                                for k in self.own_keys(c) {
                                    if !keys.contains(&k) {
                                        keys.push(k);
                                    }
                                }
                                cur = self.obj(c).proto;
                                guard += 1;
                                if guard > 1000 {
                                    break;
                                }
                            }
                            keys.into_iter().map(Value::Str).collect()
                        }
                    }
                };
                for item in items {
                    self.tick()?;
                    let sc = self.new_scope(scope, None)?;
                    match decl {
                        Some(k) => self.bind_pat(pat, item, sc, Some(*k))?,
                        None => self.bind_pat(pat, item, sc, None)?,
                    }
                    if body_done(self.exec(body, sc))? {
                        break;
                    }
                }
                Ok(last.take())
            }
            other => self.exec(other, scope),
        }
    }

    /// The values `for ... of` and spreading go through.
    pub fn iterate(&mut self, v: &Value) -> Result<Vec<Value>, Ctl> {
        match v {
            Value::Str(s) => Ok(s.chars().map(|c| Value::str(c.encode_utf8(&mut [0u8; 4]))).collect()),
            Value::Obj(id) => {
                let id = *id;
                match &self.obj(id).kind {
                    Kind::Array(a) => return Ok(a.clone()),
                    Kind::Set(s) => return Ok(s.clone()),
                    Kind::Map(m) => {
                        let m = m.clone();
                        let mut out = Vec::new();
                        for (k, v) in m {
                            out.push(self.new_array(vec![k, v])?);
                        }
                        return Ok(out);
                    }
                    Kind::Prim(Value::Str(s)) => {
                        let s = s.clone();
                        return self.iterate(&Value::Str(s));
                    }
                    _ => {}
                }
                // Array-like host collections (NodeList) and iterator objects with next().
                let next = self.get(v, "next")?;
                if self.is_callable(&next) {
                    let mut out = Vec::new();
                    for _ in 0..MAX_ARRAY {
                        self.tick()?;
                        let r = self.call(&next, v.clone(), Vec::new())?;
                        if self.get(&r, "done")?.truthy() {
                            return Ok(out);
                        }
                        out.push(self.get(&r, "value")?);
                    }
                }
                let len = self.get(v, "length")?;
                if let Value::Num(l) = len {
                    let l = (l.max(0.0) as usize).min(MAX_ARRAY);
                    let mut out = Vec::with_capacity(l.min(1024));
                    for i in 0..l {
                        out.push(self.get(v, &format!("{i}"))?);
                    }
                    return Ok(out);
                }
                Err(self.type_error("object is not iterable"))
            }
            _ => Err(self.type_error(&format!("{} is not iterable", self.type_of(v)))),
        }
    }

    /// Give an anonymous function the name it is bound to.
    fn name_anonymous(&mut self, v: &Value, p: &Pat) {
        if let (Value::Obj(id), Pat::Id(name)) = (v, p)
            && matches!(self.obj(*id).kind, Kind::Func(_))
            && matches!(self.obj(*id).props.get("name"), Some(Slot::Data { v: Value::Str(s), .. }) if s.is_empty())
        {
            self.obj_mut(*id).props.set(n("name"), Slot::Data { v: Value::Str(name.clone()), enumerable: false, writable: false });
        }
    }

    /// Bind (declaring with `decl`, else assigning) a pattern to a value.
    fn bind_pat(&mut self, p: &Pat, v: Value, scope: ObjId, decl: Option<DeclKind>) -> Result<(), Ctl> {
        match p {
            Pat::Id(name) => match decl {
                Some(DeclKind::Var) => {
                    // Assign to the hoisted var (the nearest function scope).
                    match self.resolve(scope, name) {
                        Some((s, i)) => {
                            self.scope_mut(s).vars[i].v = v;
                            Ok(())
                        }
                        None => {
                            let g = self.global;
                            self.set(&Value::Obj(g), name, v)
                        }
                    }
                }
                Some(k) => {
                    self.declare(scope, name, v, k != DeclKind::Const, true);
                    Ok(())
                }
                None => self.assign_var(scope, name, v),
            },
            Pat::Expr(e) => match &**e {
                Expr::Member { obj, prop, .. } => {
                    let o = self.eval(obj, scope)?;
                    let k = self.prop_key(prop, scope)?;
                    self.set(&o, &k, v)
                }
                _ => Err(self.syntax_error("invalid assignment target")),
            },
            Pat::Arr(items, rest) => {
                let vals = self.iterate(&v)?;
                for (i, it) in items.iter().enumerate() {
                    if let Some((p, d)) = it {
                        let mut x = vals.get(i).cloned().unwrap_or(Value::Undefined);
                        if matches!(x, Value::Undefined)
                            && let Some(d) = d
                        {
                            x = self.eval(d, scope)?;
                        }
                        self.bind_pat(p, x, scope, decl)?;
                    }
                }
                if let Some(r) = rest {
                    let tail = vals.get(items.len()..).map(|s| s.to_vec()).unwrap_or_default();
                    let arr = self.new_array(tail)?;
                    self.bind_pat(r, arr, scope, decl)?;
                }
                Ok(())
            }
            Pat::Obj(props, rest) => {
                if v.is_nullish() {
                    return Err(self.type_error("cannot destructure undefined or null"));
                }
                let mut used = Vec::new();
                for (k, p, d) in props {
                    let key = match k {
                        Key::Name(nm) => nm.clone(),
                        Key::Computed(e) => {
                            let kv = self.eval(e, scope)?;
                            self.key(&kv)?
                        }
                    };
                    let mut x = self.get(&v, &key)?;
                    if matches!(x, Value::Undefined)
                        && let Some(d) = d
                    {
                        x = self.eval(d, scope)?;
                        self.name_anonymous(&x, p);
                    }
                    used.push(key);
                    self.bind_pat(p, x, scope, decl)?;
                }
                if let Some(r) = rest {
                    let o = self.new_object()?;
                    if let Value::Obj(src) = &v {
                        for k in self.own_keys(*src) {
                            if !used.contains(&k) {
                                let x = self.get(&v, &k)?;
                                self.put(o, &k, x);
                            }
                        }
                    }
                    self.bind_pat(r, Value::Obj(o), scope, decl)?;
                }
                Ok(())
            }
        }
    }

    fn prop_key(&mut self, k: &Key, scope: ObjId) -> Result<Name, Ctl> {
        match k {
            Key::Name(nm) => Ok(nm.clone()),
            Key::Computed(e) => {
                let v = self.eval(e, scope)?;
                self.key(&v)
            }
        }
    }

    // ---- expressions --------------------------------------------------------------

    fn eval_args(&mut self, args: &[Expr], scope: ObjId) -> Result<Vec<Value>, Ctl> {
        let mut out = Vec::with_capacity(args.len());
        for a in args {
            if let Expr::Spread(e) = a {
                let v = self.eval(e, scope)?;
                out.extend(self.iterate(&v)?);
            } else {
                out.push(self.eval(a, scope)?);
            }
        }
        Ok(out)
    }

    pub fn eval(&mut self, e: &Expr, scope: ObjId) -> Res {
        self.tick()?;
        match e {
            Expr::Num(x) => Ok(Value::Num(*x)),
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Null => Ok(Value::Null),
            Expr::Undefined => Ok(Value::Undefined),
            Expr::Template(parts, exprs) => {
                let mut s = String::new();
                for (i, p) in parts.iter().enumerate() {
                    s.push_str(p);
                    if let Some(e) = exprs.get(i) {
                        let v = self.eval(e, scope)?;
                        let t = self.to_string(&v)?;
                        s.push_str(&t);
                        if s.len() > MAX_STRING {
                            return Err(self.range_error("string too long"));
                        }
                    }
                }
                Ok(Value::str(&s))
            }
            Expr::Regex(p, f) => crate::builtins::make_regexp(self, p, f),
            Expr::Ident(name) => self.lookup_var(scope, name),
            Expr::This => self.this_value(scope),
            Expr::Super => Err(self.syntax_error("'super' keyword unexpected here")),
            Expr::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    match it {
                        None => out.push(Value::Undefined),
                        Some(Expr::Spread(e)) => {
                            let v = self.eval(e, scope)?;
                            out.extend(self.iterate(&v)?);
                        }
                        Some(e) => out.push(self.eval(e, scope)?),
                    }
                    if out.len() > MAX_ARRAY {
                        return Err(self.range_error("array too large"));
                    }
                }
                self.new_array(out)
            }
            Expr::Object(props) => {
                let o = self.new_object()?;
                for p in props {
                    match p {
                        Prop::Spread(e) => {
                            let v = self.eval(e, scope)?;
                            if let Value::Obj(src) = &v {
                                for k in self.own_keys(*src) {
                                    let x = self.get(&v, &k)?;
                                    self.put(o, &k, x);
                                }
                            } else if let Value::Str(s) = &v {
                                for (i, c) in s.chars().enumerate() {
                                    self.put(o, &format!("{i}"), Value::str(c.encode_utf8(&mut [0u8; 4])));
                                }
                            }
                        }
                        Prop::KeyValue(k, ve, kind) => {
                            let key = self.prop_key(k, scope)?;
                            let v = match ve {
                                Expr::Func(f) if !f.arrow => self.make_closure(f.clone(), scope, Some(o))?,
                                ve => self.eval(ve, scope)?,
                            };
                            if let (Value::Obj(fid), true) = (&v, matches!(ve, Expr::Func(_) | Expr::Class(_)))
                                && matches!(self.obj(*fid).props.get("name"), Some(Slot::Data { v: Value::Str(s), .. }) if s.is_empty())
                            {
                                self.obj_mut(*fid).props.set(n("name"), Slot::Data { v: Value::Str(key.clone()), enumerable: false, writable: false });
                            }
                            match kind {
                                PropKind::Init => self.put(o, &key, v),
                                PropKind::Get | PropKind::Set => {
                                    let f = v.as_obj();
                                    let (mut g, mut s) = match self.obj(o).props.get(&key) {
                                        Some(Slot::Accessor { get, set, .. }) => (*get, *set),
                                        _ => (None, None),
                                    };
                                    if matches!(kind, PropKind::Get) {
                                        g = f;
                                    } else {
                                        s = f;
                                    }
                                    self.obj_mut(o).props.set(key, Slot::Accessor { get: g, set: s, enumerable: true });
                                }
                            }
                        }
                    }
                }
                Ok(Value::Obj(o))
            }
            Expr::Func(f) => {
                // A named function expression sees its own name.
                if let (Some(name), false) = (&f.name, f.arrow) {
                    let sc = self.new_scope(scope, None)?;
                    let fv = self.make_closure(f.clone(), sc, None)?;
                    self.declare(sc, name, fv.clone(), false, true);
                    return Ok(fv);
                }
                self.make_closure(f.clone(), scope, None)
            }
            Expr::Class(c) => self.make_class(c, scope),
            Expr::Unary(op, x) => self.unary(op, x, scope),
            Expr::Update { op, prefix, target } => {
                let old = self.eval(target, scope)?;
                let oldn = self.to_number(&old)?;
                let newv = if *op == "++" { oldn + 1.0 } else { oldn - 1.0 };
                self.assign_to(target, Value::Num(newv), scope)?;
                Ok(Value::Num(if *prefix { newv } else { oldn }))
            }
            Expr::Binary(..) => {
                // A left-leaning chain (`a + b + c + ...`) is evaluated in a loop,
                // however long it is.
                let mut spine = Vec::new();
                let mut cur = e;
                while let Expr::Binary(op, a, b) = cur {
                    spine.push((*op, &**b));
                    cur = a;
                }
                let mut acc = self.eval(cur, scope)?;
                for (op, b) in spine.into_iter().rev() {
                    let bv = self.eval(b, scope)?;
                    acc = self.binary(op, &acc, &bv)?;
                }
                Ok(acc)
            }
            Expr::Logical(..) => {
                let mut spine = Vec::new();
                let mut cur = e;
                while let Expr::Logical(op, a, b) = cur {
                    spine.push((*op, &**b));
                    cur = a;
                }
                let mut acc = self.eval(cur, scope)?;
                for (op, b) in spine.into_iter().rev() {
                    let keep = match op {
                        "&&" => !acc.truthy(),
                        "||" => acc.truthy(),
                        _ => !acc.is_nullish(),
                    };
                    if !keep {
                        acc = self.eval(b, scope)?;
                    }
                }
                Ok(acc)
            }
            Expr::Assign(op, target, rhs) => {
                if *op == "=" {
                    let v = self.eval(rhs, scope)?;
                    self.name_anonymous(&v, target);
                    self.bind_pat(target, v.clone(), scope, None)?;
                    return Ok(v);
                }
                let texpr: Expr = match &**target {
                    Pat::Id(nm) => Expr::Ident(nm.clone()),
                    Pat::Expr(_) => {
                        // Evaluate the object and key once.
                        let Pat::Expr(me) = &**target else { unreachable!() };
                        let Expr::Member { obj, prop, .. } = &**me else { return Err(self.syntax_error("invalid assignment target")) };
                        let o = self.eval(obj, scope)?;
                        let k = self.prop_key(prop, scope)?;
                        let cur = self.get(&o, &k)?;
                        let v = match self.compound(op, cur, rhs, scope)? {
                            Some(v) => v,
                            None => return self.get(&o, &k),
                        };
                        self.set(&o, &k, v.clone())?;
                        return Ok(v);
                    }
                    _ => return Err(self.syntax_error("invalid assignment target")),
                };
                let cur = self.eval(&texpr, scope)?;
                match self.compound(op, cur.clone(), rhs, scope)? {
                    Some(v) => {
                        self.bind_pat(target, v.clone(), scope, None)?;
                        Ok(v)
                    }
                    None => Ok(cur),
                }
            }
            Expr::Cond(c, a, b) => {
                if self.eval(c, scope)?.truthy() {
                    self.eval(a, scope)
                } else {
                    self.eval(b, scope)
                }
            }
            Expr::Seq(v) => {
                let mut last = Value::Undefined;
                for e in v {
                    last = self.eval(e, scope)?;
                }
                Ok(last)
            }
            Expr::Spread(_) => Err(self.syntax_error("unexpected '...'")),
            Expr::Chain(inner) => match self.eval(inner, scope) {
                Err(Ctl::Short) => Ok(Value::Undefined),
                r => r,
            },
            Expr::Member { obj, prop, optional } => {
                if let Expr::Super = &**obj {
                    let k = self.prop_key(prop, scope)?;
                    let home_proto = self.super_base(scope)?;
                    let this = self.this_value(scope)?;
                    return match home_proto.and_then(|p| self.lookup(p, &k)) {
                        Some(Slot::Data { v, .. }) => Ok(v),
                        Some(Slot::Accessor { get: Some(g), .. }) => self.call(&Value::Obj(g), this, Vec::new()),
                        _ => Ok(Value::Undefined),
                    };
                }
                let o = self.eval(obj, scope)?;
                if *optional && o.is_nullish() {
                    return Err(Ctl::Short);
                }
                let k = self.prop_key(prop, scope)?;
                self.get(&o, &k)
            }
            Expr::Call { callee, args, optional } => self.eval_call(callee, args, *optional, scope),
            Expr::New(callee, args) => {
                let f = self.eval(callee, scope)?;
                let args = self.eval_args(args, scope)?;
                self.construct(&f, args, None)
            }
        }
    }

    /// The value for a compound assignment, or None when `&&=`, `||=`, `??=` keep the current one.
    fn compound(&mut self, op: &str, cur: Value, rhs: &Expr, scope: ObjId) -> Result<Option<Value>, Ctl> {
        match op {
            "&&=" => return if cur.truthy() { Ok(Some(self.eval(rhs, scope)?)) } else { Ok(None) },
            "||=" => return if cur.truthy() { Ok(None) } else { Ok(Some(self.eval(rhs, scope)?)) },
            "??=" => return if cur.is_nullish() { Ok(Some(self.eval(rhs, scope)?)) } else { Ok(None) },
            _ => {}
        }
        let r = self.eval(rhs, scope)?;
        let bop = &op[..op.len() - 1];
        Ok(Some(self.binary(bop, &cur, &r)?))
    }

    fn assign_to(&mut self, target: &Expr, v: Value, scope: ObjId) -> Result<(), Ctl> {
        match target {
            Expr::Ident(name) => self.assign_var(scope, name, v),
            Expr::Member { obj, prop, .. } => {
                let o = self.eval(obj, scope)?;
                let k = self.prop_key(prop, scope)?;
                self.set(&o, &k, v)
            }
            _ => Err(self.syntax_error("invalid assignment target")),
        }
    }

    fn super_base(&mut self, scope: ObjId) -> Result<Option<ObjId>, Ctl> {
        let Some(s) = self.func_ctx(scope) else { return Err(self.syntax_error("'super' outside a method")) };
        let home = self.scope(s).ctx.as_ref().unwrap().home;
        Ok(home.and_then(|h| self.obj(h).proto))
    }

    fn eval_call(&mut self, callee: &Expr, args: &[Expr], optional: bool, scope: ObjId) -> Res {
        // super(...) in a derived constructor.
        if let Expr::Super = callee {
            let argv = self.eval_args(args, scope)?;
            return self.super_call(argv, scope);
        }
        let (f, this) = match callee {
            Expr::Member { obj, prop, optional: mopt } => {
                if let Expr::Super = &**obj {
                    let k = self.prop_key(prop, scope)?;
                    let base = self.super_base(scope)?;
                    let this = self.this_value(scope)?;
                    let f = match base.and_then(|p| self.lookup(p, &k)) {
                        Some(Slot::Data { v, .. }) => v,
                        Some(Slot::Accessor { get: Some(g), .. }) => self.call(&Value::Obj(g), this.clone(), Vec::new())?,
                        _ => Value::Undefined,
                    };
                    (f, this)
                } else {
                    let o = self.eval(obj, scope)?;
                    if *mopt && o.is_nullish() {
                        return Err(Ctl::Short);
                    }
                    let k = self.prop_key(prop, scope)?;
                    let f = self.get(&o, &k)?;
                    if !self.is_callable(&f) && !(optional && f.is_nullish()) {
                        return Err(self.type_error(&format!("{} is not a function", describe_callee(callee))));
                    }
                    (f, o)
                }
            }
            Expr::Chain(inner) => {
                // `(a?.b)()`: evaluate the chain, then call with its object.
                match self.eval(inner, scope) {
                    Err(Ctl::Short) => (Value::Undefined, Value::Undefined),
                    r => (r?, Value::Undefined),
                }
            }
            _ => (self.eval(callee, scope)?, Value::Undefined),
        };
        if optional && f.is_nullish() {
            return Err(Ctl::Short);
        }
        let argv = self.eval_args(args, scope)?;
        if !self.is_callable(&f) {
            return Err(self.type_error(&format!("{} is not a function", describe_callee(callee))));
        }
        self.call(&f, this, argv)
    }

    fn unary(&mut self, op: &str, x: &Expr, scope: ObjId) -> Res {
        match op {
            "typeof" => {
                if let Expr::Ident(name) = x
                    && self.resolve(scope, name).is_none()
                    && !self.has_property(self.global, name)
                    && &**name != "arguments"
                {
                    return Ok(Value::str("undefined"));
                }
                let v = self.eval(x, scope)?;
                Ok(Value::str(self.type_of(&v)))
            }
            "delete" => match x {
                Expr::Member { obj, prop, .. } => {
                    let o = self.eval(obj, scope)?;
                    let k = self.prop_key(prop, scope)?;
                    match o {
                        Value::Obj(id) => Ok(Value::Bool(self.delete(id, &k))),
                        _ => Ok(Value::Bool(true)),
                    }
                }
                _ => Ok(Value::Bool(true)),
            },
            "void" => {
                self.eval(x, scope)?;
                Ok(Value::Undefined)
            }
            "await" => {
                let v = self.eval(x, scope)?;
                self.await_value(v)
            }
            _ => {
                let v = self.eval(x, scope)?;
                match op {
                    "!" => Ok(Value::Bool(!v.truthy())),
                    "-" => Ok(Value::Num(-self.to_number(&v)?)),
                    "+" => Ok(Value::Num(self.to_number(&v)?)),
                    "~" => Ok(Value::Num(!to_int32(self.to_number(&v)?) as f64)),
                    _ => Err(self.syntax_error("unknown operator")),
                }
            }
        }
    }

    /// `await`: settled promises give their result at once; pending ones run
    /// queued reactions first. A promise that stays pending cannot be waited for
    /// (the interpreter does not suspend functions).
    fn await_value(&mut self, v: Value) -> Res {
        let Value::Obj(id) = v else { return Ok(v) };
        if !matches!(self.obj(id).kind, Kind::Promise(_)) {
            return Ok(v);
        }
        for _ in 0..1000 {
            match &self.obj(id).kind {
                Kind::Promise(PromiseState::Fulfilled(x)) => return Ok(x.clone()),
                Kind::Promise(PromiseState::Rejected(x)) => return Err(Ctl::Throw(x.clone())),
                _ => {}
            }
            let Some((f, args)) = self.microtasks.pop_front() else { break };
            self.call(&f, Value::Undefined, args)?;
        }
        Err(self.type_error("await of a promise that is still pending is not supported"))
    }

    pub fn loose_eq(&mut self, a: &Value, b: &Value) -> Result<bool, Ctl> {
        Ok(match (a, b) {
            (Value::Undefined | Value::Null, Value::Undefined | Value::Null) => true,
            (Value::Undefined | Value::Null, _) | (_, Value::Undefined | Value::Null) => false,
            (Value::Num(_), Value::Str(_)) | (Value::Str(_), Value::Num(_)) => self.to_number(a)? == self.to_number(b)?,
            (Value::Bool(_), _) => {
                let x = Value::Num(self.to_number(a)?);
                self.loose_eq(&x, b)?
            }
            (_, Value::Bool(_)) => {
                let y = Value::Num(self.to_number(b)?);
                self.loose_eq(a, &y)?
            }
            (Value::Obj(_), Value::Num(_) | Value::Str(_)) => {
                let p = self.to_primitive(a, "default")?;
                self.loose_eq(&p, b)?
            }
            (Value::Num(_) | Value::Str(_), Value::Obj(_)) => {
                let p = self.to_primitive(b, "default")?;
                self.loose_eq(a, &p)?
            }
            _ => a.strict_eq(b),
        })
    }

    pub fn binary(&mut self, op: &str, a: &Value, b: &Value) -> Res {
        Ok(match op {
            "+" => {
                let pa = self.to_primitive(a, "default")?;
                let pb = self.to_primitive(b, "default")?;
                if matches!(pa, Value::Str(_)) || matches!(pb, Value::Str(_)) {
                    let sa = self.to_string(&pa)?;
                    let sb = self.to_string(&pb)?;
                    if sa.len() + sb.len() > MAX_STRING {
                        return Err(self.range_error("string too long"));
                    }
                    let mut s = String::with_capacity(sa.len() + sb.len());
                    s.push_str(&sa);
                    s.push_str(&sb);
                    Value::str(&s)
                } else {
                    Value::Num(self.to_number(&pa)? + self.to_number(&pb)?)
                }
            }
            "-" | "*" | "/" | "%" | "**" => {
                let x = self.to_number(a)?;
                let y = self.to_number(b)?;
                Value::Num(match op {
                    "-" => x - y,
                    "*" => x * y,
                    "/" => x / y,
                    "%" => {
                        if y == 0.0 || x.is_infinite() || x.is_nan() || y.is_nan() {
                            f64::NAN
                        } else if y.is_infinite() {
                            x
                        } else {
                            x % y
                        }
                    }
                    _ => crate::builtins::pow(x, y),
                })
            }
            "&" | "|" | "^" | "<<" | ">>" | ">>>" => {
                let x = self.to_number(a)?;
                let y = self.to_number(b)?;
                let (xi, s) = (to_int32(x), to_uint32(y) & 31);
                Value::Num(match op {
                    "&" => (xi & to_int32(y)) as f64,
                    "|" => (xi | to_int32(y)) as f64,
                    "^" => (xi ^ to_int32(y)) as f64,
                    "<<" => xi.wrapping_shl(s) as f64,
                    ">>" => (xi >> s) as f64,
                    _ => (to_uint32(x) >> s) as f64,
                })
            }
            "==" => Value::Bool(self.loose_eq(a, b)?),
            "!=" => Value::Bool(!self.loose_eq(a, b)?),
            "===" => Value::Bool(a.strict_eq(b)),
            "!==" => Value::Bool(!a.strict_eq(b)),
            "<" | ">" | "<=" | ">=" => {
                let pa = self.to_primitive(a, "number")?;
                let pb = self.to_primitive(b, "number")?;
                if let (Value::Str(x), Value::Str(y)) = (&pa, &pb) {
                    // Compared by UTF-16 code units.
                    let (x, y) = (utf16(x), utf16(y));
                    Value::Bool(match op {
                        "<" => x < y,
                        ">" => x > y,
                        "<=" => x <= y,
                        _ => x >= y,
                    })
                } else {
                    let x = self.to_number(&pa)?;
                    let y = self.to_number(&pb)?;
                    Value::Bool(match op {
                        "<" => x < y,
                        ">" => x > y,
                        "<=" => x <= y,
                        _ => x >= y,
                    })
                }
            }
            "instanceof" => {
                if !self.is_callable(b) {
                    return Err(self.type_error("right-hand side of 'instanceof' is not callable"));
                }
                let target = match &self.obj(b.as_obj().unwrap()).kind {
                    Kind::Bound(t, _, _) => t.clone(),
                    _ => b.clone(),
                };
                let proto = self.get(&target, "prototype")?;
                let Value::Obj(a) = a else { return Ok(Value::Bool(false)) };
                let Some(p) = proto.as_obj() else { return Ok(Value::Bool(false)) };
                let mut cur = self.obj(*a).proto;
                let mut guard = 0;
                while let Some(c) = cur {
                    if c == p {
                        return Ok(Value::Bool(true));
                    }
                    cur = self.obj(c).proto;
                    guard += 1;
                    if guard > 10_000 {
                        break;
                    }
                }
                Value::Bool(false)
            }
            "in" => {
                let Value::Obj(o) = b else { return Err(self.type_error("cannot use 'in' on a primitive")) };
                let k = self.key(a)?;
                Value::Bool(self.has_property(*o, &k))
            }
            _ => return Err(self.syntax_error(&format!("unknown operator {op}"))),
        })
    }

    // ---- calls --------------------------------------------------------------------

    pub fn call(&mut self, f: &Value, this: Value, args: Vec<Value>) -> Res {
        let Value::Obj(id) = f else { return Err(self.type_error("not a function")) };
        let id = *id;
        if self.depth >= MAX_CALL_DEPTH {
            return Err(self.range_error("maximum call stack size exceeded"));
        }
        self.depth += 1;
        let r = self.call_inner(id, this, args);
        self.depth -= 1;
        r
    }

    fn call_inner(&mut self, id: ObjId, this: Value, args: Vec<Value>) -> Res {
        match &self.obj(id).kind {
            Kind::Native(f, data) => {
                let (f, data) = (*f, data.clone());
                f(self, this, args, &NativeCall { data, is_new: false, callee: id })
            }
            Kind::Bound(target, bthis, bargs) => {
                let (t, bt) = (target.clone(), bthis.clone());
                let mut all = bargs.clone();
                all.extend(args);
                self.call(&t, bt, all)
            }
            Kind::Func(c) => {
                let c = c.clone();
                if c.class.is_some() {
                    return Err(self.type_error("class constructor cannot be invoked without 'new'"));
                }
                self.call_closure(id, &c, this, args, None)
            }
            _ => Err(self.type_error("not a function")),
        }
    }

    /// Run a closure's body. `class_obj`: the class being constructed (fields set after super()).
    fn call_closure(&mut self, id: ObjId, c: &Closure, this: Value, args: Vec<Value>, class_obj: Option<(ObjId, bool)>) -> Res {
        let f = c.func.clone();
        let scope = if f.arrow {
            self.new_scope(c.env, None)?
        } else {
            // Plain calls in sloppy code see the global object as `this`.
            let this = if this.is_nullish() && !f.strict && class_obj.is_none() { Value::Obj(self.global) } else { this };
            let derived = class_obj.is_some_and(|(_, d)| d);
            self.new_scope(
                c.env,
                Some(FuncCtx { this, this_init: !derived, func: id, args: Rc::new(args.clone()), home: c.home, class_obj: class_obj.map(|(c, _)| c) }),
            )?
        };
        // Parameters.
        for (i, (p, d)) in f.params.iter().enumerate() {
            let mut v = args.get(i).cloned().unwrap_or(Value::Undefined);
            if matches!(v, Value::Undefined)
                && let Some(d) = d
            {
                v = self.eval(d, scope)?;
            }
            self.bind_pat(p, v, scope, Some(DeclKind::Let))?;
        }
        if let Some(r) = &f.rest {
            let rest = args.get(f.params.len()..).map(|s| s.to_vec()).unwrap_or_default();
            let arr = self.new_array(rest)?;
            self.bind_pat(r, arr, scope, Some(DeclKind::Let))?;
        }
        match &f.body {
            Body::Expr(e) => self.eval(e, scope),
            Body::Block(body) => {
                self.hoist(body, scope, true)?;
                for s in body {
                    match self.exec(s, scope) {
                        Ok(_) => {}
                        Err(Ctl::Return(v)) => return Ok(v),
                        Err(e) => return Err(e),
                    }
                }
                Ok(Value::Undefined)
            }
        }
    }

    /// `new f(...args)`; `new_target` is the class the object is built for.
    pub fn construct(&mut self, f: &Value, args: Vec<Value>, new_target: Option<&Value>) -> Res {
        let Value::Obj(id) = f else { return Err(self.type_error("not a constructor")) };
        let id = *id;
        if self.depth >= MAX_CALL_DEPTH {
            return Err(self.range_error("maximum call stack size exceeded"));
        }
        let nt = new_target.cloned().unwrap_or_else(|| f.clone());
        let proto = match self.get(&nt, "prototype")? {
            Value::Obj(p) => p,
            _ => self.protos.object,
        };
        match &self.obj(id).kind {
            Kind::Func(c) if !c.func.arrow => {
                let c = c.clone();
                let obj = self.alloc(Kind::Ordinary, Some(proto))?;
                self.depth += 1;
                let r = self.construct_into(id, &c, Value::Obj(obj), args);
                self.depth -= 1;
                let r = r?;
                Ok(if matches!(r, Value::Obj(_)) { r } else { Value::Obj(obj) })
            }
            Kind::Native(nf, data) => {
                let (nf, data) = (*nf, data.clone());
                let obj = self.alloc(Kind::Ordinary, Some(proto))?;
                self.depth += 1;
                let r = nf(self, Value::Obj(obj), args, &NativeCall { data, is_new: true, callee: id });
                self.depth -= 1;
                let r = r?;
                Ok(if matches!(r, Value::Obj(_)) { r } else { Value::Obj(obj) })
            }
            Kind::Bound(t, _, ba) => {
                let t = t.clone();
                let mut all = ba.clone();
                all.extend(args);
                self.construct(&t, all, None)
            }
            _ => Err(self.type_error("not a constructor")),
        }
    }

    /// Run constructor `id` (a closure) on an existing object; its result.
    fn construct_into(&mut self, id: ObjId, c: &Closure, this: Value, args: Vec<Value>) -> Res {
        match &c.class {
            None => self.call_closure(id, c, this, args, None),
            Some(cls) => {
                let derived = c.parent.is_some();
                if !derived {
                    self.init_fields(id, cls, &this, c.env)?;
                }
                match &cls.ctor {
                    Some(_) => {
                        let r = self.call_closure(id, c, this.clone(), args, Some((id, derived)))?;
                        Ok(r)
                    }
                    None if derived => {
                        // Default derived constructor: super(...args).
                        let parent = c.parent.clone().unwrap();
                        self.super_construct(&parent, &this, args)?;
                        self.init_fields(id, cls, &this, c.env)?;
                        Ok(Value::Undefined)
                    }
                    None => Ok(Value::Undefined),
                }
            }
        }
    }

    /// Construct the parent part of `this` (a parent class, function or built-in).
    fn super_construct(&mut self, parent: &Value, this: &Value, args: Vec<Value>) -> Result<(), Ctl> {
        let Value::Obj(pid) = parent else { return Err(self.type_error("super constructor is not a constructor")) };
        match &self.obj(*pid).kind {
            Kind::Func(pc) => {
                let pc = pc.clone();
                self.construct_into(*pid, &pc, this.clone(), args)?;
                Ok(())
            }
            Kind::Native(nf, data) => {
                let (nf, data) = (*nf, data.clone());
                nf(self, this.clone(), args, &NativeCall { data, is_new: true, callee: *pid })?;
                Ok(())
            }
            _ => Err(self.type_error("super constructor is not a constructor")),
        }
    }

    fn super_call(&mut self, args: Vec<Value>, scope: ObjId) -> Res {
        let Some(fs) = self.func_ctx(scope) else { return Err(self.syntax_error("'super' call outside a constructor")) };
        let (this, class_obj, init) = {
            let c = self.scope(fs).ctx.as_ref().unwrap();
            (c.this.clone(), c.class_obj, c.this_init)
        };
        let Some(cid) = class_obj else { return Err(self.syntax_error("'super' call outside a constructor")) };
        if init {
            return Err(self.reference_error("super() called twice"));
        }
        let Kind::Func(cl) = &self.obj(cid).kind else { return Err(self.syntax_error("'super' call outside a constructor")) };
        let cl = cl.clone();
        let parent = cl.parent.clone().ok_or_else(|| Ctl::Halt(String::from("no parent")))?;
        self.super_construct(&parent, &this, args)?;
        if let Some(c) = self.scope_mut(fs).ctx.as_mut() {
            c.this_init = true;
        }
        if let Some(cls) = &cl.class {
            self.init_fields(cid, cls, &this, cl.env)?;
        }
        Ok(Value::Undefined)
    }

    fn init_fields(&mut self, class_id: ObjId, cls: &Class, this: &Value, env: ObjId) -> Result<(), Ctl> {
        let proto = self.get(&Value::Obj(class_id), "prototype")?.as_obj();
        for m in &cls.members {
            if m.is_static {
                continue;
            }
            if let MemberKind::Field(init) = &m.kind {
                // Field initialisers see `this` as the new object.
                let sc = self.new_scope(
                    env,
                    Some(FuncCtx { this: this.clone(), this_init: true, func: class_id, args: Rc::new(Vec::new()), home: proto, class_obj: None }),
                )?;
                let key = self.prop_key(&m.key, sc)?;
                let v = match init {
                    Some(e) => self.eval(e, sc)?,
                    None => Value::Undefined,
                };
                if let Value::Obj(o) = this {
                    self.put(*o, &key, v);
                }
            }
        }
        Ok(())
    }

    fn make_class(&mut self, c: &Rc<Class>, scope: ObjId) -> Res {
        let parent = match &c.extends {
            Some(e) => {
                let p = self.eval(e, scope)?;
                if !matches!(p, Value::Null) && !self.is_callable(&p) {
                    return Err(self.type_error("class extends a value that is not a constructor"));
                }
                Some(p)
            }
            None => None,
        };
        // The class name is visible inside the class.
        let cscope = self.new_scope(scope, None)?;
        let proto_parent = match &parent {
            Some(Value::Null) => None,
            Some(p) => self.get(p, "prototype")?.as_obj(),
            None => Some(self.protos.object),
        };
        let proto = self.alloc(Kind::Ordinary, proto_parent)?;
        let ctor_func = c.ctor.clone().unwrap_or_else(|| {
            Rc::new(Func { name: c.name.clone(), params: Vec::new(), rest: None, body: Body::Block(Vec::new()), arrow: false, is_async: false, strict: true })
        });
        let fproto = match &parent {
            Some(Value::Obj(p)) => *p,
            _ => self.protos.function,
        };
        let parent_ctor = match &parent {
            Some(Value::Null) | None => None,
            p => p.clone(),
        };
        let cid =
            self.alloc(Kind::Func(Closure { func: ctor_func, env: cscope, home: Some(proto), class: Some(c.clone()), parent: parent_ctor }), Some(fproto))?;
        let cname = c.name.clone().unwrap_or_else(|| n(""));
        self.obj_mut(cid).props.set(n("name"), Slot::Data { v: Value::Str(cname.clone()), enumerable: false, writable: false });
        self.obj_mut(cid).props.set(n("prototype"), Slot::Data { v: Value::Obj(proto), enumerable: false, writable: false });
        self.define(proto, "constructor", Value::Obj(cid));
        if let Some(name) = &c.name {
            self.declare(cscope, name, Value::Obj(cid), false, true);
        }
        for m in &c.members {
            let target = if m.is_static { cid } else { proto };
            let key = self.prop_key(&m.key, cscope)?;
            match &m.kind {
                MemberKind::Method(f) => {
                    let fv = self.make_closure(f.clone(), cscope, Some(target))?;
                    self.define(target, &key, fv);
                }
                MemberKind::Get(f) | MemberKind::Set(f) => {
                    let fv = self.make_closure(f.clone(), cscope, Some(target))?.as_obj();
                    let (mut g, mut s) = match self.obj(target).props.get(&key) {
                        Some(Slot::Accessor { get, set, .. }) => (*get, *set),
                        _ => (None, None),
                    };
                    if matches!(m.kind, MemberKind::Get(_)) {
                        g = fv;
                    } else {
                        s = fv;
                    }
                    self.obj_mut(target).props.set(key, Slot::Accessor { get: g, set: s, enumerable: false });
                }
                MemberKind::Field(init) if m.is_static => {
                    let sc = self.new_scope(
                        cscope,
                        Some(FuncCtx { this: Value::Obj(cid), this_init: true, func: cid, args: Rc::new(Vec::new()), home: Some(cid), class_obj: None }),
                    )?;
                    let v = match init {
                        Some(e) => self.eval(e, sc)?,
                        None => Value::Undefined,
                    };
                    self.put(cid, &key, v);
                }
                MemberKind::Field(_) => {}
            }
        }
        Ok(Value::Obj(cid))
    }
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

fn describe_callee(e: &Expr) -> String {
    match e {
        Expr::Ident(n) => n.to_string(),
        Expr::Member { obj, prop: Key::Name(p), .. } => format!("{}.{p}", describe_callee(obj)),
        Expr::This => String::from("this"),
        _ => String::from("expression"),
    }
}

/// Names a pattern binds.
pub fn pat_names(p: &Pat, out: &mut Vec<Name>) {
    match p {
        Pat::Id(n) => out.push(n.clone()),
        Pat::Arr(items, rest) => {
            for (p, _) in items.iter().flatten() {
                pat_names(p, out);
            }
            if let Some(r) = rest {
                pat_names(r, out);
            }
        }
        Pat::Obj(props, rest) => {
            for (_, p, _) in props {
                pat_names(p, out);
            }
            if let Some(r) = rest {
                pat_names(r, out);
            }
        }
        Pat::Expr(_) => {}
    }
}

/// `var` names declared anywhere in a function body (not in nested functions).
fn collect_vars(body: &[Stmt], out: &mut Vec<Name>) {
    for s in body {
        collect_vars_stmt(s, out);
    }
}

fn collect_vars_stmt(s: &Stmt, out: &mut Vec<Name>) {
    match s {
        Stmt::Decl(DeclKind::Var, list) => list.iter().for_each(|(p, _)| pat_names(p, out)),
        Stmt::If(_, a, b) => {
            collect_vars_stmt(a, out);
            if let Some(b) = b {
                collect_vars_stmt(b, out);
            }
        }
        Stmt::Block(b) => collect_vars(b, out),
        Stmt::For { init, body, .. } => {
            if let Some(ForInit::Decl(DeclKind::Var, list)) = init {
                list.iter().for_each(|(p, _)| pat_names(p, out));
            }
            collect_vars_stmt(body, out);
        }
        Stmt::ForIn { decl, pat, body, .. } => {
            if *decl == Some(DeclKind::Var) {
                pat_names(pat, out);
            }
            collect_vars_stmt(body, out);
        }
        Stmt::While(_, b) | Stmt::DoWhile(b, _) | Stmt::Labeled(_, b) => collect_vars_stmt(b, out),
        Stmt::Try { block, handler, finalizer, .. } => {
            collect_vars(block, out);
            if let Some(h) = handler {
                collect_vars(h, out);
            }
            if let Some(f) = finalizer {
                collect_vars(f, out);
            }
        }
        Stmt::Switch(_, cases) => cases.iter().for_each(|(_, b)| collect_vars(b, out)),
        _ => {}
    }
}
