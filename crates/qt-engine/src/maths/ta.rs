//! The series helpers of indicators.js: `source` and the `ta.*` building blocks (lines 1-399 of
//! `reference/public/lib/indicators.js`, `change` to `sessionBreak`), ported statement by
//! statement.
//!
//! Conventions for every function here:
//! - A series comes in as `&[f64]` and goes out as a new `Vec<f64>`; NaN stands for JavaScript's
//!   `NaN` and for an `undefined` read.
//! - A length `n` is a `usize` (callers pass whole numbers). Each doc comment says what `n = 0` and
//!   an `n` longer than the series give; none of these functions panics for any `n`.
//! - Where the JavaScript reads `src[i - j]` before the start (or past the end) of an array it gets
//!   `undefined`; here [`at`] gives NaN, which every use below treats exactly as JS treats
//!   `undefined` (NaN in arithmetic, `isNum` false, every comparison false).
//! - JS default parameters (`change(src, n = 1)`, `alma(.., offset = 0.85, sigma = 6)`,
//!   `linreg(.., offset = 0)`, `atr(bars, n = 14)`, `rsiOf(src, n = 14)`) are plain arguments:
//!   callers pass the default.

use super::jsnum;
use super::{vol, Candle};

/// `src[i]` as JavaScript reads it: `undefined` (NaN here) for an index outside the array.
#[inline]
pub fn at(src: &[f64], i: i64) -> f64 {
    if i >= 0 && (i as u64) < src.len() as u64 {
        src[i as usize]
    } else {
        f64::NAN
    }
}

/// JS truthiness of a number: false for 0, -0 and NaN.
#[inline]
fn truthy(x: f64) -> bool {
    x != 0.0 && !x.is_nan()
}

/// `new Array(len).fill(NaN)`.
#[inline]
fn nans(len: usize) -> Vec<f64> {
    vec![f64::NAN; len]
}

/// `source(bars, name)`: one price field per bar ("close" for an unknown name, as the original's
/// `default:` branch). "volume" reads `b.volume ?? 0` (a missing volume is 0).
pub fn source(bars: &[Candle], name: &str) -> Vec<f64> {
    match name {
        "open" => bars.iter().map(|b| b.open).collect(),
        "high" => bars.iter().map(|b| b.high).collect(),
        "low" => bars.iter().map(|b| b.low).collect(),
        "volume" => bars.iter().map(vol).collect(),
        "hl2" => bars.iter().map(|b| (b.high + b.low) / 2.0).collect(),
        "hlc3" => bars.iter().map(|b| (b.high + b.low + b.close) / 3.0).collect(),
        "ohlc4" => bars.iter().map(|b| (b.open + b.high + b.low + b.close) / 4.0).collect(),
        "hlcc4" => bars.iter().map(|b| (b.high + b.low + 2.0 * b.close) / 4.0).collect(),
        _ => bars.iter().map(|b| b.close).collect(),
    }
}

/// JS `change(src, n = 1)`: `src[i] - src[i - n]`, NaN for the first `n` values.
/// `n = 0`: `v - v` (0, or NaN for NaN/infinite values). `n >= len`: all NaN.
pub fn change(src: &[f64], n: usize) -> Vec<f64> {
    src.iter().enumerate().map(|(i, &v)| if i >= n { v - src[i - n] } else { f64::NAN }).collect()
}

/// JS `sum(src, n)`: running sum over a window of `n`, kept with a count of valid (non-NaN)
/// values; a value only where all `n` values of the window are numbers. The sum is a running sum
/// (adds the new value, subtracts the one leaving), exactly as JS.
/// `n = 0`: every value is the running `s` after `s += v; s -= v` (0 up to rounding residue,
/// NaN once an infinite value went through). `n > len`: all NaN.
pub fn sum(src: &[f64], n: usize) -> Vec<f64> {
    let mut out = nans(src.len());
    let ni = n as i64;
    let mut s = 0.0f64;
    let mut valid: i64 = 0;
    for i in 0..src.len() {
        let ii = i as i64;
        if jsnum::is_num(src[i]) {
            s += src[i];
            valid += 1;
        }
        if ii >= ni && jsnum::is_num(at(src, ii - ni)) {
            s -= at(src, ii - ni);
            valid -= 1;
        }
        if ii >= ni - 1 && valid == ni {
            out[i] = s;
        }
    }
    out
}

