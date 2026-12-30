//! The JavaScript number formatting market-info.js leans on: `parseFloat`, `Math.round`,
//! `toFixed`, and `toLocaleString("en-US")` (plain, and with `maximumSignificantDigits: 6`).

use crate::jsjson::number_to_string;
use std::sync::LazyLock;

static FLOAT_PREFIX: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^([+-]?)(?:(Infinity)|([0-9]+)(?:\.([0-9]*))?(?:[eE]([+-]?[0-9]+))?|\.([0-9]+)(?:[eE]([+-]?[0-9]+))?)").unwrap()
});

/// `parseFloat(s)`.
pub fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(crate::jsval::JS_WS);
    let Some(c) = FLOAT_PREFIX.captures(t) else { return f64::NAN };
    let neg = &c[1] == "-";
    let v = if c.get(2).is_some() {
        f64::INFINITY
    } else {
        let (int, frac, exp) = match c.get(3) {
            Some(i) => (i.as_str(), c.get(4).map_or("", |m| m.as_str()), c.get(5).map_or("0", |m| m.as_str())),
            None => ("0", c.get(6).map_or("", |m| m.as_str()), c.get(7).map_or("0", |m| m.as_str())),
        };
        let frac = if frac.is_empty() { "0" } else { frac };
        format!("{int}.{frac}e{exp}").parse::<f64>().unwrap_or(f64::NAN)
    };
    if neg {
        -v
    } else {
        v
    }
}

/// `Math.round(x)`: halves go up, -0.4 gives -0.
pub fn math_round(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    let f = x.floor();
    let r = if x - f >= 0.5 { f + 1.0 } else { f };
    if r == 0.0 && x < 0.0 {
        -0.0
    } else {
        r
    }
}

/// Rounds the decimal digits `int.frac` half up at `keep` fraction digits.
fn round_half_up(int: &str, frac: &str, keep: usize) -> (String, String) {
    let mut digits: Vec<u8> = int.bytes().chain(frac.bytes().take(keep)).collect();
    while digits.len() < int.len() + keep {
        digits.push(b'0');
    }
    let up = frac.as_bytes().get(keep).is_some_and(|d| *d >= b'5');
    let mut int_len = int.len();
    if up {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, b'1');
                int_len += 1;
                break;
            }
            i -= 1;
            if digits[i] == b'9' {
                digits[i] = b'0';
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let s = String::from_utf8(digits).expect("digits");
    (s[..int_len].to_string(), s[int_len..].to_string())
}

/// `x.toFixed(f)`: exact decimal value, ties away from zero (the larger n).
pub fn to_fixed(x: f64, f: usize) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.abs() >= 1e21 {
        return number_to_string(x);
    }
    let exact = format!("{:.1100}", x.abs());
    let (int, frac) = exact.split_once('.').unwrap_or((&exact, ""));
    let (i, fr) = round_half_up(int, frac, f);
    let sign = if x < 0.0 { "-" } else { "" };
    if f == 0 {
        format!("{sign}{i}")
    } else {
        format!("{sign}{i}.{fr}")
    }
}

/// The shortest round-trip digits of |x| and the decimal exponent: x = 0.d1d2... * 10^e.
fn shortest(x: f64) -> (Vec<u8>, i32) {
    let e = format!("{:e}", x.abs());
    let (mant, exp) = e.split_once('e').expect("exponent");
    let digits: Vec<u8> = mant.bytes().filter(|b| *b != b'.').collect();
    (digits, exp.parse::<i32>().expect("exponent") + 1)
}

fn group(int: &str) -> String {
    let mut out = String::with_capacity(int.len() + int.len() / 3);
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `x.toLocaleString("en-US", { maximumSignificantDigits })` (`None`: the defaults, which for the
/// integers market-info passes means grouped digits). Rounds the shortest decimal form half away
/// from zero, as ICU does.
pub fn locale(x: f64, max_sig: Option<usize>) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    if x.is_infinite() {
        return format!("{sign}∞");
    }
    if x == 0.0 {
        return format!("{sign}0");
    }
    let (mut digits, mut e) = shortest(x);
    let keep = match max_sig {
        Some(n) => n,
        // maximumFractionDigits 3
        None => (e + 3).max(0) as usize,
    };
    if digits.len() > keep {
        let up = digits[keep] >= b'5';
        digits.truncate(keep);
        if up {
            let mut i = digits.len();
            loop {
                if i == 0 {
                    digits.insert(0, b'1');
                    e += 1;
                    break;
                }
                i -= 1;
                if digits[i] == b'9' {
                    digits[i] = b'0';
                } else {
                    digits[i] += 1;
                    break;
                }
            }
        }
    }
    while digits.last() == Some(&b'0') {
        digits.pop();
    }
    if digits.is_empty() {
        return format!("{sign}0");
    }
    let d = String::from_utf8(digits).expect("digits");
    let (int, frac) = if e <= 0 {
        ("0".to_string(), format!("{}{d}", "0".repeat((-e) as usize)))
    } else if (e as usize) >= d.len() {
        (format!("{d}{}", "0".repeat(e as usize - d.len())), String::new())
    } else {
        (d[..e as usize].to_string(), d[e as usize..].to_string())
    };
    if frac.is_empty() {
        format!("{sign}{}", group(&int))
    } else {
        format!("{sign}{}.{frac}", group(&int))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn javascript_formats() {
        assert_eq!(parse_float("256750928000"), 256750928000.0);
        assert_eq!(parse_float("1.5e3x"), 1500.0);
        assert_eq!(parse_float(".5"), 0.5);
        assert_eq!(parse_float("-1."), -1.0);
        assert!(parse_float("N/A").is_nan());
        assert_eq!(to_fixed(0.25, 1), "0.3");
        assert_eq!(to_fixed(-0.25, 1), "-0.3");
        assert_eq!(to_fixed(-76.1498, 1), "-76.1");
        assert_eq!(to_fixed(41.383786864, 2), "41.38");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(locale(69.96, Some(6)), "69.96");
        assert_eq!(locale(12345678.0, Some(6)), "12,345,700");
        assert_eq!(locale(0.000012345678, Some(6)), "0.0000123457");
        assert_eq!(locale(591573676.0, None), "591,573,676");
        assert_eq!(math_round(2.5), 3.0);
        assert_eq!(math_round(-2.5), -2.0);
        assert_eq!(math_round(0.49999999999999994), 0.0);
    }
}
