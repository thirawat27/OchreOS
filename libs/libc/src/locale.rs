//! `locale.h` (C11 7.11): only the "C" locale (also called "POSIX", or
//! chosen with ""), so asking for any other fails.

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use crate::cstr;

static C: &[u8] = b"C\0";
static DOT: &[u8] = b".\0";
static NONE: &[u8] = b"\0";

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setlocale(cat: c_int, name: *const c_char) -> *mut c_char {
    if !(0..=6).contains(&cat) {
        return null_mut();
    }
    if !name.is_null() && !matches!(unsafe { cstr(name) }, b"" | b"C" | b"POSIX" | b"C.UTF-8" | b"C.utf8") {
        return null_mut();
    }
    C.as_ptr() as *mut c_char
}

#[repr(C)]
pub struct lconv {
    decimal_point: *const c_char,
    thousands_sep: *const c_char,
    grouping: *const c_char,
    int_curr_symbol: *const c_char,
    currency_symbol: *const c_char,
    mon_decimal_point: *const c_char,
    mon_thousands_sep: *const c_char,
    mon_grouping: *const c_char,
    positive_sign: *const c_char,
    negative_sign: *const c_char,
    int_frac_digits: c_char,
    frac_digits: c_char,
    p_cs_precedes: c_char,
    p_sep_by_space: c_char,
    n_cs_precedes: c_char,
    n_sep_by_space: c_char,
    p_sign_posn: c_char,
    n_sign_posn: c_char,
    int_p_cs_precedes: c_char,
    int_p_sep_by_space: c_char,
    int_n_cs_precedes: c_char,
    int_n_sep_by_space: c_char,
    int_p_sign_posn: c_char,
    int_n_sign_posn: c_char,
}

static LCONV: crate::Global<Option<lconv>> = crate::Global::new(None);

#[unsafe(no_mangle)]
pub extern "C" fn localeconv() -> *mut lconv {
    let e = NONE.as_ptr() as *const c_char;
    let m = c_char::MAX;
    LCONV.get().get_or_insert(lconv {
        decimal_point: DOT.as_ptr() as *const c_char,
        thousands_sep: e,
        grouping: e,
        int_curr_symbol: e,
        currency_symbol: e,
        mon_decimal_point: e,
        mon_thousands_sep: e,
        mon_grouping: e,
        positive_sign: e,
        negative_sign: e,
        int_frac_digits: m,
        frac_digits: m,
        p_cs_precedes: m,
        p_sep_by_space: m,
        n_cs_precedes: m,
        n_sep_by_space: m,
        p_sign_posn: m,
        n_sign_posn: m,
        int_p_cs_precedes: m,
        int_p_sep_by_space: m,
        int_n_cs_precedes: m,
        int_n_sep_by_space: m,
        int_p_sign_posn: m,
        int_n_sign_posn: m,
    })
}

/// `assert` failures (`assert.h`): the message, then `abort`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __assert_fail(expr: *const c_char, file: *const c_char, line: c_int, func: *const c_char) -> ! {
    let l = alloc::format!("{}", line);
    unsafe {
        crate::stdio::err_line(&[b"Assertion failed: ", cstr(expr), b" (", cstr(file), b":", l.as_bytes(), b": ", cstr(func), b")"]);
    }
    crate::stdlib::abort()
}
