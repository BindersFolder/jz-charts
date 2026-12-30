// Expected values for the feeds port (crates/qt-engine/src/feeds.rs), computed by the ORIGINAL
// reference/lib/feeds.js in Node with a fixed clock and a scripted fake fetch: the exact requests
// (path, query, headers) each function sends and what it returns or throws. Also frontContract,
// inUsSession and Date.parse over many inputs. Runs from a temp copy of reference/ with a temp
// QT_DATA_DIR; no network, no real keys.
// Date.parse of a date-time without a zone reads it in the local zone, so TZ must be set and there
// is one file per zone (tests/feeds_vectors.rs replays each under its zone):
//   for z in UTC America/New_York Asia/Kolkata; do
//     tools/bl env TZ=$z node tests/gen/feeds-vectors.mjs > crates/qt-engine/tests/vectors/feeds.$(echo $z | tr / _).json
//   done

if (!process.env.TZ) {
  console.error("Set TZ (e.g. TZ=UTC): the output depends on the local zone.");
  process.exit(2);
}
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const COPY = fs.mkdtempSync(path.join(os.tmpdir(), "qt-feedvec-ref-"));
fs.cpSync(REF, COPY, { recursive: true, filter: (src) => !/[\\/](node_modules|data)$/.test(src) });
const DATA = fs.mkdtempSync(path.join(os.tmpdir(), "qt-feedvec-data-"));
process.env.QT_DATA_DIR = DATA;
const FEEDS_URL = pathToFileURL(path.join(COPY, "lib/feeds.js")).href;

const FIXED = Date.UTC(2026, 9, 14, 18, 0, 0, 123);
const RealDate = Date;
globalThis.Date = class extends RealDate {
  constructor(...a) {
    super(...(a.length ? a : [FIXED]));
  }
  static now() {
    return FIXED;
  }
};

const HOSTS = {
  "data.alpaca.markets": "alpaca",
  "api.massive.com": "polygon",
  "api-fxpractice.oanda.com": "oanda_practice",
  "api-fxtrade.oanda.com": "oanda_live",
};
let queue = [];
let requests = [];
globalThis.fetch = async (url, opts = {}) => {
  const u = new URL(url);
  requests.push({ host: HOSTS[u.host] ?? u.host, url: u.pathname + u.search, headers: opts.headers || {} });
  const r = queue.shift();
  if (!r || r.fail) throw new TypeError("fetch failed");
  return new Response(r.body.replaceAll("{POLYGON}", "https://api.massive.com"), {
    status: r.status,
    headers: { "content-type": "application/json" },
  });
};

const enc = (v) => JSON.parse(JSON.stringify(v, (k, x) => (typeof x === "number" && !Number.isFinite(x) ? `__${x}` : x)));
const iso = (t) => new RealDate(t * 1000).toISOString();
const ok = (body) => ({ status: 200, body: JSON.stringify(body) });
const status = (s, body) => ({ status: s, body: typeof body === "string" ? body : JSON.stringify(body) });

// ---------- data ----------
const DAY = Date.UTC(2026, 9, 14) / 1000;
const fiveMin = Array.from({ length: 144 }, (_, i) => DAY + 12 * 3600 + i * 300);
const daily = Array.from({ length: 30 }, (_, i) => DAY - i * 86400 + 4 * 3600);
const aRows = (times) => times.map((t, i) => ({ t: iso(t), o: 100 + i, h: 101 + i, l: 99 + i, c: 100.5 + i, v: 1000 + i }));
const pRows = (times) => times.map((t, i) => ({ t: t * 1000, o: 100 + i, h: 101 + i, l: 99 + i, c: 100.5 + i, v: 1000 + i }));
const fRows = (times) => times.map((t, i) => ({ window_start: t * 1e9, open: 20000 + i, high: 20001 + i, low: 19999 + i, close: 20000.5 + i, volume: 50 + (i % 3) }));
const oIso = (t) => iso(t).replace(".000Z", ".000000000Z");
const oCandles = (times) => ({ candles: times.map((t, i) => ({ time: oIso(t), complete: true, volume: 12 + i, mid: { o: String(2000 + i), h: String(2001 + i), l: String(1999 + i), c: String(2000.5 + i) } })) });
const desc = (a) => [...a].reverse();
const half = (a, second) => (second ? a.slice(Math.ceil(a.length / 2)) : a.slice(0, Math.ceil(a.length / 2)));

const ALP = { keyId: "PKTESTKEYID", secretKey: "TESTSECRET" };
const POLY = { apiKey: "POLYTESTKEY" };
const OAN = { token: "OANDATESTTOKEN" };

