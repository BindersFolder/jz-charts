//! PTQ request-level parity with the original: every scenario in tests/vectors/ptq/scenarios.json
//! is run against the Rust module and a recording fake PTQ, and what it sent (method, target,
//! authorization, content-type, content-length, body) and returned (JSON text, or the error's message, status, code,
//! problems and notes) must equal what reference/lib/ptq.js did in tests/vectors/ptq/node.json
//! (made by tests/gen/ptq-parity.mjs). Requests made at once (overview) are compared as a set.
//! `QT_PTQ_SKIP_SLOW=1` skips the scenario that waits out the 20 s timeout.

mod support;

use qt_engine::{jsjson, ptq, AppState};
use regex::Regex;
use serde_json::{json, Value};
use std::time::Duration;
use support::{Reply, Seen};

fn load(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(support::vectors().join("ptq").join(name)).unwrap()).unwrap()
}

/// The reply the scenario's routes give for one request (same rules as the Node fake).
fn route(routes: &[Value], s: &Seen) -> Reply {
    let p = s.path().to_string();
    let hit = routes.iter().find(|r| {
        r.get("method").and_then(Value::as_str).is_none_or(|m| m == s.method)
            && r.get("path").and_then(Value::as_str).is_none_or(|x| x == p)
            && r.get("pathRe").and_then(Value::as_str).is_none_or(|re| Regex::new(re).unwrap().is_match(&p))
    });
    let Some(r) = hit else { return Reply::json(404, r#"{"error":"not in fake"}"#) };
    let text = if r.get("echo").and_then(Value::as_bool) == Some(true) {
        String::from_utf8_lossy(&s.body).into_owned()
    } else if let Some(t) = r.get("text").and_then(Value::as_str) {
        t.to_string()
    } else {
        jsjson::stringify(&r["json"])
    };
    let mut reply = Reply::json(r.get("status").and_then(Value::as_u64).unwrap_or(200) as u16, text);
    if let Some(Value::Object(h)) = r.get("headers") {
        for (k, v) in h {
            reply.headers.retain(|(x, _)| !x.eq_ignore_ascii_case(k));
            reply.headers.push((k.clone(), v.as_str().unwrap().to_string()));
        }
    }
    reply.delay_ms = r.get("delayMs").and_then(Value::as_u64).unwrap_or(0);
    reply.stall_ms = r.get("stallMs").and_then(Value::as_u64).unwrap_or(0);
    reply
}

fn file_text(c: &Value) -> String {
    match c.get("$raw") {
        Some(Value::String(s)) if c.as_object().is_some_and(|o| o.len() == 1) => s.clone(),
        _ => jsjson::stringify(c),
    }
}

/// `{"$example": name}` -> EXAMPLE_STRATEGIES[name], from the reference's own backtest.js.
async fn examples(st: &AppState, v: &Value) -> Value {
    match v {
        Value::Array(a) => {
            let mut out = Vec::new();
            for x in a {
                out.push(Box::pin(examples(st, x)).await);
            }
            Value::Array(out)
        }
        Value::Object(m) if m.contains_key("$example") => {
            let src = "(lib, name) => JSON.stringify(lib.backtest.EXAMPLE_STRATEGIES[name])";
            let t = st.js.snippet(src, vec![m["$example"].as_str().unwrap().into()], Duration::from_secs(5)).await.unwrap();
            jsjson::parse(&t).unwrap()
        }
        Value::Object(m) => {
            let mut out = serde_json::Map::new();
            for (k, x) in m {
                out.insert(k.clone(), Box::pin(examples(st, x)).await);
            }
            Value::Object(out)
        }
        v => v.clone(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ptq_requests_and_answers_match_the_original() {
    let sc = load("scenarios.json");
    let node = load("node.json");
    let node = node.as_array().unwrap();
    let scenarios = sc["scenarios"].as_array().unwrap();
    assert_eq!(node.len(), scenarios.len(), "node.json is stale: rerun tests/gen/ptq-parity.mjs");
    let skip_slow = std::env::var("QT_PTQ_SKIP_SLOW").as_deref() == Ok("1");
    let scratch = support::Temp::new("ptq-parity");
    let st = support::state(&scratch).await;
    let id_mask = Regex::new("strat_qt_[0-9a-f]{10}").unwrap();
    let mut checked = 0;
    let mut failures = Vec::new();
    for (i, s) in scenarios.iter().enumerate() {
        let name = s["name"].as_str().unwrap();
        let want = &node[i];
        assert_eq!(want["name"], s["name"]);
        if skip_slow && s.get("slow").is_some() {
            continue;
        }
        // Licence files, as the Node run lays them out.
        let dir = support::Temp::new("ptq-sc");
        let (ptqhome, home) = (dir.0.join("ptqhome"), dir.0.join("home"));
        for d in [ptqhome.clone(), home.join(".ptq"), home.join(".trading-os")] {
            std::fs::create_dir_all(d).unwrap();
        }
        let files = s.get("files").unwrap_or(&sc["defaultFiles"]);
        for (where_, content) in files.as_object().unwrap() {
            let d = if where_ == "ptqhome" { ptqhome.clone() } else { home.join(&where_[5..]) };
            std::fs::write(d.join("license.json"), file_text(content)).unwrap();
        }
        st.ptq.set_homes(Some(vec![ptqhome.clone(), home.join(".ptq"), home.join(".trading-os")]));

        let mut routes: Vec<Value> = s.get("routes").and_then(Value::as_array).cloned().unwrap_or_default();
        if let Some(p) = s.get("use").and_then(Value::as_str) {
            routes.extend(sc["presets"][p].as_array().unwrap().iter().cloned());
        }
        let fake = if s.get("ptq").and_then(Value::as_str) == Some("absent") {
            None
        } else {
            Some(support::fake(move |q| route(&routes, q)).await)
        };
        let base = match &fake {
            Some(f) => f.url(),
            None => format!("http://127.0.0.1:{}", support::closed_port().await),
        };
        st.ptq.set_url(Some(&format!("{base}{}", s.get("urlSuffix").and_then(Value::as_str).unwrap_or(""))));
        assert!(st.ptq.url().starts_with(&base), "never anything but the fake");

        let call = &s["call"];
        let r = match call.as_str() {
            Some("status") => ptq::status(&st).await,
            Some("overview") => ptq::overview(&st).await,
            Some("kill") => ptq::engage_kill_switch(&st).await,
            _ if call.get("disarm").is_some() => ptq::disarm(&st, call["disarm"].as_str().unwrap()).await,
            _ => ptq::check(&st, examples(&st, &call["check"]).await).await,
        };
        let mask = |t: &str| id_mask.replace_all(&t.replace(&base, "PTQ_URL"), "strat_qt_ID").into_owned();
        let mut got = json!({ "name": name });
        match r {
            Ok(v) => got["result"] = json!(mask(&jsjson::stringify(&v))),
            Err(e) => {
                let d = e.details.clone().map(|d| *d).unwrap_or_default();
                got["error"] = json!({ "message": mask(&e.message), "status": e.status, "code": d.code, "problems": d.problems, "notes": d.notes });
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen = fake.as_ref().map(|f| f.requests()).unwrap_or_default();
        let reqs: Vec<Value> = seen
            .iter()
            .map(|q| {
                json!({
                    "method": q.method,
                    "target": mask(&q.target),
                    "authorization": q.header("authorization"),
                    "contentType": q.header("content-type"),
                    "contentLength": q.header("content-length"),
                    "body": mask(&String::from_utf8_lossy(&q.body)),
                })
            })
            .collect();
        got["requests"] = json!(reqs);
        let mut want = want.clone();
        if s.get("unordered").is_some() {
            for v in [&mut got, &mut want] {
                let mut a = v["requests"].as_array().unwrap().clone();
                a.sort_by_key(|x| x["target"].as_str().unwrap().to_string());
                v["requests"] = json!(a);
            }
        }
        if got != want {
            failures.push(format!("{name}\n  rust: {got}\n  node: {want}"));
        }
        checked += 1;
    }
    eprintln!("PTQ parity: {checked} scenarios compared, {} differ", failures.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
