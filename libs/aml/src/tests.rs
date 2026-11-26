//! Tests with AML encoded by hand (following the grammar of the ACPI
//! specification), a recording host, and hostile input.

use super::*;
use std::collections::HashMap;

// ---- an AML encoder ------------------------------------------------------------------

fn length_bytes(v: usize) -> Vec<u8> {
    if v <= 0x3f {
        vec![v as u8]
    } else if v < 1 << 12 {
        vec![0x40 | (v & 0xf) as u8, (v >> 4) as u8]
    } else if v < 1 << 20 {
        vec![0x80 | (v & 0xf) as u8, (v >> 4) as u8, (v >> 12) as u8]
    } else {
        vec![0xc0 | (v & 0xf) as u8, (v >> 4) as u8, (v >> 12) as u8, (v >> 20) as u8]
    }
}

/// PkgLength + body (the length counts its own bytes).
fn pkg(body: Vec<u8>) -> Vec<u8> {
    for n in 1..=4usize {
        let total = body.len() + n;
        let enc = length_bytes(total);
        if enc.len() == n {
            let mut v = enc;
            v.extend(body);
            return v;
        }
    }
    panic!("too long");
}

fn name(path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut p = path;
    if let Some(r) = p.strip_prefix('\\') {
        out.push(b'\\');
        p = r;
    }
    while let Some(r) = p.strip_prefix('^') {
        out.push(b'^');
        p = r;
    }
    let segs: Vec<Vec<u8>> = if p.is_empty() {
        vec![]
    } else {
        p.split('.')
            .map(|s| {
                let mut b = s.as_bytes().to_vec();
                b.resize(4, b'_');
                b
            })
            .collect()
    };
    match segs.len() {
        0 => out.push(0),
        1 => out.extend(&segs[0]),
        2 => {
            out.push(0x2e);
            out.extend(&segs[0]);
            out.extend(&segs[1]);
        }
        n => {
            out.push(0x2f);
            out.push(n as u8);
            for s in segs {
                out.extend(s);
            }
        }
    }
    out
}

fn int(v: u64) -> Vec<u8> {
    match v {
        0 => vec![0x00],
        1 => vec![0x01],
        u64::MAX => vec![0xff],
        v if v <= 0xff => vec![0x0a, v as u8],
        v if v <= 0xffff => {
            let mut x = vec![0x0b];
            x.extend((v as u16).to_le_bytes());
            x
        }
        v if v <= 0xffff_ffff => {
            let mut x = vec![0x0c];
            x.extend((v as u32).to_le_bytes());
            x
        }
        v => {
            let mut x = vec![0x0e];
            x.extend(v.to_le_bytes());
            x
        }
    }
}

fn string(s: &str) -> Vec<u8> {
    let mut v = vec![0x0d];
    v.extend(s.as_bytes());
    v.push(0);
    v
}

fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.concat()
}

