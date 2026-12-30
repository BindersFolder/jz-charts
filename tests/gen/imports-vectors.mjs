// Expected values for the imports port (crates/qt-engine/src/imports.rs), computed by the ORIGINAL
// reference/lib/imports.js in Node. Runs from a temp copy of reference/ with a temp QT_DATA_DIR, so
// nothing is written into reference/.
//   tools/bl node tests/gen/imports-vectors.mjs > crates/qt-engine/tests/vectors/imports.json
// (run on the build box; the output comes back over stdout).
// imports.js reads a time without a zone as UTC (Date.UTC), whatever the computer's zone: the
// output is the same under TZ=UTC, America/New_York and Asia/Kolkata (checked when regenerated:
// `for z in UTC America/New_York Asia/Kolkata; do tools/bl env TZ=$z node tests/gen/imports-vectors.mjs | shasum; done`),
// so one file is kept and tests/imports_vectors.rs replays it under each of those zones.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const COPY = fs.mkdtempSync(path.join(os.tmpdir(), "qt-impvec-ref-"));
fs.cpSync(REF, COPY, { recursive: true, filter: (src) => !/[\\/](node_modules|data)$/.test(src) });
process.env.QT_DATA_DIR = fs.mkdtempSync(path.join(os.tmpdir(), "qt-impvec-data-"));
const M = await import(path.join(COPY, "lib/imports.js"));

const enc = (v) => JSON.parse(JSON.stringify(v, (k, x) => (typeof x === "number" && !Number.isFinite(x) ? `__${x}` : x)));
const attempt = (f) => {
  try {
    return { ok: enc(f()) };
  } catch (e) {
    return { err: e.message, status: e.status ?? null };
  }
};

// ---------- parseTime ----------
const T0 = Date.UTC(2026, 9, 14, 13, 30) / 1000;
const TIMES = [
  ["2026-10-14 14:30:00"], ["2026-10-14T14:30:00Z"], ["2026-10-14T14:30:00.000Z"], ["2026-10-14 14:30:00+00:00"],
  ["2026-10-14T10:30:00-04:00"], ["2026-10-14T10:30:00-0400"], ["2026-10-14T19:00+04:30"], ["2026-10-14 14:30 UTC"],
  ["2026-10-14 14:30utc"], ["2026-10-14t14:30:00z"], ["2026-10-14"], ["2026/10/14"], ["2026.10.14"], ["2026-1-2 3:04"],
  ["2026-10-14  14:30"], ["2026-10-14T 14:30"], ["2026-10-14 14:30:00 Z"], ["2026-10-14 14:30:00 Z"], ["2026-13-01"],
  ["2026-02-30"], ["2026-00-00"], ["2026-10-14 25:61:61"], ["0050-01-01"], ["0099-12-31"], ["0100-01-01"], ["9999-12-31 23:59:59"],
  ["14/10/2026"], ["10/14/2026"], ["14.10.2026"], ["2026-10-14T14:30:00.123456789Z"], ["2026-10-14T14:30:00.Z"],
  ["2026-10-14T14Z"], ["2026-10-14T14:3"], ["2026-10-14 14:30:00+5"], ["2026-10-14 14:30:00 +05:00"], ["2026-10-14 14:30:00 EST"],
  [String(T0)], [String(T0 * 1000)], [String(T0 * 1e6)], [String(T0 * 1e9)], [`${T0}.75`], [`${T0 * 1000}.5`],
  ["100000000"], ["100000001"], ["99999999"], ["20261014"], ["123456789012"], ["1" + "0".repeat(400)], ["0"], ["-5"],
  ["1e9"], [" 1760452200 "], [" 1760452200 "], ["١٧٦٠٤٥٢٢٠٠"], [""], ["   "], ["abc"], [null],
  ["2026.10.14", "14:30"], ["2026.10.14", " 14:30:15 "], ["2026-10-14", "14:30Z"], ["2026-10-14", "10:30-04:00"], ["2026-10-14", ""],
  ["1760452200", "14:30"], ["1760452200", ""], ["2026-10-14", null], ["2026-10-14", "nope"], ["2026.10.14", "14:30:00.5"],
  // odd but readable forms, and wall times that local zones skip or repeat (imports reads them as UTC)
  ["2026-1-4"], ["2026/1/4 9:30"], ["2026.1.4", "9:30"], ["2026-01-04T09:30:00"], ["2026-03-08 02:30:00"], ["2026-11-01 01:30:00"],
  ["2026-03-08T02:30"], ["Jan 4, 2026"], ["2026-1-04T9:05"], ["2026-01-4 09:30:00 utc"],
];

