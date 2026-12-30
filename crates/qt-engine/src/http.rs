//! The HTTP layer: a line-by-line port of `handle()`, `allowed()`, `serveStatic()`, `send()`,
//! `readBody()` and `readText()` in reference/server.js. Same checks in the same order, same status
//! codes, same message texts, same headers. One handler walks the reference's if-chain, so methods
//! the reference doesn't answer fall through to `404 { "error": "Unknown endpoint" }` as there.

use crate::config::Config;
use crate::error::{AppError, ErrorDetails, Result};
use crate::jsjson;
use crate::jsval;
use crate::state::AppState;
use crate::{alerts, custom, imports, market_info, providers, ptq, series};
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

pub type Body = BoxBody<Bytes, Infallible>;

/// server.js `MIME`.
pub fn mime(ext: &str) -> &'static str {
    match ext {
        ".html" => "text/html; charset=utf-8",
        ".js" | ".mjs" => "text/javascript; charset=utf-8",
        ".css" => "text/css; charset=utf-8",
        ".json" => "application/json",
        ".svg" => "image/svg+xml",
        ".png" => "image/png",
        ".ico" => "image/x-icon",
        ".woff2" => "font/woff2",
        ".txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// server.js `CSP`, sent with every .html file.
pub const CSP: &str = "script-src 'self'; object-src 'none'; base-uri 'self'";
pub const FORBIDDEN: &str = "Forbidden: Quant Terminal only answers to this computer.";
/// readBody's default cap (2e6 bytes).
pub const BODY_LIMIT: usize = 2_000_000;
pub const STATE_LIMIT: usize = 20_000_000;
pub const CSV_LIMIT: usize = 300_000_000;
pub const SIGNAL_LIMIT: usize = 100_000_000;

/// An answer, before it becomes a response.
pub enum Reply {
    /// `send(res, status, object)`: JSON via the JS-compatible writer.
    Json(u16, Value),
    /// JSON text made elsewhere (by `JSON.stringify` in the JS host); sent as is.
    RawJson(u16, String),
    /// `send(res, status, "text")`.
    Text(u16, String),
    /// `serveStatic`'s 200.
    File { content_type: &'static str, csp: bool, cache: &'static str, body: Vec<u8> },
    /// `/api/events`.
    Events,
}

impl From<AppError> for Reply {
    fn from(e: AppError) -> Reply {
        Reply::Json(e.http_status(), json!({ "error": e.message }))
    }
}

fn full(b: impl Into<Bytes>) -> Body {
    Full::new(b.into()).boxed()
}

fn build(st: &AppState, reply: Reply, head: bool) -> Response<Body> {
    let mut r = Response::builder();
    let (status, body) = match reply {
        Reply::Json(s, v) => {
            r = r.header("Content-Type", "application/json").header("Cache-Control", "no-store");
            (s, full(jsjson::stringify(&v)))
        }
        Reply::RawJson(s, t) => {
            r = r.header("Content-Type", "application/json").header("Cache-Control", "no-store");
            (s, full(t))
        }
        Reply::Text(s, t) => {
            r = r.header("Content-Type", "text/plain; charset=utf-8").header("Cache-Control", "no-store");
            (s, full(t))
        }
        Reply::File { content_type, csp, cache, body } => {
            r = r.header("Content-Type", content_type);
            if csp {
                r = r.header("Content-Security-Policy", CSP);
            }
            r = r.header("Cache-Control", cache);
            (200, full(body))
        }
        Reply::Events => {
            r = r
                .header("Content-Type", "text/event-stream")
                .header("Cache-Control", "no-cache")
                .header("Connection", "keep-alive");
            let body = if head {
                full(Bytes::new())
            } else {
                let s = st.events.stream(st.shutdown.subscribe()).map(|b| Ok::<_, Infallible>(Frame::data(b)));
                BodyExt::boxed(StreamBody::new(s))
            };
            (200, body)
        }
    };
    r.status(status).body(body).unwrap_or_else(|_| Response::new(full("")))
}

// ---------------------------------------------------------------- allowed()

/// This machine's addresses (server.js `lanAddresses()`): none when listening on loopback only.
pub fn lan_addresses(cfg: &Config) -> Vec<String> {
    if cfg.loopback_only() {
        return vec![];
    }
    if_addrs::get_if_addrs()
        .map(|v| v.into_iter().map(|i| i.ip().to_string()).collect())
        .unwrap_or_default()
}

static PORT_SUFFIX: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r":[0-9]+$").unwrap());

