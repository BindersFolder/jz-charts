//! reference/test/ptq.test.js, ported: translation to PTQ's composer format, and the server routes
//! against a fake PTQ (never a real one: every state here points at a local fake or a closed port).

mod support;

use qt_engine::{jsjson, ptq, AppState};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{Reply, Seen};

async fn example(st: &AppState, name: &str) -> Value {
    let src = "(lib, name) => JSON.stringify(lib.backtest.EXAMPLE_STRATEGIES[name])";
    jsjson::parse(&st.js.snippet(src, vec![name.into()], Duration::from_secs(5)).await.unwrap()).unwrap()
}

/// The fake PTQ of ptq.test.js: records every request, keeps the kill switch's state.
struct World {
    _scratch: support::Temp,
    _home: support::Temp,
    st: AppState,
    fake: support::Fake,
    kill: Arc<Mutex<bool>>,
    server: Option<qt_engine::Running>,
}

impl World {
    async fn new() -> World {
        let scratch = support::Temp::new("ptq-test");
        let st = support::state(&scratch).await;
        let kill = Arc::new(Mutex::new(false));
        let k = kill.clone();
        let fake = support::fake(move |q: &Seen| {
            let body: Option<Value> = (!q.body.is_empty()).then(|| serde_json::from_slice(&q.body).unwrap());
            let send = |code: u16, v: Value| Reply::json(code, jsjson::stringify(&v));
            let p = q.path();
            match p {
                "/api/health" => send(200, json!({ "ok": true, "version": "9.9.9", "engine": "real" })),
                "/api/markets" => send(200, json!({ "items": [{ "id": "BITGET:SPOT:BTCUSDT", "history": { "status": "available" } }, { "id": "YAHOO:STOCKS:AAPL", "history": { "status": "available" } }] })),
                "/api/strategies" if q.method == "POST" => send(200, body.unwrap()),
                "/api/backtest/run" => send(200, json!({ "id": "bt_1", "provenance": "real-engine", "metrics": { "netReturnPct": 4.2, "sharpe": 0.6, "trades": 30, "maxDrawdownPct": 5 } })),
                "/api/backtest/bt_1/validate" => send(200, json!({ "verdict": "block", "pboPct": 71, "deflatedSharpe": 0.5, "gates": [{ "key": "pbo", "label": "Overfitting (PBO)", "value": "71%", "pass": false }] })),
                "/api/portfolio" => send(200, json!({ "connected": false, "positions": [], "message": "No broker connected" })),
                "/api/execution/strategy-arms" => send(200, json!([])),
                "/api/autopilot" => send(200, json!({ "running": true })),
                "/api/journal" => send(200, json!([])),
                "/api/execution/kill-switch" if q.method == "POST" => {
                    let e = body.unwrap()["engaged"].as_bool().unwrap();
                    *k.lock().unwrap() = e;
                    send(200, json!({ "engaged": e }))
                }
                "/api/execution/kill-switch" => send(200, json!({ "engaged": *k.lock().unwrap() })),
                _ if regex::Regex::new(r"/api/execution/strategy-arms/.+/disarm$").unwrap().is_match(p) => send(200, json!({ "ok": true })),
                _ => send(404, json!({ "error": "not in fake" })),
            }
        })
        .await;
        let home = support::Temp::new("ptq-home");
        std::fs::write(
            home.0.join("license.json"),
            jsjson::stringify(&json!({ "key": "TOS-x", "lease": "lease-token", "exp": qt_engine::jsval::now_ms() + 3600e3 })),
        )
        .unwrap();
        st.ptq.set_homes(Some(vec![home.0.clone()]));
        st.ptq.set_url(Some(&fake.url()));
        World { _scratch: scratch, _home: home, st, fake, kill, server: None }
    }

    async fn base(&mut self) -> String {
        if self.server.is_none() {
            self.server = Some(qt_engine::serve(self.st.clone()).await.unwrap());
        }
        format!("http://127.0.0.1:{}", self.server.as_ref().unwrap().port)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if let Some(s) = &self.server {
            s.shutdown.trigger();
        }
    }
}

