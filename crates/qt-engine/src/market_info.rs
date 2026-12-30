//! Earnings and dividend calendars, news, financial statements and key stats
//! (reference/lib/market-info.js): Nasdaq for US stocks, CoinGecko for coin stats, Cointelegraph
//! and Decrypt RSS for crypto headlines.
//!
//! The router calls:
//! * `GET /api/earnings?days=`  -> `earnings(st, Number(q.days) || 5)`
//! * `GET /api/dividends?days=` -> `dividends(st, Number(q.days) || 5)`
//! * `GET /api/news?symbol=`    -> `news(st, q.symbol)`
//! * `GET /api/financials?symbol=&frequency=` -> `financials(st, q.symbol, q.frequency)`
//!
//! Offline (`st.cfg.offline`) the reference answers `[]`, `[]`, `{ items: [], note: "" }` and `null`.
//! Same upstream URLs, headers (Nasdaq's Origin/Referer through `Net::get_json`; the RSS feeds with
//! their own User-Agent and 10 s timeout), cache keys and lifetimes as the reference. Where the
//! reference reads a field of a parsed answer, JavaScript's rules are kept (see `ptq::prop`).
//!
//! `news_for` and `financials_for` take an already resolved symbol (what `providers::resolve`
//! returns); the public functions resolve first, as the reference does. Tests point the upstream
//! hosts at a local server with [`MarketInfo::set_upstream`] and pin the clock with
//! [`MarketInfo::set_now`].

mod fmt;
mod rss;

pub use crate::jsdate::date_parse;
pub use fmt::{locale, math_round, parse_float, to_fixed};
pub use rss::{decode, parse_rss};

use crate::error::{AppError, Result};
use crate::jsval;
use crate::net::NQ_HEADERS;
use crate::providers::{self, Resolved};
use crate::ptq::{get, prop, put, type_error};
use crate::state::AppState;
use futures_util::future::join_all;
use serde_json::{json, Map, Value};
use std::sync::{LazyLock, RwLock};
use std::time::Duration;

/// Test hooks: where upstream requests go and what "now" is. Both unset in normal use.
#[derive(Debug, Default)]
pub struct MarketInfo {
    upstream: RwLock<Option<String>>,
    now_ms: RwLock<Option<f64>>,
}

impl MarketInfo {
    pub fn new(_cfg: &crate::Config, _store: &crate::store::Store) -> MarketInfo {
        MarketInfo::default()
    }

    /// Sends every upstream request to `<base>/<host><path>` instead of `https://<host><path>`
    /// (tests only; error texts still name the real host).
    pub fn set_upstream(&self, base: Option<&str>) {
        *self.upstream.write().unwrap_or_else(|e| e.into_inner()) = base.map(|b| b.trim_end_matches('/').to_string());
    }

    /// Pins `new Date()` for the calendars (tests only).
    pub fn set_now(&self, ms: Option<f64>) {
        *self.now_ms.write().unwrap_or_else(|e| e.into_inner()) = ms;
    }

    fn now(&self) -> f64 {
        self.now_ms.read().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(jsval::now_ms)
    }

    /// The URL to request, and (fake host, real host) when it was redirected.
    fn route(&self, url: &str) -> (String, Option<(String, String)>) {
        let base = self.upstream.read().unwrap_or_else(|e| e.into_inner()).clone();
        match (base, url.strip_prefix("https://")) {
            (Some(b), Some(rest)) => {
                let real = crate::net::Net::host_of(url);
                let fake = crate::net::Net::host_of(&b);
                (format!("{b}/{rest}"), Some((fake, real)))
            }
            _ => (url.to_string(), None),
        }
    }
}

/// providers.js `getJson(url, headers)`.
async fn get_json(st: &AppState, url: &str, headers: &[(&str, &str)]) -> Result<Value> {
    let (u, swap) = st.market_info.route(url);
    st.net.get_json(&u, headers).await.map_err(|mut e| {
        if let Some((fake, real)) = swap {
            e.message = e.message.replace(&fake, &real);
        }
        e
    })
}

