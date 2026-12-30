//! Native port of the parts of reference/public/lib/series.js that the server-side libs import
//! (providers.js, feeds.js, imports.js): `parseTf`, `isIntraday`, `bucketStart`, `resample`,
//! `nativeBase`, `MAX_BARS`. Same arithmetic in f64, same error texts; checked against the original
//! on node-generated cases (tests/series_vectors.rs).
//!
//! The browser-only transforms (Heikin Ashi, Renko, CSV export, ...) stay in JS.

use crate::jsval;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Most bars one chart loads (`MAX_BARS`).
pub const MAX_BARS: usize = 50_000;

/// One bar. Times are UTC seconds. f64 everywhere, as in JavaScript; a JSON `null` reads as NaN
/// (and writes back as `null`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Candle {
    #[serde(deserialize_with = "num_or_nan")]
    pub time: f64,
    #[serde(deserialize_with = "num_or_nan")]
    pub open: f64,
    #[serde(deserialize_with = "num_or_nan")]
    pub high: f64,
    #[serde(deserialize_with = "num_or_nan")]
    pub low: f64,
    #[serde(deserialize_with = "num_or_nan")]
    pub close: f64,
    #[serde(default, deserialize_with = "num_or_nan")]
    pub volume: f64,
}

fn num_or_nan<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(d)?.unwrap_or(f64::NAN))
}

impl Candle {
    /// `{ time, open, high, low, close, volume }` as a JSON value (numbers print like JS).
    pub fn to_value(&self) -> Value {
        let n = crate::jsjson::num;
        let mut m = serde_json::Map::with_capacity(6);
        m.insert("time".into(), n(self.time));
        m.insert("open".into(), n(self.open));
        m.insert("high".into(), n(self.high));
        m.insert("low".into(), n(self.low));
        m.insert("close".into(), n(self.close));
        m.insert("volume".into(), n(self.volume));
        Value::Object(m)
    }
}

/// Bars as a JSON array value.
pub fn candles_value(bars: &[Candle]) -> Value {
    Value::Array(bars.iter().map(Candle::to_value).collect())
}

/// Bars as a JSON array value with Coinbase's key order (`time, low, high, open, close, volume`).
pub fn candles_value_coinbase_order(bars: &[Candle]) -> Value {
    let n = crate::jsjson::num;
    Value::Array(
        bars.iter()
            .map(|b| {
                let mut m = serde_json::Map::with_capacity(6);
                for (k, v) in [("time", b.time), ("low", b.low), ("high", b.high), ("open", b.open), ("close", b.close), ("volume", b.volume)] {
                    m.insert(k.into(), n(v));
                }
                Value::Object(m)
            })
            .collect(),
    )
}

/// Bars as JSON text, byte-identical to `JSON.stringify(bars)` in Node (what the JS host is fed).
pub fn candles_json(bars: &[Candle]) -> String {
    let mut s = String::with_capacity(bars.len() * 96 + 2);
    s.push('[');
    for (i, b) in bars.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let n = crate::jsjson::number;
        s.push_str(&format!(
            "{{\"time\":{},\"open\":{},\"high\":{},\"low\":{},\"close\":{},\"volume\":{}}}",
            n(b.time),
            n(b.open),
            n(b.high),
            n(b.low),
            n(b.close),
            n(b.volume)
        ));
    }
    s.push(']');
    s
}

/// `parseTf("15m")` -> `{ n: 15, unit: 'm', seconds: 900 }`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tf {
    pub n: f64,
    pub unit: char,
    pub seconds: f64,
}

fn unit_sec(u: char) -> f64 {
    match u {
        's' => 1.0,
        'm' => 60.0,
        'h' => 3600.0,
        'D' => 86400.0,
        'W' => 604800.0,
        'M' => 2592000.0,
        _ => f64::NAN,
    }
}

/// `parseTf(tf)`. Errors carry the reference's message (the untrimmed input in quotes).
pub fn parse_tf(tf: &str) -> Result<Tf, String> {
    let t = jsval::trim(tf);
    let bad = || format!("Bad timeframe \"{tf}\". Use forms like 1s, 5m, 4h, 1D, 1W, 1M.");
    let unit = t.chars().last().ok_or_else(bad)?;
    if !"smhDWM".contains(unit) {
        return Err(bad());
    }
    let digits = &t[..t.len() - unit.len_utf8()];
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let n = if digits.is_empty() { 1.0 } else { digits.parse::<f64>().map_err(|_| bad())? };
    if n < 1.0 {
        return Err(format!("Bad timeframe \"{tf}\""));
    }
    Ok(Tf { n, unit, seconds: n * unit_sec(unit) })
}

/// `isIntraday(tf)`.
pub fn is_intraday(tf: &str) -> Result<bool, String> {
    Ok(parse_tf(tf)?.seconds < 86400.0)
}

/// Days since 1970-01-01 to (year, month 1..=12, day), proleptic Gregorian.
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month 1..=12, day) to days since 1970-01-01.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `Date.UTC(year, month0, 1) / 1000` with JavaScript's month overflow and two-digit-year rules.
fn utc_month_start(year: f64, month0: f64) -> f64 {
    if !year.is_finite() || !month0.is_finite() {
        return f64::NAN;
    }
    let mut y = year.trunc();
    if (0.0..=99.0).contains(&y) {
        y += 1900.0;
    }
    let m = month0.trunc();
    let ym = y + (m / 12.0).floor();
    let mn = m.rem_euclid(12.0);
    let days = days_from_civil(ym as i64, mn as i64 + 1, 1);
    days as f64 * 86400.0
}

