//! Server-side alerts (reference/lib/alerts.js): conditions in the strategy tester's format,
//! checked every 15 s while the app runs, firing to the browser (server-sent events), a log and
//! optional webhooks.
//!
//! The router calls:
//! * `GET /api/alerts` -> `list(st)`; `POST /api/alerts` -> `add(st, body)` (body is a JSON object)
//! * `GET /api/alerts/log` (any method) -> `history(st)`
//! * `POST /api/alerts/check` -> `evaluate(st)` then `{ ok: true }`
//! * `DELETE /api/alerts/<id>` -> `remove(st, id)` then `{ ok: true }`
//! * `PATCH /api/alerts/<id>` -> `update(st, id, body)` (404 `No such alert`)
//! * `/api/health` -> `active_count(st)`; the binary calls `start(st)` once after listening.
//!
//! How it mirrors the reference:
//! * Each alert is a shared, ordered JS-like object ([`obj::JsObj`] behind `Arc<Mutex<..>>`), as
//!   alerts.js shares one object between the list, a running check and a PATCH: a check that is
//!   waiting on candles or a webhook sees edits made meanwhile, and an alert deleted meanwhile is
//!   still finished but not saved. Saved files (`alerts.json`, `alert-log.json`) have the same
//!   names, key order and layout as the original's, so one data folder works with both.
//! * One evaluation at a time: `evaluate` hands every caller the same running pass (spawned, so a
//!   dropped request can't stop it half way).
//! * Conditions run in the original `conditionFn` through the JS host (`condition_check`,
//!   `condition_probe`).
//!
//! Errors: 400 for validation, 404 `No such alert`.

mod obj;
pub mod webhook;

use crate::error::{AppError, Result};
use crate::jsjson;
use crate::jsval::{self, truthy};
use crate::series::Candle;
use crate::state::AppState;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use obj::JsObj;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;

/// alerts.js `OPS`.
pub const OPS: [&str; 7] = [">", "<", ">=", "<=", "crossesAbove", "crossesBelow", "crosses"];
/// How many log entries are kept (`log.slice(0, 500)`).
pub const LOG_MAX: usize = 500;
/// `start()`: first check after 2 s, then 15 s after each check ends.
pub const FIRST_CHECK: Duration = Duration::from_secs(2);
pub const EVERY: Duration = Duration::from_secs(15);

static WEBHOOK: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(&format!(r"(?i)^https?://[^{}]+$", jsval::JS_WS_CLASS)).unwrap());

type SharedRun = Shared<BoxFuture<'static, Result<()>>>;

/// An item of the alerts file: an alert object, or (in a hand-edited file) anything else, which
/// is kept and saved as it is but never matched or checked.
#[derive(Clone)]
enum Entry {
    Obj(Arc<Mutex<JsObj>>),
    Other(Value),
}

impl Entry {
    fn from_value(v: Value) -> Entry {
        match v {
            Value::Object(m) => Entry::Obj(Arc::new(Mutex::new(obj::from_map(m)))),
            v => Entry::Other(v),
        }
    }
    fn to_value(&self) -> Value {
        match self {
            Entry::Obj(o) => obj::to_value(&lock(o)),
            Entry::Other(v) => v.clone(),
        }
    }
}

#[derive(Default)]
struct Data {
    alerts: Vec<Entry>,
    log: Vec<Value>,
}

/// In-memory alerts, the log, the running evaluation and the timer.
#[derive(Default)]
pub struct Alerts {
    data: Mutex<Data>,
    running: Mutex<Option<(u64, SharedRun)>>,
    gen: AtomicU64,
    timer: Mutex<Option<JoinHandle<()>>>,
    webhook_client: Mutex<Option<reqwest::Client>>,
}

impl std::fmt::Debug for Alerts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Alerts").field("count", &lock(&self.data).alerts.len()).finish()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Alerts {
    /// Loads `alerts.json` and `alert-log.json`, as alerts.js does when it is imported.
    pub fn new(_cfg: &crate::Config, store: &crate::store::Store) -> Alerts {
        let alerts = match store.read("alerts", json!([])) {
            Value::Array(a) => a.into_iter().map(Entry::from_value).collect(),
            _ => vec![],
        };
        let log = match store.read("alert-log", json!([])) {
            Value::Array(a) => a,
            _ => vec![],
        };
        Alerts { data: Mutex::new(Data { alerts, log }), ..Default::default() }
    }

    /// For tests: send webhooks with this client instead of the shared one (e.g. one whose DNS
    /// points the webhook hosts at a local fake server).
    pub fn set_webhook_client(&self, client: reqwest::Client) {
        *lock(&self.webhook_client) = Some(client);
    }
}

