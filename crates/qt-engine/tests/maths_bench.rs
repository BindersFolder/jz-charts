//! Speed of the maths: the Rust port against the original JavaScript in QuickJS, through the same
//! engine calls the server makes (bars in, JSON text out). Node's side is tests/gen/maths-bench.mjs.
//!
//!   cargo test --release -p qt-engine --test maths_bench -- --ignored --nocapture
//!
//! Not a pass/fail test: it prints a table (HANDOFF.md keeps the last one).

#[path = "support/maths_diff.rs"]
mod maths_diff;

use maths_diff::{bar_set, Ctx};
use qt_engine::maths::engine::{Maths, Mode};
use serde_json::{json, Value};
use std::time::Instant;

pub fn strategies() -> Vec<(&'static str, Value)> {
    vec![
        (
            "EMA cross 9/21",
            json!({ "indicators": { "fast": { "id": "ema", "params": { "length": 9 } }, "slow": { "id": "ema", "params": { "length": 21 } } },
                "entryLong": [{ "left": "fast", "op": "crossesAbove", "right": "slow" }],
                "exitLong": [{ "left": "fast", "op": "crossesBelow", "right": "slow" }] }),
        ),
        (
            "RSI 30/55, stop 8%, ohlc",
            json!({ "indicators": { "rsi": { "id": "rsi", "params": { "length": 14 } } },
                "entryLong": [{ "left": "rsi", "op": "crossesAbove", "right": 30 }],
                "exitLong": [{ "left": "rsi", "op": "crossesAbove", "right": 55 }],
                "stopLossPct": 8, "intrabar": "ohlc" }),
        ),
        (
            "MACD + 200 EMA, long and short",
            json!({ "indicators": { "macd": { "id": "macd", "params": {} }, "trend": { "id": "ema", "params": { "length": 200 } } },
                "entryLong": [{ "left": "macd.macd", "op": "crossesAbove", "right": "macd.signal" }, { "left": "close", "op": ">", "right": "trend" }],
                "exitLong": [{ "left": "macd.macd", "op": "crossesBelow", "right": "macd.signal" }],
                "entryShort": [{ "left": "macd.macd", "op": "crossesBelow", "right": "macd.signal" }, { "left": "close", "op": "<", "right": "trend" }],
                "exitShort": [{ "left": "macd.macd", "op": "crossesAbove", "right": "macd.signal" }],
                "trailingStopPct": 10 }),
        ),
    ]
}

/// Median wall time of `f` in milliseconds over `runs` runs (after one warm-up).
async fn median_ms<F, Fut>(runs: usize, mut f: F) -> f64
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    f().await;
    let mut t = Vec::with_capacity(runs);
    for _ in 0..runs {
        let s = Instant::now();
        f().await;
        t.push(s.elapsed().as_secs_f64() * 1000.0);
    }
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    t[t.len() / 2]
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn speed_table() {
    let ctx = Ctx::new().await;
    let rust = &ctx.maths;
    let quick = Maths::with_mode(ctx.js.clone(), Mode::Js);
    println!("| what | bars | strategy | QuickJS ms | Rust ms | QuickJS / Rust |");
    println!("|---|---|---|---:|---:|---:|");
    for set in ["btc-1d", "hourly-2000"] {
        let bars = bar_set(set);
        for (name, s) in strategies() {
            let a = rust.backtest(&bars, &s, None).await.unwrap();
            let b = quick.backtest(&bars, &s, None).await.unwrap();
            assert_eq!(a.len(), b.len(), "{set} {name}: the two answers have different lengths");
            let r = median_ms(15, || async { rust.backtest(&bars, &s, None).await.map(drop).unwrap() }).await;
            let q = median_ms(7, || async { quick.backtest(&bars, &s, None).await.map(drop).unwrap() }).await;
            println!("| backtest | {set} ({}) | {name} | {q:.2} | {r:.3} | {:.0}x |", bars.len(), q / r);
            let r = median_ms(5, || async { rust.quant_checks(&bars, &s, None).await.map(drop).unwrap() }).await;
            let q = median_ms(3, || async { quick.quant_checks(&bars, &s, None).await.map(drop).unwrap() }).await;
            println!("| quant checks | {set} ({}) | {name} | {q:.1} | {r:.2} | {:.0}x |", bars.len(), q / r);
        }
    }
    let (native, fallback, panics) = rust.counters().snapshot();
    println!("rust maths: {native} native, {fallback} fallbacks, {panics} panics");
    assert_eq!(fallback, 0, "a benchmark call fell back to QuickJS");
}