/// `a?.b`: `undefined` for null/undefined `a` instead of throwing.
fn oget<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    v.filter(|v| !v.is_null()).and_then(|v| get(v, key))
}

/// `x || fallback` keeping x's own value.
fn or_val(v: Option<&Value>, fallback: Value) -> Value {
    if jsval::truthy(v) {
        v.cloned().unwrap_or(fallback)
    } else {
        fallback
    }
}

/// `(x || []).map(...)`'s input: the array, `[]` for a falsy x, a TypeError for anything else.
fn list_or_empty<'a>(v: Option<&'a Value>, what: &str) -> Result<&'a [Value]> {
    match v {
        Some(Value::Array(a)) => Ok(a),
        v if jsval::truthy(v) => Err(type_error(format!("{what} is not a function"))),
        _ => Ok(&[]),
    }
}

/// market-info.js `num(s)`: `parseFloat` without `$`, `,`, `%` and white space; null if not finite.
fn num(v: Option<&Value>) -> Value {
    let s = match v {
        None | Some(Value::Null) => String::new(),
        v => jsval::to_string(v),
    };
    let cleaned: String = s.chars().filter(|c| !matches!(c, '$' | ',' | '%') && !jsval::JS_WS.contains(c)).collect();
    let x = parse_float(&cleaned);
    if x.is_finite() {
        crate::jsjson::num(x)
    } else {
        Value::Null
    }
}

/// The next n weekdays starting at `now_ms` (UTC dates).
fn weekdays(now_ms: f64, n: f64) -> Vec<String> {
    let mut out = Vec::new();
    let mut d = now_ms;
    while (out.len() as f64) < n {
        let wd = ((d / 86_400_000.0).floor() as i64 + 4).rem_euclid(7);
        if wd != 0 && wd != 6 {
            out.push(jsval::iso_from_ms(d)[..10].to_string());
        }
        d += 86_400_000.0;
    }
    out
}

fn earnings_rows(j: &Value, date: &str) -> Result<Vec<Value>> {
    let rows = list_or_empty(oget(oget(Some(j), "data"), "rows"), "(j?.data?.rows || []).map")?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let time = prop(Some(r), "time")?;
        let symbol = get(r, "symbol");
        let mut m = Map::new();
        m.insert("date".into(), json!(date));
        m.insert("symbol".into(), json!(format!("US:{}", jsval::to_string(symbol))));
        put(&mut m, "ticker", symbol);
        put(&mut m, "name", get(r, "name"));
        let when = match time {
            Some(Value::String(t)) if t == "time-pre-market" => "Before the open",
            Some(Value::String(t)) if t == "time-after-hours" => "After the close",
            _ => "Time not given",
        };
        m.insert("when".into(), json!(when));
        m.insert("marketCap".into(), num(get(r, "marketCap")));
        m.insert("epsForecast".into(), or_val(get(r, "epsForecast"), json!("")));
        m.insert("quarter".into(), or_val(get(r, "fiscalQuarterEnding"), json!("")));
        m.insert("lastYearEps".into(), or_val(get(r, "lastYearEPS"), json!("")));
        out.push(Value::Object(m));
    }
    Ok(out)
}

fn dividend_rows(j: &Value, date: &str) -> Result<Vec<Value>> {
    let rows = list_or_empty(oget(oget(oget(Some(j), "data"), "calendar"), "rows"), "(j?.data?.calendar?.rows || []).map")?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let symbol = prop(Some(r), "symbol")?;
        let mut m = Map::new();
        m.insert("date".into(), json!(date));
        m.insert("symbol".into(), json!(format!("US:{}", jsval::to_string(symbol))));
        put(&mut m, "ticker", symbol);
        put(&mut m, "name", get(r, "companyName"));
        put(&mut m, "exDate", get(r, "dividend_Ex_Date"));
        put(&mut m, "payDate", get(r, "payment_Date"));
        put(&mut m, "recordDate", get(r, "record_Date"));
        put(&mut m, "amount", get(r, "dividend_Rate"));
        put(&mut m, "annual", get(r, "indicated_Annual_Dividend"));
        out.push(Value::Object(m));
    }
    Ok(out)
}

