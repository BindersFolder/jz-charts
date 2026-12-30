//! The order book (Level 2) and the tape of a recorded stock day, in a file of its own beside the bars.
//!
//! ```text
//! "JZDEPTH1"
//! u32 date (yyyymmdd), u32 stock count, i64 04:00 New York in UTC seconds, u32 cell (ms),
//! u32 checksum of all that comes before the lists of blocks, but for itself
//! 40 bytes per stock: symbol, tape blocks, book blocks, place, length, checksum of its list of blocks
//! per stock: 20 bytes per block (first time, count, place, length, checksum), then the blocks
//! ```
//!
//! Times are milliseconds after 04:00 New York. A book is stamped with the end of its cell: the book of
//! 1000 holds everything that happened before 1000 and nothing from then on, so a replay that stands at
//! a moment can show the last book stamped at or before it. Books are saved only when they changed.
//!
//! Every block starts from nothing: a book block with a whole book, a tape block with a whole price.
//! So a jump reads one or two blocks, not the day.

use crate::{bad, checksum, date_text, open_fits, put, symbol_fits, u32_at, u64_at, Cursor, DAY_SECONDS, MAX_STOCKS};
use std::fs::File;
use std::io::{Read, Result, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"JZDEPTH1";
const HEAD: usize = 32;
/// Where the head's checksum is, its last number.
const SUM: usize = 28;
const ROW: usize = 40;
const ENTRY: usize = 20;
/// What a file's name ends with: `2024-07-03.jzd`.
pub const KIND: &str = "jzd";
/// Price levels kept on each side.
pub const LEVELS: usize = 10;
/// Books and trades in a block.
const PER_BLOCK: usize = 256;
/// Far more than a block can need.
const MAX_BLOCK: u32 = 1 << 20;
const DAY_MS: u32 = DAY_SECONDS * 1000;

/// Who was in a hurry: the side that took the other's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Not known: a trade against a hidden order, or an auction.
    None,
    Buy,
    Sell,
}

/// A trade. The price is in 1/10,000 dollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trade {
    pub at: u32,
    pub price: i64,
    pub size: u32,
    pub side: Side,
}

/// All the orders at one price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub price: i64,
    pub size: u64,
    pub orders: u32,
}

/// The best prices of each side, the best first, at most [`LEVELS`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Book {
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
}

/// A distance between two prices: in cents when it is whole cents, which it nearly always is.
fn pack(n: u64) -> u64 {
    if n % 100 == 0 {
        n / 100 * 2
    } else {
        n * 2 + 1
    }
}
fn unpack(n: u64) -> Option<i64> {
    let n = if n % 2 == 0 { (n / 2).checked_mul(100)? } else { n / 2 };
    i64::try_from(n).ok()
}
fn put_distance(out: &mut Vec<u8>, n: i64) {
    put(out, pack(n.unsigned_abs()) << 1 | u64::from(n < 0));
}
fn distance(cur: &mut Cursor) -> Result<i64> {
    let n = cur.next()?;
    let d = unpack(n >> 1).ok_or_else(|| bad("a price is out of range"))?;
    Ok(if n & 1 == 1 { -d } else { d })
}

struct Block {
    from: u32,
    count: u32,
    bytes: Vec<u8>,
}

/// Collects a stock's trades, in order.
#[derive(Default)]
pub struct TapeWriter {
    blocks: Vec<Block>,
    last: Option<Trade>,
}

impl TapeWriter {
    pub fn push(&mut self, t: Trade) -> Result<()> {
        if t.at >= DAY_MS || t.price <= 0 || t.size == 0 || self.last.is_some_and(|l| t.at < l.at) {
            return Err(bad(format!("a trade that can't be right: {t:?}")));
        }
        let full = self.blocks.last().is_none_or(|b| b.count as usize == PER_BLOCK);
        if full {
            self.blocks.push(Block { from: t.at, count: 0, bytes: Vec::new() });
        }
        let (at, price) = self.last.filter(|_| !full).map_or((t.at, 0), |l| (l.at, l.price));
        let Some(b) = self.blocks.last_mut() else { return Err(bad("no block")) };
        put(&mut b.bytes, u64::from(t.at - at));
        put_distance(&mut b.bytes, t.price - price);
        put(&mut b.bytes, u64::from(t.size) * 3 + t.side as u64);
        b.count += 1;
        self.last = Some(t);
        Ok(())
    }
}

