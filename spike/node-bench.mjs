// Same steps as crates/qt-spike (b–e + all indicators) in plain Node, same JSON shape and timings.
//   node spike/node-bench.mjs <reference dir> <out dir>
// Prints a summary JSON on stdout and writes <out dir>/node-detail.json for spike/compare.mjs.
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { performance } from "node:perf_hooks";

const [refArg, outArg] = process.argv.slice(2);
if (!refArg || !outArg) {
  console.error("usage: node spike/node-bench.mjs <reference dir> <out dir>");
  process.exit(2);
}
const reference = path.resolve(refArg);
fs.mkdirSync(outArg, { recursive: true });

const STRATEGY = `{
  "indicators": { "fast": { "id": "ema", "params": { "length": 9 } }, "slow": { "id": "ema", "params": { "length": 21 } } },
  "entryLong": [{ "left": "fast", "op": "crossesAbove", "right": "slow" }],
  "exitLong": [{ "left": "fast", "op": "crossesBelow", "right": "slow" }],
  "feePct": 0.1, "slippagePct": 0.05
}`;
// Same helpers as HELPERS in crates/qt-spike/src/main.rs.
const H = {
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
};
const r3 = (x) => Math.round(x * 1000) / 1000;
const globalsBefore = H.probe();

// b. import the libs
const lib = (f) => pathToFileURL(path.join(reference, "public/lib", f)).href;
let t = performance.now();
const ind = await import(lib("indicators.js"));
const bt = await import(lib("backtest.js"));
const qn = await import(lib("quant.js"));
await import(lib("series.js"));
const loadMs = r3(performance.now() - t);

// c. candles
const text = fs.readFileSync(path.join(reference, "test/fixtures/btc-1d.json"), "utf8");
t = performance.now();
const bars = JSON.parse(text);
const parseMs = r3(performance.now() - t);

// d. backtest + quantChecks (first kept, min of N)
const btTimes = [];
let btRes;
for (let i = 0; i < 5; i++) {
  const s = JSON.parse(STRATEGY);
  t = performance.now();
  const r = bt.backtest(bars, s, {});
  btTimes.push(r3(performance.now() - t));
  btRes ??= r;
}
const qcTimes = [];
let qcRes;
for (let i = 0; i < 3; i++) {
  const s = JSON.parse(STRATEGY);
  t = performance.now();
  const r = qn.quantChecks(bars, s, {});
  qcTimes.push(r3(performance.now() - t));
  qcRes ??= r;
}

// all built-in indicators, default params
const ids = ind.INDICATORS.map((d) => d.id);
const indDetail = {}, indErrors = {}, perMin = ids.map(() => Infinity), allTotals = [];
for (let run = 0; run < 3; run++) {
  let total = 0; // sum of compute calls only (stringify on run 0 stays outside)
  ids.forEach((id, k) => {
    const t0 = performance.now();
    let res, err;
    try { res = ind.compute(id, bars, {}); } catch (e) { err = e.message; }
    const dt = r3(performance.now() - t0);
    total += dt;
    perMin[k] = Math.min(perMin[k], dt);
    if (run === 0) {
      if (err !== undefined) { indErrors[id] = err; indDetail[id] = { error: err }; }
      else indDetail[id] = JSON.parse(H.stringify(res));
    }
  });
  allTotals.push(r3(total));
}
const slowest = Object.fromEntries(
  perMin.map((x, k) => [ids[k], x]).sort((a, b) => b[1] - a[1]).slice(0, 5),
);

// e. custom indicators, like server.js loadCustom
const customDir = path.join(reference, "custom");
const custom = {}, customDetail = {};
for (const file of fs.readdirSync(customDir).filter((f) => f.endsWith(".js")).sort()) {
  const id = `custom:${file.replace(/\.js$/, "")}`;
  t = performance.now();
  const mod = await import(`${pathToFileURL(path.join(customDir, file)).href}?v=1`);
  ind.registerIndicator({ ...mod.default, id });
  const loadMsC = r3(performance.now() - t);
  t = performance.now();
  const res = ind.compute(id, bars, {});
  const computeMs = r3(performance.now() - t);
  custom[id] = { last3: JSON.parse(H.stringify(H.last3(res))), loadMs: loadMsC, computeMs };
  customDetail[id] = JSON.parse(H.stringify(res));
}

const min = (a) => Math.min(...a);
fs.writeFileSync(
  path.join(outArg, "node-detail.json"),
  // re-stringify through the same replacer (detail values are already NaN-safe)
  H.stringify({
    backtest: { stats: btRes.stats, trades: btRes.trades },
    quant: qcRes,
    custom: customDetail,
    indicators: indDetail,
    math: H.mathProbe(bars),
  }),
);
console.log(
  H.stringify({
    engine: `node ${process.version}`,
    globalsBeforeShims: globalsBefore,
    bars: bars.length,
    stats: btRes.stats,
    tradeCount: btRes.trades.length,
    quantPassed: qcRes.passed,
    quantTotal: qcRes.gates.length, // quantChecks returns no `total`
    gates: qcRes.gates.map(({ label, value, pass }) => ({ label, value, pass })),
    custom,
    indicatorCount: ids.length,
    indicatorErrors: indErrors,
    slowestIndicatorsMs: slowest,
    timingsMs: {
      moduleLoad: loadMs,
      parseCandles: parseMs,
      backtestFirst: btTimes[0], backtestMin: min(btTimes), backtestRuns: btTimes,
      quantChecksFirst: qcTimes[0], quantChecksMin: min(qcTimes), quantChecksRuns: qcTimes,
      allIndicatorsFirst: allTotals[0], allIndicatorsMin: min(allTotals), allIndicatorsRuns: allTotals,
    },
  }),
);