/// One calendar: the next `days` weekdays (1..10), one cached Nasdaq request per day.
async fn calendar(st: &AppState, days: f64, kind: &'static str, rows: fn(&Value, &str) -> Result<Vec<Value>>) -> Result<Value> {
    if st.cfg.offline {
        return Ok(json!([]));
    }
    let dates = weekdays(st.market_info.now(), jsval::min(10.0, jsval::max(1.0, days)));
    let per_day = join_all(dates.into_iter().map(|date| {
        let st2 = st.clone();
        async move {
            let key = format!("{kind}:{date}");
            st2.net
                .cached(&key, Duration::from_secs(30 * 60), {
                    let st3 = st2.clone();
                    async move {
                        let url = format!("https://api.nasdaq.com/api/calendar/{kind}?date={date}");
                        let j = get_json(&st3, &url, NQ_HEADERS).await?;
                        rows(&j, &date)
                    }
                })
                .await
                .unwrap_or_default()
        }
    }))
    .await;
    Ok(Value::Array(per_day.into_iter().flatten().collect()))
}

/// `earnings(days)`: the next `days` weekdays' earnings rows.
pub async fn earnings(st: &AppState, days: f64) -> Result<Value> {
    calendar(st, days, "earnings", earnings_rows).await
}

/// `dividends(days)`.
pub async fn dividends(st: &AppState, days: f64) -> Result<Value> {
    calendar(st, days, "dividends", dividend_rows).await
}

// ---------------------------------------------------------------- news

const CRYPTO_EXCHANGES: &[&str] = &["BINANCE", "COINBASE", "KRAKEN", "BYBIT", "BLOFIN"];

fn coin_names(base: &str) -> Option<&'static [&'static str]> {
    Some(match base {
        "BTC" => &["bitcoin", "btc"],
        "ETH" => &["ethereum", "ether", "eth"],
        "SOL" => &["solana", "sol"],
        "XRP" => &["xrp", "ripple"],
        "BNB" => &["bnb", "binance coin"],
        "DOGE" => &["dogecoin", "doge"],
        "ADA" => &["cardano", "ada"],
        "AVAX" => &["avalanche", "avax"],
        "LINK" => &["chainlink", "link"],
        "DOT" => &["polkadot"],
        "LTC" => &["litecoin", "ltc"],
        "TRX" => &["tron", "trx"],
        "TON" => &["toncoin", "ton"],
        "SHIB" => &["shiba inu", "shib"],
        "PEPE" => &["pepe"],
        "SUI" => &["sui"],
        "NEAR" => &["near protocol", "near"],
        "ZEC" => &["zcash", "zec"],
        _ => return None,
    })
}

/// A JavaScript `/i` regex (no `u` flag) compares characters after this.
fn canon(c: char) -> char {
    let mut up = c.to_uppercase();
    match (up.next(), up.next()) {
        (Some(u), None) if !((c as u32) >= 128 && (u as u32) < 128) => u,
        _ => c,
    }
}

/// `/\b(w1|w2|...)\b/i.test(text)`: `\b` is JavaScript's ASCII word boundary.
fn mentions(text: &str, words: &[String]) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let word = |i: Option<usize>| i.and_then(|i| chars.get(i)).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_');
    let boundary = |i: usize| word(i.checked_sub(1)) != word(Some(i));
    for i in 0..=chars.len() {
        if !boundary(i) {
            continue;
        }
        for w in words {
            let wc: Vec<char> = w.chars().collect();
            let end = i + wc.len();
            if end <= chars.len() && (0..wc.len()).all(|k| canon(chars[i + k]) == canon(wc[k])) && boundary(end) {
                return true;
            }
        }
    }
    false
}

