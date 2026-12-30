// Side-by-side check, OFFLINE: the original Node server and the Rust engine get the same ordered
// script of requests, and every answer is compared (status, the headers that matter, the body:
// JSON deeply after parsing, anything else byte for byte).
//
//   tools/bl node tests/parity/parity.mjs        (QT_BIN defaults to $CARGO_TARGET_DIR/debug/qt-server)
//   QT_REFERENCE=reference QT_BIN=target/debug/qt-server node tests/parity/parity.mjs [--verbose]
//
// The original runs as `node server.js` from a temp COPY of reference/ (it writes into its own
// custom/ folder); the engine runs with QT_ROOT=$QT_REFERENCE and a temp custom folder seeded with
// the same files. Both: QT_OFFLINE=1, a random port, an empty temp QT_DATA_DIR, HOME and PTQ_HOME
// set to an empty temp folder, and PTQ_URL pointing at a fake PTQ run by this script (so the PTQ
// routes, the kill switch included, can never reach a real PTQ). Webhooks only go to this
// script's own local listener.
//
// Prints one line per route (PASS / SHAPE / DIFF) and the details of each difference; exits 1 if
// any DIFF. Some routes read the network even offline in the original (probe, search, spread,
// calendar, the India screener): their values move between two calls, so those are compared by
// SHAPE (see SHAPE_ROUTES); everything else is exact. A DIFF where the engine answered 501 is
// tagged "501 not merged". Before the servers start, the comparer checks itself on doctored
// answers (selfTest) and stops if it would let a real difference through.

import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";

const REF = path.resolve(process.env.QT_REFERENCE || "reference");
const BIN = process.env.QT_BIN || path.join(process.env.CARGO_TARGET_DIR || "target", "debug", "qt-server");
const VERBOSE = process.argv.includes("--verbose");
if (!fs.existsSync(BIN)) {
  console.error(`No engine binary at ${BIN} (build it with cargo build -p qt-engine --bin qt-server, or set QT_BIN)`);
  process.exit(2);
}

// ---------------------------------------------------------------- normalisation allowlist
// Fields that legitimately differ between the two, each with the reason. Nothing else is touched.
const ALLOWLIST = [
  ["/api/health: node, engine, root", "runtime name/version and install folder differ by design"],
  ["/api/health: providers.*.at", "time of the last provider call (wall clock)"],
  ['JSON "id" / "alertId" holding a random UUID', "generated with crypto.randomUUID"],
  ['JSON "createdAt" / "lastFiredAt" / "at" holding an ISO time', "wall clock"],
  ['/api/custom list: "mtime"', "file times of two separately seeded folders"],
  ["headers date, connection, keep-alive, transfer-encoding, content-length", "transport framing, not content"],
];
// Routes the original answers from the network even with QT_OFFLINE=1: compared by shape only.
const SHAPE_ROUTES = new Set(["/api/probe", "/api/search", "/api/spread", "/api/calendar", "/api/screener?universe=india"]);
ALLOWLIST.push(
  [`${[...SHAPE_ROUTES].join(", ")}: compared by SHAPE`, "the original reads the network for these even offline, so values move between two calls. Status and headers stay exact; the body must have the same keys, the same value types (null may stand for a number), arrays on both sides and row counts within max(2, 10%)"],
  ["/api/probe: each source reduced to whether `ok` is a boolean", "{ ok: true, ms } or { ok: false, error } depends on whether that site answered at that moment (seen: the economic calendar feed answering Node and refusing the next caller)"],
  ["PTQ calls made by /api/ptq/overview: compared in any order", "overview sends its 5 GETs at once, so their arrival order is a race on both sides; every other PTQ call keeps its order"],
);
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const ISO = /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/;
const IGNORED_HEADERS = new Set(["date", "connection", "keep-alive", "transfer-encoding", "content-length"]);

function normalise(v, route) {
  const walk = (x, key) => {
    if (Array.isArray(x)) return x.map((y) => walk(y));
    if (x && typeof x === "object") {
      const o = {};
      for (const [k, y] of Object.entries(x)) o[k] = walk(y, k);
      return o;
    }
    if ((key === "id" || key === "alertId") && typeof x === "string" && UUID.test(x)) return "<uuid>";
    if (["createdAt", "lastFiredAt", "at"].includes(key) && typeof x === "string" && ISO.test(x)) return "<time>";
    return x;
  };
  let out = walk(v);
  if (route === "/api/health" && out && typeof out === "object") {
    for (const k of ["node", "engine", "root"]) delete out[k];
    for (const p of Object.values(out.providers || {})) if (p && typeof p === "object") delete p.at;
  }
  // Each probe is { ok: true, ms } or { ok: false, error } depending on whether that site answered
  // this time: only the names and that `ok` is a boolean are compared.
  if (route === "/api/probe" && out && typeof out === "object" && !Array.isArray(out))
    for (const [k, p] of Object.entries(out)) out[k] = { ok: typeof (p && p.ok) };
  if (route === "/api/custom" && Array.isArray(out)) for (const c of out) if (c && typeof c === "object") delete c.mtime;
  return out;
}

