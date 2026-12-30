//! Port of reference/test/feeds.test.js (16 tests): your own data keys (data/feeds.json), with a
//! fake network: local fake provider servers, no live calls and no real keys.
//!
//! The original drives everything through providers.js `getCandles`; here the feeds part is
//! checked directly through the chains feeds.rs builds (run by `providers::try_chain`, the same
//! fallback loop `getCandles` uses): provider names, candles, URLs, headers, paging, the one-minute
//! rest, the fallback reasons. `original_feeds_test_js` (at the end) is the original file itself,
//! all 16 tests in order with every assertion, through `providers::get_candles` with every public
//! source pointed at a local fake, as the original's fetch mock does.

mod common;

use common::{Call, Fakes, Handler};
use qt_engine::feeds as f;
use qt_engine::jsval::iso_from_ms;
use qt_engine::providers::{self, try_chain};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;

const KEY_ID: &str = "PKTESTKEYID";
const SECRET: &str = "TESTSECRET";
const API_KEY: &str = "POLYTESTKEY";
const TOKEN: &str = "OANDATESTTOKEN";

/// 5-minute bars for one day, 08:00 to 19:55 New York (EDT, UTC-4): pre-market, the session, after hours.
const DAY: f64 = 1_791_936_000.0; // Date.UTC(2026, 9, 14) / 1000
fn five_min() -> Vec<f64> {
    (0..144).map(|i| DAY + 12.0 * 3600.0 + i as f64 * 300.0).collect()
}
fn bar(k: f64) -> serde_json::Map<String, Value> {
    let v = json!({ "o": 100.0 + k, "h": 101.0 + k, "l": 99.0 + k, "c": 100.5 + k, "v": 1000.0 + k });
    v.as_object().unwrap().clone()
}

#[derive(Default)]
struct Statuses {
    alpaca: AtomicU16,
    polygon_futures: AtomicU16,
    oanda: AtomicU16,
}

fn reply(status: u16, v: Value) -> (u16, String) {
    (status, qt_engine::jsjson::stringify(&v))
}

/// The original's `globalThis.fetch` mock, as a request handler.
fn handler(s: Arc<Statuses>) -> Handler {
    Arc::new(move |c: &Call| {
        let fm = five_min();
        match c.host.as_str() {
            "alpaca" => {
                let st = s.alpaca.load(Ordering::SeqCst);
                if st != 200 {
                    return reply(st, json!({ "message": "forbidden." }));
                }
                let sym = c.param("symbols").unwrap_or_default();
                let rows: Vec<Value> = if c.param("timeframe").as_deref() == Some("1Day") {
                    (0..30)
                        .map(|i| {
                            let mut b = bar(i as f64);
                            b.insert("t".into(), json!(iso_from_ms((DAY - i as f64 * 86400.0 + 4.0 * 3600.0) * 1000.0)));
                            Value::Object(b)
                        })
                        .collect()
                } else {
                    let mut r: Vec<Value> = fm
                        .iter()
                        .enumerate()
                        .map(|(i, t)| {
                            let mut b = bar(i as f64);
                            b.insert("t".into(), json!(iso_from_ms(t * 1000.0)));
                            Value::Object(b)
                        })
                        .collect();
                    r.reverse();
                    r
                };
                assert_eq!(c.param("sort").as_deref(), Some("desc"));
                let page2 = c.param("page_token").as_deref() == Some("p2");
                let half = rows.len().div_ceil(2);
                let part = if page2 { rows[half..].to_vec() } else { rows[..half].to_vec() };
                reply(200, json!({ "bars": { sym: part }, "next_page_token": if page2 { Value::Null } else { json!("p2") } }))
            }
            "polygon" if c.url.starts_with("/futures/") => {
                let st = s.polygon_futures.load(Ordering::SeqCst);
                if st != 200 {
                    return reply(st, json!({ "status": "NOT_AUTHORIZED" }));
                }
                assert_eq!(c.param("sort").as_deref(), Some("window_start.desc"));
                let mut rows: Vec<Value> = fm
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let i = i as f64;
                        json!({ "window_start": t * 1e9, "open": 20000.0 + i, "high": 20001.0 + i, "low": 19999.0 + i, "close": 20000.5 + i, "volume": 50 })
                    })
                    .collect();
                rows.reverse();
                reply(200, json!({ "results": rows, "status": "OK" }))
            }
            "oanda_practice" | "oanda_live" => {
                let st = s.oanda.load(Ordering::SeqCst);
                if st != 200 {
                    return reply(st, json!({ "errorMessage": "Insufficient authorization" }));
                }
                let iso = |t: f64| iso_from_ms(t * 1000.0).replace(".000Z", ".000000000Z");
                let daily = c.param("granularity").as_deref() == Some("D");
                let times: Vec<f64> = if daily { (0..5).map(|i| DAY + i as f64 * 86400.0).collect() } else { fm };
                let n = qt_engine::jsjson::number_to_string;
                let candles: Vec<Value> = times
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let i = i as f64;
                        json!({
                            "time": iso(*t), "complete": true, "volume": 12,
                            "mid": { "o": n(2000.0 + i), "h": n(2001.0 + i), "l": n(1999.0 + i), "c": n(2000.5 + i) },
                        })
                    })
                    .collect();
                reply(200, json!({ "candles": candles }))
            }
            "polygon" => {
                let mut rows: Vec<Value> = fm
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let mut b = bar(i as f64);
                        b.insert("t".into(), json!(t * 1000.0));
                        Value::Object(b)
                    })
                    .collect();
                rows.reverse();
                reply(200, json!({ "results": rows, "status": "OK" }))
            }
            _ => (404, "\"not mocked\"".into()),
        }
    })
}

