//! Recorded stock days for replay: the small-cap movers of one trading day in one file.
//!
//! Each stock of each day stands alone. A mover's days are weeks apart and may have a split or
//! another company between them, so bars of two days are never joined.
//!
//! ```text
//! "JZSTOCK1"
//! u32 date (yyyymmdd), u32 stock count, i64 04:00 New York in UTC seconds
//! 48 bytes per stock: symbol, previous close, price step, bar count, place, length, checksum
//! the 1-second bars, stock by stock, as variable-length numbers in price steps
//! ```
//!
//! The order book and the tape of a day are in a second file ([`depth`]): a day can do without.
//!
//! The futures packs (`jzhistory`) have their own rules and their own format. Neither reads the other's.

pub mod depth;

use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"JZSTOCK1";
const HEAD: usize = 24;
const ROW: usize = 48;
const MAX_STOCKS: usize = 1_000;
/// A bar is six numbers of at most 10 bytes.
const MAX_BAR_BYTES: u32 = 60;
/// Prices are kept in ten-thousandths of a dollar.
pub const UNITS: f64 = 10_000.0;
/// From 04:00 to 20:00 New York: pre-market, the regular session and after hours.
pub const DAY_SECONDS: u32 = 16 * 3600;

/// One second of trading. `at` counts seconds from 04:00 New York; prices are in 1/10,000 dollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Second {
    pub at: u32,
    pub open: i64,
    pub high: i64,
    pub low: i64,
    pub close: i64,
    pub volume: u64,
}

/// A bar as a chart wants it. `time` is its start in UTC seconds (UTC midnight of the date for 1 day and up).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

/// A stock in a day file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stock {
    pub symbol: String,
    /// The close of the trading day before, in 1/10,000 dollars. 0 when it can't be compared (a split).
    pub prev_close: i64,
    /// The step its prices were kept in: 100 (a cent) or 1.
    pub step: u32,
    pub bars: u32,
    /// Which of the day's files it is in, and where its bars start there.
    file: usize,
    place: u64,
    len: u32,
    sum: u64,
}

fn bad(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, msg.into())
}

/// Days since 1970-01-01 of a `yyyymmdd` date, or None when there is no such day.
pub fn day_number(date: u32) -> Option<i64> {
    let (y, m, d) = (i64::from(date / 10_000), date / 100 % 100, date % 100);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let long = match m {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1970..=2200).contains(&y) || d == 0 || d > long {
        return None;
    }
    let (m, d) = (i64::from(m), i64::from(d));
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

/// `2024-07-03` for `20240703`.
pub fn date_text(date: u32) -> String {
    format!("{:04}-{:02}-{:02}", date / 10_000, date / 100 % 100, date % 100)
}

/// 04:00 New York is 08:00 UTC in summer and 09:00 in winter.
fn open_fits(date: u32, open: i64) -> bool {
    day_number(date).is_some_and(|d| matches!(open - d * 86_400, 28_800 | 32_400))
}

/// Letters, digits and dots, starting with a letter: it goes into a chart's symbol.
pub fn symbol_fits(s: &str) -> bool {
    (1..=12).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_uppercase())
        && s.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'.')
}

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

fn put(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn put_signed(out: &mut Vec<u8>, n: i64) {
    put(out, ((n << 1) ^ (n >> 63)) as u64);
}

struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    fn next(&mut self) -> Result<u64> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.0.split_first().ok_or_else(|| bad("a stock ends too early"))?;
            self.0 = rest;
            n |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(n);
            }
        }
        Err(bad("a number is too long"))
    }
    fn signed(&mut self) -> Result<i64> {
        let n = self.next()?;
        Ok((n >> 1) as i64 ^ -((n & 1) as i64))
    }
}

/// A stock as the converter hands it over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub symbol: String,
    pub prev_close: i64,
    pub seconds: Vec<Second>,
}

