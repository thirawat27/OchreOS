//! Scripts on a page: the DOM for the JavaScript interpreter (`libs/js`).
//!
//! A [`ScriptHost`] owns the page's [`Document`] inside the interpreter. Each
//! DOM node a script touches gets one wrapper object (so `a === b` holds for
//! the same node). Element properties are accessors on shared prototypes.
//! Changes mark the document dirty so the embedding program lays it out
//! again; `alert`, navigation and console output are collected for it.
//!
//! `element.style` is a plain object filled from the `style` attribute; what
//! a script writes to it is copied back to the attribute after each task.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use js::{Ctl, Interp, Kind, NativeFn, ObjId, Res, Slot, Value};

use crate::Limits;
use crate::css::selector::{self, MatchCtx, Selector};
use crate::dom::{Attr, Document, NodeData, NodeId};

/// The window as an event target.
const WINDOW: NodeId = usize::MAX;
/// Most event listeners a page may add.
const MAX_LISTENERS: usize = 10_000;
/// Most nodes scripts may create.
const MAX_NODES: usize = 200_000;
/// Largest `localStorage` (bytes of keys and values).
const MAX_STORAGE: usize = 1 << 20;

struct Listener {
    target: NodeId,
    kind: String,
    f: Value,
    once: bool,
}

/// The page state the DOM functions work on.
pub struct Dom {
    pub doc: Document,
    pub url: String,
    pub viewport: (i32, i32),
    wrappers: BTreeMap<NodeId, ObjId>,
    listeners: Vec<Listener>,
    /// `element.style` objects handed out, written back after each task.
    styles: Vec<(NodeId, ObjId)>,
    pub dirty: bool,
    pub alerts: Vec<String>,
    pub navigate: Option<String>,
    storage: Vec<(String, String)>,
    /// Laid-out boxes (x, y, w, h) by node, for getBoundingClientRect.
    pub rects: BTreeMap<NodeId, (i32, i32, i32, i32)>,
    protos: Protos,
}

#[derive(Default, Clone, Copy)]
struct Protos {
    node: ObjId,
    element: ObjId,
    text: ObjId,
    document: ObjId,
    class_list: ObjId,
    event: ObjId,
}

fn dom(it: &mut Interp) -> &mut Dom {
    it.host.as_mut().and_then(|h| h.downcast_mut::<Dom>()).expect("DOM host")
}

fn arg(a: &[Value], i: usize) -> Value {
    a.get(i).cloned().unwrap_or(Value::Undefined)
}

fn node_of(it: &mut Interp, v: &Value) -> Result<NodeId, Ctl> {
    if let Value::Obj(id) = v
        && let Kind::Host(n) = it.obj(*id).kind
    {
        let n = n as NodeId;
        if n < dom(it).doc.nodes.len() {
            return Ok(n);
        }
    }
    Err(it.type_error("not a DOM node"))
}

fn opt_node(it: &mut Interp, v: &Value) -> Option<NodeId> {
    let n = match v {
        Value::Obj(id) => match it.obj(*id).kind {
            Kind::Host(n) => n as usize,
            _ => return None,
        },
        _ => return None,
    };
    (n < dom(it).doc.nodes.len()).then_some(n)
}

/// The one wrapper object of a node.
pub fn wrap(it: &mut Interp, n: NodeId) -> Res {
    if let Some(&o) = dom(it).wrappers.get(&n) {
        return Ok(Value::Obj(o));
    }
    let d = dom(it);
    let proto = match &d.doc.nodes[n].data {
        NodeData::Element { .. } => d.protos.element,
        NodeData::Document => d.protos.document,
        NodeData::Text(_) => d.protos.text,
        _ => d.protos.node,
    };
    let o = it.alloc(Kind::Host(n as u64), Some(proto))?;
    dom(it).wrappers.insert(n, o);
    Ok(Value::Obj(o))
}

fn wrap_opt(it: &mut Interp, n: Option<NodeId>) -> Res {
    match n {
        Some(n) => wrap(it, n),
        None => Ok(Value::Null),
    }
}

fn wrap_list(it: &mut Interp, ns: Vec<NodeId>) -> Res {
    let mut v = Vec::with_capacity(ns.len());
    for n in ns {
        v.push(wrap(it, n)?);
    }
    it.new_array(v)
}

fn is_el(d: &Dom, n: NodeId) -> bool {
    matches!(d.doc.nodes[n].data, NodeData::Element { .. })
}

fn attrs_mut(d: &mut Dom, n: NodeId) -> Option<&mut Vec<Attr>> {
    match &mut d.doc.nodes[n].data {
        NodeData::Element { attrs, .. } => Some(attrs),
        _ => None,
    }
}

fn set_attr(d: &mut Dom, n: NodeId, name: &str, value: &str) {
    if let Some(attrs) = attrs_mut(d, n) {
        let name = name.to_ascii_lowercase();
        match attrs.iter_mut().find(|a| a.name == name) {
            Some(a) => a.value = String::from(value),
            None => attrs.push(Attr { name, value: String::from(value) }),
        }
        d.dirty = true;
    }
}

fn remove_attr(d: &mut Dom, n: NodeId, name: &str) {
    if let Some(attrs) = attrs_mut(d, n) {
        let name = name.to_ascii_lowercase();
        attrs.retain(|a| a.name != name);
        d.dirty = true;
    }
}

fn get_attr(d: &Dom, n: NodeId, name: &str) -> Option<String> {
    d.doc.attr(n, &name.to_ascii_lowercase()).map(String::from)
}

/// Whether `a` is `b` or one of its ancestors.
fn contains(d: &Dom, a: NodeId, mut b: NodeId) -> bool {
    loop {
        if a == b {
            return true;
        }
        match d.doc.nodes[b].parent {
            Some(p) => b = p,
            None => return false,
        }
    }
}

fn check_nodes(it: &mut Interp) -> Result<(), Ctl> {
    if dom(it).doc.nodes.len() >= MAX_NODES {
        return Err(it.range_error("too many DOM nodes"));
    }
    Ok(())
}

/// Insert `c` into `p` before `before` (or at the end), detaching it first.
fn insert(it: &mut Interp, p: NodeId, c: NodeId, before: Option<NodeId>) -> Result<(), Ctl> {
    let d = dom(it);
    if contains(d, c, p) {
        return Err(it.type_error("the new child contains the parent"));
    }
    if matches!(d.doc.nodes[c].data, NodeData::Document) {
        return Err(it.type_error("a document cannot be inserted"));
    }
    if let Some(b) = before
        && d.doc.nodes[b].parent != Some(p)
    {
        return Err(it.type_error("the node before which to insert is not a child of this node"));
    }
    let d = dom(it);
    d.doc.detach(c);
    match before {
        Some(b) => d.doc.insert_before(p, c, b),
        None => d.doc.append(p, c),
    }
    d.dirty = true;
    Ok(())
}