/// The levels of `now` that differ from `was`, best first, a gone one with size 0. One that only fell
/// off the end of a full side is left out: the reader drops it too.
fn changes(was: &[Level], now: &[Level], closer: fn(i64, i64) -> bool) -> Vec<Level> {
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < was.len() || j < now.len() {
        match (was.get(i), now.get(j)) {
            (Some(a), Some(b)) if a.price == b.price => {
                if a != b {
                    out.push(*b);
                }
                (i, j) = (i + 1, j + 1);
            }
            (Some(a), b) if b.is_none_or(|b| closer(a.price, b.price)) => {
                if b.is_some() || now.len() < LEVELS {
                    out.push(Level { price: a.price, size: 0, orders: 0 });
                }
                i += 1;
            }
            (_, Some(b)) => {
                out.push(*b);
                j += 1;
            }
            (_, None) => break,
        }
    }
    out
}

/// Which of two prices is the better one on a side.
const HIGHER: fn(i64, i64) -> bool = |a, b| a > b;
const LOWER: fn(i64, i64) -> bool = |a, b| a < b;

fn put_side(out: &mut Vec<u8>, was: &[Level], list: &[Level]) {
    let mut from = was.first().map_or(0, |l| l.price);
    for (k, l) in list.iter().enumerate() {
        // The first can be on either side of the old best; the rest only go further out.
        let away = if k == 0 { pack((l.price - from).unsigned_abs()) << 1 | u64::from(l.price < from) } else { pack((l.price - from).unsigned_abs()) };
        put(out, away << 3 | u64::from(l.orders.min(7)));
        if l.orders >= 7 {
            put(out, u64::from(l.orders - 7));
        }
        if l.orders > 0 {
            put(out, l.size);
        }
        from = l.price;
    }
}

fn read_side(cur: &mut Cursor, side: &mut Vec<Level>, count: usize, closer: fn(i64, i64) -> bool) -> Result<()> {
    let wide = || bad("a price is out of range");
    let mut from = side.first().map_or(0, |l| l.price);
    for k in 0..count {
        let n = cur.next()?;
        let away = n >> 3;
        let up = if k == 0 { away & 1 == 0 } else { closer(0, 1) };
        let step = unpack(if k == 0 { away >> 1 } else { away }).ok_or_else(wide)?;
        let price = if up { from.checked_add(step) } else { from.checked_sub(step) }.filter(|p| *p > 0).ok_or_else(wide)?;
        let orders = match n & 7 {
            7 => u32::try_from(cur.next()?).ok().and_then(|m| m.checked_add(7)).ok_or_else(|| bad("too many orders"))?,
            m => m as u32,
        };
        let i = side.partition_point(|l| closer(l.price, price));
        let here = side.get(i).is_some_and(|l| l.price == price);
        if orders == 0 {
            if !here {
                return Err(bad("a price level goes that wasn't there"));
            }
            side.remove(i);
        } else {
            let level = Level { price, size: cur.next()?, orders };
            if here {
                side[i] = level;
            } else {
                side.insert(i, level);
            }
        }
        from = price;
    }
    side.truncate(LEVELS);
    Ok(())
}

/// Collects a stock's books, each with the end of its cell.
#[derive(Default)]
pub struct BookWriter {
    blocks: Vec<Block>,
    at: u32,
    was: Book,
}

