//! Crypto sources (providers.js): Binance spot with its two fallbacks hosts, Binance USD-M
//! futures, Bybit linear perpetuals, BloFin perpetuals, Coinbase, Kraken, their product lists,
//! and the crypto screener.

use super::{base_for, enc, finish, hosts, jnum, lock, nstr, plain, ratio, tf_seconds};
use crate::error::{AppError, Result};
use crate::jsjson;
use crate::jsval;
use crate::providers::{dedupe, mark, Pair, SymbolMap};
use crate::series::{Candle, MAX_BARS};
use crate::state::AppState;
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const SIX_HOURS: Duration = Duration::from_secs(6 * 3600);

// ---------------------------------------------------------------- Binance

/// `binanceGet(p)`: the hosts in order from the last one that answered. Until one has answered,
/// all are asked at once (a firewall that drops Binance then costs one timeout, not three).
pub(crate) async fn binance_get(st: &AppState, p: &str) -> Result<Value> {
    let live = &st.providers.live;
    let bases = hosts(st).binance.clone();
    let n = bases.len();
    if n == 0 {
        return Err(plain("no Binance hosts"));
    }
    let start = live.binance_host_idx.load(Ordering::SeqCst) % n;
    let order: Vec<usize> = (0..n).map(|k| (start + k) % n).collect();
    let mut early = if live.binance_known_good.load(Ordering::SeqCst) {
        None
    } else {
        Some(
            order
                .iter()
                .map(|&i| {
                    let (net, url) = (st.net.clone(), format!("{}{}", bases[i], p));
                    tokio::spawn(async move { net.get_json(&url, &[]).await })
                })
                .collect::<Vec<_>>()
                .into_iter(),
        )
    };
    let mut last_err = None;
    for &idx in &order {
        let r = match early.as_mut().and_then(|it| it.next()) {
            Some(job) => job.await.unwrap_or_else(|e| Err(plain(e.to_string()))),
            None => st.net.get_json(&format!("{}{}", bases[idx], p), &[]).await,
        };
        match r {
            Ok(out) => {
                live.binance_host_idx.store(idx, Ordering::SeqCst);
                live.binance_known_good.store(true, Ordering::SeqCst);
                mark(st, "binance", true, None);
                return Ok(out);
            }
            Err(e) => {
                // 451/403 = blocked in your country; 400 = bad symbol (don't hop hosts for that).
                if e.upstream && e.status == 400 {
                    return Err(e);
                }
                last_err = Some(e);
            }
        }
    }
    live.binance_known_good.store(false, Ordering::SeqCst);
    let e = last_err.unwrap_or_else(|| plain("Binance didn't answer"));
    mark(st, "binance", false, Some(&e.message));
    Err(e)
}

/// `binanceSymbolMap()`: TRADING symbols, cached 6 hours; the last good map (or an empty one) when
/// Binance can't be reached.
pub(crate) async fn binance_symbol_map(st: &AppState) -> Arc<SymbolMap> {
    let s2 = st.clone();
    let got = st
        .net
        .cached("binance:symbols", SIX_HOURS, async move {
            let info = binance_get(&s2, "/api/v3/exchangeInfo").await?;
            let syms = info.get("symbols").and_then(|s| s.as_array()).ok_or_else(|| plain("Cannot read properties of undefined (reading 'filter')"))?;
            let mut m = SymbolMap::new();
            for s in syms.iter().filter(|s| s.get("status").and_then(|v| v.as_str()) == Some("TRADING")) {
                m.insert(
                    jsval::to_string(s.get("symbol")),
                    Pair { base: jsval::to_string(s.get("baseAsset")), quote: jsval::to_string(s.get("quoteAsset")) },
                );
            }
            let m = Arc::new(m);
            *lock(&s2.providers.live.binance_symbols) = Some(m.clone());
            Ok(m)
        })
        .await;
    match got {
        Ok(m) => m,
        Err(_) => lock(&st.providers.live.binance_symbols).clone().unwrap_or_default(),
    }
}

