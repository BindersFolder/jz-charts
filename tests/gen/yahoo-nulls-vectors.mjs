// Yahoo bars with null highs and lows (Yahoo sends null for a minute with no trades), computed by
// the ORIGINAL: providers.js parseYahoo, then what yahooCandles does next (the bars as they are
// when the timeframe is Yahoo's own, else series.js resample). JSON.stringify keeps null as null.
// tests/providers_fallbacks.rs (yahoo_null_highs_and_lows_match_node) checks the Rust port.
//   tools/bl env QT_OFFLINE=1 node tests/gen/yahoo-nulls-vectors.mjs > crates/qt-engine/tests/vectors/yahoo-nulls.json

import path from "node:path";
import { pathToFileURL } from "node:url";

process.env.QT_OFFLINE = "1";
const REF = process.env.QT_REFERENCE || path.resolve("reference");
const P = await import(pathToFileURL(path.join(REF, "lib/providers.js")).href);
const S = await import(pathToFileURL(path.join(REF, "public/lib/series.js")).href);

const T0 = Date.UTC(2026, 9, 14, 13, 30) / 1000; // 09:30 New York
const chart = (base, step, n, cols) => ({
  chart: { result: [{
    meta: { gmtoffset: -14400, currentTradingPeriod: { regular: { start: T0 } } },
    timestamp: Array.from({ length: n }, (_, i) => T0 + i * step),
    indicators: { quote: [cols(n)] },
  }] },
});
const fill = (n, f) => Array.from({ length: n }, (_, i) => f(i));
const patterns = {
  // a null high or low inside a bucket, at its start, alone in a bucket, and everywhere
  scattered: (n) => ({ open: fill(n, (i) => 100 + i), close: fill(n, (i) => 100.5 + i), high: fill(n, (i) => (i % 5 === 2 ? null : 102 + i)), low: fill(n, (i) => (i % 7 === 3 ? null : 99 + i)), volume: fill(n, (i) => (i % 4 === 0 ? null : 10 + i)) }),
  firstOfBucket: (n) => ({ open: fill(n, (i) => 100 + i), close: fill(n, (i) => 100.5 + i), high: fill(n, (i) => (i % 4 === 0 ? null : 102 + i)), low: fill(n, (i) => (i % 4 === 0 ? null : 99 + i)), volume: fill(n, () => 5) }),
  allNull: (n) => ({ open: fill(n, (i) => 100 + i), close: fill(n, (i) => 100.5 + i), high: fill(n, () => null), low: fill(n, () => null), volume: fill(n, () => null) }),
  negativeLow: (n) => ({ open: fill(n, (i) => -5 + i), close: fill(n, (i) => -4.5 + i), high: fill(n, (i) => (i % 3 === 1 ? null : -3 + i)), low: fill(n, (i) => (i % 3 === 2 ? null : -6 + i)), volume: fill(n, () => 1) }),
  nullOpenOrClose: (n) => ({ open: fill(n, (i) => (i % 6 === 1 ? null : 100 + i)), close: fill(n, (i) => (i % 6 === 4 ? null : 100.5 + i)), high: fill(n, (i) => (i % 5 === 0 ? null : 102 + i)), low: fill(n, (i) => 99 + i), volume: fill(n, () => 3) }),
};
const runs = [["1m", 60, 120, ["1m", "5m", "7m", "1h"]], ["5m", 300, 96, ["5m", "15m", "4h"]], ["1h", 3600, 60, ["1h", "2h", "4h", "1D"]], ["1D", 86400, 40, ["1D", "1W", "1M", "3D"]]];
const out = [];
for (const [name, f] of Object.entries(patterns))
  for (const [base, step, n, tfs] of runs) {
    const payload = chart(base, step, n, f);
    const bars = P.parseYahoo(payload, base);
    const results = {};
    for (const tf of tfs) results[tf] = JSON.stringify(base === tf ? bars : S.resample(bars, tf));
    out.push({ name, base, payload, results });
  }
process.stdout.write(JSON.stringify(out));
