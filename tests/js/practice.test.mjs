// The paper trading rules (app/screens/js/practice.js) on their own.
//   node --test tests/js/practice.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { addExits, book, closeOut, dropStrayExits, hitPrice, play, rewind, tryOrders } from "../../app/screens/js/practice.js";

const NQ = "HIST:NQ";
const away = (from, dist) => from + dist;
const account = (last = { at: 0, price: 100, contract: "A" }) => ({
  initial: 100000, cash: 100000, feePct: 0, feeContract: 0, positions: {}, orders: [], history: [], last: { [NQ]: { run: "r1", ...last } },
});
const bar = (start, open, high, low, close, size = 60) => ({ start, end: start + size, open, high, low, close });
const enter = (acct, side, qty, price, at, sl, tp) => {
  book(acct, { symbol: NQ, side, qty, price, time: at * 1000, point: 20 });
  addExits(acct, { symbol: NQ, side, qty, sl, tp }, price, away, { since: at, from: price });
};
const later = (acct, bars, more = {}) => play(acct, NQ, bars, { point: 20, away, contractAt: () => "A", ...more });
const qty = (acct) => acct.positions[NQ]?.qty ?? 0;
const fills = (acct) => acct.history.map((h) => [h.note, h.side, h.qty, h.price]).reverse();

test("a bar that touches both stop and target counts as the loss, once", () => {
  const a = account();
  enter(a, "buy", 1, 100, 0, 2, 2);
  later(a, [bar(0, 100, 110, 90, 105)]);
  assert.deepEqual(fills(a).slice(1), [["stop loss", "sell", 1, 98]]);
  assert.deepEqual([qty(a), a.orders.length, a.cash], [0, 0, 100000 - 40]);
});

test("stop and target of a waiting entry do nothing until it fills", () => {
  const a = account();
  a.orders.push({ id: "e", symbol: NQ, side: "buy", type: "limit", price: 50, qty: 1, sl: 5, tp: 10, since: 0, from: 100 });
  later(a, [bar(0, 100, 130, 60, 120), bar(60, 120, 121, 119, 120)]);
  assert.deepEqual([fills(a), a.orders.length], [[], 1]);
  later(a, [bar(120, 60, 61, 48, 52)]);
  assert.deepEqual(fills(a), [["limit order", "buy", 1, 50]]);
  assert.deepEqual(a.orders.map((o) => [o.type, o.price, o.side]), [["stop", 45, "sell"], ["limit", 60, "sell"]]);
});

test("in the entry's own bar only the way from the fill to the close counts", () => {
  const stop = (close) => {
    const a = account();
    a.orders.push({ id: "e", symbol: NQ, side: "buy", type: "stop", price: 105, qty: 1, sl: 5, since: 0, from: 100 });
    later(a, [bar(0, 100, 106, 90, close)]);
    return fills(a);
  };
  assert.deepEqual(stop(104), [["stop order", "buy", 1, 105]]); // the low came before the entry, for all we know
  assert.deepEqual(stop(95), [["stop order", "buy", 1, 105], ["stop loss", "sell", 1, 100]]);
});

test("a price from before an order was placed never fills it", () => {
  const a = account({ at: 1800, price: 100, contract: "A" });
  enter(a, "buy", 1, 100, 1800, 10, 10);
  // An hour that ran to 60 and 140 before the order, and closed near it.
  later(a, [bar(0, 60, 140, 60, 101, 3600)]);
  assert.deepEqual([fills(a).length, qty(a)], [1, 1]);
  later(a, [bar(3600, 101, 102, 80, 85, 3600)]);
  assert.deepEqual(fills(a)[1], ["stop loss", "sell", 1, 90]);
});

test("bars already seen are not tested again after stepping back", () => {
  const a = account({ at: 600, price: 100, contract: "A" });
  enter(a, "buy", 1, 100, 600, 5);
  later(a, [bar(480, 80, 80, 70, 80), bar(540, 80, 101, 60, 100)]);
  assert.equal(qty(a), 1);
});

test("a contract change ends the trade at the old contract's last price", () => {
  const a = account(), rolls = [];
  enter(a, "buy", 2, 100, 0, 50, 50);
  a.orders.push({ id: "w", symbol: NQ, side: "buy", type: "limit", price: 90, qty: 1, since: 0, from: 100 });
  later(a, [bar(0, 100, 103, 99, 102), bar(60, 375, 380, 370, 378)], { contractAt: (t) => (t < 60 ? "A" : "B"), onRoll: (x, y) => rolls.push(x + y) });
  assert.deepEqual(fills(a)[1], ["contract change", "sell", 2, 102]);
  assert.deepEqual([qty(a), a.orders.length, rolls, a.last[NQ].contract], [0, 0, ["AB"], "B"]);
});

