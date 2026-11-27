//! Double-precision mathematics for the C library (`math.h`), written from
//! the definitions of the functions and textbook numerical methods:
//! argument reduction to a small interval, then a truncated Taylor (or
//! arctangent / inverse hyperbolic tangent) series whose remainder is below
//! the rounding error. Exact error-free transformations (Dekker's product,
//! Knuth's sum) carry extra precision where a result depends on it (`pow`,
//! the reduction for `sin`/`cos`/`tan`).
//!
//! Accuracy: within a few units in the last place for the elementary
//! functions (checked against the host's math library in
//! `tests/accuracy.rs`); `erf`, `erfc`, `tgamma` and `lgamma` to about
//! 1e-14 relative. Special values follow C11 Annex F. These functions only
//! compute; setting `errno` is up to the caller (the C library).
#![no_std]
#![allow(clippy::excessive_precision, clippy::unreadable_literal)]

// ---- constants (generated from exact values of pi, ln 2, ln 10) ------------------------

const LN2_HI: f64 = f64::from_bits(0x3fe62e42fee00000);
const LN2_LO: f64 = f64::from_bits(0x3dea39ef35793c76);
pub const LN2: f64 = f64::from_bits(0x3fe62e42fefa39ef);
const LOG2E: f64 = f64::from_bits(0x3ff71547652b82fe);
const INV_LN2_HI: f64 = f64::from_bits(0x3ff7154765200000);
const INV_LN2_LO: f64 = f64::from_bits(0x3de705fc2eefa200);
const INV_LN10: f64 = f64::from_bits(0x3fdbcb7b1526e50e);
const LOG10_2_HI: f64 = f64::from_bits(0x3fd3441350800000);
const LOG10_2_LO: f64 = f64::from_bits(0x3ddf79fef311f12b);
/// pi/2 in four pieces of 33 bits (so k * piece is exact for |k| < 2^20).
const PIO2_1: f64 = f64::from_bits(0x3ff921fb54400000);
const PIO2_2: f64 = f64::from_bits(0x3dd0b4611a600000);
const PIO2_3: f64 = f64::from_bits(0x3ba3198a2e000000);
const PIO2_4: f64 = f64::from_bits(0x397b839a252049c1);
pub const PI: f64 = f64::from_bits(0x400921fb54442d18);
const PI_LO: f64 = f64::from_bits(0x3ca1a62633145c07);
const PIO2: f64 = f64::from_bits(0x3ff921fb54442d18);
const PIO2_LO: f64 = f64::from_bits(0x3c91a62633145c07);
const PIO4: f64 = f64::from_bits(0x3fe921fb54442d18);
const PIO6: f64 = f64::from_bits(0x3fe0c152382d7365);
const PIO6_LO: f64 = f64::from_bits(0x3c908cb7665c1ead);
const INV_PIO2: f64 = f64::from_bits(0x3fe45f306dc9c883);
const SQRT3: f64 = f64::from_bits(0x3ffbb67ae8584caa);
const SQRT1_2: f64 = f64::from_bits(0x3fe6a09e667f3bcd);
const TWO_OVER_SQRT_PI: f64 = f64::from_bits(0x3ff20dd750429b6d);

/// The bits of 2/pi after the binary point, most significant first.
const TWO_OVER_PI: [u64; 19] = [
    0xa2f9836e4e441529,
    0xfc2757d1f534ddc0,
    0xdb6295993c439041,
    0xfe5163abdebbc561,
    0xb7246e3a424dd2e0,
    0x06492eea09d1921c,
    0xfe1deb1cb129a73e,
    0xe88235f52ebb4484,
    0xe99c7026b45f7e41,
    0x3991d639835339f4,
    0x9c845f8bbdf9283b,
    0x1ff897ffde05980f,
    0xef2f118b5a0a6d1f,
    0x6d367ecf27cb09b7,
    0x4f463f669e5fea2d,
    0x7527bac7ebe5f17b,
    0x3d0739f78a5292ea,
    0x6bfb5fb11f8d5d08,
    0x56033046fc7b6bab,
];

const INF: f64 = f64::INFINITY;
const NAN: f64 = f64::NAN;
const SIGN: u64 = 1 << 63;

/// 1/n! for n = 0..=24, built by division (each step rounds once).
const INV_FACT: [f64; 25] = {
    let mut a = [1.0f64; 25];
    let mut i = 1;
    while i < 25 {
        a[i] = a[i - 1] / i as f64;
        i += 1;
    }
    a
};

// ---- exact building blocks ---------------------------------------------------------------

/// a + b = s + e exactly (Knuth).
#[inline]
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let bb = s - a;
    (s, (a - (s - bb)) + (b - bb))
}

/// a + b = s + e exactly, for |a| >= |b|.
#[inline]
fn fast_two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    (s, b - (s - a))
}

/// Veltkamp's split of a into 26 + 27 significant bits.
#[inline]
fn split(a: f64) -> (f64, f64) {
    let c = 134217729.0 * a; // 2^27 + 1
    let h = c - (c - a);
    (h, a - h)
}

/// a * b = p + e exactly (Dekker), for |a|, |b| below 2^995.
#[inline]
fn two_prod(a: f64, b: f64) -> (f64, f64) {
    let p = a * b;
    let (ah, al) = split(a);
    let (bh, bl) = split(b);
    (p, ((ah * bh - p) + ah * bl + al * bh) + al * bl)
}

// ---- bits, rounding, scaling ----------------------------------------------------------------

#[inline]
pub fn fabs(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & !SIGN)
}

#[inline]
pub fn copysign(x: f64, y: f64) -> f64 {
    f64::from_bits((x.to_bits() & !SIGN) | (y.to_bits() & SIGN))
}

fn exponent(x: f64) -> i32 {
    ((x.to_bits() >> 52) & 0x7ff) as i32 - 1023
}

