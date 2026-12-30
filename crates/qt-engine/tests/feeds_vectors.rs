//! feeds.rs checked against the original reference/lib/feeds.js: tests/gen/feeds-vectors.mjs ran
//! every scenario through the original in Node with a fixed clock and a scripted fake fetch, and
//! recorded each request (provider, path and query, headers) and each result. Here the same
//! scripted answers come from local fake servers, and the requests and results must be the same.
//! One vector file per local time zone (`feeds.<zone>.json`, the generator ran with that `TZ`);
//! each is replayed with the engine's local zone set to the same zone.

mod common;

use common::{Call, Fakes};
use qt_engine::feeds as f;
use qt_engine::{jsjson, AppError};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

/// (zone, vectors) for every tests/vectors/feeds.<zone>.json.
static ZONES: LazyLock<Vec<(String, Value)>> = LazyLock::new(|| {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors");
    let mut out: Vec<(String, Value)> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| {
            let name = e.unwrap().file_name().into_string().unwrap();
            name.strip_prefix("feeds.")?.strip_suffix(".json")?;
            let v: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(&name)).unwrap()).unwrap();
            Some((v["tz"].as_str().expect("a tz field").to_string(), v))
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(out.len() >= 3, "feeds vectors for at least three zones");
    out
});

fn num(v: &Value) -> f64 {
    match v {
        Value::String(s) if s == "__NaN" => f64::NAN,
        Value::String(s) if s == "__Infinity" => f64::INFINITY,
        Value::String(s) if s == "__-Infinity" => f64::NEG_INFINITY,
        v => v.as_f64().unwrap(),
    }
}

/// What the browser would get: non-finite numbers are `null` in JSON.
fn browser(v: &Value) -> Value {
    match v {
        Value::String(s) if s.starts_with("__") => Value::Null,
        Value::Array(a) => Value::Array(a.iter().map(browser).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), browser(x))).collect()),
        x => x.clone(),
    }
}

fn err(e: &AppError) -> Value {
    let detail = e.details.as_ref().and_then(|d| d.detail.clone());
    json!({ "err": e.message, "upstream": e.upstream, "detail": detail })
}

#[test]
fn front_contract_in_us_session_and_date_parse_match_node() {
    for (zone, v) in ZONES.iter() {
        qt_engine::tz::with_local_zone(zone, || pure_functions_match(zone, v));
    }
}