/// server.js `allowed(req)`: the server only answers to this machine's browser, and writes need
/// the `x-qt: 1` header (a cross-site page can't add it) and, if there is an Origin, the same host.
pub fn allowed(method: &str, host: Option<&str>, x_qt: Option<&str>, origin: Option<&str>, lan: &[String]) -> bool {
    let host_header = host.unwrap_or("");
    let h = PORT_SUFFIX.replace(host_header, "");
    let h = h.strip_prefix('[').unwrap_or(&h);
    let h = h.strip_suffix(']').unwrap_or(h);
    if !(["localhost", "127.0.0.1", "::1"].contains(&h) || lan.iter().any(|a| a == h)) {
        return false;
    }
    if method != "GET" && method != "HEAD" {
        if x_qt != Some("1") {
            return false;
        }
        if let Some(origin) = origin.filter(|o| !o.is_empty()) {
            // new URL(origin).host !== req.headers.host; "null" and other opaque origins throw.
            match url::Url::parse(origin) {
                Ok(u) if u.has_host() => {
                    let uh = match (u.host_str(), u.port()) {
                        (Some(h), Some(p)) => format!("{h}:{p}"),
                        (Some(h), None) => h.to_string(),
                        _ => String::new(),
                    };
                    if uh != host_header {
                        return false;
                    }
                }
                Ok(_) => {
                    if !host_header.is_empty() {
                        return false;
                    }
                }
                Err(_) => return false,
            }
        }
    }
    true
}

// ---------------------------------------------------------------- static files

/// Node's `path.extname` of the last path segment.
pub fn extname(p: &str) -> &str {
    let base = p.rsplit('/').next().unwrap_or(p);
    let trimmed = base.trim_start_matches('.');
    match trimmed.rfind('.') {
        Some(i) if !trimmed.is_empty() => &trimmed[i..],
        _ => "",
    }
}

/// Where `serveStatic(baseDir, rel)` would read: `Ok(path)` inside `base`, `Err(403)` outside,
/// `Err(404)` for what can't be a file (a trailing slash).
pub fn static_path(base: &Path, rel: &str) -> std::result::Result<std::path::PathBuf, u16> {
    let joined = format!("{}/{}", base.display(), rel);
    let file = crate::config::normalize(Path::new(&joined));
    let base_s = base.display().to_string();
    let file_s = file.display().to_string();
    if !file_s.starts_with(&format!("{}/", base_s.trim_end_matches('/'))) {
        return Err(403);
    }
    if rel.ends_with('/') {
        return Err(404);
    }
    Ok(file)
}

/// server.js `serveStatic`.
pub async fn serve_static(base: &Path, rel: &str) -> Reply {
    let file = match static_path(base, rel) {
        Ok(f) => f,
        Err(403) => return Reply::Text(403, "Forbidden".into()),
        Err(_) => return Reply::Text(404, "Not found".into()),
    };
    match tokio::fs::metadata(&file).await {
        Ok(m) if m.is_file() => {}
        _ => return Reply::Text(404, "Not found".into()),
    }
    let Ok(body) = tokio::fs::read(&file).await else { return Reply::Text(404, "Not found".into()) };
    let name = file.display().to_string();
    let ext = extname(&name);
    Reply::File {
        content_type: mime(ext),
        csp: ext == ".html",
        cache: if rel.starts_with("vendor/") { "public, max-age=86400" } else { "no-cache" },
        body,
    }
}

// ---------------------------------------------------------------- bodies

async fn read_raw(body: &mut Option<Incoming>, limit: usize, too_large: &str) -> Result<Vec<u8>> {
    let Some(mut b) = body.take() else { return Ok(vec![]) };
    let mut out = Vec::new();
    while let Some(frame) = b.frame().await {
        let frame = frame.map_err(|e| AppError::internal(e.to_string()))?;
        if let Ok(data) = frame.into_data() {
            if out.len() + data.len() > limit {
                return Err(AppError::new(413, too_large));
            }
            out.extend_from_slice(&data);
        }
    }
    Ok(out)
}

