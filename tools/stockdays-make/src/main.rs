//! Makes the stock day files of JZ Charts from Databento downloads.
//!
//!     stockdays-make <folder with movers.csv and mbo/> <output folder> [day...]
//!     stockdays-make halts <folder of Nasdaq status files> <folder with movers.csv> <halts.json>
//!     stockdays-make depth <folder with movers.csv, mbo/ and stockdays/> <output folder> [day...]
//!     stockdays-make scanner <the scanner's list> <the stocks added by hand> <scanner.json>
//!
//! Reads each day's orders and trades on Nasdaq, keeps the trades, and joins them into 1-second bars
//! from 04:00 to 20:00 New York. Every file is read back and compared before it takes its name, and
//! each stock's prices are checked against its daily bar. Days that are already made are skipped.

use dbn::decode::{dbn::Decoder, DbnMetadata, DecodeRecord};
use dbn::MboMsg;
use jiff::civil::{date, time};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use stockdays::{day_number, write_day, Day, Second, Source, DAY_SECONDS};

mod depth;
mod halts;
mod scanner;

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// What the list of movers says about a stock on its day.
#[derive(Clone)]
struct Mover {
    symbol: String,
    prev_close: i64,
    high: f64,
    low: f64,
}

/// The first 20 of each day, by day. Columns: day,rank,symbol,prev_close,open,high,low,close,volume,gain,split
fn movers(path: &Path) -> Res<HashMap<String, Vec<Mover>>> {
    let mut out: HashMap<String, Vec<Mover>> = HashMap::new();
    for line in fs::read_to_string(path)?.lines().skip(1) {
        let f: Vec<&str> = line.split(',').collect();
        let [day, rank, symbol, prev, _, high, low, _, _, _, split] = f[..] else {
            return Err(format!("odd line in the list of movers: {line}").into());
        };
        if rank.parse::<u32>()? > 20 {
            continue;
        }
        // Before a split the price was in other shares.
        let prev_close = if split == "True" { 0 } else { (prev.parse::<f64>()? * stockdays::UNITS).round() as i64 };
        out.entry(day.into()).or_default().push(Mover { symbol: symbol.into(), prev_close, high: high.parse()?, low: low.parse()? });
    }
    Ok(out)
}

/// 04:00 New York on a `yyyy-mm-dd` day, with the day as `yyyymmdd`.
fn opening(day: &str) -> Res<(u32, i64)> {
    let n: u32 = day.replace('-', "").parse()?;
    day_number(n).ok_or("no such day")?;
    let at = date((n / 10_000) as i16, (n / 100 % 100) as i8, (n % 100) as i8).to_datetime(time(4, 0, 0, 0));
    Ok((n, at.in_tz("America/New_York")?.timestamp().as_second()))
}

struct Made {
    trades: u64,
    outside: u64,
    late: u64,
    missing: Vec<String>,
    notes: Vec<String>,
    bytes: usize,
    bars: usize,
}

fn make(file: &Path, out: &Path, day: &str, list: &[Mover]) -> Res<Made> {
    let (number, open) = opening(day)?;
    let mut dec = Decoder::from_zstd_file(file)?;
    let on = time_date(number)?;
    let names = dec.metadata().symbol_map_for_date(on)?;
    let ids: HashMap<_, usize> = names
        .inner()
        .iter()
        .filter_map(|(id, name)| list.iter().position(|m| m.symbol == *name).map(|i| (*id, i)))
        .collect();
    let mut bars: Vec<Vec<Second>> = vec![Vec::new(); list.len()];
    let mut m = Made { trades: 0, outside: 0, late: 0, missing: vec![], notes: vec![], bytes: 0, bars: 0 };
    while let Some(r) = dec.decode_record::<MboMsg>()? {
        // A trade comes as T, and once more as F for each resting order it filled: count it once.
        if r.action as u8 != b'T' {
            continue;
        }
        let Some(&i) = ids.get(&r.hd.instrument_id.into()) else {
            return Err(format!("a trade of a stock that isn't on the list ({})", r.hd.instrument_id).into());
        };
        if r.price <= 0 || r.price == i64::MAX || r.price % 100_000 != 0 || r.size == 0 {
            return Err(format!("{} has a trade of {} at {}", list[i].symbol, r.size, r.price).into());
        }
        let at = (r.hd.ts_event as i64).div_euclid(1_000_000_000) - open;
        if !(0..i64::from(DAY_SECONDS)).contains(&at) {
            m.outside += 1;
            continue;
        }
        m.trades += 1;
        let (p, size) = (r.price / 100_000, u64::from(r.size));
        match bars[i].last_mut() {
            Some(b) if i64::from(b.at) >= at => {
                m.late += u64::from(i64::from(b.at) > at);
                b.high = b.high.max(p);
                b.low = b.low.min(p);
                b.close = p;
                b.volume += size;
            }
            _ => bars[i].push(Second { at: at as u32, open: p, high: p, low: p, close: p, volume: size }),
        }
    }
    let mut stocks = Vec::new();
    for (mover, seconds) in list.iter().zip(bars) {
        if seconds.is_empty() {
            m.missing.push(mover.symbol.clone());
            continue;
        }
        // Nasdaq's own regular hours against the daily bar of all US exchanges: inside it, and near its ends.
        let day_only = || seconds.iter().filter(|b| (19_800..43_200).contains(&b.at));
        let high = day_only().map(|b| b.high).max().unwrap_or(0) as f64 / stockdays::UNITS;
        let low = day_only().map(|b| b.low).min().unwrap_or(0) as f64 / stockdays::UNITS;
        if (high / mover.high - 1.0).abs() > 0.03 || (low / mover.low - 1.0).abs() > 0.03 {
            m.notes.push(format!("{} {low}-{high}, daily bar {}-{}", mover.symbol, mover.low, mover.high));
        }
        m.bars += seconds.len();
        stocks.push(Source { symbol: mover.symbol.clone(), prev_close: mover.prev_close, seconds });
    }
    let bytes = write_day(number, open, &stocks)?;
    m.bytes = bytes.len();
    let part = out.join(format!(".{day}.part"));
    fs::write(&part, &bytes)?;
    let back = Day::open(&part)?;
    for s in &stocks {
        let row = back.stock(&s.symbol).ok_or("a stock went missing")?;
        if back.read(row)? != s.seconds || row.prev_close != s.prev_close {
            return Err(format!("{} reads back differently", s.symbol).into());
        }
    }
    fs::rename(&part, out.join(format!("{day}.jzs")))?;
    Ok(m)
}

