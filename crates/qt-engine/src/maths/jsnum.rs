//! JavaScript's number rules, for the maths port: the `Math.*` functions the original calls, `**`,
//! `toFixed`, `Math.round`, `isNum`, the 32-bit integer steps of the seeded random numbers.
//!
//! V8 computes `Math.log`, `log10`, `exp`, `acos` and `**` with its own edits of fdlibm; those are
//! ported line by line in `fdlibm.rs` and reached through the functions here. tests/maths_jsnum.rs
//! checks every function here bit for bit against Node (tests/gen/jsnum-vectors.mjs).
//!
//! Rules for ports that use this file: plain `+ - * /` and `f64::sqrt`, `abs`, `floor`, `ceil`,
//! `trunc` are IEEE-exact and may be used directly. Never use `f64::ln`, `log10`, `exp`, `powf`,
//! `powi`, `acos`, `mul_add`, `max`, `min`, `round`, `signum`: use the functions below.

/// `typeof v === "number" && !Number.isNaN(v)` for a value already known to be a number.
#[inline]
pub fn is_num(v: f64) -> bool {
    !v.is_nan()
}

/// `Math.log(x)`.
#[inline]
pub fn log(x: f64) -> f64 {
    super::fdlibm::log(x)
}

/// `Math.exp(x)`.
#[inline]
pub fn exp(x: f64) -> f64 {
    super::fdlibm::exp(x)
}

/// `Math.acos(x)`.
#[inline]
pub fn acos(x: f64) -> f64 {
    super::fdlibm::acos(x)
}

/// `Math.log10(x)`.
#[inline]
pub fn log10(x: f64) -> f64 {
    super::fdlibm::log10(x)
}

/// `x ** y` and `Math.pow(x, y)`.
#[inline]
pub fn pow(x: f64, y: f64) -> f64 {
    super::fdlibm::pow(x, y)
}

/// `Math.max(a, b)`: NaN if either is NaN, +0 beats -0.
#[inline]
pub fn max(a: f64, b: f64) -> f64 {
    crate::jsval::max(a, b)
}

/// `Math.min(a, b)`: NaN if either is NaN, -0 beats +0.
#[inline]
pub fn min(a: f64, b: f64) -> f64 {
    crate::jsval::min(a, b)
}

/// `Math.max(a, b, c)`.
#[inline]
pub fn max3(a: f64, b: f64, c: f64) -> f64 {
    max(max(a, b), c)
}

/// `Math.min(a, b, c)`.
#[inline]
pub fn min3(a: f64, b: f64, c: f64) -> f64 {
    min(min(a, b), c)
}

/// `Math.max(...xs)`: `-Infinity` for none.
pub fn max_of(xs: &[f64]) -> f64 {
    xs.iter().fold(f64::NEG_INFINITY, |m, &x| max(m, x))
}

/// `Math.min(...xs)`: `Infinity` for none.
pub fn min_of(xs: &[f64]) -> f64 {
    xs.iter().fold(f64::INFINITY, |m, &x| min(m, x))
}

/// `Math.round(x)`: the nearest integer, a half going up (toward +Infinity); keeps -0.
pub fn round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let f = x.floor();
    let r = if x - f >= 0.5 { f + 1.0 } else { f };
    if r == 0.0 && x.is_sign_negative() {
        -0.0
    } else {
        r
    }
}

/// `Math.sign(x)`: -1, 1, or x itself for NaN and the two zeros.
#[inline]
pub fn sign(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        x
    }
}

/// `x.toFixed(digits)` for `0 <= digits <= 100`: exact decimal value, a tie going away from zero.
pub fn to_fixed(x: f64, digits: usize) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.abs() >= 1e21 || x.is_infinite() {
        return crate::jsjson::number_to_string(x);
    }
    let neg = x < 0.0; // -0 prints as "0.00"
    // The exact decimal expansion of |x| (a double has at most 1074 fraction digits).
    let exact = format!("{:.1074}", x.abs());
    let (int_part, frac_part) = exact.split_once('.').expect("fixed format has a point");
    let mut digits_vec: Vec<u8> = int_part.bytes().chain(frac_part.bytes().take(digits)).map(|b| b - b'0').collect();
    let int_len = int_part.len();
    // Round half up on the exact value: the next digit decides (5 followed by anything, or a bare 5, rounds up).
    let round_up = frac_part.as_bytes().get(digits).is_some_and(|&d| d >= b'5');
    if round_up {
        let mut i = digits_vec.len();
        loop {
            if i == 0 {
                digits_vec.insert(0, 1);
                break;
            }
            i -= 1;
            if digits_vec[i] == 9 {
                digits_vec[i] = 0;
            } else {
                digits_vec[i] += 1;
                break;
            }
        }
    }
    let int_len = int_len + (digits_vec.len() - (int_part.len() + digits));
    let mut s = String::with_capacity(digits_vec.len() + 2);
    if neg {
        s.push('-');
    }
    for (i, d) in digits_vec.iter().enumerate() {
        if i == int_len {
            s.push('.');
        }
        s.push((b'0' + d) as char);
    }
    s
}

/// `Number(x.toFixed(digits))`.
pub fn to_fixed_num(x: f64, digits: usize) -> f64 {
    crate::jsval::string_to_number(&to_fixed(x, digits))
}

/// `String(x)` / `` `${x}` `` for a number.
#[inline]
pub fn to_string(x: f64) -> String {
    crate::jsjson::number_to_string(x)
}

/// `x >>> 0` (ToUint32).
pub fn to_uint32(x: f64) -> u32 {
    if !x.is_finite() {
        return 0;
    }
    let t = x.trunc();
    let m = t.rem_euclid(4294967296.0);
    m as u32
}

/// `x | 0` (ToInt32).
#[inline]
pub fn to_int32(x: f64) -> i32 {
    to_uint32(x) as i32
}

/// `Math.imul(a, b)` on values already 32-bit.
#[inline]
pub fn imul(a: u32, b: u32) -> u32 {
    a.wrapping_mul(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_and_signs() {
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round(0.49999999999999994), 0.0);
        assert!(round(-0.2).is_sign_negative() && round(-0.2) == 0.0);
        assert!(round(-0.5).is_sign_negative());
        assert_eq!(round(4503599627370497.0), 4503599627370497.0);
        assert!(sign(f64::NAN).is_nan());
        assert!(sign(-0.0).is_sign_negative());
        assert_eq!(max_of(&[]), f64::NEG_INFINITY);
        assert!(max_of(&[1.0, f64::NAN]).is_nan());
        assert!(pow(1.0, f64::INFINITY).is_nan());
        assert_eq!(pow(f64::NAN, 0.0), 1.0);
        assert_eq!(to_uint32(-1.0), 4294967295);
        assert_eq!(to_uint32(4294967296.0 + 7.9), 7);
        assert_eq!(imul(0xffff_ffff, 5), 0xffff_fffb);
    }

    #[test]
    fn to_fixed_like_js() {
        assert_eq!(to_fixed(0.125, 2), "0.13");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(-2.5, 0), "-3");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(-0.0, 2), "0.00");
        assert_eq!(to_fixed(-0.001, 2), "-0.00");
        assert_eq!(to_fixed(999.9951, 2), "1000.00");
        assert_eq!(to_fixed(0.0, 0), "0");
        assert_eq!(to_fixed(1e21, 2), "1e+21");
        assert_eq!(to_fixed(123.456, 1), "123.5");
        assert_eq!(to_fixed_num(-0.001, 2), 0.0);
    }
}