const S = [];
const add = (name, feeds, calls, responses = [], extra = {}) => S.push({ name, feeds, calls, responses, ...extra });
const c = (fn, ...args) => ({ fn, args });

// Alpaca
add("alpaca 5m two pages", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "5m", 50)], [
  ok({ bars: { AAPL: half(desc(aRows(fiveMin))) }, next_page_token: "p2" }),
  ok({ bars: { AAPL: half(desc(aRows(fiveMin)), true) }, next_page_token: null }),
]);
add("alpaca 1D", { alpaca: ALP }, [c("alpacaCandles", "MSFT", "1D", 20)], [ok({ bars: { MSFT: aRows(daily) } })]);
add("alpaca 1W sip", { alpaca: { ...ALP, feed: "sip" } }, [c("alpacaCandles", "NVDA", "1W", 3)], [ok({ bars: { NVDA: aRows(daily) } })]);
add("alpaca 1h from 30m", { alpaca: ALP }, [c("alpacaCandles", "SPY", "1h", 10)], [ok({ bars: { SPY: desc(aRows(fiveMin)) } })]);
add("alpaca 3m from 1m, fractional limit", { alpaca: ALP }, [c("alpacaCandles", "BRK.B", "3m", 12.5)], [ok({ bars: { "BRK.B": desc(aRows(fiveMin)) } })]);
add("alpaca 4h, 1M, 2D", { alpaca: ALP }, [c("alpacaCandles", "QQQ", "4h", 10), c("alpacaCandles", "QQQ", "1M", 10), c("alpacaCandles", "QQQ", "2D", 10)], [
  ok({ bars: { QQQ: desc(aRows(fiveMin)) } }), ok({ bars: { QQQ: aRows(daily) } }), ok({ bars: { QQQ: aRows(daily) } }),
]);
add("alpaca 1s refused", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "1s", 10)]);
add("alpaca 401 then rest", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "5m", 10), c("alpacaCandles", "AAPL", "5m", 10)], [status(401, { message: "bad key" })]);
add("alpaca 403 long detail", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "5m", 10), c("alpacaCandles", "AAPL", "5m", 10)], [
  status(403, { message: "x".repeat(300) }), status(403, { errorMessage: "nope" }),
]);
add("alpaca 429 then rest", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "15m", 10), c("alpacaCandles", "AAPL", "15m", 10)], [status(429, {})]);
add("alpaca 500 not json", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "15m", 10)], [status(500, "<html>oops</html>")]);
add("alpaca no key", { alpaca: { keyId: "only" } }, [c("alpacaCandles", "AAPL", "15m", 10)]);
add("alpaca bad time", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "5m", 20)], [
  ok({ bars: { AAPL: [{ t: "nope", o: 1, h: 2, l: 0, c: 1, v: 1 }, ...desc(aRows(fiveMin.slice(40, 60)))] } }),
]);
add("alpaca missing time", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "15m", 20)], [ok({ bars: { AAPL: [{ o: 1, h: 2, l: 0, c: 1 }] } })]);
add("alpaca odd rows", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "5m", 20)], [
  ok({
    bars: {
      AAPL: [
        { t: iso(fiveMin[30]), o: null, h: 5, l: 1, c: 2, v: null },
        { t: iso(fiveMin[31]), o: 3, h: 5, l: 1, c: 2, v: 0 },
        { t: iso(fiveMin[31]), o: 9, h: 9, l: 9, c: 9, v: 9 },
        { t: iso(fiveMin[2]), o: 9, h: 9, l: 9, c: 9, v: 9 },
        ...desc(aRows(fiveMin.slice(40, 60))),
        { t: iso(fiveMin[45]), o: 7, h: 7, l: 7, c: 7, v: 7 },
      ],
      OTHER: aRows(fiveMin),
    },
  }),
]);
add("alpaca daily duplicates", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "1D", 10), c("alpacaCandles", "AAPL", "1W", 10)], [
  ok({ bars: { AAPL: [...aRows(daily), { t: iso(daily[3] + 3600), o: 1, h: 1, l: 1, c: 1, v: 1 }] } }),
  ok({ bars: { AAPL: [...aRows(daily), { t: iso(daily[3] + 3600), o: 1, h: 1, l: 1, c: 1, v: 1 }] } }),
]);
add("alpaca page cap", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "5m", 50)], Array.from({ length: 13 }, (_, i) => ok({ bars: { AAPL: [aRows(fiveMin)[30 + i]] }, next_page_token: i % 2 ? 7 : "tok/" + i })));
add("alpaca symbol missing in answer", { alpaca: ALP }, [c("alpacaCandles", "AAPL", "5m", 20)], [ok({ bars: {} })]);