// First difference between two JSON values, as "path: a vs b", or null.
function jsonDiff(a, b, p = "$") {
  if (Object.is(a, b)) return null;
  if (typeof a !== typeof b || a === null || b === null || Array.isArray(a) !== Array.isArray(b) || typeof a !== "object")
    return `${p}: ${short(a)} vs ${short(b)}`;
  if (Array.isArray(a)) {
    if (a.length !== b.length) return `${p}.length: ${a.length} vs ${b.length}`;
    for (let i = 0; i < a.length; i++) {
      const d = jsonDiff(a[i], b[i], `${p}[${i}]`);
      if (d) return d;
    }
    return null;
  }
  const ka = Object.keys(a), kb = Object.keys(b);
  for (const k of ka) if (!(k in b)) return `${p}.${k}: present in node only (${short(a[k])})`;
  for (const k of kb) if (!(k in a)) return `${p}.${k}: present in rust only (${short(b[k])})`;
  for (const k of ka) {
    const d = jsonDiff(a[k], b[k], `${p}.${k}`);
    if (d) return d;
  }
  return null;
}
// First difference in SHAPE between two JSON values, or null (see SHAPE_ROUTES).
function shapeDiff(a, b, p = "$") {
  const kind = (x) => (x === null ? "null" : Array.isArray(x) ? "array" : typeof x);
  const ka = kind(a), kb = kind(b);
  if (ka !== kb) {
    const ok = (ka === "null" && kb === "number") || (ka === "number" && kb === "null");
    return ok ? null : `${p}: ${ka} vs ${kb} (${short(a)} vs ${short(b)})`;
  }
  if (ka === "array") {
    if (Math.abs(a.length - b.length) > Math.max(2, Math.ceil(0.1 * Math.max(a.length, b.length))))
      return `${p}.length: ${a.length} vs ${b.length} (beyond the row-count tolerance)`;
    for (let i = 0; i < Math.min(a.length, b.length); i++) {
      const d = shapeDiff(a[i], b[i], `${p}[${i}]`);
      if (d) return d;
    }
    return null;
  }
  if (ka !== "object") return null;
  for (const k of Object.keys(a)) if (!(k in b)) return `${p}.${k}: present in node only (${short(a[k])})`;
  for (const k of Object.keys(b)) if (!(k in a)) return `${p}.${k}: present in rust only (${short(b[k])})`;
  for (const k of Object.keys(a)) {
    const d = shapeDiff(a[k], b[k], `${p}.${k}`);
    if (d) return d;
  }
  return null;
}
const short = (x) => {
  const s = JSON.stringify(x);
  return s === undefined ? "undefined" : s.length > 160 ? s.slice(0, 160) + "..." : s;
};

// ---------------------------------------------------------------- helpers: temp dirs, fakes, servers
const temps = [];
const tempDir = (prefix) => {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  temps.push(d);
  return d;
};

function listen(handler) {
  return new Promise((resolve) => {
    const s = http.createServer(handler);
    s.listen(0, "127.0.0.1", () => resolve(s));
  });
}
const readAll = (req) =>
  new Promise((resolve) => {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
  });

// Webhook receiver: the servers run one after the other, so requests are recorded under the one
// running now (the URLs are the same for both, as they end up inside the alerts).
const hooks = { node: [], rust: [] };
let current = "node";
const hookServer = await listen(async (req, res) => {
  const body = await readAll(req);
  hooks[current].push({ method: req.method, path: req.url, contentType: req.headers["content-type"], body });
  res.writeHead(req.url.includes("fail") ? 500 : 200).end("ok");
});
const HOOK = (p) => `http://127.0.0.1:${hookServer.address().port}/hook/${p}`;

// Fake PTQ: answers every call with a fixed JSON (records them per target, by the Host-free path).
// Each call also records the script step that was running (`step`), so the calls one route makes
// at once can be compared in any order.
const ptqCalls = [];
let currentStep = -1;
const ptqServer = await listen(async (req, res) => {
  const step = currentStep;
  const body = await readAll(req);
  ptqCalls.push({ target: current, step, method: req.method, url: req.url, body });
  res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ ok: true, fake: true, path: req.url }));
});
const PTQ_URL = `http://127.0.0.1:${ptqServer.address().port}`;

const children = new Set();
const cleanup = () => {
  for (const c of children) try { c.kill("SIGKILL"); } catch {}
  for (const d of temps) try { fs.rmSync(d, { recursive: true, force: true }); } catch {}
};
process.on("exit", cleanup);
for (const sig of ["SIGTERM", "SIGINT"]) process.on(sig, () => { cleanup(); process.exit(1); });

function start(target) {
  const home = tempDir(`qt-parity-home-${target}-`);
  const env = {
    ...process.env,
    QT_OFFLINE: "1",
    QT_DATA_DIR: tempDir(`qt-parity-data-${target}-`),
    PORT: String(40000 + Math.floor(Math.random() * 9000)),
    HOME: home,
    PTQ_HOME: home,
    PTQ_URL,
  };
  delete env.HTTP_PROXY, delete env.HTTPS_PROXY, delete env.http_proxy, delete env.https_proxy;
  let child;
  if (target === "node") {
    const root = tempDir("qt-parity-ref-");
    fs.cpSync(REF, root, { recursive: true, filter: (src) => !/[\\/](node_modules|data)$/.test(src) });
    child = spawn(process.execPath, ["server.js"], { cwd: root, env, stdio: "pipe" });
  } else {
    const custom = tempDir("qt-parity-custom-");
    fs.cpSync(path.join(REF, "custom"), custom, { recursive: true });
    child = spawn(BIN, [], { env: { ...env, QT_ROOT: REF, QT_CUSTOM_DIR: custom }, stdio: "pipe" });
  }
  children.add(child);
  const exited = new Promise((r) => child.on("exit", (code) => { children.delete(child); r(code); }));
  let out = "";
  child.stderr.on("data", (d) => { out += d; });
  const ready = new Promise((ok, no) => {
    child.stdout.on("data", (d) => {
      out += d;
      const m = /localhost:(\d+)/.exec(out);
      if (m) ok(Number(m[1]));
    });
    exited.then((code) => no(new Error(`${target} exited (${code}) before it started:\n${out}`)));
  });
  const timeout = new Promise((_, no) => setTimeout(() => no(new Error(`${target} took over 60 s to start`)), 60000).unref());
  return { child, exited, ready: Promise.race([ready, timeout]), output: () => out };
}