/// The bytes of a day file. Stocks are stored by name: the order they are in must not tell which one
/// ran the furthest.
pub fn write_day(date: u32, open: i64, stocks: &[Source]) -> Result<Vec<u8>> {
    if !open_fits(date, open) {
        return Err(bad(format!("{date} doesn't open at 04:00 New York")));
    }
    if stocks.is_empty() || stocks.len() > MAX_STOCKS {
        return Err(bad("no stocks to write, or too many"));
    }
    let mut order: Vec<&Source> = stocks.iter().collect();
    order.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    if let Some(w) = order.windows(2).find(|w| w[0].symbol == w[1].symbol) {
        return Err(bad(format!("{} is there twice", w[0].symbol)));
    }
    let (mut rows, mut blob) = (Vec::new(), Vec::new());
    for s in order {
        let whole = s.seconds.iter().all(|b| [b.open, b.high, b.low, b.close].iter().all(|p| p % 100 == 0));
        let step: i64 = if whole { 100 } else { 1 };
        if !symbol_fits(&s.symbol) || s.seconds.is_empty() || s.prev_close < 0 {
            return Err(bad(format!("{} can't be written", s.symbol)));
        }
        let start = blob.len();
        let (mut last, mut close) = (-1i64, 0i64);
        for b in &s.seconds {
            let at = i64::from(b.at);
            let fits = b.low > 0 && b.low <= b.open.min(b.close) && b.high >= b.open.max(b.close);
            if at <= last || b.at >= DAY_SECONDS || !fits || b.volume == 0 {
                return Err(bad(format!("{} has a bar at second {} that can't be right", s.symbol, b.at)));
            }
            let [o, h, l, c] = [b.open / step, b.high / step, b.low / step, b.close / step];
            put(&mut blob, (at - last - 1) as u64);
            put_signed(&mut blob, o - close);
            put_signed(&mut blob, c - o);
            put(&mut blob, (h - o.max(c)) as u64);
            put(&mut blob, (o.min(c) - l) as u64);
            put(&mut blob, b.volume);
            (last, close) = (at, c);
        }
        let mut name = [0u8; 12];
        name[..s.symbol.len()].copy_from_slice(s.symbol.as_bytes());
        rows.extend(name);
        rows.extend(s.prev_close.to_le_bytes());
        rows.extend((step as u32).to_le_bytes());
        rows.extend((s.seconds.len() as u32).to_le_bytes());
        rows.extend(u32::try_from(start).map_err(|_| bad("the day is too big"))?.to_le_bytes());
        rows.extend(((blob.len() - start) as u32).to_le_bytes());
        rows.extend([0u8; 4]);
        rows.extend(checksum(&blob[start..]).to_le_bytes());
    }
    let mut out = MAGIC.to_vec();
    out.extend(date.to_le_bytes());
    out.extend((stocks.len() as u32).to_le_bytes());
    out.extend(open.to_le_bytes());
    out.extend(rows);
    out.extend(blob);
    Ok(out)
}

/// One trading day, from one file or several. Holds no open file: there are hundreds of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    pub date: u32,
    /// 04:00 New York in UTC seconds.
    pub open: i64,
    /// By name.
    pub stocks: Vec<Stock>,
    files: Vec<PathBuf>,
}

impl Day {
    pub fn open(path: &Path) -> Result<Day> {
        let mut f = File::open(path)?;
        let size = f.metadata()?.len();
        let mut head = [0u8; HEAD];
        f.read_exact(&mut head)?;
        if &head[..8] != MAGIC {
            return Err(bad("not a stock day file"));
        }
        let (date, count) = (u32_at(&head, 8), u32_at(&head, 12) as usize);
        let open = u64_at(&head, 16) as i64;
        if !open_fits(date, open) || count == 0 || count > MAX_STOCKS {
            return Err(bad("an odd date, opening time or number of stocks"));
        }
        let mut rows = vec![0; count * ROW];
        f.read_exact(&mut rows)?;
        let start = (HEAD + rows.len()) as u64;
        let blob = size - start;
        let mut stocks: Vec<Stock> = Vec::with_capacity(count);
        for r in rows.chunks_exact(ROW) {
            let end = r[..12].iter().position(|c| *c == 0).unwrap_or(12);
            let symbol = String::from_utf8_lossy(&r[..end]).into_owned();
            let offset = u64::from(u32_at(r, 28));
            let s = Stock {
                symbol,
                prev_close: u64_at(r, 12) as i64,
                step: u32_at(r, 20),
                bars: u32_at(r, 24),
                file: 0,
                place: start + offset,
                len: u32_at(r, 32),
                sum: u64_at(r, 40),
            };
            let fits = symbol_fits(&s.symbol)
                && s.prev_close >= 0
                && matches!(s.step, 1 | 100)
                && (1..=DAY_SECONDS).contains(&s.bars)
                && s.len <= s.bars * MAX_BAR_BYTES
                && offset + u64::from(s.len) <= blob
                && stocks.last().is_none_or(|p| p.symbol < s.symbol);
            if !fits {
                return Err(bad(format!("{:?} doesn't fit the file", s.symbol)));
            }
            stocks.push(s);
        }
        Ok(Day { date, open, stocks, files: vec![path.to_path_buf()] })
    }

    /// Adds the stocks of another file of the same day. One that is already here stays as it is.
    pub fn join(&mut self, other: Day) -> Result<()> {
        if (other.date, other.open) != (self.date, self.open) {
            return Err(bad("another day, or another opening time"));
        }
        let before = self.files.len();
        let more: Vec<Stock> = other.stocks.into_iter().filter(|s| self.stock(&s.symbol).is_none()).map(|s| Stock { file: before + s.file, ..s }).collect();
        self.files.extend(other.files);
        self.stocks.extend(more);
        self.stocks.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        Ok(())
    }

