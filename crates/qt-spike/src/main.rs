//! Spike: run the original Quant Terminal browser libs (public/lib/*.js) and user custom
//! indicators unchanged inside QuickJS (rquickjs), and time them.
//!
//!   qt-spike <reference dir> <bad-custom dir> <out dir>
//!
//! Prints a summary JSON on stdout and writes `<out dir>/quickjs-detail.json` (every number, for
//! the parity diff against spike/node-bench.mjs). All numbers that leave JS are stringified inside
//! JS (NaN/Infinity kept as strings) and embedded verbatim, so nothing is re-rounded by serde.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{
    Array, CatchResultExt, Context, Ctx, Function, Module, Object, Runtime, Value,
};

// The EMA 9/21 cross strategy from reference/docs/api.md, section "Backtests".
const STRATEGY: &str = r#"{
  "indicators": { "fast": { "id": "ema", "params": { "length": 9 } }, "slow": { "id": "ema", "params": { "length": 21 } } },
  "entryLong": [{ "left": "fast", "op": "crossesAbove", "right": "slow" }],
  "exitLong": [{ "left": "fast", "op": "crossesBelow", "right": "slow" }],
  "feePct": 0.1, "slippagePct": 0.05
}"#;

// Helpers evaluated once in the context (same code as spike/node-bench.mjs).
const HELPERS: &str = r#"({
  stringify: (v) => JSON.stringify(v, (k, x) => (typeof x === "number" && !Number.isFinite(x) ? String(x) : x)) ?? "null",
  last3: (res) => Object.fromEntries(Object.entries(res).filter(([, v]) => Array.isArray(v) && v.every((x) => x == null || typeof x === "number")).map(([k, v]) => [k, v.slice(-3)])),
  probe: () => Object.fromEntries(["structuredClone", "console", "performance", "Intl", "crypto", "setTimeout", "queueMicrotask", "TextEncoder", "URL"].map((n) => [n, typeof globalThis[n]])),
  // The same libm-style functions over fixture-derived inputs, to explain any non-bit-exact indicator.
  mathProbe: (bars) => {
    const c = bars.map((b) => b.close), mean = c.reduce((a, b) => a + b, 0) / c.length;
    const r = c.slice(1).map((v, i) => v / c[i]), d = c.map((v) => v - mean), u = r.map((x) => Math.max(-1, Math.min(1, (x - 1) * 10)));
    return {
      log: r.map(Math.log), log10: r.map(Math.log10), log2: r.map(Math.log2), exp: u.map(Math.exp),
      sqrt: r.map(Math.sqrt), acos: u.map(Math.acos), atan: u.map(Math.atan), tanh: u.map(Math.tanh),
      sin: c.map(Math.sin), cbrt: c.map(Math.cbrt),
      starStar2: d.map((x) => x ** 2), mathPow2: d.map((x) => Math.pow(x, 2)), mul: d.map((x) => x * x),
      starStarHalf: r.map((x) => x ** 0.5), pow15: r.map((x) => Math.pow(x, 1.5)),
    };
  },
})"#;

// ---------------------------------------------------------------- module loading

/// Resolves `./x.js` against the importing module, and absolute paths as they are, to ONE
/// canonical absolute path per file (QuickJS caches modules by name: two names = two registries).
/// A `?v=N` suffix (what server.js `loadCustom` uses to force a reload) is kept in the name.
struct FsResolver;

fn split_query(name: &str) -> (&str, &str) {
    match name.find('?') {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, ""),
    }
}

impl Resolver for FsResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let (path, query) = split_query(name);
        let full = if path.starts_with("./") || path.starts_with("../") {
            let (base_path, _) = split_query(base);
            Path::new(base_path).parent().unwrap_or(Path::new(".")).join(path)
        } else if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            return Err(rquickjs::Error::new_resolving(base, name)); // no bare specifiers
        };
        let canon = full
            .canonicalize()
            .map_err(|_| rquickjs::Error::new_resolving(base, name))?;
        Ok(format!("{}{}", canon.display(), query))
    }
}

/// Reads the file (query stripped) and declares it as an ES module under its resolved name.
struct FsLoader {
    log: Rc<RefCell<Vec<String>>>,
}

impl Loader for FsLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        let (path, _) = split_query(name);
        let source = std::fs::read(path)?;
        self.log.borrow_mut().push(name.to_string());
        Module::declare(ctx.clone(), name, source)
    }
}

