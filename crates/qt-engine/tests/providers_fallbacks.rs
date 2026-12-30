//! reference/test/providers.test.js, ported: provider fallbacks against a fake network. Every
//! upstream host is a local HTTP server of its own (127.0.0.1, its own port, so the "host down for
//! a minute" rule applies per host as it does per real host), and Deriv is a local WebSocket
//! server. Each case is a real bug found by blocking hosts: Binance blocked made "BTCUSDT"
//! resolve to a US stock, and a firewall that silently drops Binance cost a full timeout on every
//! chart.

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response, Uri};
use hyper_util::rt::TokioIo;
use qt_engine::jsjson::number_to_string as nstr;
use qt_engine::providers::{self, live, live::Hosts};
use qt_engine::series::Candle;
use qt_engine::{AppState, Config};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::net::TcpListener;

// ---------------------------------------------------------------- the fake network

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// Accept, never answer (a firewall that silently drops packets): the client times out.
    Drop,
    /// Close the connection at once (stands in for "fetch failed", ENOTFOUND).
    Refuse,
    /// Answer "blocked" with this status.
    Status(u16),
}

/// What the fake answers for (host name, uri): `Some((status, json body))`, or `None` for 404.
type Handler = Arc<dyn Fn(&str, &Uri) -> Option<(u16, String)> + Send + Sync>;

const NAMES: &[&str] = &["binance1", "binance2", "binance3", "fapi", "bybit", "blofin", "coinbase", "kraken", "yahoo", "nasdaq", "calendar"];

struct Shared {
    mode: Mutex<HashMap<String, Mode>>,
    calls: Mutex<Vec<(String, String)>>,
    handler: Mutex<Handler>,
}

struct Fake {
    ports: HashMap<&'static str, u16>,
    shared: Arc<Shared>,
    deriv_port: u16,
    deriv_sent: Arc<Mutex<Vec<Value>>>,
}

fn query(uri: &Uri) -> HashMap<String, String> {
    url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes()).into_owned().collect()
}

