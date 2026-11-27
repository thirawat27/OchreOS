//! The standard library: Object, Function, Array, String, Number, Boolean,
//! Math, JSON, Date, RegExp, Map, Set, Promise, errors, console, timers and
//! the global functions.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::interp::*;
use crate::regex::Regex;
use crate::value::*;

type R = Res;

fn arg(a: &[Value], i: usize) -> Value {
    a.get(i).cloned().unwrap_or(Value::Undefined)
}

pub fn pow(x: f64, y: f64) -> f64 {
    if y.is_nan() || ((x == 1.0 || x == -1.0) && y.is_infinite()) {
        return f64::NAN;
    }
    cmath::pow(x, y)
}

/// ToIntegerOrInfinity.
fn to_int(it: &mut Interp, v: &Value) -> Result<f64, Ctl> {
    let x = it.to_number(v)?;
    Ok(if x.is_nan() { 0.0 } else { trunc(x) })
}

/// A relative index (negative counts from the end) clamped to 0..=len.
fn rel(it: &mut Interp, v: &Value, len: usize, default: usize) -> Result<usize, Ctl> {
    if matches!(v, Value::Undefined) {
        return Ok(default);
    }
    let x = to_int(it, v)?;
    Ok(if x < 0.0 { (len as f64 + x).max(0.0) as usize } else { x.min(len as f64) as usize })
}

fn str_arg(it: &mut Interp, a: &[Value], i: usize) -> Result<Rc<str>, Ctl> {
    let v = arg(a, i);
    it.to_string(&v)
}

fn this_str(it: &mut Interp, this: &Value) -> Result<Rc<str>, Ctl> {
    if this.is_nullish() {
        return Err(it.type_error("String.prototype method called on null or undefined"));
    }
    it.to_string(this)
}

/// The elements of `this` when it is an array (a copy).
fn this_vec(it: &mut Interp, this: &Value) -> Result<(ObjId, Vec<Value>), Ctl> {
    let id = it.to_object(this)?;
    match &it.obj(id).kind {
        Kind::Array(v) => Ok((id, v.clone())),
        _ => {
            // Array-likes: length and indices.
            let len = it.get(this, "length")?;
            let n = (to_int(it, &len)?.max(0.0) as usize).min(MAX_ARRAY);
            let mut out = Vec::with_capacity(n.min(4096));
            for i in 0..n {
                out.push(it.get(this, &format!("{i}"))?);
            }
            Ok((id, out))
        }
    }
}

fn set_vec(it: &mut Interp, id: ObjId, v: Vec<Value>) {
    if let Kind::Array(a) = &mut it.obj_mut(id).kind {
        *a = v;
    }
}

fn callback(it: &mut Interp, f: &Value, what: &str) -> Result<(), Ctl> {
    if it.is_callable(f) { Ok(()) } else { Err(it.type_error(&format!("{what}: callback is not a function"))) }
}

fn global_fn(it: &mut Interp, name: &str, len: usize, f: NativeFn) {
    let g = it.global;
    it.method(g, name, len, f);
}

/// A constructor function with its prototype object.
fn class(it: &mut Interp, name: &str, len: usize, f: NativeFn, proto: ObjId) -> ObjId {
    let c = it.native(name, len, f, Value::Undefined).expect("startup");
    it.obj_mut(c).props.set(Rc::from("prototype"), Slot::Data { v: Value::Obj(proto), enumerable: false, writable: false });
    it.define(proto, "constructor", Value::Obj(c));
    let g = it.global;
    it.define(g, name, Value::Obj(c));
    c
}

pub fn install(it: &mut Interp) {
    let op = it.protos.object;
    let fp = it.protos.function;
    let mk = |it: &mut Interp, kind: Kind| it.alloc(kind, Some(op)).expect("startup");
    it.protos.array = mk(it, Kind::Array(Vec::new()));
    it.protos.string = mk(it, Kind::Prim(Value::str("")));
    it.protos.number = mk(it, Kind::Prim(Value::Num(0.0)));
    it.protos.boolean = mk(it, Kind::Prim(Value::Bool(false)));
    it.protos.error = mk(it, Kind::Ordinary);
    it.protos.date = mk(it, Kind::Ordinary);
    it.protos.regexp = mk(it, Kind::Ordinary);
    it.protos.map = mk(it, Kind::Ordinary);
    it.protos.set = mk(it, Kind::Ordinary);
    it.protos.promise = mk(it, Kind::Ordinary);
    let ep = it.protos.error;
    let sub = |it: &mut Interp| it.alloc(Kind::Ordinary, Some(ep)).expect("startup");
    it.protos.type_error = sub(it);
    it.protos.range_error = sub(it);
    it.protos.reference_error = sub(it);
    it.protos.syntax_error = sub(it);
    let g = it.global;
    it.define(g, "globalThis", Value::Obj(g));
    it.define(g, "window", Value::Obj(g));
    it.define(g, "self", Value::Obj(g));
    it.define(g, "NaN", Value::Num(f64::NAN));
    it.define(g, "Infinity", Value::Num(f64::INFINITY));
    it.define(g, "undefined", Value::Undefined);

    install_object(it, op);
    install_function(it, fp);
    install_array(it);
    install_string(it);
    install_number(it);
    install_errors(it);
    install_math(it);
    install_json(it);
    install_date(it);
    install_regexp(it);
    install_collections(it);
    install_promise(it);
    install_globals(it);
}

// ---- Object -------------------------------------------------------------------------

fn install_object(it: &mut Interp, op: ObjId) {
    let c = class(
        it,
        "Object",
        1,
        |it, _, a, _| {
            let v = arg(&a, 0);
            if v.is_nullish() { Ok(Value::Obj(it.new_object()?)) } else { Ok(Value::Obj(it.to_object(&v)?)) }
        },
        op,
    );
    it.method(c, "keys", 1, |it, _, a, _| {
        let id = it.to_object(&arg(&a, 0))?;
        let keys = it.own_keys(id).into_iter().map(Value::Str).collect();
        it.new_array(keys)
    });
    it.method(c, "values", 1, |it, _, a, _| {
        let v = arg(&a, 0);
        let id = it.to_object(&v)?;
        let mut out = Vec::new();
        for k in it.own_keys(id) {
            out.push(it.get(&Value::Obj(id), &k)?);
        }
        it.new_array(out)
    });
    it.method(c, "entries", 1, |it, _, a, _| {
        let id = it.to_object(&arg(&a, 0))?;
        let mut out = Vec::new();
        for k in it.own_keys(id) {
            let v = it.get(&Value::Obj(id), &k)?;
            out.push(it.new_array(vec![Value::Str(k), v])?);
        }
        it.new_array(out)
    });
    it.method(c, "fromEntries", 1, |it, _, a, _| {
        let o = it.new_object()?;
        for e in it.iterate(&arg(&a, 0))? {
            let k = it.get(&e, "0")?;
            let v = it.get(&e, "1")?;
            let k = it.key(&k)?;
            it.put(o, &k, v);
        }
        Ok(Value::Obj(o))
    });
    it.method(c, "assign", 2, |it, _, a, _| {
        let t = arg(&a, 0);
        let tid = it.to_object(&t)?;
        for src in a.iter().skip(1) {
            if let Value::Obj(s) = src {
                for k in it.own_keys(*s) {
                    let v = it.get(src, &k)?;
                    it.set(&Value::Obj(tid), &k, v)?;
                }
            }
        }
        Ok(Value::Obj(tid))
    });
    it.method(c, "create", 2, |it, _, a, _| {
        let proto = match arg(&a, 0) {
            Value::Obj(p) => Some(p),
            Value::Null => None,
            _ => return Err(it.type_error("Object prototype may only be an Object or null")),
        };
        let o = it.alloc(Kind::Ordinary, proto)?;
        if let Value::Obj(props) = arg(&a, 1) {
            define_props(it, o, props)?;
        }
        Ok(Value::Obj(o))
    });
    it.method(c, "getPrototypeOf", 1, |it, _, a, _| {
        let id = it.to_object(&arg(&a, 0))?;
        Ok(it.obj(id).proto.map(Value::Obj).unwrap_or(Value::Null))
    });
    it.method(c, "setPrototypeOf", 2, |it, _, a, _| {
        let o = arg(&a, 0);
        if let Value::Obj(id) = o {
            let p = match arg(&a, 1) {
                Value::Obj(p) => Some(p),
                Value::Null => None,
                _ => return Err(it.type_error("Object prototype may only be an Object or null")),
            };
            // Refuse cycles.
            let mut cur = p;
            while let Some(c) = cur {
                if c == id {
                    return Err(it.type_error("cyclic prototype chain"));
                }
                cur = it.obj(c).proto;
            }
            it.obj_mut(id).proto = p;
        }
        Ok(o)
    });
    it.method(c, "defineProperty", 3, |it, _, a, _| {
        let Value::Obj(id) = arg(&a, 0) else { return Err(it.type_error("Object.defineProperty called on non-object")) };
        let k = it.key(&arg(&a, 1))?;
        let Value::Obj(d) = arg(&a, 2) else { return Err(it.type_error("property description must be an object")) };
        define_one(it, id, &k, d)?;
        Ok(Value::Obj(id))
    });
    it.method(c, "defineProperties", 2, |it, _, a, _| {
        let Value::Obj(id) = arg(&a, 0) else { return Err(it.type_error("Object.defineProperties called on non-object")) };
        if let Value::Obj(props) = arg(&a, 1) {
            define_props(it, id, props)?;
        }
        Ok(Value::Obj(id))
    });
    it.method(c, "getOwnPropertyNames", 1, |it, _, a, _| {
        let id = it.to_object(&arg(&a, 0))?;
        let mut keys: Vec<Value> = it.own_keys(id).into_iter().map(Value::Str).collect();
        let hidden: Vec<Rc<str>> = it.obj(id).props.iter().map(|(k, _)| k.clone()).collect();
        for k in hidden {
            if !keys.iter().any(|x| matches!(x, Value::Str(s) if *s == k)) {
                keys.push(Value::Str(k));
            }
        }
        it.new_array(keys)
    });
    it.method(c, "getOwnPropertyDescriptor", 2, |it, _, a, _| {
        let id = it.to_object(&arg(&a, 0))?;
        let k = it.key(&arg(&a, 1))?;
        let Some(slot) = it.own(id, &k) else { return Ok(Value::Undefined) };
        let d = it.new_object()?;
        match slot {
            Slot::Data { v, enumerable, writable } => {
                it.put(d, "value", v);
                it.put(d, "writable", Value::Bool(writable));
                it.put(d, "enumerable", Value::Bool(enumerable));
            }
            Slot::Accessor { get, set, enumerable } => {
                it.put(d, "get", get.map(Value::Obj).unwrap_or(Value::Undefined));
                it.put(d, "set", set.map(Value::Obj).unwrap_or(Value::Undefined));
                it.put(d, "enumerable", Value::Bool(enumerable));
            }
        }
        it.put(d, "configurable", Value::Bool(true));
        Ok(Value::Obj(d))
    });
    let freeze: NativeFn = |it, _, a, _| {
        let v = arg(&a, 0);
        if let Value::Obj(id) = v {
            let o = it.obj_mut(id);
            o.extensible = false;
            let keys: Vec<Rc<str>> = o.props.iter().map(|(k, _)| k.clone()).collect();
            for k in keys {
                if let Some(Slot::Data { v, enumerable, .. }) = o.props.get(&k).cloned() {
                    o.props.set(k, Slot::Data { v, enumerable, writable: false });
                }
            }
        }
        Ok(v)
    };
    it.method(c, "freeze", 1, freeze);
    it.method(c, "seal", 1, |it, _, a, _| {
        let v = arg(&a, 0);
        if let Value::Obj(id) = v {
            it.obj_mut(id).extensible = false;
        }
        Ok(v)
    });
    it.method(c, "preventExtensions", 1, |it, _, a, _| {
        let v = arg(&a, 0);
        if let Value::Obj(id) = v {
            it.obj_mut(id).extensible = false;
        }
        Ok(v)
    });
    it.method(c, "isFrozen", 1, |it, _, a, _| {
        Ok(Value::Bool(matches!(arg(&a, 0), Value::Obj(id) if !it.obj(id).extensible) || !matches!(arg(&a, 0), Value::Obj(_))))
    });
    it.method(c, "isExtensible", 1, |it, _, a, _| Ok(Value::Bool(matches!(arg(&a, 0), Value::Obj(id) if it.obj(id).extensible))));
    it.method(c, "is", 2, |_, _, a, _| {
        let (x, y) = (arg(&a, 0), arg(&a, 1));
        Ok(Value::Bool(match (&x, &y) {
            (Value::Num(p), Value::Num(q)) => (p.is_nan() && q.is_nan()) || (p == q && p.is_sign_negative() == q.is_sign_negative()),
            _ => x.strict_eq(&y),
        }))
    });

    it.method(op, "hasOwnProperty", 1, |it, this, a, _| {
        let id = it.to_object(&this)?;
        let k = it.key(&arg(&a, 0))?;
        Ok(Value::Bool(it.own(id, &k).is_some()))
    });
    it.method(op, "isPrototypeOf", 1, |it, this, a, _| {
        let (Value::Obj(p), Value::Obj(o)) = (this, arg(&a, 0)) else { return Ok(Value::Bool(false)) };
        let mut cur = it.obj(o).proto;
        while let Some(c) = cur {
            if c == p {
                return Ok(Value::Bool(true));
            }
            cur = it.obj(c).proto;
        }
        Ok(Value::Bool(false))
    });
    it.method(op, "propertyIsEnumerable", 1, |it, this, a, _| {
        let id = it.to_object(&this)?;
        let k = it.key(&arg(&a, 0))?;
        Ok(Value::Bool(it.own_keys(id).contains(&k)))
    });
    it.method(op, "toString", 0, |it, this, _, _| {
        let t = match &this {
            Value::Undefined => "Undefined",
            Value::Null => "Null",
            Value::Obj(id) => match &it.obj(*id).kind {
                Kind::Array(_) => "Array",
                Kind::Func(_) | Kind::Native(..) | Kind::Bound(..) => "Function",
                Kind::Error => "Error",
                Kind::Date(_) => "Date",
                Kind::RegExp(_) => "RegExp",
                Kind::Map(_) => "Map",
                Kind::Set(_) => "Set",
                Kind::Promise(_) => "Promise",
                _ => "Object",
            },
            Value::Str(_) => "String",
            Value::Num(_) => "Number",
            Value::Bool(_) => "Boolean",
        };
        Ok(Value::str(&format!("[object {t}]")))
    });
    it.method(op, "toLocaleString", 0, |it, this, _, _| {
        let s = it.to_string(&this)?;
        Ok(Value::Str(s))
    });
    it.method(op, "valueOf", 0, |_, this, _, _| Ok(this));
}

