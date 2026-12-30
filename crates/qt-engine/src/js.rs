//! The JavaScript host: the original maths code (`public/lib/indicators.js`, `backtest.js`,
//! `quant.js`, `series.js`) and the custom indicator files, run unchanged in embedded QuickJS.
//!
//! One dedicated OS thread owns the QuickJS runtime; async callers send it a job and `await` the
//! reply. Every job runs under a deadline ([`DEFAULT_DEADLINE`], [`CUSTOM_DEADLINE`] for loading a
//! custom indicator); past it QuickJS aborts the running code and the call returns
//! [`JsErrorKind::Timeout`]. A thrown error, a timeout or even a panic in one call never stops the
//! thread: the next call works (tested below).
//!
//! Data goes in as JSON text and comes out as JSON text made by `JSON.stringify` inside JS, so the
//! numbers in an answer are byte-identical to Node's. The JS side of each operation is in
//! `src/js/host.js`; [`JsHost::snippet`] runs ad-hoc JS for later modules.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rquickjs::function::Rest;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Function, IntoJs, Module, Object, Runtime, Value};
use serde_json::Value as Json;
use tokio::sync::oneshot;

/// How long one call may run.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(30);
/// How long loading and checking one custom indicator may take (its trial run included).
pub const CUSTOM_DEADLINE: Duration = Duration::from_secs(5);
/// Native stack of the JS thread, and the part of it QuickJS may use.
const THREAD_STACK: usize = 64 << 20;
const JS_STACK: usize = 48 << 20;
/// Heap cap: past it an allocation throws "out of memory" instead of taking the machine down.
const JS_MEMORY: usize = 3 << 30;

const HOST_FILE: &str = "__qt_host__.js";
const HOST_SOURCE: &str = include_str!("js/host.js");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsErrorKind {
    /// The JS threw: `message` is `e.message`.
    Exception,
    /// The deadline passed and the code was stopped.
    Timeout,
    /// The JS thread is gone (only after a failed start or at shutdown).
    Stopped,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JsError {
    pub kind: JsErrorKind,
    pub message: String,
}

impl std::fmt::Display for JsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for JsError {}

impl JsError {
    pub(crate) fn exception(m: impl Into<String>) -> Self {
        JsError { kind: JsErrorKind::Exception, message: m.into() }
    }
    fn stopped() -> Self {
        JsError { kind: JsErrorKind::Stopped, message: "The JavaScript engine has stopped".into() }
    }
    fn timeout(limit: Duration) -> Self {
        let s = limit.as_secs_f64();
        JsError {
            kind: JsErrorKind::Timeout,
            message: format!(
                "Stopped after {} second{}: it never finished (is there an endless loop?)",
                crate::jsjson::number_to_string(s),
                if s == 1.0 { "" } else { "s" }
            ),
        }
    }
}

/// An argument to a host.js export.
#[derive(Debug, Clone)]
pub enum JsArg {
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
}
impl From<&str> for JsArg {
    fn from(s: &str) -> Self {
        JsArg::Str(s.to_string())
    }
}
impl From<String> for JsArg {
    fn from(s: String) -> Self {
        JsArg::Str(s)
    }
}
impl From<f64> for JsArg {
    fn from(x: f64) -> Self {
        JsArg::Num(x)
    }
}
impl From<bool> for JsArg {
    fn from(b: bool) -> Self {
        JsArg::Bool(b)
    }
}
impl From<Option<String>> for JsArg {
    fn from(s: Option<String>) -> Self {
        s.map(JsArg::Str).unwrap_or(JsArg::Null)
    }
}

type Job = Box<dyn FnOnce(&Engine) + Send>;

/// Cheap to clone; all clones talk to the same JS thread. The thread ends when the last clone drops.
#[derive(Clone)]
pub struct JsHost {
    tx: mpsc::Sender<Job>,
    /// Goes up each time the indicator registry changes (a custom indicator loaded or removed), so
    /// the Rust maths knows when its copy of the custom indicators' descriptions is stale.
    registry_version: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl std::fmt::Debug for JsHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JsHost")
    }
}

