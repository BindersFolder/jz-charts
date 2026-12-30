//! The quant checks: reference/public/lib/quant.js, statement by statement.
//!
//! Every function of the original is here (`normCdf` ... `quantChecks`); the pure ones are `pub`
//! and tested one by one against QuickJS and Node (tests/maths_quant.rs). `Math.exp`, `Math.log`
//! and `**` go through `jsnum` (V8's own), so against QuickJS these differ in the last bits; against
//! Node they are exact.

use super::backtest::{backtest, Backtest, EquityPoint};
use super::jsnum;
use super::registry;
use super::value::{js_ge, js_gt, Prim};
use super::{fallback, guard_bars, Candle, Customs, JsVal, Obj, Result, OBJECT_PROTO_KEYS};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

// ---------- maths ----------

/// `normCdf(x)`: Abramowitz & Stegun 7.1.26.
pub fn norm_cdf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + (0.3275911 * x.abs()) / std::f64::consts::SQRT_2);
    let y = 1.0
        - ((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592)
            * t
            * jsnum::exp(-(x * x) / 2.0);
    if x >= 0.0 {
        (1.0 + y) / 2.0
    } else {
        (1.0 - y) / 2.0
    }
}

/// `normInv(p)`: Acklam's rational approximation.
pub fn norm_inv(p: f64) -> f64 {
    if p <= 0.0 {
        return f64::NEG_INFINITY;
    }
    if p >= 1.0 {
        return f64::INFINITY;
    }
    let a = [-39.69683028665376, 220.9460984245205, -275.9285104469687, 138.357751867269, -30.66479806614716, 2.506628277459239];
    let b = [-54.47609879822406, 161.5858368580409, -155.6989798598866, 66.80131188771972, -13.28068155288572];
    let c = [-0.007784894002430293, -0.3223964580411365, -2.400758277161838, -2.549732539343734, 4.374664141464968, 2.938163982698783];
    let d = [0.007784695709041462, 0.3224671290700398, 2.445134137142996, 3.754408661907416];
    let lo = 0.02425;
    let hi = 1.0 - lo;
    if p < lo {
        let q = (-2.0 * jsnum::log(p)).sqrt();
        return (((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5])
            / ((((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0);
    }
    if p > hi {
        let q = (-2.0 * jsnum::log(1.0 - p)).sqrt();
        return -(((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5])
            / ((((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0);
    }
    let q = p - 0.5;
    let r = q * q;
    ((((((a[0] * r + a[1]) * r + a[2]) * r + a[3]) * r + a[4]) * r + a[5]) * q)
        / (((((b[0] * r + b[1]) * r + b[2]) * r + b[3]) * r + b[4]) * r + 1.0)
}

/// What `moments(r)` returns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moments {
    pub mean: f64,
    pub sd: f64,
    pub skew: f64,
    pub kurt: f64,
}

impl Moments {
    /// `{ mean, sd, skew, kurt }`.
    pub fn to_val(&self) -> JsVal {
        let mut o = Obj::with_capacity(4);
        o.set("mean", self.mean);
        o.set("sd", self.sd);
        o.set("skew", self.skew);
        o.set("kurt", self.kurt);
        JsVal::Obj(o)
    }
}

/// `moments(r)`.
pub fn moments(r: &[f64]) -> Moments {
    let n = r.len() as f64;
    let mut sum = 0.0;
    for &x in r {
        sum += x;
    }
    let mean = sum / n;
    let (mut m2, mut m3, mut m4) = (0.0, 0.0, 0.0);
    for &x in r {
        let d = x - mean;
        m2 += d * d;
        m3 += d * d * d;
        m4 += d * d * d * d;
    }
    m2 /= n;
    m3 /= n;
    m4 /= n;
    let sd = m2.sqrt();
    Moments {
        mean,
        sd,
        skew: if sd > 0.0 { m3 / jsnum::pow(sd, 3.0) } else { 0.0 },
        kurt: if sd > 0.0 { m4 / jsnum::pow(sd, 4.0) } else { 3.0 },
    }
}

/// `sharpe(r)`: `None` is `null`.
pub fn sharpe(r: &[f64]) -> Option<f64> {
    if r.len() < 2 {
        return None;
    }
    let m = moments(r);
    if m.sd > 0.0 {
        Some(m.mean / m.sd)
    } else {
        None
    }
}

/// `psr(r, benchmark)`: `None` is `null`.
pub fn psr(r: &[f64], benchmark: f64) -> Option<f64> {
    if r.len() < 10 {
        return None;
    }
    let Moments { mean, sd, skew, kurt } = moments(r);
    if !(sd > 0.0) {
        return None;
    }
    let sr = mean / sd;
    let denom = jsnum::max(1e-12, 1.0 - skew * sr + ((kurt - 1.0) / 4.0) * sr * sr).sqrt();
    Some(norm_cdf(((sr - benchmark) * ((r.len() as f64) - 1.0).sqrt()) / denom))
}

/// `expectedMaxSharpe(n, variance)`.
pub fn expected_max_sharpe(n: f64, variance: f64) -> f64 {
    if n < 2.0 || !(variance > 0.0) {
        return 0.0;
    }
    let g = 0.5772156649015329;
    variance.sqrt() * ((1.0 - g) * norm_inv(1.0 - 1.0 / n) + g * norm_inv(1.0 - 1.0 / (n * std::f64::consts::E)))
}

/// `r.slice(from, to)` for whole numbers `from <= to` (both clamp to the array, as JS does).
fn slice(r: &[f64], from: usize, to: usize) -> &[f64] {
    let to = to.min(r.len());
    let from = from.min(to);
    &r[from..to]
}

/// `Math.max(...xs)` then `xs.indexOf(it)`: -1 (`None`) when the maximum is NaN.
fn index_of_max(xs: &[f64]) -> Option<usize> {
    let m = jsnum::max_of(xs);
    xs.iter().position(|x| *x == m)
}

/// What `pbo(matrix)` returns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pbo {
    pub pbo: f64,
    pub splits: f64,
}

impl Pbo {
    /// `{ pbo, splits }`.
    pub fn to_val(&self) -> JsVal {
        let mut o = Obj::with_capacity(2);
        o.set("pbo", self.pbo);
        o.set("splits", self.splits);
        JsVal::Obj(o)
    }
}

/// `pbo(matrix, blocks)` (the original's default is 8 blocks). `None` is `null`. Rows may differ
/// in length (`slice` clamps, as in JS).
pub fn pbo(matrix: &[Vec<f64>], blocks: usize) -> Option<Pbo> {
    let v = matrix.len();
    let t = matrix.first().map(|r| r.len()).unwrap_or(0);
    if v < 2 || (t as f64) < (blocks as f64) * 5.0 {
        return None;
    }
    let size = ((t as f64) / (blocks as f64)).floor() as usize;
    let sliced = |r: &[f64], ids: &[usize]| -> Vec<f64> {
        let mut out = vec![];
        for &b in ids {
            out.extend_from_slice(slice(r, b * size, (b + 1) * size));
        }
        out
    };
    // `pick(0, [])`: every way to choose blocks / 2 of the blocks, in lexicographic order. An odd
    // count never has `chosen.length === blocks / 2`: no combos.
    let mut combos: Vec<Vec<usize>> = vec![];
    fn pick(start: usize, chosen: &mut Vec<usize>, blocks: usize, combos: &mut Vec<Vec<usize>>) {
        if (chosen.len() as f64) == (blocks as f64) / 2.0 {
            combos.push(chosen.clone());
            return;
        }
        for b in start..blocks {
            chosen.push(b);
            pick(b + 1, chosen, blocks, combos);
            chosen.pop();
        }
    }
    pick(0, &mut vec![], blocks, &mut combos);
    let (mut below, mut counted) = (0.0f64, 0.0f64);
    for is in &combos {
        let oos: Vec<usize> = (0..blocks).filter(|b| !is.contains(b)).collect();
        let is_s: Vec<f64> = matrix.iter().map(|r| sharpe(&sliced(r, is)).unwrap_or(f64::NEG_INFINITY)).collect();
        let best = index_of_max(&is_s);
        let oos_s: Vec<f64> = matrix.iter().map(|r| sharpe(&sliced(r, &oos)).unwrap_or(f64::NEG_INFINITY)).collect();
        // `oosS[-1]` is undefined: no `s < undefined` holds.
        let at = best.map(|i| oos_s[i]).unwrap_or(f64::NAN);
        let rank = oos_s.iter().filter(|s| **s < at).count() as f64 + 1.0;
        let w = rank / (v as f64 + 1.0);
        counted += 1.0;
        if jsnum::log(w / (1.0 - w)) <= 0.0 {
            below += 1.0;
        }
    }
    Some(Pbo { pbo: below / counted, splits: counted })
}

/// `rng(seed)`: the seeded random numbers (mulberry32).
#[derive(Debug, Clone)]
pub struct Rng {
    a: u32,
}

/// `rng(seed)`.
pub fn rng(seed: f64) -> Rng {
    Rng { a: jsnum::to_uint32(seed) }
}

impl Rng {
    /// One call of the closure `rng` returns: a number in [0, 1).
    pub fn next(&mut self) -> f64 {
        // a = (a + 0x6d2b79f5) >>> 0
        self.a = self.a.wrapping_add(0x6d2b79f5);
        let mut t = self.a;
        // t = Math.imul(t ^ (t >>> 15), t | 1)
        t = jsnum::imul(t ^ (t >> 15), t | 1);
        // t ^= t + Math.imul(t ^ (t >>> 7), t | 61): the sum of two int32 is exact in a double and
        // ToInt32 of it is the wrapping 32-bit sum.
        t ^= t.wrapping_add(jsnum::imul(t ^ (t >> 7), t | 61));
        // ((t ^ (t >>> 14)) >>> 0) / 4294967296
        ((t ^ (t >> 14)) as f64) / 4294967296.0
    }
}

/// `monteCarlo(tradePcts, runs, seed)` (the original's defaults: 2000 runs, seed 7). `Ok(None)` is
/// `null`. A NaN among the outcomes to sort falls back (the sort's comparator would see it).
pub fn monte_carlo(trade_pcts: &[f64], runs: f64, seed: f64) -> Result<Option<Obj>> {
    if trade_pcts.len() < 5 {
        return Ok(None);
    }
    let mut rand = rng(seed);
    let n = trade_pcts.len() as f64;
    let mut finals: Vec<f64> = vec![];
    let mut dds: Vec<f64> = vec![];
    let mut k = 0.0;
    while k < runs {
        let (mut eq, mut peak, mut dd) = (1.0f64, 1.0f64, 0.0f64);
        for _ in 0..trade_pcts.len() {
            let j = (rand.next() * n).floor() as usize;
            eq *= 1.0 + trade_pcts[j] / 100.0;
            peak = jsnum::max(peak, eq);
            dd = jsnum::max(dd, (peak - eq) / peak);
        }
        finals.push((eq - 1.0) * 100.0);
        dds.push(dd * 100.0);
        k += 1.0;
    }
    if finals.iter().chain(dds.iter()).any(|x| x.is_nan()) {
        return fallback("a Monte Carlo outcome is NaN (the sort's comparator would see it)");
    }
    let q = |arr: &[f64], p: f64| -> JsVal {
        let mut s = arr.to_vec();
        s.sort_by(|x, y| x.partial_cmp(y).expect("no NaN"));
        let len = s.len() as f64;
        let i = jsnum::min(len - 1.0, (p * len).floor());
        if i < 0.0 {
            JsVal::Undef // s[-1]
        } else {
            JsVal::Num(s[i as usize])
        }
    };
    let mut o = Obj::with_capacity(7);
    o.set("runs", runs);
    o.set("p5", q(&finals, 0.05));
    o.set("p50", q(&finals, 0.5));
    o.set("p95", q(&finals, 0.95));
    o.set("ddP50", q(&dds, 0.5));
    o.set("ddP95", q(&dds, 0.95));
    o.set("lossProb", (finals.iter().filter(|x| **x < 0.0).count() as f64 / runs) * 100.0);
    Ok(Some(o))
}

// ---------- the checks ----------

/// `perBar(equity)`.
pub fn per_bar(equity: &[EquityPoint]) -> Vec<f64> {
    equity.iter().skip(1).enumerate().map(|(i, e)| e.value / equity[i].value - 1.0).collect()
}

/// `periodsPerYear(bars)`.
pub fn periods_per_year(bars: &[Candle]) -> f64 {
    if bars.len() > 1 {
        (365.0 * 86400.0 * ((bars.len() as f64) - 1.0)) / (bars[bars.len() - 1].time - bars[0].time)
    } else {
        252.0
    }
}

/// One entry of `tunables(strategy)`: `{ key, param, base, label }`.
#[derive(Debug, Clone, PartialEq)]
pub struct Tunable {
    pub key: String,
    pub param: String,
    pub base: f64,
    pub label: String,
}

impl Tunable {
    pub fn to_val(&self) -> JsVal {
        let mut o = Obj::with_capacity(4);
        o.set("key", self.key.as_str());
        o.set("param", self.param.as_str());
        o.set("base", self.base);
        o.set("label", self.label.as_str());
        JsVal::Obj(o)
    }
}

/// `/ \(.*\)$/`: JavaScript's `.` matches anything but the four line terminators.
static NAME_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" \([^\n\r\u{2028}\u{2029}]*\)$").expect("a valid regex"));

/// `String(v)` for the JSON values a property lookup can be made with without a fallback.
fn key_string(v: Option<&Value>) -> Option<String> {
    match v {
        None => Some("undefined".into()),
        Some(Value::Null) => Some("null".into()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(Value::Number(n)) => n.as_f64().map(jsnum::to_string),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    }
}

/// `tunables(strategy)`: up to two whole-number settings to vary.
pub fn tunables(strategy: &Value, env: &dyn Customs) -> Result<Vec<Tunable>> {
    let mut out = vec![];
    // Object.entries(strategy.indicators || {})
    let entries: Vec<(&String, &Value)> = match strategy.get("indicators") {
        None | Some(Value::Null) | Some(Value::Bool(_)) | Some(Value::Number(_)) => vec![],
        Some(Value::String(s)) if s.is_empty() => vec![],
        Some(Value::Object(m)) => crate::jsjson::js_key_order(m),
        Some(_) => return fallback("strategy.indicators is an array or a string"),
    };
    for (key, spec) in entries {
        // const def = BY_ID[spec.id]
        let id = match spec {
            Value::Null => return fallback("an indicator spec is null (spec.id throws)"),
            Value::Object(o) => match key_string(o.get("id")) {
                Some(id) => id,
                None => return fallback("an indicator id is an object or an array"),
            },
            _ => "undefined".to_string(),
        };
        if OBJECT_PROTO_KEYS.contains(&id.as_str()) {
            return fallback(format!("indicator id {id} names an Object.prototype property"));
        }
        let Some(def) = registry::meta(&id, env) else { continue };
        let Value::Object(spec) = spec else {
            return fallback("an indicator spec that isn't an object names an indicator");
        };
        // p = { ...defaults(spec.id), ...(spec.params || {}) }
        let mut p: Map<String, Value> = registry::defaults(&id, env);
        match spec.get("params") {
            None | Some(Value::Null) | Some(Value::Bool(_)) | Some(Value::Number(_)) => {}
            Some(Value::String(s)) if s.is_empty() => {}
            Some(Value::Object(m)) => {
                for (k, v) in m {
                    p.insert(k.clone(), v.clone());
                }
            }
            Some(_) => return fallback("an indicator's params are an array or a string"),
        }
        for inp in &def.inputs {
            if inp.kind != "int" {
                continue;
            }
            // !(p[inp.key] >= 2)
            let base = match p.get(&inp.key) {
                None | Some(Value::Null) | Some(Value::Bool(_)) => continue, // undefined, 0, 1: not >= 2
                Some(Value::Number(n)) => match n.as_f64() {
                    Some(x) => x,
                    None => return fallback("a setting isn't a readable number"),
                },
                Some(_) => return fallback(format!("setting {} isn't a number (a loose JS comparison decides it)", inp.key)),
            };
            if !(base >= 2.0) {
                continue;
            }
            let Some(name) = def.name.as_deref() else {
                return fallback("an indicator has no name (def.name.replace throws)");
            };
            let Some(label) = inp.label.as_deref() else {
                return fallback("an input has no label (inp.label.toLowerCase throws)");
            };
            if !label.is_ascii() {
                return fallback("an input label isn't ASCII (toLowerCase beyond ASCII isn't ported)");
            }
            out.push(Tunable {
                key: key.clone(),
                param: inp.key.clone(),
                base,
                label: format!("{} {}", NAME_SUFFIX.replace(name, ""), label.to_ascii_lowercase()),
            });
            if out.len() == 2 {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

/// A JSON number for a setting value (whole numbers as integers, as a JSON text would give them).
fn json_num(x: f64) -> Result<Value> {
    if x.fract() == 0.0 && x.abs() < 9007199254740992.0 && !(x == 0.0 && x.is_sign_negative()) {
        return Ok(Value::from(x as i64));
    }
    match serde_json::Number::from_f64(x) {
        Some(n) => Ok(Value::Number(n)),
        None => fallback("a setting value isn't finite"),
    }
}

/// `withParams(strategy, settings)`: `settings` are `(key, param, value)`.
pub fn with_params(strategy: &Value, settings: &[(&str, &str, f64)]) -> Result<Value> {
    let mut s = strategy.clone();
    for &(key, param, value) in settings {
        let v = json_num(value)?;
        let Some(Value::Object(spec)) = s.get_mut("indicators").and_then(|i| i.get_mut(key)) else {
            return fallback("withParams on an indicator that isn't an object");
        };
        // { ...(params || {}), [param]: value }: an existing key keeps its place, a new one goes last.
        let mut params = match spec.get("params") {
            Some(Value::Object(m)) => m.clone(),
            None | Some(Value::Null) | Some(Value::Bool(_)) | Some(Value::Number(_)) => Map::new(),
            Some(Value::String(t)) if t.is_empty() => Map::new(),
            Some(_) => return fallback("withParams on params that are an array or a string"),
        };
        params.insert(param.to_string(), v);
        spec.insert("params".into(), Value::Object(params));
    }
    Ok(s)
}

/// `x ?? dflt` for a strategy's number field: present and not null must be a JSON number.
fn num_or(strategy: &Map<String, Value>, key: &str, dflt: f64) -> Result<f64> {
    match strategy.get(key) {
        None | Some(Value::Null) => Ok(dflt),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(x) => Ok(x),
            None => fallback(format!("strategy.{key} isn't a readable number")),
        },
        Some(_) => fallback(format!("strategy.{key} isn't a number")),
    }
}

/// A stats field (`undefined` when the stats don't have it).
fn stat(r: &Backtest, key: &str) -> JsVal {
    r.stats.get(key).cloned().unwrap_or(JsVal::Undef)
}

fn gate(key: &str, label: &str, value: String, pass: bool) -> JsVal {
    let mut o = Obj::with_capacity(4);
    o.set("key", key);
    o.set("label", label);
    o.set("value", value);
    o.set("pass", pass);
    JsVal::Obj(o)
}

/// One variant: `{ values, isBase, returns, sharpe, netPct, trades }`.
struct Variant {
    values: Vec<f64>,
    is_base: bool,
    returns: Vec<f64>,
    sharpe: Option<f64>,
    net_pct: JsVal,
    trades: JsVal,
}

/// `quantChecks(bars, strategy, { subBars })`: the whole object the original returns (`base`,
/// `variants`, `tunables`, `walkForward`, `pbo`, `psr`, `dsr`, `sr0`, `trials`, `costStress`,
/// `robustness`, `monteCarlo`, `gates`, `passed`), keys in the original's order.
pub fn quant_checks(bars: &[Candle], strategy: &Value, sub_bars: Option<&[Candle]>, env: &dyn Customs) -> Result<JsVal> {
    quant_checks_using(bars, strategy, sub_bars, env, &mut |b, s, sub| backtest(b, s, sub, env))
}

/// A backtest for [`quant_checks_using`]: `(bars, strategy, subBars)`.
pub type BacktestFn<'a> = dyn FnMut(&[Candle], &Value, Option<&[Candle]>) -> Result<Backtest> + 'a;

/// [`quant_checks`] with the backtest given (tests run the quant checks on the original's own
/// backtests with it, to see the quant port on its own).
pub fn quant_checks_using(bars: &[Candle], strategy: &Value, sub_bars: Option<&[Candle]>, env: &dyn Customs, backtest: &mut BacktestFn) -> Result<JsVal> {
    guard_bars(bars)?;
    if let Some(s) = sub_bars {
        guard_bars(s)?;
    }
    let Value::Object(strat) = strategy else {
        return fallback("the strategy isn't an object");
    };
    // The cost and size fields are read with `??` further down; a value of another type would be
    // coerced by JS: send those to QuickJS (checked up front: a fallback is right at any point).
    let slippage_pct = num_or(strat, "slippagePct", 0.05)?;
    let fee_pct = num_or(strat, "feePct", 0.1)?;
    let spread_pct = num_or(strat, "spreadPct", 0.0)?;
    let size_pct = num_or(strat, "positionPct", 100.0)?;

    let ppy = periods_per_year(bars);
    let ann = ppy.sqrt();
    let base = backtest(bars, strategy, sub_bars)?;
    let base_r = per_bar(&base.equity);
    let tun = tunables(strategy, env)?;
    const MULT: [f64; 5] = [0.6, 0.8, 1.0, 1.2, 1.4];
    // [...new Set(MULT.map((m) => Math.max(2, Math.round(t.base * m))))]
    let axis = |t: &Tunable| -> Vec<f64> {
        let mut out: Vec<f64> = vec![];
        for m in MULT {
            let v = jsnum::max(2.0, jsnum::round(t.base * m));
            if !out.iter().any(|x| *x == v || (x.is_nan() && v.is_nan())) {
                out.push(v);
            }
        }
        out
    };
    let axes: Vec<Vec<f64>> = tun.iter().map(axis).collect();
    let grid: Vec<Vec<f64>> = match tun.len() {
        0 => vec![vec![]],
        1 => axes[0].iter().map(|v| vec![*v]).collect(),
        _ => axes[0].iter().flat_map(|a| axes[1].iter().map(move |b| vec![*a, *b])).collect(),
    };
    let mut variants: Vec<Variant> = Vec::with_capacity(grid.len());
    for vals in &grid {
        // settings = tun.map((t, k) => ({ ...t, value: vals[k] })): vals has one value per tunable.
        let is_base = tun.iter().zip(vals).all(|(t, v)| *v == t.base);
        let other;
        let r = if is_base {
            &base
        } else {
            let settings: Vec<(&str, &str, f64)> = tun.iter().zip(vals).map(|(t, v)| (t.key.as_str(), t.param.as_str(), *v)).collect();
            other = backtest(bars, &with_params(strategy, &settings)?, sub_bars)?;
            &other
        };
        let ret = per_bar(&r.equity);
        variants.push(Variant {
            values: vals.clone(),
            is_base,
            sharpe: sharpe(&ret),
            returns: ret,
            net_pct: stat(r, "netProfitPct"),
            trades: stat(r, "totalTrades"),
        });
    }
    let matrix: Vec<&[f64]> = variants.iter().map(|v| v.returns.as_slice()).collect();
    let mut gates: Vec<JsVal> = vec![];

    // walk-forward: anchored, 5 test windows after the first 30% of history
    let mut walk_forward = JsVal::Null;
    if variants.len() > 1 && base_r.len() > 100 {
        let t_len = base_r.len();
        let start = ((t_len as f64) * 0.3).floor() as usize;
        let folds = 5usize;
        let size = (((t_len - start) as f64) / (folds as f64)).floor() as usize;
        let mut oos: Vec<f64> = vec![];
        let mut is_chosen: Vec<f64> = vec![];
        let mut rows: Vec<JsVal> = vec![];
        for k in 0..folds {
            let s = start + k * size;
            let e = if k == folds - 1 { t_len } else { s + size };
            let train_s: Vec<f64> = matrix.iter().map(|r| sharpe(slice(r, 0, s)).unwrap_or(f64::NEG_INFINITY)).collect();
            let Some(best) = index_of_max(&train_s) else {
                return fallback("walk-forward: the best training Sharpe is NaN (matrix[-1].slice throws)");
            };
            let test = slice(matrix[best], s, e);
            oos.extend_from_slice(test);
            is_chosen.push(train_s[best]);
            let mut acc = 1.0;
            for x in test {
                acc *= 1.0 + x;
            }
            let mut row = Obj::with_capacity(5);
            row.set("from", bars.get(s + 1).map(|b| JsVal::Num(b.time)).unwrap_or(JsVal::Undef));
            row.set("to", bars.get(e).map(|b| JsVal::Num(b.time)).unwrap_or(JsVal::Undef));
            row.set("chosen", JsVal::Nums(variants[best].values.clone()));
            row.set("testSharpe", sharpe(test).unwrap_or(0.0) * ann);
            row.set("testReturnPct", (acc - 1.0) * 100.0);
            rows.push(JsVal::Obj(row));
        }
        let oos_s = sharpe(&oos).unwrap_or(0.0) * ann;
        let mut chosen_sum = 0.0;
        for x in &is_chosen {
            chosen_sum += x;
        }
        let is_s = (chosen_sum / folds as f64) * ann;
        let positive = rows
            .iter()
            .filter(|r| matches!(r.as_obj().and_then(|o| o.get("testReturnPct")), Some(JsVal::Num(x)) if *x > 0.0))
            .count() as f64;
        let mut wf = Obj::with_capacity(5);
        wf.set("folds", JsVal::Arr(rows));
        wf.set("oosSharpe", oos_s);
        wf.set("isSharpe", is_s);
        wf.set("efficiency", if is_s > 0.0 { JsVal::Num(oos_s / is_s) } else { JsVal::Null });
        wf.set("positiveFolds", positive);
        walk_forward = JsVal::Obj(wf);
        gates.push(gate(
            "wf",
            "Walk-forward",
            format!("{} Sharpe on data the settings were never picked on (needs above 0)", jsnum::to_fixed(oos_s, 2)),
            oos_s > 0.0,
        ));
    }

    // overfitting
    let overfit = if variants.len() > 2 {
        let owned: Vec<Vec<f64>> = matrix.iter().map(|r| r.to_vec()).collect();
        pbo(&owned, 8)
    } else {
        None
    };
    if let Some(o) = &overfit {
        gates.push(gate(
            "pbo",
            "Overfitting (PBO)",
            format!(
                "{}% chance the best-looking settings are below average on unseen data (needs under 50%)",
                jsnum::to_fixed(o.pbo * 100.0, 1)
            ),
            o.pbo < 0.5,
        ));
    }

    // Sharpe significance
    let srs: Vec<f64> = variants.iter().filter_map(|v| v.sharpe).collect();
    let n_srs = srs.len() as f64;
    let var_sr = if srs.len() > 1 { jsnum::pow(moments(&srs).sd, 2.0) * (n_srs / (n_srs - 1.0)) } else { 0.0 };
    let sr0 = expected_max_sharpe(jsnum::max(n_srs, 1.0), var_sr);
    let prob_sharpe = psr(&base_r, 0.0);
    let deflated = psr(&base_r, sr0);
    if let Some(d) = deflated {
        gates.push(gate(
            "dsr",
            "Deflated Sharpe",
            format!(
                "{} probability the edge is real after {} version{} tried (needs above 0.95)",
                jsnum::to_fixed(d, 3),
                jsnum::to_string(n_srs),
                if srs.len() == 1 { "" } else { "s" }
            ),
            d > 0.95,
        ));
    }

    // costs
    let stress_slip = jsnum::max(slippage_pct * 3.0, 0.05);
    let mut stressed_strategy = strat.clone();
    stressed_strategy.insert("feePct".into(), json_f64(fee_pct * 2.0)?);
    stressed_strategy.insert("slippagePct".into(), json_f64(stress_slip)?);
    stressed_strategy.insert("spreadPct".into(), json_f64(spread_pct * 2.0)?);
    let stressed = backtest(bars, &Value::Object(stressed_strategy), sub_bars)?;
    let stressed_net = stat(&stressed, "netProfitPct");
    let zero = Prim::Num(0.0);
    gates.push(gate(
        "cost",
        "Cost stress",
        format!(
            "{}{}% with double fees and {}% slippage a side{} (needs above 0)",
            if js_ge(&stressed_net.to_prim(), &zero) { "+" } else { "" },
            stressed_net.to_js_string(),
            jsnum::to_string(jsnum::to_fixed_num(stress_slip, 3)),
            if spread_pct != 0.0 && !spread_pct.is_nan() { " and double the spread" } else { "" }
        ),
        js_gt(&stressed_net.to_prim(), &zero),
    ));

    // robustness: share of neighbouring settings that keep at least half the base Sharpe
    let mut robustness = JsVal::Null;
    if variants.len() > 1 {
        let b = variants.iter().find(|v| v.is_base).and_then(|v| v.sharpe).unwrap_or(0.0);
        let others: Vec<&Variant> = variants.iter().filter(|v| !v.is_base).collect();
        let ok = others.iter().filter(|v| matches!(v.sharpe, Some(s) if b > 0.0 && s >= b * 0.5)).count() as f64;
        let share = (ok / others.len() as f64) * 100.0;
        let params: Vec<JsVal> = tun
            .iter()
            .zip(&axes)
            .map(|(t, ax)| {
                let mut o = Obj::with_capacity(3);
                o.set("label", t.label.as_str());
                o.set("values", JsVal::Nums(ax.clone()));
                o.set("base", t.base);
                JsVal::Obj(o)
            })
            .collect();
        let mut o = Obj::with_capacity(2);
        o.set("share", share);
        o.set("params", JsVal::Arr(params));
        robustness = JsVal::Obj(o);
        gates.push(gate(
            "robust",
            "Nearby settings",
            format!("{}% of nearby settings keep at least half the Sharpe (needs 60%+)", jsnum::to_fixed(share, 0)),
            share >= 60.0,
        ));
    }

    // a trade's % is on the money in it; the account only moves by the share positionPct put in
    let pcts: Vec<f64> = base.trades.iter().map(|t| (t.pnl_pct * size_pct) / 100.0).collect();
    let mc = monte_carlo(&pcts, 2000.0, 7.0)?;

    let mut out = Obj::with_capacity(14);
    let mut b = Obj::with_capacity(3);
    b.set("sharpe", sharpe(&base_r).unwrap_or(0.0) * ann);
    b.set("netPct", stat(&base, "netProfitPct"));
    b.set("trades", stat(&base, "totalTrades"));
    out.set("base", JsVal::Obj(b));
    out.set(
        "variants",
        JsVal::Arr(
            variants
                .iter()
                .map(|v| {
                    let mut o = Obj::with_capacity(5);
                    o.set("values", JsVal::Nums(v.values.clone()));
                    o.set("isBase", v.is_base);
                    o.set("sharpe", v.sharpe.map(|s| s * ann));
                    o.set("netPct", v.net_pct.clone());
                    o.set("trades", v.trades.clone());
                    JsVal::Obj(o)
                })
                .collect(),
        ),
    );
    out.set(
        "tunables",
        JsVal::Arr(
            tun.iter()
                .zip(&axes)
                .map(|(t, ax)| {
                    let mut o = Obj::with_capacity(3);
                    o.set("label", t.label.as_str());
                    o.set("base", t.base);
                    o.set("values", JsVal::Nums(ax.clone()));
                    JsVal::Obj(o)
                })
                .collect(),
        ),
    );
    out.set("walkForward", walk_forward);
    out.set("pbo", overfit.map(|o| o.to_val()).unwrap_or(JsVal::Null));
    out.set("psr", prob_sharpe);
    out.set("dsr", deflated);
    out.set("sr0", sr0 * ann);
    out.set("trials", n_srs);
    out.set("costStress", stressed_net);
    out.set("robustness", robustness);
    out.set("monteCarlo", mc.map(JsVal::Obj).unwrap_or(JsVal::Null));
    let passed = gates.iter().filter(|g| matches!(g.as_obj().and_then(|o| o.get("pass")), Some(JsVal::Bool(true)))).count() as f64;
    out.set("gates", JsVal::Arr(gates));
    out.set("passed", passed);
    Ok(JsVal::Obj(out))
}

/// A JSON number for a cost field of the stressed strategy (a non-finite one can't be JSON).
fn json_f64(x: f64) -> Result<Value> {
    match serde_json::Number::from_f64(x) {
        Some(n) => Ok(Value::Number(n)),
        None => fallback("a stressed cost isn't finite"),
    }
}
