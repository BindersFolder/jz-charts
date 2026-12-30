//! Shared by the maths tests: the Rust maths against the original JavaScript running in QuickJS in
//! the same process, and against Node's answers (hashes made by tests/gen/maths-vectors.mjs).
//!
//! Include with `#[path = "support/maths_diff.rs"] mod maths_diff;`.
//!
//! Everything is compared in the bit-keeping text of `JsVal::to_canon` / tests/js/canon.mjs: two
//! results are "the same" only when every number has the same bits (NaN equals NaN), every string,
//! boolean and length is the same, and the keys come in the same order.
//!
//! Case files live in tests/vectors/maths/:
//! - `bars/<set>.json`: the bar sets (tests/gen/maths-bars.mjs), plus `btc-1d` from the reference.
//! - `cases-<group>.json`: indicator cases, see [`IndicatorCases`].
//! - `strategies-<group>.json`: backtest / quant cases, see [`StrategyCase`].
//! - `expected-<group>.json`: Node's hash per case (tests/gen/maths-vectors.mjs writes it).
#![allow(dead_code)]

use qt_engine::js::{JsArg, JsHost, DEFAULT_DEADLINE};
use qt_engine::maths::engine::{Maths, Mode};
use qt_engine::maths::value::{canon_diff, CanonDiff};
use qt_engine::series::Candle;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}
pub fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE").map(PathBuf::from).unwrap_or_else(|_| root().join("reference")).canonicalize().unwrap()
}
pub fn vectors() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/maths")
}

/// The ids the two reference custom indicators get (`custom:<file>`), loaded by [`Ctx::new`].
pub const CUSTOM_IDS: [&str; 2] = ["custom:ema-ribbon-squeeze", "custom:trend-signals"];

/// Every bar set name, `btc-1d` first.
pub fn bar_set_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(vectors().join("bars"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".json")).map(String::from))
        .collect();
    names.sort();
    names.insert(0, "btc-1d".into());
    names
}

