//! The quant checks (`maths::quant`, a port of reference/public/lib/quant.js) against the original.
//!
//! - `pure_functions_match_node_and_quickjs`: every function of quant.js on its own (`normCdf`,
//!   `normInv`, `moments`, `sharpe`, `psr`, `expectedMaxSharpe`, `pbo`, `monteCarlo`, and the
//!   private `rng`, `perBar`, `periodsPerYear`, `tunables`, `withParams` cut out of quant.js's
//!   text), over the inputs [`RUNNER`] builds. Against Node: bit for bit, from
//!   tests/vectors/maths/quant-pure.json. Against QuickJS (same process): bit for bit, except the
//!   functions that go through `Math.exp`/`Math.log`/`**` (QuickJS takes those from the C library),
//!   which may differ by a relative 1e-12 ([`TOLERANT`]).
//! - `quant_checks_match_node_and_quickjs`: `quantChecks()` end to end over
//!   tests/vectors/maths/strategies-quant.json (Node's hashes: `node tests/gen/maths-vectors.mjs quant`).
//!
//! quant-pure.json is Node's answer to [`RUNNER`]. To (re)make it, from the checkout root:
//!
//! ```sh
//! node --input-type=module -e "$(sed -n 's|^//N ||p' crates/qt-engine/tests/maths_quant.rs)"
//! ```
//!
//! which runs this script (the `//N ` lines):
//!
//N import fs from "node:fs";
//N import path from "node:path";
//N import { pathToFileURL } from "node:url";
//N const REF = process.env.QT_REFERENCE || path.resolve("reference");
//N const imp = (f) => import(pathToFileURL(f).href);
//N const { canon } = await imp(path.resolve("tests/js/canon.mjs"));
//N const ind = await imp(path.join(REF, "public/lib/indicators.js"));
//N const qn = await imp(path.join(REF, "public/lib/quant.js"));
//N for (const f of ["ema-ribbon-squeeze", "trend-signals"]) {
//N   const mod = await imp(path.join(REF, "custom", f + ".js"));
//N   ind.registerIndicator({ ...mod.default, id: "custom:" + f });
//N }
//N const src = fs.readFileSync(path.join(REF, "public/lib/quant.js"), "utf8");
//N const cut = (from, to) => {
//N   const i = src.indexOf(from), j = src.indexOf(to, i);
//N   if (i < 0 || j < 0) throw new Error("quant.js has no " + from);
//N   return src.slice(i, j);
//N };
//N const body = cut("function rng(", "export function monteCarlo") + cut("const perBar", "// Up to two") + cut("function tunables(", "export function quantChecks");
//N const inner = new Function("BY_ID", "defaults", body + "\nreturn { rng, perBar, periodsPerYear, tunables, withParams };")(ind.BY_ID, ind.defaults);
//N const rs = fs.readFileSync("crates/qt-engine/tests/maths_quant.rs", "utf8");
//N const start = "\nconst RUNNER: &str = r##\"", end = "}\"##; // end of RUNNER";
//N const runner = rs.slice(rs.indexOf(start) + start.length, rs.indexOf(end) + 1);
//N const cases = (0, eval)("(" + runner + ")")({ ...qn, ...inner }, canon);
//N fs.writeFileSync("crates/qt-engine/tests/vectors/maths/quant-pure.json", "[\n" + cases.map((c) => JSON.stringify(c)).join(",\n") + "\n]\n");
//N console.error(`quant-pure.json: ${cases.length} cases`);

#[path = "support/maths_diff.rs"]
mod maths_diff;

use maths_diff::{bar_set, judge, load_expected, load_strategy_cases, root, run_strategy_cases, sha, Ctx, Kind, Outcome};
use qt_engine::js::{JsArg, DEFAULT_DEADLINE};
use qt_engine::maths::backtest::{Backtest, EquityPoint, Trade};
use qt_engine::maths::quant;
use qt_engine::maths::value::canon_diff;
use qt_engine::maths::{Candle, Customs, JsVal, MathsError};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