impl Fake {
    async fn start() -> Fake {
        let shared = Arc::new(Shared {
            mode: Mutex::new(HashMap::new()),
            calls: Mutex::new(vec![]),
            handler: Mutex::new(Arc::new(default_handler)),
        });
        let mut ports = HashMap::new();
        for &name in NAMES {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            ports.insert(name, l.local_addr().unwrap().port());
            let shared = shared.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = l.accept().await else { continue };
                    if shared.mode_of(name) == Some(Mode::Refuse) {
                        drop(stream);
                        continue;
                    }
                    let shared = shared.clone();
                    tokio::spawn(async move {
                        let svc = service_fn(move |req: Request<Incoming>| {
                            let shared = shared.clone();
                            async move {
                                let uri = req.uri().clone();
                                shared.calls.lock().unwrap().push((name.to_string(), uri.to_string()));
                                let (status, body) = match shared.mode_of(name) {
                                    Some(Mode::Drop) => std::future::pending::<(u16, String)>().await,
                                    Some(Mode::Status(s)) => (s, "blocked".to_string()),
                                    _ => {
                                        let h = shared.handler.lock().unwrap().clone();
                                        h(name, &uri).unwrap_or((404, "not mocked".into()))
                                    }
                                };
                                let res = Response::builder()
                                    .status(status)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(body)))
                                    .unwrap();
                                Ok::<_, Infallible>(res)
                            }
                        });
                        let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), svc).await;
                    });
                }
            });
        }
        // Deriv's socket: answers active_symbols and candle pages the way the original test's
        // fake WebSocket does.
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let deriv_port = l.local_addr().unwrap().port();
        let deriv_sent = Arc::new(Mutex::new(vec![]));
        let sent = deriv_sent.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = l.accept().await else { continue };
                let sent = sent.clone();
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else { return };
                    while let Some(Ok(msg)) = ws.next().await {
                        let tokio_tungstenite::tungstenite::Message::Text(t) = msg else { continue };
                        let m: Value = serde_json::from_str(t.as_str()).unwrap();
                        sent.lock().unwrap().push(m.clone());
                        let reply = if m.get("active_symbols").is_some() {
                            json!({ "active_symbols": [
                                { "underlying_symbol": "stpRNG", "underlying_symbol_name": "Step Index 100", "market": "synthetic_index" },
                                { "underlying_symbol": "R_75", "underlying_symbol_name": "Volatility 75 Index", "market": "synthetic_index" },
                            ] })
                        } else {
                            let count = m["count"].as_f64().unwrap() as i64;
                            let last = if m["end"] == "latest" { 3600 * 10000 } else { m["end"].as_f64().unwrap() as i64 + 1 - 3600 };
                            let candles: Vec<Value> = (0..count)
                                .map(|i| json!({ "epoch": last - (count - 1 - i) * 3600, "open": 1, "high": 2, "low": 0.5, "close": 1.5 }))
                                .collect();
                            json!({ "candles": candles })
                        };
                        if ws.send(tokio_tungstenite::tungstenite::Message::text(reply.to_string())).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Fake { ports, shared, deriv_port, deriv_sent }
    }

    fn url(&self, name: &str) -> String {
        format!("http://127.0.0.1:{}", self.ports[name])
    }

    fn hosts(&self) -> Hosts {
        Hosts {
            binance: vec![self.url("binance1"), self.url("binance2"), self.url("binance3")],
            binance_futures: self.url("fapi"),
            bybit: self.url("bybit"),
            blofin: self.url("blofin"),
            coinbase: self.url("coinbase"),
            kraken: self.url("kraken"),
            yahoo: self.url("yahoo"),
            nasdaq: self.url("nasdaq"),
            calendar: self.url("calendar"),
            deriv_ws: format!("ws://127.0.0.1:{}/", self.deriv_port),
        }
    }

    fn set_mode(&self, modes: &[(&str, Mode)]) {
        *self.shared.mode.lock().unwrap() = modes.iter().map(|(k, v)| (k.to_string(), *v)).collect();
    }

    fn set_handler(&self, h: Handler) {
        *self.shared.handler.lock().unwrap() = h;
    }

    fn calls(&self) -> Vec<(String, String)> {
        self.shared.calls.lock().unwrap().clone()
    }

    fn clear_calls(&self) {
        self.shared.calls.lock().unwrap().clear();
    }
}

impl Shared {
    fn mode_of(&self, name: &str) -> Option<Mode> {
        let m = self.mode.lock().unwrap();
        m.get(name).or_else(|| m.get("*")).copied()
    }
}

fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

static BTC: std::sync::LazyLock<Vec<Candle>> = std::sync::LazyLock::new(|| {
    let t = std::fs::read_to_string(reference().join("test/fixtures/btc-1d.json")).unwrap();
    serde_json::from_str(&t).unwrap()
});

/// "2026-12-03T10:00:00.000Z" -> seconds.
fn parse_iso(s: &str) -> f64 {
    let n = |a: usize, b: usize| s[a..b].parse::<i64>().unwrap();
    let days = qt_engine::series::days_from_civil(n(0, 4), n(5, 7), n(8, 10));
    (days * 86400 + n(11, 13) * 3600 + n(14, 16) * 60 + n(17, 19)) as f64
}

/// Coinbase answers from the BTC fixture (the original test's global fetch stub).
fn default_handler(name: &str, uri: &Uri) -> Option<(u16, String)> {
    if name != "coinbase" {
        return None;
    }
    let end = parse_iso(query(uri).get("end")?);
    let older: Vec<&Candle> = BTC.iter().filter(|b| b.time < end).collect();
    let rows: Vec<Value> = older[older.len().saturating_sub(300)..]
        .iter()
        .rev()
        .map(|b| json!([b.time, b.low, b.high, b.open, b.close, b.volume]))
        .collect();
    Some((200, Value::Array(rows).to_string()))
}

