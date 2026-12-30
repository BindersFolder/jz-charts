// Compare the running app's /api/backtest with the original's JavaScript run in Node on the same bars.
const ref = process.argv[2];
const base = "http://127.0.0.1:3877";
const { backtest } = await import(`${ref}/public/lib/backtest.js`);
const { quantChecks } = await import(`${ref}/public/lib/quant.js`);
const { registerIndicator } = await import(`${ref}/public/lib/indicators.js`);
for (const f of ["trend-signals", "ema-ribbon-squeeze"]) {
  const m = await import(`${ref}/custom/${f}.js`);
  registerIndicator({ ...m.default, id: `custom:${f}` });
}
const get = async (u) => (await fetch(base + u)).json();
const post = async (u, b) => { const r = await fetch(base + u, { method: "POST", headers: { "content-type": "application/json", "x-qt": "1" }, body: JSON.stringify(b) }); return [r.status, await r.text()]; };
const strategies = {
  "ema cross": { indicators: { fast: { id: "ema", params: { length: 9 } }, slow: { id: "ema", params: { length: 21 } } }, entryLong: [{ left: "fast", op: "crossesAbove", right: "slow" }], exitLong: [{ left: "fast", op: "crossesBelow", right: "slow" }], feePct: 0.1, slippagePct: 0.05 },
  "rsi + bollinger + macd": { indicators: { r: { id: "rsi", params: { length: 14 } }, b: { id: "bb", output: "lower" }, m: { id: "macd", output: "hist" } }, entryLong: [{ left: "r", op: "<", right: 45 }, { left: "m", op: ">", right: 0 }], exitLong: [{ left: "r", op: ">", right: 65 }], feePct: 0.05 },
  "custom indicator": { indicators: { f: { id: "custom:trend-signals", output: "fast" }, s: { id: "custom:trend-signals", output: "slow" }, st: { id: "supertrend" } }, entryLong: [{ left: "f", op: "crossesAbove", right: "s" }], exitLong: [{ left: "close", op: "<", right: "st" }], feePct: 0.1 },
};
let bad = 0;
for (const symbol of ["SPY", "BTCUSDT"]) for (const [name, strategy] of Object.entries(strategies)) {
  let line = "";
  for (let attempt = 0; attempt < 4; attempt++) {
    const a = await get(`/api/candles?symbol=${symbol}&tf=1D&limit=1000`);
    const [status, text] = await post("/api/backtest", { symbol, tf: "1D", limit: 1000, strategy, quantChecks: true, equity: true });
    const b = await get(`/api/candles?symbol=${symbol}&tf=1D&limit=1000`);
    if (JSON.stringify(a.candles) !== JSON.stringify(b.candles)) continue; // the live bar moved; try again
    if (status !== 200) { line = `HTTP ${status} ${text.slice(0, 200)}`; bad++; break; }
    const app = JSON.parse(text);
    const r = backtest(a.candles, strategy, { subBars: null });
    const q = quantChecks(a.candles, strategy, { subBars: null });
    const want = JSON.parse(JSON.stringify({ stats: r.stats, trades: r.trades, equity: r.equity, quantChecks: { passed: q.passed, total: q.gates.length, gates: q.gates.map(({ label, value, pass }) => ({ label, value, pass })), walkForward: q.walkForward, monteCarlo: q.monteCarlo } }));
    const parts = Object.keys(want).map((k) => `${k} ${JSON.stringify(app[k]) === JSON.stringify(want[k]) ? "same" : "DIFFERENT"}`);
    if (parts.some((p) => p.endsWith("DIFFERENT"))) bad++;
    line = `${app.bars} bars, ${app.trades.length} trades: ${parts.join(", ")}`;
    break;
  }
  console.log(`${symbol} / ${name}: ${line || "bars kept moving, not compared"}`);
  if (!line) bad++;
}
console.log(bad ? `FAILED: ${bad}` : "ALL SAME");
process.exit(bad ? 1 : 0);
