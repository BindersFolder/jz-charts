//! Makes the order book and tape files (`2024-07-03.jzd`) from the same orders the bars come from.
//!
//! The book is built the way Databento says (`dbn::enums::Action`): an add puts an order in, a cancel
//! takes its size off, a modify replaces it, a clear empties the book. A trade and a fill change
//! nothing: the cancel that follows does. The records of one event count only once its last one is
//! there (the LAST flag), so a book is never saved halfway through one.

use crate::{movers, opening, time_date, Mover, Res};
use dbn::decode::{dbn::Decoder, DbnMetadata, DecodeRecord};
use dbn::MboMsg;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use stockdays::depth::{write_depth, Book, BookWriter, Depth, Level, Side, Source, TapeWriter, Trade, KIND, LEVELS};
use stockdays::{Day, Second, DAY_SECONDS};

/// A book is saved at most this often, in ms, and only when it changed.
const CELL: u32 = 250;
const DAY_MS: i64 = DAY_SECONDS as i64 * 1000;

/// What a record does to the book. Prices are in 1/10,000 dollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Add,
    Modify,
    Cancel,
    Clear,
}

#[derive(Debug, Clone, Copy)]
pub struct Order {
    pub act: Act,
    pub id: u64,
    pub bid: bool,
    pub price: i64,
    pub size: u32,
}

/// Every resting order of a stock, and what they add up to at each price.
#[derive(Default)]
pub struct Orders {
    resting: HashMap<u64, (bool, i64, u32)>,
    bids: BTreeMap<i64, (u64, u32)>,
    asks: BTreeMap<i64, (u64, u32)>,
    /// Orders cancelled or changed that were never added: the record has a hole.
    pub unknown: u64,
}

impl Orders {
    fn side(&mut self, bid: bool) -> &mut BTreeMap<i64, (u64, u32)> {
        if bid {
            &mut self.bids
        } else {
            &mut self.asks
        }
    }
    fn put(&mut self, o: Order) {
        // An id that is still there would leave its size behind.
        self.take(o.id, u32::MAX);
        if o.size > 0 {
            self.resting.insert(o.id, (o.bid, o.price, o.size));
            let at = self.side(o.bid).entry(o.price).or_default();
            *at = (at.0 + u64::from(o.size), at.1 + 1);
        }
    }
    /// Takes `size` off an order, all of it when it has no more. False when there is no such order.
    fn take(&mut self, id: u64, size: u32) -> bool {
        let Some(&(bid, price, had)) = self.resting.get(&id) else { return false };
        let gone = size >= had;
        if gone {
            self.resting.remove(&id);
        } else {
            self.resting.insert(id, (bid, price, had - size));
        }
        let side = self.side(bid);
        if let Some(at) = side.get_mut(&price) {
            *at = (at.0 - u64::from(size.min(had)), at.1 - u32::from(gone));
            if at.1 == 0 {
                side.remove(&price);
            }
        }
        true
    }
    pub fn apply(&mut self, o: Order) {
        match o.act {
            Act::Add => self.put(o),
            Act::Modify => {
                self.unknown += u64::from(!self.resting.contains_key(&o.id));
                self.put(o);
            }
            Act::Cancel => self.unknown += u64::from(!self.take(o.id, o.size)),
            Act::Clear => {
                self.resting.clear();
                self.bids.clear();
                self.asks.clear();
            }
        }
    }
    /// The best levels of each side.
    pub fn top(&self) -> Book {
        let level = |(p, (size, orders)): (&i64, &(u64, u32))| Level { price: *p, size: *size, orders: *orders };
        Book { bids: self.bids.iter().rev().take(LEVELS).map(level).collect(), asks: self.asks.iter().take(LEVELS).map(level).collect() }
    }
}