fn define_one(it: &mut Interp, id: ObjId, k: &str, d: ObjId) -> Result<(), Ctl> {
    let dv = Value::Obj(d);
    let get = it.get(&dv, "get")?;
    let set = it.get(&dv, "set")?;
    let enumerable = it.get(&dv, "enumerable")?.truthy();
    if it.is_callable(&get) || it.is_callable(&set) {
        it.obj_mut(id).props.set(Rc::from(k), Slot::Accessor { get: get.as_obj(), set: set.as_obj(), enumerable });
    } else {
        let v = it.get(&dv, "value")?;
        let writable = it.get(&dv, "writable")?.truthy();
        if let Kind::Array(_) = it.obj(id).kind {
            return it.set(&Value::Obj(id), k, v);
        }
        it.obj_mut(id).props.set(Rc::from(k), Slot::Data { v, enumerable, writable });
    }
    Ok(())
}

fn define_props(it: &mut Interp, id: ObjId, props: ObjId) -> Result<(), Ctl> {
    for k in it.own_keys(props) {
        if let Value::Obj(d) = it.get(&Value::Obj(props), &k)? {
            define_one(it, id, &k, d)?;
        }
    }
    Ok(())
}

// ---- Function -----------------------------------------------------------------------

fn install_function(it: &mut Interp, fp: ObjId) {
    class(it, "Function", 1, |it, _, _, _| Err(it.type_error("creating functions from strings is not supported")), fp);
    it.method(fp, "call", 1, |it, this, a, _| {
        let t = arg(&a, 0);
        it.call(&this, t, a.get(1..).map(|s| s.to_vec()).unwrap_or_default())
    });
    it.method(fp, "apply", 2, |it, this, a, _| {
        let t = arg(&a, 0);
        let args = match arg(&a, 1) {
            Value::Undefined | Value::Null => Vec::new(),
            v => it.iterate(&v)?,
        };
        it.call(&this, t, args)
    });
    it.method(fp, "bind", 1, |it, this, a, _| {
        if !it.is_callable(&this) {
            return Err(it.type_error("Bind must be called on a function"));
        }
        let t = arg(&a, 0);
        let fp = it.protos.function;
        let name = it.get(&this, "name")?;
        let name = it.to_string(&name)?;
        let id = it.alloc(Kind::Bound(this, t, a.get(1..).map(|s| s.to_vec()).unwrap_or_default()), Some(fp))?;
        it.obj_mut(id).props.set(Rc::from("name"), Slot::Data { v: Value::str(&format!("bound {name}")), enumerable: false, writable: false });
        Ok(Value::Obj(id))
    });
    it.method(fp, "toString", 0, |it, this, _, _| {
        let name = it.get(&this, "name")?;
        let name = it.to_string(&name)?;
        Ok(Value::str(&format!("function {name}() {{ [code] }}")))
    });
}

// ---- Array --------------------------------------------------------------------------

fn install_array(it: &mut Interp) {
    let ap = it.protos.array;
    let c = class(
        it,
        "Array",
        1,
        |it, this, a, call| {
            let items = if a.len() == 1
                && let Value::Num(n) = a[0]
            {
                if n < 0.0 || !is_int(n) || n > MAX_ARRAY as f64 {
                    return Err(it.range_error("invalid array length"));
                }
                vec![Value::Undefined; n as usize]
            } else {
                a
            };
            if call.is_new
                && let Value::Obj(id) = this
            {
                it.obj_mut(id).kind = Kind::Array(items);
                return Ok(this);
            }
            it.new_array(items)
        },
        ap,
    );
    it.method(c, "isArray", 1, |it, _, a, _| Ok(Value::Bool(matches!(arg(&a, 0), Value::Obj(id) if matches!(it.obj(id).kind, Kind::Array(_))))));
    it.method(c, "of", 0, |it, _, a, _| it.new_array(a));
    it.method(c, "from", 1, |it, _, a, _| {
        let src = arg(&a, 0);
        if src.is_nullish() {
            return Err(it.type_error("Array.from of undefined or null"));
        }
        let mut items = if let Value::Obj(_) = &src {
            if it.get(&src, "length")?.is_nullish() && !matches!(it.obj(src.as_obj().unwrap()).kind, Kind::Map(_) | Kind::Set(_)) {
                Vec::new()
            } else {
                it.iterate(&src)?
            }
        } else {
            it.iterate(&src)?
        };
        let f = arg(&a, 1);
        if !f.is_nullish() {
            callback(it, &f, "Array.from")?;
            for (i, x) in items.iter_mut().enumerate() {
                *x = it.call(&f, Value::Undefined, vec![x.clone(), Value::Num(i as f64)])?;
            }
        }
        it.new_array(items)
    });

    it.method(ap, "push", 1, |it, this, a, _| {
        let id = it.to_object(&this)?;
        let Kind::Array(v) = &mut it.obj_mut(id).kind else { return Err(it.type_error("push on a non-array")) };
        if v.len() + a.len() > MAX_ARRAY {
            return Err(it.range_error("array too large"));
        }
        v.extend(a);
        Ok(Value::Num(v.len() as f64))
    });
    it.method(ap, "pop", 0, |it, this, _, _| {
        let id = it.to_object(&this)?;
        match &mut it.obj_mut(id).kind {
            Kind::Array(v) => Ok(v.pop().unwrap_or(Value::Undefined)),
            _ => Ok(Value::Undefined),
        }
    });
    it.method(ap, "shift", 0, |it, this, _, _| {
        let id = it.to_object(&this)?;
        match &mut it.obj_mut(id).kind {
            Kind::Array(v) if !v.is_empty() => Ok(v.remove(0)),
            _ => Ok(Value::Undefined),
        }
    });
    it.method(ap, "unshift", 1, |it, this, a, _| {
        let id = it.to_object(&this)?;
        let Kind::Array(v) = &mut it.obj_mut(id).kind else { return Err(it.type_error("unshift on a non-array")) };
        if v.len() + a.len() > MAX_ARRAY {
            return Err(it.range_error("array too large"));
        }
        v.splice(0..0, a);
        Ok(Value::Num(v.len() as f64))
    });
    it.method(ap, "slice", 2, |it, this, a, _| {
        let (_, v) = this_vec(it, &this)?;
        let s = rel(it, &arg(&a, 0), v.len(), 0)?;
        let e = rel(it, &arg(&a, 1), v.len(), v.len())?;
        it.new_array(if s < e { v[s..e].to_vec() } else { Vec::new() })
    });
    it.method(ap, "splice", 2, |it, this, a, _| {
        let (id, mut v) = this_vec(it, &this)?;
        let s = rel(it, &arg(&a, 0), v.len(), 0)?;
        let del = if a.len() < 2 { v.len() - s } else { (to_int(it, &a[1])?.max(0.0) as usize).min(v.len() - s) };
        let removed: Vec<Value> = v.splice(s..s + del, a.get(2..).map(|x| x.to_vec()).unwrap_or_default()).collect();
        set_vec(it, id, v);
        it.new_array(removed)
    });
    it.method(ap, "concat", 1, |it, this, a, _| {
        let (_, mut v) = this_vec(it, &this)?;
        for x in a {
            match &x {
                Value::Obj(id) if matches!(it.obj(*id).kind, Kind::Array(_)) => {
                    let (_, w) = this_vec(it, &x)?;
                    v.extend(w);
                }
                _ => v.push(x),
            }
            if v.len() > MAX_ARRAY {
                return Err(it.range_error("array too large"));
            }
        }
        it.new_array(v)
    });
    it.method(ap, "join", 1, |it, this, a, _| {
        let (_, v) = this_vec(it, &this)?;
        let sep = match arg(&a, 0) {
            Value::Undefined => Rc::from(","),
            s => it.to_string(&s)?,
        };
        let mut out = String::new();
        for (i, x) in v.iter().enumerate() {
            if i > 0 {
                out.push_str(&sep);
            }
            if !x.is_nullish() {
                out.push_str(&it.to_string(x)?);
            }
            if out.len() > MAX_STRING {
                return Err(it.range_error("string too long"));
            }
        }
        Ok(Value::str(&out))
    });
    it.method(ap, "toString", 0, |it, this, _, _| {
        let j = it.get(&this, "join")?;
        it.call(&j, this, Vec::new())
    });
    it.method(ap, "reverse", 0, |it, this, _, _| {
        let id = it.to_object(&this)?;
        if let Kind::Array(v) = &mut it.obj_mut(id).kind {
            v.reverse();
        }
        Ok(this)
    });
    it.method(ap, "indexOf", 1, |it, this, a, _| {
        let (_, v) = this_vec(it, &this)?;
        let from = rel(it, &arg(&a, 1), v.len(), 0)?;
        let x = arg(&a, 0);
        Ok(Value::Num(v.iter().skip(from).position(|y| y.strict_eq(&x)).map(|i| (i + from) as f64).unwrap_or(-1.0)))
    });
    it.method(ap, "lastIndexOf", 1, |it, this, a, _| {
        let (_, v) = this_vec(it, &this)?;
        let x = arg(&a, 0);
        Ok(Value::Num(v.iter().rposition(|y| y.strict_eq(&x)).map(|i| i as f64).unwrap_or(-1.0)))
    });
    it.method(ap, "includes", 1, |it, this, a, _| {
        let (_, v) = this_vec(it, &this)?;
        let x = arg(&a, 0);
        Ok(Value::Bool(v.iter().any(|y| y.same_value_zero(&x))))
    });
    it.method(ap, "at", 1, |it, this, a, _| {
        let (_, v) = this_vec(it, &this)?;
        let i = to_int(it, &arg(&a, 0))?;
        let i = if i < 0.0 { v.len() as f64 + i } else { i };
        Ok(if i >= 0.0 && (i as usize) < v.len() { v[i as usize].clone() } else { Value::Undefined })
    });
    it.method(ap, "fill", 1, |it, this, a, _| {
        let (id, mut v) = this_vec(it, &this)?;
        let s = rel(it, &arg(&a, 1), v.len(), 0)?;
        let e = rel(it, &arg(&a, 2), v.len(), v.len())?;
        for x in v.iter_mut().take(e).skip(s) {
            *x = arg(&a, 0);
        }
        set_vec(it, id, v);
        Ok(this)
    });
    it.method(ap, "keys", 0, |it, this, _, _| {
        let (_, v) = this_vec(it, &this)?;
        it.new_array((0..v.len()).map(|i| Value::Num(i as f64)).collect())
    });
    it.method(ap, "values", 0, |it, this, _, _| {
        let (_, v) = this_vec(it, &this)?;
        it.new_array(v)
    });
    it.method(ap, "entries", 0, |it, this, _, _| {
        let (_, v) = this_vec(it, &this)?;
        let mut out = Vec::new();
        for (i, x) in v.into_iter().enumerate() {
            out.push(it.new_array(vec![Value::Num(i as f64), x])?);
        }
        it.new_array(out)
    });
    it.method(ap, "flat", 0, |it, this, a, _| {
        let depth = match arg(&a, 0) {
            Value::Undefined => 1.0,
            d => to_int(it, &d)?,
        };
        let (_, v) = this_vec(it, &this)?;
        fn flat(it: &mut Interp, v: Vec<Value>, d: f64, out: &mut Vec<Value>) -> Result<(), Ctl> {
            for x in v {
                if d >= 1.0
                    && let Value::Obj(id) = &x
                    && let Kind::Array(w) = &it.obj(*id).kind
                {
                    let w = w.clone();
                    flat(it, w, d - 1.0, out)?;
                    continue;
                }
                out.push(x);
                if out.len() > MAX_ARRAY {
                    return Err(it.range_error("array too large"));
                }
            }
            Ok(())
        }
        let mut out = Vec::new();
        flat(it, v, depth.min(100.0), &mut out)?;
        it.new_array(out)
    });
    // Iteration methods: (callback(value, index, array), thisArg).
    macro_rules! iter_method {
        ($name:expr, $body:expr) => {
            it.method(ap, $name, 1, |it, this, a, _| {
                let (_, v) = this_vec(it, &this)?;
                let f = arg(&a, 0);
                callback(it, &f, $name)?;
                let t = arg(&a, 1);
                let body: fn(&mut Interp, &Value, &Value, &Value, Vec<Value>) -> Res = $body;
                body(it, &this, &f, &t, v)
            });
        };
    }
    iter_method!("forEach", |it, this, f, t, v| {
        for (i, x) in v.into_iter().enumerate() {
            it.call(f, t.clone(), vec![x, Value::Num(i as f64), this.clone()])?;
        }
        Ok(Value::Undefined)
    });
    iter_method!("map", |it, this, f, t, v| {
        let mut out = Vec::with_capacity(v.len());
        for (i, x) in v.into_iter().enumerate() {
            out.push(it.call(f, t.clone(), vec![x, Value::Num(i as f64), this.clone()])?);
        }
        it.new_array(out)
    });
    iter_method!("filter", |it, this, f, t, v| {
        let mut out = Vec::new();
        for (i, x) in v.into_iter().enumerate() {
            if it.call(f, t.clone(), vec![x.clone(), Value::Num(i as f64), this.clone()])?.truthy() {
                out.push(x);
            }
        }
        it.new_array(out)
    });
    iter_method!("find", |it, this, f, t, v| {
        for (i, x) in v.into_iter().enumerate() {
            if it.call(f, t.clone(), vec![x.clone(), Value::Num(i as f64), this.clone()])?.truthy() {
                return Ok(x);
            }
        }
        Ok(Value::Undefined)
    });
    iter_method!("findIndex", |it, this, f, t, v| {
        for (i, x) in v.into_iter().enumerate() {
            if it.call(f, t.clone(), vec![x, Value::Num(i as f64), this.clone()])?.truthy() {
                return Ok(Value::Num(i as f64));
            }
        }
        Ok(Value::Num(-1.0))
    });
    iter_method!("findLast", |it, this, f, t, v| {
        for (i, x) in v.into_iter().enumerate().rev() {
            if it.call(f, t.clone(), vec![x.clone(), Value::Num(i as f64), this.clone()])?.truthy() {
                return Ok(x);
            }
        }
        Ok(Value::Undefined)
    });
    iter_method!("some", |it, this, f, t, v| {
        for (i, x) in v.into_iter().enumerate() {
            if it.call(f, t.clone(), vec![x, Value::Num(i as f64), this.clone()])?.truthy() {
                return Ok(Value::Bool(true));
            }
        }
        Ok(Value::Bool(false))
    });
    iter_method!("every", |it, this, f, t, v| {
        for (i, x) in v.into_iter().enumerate() {
            if !it.call(f, t.clone(), vec![x, Value::Num(i as f64), this.clone()])?.truthy() {
                return Ok(Value::Bool(false));
            }
        }
        Ok(Value::Bool(true))
    });
    iter_method!("flatMap", |it, this, f, t, v| {
        let mut out = Vec::new();
        for (i, x) in v.into_iter().enumerate() {
            let r = it.call(f, t.clone(), vec![x, Value::Num(i as f64), this.clone()])?;
            match &r {
                Value::Obj(id) if matches!(it.obj(*id).kind, Kind::Array(_)) => {
                    let (_, w) = this_vec(it, &r)?;
                    out.extend(w);
                }
                _ => out.push(r),
            }
        }
        it.new_array(out)
    });
    let reduce: NativeFn = |it, this, a, call| {
        let (_, mut v) = this_vec(it, &this)?;
        let right = matches!(&call.data, Value::Bool(true));
        if right {
            v.reverse();
        }
        let f = arg(&a, 0);
        callback(it, &f, "reduce")?;
        let n = v.len();
        let mut iter = v.into_iter().enumerate();
        let mut acc = if a.len() >= 2 {
            a[1].clone()
        } else {
            match iter.next() {
                Some((_, x)) => x,
                None => return Err(it.type_error("reduce of empty array with no initial value")),
            }
        };
        for (i, x) in iter {
            let idx = if right { n - 1 - i } else { i };
            acc = it.call(&f, Value::Undefined, vec![acc, x, Value::Num(idx as f64), this.clone()])?;
        }
        Ok(acc)
    };
    let r = it.native("reduce", 1, reduce, Value::Bool(false)).expect("startup");
    it.define(ap, "reduce", Value::Obj(r));
    let rr = it.native("reduceRight", 1, reduce, Value::Bool(true)).expect("startup");
    it.define(ap, "reduceRight", Value::Obj(rr));
    it.method(ap, "sort", 1, |it, this, a, _| {
        let (id, v) = this_vec(it, &this)?;
        let f = arg(&a, 0);
        if !f.is_nullish() {
            callback(it, &f, "sort")?;
        }
        // Merge sort (stable), comparing with the callback or as strings.
        let mut v = v;
        let mut err = None;
        let mut keys: Vec<Option<Rc<str>>> = Vec::new();
        if f.is_nullish() {
            for x in &v {
                keys.push(if matches!(x, Value::Undefined) { None } else { Some(it.to_string(x)?) });
            }
        }
        let mut idx: Vec<usize> = (0..v.len()).collect();
        let mut buf = idx.clone();
        let mut width = 1;
        let n = idx.len();
        while width < n {
            let mut i = 0;
            while i < n {
                let (l, m, r) = (i, (i + width).min(n), (i + 2 * width).min(n));
                let (mut p, mut q, mut k) = (l, m, l);
                while p < m && q < r {
                    let le = if err.is_some() {
                        true
                    } else if f.is_nullish() {
                        match (&keys[idx[p]], &keys[idx[q]]) {
                            (None, _) => false,
                            (_, None) => true,
                            (Some(x), Some(y)) => utf16(x) <= utf16(y),
                        }
                    } else {
                        match it.call(&f, Value::Undefined, vec![v[idx[q]].clone(), v[idx[p]].clone()]).and_then(|r| it.to_number(&r)) {
                            // NaN counts as equal (keeps the order).
                            Ok(c) => c >= 0.0 || c.is_nan(),
                            Err(e) => {
                                err = Some(e);
                                true
                            }
                        }
                    };
                    if le {
                        buf[k] = idx[p];
                        p += 1;
                    } else {
                        buf[k] = idx[q];
                        q += 1;
                    }
                    k += 1;
                }
                while p < m {
                    buf[k] = idx[p];
                    p += 1;
                    k += 1;
                }
                while q < r {
                    buf[k] = idx[q];
                    q += 1;
                    k += 1;
                }
                i += 2 * width;
            }
            core::mem::swap(&mut idx, &mut buf);
            width *= 2;
        }
        if let Some(e) = err {
            return Err(e);
        }
        let sorted: Vec<Value> = idx.iter().map(|&i| core::mem::replace(&mut v[i], Value::Undefined)).collect();
        set_vec(it, id, sorted);
        Ok(this)
    });
}

