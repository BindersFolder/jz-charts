//! [`Maths`]: what the routes and the alerts loop call for maths. Each method answers exactly what
//! the same-named `JsHost` method answers (same JSON text, same error messages); it computes in
//! Rust when it can and hands the call to QuickJS when a port says [`MathsError::Fallback`], when
//! the Rust code panics, or when `QT_MATHS=js`.
//!
//! The Rust work runs on a blocking thread (`spawn_blocking`): it is CPU work, and a custom
//! indicator in a strategy makes it wait on the JS thread.

use super::backtest::{self, Conditions};
use super::registry::{self, Meta};
use super::{custom, quant, Candle, Customs, JsVal, MathsError, Obj, Result as MResult};
use crate::js::{JsArg, JsError, JsHost, DEFAULT_DEADLINE};
use crate::{jsjson, series};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// Which maths answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The Rust ports (QuickJS for custom indicators and for what the ports don't cover).
    Rust,
    /// Everything in QuickJS, as before the port (`QT_MATHS=js`).
    Js,
}

impl Mode {
    /// From the environment: `QT_MATHS=js` is [`Mode::Js`], anything else [`Mode::Rust`].
    pub fn from_env() -> Mode {
        match std::env::var("QT_MATHS") {
            Ok(v) if v.trim().eq_ignore_ascii_case("js") => Mode::Js,
            _ => Mode::Rust,
        }
    }
}

/// How calls were answered since the start (for tests and the speed table).
#[derive(Debug, Default)]
pub struct Counters {
    /// Answered by the Rust maths.
    pub native: AtomicU64,
    /// Handed to QuickJS because a port said so.
    pub fallback: AtomicU64,
    /// Handed to QuickJS because the Rust code panicked (a bug: tests expect 0).
    pub panics: AtomicU64,
    last_fallback: Mutex<String>,
}

impl Counters {
    /// `(native, fallback, panics)`.
    pub fn snapshot(&self) -> (u64, u64, u64) {
        (self.native.load(Ordering::SeqCst), self.fallback.load(Ordering::SeqCst), self.panics.load(Ordering::SeqCst))
    }
    /// Why the latest fallback happened.
    pub fn last_fallback(&self) -> String {
        self.last_fallback.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// The custom indicators, read from QuickJS and kept until its registry changes.
struct CustomRegistry {
    js: JsHost,
    /// `(registry version it was read at, by id, in INDICATORS order)`.
    cache: RwLock<Option<(u64, HashMap<String, Arc<Meta>>, Vec<Arc<Meta>>)>>,
}

impl CustomRegistry {
    /// The current custom indicators. Blocks on the JS thread when the registry has changed.
    fn current(&self) -> (HashMap<String, Arc<Meta>>, Vec<Arc<Meta>>) {
        let version = self.js.registry_version();
        if let Some((v, by_id, list)) = &*self.cache.read().unwrap_or_else(|e| e.into_inner()) {
            if *v == version {
                return (by_id.clone(), list.clone());
            }
        }
        let list: Vec<Arc<Meta>> = self
            .js
            .call_blocking("customSnapshot", vec![], DEFAULT_DEADLINE)
            .ok()
            .and_then(|t| jsjson::parse(&t).ok())
            .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|d| Meta::from_json(d, true)).map(Arc::new).collect()))
            .unwrap_or_default();
        let by_id: HashMap<String, Arc<Meta>> = list.iter().map(|m| (m.id.clone(), m.clone())).collect();
        *self.cache.write().unwrap_or_else(|e| e.into_inner()) = Some((version, by_id.clone(), list.clone()));
        (by_id, list)
    }
}

/// [`Customs`] for one call: the custom indicators as they are when the call starts, and the
/// bars' JSON made once however many times a custom indicator runs.
struct CallEnv {
    js: JsHost,
    by_id: HashMap<String, Arc<Meta>>,
    bars_json: Mutex<Option<(usize, usize, Arc<String>)>>,
}

impl Customs for CallEnv {
    fn meta(&self, id: &str) -> Option<Arc<Meta>> {
        self.by_id.get(id).cloned()
    }

