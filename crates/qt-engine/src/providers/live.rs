//! The network side of market data (providers.js without `QT_OFFLINE`): Binance (+ mirrors,
//! futures), Bybit, BloFin, Coinbase, Kraken, Deriv (WebSocket), Yahoo, Nasdaq, the economic
//! calendar, and your own keys via `crate::feeds` chains.
//!
//! Files: this one (the [`Source`] impl, the candle chain and its notes, quotes, search, spread,
//! calendar, probes), `live/crypto.rs` (Binance, perps, Bybit, BloFin, Coinbase, Kraken, crypto
//! screener), `live/yahoo.rs` (Yahoo charts, India screener), `live/nasdaq.rs` (US stocks,
//! screener, live quotes), `live/deriv.rs` (Deriv's socket).
//!
//! Every upstream base URL lives in [`Hosts`] (defaults: the real hosts), so tests can point the
//! whole live side at local fakes with [`set_hosts`].
//!
//! The reference has no Yahoo crumb/cookie handling (it uses a bare User-Agent, which Yahoo
//! answers without one); its Yahoo rest is the "429 -> Yahoo down for 10 minutes" rule, ported here.

mod crypto;
pub(crate) use crypto::coinbase_bars_pass_through;
mod deriv;
mod nasdaq;
mod yahoo;

pub use crypto::kraken_pair_map;
pub use deriv::parse_deriv;
pub use nasdaq::{nasdaq_num, ny_wall_to_utc};
pub use yahoo::{nse_tickers, parse_spark, parse_yahoo, yahoo_chart_bars};

use super::{CandleSet, Chain, ChainLink, DerivMap, Probe, Resolved, Source, SymbolMap};
use crate::error::{AppError, Result};
use crate::jsjson;
use crate::jsval;
use crate::series::{self, Candle};
use crate::state::AppState;
use futures_util::future::BoxFuture;
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

/// Base URLs of every public source (no trailing slash). Defaults are the reference's hosts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosts {
    /// Binance spot, then its market-data mirror, then Binance.US (`BINANCE_HOSTS`).
    pub binance: Vec<String>,
    pub binance_futures: String,
    pub bybit: String,
    pub blofin: String,
    pub coinbase: String,
    pub kraken: String,
    pub yahoo: String,
    pub nasdaq: String,
    /// Forex Factory's weekly calendar feed.
    pub calendar: String,
    /// Deriv's public market-data socket (a full ws:// or wss:// URL).
    pub deriv_ws: String,
}

impl Default for Hosts {
    fn default() -> Self {
        Hosts {
            binance: vec![
                "https://api.binance.com".into(),
                "https://data-api.binance.vision".into(),
                "https://api.binance.us".into(),
            ],
            binance_futures: "https://fapi.binance.com".into(),
            bybit: "https://api.bybit.com".into(),
            blofin: "https://openapi.blofin.com".into(),
            coinbase: "https://api.exchange.coinbase.com".into(),
            kraken: "https://api.kraken.com".into(),
            yahoo: "https://query1.finance.yahoo.com".into(),
            nasdaq: "https://api.nasdaq.com".into(),
            calendar: "https://nfs.faireconomy.media".into(),
            deriv_ws: "wss://api.derivws.com/trading/v1/options/ws/public".into(),
        }
    }
}

/// The live source's own state (lives in `st.providers.live`): what providers.js keeps in
/// module-level variables.
pub struct LiveState {
    hosts: RwLock<Arc<Hosts>>,
    /// `binanceHostIdx`, `binanceKnownGood`.
    binance_host_idx: AtomicUsize,
    binance_known_good: AtomicBool,
    /// `binanceSymbols`: the last good symbol map.
    binance_symbols: Mutex<Option<Arc<SymbolMap>>>,
    /// `usTickers`: set once, kept for the life of the server (an empty set too).
    us_tickers: Mutex<Option<Arc<HashSet<String>>>>,
    /// `nqClass`: the Nasdaq asset class that answered for a ticker.
    nq_class: Mutex<HashMap<String, String>>,
}

