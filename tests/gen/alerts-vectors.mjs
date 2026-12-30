// Expected values for the Rust alerts tests, produced by the ORIGINAL reference/lib/alerts.js:
//   tools/bl node tests/gen/alerts-vectors.mjs > crates/qt-engine/tests/vectors/alerts/node.json
// (run on the build box; the output comes back over stdout).
//
// It seeds a data folder, adds alerts (one per webhook kind, plus failure cases), patches and
// removes some, records validation errors, runs two checks, and records: every webhook request
// (as a local fake server received it), the log, the list, and the files written.
//
// Webhook URLs use hosts under `.invalid`, which can never resolve on the internet. A thin
// wrapper around fetch sends them to the local fake instead (and refuses anything else), so
// nothing ever leaves this machine. crates/qt-engine/tests/alerts.rs does the same with the Rust
// engine (its HTTP client resolves those hosts to the same kind of fake) and compares.

import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const data = fs.mkdtempSync(path.join(os.tmpdir(), "qt-alert-vectors-"));
process.env.QT_DATA_DIR = data;
process.env.QT_OFFLINE = "1";

export const SEED_ALERTS = [
  // An alert saved by an older version: one condition, no `match`/`conditions`.
  { id: "legacy-1", symbol: "BINANCE:BTCUSDT", tf: "1D", left: "close", op: ">", right: 1, indicators: {}, trigger: "oncePerBar",
    webhook: "", message: "", active: true, createdAt: "2024-01-01T00:00:00.000Z", lastBar: null, fired: 0 },
  // An operand that doesn't exist: the check stores `error`.
  { id: "ghost-1", symbol: "BINANCE:BTCUSDT", tf: "1D", left: "ghost", op: ">", right: 1, indicators: {}, trigger: "once",
    webhook: "", message: "", active: true, createdAt: "2024-01-01T00:00:00.000Z", lastBar: null, fired: 0 },
  // Inactive: never checked.
  { id: "off-1", symbol: "BINANCE:ETHUSDT", tf: "1D", left: "close", op: ">", right: 1, active: false, fired: 3,
    lastFiredAt: "2024-01-02T00:00:00.000Z" },
];
export const SEED_STATE = { watchlists: { Crypto: ["BINANCE:BTCUSDT", "BINANCE:ETHUSDT", "BINANCE:BTCUSDT"] } };
fs.writeFileSync(path.join(data, "alerts.json"), JSON.stringify(SEED_ALERTS, null, 2));
fs.writeFileSync(path.join(data, "state.json"), JSON.stringify(SEED_STATE, null, 2));

