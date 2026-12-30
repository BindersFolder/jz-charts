// Level 2 and the tape in a stock replay (app/screens/js/depth.js): never anything from after the
// replayed moment, and at a fast speed the latest state instead of a queue.
//   node --test tests/js/depth.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

execFileSync("sh", [fileURLToPath(new URL("../../app/stage.sh", import.meta.url))]);

// Just enough of a page for the panel: elements with text, classes and children.
class El {
  constructor(tag) {
    Object.assign(this, { tag, className: "", textContent: "", kids: [], style: { setProperty: (k, v) => (this.style[k] = v) } });
    const list = () => this.className.split(" ").filter(Boolean);
    this.classList = {
      contains: (c) => list().includes(c),
      toggle: (c, on) => void (this.className = [...list().filter((x) => x !== c), ...(on ? [c] : [])].join(" ")),
    };
  }
  append(...x) {
    this.kids.push(...x);
  }
  after(x) {
    page = x;
  }
  /** Every element with the class, in order. */
  all(cls) {
    return this.kids.flatMap((k) => [...(k.classList.contains(cls) ? [k] : []), ...k.all(cls)]);
  }
}
let page = null;
globalThis.document = { createElement: (t) => new El(t), querySelector: () => new El("section") };

// 2024-07-03, 04:00 New York. The stock is halted from second 200 to 300.
const OPEN = Date.parse("2024-07-03T08:00:00Z") / 1000;
const stock = (t, depth) => [t, 4.36, 2, ...(depth ? [[[200, 300, 50]]] : [])];
const lists = { markets: [], stocks: [["2024-07-03", OPEN, [stock("ABCD"), stock("WXYZ", true)], true], ["2024-07-05", OPEN + 2 * 86400, [stock("WXYZ")]]] };

// The made-up engine: a trade every second, and a bid that goes up a cent a second. An answer waits until it is let go.
const asked = [];
const answer = (symbol, to) => {
  const n = Math.max(0, to - OPEN);
  const last = Array.from({ length: Math.min(60, n) }, (_, i) => n - Math.min(60, n) + i);
  return {
    symbol, to,
    book: n ? { at: OPEN + n, bids: [[5 + n / 100, 300, 2], [4.9, 1200, 11]], asks: [[5.02 + n / 100, 600, 1]] } : null,
    trades: last.map((s) => [OPEN + s + 0.5, 5 + s / 100, s + 1, [0, 1, -1][s % 3]]),
  };
};
globalThis.fetch = (url) => {
  const u = new URL(url, "http://x"), reply = (v, status = 200) => new Response(JSON.stringify(v), { status, headers: { "content-type": "application/json" } });
  if (u.pathname === "/api/history") return Promise.resolve(reply(lists));
  const symbol = u.searchParams.get("symbol"), to = Number(u.searchParams.get("to"));
  return new Promise((done) => asked.push({ symbol, to, let: (other) => done(reply({ ...answer(symbol, to), ...other })), fail: () => done(reply({ error: "The Level 2 file can't be read" }, 500)) }));
};
const settle = () => new Promise((r) => setTimeout(r, 5));
const go = async (how = "let", other) => {
  asked.at(-1)[how](other);
  await settle();
};

const { marketOf, loadMarkets } = await import("../../app/gen/public/js/history.js");
const { DepthPanel, priceText, sizeText } = await import("../../app/gen/public/js/depth.js");
await loadMarkets();

/** A replay of a stock at second `s`, with the panels following it as the replay bar makes them. */
function replay(symbol = "HIST:WXYZ.20240703") {
  asked.length = 0;
  const lead = { run: "r1", moment: null, market: marketOf(symbol) }, button = new El("button");
  const app = { active: lead, settings: {}, saved: 0, persist: () => app.saved++ };
  const panel = new DepthPanel(app, button);
  const at = (s) => {
    lead.moment = OPEN + s;
    panel.follow(lead);
    check(s);
  };
  const cells = (cls, k) => page.all(cls).flatMap((x) => x.all(k)).map((c) => c.textContent);
  const seen = () => ({
    bids: cells("bids", "price").slice(1).filter(Boolean),
    asks: cells("asks", "price").slice(1).filter(Boolean),
    times: cells("dp-trade", "time").filter(Boolean),
    note: page.all("dp-note")[0].textContent,
  });
  // Whatever happened: no trade from the moment on, no bid that came later, no question about later.
  const check = (s = lead.moment - OPEN) => {
    const { bids, times } = seen(), clock = new Date((OPEN + s) * 1000 - 4 * 3600e3).toISOString().slice(11, 19);
    assert.ok(times.every((t) => t < clock), `a trade of ${times[0]} at ${clock}`);
    assert.ok(!bids[0] || Number(bids[0]) <= 5 + s / 100 + 1e-9, `a bid of ${bids[0]} at second ${s}`);
    assert.ok(asked.every((q) => q.to <= Math.max(...moments)), "asked for the future");
  };
  const moments = [];
  const move = (s) => (moments.push(OPEN + s), at(s));
  return { app, lead, panel, button, seen, check, at: move };
}