// ---- String -------------------------------------------------------------------------

fn install_string(it: &mut Interp) {
    let sp = it.protos.string;
    let c = class(
        it,
        "String",
        1,
        |it, this, a, call| {
            let s = if a.is_empty() { Rc::from("") } else { it.to_string(&a[0])? };
            if call.is_new
                && let Value::Obj(id) = this
            {
                it.obj_mut(id).kind = Kind::Prim(Value::Str(s));
                return Ok(this);
            }
            Ok(Value::Str(s))
        },
        sp,
    );
    it.method(c, "fromCharCode", 1, |it, _, a, _| {
        let mut units = Vec::new();
        for x in &a {
            units.push(to_uint32(it.to_number(x)?) as u16);
        }
        Ok(Value::str(&from_utf16(&units)))
    });
    it.method(c, "fromCodePoint", 1, |it, _, a, _| {
        let mut s = String::new();
        for x in &a {
            let n = it.to_number(x)?;
            match char::from_u32(n as u32).filter(|_| is_int(n) && n >= 0.0) {
                Some(ch) => s.push(ch),
                None => return Err(it.range_error("invalid code point")),
            }
        }
        Ok(Value::str(&s))
    });
    it.method(sp, "toString", 0, |it, this, _, _| match &this {
        Value::Str(_) => Ok(this),
        Value::Obj(id) => match &it.obj(*id).kind {
            Kind::Prim(Value::Str(s)) => Ok(Value::Str(s.clone())),
            _ => Err(it.type_error("String.prototype.toString requires a string")),
        },
        _ => Err(it.type_error("String.prototype.toString requires a string")),
    });
    it.method(sp, "valueOf", 0, |it, this, _, _| {
        let s = this_str(it, &this)?;
        Ok(Value::Str(s))
    });
    it.method(sp, "charAt", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let i = to_int(it, &arg(&a, 0))?;
        Ok(Value::str(&if i >= 0.0 { utf16_slice(&s, i as usize, i as usize + 1) } else { String::new() }))
    });
    it.method(sp, "charCodeAt", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let i = to_int(it, &arg(&a, 0))?;
        let u = utf16(&s);
        Ok(Value::Num(if i >= 0.0 && (i as usize) < u.len() { u[i as usize] as f64 } else { f64::NAN }))
    });
    it.method(sp, "codePointAt", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let i = to_int(it, &arg(&a, 0))?;
        let u = utf16(&s);
        if i < 0.0 || i as usize >= u.len() {
            return Ok(Value::Undefined);
        }
        let rest = from_utf16(&u[i as usize..]);
        Ok(Value::Num(rest.chars().next().map(|c| c as u32 as f64).unwrap_or(f64::NAN)))
    });
    it.method(sp, "at", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let len = utf16_len(&s) as f64;
        let i = to_int(it, &arg(&a, 0))?;
        let i = if i < 0.0 { len + i } else { i };
        Ok(if i >= 0.0 && i < len { Value::str(&utf16_slice(&s, i as usize, i as usize + 1)) } else { Value::Undefined })
    });
    it.method(sp, "indexOf", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let t = str_arg(it, &a, 0)?;
        let (su, tu) = (utf16(&s), utf16(&t));
        let from = rel(it, &arg(&a, 1), su.len(), 0)?.min(su.len());
        Ok(Value::Num(find_units(&su, &tu, from).map(|i| i as f64).unwrap_or(-1.0)))
    });
    it.method(sp, "lastIndexOf", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let t = str_arg(it, &a, 0)?;
        let (su, tu) = (utf16(&s), utf16(&t));
        if tu.len() > su.len() {
            return Ok(Value::Num(-1.0));
        }
        Ok(Value::Num((0..=su.len() - tu.len()).rev().find(|&i| su[i..i + tu.len()] == tu[..]).map(|i| i as f64).unwrap_or(-1.0)))
    });
    it.method(sp, "includes", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let t = str_arg(it, &a, 0)?;
        Ok(Value::Bool(s.contains(&*t)))
    });
    it.method(sp, "startsWith", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let t = str_arg(it, &a, 0)?;
        let su = utf16(&s);
        let from = rel(it, &arg(&a, 1), su.len(), 0)?;
        Ok(Value::Bool(su[from..].starts_with(&utf16(&t))))
    });
    it.method(sp, "endsWith", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let t = str_arg(it, &a, 0)?;
        let su = utf16(&s);
        let end = rel(it, &arg(&a, 1), su.len(), su.len())?;
        Ok(Value::Bool(su[..end].ends_with(&utf16(&t))))
    });
    it.method(sp, "slice", 2, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let len = utf16_len(&s);
        let st = rel(it, &arg(&a, 0), len, 0)?;
        let e = rel(it, &arg(&a, 1), len, len)?;
        Ok(Value::str(&if st < e { utf16_slice(&s, st, e) } else { String::new() }))
    });
    it.method(sp, "substring", 2, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let len = utf16_len(&s) as f64;
        let clamp = |x: f64| x.max(0.0).min(len) as usize;
        let st = clamp(to_int(it, &arg(&a, 0))?);
        let e = match arg(&a, 1) {
            Value::Undefined => len as usize,
            v => clamp(to_int(it, &v)?),
        };
        Ok(Value::str(&utf16_slice(&s, st.min(e), st.max(e))))
    });
    it.method(sp, "substr", 2, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let len = utf16_len(&s);
        let st = rel(it, &arg(&a, 0), len, 0)?;
        let n = match arg(&a, 1) {
            Value::Undefined => len,
            v => to_int(it, &v)?.max(0.0) as usize,
        };
        Ok(Value::str(&utf16_slice(&s, st, st.saturating_add(n))))
    });
    it.method(sp, "toUpperCase", 0, |it, this, _, _| Ok(Value::str(&this_str(it, &this)?.to_uppercase())));
    it.method(sp, "toLowerCase", 0, |it, this, _, _| Ok(Value::str(&this_str(it, &this)?.to_lowercase())));
    it.method(sp, "toLocaleUpperCase", 0, |it, this, _, _| Ok(Value::str(&this_str(it, &this)?.to_uppercase())));
    it.method(sp, "toLocaleLowerCase", 0, |it, this, _, _| Ok(Value::str(&this_str(it, &this)?.to_lowercase())));
    it.method(sp, "trim", 0, |it, this, _, _| Ok(Value::str(this_str(it, &this)?.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))));
    it.method(sp, "trimStart", 0, |it, this, _, _| Ok(Value::str(this_str(it, &this)?.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))));
    it.method(sp, "trimEnd", 0, |it, this, _, _| Ok(Value::str(this_str(it, &this)?.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))));
    it.method(sp, "normalize", 0, |it, this, _, _| Ok(Value::Str(this_str(it, &this)?)));
    it.method(sp, "concat", 1, |it, this, a, _| {
        let mut s = this_str(it, &this)?.to_string();
        for x in &a {
            s.push_str(&it.to_string(x)?);
        }
        Ok(Value::str(&s))
    });
    it.method(sp, "repeat", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let n = to_int(it, &arg(&a, 0))?;
        if n < 0.0 || n.is_infinite() || s.len() as f64 * n > MAX_STRING as f64 {
            return Err(it.range_error("invalid count value"));
        }
        Ok(Value::str(&s.repeat(n as usize)))
    });
    let pad: NativeFn = |it, this, a, call| {
        let s = this_str(it, &this)?;
        let target = to_int(it, &arg(&a, 0))?;
        if target > MAX_STRING as f64 {
            return Err(it.range_error("string too long"));
        }
        let fill = match arg(&a, 1) {
            Value::Undefined => Rc::from(" "),
            v => it.to_string(&v)?,
        };
        let len = utf16_len(&s);
        if target <= len as f64 || fill.is_empty() {
            return Ok(Value::Str(s));
        }
        let need = target as usize - len;
        let fu = utf16(&fill);
        let padding: Vec<u16> = fu.iter().cycle().take(need).copied().collect();
        let p = from_utf16(&padding);
        Ok(Value::str(&if matches!(call.data, Value::Bool(true)) { format!("{p}{s}") } else { format!("{s}{p}") }))
    };
    let ps = it.native("padStart", 2, pad, Value::Bool(true)).expect("startup");
    it.define(sp, "padStart", Value::Obj(ps));
    let pe = it.native("padEnd", 2, pad, Value::Bool(false)).expect("startup");
    it.define(sp, "padEnd", Value::Obj(pe));
    it.method(sp, "localeCompare", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let t = str_arg(it, &a, 0)?;
        Ok(Value::Num(match s.cmp(&t) {
            core::cmp::Ordering::Less => -1.0,
            core::cmp::Ordering::Equal => 0.0,
            core::cmp::Ordering::Greater => 1.0,
        }))
    });
    it.method(sp, "split", 2, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let limit = match arg(&a, 1) {
            Value::Undefined => usize::MAX,
            v => to_uint32(it.to_number(&v)?) as usize,
        };
        let sep = arg(&a, 0);
        let mut parts: Vec<Value> = Vec::new();
        if let Some(re) = regexp_of(it, &sep) {
            let chars: Vec<char> = s.chars().collect();
            let mut last = 0;
            let mut pos = 0;
            while pos < chars.len() && parts.len() < limit {
                match re.match_at(&chars, pos) {
                    Some(g) if g[0].is_some_and(|(st, e)| e > st || st > last) => {
                        let (st, e) = g[0].unwrap();
                        if e == st && st == 0 {
                            pos += 1;
                            continue;
                        }
                        parts.push(Value::str(&chars[last..st].iter().collect::<String>()));
                        for grp in g.iter().skip(1) {
                            parts.push(grp.map(|(x, y)| Value::str(&chars[x..y].iter().collect::<String>())).unwrap_or(Value::Undefined));
                        }
                        last = e;
                        pos = if e > st { e } else { e + 1 };
                    }
                    _ => pos += 1,
                }
            }
            if parts.len() < limit {
                parts.push(Value::str(&chars[last.min(chars.len())..].iter().collect::<String>()));
            }
        } else if matches!(sep, Value::Undefined) {
            parts.push(Value::Str(s.clone()));
        } else {
            let sep = it.to_string(&sep)?;
            if sep.is_empty() {
                parts = utf16(&s).iter().map(|u| Value::str(&from_utf16(&[*u]))).collect();
            } else {
                parts = s.split(&*sep).map(Value::str).collect();
            }
        }
        parts.truncate(limit);
        it.new_array(parts)
    });
    it.method(sp, "replace", 2, |it, this, a, _| replace(it, this, a, false));
    it.method(sp, "replaceAll", 2, |it, this, a, _| replace(it, this, a, true));
    it.method(sp, "search", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let re = match regexp_of(it, &arg(&a, 0)) {
            Some(r) => r,
            None => {
                let p = str_arg(it, &a, 0)?;
                Rc::new(Regex::new(&p, "").map_err(|e| it.syntax_error(&e))?)
            }
        };
        let chars: Vec<char> = s.chars().collect();
        Ok(Value::Num(match re.exec(&chars, 0).and_then(|g| g[0]) {
            Some((st, _)) => char_to_utf16(&chars, st) as f64,
            None => -1.0,
        }))
    });
    it.method(sp, "match", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let r = arg(&a, 0);
        let re = match regexp_of(it, &r) {
            Some(x) => x,
            None => {
                let p = if r.is_nullish() { Rc::from("") } else { it.to_string(&r)? };
                Rc::new(Regex::new(&p, "").map_err(|e| it.syntax_error(&e))?)
            }
        };
        let chars: Vec<char> = s.chars().collect();
        if re.global {
            let mut out = Vec::new();
            let mut pos = 0;
            while pos <= chars.len() {
                let Some(g) = re.exec(&chars, pos) else { break };
                let (st, e) = g[0].unwrap();
                out.push(Value::str(&chars[st..e].iter().collect::<String>()));
                pos = if e > st { e } else { e + 1 };
            }
            if let Value::Obj(id) = r {
                it.set(&Value::Obj(id), "lastIndex", Value::Num(0.0))?;
            }
            return if out.is_empty() { Ok(Value::Null) } else { it.new_array(out) };
        }
        match re.exec(&chars, 0) {
            Some(g) => match_result(it, &re, &chars, &g),
            None => Ok(Value::Null),
        }
    });
    it.method(sp, "matchAll", 1, |it, this, a, _| {
        let s = this_str(it, &this)?;
        let Some(re) = regexp_of(it, &arg(&a, 0)) else { return Err(it.type_error("matchAll needs a regular expression")) };
        if !re.global {
            return Err(it.type_error("matchAll needs a global regular expression"));
        }
        let chars: Vec<char> = s.chars().collect();
        let mut out = Vec::new();
        let mut pos = 0;
        while pos <= chars.len() {
            let Some(g) = re.exec(&chars, pos) else { break };
            let (st, e) = g[0].unwrap();
            out.push(match_result(it, &re, &chars, &g)?);
            pos = if e > st { e } else { e + 1 };
        }
        it.new_array(out)
    });
}