fn bad(m: impl Into<String>) -> AppError {
    AppError::bad_request(m)
}

/// `save()`: writes the current list.
fn save(st: &AppState) -> Result<()> {
    let d = lock(&st.alerts.data);
    let v = Value::Array(d.alerts.iter().map(Entry::to_value).collect());
    st.store.write("alerts", &v)?;
    Ok(())
}

/// `list()`: every alert.
pub fn list(st: &AppState) -> Result<Value> {
    Ok(Value::Array(lock(&st.alerts.data).alerts.iter().map(Entry::to_value).collect()))
}

/// How many alerts are active (`/api/health`'s `alerts`).
pub fn active_count(st: &AppState) -> usize {
    lock(&st.alerts.data)
        .alerts
        .iter()
        .filter(|e| matches!(e, Entry::Obj(o) if truthy(obj::get(&lock(o), "active"))))
        .count()
}

/// `history()`: the alert log, newest first.
pub fn history(st: &AppState) -> Result<Value> {
    Ok(Value::Array(lock(&st.alerts.data).log.clone()))
}

/// `conditionsOf(a)`: the conditions, or the single left/op/right of an older alert.
fn conditions_of(a: &JsObj) -> Vec<Value> {
    match obj::get(a, "conditions") {
        Some(Value::Array(c)) if !c.is_empty() => c.clone(),
        _ => {
            let mut m = Map::new();
            for k in ["left", "op", "right"] {
                if let Some(v) = obj::get(a, k) {
                    m.insert(k.into(), v.clone());
                }
            }
            vec![Value::Object(m)]
        }
    }
}

