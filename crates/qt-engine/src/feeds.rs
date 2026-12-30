//! Your own market data keys (reference/lib/feeds.js): Alpaca and Polygon for US stocks, Polygon
//! for CME futures, OANDA for forex/metals. Keys live in `<data dir>/feeds.json` and go in front of
//! the public sources:
//!
//! ```text
//! {
//!   "alpaca":  { "keyId": "PK...", "secretKey": "...", "feed": "iex" },
//!   "polygon": { "apiKey": "..." },            (or "massive": { "apiKey": "..." })
//!   "oanda":   { "token": "...", "account": "practice" }
//! }
//! ```
//!
//! Each key is only ever sent to its own provider, in a request header, never in a URL, and never
//! logged or returned (`Feeds`' Debug prints no keys; errors carry the provider's own text only in
//! `details.detail`).
//!
//! A line-by-line port: the same request URLs (`URLSearchParams` order and form encoding), headers,
//! paging (Alpaca's `next_page_token`, Polygon's `next_url` on its own host only), timeframe maps,
//! session filter, daily bars on UTC midnight, `finish`'s de-duplication and resampling, the
//! one-minute rest after a refused or rate-limited key, provider names and error texts.
//!
//! Signatures fixed for `providers::live` (keep them):
//! * `stock_chain(st, ticker, tf, limit) -> Chain`
//! * `fx_chain(st, pair, tf, limit) -> Chain` (pair like `EURUSD`, OANDA instrument `EUR_USD`)
//! * `futures_chain(st, root, tf, limit) -> Chain` (root like `NQ`; provider name `Polygon <contract>`)
//! * `oanda_candles(st, instrument, tf, limit) -> Result<Vec<Candle>>`
//! * `probes(st) -> Vec<Probe>` (names "Alpaca (your key)", "Polygon (your key)", "OANDA (your key)")
//!
//! `limit` is the clamped `getCandles` limit (may be fractional, as in JS).
//!
//! Tests point the providers at local fake servers with [`set_hosts`] and fix `Date.now()` with
//! [`set_clock`]; both default to the real thing.

use crate::error::{AppError, ErrorDetails, Result};
use crate::jsjson;
use crate::jsval;
use crate::providers::{Chain, Probe};
use crate::series::{self, Candle};
use crate::state::AppState;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

/// Where each provider lives. The defaults are the real hosts (`ALPACA`, `POLYGON`, `OANDA`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosts {
    pub alpaca: String,
    pub polygon: String,
    pub oanda_practice: String,
    pub oanda_live: String,
}

impl Default for Hosts {
    fn default() -> Self {
        Hosts {
            alpaca: "https://data.alpaca.markets".into(),
            polygon: "https://api.massive.com".into(),
            oanda_practice: "https://api-fxpractice.oanda.com".into(),
            oanda_live: "https://api-fxtrade.oanda.com".into(),
        }
    }
}

/// A provider resting after a refused key or a rate limit (`resting` in feeds.js).
#[derive(Debug, Clone)]
struct Rest {
    until_ms: f64,
    why: String,
    status: u16,
}

pub struct Feeds {
    file: PathBuf,
    /// `memo`: the file's mtimeMs and its parsed value.
    memo: Mutex<(f64, Value)>,
    hosts: Mutex<Hosts>,
    /// `resting`: provider name -> until when it is skipped.
    resting: Mutex<HashMap<String, Rest>>,
    /// A fixed `Date.now()` for tests; `None` is the real clock.
    clock: Mutex<Option<f64>>,
    /// The last line printed about an unreadable feeds.json (what `console.error` got).
    last_error: Mutex<Option<String>>,
}

/// No keys in debug output.
impl std::fmt::Debug for Feeds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Feeds").field("file", &self.file).finish_non_exhaustive()
    }
}

