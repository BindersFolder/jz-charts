// Expected values for the Rust unit tests, computed by the ORIGINAL code in Node.
//   tools/bl node tests/gen/vectors.mjs > crates/qt-engine/tests/vectors/vectors.json
// (run on the build box; the output comes back over stdout).

import fs from "node:fs";
import path from "node:path";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const series = await import(path.join(REF, "public/lib/series.js"));
const ind = await import(path.join(REF, "public/lib/indicators.js"));
const btc = JSON.parse(fs.readFileSync(path.join(REF, "test/fixtures/btc-1d.json"), "utf8"));

const attempt = (f) => {
  try {
    return { ok: f() };
  } catch (e) {
    return { err: e.message };
  }
};

const TFS = ["1s", "30s", "1m", "7m", "15m", "1h", "4h", "1D", "D", "3D", "7D", "1W", "2W", "1M", "3M", "12M",
  " 5m ", "0m", "1d", "banana", "", "m", "05m", "99999999999999999999m", "1.5m", "-1m", "1H"];

// Times around month, year and week edges, before 1970 and fractional.
const day = 86400;
const TIMES = [0, 1, -1, 59, 3599, 86399, 86400, -86400, -86401, 1705449600, 1709251199, 1709251200,
  1704067199, 1704067200, 1735689599.5, 1735689600, 951782400, 951868800, 1740787200, -2208988800,
  4102444800, 1705449600 + 3 * day + 3600 * 13 + 61];
const BUCKET_TFS = ["1m", "7m", "1h", "4h", "1D", "3D", "1W", "2W", "3W", "1M", "2M", "3M", "12M", "45s"];

// Minute bars across a month end, a bar with NaN volume, and one with volume 0.
const minutes = [];
for (let i = 0; i < 600; i++) {
  const t = 1709251200 - 300 * 60 + i * 60; // 2024-02-29 19:00 .. 2024-03-01 05:00 UTC
  const c = 100 + Math.sin(i / 9) * 3 + i / 1000;
  minutes.push({ time: t, open: c - 0.1, high: c + 0.4, low: c - 0.5, close: c, volume: i === 17 ? NaN : i === 18 ? 0 : 10 + (i % 7) });
}

const NATIVES = {
  binance: ["1s", "1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "6h", "8h", "12h", "1D", "3D", "1W", "1M"],
  deriv: ["1m", "2m", "3m", "5m", "10m", "15m", "30m", "1h", "2h", "4h", "8h", "1D"],
  yahoo: ["1m", "2m", "5m", "15m", "30m", "1h", "1D", "1W", "1M"],
};
const NATIVE_TFS = ["1m", "7m", "10m", "45m", "90m", "3h", "5h", "1D", "2D", "3D", "1W", "2W", "1M", "6M", "1s", "5s"];

const NUMBERS = [0, -0, 1, -1, 1000, 1.5, 0.1 + 0.2, 1e21, 1e20, 123456789012345680000, 1e-7, 1.5e-7, 0.000001,
  0.0000015, 5e-324, 1.7976931348623157e308, 43137.94, 2.5e-5, -1.234e25, 33266.21388, 1 / 3, 2 / 3 * 1e10,
  9007199254740993, 4.35, 100.00000000000001, 1e100, 123e-20, 0.5, 31.06];

const out = {
  parseTf: Object.fromEntries(TFS.map((t) => [t, attempt(() => series.parseTf(t))])),
  isIntraday: Object.fromEntries(TFS.map((t) => [t, attempt(() => series.isIntraday(t))])),
  bucketStart: BUCKET_TFS.map((tf) => ({ tf, starts: TIMES.map((t) => series.bucketStart(t, tf)) })),
  times: TIMES,
  resampleBtc: Object.fromEntries(["1D", "3D", "7D", "1W", "2W", "1M", "3M", "12M"].map((tf) => [tf, JSON.stringify(series.resample(btc, tf))])),
  minutes: JSON.stringify(minutes),
  resampleMinutes: Object.fromEntries(["1m", "7m", "15m", "1h", "4h", "1D", "1W", "1M"].map((tf) => [tf, JSON.stringify(series.resample(minutes, tf))])),
  nativeBase: Object.fromEntries(Object.entries(NATIVES).map(([k, list]) => [k, NATIVE_TFS.map((tf) => attempt(() => series.nativeBase(tf, list)))])),
  nativeTfs: NATIVE_TFS,
  natives: NATIVES,
  numbers: NUMBERS.map((x) => [x, String(x), JSON.stringify(x)]),
  stringify: [
    JSON.stringify({ b: 1, 10: true, a: [], 2: {}, s: "q\"\n\u0001é ", n: null }),
    JSON.stringify({ x: [1, { y: null }], z: {} }, null, 2),
  ],
  indicatorCount: ind.INDICATORS.length,
  indicators: JSON.stringify(
    ind.INDICATORS.map((d) => ({
      id: d.id,
      name: d.name,
      inputs: (d.inputs || []).map(({ key, type, default: def, options }) => ({ key, type, default: def, ...(options ? { options } : {}) })),
      outputs: (d.outputs || []).map((o) => o.key),
    })),
  ),
};
process.stdout.write(JSON.stringify(out, (k, v) => (typeof v === "number" && !Number.isFinite(v) ? `__${v}` : v)));
