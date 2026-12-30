//! reference/test/market-info.test.js, ported: financials for a crypto pair are coin stats from
//! CoinGecko instead of "US stocks only". Fake network (a local server stands in for CoinGecko;
//! everything else answers 451).
//!
//! The reference calls `financials("BINANCE:SOLUSDT")`, which resolves the symbol first; symbol
//! resolution belongs to the live providers, so this calls `financials_for` with what `resolve`
//! returns for it (`{ id: "BINANCE:SOLUSDT", exchange: "BINANCE", ticker: "SOLUSDT" }`).

mod support;

use qt_engine::market_info::{coin_of, financials_for};
use qt_engine::providers::Resolved;
use serde_json::{json, Value};
use support::Reply;

#[test]
fn coin_of_strips_the_quote_currency_from_crypto_pairs() {
    assert_eq!(coin_of("SOLUSDT").as_deref(), Some("SOL"));
    assert_eq!(coin_of("SOL-USD").as_deref(), Some("SOL"));
    assert_eq!(coin_of("BTCUSDT.P").as_deref(), Some("BTC"));
    assert_eq!(coin_of("ETHBTC").as_deref(), Some("ETH"));
    assert_eq!(coin_of("BTC").as_deref(), Some("BTC"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn financials_for_binance_solusdt_returns_the_biggest_sol_coins_market_stats() {
    let fake = support::fake(|q| {
        if q.target.starts_with("/api.coingecko.com/") {
            Reply::json(
                200,
                qt_engine::jsjson::stringify(&json!([
                    { "symbol": "sol", "name": "Sol Imposter", "market_cap": 1000 },
                    { "symbol": "sol", "name": "Solana", "market_cap": 41383786864u64, "market_cap_rank": 7, "fully_diluted_valuation": 44600406602u64, "total_volume": 4195492514u64, "current_price": 69.96, "price_change_percentage_24h": -10.95669, "circulating_supply": 591573675.7, "total_supply": 637554667.4, "max_supply": null, "ath": 293.31, "ath_date": "2025-01-19T03:15:27.000Z", "ath_change_percentage": -76.1498 },
                ])),
            )
        } else {
            Reply::json(451, "blocked")
        }
    })
    .await;
    let scratch = support::Temp::new("mi-test");
    let st = support::state(&scratch).await;
    st.market_info.set_upstream(Some(&fake.url()));
    let sym = Resolved { id: "BINANCE:SOLUSDT".into(), exchange: "BINANCE".into(), ticker: "SOLUSDT".into() };
    let f = financials_for(&st, &sym, "annual").await.unwrap();
    assert_eq!(f["kind"], "crypto");
    assert_eq!(f["coin"], "SOL");
    assert_eq!(f["source"], "CoinGecko");
    let stat = |l: &str| f["stats"].as_array().unwrap().iter().find(|x| x["label"] == l).map(|x| x["value"].clone()).unwrap_or(Value::Null);
    assert_eq!(stat("Name"), "Solana");
    assert_eq!(stat("Market cap"), "$41.38B");
    assert_eq!(stat("Max supply"), "No cap");
    assert_eq!(stat("From all-time high"), "-76.1%");
    assert!(fake.requests().iter().any(|s| s.target.contains("symbols=sol")));
}
