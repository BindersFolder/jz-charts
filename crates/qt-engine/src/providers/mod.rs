//! Market data: the public API of reference/lib/providers.js that the routes, alerts and
//! market-info call. The flow that is the same online and offline lives here (symbol
//! resolution, spreads, quotes from candles, search assembly, probe timing); where the data comes
//! from is a [`Source`]:
//!
//! * [`offline::Offline`] (`QT_OFFLINE=1`): the fixtures in `test/fixtures/`, as providers.js does.
//! * [`live::Live`]: the network. **Owned by the live-providers builder** (`live.rs` plus any new
//!   files under `providers/`). Until it is built, `Live::ready` answers `501 Not built yet: live
//!   market data` and every public function here asks `ready` first.
//!
//! Where providers.js has no `OFFLINE` branch (india screener, live spread, probes, Deriv's symbol
//! list) the offline source calls the live one, as the reference does.
//!
//! Error cases (status codes as the reference):
//! * 400 bad timeframe (`Bad timeframe "x". Use forms like ...`), bad symbol (`"x" isn't a
//!   symbol`), `Empty symbol`, spread syntax errors, OANDA without a token.
//! * 422 a spread whose sides share no bar times.
//! * 502 every source failed (`No source could load this chart. ...`) or an upstream error.
//! * 404/400 from imports for `CSV:` symbols.

pub mod live;
pub mod offline;
pub mod symbols;

use crate::error::{AppError, Result};
use crate::jsjson;
use crate::jsval;
use crate::series::{self, Candle, MAX_BARS};
use crate::state::AppState;
use futures_util::future::{join_all, BoxFuture};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub use symbols::{kind_of, parse_spread, Spread};

/// `{ id, exchange, ticker }`, what `resolve()` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub id: String,
    pub exchange: String,
    pub ticker: String,
}

impl Resolved {
    pub fn to_value(&self) -> Value {
        json!({ "id": self.id, "exchange": self.exchange, "ticker": self.ticker })
    }
}

/// `{ symbol, tf, provider, candles, notes }`, what `getCandles()` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct CandleSet {
    pub symbol: String,
    pub tf: String,
    pub provider: String,
    pub candles: Vec<Candle>,
    pub notes: Vec<String>,
}

impl CandleSet {
    /// The answer as providers.js returns it. Bars straight from Coinbase keep Coinbase's key
    /// order (`time, low, high, open, close, volume`), as the original's objects do; every other
    /// bar (resampled, spread, other sources) is `time, open, high, low, close, volume`.
    pub fn to_value(&self) -> Value {
        let coinbase_order = self.provider == "Coinbase" && live::coinbase_bars_pass_through(&self.tf);
        json!({
            "symbol": self.symbol,
            "tf": self.tf,
            "provider": self.provider,
            "candles": if coinbase_order { series::candles_value_coinbase_order(&self.candles) } else { series::candles_value(&self.candles) },
            "notes": self.notes,
        })
    }
}

/// A Binance symbol: `ticker -> { base, quote }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub base: String,
    pub quote: String,
}
/// `binanceSymbolMap()`: Binance tickers in Binance's order.
pub type SymbolMap = IndexMap<String, Pair>;

/// One Deriv symbol (`derivSymbols()` values; the map key is the upper-cased ticker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivSymbol {
    pub symbol: String,
    pub name: String,
    pub market: String,
}
pub type DerivMap = IndexMap<String, DerivSymbol>;