// Polygon stocks
add("polygon 15m next_url", { polygon: POLY }, [c("polygonCandles", "TSLA", "15m", 10)], [
  ok({ results: half(desc(pRows(fiveMin))), next_url: "{POLYGON}/v2/aggs/ticker/TSLA/range/15/minute/x/y?cursor=abc" }),
  ok({ results: half(desc(pRows(fiveMin)), true), status: "OK" }),
]);
add("polygon 1D massive key", { massive: POLY }, [c("polygonCandles", "TSLA", "1D", 30)], [ok({ results: pRows(daily) })]);
add("polygon next_url elsewhere", { polygon: POLY }, [c("polygonCandles", "AMD", "5m", 100)], [
  ok({ results: desc(pRows(fiveMin.slice(0, 60))), next_url: "https://evil.example.com/x?y=1" }),
]);
add("polygon next_url invalid", { polygon: POLY }, [c("polygonCandles", "AMD", "5m", 100)], [ok({ results: [], next_url: "not a url" })]);
add("polygon page cap", { polygon: POLY }, [c("polygonCandles", "AMD", "1W", 100)], Array.from({ length: 7 }, (_, i) => ok({ results: pRows([daily[i]]), next_url: `{POLYGON}/next/${i}` })));
add("polygon ticker escaping", { polygon: POLY }, [c("polygonCandles", "BRK/B ä", "1h", 10)], [ok({ results: desc(pRows(fiveMin)) })]);
add("polygon duplicates", { polygon: POLY }, [c("polygonCandles", "AMD", "5m", 30), c("polygonCandles", "AMD", "1D", 30)], [
  ok({ results: [...desc(pRows(fiveMin)), { t: fiveMin[100] * 1000, o: 1, h: 1, l: 1, c: 1 }, { t: fiveMin[101] * 1000 + 999, o: 2, h: 2, l: 2, c: 2, v: 5 }] }),
  ok({ results: [...pRows(daily), { t: (daily[2] + 7200) * 1000, o: 1, h: 1, l: 1, c: 1, v: 1 }, { t: "x" }] }),
]);
add("polygon no key", { polygon: {} }, [c("polygonCandles", "AMD", "5m", 10)]);
add("polygon 401", { polygon: POLY }, [c("polygonCandles", "AMD", "5m", 10), c("polygonCandles", "AMD", "5m", 10)], [status(401, { error: "Unknown API Key" })]);

// Polygon futures
add("futures 15m", { polygon: POLY }, [c("polygonFuturesCandles", "MNQZ6", "15m", 20)], [ok({ results: desc(fRows(fiveMin)), status: "OK" })]);
add("futures 1h and 4h", { polygon: POLY }, [c("polygonFuturesCandles", "ESZ6", "1h", 20), c("polygonFuturesCandles", "ESZ6", "4h", 5)], [
  ok({ results: desc(fRows(fiveMin)) }), ok({ results: desc(fRows(fiveMin)) }),
]);
add("futures 1D sessions", { polygon: POLY }, [c("polygonFuturesCandles", "NQZ6", "1D", 10)], [
  ok({
    results: [
      ...Array.from({ length: 8 }, (_, i) => ({ session_end_date: iso(DAY - i * 86400).slice(0, 10), open: 1 + i, high: 2 + i, low: 0, close: 1.5 + i, volume: i })),
      { session_end_date: "2026-10-20", open: 1, high: 2, low: 0, close: null },
      { open: 1, high: 2, low: 0, close: 1 },
      { session_end_date: "2026-13-40", close: 1 },
    ],
  }),
]);
add("futures 1W from sessions", { polygon: POLY }, [c("polygonFuturesCandles", "NQZ6", "1W", 3)], [
  ok({ results: Array.from({ length: 30 }, (_, i) => ({ session_end_date: iso(DAY - i * 86400).slice(0, 10), open: 1 + i, high: 2 + i, low: 0, close: 1.5 + i, volume: i })) }),
]);
add("futures 403", { polygon: POLY }, [c("polygonFuturesCandles", "ESZ6", "1h", 20)], [status(403, { status: "NOT_AUTHORIZED" })]);
add("futures 1s refused", { polygon: POLY }, [c("polygonFuturesCandles", "ESZ6", "1s", 20)]);
add("futures null contract", { polygon: POLY }, [c("polygonFuturesCandles", null, "5m", 20)], [ok({ results: [] })]);