pub fn trunc(x: f64) -> f64 {
    let e = exponent(x);
    if e >= 52 {
        return x;
    }
    if e < 0 {
        return copysign(0.0, x);
    }
    let mask = (1u64 << (52 - e)) - 1;
    f64::from_bits(x.to_bits() & !mask)
}

pub fn floor(x: f64) -> f64 {
    let t = trunc(x);
    if t > x { t - 1.0 } else { t }
}

pub fn ceil(x: f64) -> f64 {
    let t = trunc(x);
    if t < x { t + 1.0 } else { t }
}

/// Halfway cases away from zero.
pub fn round(x: f64) -> f64 {
    let t = trunc(x);
    if fabs(x - t) >= 0.5 { t + copysign(1.0, x) } else { t }
}

/// Halfway cases to even (the default rounding direction).
pub fn rint(x: f64) -> f64 {
    let big = 4503599627370496.0; // 2^52
    if x.is_nan() || fabs(x) >= big {
        return x;
    }
    let r = (fabs(x) + big) - big;
    copysign(r, x)
}

pub fn is_integer(x: f64) -> bool {
    x.is_finite() && trunc(x) == x
}

fn is_odd_integer(x: f64) -> bool {
    is_integer(x) && fabs(x) < 9007199254740992.0 && (trunc(x * 0.5) * 2.0 != x)
}

/// x = m * 2^e with 0.5 <= |m| < 1 (x itself for 0, inf, NaN).
pub fn frexp(x: f64) -> (f64, i32) {
    if x == 0.0 || !x.is_finite() {
        return (x, 0);
    }
    let (y, adj) = if exponent(x) == -1023 { (x * 18014398509481984.0, -54) } else { (x, 0) }; // 2^54
    let e = exponent(y) + 1;
    let m = f64::from_bits((y.to_bits() & !(0x7ffu64 << 52)) | (1022u64 << 52));
    (m, e + adj)
}

/// x * 2^n, rounded once.
pub fn scalbn(x: f64, n: i32) -> f64 {
    let mut y = x;
    let mut n = n;
    let p1023 = f64::from_bits(0x7fe0000000000000); // 2^1023
    let m969 = f64::from_bits(0x0360000000000000); // 2^-969
    if n > 1023 {
        y *= p1023;
        n -= 1023;
        if n > 1023 {
            y *= p1023;
            n = (n - 1023).min(1023);
        }
    } else if n < -1022 {
        // Scale in steps that keep 53 bits until the last one.
        y *= m969;
        n += 969;
        if n < -1022 {
            y *= m969;
            n = (n + 969).max(-1022);
        }
    }
    y * f64::from_bits(((0x3ff + n) as u64) << 52)
}

pub fn modf(x: f64) -> (f64, f64) {
    let i = trunc(x);
    let f = if x.is_infinite() { copysign(0.0, x) } else { copysign(x - i, x) };
    (f, i)
}

/// The remainder of x / y with the sign of x, exactly.
pub fn fmod(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() || x.is_infinite() || y == 0.0 {
        return NAN;
    }
    if y.is_infinite() || fabs(x) < fabs(y) {
        return x;
    }
    let ay = fabs(y);
    let mut r = fabs(x);
    let ey = frexp(ay).1;
    while r >= ay {
        // Subtract the largest ay * 2^k not above r (Sterbenz: exact).
        let er = frexp(r).1;
        let mut t = scalbn(ay, er - ey);
        if t > r {
            t = scalbn(ay, er - ey - 1);
        }
        r -= t;
    }
    copysign(r, x)
}

/// IEEE remainder: x - n*y with n the integer nearest x/y (ties to even).
pub fn remainder(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() || x.is_infinite() || y == 0.0 {
        return NAN;
    }
    if y.is_infinite() {
        return x;
    }
    let ay = fabs(y);
    let two = 2.0 * ay;
    let mut r = if two.is_finite() { fmod(fabs(x), two) } else { fabs(x) };
    let mut odd = false;
    if r >= ay {
        r -= ay;
        odd = true;
    }
    if r > ay - r || (r == ay - r && odd) {
        r -= ay;
    }
    if x < 0.0 { -r } else { r }
}

pub fn sqrt(x: f64) -> f64 {
    #[cfg(target_arch = "x86_64")]
    {
        let r: f64;
        unsafe { core::arch::asm!("sqrtsd {0}, {1}", out(xmm_reg) r, in(xmm_reg) x, options(pure, nomem, nostack)) };
        r
    }
    #[cfg(target_arch = "aarch64")]
    {
        let r: f64;
        unsafe { core::arch::asm!("fsqrt {0:d}, {1:d}", out(vreg) r, in(vreg) x, options(pure, nomem, nostack)) };
        r
    }
}

/// x * y + z, with one rounding where the hardware has a fused multiply-add
/// (AArch64); elsewhere from the exact product (correct except in rare
/// double-rounding cases).
pub fn fma(x: f64, y: f64, z: f64) -> f64 {
    #[cfg(target_arch = "aarch64")]
    {
        let r: f64;
        unsafe { core::arch::asm!("fmadd {0:d}, {1:d}, {2:d}, {3:d}", out(vreg) r, in(vreg) x, in(vreg) y, in(vreg) z, options(pure, nomem, nostack)) };
        r
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        if !x.is_finite() || !y.is_finite() || !z.is_finite() || fabs(x) > 1e290 || fabs(y) > 1e290 || x == 0.0 || y == 0.0 {
            return x * y + z;
        }
        let (p, e) = two_prod(x, y);
        let (s, t) = two_sum(p, z);
        s + (t + e)
    }
}

