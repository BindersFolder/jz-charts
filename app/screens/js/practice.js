// Paper trading rules: fills, stops, targets and what a replay may do with them. Nothing here
// touches the screen or loads data, so tests/js/practice.test.mjs runs it as it is.

let made = 0;
export const newId = () => `o${Date.now()}-${made++}`;
// "closed" is a Close that waits for a halt to end.
const isExit = (o) => ["stop loss", "take profit", "closed"].includes(o.note);
const held = (acct, symbol) => acct.positions[symbol]?.qty ?? 0;
/** An exit only ever closes: without a position on its other side it waits. */
const canFill = (acct, o) => !isExit(o) || Math.sign(held(acct, o.symbol)) === (o.side === "sell" ? 1 : -1);

/** Exits left from an earlier trade must not act on a new one, unless an entry is still waiting. */
export function dropStrayExits(acct, symbol) {
  if (held(acct, symbol) || acct.orders.some((o) => o.symbol === symbol && !isExit(o))) return;
  acct.orders = acct.orders.filter((o) => o.symbol !== symbol);
}
export const hasTrades = (acct, symbol) => !!acct.positions[symbol] || acct.orders.some((o) => o.symbol === symbol);

/**
 * Books a trade. `point` is a futures point's dollar value: contracts pay a fee each and take no
 * cash. Exits left without a position go, and the rest shrink with it.
 */
export function book(acct, { symbol, side, qty, price, time, note = "", point }) {
  const signed = side === "buy" ? qty : -qty;
  const pos = acct.positions[symbol] || { qty: 0, avg: 0 };
  const fee = point ? qty * (acct.feeContract ?? 2.25) : Math.abs(qty * price) * (acct.feePct / 100);
  let realized = 0;
  if (pos.qty !== 0 && Math.sign(pos.qty) !== Math.sign(signed)) {
    const closing = Math.sign(signed) * Math.min(Math.abs(signed), Math.abs(pos.qty));
    realized = -closing * (price - pos.avg) * (point || 1);
  }
  const now = pos.qty + signed;
  if (now === 0) delete acct.positions[symbol];
  else if (pos.qty === 0 || Math.sign(now) !== Math.sign(pos.qty)) acct.positions[symbol] = { qty: now, avg: price };
  else if (Math.sign(signed) === Math.sign(pos.qty)) acct.positions[symbol] = { qty: now, avg: (pos.qty * pos.avg + signed * price) / now };
  else acct.positions[symbol] = { qty: now, avg: pos.avg };
  acct.cash += (point ? realized : -signed * price) - fee;
  acct.history = [{ time, symbol, side, qty, price, fee, realized: realized - fee, note }, ...acct.history].slice(0, 500);

  acct.orders = acct.orders.filter((o) => o.symbol !== symbol || !isExit(o) || (now !== 0 && canFill(acct, o)));
  for (const o of acct.orders) if (o.symbol === symbol && isExit(o)) o.qty = Math.min(o.qty, Math.abs(now));
}

/**
 * Adds the stop loss and take profit an entry asked for (`sl` and `tp`, as distances) once it has
 * filled at `price`. An order that only closed a trade gets none.
 */
export function addExits(acct, { symbol, side, qty, sl, tp }, price, away, more = {}) {
  const now = held(acct, symbol), dir = side === "buy" ? 1 : -1;
  if (Math.sign(now) !== dir) return [];
  const oco = sl > 0 && tp > 0 ? newId() : null;
  const exit = (type, dist, note) => ({ id: newId(), symbol, side: dir > 0 ? "sell" : "buy", type, price: away(price, dist), qty: Math.min(qty, Math.abs(now)), oco, note, ...more });
  // The stop comes first, so a bar that touches both counts as the loss.
  const made = [...(sl > 0 ? [exit("stop", -dir * sl, "stop loss")] : []), ...(tp > 0 ? [exit("limit", dir * tp, "take profit")] : [])];
  acct.orders.push(...made);
  return made;
}

/**
 * Where an order fills inside a bar, or null. A bar that opens past its price fills at the open, and
 * so does a market order that waited for a halt to end.
 */
export function hitPrice(o, bar) {
  if (o.type === "market") return bar.open;
  const rising = (o.type === "stop") === (o.side === "buy");
  if (rising) return bar.high >= o.price ? Math.max(o.price, bar.open) : null;
  return bar.low <= o.price ? Math.min(o.price, bar.open) : null;
}

/** Tries a market's orders in the order they were placed. `priceOf` says where each one fills, or null. */
export function tryOrders(acct, symbol, priceOf, filled) {
  for (const o of [...acct.orders]) {
    // A fill can cancel orders further down the list.
    if (o.symbol !== symbol || !acct.orders.includes(o) || !canFill(acct, o)) continue;
    const price = priceOf(o);
    if (price == null) continue;
    acct.orders = acct.orders.filter((x) => x !== o && (!o.oco || x.oco !== o.oco));
    filled(o, price);
  }
}