/// JS `sma(src, n)`: `sum(src, n) / n`. `n = 0`: `sum / 0` (NaN or ±Infinity). `n > len`: all NaN.
pub fn sma(src: &[f64], n: usize) -> Vec<f64> {
    let nf = n as f64;
    sum(src, n).into_iter().map(|v| v / nf).collect()
}

/// JS `smoothed(src, n, alpha)` (private; the core of `ema`/`rma`): seeded with the mean of the
/// first `n` valid values, then `alpha * v + (1 - alpha) * prev`. NaN inputs are skipped (NaN out
/// at that bar) without resetting. `n = 0`: all NaN (the seed count never equals 0). `n` more
/// than the number of valid values: all NaN.
pub fn smoothed(src: &[f64], n: usize, alpha: f64) -> Vec<f64> {
    let mut out = nans(src.len());
    let nf = n as f64;
    let mut prev = f64::NAN;
    let mut seed_sum = 0.0f64;
    let mut seed_count: usize = 0;
    for i in 0..src.len() {
        let v = src[i];
        if !jsnum::is_num(v) {
            continue;
        }
        if !jsnum::is_num(prev) {
            seed_sum += v;
            seed_count += 1;
            if seed_count == n {
                prev = seed_sum / nf;
                out[i] = prev;
            }
            continue;
        }
        prev = alpha * v + (1.0 - alpha) * prev;
        out[i] = prev;
    }
    out
}

/// JS `ema(src, n)`: `smoothed(src, n, 2 / (n + 1))`. `n = 0` or `n` > valid values: all NaN.
pub fn ema(src: &[f64], n: usize) -> Vec<f64> {
    smoothed(src, n, 2.0 / (n as f64 + 1.0))
}

/// JS `rma(src, n)`: `smoothed(src, n, 1 / n)`. `n = 0` or `n` > valid values: all NaN.
pub fn rma(src: &[f64], n: usize) -> Vec<f64> {
    smoothed(src, n, 1.0 / n as f64)
}

/// JS `wma(src, n)`: weights `n, n-1, ..., 1` (newest heaviest) over `n` values, NaN if any is NaN.
/// `n = 0`: all NaN (`0 / 0`). `n > len`: all NaN.
pub fn wma(src: &[f64], n: usize) -> Vec<f64> {
    let mut out = nans(src.len());
    let nf = n as f64;
    let denom = (nf * (nf + 1.0)) / 2.0;
    let start = n.saturating_sub(1);
    for i in start..src.len() {
        let mut s = 0.0f64;
        let mut ok = true;
        for j in 0..n {
            let v = at(src, i as i64 - j as i64);
            if !jsnum::is_num(v) {
                ok = false;
                break;
            }
            s += v * ((n - j) as f64);
        }
        if ok {
            out[i] = s / denom;
        }
    }
    out
}

/// JS `vwma(src, vol, n)`: `sma(src * vol, n) / sma(vol, n)`, NaN where the volume average is 0
/// or NaN (`vv[i] ? .. : NaN`). Output has `src`'s length; a `vol` shorter than `src` reads NaN
/// past its end. `n = 0` or `n > len`: all NaN.
pub fn vwma(src: &[f64], vol: &[f64], n: usize) -> Vec<f64> {
    let prod: Vec<f64> = src.iter().enumerate().map(|(i, &v)| v * at(vol, i as i64)).collect();
    let pv = sma(&prod, n);
    let vv = sma(vol, n);
    pv.iter()
        .enumerate()
        .map(|(i, &v)| {
            let d = at(&vv, i as i64);
            if truthy(d) {
                v / d
            } else {
                f64::NAN
            }
        })
        .collect()
}

/// JS `hma(src, n)`: `wma(2 * wma(src, max(1, floor(n/2))) - wma(src, n), max(1, floor(sqrt(n))))`.
/// `n = 0`: all NaN (the full `wma` is all NaN). `n > len`: all NaN.
pub fn hma(src: &[f64], n: usize) -> Vec<f64> {
    let half = wma(src, std::cmp::max(1, n / 2));
    let full = wma(src, n);
    let diff: Vec<f64> = half.iter().enumerate().map(|(i, &v)| 2.0 * v - full[i]).collect();
    let sq = (n as f64).sqrt().floor();
    let m = if sq < 1.0 { 1 } else { sq as usize };
    wma(&diff, m)
}

/// JS `dema(src, n)`: `2 * e1 - ema(e1, n)` with `e1 = ema(src, n)`. `n = 0`: all NaN.
pub fn dema(src: &[f64], n: usize) -> Vec<f64> {
    let e1 = ema(src, n);
    let e2 = ema(&e1, n);
    e1.iter().enumerate().map(|(i, &v)| 2.0 * v - e2[i]).collect()
}