pub fn nextafter(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return x + y;
    }
    if x == y {
        return y;
    }
    if x == 0.0 {
        return copysign(f64::from_bits(1), y);
    }
    let b = x.to_bits();
    let up = (y > x) == (x > 0.0);
    f64::from_bits(if up { b + 1 } else { b - 1 })
}

pub fn ilogb(x: f64) -> i32 {
    if x == 0.0 {
        return i32::MIN;
    }
    if x.is_nan() {
        return i32::MIN;
    }
    if x.is_infinite() {
        return i32::MAX;
    }
    frexp(x).1 - 1
}

pub fn logb(x: f64) -> f64 {
    if x == 0.0 {
        return -INF;
    }
    if !x.is_finite() {
        return fabs(x);
    }
    (frexp(x).1 - 1) as f64
}

// ---- exponentials and logarithms ----------------------------------------------------------------

/// exp(r) for |r| <= ln2/2 + a little: Taylor series to r^15.
fn exp_kernel(r: f64) -> f64 {
    let mut p = INV_FACT[15];
    let mut n = 14;
    while n >= 2 {
        p = p * r + INV_FACT[n];
        n -= 1;
    }
    // 1 + r + r^2 * (1/2 + ...)
    1.0 + (r + r * r * p)
}

/// x = k*ln2 + r, |r| <= ln2/2; returns (k, r_hi, r_lo).
fn reduce_ln2(x: f64) -> (i32, f64, f64) {
    let k = rint(x * LOG2E);
    let hi = x - k * LN2_HI;
    let lo = k * LN2_LO;
    (k as i32, hi, lo)
}

pub fn exp(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x > 709.782712893383973096 {
        return INF;
    }
    if x < -745.13321910194110842 {
        return 0.0;
    }
    if fabs(x) < 1.0e-18 {
        return 1.0 + x;
    }
    let (k, hi, lo) = reduce_ln2(x);
    let r = hi - lo;
    // exp(hi - lo) = exp(r) with the error of forming r folded back in.
    let corr = (hi - r) - lo;
    let e = exp_kernel(r);
    scalbn(e + e * corr, k)
}

/// exp(hi + lo) with |lo| much smaller than ulp(hi)... or at least than hi.
fn exp_dd(hi: f64, lo: f64) -> f64 {
    if hi > 709.79 {
        return INF;
    }
    if hi < -745.2 {
        return 0.0;
    }
    let (k, rh, rl) = reduce_ln2(hi);
    let r = rh - rl;
    let corr = ((rh - r) - rl) + lo;
    let e = exp_kernel(r);
    scalbn(e + e * corr, k)
}

pub fn exp2(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x >= 1024.0 {
        return INF;
    }
    if x < -1075.0 {
        return 0.0;
    }
    if is_integer(x) {
        return scalbn(1.0, x as i32);
    }
    let (h, l) = two_prod(x, LN2);
    exp_dd(h, l + x * f64::from_bits(0x3c7abc9e3b39803f)) // ln2 - LN2
}

pub fn expm1(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x > 709.782712893383973096 {
        return INF;
    }
    if x < -38.0 {
        return -1.0;
    }
    let a = fabs(x);
    if a < 1.0e-300 {
        return x;
    }
    if a <= 1.0 {
        // x + x^2/2 + ... + x^24/24!
        let mut p = INV_FACT[24];
        let mut n = 23;
        while n >= 2 {
            p = p * x + INV_FACT[n];
            n -= 1;
        }
        return x + x * x * p;
    }
    let (k, hi, lo) = reduce_ln2(x);
    let r = hi - lo;
    let corr = (hi - r) - lo;
    let mut p = INV_FACT[18];
    let mut n = 17;
    while n >= 2 {
        p = p * r + INV_FACT[n];
        n -= 1;
    }
    let em1 = r + r * r * p + corr * (1.0 + r);
    // 2^k * (em1 + 1) - 1
    if k > 1023 {
        return scalbn(em1 + 1.0, k);
    }
    let t = scalbn(1.0, k);
    if k > 56 { t * (em1 + 1.0) - 1.0 } else { t * em1 + (t - 1.0) }
}

/// For x in [sqrt(1/2), sqrt(2)) scaled: log(1 + f) with f = m - 1.
fn log1p_kernel(f: f64) -> f64 {
    let s = f / (2.0 + f);
    let z = s * s;
    // 2 * (z/3 + z^2/5 + ... + z^11/23)
    let mut r = 1.0 / 23.0;
    let mut k = 21;
    while k >= 3 {
        r = r * z + 1.0 / k as f64;
        k -= 2;
    }
    let rz = 2.0 * z * r;
    f - s * (f - rz)
}

/// x = 2^e * (1 + f) with sqrt(1/2) <= 1 + f < sqrt(2).
fn log_split(x: f64) -> (i32, f64) {
    let (mut m, mut e) = frexp(x);
    if m < SQRT1_2 {
        m *= 2.0;
        e -= 1;
    }
    (e, m - 1.0)
}

pub fn log(x: f64) -> f64 {
    if x.is_nan() || x == INF {
        return x;
    }
    if x == 0.0 {
        return -INF;
    }
    if x < 0.0 {
        return NAN;
    }
    let (e, f) = log_split(x);
    let e = e as f64;
    e * LN2_HI + (log1p_kernel(f) + e * LN2_LO)
}

pub fn log2(x: f64) -> f64 {
    if x.is_nan() || x == INF {
        return x;
    }
    if x == 0.0 {
        return -INF;
    }
    if x < 0.0 {
        return NAN;
    }
    let (m, e) = frexp(x);
    if m == 0.5 {
        return (e - 1) as f64;
    }
    let (e, f) = log_split(x);
    let l = log1p_kernel(f);
    e as f64 + (l * INV_LN2_HI + l * INV_LN2_LO)
}

