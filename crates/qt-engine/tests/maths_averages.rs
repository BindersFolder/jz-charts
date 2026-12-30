//! The averages group (`sma` ... `rvi`): the Rust maths against the original in QuickJS and
//! against Node, case by case (tests/vectors/maths/cases-averages.json).

#[path = "support/maths_diff.rs"]
mod maths_diff;

const IDS: [&str; 28] = [
    "sma", "ema", "wma", "vwma", "hma", "dema", "tema", "smma", "alma", "lsma", "mcginley", "macross", "ribbon", "guppy", "vwap", "avwap", "twap",
    "bb", "bbpb", "bbw", "bbtrend", "kc", "donchian", "envelope", "atr", "stdev", "hv", "rvi",
];

#[tokio::test(flavor = "multi_thread")]
async fn averages_match_quickjs_and_node() {
    let ctx = maths_diff::Ctx::new().await;
    let report = maths_diff::run_indicator_cases(&ctx, "averages", None).await;
    println!("{}", report.summary());
    for (k, why) in &report.fallbacks {
        println!("  unexpected fallback: {k}: {why}");
    }
    // hv with a window of 1 or 2: the standard deviation of one or two log returns is
    // sqrt(max(0, m2 - m * m)), pure cancellation noise, so a last-bit difference between QuickJS's
    // libm `log` and V8's turns into any relative difference at all. These cases are still checked
    // bit for bit against Node (below); only the QuickJS comparison is waived, for exactly these.
    const ILL_CONDITIONED: [&str; 2] = [r#"hv|{"length":1}|"#, r#"hv|{"length":2,"annual":252}|"#];
    let differ: Vec<_> = report.differ.keys().filter(|k| !ILL_CONDITIONED.iter().any(|p| k.starts_with(p))).collect();
    assert!(differ.is_empty(), "differs from QuickJS: {differ:?}");
    assert!(report.node_differ.is_empty(), "differs from Node");
    assert_eq!(report.node_missing, 0, "cases without a Node hash");
    // The cases under "fallback" are checked to fall back by the harness (a miss lands in
    // `differ`); anything under "cases" that fell back (other than on a bar set with a missing
    // price) lands here.
    assert!(report.fallbacks.is_empty(), "unexpected fallbacks to QuickJS");
    let (_native, _fallback, panics) = ctx.maths.counters().snapshot();
    assert_eq!(panics, 0, "panics in the Rust maths");
}

#[test]
fn every_averages_id_has_a_calc() {
    for id in IDS {
        assert!(qt_engine::maths::registry::builtin(id).unwrap().calc.is_some(), "{id}");
    }
}
