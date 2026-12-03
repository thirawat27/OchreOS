//! Accuracy against the host's math library (glibc's, whose elementary
//! functions are correctly rounded or within one ulp), special values from
//! C11 Annex F, and the long double conversions.

/// Distance in units in the last place (0 for equal values, both NaN, or
/// both zero).
fn ulps(a: f64, b: f64) -> u64 {
    if a.is_nan() && b.is_nan() || a == b {
        return 0;
    }
    if a.is_nan() || b.is_nan() || a.is_infinite() || b.is_infinite() {
        return u64::MAX;
    }
    let key = |x: f64| {
        let b = x.to_bits() as i64;
        if b < 0 { i64::MIN - b } else { b }
    };
    (key(a) - key(b)).unsigned_abs()
}

// The host's C library (Rust's own asinh, acosh and atanh are simple
// formulas, not the C library's).
unsafe extern "C" {
    #[link_name = "asinh"]
    fn c_asinh(x: f64) -> f64;
    #[link_name = "acosh"]
    fn c_acosh(x: f64) -> f64;
    #[link_name = "atanh"]
    fn c_atanh(x: f64) -> f64;
}
fn host_asinh(x: f64) -> f64 {
    unsafe { c_asinh(x) }
}
fn host_acosh(x: f64) -> f64 {
    unsafe { c_acosh(x) }
}
fn host_atanh(x: f64) -> f64 {
    unsafe { c_atanh(x) }
}

/// A small deterministic generator.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
    /// Values spread over many binades.
    fn log_range(&mut self, lo_exp: f64, hi_exp: f64) -> f64 {
        let x = 2f64.powf(self.range(lo_exp, hi_exp));
        if self.next() & 1 == 0 { x } else { -x }
    }
}

/// Error the reference itself may add, in ulps. glibc's results are the
/// reference the bounds below were set against. Other C libraries are less
/// exact: Windows' UCRT is 2 ulps off for `expm1(0.3732003769648997)` and
/// `atanh(0.06085787711930779)`, where this library is within 1 ulp of the
/// correctly rounded value. Elsewhere the distance to the host can therefore
/// be our error plus the host's.
const HOST_SLACK: u64 = if cfg!(all(target_os = "linux", target_env = "gnu")) { 0 } else { 2 };

fn check1(name: &str, ours: fn(f64) -> f64, host: fn(f64) -> f64, inputs: &[f64], max_ulps: u64) {
    let mut worst = (0u64, 0.0f64);
    for &x in inputs {
        let u = ulps(ours(x), host(x));
        if u > worst.0 {
            worst = (u, x);
        }
    }
    let max_ulps = max_ulps + HOST_SLACK;
    assert!(worst.0 <= max_ulps, "{name}({:e}) = {:e}, host {:e}: {} ulps", worst.1, ours(worst.1), host(worst.1), worst.0);
    eprintln!("{name}: worst {} ulps", worst.0);
}

fn inputs(f: impl Fn(&mut Rng) -> f64) -> Vec<f64> {
    let mut r = Rng(0x9e3779b97f4a7c15);
    (0..200_000).map(|_| f(&mut r)).collect()
}

