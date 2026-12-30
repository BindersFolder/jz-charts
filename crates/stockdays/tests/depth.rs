//! The depth files: what goes in comes out, a moment shows nothing from after it, and a damaged or
//! odd file is refused. All orders and trades here are made up.

use std::path::PathBuf;
use stockdays::depth::{write_depth, Book, BookWriter, Depth, Level, Side, Source, TapeWriter, Trade, LEVELS};

const OPEN: i64 = 1_719_993_600; // 2024-07-03, 04:00 New York
const DATE: u32 = 20_240_703;

struct Temp(PathBuf);
impl Temp {
    fn with(name: &str, bytes: &[u8]) -> Temp {
        let path = std::env::temp_dir().join(format!("stockdays-depth-{name}-{}.jzd", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        Temp(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Numbers that look random and are the same every time.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

fn side(prices: &mut Vec<i64>, dice: &mut Dice) -> Vec<Level> {
    prices.dedup();
    prices.truncate(LEVELS);
    prices.iter().map(|p| Level { price: *p, size: 1 + dice.roll(9) * 100 + dice.roll(2) * 3_000_000_000, orders: 1 + dice.roll(12) as u32 }).collect()
}

/// A day of made-up books, some thin, some odd, with prices in cents and in fractions of one.
fn books(dice: &mut Dice, count: usize) -> Vec<(u32, Book)> {
    let (mut at, mut mid, mut out) = (0, 40_000i64, Vec::new());
    for _ in 0..count {
        at += 250 * (1 + dice.roll(9) as u32);
        mid += (dice.roll(5) as i64 - 2) * 100;
        let tick = if dice.roll(4) == 0 { 1 } else { 100 };
        let mut walk = |dir: i64| {
            let mut p = mid;
            (0..dice.roll(14)).map(|_| {
                p += dir * tick * (1 + dice.roll(3) as i64);
                p
            }).collect::<Vec<_>>()
        };
        let (mut b, mut a) = (walk(-1), walk(1));
        out.push((at, Book { bids: side(&mut b, dice), asks: side(&mut a, dice) }));
    }
    out
}

fn trades(dice: &mut Dice, count: usize) -> Vec<Trade> {
    let mut at = 0;
    (0..count)
        .map(|_| {
            at += (dice.roll(3) * dice.roll(4000)) as u32;
            let side = [Side::None, Side::Buy, Side::Sell][dice.roll(3) as usize];
            Trade { at, price: 40_000 + dice.roll(900) as i64 * if dice.roll(5) == 0 { 1 } else { 100 }, size: 1 + dice.roll(100_000) as u32, side }
        })
        .collect()
}

fn source(symbol: &str, tape: &[Trade], books: &[(u32, Book)]) -> Source {
    let mut s = Source { symbol: symbol.into(), tape: TapeWriter::default(), book: BookWriter::default() };
    for t in tape {
        s.tape.push(*t).unwrap();
    }
    for (at, b) in books {
        s.book.push(*at, 250, b).unwrap();
    }
    s
}

#[test]
fn a_day_reads_back_as_it_was() {
    let mut dice = Dice(7);
    let (b, t) = (books(&mut dice, 3000), trades(&mut dice, 2000));
    let list = [source("MADE", &t, &b), source("BRK.B", &t[..1], &[]), source("ODD", &[], &b[..1])];
    let file = Temp::with("back", &write_depth(DATE, OPEN, 250, &list).unwrap());
    let day = Depth::open(&file.0).unwrap();
    assert_eq!((day.date, day.open, day.cell), (DATE, OPEN, 250));
    assert_eq!(day.symbols().collect::<Vec<_>>(), ["BRK.B", "MADE", "ODD"]);
    assert!(day.stock("GONE").unwrap().is_none());

    let mut r = day.stock("MADE").unwrap().unwrap();
    let mut got = Vec::new();
    r.books(|at, b| got.push((at, b.clone()))).unwrap();
    // Books that didn't change aren't there twice.
    let mut want: Vec<(u32, Book)> = Vec::new();
    for x in &b {
        if want.last().map_or(x.1 != Book::default(), |l| l.1 != x.1) {
            want.push(x.clone());
        }
    }
    assert!(got == want, "{} books, not {}", got.len(), want.len());
    assert_eq!(r.trades(0, u32::MAX, usize::MAX).unwrap(), t);

    // Any moment: the last book saved by then, and only trades from before it.
    for _ in 0..500 {
        let at = dice.roll(u64::from(want.last().unwrap().0) + 5000) as u32;
        assert_eq!(r.book(at).unwrap(), want.iter().rev().find(|x| x.0 <= at).cloned());
        let from = at.saturating_sub(dice.roll(400_000) as u32);
        let most = dice.roll(700) as usize;
        let all: Vec<Trade> = t.iter().filter(|t| (from..at).contains(&t.at)).copied().collect();
        assert_eq!(r.trades(from, at, most).unwrap(), all[all.len().saturating_sub(most)..]);
    }
    let mut one = day.stock("BRK.B").unwrap().unwrap();
    assert_eq!((one.book(57_600_000).unwrap(), one.trades(0, u32::MAX, 9).unwrap()), (None, t[..1].to_vec()));
}

#[test]
fn the_moment_itself_is_not_in_it_yet() {
    let level = |price| vec![Level { price, size: 100, orders: 1 }];
    let b = [(1000, Book { bids: level(50_000), asks: vec![] }), (2000, Book { bids: level(50_100), asks: vec![] })];
    let t = [Trade { at: 1999, price: 50_000, size: 1, side: Side::Buy }, Trade { at: 2000, price: 50_100, size: 2, side: Side::Sell }];
    let file = Temp::with("moment", &write_depth(DATE, OPEN, 250, &[source("MADE", &t, &b)]).unwrap());
    let mut r = Depth::open(&file.0).unwrap().stock("MADE").unwrap().unwrap();
    assert_eq!(r.book(999).unwrap(), None);
    // The book of 2000 holds what came before 2000.
    assert_eq!([1000, 1999, 2000].map(|at| r.book(at).unwrap().unwrap().1.bids[0].price), [50_000, 50_000, 50_100]);
    assert_eq!([1999, 2000, 2001].map(|at| r.trades(0, at, 9).unwrap().len()), [0, 1, 2]);
}

#[test]
fn damaged_and_odd_files_are_refused() {
    let mut dice = Dice(3);
    let bytes = write_depth(DATE, OPEN, 250, &[source("MADE", &trades(&mut dice, 600), &books(&mut dice, 600))]).unwrap();
    let read = |bytes: &[u8], name: &str| -> std::io::Result<()> {
        let file = Temp::with(name, bytes);
        let mut r = Depth::open(&file.0)?.stock("MADE")?.ok_or(std::io::ErrorKind::NotFound)?;
        r.trades(0, u32::MAX, usize::MAX)?;
        r.books(|_, _| {})
    };
    read(&bytes, "whole").unwrap();
    read(&bytes[..bytes.len() - 1], "short").unwrap_err();
    // Any changed byte is noticed: all of the head and its one stock, and many of the rest.
    let rest: Vec<usize> = (0..300).map(|_| dice.roll(bytes.len() as u64) as usize).collect();
    for i in (0..32 + 40).chain(rest) {
        let mut b = bytes.clone();
        b[i] ^= 1 << dice.roll(8);
        assert!(read(&b, "damaged").is_err(), "byte {i} changed unnoticed");
    }
    // Another cell that could be right would move every book in time.
    let mut b = bytes.clone();
    b[24..28].copy_from_slice(&125u32.to_le_bytes());
    read(&b, "cell").unwrap_err();
}

#[test]
fn what_cannot_be_right_is_not_written() {
    let level = |price| Level { price, size: 100, orders: 1 };
    let mut w = BookWriter::default();
    let mut put = |at, bids: Vec<Level>, asks: Vec<Level>| w.push(at, 250, &Book { bids, asks });
    assert!(!put(250, vec![], vec![]).unwrap());
    assert!(put(500, vec![level(200), level(100)], vec![level(300)]).unwrap());
    assert!(!put(750, vec![level(200), level(100)], vec![level(300)]).unwrap());
    for (at, bids, asks) in [
        (500, vec![level(200)], vec![]),              // not later
        (1100, vec![level(200)], vec![]),             // not a cell's end
        (1250, vec![level(100), level(200)], vec![]), // the worse one first
        (1250, vec![], vec![level(200), level(200)]), // twice
        (57_600_250, vec![], vec![]),                 // after 20:00
        (1250, (1..=11).rev().map(level).collect(), vec![]),
    ] {
        assert!(put(at, bids, asks).is_err(), "{at}");
    }
    assert!(put(57_600_000, vec![], vec![]).unwrap());

    let mut t = TapeWriter::default();
    let one = |at, price, size| Trade { at, price, size, side: Side::None };
    t.push(one(100, 5, 5)).unwrap();
    for bad in [one(99, 5, 5), one(100, 0, 5), one(100, 5, 0), one(57_600_000, 5, 5)] {
        t.push(bad).unwrap_err();
    }
    let s = |name| source(name, &[], &[]);
    assert!(write_depth(DATE, OPEN + 60, 250, &[s("A")]).is_err());
    assert!(write_depth(DATE, OPEN, 300, &[s("A")]).is_err());
    assert!(write_depth(DATE, OPEN, 250, &[s("A"), s("A")]).is_err());
    assert!(write_depth(DATE, OPEN, 250, &[]).is_err());
}
