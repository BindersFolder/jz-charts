// The engine's bridge into the original maths code (public/lib/*.js), run unchanged in QuickJS.
// This module is declared next to those files (as <public>/lib/__qt_host__.js) so "./indicators.js"
// is the one shared indicator registry, the same instance backtest.js and quant.js use.
//
// Every export takes JSON text (or plain strings/numbers) and returns JSON text made by
// JSON.stringify here, so numbers reach the HTTP answer exactly as Node would print them.
// Errors are thrown; the Rust side turns them into JsError with e.message.

import * as ind from "./indicators.js";
import * as bt from "./backtest.js";
import * as qn from "./quant.js";
import * as se from "./series.js";

const parse = (s) => (s === undefined || s === null ? undefined : JSON.parse(s));
const out = (v) => {
  const s = JSON.stringify(v);
  return s === undefined ? "null" : s;
};

// GET /api/indicators, exactly as server.js maps INDICATORS.
export function listIndicators() {
  return out(
    ind.INDICATORS.map((d) => ({
      id: d.id,
      name: d.name,
      inputs: (d.inputs || []).map(({ key, type, default: def, options }) => ({ key, type, default: def, ...(options ? { options } : {}) })),
      outputs: (d.outputs || []).map((o) => o.key),
    })),
  );
}

export function indicatorCount() {
  return out(ind.INDICATORS.length);
}

// server.js loadCustom: registerIndicator({ ...mod.default, id }). `ns` is the module namespace.
const CUSTOM_IDS = new Set();
export function registerCustom(ns, id) {
  ind.registerIndicator({ ...ns.default, id });
  CUSTOM_IDS.add(id);
  return "null";
}

// Not in the reference (a deleted file stays registered until restart there); here for callers
// that want it.
export function unregisterCustom(id) {
  const i = ind.INDICATORS.findIndex((d) => d.id === id);
  if (i >= 0) ind.INDICATORS.splice(i, 1);
  delete ind.BY_ID[id];
  CUSTOM_IDS.delete(id);
  return out(i >= 0);
}

// POST /api/backtest's answer: `head` is { symbol, tf, provider, bars, from, to } from the server;
// the rest is what server.js adds, in its order. backtest() and quantChecks() see the same objects.
export function backtestReply(headJ, candlesJ, strategyJ, subBarsJ, withEquity, withQuant) {
  const candles = JSON.parse(candlesJ);
  const strategy = JSON.parse(strategyJ);
  const subBars = subBarsJ === undefined || subBarsJ === null ? null : JSON.parse(subBarsJ);
  const r = bt.backtest(candles, strategy, { subBars });
  const q = withQuant ? qn.quantChecks(candles, strategy, { subBars }) : undefined;
  return out({
    ...JSON.parse(headJ),
    stats: r.stats,
    trades: r.trades,
    ...(withEquity ? { equity: r.equity } : {}),
    ...(q ? { quantChecks: quantShape(q) } : {}),
  });
}

const quantShape = (q) => ({
  passed: q.passed,
  total: q.gates.length,
  gates: q.gates.map(({ label, value, pass }) => ({ label, value, pass })),
  walkForward: q.walkForward,
  monteCarlo: q.monteCarlo,
});

// backtest() alone: { stats, trades, equity }.
export function backtest(candlesJ, strategyJ, subBarsJ) {
  const subBars = subBarsJ === undefined || subBarsJ === null ? null : JSON.parse(subBarsJ);
  const r = bt.backtest(JSON.parse(candlesJ), JSON.parse(strategyJ), { subBars });
  return out({ stats: r.stats, trades: r.trades, equity: r.equity });
}

// quantChecks() in the shape POST /api/backtest sends it.
export function quantChecks(candlesJ, strategyJ, subBarsJ) {
  const subBars = subBarsJ === undefined || subBarsJ === null ? null : JSON.parse(subBarsJ);
  return out(quantShape(qn.quantChecks(JSON.parse(candlesJ), JSON.parse(strategyJ), { subBars })));
}

// One symbol of POST /api/scan, as server.js computes it (its try/catch included). `symbolJ` is the
// symbol exactly as the request sent it, as JSON.
export function scanEval(symbolJ, candlesJ, indicatorsJ, rulesJ) {
  const symbol = JSON.parse(symbolJ);
  try {
    const candles = JSON.parse(candlesJ);
    const make = bt.conditionFn(candles, JSON.parse(indicatorsJ) || {});
    const i = candles.length - 1;
    const passes = JSON.parse(rulesJ).map((r) => make(r)(i));
    return out({ symbol, pass: passes.every(Boolean), passes, close: candles[i].close });
  } catch (e) {
    return out({ symbol, error: e.message });
  }
}

// alerts.js evaluateOnce, for one alert: conditionFn(bars, a.indicators), every (or any) condition
// at bar `index`. Throws what conditionFn throws (unknown operand, unknown operator).
export function conditionCheck(candlesJ, indicatorsJ, conditionsJ, match, index) {
  const bars = JSON.parse(candlesJ);
  const make = bt.conditionFn(bars, parse(indicatorsJ) ?? undefined);
  const tests = JSON.parse(conditionsJ).map((c) => make(c));
  const test = (k) => (match === "any" ? tests.some((t) => t(k)) : tests.every((t) => t(k)));
  return out(test(index));
}