// One raw request (node:http: exact paths, any Host/Origin, HEAD, oversized bodies).
function request(port, { method = "GET", path: p = "/", headers = {}, body, sse = false, timeout = 120000 }) {
  return new Promise((resolve) => {
    const data = body === undefined ? undefined : Buffer.isBuffer(body) ? body : Buffer.from(typeof body === "string" ? body : JSON.stringify(body));
    const h = { ...headers };
    if (data && !Object.keys(h).some((k) => k.toLowerCase() === "content-length")) h["content-length"] = data.length;
    let done = false;
    const finish = (r) => {
      if (!done) {
        done = true;
        resolve(r);
      }
    };
    const req = http.request({ host: "127.0.0.1", port, method, path: p, headers: h, agent: false, setHost: !("host" in h) }, (res) => {
      const chunks = [];
      res.on("data", (c) => {
        chunks.push(c);
        if (sse) {
          finish({ status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks) });
          res.destroy();
        }
      });
      res.on("end", () => finish({ status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks) }));
      res.on("error", (e) => finish({ status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks), error: e.code || e.message }));
    });
    req.setTimeout(timeout, () => {
      req.destroy();
      finish({ error: "client timeout" });
    });
    req.on("error", (e) => finish({ error: e.code || e.message }));
    if (data) req.end(data);
    else req.end();
  });
}

// ---------------------------------------------------------------- the script
const QT = { "x-qt": "1", "content-type": "application/json" };
const { EXAMPLE_STRATEGIES } = await import(path.join(REF, "public/lib/backtest.js"));

const listFiles = (dir, base = dir) =>
  fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const full = path.join(dir, e.name);
    return e.isDirectory() ? listFiles(full, base) : [path.relative(base, full).split(path.sep).join("/")];
  });

// Module tags: who builds the engine side (for "501 not merged") and whether the original reads
// the network for it even offline ("net").
const MODULE = {
  "/api/probe": "live", "/api/screener?universe=india": "live", "/api/search": "live", "/api/spread": "live", "/api/calendar": "live",
  "/api/earnings": "market-info", "/api/dividends": "market-info", "/api/news": "market-info", "/api/financials": "market-info",
  "/api/imports": "imports", "/api/import/bars": "imports", "/api/import/signal": "imports",
  "/api/ptq/status": "ptq", "/api/ptq/overview": "ptq", "/api/ptq/check": "ptq", "/api/ptq/kill-switch": "ptq", "/api/ptq/arms/:id/disarm": "ptq",
};
const NET = new Set(["/api/probe", "/api/search", "/api/spread", "/api/calendar", "/api/screener?universe=india"]);

const bars = ["time,open,high,low,close,volume", ...Array.from({ length: 40 }, (_, i) => {
  const t = new Date(Date.UTC(2024, 0, 1 + i)).toISOString().slice(0, 10);
  const c = 100 + 10 * Math.sin(i / 5);
  return `${t},${(c - 1).toFixed(2)},${(c + 2).toFixed(2)},${(c - 2).toFixed(2)},${c.toFixed(2)},${1000 + i}`;
})].join("\n");
const signals = ["time,position", ...Array.from({ length: 40 }, (_, i) => `${new Date(Date.UTC(2024, 0, 1 + i)).toISOString().slice(0, 10)},${i % 10 < 5 ? 1 : 0}`)].join("\n");
const strategies = Object.entries(EXAMPLE_STRATEGIES);
const simple = { indicators: {}, entryLong: [{ left: "close", op: "crossesAbove", right: 30000 }], exitLong: [{ left: "close", op: "crossesBelow", right: 30000 }] };
const goodCustom = "export default { name: 'Parity fine', calc: (bars, p, ta) => ({ value: ta.source(bars) }) };";
const brokenCustom = "export default { name: 'Broken', calc: (bars) => ({ value: bars.slice(5).map((b) => b.close) }) };";

// Each step: route (label for the table), and the request. `body`/`path` may be functions of the
// per-server context (ids captured from earlier answers). `capture(json, ctx)` keeps ids.
const S = [];
const step = (route, req) => S.push({ route, ...req });

