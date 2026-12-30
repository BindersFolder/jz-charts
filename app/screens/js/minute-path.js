// Prices inside a minute that was only recorded whole. Pure, so tests/js/minute-path.test.mjs runs it as it is.

/**
 * A made-up but repeatable way through a minute that has no recorded seconds. It starts at the open,
 * touches the real high and low, never passes them, and ends at the close. Whether the high or the
 * low comes first is a coin toss, so the order gives nothing away.
 */
export function guessSeconds(m, bar) {
  let seed = (bar.time ^ (m.id.charCodeAt(0) * 65537 + m.id.charCodeAt(1) * 257)) >>> 0;
  const rnd = () => {
    seed = (seed + 0x6d2b79f5) >>> 0;
    let x = Math.imul(seed ^ (seed >>> 15), seed | 1);
    x ^= x + Math.imul(x ^ (x >>> 7), x | 61);
    return ((x ^ (x >>> 14)) >>> 0) / 4294967296;
  };
  const { open, high, low, close, volume = 0 } = bar;
  const onTick = (v) => Number((Math.min(high, Math.max(low, Math.round(v / m.tick) * m.tick))).toFixed(m.decimals));
  const ends = rnd() < 0.5 ? [high, low] : [low, high];
  const first = 4 + Math.floor(rnd() * 26), second = first + 4 + Math.floor(rnd() * (52 - first));
  const stops = [[-1, open], [first, ends[0]], [second, ends[1]], [59, close]];
  const at = [];
  for (let k = 1; k < stops.length; k++) {
    const [s0, p0] = stops[k - 1], [s1, p1] = stops[k], n = s1 - s0;
    const walk = [0];
    for (let i = 1; i <= n; i++) walk.push(walk[i - 1] + rnd() + rnd() - 1);
    for (let i = 1; i < n; i++) at.push(onTick(p0 + ((p1 - p0) * i) / n + (high - low) * 0.12 * (walk[i] - (walk[n] * i) / n)));
    at.push(p1);
  }
  const share = at.map(() => 0.3 + rnd()), sum = share.reduce((x, y) => x + y, 0);
  let was = open, dealt = 0, part = 0;
  return at.map((p, i) => {
    part += share[i];
    const upTo = i === 59 ? volume : Math.floor((volume * part) / sum);
    const s = { time: bar.time + i, open: was, high: Math.max(was, p), low: Math.min(was, p), close: p, volume: upTo - dealt, guess: true };
    dealt = upTo;
    was = p;
    return s;
  });
}