/// A check for `/api/probe`: its name and the request that proves the source answers.
pub type Probe = (String, BoxFuture<'static, Result<()>>);

/// One provider in a fallback chain: its name and the request (providers.js `tryChain`).
pub type ChainLink = (String, Box<dyn FnOnce() -> BoxFuture<'static, Result<Vec<Candle>>> + Send>);
pub type Chain = Vec<ChainLink>;

/// Where market data comes from. Each method is one thing providers.js fetches; the shared flow in
/// this file decides when to ask. Everything takes an owned [`AppState`] (a cheap clone) so the
/// futures are `'static`.
pub trait Source: Send + Sync {
    /// Whether this source can answer at all. Every public function in this file asks first, so
    /// an unbuilt source answers `501 Not built yet` instead of half-answers from empty lists.
    fn ready(&self, st: &AppState) -> Result<()>;
    /// `binanceSymbolMap()`. Never fails: the last good map, or empty when Binance is unreachable.
    fn binance_symbols(&self, st: AppState) -> BoxFuture<'static, Arc<SymbolMap>>;
    /// `usTickerSet()`: the US stock tickers (from the Nasdaq screener). Empty when unavailable.
    fn us_tickers(&self, st: AppState) -> BoxFuture<'static, Arc<HashSet<String>>>;
    /// `perpSymbols()`: Binance USD-M perpetuals (`BTCUSDT`, ...). Empty when unavailable.
    fn perp_symbols(&self, st: AppState) -> BoxFuture<'static, Arc<HashSet<String>>>;
    /// `derivSymbols()`. Empty when unavailable.
    fn deriv_symbols(&self, st: AppState) -> BoxFuture<'static, Arc<DerivMap>>;
    /// `coinbaseProducts()`: product ids like `BTC-USD`. Empty when unavailable.
    fn coinbase_products(&self, st: AppState) -> BoxFuture<'static, Arc<HashSet<String>>>;
    /// `krakenPairs()`: `BTCUSD -> XXBTZUSD` style map. Empty when unavailable.
    fn kraken_pairs(&self, st: AppState) -> BoxFuture<'static, Arc<IndexMap<String, String>>>;
    /// Candles for a resolved, non-spread, non-CSV symbol: the cached fallback chain in
    /// `getCandles`, notes included. `tf` is valid; `limit` is already clamped to 10..=50000 (it may
    /// be fractional, as in JS: use `jsval::tail_start` for `slice(-limit)`).
    fn candles(&self, st: AppState, sym: Resolved, tf: String, limit: f64) -> BoxFuture<'static, Result<CandleSet>>;
    /// The fast paths of `getQuotes` (Binance 24h tickers, Nasdaq live quotes): `id -> { price,
    /// changePct, volume }` for the symbols they cover. Failures are swallowed (the candle
    /// fallback covers the rest).
    fn fast_quotes(&self, st: AppState, resolved: Vec<Resolved>) -> BoxFuture<'static, IndexMap<String, Value>>;
    /// The network part of `search`: Nasdaq's then Yahoo's hits for the raw query `q`, as result rows.
    fn remote_search(&self, st: AppState, q: String) -> BoxFuture<'static, Vec<Value>>;
    /// `cryptoScreener()`: rows `{ ticker, symbol, name, price, changePct, volume, high, low, sector }`.
    fn crypto_screener(&self, st: AppState) -> BoxFuture<'static, Result<Value>>;
    /// `nasdaqScreener(kind)` with kind "stocks" or "etf".
    fn nasdaq_screener(&self, st: AppState, kind: String) -> BoxFuture<'static, Result<Value>>;
    /// `indiaScreener()`.
    fn india_screener(&self, st: AppState) -> BoxFuture<'static, Result<Value>>;
    /// `economicCalendar()`: `[{ title, country, date, impact, forecast, previous }]`.
    fn economic_calendar(&self, st: AppState) -> BoxFuture<'static, Result<Value>>;
    /// `getSpread` for a crypto symbol (BINANCE, BYBIT, BLOFIN, COINBASE, KRAKEN):
    /// `{ symbol, bid, ask, spreadPct, source }`.
    fn spread(&self, st: AppState, sym: Resolved) -> BoxFuture<'static, Result<Value>>;
    /// The public-source checks of `probeAll()` (feeds' key checks are added by the caller).
    fn probe_checks(&self, st: AppState) -> Vec<Probe>;
}

/// Shared state of the providers (health marks, Yahoo's rest), plus the live source's own state.
#[derive(Default)]
pub struct Providers {
    health: Mutex<IndexMap<String, Value>>,
    yahoo_down_until_ms: Mutex<f64>,
    pub(crate) offline: offline::OfflineData,
    /// The live source's caches and state (defined in live.rs, owned by its builder).
    pub live: live::LiveState,
}

impl std::fmt::Debug for Providers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Providers")
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Providers {
    pub fn new(_cfg: &crate::Config, _store: &crate::store::Store) -> Providers {
        Providers::default()
    }
}

/// The source for this server: offline fixtures or the network.
pub fn source(st: &AppState) -> &'static dyn Source {
    if st.cfg.offline {
        &offline::Offline
    } else {
        &live::Live
    }
}

/// providers.js `mark(name, ok, err)`: what `/api/health` reports under `providers`.
pub fn mark(st: &AppState, name: &str, ok: bool, err: Option<&str>) {
    let mut v = json!({ "ok": ok, "at": jsval::iso_now() });
    if let Some(e) = err {
        v["error"] = json!(symbols::slice_utf16(e, 200));
    }
    lock(&st.providers.health).insert(name.to_string(), v);
}

/// `health` (the providers map in /api/health).
pub fn health(st: &AppState) -> Value {
    Value::Object(lock(&st.providers.health).iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// `yahooAvailable()`.
pub fn yahoo_available(st: &AppState) -> bool {
    jsval::now_ms() > *lock(&st.providers.yahoo_down_until_ms)
}

/// Rests Yahoo until `until_ms` (the reference does `yahooDownUntil = Date.now() + 10 * 60e3` on 429).
pub fn set_yahoo_down_until(st: &AppState, until_ms: f64) {
    *lock(&st.providers.yahoo_down_until_ms) = until_ms;
}

/// providers.js `ttlFor(tf)`: how long candles stay cached.
pub fn ttl_for(tf: &str) -> std::time::Duration {
    let s = series::parse_tf(tf).map(|t| t.seconds).unwrap_or(f64::NAN);
    std::time::Duration::from_millis(if s < 60.0 {
        1500
    } else if s < 3600.0 {
        4000
    } else if s < 86400.0 {
        15000
    } else {
        60000
    })
}

/// providers.js `dedupe(bars)`: drop bars that go back in time; a repeated time keeps the later bar.
pub fn dedupe(bars: Vec<Candle>) -> Vec<Candle> {
    let mut out: Vec<Candle> = Vec::with_capacity(bars.len());
    for b in bars {
        if let Some(last) = out.last_mut() {
            if b.time <= last.time {
                if b.time == last.time {
                    *last = b;
                }
                continue;
            }
        }
        out.push(b);
    }
    out
}

/// providers.js `tryChain(chain)`: the first provider with bars wins; otherwise 502 with every
/// reason. Returns `(candles, provider, fallbacks)`.
pub async fn try_chain(chain: Chain) -> Result<(Vec<Candle>, String, Vec<String>)> {
    let mut errors = vec![];
    for (provider, f) in chain {
        match f().await {
            Ok(c) if !c.is_empty() => return Ok((c, provider, errors)),
            Ok(_) => errors.push(format!("{provider}: no data")),
            Err(e) => errors.push(format!("{provider}: {}", e.message)),
        }
    }
    Err(AppError::new(502, format!("No source could load this chart. {}", errors.join(" | "))))
}

// ---------------------------------------------------------------- the public API

/// `resolve(raw)`. Errors: 400 for an empty or unsafe symbol and bad spreads.
pub async fn resolve(st: &AppState, raw: &str) -> Result<Resolved> {
    source(st).ready(st)?;
    symbols::resolve(st, source(st), raw).await
}

/// `Math.max(10, Math.min(Number(limit) || 1500, MAX_BARS))`, from `Number(limit)` already taken.
pub fn clamp_limit(limit: f64) -> f64 {
    let l = if limit.is_nan() || limit == 0.0 { 1500.0 } else { limit };
    jsval::max(10.0, jsval::min(l, MAX_BARS as f64))
}

/// `getCandles(rawSymbol, tf, limit)`. `limit` is `Number(limit)` of whatever the caller got (NaN
/// for "not given": 1500 bars).
pub fn get_candles<'a>(st: &'a AppState, raw_symbol: &'a str, tf: &'a str, limit: f64) -> BoxFuture<'a, Result<CandleSet>> {
    candles_around(st, raw_symbol, tf, limit, None)
}

/// A moment, with how many bars before and from it: only recorded history can answer that.
pub type Around = (i64, usize, usize);

/// `get_candles`, or the bars around a moment for recorded markets and spreads of them.
pub fn candles_around<'a>(st: &'a AppState, raw_symbol: &'a str, tf: &'a str, limit: f64, around: Option<Around>) -> BoxFuture<'a, Result<CandleSet>> {
    Box::pin(async move {
        source(st).ready(st)?;
        series::parse_tf(tf).map_err(AppError::bad_request)?;
        let limit = clamp_limit(limit);
        let sym = resolve(st, raw_symbol).await?;
        if sym.exchange == "SPREAD" {
            return spread_candles(st, &sym, tf, limit, around).await;
        }
        // Recorded futures bars (data/history/<MARKET>-1m.jzh).
        if sym.exchange == crate::history::EXCHANGE {
            let (at, back, ahead) = around.map_or((None, limit as usize, 0), |(at, back, ahead)| (Some(at), back, ahead));
            return Ok(crate::history::candles(st, &sym.ticker, tf, at, back, ahead).await?.0);
        }
        if around.is_some() {
            return Err(AppError::bad_request("In a replay, a recorded market can only be combined with another recorded one"));
        }
        // Your own imported bars (data/imports/<NAME>.csv).
        if sym.exchange == "CSV" {
            return crate::imports::csv_candles(st, &sym.ticker, tf, limit);
        }
        source(st).candles(st.clone(), sym, tf.to_string(), limit).await
    })
}