// alerts.js validate(): run one condition on the 300-bar probe series, at bar 299.
const PROBE = Array.from({ length: 300 }, (_, t) => {
  const c = 100 + 10 * Math.sin(t / 7);
  return { time: t * 60, open: c - 1, high: c + 2, low: c - 2, close: c, volume: 1000 + t };
});
export function conditionProbe(indicatorsJ, conditionJ) {
  bt.conditionFn(PROBE, parse(indicatorsJ) || {})(JSON.parse(conditionJ))(299);
  return "null";
}

export function probeBars() {
  return out(PROBE);
}

// ---- for the Rust maths (src/maths): the custom indicators, which stay in JavaScript ----

// The custom indicators now registered, in INDICATORS order, described as the Rust registry
// describes a built-in (labels included: the quant checks print them).
export function customSnapshot() {
  return out(
    ind.INDICATORS.filter((d) => CUSTOM_IDS.has(d.id)).map((d) => ({
      id: d.id,
      name: d.name,
      inputs: (d.inputs || []).map(({ key, label, type, default: def, options }) => ({ key, label, type, default: def, ...(options ? { options } : {}) })),
      outputs: (d.outputs || []).map((o) => o.key),
    })),
  );
}

// What a comparison (<, >, <=, >=) turns an object into: ToPrimitive with the number hint.
const toPrimitive = (o) => {
  const exotic = o[Symbol.toPrimitive];
  if (exotic !== undefined && exotic !== null) {
    const r = exotic.call(o, "number");
    if ((typeof r === "object" && r !== null) || typeof r === "function") throw new TypeError("no primitive");
    return r;
  }
  for (const m of ["valueOf", "toString"]) {
    const f = o[m];
    if (typeof f === "function") {
      const r = f.call(o);
      if (!(typeof r === "object" && r !== null) && typeof r !== "function") return r;
    }
  }
  throw new TypeError("no primitive");
};

// One element of an output series, tagged so NaN, undefined, null and the infinities stay apart
// (the table is in src/maths/custom.rs).
const tagged = (x) => {
  switch (typeof x) {
    case "number":
      return x !== x ? null : x === Infinity ? [1] : x === -Infinity ? [2] : x;
    case "undefined":
      return [0];
    case "boolean":
      return x;
    case "string":
      return [4, x];
    case "object": {
      if (x === null) return [3];
      let p;
      try {
        p = toPrimitive(x);
      } catch {
        return [6];
      }
      const t = typeof p;
      return t === "symbol" || t === "bigint" ? [6] : [5, tagged(p)];
    }
    default:
      return [6];
  }
};

// compute(id, bars, params) for a custom indicator, for the Rust maths to read rules from: every
// array the indicator returned, each element tagged. { bad: true } when the result isn't a plain
// object (the Rust side then lets QuickJS do the whole call).
// backtest.js reads only the output a rule names (`res[outKey]`), which also finds properties that
// aren't enumerable, so every own string key is read here. Reading one can run a getter; if a
// getter throws, QuickJS does the whole call, so the original decides whether that read happens.
export function customSeries(id, candlesJ, paramsJ) {
  const res = ind.compute(id, JSON.parse(candlesJ), parse(paramsJ) ?? {});
  if (res === null || typeof res !== "object") return out({ bad: true });
  const proto = Object.getPrototypeOf(res);
  if (proto !== Object.prototype && proto !== null) return out({ bad: true });
  const series = {};
  for (const k of Object.getOwnPropertyNames(res)) {
    try {
      const v = res[k];
      if (Array.isArray(v)) series[k] = Array.from(v, tagged);
    } catch {
      return out({ bad: true });
    }
  }
  return out({ series });
}

export function magnifierTf(tfSeconds, spanSeconds) {
  return out(bt.magnifierTf(tfSeconds, spanSeconds));
}

export function parseTf(tf) {
  return out(se.parseTf(tf));
}

// What ptq.js reads from BY_ID[id]: null when there's no such indicator.
export function indicatorMeta(id) {
  const d = ind.BY_ID[id];
  if (!d) return "null";
  return out({
    id: d.id,
    name: d.name,
    inputs: (d.inputs || []).map(({ key, type, default: def, options }) => ({ key, type, default: def, ...(options ? { options } : {}) })),
    outputs: (d.outputs || []).map((o) => o.key),
  });
}

// indicators.js defaults(id).
export function indicatorDefaults(id) {
  return out(ind.defaults(id));
}

// compute(id, bars, params): one indicator's outputs (NaN becomes null in the JSON).
export function compute(id, candlesJ, paramsJ) {
  return out(ind.compute(id, JSON.parse(candlesJ), parse(paramsJ) ?? {}));
}

// For later modules: run a small function `(lib, ...args) => string` against the libs.
const SNIPPETS = new Map();
const LIB = { indicators: ind, backtest: bt, quant: qn, series: se };
export function snippet(src, ...args) {
  let f = SNIPPETS.get(src);
  if (!f) {
    f = (0, eval)(`(${src})`);
    SNIPPETS.set(src, f);
  }
  const r = f(LIB, ...args);
  return typeof r === "string" ? r : out(r);
}