pub fn log10(x: f64) -> f64 {
    if x.is_nan() || x == INF {
        return x;
    }
    if x == 0.0 {
        return -INF;
    }
    if x < 0.0 {
        return NAN;
    }
    let (e, f) = log_split(x);
    let e = e as f64;
    let r = e * LOG10_2_HI + (log1p_kernel(f) * INV_LN10 + e * LOG10_2_LO);
    // Exact powers of ten give exact results.
    let n = rint(r);
    if fabs(r - n) < 1e-12 && (0.0..=22.0).contains(&n) && powi10(n as i32) == x {
        return n;
    }
    r
}

fn powi10(n: i32) -> f64 {
    let mut p = 1.0;
    for _ in 0..n {
        p *= 10.0;
    }
    p
}

pub fn log1p(x: f64) -> f64 {
    if x.is_nan() || x == INF {
        return x;
    }
    if x == -1.0 {
        return -INF;
    }
    if x < -1.0 {
        return NAN;
    }
    if fabs(x) < 1e-300 {
        return x;
    }
    if (SQRT1_2 - 1.0..=0.41421356237309503).contains(&x) {
        // 1 + x is in the kernel's interval: no need to round it.
        return log1p_kernel(x);
    }
    // log(1 + x) = log(u + c) = log(u) + c/u, with u + c = 1 + x exactly.
    let (u, c) = two_sum(1.0, x);
    let (h, l) = log_dd(u);
    h + (l + c / u)
}

/// log(x) as hi + lo with about 2^-70 relative error, for finite x > 0.
fn log_dd(x: f64) -> (f64, f64) {
    const TWO_THIRDS: f64 = f64::from_bits(0x3fe5555555555555);
    const TWO_THIRDS_LO: f64 = f64::from_bits(0x3c85555555555555);
    let (e, f) = log_split(x);
    let ef = e as f64;
    // s = f / (2 + f) and its rounding error sl.
    let (d, dl) = fast_two_sum(2.0, f);
    let s = f / d;
    let (p, pe) = two_prod(s, d);
    let sl = (((f - p) - pe) - s * dl) / d;
    // log(1 + f) = 2 atanh(s) = 2s + (2/3) s^3 + 2 s^5 (1/5 + s^2/7 + ...).
    // The s^3 term is formed in double-double; the rest is small enough.
    let (z, ze) = two_prod(s, s);
    let (c, ce) = two_prod(z, s);
    let c_lo = ce + ze * s + 3.0 * z * sl;
    let (t, te) = two_prod(c, TWO_THIRDS);
    let te = te + c * TWO_THIRDS_LO + c_lo * TWO_THIRDS;
    let mut r = 1.0 / 25.0;
    let mut k = 23;
    while k >= 5 {
        r = r * z + 1.0 / k as f64;
        k -= 2;
    }
    let rest = 2.0 * c * z * r;
    let (h1, l1) = two_sum(ef * LN2_HI, 2.0 * s);
    let (h2, l2) = two_sum(h1, t);
    let lo = l1 + l2 + (te + 2.0 * sl + rest + ef * LN2_LO);
    fast_two_sum(h2, lo)
}

pub fn pow(x: f64, y: f64) -> f64 {
    if y == 0.0 || x == 1.0 {
        return 1.0;
    }
    if x.is_nan() || y.is_nan() {
        return x + y;
    }
    let y_odd = is_odd_integer(y);
    if x == 0.0 {
        return if y < 0.0 {
            if y_odd { copysign(INF, x) } else { INF }
        } else if y_odd {
            x
        } else {
            0.0
        };
    }
    if y.is_infinite() {
        let ax = fabs(x);
        return if ax == 1.0 {
            1.0
        } else if (ax < 1.0) == (y < 0.0) {
            INF
        } else {
            0.0
        };
    }
    if x.is_infinite() {
        let pos = if y < 0.0 { 0.0 } else { INF };
        return if x < 0.0 && y_odd { -pos } else { pos };
    }
    if x < 0.0 && !is_integer(y) {
        return NAN;
    }
    let sign = if x < 0.0 && y_odd { -1.0 } else { 1.0 };
    let (lh, ll) = log_dd(fabs(x));
    if fabs(y) > 1e290 || fabs(lh) * fabs(y) > 1e300 {
        return sign * if (lh > 0.0) == (y > 0.0) { INF } else { 0.0 };
    }
    let (ph, pe) = two_prod(y, lh);
    let pl = pe + y * ll;
    let (ph, pl) = fast_two_sum(ph, pl);
    sign * exp_dd(ph, pl)
}

pub fn cbrt(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let (m, e) = frexp(fabs(x));
    let q = e.div_euclid(3);
    let rem = e - 3 * q;
    let a = scalbn(m, rem); // in [0.5, 4)
    // Newton for y^3 = a from a starting value within a few percent.
    let mut y = 0.6 + 0.4 * a - 0.03 * a * a;
    for _ in 0..6 {
        y -= (y * y * y - a) / (3.0 * y * y);
    }
    // One correction with the exact residual.
    let (y2, y2e) = two_prod(y, y);
    let (y3, y3e) = two_prod(y2, y);
    let resid = (y3 - a) + (y3e + y2e * y);
    y -= resid / (3.0 * y * y);
    copysign(scalbn(y, q), x)
}