enum Side {
    Constant(f64),
    Bars(CandleSet),
}

fn time_key(t: f64) -> u64 {
    if t.is_nan() {
        f64::NAN.to_bits()
    } else if t == 0.0 {
        0
    } else {
        t.to_bits()
    }
}

/// providers.js `spreadCandles`: both sides' bars at matching times, combined bar by bar.
async fn spread_candles(st: &AppState, sym: &Resolved, tf: &str, limit: f64, around: Option<Around>) -> Result<CandleSet> {
    let Spread { a, op, b } = parse_spread(&sym.id).ok_or_else(|| AppError::internal("not a spread"))?;
    let side = |x: String| async move {
        if symbols::is_num_str(&x) {
            Ok(Side::Constant(jsval::string_to_number(&x)))
        } else {
            candles_around(st, &x, tf, limit, around).await.map(Side::Bars)
        }
    };
    let (ra, rb) = futures_util::try_join!(side(a), side(b))?;
    let f = |x: f64, y: f64| match op.as_str() {
        "/" => x / y,
        "*" => x * y,
        "+" => x + y,
        _ => x - y,
    };
    let combine = |ba: &Candle, bb: &Candle, time: f64| {
        let o = f(ba.open, bb.open);
        let c = f(ba.close, bb.close);
        let pts: Vec<f64> = [o, c, f(ba.high, bb.high), f(ba.low, bb.low)].into_iter().filter(|x| x.is_finite()).collect();
        Candle {
            time,
            open: o,
            high: pts.iter().copied().fold(f64::NEG_INFINITY, jsval::max),
            low: pts.iter().copied().fold(f64::INFINITY, jsval::min),
            close: c,
            volume: 0.0,
        }
    };
    let k = |v: f64| Candle { time: f64::NAN, open: v, high: v, low: v, close: v, volume: 0.0 };
    let (candles, pa, pb) = match (&ra, &rb) {
        (Side::Constant(x), Side::Bars(r)) => (r.candles.iter().map(|y| combine(&k(*x), y, y.time)).collect::<Vec<_>>(), None, Some(&r.provider)),
        (Side::Bars(r), Side::Constant(y)) => (r.candles.iter().map(|x| combine(x, &k(*y), x.time)).collect(), Some(&r.provider), None),
        (Side::Bars(ra), Side::Bars(rb)) => {
            let by_time: HashMap<u64, &Candle> = rb.candles.iter().map(|x| (time_key(x.time), x)).collect();
            let c = ra
                .candles
                .iter()
                .filter_map(|x| by_time.get(&time_key(x.time)).map(|y| combine(x, y, x.time)))
                .collect();
            (c, Some(&ra.provider), Some(&rb.provider))
        }
        (Side::Constant(_), Side::Constant(_)) => return Err(AppError::bad_request("A spread needs at least one symbol")),
    };
    let candles: Vec<Candle> = candles.into_iter().filter(|x| x.open.is_finite() && x.close.is_finite()).collect();
    if candles.is_empty() {
        return Err(AppError::new(422, "The two symbols have no bars at the same times"));
    }
    let provider = [pa, pb].into_iter().flatten().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" + ");
    let start = jsval::tail_start(candles.len(), limit);
    Ok(CandleSet {
        symbol: sym.id.clone(),
        tf: tf.to_string(),
        provider: if provider.is_empty() { "constant".into() } else { provider },
        candles: candles[start..].to_vec(),
        notes: vec!["Spread built from both symbols' bars at matching times.".into()],
    })
}