/// Requests that carry a key to a host that isn't that key's own provider.
fn leaks(calls: &[Call]) -> Vec<Call> {
    calls
        .iter()
        .filter(|c| {
            let carries = format!("{:?}{}", c.headers, c.url);
            let own: &[&str] = match c.host.as_str() {
                "alpaca" => &[KEY_ID, SECRET],
                "polygon" => &[API_KEY],
                "oanda_practice" | "oanda_live" => &[TOKEN],
                _ => &[],
            };
            [KEY_ID, SECRET, API_KEY, TOKEN].iter().any(|k| carries.contains(k) && !own.contains(k))
        })
        .cloned()
        .collect()
}

struct Env {
    st: qt_engine::AppState,
    fakes: Fakes,
    statuses: Arc<Statuses>,
    _scratch: common::Scratch,
}

async fn env(offline: bool) -> Env {
    let statuses = Arc::new(Statuses::default());
    statuses.alpaca.store(200, Ordering::SeqCst);
    statuses.polygon_futures.store(200, Ordering::SeqCst);
    statuses.oanda.store(200, Ordering::SeqCst);
    let fakes = Fakes::start(handler(statuses.clone())).await;
    let (st, scratch) = common::state("feeds", offline).await;
    f::set_hosts(&st, fakes.hosts());
    Env { st, fakes, statuses, _scratch: scratch }
}

fn in_session_all(c: &[qt_engine::series::Candle]) -> bool {
    c.iter().all(|b| f::in_us_session(b.time))
}