// All that is sure of a bar an order joined halfway: it went from the price then to its close.
const known = (from, close) => ({ open: from, high: Math.max(from, close), low: Math.min(from, close), close });

/**
 * Plays a replay account's trades in one market through `bars`: those that finished since they were
 * last looked at, as `{ start, end, open, high, low, close }`. `acct.last[symbol]` remembers where
 * that was. Nothing fills at a price from before its order was placed, and nothing carries over a
 * contract change, because the jump there isn't a real move.
 *
 * ctx: `point`, `away(price, distance)`, `contractAt(time)`, `onFill(trade)`, `onRoll(from, to)`, and
 * `inside(bar)`: the seconds of a minute. An order that would fill in a minute, or was placed inside
 * it, goes by those, so it fills when the moving candle gets there. Returns a promise when they have
 * to be loaded first.
 */
export function play(acct, symbol, bars, ctx) {
  const last = acct.last[symbol];
  bars = [...bars];
  const trade = (t) => {
    book(acct, { symbol, point: ctx.point, ...t });
    ctx.onFill?.({ symbol, ...t });
  };
  let split = 0; // bars before this one are pieces of a minute already
  for (let i = 0; i < bars.length; i++) {
    const whole = bars[i];
    if (ctx.inside && i >= split && whole.end - whole.start > 1 && acct.orders.some((o) => o.symbol === symbol && whole.end > o.since && (whole.start < o.since || hitPrice(o, whole) != null))) {
      const parts = ctx.inside(whole);
      if (parts instanceof Promise) return parts.then(() => play(acct, symbol, bars.slice(i), ctx));
      bars.splice(i, 1, ...parts);
      split = i + parts.length;
    }
    const bar = bars[i];
    const contract = ctx.contractAt?.(bar.start);
    if (bar.end > last.at && contract !== last.contract) {
      if (hasTrades(acct, symbol)) {
        closeOut(acct, symbol, { point: ctx.point, note: "contract change", onFill: ctx.onFill });
        ctx.onRoll?.(last.contract, contract);
      }
      last.contract = contract;
    }
    const time = bar.end * 1000;
    const priceOf = (o) => {
      if (bar.end <= o.since) return null;
      const at = hitPrice(o, bar.start >= o.since ? bar : known(o.from, bar.close));
      Object.assign(o, { since: bar.end, from: bar.close });
      return at;
    };
    tryOrders(acct, symbol, priceOf, (o, price) => {
      const how = bar.guess ? ", estimated" : "";
      trade({ side: o.side, qty: o.qty, price, time, note: `${o.note || `${o.type} order`}${how}` });
      const exits = addExits(acct, o, price, ctx.away, { since: bar.end, from: bar.close });
      // The rest of the entry's own bar: only the way from the fill to the close is sure.
      for (const x of exits) {
        const at = acct.orders.includes(x) ? hitPrice(x, known(price, bar.close)) : null;
        if (at == null) continue;
        acct.orders = acct.orders.filter((y) => y !== x && (!x.oco || y.oco !== x.oco));
        trade({ side: x.side, qty: x.qty, price: at, time, note: x.note + how });
      }
    });
    // The last second of a guessed minute ends at the minute's real close.
    if (bar.end > last.at) Object.assign(last, { at: bar.end, price: bar.close, guess: !!bar.guess && bar.end % 60 > 0 });
  }
}

/**
 * The replay stepped back to `to`, `{ at, price, guess, contract }`. Nothing is tried again there. In
 * another contract the price is another one too, so a trade ends first, at the last price of its own.
 */
export function rewind(acct, symbol, to, ctx) {
  const last = acct.last[symbol];
  if (to.contract !== last.contract && hasTrades(acct, symbol)) {
    closeOut(acct, symbol, { point: ctx.point, note: "contract change", onFill: ctx.onFill });
    ctx.onRoll?.(last.contract, to.contract);
  }
  Object.assign(last, to);
}

/** Ends a market's trades at its last replayed price. */
export function closeOut(acct, symbol, { point, note, onFill }) {
  acct.orders = acct.orders.filter((o) => o.symbol !== symbol);
  const pos = acct.positions[symbol];
  if (!pos) return;
  const last = acct.last?.[symbol];
  const t = { symbol, side: pos.qty > 0 ? "sell" : "buy", qty: Math.abs(pos.qty), price: last?.price ?? pos.avg, time: last ? last.at * 1000 : Date.now(), note: last?.guess ? `${note}, estimated` : note };
  book(acct, { point, ...t });
  onFill?.(t);
}