/// server.js `readBody(req, limit)`: `{}` for an empty body; 413 `Request too large`; 400 for bad
/// JSON or anything but an object.
pub async fn read_body(body: &mut Option<Incoming>, limit: usize) -> Result<Map<String, Value>> {
    let raw = read_raw(body, limit, "Request too large").await?;
    let text = String::from_utf8_lossy(&raw);
    if text.is_empty() {
        return Ok(Map::new());
    }
    match jsjson::parse(&text) {
        Err(_) => Err(AppError::bad_request("The request body isn't valid JSON")),
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(AppError::bad_request("The request body must be a JSON object")),
    }
}

/// server.js `readText(req, limit)`: 413 `The file is over N MB`.
pub async fn read_text(body: &mut Option<Incoming>, limit: usize) -> Result<String> {
    let msg = format!("The file is over {} MB", (limit as f64 / 1e6).round());
    let raw = read_raw(body, limit, &msg).await?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

// ---------------------------------------------------------------- the handler

/// Answers one request.
pub async fn handle(st: AppState, req: Request<Incoming>) -> Response<Body> {
    let head = req.method() == hyper::Method::HEAD;
    let reply = route(&st, req).await;
    build(&st, reply, head)
}

fn header<'a>(parts: &'a hyper::http::request::Parts, name: &str) -> Option<String> {
    let all: Vec<&'a str> = parts.headers.get_all(name).iter().filter_map(|v| v.to_str().ok()).collect();
    if all.is_empty() {
        None
    } else {
        Some(all.join(", "))
    }
}

static DISARM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^/api/ptq/arms/([^/]+)/disarm$").unwrap());
static WEBHOOK: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(&format!(r"(?i)^https?://[^{}]+$", jsval::JS_WS_CLASS)).unwrap());

async fn route(st: &AppState, req: Request<Incoming>) -> Reply {
    let (parts, body) = req.into_parts();
    let mut body = Some(body);
    let method = parts.method.as_str().to_string();
    let lan = lan_addresses(&st.cfg);
    if !allowed(
        &method,
        header(&parts, "host").as_deref(),
        header(&parts, "x-qt").as_deref(),
        header(&parts, "origin").as_deref(),
        &lan,
    ) {
        return Reply::Text(403, FORBIDDEN.into());
    }
    let target = parts.uri.to_string();
    let url = match url::Url::parse("http://localhost").and_then(|b| b.join(&target)) {
        Ok(u) => u,
        Err(_) => return Reply::Json(500, json!({ "error": "Invalid URL" })),
    };
    let Ok(p) = jsval::decode_uri_component(url.path()) else { return Reply::Text(400, "Bad URL".into()) };
    let q: HashMap<String, String> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();

    if !p.starts_with("/api/") {
        if p == "/" || p == "/index.html" {
            return serve_static(&st.cfg.public_dir, "index.html").await;
        }
        if let Some(rel) = p.strip_prefix("/custom/") {
            return serve_static(&st.cfg.custom_dir, rel).await;
        }
        return serve_static(&st.cfg.public_dir, &p[1..]).await;
    }
    match api(st, &method, &p, &q, &mut body).await {
        Ok(r) => r,
        Err(e) => e.into(),
    }
}

fn qs<'a>(q: &'a HashMap<String, String>, k: &str) -> Option<&'a str> {
    q.get(k).map(String::as_str)
}

/// `q.x || fallback`.
fn q_or<'a>(q: &'a HashMap<String, String>, k: &str, fallback: &'a str) -> &'a str {
    qs(q, k).filter(|s| !s.is_empty()).unwrap_or(fallback)
}

fn ok(v: Value) -> Result<Reply> {
    Ok(Reply::Json(200, v))
}