/// A bar set's JSON text, exactly as the file has it.
pub fn bar_set_json(name: &str) -> String {
    let path = if name == "btc-1d" { reference().join("test/fixtures/btc-1d.json") } else { vectors().join("bars").join(format!("{name}.json")) };
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A bar set as the engine holds bars (a JSON `null` is NaN).
pub fn bar_set(name: &str) -> Vec<Candle> {
    serde_json::from_str(&bar_set_json(name)).unwrap_or_else(|e| panic!("bar set {name}: {e}"))
}

/// A set with a missing time or price somewhere: the Rust maths must hand it to QuickJS.
pub fn has_null_price(bars: &[Candle]) -> bool {
    bars.iter().any(|b| b.time.is_nan() || b.open.is_nan() || b.high.is_nan() || b.low.is_nan() || b.close.is_nan())
}

pub fn sha(text: &str) -> String {
    let d = Sha256::digest(text.as_bytes());
    d.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// The source of `canon` (tests/js/canon.mjs) as a plain function declaration.
fn canon_src() -> String {
    std::fs::read_to_string(root().join("tests/js/canon.mjs")).unwrap().replace("export function canon", "function canon")
}

/// A QuickJS host with the reference libs and both reference custom indicators, and the Rust
/// maths on top of it.
pub struct Ctx {
    pub js: JsHost,
    pub maths: Maths,
    canon: String,
}

/// What one side answered: the canon text of the result, or the message of what it threw.
pub type Answer = Result<String, String>;

impl Ctx {
    pub async fn new() -> Ctx {
        let lib = reference().join("public/lib");
        let js = tokio::task::spawn_blocking(move || JsHost::start(&lib)).await.unwrap().expect("the JS host starts");
        for id in CUSTOM_IDS {
            let file = reference().join("custom").join(format!("{}.js", id.strip_prefix("custom:").unwrap()));
            js.load_custom(file, id.to_string(), "1".into()).await.unwrap_or_else(|e| panic!("{id}: {}", e.message));
        }
        let maths = Maths::with_mode(js.clone(), Mode::Rust);
        Ctx { js, maths, canon: canon_src() }
    }

    /// Runs `body` (JS statements ending in `return <value>`) in QuickJS with `lib` and `args`
    /// (`a[0]`, `a[1]`, ... as strings) in scope; the canon text of what it returns. Parsed bar
    /// sets are kept in `globalThis.__bars[name]` (see [`Ctx::js_bars`]).
    pub async fn js_canon(&self, body: &str, args: Vec<String>) -> Answer {
        let src = format!("(lib, ...a) => {{ {} const __r = (() => {{ {} }})(); return canon(__r); }}", self.canon, body);
        self.js.snippet(&src, args.into_iter().map(JsArg::Str).collect(), DEFAULT_DEADLINE * 4).await.map_err(|e| e.message)
    }

    /// Parses a bar set inside QuickJS once, as `globalThis.__bars[name]`.
    pub async fn js_bars(&self, name: &str) {
        let src = "(lib, name, json) => { (globalThis.__bars ??= {})[name] ??= JSON.parse(json); return 'null'; }";
        self.js.snippet(src, vec![JsArg::Str(name.into()), JsArg::Str(bar_set_json(name))], DEFAULT_DEADLINE).await.unwrap();
    }

    /// `compute(id, bars, params)` in QuickJS.
    pub async fn js_compute(&self, id: &str, set: &str, params: &Value) -> Answer {
        self.js_bars(set).await;
        self.js_canon(
            "return lib.indicators.compute(a[0], globalThis.__bars[a[1]], JSON.parse(a[2]));",
            vec![id.into(), set.into(), qt_engine::jsjson::stringify(params)],
        )
        .await
    }

    /// `backtest(bars, strategy, { subBars })` in QuickJS.
    pub async fn js_backtest(&self, set: &str, strategy: &Value, sub: Option<&str>) -> Answer {
        self.js_bars(set).await;
        if let Some(s) = sub {
            self.js_bars(s).await;
        }
        self.js_canon(
            "return lib.backtest.backtest(globalThis.__bars[a[0]], JSON.parse(a[1]), { subBars: a[2] ? globalThis.__bars[a[2]] : null });",
            vec![set.into(), qt_engine::jsjson::stringify(strategy), sub.unwrap_or("").into()],
        )
        .await
    }

    /// `quantChecks(bars, strategy, { subBars })` in QuickJS.
    pub async fn js_quant(&self, set: &str, strategy: &Value, sub: Option<&str>) -> Answer {
        self.js_bars(set).await;
        if let Some(s) = sub {
            self.js_bars(s).await;
        }
        self.js_canon(
            "return lib.quant.quantChecks(globalThis.__bars[a[0]], JSON.parse(a[1]), { subBars: a[2] ? globalThis.__bars[a[2]] : null });",
            vec![set.into(), qt_engine::jsjson::stringify(strategy), sub.unwrap_or("").into()],
        )
        .await
    }
}

/// How one case came out.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Rust and QuickJS agree in every bit (or threw the same message).
    Exact,
    /// Numbers differ, all within the allowed relative difference (a case marked tolerant).
    Close(f64),
    /// The Rust maths handed the call to QuickJS (the reason).
    Fallback(String),
    /// They disagree.
    Differ(String),
}

/// Compares a Rust answer (`None` = the Rust maths fell back) with QuickJS's.
pub fn judge(rust: Result<Option<String>, String>, js: &Answer, tolerance: Option<f64>, why_fallback: impl FnOnce() -> String) -> Outcome {
    match (rust, js) {
        (Ok(None), _) => Outcome::Fallback(why_fallback()),
        (Err(a), Err(b)) if a == *b => Outcome::Exact,
        (Err(a), Err(b)) => Outcome::Differ(format!("Rust throws `{a}`, QuickJS throws `{b}`")),
        (Err(a), Ok(_)) => Outcome::Differ(format!("Rust throws `{a}`, QuickJS returns a result")),
        (Ok(Some(_)), Err(b)) => Outcome::Differ(format!("Rust returns a result, QuickJS throws `{b}`")),
        (Ok(Some(a)), Ok(b)) => {
            if a == *b {
                return Outcome::Exact;
            }
            let d: CanonDiff = canon_diff(&a, b);
            if let Some(s) = d.structure {
                return Outcome::Differ(format!("shape differs {s}"));
            }
            match tolerance {
                Some(t) if d.max_rel <= t => Outcome::Close(d.max_rel),
                _ => {
                    let (at, x, y) = d.first.unwrap_or((0, f64::NAN, f64::NAN));
                    let from = a[..at].rfind('"').map(|q| a[..q].rfind('"').unwrap_or(0)).unwrap_or(0);
                    Outcome::Differ(format!(
                        "{} of {} numbers differ, largest relative difference {:e}; first near `{}`: Rust {:e}, QuickJS {:e}",
                        d.differing,
                        d.numbers,
                        d.max_rel,
                        &a[from..at.min(from + 40).max(from)],
                        x,
                        y
                    ))
                }
            }
        }
    }
}

/// `cases-<group>.json`:
///
/// ```json
/// {
///   "tolerant_vs_quickjs": ["hv"],
///   "cases":    { "sma": [ {}, { "length": 1 }, { "length": 200, "source": "hl2" } ] },
///   "fallback": { "sma": [ { "length": 0 }, { "length": "14" } ] }
/// }
/// ```
///
/// - `cases`: settings the Rust maths must answer itself, on every bar set without a missing
///   price. Give each indicator its defaults (`{}`) and several others.
/// - `fallback`: settings the Rust maths is expected to hand to QuickJS (the test checks that it
///   does, and that the engine's answer is then QuickJS's).
/// - `tolerant_vs_quickjs`: ids whose maths goes through `Math.log`, `log10`, `exp`, `acos` or
///   `**`. QuickJS takes those from the C library, V8 has its own, so against QuickJS these may
///   differ in the last bits (allowed: relative 1e-12). Against Node they must still be exact.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct IndicatorCases {
    #[serde(default)]
    pub tolerant_vs_quickjs: Vec<String>,
    #[serde(default)]
    pub cases: BTreeMap<String, Vec<Value>>,
    #[serde(default)]
    pub fallback: BTreeMap<String, Vec<Value>>,
}

