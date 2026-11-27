//! Language and library tests, and the limits that keep hostile scripts in check.

use std::string::String;
use std::vec::Vec;

use crate::*;

/// Run `src` and give the result as `String(result)`, or "!" and the error.
fn run(src: &str) -> String {
    let mut it = Interp::new();
    it.now_ms = 1_700_000_000_000.0;
    match it.run(src) {
        Ok(v) => it.to_display_string(&v),
        Err(e) => format!("!{}", it.describe_error(&e)),
    }
}

fn check(cases: &[(&str, &str)]) {
    let mut bad = Vec::new();
    for (src, want) in cases {
        let got = run(src);
        if got != *want {
            bad.push(format!("{src}\n    got  {got}\n    want {want}"));
        }
    }
    assert!(bad.is_empty(), "{} failures:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn expressions_and_operators() {
    check(&[
        ("1 + 2 * 3", "7"),
        ("(1 + 2) * 3", "9"),
        ("2 ** 3 ** 2", "512"),
        ("7 % 3 + -7 % 3", "0"),
        ("'a' + 1 + 2", "a12"),
        ("1 + 2 + 'a'", "3a"),
        ("'3' * '4'", "12"),
        ("1 / 0", "Infinity"),
        ("0 / 0", "NaN"),
        ("0.1 + 0.2", "0.30000000000000004"),
        ("5 & 3 | 8 ^ 1", "9"),
        ("-1 >>> 28", "15"),
        ("1 << 31", "-2147483648"),
        ("~5", "-6"),
        ("null == undefined", "true"),
        ("null === undefined", "false"),
        ("'1' == 1", "true"),
        ("0 == ''", "true"),
        ("NaN == NaN", "false"),
        ("[1] == 1", "true"),
        ("'b' > 'a'", "true"),
        ("'10' < '9'", "true"),
        ("10 < 9", "false"),
        ("typeof null + typeof 1 + typeof '' + typeof {} + typeof function(){} + typeof undefinedName", "objectnumberstringobjectfunctionundefined"),
        ("void 0", "undefined"),
        ("null ?? 'd'", "d"),
        ("0 ?? 'd'", "0"),
        ("0 || 'd'", "d"),
        ("1 && 2", "2"),
        ("let a = {b: null}; a?.b?.c", "undefined"),
        ("let a; a?.b.c.d", "undefined"),
        ("let o = {f() { return 4 }}; o.f?.() + (o.g?.() ?? 1)", "5"),
        ("let x = 1; x += 2; x *= 3; x **= 2; x", "81"),
        ("let x = null; x ??= 5; x ||= 7; x &&= 9; x", "9"),
        ("let i = 0; [i++, i++, ++i, i--, i]", "0,1,3,3,2"),
        ("let o = {n: 1}; o.n++; o['n'] += 10; o.n", "12"),
        ("1, 2, 3", "3"),
        ("true ? 'y' : 'n'", "y"),
        ("'x' in {x: 1}", "true"),
        ("[] instanceof Array && !({} instanceof Array)", "true"),
        ("delete ({a: 1}).a", "true"),
    ]);
}

#[test]
fn statements_and_scope() {
    check(&[
        ("var s = 0; for (var i = 0; i < 10; i++) { if (i == 5) continue; if (i == 8) break; s += i } s", "23"),
        ("let n = 0; while (n < 5) n++; n", "5"),
        ("let n = 0; do { n += 2 } while (n < 7); n", "8"),
        ("let r = []; for (const k in {a: 1, b: 2}) r.push(k); r.join()", "a,b"),
        ("let r = 0; for (const v of [1, 2, 3]) r += v; r", "6"),
        ("let r = ''; for (const c of 'ไทย') r = c + r; r", "ยทไ"),
        ("outer: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { if (j == 1) continue outer; if (i == 2) break outer; } } 'ok'", "ok"),
        ("let fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); fs.map(f => f()).join()", "0,1,2"),
        ("let fs = []; for (var i = 0; i < 3; i++) fs.push(() => i); fs.map(f => f()).join()", "3,3,3"),
        (
            "function f(x) { switch (x) { case 1: return 'one'; case 2: case 3: return 'few'; default: return 'many' } } [f(1), f(3), f(9)].join()",
            "one,few,many",
        ),
        ("let s = ''; switch (2) { case 1: s += 'a'; case 2: s += 'b'; case 3: s += 'c'; break; case 4: s += 'd' } s", "bc"),
        ("let x = 1; { let x = 2; } x", "1"),
        ("function f() { return v; var v = 3; } f()", "undefined"),
        ("f(); function f() { return 'hoisted' } f()", "hoisted"),
        ("try { x } catch (e) { e.name }", "ReferenceError"),
        ("try { let y = y + 1 } catch (e) { e.name }", "ReferenceError"),
        ("const c = 1; try { c = 2 } catch (e) { e.message }", "assignment to constant variable 'c'"),
        ("let log = []; try { try { throw 1 } finally { log.push('f') } } catch (e) { log.push(e) } log.join()", "f,1"),
        ("function f() { try { return 'try' } finally { 'cleanup' } } f()", "try"),
        ("function f() { try { throw 1 } catch { return 'caught' } } f()", "caught"),
        ("undeclared = 5; globalThis.undeclared", "5"),
        ("var g = 1; window.g", "1"),
    ]);
}

#[test]
fn functions_closures_this() {
    check(&[
        ("function add(a, b = 10, ...rest) { return a + b + rest.length } [add(1), add(1, 2), add(1, 2, 3, 4)].join()", "11,3,5"),
        ("const counter = (() => { let c = 0; return () => ++c })(); counter(); counter(); counter()", "3"),
        ("function f() { return arguments.length + arguments[0] } f(5, 6)", "7"),
        ("const o = { v: 7, get() { return this.v }, arrow: () => typeof this }; [o.get(), o.arrow()].join()", "7,object"),
        ("function F(x) { this.x = x } F.prototype.dbl = function () { return this.x * 2 }; new F(21).dbl()", "42"),
        ("function f() { return this } f() === globalThis", "true"),
        ("function f() { 'use strict'; return this } f() === undefined", "true"),
        ("const o = {x: 3}; function f(a) { return this.x + a } [f.call(o, 1), f.apply(o, [2]), f.bind(o, 3)()].join()", "4,5,6"),
        ("const fact = n => n <= 1 ? 1 : n * fact(n - 1); fact(10)", "3628800"),
        ("(function named() { return typeof named })()", "function"),
        ("const f = function () {}; f.name", "f"),
        ("const o = { m() {} }; o.m.name", "m"),
        ("function f(a, b) {} f.length", "2"),
        ("let f = (x, y) => ({x, y}); f(1, 2).y", "2"),
        ("[1, 2, 3].map(x => x * 2).filter(x => x > 2).reduce((a, b) => a + b, 0)", "10"),
    ]);
}

#[test]
fn classes() {
    check(&[
        ("class A { constructor(x) { this.x = x } get double() { return this.x * 2 } static make() { return new A(5) } } A.make().double", "10"),
        ("class A { hi() { return 'A' } } class B extends A { hi() { return 'B' + super.hi() } } new B().hi()", "BA"),
        ("class A { constructor(n) { this.n = n } } class B extends A { constructor() { super(3); this.m = this.n + 1 } } new B().m", "4"),
        ("class A { constructor(n) { this.n = n } } class B extends A {} new B(9).n", "9"),
        ("class P { x = 1; y = this.x + 1; static s = 'st' } [new P().y, P.s].join()", "2,st"),
        ("class A { f = 'a' } class B extends A { g = this.f + 'b' } new B().g", "ab"),
        ("class A {} try { A() } catch (e) { e.name }", "TypeError"),
        ("class B extends Object { constructor() { this.x = 1 } } try { new B() } catch (e) { e.name }", "ReferenceError"),
        (
            "class MyErr extends Error { constructor(m) { super(m); this.name = 'MyErr' } } try { throw new MyErr('boom') } catch (e) { [e instanceof MyErr, e instanceof Error, e.message, String(e)].join() }",
            "true,true,boom,MyErr: boom",
        ),
        ("class C { set v(x) { this._v = x * 10 } get v() { return this._v } } const c = new C(); c.v = 2; c.v", "20"),
        ("class A { static who() { return 'A' } } class B extends A {} B.who()", "A"),
        ("class Point { constructor(x, y) { Object.assign(this, {x, y}) } toString() { return `(${this.x}, ${this.y})` } } `${new Point(1, 2)}`", "(1, 2)"),
    ]);
}

#[test]
fn destructuring_spread_templates() {
    check(&[
        ("const [a, , b = 5, ...r] = [1, 2, undefined, 4, 5]; [a, b, r].join('|')", "1|5|4,5"),
        ("const {x, y: {z = 3} = {}, ...rest} = {x: 1, p: 2, q: 3}; [x, z, Object.keys(rest)].join('|')", "1|3|p,q"),
        ("let a = 1, b = 2; [a, b] = [b, a]; [a, b].join()", "2,1"),
        ("function f({name, age = 30} = {}) { return name + age } [f({name: 'n'}), f()].join()", "n30,NaN"),
        ("const o = {...{a: 1, b: 2}, b: 3}; JSON.stringify(o)", "{\"a\":1,\"b\":3}"),
        ("Math.max(...[1, 9, 3])", "9"),
        ("[...'ab', ...[1, 2]].length", "4"),
        ("`a${1 + 1}b${`n${'x'}`}c`", "a2bnxc"),
        ("`line1\nline2`.split('\\n').length", "2"),
        ("for (const [k, v] of Object.entries({a: 1})) k + v", "a1"),
        ("for (const [k, v] of new Map([['m', 2]])) k + v", "m2"),
    ]);
}

#[test]
fn strings() {
    check(&[
        ("'Hello'.toUpperCase() + 'ABC'.toLowerCase()", "HELLOabc"),
        ("'abcdef'.slice(1, -2) + '|' + 'abcdef'.substring(4, 1) + '|' + 'abcdef'.substr(-3, 2)", "bcd|bcd|de"),
        ("'  pad  '.trim() + '|' + 'x'.padStart(3, '-') + '|' + 'x'.padEnd(4, 'ab')", "pad|--x|xaba"),
        ("'a,b,,c'.split(',').length + ' ' + 'abc'.split('').join('-')", "4 a-b-c"),
        ("'a1b22c333'.split(/\\d+/).join('|')", "a|b|c|"),
        ("'hello world'.replace('o', '0') + '|' + 'hello world'.replaceAll('o', '0')", "hell0 world|hell0 w0rld"),
        ("'John Smith'.replace(/(\\w+)\\s(\\w+)/, '$2, $1')", "Smith, John"),
        ("'aaa'.replace(/a/g, (m, i) => i)", "012"),
        ("'2024-05-06'.replace(/(?<y>\\d+)-(?<m>\\d+)-(?<d>\\d+)/, '$<d>/$<m>/$<y>')", "06/05/2024"),
        ("'x'.repeat(3) + 'abc'.at(-1) + 'abc'.charAt(1) + 'abc'.charCodeAt(0)", "xxxcb97"),
        ("'abcabc'.indexOf('c') + ',' + 'abcabc'.lastIndexOf('c') + ',' + 'abc'.indexOf('z')", "2,5,-1"),
        ("'Hello'.includes('ell') && 'Hello'.startsWith('He') && 'Hello'.endsWith('lo')", "true"),
        ("'😀a'.length + ',' + [...'😀a'].length + ',' + '😀'.codePointAt(0)", "3,2,128512"),
        ("String.fromCharCode(72, 105) + String.fromCodePoint(0x0e01)", "Hiก"),
        ("'The Quick fox'.match(/[A-Z]/g).join()", "T,Q"),
        ("'abc'.match(/b(c)/).index + ',' + 'abc'.match(/b(c)/)[1]", "1,c"),
        ("'abc'.match(/z/)", "null"),
        ("'a-b_c'.search(/[_-]/)", "1"),
        ("'b'.localeCompare('a')", "1"),
        ("'ภาษาไทย'.length", "7"),
    ]);
}

#[test]
fn numbers_math() {
    check(&[
        ("(1234.5678).toFixed(2) + ' ' + (0.000001234).toPrecision(2) + ' ' + (255).toString(16) + ' ' + (255).toString(2)", "1234.57 0.0000012 ff 11111111"),
        ("(1234567.891).toLocaleString()", "1,234,567.891"),
        ("parseInt('42px') + parseInt('0x1F') + parseInt('101', 2) + parseFloat('3.5e1abc')", "113"),
        ("[parseInt('abc'), parseFloat('.'), Number(''), Number('12px'), Number(' 12 '), Number(null), Number(undefined)].join()", "NaN,NaN,0,NaN,12,0,NaN"),
        ("Number.isInteger(5.0) && !Number.isInteger(5.5) && Number.isSafeInteger(2 ** 53 - 1) && !Number.isSafeInteger(2 ** 53)", "true"),
        ("[Math.floor(-1.5), Math.ceil(1.2), Math.round(2.5), Math.round(-2.5), Math.trunc(-1.7), Math.sign(-3)].join()", "-2,2,3,-2,-1,-1"),
        ("[Math.max(), Math.min(), Math.max(1, NaN)].join()", "-Infinity,Infinity,NaN"),
        ("Math.abs(Math.sin(Math.PI)) < 1e-15 && Math.abs(Math.sqrt(2) - Math.SQRT2) < 1e-15", "true"),
        ("Math.hypot(3, 4) + Math.cbrt(27) + Math.log2(8) + Math.pow(2, 10)", "1035"),
        ("let r = Math.random(); r >= 0 && r < 1", "true"),
        ("1e21 + ' ' + 1e-7 + ' ' + 123e-20 + ' ' + -0", "1e+21 1e-7 1.23e-18 0"),
        ("0.1 * 3", "0.30000000000000004"),
        ("Math.imul(0xffffffff, 5)", "-5"),
    ]);
}

#[test]
fn arrays_objects_json() {
    check(&[
        ("const a = [3, 1, 10, 2]; a.sort(); a.join()", "1,10,2,3"),
        ("[3, 1, 10, 2].sort((x, y) => x - y).join()", "1,2,3,10"),
        ("[{n: 'b', k: 1}, {n: 'a', k: 1}, {n: 'c', k: 0}].sort((x, y) => x.k - y.k).map(o => o.n).join('')", "cba"),
        ("const a = [1, 2, 3, 4, 5]; const r = a.splice(1, 2, 'x'); a.join() + '|' + r.join()", "1,x,4,5|2,3"),
        ("[1, [2, [3, [4]]]].flat(2).join()", "1,2,3,4"),
        ("[1, 2, 3].includes(2) && [NaN].includes(NaN) && [NaN].indexOf(NaN) == -1", "true"),
        ("Array.from({length: 3}, (_, i) => i * i).join()", "0,1,4"),
        ("Array.from('abc').reverse().join('')", "cba"),
        ("Array(3).fill(7).join()", "7,7,7"),
        ("const a = []; a[5] = 1; a.length", "6"),
        ("const a = [1, 2, 3]; a.length = 1; a.join()", "1"),
        ("[1, 2, 3].findLast(x => x < 3) + [1, 2, 3].findIndex(x => x == 3)", "4"),
        ("[[1, 'a'], [2, 'b']].map(([n, s]) => s + n).join()", "a1,b2"),
        ("Object.entries({a: 1, b: 2}).map(e => e.join('=')).join('&')", "a=1&b=2"),
        ("Object.keys({b: 1, 2: 0, a: 1, 1: 0}).join()", "1,2,b,a"),
        ("const o = Object.freeze({x: 1}); o.x = 2; o.y = 3; JSON.stringify(o)", "{\"x\":1}"),
        ("const o = {}; Object.defineProperty(o, 'v', {get() { return 42 }}); o.v", "42"),
        ("const o = Object.create({inherited: 1}); o.own = 2; [o.inherited, o.hasOwnProperty('inherited'), Object.keys(o)].join()", "1,false,own"),
        ("JSON.stringify({a: [1, 'two', true, null, undefined], b: {c: 1.5}, f() {}, u: undefined})", "{\"a\":[1,\"two\",true,null,null],\"b\":{\"c\":1.5}}"),
        ("JSON.stringify({a: 1, b: [1, 2]}, null, 2)", "{\n  \"a\": 1,\n  \"b\": [\n    1,\n    2\n  ]\n}"),
        ("JSON.stringify('ไทย\\n\"')", "\"ไทย\\n\\\"\""),
        (
            "const v = JSON.parse('{\"a\": [1, 2.5, -3e2, \"x\\\\u0041\", true, null], \"b\": {}}'); [v.a.join(), typeof v.b].join('|')",
            "1,2.5,-300,xA,true,|object",
        ),
        ("JSON.stringify(JSON.parse('\"\\\\ud83d\\\\ude00\"'))", "\"😀\""),
        ("const m = new Map(); m.set('a', 1).set(NaN, 2); [m.get('a'), m.get(NaN), m.size, m.has('z')].join()", "1,2,2,false"),
        ("const s = new Set([1, 2, 2, 3]); s.add(1); [s.size, [...s].join('')].join()", "3,123"),
        ("Object.prototype.toString.call([]) + Object.prototype.toString.call(null)", "[object Array][object Null]"),
        ("String([1, [2, 3]]) + String({})", "1,2,3[object Object]"),
        ("({ valueOf() { return 5 } }) * 2", "10"),
    ]);
}

#[test]
fn dates_regexps_promises() {
    check(&[
        ("new Date(0).toISOString()", "1970-01-01T00:00:00.000Z"),
        ("new Date(Date.UTC(2024, 1, 29, 12, 30)).toISOString()", "2024-02-29T12:30:00.000Z"),
        ("const d = new Date('2023-07-04T10:20:30Z'); [d.getFullYear(), d.getMonth(), d.getDate(), d.getDay(), d.getHours()].join()", "2023,6,4,2,10"),
        ("Date.parse('2000-01-01') === 946684800000 && isNaN(Date.parse('not a date'))", "true"),
        ("Date.now() === 1700000000000", "true"),
        ("new Date(NaN).getTime()", "NaN"),
        ("JSON.stringify({d: new Date(0)})", "{\"d\":\"1970-01-01T00:00:00.000Z\"}"),
        (
            "const re = /(\\d+)/g; const s = 'a1b22'; const out = []; let m; while ((m = re.exec(s)) !== null) out.push(m[1] + '@' + m.index); out.join()",
            "1@1,22@3",
        ),
        ("/^[\\w.]+@\\w+\\.\\w+$/.test('a.b@c.de') && !/^\\d+$/.test('12a')", "true"),
        ("new RegExp('a+', 'i').test('xAAy') + ',' + /x/gi.flags + ',' + String(/a\\/b/)", "true,gi,/a\\/b/"),
        ("let log = []; Promise.resolve(1).then(v => log.push('then' + v)); log.push('sync'); log.join()", "sync"),
        ("var out = []; Promise.resolve(2).then(v => v * 2).then(v => out.push(v)); 0", "0"),
        ("var r; new Promise((res, rej) => rej(new Error('no'))).catch(e => r = e.message); 'x'", "x"),
        ("async function f() { return 5 } typeof f", "function"),
    ]);
    // Reactions run after the script (microtasks).
    let mut it = Interp::new();
    it.run("var out = []; Promise.resolve(2).then(v => v * 2).then(v => out.push(v)); Promise.all([1, Promise.resolve(2)]).then(a => out.push(a.join('+'))); Promise.reject(new Error('e')).finally(() => out.push('fin')).catch(e => out.push(e.message))").unwrap();
    let v = it.run("out.join()").unwrap();
    // As in browsers: the finally callback runs on the first tick, before the
    // reactions the first tick queues.
    assert_eq!(it.to_display_string(&v), "fin,4,1+2,e");
}

#[test]
fn timers_console_and_host_calls() {
    let mut it = Interp::new();
    it.now_ms = 1000.0;
    it.run("var seen = []; setTimeout((x) => seen.push('t' + x), 50, 'a'); const iv = setInterval(() => { seen.push('i'); if (seen.length > 3) clearInterval(iv) }, 10); const gone = setTimeout(() => seen.push('never'), 5); clearTimeout(gone); console.log('hi', {a: 1}, [1, 'x'])").unwrap();
    assert_eq!(it.console, ["hi { a: 1 } [ 1, \"x\" ]"]);
    for t in (1010..=1100).step_by(10) {
        it.run_timers(t as f64, 10);
    }
    let v = it.run("seen.join()").unwrap();
    assert_eq!(it.to_display_string(&v), "i,i,i,i,ta");
    assert!(it.timers.is_empty(), "{} timers left", it.timers.len());
    // An error in a timer goes to the console; others still run.
    it.run("setTimeout(() => { throw new TypeError('bad') }, 0); setTimeout(() => console.log('after'), 0)").unwrap();
    it.run_timers(2000.0, 10);
    assert!(it.console.iter().any(|l| l.contains("TypeError: bad")), "{:?}", it.console);
    assert!(it.console.iter().any(|l| l == "after"));
    // Strings are not run as code.
    assert!(it.run("setTimeout('alert(1)', 0)").is_err());
}

#[test]
fn syntax_and_runtime_errors() {
    check(&[
        ("let x =", "!SyntaxError: unexpected end of input"),
        ("1 +", "!SyntaxError: unexpected end of input"),
        ("let x = ;", "!SyntaxError: unexpected ';' at 8"),
        ("return 1", "!SyntaxError: return outside a function"),
        ("function* g() {}", "!SyntaxError: generator functions are not supported"),
        ("const z;", "!SyntaxError: const without a value"),
        ("a b", "!SyntaxError: unexpected 'b' at 2"),
        ("null.x", "!TypeError: cannot read properties of null (reading 'x')"),
        ("undefined.x = 1", "!TypeError: cannot set properties of undefined (setting 'x')"),
        ("let o = {}; o.f()", "!TypeError: o.f is not a function"),
        ("nope()", "!ReferenceError: nope is not defined"),
        ("new (() => 1)()", "!TypeError: not a constructor"),
        ("[].reduce((a, b) => a)", "!TypeError: reduce of empty array with no initial value"),
        ("JSON.parse('{bad}')", "!SyntaxError: unexpected token in JSON at position 1"),
        ("JSON.parse('[1,]')", "!SyntaxError: unexpected token in JSON at position 3"),
        ("const a = {}; a.self = a; JSON.stringify(a)", "!TypeError: converting circular structure to JSON"),
        ("new Array(-1)", "!RangeError: invalid array length"),
        ("'x'.repeat(-1)", "!RangeError: invalid count value"),
        ("(1).toFixed(101)", "!RangeError: toFixed() digits argument must be between 0 and 100"),
        ("new RegExp('(')", "!SyntaxError: invalid regular expression /(/: unterminated group"),
        ("throw 'plain'", "!plain"),
        ("decodeURIComponent('%E0%A4%A')", "!URIError: URI malformed"),
        ("Object.setPrototypeOf(Object.prototype, {})", "!TypeError: cyclic prototype chain"),
        ("const p = {}; const c = Object.create(p); try { Object.setPrototypeOf(p, c) } catch (e) { e.message }", "cyclic prototype chain"),
    ]);
}

#[test]
fn automatic_semicolons() {
    check(&[
        ("let a = 1\nlet b = 2\na + b", "3"),
        ("function f() { return\n 5 } f()", "undefined"),
        ("let i = 1\ni\n++\ni\ni", "2"),
        ("let x = 1\n;[1, 2].length", "2"),
        ("let s = 'a'\n// comment\n/* block\n */ s", "a"),
    ]);
}

#[test]
fn hostile_scripts_are_stopped() {
    // Infinite loop: stopped by the step budget, not catchable.
    let mut it = Interp::new();
    it.step_limit = 2_000_000;
    let t = std::time::Instant::now();
    let r = it.run("try { while (true) {} } catch (e) { 'caught' }");
    assert!(matches!(&r, Err(Value::Str(s)) if &**s == "script took too long"), "{r:?}");
    assert!(t.elapsed().as_secs() < 30);
    // The interpreter is usable afterwards.
    it.steps = 0;
    assert_eq!(it.run("1 + 1").ok().map(|v| it.to_display_string(&v)), Some(String::from("2")));

    // Runaway recursion: a catchable RangeError, within an 8 MiB stack (Ochre's main thread).
    let h = std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(|| {
            let mut it = Interp::new();
            let r = it.run("function f(n) { return f(n + 1) + 1 } try { f(0) } catch (e) { e.name + ': ' + e.message }");
            r.ok().map(|v| it.to_display_string(&v))
        })
        .unwrap();
    assert_eq!(h.join().unwrap(), Some(String::from("RangeError: maximum call stack size exceeded")));
    // Deep recursion through methods, getters, constructors and callbacks also stays in the stack.
    let h = std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(|| {
            let mut it = Interp::new();
            let srcs = [
                "const o = { get x() { return this.x } }; try { o.x } catch (e) { e.name }",
                "class A { constructor() { new A() } } try { new A() } catch (e) { e.name }",
                "function g(n) { return [n].map(x => g(x + 1)) } try { g(0) } catch (e) { e.name }",
                "const o = { toString() { return '' + this } }; try { '' + o } catch (e) { e.name }",
                "function h(n) { return JSON.parse('1', () => h(n + 1)) } try { h(0) } catch (e) { e.name }",
                "let a = []; a.push(a); try { String(a) } catch (e) { e.name }",
            ];
            srcs.iter().map(|s| it.run(s).map(|v| it.to_display_string(&v)).unwrap_or_else(|e| it.describe_error(&e))).collect::<Vec<_>>()
        })
        .unwrap();
    let got = h.join().unwrap();
    assert!(got.iter().all(|g| g == "RangeError" || g == "1" || g.starts_with("RangeError")), "{got:?}");

    // Deeply nested source is refused by the parser, not overflowing the stack.
    let h = std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(|| {
            let mut it = Interp::new();
            let a = it.run(&format!("{}1{}", "(".repeat(5000), ")".repeat(5000))).is_err();
            let b = it.run(&format!("{}{}", "[".repeat(5000), "]".repeat(5000))).is_err();
            let c = it.run(&format!("{}x{}", "{".repeat(5000), "}".repeat(5000))).is_err();
            let d = it.run(&format!("x = {}1", "-".repeat(5000))).is_err();
            let e = it.run(&"`${".repeat(500).to_string()).is_err();
            let f = it.run(&format!("1{}", " + 1".repeat(20_000))).is_ok();
            (a, b, c, d, e, f)
        })
        .unwrap();
    assert_eq!(h.join().unwrap(), (true, true, true, true, true, true));

    // Memory: huge strings and arrays are refused.
    check(&[
        ("let s = 'x'; try { while (true) s += s } catch (e) { e.name }", "RangeError"),
        ("try { new Array(1e9) } catch (e) { e.name }", "RangeError"),
        ("const a = []; a[7e6] = 1; a[1e10] = 2; [a.length, a[7e6], a[1e10]].join()", "0,1,2"),
        ("try { 'ab'.padStart(1e9) } catch (e) { e.name }", "RangeError"),
    ]);
    let mut it = Interp::new();
    it.step_limit = 50_000_000;
    let r = it.run("const keep = []; while (true) keep.push({})");
    assert!(matches!(&r, Err(Value::Str(s)) if s.contains("too many objects") || s.contains("too long")), "{r:?}");

    // Catastrophic regular expressions give up instead of hanging.
    let mut it = Interp::new();
    let t = std::time::Instant::now();
    let r = it.run("/(a+)+$/.test('a'.repeat(30) + 'b')");
    assert!(r.is_ok());
    assert!(t.elapsed().as_secs() < 20);

    // Too many timers and promise reactions are bounded.
    check(&[("try { for (;;) setTimeout(() => 0, 1000) } catch (e) { e.name }", "RangeError")]);
    let mut it = Interp::new();
    it.run("function loop() { Promise.resolve().then(loop) } loop()").unwrap();
    assert!(it.console.iter().any(|l| l.contains("too many promise reactions")));
}

#[test]
fn garbage_is_collected() {
    let mut it = Interp::new();
    let base = it.live_objects();
    it.run("for (let i = 0; i < 20000; i++) { const tmp = {a: [i], b: {c: i}} } var kept = {v: [1, 2, 3]}").unwrap();
    assert!(it.live_objects() > base + 20_000);
    it.collect();
    assert!(it.live_objects() < base + 200, "{} live after collection (started with {base})", it.live_objects());
    // What is reachable survives and still works.
    let v = it.run("kept.v.join() + typeof Math.max + [1, 2].map(x => x + 1)").unwrap();
    assert_eq!(it.to_display_string(&v), "1,2,3function2,3");
    // Roots held by the embedding program survive too.
    let f = it.run("(() => { const secret = {n: 7}; return () => secret.n })()").unwrap();
    it.roots.push(f.clone());
    it.collect();
    let r = it.call_from_host(&f, Value::Undefined, std::vec::Vec::new()).unwrap();
    assert_eq!(it.to_display_string(&r), "7");
}

#[test]
fn realistic_page_script() {
    // The kind of code pages run: a tiny model/view with string building.
    let src = r#"
        const todos = [{title: 'ซื้อนม', done: false}, {title: 'Write tests', done: true}];
        class View {
            #unused = 0;
            constructor(items) { this.items = items }
            render() {
                return '<ul>' + this.items.map(({title, done}, i) =>
                    `<li class="${done ? 'done' : ''}" data-i="${i}">${title.replace(/</g, '&lt;')}</li>`).join('') + '</ul>';
            }
            get remaining() { return this.items.filter(t => !t.done).length }
        }
        const v = new View(todos);
        const counts = todos.reduce((acc, t) => ({...acc, [t.done ? 'done' : 'open']: (acc[t.done ? 'done' : 'open'] ?? 0) + 1}), {});
        `${v.render()}|${v.remaining}|${JSON.stringify(counts)}`
    "#;
    assert_eq!(run(src), "<ul><li class=\"\" data-i=\"0\">ซื้อนม</li><li class=\"done\" data-i=\"1\">Write tests</li></ul>|1|{\"open\":1,\"done\":1}");
}
