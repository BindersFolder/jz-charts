//! Port of reference/test/imports.test.js (9 tests): your own data files. OHLCV bars from a CSV
//! (chart and backtest them on any longer timeframe) and a position signal (+1/0/-1) that the
//! strategy tester and quant checks run exactly as written. Every assertion of the original is kept;
//! the server runs in-process, offline, with data and custom indicators in a temp folder.

use qt_engine::imports as m;
use qt_engine::series::{self, Candle};
use qt_engine::{custom, Config, Running};
use serde_json::{json, Value};
use std::path::PathBuf;
use tokio::sync::OnceCell;

fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

const T0: f64 = 1_791_984_600.0; // Date.UTC(2026, 9, 14, 13, 30) / 1000

/// 1-minute bars the way alpaca-py's DataFrame.to_csv() writes them.
fn minute() -> Vec<Candle> {
    (0..600)
        .map(|i| {
            let i = i as f64;
            let c = 60000.0 + 50.0 * (i / 20.0).sin() + i;
            Candle { time: T0 + i * 60.0, open: c - 3.0, high: c + 10.0, low: c - 10.0, close: c, volume: 1.0 + (i % 7.0) }
        })
        .collect()
}

fn n(x: f64) -> String {
    qt_engine::jsjson::number_to_string(x)
}

/// `new Date(t * 1000).toISOString()`.
fn iso(t: f64) -> String {
    qt_engine::jsval::iso_from_ms(t * 1000.0)
}

fn alpaca_csv() -> String {
    let rows: Vec<String> = minute()
        .iter()
        .map(|b| {
            let t = iso(b.time).replace('T', " ").replace(".000Z", "+00:00");
            format!("BTC/USD,{t},{},{},{},{},{},12,{}", n(b.open), n(b.high), n(b.low), n(b.close), n(b.volume), n(b.close))
        })
        .collect();
    format!("symbol,timestamp,open,high,low,close,volume,trade_count,vwap\n{}", rows.join("\n"))
}

struct Server {
    running: Running,
    base: String,
    _scratch: PathBuf,
}

/// One server for the file, as the original's `before()`; the tests that use it run in order
/// inside one test function (they depend on each other's imports, as in node:test).
static SERVER: OnceCell<Server> = OnceCell::const_new();

async fn server() -> &'static Server {
    SERVER
        .get_or_init(|| async {
            let scratch = std::env::temp_dir().join(format!("qt-imports-{}", uuid::Uuid::new_v4()));
            let running = qt_engine::start(Config::isolated(reference(), &scratch)).await.unwrap();
            let base = format!("http://127.0.0.1:{}", running.port);
            Server { running, base, _scratch: scratch }
        })
        .await
}

async fn get(url: String) -> (u16, Value) {
    let r = reqwest::get(url).await.unwrap();
    let s = r.status().as_u16();
    (s, r.json().await.unwrap())
}

async fn post(url: String, body: String, json_body: bool) -> (u16, Value) {
    let mut req = reqwest::Client::new().post(url).header("x-qt", "1").body(body);
    if json_body {
        req = req.header("Content-Type", "application/json");
    }
    let r = req.send().await.unwrap();
    let s = r.status().as_u16();
    (s, r.json().await.unwrap())
}

fn err_text(e: qt_engine::AppError) -> String {
    e.message
}

#[test]
fn times_iso_with_or_without_a_zone_unix_seconds_or_milliseconds_dotted_dates_with_a_separate_time() {
    let t = 1_791_988_200.0; // Date.UTC(2026, 9, 14, 14, 30) / 1000
    for s in [
        "2026-10-14 14:30:00".to_string(),
        "2026-10-14T14:30:00Z".into(),
        "2026-10-14T14:30:00.000Z".into(),
        "2026-10-14 14:30:00+00:00".into(),
        "2026-10-14T10:30:00-04:00".into(),
        n(t),
        n(t * 1000.0),
    ] {
        assert_eq!(m::parse_time(Some(&s), None), t, "{s}");
    }
    assert_eq!(m::parse_time(Some("2026.10.14"), Some("14:30")), t);
    assert_eq!(m::parse_time(Some("2026-10-14"), None), 1_791_936_000.0);
    assert!(m::parse_time(Some("14/10/2026"), None).is_nan());
}