fn find_units(s: &[u16], t: &[u16], from: usize) -> Option<usize> {
    if t.is_empty() {
        return Some(from.min(s.len()));
    }
    if t.len() > s.len() {
        return None;
    }
    (from..=s.len() - t.len()).find(|&i| s[i..i + t.len()] == *t)
}

fn char_to_utf16(chars: &[char], i: usize) -> usize {
    chars[..i.min(chars.len())].iter().map(|c| c.len_utf16()).sum()
}

fn regexp_of(it: &Interp, v: &Value) -> Option<Rc<Regex>> {
    match v {
        Value::Obj(id) => match &it.obj(*id).kind {
            Kind::RegExp(r) => Some(r.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// An exec()/match() result: matched strings, index, input, groups.
fn match_result(it: &mut Interp, re: &Regex, chars: &[char], g: &[Option<(usize, usize)>]) -> R {
    let items: Vec<Value> = g.iter().map(|m| m.map(|(s, e)| Value::str(&chars[s..e].iter().collect::<String>())).unwrap_or(Value::Undefined)).collect();
    let arr = it.new_array(items.clone())?;
    let id = arr.as_obj().unwrap();
    let st = g[0].map(|(s, _)| s).unwrap_or(0);
    it.put(id, "index", Value::Num(char_to_utf16(chars, st) as f64));
    it.put(id, "input", Value::str(&chars.iter().collect::<String>()));
    if re.names.is_empty() {
        it.put(id, "groups", Value::Undefined);
    } else {
        let gr = it.new_object()?;
        for (name, i) in &re.names {
            it.put(gr, name, items.get(*i).cloned().unwrap_or(Value::Undefined));
        }
        it.put(id, "groups", Value::Obj(gr));
    }
    Ok(arr)
}

/// `$&`, `$1`, `$<name>`, `` $` ``, `$'`, `$$` in a replacement string.
fn expand(rep: &str, chars: &[char], g: &[Option<(usize, usize)>], names: &[(String, usize)]) -> String {
    let grp = |i: usize| g.get(i).copied().flatten().map(|(s, e)| chars[s..e].iter().collect::<String>()).unwrap_or_default();
    let mut out = String::new();
    let r: Vec<char> = rep.chars().collect();
    let mut i = 0;
    while i < r.len() {
        if r[i] == '$' && i + 1 < r.len() {
            match r[i + 1] {
                '$' => {
                    out.push('$');
                    i += 2;
                    continue;
                }
                '&' => {
                    out.push_str(&grp(0));
                    i += 2;
                    continue;
                }
                '`' => {
                    out.extend(chars[..g[0].unwrap().0].iter());
                    i += 2;
                    continue;
                }
                '\'' => {
                    out.extend(chars[g[0].unwrap().1..].iter());
                    i += 2;
                    continue;
                }
                '<' => {
                    if let Some(end) = r[i + 2..].iter().position(|c| *c == '>') {
                        let name: String = r[i + 2..i + 2 + end].iter().collect();
                        if let Some((_, gi)) = names.iter().find(|(n, _)| *n == name) {
                            out.push_str(&grp(*gi));
                        }
                        i += 3 + end;
                        continue;
                    }
                }
                d if d.is_ascii_digit() => {
                    let mut n = d.to_digit(10).unwrap() as usize;
                    let mut len = 2;
                    if let Some(d2) = r.get(i + 2).and_then(|c| c.to_digit(10)) {
                        let two = n * 10 + d2 as usize;
                        if two < g.len() {
                            n = two;
                            len = 3;
                        }
                    }
                    if n >= 1 && n < g.len() {
                        out.push_str(&grp(n));
                        i += len;
                        continue;
                    }
                }
                _ => {}
            }
        }
        out.push(r[i]);
        i += 1;
    }
    out
}

fn replace(it: &mut Interp, this: Value, a: Vec<Value>, all: bool) -> R {
    let s = this_str(it, &this)?;
    let pat = arg(&a, 0);
    let rep = arg(&a, 1);
    let func = it.is_callable(&rep);
    let rep_s = if func { Rc::from("") } else { it.to_string(&rep)? };
    let chars: Vec<char> = s.chars().collect();
    let (re, global) = match regexp_of(it, &pat) {
        Some(r) => {
            if all && !r.global {
                return Err(it.type_error("replaceAll needs a global regular expression"));
            }
            let g = r.global;
            (r, g)
        }
        None => {
            // A plain string: match it literally.
            let p = it.to_string(&pat)?;
            let escaped: String = p.chars().flat_map(|c| if "\\^$.|?*+()[]{}/".contains(c) { vec!['\\', c] } else { vec![c] }).collect();
            (Rc::new(Regex::new(&escaped, "").map_err(|e| it.syntax_error(&e))?), all)
        }
    };
    let mut out = String::new();
    let mut last = 0;
    let mut pos = 0;
    while pos <= chars.len() {
        let Some(g) = re.exec(&chars, pos) else { break };
        let (st, e) = g[0].unwrap();
        out.extend(chars[last..st].iter());
        if func {
            let mut args: Vec<Value> =
                g.iter().map(|m| m.map(|(x, y)| Value::str(&chars[x..y].iter().collect::<String>())).unwrap_or(Value::Undefined)).collect();
            args.push(Value::Num(char_to_utf16(&chars, st) as f64));
            args.push(Value::Str(s.clone()));
            let r = it.call(&rep, Value::Undefined, args)?;
            out.push_str(&it.to_string(&r)?);
        } else {
            out.push_str(&expand(&rep_s, &chars, &g, &re.names));
        }
        if out.len() > MAX_STRING {
            return Err(it.range_error("string too long"));
        }
        last = e;
        if !global {
            break;
        }
        pos = if e > st { e } else { e + 1 };
        if e == st && st < chars.len() {
            out.push(chars[st]);
            last = st + 1;
        }
    }
    out.extend(chars[last.min(chars.len())..].iter());
    Ok(Value::str(&out))
}

// ---- Number, Boolean ----------------------------------------------------------------

fn this_num(it: &mut Interp, this: &Value) -> Result<f64, Ctl> {
    match this {
        Value::Num(n) => Ok(*n),
        Value::Obj(id) => match &it.obj(*id).kind {
            Kind::Prim(Value::Num(n)) => Ok(*n),
            _ => Err(it.type_error("Number.prototype method called on a non-number")),
        },
        _ => Err(it.type_error("Number.prototype method called on a non-number")),
    }
}

fn install_number(it: &mut Interp) {
    let np = it.protos.number;
    let c = class(
        it,
        "Number",
        1,
        |it, this, a, call| {
            let n = if a.is_empty() { 0.0 } else { it.to_number(&a[0])? };
            if call.is_new
                && let Value::Obj(id) = this
            {
                it.obj_mut(id).kind = Kind::Prim(Value::Num(n));
                return Ok(this);
            }
            Ok(Value::Num(n))
        },
        np,
    );
    for (k, v) in [
        ("MAX_SAFE_INTEGER", 9007199254740991.0),
        ("MIN_SAFE_INTEGER", -9007199254740991.0),
        ("EPSILON", f64::EPSILON),
        ("MAX_VALUE", f64::MAX),
        ("MIN_VALUE", 5e-324),
        ("POSITIVE_INFINITY", f64::INFINITY),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("NaN", f64::NAN),
    ] {
        it.define(c, k, Value::Num(v));
    }
    it.method(c, "isInteger", 1, |_, _, a, _| Ok(Value::Bool(matches!(arg(&a, 0), Value::Num(n) if is_int(n)))));
    it.method(c, "isSafeInteger", 1, |_, _, a, _| Ok(Value::Bool(matches!(arg(&a, 0), Value::Num(n) if is_int(n) && n.abs() <= 9007199254740991.0))));
    it.method(c, "isFinite", 1, |_, _, a, _| Ok(Value::Bool(matches!(arg(&a, 0), Value::Num(n) if n.is_finite()))));
    it.method(c, "isNaN", 1, |_, _, a, _| Ok(Value::Bool(matches!(arg(&a, 0), Value::Num(n) if n.is_nan()))));
    it.method(np, "toString", 1, |it, this, a, _| {
        let n = this_num(it, &this)?;
        let r = match arg(&a, 0) {
            Value::Undefined => 10.0,
            v => to_int(it, &v)?,
        };
        if !(2.0..=36.0).contains(&r) {
            return Err(it.range_error("toString() radix must be between 2 and 36"));
        }
        Ok(Value::str(&num_to_radix(n, r as u32)))
    });
    it.method(np, "toLocaleString", 0, |it, this, _, _| {
        let n = this_num(it, &this)?;
        // Grouped thousands, at most three decimals.
        let rounded = cmath::round(n * 1000.0) / 1000.0;
        let s = num_to_string(rounded);
        let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
        let (neg, digits) = int.strip_prefix('-').map(|d| (true, d)).unwrap_or((false, int));
        let mut g = String::new();
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                g.push(',');
            }
            g.push(ch);
        }
        let mut out = if neg { format!("-{g}") } else { g };
        if !frac.is_empty() {
            out.push('.');
            out.push_str(frac);
        }
        Ok(Value::str(&out))
    });
    it.method(np, "valueOf", 0, |it, this, _, _| Ok(Value::Num(this_num(it, &this)?)));
    it.method(np, "toFixed", 1, |it, this, a, _| {
        let n = this_num(it, &this)?;
        let d = to_int(it, &arg(&a, 0))?;
        if !(0.0..=100.0).contains(&d) {
            return Err(it.range_error("toFixed() digits argument must be between 0 and 100"));
        }
        if !n.is_finite() || n.abs() >= 1e21 {
            return Ok(Value::str(&num_to_string(n)));
        }
        Ok(Value::str(&format!("{:.*}", d as usize, n)))
    });
    it.method(np, "toPrecision", 1, |it, this, a, _| {
        let n = this_num(it, &this)?;
        if matches!(arg(&a, 0), Value::Undefined) || !n.is_finite() {
            return Ok(Value::str(&num_to_string(n)));
        }
        let p = to_int(it, &arg(&a, 0))?;
        if !(1.0..=100.0).contains(&p) {
            return Err(it.range_error("toPrecision() argument must be between 1 and 100"));
        }
        let p = p as usize;
        if n == 0.0 {
            return Ok(Value::str(&if p > 1 { format!("0.{}", "0".repeat(p - 1)) } else { String::from("0") }));
        }
        let e = cmath::floor(cmath::log10(n.abs())) as i32;
        if e < -6 || e >= p as i32 {
            let s = format!("{:.*e}", p - 1, n);
            let (m, x) = s.split_once('e').unwrap_or((&s, "0"));
            let x: i32 = x.parse().unwrap_or(0);
            return Ok(Value::str(&format!("{m}e{}{}", if x < 0 { '-' } else { '+' }, x.abs())));
        }
        Ok(Value::str(&format!("{:.*}", (p as i32 - 1 - e).max(0) as usize, n)))
    });

    let bp = it.protos.boolean;
    class(
        it,
        "Boolean",
        1,
        |it, this, a, call| {
            let b = arg(&a, 0).truthy();
            if call.is_new
                && let Value::Obj(id) = this
            {
                it.obj_mut(id).kind = Kind::Prim(Value::Bool(b));
                return Ok(this);
            }
            Ok(Value::Bool(b))
        },
        bp,
    );
    let bval: NativeFn = |it, this, _, _| match &this {
        Value::Bool(_) => Ok(this),
        Value::Obj(id) => match &it.obj(*id).kind {
            Kind::Prim(b @ Value::Bool(_)) => Ok(b.clone()),
            _ => Err(it.type_error("not a boolean")),
        },
        _ => Err(it.type_error("not a boolean")),
    };
    it.method(bp, "valueOf", 0, bval);
    it.method(bp, "toString", 0, |it, this, _, _| {
        let v = match &this {
            Value::Obj(id) => match &it.obj(*id).kind {
                Kind::Prim(b) => b.clone(),
                _ => this.clone(),
            },
            _ => this.clone(),
        };
        Ok(Value::Str(it.to_string(&v)?))
    });
}

// ---- errors -------------------------------------------------------------------------

fn install_errors(it: &mut Interp) {
    let ctor: NativeFn = |it, this, a, call| {
        let proto = call.data.as_obj().unwrap_or(it.protos.error);
        let id = match this {
            Value::Obj(id) if call.is_new => {
                it.obj_mut(id).kind = Kind::Error;
                id
            }
            _ => it.alloc(Kind::Error, Some(proto))?,
        };
        if !matches!(arg(&a, 0), Value::Undefined) {
            let m = it.to_string(&arg(&a, 0))?;
            it.define(id, "message", Value::Str(m));
        }
        if let Value::Obj(opts) = arg(&a, 1)
            && it.has_property(opts, "cause")
        {
            let c = it.get(&Value::Obj(opts), "cause")?;
            it.define(id, "cause", c);
        }
        Ok(Value::Obj(id))
    };
    let p = it.protos;
    let ep = p.error;
    let ec = class(it, "Error", 1, ctor, ep);
    if let Kind::Native(_, d) = &mut it.obj_mut(ec).kind {
        *d = Value::Obj(ep);
    }
    it.define(ep, "name", Value::str("Error"));
    it.define(ep, "message", Value::str(""));
    it.method(ep, "toString", 0, |it, this, _, _| {
        let d = it.describe_error(&this);
        Ok(Value::str(&d))
    });
    for (name, proto) in [("TypeError", p.type_error), ("RangeError", p.range_error), ("ReferenceError", p.reference_error), ("SyntaxError", p.syntax_error)] {
        let c = class(it, name, 1, ctor, proto);
        if let Kind::Native(_, d) = &mut it.obj_mut(c).kind {
            *d = Value::Obj(proto);
        }
        it.obj_mut(c).proto = Some(ec);
        it.define(proto, "name", Value::str(name));
    }
}

// ---- Math ---------------------------------------------------------------------------

fn install_math(it: &mut Interp) {
    let m = it.new_object().expect("startup");
    let g = it.global;
    it.define(g, "Math", Value::Obj(m));
    for (k, v) in [
        ("PI", core::f64::consts::PI),
        ("E", core::f64::consts::E),
        ("LN2", core::f64::consts::LN_2),
        ("LN10", core::f64::consts::LN_10),
        ("LOG2E", core::f64::consts::LOG2_E),
        ("LOG10E", core::f64::consts::LOG10_E),
        ("SQRT2", core::f64::consts::SQRT_2),
        ("SQRT1_2", core::f64::consts::FRAC_1_SQRT_2),
    ] {
        it.define(m, k, Value::Num(v));
    }
    macro_rules! f1 {
        ($name:expr, $f:expr) => {
            it.method(m, $name, 1, |it, _, a, _| {
                let x = it.to_number(&arg(&a, 0))?;
                let f: fn(f64) -> f64 = $f;
                Ok(Value::Num(f(x)))
            });
        };
    }
    f1!("abs", cmath::fabs);
    f1!("floor", cmath::floor);
    f1!("ceil", cmath::ceil);
    f1!("trunc", cmath::trunc);
    f1!("round", |x| if x.is_finite() { cmath::floor(x + 0.5) } else { x });
    f1!("sign", |x| if x.is_nan() || x == 0.0 {
        x
    } else if x > 0.0 {
        1.0
    } else {
        -1.0
    });
    f1!("sqrt", cmath::sqrt);
    f1!("cbrt", cmath::cbrt);
    f1!("exp", cmath::exp);
    f1!("expm1", cmath::expm1);
    f1!("log", cmath::log);
    f1!("log2", cmath::log2);
    f1!("log10", cmath::log10);
    f1!("log1p", cmath::log1p);
    f1!("sin", cmath::sin);
    f1!("cos", cmath::cos);
    f1!("tan", cmath::tan);
    f1!("asin", cmath::asin);
    f1!("acos", cmath::acos);
    f1!("atan", cmath::atan);
    f1!("sinh", cmath::sinh);
    f1!("cosh", cmath::cosh);
    f1!("tanh", cmath::tanh);
    f1!("asinh", cmath::asinh);
    f1!("acosh", cmath::acosh);
    f1!("atanh", cmath::atanh);
    f1!("fround", |x| x as f32 as f64);
    f1!("clz32", |x| to_uint32(x).leading_zeros() as f64);
    it.method(m, "atan2", 2, |it, _, a, _| {
        let y = it.to_number(&arg(&a, 0))?;
        let x = it.to_number(&arg(&a, 1))?;
        Ok(Value::Num(cmath::atan2(y, x)))
    });
    it.method(m, "pow", 2, |it, _, a, _| {
        let x = it.to_number(&arg(&a, 0))?;
        let y = it.to_number(&arg(&a, 1))?;
        Ok(Value::Num(pow(x, y)))
    });
    it.method(m, "hypot", 2, |it, _, a, _| {
        let mut s = 0.0;
        for x in &a {
            let v = it.to_number(x)?;
            if v.is_infinite() {
                return Ok(Value::Num(f64::INFINITY));
            }
            s += v * v;
        }
        Ok(Value::Num(cmath::sqrt(s)))
    });
    it.method(m, "imul", 2, |it, _, a, _| {
        let x = to_int32(it.to_number(&arg(&a, 0))?);
        let y = to_int32(it.to_number(&arg(&a, 1))?);
        Ok(Value::Num(x.wrapping_mul(y) as f64))
    });
    let minmax: NativeFn = |it, _, a, call| {
        let max = matches!(call.data, Value::Bool(true));
        let mut r = if max { f64::NEG_INFINITY } else { f64::INFINITY };
        for x in &a {
            let v = it.to_number(x)?;
            if v.is_nan() {
                return Ok(Value::Num(f64::NAN));
            }
            if (max && v > r) || (!max && v < r) {
                r = v;
            }
        }
        Ok(Value::Num(r))
    };
    let mx = it.native("max", 2, minmax, Value::Bool(true)).expect("startup");
    it.define(m, "max", Value::Obj(mx));
    let mn = it.native("min", 2, minmax, Value::Bool(false)).expect("startup");
    it.define(m, "min", Value::Obj(mn));
    it.method(m, "random", 0, |it, _, _, _| {
        // xorshift64*, seeded by the embedding program's clock.
        let mut x = it.rng ^ (it.now_ms as u64);
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        it.rng = x;
        let v = x.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11;
        Ok(Value::Num(v as f64 / (1u64 << 53) as f64))
    });
}

// ---- JSON ---------------------------------------------------------------------------

fn install_json(it: &mut Interp) {
    let j = it.new_object().expect("startup");
    let g = it.global;
    it.define(g, "JSON", Value::Obj(j));
    it.method(j, "parse", 2, |it, _, a, _| {
        let s = str_arg(it, &a, 0)?;
        let mut p = JsonParser { s: s.as_bytes(), i: 0, depth: 0 };
        let v = p.value(it)?;
        p.ws();
        if p.i < p.s.len() {
            return Err(it.syntax_error(&format!("unexpected token in JSON at position {}", p.i)));
        }
        Ok(v)
    });
    it.method(j, "stringify", 3, |it, _, a, _| {
        let indent = match arg(&a, 2) {
            Value::Num(n) => " ".repeat(n.clamp(0.0, 10.0) as usize),
            Value::Str(s) => s.chars().take(10).collect(),
            _ => String::new(),
        };
        let replacer = arg(&a, 1);
        let mut out = String::new();
        let mut stack = Vec::new();
        let r = stringify(it, &arg(&a, 0), &replacer, &indent, 0, &mut stack, &mut out)?;
        Ok(if r { Value::str(&out) } else { Value::Undefined })
    });
}

struct JsonParser<'a> {
    s: &'a [u8],
    i: usize,
    depth: usize,
}

impl JsonParser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn err(&self, it: &mut Interp) -> Ctl {
        if self.i >= self.s.len() {
            it.syntax_error("unexpected end of JSON input")
        } else {
            it.syntax_error(&format!("unexpected token in JSON at position {}", self.i))
        }
    }
    fn value(&mut self, it: &mut Interp) -> R {
        self.ws();
        self.depth += 1;
        if self.depth > 500 {
            return Err(it.syntax_error("JSON nested too deeply"));
        }
        let r = match self.s.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                let o = it.new_object()?;
                self.ws();
                if self.s.get(self.i) == Some(&b'}') {
                    self.i += 1;
                } else {
                    loop {
                        self.ws();
                        if self.s.get(self.i) != Some(&b'"') {
                            return Err(self.err(it));
                        }
                        let k = self.string(it)?;
                        self.ws();
                        if self.s.get(self.i) != Some(&b':') {
                            return Err(self.err(it));
                        }
                        self.i += 1;
                        let v = self.value(it)?;
                        it.set(&Value::Obj(o), &k, v)?;
                        self.ws();
                        match self.s.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b'}') => {
                                self.i += 1;
                                break;
                            }
                            _ => return Err(self.err(it)),
                        }
                    }
                }
                Value::Obj(o)
            }
            Some(b'[') => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                } else {
                    loop {
                        items.push(self.value(it)?);
                        self.ws();
                        match self.s.get(self.i) {
                            Some(b',') => self.i += 1,
                            Some(b']') => {
                                self.i += 1;
                                break;
                            }
                            _ => return Err(self.err(it)),
                        }
                    }
                }
                it.new_array(items)?
            }
            Some(b'"') => Value::str(&self.string(it)?),
            Some(b't') if self.s[self.i..].starts_with(b"true") => {
                self.i += 4;
                Value::Bool(true)
            }
            Some(b'f') if self.s[self.i..].starts_with(b"false") => {
                self.i += 5;
                Value::Bool(false)
            }
            Some(b'n') if self.s[self.i..].starts_with(b"null") => {
                self.i += 4;
                Value::Null
            }
            Some(c) if *c == b'-' || c.is_ascii_digit() => {
                let st = self.i;
                if self.s[self.i] == b'-' {
                    self.i += 1;
                }
                let ds = self.i;
                while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                    self.i += 1;
                }
                if self.i == ds || (self.s[ds] == b'0' && self.i - ds > 1) {
                    return Err(self.err(it));
                }
                if self.s.get(self.i) == Some(&b'.') {
                    self.i += 1;
                    let fs = self.i;
                    while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                        self.i += 1;
                    }
                    if fs == self.i {
                        return Err(self.err(it));
                    }
                }
                if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
                    self.i += 1;
                    if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                        self.i += 1;
                    }
                    let es = self.i;
                    while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                        self.i += 1;
                    }
                    if es == self.i {
                        return Err(self.err(it));
                    }
                }
                let t = core::str::from_utf8(&self.s[st..self.i]).unwrap_or("0");
                Value::Num(t.parse().unwrap_or(f64::NAN))
            }
            _ => return Err(self.err(it)),
        };
        self.depth -= 1;
        Ok(r)
    }
    fn string(&mut self, it: &mut Interp) -> Result<String, Ctl> {
        self.i += 1;
        let mut units: Vec<u16> = Vec::new();
        loop {
            let Some(&c) = self.s.get(self.i) else { return Err(self.err(it)) };
            match c {
                b'"' => {
                    self.i += 1;
                    return Ok(from_utf16(&units));
                }
                b'\\' => {
                    let e = *self.s.get(self.i + 1).ok_or_else(|| self.err(it))?;
                    self.i += 2;
                    match e {
                        b'"' => units.push(b'"' as u16),
                        b'\\' => units.push(b'\\' as u16),
                        b'/' => units.push(b'/' as u16),
                        b'b' => units.push(8),
                        b'f' => units.push(12),
                        b'n' => units.push(10),
                        b'r' => units.push(13),
                        b't' => units.push(9),
                        b'u' => {
                            let h = self.s.get(self.i..self.i + 4).and_then(|h| core::str::from_utf8(h).ok()).and_then(|h| u16::from_str_radix(h, 16).ok());
                            match h {
                                Some(u) => {
                                    units.push(u);
                                    self.i += 4;
                                }
                                None => return Err(self.err(it)),
                            }
                        }
                        _ => {
                            self.i -= 1;
                            return Err(self.err(it));
                        }
                    }
                }
                c if c < 0x20 => return Err(self.err(it)),
                _ => {
                    // One UTF-8 character.
                    let rest =
                        core::str::from_utf8(&self.s[self.i..]).ok().or_else(|| core::str::from_utf8(&self.s[self.i..self.i + 1]).ok()).unwrap_or("\u{fffd}");
                    let ch = rest.chars().next().unwrap_or('\u{fffd}');
                    let mut b = [0u16; 2];
                    units.extend_from_slice(ch.encode_utf16(&mut b));
                    self.i += ch.len_utf8().max(1);
                }
            }
        }
    }
}