/// JS `tema(src, n)`: `3 * (e1 - e2) + e3`. `n = 0`: all NaN.
pub fn tema(src: &[f64], n: usize) -> Vec<f64> {
    let e1 = ema(src, n);
    let e2 = ema(&e1, n);
    let e3 = ema(&e2, n);
    e1.iter().enumerate().map(|(i, &v)| 3.0 * (v - e2[i]) + e3[i]).collect()
}

/// JS `alma(src, n, offset = 0.85, sigma = 6)`: Gaussian weights `exp(-((i - m) ** 2) / (2 s s))`
/// with `m = offset * (n - 1)`, `s = n / sigma`, normalised by their sum; NaN if any value in the
/// window is NaN. Uses V8's `Math.exp` and `**` (`jsnum`). `n = 0`: all NaN (`0 / 0`).
/// `n > len`: all NaN.
pub fn alma(src: &[f64], n: usize, offset: f64, sigma: f64) -> Vec<f64> {
    let nf = n as f64;
    let m = offset * (nf - 1.0);
    let s = nf / sigma;
    let w: Vec<f64> = (0..n).map(|i| jsnum::exp(-jsnum::pow(i as f64 - m, 2.0) / (2.0 * s * s))).collect();
    let mut norm = 0.0f64;
    for &x in &w {
        norm += x;
    }
    let mut out = nans(src.len());
    let start = n.saturating_sub(1);
    for t in start..src.len() {
        let mut acc = 0.0f64;
        let mut ok = true;
        for i in 0..n {
            let v = at(src, t as i64 - (n as i64 - 1 - i as i64));
            if !jsnum::is_num(v) {
                ok = false;
                break;
            }
            acc += v * w[i];
        }
        if ok {
            out[t] = acc / norm;
        }
    }
    out
}

/// JS `linreg(src, n, offset = 0)`: least-squares line over the last `n` values, evaluated at
/// `n - 1 - offset`; NaN if any value in the window is NaN. `n = 0`: all NaN (`0 / 0`);
/// `n = 1`: all NaN (`0 / 0` slope). `n > len`: all NaN.
pub fn linreg(src: &[f64], n: usize, offset: f64) -> Vec<f64> {
    let nf = n as f64;
    let mut out = nans(src.len());
    let start = n.saturating_sub(1);
    for t in start..src.len() {
        let (mut sx, mut sy, mut sxy, mut sxx) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut ok = true;
        for i in 0..n {
            let y = at(src, t as i64 - n as i64 + 1 + i as i64);
            if !jsnum::is_num(y) {
                ok = false;
                break;
            }
            let fi = i as f64;
            sx += fi;
            sy += y;
            sxy += fi * y;
            sxx += fi * fi;
        }
        if !ok {
            continue;
        }
        let slope = (nf * sxy - sx * sy) / (nf * sxx - sx * sx);
        let intercept = (sy - slope * sx) / nf;
        out[t] = intercept + slope * (nf - 1.0 - offset);
    }
    out
}

/// JS `stdev(src, n)` (population): `sqrt(max(0, sma(v*v) - sma(v)^2))`. `n = 0`: what
/// `sma(.., 0)` gives through the formula (NaN or an infinity-derived value). `n > len`: all NaN.
pub fn stdev(src: &[f64], n: usize) -> Vec<f64> {
    let m = sma(src, n);
    let sq: Vec<f64> = src.iter().map(|&v| v * v).collect();
    let m2 = sma(&sq, n);
    m.iter().enumerate().map(|(i, &v)| jsnum::max(0.0, m2[i] - v * v).sqrt()).collect()
}

/// JS `dev(src, n)`: mean absolute deviation from `sma(src, n)` (ta.dev). NaN where the mean is
/// NaN. `n = 0`: all NaN (`0 / 0`). `n > len`: all NaN.
pub fn dev(src: &[f64], n: usize) -> Vec<f64> {
    let m = sma(src, n);
    let nf = n as f64;
    m.iter()
        .enumerate()
        .map(|(i, &mean)| {
            if !jsnum::is_num(mean) {
                return f64::NAN;
            }
            let mut s = 0.0f64;
            for j in 0..n {
                s += (at(src, i as i64 - j as i64) - mean).abs();
            }
            s / nf
        })
        .collect()
}

