// What the scanner showed of a recorded stock (app/screens/js/history.js, chart.js): its tag in the list, its
// mark and its words, and none of the last two before their second, however the replay gets there.
//   node --test tests/js/scanner.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

execFileSync("sh", [fileURLToPath(new URL("../../app/stage.sh", import.meta.url))]);
globalThis.window = globalThis;
globalThis.document = { documentElement: {} };
globalThis.getComputedStyle = () => ({ getPropertyValue: () => "#5ecbff" });

// 2024-07-03, 04:00 New York. ABCD: at 4 of 5 from second 1000, then 5, then 3, then gone, then back; added at 1500.
const OPEN = Date.parse("2024-07-03T08:00:00Z") / 1000;
const record = {
  20240703: {
    ABCD: { hits: [[1000, 1240, 4, "float not known"], [1360, 1360, 5], [1480, 1600, 3], [9000, 9000, 4]], added: 1500 },
    NITE: { hits: [[0, 0, 4, "no news known"], [900, 900, 5]], added: 0, after: true },
    PICK: { added: 1000 },
    NEXT: { after: true },
  },
};
let answer = { markets: [], stocks: [["2024-07-03", OPEN, ["ABCD", "NEXT", "NITE", "PICK", "PLAIN"].map((t) => [t, 4.36, 2])]], scanner: record };
globalThis.fetch = async () => new Response(JSON.stringify(answer), { headers: { "content-type": "application/json" } });
const h = await import("../../app/gen/public/js/history.js");
const { ChartPane } = await import("../../app/gen/public/js/chart.js");
await h.loadMarkets();
const market = (t) => h.marketOf(`HIST:${t}.20240703`);
const said = (t, s) => h.scannerText(market(t), OPEN + s);

test("the words follow what the scanner showed, and nothing is said before its second", () => {
  assert.deepEqual([said("ABCD", 0), said("ABCD", 999)], ["", ""]);
  assert.equal(said("ABCD", 1000), "On your scanner, 4 of 5, but float not known");
  assert.equal(said("ABCD", 1359), "On your scanner, 4 of 5, but float not known");
  assert.equal(said("ABCD", 1360), "On your scanner, now 5 of 5");
  assert.equal(said("ABCD", 1499), "On your scanner, now 3 of 5");
  assert.equal(said("ABCD", 1500), "On your scanner, now 3 of 5 · You added it at 04:25");
  // That the rows stopped is only known once none has come for a while.
  assert.equal(said("ABCD", 2199), "On your scanner, now 3 of 5 · You added it at 04:25");
  assert.equal(said("ABCD", 2200), "Last on your scanner at 04:26 · You added it at 04:25");
  assert.equal(said("ABCD", 9000), "On your scanner, now 4 of 5 · You added it at 04:25");
});

test("what the night before showed is known from the start", () => {
  assert.equal(said("NITE", 0), "On your scanner before 4 AM, 4 of 5, but no news known · You added it before 4 AM");
  assert.equal(said("NITE", 700), "Last on your scanner before 4 AM · You added it before 4 AM");
  assert.equal(said("NITE", 900), "On your scanner, 4 of 5 before 4 AM, now 5 of 5 · You added it before 4 AM");
});

test("other stocks have no words and no marks", () => {
  for (const t of ["PLAIN", "NEXT"]) assert.deepEqual([said(t, 57600), h.scannerMarks(market(t), Infinity)], ["", []], t);
  assert.deepEqual([h.scannerText(undefined, OPEN), h.scannerMarks(undefined, OPEN)], ["", []]);
  assert.equal(said("PICK", 999), "");
  assert.equal(said("PICK", 1000), "You added it at 04:16");
});

/**
 * A chart in a replay with one candle a minute from second `first` on, or at the seconds `at`, as far as its marks
 * need one. `x` is where a candle is on it, `live` whether the last one is still forming.
 */