/// `getQuotes(symbols)`: `{ id: { price, changePct, volume } | { error } }`.
pub async fn get_quotes(st: &AppState, syms: &[String]) -> Result<Value> {
    source(st).ready(st)?;
    let resolved: Vec<Option<Resolved>> = join_all(syms.iter().map(|s| async move { resolve(st, s).await.ok() })).await;
    let all: Vec<Resolved> = resolved.iter().flatten().cloned().collect();
    let mut out: IndexMap<String, Value> = source(st).fast_quotes(st.clone(), all).await;
    // Recorded history has no price now, and its last one would give away a replay.
    for r in resolved.iter().flatten().filter(|r| crate::history::is_recorded(&r.id)) {
        out.insert(r.id.clone(), json!({ "error": "Recorded history" }));
    }
    let todo: Vec<&Resolved> = resolved.iter().flatten().filter(|r| !out.contains_key(&r.id)).collect();
    let got = join_all(todo.iter().map(|r| async move {
        let v = match get_candles(st, &r.id, "1D", 3.0).await {
            Ok(c) => match c.candles.last() {
                Some(last) => {
                    let change = match c.candles.len().checked_sub(2).map(|i| c.candles[i]) {
                        Some(prev) => ((last.close - prev.close) / prev.close) * 100.0,
                        None => 0.0,
                    };
                    json!({ "price": jsjson::num(last.close), "changePct": jsjson::num(change), "volume": jsjson::num(last.volume) })
                }
                None => json!({ "error": "Cannot read properties of undefined (reading 'close')" }),
            },
            Err(e) => json!({ "error": e.message }),
        };
        (r.id.clone(), v)
    }))
    .await;
    for (k, v) in got {
        out.insert(k, v);
    }
    Ok(Value::Object(out.into_iter().collect::<Map<_, _>>()))
}