fn post(url: String) -> reqwest::RequestBuilder {
    reqwest::Client::new().post(url).header("x-qt", "1").header("Content-Type", "application/json")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_ema_cross_example_becomes_a_ptq_composer_manifest() {
    let w = World::new().await;
    let s = example(&w.st, "EMA cross (9/21)").await;
    let t = ptq::translate(&w.st, Some(&s), Some(&json!("1D")), Some(&json!("EMA"))).await.unwrap();
    assert_eq!(t.problems, Vec::<String>::new());
    assert_eq!(t.manifest["entryLogic"], "composed");
    assert_eq!(t.manifest["signalTimeframe"], "1d");
    assert_eq!(
        jsjson::stringify(&t.manifest["composed"]["entry"]["conditions"][0]),
        jsjson::stringify(&json!({ "kind": "comparison", "left": { "indicator": "ema", "params": { "length": 9 } }, "op": "crosses_above", "right": { "indicator": "ema", "params": { "length": 21 } } }))
    );
    assert_eq!(t.manifest["composed"]["exit"]["conditions"][0]["op"], "crosses_below");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn macd_bollinger_and_constants_map_to_the_right_ptq_terms() {
    let w = World::new().await;
    let term = |v: Value| jsjson::stringify(&v["term"]);
    let t = ptq::to_term(&w.st, Some(&json!("macd.signal")), Some(&json!({ "macd": { "id": "macd" } }))).await.unwrap();
    assert_eq!(term(t), jsjson::stringify(&json!({ "indicator": "macd_signal", "params": { "fast": 12, "slow": 26, "signal": 9 } })));
    let t = ptq::to_term(&w.st, Some(&json!("bb.upper")), Some(&json!({ "bb": { "id": "bb", "params": { "length": 20, "mult": 2 } } }))).await.unwrap();
    assert_eq!(term(t), jsjson::stringify(&json!({ "indicator": "bb_upper", "params": { "length": 20, "mult": 2 } })));
    assert_eq!(term(ptq::to_term(&w.st, Some(&json!(30)), None).await.unwrap()), r#"{"indicator":"constant","value":30}"#);
    assert_eq!(term(ptq::to_term(&w.st, Some(&json!("close")), None).await.unwrap()), r#"{"indicator":"close"}"#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anything_ptq_cannot_evaluate_is_refused_with_a_reason_never_approximated() {
    let w = World::new().await;
    let st = &w.st;
    let t = ptq::translate(st, Some(&example(st, "Supertrend follow").await), Some(&json!("1D")), None).await.unwrap();
    assert!(t.problems.iter().any(|p| p.contains("Supertrend isn't in PTQ's strategy builder")), "{:?}", t.problems);
    let t = ptq::translate(st, Some(&example(st, "EMA cross (9/21)").await), Some(&json!("7m")), None).await.unwrap();
    assert!(t.problems.iter().any(|p| p.contains("PTQ tests on")));
    assert!(ptq::to_term(st, Some(&json!("hl2")), None).await.unwrap().get("error").is_some());
    let fast = json!({ "fast": { "id": "ema", "params": { "length": 900 } } });
    assert!(ptq::to_term(st, Some(&json!("fast")), Some(&fast)).await.unwrap().get("error").is_some(), "out of PTQ bounds");
    let crosses = json!({ "indicators": {}, "entryLong": [{ "left": "close", "op": "crosses", "right": 10 }] });
    assert!(!ptq::translate(st, Some(&crosses), Some(&json!("1D")), None).await.unwrap().problems.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stop_loss_pct_is_not_sent() {
    let w = World::new().await;
    let s = example(&w.st, "RSI mean reversion (30/55)").await;
    let t = ptq::translate(&w.st, Some(&s), Some(&json!("1D")), None).await.unwrap();
    assert!(t.manifest["risk"].get("stopPct").is_none());
    assert!(t.notes.iter().any(|n| n.contains("stop-loss %")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_reports_the_connection_and_the_lease_is_forwarded() {
    let mut w = World::new().await;
    let base = w.base().await;
    let s: Value = reqwest::get(format!("{base}/api/ptq/status")).await.unwrap().json().await.unwrap();
    assert_eq!(s["connected"], true);
    assert_eq!(s["licensed"], true);
    let seen = w.fake.requests();
    assert_eq!(seen.iter().find(|r| r.target == "/api/health").unwrap().header("authorization"), Some("Bearer lease-token"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_creates_the_strategy_backtests_it_and_validates_it_in_ptq() {
    let mut w = World::new().await;
    let base = w.base().await;
    let body = json!({ "strategy": example(&w.st, "EMA cross (9/21)").await, "symbol": "BINANCE:BTCUSDT", "tf": "1D", "name": "EMA" });
    let r: Value = post(format!("{base}/api/ptq/check")).body(jsjson::stringify(&body)).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["validation"]["verdict"], "block");
    assert_eq!(r["instrument"], "BITGET:SPOT:BTCUSDT");
    let seen = w.fake.requests();
    let created = seen.iter().find(|x| x.target == "/api/strategies" && x.method == "POST").unwrap();
    let created: Value = serde_json::from_slice(&created.body).unwrap();
    assert_eq!(created["instrument"], "BITGET:SPOT:BTCUSDT");
    let id = qt_engine::jsval::encode_uri_component(created["id"].as_str().unwrap());
    assert!(r["links"]["strategy"].as_str().unwrap().contains(&id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_untranslatable_strategy_answers_422_with_the_reasons() {
    let mut w = World::new().await;
    let base = w.base().await;
    let body = json!({ "strategy": example(&w.st, "Supertrend follow").await, "symbol": "BINANCE:BTCUSDT", "tf": "1D" });
    let res = post(format!("{base}/api/ptq/check")).body(jsjson::stringify(&body)).send().await.unwrap();
    assert_eq!(res.status(), 422);
    let j: Value = res.json().await.unwrap();
    assert!(!j["problems"].as_array().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_terminal_can_only_engage_ptqs_stop_never_release_it() {
    let mut w = World::new().await;
    let base = w.base().await;
    post(format!("{base}/api/ptq/kill-switch")).body(r#"{"engaged":false}"#).send().await.unwrap();
    assert!(*w.kill.lock().unwrap());
    let no_header = reqwest::Client::new().post(format!("{base}/api/ptq/kill-switch")).send().await.unwrap();
    assert_eq!(no_header.status(), 403);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn there_is_no_route_to_arm_a_strategy_or_place_an_order() {
    let mut w = World::new().await;
    let base = w.base().await;
    for p in ["/api/ptq/arm", "/api/ptq/strategies/x/arm", "/api/ptq/execution/submit", "/api/ptq/order"] {
        let res = post(format!("{base}{p}")).body("{}").send().await.unwrap();
        assert_eq!(res.status(), 404, "{p}");
    }
    let arm = regex::Regex::new("arm$|submit").unwrap();
    assert!(!w.fake.requests().iter().any(|r| arm.is_match(&r.target) && !r.target.contains("disarm")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overview_gathers_portfolio_arms_autopilot_stop_and_journal() {
    let mut w = World::new().await;
    let base = w.base().await;
    let o: Value = reqwest::get(format!("{base}/api/ptq/overview")).await.unwrap().json().await.unwrap();
    assert_eq!(o["autopilot"]["running"], true);
    assert!(o["arms"].is_array());
    assert_eq!(o["portfolio"]["connected"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_ptq_not_running_status_says_so_plainly() {
    let w = World::new().await;
    // A port nothing listens on (the reference uses the discard port, 9).
    w.st.ptq.set_url(Some(&format!("http://127.0.0.1:{}", support::closed_port().await)));
    let s = ptq::status(&w.st).await.unwrap();
    assert_eq!(s["connected"], false);
    assert!(s["reason"].as_str().unwrap().contains("ptq serve"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn either_or_exits_go_to_ptq_as_an_or_group_and_the_time_exit_as_whole_hours() {
    let w = World::new().await;
    let st = &w.st;
    let mut s = example(st, "EMA cross (9/21)").await;
    s["exitLong"] = json!([{ "left": "fast", "op": "crossesBelow", "right": "slow" }, { "left": "close", "op": "<", "right": "slow" }]);
    s["exitMatch"] = json!("any");
    s["maxBarsInTrade"] = json!(10);
    let h = ptq::translate(st, Some(&s), Some(&json!("1h")), None).await.unwrap();
    assert_eq!(h.manifest["composed"]["exit"]["op"], "OR");
    assert_eq!(h.manifest["maxHoldingHours"].as_f64(), Some(10.0));
    let q = ptq::translate(st, Some(&s), Some(&json!("15m")), None).await.unwrap();
    assert_eq!(q.manifest["maxHoldingHours"].as_f64(), Some(3.0));
    assert!(q.notes.iter().any(|n| n.contains("3 hours")));
    let ema = example(st, "EMA cross (9/21)").await;
    let t = ptq::translate(st, Some(&ema), Some(&json!("1h")), None).await.unwrap();
    assert_eq!(t.manifest["composed"]["exit"]["op"], "AND");
    assert_eq!(t.manifest["maxHoldingHours"].as_f64(), Some(0.0));
}