/// JS `highest(src, n)`: largest of the last `n` values by `>` (a NaN in the window is skipped; an
/// all-NaN window gives -Infinity). `n = 0`: every value -Infinity. `n > len`: all NaN.
pub fn highest(src: &[f64], n: usize) -> Vec<f64> {
    let mut out = nans(src.len());
    let start = n.saturating_sub(1);
    for i in start..src.len() {
        let mut h = f64::NEG_INFINITY;
        for j in 0..n {
            let v = at(src, i as i64 - j as i64);
            if v > h {
                h = v;
            }
        }
        out[i] = h;
    }
    out
}

/// JS `lowest(src, n)`: smallest of the last `n` values by `<` (NaN skipped; all-NaN window gives
/// Infinity). `n = 0`: every value Infinity. `n > len`: all NaN.
pub fn lowest(src: &[f64], n: usize) -> Vec<f64> {
    let mut out = nans(src.len());
    let start = n.saturating_sub(1);
    for i in start..src.len() {
        let mut l = f64::INFINITY;
        for j in 0..n {
            let v = at(src, i as i64 - j as i64);
            if v < l {
                l = v;
            }
        }
        out[i] = l;
    }
    out
}

/// JS `extremeBars(src, n, cmp)` (private; ta.highestbars/lowestbars): offset (0 or negative) of
/// the best value within the last `n` bars, starting from `best = src[i]` and moving to
/// `src[i - j]` when `cmp(src[i - j], best)`. The original passes `(a, b) => a > b` (highest) and
/// `(a, b) => a < b` (lowest). `n = 0` or `n = 1`: every value 0. `n > len`: all NaN.
pub fn extreme_bars(src: &[f64], n: usize, cmp: impl Fn(f64, f64) -> bool) -> Vec<f64> {
    let mut out = nans(src.len());
    let start = n.saturating_sub(1);
    for i in start..src.len() {
        let mut best = src[i];
        let mut off = 0.0f64;
        for j in 1..n {
            let v = at(src, i as i64 - j as i64);
            if cmp(v, best) {
                best = v;
                off = -(j as f64);
            }
        }
        out[i] = off;
    }
    out
}

/// JS `tr(bars)`: true range; the first bar is `high - low`.
pub fn tr(bars: &[Candle]) -> Vec<f64> {
    bars.iter()
        .enumerate()
        .map(|(i, b)| {
            if i == 0 {
                b.high - b.low
            } else {
                let pc = bars[i - 1].close;
                jsnum::max3(b.high - b.low, (b.high - pc).abs(), (b.low - pc).abs())
            }
        })
        .collect()
}

/// JS `atr(bars, n = 14)`: `rma(tr(bars), n)`. `n = 0` or `n > len`: all NaN.
pub fn atr(bars: &[Candle], n: usize) -> Vec<f64> {
    rma(&tr(bars), n)
}

/// JS `crossover(a, b)` with `b` an array: `i > 0 && a[i] > b[i] && a[i-1] <= b[i-1]`. Output
/// has `a`'s length; `b` shorter than `a` reads NaN (false) past its end.
pub fn crossover(a: &[f64], b: &[f64]) -> Vec<bool> {
    (0..a.len()).map(|i| i > 0 && a[i] > at(b, i as i64) && a[i - 1] <= at(b, i as i64 - 1)).collect()
}

/// JS `crossover(a, b)` with `b` a number (a constant level).
pub fn crossover_value(a: &[f64], b: f64) -> Vec<bool> {
    (0..a.len()).map(|i| i > 0 && a[i] > b && a[i - 1] <= b).collect()
}

/// JS `crossunder(a, b)` with `b` an array: `i > 0 && a[i] < b[i] && a[i-1] >= b[i-1]`.
pub fn crossunder(a: &[f64], b: &[f64]) -> Vec<bool> {
    (0..a.len()).map(|i| i > 0 && a[i] < at(b, i as i64) && a[i - 1] >= at(b, i as i64 - 1)).collect()
}

/// JS `crossunder(a, b)` with `b` a number (a constant level).
pub fn crossunder_value(a: &[f64], b: f64) -> Vec<bool> {
    (0..a.len()).map(|i| i > 0 && a[i] < b && a[i - 1] >= b).collect()
}