impl Default for LiveState {
    fn default() -> Self {
        LiveState {
            hosts: RwLock::new(Arc::new(Hosts::default())),
            binance_host_idx: AtomicUsize::new(0),
            binance_known_good: AtomicBool::new(false),
            binance_symbols: Mutex::new(None),
            us_tickers: Mutex::new(None),
            nq_class: Mutex::new(HashMap::new()),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Points the live source at other base URLs (tests use local fakes).
pub fn set_hosts(st: &AppState, hosts: Hosts) {
    *st.providers.live.hosts.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(hosts);
}

/// The base URLs in use.
pub fn hosts(st: &AppState) -> Arc<Hosts> {
    st.providers.live.hosts.read().unwrap_or_else(|e| e.into_inner()).clone()
}

// ---------------------------------------------------------------- small JS helpers

/// `Number(v)` / unary `+v` (`undefined` is `None`).
pub(crate) fn jnum(v: Option<&Value>) -> f64 {
    jsval::to_number(v)
}

/// `String(x)` for a number.
pub(crate) fn nstr(x: f64) -> String {
    jsjson::number_to_string(x)
}

/// `Math.round(x)`.
pub(crate) fn js_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let f = x.floor();
    if x - f >= 0.5 {
        f + 1.0
    } else {
        f
    }
}

/// `encodeURIComponent`.
pub(crate) fn enc(s: &str) -> String {
    jsval::encode_uri_component(s)
}

/// `a || b` over JSON values (`undefined` is `None`).
pub(crate) fn or_val<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    if jsval::truthy(a) {
        a
    } else {
        b
    }
}

/// A plain `new Error(message)` (answered 500).
pub(crate) fn plain(message: impl Into<String>) -> AppError {
    AppError::internal(message)
}

/// `e.status === 429` on a getJson error.
pub(crate) fn is_429(e: &AppError) -> bool {
    e.upstream && e.status == 429
}

/// A getJson error that carries the provider's HTTP status (`e.status` set in the reference).
pub(crate) fn has_http_status(e: &AppError) -> bool {
    e.upstream && e.message.contains(" returned HTTP ")
}

/// `yahooDownUntil = Date.now() + 10 * 60e3`.
pub(crate) fn rest_yahoo(st: &AppState) {
    super::set_yahoo_down_until(st, jsval::now_ms() + 10.0 * 60e3);
}

/// `base === tf ? out.slice(-limit) : resample(out, tf).slice(-limit)`.
pub(crate) fn finish(out: Vec<Candle>, base: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    let v = if base == tf { out } else { series::resample(&out, tf).map_err(plain)? };
    let s = jsval::tail_start(v.len(), limit);
    Ok(v[s..].to_vec())
}

/// `nativeBase(tf, natives)` or `new Error("<who> can't build a <tf> chart")`.
pub(crate) fn base_for(tf: &str, natives: &[&str], who: &str) -> Result<String> {
    series::native_base(tf, natives).map_err(plain)?.ok_or_else(|| plain(format!("{who} can't build a {tf} chart")))
}

/// `Math.max(1, Math.round(parseTf(tf).seconds / baseSeconds))`.
pub(crate) fn ratio(tf: &str, base_seconds: f64) -> Result<f64> {
    let s = series::parse_tf(tf).map_err(plain)?.seconds;
    Ok(jsval::max(1.0, js_round(s / base_seconds)))
}

pub(crate) fn tf_seconds(tf: &str) -> Result<f64> {
    Ok(series::parse_tf(tf).map_err(plain)?.seconds)
}

fn link<F, Fut>(name: impl Into<String>, f: F) -> ChainLink
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<Vec<Candle>>> + Send + 'static,
{
    (name.into(), Box::new(move || Box::pin(f())))
}

// ---------------------------------------------------------------- the candle chain

static CRYPTO_PARTS: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"^(.+?)(USDT|USDC|FDUSD|USD|BTC|ETH|EUR|BNB)$").unwrap());

