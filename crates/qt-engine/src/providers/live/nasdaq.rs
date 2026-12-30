//! Nasdaq (providers.js): US stocks, ETFs and the NDX/COMP indices: daily history, today's
//! intraday points, the screener (full list + live quotes on the 200 biggest) and live quotes.

use super::{enc, hosts, jnum, lock, plain};
use crate::error::{AppError, Result};
use crate::jsjson;
use crate::jsval;
use crate::net::NQ_HEADERS;
use crate::providers::{dedupe, mark};
use crate::series::{self, Candle};
use crate::state::AppState;
use indexmap::IndexMap;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

static FLOAT_PREFIX: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^[+-]?(Infinity|([0-9]+\.?[0-9]*|\.[0-9]+)([eE][+-]?[0-9]+)?)").unwrap());

/// providers.js `num(s)`: `parseFloat` after dropping `$`, `,`, `%` and white space; 0 when that
/// isn't a finite number (or `s` is null/undefined).
pub fn nasdaq_num(s: Option<&Value>) -> f64 {
    let Some(v) = s.filter(|v| !v.is_null()) else { return 0.0 };
    let text: String = jsval::to_string(Some(v))
        .chars()
        .filter(|c| !matches!(c, '$' | ',' | '%') && !jsval::JS_WS.contains(c))
        .collect();
    let x = FLOAT_PREFIX
        .find(&text)
        .map(|m| {
            let t = m.as_str();
            match t.trim_start_matches(['+', '-']) {
                "Infinity" => f64::INFINITY,
                _ => t.parse::<f64>().unwrap_or(f64::NAN),
            }
        })
        .unwrap_or(f64::NAN);
    if x.is_finite() {
        x
    } else {
        0.0
    }
}

fn num(v: Option<&Value>) -> f64 {
    nasdaq_num(v)
}

/// `nasdaqQuery(ticker, pathFn)`: the remembered asset class first, then stocks, etf, index.
async fn nasdaq_query(st: &AppState, ticker: &str, path: impl Fn(&str) -> String) -> Result<Value> {
    let known = lock(&st.providers.live.nq_class).get(ticker).cloned();
    let mut classes: Vec<String> = vec![];
    for c in known.into_iter().chain(["stocks", "etf", "index"].map(String::from)) {
        if !c.is_empty() && !classes.contains(&c) {
            classes.push(c);
        }
    }
    let mut last_err: Option<AppError> = None;
    for cls in classes {
        match st.net.get_json(&path(&cls), NQ_HEADERS).await {
            Ok(j) => {
                if jsval::truthy(j.get("data")) {
                    lock(&st.providers.live.nq_class).insert(ticker.to_string(), cls);
                    mark(st, "nasdaq", true, None);
                    return Ok(j);
                }
                let m = j.pointer("/status/bCodeMessage/0/errorMessage");
                last_err = Some(plain(if jsval::truthy(m) { jsval::to_string(m) } else { format!("Nasdaq has no data for {ticker}") }));
            }
            Err(e) => last_err = Some(e),
        }
    }
    let e = last_err.unwrap_or_else(|| plain(format!("Nasdaq has no data for {ticker}")));
    // mark("nasdaq", lastErr?.status ? false : true, ...): only an HTTP status counts against it.
    if super::has_http_status(&e) {
        mark(st, "nasdaq", false, Some(&e.message));
    } else {
        mark(st, "nasdaq", true, None);
    }
    Err(e)
}

/// providers.js `nyWallToUtc(ms)`: Nasdaq stamps intraday points with New York wall-clock time
/// written as if it were UTC.
pub fn ny_wall_to_utc(ms: f64) -> f64 {
    let wall_hour = ((ms / 3_600_000.0).floor()).rem_euclid(24.0) as i32;
    for h in [4.0, 5.0] {
        let utc = ms + h * 3600e3;
        if crate::tz::ny_hour_at((utc / 1000.0).floor()) == wall_hour {
            return utc;
        }
    }
    ms + 5.0 * 3600e3
}

/// `nasdaqToday(ticker)`: today's regular-session points and the day's volume.
async fn nasdaq_today(st: &AppState, ticker: &str) -> Result<(Vec<(f64, f64)>, f64)> {
    let host = hosts(st).nasdaq.clone();
    let t = enc(ticker);
    let j = nasdaq_query(st, ticker, |cls| format!("{host}/api/quote/{t}/chart?assetclass={cls}")).await?;
    let pts = j
        .pointer("/data/chart")
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    let x = jnum(p.get("x"));
                    let ms = x.trunc();
                    if !ms.is_finite() {
                        return None;
                    }
                    let day_ms = ms.rem_euclid(86_400_000.0);
                    let mins = (day_ms / 3_600_000.0).floor() * 60.0 + ((day_ms / 60_000.0).floor() % 60.0);
                    (mins >= 570.0 && mins < 960.0).then(|| (x, jnum(p.get("y")))) // 09:30-16:00 New York
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((pts, num(j.pointer("/data/volume"))))
}