/// Write `v` as JSON; false if it has no JSON form (undefined, functions).
fn stringify(it: &mut Interp, v: &Value, replacer: &Value, indent: &str, level: usize, stack: &mut Vec<ObjId>, out: &mut String) -> Result<bool, Ctl> {
    let mut v = v.clone();
    if let Value::Obj(_) = &v {
        let tj = it.get(&v, "toJSON")?;
        if it.is_callable(&tj) {
            v = it.call(&tj, v.clone(), Vec::new())?;
        }
    }
    if let Value::Obj(id) = &v
        && let Kind::Prim(p) = &it.obj(*id).kind
    {
        v = p.clone();
    }
    match &v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) => out.push_str(&if n.is_finite() { num_to_string(*n) } else { String::from("null") }),
        Value::Str(s) => out.push_str(&quote(s)),
        Value::Undefined => return Ok(false),
        Value::Obj(id) if it.is_callable(&v) => {
            let _ = id;
            return Ok(false);
        }
        Value::Obj(id) => {
            let id = *id;
            if stack.contains(&id) {
                return Err(it.type_error("converting circular structure to JSON"));
            }
            if stack.len() > 200 {
                return Err(it.range_error("JSON nested too deeply"));
            }
            stack.push(id);
            let nl = |out: &mut String, lvl: usize| {
                if !indent.is_empty() {
                    out.push('\n');
                    for _ in 0..lvl {
                        out.push_str(indent);
                    }
                }
            };
            if let Kind::Array(items) = &it.obj(id).kind {
                let items = items.clone();
                out.push('[');
                for (i, x) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    nl(out, level + 1);
                    let x = if it.is_callable(replacer) { it.call(replacer, v.clone(), vec![Value::str(&format!("{i}")), x.clone()])? } else { x.clone() };
                    if !stringify(it, &x, replacer, indent, level + 1, stack, out)? {
                        out.push_str("null");
                    }
                }
                if !items.is_empty() {
                    nl(out, level);
                }
                out.push(']');
            } else {
                let mut keys = it.own_keys(id);
                if let Value::Obj(r) = replacer
                    && matches!(it.obj(*r).kind, Kind::Array(_))
                {
                    let allow: Vec<Value> = it.iterate(replacer)?;
                    let mut ks = Vec::new();
                    for a in allow {
                        ks.push(it.key(&a)?);
                    }
                    keys.retain(|k| ks.contains(k));
                }
                out.push('{');
                let mut first = true;
                for k in keys {
                    let mut x = it.get(&v, &k)?;
                    if it.is_callable(replacer) {
                        x = it.call(replacer, v.clone(), vec![Value::Str(k.clone()), x])?;
                    }
                    let mark = out.len();
                    if !first {
                        out.push(',');
                    }
                    nl(out, level + 1);
                    out.push_str(&quote(&k));
                    out.push(':');
                    if !indent.is_empty() {
                        out.push(' ');
                    }
                    if stringify(it, &x, replacer, indent, level + 1, stack, out)? {
                        first = false;
                    } else {
                        out.truncate(mark);
                    }
                    if out.len() > MAX_STRING {
                        return Err(it.range_error("string too long"));
                    }
                }
                if !first {
                    nl(out, level);
                }
                out.push('}');
            }
            stack.pop();
        }
    }
    Ok(true)
}