function chart(ticker, { first = 60, at, behind = false, tf = "1m", size = 60, live = true, x = 500 } = {}) {
  const pane = Object.create(ChartPane.prototype), drawn = [];
  const bars = (at ?? Array.from({ length: 900 }, (_, i) => first + i * size)).map((s) => ({ time: OPEN + s, open: 5, high: 5, low: 5, close: 5, volume: 1 }));
  const set = (k, v) => Object.defineProperty(pane, k, { value: v, writable: true });
  for (const [k, v] of Object.entries({ market: market(ticker), moreBehind: behind, linesAt: Infinity, legendAt: 1, otherMarks: [], mainType: "candles", cfg: { type: "candles", tf }, main: { update() {} }, times: [], shown: [], chart: { timeScale: () => ({ timeToCoordinate: () => x, width: () => 1000 }) } })) set(k, v);
  for (const k of ["paintPriceLine", "pointFor", "markClock"]) set(k, () => {});
  set("toChart", (t) => t);
  set("barStart", (b) => b.time);
  set("markers", { setMarkers: (m) => drawn.splice(0, 9, ...m) });
  set("visibleBars", () => bars.filter((b) => (live ? b.time < pane.replay.clock : b.time + size <= pane.replay.clock)));
  const clock = (s) => {
    set("replay", { clock: OPEN + s });
    set("moment", OPEN + s);
  };
  const see = () => drawn.map((m) => [m.time - OPEN, m.text]);
  return {
    drawn,
    /** A jump: the whole chart is drawn again. */
    jump(s) {
      clock(s);
      pane.shown = pane.visibleBars();
      pane.times = pane.shown.map((b) => b.time);
      pane.drawMarks();
      return see();
    },
    /** A running clock: only the last candles are drawn. */
    run(s) {
      clock(s);
      assert.ok(pane.drawTail(), `second ${s} takes a full drawing`);
      return see();
    },
  };
}

test("no mark before its second: a jump, a step, a running clock and one that runs back", () => {
  const c = chart("ABCD"), scan = [960, "Scanner 4 of 5"], added = [1500, "You added it"];
  assert.deepEqual([c.jump(999), c.jump(1000), c.jump(1499), c.jump(1501), c.jump(57600)], [[], [scan], [scan], [scan, added], [scan, added]]);
  assert.deepEqual(c.drawn.map((m) => m.position), ["belowBar", "aboveBar"]); // minutes apart, their words would cross
  assert.deepEqual([c.jump(300), c.jump(980)], [[], []]);
  for (let s = 981; s < 1000; s++) assert.deepEqual(c.run(s), [], `second ${s}`);
  assert.deepEqual([c.run(1000), c.run(1010)], [[scan], [scan]]);
  // Back inside the same candle, before the lines are due again.
  assert.deepEqual([c.run(1000), c.run(999), c.run(990)], [[scan], [], []]);
});

test("before the first trade the mark waits for the first candle there is", () => {
  const c = chart("NITE", { first: 1800 });
  assert.deepEqual([c.jump(1700), c.jump(1801)], [[], [[1800, "Scanner 4 of 5 before 4 AM"], [1800, "You added it before 4 AM"]]]);
  // When older candles are only not loaded yet, it isn't put on a wrong one.
  assert.deepEqual(chart("ABCD", { first: 1800, behind: true }).jump(1801), []);
});

test("a mark that isn't on its own minute says its time", () => {
  const scan = "Scanner 4 of 5", timed = "Scanner 4 of 5 at 04:16", added = "You added it", late = "You added it at 04:25";
  // No trade in those minutes: the candle before, or the first one there is.
  assert.deepEqual(chart("ABCD", { at: [600, 1260, 1800] }).jump(9000), [[600, timed], [1260, late]]);
  assert.deepEqual(chart("ABCD", { first: 1800 }).jump(9000), [[1800, timed], [1800, late]]);
  assert.deepEqual(chart("PICK", { at: [900] }).jump(9000), [[900, "You added it at 04:16"]]);
  // The night before has no minute here, also when there is a candle at 4 AM.
  assert.deepEqual(chart("NITE", { first: 0 }).jump(60), [[0, "Scanner 4 of 5 before 4 AM"], [0, "You added it before 4 AM"]]);
  // On its own candle, large or small, it needs none.
  assert.deepEqual(chart("ABCD", { first: 0, tf: "5m", size: 300 }).jump(9000), [[900, scan], [1500, added]]);
  assert.deepEqual(chart("ABCD", { at: [985, 1500], tf: "1s", size: 1 }).jump(9000), [[985, scan], [1500, added]]);
});