test("the book and the tape stand at the replayed moment", async () => {
  const r = replay();
  r.at(100);
  assert.deepEqual(asked.map((q) => [q.symbol, q.to]), [["HIST:WXYZ.20240703", OPEN + 100]]);
  await go();
  r.check();
  const s = r.seen();
  assert.deepEqual([s.bids, s.asks, s.note], [["6.00", "4.90"], ["6.02"], "Spread 0.02"]);
  // The newest trade on top: the one of second 99.
  assert.deepEqual([s.times[0], s.times.length], ["04:01:39", 60]);
  const [best, next] = page.all("bids")[0].all("dp-row").slice(1);
  assert.deepEqual([best.kids.map((c) => c.textContent), best.style["--w"], next.style["--w"]], [["2", "300", "6.00"], "25%", "100%"]);
  assert.deepEqual(page.all("dp-trade").slice(0, 3).map((x) => x.className), ["dp-trade", "dp-trade down", "dp-trade up"]);
  // The same moment again asks nothing.
  r.at(100);
  assert.equal(asked.length, 1);
});

test("the ask side is the mirror of the bid side, each number in the column made for it", async () => {
  const r = replay();
  r.at(100);
  await go("let", { book: { at: OPEN + 100, bids: [[6, 12_300, 2]], asks: [[6.02, 45_600, 7]] } });
  const rows = (cls) => page.all(cls)[0].all("dp-row").slice(0, 2).map((x) => x.kids.map((c) => `${c.className} ${c.textContent}`));
  assert.deepEqual(rows("bids"), [["n #", "size Size", "price Bid"], ["n 2", "size 12,300", "price 6.00"]]);
  assert.deepEqual(rows("asks"), [["price Ask", "size Size", "n #"], ["price 6.02", "size 45,600", "n 7"]]);
  // The wide column in the middle of each side is the one for the sizes, and nothing moves them out of it.
  const css = readFileSync(new URL("../../app/screens/css/jz.css", import.meta.url), "utf8");
  assert.match(css, /^\.dp-row \{ display: grid; grid-template-columns: 3ch minmax\(0, 1fr\) minmax\(7ch, auto\);/m);
  assert.match(css, /^\.asks \.dp-row \{ grid-template-columns: minmax\(7ch, auto\) minmax\(0, 1fr\) 3ch;/m);
  assert.doesNotMatch(css, /^\.(asks|bids|dp-row)[^{]*\{[^}]*\border:/m);
  // A trade without a side is grey, as the tape's tip says.
  assert.match(css, /^\.dp-trade \{[^}]*color: var\(--muted\);/m);
});

test("a side without orders, or a whole book without any, says so", async () => {
  const r = replay();
  const note = async (s, bids, asks) => {
    r.at(s);
    await go("let", { book: { at: OPEN + s, bids, asks } });
    return r.seen().note;
  };
  assert.equal(await note(10, [[5, 100, 1]], []), "Orders on one side only");
  assert.equal(await note(11, [], [[5, 100, 1]]), "Orders on one side only");
  assert.equal(await note(12, [], []), "No orders");
});

test("going back takes later orders and trades off at once, before any answer", async () => {
  const r = replay();
  r.at(100);
  await go();
  r.at(70);
  assert.deepEqual(r.seen().bids, []);
  assert.equal(r.seen().times[0], "04:01:09");
  await go();
  assert.deepEqual([r.seen().bids[0], asked.at(-1).to], ["5.70", OPEN + 70]);
  r.at(0);
  assert.deepEqual([r.seen().bids, r.seen().times], [[], []]);
});

test("an answer that comes after the replay went back is dropped", async () => {
  const r = replay();
  r.at(100);
  r.at(10);
  assert.equal(asked.length, 1);
  await go();
  r.check();
  assert.deepEqual([r.seen().bids, asked.length, asked[1].to], [[], 2, OPEN + 10]);
  await go();
  assert.equal(r.seen().bids[0], "5.10");
});

test("a fast replay shows the latest there is and never queues", async () => {
  const r = replay();
  r.at(10);
  for (let s = 370; s <= 3610; s += 360) r.at(s);
  assert.equal(asked.length, 1);
  await go();
  // The first answer is of a moment already past: it may show, and the next question skips to now.
  assert.deepEqual([r.seen().bids[0], asked.length, asked[1].to], ["5.10", 2, OPEN + 3610]);
  await go();
  assert.deepEqual([r.seen().bids[0], asked.length], ["41.10", 2]);
  r.check();
});

test("another stock starts empty, and an answer for the one before is dropped", async () => {
  const r = replay();
  r.at(100);
  await go();
  r.at(120);
  r.lead.market = marketOf("HIST:ABCD.20240703");
  r.at(120);
  assert.deepEqual([r.seen().bids, r.seen().times], [[], []]);
  await go();
  assert.deepEqual([r.seen().bids, asked.at(-1).symbol], [[], "HIST:ABCD.20240703"]);
  await go();
  assert.equal(r.seen().bids[0], "6.20");
});

test("a halt says so only from the second it starts, and the book goes on", async () => {
  const r = replay();
  const note = async (s) => {
    r.at(s);
    await go();
    return r.seen().note;
  };
  assert.equal(await note(199), "Spread 0.02");
  assert.equal(await note(200), "Halted: volatility. Orders can still come and go.");
  assert.equal(await note(300), "Spread 0.02");
});

test("one button hides both and it is remembered; without a recorded book there is no button", async () => {
  const r = replay();
  r.at(50);
  await go();
  const state = () => [page.classList.contains("hidden"), r.button.classList.contains("hidden"), r.button.classList.contains("on")];
  assert.deepEqual(state(), [false, false, true]);
  r.panel.toggle();
  r.at(60);
  assert.deepEqual([state(), r.app.settings.depth, r.app.saved, asked.length], [[true, false, false], false, 1, 1]);
  // Nothing is left in the hidden rows: the replay may go back before they are shown again.
  assert.deepEqual([r.seen().bids, r.seen().asks, r.seen().times, r.seen().note], [[], [], [], ""]);
  r.panel.toggle();
  r.at(60);
  assert.deepEqual([state(), r.seen().bids, asked.at(-1).to], [[false, false, true], [], OPEN + 60]);
  for (const other of ["HIST:WXYZ.20240705", "BINANCE:BTCUSDT"]) {
    r.lead.market = marketOf(other);
    r.at(60);
    assert.deepEqual(state().slice(0, 2), [true, true], other);
  }
  r.panel.follow(undefined);
  assert.deepEqual(state().slice(0, 2), [true, true]);
});

test("a linked chart's stock is shown at the replay's moment when that chart is the active one", async () => {
  const r = replay();
  r.app.active = { run: "r1", moment: OPEN + 999, market: marketOf("HIST:ABCD.20240703") };
  r.at(30);
  assert.deepEqual(asked.map((q) => [q.symbol, q.to]), [["HIST:ABCD.20240703", OPEN + 30]]);
  r.app.active.run = "another";
  r.at(30);
  await go();
  assert.equal(asked.at(-1).symbol, "HIST:WXYZ.20240703");
});

test("a moment on another day asks nothing and shows nothing", async () => {
  const r = replay();
  r.at(57600);
  await go();
  assert.equal(r.seen().times[0], "19:59:59");
  for (const later of [57601, 2 * 86400 + 60, -60]) {
    r.lead.moment = OPEN + later;
    r.panel.follow(r.lead);
    assert.deepEqual([r.seen().bids, r.seen().times, r.seen().note, asked.length], [[], [], "", 1], String(later));
  }
  // An answer that was on its way when the day ended is dropped, and coming back asks again.
  r.at(100);
  r.lead.moment = OPEN + 90000;
  r.panel.follow(r.lead);
  await go();
  assert.deepEqual([r.seen().bids, asked.length], [[], 2]);
  r.at(100);
  await go();
  assert.deepEqual([r.seen().bids[0], asked.length], ["6.00", 3]);
});

test("a book that can't be read says why and shows nothing old", async () => {
  const r = replay();
  r.at(50);
  await go();
  r.at(51);
  await go("fail");
  assert.deepEqual([r.seen().bids, r.seen().times, r.seen().note], [[], [], "The Level 2 file can't be read"]);
  assert.equal(asked.length, 2); // not asked over and over
  r.at(52);
  await go();
  assert.equal(r.seen().note, "Spread 0.02");
});

test("prices keep their fractions of a cent and big sizes stay short", () => {
  const m = { decimals: 2 };
  assert.deepEqual([4.3, 0.4311, 5.015, 6.02 - 6].map((v) => priceText(m, v)), ["4.30", "0.4311", "5.0150", "0.02"]);
  assert.deepEqual([100, 12_300, 3_000_000].map(sizeText), ["100", "12,300", "3.00M"]);
});