#[test]
fn an_alpaca_1_minute_export_parses_and_its_timeframe_is_found_from_the_bars() {
    let p = m::parse_bars(&alpaca_csv()).unwrap();
    assert_eq!(p.bars.len(), 600);
    assert_eq!(p.base_seconds, 60.0);
    assert_eq!(p.bars[0], minute()[0]);
}

#[test]
fn headerless_tradingview_style_rows_and_semicolon_metatrader_rows_parse_too() {
    let mn = minute();
    let tv: Vec<String> = mn[..20]
        .iter()
        .map(|b| [b.time, b.open, b.high, b.low, b.close, b.volume].map(n).join(","))
        .collect();
    assert_eq!(m::parse_bars(&tv.join("\n")).unwrap().bars.len(), 20);
    let rows: Vec<String> = mn[..20]
        .iter()
        .map(|b| {
            let d = iso(b.time);
            format!("{};{};{};{};{};{};{}", d[..10].replace('-', "."), &d[11..16], n(b.open), n(b.high), n(b.low), n(b.close), n(b.volume))
        })
        .collect();
    let mt = format!("Date;Time;Open;High;Low;Close;Volume\n{}", rows.join("\n"));
    let p = m::parse_bars(&mt).unwrap();
    assert_eq!(p.bars[5].time, mn[5].time);
}

#[test]
fn a_file_that_cant_be_read_is_refused_with_the_row_and_what_to_change() {
    let e = err_text(m::parse_bars("time,open,high,low,close\n14/10/2026,1,2,0,1\n").unwrap_err());
    assert!(e.contains("Row 2: couldn't read the time \"14/10/2026\". Use a time like"), "{e}");
    let csv = alpaca_csv();
    let re = regex::Regex::new(r"(?m)\nBTC/USD,(.+)$").unwrap();
    let two = re.replace(&csv, "\nETH/USD,$1").into_owned();
    let e = err_text(m::parse_bars(&two).unwrap_err());
    assert!(regex::Regex::new(r"2 symbols .* Import one symbol per file").unwrap().is_match(&e), "{e}");
    let short: Vec<&str> = csv.split('\n').take(5).collect();
    let e = err_text(m::parse_bars(&short.join("\n")).unwrap_err());
    assert!(e.contains("It needs at least 10"), "{e}");
    let e = err_text(m::parse_bars("a,b\n1,2").unwrap_err());
    assert!(e.contains("Couldn't find the time and close columns"), "{e}");
}

#[test]
fn signals_words_or_numbers_only_the_changes_are_kept_anything_else_is_refused() {
    let s = m::parse_signals(
        "time,position\n2026-10-14 13:30,0\n2026-10-14 13:31,1\n2026-10-14 13:32,1\n2026-10-14 13:33,short\n2026-10-14 13:34,flat\n",
    )
    .unwrap();
    assert_eq!(s.rows, 5);
    assert_eq!(s.changes.iter().map(|c| c.1).collect::<Vec<_>>(), vec![0.0, 1.0, -1.0, 0.0]);
    let e = err_text(m::parse_signals("time,position\n2026-10-14 13:30,2\n").unwrap_err());
    assert!(e.contains("Row 2: the position \"2\" isn't one of 1 (long), 0 (flat) or -1 (short)"), "{e}");
}

