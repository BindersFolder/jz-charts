// Recorded history: the futures markets and the stock days on this Mac, New York time, and the replay dialog.
// The engine serves only the futures days that are open for replay, so nothing here can show a later one.
//
// A recorded stock is a market of one day, `HIST:KOSS.20240703`: two days of one ticker are weeks apart
// and may have a split between them, so they never share a chart.
import { api, esc, fmtFor, ticker } from "./api.js";
import { parseTf } from "../lib/series.js";
import { guessSeconds } from "./minute-path.js";

const DAY = 86400;
// When a trading day opens, in seconds from its date's New York midnight, and how long it lasts.
const FUTURES = { opens: -6 * 3600, length: 23 * 3600 }; // 18:00 the evening before, to 17:00
const STOCKS = { opens: 4 * 3600, length: 16 * 3600, stock: true }; // 04:00 to 20:00
export const isHistory = (sym) => String(sym || "").startsWith("HIST:");

let markets = [];
const HALT_WHY = { 30: "news", 50: "volatility", 70: "Nasdaq asked for more information" };
let stockDays = []; // [{ date, open, depth, stocks: Map(ticker -> [close of the day before, decimals]), scanner }], oldest first
let stocks = new Map(); // "HIST:KOSS.20240703" -> its market, made when first asked for
export async function loadMarkets() {
  try {
    const got = await api.get("/api/history");
    stocks = new Map();
    stockDays = (got.stocks ?? []).map(([date, open, list, depth]) => ({ date, open, depth: !!depth, stocks: new Map(list.map(([t, ...rest]) => [t, rest])), scanner: got.scanner?.[date.replaceAll("-", "")] ?? {} }));
    markets = got.markets.map((m) => ({
      ...m,
      ...FUTURES,
      seconds: new Set(m.secondDays),
      days: m.days.map(([date, open, contract, from, at]) => ({ date, open, contract, from, at, midnight: Date.parse(date) / 1000 })),
    }));
  } catch {
    [markets, stockDays, stocks] = [[], [], new Map()];
  }
  return anyHistory();
}
/** Whether this Mac has recorded days at all. */
export const anyHistory = () => markets.length + stockDays.length > 0;
export const stockSymbol = (tick, date) => `HIST:${tick}.${date.replaceAll("-", "")}`;
function stockMarket(sym) {
  const [, id, y, mo, d] = /^HIST:([A-Z0-9.]+)\.(\d{4})(\d\d)(\d\d)$/.exec(sym) ?? [];
  const date = `${y}-${mo}-${d}`, day = id && stockDays[lastWhere(stockDays, (x) => x.date <= date)], found = day?.date === date && day.stocks.get(id);
  if (!found) return undefined;
  const [prevClose, decimals, stops = []] = found;
  const halts = stops.map(([from, to, why]) => ({ from: day.open + from, to: to == null ? Infinity : day.open + to, why: HALT_WHY[why] ?? "" }));
  const { hits = [], added } = day.scanner[id] ?? {};
  const scanner = hits.map(([from, to, met, missing = ""]) => ({ from: day.open + from, to: day.open + to, met, missing }));
  const days = [{ date, open: day.open, contract: id, midnight: Date.parse(date) / 1000 }];
  return { ...STOCKS, symbol: sym, id, name: id, tick: Number(`1e-${decimals}`), decimals, prevClose, halts, scanner, added: added == null ? undefined : day.open + added, depth: day.depth, days, seconds: new Set([date]) };
}
/** The halt a recorded stock is in at `t`, if any. */
export const haltAt = (m, t) => m?.halts?.find((h) => h.from <= t && t < h.to);

const SILENCE = 600; // the scanner saves a row every 2 to 5 minutes: after this long it no longer had the stock
const night = (m, t) => t <= m.days[0].open; // rows of the night before have no time of their own
const clockOr4 = (m, t) => (night(m, t) ? "before 4 AM" : `at ${nyClock(m, t)}`);
/** What the scanner showed of a recorded stock, and whether it was added by hand, as known at `t`. Empty before that. */
export function scannerText(m, t) {
  const said = [], i = lastWhere(m?.scanner ?? [], (h) => h.from <= t), row = m?.scanner?.[i];
  if (row) {
    const first = night(m, m.scanner[0].from) ? `${m.scanner[0].met} of 5 before 4 AM` : "";
    const now = `${row.met} of 5${row.missing && `, but ${row.missing}`}`;
    if (t >= row.to + SILENCE) said.push(`Last on your scanner ${clockOr4(m, row.to)}`);
    else if (i > 0) said.push(`On your scanner, ${first && `${first}, `}now ${now}`);
    else said.push(`On your scanner${first && " before 4 AM"}, ${now}`);
  }
  if (m?.added <= t) said.push(`You added it ${clockOr4(m, m.added)}`);
  return said.join(" · ");
}
/** What to mark on the chart by `t`: the first moment at 4 of 5 or more, and when it was added by hand. The two are
 * often minutes apart: one above the candles, so their words don't cross. `timed` is for a mark that isn't on its own minute. */