pub(crate) const BINANCE_NATIVE: &[&str] =
    &["1s", "1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "6h", "8h", "12h", "1D", "3D", "1W", "1M"];

fn binance_interval(tf: &str) -> &str {
    match tf {
        "1D" => "1d",
        "3D" => "3d",
        "1W" => "1w",
        t => t,
    }
}

/// `binanceCandles(ticker, tf, limit, futures)`: pages of 1,000 back from now.
pub(crate) async fn binance_candles(st: &AppState, ticker: &str, tf: &str, limit: f64, futures: bool) -> Result<Vec<Candle>> {
    let natives = if futures { &BINANCE_NATIVE[1..] } else { BINANCE_NATIVE };
    let base = base_for(tf, natives, "Binance")?;
    let ratio = ratio(tf, tf_seconds(&base)?)?;
    let want = jsval::min(limit * ratio + ratio, MAX_BARS as f64);
    let mut out: Vec<Candle> = vec![];
    let mut end_time: Option<f64> = None;
    while (out.len() as f64) < want {
        let n = jsval::min(1000.0, want - out.len() as f64);
        let end = match end_time {
            Some(e) if e != 0.0 && !e.is_nan() => format!("&endTime={}", nstr(e)),
            _ => String::new(),
        };
        let q = format!("/klines?symbol={}&interval={}&limit={}{end}", enc(ticker), binance_interval(&base), nstr(n));
        let rows = if futures { binance_futures_get(st, &format!("/fapi/v1{q}")).await? } else { binance_get(st, &format!("/api/v3{q}")).await? };
        let rows = match rows.as_array() {
            Some(r) if !r.is_empty() => r.clone(),
            _ => break,
        };
        let page: Vec<Candle> = rows
            .iter()
            .map(|k| Candle {
                time: jnum(k.get(0)) / 1000.0,
                open: jnum(k.get(1)),
                high: jnum(k.get(2)),
                low: jnum(k.get(3)),
                close: jnum(k.get(4)),
                volume: jnum(k.get(5)),
            })
            .collect();
        end_time = Some(jnum(rows[0].get(0)) - 1.0);
        let got = rows.len() as f64;
        out = page.into_iter().chain(out).collect();
        if got < n {
            break;
        }
    }
    finish(out, &base, tf, limit)
}

// ---------------------------------------------------------------- perpetuals

/// `binanceFuturesGet(p)`.
pub(crate) async fn binance_futures_get(st: &AppState, p: &str) -> Result<Value> {
    match st.net.get_json(&format!("{}{p}", hosts(st).binance_futures), &[]).await {
        Ok(v) => {
            mark(st, "binance-futures", true, None);
            Ok(v)
        }
        Err(e) => {
            mark(st, "binance-futures", false, Some(&e.message));
            Err(e)
        }
    }
}

/// `perpSymbols()`: Binance USD-M perpetuals that are trading.
pub(crate) async fn perp_symbols(st: &AppState) -> Arc<HashSet<String>> {
    let s2 = st.clone();
    st.net
        .cached("binance:perps", SIX_HOURS, async move {
            let info = binance_futures_get(&s2, "/fapi/v1/exchangeInfo").await?;
            let syms = info.get("symbols").and_then(|s| s.as_array()).ok_or_else(|| plain("Cannot read properties of undefined (reading 'filter')"))?;
            Ok(Arc::new(
                syms.iter()
                    .filter(|s| {
                        s.get("contractType").and_then(|v| v.as_str()) == Some("PERPETUAL")
                            && s.get("status").and_then(|v| v.as_str()) == Some("TRADING")
                    })
                    .map(|s| jsval::to_string(s.get("symbol")))
                    .collect::<HashSet<_>>(),
            ))
        })
        .await
        .unwrap_or_default()
}

const BYBIT_NATIVE: &[(&str, &str)] = &[
    ("1m", "1"),
    ("3m", "3"),
    ("5m", "5"),
    ("15m", "15"),
    ("30m", "30"),
    ("1h", "60"),
    ("2h", "120"),
    ("4h", "240"),
    ("6h", "360"),
    ("12h", "720"),
    ("1D", "D"),
    ("1W", "W"),
];

fn native_of<'a>(table: &'a [(&'a str, &'a str)], k: &str) -> &'a str {
    table.iter().find(|(t, _)| *t == k).map(|(_, v)| *v).unwrap_or("undefined")
}

