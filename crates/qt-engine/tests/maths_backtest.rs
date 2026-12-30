//! The strategy tester (maths/backtest.rs) against the original backtest.js: in QuickJS bit for
//! bit, and against Node's hashes (tests/vectors/maths/strategies-backtest.json,
//! expected-backtest.json).

#[path = "support/maths_diff.rs"]
mod maths_diff;

use maths_diff::{bar_set, run_strategy_cases, Ctx, Kind};
use qt_engine::maths::backtest::{magnifier_tf, Conditions};
use qt_engine::maths::{JsVal, MathsError};
use serde_json::{json, Value};

/// A fallback that is only there because a built-in indicator has no Rust calc yet.
fn not_ported_yet(why: &str) -> bool {
    why.starts_with("indicator ") && why.ends_with(" isn't ported")
}

#[tokio::test(flavor = "multi_thread")]
async fn backtests_match_the_original() {
    let ctx = Ctx::new().await;
    let report = run_strategy_cases(&ctx, "backtest", Kind::Backtest).await;
    println!("backtest: {}", report.summary());
    let waiting: Vec<_> = report.fallbacks.iter().filter(|(_, why)| not_ported_yet(why)).collect();
    let other: Vec<_> = report.fallbacks.iter().filter(|(_, why)| !not_ported_yet(why)).collect();
    println!("{} cases fell back only because a built-in indicator isn't ported yet", waiting.len());
    for (k, why) in &waiting {
        println!("  waiting for an indicator port: {k}: {why}");
    }
    for (k, why) in &other {
        println!("  UNEXPECTED fallback: {k}: {why}");
    }
    let (_, _, panics) = ctx.maths.counters().snapshot();
    assert!(report.differ.is_empty(), "cases differ from QuickJS");
    assert!(report.node_differ.is_empty(), "cases differ from Node");
    assert_eq!(report.node_missing, 0, "cases without a Node hash");
    assert!(other.is_empty(), "unexpected fallbacks");
    assert!(waiting.is_empty(), "every built-in indicator is ported: nothing may wait for one");
    assert_eq!(panics, 0, "the Rust maths panicked");
}

/// `conditionFn(bars, indicators)(rule)(i)` at odd indexes, Rust against QuickJS.
#[tokio::test(flavor = "multi_thread")]
async fn conditions_match_condition_fn() {
    let ctx = Ctx::new().await;
    let line = json!({ "line": { "t1": 1710000000, "p1": 50000, "t2": 1750000000, "p2": 90000, "extend": "right" } });
    let rules = json!([
        { "left": "close", "op": ">", "right": "open" },
        { "left": "close", "op": "crossesAbove", "right": "ohlc4" },
        { "left": "close", "op": "crossesBelow", "right": "hl2" },
        { "left": "close", "op": "crosses", "right": "hlc3" },
        { "left": "low", "op": "<=", "right": 40000 },
        { "left": "high", "op": ">=", "right": " 60000 " },
        { "left": "close", "op": "<", "right": line },
        { "left": "close", "op": "crossesAbove", "right": line },
        { "left": 5, "op": "<", "right": "7" },
        { "left": 5, "op": "crossesAbove", "right": 3 },
        { "left": "close", "op": "=>", "right": "open" },
        { "left": "close", "right": "open" },
        { "left": "ts.fast", "op": "crossesAbove", "right": "ts.ema50" },
        { "left": "ts.markers", "op": ">=", "right": "ts.markers" },
        { "left": "ts.markers", "op": "<", "right": 1 },
        { "left": "ts.markers", "op": "crosses", "right": "ers.markers" },
        { "left": "ers", "op": ">", "right": "ers.slow" },
        { "left": "nope", "op": ">", "right": 1 },
        { "left": "ts.nope", "op": ">", "right": 1 },
        { "left": "bad", "op": ">", "right": 1 },
        { "left": "num", "op": ">", "right": 1 },
        { "left": null, "op": ">", "right": 1 },
        { "op": ">", "right": 1 }
    ]);
    let indicators = json!({
        "ts": { "id": "custom:trend-signals" },
        "ers": { "id": "custom:ema-ribbon-squeeze", "params": { "fast": 4 } },
        "bad": { "id": "nope" },
        "num": 5,
        "undefined": { "id": "custom:ema-ribbon-squeeze" }
    });
    for set in ["btc-1d", "short-5", "one-bar", "empty"] {
        let bars = bar_set(set);
        let n = bars.len() as i64;
        let idx: Vec<i64> = vec![-2, -1, 0, 1, 2, n / 2, n - 2, n - 1, n, n + 1, n + 5];
        ctx.js_bars(set).await;
        let js = ctx
            .js_canon(
                r#"const make = lib.backtest.conditionFn(globalThis.__bars[a[0]], JSON.parse(a[1]) ?? undefined);
                const idx = JSON.parse(a[3]);
                return JSON.parse(a[2]).map((r) => {
                  let t;
                  try { t = make(r); } catch (e) { return "throws:" + e.message; }
                  return idx.map((i) => { try { return t(i); } catch (e) { return "throws:" + e.message; } });
                });"#,
                vec![set.into(), indicators.to_string(), rules.to_string(), json!(idx).to_string()],
            )
            .await
            .expect("QuickJS answers");
        let (b, ind, rs, ix) = (bars.clone(), indicators.clone(), rules.clone(), idx.clone());
        let maths = ctx.maths.clone();
        let rust = tokio::task::spawn_blocking(move || {
            maths.with_customs(|env| {
                let mut make = Conditions::new(&b, Some(&ind), env).expect("no fallback");
                let mut out = vec![];
                for r in rs.as_array().unwrap() {
                    let v = match make.rule(r) {
                        Err(MathsError::Thrown(m)) => JsVal::Str(format!("throws:{m}")),
                        Err(e) => panic!("{e:?}"),
                        Ok(t) => JsVal::Arr(
                            ix.iter()
                                .map(|&i| match t.test(i) {
                                    Ok(x) => JsVal::Bool(x),
                                    Err(MathsError::Thrown(m)) => JsVal::Str(format!("throws:{m}")),
                                    Err(e) => panic!("{e:?}"),
                                })
                                .collect(),
                        ),
                    };
                    out.push(v);
                }
                JsVal::Arr(out).to_canon()
            })
        })
        .await
        .unwrap();
        assert_eq!(rust, js, "conditionFn on {set}");
    }
    // indicators null / absent / false are {}; truthy non-objects and 0 / "" go to QuickJS.
    let bars = bar_set("short-30");
    let maths = ctx.maths.clone();
    tokio::task::spawn_blocking(move || {
        maths.with_customs(|env| {
            for ok in [None, Some(Value::Null), Some(json!(false)), Some(json!({}))] {
                let mut c = Conditions::new(&bars, ok.as_ref(), env).expect("answers");
                assert_eq!(c.rule(&json!({ "left": "close", "op": ">", "right": 0 })).unwrap().test(3), Ok(true));
                assert_eq!(
                    c.rule(&json!({ "left": "x", "op": ">", "right": 0 })).err(),
                    Some(MathsError::Thrown("Unknown operand \"x\". Define it under indicators or use a price field or number.".into()))
                );
            }
            for bad in [json!(0), json!(""), json!(true), json!([]), json!("ema"), json!(3)] {
                assert!(matches!(Conditions::new(&bars, Some(&bad), env), Err(MathsError::Fallback(_))), "{bad}");
            }
        })
    })
    .await
    .unwrap();
}

