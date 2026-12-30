//! imports.rs checked against the original reference/lib/imports.js: every case in
//! tests/vectors/imports.json was run through the original in Node (tests/gen/imports-vectors.mjs)
//! and must come out the same here (same JSON, same error text and status). The original reads a
//! time without a zone as UTC whatever the computer's zone (its output is the same under every
//! TZ), so the one file is replayed with local time set to each of ZONES.

use qt_engine::imports::{self, ParsedBars, Signals};
use qt_engine::{jsjson, AppError, Config};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::LazyLock;

const ZONES: [&str; 3] = ["UTC", "America/New_York", "Asia/Kolkata"];

static V: LazyLock<Value> = LazyLock::new(|| {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/imports.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
});

fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

/// A number the way the generator encodes it (non-finite as "__NaN", "__Infinity").
fn enc(x: f64) -> Value {
    if x.is_finite() {
        jsjson::num(x)
    } else {
        json!(format!("__{}", jsjson::number_to_string(x)))
    }
}

fn err(e: &AppError) -> Value {
    json!({ "err": e.message, "status": if e.status == 0 { Value::Null } else { json!(e.status) } })
}

fn bars_value(p: &ParsedBars) -> Value {
    let bars: Vec<Value> = p
        .bars
        .iter()
        .map(|b| json!({ "time": enc(b.time), "open": enc(b.open), "high": enc(b.high), "low": enc(b.low), "close": enc(b.close), "volume": enc(b.volume) }))
        .collect();
    json!({ "bars": bars, "baseSeconds": enc(p.base_seconds), "skipped": p.skipped })
}

fn signals_value(s: &Signals) -> Value {
    json!({
        "rows": s.rows,
        "changes": s.changes.iter().map(|(t, p)| json!([enc(*t), enc(*p)])).collect::<Vec<_>>(),
        "from": enc(s.from),
        "to": enc(s.to),
    })
}

fn same(case: &str, got: Value, want: &Value) {
    let (g, w) = (jsjson::stringify(&got), jsjson::stringify(want));
    assert!(g == w, "{case}\n  rust: {}\n  node: {}", &g[..g.len().min(600)], &w[..w.len().min(600)]);
}

fn opt(v: &Value) -> Option<&str> {
    v.as_str()
}

#[test]
fn parse_time_matches_node() {
    for z in ZONES {
        qt_engine::tz::with_local_zone(z, parse_time_matches_node_in_zone);
    }
}

fn parse_time_matches_node_in_zone() {
    let cases = V["parseTime"].as_array().unwrap();
    assert!(cases.len() >= 60);
    for c in cases {
        let got = imports::parse_time(opt(&c["cell"]), opt(&c["tod"]));
        same(&format!("parseTime({}, {})", c["cell"], c["tod"]), enc(got), &c["out"]);
    }
}

#[test]
fn tf_label_and_clean_name_match_node() {
    for c in V["tfLabel"].as_array().unwrap() {
        assert_eq!(imports::tf_label(c[0].as_f64().unwrap()), c[1].as_str().unwrap(), "{c}");
    }
    for c in V["cleanName"].as_array().unwrap() {
        let got = match imports::clean_name(opt(&c["raw"])) {
            Ok(n) => json!({ "ok": n }),
            Err(e) => err(&e),
        };
        same(&format!("cleanName({})", c["raw"]), got, &c["out"]);
    }
}

#[test]
fn parse_bars_matches_node() {
    for z in ZONES {
        qt_engine::tz::with_local_zone(z, parse_bars_matches_node_in_zone);
    }
}

fn parse_bars_matches_node_in_zone() {
    let cases = V["parseBars"].as_array().unwrap();
    assert!(cases.len() >= 40, "at least 40 CSV variants");
    for c in cases {
        let got = match imports::parse_bars(c["text"].as_str().unwrap()) {
            Ok(p) => json!({ "ok": bars_value(&p) }),
            Err(e) => err(&e),
        };
        same(&format!("parseBars {}", c["name"]), got, &c["out"]);
    }
}

#[test]
fn parse_signals_matches_node() {
    for z in ZONES {
        qt_engine::tz::with_local_zone(z, parse_signals_matches_node_in_zone);
    }
}

fn parse_signals_matches_node_in_zone() {
    let cases = V["parseSignals"].as_array().unwrap();
    assert!(cases.len() >= 15, "at least 15 signal files");
    for c in cases {
        let got = match imports::parse_signals(c["text"].as_str().unwrap()) {
            Ok(s) => json!({ "ok": signals_value(&s) }),
            Err(e) => err(&e),
        };
        same(&format!("parseSignals {}", c["name"]), got, &c["out"]);
    }
}

#[test]
fn signal_indicator_source_is_byte_identical() {
    let cases = V["sources"].as_array().unwrap();
    assert!(!cases.is_empty());
    for c in cases {
        let text = V["signals"][c["signal"].as_str().unwrap()].as_str().unwrap();
        let s = imports::parse_signals(text).unwrap();
        let got = imports::signal_indicator_source_on(c["name"].as_str().unwrap(), &s, opt(&c["fileName"]), c["date"].as_str().unwrap());
        assert_eq!(got, c["out"].as_str().unwrap(), "{} {} {}", c["signal"], c["name"], c["fileName"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn store_list_and_chart_match_node() {
    for z in ZONES {
        let _zone = qt_engine::tz::LocalZoneGuard::new(z);
        store_list_and_chart_in_zone().await;
    }
}

async fn store_list_and_chart_in_zone() {
    let scratch = std::env::temp_dir().join(format!("qt-impvec-{}", uuid::Uuid::new_v4()));
    let st = qt_engine::state(Config::isolated(reference(), &scratch)).await.unwrap();
    for (i, s) in V["steps"].as_array().unwrap().iter().enumerate() {
        let got = match s["op"].as_str().unwrap() {
            "list" => imports::list_imports(&st).map(|v| json!({ "ok": v })).unwrap_or_else(|e| err(&e)),
            "import" => {
                let name = opt(&s["name"]).filter(|n| !n.is_empty());
                imports::import_bars(&st, name, s["text"].as_str().unwrap()).map(|v| json!({ "ok": v })).unwrap_or_else(|e| err(&e))
            }
            "write" => {
                let dir = imports::imports_dir(&st);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join(s["file"].as_str().unwrap()), s["text"].as_str().unwrap()).unwrap();
                continue;
            }
            _ => imports::csv_candles(&st, s["name"].as_str().unwrap(), s["tf"].as_str().unwrap(), s["limit"].as_f64().unwrap())
                .map(|c| json!({ "ok": c.to_value() }))
                .unwrap_or_else(|e| err(&e)),
        };
        same(&format!("step {i} {} {} {}", s["op"], s["name"], s["tf"]), got, &s["out"]);
    }
    std::fs::remove_dir_all(&scratch).ok();
}