/// Node's `res.text()`: UTF-8, a leading BOM dropped.
fn utf8_text(bytes: &[u8]) -> String {
    let t = String::from_utf8_lossy(bytes);
    t.strip_prefix('\u{feff}').map(str::to_string).unwrap_or_else(|| t.into_owned())
}

async fn feed(st: &AppState, url: &str, name: &str) -> Vec<Value> {
    let (u, _) = st.market_info.route(url);
    let res = st
        .net
        .client()
        .get(u.as_str())
        .header("User-Agent", "Mozilla/5.0 QuantTerminal")
        .timeout(Duration::from_millis(10_000))
        .send()
        .await;
    match res {
        Ok(r) if r.status().is_success() => match r.bytes().await {
            Ok(b) => parse_rss(&utf8_text(&b), name),
            Err(_) => vec![],
        },
        _ => vec![],
    }
}

/// `cryptoNews()`: both feeds, newest first (stable sort; undated items count as 0).
async fn crypto_news(st: &AppState) -> Result<Vec<Value>> {
    let st2 = st.clone();
    st.net
        .cached("news:crypto", Duration::from_secs(10 * 60), async move {
            let (a, b) = tokio::join!(
                feed(&st2, "https://cointelegraph.com/rss", "Cointelegraph"),
                feed(&st2, "https://decrypt.co/feed", "Decrypt")
            );
            let mut all: Vec<Value> = a.into_iter().chain(b).collect();
            let t = |v: &Value| v.get("time").and_then(Value::as_f64).unwrap_or(0.0);
            all.sort_by(|x, y| t(y).partial_cmp(&t(x)).unwrap_or(std::cmp::Ordering::Equal));
            Ok(all)
        })
        .await
}

static NEWS_STRIP: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"-|\.P$").unwrap());
static NEWS_QUOTE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(USDT|USDC|FDUSD|USD|BTC|ETH|EUR)$").unwrap());

/// `news(symbol)`: `{ items: [{ title, url, source, time, ago, summary }], note }`.
pub async fn news(st: &AppState, symbol: Option<&str>) -> Result<Value> {
    if st.cfg.offline {
        return Ok(json!({ "items": [], "note": "" }));
    }
    let sym = providers::resolve(st, symbol.unwrap_or("")).await?;
    news_for(st, &sym).await
}

fn nasdaq_news_rows(rows: &[Value]) -> Result<Vec<Value>> {
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let title = prop(Some(r), "title")?;
        let url = match get(r, "url") {
            Some(Value::String(u)) if u.starts_with("http") => u.clone(),
            None | Some(Value::Null) | Some(Value::String(_)) => format!("https://www.nasdaq.com{}", jsval::to_string(get(r, "url"))),
            Some(_) => return Err(type_error("r.url?.startsWith is not a function")),
        };
        let mut m = Map::new();
        put(&mut m, "title", title);
        m.insert("url".into(), json!(url));
        put(&mut m, "source", get(r, "publisher"));
        let t = date_parse(&jsval::to_string(get(r, "created")));
        m.insert("time".into(), if t.is_nan() || t == 0.0 { Value::Null } else { crate::jsjson::num(t) });
        put(&mut m, "ago", get(r, "ago"));
        m.insert("summary".into(), or_val(get(r, "description"), json!("")));
        out.push(Value::Object(m));
    }
    Ok(out)
}

