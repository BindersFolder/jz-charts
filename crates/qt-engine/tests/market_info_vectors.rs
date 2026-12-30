//! market-info against the original: the cases in tests/vectors/market-info/cases.json (saved real
//! payloads plus hand-made edge cases) served by a local fake, compared with what
//! reference/lib/market-info.js returned and requested for the same payloads and clock
//! (tests/vectors/market-info/node.<zone>.json, made by tests/gen/market-info-vectors.mjs). Also checks
//! `Date.parse` for the listed strings. One node.<zone>.json per local time zone (the generator ran
//! with that `TZ`); each is replayed with the engine's local zone set to the same zone.

mod support;

use qt_engine::providers::Resolved;
use qt_engine::{jsjson, market_info};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use support::Reply;

fn load(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(support::vectors().join("market-info").join(name)).unwrap()).unwrap()
}

/// (zone, node.<zone>.json) for every zone the vectors were made in.
fn zones() -> Vec<(String, Value)> {
    let dir = support::vectors().join("market-info");
    let mut out: Vec<(String, Value)> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| {
            let name = e.unwrap().file_name().into_string().unwrap();
            name.strip_prefix("node.")?.strip_suffix(".json")?;
            let v = load(&name);
            Some((v["tz"].as_str().expect("a tz field").to_string(), v))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(out.len() >= 3, "market-info vectors for at least three zones");
    out
}

#[test]
fn date_parse_matches_v8() {
    let mut bad = Vec::new();
    for (zone, node) in zones() {
        qt_engine::tz::with_local_zone(&zone, || dates_match(&zone, &node, &mut bad));
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

fn dates_match(zone: &str, node: &Value, bad: &mut Vec<String>) {
    for (s, want) in node["dates"].as_object().unwrap() {
        let got = market_info::date_parse(s);
        let ok = match want.as_f64() {
            Some(w) => got == w,
            None => got.is_nan(),
        };
        if !ok {
            bad.push(format!("TZ={zone} {s:?}: rust {got}, node {want}"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn calendars_news_and_financials_match_the_original() {
    for (zone, node) in zones() {
        let _zone = qt_engine::tz::LocalZoneGuard::new(&zone);
        cases_match(&zone, &node).await;
    }
}

async fn cases_match(zone: &str, node: &Value) {
    let cases = load("cases.json");
    let inline = cases["inline"].clone();
    let serve: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({})));
    let s2 = serve.clone();
    let fake = support::fake(move |q| {
        let target = q.target.trim_start_matches('/');
        let path = target.split('?').next().unwrap();
        let map = s2.lock().unwrap();
        let Some(s) = map.get(target).or_else(|| map.get(path)) else {
            return Reply::json(451, "blocked");
        };
        let body: Vec<u8> = if let Some(f) = s.get("file").and_then(Value::as_str) {
            std::fs::read(support::vectors().join("market-info").join(f)).unwrap()
        } else if let Some(i) = s.get("inline").and_then(Value::as_str) {
            match &inline[i] {
                Value::String(t) => t.clone().into_bytes(),
                v => jsjson::stringify(v).into_bytes(),
            }
        } else if let Some(t) = s.get("text").and_then(Value::as_str) {
            t.as_bytes().to_vec()
        } else {
            jsjson::stringify(&s["json"]).into_bytes()
        };
        let mut r = Reply::json(s.get("status").and_then(Value::as_u64).unwrap_or(200) as u16, "");
        r.body = body;
        if let Some(ct) = s.get("contentType").and_then(Value::as_str) {
            r.headers = vec![("content-type".into(), ct.into())];
        }
        r
    })
    .await;
    let scratch = support::Temp::new("mi-vectors");
    let st = support::state(&scratch).await;
    st.market_info.set_upstream(Some(&fake.url()));
    let mut failures = Vec::new();
    let list = cases["cases"].as_array().unwrap();
    let want_list = node["cases"].as_array().unwrap();
    assert_eq!(list.len(), want_list.len(), "node.<zone>.json is stale: rerun tests/gen/market-info-vectors.mjs");
    for (c, want) in list.iter().zip(want_list) {
        assert_eq!(c["name"], want["name"]);
        if c.get("keepCache").is_none() {
            st.net.forget(None);
        }
        st.market_info.set_now(Some(market_info::date_parse(c["now"].as_str().unwrap())));
        *serve.lock().unwrap() = c["serve"].clone();
        let before = fake.requests().len();
        let sym = want.get("resolved").map(|r| Resolved {
            id: r["id"].as_str().unwrap().into(),
            exchange: r["exchange"].as_str().unwrap().into(),
            ticker: r["ticker"].as_str().unwrap().into(),
        });
        let days = c.get("days").and_then(Value::as_f64).unwrap_or(5.0);
        let r = match c["fn"].as_str().unwrap() {
            "earnings" => market_info::earnings(&st, days).await,
            "dividends" => market_info::dividends(&st, days).await,
            "news" => market_info::news_for(&st, sym.as_ref().unwrap()).await,
            _ => market_info::financials_for(&st, sym.as_ref().unwrap(), c.get("frequency").and_then(Value::as_str).unwrap_or("annual")).await,
        };
        let mut got = json!({ "name": c["name"] });
        if let Some(r) = want.get("resolved") {
            got["resolved"] = r.clone();
        }
        match r {
            Ok(v) => got["result"] = json!(jsjson::stringify(&v)),
            Err(e) => got["error"] = json!({ "message": e.message, "status": e.status, "upstream": e.upstream }),
        }
        let mut reqs: Vec<Value> = fake.requests()[before..]
            .iter()
            .map(|q| {
                json!({
                    "url": q.target.trim_start_matches('/'),
                    "ua": q.header("user-agent"),
                    "origin": q.header("origin"),
                    "referer": q.header("referer"),
                })
            })
            .collect();
        reqs.sort_by_key(|x| x["url"].as_str().unwrap().to_string());
        got["requests"] = json!(reqs);
        if &got != want {
            failures.push(format!("TZ={zone} {}\n  rust: {got}\n  node: {want}", c["name"]));
        }
    }
    eprintln!("market-info vectors (TZ={zone}): {} cases compared, {} differ", list.len(), failures.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_answers_are_empty() {
    let scratch = support::Temp::new("mi-offline");
    let mut c = qt_engine::Config::isolated(support::reference(), &scratch.0);
    c.offline = true;
    let st = qt_engine::state(c).await.unwrap();
    assert_eq!(jsjson::stringify(&market_info::earnings(&st, 5.0).await.unwrap()), "[]");
    assert_eq!(jsjson::stringify(&market_info::dividends(&st, 5.0).await.unwrap()), "[]");
    assert_eq!(jsjson::stringify(&market_info::news(&st, Some("AAPL")).await.unwrap()), r#"{"items":[],"note":""}"#);
    assert_eq!(jsjson::stringify(&market_info::financials(&st, Some("AAPL"), None).await.unwrap()), "null");
}
