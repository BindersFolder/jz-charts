//! Your own data files (reference/lib/imports.js), kept in `<data dir>/imports/`:
//! OHLCV CSVs that chart as `CSV:<NAME>`, and position-signal CSVs that become a custom indicator.
//!
//! A line-by-line port: the hand-written CSV reader (delimiter guess, quote stripping, header
//! aliases), `parseTime`'s formats, the timeframe guess, de-duplication, the parsed-file cache and
//! every error text. Checked against the original on node-generated cases
//! (tests/vectors/imports.json, from tests/gen/imports-vectors.mjs).
//!
//! What the router does around these (server.js, already wired):
//! * `POST /api/import/bars?name=`: reads the body as text (300 MB cap, 413
//!   `The file is over 300 MB`), then `import_bars(st, q.name, text)` -> 200 with its value.
//! * `POST /api/import/signal?name=`: `clean_name(q.name)` first, then the body (100 MB cap),
//!   `parse_signals(text)`, writes `custom/signal-<name lower>.js` from
//!   `signal_indicator_source(name, &sig, q.name)`, loads it (refused -> previous file restored,
//!   400 with the load error), then answers `{ ok, name, id, file, rows, changes, from, to,
//!   strategy: signal_strategy(id) }`.
//! * `GET /api/imports`: `list_imports(st)`.
//! * `getCandles` for `CSV:<NAME>` calls `csv_candles(st, name, tf, limit)`.
//!
//! Errors use the reference's statuses: 400 (`bad(...)`), 404 for a missing import.

use crate::error::{AppError, Result};
use crate::jsjson;
use crate::jsval;
use crate::providers::CandleSet;
use crate::series::{self, Candle};
use crate::state::AppState;
use indexmap::{IndexMap, IndexSet};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

/// One parsed import (the reference's `parsed` entry: `{ mtime, bars, baseSeconds, byTf }`).
struct Parsed {
    mtime: f64,
    bars: ParsedBars,
    /// tf -> its resampled bars, built on first use.
    by_tf: Mutex<HashMap<String, Arc<Vec<Candle>>>>,
}

/// State for parsed files (the reference's `parsed` map: name -> { mtime, bars, baseSeconds, byTf }).
#[derive(Default)]
pub struct Imports {
    parsed: Mutex<HashMap<String, Arc<Parsed>>>,
}

impl std::fmt::Debug for Imports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Imports")
    }
}

impl Imports {
    pub fn new(_cfg: &crate::Config, _store: &crate::store::Store) -> Imports {
        Imports::default()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `bad(message)`: status 400.
fn bad(message: impl Into<String>) -> AppError {
    AppError::bad_request(message)
}

/// `IMPORTS_DIR`.
pub fn imports_dir(st: &AppState) -> std::path::PathBuf {
    st.store.dir().join("imports")
}

/// A parsed signal file (`parseSignals`): row count, the position changes `[time, position]`,
/// first and last time.
#[derive(Debug, Clone, PartialEq)]
pub struct Signals {
    pub rows: usize,
    pub changes: Vec<(f64, f64)>,
    pub from: f64,
    pub to: f64,
}

/// What `parseBars` returns: `{ bars, baseSeconds, skipped }`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedBars {
    pub bars: Vec<Candle>,
    pub base_seconds: f64,
    pub skipped: usize,
}

/// `cleanName(raw)`: "btc 1m (Alpaca).csv" -> "BTC_1M_ALPACA". `raw` is `q.name` (None if absent).
pub fn clean_name(raw: Option<&str>) -> Result<String> {
    let s = raw.unwrap_or("");
    // .replace(/\.(csv|txt)$/i, ""): the `i` flag without `u` only folds ASCII here.
    let s = match s.len().checked_sub(4).and_then(|i| s.get(i..).map(|tail| (i, tail))) {
        Some((i, tail)) if tail.eq_ignore_ascii_case(".csv") || tail.eq_ignore_ascii_case(".txt") => &s[..i],
        _ => s,
    };
    let upper = s.to_uppercase();
    let mut n = String::with_capacity(upper.len());
    let mut run = false;
    for c in upper.chars() {
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            n.push(c);
            run = false;
        } else if !run {
            n.push('_');
            run = true;
        }
    }
    let n: String = n.trim_matches('_').chars().take(30).collect();
    if n.is_empty() {
        return Err(bad("Give the file a name made of letters or digits"));
    }
    Ok(n)
}

// ---------- CSV ----------

