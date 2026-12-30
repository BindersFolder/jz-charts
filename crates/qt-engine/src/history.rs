//! Recorded futures bars that chart as `HIST:<MARKET>` (not in the original): the packs in
//! `<data dir>/history`, read by the `jzhistory` crate that JZ Terminal shares.
//!
//! * `GET /api/history`: the markets, with their contract details and the days they cover.
//! * `GET /api/candles?symbol=HIST:NQ&tf=1m&at=<UTC seconds>&back=&ahead=`: bars around a moment.
//!   Without `at`, the last bars on record.
//!
//! The crate refuses days outside its open range, so no request here can reach them.
//!
//! Recorded stock days chart as `HIST:<TICKER>.<yyyymmdd>`: the files in `<data dir>/history/stocks`,
//! read by the `stockdays` crate. Each stock of each day is a market of its own, 04:00 to 20:00 New
//! York, so two days of one ticker are never joined.
//!
//! More stocks of the same days can be in `history/scanner` and `history/dayafter`, each folder with
//! its own bars, books and halts. A day is then one list of them all, each stock once. What the scanner
//! showed, and when, is in `history/scanner/scanner.json`; the list passes it on as it is, and the
//! screens show it only once a replay gets there.
//!
//! * `GET /api/depth?symbol=HIST:KOSS.20240703&to=<UTC seconds>&trades=`: the order book as it stood
//!   at `to` and the last trades before it, never anything from that moment on. From the day's depth
//!   file, in the folder of its bars or, for `history/stocks`, in `history/depth` beside it; a day can
//!   do without one.

use crate::error::{AppError, Result};
use crate::jsjson;
use crate::providers::CandleSet;
use crate::series::{self, Candle, MAX_BARS};
use crate::state::AppState;
use jzhistory::{date_text, Library, Market, Size, Window};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use stockdays::depth::{Depth, Level, Reader, Side};
use stockdays::Day;
use std::time::SystemTime;

pub const EXCHANGE: &str = "HIST";

/// The market in `HIST:NQ` (in any case), or None for another symbol or a spread of several.
pub fn market_in(symbol: &str) -> Option<String> {
    let s = symbol.trim().to_uppercase();
    let market = s.strip_prefix("HIST:")?;
    (!market.contains(['/', '*', '+', '-', ' '])).then(|| market.to_string())
}

/// True for a symbol made of recorded history, a spread of it included: it has no live price.
pub fn is_recorded(symbol: &str) -> bool {
    symbol.to_uppercase().contains("HIST:")
}

/// True for recorded futures: their day opens the evening before its date.
pub fn is_futures(symbol: &str) -> bool {
    is_recorded(symbol) && market_in(symbol).is_none_or(|m| stock_day(&m).is_none())
}

const NONE_HERE: &str = "No price history on this Mac";

/// Each pack's name, size and change time.
type Stamp = Vec<(OsString, u64, Option<SystemTime>)>;

/// The opened packs, with their stamp so new and replaced files are picked up.
#[derive(Debug, Default)]
pub struct History {
    opened: Mutex<Option<(Stamp, Arc<Library>)>>,
    stocks: Mutex<Option<(Vec<Stamp>, Arc<Vec<Day>>)>>,
}

fn stamp(dir: &Path, kind: &str) -> Stamp {
    let mut files: Stamp = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|f| {
            Path::new(&f.file_name())
                .extension()
                .is_some_and(|e| e == kind)
        })
        .filter_map(|f| {
            f.metadata()
                .ok()
                .map(|m| (f.file_name(), m.len(), m.modified().ok()))
        })
        .collect();
    files.sort();
    files
}

fn library(st: &AppState) -> Arc<Library> {
    let dir = st.store.dir().join("history");
    let changed = stamp(&dir, "jzh");
    let mut g = st.history.opened.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, lib)) = g.as_ref() {
        if *at == changed {
            return lib.clone();
        }
    }
    let lib = Arc::new(Library::open(&dir));
    for r in &lib.refused {
        eprintln!("[history] left out {r}");
    }
    *g = Some((changed, lib.clone()));
    lib
}

/// The folders of recorded stock days. The first that has a stock on a day is the one it is read from.
const STOCK_FOLDERS: [&str; 3] = ["stocks", "scanner", "dayafter"];
/// Where a day's order book and tape may be, in the same order.
const DEPTH_FOLDERS: [&str; 4] = ["stocks", "depth", "scanner", "dayafter"];

