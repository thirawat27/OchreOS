//! ACPI Machine Language (AML): loading the namespace from the DSDT and SSDTs,
//! and a bounded interpreter for the methods an operating system calls
//! (`_S5`, `_PTS`, `_STA`, `_BIF`/`_BST`, `_LID`, `_EVT`, ...).
//!
//! Written from the ACPI specification ("ACPI Machine Language
//! Specification" chapter). Hardware access goes through [`Host`]; nothing
//! here touches memory or ports itself, so the crate is tested on the host.
//!
//! Tables come from firmware and may be wrong or hostile, so every byte read
//! is bounds-checked and every evaluation has limits: a step budget (a loop
//! that never ends returns [`Error::Limit`]), a nesting depth (deep recursion
//! returns [`Error::Limit`] instead of overflowing the stack), and sizes of
//! buffers, strings and packages. No input makes it panic.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// A value computed by AML.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Value {
    #[default]
    Uninit,
    Integer(u64),
    String(String),
    Buffer(Vec<u8>),
    Package(Vec<Value>),
    /// A reference (`RefOf`, `Index`, or a named object used as one).
    Ref(Box<Loc>),
}

/// Where a reference points.
#[derive(Debug, Clone, PartialEq)]
pub enum Loc {
    /// A named object (absolute path).
    Named(String),
    Local(u8),
    Arg(u8),
    /// An element of a package or byte of a buffer held at a location.
    Elem(Box<Loc>, usize),
}

impl Value {
    /// The integer, or `Error::Type`.
    pub fn as_integer(&self) -> Result<u64, Error> {
        match self {
            Value::Integer(v) => Ok(*v),
            _ => Err(Error::Type),
        }
    }
    /// The elements, or `Error::Type`.
    pub fn as_package(&self) -> Result<&[Value], Error> {
        match self {
            Value::Package(p) => Ok(p),
            _ => Err(Error::Type),
        }
    }
}

/// Why loading or evaluating failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The table ended inside an object.
    Truncated,
    /// An opcode this interpreter does not know (one byte, or 0x5Bxx).
    BadOpcode(u16),
    /// A name that does not exist.
    NotFound(String),
    /// A value of the wrong kind.
    Type,
    /// A step, depth or size limit was reached.
    Limit,
    /// Division by zero.
    DivideByZero,
    /// The AML executed `Fatal`.
    Fatal,
    /// A feature this interpreter does not support.
    Unsupported(&'static str),
}

/// Hardware access and events for the interpreter. Widths are in bytes
/// (1, 2, 4 or 8).
pub trait Host {
    fn read_io(&mut self, port: u16, width: u8) -> u64;
    fn write_io(&mut self, port: u16, width: u8, value: u64);
    fn read_mem(&mut self, addr: u64, width: u8) -> u64;
    fn write_mem(&mut self, addr: u64, width: u8, value: u64);
    /// PCI configuration space of `seg:bus:dev.func`.
    fn read_pci(&mut self, _seg: u16, _bus: u8, _dev: u8, _func: u8, _off: u16, _width: u8) -> u64 {
        u64::MAX
    }
    #[allow(clippy::too_many_arguments)] // a PCI address and an access
    fn write_pci(&mut self, _seg: u16, _bus: u8, _dev: u8, _func: u8, _off: u16, _width: u8, _value: u64) {}
    /// Embedded controller register (one byte).
    fn read_ec(&mut self, _addr: u8) -> u8 {
        0
    }
    fn write_ec(&mut self, _addr: u8, _value: u8) {}
    fn sleep_ms(&mut self, _ms: u64) {}
    /// `Notify(object, value)` (e.g. a power button press: 0x80).
    fn notify(&mut self, _path: &str, _value: u64) {}
    /// A value stored to `Debug`.
    fn debug(&mut self, _v: &Value) {}
    /// Monotonic time in 100 ns units (the `Timer` opcode).
    fn timer_100ns(&mut self) -> u64 {
        0
    }
}

/// Steps one top-level load or evaluation may take.
const STEP_BUDGET: u64 = 2_000_000;
/// Nesting of terms and method calls.
const MAX_DEPTH: u32 = 96;
const MAX_METHOD_DEPTH: u32 = 16;
/// Largest buffer, string or package an evaluation may build.
const MAX_BUFFER: usize = 64 * 1024;
const MAX_ELEMENTS: usize = 4096;

#[derive(Debug, Clone)]
enum FieldKind {
    Region(String),
    Index { index: String, data: String },
    Bank { region: String, bank: String, value: u64 },
}

#[derive(Debug, Clone)]
struct FieldUnit {
    kind: FieldKind,
    bit_off: u64,
    bit_len: u64,
    /// Access type (low 4 bits of the field flags).
    access: u8,
    /// Update rule: 0 preserve, 1 write as ones, 2 write as zeros.
    update: u8,
}

#[derive(Debug, Clone)]
enum Object {
    /// Scope, thermal zone, processor or power resource: a container.
    Scope,
    Device,
    Name(Value),
    Method {
        args: u8,
        table: usize,
        start: usize,
        end: usize,
    },
    Builtin(Builtin),
    Region {
        space: u8,
        offset: u64,
        len: u64,
    },
    Field(FieldUnit),
    BufferField {
        source: Loc,
        bit_off: u64,
        bit_len: u64,
    },
    Mutex,
    Event,
    Alias(String),
}

#[derive(Debug, Clone, Copy)]
enum Builtin {
    /// `\_OSI(string)`: which interfaces the OS claims.
    Osi,
}

/// What `Aml::load_table` found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoadStats {
    /// Named objects created.
    pub objects: usize,
    /// Scopes skipped because of an error inside them.
    pub errors: usize,
}

/// An ACPI namespace and its tables.
pub struct Aml {
    ns: BTreeMap<String, Object>,
    tables: Vec<Arc<[u8]>>,
    steps: u64,
    depth: u32,
    method_depth: u32,
}

impl Default for Aml {
    fn default() -> Self {
        Self::new()
    }
}

// ---- names ---------------------------------------------------------------------------

/// A parsed NameString.
#[derive(Debug, Clone)]
struct NameStr {
    root: bool,
    up: usize,
    segs: Vec<[u8; 4]>,
}

impl NameStr {
    fn is_null(&self) -> bool {
        !self.root && self.up == 0 && self.segs.is_empty()
    }
}

fn seg_str(s: &[u8; 4]) -> &str {
    core::str::from_utf8(s).unwrap_or("????")
}

fn join(scope: &str, seg: &str) -> String {
    if scope == "\\" { format!("\\{}", seg) } else { format!("{}.{}", scope, seg) }
}

fn parent(path: &str) -> Option<String> {
    if path == "\\" {
        return None;
    }
    Some(match path.rfind('.') {
        Some(i) => String::from(&path[..i]),
        None => String::from("\\"),
    })
}

/// Normalise a user-given path: `\_SB.PCI0` -> `\_SB_.PCI0` (segments padded
/// with `_` to four characters). Relative paths are taken from the root.
pub fn normalize(path: &str) -> String {
    let p = path.trim_start_matches('\\');
    if p.is_empty() {
        return String::from("\\");
    }
    let mut out = String::from("\\");
    for (i, seg) in p.split('.').enumerate() {
        if i > 0 {
            out.push('.');
        }
        let mut s = String::from(seg);
        while s.len() < 4 {
            s.push('_');
        }
        out.push_str(&s);
    }
    out
}

/// The 7-character form of a compressed EISA id (`_HID` integers, e.g. `PNP0C0A`).
pub fn eisa_id(v: u64) -> String {
    let b = (v as u32).to_le_bytes();
    let c1 = ((b[0] >> 2) & 0x1f) + 0x40;
    let c2 = (((b[0] & 3) << 3) | (b[1] >> 5)) + 0x40;
    let c3 = (b[1] & 0x1f) + 0x40;
    format!("{}{}{}{:02X}{:02X}", c1 as char, c2 as char, c3 as char, b[2], b[3])
}

// ---- byte cursor ---------------------------------------------------------------------

struct Cur {
    t: Arc<[u8]>,
    table: usize,
    pos: usize,
    end: usize,
}