impl JsHost {
    /// Starts the JS thread and imports the libs from `lib_dir` (`<public>/lib`). Blocks until they
    /// have loaded; an error says which file failed.
    pub fn start(lib_dir: &Path) -> Result<JsHost, String> {
        let lib_dir = lib_dir
            .canonicalize()
            .map_err(|e| format!("The screens' lib folder {} can't be read: {e}", lib_dir.display()))?;
        let (tx, rx) = mpsc::channel::<Job>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("qt-js".into())
            .stack_size(THREAD_STACK)
            .spawn(move || {
                let engine = match Engine::new(&lib_dir) {
                    Ok(e) => {
                        let _ = ready_tx.send(Ok(()));
                        e
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                while let Ok(job) = rx.recv() {
                    job(&engine);
                }
            })
            .map_err(|e| format!("couldn't start the JavaScript thread: {e}"))?;
        ready_rx.recv().map_err(|_| "the JavaScript thread died while starting".to_string())??;
        Ok(JsHost { tx, registry_version: Default::default() })
    }

    /// See the field: a number that changes whenever a custom indicator is loaded or removed.
    pub fn registry_version(&self) -> u64 {
        self.registry_version.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// As [`JsHost::call`], for a thread that may block (inside `spawn_blocking`; never on an
    /// async worker, never on the JS thread itself). The Rust maths uses it to run a custom
    /// indicator in the middle of its own work.
    pub fn call_blocking(&self, op: &'static str, args: Vec<JsArg>, limit: Duration) -> Result<String, JsError> {
        let (tx, rx) = mpsc::channel();
        let job: Job = Box::new(move |eng| {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eng.call(op, &args, limit)))
                .unwrap_or_else(|_| Err(JsError::exception("The JavaScript engine hit an internal error")));
            let _ = tx.send(r);
        });
        self.tx.send(job).map_err(|_| JsError::stopped())?;
        rx.recv().map_err(|_| JsError::stopped())?
    }

    /// Runs `f` on the JS thread and waits for it.
    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Engine) -> Result<T, JsError> + Send + 'static,
    ) -> Result<T, JsError> {
        let (tx, rx) = oneshot::channel();
        let job: Job = Box::new(move |eng| {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(eng)))
                .unwrap_or_else(|_| Err(JsError::exception("The JavaScript engine hit an internal error")));
            let _ = tx.send(r);
        });
        self.tx.send(job).map_err(|_| JsError::stopped())?;
        rx.await.map_err(|_| JsError::stopped())?
    }

    /// Calls `export function <op>(...args)` of host.js; it returns JSON text.
    pub async fn call(&self, op: &'static str, args: Vec<JsArg>, limit: Duration) -> Result<String, JsError> {
        self.run(move |e| e.call(op, &args, limit)).await
    }

    /// `GET /api/indicators`: JSON text, exactly what server.js sends.
    pub async fn list_indicators(&self) -> Result<String, JsError> {
        self.call("listIndicators", vec![], DEFAULT_DEADLINE).await
    }

    /// How many indicators are registered (built-in + custom).
    pub async fn indicator_count(&self) -> Result<usize, JsError> {
        let t = self.call("indicatorCount", vec![], DEFAULT_DEADLINE).await?;
        t.parse().map_err(|_| JsError::exception(format!("bad count {t}")))
    }

    /// server.js `loadCustom`: import `path` as a fresh module (`?v=<version>` busts the module
    /// cache) and `registerIndicator({ ...mod.default, id })`, under [`CUSTOM_DEADLINE`]. `Err` holds
    /// the message the reference keeps in `customErrors`.
    pub async fn load_custom(&self, path: PathBuf, id: String, version: String) -> Result<(), JsError> {
        let r = self.run(move |e| e.load_custom(&path, &id, &version, CUSTOM_DEADLINE)).await;
        self.registry_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        r
    }

    /// Removes a custom indicator from the registry. The reference never does this (a deleted
    /// file's indicator stays until restart), so the routes don't call it.
    pub async fn unregister_custom(&self, id: &str) -> Result<bool, JsError> {
        let r = self.call("unregisterCustom", vec![id.into()], DEFAULT_DEADLINE).await;
        self.registry_version.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(r? == "true")
    }

    /// The whole `POST /api/backtest` answer: `head_json` is `{"symbol","tf","provider","bars",
    /// "from","to"}`; then `stats`, `trades`, `equity` (when `with_equity`) and `quantChecks` (when
    /// `with_quant`), as server.js builds it. Errors are what backtest()/quantChecks() threw (the
    /// route answers them with 400).
    pub async fn backtest_reply(
        &self,
        head_json: String,
        candles_json: String,
        strategy_json: String,
        sub_bars_json: Option<String>,
        with_equity: bool,
        with_quant: bool,
    ) -> Result<String, JsError> {
        let args = vec![
            head_json.into(),
            candles_json.into(),
            strategy_json.into(),
            sub_bars_json.into(),
            with_equity.into(),
            with_quant.into(),
        ];
        self.call("backtestReply", args, DEFAULT_DEADLINE).await
    }

    /// `backtest(candles, strategy, { subBars })` -> `{"stats","trades","equity"}`.
    pub async fn backtest(&self, candles_json: String, strategy_json: String, sub_bars_json: Option<String>) -> Result<String, JsError> {
        self.call("backtest", vec![candles_json.into(), strategy_json.into(), sub_bars_json.into()], DEFAULT_DEADLINE).await
    }

    /// `quantChecks(candles, strategy, { subBars })` -> `{"passed","total","gates":[{label,value,
    /// pass}],"walkForward","monteCarlo"}` (the shape /api/backtest sends).
    pub async fn quant_checks(&self, candles_json: String, strategy_json: String, sub_bars_json: Option<String>) -> Result<String, JsError> {
        self.call("quantChecks", vec![candles_json.into(), strategy_json.into(), sub_bars_json.into()], DEFAULT_DEADLINE).await
    }

    /// `magnifierTf(tfSeconds, spanSeconds)` -> `Some((tf, seconds))` or `None`.
    pub async fn magnifier_tf(&self, tf_seconds: f64, span_seconds: f64) -> Result<Option<(String, f64)>, JsError> {
        let t = self.call("magnifierTf", vec![tf_seconds.into(), span_seconds.into()], DEFAULT_DEADLINE).await?;
        let v: Json = serde_json::from_str(&t).map_err(|e| JsError::exception(e.to_string()))?;
        Ok(v.get("tf").and_then(|x| x.as_str()).map(|tf| (tf.to_string(), v["seconds"].as_f64().unwrap_or(f64::NAN))))
    }

    /// `parseTf(tf)` in JS: JSON `{"n","unit","seconds"}`. (series::parse_tf is the native twin.)
    pub async fn parse_tf(&self, tf: &str) -> Result<String, JsError> {
        self.call("parseTf", vec![tf.into()], DEFAULT_DEADLINE).await
    }

    /// One symbol of `POST /api/scan`: `{"symbol","pass","passes","close"}`, or
    /// `{"symbol","error"}` when a rule or indicator threw (as server.js catches it).
    /// `symbol_json` is the symbol as the request sent it (JSON); `indicators_json` is
    /// `body.indicators` as JSON ("null" if absent); `rules_json` is the rules array. A timeout
    /// comes back as `Err` (the route turns it into `{symbol, error}` too).
    pub async fn scan_eval(&self, symbol_json: String, candles_json: String, indicators_json: String, rules_json: String) -> Result<String, JsError> {
        self.call("scanEval", vec![symbol_json.into(), candles_json.into(), indicators_json.into(), rules_json.into()], DEFAULT_DEADLINE).await
    }

    /// What alerts.js `evaluateOnce` computes for one alert on one symbol:
    ///
    /// ```text
    /// make  = conditionFn(bars, a.indicators)          // indicators_json: "null" when undefined
    /// tests = conditionsOf(a).map(c => make(c))        // conditions_json: that array
    /// test(index) with match === "any" ? some : every  // index: bars.length - 1, or - 2 for oncePerBarClose
    /// ```
    ///
    /// `Ok(true/false)` is the test result; `Err` (Exception) is what conditionFn threw, which
    /// alerts.js stores as `a.error`.
    pub async fn condition_check(
        &self,
        candles_json: String,
        indicators_json: String,
        conditions_json: String,
        match_: &str,
        index: f64,
    ) -> Result<bool, JsError> {
        let args = vec![candles_json.into(), indicators_json.into(), conditions_json.into(), match_.into(), index.into()];
        Ok(self.call("conditionCheck", args, DEFAULT_DEADLINE).await? == "true")
    }

    /// alerts.js `validate()`'s check of one condition: `conditionFn(PROBE, a.indicators || {})(c)(299)`
    /// on the same 300-bar synthetic series. `Err` holds the message validate() turns into a 400.
    pub async fn condition_probe(&self, indicators_json: String, condition_json: String) -> Result<(), JsError> {
        self.call("conditionProbe", vec![indicators_json.into(), condition_json.into()], DEFAULT_DEADLINE).await?;
        Ok(())
    }

    /// What ptq.js reads from `BY_ID[id]`: `{"id","name","inputs":[{key,type,default,options?}],
    /// "outputs":[keys]}`, or `None` when no indicator has that id.
    pub async fn indicator_meta(&self, id: &str) -> Result<Option<Json>, JsError> {
        let t = self.call("indicatorMeta", vec![id.into()], DEFAULT_DEADLINE).await?;
        let v: Json = crate::jsjson::parse(&t).map_err(|e| JsError::exception(e.to_string()))?;
        Ok((!v.is_null()).then_some(v))
    }

    /// indicators.js `defaults(id)`: `{ inputKey: default }` (`{}` for an unknown id).
    pub async fn indicator_defaults(&self, id: &str) -> Result<Json, JsError> {
        let t = self.call("indicatorDefaults", vec![id.into()], DEFAULT_DEADLINE).await?;
        crate::jsjson::parse(&t).map_err(|e| JsError::exception(e.to_string()))
    }

    /// `compute(id, bars, params)`: JSON text of the indicator's outputs.
    pub async fn compute(&self, id: &str, candles_json: String, params_json: Option<String>) -> Result<String, JsError> {
        self.call("compute", vec![id.into(), candles_json.into(), params_json.into()], DEFAULT_DEADLINE).await
    }

    /// Runs `src`, a JS function expression `(lib, ...args) => result`, with
    /// `lib = { indicators, backtest, quant, series }` (the module namespaces) and `args`. A string
    /// result is returned as is; anything else as `JSON.stringify(result)`. Compiled once per
    /// distinct `src`. For later modules that need something host.js doesn't offer.
    pub async fn snippet(&self, src: &str, args: Vec<JsArg>, limit: Duration) -> Result<String, JsError> {
        let mut all = vec![JsArg::Str(src.to_string())];
        all.extend(args);
        self.call("snippet", all, limit).await
    }
}