fn folders<const N: usize>(st: &AppState, names: [&str; N]) -> [PathBuf; N] {
    names.map(|n| st.store.dir().join("history").join(n))
}
fn stamps(dirs: &[PathBuf], kind: &str) -> Vec<Stamp> {
    dirs.iter().map(|d| stamp(d, kind)).collect()
}
/// A small file beside the bars, or null when it isn't there or can't be read.
fn json_in(dir: &Path, name: &str) -> Value {
    std::fs::read(dir.join(name)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null)
}

/// The recorded stock days, oldest first.
fn stock_days(st: &AppState) -> Arc<Vec<Day>> {
    let dirs = folders(st, STOCK_FOLDERS);
    let changed = stamps(&dirs, "jzs");
    let mut g = st.history.stocks.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, days)) = g.as_ref() {
        if *at == changed {
            return days.clone();
        }
    }
    let (days, refused) = stockdays::open_folders(&dirs);
    for r in &refused {
        eprintln!("[history] left out {r}");
    }
    let days = Arc::new(days);
    *g = Some((changed, days.clone()));
    days
}

/// `KOSS.20240703` as a ticker and a date.
fn stock_day(ticker: &str) -> Option<(&str, u32)> {
    let (symbol, date) = ticker.rsplit_once('.')?;
    (date.len() == 8 && date.bytes().all(|c| c.is_ascii_digit()) && stockdays::symbol_fits(symbol)).then(|| date.parse().ok().map(|d| (symbol, d)))?
}

/// A stock's book and tape in a day's file, with the day's opening time. None when the file hasn't got it.
fn depth_in(path: &Path, symbol: &str, date: u32) -> std::io::Result<Option<(i64, Reader)>> {
    let day = Depth::open(path)?;
    if day.date != date {
        return Err(std::io::Error::other("it is of another day"));
    }
    Ok(day.stock(symbol)?.map(|s| (day.open, s)))
}

/// More than a tape on a screen has rows for.
const MAX_TRADES: usize = 1000;

/// The book of a stock just before `to` and its last trades before then. Times are in UTC seconds,
/// and `to` itself is not in it yet: the 1-second bar that starts there isn't on the chart either.
pub async fn depth(st: &AppState, ticker: &str, to: i64, trades: usize) -> Result<Value> {
    let (st, ticker) = (st.clone(), ticker.to_string());
    blocking(move || {
        let none = || AppError::not_found(format!("No Level 2 for {ticker}"));
        let (symbol, date) = stock_day(&ticker).ok_or_else(none)?;
        let name = format!("{}.{}", stockdays::date_text(date), stockdays::depth::KIND);
        let broken = |e: std::io::Error| AppError::internal(format!("The Level 2 file of {} can't be read: {e}", stockdays::date_text(date)));
        // The first file that has the stock. One that can't be read matters only when no other has it.
        let (mut found, mut error) = (None, None);
        for path in folders(&st, DEPTH_FOLDERS).iter().map(|d| d.join(&name)).filter(|p| p.exists()) {
            match depth_in(&path, symbol, date) {
                Ok(None) => {}
                Ok(got) => {
                    found = got;
                    break;
                }
                Err(e) => error = error.or(Some(e)),
            }
        }
        let (open, mut stock) = found.ok_or_else(|| error.map_or_else(none, broken))?;
        // Before 04:00 there is nothing yet, and past 20:00 it is a moment of another day.
        let (book, tape) = match u32::try_from(to.saturating_sub(open)) {
            Ok(at) if at <= stockdays::DAY_SECONDS => (stock.book(at * 1000).map_err(broken)?, stock.trades(0, at * 1000, trades.min(MAX_TRADES)).map_err(broken)?),
            _ => (None, vec![]),
        };
        let time = |ms: u32| jsjson::num(open as f64 + f64::from(ms) / 1000.0);
        let price = |p: i64| jsjson::num(p as f64 / stockdays::UNITS);
        let side = |s: &[Level]| s.iter().map(|l| json!([price(l.price), l.size, l.orders])).collect::<Vec<_>>();
        Ok(json!({
            "symbol": format!("{EXCHANGE}:{ticker}"),
            "to": to,
            "book": book.map(|(at, b)| json!({ "at": time(at), "bids": side(&b.bids), "asks": side(&b.asks) })),
            // [time, price, shares, 1 for a buyer who took an offer, -1 for a seller who hit a bid, 0 when not known]
            "trades": tape.iter().map(|t| json!([time(t.at), price(t.price), t.size, match t.side { Side::Buy => 1, Side::Sell => -1, Side::None => 0 }])).collect::<Vec<_>>(),
        }))
    })
    .await
}