export const scannerMarks = (m, t) =>
  [m?.scanner?.[0] && { at: m.scanner[0].from, text: `Scanner ${m.scanner[0].met} of 5` }, m?.added && { at: m.added, text: "You added it", above: true }]
    .filter((x) => x && x.at <= t)
    .map(({ at, text, above }) => ({ at, above, text: night(m, at) ? `${text} before 4 AM` : text, timed: `${text} ${clockOr4(m, at)}` }));
/** "Scanner, Your pick": why a stock is among a day's. It says nothing about when, or how the day went. */
const tags = ({ hits, added, after } = {}) => [hits && "Scanner", added != null && "Your pick", after && "Day after"].filter(Boolean).join(", ");
const TAG_TEXT = { Scanner: "It met 4 of 5 or more on your scanner this day.", "Your pick": "You added it to a watchlist this day.", "Day after": "It was on your scanner or a watchlist the trading day before." };

export function marketOf(sym) {
  if (!isHistory(sym)) return undefined;
  const m = markets.find((x) => x.symbol === sym) ?? stocks.get(sym) ?? stockMarket(sym);
  if (m?.stock) stocks.set(sym, m);
  return m;
}

// The last item of a sorted list for which `ok` holds, or -1.
export function lastWhere(list, ok) {
  let lo = -1, hi = list.length;
  while (hi - lo > 1) {
    const mid = (lo + hi) >> 1;
    if (ok(list[mid])) lo = mid;
    else hi = mid;
  }
  return lo;
}

/** The trading day that holds time `t` (UTC seconds). A futures day opens at 18:00 New York the evening before. */
export const dayAt = (m, t) => m.days[Math.max(0, lastWhere(m.days, (d) => d.open <= t))];
/** The trading day of a date, or the next one that traded (the last one when none did). */
export const dayOn = (m, date) => m.days.find((d) => d.date >= date) ?? m.days.at(-1);
/** When a trading day closes. */
export const closeOf = (m, day) => day.open + m.length;
/** The contract that traded at time `t`. */
export const contractAt = (m, t) => {
  const d = dayAt(m, t);
  return d.from && t < d.at ? d.from : d.contract;
};
/** Seconds to add to a UTC time to read New York's clock. */
export const newYork = (m, t) => {
  const d = dayAt(m, t);
  return d.midnight + m.opens - d.open;
};
/** Times moved so a trading day lies between two midnights: for VWAP resets and session profiles. */
export const tradingDay = (m) => (t) => t + newYork(m, t) - Math.min(0, m.opens);

/** When trading in a bar stamped `t` began. Daily and longer ones begin with their first day's open. */
export const barStart = (m, t, tf) => (parseTf(tf).seconds < DAY ? t : (m.days[lastWhere(m.days, (d) => d.midnight < t) + 1]?.open ?? t));

/** When a bar that starts at `t` has finished. Daily and longer bars finish at the close. */
export function barEnd(m, t, tf) {
  const { n, unit, seconds } = parseTf(tf);
  if (seconds < DAY) return Math.min(t + seconds, closeOf(m, dayAt(m, t)));
  const d = new Date(t * 1000);
  const next = unit === "M" ? Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + n, 1) / 1000 : t + seconds;
  const i = lastWhere(m.days, (x) => x.midnight < next);
  return i < 0 ? next : closeOf(m, m.days[i]);
}

/** When a bar of any symbol has finished: a live one, a recorded one, or a spread of recorded ones. */
export function endOf(sym, t, tf) {
  const legs = String(sym).match(/HIST:[A-Z0-9.]+/g) ?? [];
  const ends = legs.map(marketOf).filter(Boolean).map((m) => barEnd(m, t, tf));
  if (ends.length) return Math.max(...ends);
  const { n, unit, seconds } = parseTf(tf), d = new Date(t * 1000);
  return unit === "M" ? Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + n, 1) / 1000 : t + seconds;
}
/** Whether the record covers the moment `t`. */
export const covers = (m, t) => t > m.days[0].open && t <= closeOf(m, m.days.at(-1));