// static files
step("static /", { path: "/" });
step("static /", { path: "/index.html" });
for (const f of listFiles(path.join(REF, "public"))) step("static public/*", { path: "/" + f.split("/").map(encodeURIComponent).join("/") });
for (const f of listFiles(path.join(REF, "custom"))) step("static /custom/*", { path: "/custom/" + encodeURIComponent(f) });
step("static public/*", { path: "/nope.js" });
step("static public/*", { path: "/js/" });
step("static public/*", { path: "/..%2F..%2Fserver.js" });
step("static public/*", { path: "/%E0%A4%A" });
step("static /custom/*", { path: "/custom/..%2Fserver.js" });
step("static /custom/*", { path: "/custom/nope.js" });
step("static /", { method: "HEAD", path: "/" });
step("static public/*", { method: "HEAD", path: "/css/app.css" });
// access rules
step("access: Host", { path: "/api/health", headers: { host: "evil.com" } });
step("access: Host", { path: "/", headers: { host: "192.168.1.50:3777" } });
step("access: x-qt", { method: "POST", path: "/api/alerts", headers: { "content-type": "application/json" }, body: {} });
step("access: x-qt", { method: "PUT", path: "/api/state", headers: { "x-qt": "2", "content-type": "application/json" }, body: {} });
step("access: Origin", { method: "POST", path: "/api/alerts/check", headers: { ...QT, origin: "http://evil.com" } });
step("access: Origin", { method: "POST", path: "/api/alerts/check", headers: { ...QT, origin: "null" } });
step("access: Origin", { method: "POST", path: "/api/alerts/check", headers: (c) => ({ ...QT, origin: `http://127.0.0.1:${c.port}` }) });
// health, indicators, unknown
step("/api/health", { path: "/api/health" });
step("/api/health", { method: "HEAD", path: "/api/health" });
step("/api/indicators", { path: "/api/indicators" });
step("unknown endpoint", { path: "/api/nope" });
step("unknown endpoint", { method: "PUT", path: "/api/alerts", headers: QT, body: {} });
step("unknown endpoint", { method: "HEAD", path: "/api/alerts" });
step("unknown endpoint", { method: "DELETE", path: "/api/state", headers: QT });
// market data (offline fixtures)
step("/api/resolve", { path: "/api/resolve?symbol=BTC%2FUSDT" });
step("/api/resolve", { path: "/api/resolve?symbol=EUR%2FUSD" });
step("/api/resolve", { path: "/api/resolve?symbol=" });
step("/api/resolve", { path: "/api/resolve?symbol=a%20b%2Fc%3Fd" });
step("/api/candles", { path: "/api/candles?symbol=BTCUSDT&tf=1D&limit=50" });
step("/api/candles", { path: "/api/candles?symbol=BINANCE:ETHUSDT&tf=1W&limit=20" });
step("/api/candles", { path: "/api/candles?symbol=BTCUSDT%2FETHUSDT&tf=1D&limit=20" });
step("/api/candles", { path: "/api/candles?symbol=BTCUSDT&tf=4h&limit=30" });
step("/api/candles", { path: "/api/candles?symbol=BTCUSDT&tf=banana" });
step("/api/candles", { path: "/api/candles?symbol=&tf=1D" });
step("/api/candles", { path: "/api/candles?tf=1D" });
step("/api/quotes", { path: "/api/quotes?symbols=BINANCE:BTCUSDT,BINANCE:ETHUSDT" });
step("/api/quotes", { path: "/api/quotes" });
step("/api/screener", { path: "/api/screener" });
step("/api/screener", { path: "/api/screener?universe=stocks" });
step("/api/screener", { path: "/api/screener?universe=etf" });
// scan
step("/api/scan", { method: "POST", path: "/api/scan", headers: QT, body: { symbols: ["BTCUSDT", "BINANCE:ETHUSDT", "NOPE!!", 5], rules: [{ left: "close", op: ">", right: 1 }, { left: "rsi", op: "<", right: 70 }], indicators: { rsi: { id: "rsi", params: { length: 14 } } } } });
step("/api/scan", { method: "POST", path: "/api/scan", headers: QT, body: { symbols: ["BTCUSDT"], rules: [{ left: "ghost", op: ">", right: 1 }] } });
step("/api/scan", { method: "POST", path: "/api/scan", headers: QT, body: { symbols: "BTCUSDT" } });
step("/api/scan", { method: "POST", path: "/api/scan", headers: QT, body: "{not json" });
step("/api/scan", { path: "/api/scan" });
// backtest
for (const [name, s] of strategies) step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BINANCE:BTCUSDT", tf: "1D", strategy: s }, label: name });
for (const [name, s] of strategies.slice(0, 2))
  step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BTCUSDT", tf: "1D", strategy: s, quantChecks: true, equity: true }, label: `${name} +quant +equity` });
