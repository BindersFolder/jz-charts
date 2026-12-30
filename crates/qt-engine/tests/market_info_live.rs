//! Live check against the real upstreams (ignored by default; one pass, a handful of requests).
//! News and financials need symbol resolution, which belongs to the live providers, so this calls
//! `news_for` / `financials_for` with the symbol the original resolves `AAPL` to, and compares
//! with the original server's answers saved in `$QT_LIVE_EXPECT/{news,fin-annual,fin-quarterly}.json`
//! (from `GET /api/news?symbol=AAPL` and `/api/financials?symbol=AAPL&frequency=...`).
//!   QT_LIVE_EXPECT=/tmp/x cargo test -p qt-engine --test market_info_live -- --ignored --nocapture

mod support;

use qt_engine::providers::Resolved;
use qt_engine::{jsjson, market_info};
use serde_json::Value;
use std::path::PathBuf;

/// Where two answers differ: `path: rust vs node`, or the shape when keys differ.
fn diff(path: &str, a: &Value, b: &Value, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let kx: Vec<&String> = x.keys().collect();
            let ky: Vec<&String> = y.keys().collect();
            if kx != ky {
                out.push(format!("{path}: keys {kx:?} vs {ky:?}"));
            }
            for (k, v) in x {
                if let Some(w) = y.get(k) {
                    diff(&format!("{path}.{k}"), v, w, out);
                }
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                out.push(format!("{path}: {} items vs {}", x.len(), y.len()));
            }
            for (i, (v, w)) in x.iter().zip(y).enumerate() {
                diff(&format!("{path}[{i}]"), v, w, out);
            }
        }
        // Compared as JSON.stringify prints them (a u64 and an f64 of the same value are equal).
        _ if jsjson::stringify(a) != jsjson::stringify(b) => out.push(format!("{path}: {} vs {}", jsjson::stringify(a), jsjson::stringify(b))),
        _ => {}
    }
}

/// Nasdaq summary rows that are live quotes: they move between the original's request and the
/// engine's whenever the market is trading, so their numbers cannot be compared. The row, its
/// label, its place and the format of its value still are: digits are masked on both sides.
const LIVE_ROWS: [&str; 3] = ["Today's High/Low", "Share Volume", "Market Cap"];

fn mask_live_rows(v: &mut Value) {
    let Some(rows) = v.get_mut("stats").and_then(Value::as_array_mut) else { return };
    for row in rows {
        let live = row.get("label").and_then(Value::as_str).is_some_and(|l| LIVE_ROWS.contains(&l));
        if let (true, Some(Value::String(s))) = (live, row.get_mut("value")) {
            let mut out = String::new();
            for c in s.chars() {
                let digit = c.is_ascii_digit() || c == ',' || c == '.';
                if !digit {
                    out.push(c);
                } else if !out.ends_with('#') {
                    out.push('#');
                }
            }
            *s = out;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn news_and_financials_match_the_original_live() {
    let dir = PathBuf::from(std::env::var("QT_LIVE_EXPECT").expect("QT_LIVE_EXPECT: folder with the original's answers"));
    let scratch = support::Temp::new("mi-live");
    let st = support::state(&scratch).await;
    let aapl = Resolved { id: "US:AAPL".into(), exchange: "US".into(), ticker: "AAPL".into() };
    let mut all = Vec::new();
    // QT_LIVE_ONLY=news.json limits the run to one answer.
    let only = std::env::var("QT_LIVE_ONLY").ok();
    for file in ["news.json", "fin-annual.json", "fin-quarterly.json"] {
        if only.as_deref().is_some_and(|o| o != file) {
            continue;
        }
        let got = match file {
            "news.json" => market_info::news_for(&st, &aapl).await,
            "fin-annual.json" => market_info::financials_for(&st, &aapl, "annual").await,
            _ => market_info::financials_for(&st, &aapl, "quarterly").await,
        };
        let mut want: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(file)).unwrap()).unwrap();
        let mut got = got.unwrap_or_else(|e| panic!("{file}: {}", e.message));
        mask_live_rows(&mut got);
        mask_live_rows(&mut want);
        let mut d = Vec::new();
        diff("", &got, &want, &mut d);
        eprintln!("{file}: {} differences", d.len());
        for x in d.iter().take(20) {
            eprintln!("  {x}");
        }
        all.extend(d.into_iter().map(|x| format!("{file}{x}")));
    }
    assert!(all.is_empty(), "{} differences", all.len());
}