test("stepping back over a contract change makes no profit out of the jump", () => {
  for (const [side, made] of [["buy", 3 * 20], ["sell", -3 * 20]]) {
    const a = account({ at: 600, price: 200, contract: "B" }), rolls = [];
    enter(a, side, 1, 200, 600);
    later(a, [bar(600, 200, 204, 199, 203)], { contractAt: () => "B" });
    rewind(a, NQ, { at: 300, price: 100, contract: "A" }, { point: 20, onRoll: (...x) => rolls.push(x) });
    later(a, [bar(300, 100, 101, 99, 100), bar(600, 200, 204, 199, 203)], { contractAt: (t) => (t < 600 ? "A" : "B") });
    assert.deepEqual([qty(a), a.cash, rolls], [0, 100000 + made, [["B", "A"]]]);
  }
});

test("stepping back within a contract keeps the trade", () => {
  const a = account({ at: 600, price: 200, contract: "A" });
  enter(a, "buy", 1, 200, 600, 5);
  rewind(a, NQ, { at: 300, price: 190, contract: "A" }, { point: 20 });
  assert.deepEqual([qty(a), a.orders.length, a.last[NQ].at, a.last[NQ].price], [1, 1, 300, 190]);
});

test("getting flat or smaller by hand takes the exits along", () => {
  const a = account();
  enter(a, "buy", 3, 100, 0, 5, 5);
  book(a, { symbol: NQ, side: "sell", qty: 1, price: 101, time: 0, point: 20 });
  assert.deepEqual(a.orders.map((o) => o.qty), [2, 2]);
  book(a, { symbol: NQ, side: "sell", qty: 2, price: 101, time: 0, point: 20 });
  assert.equal(a.orders.length, 0);
  // Selling more than is held turns the position: only the new side's exits stay.
  enter(a, "buy", 1, 100, 0, 5);
  enter(a, "sell", 3, 100, 0, 7);
  assert.deepEqual([qty(a), a.orders.map((o) => [o.side, o.price, o.qty])], [-2, [["buy", 107, 2]]]);
});

test("exits saved by the older version wait for their entry, and leftovers don't act on a new trade", () => {
  const old = () => ({ ...account(), orders: [
    { id: "o1", symbol: NQ, side: "buy", type: "limit", price: 90, qty: 1 },
    { id: "o1s", symbol: NQ, side: "sell", type: "stop", price: 85, qty: 1, oco: "x", note: "stop loss" },
    { id: "o1t", symbol: NQ, side: "sell", type: "limit", price: 95, qty: 1, oco: "x", note: "take profit" },
  ] });
  const tick = (a, px) => tryOrders(a, NQ, (o) => (hitPrice(o, { open: px, high: px, low: px }) == null ? null : px), (o, at) => book(a, { symbol: NQ, side: o.side, qty: o.qty, price: at, time: 0, note: o.note || "", point: 20 }));
  const a = old();
  tick(a, 100);
  assert.equal(qty(a), 0);
  tick(a, 90);
  assert.equal(qty(a), 1);
  tick(a, 96);
  assert.deepEqual([qty(a), a.orders.length], [0, 0]);
  const b = old();
  b.orders.shift();
  dropStrayExits(b, NQ);
  assert.equal(b.orders.length, 0);
});

test("closing out uses the last price seen", () => {
  const a = account({ at: 300, price: 111, contract: "A" });
  enter(a, "sell", 1, 100, 0, 50);
  closeOut(a, NQ, { point: 20, note: "new replay" });
  assert.deepEqual([fills(a)[1], a.history[0].time, a.orders.length], [["new replay", "buy", 1, 111], 300000, 0]);
});

test("closing out at a guessed price says so, and a minute's own close isn't one", () => {
  for (const [secs, note] of [[30, "new replay, estimated"], [60, "new replay"]]) {
    const a = account(), second = { ...bar(secs - 1, 100, 101, 100, 101, 1), guess: true };
    enter(a, "buy", 1, 100, 0);
    later(a, [second]);
    closeOut(a, NQ, { point: 20, note: "new replay" });
    assert.equal(a.history[0].note, note);
  }
});