/// `news()` for a resolved symbol.
pub async fn news_for(st: &AppState, sym: &Resolved) -> Result<Value> {
    if CRYPTO_EXCHANGES.contains(&sym.exchange.as_str()) {
        let b = NEWS_STRIP.replace_all(&sym.ticker, "");
        let b = NEWS_QUOTE.replace(&b, "").into_owned();
        let b = if b == "XBT" { "BTC".to_string() } else { b };
        let base = if b.is_empty() { "BTC".to_string() } else { b };
        let all = crypto_news(st).await?;
        let words: Vec<String> = match coin_names(&base) {
            Some(w) => w.iter().map(|s| s.to_string()).collect(),
            None => vec![base.to_lowercase()],
        };
        let hits: Vec<Value> = all
            .iter()
            .filter(|n| {
                let text = format!("{} {}", jsval::to_string(n.get("title")), jsval::to_string(n.get("summary")));
                mentions(&text, &words)
            })
            .cloned()
            .collect();
        return Ok(if hits.len() >= 3 {
            json!({ "items": hits.into_iter().take(30).collect::<Vec<_>>(), "note": format!("Headlines mentioning {base}") })
        } else {
            json!({
                "items": all.into_iter().take(30).collect::<Vec<_>>(),
                "note": format!("Few headlines mention {base} right now, so these are the latest crypto headlines"),
            })
        });
    }
    if sym.exchange == "US" {
        let ticker = sym.ticker.clone();
        let st2 = st.clone();
        let items: Vec<Value> = st
            .net
            .cached(&format!("news:{ticker}"), Duration::from_secs(10 * 60), async move {
                for cls in ["stocks", "etf", "index"] {
                    let q = jsval::encode_uri_component(&format!("{}|{cls}", ticker.to_lowercase()));
                    let url = format!("https://api.nasdaq.com/api/news/topic/articlebysymbol?q={q}&offset=0&limit=30&fallback=true");
                    let j = get_json(&st2, &url, NQ_HEADERS).await.ok();
                    let rows = oget(oget(j.as_ref(), "data"), "rows");
                    let rows = if jsval::truthy(rows) { rows } else { None };
                    let n = match rows {
                        None => None,
                        Some(Value::Array(a)) => Some(json!(a.len())),
                        Some(Value::String(s)) => Some(json!(s.encode_utf16().count())),
                        Some(r) => get(r, "length").cloned(),
                    };
                    if jsval::truthy(n.as_ref()) {
                        let Some(Value::Array(a)) = rows else { return Err(type_error("rows.map is not a function")) };
                        return nasdaq_news_rows(a);
                    }
                }
                Ok(vec![])
            })
            .await?;
        let note = if items.is_empty() {
            format!("No headlines found for {}", sym.ticker)
        } else {
            format!("Headlines for {} from Nasdaq", sym.ticker)
        };
        return Ok(json!({ "items": items, "note": note }));
    }
    Ok(json!({ "items": [], "note": "Headlines are available for crypto and US stocks." }))
}

// ---------------------------------------------------------------- fundamentals

/// `Object.keys(v)` for what JSON can hold (integer-like keys first, as JavaScript lists them).
fn keys_of(v: &Value) -> Vec<String> {
    match v {
        Value::Object(m) => crate::jsjson::js_key_order(m).into_iter().map(|(k, _)| k.clone()).collect(),
        Value::Array(a) => (0..a.len()).map(|i| i.to_string()).collect(),
        Value::String(s) => (0..s.encode_utf16().count()).map(|i| i.to_string()).collect(),
        _ => vec![],
    }
}

/// `v[k]` for those keys (a string's characters by UTF-16 index).
fn index(v: &Value, k: &str) -> Option<Value> {
    match v {
        Value::String(s) => {
            let i: usize = k.parse().ok()?;
            let units: Vec<u16> = s.encode_utf16().collect();
            units.get(i).map(|u| json!(String::from_utf16_lossy(&[*u])))
        }
        v => get(v, k).cloned(),
    }
}

/// market-info.js `table(t)`.
fn table(t: Option<&Value>) -> Result<Value> {
    let headers = oget(t, "headers");
    let rows = oget(t, "rows");
    if !jsval::truthy(headers) || !jsval::truthy(rows) {
        return Ok(Value::Null);
    }
    let (headers, rows) = (headers.expect("truthy"), rows.expect("truthy"));
    let keys: Vec<String> = keys_of(headers).into_iter().filter(|k| k != "value1").collect();
    let Value::Array(rows) = rows else { return Err(type_error("t.rows.map is not a function")) };
    let periods: Vec<Value> = keys.iter().map(|k| index(headers, k).unwrap_or(Value::Null)).collect();
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let label = prop(Some(r), "value1")?;
        let mut m = Map::new();
        put(&mut m, "label", label);
        let values: Vec<Value> = keys
            .iter()
            .map(|k| match index(r, k) {
                None | Some(Value::Null) => json!(""),
                Some(v) => v,
            })
            .collect();
        m.insert("values".into(), Value::Array(values));
        out.push(Value::Object(m));
    }
    Ok(json!({ "periods": periods, "rows": out }))
}