pub fn load_indicator_cases(group: &str) -> IndicatorCases {
    let path = vectors().join(format!("cases-{group}.json"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The key of a case in `expected-<group>.json`.
pub fn case_key(id: &str, params: &Value, set: &str) -> String {
    format!("{id}|{}|{set}", qt_engine::jsjson::stringify(params))
}

/// Node's hashes for a group (`None` until tests/gen/maths-vectors.mjs has been run for it).
pub fn load_expected(group: &str) -> Option<BTreeMap<String, String>> {
    let text = std::fs::read_to_string(vectors().join(format!("expected-{group}.json"))).ok()?;
    serde_json::from_str(&text).ok()
}

/// The tally of a run, printed at the end and asserted on.
#[derive(Debug, Default)]
pub struct Report {
    pub exact: usize,
    /// Tolerant cases that differed within the allowance: id -> (cases, largest relative difference).
    pub close: BTreeMap<String, (usize, f64)>,
    /// Cases that fell back: key -> reason.
    pub fallbacks: BTreeMap<String, String>,
    /// Cases that disagree with QuickJS: key -> how.
    pub differ: BTreeMap<String, String>,
    /// Natively answered cases whose hash matches Node's / doesn't / has no Node hash yet.
    pub node_same: usize,
    pub node_differ: Vec<String>,
    pub node_missing: usize,
}

impl Report {
    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} exact vs QuickJS, {} within tolerance, {} fell back, {} DIFFER | vs Node: {} same, {} DIFFER, {} without a Node hash",
            self.exact,
            self.close.values().map(|c| c.0).sum::<usize>(),
            self.fallbacks.len(),
            self.differ.len(),
            self.node_same,
            self.node_differ.len(),
            self.node_missing
        );
        for (id, (n, rel)) in &self.close {
            s.push_str(&format!("\n  within tolerance vs QuickJS: {id}: {n} cases, largest relative difference {rel:e}"));
        }
        for (k, v) in self.differ.iter().take(25) {
            s.push_str(&format!("\n  DIFFERS vs QuickJS: {k}: {v}"));
        }
        for k in self.node_differ.iter().take(25) {
            s.push_str(&format!("\n  DIFFERS vs Node: {k}"));
        }
        s
    }
}