// ---- random orders, against rules that must always hold
test("random trading never uses an earlier price, flips on an exit, or leaves one behind", () => {
  let seed = 7;
  const rnd = () => ((seed = (seed * 48271) % 2147483647) / 2147483647);
  const pick = (list) => list[Math.floor(rnd() * list.length)];
  let filled = 0;
  for (let round = 0; round < 400; round++) {
    // A walk of 1-minute bars, a contract change halfway.
    const bars = [];
    let px = 1000;
    for (let i = 0; i < 300; i++) {
      if (i === 150) px += 200;
      const o = px, c = o + Math.round((rnd() - 0.5) * 16);
      bars.push(bar(i * 60, o, Math.max(o, c) + Math.round(rnd() * 6), Math.min(o, c) - Math.round(rnd() * 6), c));
      px = c;
    }
    const contractAt = (t) => (t < 150 * 60 ? "A" : "B");
    const a = account({ at: 60, price: bars[0].close, contract: "A" });
    const placed = new Map();
    let i = 1; // bars finished so far
    while (i < bars.length) {
      const now = i * 60, cur = bars[i - 1].close;
      if (rnd() < 0.4) {
        const side = pick(["buy", "sell"]), n = 1 + Math.floor(rnd() * 3), sl = pick([0, 5, 12]), tp = pick([0, 6, 15]), type = pick(["market", "limit", "stop"]);
        a.last[NQ] = { ...a.last[NQ], at: now, price: cur, contract: contractAt(now - 1) };
        if (type === "market") enter(a, side, n, cur, now, sl, tp);
        else a.orders.push({ id: `e${round}-${i}`, symbol: NQ, side, type, price: cur + pick([-20, -8, 8, 20]), qty: n, sl, tp, since: now, from: cur });
      }
      for (const o of a.orders) if (!placed.has(o)) placed.set(o, now);
      const before = new Map(a.orders.map((o) => [o, o.since]));
      const wide = pick([1, 1, 1, 5, 15, 60]);
      const next = Math.min(bars.length, wide === 1 ? i + 1 : Math.ceil((i + 1) / wide) * wide);
      // One larger candle that may have begun before the order, or its 1-minute bars.
      const from = Math.floor((next - 1) / wide) * wide;
      const whole = wide > 1 && rnd() < 0.5 && !(from < 150 && next > 150);
      const part = bars.slice(from, next);
      const path = whole
        ? [{ start: from * 60, end: next * 60, open: part[0].open, high: Math.max(...part.map((b) => b.high)), low: Math.min(...part.map((b) => b.low)), close: part.at(-1).close }]
        : bars.slice(i, next);
      const lows = Math.min(cur, ...bars.slice(i, next).map((b) => b.low)), highs = Math.max(cur, ...bars.slice(i, next).map((b) => b.high));
      let held = qty(a);
      play(a, NQ, path, {
        point: 20, away, contractAt,
        onFill(t) {
          filled++;
          const now = held + (t.side === "buy" ? t.qty : -t.qty);
          const seen = whole && [...before.values()].some((s) => s <= path[0].start) ? [path[0].low, path[0].high] : [lows, highs];
          assert.ok(t.price >= Math.min(lows, seen[0]) && t.price <= Math.max(highs, seen[1]), `${t.note} at ${t.price} outside ${lows}..${highs}`);
          if (["stop loss", "take profit", "contract change"].includes(t.note)) assert.ok(Math.abs(now) < Math.abs(held) && now * held >= 0, `${t.note} turned ${held} into ${now}`);
          held = now;
        },
      });
      const exits = a.orders.filter((o) => /stop loss|take profit/.test(o.note || ""));
      const size = qty(a);
      if (!size) assert.equal(exits.length, 0, "an exit is left without a position");
      for (const x of exits) assert.ok(x.qty <= Math.abs(size) && (x.side === "sell") === size > 0);
      if (path.some((b) => b.start >= 150 * 60) && i < 150) assert.deepEqual([size, a.orders.length], [0, 0], "a trade crossed the contract change");
      i = next;
    }
    // Cash is what the trades made: nothing appears or gets lost.
    const open = qty(a) * ((a.last[NQ].price ?? 0) - (a.positions[NQ]?.avg ?? 0)) * 20;
    assert.ok(Number.isFinite(a.cash + open));
  }
  assert.ok(filled > 3000, `${filled} fills`);
});

// A minute split into the prices inside it, 10 seconds each here.
const parts = (start, ...px) => px.map((p, i) => ({ start: start + 10 * i, end: start + 10 * (i + 1), open: i ? px[i - 1] : p, high: Math.max(p, i ? px[i - 1] : p), low: Math.min(p, i ? px[i - 1] : p), close: p, guess: true }));

test("with the prices inside a minute, the exit it reaches first is the one that fills", () => {
  const minute = bar(0, 100, 110, 90, 105);
  for (const [path, note, price] of [[[100, 110, 90, 95, 100, 105], "take profit, estimated", 102], [[100, 90, 110, 100, 100, 105], "stop loss, estimated", 98]]) {
    const a = account();
    enter(a, "buy", 1, 100, 0, 2, 2);
    later(a, [minute], { inside: () => parts(0, ...path) });
    assert.deepEqual([fills(a).slice(1), a.orders.length, qty(a)], [[[note, "sell", 1, price]], 0, 0]);
    assert.equal(a.history[0].time, 20000);
  }
});