// ---------- CSV builders ----------
const bars = (n, step = 60, start = T0) =>
  Array.from({ length: n }, (_, i) => {
    const c = 100 + Math.round(10 * Math.sin(i / 3)) / 4 + i / 8;
    return { time: start + i * step, open: c - 0.25, high: c + 1.5, low: c - 1.25, close: c, volume: 10 + (i % 5) };
  });
const iso = (t) => new Date(t * 1000).toISOString();
const isoNoMs = (t) => iso(t).replace(".000Z", "Z");
const plain = (t) => iso(t).slice(0, 19).replace("T", " ");
const csv = (head, list, row, sep = ",", eol = "\n") => (head ? head + eol : "") + list.map(row).join(eol);
const std = (b, fmt = isoNoMs, sep = ",") => [fmt(b.time), b.open, b.high, b.low, b.close, b.volume].join(sep);
const H = "time,open,high,low,close,volume";
const B12 = bars(12);
const B30 = bars(30);

const CSVS = {
  comma_iso_z: csv(H, B12, (b) => std(b)),
  semicolon: csv(H.replace(/,/g, ";"), B12, (b) => std(b, isoNoMs, ";")),
  tab: csv(H.replace(/,/g, "\t"), B12, (b) => std(b, isoNoMs, "\t")),
  quoted: csv('"time","open","high","low","close","volume"', B12, (b) => std(b).split(",").map((c) => `"${c}"`).join(",")),
  quoted_semicolon_decimal_comma: csv("time;open;high;low;close", B12, (b) => [isoNoMs(b.time), b.open, b.high, b.low, b.close].map((x) => `"${String(x).replace(".", ",")}"`).join(";")),
  bom: "﻿" + csv(H, B12, (b) => std(b)),
  bom_twice: "﻿﻿" + csv(H, B12, (b) => std(b)),
  crlf: csv(H, B12, (b) => std(b), ",", "\r\n") + "\r\n",
  cr_only_last: csv(H, B12, (b) => std(b)) + "\r",
  aliases_short: csv("Timestamp,O,H,L,C,V", B12, (b) => std(b)),
  aliases_long: csv("Open Time,Open Price,High Price,Low Price,Close Price,Base Volume", B12, (b) => std(b)),
  alias_last_price: csv("ts,last,vol", B12, (b) => [b.time, b.close, b.volume].join(",")),
  alias_price_only: csv("unix,price", B12, (b) => [b.time, b.close].join(",")),
  datetime_utc: csv("DateTime UTC,open,high,low,close", B12, (b) => [plain(b.time), b.open, b.high, b.low, b.close].join(",")),
  upper_header: csv(H.toUpperCase(), B12, (b) => std(b)),
  metatrader: csv("Date;Time;Open;High;Low;Close;Volume", B12, (b) => {
    const d = iso(b.time);
    return [d.slice(0, 10).replace(/-/g, "."), d.slice(11, 16), b.open, b.high, b.low, b.close, b.volume].join(";");
  }),
  date_time_zone_in_time: csv("date,time,close", B12, (b) => [iso(b.time).slice(0, 10), iso(b.time).slice(11, 19) + "-05:00", b.close].join(",")),
  epoch_s: csv(H, B12, (b) => std(b, (t) => t)),
  epoch_ms: csv(H, B12, (b) => std(b, (t) => t * 1000)),
  epoch_us: csv(H, B12, (b) => std(b, (t) => t * 1e6)),
  epoch_ns: csv(H, B12, (b) => std(b, (t) => BigInt(t) * 1000000000n)),
  epoch_fractional: csv(H, B12, (b) => std(b, (t) => `${t}.9`)),
  iso_no_zone: csv(H, B12, (b) => std(b, plain)),
  iso_plus2: csv(H, B12, (b) => std(b, (t) => plain(t + 7200) + "+02:00")),
  iso_minus0500_nocolon: csv(H, B12, (b) => std(b, (t) => plain(t - 18000).replace(" ", "T") + "-0500")),
  iso_utc_word: csv(H, B12, (b) => std(b, (t) => plain(t) + " UTC")),
  iso_ms: csv(H, B12, (b) => std(b, iso)),
  iso_lowercase: csv(H, B12, (b) => std(b, (t) => isoNoMs(t).toLowerCase())),
  slashes: csv(H, B12, (b) => std(b, (t) => plain(t).replace(/-/g, "/"))),
  us_dates: csv(H, B12, (b) => std(b, (t) => { const d = iso(t); return `${d.slice(5, 7)}/${d.slice(8, 10)}/${d.slice(0, 4)} ${d.slice(11, 16)}`; })),
  eu_dates: csv(H, B12, (b) => std(b, (t) => { const d = iso(t); return `${d.slice(8, 10)}.${d.slice(5, 7)}.${d.slice(0, 4)}`; })),
  date_only_daily: csv(H, bars(15, 86400, Date.UTC(2026, 0, 5) / 1000), (b) => std(b, (t) => iso(t).slice(0, 10))),
  weekly: csv(H, bars(12, 604800, Date.UTC(2026, 0, 5) / 1000), (b) => std(b, (t) => iso(t).slice(0, 10))),
  thirty_day: csv(H, bars(12, 2592000, Date.UTC(2025, 0, 1) / 1000), (b) => std(b, (t) => t)),
  five_min: csv(H, bars(40, 300), (b) => std(b)),
  hourly: csv(H, bars(40, 3600), (b) => std(b)),
  odd_seconds: csv(H, bars(12, 45), (b) => std(b, (t) => t)),
  year_0050: csv(H, bars(12, 86400, Date.UTC(1950, 0, 1) / 1000), (b) => std(b, (t) => "00" + iso(t).slice(2, 10))),
  month_overflow: csv(H, B12.map((b, i) => ({ ...b, time: i })), (b, i) => [`2026-13-${String(i + 1).padStart(2, "0")}`, b.open, b.high, b.low, b.close, b.volume].join(",")),
  bad_close_row: csv(H, B12, (b, i) => (i === 5 ? std({ ...b, close: "n/a" }) : std(b))),
  empty_close_row: csv(H, B12, (b, i) => (i === 5 ? std({ ...b, close: "" }) : std(b))),
  empty_open_row: csv(H, B12, (b, i) => (i === 5 ? std({ ...b, open: "" }) : std(b))),
  short_row: csv(H, B12, (b, i) => (i === 3 ? std(b).split(",").slice(0, 3).join(",") : std(b))),
  missing_time_cell: csv("open,high,low,close,time", B12, (b, i) => (i === 4 ? [b.open, b.high, b.low, b.close].join(",") : [b.open, b.high, b.low, b.close, isoNoMs(b.time)].join(","))),
  bad_time_row: csv(H, B12, (b, i) => (i === 7 ? std(b, () => "yesterday at noon, give or take a few minutes") : std(b))),
  duplicates: csv(H, [...B12, { ...B12[4], close: 999, high: 1000 }, { ...B12[4], close: 998, high: 1001 }], (b) => std(b)),
  unsorted: csv(H, [...B12].reverse().sort((a, b) => (a.time % 120) - (b.time % 120)), (b) => std(b)),
  no_volume: csv("time,open,high,low,close", B12, (b) => [isoNoMs(b.time), b.open, b.high, b.low, b.close].join(",")),
  close_only: csv("time,close", B12, (b) => [isoNoMs(b.time), b.close].join(",")),
  open_close_only: csv("time,open,close", B12, (b) => [isoNoMs(b.time), b.close + 2, b.close].join(",")),
  high_below_close: csv(H, B12, (b) => std({ ...b, high: b.close - 5, low: b.close + 5 })),
  volume_text: csv(H, B12, (b, i) => std({ ...b, volume: i % 2 ? "abc" : "-0" })),
  negative_volume: csv(H, B12, (b) => std({ ...b, volume: -5 })),
  infinite_volume: csv(H, B12, (b) => std({ ...b, volume: "Infinity" })),
  huge_values: csv(H, B12, (b, i) => std(i < 2 ? { ...b, close: "1e400" } : i < 4 ? { ...b, high: "1e308", close: 1.7976931348623157e308 } : b)),
  hex_and_exp: csv(H, B12, (b) => std({ ...b, open: "0x10", high: "1e3", low: "-1E-2", close: "+5.", volume: ".5" })),
  nbsp_cells: csv(H, B12, (b) => std(b).split(",").map((c) => ` ${c} `).join(",")),
  blank_and_comment_lines: "# exported by hand\n\n" + csv(H, B12, (b, i) => (i === 6 ? "   \n#note\n" + std(b) : std(b))),
  comment_with_spaces_first: " # not a comment\n" + csv(H, B12, (b) => std(b)),
  headerless6: csv("", B12, (b) => std(b, (t) => t)),
  headerless5: csv("", B12, (b) => [b.time, b.open, b.high, b.low, b.close].join(",")),
  headerless7: csv("", B12, (b) => [b.time, b.open, b.high, b.low, b.close, b.volume, 1].join(",")),
  headerless4: csv("", B12, (b) => [b.time, b.open, b.high, b.close].join(",")),
  headerless_iso: csv("", B12, (b) => std(b)),
  headerless_bad_first: csv("", B12, (b) => std(b, () => "x")),
  too_few: csv(H, bars(9), (b) => std(b)),
  too_few_after_dupes: csv(H, [...bars(9), bars(9)[0], bars(9)[1]], (b) => std(b)),
  two_symbols: csv("symbol," + H, B12, (b, i) => (i === 11 ? "ETH/USD," : "BTC/USD,") + std(b)),
  four_symbols: csv("ticker," + H, B12, (b, i) => ["A", "B", "C", "D"][i % 4] + "," + std(b)),
  one_symbol: csv("symbol," + H, B12, (b, i) => (i % 3 ? "SPY," : ",") + std(b)),
  gap_tie: csv(H, [0, 60, 120, 240, 360, 480, 540, 600, 720, 840, 900].map((s, i) => ({ ...B12[i], time: T0 + s })), (b) => std(b, (t) => t)),
  empty: "",
  only_blank: "\n\n   \n\r\n",
  only_comments: "# a\n# b\n",
  bom_only: "﻿",
  no_time_column: csv("when,open,high,low,close", B12, (b) => std(b).split(",").slice(0, 5).join(",")),
  german_header: csv("Zeit,Öffnung,Hoch,Tief,Schluss", B12, (b) => std(b).split(",").slice(0, 5).join(",")),
  tie_delimiters: "time,close;x\n" + B12.map((b) => `${isoNoMs(b.time)},${b.close};1`).join("\n"),
  tab_and_comma: "time\topen,high\tlow\tclose\n" + B12.map((b) => `${b.time}\t${b.open}\t${b.high}\t${b.low}\t${b.close}`).join("\n"),
  quote_alone: csv(H, B12, (b, i) => (i === 2 ? std({ ...b, volume: '"' }) : std(b))),
  quote_mismatch: csv(H, B12, (b, i) => (i === 2 ? std({ ...b, close: '"5' }) : std(b))),
  big_alpaca: "symbol,timestamp,open,high,low,close,volume,trade_count,vwap\n" +
    bars(600).map((b) => `BTC/USD,${iso(b.time).replace("T", " ").replace(".000Z", "+00:00")},${b.open},${b.high},${b.low},${b.close},${b.volume},12,${b.close}`).join("\n"),
  gaps_over_5000: csv(H, bars(5100, 60).map((b, i) => (i < 4990 ? b : { ...b, time: T0 + 4990 * 60 + (i - 4990) * 300 })), (b) => std(b, (t) => t)),
  dst_offsets: csv(H, B30, (b, i) => std(b, (t) => plain(t - (i % 2 ? 14400 : 18000)) + (i % 2 ? "-04:00" : "-05:00"))),
};