impl Feeds {
    pub fn new(cfg: &crate::Config, _store: &crate::store::Store) -> Feeds {
        Feeds {
            file: cfg.data_dir.join("feeds.json"),
            memo: Mutex::new((-1.0, json!({}))),
            hosts: Mutex::new(Hosts::default()),
            resting: Mutex::new(HashMap::new()),
            clock: Mutex::new(None),
            last_error: Mutex::new(None),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Points the providers somewhere else (tests: local fake servers).
pub fn set_hosts(st: &AppState, hosts: Hosts) {
    *lock(&st.feeds.hosts) = hosts;
}

/// The hosts in use.
pub fn hosts(st: &AppState) -> Hosts {
    lock(&st.feeds.hosts).clone()
}

/// Fixes `Date.now()` for this module (tests), or back to the real clock with `None`.
pub fn set_clock(st: &AppState, now_ms: Option<f64>) {
    *lock(&st.feeds.clock) = now_ms;
}

fn now(st: &AppState) -> f64 {
    lock(&st.feeds.clock).unwrap_or_else(jsval::now_ms)
}

/// `new Date(ms).toISOString().slice(0, 10)`.
fn iso_day(ms: f64) -> String {
    jsval::iso_from_ms(ms)[..10].to_string()
}

/// `FEEDS_FILE`.
pub fn feeds_file(st: &AppState) -> &PathBuf {
    &st.feeds.file
}

/// `feedConfig()`: the parsed feeds.json, re-read when its mtime changes; `{}` when missing.
pub fn feed_config(st: &AppState) -> Value {
    let Ok(meta) = std::fs::metadata(&st.feeds.file) else { return json!({}) };
    let mtime = crate::jsval::mtime_ms(&meta);
    let mut memo = st.feeds.memo.lock().unwrap_or_else(|e| e.into_inner());
    if memo.0 != mtime {
        let text = std::fs::read(&st.feeds.file).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let value = match crate::jsjson::parse(&text) {
            Ok(v) if crate::jsval::truthy(Some(&v)) => v,
            Ok(_) => json!({}),
            Err(e) => {
                // The detail after the colon is serde_json's wording, not V8's JSON.parse message.
                let line = format!("data/feeds.json isn't valid JSON, so your own keys are off: {e}");
                eprintln!("{line}");
                *lock(&st.feeds.last_error) = Some(line);
                json!({})
            }
        };
        *memo = (mtime, value);
    }
    memo.1.clone()
}

/// The last line printed to stderr about an unreadable feeds.json, if any.
pub fn last_config_error(st: &AppState) -> Option<String> {
    lock(&st.feeds.last_error).clone()
}

fn truthy(v: &Value, k: &str) -> bool {
    crate::jsval::truthy(v.get(k))
}

/// `String(v[k])`.
fn s(v: &Value, k: &str) -> String {
    jsval::to_string(v.get(k))
}

/// `alpacaCfg()`: the alpaca block when it has keyId and secretKey.
pub fn alpaca_cfg(st: &AppState) -> Option<Value> {
    let a = feed_config(st).get("alpaca").cloned()?;
    (truthy(&a, "keyId") && truthy(&a, "secretKey")).then_some(a)
}

/// `polygonCfg()`: the polygon (or massive) block when it has apiKey.
pub fn polygon_cfg(st: &AppState) -> Option<Value> {
    let c = feed_config(st);
    let p = if truthy(&c, "polygon") { c.get("polygon") } else { c.get("massive") }.cloned()?;
    truthy(&p, "apiKey").then_some(p)
}

/// `oandaCfg()`: the oanda block when it has a token.
pub fn oanda_cfg(st: &AppState) -> Option<Value> {
    let o = feed_config(st).get("oanda").cloned()?;
    truthy(&o, "token").then_some(o)
}

/// `oandaHost()`: the live server for `"account": "live"`, else the practice one.
fn oanda_host(st: &AppState) -> String {
    let live = oanda_cfg(st).is_some_and(|o| o.get("account").and_then(Value::as_str) == Some("live"));
    let h = hosts(st);
    if live {
        h.oanda_live
    } else {
        h.oanda_practice
    }
}

/// `hasOanda()`.
pub fn has_oanda(st: &AppState) -> bool {
    oanda_cfg(st).is_some()
}

/// `configured()`: names only (the keys never leave this module): "alpaca", "polygon", "oanda".
pub fn configured(st: &AppState) -> Vec<&'static str> {
    let mut out = vec![];
    if alpaca_cfg(st).is_some() {
        out.push("alpaca");
    }
    if polygon_cfg(st).is_some() {
        out.push("polygon");
    }
    if oanda_cfg(st).is_some() {
        out.push("oanda");
    }
    out
}

/// `alpacaName()`: "Alpaca (IEX)" or "Alpaca (SIP)".
pub fn alpaca_name(st: &AppState) -> String {
    let feed = alpaca_cfg(st)
        .and_then(|a| a.get("feed").filter(|f| crate::jsval::truthy(Some(f))).map(|f| crate::jsval::to_string(Some(f))))
        .unwrap_or_else(|| "iex".into());
    format!("Alpaca ({})", feed.to_uppercase())
}

static KEY_PROVIDER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^(Alpaca|Polygon|OANDA)\b").unwrap());

/// `isKeyProvider(name)`: a chain entry from one of your keys (for the fallback notes).
pub fn is_key_provider(name: &str) -> bool {
    KEY_PROVIDER.is_match(name)
}

// ---------- requests ----------

/// `feedError(message, status)`: an upstream error (answered 502).
fn feed_error(message: String, status: Option<u16>) -> AppError {
    AppError::upstream(message, status)
}

/// `getFeed(name, url, headers)`: the JSON answer, or plain words for the chart. A provider that
/// refuses the key (401) or rate limits it (429) rests for a minute.
async fn get_feed(st: &AppState, name: &str, url: &str, headers: &[(&str, String)]) -> Result<Value> {
    if let Some(r) = lock(&st.feeds.resting).get(name) {
        if r.until_ms > now(st) {
            return Err(feed_error(r.why.clone(), Some(r.status)));
        }
    }
    let mut req = st.net.client().get(url).timeout(st.net.timeout()).header("Accept", "application/json");
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let res = match req.send().await {
        Ok(r) => r,
        Err(_) => return Err(feed_error(format!("{name} couldn't be reached"), None)),
    };
    let status = res.status().as_u16();
    if !res.status().is_success() {
        // Plain words for the chart; the provider's own message stays on the error for logs.
        let body = res.text().await.unwrap_or_default();
        let detail = match jsjson::parse(&body) {
            Ok(Value::Object(j)) => {
                let pick = ["message", "errorMessage", "error"].iter().find_map(|k| j.get(*k).filter(|v| jsval::truthy(Some(v))));
                crate::providers::symbols::slice_utf16(&pick.map(|v| jsval::to_string(Some(v))).unwrap_or_default(), 200)
            }
            _ => String::new(),
        };
        let why = match status {
            401 => format!("{name} refused your key"),
            403 => format!("your {name} plan doesn't include this"),
            429 => format!("{name} is rate limiting your key"),
            _ => format!("{name} returned an error"),
        };
        if status == 401 || status == 429 {
            lock(&st.feeds.resting).insert(name.to_string(), Rest { until_ms: now(st) + 60e3, why: why.clone(), status });
        }
        let details = ErrorDetails { detail: Some(detail), ..Default::default() };
        return Err(feed_error(why, Some(status)).with_details(details));
    }
    let text = res.text().await.map_err(|_| feed_error(format!("{name} couldn't be reached"), None))?;
    jsjson::parse(&text).map_err(|e| AppError::internal(format!("{name} sent something that isn't JSON ({e})")))
}

// ---------- shared ----------

/// `inUsSession(sec)`: 09:30 to 16:00 New York, the same session the free sources chart. `false`
/// where the reference throws (see [`us_session`]).
pub fn in_us_session(sec: f64) -> bool {
    us_session(sec).unwrap_or(false)
}

/// `inUsSession(sec)` with the reference's failure: a time that isn't a valid date (NaN, or past
/// year 275760) throws `RangeError: Invalid time value` from `Intl.DateTimeFormat.format`, which
/// fails the whole request.
pub fn us_session(sec: f64) -> Result<bool> {
    let noon_ms = ((sec / 86400.0).floor() * 86400.0 + 12.0 * 3600.0) * 1000.0;
    if !noon_ms.is_finite() || noon_ms.abs() > 8.64e15 {
        return Err(AppError::internal("Invalid time value"));
    }
    let off = crate::tz::ny_offset_hours(sec) as f64;
    let local = (((sec - off * 3600.0) % 86400.0) + 86400.0) % 86400.0;
    Ok((34200.0..57600.0).contains(&local))
}

fn tf_seconds(tf: &str) -> Result<f64> {
    series::parse_tf(tf).map(|t| t.seconds).map_err(AppError::internal)
}

/// `startFor(base, want, earliest)`: how far back to ask for `want` bars of `base`, with room for
/// weekends, holidays and a stock's 6.5-hour day.
fn start_for(st: &AppState, base: &str, want: f64, earliest_ms: f64) -> Result<String> {
    let sec = tf_seconds(base)?;
    let intraday = sec < 86400.0;
    let trading_days = if intraday { want / (23400.0 / sec) } else { want };
    let days = (trading_days * 1.5).ceil() + 5.0;
    let t = jsval::max(now(st) - days * 86400e3, earliest_ms);
    Ok(iso_day(t))
}

/// `dayOf(sec)`: daily bars carry the trading date as UTC midnight.
fn day_of(sec: f64) -> f64 {
    (sec / 86400.0).floor() * 86400.0
}

/// `finish(bars, base, tf, limit)`: sorted, first bar of each time kept, resampled when needed.
fn finish(mut bars: Vec<Candle>, base: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    bars.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<Candle> = Vec::with_capacity(bars.len());
    for b in bars {
        if out.last().is_none_or(|l| b.time > l.time) {
            out.push(b);
        }
    }
    let out = if base == tf { out } else { series::resample(&out, tf).map_err(AppError::internal)? };
    let start = jsval::tail_start(out.len(), limit);
    Ok(out[start..].to_vec())
}

/// A bar field as the provider sent it (a number; anything else reads as NaN).
fn field(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// `v[k] || 0`.
fn or_zero(v: &Value, k: &str) -> f64 {
    let x = v.get(k);
    if jsval::truthy(x) {
        x.and_then(Value::as_f64).unwrap_or(f64::NAN)
    } else {
        0.0
    }
}

/// The list at `v[k]` (`v?.[k] || []`).
fn list<'a>(v: Option<&'a Value>) -> &'a [Value] {
    v.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// `new URLSearchParams(pairs).toString()`.
fn form(pairs: &[(&str, String)]) -> String {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        s.append_pair(k, v);
    }
    s.finish()
}

/// `Math.max(1, Math.round(parseTf(tf).seconds / parseTf(base).seconds))`.
fn ratio_of(tf: &str, base: &str) -> Result<f64> {
    let r = tf_seconds(tf)? / tf_seconds(base)?;
    Ok(jsval::max(1.0, (r + 0.5).floor()))
}

fn native(tf: &str, natives: &[&str]) -> Result<Option<String>> {
    series::native_base(tf, natives).map_err(AppError::internal)
}

/// `Date.parse(s)`: the one V8 port (`jsdate.rs`); a date-time without a zone is local time.
pub use crate::jsdate::date_parse;

/// `Math.floor(Date.parse(v) / 1000)` for a JSON value (non-strings go through `String(v)`).
fn parse_secs(v: Option<&Value>) -> f64 {
    let ms = match v {
        Some(Value::String(s)) => date_parse(s),
        other => date_parse(&jsval::to_string(other)),
    };
    (ms / 1000.0).floor()
}

// ---------- Alpaca (US stocks) ----------

const ALPACA_TF: &[(&str, &str)] = &[("1m", "1Min"), ("5m", "5Min"), ("15m", "15Min"), ("30m", "30Min"), ("1D", "1Day")];

fn keys_of<T>(m: &[(&'static str, T)]) -> Vec<&'static str> {
    m.iter().map(|(k, _)| *k).collect()
}

fn lookup<T: Copy>(m: &[(&str, T)], k: &str) -> T {
    m.iter().find(|(x, _)| *x == k).map(|(_, v)| *v).expect("a native timeframe")
}

/// `alpacaCandles(ticker, tf, limit)`.
pub async fn alpaca_candles(st: &AppState, ticker: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    let k = alpaca_cfg(st).ok_or_else(|| AppError::internal("No Alpaca key in data/feeds.json"))?;
    let base = native(tf, &keys_of(ALPACA_TF))?.ok_or_else(|| AppError::internal(format!("Alpaca can't build a {tf} chart")))?;
    let intraday = tf_seconds(&base)? < 86400.0;
    let ratio = ratio_of(tf, &base)?;
    let want = jsval::min(limit * ratio + ratio, 60000.0);
    let headers = [("APCA-API-KEY-ID", s(&k, "keyId")), ("APCA-API-SECRET-KEY", s(&k, "secretKey"))];
    let feed = jsval::or_str(k.get("feed"), "iex");
    let host = hosts(st).alpaca;
    let mut out: Vec<Candle> = vec![];
    let mut token: Option<String> = None;
    let mut page = 0;
    while page < 12 && (out.len() as f64) < want {
        let mut q = vec![
            ("symbols", ticker.to_string()),
            ("timeframe", lookup(ALPACA_TF, &base).to_string()),
            ("start", start_for(st, &base, want, 1_451_606_400_000.0)?), // Date.UTC(2016, 0, 1)
            ("limit", "10000".to_string()),
            ("feed", feed.clone()),
            ("adjustment", "split".to_string()),
            ("sort", "desc".to_string()),
        ];
        if let Some(t) = &token {
            q.push(("page_token", t.clone()));
        }
        let j = get_feed(st, "Alpaca", &format!("{host}/v2/stocks/bars?{}", form(&q)), &headers).await?;
        for b in list(j.get("bars").and_then(|x| x.get(ticker))) {
            let t = parse_secs(b.get("t"));
            if intraday && !us_session(t)? {
                continue;
            }
            out.push(Candle {
                time: if intraday { t } else { day_of(t) },
                open: field(b, "o"),
                high: field(b, "h"),
                low: field(b, "l"),
                close: field(b, "c"),
                volume: or_zero(b, "v"),
            });
        }
        let next = j.get("next_page_token");
        if !jsval::truthy(next) {
            break;
        }
        token = Some(jsval::to_string(next));
        page += 1;
    }
    finish(out, &base, tf, limit)
}

// ---------- Polygon / Massive (US stocks) ----------

const POLYGON_TF: &[(&str, (u32, &str))] = &[("1m", (1, "minute")), ("5m", (5, "minute")), ("15m", (15, "minute")), ("30m", (30, "minute")), ("1D", (1, "day"))];

/// `polygonPages(firstUrl, want, eachRow)`: follows `next_url` while it stays on Polygon's host.
async fn polygon_pages(st: &AppState, first_url: String, want: f64, mut each_row: impl FnMut(&Value) -> Result<bool>) -> Result<()> {
    let key = polygon_cfg(st).map(|p| s(&p, "apiKey")).unwrap_or_else(|| "undefined".into());
    let headers = [("Authorization", format!("Bearer {key}"))];
    let host_of = |u: &str| -> Result<String> {
        let u = url::Url::parse(u).map_err(|_| AppError::internal("Invalid URL"))?;
        Ok(match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => String::new(),
        })
    };
    let polygon_host = host_of(&hosts(st).polygon)?;
    let mut url = Some(first_url);
    let mut n = 0.0;
    let mut page = 0;
    while let Some(u) = url.take() {
        if page >= 6 || n >= want {
            break;
        }
        let j = get_feed(st, "Polygon", &u, &headers).await?;
        for r in list(j.get("results")) {
            if each_row(r)? {
                n += 1.0;
            }
        }
        // next_url is Polygon's own link to the next page; the key goes in the header, never the URL.
        let next = j.get("next_url");
        if jsval::truthy(next) {
            let nu = jsval::to_string(next);
            if host_of(&nu)? == polygon_host {
                url = Some(nu);
            }
        }
        page += 1;
    }
    Ok(())
}

/// `polygonCandles(ticker, tf, limit)`.
pub async fn polygon_candles(st: &AppState, ticker: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    if polygon_cfg(st).is_none() {
        return Err(AppError::internal("No Polygon key in data/feeds.json"));
    }
    let base = native(tf, &keys_of(POLYGON_TF))?.ok_or_else(|| AppError::internal(format!("Polygon can't build a {tf} chart")))?;
    let intraday = tf_seconds(&base)? < 86400.0;
    let ratio = ratio_of(tf, &base)?;
    let want = jsval::min(limit * ratio + ratio, 60000.0);
    let (mult, span) = lookup(POLYGON_TF, &base);
    let from = start_for(st, &base, want, 1_041_379_200_000.0)?; // Date.UTC(2003, 0, 1)
    let to = iso_day(now(st) + 86400e3);
    let url = format!(
        "{}/v2/aggs/ticker/{}/range/{mult}/{span}/{from}/{to}?adjusted=true&sort=desc&limit=50000",
        hosts(st).polygon,
        jsval::encode_uri_component(ticker)
    );
    let mut out: Vec<Candle> = vec![];
    polygon_pages(st, url, want, |r| {
        let t = (jsval::to_number(r.get("t")) / 1000.0).floor();
        if intraday && !us_session(t)? {
            return Ok(false);
        }
        out.push(Candle {
            time: if intraday { t } else { day_of(t) },
            open: field(r, "o"),
            high: field(r, "h"),
            low: field(r, "l"),
            close: field(r, "c"),
            volume: or_zero(r, "v"),
        });
        Ok(true)
    })
    .await?;
    finish(out, &base, tf, limit)
}

fn link(name: String, f: impl FnOnce() -> futures_util::future::BoxFuture<'static, Result<Vec<Candle>>> + Send + 'static) -> crate::providers::ChainLink {
    (name, Box::new(f))
}

/// `stockChain(ticker, tf, limit)`: your keys before the public sources for a US stock.
pub fn stock_chain(st: &AppState, ticker: &str, tf: &str, limit: f64) -> Chain {
    let mut chain: Chain = vec![];
    if alpaca_cfg(st).is_some() {
        let (s2, t, f) = (st.clone(), ticker.to_string(), tf.to_string());
        chain.push(link(alpaca_name(st), move || Box::pin(async move { alpaca_candles(&s2, &t, &f, limit).await })));
    }
    if polygon_cfg(st).is_some() {
        let (s2, t, f) = (st.clone(), ticker.to_string(), tf.to_string());
        chain.push(link("Polygon".into(), move || Box::pin(async move { polygon_candles(&s2, &t, &f, limit).await })));
    }
    chain
}

// ---------- Polygon / Massive (CME futures) ----------

const MONTH_CODES: &[u8] = b"FGHJKMNQUVXZ";

/// `thirdFriday(y, m)`: 13:30 UTC on the third Friday of month `m` (0-based), in ms.
fn third_friday(y: i64, m: i64) -> f64 {
    let first_day = series::days_from_civil(y, m + 1, 1);
    let first = (first_day + 4).rem_euclid(7); // getUTCDay
    let day = first_day + (12 - first) % 7 + 14;
    day as f64 * 86_400_000.0 + 13.5 * 3_600_000.0
}

/// `frontContract(root, now)`: the contract trading moves to 8 days before each quarterly expiry
/// (the third Friday of March, June, September and December). `None` is the reference's `null`.
pub fn front_contract(root: &str, now_ms: f64) -> Option<String> {
    if !now_ms.is_finite() {
        return None;
    }
    let (mut y, _, _) = series::civil_from_days((now_ms / 86_400_000.0).floor() as i64);
    for k in 0..12 {
        let m = 2 + 3 * (k % 4);
        if k != 0 && k % 4 == 0 {
            y += 1;
        }
        if now_ms < third_friday(y, m) - 8.0 * 86400e3 {
            return Some(format!("{root}{}{}", MONTH_CODES[m as usize] as char, y.rem_euclid(10)));
        }
    }
    None
}

const FUT_RES: &[(&str, &str)] = &[("1m", "1min"), ("5m", "5min"), ("15m", "15min"), ("30m", "30min"), ("1h", "1hour"), ("1D", "1session")];

/// `polygonFuturesCandles(contract, tf, limit)`.
pub async fn polygon_futures_candles(st: &AppState, contract: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    if polygon_cfg(st).is_none() {
        return Err(AppError::internal("No Polygon key in data/feeds.json"));
    }
    let base = native(tf, &keys_of(FUT_RES))?.ok_or_else(|| AppError::internal(format!("Polygon can't build a {tf} futures chart")))?;
    let sec = tf_seconds(&base)?;
    let intraday = sec < 86400.0;
    let ratio = ratio_of(tf, &base)?;
    let want = jsval::min(limit * ratio + ratio, 60000.0);
    // Futures trade about 23 hours a day, 5 days a week.
    let days = if intraday { ((want * sec) / 82800.0 * 1.5).ceil() + 4.0 } else { (want * 1.5).ceil() + 5.0 };
    let since = iso_day(now(st) - days * 86400e3);
    let url = format!(
        "{}/futures/v1/aggs/{}?resolution={}&window_start.gte={since}&sort=window_start.desc&limit=50000",
        hosts(st).polygon,
        jsval::encode_uri_component(contract),
        lookup(FUT_RES, &base)
    );
    let mut out: Vec<Candle> = vec![];
    polygon_pages(st, url, want, |r| {
        let t = if intraday {
            (jsval::to_number(r.get("window_start")) / 1e9).floor()
        } else {
            date_parse(&format!("{}T00:00:00Z", jsval::to_string(r.get("session_end_date")))) / 1000.0
        };
        if !t.is_finite() || r.get("close").is_none_or(Value::is_null) {
            return Ok(false);
        }
        out.push(Candle {
            time: t,
            open: field(r, "open"),
            high: field(r, "high"),
            low: field(r, "low"),
            close: field(r, "close"),
            volume: or_zero(r, "volume"),
        });
        Ok(true)
    })
    .await?;
    finish(out, &base, tf, limit)
}

/// `futuresChain(root, tf, limit)`: your Polygon key before Yahoo's delayed chart for a CME future.
/// The provider name carries the contract, so the chart's legend shows which one it is.
pub fn futures_chain(st: &AppState, root: &str, tf: &str, limit: f64) -> Chain {
    if polygon_cfg(st).is_none() {
        return vec![];
    }
    let contract = front_contract(root, now(st)).unwrap_or_else(|| "null".into());
    let (s2, c, f) = (st.clone(), contract.clone(), tf.to_string());
    vec![link(format!("Polygon {contract}"), move || Box::pin(async move { polygon_futures_candles(&s2, &c, &f, limit).await }))]
}

// ---------- OANDA (forex, metals, your account's other instruments) ----------

const OANDA_TF: &[(&str, &str)] = &[("1m", "M1"), ("5m", "M5"), ("15m", "M15"), ("30m", "M30"), ("1h", "H1"), ("4h", "H4"), ("1D", "D")];

/// `oandaCandles(instrument, tf, limit)` (OANDA:XAU_USD symbols).
pub async fn oanda_candles(st: &AppState, instrument: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    let k = oanda_cfg(st).ok_or_else(|| AppError::internal("No OANDA token in data/feeds.json"))?;
    let base = native(tf, &keys_of(OANDA_TF))?.ok_or_else(|| AppError::internal(format!("OANDA can't build a {tf} chart")))?;
    let ratio = ratio_of(tf, &base)?;
    let mut q = vec![
        ("price", "M".to_string()),
        ("granularity", lookup(OANDA_TF, &base).to_string()),
        ("count", jsjson::number_to_string(jsval::min(limit * ratio + ratio, 5000.0))), // OANDA's most per request
    ];
    // Daily bars start at UTC midnight, like every other source, rather than OANDA's 5pm New York.
    if base == "1D" {
        q.push(("dailyAlignment", "0".into()));
        q.push(("alignmentTimezone", "UTC".into()));
    }
    let url = format!("{}/v3/instruments/{}/candles?{}", oanda_host(st), jsval::encode_uri_component(instrument), form(&q));
    let j = get_feed(st, "OANDA", &url, &[("Authorization", format!("Bearer {}", s(&k, "token")))]).await?;
    let mut out: Vec<Candle> = vec![];
    for c in list(j.get("candles")) {
        let t = parse_secs(c.get("time"));
        let mid = c.get("mid");
        if !t.is_finite() || !jsval::truthy(mid) {
            continue;
        }
        let mid = mid.unwrap();
        let px = |k: &str| jsval::to_number(mid.get(k));
        out.push(Candle { time: t, open: px("o"), high: px("h"), low: px("l"), close: px("c"), volume: or_zero(c, "volume") });
    }
    finish(out, &base, tf, limit)
}

/// `fxChain(pair, tf, limit)`: your OANDA token before the public sources for forex and metals.
pub fn fx_chain(st: &AppState, pair: &str, tf: &str, limit: f64) -> Chain {
    if !has_oanda(st) {
        return vec![];
    }
    let head = crate::providers::symbols::slice_utf16(pair, 3);
    let instrument = format!("{head}_{}", &pair[head.len()..]);
    let (s2, f) = (st.clone(), tf.to_string());
    vec![link("OANDA".into(), move || Box::pin(async move { oanda_candles(&s2, &instrument, &f, limit).await }))]
}

/// `probes()`: one check per key you added (`npm run doctor`, `/api/probe`).
pub fn probes(st: &AppState) -> Vec<Probe> {
    let mut out: Vec<Probe> = vec![];
    let since = iso_day(now(st) - 10.0 * 86400e3);
    let h = hosts(st);
    if let Some(k) = alpaca_cfg(st) {
        let url = format!(
            "{}/v2/stocks/bars?symbols=SPY&timeframe=1Day&limit=1&start={since}&feed={}",
            h.alpaca,
            jsval::encode_uri_component(&jsval::or_str(k.get("feed"), "iex"))
        );
        let headers = [("APCA-API-KEY-ID", s(&k, "keyId")), ("APCA-API-SECRET-KEY", s(&k, "secretKey"))];
        let s2 = st.clone();
        out.push(("Alpaca (your key)".into(), Box::pin(async move { get_feed(&s2, "Alpaca", &url, &headers).await.map(|_| ()) })));
    }
    if polygon_cfg(st).is_some() {
        let url = format!("{}/v2/aggs/ticker/SPY/range/1/day/{since}/{}?limit=1", h.polygon, iso_day(now(st)));
        let s2 = st.clone();
        out.push((
            "Polygon (your key)".into(),
            Box::pin(async move {
                let key = polygon_cfg(&s2).map(|p| s(&p, "apiKey")).unwrap_or_else(|| "undefined".into());
                get_feed(&s2, "Polygon", &url, &[("Authorization", format!("Bearer {key}"))]).await.map(|_| ())
            }),
        ));
    }
    if has_oanda(st) {
        let url = format!("{}/v3/instruments/EUR_USD/candles?granularity=D&count=1", oanda_host(st));
        let s2 = st.clone();
        out.push((
            "OANDA (your key)".into(),
            Box::pin(async move {
                let token = oanda_cfg(&s2).map(|o| s(&o, "token")).unwrap_or_else(|| "undefined".into());
                get_feed(&s2, "OANDA", &url, &[("Authorization", format!("Bearer {token}"))]).await.map(|_| ())
            }),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_provider_names() {
        assert!(super::is_key_provider("Alpaca (IEX): refused"));
        assert!(super::is_key_provider("Polygon NQZ6"));
        assert!(!super::is_key_provider("Yahoo"));
        assert!(!super::is_key_provider("Polygonal"));
    }

    #[test]
    fn contracts_sessions_and_dates() {
        assert_eq!(front_contract("NQ", date_parse("2026-12-10T14:00:00Z")).as_deref(), Some("NQH7"));
        assert!(in_us_session(date_parse("2026-10-14T13:30:00Z") / 1000.0));
        assert!(!in_us_session(date_parse("2026-10-14T20:00:00Z") / 1000.0));
        assert_eq!(date_parse("2026-10-14T12:00:00.000000000Z"), 1_791_979_200_000.0);
        assert_eq!(date_parse("2026-02-30"), 1_772_409_600_000.0);
        assert!(date_parse("2026-10-14T12Z").is_nan());
        assert_eq!(ratio_of("1W", "1D").unwrap(), 7.0);
    }
}