/// The cases, as a JS function `(q, canon) => [{ fn, args, out, fb? }]`: `q` holds the functions
/// of quant.js, `args` are the arguments with every number written `"#<16 hex digits of its bits>"`,
/// `out` is `canon(q[fn](...args))` (or `"throws:<message>"`), `fb: true` marks input the Rust
/// port is expected to hand to QuickJS. The inputs come from a 32-bit LCG (no `Math.*` but `imul`),
/// so QuickJS and Node build the same ones.
const RUNNER: &str = r##"(q, canon) => {
  const dv = new DataView(new ArrayBuffer(8));
  const h8 = (n) => n.toString(16).padStart(8, "0");
  const hex = (x) => { dv.setFloat64(0, x); return "#" + h8(dv.getUint32(0)) + h8(dv.getUint32(4)); };
  const enc = (v) => typeof v === "number" ? hex(v)
    : Array.isArray(v) ? v.map(enc)
    : v && typeof v === "object" ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, enc(x)]))
    : v;
  // the next double up (d = 1) or down (d = -1) from a positive x
  const step = (x, d) => {
    dv.setFloat64(0, x);
    let hi = dv.getUint32(0), lo = dv.getUint32(4) + d;
    if (lo > 0xffffffff) { lo = 0; hi += 1; } else if (lo < 0) { lo = 0xffffffff; hi -= 1; }
    dv.setUint32(0, hi); dv.setUint32(4, lo);
    return dv.getFloat64(0);
  };
  let s = 2463534242;
  const u = () => { s = (Math.imul(s, 1664525) + 1013904223) >>> 0; return s / 4294967296; };
  const g = () => u() + u() + u() + u() - 2;
  const series = (n, scale, drift = 0) => Array.from({ length: n }, () => g() * scale + drift);
  const cases = [];
  const add = (fn, args, fb = false) => {
    let out;
    try {
      const r = fn === "rng" ? (() => { const r = q.rng(args[0]); return Array.from({ length: args[1] }, () => r()); })()
        : fn === "const" ? Math[args[0]]
        : q[fn](...args);
      out = canon(r);
    } catch (e) {
      out = "throws:" + e.message;
    }
    cases.push({ fn, args: enc(args), out, ...(fb ? { fb: true } : {}) });
  };

  add("const", ["SQRT2"]);
  add("const", ["E"]);

  // normCdf
  const xs = [0, -0, 5e-324, -5e-324, 1e-300, -1e-300, 1e-8, -1e-8, 0.1, -0.1, 0.5, -0.5, 1, -1, 1.5, -1.5,
    1.96, -1.96, 2.5, -2.5, 3, -3, 5, -5, 8, -8, 10, -10, 20, -20, 26, -26, 27, -27, 37.5, -37.5, 38.6, -38.6,
    40, -40, 1e10, -1e10, 1e200, -1e200, 1.7976931348623157e308, Infinity, -Infinity, NaN];
  for (let i = 0; i < 300; i++) xs.push(g() * 2);
  for (let i = 0; i < 100; i++) xs.push(g() * 12);
  for (const x of xs) add("normCdf", [x]);

  // normInv
  const lo = 0.02425, hi = 1 - lo;
  const ps = [0, -0, -1, 1, 2, NaN, Infinity, -Infinity, 5e-324, 1e-300, 1e-100, 1e-20, 1e-10, 1e-5, 0.001, 0.01, 0.02,
    lo, step(lo, -1), step(lo, 1), step(lo, -2), step(lo, 2), hi, step(hi, -1), step(hi, 1), 0.97575, step(0.97575, 1),
    0.5, step(0.5, 1), step(0.5, -1), 0.25, 0.75, 0.9, 0.99, 0.999, 0.9999999, 1 - 1e-10, step(1, -1), step(1, -2),
    1 - 1 / 3, 1 - 1 / 25, 1 - 1 / (25 * Math.E), 1 - 1 / 1e6];
  for (let i = 0; i < 300; i++) ps.push(u());
  for (let i = 0; i < 100; i++) ps.push(u() * 0.05);
  for (let i = 0; i < 100; i++) ps.push(1 - u() * 0.05);
  for (const p of ps) add("normInv", [p]);

  // moments, sharpe, psr
  const arrs = [[], [1], [-0], [5, 5, 5], [0, 0, 0, 0], [1, 2], [1, 2, 3, 4, 5], [1e-300, 2e-300, 3e-300],
    [1e-160, -2e-160, 3e-160, 5e-161], [1e200, -1e200, 3e200], [1e150, 2e150, -1e150, 5e150], [1e308, 1e308, 1e308],
    [NaN, 1, 2], [Infinity, 1, 2], [1, -Infinity], [Infinity, Infinity],
    Array.from({ length: 20 }, () => 0.1), Array.from({ length: 12 }, () => 1 / 3),
    series(3, 1), series(9, 0.01), series(10, 0.01, 0.001), series(11, 0.02, -0.003), series(50, 0.02, 0.0005),
    series(500, 0.01, 0.0002), series(1000, 1e-6, 1e-7), series(200, 1e6, 1e7), series(100, 1e-12),
    series(300, 0.1).map((x) => x * x * x * 100), series(250, 0.05).map((x) => -x * x * 10 + 0.01),
    series(40, 0.01).map((x, i) => (i % 10 === 0 ? x * 30 : x))];
  for (const a of arrs) add("moments", [a]);
  for (const a of arrs) add("sharpe", [a]);
  for (const a of arrs) add("psr", [a]);
  for (const a of arrs) if (a.length <= 300) for (const b of [0, 0.05, -0.1, 0.3, 2, NaN]) add("psr", [a, b]);

  // expectedMaxSharpe
  for (const n of [0, 1, 1.5, 2, 3, 4, 5, 9, 10, 25, 27, 100, 1e6, 1e16, Infinity, NaN, -1])
    for (const v of [0, -0.1, NaN, 1e-12, 1e-4, 0.01, 0.5, 1, 4, 1e10, Infinity]) add("expectedMaxSharpe", [n, v]);

  // pbo
  const mat = (v, t, scale = 0.01, drift = 0.0002) => Array.from({ length: v }, (_, k) => series(t, scale, drift * (k - v / 2)));
  add("pbo", [[]]);
  add("pbo", [[series(100, 0.01)]]);
  add("pbo", [mat(2, 39)]);
  add("pbo", [mat(2, 40)]);
  add("pbo", [mat(3, 41)]);
  add("pbo", [mat(5, 200)]);
  add("pbo", [mat(9, 300)]);
  add("pbo", [mat(16, 240, 0.01, 0.00005)]);
  add("pbo", [Array.from({ length: 4 }, () => Array.from({ length: 80 }, () => 0))]);
  const row = series(120, 0.01, 0.001);
  add("pbo", [[row, row, row, row]]);
  add("pbo", [[row, row.map((x) => x * 2), row.map((x) => -x), series(120, 0.01)]]);
  add("pbo", [[series(100, 0.01), series(60, 0.01), series(30, 0.01)]]);
  add("pbo", [[series(100, 0.01), Array.from({ length: 100 }, () => 1e308), series(100, 0.01, 0.002)]]);
  add("pbo", [[Array.from({ length: 100 }, () => 1e308), series(100, 0.01)]]);
  add("pbo", [[series(100, 0.01), [...series(50, 0.01), NaN, ...series(49, 0.01)], series(100, 0.02)]]);
  const m = mat(6, 120);
  for (const b of [1, 2, 3, 4, 6, 10, 12]) add("pbo", [m, b]);

  // monteCarlo
  const p20 = series(20, 5, 0.5);
  for (const p of [[], [1, 2, 3, 4], [1, -2, 3, -4, 5], series(6, 3), p20, series(100, 2), [0, 0, 0, 0, 0], [-100, 5, 5, 5, 5],
    [-100, -100, -100, -100, -100], [1e-300, -1e-300, 0, -0, 5e-324], series(7, 40, -10)])
    add("monteCarlo", [p]);
  for (const r of [1, 10, 0, 2.5, 500, -3]) add("monteCarlo", [p20, r]);
  for (const sd of [7, 0, 1, 42, 4294967295, 4294967296, -1, 1.5, NaN, 123456789, 2 ** 53]) add("monteCarlo", [series(15, 4), 300, sd]);
  add("monteCarlo", [[NaN, 1, 2, 3, 4]], true);
  add("monteCarlo", [[Infinity, 1, 2, 3, 4]], true);
  add("monteCarlo", [[1e300, 1e300, 1e300, 1e300, -100], 50], true);

  // rng
  for (const sd of [0, 1, 7, 42, 4294967295, 4294967296, -1, 1.5, NaN, 123456789, 2 ** 53]) add("rng", [sd, 2000]);

  // perBar
  const eq = (vals) => vals.map((value, i) => ({ time: 1700000000 + i * 86400, value }));
  let w = 10000;
  const walk = Array.from({ length: 60 }, () => (w *= 1 + g() * 0.02));
  for (const vals of [[], [10000], [10000, 10100], walk, [100, 0, 50, 0, 0], [100, -50, 25], [1e-300, 1e300, 5e-324, 3]])
    add("perBar", [eq(vals)]);

  // periodsPerYear
  const bar = (time) => ({ time, open: 1, high: 1, low: 1, close: 1, volume: 0 });
  for (const times of [[], [1700000000], [1700000000, 1700086400], Array.from({ length: 30 }, (_, i) => 1700000000 + i * 86400),
    Array.from({ length: 100 }, (_, i) => 1700000000 + i * 3600), [5, 5], [1700086400, 1700000000], [0.5, 1.25, 7.75]])
    add("periodsPerYear", [times.map(bar)]);

  // tunables
  const strategies = [
    {}, { indicators: null }, { indicators: {} }, { indicators: 0 }, { indicators: true },
    { indicators: { fast: { id: "ema", params: { length: 9 } }, slow: { id: "ema", params: { length: 21 } } } },
    { indicators: { a: { id: "sma" } } },
    { indicators: { a: { id: "sma", params: { length: 1 } } } },
    { indicators: { a: { id: "macd" } } },
    { indicators: { a: { id: "rsi", params: { length: 2 } }, b: { id: "ema" } } },
    { indicators: { x: { id: "custom:ema-ribbon-squeeze" } } },
    { indicators: { x: { id: "custom:trend-signals", params: { fast: 1 } } } },
    { indicators: { 2: { id: "ema" }, a: { id: "sma" }, 1: { id: "wma" } } },
    { indicators: { a: { id: "nope" }, b: { id: "hma", params: null } } },
    { indicators: { a: { id: "ema", params: { length: 2.5 } } } },
    { indicators: { a: { id: "ema", params: { length: null } }, b: { id: "sma", params: { length: true } } } },
    { indicators: { a: { id: "ema", params: { length: 1.999 } }, b: { id: "sma", params: { length: 2 } } } },
    { indicators: { a: { id: "alligator" } } },
    { indicators: { a: { id: "ema", params: { length: 1e300 } } } },
    { indicators: { a: { id: 5 }, b: { params: {} }, c: 7, d: "ema", e: { id: "dmi" } } },
    { indicators: { a: { id: "elder" }, b: { id: "vpvr" } } },
    { indicators: { a: { id: "markov" } } },
    { indicators: { a: { id: "kst", params: { roc1: 3, roc2: 1 } } } },
    { indicators: { a: { id: "vwap" }, b: { id: "bb", params: { length: 50, mult: 3 } }, c: { id: null } } },
    { indicators: { a: { id: "ema", params: { length: 9, extra: 3 } }, b: { id: "sma", params: 5 }, c: { id: "wma", params: false } } },
    { indicators: { a: { id: "ema", params: { length: 9 } }, b: { id: "sma" }, c: null } },
  ];
  for (const st of strategies) add("tunables", [st]);
  add("tunables", [{ indicators: { a: { id: "ema", params: { length: "14" } } } }], true);
  add("tunables", [{ indicators: { a: null } }], true);
  add("tunables", [{ indicators: { a: { id: "constructor" } } }], true);
  add("tunables", [{ indicators: { a: { id: "ema", params: [5] } } }], true);
  add("tunables", [{ indicators: "abc" }], true);
  add("tunables", [{ indicators: { a: { id: ["ema"] } } }], true);

  // withParams
  const strat = { name: "x", indicators: { a: { id: "ema", params: { source: "close", length: 9 } }, b: { id: "sma" }, c: { id: "rsi", params: null },
    d: { id: "wma", params: { b: 1, 3: 2, a: 4 } } }, entryLong: [{ left: "a", op: ">", right: 1.5 }], feePct: 0.1 };
  for (const settings of [
    [], [{ key: "a", param: "length", value: 7 }], [{ key: "a", param: "zz", value: 3 }], [{ key: "b", param: "length", value: 18 }],
    [{ key: "c", param: "length", value: 12 }], [{ key: "a", param: "length", value: 5 }, { key: "a", param: "length", value: 11 }],
    [{ key: "a", param: "source", value: 2 }, { key: "b", param: "length", value: 24 }], [{ key: "d", param: "1", value: 9 }, { key: "d", param: "a", value: 8 }],
  ])
    add("withParams", [strat, settings]);
  return cases;
}"##; // end of RUNNER