/// Copy `src`'s subtree (of document `from`) into the page's document; the new root.
fn import(d: &mut Dom, from: &Document, src: NodeId) -> NodeId {
    let n = d.doc.create(from.nodes[src].data.clone());
    let kids: Vec<NodeId> = from.children(src).collect();
    for k in kids {
        if d.doc.nodes.len() >= MAX_NODES {
            break;
        }
        let c = import(d, from, k);
        d.doc.append(n, c);
    }
    n
}

/// Parse an HTML fragment into detached nodes of the page's document.
fn parse_fragment(d: &mut Dom, html: &str) -> Vec<NodeId> {
    let limits = Limits { max_nodes: (MAX_NODES - d.doc.nodes.len().min(MAX_NODES)).max(1), ..Limits::default() };
    let frag = crate::parse_html(&format!("<body>{html}"), &limits);
    let Some(body) = frag.body() else { return Vec::new() };
    let kids: Vec<NodeId> = frag.children(body).collect();
    kids.into_iter().map(|k| import(d, &frag, k)).collect()
}

fn set_children_html(it: &mut Interp, n: NodeId, html: &str) -> Result<(), Ctl> {
    let d = dom(it);
    while let Some(c) = d.doc.nodes[n].first_child {
        d.doc.detach(c);
    }
    for c in parse_fragment(d, html) {
        d.doc.append(n, c);
    }
    d.dirty = true;
    Ok(())
}

fn set_text(d: &mut Dom, n: NodeId, text: &str) {
    match &mut d.doc.nodes[n].data {
        NodeData::Text(t) | NodeData::Comment(t) => *t = String::from(text),
        _ => {
            while let Some(c) = d.doc.nodes[n].first_child {
                d.doc.detach(c);
            }
            if !text.is_empty() {
                let t = d.doc.create(NodeData::Text(String::from(text)));
                d.doc.append(n, t);
            }
        }
    }
    d.dirty = true;
}

fn parse_selectors(it: &mut Interp, s: &str) -> Result<Vec<Selector>, Ctl> {
    let toks = crate::css::tokenizer::tokenize(s);
    selector::parse_list(&toks, 32).ok_or_else(|| it.syntax_error(&format!("'{s}' is not a valid selector")))
}

/// Elements under `root` (not `root` itself) matching `sel`, in document order.
fn select(it: &mut Interp, root: NodeId, sel: &str, first: bool) -> Result<Vec<NodeId>, Ctl> {
    let sels = parse_selectors(it, sel)?;
    let d = dom(it);
    let ctx = MatchCtx::new(&d.doc);
    let mut out = Vec::new();
    for n in d.doc.descendants(root).skip(1) {
        if is_el(d, n) && sels.iter().any(|s| selector::matches(&ctx, s, n)) {
            out.push(n);
            if first {
                break;
            }
        }
    }
    Ok(out)
}

fn el_matches(it: &mut Interp, n: NodeId, sel: &str) -> Result<bool, Ctl> {
    let sels = parse_selectors(it, sel)?;
    let d = dom(it);
    let ctx = MatchCtx::new(&d.doc);
    Ok(sels.iter().any(|s| selector::matches(&ctx, s, n)))
}

