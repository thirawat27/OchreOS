//! `math.h` (C11 7.12): the functions of [`cmath`] with `errno` set as the
//! standard asks (`math_errhandling` is `MATH_ERRNO`): `EDOM` for a domain
//! error (a NaN from arguments that are not NaN), `ERANGE` for a pole, an
//! overflow, or an underflow to zero. The `float` versions compute in
//! `double`; the `long double` versions are inline wrappers in the header.

use core::ffi::{c_char, c_int, c_long, c_longlong, c_void};

use crate::{EDOM, ERANGE, set_errno};

/// errno for result `r` of arguments `args`; `under`: a zero result from
/// non-zero arguments is an underflow.
fn report(r: f64, args: &[f64], under: bool) {
    let any_nan = args.iter().any(|a| a.is_nan());
    let overflow = r.is_infinite() && args.iter().all(|a| a.is_finite());
    let underflow = under && r == 0.0 && args.iter().all(|a| *a != 0.0 && a.is_finite());
    if r.is_nan() && !any_nan {
        set_errno(EDOM);
    } else if overflow || underflow {
        set_errno(ERANGE);
    }
}

macro_rules! unary {
    ($($name:ident / $fname:ident => $f:path, $under:expr;)*) => {
        $(
            #[unsafe(no_mangle)]
            pub extern "C" fn $name(x: f64) -> f64 {
                let r = $f(x);
                report(r, &[x], $under);
                r
            }
            #[unsafe(no_mangle)]
            pub extern "C" fn $fname(x: f32) -> f32 {
                let r = $f(x as f64) as f32;
                report(r as f64, &[x as f64], $under);
                r
            }
        )*
    };
}

macro_rules! binary {
    ($($name:ident / $fname:ident => $f:path, $under:expr;)*) => {
        $(
            #[unsafe(no_mangle)]
            pub extern "C" fn $name(x: f64, y: f64) -> f64 {
                let r = $f(x, y);
                report(r, &[x, y], $under);
                r
            }
            #[unsafe(no_mangle)]
            pub extern "C" fn $fname(x: f32, y: f32) -> f32 {
                let r = $f(x as f64, y as f64) as f32;
                report(r as f64, &[x as f64, y as f64], $under);
                r
            }
        )*
    };
}

/// Functions that are exact or cannot fail: no errno.
macro_rules! quiet {
    ($($name:ident / $fname:ident => $f:path;)*) => {
        $(
            #[unsafe(no_mangle)]
            pub extern "C" fn $name(x: f64) -> f64 {
                $f(x)
            }
            #[unsafe(no_mangle)]
            pub extern "C" fn $fname(x: f32) -> f32 {
                $f(x as f64) as f32
            }
        )*
    };
}

unary! {
    sqrt / sqrtf => cmath::sqrt, false;
    exp / expf => cmath::exp, true;
    exp2 / exp2f => cmath::exp2, true;
    expm1 / expm1f => cmath::expm1, false;
    log / logf => cmath::log, false;
    log2 / log2f => cmath::log2, false;
    log10 / log10f => cmath::log10, false;
    log1p / log1pf => cmath::log1p, false;
    logb / logbf => cmath::logb, false;
    sin / sinf => cmath::sin, false;
    cos / cosf => cmath::cos, false;
    tan / tanf => cmath::tan, false;
    asin / asinf => cmath::asin, false;
    acos / acosf => cmath::acos, false;
    atan / atanf => cmath::atan, false;
    sinh / sinhf => cmath::sinh, false;
    cosh / coshf => cmath::cosh, false;
    tanh / tanhf => cmath::tanh, false;
    asinh / asinhf => cmath::asinh, false;
    acosh / acoshf => cmath::acosh, false;
    atanh / atanhf => cmath::atanh, false;
    cbrt / cbrtf => cmath::cbrt, false;
    erf / erff => cmath::erf, false;
    erfc / erfcf => cmath::erfc, true;
    tgamma / tgammaf => cmath::tgamma, false;
}