/** "June 2022 and July 2024": the months with candles under 1 minute. */
const secondMonths = (m) => [...new Set([...m.seconds].sort().map((d) => `${MONTH[Number(d.slice(5, 7)) - 1]} ${d.slice(0, 4)}`))].join(" and ");
export const noSeconds = (m) => `${m.id} has no candles under 1 minute on this day.${m.seconds.size ? ` They cover ${secondMonths(m)}.` : ""}`;

// ---------- prices inside a replay ----------
// Every chart and practice order gets the prices between two finished candles from here, so they all
// see the same ones. Each size keeps the stretches used last, and callers only show what is up to the clock.
const FINE = {
  "1s": { secs: 1, back: 600, ahead: 7200 },
  "1m": { secs: 60, back: 1500, ahead: 3000 },
  "1h": { secs: 3600, back: 700, ahead: 300 },
};
const stretches = new Map(); // "HIST:NQ 1m" -> stretches, the last used first
const loads = new Map(); // the same -> the one on its way
const then = (x, f) => (x instanceof Promise ? x.then(f) : f(x));
/** `f` of two values, either of which may still be on its way. */
export const both = (a, b, f) => (a instanceof Promise || b instanceof Promise ? Promise.all([a, b]).then(([x, y]) => f(x, y)) : f(a, b));
const down = (t, size) => Math.floor(t / size) * size;

/** Where the month of 1-second bars around `t` starts and ends. The engine never joins two of them. */
function secondsRun(m, t) {
  const has = (i) => m.seconds.has(m.days[i]?.date);
  let a = m.days.indexOf(dayAt(m, t)), b = a;
  while (has(a - 1)) a--;
  while (has(b + 1)) b++;
  return [m.days[a].open, closeOf(m, m.days[b])];
}
async function loadStretch(sym, tf, from, to) {
  const { secs, back, ahead } = FINE[tf], key = `${sym} ${tf}`;
  const r = await api.candles(sym, tf, 0, { at: from, back, ahead: Math.ceil((to - from) / secs) + ahead });
  const older = lastWhere(r.candles, (b) => b.time < from) + 1;
  const [first, last] = tf === "1s" ? secondsRun(marketOf(sym), from) : [-Infinity, Infinity];
  const got = { bars: r.candles, from: older < back ? first : r.candles[0].time, to: r.more ? r.candles.at(-1).time + secs : last };
  stretches.set(key, [got, ...(stretches.get(key) ?? [])].slice(0, 20));
}
/** The bars that hold everything from `from` to `to`: at once when they are at hand, else a promise. */
function stretch(sym, tf, from, to) {
  const key = `${sym} ${tf}`, kept = stretches.get(key) ?? [], i = kept.findIndex((s) => s.from <= from && to <= s.to);
  if (i > 0) kept.unshift(...kept.splice(i, 1));
  if (i >= 0) return kept[0];
  if (!loads.has(key)) loads.set(key, loadStretch(sym, tf, from, to).finally(() => loads.delete(key)));
  return loads.get(key).then(() => stretch(sym, tf, from, to));
}
/** Bars that start at `from` (on a whole minute or hour for those sizes) or later and finish by `to`. */
function between(sym, tf, from, to) {
  const { secs } = FINE[tf], far = from + 30000 * secs;
  if (to <= from) return [];
  if (to > far) return both(between(sym, tf, from, far), between(sym, tf, far, to), (a, b) => [...a, ...b]);
  return then(stretch(sym, tf, from, to), ({ bars }) => bars.slice(lastWhere(bars, (b) => b.time < from) + 1, lastWhere(bars, (b) => b.time + secs <= to) + 1));
}
/** The last 1-minute bar that finished by `t` (undefined when none has), or a promise for it. */
export const lastMinute = (sym, t) => then(stretch(sym, "1m", t - 60, t), ({ bars }) => bars[lastWhere(bars, (b) => b.time + 60 <= t)]);

/** The 1-second prices inside a 1-minute bar: the recorded ones, or a guess where there are none. */
export function secondsIn(m, bar) {
  if (!m.seconds.has(dayAt(m, bar.time).date)) return guessSeconds(m, bar);
  return then(between(m.symbol, "1s", bar.time, bar.time + 60), (s) => (s.length ? s : guessSeconds(m, bar)));
}
/** Seconds of the minute that starts at `minute` which finished by `t`. */
const secondsBy = (m, minute, t) =>
  t <= minute ? [] : then(between(m.symbol, "1m", minute, minute + 60), ([bar]) => (bar ? then(secondsIn(m, bar), (s) => s.filter((x) => x.time + 1 <= t)) : []));