/// One stock's day on its way into the file.
#[derive(Default)]
pub struct Stock {
    pub orders: Orders,
    /// What the event that is still coming in does to the book.
    event: Vec<Order>,
    snapshot: bool,
    seen: bool,
    /// The time of the last whole event, in ms after 04:00 New York.
    at: i64,
    dirty: bool,
    tape: TapeWriter,
    book: BookWriter,
    traded: Vec<Trade>,
    sum: u64,
    books: u64,
    /// The seconds in which the best bid was at or above the best ask. Only a halt lets that stand.
    crossed: Vec<u32>,
    /// Times Databento's own list of the resting orders wasn't the book built here.
    differs: u64,
    compared: u64,
}

/// A running checksum of the books, to compare what is read back with.
fn mix(sum: u64, at: u32, b: &Book) -> u64 {
    let levels = b.bids.iter().chain(&b.asks).flat_map(|l| [l.price as u64, l.size, u64::from(l.orders)]);
    [u64::from(at), b.bids.len() as u64].into_iter().chain(levels).fold(sum, |h, n| (h ^ n).wrapping_mul(0x0100_0000_01b3).rotate_left(23))
}

impl Stock {
    /// Saves the book as it stood at the end of the last event's cell, once the next event is in a later one.
    fn save(&mut self, next: i64) -> Res<()> {
        let cell = |t: i64| if t < 0 { 0 } else { (t / i64::from(CELL) + 1) * i64::from(CELL) };
        let end = cell(self.at);
        if !self.dirty || next < end {
            return Ok(());
        }
        self.dirty = false;
        let now = self.orders.top();
        if self.book.push(end as u32, CELL, &now)? {
            self.books += 1;
            self.sum = mix(self.sum, end as u32, &now);
            if let (Some(b), Some(a)) = (now.bids.first(), now.asks.first()) {
                if b.price >= a.price {
                    self.crossed.push((self.at / 1000) as u32);
                }
            }
        }
        Ok(())
    }

    /// A record at `at` ms after 04:00, and what it does to the book if anything. `last` ends its event.
    pub fn order(&mut self, at: i64, o: Option<Order>, last: bool, snapshot: bool) -> Res<()> {
        self.event.extend(o);
        self.snapshot |= snapshot;
        if !last {
            return Ok(());
        }
        // Time never goes back.
        let at = if self.seen { at.max(self.at) } else { at };
        if self.event.is_empty() {
            return Ok(());
        }
        self.save(at)?;
        let before = (self.snapshot && self.seen).then(|| self.orders.top());
        for o in std::mem::take(&mut self.event) {
            self.orders.apply(o);
        }
        if at < 0 {
            // The night's own orders came before the file begins at 03:00. One that is still there at
            // 04:00 is counted when it goes.
            self.orders.unknown = 0;
        }
        if let Some(b) = before {
            self.compared += 1;
            self.differs += u64::from(b != self.orders.top());
        }
        // From 20:00 on nothing is saved. In summer that is when Databento's list comes.
        (self.at, self.dirty, self.seen, self.snapshot) = (at, at < DAY_MS, true, false);
        Ok(())
    }

    fn trade(&mut self, t: Trade) -> Res<()> {
        self.tape.push(t)?;
        self.traded.push(t);
        Ok(())
    }
}

/// A stock's halts on a day, from the list `stockdays-make halts` made: first and last second.
fn halts(text: &str, day: u32, symbol: &str) -> Vec<(u32, u32)> {
    let after = |text: &str, key: String| text.split_once(&key).map(|(_, rest)| rest.to_string());
    let of_day = text.lines().find_map(|l| after(l, format!("\"{day}\":{{")));
    let list = of_day.and_then(|d| after(&d, format!("\"{symbol}\":[["))).unwrap_or_default();
    let list = list.split("]]").next().unwrap_or_default();
    list.split("],[")
        .filter_map(|h| {
            let mut n = h.split(',').map(|n| n.parse::<u32>());
            Some((n.next()?.ok()?, n.next()?.unwrap_or(DAY_SECONDS)))
        })
        .collect()
}