    pub fn stock(&self, symbol: &str) -> Option<&Stock> {
        self.stocks.binary_search_by(|s| s.symbol.as_str().cmp(symbol)).ok().map(|i| &self.stocks[i])
    }

    /// Every second a stock traded in.
    pub fn read(&self, s: &Stock) -> Result<Vec<Second>> {
        let mut buf = vec![0; s.len as usize];
        let mut f = File::open(self.files.get(s.file).ok_or_else(|| bad("not a stock of this day"))?)?;
        f.seek(SeekFrom::Start(s.place))?;
        f.read_exact(&mut buf)?;
        if checksum(&buf) != s.sum {
            return Err(bad(format!("{} on {} is damaged", s.symbol, date_text(self.date))));
        }
        let wide = || bad("a price is out of range");
        let step = i64::from(s.step);
        let mut cur = Cursor(&buf);
        let mut out = Vec::with_capacity(s.bars as usize);
        let (mut next, mut close) = (0u64, 0i64);
        for _ in 0..s.bars {
            let at = next.checked_add(cur.next()?).filter(|a| *a < u64::from(DAY_SECONDS)).ok_or_else(|| bad("a bar is past the day's end"))?;
            next = at + 1;
            let o = close.checked_add(cur.signed()?).ok_or_else(wide)?;
            let c = o.checked_add(cur.signed()?).ok_or_else(wide)?;
            let up = i64::try_from(cur.next()?).map_err(|_| wide())?;
            let down = i64::try_from(cur.next()?).map_err(|_| wide())?;
            let h = o.max(c).checked_add(up).ok_or_else(wide)?;
            let l = o.min(c).checked_sub(down).ok_or_else(wide)?;
            let price = |n: i64| n.checked_mul(step).ok_or_else(wide);
            out.push(Second { at: at as u32, open: price(o)?, high: price(h)?, low: price(l)?, close: price(c)?, volume: cur.next()? });
            close = c;
        }
        if !cur.0.is_empty() {
            return Err(bad(format!("{} has bytes left over", s.symbol)));
        }
        Ok(out)
    }

    /// Bars of `size` seconds, counted from 04:00 New York. None means one bar for the day.
    pub fn bars(&self, s: &Stock, size: Option<u32>) -> Result<Vec<Bar>> {
        let midnight = day_number(self.date).unwrap_or(0) * 86_400;
        let mut out: Vec<Bar> = Vec::new();
        for b in self.read(s)? {
            let time = match size {
                Some(n) if n > 0 => self.open + i64::from(b.at / n * n),
                _ => midnight,
            };
            let [open, high, low, close] = [b.open, b.high, b.low, b.close].map(|p| p as f64 / UNITS);
            match out.last_mut() {
                Some(l) if l.time == time => {
                    l.high = l.high.max(high);
                    l.low = l.low.min(low);
                    l.close = close;
                    l.volume += b.volume as f64;
                }
                _ => out.push(Bar { time, open, high, low, close, volume: b.volume as f64 }),
            }
        }
        Ok(out)
    }
}

/// The day files of a folder, `2024-07-03.jzs` and so on, oldest first, and those left out with the reason.
pub fn open_folder(dir: &Path) -> (Vec<Day>, Vec<String>) {
    let (mut days, mut refused) = (Vec::new(), Vec::new());
    for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        if !name.ends_with(".jzs") || name.starts_with('.') {
            continue;
        }
        match Day::open(&path) {
            Ok(d) if name != format!("{}.jzs", date_text(d.date)) => refused.push(format!("{name}: the name doesn't match what's inside")),
            Ok(d) => days.push(d),
            Err(e) => refused.push(format!("{name}: {e}")),
        }
    }
    days.sort_by_key(|d| d.date);
    (days, refused)
}

/// The days of several folders, each day once. A stock that two folders have is the first one's.
pub fn open_folders(dirs: &[PathBuf]) -> (Vec<Day>, Vec<String>) {
    let (mut days, mut refused): (Vec<Day>, Vec<String>) = (Vec::new(), Vec::new());
    for dir in dirs {
        let folder = dir.file_name().unwrap_or_default().to_string_lossy();
        let (more, left_out) = open_folder(dir);
        refused.extend(left_out.into_iter().map(|r| format!("{folder}/{r}")));
        for day in more {
            match days.binary_search_by_key(&day.date, |d| d.date) {
                Ok(i) => {
                    let name = date_text(day.date);
                    if let Err(e) = days[i].join(day) {
                        refused.push(format!("{folder}/{name}.jzs: {e}"));
                    }
                }
                Err(i) => days.insert(i, day),
            }
        }
    }
    (days, refused)
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}
fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from(u32_at(b, i)) | u64::from(u32_at(b, i + 4)) << 32
}