fn keys<'a>(table: &'a [(&'a str, &'a str)]) -> Vec<&'a str> {
    table.iter().map(|(k, _)| *k).collect()
}

/// A candle row of strings or numbers `[t_ms, o, h, l, c, ..]`, volume at `vol`.
fn ms_row(k: &Value, vol: usize) -> Candle {
    Candle {
        time: jnum(k.get(0)) / 1000.0,
        open: jnum(k.get(1)),
        high: jnum(k.get(2)),
        low: jnum(k.get(3)),
        close: jnum(k.get(4)),
        volume: jnum(k.get(vol)),
    }
}

/// `bybitCandles(ticker, tf, limit)`: Bybit linear perpetuals, newest first, paged with `end`.
pub(crate) async fn bybit_candles(st: &AppState, ticker: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    let base = base_for(tf, &keys(BYBIT_NATIVE), "Bybit")?;
    let ratio = ratio(tf, tf_seconds(&base)?)?;
    let want = jsval::min(limit * ratio + ratio, MAX_BARS as f64);
    let host = hosts(st).bybit.clone();
    let mut out: Vec<Candle> = vec![];
    let mut end: Option<f64> = None;
    while (out.len() as f64) < want {
        let n = jsval::min(1000.0, want - out.len() as f64);
        let e = match end {
            Some(e) if e != 0.0 && !e.is_nan() => format!("&end={}", nstr(e)),
            _ => String::new(),
        };
        let url = format!(
            "{host}/v5/market/kline?category=linear&symbol={}&interval={}&limit={}{e}",
            enc(ticker),
            native_of(BYBIT_NATIVE, &base),
            nstr(n)
        );
        let j = st.net.get_json(&url, &[]).await?;
        if jsval::truthy(j.get("retCode")) {
            return Err(plain(format!("Bybit: {}", jsval::to_string(j.get("retMsg")))));
        }
        let rows: Vec<Value> = match j.get("result").and_then(|r| r.get("list")) {
            Some(Value::Array(a)) => a.clone(),
            _ => vec![],
        };
        if rows.is_empty() {
            break;
        }
        let mut page: Vec<Candle> = rows.iter().map(|k| ms_row(k, 5)).collect();
        page.reverse();
        out = page.into_iter().chain(out).collect();
        end = Some(jnum(rows[rows.len() - 1].get(0)) - 1.0);
        if (rows.len() as f64) < n {
            break;
        }
    }
    finish(dedupe(out), &base, tf, limit)
}

const BLOFIN_NATIVE: &[(&str, &str)] = &[
    ("1m", "1m"),
    ("3m", "3m"),
    ("5m", "5m"),
    ("15m", "15m"),
    ("30m", "30m"),
    ("1h", "1H"),
    ("2h", "2H"),
    ("4h", "4H"),
    ("6h", "6H"),
    ("8h", "8H"),
    ("12h", "12H"),
    ("1D", "1D"),
    ("3D", "3D"),
    ("1W", "1W"),
    ("1M", "1M"),
];

/// `blofinInst(pair)`: BTCUSDT -> BTC-USDT.
pub(crate) fn blofin_inst(pair: &str) -> String {
    for q in ["USDT", "USDC"] {
        if let Some(b) = pair.strip_suffix(q) {
            return format!("{b}-{q}");
        }
    }
    pair.to_string()
}

/// `blofinCandles(pair, tf, limit)`: volume in coins (column 6); only an empty page ends it.
pub(crate) async fn blofin_candles(st: &AppState, pair: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    let base = base_for(tf, &keys(BLOFIN_NATIVE), "BloFin")?;
    let ratio = ratio(tf, tf_seconds(&base)?)?;
    let want = jsval::min(limit * ratio + ratio, MAX_BARS as f64);
    let host = hosts(st).blofin.clone();
    let mut out: Vec<Candle> = vec![];
    let mut after: Option<Value> = None;
    while (out.len() as f64) < want {
        let n = jsval::min(1440.0, want - out.len() as f64);
        let a = match &after {
            Some(v) if jsval::truthy(Some(v)) => format!("&after={}", jsval::to_string(Some(v))),
            _ => String::new(),
        };
        let url = format!(
            "{host}/api/v1/market/candles?instId={}&bar={}&limit={}{a}",
            enc(&blofin_inst(pair)),
            native_of(BLOFIN_NATIVE, &base),
            nstr(n)
        );
        let j = st.net.get_json(&url, &[]).await?;
        if j.get("code").and_then(|c| c.as_str()) != Some("0") {
            return Err(plain(format!("BloFin: {}", jsval::to_string(j.get("msg")))));
        }
        let rows: Vec<Value> = match j.get("data") {
            Some(Value::Array(a)) => a.clone(),
            _ => vec![],
        };
        if rows.is_empty() {
            break;
        }
        let mut page: Vec<Candle> = rows.iter().map(|k| ms_row(k, 6)).collect();
        page.reverse();
        out = page.into_iter().chain(out).collect();
        // BloFin sometimes sends one bar short of a full page, so only an empty page means the end.
        after = rows[rows.len() - 1].get(0).cloned();
    }
    finish(dedupe(out), &base, tf, limit)
}