#[allow(non_snake_case)]
fn pure_functions_match(zone: &str, V: &Value) {
    for c in V["frontContract"].as_array().unwrap() {
        let got = f::front_contract(c[0].as_str().unwrap(), c[1].as_f64().unwrap());
        assert_eq!(got.as_deref(), c[2].as_str(), "{c}");
    }
    for c in V["inUsSession"].as_array().unwrap() {
        let t = num(&c[0]);
        match f::us_session(t) {
            Ok(b) => assert_eq!(json!(b), c[1], "{c}"),
            Err(e) => assert_eq!(e.message, c[1]["err"].as_str().unwrap_or("(node returned a value)"), "{c}"),
        }
    }
    for c in V["dateParse"].as_array().unwrap() {
        let got = f::date_parse(c[0].as_str().unwrap());
        let want = num(&c[1]);
        assert!((got.is_nan() && want.is_nan()) || got == want, "TZ={zone} Date.parse({}) rust {got} node {want}", c[0]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_and_results_match_node() {
    for (zone, v) in ZONES.iter() {
        let _zone = qt_engine::tz::LocalZoneGuard::new(zone);
        scenarios_match(v).await;
    }
}

#[allow(non_snake_case)]
async fn scenarios_match(V: &Value) {
    let fixed = V["fixed"].as_f64().unwrap();
    let scenarios = V["scenarios"].as_array().unwrap();
    for s in scenarios {
        let name = s["name"].as_str().unwrap();
        let queue: Arc<Mutex<VecDeque<(u16, String)>>> = Arc::new(Mutex::new(
            s["responses"].as_array().unwrap().iter().filter(|r| r.get("fail").is_none()).map(|r| (r["status"].as_u64().unwrap() as u16, r["body"].as_str().unwrap().to_string())).collect(),
        ));
        let polygon_base: Arc<Mutex<String>> = Arc::default();
        let (q, pb) = (queue.clone(), polygon_base.clone());
        let fakes = Fakes::start(Arc::new(move |_c: &Call| {
            let (status, body) = q.lock().unwrap().pop_front().unwrap_or((599, "{}".into()));
            (status, body.replace("{POLYGON}", &pb.lock().unwrap()))
        }))
        .await;
        *polygon_base.lock().unwrap() = fakes.polygon.base.clone();
        let (st, _scratch) = common::state("feedvec", true).await;
        f::set_clock(&st, Some(fixed));
        if s.get("down").is_some() {
            let down = "http://127.0.0.1:9".to_string();
            f::set_hosts(&st, f::Hosts { alpaca: down.clone(), polygon: down.clone(), oanda_practice: down.clone(), oanda_live: down });
        } else {
            f::set_hosts(&st, fakes.hosts());
        }
        common::write_feeds(&st, Some(&s["feeds"]));
        for (i, (call, want)) in s["calls"].as_array().unwrap().iter().zip(s["results"].as_array().unwrap()).enumerate() {
            let a = &call["args"];
            let arg = |k: usize| a[k].as_str().map(String::from).unwrap_or_else(|| qt_engine::jsval::to_string(Some(&a[k])));
            let candles = |r: qt_engine::Result<Vec<qt_engine::series::Candle>>| match r {
                Ok(c) => json!({ "ok": qt_engine::series::candles_value(&c) }),
                Err(e) => err(&e),
            };
            let got = match call["fn"].as_str().unwrap() {
                "alpacaCandles" => candles(f::alpaca_candles(&st, &arg(0), &arg(1), a[2].as_f64().unwrap()).await),
                "polygonCandles" => candles(f::polygon_candles(&st, &arg(0), &arg(1), a[2].as_f64().unwrap()).await),
                "polygonFuturesCandles" => candles(f::polygon_futures_candles(&st, &arg(0), &arg(1), a[2].as_f64().unwrap()).await),
                "oandaCandles" => candles(f::oanda_candles(&st, &arg(0), &arg(1), a[2].as_f64().unwrap()).await),
                "probe" => {
                    let p = f::probes(&st).into_iter().find(|p| p.0 == arg(0)).expect("a probe by that name");
                    match p.1.await {
                        Ok(()) => json!({ "ok": true }),
                        Err(e) => err(&e),
                    }
                }
                "chains" => {
                    let names = |c: qt_engine::providers::Chain| c.into_iter().map(|l| l.0).collect::<Vec<_>>();
                    json!({ "ok": {
                        "stock": names(f::stock_chain(&st, &arg(0), "5m", 10.0)),
                        "futures": names(f::futures_chain(&st, &arg(1), "5m", 10.0)),
                        "fx": names(f::fx_chain(&st, &arg(2), "5m", 10.0)),
                        "configured": f::configured(&st),
                        "alpacaName": f::alpaca_name(&st),
                    }})
                }
                other => panic!("unknown call {other}"),
            };
            let (g, w) = (jsjson::stringify(&got), jsjson::stringify(&browser(want)));
            assert!(g == w, "{name} call {i}\n  rust: {}\n  node: {}", &g[..g.len().min(800)], &w[..w.len().min(800)]);
        }
        if s.get("down").is_none() {
            let calls = fakes.calls();
            let want = s["requests"].as_array().unwrap();
            assert_eq!(calls.len(), want.len(), "{name}: number of requests\n  rust: {:?}", calls.iter().map(|c| &c.url).collect::<Vec<_>>());
            for (c, w) in calls.iter().zip(want) {
                assert_eq!(c.host, w["host"].as_str().unwrap(), "{name}");
                assert_eq!(c.url, w["url"].as_str().unwrap(), "{name}");
                for (k, v) in w["headers"].as_object().unwrap() {
                    assert_eq!(c.header(k), v.as_str(), "{name}: header {k}");
                }
            }
        }
    }
}
