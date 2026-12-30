// The estimated way through a minute (app/screens/js/minute-path.js).
//   node --test tests/js/minute-path.test.mjs
import test from "node:test";
import assert from "node:assert/strict";
import { guessSeconds } from "../../app/screens/js/minute-path.js";

const NQ = { id: "NQ", tick: 0.25, decimals: 2 }, ZN = { id: "ZN", tick: 0.015625, decimals: 6 };
let seed = 7;
const rnd = () => (seed = (seed * 48271) % 2147483647) / 2147483647;
const minute = (m, i) => {
  const at = (n) => Number(((n + 1000) * m.tick).toFixed(m.decimals));
  const low = Math.floor(rnd() * 50), high = low + Math.floor(rnd() * 40), pick = () => at(low + Math.floor(rnd() * (high - low + 1)));
  return { time: 1655213400 + 60 * i, open: pick(), high: at(high), low: at(low), close: pick(), volume: Math.floor(rnd() * 5000) };
};

test("60 seconds that add up to the recorded minute, on its price steps", () => {
  for (const m of [NQ, ZN])
    for (let i = 0; i < 3000; i++) {
      const bar = minute(m, i), s = guessSeconds(m, bar);
      assert.equal(s.length, 60);
      assert.deepEqual(
        [s[0].open, Math.max(...s.map((x) => x.high)), Math.min(...s.map((x) => x.low)), s.at(-1).close, s.reduce((a, x) => a + x.volume, 0)],
        [bar.open, bar.high, bar.low, bar.close, bar.volume],
      );
      s.forEach((x, k) => {
        assert.equal(x.time, bar.time + k);
        assert.ok(x.guess && x.volume >= 0 && x.low <= x.open && x.low <= x.close && x.high >= x.open && x.high >= x.close);
        assert.equal(Number((Math.round(x.close / m.tick) * m.tick).toFixed(m.decimals)), x.close);
        if (k) assert.equal(x.open, s[k - 1].close);
      });
    }
});

test("the same minute always moves the same way, and each market its own", () => {
  const bar = minute(NQ, 1);
  assert.deepEqual(guessSeconds(NQ, bar), guessSeconds(NQ, { ...bar }));
  assert.notDeepEqual(guessSeconds(NQ, bar).map((x) => x.close), guessSeconds({ ...NQ, id: "ES" }, bar).map((x) => x.close));
});

test("high or low first is a coin toss that the close doesn't give away", () => {
  const count = { up: 0, down: 0 }, n = 4000;
  for (let i = 0; i < n; i++)
    for (const [k, close] of [["up", 109], ["down", 101]]) {
      const s = guessSeconds({ ...NQ, tick: 1, decimals: 0 }, { time: 1655213400 + 60 * i, open: 105, high: 110, low: 100, close, volume: 10 });
      if (s.findIndex((x) => x.high === 110) < s.findIndex((x) => x.low === 100)) count[k]++;
    }
  for (const k of ["up", "down"]) assert.ok(Math.abs(count[k] / n - 0.5) < 0.04, `${k}: ${count[k]} of ${n}`);
});