fn scope(path: &str, body: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0x10], pkg(cat(&[name(path), body]))])
}
fn device(path: &str, body: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0x5b, 0x82], pkg(cat(&[name(path), body]))])
}
fn method(path: &str, argc: u8, body: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0x14], pkg(cat(&[name(path), vec![argc], body]))])
}
fn name_op(path: &str, val: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0x08], name(path), val])
}
fn package(elems: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![elems.len() as u8];
    for e in elems {
        body.extend(e);
    }
    cat(&[vec![0x12], pkg(body)])
}
fn buffer(bytes: &[u8]) -> Vec<u8> {
    cat(&[vec![0x11], pkg(cat(&[int(bytes.len() as u64), bytes.to_vec()]))])
}
fn ret(x: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0xa4], x])
}
fn store(src: Vec<u8>, dst: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0x70], src, dst])
}
fn if_(cond: Vec<u8>, body: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0xa0], pkg(cat(&[cond, body]))])
}
fn else_(body: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0xa1], pkg(body)])
}
fn while_(cond: Vec<u8>, body: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0xa2], pkg(cat(&[cond, body]))])
}
fn local(n: u8) -> Vec<u8> {
    vec![0x60 + n]
}
fn arg(n: u8) -> Vec<u8> {
    vec![0x68 + n]
}
fn op2(op: u8, a: Vec<u8>, b: Vec<u8>, target: Vec<u8>) -> Vec<u8> {
    cat(&[vec![op], a, b, target])
}
fn add(a: Vec<u8>, b: Vec<u8>) -> Vec<u8> {
    op2(0x72, a, b, vec![0])
}
fn lequal(a: Vec<u8>, b: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0x93], a, b])
}
fn lless(a: Vec<u8>, b: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0x95], a, b])
}
fn increment(x: Vec<u8>) -> Vec<u8> {
    cat(&[vec![0x75], x])
}
fn notify(obj: &str, v: u64) -> Vec<u8> {
    cat(&[vec![0x86], name(obj), int(v)])
}
fn opregion(n: &str, space: u8, off: u64, len: u64) -> Vec<u8> {
    cat(&[vec![0x5b, 0x80], name(n), vec![space], int(off), int(len)])
}
/// Field list entries: ("", bits) is a reserved gap.
fn field(region: &str, flags: u8, fields: &[(&str, usize)]) -> Vec<u8> {
    let mut body = cat(&[name(region), vec![flags]]);
    for (n, bits) in fields {
        if n.is_empty() {
            body.push(0);
        } else {
            let mut s = n.as_bytes().to_vec();
            s.resize(4, b'_');
            body.extend(s);
        }
        body.extend(length_bytes(*bits));
    }
    cat(&[vec![0x5b, 0x81], pkg(body)])
}
fn index_field(index: &str, data: &str, flags: u8, fields: &[(&str, usize)]) -> Vec<u8> {
    let mut body = cat(&[name(index), name(data), vec![flags]]);
    for (n, bits) in fields {
        let mut s = n.as_bytes().to_vec();
        s.resize(4, b'_');
        body.extend(s);
        body.extend(length_bytes(*bits));
    }
    cat(&[vec![0x5b, 0x86], pkg(body)])
}
fn eisaid(s: &str) -> u64 {
    let b = s.as_bytes();
    let c = |x: u8| (x - 0x40) as u32;
    let v0 = (c(b[0]) << 2) | (c(b[1]) >> 3);
    let v1 = ((c(b[1]) & 7) << 5) | c(b[2]);
    let hex = u16::from_str_radix(&s[3..7], 16).unwrap();
    (v0 | v1 << 8 | ((hex >> 8) as u32) << 16 | ((hex & 0xff) as u32) << 24) as u64
}

// ---- a recording host ----------------------------------------------------------------

#[derive(Default)]
struct Mock {
    io: HashMap<u16, u8>,
    mem: HashMap<u64, u8>,
    writes: Vec<(u16, u8, u64)>,
    notes: Vec<(String, u64)>,
    slept: u64,
}

impl Host for Mock {
    fn read_io(&mut self, port: u16, width: u8) -> u64 {
        (0..width as u16).fold(0, |a, i| a | (*self.io.get(&(port + i)).unwrap_or(&0) as u64) << (8 * i))
    }
    fn write_io(&mut self, port: u16, width: u8, value: u64) {
        self.writes.push((port, width, value));
        for i in 0..width as u16 {
            self.io.insert(port + i, (value >> (8 * i)) as u8);
        }
    }
    fn read_mem(&mut self, addr: u64, width: u8) -> u64 {
        (0..width as u64).fold(0, |a, i| a | (*self.mem.get(&(addr + i)).unwrap_or(&0) as u64) << (8 * i))
    }
    fn write_mem(&mut self, addr: u64, width: u8, value: u64) {
        for i in 0..width as u64 {
            self.mem.insert(addr + i, (value >> (8 * i)) as u8);
        }
    }
    fn notify(&mut self, path: &str, value: u64) {
        self.notes.push((path.to_string(), value));
    }
    fn sleep_ms(&mut self, ms: u64) {
        self.slept += ms;
    }
}

fn load(aml: Vec<u8>) -> (Aml, Mock) {
    let mut a = Aml::new();
    let mut h = Mock::default();
    let s = a.load_table(&aml, &mut h);
    assert_eq!(s.errors, 0, "load errors");
    (a, h)
}

const ONES: u64 = u64::MAX;

// ---- tests ---------------------------------------------------------------------------

