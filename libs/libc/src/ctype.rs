//! `ctype.h` (C11 7.4) in the "C" locale: ASCII classes only. Arguments
//! outside `unsigned char` and `EOF` belong to no class (the standard leaves
//! them undefined; here they are simply refused).

use core::ffi::c_int;

fn byte(c: c_int) -> Option<u8> {
    u8::try_from(c).ok().filter(|b| b.is_ascii())
}

macro_rules! class {
    ($($name:ident => $test:expr),* $(,)?) => {
        $(
            #[unsafe(no_mangle)]
            pub extern "C" fn $name(c: c_int) -> c_int {
                let f: fn(u8) -> bool = $test;
                byte(c).is_some_and(f) as c_int
            }
        )*
    };
}

class! {
    isalnum => |b| b.is_ascii_alphanumeric(),
    isalpha => |b| b.is_ascii_alphabetic(),
    isblank => |b| b == b' ' || b == b'\t',
    iscntrl => |b| b.is_ascii_control(),
    isdigit => |b| b.is_ascii_digit(),
    isgraph => |b| b.is_ascii_graphic(),
    islower => |b| b.is_ascii_lowercase(),
    isprint => |b| b.is_ascii_graphic() || b == b' ',
    ispunct => |b| b.is_ascii_punctuation(),
    isspace => |b| matches!(b, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r'),
    isupper => |b| b.is_ascii_uppercase(),
    isxdigit => |b| b.is_ascii_hexdigit(),
    isascii => |_| true,
}

#[unsafe(no_mangle)]
pub extern "C" fn tolower(c: c_int) -> c_int {
    byte(c).map_or(c, |b| b.to_ascii_lowercase() as c_int)
}

#[unsafe(no_mangle)]
pub extern "C" fn toupper(c: c_int) -> c_int {
    byte(c).map_or(c, |b| b.to_ascii_uppercase() as c_int)
}

#[unsafe(no_mangle)]
pub extern "C" fn toascii(c: c_int) -> c_int {
    c & 0x7f
}

pub(crate) fn space(b: u8) -> bool {
    isspace(b as c_int) != 0
}