/// The tests that share one module state (the rest map, feeds.json), in the original's order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn feeds_tests_in_order() {
    let e = env(true).await;
    let st = &e.st;

    // with no feeds.json, stock charts use only the public sources
    common::write_feeds(st, None);
    assert!(f::configured(st).is_empty());
    assert_eq!(f::stock_chain(st, "AAPL", "1D", 100.0).len(), 0);

    // an Alpaca key takes over US stock charts: session bars only, keys in headers only
    common::write_feeds(st, Some(&json!({ "alpaca": { "keyId": KEY_ID, "secretKey": SECRET } })));
    e.fakes.take();
    let (candles, provider, _) = try_chain(f::stock_chain(st, "AAPL", "5m", 50.0)).await.unwrap();
    assert_eq!(provider, "Alpaca (IEX)");
    assert_eq!(candles.len(), 50);
    assert!(in_session_all(&candles), "pre-market and after-hours bars are left out");
    assert_eq!(candles.last().unwrap().time, DAY + 19.0 * 3600.0 + 55.0 * 60.0, "last bar is 15:55 New York");
    for i in 1..candles.len() {
        assert!(candles[i].time > candles[i - 1].time);
    }
    let calls = e.fakes.calls();
    let alpaca: Vec<&Call> = calls.iter().filter(|c| c.host == "alpaca").collect();
    assert_eq!(alpaca.len(), 2, "follows Alpaca's next_page_token");
    assert_eq!(alpaca[0].header("APCA-API-KEY-ID"), Some(KEY_ID));
    assert!(alpaca.iter().all(|c| !c.url.contains(SECRET) && !c.url.contains(KEY_ID)), "keys never go in the URL");
    assert!(leaks(&calls).is_empty());
    assert_eq!(qt_engine::jsjson::stringify(&json!(f::configured(st))), r#"["alpaca"]"#, "health lists names, never keys");

    // daily bars from a key land on the trading date at UTC midnight, like the public sources
    let (candles, provider, _) = try_chain(f::stock_chain(st, "MSFT", "1D", 20.0)).await.unwrap();
    assert_eq!(provider, "Alpaca (IEX)");
    assert!(candles.iter().all(|b| b.time % 86400.0 == 0.0));
    assert_eq!(candles.last().unwrap().time, DAY);

    // weekly charts are built from the key's daily bars
    let (candles, provider, _) = try_chain(f::stock_chain(st, "NVDA", "1W", 3.0)).await.unwrap();
    assert_eq!(provider, "Alpaca (IEX)");
    assert!(candles.len() >= 3);

    // a refused Alpaca key falls back to Polygon, and the chart says why in plain words
    common::write_feeds(st, Some(&json!({ "alpaca": { "keyId": KEY_ID, "secretKey": SECRET }, "polygon": { "apiKey": API_KEY } })));
    e.statuses.alpaca.store(401, Ordering::SeqCst);
    e.fakes.take();
    let (candles, provider, fallbacks) = try_chain(f::stock_chain(st, "TSLA", "15m", 10.0)).await.unwrap();
    assert_eq!(provider, "Polygon");
    assert!(!candles.is_empty());
    assert!(in_session_all(&candles));
    // providers.js turns this reason into "Alpaca refused your key, so this chart uses Polygon."
    assert_eq!(fallbacks, vec!["Alpaca (IEX): Alpaca refused your key".to_string()]);
    assert!(!regex::Regex::new(r"HTTP|401|\.com").unwrap().is_match(&fallbacks.join(" ")));
    let calls = e.fakes.calls();
    let poly = calls.iter().find(|c| c.host == "polygon").unwrap();
    assert_eq!(poly.header("Authorization"), Some(format!("Bearer {API_KEY}").as_str()));
    assert!(!poly.url.contains(API_KEY), "the Polygon key goes in a header, not the URL");
    assert!(leaks(&calls).is_empty());
    // A refused key rests for a minute instead of being asked again on every chart.
    e.fakes.take();
    let _ = try_chain(f::stock_chain(st, "AMD", "15m", 10.0)).await;
    assert_eq!(e.fakes.calls().iter().filter(|c| c.host == "alpaca").count(), 0);

    // a broken feeds.json leaves the public sources working
    // (the reason is printed to stderr: "data/feeds.json isn't valid JSON, so your own keys are off: ...")
    common::write_feeds_text(st, "{ not json");
    assert!(f::configured(st).is_empty());

    // ---------- CME futures (NQ, MNQ, ES, MES) ----------
    // without a Polygon key, futures chart Yahoo's delayed feed (providers.js): no key link first
    common::write_feeds(st, None);
    assert!(f::futures_chain(st, "NQ", "5m", 30.0).is_empty());

    // with a Polygon key, futures chart the live front contract, key in a header
    common::write_feeds(st, Some(&json!({ "polygon": { "apiKey": API_KEY } })));
    e.fakes.take();
    let contract = f::front_contract("MNQ", qt_engine::jsval::now_ms()).unwrap();
    let (candles, provider, _) = try_chain(f::futures_chain(st, "MNQ", "15m", 20.0)).await.unwrap();
    assert_eq!(provider, format!("Polygon {contract}"));
    assert!(!candles.is_empty() && candles.len() <= 20);
    let calls = e.fakes.calls();
    let c = calls.iter().find(|x| x.url.contains("/futures/v1/aggs/")).unwrap();
    assert!(c.url.contains(&format!("/futures/v1/aggs/{contract}?")), "{}", c.url);
    assert_eq!(c.header("Authorization"), Some(format!("Bearer {API_KEY}").as_str()));
    assert!(leaks(&calls).is_empty());

    // a Polygon plan without futures falls back to the delayed chart, in plain words
    e.statuses.polygon_futures.store(403, Ordering::SeqCst);
    let err = try_chain(f::futures_chain(st, "ES", "1h", 20.0)).await.unwrap_err();
    let es = f::front_contract("ES", qt_engine::jsval::now_ms()).unwrap();
    // providers.js: "Your Polygon plan doesn't include this, so this chart uses Yahoo (delayed)."
    assert!(err.message.contains(&format!("Polygon {es}: your Polygon plan doesn't include this")), "{}", err.message);
    e.statuses.polygon_futures.store(200, Ordering::SeqCst);

    // an OANDA token charts OANDA: symbols with mid prices, token in a header, practice server by default
    common::write_feeds(st, Some(&json!({ "oanda": { "token": TOKEN } })));
    e.fakes.take();
    let candles = f::oanda_candles(st, "NAS100_USD", "5m", 30.0).await.unwrap();
    assert_eq!(candles.len(), 30);
    assert!(candles[0].close.is_finite());
    let calls = e.fakes.calls();
    let c = calls.iter().find(|x| x.host == "oanda_practice").unwrap();
    assert!(c.url.contains("/v3/instruments/NAS100_USD/candles?"), "{}", c.url);
    assert_eq!(c.header("Authorization"), Some(format!("Bearer {TOKEN}").as_str()));
    assert!(leaks(&calls).is_empty());

    // a live OANDA account uses the live server, and daily bars land on UTC midnight
    common::write_feeds(st, Some(&json!({ "oanda": { "token": TOKEN, "account": "live" } })));
    e.fakes.take();
    let candles = f::oanda_candles(st, "XAU_USD", "1D", 5.0).await.unwrap();
    let calls = e.fakes.calls();
    let c = calls.iter().find(|x| x.host == "oanda_live").unwrap();
    assert!(c.url.contains("dailyAlignment=0") && c.url.contains("alignmentTimezone=UTC"), "{}", c.url);
    assert_eq!(candles[0].time % 86400.0, 0.0);

    // an OANDA token goes first for forex and metals
    common::write_feeds(st, Some(&json!({ "oanda": { "token": TOKEN } })));
    e.fakes.take();
    let (_, provider, _) = try_chain(f::fx_chain(st, "EURUSD", "15m", 10.0)).await.unwrap();
    assert_eq!(provider, "OANDA");
    assert!(e.fakes.calls().iter().any(|x| x.url.contains("/v3/instruments/EUR_USD/candles?")));
    let (_, provider, _) = try_chain(f::fx_chain(st, "XAUUSD", "15m", 10.0)).await.unwrap();
    assert_eq!(provider, "OANDA");

    // a refused OANDA token falls back to the public sources for forex and says why
    e.statuses.oanda.store(401, Ordering::SeqCst);
    let err = try_chain(f::fx_chain(st, "GBPUSD", "1h", 10.0)).await.unwrap_err();
    // providers.js: the note starts "OANDA refused your key"
    assert!(err.message.contains("OANDA: OANDA refused your key"), "{}", err.message);
    e.statuses.oanda.store(200, Ordering::SeqCst);

    // OANDA: symbols without a token (providers.js refuses them with "need your own OANDA token")
    common::write_feeds(st, None);
    assert!(!f::has_oanda(st));
    assert!(f::fx_chain(st, "SPX500USD", "1h", 10.0).is_empty());
    let e2 = f::oanda_candles(st, "SPX500_USD", "1h", 10.0).await.unwrap_err();
    assert_eq!(e2.message, "No OANDA token in data/feeds.json");
}