static COIN_P: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\.P$").unwrap());
static COIN_SEP: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[-/]").unwrap());
static COIN_QUOTE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^(.+?)(USDT|USDC|FDUSD|BUSD|TUSD|USD|EUR|GBP|BTC|ETH)$").unwrap());

/// market-info.js `coinOf(ticker)`: the coin behind a crypto pair (SOLUSDT, SOL-USD, SOLUSDT.P -> SOL).
pub fn coin_of(ticker: &str) -> Option<String> {
    let u = ticker.to_uppercase();
    let u = COIN_P.replace(&u, "");
    let u = COIN_SEP.replace_all(&u, "");
    let u = COIN_QUOTE.replace(&u, "$1").into_owned();
    (!u.is_empty()).then_some(u)
}

fn to_num(v: &Value) -> f64 {
    jsval::to_number(Some(v))
}

/// `big(v)`: `$1.23T`, `$4.56B`, `$7.89M` or `$1,234`.
fn big(v: Option<&Value>) -> Value {
    let Some(v) = v.filter(|v| !v.is_null()) else { return Value::Null };
    let x = to_num(v);
    json!(if x >= 1e12 {
        format!("${}T", to_fixed(x / 1e12, 2))
    } else if x >= 1e9 {
        format!("${}B", to_fixed(x / 1e9, 2))
    } else if x >= 1e6 {
        format!("${}M", to_fixed(x / 1e6, 2))
    } else {
        format!("${}", locale(math_round(x), None))
    })
}

fn count(v: Option<&Value>) -> Value {
    match v.filter(|v| !v.is_null()) {
        None => Value::Null,
        Some(v) => json!(locale(math_round(to_num(v)), None)),
    }
}

/// `usd(v)`: `$` and `v.toLocaleString("en-US", { maximumSignificantDigits: 6 })`.
fn usd(v: Option<&Value>) -> Value {
    match v.filter(|v| !v.is_null()) {
        None => Value::Null,
        Some(Value::Number(n)) => json!(format!("${}", locale(n.as_f64().unwrap_or(f64::NAN), Some(6)))),
        Some(v) => json!(format!("${}", jsval::to_string(Some(v)))),
    }
}

fn pct(v: Option<&Value>) -> Result<Value> {
    match v.filter(|v| !v.is_null()) {
        None => Ok(Value::Null),
        Some(Value::Number(n)) => Ok(json!(format!("{}%", to_fixed(n.as_f64().unwrap_or(f64::NAN), 1)))),
        Some(_) => Err(type_error("v.toFixed is not a function")),
    }
}

/// `day(d)`: the first 10 characters (`""` for a falsy d).
fn day(d: Option<&Value>) -> String {
    if jsval::truthy(d) {
        crate::providers::symbols::slice_utf16(&jsval::to_string(d), 10)
    } else {
        String::new()
    }
}

/// `c.x && \`...\``: the text when x is truthy, else x itself.
fn and_then(x: Option<&Value>, f: impl FnOnce() -> String) -> Option<Value> {
    if jsval::truthy(x) {
        Some(json!(f()))
    } else {
        x.cloned()
    }
}