pub fn hypot(x: f64, y: f64) -> f64 {
    if x.is_infinite() || y.is_infinite() {
        return INF;
    }
    if x.is_nan() || y.is_nan() {
        return NAN;
    }
    let (mut a, mut b) = (fabs(x), fabs(y));
    if a < b {
        core::mem::swap(&mut a, &mut b);
    }
    if a == 0.0 {
        return 0.0;
    }
    if b < a * 1.1102230246251565e-16 {
        return a;
    }
    let mut scale = 1.0;
    // Powers of two scale exactly; the squares stay in range.
    if a > 1e150 {
        a = scalbn(a, -600);
        b = scalbn(b, -600);
        scale = scalbn(1.0, 600);
    } else if a < 1e-150 {
        a = scalbn(a, 600);
        b = scalbn(b, 600);
        scale = scalbn(1.0, -600);
    }
    let (aa, aae) = two_prod(a, a);
    let (bb, bbe) = two_prod(b, b);
    let (s, se) = two_sum(aa, bb);
    let s_lo = se + aae + bbe;
    let r = sqrt(s);
    // One Newton step on r^2 = s + s_lo.
    let (rr, rre) = two_prod(r, r);
    let r = r - ((rr - s) + (rre - s_lo)) / (2.0 * r);
    r * scale
}

// ---- trigonometry -----------------------------------------------------------------------------------

/// 2/pi bit `i` (1 = first bit after the point).
fn two_over_pi_bit(i: i64) -> u64 {
    if !(1..=64 * 19).contains(&i) {
        return 0;
    }
    let i = (i - 1) as usize;
    (TWO_OVER_PI[i / 64] >> (63 - i % 64)) & 1
}

/// x = (4m + q) * pi/2 + r for huge |x| (Payne and Hanek): returns
/// (q mod 4, r_hi, r_lo) with |r| <= pi/4.
fn rem_pio2_large(x: f64) -> (i32, f64, f64) {
    let bits = x.to_bits();
    let e = exponent(x);
    let m = (bits & ((1 << 52) - 1)) | (1 << 52);
    // x * 2/pi = m * sum(t_i * 2^(e - 52 - i)). Bits with e - 52 - i >= 2
    // add multiples of 4: start the window at i = e - 53.
    let start = e as i64 - 54;
    let mut w = [0u64; 3];
    for k in 0..192 {
        let bit = two_over_pi_bit(start + 1 + k);
        w[(k / 64) as usize] |= bit << (63 - k % 64);
    }
    // P = m * W (256 bits, little-endian limbs), value = P * 2^-190.
    let mut p = [0u64; 4];
    let mut carry: u128 = 0;
    for j in (0..3).rev() {
        let t = (m as u128) * (w[j] as u128) + carry;
        p[2 - j] = t as u64;
        carry = t >> 64;
    }
    p[3] = carry as u64;
    let bit_at = |n: u32| -> u64 { (p[(n / 64) as usize] >> (n % 64)) & 1 };
    let mut q = (bit_at(190) | (bit_at(191) << 1)) as i32;
    // Fraction: bits 189 down to 62.
    let mut frac: u128 = 0;
    for n in (62..190).rev() {
        frac = (frac << 1) | bit_at(n) as u128;
    }
    let half = 1u128 << 127;
    let neg = frac >= half;
    let f_abs = if neg {
        q += 1;
        frac.wrapping_neg()
    } else {
        frac
    };
    // f = f_abs / 2^128 as hi + lo (53 bits, then the rest).
    let fh = (f_abs >> 75) as u64 as f64 * f64::from_bits(0x3ca0000000000000); // 2^-53
    let fl = (f_abs & ((1u128 << 75) - 1)) as f64 * f64::from_bits(0x37f0000000000000); // 2^-128
    let (fh, fl) = fast_two_sum(fh, fl);
    let (fh, fl) = if neg { (-fh, -fl) } else { (fh, fl) };
    // r = f * pi/2
    let (rh, re) = two_prod(fh, PIO2);
    let rl = re + fh * PIO2_LO + fl * PIO2;
    let (rh, rl) = fast_two_sum(rh, rl);
    let (q, rh, rl) = if x < 0.0 { (-q, -rh, -rl) } else { (q, rh, rl) };
    (q & 3, rh, rl)
}

/// x = q * pi/2 + r, |r| <= pi/4 (a little more near the boundaries);
/// returns (q mod 4, r_hi, r_lo).
fn rem_pio2(x: f64) -> (i32, f64, f64) {
    if fabs(x) <= PIO4 {
        return (0, x, 0.0);
    }
    if fabs(x) < 1.6e6 {
        let k = rint(x * INV_PIO2);
        let w = x - k * PIO2_1;
        let (y, e) = two_sum(w, -(k * PIO2_2));
        let e = e - k * PIO2_3 - k * PIO2_4;
        let (rh, rl) = fast_two_sum(y, e);
        return ((k as i64 & 3) as i32, rh, rl);
    }
    rem_pio2_large(x)
}

/// sin(r) for |r| <= pi/4 + a little (Taylor to r^19).
fn sin_kernel(r: f64, rl: f64) -> f64 {
    let z = r * r;
    // -1/3! + z/5! - z^2/7! + ...
    let mut p = -INV_FACT[19];
    let mut n = 17;
    let mut sign = 1.0;
    while n >= 3 {
        p = p * z + sign * INV_FACT[n];
        sign = -sign;
        n -= 2;
    }
    // p is now (-1/6 + z/120 - ...); sign bookkeeping: n=17 is +, 15 -, ... 3 -.
    r + (rl + r * z * p)
}

/// cos(r) for |r| <= pi/4 + a little (Taylor to r^20).
fn cos_kernel(r: f64, rl: f64) -> f64 {
    let z = r * r;
    // 1/4! - z/6! + z^2/8! - ... + z^8/20!
    let mut p = INV_FACT[20];
    let mut n = 18;
    let mut sign = -1.0;
    while n >= 4 {
        p = p * z + sign * INV_FACT[n];
        sign = -sign;
        n -= 2;
    }
    let hz = 0.5 * z;
    let w = 1.0 - hz;
    w + (((1.0 - w) - hz) + (z * z * p - r * rl))
}