#[test]
fn exponentials_and_logarithms() {
    check1("exp", cmath::exp, f64::exp, &inputs(|r| r.range(-745.0, 709.7)), 1);
    check1("exp small", cmath::exp, f64::exp, &inputs(|r| r.log_range(-60.0, 0.0)), 1);
    check1("exp2", cmath::exp2, f64::exp2, &inputs(|r| r.range(-1074.0, 1023.9)), 1);
    check1("expm1", cmath::expm1, f64::exp_m1, &inputs(|r| r.range(-40.0, 709.0)), 2);
    check1("expm1 small", cmath::expm1, f64::exp_m1, &inputs(|r| r.log_range(-80.0, 0.0)), 2);
    check1("log", cmath::log, f64::ln, &inputs(|r| r.log_range(-1074.0, 1023.0).abs()), 1);
    check1("log near 1", cmath::log, f64::ln, &inputs(|r| r.range(0.5, 2.0)), 1);
    check1("log2", cmath::log2, f64::log2, &inputs(|r| r.log_range(-1074.0, 1023.0).abs()), 1);
    check1("log10", cmath::log10, f64::log10, &inputs(|r| r.log_range(-1074.0, 1023.0).abs()), 2);
    check1("log1p", cmath::log1p, f64::ln_1p, &inputs(|r| r.range(-0.999, 100.0)), 2);
    check1("log1p small", cmath::log1p, f64::ln_1p, &inputs(|r| r.log_range(-80.0, -1.0)), 1);
    check1("cbrt", cmath::cbrt, f64::cbrt, &inputs(|r| r.log_range(-1074.0, 1023.0)), 1);
    check1("sqrt", cmath::sqrt, f64::sqrt, &inputs(|r| r.log_range(-1074.0, 1023.0).abs()), 0);
    for x in [1.0, 10.0, 100.0, 1e3, 1e10, 1e22] {
        assert_eq!(cmath::log10(x), x.log10());
    }
    for k in -1074..1024 {
        let p = if k >= -1022 { f64::from_bits(((k + 1023) as u64) << 52) } else { f64::from_bits(1 << (k + 1074)) };
        assert_eq!(cmath::log2(p), k as f64);
        assert_eq!(cmath::exp2(k as f64), p);
    }
}

#[test]
fn pow_is_accurate() {
    let mut r = Rng(12345);
    let mut worst = 0;
    for _ in 0..300_000 {
        let x = r.log_range(-30.0, 30.0).abs();
        let y = r.range(-30.0, 30.0);
        worst = worst.max(ulps(cmath::pow(x, y), x.powf(y)));
    }
    for _ in 0..100_000 {
        // Results near the ends of the range.
        let x = r.range(1.0001, 3.0);
        let y = r.range(600.0, 1000.0) * if r.next() & 1 == 0 { 1.0 } else { -1.0 };
        worst = worst.max(ulps(cmath::pow(x, y), x.powf(y)));
    }
    assert!(worst <= 2, "pow: {worst} ulps");
    for (x, y) in [(2.0, 10.0), (10.0, 15.0), (3.0, 3.0), (-2.0, 3.0), (-2.0, -3.0), (0.5, 1074.0), (7.0, -2.0)] {
        assert_eq!(cmath::pow(x, y), f64::powf(x, y), "{x}^{y}");
    }
}

#[test]
fn trigonometry() {
    check1("sin", cmath::sin, f64::sin, &inputs(|r| r.range(-100.0, 100.0)), 1);
    check1("cos", cmath::cos, f64::cos, &inputs(|r| r.range(-100.0, 100.0)), 1);
    check1("tan", cmath::tan, f64::tan, &inputs(|r| r.range(-100.0, 100.0)), 2);
    check1("sin medium", cmath::sin, f64::sin, &inputs(|r| r.range(-1.5e6, 1.5e6)), 1);
    check1("cos medium", cmath::cos, f64::cos, &inputs(|r| r.range(-1.5e6, 1.5e6)), 1);
    // Payne-Hanek reduction for huge arguments.
    check1("sin huge", cmath::sin, f64::sin, &inputs(|r| r.log_range(21.0, 1023.0)), 1);
    check1("cos huge", cmath::cos, f64::cos, &inputs(|r| r.log_range(21.0, 1023.0)), 1);
    check1("tan huge", cmath::tan, f64::tan, &inputs(|r| r.log_range(21.0, 1023.0)), 2);
    check1("sin tiny", cmath::sin, f64::sin, &inputs(|r| r.log_range(-1074.0, -1.0)), 1);
    check1("atan", cmath::atan, f64::atan, &inputs(|r| r.log_range(-40.0, 70.0)), 2);
    check1("asin", cmath::asin, f64::asin, &inputs(|r| r.range(-1.0, 1.0)), 1);
    check1("acos", cmath::acos, f64::acos, &inputs(|r| r.range(-1.0, 1.0)), 1);
    let mut r = Rng(7);
    let mut worst = 0;
    for _ in 0..200_000 {
        let (y, x) = (r.log_range(-20.0, 20.0), r.log_range(-20.0, 20.0));
        worst = worst.max(ulps(cmath::atan2(y, x), y.atan2(x)));
    }
    assert!(worst <= 3, "atan2: {worst} ulps");
    // Known values: multiples of pi/2 that are closest to representable.
    assert_eq!(cmath::sin(1e22), 1e22f64.sin());
    assert_eq!(cmath::cos(f64::MAX), f64::MAX.cos());
}