async fn api(st: &AppState, method: &str, p: &str, q: &HashMap<String, String>, body: &mut Option<Incoming>) -> Result<Reply> {
    let post = method == "POST";
    if p == "/api/health" {
        return ok(health(st));
    }
    if p == "/api/probe" {
        return ok(providers::probe_all(st).await?);
    }
    if p == "/api/resolve" {
        return ok(providers::resolve(st, qs(q, "symbol").unwrap_or("")).await?.to_value());
    }
    if p == "/api/search" {
        return ok(providers::search(st, qs(q, "q")).await?);
    }
    if p == "/api/spread" {
        return ok(providers::get_spread(st, qs(q, "symbol").unwrap_or("")).await?);
    }
    if p == "/api/history" {
        return ok(crate::history::list(st).await?);
    }
    if p == "/api/depth" {
        let n = |k: &str| qs(q, k).filter(|s| !s.trim().is_empty()).map(jsval::string_to_number).filter(|n| n.is_finite());
        // Never without a moment: the day's last book would be the future of a replay.
        let to = n("to").ok_or_else(|| AppError::bad_request("to must be a time in seconds"))?;
        let ticker = crate::history::market_in(qs(q, "symbol").unwrap_or("")).unwrap_or_default();
        let trades = n("trades").unwrap_or(50.0).max(0.0) as usize;
        return ok(crate::history::depth(st, &ticker, to.floor() as i64, trades).await?);
    }
    if p == "/api/candles" {
        let symbol = qs(q, "symbol").unwrap_or("");
        if crate::history::is_recorded(symbol) {
            let n = |k: &str, or: f64| qs(q, k).map(jsval::string_to_number).filter(|n| n.is_finite() && *n >= 0.0).unwrap_or(or);
            let at = match qs(q, "at").map(jsval::string_to_number) {
                // Never fall back to the last bars: in a replay they are the future.
                Some(n) if !n.is_finite() => return Err(AppError::bad_request("at must be a time in seconds")),
                at => at.map(|n| n as i64),
            };
            let limit = providers::clamp_limit(n("limit", f64::NAN));
            let (back, ahead) = (n("back", limit) as usize, n("ahead", 0.0) as usize);
            let tf = q_or(q, "tf", "1D");
            let Some(market) = crate::history::market_in(symbol) else {
                // A spread of recorded markets.
                let limit = if at.is_some() { (back + ahead) as f64 } else { limit };
                return ok(providers::candles_around(st, symbol, tf, limit, at.map(|at| (at, back, ahead))).await?.to_value());
            };
            let (set, more) = crate::history::candles(st, &market, tf, at, back, ahead).await?;
            let mut v = set.to_value();
            v["more"] = more.into();
            return ok(v);
        }
        let limit = qs(q, "limit").map(jsval::string_to_number).unwrap_or(f64::NAN);
        let c = providers::get_candles(st, symbol, q_or(q, "tf", "1D"), limit).await?;
        return ok(c.to_value());
    }
    if p == "/api/quotes" {
        let list: Vec<String> = qs(q, "symbols").unwrap_or("").split(',').filter(|s| !s.is_empty()).take(200).map(String::from).collect();
        return ok(providers::get_quotes(st, &list).await?);
    }
    if p == "/api/calendar" {
        return ok(providers::economic_calendar(st).await?);
    }
    let days = || {
        let d = qs(q, "days").map(jsval::string_to_number).unwrap_or(f64::NAN);
        if d.is_nan() || d == 0.0 { 5.0 } else { d }
    };
    if p == "/api/earnings" {
        return ok(market_info::earnings(st, days()).await?);
    }
    if p == "/api/dividends" {
        return ok(market_info::dividends(st, days()).await?);
    }
    if p == "/api/news" {
        return ok(market_info::news(st, qs(q, "symbol")).await?);
    }
    if p == "/api/financials" {
        return ok(market_info::financials(st, qs(q, "symbol"), qs(q, "frequency")).await?);
    }
    if p == "/api/screener" {
        let u = q_or(q, "universe", "crypto");
        let rows = match u {
            "crypto" => providers::crypto_screener(st).await?,
            "india" => providers::india_screener(st).await?,
            _ => providers::nasdaq_screener(st, if u == "etf" { "etf" } else { "stocks" }).await?,
        };
        return ok(rows);
    }
    if p == "/api/scan" && post {
        return scan(st, read_body(body, BODY_LIMIT).await?).await;
    }
    // The strategy tester on the server, for your own code (docs/api.md).
    if p == "/api/backtest" && post {
        return backtest(st, read_body(body, BODY_LIMIT).await?).await;
    }
    // Your own data files: bars chart as CSV:<NAME>; a signal becomes an indicator.
    if p == "/api/imports" {
        return ok(imports::list_imports(st)?);
    }
    if p == "/api/import/bars" && post {
        let text = read_text(body, CSV_LIMIT).await?;
        return ok(imports::import_bars(st, qs(q, "name"), &text)?);
    }
    if p == "/api/import/signal" && post {
        return import_signal(st, qs(q, "name"), body).await;
    }
    if p == "/api/indicators" {
        return Ok(Reply::RawJson(200, st.maths.list_indicators().await?));
    }
    if p == "/api/state" {
        if method == "GET" {
            return ok(st.store.read("state", json!({})));
        }
        if method == "PUT" {
            let patch = read_body(body, STATE_LIMIT).await?;
            st.store.update("state", json!({}), |cur| {
                let mut next = match cur {
                    Value::Object(m) => m,
                    _ => Map::new(),
                };
                for (k, v) in patch {
                    next.insert(k, v);
                }
                Value::Object(next)
            })?;
            return ok(json!({ "ok": true }));
        }
    }
    if p == "/api/events" {
        return Ok(Reply::Events);
    }
    if p == "/api/alerts" {
        if method == "GET" {
            return ok(alerts::list(st)?);
        }
        if post {
            let b = read_body(body, BODY_LIMIT).await?;
            return ok(alerts::add(st, Value::Object(b)).await?);
        }
    }
    if p == "/api/alerts/log" {
        return ok(alerts::history(st)?);
    }
    if p == "/api/alerts/check" && post {
        alerts::evaluate(st).await?;
        return ok(json!({ "ok": true }));
    }
    if p.starts_with("/api/alerts/") {
        let id = p.split('/').nth(3).unwrap_or("");
        if method == "DELETE" {
            alerts::remove(st, id)?;
            return ok(json!({ "ok": true }));
        }
        if method == "PATCH" {
            let b = read_body(body, BODY_LIMIT).await?;
            return ok(alerts::update(st, id, Value::Object(b)).await?);
        }
    }
    if p == "/api/webhook-test" && post {
        let b = read_body(body, BODY_LIMIT).await?;
        let hook = jsval::or_str(b.get("url"), "");
        if !WEBHOOK.is_match(&hook) {
            return Err(AppError::bad_request("Webhook must be an http(s) URL"));
        }
        return webhook_test(st, &hook).await;
    }
    if p == "/api/custom" {
        if method == "GET" {
            return ok(custom::list(st)?);
        }
        if post {
            let b = read_body(body, BODY_LIMIT).await?;
            let (status, v) = custom::save(st, &b).await?;
            return Ok(Reply::Json(status, v));
        }
    }
    if let Some(rest) = p.strip_prefix("/api/custom/") {
        if method == "DELETE" {
            custom::delete(st, rest)?;
            return ok(json!({ "ok": true }));
        }
    }
    if p == "/api/shutdown" && post {
        // Lets the installer stop a running copy before updating it, on any OS.
        let sd = st.shutdown.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            sd.trigger();
        });
        return ok(json!({ "ok": true }));
    }
    // PTQ connector: reads and fail-safe controls only.
    if p == "/api/ptq/status" {
        return ok(ptq::status(st).await?);
    }
    if p == "/api/ptq/overview" {
        return ok(ptq::overview(st).await?);
    }
    if p == "/api/ptq/check" && post {
        let r = async {
            let b = read_body(body, BODY_LIMIT).await?;
            ptq::check(st, Value::Object(b)).await
        }
        .await;
        return Ok(match r {
            Ok(v) => Reply::Json(200, v),
            Err(e) => {
                let d = e.details.as_deref().cloned().unwrap_or_else(ErrorDetails::default);
                let mut m = Map::new();
                m.insert("error".into(), json!(e.message));
                if let Some(c) = d.code {
                    m.insert("code".into(), json!(c));
                }
                m.insert("problems".into(), json!(d.problems));
                m.insert("notes".into(), json!(d.notes));
                Reply::Json(if e.status == 0 { 502 } else { e.status }, Value::Object(m))
            }
        });
    }
    if p == "/api/ptq/kill-switch" && post {
        return ok(ptq::engage_kill_switch(st).await?);
    }
    if let Some(m) = DISARM.captures(p) {
        if post {
            let id = jsval::decode_uri_component(&m[1]).map_err(|_| AppError::internal("URI malformed"))?;
            return ok(ptq::disarm(st, &id).await?);
        }
    }
    Ok(Reply::Json(404, json!({ "error": "Unknown endpoint" })))
}

