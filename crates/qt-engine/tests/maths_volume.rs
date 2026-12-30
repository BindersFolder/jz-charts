//! The volume group of indicators (`volume` ... `fractals`, with `candlePatterns` and
//! `fractalMarkers`): Rust against the original in QuickJS (bit for bit) and against Node.

#[path = "support/maths_diff.rs"]
mod maths_diff;

const IDS: [&str; 17] =
    ["volume", "obv", "cmf", "ad", "chaikinosc", "pvt", "eom", "efi", "kvo", "volosc", "netvol", "markov", "vpvr", "svp", "frvp", "patterns", "fractals"];

#[tokio::test(flavor = "multi_thread")]
async fn volume_match_quickjs_and_node() {
    let ctx = maths_diff::Ctx::new().await;
    let report = maths_diff::run_indicator_cases(&ctx, "volume", None).await;
    println!("{}", report.summary());
    for (k, why) in &report.fallbacks {
        println!("  unexpected fallback: {k}: {why}");
    }
    assert!(report.differ.is_empty(), "differs from QuickJS");
    assert!(report.node_differ.is_empty(), "differs from Node");
    assert_eq!(report.node_missing, 0, "cases without a Node hash");
    // Cases under "fallback" are checked by the harness (a non-fallback lands in `differ`); a
    // listed case may only fall back on a bar set with a missing price (counted as exact).
    assert!(report.fallbacks.is_empty(), "unexpected fallbacks");
    let (_native, _fallback, panics) = ctx.maths.counters().snapshot();
    assert_eq!(panics, 0, "the Rust maths panicked");
}

#[test]
fn every_volume_id_has_a_calc() {
    for id in IDS {
        assert!(qt_engine::maths::registry::builtin(id).unwrap().calc.is_some(), "{id}");
    }
}