/// `.replace(/^"(.*)"$/, "$1")`: JS `.` matches anything but line terminators.
fn unquote(c: &str) -> &str {
    if c.len() >= 2 && c.starts_with('"') && c.ends_with('"') {
        let inner = &c[1..c.len() - 1];
        if !inner.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            return inner;
        }
    }
    c
}

/// `rowsOf(text)`: the non-blank, non-comment lines split into trimmed, unquoted cells.
fn rows_of(text: &str) -> Result<Vec<Vec<String>>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // .split(/\r?\n/): a "\r" just before a "\n" belongs to the separator.
    let pieces: Vec<&str> = text.split('\n').collect();
    let last = pieces.len() - 1;
    let lines: Vec<&str> = pieces
        .iter()
        .enumerate()
        .map(|(i, l)| if i < last { l.strip_suffix('\r').unwrap_or(l) } else { l })
        .filter(|l| !jsval::trim(l).is_empty() && !l.starts_with('#'))
        .collect();
    if lines.is_empty() {
        return Err(bad("The file is empty"));
    }
    let first = lines[0];
    // A stable sort by how many pieces each delimiter cuts the first line into, most first.
    let mut delims = [",", ";", "\t"];
    delims.sort_by(|a, b| first.split(b).count().cmp(&first.split(a).count()));
    let delim = delims[0];
    Ok(lines
        .iter()
        .map(|l| l.split(delim).map(|c| unquote(jsval::trim(c)).to_string()).collect())
        .collect())
}

/// `norm(h)`: lower case, letters and digits only.
fn norm(h: &str) -> String {
    h.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

const ALIASES: &[(&str, &[&str])] = &[
    ("time", &["time", "timestamp", "datetime", "date", "t", "opentime", "datetimeutc", "dateutc", "timeutc", "ts", "unix", "barstart"]),
    ("open", &["open", "o", "openprice"]),
    ("high", &["high", "h", "highprice"]),
    ("low", &["low", "l", "lowprice"]),
    ("close", &["close", "c", "closeprice", "last", "price"]),
    ("volume", &["volume", "v", "vol", "basevolume"]),
    ("position", &["position", "pos", "signal", "side", "target", "direction", "value"]),
    ("symbol", &["symbol", "ticker"]),
];

/// `columns(header)`: which cell holds what.
#[derive(Debug, Default, Clone, Copy)]
struct Cols {
    time: Option<usize>,
    open: Option<usize>,
    high: Option<usize>,
    low: Option<usize>,
    close: Option<usize>,
    volume: Option<usize>,
    position: Option<usize>,
    symbol: Option<usize>,
    time_of_day: Option<usize>,
}

fn columns(header: &[String]) -> Cols {
    let h: Vec<String> = header.iter().map(|x| norm(x)).collect();
    let index_of = |n: &str| h.iter().position(|x| x == n);
    let mut col = Cols::default();
    for (k, names) in ALIASES {
        let i = names.iter().find_map(|n| index_of(n));
        if i.is_none() {
            continue;
        }
        match *k {
            "time" => col.time = i,
            "open" => col.open = i,
            "high" => col.high = i,
            "low" => col.low = i,
            "close" => col.close = i,
            "volume" => col.volume = i,
            "position" => col.position = i,
            _ => col.symbol = i,
        }
    }
    // MetaTrader-style exports: a date column and a separate time-of-day column.
    if let (Some(d), Some(t)) = (index_of("date"), index_of("time")) {
        col.time = Some(d);
        col.time_of_day = Some(t);
    }
    col
}

static NUMERIC: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[0-9]+(\.[0-9]+)?$").unwrap());
static DATE_TIME: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(&format!(
        r"(?i)^([0-9]{{4}})[-/.]([0-9]{{1,2}})[-/.]([0-9]{{1,2}})(?:[T ]+([0-9]{{1,2}}):([0-9]{{2}})(?::([0-9]{{2}})(?:\.[0-9]+)?)?)?[{}]*(Z|[+-][0-9]{{2}}:?[0-9]{{2}}|UTC)?$",
        jsval::JS_WS_CLASS
    ))
    .unwrap()
});
static ZONE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"([+-])([0-9]{2}):?([0-9]{2})").unwrap());