impl BookWriter {
    /// Leaves out a book that is the same as the one before. Says whether it was kept.
    pub fn push(&mut self, at: u32, cell: u32, now: &Book) -> Result<bool> {
        let none = Book::default();
        if self.blocks.is_empty() && *now == none || !self.blocks.is_empty() && *now == self.was {
            return Ok(false);
        }
        let sorted = |s: &[Level], closer: fn(i64, i64) -> bool| {
            s.len() <= LEVELS && s.iter().all(|l| l.price > 0 && l.size > 0 && l.orders > 0) && s.windows(2).all(|w| closer(w[0].price, w[1].price))
        };
        let late = !self.blocks.is_empty() && at <= self.at;
        if at > DAY_MS || at % cell != 0 || late || !sorted(&now.bids, HIGHER) || !sorted(&now.asks, LOWER) {
            return Err(bad(format!("a book at {at} that can't be right")));
        }
        let full = self.blocks.last().is_none_or(|b| b.count as usize == PER_BLOCK);
        if full {
            self.blocks.push(Block { from: at, count: 0, bytes: Vec::new() });
        }
        let was = if full { &none } else { &self.was };
        let bids = changes(&was.bids, &now.bids, HIGHER);
        let asks = changes(&was.asks, &now.asks, LOWER);
        let Some(b) = self.blocks.last_mut() else { return Err(bad("no block")) };
        put(&mut b.bytes, u64::from(if full { 0 } else { (at - self.at) / cell - 1 }));
        put(&mut b.bytes, (bids.len() * (2 * LEVELS + 1) + asks.len()) as u64);
        put_side(&mut b.bytes, &was.bids, &bids);
        put_side(&mut b.bytes, &was.asks, &asks);
        b.count += 1;
        self.at = at;
        self.was.clone_from(now);
        Ok(true)
    }
}

/// A stock as the converter hands it over.
pub struct Source {
    pub symbol: String,
    pub tape: TapeWriter,
    pub book: BookWriter,
}

/// The bytes of a depth file, stocks by name. `cell` is how often a book could be saved, in ms.
pub fn write_depth(date: u32, open: i64, cell: u32, stocks: &[Source]) -> Result<Vec<u8>> {
    if !open_fits(date, open) || !cell_fits(cell) {
        return Err(bad(format!("{date} doesn't open at 04:00 New York, or an odd cell")));
    }
    if stocks.is_empty() || stocks.len() > MAX_STOCKS {
        return Err(bad("no stocks to write, or too many"));
    }
    let mut order: Vec<&Source> = stocks.iter().collect();
    order.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    if let Some(w) = order.windows(2).find(|w| w[0].symbol >= w[1].symbol) {
        return Err(bad(format!("{} is there twice", w[0].symbol)));
    }
    let big = || bad("the day is too big");
    let (mut rows, mut blob) = (Vec::new(), Vec::new());
    for s in order {
        if !symbol_fits(&s.symbol) {
            return Err(bad(format!("{} can't be written", s.symbol)));
        }
        let (tape, book) = (&s.tape.blocks, &s.book.blocks);
        let mut list = Vec::with_capacity((tape.len() + book.len()) * ENTRY);
        let mut place = 0u32;
        for b in tape.iter().chain(book) {
            let len = u32::try_from(b.bytes.len()).ok().filter(|n| *n <= MAX_BLOCK).ok_or_else(big)?;
            for n in [b.from, b.count, place, len, short(checksum(&b.bytes))] {
                list.extend(n.to_le_bytes());
            }
            place = place.checked_add(len).ok_or_else(big)?;
        }
        let mut name = [0u8; 12];
        name[..s.symbol.len()].copy_from_slice(s.symbol.as_bytes());
        rows.extend(name);
        rows.extend((tape.len() as u32).to_le_bytes());
        rows.extend((book.len() as u32).to_le_bytes());
        rows.extend(u32::try_from(blob.len()).map_err(|_| big())?.to_le_bytes());
        rows.extend((list.len() as u32 + place).to_le_bytes());
        rows.extend([0u8; 4]);
        rows.extend(checksum(&list).to_le_bytes());
        blob.extend(list);
        for b in tape.iter().chain(book) {
            blob.extend(&b.bytes);
        }
    }
    let mut out = MAGIC.to_vec();
    out.extend(date.to_le_bytes());
    out.extend((stocks.len() as u32).to_le_bytes());
    out.extend(open.to_le_bytes());
    out.extend(cell.to_le_bytes());
    out.extend(head_sum(&out, &rows).to_le_bytes());
    out.extend(rows);
    out.extend(blob);
    Ok(out)
}

fn cell_fits(cell: u32) -> bool {
    (1..=1000).contains(&cell) && 1000 % cell == 0
}
fn short(sum: u64) -> u32 {
    (sum ^ sum >> 32) as u32
}
fn head_sum(head: &[u8], rows: &[u8]) -> u32 {
    short(checksum(&[head, rows].concat()))
}

struct Row {
    symbol: String,
    tape: u32,
    book: u32,
    place: u32,
    len: u32,
    sum: u64,
}