/// Functions that go through `Math.exp`, `Math.log` or `**`: against QuickJS (C library maths)
/// they may differ by a relative 1e-12; against Node they must be exact.
const TOLERANT: [&str; 5] = ["normCdf", "normInv", "moments", "psr", "expectedMaxSharpe"];

fn num(v: &Value) -> f64 {
    let s = v.as_str().unwrap_or_else(|| panic!("a number argument, got {v}"));
    f64::from_bits(u64::from_str_radix(s.strip_prefix('#').expect("#hex"), 16).expect("hex bits"))
}
fn nums(v: &Value) -> Vec<f64> {
    v.as_array().expect("an array of numbers").iter().map(num).collect()
}
/// A JSON value back from the runner's encoding (numbers must be finite).
fn json(v: &Value) -> Value {
    match v {
        Value::String(s) if s.starts_with('#') => {
            let x = num(v);
            if x.fract() == 0.0 && x.abs() < 9007199254740992.0 && !(x == 0.0 && x.is_sign_negative()) {
                Value::from(x as i64)
            } else {
                Value::Number(serde_json::Number::from_f64(x).expect("a finite number in a JSON argument"))
            }
        }
        Value::Array(a) => Value::Array(a.iter().map(json).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), json(x))).collect()),
        other => other.clone(),
    }
}