/// `cryptoParts(ticker)`.
fn crypto_parts(t: &str) -> (String, String) {
    match CRYPTO_PARTS.captures(t) {
        Some(m) => (m[1].to_string(), m[2].to_string()),
        None => (t.to_string(), "USDT".into()),
    }
}

/// `krakenAsset(a)`.
fn kraken_asset(a: &str) -> &str {
    if a == "BTC" {
        "XBT"
    } else {
        a
    }
}

/// The body of `getCandles`' `cached(...)`: pick the chain, run it, write the notes.
async fn build_candles(st: AppState, sym: Resolved, tf: String, limit: f64) -> Result<CandleSet> {
    let t = sym.ticker.clone();
    let ex = sym.exchange.as_str();
    let intraday = series::is_intraday(&tf).map_err(AppError::bad_request)?;
    let (s, tf2) = (st.clone(), tf.clone());
    let mut chain: Chain;
    macro_rules! go {
        ($name:expr, |$st:ident, $tf:ident| $body:expr) => {{
            let ($st, $tf) = (s.clone(), tf2.clone());
            link($name, move || async move { $body })
        }};
    }
    let metal = super::symbols::metal(&t);
    if ex == "BINANCE" && t.ends_with(".P") {
        let pair = t[..t.len() - 2].to_string();
        let p2 = pair.clone();
        chain = vec![
            go!("Binance futures", |st, tf| crypto::binance_candles(&st, &pair, &tf, limit, true).await),
            go!("Bybit", |st, tf| crypto::bybit_candles(&st, &p2, &tf, limit).await),
        ];
    } else if ex == "BYBIT" && t.ends_with(".P") {
        let pair = t[..t.len() - 2].to_string();
        chain = vec![go!("Bybit", |st, tf| crypto::bybit_candles(&st, &pair, &tf, limit).await)];
    } else if ex == "BLOFIN" && t.ends_with(".P") {
        let pair = t[..t.len() - 2].to_string();
        chain = vec![go!("BloFin", |st, tf| crypto::blofin_candles(&st, &pair, &tf, limit).await)];
    } else if ex == "BINANCE" {
        let (base, quote) = crypto_parts(&t);
        let usd_quote = ["USDT", "USDC", "FDUSD", "USD"].contains(&quote.as_str());
        let t1 = t.clone();
        chain = vec![go!("Binance", |st, tf| crypto::binance_candles(&st, &t1, &tf, limit, false).await)];
        if usd_quote {
            let cb = format!("{base}-USD");
            let kr = format!("{}USD", kraken_asset(&base));
            chain.push(go!("Coinbase", |st, tf| crypto::coinbase_candles(&st, &cb, &tf, limit).await));
            chain.push(go!("Kraken", |st, tf| crypto::kraken_candles(&st, &kr, &tf, limit).await));
        }
    } else if ex == "COINBASE" {
        let t1 = t.clone();
        chain = vec![go!("Coinbase", |st, tf| crypto::coinbase_candles(&st, &t1, &tf, limit).await)];
    } else if ex == "KRAKEN" {
        let t1 = t.clone();
        chain = vec![go!("Kraken", |st, tf| crypto::kraken_candles(&st, &t1, &tf, limit).await)];
    } else if ex == "DERIV" {
        let t1 = t.clone();
        chain = vec![go!("Deriv", |st, tf| deriv::deriv_candles(&st, &t1, &tf, limit).await)];
    } else if ex == "FX" && metal.is_some() {
        let m = metal.unwrap();
        chain = crate::feeds::fx_chain(&st, &t, &tf, limit);
        chain.push(go!("Yahoo", |st, tf| yahoo::yahoo_candles(&st, m.yahoo, &tf, limit, true).await));
        if let Some(token) = m.token {
            let (b, c) = (format!("{token}USDT"), format!("{token}-USD"));
            chain.push(go!("Binance", |st, tf| crypto::binance_candles(&st, &b, &tf, limit, false).await));
            chain.push(go!("Coinbase", |st, tf| crypto::coinbase_candles(&st, &c, &tf, limit).await));
        }
    } else if ex == "FX" {
        chain = crate::feeds::fx_chain(&st, &t, &tf, limit);
        let (y, k) = (format!("{t}=X"), t.clone());
        chain.push(go!("Yahoo", |st, tf| yahoo::yahoo_candles(&st, &y, &tf, limit, false).await));
        chain.push(go!("Kraken", |st, tf| crypto::kraken_candles(&st, &k, &tf, limit).await));
    } else if ex == "OANDA" {
        if !crate::feeds::has_oanda(&st) {
            return Err(AppError::bad_request(
                "OANDA symbols need your own OANDA token in data/feeds.json. See the README's own data feed section.",
            ));
        }
        let t1 = t.clone();
        chain = vec![go!("OANDA", |st, tf| crate::feeds::oanda_candles(&st, &t1, &tf, limit).await)];
    } else if ex == "CME" && super::symbols::future(t.strip_suffix("1!").unwrap_or(&t)).is_some() {
        let root = t.strip_suffix("1!").unwrap_or(&t).to_string();
        let f = super::symbols::future(&root).unwrap();
        chain = crate::feeds::futures_chain(&st, &root, &tf, limit);
        chain.push(go!("Yahoo (delayed)", |st, tf| yahoo::yahoo_candles(&st, f.yahoo, &tf, limit, false).await));
    } else if ex == "US" {
        // Your own keys (data/feeds.json) go first; the public sources stay behind them.
        chain = crate::feeds::stock_chain(&st, &t, &tf, limit);
        let (t1, t2) = (t.clone(), t.clone());
        let y = go!("Yahoo", |st, tf| yahoo::yahoo_candles(&st, &t1, &tf, limit, false).await);
        let n = go!("Nasdaq", |st, tf| nasdaq::nasdaq_candles(&st, &t2, &tf, limit).await);
        if intraday {
            chain.push(y);
            chain.push(n);
        } else {
            chain.push(n);
            chain.push(y);
        }
    } else {
        let t1 = t.clone();
        chain = vec![go!("Yahoo", |st, tf| yahoo::yahoo_candles(&st, &t1, &tf, limit, false).await)];
    }
    let (candles, provider, fallbacks) = super::try_chain(chain).await?;
    let mut notes: Vec<String> = vec![];
    // Plain words on the chart; the technical reason stays in the server log and /api/health.
    for f in fallbacks.iter().filter(|f| crate::feeds::is_key_provider(f)) {
        // String(f).replace(/^[^:]*:\s*/, "")
        let why = f.find(':').map(|i| f[i + 1..].trim_start_matches(jsval::JS_WS)).unwrap_or(f.as_str());
        let mut cs = why.chars();
        let first = cs.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
        notes.push(format!("{first}{}, so this chart uses {provider}.", cs.as_str()));
    }
    let public: Vec<&String> = fallbacks.iter().filter(|f| !crate::feeds::is_key_provider(f)).collect();
    if !public.is_empty() {
        let mut busy: Vec<String> = vec![];
        for f in public {
            let name = jsval::trim(f.split(':').next().unwrap_or("")).to_string();
            if !busy.contains(&name) {
                busy.push(name);
            }
        }
        notes.push(format!("{} isn't answering right now, so this chart uses {provider}.", busy.join(" and ")));
    }
    if provider == "Yahoo (delayed)" {
        notes.push("Delayed about 10 minutes, because CME charges for live futures data. Your own Polygon futures key in data/feeds.json makes it live.".into());
    }
    if ex == "CME" && provider.starts_with("Polygon ") {
        notes.push(format!(
            "Front contract {} from your Polygon key, not joined to older contracts. Whether it's live depends on your Polygon futures plan.",
            &provider[8..]
        ));
    }
    if provider == "Alpaca (IEX)" {
        notes.push("Live from your Alpaca key on the free IEX feed: prices are live, volume counts IEX trades only.".into());
    }
    if provider == "OANDA" {
        notes.push("OANDA's own prices from your token, not exchange data: volume counts price changes, not contracts or shares.".into());
    }
    if let Some(m) = metal {
        if provider != "Yahoo" && provider != "OANDA" {
            notes.push(format!(
                "This chart follows {}, a token backed by real gold, until Yahoo's gold feed is back.",
                m.token.unwrap_or("undefined")
            ));
        }
    }
    if ex == "US" && provider == "Nasdaq" && intraday {
        notes.push("Free intraday stock data covers today only and has no volume per bar. Older bars and volume appear when Yahoo is back.".into());
    }
    if provider == "Kraken" {
        notes.push("Kraken's free feed shows the last 720 bars.".into());
    }
    Ok(CandleSet { symbol: sym.id, tf, provider, candles, notes })
}