impl Cur {
    fn byte(&mut self) -> Result<u8, Error> {
        if self.pos >= self.end {
            return Err(Error::Truncated);
        }
        let b = *self.t.get(self.pos).ok_or(Error::Truncated)?;
        self.pos += 1;
        Ok(b)
    }
    fn peek(&self) -> Result<u8, Error> {
        if self.pos >= self.end {
            return Err(Error::Truncated);
        }
        self.t.get(self.pos).copied().ok_or(Error::Truncated)
    }
    fn peek2(&self) -> Option<u8> {
        if self.pos + 1 >= self.end { None } else { self.t.get(self.pos + 1).copied() }
    }
    fn le(&mut self, n: usize) -> Result<u64, Error> {
        let mut v = 0u64;
        for i in 0..n {
            v |= (self.byte()? as u64) << (8 * i);
        }
        Ok(v)
    }
    /// PkgLength: returns the absolute end of the package.
    fn pkg_end(&mut self) -> Result<usize, Error> {
        let start = self.pos;
        let lead = self.byte()?;
        let extra = (lead >> 6) as usize;
        let len = if extra == 0 {
            (lead & 0x3f) as usize
        } else {
            let mut l = (lead & 0x0f) as usize;
            for i in 0..extra {
                l |= (self.byte()? as usize) << (4 + 8 * i);
            }
            l
        };
        let end = start.checked_add(len).ok_or(Error::Truncated)?;
        if end > self.end || end < self.pos {
            return Err(Error::Truncated);
        }
        Ok(end)
    }
    fn name_seg(&mut self) -> Result<[u8; 4], Error> {
        let mut s = [0u8; 4];
        for (i, x) in s.iter_mut().enumerate() {
            let c = self.byte()?;
            let ok = c.is_ascii_uppercase() || c == b'_' || (i > 0 && c.is_ascii_digit());
            if !ok {
                return Err(Error::BadOpcode(c as u16));
            }
            *x = c;
        }
        Ok(s)
    }
    fn name_string(&mut self) -> Result<NameStr, Error> {
        let mut n = NameStr { root: false, up: 0, segs: Vec::new() };
        match self.peek()? {
            b'\\' => {
                self.pos += 1;
                n.root = true;
            }
            b'^' => {
                while self.peek()? == b'^' {
                    self.pos += 1;
                    n.up += 1;
                }
            }
            _ => {}
        }
        match self.peek()? {
            0x00 => self.pos += 1,
            0x2e => {
                self.pos += 1;
                n.segs.push(self.name_seg()?);
                n.segs.push(self.name_seg()?);
            }
            0x2f => {
                self.pos += 1;
                let count = self.byte()?;
                for _ in 0..count {
                    n.segs.push(self.name_seg()?);
                }
            }
            _ => n.segs.push(self.name_seg()?),
        }
        Ok(n)
    }
    fn is_name_start(&self) -> bool {
        matches!(self.peek(), Ok(c) if c == b'\\' || c == b'^' || c == 0x2e || c == 0x2f || c == b'_' || c.is_ascii_uppercase())
    }
}

// ---- execution state -----------------------------------------------------------------

struct Frame {
    scope: String,
    locals: [Value; 8],
    args: [Value; 7],
    /// Names a method body created (removed when it returns).
    created: Vec<String>,
}

impl Frame {
    fn new(scope: &str) -> Frame {
        Frame { scope: String::from(scope), locals: Default::default(), args: Default::default(), created: Vec::new() }
    }
}

enum Flow {
    Normal,
    Return(Value),
    Break,
    Continue,
}

/// Whether terms run while loading a table (definitions are recorded, not
/// re-created) or inside a method.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Load,
    Method,
}

impl Aml {
    pub fn new() -> Aml {
        let mut ns = BTreeMap::new();
        ns.insert(String::from("\\"), Object::Scope);
        for s in ["_GPE", "_PR_", "_SB_", "_SI_", "_TZ_"] {
            ns.insert(join("\\", s), Object::Scope);
        }
        ns.insert(String::from("\\_OSI"), Object::Builtin(Builtin::Osi));
        ns.insert(String::from("\\_OS_"), Object::Name(Value::String(String::from("Microsoft Windows NT"))));
        ns.insert(String::from("\\_REV"), Object::Name(Value::Integer(2)));
        Aml { ns, tables: Vec::new(), steps: 0, depth: 0, method_depth: 0 }
    }

    /// Number of named objects.
    pub fn len(&self) -> usize {
        self.ns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ns.is_empty()
    }

    /// Whether `path` (e.g. `\_SB.PCI0`) names an object.
    pub fn exists(&self, path: &str) -> bool {
        self.ns.contains_key(&normalize(path))
    }

    /// Load the AML of a DSDT or SSDT (the bytes after the 36-byte table
    /// header). Objects are added to the namespace; a scope with an error
    /// inside is skipped from that point and counted in `errors`.
    pub fn load_table(&mut self, aml: &[u8], host: &mut dyn Host) -> LoadStats {
        let before = self.ns.len();
        let t: Arc<[u8]> = Arc::from(aml);
        self.tables.push(t.clone());
        let mut c = Cur { t, table: self.tables.len() - 1, pos: 0, end: aml.len() };
        self.steps = STEP_BUDGET;
        self.depth = 0;
        let mut errors = 0;
        let mut f = Frame::new("\\");
        self.term_list(&mut c, &mut f, Mode::Load, host, &mut errors);
        LoadStats { objects: self.ns.len().saturating_sub(before), errors }
    }

    /// Evaluate `path`: run a method with `args`, or read a named value.
    pub fn evaluate(&mut self, path: &str, args: &[Value], host: &mut dyn Host) -> Result<Value, Error> {
        let p = self.follow(&normalize(path))?;
        self.steps = STEP_BUDGET;
        self.depth = 0;
        self.method_depth = 0;
        match self.ns.get(&p).cloned() {
            Some(Object::Method { .. }) | Some(Object::Builtin(_)) => self.call(&p, args.to_vec(), host),
            Some(_) => self.read_named(&p, host),
            None => Err(Error::NotFound(p)),
        }
    }

    /// Paths of devices whose `_HID` (or `_CID`) is `hid` (e.g. `PNP0C0A`).
    pub fn devices_with_hid(&mut self, hid: &str, host: &mut dyn Host) -> Vec<String> {
        let devices: Vec<String> = self.ns.iter().filter(|(_, o)| matches!(o, Object::Device)).map(|(k, _)| k.clone()).collect();
        let mut out = Vec::new();
        for d in devices {
            let matches = |v: &Value| match v {
                Value::Integer(i) => eisa_id(*i) == hid,
                Value::String(s) => s == hid,
                Value::Package(p) => p.iter().any(|x| matches!(x, Value::Integer(i) if eisa_id(*i) == hid) || matches!(x, Value::String(s) if s == hid)),
                _ => false,
            };
            let hit = ["_HID", "_CID"].iter().any(|n| {
                let p = join(&d, n);
                self.ns.contains_key(&p) && self.evaluate(&p, &[], host).is_ok_and(|v| matches(&v))
            });
            if hit {
                out.push(d);
            }
        }
        out
    }

    /// `_STA` of a device: present, enabled, ... (0x0F when it has none).
    pub fn status(&mut self, device: &str, host: &mut dyn Host) -> u64 {
        let p = join(&normalize(device), "_STA");
        if !self.ns.contains_key(&p) {
            return 0x0f;
        }
        self.evaluate(&p, &[], host).and_then(|v| v.as_integer()).unwrap_or(0)
    }

    // ---- helpers ---------------------------------------------------------------------

    fn step(&mut self) -> Result<(), Error> {
        if self.steps == 0 {
            return Err(Error::Limit);
        }
        self.steps -= 1;
        Ok(())
    }

    /// Follow aliases.
    fn follow(&self, path: &str) -> Result<String, Error> {
        let mut p = String::from(path);
        for _ in 0..8 {
            match self.ns.get(&p) {
                Some(Object::Alias(t)) => p = t.clone(),
                _ => return Ok(p),
            }
        }
        Err(Error::Limit)
    }

    /// The absolute path a definition creates.
    fn def_path(&self, scope: &str, n: &NameStr) -> Result<String, Error> {
        let mut base = if n.root { String::from("\\") } else { String::from(scope) };
        for _ in 0..n.up {
            base = parent(&base).ok_or(Error::NotFound(String::from("^")))?;
        }
        let mut p = base;
        for s in &n.segs {
            p = join(&p, seg_str(s));
        }
        Ok(p)
    }

    /// Resolve a reference: a single name searches the scope and its parents.
    fn lookup(&self, scope: &str, n: &NameStr) -> Result<String, Error> {
        if !n.root && n.up == 0 && n.segs.len() == 1 {
            let mut s = Some(String::from(scope));
            while let Some(sc) = s {
                let p = join(&sc, seg_str(&n.segs[0]));
                if self.ns.contains_key(&p) {
                    return self.follow(&p);
                }
                s = parent(&sc);
            }
            return Err(Error::NotFound(String::from(seg_str(&n.segs[0]))));
        }
        let p = self.def_path(scope, n)?;
        if self.ns.contains_key(&p) { self.follow(&p) } else { Err(Error::NotFound(p)) }
    }

    fn define(&mut self, path: String, obj: Object, mode: Mode, f: &mut Frame) {
        if mode == Mode::Method && !self.ns.contains_key(&path) {
            f.created.push(path.clone());
        }
        // A scope may be opened again (Scope() of a device): keep what it is.
        if matches!(obj, Object::Scope) && self.ns.contains_key(&path) {
            return;
        }
        self.ns.insert(path, obj);
    }