/// The tests that share the server, in the original's order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_tests_in_order() {
    imported_bars_chart_as_csv_name_on_their_own_timeframe_and_longer_never_shorter().await;
    a_signal_becomes_a_valid_indicator_each_bar_takes_the_position_set_by_its_close().await;
    an_imported_signal_backtests_exactly_as_written_and_the_quant_checks_run_on_it().await;
    a_chart_loads_up_to_max_bars_bars_past_the_old_20000_cap().await;
    let s = server().await;
    s.running.shutdown.trigger();
    std::fs::remove_dir_all(&s._scratch).ok();
}

async fn imported_bars_chart_as_csv_name_on_their_own_timeframe_and_longer_never_shorter() {
    let base = &server().await.base;
    let mn = minute();
    let name = qt_engine::jsval::encode_uri_component("btc 1m (alpaca).csv");
    let (_, r) = post(format!("{base}/api/import/bars?name={name}"), alpaca_csv(), false).await;
    assert_eq!(r["symbol"], "CSV:BTC_1M_ALPACA");
    assert_eq!(r["tf"], "1m");
    assert_eq!(r["bars"], 600);
    let (_, m1) = get(format!("{base}/api/candles?symbol=CSV:BTC_1M_ALPACA&tf=1m&limit=1000")).await;
    assert_eq!(m1["candles"].as_array().unwrap().len(), 600);
    assert!(m1["provider"].as_str().unwrap().contains("Your file BTC_1M_ALPACA.csv"));
    let (_, m5) = get(format!("{base}/api/candles?symbol=CSV:BTC_1M_ALPACA&tf=5m&limit=1000")).await;
    assert_eq!(m5["candles"].as_array().unwrap().len(), 120);
    let five = &mn[..5];
    let want = Candle {
        time: mn[0].time,
        open: mn[0].open,
        high: five.iter().map(|b| b.high).fold(f64::NEG_INFINITY, f64::max),
        low: five.iter().map(|b| b.low).fold(f64::INFINITY, f64::min),
        close: mn[4].close,
        volume: five.iter().map(|b| b.volume).sum(),
    };
    let j = qt_engine::jsjson::stringify;
    assert_eq!(j(&m5["candles"][0]), j(&want.to_value()));
    assert!(m5["notes"][0].as_str().unwrap().contains("built from its 1m bars"));
    let (status, body) = get(format!("{base}/api/candles?symbol=CSV:BTC_1M_ALPACA&tf=30s")).await;
    assert_eq!(status, 400);
    assert!(body["error"].as_str().unwrap().contains("BTC_1M_ALPACA has 1m bars, so it charts at 1m and longer"));
    let (_, list) = get(format!("{base}/api/imports")).await;
    assert!(list.as_array().unwrap().iter().any(|x| x["symbol"] == "CSV:BTC_1M_ALPACA" && x["bars"] == 600));
    let (_, found) = get(format!("{base}/api/search?q=btc_1m")).await;
    assert!(found.as_array().unwrap().iter().any(|x| x["symbol"] == "CSV:BTC_1M_ALPACA"));
}

async fn a_signal_becomes_a_valid_indicator_each_bar_takes_the_position_set_by_its_close() {
    let st = &server().await.running.state;
    let mn = minute();
    let rows: Vec<String> = [(0, 0), (10, 1), (17, -1), (22, 0)].iter().map(|&(k, p)| format!("{},{p}", n(mn[k].time))).collect();
    let s = m::parse_signals(&format!("time,position\n{}", rows.join("\n"))).unwrap();
    // Loading it runs the reference's validateIndicator; a refused file records an error.
    let file = "signal-test-calc.js";
    std::fs::create_dir_all(&st.cfg.custom_dir).unwrap();
    std::fs::write(st.cfg.custom_dir.join(file), m::signal_indicator_source("TEST", &s, Some("test.csv")).unwrap()).unwrap();
    custom::load(st, file).await;
    assert_eq!(st.custom.error_of(file), None);
    let id = custom::id_of(file);
    let bars = &mn[..30];
    let out: Value = serde_json::from_str(&st.js.compute(&id, series::candles_json(bars), None).await.unwrap()).unwrap();
    let pos = &out["position"];
    assert_eq!(pos[9], json!(0));
    assert_eq!(pos[10], json!(1));
    assert_eq!(pos[16], json!(1));
    assert_eq!(pos[17], json!(-1));
    assert_eq!(pos[22], json!(0));
    // 5-minute bars: bar 2 covers minutes 10-14 (long by its close), bar 3 covers 15-19 (short by its close).
    let five = series::resample(bars, "5m").unwrap();
    let out: Value = serde_json::from_str(&st.js.compute(&id, series::candles_json(&five), None).await.unwrap()).unwrap();
    assert_eq!(out["position"], json!([0, 0, 1, -1, 0, 0]));
    std::fs::remove_file(st.cfg.custom_dir.join(file)).ok();
}