/// `[date, 04:00 New York in UTC seconds, [[ticker, close of the day before or null, decimals, halts],
/// ...], true when it has a book and a tape]`. By ticker, and nothing about how the day went but its halts, `[from, to or null, reason]` in
/// seconds after 04:00, which the screens show only once a replay gets there.
fn stock_day_value(d: &Day, halts: &[Value], depth: bool) -> Value {
    let date = d.date.to_string();
    let halts_of = |s: &str| halts.iter().map(|h| &h[&date][s]).find(|h| !h.is_null());
    let stocks: Vec<Value> = d
        .stocks
        .iter()
        .map(|s| {
            let prev = (s.prev_close > 0).then(|| jsjson::num(s.prev_close as f64 / stockdays::UNITS));
            let decimals = if s.step == 1 { 4 } else { 2 };
            match halts_of(&s.symbol) {
                None => json!([s.symbol, prev, decimals]),
                Some(h) => json!([s.symbol, prev, decimals, h]),
            }
        })
        .collect();
    let date = stockdays::date_text(d.date);
    if depth {
        json!([date, d.open, stocks, true])
    } else {
        json!([date, d.open, stocks])
    }
}

/// Bars of one stock on its day, around `at` as in [`candles`]. Without `at`, up to the day's end.
fn stock_candles(days: &[Day], ticker: &str, tf: &str, at: Option<i64>, back: usize, ahead: usize) -> Result<(CandleSet, bool)> {
    let size = match size_of(tf)? {
        Size::Seconds(n) => Some(n),
        _ => None,
    };
    let found = stock_day(ticker).and_then(|(symbol, date)| {
        let day = &days[days.binary_search_by_key(&date, |d| d.date).ok()?];
        Some((day, day.stock(symbol)?))
    });
    let (day, stock) = found.ok_or_else(|| AppError::not_found(format!("No price history for {ticker}")))?;
    let bars = day.bars(stock, size).map_err(|e| AppError::not_found(e.to_string()))?;
    let split = at.map_or(bars.len(), |at| bars.partition_point(|b| b.time < at));
    let to = split.saturating_add(ahead).min(bars.len());
    let set = CandleSet {
        symbol: format!("{EXCHANGE}:{ticker}"),
        tf: tf.to_string(),
        provider: "Nasdaq trades".into(),
        candles: bars[split.saturating_sub(back)..to]
            .iter()
            .map(|b| Candle { time: b.time as f64, open: b.open, high: b.high, low: b.low, close: b.close, volume: b.volume })
            .collect(),
        notes: vec![],
    };
    Ok((set, to < bars.len()))
}

fn size_of(tf: &str) -> Result<Size> {
    let t = series::parse_tf(tf).map_err(AppError::bad_request)?;
    let n = t.n as u32;
    let size = match t.unit {
        'D' => Size::Days(n),
        'W' => Size::Weeks(n),
        'M' => Size::Months(n),
        _ => Size::Seconds(t.seconds as u32),
    };
    let fits = match size {
        Size::Seconds(s) => s < 86_400,
        _ => t.n <= 366.0,
    };
    if !fits || t.n.fract() != 0.0 {
        return Err(AppError::bad_request(format!("Bad timeframe \"{tf}\"")));
    }
    Ok(size)
}

fn market_value(m: &Market) -> Value {
    let days = |s: &[jzhistory::Session]| -> Vec<Value> {
        s.iter()
            .map(|s| match &s.roll {
                Some((from, at)) => json!([date_text(s.date), s.open, s.contract, from, at]),
                None => json!([date_text(s.date), s.open, s.contract]),
            })
            .collect()
    };
    json!({
        "symbol": format!("{EXCHANGE}:{}", m.info.market),
        "id": m.info.market,
        "name": m.info.name,
        "tick": jsjson::num(m.info.tick),
        "decimals": m.info.decimals,
        "pointValue": jsjson::num(m.info.point_value),
        // [date, session open in UTC seconds, contract, and on a contract change: old contract, when]
        "days": days(&m.minutes.sessions),
        "secondDays": m.seconds.as_ref().map(|p| p.sessions.iter().map(|s| date_text(s.date)).collect::<Vec<_>>()).unwrap_or_default(),
    })
}