/// `nasdaqCandles(ticker, tf, limit)`.
pub(crate) async fn nasdaq_candles(st: &AppState, ticker: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    let tail = |v: Vec<Candle>| {
        let s = jsval::tail_start(v.len(), limit);
        v[s..].to_vec()
    };
    if series::is_intraday(tf).map_err(plain)? {
        let (pts, _) = nasdaq_today(st, ticker).await?;
        let minute: Vec<Candle> = pts
            .iter()
            .map(|&(x, y)| {
                let t = (ny_wall_to_utc(x) / 1000.0 / 60.0).floor() * 60.0;
                Candle { time: t, open: y, high: y, low: y, close: y, volume: 0.0 }
            })
            .collect();
        return Ok(tail(series::resample(&dedupe(minute), tf).map_err(plain)?));
    }
    let now = jsval::now_ms();
    let to = &jsval::iso_from_ms(now)[..10];
    let from = jsval::iso_from_ms(now - 3653.0 * 86400e3); // Nasdaq serves up to ~10 years
    let from = &from[..10];
    let host = hosts(st).nasdaq.clone();
    let t = enc(ticker);
    let j = nasdaq_query(st, ticker, |cls| {
        format!("{host}/api/quote/{t}/historical?assetclass={cls}&fromdate={from}&limit=9999&todate={to}")
    })
    .await?;
    let rows: &[Value] = j.pointer("/data/tradesTable/rows").and_then(|r| r.as_array()).map(|a| a.as_slice()).unwrap_or(&[]);
    let mut daily: Vec<Candle> = rows
        .iter()
        .map(|r| {
            let parts: Vec<f64> = jsval::to_string(r.get("date")).split('/').map(jsval::string_to_number).collect();
            let g = |i: usize| parts.get(i).copied().unwrap_or(f64::NAN);
            let (m, d, y) = (g(0), g(1), g(2));
            let time = if m.is_finite() && d.is_finite() && y.is_finite() {
                // Date.UTC(y, m - 1, d) / 1000 (month and day overflow roll over, as in JS)
                let y = if (0.0..=99.0).contains(&y.trunc()) { y.trunc() + 1900.0 } else { y.trunc() };
                let mm = m.trunc() - 1.0;
                let ym = y + (mm / 12.0).floor();
                let mn = mm.rem_euclid(12.0);
                (series::days_from_civil(ym as i64, mn as i64 + 1, 1) as f64 + d.trunc() - 1.0) * 86400.0
            } else {
                f64::NAN
            };
            Candle {
                time,
                open: num(r.get("open")),
                high: num(r.get("high")),
                low: num(r.get("low")),
                close: num(r.get("close")),
                volume: num(r.get("volume")),
            }
        })
        .filter(|b| b.close > 0.0)
        .collect();
    daily.reverse();
    for b in daily.iter_mut() {
        if b.open == 0.0 {
            b.open = b.close;
            if b.high == 0.0 {
                b.high = b.close;
            }
            if b.low == 0.0 {
                b.low = b.close;
            }
        }
    }
    // Today's session isn't in the history table until the close, so build it from the intraday feed.
    if let Ok((pts, volume)) = nasdaq_today(st, ticker).await {
        if !pts.is_empty() {
            let day = (pts[0].0 / 86400e3).floor() * 86400.0;
            if daily.last().is_none_or(|b| b.time < day) {
                let ys: Vec<f64> = pts.iter().map(|p| p.1).collect();
                daily.push(Candle {
                    time: day,
                    open: ys[0],
                    high: ys.iter().copied().fold(f64::NEG_INFINITY, jsval::max),
                    low: ys.iter().copied().fold(f64::INFINITY, jsval::min),
                    close: ys[ys.len() - 1],
                    volume,
                });
            }
        }
    }
    if tf == "1D" {
        Ok(tail(daily))
    } else {
        Ok(tail(series::resample(&daily, tf).map_err(plain)?))
    }
}

fn truthy_or(v: Option<&Value>, fallback: Value) -> Value {
    if jsval::truthy(v) {
        v.unwrap().clone()
    } else {
        fallback
    }
}