#[test]
fn sleep_state_package() {
    let (mut a, mut h) = load(cat(&[name_op("\\_S5", package(&[int(5), int(0), int(0), int(0)])), name_op("_S3", package(&[int(1), int(1)]))]));
    let v = a.evaluate("\\_S5", &[], &mut h).unwrap();
    assert_eq!(v, Value::Package(vec![Value::Integer(5), Value::Integer(0), Value::Integer(0), Value::Integer(0)]));
    assert!(a.exists("\\_S3"));
    assert_eq!(a.evaluate("\\_S4", &[], &mut h), Err(Error::NotFound("\\_S4_".into())));
}

#[test]
fn methods_loops_and_arithmetic() {
    // Method(TEST, 1) { Local0 = 0; While (Local0 < Arg0) { Local0++ }
    //   If (Local0 == 10) { Return (Local0 + 5) } Else { Return (0) } }
    let body = cat(&[
        store(int(0), local(0)),
        while_(lless(local(0), arg(0)), increment(local(0))),
        if_(lequal(local(0), int(10)), ret(add(local(0), int(5)))),
        else_(ret(int(0))),
    ]);
    let divide = cat(&[vec![0x78], arg(0), arg(1), local(1), local(2)]);
    let (mut a, mut h) = load(cat(&[
        method("TEST", 1, body),
        // Method(DIVR, 2) { Divide(Arg0, Arg1, Local1, Local2); Return (Local1 * 1000 + Local2) }
        method("DIVR", 2, cat(&[divide, ret(add(op2(0x77, local(1), int(1000), vec![0]), local(2)))])),
        method("SHFT", 0, ret(op2(0x79, int(1), int(70), vec![0]))),
        method("BITS", 0, ret(cat(&[vec![0x81], int(0x50), vec![0]]))),
    ]));
    assert_eq!(a.evaluate("TEST", &[Value::Integer(10)], &mut h), Ok(Value::Integer(15)));
    assert_eq!(a.evaluate("TEST", &[Value::Integer(3)], &mut h), Ok(Value::Integer(0)));
    assert_eq!(a.evaluate("DIVR", &[Value::Integer(17), Value::Integer(5)], &mut h), Ok(Value::Integer(2003)));
    assert_eq!(a.evaluate("DIVR", &[Value::Integer(1), Value::Integer(0)], &mut h), Err(Error::DivideByZero));
    // Shifts past 63 give 0 instead of overflowing.
    assert_eq!(a.evaluate("SHFT", &[], &mut h), Ok(Value::Integer(0)));
    assert_eq!(a.evaluate("BITS", &[], &mut h), Ok(Value::Integer(7)));
    // Wrong number of arguments.
    assert_eq!(a.evaluate("TEST", &[], &mut h), Err(Error::Type));
}

#[test]
fn names_resolve_upwards_and_by_prefix() {
    let (mut a, mut h) = load(scope(
        "\\_SB",
        cat(&[
            name_op("VAL1", int(7)),
            device(
                "PCI0",
                cat(&[
                    name_op("VAL2", int(9)),
                    device(
                        "LPCB",
                        cat(&[
                            // Found by searching up from \_SB.PCI0.LPCB.
                            method("GET1", 0, ret(name("VAL1"))),
                            // In a method the scope is the method: ^ is LPCB, ^^ is PCI0.
                            method("GET2", 0, ret(name("^^VAL2"))),
                            method("GET4", 0, ret(name("^LPV"))),
                            name_op("LPV", int(4)),
                            method("GET3", 0, ret(name("\\_SB.PCI0.VAL2"))),
                        ]),
                    ),
                ]),
            ),
        ]),
    ));
    assert_eq!(a.evaluate("\\_SB.PCI0.LPCB.GET1", &[], &mut h), Ok(Value::Integer(7)));
    assert_eq!(a.evaluate("\\_SB.PCI0.LPCB.GET2", &[], &mut h), Ok(Value::Integer(9)));
    assert_eq!(a.evaluate("\\_SB.PCI0.LPCB.GET3", &[], &mut h), Ok(Value::Integer(9)));
    assert_eq!(a.evaluate("\\_SB.PCI0.LPCB.GET4", &[], &mut h), Ok(Value::Integer(4)));
    assert!(a.exists("\\_SB.PCI0.LPCB"));
}