// ---- Date ---------------------------------------------------------------------------

/// Days from 1970-01-01 to a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn date_parts(t: f64) -> [i64; 8] {
    let ms = t as i64;
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let wd = (days + 4).rem_euclid(7);
    [y, m - 1, d, rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60, rem % 1000, wd]
}

fn make_time(y: f64, m: f64, d: f64, h: f64, mi: f64, s: f64, ms: f64) -> f64 {
    if ![y, m, d, h, mi, s, ms].iter().all(|x| x.is_finite()) {
        return f64::NAN;
    }
    let ym = y + cmath::floor(m / 12.0);
    let mn = m - cmath::floor(m / 12.0) * 12.0;
    let days = days_from_civil(trunc(ym) as i64, trunc(mn) as i64 + 1, 1) as f64 + trunc(d) - 1.0;
    let t = days * 86_400_000.0 + trunc(h) * 3_600_000.0 + trunc(mi) * 60_000.0 + trunc(s) * 1000.0 + trunc(ms);
    if t.abs() > 8.64e15 { f64::NAN } else { t }
}

/// ISO 8601 date-time (the forms Date.parse must accept), as UTC.
fn parse_date(s: &str) -> f64 {
    let s = s.trim();
    let b = s.as_bytes();
    let num = |a: usize, n: usize| -> Option<f64> { s.get(a..a + n).filter(|t| t.bytes().all(|c| c.is_ascii_digit())).and_then(|t| t.parse().ok()) };
    let Some(y) = num(0, 4) else { return f64::NAN };
    let mut m = 1.0;
    let mut d = 1.0;
    let mut i = 4;
    if b.get(i) == Some(&b'-') {
        let Some(x) = num(i + 1, 2) else { return f64::NAN };
        m = x;
        i += 3;
        if b.get(i) == Some(&b'-') {
            let Some(x) = num(i + 1, 2) else { return f64::NAN };
            d = x;
            i += 3;
        }
    }
    let (mut h, mut mi, mut sec, mut ms) = (0.0, 0.0, 0.0, 0.0);
    if matches!(b.get(i), Some(b'T' | b' ')) {
        let (Some(a), Some(c)) = (num(i + 1, 2), num(i + 4, 2)) else { return f64::NAN };
        h = a;
        mi = c;
        i += 6;
        if b.get(i) == Some(&b':') {
            let Some(x) = num(i + 1, 2) else { return f64::NAN };
            sec = x;
            i += 3;
            if b.get(i) == Some(&b'.') {
                let st = i + 1;
                let mut e = st;
                while e < b.len() && b[e].is_ascii_digit() {
                    e += 1;
                }
                let frac = &s[st..e];
                ms = frac.chars().chain("000".chars()).take(3).collect::<String>().parse().unwrap_or(0.0);
                i = e;
            }
        }
        match b.get(i) {
            Some(b'Z') => i += 1,
            Some(&c @ (b'+' | b'-')) => {
                let (Some(oh), Some(om)) = (num(i + 1, 2), num(i + 4, 2)) else { return f64::NAN };
                let off = (oh * 60.0 + om) * if c == b'+' { 1.0 } else { -1.0 };
                mi -= off;
                i += 6;
            }
            _ => {}
        }
    }
    if i != b.len() || !(1.0..=12.0).contains(&m) || !(1.0..=31.0).contains(&d) || h > 24.0 || mi.abs() > 2000.0 || sec > 59.0 {
        return f64::NAN;
    }
    make_time(y, m - 1.0, d, h, mi, sec, ms)
}

fn this_time(it: &mut Interp, this: &Value) -> Result<f64, Ctl> {
    match this {
        Value::Obj(id) => match it.obj(*id).kind {
            Kind::Date(t) => Ok(t),
            _ => Err(it.type_error("this is not a Date object")),
        },
        _ => Err(it.type_error("this is not a Date object")),
    }
}

fn iso(t: f64) -> String {
    let p = date_parts(t);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", p[0], p[1] + 1, p[2], p[3], p[4], p[5], p[6])
}

fn install_date(it: &mut Interp) {
    let dp = it.protos.date;
    let c = class(
        it,
        "Date",
        7,
        |it, this, a, call| {
            if !call.is_new {
                return Ok(Value::str(&date_string(it.now_ms)));
            }
            let t = match a.len() {
                0 => it.now_ms,
                1 => match &a[0] {
                    Value::Str(s) => parse_date(s),
                    Value::Obj(id) if matches!(it.obj(*id).kind, Kind::Date(_)) => this_time(it, &a[0])?,
                    v => it.to_number(v)?,
                },
                _ => {
                    let mut n = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
                    for (i, x) in a.iter().take(7).enumerate() {
                        n[i] = it.to_number(x)?;
                    }
                    if (0.0..=99.0).contains(&n[0]) {
                        n[0] += 1900.0;
                    }
                    make_time(n[0], n[1], n[2], n[3], n[4], n[5], n[6])
                }
            };
            let t = if t.is_finite() && t.abs() <= 8.64e15 { trunc(t) } else { f64::NAN };
            if let Value::Obj(id) = this {
                it.obj_mut(id).kind = Kind::Date(t);
            }
            Ok(this)
        },
        dp,
    );
    it.method(c, "now", 0, |it, _, _, _| Ok(Value::Num(trunc(it.now_ms))));
    it.method(c, "parse", 1, |it, _, a, _| {
        let s = str_arg(it, &a, 0)?;
        Ok(Value::Num(parse_date(&s)))
    });
    it.method(c, "UTC", 7, |it, _, a, _| {
        let mut n = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        for (i, x) in a.iter().take(7).enumerate() {
            n[i] = it.to_number(x)?;
        }
        Ok(Value::Num(make_time(n[0], n[1], n[2], n[3], n[4], n[5], n[6])))
    });
    it.method(dp, "getTime", 0, |it, this, _, _| Ok(Value::Num(this_time(it, &this)?)));
    it.method(dp, "valueOf", 0, |it, this, _, _| Ok(Value::Num(this_time(it, &this)?)));
    // Times are UTC (the system has no time zone database).
    let names = ["getFullYear", "getMonth", "getDate", "getHours", "getMinutes", "getSeconds", "getMilliseconds", "getDay"];
    for (i, name) in names.iter().enumerate() {
        let f = it
            .native(
                name,
                0,
                |it, this, _, call| {
                    let t = this_time(it, &this)?;
                    if t.is_nan() {
                        return Ok(Value::Num(f64::NAN));
                    }
                    let i = match call.data {
                        Value::Num(i) => i as usize,
                        _ => 0,
                    };
                    Ok(Value::Num(date_parts(t)[i] as f64))
                },
                Value::Num(i as f64),
            )
            .expect("startup");
        it.define(dp, name, Value::Obj(f));
        let utc = format!("getUTC{}", &name[3..]);
        it.define(dp, &utc, Value::Obj(f));
    }
    it.method(dp, "getTimezoneOffset", 0, |_, _, _, _| Ok(Value::Num(0.0)));
    it.method(dp, "toISOString", 0, |it, this, _, _| {
        let t = this_time(it, &this)?;
        if t.is_nan() {
            return Err(it.range_error("invalid time value"));
        }
        Ok(Value::str(&iso(t)))
    });
    it.method(dp, "toJSON", 0, |it, this, _, _| {
        let t = this_time(it, &this)?;
        Ok(if t.is_nan() { Value::Null } else { Value::str(&iso(t)) })
    });
    it.method(dp, "toString", 0, |it, this, _, _| {
        let t = this_time(it, &this)?;
        Ok(Value::str(&date_string(t)))
    });
    it.method(dp, "toDateString", 0, |it, this, _, _| {
        let t = this_time(it, &this)?;
        Ok(Value::str(date_string(t).get(..15).unwrap_or("Invalid Date")))
    });
    it.method(dp, "toLocaleDateString", 0, |it, this, _, _| {
        let t = this_time(it, &this)?;
        let p = date_parts(t);
        Ok(Value::str(&if t.is_nan() { String::from("Invalid Date") } else { format!("{}/{}/{}", p[1] + 1, p[2], p[0]) }))
    });
    it.method(dp, "toLocaleTimeString", 0, |it, this, _, _| {
        let t = this_time(it, &this)?;
        let p = date_parts(t);
        Ok(Value::str(&if t.is_nan() { String::from("Invalid Date") } else { format!("{:02}:{:02}:{:02}", p[3], p[4], p[5]) }))
    });
    it.method(dp, "toLocaleString", 0, |it, this, _, _| {
        let t = this_time(it, &this)?;
        let p = date_parts(t);
        Ok(Value::str(&if t.is_nan() { String::from("Invalid Date") } else { format!("{}/{}/{}, {:02}:{:02}:{:02}", p[1] + 1, p[2], p[0], p[3], p[4], p[5]) }))
    });
    it.method(dp, "setTime", 1, |it, this, a, _| {
        this_time(it, &this)?;
        let t = it.to_number(&arg(&a, 0))?;
        if let Value::Obj(id) = this {
            it.obj_mut(id).kind = Kind::Date(t);
        }
        Ok(Value::Num(t))
    });
}

fn date_string(t: f64) -> String {
    if t.is_nan() {
        return String::from("Invalid Date");
    }
    const D: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let p = date_parts(t);
    format!("{} {} {:02} {:04} {:02}:{:02}:{:02} GMT+0000 (Coordinated Universal Time)", D[p[7] as usize], M[p[1] as usize], p[2], p[0], p[3], p[4], p[5])
}

// ---- RegExp -------------------------------------------------------------------------

pub fn make_regexp(it: &mut Interp, pattern: &str, flags: &str) -> R {
    let re = Regex::new(pattern, flags).map_err(|e| it.syntax_error(&format!("invalid regular expression /{pattern}/: {e}")))?;
    let p = it.protos.regexp;
    let id = it.alloc(Kind::RegExp(Rc::new(re)), Some(p))?;
    it.obj_mut(id).props.set(Rc::from("lastIndex"), Slot::Data { v: Value::Num(0.0), enumerable: false, writable: true });
    Ok(Value::Obj(id))
}

fn this_regexp(it: &mut Interp, this: &Value) -> Result<Rc<Regex>, Ctl> {
    regexp_of(it, this).ok_or_else(|| it.type_error("this is not a RegExp"))
}

fn install_regexp(it: &mut Interp) {
    let rp = it.protos.regexp;
    class(
        it,
        "RegExp",
        2,
        |it, _, a, _| {
            let (p, f) = match regexp_of(it, &arg(&a, 0)) {
                Some(r) => (Rc::from(r.source.as_str()), Rc::from(r.flags.as_str())),
                None => {
                    let p = match arg(&a, 0) {
                        Value::Undefined => Rc::from("(?:)"),
                        v => it.to_string(&v)?,
                    };
                    let f = match arg(&a, 1) {
                        Value::Undefined => Rc::from(""),
                        v => it.to_string(&v)?,
                    };
                    (p, f)
                }
            };
            make_regexp(it, &p, &f)
        },
        rp,
    );
    let exec: NativeFn = |it, this, a, call| {
        let re = this_regexp(it, &this)?;
        let s = str_arg(it, &a, 0)?;
        let chars: Vec<char> = s.chars().collect();
        let uses_last = re.global || re.sticky;
        let start = if uses_last {
            let li = it.get(&this, "lastIndex")?;
            let li = to_int(it, &li)?.max(0.0) as usize;
            // lastIndex is in UTF-16 units: convert to chars.
            let mut acc = 0;
            let mut ci = chars.len() + 1;
            for (i, c) in chars.iter().enumerate() {
                if acc >= li {
                    ci = i;
                    break;
                }
                acc += c.len_utf16();
            }
            if acc >= li && ci > chars.len() {
                ci = chars.len();
            }
            ci
        } else {
            0
        };
        let test_only = matches!(call.data, Value::Bool(true));
        if start > chars.len() {
            it.set(&this, "lastIndex", Value::Num(0.0))?;
            return Ok(if test_only { Value::Bool(false) } else { Value::Null });
        }
        match re.exec(&chars, start) {
            Some(g) => {
                if uses_last {
                    let e = g[0].unwrap().1;
                    it.set(&this, "lastIndex", Value::Num(char_to_utf16(&chars, e) as f64))?;
                }
                if test_only { Ok(Value::Bool(true)) } else { match_result(it, &re, &chars, &g) }
            }
            None => {
                if uses_last {
                    it.set(&this, "lastIndex", Value::Num(0.0))?;
                }
                Ok(if test_only { Value::Bool(false) } else { Value::Null })
            }
        }
    };
    let e = it.native("exec", 1, exec, Value::Bool(false)).expect("startup");
    it.define(rp, "exec", Value::Obj(e));
    let t = it.native("test", 1, exec, Value::Bool(true)).expect("startup");
    it.define(rp, "test", Value::Obj(t));
    it.method(rp, "toString", 0, |it, this, _, _| {
        let re = this_regexp(it, &this)?;
        Ok(Value::str(&format!("/{}/{}", re.source, re.flags)))
    });
    it.accessor(rp, "source", |it, this, _, _| Ok(Value::str(&this_regexp(it, &this)?.source)), None);
    it.accessor(rp, "flags", |it, this, _, _| Ok(Value::str(&this_regexp(it, &this)?.flags)), None);
    it.accessor(rp, "global", |it, this, _, _| Ok(Value::Bool(this_regexp(it, &this)?.global)), None);
    it.accessor(rp, "ignoreCase", |it, this, _, _| Ok(Value::Bool(this_regexp(it, &this)?.ignore_case)), None);
    it.accessor(rp, "multiline", |it, this, _, _| Ok(Value::Bool(this_regexp(it, &this)?.multiline)), None);
}