// ---------------------------------------------------------------- the JS thread

type Deadline = Rc<Cell<Option<Instant>>>;

struct Engine {
    _rt: Runtime,
    ctx: Context,
    deadline: Deadline,
}

fn split_query(name: &str) -> (&str, &str) {
    match name.find('?') {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, ""),
    }
}

/// Resolves `./x.js` against the importing module and absolute paths as they are, to ONE canonical
/// path per file: QuickJS caches modules by name, and two names would make two indicator
/// registries. A `?v=N` suffix (the cache-buster loadCustom uses) is kept in the name.
struct FsResolver {
    host_name: String,
}

impl Resolver for FsResolver {
    fn resolve<'js>(&mut self, _ctx: &Ctx<'js>, base: &str, name: &str, _a: Option<ImportAttributes<'js>>) -> rquickjs::Result<String> {
        if name == self.host_name {
            return Ok(name.to_string());
        }
        let (path, query) = split_query(name);
        let full = if path.starts_with("./") || path.starts_with("../") {
            let (base_path, _) = split_query(base);
            Path::new(base_path).parent().unwrap_or(Path::new(".")).join(path)
        } else if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            return Err(rquickjs::Error::new_resolving(base, name));
        };
        let canon = full.canonicalize().map_err(|_| rquickjs::Error::new_resolving(base, name))?;
        Ok(format!("{}{}", canon.display(), query))
    }
}