fn time_date(n: u32) -> Res<time::Date> {
    let month = time::Month::try_from((n / 100 % 100) as u8)?;
    Ok(time::Date::from_calendar_date((n / 10_000) as i32, month, (n % 100) as u8)?)
}

fn run() -> Res<bool> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [what, status, from, out] = &args[..] {
        if what == "halts" {
            return halts::make(status.as_ref(), from.as_ref(), out.as_ref());
        }
        if what == "scanner" {
            return scanner::make(status.as_ref(), from.as_ref(), out.as_ref());
        }
    }
    if let [what, from, out, only @ ..] = &args[..] {
        if what == "depth" {
            return depth::make(from.as_ref(), out.as_ref(), only);
        }
    }
    let [from, out, only @ ..] = &args[..] else {
        return Err("usage: stockdays-make <folder with movers.csv and mbo/> <output folder> [day...]".into());
    };
    let (from, out) = (PathBuf::from(from), PathBuf::from(out));
    let list = movers(&from.join("movers.csv"))?;
    fs::create_dir_all(&out)?;
    let mut days: Vec<&String> = list.keys().filter(|d| only.is_empty() || only.contains(d)).collect();
    days.sort();
    let source = |d: &str| from.join("mbo").join(format!("{d}.mbo.dbn.zst"));
    let absent: Vec<&&String> = days.iter().filter(|d| !source(d).exists()).collect();
    let todo: Vec<&&String> = days.iter().filter(|d| source(d).exists() && !out.join(format!("{d}.jzs")).exists()).collect();
    println!("{} days on the list, {} not downloaded, {} to make", days.len(), absent.len(), todo.len());
    let (next, failed, totals) = (AtomicUsize::new(0), AtomicUsize::new(0), Mutex::new([0u64; 5]));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(day) = todo.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match make(&source(day), &out, day, &list[**day]) {
                        Ok(m) => {
                            let mut line = format!("{day}  {} trades, {} bars, {:.2} MB", m.trades, m.bars, m.bytes as f64 / 1e6);
                            if m.outside + m.late > 0 {
                                line += &format!("; {} before 4 am, {} out of order", m.outside, m.late);
                            }
                            if !m.missing.is_empty() {
                                line += &format!("; NO TRADES: {}", m.missing.join(" "));
                            }
                            if !m.notes.is_empty() {
                                line += &format!("; DIFFERS: {}", m.notes.join(" | "));
                            }
                            println!("{line}");
                            let mut t = totals.lock().unwrap_or_else(|e| e.into_inner());
                            for (a, b) in t.iter_mut().zip([m.trades, m.bars as u64, m.bytes as u64, m.missing.len() as u64, m.notes.len() as u64]) {
                                *a += b;
                            }
                        }
                        Err(e) => {
                            failed.fetch_add(1, Ordering::Relaxed);
                            println!("{day}  FAILED: {e}");
                        }
                    }
                }
            });
        }
    });
    let [trades, bars, bytes, missing, notes] = *totals.lock().unwrap_or_else(|e| e.into_inner());
    let failed = failed.into_inner();
    println!("DONE: {} days made, {failed} failed; {trades} trades, {bars} bars, {:.0} MB; {missing} stocks without trades, {notes} that differ from their daily bar", todo.len() - failed, bytes as f64 / 1e6);
    Ok(failed == 0)
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(e) => {
            eprintln!("stockdays-make: {e}");
            std::process::exit(1);
        }
    }
}