/** The last price at the moment `t`, `{ price, guess, contract }`, or undefined before the first trade. */
export function priceAt(m, t) {
  const minute = down(t, 60), of = (bar) => bar && { price: bar.close, guess: !!bar.guess, contract: contractAt(m, bar.time) };
  return then(secondsBy(m, minute, t), (s) => (s.length ? of(s.at(-1)) : then(lastMinute(m.symbol, minute), of)));
}
/** What traded in (from, to], as `{ start, end, open, … }`: whole minutes, and seconds where an end falls inside one. */
export function traded(m, from, to) {
  const first = down(from, 60), last = down(to, 60);
  const timed = (secs) => (bars) => bars.map((b) => ({ ...b, start: b.time, end: b.time + secs })).filter((b) => b.end > from && b.end <= to);
  const tail = then(secondsBy(m, last, to), timed(1));
  if (first === last) return tail;
  const head = from > first ? then(secondsBy(m, first, first + 60), timed(1)) : [];
  const whole = then(between(m.symbol, "1m", from > first ? first + 60 : first, last), timed(60));
  return both(both(head, whole, (a, b) => [...a, ...b]), tail, (a, b) => [...a, ...b]);
}
/** The candle that opened at `from`, as it stood at `t`. Null when nothing had traded yet. */
export function candleSoFar(m, from, t) {
  const minute = down(t, 60), firstMinute = Math.ceil(from / 60) * 60;
  const hours = from % 3600 === 0 && t - from >= 7200 ? down(t, 3600) : from;
  const join = (a, b) => [...a, ...b];
  const head = from < firstMinute ? then(secondsBy(m, firstMinute - 60, Math.min(t, firstMinute)), (s) => s.filter((b) => b.time >= from)) : [];
  const large = hours > from ? between(m.symbol, "1h", from, hours) : [];
  const small = between(m.symbol, "1m", Math.max(firstMinute, hours), minute);
  const tail = minute >= firstMinute ? secondsBy(m, minute, t) : [];
  return both(both(head, large, join), both(small, tail, join), (a, b) => {
    const parts = [...a, ...b];
    if (!parts.length) return null;
    const sum = { open: parts[0].open, high: -Infinity, low: Infinity, close: parts.at(-1).close, volume: 0, guess: !!parts.at(-1).guess };
    for (const x of parts) {
      sum.high = Math.max(sum.high, x.high);
      sum.low = Math.min(sum.low, x.low);
      sum.volume += x.volume || 0;
    }
    return sum;
  });
}
/** The minute trading goes on in after `t` (`dir` 1), or the last one before it (-1). Null past the record. */
export function nextMinute(sym, t, dir) {
  const at = down(dir > 0 ? t : t - 1, 60);
  return then(stretch(sym, "1m", at, at + 60), ({ bars, from, to }) => {
    const bar = bars[dir > 0 ? lastWhere(bars, (b) => b.time + 60 <= t) + 1 : lastWhere(bars, (b) => b.time < t)];
    if (bar || (dir > 0 ? to === Infinity : from === -Infinity)) return bar ?? null;
    return nextMinute(sym, dir > 0 ? to : from, dir);
  });
}

/** The moment a day's clock shows `hhmm` in New York. */
export function moment(m, date, hhmm) {
  const day = m.days.find((d) => d.date === date);
  const [h, min] = hhmm.split(":").map(Number);
  // A stock's day is one date: before 4 am means its open, and after 8 pm its close.
  if (m.stock) return day.open + Math.max(0, Math.min(m.length, (h * 60 + min) * 60 - m.opens));
  return day.open + ((((h * 60 + min - 18 * 60) % 1440) + 1440) % 1440) * 60;
}

const pad = (n) => String(n).padStart(2, "0");
const WEEKDAY = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const longDate = (date) => {
  const d = new Date(date);
  return `${WEEKDAY[d.getUTCDay()]} ${MONTH[d.getUTCMonth()]} ${d.getUTCDate()}, ${d.getUTCFullYear()}`;
};
/** "Tue Jun 14, 2022 09:31 NY" */
export function nyText(m, t, seconds = false) {
  const d = new Date((t + newYork(m, t)) * 1000);
  return `${longDate(d)} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}${seconds ? `:${pad(d.getUTCSeconds())}` : ""} NY`;
}
export const nyClock = (m, t) => nyText(m, t).slice(-8, -3);

