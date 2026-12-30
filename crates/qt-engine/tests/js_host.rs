//! The JS host against Node: the indicator list is byte-identical to the original's
//! /api/indicators, the backtest and quant checks give the numbers Node gave in the spike
//! (spike/results/node.json), and broken or endless custom indicators are refused while the host
//! keeps working.

use qt_engine::js::{JsErrorKind, JsHost};
use qt_engine::series::{self, Candle};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE").map(PathBuf::from).unwrap_or_else(|_| root().join("reference"))
}
fn json_file(p: PathBuf) -> Value {
    serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).unwrap()
}

// The EMA 9/21 cross strategy the spike ran (reference/docs/api.md, "Backtests").
const STRATEGY: &str = r#"{
  "indicators": { "fast": { "id": "ema", "params": { "length": 9 } }, "slow": { "id": "ema", "params": { "length": 21 } } },
  "entryLong": [{ "left": "fast", "op": "crossesAbove", "right": "slow" }],
  "exitLong": [{ "left": "fast", "op": "crossesBelow", "right": "slow" }],
  "feePct": 0.1, "slippagePct": 0.05
}"#;

fn host() -> JsHost {
    JsHost::start(&reference().join("public/lib")).unwrap()
}

fn btc_json() -> String {
    let bars: Vec<Candle> =
        serde_json::from_str(&std::fs::read_to_string(reference().join("test/fixtures/btc-1d.json")).unwrap()).unwrap();
    series::candles_json(&bars)
}

#[tokio::test]
async fn indicator_list_is_byte_identical_to_node() {
    let v = json_file(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/vectors.json"));
    let js = host();
    assert_eq!(js.indicator_count().await.unwrap() as u64, v["indicatorCount"].as_u64().unwrap());
    assert_eq!(js.list_indicators().await.unwrap(), v["indicators"].as_str().unwrap());
}

#[tokio::test]
async fn backtest_and_quant_checks_match_node() {
    let node = json_file(root().join("spike/results/node.json"));
    let js = host();
    let r: Value = serde_json::from_str(&js.backtest(btc_json(), STRATEGY.into(), None).await.unwrap()).unwrap();
    assert_eq!(r["stats"], node["stats"]);
    assert_eq!(r["trades"].as_array().unwrap().len() as u64, node["tradeCount"].as_u64().unwrap());
    let q: Value = serde_json::from_str(&js.quant_checks(btc_json(), STRATEGY.into(), None).await.unwrap()).unwrap();
    assert_eq!(q["passed"], node["quantPassed"]);
    assert_eq!(q["total"], node["quantTotal"]);
    assert_eq!(q["gates"], node["gates"]);
    // The route's combined call gives the same numbers, with the head fields first.
    let head = r#"{"symbol":"BINANCE:BTCUSDT","tf":"1D","provider":"fixture","bars":1000,"from":1,"to":2}"#;
    let all: Value = serde_json::from_str(&js.backtest_reply(head.into(), btc_json(), STRATEGY.into(), None, false, true).await.unwrap()).unwrap();
    let keys: Vec<&str> = all.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["symbol", "tf", "provider", "bars", "from", "to", "stats", "trades", "quantChecks"]);
    assert_eq!(all["stats"], node["stats"]);
    assert_eq!(all["quantChecks"]["gates"], node["gates"]);
}

#[tokio::test]
async fn broken_custom_indicators_are_refused_and_the_host_lives_on() {
    let js = host();
    let n = js.indicator_count().await.unwrap();
    let bad = root().join("spike/bad-custom");
    for (file, kind) in [
        ("1-syntax-error.js", JsErrorKind::Exception),
        ("2-throws-always.js", JsErrorKind::Exception),
        ("4-loop-in-calc.js", JsErrorKind::Timeout),
        ("5-loop-top-level.js", JsErrorKind::Timeout),
    ] {
        let t = Instant::now();
        let e = js.load_custom(bad.join(file), format!("custom:{file}"), "1".into()).await.unwrap_err();
        assert_eq!(e.kind, kind, "{file}: {}", e.message);
        assert!(t.elapsed() < Duration::from_secs(15), "{file} took {:?}", t.elapsed());
        assert_eq!(js.indicator_count().await.unwrap(), n, "{file}: registry unchanged and the host still answers");
    }
    let e = js.load_custom(bad.join("2-throws-always.js"), "custom:x".into(), "2".into()).await.unwrap_err();
    assert!(e.message.contains("boom from calc"), "{}", e.message);
    // Passes the 300-bar trial, throws on the real 1000 bars: loads, then fails at compute time.
    js.load_custom(bad.join("3-throws-on-real-bars.js"), "custom:3".into(), "1".into()).await.unwrap();
    assert_eq!(js.indicator_count().await.unwrap(), n + 1);
    let e = js.compute("custom:3", btc_json(), None).await.unwrap_err();
    assert_eq!(e.kind, JsErrorKind::Exception);
    assert!(js.compute("ema", btc_json(), None).await.is_ok(), "still works after a compute error");
    assert!(js.unregister_custom("custom:3").await.unwrap());
    assert_eq!(js.indicator_count().await.unwrap(), n);
}

#[tokio::test]
async fn condition_helpers_for_alerts_and_ptq() {
    let js = host();
    let conds = r#"[{"left":"close","op":">","right":1},{"left":"close","op":"<","right":1}]"#;
    assert!(!js.condition_check(btc_json(), "null".into(), conds.into(), "all", 999.0).await.unwrap());
    assert!(js.condition_check(btc_json(), "null".into(), conds.into(), "any", 999.0).await.unwrap());
    let e = js.condition_probe("{}".into(), r#"{"left":"nope","op":">","right":1}"#.into()).await.unwrap_err();
    assert!(e.message.starts_with("Unknown operand \"nope\""), "{}", e.message);
    js.condition_probe(r#"{"rsi":{"id":"rsi","params":{"length":14}}}"#.into(), r#"{"left":"rsi","op":">","right":70}"#.into())
        .await
        .unwrap();
    let meta = js.indicator_meta("ema").await.unwrap().unwrap();
    assert_eq!(meta["outputs"][0], "value");
    assert!(js.indicator_meta("nope").await.unwrap().is_none());
    assert_eq!(js.indicator_defaults("ema").await.unwrap()["length"], 9);
    assert_eq!(js.magnifier_tf(86400.0, 86400.0 * 10.0).await.unwrap(), Some(("1m".to_string(), 60.0)));
    assert_eq!(js.magnifier_tf(60.0, 1e9).await.unwrap(), None);
    let scan = js
        .scan_eval("\"BTCUSDT\"".into(), btc_json(), r#"{"rsi":{"id":"rsi","params":{"length":14}}}"#.into(), r#"[{"left":"rsi","op":">","right":0}]"#.into())
        .await
        .unwrap();
    assert!(scan.starts_with(r#"{"symbol":"BTCUSDT","pass":true,"passes":[true],"close":"#), "{scan}");
}