    fn compute(&self, id: &str, bars: &[Candle], params: Option<&Value>) -> MResult<JsVal> {
        let key = (bars.as_ptr() as usize, bars.len());
        let json = {
            let mut slot = self.bars_json.lock().unwrap_or_else(|e| e.into_inner());
            match &*slot {
                Some((p, n, j)) if (*p, *n) == key => j.clone(),
                _ => {
                    let j = Arc::new(series::candles_json(bars));
                    *slot = Some((key.0, key.1, j.clone()));
                    j
                }
            }
        };
        let args = vec![JsArg::Str(id.to_string()), JsArg::Str((*json).clone()), params.map(jsjson::stringify).into()];
        match self.js.call_blocking("customSeries", args, DEFAULT_DEADLINE) {
            Ok(text) => custom::decode(&text),
            Err(e) => Err(MathsError::Js(e)),
        }
    }
}

/// Cheap to clone; all clones share the counters and the custom-indicator cache.
#[derive(Clone)]
pub struct Maths {
    mode: Mode,
    js: JsHost,
    customs: Arc<CustomRegistry>,
    counters: Arc<Counters>,
    probe: Arc<OnceLock<Arc<Vec<Candle>>>>,
}

impl std::fmt::Debug for Maths {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Maths({:?})", self.mode)
    }
}

/// `JSON.parse(text)` of an argument the JS host would parse (`None` stays `None`).
fn parse(text: &str) -> MResult<Value> {
    jsjson::parse(text).map_err(|e| MathsError::Fallback(format!("an argument didn't parse: {e}")))
}

fn thrown(m: impl Into<String>) -> JsError {
    JsError::exception(m)
}

impl Maths {
    /// With the mode the environment asks for (`QT_MATHS`).
    pub fn new(js: JsHost) -> Maths {
        Maths::with_mode(js, Mode::from_env())
    }