step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BTCUSDT", tf: "1D", strategy: simple, quantChecks: true }, label: "quant.test strategy" });
step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BTCUSDT", tf: "1D", limit: 300, strategy: { ...strategies[0][1], intrabar: "magnifier" }, equity: true }, label: "magnifier" });
step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BTCUSDT", tf: "1W", strategy: { ...simple, intrabar: "ohlc", stopLossPct: 2, takeProfitPct: 5 } }, label: "1W ohlc stops" });
step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BTCUSDT", tf: "1D" } });
step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BTCUSDT", strategy: [] } });
step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BTCUSDT", strategy: { entryLong: [{ left: "close", op: "??", right: 1 }] } } });
step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BTCUSDT", tf: "banana", strategy: simple } });
step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: "[]" });
// state
step("/api/state", { path: "/api/state" });
step("/api/state", { method: "PUT", path: "/api/state", headers: QT, body: { watchlists: { Crypto: ["BINANCE:BTCUSDT", "BINANCE:ETHUSDT"] }, layout: { a: 1 } } });
step("/api/state", { method: "PUT", path: "/api/state", headers: QT, body: { layout: { b: 2 }, "10": "x" } });
step("/api/state", { method: "PUT", path: "/api/state", headers: QT, body: "[1]" });
step("/api/state", { method: "PUT", path: "/api/state", headers: QT, body: "nope" });
step("/api/state", { method: "PUT", path: "/api/state", headers: QT, body: "" });
step("/api/state", { path: "/api/state" });
step("oversized body", { method: "PUT", path: "/api/state", headers: QT, body: Buffer.alloc(21e6, 0x20) });
step("oversized body", { method: "POST", path: "/api/alerts", headers: QT, body: Buffer.alloc(2.1e6, 0x20) });
// alerts
step("/api/alerts", { path: "/api/alerts" });
step("/api/alerts", { method: "POST", path: "/api/alerts", headers: QT, body: (c) => ({ symbol: "BINANCE:BTCUSDT", tf: "1D", left: "close", op: ">", right: 1, webhook: HOOK("generic") }), capture: (j, c) => (c.a1 = j.id) });
step("/api/alerts", { method: "POST", path: "/api/alerts", headers: QT, body: (c) => ({ watchlist: "Crypto", tf: "1D", left: "close", op: ">", right: 0, trigger: "oncePerBar", webhook: HOOK("fail") }), capture: (j, c) => (c.a2 = j.id) });
step("/api/alerts", { method: "POST", path: "/api/alerts", headers: QT, body: { symbol: "BTCUSDT", tf: "1D", match: "any", conditions: [{ left: "close", op: ">", right: 1 }, { left: "rsi", op: "<", right: 0 }], indicators: { rsi: { id: "rsi", params: { length: 14 } } }, message: "multi" }, capture: (j, c) => (c.a3 = j.id) });
step("/api/alerts", { method: "POST", path: "/api/alerts", headers: QT, body: { symbol: "BTCUSDT", right: 1, op: "bogus" } });
step("/api/alerts", { method: "POST", path: "/api/alerts", headers: QT, body: { symbol: "BTCUSDT", op: ">", right: 1, left: "nope" } });
step("/api/alerts", { method: "POST", path: "/api/alerts", headers: QT, body: { tf: "1D", left: "close", op: ">", right: 0 } });
step("/api/alerts", { method: "POST", path: "/api/alerts", headers: QT, body: { symbol: "BTCUSDT", conditions: Array.from({ length: 6 }, () => ({ left: "close", op: ">", right: 1 })) } });
step("/api/alerts", { method: "POST", path: "/api/alerts", headers: QT, body: "x" });
step("/api/alerts/:id", { method: "PATCH", path: (c) => `/api/alerts/${c.a3}`, headers: QT, body: { message: "patched", trigger: "oncePerBarClose" } });
step("/api/alerts/:id", { method: "PATCH", path: (c) => `/api/alerts/${c.a3}`, headers: QT, body: { op: "nope" } });
step("/api/alerts/:id", { method: "PATCH", path: "/api/alerts/doesnotexist", headers: QT, body: "{}" });
step("/api/alerts/:id", { method: "GET", path: "/api/alerts/doesnotexist" });
step("/api/alerts/check", { method: "POST", path: "/api/alerts/check", headers: QT });
step("/api/alerts/check", { path: "/api/alerts/check" });
step("/api/alerts", { path: "/api/alerts" });
step("/api/alerts/log", { path: "/api/alerts/log" });
step("/api/alerts/check", { method: "POST", path: "/api/alerts/check", headers: QT });
step("/api/alerts/log", { method: "POST", path: "/api/alerts/log", headers: QT });
step("/api/alerts/:id", { method: "DELETE", path: (c) => `/api/alerts/${c.a1}`, headers: QT });
step("/api/alerts/:id", { method: "DELETE", path: "/api/alerts/doesnotexist", headers: QT });
step("/api/alerts", { path: "/api/alerts" });
step("/api/health", { path: "/api/health" });
step("/api/webhook-test", { method: "POST", path: "/api/webhook-test", headers: QT, body: (c) => ({ url: HOOK("test") }) });
step("/api/webhook-test", { method: "POST", path: "/api/webhook-test", headers: QT, body: (c) => ({ url: HOOK("fail") }) });
step("/api/webhook-test", { method: "POST", path: "/api/webhook-test", headers: QT, body: { url: "ftp://x" } });
step("/api/webhook-test", { method: "POST", path: "/api/webhook-test", headers: QT });
// events
step("/api/events", { path: "/api/events", sse: true });
// custom indicators
step("/api/custom", { path: "/api/custom" });
step("/api/custom", { method: "POST", path: "/api/custom", headers: QT, body: { name: "Parity check", code: brokenCustom } });
step("/api/custom", { method: "POST", path: "/api/custom", headers: QT, body: { name: "Parity check", code: goodCustom } });
step("/api/custom", { method: "POST", path: "/api/custom", headers: QT, body: { name: "Parity check", code: brokenCustom } });
step("/api/custom", { method: "POST", path: "/api/custom", headers: QT, body: { name: "Parity pine", code: '//@version=5\nindicator("My RSI")\nplot(ta.rsi(close, 14))' } });
step("/api/custom", { method: "POST", path: "/api/custom", headers: QT, body: { name: "Parity cjs", code: "module.exports = { name: 'CJS', calc: (bars, p, ta) => ({ value: ta.source(bars) }) };" } });
step("/api/custom", { method: "POST", path: "/api/custom", headers: QT, body: { name: "x", code: "const a = 1;" } });
step("/api/custom", { method: "POST", path: "/api/custom", headers: QT, body: { name: "Parity throws", code: "export default { name: 'T', calc: () => { throw new Error('nope') } };" } });
step("/api/custom", { path: "/api/custom" });
step("static /custom/*", { path: "/custom/parity-check.js" });
step("/api/indicators", { path: "/api/indicators" });
step("/api/backtest", { method: "POST", path: "/api/backtest", headers: QT, body: { symbol: "BTCUSDT", strategy: { indicators: { p: { id: "custom:parity-check" } }, entryLong: [{ left: "close", op: "crossesAbove", right: "p" }], exitLong: [{ left: "close", op: "crossesBelow", right: "p" }] } }, label: "custom indicator" });
step("/api/custom/:file", { method: "DELETE", path: "/api/custom/parity-check.js", headers: QT });
step("/api/custom/:file", { method: "DELETE", path: "/api/custom/parity-cjs.js", headers: QT });
step("/api/custom/:file", { method: "DELETE", path: "/api/custom/..%2F..%2Fnope.js", headers: QT });
step("/api/custom/:file", { path: "/api/custom/parity-check.js" });
step("/api/custom", { path: "/api/custom" });
// imports
step("/api/imports", { path: "/api/imports" });
step("/api/import/bars", { method: "POST", path: "/api/import/bars?name=parity%20bars.csv", headers: { "x-qt": "1" }, body: bars });
step("/api/import/bars", { method: "POST", path: "/api/import/bars?name=", headers: { "x-qt": "1" }, body: bars });
step("/api/import/bars", { method: "POST", path: "/api/import/bars?name=bad", headers: { "x-qt": "1" }, body: "a,b\n1,2" });
step("/api/candles", { path: "/api/candles?symbol=CSV:PARITY_BARS&tf=1D&limit=20", label: "CSV import", module: "imports" });
step("/api/candles", { path: "/api/candles?symbol=CSV:NOPE&tf=1D", module: "imports" });
step("/api/import/signal", { method: "POST", path: "/api/import/signal?name=parity", headers: { "x-qt": "1" }, body: signals });
step("/api/import/signal", { method: "POST", path: "/api/import/signal?name=parity2", headers: { "x-qt": "1" }, body: "nothing here" });
step("/api/imports", { path: "/api/imports", dep: "imports" });
step("/api/custom/:file", { method: "DELETE", path: "/api/custom/signal-parity.js", headers: QT });
// PTQ (fake PTQ only)
step("/api/ptq/status", { path: "/api/ptq/status" });
step("/api/ptq/overview", { path: "/api/ptq/overview" });
step("/api/ptq/check", { method: "POST", path: "/api/ptq/check", headers: QT, body: { strategy: simple, symbol: "BINANCE:BTCUSDT", tf: "1h", name: "parity" } });
step("/api/ptq/check", { method: "POST", path: "/api/ptq/check", headers: QT, body: {} });
// The two control calls only go out once the fake PTQ has seen a call from this server (proof it
// honours PTQ_URL): a real PTQ may listen on the default 127.0.0.1:8787.
step("/api/ptq/kill-switch", { method: "POST", path: "/api/ptq/kill-switch", headers: QT, ptqGuard: true });
step("/api/ptq/kill-switch", { path: "/api/ptq/kill-switch" });
step("/api/ptq/arms/:id/disarm", { method: "POST", path: "/api/ptq/arms/arm%2520one/disarm", headers: QT, ptqGuard: true });
step("/api/ptq/arms/:id/disarm", { method: "POST", path: "/api/ptq/arms//disarm", headers: QT });
// sources the original reads from the network even offline, and market info (kept late so the
// health checks above aren't affected by what these record)
step("/api/screener?universe=india", { path: "/api/screener?universe=india" });
step("/api/search", { path: "/api/search?q=btc" });
step("/api/search", { path: "/api/search" });
step("/api/spread", { path: "/api/spread?symbol=BINANCE:BTCUSDT" });
step("/api/spread", { path: "/api/spread?symbol=" });
step("/api/calendar", { path: "/api/calendar" });
step("/api/probe", { path: "/api/probe" });
step("/api/earnings", { path: "/api/earnings?days=3" });
step("/api/dividends", { path: "/api/dividends" });
step("/api/news", { path: "/api/news?symbol=AAPL" });
step("/api/news", { path: "/api/news" });
step("/api/financials", { path: "/api/financials?symbol=AAPL&frequency=quarterly" });
step("/api/financials", { path: "/api/financials" });
// shutdown (last)
step("/api/shutdown", { method: "POST", path: "/api/shutdown" });
step("/api/shutdown", { method: "GET", path: "/api/shutdown" });
step("/api/shutdown", { method: "POST", path: "/api/shutdown", headers: QT, shutdown: true });

