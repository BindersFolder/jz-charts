// Live side-by-side check of the market-data side: the original Node server and the Rust engine,
// both on the real public sources, asked the same questions one after the other.
//
//   tools/bl sh tests/parity/run-live.sh            (builds qt-server, copies it, runs this)
//   QT_REFERENCE=$PWD/reference QT_BIN=path/to/qt-server node tests/parity/live-candles.mjs
//
// Compared: /api/candles (provider, notes, every closed bar: bars older than both answers' last
// bar, matched by time, values exact), /api/resolve (exact), /api/search (the same symbols in the
// same order), /api/quotes (same keys, prices within 0.5%), /api/screener per universe (same row
// keys, row count within 5%), /api/calendar (exact), /api/probe (same keys and ok flags).
//
// Gentle on the sources: one pass, sequential, ~300 ms between requests. A source that answers
// 429/403 (or a chart whose provider differs because a source "isn't answering") is reported as
// RATE, not as a mismatch. Each check that came out DIFF or RATE is asked once more after a pause
// (charts with limit+1, so neither server answers from its cache); the second verdict stands and
// is marked "(retried)". Exits 1 on any mismatch. Stops both servers and removes its temp dirs.
// Neither server can reach a PTQ: PTQ_URL defaults to a closed local port.
// Last line: "LIVE-SUMMARY ok=<n> diff=<n> rate=<n> vary=<n> total=<n>" (for tests/run-all.sh).
//
// Env: QT_LIVE_LIMIT (bars per chart, default 300), QT_LIVE_SYMBOLS / QT_LIVE_TFS (comma lists).

import os from "node:os";
import path from "node:path";
import fs from "node:fs";
import { spawn } from "node:child_process";

const REFERENCE = process.env.QT_REFERENCE;
const BIN = process.env.QT_BIN;
if (!REFERENCE || !BIN) {
  console.error("Set QT_REFERENCE (the reference/ folder) and QT_BIN (the qt-server binary)");
  process.exit(2);
}
const LIMIT = Number(process.env.QT_LIVE_LIMIT) || 300;
const GAP_MS = 300;
const RETRY_PAUSE_MS = Number(process.env.QT_LIVE_RETRY_PAUSE_MS) || 20000;
const SYMBOLS = (process.env.QT_LIVE_SYMBOLS ||
  [
    "BTCUSDT", "ETHUSDT", "SOL", // Binance spot (typed three ways)
    "COINBASE:BTC-USD", "COINBASE:AERO-USD", // Coinbase (the second isn't on Binance)
    "KRAKEN:XBTUSD", // Kraken
    "AAPL", "NVDA", "SPY", "QQQ", // US stocks and ETFs (Yahoo intraday, Nasdaq daily)
    "EURUSD", "USDJPY", "XAUUSD", // forex and gold (Yahoo, Kraken / PAXG behind)
    "CME:ES1!", "CME:NQ1!", // CME futures (Yahoo delayed)
    "BTCUSDT.P", "BYBIT:ETHUSDT.P", "BLOFIN:SOLUSDT.P", // perpetuals
    "^GSPC", // an index (Yahoo)
    "DERIV:R_75", // Deriv's socket
    "BTCUSDT/ETHUSDT", // a spread
  ].join(",")).split(",").filter(Boolean);
const TFS = (process.env.QT_LIVE_TFS || "1m,15m,1h,4h,1D,1W,1M,7m,3D").split(",").filter(Boolean);
const SEARCHES = ["btc", "aapl", "eur", "vol 75", "gold", "nq", "reliance", "eth.p"];
const UNIVERSES = ["crypto", "stocks", "etf", "india"];

const temps = [];
const tempDir = (prefix) => {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  temps.push(d);
  return d;
};
const children = new Set();
function stopAll() {
  for (const c of children) try { c.kill("SIGTERM"); } catch {}
}
function cleanup() {
  stopAll();
  for (const d of temps) try { fs.rmSync(d, { recursive: true, force: true }); } catch {}
}
process.on("exit", () => { for (const c of children) try { c.kill("SIGKILL"); } catch {} });
for (const sig of ["SIGINT", "SIGTERM", "SIGHUP"])
  process.on(sig, () => { cleanup(); process.exit(130); });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const randomPort = () => 41000 + Math.floor(Math.random() * 8000);