/// One day's books and tapes. Holds no open file.
pub struct Depth {
    pub date: u32,
    /// 04:00 New York in UTC seconds.
    pub open: i64,
    /// How often a book could be saved, in ms.
    pub cell: u32,
    rows: Vec<Row>,
    path: PathBuf,
}

impl Depth {
    pub fn open(path: &Path) -> Result<Depth> {
        let mut f = File::open(path)?;
        let size = f.metadata()?.len();
        let mut head = [0u8; HEAD];
        f.read_exact(&mut head)?;
        if &head[..8] != MAGIC {
            return Err(bad("not a depth file"));
        }
        let (date, count) = (u32_at(&head, 8), u32_at(&head, 12) as usize);
        let (open, cell) = (u64_at(&head, 16) as i64, u32_at(&head, 24));
        if !open_fits(date, open) || count == 0 || count > MAX_STOCKS || !cell_fits(cell) {
            return Err(bad("an odd date, opening time, cell or number of stocks"));
        }
        let mut list = vec![0; count * ROW];
        f.read_exact(&mut list)?;
        if head_sum(&head[..SUM], &list) != u32_at(&head, SUM) {
            return Err(bad("its list of stocks is damaged"));
        }
        let blob = size - (HEAD + list.len()) as u64;
        let mut rows: Vec<Row> = Vec::with_capacity(count);
        for r in list.chunks_exact(ROW) {
            let end = r[..12].iter().position(|c| *c == 0).unwrap_or(12);
            let row = Row {
                symbol: String::from_utf8_lossy(&r[..end]).into_owned(),
                tape: u32_at(r, 12),
                book: u32_at(r, 16),
                place: u32_at(r, 20),
                len: u32_at(r, 24),
                sum: u64_at(r, 32),
            };
            let fits = symbol_fits(&row.symbol)
                && (u64::from(row.tape) + u64::from(row.book)) * ENTRY as u64 <= u64::from(row.len)
                && u64::from(row.place) + u64::from(row.len) <= blob
                && rows.last().is_none_or(|p| p.symbol < row.symbol);
            if !fits {
                return Err(bad(format!("{:?} doesn't fit the file", row.symbol)));
            }
            rows.push(row);
        }
        Ok(Depth { date, open, cell, rows, path: path.to_path_buf() })
    }

    pub fn symbols(&self) -> impl Iterator<Item = &str> {
        self.rows.iter().map(|r| r.symbol.as_str())
    }

    /// A stock's book and tape, or None when the file hasn't got it.
    pub fn stock(&self, symbol: &str) -> Result<Option<Reader>> {
        let Ok(i) = self.rows.binary_search_by(|r| r.symbol.as_str().cmp(symbol)) else {
            return Ok(None);
        };
        let r = &self.rows[i];
        let mut file = File::open(&self.path)?;
        let start = (HEAD + self.rows.len() * ROW) as u64 + u64::from(r.place);
        let mut list = vec![0; (r.tape + r.book) as usize * ENTRY];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut list)?;
        if checksum(&list) != r.sum {
            return Err(bad(format!("{symbol} on {} is damaged", date_text(self.date))));
        }
        let room = r.len - list.len() as u32;
        let all: Vec<Entry> = list
            .chunks_exact(ENTRY)
            .map(|e| Entry { from: u32_at(e, 0), count: u32_at(e, 4), place: u32_at(e, 8), len: u32_at(e, 12), sum: u32_at(e, 16) })
            .collect();
        if all.iter().any(|e| e.len > MAX_BLOCK || u64::from(e.place) + u64::from(e.len) > u64::from(room) || e.count as usize > PER_BLOCK) {
            return Err(bad(format!("{symbol} has a block that doesn't fit")));
        }
        let (tape, book) = all.split_at(r.tape as usize);
        Ok(Some(Reader { file, start: start + list.len() as u64, cell: self.cell, tape: tape.to_vec(), book: book.to_vec() }))
    }
}

#[derive(Clone, Copy)]
struct Entry {
    from: u32,
    count: u32,
    place: u32,
    len: u32,
    sum: u32,
}

/// Reads one stock's book and tape, a block at a time.
pub struct Reader {
    file: File,
    start: u64,
    cell: u32,
    tape: Vec<Entry>,
    book: Vec<Entry>,
}