binary! {
    pow / powf => cmath::pow, true;
    atan2 / atan2f => cmath::atan2, false;
    fmod / fmodf => cmath::fmod, false;
    remainder / remainderf => cmath::remainder, false;
    hypot / hypotf => cmath::hypot, false;
}

quiet! {
    fabs / fabsf => cmath::fabs;
    floor / floorf => cmath::floor;
    ceil / ceilf => cmath::ceil;
    trunc / truncf => cmath::trunc;
    round / roundf => cmath::round;
    rint / rintf => cmath::rint;
    nearbyint / nearbyintf => cmath::rint;
}

fn exp10_(x: f64) -> f64 {
    cmath::pow(10.0, x)
}

unary! {
    exp10 / exp10f => exp10_, true;
}

#[unsafe(no_mangle)]
pub extern "C" fn copysign(x: f64, y: f64) -> f64 {
    cmath::copysign(x, y)
}
#[unsafe(no_mangle)]
pub extern "C" fn copysignf(x: f32, y: f32) -> f32 {
    cmath::copysign(x as f64, y as f64) as f32
}

/// The other argument when one is NaN (Annex F).
#[unsafe(no_mangle)]
pub extern "C" fn fmax(x: f64, y: f64) -> f64 {
    if x.is_nan() || x < y { y } else { x }
}
#[unsafe(no_mangle)]
pub extern "C" fn fmin(x: f64, y: f64) -> f64 {
    if x.is_nan() || x > y { y } else { x }
}
#[unsafe(no_mangle)]
pub extern "C" fn fmaxf(x: f32, y: f32) -> f32 {
    fmax(x as f64, y as f64) as f32
}
#[unsafe(no_mangle)]
pub extern "C" fn fminf(x: f32, y: f32) -> f32 {
    fmin(x as f64, y as f64) as f32
}
#[unsafe(no_mangle)]
pub extern "C" fn fdim(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return x + y;
    }
    let r = if x > y { x - y } else { 0.0 };
    report(r, &[x, y], false);
    r
}
#[unsafe(no_mangle)]
pub extern "C" fn fdimf(x: f32, y: f32) -> f32 {
    fdim(x as f64, y as f64) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn fma(x: f64, y: f64, z: f64) -> f64 {
    cmath::fma(x, y, z)
}
#[unsafe(no_mangle)]
pub extern "C" fn fmaf(x: f32, y: f32, z: f32) -> f32 {
    // Exact in double: the product of two floats has at most 48 bits.
    ((x as f64) * (y as f64) + z as f64) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn nextafter(x: f64, y: f64) -> f64 {
    let r = cmath::nextafter(x, y);
    report(r, &[x, y], false);
    r
}
#[unsafe(no_mangle)]
pub extern "C" fn nextafterf(x: f32, y: f32) -> f32 {
    if x.is_nan() || y.is_nan() {
        return x + y;
    }
    if x == y {
        return y;
    }
    if x == 0.0 {
        return f32::from_bits(1).copysign(y);
    }
    let up = (y > x) == (x > 0.0);
    f32::from_bits(if up { x.to_bits() + 1 } else { x.to_bits() - 1 })
}

#[unsafe(no_mangle)]
pub extern "C" fn ldexp(x: f64, n: c_int) -> f64 {
    let r = cmath::scalbn(x, n);
    report(r, &[x], true);
    r
}
#[unsafe(no_mangle)]
pub extern "C" fn ldexpf(x: f32, n: c_int) -> f32 {
    let r = cmath::scalbn(x as f64, n) as f32;
    report(r as f64, &[x as f64], true);
    r
}
#[unsafe(no_mangle)]
pub extern "C" fn scalbn(x: f64, n: c_int) -> f64 {
    ldexp(x, n)
}
#[unsafe(no_mangle)]
pub extern "C" fn scalbnf(x: f32, n: c_int) -> f32 {
    ldexpf(x, n)
}
#[unsafe(no_mangle)]
pub extern "C" fn scalbln(x: f64, n: c_long) -> f64 {
    ldexp(x, n.clamp(-10000, 10000) as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn frexp(x: f64, e: *mut c_int) -> f64 {
    let (m, k) = cmath::frexp(x);
    if !e.is_null() {
        unsafe { *e = k };
    }
    m
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn frexpf(x: f32, e: *mut c_int) -> f32 {
    unsafe { frexp(x as f64, e) as f32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn modf(x: f64, ip: *mut f64) -> f64 {
    let (f, i) = cmath::modf(x);
    if !ip.is_null() {
        unsafe { *ip = i };
    }
    f
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn modff(x: f32, ip: *mut f32) -> f32 {
    let (f, i) = cmath::modf(x as f64);
    if !ip.is_null() {
        unsafe { *ip = i as f32 };
    }
    f as f32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn remquo(x: f64, y: f64, q: *mut c_int) -> f64 {
    let r = remainder(x, y);
    if !q.is_null() && r.is_finite() && y != 0.0 {
        // The low bits of the quotient, with its sign.
        let n = cmath::rint((x - r) / y);
        let bits = (cmath::fmod(cmath::fabs(n), 8.0)) as c_int;
        unsafe { *q = if (x < 0.0) != (y < 0.0) { -bits } else { bits } };
    }
    r
}

#[unsafe(no_mangle)]
pub extern "C" fn ilogb(x: f64) -> c_int {
    if x == 0.0 || x.is_nan() {
        set_errno(EDOM);
    }
    cmath::ilogb(x)
}
#[unsafe(no_mangle)]
pub extern "C" fn ilogbf(x: f32) -> c_int {
    ilogb(x as f64)
}

/// Integer results that do not fit are a domain error.
fn to_long(r: f64) -> c_long {
    if !(-9.223_372_036_854_776e18..9.223_372_036_854_776e18).contains(&r) {
        set_errno(EDOM);
        return c_long::MIN;
    }
    r as c_long
}

#[unsafe(no_mangle)]
pub extern "C" fn lrint(x: f64) -> c_long {
    to_long(cmath::rint(x))
}
#[unsafe(no_mangle)]
pub extern "C" fn llrint(x: f64) -> c_longlong {
    to_long(cmath::rint(x))
}
#[unsafe(no_mangle)]
pub extern "C" fn lround(x: f64) -> c_long {
    to_long(cmath::round(x))
}
#[unsafe(no_mangle)]
pub extern "C" fn llround(x: f64) -> c_longlong {
    to_long(cmath::round(x))
}
#[unsafe(no_mangle)]
pub extern "C" fn lrintf(x: f32) -> c_long {
    lrint(x as f64)
}
#[unsafe(no_mangle)]
pub extern "C" fn lroundf(x: f32) -> c_long {
    lround(x as f64)
}

#[unsafe(no_mangle)]
pub static mut signgam: c_int = 0;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lgamma_r(x: f64, sign: *mut c_int) -> f64 {
    let (r, s) = cmath::lgamma(x);
    if !sign.is_null() {
        unsafe { *sign = s };
    }
    report(r, &[x], false);
    r
}

#[unsafe(no_mangle)]
pub extern "C" fn lgamma(x: f64) -> f64 {
    unsafe { lgamma_r(x, &raw mut signgam) }
}

#[unsafe(no_mangle)]
pub extern "C" fn lgammaf(x: f32) -> f32 {
    lgamma(x as f64) as f32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nan(_tag: *const c_char) -> f64 {
    f64::NAN
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nanf(_tag: *const c_char) -> f32 {
    f32::NAN
}

// ---- for the rest of the library -----------------------------------------------------------

#[cfg(target_arch = "aarch64")]
pub(crate) use cmath::f128_to_f64;
#[cfg(target_arch = "x86_64")]
pub(crate) use cmath::x87_to_f64;

/// Store `v` in a `long double` object.
pub(crate) unsafe fn store_long_double(p: *mut c_void, v: f64) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let (m, se) = cmath::f64_to_x87(v);
        let b = p as *mut u8;
        core::ptr::write_unaligned(b as *mut u64, m);
        core::ptr::write_unaligned(b.add(8) as *mut u16, se);
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::ptr::write_unaligned(p as *mut u128, cmath::f64_to_f128(v))
    };
}