/// Runs every case of `cases-<group>.json` on every bar set: Rust against QuickJS, bit for bit
/// (the listed tolerant ids within 1e-12), and against Node's hashes when they exist. `only`
/// (or the environment's `QT_ONLY=sma,ema`) narrows to some ids while a port is being written.
/// Returns the report; the caller asserts.
pub async fn run_indicator_cases(ctx: &Ctx, group: &str, only: Option<&[&str]>) -> Report {
    let cases = load_indicator_cases(group);
    let expected = load_expected(group);
    let sets = bar_set_names();
    let mut report = Report::default();
    // QT_ONLY=sma,ema narrows a run from the command line.
    let env_only: Option<Vec<String>> = std::env::var("QT_ONLY").ok().map(|v| v.split(',').map(|s| s.trim().to_string()).collect());
    let env_refs: Option<Vec<&str>> = env_only.as_ref().map(|v| v.iter().map(String::as_str).collect());
    let only = only.or(env_refs.as_deref());
    for (id, list) in &cases.cases {
        if only.is_some_and(|o| !o.contains(&id.as_str())) {
            continue;
        }
        let tolerance = cases.tolerant_vs_quickjs.contains(id).then_some(1e-12);
        for params in list {
            for set in &sets {
                let bars = bar_set(set);
                let key = case_key(id, params, set);
                let js = ctx.js_compute(id, set, params).await;
                let rust = ctx.maths.compute_canon(id, &bars, Some(params.clone())).await.map_err(|e| e.message);
                let native_text = rust.as_ref().ok().cloned().flatten();
                let threw = rust.as_ref().err().cloned();
                match judge(rust, &js, tolerance, || ctx.maths.counters().last_fallback()) {
                    Outcome::Exact => report.exact += 1,
                    Outcome::Close(rel) => {
                        let e = report.close.entry(id.clone()).or_insert((0, 0.0));
                        e.0 += 1;
                        e.1 = e.1.max(rel);
                    }
                    Outcome::Fallback(why) => {
                        // A missing price is the one fallback a listed case may take.
                        if has_null_price(&bars) {
                            report.exact += 1;
                        } else {
                            report.fallbacks.insert(key.clone(), why);
                        }
                        continue;
                    }
                    Outcome::Differ(how) => {
                        report.differ.insert(key.clone(), how);
                    }
                }
                // Against Node: what the Rust maths itself answered.
                let mine = native_text.map(|t| sha(&t)).or_else(|| threw.map(|m| sha(&format!("throws:{m}"))));
                match (expected.as_ref().and_then(|e| e.get(&key)), mine) {
                    (Some(want), Some(got)) if *want == got => report.node_same += 1,
                    (Some(_), Some(_)) => report.node_differ.push(key),
                    _ => report.node_missing += 1,
                }
            }
        }
    }
    // The settings that must fall back: they do, and the engine's JSON answer is QuickJS's.
    for (id, list) in &cases.fallback {
        if only.is_some_and(|o| !o.contains(&id.as_str())) {
            continue;
        }
        for params in list {
            let set = "short-30";
            let bars = bar_set(set);
            let key = case_key(id, params, set);
            match ctx.maths.compute_canon(id, &bars, Some(params.clone())).await {
                Ok(None) => {}
                other => {
                    report.differ.insert(key.clone(), format!("expected a fallback to QuickJS, got {:?}", other.map(|o| o.map(|t| t.len()))));
                    continue;
                }
            }
            let pj = qt_engine::jsjson::stringify(params);
            let mine = ctx.maths.compute(id, &bars, Some(pj.clone())).await.map_err(|e| e.message);
            let theirs = ctx.js.compute(id, qt_engine::series::candles_json(&bars), Some(pj)).await.map_err(|e| e.message);
            if mine == theirs {
                report.exact += 1;
            } else {
                report.differ.insert(key, "the engine's answer after falling back isn't QuickJS's".into());
            }
        }
    }
    report
}

