//! Yahoo (providers.js): charts for global symbols, intraday US stocks, forex, metals and the
//! delayed CME futures, plus the India screener (Yahoo's spark quotes). A 429 rests Yahoo for 10
//! minutes (`yahooDownUntil`).

use super::{base_for, enc, finish, hosts, is_429, jnum, plain, rest_yahoo};
use crate::error::Result;
use crate::jsval;
use crate::providers::{dedupe, mark, yahoo_available};
use crate::series::{self, Candle};
use crate::state::AppState;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

/// `YAHOO_NATIVE`: our timeframe -> (Yahoo interval, range).
const YAHOO_NATIVE: &[(&str, &str, &str)] = &[
    ("1m", "1m", "7d"),
    ("2m", "2m", "60d"),
    ("5m", "5m", "60d"),
    ("15m", "15m", "60d"),
    ("30m", "30m", "60d"),
    ("1h", "60m", "730d"),
    ("1D", "1d", "20y"),
    ("1W", "1wk", "max"),
    ("1M", "1mo", "max"),
];

/// `yahooCandles(symbol, tf, limit, { fresh })`.
pub(crate) async fn yahoo_candles(st: &AppState, symbol: &str, tf: &str, limit: f64, fresh: bool) -> Result<Vec<Candle>> {
    if !yahoo_available(st) {
        return Err(plain("Yahoo is rate limiting this connection (retrying in a few minutes)"));
    }
    let natives: Vec<&str> = YAHOO_NATIVE.iter().map(|(k, _, _)| *k).collect();
    let base = base_for(tf, &natives, "Yahoo")?;
    let (_, interval, range) = YAHOO_NATIVE.iter().find(|(k, _, _)| *k == base).copied().unwrap_or(("", "", ""));
    let url = format!(
        "{}/v8/finance/chart/{}?interval={interval}&range={range}&includePrePost=false",
        hosts(st).yahoo,
        enc(symbol)
    );
    let j = match st.net.get_json(&url, crate::net::YAHOO_HEADERS).await {
        Ok(j) => j,
        Err(e) => {
            if is_429(&e) {
                rest_yahoo(st);
            }
            mark(st, "yahoo", false, Some(&e.message));
            return Err(e);
        }
    };
    let out = parse_yahoo(&j, &base)?;
    mark(st, "yahoo", true, None);
    let out = if base == tf { out } else { series::resample_js_nulls(&out, tf).map_err(plain)? };
    // On US Thanksgiving 2026 Yahoo's GC=F bars stopped at 04:58 UTC while its last trade kept
    // moving, so gold sat 9 hours behind. A closed market has its last trade inside its last bar.
    let r0 = j.pointer("/chart/result/0");
    let traded = r0.and_then(|r| r.pointer("/meta/regularMarketTime"));
    let last_bar = r0.and_then(|r| r.get("timestamp")).and_then(|t| t.as_array()).and_then(|a| a.last());
    if fresh
        && series::is_intraday(tf).unwrap_or(false)
        && jsval::truthy(traded)
        && jsval::truthy(last_bar)
        && jnum(traded) - jnum(last_bar) > 3600.0
    {
        return Err(plain("Yahoo's chart stopped updating while the price kept moving"));
    }
    finish(out, tf, tf, limit)
}

/// What `yahooCandles` makes of a chart answer before the last `limit` bars are kept: the parsed
/// bars when `tf` is Yahoo's own timeframe `base`, else those resampled to `tf`.
pub fn yahoo_chart_bars(j: &Value, base: &str, tf: &str) -> Result<Vec<Candle>> {
    let out = parse_yahoo(j, base)?;
    if base == tf {
        Ok(out)
    } else {
        series::resample_js_nulls(&out, tf).map_err(plain)
    }
}

/// `Number(v)`, except that `null` stays null (NaN), as the original keeps Yahoo's value as it is.
fn null_as_nan(v: Option<&Value>) -> f64 {
    if v.is_some_and(Value::is_null) {
        f64::NAN
    } else {
        jnum(v)
    }
}