// ---------------------------------------------------------------- the rest of the public API

/// The fast paths of `getQuotes`: Binance's 24h tickers, then Nasdaq's live quotes.
async fn fast_quotes(st: AppState, resolved: Vec<Resolved>) -> IndexMap<String, Value> {
    let mut out: IndexMap<String, Value> = IndexMap::new();
    let mut binance: Vec<String> =
        resolved.iter().filter(|r| r.exchange == "BINANCE" && !r.ticker.ends_with(".P")).map(|r| r.ticker.clone()).collect();
    if !binance.is_empty() {
        binance.sort();
        let list = Value::Array(binance.iter().map(|s| Value::String(s.clone())).collect());
        let p = format!("/api/v3/ticker/24hr?symbols={}", enc(&jsjson::stringify(&list)));
        let s2 = st.clone();
        let got = st
            .net
            .cached(&format!("binance:24h:{}", binance.join(",")), Duration::from_millis(3000), async move {
                crypto::binance_get(&s2, &p).await
            })
            .await;
        if let Ok(Value::Array(rows)) = got {
            for r in rows {
                out.insert(
                    format!("BINANCE:{}", jsval::to_string(r.get("symbol"))),
                    json!({
                        "price": jsjson::num(jnum(r.get("lastPrice"))),
                        "changePct": jsjson::num(jnum(r.get("priceChangePercent"))),
                        "volume": jsjson::num(jnum(r.get("quoteVolume"))),
                    }),
                );
            }
        }
    }
    let us: Vec<&Resolved> = resolved.iter().filter(|r| r.exchange == "US").collect();
    if !us.is_empty() {
        let tickers: Vec<String> = us.iter().map(|r| r.ticker.clone()).collect();
        if let Ok(live) = nasdaq::nasdaq_live_quotes(&st, &tickers, None).await {
            for r in us {
                if let Some(v) = live.get(&r.ticker) {
                    out.insert(r.id.clone(), v.clone());
                }
            }
        }
    }
    out
}

