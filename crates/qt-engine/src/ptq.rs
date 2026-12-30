//! PTQ connector (reference/lib/ptq.js): reads and fail-safe controls only. There is no route that
//! arms a strategy or places an order. The terminal can only make PTQ do LESS (engage its stop,
//! disarm one strategy).
//!
//! The router calls:
//! * `GET /api/ptq/status`   -> `status(st)`
//! * `GET /api/ptq/overview` -> `overview(st)`
//! * `POST /api/ptq/check`   -> `check(st, body)`; on `Err(e)` the router answers
//!   `e.status` (502 if it is 0) with `{ error, code, problems, notes }` taken from `e.details`.
//! * `POST /api/ptq/kill-switch` -> `engage_kill_switch(st)`
//! * `POST /api/ptq/arms/<id>/disarm` -> `disarm(st, id)` (id already decoded, as in server.js)
//!
//! A literal port. Every request goes through [`call`], which sends exactly one request (no retries,
//! no fallbacks): `<PTQ_URL>/api<path>`, `content-type: application/json` when there is a body,
//! `authorization: Bearer <lease>` when `license.json` holds a lease, and the reference's timeouts
//! (20 s; 2.5 s for the health check; 240 s for a backtest and its validation). It uses the shared
//! client directly, not `Net::get_json`: no default headers, no `QT_TIMEOUT_MS`, no
//! "host down for a minute" rule (a kill switch must always be sent).
//!
//! Where ptq.js reads `obj.prop` from what PTQ answered, the port keeps JavaScript's behaviour:
//! a missing property is `undefined` (dropped from JSON answers) and reading a property of `null`
//! throws the TypeError text V8 uses (`Cannot read properties of null (reading 'x')`), which then
//! travels where the reference's error would.
//!
//! `PTQ_URL` is read when the state is built (ptq.js reads it when the module loads); `PTQ_HOME` and
//! the home folder are read on every call, as `leaseInfo()` does. Tests point both elsewhere with
//! [`Ptq::set_url`] and [`Ptq::set_homes`].

mod translate;

pub use translate::{to_term, translate, Translation};

use crate::error::{AppError, ErrorDetails, Result};
use crate::jsjson;
use crate::jsval;
use crate::state::AppState;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::Duration;

/// Where PTQ listens unless `PTQ_URL` says otherwise.
pub const DEFAULT_URL: &str = "http://127.0.0.1:8787";
/// ptq.js `PTQ_SITE`.
pub const PTQ_SITE: &str =
    "https://www.part-timequant.com/?utm_source=quant-terminal&utm_medium=app&utm_campaign=ptq-connector";

/// The reference's timeouts.
const T_DEFAULT: u64 = 20_000;
const T_HEALTH: u64 = 2_500;
const T_BACKTEST: u64 = 240_000;

/// The connector's settings: PTQ's address and, for tests only, where to look for `license.json`.
#[derive(Debug)]
pub struct Ptq {
    url: RwLock<String>,
    homes: RwLock<Option<Vec<PathBuf>>>,
}

impl Default for Ptq {
    fn default() -> Self {
        Ptq { url: RwLock::new(url_from(std::env::var("PTQ_URL").ok().as_deref())), homes: RwLock::new(None) }
    }
}

/// `(process.env.PTQ_URL || "http://127.0.0.1:8787").replace(/\/+$/, "")`.
fn url_from(raw: Option<&str>) -> String {
    let u = raw.filter(|s| !s.is_empty()).unwrap_or(DEFAULT_URL);
    u.trim_end_matches('/').to_string()
}

impl Ptq {
    pub fn new(_cfg: &crate::Config, _store: &crate::store::Store) -> Ptq {
        Ptq::default()
    }