    // ---- term lists ------------------------------------------------------------------

    /// Run terms until `c.end`. In load mode an error skips the rest of the
    /// current list (the enclosing package bounds it) and is counted.
    fn term_list(&mut self, c: &mut Cur, f: &mut Frame, mode: Mode, host: &mut dyn Host, errors: &mut usize) {
        while c.pos < c.end {
            match self.term(c, f, mode, host) {
                Ok(Flow::Normal) => {}
                Ok(_) => break,
                Err(_) => {
                    *errors += 1;
                    break;
                }
            }
        }
    }

    /// Run a term list inside a method; control flow passes up.
    fn block(&mut self, c: &mut Cur, f: &mut Frame, mode: Mode, host: &mut dyn Host) -> Result<Flow, Error> {
        while c.pos < c.end {
            match self.term(c, f, mode, host)? {
                Flow::Normal => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal)
    }

    /// Body of a scope-like object: run with `scope`, bounded by `end`.
    fn scope_body(&mut self, c: &mut Cur, end: usize, scope: String, f: &mut Frame, mode: Mode, host: &mut dyn Host) -> Result<(), Error> {
        let saved_end = c.end;
        let saved_scope = core::mem::replace(&mut f.scope, scope);
        c.end = end;
        let r = if mode == Mode::Load {
            let mut errors = 0;
            self.term_list(c, f, mode, host, &mut errors);
            if errors > 0 { Err(Error::Truncated) } else { Ok(()) }
        } else {
            self.block(c, f, mode, host).map(|_| ())
        };
        c.pos = end;
        c.end = saved_end;
        f.scope = saved_scope;
        r
    }

    fn term(&mut self, c: &mut Cur, f: &mut Frame, mode: Mode, host: &mut dyn Host) -> Result<Flow, Error> {
        self.step()?;
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            return Err(Error::Limit);
        }
        let r = self.term_inner(c, f, mode, host);
        self.depth -= 1;
        r
    }

    fn term_inner(&mut self, c: &mut Cur, f: &mut Frame, mode: Mode, host: &mut dyn Host) -> Result<Flow, Error> {
        let op = c.peek()?;
        match op {
            0x10 => {
                // ScopeOp
                c.pos += 1;
                let end = c.pkg_end()?;
                let n = c.name_string()?;
                let p = self.def_path(&f.scope, &n)?;
                if !self.ns.contains_key(&p) {
                    self.define(p.clone(), Object::Scope, mode, f);
                }
                self.scope_body(c, end, p, f, mode, host)?;
                Ok(Flow::Normal)
            }
            0x14 => {
                // MethodOp
                c.pos += 1;
                let end = c.pkg_end()?;
                let n = c.name_string()?;
                let flags = c.byte()?;
                let p = self.def_path(&f.scope, &n)?;
                self.define(p, Object::Method { args: flags & 7, table: c.table, start: c.pos, end }, mode, f);
                c.pos = end;
                Ok(Flow::Normal)
            }
            0x08 => {
                // NameOp
                c.pos += 1;
                let n = c.name_string()?;
                let p = self.def_path(&f.scope, &n)?;
                let v = self.arg(c, f, host)?;
                self.define(p, Object::Name(v), mode, f);
                Ok(Flow::Normal)
            }
            0x06 => {
                // AliasOp
                c.pos += 1;
                let src = c.name_string()?;
                let alias = c.name_string()?;
                let target = self.def_path(&f.scope, &src)?;
                let p = self.def_path(&f.scope, &alias)?;
                self.define(p, Object::Alias(target), mode, f);
                Ok(Flow::Normal)
            }
            0x15 => {
                // ExternalOp: NameString ObjectType ArgumentCount
                c.pos += 1;
                c.name_string()?;
                c.byte()?;
                c.byte()?;
                Ok(Flow::Normal)
            }
            0x5b => self.ext_term(c, f, mode, host),
            0xa0 => {
                // IfOp [ElseOp]
                c.pos += 1;
                let end = c.pkg_end()?;
                let cond = self.integer(c, f, host)? != 0;
                let saved_end = c.end;
                let flow = if cond {
                    c.end = end;
                    let r = self.block(c, f, mode, host);
                    c.end = saved_end;
                    r?
                } else {
                    Flow::Normal
                };
                c.pos = end;
                if c.pos < c.end && c.peek()? == 0xa1 {
                    c.pos += 1;
                    let else_end = c.pkg_end()?;
                    let flow2 = if !cond {
                        c.end = else_end;
                        let r = self.block(c, f, mode, host);
                        c.end = saved_end;
                        r?
                    } else {
                        Flow::Normal
                    };
                    c.pos = else_end;
                    if !cond {
                        return Ok(flow2);
                    }
                }
                Ok(flow)
            }
            0xa1 => {
                // A stray ElseOp: skip it.
                c.pos += 1;
                let end = c.pkg_end()?;
                c.pos = end;
                Ok(Flow::Normal)
            }
            0xa2 => {
                // WhileOp
                c.pos += 1;
                let end = c.pkg_end()?;
                let cond_at = c.pos;
                let saved_end = c.end;
                loop {
                    self.step()?;
                    c.pos = cond_at;
                    c.end = end;
                    let cond = self.integer(c, f, host);
                    let cond = match cond {
                        Ok(v) => v != 0,
                        Err(e) => {
                            c.end = saved_end;
                            return Err(e);
                        }
                    };
                    if !cond {
                        break;
                    }
                    let r = self.block(c, f, mode, host);
                    match r {
                        Ok(Flow::Break) => break,
                        Ok(Flow::Return(v)) => {
                            c.end = saved_end;
                            c.pos = end;
                            return Ok(Flow::Return(v));
                        }
                        Ok(_) => {}
                        Err(e) => {
                            c.end = saved_end;
                            return Err(e);
                        }
                    }
                }
                c.end = saved_end;
                c.pos = end;
                Ok(Flow::Normal)
            }
            0xa4 => {
                // ReturnOp
                c.pos += 1;
                let v = self.arg(c, f, host)?;
                Ok(Flow::Return(self.deref_value(v, f, host)?))
            }
            0xa5 => {
                c.pos += 1;
                Ok(Flow::Break)
            }
            0x9f => {
                c.pos += 1;
                Ok(Flow::Continue)
            }
            0xa3 | 0xcc => {
                // Noop, Breakpoint
                c.pos += 1;
                Ok(Flow::Normal)
            }
            0x86 => {
                // NotifyOp: SuperName Value
                c.pos += 1;
                let target = self.super_name(c, f, host)?;
                let v = self.integer(c, f, host)?;
                let path = match target {
                    Loc::Named(p) => p,
                    _ => return Err(Error::Type),
                };
                host.notify(&path, v);
                Ok(Flow::Normal)
            }
            0x8a | 0x8b | 0x8c | 0x8d | 0x8f => {
                // CreateDWord/Word/Byte/Bit/QWordField: SourceBuff Index NameString
                c.pos += 1;
                let source = self.super_name(c, f, host)?;
                let idx = self.integer(c, f, host)?;
                let n = c.name_string()?;
                let (bit_off, bit_len) = match op {
                    0x8a => (idx.saturating_mul(8), 32),
                    0x8b => (idx.saturating_mul(8), 16),
                    0x8c => (idx.saturating_mul(8), 8),
                    0x8d => (idx, 1),
                    _ => (idx.saturating_mul(8), 64),
                };
                let p = self.def_path(&f.scope, &n)?;
                self.define(p, Object::BufferField { source, bit_off, bit_len }, mode, f);
                Ok(Flow::Normal)
            }
            _ => {
                // Anything else is an expression used as a statement.
                self.arg(c, f, host)?;
                Ok(Flow::Normal)
            }
        }
    }

