//! The original's own lib tests (reference/test/{indicators,reference,series,backtest,quant}.test.js,
//! unchanged) run inside QuickJS as the engine sets it up, and must give the same pass/fail per
//! test as Node does with the same shims (`node tests/js/run-lib-tests.mjs --json`; all pass).
//!
//! The runtime here is built like `js.rs` builds the engine's: same rquickjs, same memory and stack
//! limits, and the engine's own SHIMS (read from src/js.rs, so they can't drift). On top, only what
//! the TEST files need from Node: `node:test`, `node:assert/strict`, `node:fs` (readFileSync of
//! fixtures), `URL` and `import.meta.url` (tests/js/shim/). Each file gets a fresh runtime, as
//! `node --test` gives each file its own process.

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Function, Module, Object, Promise, Runtime};
use serde_json::Value;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

const FILES: [&str; 5] = ["indicators", "reference", "series", "backtest", "quant"];
const PER_FILE: Duration = Duration::from_secs(600);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}
fn reference() -> PathBuf {
    std::env::var("QT_REFERENCE").map(PathBuf::from).unwrap_or_else(|_| root().join("reference")).canonicalize().unwrap()
}
fn shim(name: &str) -> String {
    root().join("tests/js/shim").join(name).display().to_string()
}

/// The engine's SHIMS block, taken from src/js.rs itself.
fn engine_shims() -> String {
    let src = include_str!("../src/js.rs");
    let start = src.find("const SHIMS: &str = r#\"").expect("SHIMS in js.rs") + "const SHIMS: &str = r#\"".len();
    let end = start + src[start..].find("\"#;").unwrap();
    src[start..end].to_string()
}

struct Res;
impl Resolver for Res {
    fn resolve<'js>(&mut self, _ctx: &Ctx<'js>, base: &str, name: &str, _a: Option<ImportAttributes<'js>>) -> rquickjs::Result<String> {
        let mapped = match name {
            "node:test" => Some(shim("node-test.mjs")),
            "node:assert/strict" | "node:assert" => Some(shim("assert-strict.mjs")),
            "node:fs" => Some(shim("fs.mjs")),
            _ => None,
        };
        let full = if let Some(m) = mapped {
            PathBuf::from(m)
        } else if name.starts_with("./") || name.starts_with("../") {
            Path::new(base).parent().unwrap_or(Path::new(".")).join(name)
        } else if let Some(p) = name.strip_prefix("file://") {
            PathBuf::from(p)
        } else if Path::new(name).is_absolute() {
            PathBuf::from(name)
        } else {
            return Err(rquickjs::Error::new_resolving(base, name));
        };
        let canon = full.canonicalize().map_err(|_| rquickjs::Error::new_resolving(base, name))?;
        Ok(canon.display().to_string())
    }
}

/// Reads the file and declares it, with `import.meta.url` set to its file: URL.
struct Load;
impl Loader for Load {
    fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str, _a: Option<ImportAttributes<'js>>) -> rquickjs::Result<Module<'js>> {
        let source = std::fs::read(name)?;
        let m = Module::declare(ctx.clone(), name, source)?;
        m.meta()?.set("url", format!("file://{name}"))?;
        Ok(m)
    }
}

fn message(e: CaughtError<'_>) -> String {
    match e {
        CaughtError::Exception(ex) => format!("{}\n{}", ex.message().unwrap_or_default(), ex.stack().unwrap_or_default()),
        CaughtError::Value(v) => format!("{v:?}"),
        CaughtError::Error(e) => e.to_string(),
    }
}