// ---------------------------------------------------------------- Coinbase

const COINBASE_NATIVE: &[(&str, f64)] = &[("1m", 60.0), ("5m", 300.0), ("15m", 900.0), ("1h", 3600.0), ("6h", 21600.0), ("1D", 86400.0)];

/// Whether `coinbaseCandles` returns Coinbase's own bar objects for `tf` (`base === tf`, no
/// resample): those list their keys as Coinbase's rows do, `time, low, high, open, close, volume`.
pub(crate) fn coinbase_bars_pass_through(tf: &str) -> bool {
    COINBASE_NATIVE.iter().any(|(k, _)| *k == tf)
}

/// `coinbaseCandles(product, tf, limit)`: 300-bar windows back from now, at most 1,500 bars.
pub(crate) async fn coinbase_candles(st: &AppState, product: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    let natives: Vec<&str> = COINBASE_NATIVE.iter().map(|(k, _)| *k).collect();
    let base = base_for(tf, &natives, "Coinbase")?;
    let g = COINBASE_NATIVE.iter().find(|(k, _)| *k == base).map(|(_, g)| *g).unwrap_or(f64::NAN);
    let ratio = jsval::max(1.0, super::js_round(tf_seconds(tf)? / g));
    let want = jsval::min(limit * ratio, 1500.0);
    let host = hosts(st).coinbase.clone();
    let mut end = (jsval::now_ms() / 1000.0).floor();
    let mut out: Vec<Candle> = vec![];
    let run = async {
        while (out.len() as f64) < want {
            let start = end - 300.0 * g;
            let url = format!(
                "{host}/products/{}/candles?granularity={}&start={}&end={}",
                enc(product),
                nstr(g),
                jsval::iso_from_ms(start * 1000.0),
                jsval::iso_from_ms(end * 1000.0)
            );
            let rows = st.net.get_json(&url, &[]).await?;
            let rows = match rows.as_array() {
                Some(r) if !r.is_empty() => r.clone(),
                _ => break,
            };
            let page: Vec<Candle> = rows
                .iter()
                .rev()
                .map(|r| Candle {
                    time: jnum(r.get(0)),
                    low: jnum(r.get(1)),
                    high: jnum(r.get(2)),
                    open: jnum(r.get(3)),
                    close: jnum(r.get(4)),
                    volume: jnum(r.get(5)),
                })
                .collect();
            out = page.into_iter().chain(std::mem::take(&mut out)).collect();
            end = start;
        }
        Ok::<(), AppError>(())
    };
    match run.await {
        Ok(()) => mark(st, "coinbase", true, None),
        Err(e) => {
            mark(st, "coinbase", false, Some(&e.message));
            return Err(e);
        }
    }
    finish(dedupe(out), &base, tf, limit)
}

/// `coinbaseProducts()`: online product ids, for search. Empty when Coinbase doesn't answer.
pub(crate) async fn coinbase_products(st: &AppState) -> Arc<HashSet<String>> {
    let s2 = st.clone();
    st.net
        .cached("coinbase:products", SIX_HOURS, async move {
            let j = s2.net.get_json(&format!("{}/products", hosts(&s2).coinbase), &[]).await?;
            let rows = j.as_array().ok_or_else(|| plain("filter is not a function"))?;
            Ok(Arc::new(
                rows.iter()
                    .filter(|p| p.get("status").and_then(|s| s.as_str()) == Some("online"))
                    .map(|p| jsval::to_string(p.get("id")))
                    .collect::<HashSet<_>>(),
            ))
        })
        .await
        .unwrap_or_default()
}