// OANDA
add("oanda 5m practice", { oanda: OAN }, [c("oandaCandles", "NAS100_USD", "5m", 30)], [ok(oCandles(fiveMin))]);
add("oanda 1D live", { oanda: { ...OAN, account: "live" } }, [c("oandaCandles", "XAU_USD", "1D", 5)], [ok(oCandles(Array.from({ length: 5 }, (_, i) => DAY + i * 86400)))]);
add("oanda 4h, 2h fractional, 1W", { oanda: OAN }, [c("oandaCandles", "EUR_USD", "4h", 12), c("oandaCandles", "EUR_USD", "2h", 33.5), c("oandaCandles", "EUR_USD", "1W", 10)], [
  ok(oCandles(fiveMin)), ok(oCandles(fiveMin)), ok(oCandles(daily.slice().reverse())),
]);
add("oanda big count", { oanda: OAN }, [c("oandaCandles", "EUR_USD", "1D", 50000)], [ok(oCandles(fiveMin.slice(0, 3)))]);
add("oanda 401 then rest", { oanda: OAN }, [c("oandaCandles", "GBP_USD", "1h", 10), c("oandaCandles", "GBP_USD", "1h", 10)], [status(401, { errorMessage: "Insufficient authorization" })]);
add("oanda odd candles", { oanda: { ...OAN, account: "LIVE" } }, [c("oandaCandles", "GBP_USD", "5m", 10)], [
  ok({ candles: [{ time: "bad", mid: { o: "1", h: "1", l: "1", c: "1" } }, { time: oIso(fiveMin[1]) }, { time: oIso(fiveMin[2]), mid: { o: "x", h: "2", l: "1" }, volume: 0 }, ...oCandles(fiveMin.slice(5, 9)).candles] }),
]);
add("oanda duplicates", { oanda: OAN }, [c("oandaCandles", "EUR_USD", "5m", 200)], [
  ok({ candles: [...oCandles(fiveMin).candles, { time: oIso(fiveMin[7]), mid: { o: "1", h: "1", l: "1", c: "1" } }, { time: oIso(fiveMin[7] + 0.5), mid: { o: "2", h: "2", l: "2", c: "2" } }] }),
]);
add("oanda no token", { oanda: { account: "live" } }, [c("oandaCandles", "GBP_USD", "5m", 10)]);
add("oanda 1s refused", { oanda: OAN }, [c("oandaCandles", "GBP_USD", "1s", 10)]);

// probes, chains, unreachable
add("probes", { alpaca: { ...ALP, feed: "sip/x" }, polygon: POLY, oanda: { ...OAN, account: "live" } },
  [c("probe", "Alpaca (your key)"), c("probe", "Polygon (your key)"), c("probe", "OANDA (your key)")], [ok({}), ok({}), ok({})]);
add("probe refused", { polygon: POLY }, [c("probe", "Polygon (your key)")], [status(401, {})]);
for (const feeds of [{}, { alpaca: ALP }, { alpaca: { ...ALP, feed: "sip" } }, { polygon: POLY }, { massive: POLY }, { alpaca: ALP, polygon: POLY, oanda: OAN }, { oanda: OAN }])
  add(`chains ${JSON.stringify(Object.keys(feeds))}`, feeds, [c("chains", "AAPL", "MNQ", "EURUSD")]);
add("unreachable", { alpaca: ALP, polygon: POLY, oanda: OAN }, [c("alpacaCandles", "AAPL", "5m", 10), c("polygonCandles", "AAPL", "5m", 10), c("oandaCandles", "EUR_USD", "5m", 10), c("probe", "OANDA (your key)")], [{ fail: true }, { fail: true }, { fail: true }, { fail: true }], { down: true });

// ---------- run ----------
const FILE = path.join(DATA, "feeds.json");
let stamp = RealDate.now() / 1000;
let v = 0;
for (const s of S) {
  fs.writeFileSync(FILE, JSON.stringify(s.feeds));
  stamp += 5;
  fs.utimesSync(FILE, stamp, stamp);
  const F = await import(`${FEEDS_URL}?v=${v++}`); // fresh module: its own memo and rest map
  queue = [...s.responses];
  requests = [];
  s.results = [];
  for (const call of s.calls) {
    try {
      let out;
      if (call.fn === "probe") {
        await F.probes()[call.args[0]]();
        out = true;
      } else if (call.fn === "chains") {
        const [t, root, pair] = call.args;
        out = {
          stock: F.stockChain(t, "5m", 10).map((x) => x[0]),
          futures: F.futuresChain(root, "5m", 10).map((x) => x[0]),
          fx: F.fxChain(pair, "5m", 10).map((x) => x[0]),
          configured: F.configured(),
          alpacaName: F.alpacaName(),
        };
      } else out = await F[call.fn](...call.args);
      s.results.push({ ok: enc(out) });
    } catch (e) {
      s.results.push({ err: e.message, upstream: Boolean(e.upstream), detail: e.detail ?? null });
    }
  }
  s.requests = requests;
}