/// Reads the file (query stripped) and declares it as a module under its resolved name; the host
/// module comes from the binary.
struct FsLoader {
    host_name: String,
}

impl Loader for FsLoader {
    fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str, _a: Option<ImportAttributes<'js>>) -> rquickjs::Result<Module<'js>> {
        if name == self.host_name {
            return Module::declare(ctx.clone(), name, HOST_SOURCE);
        }
        let (path, _) = split_query(name);
        let source = std::fs::read(path)?;
        Module::declare(ctx.clone(), name, source)
    }
}

const SHIMS: &str = r#"
if (typeof console === "undefined") {
  const f = (lvl) => (...a) => __qtLog(lvl, a.map((x) => typeof x === "string" ? x : JSON.stringify(x)).join(" "));
  globalThis.console = { log: f("log"), info: f("info"), warn: f("warn"), error: f("error"), debug: f("debug") };
}
// quant.js withParams() clones a plain-JSON strategy; a JSON round trip is enough for that.
if (typeof structuredClone === "undefined")
  globalThis.structuredClone = (v) => v === undefined ? undefined : JSON.parse(JSON.stringify(v));
undefined
"#;

/// The message of a caught JS error (`e.message`, or `String(e)` for a thrown non-Error).
fn caught_message(e: CaughtError<'_>) -> String {
    match e {
        CaughtError::Exception(ex) => ex.message().unwrap_or_default(),
        CaughtError::Value(v) => v
            .as_string()
            .and_then(|s| s.to_string().ok())
            .or_else(|| v.as_number().map(crate::jsjson::number_to_string))
            .unwrap_or_else(|| format!("{v:?}")),
        CaughtError::Error(e) => e.to_string(),
    }
}