/// `nasdaqScreener(kind)`: the full list (cached 6 hours, last-close data) with live quotes on the
/// 200 biggest (the result cached a minute).
pub(crate) async fn nasdaq_screener(st: &AppState, kind: &str) -> Result<Value> {
    let s2 = st.clone();
    let kind = kind.to_string();
    st.net
        .cached(&format!("nq:screener:{kind}"), Duration::from_secs(60), async move {
            let st = s2;
            let url = format!("{}/api/screener/{kind}?tableonly=true&limit=25&offset=0&download=true", hosts(&st).nasdaq);
            let s3 = st.clone();
            let full: Value = st
                .net
                .cached(&format!("nq:screener-full:{kind}"), Duration::from_secs(6 * 3600), async move {
                    s3.net.get_json(&url, NQ_HEADERS).await
                })
                .await?;
            let raw = full
                .pointer("/data/rows")
                .filter(|v| jsval::truthy(Some(v)))
                .or_else(|| full.pointer("/data/data/rows").filter(|v| jsval::truthy(Some(v))));
            let raw: &[Value] = match raw {
                Some(Value::Array(a)) => a,
                Some(_) => return Err(plain("raw.map is not a function")),
                None => &[],
            };
            mark(&st, "nasdaq", true, None);
            static BAD: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"[\^/]").unwrap());
            let mut rows: Vec<Map<String, Value>> = vec![];
            for r in raw {
                // r.symbol?.trim()
                let ticker = r.get("symbol").and_then(|s| s.as_str()).map(|s| jsval::trim(s).to_string());
                let Some(ticker) = ticker.filter(|t| !t.is_empty() && !BAD.is_match(t)) else { continue };
                let mut m = Map::new();
                m.insert("ticker".into(), Value::String(ticker.clone()));
                m.insert("symbol".into(), Value::String(format!("US:{ticker}")));
                m.insert("name".into(), truthy_or(super::or_val(r.get("name"), r.get("companyName")), Value::String(String::new())));
                let price = present_or(r.get("lastsale"), r.get("lastSalePrice"));
                let change = present_or(r.get("pctchange"), r.get("percentageChange"));
                m.insert("price".into(), jsjson::num(num(price)));
                m.insert("changePct".into(), jsjson::num(num(change)));
                m.insert("volume".into(), jsjson::num(num(r.get("volume"))));
                m.insert("marketCap".into(), jsjson::num(num(r.get("marketCap"))));
                m.insert("sector".into(), truthy_or(r.get("sector"), Value::String(if kind == "etf" { "ETF".into() } else { String::new() })));
                m.insert("industry".into(), truthy_or(r.get("industry"), Value::String(String::new())));
                m.insert("country".into(), truthy_or(r.get("country"), Value::String(String::new())));
                m.insert("live".into(), Value::Bool(false));
                rows.push(m);
            }
            let cap = |m: &Map<String, Value>| m.get("marketCap").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let mut order: Vec<usize> = (0..rows.len()).collect();
            order.sort_by(|&x, &y| cap(&rows[y]).partial_cmp(&cap(&rows[x])).unwrap_or(std::cmp::Ordering::Equal));
            order.truncate(200);
            let tickers: Vec<String> = order.iter().map(|&i| rows[i]["ticker"].as_str().unwrap_or("").to_string()).collect();
            let class = if kind == "etf" { "etf" } else { "stocks" };
            if let Ok(live) = nasdaq_live_quotes(&st, &tickers, Some(class)).await {
                for &i in &order {
                    let t = rows[i]["ticker"].as_str().unwrap_or("").to_string();
                    let Some(l) = live.get(&t) else { continue };
                    if !jsval::truthy(l.get("price")) {
                        continue;
                    }
                    let r = &mut rows[i];
                    r.insert("price".into(), l["price"].clone());
                    r.insert("changePct".into(), l["changePct"].clone());
                    let vol = if jsval::truthy(l.get("volume")) { l["volume"].clone() } else { r["volume"].clone() };
                    r.insert("volume".into(), vol);
                    r.insert("live".into(), Value::Bool(true));
                }
            }
            Ok(Value::Array(rows.into_iter().map(Value::Object).collect()))
        })
        .await
}

/// The ETF list for `nasdaqLiveQuotes` (boxed: the screener itself calls the live quotes).
fn etf_screener(st: AppState) -> futures_util::future::BoxFuture<'static, Result<Value>> {
    Box::pin(async move { nasdaq_screener(&st, "etf").await })
}

/// `a ?? b`.
fn present_or<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    match a {
        Some(v) if !v.is_null() => Some(v),
        _ => b,
    }
}