/// What the Rust port answers for one case: `Ok(canon text)`, or `Err` for a fallback (its reason).
fn rust_answer(f: &str, args: &[Value], env: &dyn Customs) -> Result<String, String> {
    let arg = |i: usize| args.get(i);
    let canon = |v: JsVal| -> Result<String, String> { Ok(v.to_canon()) };
    let fb = |e: MathsError| match e {
        MathsError::Fallback(why) => Err(why),
        other => Ok(format!("throws:{other}")),
    };
    match f {
        "const" => canon(JsVal::Num(match args[0].as_str().unwrap() {
            "SQRT2" => std::f64::consts::SQRT_2,
            "E" => std::f64::consts::E,
            other => panic!("constant {other}"),
        })),
        "normCdf" => canon(JsVal::Num(quant::norm_cdf(num(&args[0])))),
        "normInv" => canon(JsVal::Num(quant::norm_inv(num(&args[0])))),
        "moments" => canon(quant::moments(&nums(&args[0])).to_val()),
        "sharpe" => canon(quant::sharpe(&nums(&args[0])).into()),
        "psr" => canon(quant::psr(&nums(&args[0]), arg(1).map(num).unwrap_or(0.0)).into()),
        "expectedMaxSharpe" => canon(JsVal::Num(quant::expected_max_sharpe(num(&args[0]), num(&args[1])))),
        "pbo" => {
            let m: Vec<Vec<f64>> = args[0].as_array().unwrap().iter().map(nums).collect();
            let blocks = arg(1).map(|b| num(b) as usize).unwrap_or(8);
            canon(quant::pbo(&m, blocks).map(|p| p.to_val()).unwrap_or(JsVal::Null))
        }
        "monteCarlo" => {
            let runs = arg(1).map(num).unwrap_or(2000.0);
            let seed = arg(2).map(num).unwrap_or(7.0);
            match quant::monte_carlo(&nums(&args[0]), runs, seed) {
                Ok(o) => canon(o.map(JsVal::Obj).unwrap_or(JsVal::Null)),
                Err(e) => fb(e),
            }
        }
        "rng" => {
            let mut r = quant::rng(num(&args[0]));
            let n = num(&args[1]) as usize;
            canon(JsVal::Nums((0..n).map(|_| r.next()).collect()))
        }
        "perBar" => {
            let eq: Vec<EquityPoint> = args[0].as_array().unwrap().iter().map(|p| EquityPoint { time: num(&p["time"]), value: num(&p["value"]) }).collect();
            canon(JsVal::Nums(quant::per_bar(&eq)))
        }
        "periodsPerYear" => {
            let bars: Vec<Candle> = serde_json::from_value(json(&args[0])).expect("bars");
            canon(JsVal::Num(quant::periods_per_year(&bars)))
        }
        "tunables" => match quant::tunables(&json(&args[0]), env) {
            Ok(t) => canon(JsVal::Arr(t.iter().map(|t| t.to_val()).collect())),
            Err(e) => fb(e),
        },
        "withParams" => {
            let settings: Vec<(String, String, f64)> = args[1]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| (s["key"].as_str().unwrap().to_string(), s["param"].as_str().unwrap().to_string(), num(&s["value"])))
                .collect();
            let refs: Vec<(&str, &str, f64)> = settings.iter().map(|(k, p, v)| (k.as_str(), p.as_str(), *v)).collect();
            match quant::with_params(&json(&args[0]), &refs) {
                Ok(v) => canon(JsVal::from_json(&v)),
                Err(e) => fb(e),
            }
        }
        other => panic!("no Rust function for {other}"),
    }
}