pub fn sin(x: f64) -> f64 {
    if !x.is_finite() {
        return NAN;
    }
    if fabs(x) < 1e-150 {
        return x;
    }
    let (q, r, rl) = rem_pio2(x);
    match q {
        0 => sin_kernel(r, rl),
        1 => cos_kernel(r, rl),
        2 => -sin_kernel(r, rl),
        _ => -cos_kernel(r, rl),
    }
}

pub fn cos(x: f64) -> f64 {
    if !x.is_finite() {
        return NAN;
    }
    let (q, r, rl) = rem_pio2(x);
    match q {
        0 => cos_kernel(r, rl),
        1 => -sin_kernel(r, rl),
        2 => -cos_kernel(r, rl),
        _ => sin_kernel(r, rl),
    }
}

pub fn tan(x: f64) -> f64 {
    if !x.is_finite() {
        return NAN;
    }
    if fabs(x) < 1e-150 {
        return x;
    }
    let (q, r, rl) = rem_pio2(x);
    let (s, c) = (sin_kernel(r, rl), cos_kernel(r, rl));
    if q & 1 == 0 { s / c } else { -c / s }
}

/// atan(u) for |u| <= 2 - sqrt(3) + a little (series to u^31).
fn atan_kernel(u: f64) -> f64 {
    let z = u * u;
    let mut p = -1.0 / 31.0;
    let mut k = 29;
    let mut sign = 1.0;
    while k >= 3 {
        p = p * z + sign / k as f64;
        sign = -sign;
        k -= 2;
    }
    u + u * z * p
}

pub fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    let a = fabs(x);
    if a < 1e-150 {
        return x;
    }
    if a > 7.378697629483821e19 {
        return copysign(PIO2, x);
    }
    // atan(a) = pi/2 - atan(1/a) for a > 1.
    let (t, flip) = if a > 1.0 { (1.0 / a, true) } else { (a, false) };
    // atan(t) = pi/6 + atan((t*sqrt3 - 1) / (sqrt3 + t)).
    let (hi, lo, v) = if t > 0.2679491924311227 { (PIO6, PIO6_LO, atan_kernel((t * SQRT3 - 1.0) / (SQRT3 + t))) } else { (0.0, 0.0, atan_kernel(t)) };
    let r = if flip { (PIO2 - hi) + ((PIO2_LO - lo) - v) } else { hi + (lo + v) };
    copysign(r, x)
}

pub fn atan2(y: f64, x: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return x + y;
    }
    if y == 0.0 {
        return if x > 0.0 || (x == 0.0 && x.is_sign_positive()) { y } else { copysign(PI, y) };
    }
    if x == 0.0 {
        return copysign(PIO2, y);
    }
    if y.is_infinite() {
        return copysign(
            if x == INF {
                PIO4
            } else if x == -INF {
                3.0 * PIO4
            } else {
                PIO2
            },
            y,
        );
    }
    if x.is_infinite() {
        return if x > 0.0 { copysign(0.0, y) } else { copysign(PI, y) };
    }
    let q = fabs(y / x);
    let a = if q.is_infinite() { PIO2 } else { atan(q) };
    let r = if x > 0.0 { a } else { PI - (a - PI_LO) };
    copysign(r, y)
}

/// Coefficients of asin(s) = s + s * sum(ASIN_C[n] * s^(2n+2)): the series
/// term (2n)! / (4^n (n!)^2 (2n + 1)) for n = 1..=36.
const ASIN_C: [f64; 36] = {
    let mut c = [0.0f64; 36];
    let mut binom = 1.0f64; // (2n)! / (4^n (n!)^2)
    let mut n = 1;
    while n <= 36 {
        binom = binom * (2 * n - 1) as f64 / (2 * n) as f64;
        c[n - 1] = binom / (2 * n + 1) as f64;
        n += 1;
    }
    c
};

/// asin(s) - s for 0 <= |s| <= 1/2 (the series after its first term).
fn asin_tail(s: f64) -> f64 {
    let z = s * s;
    let mut p = ASIN_C[35];
    let mut k = 34;
    loop {
        p = p * z + ASIN_C[k];
        if k == 0 {
            break;
        }
        k -= 1;
    }
    s * z * p
}

/// sqrt((1 - a) / 2) for 1/2 <= a <= 1, as hi + lo.
fn half_versine_sqrt(a: f64) -> (f64, f64) {
    let w = (1.0 - a) * 0.5; // exact
    let s = sqrt(w);
    if s == 0.0 {
        return (0.0, 0.0);
    }
    let (ss, sse) = two_prod(s, s);
    (s, ((w - ss) - sse) / (2.0 * s))
}

pub fn asin(x: f64) -> f64 {
    let a = fabs(x);
    if x.is_nan() || a > 1.0 {
        return NAN;
    }
    if a < 0.5 {
        return x + asin_tail(x);
    }
    // asin(a) = pi/2 - 2 asin(s), s = sqrt((1 - a) / 2) <= 1/2.
    let (s, sl) = half_versine_sqrt(a);
    let (h, l) = two_sum(PIO2, -2.0 * s);
    let r = h + (l + (PIO2_LO - 2.0 * (sl + asin_tail(s))));
    copysign(r, x)
}

pub fn acos(x: f64) -> f64 {
    let a = fabs(x);
    if x.is_nan() || a > 1.0 {
        return NAN;
    }
    if a < 0.5 {
        // pi/2 - asin(x)
        let (h, l) = two_sum(PIO2, -x);
        return h + (l + (PIO2_LO - asin_tail(x)));
    }
    let (s, sl) = half_versine_sqrt(a);
    if x > 0.0 {
        // 2 asin(s)
        return 2.0 * s + 2.0 * (sl + asin_tail(s));
    }
    // pi - 2 asin(s)
    let (h, l) = two_sum(PI, -2.0 * s);
    h + (l + (PI_LO - 2.0 * (sl + asin_tail(s))))
}