    /// `PTQ_URL` (no trailing slash).
    pub fn url(&self) -> String {
        self.url.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Points the connector at another PTQ, as setting `PTQ_URL` before start does (`None` or ""
    /// means the default).
    pub fn set_url(&self, raw: Option<&str>) {
        *self.url.write().unwrap_or_else(|e| e.into_inner()) = url_from(raw);
    }

    /// Replaces the folders searched for `license.json` (`None`: `PTQ_HOME`, `~/.ptq`,
    /// `~/.trading-os`, read from the environment on every call).
    pub fn set_homes(&self, homes: Option<Vec<PathBuf>>) {
        *self.homes.write().unwrap_or_else(|e| e.into_inner()) = homes;
    }

    fn homes(&self) -> Vec<PathBuf> {
        if let Some(h) = self.homes.read().unwrap_or_else(|e| e.into_inner()).clone() {
            return h;
        }
        let mut out = Vec::new();
        if let Some(h) = std::env::var_os("PTQ_HOME").filter(|h| !h.is_empty()) {
            out.push(PathBuf::from(h));
        }
        #[allow(deprecated)]
        if let Some(home) = std::env::home_dir() {
            out.push(home.join(".ptq"));
            out.push(home.join(".trading-os"));
        }
        out
    }

    /// ptq.js `leaseInfo()`: the first `license.json` that parses (and isn't `null`) decides.
    pub fn lease_info(&self) -> LeaseInfo {
        for home in self.homes() {
            let Ok(bytes) = std::fs::read(home.join("license.json")) else { continue };
            let text = String::from_utf8_lossy(&bytes);
            let Ok(f) = jsjson::parse(&text) else { continue };
            if f.is_null() {
                continue; // `f.lease` throws; the catch tries the next home
            }
            let lease = match get(&f, "lease") {
                Some(Value::String(s)) => Some(s.clone()),
                _ => None,
            };
            let exp = jsval::to_number(get(&f, "exp"));
            return LeaseInfo {
                lease,
                exp: (exp != 0.0 && !exp.is_nan()).then_some(exp),
                activated: jsval::truthy(get(&f, "key")),
            };
        }
        LeaseInfo { lease: None, exp: None, activated: false }
    }
}

/// `{ lease, exp, activated }` from `license.json` (written by `ptq activate`).
#[derive(Debug, Clone, PartialEq)]
pub struct LeaseInfo {
    pub lease: Option<String>,
    pub exp: Option<f64>,
    pub activated: bool,
}

// ---------------------------------------------------------------- JavaScript property reads

/// `v.key` on a parsed JSON value that isn't null: `None` is `undefined`.
pub(crate) fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key),
        Value::Array(a) => key.parse::<usize>().ok().filter(|_| !key.starts_with('+')).and_then(|i| a.get(i)),
        _ => None,
    }
}

/// A TypeError thrown by the reference: no status (the routes answer 500, or 502 for check).
pub(crate) fn type_error(msg: impl Into<String>) -> AppError {
    AppError::internal(msg)
}

/// `v.key` in JavaScript: reading a property of `undefined` (`None`) or `null` throws.
pub(crate) fn prop<'a>(v: Option<&'a Value>, key: &str) -> Result<Option<&'a Value>> {
    match v {
        None => Err(type_error(format!("Cannot read properties of undefined (reading '{key}')"))),
        Some(Value::Null) => Err(type_error(format!("Cannot read properties of null (reading '{key}')"))),
        Some(v) => Ok(get(v, key)),
    }
}

/// Inserts `key: v` unless `v` is `undefined`, as JSON.stringify drops undefined properties.
pub(crate) fn put(m: &mut Map<String, Value>, key: &str, v: Option<&Value>) {
    if let Some(v) = v {
        m.insert(key.to_string(), v.clone());
    }
}

// ---------------------------------------------------------------- the one request helper

/// ptq.js `fail(message, status, code)`.
fn fail(message: impl Into<String>, status: u16, code: &str) -> AppError {
    AppError::new(status, message).with_details(ErrorDetails { code: Some(code.to_string()), ..Default::default() })
}

fn not_running() -> AppError {
    fail("PTQ isn't running on this computer. Start it with `ptq serve`, then try again.", 503, "not_running")
}

/// What fetch() does with a header value: strip leading and trailing HTTP white space, refuse
/// characters above U+00FF (ByteString) and NUL/CR/LF; the rest goes out as Latin-1 bytes.
fn fetch_header_value(s: &str) -> Option<reqwest::header::HeaderValue> {
    let t = s.trim_matches(|c| matches!(c, '\t' | '\n' | '\r' | ' '));
    let mut bytes = Vec::with_capacity(t.len());
    for c in t.chars() {
        let u = c as u32;
        if u > 0xFF || matches!(u, 0 | 0x0A | 0x0D) {
            return None;
        }
        bytes.push(u as u8);
    }
    reqwest::header::HeaderValue::from_bytes(&bytes).ok()
}

/// `await res.json().catch(() => ({}))`: UTF-8 (a leading BOM dropped), JSON.parse, `{}` on failure.
fn body_json(bytes: &[u8]) -> Value {
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    jsjson::parse(text).unwrap_or_else(|_| json!({}))
}