/// The QuickJS side: the runner over lib.quant plus the private functions cut out of quant.js.
fn quickjs_runner_src() -> String {
    let quant_js = std::fs::read_to_string(maths_diff::reference().join("public/lib/quant.js")).unwrap();
    let cut = |from: &str, to: &str| -> String {
        let i = quant_js.find(from).unwrap_or_else(|| panic!("quant.js has no {from}"));
        let j = i + quant_js[i..].find(to).unwrap_or_else(|| panic!("quant.js has no {to}"));
        quant_js[i..j].to_string()
    };
    let body = format!(
        "{}{}{}",
        cut("function rng(", "export function monteCarlo"),
        cut("const perBar", "// Up to two"),
        cut("function tunables(", "export function quantChecks")
    );
    let canon = std::fs::read_to_string(root().join("tests/js/canon.mjs")).unwrap().replace("export function canon", "function canon");
    format!(
        "(lib) => {{ {canon}\nconst BY_ID = lib.indicators.BY_ID, defaults = lib.indicators.defaults;\n{body}\n\
         const q = {{ ...lib.quant, rng, perBar, periodsPerYear, tunables, withParams }};\n\
         return JSON.stringify(({RUNNER})(q, canon)); }}"
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn pure_functions_match_node_and_quickjs() {
    let ctx = Ctx::new().await;
    let node: Vec<Value> = serde_json::from_str(include_str!("vectors/maths/quant-pure.json")).expect("quant-pure.json");
    let text = ctx.js.snippet(&quickjs_runner_src(), vec![], Duration::from_secs(600)).await.unwrap_or_else(|e| panic!("the runner in QuickJS: {}", e.message));
    let qjs: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert_eq!(node.len(), qjs.len(), "QuickJS builds as many cases as Node did: regenerate quant-pure.json?");

    let maths = ctx.maths.clone();
    let node_cases = node.clone();
    let rust: Vec<Result<String, String>> = tokio::task::spawn_blocking(move || {
        maths.with_customs(|env| node_cases.iter().map(|c| rust_answer(c["fn"].as_str().unwrap(), c["args"].as_array().unwrap(), env)).collect())
    })
    .await
    .unwrap();

    // per function: cases, same as Node, exact vs QuickJS, within tolerance (largest rel), expected fallbacks
    #[derive(Default, Debug)]
    struct Tally {
        cases: usize,
        node_same: usize,
        qjs_exact: usize,
        qjs_close: usize,
        qjs_rel: f64,
        fallbacks: usize,
    }
    let mut tally: BTreeMap<String, Tally> = BTreeMap::new();
    let mut problems: Vec<String> = vec![];
    for (i, ((n, q), r)) in node.iter().zip(&qjs).zip(&rust).enumerate() {
        let f = n["fn"].as_str().unwrap();
        let t = tally.entry(f.to_string()).or_default();
        t.cases += 1;
        let label = format!("#{i} {f}({})", qt_engine::jsjson::stringify(&n["args"]).chars().take(160).collect::<String>());
        if n["args"] != q["args"] || n["fn"] != q["fn"] {
            problems.push(format!("{label}: QuickJS built other inputs than Node"));
            continue;
        }
        let expect_fallback = n.get("fb").and_then(Value::as_bool).unwrap_or(false);
        let mine = match (r, expect_fallback) {
            (Err(_), true) => {
                t.fallbacks += 1;
                continue;
            }
            (Ok(_), true) => {
                problems.push(format!("{label}: expected a fallback, the Rust port answered"));
                continue;
            }
            (Err(why), false) => {
                problems.push(format!("{label}: unexpected fallback: {why}"));
                continue;
            }
            (Ok(text), false) => text,
        };
        let node_out = n["out"].as_str().unwrap();
        if mine == node_out {
            t.node_same += 1;
        } else {
            let d = canon_diff(mine, node_out);
            problems.push(format!("{label}: differs from Node: {:?}; Rust {} Node {}", d, &mine[..mine.len().min(200)], &node_out[..node_out.len().min(200)]));
        }
        let qjs_out = q["out"].as_str().unwrap();
        if mine == qjs_out {
            t.qjs_exact += 1;
        } else {
            let d = canon_diff(mine, qjs_out);
            if d.structure.is_none() && TOLERANT.contains(&f) && d.max_rel <= 1e-12 {
                t.qjs_close += 1;
                t.qjs_rel = t.qjs_rel.max(d.max_rel);
            } else {
                problems.push(format!("{label}: differs from QuickJS: {d:?}; Rust {} QuickJS {}", &mine[..mine.len().min(200)], &qjs_out[..qjs_out.len().min(200)]));
            }
        }
    }
    let mut report = String::new();
    for (f, t) in &tally {
        report.push_str(&format!(
            "\n  {f}: {} cases: vs Node {} same; vs QuickJS {} exact, {} within tolerance (largest relative difference {:e}); {} expected fallbacks",
            t.cases, t.node_same, t.qjs_exact, t.qjs_close, t.qjs_rel, t.fallbacks
        ));
    }
    eprintln!("pure functions:{report}");
    for p in problems.iter().take(40) {
        eprintln!("  PROBLEM {p}");
    }
    assert!(problems.is_empty(), "{} problems (first: {})", problems.len(), problems[0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn quant_checks_match_node_and_quickjs() {
    let ctx = Ctx::new().await;
    let report = run_strategy_cases(&ctx, "quant", Kind::Quant).await;
    let summary = report.summary();
    eprintln!("quantChecks: {summary}");
    for (k, why) in &report.fallbacks {
        eprintln!("  fell back: {k}: {why}");
    }
    let (_, _, panics) = ctx.maths.counters().snapshot();
    assert_eq!(panics, 0, "the Rust maths panicked");
    assert!(report.differ.is_empty(), "{summary}");
    assert!(report.node_differ.is_empty(), "{summary}");
    assert_eq!(report.node_missing, 0, "{summary}");
    // Every case that isn't marked as an expected fallback must be answered by the Rust maths.
    assert!(report.fallbacks.is_empty(), "unexpected fallbacks: {:?}", report.fallbacks);
}

/// QuickJS's `backtest(bars, strategy, { subBars })` with every number written `"#<hex bits>"` and
/// every string `"$<text>"`, so a backtest crosses to Rust with all its bits.
const JS_BACKTEST: &str = r##"(lib, set, strategy, sub) => {
  const dv = new DataView(new ArrayBuffer(8));
  const h8 = (n) => n.toString(16).padStart(8, "0");
  const enc = (v) => typeof v === "number" ? (dv.setFloat64(0, v), "#" + h8(dv.getUint32(0)) + h8(dv.getUint32(4)))
    : typeof v === "string" ? "$" + v
    : Array.isArray(v) ? v.map(enc)
    : v && typeof v === "object" ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, enc(x)]))
    : v;
  const r = lib.backtest.backtest(globalThis.__bars[set], JSON.parse(strategy), { subBars: sub ? globalThis.__bars[sub] : null });
  return JSON.stringify(enc(r));
}"##;

fn decode(v: &Value) -> JsVal {
    match v {
        Value::String(s) if s.starts_with('#') => JsVal::Num(num(v)),
        Value::String(s) => JsVal::Str(s.strip_prefix('$').expect("an encoded string").to_string()),
        Value::Array(a) => {
            let items: Vec<JsVal> = a.iter().map(decode).collect();
            if !items.is_empty() && items.iter().all(|x| matches!(x, JsVal::Num(_))) {
                JsVal::Nums(items.iter().map(|x| if let JsVal::Num(n) = x { *n } else { f64::NAN }).collect())
            } else {
                JsVal::Arr(items)
            }
        }
        Value::Object(m) => JsVal::Obj(qt_engine::maths::Obj(m.iter().map(|(k, x)| (k.clone(), decode(x))).collect())),
        other => JsVal::from_json(other),
    }
}

fn decode_backtest(text: &str) -> Backtest {
    let v: Value = serde_json::from_str(text).unwrap();
    let n = |x: &Value| num(x);
    let s = |x: &Value| x.as_str().unwrap().strip_prefix('$').unwrap().to_string();
    let trades = v["trades"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| Trade {
            side: if s(&t["side"]) == "long" { "long" } else { "short" },
            entry_time: n(&t["entryTime"]),
            exit_time: n(&t["exitTime"]),
            entry_price: n(&t["entryPrice"]),
            exit_price: n(&t["exitPrice"]),
            qty: n(&t["qty"]),
            pnl: n(&t["pnl"]),
            pnl_pct: n(&t["pnlPct"]),
            bars: n(&t["bars"]),
            entry_reason: s(&t["entryReason"]),
            exit_reason: s(&t["exitReason"]),
        })
        .collect();
    let equity = v["equity"].as_array().unwrap().iter().map(|e| EquityPoint { time: n(&e["time"]), value: n(&e["value"]) }).collect();
    let JsVal::Obj(stats) = decode(&v["stats"]) else { panic!("stats is an object") };
    Backtest { trades, equity, stats }
}

/// Stage 1 (until the Rust backtest lands): the quant port on the ORIGINAL's backtests (QuickJS's),
/// so everything quantChecks does on top of `backtest()` is checked now, against QuickJS (within
/// 1e-12: psr's `Math.exp`) and against Node's hashes. Only backtests that use no `Math.exp`/`log`/
/// `**` come out of QuickJS with Node's bits, so a Node mismatch here is reported, not failed on,
/// when QuickJS's own quantChecks also differs from Node's.
#[tokio::test(flavor = "multi_thread")]
async fn quant_port_on_quickjs_backtests() {
    let ctx = Ctx::new().await;
    let expected = load_expected("quant").expect("expected-quant.json: run node tests/gen/maths-vectors.mjs quant");
    let mut exact = 0;
    let mut close = 0;
    let mut worst = 0.0f64;
    let mut fell_back = vec![];
    let mut problems = vec![];
    let mut node_same = 0;
    let mut node_other = vec![];
    for case in load_strategy_cases("quant") {
        for set in &case.bars {
            let key = format!("{}|{set}", case.name);
            ctx.js_bars(set).await;
            if let Some(s) = &case.sub {
                ctx.js_bars(s).await;
            }
            let js = ctx.js_quant(set, &case.strategy, case.sub.as_deref()).await;
            let (maths, host) = (ctx.maths.clone(), ctx.js.clone());
            let (set_name, sub_name, strategy) = (set.clone(), case.sub.clone(), case.strategy.clone());
            let rust = tokio::task::spawn_blocking(move || {
                let bars = bar_set(&set_name);
                let sub = sub_name.as_deref().map(bar_set);
                maths.with_customs(|env| {
                    let mut bt = |_: &[Candle], s: &Value, _: Option<&[Candle]>| -> Result<Backtest, MathsError> {
                        let args = vec![
                            JsArg::Str(JS_BACKTEST.into()),
                            JsArg::Str(set_name.clone()),
                            JsArg::Str(qt_engine::jsjson::stringify(s)),
                            JsArg::Str(sub_name.clone().unwrap_or_default()),
                        ];
                        let text = host.call_blocking("snippet", args, DEFAULT_DEADLINE).map_err(|e| MathsError::Thrown(e.message))?;
                        Ok(decode_backtest(&text))
                    };
                    quant::quant_checks_using(&bars, &strategy, sub.as_deref(), env, &mut bt)
                })
            })
            .await
            .unwrap();
            let rust: Result<Option<String>, String> = match rust {
                Ok(v) => Ok(Some(v.to_canon())),
                Err(MathsError::Fallback(why)) => {
                    fell_back.push(format!("{key}: {why}"));
                    Ok(None)
                }
                Err(MathsError::Thrown(m)) => Err(m),
                Err(e) => Err(e.to_string()),
            };
            let mine = match &rust {
                Ok(Some(t)) => Some(sha(t)),
                Ok(None) => None,
                Err(m) => Some(sha(&format!("throws:{m}"))),
            };
            match judge(rust, &js, Some(1e-12), String::new) {
                Outcome::Exact => exact += 1,
                Outcome::Close(rel) => {
                    close += 1;
                    worst = worst.max(rel);
                    eprintln!("  within tolerance vs QuickJS: {key}: relative {rel:e}");
                }
                Outcome::Fallback(_) => {
                    if !case.fallback {
                        problems.push(format!("{key}: unexpected fallback"));
                    }
                    continue;
                }
                Outcome::Differ(how) => problems.push(format!("{key}: differs from QuickJS: {how}")),
            }
            // A case marked `fallback` may be one only the Rust backtest hands over (a null cost
            // field): here the backtest is QuickJS's, so the quant port answers it. The end-to-end
            // test above checks the expected fallbacks.
            let theirs = js.as_ref().map(|t| sha(t)).unwrap_or_else(|m| sha(&format!("throws:{m}")));
            match (expected.get(&key), mine) {
                (Some(want), Some(got)) if *want == got => node_same += 1,
                // QuickJS's own quantChecks isn't Node's either: the backtest underneath differs.
                (Some(want), Some(_)) if *want != theirs => node_other.push(format!("{key} (QuickJS's own answer isn't Node's either)")),
                (Some(_), Some(_)) => problems.push(format!("{key}: differs from Node, where QuickJS's own answer matches Node")),
                (None, _) => problems.push(format!("{key}: no Node hash")),
                (Some(_), None) => {}
            }
        }
    }
    eprintln!(
        "quant port on QuickJS backtests: {exact} exact vs QuickJS, {close} within tolerance (largest relative difference {worst:e}), {} fell back as expected | vs Node: {node_same} same, {} not comparable",
        fell_back.len(),
        node_other.len()
    );
    for f in &fell_back {
        eprintln!("  fell back: {f}");
    }
    for k in &node_other {
        eprintln!("  vs Node not comparable: {k}");
    }
    for p in &problems {
        eprintln!("  PROBLEM {p}");
    }
    assert!(problems.is_empty(), "{} problems", problems.len());
}