    pub fn with_mode(js: JsHost, mode: Mode) -> Maths {
        Maths {
            mode,
            customs: Arc::new(CustomRegistry { js: js.clone(), cache: RwLock::new(None) }),
            js,
            counters: Arc::default(),
            probe: Arc::default(),
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn counters(&self) -> &Counters {
        &self.counters
    }

    /// Runs `f` with the custom indicators as the ports see them. Blocks (it may wait on the JS
    /// thread): call it from `spawn_blocking`. For tests and benchmarks; the methods below are what
    /// the engine uses.
    pub fn with_customs<T>(&self, f: impl FnOnce(&dyn Customs) -> T) -> T {
        let env = CallEnv { js: self.js.clone(), by_id: self.customs.current().0, bars_json: Mutex::new(None) };
        f(&env)
    }

    /// Runs `f` (Rust maths) on a blocking thread. `Ok(None)` means "ask QuickJS": the mode is
    /// [`Mode::Js`], a port fell back, or the Rust code panicked.
    async fn native<T, F>(&self, f: F) -> Result<Option<T>, JsError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Customs) -> MResult<T> + Send + 'static,
    {
        if self.mode == Mode::Js {
            return Ok(None);
        }
        let (js, customs) = (self.js.clone(), self.customs.clone());
        let joined = tokio::task::spawn_blocking(move || {
            let env = CallEnv { js, by_id: customs.current().0, bars_json: Mutex::new(None) };
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&env)))
        })
        .await;
        let c = &self.counters;
        match joined {
            Ok(Ok(Ok(v))) => {
                c.native.fetch_add(1, Ordering::SeqCst);
                Ok(Some(v))
            }
            Ok(Ok(Err(MathsError::Thrown(m)))) => {
                c.native.fetch_add(1, Ordering::SeqCst);
                Err(thrown(m))
            }
            Ok(Ok(Err(MathsError::Js(e)))) => {
                c.native.fetch_add(1, Ordering::SeqCst);
                Err(e)
            }
            Ok(Ok(Err(MathsError::Fallback(why)))) => {
                c.fallback.fetch_add(1, Ordering::SeqCst);
                if std::env::var_os("QT_MATHS_LOG").is_some() {
                    eprintln!("[maths] QuickJS answers this one: {why}");
                }
                *c.last_fallback.lock().unwrap_or_else(|e| e.into_inner()) = why;
                Ok(None)
            }
            Ok(Err(_)) | Err(_) => {
                c.panics.fetch_add(1, Ordering::SeqCst);
                eprintln!("[maths] the Rust maths hit an internal error; QuickJS answers this one");
                *c.last_fallback.lock().unwrap_or_else(|e| e.into_inner()) = "panic".into();
                Ok(None)
            }
        }
    }

    /// `GET /api/indicators`: the built-ins from the Rust registry, custom indicators from QuickJS
    /// (one replacing a built-in of the same id in place, the rest after, as `registerIndicator`
    /// leaves `INDICATORS`).
    pub async fn list_indicators(&self) -> Result<String, JsError> {
        if self.mode == Mode::Js {
            return self.js.list_indicators().await;
        }
        let customs = self.customs.clone();
        let listed = tokio::task::spawn_blocking(move || {
            let (by_id, list) = customs.current();
            let mut out: Vec<Value> =
                registry::builtins().iter().map(|b| by_id.get(&b.meta.id).map(|c| c.list_entry()).unwrap_or_else(|| b.meta.list_entry())).collect();
            out.extend(list.iter().filter(|c| registry::builtin(&c.id).is_none()).map(|c| c.list_entry()));
            jsjson::stringify(&Value::Array(out))
        })
        .await;
        match listed {
            Ok(text) => {
                self.counters.native.fetch_add(1, Ordering::SeqCst);
                Ok(text)
            }
            Err(_) => self.js.list_indicators().await,
        }
    }

    /// How many indicators are registered (built-in + custom).
    pub async fn indicator_count(&self) -> Result<usize, JsError> {
        self.js.indicator_count().await
    }

    /// What ptq.js reads from `BY_ID[id]` (see `JsHost::indicator_meta`).
    pub async fn indicator_meta(&self, id: &str) -> Result<Option<Value>, JsError> {
        let key = id.to_string();
        let r = self
            .native(move |env| {
                if super::OBJECT_PROTO_KEYS.contains(&key.as_str()) {
                    return super::fallback("an Object.prototype name as an indicator id");
                }
                Ok(registry::meta(&key, env).map(|m| m.list_entry()))
            })
            .await?;
        match r {
            Some(v) => Ok(v),
            None => self.js.indicator_meta(id).await,
        }
    }

    /// indicators.js `defaults(id)`.
    pub async fn indicator_defaults(&self, id: &str) -> Result<Value, JsError> {
        let key = id.to_string();
        let r = self
            .native(move |env| {
                if super::OBJECT_PROTO_KEYS.contains(&key.as_str()) {
                    return super::fallback("an Object.prototype name as an indicator id");
                }
                Ok(Value::Object(registry::defaults(&key, env)))
            })
            .await?;
        match r {
            Some(v) => Ok(v),
            None => self.js.indicator_defaults(id).await,
        }
    }

    /// `compute(id, bars, params)` as JSON text (see `JsHost::compute`). A custom indicator's
    /// outputs are printed by QuickJS itself.
    pub async fn compute(&self, id: &str, bars: &[Candle], params_json: Option<String>) -> Result<String, JsError> {
        let (key, owned, pj) = (id.to_string(), bars.to_vec(), params_json.clone());
        let r = self
            .native(move |env| {
                if env.meta(&key).is_some() {
                    return super::fallback("a custom indicator prints its own outputs");
                }
                let params = pj.as_deref().map(parse).transpose()?;
                // host.js: `parse(paramsJ) ?? {}`.
                let params = params.as_ref().filter(|v| !v.is_null());
                Ok(registry::compute(&key, &owned, params, env)?.to_json())
            })
            .await?;
        match r {
            Some(t) => Ok(t),
            None => self.js.compute(id, series::candles_json(bars), params_json).await,
        }
    }

    /// `compute(id, bars, params)` in the bit-keeping text of [`JsVal::to_canon`] (tests). `None`
    /// when the Rust maths doesn't answer (fallback, or a custom indicator).
    pub async fn compute_canon(&self, id: &str, bars: &[Candle], params: Option<Value>) -> Result<Option<String>, JsError> {
        let (key, owned) = (id.to_string(), bars.to_vec());
        self.native(move |env| {
            if env.meta(&key).is_some() {
                return super::fallback("a custom indicator");
            }
            Ok(registry::compute(&key, &owned, params.as_ref().filter(|v| !v.is_null()), env)?.to_canon())
        })
        .await
    }

    /// `magnifierTf(tfSeconds, spanSeconds)`.
    pub async fn magnifier_tf(&self, tf_seconds: f64, span_seconds: f64) -> Result<Option<(String, f64)>, JsError> {
        if self.mode == Mode::Js {
            return self.js.magnifier_tf(tf_seconds, span_seconds).await;
        }
        self.counters.native.fetch_add(1, Ordering::SeqCst);
        Ok(backtest::magnifier_tf(tf_seconds, span_seconds).map(|(tf, s)| (tf.to_string(), s)))
    }

    /// The whole `POST /api/backtest` answer (see `JsHost::backtest_reply`).
    pub async fn backtest_reply(
        &self,
        head: &Value,
        bars: &[Candle],
        strategy: &Value,
        sub_bars: Option<&[Candle]>,
        with_equity: bool,
        with_quant: bool,
    ) -> Result<String, JsError> {
        let (h, b, s, sub) = (head.clone(), bars.to_vec(), strategy.clone(), sub_bars.map(<[Candle]>::to_vec));
        let r = self
            .native(move |env| {
                let bt = backtest::backtest(&b, &s, sub.as_deref(), env)?;
                let q = if with_quant { Some(quant::quant_checks(&b, &s, sub.as_deref(), env)?) } else { None };
                let JsVal::Obj(mut out) = JsVal::from_json(&h) else { return super::fallback("the head isn't an object") };
                out.set("stats", JsVal::Obj(bt.stats.clone()));
                out.set("trades", bt.trades_val());
                if with_equity {
                    out.set("equity", bt.equity_val());
                }
                if let Some(q) = q {
                    out.set("quantChecks", quant_shape(&q)?);
                }
                Ok(JsVal::Obj(out).to_json())
            })
            .await?;
        match r {
            Some(t) => Ok(t),
            None => {
                self.js
                    .backtest_reply(
                        jsjson::stringify(head),
                        series::candles_json(bars),
                        jsjson::stringify(strategy),
                        sub_bars.map(series::candles_json),
                        with_equity,
                        with_quant,
                    )
                    .await
            }
        }
    }

    /// `backtest(candles, strategy, { subBars })` -> `{"stats","trades","equity"}` as JSON text.
    pub async fn backtest(&self, bars: &[Candle], strategy: &Value, sub_bars: Option<&[Candle]>) -> Result<String, JsError> {
        let (b, s, sub) = (bars.to_vec(), strategy.clone(), sub_bars.map(<[Candle]>::to_vec));
        let r = self
            .native(move |env| {
                let bt = backtest::backtest(&b, &s, sub.as_deref(), env)?;
                let mut out = Obj::with_capacity(3);
                out.set("stats", JsVal::Obj(bt.stats.clone()));
                out.set("trades", bt.trades_val());
                out.set("equity", bt.equity_val());
                Ok(JsVal::Obj(out).to_json())
            })
            .await?;
        match r {
            Some(t) => Ok(t),
            None => self.js.backtest(series::candles_json(bars), jsjson::stringify(strategy), sub_bars.map(series::candles_json)).await,
        }
    }

    /// `backtest()`'s whole result in the bit-keeping text (tests): `None` when the Rust maths
    /// doesn't answer.
    pub async fn backtest_canon(&self, bars: &[Candle], strategy: &Value, sub_bars: Option<&[Candle]>) -> Result<Option<String>, JsError> {
        let (b, s, sub) = (bars.to_vec(), strategy.clone(), sub_bars.map(<[Candle]>::to_vec));
        self.native(move |env| Ok(backtest::backtest(&b, &s, sub.as_deref(), env)?.to_val().to_canon())).await
    }

    /// `quantChecks(candles, strategy, { subBars })` in the shape `/api/backtest` sends, as JSON.
    pub async fn quant_checks(&self, bars: &[Candle], strategy: &Value, sub_bars: Option<&[Candle]>) -> Result<String, JsError> {
        let (b, s, sub) = (bars.to_vec(), strategy.clone(), sub_bars.map(<[Candle]>::to_vec));
        let r = self.native(move |env| Ok(quant_shape(&quant::quant_checks(&b, &s, sub.as_deref(), env)?)?.to_json())).await?;
        match r {
            Some(t) => Ok(t),
            None => self.js.quant_checks(series::candles_json(bars), jsjson::stringify(strategy), sub_bars.map(series::candles_json)).await,
        }
    }

    /// `quantChecks()`'s whole result in the bit-keeping text (tests): `None` when the Rust maths
    /// doesn't answer.
    pub async fn quant_canon(&self, bars: &[Candle], strategy: &Value, sub_bars: Option<&[Candle]>) -> Result<Option<String>, JsError> {
        let (b, s, sub) = (bars.to_vec(), strategy.clone(), sub_bars.map(<[Candle]>::to_vec));
        self.native(move |env| Ok(quant::quant_checks(&b, &s, sub.as_deref(), env)?.to_canon())).await
    }

    /// One symbol of `POST /api/scan` (see `JsHost::scan_eval`): `symbol_json` is the symbol as the
    /// request sent it; `indicators_json` is `body.indicators` ("null" if absent); `rules_json` the
    /// rules array.
    pub async fn scan_eval(&self, symbol_json: String, bars: &[Candle], indicators_json: String, rules_json: String) -> Result<String, JsError> {
        let (sym, b, ij, rj) = (symbol_json.clone(), bars.to_vec(), indicators_json.clone(), rules_json.clone());
        let r = self
            .native(move |env| {
                let run = || -> MResult<String> {
                    let indicators = parse(&ij)?;
                    let Value::Array(rules) = parse(&rj)? else { return super::fallback("rules isn't a list") };
                    if b.is_empty() {
                        return super::fallback("no bars");
                    }
                    let mut make = Conditions::new(&b, Some(&indicators), env)?;
                    let i = b.len() as i64 - 1;
                    let mut passes = Vec::with_capacity(rules.len());
                    for rule in &rules {
                        passes.push(make.rule(rule)?.test(i)?);
                    }
                    Ok(format!(
                        "{{\"symbol\":{},\"pass\":{},\"passes\":[{}],\"close\":{}}}",
                        sym,
                        passes.iter().all(|p| *p),
                        passes.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(","),
                        jsjson::number(b[b.len() - 1].close)
                    ))
                };
                // server.js catches whatever the rules throw and reports it per symbol.
                match run() {
                    Err(MathsError::Thrown(m)) => Ok(format!("{{\"symbol\":{},\"error\":{}}}", sym, jsjson::quote(&m))),
                    Err(MathsError::Js(e)) if e.kind == crate::js::JsErrorKind::Exception => {
                        Ok(format!("{{\"symbol\":{},\"error\":{}}}", sym, jsjson::quote(&e.message)))
                    }
                    other => other,
                }
            })
            .await?;
        match r {
            Some(t) => Ok(t),
            None => self.js.scan_eval(symbol_json, series::candles_json(bars), indicators_json, rules_json).await,
        }
    }

    /// What alerts.js `evaluateOnce` computes for one alert on one symbol (see
    /// `JsHost::condition_check`): every condition made, then all (or any) tested at bar `index`.
    pub async fn condition_check(
        &self,
        bars: &[Candle],
        bars_json: &str,
        indicators_json: String,
        conditions_json: String,
        match_: &'static str,
        index: f64,
    ) -> Result<bool, JsError> {
        let (b, ij, cj) = (bars.to_vec(), indicators_json.clone(), conditions_json.clone());
        let r = self
            .native(move |env| {
                let indicators = parse(&ij)?;
                let Value::Array(conds) = parse(&cj)? else { return super::fallback("conditions isn't a list") };
                if index.fract() != 0.0 {
                    return super::fallback("a bar index that isn't whole");
                }
                let mut make = Conditions::new(&b, Some(&indicators), env)?;
                let mut tests = Vec::with_capacity(conds.len());
                for c in &conds {
                    tests.push(make.rule(c)?);
                }
                let i = index as i64;
                if match_ == "any" {
                    for t in &tests {
                        if t.test(i)? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                } else {
                    for t in &tests {
                        if !t.test(i)? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                }
            })
            .await?;
        match r {
            Some(v) => Ok(v),
            None => self.js.condition_check(bars_json.to_string(), indicators_json, conditions_json, match_, index).await,
        }
    }

    /// `conditionFn(bars, indicators)` applied to every condition without testing a bar: what
    /// evaluateOnce does before it decides to skip an alert. `Err` is the message it would store.
    pub async fn make_only(&self, bars: &[Candle], bars_json: &str, indicators_json: &str, conditions_json: &str) -> Result<(), JsError> {
        let (b, ij, cj) = (bars.to_vec(), indicators_json.to_string(), conditions_json.to_string());
        let r = self
            .native(move |env| {
                let indicators = parse(&ij)?;
                let Value::Array(conds) = parse(&cj)? else { return super::fallback("conditions isn't a list") };
                let mut make = Conditions::new(&b, Some(&indicators), env)?;
                for c in &conds {
                    make.rule(c)?;
                }
                Ok(())
            })
            .await?;
        match r {
            Some(()) => Ok(()),
            None => {
                let args = vec![bars_json.to_string().into(), indicators_json.to_string().into(), conditions_json.to_string().into()];
                self.js.snippet(MAKE_ONLY, args, DEFAULT_DEADLINE).await.map(|_| ())
            }
        }
    }

    /// The 300-bar series alerts.js `validate()` probes a condition on. It is built in QuickJS
    /// (`Math.sin`) and read from there once, so both paths probe the very same bars.
    async fn probe_bars(&self) -> Option<Arc<Vec<Candle>>> {
        if let Some(p) = self.probe.get() {
            return Some(p.clone());
        }
        let text = self.js.call("probeBars", vec![], DEFAULT_DEADLINE).await.ok()?;
        let bars: Vec<Candle> = serde_json::from_str(&text).ok()?;
        Some(self.probe.get_or_init(|| Arc::new(bars)).clone())
    }

    /// alerts.js `validate()`'s check of one condition (see `JsHost::condition_probe`).
    pub async fn condition_probe(&self, indicators_json: String, condition_json: String) -> Result<(), JsError> {
        if self.mode == Mode::Rust {
            if let Some(probe) = self.probe_bars().await {
                let (ij, cj) = (indicators_json.clone(), condition_json.clone());
                let r = self
                    .native(move |env| {
                        let indicators = parse(&ij)?;
                        let cond = parse(&cj)?;
                        let mut make = Conditions::new(&probe, Some(&indicators), env)?;
                        make.rule(&cond)?.test(299)?;
                        Ok(())
                    })
                    .await?;
                if r.is_some() {
                    return Ok(());
                }
            }
        }
        self.js.condition_probe(indicators_json, condition_json).await
    }
}

/// evaluateOnce's "make every condition, test none" (the QuickJS side of [`Maths::make_only`]).
const MAKE_ONLY: &str = r#"(lib, barsJ, indJ, condsJ) => {
  const make = lib.backtest.conditionFn(JSON.parse(barsJ), JSON.parse(indJ) ?? undefined);
  JSON.parse(condsJ).map((c) => make(c));
  return "null";
}"#;