/// ptq.js `call(method, p, body, timeoutMs = 20000)`: one request to PTQ, its answer or the
/// reference's error.
pub async fn call(st: &AppState, method: &str, p: &str, body: Option<&Value>, timeout_ms: u64) -> Result<Value> {
    let lease = st.ptq.lease_info().lease;
    let url = format!("{}/api{p}", st.ptq.url());
    let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| not_running())?;
    let bodiless_post = body.is_none() && (method == reqwest::Method::POST || method == reqwest::Method::PUT);
    let mut req = st.net.client().request(method, url.as_str()).timeout(Duration::from_millis(timeout_ms));
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    if bodiless_post {
        // fetch() sends `content-length: 0` on a POST or PUT without a body (the validate call).
        req = req.header("content-length", "0");
    }
    if let Some(lease) = lease.as_deref().filter(|l| !l.is_empty()) {
        // fetch() throws a TypeError on a value it can't send; ptq.js reports that as "not running".
        let Some(v) = fetch_header_value(&format!("Bearer {lease}")) else { return Err(not_running()) };
        req = req.header("authorization", v);
    }
    if let Some(b) = body {
        req = req.body(jsjson::stringify(b));
    }
    let res = match req.send().await {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return Err(fail("PTQ took too long to answer. It may still be working: check PTQ itself.", 504, "timeout"))
        }
        Err(_) => return Err(not_running()),
    };
    let status = res.status().as_u16();
    let j = match res.bytes().await {
        Ok(b) => body_json(&b),
        Err(_) => json!({}),
    };
    if status == 401 {
        let e = prop(Some(&j), "error")?;
        return Err(if jsval::or_str(e, "").contains("expired") {
            fail(
                "Your PTQ licence lease has run out. Open PTQ or run `ptq status` to refresh it, then try again.",
                401,
                "licence",
            )
        } else {
            fail("PTQ needs your licence on this computer. Run `ptq activate <your key>`, then try again.", 401, "licence")
        });
    }
    if status == 402 {
        let e = prop(Some(&j), "error")?;
        let t = jsval::or_str(e, "").to_ascii_lowercase();
        if !(t.contains("refused") || t.contains("not found") || t.contains("unavailable")) {
            return Err(fail(format!("PTQ couldn't charge this run: {}", jsval::or_str(e, "out of credits")), 402, "credits"));
        }
        // String(j.error).replace(/engine 422: .*/s, "its engine can't run these settings.")
        let mut s = jsval::to_string(e);
        if let Some(i) = s.find("engine 422: ") {
            s.truncate(i);
            s.push_str("its engine can't run these settings.");
        }
        return Err(fail(s, 400, "ptq"));
    }
    if !(200..300).contains(&status) {
        let e = prop(Some(&j), "error")?;
        return Err(fail(
            jsval::or_str(e, &format!("PTQ answered HTTP {status}")),
            if status >= 500 { 502 } else { 400 },
            "ptq",
        ));
    }
    Ok(j)
}

// ---------------------------------------------------------------- the actions

/// `status()`: `{ url, site, licensed, leaseExpires, connected, version?, engine?, reason? }`.
pub async fn status(st: &AppState) -> Result<Value> {
    let lic = st.ptq.lease_info();
    let url = st.ptq.url();
    let mut out = Map::new();
    out.insert("url".into(), json!(url));
    out.insert("site".into(), json!(PTQ_SITE));
    out.insert("licensed".into(), json!(lic.lease.as_deref().is_some_and(|l| !l.is_empty())));
    out.insert("leaseExpires".into(), lic.exp.map(jsjson::num).unwrap_or(Value::Null));
    let health = async {
        let h = call(st, "GET", "/health", None, T_HEALTH).await?;
        let version = prop(Some(&h), "version")?.cloned();
        let engine = prop(Some(&h), "engine")?.cloned();
        Ok::<_, AppError>((version, engine))
    };
    match health.await {
        Ok((version, engine)) => {
            out.insert("connected".into(), json!(true));
            put(&mut out, "version", version.as_ref());
            put(&mut out, "engine", engine.as_ref());
        }
        Err(e) => {
            out.insert("connected".into(), json!(false));
            out.insert("reason".into(), json!(e.message));
        }
    }
    Ok(Value::Object(out))
}