/// One entry of `strategies-<group>.json`:
///
/// ```json
/// { "name": "ema cross, 2% stop", "strategy": { ... }, "bars": ["btc-1d", "walk-1500"],
///   "sub": null, "fallback": false, "tolerant_vs_quickjs": false }
/// ```
///
/// `bars`: the sets to run on (empty or absent = a default handful). `sub`: the set passed as
/// `subBars` (bar magnifier), e.g. bars `hourly-4h-500` with sub `hourly-2000`. `fallback`: the
/// Rust maths is expected to hand this one to QuickJS. `tolerant_vs_quickjs`: as for indicators.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct StrategyCase {
    pub name: String,
    pub strategy: Value,
    #[serde(default)]
    pub bars: Vec<String>,
    #[serde(default)]
    pub sub: Option<String>,
    #[serde(default)]
    pub fallback: bool,
    #[serde(default)]
    pub tolerant_vs_quickjs: bool,
}

pub const DEFAULT_STRATEGY_SETS: [&str; 4] = ["btc-1d", "walk-1500", "stocks-800", "short-30"];

pub fn load_strategy_cases(group: &str) -> Vec<StrategyCase> {
    let path = vectors().join(format!("strategies-{group}.json"));
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Which function a strategy case file is run through.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Backtest,
    Quant,
}

/// Runs every case of `strategies-<group>.json`: Rust against QuickJS and against Node's hashes.
pub async fn run_strategy_cases(ctx: &Ctx, group: &str, kind: Kind) -> Report {
    let cases = load_strategy_cases(group);
    let expected = load_expected(group);
    let mut report = Report::default();
    for case in &cases {
        let sets: Vec<String> = if case.bars.is_empty() { DEFAULT_STRATEGY_SETS.iter().map(|s| s.to_string()).collect() } else { case.bars.clone() };
        for set in &sets {
            let bars = bar_set(set);
            let sub = case.sub.as_deref().map(bar_set);
            let key = format!("{}|{set}", case.name);
            let (js, rust) = match kind {
                Kind::Backtest => (
                    ctx.js_backtest(set, &case.strategy, case.sub.as_deref()).await,
                    ctx.maths.backtest_canon(&bars, &case.strategy, sub.as_deref()).await.map_err(|e| e.message),
                ),
                Kind::Quant => (
                    ctx.js_quant(set, &case.strategy, case.sub.as_deref()).await,
                    ctx.maths.quant_canon(&bars, &case.strategy, sub.as_deref()).await.map_err(|e| e.message),
                ),
            };
            let native_text = rust.as_ref().ok().cloned().flatten();
            let threw = rust.as_ref().err().cloned();
            match judge(rust, &js, case.tolerant_vs_quickjs.then_some(1e-12), || ctx.maths.counters().last_fallback()) {
                Outcome::Exact => report.exact += 1,
                Outcome::Close(rel) => {
                    let e = report.close.entry(case.name.clone()).or_insert((0, 0.0));
                    e.0 += 1;
                    e.1 = e.1.max(rel);
                }
                Outcome::Fallback(why) => {
                    if case.fallback || has_null_price(&bars) || sub.as_deref().is_some_and(has_null_price) {
                        report.exact += 1;
                    } else {
                        report.fallbacks.insert(key.clone(), why);
                    }
                    continue;
                }
                Outcome::Differ(how) => {
                    report.differ.insert(key.clone(), how);
                }
            }
            if case.fallback {
                report.differ.insert(key.clone(), "expected a fallback to QuickJS, but the Rust maths answered".into());
            }
            let mine = native_text.map(|t| sha(&t)).or_else(|| threw.map(|m| sha(&format!("throws:{m}"))));
            match (expected.as_ref().and_then(|e| e.get(&key)), mine) {
                (Some(want), Some(got)) if *want == got => report.node_same += 1,
                (Some(_), Some(_)) => report.node_differ.push(key),
                _ => report.node_missing += 1,
            }
        }
    }
    report
}