/// The 1-second bars of a tape, made the way `make` in main.rs makes them.
fn seconds(tape: &[Trade]) -> Vec<Second> {
    let mut out: Vec<Second> = Vec::new();
    for t in tape {
        let (at, p, size) = (t.at / 1000, t.price, u64::from(t.size));
        match out.last_mut() {
            Some(b) if b.at == at => {
                b.high = b.high.max(p);
                b.low = b.low.min(p);
                b.close = p;
                b.volume += size;
            }
            _ => out.push(Second { at, open: p, high: p, low: p, close: p, volume: size }),
        }
    }
    out
}

fn of_day(file: &Path, bars: &Path, stops: &str, out: &Path, day: &str, list: &[Mover]) -> Res<String> {
    let (number, open) = opening(day)?;
    let mut dec = Decoder::from_zstd_file(file)?;
    let names = dec.metadata().symbol_map_for_date(time_date(number)?)?;
    let ids: HashMap<_, usize> = names.inner().iter().filter_map(|(id, name)| list.iter().position(|m| m.symbol == *name).map(|i| (*id, i))).collect();
    let mut stocks: Vec<Stock> = list.iter().map(|_| Stock::default()).collect();
    let mut gaps = 0u64;
    while let Some(r) = dec.decode_record::<MboMsg>()? {
        let Some(&i) = ids.get(&r.hd.instrument_id.into()) else {
            return Err(format!("an order of a stock that isn't on the list ({})", r.hd.instrument_id).into());
        };
        let s = &mut stocks[i];
        // Databento lists the resting orders anew at UTC midnight, with the times they once came in.
        let listed = r.flags.is_snapshot();
        let at = (if listed { r.ts_recv } else { r.hd.ts_event } as i64 - open * 1_000_000_000).div_euclid(1_000_000);
        gaps += u64::from(r.flags.is_maybe_bad_book());
        if r.flags.is_tob() || r.flags.is_mbp() {
            return Err("this isn't a file of single orders".into());
        }
        let act = match r.action as u8 {
            b'A' => Some(Act::Add),
            b'M' => Some(Act::Modify),
            b'C' => Some(Act::Cancel),
            b'R' => Some(Act::Clear),
            b'T' | b'F' | b'N' => None,
            a => return Err(format!("an action that isn't known: {}", char::from(a)).into()),
        };
        let priced = r.price > 0 && r.price != i64::MAX && r.price % 100_000 == 0 && r.size > 0;
        if !priced && matches!(r.action as u8, b'A' | b'M' | b'T') {
            return Err(format!("{} has an order or trade of {} at {}", list[i].symbol, r.size, r.price).into());
        }
        let price = r.price / 100_000;
        if r.action as u8 == b'T' && (0..DAY_MS).contains(&at) {
            // Late trades join the second of the one before, as in the bars.
            let at = s.traded.last().map_or(at as u32, |l| l.at.max(at as u32));
            let side = match r.side as u8 {
                b'B' => Side::Buy,
                b'A' => Side::Sell,
                _ => Side::None,
            };
            s.trade(Trade { at, price, size: r.size, side })?;
        }
        let bid = r.side as u8 == b'B';
        if matches!(act, Some(Act::Add | Act::Modify)) && !bid && r.side as u8 != b'A' {
            return Err(format!("{} has an order without a side", list[i].symbol).into());
        }
        let order = act.map(|act| Order { act, id: r.order_id, bid, price, size: r.size });
        s.order(at, order, r.flags.is_last(), listed)?;
    }
    let mut left = 0;
    for s in &mut stocks {
        s.save(DAY_MS)?;
        left += s.event.len();
    }

    let bars = Day::open(bars)?;
    let (mut sources, mut kept, mut trades, mut books) = (Vec::new(), Vec::new(), 0, 0);
    let (mut unknown, mut crossed, mut compared, mut differs) = (0, Vec::new(), 0, 0);
    for (mover, s) in list.iter().zip(stocks) {
        unknown += s.orders.unknown;
        compared += s.compared;
        differs += s.differs;
        // Until its first trade a stock may have been halted since the day before, which the list misses.
        let mut stops = halts(stops, number, &mover.symbol);
        stops.push((0, s.traded.first().map_or(DAY_SECONDS, |t| t.at / 1000)));
        let odd: Vec<&u32> = s.crossed.iter().filter(|t| !stops.iter().any(|(a, b)| (*a..=*b).contains(*t))).collect();
        if let Some(first) = odd.first() {
            crossed.push(format!("{} {}x from second {first}", mover.symbol, odd.len()));
        }
        let row = bars.stock(&mover.symbol);
        if row.map(|r| bars.read(r)).transpose()?.unwrap_or_default() != seconds(&s.traded) {
            return Err(format!("the trades of {} don't add up to its bars", mover.symbol).into());
        }
        // The app shows a stock only when it has bars.
        if row.is_none() {
            continue;
        }
        trades += s.traded.len();
        books += s.books;
        kept.push((mover.symbol.clone(), s.traded, s.books, s.sum));
        sources.push(Source { symbol: mover.symbol.clone(), tape: s.tape, book: s.book });
    }
    if bars.stocks.len() != kept.len() {
        return Err("the bars have a stock that isn't on the list".into());
    }
    let bytes = write_depth(number, open, CELL, &sources)?;
    let part = out.join(format!(".{day}.part"));
    fs::write(&part, &bytes)?;
    let back = Depth::open(&part)?;
    for (symbol, traded, count, sum) in kept {
        let mut r = back.stock(&symbol)?.ok_or("a stock went missing")?;
        let (mut n, mut h) = (0, 0);
        r.books(|at, b| (n, h) = (n + 1, mix(h, at, b)))?;
        if (n, h) != (count, sum) || r.trades(0, u32::MAX, usize::MAX)? != traded {
            return Err(format!("{symbol} reads back differently").into());
        }
    }
    fs::rename(&part, out.join(format!("{day}.{KIND}")))?;
    let mut line = format!("{day}  {trades} trades, {books} books, {:.2} MB", bytes.len() as f64 / 1e6);
    if compared > 0 {
        line += &format!("; {compared} compared with Databento's own list, {differs} differ");
    }
    for (n, what) in [(unknown, "orders never added"), (left as u64, "records of an unfinished event"), (gaps, "records after a gap")] {
        if n > 0 {
            line += &format!("; {n} {what}");
        }
    }
    if !crossed.is_empty() {
        line += &format!("; CROSSED outside a halt: {}", crossed.join(" | "));
    }
    Ok(line)
}

