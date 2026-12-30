// The bar sets the maths tests run on (besides the reference's own btc-1d fixture). Made once from
// a fixed pseudo-random stream and committed; the cargo tests and tests/gen/maths-vectors.mjs both
// read the files, so Rust, QuickJS and Node all see the very same bars.
//   node tests/gen/maths-bars.mjs        (writes crates/qt-engine/tests/vectors/maths/bars/*.json)
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const series = await import(pathToFileURL(path.join(REF, "public/lib/series.js")).href);
const OUT = path.resolve("crates/qt-engine/tests/vectors/maths/bars");
fs.mkdirSync(OUT, { recursive: true });

const rng = (seed) => {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
};
const r2 = (x, d = 2) => Number(x.toFixed(d));

// A random walk with trends, quiet and wild stretches. `step` seconds apart from `t0`.
function walk({ n, seed, t0 = 1577836800, step = 86400, start = 100, vol = 0.02, digits = 2, drift = 0.0003, skip = () => false }) {
  const rand = rng(seed);
  const out = [];
  let price = start, t = t0, regime = 1;
  for (let i = 0; out.length < n; i++, t += step) {
    if (skip(t, i)) continue;
    if (rand() < 0.02) regime = 0.3 + rand() * 2.5;
    const open = r2(price * (1 + (rand() - 0.5) * vol * 0.2 * regime), digits);
    price = Math.max(open * (1 + drift + (rand() - 0.5) * vol * regime), 10 ** -digits * 5);
    const close = r2(price, digits);
    const high = r2(Math.max(open, close) * (1 + rand() * vol * 0.5 * regime), digits);
    const low = r2(Math.min(open, close) * (1 - rand() * vol * 0.5 * regime), digits);
    out.push({ time: t, open, high, low, close, volume: r2(1000 + rand() * 9000 * regime, 3) });
  }
  return out;
}
const weekend = (t) => { const d = new Date(t * 1000).getUTCDay(); return d === 0 || d === 6; };
// US-style session: 13:30 to 20:00 UTC on weekdays.
const offSession = (t) => { const m = (t % 86400) / 60; return weekend(t) || m < 810 || m >= 1200; };

const sets = {
  // long daily series, crypto style (every day)
  "walk-1500": walk({ n: 1500, seed: 11 }),
  // weekdays only (weekend gaps), a falling market
  "stocks-800": walk({ n: 800, seed: 12, drift: -0.0006, skip: weekend, start: 250 }),
  // 5-minute bars in sessions, across days, weeks and a month end
  "intraday-5m-1200": walk({ n: 1200, seed: 13, t0: 1709251200 - 20 * 86400, step: 300, vol: 0.004, drift: 0.00002, skip: offSession }),
  // hourly bars around the clock and the 4-hour bars made from them (bar magnifier pairs)
  "hourly-2000": walk({ n: 2000, seed: 14, t0: 1704067200, step: 3600, vol: 0.008, drift: 0.00005, start: 2000 }),
  // weekly and monthly-ish bars
  "weekly-300": walk({ n: 300, seed: 15, t0: 1262563200, step: 7 * 86400, vol: 0.06 }),
  // short series: shorter than most lengths
  "short-30": walk({ n: 30, seed: 16 }),
  "short-5": walk({ n: 5, seed: 17 }),
  "one-bar": walk({ n: 1, seed: 18 }),
  "empty": [],
  // tiny and huge prices
  "tiny-prices-300": walk({ n: 300, seed: 19, start: 0.00002, digits: 9, vol: 0.05 }),
  "huge-prices-300": walk({ n: 300, seed: 20, start: 43000000, digits: 0, vol: 0.03 }),
};
sets["hourly-4h-500"] = series.resample(sets["hourly-2000"], "4h");
sets["hourly-1d"] = series.resample(sets["hourly-2000"], "1D");

// flat prices: nothing ever moves; and a series that is flat for long stretches (ties, zero ranges)
sets["flat-200"] = Array.from({ length: 200 }, (_, i) => ({ time: 1577836800 + i * 86400, open: 50, high: 50, low: 50, close: 50, volume: 1000 }));
{
  const base = walk({ n: 400, seed: 21 });
  sets["plateaus-400"] = base.map((b, i) => {
    const k = Math.floor(i / 7) * 7; // hold each 7-bar block at its first close on odd blocks
    if (Math.floor(i / 7) % 2 === 1) { const c = base[k].close; return { time: b.time, open: c, high: c, low: c, close: c, volume: b.volume }; }
    return b;
  });
}
// volume: all zero; and missing (null) here and there
sets["zero-volume-300"] = walk({ n: 300, seed: 22 }).map((b) => ({ ...b, volume: 0 }));
sets["null-volume-300"] = walk({ n: 300, seed: 23 }).map((b, i) => ({ ...b, volume: i % 5 === 0 || (i > 100 && i < 140) ? null : b.volume }));
// gaps: irregular times (missing days, a long hole), price jumps across them
{
  const rand = rng(24);
  let t = 1577836800;
  sets["gaps-400"] = walk({ n: 400, seed: 25 }).map((b, i) => {
    t += 86400 * (rand() < 0.15 ? 2 + Math.floor(rand() * 9) : 1);
    const jump = i % 57 === 56 ? 1.3 : 1;
    return { time: t, open: r2(b.open * jump), high: r2(b.high * jump), low: r2(b.low * jump), close: r2(b.close * jump), volume: b.volume };
  });
}
// missing prices (Yahoo sends null highs and lows for a minute with no trades): the Rust maths
// hands these to QuickJS, and the tests check the answers still match.
sets["null-prices-200"] = walk({ n: 200, seed: 26 }).map((b, i) => (i % 23 === 7 ? { ...b, high: null, low: null } : i === 150 ? { ...b, close: null } : b));

for (const [name, bars] of Object.entries(sets)) fs.writeFileSync(path.join(OUT, name + ".json"), JSON.stringify(bars));
console.log(Object.entries(sets).map(([k, v]) => `${k}: ${v.length}`).join("\n"));