// ---- Map, Set -----------------------------------------------------------------------

fn map_of(it: &mut Interp, this: &Value) -> Result<ObjId, Ctl> {
    match this {
        Value::Obj(id) if matches!(it.obj(*id).kind, Kind::Map(_)) => Ok(*id),
        _ => Err(it.type_error("this is not a Map")),
    }
}
fn set_of(it: &mut Interp, this: &Value) -> Result<ObjId, Ctl> {
    match this {
        Value::Obj(id) if matches!(it.obj(*id).kind, Kind::Set(_)) => Ok(*id),
        _ => Err(it.type_error("this is not a Set")),
    }
}

fn install_collections(it: &mut Interp) {
    let mp = it.protos.map;
    class(
        it,
        "Map",
        0,
        |it, this, a, call| {
            if !call.is_new {
                return Err(it.type_error("constructor Map requires 'new'"));
            }
            let Value::Obj(id) = this else { return Ok(this) };
            it.obj_mut(id).kind = Kind::Map(Vec::new());
            if !arg(&a, 0).is_nullish() {
                for e in it.iterate(&arg(&a, 0))? {
                    let k = it.get(&e, "0")?;
                    let v = it.get(&e, "1")?;
                    map_set(it, id, k, v)?;
                }
            }
            Ok(this)
        },
        mp,
    );
    it.method(mp, "get", 1, |it, this, a, _| {
        let id = map_of(it, &this)?;
        let k = arg(&a, 0);
        let Kind::Map(m) = &it.obj(id).kind else { unreachable!() };
        Ok(m.iter().find(|(x, _)| x.same_value_zero(&k)).map(|(_, v)| v.clone()).unwrap_or(Value::Undefined))
    });
    it.method(mp, "set", 2, |it, this, a, _| {
        let id = map_of(it, &this)?;
        map_set(it, id, arg(&a, 0), arg(&a, 1))?;
        Ok(this)
    });
    it.method(mp, "has", 1, |it, this, a, _| {
        let id = map_of(it, &this)?;
        let k = arg(&a, 0);
        let Kind::Map(m) = &it.obj(id).kind else { unreachable!() };
        Ok(Value::Bool(m.iter().any(|(x, _)| x.same_value_zero(&k))))
    });
    it.method(mp, "delete", 1, |it, this, a, _| {
        let id = map_of(it, &this)?;
        let k = arg(&a, 0);
        let Kind::Map(m) = &mut it.obj_mut(id).kind else { unreachable!() };
        let before = m.len();
        m.retain(|(x, _)| !x.same_value_zero(&k));
        Ok(Value::Bool(m.len() != before))
    });
    it.method(mp, "clear", 0, |it, this, _, _| {
        let id = map_of(it, &this)?;
        it.obj_mut(id).kind = Kind::Map(Vec::new());
        Ok(Value::Undefined)
    });
    it.accessor(
        mp,
        "size",
        |it, this, _, _| {
            let id = map_of(it, &this)?;
            let Kind::Map(m) = &it.obj(id).kind else { unreachable!() };
            Ok(Value::Num(m.len() as f64))
        },
        None,
    );
    it.method(mp, "forEach", 1, |it, this, a, _| {
        let id = map_of(it, &this)?;
        let f = arg(&a, 0);
        callback(it, &f, "Map.forEach")?;
        let Kind::Map(m) = &it.obj(id).kind else { unreachable!() };
        for (k, v) in m.clone() {
            it.call(&f, arg(&a, 1), vec![v, k, this.clone()])?;
        }
        Ok(Value::Undefined)
    });
    let part: NativeFn = |it, this, _, call| {
        let id = map_of(it, &this)?;
        let Kind::Map(m) = &it.obj(id).kind else { unreachable!() };
        let m = m.clone();
        let which = match call.data {
            Value::Num(n) => n as u8,
            _ => 0,
        };
        let mut out = Vec::new();
        for (k, v) in m {
            out.push(match which {
                0 => k,
                1 => v,
                _ => it.new_array(vec![k, v])?,
            });
        }
        it.new_array(out)
    };
    for (name, i) in [("keys", 0.0), ("values", 1.0), ("entries", 2.0)] {
        let f = it.native(name, 0, part, Value::Num(i)).expect("startup");
        it.define(mp, name, Value::Obj(f));
    }

    let sp = it.protos.set;
    class(
        it,
        "Set",
        0,
        |it, this, a, call| {
            if !call.is_new {
                return Err(it.type_error("constructor Set requires 'new'"));
            }
            let Value::Obj(id) = this else { return Ok(this) };
            it.obj_mut(id).kind = Kind::Set(Vec::new());
            if !arg(&a, 0).is_nullish() {
                for v in it.iterate(&arg(&a, 0))? {
                    set_add(it, id, v)?;
                }
            }
            Ok(this)
        },
        sp,
    );
    it.method(sp, "add", 1, |it, this, a, _| {
        let id = set_of(it, &this)?;
        set_add(it, id, arg(&a, 0))?;
        Ok(this)
    });
    it.method(sp, "has", 1, |it, this, a, _| {
        let id = set_of(it, &this)?;
        let k = arg(&a, 0);
        let Kind::Set(s) = &it.obj(id).kind else { unreachable!() };
        Ok(Value::Bool(s.iter().any(|x| x.same_value_zero(&k))))
    });
    it.method(sp, "delete", 1, |it, this, a, _| {
        let id = set_of(it, &this)?;
        let k = arg(&a, 0);
        let Kind::Set(s) = &mut it.obj_mut(id).kind else { unreachable!() };
        let before = s.len();
        s.retain(|x| !x.same_value_zero(&k));
        Ok(Value::Bool(s.len() != before))
    });
    it.method(sp, "clear", 0, |it, this, _, _| {
        let id = set_of(it, &this)?;
        it.obj_mut(id).kind = Kind::Set(Vec::new());
        Ok(Value::Undefined)
    });
    it.accessor(
        sp,
        "size",
        |it, this, _, _| {
            let id = set_of(it, &this)?;
            let Kind::Set(s) = &it.obj(id).kind else { unreachable!() };
            Ok(Value::Num(s.len() as f64))
        },
        None,
    );
    it.method(sp, "forEach", 1, |it, this, a, _| {
        let id = set_of(it, &this)?;
        let f = arg(&a, 0);
        callback(it, &f, "Set.forEach")?;
        let Kind::Set(s) = &it.obj(id).kind else { unreachable!() };
        for v in s.clone() {
            it.call(&f, arg(&a, 1), vec![v.clone(), v, this.clone()])?;
        }
        Ok(Value::Undefined)
    });
    let vals: NativeFn = |it, this, _, _| {
        let id = set_of(it, &this)?;
        let Kind::Set(s) = &it.obj(id).kind else { unreachable!() };
        let s = s.clone();
        it.new_array(s)
    };
    it.method(sp, "values", 0, vals);
    it.method(sp, "keys", 0, vals);
}

fn map_set(it: &mut Interp, id: ObjId, k: Value, v: Value) -> Result<(), Ctl> {
    let k = if let Value::Num(n) = k { Value::Num(if n == 0.0 { 0.0 } else { n }) } else { k };
    let Kind::Map(m) = &mut it.obj_mut(id).kind else { unreachable!() };
    match m.iter_mut().find(|(x, _)| x.same_value_zero(&k)) {
        Some(e) => e.1 = v,
        None => {
            if m.len() >= MAX_ARRAY {
                return Err(it.range_error("Map too large"));
            }
            m.push((k, v));
        }
    }
    Ok(())
}

fn set_add(it: &mut Interp, id: ObjId, v: Value) -> Result<(), Ctl> {
    let Kind::Set(s) = &mut it.obj_mut(id).kind else { unreachable!() };
    if !s.iter().any(|x| x.same_value_zero(&v)) {
        if s.len() >= MAX_ARRAY {
            return Err(it.range_error("Set too large"));
        }
        s.push(v);
    }
    Ok(())
}

// ---- Promise ------------------------------------------------------------------------

fn new_promise(it: &mut Interp) -> Result<ObjId, Ctl> {
    let p = it.protos.promise;
    it.alloc(Kind::Promise(PromiseState::Pending(Vec::new())), Some(p))
}

/// Settle promise `p` (once); queue its reactions.
pub fn settle(it: &mut Interp, p: ObjId, v: Value, ok: bool) {
    let Kind::Promise(state) = &mut it.obj_mut(p).kind else { return };
    let PromiseState::Pending(waiting) = state else { return };
    let waiting = core::mem::take(waiting);
    *state = if ok { PromiseState::Fulfilled(v.clone()) } else { PromiseState::Rejected(v.clone()) };
    for (on_ok, on_err, child) in waiting {
        queue_reaction(it, if ok { on_ok } else { on_err }, v.clone(), ok, child);
    }
}

/// Resolve `p` with `v`, adopting `v`'s state when it is a promise.
pub fn resolve_promise(it: &mut Interp, p: ObjId, v: Value) {
    if let Value::Obj(q) = &v
        && *q != p
        && matches!(it.obj(*q).kind, Kind::Promise(_))
    {
        let res = resolver(it, p, true);
        let rej = resolver(it, p, false);
        if let (Ok(a), Ok(b)) = (res, rej) {
            then_inner(it, *q, a, b, None);
        }
        return;
    }
    settle(it, p, v, true);
}

fn resolver(it: &mut Interp, p: ObjId, ok: bool) -> R {
    let f = it.native(
        if ok { "resolve" } else { "reject" },
        1,
        |it, _, a, call| {
            let Value::Obj(arr) = &call.data else { return Ok(Value::Undefined) };
            let (p, ok) = match &it.obj(*arr).kind {
                Kind::Array(v) => (v[0].as_obj(), v[1].truthy()),
                _ => return Ok(Value::Undefined),
            };
            if let Some(p) = p {
                if ok {
                    resolve_promise(it, p, arg(&a, 0));
                } else {
                    settle(it, p, arg(&a, 0), false);
                }
            }
            Ok(Value::Undefined)
        },
        Value::Undefined,
    )?;
    let data = it.new_array(vec![Value::Obj(p), Value::Bool(ok)])?;
    if let Kind::Native(_, d) = &mut it.obj_mut(f).kind {
        *d = data;
    }
    Ok(Value::Obj(f))
}

/// Queue the call of a reaction handler; its result settles `child`.
fn queue_reaction(it: &mut Interp, handler: Value, v: Value, ok: bool, child: ObjId) {
    let runner = it.native(
        "reaction",
        1,
        |it, _, a, call| {
            let Value::Obj(arr) = &call.data else { return Ok(Value::Undefined) };
            let (h, ok, child) = match &it.obj(*arr).kind {
                Kind::Array(v) => (v[0].clone(), v[1].truthy(), v[2].as_obj()),
                _ => return Ok(Value::Undefined),
            };
            let Some(child) = child else { return Ok(Value::Undefined) };
            let v = arg(&a, 0);
            if !it.is_callable(&h) {
                if ok {
                    resolve_promise(it, child, v);
                } else {
                    settle(it, child, v, false);
                }
                return Ok(Value::Undefined);
            }
            match it.call(&h, Value::Undefined, vec![v]) {
                Ok(r) => resolve_promise(it, child, r),
                Err(Ctl::Throw(e)) => settle(it, child, e, false),
                Err(e) => return Err(e),
            }
            Ok(Value::Undefined)
        },
        Value::Undefined,
    );
    let Ok(runner) = runner else { return };
    if let Ok(data) = it.new_array(vec![handler, Value::Bool(ok), Value::Obj(child)])
        && let Kind::Native(_, d) = &mut it.obj_mut(runner).kind
    {
        *d = data;
    }
    it.microtasks.push_back((Value::Obj(runner), vec![v]));
}

fn then_inner(it: &mut Interp, p: ObjId, on_ok: Value, on_err: Value, child: Option<ObjId>) -> Option<ObjId> {
    let child = match child {
        Some(c) => c,
        None => new_promise(it).ok()?,
    };
    let Kind::Promise(state) = &mut it.obj_mut(p).kind else { return None };
    match state {
        PromiseState::Pending(w) => w.push((on_ok, on_err, child)),
        PromiseState::Fulfilled(v) => {
            let v = v.clone();
            queue_reaction(it, on_ok, v, true, child);
        }
        PromiseState::Rejected(v) => {
            let v = v.clone();
            queue_reaction(it, on_err, v, false, child);
        }
    }
    Some(child)
}

fn promise_of(it: &mut Interp, this: &Value) -> Result<ObjId, Ctl> {
    match this {
        Value::Obj(id) if matches!(it.obj(*id).kind, Kind::Promise(_)) => Ok(*id),
        _ => Err(it.type_error("this is not a Promise")),
    }
}

