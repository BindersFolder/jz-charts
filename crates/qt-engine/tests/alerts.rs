//! Alerts against the ORIGINAL: `tests/vectors/alerts/node.json` is what reference/lib/alerts.js
//! did for the same script (tests/gen/alerts-vectors.mjs): the webhook requests a local fake server
//! received, validation errors, the log, the list and the files it wrote. The engine runs the same
//! script here and must match after ids and timestamps are normalised.
//!
//! Webhook hosts are under `.invalid` (never resolvable on the internet); the engine's webhook
//! client resolves them to the local fake, so nothing leaves the machine.

use bytes::Bytes;
use qt_engine::{alerts, AppState, Config};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference"))
}

fn vectors() -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/alerts/node.json");
    qt_engine::jsjson::parse(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("qt-alerts-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Every uuid becomes `<id N>` (N by first appearance) and every ISO time `<time>`.
fn norm(text: &str) -> String {
    let uuid = regex::Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}").unwrap();
    let time = regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z").unwrap();
    let mut seen: Vec<String> = vec![];
    let t = uuid.replace_all(text, |c: &regex::Captures| {
        let s = c[0].to_string();
        let n = seen.iter().position(|x| *x == s).unwrap_or_else(|| {
            seen.push(s);
            seen.len() - 1
        });
        format!("<id {n}>")
    });
    time.replace_all(&t, "<time>").into_owned()
}

fn norm_json(v: &Value) -> String {
    norm(&qt_engine::jsjson::stringify(v))
}

type Got = Arc<Mutex<Vec<Value>>>;

/// A webhook receiver: records each request as `{ method, url, contentType, body }` (as the Node
/// generator's does); answers 500 for paths with `/fail`, else 200.
async fn fake_receiver() -> (SocketAddr, Got) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let got: Got = Default::default();
    let g = got.clone();
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else { return };
            let g = g.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let g = g.clone();
                    async move {
                        let h = |n: &str| req.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                        let (host, ct) = (h("host"), h("content-type"));
                        let path = req.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
                        let method = req.method().to_string();
                        let body = http_body_util::BodyExt::collect(req.into_body()).await.unwrap().to_bytes();
                        g.lock().unwrap().push(json!({
                            "method": method, "url": format!("http://{host}{path}"), "contentType": ct,
                            "body": String::from_utf8_lossy(&body),
                        }));
                        let status = if format!("/{host}{path}").contains("/fail") { 500 } else { 200 };
                        Ok::<_, Infallible>(hyper::Response::builder().status(status).body(http_body_util::Full::new(Bytes::from("ok"))).unwrap())
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(s), svc).await;
            });
        }
    });
    (addr, got)
}

async fn closed_port() -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap()
}

/// A state over `scratch` whose data folder is seeded with `files` (name -> text).
async fn state_with(scratch: &PathBuf, files: &[(&str, String)]) -> AppState {
    let cfg = Config::isolated(reference(), scratch);
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    for (name, text) in files {
        std::fs::write(cfg.data_dir.join(format!("{name}.json")), text).unwrap();
    }
    qt_engine::state(cfg).await.unwrap()
}