fn camel_to_kebab(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn kebab_to_camel(s: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in s.chars() {
        if c == '-' {
            up = true;
        } else if up {
            out.push(c.to_ascii_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

pub struct ScriptHost {
    pub it: Interp,
}

fn def(it: &mut Interp, on: ObjId, name: &str, len: usize, f: NativeFn) {
    it.method(on, name, len, f);
}

fn acc(it: &mut Interp, on: ObjId, name: &str, get: NativeFn, set: Option<NativeFn>) {
    it.accessor(on, name, get, set);
}

impl ScriptHost {
    pub fn new(doc: Document, url: &str, viewport: (i32, i32), now_ms: f64) -> ScriptHost {
        let mut it = Interp::new();
        it.now_ms = now_ms;
        let op = it.protos.object;
        let mk = |it: &mut Interp, p: ObjId| it.alloc(Kind::Ordinary, Some(p)).expect("startup");
        let node = mk(&mut it, op);
        let element = mk(&mut it, node);
        let text = mk(&mut it, node);
        let document = mk(&mut it, node);
        let class_list = mk(&mut it, op);
        let event = mk(&mut it, op);
        it.host = Some(Box::new(Dom {
            doc,
            url: String::from(url),
            viewport,
            wrappers: BTreeMap::new(),
            listeners: Vec::new(),
            styles: Vec::new(),
            dirty: false,
            alerts: Vec::new(),
            navigate: None,
            storage: Vec::new(),
            rects: BTreeMap::new(),
            protos: Protos { node, element, text, document, class_list, event },
        }));
        install_node(&mut it, node);
        install_element(&mut it, element, class_list);
        install_document(&mut it, document);
        // The document answers the same queries as elements.
        for m in ["querySelector", "querySelectorAll", "getElementsByTagName", "getElementsByClassName"] {
            if let Some(slot) = it.obj(element).props.get(m).cloned() {
                it.obj_mut(document).props.set(Rc::from(m), slot);
            }
        }
        install_window(&mut it);
        install_event(&mut it, event);
        let g = it.global;
        let docv = wrap(&mut it, 0).expect("startup");
        it.define(g, "document", docv);
        ScriptHost { it }
    }

    pub fn dom(&mut self) -> &mut Dom {
        dom(&mut self.it)
    }

    pub fn doc(&self) -> &Document {
        &self.it.host.as_ref().and_then(|h| h.downcast_ref::<Dom>()).expect("DOM host").doc
    }

    /// Run the page's scripts in document order (`fetch` loads `src`
    /// scripts), then fire DOMContentLoaded and load. Errors go to the console.
    pub fn run_scripts(&mut self, fetch: &mut dyn FnMut(&str) -> Option<String>) {
        let scripts: Vec<NodeId> = {
            let d = self.dom();
            d.doc.descendants(0).filter(|&n| d.doc.is_element(n, "script")).collect()
        };
        for s in scripts {
            let (kind, src, text) = {
                let d = self.dom();
                let kind = d.doc.attr(s, "type").unwrap_or("").trim().to_ascii_lowercase();
                (kind, d.doc.attr(s, "src").map(String::from), d.doc.text_content(s))
            };
            // Classic scripts only (modules need imports; JSON and templates are data).
            if !(kind.is_empty() || kind == "text/javascript" || kind == "application/javascript" || kind == "text/ecmascript") {
                continue;
            }
            let code = match src {
                Some(u) => match fetch(&u) {
                    Some(c) => c,
                    None => {
                        self.it.console.push(format!("error: could not load script {u}"));
                        continue;
                    }
                },
                None => text,
            };
            self.run_task(&code);
        }
        self.fire(0, "DOMContentLoaded");
        self.fire(WINDOW, "load");
    }

    /// Run source as one task (a script or code from the embedding program).
    pub fn run_task(&mut self, code: &str) {
        self.it.steps = 0;
        if let Err(e) = self.it.run(code) {
            let m = self.it.describe_error(&e);
            self.it.console.push(format!("error: {m}"));
        }
        self.after_task();
    }

    fn after_task(&mut self) {
        // Styles written through element.style go back to the attribute.
        let styles = core::mem::take(&mut self.dom().styles);
        for (n, o) in &styles {
            let keys = self.it.own_keys(*o);
            let mut css = String::new();
            for k in keys {
                if &*k == "cssText" {
                    continue;
                }
                let v = self.it.get(&Value::Obj(*o), &k).unwrap_or(Value::Undefined);
                let v = self.it.to_display_string(&v);
                if !v.is_empty() {
                    css.push_str(&format!("{}: {}; ", camel_to_kebab(&k), v));
                }
            }
            let css = css.trim_end().to_string();
            let d = self.dom();
            if get_attr(d, *n, "style").unwrap_or_default() != css {
                set_attr(d, *n, "style", &css);
            }
        }
        self.dom().styles = styles;
    }

    fn fire(&mut self, target: NodeId, kind: &str) {
        let _ = self.dispatch(target, kind, None);
    }

    /// Dispatch an event of `kind` at `target` (bubbling to the document and
    /// window). Returns true if a listener called preventDefault().
    pub fn dispatch(&mut self, target: NodeId, kind: &str, extra: Option<&[(&str, Value)]>) -> bool {
        self.it.steps = 0;
        let ev = match self.make_event(target, kind, extra) {
            Ok(e) => e,
            Err(_) => return false,
        };
        let mut path = Vec::new();
        if target != WINDOW {
            let mut cur = Some(target);
            while let Some(c) = cur {
                path.push(c);
                cur = self.dom().doc.nodes[c].parent;
            }
        }
        path.push(WINDOW);
        for cur in path {
            if self.it.get(&ev, "_stop").map(|v| v.truthy()).unwrap_or(false) {
                break;
            }
            let ct = if cur == WINDOW { Value::Obj(self.it.global) } else { wrap(&mut self.it, cur).unwrap_or(Value::Null) };
            let _ = self.it.set(&ev, "currentTarget", ct.clone());
            // Listeners added with addEventListener.
            let fs: Vec<(usize, Value, bool)> =
                self.dom().listeners.iter().enumerate().filter(|(_, l)| l.target == cur && l.kind == kind).map(|(i, l)| (i, l.f.clone(), l.once)).collect();
            let mut remove = Vec::new();
            for (i, f, once) in fs {
                if once {
                    remove.push(i);
                }
                self.call_listener(&f, ct.clone(), ev.clone());
            }
            let l = &mut self.dom().listeners;
            for i in remove.into_iter().rev() {
                if i < l.len() {
                    l.remove(i);
                }
            }
            // on<event> handlers: a property set by a script, or an attribute.
            let prop = format!("on{}", kind.to_ascii_lowercase());
            let handler = self.it.get(&ct, &prop).unwrap_or(Value::Undefined);
            if self.it.is_callable(&handler) {
                self.call_listener(&handler, ct.clone(), ev.clone());
            } else if cur != WINDOW
                && let Some(code) = get_attr(self.dom(), cur, &prop)
            {
                match self.compile_handler(&code) {
                    Some(f) => {
                        let _ = self.it.set(&ct, &prop, f.clone());
                        self.call_listener(&f, ct.clone(), ev.clone());
                    }
                    None => self.it.console.push(format!("error: bad {prop} attribute")),
                }
            }
        }
        self.after_task();
        self.it.get(&ev, "defaultPrevented").map(|v| v.truthy()).unwrap_or(false)
    }

    fn call_listener(&mut self, f: &Value, this: Value, ev: Value) {
        if let Err(e) = self.it.call_from_host(f, this, vec![ev]) {
            let m = self.it.describe_error(&e);
            self.it.console.push(format!("error: {m}"));
        }
    }

    /// An attribute handler as a function of `event`.
    fn compile_handler(&mut self, code: &str) -> Option<Value> {
        self.it.run(&format!("(function (event) {{\n{code}\n}})")).ok()
    }

    fn make_event(&mut self, target: NodeId, kind: &str, extra: Option<&[(&str, Value)]>) -> Res {
        let p = self.dom().protos.event;
        let e = self.it.alloc(Kind::Ordinary, Some(p))?;
        self.it.put(e, "type", Value::str(kind));
        let t = if target == WINDOW { Value::Obj(self.it.global) } else { wrap(&mut self.it, target)? };
        self.it.put(e, "target", t);
        self.it.put(e, "defaultPrevented", Value::Bool(false));
        self.it.put(e, "bubbles", Value::Bool(true));
        self.it.put(e, "timeStamp", Value::Num(self.it.now_ms));
        for (k, v) in extra.unwrap_or(&[]) {
            self.it.put(e, k, v.clone());
        }
        Ok(Value::Obj(e))
    }

    /// Run due timers; true if the document changed.
    pub fn tick(&mut self, now_ms: f64) {
        if self.it.run_timers(now_ms, 64) > 0 {
            self.after_task();
        }
    }

    pub fn next_timer(&self) -> Option<f64> {
        self.it.next_timer_due()
    }

    /// Whether the document changed since the last call.
    pub fn take_dirty(&mut self) -> bool {
        core::mem::take(&mut self.dom().dirty)
    }

    pub fn take_console(&mut self) -> Vec<String> {
        core::mem::take(&mut self.it.console)
    }

    /// Free unreachable script objects (wrappers, listeners, timers and styles stay).
    pub fn collect(&mut self) {
        let d = self.dom();
        let mut roots: Vec<Value> = d.wrappers.values().map(|&o| Value::Obj(o)).collect();
        roots.extend(d.listeners.iter().map(|l| l.f.clone()));
        roots.extend(d.styles.iter().map(|&(_, o)| Value::Obj(o)));
        let p = d.protos;
        roots.extend([p.node, p.element, p.text, p.document, p.class_list, p.event].map(Value::Obj));
        self.it.roots = roots;
        self.it.collect();
    }
}

// ---- Node and Element ----------------------------------------------------------------

fn install_node(it: &mut Interp, p: ObjId) {
    acc(
        it,
        p,
        "nodeType",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            Ok(Value::Num(match dom(it).doc.nodes[n].data {
                NodeData::Element { .. } => 1.0,
                NodeData::Text(_) => 3.0,
                NodeData::Comment(_) => 8.0,
                NodeData::Document => 9.0,
                NodeData::Doctype(_) => 10.0,
            }))
        },
        None,
    );
    acc(
        it,
        p,
        "nodeName",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            Ok(Value::str(&match &dom(it).doc.nodes[n].data {
                NodeData::Element { name, .. } => name.to_ascii_uppercase(),
                NodeData::Text(_) => String::from("#text"),
                NodeData::Comment(_) => String::from("#comment"),
                NodeData::Document => String::from("#document"),
                NodeData::Doctype(n) => n.clone(),
            }))
        },
        None,
    );
    acc(
        it,
        p,
        "textContent",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            let d = dom(it);
            Ok(match &d.doc.nodes[n].data {
                NodeData::Text(t) | NodeData::Comment(t) => Value::str(t),
                NodeData::Document => Value::Null,
                _ => Value::str(&d.doc.text_content(n)),
            })
        },
        Some(|it, this, a, _| {
            let n = node_of(it, &this)?;
            let v = arg(&a, 0);
            let t = if v.is_nullish() { String::new() } else { it.to_display_string(&v) };
            check_nodes(it)?;
            set_text(dom(it), n, &t);
            Ok(Value::Undefined)
        }),
    );
    acc(
        it,
        p,
        "nodeValue",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            Ok(match &dom(it).doc.nodes[n].data {
                NodeData::Text(t) | NodeData::Comment(t) => Value::str(t),
                _ => Value::Null,
            })
        },
        Some(|it, this, a, _| {
            let n = node_of(it, &this)?;
            if matches!(dom(it).doc.nodes[n].data, NodeData::Text(_) | NodeData::Comment(_)) {
                let t = it.to_display_string(&arg(&a, 0));
                set_text(dom(it), n, &t);
            }
            Ok(Value::Undefined)
        }),
    );
    macro_rules! rel {
        ($name:expr, $f:expr) => {
            acc(
                it,
                p,
                $name,
                |it, this, _, _| {
                    let n = node_of(it, &this)?;
                    let f: fn(&Dom, NodeId) -> Option<NodeId> = $f;
                    let r = f(dom(it), n);
                    wrap_opt(it, r)
                },
                None,
            );
        };
    }
    rel!("parentNode", |d, n| d.doc.nodes[n].parent);
    rel!("parentElement", |d, n| d.doc.nodes[n].parent.filter(|&p| is_el(d, p)));
    rel!("firstChild", |d, n| d.doc.nodes[n].first_child);
    rel!("lastChild", |d, n| d.doc.nodes[n].last_child);
    rel!("nextSibling", |d, n| d.doc.nodes[n].next_sibling);
    rel!("previousSibling", |d, n| d.doc.nodes[n].prev_sibling);
    rel!("firstElementChild", |d, n| d.doc.children(n).find(|&c| is_el(d, c)));
    rel!("lastElementChild", |d, n| d.doc.children(n).filter(|&c| is_el(d, c)).last());
    rel!("nextElementSibling", |d, n| {
        let mut c = d.doc.nodes[n].next_sibling;
        while let Some(x) = c {
            if is_el(d, x) {
                return Some(x);
            }
            c = d.doc.nodes[x].next_sibling;
        }
        None
    });
    rel!("previousElementSibling", |d, n| {
        let mut c = d.doc.nodes[n].prev_sibling;
        while let Some(x) = c {
            if is_el(d, x) {
                return Some(x);
            }
            c = d.doc.nodes[x].prev_sibling;
        }
        None
    });
    acc(
        it,
        p,
        "childNodes",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            let kids: Vec<NodeId> = dom(it).doc.children(n).collect();
            wrap_list(it, kids)
        },
        None,
    );
    acc(
        it,
        p,
        "children",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            let d = dom(it);
            let kids: Vec<NodeId> = d.doc.children(n).filter(|&c| is_el(d, c)).collect();
            wrap_list(it, kids)
        },
        None,
    );
    acc(
        it,
        p,
        "childElementCount",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            let d = dom(it);
            Ok(Value::Num(d.doc.children(n).filter(|&c| is_el(d, c)).count() as f64))
        },
        None,
    );
    def(it, p, "hasChildNodes", 0, |it, this, _, _| {
        let n = node_of(it, &this)?;
        Ok(Value::Bool(dom(it).doc.nodes[n].first_child.is_some()))
    });
    def(it, p, "contains", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        Ok(Value::Bool(match opt_node(it, &arg(&a, 0)) {
            Some(m) => contains(dom(it), n, m),
            None => false,
        }))
    });
    def(it, p, "appendChild", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let c = node_of(it, &arg(&a, 0))?;
        insert(it, n, c, None)?;
        Ok(arg(&a, 0))
    });
    def(it, p, "insertBefore", 2, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let c = node_of(it, &arg(&a, 0))?;
        let before = opt_node(it, &arg(&a, 1));
        insert(it, n, c, before)?;
        Ok(arg(&a, 0))
    });
    def(it, p, "removeChild", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let c = node_of(it, &arg(&a, 0))?;
        if dom(it).doc.nodes[c].parent != Some(n) {
            return Err(it.type_error("the node to be removed is not a child of this node"));
        }
        let d = dom(it);
        d.doc.detach(c);
        d.dirty = true;
        Ok(arg(&a, 0))
    });
    def(it, p, "replaceChild", 2, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let new = node_of(it, &arg(&a, 0))?;
        let old = node_of(it, &arg(&a, 1))?;
        if dom(it).doc.nodes[old].parent != Some(n) {
            return Err(it.type_error("the node to be replaced is not a child of this node"));
        }
        insert(it, n, new, Some(old))?;
        dom(it).doc.detach(old);
        Ok(arg(&a, 1))
    });
    def(it, p, "remove", 0, |it, this, _, _| {
        let n = node_of(it, &this)?;
        let d = dom(it);
        d.doc.detach(n);
        d.dirty = true;
        Ok(Value::Undefined)
    });
    let add_nodes: NativeFn = |it, this, a, call| {
        let n = node_of(it, &this)?;
        let first = dom(it).doc.nodes[n].first_child;
        for x in a {
            let c = match opt_node(it, &x) {
                Some(c) => c,
                None => {
                    check_nodes(it)?;
                    let t = it.to_display_string(&x);
                    dom(it).doc.create(NodeData::Text(t))
                }
            };
            let before = if matches!(call.data, Value::Bool(true)) { first } else { None };
            insert(it, n, c, before)?;
        }
        Ok(Value::Undefined)
    };
    let f = it.native("append", 1, add_nodes, Value::Bool(false)).expect("startup");
    it.define(p, "append", Value::Obj(f));
    let f = it.native("prepend", 1, add_nodes, Value::Bool(true)).expect("startup");
    it.define(p, "prepend", Value::Obj(f));
    def(it, p, "cloneNode", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let deep = arg(&a, 0).truthy();
        check_nodes(it)?;
        let d = dom(it);
        let c = if deep {
            let copy = d.doc.clone();
            import(d, &copy, n)
        } else {
            let data = d.doc.nodes[n].data.clone();
            d.doc.create(data)
        };
        wrap(it, c)
    });
    let listen: NativeFn = |it, this, a, call| {
        let target = match &this {
            Value::Obj(g) if *g == it.global => WINDOW,
            v => node_of(it, v)?,
        };
        let kind = it.to_display_string(&arg(&a, 0));
        let f = arg(&a, 1);
        let once = matches!(arg(&a, 2), Value::Obj(_)) && it.get(&arg(&a, 2), "once").map(|v| v.truthy()).unwrap_or(false);
        let d = dom(it);
        if matches!(call.data, Value::Bool(true)) {
            if !f.is_nullish() && !d.listeners.iter().any(|l| l.target == target && l.kind == kind && l.f.strict_eq(&f)) {
                if d.listeners.len() >= MAX_LISTENERS {
                    return Err(it.range_error("too many event listeners"));
                }
                d.listeners.push(Listener { target, kind, f, once });
            }
        } else {
            d.listeners.retain(|l| !(l.target == target && l.kind == kind && l.f.strict_eq(&f)));
        }
        Ok(Value::Undefined)
    };
    let f = it.native("addEventListener", 2, listen, Value::Bool(true)).expect("startup");
    it.define(p, "addEventListener", Value::Obj(f));
    let g = it.global;
    it.define(g, "addEventListener", Value::Obj(f));
    let f = it.native("removeEventListener", 2, listen, Value::Bool(false)).expect("startup");
    it.define(p, "removeEventListener", Value::Obj(f));
    it.define(g, "removeEventListener", Value::Obj(f));
}