/// `Date.UTC(y, mo, d, h, mi, s)` in milliseconds, for the whole numbers `parseTime` passes
/// (years 0..=99 mean 1900..=1999; months, days and times overflow into the next unit).
fn date_utc(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> f64 {
    let y = if (0..=99).contains(&y) { 1900 + y } else { y };
    let ym = y + mo.div_euclid(12);
    let mn = mo.rem_euclid(12);
    let days = series::days_from_civil(ym, mn + 1, 1) + d - 1;
    let ms = days as f64 * 86_400_000.0 + (h * 3_600_000 + mi * 60_000 + s * 1000) as f64;
    if ms.abs() > 8.64e15 {
        f64::NAN
    } else {
        ms
    }
}

/// `parseTime(cell, timeOfDay)`: seconds since 1970 (UTC), NaN when it can't be read. `None` is
/// JavaScript's `undefined` (a missing cell).
pub fn parse_time(cell: Option<&str>, time_of_day: Option<&str>) -> f64 {
    let s = jsval::trim(cell.unwrap_or("undefined"));
    let tod = time_of_day.filter(|t| !t.is_empty()); // truthiness
    if NUMERIC.is_match(s) && tod.is_none() {
        let n = jsval::string_to_number(s);
        if n > 1e17 {
            return (n / 1e9).floor();
        }
        if n > 1e14 {
            return (n / 1e6).floor();
        }
        if n > 1e11 {
            return (n / 1e3).floor();
        }
        if n > 1e8 {
            return n.floor();
        }
    }
    let joined;
    let target = match tod {
        Some(t) => {
            joined = format!("{s} {}", jsval::trim(t));
            joined.as_str()
        }
        None => s,
    };
    let Some(m) = DATE_TIME.captures(target) else { return f64::NAN };
    let g = |i: usize, dflt: i64| m.get(i).map(|x| x.as_str().parse::<i64>().unwrap_or(0)).unwrap_or(dflt);
    let mut t = date_utc(g(1, 0), g(2, 0) - 1, g(3, 0), g(4, 0), g(5, 0), g(6, 0)) / 1000.0;
    if let Some(zone) = m.get(7).map(|z| z.as_str()) {
        if !zone.eq_ignore_ascii_case("z") && !zone.eq_ignore_ascii_case("utc") {
            if let Some(z) = ZONE.captures(zone) {
                let sign = if &z[1] == "-" { -1.0 } else { 1.0 };
                let hh: f64 = z[2].parse().unwrap_or(0.0);
                let mm: f64 = z[3].parse().unwrap_or(0.0);
                t -= sign * (hh * 3600.0 + mm * 60.0);
            }
        }
    }
    t
}

const TIME_HELP: &str = "Use a time like 2026-10-14 14:30:00 (UTC), an ISO time like 2026-10-14T14:30:00Z, or Unix seconds.";

/// `tfLabel(sec)`: 60 -> "1m", 86400 -> "1D".
pub fn tf_label(sec: f64) -> String {
    let n = jsjson::number_to_string;
    if sec % 2592000.0 == 0.0 {
        format!("{}M", n(sec / 2592000.0))
    } else if sec % 604800.0 == 0.0 {
        format!("{}W", n(sec / 604800.0))
    } else if sec % 86400.0 == 0.0 {
        format!("{}D", n(sec / 86400.0))
    } else if sec % 3600.0 == 0.0 {
        format!("{}h", n(sec / 3600.0))
    } else if sec % 60.0 == 0.0 {
        format!("{}m", n(sec / 60.0))
    } else {
        format!("{}s", n(sec))
    }
}

/// `Number(cell)`, with a missing cell (`undefined`) as NaN.
fn num(cell: Option<&str>) -> f64 {
    cell.map(jsval::string_to_number).unwrap_or(f64::NAN)
}

/// `String(cell).slice(0, n)`.
fn shown(cell: Option<&str>, n: usize) -> String {
    crate::providers::symbols::slice_utf16(cell.unwrap_or("undefined"), n)
}

fn cell(row: &[String], i: Option<usize>) -> Option<&str> {
    i.and_then(|i| row.get(i)).map(String::as_str)
}

fn time_error(r: usize, c: Option<&str>) -> AppError {
    bad(format!("Row {}: couldn't read the time \"{}\". {TIME_HELP}", r + 1, shown(c, 40)))
}

/// `parseBars(text)`: bars from CSV text. Errors name the row and what to change.
pub fn parse_bars(text: &str) -> Result<ParsedBars> {
    let rows = rows_of(text)?;
    let mut col = columns(&rows[0]);
    let mut start = 1;
    if col.time.is_none() || col.close.is_none() {
        if parse_time(rows[0].first().map(String::as_str), None).is_finite() && rows[0].len() >= 5 {
            col = Cols {
                time: Some(0),
                open: Some(1),
                high: Some(2),
                low: Some(3),
                close: Some(4),
                volume: (rows[0].len() > 5).then_some(5),
                ..Cols::default()
            };
            start = 0;
        } else {
            return Err(bad(
                "Couldn't find the time and close columns. Name them time, open, high, low, close and volume in the first row.",
            ));
        }
    }
    let mut symbols: IndexSet<String> = IndexSet::new();
    let mut bars: Vec<Candle> = Vec::with_capacity(rows.len());
    let mut skipped = 0usize;
    for (r, row) in rows.iter().enumerate().skip(start) {
        let tc = cell(row, col.time);
        let time = parse_time(tc, cell(row, col.time_of_day));
        if !time.is_finite() {
            return Err(time_error(r, tc));
        }
        let close_cell = cell(row, col.close);
        let close = num(close_cell);
        let open = if col.open.is_some() { num(cell(row, col.open)) } else { close };
        let high = if col.high.is_some() { num(cell(row, col.high)) } else { jsval::max(open, close) };
        let low = if col.low.is_some() { num(cell(row, col.low)) } else { jsval::min(open, close) };
        if ![open, high, low, close].iter().all(|x| x.is_finite()) || close_cell == Some("") {
            skipped += 1;
            continue;
        }
        if let Some(s) = cell(row, col.symbol).filter(|s| !s.is_empty()) {
            symbols.insert(s.to_string());
        }
        let volume = if col.volume.is_some() {
            let v = num(cell(row, col.volume));
            if v.is_nan() || v == 0.0 {
                0.0
            } else {
                v
            }
        } else {
            0.0
        };
        bars.push(Candle {
            time,
            open,
            high: jsval::max(jsval::max(high, open), close),
            low: jsval::min(jsval::min(low, open), close),
            close,
            volume,
        });
    }
    if symbols.len() > 1 {
        let first: Vec<&str> = symbols.iter().take(3).map(String::as_str).collect();
        return Err(bad(format!(
            "The file has {} symbols ({}...). Import one symbol per file.",
            symbols.len(),
            first.join(", ")
        )));
    }
    bars.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<Candle> = Vec::with_capacity(bars.len());
    for b in bars {
        match out.last_mut() {
            Some(last) if last.time == b.time => *last = b,
            _ => out.push(b),
        }
    }
    if out.len() < 10 {
        return Err(bad(format!("Only {} usable bars in the file. It needs at least 10.", out.len())));
    }
    // The file's own timeframe: the most common gap between bars (the smaller gap on a tie).
    let mut gaps: IndexMap<u64, (f64, usize)> = IndexMap::new();
    for i in 1..out.len().min(5000) {
        let g = out[i].time - out[i - 1].time;
        gaps.entry(g.to_bits()).or_insert((g, 0)).1 += 1;
    }
    let mut best: Option<(f64, usize)> = None;
    for &(g, n) in gaps.values() {
        best = match best {
            Some((bg, bn)) if bn > n || (bn == n && bg <= g) => Some((bg, bn)),
            _ => Some((g, n)),
        };
    }
    let base_seconds = best.map(|b| b.0).unwrap_or(f64::NAN);
    Ok(ParsedBars { bars: out, base_seconds, skipped })
}

// ---------- bars: store, list, chart ----------

fn load(st: &AppState, name: &str) -> Result<Arc<Parsed>> {
    let file = imports_dir(st).join(format!("{name}.csv"));
    let meta = std::fs::metadata(&file).map_err(|_| {
        AppError::not_found(format!(
            "There's no imported file called {name}. Import it from the strategy tester's \"Your own data\" row."
        ))
    })?;
    let mtime = jsval::mtime_ms(&meta);
    if let Some(hit) = lock(&st.imports.parsed).get(name) {
        if hit.mtime == mtime {
            return Ok(hit.clone());
        }
    }
    if meta.is_dir() {
        return Err(AppError::internal("EISDIR: illegal operation on a directory, read"));
    }
    let bytes = std::fs::read(&file)?;
    let bars = parse_bars(&String::from_utf8_lossy(&bytes))?;
    let p = Arc::new(Parsed { mtime, bars, by_tf: Mutex::new(HashMap::new()) });
    lock(&st.imports.parsed).insert(name.to_string(), p.clone());
    Ok(p)
}

fn summary(name: &str, p: &ParsedBars) -> Value {
    json!({
        "name": name,
        "symbol": format!("CSV:{name}"),
        "bars": p.bars.len(),
        "tf": tf_label(p.base_seconds),
        "from": jsjson::num(p.bars[0].time),
        "to": jsjson::num(p.bars[p.bars.len() - 1].time),
        "skipped": p.skipped,
    })
}

/// `importBars(rawName, text)`: saves the CSV and returns its summary
/// `{ name, symbol, bars, tf, from, to, skipped }`.
pub fn import_bars(st: &AppState, raw_name: Option<&str>, text: &str) -> Result<Value> {
    let name = clean_name(raw_name)?;
    let p = parse_bars(text)?;
    let dir = imports_dir(st);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(format!("{name}.csv")), text)?;
    lock(&st.imports.parsed).remove(&name);
    Ok(summary(&name, &p))
}

