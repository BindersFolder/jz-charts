// Node's side of the maths speed table (the Rust and QuickJS sides: crates/qt-engine/tests/maths_bench.rs).
//   node tests/gen/maths-bench.mjs
// Times backtest() and quantChecks() plus JSON.stringify of the result, bars already parsed: the
// median of several runs after a warm-up, in milliseconds. Same strategies and bar sets as the Rust file.
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const lib = (f) => import(pathToFileURL(path.join(REF, "public/lib", f)).href);
const bt = await lib("backtest.js");
const qn = await lib("quant.js");
const DIR = path.resolve("crates/qt-engine/tests/vectors/maths");
const barsOf = (name) =>
  JSON.parse(fs.readFileSync(name === "btc-1d" ? path.join(REF, "test/fixtures/btc-1d.json") : path.join(DIR, "bars", name + ".json"), "utf8"));

const strategies = [
  ["EMA cross 9/21", { indicators: { fast: { id: "ema", params: { length: 9 } }, slow: { id: "ema", params: { length: 21 } } },
    entryLong: [{ left: "fast", op: "crossesAbove", right: "slow" }], exitLong: [{ left: "fast", op: "crossesBelow", right: "slow" }] }],
  ["RSI 30/55, stop 8%, ohlc", { indicators: { rsi: { id: "rsi", params: { length: 14 } } },
    entryLong: [{ left: "rsi", op: "crossesAbove", right: 30 }], exitLong: [{ left: "rsi", op: "crossesAbove", right: 55 }],
    stopLossPct: 8, intrabar: "ohlc" }],
  ["MACD + 200 EMA, long and short", { indicators: { macd: { id: "macd", params: {} }, trend: { id: "ema", params: { length: 200 } } },
    entryLong: [{ left: "macd.macd", op: "crossesAbove", right: "macd.signal" }, { left: "close", op: ">", right: "trend" }],
    exitLong: [{ left: "macd.macd", op: "crossesBelow", right: "macd.signal" }],
    entryShort: [{ left: "macd.macd", op: "crossesBelow", right: "macd.signal" }, { left: "close", op: "<", right: "trend" }],
    exitShort: [{ left: "macd.macd", op: "crossesAbove", right: "macd.signal" }], trailingStopPct: 10 }],
];

const median = (runs, f) => {
  f();
  const t = [];
  for (let i = 0; i < runs; i++) {
    const s = process.hrtime.bigint();
    f();
    t.push(Number(process.hrtime.bigint() - s) / 1e6);
  }
  return t.sort((a, b) => a - b)[t.length >> 1];
};

console.log("| what | bars | strategy | Node ms |");
console.log("|---|---|---|---:|");
for (const set of ["btc-1d", "hourly-2000"]) {
  const bars = barsOf(set);
  for (const [name, s] of strategies) {
    const b = median(15, () => JSON.stringify(bt.backtest(bars, s)));
    console.log(`| backtest | ${set} (${bars.length}) | ${name} | ${b.toFixed(3)} |`);
    const q = median(5, () => JSON.stringify(qn.quantChecks(bars, s)));
    console.log(`| quant checks | ${set} (${bars.length}) | ${name} | ${q.toFixed(2)} |`);
  }
}
