//! JavaScript's own conversions, for porting code that leans on them: `Number(x)`, `String(x)`,
//! truthiness, `trim()`, `encodeURIComponent`, `decodeURIComponent`, `slice(-n)`, `Math.max`.
//! Request values reach the reference as parsed JSON or query strings and pass through these, so the
//! port keeps them exact instead of guessing.

use serde_json::Value;
use std::sync::LazyLock;

/// What JavaScript's `\s` and `trim()` treat as white space (plus line terminators).
pub const JS_WS: &[char] = &[
    '\t', '\n', '\u{0b}', '\u{0c}', '\r', ' ', '\u{a0}', '\u{1680}', '\u{2000}', '\u{2001}',
    '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}',
    '\u{200a}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
];

/// The same set as a regex character class body, for porting `\s` in JS regexes to the `regex` crate.
pub const JS_WS_CLASS: &str = r"\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}";

/// `s.trim()`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(JS_WS)
}

static DECIMAL: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^[+-]?([0-9]+\.?[0-9]*|\.[0-9]+)([eE][+-]?[0-9]+)?$").unwrap());

/// `Number(s)` for a string.
pub fn string_to_number(s: &str) -> f64 {
    let t = trim(s);
    if t.is_empty() {
        return 0.0;
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let radix = |p: &str, r: u32| -> f64 {
        if p.is_empty() || !p.chars().all(|c| c.is_digit(r)) {
            return f64::NAN;
        }
        radix_pow2_to_f64(p, r)
    };
    let lower = t.get(..2).map(|p| p.to_ascii_lowercase());
    match lower.as_deref() {
        Some("0x") => return radix(&t[2..], 16),
        Some("0o") => return radix(&t[2..], 8),
        Some("0b") => return radix(&t[2..], 2),
        _ => {}
    }
    if DECIMAL.is_match(t) {
        t.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// The value of `digits` (all valid in `radix`, which is 2, 8 or 16) rounded once to the nearest
/// double, ties to even, as `Number("0x...")` does. Folding `acc * r + d` in f64 rounds after every
/// digit and goes wrong above 2^53 (e.g. "0x200000000000011").
fn radix_pow2_to_f64(digits: &str, radix: u32) -> f64 {
    let bits_per = radix.trailing_zeros();
    // The binary digits, most significant first, without leading zeros.
    let mut bits: Vec<bool> = Vec::with_capacity(digits.len() * bits_per as usize);
    for c in digits.chars() {
        let d = c.to_digit(radix).unwrap_or(0);
        for i in (0..bits_per).rev() {
            let b = (d >> i) & 1 == 1;
            if b || !bits.is_empty() {
                bits.push(b);
            }
        }
    }
    let n = bits.len();
    let mut mantissa: u64 = 0;
    for &b in bits.iter().take(53) {
        mantissa = (mantissa << 1) | u64::from(b);
    }
    if n <= 53 {
        return mantissa as f64;
    }
    let round = bits[53];
    let sticky = bits[54..].iter().any(|&b| b);
    if round && (sticky || mantissa & 1 == 1) {
        mantissa += 1; // at most 2^53: still exact
    }
    let exp = n - 53;
    if exp > 1100 {
        return f64::INFINITY;
    }
    // A power of two times an integer below 2^54: exact until it overflows to Infinity.
    mantissa as f64 * 2f64.powi(exp as i32)
}

/// `Number(v)` for a JSON value (`undefined` is `None`).
pub fn to_number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => string_to_number(s),
        Some(v @ Value::Array(_)) => string_to_number(&to_string(Some(v))),
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// `String(v)` for a JSON value (`undefined` is `None`).
pub fn to_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => crate::jsjson::number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| match x {
                Value::Null => String::new(),
                x => to_string(Some(x)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// `Boolean(v)` for a JSON value (`undefined` is `None`).
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// `x || fallback` on a JSON value, as a string: `String(x)` when x is truthy, else the fallback.
pub fn or_str(v: Option<&Value>, fallback: &str) -> String {
    if truthy(v) {
        to_string(v)
    } else {
        fallback.to_string()
    }
}

/// `encodeURIComponent(s)`.
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `decodeURIComponent(s)`; `Err` where JavaScript throws "URI malformed".
pub fn decode_uri_component(s: &str) -> Result<String, ()> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = b.get(i + 1..i + 3).ok_or(())?;
            let h = std::str::from_utf8(hex).map_err(|_| ())?;
            out.push(u8::from_str_radix(h, 16).map_err(|_| ())?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

/// The start index of `arr.slice(-n)` for an array of `len` items (n already a number >= 0).
pub fn tail_start(len: usize, n: f64) -> usize {
    let n = n.trunc();
    if n.is_nan() || n <= 0.0 {
        return 0; // slice(-0) is slice(0): everything
    }
    if n >= len as f64 {
        0
    } else {
        len - n as usize
    }
}

/// `Math.max(a, b)`: NaN wins, +0 beats -0.
pub fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { b } else { a }
    } else if a > b {
        a
    } else {
        b
    }
}

/// `Math.min(a, b)`: NaN wins, -0 beats +0.
pub fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() { a } else { b }
    } else if a < b {
        a
    } else {
        b
    }
}

/// `Date.now()` in milliseconds.
pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

/// `new Date().toISOString()`.
pub fn iso_now() -> String {
    iso_from_ms(now_ms())
}

/// `new Date(ms).toISOString()` (ms within the years 0..=9999).
pub fn iso_from_ms(ms: f64) -> String {
    let ms = ms.trunc() as i64;
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (y, m, d) = crate::series::civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        y,
        m,
        d,
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}

/// A file's `stat().mtimeMs`, the way Node computes it (seconds * 1e3 + nanoseconds / 1e6).
pub fn mtime_ms(meta: &std::fs::Metadata) -> f64 {
    match meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()) {
        Some(d) => d.as_secs() as f64 * 1e3 + d.subsec_nanos() as f64 / 1e6,
        None => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn number_and_string_conversions() {
        assert_eq!(string_to_number(" 50 "), 50.0);
        assert_eq!(string_to_number(""), 0.0);
        assert_eq!(string_to_number("0x10"), 16.0);
        // Above 2^53: one rounding, ties to even, as V8 (checked against Node).
        assert_eq!(string_to_number("0x200000000000011"), 144115188075855904.0);
        assert_eq!(string_to_number("0x20000000000001"), 9007199254740992.0);
        assert_eq!(string_to_number("0x20000000000003"), 9007199254740996.0);
        assert_eq!(string_to_number("0x1fffffffffffff"), 9007199254740991.0);
        assert_eq!(string_to_number("0x0000000000000000000ff"), 255.0);
        assert_eq!(string_to_number("0o777"), 511.0);
        assert_eq!(string_to_number("0B101"), 5.0);
        assert_eq!(string_to_number(&format!("0x1{}", "0".repeat(300))), f64::INFINITY);
        assert_eq!(string_to_number(&format!("0x{}", "f".repeat(256))), f64::INFINITY);
        assert_eq!(string_to_number(&format!("0x{}", "f".repeat(255))), 2f64.powi(1020));
        assert_eq!(string_to_number("1e3"), 1000.0);
        assert!(string_to_number("abc").is_nan());
        assert!(string_to_number("inf").is_nan());
        assert!(string_to_number("1,2").is_nan());
        assert_eq!(to_number(Some(&json!(true))), 1.0);
        assert!(to_number(None).is_nan());
        assert_eq!(to_string(Some(&json!([1, null, "a"]))), "1,,a");
        assert_eq!(to_string(Some(&json!(1.0))), "1");
        assert_eq!(to_string(None), "undefined");
        assert!(!truthy(Some(&json!(0))));
        assert!(truthy(Some(&json!("0"))));
    }

    #[test]
    fn uri_coding() {
        assert_eq!(encode_uri_component("a b/c?é"), "a%20b%2Fc%3F%C3%A9");
        assert_eq!(decode_uri_component("/..%2Fx").unwrap(), "/../x");
        assert!(decode_uri_component("/%E0%A4%A").is_err());
        assert!(decode_uri_component("%C0%AF").is_err());
    }

    #[test]
    fn slices_and_dates() {
        assert_eq!(tail_start(100, 50.5), 50);
        assert_eq!(tail_start(10, 50.0), 0);
        assert_eq!(iso_from_ms(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_from_ms(1705449600123.0), "2024-01-17T00:00:00.123Z");
        assert!(max(1.0, f64::NAN).is_nan());
    }
}