/// `import(spec)` from Rust; returns the module namespace.
fn import<'js>(ctx: &Ctx<'js>, spec: &str) -> rquickjs::Result<Object<'js>> {
    Module::import(ctx, spec)?.finish::<Object>()
}

// ---------------------------------------------------------------- deadlines + errors

/// The interrupt handler reads this: past the deadline, QuickJS aborts the running JS with an
/// uncatchable "interrupted" error. Set per call, cleared after (a stale deadline kills later calls).
type Deadline = Rc<Cell<Option<Instant>>>;

/// Run JS work under a deadline; any JS exception becomes a readable Rust `Err(String)`.
fn guarded<'js, T>(
    ctx: &Ctx<'js>,
    deadline: &Deadline,
    limit: Duration,
    f: impl FnOnce() -> rquickjs::Result<T>,
) -> Result<T, String> {
    deadline.set(Some(Instant::now() + limit));
    let r = f().catch(ctx).map_err(|e| e.to_string());
    deadline.set(None);
    r
}

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e6).round() / 1e3
}

// ---------------------------------------------------------------- tiny JSON text builder

fn jstr(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}
fn jobj(pairs: &[(String, String)]) -> String {
    let body: Vec<String> = pairs.iter().map(|(k, v)| format!("{}:{}", jstr(k), v)).collect();
    format!("{{{}}}", body.join(","))
}
fn kv(k: &str, v: impl Into<String>) -> (String, String) {
    (k.to_string(), v.into())
}
fn num(x: f64) -> String {
    serde_json::to_string(&x).unwrap()
}

// ---------------------------------------------------------------- main

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: qt-spike <reference dir> <bad-custom dir> <out dir>");
        std::process::exit(2);
    }
    let reference = Path::new(&args[1]).canonicalize().expect("reference dir");
    let bad_dir = Path::new(&args[2]).canonicalize().expect("bad-custom dir");
    let out_dir = PathBuf::from(&args[3]);
    std::fs::create_dir_all(&out_dir).unwrap();

    match run(&reference, &bad_dir, &out_dir) {
        Ok(summary) => println!("{summary}"),
        Err(e) => {
            eprintln!("spike failed: {e}");
            std::process::exit(1);
        }
    }
}