/// `overview()`: `{ portfolio, arms, autopilot, killSwitch, journal, links }`, the five reads made
/// at once; a failed one becomes `{ error, code }`.
pub async fn overview(st: &AppState) -> Result<Value> {
    let get = |p: &'static str| async move {
        match call(st, "GET", p, None, T_DEFAULT).await {
            Ok(v) => v,
            Err(e) => {
                let mut m = Map::new();
                m.insert("error".into(), json!(e.message));
                if let Some(c) = e.code() {
                    m.insert("code".into(), json!(c));
                }
                Value::Object(m)
            }
        }
    };
    let (portfolio, arms, autopilot, kill_switch, journal) = tokio::join!(
        get("/portfolio"),
        get("/execution/strategy-arms"),
        get("/autopilot"),
        get("/execution/kill-switch"),
        get("/journal"),
    );
    let journal = match journal {
        Value::Array(mut a) => {
            a.truncate(50);
            Value::Array(a)
        }
        j => j,
    };
    let url = st.ptq.url();
    Ok(json!({
        "portfolio": portfolio,
        "arms": arms,
        "autopilot": autopilot,
        "killSwitch": kill_switch,
        "journal": journal,
        "links": {
            "app": url,
            "autopilot": format!("{url}/autopilot"),
            "integrations": format!("{url}/integrations"),
            "journal": format!("{url}/journal"),
        },
    }))
}

static CRYPTO_STRIP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"-|\.P$").unwrap());
static CRYPTO_QUOTE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(USDT|USDC|FDUSD|USD)$").unwrap());