fn health(st: &AppState) -> Value {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        o => o,
    };
    json!({
        "ok": true,
        "app": "quant-terminal",
        "root": st.cfg.root_label,
        "version": st.cfg.version,
        "node": format!("qt-engine {}", env!("CARGO_PKG_VERSION")),
        "platform": platform,
        "providers": providers::health(st),
        "feeds": crate::feeds::configured(st),
        "yahoo": if providers::yahoo_available(st) { "available" } else { "rate limited" },
        "alerts": alerts::active_count(st),
        "engine": "rust",
    })
}

async fn scan(st: &AppState, b: Map<String, Value>) -> Result<Reply> {
    let rules_ok = matches!(b.get("rules"), None | Some(Value::Null) | Some(Value::Array(_)));
    let Some(Value::Array(symbols)) = b.get("symbols") else {
        return Err(AppError::bad_request("Send { symbols: [...], rules: [...] }"));
    };
    if !rules_ok {
        return Err(AppError::bad_request("Send { symbols: [...], rules: [...] }"));
    }
    let rules_json = if jsval::truthy(b.get("rules")) { jsjson::stringify(&b["rules"]) } else { "[]".into() };
    let indicators_json = b.get("indicators").map(jsjson::stringify).unwrap_or_else(|| "null".into());
    let tf = jsval::or_str(b.get("tf"), "1D");
    let symbols: Vec<Value> = symbols.iter().take(150).cloned().collect();
    let results: Vec<String> = futures_util::stream::iter(symbols.into_iter().map(|symbol| {
        let (rules_json, indicators_json, tf) = (rules_json.clone(), indicators_json.clone(), tf.clone());
        async move {
            let sym_json = jsjson::stringify(&symbol);
            let err = |m: &str| format!("{{\"symbol\":{},\"error\":{}}}", sym_json, jsjson::quote(m));
            let raw = jsval::or_str(Some(&symbol), "");
            match providers::get_candles(st, &raw, &tf, 400.0).await {
                Err(e) => err(&e.message),
                Ok(c) => match st.maths.scan_eval(sym_json.clone(), &c.candles, indicators_json, rules_json).await {
                    Ok(t) => t,
                    Err(e) => err(&e.message),
                },
            }
        }
    }))
    .buffered(4)
    .collect()
    .await;
    Ok(Reply::RawJson(200, format!("[{}]", results.join(","))))
}