#[test]
fn hyperbolic() {
    check1("sinh", cmath::sinh, f64::sinh, &inputs(|r| r.range(-710.0, 710.0)), 2);
    check1("cosh", cmath::cosh, f64::cosh, &inputs(|r| r.range(-710.0, 710.0)), 2);
    check1("tanh", cmath::tanh, f64::tanh, &inputs(|r| r.range(-25.0, 25.0)), 2);
    check1("small sinh", cmath::sinh, f64::sinh, &inputs(|r| r.log_range(-60.0, 0.0)), 2);
    check1("asinh", cmath::asinh, host_asinh, &inputs(|r| r.log_range(-40.0, 600.0)), 2);
    check1("acosh", cmath::acosh, host_acosh, &inputs(|r| r.log_range(0.0, 600.0).abs().max(1.0)), 2);
    check1("atanh", cmath::atanh, host_atanh, &inputs(|r| r.range(-0.9999, 0.9999)), 2);
}

#[test]
fn exact_functions() {
    let mut r = Rng(99);
    for _ in 0..200_000 {
        let x = r.log_range(-1074.0, 1023.0);
        let y = r.log_range(-1074.0, 1023.0);
        let fm = cmath::fmod(x, y);
        // fmod is exact; compare with the host.
        assert_eq!(fm.to_bits(), (x % y).to_bits(), "fmod({x:e}, {y:e})");
        for f in [x, x * 1e-10, x.trunc() + 0.5] {
            assert_eq!(cmath::floor(f).to_bits(), f.floor().to_bits());
            assert_eq!(cmath::ceil(f).to_bits(), f.ceil().to_bits());
            assert_eq!(cmath::trunc(f).to_bits(), f.trunc().to_bits());
            assert_eq!(cmath::round(f).to_bits(), f.round().to_bits());
            assert_eq!(cmath::rint(f).to_bits(), f.round_ties_even().to_bits(), "rint({f})");
        }
        let (m, e) = cmath::frexp(x);
        assert!((0.5..1.0).contains(&m.abs()) && cmath::scalbn(m, e) == x);
        let k = (r.next() % 2200) as i32 - 1100;
        let want = x * 2f64.powi(k.clamp(-1022, 1023)) * 2f64.powi(k - k.clamp(-1022, 1023));
        if want.is_finite() && want.abs() > f64::MIN_POSITIVE {
            assert_eq!(cmath::scalbn(x, k), want, "scalbn({x:e}, {k})");
        }
        let h = cmath::hypot(x, y);
        assert!(ulps(h, x.hypot(y)) <= 1, "hypot({x:e}, {y:e})");
        let rem = cmath::remainder(x, y);
        assert!(rem.abs() <= y.abs() / 2.0, "remainder({x:e}, {y:e}) = {rem:e}");
    }
    assert_eq!(cmath::remainder(5.0, 2.0), 1.0);
    assert_eq!(cmath::remainder(7.0, 2.0), -1.0);
    assert_eq!(cmath::remainder(-5.5, 2.0), 0.5);
    assert_eq!(cmath::fma(2.0, 3.0, 4.0), 10.0);
    assert_eq!(cmath::nextafter(1.0, 2.0), 1.0 + f64::EPSILON);
    assert_eq!(cmath::nextafter(0.0, -1.0), -f64::from_bits(1));
}