/// `a ?? b` for a JSON lookup: null and missing both fall through.
fn present(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| !x.is_null())
}

/// providers.js `parseYahoo(j, tf)`: Yahoo's chart JSON as bars. The forming intraday bar (stamped
/// with the latest trade time) is snapped to its bar's open on the session grid. A null high or
/// low (a minute without trades) stays null: NaN here, `null` in JSON.
pub fn parse_yahoo(j: &Value, tf: &str) -> Result<Vec<Candle>> {
    let r = j.pointer("/chart/result/0").filter(|r| jsval::truthy(Some(r)));
    let Some(r) = r else {
        let d = j.pointer("/chart/error/description");
        return Err(plain(if jsval::truthy(d) { jsval::to_string(d) } else { "Yahoo returned no data for that symbol".into() }));
    };
    let empty = json!({});
    let q = present(r.pointer("/indicators/quote/0")).unwrap_or(&empty);
    let g = r.pointer("/meta/gmtoffset");
    let off = if jsval::truthy(g) { jnum(g) } else { 0.0 };
    let daily = !series::is_intraday(tf).map_err(plain)?;
    let secs = series::parse_tf(tf).map_err(plain)?.seconds;
    let anchor = present(r.pointer("/meta/currentTradingPeriod/regular/start")).map(|v| jnum(Some(v))).unwrap_or(0.0);
    let col = |k: &str, i: usize| q.get(k).and_then(|a| a.get(i));
    let mut out = vec![];
    let ts: &[Value] = r.get("timestamp").and_then(|t| t.as_array()).map(|a| a.as_slice()).unwrap_or(&[]);
    for (i, tv) in ts.iter().enumerate() {
        if present(col("close", i)).is_none() || present(col("open", i)).is_none() {
            continue;
        }
        let t = jnum(Some(tv));
        let time = if daily { ((t + off) / 86400.0).floor() * 86400.0 } else { t - ((((t - anchor) % secs) + secs) % secs) };
        let vol = col("volume", i);
        out.push(Candle {
            time,
            open: jnum(col("open", i)),
            high: null_as_nan(col("high", i)),
            low: null_as_nan(col("low", i)),
            close: jnum(col("close", i)),
            volume: if jsval::truthy(vol) { jnum(vol) } else { 0.0 },
        });
    }
    Ok(dedupe(out))
}

// ---------------------------------------------------------------- India

/// NSE large caps (Nifty 50 + Nifty Next 50), by sector, as listed in providers.js.
const NSE_SECTORS: &[(&str, &str)] = &[
    ("Energy", "RELIANCE ONGC COALINDIA IOC BPCL GAIL"),
    ("Technology", "TCS INFY HCLTECH WIPRO TECHM LTM NAUKRI"),
    ("Financials", "HDFCBANK ICICIBANK SBIN BAJFINANCE KOTAKBANK AXISBANK BAJAJFINSV INDUSINDBK SBILIFE HDFCLIFE SHRIRAMFIN JIOFIN LICI PFC RECLTD BANKBARODA PNB CANBK CHOLAFIN BAJAJHLDNG ICICIGI ICICIPRULI IRFC"),
    ("Telecom", "BHARTIARTL"),
    ("Consumer", "ITC HINDUNILVR TITAN NESTLEIND BRITANNIA TATACONSUM TRENT ETERNAL DMART GODREJCP DABUR MARICO COLPAL UNITDSPR VBL INDHOTEL"),
    ("Industrials", "LT ADANIENT ADANIPORTS BEL HAL SIEMENS ABB INDIGO IRCTC HAVELLS CGPOWER"),
    ("Autos", "MARUTI M&M TMPV TMCV EICHERMOT BAJAJ-AUTO HEROMOTOCO TVSMOTOR BOSCHLTD MOTHERSON HYUNDAI"),
    ("Healthcare", "SUNPHARMA CIPLA DRREDDY APOLLOHOSP DIVISLAB TORNTPHARM ZYDUSLIFE LUPIN"),
    ("Materials", "ULTRACEMCO ASIANPAINT JSWSTEEL TATASTEEL GRASIM HINDALCO VEDL PIDILITIND AMBUJACEM SHREECEM JINDALSTEL"),
    ("Utilities", "NTPC POWERGRID ADANIPOWER ADANIGREEN TATAPOWER"),
    ("Real estate", "DLF LODHA"),
];