impl Engine {
    fn new(lib_dir: &Path) -> Result<Engine, String> {
        let host_name = lib_dir.join(HOST_FILE).display().to_string();
        let rt = Runtime::new().map_err(|e| e.to_string())?;
        rt.set_memory_limit(JS_MEMORY);
        rt.set_max_stack_size(JS_STACK);
        rt.set_loader(FsResolver { host_name: host_name.clone() }, FsLoader { host_name: host_name.clone() });
        let deadline: Deadline = Rc::new(Cell::new(None));
        let dl = deadline.clone();
        rt.set_interrupt_handler(Some(Box::new(move || dl.get().is_some_and(|d| Instant::now() >= d))));
        let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
        ctx.with(|ctx| -> Result<(), String> {
            let log = Function::new(ctx.clone(), |level: String, msg: String| {
                eprintln!("[custom indicator {level}] {msg}");
            })
            .map_err(|e| e.to_string())?;
            ctx.globals().set("__qtLog", log).map_err(|e| e.to_string())?;
            ctx.eval::<(), _>(SHIMS).catch(&ctx).map_err(|e| format!("shims: {}", caught_message(e)))?;
            let ns: Object = Module::import(&ctx, host_name.as_str())
                .and_then(|p| p.finish::<Object>())
                .catch(&ctx)
                .map_err(|e| format!("loading {}: {}", lib_dir.display(), caught_message(e)))?;
            ctx.globals().set("__qtHost", ns).map_err(|e| e.to_string())?;
            Ok(())
        })?;
        Ok(Engine { _rt: rt, ctx, deadline })
    }