async fn backtest(st: &AppState, b: Map<String, Value>) -> Result<Reply> {
    let strategy = b.get("strategy");
    if !jsval::truthy(b.get("symbol")) || !matches!(strategy, Some(Value::Object(_))) {
        return Err(AppError::bad_request("Send { symbol, tf, strategy: { indicators, entryLong, exitLong, ... } }"));
    }
    let strategy = strategy.unwrap();
    let tf = jsval::or_str(b.get("tf"), "1D");
    let limit = if jsval::truthy(b.get("limit")) { jsval::to_number(b.get("limit")) } else { 1500.0 };
    let set = providers::get_candles(st, &jsval::to_string(b.get("symbol")), &tf, limit).await?;
    let candles = &set.candles;
    if candles.len() < 2 {
        return Err(AppError::new(422, "Not enough bars to test on"));
    }
    let (first, last) = (candles[0].time, candles[candles.len() - 1].time);
    let mut sub_bars: Option<Vec<series::Candle>> = None;
    if strategy.get("intrabar").and_then(Value::as_str) == Some("magnifier") {
        let sec = series::parse_tf(&tf).map_err(AppError::bad_request)?.seconds;
        let span = last - first + sec;
        if let Some((mtf, msec)) = st.maths.magnifier_tf(sec, span).await? {
            let r = providers::get_candles(st, &set.symbol, &mtf, (span / msec).ceil() + 10.0).await?;
            // A recorded futures day opens the evening before its date (22:00 or 23:00 UTC): line it up.
            // A recorded stock day opens after its date's midnight already.
            let shift = if sec >= 86_400.0 && crate::history::is_futures(&set.symbol) { 7200.0 } else { 0.0 };
            let moved = r.candles.into_iter().map(|c| series::Candle { time: c.time + shift, ..c });
            let sub: Vec<series::Candle> = moved.filter(|c| c.time >= first && c.time < last + sec).collect();
            sub_bars = Some(sub);
        }
    }
    let head = json!({
        "symbol": set.symbol,
        "tf": tf,
        "provider": set.provider,
        "bars": candles.len(),
        "from": jsjson::num(first),
        "to": jsjson::num(last),
    });
    let reply = st
        .maths
        .backtest_reply(&head, candles, strategy, sub_bars.as_deref(), jsval::truthy(b.get("equity")), jsval::truthy(b.get("quantChecks")))
        .await
        .map_err(|e| AppError::bad_request(e.message))?;
    Ok(Reply::RawJson(200, reply))
}

