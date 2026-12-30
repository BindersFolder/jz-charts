// Your own data files over HTTP, original vs Rust: the same requests go to the original
// (`node server.js` from a temp copy of reference/) and to the Rust binary (QT_BIN), both offline
// with their own temp data and custom folders, and each answer's status and body must be the same
// byte for byte. Covers /api/imports, /api/import/bars, /api/import/signal, charting CSV:NAME
// through /api/candles, search, a spread of two imports, and a backtest of an imported signal.
//
//   tools/bl sh -c 'cargo build -p qt-engine --bin qt-server && QT_BIN=$CARGO_TARGET_DIR/debug/qt-server node --test tests/http/imports.test.mjs'

import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import fs from "node:fs";
import { spawn } from "node:child_process";

const REFERENCE = process.env.QT_REFERENCE;
if (!REFERENCE) throw new Error("Set QT_REFERENCE to the reference/ folder");
if (!process.env.QT_BIN) throw new Error("Set QT_BIN to the qt-server binary");

const temps = [];
const tempDir = (prefix) => {
  const d = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  temps.push(d);
  return d;
};

function start(kind) {
  const port = 40000 + Math.floor(Math.random() * 20000);
  // PTQ_URL: never a real PTQ (a closed local port unless the caller names a fake one).
  const env = { ...process.env, PTQ_URL: process.env.PTQ_URL || "http://127.0.0.1:9", PORT: String(port), QT_OFFLINE: "1", QT_DATA_DIR: tempDir(`qt-imphttp-${kind}-data-`) };
  let cmd, args, opts;
  if (kind === "node") {
    const root = tempDir("qt-imphttp-ref-");
    fs.cpSync(REFERENCE, root, { recursive: true, filter: (src) => !/[\\/](node_modules|data)$/.test(src) });
    [cmd, args, opts] = [process.execPath, ["server.js"], { cwd: root, env, stdio: "pipe" }];
  } else {
    const custom = tempDir("qt-imphttp-custom-");
    fs.cpSync(path.join(REFERENCE, "custom"), custom, { recursive: true });
    [cmd, args, opts] = [process.env.QT_BIN, [], { env: { ...env, QT_ROOT: path.resolve(REFERENCE), QT_CUSTOM_DIR: custom }, stdio: "pipe" }];
  }
  const child = spawn(cmd, args, opts);
  const exited = new Promise((r) => child.on("exit", r));
  let out = "";
  child.stderr.on("data", (d) => (out += d));
  const ready = new Promise((ok, no) => {
    child.stdout.on("data", (d) => {
      out += d;
      const m = /localhost:(\d+)/.exec(out);
      if (m) ok(`http://127.0.0.1:${m[1]}`);
    });
    exited.then((code) => no(new Error(`${kind} exited (${code}) before it started:\n${out}`)));
  });
  return { child, exited, ready };
}

const servers = {};
before(async () => {
  servers.node = start("node");
  servers.rust = start("rust");
  servers.node.base = await servers.node.ready;
  servers.rust.base = await servers.rust.ready;
});
after(async () => {
  for (const s of Object.values(servers)) {
    if (s.child.exitCode === null && s.child.signalCode === null) {
      s.child.kill("SIGTERM");
      await Promise.race([s.exited, new Promise((r) => setTimeout(r, 5000))]);
      if (s.child.exitCode === null && s.child.signalCode === null) s.child.kill("SIGKILL");
    }
  }
  for (const d of temps) fs.rmSync(d, { recursive: true, force: true });
});

// Sends one request to both and returns both answers.
async function both(method, url, body, headers = { "x-qt": "1" }) {
  const one = async (base) => {
    const r = await fetch(base + url, { method, headers, body });
    return { status: r.status, type: r.headers.get("content-type"), body: await r.text() };
  };
  return { node: await one(servers.node.base), rust: await one(servers.rust.base) };
}

async function same(method, url, body, headers) {
  const r = await both(method, url, body, headers);
  assert.equal(r.rust.status, r.node.status, `${method} ${url}: status`);
  assert.equal(r.rust.type, r.node.type, `${method} ${url}: content type`);
  if (r.rust.body !== r.node.body) {
    let i = 0;
    while (r.rust.body[i] === r.node.body[i]) i++;
    assert.fail(`${method} ${url}: bodies differ at ${i}\n  rust: ...${r.rust.body.slice(Math.max(0, i - 80), i + 200)}\n  node: ...${r.node.body.slice(Math.max(0, i - 80), i + 200)}`);
  }
  return /json/.test(r.node.type || "") ? JSON.parse(r.node.body) : r.node.body;
}

// ---------- files ----------
const T0 = Date.UTC(2026, 9, 14, 13, 30) / 1000;
const minute = Array.from({ length: 600 }, (_, i) => {
  const c = 60000 + 50 * Math.sin(i / 20) + i;
  return { time: T0 + i * 60, open: c - 3, high: c + 10, low: c - 10, close: c, volume: 1 + (i % 7) };
});
const alpacaCsv =
  "symbol,timestamp,open,high,low,close,volume,trade_count,vwap\n" +
  minute.map((b) => `BTC/USD,${new Date(b.time * 1000).toISOString().replace("T", " ").replace(".000Z", "+00:00")},${b.open},${b.high},${b.low},${b.close},${b.volume},12,${b.close}`).join("\n");