// ---- hyperbolic functions ------------------------------------------------------------------------------

pub fn sinh(x: f64) -> f64 {
    if !x.is_finite() || fabs(x) < 1e-150 {
        return x;
    }
    let a = fabs(x);
    let r = if a < 22.0 {
        let t = expm1(a);
        0.5 * (t + t / (t + 1.0))
    } else if a < 709.78 {
        0.5 * exp(a)
    } else {
        let w = exp(0.5 * a);
        0.5 * w * w
    };
    copysign(r, x)
}

pub fn cosh(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    let a = fabs(x);
    if a < 0.3466 {
        let t = expm1(a);
        return 1.0 + t * t / (2.0 * (1.0 + t));
    }
    if a < 22.0 {
        let e = exp(a);
        return 0.5 * e + 0.5 / e;
    }
    if a < 709.78 {
        return 0.5 * exp(a);
    }
    let w = exp(0.5 * a);
    0.5 * w * w
}

pub fn tanh(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    let a = fabs(x);
    if a > 22.0 {
        return copysign(1.0, x);
    }
    if a < 1e-150 {
        return x;
    }
    let t = expm1(2.0 * a);
    // t / (t + 2) with the sum and the quotient corrected.
    let (d, dl) = two_sum(t, 2.0);
    let q = t / d;
    let (qd, qde) = two_prod(q, d);
    let q = q + (((t - qd) - qde) - q * dl) / d;
    copysign(q, x)
}

pub fn asinh(x: f64) -> f64 {
    if !x.is_finite() || fabs(x) < 1e-150 {
        return x;
    }
    let a = fabs(x);
    let r = if a > 2.68435456e8 {
        log(a) + LN2
    } else if a > 2.0 {
        log(2.0 * a + 1.0 / (sqrt(a * a + 1.0) + a))
    } else {
        let a2 = a * a;
        log1p(a + a2 / (1.0 + sqrt(1.0 + a2)))
    };
    copysign(r, x)
}

pub fn acosh(x: f64) -> f64 {
    if x.is_nan() || x < 1.0 {
        return NAN;
    }
    if x == INF {
        return x;
    }
    if x > 2.68435456e8 {
        return log(x) + LN2;
    }
    if x > 2.0 {
        return log(2.0 * x - 1.0 / (x + sqrt(x * x - 1.0)));
    }
    let t = x - 1.0;
    log1p(t + sqrt(2.0 * t + t * t))
}

pub fn atanh(x: f64) -> f64 {
    let a = fabs(x);
    if x.is_nan() || a > 1.0 {
        return NAN;
    }
    if a == 1.0 {
        return copysign(INF, x);
    }
    if a < 1e-150 {
        return x;
    }
    let r = if a < 0.5 { 0.5 * log1p(2.0 * a + 2.0 * a * a / (1.0 - a)) } else { 0.5 * log1p(2.0 * a / (1.0 - a)) };
    copysign(r, x)
}

// ---- error and gamma functions ---------------------------------------------------------------------------

/// erfc(x) for x >= 2 by its continued fraction (modified Lentz).
fn erfc_cf(x: f64) -> f64 {
    // erfc(x) = exp(-x^2)/sqrt(pi) * 1/(x + (1/2)/(x + 1/(x + (3/2)/(x + 2/(x + ...)))))
    let tiny = 1e-300;
    let mut f = x;
    let mut c = x;
    let mut d = 0.0;
    for n in 1..300 {
        let an = n as f64 * 0.5;
        d = x + an * d;
        if d == 0.0 {
            d = tiny;
        }
        c = x + an / c;
        if c == 0.0 {
            c = tiny;
        }
        d = 1.0 / d;
        let delta = c * d;
        f *= delta;
        if fabs(delta - 1.0) < 1e-17 {
            break;
        }
    }
    // exp(-x^2) with x^2 split exactly.
    let (s, se) = two_prod(x, x);
    exp_dd(-s, -se) * (0.5 * TWO_OVER_SQRT_PI) / f
}

/// erf(x) for |x| < 2.5 by its Maclaurin series.
fn erf_series(x: f64) -> f64 {
    let z = x * x;
    let mut term = x;
    let mut sum = x;
    // For |x| < 2.5 the terms are below 1e-17 of the sum after about 60
    // steps; the bound also ends the loop for x = 0.
    for k in 1..200 {
        let n = k as f64;
        term *= -z / n;
        let t = term / (2.0 * n + 1.0);
        sum += t;
        if fabs(t) <= 1e-17 * fabs(sum) {
            break;
        }
    }
    sum * TWO_OVER_SQRT_PI
}

pub fn erf(x: f64) -> f64 {
    if x.is_nan() || x == 0.0 {
        return x;
    }
    let a = fabs(x);
    if a < 2.5 {
        return erf_series(x);
    }
    if a > 6.0 {
        return copysign(1.0, x);
    }
    copysign(1.0 - erfc_cf(a), x)
}

pub fn erfc(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x < 0.5 {
        return 1.0 - erf(x);
    }
    if x > 27.3 {
        return 0.0;
    }
    if x < 2.5 {
        return 1.0 - erf_series(x);
    }
    erfc_cf(x)
}

/// Lanczos approximation (g = 7, nine terms) of Gamma(x) for x >= 0.5.
fn gamma_lanczos(x: f64) -> f64 {
    const G: f64 = 7.0;
    const C: [f64; 9] = [
        0.99999999999980993,
        676.5203681218851,
        -1259.1392167224028,
        771.32342877765313,
        -176.61502916214059,
        12.507343278686905,
        -0.13857109526572012,
        9.9843695780195716e-6,
        1.5056327351493116e-7,
    ];
    let x = x - 1.0;
    let mut a = C[0];
    let t = x + G + 0.5;
    for (i, &c) in C.iter().enumerate().skip(1) {
        a += c / (x + i as f64);
    }
    // sqrt(2 pi) * t^(x + 0.5) * e^-t * a, as pow(t, (x+0.5)/2)^2 to delay overflow.
    let h = pow(t, 0.5 * (x + 0.5));
    2.5066282746310002 * h * (h * exp(-t)) * a
}