// ---------------------------------------------------------------- Kraken

const KRAKEN_NATIVE: &[(&str, &str)] = &[("1m", "1"), ("5m", "5"), ("15m", "15"), ("30m", "30"), ("1h", "60"), ("4h", "240"), ("1D", "1440")];

/// `if (j.error?.length) throw new Error("Kraken: " + j.error.join(", "))`.
pub(crate) fn kraken_error(j: &Value) -> Result<()> {
    if let Some(Value::Array(e)) = j.get("error") {
        if !e.is_empty() {
            let parts: Vec<String> = e.iter().map(|x| if x.is_null() { String::new() } else { jsval::to_string(Some(x)) }).collect();
            return Err(plain(format!("Kraken: {}", parts.join(", "))));
        }
    }
    Ok(())
}

/// providers.js `krakenPairMap(result)`: "BTCUSD" -> "XBTUSD" (Kraken's own name, keyed by the
/// names everyone else uses).
pub fn kraken_pair_map(result: &Value) -> IndexMap<String, String> {
    let mut m = IndexMap::new();
    let Some(o) = result.as_object() else { return m };
    for (_, p) in jsjson::js_key_order(o) {
        if !jsval::truthy(p.get("wsname")) || p.get("status").and_then(|s| s.as_str()) == Some("delisted") {
            continue;
        }
        let ws = jsval::to_string(p.get("wsname"));
        let mut parts = ws.split('/');
        let b = parts.next().unwrap_or("");
        let q = parts.next().unwrap_or("undefined");
        let b = match b {
            "XBT" => "BTC",
            "XDG" => "DOGE",
            b => b,
        };
        m.insert(format!("{b}{q}"), jsval::to_string(p.get("altname")));
    }
    m
}

/// `krakenPairs()`: cached 6 hours; empty when Kraken doesn't answer.
pub(crate) async fn kraken_pairs(st: &AppState) -> Arc<IndexMap<String, String>> {
    let s2 = st.clone();
    st.net
        .cached("kraken:pairs", SIX_HOURS, async move {
            let j = s2.net.get_json(&format!("{}/0/public/AssetPairs", hosts(&s2).kraken), &[]).await?;
            if let Some(Value::Array(e)) = j.get("error") {
                if !e.is_empty() {
                    return Err(plain(e.iter().map(|x| jsval::to_string(Some(x))).collect::<Vec<_>>().join(", ")));
                }
            }
            Ok(Arc::new(kraken_pair_map(j.get("result").unwrap_or(&Value::Null))))
        })
        .await
        .unwrap_or_default()
}

/// `krakenCandles(pair, tf, limit)`: one request, the last 720 bars.
pub(crate) async fn kraken_candles(st: &AppState, pair: &str, tf: &str, limit: f64) -> Result<Vec<Candle>> {
    let base = base_for(tf, &keys(KRAKEN_NATIVE), "Kraken")?;
    let run = async {
        let url = format!("{}/0/public/OHLC?pair={}&interval={}", hosts(st).kraken, enc(pair), native_of(KRAKEN_NATIVE, &base));
        let j = st.net.get_json(&url, &[]).await?;
        kraken_error(&j)?;
        let result = j
            .get("result")
            .and_then(|r| r.as_object())
            .ok_or_else(|| plain("Cannot convert undefined or null to object"))?;
        let rows = jsjson::js_key_order(result)
            .into_iter()
            .find(|(k, _)| k.as_str() != "last")
            .map(|(_, v)| v)
            .and_then(|v| v.as_array())
            .ok_or_else(|| plain("Cannot read properties of undefined (reading 'map')"))?;
        let out: Vec<Candle> = rows
            .iter()
            .map(|r| Candle {
                time: jnum(r.get(0)),
                open: jnum(r.get(1)),
                high: jnum(r.get(2)),
                low: jnum(r.get(3)),
                close: jnum(r.get(4)),
                volume: jnum(r.get(6)),
            })
            .collect();
        Ok::<_, AppError>(out)
    };
    match run.await {
        Ok(out) => {
            mark(st, "kraken", true, None);
            finish(out, &base, tf, limit)
        }
        Err(e) => {
            mark(st, "kraken", false, Some(&e.message));
            Err(e)
        }
    }
}