fn coin_stats(c: &Value) -> Result<Vec<Value>> {
    let f = |k: &str| get(c, k);
    let rows: Vec<(&str, Option<Value>)> = vec![
        ("Name", f("name").cloned()),
        ("Market cap rank", and_then(f("market_cap_rank"), || format!("#{}", jsval::to_string(f("market_cap_rank"))))),
        ("Market cap", Some(big(f("market_cap")))),
        ("Fully diluted value", Some(big(f("fully_diluted_valuation")))),
        ("24h volume", Some(big(f("total_volume")))),
        ("Price", Some(usd(f("current_price")))),
        ("24h change", Some(pct(f("price_change_percentage_24h"))?)),
        ("Circulating supply", Some(count(f("circulating_supply")))),
        ("Total supply", Some(count(f("total_supply")))),
        ("Max supply", Some(if jsval::truthy(f("max_supply")) { count(f("max_supply")) } else { json!("No cap") })),
        (
            "All-time high",
            and_then(f("ath"), || format!("{} ({})", jsval::to_string(Some(&usd(f("ath")))), day(f("ath_date")))),
        ),
        ("From all-time high", Some(pct(f("ath_change_percentage"))?)),
        (
            "All-time low",
            and_then(f("atl"), || format!("{} ({})", jsval::to_string(Some(&usd(f("atl")))), day(f("atl_date")))),
        ),
    ];
    Ok(rows
        .into_iter()
        .filter(|(_, v)| jsval::truthy(v.as_ref()))
        .map(|(label, v)| json!({ "label": label, "value": v.expect("truthy") }))
        .collect())
}

/// Coin stats in place of company statements: market cap, supply, volume, all-time high.
async fn coin_financials(st: &AppState, sym: &Resolved, frequency: &str, coin: String) -> Result<Value> {
    let st2 = st.clone();
    let (id, frequency) = (sym.id.clone(), frequency.to_string());
    st.net
        .cached(&format!("fin:coin:{coin}"), Duration::from_secs(10 * 60), async move {
            let url = format!(
                "https://api.coingecko.com/api/v3/coins/markets?vs_currency=usd&symbols={}",
                jsval::encode_uri_component(&coin.to_lowercase())
            );
            let rows = get_json(&st2, &url, &[]).await?;
            let mut list: Vec<Value> = match rows {
                Value::Array(a) => a,
                _ => vec![],
            };
            let cap = |v: &Value| {
                let m = get(v, "market_cap");
                if jsval::truthy(m) {
                    jsval::to_number(m)
                } else {
                    0.0
                }
            };
            list.sort_by(|a, b| {
                let d = cap(b) - cap(a);
                if d < 0.0 {
                    std::cmp::Ordering::Less
                } else if d > 0.0 {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            });
            let c = list.into_iter().next().filter(|c| jsval::truthy(Some(c)));
            let Some(c) = c else { return Err(AppError::new(404, format!("CoinGecko has no stats for {coin}."))) };
            let stats = coin_stats(&c)?;
            Ok(json!({
                "symbol": id,
                "frequency": frequency,
                "kind": "crypto",
                "coin": coin,
                "stats": stats,
                "nextEarnings": "",
                "income": null,
                "balance": null,
                "cashflow": null,
                "ratios": null,
                "note": "Coins don't file income statements or balance sheets, so these are the coin's market stats in US dollars.",
                "source": "CoinGecko",
            }))
        })
        .await
}

/// `financials(symbol, frequency = "annual")`.
pub async fn financials(st: &AppState, symbol: Option<&str>, frequency: Option<&str>) -> Result<Value> {
    if st.cfg.offline {
        return Ok(Value::Null);
    }
    let sym = providers::resolve(st, symbol.unwrap_or("")).await?;
    financials_for(st, &sym, frequency.unwrap_or("annual")).await
}

static WS_RUN: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(&format!("[{}]+", jsval::JS_WS_CLASS)).unwrap());