/// The network part of `search(q)`: Nasdaq's autocomplete, then Yahoo's search.
async fn remote_search(st: AppState, q: String) -> Vec<Value> {
    let h = hosts(&st);
    let nq_url = format!("{}/api/autocomplete/slookup/10?search={}", h.nasdaq, enc(&q));
    let nq = async {
        let Ok(j) = st.net.get_json(&nq_url, crate::net::NQ_HEADERS).await else { return vec![] };
        let Some(rows) = j.get("data").filter(|d| jsval::truthy(Some(d))).and_then(|d| d.as_array()) else { return vec![] };
        rows.iter()
            .map(|r| {
                let mut m = Map::new();
                m.insert("symbol".into(), Value::String(format!("US:{}", jsval::to_string(r.get("symbol")))));
                if let Some(n) = r.get("name") {
                    m.insert("name".into(), n.clone());
                }
                let kind = or_val(or_val(r.get("asset"), r.get("subCategory")), None);
                let kind = if jsval::truthy(kind) { jsval::to_string(kind) } else { "stock".into() };
                m.insert("type".into(), Value::String(kind.to_lowercase()));
                let ex = or_val(r.get("exchange"), None);
                m.insert("exchange".into(), if jsval::truthy(ex) { ex.unwrap().clone() } else { json!("US") });
                Value::Object(m)
            })
            .collect::<Vec<_>>()
    };
    let yq_url = format!("{}/v1/finance/search?q={}&quotesCount=8&newsCount=0", h.yahoo, enc(&q));
    let yq = async {
        if !super::yahoo_available(&st) {
            return vec![];
        }
        let j = match st.net.get_json(&yq_url, crate::net::YAHOO_HEADERS).await {
            Ok(j) => j,
            Err(e) => {
                if is_429(&e) {
                    rest_yahoo(&st);
                }
                return vec![];
            }
        };
        let Some(rows) = j.get("quotes").filter(|d| jsval::truthy(Some(d))).and_then(|d| d.as_array()) else { return vec![] };
        static LETTERS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^[A-Z]+$").unwrap());
        rows.iter()
            .filter(|r| {
                jsval::truthy(r.get("symbol"))
                    && !LETTERS.is_match(&jsval::to_string(r.get("symbol")))
                    && r.get("quoteType").and_then(|v| v.as_str()) != Some("CRYPTOCURRENCY")
            })
            .map(|r| {
                let sym = jsval::to_string(r.get("symbol"));
                let name = or_val(or_val(r.get("shortname"), r.get("longname")), r.get("symbol")).cloned().unwrap_or(Value::Null);
                let kind = if jsval::truthy(r.get("quoteType")) { jsval::to_string(r.get("quoteType")) } else { String::new() };
                let ex = or_val(r.get("exchDisp"), None);
                json!({
                    "symbol": format!("YAHOO:{sym}"),
                    "name": name,
                    "type": kind.to_lowercase(),
                    "exchange": if jsval::truthy(ex) { ex.unwrap().clone() } else { json!("Yahoo") },
                })
            })
            .collect::<Vec<_>>()
    };
    let (a, b) = futures_util::join!(nq, yq);
    a.into_iter().chain(b).collect()
}