#[test]
fn the_front_contract_rolls_8_days_before_the_third_friday_of_each_quarter_month() {
    let at = |d: &str| f::front_contract("NQ", f::date_parse(d));
    assert_eq!(at("2026-10-15T12:00:00Z").as_deref(), Some("NQZ6"));
    assert_eq!(at("2026-12-09T12:00:00Z").as_deref(), Some("NQZ6"));
    assert_eq!(at("2026-12-10T14:00:00Z").as_deref(), Some("NQH7"), "Dec 2026 expires Fri 18th, so it rolls Thu 10th");
    assert_eq!(at("2027-03-12T12:00:00Z").as_deref(), Some("NQM7"));
    assert_eq!(f::front_contract("MNQ", f::date_parse("2026-01-02T12:00:00Z")).as_deref(), Some("MNQH6"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nq_mnq_es_and_mes_resolve_and_search_as_cme_futures() {
    let (st, _s) = common::state("feeds-resolve", true).await;
    for (typed, id) in [
        ("NQ", "CME:NQ1!"),
        ("nq1!", "CME:NQ1!"),
        ("MNQ", "CME:MNQ1!"),
        ("CME_MINI:NQ1!", "CME:NQ1!"),
        ("CME:ES1!", "CME:ES1!"),
        ("MES1!", "CME:MES1!"),
    ] {
        assert_eq!(providers::resolve(&st, typed).await.unwrap().id, id, "{typed}");
    }
    assert_eq!(providers::search(&st, Some("MNQ")).await.unwrap()[0]["symbol"], "CME:MNQ1!");
    let es = providers::search(&st, Some("ES")).await.unwrap();
    assert_eq!(es[0]["symbol"], "CME:ES1!");
    assert_eq!(es[0]["type"], "futures");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probes_check_each_key_with_one_small_request() {
    let fakes = Fakes::start(Arc::new(|_: &Call| (200, "{}".to_string()))).await;
    let (st, _s) = common::state("feeds-probes", true).await;
    let st = &st;
    f::set_hosts(st, fakes.hosts());
    assert!(f::probes(st).is_empty());
    common::write_feeds(st, Some(&json!({ "alpaca": { "keyId": KEY_ID, "secretKey": SECRET }, "polygon": { "apiKey": API_KEY }, "oanda": { "token": TOKEN } })));
    let names: Vec<String> = f::probes(st).into_iter().map(|p| p.0).collect();
    assert_eq!(names, ["Alpaca (your key)", "Polygon (your key)", "OANDA (your key)"]);
    for (_, fut) in f::probes(st) {
        fut.await.unwrap();
    }
    let calls = fakes.calls();
    assert_eq!(calls.len(), 3);
    assert!(leaks(&calls).is_empty());
    assert!(calls.iter().all(|c| ![KEY_ID, SECRET, API_KEY, TOKEN].iter().any(|k| c.url.contains(k))));
    // A key never shows in debug output.
    let dbg = format!("{:?}", st.feeds);
    assert!(![KEY_ID, SECRET, API_KEY, TOKEN].iter().any(|k| dbg.contains(k)), "{dbg}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_provider_is_named_in_plain_words() {
    let (st, _s) = common::state("feeds-down", true).await;
    f::set_hosts(&st, f::Hosts { alpaca: "http://127.0.0.1:9".into(), ..Default::default() });
    common::write_feeds(&st, Some(&json!({ "alpaca": { "keyId": KEY_ID, "secretKey": SECRET } })));
    let e = f::alpaca_candles(&st, "AAPL", "5m", 10.0).await.unwrap_err();
    assert_eq!(e.message, "Alpaca couldn't be reached");
    assert_eq!(e.http_status(), 502);
}

// ---------- the original test file, assertion for assertion, through providers.getCandles ----------

/// The original's fetch mock answers Yahoo's chart and 404 "not mocked" for every other public
/// host; here every public source of providers/live.rs points at one local fake that does the same.
async fn public_fake(calls: common::Calls) -> common::Fake {
    common::serve(
        "public",
        calls,
        Arc::new(|c: &Call| {
            if !c.url.starts_with("/v8/finance/chart/") {
                return (404, "not mocked".into());
            }
            let ts = five_min();
            let n = ts.len();
            reply(
                200,
                json!({ "chart": { "result": [{
                    "meta": { "gmtoffset": -14400 },
                    "timestamp": ts,
                    "indicators": { "quote": [{ "open": vec![25000; n], "high": vec![25010; n], "low": vec![24990; n], "close": vec![25005; n], "volume": vec![7; n] }] },
                }] } }),
            )
        }),
    )
    .await
}

/// reference/test/feeds.test.js, its 16 tests in order on one module state (as `node --test` runs
/// them), every assertion kept. Network: the four key providers and every public source are local
/// fakes; nothing leaves the machine.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn original_feeds_test_js() {
    let e = env(false).await;
    let st = &e.st;
    let public = public_fake(e.fakes.calls.clone()).await;
    let b = public.base.clone();
    providers::live::set_hosts(
        st,
        providers::live::Hosts {
            binance: vec![b.clone(), b.clone(), b.clone()],
            binance_futures: b.clone(),
            bybit: b.clone(),
            blofin: b.clone(),
            coinbase: b.clone(),
            kraken: b.clone(),
            yahoo: b.clone(),
            nasdaq: b.clone(),
            calendar: b.clone(),
            deriv_ws: "ws://127.0.0.1:9".into(),
        },
    );
    let notes = |r: &providers::CandleSet| r.notes.join(" | ");

    // 1. with no feeds.json, stock charts use only the public sources
    common::write_feeds(st, None);
    assert!(f::configured(st).is_empty());
    assert_eq!(f::stock_chain(st, "AAPL", "1D", 100.0).len(), 0);

    // 2. an Alpaca key takes over US stock charts: session bars only, keys in headers only
    common::write_feeds(st, Some(&json!({ "alpaca": { "keyId": KEY_ID, "secretKey": SECRET } })));
    e.fakes.take();
    let r = providers::get_candles(st, "US:AAPL", "5m", 50.0).await.unwrap();
    assert_eq!(r.provider, "Alpaca (IEX)");
    assert_eq!(r.candles.len(), 50);
    assert!(in_session_all(&r.candles), "pre-market and after-hours bars are left out");
    assert_eq!(r.candles.last().unwrap().time, DAY + 19.0 * 3600.0 + 55.0 * 60.0, "last bar is 15:55 New York");
    for i in 1..r.candles.len() {
        assert!(r.candles[i].time > r.candles[i - 1].time);
    }
    assert!(r.notes.iter().any(|n| n.contains("IEX")), "the chart says it's the IEX feed");
    let calls = e.fakes.calls();
    let alpaca: Vec<&Call> = calls.iter().filter(|c| c.host == "alpaca").collect();
    assert_eq!(alpaca.len(), 2, "follows Alpaca's next_page_token");
    assert_eq!(alpaca[0].header("APCA-API-KEY-ID"), Some(KEY_ID));
    assert!(alpaca.iter().all(|c| !c.url.contains(SECRET) && !c.url.contains(KEY_ID)), "keys never go in the URL");
    assert!(leaks(&calls).is_empty());
    assert_eq!(qt_engine::jsjson::stringify(&json!(f::configured(st))), r#"["alpaca"]"#, "health lists names, never keys");

    // 3. daily bars from a key land on the trading date at UTC midnight, like the public sources
    let r = providers::get_candles(st, "US:MSFT", "1D", 20.0).await.unwrap();
    assert_eq!(r.provider, "Alpaca (IEX)");
    assert!(r.candles.iter().all(|b| b.time % 86400.0 == 0.0));
    assert_eq!(r.candles.last().unwrap().time, DAY);

    // 4. weekly charts are built from the key's daily bars
    let r = providers::get_candles(st, "US:NVDA", "1W", 3.0).await.unwrap();
    assert_eq!(r.provider, "Alpaca (IEX)");
    assert!(r.candles.len() >= 3);

    // 5. a refused Alpaca key falls back to Polygon, and the chart says why in plain words
    common::write_feeds(st, Some(&json!({ "alpaca": { "keyId": KEY_ID, "secretKey": SECRET }, "polygon": { "apiKey": API_KEY } })));
    e.statuses.alpaca.store(401, Ordering::SeqCst);
    e.fakes.take();
    let r = providers::get_candles(st, "US:TSLA", "15m", 10.0).await.unwrap();
    assert_eq!(r.provider, "Polygon");
    assert!(!r.candles.is_empty());
    assert!(in_session_all(&r.candles));
    assert!(r.notes.contains(&"Alpaca refused your key, so this chart uses Polygon.".to_string()), "{}", notes(&r));
    assert!(!regex::Regex::new(r"HTTP|401|\.com").unwrap().is_match(&r.notes.join(" ")));
    let calls = e.fakes.calls();
    let poly = calls.iter().find(|c| c.host == "polygon").unwrap();
    assert_eq!(poly.header("Authorization"), Some(format!("Bearer {API_KEY}").as_str()));
    assert!(!poly.url.contains(API_KEY), "the Polygon key goes in a header, not the URL");
    assert!(leaks(&calls).is_empty());
    // A refused key rests for a minute instead of being asked again on every chart.
    e.fakes.take();
    let _ = providers::get_candles(st, "US:AMD", "15m", 10.0).await;
    assert_eq!(e.fakes.calls().iter().filter(|c| c.host == "alpaca").count(), 0);

    // 6. a broken feeds.json leaves the public sources working
    common::write_feeds_text(st, "{ not json");
    assert!(f::configured(st).is_empty());
    let printed = f::last_config_error(st).expect("a line printed about feeds.json");
    assert!(printed.contains("feeds.json"), "{printed}");
    // The original prints "data/feeds.json isn't valid JSON, so your own keys are off: " and then
    // V8's JSON.parse message ("Expected property name or '}' in JSON at position 2 (line 1
    // column 3)"); the engine's detail is serde_json's ("key must be a string at line 1 column 3").
    assert!(printed.starts_with("data/feeds.json isn't valid JSON, so your own keys are off: "), "{printed}");

    // ---------- CME futures (NQ, MNQ, ES, MES) ----------
    // 7. the front contract rolls 8 days before the third Friday of each quarter month
    //    (the_front_contract_rolls_8_days_before_the_third_friday_of_each_quarter_month, below)
    // 8. NQ, MNQ, ES and MES resolve and search as CME futures
    for (typed, id) in [("NQ", "CME:NQ1!"), ("nq1!", "CME:NQ1!"), ("MNQ", "CME:MNQ1!"), ("CME_MINI:NQ1!", "CME:NQ1!"), ("CME:ES1!", "CME:ES1!"), ("MES1!", "CME:MES1!")] {
        assert_eq!(providers::resolve(st, typed).await.unwrap().id, id, "{typed}");
    }
    assert_eq!(providers::search(st, Some("MNQ")).await.unwrap()[0]["symbol"], "CME:MNQ1!");
    let es = providers::search(st, Some("ES")).await.unwrap();
    assert_eq!(es[0]["symbol"], "CME:ES1!");
    assert_eq!(es[0]["type"], "futures");

    // 9. without a Polygon key, futures chart Yahoo's delayed feed and say so
    common::write_feeds(st, None);
    e.fakes.take();
    let r = providers::get_candles(st, "NQ1!", "5m", 30.0).await.unwrap();
    assert!(e.fakes.calls().iter().any(|c| c.host == "public" && c.url.starts_with("/v8/finance/chart/")), "Yahoo's fake was asked");
    assert_eq!(r.provider, "Yahoo (delayed)");
    assert_eq!(r.candles.len(), 30);
    assert!(r.notes.iter().any(|n| n.starts_with("Delayed about 10 minutes")), "{}", notes(&r));

    // 10. with a Polygon key, futures chart the live front contract, key in a header
    common::write_feeds(st, Some(&json!({ "polygon": { "apiKey": API_KEY } })));
    e.fakes.take();
    let r = providers::get_candles(st, "CME:MNQ1!", "15m", 20.0).await.unwrap();
    let contract = f::front_contract("MNQ", qt_engine::jsval::now_ms()).unwrap();
    assert_eq!(r.provider, format!("Polygon {contract}"));
    assert!(!r.candles.is_empty() && r.candles.len() <= 20);
    assert!(r.notes.iter().any(|n| n.contains(&format!("Front contract {contract}"))), "{}", notes(&r));
    let calls = e.fakes.calls();
    let c = calls.iter().find(|x| x.url.contains("/futures/v1/aggs/")).unwrap();
    assert!(c.url.contains(&format!("/futures/v1/aggs/{contract}?")), "{}", c.url);
    assert_eq!(c.header("Authorization"), Some(format!("Bearer {API_KEY}").as_str()));
    assert!(leaks(&calls).is_empty());

    // 11. a Polygon plan without futures falls back to the delayed chart, in plain words
    e.statuses.polygon_futures.store(403, Ordering::SeqCst);
    let r = providers::get_candles(st, "CME:ES1!", "1h", 20.0).await.unwrap();
    assert_eq!(r.provider, "Yahoo (delayed)");
    assert!(r.notes.contains(&"Your Polygon plan doesn't include this, so this chart uses Yahoo (delayed).".to_string()), "{}", notes(&r));
    e.statuses.polygon_futures.store(200, Ordering::SeqCst);

    // 12. an OANDA token charts OANDA: symbols with mid prices, token in a header, practice server by default
    common::write_feeds(st, Some(&json!({ "oanda": { "token": TOKEN } })));
    e.fakes.take();
    let r = providers::get_candles(st, "OANDA:NAS100_USD", "5m", 30.0).await.unwrap();
    assert_eq!(r.provider, "OANDA");
    assert_eq!(r.candles.len(), 30);
    assert!(r.candles[0].close.is_finite(), "typeof close is number");
    assert!(r.notes.iter().any(|n| n.contains("not exchange data")), "{}", notes(&r));
    let calls = e.fakes.calls();
    let c = calls.iter().find(|x| x.host == "oanda_practice").unwrap();
    assert!(c.url.contains("/v3/instruments/NAS100_USD/candles?"), "{}", c.url);
    assert_eq!(c.header("Authorization"), Some(format!("Bearer {TOKEN}").as_str()));
    assert!(leaks(&calls).is_empty());

    // 13. a live OANDA account uses the live server, and daily bars land on UTC midnight
    common::write_feeds(st, Some(&json!({ "oanda": { "token": TOKEN, "account": "live" } })));
    e.fakes.take();
    let r = providers::get_candles(st, "OANDA:XAU_USD", "1D", 5.0).await.unwrap();
    let calls = e.fakes.calls();
    let c = calls.iter().find(|x| x.host == "oanda_live").unwrap();
    assert!(c.url.contains("dailyAlignment=0") && c.url.contains("alignmentTimezone=UTC"), "{}", c.url);
    assert_eq!(r.candles[0].time % 86400.0, 0.0);

    // 14. an OANDA token goes first for forex and metals; gold isn't called a token chart
    common::write_feeds(st, Some(&json!({ "oanda": { "token": TOKEN } })));
    e.fakes.take();
    let fx = providers::get_candles(st, "EURUSD", "15m", 10.0).await.unwrap();
    assert_eq!(fx.provider, "OANDA");
    assert!(e.fakes.calls().iter().any(|x| x.url.contains("/v3/instruments/EUR_USD/candles?")));
    let gold = providers::get_candles(st, "XAUUSD", "15m", 10.0).await.unwrap();
    assert_eq!(gold.provider, "OANDA");
    assert!(!gold.notes.iter().any(|n| n.contains("backed by real gold")), "{}", notes(&gold));

    // 15. a refused OANDA token falls back to the public sources for forex and says why
    common::write_feeds(st, Some(&json!({ "oanda": { "token": TOKEN } })));
    e.statuses.oanda.store(401, Ordering::SeqCst);
    let r = providers::get_candles(st, "GBPUSD", "1h", 10.0).await.unwrap();
    assert_ne!(r.provider, "OANDA");
    assert!(r.notes.iter().any(|n| n.starts_with("OANDA refused your key")), "{}", notes(&r));
    e.statuses.oanda.store(200, Ordering::SeqCst);

    // 16. OANDA: symbols without a token say what to do
    common::write_feeds(st, None);
    let err = providers::get_candles(st, "OANDA:SPX500_USD", "1h", 10.0).await.unwrap_err();
    assert!(err.message.contains("need your own OANDA token"), "{}", err.message);

    // Nothing went to a public host but the local fake.
    assert!(e.fakes.calls().iter().all(|c| ["alpaca", "polygon", "oanda_practice", "oanda_live", "public"].contains(&c.host.as_str())));
}