/// `financials()` for a resolved symbol.
pub async fn financials_for(st: &AppState, sym: &Resolved, frequency: &str) -> Result<Value> {
    if providers::kind_of(&sym.id) == "crypto" {
        if let Some(coin) = coin_of(&sym.ticker) {
            return coin_financials(st, sym, frequency, coin).await;
        }
    }
    if sym.exchange != "US" {
        return Err(AppError::new(422, "Financial statements are for US-listed stocks."));
    }
    let f = if frequency == "quarterly" { 2 } else { 1 };
    let st2 = st.clone();
    let (ticker, id, frequency) = (sym.ticker.clone(), sym.id.clone(), frequency.to_string());
    st.net
        .cached(&format!("fin:{ticker}:{f}"), Duration::from_secs(6 * 3600), async move {
            let fin_url = format!("https://api.nasdaq.com/api/company/{ticker}/financials?frequency={f}");
            let sum_url = format!("https://api.nasdaq.com/api/quote/{ticker}/summary?assetclass=stocks");
            let ed_url = format!("https://api.nasdaq.com/api/analyst/{ticker}/earnings-date");
            let (fin, sum, ed) = tokio::join!(
                get_json(&st2, &fin_url, NQ_HEADERS),
                get_json(&st2, &sum_url, NQ_HEADERS),
                get_json(&st2, &ed_url, NQ_HEADERS)
            );
            let (fin, sum, ed) = (fin.ok(), sum.ok(), ed.ok());
            let empty = json!({});
            let d = oget(fin.as_ref(), "data").filter(|d| jsval::truthy(Some(d))).unwrap_or(&empty);
            let summary = oget(oget(sum.as_ref(), "data"), "summaryData").filter(|s| jsval::truthy(Some(s))).unwrap_or(&empty);
            let mut stats = Vec::new();
            for k in keys_of(summary) {
                let x = index(summary, &k);
                let label = prop(x.as_ref(), "label")?.cloned();
                let value = get(x.as_ref().expect("not null"), "value").cloned();
                if jsval::truthy(value.as_ref()) && !matches!(&value, Some(Value::String(s)) if s == "N/A") {
                    let mut m = Map::new();
                    put(&mut m, "label", label.as_ref());
                    put(&mut m, "value", value.as_ref());
                    stats.push(Value::Object(m));
                }
            }
            let next = match oget(oget(ed.as_ref(), "data"), "reportText") {
                Some(Value::String(s)) if !s.is_empty() => jsval::trim(&WS_RUN.replace_all(s, " ")).to_string(),
                r if jsval::truthy(r) => return Err(type_error("(ed?.data?.reportText || \"\").replace is not a function")),
                _ => String::new(),
            };
            let income = table(get(d, "incomeStatementTable"))?;
            let balance = table(get(d, "balanceSheetTable"))?;
            let cashflow = table(get(d, "cashFlowTable"))?;
            let ratios = table(get(d, "financialRatiosTable"))?;
            if income.is_null() && stats.is_empty() {
                return Err(AppError::new(
                    404,
                    format!("Nasdaq has no financials for {ticker} (ETFs and funds don't file them)."),
                ));
            }
            Ok(json!({
                "symbol": id,
                "frequency": frequency,
                "stats": stats,
                "nextEarnings": next,
                "income": income,
                "balance": balance,
                "cashflow": cashflow,
                "ratios": ratios,
                "note": "Statement figures are in thousands of US dollars, as Nasdaq reports them.",
                "source": "Nasdaq",
            }))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(coin_of("SOLUSDT").as_deref(), Some("SOL"));
        assert_eq!(coin_of("SOL-USD").as_deref(), Some("SOL"));
        assert_eq!(coin_of("BTCUSDT.P").as_deref(), Some("BTC"));
        assert_eq!(coin_of("ETHBTC").as_deref(), Some("ETH"));
        assert_eq!(coin_of("BTC").as_deref(), Some("BTC"));
        assert_eq!(weekdays(1796256000000.0, 3.0), vec!["2026-12-03", "2026-12-04", "2026-12-07"]);
        let w = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(mentions("Big SOL news", &w(&["solana", "sol"])));
        assert!(!mentions("solar power", &w(&["solana", "sol"])));
        assert!(mentions("near-term NEAR", &w(&["near protocol", "near"])));
        assert_eq!(num(Some(&json!("$256,750,928,000"))), json!(256750928000.0));
        assert_eq!(num(Some(&json!("N/A"))), Value::Null);
    }
}