#[test]
fn fields_read_and_write_ports() {
    let (mut a, mut h) = load(cat(&[
        opregion("PRT0", 1, 0x80, 4),
        // ByteAcc, Preserve: P80 = 8 bits, P81 = 8 bits.
        field("PRT0", 0x01, &[("P80", 8), ("P81", 8)]),
        // WordAcc, Preserve: a 3-bit field in the second byte.
        field("PRT0", 0x02, &[("", 8), ("", 2), ("MID", 3)]),
        method("WR", 0, cat(&[store(int(0x5a), name("P81")), ret(name("P81"))])),
        method("WM", 1, store(arg(0), name("MID"))),
    ]));
    assert_eq!(a.evaluate("WR", &[], &mut h), Ok(Value::Integer(0x5a)));
    assert!(h.writes.contains(&(0x81, 1, 0x5a)));
    // 0x5a = 0101_1010; bits 2..5 of byte 0x81 set to 0b111, the rest kept.
    a.evaluate("WM", &[Value::Integer(7)], &mut h).unwrap();
    assert_eq!(h.io[&0x81], 0x5a | 0b0001_1100);
    // Reading a field reads the port.
    h.io.insert(0x80, 0x33);
    assert_eq!(a.evaluate("P80", &[], &mut h), Ok(Value::Integer(0x33)));
}

#[test]
fn index_fields_go_through_index_and_data() {
    let (mut a, mut h) = load(cat(&[
        opregion("CMOS", 1, 0x70, 2),
        field("CMOS", 0x01, &[("IDX", 8), ("DAT", 8)]),
        index_field("IDX", "DAT", 0x01, &[("", 0), ("SEC", 8), ("", 8), ("MIN", 8)]),
        method("RMIN", 0, ret(name("MIN"))),
    ]));
    h.io.insert(0x71, 0x42);
    assert_eq!(a.evaluate("RMIN", &[], &mut h), Ok(Value::Integer(0x42)));
    // The index register was set to the byte offset of MIN (2) before reading.
    assert!(h.writes.contains(&(0x70, 1, 2)));
}

#[test]
fn power_button_notify_and_devices() {
    let (mut a, mut h) = load(scope(
        "\\_SB",
        cat(&[
            device("PWRB", name_op("_HID", int(eisaid("PNP0C0C")))),
            device(
                "BAT0",
                cat(&[
                    name_op("_HID", int(eisaid("PNP0C0A"))),
                    method("_STA", 0, ret(int(0x1f))),
                    method("_BST", 0, ret(package(&[int(0), int(100), int(5000), int(12000)]))),
                ]),
            ),
            device("LID0", cat(&[name_op("_HID", string("PNP0C0D")), method("_LID", 0, ret(int(1)))])),
            device("GED", method("_EVT", 1, if_(lequal(arg(0), int(1)), notify("PWRB", 0x80)))),
        ]),
    ));
    assert_eq!(eisa_id(eisaid("PNP0C0A")), "PNP0C0A");
    a.evaluate("\\_SB.GED._EVT", &[Value::Integer(1)], &mut h).unwrap();
    a.evaluate("\\_SB.GED._EVT", &[Value::Integer(2)], &mut h).unwrap();
    assert_eq!(h.notes, vec![("\\_SB_.PWRB".to_string(), 0x80)]);
    assert_eq!(a.devices_with_hid("PNP0C0A", &mut h), vec!["\\_SB_.BAT0".to_string()]);
    assert_eq!(a.devices_with_hid("PNP0C0C", &mut h), vec!["\\_SB_.PWRB".to_string()]);
    assert_eq!(a.devices_with_hid("PNP0C0D", &mut h), vec!["\\_SB_.LID0".to_string()]);
    assert_eq!(a.status("\\_SB.BAT0", &mut h), 0x1f);
    assert_eq!(a.status("\\_SB.PWRB", &mut h), 0x0f);
    let bst = a.evaluate("\\_SB.BAT0._BST", &[], &mut h).unwrap();
    assert_eq!(bst.as_package().unwrap()[2], Value::Integer(5000));
}

