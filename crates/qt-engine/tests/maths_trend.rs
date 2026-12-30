//! The trend group of indicators (`maths::ind::trend`) against the original JavaScript in QuickJS
//! and against Node's hashes (cases in tests/vectors/maths/cases-trend.json).

#[path = "support/maths_diff.rs"]
mod maths_diff;

const IDS: [&str; 21] = [
    "elder", "bop", "rvgi", "dmi", "adx", "aroon", "vortex", "chop", "chopzone", "trendstrength", "mass", "psar", "supertrend", "vstop", "cks",
    "ichimoku", "alligator", "pivots", "pdhl", "pivotshl", "zigzag",
];

#[tokio::test(flavor = "multi_thread")]
async fn trend_match_quickjs_and_node() {
    let ctx = maths_diff::Ctx::new().await;
    let report = maths_diff::run_indicator_cases(&ctx, "trend", None).await;
    println!("{}", report.summary());
    for (k, why) in &report.fallbacks {
        println!("  unexpected fallback: {k}: {why}");
    }
    assert!(report.differ.is_empty(), "differs from QuickJS");
    assert!(report.node_differ.is_empty(), "differs from Node");
    assert_eq!(report.node_missing, 0, "cases without a Node hash");
    // Only the cases under "fallback" may fall back (checked by the harness into `differ`); a
    // case under "cases" falling back on a bar set without a missing price is a gap in the port.
    assert!(report.fallbacks.is_empty(), "unexpected fallbacks");
    let (_native, _fallback, panics) = ctx.maths.counters().snapshot();
    assert_eq!(panics, 0, "the Rust maths panicked");
}

#[test]
fn every_trend_id_has_a_calc() {
    for id in IDS {
        assert!(qt_engine::maths::registry::builtin(id).unwrap().calc.is_some(), "{id}");
    }
    let cases = maths_diff::load_indicator_cases("trend");
    for id in IDS {
        assert!(cases.cases.get(id).is_some_and(|c| c.len() >= 2), "{id} has cases");
    }
}
