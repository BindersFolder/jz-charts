#[path = "support/maths_diff.rs"]
mod maths_diff;

const IDS: [&str; 23] = [
    "rsi", "rsibars", "crsi", "stoch", "stochrsi", "macd", "cci", "willr", "fisher", "roc", "mom", "mfi", "cmo", "rci", "trix", "ao", "uo", "tsi",
    "smiergodic", "ppo", "coppock", "kst", "dpo",
];

#[tokio::test(flavor = "multi_thread")]
async fn momentum_match_quickjs_and_node() {
    let ctx = maths_diff::Ctx::new().await;
    let report = maths_diff::run_indicator_cases(&ctx, "momentum", None).await;
    println!("{}", report.summary());
    for (k, why) in report.fallbacks.iter().take(25) {
        println!("  UNEXPECTED FALLBACK: {k}: {why}");
    }
    // trix is `change(ema(ema(ema(log(close)))))`: QuickJS's libc `Math.log` is one ulp off V8's
    // on some closes, and the difference of two nearly equal EMAs turns that ulp (~1e-15 absolute,
    // x10000) into a relative difference up to ~1e-9, past the harness's 1e-12. The Rust result is
    // V8's, bit for bit (checked against Node below). So trix may differ from QuickJS in numbers
    // only, never in shape; every other id must match.
    let unexpected: Vec<_> = report
        .differ
        .iter()
        .filter(|(k, how)| !(k.starts_with("trix|") && how.contains(" numbers differ, largest relative difference ")))
        .collect();
    assert!(unexpected.is_empty(), "differs from QuickJS: {unexpected:?}");
    assert!(report.node_differ.is_empty(), "differs from Node");
    assert_eq!(report.node_missing, 0, "cases without a Node hash");
    // Cases listed under "cases" must be answered by the Rust maths (a missing price aside, which
    // the harness counts as expected); the ones under "fallback" are checked by the harness itself
    // (a native answer there lands in `differ`).
    assert!(report.fallbacks.is_empty(), "unexpected fallbacks");
    let (_, _, panics) = ctx.maths.counters().snapshot();
    assert_eq!(panics, 0, "no panics");
}

#[test]
fn every_momentum_id_has_a_calc() {
    for id in IDS {
        assert!(qt_engine::maths::registry::builtin(id).unwrap().calc.is_some(), "{id}");
    }
}