#[test]
fn buffers_fields_index_sizeof() {
    let (mut a, mut h) = load(cat(&[
        name_op("BUF0", buffer(&[1, 2, 3, 4, 5, 6, 7, 8])),
        name_op("PKG0", package(&[int(10), int(20), int(30)])),
        // Method(T1) { CreateDWordField(BUF0, 4, DW1); DW1 = 0x11223344; Return (DerefOf(Index(BUF0, 5))) }
        method(
            "T1",
            0,
            cat(&[
                vec![0x8a],
                name("BUF0"),
                int(4),
                name("DW1"),
                store(int(0x1122_3344), name("DW1")),
                ret(cat(&[vec![0x83, 0x88], name("BUF0"), int(5), vec![0]])),
            ]),
        ),
        method("T2", 0, ret(cat(&[vec![0x87], name("PKG0")]))),
        method("T3", 0, ret(cat(&[vec![0x83, 0x88], name("PKG0"), int(2), vec![0]]))),
        // Store into a package element through Index.
        method(
            "T4",
            0,
            cat(&[store(int(99), cat(&[vec![0x88], name("PKG0"), int(0), vec![0]])), ret(cat(&[vec![0x83, 0x88], name("PKG0"), int(0), vec![0]]))]),
        ),
        // Index past the end.
        method("T5", 0, ret(cat(&[vec![0x83, 0x88], name("PKG0"), int(9), vec![0]]))),
    ]));
    assert_eq!(a.evaluate("T1", &[], &mut h), Ok(Value::Integer(0x33)));
    // The field made inside the method is gone afterwards.
    assert!(!a.exists("DW1"));
    assert_eq!(a.evaluate("BUF0", &[], &mut h), Ok(Value::Buffer(vec![1, 2, 3, 4, 0x44, 0x33, 0x22, 0x11])));
    assert_eq!(a.evaluate("T2", &[], &mut h), Ok(Value::Integer(3)));
    assert_eq!(a.evaluate("T3", &[], &mut h), Ok(Value::Integer(30)));
    assert_eq!(a.evaluate("T4", &[], &mut h), Ok(Value::Integer(99)));
    assert_eq!(a.evaluate("T5", &[], &mut h), Err(Error::Limit));
}

#[test]
fn osi_and_strings() {
    let osi = |s: &str| cat(&[name("\\_OSI"), string(s)]);
    let (mut a, mut h) = load(cat(&[
        name_op("WIN", int(0)),
        name_op("LNX", int(0)),
        // Top-level code runs at load.
        if_(osi("Windows 2015"), store(int(1), name("WIN"))),
        if_(osi("Linux"), store(int(1), name("LNX"))),
        method("CMP", 1, ret(lequal(arg(0), string("abc")))),
        method("CAT", 0, ret(cat(&[vec![0x73], string("ab"), string("cd"), vec![0]]))),
    ]));
    assert_eq!(a.evaluate("WIN", &[], &mut h), Ok(Value::Integer(1)));
    assert_eq!(a.evaluate("LNX", &[], &mut h), Ok(Value::Integer(0)));
    assert_eq!(a.evaluate("CMP", &[Value::String("abc".into())], &mut h), Ok(Value::Integer(ONES)));
    assert_eq!(a.evaluate("CMP", &[Value::String("abd".into())], &mut h), Ok(Value::Integer(0)));
    assert_eq!(a.evaluate("CAT", &[], &mut h), Ok(Value::String("abcd".into())));
}

#[test]
fn endless_loops_and_recursion_are_stopped() {
    let (mut a, mut h) = load(cat(&[
        method("LOOP", 0, while_(int(1), vec![0xa3])),
        method("RECU", 0, ret(name("RECU"))),
        method("HUGE", 0, ret(cat(&[vec![0x11], pkg(int(0xffff_ffff))]))),
        method("PKGS", 0, ret(cat(&[vec![0x13], pkg(int(1 << 30))]))),
        method("SLEP", 0, cat(&[vec![0x5b, 0x22], int(1_000_000)])),
    ]));
    assert_eq!(a.evaluate("LOOP", &[], &mut h), Err(Error::Limit));
    assert_eq!(a.evaluate("RECU", &[], &mut h), Err(Error::Limit));
    assert_eq!(a.evaluate("HUGE", &[], &mut h), Err(Error::Limit));
    assert_eq!(a.evaluate("PKGS", &[], &mut h), Err(Error::Limit));
    // Sleep is capped at 10 s.
    a.evaluate("SLEP", &[], &mut h).unwrap();
    assert_eq!(h.slept, 10_000);
    // Still usable afterwards.
    assert!(a.exists("LOOP"));
}