/// `economicCalendar()`.
async fn economic_calendar(st: AppState) -> Result<Value> {
    let s2 = st.clone();
    st.net
        .cached("calendar", Duration::from_secs(30 * 60), async move {
            let url = format!("{}/ff_calendar_thisweek.json", hosts(&s2).calendar);
            let rows = s2.net.get_json(&url, &[]).await?;
            super::mark(&s2, "calendar", true, None);
            let Value::Array(rows) = rows else { return Err(plain("rows.map is not a function")) };
            let out = rows
                .iter()
                .map(|r| {
                    let mut m = Map::new();
                    for k in ["title", "country", "date", "impact", "forecast", "previous"] {
                        if let Some(v) = r.get(k) {
                            m.insert(k.into(), v.clone());
                        }
                    }
                    Value::Object(m)
                })
                .collect();
            Ok(Value::Array(out))
        })
        .await
}

/// `getSpread` for a crypto symbol.
async fn spread(st: AppState, sym: Resolved) -> Result<Value> {
    let h = hosts(&st);
    let t = sym.ticker.as_str();
    let chop = |t: &str| t.get(..t.len().saturating_sub(2)).unwrap_or("").to_string();
    let undefined_read = |what: &str| plain(format!("Cannot read properties of undefined (reading '{what}')"));
    let (bid, ask, source): (f64, f64, &str) = if sym.exchange == "BINANCE" && t.ends_with(".P") {
        let r = crypto::binance_futures_get(&st, &format!("/fapi/v1/ticker/bookTicker?symbol={}", enc(&chop(t)))).await?;
        (jnum(r.get("bidPrice")), jnum(r.get("askPrice")), "Binance futures")
    } else if sym.exchange == "BYBIT" {
        let j = st.net.get_json(&format!("{}/v5/market/tickers?category=linear&symbol={}", h.bybit, enc(&chop(t))), &[]).await?;
        if jsval::truthy(j.get("retCode")) {
            return Err(plain(format!("Bybit: {}", jsval::to_string(j.get("retMsg")))));
        }
        let r = j.get("result").and_then(|r| r.get("list")).and_then(|l| l.get(0)).ok_or_else(|| undefined_read("bid1Price"))?;
        (jnum(r.get("bid1Price")), jnum(r.get("ask1Price")), "Bybit")
    } else if sym.exchange == "BLOFIN" {
        let inst = crypto::blofin_inst(&chop(t));
        let j = st.net.get_json(&format!("{}/api/v1/market/tickers?instId={}", h.blofin, enc(&inst)), &[]).await?;
        if j.get("code").and_then(|c| c.as_str()) != Some("0") {
            return Err(plain(format!("BloFin: {}", jsval::to_string(j.get("msg")))));
        }
        let r = j.get("data").and_then(|l| l.get(0)).ok_or_else(|| undefined_read("bidPrice"))?;
        (jnum(r.get("bidPrice")), jnum(r.get("askPrice")), "BloFin")
    } else if sym.exchange == "BINANCE" {
        let r = crypto::binance_get(&st, &format!("/api/v3/ticker/bookTicker?symbol={}", enc(t))).await?;
        (jnum(r.get("bidPrice")), jnum(r.get("askPrice")), "Binance")
    } else if sym.exchange == "COINBASE" {
        let r = st.net.get_json(&format!("{}/products/{}/ticker", h.coinbase, enc(t)), &[]).await?;
        (jnum(r.get("bid")), jnum(r.get("ask")), "Coinbase")
    } else if sym.exchange == "KRAKEN" {
        let j = st.net.get_json(&format!("{}/0/public/Ticker?pair={}", h.kraken, enc(t)), &[]).await?;
        crypto::kraken_error(&j)?;
        let r = j
            .get("result")
            .and_then(|r| r.as_object())
            .and_then(|o| jsjson::js_key_order(o).first().map(|(_, v)| (*v).clone()))
            .ok_or_else(|| undefined_read("b"))?;
        let first = |k: &str| r.get(k).and_then(|a| a.get(0)).cloned();
        (jnum(first("b").as_ref()), jnum(first("a").as_ref()), "Kraken")
    } else {
        return Err(AppError::bad_request(
            "A live spread is only published for crypto (Binance, Bybit, BloFin, Coinbase and Kraken). Enter one by hand for this market.",
        ));
    };
    if !(bid > 0.0 && ask >= bid) {
        return Err(plain(format!("{source} sent no usable bid and ask")));
    }
    Ok(json!({
        "symbol": sym.id,
        "bid": jsjson::num(bid),
        "ask": jsjson::num(ask),
        "spreadPct": jsjson::num((200.0 * (ask - bid)) / (ask + bid)),
        "source": source,
    }))
}