// PTQ calls each server made, in order, except that the calls made during one /api/ptq/overview
// step are sorted (they are sent at once; arrival order is a race).
const UNORDERED_PTQ = new Set(["/api/ptq/overview"]);
function ptqCallsDiff(all) {
  const key = (c) => JSON.stringify([c.method, c.url, c.body]);
  const calls = (t) => {
    const list = all.filter((c) => c.target === t).map(({ target, ...c }) => c);
    const out = [];
    for (let i = 0; i < list.length; ) {
      let j = i + 1;
      const unordered = list[i].step >= 0 && UNORDERED_PTQ.has(S[list[i].step]?.route);
      if (unordered) while (j < list.length && list[j].step === list[i].step) j++;
      const group = list.slice(i, j);
      if (unordered) group.sort((a, b) => (key(a) < key(b) ? -1 : key(a) > key(b) ? 1 : 0));
      out.push(...group);
      i = j;
    }
    return out;
  };
  return jsonDiff(calls("node"), calls("rust"));
}

// The comparer checks itself on doctored answers: each pair must give the verdict listed.
function selfTest() {
  const res = (body, extra = {}) => ({ status: 200, headers: { "content-type": "application/json; charset=utf-8" }, body: Buffer.from(JSON.stringify(body)), ...extra });
  const exact = { route: "/api/candles" }, shaped = { route: "/api/spread" };
  const candles = { symbol: "X", candles: [{ time: 1, open: 2 }] };
  const spread = { symbol: "BINANCE:BTCUSDT", bid: 1, ask: 2, spread: 1, source: "Binance" };
  const ov = S.findIndex((s) => s.route === "/api/ptq/overview");
  const chk = S.findIndex((s) => s.route === "/api/ptq/check");
  const call = (target, step, url) => ({ target, step, method: "GET", url, body: "" });
  const cases = [
    ["exact route, same body", compare(exact, res(candles), res(candles)), false],
    ["exact route, one value changed", compare(exact, res(candles), res({ ...candles, candles: [{ time: 1, open: 3 }] })), true],
    ["exact route, key order only", compare(exact, res({ a: 1, b: 2 }), res({ b: 2, a: 1 })), false],
    ["exact route, status changed", compare(exact, res(candles), res(candles, { status: 500 })), true],
    ["shape route, values moved", compare(shaped, res(spread), res({ ...spread, bid: 1.5, spread: 0.5 })), false],
    ["shape route, null for a number", compare(shaped, res(spread), res({ ...spread, bid: null })), false],
    ["shape route, key missing", compare(shaped, res(spread), res({ ...spread, source: undefined })), true],
    ["shape route, type changed", compare(shaped, res(spread), res({ ...spread, source: 5 })), true],
    ["shape route, header changed", compare(shaped, res(spread), res(spread, { headers: { "content-type": "text/plain" } })), true],
    ["shape route, rows 20 vs 19", compare(shaped, res(Array(20).fill({ a: 1 })), res(Array(19).fill({ a: 2 }))), false],
    ["shape route, rows 20 vs 5", compare(shaped, res(Array(20).fill({ a: 1 })), res(Array(5).fill({ a: 1 }))), true],
    ["probe, a site answered one side only", compare({ route: "/api/probe" }, res({ A: { ok: true, ms: 4 } }), res({ A: { ok: false, error: "HTTP 429" } })), false],
    ["probe, a source missing", compare({ route: "/api/probe" }, res({ A: { ok: true, ms: 4 }, B: { ok: true, ms: 1 } }), res({ A: { ok: true, ms: 4 } })), true],
    ["PTQ overview calls reordered", ptqCallsDiff([call("node", ov, "/a"), call("node", ov, "/b"), call("rust", ov, "/b"), call("rust", ov, "/a")]), false],
    ["PTQ overview call missing", ptqCallsDiff([call("node", ov, "/a"), call("node", ov, "/b"), call("rust", ov, "/b"), call("rust", ov, "/b")]), true],
    ["PTQ other calls reordered", ptqCallsDiff([call("node", chk, "/a"), call("node", chk, "/b"), call("rust", chk, "/b"), call("rust", chk, "/a")]), true],
  ];
  const wrong = cases.filter(([, d, want]) => Boolean(d) !== want);
  for (const [name, d, want] of wrong) console.error(`comparer self-test: "${name}" gave ${d ? "DIFF (" + d + ")" : "no difference"}, wanted ${want ? "DIFF" : "no difference"}`);
  if (wrong.length) throw new Error("the comparer failed its self-test");
  console.log(`Comparer self-test: ${cases.length}/${cases.length} doctored pairs judged right.\n`);
}