// The fake receiver: 500 for /fail paths, 200 otherwise.
const requests = [];
const server = http.createServer((req, res) => {
  const chunks = [];
  req.on("data", (c) => chunks.push(c));
  req.on("end", () => {
    const [, host, ...rest] = req.url.split("/");
    requests.push({ method: req.method, url: `http://${host}/${rest.join("/")}`, contentType: req.headers["content-type"], body: Buffer.concat(chunks).toString("utf8") });
    res.writeHead(req.url.includes("/fail") ? 500 : 200).end("ok");
  });
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const port = server.address().port;
const closed = await new Promise((r) => {
  const s = http.createServer().listen(0, "127.0.0.1", () => {
    const p = s.address().port;
    s.close(() => r(p));
  });
});

const realFetch = globalThis.fetch;
globalThis.fetch = (url, init) => {
  const u = new URL(url);
  if (!u.hostname.endsWith(".invalid")) throw new Error(`refusing to post to ${u.hostname}`);
  const to = u.hostname === "refused.invalid" ? `http://127.0.0.1:${closed}` : `http://127.0.0.1:${port}/${u.host}`;
  return realFetch(`${to}${u.pathname}${u.search}`, init);
};

const alerts = await import(path.join(REF, "lib/alerts.js"));

export const ADDS = [
  ["discord", { symbol: "BINANCE:BTCUSDT", tf: "1D", left: "close", op: ">", right: 1, webhook: "http://discord.invalid/api/webhooks/1/x" }],
  ["slack", { symbol: "BINANCE:BTCUSDT", tf: "1D", left: "close", op: ">", right: 1, trigger: "oncePerBar", message: "BTC above 1",
    webhook: "http://hooks.slack.com.invalid/services/T/B/X" }],
  ["telegram", { symbol: "BINANCE:BTCUSDT", tf: "1D", trigger: "oncePerBarClose", match: "any",
    conditions: [{ left: "close", op: ">", right: 1 }, { left: "close", op: "<", right: 1 }], webhook: "http://api.telegram.org.invalid/bot1/sendMessage" }],
  ["generic", { watchlist: "Crypto", tf: "1D", left: "close", op: ">", right: 0, webhook: "http://example.invalid/hook" }],
  ["fail500", { symbol: "BINANCE:BTCUSDT", tf: "1D", left: "close", op: ">=", right: "1", trigger: "oncePerBar", webhook: "http://fail.invalid/x" }],
  ["refused", { symbol: "BINANCE:BTCUSDT", tf: "1D", left: "close", op: ">", right: 1, webhook: "http://refused.invalid/x" }],
  ["badurl", { symbol: "BINANCE:BTCUSDT", tf: "1D", left: "close", op: ">", right: 1, webhook: "http://[" }],
  ["patched", { symbol: "BINANCE:ETHUSDT", tf: "1D", left: "close", op: ">", right: 1, trigger: "oncePerBar" }],
  ["never", { symbol: "BINANCE:BTCUSDT", tf: "1D", left: "close", op: "<", right: 1 }],
  ["removed", { symbol: "BINANCE:BTCUSDT", tf: "1D", left: "close", op: ">", right: 1 }],
  ["rsi", { symbol: "BINANCE:BTCUSDT", tf: "1D", left: "rsi", op: ">", right: 0, indicators: { rsi: { id: "rsi", params: { length: 14 } } } }],
  ["line", { symbol: "BINANCE:BTCUSDT", tf: "1D", conditions: [{ left: "close", op: ">", right: { line: { t1: 0, p1: 1, t2: 1, p2: 1, extend: "right" } } }] }],
  ["defaults", { symbol: "BTCUSDT", conditions: [{ left: "open", op: "crosses", right: "close" }], webhook: "" }],
];

export const BAD_ADDS = [
  "x",
  null,
  {},
  { tf: "1D", left: "close", op: ">", right: 0 },
  { watchlist: "", symbol: "" },
  { watchlist: 5 },
  { symbol: "BTCUSDT", right: 1, op: "bogus" },
  { symbol: "BTCUSDT", op: ">" },
  { symbol: "BTCUSDT", op: ">", right: "" },
  { symbol: "BTCUSDT", op: ">", right: 1, left: "nope" },
  { symbol: "BTCUSDT", op: ">", right: 1, match: "most" },
  { symbol: "BTCUSDT", op: ">", right: 1, webhook: "ftp://x" },
  { symbol: "BTCUSDT", op: ">", right: 1, webhook: "http://a b" },
  { symbol: "BTCUSDT", conditions: Array.from({ length: 6 }, () => ({ left: "close", op: ">", right: 1 })) },
  { symbol: "BTCUSDT", conditions: [{ left: "close", op: ">", right: 1 }, { left: "close", op: "?", right: 1 }] },
  { symbol: "BTCUSDT", left: "x.y", op: ">", right: 1, indicators: { x: { id: "rsi" } } },
  { symbol: "BTCUSDT", conditions: [5] },
];

const attempt = (f) => {
  try {
    return { ok: f() };
  } catch (e) {
    return { status: e.status ?? null, message: e.message };
  }
};

const ids = {};
for (const [name, input] of ADDS) ids[name] = alerts.add(input).id;
const badAdds = BAD_ADDS.map((b) => attempt(() => alerts.add(b)));

export const PATCHES = [
  ["patched", { watchlist: "Crypto", message: "wl" }],
  ["legacy-1", { message: "legacy patched", extra: [1, 2] }],
];
export const BAD_PATCHES = [
  ["doesnotexist", {}],
  ["legacy-1", { op: "nope" }],
  ["legacy-1", { watchlist: null }],
  ["legacy-1", { conditions: [{ left: "close", op: ">", right: null }] }],
];
const idOf = (n) => ids[n] ?? n;
const patched = PATCHES.map(([n, p]) => attempt(() => structuredClone(alerts.update(idOf(n), p))));
const badPatches = BAD_PATCHES.map(([n, p]) => attempt(() => alerts.update(idOf(n), p)));
alerts.remove(ids.removed);
alerts.remove("not-an-id");

const events = [];
alerts.onFire((e) => events.push(e));
await alerts.evaluate();
const afterFirst = { list: structuredClone(alerts.list()), log: structuredClone(alerts.history()) };
await alerts.evaluate();

const read = (n) => fs.readFileSync(path.join(data, `${n}.json`), "utf8");
const out = {
  seed: { alerts: SEED_ALERTS, state: SEED_STATE },
  adds: ADDS,
  badAdds: BAD_ADDS.map((input, i) => ({ input, ...badAdds[i] })),
  patches: PATCHES.map(([target, patch], i) => ({ target, patch, ...patched[i] })),
  badPatches: BAD_PATCHES.map(([target, patch], i) => ({ target, patch, ...badPatches[i] })),
  removed: "removed",
  requests,
  events,
  afterFirst,
  list: alerts.list(),
  log: alerts.history(),
  files: { alerts: read("alerts"), "alert-log": read("alert-log") },
};
process.stdout.write(JSON.stringify(out, null, 2) + "\n");
server.close();
fs.rmSync(data, { recursive: true, force: true });
process.exit(0);