fn binance_blocked(status: Mode) -> Vec<(&'static str, Mode)> {
    vec![("binance1", status), ("binance2", status), ("binance3", status)]
}

async fn setup(tag: &str) -> (AppState, Fake, PathBuf) {
    let scratch = std::env::temp_dir().join(format!("qt-prov-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&scratch).unwrap();
    let mut cfg = Config::isolated(reference(), &scratch);
    cfg.offline = false;
    cfg.timeout_ms = 300;
    let st = qt_engine::state(cfg).await.unwrap();
    let fake = Fake::start().await;
    live::set_hosts(&st, fake.hosts());
    (st, fake, scratch)
}

fn done(scratch: PathBuf) {
    let _ = std::fs::remove_dir_all(scratch);
}

/// `[time_ms, "open", "high", "low", "close", "1", "volume"]`, the original's kline().
fn kline7(b: &Candle) -> Vec<Value> {
    vec![json!(b.time * 1000.0), json!(nstr(b.open)), json!(nstr(b.high)), json!(nstr(b.low)), json!(nstr(b.close)), json!("1"), json!(nstr(b.volume))]
}

/// `[time_ms, "open", "high", "low", "close", "volume"]`.
fn kline6(b: &Candle) -> Vec<Value> {
    vec![json!(b.time * 1000.0), json!(nstr(b.open)), json!(nstr(b.high)), json!(nstr(b.low)), json!(nstr(b.close)), json!(nstr(b.volume))]
}

fn last_n(n: usize) -> &'static [Candle] {
    &BTC[BTC.len().saturating_sub(n)..]
}

// ---------------------------------------------------------------- the tests

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_binance_blocked_crypto_still_resolves_as_crypto_and_loads_from_coinbase() {
    let (st, fake, scratch) = setup("blocked").await;
    fake.set_mode(&binance_blocked(Mode::Status(451)));
    for s in ["BTCUSDT", "btc", "ETH-USD", "SOL/USDT"] {
        assert_eq!(providers::resolve(&st, s).await.unwrap().exchange, "BINANCE", "{s}");
    }
    assert_eq!(providers::resolve(&st, "AAPL").await.unwrap().exchange, "US");
    let r = providers::get_candles(&st, "BTCUSDT", "1D", 100.0).await.unwrap();
    assert_eq!(r.provider, "Coinbase");
    assert_eq!(r.candles.len(), 100);
    done(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_silently_dropped_host_costs_one_timeout_then_is_skipped() {
    let (st, fake, scratch) = setup("drop").await;
    fake.set_mode(&binance_blocked(Mode::Drop));
    let t = Instant::now();
    let a = providers::get_candles(&st, "BINANCE:ETHUSDT", "1D", 50.0).await.unwrap();
    assert_eq!(a.provider, "Coinbase");
    let ms = t.elapsed().as_millis();
    assert!(ms < 1500, "first fallback took {ms} ms (three hosts should time out together)");
    let t = Instant::now();
    fake.clear_calls();
    let b = providers::get_candles(&st, "BINANCE:SOLUSDT", "1D", 50.0).await.unwrap();
    assert_eq!(b.provider, "Coinbase");
    assert!(t.elapsed().as_millis() < 200, "second chart skips the dead hosts");
    assert!(!fake.calls().iter().any(|(h, _)| h.contains("binance")), "no new Binance calls while it is marked down");
    done(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn network_failures_are_upstream_errors_the_server_answers_502() {
    let (st, fake, scratch) = setup("dns").await;
    fake.set_mode(&[("*", Mode::Refuse)]);
    let e = providers::economic_calendar(&st).await.unwrap_err();
    assert!(e.upstream, "{e:?}");
    assert_eq!(e.http_status(), 502);
    done(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_chart_note_for_a_fallback_is_plain_words_no_hostnames_or_http_codes() {
    // A Skool member saw "Using Kraken (Yahoo: query1.finance.yahoo.com returned HTTP 429)" on a chart and had to ask what it meant.
    let (st, fake, scratch) = setup("notes").await;
    fake.set_mode(&binance_blocked(Mode::Status(451)));
    let r = providers::get_candles(&st, "BTCUSDT", "1D", 100.0).await.unwrap();
    let text = r.notes.join(" ");
    assert!(text.contains("Binance isn't answering right now, so this chart uses Coinbase."), "{text}");
    assert!(!regex::Regex::new(r"HTTP|\.com|returned").unwrap().is_match(&text), "{text}");
    done(scratch);
}

#[test]
fn kraken_pairs_are_keyed_by_the_names_everyone_else_uses_valued_by_krakens_own() {
    let m = live::kraken_pair_map(&json!({
        "XXBTZUSD": { "altname": "XBTUSD", "wsname": "XBT/USD", "status": "online" },
        "XDGUSD": { "altname": "XDGUSD", "wsname": "XDG/USD", "status": "online" },
        "SOLUSD": { "altname": "SOLUSD", "wsname": "SOL/USD", "status": "online" },
        "OLDUSD": { "altname": "OLDUSD", "wsname": "OLD/USD", "status": "delisted" },
    }));
    assert_eq!(m.get("BTCUSD").map(String::as_str), Some("XBTUSD"));
    assert_eq!(m.get("DOGEUSD").map(String::as_str), Some("XDGUSD"));
    assert_eq!(m.get("SOLUSD").map(String::as_str), Some("SOLUSD"));
    assert!(!m.contains_key("OLDUSD"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gold_falls_back_to_paxg_when_yahoos_bars_stop_while_its_price_keeps_moving() {
    // A YouTube viewer saw gold 9 hours behind on US Thanksgiving: Yahoo's GC=F bars stopped at
    // 04:58 UTC while its last trade was 14:24 UTC.
    let (st, fake, scratch) = setup("stale").await;
    let now = (qt_engine::jsval::now_ms() / 1000.0).floor() as i64;
    let last = now - 9 * 3600;
    let yahoo = json!({ "chart": { "result": [{
        "meta": { "regularMarketTime": now - 60, "gmtoffset": 0, "currentTradingPeriod": { "regular": { "start": last - 3540 } } },
        "timestamp": [last - 120, last - 60, last],
        "indicators": { "quote": [{ "open": [1, 2, 3], "high": [1, 2, 3], "low": [1, 2, 3], "close": [1, 2, 3], "volume": [0, 0, 0] }] },
    }] } })
    .to_string();
    fake.set_mode(&binance_blocked(Mode::Status(451)));
    fake.clear_calls();
    fake.set_handler(Arc::new(move |name, uri| if name == "yahoo" { Some((200, yahoo.clone())) } else { default_handler(name, uri) }));
    let r = providers::get_candles(&st, "XAUUSD", "1m", 50.0).await.unwrap();
    assert!(fake.calls().iter().any(|(h, _)| h == "yahoo"), "Yahoo was asked first");
    assert_eq!(r.provider, "Coinbase");
    assert!(r.notes.iter().any(|n| n.contains("PAXG")), "{}", r.notes.join(" "));
    done(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn xauusd_charts_gold_and_falls_back_to_paxg_when_yahoo_is_down() {
    let (st, fake, scratch) = setup("gold").await;
    fake.set_mode(&[("yahoo", Mode::Status(429))]);
    for s in ["XAUUSD", "xau/usd", "FX:XAUUSD"] {
        assert_eq!(providers::resolve(&st, s).await.unwrap().id, "FX:XAUUSD", "{s}");
    }
    assert_eq!(providers::resolve(&st, "XAGUSD").await.unwrap().id, "FX:XAGUSD");
    assert_eq!(providers::resolve(&st, "GOLD").await.unwrap().exchange, "US", "Barrick's ticker stays a stock");
    for s in ["^FTSE", "YAHOO:^FTSE"] {
        assert_eq!(providers::resolve(&st, s).await.unwrap().id, "YAHOO:^FTSE", "{s}");
    }
    fake.clear_calls();
    let r = providers::get_candles(&st, "XAUUSD", "1D", 50.0).await;
    assert!(
        fake.calls().iter().any(|(h, _)| h.contains("binance") || h.contains("coinbase")),
        "gold tries the PAXG token feeds after Yahoo"
    );
    if let Ok(r) = r {
        assert!(r.notes.iter().any(|n| n.contains("PAXG")));
    }
    done(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bybit_and_blofin_perpetuals_chart_that_exchanges_own_feed() {
    // A YouTube comment: "Bybit perpetual are not an option, or BloFin perpetual?"
    let (st, fake, scratch) = setup("bybit").await;
    for (typed, id) in [
        ("BYBIT:BTCUSDT.P", "BYBIT:BTCUSDT.P"),
        ("bybit:eth.p", "BYBIT:ETHUSDT.P"),
        ("BLOFIN:SOLUSDT.P", "BLOFIN:SOLUSDT.P"),
        ("blofin:btcperp", "BLOFIN:BTCUSDT.P"),
    ] {
        assert_eq!(providers::resolve(&st, typed).await.unwrap().id, id, "{typed}");
    }
    assert_eq!(providers::kind_of("BLOFIN:BTCUSDT.P"), "crypto");
    fake.clear_calls();
    fake.set_handler(Arc::new(|name, uri| {
        let q = query(uri);
        match name {
            "bybit" => {
                let list: Vec<Value> = last_n(60).iter().rev().map(|b| Value::Array(kline7(b).into_iter().enumerate().filter(|(i, _)| *i != 5).map(|(_, v)| v).collect())).collect();
                Some((200, json!({ "retCode": 0, "result": { "list": list } }).to_string()))
            }
            "blofin" => {
                let after = q.get("after").map(|a| a.parse::<f64>().unwrap_or(f64::INFINITY)).filter(|a| *a != 0.0).unwrap_or(f64::INFINITY);
                let older: Vec<&Candle> = BTC.iter().filter(|b| b.time * 1000.0 < after).collect();
                let n: usize = q["limit"].parse::<f64>().unwrap() as usize;
                let data: Vec<Value> = older[older.len().saturating_sub(n)..].iter().rev().map(|b| Value::Array(kline7(b))).collect();
                Some((200, json!({ "code": "0", "msg": "success", "data": data }).to_string()))
            }
            _ => default_handler(name, uri),
        }
    }));
    let y = providers::get_candles(&st, "BYBIT:ETHUSDT.P", "1D", 50.0).await.unwrap();
    assert_eq!(y.provider, "Bybit");
    assert_eq!(y.candles.len(), 50);
    let b = providers::get_candles(&st, "BLOFIN:SOLUSDT.P", "1D", 50.0).await.unwrap();
    assert_eq!(b.provider, "BloFin");
    assert_eq!(b.candles.len(), 50);
    assert_eq!(b.candles.last(), BTC.last());
    let calls = fake.calls();
    for (h, u) in &calls {
        if h == "bybit" {
            assert_eq!(query(&u.parse().unwrap()).get("symbol").map(String::as_str), Some("ETHUSDT"));
        }
        if h == "blofin" {
            assert_eq!(query(&u.parse().unwrap()).get("instId").map(String::as_str), Some("SOL-USDT"));
        }
    }
    assert!(!calls.iter().any(|(h, _)| h == "fapi"), "an exchange prefix never falls back to Binance");
    done(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crypto_perpetual_futures_chart_binance_futures_then_bybit_where_binance_futures_is_blocked() {
    // A YouTube comment: "only spot trading is available in the list, and futures are not there".
    let (st, fake, scratch) = setup("perps").await;
    for (typed, id) in [
        ("BTCUSDT.P", "BINANCE:BTCUSDT.P"),
        ("btc.p", "BINANCE:BTCUSDT.P"),
        ("ETHPERP", "BINANCE:ETHUSDT.P"),
        ("BINANCE:SOLUSDT.P", "BINANCE:SOLUSDT.P"),
    ] {
        assert_eq!(providers::resolve(&st, typed).await.unwrap().id, id, "{typed}");
    }
    fake.set_handler(Arc::new(|name, uri| {
        let q = query(uri);
        match name {
            "fapi" => {
                let n: usize = q["limit"].parse::<f64>().unwrap() as usize;
                Some((200, Value::Array(last_n(n).iter().map(|b| Value::Array(kline6(b))).collect()).to_string()))
            }
            "bybit" => {
                let list: Vec<Value> = last_n(60).iter().rev().map(|b| Value::Array(kline6(b))).collect();
                Some((200, json!({ "retCode": 0, "result": { "list": list } }).to_string()))
            }
            _ => default_handler(name, uri),
        }
    }));
    fake.set_mode(&[]);
    fake.clear_calls();
    let a = providers::get_candles(&st, "BTCUSDT.P", "1D", 50.0).await.unwrap();
    assert_eq!(a.provider, "Binance futures");
    assert_eq!(a.candles.len(), 50);
    for (h, u) in fake.calls() {
        if h == "fapi" {
            assert_eq!(query(&u.parse().unwrap()).get("symbol").map(String::as_str), Some("BTCUSDT"));
        }
    }
    fake.set_mode(&[("fapi", Mode::Status(451))]);
    fake.clear_calls();
    let b = providers::get_candles(&st, "BINANCE:BTCUSDT.P", "1W", 5.0).await.unwrap();
    assert_eq!(b.provider, "Bybit");
    assert!(b.notes.join(" ").contains("Binance futures isn't answering right now, so this chart uses Bybit."), "{:?}", b.notes);
    for (h, u) in fake.calls() {
        if h == "bybit" {
            assert_eq!(query(&u.parse().unwrap()).get("category").map(String::as_str), Some("linear"));
        }
    }
    done(scratch);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deriv_synthetic_indices_resolve_to_deriv_and_page_back_2000_candles_at_a_time() {
    let (st, fake, scratch) = setup("deriv").await;
    for s in ["R_75", "1hz100v", "BOOM1000", "deriv:stpRNG"] {
        assert_eq!(providers::resolve(&st, s).await.unwrap().exchange, "DERIV", "{s}");
    }
    let r = providers::get_candles(&st, "STPRNG", "1h", 4500.0).await.unwrap();
    assert_eq!(r.provider, "Deriv");
    assert_eq!(r.candles.len(), 4500);
    assert!(r.candles.windows(2).all(|w| w[1].time - w[0].time == 3600.0), "pages join without gaps or repeats");
    let pages: Vec<Value> = fake.deriv_sent.lock().unwrap().iter().filter(|m| m.get("ticks_history").is_some()).cloned().collect();
    assert_eq!(pages.iter().map(|m| m["count"].as_f64().unwrap()).collect::<Vec<_>>(), vec![2000.0, 2000.0, 500.0]);
    assert_eq!(pages[0]["ticks_history"], "stpRNG", "Deriv's own mixed-case name is sent");
    let hits = providers::search(&st, Some("vol 75")).await.unwrap();
    assert_eq!(hits[0]["symbol"], "DERIV:R_75");
    done(scratch);
}

#[test]
fn india_screener_reads_yahoo_spark_quotes_for_the_nse_list() {
    // Asked for twice on YouTube, Nov 2026.
    let list = live::nse_tickers();
    assert!(list.len() >= 100);
    assert!(list.iter().any(|(t, s)| t == "RELIANCE" && s == "Energy"));
    let rows = live::parse_spark(&json!({
        "spark": { "result": [
            { "symbol": "INFY.NS", "response": [{ "meta": { "regularMarketPrice": 1130, "regularMarketChangePercent": 2.41, "regularMarketVolume": 14495556, "longName": "Infosys Limited" } }] },
            { "symbol": "GONE.NS", "response": [{ "meta": {} }] },
        ] },
    }));
    assert_eq!(
        Value::Array(rows),
        json!([{ "yahoo": "INFY.NS", "name": "Infosys Limited", "price": 1130, "changePct": 2.41, "volume": 14495556 }])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn m_and_m_ns_is_a_symbol_but_ampersand_stays_out_of_other_tickers() {
    let (st, _fake, scratch) = setup("amp").await;
    assert_eq!(providers::resolve(&st, "YAHOO:M&M.NS").await.unwrap().id, "YAHOO:M&M.NS");
    assert!(providers::resolve(&st, "US:A&B").await.is_err());
    done(scratch);
}

#[test]
fn yahoos_forming_intraday_bar_keeps_its_bars_open_time_so_live_updates_land_on_it() {
    // Yahoo stamps the last 1m bar with the latest trade time (seen 25 Nov 2026: ...371, ...392),
    // so every poll looked like a new candle and the chart only caught up on refresh.
    let start = 1795617000i64; // 9:30 ET
    let j = |ts: [i64; 3]| {
        json!({ "chart": { "result": [{
            "meta": { "currentTradingPeriod": { "regular": { "start": start } } },
            "timestamp": ts,
            "indicators": { "quote": [{ "open": [1, 2, 3], "high": [1, 2, 3], "low": [1, 2, 3], "close": [1, 2, 3], "volume": [1, 1, 1] }] },
        }] } })
    };
    let m = live::parse_yahoo(&j([start, start + 60, start + 131]), "1m").unwrap();
    assert_eq!(m.iter().map(|b| b.time as i64).collect::<Vec<_>>(), vec![start, start + 60, start + 120]);
    let h = live::parse_yahoo(&j([start, start + 3600, start + 4000]), "1h").unwrap();
    assert_eq!(h.iter().map(|b| (b.time as i64, b.close)).collect::<Vec<_>>(), vec![(start, 1.0), (start + 3600, 3.0)]);
}

/// Yahoo's null highs and lows, against the original (tests/gen/yahoo-nulls-vectors.mjs): kept as
/// null on Yahoo's own timeframe, read as 0 by Math.max / Math.min when merged into a larger one.
#[test]
fn yahoo_null_highs_and_lows_match_node() {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/yahoo-nulls.json");
    let cases: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    let mut n = 0;
    for c in cases.as_array().unwrap() {
        let base = c["base"].as_str().unwrap();
        for (tf, want) in c["results"].as_object().unwrap() {
            let bars = live::yahoo_chart_bars(&c["payload"], base, tf).unwrap();
            let got = qt_engine::jsjson::stringify(&qt_engine::series::candles_value(&bars));
            assert_eq!(got, want.as_str().unwrap(), "{} {base} -> {tf}", c["name"]);
            n += 1;
        }
    }
    assert!(n >= 70, "{n} cases");
}

/// Bars straight from Coinbase keep Coinbase's key order in the answer, as the original's objects
/// do (`{ time: r[0], low: r[1], high: r[2], open: r[3], close: r[4], volume: r[5] }`); resampled
/// ones (any timeframe that isn't Coinbase's own) and other sources use the usual order.
#[test]
fn coinbase_bars_keep_coinbases_key_order() {
    let set = |provider: &str, tf: &str| providers::CandleSet {
        symbol: "COINBASE:BTC-USD".into(),
        tf: tf.into(),
        provider: provider.into(),
        candles: vec![Candle { time: 60.0, open: 1.0, high: 2.0, low: 0.5, close: 1.5, volume: 3.0 }],
        notes: vec![],
    };
    let keys = |s: providers::CandleSet| s.to_value()["candles"][0].as_object().unwrap().keys().cloned().collect::<Vec<_>>().join(",");
    for tf in ["1m", "5m", "15m", "1h", "6h", "1D"] {
        assert_eq!(keys(set("Coinbase", tf)), "time,low,high,open,close,volume", "{tf}");
    }
    for tf in ["4h", "1W", "3m", "60m"] {
        assert_eq!(keys(set("Coinbase", tf)), "time,open,high,low,close,volume", "{tf}");
    }
    assert_eq!(keys(set("Binance", "1h")), "time,open,high,low,close,volume");
}