/// JS `rsiOf(src, n = 14)` (exported as `ta.rsi`): RMA of gains over RMA of losses; 100 when the
/// loss average is 0, 0 when the gain average is 0. `n = 0` or `n >= len`: all NaN.
pub fn rsi_of(src: &[f64], n: usize) -> Vec<f64> {
    let ch = change(src, 1);
    let ups: Vec<f64> = ch.iter().map(|&v| if jsnum::is_num(v) { jsnum::max(v, 0.0) } else { f64::NAN }).collect();
    let up = rma(&ups, n);
    let dns: Vec<f64> = ch.iter().map(|&v| if jsnum::is_num(v) { jsnum::max(-v, 0.0) } else { f64::NAN }).collect();
    let dn = rma(&dns, n);
    up.iter()
        .enumerate()
        .map(|(i, &u)| {
            let d = dn[i];
            if !jsnum::is_num(u) || !jsnum::is_num(d) {
                return f64::NAN;
            }
            if d == 0.0 {
                return 100.0;
            }
            if u == 0.0 {
                return 0.0;
            }
            100.0 - 100.0 / (1.0 + u / d)
        })
        .collect()
}

/// JS `stochOf(src, high, low, n)` (private): `100 * (v - lowest(low, n)) / (highest(high, n) -
/// lowest(low, n))`, NaN where the range is exactly 0. Output has `src`'s length (`high`/`low`
/// shorter read NaN). `n = 0`: highest -Infinity, lowest Infinity, so NaN. `n > len`: all NaN.
pub fn stoch_of(src: &[f64], high: &[f64], low: &[f64], n: usize) -> Vec<f64> {
    let hh = highest(high, n);
    let ll = lowest(low, n);
    src.iter()
        .enumerate()
        .map(|(i, &v)| {
            let (h, l) = (at(&hh, i as i64), at(&ll, i as i64));
            if h - l == 0.0 {
                f64::NAN
            } else {
                (100.0 * (v - l)) / (h - l)
            }
        })
        .collect()
}

/// JS `cum(src)` (private): running total, a NaN counting as 0.
pub fn cum(src: &[f64]) -> Vec<f64> {
    let mut s = 0.0f64;
    src.iter()
        .map(|&v| {
            s += if jsnum::is_num(v) { v } else { 0.0 };
            s
        })
        .collect()
}

/// JS `shiftForward(src, k)` (private): the value at bar `i` moves to `i + k`. For `k > 0` the
/// result is `k` longer than `src` (NaN in front); for `k < 0` it has `src`'s length (the first
/// `-k` values drop off, NaN at the end).
pub fn shift_forward(src: &[f64], k: i64) -> Vec<f64> {
    let extra = if k > 0 { k as usize } else { 0 };
    let mut out = nans(src.len() + extra);
    for (i, &v) in src.iter().enumerate() {
        let to = i as i64 + k;
        if to >= 0 {
            out[to as usize] = v;
        }
    }
    out
}

/// JS `whole(out, src, n)` (private): `out[i]`, or NaN unless `src[i - n + 1 ..= i]` are all
/// numbers (an index before the start counts as not a number). Output has `out`'s length.
/// `n = 0`: `out` unchanged. `n > len`: all NaN.
pub fn whole(out: &[f64], src: &[f64], n: usize) -> Vec<f64> {
    out.iter()
        .enumerate()
        .map(|(i, &v)| {
            for j in 0..n {
                if !jsnum::is_num(at(src, i as i64 - j as i64)) {
                    return f64::NAN;
                }
            }
            v
        })
        .collect()
}

/// JS `pearson(x, y)` (private; ta.correlation): Pearson correlation over `x.len()` values (`y`
/// shorter reads NaN). NaN when either side is flat (`sxx && syy` falsy: 0 or NaN). Empty `x`:
/// NaN.
pub fn pearson(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len();
    let nf = n as f64;
    let (mut sx, mut sy) = (0.0f64, 0.0f64);
    for i in 0..n {
        sx += x[i];
        sy += at(y, i as i64);
    }
    let mx = sx / nf;
    let my = sy / nf;
    let (mut sxy, mut sxx, mut syy) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..n {
        let yi = at(y, i as i64);
        sxy += (x[i] - mx) * (yi - my);
        sxx += jsnum::pow(x[i] - mx, 2.0);
        syy += jsnum::pow(yi - my, 2.0);
    }
    if truthy(sxx) && truthy(syy) {
        sxy / (sxx * syy).sqrt()
    } else {
        f64::NAN
    }
}