#[test]
fn special_values_annex_f() {
    let inf = f64::INFINITY;
    let nan = f64::NAN;
    assert!(cmath::log(-1.0).is_nan() && cmath::log(0.0) == -inf && cmath::log(inf) == inf);
    assert!(cmath::sqrt(-1.0).is_nan());
    assert!(cmath::sin(inf).is_nan() && cmath::cos(-inf).is_nan() && cmath::tan(nan).is_nan());
    assert!(cmath::asin(1.5).is_nan() && cmath::acos(-1.5).is_nan());
    assert!(cmath::fmod(1.0, 0.0).is_nan() && cmath::fmod(inf, 1.0).is_nan());
    assert_eq!(cmath::fmod(3.0, inf), 3.0);
    assert_eq!(cmath::exp(-inf), 0.0);
    assert_eq!(cmath::exp(1000.0), inf);
    assert_eq!(cmath::exp(-1000.0), 0.0);
    // pow special cases.
    assert_eq!(cmath::pow(nan, 0.0), 1.0);
    assert_eq!(cmath::pow(1.0, nan), 1.0);
    assert_eq!(cmath::pow(-1.0, inf), 1.0);
    assert_eq!(cmath::pow(0.0, -1.0), inf);
    assert_eq!(cmath::pow(-0.0, -1.0), -inf);
    assert_eq!(cmath::pow(-0.0, -2.0), inf);
    assert_eq!(cmath::pow(-0.0, 3.0).to_bits(), (-0.0f64).to_bits());
    assert_eq!(cmath::pow(0.5, inf), 0.0);
    assert_eq!(cmath::pow(2.0, -inf), 0.0);
    assert_eq!(cmath::pow(-inf, 3.0), -inf);
    assert_eq!(cmath::pow(-inf, -3.0).to_bits(), (-0.0f64).to_bits());
    assert!(cmath::pow(-2.0, 0.5).is_nan());
    assert_eq!(cmath::pow(10.0, 400.0), inf);
    assert_eq!(cmath::pow(10.0, -400.0), 0.0);
    assert_eq!(cmath::atan2(0.0, -0.0), std::f64::consts::PI);
    assert_eq!(cmath::atan2(-0.0, -0.0), -std::f64::consts::PI);
    assert_eq!(cmath::atan2(-0.0, 0.0).to_bits(), (-0.0f64).to_bits());
    assert_eq!(cmath::atan2(inf, -inf), 3.0 * std::f64::consts::FRAC_PI_4);
    assert_eq!(cmath::atan2(1.0, inf), 0.0);
    assert_eq!(cmath::atanh(1.0), inf);
    assert!(cmath::atanh(1.5).is_nan() && cmath::acosh(0.5).is_nan());
    assert_eq!(cmath::tgamma(0.0), inf);
    assert_eq!(cmath::tgamma(-0.0), -inf);
    assert!(cmath::tgamma(-3.0).is_nan());
    assert_eq!(cmath::tgamma(200.0), inf);
    assert_eq!(cmath::lgamma(-2.0).0, inf);
    assert_eq!(cmath::rint(-0.3).to_bits(), (-0.0f64).to_bits());
    assert_eq!(cmath::round(-0.5), -1.0);
    assert_eq!(cmath::round(2.5), 3.0);
    assert_eq!(cmath::rint(2.5), 2.0);
    assert_eq!(cmath::frexp(0.0), (0.0, 0));
    assert_eq!(cmath::modf(-3.5), (-0.5, -3.0));
    assert_eq!(cmath::modf(inf).0, 0.0);
}

