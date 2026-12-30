use stockdays::*;
use std::path::PathBuf;

const DATE: u32 = 20_240_703;
/// 04:00 New York in summer.
const OPEN: i64 = 1_719_993_600;

fn sec(at: u32, p: [i64; 4], volume: u64) -> Second {
    Second { at, open: p[0], high: p[1], low: p[2], close: p[3], volume }
}
fn source(symbol: &str, seconds: Vec<Second>) -> Source {
    Source { symbol: symbol.into(), prev_close: 43_600, seconds }
}
fn two() -> Vec<Source> {
    vec![
        source("WXYZ", vec![sec(0, [50_000, 50_100, 49_900, 50_000], 300), sec(59, [50_100, 50_100, 50_100, 50_100], 1), sec(60, [51_000, 52_000, 50_900, 51_900], 1000), sec(57_599, [40_000, 40_000, 39_900, 39_900], 7)]),
        source("ABCD.A", vec![sec(19_800, [6_543, 6_550, 6_501, 6_502], 12)]),
    ]
}
fn file(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stockdays-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("2024-07-03.jzs");
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn a_day_reads_back_the_same_and_lists_its_stocks_by_name() {
    let day = Day::open(&file("same", &write_day(DATE, OPEN, &two()).unwrap())).unwrap();
    assert_eq!((day.date, day.open), (DATE, OPEN));
    assert_eq!(day.stocks.iter().map(|s| s.symbol.as_str()).collect::<Vec<_>>(), ["ABCD.A", "WXYZ"]);
    for s in two() {
        let stock = day.stock(&s.symbol).unwrap();
        assert_eq!(stock.prev_close, 43_600);
        assert_eq!(day.read(stock).unwrap(), s.seconds);
    }
    assert_eq!((day.stock("WXYZ").unwrap().step, day.stock("ABCD.A").unwrap().step), (100, 1), "a price under a cent keeps its step");
    assert!(day.stock("WXY").is_none());
}

#[test]
fn seconds_join_into_larger_bars_from_four_in_the_morning() {
    let day = Day::open(&file("join", &write_day(DATE, OPEN, &two()).unwrap())).unwrap();
    let s = day.stock("WXYZ").unwrap();
    let m = day.bars(s, Some(60)).unwrap();
    assert_eq!(m.len(), 3);
    assert_eq!(m[0], Bar { time: OPEN, open: 5.0, high: 5.01, low: 4.99, close: 5.01, volume: 301.0 });
    assert_eq!(m[1].time, OPEN + 60);
    assert_eq!(m[2].time, OPEN + 57_540);
    let d = day.bars(s, None).unwrap();
    assert_eq!(d, [Bar { time: OPEN - 4 * 3600 - 4 * 3600, open: 5.0, high: 5.2, low: 3.99, close: 3.99, volume: 1308.0 }]);
}

#[test]
fn what_cannot_be_right_is_refused() {
    let one = |b: Second| write_day(DATE, OPEN, &[source("ABCD", vec![b])]);
    assert!(one(sec(5, [10, 10, 10, 10], 1)).is_ok());
    assert!(one(sec(57_600, [10, 10, 10, 10], 1)).is_err(), "after 20:00");
    assert!(one(sec(5, [10, 9, 9, 9], 1)).is_err(), "a high under the open");
    assert!(one(sec(5, [10, 10, 0, 10], 1)).is_err(), "a price of nothing");
    assert!(one(sec(5, [10, 10, 10, 10], 0)).is_err(), "a trade of no shares");
    let twice = vec![sec(5, [10, 10, 10, 10], 1), sec(5, [10, 10, 10, 10], 1)];
    assert!(write_day(DATE, OPEN, &[source("ABCD", twice)]).is_err(), "two bars in one second");
    let ok = || vec![sec(5, [10, 10, 10, 10], 1)];
    assert!(write_day(DATE, OPEN, &[source("ABCD", ok()), source("ABCD", ok())]).is_err(), "a stock twice");
    assert!(write_day(DATE, OPEN, &[source("AB-D", ok())]).is_err(), "a symbol that reads as a spread");
    assert!(write_day(DATE, OPEN + 3600 * 2, &two()).is_err(), "not 04:00");
    assert!(write_day(20_240_732, OPEN, &two()).is_err(), "no such day");
    assert!(write_day(DATE, OPEN, &[]).is_err());
}

#[test]
fn a_damaged_file_is_refused_and_never_panics() {
    let good = write_day(DATE, OPEN, &two()).unwrap();
    for cut in 0..good.len() {
        let day = Day::open(&file("cut", &good[..cut]));
        assert!(day.is_err() || day.unwrap().stocks.iter().count() == 2);
    }
    for i in 0..good.len() {
        let mut b = good.clone();
        b[i] ^= 0x41;
        if let Ok(day) = Day::open(&file("flip", &b)) {
            for s in &day.stocks {
                let _ = day.read(s);
            }
        }
    }
    let mut b = good.clone();
    *b.last_mut().unwrap() ^= 1;
    let day = Day::open(&file("last", &b)).unwrap();
    assert!(day.read(day.stock("WXYZ").unwrap()).is_err());
}

#[test]
fn a_folder_lists_its_days_and_names_the_files_it_left_out() {
    let path = file("folder", &write_day(DATE, OPEN, &two()).unwrap());
    let dir = path.parent().unwrap();
    std::fs::copy(&path, dir.join("2024-07-05.jzs")).unwrap();
    std::fs::write(dir.join("2024-07-08.jzs"), b"nothing").unwrap();
    std::fs::write(dir.join("NQ-1m.jzh"), b"JZHIST1\n").unwrap();
    let (days, mut refused) = open_folder(dir);
    refused.sort();
    assert_eq!(days.iter().map(|d| d.date).collect::<Vec<_>>(), [DATE]);
    assert_eq!(refused.len(), 2, "{refused:?}");
    assert!(refused[0].contains("name doesn't match"));
}

#[test]
fn folders_join_into_one_day_and_the_first_one_wins() {
    let dir = std::env::temp_dir().join(format!("stockdays-{}-join", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let dirs = ["old", "new", "newer"].map(|d| dir.join(d));
    let put = |i: usize, date: u32, open: i64, list: &[Source]| {
        std::fs::create_dir_all(&dirs[i]).unwrap();
        std::fs::write(dirs[i].join(format!("{}.jzs", date_text(date))), write_day(date, open, list).unwrap()).unwrap();
    };
    let one = |symbol: &str, p: i64| source(symbol, vec![sec(5, [p; 4], 1), sec(700, [p + 100; 4], 2)]);
    const NEXT: (u32, i64) = (20_240_705, OPEN + 2 * 86_400);
    put(0, DATE, OPEN, &two());
    put(1, DATE, OPEN, &[one("AAAA", 10_000), one("WXYZ", 20_000), one("ZZZZ", 30_000)]);
    put(1, NEXT.0, NEXT.1, &[one("AAAA", 11_000)]);
    put(2, DATE, OPEN, &[one("MMMM", 40_000), one("ZZZZ", 50_000)]);

    // Without the new folders nothing is different.
    let (alone, none) = open_folders(&[dirs[0].clone(), dir.join("missing")]);
    assert_eq!((alone.len(), none.len(), alone[0].stocks.len()), (1, 0, 2));

    let (days, refused) = open_folders(&dirs);
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(days.iter().map(|d| d.date).collect::<Vec<_>>(), [DATE, NEXT.0]);
    let day = &days[0];
    assert_eq!(day.stocks.iter().map(|s| s.symbol.as_str()).collect::<Vec<_>>(), ["AAAA", "ABCD.A", "MMMM", "WXYZ", "ZZZZ"]);
    let read = |s: &str| day.read(day.stock(s).unwrap()).unwrap();
    for s in ["ABCD.A", "WXYZ"] {
        assert_eq!(read(s), alone[0].read(alone[0].stock(s).unwrap()).unwrap(), "{s}");
    }
    assert_eq!(["AAAA", "MMMM", "ZZZZ"].map(|s| read(s)[0].open), [10_000, 40_000, 30_000]);
    assert_eq!(days[1].read(days[1].stock("AAAA").unwrap()).unwrap()[1].close, 11_100);

    // A damaged new file, or one with another opening time, leaves the day as it was.
    std::fs::write(dirs[1].join("2024-07-03.jzs"), b"nothing").unwrap();
    std::fs::write(dirs[2].join("2024-07-05.jzs"), write_day(NEXT.0, NEXT.1 + 3600, &two()).unwrap_or_default()).unwrap();
    let (days, refused) = open_folders(&dirs);
    assert_eq!(refused.len(), 2, "{refused:?}");
    assert!(refused[0].starts_with("new/2024-07-03.jzs"), "{refused:?}");
    assert_eq!(days[0].stocks.len(), 4);
    assert_eq!(days[0].read(days[0].stock("ZZZZ").unwrap()).unwrap()[0].open, 50_000);
}