fn install_element(it: &mut Interp, p: ObjId, cl: ObjId) {
    acc(
        it,
        p,
        "tagName",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            Ok(Value::str(&dom(it).doc.tag(n).unwrap_or("").to_ascii_uppercase()))
        },
        None,
    );
    macro_rules! attr_prop {
        ($js:expr, $attr:expr) => {
            acc(
                it,
                p,
                $js,
                |it, this, _, _| {
                    let n = node_of(it, &this)?;
                    Ok(Value::str(&get_attr(dom(it), n, $attr).unwrap_or_default()))
                },
                Some(|it, this, a, _| {
                    let n = node_of(it, &this)?;
                    let v = it.to_display_string(&arg(&a, 0));
                    set_attr(dom(it), n, $attr, &v);
                    Ok(Value::Undefined)
                }),
            );
        };
    }
    attr_prop!("id", "id");
    attr_prop!("className", "class");
    attr_prop!("href", "href");
    attr_prop!("src", "src");
    attr_prop!("title", "title");
    attr_prop!("name", "name");
    attr_prop!("placeholder", "placeholder");
    attr_prop!("alt", "alt");
    attr_prop!("type", "type");
    attr_prop!("value", "value");
    acc(
        it,
        p,
        "hidden",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            Ok(Value::Bool(get_attr(dom(it), n, "hidden").is_some()))
        },
        Some(|it, this, a, _| {
            let n = node_of(it, &this)?;
            if arg(&a, 0).truthy() {
                set_attr(dom(it), n, "hidden", "")
            } else {
                remove_attr(dom(it), n, "hidden")
            }
            Ok(Value::Undefined)
        }),
    );
    acc(
        it,
        p,
        "checked",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            Ok(Value::Bool(get_attr(dom(it), n, "checked").is_some()))
        },
        Some(|it, this, a, _| {
            let n = node_of(it, &this)?;
            if arg(&a, 0).truthy() {
                set_attr(dom(it), n, "checked", "")
            } else {
                remove_attr(dom(it), n, "checked")
            }
            Ok(Value::Undefined)
        }),
    );
    let inner_get: NativeFn = |it, this, _, _| {
        let n = node_of(it, &this)?;
        Ok(Value::str(&dom(it).doc.serialize(n)))
    };
    acc(
        it,
        p,
        "innerHTML",
        inner_get,
        Some(|it, this, a, _| {
            let n = node_of(it, &this)?;
            let v = arg(&a, 0);
            let html = if v.is_nullish() { String::new() } else { it.to_display_string(&v) };
            check_nodes(it)?;
            set_children_html(it, n, &html)?;
            Ok(Value::Undefined)
        }),
    );
    acc(
        it,
        p,
        "outerHTML",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            let d = dom(it);
            // Serialize through a throwaway parent holding just this node.
            let tag = d.doc.tag(n).unwrap_or("").to_string();
            let attrs: String = d.doc.attrs(n).iter().map(|a| format!(" {}=\"{}\"", a.name, a.value.replace('&', "&amp;").replace('"', "&quot;"))).collect();
            let inner = d.doc.serialize(n);
            Ok(Value::str(&format!("<{tag}{attrs}>{inner}</{tag}>")))
        },
        None,
    );
    acc(
        it,
        p,
        "innerText",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            Ok(Value::str(&dom(it).doc.text_content(n)))
        },
        Some(|it, this, a, _| {
            let n = node_of(it, &this)?;
            let t = it.to_display_string(&arg(&a, 0));
            check_nodes(it)?;
            set_text(dom(it), n, &t);
            Ok(Value::Undefined)
        }),
    );
    def(it, p, "getAttribute", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let k = it.to_display_string(&arg(&a, 0));
        Ok(get_attr(dom(it), n, &k).map(|v| Value::str(&v)).unwrap_or(Value::Null))
    });
    def(it, p, "setAttribute", 2, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let k = it.to_display_string(&arg(&a, 0));
        if k.is_empty() || k.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '>' | '/' | '=' | '<')) {
            return Err(it.type_error(&format!("'{k}' is not a valid attribute name")));
        }
        let v = it.to_display_string(&arg(&a, 1));
        set_attr(dom(it), n, &k, &v);
        Ok(Value::Undefined)
    });
    def(it, p, "removeAttribute", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let k = it.to_display_string(&arg(&a, 0));
        remove_attr(dom(it), n, &k);
        Ok(Value::Undefined)
    });
    def(it, p, "hasAttribute", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let k = it.to_display_string(&arg(&a, 0));
        Ok(Value::Bool(get_attr(dom(it), n, &k).is_some()))
    });
    def(it, p, "querySelector", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let s = it.to_display_string(&arg(&a, 0));
        let r = select(it, n, &s, true)?;
        wrap_opt(it, r.first().copied())
    });
    def(it, p, "querySelectorAll", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let s = it.to_display_string(&arg(&a, 0));
        let r = select(it, n, &s, false)?;
        wrap_list(it, r)
    });
    def(it, p, "getElementsByTagName", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let t = it.to_display_string(&arg(&a, 0)).to_ascii_lowercase();
        let d = dom(it);
        let r: Vec<NodeId> = d.doc.descendants(n).skip(1).filter(|&x| t == "*" && is_el(d, x) || d.doc.is_element(x, &t)).collect();
        wrap_list(it, r)
    });
    def(it, p, "getElementsByClassName", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let c = it.to_display_string(&arg(&a, 0));
        let want: Vec<&str> = c.split_whitespace().collect();
        let d = dom(it);
        let r: Vec<NodeId> = d
            .doc
            .descendants(n)
            .skip(1)
            .filter(|&x| d.doc.attr(x, "class").is_some_and(|cl| want.iter().all(|w| cl.split_whitespace().any(|z| z == *w))))
            .collect();
        wrap_list(it, r)
    });
    def(it, p, "matches", 1, |it, this, a, _| {
        let n = node_of(it, &this)?;
        let s = it.to_display_string(&arg(&a, 0));
        Ok(Value::Bool(el_matches(it, n, &s)?))
    });
    def(it, p, "closest", 1, |it, this, a, _| {
        let mut n = Some(node_of(it, &this)?);
        let s = it.to_display_string(&arg(&a, 0));
        while let Some(x) = n {
            if is_el(dom(it), x) && el_matches(it, x, &s)? {
                return wrap(it, x);
            }
            n = dom(it).doc.nodes[x].parent;
        }
        Ok(Value::Null)
    });
    def(it, p, "click", 0, |it, this, _, _| {
        // Synthetic click: handled by the host after this task (queued).
        let n = node_of(it, &this)?;
        let f = it.native(
            "click",
            0,
            |it, _, _, call| {
                if let Value::Num(n) = call.data {
                    let n = n as NodeId;
                    if n < dom(it).doc.nodes.len() {
                        // Run listeners directly (bubbling as for a real click).
                        let target = wrap(it, n)?;
                        let mut cur = Some(n);
                        while let Some(c) = cur {
                            let ls: Vec<Value> = dom(it).listeners.iter().filter(|l| l.target == c && l.kind == "click").map(|l| l.f.clone()).collect();
                            let ct = wrap(it, c)?;
                            for l in ls {
                                let ev = it.new_object()?;
                                it.put(ev, "type", Value::str("click"));
                                it.put(ev, "target", target.clone());
                                it.put(ev, "currentTarget", ct.clone());
                                let pe = it.native("preventDefault", 0, |_, _, _, _| Ok(Value::Undefined), Value::Undefined)?;
                                it.put(ev, "preventDefault", Value::Obj(pe));
                                it.put(ev, "stopPropagation", Value::Obj(pe));
                                it.call(&l, ct.clone(), vec![Value::Obj(ev)])?;
                            }
                            let h = it.get(&ct, "onclick")?;
                            if it.is_callable(&h) {
                                let ev = it.new_object()?;
                                it.put(ev, "type", Value::str("click"));
                                it.put(ev, "target", target.clone());
                                it.call(&h, ct.clone(), vec![Value::Obj(ev)])?;
                            }
                            cur = dom(it).doc.nodes[c].parent;
                        }
                    }
                }
                Ok(Value::Undefined)
            },
            Value::Num(n as f64),
        )?;
        it.call(&Value::Obj(f), Value::Undefined, Vec::new())
    });
    def(it, p, "focus", 0, |_, _, _, _| Ok(Value::Undefined));
    def(it, p, "blur", 0, |_, _, _, _| Ok(Value::Undefined));
    def(it, p, "scrollIntoView", 0, |_, _, _, _| Ok(Value::Undefined));
    def(it, p, "getBoundingClientRect", 0, |it, this, _, _| {
        let n = node_of(it, &this)?;
        let (x, y, w, h) = dom(it).rects.get(&n).copied().unwrap_or((0, 0, 0, 0));
        let o = it.new_object()?;
        for (k, v) in [("x", x), ("y", y), ("left", x), ("top", y), ("width", w), ("height", h), ("right", x + w), ("bottom", y + h)] {
            it.put(o, k, Value::Num(v as f64));
        }
        Ok(Value::Obj(o))
    });
    acc(
        it,
        p,
        "offsetWidth",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            Ok(Value::Num(dom(it).rects.get(&n).map(|r| r.2).unwrap_or(0) as f64))
        },
        None,
    );
    acc(
        it,
        p,
        "offsetHeight",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            Ok(Value::Num(dom(it).rects.get(&n).map(|r| r.3).unwrap_or(0) as f64))
        },
        None,
    );
    // style: a plain object from the attribute, written back after the task.
    acc(
        it,
        p,
        "style",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            if let Some(&(_, o)) = dom(it).styles.iter().find(|(m, _)| *m == n) {
                return Ok(Value::Obj(o));
            }
            let o = it.new_object()?;
            let css = get_attr(dom(it), n, "style").unwrap_or_default();
            for decl in css.split(';') {
                if let Some((k, v)) = decl.split_once(':') {
                    it.put(o, &kebab_to_camel(k.trim()), Value::str(v.trim()));
                }
            }
            it.accessor(
                o,
                "cssText",
                |it, this, _, _| {
                    let Value::Obj(o) = this else { return Ok(Value::str("")) };
                    let mut s = String::new();
                    for k in it.own_keys(o) {
                        let v = it.get(&Value::Obj(o), &k)?;
                        s.push_str(&format!("{}: {}; ", camel_to_kebab(&k), it.to_display_string(&v)));
                    }
                    Ok(Value::str(s.trim_end()))
                },
                Some(|it, this, a, _| {
                    let Value::Obj(o) = this else { return Ok(Value::Undefined) };
                    for k in it.own_keys(o) {
                        it.delete(o, &k);
                    }
                    let css = it.to_display_string(&arg(&a, 0));
                    for decl in css.split(';') {
                        if let Some((k, v)) = decl.split_once(':') {
                            it.put(o, &kebab_to_camel(k.trim()), Value::str(v.trim()));
                        }
                    }
                    Ok(Value::Undefined)
                }),
            );
            it.method(o, "setProperty", 2, |it, this, a, _| {
                let k = kebab_to_camel(&it.to_display_string(&arg(&a, 0)));
                let v = arg(&a, 1);
                it.set(&this, &k, v)?;
                Ok(Value::Undefined)
            });
            it.method(o, "removeProperty", 1, |it, this, a, _| {
                let k = kebab_to_camel(&it.to_display_string(&arg(&a, 0)));
                if let Value::Obj(o) = this {
                    it.delete(o, &k);
                }
                Ok(Value::Undefined)
            });
            it.method(o, "getPropertyValue", 1, |it, this, a, _| {
                let k = kebab_to_camel(&it.to_display_string(&arg(&a, 0)));
                let v = it.get(&this, &k)?;
                Ok(if v.is_nullish() { Value::str("") } else { v })
            });
            dom(it).styles.push((n, o));
            Ok(Value::Obj(o))
        },
        None,
    );
    // dataset: data-* attributes (read; writes go through setAttribute).
    acc(
        it,
        p,
        "dataset",
        |it, this, _, _| {
            let n = node_of(it, &this)?;
            let attrs: Vec<(String, String)> =
                dom(it).doc.attrs(n).iter().filter_map(|a| a.name.strip_prefix("data-").map(|k| (kebab_to_camel(k), a.value.clone()))).collect();
            let o = it.new_object()?;
            for (k, v) in attrs {
                it.put(o, &k, Value::str(&v));
            }
            Ok(Value::Obj(o))
        },
        None,
    );
    acc(
        it,
        p,
        "classList",
        |it, this, _, _| {
            node_of(it, &this)?;
            let cl = dom(it).protos.class_list;
            let o = it.alloc(Kind::Ordinary, Some(cl))?;
            it.define(o, "_el", this);
            Ok(Value::Obj(o))
        },
        None,
    );
    // classList methods (on a small object pointing at the element).
    fn class_el(it: &mut Interp, this: &Value) -> Result<NodeId, Ctl> {
        let el = it.get(this, "_el")?;
        node_of(it, &el)
    }
    fn classes(d: &Dom, n: NodeId) -> Vec<String> {
        d.doc.attr(n, "class").unwrap_or("").split_whitespace().map(String::from).collect()
    }
    fn set_classes(d: &mut Dom, n: NodeId, c: &[String]) {
        set_attr(d, n, "class", &c.join(" "));
    }
    def(it, cl, "add", 1, |it, this, a, _| {
        let n = class_el(it, &this)?;
        let mut c = classes(dom(it), n);
        for x in &a {
            let x = it.to_display_string(x);
            if !c.contains(&x) {
                c.push(x);
            }
        }
        set_classes(dom(it), n, &c);
        Ok(Value::Undefined)
    });
    def(it, cl, "remove", 1, |it, this, a, _| {
        let n = class_el(it, &this)?;
        let mut c = classes(dom(it), n);
        for x in &a {
            let x = it.to_display_string(x);
            c.retain(|y| *y != x);
        }
        set_classes(dom(it), n, &c);
        Ok(Value::Undefined)
    });
    def(it, cl, "toggle", 1, |it, this, a, _| {
        let n = class_el(it, &this)?;
        let x = it.to_display_string(&arg(&a, 0));
        let mut c = classes(dom(it), n);
        let has = c.contains(&x);
        let want = match arg(&a, 1) {
            Value::Undefined => !has,
            v => v.truthy(),
        };
        if want && !has {
            c.push(x);
        } else if !want {
            c.retain(|y| *y != x);
        }
        set_classes(dom(it), n, &c);
        Ok(Value::Bool(want))
    });
    def(it, cl, "contains", 1, |it, this, a, _| {
        let n = class_el(it, &this)?;
        let x = it.to_display_string(&arg(&a, 0));
        Ok(Value::Bool(classes(dom(it), n).contains(&x)))
    });
    acc(
        it,
        cl,
        "length",
        |it, this, _, _| {
            let n = class_el(it, &this)?;
            Ok(Value::Num(classes(dom(it), n).len() as f64))
        },
        None,
    );
}