    /// Runs `f` with the deadline set; any JS error becomes a [`JsError`].
    fn guarded<T>(&self, limit: Duration, f: impl for<'js> FnOnce(&Ctx<'js>) -> rquickjs::Result<T>) -> Result<T, JsError> {
        let until = Instant::now() + limit;
        self.deadline.set(Some(until));
        let r = self.ctx.with(|ctx| f(&ctx).catch(&ctx).map_err(caught_message));
        self.deadline.set(None);
        r.map_err(|m| if Instant::now() >= until { JsError::timeout(limit) } else { JsError::exception(m) })
    }

    fn call(&self, op: &str, args: &[JsArg], limit: Duration) -> Result<String, JsError> {
        self.guarded(limit, |ctx| {
            let host: Object = ctx.globals().get("__qtHost")?;
            let f: Function = host.get(op)?;
            let mut vals: Vec<Value> = Vec::with_capacity(args.len());
            for a in args {
                vals.push(match a {
                    JsArg::Str(s) => s.as_str().into_js(ctx)?,
                    JsArg::Num(x) => (*x).into_js(ctx)?,
                    JsArg::Bool(b) => (*b).into_js(ctx)?,
                    JsArg::Null => Value::new_null(ctx.clone()),
                });
            }
            let v: Value = f.call((Rest(vals),))?;
            match v.as_string() {
                Some(s) => s.to_string(),
                None => Err(rquickjs::Error::new_from_js("value", "string")),
            }
        })
    }

    fn load_custom(&self, path: &Path, id: &str, version: &str, limit: Duration) -> Result<(), JsError> {
        let spec = format!("{}?v={}", path.display(), version);
        self.guarded(limit, |ctx| {
            let ns: Object = Module::import(ctx, spec.as_str())?.finish::<Object>()?;
            let host: Object = ctx.globals().get("__qtHost")?;
            let f: Function = host.get("registerCustom")?;
            f.call::<_, Value>((ns, id))?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib_dir() -> Option<PathBuf> {
        let r = std::env::var("QT_REFERENCE").ok()?;
        Some(PathBuf::from(r).join("public/lib"))
    }

    #[tokio::test]
    async fn errors_and_timeouts_never_poison_the_host() {
        let Some(lib) = lib_dir() else { return eprintln!("QT_REFERENCE not set; skipped") };
        let js = JsHost::start(&lib).unwrap();
        let n = js.indicator_count().await.unwrap();
        assert!(n > 50);
        let e = js.snippet("(lib) => { throw new Error('boom') }", vec![], DEFAULT_DEADLINE).await.unwrap_err();
        assert_eq!(e, JsError { kind: JsErrorKind::Exception, message: "boom".into() });
        let t = Instant::now();
        let e = js.snippet("(lib) => { while (true) {} }", vec![], Duration::from_millis(300)).await.unwrap_err();
        assert_eq!(e.kind, JsErrorKind::Timeout);
        assert!(t.elapsed() < Duration::from_secs(5));
        assert_eq!(js.indicator_count().await.unwrap(), n, "still works after a timeout");
        assert_eq!(js.snippet("(lib, a, b) => a + b", vec![JsArg::Num(2.0), JsArg::Num(3.0)], DEFAULT_DEADLINE).await.unwrap(), "5");
        let tf = js.parse_tf("15m").await.unwrap();
        assert_eq!(tf, r#"{"n":15,"unit":"m","seconds":900}"#);
        assert_eq!(js.parse_tf("banana").await.unwrap_err().message, "Bad timeframe \"banana\". Use forms like 1s, 5m, 4h, 1D, 1W, 1M.");
    }
}