/// `GET /api/history`.
pub async fn list(st: &AppState) -> Result<Value> {
    let st = st.clone();
    blocking(move || {
        let mut v = json!({ "markets": library(&st).markets.iter().map(market_value).collect::<Vec<_>>() });
        let days = stock_days(&st);
        if !days.is_empty() {
            let dirs = folders(&st, STOCK_FOLDERS);
            let halts = dirs.each_ref().map(|d| json_in(d, "halts.json"));
            let depth: Vec<OsString> = stamps(&folders(&st, DEPTH_FOLDERS), stockdays::depth::KIND).into_iter().flatten().map(|f| f.0).collect();
            let has = |d: &Day| depth.contains(&format!("{}.{}", stockdays::date_text(d.date), stockdays::depth::KIND).into());
            v["stocks"] = days.iter().map(|d| stock_day_value(d, &halts, has(d))).collect();
            // By date and ticker: when the scanner had a stock at 4 of 5 or more, and when it was added by hand.
            let scanner = json_in(&dirs[1], "scanner.json");
            if scanner.is_object() {
                v["scanner"] = scanner;
            }
        }
        Ok(v)
    })
    .await
}

/// Rows for the symbol search: markets whose letters or name match.
pub fn search(st: &AppState, query: &str) -> Vec<(String, String)> {
    let q = query.strip_prefix("HIST:").unwrap_or(query);
    let futures = library(st);
    let futures = futures
        .markets
        .iter()
        .filter(|m| {
            q.is_empty()
                || m.info.market.starts_with(q)
                || (q.len() >= 3 && m.info.name.to_uppercase().contains(q))
        })
        .map(|m| {
            (
                format!("{EXCHANGE}:{}", m.info.market),
                format!("{} futures, recorded for replay", m.info.name),
            )
        });
    // A stock's own days, the latest first. By its whole ticker only: there are thousands.
    let days = stock_days(st);
    let ticker = stock_day(q).map_or(q, |(symbol, _)| symbol);
    let stocks = days
        .iter()
        .rev()
        .filter(|d| d.stock(ticker).is_some())
        .take(5)
        .map(|d| (format!("{EXCHANGE}:{ticker}.{}", d.date), format!("{ticker} on {}, recorded for replay", stockdays::date_text(d.date))));
    futures.chain(stocks).collect()
}

/// Bars around `at`: `back` that start before it, `ahead` from there on. Without `at`, the last
/// `back` bars on record. The flag says whether more bars follow.
pub async fn candles(
    st: &AppState,
    ticker: &str,
    tf: &str,
    at: Option<i64>,
    back: usize,
    ahead: usize,
) -> Result<(CandleSet, bool)> {
    let (st, ticker, tf) = (st.clone(), ticker.to_string(), tf.to_string());
    blocking(move || {
        if stock_day(&ticker).is_some() {
            return stock_candles(&stock_days(&st), &ticker, &tf, at, back.min(MAX_BARS), ahead.min(MAX_BARS));
        }
        let size = size_of(&tf)?;
        let lib = library(&st);
        let m = lib.market(&ticker).ok_or_else(|| {
            AppError::not_found(if lib.markets.is_empty() {
                NONE_HERE.to_string()
            } else {
                format!("No price history for {ticker}")
            })
        })?;
        let end = || {
            m.sessions(size).map(|s| {
                s.last()
                    .map_or(0, |s| s.open + i64::from(jzhistory::SESSION_SECONDS))
            })
        };
        let none = |e: std::io::Error| AppError::not_found(e.to_string());
        let at = match at {
            Some(at) => at,
            None => end().map_err(none)?,
        };
        let Window { bars, more } = m
            .around(size, at, back.min(MAX_BARS), ahead.min(MAX_BARS))
            .map_err(none)?;
        let set = CandleSet {
            symbol: format!("{EXCHANGE}:{}", m.info.market),
            tf,
            provider: "Price history".into(),
            candles: bars
                .iter()
                .map(|b| Candle {
                    time: b.time as f64,
                    open: b.open,
                    high: b.high,
                    low: b.low,
                    close: b.close,
                    volume: b.volume,
                })
                .collect(),
            notes: vec![],
        };
        Ok((set, more))
    })
    .await
}

/// Pack reads touch the disk: keep them off the server's own threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AppError::internal(e.to_string()))?
}