/// `listImports()`: summaries of every imported CSV (`{ name, symbol, error }` for a broken one).
pub fn list_imports(st: &AppState) -> Result<Value> {
    let Ok(rd) = std::fs::read_dir(imports_dir(st)) else { return Ok(json!([])) };
    // Node's readdirSync lists names sorted by their bytes (libuv's scandir sort).
    let mut files: Vec<String> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|f| f.ends_with(".csv"))
        .collect();
    files.sort();
    let out = files
        .iter()
        .map(|f| {
            let name = &f[..f.len() - 4];
            match load(st, name) {
                Ok(p) => summary(name, &p.bars),
                Err(e) => json!({ "name": name, "symbol": format!("CSV:{name}"), "error": e.message }),
            }
        })
        .collect();
    Ok(Value::Array(out))
}

/// `csvCandles(name, tf, limit)`: an imported file's bars at `tf` (built from its own timeframe).
pub fn csv_candles(st: &AppState, name: &str, tf: &str, limit: f64) -> Result<CandleSet> {
    let p = load(st, name)?;
    let base = p.bars.base_seconds;
    let want = series::parse_tf(tf).map_err(AppError::internal)?.seconds;
    if want < base {
        let l = tf_label(base);
        return Err(bad(format!("{name} has {l} bars, so it charts at {l} and longer.")));
    }
    let built = {
        let mut by_tf = lock(&p.by_tf);
        match by_tf.get(tf) {
            Some(b) => b.clone(),
            None => {
                let b = Arc::new(series::resample(&p.bars.bars, tf).map_err(AppError::internal)?);
                by_tf.insert(tf.to_string(), b.clone());
                b
            }
        }
    };
    let start = jsval::tail_start(built.len(), limit);
    let note = if want > base {
        format!("Your own bars from {name}.csv, built from its {} bars.", tf_label(base))
    } else {
        format!("Your own bars from {name}.csv.")
    };
    Ok(CandleSet {
        symbol: format!("CSV:{name}"),
        tf: tf.to_string(),
        provider: format!("Your file {name}.csv"),
        candles: built[start..].to_vec(),
        notes: vec![note],
    })
}