const CRYPTO_SPREAD_ONLY: &str = "A live spread is only published for crypto (Binance, Bybit, BloFin, Coinbase and Kraken). Enter one by hand for this market.";

/// `getSpread(rawSymbol)`: live bid/ask for crypto; 400 for any other market.
pub async fn get_spread(st: &AppState, raw: &str) -> Result<Value> {
    source(st).ready(st)?;
    let sym = resolve(st, raw).await?;
    if !symbols::CRYPTO_EXCHANGES.contains(&sym.exchange.as_str()) {
        return Err(AppError::bad_request(CRYPTO_SPREAD_ONLY));
    }
    source(st).spread(st.clone(), sym).await
}

/// `(1234567).toLocaleString()` in en-US.
pub fn group_thousands(x: f64) -> String {
    let s = jsjson::number_to_string(x.round());
    let (sign, digits) = s.strip_prefix('-').map(|d| ("-", d)).unwrap_or(("", s.as_str()));
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{sign}{out}")
}

fn row(symbol: String, name: String, kind: &str, exchange: &str) -> Value {
    json!({ "symbol": symbol, "name": name, "type": kind, "exchange": exchange })
}

static PERP_SUFFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"[-/]?(\.P|PERP)$").unwrap());
static DERIV_PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^DERIV:?").unwrap());
static DERIV_WORDS: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"^(VOL|BOOM|CRASH|JUMP|STEP|RANGE|R_|1HZ)").unwrap());
static CME_PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^CME(_MINI)?:").unwrap());
static ONE_BANG: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"1!?$").unwrap());