    fn ext_term(&mut self, c: &mut Cur, f: &mut Frame, mode: Mode, host: &mut dyn Host) -> Result<Flow, Error> {
        let op = c.peek2().ok_or(Error::Truncated)?;
        match op {
            0x82..=0x85 => {
                // Device, ThermalZone, Processor, PowerResource
                c.pos += 2;
                let end = c.pkg_end()?;
                let n = c.name_string()?;
                match op {
                    0x83 => {
                        c.byte()?; // ProcID
                        c.le(4)?; // PblkAddr
                        c.byte()?; // PblkLen
                    }
                    0x84 => {
                        c.byte()?; // SystemLevel
                        c.le(2)?; // ResourceOrder
                    }
                    _ => {}
                }
                let p = self.def_path(&f.scope, &n)?;
                self.define(p.clone(), if op == 0x82 { Object::Device } else { Object::Scope }, mode, f);
                self.scope_body(c, end, p, f, mode, host)?;
                Ok(Flow::Normal)
            }
            0x80 => {
                // OpRegion: NameString RegionSpace RegionOffset RegionLen
                c.pos += 2;
                let n = c.name_string()?;
                let space = c.byte()?;
                let offset = self.integer(c, f, host)?;
                let len = self.integer(c, f, host)?;
                let p = self.def_path(&f.scope, &n)?;
                self.define(p, Object::Region { space, offset, len }, mode, f);
                Ok(Flow::Normal)
            }
            0x81 | 0x86 | 0x87 => {
                // Field, IndexField, BankField
                c.pos += 2;
                let end = c.pkg_end()?;
                let first = c.name_string()?;
                let kind = match op {
                    0x81 => FieldKind::Region(self.lookup(&f.scope, &first)?),
                    0x86 => {
                        let data = c.name_string()?;
                        FieldKind::Index { index: self.lookup(&f.scope, &first)?, data: self.lookup(&f.scope, &data)? }
                    }
                    _ => {
                        let bank = c.name_string()?;
                        let value = self.integer(c, f, host)?;
                        FieldKind::Bank { region: self.lookup(&f.scope, &first)?, bank: self.lookup(&f.scope, &bank)?, value }
                    }
                };
                let flags = c.byte()?;
                self.field_list(c, end, kind, flags, f, mode)?;
                c.pos = end;
                Ok(Flow::Normal)
            }
            0x01 => {
                // Mutex: NameString SyncFlags
                c.pos += 2;
                let n = c.name_string()?;
                c.byte()?;
                let p = self.def_path(&f.scope, &n)?;
                self.define(p, Object::Mutex, mode, f);
                Ok(Flow::Normal)
            }
            0x02 => {
                c.pos += 2;
                let n = c.name_string()?;
                let p = self.def_path(&f.scope, &n)?;
                self.define(p, Object::Event, mode, f);
                Ok(Flow::Normal)
            }
            0x13 => {
                // CreateField: SourceBuff BitIndex NumBits NameString
                c.pos += 2;
                let source = self.super_name(c, f, host)?;
                let bit_off = self.integer(c, f, host)?;
                let bit_len = self.integer(c, f, host)?;
                let n = c.name_string()?;
                if bit_len == 0 || bit_len > (MAX_BUFFER as u64) * 8 {
                    return Err(Error::Limit);
                }
                let p = self.def_path(&f.scope, &n)?;
                self.define(p, Object::BufferField { source, bit_off, bit_len }, mode, f);
                Ok(Flow::Normal)
            }
            0x21 | 0x22 => {
                // Stall (microseconds), Sleep (milliseconds)
                c.pos += 2;
                let v = self.integer(c, f, host)?;
                if op == 0x22 {
                    host.sleep_ms(v.min(10_000));
                }
                Ok(Flow::Normal)
            }
            0x24 | 0x26 | 0x27 => {
                // Signal, Reset, Release: SuperName
                c.pos += 2;
                self.super_name(c, f, host)?;
                Ok(Flow::Normal)
            }
            0x32 => {
                // Fatal: type code arg
                c.pos += 2;
                c.byte()?;
                c.le(4)?;
                self.integer(c, f, host)?;
                Err(Error::Fatal)
            }
            _ => {
                self.arg(c, f, host)?;
                Ok(Flow::Normal)
            }
        }
    }

    fn field_list(&mut self, c: &mut Cur, end: usize, kind: FieldKind, flags: u8, f: &mut Frame, mode: Mode) -> Result<(), Error> {
        let saved_end = c.end;
        c.end = end;
        let mut access = flags & 0x0f;
        let update = (flags >> 5) & 3;
        let mut bit = 0u64;
        let r = (|| -> Result<(), Error> {
            while c.pos < end {
                match c.peek()? {
                    0x00 => {
                        // ReservedField: skip bits
                        c.pos += 1;
                        bit += self.field_len(c)?;
                    }
                    0x01 => {
                        // AccessField: AccessType AccessAttrib
                        c.pos += 1;
                        access = c.byte()? & 0x0f;
                        c.byte()?;
                    }
                    0x03 => {
                        // ExtendedAccessField: AccessType AccessAttrib AccessLength
                        c.pos += 1;
                        access = c.byte()? & 0x0f;
                        c.byte()?;
                        c.byte()?;
                    }
                    0x02 => return Err(Error::Unsupported("ConnectField")),
                    _ => {
                        let seg = c.name_seg()?;
                        let len = self.field_len(c)?;
                        let p = join(&f.scope, seg_str(&seg));
                        self.define(p, Object::Field(FieldUnit { kind: kind.clone(), bit_off: bit, bit_len: len, access, update }), mode, f);
                        bit = bit.checked_add(len).ok_or(Error::Limit)?;
                    }
                }
            }
            Ok(())
        })();
        c.end = saved_end;
        r
    }

    /// A field element's length: a PkgLength-encoded bit count.
    fn field_len(&mut self, c: &mut Cur) -> Result<u64, Error> {
        let lead = c.byte()?;
        let extra = (lead >> 6) as usize;
        if extra == 0 {
            return Ok((lead & 0x3f) as u64);
        }
        let mut l = (lead & 0x0f) as u64;
        for i in 0..extra {
            l |= (c.byte()? as u64) << (4 + 8 * i);
        }
        Ok(l)
    }

    // ---- expressions -----------------------------------------------------------------

    fn integer(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host) -> Result<u64, Error> {
        let v = self.arg(c, f, host)?;
        self.to_integer(v, f, host)
    }

    #[allow(clippy::wrong_self_convention)] // converts a value, using self for references
    fn to_integer(&mut self, v: Value, f: &mut Frame, host: &mut dyn Host) -> Result<u64, Error> {
        match v {
            Value::Integer(i) => Ok(i),
            Value::Buffer(b) => Ok(b.iter().take(8).enumerate().fold(0u64, |a, (i, &x)| a | (x as u64) << (8 * i))),
            Value::String(s) => {
                let t = s.trim();
                let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
                let hex: String = t.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
                Ok(if hex.is_empty() { 0 } else { u64::from_str_radix(&hex[..hex.len().min(16)], 16).unwrap_or(0) })
            }
            Value::Ref(loc) => {
                let v = self.read_loc(&loc, f, host)?;
                if matches!(v, Value::Ref(_)) {
                    return Err(Error::Type);
                }
                self.to_integer(v, f, host)
            }
            Value::Uninit => Err(Error::Type),
            Value::Package(_) => Err(Error::Type),
        }
    }

    fn to_buffer(v: &Value) -> Result<Vec<u8>, Error> {
        match v {
            Value::Integer(i) => Ok(i.to_le_bytes().to_vec()),
            Value::Buffer(b) => Ok(b.clone()),
            Value::String(s) => {
                let mut b = s.as_bytes().to_vec();
                b.push(0);
                Ok(b)
            }
            _ => Err(Error::Type),
        }
    }

    fn to_text(v: &Value) -> Result<String, Error> {
        match v {
            Value::String(s) => Ok(s.clone()),
            Value::Integer(i) => Ok(format!("{:016X}", i)),
            Value::Buffer(b) => Ok(b.iter().map(|x| format!("{:02X}", x)).collect::<Vec<_>>().join(" ")),
            _ => Err(Error::Type),
        }
    }

    /// A value with references read (for `Return` and `Store` of a reference).
    fn deref_value(&mut self, v: Value, f: &mut Frame, host: &mut dyn Host) -> Result<Value, Error> {
        match v {
            Value::Ref(loc) if matches!(*loc, Loc::Elem(..)) => self.read_loc(&loc, f, host),
            other => Ok(other),
        }
    }

    fn check_size(n: usize) -> Result<(), Error> {
        if n > MAX_BUFFER { Err(Error::Limit) } else { Ok(()) }
    }