async fn an_imported_signal_backtests_exactly_as_written_and_the_quant_checks_run_on_it() {
    let srv = server().await;
    let base = &srv.base;
    let mn = minute();
    // Long from minute 100's close, short from 300's, flat from 450's.
    let rows: Vec<String> = [(0, 0), (100, 1), (300, -1), (450, 0)].iter().map(|&(k, p)| format!("{},{p}", iso(mn[k].time))).collect();
    let csv = format!("time,position\n{}", rows.join("\n"));
    let (_, r) = post(format!("{base}/api/import/signal?name=test%20v10"), csv, false).await;
    assert_eq!(r["id"], "custom:signal-test_v10");
    assert_eq!(r["changes"], 4);
    let mut strategy = r["strategy"].clone();
    strategy["feePct"] = json!(0);
    strategy["slippagePct"] = json!(0);
    let body = json!({ "symbol": "CSV:BTC_1M_ALPACA", "tf": "1m", "limit": 1000, "strategy": strategy, "quantChecks": true });
    let (_, bt) = post(format!("{base}/api/backtest"), qt_engine::jsjson::stringify(&body), true).await;
    let trades: Vec<(String, f64, f64)> = bt["trades"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["side"].as_str().unwrap().to_string(), t["entryTime"].as_f64().unwrap(), t["exitTime"].as_f64().unwrap()))
        .collect();
    assert_eq!(
        trades,
        vec![("long".to_string(), mn[101].time, mn[301].time), ("short".to_string(), mn[301].time, mn[451].time)],
        "fills at the next bar's open after each change"
    );
    assert_eq!(bt["trades"][0]["entryPrice"].as_f64().unwrap(), mn[101].open);
    assert!(bt["quantChecks"]["gates"].as_array().unwrap().iter().any(|g| g["label"] == "Cost stress"));
    let (status, _) = post(format!("{base}/api/import/signal?name=broken"), "time,position\n2026-10-14,9\n".into(), false).await;
    assert_eq!(status, 400);
    assert!(!srv.running.state.cfg.custom_dir.join("signal-broken.js").exists());
}

// From a YouTube comment: "does it allow more than 20000 chart history".
async fn a_chart_loads_up_to_max_bars_bars_past_the_old_20000_cap() {
    let base = &server().await.base;
    assert_eq!(series::MAX_BARS, 50000);
    let rows: Vec<String> = (0..30000)
        .map(|i| {
            let c = 100 + (i % 50);
            format!("{},{c},{},{},{c},1", iso(T0 + i as f64 * 60.0), c + 1, c - 1)
        })
        .collect();
    let csv = format!("time,open,high,low,close,volume\n{}", rows.join("\n"));
    let (_, r) = post(format!("{base}/api/import/bars?name=long-history.csv"), csv, false).await;
    assert_eq!(r["bars"], 30000);
    let sym = qt_engine::jsval::encode_uri_component(r["symbol"].as_str().unwrap());
    let (_, got) = get(format!("{base}/api/candles?symbol={sym}&tf=1m&limit={}", series::MAX_BARS + 5000)).await;
    assert_eq!(got["candles"].as_array().unwrap().len(), 30000);
}