/// `search(q)`: up to 30 rows `{ symbol, name, type, exchange }`.
pub async fn search(st: &AppState, q: Option<&str>) -> Result<Value> {
    source(st).ready(st)?;
    let src = source(st);
    let raw = q.unwrap_or("");
    let query = symbols::upper(jsval::trim(raw));
    if query.is_empty() {
        return Ok(json!([]));
    }
    let mut results: Vec<Value> = vec![];
    let csv_q = query.strip_prefix("CSV:").unwrap_or(&query).to_string();
    if let Value::Array(files) = crate::imports::list_imports(st)? {
        for f in files {
            let name = f["name"].as_str().unwrap_or("");
            if f.get("error").is_none_or(|e| !jsval::truthy(Some(e))) && (name.contains(&csv_q) || query == "CSV") {
                let bars = group_thousands(f["bars"].as_f64().unwrap_or(f64::NAN));
                let label = format!("Your file, {bars} {} bars", jsval::to_string(f.get("tf")));
                results.push(row(jsval::to_string(f.get("symbol")), label, "your data", "CSV"));
            }
        }
    }
    if query.starts_with("OANDA:") && query.chars().count() > 6 {
        results.push(row(query.clone(), "From your OANDA token".into(), "your feed", "OANDA"));
    }
    let root = ONE_BANG.replacen(&CME_PREFIX.replacen(&query, 1, ""), 1, "").into_owned();
    for f in symbols::FUTURES {
        if (root.chars().count() >= 2 && f.root.starts_with(&root)) || (query.chars().count() >= 4 && f.name.to_uppercase().contains(&query)) {
            results.push(row(format!("CME:{}1!", f.root), f.name.into(), "futures", "CME"));
        }
    }
    let no_slash = query.replacen('/', "", 1);
    for m in symbols::METALS {
        if query.chars().count() >= 2 && (m.ticker.starts_with(&no_slash) || m.word.starts_with(&query)) {
            results.push(row(format!("FX:{}", m.ticker), m.name.into(), "commodity", "FX"));
        }
    }
    // Deriv: its synthetic indices by ticker or name ("vol 75", "boom", "R_75").
    let dq = DERIV_PREFIX.replacen(&query, 1, "").into_owned();
    if query.starts_with("DERIV") || symbols::DERIV_BARE.is_match(&dq) || DERIV_WORDS.is_match(&dq) {
        let words = dq.replacen("VOLATILITY", "VOL", 1);
        let deriv = src.deriv_symbols(st.clone()).await;
        let hits = deriv
            .iter()
            .filter(|(t, d)| {
                (query.starts_with("DERIV") || d.market == "synthetic_index")
                    && (dq.is_empty() || t.starts_with(&dq) || d.name.to_uppercase().replacen("VOLATILITY", "VOL", 1).contains(&words))
            })
            .take(12);
        for (t, d) in hits {
            let kind = if d.market == "synthetic_index" { "synthetic index" } else { d.market.as_str() };
            results.push(row(format!("DERIV:{t}"), d.name.clone(), kind, "Deriv"));
        }
    }
    let bin = src.binance_symbols(st.clone()).await;
    let no_binance = query.strip_prefix("BINANCE:").unwrap_or(&query).to_string();
    let coin = PERP_SUFFIX.replacen(&no_binance, 1, "").into_owned();
    let mut hits: Vec<(&String, &Pair)> = bin.iter().filter(|(t, s)| t.starts_with(&coin) || s.base == coin).collect();
    hits.sort_by(|a, b| {
        let usdt = |p: &Pair| if p.quote == "USDT" { -1i64 } else { 0 };
        let d = usdt(a.1) - usdt(b.1);
        let d = if d != 0 { d } else { a.0.encode_utf16().count() as i64 - b.0.encode_utf16().count() as i64 };
        d.cmp(&0)
    });
    let crypto_hits: Vec<Value> = hits
        .iter()
        .take(8)
        .map(|(t, s)| row(format!("BINANCE:{t}"), format!("{} / {}", s.base, s.quote), "crypto", "Binance"))
        .collect();
    // The same coin on Coinbase's and Kraken's feeds, and its perpetual, straight after the main pair.
    let mut feeds: Vec<Value> = vec![];
    let mut bases: Vec<String> = vec![];
    for (_, s) in hits.iter().take(8) {
        if !bases.contains(&s.base) {
            bases.push(s.base.clone());
        }
    }
    bases.truncate(3);
    if !bases.is_empty() {
        let (cb, kr) = futures_util::join!(src.coinbase_products(st.clone()), src.kraken_pairs(st.clone()));
        for b in &bases {
            if cb.contains(&format!("{b}-USD")) {
                feeds.push(row(format!("COINBASE:{b}-USD"), format!("{b} / USD"), "crypto", "Coinbase"));
            }
            if let Some(k) = kr.get(&format!("{b}USD")) {
                feeds.push(row(format!("KRAKEN:{k}"), format!("{b} / USD"), "crypto", "Kraken"));
            }
        }
    }
    let perps = if bases.is_empty() { Arc::new(HashSet::new()) } else { src.perp_symbols(st.clone()).await };
    for b in &bases {
        if perps.contains(&format!("{b}USDT")) {
            feeds.push(row(format!("BINANCE:{b}USDT.P"), format!("{b} / USDT perpetual"), "futures", "Binance"));
        }
    }
    let perp_first = coin != no_binance;
    let is_perp = |f: &Value| f["symbol"].as_str().is_some_and(|s| s.ends_with(".P"));
    if perp_first {
        results.extend(feeds.iter().filter(|f| is_perp(f)).cloned());
    }
    results.extend(crypto_hits.iter().take(1).cloned());
    results.extend(feeds.iter().filter(|f| !perp_first || !is_perp(f)).cloned());
    results.extend(crypto_hits.iter().skip(1).cloned());
    for a in symbols::FIAT {
        for b in symbols::FIAT {
            if a != b && format!("{a}{b}").starts_with(&no_slash) {
                results.push(row(format!("FX:{a}{b}"), format!("{a} / {b}"), "forex", "FX"));
            }
        }
    }
    results.extend(src.remote_search(st.clone(), raw.to_string()).await);
    // Recorded markets come right after the best live match, so Enter still opens that one.
    let at = if query.starts_with("HIST") { 0 } else { results.len().min(1) };
    let recorded = crate::history::search(st, &query).into_iter().map(|(id, name)| row(id, name, "history", crate::history::EXCHANGE));
    results.splice(at..at, recorded);
    let mut seen = HashSet::new();
    let out: Vec<Value> = results
        .into_iter()
        .filter(|r| seen.insert(jsval::to_string(r.get("symbol"))))
        .take(30)
        .collect();
    Ok(Value::Array(out))
}