    /// Evaluate one TermArg.
    fn arg(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host) -> Result<Value, Error> {
        self.step()?;
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            return Err(Error::Limit);
        }
        let r = self.arg_inner(c, f, host);
        self.depth -= 1;
        r
    }

    fn arg_inner(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host) -> Result<Value, Error> {
        if c.is_name_start() {
            return self.name_value(c, f, host);
        }
        let op = c.byte()?;
        let int = |v: u64| Ok(Value::Integer(v));
        match op {
            0x00 => int(0),
            0x01 => int(1),
            0xff => int(u64::MAX),
            0x0a => int(c.le(1)?),
            0x0b => int(c.le(2)?),
            0x0c => int(c.le(4)?),
            0x0e => int(c.le(8)?),
            0x0d => {
                let mut s = Vec::new();
                loop {
                    let b = c.byte()?;
                    if b == 0 {
                        break;
                    }
                    s.push(b);
                    Self::check_size(s.len())?;
                }
                Ok(Value::String(String::from_utf8_lossy(&s).into_owned()))
            }
            0x11 => {
                // BufferOp: PkgLength BufferSize ByteList
                let end = c.pkg_end()?;
                let saved = c.end;
                c.end = end;
                let size = self.integer(c, f, host);
                c.end = saved;
                let size = size? as usize;
                Self::check_size(size)?;
                let init = &c.t[c.pos.min(end)..end];
                let mut b = alloc::vec![0u8; size.max(init.len())];
                b[..init.len()].copy_from_slice(init);
                c.pos = end;
                Ok(Value::Buffer(b))
            }
            0x12 | 0x13 => {
                // Package / VarPackage
                let end = c.pkg_end()?;
                let saved = c.end;
                c.end = end;
                let r = (|| -> Result<Value, Error> {
                    let n = if op == 0x12 { c.byte()? as usize } else { self.integer(c, f, host)? as usize };
                    if n > MAX_ELEMENTS {
                        return Err(Error::Limit);
                    }
                    let mut v = Vec::with_capacity(n);
                    while c.pos < end && v.len() < n {
                        if c.is_name_start() {
                            // Names in a package are references, kept as paths.
                            let ns = c.name_string()?;
                            let p = self.lookup(&f.scope, &ns).unwrap_or_else(|_| self.def_path(&f.scope, &ns).unwrap_or_default());
                            v.push(Value::String(p));
                        } else {
                            let x = self.arg(c, f, host)?;
                            v.push(x);
                        }
                    }
                    v.resize(n, Value::Uninit);
                    Ok(Value::Package(v))
                })();
                c.end = saved;
                c.pos = end;
                r
            }
            0x60..=0x67 => Ok(f.locals[(op - 0x60) as usize].clone()),
            0x68..=0x6e => Ok(f.args[(op - 0x68) as usize].clone()),
            0x70 => {
                // Store: TermArg SuperName
                let v = self.arg(c, f, host)?;
                let v = self.deref_value(v, f, host)?;
                let target = self.target(c, f, host)?;
                if let Some(t) = target {
                    self.store(&t, v.clone(), f, host)?;
                }
                Ok(v)
            }
            0x71 => {
                // RefOf
                let l = self.super_name(c, f, host)?;
                Ok(Value::Ref(Box::new(l)))
            }
            0x72 | 0x74 | 0x77 | 0x79 | 0x7a | 0x7b | 0x7c | 0x7d | 0x7e | 0x7f | 0x85 => {
                let a = self.integer(c, f, host)?;
                let b = self.integer(c, f, host)?;
                let r = match op {
                    0x72 => a.wrapping_add(b),
                    0x74 => a.wrapping_sub(b),
                    0x77 => a.wrapping_mul(b),
                    0x79 => {
                        if b >= 64 {
                            0
                        } else {
                            a << b
                        }
                    }
                    0x7a => {
                        if b >= 64 {
                            0
                        } else {
                            a >> b
                        }
                    }
                    0x7b => a & b,
                    0x7c => !(a & b),
                    0x7d => a | b,
                    0x7e => !(a | b),
                    0x7f => a ^ b,
                    _ => {
                        if b == 0 {
                            return Err(Error::DivideByZero);
                        }
                        a % b
                    }
                };
                self.store_target(c, f, host, Value::Integer(r))
            }
            0x78 => {
                // Divide: Dividend Divisor Remainder Quotient
                let a = self.integer(c, f, host)?;
                let b = self.integer(c, f, host)?;
                if b == 0 {
                    return Err(Error::DivideByZero);
                }
                let rem = self.target(c, f, host)?;
                if let Some(t) = rem {
                    self.store(&t, Value::Integer(a % b), f, host)?;
                }
                self.store_target(c, f, host, Value::Integer(a / b))
            }
            0x75 | 0x76 => {
                // Increment / Decrement: SuperName
                let l = self.super_name(c, f, host)?;
                let v = self.read_loc(&l, f, host)?;
                let i = self.to_integer(v, f, host)?;
                let n = if op == 0x75 { i.wrapping_add(1) } else { i.wrapping_sub(1) };
                self.store(&l, Value::Integer(n), f, host)?;
                Ok(Value::Integer(n))
            }
            0x80 => {
                let a = self.integer(c, f, host)?;
                self.store_target(c, f, host, Value::Integer(!a))
            }
            0x81 | 0x82 => {
                // FindSetLeftBit / FindSetRightBit (1-based, 0 if none)
                let a = self.integer(c, f, host)?;
                let r = if a == 0 {
                    0
                } else if op == 0x81 {
                    64 - a.leading_zeros() as u64
                } else {
                    a.trailing_zeros() as u64 + 1
                };
                self.store_target(c, f, host, Value::Integer(r))
            }
            0x73 => {
                // Concatenate
                let a = self.arg(c, f, host)?;
                let b = self.arg(c, f, host)?;
                let a = self.deref_value(a, f, host)?;
                let b = self.deref_value(b, f, host)?;
                let r = match &a {
                    Value::String(s) => {
                        let mut s = s.clone();
                        s.push_str(&Self::to_text(&b)?);
                        Self::check_size(s.len())?;
                        Value::String(s)
                    }
                    Value::Buffer(x) => {
                        let mut x = x.clone();
                        x.extend_from_slice(&Self::to_buffer(&b)?);
                        Self::check_size(x.len())?;
                        Value::Buffer(x)
                    }
                    Value::Integer(i) => {
                        let mut x = i.to_le_bytes().to_vec();
                        let bi = self.to_integer(b, f, host)?;
                        x.extend_from_slice(&bi.to_le_bytes());
                        Value::Buffer(x)
                    }
                    _ => return Err(Error::Type),
                };
                self.store_target(c, f, host, r)
            }
            0x83 => {
                // DerefOf
                let v = self.arg(c, f, host)?;
                match v {
                    Value::Ref(l) => self.read_loc(&l, f, host),
                    Value::String(p) => {
                        let p = normalize(&p);
                        self.read_named(&p, host)
                    }
                    other => Ok(other),
                }
            }
            0x87 => {
                // SizeOf
                let l = self.super_name(c, f, host)?;
                let v = self.read_loc(&l, f, host)?;
                let v = self.deref_value(v, f, host)?;
                let n = match v {
                    Value::Buffer(b) => b.len(),
                    Value::String(s) => s.len(),
                    Value::Package(p) => p.len(),
                    _ => return Err(Error::Type),
                };
                Ok(Value::Integer(n as u64))
            }
            0x88 => {
                // Index: BuffPkgStrObj IndexValue Target. A named object,
                // local or argument is referred to (so stores reach it).
                let src = self.operand_or_loc(c, f, host)?;
                let i = self.integer(c, f, host)? as usize;
                let r = match src {
                    Value::Ref(l) => Value::Ref(Box::new(Loc::Elem(l, i))),
                    Value::Package(p) => p.get(i).cloned().ok_or(Error::Limit)?,
                    Value::Buffer(b) => Value::Integer(*b.get(i).ok_or(Error::Limit)? as u64),
                    Value::String(s) => Value::Integer(*s.as_bytes().get(i).ok_or(Error::Limit)? as u64),
                    _ => return Err(Error::Type),
                };
                self.store_target(c, f, host, r)
            }
            0x8e => {
                // ObjectType
                let l = self.super_name(c, f, host)?;
                let t = match &l {
                    Loc::Named(p) => match self.ns.get(p) {
                        Some(Object::Name(v)) => value_type(v),
                        Some(Object::Field(_)) => 5,
                        Some(Object::Device) => 6,
                        Some(Object::Event) => 7,
                        Some(Object::Method { .. }) | Some(Object::Builtin(_)) => 8,
                        Some(Object::Mutex) => 9,
                        Some(Object::Region { .. }) => 10,
                        Some(Object::BufferField { .. }) => 14,
                        _ => 0,
                    },
                    other => {
                        let v = self.read_loc(other, f, host)?;
                        value_type(&v)
                    }
                };
                Ok(Value::Integer(t))
            }
            0x90 | 0x91 => {
                let a = self.integer(c, f, host)? != 0;
                let b = self.integer(c, f, host)? != 0;
                Ok(bool_val(if op == 0x90 { a && b } else { a || b }))
            }
            0x92 => {
                // LNot, or LNotEqual / LLessEqual / LGreaterEqual
                match c.peek()? {
                    0x93..=0x95 => {
                        let cmp = c.byte()?;
                        let r = self.compare(c, f, host)?;
                        Ok(bool_val(match cmp {
                            0x93 => r != core::cmp::Ordering::Equal,
                            0x94 => r != core::cmp::Ordering::Greater,
                            _ => r != core::cmp::Ordering::Less,
                        }))
                    }
                    _ => {
                        let a = self.integer(c, f, host)?;
                        Ok(bool_val(a == 0))
                    }
                }
            }
            0x93..=0x95 => {
                let r = self.compare(c, f, host)?;
                Ok(bool_val(match op {
                    0x93 => r == core::cmp::Ordering::Equal,
                    0x94 => r == core::cmp::Ordering::Greater,
                    _ => r == core::cmp::Ordering::Less,
                }))
            }
            0x96 => {
                let v = self.arg(c, f, host)?;
                let v = self.deref_value(v, f, host)?;
                let b = Self::to_buffer(&v)?;
                self.store_target(c, f, host, Value::Buffer(b))
            }
            0x97 | 0x98 => {
                // ToDecimalString / ToHexString
                let v = self.arg(c, f, host)?;
                let v = self.deref_value(v, f, host)?;
                let s = match (&v, op) {
                    (Value::Integer(i), 0x97) => format!("{}", i),
                    (Value::Integer(i), _) => format!("0x{:X}", i),
                    (Value::Buffer(b), 0x97) => b.iter().map(|x| format!("{}", x)).collect::<Vec<_>>().join(","),
                    (Value::Buffer(b), _) => b.iter().map(|x| format!("0x{:02X}", x)).collect::<Vec<_>>().join(","),
                    (Value::String(s), _) => s.clone(),
                    _ => return Err(Error::Type),
                };
                self.store_target(c, f, host, Value::String(s))
            }
            0x99 => {
                let i = self.integer(c, f, host)?;
                self.store_target(c, f, host, Value::Integer(i))
            }
            0x9c => {
                // ToString: Buffer Length Target
                let v = self.arg(c, f, host)?;
                let n = self.integer(c, f, host)?;
                let b = Self::to_buffer(&v)?;
                let take = b.iter().take_while(|&&x| x != 0).take(n as usize).copied().collect::<Vec<u8>>();
                self.store_target(c, f, host, Value::String(String::from_utf8_lossy(&take).into_owned()))
            }
            0x9d => {
                // CopyObject: TermArg SimpleName
                let v = self.arg(c, f, host)?;
                let t = self.super_name(c, f, host)?;
                self.store(&t, v.clone(), f, host)?;
                Ok(v)
            }
            0x9e => {
                // Mid: Source Index Length Target
                let v = self.arg(c, f, host)?;
                let v = self.deref_value(v, f, host)?;
                let i = self.integer(c, f, host)? as usize;
                let n = self.integer(c, f, host)? as usize;
                let r = match v {
                    Value::Buffer(b) => Value::Buffer(b.iter().skip(i).take(n).copied().collect()),
                    Value::String(s) => Value::String(s.chars().skip(i).take(n).collect()),
                    _ => return Err(Error::Type),
                };
                self.store_target(c, f, host, r)
            }
            0x89 => Err(Error::Unsupported("Match")),
            0x5b => self.ext_arg(c, f, host),
            other => Err(Error::BadOpcode(other as u16)),
        }
    }

    fn ext_arg(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host) -> Result<Value, Error> {
        let op = c.byte()?;
        match op {
            0x12 => {
                // CondRefOf: SuperName Target
                let n = match c.peek()? {
                    0x60..=0x6e => {
                        let l = self.super_name(c, f, host)?;
                        Some(l)
                    }
                    _ => {
                        let ns = c.name_string()?;
                        self.lookup(&f.scope, &ns).ok().map(Loc::Named)
                    }
                };
                let t = self.target(c, f, host)?;
                match n {
                    Some(l) => {
                        if let Some(t) = t {
                            self.store(&t, Value::Ref(Box::new(l)), f, host)?;
                        }
                        Ok(Value::Integer(u64::MAX))
                    }
                    None => Ok(Value::Integer(0)),
                }
            }
            0x23 => {
                // Acquire: SuperName Timeout(word); success
                self.super_name(c, f, host)?;
                c.le(2)?;
                Ok(Value::Integer(0))
            }
            0x25 => {
                // Wait: SuperName Timeout; "signalled"
                self.super_name(c, f, host)?;
                self.integer(c, f, host)?;
                Ok(Value::Integer(0))
            }
            0x28 | 0x29 => {
                // FromBCD / ToBCD
                let v = self.integer(c, f, host)?;
                let r = if op == 0x28 {
                    let mut r = 0u64;
                    let mut m = 1u64;
                    let mut x = v;
                    while x != 0 {
                        r = r.wrapping_add((x & 0xf) * m);
                        m = m.wrapping_mul(10);
                        x >>= 4;
                    }
                    r
                } else {
                    let mut r = 0u64;
                    let mut sh = 0;
                    let mut x = v;
                    while x != 0 && sh < 64 {
                        r |= (x % 10) << sh;
                        x /= 10;
                        sh += 4;
                    }
                    r
                };
                self.store_target(c, f, host, Value::Integer(r))
            }
            0x30 => Ok(Value::Integer(2)),
            0x31 => Ok(Value::Uninit), // Debug object read
            0x33 => Ok(Value::Integer(host.timer_100ns())),
            other => Err(Error::BadOpcode(0x5b00 | other as u16)),
        }
    }

    fn compare(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host) -> Result<core::cmp::Ordering, Error> {
        let a = self.arg(c, f, host)?;
        let a = self.deref_value(a, f, host)?;
        let b = self.arg(c, f, host)?;
        let b = self.deref_value(b, f, host)?;
        Ok(match &a {
            Value::String(s) => s.as_bytes().cmp(Self::to_text(&b)?.as_bytes()),
            Value::Buffer(x) => x.as_slice().cmp(Self::to_buffer(&b)?.as_slice()),
            _ => {
                let x = self.to_integer(a, f, host)?;
                let y = self.to_integer(b, f, host)?;
                x.cmp(&y)
            }
        })
    }

    /// Store `v` in the optional target that follows, and return it.
    fn store_target(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host, v: Value) -> Result<Value, Error> {
        if let Some(t) = self.target(c, f, host)? {
            self.store(&t, v.clone(), f, host)?;
        }
        Ok(v)
    }

    /// Target: a SuperName, or NullName (`None`).
    fn target(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host) -> Result<Option<Loc>, Error> {
        if c.peek()? == 0x00 {
            c.pos += 1;
            return Ok(None);
        }
        if c.peek()? == 0x5b && c.peek2() == Some(0x31) {
            // Debug: what is stored is shown to the host.
            c.pos += 2;
            return Ok(Some(Loc::Named(String::from("\\.DEBUG"))));
        }
        self.super_name(c, f, host).map(Some)
    }

    /// SuperName: a name, local, argument, or a reference expression.
    fn super_name(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host) -> Result<Loc, Error> {
        match c.peek()? {
            0x60..=0x67 => {
                let o = c.byte()?;
                Ok(Loc::Local(o - 0x60))
            }
            0x68..=0x6e => {
                let o = c.byte()?;
                Ok(Loc::Arg(o - 0x68))
            }
            0x5b if c.peek2() == Some(0x31) => {
                c.pos += 2;
                Ok(Loc::Named(String::from("\\.DEBUG")))
            }
            0x88 | 0x83 | 0x71 => {
                let v = self.arg(c, f, host)?;
                match v {
                    Value::Ref(l) => Ok(*l),
                    Value::String(p) => Ok(Loc::Named(normalize(&p))),
                    _ => Err(Error::Type),
                }
            }
            _ => {
                let n = c.name_string()?;
                if n.is_null() {
                    return Err(Error::Type);
                }
                Ok(Loc::Named(self.lookup(&f.scope, &n)?))
            }
        }
    }

    /// An operand that is a location when it names data (a name that is not
    /// a method, a local, an argument), else its value.
    fn operand_or_loc(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host) -> Result<Value, Error> {
        match c.peek()? {
            0x60..=0x6e => {
                let l = self.super_name(c, f, host)?;
                Ok(Value::Ref(Box::new(l)))
            }
            _ if c.is_name_start() => {
                let save = c.pos;
                let n = c.name_string()?;
                let p = if n.is_null() { None } else { self.lookup(&f.scope, &n).ok() };
                match p.as_ref().and_then(|p| self.ns.get(p)) {
                    Some(Object::Name(_)) | Some(Object::Field(_)) | Some(Object::BufferField { .. }) => {
                        Ok(Value::Ref(Box::new(Loc::Named(p.unwrap_or_default()))))
                    }
                    _ => {
                        c.pos = save;
                        self.arg(c, f, host)
                    }
                }
            }
            _ => self.arg(c, f, host),
        }
    }

    /// A NameString as a value: call a method, read a name or field.
    fn name_value(&mut self, c: &mut Cur, f: &mut Frame, host: &mut dyn Host) -> Result<Value, Error> {
        let n = c.name_string()?;
        if n.is_null() {
            return Ok(Value::Uninit);
        }
        let p = self.lookup(&f.scope, &n)?;
        match self.ns.get(&p).cloned() {
            Some(Object::Method { args, .. }) => {
                let mut a = Vec::with_capacity(args as usize);
                for _ in 0..args {
                    let v = self.arg(c, f, host)?;
                    a.push(self.deref_value(v, f, host)?);
                }
                self.call(&p, a, host)
            }
            Some(Object::Builtin(Builtin::Osi)) => {
                let v = self.arg(c, f, host)?;
                self.call(&p, alloc::vec![v], host)
            }
            Some(Object::Device) | Some(Object::Scope) | Some(Object::Mutex) | Some(Object::Event) | Some(Object::Region { .. }) => {
                Ok(Value::Ref(Box::new(Loc::Named(p))))
            }
            Some(_) => self.read_named(&p, host),
            None => Err(Error::NotFound(p)),
        }
    }

    /// Run a method (or built-in) with `args`.
    fn call(&mut self, path: &str, args: Vec<Value>, host: &mut dyn Host) -> Result<Value, Error> {
        match self.ns.get(path).cloned() {
            Some(Object::Builtin(Builtin::Osi)) => {
                let s = match args.first() {
                    Some(Value::String(s)) => s.clone(),
                    _ => String::new(),
                };
                let supported = s.starts_with("Windows ")
                    || matches!(
                        s.as_str(),
                        "Module Device"
                            | "Processor Device"
                            | "3.0 Thermal Model"
                            | "3.0 _SCP Extensions"
                            | "Processor Aggregator Device"
                            | "Extended Address Space Descriptor"
                    );
                Ok(bool_val(supported))
            }
            Some(Object::Method { args: n, table, start, end }) => {
                if args.len() != n as usize {
                    return Err(Error::Type);
                }
                if self.method_depth >= MAX_METHOD_DEPTH {
                    return Err(Error::Limit);
                }
                let t = self.tables.get(table).cloned().ok_or(Error::Truncated)?;
                if end > t.len() || start > end {
                    return Err(Error::Truncated);
                }
                let mut c = Cur { t, table, pos: start, end };
                let mut f = Frame::new(path);
                for (i, a) in args.into_iter().enumerate().take(7) {
                    f.args[i] = a;
                }
                self.method_depth += 1;
                let r = self.block(&mut c, &mut f, Mode::Method, host);
                self.method_depth -= 1;
                for p in f.created.drain(..) {
                    self.ns.remove(&p);
                }
                match r? {
                    Flow::Return(v) => Ok(v),
                    _ => Ok(Value::Integer(0)),
                }
            }
            Some(_) => self.read_named(path, host),
            None => Err(Error::NotFound(String::from(path))),
        }
    }

    // ---- reading and writing ---------------------------------------------------------

    fn read_named(&mut self, path: &str, host: &mut dyn Host) -> Result<Value, Error> {
        match self.ns.get(path).cloned() {
            Some(Object::Name(v)) => Ok(v),
            Some(Object::Field(u)) => self.read_field(&u, path, host),
            Some(Object::BufferField { source, bit_off, bit_len }) => {
                let mut f = Frame::new("\\");
                let src = self.read_loc(&source, &mut f, host)?;
                let b = Self::to_buffer(&src)?;
                let bits = extract_bits(&b, bit_off, bit_len)?;
                Ok(bits_value(bits, bit_len))
            }
            Some(Object::Method { .. }) | Some(Object::Builtin(_)) => self.call(path, Vec::new(), host),
            Some(_) => Ok(Value::Ref(Box::new(Loc::Named(String::from(path))))),
            None => Err(Error::NotFound(String::from(path))),
        }
    }

    fn read_loc(&mut self, l: &Loc, f: &mut Frame, host: &mut dyn Host) -> Result<Value, Error> {
        match l {
            Loc::Local(i) => Ok(f.locals.get(*i as usize).cloned().ok_or(Error::Type)?),
            Loc::Arg(i) => Ok(f.args.get(*i as usize).cloned().ok_or(Error::Type)?),
            Loc::Named(p) => self.read_named(p, host),
            Loc::Elem(base, i) => {
                let v = self.read_loc(base, f, host)?;
                let v = match v {
                    Value::Ref(inner) => self.read_loc(&inner, f, host)?,
                    other => other,
                };
                match v {
                    Value::Package(p) => p.get(*i).cloned().ok_or(Error::Limit),
                    Value::Buffer(b) => b.get(*i).map(|&x| Value::Integer(x as u64)).ok_or(Error::Limit),
                    Value::String(s) => s.as_bytes().get(*i).map(|&x| Value::Integer(x as u64)).ok_or(Error::Limit),
                    _ => Err(Error::Type),
                }
            }
        }
    }

    fn store(&mut self, l: &Loc, v: Value, f: &mut Frame, host: &mut dyn Host) -> Result<(), Error> {
        match l {
            Loc::Local(i) => {
                *f.locals.get_mut(*i as usize).ok_or(Error::Type)? = v;
                Ok(())
            }
            Loc::Arg(i) => {
                // An argument holding a reference stores through it.
                if let Some(Value::Ref(r)) = f.args.get(*i as usize).cloned() {
                    return self.store(&r, v, f, host);
                }
                *f.args.get_mut(*i as usize).ok_or(Error::Type)? = v;
                Ok(())
            }
            Loc::Named(p) if p == "\\.DEBUG" => {
                host.debug(&v);
                Ok(())
            }
            Loc::Named(p) => match self.ns.get(p).cloned() {
                Some(Object::Name(old)) => {
                    // Integers stay integers (implicit conversion).
                    let nv = match old {
                        Value::Integer(_) if !matches!(v, Value::Integer(_) | Value::Ref(_)) => Value::Integer(self.to_integer(v, f, host)?),
                        _ => v,
                    };
                    self.ns.insert(p.clone(), Object::Name(nv));
                    Ok(())
                }
                Some(Object::Field(u)) => self.write_field(&u, p, &v, f, host),
                Some(Object::BufferField { source, bit_off, bit_len }) => {
                    let src = self.read_loc(&source, f, host)?;
                    let mut b = Self::to_buffer(&src)?;
                    let data = Self::to_buffer(&match v {
                        Value::Ref(_) => Value::Integer(self.to_integer(v, f, host)?),
                        other => other,
                    })?;
                    insert_bits(&mut b, bit_off, bit_len, &data)?;
                    self.store(&source, Value::Buffer(b), f, host)
                }
                Some(_) => Err(Error::Type),
                None => Err(Error::NotFound(p.clone())),
            },
            Loc::Elem(base, i) => {
                let cur = self.read_loc(base, f, host)?;
                let (holder, cur) = match cur {
                    Value::Ref(inner) => {
                        let v = self.read_loc(&inner, f, host)?;
                        (*inner, v)
                    }
                    other => ((**base).clone(), other),
                };
                let nv = match cur {
                    Value::Package(mut p) => {
                        *p.get_mut(*i).ok_or(Error::Limit)? = v;
                        Value::Package(p)
                    }
                    Value::Buffer(mut b) => {
                        let x = self.to_integer(v, f, host)?;
                        *b.get_mut(*i).ok_or(Error::Limit)? = x as u8;
                        Value::Buffer(b)
                    }
                    _ => return Err(Error::Type),
                };
                self.store(&holder, nv, f, host)
            }
        }
    }

    // ---- fields ----------------------------------------------------------------------

    fn access_width(access: u8) -> u8 {
        match access {
            2 => 2,
            3 => 4,
            4 => 8,
            _ => 1,
        }
    }

    fn read_field(&mut self, u: &FieldUnit, path: &str, host: &mut dyn Host) -> Result<Value, Error> {
        if u.bit_len == 0 || u.bit_len > (MAX_BUFFER as u64) * 8 {
            return Err(Error::Limit);
        }
        let w = Self::access_width(u.access) as u64;
        let first = u.bit_off / (w * 8);
        let last = (u.bit_off + u.bit_len - 1) / (w * 8);
        let mut raw = Vec::new();
        for unit in first..=last {
            self.step()?;
            let v = self.unit_read(u, path, unit * w, w as u8, host)?;
            raw.extend_from_slice(&v.to_le_bytes()[..w as usize]);
        }
        let bits = extract_bits(&raw, u.bit_off - first * w * 8, u.bit_len)?;
        Ok(bits_value(bits, u.bit_len))
    }

    fn write_field(&mut self, u: &FieldUnit, path: &str, v: &Value, f: &mut Frame, host: &mut dyn Host) -> Result<(), Error> {
        if u.bit_len == 0 || u.bit_len > (MAX_BUFFER as u64) * 8 {
            return Err(Error::Limit);
        }
        let data = match v {
            Value::Ref(_) | Value::Uninit => self.to_integer(v.clone(), f, host)?.to_le_bytes().to_vec(),
            other => Self::to_buffer(other)?,
        };
        let w = Self::access_width(u.access) as u64;
        let ubits = w * 8;
        let first = u.bit_off / ubits;
        let last = (u.bit_off + u.bit_len - 1) / ubits;
        for unit in first..=last {
            self.step()?;
            let unit_start = unit * ubits;
            // Bits of this unit that belong to the field.
            let lo = u.bit_off.max(unit_start) - unit_start;
            let hi = (u.bit_off + u.bit_len).min(unit_start + ubits) - unit_start;
            let n = hi - lo;
            let mask = if n >= 64 { u64::MAX } else { ((1u64 << n) - 1) << lo };
            let field_bit = unit_start + lo - u.bit_off;
            let bits = extract_bits(&data, field_bit, n).unwrap_or_default();
            let val = bits.iter().take(8).enumerate().fold(0u64, |a, (i, &x)| a | (x as u64) << (8 * i));
            let whole = if ubits >= 64 { u64::MAX } else { (1u64 << ubits) - 1 };
            let base = if mask == whole {
                0
            } else {
                match u.update {
                    1 => whole,
                    2 => 0,
                    _ => self.unit_read(u, path, unit * w, w as u8, host)?,
                }
            };
            let out = (base & !mask) | ((val << lo) & mask);
            self.unit_write(u, path, unit * w, w as u8, out, host)?;
        }
        Ok(())
    }

    fn region_of(&self, region: &str) -> Result<(u8, u64, u64), Error> {
        match self.ns.get(region) {
            Some(Object::Region { space, offset, len }) => Ok((*space, *offset, *len)),
            _ => Err(Error::Type),
        }
    }

    /// Read one access unit at byte offset `off` of the field's region.
    fn unit_read(&mut self, u: &FieldUnit, path: &str, off: u64, w: u8, host: &mut dyn Host) -> Result<u64, Error> {
        match &u.kind {
            FieldKind::Region(r) => self.region_read(r, off, w, host),
            FieldKind::Bank { region, bank, value } => {
                self.write_named_int(bank, *value, host)?;
                self.region_read(region, off, w, host)
            }
            FieldKind::Index { index, data } => {
                self.write_named_int(index, off, host)?;
                let _ = path;
                let v = self.read_named(data, host)?;
                let mut fr = Frame::new("\\");
                self.to_integer(v, &mut fr, host)
            }
        }
    }

    fn unit_write(&mut self, u: &FieldUnit, path: &str, off: u64, w: u8, v: u64, host: &mut dyn Host) -> Result<(), Error> {
        match &u.kind {
            FieldKind::Region(r) => self.region_write(r, off, w, v, host),
            FieldKind::Bank { region, bank, value } => {
                self.write_named_int(bank, *value, host)?;
                self.region_write(region, off, w, v, host)
            }
            FieldKind::Index { index, data } => {
                self.write_named_int(index, off, host)?;
                let _ = path;
                self.write_named_int(data, v, host)
            }
        }
    }

    fn write_named_int(&mut self, path: &str, v: u64, host: &mut dyn Host) -> Result<(), Error> {
        let mut f = Frame::new("\\");
        self.store(&Loc::Named(String::from(path)), Value::Integer(v), &mut f, host)
    }

    fn region_read(&mut self, region: &str, off: u64, w: u8, host: &mut dyn Host) -> Result<u64, Error> {
        let (space, base, len) = self.region_of(region)?;
        if off.checked_add(w as u64).is_none_or(|e| e > len) {
            return Err(Error::Limit);
        }
        let addr = base.checked_add(off).ok_or(Error::Limit)?;
        match space {
            0 => Ok(host.read_mem(addr, w)),
            1 => {
                if addr + w as u64 > 0x1_0000 {
                    return Err(Error::Limit);
                }
                Ok(host.read_io(addr as u16, w))
            }
            2 => {
                let (seg, bus, dev, func) = self.pci_address(region, host);
                if addr > 0xfff {
                    return Err(Error::Limit);
                }
                Ok(host.read_pci(seg, bus, dev, func, addr as u16, w))
            }
            3 => {
                let mut v = 0u64;
                for i in 0..w as u64 {
                    let a = addr + i;
                    if a > 0xff {
                        return Err(Error::Limit);
                    }
                    v |= (host.read_ec(a as u8) as u64) << (8 * i);
                }
                Ok(v)
            }
            _ => Err(Error::Unsupported("operation region space")),
        }
    }

    fn region_write(&mut self, region: &str, off: u64, w: u8, v: u64, host: &mut dyn Host) -> Result<(), Error> {
        let (space, base, len) = self.region_of(region)?;
        if off.checked_add(w as u64).is_none_or(|e| e > len) {
            return Err(Error::Limit);
        }
        let addr = base.checked_add(off).ok_or(Error::Limit)?;
        match space {
            0 => host.write_mem(addr, w, v),
            1 => {
                if addr + w as u64 > 0x1_0000 {
                    return Err(Error::Limit);
                }
                host.write_io(addr as u16, w, v)
            }
            2 => {
                let (seg, bus, dev, func) = self.pci_address(region, host);
                if addr > 0xfff {
                    return Err(Error::Limit);
                }
                host.write_pci(seg, bus, dev, func, addr as u16, w, v)
            }
            3 => {
                for i in 0..w as u64 {
                    let a = addr + i;
                    if a > 0xff {
                        return Err(Error::Limit);
                    }
                    host.write_ec(a as u8, (v >> (8 * i)) as u8);
                }
            }
            _ => return Err(Error::Unsupported("operation region space")),
        }
        Ok(())
    }

    /// PCI address of a configuration-space region: `_ADR` of the device
    /// holding it, `_SEG` and `_BBN` of the nearest ancestor that has them.
    fn pci_address(&mut self, region: &str, host: &mut dyn Host) -> (u16, u8, u8, u8) {
        let dev = parent(region).unwrap_or_else(|| String::from("\\"));
        let mut f = Frame::new("\\");
        let mut int_of = |s: &mut Self, p: &str| -> Option<u64> {
            if !s.ns.contains_key(p) {
                return None;
            }
            let v = s.read_named(p, host).ok()?;
            s.to_integer(v, &mut f, host).ok()
        };
        let adr = int_of(self, &join(&dev, "_ADR")).unwrap_or(0);
        let (mut seg, mut bus) = (0, 0);
        let mut s = Some(dev);
        while let Some(sc) = s {
            if let Some(b) = int_of(self, &join(&sc, "_BBN")) {
                bus = b;
                seg = int_of(self, &join(&sc, "_SEG")).unwrap_or(0);
                break;
            }
            s = parent(&sc);
        }
        (seg as u16, bus as u8, (adr >> 16) as u8, adr as u8)
    }
}