const SIGNALS = {
  numbers: "time,position\n2026-10-14 13:30,0\n2026-10-14 13:31,1\n2026-10-14 13:32,1\n2026-10-14 13:33,-1\n2026-10-14 13:34,0\n",
  words: "time,position\n" + ["long", "buy", "short", "sell", "flat", "none", "exit", "close", "LONG", " Short "].map((w, i) => `${T0 + i * 60},${w}`).join("\n"),
  bad_number: "time,position\n2026-10-14 13:30,2\n",
  bad_word: "time,position\n2026-10-14 13:30,0\n2026-10-14 13:31,definitely not a position at all\n",
  constructor_word: "time,position\n2026-10-14 13:30,constructor\n",
  proto_word: "time,position\n2026-10-14 13:30,__proto__\n",
  fractional: "time,position\n2026-10-14 13:30,0.5\n2026-10-14 13:31,-0.25\n2026-10-14 13:32,1e-1\n",
  empty_position: "time,position\n2026-10-14 13:30,1\n2026-10-14 13:31,\n2026-10-14 13:32,1\n",
  missing_position_cell: "time,position\n2026-10-14 13:30,1\n2026-10-14 13:31\n",
  negative_zero: "time,position\n2026-10-14 13:30,-0\n2026-10-14 13:31,0\n2026-10-14 13:32,1\n",
  headerless2: `${T0},1\n${T0 + 60},0\n${T0 + 120},-1\n`,
  headerless3: `${T0},foo,1\n${T0 + 60},bar,-1\n`,
  headerless_bad: "when,what\n1,2\n",
  aliases: "Timestamp;Signal\n" + [1, 1, 0, -1, -1].map((p, i) => `${isoNoMs(T0 + i * 300)};${p}`).join("\n"),
  side_column: "datetime,side\n" + ["buy", "sell", "buy"].map((p, i) => `${plain(T0 + i * 60)},${p}`).join("\n"),
  metatrader: "Date\tTime\tPosition\n2026.10.14\t13:30\t1\n2026.10.14\t13:35\t0\n",
  unsorted_repeats: "time,position\n" + [[5, 1], [1, 0], [3, 1], [2, 0], [4, 1], [6, -1], [5, 0]].map(([k, p]) => `${T0 + k * 60},${p}`).join("\n"),
  header_only: "time,position\n",
  empty: "",
  bad_time: "time,position\n2026-10-14 13:30,1\nlater,0\n",
  crlf_bom: "﻿time,position\r\n2026-10-14T13:30:00Z,1\r\n2026-10-14T13:31:00Z,-1\r\n",
  hex_position: "time,position\n2026-10-14 13:30,0x1\n2026-10-14 13:31,-0x1\n",
  many: "time,position\n" + Array.from({ length: 300 }, (_, i) => `${T0 + i * 60},${[0, 1, 1, -1, 0][i % 5]}`).join("\n"),
};