fn run(reference: &Path, bad_dir: &Path, out_dir: &Path) -> Result<String, String> {
    let t_rt = Instant::now();
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    let load_log = Rc::new(RefCell::new(Vec::new()));
    rt.set_loader(FsResolver, FsLoader { log: load_log.clone() });
    let deadline: Deadline = Rc::new(Cell::new(None));
    let dl = deadline.clone();
    rt.set_interrupt_handler(Some(Box::new(move || {
        dl.get().is_some_and(|d| Instant::now() >= d)
    })));
    let context = Context::full(&rt).map_err(|e| e.to_string())?;
    let runtime_ms = ms(t_rt.elapsed());

    context.with(|ctx| -> Result<String, String> {
        let big = Duration::from_secs(600);

        // ---- globals: probe what's there, then shim what the libs need
        let helpers: Object = jsr(&ctx, ctx.eval::<Object, _>(HELPERS))?;
        let stringify: Function = helpers.get("stringify").unwrap();
        let last3: Function = helpers.get("last3").unwrap();
        let probe: Function = helpers.get("probe").unwrap();
        let math_probe: Function = helpers.get("mathProbe").unwrap();
        let sfy = |v| sfy_with(&ctx, &stringify, v);
        let globals_before = sfy(jsr(&ctx, probe.call::<_, Value>(()))?)?;

        // console -> stderr (custom indicators may log)
        let log = Function::new(ctx.clone(), |level: String, msg: String| {
            eprintln!("[js {level}] {msg}");
        })
        .map_err(|e| e.to_string())?;
        ctx.globals().set("__qtLog", log).map_err(|e| e.to_string())?;
        jsr(&ctx, ctx.eval::<(), _>(
            r#"
            if (typeof console === "undefined") {
              const f = (lvl) => (...a) => __qtLog(lvl, a.map((x) => typeof x === "string" ? x : JSON.stringify(x)).join(" "));
              globalThis.console = { log: f("log"), info: f("info"), warn: f("warn"), error: f("error"), debug: f("debug") };
            }
            // quant.js withParams() clones a plain-JSON strategy; a JSON round trip is enough for that.
            if (typeof structuredClone === "undefined")
              globalThis.structuredClone = (v) => v === undefined ? undefined : JSON.parse(JSON.stringify(v));
            undefined
            "#,
        ))?;

        // ---- b. import the libs unchanged
        let lib = reference.join("public/lib");
        let p = |f: &str| lib.join(f).to_string_lossy().into_owned();
        let t = Instant::now();
        let ind = guarded(&ctx, &deadline, big, || import(&ctx, &p("indicators.js")))?;
        let bt = guarded(&ctx, &deadline, big, || import(&ctx, &p("backtest.js")))?;
        let qn = guarded(&ctx, &deadline, big, || import(&ctx, &p("quant.js")))?;
        let _series = guarded(&ctx, &deadline, big, || import(&ctx, &p("series.js")))?;
        let load_ms = ms(t.elapsed());
        let loads = load_log.borrow().clone();
        let ind_loads = loads.iter().filter(|n| n.ends_with("/indicators.js")).count();
        if ind_loads != 1 {
            return Err(format!("indicators.js loaded {ind_loads} times: {loads:?}"));
        }

        let backtest: Function = ind_get(&bt, "backtest")?;
        let quant_checks: Function = ind_get(&qn, "quantChecks")?;
        let compute: Function = ind_get(&ind, "compute")?;
        let register: Function = ind_get(&ind, "registerIndicator")?;
        let registry: Array = ind_get(&ind, "INDICATORS")?;

        // ---- c. candles
        let text = std::fs::read_to_string(reference.join("test/fixtures/btc-1d.json"))
            .map_err(|e| e.to_string())?;
        let t = Instant::now();
        let bars = jsr(&ctx, ctx.json_parse(text))?;
        let parse_ms = ms(t.elapsed());
        let n_bars = bars.as_object().and_then(|o| o.get::<_, i64>("length").ok()).unwrap_or(-1);
        let empty = || Object::new(ctx.clone()).unwrap();
        let strategy = || ctx.json_parse(STRATEGY).unwrap();

        // ---- d. backtest + quantChecks (first run kept; min of N for timing)
        let mut bt_times = vec![];
        let mut bt_res: Option<Object> = None;
        for _ in 0..5 {
            let (s, o) = (strategy(), empty());
            let t = Instant::now();
            let r: Object = guarded(&ctx, &deadline, big, || backtest.call((bars.clone(), s, o)))?;
            bt_times.push(ms(t.elapsed()));
            bt_res.get_or_insert(r);
        }
        let bt_res = bt_res.unwrap();
        let mut qc_times = vec![];
        let mut qc_res: Option<Object> = None;
        for _ in 0..3 {
            let (s, o) = (strategy(), empty());
            let t = Instant::now();
            let r: Object =
                guarded(&ctx, &deadline, big, || quant_checks.call((bars.clone(), s, o)))?;
            qc_times.push(ms(t.elapsed()));
            qc_res.get_or_insert(r);
        }
        let qc_res = qc_res.unwrap();
        let stats = sfy(bt_res.get("stats").unwrap())?;
        let trades: Array = bt_res.get("trades").unwrap();
        let gates: Array = qc_res.get("gates").unwrap();
        let mut gate_list = vec![];
        for g in gates.iter::<Object>() {
            let g = g.unwrap();
            gate_list.push(jobj(&[
                kv("label", sfy(g.get("label").unwrap())?),
                kv("value", sfy(g.get("value").unwrap())?),
                kv("pass", sfy(g.get("pass").unwrap())?),
            ]));
        }

        // ---- 5. every built-in indicator once with default params (before customs register)
        let ids: Vec<String> = registry
            .iter::<Object>()
            .map(|d| d.unwrap().get::<_, String>("id").unwrap())
            .collect();
        let mut ind_detail: Vec<(String, String)> = vec![];
        let mut ind_errors: Vec<(String, String)> = vec![];
        let mut per_ind_min: Vec<f64> = vec![f64::INFINITY; ids.len()];
        let mut all_totals = vec![];
        for run_i in 0..3 {
            let mut total = 0.0; // sum of compute calls only (stringify on run 0 stays outside)
            for (k, id) in ids.iter().enumerate() {
                let o = empty();
                let t = Instant::now();
                let r = guarded(&ctx, &deadline, big, || {
                    compute.call::<_, Value>((id.as_str(), bars.clone(), o))
                });
                let dt = ms(t.elapsed());
                total += dt;
                per_ind_min[k] = per_ind_min[k].min(dt);
                if run_i == 0 {
                    match r {
                        Ok(v) => ind_detail.push((id.clone(), sfy(v)?)),
                        Err(e) => {
                            ind_errors.push(kv(id, jstr(&e)));
                            ind_detail.push(kv(id, jobj(&[kv("error", jstr(&e))])));
                        }
                    }
                }
            }
            all_totals.push((total * 1e3_f64).round() / 1e3);
        }
        let mut slow: Vec<(usize, f64)> = per_ind_min.iter().copied().enumerate().collect();
        slow.sort_by(|a, b| b.1.total_cmp(&a.1));
        let slowest: Vec<(String, String)> =
            slow.iter().take(5).map(|(k, t)| (ids[*k].clone(), num(*t))).collect();

        // ---- e. custom indicators, the way server.js loadCustom does it
        let mut custom_files: Vec<PathBuf> = std::fs::read_dir(reference.join("custom"))
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "js"))
            .collect();
        custom_files.sort();
        let load_custom = |file: &Path, limit: Duration| -> Result<String, String> {
            let stem = file.file_stem().unwrap().to_string_lossy();
            let id = format!("custom:{stem}");
            let spec = format!("{}?v=1", file.display());
            guarded(&ctx, &deadline, limit, || {
                let ns = import(&ctx, &spec)?;
                let def: Value = ns.get("default")?;
                // registerIndicator({ ...mod.default, id })
                let full = Object::new(ctx.clone())?;
                if let Some(d) = def.as_object() {
                    for prop in d.props::<String, Value>() {
                        let (k, v) = prop?;
                        full.set(k, v)?;
                    }
                }
                full.set("id", id.as_str())?;
                register.call::<_, Value>((full,))?;
                Ok(())
            })?;
            Ok(id)
        };
        let mut custom_summary = vec![];
        let mut custom_detail = vec![];
        for f in &custom_files {
            let t = Instant::now();
            let id = load_custom(f, Duration::from_secs(10))?;
            let reg_ms = ms(t.elapsed());
            let o = empty();
            let t = Instant::now();
            let res: Value = guarded(&ctx, &deadline, big, || {
                compute.call((id.as_str(), bars.clone(), o))
            })?;
            let calc_ms = ms(t.elapsed());
            let l3 = sfy(jsr(&ctx, last3.call::<_, Value>((res.clone(),)))?)?;
            custom_detail.push((id.clone(), sfy(res)?));
            custom_summary.push((
                id,
                jobj(&[kv("last3", l3), kv("loadMs", num(reg_ms)), kv("computeMs", num(calc_ms))]),
            ));
        }

        // ---- reload, the way loadCustom does after an edit: same file, new ?v= → a fresh module
        let reload = match custom_files.first() {
            Some(f) => {
                let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
                let spec = format!("{}?v=2", f.display());
                let id = format!("custom:{stem}");
                let r = guarded(&ctx, &deadline, Duration::from_secs(10), || {
                    let ns = import(&ctx, &spec)?;
                    let def: Object = ns.get("default")?;
                    let full = Object::new(ctx.clone())?;
                    for prop in def.props::<String, Value>() {
                        let (k, v) = prop?;
                        full.set(k, v)?;
                    }
                    full.set("id", id.as_str())?;
                    register.call::<_, Value>((full,))?;
                    compute.call::<_, Object>((id.as_str(), bars.clone(), Object::new(ctx.clone())?))
                });
                let times_loaded =
                    load_log.borrow().iter().filter(|n| n.contains(&format!("/{stem}.js?"))).count();
                jobj(&[
                    kv("file", jstr(&stem)),
                    kv("timesLoaded", times_loaded.to_string()),
                    kv("recomputeOk", r.is_ok().to_string()),
                ])
            }
            None => "null".into(),
        };

        // ---- f/g. broken custom modules: each must come back as Err, and the runtime must live on
        let mut bad_files: Vec<PathBuf> = std::fs::read_dir(bad_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "js"))
            .collect();
        bad_files.sort();
        let mut bad = vec![];
        for f in &bad_files {
            let t = Instant::now();
            let step1 = load_custom(f, Duration::from_secs(2));
            let mut outcome = match &step1 {
                Err(e) => vec![kv("stage", jstr("load/register")), kv("err", jstr(e))],
                Ok(_) => vec![],
            };
            if let Ok(id) = &step1 {
                let o = empty();
                match guarded(&ctx, &deadline, Duration::from_secs(2), || {
                    compute.call::<_, Value>((id.as_str(), bars.clone(), o))
                }) {
                    Err(e) => outcome = vec![kv("stage", jstr("compute")), kv("err", jstr(&e))],
                    Ok(_) => outcome = vec![kv("stage", jstr("none")), kv("err", "null")],
                }
            }
            outcome.push(kv("ms", num(ms(t.elapsed()))));
            // still alive? compute a built-in right after
            let o = empty();
            let alive = guarded(&ctx, &deadline, big, || {
                compute.call::<_, Object>(("ema", bars.clone(), o))
            })
            .is_ok();
            outcome.push(kv("runtimeStillWorks", alive.to_string()));
            bad.push((f.file_name().unwrap().to_string_lossy().into_owned(), jobj(&outcome)));
        }

        // ---- write detail + return summary
        let detail = jobj(&[
            kv("backtest", jobj(&[kv("stats", stats.clone()), kv("trades", sfy(trades.clone().into_value())?)])),
            kv("quant", sfy(qc_res.clone().into_value())?),
            kv("custom", jobj(&custom_detail)),
            kv("indicators", jobj(&ind_detail)),
            kv("math", sfy(jsr(&ctx, math_probe.call::<_, Value>((bars.clone(),)))?)?),
        ]);
        std::fs::write(out_dir.join("quickjs-detail.json"), detail).map_err(|e| e.to_string())?;

        let arr = |v: &[f64]| format!("[{}]", v.iter().map(|x| num(*x)).collect::<Vec<_>>().join(","));
        let min = |v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min);
        Ok(jobj(&[
            kv("engine", jstr("quickjs (rquickjs 0.15.0)")),
            kv("globalsBeforeShims", globals_before),
            kv("bars", n_bars.to_string()),
            kv("stats", stats),
            kv("tradeCount", trades.len().to_string()),
            kv("quantPassed", sfy(qc_res.get("passed").unwrap())?),
            kv("quantTotal", gates.len().to_string()), // quantChecks returns no `total`; it is gates.length
            kv("gates", format!("[{}]", gate_list.join(","))),
            kv("custom", jobj(&custom_summary)),
            kv("indicatorCount", ids.len().to_string()),
            kv("indicatorErrors", jobj(&ind_errors)),
            kv("slowestIndicatorsMs", jobj(&slowest)),
            kv("broken", jobj(&bad)),
            kv("customReload", reload),
            kv("moduleLoads", serde_json::to_string(&*load_log.borrow()).unwrap()),
            kv(
                "timingsMs",
                jobj(&[
                    kv("runtimeCreate", num(runtime_ms)),
                    kv("moduleLoad", num(load_ms)),
                    kv("parseCandles", num(parse_ms)),
                    kv("backtestFirst", num(bt_times[0])),
                    kv("backtestMin", num(min(&bt_times))),
                    kv("backtestRuns", arr(&bt_times)),
                    kv("quantChecksFirst", num(qc_times[0])),
                    kv("quantChecksMin", num(min(&qc_times))),
                    kv("quantChecksRuns", arr(&qc_times)),
                    kv("allIndicatorsFirst", num(all_totals[0])),
                    kv("allIndicatorsMin", num(min(&all_totals))),
                    kv("allIndicatorsRuns", arr(&all_totals)),
                ]),
            ),
        ]))
    })
}

fn jsr<'js, T>(ctx: &Ctx<'js>, r: rquickjs::Result<T>) -> Result<T, String> {
    r.catch(ctx).map_err(|e| e.to_string())
}

fn sfy_with<'js>(ctx: &Ctx<'js>, stringify: &Function<'js>, v: Value<'js>) -> Result<String, String> {
    jsr(ctx, stringify.call::<_, String>((v,)))
}

fn ind_get<'js, T: rquickjs::FromJs<'js>>(ns: &Object<'js>, name: &str) -> Result<T, String> {
    ns.get(name).map_err(|e| format!("export {name}: {e}"))
}
