// Whether candles move in a replay, and how fast (app/screens/js/replay-speed.js).
//   node --test tests/js/replay-speed.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { FRAMES, candlesMove, liveSpeed, liveSpeeds } from "../../app/screens/js/replay-speed.js";

const SIZES = [1, 5, 10, 15, 30, 60, 120, 180, 300, 900, 1800, 3600, 14400, 86400, 604800];

test("candles move from the start, in a new state and in one saved before the switch", () => {
  for (const settings of [undefined, {}, { theme: "dark", bars: 3000 }, { liveCandles: true }]) assert.equal(candlesMove(settings), true);
  assert.equal(candlesMove({ liveCandles: false }), false);
});

test("at every speed offered a candle takes ten steps or more", () => {
  for (const candle of SIZES)
    for (const speed of liveSpeeds(candle)) if (speed > 1) assert.ok((candle / speed) * FRAMES >= 10, `${candle}s at ${speed}x`);
  assert.deepEqual(liveSpeeds(60), [1, 2, 5, 10, 30, 60]);
  assert.deepEqual(liveSpeeds(5), [1, 2, 5]);
  assert.equal(liveSpeeds(86400).at(-1), 3600);
});

test("it starts at about ten seconds a candle", () => {
  assert.deepEqual([60, 300, 900, 3600, 86400].map((s) => liveSpeed(undefined, s)), [5, 30, 120, 300, 3600]);
  for (const s of SIZES) assert.ok(liveSpeeds(s).includes(liveSpeed(undefined, s)));
});

test("a saved speed stays, and one too fast to see comes down to the fastest offered", () => {
  assert.equal(liveSpeed(1, 60), 1);
  assert.equal(liveSpeed(30, 60), 30);
  for (const s of [120, 600, 3600]) assert.equal(liveSpeed(s, 60), 60);
});