// ---------- signals ----------

/// `POSITION_WORDS`, plus what `cell in POSITION_WORDS` also finds on Object.prototype (those
/// are not numbers, so they are refused like any other word).
fn position_word(cell: &str) -> Option<f64> {
    Some(match cell {
        "long" | "buy" => 1.0,
        "short" | "sell" => -1.0,
        "flat" | "none" | "exit" | "close" => 0.0,
        "constructor" | "__proto__" => f64::NAN,
        _ => return None,
    })
}

/// `parseSignals(text)`: time and position per row; only the changes are kept.
pub fn parse_signals(text: &str) -> Result<Signals> {
    let rows = rows_of(text)?;
    let mut col = columns(&rows[0]);
    let mut start = 1;
    if col.time.is_none() || col.position.is_none() {
        if parse_time(rows[0].first().map(String::as_str), None).is_finite() && rows[0].len() >= 2 {
            col = Cols { time: Some(0), position: Some(rows[0].len() - 1), ..Cols::default() };
            start = 0;
        } else {
            return Err(bad("Couldn't find the time and position columns. Name them time and position in the first row."));
        }
    }
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(rows.len());
    for (r, row) in rows.iter().enumerate().skip(start) {
        let tc = cell(row, col.time);
        let time = parse_time(tc, cell(row, col.time_of_day));
        if !time.is_finite() {
            return Err(time_error(r, tc));
        }
        let pc = cell(row, col.position);
        let c = jsval::trim(pc.unwrap_or("")).to_lowercase();
        let pos = position_word(&c).unwrap_or_else(|| jsval::string_to_number(&c));
        if !pos.is_finite() || pos < -1.0 || pos > 1.0 {
            return Err(bad(format!(
                "Row {}: the position \"{}\" isn't one of 1 (long), 0 (flat) or -1 (short).",
                r + 1,
                shown(pc, 20)
            )));
        }
        pts.push((time, pos));
    }
    pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut changes: Vec<(f64, f64)> = vec![];
    for &(t, p) in &pts {
        if changes.last().is_none_or(|l| l.1 != p) {
            changes.push((t, p));
        }
    }
    if pts.is_empty() {
        return Err(bad("The file has no rows"));
    }
    Ok(Signals { rows: pts.len(), changes, from: pts[0].0, to: pts[pts.len() - 1].0 })
}