const SIZES = ["1s", "5s", "15s", "30s", "1m", "2m", "3m", "5m", "15m", "30m", "1h", "4h", "1D"];

/** JZ Terminal's Replay page filled in for this moment, or null when `base` isn't a web address. */
export function terminalLink(base, m, clock, tf) {
  if (m.stock || /\s/.test(base)) return null;
  let url;
  try {
    url = new URL("/replay", /^https?:\/\//i.test(base) ? base : `https://${base}`);
  } catch {
    return null;
  }
  // Nothing trades from 5 to 6 pm: the close belongs to the minute before it.
  const at = nyClock(m, clock).startsWith("17:") ? clock - 60 : clock;
  url.search = new URLSearchParams({ history: m.id, session: dayAt(m, at).date, start: nyClock(m, at), size: parseTf(tf).seconds < 60 ? "1m" : tf });
  return url.href;
}

/** A stock and day you didn't choose, other than `not`. */
export function randomStock(not) {
  for (let tries = 0; tries < 20; tries++) {
    const day = stockDays[Math.floor(Math.random() * stockDays.length)];
    const list = [...(day?.stocks.keys() ?? [])], sym = list.length && stockSymbol(list[Math.floor(Math.random() * list.length)], day.date);
    if (sym && sym !== not) return marketOf(sym);
  }
  return undefined;
}

const STOCK = "stock"; // the choice in the Market box
/** Pick a market, day, time and candle size, then replay from there. */
export function openReplayDialog(app, symbol) {
  const pane = app.active;
  const here = marketOf(pane.cfg.symbol);
  const last = app.settings.replayPick || {};
  const wanted = marketOf(symbol) || here;
  let m = wanted && !wanted.stock ? wanted : markets.find((x) => x.symbol === last.market) || markets[0];
  let stock = stockDays.length > 0 && (wanted ? !!wanted.stock : !m || last.market === STOCK || last.stock === undefined);
  let pick = wanted?.stock ? wanted.id : last.stock;
  const now = here && (pane.replay?.clock ?? pane.cfg.at);
  const start = {
    date: wanted?.stock ? wanted.days[0].date : now ? dayAt(here, now).date : last.date,
    time: last.time || "09:30",
    tf: SIZES.includes(pane.cfg.tf) && here ? pane.cfg.tf : last.tf || "1m",
  };
  const many = app.panes.length > 1;
  const futures = markets.map((x) => `<option value="${esc(x.symbol)}" ${!stock && x === m ? "selected" : ""}>${esc(x.id)} · ${esc(x.name)}</option>`).join("");
  const card = app.modal(
    "Replay a past day",
    `<div class="form-grid">
      <label class="field">Market<select id="rpMarket">${stockDays.length ? `<option value="${STOCK}" ${stock ? "selected" : ""}>${stockDays.some((d) => Object.keys(d.scanner).length) ? "Stocks" : "Small-cap stocks"}</option>` : ""}${futures}</select></label>
      <label class="field" id="rpStockBox">Stock<select id="rpStock"></select></label>
      <label class="field">Trading day<input id="rpDate" type="date"></label>
      <label class="field">Start at (New York)<input id="rpTime" type="time" value="${esc(start.time)}"></label>
      <label class="field">Candle size<select id="rpTf">${SIZES.map((s) => `<option ${s === start.tf ? "selected" : ""}>${s}</option>`).join("")}</select></label>
    </div>
    <div class="row-flex" style="margin-top:10px"><button class="btn small" id="rpPrev">‹ Day before</button><button class="btn small" id="rpNext">Day after ›</button><button class="btn small" id="rpRandom" title="One you didn't choose, so you can't remember how it went"></button></div>
    ${many ? `<label class="check-line"><input type="checkbox" id="rpAll" ${app.settings.syncReplay !== false ? "checked" : ""}> Replay all ${app.panes.length} charts together, each at its own candle size</label>` : ""}
    <p class="hint-text" id="rpNote"></p>`,
    {
      foot: `<button class="btn" data-live>Replay ${esc(ticker(pane.cfg.symbol))} instead</button><span class="spacer"></span><button class="btn primary" data-ok>Start replay</button>`,
    },
  );
  const $ = (s) => card.querySelector(s);
  const date = $("#rpDate");
  const days = () => (stock ? stockDays : m.days);
  // The day of a date, or the next one there is (the last one when there is none).
  const snap = (d) => {
    const i = days().findIndex((x) => x.date >= d);
    return i < 0 ? days().length - 1 : i;
  };
  const small = () => parseTf($("#rpTf").value).seconds < 60;
  let at = 0;
  const show = (i) => {
    const list = days();
    at = Math.max(0, Math.min(list.length - 1, i));
    const day = list[at], [a, b] = [list[0].date, list.at(-1).date];
    Object.assign(date, { min: a, max: b, value: day.date });
    $("#rpStockBox").classList.toggle("hidden", !stock);
    $("#rpRandom").textContent = stock ? "Random stock and day" : "Random day";
    const parts = [];
    let ok = true;
    if (stock) {
      const names = [...day.stocks.keys()];
      if (!names.includes(pick)) pick = names[0];
      $("#rpStock").innerHTML = names.map((t) => [t, tags(day.scanner[t])]).map(([t, tag]) => `<option value="${esc(t)}" ${t === pick ? "selected" : ""}>${esc(t)}${tag && ` · ${tag}`}</option>`).join("");
      const [prev, decimals] = day.stocks.get(pick);
      parts.push(`<b>${longDate(day.date)}</b>, ${names.length} stocks.`);
      parts.push(...tags(day.scanner[pick]).split(", ").map((tag) => TAG_TEXT[tag]).filter(Boolean));
      parts.push(prev ? `${esc(pick)} closed at ${esc(fmtFor({ decimals }, prev))} the day before.` : day.scanner[pick] ? `${esc(pick)} had a reverse split or was new, so it has no price of the day before to compare.` : `${esc(pick)} had a reverse split, so its price the day before can't be compared.`);
      parts.push("From 4 AM to 8 PM. Candles are made of the trades on Nasdaq itself, so volume is lower than for all exchanges together.");
      parts.push(`Recorded from ${longDate(a)} to ${longDate(b)}.`);
    } else {
      ok = !small() || m.seconds.has(day.date);
      parts.push(`<b>${longDate(day.date)}</b>, contract ${esc(day.contract)}.`);
      if (day.from) parts.push(`The contract changed from ${esc(day.from)} this day, so the price jump where they join isn't a real move.`);
      if (!ok) parts.push(`<span class="down">${esc(m.id)} has no candles under 1 minute on this day.</span> ${m.seconds.size ? `They cover ${secondMonths(m)}.` : "Pick 1m or larger."}`);
      parts.push(`${esc(m.id)} is recorded from ${longDate(a)} to ${longDate(b)}.`);
    }
    $("#rpNote").innerHTML = parts.join(" ");
    $("[data-ok]").disabled = !ok;
  };
  show(start.date ? snap(start.date) : days().length - 1);
  $("#rpMarket").onchange = (e) => {
    const d = days()[at].date;
    stock = e.target.value === STOCK;
    if (!stock) m = marketOf(e.target.value);
    show(snap(d));
  };
  $("#rpStock").onchange = (e) => {
    pick = e.target.value;
    show(at);
  };
  $("#rpTf").onchange = () => show(at);
  date.onchange = () => date.value && show(snap(date.value));
  $("#rpPrev").onclick = () => show(at - 1);
  $("#rpNext").onclick = () => show(at + 1);
  $("#rpRandom").onclick = () => {
    if (stock) {
      const any = randomStock(stockSymbol(pick, days()[at].date));
      if (!any) return;
      pick = any.id;
      return show(snap(any.days[0].date));
    }
    const pool = m.days.map((d, i) => i).filter((i) => i > 0 && (!small() || m.seconds.has(m.days[i].date)));
    if (pool.length) show(pool[Math.floor(Math.random() * pool.length)]);
  };
  $("[data-live]").onclick = () => {
    app.closeModal();
    app.pickReplayBar();
  };
  if (here) $("[data-live]").remove();
  $("[data-ok]").onclick = () => {
    const day = days()[at].date, to = stock ? marketOf(stockSymbol(pick, day)) : m;
    const kept = { market: stock ? STOCK : m.symbol, stock: pick, date: day, time: $("#rpTime").value || "09:30", tf: $("#rpTf").value };
    const all = !!$("#rpAll")?.checked;
    app.settings.replayPick = kept;
    if (many) app.settings.syncReplay = all;
    app.closeModal();
    app.startHistory({ symbol: to.symbol, at: moment(to, day, kept.time), tf: kept.tf, all });
  };
}