/// providers.js `NSE_TICKERS`: `(ticker, sector)` in the reference's order.
pub fn nse_tickers() -> Vec<(String, String)> {
    NSE_SECTORS
        .iter()
        .flat_map(|(sector, t)| t.split(' ').map(move |ticker| (ticker.to_string(), sector.to_string())))
        .collect()
}

/// providers.js `parseSpark(j)`: `{ yahoo, name, price, changePct, volume }` per quoted symbol.
pub fn parse_spark(j: &Value) -> Vec<Value> {
    let Some(rows) = j.pointer("/spark/result").and_then(|r| r.as_array()) else { return vec![] };
    rows.iter()
        .filter_map(|r| {
            let m = r.pointer("/response/0/meta")?;
            if !jsval::truthy(m.get("regularMarketPrice")) {
                return None;
            }
            let name = super::or_val(m.get("longName"), m.get("shortName"));
            let mut o = serde_json::Map::new();
            if let Some(y) = r.get("symbol") {
                o.insert("yahoo".into(), y.clone());
            }
            o.insert("name".into(), if jsval::truthy(name) { name.unwrap().clone() } else { json!("") });
            o.insert("price".into(), m["regularMarketPrice"].clone());
            o.insert("changePct".into(), present(m.get("regularMarketChangePercent")).cloned().unwrap_or(json!(0)));
            let v = m.get("regularMarketVolume");
            o.insert("volume".into(), if jsval::truthy(v) { v.unwrap().clone() } else { json!(0) });
            Some(Value::Object(o))
        })
        .collect()
}

/// `indiaScreener()`: the NSE list in chunks of 20 symbols (cached a minute).
pub(crate) async fn india_screener(st: &AppState) -> Result<Value> {
    if !yahoo_available(st) {
        return Err(plain("Yahoo is rate limiting this connection, so Indian stocks are back in a few minutes"));
    }
    let s2 = st.clone();
    st.net
        .cached("screener:india", Duration::from_secs(60), async move {
            let st = s2;
            let list = nse_tickers();
            let sector: HashMap<String, String> = list.iter().map(|(t, s)| (format!("{t}.NS"), s.clone())).collect();
            let syms: Vec<String> = list.iter().map(|(t, _)| format!("{t}.NS")).collect();
            let host = hosts(&st).yahoo.clone();
            let jobs = syms.chunks(20).map(|c| {
                let url = format!(
                    "{host}/v7/finance/spark?symbols={}&range=1d&interval=1d",
                    c.iter().map(|s| enc(s)).collect::<Vec<_>>().join(",")
                );
                let net = st.net.clone();
                async move { net.get_json(&url, crate::net::YAHOO_HEADERS).await }
            });
            let parts = match futures_util::future::try_join_all(jobs).await {
                Ok(p) => p,
                Err(e) => {
                    if is_429(&e) {
                        rest_yahoo(&st);
                    }
                    mark(&st, "yahoo", false, Some(&e.message));
                    return Err(e);
                }
            };
            mark(&st, "yahoo", true, None);
            let rows: Vec<Value> = parts
                .iter()
                .flat_map(parse_spark)
                .map(|r| {
                    let y = jsval::to_string(r.get("yahoo"));
                    json!({
                        "ticker": y.strip_suffix(".NS").unwrap_or(&y),
                        "symbol": format!("YAHOO:{y}"),
                        "name": r["name"],
                        "price": r["price"],
                        "changePct": r["changePct"],
                        "volume": r["volume"],
                        "sector": sector.get(&y).cloned().unwrap_or_default(),
                        "live": true,
                    })
                })
                .collect();
            Ok(Value::Array(rows))
        })
        .await
}