/// `JSON.stringify` of an array of numbers.
fn num_array(xs: impl Iterator<Item = f64>) -> String {
    let parts: Vec<String> = xs.map(jsjson::number).collect();
    format!("[{}]", parts.join(","))
}

/// `signalIndicatorSource(name, s, fileName)`: the custom indicator file a signal becomes.
/// `file_name` is `q.name` as sent (None if absent).
pub fn signal_indicator_source(name: &str, s: &Signals, file_name: Option<&str>) -> Result<String> {
    Ok(signal_indicator_source_on(name, s, file_name, &jsval::iso_now()[..10]))
}

/// [`signal_indicator_source`] with the date written into the header given (`YYYY-MM-DD`).
pub fn signal_indicator_source_on(name: &str, s: &Signals, file_name: Option<&str>, date: &str) -> String {
    let from = match file_name {
        Some(f) if !f.is_empty() => f,
        _ => name,
    };
    let from = from.replace(['\r', '\n'], " ");
    let t = num_array(s.changes.iter().map(|c| c.0));
    let p = num_array(s.changes.iter().map(|c| c.1));
    let title = jsjson::quote(&format!("Signal: {name}"));
    format!(
        r##"// Position signal imported from {from} on {date}.
// +1 long, 0 flat, -1 short, each holding until the next change. Import the CSV again to replace it.
const T = {t};
const P = {p};

export default {{
  name: {title},
  overlay: false,
  inputs: [],
  outputs: [{{ key: "position", label: "Position", kind: "histogram", color: "#2962ff" }}],
  levels: [0],
  calc(bars) {{
    const position = new Array(bars.length).fill(NaN);
    const colors = new Array(bars.length).fill("#787b86");
    let k = -1;
    for (let i = 0; i < bars.length; i++) {{
      const end = i + 1 < bars.length ? bars[i + 1].time : bars[i].time + (i ? bars[i].time - bars[i - 1].time : 86400);
      while (k + 1 < T.length && T[k + 1] < end) k++;
      if (k < 0) continue;
      position[i] = P[k];
      colors[i] = P[k] > 0 ? "#089981" : P[k] < 0 ? "#f23645" : "#787b86";
    }}
    return {{ position, colors }};
  }},
}};
"##
    )
}

/// `signalStrategy(id)`: tester rules that trade a signal exactly.
pub fn signal_strategy(id: &str) -> Value {
    json!({
        "indicators": { "signal": { "id": id } },
        "entryLong": [{ "left": "signal", "op": ">", "right": 0 }],
        "exitLong": [{ "left": "signal", "op": "<=", "right": 0 }],
        "entryShort": [{ "left": "signal", "op": "<", "right": 0 }],
        "exitShort": [{ "left": "signal", "op": ">=", "right": 0 }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_times() {
        assert_eq!(clean_name(Some("btc 1m (Alpaca).csv")).unwrap(), "BTC_1M_ALPACA");
        assert_eq!(clean_name(Some("x.TXT")).unwrap(), "X");
        assert!(clean_name(None).is_err());
        let t = 1_791_988_200.0; // 2026-10-14 14:30 UTC
        assert_eq!(parse_time(Some("2026-10-14T10:30:00-04:00"), None), t);
        assert_eq!(parse_time(Some("2026.10.14"), Some("14:30")), t);
        assert!(parse_time(Some("14/10/2026"), None).is_nan());
        assert_eq!(tf_label(60.0), "1m");
        assert_eq!(tf_label(90.0), "90s");
    }
}