#[test]
fn deep_nesting_is_refused_not_overflowed() {
    // Add(Add(Add(...))) 2000 deep.
    let mut e = int(1);
    for _ in 0..2000 {
        e = add(e, int(1));
    }
    let (mut a, mut h) = load(method("DEEP", 0, ret(e)));
    assert_eq!(a.evaluate("DEEP", &[], &mut h), Err(Error::Limit));
    // Scopes nested 500 deep in a table: loads what it can, without crashing.
    let mut s = name_op("LEAF", int(1));
    for i in 0..500 {
        s = scope(&format!("S{:03}", i % 1000), s);
    }
    let mut a2 = Aml::new();
    let st = a2.load_table(&s, &mut h);
    assert!(st.errors > 0);
}

#[test]
fn regions_refuse_access_outside_them() {
    let (mut a, mut h) = load(cat(&[
        opregion("SMAL", 1, 0x400, 1),
        // A field that claims more than the 1-byte region holds.
        field("SMAL", 0x01, &[("OK", 8), ("OUT", 8)]),
        opregion("HIGH", 1, 0xffff, 4),
        field("HIGH", 0x03, &[("WRAP", 32)]),
    ]));
    assert_eq!(a.evaluate("OK", &[], &mut h), Ok(Value::Integer(0)));
    assert_eq!(a.evaluate("OUT", &[], &mut h), Err(Error::Limit));
    // An I/O region running past port 0xFFFF.
    assert_eq!(a.evaluate("WRAP", &[], &mut h), Err(Error::Limit));
}

#[test]
fn truncated_tables_never_panic() {
    let full = cat(&[
        name_op("\\_S5", package(&[int(5), int(0)])),
        scope(
            "\\_SB",
            cat(&[
                device("PWRB", name_op("_HID", int(eisaid("PNP0C0C")))),
                opregion("PRT0", 1, 0x80, 4),
                field("PRT0", 0x01, &[("P80", 8)]),
                method("M1", 1, cat(&[store(arg(0), name("P80")), while_(lless(local(0), int(3)), increment(local(0))), ret(local(0))])),
            ]),
        ),
    ]);
    for n in 0..full.len() {
        let mut a = Aml::new();
        let mut h = Mock::default();
        a.load_table(&full[..n], &mut h);
        let _ = a.evaluate("\\_SB.M1", &[Value::Integer(1)], &mut h);
        let _ = a.evaluate("\\_S5", &[], &mut h);
    }
    // Every single byte changed, everywhere.
    for i in 0..full.len() {
        for b in [0x00u8, 0x5b, 0xff, 0x14, 0x12, 0x2f] {
            let mut t = full.clone();
            t[i] = b;
            let mut a = Aml::new();
            let mut h = Mock::default();
            a.load_table(&t, &mut h);
            let _ = a.evaluate("\\_SB.M1", &[Value::Integer(1)], &mut h);
        }
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut x = 0x2545_f491_4f6c_dd1du64;
    for _ in 0..3000 {
        let len = (x % 200) as usize;
        let mut t = Vec::with_capacity(len);
        for _ in 0..len {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            t.push(x as u8);
        }
        let mut a = Aml::new();
        let mut h = Mock::default();
        a.load_table(&t, &mut h);
        // Evaluate whatever got defined.
        let names: Vec<String> = a.ns.keys().cloned().collect();
        for n in names.iter().take(20) {
            let _ = a.evaluate(n, &[], &mut h);
        }
    }
}

#[test]
fn bad_input_through_the_api() {
    let mut a = Aml::new();
    let mut h = Mock::default();
    assert!(matches!(a.evaluate("\\NOPE", &[], &mut h), Err(Error::NotFound(_))));
    assert_eq!(a.evaluate("", &[], &mut h), Ok(Value::Ref(Box::new(Loc::Named("\\".into())))));
    // Aliases that loop.
    let t = cat(&[vec![0x06], name("AAAA"), name("BBBB"), vec![0x06], name("BBBB"), name("AAAA")]);
    a.load_table(&t, &mut h);
    assert_eq!(a.evaluate("AAAA", &[], &mut h), Err(Error::Limit));
    assert_eq!(normalize("\\_SB.PCI0"), "\\_SB_.PCI0");
}