const series = (n, step) => Array.from({ length: n }, (_, i) => {
  const c = 100 + Math.round(10 * Math.sin(i / 3)) / 4 + i / 8;
  return [T0 + i * step, c - 0.25, c + 1.5, c - 1.25, c, 10 + (i % 5)];
});
const hourly = "time;open;high;low;close;volume\r\n" + series(60, 3600).map((r) => [new Date(r[0] * 1000).toISOString(), ...r.slice(1)].join(";")).join("\r\n");
const daily = "﻿Date,Open,High,Low,Close\n" + series(40, 86400).map((r) => [new Date(r[0] * 1000).toISOString().slice(0, 10), ...r.slice(1, 5)].join(",")).join("\n");
const fiveMin = series(100, 300).map((r) => r.join("\t")).join("\n");
const signal = "time,position\n" + [[0, 0], [100, 1], [300, -1], [450, 0]].map(([k, p]) => `${new Date(minute[k].time * 1000).toISOString()},${p}`).join("\n");
const longCsv = "time,open,high,low,close,volume\n" + Array.from({ length: 30000 }, (_, i) => {
  const c = 100 + (i % 50);
  return `${new Date((T0 + i * 60) * 1000).toISOString()},${c},${c + 1},${c - 1},${c},1`;
}).join("\n");

let strategy;

test("the import list starts empty", () => same("GET", "/api/imports"));

test("bars import: names, formats and refusals", async () => {
  await same("POST", `/api/import/bars?name=${encodeURIComponent("btc 1m (alpaca).csv")}`, alpacaCsv);
  await same("POST", "/api/import/bars?name=zeta.csv", hourly);
  await same("POST", "/api/import/bars?name=Alpha", daily);
  await same("POST", "/api/import/bars?name=b%20lower", fiveMin);
  await same("POST", "/api/import/bars", fiveMin);
  await same("POST", "/api/import/bars?name=", fiveMin);
  await same("POST", "/api/import/bars?name=bad", "time,open,high,low,close\n14/10/2026,1,2,0,1\n");
  await same("POST", "/api/import/bars?name=empty", "");
  await same("POST", "/api/import/bars?name=few", "time,close\n1760000000,1\n");
  await same("POST", "/api/import/bars?name=two", "symbol,time,close\n" + Array.from({ length: 12 }, (_, i) => `${i % 2 ? "A" : "B"},${T0 + i * 60},1`).join("\n"));
  await same("POST", "/api/import/bars?name=noheader", "a,b\n1,2");
  await same("POST", "/api/import/bars?name=x", fiveMin, {}); // no x-qt header: refused
  await same("GET", "/api/import/bars?name=x");
});

test("the list, in the original's order", () => same("GET", "/api/imports"));

test("CSV:NAME charts on its own timeframe and longer, never shorter", async () => {
  for (const [sym, tf, limit] of [
    ["CSV:BTC_1M_ALPACA", "1m", 1000], ["CSV:BTC_1M_ALPACA", "5m", 1000], ["CSV:BTC_1M_ALPACA", "1h", 3], ["CSV:BTC_1M_ALPACA", "7m", ""],
    ["CSV:BTC_1M_ALPACA", "1D", 10], ["CSV:BTC_1M_ALPACA", "30s", 10], ["csv:btc_1m_alpaca", "15m", 20], ["CSV:ZETA", "4h", 50],
    ["CSV:ZETA", "30m", 5], ["CSV:ALPHA", "1W", 10], ["CSV:ALPHA", "1M", 10], ["CSV:B_LOWER", "15m", 10], ["CSV:MISSING", "1m", 10],
    ["CSV:BTC_1M_ALPACA", "bad", 10], ["CSV:", "1m", 10],
  ])
    await same("GET", `/api/candles?symbol=${encodeURIComponent(sym)}&tf=${tf}&limit=${limit}`);
  await same("GET", `/api/candles?symbol=${encodeURIComponent("CSV:BTC_1M_ALPACA/CSV:ZETA")}&tf=1h&limit=50`);
});

test("search finds your files", async () => {
  for (const q of ["btc_1m", "CSV", "csv:zeta", "alpha", "lower"]) await same("GET", `/api/search?q=${encodeURIComponent(q)}`);
});

test("a signal imports as an indicator, and a refused one leaves nothing behind", async () => {
  const r = await same("POST", "/api/import/signal?name=test%20v10", signal);
  strategy = r.strategy;
  await same("POST", "/api/import/signal?name=broken", "time,position\n2026-10-14,9\n");
  await same("POST", "/api/import/signal?name=", signal);
  await same("POST", "/api/import/signal?name=hdr", "time,position\n");
  await same("POST", "/api/import/signal?name=words", "time,signal\n2026-10-14 13:30,long\n2026-10-14 13:40,flat\n2026-10-14 13:50,sell\n");
  await same("POST", "/api/import/signal", signal);
});

test("an imported signal backtests the same on both", async () => {
  const body = JSON.stringify({ symbol: "CSV:BTC_1M_ALPACA", tf: "1m", limit: 1000, strategy: { ...strategy, feePct: 0, slippagePct: 0 }, quantChecks: true });
  await same("POST", "/api/backtest", body, { "x-qt": "1", "Content-Type": "application/json" });
  const five = JSON.stringify({ symbol: "CSV:BTC_1M_ALPACA", tf: "5m", limit: 1000, strategy });
  await same("POST", "/api/backtest", five, { "x-qt": "1", "Content-Type": "application/json" });
});

test("a long file charts past the old 20,000 cap", async () => {
  await same("POST", "/api/import/bars?name=long-history.csv", longCsv);
  await same("GET", "/api/candles?symbol=CSV:LONG_HISTORY&tf=1m&limit=55000");
  await same("GET", "/api/imports");
});
