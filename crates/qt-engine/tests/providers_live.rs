//! reference/test/live.test.js, ported: hits the real free data sources. Ignored by default; run
//! with `cargo test -p qt-engine --test providers_live -- --ignored live_ --nocapture`.

use qt_engine::providers;
use qt_engine::{AppState, Config};
use std::path::PathBuf;

fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

async fn live_state(tag: &str) -> (AppState, PathBuf) {
    let scratch = std::env::temp_dir().join(format!("qt-live-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&scratch).unwrap();
    let mut cfg = Config::isolated(reference(), &scratch);
    cfg.offline = false;
    (qt_engine::state(cfg).await.unwrap(), scratch)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn live_at_least_one_crypto_source_returns_btc_daily_bars() {
    let (st, scratch) = live_state("btc").await;
    let r = providers::get_candles(&st, "BTCUSDT", "1D", 200.0).await.unwrap();
    assert!(r.candles.len() >= 100, "{} returned {}", r.provider, r.candles.len());
    println!("crypto via {}", r.provider);
    let _ = std::fs::remove_dir_all(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn live_us_stock_daily_bars_load() {
    let (st, scratch) = live_state("aapl").await;
    let r = providers::get_candles(&st, "AAPL", "1D", 200.0).await.unwrap();
    assert!(r.candles.len() >= 100);
    println!("stocks via {}", r.provider);
    let _ = std::fs::remove_dir_all(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn live_forex_loads() {
    let (st, scratch) = live_state("fx").await;
    let r = providers::get_candles(&st, "EURUSD", "1h", 100.0).await.unwrap();
    assert!(r.candles.len() >= 50);
    println!("forex via {}", r.provider);
    let _ = std::fs::remove_dir_all(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn live_quotes_come_back_for_a_mixed_watchlist() {
    let (st, scratch) = live_state("quotes").await;
    let q = providers::get_quotes(&st, &["BTCUSDT".into(), "AAPL".into(), "EURUSD".into()]).await.unwrap();
    for (_, v) in q.as_object().unwrap() {
        assert!(v["price"].as_f64().is_some_and(|p| p > 0.0), "{}", qt_engine::jsjson::stringify(&q));
    }
    let _ = std::fs::remove_dir_all(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn live_source_report() {
    let (st, scratch) = live_state("probe").await;
    println!("{}", qt_engine::jsjson::stringify_pretty(&providers::probe_all(&st).await.unwrap()));
    let _ = std::fs::remove_dir_all(scratch);
}