const times = [];
for (let t = Date.UTC(2026, 2, 6) / 1000; t < Date.UTC(2026, 2, 10) / 1000; t += 1800) times.push(t);
for (let t = Date.UTC(2026, 9, 30) / 1000; t < Date.UTC(2026, 10, 3) / 1000; t += 1800) times.push(t);
for (let t = Date.UTC(1999, 3, 2) / 1000; t < Date.UTC(1999, 3, 6) / 1000; t += 3600) times.push(t);
for (let t = Date.UTC(2005, 9, 29) / 1000; t < Date.UTC(2005, 10, 1) / 1000; t += 3600) times.push(t);
times.push(NaN, Infinity, 8.64e12, 8.64e12 + 86400, 0, -1, 34200, 1791984600.5, 1791993600 - 1);

const dates = [];
for (let t = Date.UTC(2024, 0, 1); t < Date.UTC(2029, 0, 1); t += 3 * 86400e3 + 3600e3) dates.push(t);
for (const d of ["2026-12-10T13:29:59.999Z", "2026-12-10T13:30:00Z", "2026-03-12T13:30:00Z", "2026-03-11T13:29:59Z", "2026-12-31T23:59:59Z", "2027-01-01T00:00:00Z"]) dates.push(RealDate.parse(d));

const PARSE = ["2026-10-14T12:00:00Z", "2026-10-14T12:00:00.000000000Z", "2026-10-14T12:00:00.123456Z", "2026-10-14T12:00:00.1Z", "2026-10-14T12:00Z",
  "2026-10-14T12Z", "2026-10-14", "2026-10", "2026", "2026-02-30", "2026-02-29", "2026-02-31T00:00:00Z", "2026-13-01", "2026-00-10", "2026-10-00",
  "2026-10-32", "2026-10-14T24:00:00Z", "2026-10-14T24:00:01Z", "2026-10-14T23:59:59.999Z", "2026-10-14T12:60:00Z", "2026-10-14T12:00:60Z",
  "2026-10-14 12:00:00Z", "2026-10-14t12:00:00z", "2026-10-14T12:00:00+05:30", "2026-10-14T12:00:00-0800", "2026-10-14T12:00:00+23:59",
  "2026-10-14T12:00:00", "2026-10-14 12:00", "+002026-10-14T12:00:00Z", "-000001-01-01T00:00:00Z", "+275760-09-13T00:00:00Z",
  "+275760-09-13T00:00:00.001Z", "2026-10-14T12:00:00.Z", "undefined", "", "null", "2026-10-14T00:00:00ZT00:00:00Z", "0000-01-01", "0099-06-15T00:00:00Z",
  "2026-10-14T12:00:00.000+00:00", "1970-01-01T00:00:00Z", "1969-12-31T23:59:59.999Z",
  // local wall times (no zone): ordinary, skipped and repeated in New York, odd forms V8's legacy parser takes
  "2026-03-08T02:30:00", "2026-11-01T01:30:00", "2026-11-01T01:30:00.250", "2026-07-04T09:30:00", "2026-1-4", "2026-1-4 9:30",
  "2026/01/04", "2026/1/4 09:30", "1/4/2026", "1/4/2026 9:30 PM", "Jan 4 2026", "2026-01-04 9:30", "2026-01-04T9:30", "1880-06-01T00:00:00",
  "1942-06-01T00:00:00", "1945-08-14T19:00:00", "2100-07-01T12:00:00", "+010000-07-01T00:00:00", "-010000-07-01T00:00:00"];

const P = await import(`${FEEDS_URL}?v=pure`);
const out = {
  tz: process.env.TZ,
  fixed: FIXED,
  scenarios: S,
  frontContract: ["NQ", "ES"].flatMap((root) => dates.map((t) => [root, t, enc(P.frontContract(root, t))])),
  inUsSession: times.map((t) => {
    try {
      return [enc(t), P.inUsSession(t)];
    } catch (e) {
      return [enc(t), { err: e.message }];
    }
  }),
  dateParse: PARSE.map((s) => [s, enc(RealDate.parse(s))]),
};
fs.rmSync(COPY, { recursive: true, force: true });
fs.rmSync(DATA, { recursive: true, force: true });
process.stdout.write(JSON.stringify(out));