/// `cryptoScreener()`.
pub async fn crypto_screener(st: &AppState) -> Result<Value> {
    source(st).ready(st)?;
    source(st).crypto_screener(st.clone()).await
}

/// `nasdaqScreener(kind)`: kind "stocks" or "etf".
pub async fn nasdaq_screener(st: &AppState, kind: &str) -> Result<Value> {
    source(st).ready(st)?;
    source(st).nasdaq_screener(st.clone(), kind.to_string()).await
}

/// `indiaScreener()`.
pub async fn india_screener(st: &AppState) -> Result<Value> {
    source(st).ready(st)?;
    source(st).india_screener(st.clone()).await
}

/// `economicCalendar()`.
pub async fn economic_calendar(st: &AppState) -> Result<Value> {
    source(st).ready(st)?;
    source(st).economic_calendar(st.clone()).await
}

/// `probeAll()`: `{ name: { ok: true, ms } | { ok: false, error } }` for every public source and
/// every key you added (feeds).
pub async fn probe_all(st: &AppState) -> Result<Value> {
    source(st).ready(st)?;
    let mut checks = source(st).probe_checks(st.clone());
    checks.extend(crate::feeds::probes(st));
    let results = join_all(checks.into_iter().map(|(name, fut)| async move {
        let t = jsval::now_ms();
        let v = match fut.await {
            Ok(()) => json!({ "ok": true, "ms": jsjson::num(jsval::now_ms() - t) }),
            Err(e) => json!({ "ok": false, "error": e.message }),
        };
        (name, v)
    }))
    .await;
    Ok(Value::Object(results.into_iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(clamp_limit(f64::NAN), 1500.0);
        assert_eq!(clamp_limit(0.0), 1500.0);
        assert_eq!(clamp_limit(3.0), 10.0);
        assert_eq!(clamp_limit(1e9), 50000.0);
        assert_eq!(group_thousands(1234567.0), "1,234,567");
        assert_eq!(group_thousands(999.0), "999");
        let c = |t: f64| Candle { time: t, open: t, high: t, low: t, close: t, volume: 0.0 };
        assert_eq!(dedupe(vec![c(1.0), c(2.0), c(2.0), c(1.5), c(3.0)]).iter().map(|x| x.time).collect::<Vec<_>>(), vec![1.0, 2.0, 3.0]);
    }
}