fn bool_val(b: bool) -> Value {
    Value::Integer(if b { u64::MAX } else { 0 })
}

fn value_type(v: &Value) -> u64 {
    match v {
        Value::Uninit => 0,
        Value::Integer(_) => 1,
        Value::String(_) => 2,
        Value::Buffer(_) => 3,
        Value::Package(_) => 4,
        Value::Ref(_) => 0x10,
    }
}

/// `len` bits of `src` starting at bit `off`, as bytes (little-endian).
fn extract_bits(src: &[u8], off: u64, len: u64) -> Result<Vec<u8>, Error> {
    if len > (MAX_BUFFER as u64) * 8 {
        return Err(Error::Limit);
    }
    let mut out = alloc::vec![0u8; len.div_ceil(8) as usize];
    for i in 0..len {
        let b = off.checked_add(i).ok_or(Error::Limit)?;
        let byte = src.get((b / 8) as usize).copied().unwrap_or(0);
        if byte >> (b % 8) & 1 != 0 {
            out[(i / 8) as usize] |= 1 << (i % 8);
        }
    }
    Ok(out)
}

/// Write `len` bits of `data` into `dst` at bit `off` (the buffer does not grow).
fn insert_bits(dst: &mut [u8], off: u64, len: u64, data: &[u8]) -> Result<(), Error> {
    let end = off.checked_add(len).ok_or(Error::Limit)?;
    if end > dst.len() as u64 * 8 {
        return Err(Error::Limit);
    }
    for i in 0..len {
        let bit = data.get((i / 8) as usize).is_some_and(|&x| x >> (i % 8) & 1 != 0);
        let b = off + i;
        let byte = &mut dst[(b / 8) as usize];
        if bit {
            *byte |= 1 << (b % 8);
        } else {
            *byte &= !(1 << (b % 8));
        }
    }
    Ok(())
}

fn bits_value(bits: Vec<u8>, len: u64) -> Value {
    if len <= 64 { Value::Integer(bits.iter().take(8).enumerate().fold(0u64, |a, (i, &x)| a | (x as u64) << (8 * i))) } else { Value::Buffer(bits) }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Truncated => f.write_str("table ends inside an object"),
            Error::BadOpcode(o) => write!(f, "unknown opcode {:#x}", o),
            Error::NotFound(n) => write!(f, "no object {}", n),
            Error::Type => f.write_str("wrong kind of value"),
            Error::Limit => f.write_str("limit reached"),
            Error::DivideByZero => f.write_str("division by zero"),
            Error::Fatal => f.write_str("Fatal executed"),
            Error::Unsupported(w) => write!(f, "unsupported: {}", w),
        }
    }
}

impl Error {
    /// Short text for logs.
    pub fn text(&self) -> String {
        self.to_string()
    }
}

#[cfg(test)]
mod tests;