/// `magnifierTf(tfSeconds, spanSeconds)` against QuickJS.
#[tokio::test(flavor = "multi_thread")]
async fn magnifier_tf_matches() {
    let ctx = Ctx::new().await;
    let tfs = [0.0, 59.0, 60.0, 61.0, 300.0, 301.0, 900.0, 3600.0, 14400.0, 14401.0, 86400.0, 604800.0];
    let spans = [0.0, 60.0, 1.2e6, 1.2e6 + 1.0, 6e6, 1.8e7, 7.2e7, 2.88e8, 2.9e8, 1e12, -5.0];
    for tf in tfs {
        for span in spans {
            let js = ctx.js.magnifier_tf(tf, span).await.unwrap();
            assert_eq!(magnifier_tf(tf, span).map(|(t, s)| (t.to_string(), s)), js, "magnifierTf({tf}, {span})");
        }
    }
}

/// Review findings (2026-12-03), each answered exactly as the original backtest.js does:
/// a custom result with a throwing getter on a key no rule reads (B2), a custom output that isn't
/// enumerable (B3), and a hex operand above 2^53 (B1).
#[tokio::test(flavor = "multi_thread")]
async fn odd_custom_results_and_long_hex_match_the_original() {
    use qt_engine::maths::engine::{Maths, Mode};
    let ctx = Ctx::new().await;
    let dir = std::env::temp_dir().join(format!("qt-review-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let customs = [
        (
            "custom:getter",
            "export default { name: 'Getter', calc: (bars) => ({ value: bars.map((b, i) => i % 3), get unused() { throw new Error('must not be read'); } }) };",
        ),
        (
            "custom:hidden",
            "export default { name: 'Hidden', calc(bars) { const out = {}; Object.defineProperty(out, 'value', { value: bars.map((b, i) => i % 3) }); return out; } };",
        ),
    ];
    for (id, code) in customs {
        let file = dir.join(format!("{}.js", id.strip_prefix("custom:").unwrap()));
        std::fs::write(&file, code).unwrap();
        ctx.js.load_custom(file, id.to_string(), "1".into()).await.unwrap_or_else(|e| panic!("{id}: {}", e.message));
    }
    let rules = |id: &str| {
        json!({
            "indicators": { "x": { "id": id } },
            "entryLong": [{ "left": "x", "op": ">", "right": 1 }],
            "exitLong": [{ "left": "x", "op": "<", "right": 1 }]
        })
    };
    let strategies = [
        ("getter", rules("custom:getter")),
        ("hidden", rules("custom:hidden")),
        (
            "long hex",
            json!({
                "entryLong": [{ "left": "0x200000000000011", "op": ">", "right": 144115188075855872.0 }],
                "exitLong": [{ "left": "close", "op": "<", "right": 0 }]
            }),
        ),
    ];
    let js_only = Maths::with_mode(ctx.js.clone(), Mode::Js);
    let bars = bar_set("btc-1d");
    for (name, s) in &strategies {
        let rust = ctx.maths.backtest(&bars, s, None).await.map_err(|e| e.message);
        let js = js_only.backtest(&bars, s, None).await.map_err(|e| e.message);
        assert!(js.is_ok(), "{name}: the original answers: {js:?}");
        assert!(js.as_ref().unwrap().contains("\"totalTrades\":") && !js.as_ref().unwrap().contains("\"totalTrades\":0,"), "{name}: trades happen");
        assert_eq!(rust, js, "{name}: Rust and the original agree");
    }
    let (_, _, panics) = ctx.maths.counters().snapshot();
    assert_eq!(panics, 0);
    std::fs::remove_dir_all(&dir).ok();
}