fn err_shape(e: &qt_engine::AppError) -> Value {
    json!({ "status": if e.status == 0 { Value::Null } else { json!(e.http_status()) }, "message": e.message })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_requests_log_list_and_files_as_the_original() {
    let v = vectors();
    let scratch = temp("script");
    let pretty = qt_engine::jsjson::stringify_pretty;
    let st = state_with(&scratch, &[("alerts", pretty(&v["seed"]["alerts"])), ("state", pretty(&v["seed"]["state"]))]).await;

    let (fake, got) = fake_receiver().await;
    let closed = closed_port().await;
    let mut client = reqwest::Client::builder();
    for h in ["discord.invalid", "hooks.slack.com.invalid", "api.telegram.org.invalid", "example.invalid", "fail.invalid"] {
        client = client.resolve(h, fake);
    }
    st.alerts.set_webhook_client(client.resolve("refused.invalid", closed).build().unwrap());

    let mut ids = std::collections::HashMap::new();
    for pair in v["adds"].as_array().unwrap() {
        let a = alerts::add(&st, pair[1].clone()).await.unwrap_or_else(|e| panic!("add {}: {}", pair[0], e.message));
        ids.insert(pair[0].as_str().unwrap().to_string(), a["id"].as_str().unwrap().to_string());
    }
    for b in v["badAdds"].as_array().unwrap() {
        let e = alerts::add(&st, b["input"].clone()).await.unwrap_err();
        assert_eq!(err_shape(&e), json!({ "status": b["status"], "message": b["message"] }), "add {}", b["input"]);
    }
    let id_of = |n: &str| ids.get(n).cloned().unwrap_or_else(|| n.to_string());
    for p in v["patches"].as_array().unwrap() {
        let r = alerts::update(&st, &id_of(p["target"].as_str().unwrap()), p["patch"].clone()).await.unwrap();
        assert_eq!(norm_json(&r), norm_json(&p["ok"]), "patch {}", p["target"]);
    }
    for p in v["badPatches"].as_array().unwrap() {
        let e = alerts::update(&st, &id_of(p["target"].as_str().unwrap()), p["patch"].clone()).await.unwrap_err();
        assert_eq!(err_shape(&e), json!({ "status": p["status"], "message": p["message"] }), "patch {}", p["patch"]);
    }
    alerts::remove(&st, &ids["removed"]).unwrap();
    alerts::remove(&st, "not-an-id").unwrap();

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let stream = st.events.stream(stop_rx);
    let collected = tokio::spawn(async move {
        use futures_util::StreamExt;
        stream.collect::<Vec<Bytes>>().await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    alerts::evaluate(&st).await.unwrap();
    assert_eq!(norm_json(&alerts::list(&st).unwrap()), norm_json(&v["afterFirst"]["list"]), "list after the first check");
    assert_eq!(norm_json(&alerts::history(&st).unwrap()), norm_json(&v["afterFirst"]["log"]), "log after the first check");
    alerts::evaluate(&st).await.unwrap();
    assert_eq!(norm_json(&alerts::list(&st).unwrap()), norm_json(&v["list"]), "list");
    assert_eq!(norm_json(&alerts::history(&st).unwrap()), norm_json(&v["log"]), "log");

    // Webhook requests, bodies byte for byte (after normalising ids and times).
    let got = got.lock().unwrap().clone();
    let want = v["requests"].as_array().unwrap();
    assert_eq!(got.len(), want.len(), "{got:#?}");
    for (g, w) in got.iter().zip(want) {
        assert_eq!(g["method"], w["method"]);
        assert_eq!(g["url"], w["url"]);
        assert_eq!(g["contentType"], w["contentType"]);
        assert_eq!(norm(g["body"].as_str().unwrap()), norm(w["body"].as_str().unwrap()), "body for {}", w["url"]);
    }

    // The files, byte for byte.
    for name in ["alerts", "alert-log"] {
        let text = std::fs::read_to_string(st.store.path(name)).unwrap();
        assert_eq!(norm(&text), norm(v["files"][name].as_str().unwrap()), "{name}.json");
    }

    // The browser got each fired event, as `event: alert`.
    stop_tx.send(true).unwrap();
    let chunks = tokio::time::timeout(Duration::from_secs(5), collected).await.unwrap().unwrap();
    let sent: Vec<Value> = chunks
        .iter()
        .filter_map(|b| std::str::from_utf8(b).unwrap().strip_prefix("event: alert\ndata: ").map(|d| qt_engine::jsjson::parse(d.trim_end()).unwrap()))
        .collect();
    assert_eq!(norm_json(&Value::Array(sent)), norm_json(&v["events"]), "events");
    std::fs::remove_dir_all(scratch).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_data_folder_written_by_the_original_loads_and_saves_the_same() {
    let v = vectors();
    let scratch = temp("load");
    let files = &v["files"];
    let alerts_text = files["alerts"].as_str().unwrap().to_string();
    let log_text = files["alert-log"].as_str().unwrap().to_string();
    let st = state_with(&scratch, &[("alerts", alerts_text.clone()), ("alert-log", log_text.clone()), ("state", qt_engine::jsjson::stringify_pretty(&v["seed"]["state"]))]).await;
    assert_eq!(qt_engine::jsjson::stringify_pretty(&alerts::list(&st).unwrap()), alerts_text);
    assert_eq!(qt_engine::jsjson::stringify_pretty(&alerts::history(&st).unwrap()), log_text);
    assert_eq!(alerts::active_count(&st), v["list"].as_array().unwrap().iter().filter(|a| a["active"] == json!(true)).count());
    // Saving unchanged gives the same bytes back.
    alerts::remove(&st, "no-such-id").unwrap();
    assert_eq!(std::fs::read_to_string(st.store.path("alerts")).unwrap(), alerts_text);
    // Another check fires nothing new (once / once-per-bar state survived the trip).
    alerts::evaluate(&st).await.unwrap();
    assert_eq!(alerts::history(&st).unwrap().as_array().unwrap().len(), v["log"].as_array().unwrap().len());
    std::fs::remove_dir_all(scratch).unwrap();
}

fn log_len(st: &AppState) -> usize {
    alerts::history(st).unwrap().as_array().unwrap().len()
}

async fn add_btc(st: &AppState, trigger: &str) -> String {
    let a = alerts::add(st, json!({ "symbol": "BINANCE:BTCUSDT", "tf": "1D", "left": "close", "op": ">", "right": 1, "trigger": trigger }))
        .await
        .unwrap();
    a["id"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_loop_fires_once_per_bar_and_stops() {
    let scratch = temp("loop");
    let st = state_with(&scratch, &[]).await;
    let per_bar = add_btc(&st, "oncePerBar").await;
    alerts::start_with(&st, Duration::from_millis(50), Duration::from_millis(100));
    alerts::start_with(&st, Duration::from_millis(1), Duration::from_millis(1)); // already running: no second loop
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(log_len(&st), 1, "once per bar across several checks");
    let once = add_btc(&st, "once").await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(log_len(&st), 2, "a new alert fires without a manual check");
    let list = alerts::list(&st).unwrap();
    let get = |id: &str| list.as_array().unwrap().iter().find(|a| a["id"] == json!(id)).unwrap().clone();
    assert_eq!(get(&once)["active"], json!(false));
    assert_eq!(get(&per_bar)["active"], json!(true));
    assert_eq!(get(&per_bar)["fired"], json!(1));

    alerts::stop(&st);
    add_btc(&st, "once").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(log_len(&st), 2, "stopped: no checks");
    alerts::start_with(&st, Duration::from_millis(10), Duration::from_millis(100));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(log_len(&st), 3, "started again");

    st.shutdown.trigger();
    tokio::time::sleep(Duration::from_millis(100)).await;
    add_btc(&st, "once").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(log_len(&st), 3, "the loop ends with the server");
    std::fs::remove_dir_all(scratch).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn overlapping_checks_share_one_pass() {
    let scratch = temp("overlap");
    let st = state_with(&scratch, &[]).await;
    add_btc(&st, "once").await;
    let runs: Vec<_> = (0..8).map(|_| {
        let st = st.clone();
        tokio::spawn(async move { alerts::evaluate(&st).await })
    }).collect();
    for r in runs {
        r.await.unwrap().unwrap();
    }
    assert_eq!(log_len(&st), 1);
    std::fs::remove_dir_all(scratch).unwrap();
}