// ---------------------------------------------------------------- crypto screener

fn leveraged(sym: &str) -> bool {
    ["UPUSDT", "DOWNUSDT", "BULLUSDT", "BEARUSDT"].iter().any(|s| sym.ends_with(s))
}

/// `cryptoScreener()`: Binance's USDT pairs (cached 20 s); Kraken's ticker when Binance is blocked.
pub(crate) async fn crypto_screener(st: &AppState) -> Result<Value> {
    let s2 = st.clone();
    st.net
        .cached("screener:crypto", Duration::from_secs(20), async move {
            let st = s2;
            let binance = async {
                let bin = binance_symbol_map(&st).await;
                let rows = binance_get(&st, "/api/v3/ticker/24hr").await?;
                let rows = rows.as_array().ok_or_else(|| plain("rows.filter is not a function"))?;
                Ok::<_, AppError>(
                    rows.iter()
                        .filter_map(|r| {
                            let sym = jsval::to_string(r.get("symbol"));
                            let pair = bin.get(&sym)?;
                            if pair.quote != "USDT" || leveraged(&sym) || !(jnum(r.get("quoteVolume")) > 0.0) {
                                return None;
                            }
                            Some(json!({
                                "ticker": sym,
                                "symbol": format!("BINANCE:{sym}"),
                                "name": pair.base,
                                "price": jsjson::num(jnum(r.get("lastPrice"))),
                                "changePct": jsjson::num(jnum(r.get("priceChangePercent"))),
                                "volume": jsjson::num(jnum(r.get("quoteVolume"))),
                                "high": jsjson::num(jnum(r.get("highPrice"))),
                                "low": jsjson::num(jnum(r.get("lowPrice"))),
                                "sector": "Crypto",
                            }))
                        })
                        .collect::<Vec<_>>(),
                )
            };
            if let Ok(rows) = binance.await {
                return Ok(Value::Array(rows));
            }
            // Binance blocked: Kraken's ticker (change measured from today's UTC open).
            let j = st.net.get_json(&format!("{}/0/public/Ticker", hosts(&st).kraken), &[]).await?;
            let mut out = vec![];
            if let Some(o) = j.get("result").and_then(|r| r.as_object()) {
                for (k, v) in jsjson::js_key_order(o) {
                    let skip = k.ends_with("USDUSD")
                        || k.ends_with("USDTUSD")
                        || k.starts_with('Z')
                        || k.contains("EURUSD")
                        || k.contains("GBPUSD");
                    if !k.ends_with("USD") || skip {
                        continue;
                    }
                    let mut name = k[..k.len() - 3].to_string();
                    // .replace(/^X(?=[A-Z]{3}$)/, "")
                    if name.len() == 4 && name.starts_with('X') && name[1..].bytes().all(|b| b.is_ascii_uppercase()) {
                        name = name[1..].to_string();
                    }
                    let c0 = jnum(v.get("c").and_then(|c| c.get(0)));
                    let o = jnum(v.get("o"));
                    let vol = jnum(v.get("v").and_then(|c| c.get(1))) * jnum(v.get("p").and_then(|c| c.get(1)));
                    out.push(json!({
                        "ticker": k,
                        "symbol": format!("KRAKEN:{k}"),
                        "name": name,
                        "price": jsjson::num(c0),
                        "changePct": jsjson::num(((c0 - o) / o) * 100.0),
                        "volume": jsjson::num(vol),
                        "sector": "Crypto",
                    }));
                }
            }
            Ok(Value::Array(out))
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_helpers() {
        assert_eq!(blofin_inst("SOLUSDT"), "SOL-USDT");
        assert_eq!(blofin_inst("BTCUSDC"), "BTC-USDC");
        assert_eq!(binance_interval("1W"), "1w");
        assert!(leveraged("BTCUPUSDT"));
        assert!(kraken_error(&json!({ "error": ["EQuery:Unknown asset pair"] })).is_err());
        assert!(kraken_error(&json!({ "error": [] })).is_ok());
    }
}