pub fn tgamma(x: f64) -> f64 {
    if x.is_nan() || x == INF {
        return x;
    }
    if x == -INF {
        return NAN;
    }
    if x == 0.0 {
        return copysign(INF, x);
    }
    if x < 0.0 && is_integer(x) {
        return NAN;
    }
    if x > 171.62434868396 {
        return INF;
    }
    if is_integer(x) && x <= 23.0 {
        let mut p = 1.0;
        let mut k = 2.0;
        while k < x {
            p *= k;
            k += 1.0;
        }
        return p;
    }
    if x < 0.5 {
        // Reflection: Gamma(x) Gamma(1 - x) = pi / sin(pi x).
        // Far below zero the product overflows and the result is a signed zero.
        return PI / (sin_pi(x) * gamma_lanczos(1.0 - x));
    }
    gamma_lanczos(x)
}

/// sin(pi x), exact at integers.
fn sin_pi(x: f64) -> f64 {
    let r = x - 2.0 * rint(x * 0.5); // in [-1, 1]
    if r == 0.0 || fabs(r) == 1.0 {
        return copysign(0.0, x);
    }
    sin(PI * r)
}

/// log|Gamma(x)| and the sign of Gamma(x).
pub fn lgamma(x: f64) -> (f64, i32) {
    if x.is_nan() {
        return (x, 1);
    }
    if x.is_infinite() {
        return (INF, 1);
    }
    if x <= 0.0 && is_integer(x) {
        return (INF, 1);
    }
    if x < 0.5 {
        // log|Gamma(x)| = log(pi / |sin(pi x)|) - log|Gamma(1 - x)|.
        let s = sin_pi(x);
        let (l, _) = lgamma(1.0 - x);
        return (log(PI / fabs(s)) - l, if s < 0.0 { -1 } else { 1 });
    }
    if x == 1.0 || x == 2.0 {
        return (0.0, 1);
    }
    if x < 15.0 {
        return (log(gamma_lanczos(x)), 1);
    }
    // Stirling's series.
    let z = 1.0 / (x * x);
    let series = (1.0 / 12.0 - z * (1.0 / 360.0 - z * (1.0 / 1260.0 - z * (1.0 / 1680.0)))) / x;
    ((x - 0.5) * log(x) - x + 0.9189385332046728 + series, 1)
}

// ---- long double conversions -----------------------------------------------------------------------------

/// An x87 80-bit extended value (64-bit mantissa, 15-bit exponent) as a double.
pub fn x87_to_f64(m: u64, se: u16) -> f64 {
    let neg = se & 0x8000 != 0;
    let e = (se & 0x7fff) as i32;
    let v = if e == 0x7fff {
        if m << 1 == 0 { INF } else { NAN }
    } else if m == 0 {
        0.0
    } else {
        // m * 2^(e - 16383 - 63); m to double rounds once.
        let mut v = m as f64;
        let mut n = e - 16383 - 63;
        if n < -1000 {
            v = scalbn(v, -500);
            n += 500;
        }
        scalbn(v, n)
    };
    if neg { -v } else { v }
}

/// A double as an x87 80-bit value: (mantissa, sign and exponent).
pub fn f64_to_x87(x: f64) -> (u64, u16) {
    let s = if x.is_sign_negative() { 0x8000u16 } else { 0 };
    if x.is_nan() {
        return (0xc000_0000_0000_0000, s | 0x7fff);
    }
    if x.is_infinite() {
        return (0x8000_0000_0000_0000, s | 0x7fff);
    }
    if x == 0.0 {
        return (0, s);
    }
    let (m, e) = frexp(fabs(x)); // m in [0.5, 1)
    let mant = (scalbn(m, 53) as u64) << 11; // top bit set
    (mant, s | (e - 1 + 16383) as u16)
}

/// An IEEE binary128 value (bits) as a double.
pub fn f128_to_f64(b: u128) -> f64 {
    let neg = b >> 127 != 0;
    let e = ((b >> 112) & 0x7fff) as i32;
    let frac = b & ((1u128 << 112) - 1);
    let v = if e == 0x7fff {
        if frac == 0 { INF } else { NAN }
    } else if e == 0 && frac == 0 {
        0.0
    } else {
        let full = if e == 0 { frac } else { frac | (1u128 << 112) };
        // Keep 64 bits (and whether anything below was set) and round once.
        let sticky = (full & ((1u128 << 49) - 1)) != 0;
        let top = ((full >> 49) as u64) | sticky as u64;
        let ee = if e == 0 { 1 } else { e };
        let mut v = top as f64;
        let mut n = ee - 16383 - 63;
        if n < -1000 {
            v = scalbn(v, -500);
            n += 500;
        }
        scalbn(v, n)
    };
    if neg { -v } else { v }
}

/// A double as IEEE binary128 bits (exact).
pub fn f64_to_f128(x: f64) -> u128 {
    let s = (x.is_sign_negative() as u128) << 127;
    if x.is_nan() {
        return s | (0x7fffu128 << 112) | (1u128 << 111);
    }
    if x.is_infinite() {
        return s | (0x7fffu128 << 112);
    }
    if x == 0.0 {
        return s;
    }
    let (m, e) = frexp(fabs(x));
    let mant = scalbn(m, 53) as u64 as u128; // 53 bits, top set
    let frac = (mant << 60) & ((1u128 << 112) - 1);
    s | (((e - 1 + 16383) as u128) << 112) | frac
}