impl Reader {
    fn block(&mut self, e: Entry) -> Result<Vec<u8>> {
        let mut buf = vec![0; e.len as usize];
        self.file.seek(SeekFrom::Start(self.start + u64::from(e.place)))?;
        self.file.read_exact(&mut buf)?;
        if short(checksum(&buf)) != e.sum {
            return Err(bad("a block is damaged"));
        }
        Ok(buf)
    }

    /// The books of one block with their times, until `each` says stop.
    fn walk(&mut self, e: Entry, mut each: impl FnMut(u32, &Book) -> bool) -> Result<()> {
        let buf = self.block(e)?;
        let (mut cur, mut book, mut at) = (Cursor(&buf), Book::default(), e.from);
        for k in 0..e.count {
            let gap = cur.next()?;
            if k > 0 {
                at = gap.checked_add(1).and_then(|n| n.checked_mul(u64::from(self.cell))).and_then(|n| n.checked_add(u64::from(at))).filter(|n| *n <= u64::from(DAY_MS)).ok_or_else(|| bad("a book is past the day's end"))? as u32;
            }
            let n = cur.next()? as usize;
            let (bids, asks) = (n / (2 * LEVELS + 1), n % (2 * LEVELS + 1));
            if bids > 2 * LEVELS {
                return Err(bad("too many changes"));
            }
            read_side(&mut cur, &mut book.bids, bids, HIGHER)?;
            read_side(&mut cur, &mut book.asks, asks, LOWER)?;
            if !each(at, &book) {
                return Ok(());
            }
        }
        if cur.0.is_empty() {
            Ok(())
        } else {
            Err(bad("a block has bytes left over"))
        }
    }

    /// The book as it stood at `t`: everything before that moment, nothing from it on. With the time it
    /// was saved for. None before the first one.
    pub fn book(&mut self, t: u32) -> Result<Option<(u32, Book)>> {
        let i = self.book.partition_point(|e| e.from <= t);
        let Some(e) = i.checked_sub(1).map(|i| self.book[i]) else { return Ok(None) };
        let mut found = None;
        self.walk(e, |at, b| {
            let on = at <= t;
            if on {
                found = Some((at, b.clone()));
            }
            on
        })?;
        Ok(found)
    }

    /// Every saved book, in order.
    pub fn books(&mut self, mut each: impl FnMut(u32, &Book)) -> Result<()> {
        for i in 0..self.book.len() {
            self.walk(self.book[i], |at, b| {
                each(at, b);
                true
            })?;
        }
        Ok(())
    }

    fn trades_in(&mut self, e: Entry) -> Result<Vec<Trade>> {
        let buf = self.block(e)?;
        let (mut cur, mut at, mut price) = (Cursor(&buf), u64::from(e.from), 0i64);
        let mut out = Vec::with_capacity(e.count as usize);
        for _ in 0..e.count {
            at = at.checked_add(cur.next()?).filter(|t| *t < u64::from(DAY_MS)).ok_or_else(|| bad("a trade is past the day's end"))?;
            price = price.checked_add(distance(&mut cur)?).filter(|p| *p > 0).ok_or_else(|| bad("a price is out of range"))?;
            let n = cur.next()?;
            let size = u32::try_from(n / 3).map_err(|_| bad("a trade is too big"))?;
            let side = [Side::None, Side::Buy, Side::Sell][(n % 3) as usize];
            out.push(Trade { at: at as u32, price, size, side });
        }
        if cur.0.is_empty() {
            Ok(out)
        } else {
            Err(bad("a block has bytes left over"))
        }
    }

    /// The last `most` trades from `from` on and before `to`, in order.
    pub fn trades(&mut self, from: u32, to: u32, most: usize) -> Result<Vec<Trade>> {
        let mut parts: Vec<Vec<Trade>> = Vec::new();
        let (mut left, mut i) = (most, self.tape.partition_point(|e| e.from < to));
        while i > 0 && left > 0 {
            i -= 1;
            let mut list = self.trades_in(self.tape[i])?;
            let first = list.first().map_or(0, |t| t.at);
            list.truncate(list.partition_point(|t| t.at < to));
            list.drain(..list.partition_point(|t| t.at < from));
            list.drain(..list.len().saturating_sub(left));
            left -= list.len();
            parts.push(list);
            if first < from {
                break;
            }
        }
        Ok(parts.into_iter().rev().flatten().collect())
    }
}