/// host.js `quantShape(q)`: `{ passed, total, gates: [{ label, value, pass }], walkForward,
/// monteCarlo }` out of the whole `quantChecks()` result.
fn quant_shape(q: &JsVal) -> MResult<JsVal> {
    let Some(q) = q.as_obj() else { return super::fallback("quantChecks didn't return an object") };
    let Some(JsVal::Arr(gates)) = q.get("gates") else { return super::fallback("quantChecks has no gates") };
    let mut out = Obj::with_capacity(5);
    out.set("passed", q.get("passed").cloned().unwrap_or(JsVal::Undef));
    out.set("total", gates.len() as f64);
    let mut shaped = Vec::with_capacity(gates.len());
    for g in gates {
        let Some(g) = g.as_obj() else { return super::fallback("a gate isn't an object") };
        let mut o = Obj::with_capacity(3);
        for k in ["label", "value", "pass"] {
            o.set(k, g.get(k).cloned().unwrap_or(JsVal::Undef));
        }
        shaped.push(JsVal::Obj(o));
    }
    out.set("gates", JsVal::Arr(shaped));
    out.set("walkForward", q.get("walkForward").cloned().unwrap_or(JsVal::Undef));
    out.set("monteCarlo", q.get("monteCarlo").cloned().unwrap_or(JsVal::Undef));
    Ok(JsVal::Obj(out))
}