// ---------------------------------------------------------------- run
async function runAll(target) {
  current = target;
  const s = start(target);
  const port = await s.ready;
  const ctx = { target, port };
  const results = [];
  for (const st of S) {
    currentStep = S.indexOf(st);
    const val = (x) => (typeof x === "function" ? x(ctx) : x);
    if (st.ptqGuard && !ptqCalls.some((c) => c.target === target)) {
      results.push({ skipped: true, error: "skipped: no call from this server reached the fake PTQ (PTQ_URL)" });
      continue;
    }
    const r = await request(port, { method: st.method, path: val(st.path), headers: val(st.headers) || {}, body: val(st.body), sse: st.sse });
    if (st.capture && r.body) try { st.capture(JSON.parse(r.body.toString("utf8")), ctx); } catch {}
    results.push(r);
  }
  currentStep = -1;
  const code = await Promise.race([s.exited, new Promise((r) => setTimeout(() => r("still running"), 10000))]);
  if (code === "still running") s.child.kill("SIGKILL");
  return { results, exitCode: code, output: s.output() };
}

function compare(st, a, b) {
  if (a.skipped || b.skipped) return a.skipped && b.skipped ? null : `${a.skipped ? "node" : "rust"} ${(a.skipped ? a : b).error}`;
  if (a.error || b.error) return a.error === b.error && a.status === b.status ? null : `transport: node ${a.error || a.status} vs rust ${b.error || b.status}`;
  if (a.status !== b.status) return `status ${a.status} vs ${b.status}${b.status === 501 ? " (rust: " + b.body.toString().slice(0, 80) + ")" : ""}`;
  const names = new Set([...Object.keys(a.headers), ...Object.keys(b.headers)].filter((h) => !IGNORED_HEADERS.has(h)));
  for (const h of names) if (a.headers[h] !== b.headers[h]) return `header ${h}: ${short(a.headers[h])} vs ${short(b.headers[h])}`;
  const ct = a.headers["content-type"] || "";
  if (ct.startsWith("application/json") && a.body.length && b.body.length) {
    let x, y;
    try {
      x = JSON.parse(a.body.toString("utf8"));
    } catch {
      return "node body isn't JSON";
    }
    try {
      y = JSON.parse(b.body.toString("utf8"));
    } catch {
      return `rust body isn't JSON: ${b.body.toString("utf8").slice(0, 120)}`;
    }
    const route = st.route.startsWith("/api/") ? st.route : null;
    return (SHAPE_ROUTES.has(st.route) ? shapeDiff : jsonDiff)(normalise(x, route), normalise(y, route));
  }
  return a.body.equals(b.body) ? null : `body differs (${a.body.length} vs ${b.body.length} bytes): ${short(a.body.toString("utf8").slice(0, 120))} vs ${short(b.body.toString("utf8").slice(0, 120))}`;
}