function start(name, cmd, args, opts) {
  const child = spawn(cmd, args, { ...opts, stdio: ["ignore", "pipe", "pipe"] });
  children.add(child);
  let out = "";
  const exited = new Promise((r) => child.on("exit", (code) => { children.delete(child); r(code); }));
  const ready = new Promise((ok, no) => {
    const look = (d) => { out += d; const m = /localhost:(\d+)/.exec(out); if (m) ok(Number(m[1])); };
    child.stdout.on("data", look);
    child.stderr.on("data", (d) => { out += d; });
    exited.then((code) => no(new Error(`${name} exited (${code}) before it started:\n${out}`)));
    setTimeout(() => no(new Error(`${name} didn't start in 60 s:\n${out}`)), 60000).unref();
  });
  return { child, ready, exited, name };
}

async function stop(s) {
  if (s.child.exitCode !== null || s.child.signalCode !== null) return;
  s.child.kill("SIGTERM");
  const t = setTimeout(() => s.child.kill("SIGKILL"), 10000);
  await s.exited;
  clearTimeout(t);
}

async function get(base, p) {
  try {
    const res = await fetch(base + p, { signal: AbortSignal.timeout(120000) });
    const text = await res.text();
    let body;
    try { body = JSON.parse(text); } catch { body = text; }
    return { status: res.status, body };
  } catch (e) {
    return { status: 0, body: { error: String(e.message || e) } };
  }
}

// Ask Node, then Rust, back to back; pause before the next pair.
async function both(p) {
  const n = await get(NODE, p);
  const r = await get(RUST, p);
  await sleep(GAP_MS);
  return { n, r };
}

const rows = []; // { area, what, verdict, detail }
const keyOrder = []; // charts whose bars match in value but list their keys in another order
const record = (area, what, verdict, detail = "") => {
  rows.push({ area, what, verdict, detail });
  console.log(`${verdict.padEnd(5)} ${area.padEnd(9)} ${what.padEnd(28)} ${detail}`);
};
// One check: `fn(retry)` asks both servers and returns [verdict, detail]; kept for the retry pass.
const checks = [];
async function check(area, what, fn) {
  const [verdict, detail] = await fn(false);
  record(area, what, verdict, detail);
  checks.push({ row: rows.at(-1), fn });
}
const rateLimited = (x) =>
  x.status === 429 || x.status === 403 ||
  /HTTP (429|403)|rate limiting|isn't answering|isn't reachable from here/.test(JSON.stringify(x.body ?? ""));
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const short = (x) => { const s = typeof x === "string" ? x : JSON.stringify(x); return s.length > 160 ? s.slice(0, 157) + "..." : s; };

let NODE, RUST;