/// `bucketStart(t, tf)`: the start of the bucket a bar at `t` belongs to.
pub fn bucket_start(t: f64, tf: &Tf) -> f64 {
    let n = tf.n;
    match tf.unit {
        'M' => {
            // new Date(t * 1000): the time value is truncated to whole ms; out of range is NaN.
            let ms = (t * 1000.0).trunc();
            if !ms.is_finite() || ms.abs() > 8.64e15 {
                return f64::NAN;
            }
            let (y, m, _) = civil_from_days((ms / 86_400_000.0).floor() as i64);
            let months = (y * 12 + (m - 1)) as f64;
            let start = months - (months % n);
            utc_month_start((start / 12.0).floor(), start % 12.0)
        }
        'W' => {
            let day = (t / 86400.0).floor();
            let monday = day - ((day + 3.0) % 7.0); // 1970-01-01 was a Thursday
            let week = (monday / 7.0).floor();
            (monday - (week % n) * 7.0) * 86400.0
        }
        u => {
            let size = n * unit_sec(u);
            (t / size).floor() * size
        }
    }
}

/// `resample(bars, tf)`: merge sorted bars into a larger timeframe.
pub fn resample(bars: &[Candle], tf: &str) -> Result<Vec<Candle>, String> {
    let tf = parse_tf(tf)?;
    let mut out: Vec<Candle> = Vec::new();
    let vol = |v: f64| if v.is_nan() || v == 0.0 { 0.0 } else { v }; // b.volume || 0
    for b in bars {
        let start = bucket_start(b.time, &tf);
        match out.last_mut() {
            // `cur.time !== start`: NaN never equals, so a NaN start always opens a new bar.
            Some(cur) if cur.time == start => {
                cur.high = jsval::max(cur.high, b.high);
                cur.low = jsval::min(cur.low, b.low);
                cur.close = b.close;
                cur.volume += vol(b.volume);
            }
            _ => out.push(Candle {
                time: start,
                open: b.open,
                high: b.high,
                low: b.low,
                close: b.close,
                volume: vol(b.volume),
            }),
        }
    }
    Ok(out)
}

/// `resample(bars, tf)` for bars whose NaN high or low stands for JavaScript `null` (Yahoo's bars):
/// a bucket's first bar is copied as it is (null stays null), and merging follows `Math.max` /
/// `Math.min`, which read null as 0.
pub fn resample_js_nulls(bars: &[Candle], tf: &str) -> Result<Vec<Candle>, String> {
    let tf = parse_tf(tf)?;
    let mut out: Vec<Candle> = Vec::new();
    let vol = |v: f64| if v.is_nan() || v == 0.0 { 0.0 } else { v }; // b.volume || 0
    let z = |v: f64| if v.is_nan() { 0.0 } else { v }; // null in Math.max / Math.min
    for b in bars {
        let start = bucket_start(b.time, &tf);
        match out.last_mut() {
            Some(cur) if cur.time == start => {
                cur.high = jsval::max(z(cur.high), z(b.high));
                cur.low = jsval::min(z(cur.low), z(b.low));
                cur.close = b.close;
                cur.volume += vol(b.volume);
            }
            _ => out.push(Candle { time: start, open: b.open, high: b.high, low: b.low, close: b.close, volume: vol(b.volume) }),
        }
    }
    Ok(out)
}

/// `nativeBase(tf, natives)`: the largest native timeframe that builds the requested one.
pub fn native_base(tf: &str, natives: &[&str]) -> Result<Option<String>, String> {
    let want = parse_tf(tf)?;
    if natives.contains(&tf) {
        return Ok(Some(tf.to_string()));
    }
    let mut c: Vec<(&str, Tf)> = Vec::new();
    for n in natives {
        c.push((n, parse_tf(n)?));
    }
    let mut c: Vec<(&str, Tf)> = c
        .into_iter()
        .filter(|(_, c)| {
            if want.unit == 'M' {
                return if c.unit == 'M' { want.n % c.n == 0.0 } else { c.seconds <= 86400.0 };
            }
            if want.unit == 'W' {
                return if c.unit == 'W' {
                    want.n % c.n == 0.0
                } else {
                    c.seconds <= 86400.0 && 86400.0 % c.seconds == 0.0
                };
            }
            c.unit != 'M' && c.unit != 'W' && c.seconds <= want.seconds && want.seconds % c.seconds == 0.0
        })
        .collect();
    c.sort_by(|a, b| b.1.seconds.partial_cmp(&a.1.seconds).unwrap_or(std::cmp::Ordering::Equal));
    Ok(c.first().map(|(t, _)| t.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tf_basics() {
        assert_eq!(parse_tf("15m").unwrap(), Tf { n: 15.0, unit: 'm', seconds: 900.0 });
        assert_eq!(parse_tf(" D ").unwrap().seconds, 86400.0);
        assert_eq!(parse_tf("banana").unwrap_err(), "Bad timeframe \"banana\". Use forms like 1s, 5m, 4h, 1D, 1W, 1M.");
        assert_eq!(parse_tf("0m").unwrap_err(), "Bad timeframe \"0m\"");
        assert!(parse_tf("1d").is_err());
        assert!(parse_tf("١m").is_err(), "JS \\d is ASCII only");
    }

    #[test]
    fn calendar_round_trip() {
        for d in [-800_000, -1, 0, 1, 19_000, 2_932_896] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        assert_eq!(civil_from_days(19_737), (2024, 1, 15));
    }
}