/// The checks `probeAll()` runs on the public sources, by the reference's names.
pub const PROBE_NAMES: &[&str] = &[
    "Binance (crypto)",
    "Coinbase (crypto fallback)",
    "Kraken (crypto + forex)",
    "Nasdaq (US stocks)",
    "Yahoo (global, intraday stocks)",
    "Economic calendar",
];

fn probe_checks(st: AppState) -> Vec<Probe> {
    let h = hosts(&st);
    let get = |url: String, headers: &'static [(&'static str, &'static str)]| -> BoxFuture<'static, Result<()>> {
        let st = st.clone();
        Box::pin(async move { st.net.get_json(&url, headers).await.map(|_| ()) })
    };
    let s1 = st.clone();
    vec![
        (PROBE_NAMES[0].to_string(), Box::pin(async move { crypto::binance_get(&s1, "/api/v3/ping").await.map(|_| ()) }) as BoxFuture<'static, Result<()>>),
        (PROBE_NAMES[1].to_string(), get(format!("{}/products/BTC-USD/ticker", h.coinbase), &[])),
        (PROBE_NAMES[2].to_string(), get(format!("{}/0/public/Time", h.kraken), &[])),
        (PROBE_NAMES[3].to_string(), get(format!("{}/api/quote/AAPL/info?assetclass=stocks", h.nasdaq), crate::net::NQ_HEADERS)),
        (PROBE_NAMES[4].to_string(), get(format!("{}/v8/finance/chart/SPY?interval=1d&range=5d", h.yahoo), crate::net::YAHOO_HEADERS)),
        (PROBE_NAMES[5].to_string(), get(format!("{}/ff_calendar_thisweek.json", h.calendar), &[])),
    ]
}

pub struct Live;

impl Source for Live {
    fn ready(&self, _st: &AppState) -> Result<()> {
        Ok(())
    }

    fn binance_symbols(&self, st: AppState) -> BoxFuture<'static, Arc<SymbolMap>> {
        Box::pin(async move { crypto::binance_symbol_map(&st).await })
    }
    fn us_tickers(&self, st: AppState) -> BoxFuture<'static, Arc<HashSet<String>>> {
        Box::pin(async move { nasdaq::us_ticker_set(&st).await })
    }
    fn perp_symbols(&self, st: AppState) -> BoxFuture<'static, Arc<HashSet<String>>> {
        Box::pin(async move { crypto::perp_symbols(&st).await })
    }
    fn deriv_symbols(&self, st: AppState) -> BoxFuture<'static, Arc<DerivMap>> {
        Box::pin(async move { deriv::deriv_symbols(&st).await })
    }
    fn coinbase_products(&self, st: AppState) -> BoxFuture<'static, Arc<HashSet<String>>> {
        Box::pin(async move { crypto::coinbase_products(&st).await })
    }
    fn kraken_pairs(&self, st: AppState) -> BoxFuture<'static, Arc<IndexMap<String, String>>> {
        Box::pin(async move { crypto::kraken_pairs(&st).await })
    }
    fn candles(&self, st: AppState, sym: Resolved, tf: String, limit: f64) -> BoxFuture<'static, Result<CandleSet>> {
        Box::pin(async move {
            let key = format!("candles:{}:{}:{}", sym.id, tf, nstr(limit));
            let ttl = super::ttl_for(&tf);
            let s2 = st.clone();
            st.net.cached(&key, ttl, build_candles(s2, sym, tf, limit)).await
        })
    }
    fn fast_quotes(&self, st: AppState, resolved: Vec<Resolved>) -> BoxFuture<'static, IndexMap<String, Value>> {
        Box::pin(fast_quotes(st, resolved))
    }
    fn remote_search(&self, st: AppState, q: String) -> BoxFuture<'static, Vec<Value>> {
        Box::pin(remote_search(st, q))
    }
    fn crypto_screener(&self, st: AppState) -> BoxFuture<'static, Result<Value>> {
        Box::pin(async move { crypto::crypto_screener(&st).await })
    }
    fn nasdaq_screener(&self, st: AppState, kind: String) -> BoxFuture<'static, Result<Value>> {
        Box::pin(async move { nasdaq::nasdaq_screener(&st, &kind).await })
    }
    fn india_screener(&self, st: AppState) -> BoxFuture<'static, Result<Value>> {
        Box::pin(async move { yahoo::india_screener(&st).await })
    }
    fn economic_calendar(&self, st: AppState) -> BoxFuture<'static, Result<Value>> {
        Box::pin(economic_calendar(st))
    }
    fn spread(&self, st: AppState, sym: Resolved) -> BoxFuture<'static, Result<Value>> {
        Box::pin(spread(st, sym))
    }
    fn probe_checks(&self, st: AppState) -> Vec<Probe> {
        probe_checks(st)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(2.4999), 2.0);
        assert_eq!(crypto_parts("ETHBTC"), ("ETH".into(), "BTC".into()));
        assert_eq!(crypto_parts("PAXGUSDT"), ("PAXG".into(), "USDT".into()));
        assert_eq!(crypto_parts("XYZ"), ("XYZ".into(), "USDT".into()));
        assert_eq!(kraken_asset("BTC"), "XBT");
    }
}