#[test]
fn error_and_gamma_functions() {
    // Reference values: erf(1), erfc(3), Gamma(0.5) = sqrt(pi), Gamma(10) = 9!,
    // Gamma(-0.5) = -2 sqrt(pi), lgamma(100) = ln(99!).
    let close = |a: f64, b: f64| ((a - b) / b).abs() < 1e-13;
    assert!(close(cmath::erf(1.0), 0.8427007929497149));
    assert!(close(cmath::erf(-0.3), -0.3286267594591274));
    assert!(close(cmath::erf(2.7), 0.9998656672600594));
    assert!(close(cmath::erfc(3.0), 2.209049699858544e-5));
    assert!(close(cmath::erfc(10.0), 2.088487583762545e-45));
    assert!(close(cmath::erfc(0.5), 0.4795001221869535));
    assert!(close(cmath::tgamma(0.5), 1.7724538509055159));
    assert_eq!(cmath::tgamma(10.0), 362880.0);
    assert!(close(cmath::tgamma(-0.5), -3.5449077018110318));
    assert!(close(cmath::tgamma(170.5), 5.56209241456e305 * (1.0 + 0.0)) || ((cmath::tgamma(170.5) - 5.56209241456e305) / 5.56209241456e305).abs() < 1e-11);
    assert!(close(cmath::lgamma(100.0).0, 359.1342053695754));
    assert!(close(cmath::lgamma(0.1).0, 2.252712651734206));
    assert_eq!(cmath::lgamma(-0.5).1, -1);
    assert!(close(cmath::lgamma(-0.5).0, 1.2655121234846454));
    // Zeros and the ends of each method's interval finish (no endless series).
    for x in [0.0, -0.0, 1e-300, 2.4999999, 2.5, 6.0, 27.3, 30.0, -30.0, f64::MIN_POSITIVE] {
        assert!(cmath::erf(x).abs() <= 1.0 && (0.0..=2.0).contains(&cmath::erfc(x)), "erf({x})");
    }
    assert_eq!(cmath::erf(0.0), 0.0);
    assert_eq!(cmath::erf(-0.0).to_bits(), (-0.0f64).to_bits());
    assert_eq!(cmath::erfc(0.0), 1.0);
    let mut r = Rng(3);
    for _ in 0..20000 {
        let x = r.range(-6.0, 6.0);
        let e = cmath::erf(x);
        assert!(e.abs() <= 1.0 && (cmath::erfc(x) - (1.0 - e)).abs() < 1e-15, "erf({x})");
    }
}

#[test]
fn long_double_conversions() {
    let mut r = Rng(5);
    for _ in 0..100_000 {
        let x = r.log_range(-1074.0, 1023.0);
        let (m, se) = cmath::f64_to_x87(x);
        assert_eq!(cmath::x87_to_f64(m, se), x);
        assert_eq!(cmath::f128_to_f64(cmath::f64_to_f128(x)), x);
    }
    for x in [0.0, -0.0, f64::INFINITY, -f64::INFINITY, f64::MIN_POSITIVE, f64::MAX] {
        let (m, se) = cmath::f64_to_x87(x);
        assert_eq!(cmath::x87_to_f64(m, se).to_bits(), x.to_bits());
        assert_eq!(cmath::f128_to_f64(cmath::f64_to_f128(x)).to_bits(), x.to_bits());
    }
    assert!(cmath::f128_to_f64(cmath::f64_to_f128(f64::NAN)).is_nan());
    // 1.0 in both formats.
    assert_eq!(cmath::f64_to_x87(1.0), (1 << 63, 16383));
    assert_eq!(cmath::f64_to_f128(1.0), 16383u128 << 112);
    // Rounding from 64 or 112 mantissa bits: 1 + 2^-60 is 1 in a double.
    assert_eq!(cmath::x87_to_f64((1 << 63) | 8, 16383), 1.0);
    assert_eq!(cmath::f128_to_f64((16383u128 << 112) | 1), 1.0);
    // Too large or too small for a double.
    assert_eq!(cmath::x87_to_f64(1 << 63, 16383 + 2000), f64::INFINITY);
    assert_eq!(cmath::f128_to_f64(1u128 << 112), 0.0);
}