/// One test file in a fresh runtime: the runner's JSON rows.
fn run_file(file: &Path) -> Result<Vec<Value>, String> {
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.set_memory_limit(3 << 30);
    rt.set_max_stack_size(48 << 20);
    rt.set_loader(Res, Load);
    let deadline = Rc::new(Cell::new(Instant::now() + PER_FILE));
    let dl = deadline.clone();
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() >= dl.get())));
    let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
    let runner = root().join("tests/js/run-lib-tests.mjs").display().to_string();
    let file = file.display().to_string();
    ctx.with(|ctx| -> Result<Vec<Value>, String> {
        let g = ctx.globals();
        let log = Function::new(ctx.clone(), |level: String, msg: String| eprintln!("[{level}] {msg}")).unwrap();
        g.set("__qtLog", log).unwrap();
        let read = Function::new(ctx.clone(), |p: String| -> rquickjs::Result<String> {
            std::fs::read_to_string(&p).map_err(|e| rquickjs::Error::new_from_js_message("path", "text", format!("{p}: {e}")))
        })
        .unwrap();
        g.set("__qtReadFile", read).unwrap();
        ctx.eval::<(), _>(engine_shims()).catch(&ctx).map_err(message)?;
        ctx.eval::<(), _>(std::fs::read_to_string(shim("quickjs-globals.js")).unwrap()).catch(&ctx).map_err(message)?;
        let ns: Object = Module::import(&ctx, runner.as_str()).and_then(|p| p.finish::<Object>()).catch(&ctx).map_err(message)?;
        let run: Function = ns.get("run").map_err(|e| e.to_string())?;
        let p: Promise = run.call((file.as_str(),)).catch(&ctx).map_err(message)?;
        let text: String = p.finish::<String>().catch(&ctx).map_err(message)?;
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        Ok(v.as_array().cloned().unwrap_or_default())
    })
}

/// Node's results with the same shims, or None when node isn't installed.
fn node_results() -> Option<Value> {
    let out = std::process::Command::new("node")
        .arg(root().join("tests/js/run-lib-tests.mjs"))
        .arg("--json")
        .env("QT_REFERENCE", reference())
        .output()
        .ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

/// The shims can fail: tests/js/shim-selftest has 7 wrong assertions and 1 right one.
#[test]
fn the_shims_report_failures() {
    let file = root().join("tests/js/shim-selftest/test/neg.test.js");
    let rows = std::thread::Builder::new().stack_size(64 << 20).spawn(move || run_file(&file)).unwrap().join().unwrap().unwrap();
    let st: Vec<&str> = rows.iter().map(|r| r["status"].as_str().unwrap()).collect();
    assert_eq!(st, ["fail", "fail", "fail", "fail", "fail", "fail", "fail", "pass"], "{rows:#?}");
}

#[test]
fn the_originals_lib_tests_pass_in_quickjs_as_in_node() {
    let reference = reference();
    let node = node_results();
    if node.is_none() {
        eprintln!("node isn't available: comparing with all-pass");
    }
    let (mut total, mut pass) = (0, 0);
    let mut differs = vec![];
    for name in FILES {
        let path = reference.join("test").join(format!("{name}.test.js"));
        let file = path.clone();
        let t0 = Instant::now();
        // QuickJS needs a deep native stack (the engine gives its JS thread 64 MB).
        let rows = std::thread::Builder::new().stack_size(64 << 20).spawn(move || run_file(&file)).unwrap().join().unwrap();
        let rows = rows.unwrap_or_else(|e| vec![serde_json::json!({ "name": "(file)", "status": "fail", "error": e })]);
        let want: Vec<Value> = node.as_ref().map(|n| n[name].as_array().cloned().unwrap_or_default()).unwrap_or_default();
        eprintln!("{name}.test.js ({:.1} s)", t0.elapsed().as_secs_f64());
        for (i, r) in rows.iter().enumerate() {
            total += 1;
            let status = r["status"].as_str().unwrap_or("?");
            if status == "pass" {
                pass += 1;
            }
            let node_status = want.get(i).map(|w| w["status"].as_str().unwrap_or("?")).unwrap_or(if node.is_some() { "missing" } else { "pass" });
            let node_name = want.get(i).map(|w| w["name"].clone()).unwrap_or(r["name"].clone());
            eprintln!("  {status:<5} {}{}", r["name"].as_str().unwrap_or(""), r.get("error").map(|e| format!("\n        {}", e.as_str().unwrap_or(""))).unwrap_or_default());
            if status != node_status || node_name != r["name"] {
                differs.push(format!("{name}: {} (quickjs {status}, node {node_status})", r["name"]));
            }
        }
        if node.is_some() && want.len() != rows.len() {
            differs.push(format!("{name}: {} tests in QuickJS, {} in Node", rows.len(), want.len()));
        }
    }
    eprintln!("\nQuickJS: {pass}/{total} pass");
    assert!(differs.is_empty(), "QuickJS differs from Node:\n{}", differs.join("\n"));
}