fn install_document(it: &mut Interp, p: ObjId) {
    def(it, p, "getElementById", 1, |it, _, a, _| {
        let id = it.to_display_string(&arg(&a, 0));
        let d = dom(it);
        let r = d.doc.descendants(0).find(|&n| d.doc.attr(n, "id") == Some(&id));
        wrap_opt(it, r)
    });
    def(it, p, "createElement", 1, |it, _, a, _| {
        let name = it.to_display_string(&arg(&a, 0)).to_ascii_lowercase();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(it.type_error(&format!("'{name}' is not a valid element name")));
        }
        check_nodes(it)?;
        let n = dom(it).doc.create(NodeData::Element { name, attrs: Vec::new() });
        wrap(it, n)
    });
    def(it, p, "createTextNode", 1, |it, _, a, _| {
        let t = it.to_display_string(&arg(&a, 0));
        check_nodes(it)?;
        let n = dom(it).doc.create(NodeData::Text(t));
        wrap(it, n)
    });
    def(it, p, "createDocumentFragment", 0, |it, _, _, _| {
        check_nodes(it)?;
        let n = dom(it).doc.create(NodeData::Element { name: String::from("div"), attrs: Vec::new() });
        wrap(it, n)
    });
    def(it, p, "write", 1, |it, _, a, _| {
        // Appends to the body (scripts have already been parsed).
        let html: String = a.iter().map(|x| it.to_display_string(x)).collect();
        check_nodes(it)?;
        let d = dom(it);
        if let Some(b) = d.doc.body() {
            for c in parse_fragment(d, &html) {
                d.doc.append(b, c);
            }
            d.dirty = true;
        }
        Ok(Value::Undefined)
    });
    macro_rules! part {
        ($name:expr, $f:expr) => {
            acc(
                it,
                p,
                $name,
                |it, _, _, _| {
                    let f: fn(&Document) -> Option<NodeId> = $f;
                    let r = f(&dom(it).doc);
                    wrap_opt(it, r)
                },
                None,
            );
        };
    }
    part!("body", |d| d.body());
    part!("head", |d| d.head());
    part!("documentElement", |d| d.html());
    acc(
        it,
        p,
        "title",
        |it, _, _, _| Ok(Value::str(&dom(it).doc.title().unwrap_or_default())),
        Some(|it, _, a, _| {
            let t = it.to_display_string(&arg(&a, 0));
            check_nodes(it)?;
            let d = dom(it);
            let el = match d.doc.find("title") {
                Some(e) => e,
                None => {
                    let e = d.doc.create(NodeData::Element { name: String::from("title"), attrs: Vec::new() });
                    if let Some(h) = d.doc.head() {
                        d.doc.append(h, e);
                    }
                    e
                }
            };
            set_text(d, el, &t);
            Ok(Value::Undefined)
        }),
    );
    acc(it, p, "readyState", |_, _, _, _| Ok(Value::str("complete")), None);
    acc(it, p, "cookie", |_, _, _, _| Ok(Value::str("")), Some(|_, _, _, _| Ok(Value::Undefined)));
    acc(
        it,
        p,
        "URL",
        |it, _, _, _| {
            let u = dom(it).url.clone();
            Ok(Value::str(&u))
        },
        None,
    );
}