/// ptq.js `resolveInstrument(symbolId)`: terminal symbol -> PTQ market id, checked against PTQ's
/// own catalogue (one `GET /api/markets`). Returns `(id, assetClass)`.
pub async fn resolve_instrument(st: &AppState, symbol_id: Option<&Value>) -> Result<(String, &'static str)> {
    let text = jsval::to_string(symbol_id);
    let mut parts = text.split(':');
    let ex = parts.next().unwrap_or("");
    let ticker = parts.next();
    let (asset_class, candidate, q): (&'static str, String, String);
    if ["BINANCE", "COINBASE", "KRAKEN", "BYBIT", "BLOFIN"].contains(&ex) {
        let Some(t) = ticker else {
            return Err(type_error("Cannot read properties of undefined (reading 'replace')"));
        };
        let b = CRYPTO_STRIP.replace_all(t, "");
        let b = CRYPTO_QUOTE.replace(&b, "").into_owned();
        let base = if b == "XBT" { "BTC".to_string() } else { b };
        asset_class = "crypto";
        q = format!("{base}USDT");
        candidate = format!("BITGET:SPOT:{base}USDT");
    } else if ex == "US" {
        let t = ticker.unwrap_or("undefined");
        asset_class = "equities";
        q = t.to_string();
        candidate = format!("YAHOO:STOCKS:{t}");
    } else if ex == "FX" {
        let t = ticker.unwrap_or("undefined");
        asset_class = "fx";
        q = t.to_string();
        candidate = format!("YAHOO:FX:{t}=X");
    } else {
        return Err(fail(
            format!("PTQ can't test {text} from here. Use a crypto pair, a US stock or a forex pair."),
            422,
            "instrument",
        ));
    }
    let found = call(
        st,
        "GET",
        &format!("/markets?q={}&assetClass={asset_class}&limit=50", jsval::encode_uri_component(&q)),
        None,
        T_DEFAULT,
    )
    .await?;
    let items = prop(Some(&found), "items")?;
    let list: &[Value] = match items {
        Some(Value::Array(a)) => a,
        i if jsval::truthy(i) => return Err(type_error("(found.items || []).find is not a function")),
        _ => &[],
    };
    let mut item = None;
    for x in list {
        if matches!(prop(Some(x), "id")?, Some(Value::String(s)) if *s == candidate) {
            item = Some(x);
            break;
        }
    }
    let Some(item) = item else {
        return Err(fail(format!("PTQ's market list has no {candidate}, so it can't test this symbol."), 422, "instrument"));
    };
    let empty = json!({});
    let history = get(item, "history").filter(|h| jsval::truthy(Some(h))).unwrap_or(&empty);
    if !matches!(get(history, "status"), Some(Value::String(s)) if s == "available") {
        return Err(fail(
            format!("PTQ has no price history for {candidate} ({}).", jsval::or_str(get(history, "reason"), "unavailable")),
            422,
            "instrument",
        ));
    }
    Ok((candidate, asset_class))
}

/// `check({ strategy, symbol, tf, name })`: translate, save the strategy in PTQ, run its backtest,
/// then its validation (a failed validation is reported, not thrown).
pub async fn check(st: &AppState, body: Value) -> Result<Value> {
    let field = |k: &str| get(&body, k);
    let Translation { mut manifest, problems, notes } = translate(st, field("strategy"), field("tf"), field("name")).await?;
    if !problems.is_empty() {
        return Err(AppError::new(422, "PTQ can't test this strategy as written.").with_details(ErrorDetails {
            code: Some("translate".into()),
            problems,
            notes,
            detail: None,
        }));
    }
    let (inst_id, asset_class) = resolve_instrument(st, field("symbol")).await?;
    if let Value::Object(m) = &mut manifest {
        m.insert("instrument".into(), json!(inst_id));
        m.insert("assetClass".into(), json!(asset_class));
    }
    let saved = call(st, "POST", "/strategies", Some(&manifest), T_DEFAULT).await?;
    let mut run_body = Map::new();
    put(&mut run_body, "strategyId", prop(Some(&saved), "id")?);
    let run = call(st, "POST", "/backtest/run", Some(&Value::Object(run_body)), T_BACKTEST).await?;
    let validate = async {
        let path = format!("/backtest/{}/validate", jsval::to_string(prop(Some(&run), "id")?));
        call(st, "POST", &path, None, T_BACKTEST).await
    };
    let (validation, validation_error) = match validate.await {
        Ok(v) => (v, Value::Null),
        Err(e) => (Value::Null, json!(e.message)),
    };

    let mut out = Map::new();
    put(&mut out, "strategyId", get(&saved, "id"));
    put(&mut out, "strategyName", get(&saved, "name"));
    out.insert("instrument".into(), json!(inst_id));
    put(&mut out, "timeframe", get(&manifest, "signalTimeframe"));
    put(&mut out, "provenance", prop(Some(&run), "provenance")?);
    let metrics = get(&run, "metrics").filter(|m| jsval::truthy(Some(m))).cloned().unwrap_or_else(|| json!({}));
    out.insert("metrics".into(), metrics);
    let validation = if jsval::truthy(Some(&validation)) {
        let mut v = Map::new();
        put(&mut v, "verdict", get(&validation, "verdict"));
        let gates = match get(&validation, "gates") {
            Some(Value::Array(a)) => a.as_slice(),
            g if jsval::truthy(g) => return Err(type_error("(validation.gates || []).map is not a function")),
            _ => &[],
        };
        let mut list = Vec::with_capacity(gates.len());
        for g in gates {
            let mut m = Map::new();
            put(&mut m, "key", prop(Some(g), "key")?);
            put(&mut m, "label", get(g, "label"));
            put(&mut m, "value", get(g, "value"));
            put(&mut m, "pass", get(g, "pass"));
            list.push(Value::Object(m));
        }
        v.insert("gates".into(), Value::Array(list));
        put(&mut v, "pboPct", get(&validation, "pboPct"));
        put(&mut v, "deflatedSharpe", get(&validation, "deflatedSharpe"));
        Value::Object(v)
    } else {
        validation
    };
    out.insert("validation".into(), validation);
    out.insert("validationError".into(), validation_error);
    out.insert("notes".into(), json!(notes));
    let url = st.ptq.url();
    out.insert(
        "links".into(),
        json!({
            "strategy": format!("{url}/strategy?strategyId={}", jsval::encode_uri_component(&jsval::to_string(get(&saved, "id")))),
            "autopilot": format!("{url}/autopilot"),
            "integrations": format!("{url}/integrations"),
        }),
    );
    Ok(Value::Object(out))
}

/// `engageKillSwitch()`: one `POST /api/execution/kill-switch {"engaged":true}`.
pub async fn engage_kill_switch(st: &AppState) -> Result<Value> {
    call(st, "POST", "/execution/kill-switch", Some(&json!({ "engaged": true })), T_DEFAULT).await
}

/// `disarm(id)`: one `POST /api/execution/strategy-arms/<encodeURIComponent(id)>/disarm {}`.
pub async fn disarm(st: &AppState, id: &str) -> Result<Value> {
    let p = format!("/execution/strategy-arms/{}/disarm", jsval::encode_uri_component(id));
    call(st, "POST", &p, Some(&json!({})), T_DEFAULT).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_and_header_rules() {
        assert_eq!(url_from(None), "http://127.0.0.1:8787");
        assert_eq!(url_from(Some("")), "http://127.0.0.1:8787");
        assert_eq!(url_from(Some("http://h:1///")), "http://h:1");
        assert_eq!(fetch_header_value("Bearer x \n").unwrap(), "Bearer x");
        assert!(fetch_header_value("Bearer a\nb").is_none());
        assert!(fetch_header_value("Bearer →").is_none());
        assert_eq!(fetch_header_value("Bearer é").unwrap().as_bytes(), b"Bearer \xe9");
        assert_eq!(body_json(b"\xef\xbb\xbf{\"a\":1}"), json!({ "a": 1 }));
        assert_eq!(body_json(b"nope"), json!({}));
    }
}