test("without live candles the mark says its time until its own candle is finished", () => {
  const c = chart("ABCD", { first: 0, tf: "5m", size: 300, live: false });
  assert.deepEqual([c.jump(999), c.jump(1000), c.jump(1199), c.jump(1200)], [[], [[600, "Scanner 4 of 5 at 04:16"]], [[600, "Scanner 4 of 5 at 04:16"]], [[900, "Scanner 4 of 5"]]]);
});

test("a mark's words stay between the chart's edges", () => {
  // The library centres them on the candle, blanks included.
  for (const x of [0, 3, 20, 46, 47, 500, 953, 954, 980, 1000]) {
    const [[, text]] = chart("ABCD", { x }).jump(1001), left = x - (text.length * 6.6) / 2, from = left + text.search(/\S/) * 6.6, to = left + text.trimEnd().length * 6.6;
    assert.equal(text.trim(), "Scanner 4 of 5");
    assert.ok(from >= -6.6 && to <= 1006.6, `${x}: ${from} to ${to}`);
    if (x > 47 && x < 953) assert.equal(text.length, 14);
  }
});

test("a halt's mark goes at once too when the clock runs back over it", async () => {
  const before = answer;
  answer = { markets: [], stocks: [["2024-07-03", OPEN, [["ABCD", 4.36, 2, [[1000, 1300, 50]]]]]] };
  await h.loadMarkets();
  const c = chart("ABCD");
  assert.deepEqual([c.jump(1005), c.run(999)], [[[960, "H"]], []]);
  answer = before;
  await h.loadMarkets();
});

test("the list says why a stock is there, and neither when nor how it went", () => {
  const html = {}, shown = {};
  const el = (s) => (shown[s] ??= { value: "", classList: { toggle() {} }, set innerHTML(v) { html[s] = v; }, get innerHTML() { return html[s]; }, remove() {} });
  const open = () => {
    const pane = { cfg: { symbol: "AAPL", tf: "1m" } };
    let body = "";
    const app = { active: pane, panes: [pane], settings: {}, modal: (_, b) => ((body = b), { querySelector: (s) => { const x = el(s); if (s === "#rpTf") x.value = "1m"; return x; } }) };
    h.openReplayDialog(app, "HIST:ABCD.20240703");
    return [body, html["#rpStock"], html["#rpNote"]];
  };
  const [body, list, note] = open();
  assert.match(body, />Stocks<\/option>/);
  assert.deepEqual(
    [...list.matchAll(/<option value="(\w+)" (?:selected)?>([^<]+)</g)].map((m) => [m[1], m[2]]),
    [["ABCD", "ABCD · Scanner, Your pick"], ["NEXT", "NEXT · Day after"], ["NITE", "NITE · Scanner, Your pick, Day after"], ["PICK", "PICK · Your pick"], ["PLAIN", "PLAIN"]],
  );
  assert.match(note, /It met 4 of 5 or more on your scanner this day\. You added it to a watchlist this day\./);
  assert.doesNotMatch(list + note, /\d\d:\d\d|04:1|float|5 of 5/);
});

test("a stock without a close of the day before: what the window says of it", async () => {
  const before = answer, note = async (extra) => {
    answer = { markets: [], stocks: [["2024-07-03", OPEN, [["ABCD", 0, 2]]]], ...extra };
    await h.loadMarkets();
    const html = {}, el = (s) => ({ value: s === "#rpTf" ? "1m" : "", classList: { toggle() {} }, set innerHTML(v) { html[s] = v; }, remove() {} });
    const pane = { cfg: { symbol: "AAPL", tf: "1m" } };
    h.openReplayDialog({ active: pane, panes: [pane], settings: {}, modal: () => ({ querySelector: el }) }, "HIST:ABCD.20240703");
    return html["#rpNote"];
  };
  assert.match(await note({ scanner: record }), /ABCD had a reverse split or was new, so it has no price/);
  // As it was before there was a scanner's list.
  for (const extra of [{}, { scanner: {} }]) assert.match(await note(extra), /ABCD had a reverse split, so its price the day before can't be compared\./);
  answer = before;
  await h.loadMarkets();
});

test("without the file nothing is different", async () => {
  const { scanner, ...plain } = answer;
  answer = plain;
  await h.loadMarkets();
  assert.deepEqual([said("ABCD", 57600), h.scannerMarks(market("ABCD"), Infinity), market("ABCD").scanner.length, chart("ABCD").jump(57600)], ["", [], 0, []]);
});