async function main() {
  // The original from a temp copy of reference/ (it writes into its own folder), the Rust engine
  // reading reference/ in place with its data and custom folders in temp.
  const ref = tempDir("qt-live-ref-");
  fs.cpSync(REFERENCE, ref, { recursive: true, filter: (src) => !/[\\/](node_modules|data)$/.test(src) });
  const nodeData = tempDir("qt-live-ndata-");
  const rustData = tempDir("qt-live-rdata-");
  const rustCustom = tempDir("qt-live-rcustom-");
  fs.cpSync(path.join(REFERENCE, "custom"), rustCustom, { recursive: true });
  const env = { ...process.env, PTQ_URL: process.env.PTQ_URL || "http://127.0.0.1:9" };
  delete env.QT_OFFLINE;
  const node = start("node", process.execPath, ["server.js"], {
    cwd: ref,
    env: { ...env, PORT: String(randomPort()), QT_DATA_DIR: nodeData },
  });
  const rust = start("rust", BIN, [], {
    env: { ...env, PORT: String(randomPort()), QT_ROOT: path.resolve(REFERENCE), QT_DATA_DIR: rustData, QT_CUSTOM_DIR: rustCustom },
  });
  const servers = [node, rust];
  try {
    NODE = `http://127.0.0.1:${await node.ready}`;
    RUST = `http://127.0.0.1:${await rust.ready}`;
    console.log(`node ${NODE}   rust ${RUST}   limit ${LIMIT}`);
    const probe = await get(RUST, "/api/resolve?symbol=BTCUSDT");
    if (probe.status === 501) throw new Error(`the Rust engine answers 501: ${short(probe.body)}`);

    // ---- resolve
    for (const s of SYMBOLS)
      await check("resolve", s, async () => {
        const { n, r } = await both(`/api/resolve?symbol=${encodeURIComponent(s)}`);
        if (same(n, r)) return ["OK", short(n.body.id ?? n.body)];
        return [rateLimited(n) || rateLimited(r) ? "RATE" : "DIFF", `node ${n.status} ${short(n.body)} | rust ${r.status} ${short(r.body)}`];
      });

    // ---- candles
    for (const s of SYMBOLS)
      for (const tf of TFS) {
        const what = `${s} ${tf}`;
        await check("candles", what, async (retry) => {
        const { n, r } = await both(`/api/candles?symbol=${encodeURIComponent(s)}&tf=${tf}&limit=${LIMIT + (retry ? 1 : 0)}`);
        if (n.status !== 200 || r.status !== 200) {
          if (n.status === r.status && same(n.body, r.body)) return ["OK", `both ${n.status}: ${short(n.body.error ?? n.body)}`];
          if (n.status === r.status && n.status !== 200)
            return [rateLimited(n) || rateLimited(r) ? "RATE" : "DIFF", `both ${n.status}; node ${short(n.body.error)} | rust ${short(r.body.error)}`];
          return [rateLimited(n) || rateLimited(r) ? "RATE" : "DIFF", `node ${n.status} ${short(n.body.error ?? n.body.provider)} | rust ${r.status} ${short(r.body.error ?? r.body.provider)}`];
        }
        const a = n.body, b = r.body;
        const problems = [];
        if (a.provider !== b.provider) problems.push(`provider ${a.provider} vs ${b.provider}`);
        if (!same(a.notes, b.notes)) problems.push(`notes ${short(a.notes)} vs ${short(b.notes)}`);
        if (a.symbol !== b.symbol || a.tf !== b.tf) problems.push(`symbol/tf ${a.symbol} ${a.tf} vs ${b.symbol} ${b.tf}`);
        let closed = 0;
        if (a.provider === b.provider && a.candles.length && b.candles.length) {
          // Closed bars: older than both answers' last bar, in the window both cover.
          const lastA = a.candles.at(-1).time, lastB = b.candles.at(-1).time;
          const from = Math.max(a.candles[0].time, b.candles[0].time);
          const to = Math.min(lastA, lastB);
          // A bucket built from the oldest fetched bars can be partial (each side fetched its
          // history at a slightly different moment), so the window starts after the first one.
          const pick = (c) => c.filter((x) => x.time > from && x.time < to);
          const ca = pick(a.candles), cb = pick(b.candles);
          closed = ca.length;
          const vals = (x) => JSON.stringify(Object.keys(x).sort().map((k) => [k, x[k]]));
          if (ca.length !== cb.length) problems.push(`closed bars ${ca.length} vs ${cb.length}`);
          else {
            const k = ca.findIndex((x, i) => vals(x) !== vals(cb[i]));
            if (k >= 0) problems.push(`bar ${k} differs: ${short(ca[k])} vs ${short(cb[k])}`);
            else if (!retry && ca.some((x, i) => !same(Object.keys(x), Object.keys(cb[i]))))
              keyOrder.push(`${what}: ${short(Object.keys(ca[0]))} vs ${short(Object.keys(cb[0]))}`);
          }
          if (Math.abs(a.candles.length - b.candles.length) > 1) problems.push(`count ${a.candles.length} vs ${b.candles.length}`);
        }
        if (!problems.length) return ["OK", `${a.provider}, ${closed} closed bars${a.notes.length ? `, ${a.notes.length} note(s)` : ""}`];
        if (a.provider !== b.provider && (/isn't answering/.test(a.notes.join(" ") + b.notes.join(" ")))) return ["RATE", problems.join("; ")];
        return ["DIFF", problems.join("; ")];
        });
      }

    // ---- search
    for (const q of SEARCHES)
      await check("search", q, async () => {
      const { n, r } = await both(`/api/search?q=${encodeURIComponent(q)}`);
      const syms = (x) => (Array.isArray(x.body) ? x.body.map((y) => y.symbol) : x.body);
      if (same(n, r)) return ["OK", `${n.body.length} rows`];
      if (rateLimited(n) || rateLimited(r)) return ["RATE", `node ${n.status} ${short(n.body)} | rust ${r.status} ${short(r.body)}`];
      if (same(syms(n), syms(r))) return ["DIFF", `same symbols, other fields differ: ${short(n.body.find((x, i) => !same(x, r.body[i])))} vs ${short(r.body.find((x, i) => !same(x, n.body[i])))}`];
      {
        const a = syms(n), b = syms(r);
        const k = Array.isArray(a) && Array.isArray(b) ? a.findIndex((x, i) => x !== b[i]) : -1;
        const at = k >= 0 ? `first difference at row ${k}: ${short(a[k])} vs ${short(b[k])}; ` : "";
        // Rows built here (crypto, forex, futures, Deriv) must match; Nasdaq's and Yahoo's own
        // rows come in whatever order those sites answered each call with.
        const remote = (s) => /^(YAHOO|US):/.test(s);
        const local = (x) => (Array.isArray(x) ? x.filter((s) => !remote(s)) : x);
        const upstreamOnly = Array.isArray(a) && Array.isArray(b) && same(local(a), local(b)) && k >= 0 && remote(a[k]) && remote(b[k]);
        return [upstreamOnly ? "VARY" : "DIFF", `${at}${a.length} vs ${b.length} rows; node ${short(a.slice(k >= 0 ? k : 0))} | rust ${short(b.slice(k >= 0 ? k : 0))}`];
      }
      });

    // ---- quotes
    await check("quotes", "symbols", async () => {
      const list = SYMBOLS.filter((s) => !s.includes("/")).slice(0, 20).join(",");
      const { n, r } = await both(`/api/quotes?symbols=${encodeURIComponent(list)}`);
      const kn = Object.keys(n.body || {}).sort(), kr = Object.keys(r.body || {}).sort();
      if (!same(kn, kr)) return [rateLimited(n) || rateLimited(r) ? "RATE" : "DIFF", `keys: node ${short(kn)} | rust ${short(kr)}`];
      {
        const off = [];
        for (const k of kn) {
          const pa = n.body[k].price, pb = r.body[k].price;
          if (pa === undefined || pb === undefined) {
            if (!same(Object.keys(n.body[k]), Object.keys(r.body[k]))) off.push(`${k}: ${short(n.body[k])} vs ${short(r.body[k])}`);
          } else if (Math.abs(pa - pb) > 0.005 * Math.abs(pa)) off.push(`${k}: ${pa} vs ${pb}`);
          else if (!same(Object.keys(n.body[k]), Object.keys(r.body[k]))) off.push(`${k} fields: ${short(Object.keys(n.body[k]))} vs ${short(Object.keys(r.body[k]))}`);
        }
        return [off.length ? "DIFF" : "OK", off.join("; ") || `${kn.length} symbols`];
      }
    });

    // ---- screeners
    for (const u of UNIVERSES)
      await check("screener", u, async () => {
      const { n, r } = await both(`/api/screener?universe=${u}`);
      if (!Array.isArray(n.body) || !Array.isArray(r.body)) {
        const v = n.status === r.status ? "OK" : rateLimited(n) || rateLimited(r) ? "RATE" : "DIFF";
        return [v, `node ${n.status} ${short(n.body)} | rust ${r.status} ${short(r.body)}`];
      }
      const keys = (x) => [...new Set(x.body.map((y) => Object.keys(y).join(",")))].sort();
      const problems = [];
      if (!same(keys(n), keys(r))) problems.push(`row keys ${short(keys(n))} vs ${short(keys(r))}`);
      const cn = n.body.length, cr = r.body.length;
      if (Math.abs(cn - cr) > 0.05 * Math.max(cn, cr)) problems.push(`rows ${cn} vs ${cr}`);
      return [problems.length ? "DIFF" : "OK", problems.join("; ") || `${cn} vs ${cr} rows`];
      });

    // ---- calendar
    await check("calendar", "this week", async () => {
      const { n, r } = await both("/api/calendar");
      if (same(n, r)) return ["OK", `${Array.isArray(n.body) ? n.body.length : "?"} events`];
      return [rateLimited(n) || rateLimited(r) ? "RATE" : "DIFF", `node ${n.status} ${short(n.body)} | rust ${r.status} ${short(r.body)}`];
    });

    // ---- probe
    await check("probe", "sources", async () => {
      await sleep(2000); // the probe asks the calendar feed again
      const { n, r } = await both("/api/probe");
      // Both fill the answer as the checks finish, so key order isn't compared.
      const names = (x) => Object.keys(x.body || {}).sort();
      const flags = (x) => Object.fromEntries(names(x).map((k) => [k, x.body[k].ok]));
      const odd = names(n).filter((k) => n.body[k]?.ok !== r.body[k]?.ok);
      const why = odd.map((k) => `${k}: node ${short(n.body[k])} | rust ${short(r.body[k])}`).join("; ");
      if (!same(names(n), names(r))) return ["DIFF", `names ${short(names(n))} vs ${short(names(r))}`];
      if (!odd.length) return ["OK", `${names(n).length} checks, ${Object.values(flags(n)).filter(Boolean).length} ok`];
      if (odd.every((k) => /HTTP (429|403)|timed out/.test(JSON.stringify([n.body[k], r.body[k]])))) return ["RATE", why];
      return ["DIFF", why];
    });

    // ---- one retry for what failed, after a pause
    const again = checks.filter((c) => c.row.verdict === "DIFF" || c.row.verdict === "RATE");
    if (again.length) {
      console.log(`\nAsking ${again.length} failed check(s) once more after ${RETRY_PAUSE_MS / 1000} s:`);
      await sleep(RETRY_PAUSE_MS);
      for (const c of again) {
        const [verdict, detail] = await c.fn(true);
        Object.assign(c.row, { verdict, detail: `${detail} (retried; first: ${c.row.verdict})` });
        console.log(`${verdict.padEnd(5)} ${c.row.area.padEnd(9)} ${c.row.what.padEnd(28)} ${c.row.detail}`);
      }
    }
  } finally {
    for (const s of servers) await stop(s).catch(() => {});
    cleanup();
  }

  const count = (v) => rows.filter((x) => x.verdict === v).length;
  console.log(
    `\n${rows.length} checks: ${count("OK")} OK, ${count("DIFF")} DIFF, ${count("RATE")} RATE (a source rate limiting or not answering), ` +
      `${count("VARY")} VARY (Nasdaq's or Yahoo's own search rows came back in another order between the two calls)`,
  );
  if (keyOrder.length) {
    console.log(`\nSame values, other key order in the bar objects (${keyOrder.length} charts; not counted as a mismatch):`);
    for (const k of keyOrder) console.log(`  ${k}`);
  }
  if (count("DIFF")) {
    console.log("\nMismatches:");
    for (const x of rows.filter((x) => x.verdict === "DIFF")) console.log(`  ${x.area} ${x.what}: ${x.detail}`);
  }
  if (count("RATE")) {
    console.log("\nRate limited or not answering (not counted as a mismatch):");
    for (const x of rows.filter((x) => x.verdict === "RATE")) console.log(`  ${x.area} ${x.what}: ${x.detail}`);
  }
  console.log(`LIVE-SUMMARY ok=${count("OK")} diff=${count("DIFF")} rate=${count("RATE")} vary=${count("VARY")} total=${rows.length}`);
  process.exit(count("DIFF") ? 1 : 0);
}

main().catch((e) => {
  console.error(e);
  cleanup();
  process.exit(2);
});
