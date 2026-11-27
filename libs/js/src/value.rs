//! Values and the conversions between them that do not need the heap.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};

pub type ObjId = u32;

#[derive(Clone, Debug)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    Obj(ObjId),
}

impl Value {
    pub fn str(s: &str) -> Value {
        Value::Str(Rc::from(s))
    }
    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }
    pub fn as_obj(&self) -> Option<ObjId> {
        match self {
            Value::Obj(o) => Some(*o),
            _ => None,
        }
    }
    /// ToBoolean.
    pub fn truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0 && !n.is_nan(),
            Value::Str(s) => !s.is_empty(),
            Value::Obj(_) => true,
        }
    }
    /// Same value for `===` (objects by identity).
    pub fn strict_eq(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Num(a), Value::Num(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Obj(a), Value::Obj(b)) => a == b,
            _ => false,
        }
    }
    /// SameValueZero (Map keys, `includes`): NaN equals NaN.
    pub fn same_value_zero(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Num(a), Value::Num(b)) if a.is_nan() && b.is_nan() => true,
            _ => self.strict_eq(o),
        }
    }
}

/// ToNumber of a string (StringToNumber).
pub fn str_to_num(s: &str) -> f64 {
    let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if t.is_empty() {
        return 0.0;
    }
    let (neg, body) = match t.as_bytes()[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    if body == "Infinity" {
        return if neg { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    if t.len() > 2 && t.as_bytes()[0] == b'0' {
        let radix = match t.as_bytes()[1] | 0x20 {
            b'x' => 16,
            b'o' => 8,
            b'b' => 2,
            _ => 0,
        };
        if radix != 0 {
            let mut v = 0f64;
            for c in t[2..].chars() {
                match c.to_digit(radix) {
                    Some(d) => v = v * radix as f64 + d as f64,
                    None => return f64::NAN,
                }
            }
            return v;
        }
    }
    // Only decimal literal syntax (no "1_000", "inf", "nan", "1e").
    let ok = body.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-'))
        && body.bytes().next().is_some_and(|c| c.is_ascii_digit() || c == b'.')
        && body.bytes().any(|c| c.is_ascii_digit());
    if !ok {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// Number::toString (shortest round-trip digits, JavaScript's layout).
pub fn num_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if n < 0.0 {
        return format!("-{}", num_to_string(-n));
    }
    // Shortest digits and exponent from Rust's formatting: "d.ddde±x".
    let e = format!("{n:e}");
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let nexp = exp + 1; // position of the decimal point
    if k <= nexp && nexp <= 21 {
        let mut s = digits;
        for _ in 0..nexp - k {
            s.push('0');
        }
        s
    } else if 0 < nexp && nexp <= 21 {
        format!("{}.{}", &digits[..nexp as usize], &digits[nexp as usize..])
    } else if -6 < nexp && nexp <= 0 {
        let mut s = String::from("0.");
        for _ in 0..-nexp {
            s.push('0');
        }
        s.push_str(&digits);
        s
    } else {
        let sign = if nexp - 1 < 0 { '-' } else { '+' };
        let ex = (nexp - 1).abs();
        if k == 1 { format!("{digits}e{sign}{ex}") } else { format!("{}.{}e{sign}{ex}", &digits[..1], &digits[1..]) }
    }
}

/// Number.prototype.toString(radix) for radix other than 10.
pub fn num_to_radix(n: f64, radix: u32) -> String {
    if !n.is_finite() || radix == 10 {
        return num_to_string(n);
    }
    let neg = n < 0.0;
    let mut v = n.abs();
    let mut int = trunc(v);
    v -= int;
    let mut digits = alloc::vec::Vec::new();
    if int == 0.0 {
        digits.push('0');
    }
    while int >= 1.0 {
        let d = (int % radix as f64) as u32;
        digits.push(core::char::from_digit(d, radix).unwrap_or('0'));
        int = trunc((int - d as f64) / radix as f64);
    }
    digits.reverse();
    let mut s: String = digits.into_iter().collect();
    if v > 0.0 {
        s.push('.');
        for _ in 0..20 {
            v *= radix as f64;
            let d = trunc(v) as u32;
            s.push(core::char::from_digit(d, radix).unwrap_or('0'));
            v -= d as f64;
            if v == 0.0 {
                break;
            }
        }
    }
    if neg { format!("-{s}") } else { s }
}

/// Integer part (toward zero).
pub fn trunc(x: f64) -> f64 {
    cmath::trunc(x)
}

/// Whether a finite number has no fractional part.
pub fn is_int(x: f64) -> bool {
    x.is_finite() && cmath::trunc(x) == x
}

/// ToInt32.
pub fn to_int32(n: f64) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    let m = trunc(n) % 4294967296.0;
    let m = if m < 0.0 { m + 4294967296.0 } else { m };
    m as u32 as i32
}

pub fn to_uint32(n: f64) -> u32 {
    to_int32(n) as u32
}

/// An array index from a property name ("0", "12"; not "01" or "-1").
pub fn array_index(s: &str) -> Option<usize> {
    if s.is_empty() || s.len() > 10 || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok().filter(|&v| v < u32::MAX as u64).map(|v| v as usize)
}

/// JSON / source form of a string.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Length in UTF-16 code units (JavaScript's string length).
pub fn utf16_len(s: &str) -> usize {
    if s.is_ascii() { s.len() } else { s.encode_utf16().count() }
}

/// UTF-16 units of a string.
pub fn utf16(s: &str) -> alloc::vec::Vec<u16> {
    s.encode_utf16().collect()
}

/// A string from UTF-16 units (lone surrogates become U+FFFD).
pub fn from_utf16(u: &[u16]) -> String {
    char::decode_utf16(u.iter().copied()).map(|r| r.unwrap_or('\u{fffd}')).collect()
}

/// A substring by UTF-16 positions (clamped).
pub fn utf16_slice(s: &str, start: usize, end: usize) -> String {
    if s.is_ascii() {
        let e = end.min(s.len());
        let st = start.min(e);
        return s[st..e].to_string();
    }
    let u = utf16(s);
    let e = end.min(u.len());
    from_utf16(&u[start.min(e)..e])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_print_like_javascript() {
        for (n, s) in [
            (1.0, "1"),
            (-0.0, "0"),
            (0.1, "0.1"),
            (1.5, "1.5"),
            (100.0, "100"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (123456789012.5, "123456789012.5"),
            (0.000001, "0.000001"),
            (1e-7, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (0.1 + 0.2, "0.30000000000000004"),
            (f64::NAN, "NaN"),
            (f64::NEG_INFINITY, "-Infinity"),
            (-12.25, "-12.25"),
            (2f64.powi(53), "9007199254740992"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (5e-324, "5e-324"),
        ] {
            assert_eq!(num_to_string(n), s, "{n:?}");
        }
        assert_eq!(num_to_radix(255.0, 16), "ff");
        assert_eq!(num_to_radix(-10.0, 2), "-1010");
        assert_eq!(num_to_radix(0.5, 2), "0.1");
    }

    #[test]
    fn strings_to_numbers() {
        assert_eq!(str_to_num(" 42 "), 42.0);
        assert_eq!(str_to_num(""), 0.0);
        assert_eq!(str_to_num("0x10"), 16.0);
        assert_eq!(str_to_num("-1.5e3"), -1500.0);
        assert_eq!(str_to_num(".5"), 0.5);
        assert_eq!(str_to_num("-Infinity"), f64::NEG_INFINITY);
        for bad in ["abc", "1_000", "inf", "nan", "1e", "0x", "12px", "+", "e5", "--1"] {
            assert!(str_to_num(bad).is_nan(), "{bad}");
        }
    }

    #[test]
    fn int32_and_indices() {
        assert_eq!(to_int32(4294967296.0 + 5.0), 5);
        assert_eq!(to_int32(-1.0), -1);
        assert_eq!(to_int32(2147483648.0), -2147483648);
        assert_eq!(to_uint32(-1.0), 4294967295);
        assert_eq!(array_index("12"), Some(12));
        assert_eq!(array_index("012"), None);
        assert_eq!(array_index("-1"), None);
        assert_eq!(array_index("4294967295"), None);
        assert_eq!(utf16_len("a😀ก"), 4);
        assert_eq!(utf16_slice("a😀ก", 1, 3), "😀");
    }
}
