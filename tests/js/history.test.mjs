// The hours of recorded markets (app/screens/js/history.js): futures from 6 pm the evening before,
// stocks from 4 am to 8 pm, and a stock's days never joined.
//   node --test tests/js/history.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

// The screens import the original's files, so they only load once laid over them.
execFileSync("sh", [fileURLToPath(new URL("../../app/stage.sh", import.meta.url))]);
const utc = (s) => Date.parse(s) / 1000;
const answer = {
  markets: [
    {
      symbol: "HIST:NQ", id: "NQ", name: "Nasdaq 100", tick: 0.25, decimals: 2, pointValue: 20, seconds: [],
      days: [["2024-07-02", utc("2024-07-01T22:00:00Z"), "NQU4"], ["2024-07-03", utc("2024-07-02T22:00:00Z"), "NQU4"]],
    },
  ],
  stocks: [
    ["2024-07-03", utc("2024-07-03T08:00:00Z"), [["BRK.B", 400.5, 2], ["KOSS", 4.36, 2, [[22365, 22665, 50], [60000 - 9000, null, 0]]]], true],
    ["2025-01-08", utc("2025-01-08T09:00:00Z"), [["KOSS", null, 4]]],
  ],
};
globalThis.fetch = async () => new Response(JSON.stringify(answer), { headers: { "content-type": "application/json" } });
const h = await import("../../app/gen/public/js/history.js");
await h.loadMarkets();
const koss = h.marketOf("HIST:KOSS.20240703"), winter = h.marketOf("HIST:KOSS.20250108"), nq = h.marketOf("HIST:NQ");
const iso = (t) => new Date(t * 1000).toISOString().slice(0, 16);

test("each day of a stock is a market of its own", () => {
  assert.deepEqual([koss.days.length, koss.prevClose, koss.tick, koss.pointValue], [1, 4.36, 0.01, undefined]);
  assert.deepEqual([winter.days.length, winter.prevClose, winter.tick], [1, null, 0.0001]);
  assert.equal(h.marketOf("HIST:KOSS.20240703"), koss);
  assert.equal(h.marketOf("HIST:BRK.B.20240703").id, "BRK.B");
  for (const no of ["HIST:KOSS", "HIST:KOSS.20240704", "HIST:ABCD.20240703", "HIST:KOSS.19990101", "NASDAQ:KOSS"]) assert.equal(h.marketOf(no), undefined, no);
});

test("a day says whether its order book was recorded", () => {
  assert.deepEqual([koss.depth, winter.depth, nq.depth], [true, false, undefined]);
});

test("a stock is halted from the second it stops to the second it trades again", () => {
  const at = (s) => h.haltAt(koss, koss.days[0].open + s);
  assert.deepEqual([at(22364), at(22365)?.why, at(22664)?.why, at(22665)], [undefined, "volatility", "volatility", undefined]);
  assert.deepEqual([at(50999), at(51000)?.to, at(57600)?.why], [undefined, Infinity, ""]);
  for (const m of [winter, nq, undefined]) assert.equal(h.haltAt(m, koss.days[0].open + 22400), undefined);
});

test("a stock's clock runs from 4 am to 8 pm New York, summer and winter", () => {
  const at = (m, time) => iso(h.moment(m, m.days[0].date, time));
  assert.deepEqual([at(koss, "09:30"), at(koss, "02:00"), at(koss, "23:00")], ["2024-07-03T13:30", "2024-07-03T08:00", "2024-07-04T00:00"]);
  assert.deepEqual([at(winter, "09:30"), at(winter, "04:00"), at(winter, "20:00")], ["2025-01-08T14:30", "2025-01-08T09:00", "2025-01-09T01:00"]);
  assert.equal(h.nyClock(winter, h.moment(winter, "2025-01-08", "09:30")).slice(0, 5), "09:30");
});

test("futures keep their own hours", () => {
  assert.equal(iso(h.moment(nq, "2024-07-03", "09:30")), "2024-07-03T13:30");
  assert.equal(iso(h.moment(nq, "2024-07-03", "18:00")), "2024-07-02T22:00");
  assert.equal(iso(h.closeOf(nq, nq.days[1])), "2024-07-03T21:00");
});

test("a whole trading day lies between two midnights", () => {
  for (const m of [koss, winter, nq])
    for (const d of m.days) {
      const day = (t) => Math.floor(h.tradingDay(m)(t) / 86400);
      assert.equal(day(d.open), day(h.closeOf(m, d) - 1));
    }
  const [a, b] = nq.days.map((d) => Math.floor(h.tradingDay(nq)(d.open) / 86400));
  assert.equal(b - a, 1);
});

test("a daily candle of a stock, or of two compared, ends at the close", () => {
  assert.equal(iso(h.barEnd(koss, koss.days[0].open, "1D")), "2024-07-04T00:00");
  assert.equal(iso(h.barEnd(koss, h.moment(koss, "2024-07-03", "19:00"), "4h")), "2024-07-04T00:00");
  assert.equal(iso(h.endOf("HIST:KOSS.20240703/HIST:BRK.B.20240703", koss.days[0].open, "1D")), "2024-07-04T00:00");
});

test("a random stock is never the one on the chart", () => {
  for (let i = 0; i < 50; i++) assert.notEqual(h.randomStock("HIST:KOSS.20240703")?.symbol, "HIST:KOSS.20240703");
});