fn install_event(it: &mut Interp, p: ObjId) {
    def(it, p, "preventDefault", 0, |it, this, _, _| {
        it.set(&this, "defaultPrevented", Value::Bool(true))?;
        Ok(Value::Undefined)
    });
    def(it, p, "stopPropagation", 0, |it, this, _, _| {
        it.set(&this, "_stop", Value::Bool(true))?;
        Ok(Value::Undefined)
    });
    def(it, p, "stopImmediatePropagation", 0, |it, this, _, _| {
        it.set(&this, "_stop", Value::Bool(true))?;
        Ok(Value::Undefined)
    });
}

/// The parts of a URL for `location`.
fn url_parts(url: &str) -> [(&'static str, String); 7] {
    let (protocol, rest) = match url.split_once("://") {
        Some((p, r)) => (format!("{p}:"), r),
        None => (String::from("about:"), url.trim_start_matches("about:")),
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (path, hash) = match path.find('#') {
        Some(i) => (&path[..i], &path[i..]),
        None => (path, ""),
    };
    let (pathname, search) = match path.find('?') {
        Some(i) => (&path[..i], &path[i..]),
        None => (path, ""),
    };
    let hostname = hostport.rsplit_once(':').map(|(h, _)| h).unwrap_or(hostport);
    [
        ("href", String::from(url)),
        ("protocol", protocol.clone()),
        ("host", String::from(hostport)),
        ("hostname", String::from(hostname)),
        ("pathname", String::from(pathname)),
        ("search", String::from(search)),
        ("hash", String::from(hash)),
    ]
}

fn install_window(it: &mut Interp) {
    let g = it.global;
    def(it, g, "alert", 1, |it, _, a, _| {
        let m = if a.is_empty() { String::new() } else { it.to_display_string(&a[0]) };
        let d = dom(it);
        if d.alerts.len() < 100 {
            d.alerts.push(m);
        }
        Ok(Value::Undefined)
    });
    def(it, g, "confirm", 1, |_, _, _, _| Ok(Value::Bool(false)));
    def(it, g, "prompt", 1, |_, _, _, _| Ok(Value::Null));
    def(it, g, "scrollTo", 2, |_, _, _, _| Ok(Value::Undefined));
    def(it, g, "scrollBy", 2, |_, _, _, _| Ok(Value::Undefined));
    def(it, g, "matchMedia", 1, |it, _, a, _| {
        let q = it.to_display_string(&arg(&a, 0));
        let o = it.new_object()?;
        it.put(o, "media", Value::str(&q));
        it.put(o, "matches", Value::Bool(false));
        it.method(o, "addEventListener", 2, |_, _, _, _| Ok(Value::Undefined));
        it.method(o, "addListener", 1, |_, _, _, _| Ok(Value::Undefined));
        Ok(Value::Obj(o))
    });
    def(it, g, "getComputedStyle", 1, |it, _, a, _| {
        let s = it.get(&arg(&a, 0), "style")?;
        Ok(s)
    });
    acc(it, g, "innerWidth", |it, _, _, _| Ok(Value::Num(dom(it).viewport.0 as f64)), None);
    acc(it, g, "innerHeight", |it, _, _, _| Ok(Value::Num(dom(it).viewport.1 as f64)), None);
    it.define(g, "devicePixelRatio", Value::Num(1.0));
    it.define(g, "scrollX", Value::Num(0.0));
    it.define(g, "scrollY", Value::Num(0.0));
    it.define(g, "pageYOffset", Value::Num(0.0));
    // location: parts of the URL; setting href (or assign()) navigates.
    acc(
        it,
        g,
        "location",
        |it, _, _, _| {
            let url = dom(it).url.clone();
            let o = it.new_object()?;
            for (k, v) in url_parts(&url) {
                it.put(o, k, Value::str(&v));
            }
            let origin = format!("{}//{}", url_parts(&url)[1].1, url_parts(&url)[2].1);
            it.put(o, "origin", Value::str(&origin));
            let nav: NativeFn = |it, _, a, _| {
                let u = it.to_display_string(&arg(&a, 0));
                dom(it).navigate = Some(u);
                Ok(Value::Undefined)
            };
            for name in ["assign", "replace"] {
                let f = it.native(name, 1, nav, Value::Undefined)?;
                it.define(o, name, Value::Obj(f));
            }
            it.method(o, "reload", 0, |it, _, _, _| {
                let u = dom(it).url.clone();
                dom(it).navigate = Some(u);
                Ok(Value::Undefined)
            });
            it.method(o, "toString", 0, |it, _, _, _| Ok(Value::str(&dom(it).url.clone())));
            it.accessor(o, "href", |it, _, _, _| Ok(Value::str(&dom(it).url.clone())), Some(nav));
            Ok(Value::Obj(o))
        },
        Some(|it, _, a, _| {
            let u = it.to_display_string(&arg(&a, 0));
            dom(it).navigate = Some(u);
            Ok(Value::Undefined)
        }),
    );
    let nav = it.new_object().expect("startup");
    it.put(nav, "userAgent", Value::str("Mozilla/5.0 (Ochre OS) OchreBrowser/1.0"));
    it.put(nav, "language", Value::str("th-TH"));
    let langs = it.new_array(vec![Value::str("th-TH"), Value::str("en")]).expect("startup");
    it.put(nav, "languages", langs);
    it.put(nav, "onLine", Value::Bool(true));
    it.put(nav, "cookieEnabled", Value::Bool(false));
    it.define(g, "navigator", Value::Obj(nav));
    let hist = it.new_object().expect("startup");
    it.method(hist, "pushState", 3, |_, _, _, _| Ok(Value::Undefined));
    it.method(hist, "replaceState", 3, |_, _, _, _| Ok(Value::Undefined));
    it.method(hist, "back", 0, |_, _, _, _| Ok(Value::Undefined));
    it.put(hist, "length", Value::Num(1.0));
    it.define(g, "history", Value::Obj(hist));
    // localStorage / sessionStorage: kept for the page's lifetime only.
    let st = it.new_object().expect("startup");
    it.method(st, "getItem", 1, |it, _, a, _| {
        let k = it.to_display_string(&arg(&a, 0));
        Ok(dom(it).storage.iter().find(|(x, _)| *x == k).map(|(_, v)| Value::str(v)).unwrap_or(Value::Null))
    });
    it.method(st, "setItem", 2, |it, _, a, _| {
        let k = it.to_display_string(&arg(&a, 0));
        let v = it.to_display_string(&arg(&a, 1));
        let d = dom(it);
        let used: usize = d.storage.iter().filter(|(x, _)| *x != k).map(|(x, y)| x.len() + y.len()).sum();
        if used + k.len() + v.len() > MAX_STORAGE {
            let p = it.protos.error;
            return Err(Ctl::Throw(it.make_error(p, "QuotaExceededError: storage is full")));
        }
        let d = dom(it);
        match d.storage.iter_mut().find(|(x, _)| *x == k) {
            Some(e) => e.1 = v,
            None => d.storage.push((k, v)),
        }
        Ok(Value::Undefined)
    });
    it.method(st, "removeItem", 1, |it, _, a, _| {
        let k = it.to_display_string(&arg(&a, 0));
        dom(it).storage.retain(|(x, _)| *x != k);
        Ok(Value::Undefined)
    });
    it.method(st, "clear", 0, |it, _, _, _| {
        dom(it).storage.clear();
        Ok(Value::Undefined)
    });
    it.method(st, "key", 1, |it, _, a, _| {
        let i = it.to_number(&arg(&a, 0))? as usize;
        Ok(dom(it).storage.get(i).map(|(k, _)| Value::str(k)).unwrap_or(Value::Null))
    });
    it.accessor(st, "length", |it, _, _, _| Ok(Value::Num(dom(it).storage.len() as f64)), None);
    it.define(g, "localStorage", Value::Obj(st));
    it.define(g, "sessionStorage", Value::Obj(st));
    let _ = Rc::<str>::from("");
    let _ = Slot::Data { v: Value::Undefined, enumerable: false, writable: false };
}