/// `nasdaqLiveQuotes(tickers, defaultClass)`: `ticker -> { price, changePct, volume, status }`,
/// 20 per request, each request cached 5 s.
pub(crate) async fn nasdaq_live_quotes(st: &AppState, tickers: &[String], default_class: Option<&str>) -> Result<IndexMap<String, Value>> {
    let etfs: HashSet<String> = if default_class.is_some() {
        HashSet::new()
    } else {
        match etf_screener(st.clone()).await {
            Ok(Value::Array(rows)) => rows.iter().map(|r| jsval::to_string(r.get("ticker"))).collect(),
            _ => HashSet::new(),
        }
    };
    let host = hosts(st).nasdaq.clone();
    let classes = lock(&st.providers.live.nq_class).clone();
    let jobs = tickers.chunks(20).map(|chunk| {
        let qs = chunk
            .iter()
            .map(|t| {
                let cls = classes.get(t).cloned().or_else(|| default_class.map(String::from)).unwrap_or_else(|| {
                    if etfs.contains(t) {
                        "etf".into()
                    } else if ["NDX", "COMP", "RUT", "DJI"].contains(&t.as_str()) {
                        "index".into()
                    } else {
                        "stocks".into()
                    }
                });
                format!("symbol={}", enc(&format!("{}|{cls}", t.to_lowercase())))
            })
            .collect::<Vec<_>>()
            .join("&");
        let (st, url) = (st.clone(), format!("{host}/api/quote/watchlist?{qs}"));
        async move {
            let s2 = st.clone();
            st.net.cached(&format!("nq:wl:{qs}"), Duration::from_millis(5000), async move { s2.net.get_json(&url, NQ_HEADERS).await }).await
        }
    });
    let pages = futures_util::future::try_join_all(jobs).await?;
    let mut out = IndexMap::new();
    for j in pages {
        let Some(rows) = j.get("data").filter(|d| jsval::truthy(Some(d))).and_then(|d| d.as_array()) else { continue };
        for r in rows {
            let mut m = Map::new();
            m.insert("price".into(), jsjson::num(num(r.get("lastSalePrice"))));
            m.insert("changePct".into(), jsjson::num(num(r.get("percentageChange"))));
            m.insert("volume".into(), jsjson::num(num(r.get("volume"))));
            if let Some(s) = r.get("marketStatus") {
                m.insert("status".into(), s.clone());
            }
            out.insert(jsval::to_string(r.get("symbol")), Value::Object(m));
        }
    }
    Ok(out)
}

/// `usTickerSet()`: the US stock tickers from the screener, kept for the life of the server (an
/// empty set too, when Nasdaq didn't answer the first time).
pub(crate) async fn us_ticker_set(st: &AppState) -> Arc<HashSet<String>> {
    if let Some(s) = lock(&st.providers.live.us_tickers).clone() {
        return s;
    }
    let set = match nasdaq_screener(st, "stocks").await {
        Ok(Value::Array(rows)) => rows.iter().map(|r| jsval::to_string(r.get("ticker"))).collect(),
        _ => HashSet::new(),
    };
    let set = Arc::new(set);
    *lock(&st.providers.live.us_tickers) = Some(set.clone());
    set
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nasdaq_numbers() {
        assert_eq!(nasdaq_num(Some(&json!("$1,234.50"))), 1234.5);
        assert_eq!(nasdaq_num(Some(&json!("-2.5%"))), -2.5);
        assert_eq!(nasdaq_num(Some(&json!("12abc"))), 12.0);
        assert_eq!(nasdaq_num(Some(&json!("N/A"))), 0.0);
        assert_eq!(nasdaq_num(Some(&json!(""))), 0.0);
        assert_eq!(nasdaq_num(None), 0.0);
        assert_eq!(nasdaq_num(Some(&json!(7))), 7.0);
        assert_eq!(nasdaq_num(Some(&json!("1e3"))), 1000.0);
    }

    #[test]
    fn wall_clock() {
        // 2026-07-01 10:00 wall (EDT) -> 14:00 UTC; 2026-01-02 10:00 wall (EST) -> 15:00 UTC.
        let d = |y, m, dd| crate::series::days_from_civil(y, m, dd) as f64 * 86400e3;
        assert_eq!(ny_wall_to_utc(d(2026, 7, 1) + 10.0 * 3600e3), d(2026, 7, 1) + 14.0 * 3600e3);
        assert_eq!(ny_wall_to_utc(d(2026, 1, 2) + 10.0 * 3600e3), d(2026, 1, 2) + 15.0 * 3600e3);
    }
}