/// `validate(a)`.
async fn validate(st: &AppState, a: &JsObj) -> Result<()> {
    let w = obj::get(a, "watchlist");
    if w.is_some() && !matches!(w, Some(Value::String(s)) if !s.is_empty()) {
        return Err(bad("watchlist must be the name of one of your watchlists"));
    }
    if !truthy(w) && !matches!(obj::get(a, "symbol"), Some(Value::String(s)) if !s.is_empty()) {
        return Err(bad("An alert needs a symbol or a watchlist"));
    }
    if !truthy(w) && crate::history::is_recorded(&jsval::to_string(obj::get(a, "symbol"))) {
        return Err(bad("Alerts watch live prices, and this symbol is recorded history"));
    }
    let conds = conditions_of(a);
    if conds.len() > 5 {
        return Err(bad("An alert can have up to 5 conditions"));
    }
    let m = obj::get(a, "match");
    if truthy(m) && !matches!(m, Some(Value::String(s)) if s == "all" || s == "any") {
        return Err(bad(r#"match must be "all" or "any""#));
    }
    let hook = obj::get(a, "webhook");
    if truthy(hook) && !WEBHOOK.is_match(&jsval::to_string(hook)) {
        return Err(bad("Webhook must be an http(s) URL"));
    }
    let ind = obj::get(a, "indicators");
    let ind_json = if truthy(ind) { jsjson::stringify(ind.unwrap()) } else { "{}".into() };
    for c in &conds {
        if c.is_null() {
            return Err(AppError::internal("Cannot read properties of null (reading 'right')"));
        }
        let right = obj::prop(Some(c), "right");
        if matches!(&right, None | Some(Value::Null)) || right.as_ref() == Some(&json!("")) {
            return Err(bad("An alert needs something to compare against"));
        }
        let op = obj::prop(Some(c), "op");
        if !matches!(&op, Some(Value::String(s)) if OPS.contains(&s.as_str())) {
            return Err(bad(format!("Unknown operator \"{}\". Use one of {}", jsval::to_string(op.as_ref()), OPS.join(", "))));
        }
        st.maths.condition_probe(ind_json.clone(), jsjson::stringify(c)).await.map_err(|e| bad(e.message))?;
    }
    Ok(())
}

/// `add(input)`: validates, saves and returns the new alert.
pub async fn add(st: &AppState, input: Value) -> Result<Value> {
    if !matches!(input, Value::Object(_) | Value::Array(_)) {
        return Err(bad("Send the alert as a JSON object"));
    }
    let i = Some(&input);
    let first = obj::prop(obj::prop(i, "conditions").as_ref(), "0");
    let first = first.as_ref();
    let watchlist = obj::prop(i, "watchlist");
    let s = |x: &str| Some(json!(x));
    let mut a = JsObj::new();
    a.insert("id".into(), s(&uuid::Uuid::new_v4().to_string()));
    a.insert("symbol".into(), if truthy(watchlist.as_ref()) { s("") } else { obj::prop(i, "symbol") });
    a.insert("watchlist".into(), obj::or_else(watchlist, || None));
    a.insert("tf".into(), obj::or_else(obj::prop(i, "tf"), || s("1m")));
    a.insert("left".into(), obj::nullish_or(obj::prop(i, "left"), || obj::nullish_or(obj::prop(first, "left"), || s("close"))));
    a.insert("op".into(), obj::or_else(obj::prop(i, "op"), || obj::or_else(obj::prop(first, "op"), || s("crossesAbove"))));
    a.insert("right".into(), obj::nullish_or(obj::prop(i, "right"), || obj::prop(first, "right")));
    a.insert("conditions".into(), obj::prop(i, "conditions").filter(Value::is_array));
    a.insert("match".into(), obj::or_else(obj::prop(i, "match"), || s("all")));
    a.insert("indicators".into(), obj::or_else(obj::prop(i, "indicators"), || Some(json!({}))));
    a.insert("trigger".into(), obj::or_else(obj::prop(i, "trigger"), || s("once")));
    a.insert("webhook".into(), obj::or_else(obj::prop(i, "webhook"), || s("")));
    a.insert("message".into(), obj::or_else(obj::prop(i, "message"), || s("")));
    a.insert("active".into(), Some(json!(true)));
    a.insert("createdAt".into(), s(&jsval::iso_now()));
    a.insert("lastBar".into(), Some(Value::Null));
    a.insert("fired".into(), Some(json!(0)));
    validate(st, &a).await?;
    let out = obj::to_value(&a);
    lock(&st.alerts.data).alerts.push(Entry::Obj(Arc::new(Mutex::new(a))));
    save(st)?;
    Ok(out)
}

fn find(st: &AppState, id: &str) -> Option<Arc<Mutex<JsObj>>> {
    lock(&st.alerts.data).alerts.iter().find_map(|e| match e {
        Entry::Obj(o) if matches!(obj::get(&lock(o), "id"), Some(Value::String(x)) if x == id) => Some(o.clone()),
        _ => None,
    })
}

/// `update(id, patch)`: `validate({ ...a, ...patch })`, then `Object.assign(a, patch, { id })`.
pub async fn update(st: &AppState, id: &str, patch: Value) -> Result<Value> {
    let a = find(st, id).ok_or_else(|| AppError::not_found("No such alert"))?;
    let patch = match patch {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    let merged = {
        let mut m = lock(&a).clone();
        for (k, v) in &patch {
            obj::set(&mut m, k, v.clone());
        }
        m
    };
    validate(st, &merged).await?;
    {
        let mut o = lock(&a);
        for (k, v) in patch {
            // Object.assign sets "__proto__" through the setter: never an own key.
            if k != "__proto__" {
                obj::set(&mut o, &k, v);
            }
        }
        obj::set(&mut o, "id", json!(id));
    }
    save(st)?;
    let out = obj::to_value(&lock(&a));
    Ok(out)
}

/// `remove(id)`.
pub fn remove(st: &AppState, id: &str) -> Result<()> {
    lock(&st.alerts.data).alerts.retain(|e| match e {
        Entry::Obj(o) => !matches!(obj::get(&lock(o), "id"), Some(Value::String(x)) if x == id),
        Entry::Other(_) => true,
    });
    save(st)
}

/// `describe(a, symbol)`: the alert in words.
fn describe(a: &JsObj, symbol: Option<&Value>) -> String {
    let op_word = |op: &str| -> Option<&'static str> {
        Some(match op {
            ">" => "is above",
            "<" => "is below",
            ">=" => "is at or above",
            "<=" => "is at or below",
            "crossesAbove" => "crosses above",
            "crossesBelow" => "crosses below",
            "crosses" => "crosses",
            _ => return None,
        })
    };
    let name = |o: Option<Value>| -> String {
        if matches!(o, Some(Value::Object(_)) | Some(Value::Array(_))) && truthy(obj::prop(o.as_ref(), "line").as_ref()) {
            "your drawn line".into()
        } else {
            jsval::to_string(o.as_ref())
        }
    };
    let message = obj::get(a, "message");
    if truthy(message) {
        return if truthy(obj::get(a, "watchlist")) {
            format!("{}: {}", jsval::to_string(symbol), jsval::to_string(message))
        } else {
            jsval::to_string(message)
        };
    }
    let parts: Vec<String> = conditions_of(a)
        .iter()
        .map(|c| {
            let op = jsval::to_string(obj::prop(Some(c), "op").as_ref());
            let word = op_word(&op).map(String::from).unwrap_or(op);
            format!("{} {} {}", name(obj::prop(Some(c), "left")), word, name(obj::prop(Some(c), "right")))
        })
        .collect();
    let any = matches!(obj::get(a, "match"), Some(Value::String(s)) if s == "any");
    format!("{} {}: {}", jsval::to_string(symbol), jsval::to_string(obj::get(a, "tf")), parts.join(if any { " or " } else { " and " }))
}

/// `fire(a, bar, price, symbol)`. `symbol` is `None` for a single-symbol alert (`a.symbol`).
async fn fire(st: &AppState, a: &Arc<Mutex<JsObj>>, bar: &Candle, symbol: Option<Value>) {
    let (mut event, hook, text, payload) = {
        let mut o = lock(a);
        let symbol = symbol.or_else(|| obj::get(&o, "symbol").cloned());
        let text = format!("Alert: {} (price {})", describe(&o, symbol.as_ref()), jsjson::number_to_string(bar.close));
        let mut ev = Map::new();
        ev.insert("id".into(), json!(uuid::Uuid::new_v4().to_string()));
        for (k, v) in [("alertId", obj::get(&o, "id").cloned()), ("symbol", symbol), ("tf", obj::get(&o, "tf").cloned())] {
            if let Some(v) = v {
                ev.insert(k.into(), v);
            }
        }
        ev.insert("text".into(), json!(text));
        ev.insert("price".into(), obj::int_or_float(bar.close));
        ev.insert("barTime".into(), obj::int_or_float(bar.time));
        ev.insert("at".into(), json!(jsval::iso_now()));
        let fired = obj::plus_one(obj::get(&o, "fired"));
        obj::set(&mut o, "fired", fired);
        obj::set(&mut o, "lastFiredAt", ev["at"].clone());
        if matches!(obj::get(&o, "trigger"), Some(Value::String(t)) if t == "once") && !truthy(obj::get(&o, "watchlist")) {
            obj::set(&mut o, "active", json!(false));
        }
        let hook = obj::get(&o, "webhook");
        let hook = truthy(hook).then(|| jsval::to_string(hook));
        let payload = json!({ "alert": obj::to_value(&o), "event": Value::Object(ev.clone()) });
        (ev, hook, text, payload)
    };
    if let Some(url) = hook {
        let client = lock(&st.alerts.webhook_client).clone().unwrap_or_else(|| st.net.client().clone());
        let r = webhook::send(&client, &url, &text, payload).await;
        event.insert("webhook".into(), json!(match r {
            Ok(()) => "sent".to_string(),
            Err(m) => format!("failed: {m}"),
        }));
    }
    let event = Value::Object(event);
    {
        let mut d = lock(&st.alerts.data);
        d.log.insert(0, event.clone());
        d.log.truncate(LOG_MAX);
        let _ = st.store.write("alert-log", &Value::Array(d.log.clone()));
    }
    st.events.publish("alert", &event);
}

/// `evaluate()`: one check of every active alert (one at a time: a second call waits for, and
/// shares, the running one).
pub async fn evaluate(st: &AppState) -> Result<()> {
    let fut = {
        let mut r = lock(&st.alerts.running);
        match &*r {
            Some((_, f)) => f.clone(),
            None => {
                let gen = st.alerts.gen.fetch_add(1, Ordering::SeqCst);
                let st2 = st.clone();
                let job = tokio::spawn(async move {
                    let res = evaluate_once(&st2).await;
                    let mut r = lock(&st2.alerts.running);
                    if matches!(&*r, Some((g, _)) if *g == gen) {
                        *r = None;
                    }
                    res
                });
                let f: SharedRun = async move { job.await.unwrap_or_else(|e| Err(AppError::internal(e.to_string()))) }.boxed().shared();
                *r = Some((gen, f.clone()));
                f
            }
        }
    };
    fut.await
}

/// The JSON `conditionFn` gets for `a.indicators` (`"null"` stands for undefined too: the host
/// turns it into the default `{}`).
fn indicators_json(a: &JsObj) -> String {
    obj::get(a, "indicators").map(jsjson::stringify).unwrap_or_else(|| "null".into())
}

async fn make_only(st: &AppState, bars: &[Candle], bars_json: &str, ind: &str, conds: &str) -> std::result::Result<(), String> {
    st.maths.make_only(bars, bars_json, ind, conds).await.map_err(|e| e.message)
}

/// One alert on one symbol's bars: the body of evaluateOnce's inner loop. `Err` is `a.error`.
async fn check_one(st: &AppState, a: &Arc<Mutex<JsObj>>, symbol: &str, bars: &[Candle], bars_json: &str) -> std::result::Result<(), String> {
    let (ind, conds, any, trigger, watch) = {
        let o = lock(a);
        (
            indicators_json(&o),
            jsjson::stringify(&Value::Array(conditions_of(&o))),
            matches!(obj::get(&o, "match"), Some(Value::String(s)) if s == "any"),
            obj::get(&o, "trigger").and_then(|t| t.as_str().map(String::from)),
            truthy(obj::get(&o, "watchlist")),
        )
    };
    let i = if trigger.as_deref() == Some("oncePerBarClose") { bars.len() - 2 } else { bars.len() - 1 };
    let bar = &bars[i];
    let once = trigger.as_deref() == Some("once");
    let time = obj::int_or_float(bar.time);
    let test = || st.maths.condition_check(bars, bars_json, ind.clone(), conds.clone(), if any { "any" } else { "all" }, i as f64);
    // Errors from inside test(i) rather than from conditionFn's setup.
    let in_test = |e: &crate::js::JsError| e.kind == crate::js::JsErrorKind::Exception && e.message.starts_with("Unknown operator \"");

    if watch {
        let init = || {
            let mut o = lock(a);
            if !truthy(obj::get(&o, "lastBars")) {
                obj::set(&mut o, "lastBars", json!({}));
            }
        };
        // `once ? symbol in a.lastBars : a.lastBars[symbol] === bar.time`
        let skip = || -> std::result::Result<bool, String> {
            let o = lock(a);
            match obj::get(&o, "lastBars") {
                None => Ok(false),
                Some(v) if !truthy(Some(v)) => Ok(false),
                Some(Value::Object(m)) => Ok(if once { m.contains_key(symbol) } else { obj::strict_eq(m.get(symbol), Some(&time)) }),
                Some(v) if once => Err(format!("Cannot use 'in' operator to search for '{symbol}' in {}", jsval::to_string(Some(v)))),
                Some(v) => Ok(obj::strict_eq(obj::prop(Some(v), symbol).as_ref(), Some(&time))),
            }
        };
        if skip() != Ok(false) {
            make_only(st, bars, bars_json, &ind, &conds).await?;
            init();
            skip()?;
            return Ok(());
        }
        let pass = match test().await {
            Ok(p) => p,
            Err(e) => {
                if in_test(&e) {
                    init();
                }
                return Err(e.message);
            }
        };
        init();
        if !pass {
            return Ok(());
        }
        {
            let mut o = lock(a);
            if let Some(Some(Value::Object(m))) = o.get_mut("lastBars") {
                m.insert(symbol.to_string(), time);
            }
        }
        fire(st, a, bar, Some(json!(symbol))).await;
        return Ok(());
    }
    let skip = {
        let o = lock(a);
        !truthy(obj::get(&o, "active")) || (!once && obj::strict_eq(obj::get(&o, "lastBar"), Some(&time)))
    };
    if skip {
        return make_only(st, bars, bars_json, &ind, &conds).await;
    }
    if test().await.map_err(|e| e.message)? {
        obj::set(&mut lock(a), "lastBar", time);
        fire(st, a, bar, None).await;
    }
    Ok(())
}

async fn evaluate_once(st: &AppState) -> Result<()> {
    let active: Vec<Arc<Mutex<JsObj>>> = lock(&st.alerts.data)
        .alerts
        .iter()
        .filter_map(|e| match e {
            Entry::Obj(o) if truthy(obj::get(&lock(o), "active")) => Some(o.clone()),
            _ => None,
        })
        .collect();
    let state = st.store.read("state", json!({}));
    if state.is_null() {
        return Err(AppError::internal("Cannot read properties of null (reading 'watchlists')"));
    }
    let lists = obj::or_else(obj::prop(Some(&state), "watchlists"), || Some(json!({})));
    let mut groups: indexmap::IndexMap<String, Vec<Arc<Mutex<JsObj>>>> = indexmap::IndexMap::new();
    for a in &active {
        let (watch, symbol, tf) = {
            let o = lock(a);
            (obj::get(&o, "watchlist").cloned(), obj::get(&o, "symbol").cloned(), obj::get(&o, "tf").cloned())
        };
        let symbols = if truthy(watch.as_ref()) {
            obj::distinct(obj::prop(lists.as_ref(), &jsval::to_string(watch.as_ref()))).map_err(AppError::internal)?
        } else {
            vec![symbol]
        };
        for s in symbols {
            // Recorded history isn't live: its last bars would set alerts off.
            if crate::history::is_recorded(&jsval::to_string(s.as_ref())) {
                continue;
            }
            let k = format!("{}|{}", jsval::to_string(s.as_ref()), jsval::to_string(tf.as_ref()));
            groups.entry(k).or_default().push(a.clone());
        }
    }
    for (k, group) in groups {
        let mut parts = k.split('|');
        let symbol = parts.next().unwrap_or("").to_string();
        let tf = parts.next().unwrap_or("").to_string();
        let bars = match crate::providers::get_candles(st, &symbol, &tf, 400.0).await {
            Ok(set) => set.candles,
            Err(_) => continue,
        };
        if bars.len() < 3 {
            continue;
        }
        let bars_json = crate::series::candles_json(&bars);
        for a in group {
            if let Err(m) = check_one(st, &a, &symbol, &bars, &bars_json).await {
                obj::set(&mut lock(&a), "error", json!(m));
            }
        }
    }
    save(st)
}

/// `start()`: the 15-second loop (first check after 2 s). Called by the binary (and the Mac app)
/// after the server is listening. Returns at once; a second call while it runs does nothing.
pub fn start(st: &AppState) {
    start_with(st, FIRST_CHECK, EVERY);
}

/// `start(intervalMs)` with both waits given (tests use short ones). The next check is scheduled
/// when the previous one ends, as the reference's `setTimeout` chain does. Ends with the server.
pub fn start_with(st: &AppState, first: Duration, every: Duration) {
    let mut t = lock(&st.alerts.timer);
    if t.as_ref().is_some_and(|h| !h.is_finished()) {
        return;
    }
    let st2 = st.clone();
    *t = Some(tokio::spawn(async move {
        let mut stop = st2.shutdown.subscribe();
        let mut wait = first;
        loop {
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = stop.wait_for(|s| *s) => return,
            }
            tokio::select! {
                _ = evaluate(&st2) => {}
                _ = stop.wait_for(|s| *s) => return,
            }
            wait = every;
        }
    }));
}

/// `stop()`: no more scheduled checks (a check already running finishes).
pub fn stop(st: &AppState) {
    if let Some(h) = lock(&st.alerts.timer).take() {
        h.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_follows_the_reference() {
        let a = obj::from_map(
            json!({ "symbol": "BINANCE:BTCUSDT", "tf": "1h", "conditions": [{ "left": "close", "op": "crossesAbove", "right": 100000 },
                { "left": "rsi", "op": "bogus", "right": { "line": { "t1": 0 } } }], "match": "any", "message": "" })
            .as_object()
            .unwrap()
            .clone(),
        );
        assert_eq!(describe(&a, Some(&json!("BINANCE:BTCUSDT"))), "BINANCE:BTCUSDT 1h: close crosses above 100000 or rsi bogus your drawn line");
        let b = obj::from_map(json!({ "watchlist": "Main", "message": "hi", "left": 1.5, "op": ">", "right": 2 }).as_object().unwrap().clone());
        assert_eq!(describe(&b, Some(&json!("X"))), "X: hi");
    }
}