fn install_promise(it: &mut Interp) {
    let pp = it.protos.promise;
    let c = class(
        it,
        "Promise",
        1,
        |it, this, a, call| {
            if !call.is_new {
                return Err(it.type_error("Promise constructor cannot be invoked without 'new'"));
            }
            let exec = arg(&a, 0);
            callback(it, &exec, "Promise")?;
            let Value::Obj(id) = this else { return Ok(this) };
            it.obj_mut(id).kind = Kind::Promise(PromiseState::Pending(Vec::new()));
            let res = resolver(it, id, true)?;
            let rej = resolver(it, id, false)?;
            if let Err(e) = it.call(&exec, Value::Undefined, vec![res, rej]) {
                match e {
                    Ctl::Throw(v) => settle(it, id, v, false),
                    e => return Err(e),
                }
            }
            Ok(this)
        },
        pp,
    );
    it.method(pp, "then", 2, |it, this, a, _| {
        let p = promise_of(it, &this)?;
        Ok(then_inner(it, p, arg(&a, 0), arg(&a, 1), None).map(Value::Obj).unwrap_or(Value::Undefined))
    });
    it.method(pp, "catch", 1, |it, this, a, _| {
        let p = promise_of(it, &this)?;
        Ok(then_inner(it, p, Value::Undefined, arg(&a, 0), None).map(Value::Obj).unwrap_or(Value::Undefined))
    });
    it.method(pp, "finally", 1, |it, this, a, _| {
        let p = promise_of(it, &this)?;
        let f = arg(&a, 0);
        // Run f, then pass the original result on.
        let pass = it.native(
            "finally",
            1,
            |it, _, a, call| {
                let Value::Obj(arr) = &call.data else { return Ok(Value::Undefined) };
                let (f, ok) = match &it.obj(*arr).kind {
                    Kind::Array(v) => (v[0].clone(), v[1].truthy()),
                    _ => return Ok(Value::Undefined),
                };
                if it.is_callable(&f) {
                    it.call(&f, Value::Undefined, Vec::new())?;
                }
                if ok { Ok(arg(&a, 0)) } else { Err(Ctl::Throw(arg(&a, 0))) }
            },
            Value::Undefined,
        )?;
        let pass_err = it.native("finally", 1, |_, _, _, _| Ok(Value::Undefined), Value::Undefined)?;
        let d1 = it.new_array(vec![f.clone(), Value::Bool(true)])?;
        let d2 = it.new_array(vec![f, Value::Bool(false)])?;
        if let Kind::Native(_, d) = &mut it.obj_mut(pass).kind {
            *d = d1;
        }
        let pe_fn = it.obj(pass).kind_native_fn();
        if let Some(nf) = pe_fn {
            it.obj_mut(pass_err).kind = Kind::Native(nf, d2);
        }
        Ok(then_inner(it, p, Value::Obj(pass), Value::Obj(pass_err), None).map(Value::Obj).unwrap_or(Value::Undefined))
    });
    it.method(c, "resolve", 1, |it, _, a, _| {
        let v = arg(&a, 0);
        if let Value::Obj(id) = &v
            && matches!(it.obj(*id).kind, Kind::Promise(_))
        {
            return Ok(v);
        }
        let p = new_promise(it)?;
        resolve_promise(it, p, v);
        Ok(Value::Obj(p))
    });
    it.method(c, "reject", 1, |it, _, a, _| {
        let p = new_promise(it)?;
        settle(it, p, arg(&a, 0), false);
        Ok(Value::Obj(p))
    });
    let combine: NativeFn = |it, _, a, call| {
        let mode = match call.data {
            Value::Num(n) => n as u8, // 0 all, 1 allSettled, 2 race, 3 any
            _ => 0,
        };
        let items = it.iterate(&arg(&a, 0))?;
        let out = new_promise(it)?;
        let n = items.len();
        if n == 0 {
            if mode == 2 {
                return Ok(Value::Obj(out));
            }
            let arr = it.new_array(Vec::new())?;
            settle(it, out, arr, mode != 3);
            return Ok(Value::Obj(out));
        }
        // Shared state: [results array, remaining count, out promise, mode].
        let results = it.new_array(vec![Value::Undefined; n])?;
        let state = it.new_array(vec![results, Value::Num(n as f64), Value::Obj(out), Value::Num(mode as f64)])?;
        for (i, item) in items.into_iter().enumerate() {
            let p = match &item {
                Value::Obj(id) if matches!(it.obj(*id).kind, Kind::Promise(_)) => *id,
                v => {
                    let p = new_promise(it)?;
                    resolve_promise(it, p, v.clone());
                    p
                }
            };
            let mk = |it: &mut Interp| -> R {
                let f = it.native(
                    "combine",
                    1,
                    |it, _, a, call| {
                        let Value::Obj(d) = &call.data else { return Ok(Value::Undefined) };
                        let (state, i, ok) = match &it.obj(*d).kind {
                            Kind::Array(v) => (v[0].clone(), v[1].clone(), v[2].truthy()),
                            _ => return Ok(Value::Undefined),
                        };
                        let Value::Obj(sid) = state else { return Ok(Value::Undefined) };
                        let (results, left, out, mode) = match &it.obj(sid).kind {
                            Kind::Array(v) => (v[0].clone(), v[1].clone(), v[2].as_obj(), v[3].clone()),
                            _ => return Ok(Value::Undefined),
                        };
                        let (Some(out), Value::Num(mode), Value::Num(left), Value::Num(i)) = (out, mode, left, i) else { return Ok(Value::Undefined) };
                        let v = arg(&a, 0);
                        let mode = mode as u8;
                        if mode == 2 {
                            if ok {
                                resolve_promise(it, out, v);
                            } else {
                                settle(it, out, v, false);
                            }
                            return Ok(Value::Undefined);
                        }
                        if (mode == 0 && !ok) || (mode == 3 && ok) {
                            if ok {
                                resolve_promise(it, out, v);
                            } else {
                                settle(it, out, v, false);
                            }
                            return Ok(Value::Undefined);
                        }
                        let entry = if mode == 1 {
                            let o = it.new_object()?;
                            it.put(o, "status", Value::str(if ok { "fulfilled" } else { "rejected" }));
                            it.put(o, if ok { "value" } else { "reason" }, v);
                            Value::Obj(o)
                        } else {
                            v
                        };
                        it.set(&results, &format!("{}", i as usize), entry)?;
                        let left = left - 1.0;
                        if let Kind::Array(s) = &mut it.obj_mut(sid).kind {
                            s[1] = Value::Num(left);
                        }
                        if left == 0.0 {
                            if mode == 3 {
                                let e = it.make_error(it.protos.error, "all promises were rejected");
                                settle(it, out, e, false);
                            } else {
                                settle(it, out, results, true);
                            }
                        }
                        Ok(Value::Undefined)
                    },
                    Value::Undefined,
                )?;
                Ok(Value::Obj(f))
            };
            let on_ok = mk(it)?;
            let on_err = mk(it)?;
            for (f, ok) in [(&on_ok, true), (&on_err, false)] {
                let d = it.new_array(vec![state.clone(), Value::Num(i as f64), Value::Bool(ok)])?;
                if let Value::Obj(fid) = f
                    && let Kind::Native(_, dd) = &mut it.obj_mut(*fid).kind
                {
                    *dd = d;
                }
            }
            then_inner(it, p, on_ok, on_err, None);
        }
        Ok(Value::Obj(out))
    };
    for (name, mode) in [("all", 0.0), ("allSettled", 1.0), ("race", 2.0), ("any", 3.0)] {
        let f = it.native(name, 1, combine, Value::Num(mode)).expect("startup");
        it.define(c, name, Value::Obj(f));
    }
}

trait NativeFnOf {
    fn kind_native_fn(&self) -> Option<NativeFn>;
}
impl NativeFnOf for Obj {
    fn kind_native_fn(&self) -> Option<NativeFn> {
        match &self.kind {
            Kind::Native(f, _) => Some(*f),
            _ => None,
        }
    }
}

// ---- globals ------------------------------------------------------------------------

fn install_globals(it: &mut Interp) {
    let con = it.new_object().expect("startup");
    let g = it.global;
    it.define(g, "console", Value::Obj(con));
    let log: NativeFn = |it, _, a, call| {
        let mut parts = Vec::new();
        for x in &a {
            parts.push(it.display(x));
        }
        let level = match &call.data {
            Value::Str(s) => s.to_string(),
            _ => String::new(),
        };
        let line = if level.is_empty() { parts.join(" ") } else { format!("{level}: {}", parts.join(" ")) };
        if it.console.len() < 10_000 {
            it.console.push(line);
        }
        Ok(Value::Undefined)
    };
    for (name, level) in [("log", ""), ("info", ""), ("debug", ""), ("warn", "warning"), ("error", "error")] {
        let f = it.native(name, 0, log, Value::str(level)).expect("startup");
        it.define(con, name, Value::Obj(f));
    }
    global_fn(it, "parseInt", 2, |it, _, a, _| {
        let s = str_arg(it, &a, 0)?;
        let mut t = s.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        let neg = t.starts_with('-');
        t = t.trim_start_matches(['-', '+']);
        let mut radix = to_int32(it.to_number(&arg(&a, 1))?) as u32;
        if (radix == 0 || radix == 16)
            && let Some(r) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X"))
        {
            t = r;
            radix = 16;
        }
        if radix == 0 {
            radix = 10;
        }
        if !(2..=36).contains(&radix) || (s.trim_start().starts_with("--") || s.trim_start().starts_with("+-")) {
            return Ok(Value::Num(f64::NAN));
        }
        let mut v = 0f64;
        let mut any = false;
        for c in t.chars() {
            match c.to_digit(radix) {
                Some(d) => {
                    v = v * radix as f64 + d as f64;
                    any = true;
                }
                None => break,
            }
        }
        Ok(Value::Num(if !any {
            f64::NAN
        } else if neg {
            -v
        } else {
            v
        }))
    });
    global_fn(it, "parseFloat", 1, |it, _, a, _| {
        let s = str_arg(it, &a, 0)?;
        let t = s.trim_start();
        // The longest prefix that is a decimal literal (or Infinity).
        let b = t.as_bytes();
        let mut i = 0;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        if t[i..].starts_with("Infinity") {
            return Ok(Value::Num(if b.first() == Some(&b'-') { f64::NEG_INFINITY } else { f64::INFINITY }));
        }
        let ds = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i < b.len() && b[i] == b'.' {
            i += 1;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i == ds || (i == ds + 1 && b[ds] == b'.') {
            return Ok(Value::Num(f64::NAN));
        }
        if i < b.len() && (b[i] | 0x20) == b'e' {
            let mut j = i + 1;
            if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                j += 1;
            }
            let es = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > es {
                i = j;
            }
        }
        Ok(Value::Num(t[..i].parse().unwrap_or(f64::NAN)))
    });
    global_fn(it, "isNaN", 1, |it, _, a, _| Ok(Value::Bool(it.to_number(&arg(&a, 0))?.is_nan())));
    global_fn(it, "isFinite", 1, |it, _, a, _| Ok(Value::Bool(it.to_number(&arg(&a, 0))?.is_finite())));
    let enc: NativeFn = |it, _, a, call| {
        let s = str_arg(it, &a, 0)?;
        let keep: &str = if matches!(call.data, Value::Bool(true)) { "-_.!~*'();/?:@&=+$,#" } else { "-_.!~*'()" };
        let mut out = String::new();
        for c in s.chars() {
            if c.is_ascii_alphanumeric() || keep.contains(c) {
                out.push(c);
            } else {
                let mut b = [0u8; 4];
                for byte in c.encode_utf8(&mut b).bytes() {
                    out.push_str(&format!("%{byte:02X}"));
                }
            }
        }
        Ok(Value::str(&out))
    };
    let f = it.native("encodeURIComponent", 1, enc, Value::Bool(false)).expect("startup");
    it.define(g, "encodeURIComponent", Value::Obj(f));
    let f = it.native("encodeURI", 1, enc, Value::Bool(true)).expect("startup");
    it.define(g, "encodeURI", Value::Obj(f));
    let dec: NativeFn = |it, _, a, _| {
        let s = str_arg(it, &a, 0)?;
        let b = s.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' {
                let h = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok());
                match h {
                    Some(v) => {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                    None => return Err(it.make_uri_error()),
                }
            }
            out.push(b[i]);
            i += 1;
        }
        match String::from_utf8(out) {
            Ok(s) => Ok(Value::str(&s)),
            Err(_) => Err(it.make_uri_error()),
        }
    };
    let f = it.native("decodeURIComponent", 1, dec, Value::Undefined).expect("startup");
    it.define(g, "decodeURIComponent", Value::Obj(f));
    let f = it.native("decodeURI", 1, dec, Value::Undefined).expect("startup");
    it.define(g, "decodeURI", Value::Obj(f));
    let timer: NativeFn = |it, _, a, call| {
        let f = arg(&a, 0);
        if !it.is_callable(&f) {
            return Err(it.type_error("timer callback is not a function (strings are not run)"));
        }
        let delay = match arg(&a, 1) {
            Value::Undefined => 0.0,
            v => it.to_number(&v)?,
        };
        let every = matches!(call.data, Value::Bool(true));
        let id = it.add_timer(f, delay, every, a.get(2..).map(|x| x.to_vec()).unwrap_or_default())?;
        Ok(Value::Num(id as f64))
    };
    let f = it.native("setTimeout", 2, timer, Value::Bool(false)).expect("startup");
    it.define(g, "setTimeout", Value::Obj(f));
    let f = it.native("setInterval", 2, timer, Value::Bool(true)).expect("startup");
    it.define(g, "setInterval", Value::Obj(f));
    let clear: NativeFn = |it, _, a, _| {
        if let Value::Num(id) = arg(&a, 0) {
            it.timers.retain(|t| t.id as f64 != id);
        }
        Ok(Value::Undefined)
    };
    global_fn(it, "clearTimeout", 1, clear);
    global_fn(it, "clearInterval", 1, clear);
    global_fn(it, "requestAnimationFrame", 1, |it, _, a, _| {
        let f = arg(&a, 0);
        callback(it, &f, "requestAnimationFrame")?;
        let now = Value::Num(it.now_ms);
        let id = it.add_timer(f, 16.0, false, vec![now])?;
        Ok(Value::Num(id as f64))
    });
    global_fn(it, "cancelAnimationFrame", 1, clear);
    global_fn(it, "queueMicrotask", 1, |it, _, a, _| {
        let f = arg(&a, 0);
        callback(it, &f, "queueMicrotask")?;
        it.microtasks.push_back((f, Vec::new()));
        Ok(Value::Undefined)
    });
    global_fn(it, "structuredClone", 1, |it, _, a, _| {
        // Through JSON: plain data only.
        let j = it.get(&Value::Obj(it.global), "JSON")?;
        let s = it.get(&j, "stringify")?;
        let p = it.get(&j, "parse")?;
        let txt = it.call(&s, j.clone(), vec![arg(&a, 0)])?;
        if matches!(txt, Value::Undefined) {
            return Ok(Value::Undefined);
        }
        it.call(&p, j, vec![txt])
    });
}

trait UriError {
    fn make_uri_error(&mut self) -> Ctl;
}
impl UriError for Interp {
    fn make_uri_error(&mut self) -> Ctl {
        let p = self.protos.error;
        let e = self.make_error(p, "URI malformed");
        if let Value::Obj(id) = &e {
            self.define(*id, "name", Value::str("URIError"));
        }
        Ctl::Throw(e)
    }
}

impl Interp {
    /// `true` if `v` is a String (primitive or wrapper).
    pub fn is_string(&self, v: &Value) -> bool {
        match v {
            Value::Str(_) => true,
            Value::Obj(id) => matches!(self.obj(*id).kind, Kind::Prim(Value::Str(_))),
            _ => false,
        }
    }
    /// The string of a value for display, never failing.
    pub fn to_display_string(&mut self, v: &Value) -> String {
        self.to_string(v).map(|s| s.to_string()).unwrap_or_else(|_| String::from("[object]"))
    }
}
