//! Recorded futures bars as `HIST:<MARKET>`: the routes, the sealed days, and nothing else changed.

use jzhistory::{days_from_date, write_pack, Info, SourceBar};
use qt_engine::Config;
use serde_json::Value;
use std::path::PathBuf;

fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

fn open_of(date: u32) -> i64 {
    (days_from_date(date) - 1) * 86_400 + 22 * 3600
}

fn pack(base: u32, dates: &[u32]) -> Vec<u8> {
    let info = Info {
        market: "ZN".into(),
        name: "10-year Treasury note".into(),
        tick: 0.015625,
        decimals: 6,
        point_value: 1000.0,
        base,
    };
    let bars: Vec<SourceBar> = dates
        .iter()
        .flat_map(|d| {
            (0..1380).map(move |m| SourceBar {
                date: *d,
                open_utc: open_of(*d),
                time: open_of(*d) + m * i64::from(base),
                ohlc: [110.0, 110.015625, 109.984375, 110.0],
                volume: 3,
                contract: if *d == 20240729 { "ZNM4" } else { "ZNU4" }.into(),
            })
        })
        .collect();
    write_pack(&info, &bars).unwrap()
}

async fn get(base: &str, path: &str) -> (u16, Value) {
    let r = reqwest::get(format!("{base}{path}")).await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_bars_chart_and_the_rest_stays_as_it_was() {
    let scratch = std::env::temp_dir().join(format!("qt-history-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let running = qt_engine::start(Config::isolated(reference(), &scratch))
        .await
        .unwrap();
    let base = format!("http://127.0.0.1:{}", running.port);

    // Nothing installed: an empty list and a plain message.
    assert_eq!(
        get(&base, "/api/history").await,
        (200, serde_json::json!({ "markets": [] }))
    );
    let (status, v) = get(&base, "/api/candles?symbol=HIST:ZN&tf=1m").await;
    assert_eq!(
        (status, v["error"].as_str()),
        (404, Some("No price history on this Mac"))
    );

    let dir = scratch.join("data/history");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("ZN-1m.jzh"),
        pack(60, &[20240729, 20240730, 20240731]),
    )
    .unwrap();
    std::fs::write(dir.join("ZN-1s.jzh"), pack(1, &[20240731])).unwrap();

    let (_, v) = get(&base, "/api/history").await;
    let m = &v["markets"][0];
    assert_eq!(
        (
            m["symbol"].as_str(),
            m["decimals"].as_u64(),
            m["pointValue"].as_f64()
        ),
        (Some("HIST:ZN"), Some(6), Some(1000.0))
    );
    assert_eq!(m["days"].as_array().unwrap().len(), 3);
    assert_eq!(m["days"][2][0], "2024-07-31");
    // The contract changed at the second day's open.
    assert_eq!(
        m["days"][1],
        serde_json::json!([
            "2024-07-30",
            open_of(20240730),
            "ZNU4",
            "ZNM4",
            open_of(20240730)
        ])
    );
    assert_eq!(m["days"][2].as_array().unwrap().len(), 3);
    assert_eq!(m["secondDays"], serde_json::json!(["2024-07-31"]));

    let at = open_of(20240730) + 930 * 60;
    let (_, v) = get(
        &base,
        &format!("/api/candles?symbol=HIST:ZN&tf=1m&at={at}&back=100&ahead=50"),
    )
    .await;
    let c = v["candles"].as_array().unwrap();
    assert_eq!(
        (c.len(), c[100]["time"].as_i64(), v["provider"].as_str()),
        (150, Some(at), Some("Price history"))
    );
    assert_eq!(v["more"], true);
    assert_eq!(c[0]["high"].as_f64(), Some(110.015625));
    let (_, v) = get(
        &base,
        &format!(
            "/api/candles?symbol=HIST:ZN&tf=1s&at={}&back=5&ahead=5",
            open_of(20240731) + 60
        ),
    )
    .await;
    assert_eq!(v["candles"].as_array().unwrap().len(), 10);

    // The last bar any request can reach is 16:59 New York on July 31, 2024.
    let last = open_of(20240731) + 1379 * 60;
    for path in [
        "/api/candles?symbol=HIST:ZN&tf=1m".to_string(),
        format!("/api/candles?symbol=HIST:ZN&tf=1m&at={last}&back=10&ahead=50000"),
        format!(
            "/api/candles?symbol=HIST:ZN&tf=1m&at={}&back=10&ahead=50000",
            last + 86_400
        ),
        "/api/candles?symbol=hist:zn&tf=1m&limit=50000".to_string(),
    ] {
        let (status, v) = get(&base, &path).await;
        assert_eq!(status, 200, "{path}: {v}");
        assert_eq!(
            v["candles"].as_array().unwrap().last().unwrap()["time"].as_i64(),
            Some(last),
            "{path}"
        );
        assert_ne!(v["more"], true, "{path}");
    }
    for path in [
        "/api/candles?symbol=HIST:ZN&tf=1m&at=1700000000000",
        "/api/candles?symbol=HIST:ZN&tf=1m&at=-99999999999",
        "/api/candles?symbol=HIST:ZN&tf=1s&at=1655200000",
        "/api/candles?symbol=HIST:ZN&tf=1m&at=NaN",
        "/api/candles?symbol=HIST:ZN&tf=1m&at=undefined",
        "/api/candles?symbol=HIST:XX&tf=1m",
        "/api/candles?symbol=HIST:ZN&tf=99999999999D",
        "/api/candles?symbol=HIST:..%2F..%2Fstate&tf=1m",
    ] {
        let (status, v) = get(&base, path).await;
        assert!(
            (400..500).contains(&status) && v["error"].is_string(),
            "{path}: {status} {v}"
        );
    }

    // The symbol works in any case, with the same window.
    let (_, v) = get(
        &base,
        &format!("/api/candles?symbol=hist:zn&tf=1m&at={at}&back=5&ahead=5"),
    )
    .await;
    assert_eq!(v["candles"][5]["time"].as_i64(), Some(at));

    // A pack replaced in place is read afresh.
    std::fs::write(dir.join("ZN-1m.jzh"), pack(60, &[20240730, 20240731])).unwrap();
    let (_, v) = get(&base, "/api/history").await;
    assert_eq!(v["markets"][0]["days"].as_array().unwrap().len(), 2);

    // A spread of recorded markets shows the asked-for moment too, and takes no live one with it.
    let both = "HIST:ZN%2FHIST:ZN";
    let path = format!("/api/candles?symbol={both}&tf=1m&at={at}&back=20&ahead=10");
    let (status, v) = get(&base, &path).await;
    let c = v["candles"].as_array().unwrap();
    assert_eq!(
        (status, c.len(), c[20]["time"].as_i64()),
        (200, 30, Some(at))
    );
    assert!(c.iter().all(|b| b["close"].as_f64() == Some(1.0)));
    let path = format!("/api/candles?symbol=HIST:ZN%2FBTCUSDT&tf=1m&at={at}&back=20&ahead=10");
    assert_eq!(get(&base, &path).await.0, 400);

    // A spread of recorded markets has no live price either, and no alert can watch one.
    let (_, v) = get(&base, "/api/quotes?symbols=HIST:ZN%2FHIST:ZN").await;
    assert!(
        v.as_object()
            .unwrap()
            .values()
            .all(|q| q["error"] == "Recorded history"),
        "{v}"
    );
    let alert = serde_json::json!({ "symbol": "HIST:ZN", "tf": "1m", "left": "close", "op": ">", "right": 1 });
    let r = reqwest::Client::new()
        .post(format!("{base}/api/alerts"))
        .header("x-qt", "1")
        .json(&alert)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);

    // No price in the watchlist, found by the search, and usable by the indicators and the tester.
    let (_, v) = get(&base, "/api/quotes?symbols=HIST:ZN").await;
    assert_eq!(v["HIST:ZN"]["error"], "Recorded history");
    let (_, v) = get(&base, "/api/search?q=zn").await;
    assert_eq!(
        (v[0]["symbol"].as_str(), v[0]["exchange"].as_str()),
        (Some("HIST:ZN"), Some("HIST"))
    );

    running.shutdown.trigger();
    let _ = running.join.await;
    let _ = std::fs::remove_dir_all(&scratch);
}

/// 04:00 New York on July 3 and 5, 2024.
const DAYS: [(u32, i64); 2] = [(20240703, 1_719_993_600), (20240705, 1_720_166_400)];

fn stock_file(date: u32, open: i64, last: i64) -> Vec<u8> {
    let sec = |at: u32, p: i64| stockdays::Second { at, open: p, high: p + 100, low: p - 100, close: p, volume: 10 };
    let stock = |symbol: &str, prev_close, seconds| stockdays::Source { symbol: symbol.into(), prev_close, seconds };
    let run = (0..1000).map(|i| sec(i * 57, last + i64::from(i) * 100)).collect();
    stockdays::write_day(date, open, &[stock("WXYZ", 43_600, run), stock("ABCD", 0, vec![sec(7, 5_001)])]).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_stock_day_stands_alone() {
    let scratch = std::env::temp_dir().join(format!("qt-stock-days-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let running = qt_engine::start(Config::isolated(reference(), &scratch)).await.unwrap();
    let base = format!("http://127.0.0.1:{}", running.port);
    let dir = scratch.join("data/history/stocks");
    std::fs::create_dir_all(&dir).unwrap();
    for (i, (date, open)) in DAYS.iter().enumerate() {
        let name = format!("{}.jzs", stockdays::date_text(*date));
        std::fs::write(dir.join(name), stock_file(*date, *open, 50_000 + i as i64 * 1_000_000)).unwrap();
    }

    // The list says which stocks there are, by name, and nothing about how their day went.
    let (_, v) = get(&base, "/api/history").await;
    assert_eq!(
        v,
        serde_json::json!({ "markets": [], "stocks": [
            ["2024-07-03", DAYS[0].1, [["ABCD", null, 4], ["WXYZ", 4.36, 2]]],
            ["2024-07-05", DAYS[1].1, [["ABCD", null, 4], ["WXYZ", 4.36, 2]]],
        ]})
    );

    // Its halts come from a file of their own; a broken one leaves the days as they are.
    let halts = dir.join("halts.json");
    std::fs::write(&halts, r#"{"20240703":{"WXYZ":[[22365,22665,50],[50000,null,30]]}}"#).unwrap();
    let (_, v) = get(&base, "/api/history").await;
    assert_eq!(v["stocks"][0][2][1], serde_json::json!(["WXYZ", 4.36, 2, [[22365, 22665, 50], [50000, null, 30]]]));
    assert_eq!((&v["stocks"][0][2][0], &v["stocks"][1][2][1]), (&serde_json::json!(["ABCD", null, 4]), &serde_json::json!(["WXYZ", 4.36, 2])));
    std::fs::write(&halts, "{").unwrap();
    let (_, v) = get(&base, "/api/history").await;
    assert_eq!(v["stocks"][0][2][1], serde_json::json!(["WXYZ", 4.36, 2]));

    let day = "/api/candles?symbol=HIST:WXYZ.20240703";
    let open = DAYS[0].1;
    let (_, v) = get(&base, &format!("{day}&tf=1m&at={}&back=3&ahead=2", open + 600)).await;
    let times: Vec<i64> = v["candles"].as_array().unwrap().iter().map(|c| c["time"].as_i64().unwrap() - open).collect();
    assert_eq!(times, [420, 480, 540, 600, 660]);
    assert_eq!((v["more"].as_bool(), v["provider"].as_str(), v["symbol"].as_str()), (Some(true), Some("Nasdaq trades"), Some("HIST:WXYZ.20240703")));

    // However much is asked for, the other day of the same ticker never comes along.
    for tf in ["1s", "1m", "1h"] {
        let (_, v) = get(&base, &format!("{day}&tf={tf}&at={}&back=5000&ahead=50000", open + 30_000)).await;
        let c = v["candles"].as_array().unwrap();
        assert!(c.iter().all(|b| (0..57_600).contains(&(b["time"].as_i64().unwrap() - open)) && b["high"].as_f64().unwrap() < 20.0), "{tf}");
        assert_eq!((v["more"].as_bool(), c.iter().map(|b| b["volume"].as_f64().unwrap()).sum::<f64>()), (Some(false), 10_000.0), "{tf}");
    }
    let (_, v) = get(&base, &format!("{day}&tf=1D")).await;
    let c = &v["candles"];
    assert_eq!((c.as_array().unwrap().len(), c[0]["time"].as_i64(), c[0]["open"].as_f64(), c[0]["close"].as_f64()), (1, Some(open - 8 * 3600), Some(5.0), Some(14.99)));
    let (_, v) = get(&base, "/api/candles?symbol=hist:abcd.20240705&tf=1s").await;
    assert_eq!(v["candles"][0]["close"].as_f64(), Some(0.5001));

    for path in ["HIST:WXYZ.20240704", "HIST:WXY.20240703", "HIST:WXYZ", "HIST:WXYZ.99999999", "HIST:.20240703", "HIST:..%2Fx.20240703"] {
        let (status, v) = get(&base, &format!("/api/candles?symbol={path}&tf=1m")).await;
        assert!((400..500).contains(&status) && v["error"].is_string(), "{path}: {status} {v}");
    }
    assert_eq!(get(&base, &format!("{day}&tf=1m&at=NaN")).await.0, 400);

    // Found by its whole ticker, the latest day first, and never priced live.
    let (_, v) = get(&base, "/api/search?q=hist:wxyz").await;
    assert_eq!((v[0]["symbol"].as_str(), v[1]["symbol"].as_str()), (Some("HIST:WXYZ.20240705"), Some("HIST:WXYZ.20240703")));
    let (_, v) = get(&base, "/api/search?q=hist:wx").await;
    assert!(!v.to_string().contains("HIST:WXYZ"), "{v}");
    let (_, v) = get(&base, "/api/quotes?symbols=HIST:WXYZ.20240703").await;
    assert_eq!(v["HIST:WXYZ.20240703"]["error"], "Recorded history");

    running.shutdown.trigger();
    let _ = running.join.await;
    let _ = std::fs::remove_dir_all(&scratch);
}

/// A made-up book and tape: the bid goes up a cent a second, and there is a trade in every second.
fn depth_file(date: u32, open: i64) -> Vec<u8> {
    use stockdays::depth::{write_depth, Book, BookWriter, Level, Side, Source, TapeWriter, Trade};
    let mut s = Source { symbol: "WXYZ".into(), tape: TapeWriter::default(), book: BookWriter::default() };
    for i in 0..2000u32 {
        let level = |price, size| vec![Level { price, size, orders: 2 }];
        let bid = 50_000 + i64::from(i) * 100;
        // What happens in second i is in the book from second i + 1 on.
        s.book.push((i + 1) * 1000, 250, &Book { bids: level(bid, 300), asks: level(bid + 150, 400) }).unwrap();
        s.tape.push(Trade { at: i * 1000 + 999, price: bid, size: i + 1, side: [Side::None, Side::Buy, Side::Sell][i as usize % 3] }).unwrap();
    }
    write_depth(date, open, 250, &[s]).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_book_and_a_tape_stop_at_the_moment_asked_for() {
    let scratch = std::env::temp_dir().join(format!("qt-stock-depth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let running = qt_engine::start(Config::isolated(reference(), &scratch)).await.unwrap();
    let base = format!("http://127.0.0.1:{}", running.port);
    let dir = scratch.join("data/history");
    std::fs::create_dir_all(dir.join("stocks")).unwrap();
    for (date, open) in &DAYS {
        std::fs::write(dir.join(format!("stocks/{}.jzs", stockdays::date_text(*date))), stock_file(*date, *open, 50_000)).unwrap();
    }
    let (date, open) = DAYS[0];
    let path = |symbol: &str, rest: &str| format!("/api/depth?symbol=HIST:{symbol}&{rest}");

    // A day without the file simply has none, and the list doesn't speak of it.
    assert_eq!(get(&base, &path("WXYZ.20240703", &format!("to={}", open + 9))).await.0, 404);
    let (_, v) = get(&base, "/api/history").await;
    assert!(v["stocks"].as_array().unwrap().iter().all(|d| d.as_array().unwrap().len() == 3), "{v}");

    // It may be beside the bars or in a folder of its own.
    let name = format!("{}.jzd", stockdays::date_text(date));
    std::fs::create_dir_all(dir.join("depth")).unwrap();
    for (put, gone) in [("stocks", "depth"), ("depth", "stocks")] {
        let _ = std::fs::remove_file(dir.join(gone).join(&name));
        std::fs::write(dir.join(put).join(&name), depth_file(date, open)).unwrap();
        let (_, v) = get(&base, "/api/history").await;
        assert_eq!((&v["stocks"][0][3], v["stocks"][1].as_array().unwrap().len()), (&serde_json::json!(true), 3));

        let (_, v) = get(&base, &path("wxyz.20240703", &format!("to={}&trades=2", open + 5))).await;
        assert_eq!(
            v,
            serde_json::json!({
                "symbol": "HIST:WXYZ.20240703",
                "to": open + 5,
                "book": { "at": open + 5, "bids": [[5.04, 300, 2]], "asks": [[5.055, 400, 2]] },
                "trades": [[open as f64 + 3.999, 5.03, 4, 0], [open as f64 + 4.999, 5.04, 5, 1]],
            })
        );
    }

    // Nothing from the moment itself or later, whatever the moment.
    for to in [0, 1, 2, 7, 600, 1999, 2000, 3000, 57_600] {
        let (_, v) = get(&base, &path("WXYZ.20240703", &format!("to={}&trades=5000", open + to))).await;
        let t = v["trades"].as_array().unwrap();
        assert_eq!(t.len() as i64, to.min(1000), "{to}");
        assert!(t.iter().all(|t| t[0].as_f64().unwrap() < (open + to) as f64), "{to}");
        assert_eq!(v["book"]["bids"][0][0].as_f64(), (to > 0).then(|| (50_000 + (to.min(2000) - 1) * 100) as f64 / 10_000.0), "{to}");
    }
    // A moment of another day has none of this one's.
    for to in [open - 1, open + 57_601, open + 90_000, 0, -5, i64::MAX] {
        let (_, v) = get(&base, &path("WXYZ.20240703", &format!("to={to}"))).await;
        assert_eq!((&v["book"], &v["trades"]), (&Value::Null, &serde_json::json!([])), "{to}");
    }
    // Part of a second is no reason to look further.
    let (_, v) = get(&base, &path("WXYZ.20240703", &format!("to={}.9", open + 5))).await;
    assert_eq!((v["to"].as_i64(), v["trades"].as_array().unwrap().len()), (Some(open + 5), 5));

    // Without a moment there is no answer, and never the day's end.
    for rest in ["", "to=", "to=NaN", "to=x", "to=Infinity"] {
        assert_eq!(get(&base, &path("WXYZ.20240703", rest)).await.0, 400, "{rest}");
    }
    for symbol in ["ABCD.20240703", "WXYZ.20240705", "WXYZ.20240704", "WXYZ", "ZN", "", ".20240703", "..%2Fx.20240703"] {
        let (status, v) = get(&base, &path(symbol, &format!("to={}", open + 9))).await;
        assert!(status == 404 && v["error"].is_string(), "{symbol}: {status} {v}");
    }
    // A file under another day's name is not that day.
    std::fs::write(dir.join(format!("depth/{}.jzd", stockdays::date_text(DAYS[1].0))), depth_file(date, open)).unwrap();
    assert_eq!(get(&base, &path("WXYZ.20240705", &format!("to={}", DAYS[1].1 + 9))).await.0, 500);

    running.shutdown.trigger();
    let _ = running.join.await;
    let _ = std::fs::remove_dir_all(&scratch);
}

#[tokio::test(flavor = "multi_thread")]
async fn more_stocks_of_a_day_join_it_with_their_own_halts_and_books() {
    use stockdays::depth::{write_depth, Book, BookWriter, Level, Side, Source, TapeWriter, Trade};
    let scratch = std::env::temp_dir().join(format!("qt-stock-join-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let running = qt_engine::start(Config::isolated(reference(), &scratch)).await.unwrap();
    let base = format!("http://127.0.0.1:{}", running.port);
    let dir = scratch.join("data/history");
    for d in ["stocks", "depth", "scanner", "dayafter"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    let put = |name: String, bytes: Vec<u8>| std::fs::write(dir.join(name), bytes).unwrap();
    let day = |i: usize| stockdays::date_text(DAYS[i].0);
    let bars = |i: usize, list: &[(&str, i64)]| {
        let one = |at, p| stockdays::Second { at, open: p, high: p, low: p, close: p, volume: 1 };
        let list: Vec<_> = list.iter().map(|(s, p)| stockdays::Source { symbol: (*s).into(), prev_close: 0, seconds: vec![one(60, *p)] }).collect();
        stockdays::write_day(DAYS[i].0, DAYS[i].1, &list).unwrap()
    };
    let book = |i: usize, symbol: &str, price: i64| {
        let mut s = Source { symbol: symbol.into(), tape: TapeWriter::default(), book: BookWriter::default() };
        let side = |price| vec![Level { price, size: 100, orders: 1 }];
        s.book.push(1000, 250, &Book { bids: side(price), asks: side(price + 100) }).unwrap();
        s.tape.push(Trade { at: 500, price, size: 1, side: Side::None }).unwrap();
        write_depth(DAYS[i].0, DAYS[i].1, 250, &[s]).unwrap()
    };
    put(format!("stocks/{}.jzs", day(0)), stock_file(DAYS[0].0, DAYS[0].1, 50_000));
    put(format!("depth/{}.jzd", day(0)), depth_file(DAYS[0].0, DAYS[0].1));
    put("stocks/halts.json".into(), br#"{"20240703":{"WXYZ":[[100,200,50]]}}"#.to_vec());
    let candles = |symbol: &str| format!("{base}/api/candles?symbol=HIST:{symbol}&tf=1s&at={}&back=0&ahead=2000", DAYS[0].1);
    let text = |url: String| async move { reqwest::get(url).await.unwrap().text().await.unwrap() };
    let depth = |symbol: &str, to: i64| format!("{base}/api/depth?symbol=HIST:{symbol}&to={to}");
    let old = [text(candles("WXYZ.20240703")).await, text(depth("WXYZ.20240703", DAYS[0].1 + 90)).await];
    let (_, before) = get(&base, "/api/history").await;
    assert_eq!(before.as_object().unwrap().keys().collect::<Vec<_>>(), ["markets", "stocks"]);

    // More of the first day, one of them already there at another price, and a day that is new.
    put(format!("scanner/{}.jzs", day(0)), bars(0, &[("MMMM", 20_000), ("WXYZ", 99_000)]));
    put(format!("scanner/{}.jzd", day(0)), book(0, "MMMM", 20_000));
    put("scanner/halts.json".into(), br#"{"20240703":{"MMMM":[[300,400,50]],"WXYZ":[[1,2,50]]}}"#.to_vec());
    put(format!("dayafter/{}.jzs", day(1)), bars(1, &[("MMMM", 30_000)]));
    put(format!("dayafter/{}.jzd", day(1)), book(1, "MMMM", 30_000));
    let record = serde_json::json!({ "20240703": { "MMMM": { "hits": [[60, 180, 4, "float not known"]], "added": 90 } }, "20240705": { "MMMM": { "after": true } } });
    put("scanner/scanner.json".into(), record.to_string().into_bytes());
    let (_, v) = get(&base, "/api/history").await;
    assert_eq!(
        v,
        serde_json::json!({ "markets": [], "scanner": record, "stocks": [
            ["2024-07-03", DAYS[0].1, [["ABCD", null, 4], ["MMMM", null, 2, [[300, 400, 50]]], ["WXYZ", 4.36, 2, [[100, 200, 50]]]], true],
            ["2024-07-05", DAYS[1].1, [["MMMM", null, 2]], true],
        ]})
    );
    assert_eq!([text(candles("WXYZ.20240703")).await, text(depth("WXYZ.20240703", DAYS[0].1 + 90)).await], old);
    for (i, symbol, price) in [(0, "MMMM.20240703", 2.0), (1, "MMMM.20240705", 3.0)] {
        let (_, c) = get(&base, &format!("/api/candles?symbol=HIST:{symbol}&tf=1m&at={}&back=0&ahead=9", DAYS[i].1)).await;
        assert_eq!((c["candles"].as_array().unwrap().len(), c["candles"][0]["close"].as_f64()), (1, Some(price)), "{c}");
        let (_, d) = get(&base, &format!("/api/depth?symbol=HIST:{symbol}&to={}", DAYS[i].1 + 9)).await;
        assert_eq!((d["book"]["bids"][0][0].as_f64(), d["trades"].as_array().unwrap().len()), (Some(price), 1), "{d}");
    }
    // A stock without a book has none, though the day has files.
    assert_eq!(get(&base, &format!("/api/depth?symbol=HIST:ABCD.20240703&to={}", DAYS[0].1 + 9)).await.0, 404);

    // Damaged new files leave the old stocks as they were.
    for name in [format!("scanner/{}.jzs", day(0)), format!("scanner/{}.jzd", day(0)), "scanner/halts.json".into(), "scanner/scanner.json".into()] {
        put(name, b"{".to_vec());
    }
    let (_, v) = get(&base, "/api/history").await;
    assert_eq!((v.get("scanner"), &v["stocks"][0]), (None, &before["stocks"][0]));
    assert_eq!([text(candles("WXYZ.20240703")).await, text(depth("WXYZ.20240703", DAYS[0].1 + 90)).await], old);

    running.shutdown.trigger();
    let _ = running.join.await;
    let _ = std::fs::remove_dir_all(&scratch);
}