async fn import_signal(st: &AppState, raw_name: Option<&str>, body: &mut Option<Incoming>) -> Result<Reply> {
    let name = imports::clean_name(raw_name)?;
    let text = read_text(body, SIGNAL_LIMIT).await?;
    let sig = imports::parse_signals(&text)?;
    let file = format!("signal-{}.js", name.to_lowercase());
    let source = imports::signal_indicator_source(&name, &sig, raw_name)?;
    if let Err(error) = custom::save_and_load(st, &file, source.as_bytes()).await? {
        return Err(AppError::bad_request(error));
    }
    let id = custom::id_of(&file);
    ok(json!({
        "ok": true,
        "name": name,
        "id": id,
        "file": file,
        "rows": sig.rows,
        "changes": sig.changes.len(),
        "from": jsjson::num(sig.from),
        "to": jsjson::num(sig.to),
        "strategy": imports::signal_strategy(&id),
    }))
}

async fn webhook_test(st: &AppState, hook: &str) -> Result<Reply> {
    let body = jsjson::stringify(&json!({ "text": "Quant Terminal test alert", "content": "Quant Terminal test alert" }));
    let r = st
        .net
        .client()
        .post(hook)
        .header("Content-Type", "application/json")
        .body(body)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| AppError::internal(if e.is_timeout() { "The operation was aborted due to timeout" } else { "fetch failed" }))?;
    ok(json!({ "ok": r.status().is_success(), "status": r.status().as_u16() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_follows_server_js() {
        let none: Vec<String> = vec![];
        assert!(allowed("GET", Some("127.0.0.1:3877"), None, None, &none));
        assert!(allowed("GET", Some("localhost"), None, None, &none));
        assert!(allowed("GET", Some("[::1]:3877"), None, None, &none));
        assert!(!allowed("GET", Some("evil.com:3877"), None, None, &none));
        assert!(!allowed("GET", None, None, None, &none));
        assert!(!allowed("GET", Some("192.168.0.5:3877"), None, None, &none));
        assert!(allowed("GET", Some("192.168.0.5:3877"), None, None, &["192.168.0.5".to_string()]));
        // writes
        assert!(!allowed("PUT", Some("127.0.0.1:3877"), None, None, &none));
        assert!(!allowed("POST", Some("127.0.0.1:3877"), Some("2"), None, &none));
        assert!(allowed("POST", Some("127.0.0.1:3877"), Some("1"), None, &none));
        assert!(allowed("POST", Some("127.0.0.1:3877"), Some("1"), Some("http://127.0.0.1:3877"), &none));
        assert!(!allowed("POST", Some("127.0.0.1:3877"), Some("1"), Some("http://localhost:3877"), &none));
        assert!(!allowed("POST", Some("127.0.0.1:3877"), Some("1"), Some("null"), &none));
        assert!(!allowed("POST", Some("127.0.0.1:3877"), Some("1"), Some("https://evil.com"), &none));
        assert!(allowed("HEAD", Some("localhost:1"), None, None, &none));
        assert!(allowed("POST", Some("localhost"), Some("1"), Some("http://localhost:80"), &none));
    }

    #[test]
    fn static_files_stay_in_their_folder() {
        let base = Path::new("/srv/qt/public");
        assert_eq!(static_path(base, "index.html"), Ok("/srv/qt/public/index.html".into()));
        assert_eq!(static_path(base, "js/../index.html"), Ok("/srv/qt/public/index.html".into()));
        assert_eq!(static_path(base, "../../server.js"), Err(403));
        assert_eq!(static_path(base, "../public2/x"), Err(403));
        assert_eq!(static_path(base, ""), Err(403));
        assert_eq!(static_path(base, "..\\server.js"), Ok("/srv/qt/public/..\\server.js".into()));
        assert_eq!(static_path(base, "/x.js"), Ok("/srv/qt/public/x.js".into()));
        assert_eq!(static_path(base, "js/"), Err(404));
        assert_eq!(static_path(Path::new("/srv/qt/custom"), "../../../etc/passwd"), Err(403));
        assert_eq!(extname("/a/b/app.min.js"), ".js");
        assert_eq!(extname("/a/.bashrc"), "");
        assert_eq!(mime(extname("/a/index.html")), "text/html; charset=utf-8");
        assert_eq!(mime(""), "application/octet-stream");
    }
}