let failed = false;
try {
  console.log(`parity: ${S.length} requests per server\n  reference: ${REF}\n  engine:    ${BIN}\n`);
  console.log("Normalised (allowlist):");
  for (const [what, why] of ALLOWLIST) console.log(`  - ${what}: ${why}`);
  console.log("");
  selfTest();
  const node = await runAll("node");
  const rust = await runAll("rust");

  const routes = new Map();
  S.forEach((st, i) => {
    const d = compare(st, node.results[i], rust.results[i]);
    const r = routes.get(st.route) || { steps: 0, diffs: [], rust501: 0, dep: 0, modules: new Set(), net: NET.has(st.route) };
    r.steps++;
    if (d) {
      r.diffs.push({ i, d, req: `${st.method || "GET"} ${typeof st.path === "function" ? "(dynamic)" : st.path}${st.label ? ` [${st.label}]` : ""}` });
      const rb = rust.results[i];
      if (rb.status === 501 || (rb.body && rb.body.toString("utf8").includes("Not built yet"))) {
        r.rust501++;
        r.modules.add(st.module || MODULE[st.route] || "?");
      } else if (st.dep || (rb.skipped && st.ptqGuard)) {
        r.dep++;
        r.modules.add(st.dep || "ptq");
      }
    }
    routes.set(st.route, r);
  });
  // Webhook requests each server made (bodies normalised like JSON answers).
  const hookDiff = (() => {
    const strip = (list) => list.map((h) => ({ ...h, body: (() => { try { return normalise(JSON.parse(h.body)); } catch { return h.body; } })() }));
    return jsonDiff(strip(hooks.node), strip(hooks.rust));
  })();
  routes.set("webhooks sent (alerts + test)", { steps: hooks.node.length, diffs: hookDiff ? [{ d: hookDiff, req: "captured by the local listener" }] : [], rust501: 0, dep: 0 });
  const ptqDiff = ptqCallsDiff(ptqCalls);
  const nCalls = (t) => ptqCalls.filter((c) => c.target === t).length;
  routes.set("PTQ calls (seen by the fake PTQ)", { steps: nCalls("node"), diffs: ptqDiff ? [{ d: ptqDiff, req: "" }] : [], rust501: 0, dep: ptqDiff && !nCalls("rust") ? 1 : 0, modules: new Set(["ptq"]) });
  routes.set("exit after /api/shutdown", { steps: 1, diffs: node.exitCode === rust.exitCode ? [] : [{ d: `exit ${node.exitCode} vs ${rust.exitCode}`, req: "" }], rust501: 0, dep: 0 });

  console.log("Route".padEnd(42) + "Result  Steps  Note");
  let pass = 0, diff = 0, not501 = 0, shaped = 0;
  for (const [route, r] of routes) {
    const ok = !r.diffs.length;
    ok ? (SHAPE_ROUTES.has(route) ? shaped++ : pass++) : diff++;
    const mods = [...(r.modules || [])].join(", ");
    const unmerged = !ok && r.rust501 + r.dep === r.diffs.length;
    const shape = ok && SHAPE_ROUTES.has(route);
    const note = shape ? "compared by shape (the original reads the network)" : ok ? "" : unmerged ? `${r.dep ? "after a 501" : "501"}: not merged yet (${mods})` : r.net ? "net (original reads the network)" : "REAL";
    if (unmerged) not501++;
    console.log(`${route.padEnd(42)}${(shape ? "SHAPE" : ok ? "PASS" : "DIFF").padEnd(8)}${String(r.steps).padEnd(7)}${note}${!ok ? ` (${r.diffs.length} differing)` : ""}`);
  }
  console.log(`\n${pass} routes PASS, ${shaped} SHAPE, ${diff} DIFF: ${not501} only because an engine module isn't merged yet (501), ${diff - not501} other\n`);
  for (const [route, r] of routes)
    for (const x of r.diffs.slice(0, VERBOSE ? 99 : 3)) console.log(`DIFF ${route}: ${x.req}\n     ${x.d}`);
  failed = diff > 0;
} catch (e) {
  console.error(e);
  failed = true;
} finally {
  for (const c of children) try { c.kill("SIGKILL"); } catch {}
  hookServer.close();
  ptqServer.close();
  for (const d of temps) fs.rmSync(d, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);