const NAMES = ["btc 1m (Alpaca).csv", "x.TXT", "x.Csv.csv", "..csv", ".csv", "", null, "___", "a/b\\c", "ß straße", "ﬀ", "ı", "ſ.csv",
  "日本語", "abcdefghijklmnopqrstuvwxyz0123456789", "  spaced  name  ", "test v10", "a.csv ", "-_-x-_-", "ⓐⓑ", "İ"];

// The signal indicator file: same date for both sides (the date is passed to the Rust side).
const sources = [];
for (const [key, text] of Object.entries(SIGNALS)) {
  let s;
  try {
    s = M.parseSignals(text);
  } catch {
    continue;
  }
  for (const [name, fileName] of [["TEST", "test.csv"], ["X_1", undefined], ["X_2", ""], ["CR", "a\r\nb\rc.csv"], ["Q", 'q"uote</script> .csv']]) {
    let out, date;
    do {
      date = new Date().toISOString().slice(0, 10);
      out = M.signalIndicatorSource(name, s, fileName);
    } while (new Date().toISOString().slice(0, 10) !== date);
    sources.push({ signal: key, name, fileName: fileName ?? null, date, out });
  }
}

// Store, list and chart: the same steps are replayed against the Rust side.
const minuteCsv = CSVS.big_alpaca;
const steps = [
  { op: "list" },
  { op: "import", name: "btc 1m (alpaca).csv", text: minuteCsv },
  { op: "import", name: "zeta", text: CSVS.hourly },
  { op: "import", name: "Alpha.txt", text: CSVS.date_only_daily },
  { op: "import", name: "", text: CSVS.hourly },
  { op: "import", name: "bad", text: CSVS.bad_time_row },
  { op: "write", file: "BROKEN.csv", text: CSVS.too_few },
  { op: "write", file: "notes.txt", text: "not an import" },
  { op: "write", file: "b_lower.csv", text: CSVS.five_min },
  { op: "list" },
  ...[["1m", 1000], ["1m", 50.5], ["5m", 1000], ["5m", 7], ["15m", 1000], ["1h", 3], ["4h", 1000], ["1D", 10], ["1W", 10], ["30s", 10], ["1s", 10], ["7m", 1e9]]
    .map(([tf, limit]) => ({ op: "candles", name: "BTC_1M_ALPACA", tf, limit })),
  { op: "candles", name: "ZETA", tf: "1h", limit: 10 },
  { op: "candles", name: "ZETA", tf: "30m", limit: 10 },
  { op: "candles", name: "ZETA", tf: "1D", limit: 10 },
  { op: "candles", name: "ALPHA", tf: "1W", limit: 10 },
  { op: "candles", name: "ALPHA", tf: "1M", limit: 10 },
  { op: "candles", name: "BROKEN", tf: "1m", limit: 10 },
  { op: "candles", name: "MISSING", tf: "1m", limit: 10 },
  { op: "import", name: "zeta", text: CSVS.five_min },
  { op: "candles", name: "ZETA", tf: "1h", limit: 10 },
  { op: "list" },
];
const DATA = process.env.QT_DATA_DIR;
for (const s of steps) {
  if (s.op === "list") s.out = attempt(() => M.listImports());
  else if (s.op === "import") s.out = attempt(() => M.importBars(s.name || undefined, s.text));
  else if (s.op === "write") {
    fs.mkdirSync(path.join(DATA, "imports"), { recursive: true });
    fs.writeFileSync(path.join(DATA, "imports", s.file), s.text);
  } else s.out = attempt(() => M.csvCandles(s.name, s.tf, s.limit));
}

const out = {
  parseTime: TIMES.map(([cell, tod]) => ({ cell, tod: tod ?? null, out: enc(M.parseTime(cell ?? undefined, tod ?? undefined)) })),
  tfLabel: [1, 30, 45, 60, 90, 120, 300, 3600, 5400, 7200, 86400, 172800, 604800, 1209600, 2592000, 5184000, 31536000, 0.5, 1e21].map((s) => [s, M.tfLabel(s)]),
  cleanName: NAMES.map((n) => ({ raw: n, out: attempt(() => M.cleanName(n ?? undefined)) })),
  parseBars: Object.entries(CSVS).map(([name, text]) => ({ name, text, out: attempt(() => M.parseBars(text)) })),
  parseSignals: Object.entries(SIGNALS).map(([name, text]) => ({ name, text, out: attempt(() => M.parseSignals(text)) })),
  signals: SIGNALS,
  sources,
  steps,
};
fs.rmSync(COPY, { recursive: true, force: true });
fs.rmSync(DATA, { recursive: true, force: true });
process.stdout.write(JSON.stringify(out));