test("a minute is only looked into when an order needs it", () => {
  const a = account();
  let asked = 0;
  const inside = (b) => (asked++, parts(b.start, 100, 101, 99, 100, 100, 100));
  enter(a, "buy", 1, 100, 0, 5, 5);
  later(a, [bar(0, 100, 101, 99, 100), bar(60, 100, 104, 96, 100)], { inside });
  assert.deepEqual([asked, a.orders.length], [0, 2]);
});

test("stepping over minutes and playing through them fill the same", () => {
  let seed = 11;
  const rnd = () => (seed = (seed * 48271) % 2147483647) / 2147483647;
  for (let round = 0; round < 400; round++) {
    const secs = [];
    let px = 100;
    for (let i = 0; i < 48; i++) {
      const open = px;
      px += Math.round(rnd() * 6 - 3);
      secs.push({ start: 10 * i, end: 10 * (i + 1), open, high: Math.max(open, px), low: Math.min(open, px), close: px });
    }
    const whole = (k) => {
      const s = secs.slice(6 * k, 6 * k + 6);
      return { start: 60 * k, end: 60 * k + 60, open: s[0].open, high: Math.max(...s.map((x) => x.high)), low: Math.min(...s.map((x) => x.low)), close: s[5].close };
    };
    const inside = (b) => secs.filter((s) => s.start >= b.start && s.end <= b.end);
    const start = () => {
      const a = account();
      a.orders.push({ id: "e", symbol: NQ, side: round % 2 ? "buy" : "sell", type: round % 3 ? "limit" : "stop", price: 100 + (round % 7) - 3, qty: 1, sl: 2 + (round % 3), tp: 2 + (round % 4), since: 0, from: 100 });
      return a;
    };
    const stepped = start(), played = start(), mixed = start();
    for (let k = 0; k < 8; k++) later(stepped, [whole(k)], { inside });
    for (const s of secs) later(played, [s], { inside });
    later(mixed, [whole(0), whole(1), ...secs.slice(12, 15)], { inside });
    later(mixed, [...secs.slice(15, 18), ...[3, 4, 5, 6, 7].map(whole)], { inside });
    const seen = (a) => [a.history.map((h) => [h.note, h.side, h.price, h.time]), a.positions, a.cash, a.orders.map((o) => [o.type, o.price, o.qty])];
    assert.deepEqual(seen(played), seen(stepped), `round ${round}`);
    assert.deepEqual(seen(mixed), seen(stepped), `round ${round}, mixed`);
  }
});

test("prices that must load first: the trades go on where they stopped", async () => {
  const a = account();
  let ready = false;
  const inside = () => {
    if (ready) return parts(0, 100, 110, 90, 95, 100, 105);
    ready = true;
    return Promise.resolve();
  };
  enter(a, "buy", 1, 100, 0, 2, 2);
  await later(a, [bar(0, 100, 110, 90, 105), bar(60, 105, 106, 104, 105)], { inside });
  assert.deepEqual([fills(a).slice(1), a.last[NQ].at], [[["take profit, estimated", "sell", 1, 102]], 120]);
});

test("a market order sent while halted fills at the first price after it", () => {
  // Halted from 90 to 390 at 100: no bars until it trades again at 130.
  const back = bar(390, 130, 131, 128, 129, 1), next = bar(391, 129, 129, 120, 121, 1);
  const waiting = (side, note) => ({ id: note ?? "m", symbol: NQ, side, type: "market", price: 100, qty: 1, note, since: 200, from: 100 });
  const a = account({ at: 200, price: 100, contract: "A" });
  a.orders.push({ ...waiting("buy"), sl: 5, tp: 5 });
  later(a, [bar(89, 100, 100, 100, 100, 1)]);
  assert.deepEqual(fills(a), []);
  later(a, [back, next]);
  assert.deepEqual(fills(a), [["market order", "buy", 1, 130], ["stop loss", "sell", 1, 125]]);
  assert.deepEqual([qty(a), a.orders], [0, []]);
  // Closing waits as well, past a stop that opens below its price; only one of them fills.
  const b = account();
  enter(b, "buy", 1, 100, 0, 5, 50);
  b.orders.push(waiting("sell", "closed"));
  b.last[NQ].at = 200;
  for (const o of b.orders) o.since = 200;
  later(b, [bar(390, 80, 81, 79, 80, 1), next]);
  assert.deepEqual([fills(b).slice(1), qty(b), b.orders.length], [[["stop loss", "sell", 1, 80]], 0, 0]);
});
