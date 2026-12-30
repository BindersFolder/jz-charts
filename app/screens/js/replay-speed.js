// How a replay of recorded days plays. Pure, so tests/js/replay-speed.test.mjs runs it as it is.

/** How fast time can run while candles move: seconds of the day for each real one. */
const LIVE_SPEEDS = [1, 2, 5, 10, 30, 60, 120, 300, 600, 1800, 3600];
/** Times a second that the clock moves on while it plays. */
export const FRAMES = 10;

/** Candles move as they form unless the person switched that off: a saved state without the switch has it on. */
export const candlesMove = (settings) => settings?.liveCandles !== false;

/** The speeds for candles of this many seconds. A faster one would put down whole candles again. */
export const liveSpeeds = (candle) => LIVE_SPEEDS.filter((s) => s === 1 || (candle * FRAMES) / s >= FRAMES);

/** The speed picked for these candles, or the nearest one still offered; about 10 seconds a candle when none was. */
export function liveSpeed(picked, candle) {
  const goal = picked > 0 ? picked : candle / FRAMES, off = (s) => Math.abs(Math.log(s / goal));
  return liveSpeeds(candle).reduce((a, b) => (off(b) < off(a) ? b : a));
}