/// JS `avgRanks(v)` (private): rank 1..n from lowest to highest, ties sharing the average rank
/// (`less + (eq + 1) / 2`; a NaN value ranks 0.5).
pub fn avg_ranks(v: &[f64]) -> Vec<f64> {
    v.iter()
        .map(|&a| {
            let mut less = 0.0f64;
            let mut eq = 0.0f64;
            for &b in v {
                if b < a {
                    less += 1.0;
                } else if b == a {
                    eq += 1.0;
                }
            }
            less + (eq + 1.0) / 2.0
        })
        .collect()
}

/// JS `percentRank(src, n)` (private; ta.percentrank): percent of the `n` values before `i` that
/// are `<=` `src[i]`; NaN for `i < n`, a NaN `src[i]` or a NaN in the window. `n = 0`: all NaN
/// (`0 / 0`). `n >= len`: all NaN.
pub fn percent_rank(src: &[f64], n: usize) -> Vec<f64> {
    let nf = n as f64;
    src.iter()
        .enumerate()
        .map(|(i, &v)| {
            if i < n || !jsnum::is_num(v) {
                return f64::NAN;
            }
            let mut less = 0.0f64;
            for j in 1..=n {
                let w = at(src, i as i64 - j as i64);
                if !jsnum::is_num(w) {
                    return f64::NAN;
                }
                if w <= v {
                    less += 1.0;
                }
            }
            (100.0 * less) / nf
        })
        .collect()
}

/// JS `updownStreak(src)` (private): +1, +2, ... on up closes, -1, -2, ... on down closes, 0 when
/// unchanged (or the first value). A NaN on either side counts as a down step, as in JS (the `else`).
pub fn updown_streak(src: &[f64]) -> Vec<f64> {
    let mut ud = 0.0f64;
    src.iter()
        .enumerate()
        .map(|(i, &v)| {
            if i == 0 || v == src[i - 1] {
                ud = 0.0;
            } else if v > src[i - 1] {
                ud = if ud <= 0.0 { 1.0 } else { ud + 1.0 };
            } else {
                ud = if ud >= 0.0 { -1.0 } else { ud - 1.0 };
            }
            ud
        })
        .collect()
}

/// JS `swma(src)` (private; ta.swma): weights 1, 2, 2, 1 over the last four values, `/ 6`; NaN for
/// the first three.
pub fn swma(src: &[f64]) -> Vec<f64> {
    (0..src.len())
        .map(|i| if i >= 3 { (src[i - 3] + 2.0 * src[i - 2] + 2.0 * src[i - 1] + src[i]) / 6.0 } else { f64::NAN })
        .collect()
}

/// JS `periodKey(t, period)`: the key of the UTC period holding time `t` (seconds).
/// "day": `"<year>-<month 0..11>-<day>"`; "month": `"<year>-<month 0..11>"`; "year": `"<year>"`
/// (from `new Date(t * 1000)`: the milliseconds truncated toward zero; an invalid date, |ms| >
/// 8.64e15 or NaN, gives "NaN" for each field). Any other period: the week form
/// `"w" + floor((floor(t / 86400) + 3) / 7)` (on `t` itself, not truncated).
pub fn period_key(t: f64, period: &str) -> String {
    if period == "day" || period == "month" || period == "year" {
        let ms = t * 1000.0;
        // TimeClip: NaN for non-finite or |ms| > 8.64e15, else ToIntegerOrInfinity (truncation).
        let ymd = if ms.is_finite() && ms.abs() <= 8.64e15 {
            // Whole milliseconds (|ms| <= 8.64e15 fits i64 exactly); floor division in integers,
            // as a float division could round up to the next day near the range's ends.
            let ms = ms.trunc() as i64;
            let days = ms.div_euclid(86_400_000);
            Some(crate::series::civil_from_days(days))
        } else {
            None
        };
        let f = |x: Option<i64>| match x {
            Some(v) => v.to_string(),
            None => "NaN".to_string(),
        };
        let (y, m, d) = match ymd {
            Some((y, m, d)) => (Some(y), Some(m - 1), Some(d)),
            None => (None, None, None),
        };
        return match period {
            "day" => format!("{}-{}-{}", f(y), f(m), f(d)),
            "month" => format!("{}-{}", f(y), f(m)),
            _ => f(y),
        };
    }
    let day = (t / 86400.0).floor();
    format!("w{}", jsnum::to_string(((day + 3.0) / 7.0).floor()))
}

/// JS `sessionBreak(key, start, i)` (private): `key !== null && i - start > 1`. `key` is the
/// previous period key (`None` for JS `null`, before the first bar).
pub fn session_break(key: Option<&str>, start: usize, i: usize) -> bool {
    key.is_some() && (i as i64 - start as i64) > 1
}