/// `stockdays-make depth <folder with movers.csv, mbo/ and stockdays/> <output folder> [day...]`
///
/// One day after the other: a day takes seconds, and this Mac has other work.
pub fn make(from: &Path, out: &Path, only: &[String]) -> Res<bool> {
    let list = movers(&from.join("movers.csv"))?;
    let stops = fs::read_to_string(from.join("halts.json")).unwrap_or_default();
    fs::create_dir_all(out)?;
    let mut days: Vec<&String> = list.keys().filter(|d| only.is_empty() || only.contains(d)).collect();
    days.sort();
    let (mut made, mut kept, mut absent, mut failed, mut size) = (0, 0, 0, 0, 0);
    for day in days {
        let (file, bars) = (from.join("mbo").join(format!("{day}.mbo.dbn.zst")), from.join("stockdays").join(format!("{day}.jzs")));
        let done = out.join(format!("{day}.{KIND}"));
        if done.exists() {
            kept += 1;
            continue;
        }
        if !file.exists() || !bars.exists() {
            absent += 1;
            continue;
        }
        match of_day(&file, &bars, &stops, out, day, &list[day]) {
            Ok(line) => {
                made += 1;
                size += fs::metadata(&done)?.len();
                println!("{line}");
            }
            Err(e) => {
                failed += 1;
                println!("{day}  FAILED: {e}");
            }
        }
    }
    println!("DONE: {made} days made, {:.2} GB; {kept} were there, {absent} have no orders or bars, {failed} failed", size as f64 / 1e9);
    Ok(failed == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(act: Act, id: u64, bid: bool, price: i64, size: u32) -> Option<Order> {
        Some(Order { act, id, bid, price, size })
    }
    fn levels(l: &[Level]) -> Vec<(i64, u64, u32)> {
        l.iter().map(|l| (l.price, l.size, l.orders)).collect()
    }
    /// The books of a stock as the file gives them back.
    fn saved(s: Stock, name: &str) -> Vec<(u32, Book)> {
        let path = std::env::temp_dir().join(format!("stockdays-make-{name}-{}.jzd", std::process::id()));
        let source = Source { symbol: "MADE".into(), tape: s.tape, book: s.book };
        // 2024-07-03, 04:00 New York
        fs::write(&path, write_depth(20_240_703, 1_719_993_600, CELL, &[source]).unwrap()).unwrap();
        let mut out = Vec::new();
        Depth::open(&path).unwrap().stock("MADE").unwrap().unwrap().books(|at, b| out.push((at, b.clone()))).unwrap();
        fs::remove_file(&path).unwrap();
        out
    }

    #[test]
    fn orders_add_up_to_levels() {
        let mut o = Orders::default();
        let mut go = |x: Option<Order>| {
            o.apply(x.unwrap());
            let t = o.top();
            (levels(&t.bids), levels(&t.asks), o.unknown)
        };
        go(order(Act::Add, 1, true, 50_000, 100));
        go(order(Act::Add, 2, true, 50_000, 300));
        go(order(Act::Add, 3, true, 50_100, 50));
        assert_eq!(go(order(Act::Add, 4, false, 50_300, 70)), (vec![(50_100, 50, 1), (50_000, 400, 2)], vec![(50_300, 70, 1)], 0));
        // Part of an order is cancelled, then the rest of it.
        assert_eq!(go(order(Act::Cancel, 2, true, 50_000, 100)).0, [(50_100, 50, 1), (50_000, 300, 2)]);
        assert_eq!(go(order(Act::Cancel, 2, true, 50_000, 200)).0, [(50_100, 50, 1), (50_000, 100, 1)]);
        // A changed order leaves its old price.
        assert_eq!(go(order(Act::Modify, 3, true, 49_900, 60)).0, [(50_000, 100, 1), (49_900, 60, 1)]);
        // Neither of these was ever added. The changed one counts from now on.
        assert_eq!(go(order(Act::Cancel, 9, true, 50_000, 100)), (vec![(50_000, 100, 1), (49_900, 60, 1)], vec![(50_300, 70, 1)], 1));
        assert_eq!(go(order(Act::Modify, 8, false, 50_200, 10)), (vec![(50_000, 100, 1), (49_900, 60, 1)], vec![(50_200, 10, 1), (50_300, 70, 1)], 2));
        assert_eq!(go(order(Act::Clear, 0, false, 0, 0)), (vec![], vec![], 2));
    }

    #[test]
    fn a_book_carries_the_end_of_its_cell_and_no_half_event() {
        let mut s = Stock::default();
        // Before 04:00 counts for the first book.
        s.order(-500, order(Act::Add, 1, true, 50_000, 100), true, false).unwrap();
        // Two changes in one cell: only the last state is saved, for the cell's end.
        s.order(1000, order(Act::Add, 2, true, 50_100, 100), true, false).unwrap();
        s.order(1249, order(Act::Cancel, 2, true, 50_100, 40), true, false).unwrap();
        // An order moved to another price: gone at 1499, back at 1500. Never saved without it.
        s.order(1499, order(Act::Cancel, 1, true, 50_000, 100), false, false).unwrap();
        s.order(1500, order(Act::Add, 3, true, 50_200, 100), true, false).unwrap();
        // A trade says nothing about the book, but ends an event.
        s.order(3000, None, true, false).unwrap();
        s.save(DAY_MS).unwrap();
        let books: Vec<_> = saved(s, "cells").into_iter().map(|(at, b)| (at, levels(&b.bids))).collect();
        assert_eq!(books, [(0, vec![(50_000, 100, 1)]), (1250, vec![(50_100, 60, 1), (50_000, 100, 1)]), (1750, vec![(50_200, 100, 1), (50_100, 60, 1)])]);
    }

    #[test]
    fn orders_older_than_the_file_count_as_missing_only_from_four_on() {
        let mut s = Stock::default();
        s.order(-300_000, order(Act::Cancel, 1, true, 50_000, 100), true, false).unwrap();
        s.order(-1, order(Act::Cancel, 2, false, 50_500, 100), true, false).unwrap();
        assert_eq!(s.orders.unknown, 0);
        s.order(0, order(Act::Cancel, 3, true, 50_000, 100), true, false).unwrap();
        s.order(9000, order(Act::Cancel, 4, true, 50_000, 100), true, false).unwrap();
        assert_eq!(s.orders.unknown, 2);
    }

    #[test]
    fn databentos_own_list_is_compared_and_time_never_goes_back() {
        let mut s = Stock::default();
        s.order(1000, order(Act::Add, 1, true, 50_000, 100), true, false).unwrap();
        s.order(900, order(Act::Add, 2, false, 50_500, 100), true, false).unwrap();
        s.order(5000, order(Act::Clear, 0, false, 0, 0), false, true).unwrap();
        s.order(5000, order(Act::Add, 1, true, 50_000, 100), false, true).unwrap();
        s.order(5000, order(Act::Add, 2, false, 50_500, 100), true, true).unwrap();
        assert_eq!((s.compared, s.differs), (1, 0));
        s.order(6000, order(Act::Clear, 0, false, 0, 0), true, true).unwrap();
        assert_eq!((s.compared, s.differs), (2, 1));
        // Nothing past 20:00 is kept, but a list that comes then is still compared.
        s.order(DAY_MS, order(Act::Add, 7, true, 40_000, 100), true, false).unwrap();
        s.order(DAY_MS, order(Act::Clear, 0, false, 0, 0), false, true).unwrap();
        s.order(DAY_MS, order(Act::Add, 7, true, 40_000, 100), true, true).unwrap();
        s.save(DAY_MS).unwrap();
        assert_eq!((s.compared, s.differs), (3, 1));
        let times: Vec<_> = saved(s, "list").iter().map(|(at, b)| (*at, b.bids.len(), b.asks.len())).collect();
        assert_eq!(times, [(1250, 1, 1), (6250, 0, 0)]);
    }

    #[test]
    fn a_day_with_halts_is_found_in_the_list() {
        let text = "{\"20240703\":{\"ABC\":[[5,10,50]],\"MADE\":[[100,400,50],[900,null,30]]},\n\"20240705\":{\"MADE\":[[7,8,0]]}}\n";
        assert_eq!(halts(text, 20_240_703, "MADE"), [(100, 400), (900, DAY_SECONDS)]);
        assert_eq!(halts(text, 20_240_705, "MADE"), [(7, 8)]);
        assert_eq!((halts(text, 20_240_705, "ABC"), halts("", 20_240_705, "ABC")), (vec![], vec![]));
    }

    #[test]
    fn a_tape_makes_the_same_seconds_as_the_bars() {
        let t = |at, price, size| Trade { at, price, size, side: Side::None };
        let bar = |at, open, high, low, close, volume| Second { at, open, high, low, close, volume };
        assert_eq!(seconds(&[t(1000, 500, 10), t(1999, 700, 5), t(2000, 600, 1)]), [bar(1, 500, 700, 500, 700, 15), bar(2, 600, 600, 600, 600, 1)]);
    }
}
