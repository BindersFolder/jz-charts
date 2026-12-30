// One chart: candles + volume + any number of indicators, drawings, compare symbols, replay and live data.
import { api, fmtPrice, fmtFor, fmtPct, esc, ticker, exchange, tint } from "./api.js";
import { BY_ID, compute, periodKey, useDayClock } from "../lib/indicators.js";
import { closeOf, isHistory, loadMarkets, marketOf, newYork, tradingDay, barStart, barEnd, both, candleSoFar, endOf, dayAt, lastWhere, nextMinute, noSeconds, priceAt, nyText, haltAt, scannerMarks, scannerText } from "./history.js";
import {
  parseTf,
  isIntraday,
  heikinAshi,
  renko,
  lineBreak,
  rangeBars,
  kagi,
  pointFigure,
} from "../lib/series.js";
import { DrawingLayer, TOOL_BY_ID, constrain45, snapToOHLC } from "./drawings.js";
import { VolumeProfile, SessionVolumeProfile, RangeVolumeProfile } from "./volume-profile.js";
import { VolumeCandles } from "./volume-candles.js";
import { candleColors, candleLook, rising } from "./candle-look.js";
import { FRAMES, candlesMove, liveSpeed } from "./replay-speed.js";

const LW = window.LightweightCharts;

export const CHART_TYPES = [
  ["candles", "Candles"],
  ["hollow", "Hollow candles"],
  ["volcandles", "Volume candles"],
  ["bars", "Bars"],
  ["heikin", "Heikin Ashi"],
  ["line", "Line"],
  ["linemarkers", "Line with markers"],
  ["step", "Step line"],
  ["area", "Area"],
  ["baseline", "Baseline"],
  ["columns", "Columns"],
  ["renko", "Renko"],
  ["linebreak", "Line break"],
  ["range", "Range bars"],
  ["kagi", "Kagi"],
  ["pnf", "Point & figure"],
];
// Chart types built from price alone, with no meaningful volume per bar.
const PRICE_ONLY = ["renko", "linebreak", "kagi", "pnf"];
// These types are built from finished candles only.
const WHOLE_ONLY = [...PRICE_ONLY, "range"];
const BINANCE_WS_TF = {
  "1s": "1s",
  "1m": "1m",
  "3m": "3m",
  "5m": "5m",
  "15m": "15m",
  "30m": "30m",
  "1h": "1h",
  "2h": "2h",
  "4h": "4h",
  "6h": "6h",
  "8h": "8h",
  "12h": "12h",
  "1D": "1d",
  "3D": "3d",
  "1W": "1w",
  "1M": "1M",
};
const ICON = {
  gear: '<svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M4.2 4.2l2.1 2.1M17.7 17.7l2.1 2.1M2 12h3M19 12h3M4.2 19.8l2.1-2.1M17.7 6.3l2.1-2.1"/></svg>',
  eye: '<svg viewBox="0 0 24 24"><path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg>',
  x: '<svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18"/></svg>',
};
const css = (name) =>
  getComputedStyle(document.documentElement).getPropertyValue(name).trim();
let uidSeq = 0;
/** A name for one replay (see `ChartPane.run`). */
export const newRun = () => `r${newUid()}`;
export const newUid = () =>
  `i${Date.now().toString(36)}${(uidSeq++).toString(36)}`;

// A chart line can't skip a blank point: it joins the neighbours. A segment takes the colour of
// the point it starts from, so hiding a gap means making the point before it transparent and
// parking the gap's points (invisibly) at the next real value.
const CLEAR = "rgba(0,0,0,0)";

// The indicators' stock blue and purple are hard to read on black.
const BRIGHT = { "#2962ff": "#6d9bff", "#7e57c2": "#ab8ae8", "#673ab7": "#a183e6", "#3f51b5": "#8492e8" };
const readable = (c) => (document.documentElement.dataset.theme === "dark" && BRIGHT[String(c).toLowerCase()]) || c;
function lineData(vals, breaks, timeAt, n) {
  const out = [];
  const next = new Array(vals.length);
  let nv = NaN;
  for (let i = vals.length - 1; i >= 0; i--) { if (Number.isFinite(vals[i])) nv = vals[i]; next[i] = nv; }
  let started = false;
  for (let i = 0; i < vals.length; i++) {
    const v = vals[i], time = timeAt(i);
    if (!Number.isFinite(v)) {
      if (i >= n) continue;
      out.push(started && Number.isFinite(next[i]) ? { time, value: next[i], color: CLEAR } : { time });
      continue;
    }
    started = true;
    const gapAhead = i + 1 < vals.length && (!Number.isFinite(vals[i + 1]) || breaks?.[i + 1]);
    out.push(gapAhead ? { time, value: v, color: CLEAR } : { time, value: v });
  }
  return out;
}
function histData(vals, colors, timeAt, n) {
  const out = [];
  for (let i = 0; i < vals.length; i++) {
    const v = vals[i];
    if (i >= n && !Number.isFinite(v)) continue;
    if (!Number.isFinite(v)) out.push({ time: timeAt(i) });
    else out.push(colors ? { time: timeAt(i), value: v, color: colors[i] } : { time: timeAt(i), value: v });
  }
  return out;
}

// Higher-timeframe values onto chart bars. A chart bar sees a higher-timeframe bar only once that
// bar has finished, except inside the newest one, where it shows the still-forming value (as
// TradingView does in real time).
function mapToChart(res, hb, htf, cb, ctf) {
  const hSec = parseTf(htf).seconds, cSec = parseTf(ctf).seconds;
  const end = (j) => (j + 1 < hb.length ? hb[j + 1].time : hb[j].time + hSec);
  const idx = new Array(cb.length).fill(-1);
  let j = -1;
  for (let i = 0; i < cb.length; i++) {
    const cEnd = cb[i].time + cSec;
    while (j + 1 < hb.length && end(j + 1) <= cEnd) j++;
    idx[i] = j + 1 === hb.length - 1 && cb[i].time >= hb[hb.length - 1].time ? hb.length - 1 : j;
  }
  const out = {};
  for (const [k, v] of Object.entries(res)) {
    if (k === "markers") continue;
    out[k] = Array.isArray(v) && v.length >= hb.length ? idx.map((x) => (x >= 0 ? v[x] : NaN)) : v;
  }
  return out;
}

export class ChartPane {
  constructor(app, el, cfg) {
    this.app = app;
    this.el = el;
    this.cfg = {
      symbol: "BINANCE:BTCUSDT",
      tf: "1D",
      type: "candles",
      indicators: [],
      compare: [],
      log: false,
      ...cfg,
    };
    this.bars = [];
    this.shown = [];
    this.times = [];
    this.indSeries = new Map();
    this.indResults = {};
    this.compareSeries = new Map();
    this.extraMarkers = [];
    this.replay = null;
    el.innerHTML =
      '<div class="chart"></div><div class="legend"></div><div class="pane-msg hidden"></div>';
    this.chartEl = el.querySelector(".chart");
    this.legendEl = el.querySelector(".legend");
    this.msgEl = el.querySelector(".pane-msg");
    this.createChart();
    el.addEventListener("mousedown", () => app.setActive(this), true);
  }

  // ---------- setup ----------
  look() {
    return candleLook(this.app.settings.look, { up: css("--candle-up"), down: css("--candle-down"), bg: css("--chart-bg") });
  }

  themeOptions() {
    const L = this.look();
    return {
      layout: {
        background: { type: "solid", color: L.bg },
        textColor: css("--muted"),
        fontFamily: css("--mono"),
        fontSize: 11,
        panes: {
          separatorColor: css("--border"),
          separatorHoverColor: css("--accent-soft"),
          enableResize: true,
        },
      },
      grid: {
        vertLines: { color: css("--grid"), visible: L.vertGrid },
        horzLines: { color: css("--grid"), visible: L.horzGrid },
      },
      rightPriceScale: { borderColor: css("--border") },
      timeScale: { borderColor: css("--border") },
    };
  }

  createChart() {
    this.chart = LW.createChart(this.chartEl, {
      autoSize: true,
      ...this.themeOptions(),
      crosshair: { mode: LW.CrosshairMode.Normal },
      timeScale: {
        borderColor: css("--border"),
        rightOffset: 8,
        timeVisible: true,
        secondsVisible: false,
      },
      localization: { priceFormatter: (p) => this.formatPrice(p) },
    });
    this.chart.subscribeCrosshairMove((p) => this.onCrosshair(p));
    this.chart.subscribeClick((p) => {
      if (this.app.tool === "cursor") this.onClick(p);
    });
    // Lightweight Charts drops a second click that lands within 500ms of the first (it waits for a
    // double-click), so drawing tools read native clicks instead.
    this.chartEl.addEventListener("click", (e) => {
      if (this.app.tool === "cursor") return;
      const r = this.chartEl.getBoundingClientRect();
      const x = e.clientX - r.left,
        y = e.clientY - r.top;
      const inPlot =
        x >= 0 &&
        x <= this.chart.timeScale().width() &&
        y >= 0 &&
        y <= this.chart.panes()[0].getHeight();
      this.onClick({
        point: inPlot ? { x, y } : undefined,
        logical: inPlot ? this.chart.timeScale().coordinateToLogical(x) : null,
        paneIndex: 0,
        mods: e,
      });
    });
    this.chartEl.addEventListener("mousemove", (e) => (this.mods = e), true);
    this.chartEl.addEventListener("mousedown", (e) => this.startDrag(e), true);
    this.drawings = new DrawingLayer(this);
    this.makeMainSeries();
    this.chart.timeScale().subscribeVisibleLogicalRangeChange(() => this.loading || this.renewMarks());
  }

  applyTheme() {
    this.chart.applyOptions(this.themeOptions());
    this.mainType = null;
    this.render(false);
  }

  makeMainSeries() {
    for (const vp of this.vpPrims || []) { try { this.main?.detachPrimitive(vp); } catch { /* gone */ } }
    this.vpPrims = [];
    if (this.main) {
      this.main.detachPrimitive(this.drawings);
      this.chart.removeSeries(this.main);
    }
    if (this.volume) {
      this.chart.removeSeries(this.volume);
      this.volume = null;
    }
    const L = this.look();
    const { up, down } = L,
      accent = css("--accent");
    const t = this.cfg.type;
    const common = { priceLineVisible: L.priceLine, lastValueVisible: true };
    if (t === "bars")
      this.main = this.chart.addSeries(LW.BarSeries, {
        ...common,
        upColor: up,
        downColor: down,
      });
    else if (["line", "linemarkers", "step", "kagi"].includes(t))
      this.main = this.chart.addSeries(LW.LineSeries, {
        ...common,
        color: accent,
        lineWidth: 2,
        lineType: t === "step" || t === "kagi" ? 1 : 0,
        pointMarkersVisible: t === "linemarkers",
      });
    else if (t === "area")
      this.main = this.chart.addSeries(LW.AreaSeries, {
        ...common,
        lineColor: accent,
        topColor: tint("--accent", 0.3),
        bottomColor: tint("--accent", 0.02),
        lineWidth: 2,
      });
    else if (t === "baseline")
      this.main = this.chart.addSeries(LW.BaselineSeries, {
        ...common,
        topLineColor: up,
        bottomLineColor: down,
        topFillColor1: up + "40",
        topFillColor2: up + "05",
        bottomFillColor1: down + "05",
        bottomFillColor2: down + "40",
      });
    else if (t === "columns")
      this.main = this.chart.addSeries(LW.HistogramSeries, { ...common });
    else if (t === "volcandles")
      this.main = this.chart.addCustomSeries(new VolumeCandles(), { ...common, wickVisible: L.wicks, borderVisible: L.borders });
    else if (t === "hollow")
      this.main = this.chart.addSeries(LW.CandlestickSeries, {
        ...common,
        upColor: "rgba(0,0,0,0)",
        downColor: down,
        borderUpColor: up,
        borderDownColor: down,
        wickUpColor: up,
        wickDownColor: down,
        borderVisible: true,
      });
    else
      this.main = this.chart.addSeries(LW.CandlestickSeries, {
        ...common,
        upColor: up,
        downColor: down,
        borderVisible: L.borders,
        borderUpColor: up,
        borderDownColor: down,
        wickVisible: L.wicks,
        wickUpColor: up,
        wickDownColor: down,
      });
    this.main.attachPrimitive(this.drawings);
    this.markers = LW.createSeriesMarkers(this.main, []);
    this.mainType = t;
    if (
      !PRICE_ONLY.includes(t) &&
      this.app.settings.volume !== false
    ) {
      this.volume = this.chart.addSeries(LW.HistogramSeries, {
        priceScaleId: "vol",
        priceFormat: { type: "volume" },
        lastValueVisible: false,
        priceLineVisible: false,
      });
      this.chart
        .priceScale("vol")
        .applyOptions({ scaleMargins: { top: 0.82, bottom: 0 } });
    }
  }

  // ---------- time helpers (drawings, legend, markers all go through these) ----------
  // Seconds from UTC to the clock on the time axis: New York for recorded days, else this Mac's.
  shiftAt(utc) {
    if (!isIntraday(this.cfg.tf) || this.app.settings.utc) return 0;
    const m = this.market;
    return m ? newYork(m, utc) : -new Date().getTimezoneOffset() * 60;
  }
  /** A live chart's moment `t` as its own time axis shows it: the clock, or a large candle's date. */
  axisTime(t) {
    return isIntraday(this.cfg.tf) ? this.toChart(t) : (this.bars[this.finishedBy(t)]?.time ?? t);
  }
  get step() {
    return this.times.length > 1
      ? this.times.at(-1) - this.times.at(-2)
      : parseTf(this.cfg.tf).seconds;
  }
  toChart(t) {
    return t + this.shiftAt(t);
  }

  logicalOf(utc) {
    const T = this.times,
      t = this.toChart(utc),
      n = T.length;
    if (!n) return null;
    if (t <= T[0]) return (t - T[0]) / this.step;
    if (t >= T[n - 1]) return n - 1 + (t - T[n - 1]) / this.step;
    let lo = 0,
      hi = n - 1;
    while (hi - lo > 1) {
      const m = (lo + hi) >> 1;
      if (T[m] <= t) lo = m;
      else hi = m;
    }
    return lo + (t - T[lo]) / (T[hi] - T[lo]);
  }

  timeOfLogical(l) {
    const T = this.times,
      n = T.length;
    if (!n) return null;
    let t;
    if (l <= 0) t = T[0] + l * this.step;
    else if (l >= n - 1) t = T[n - 1] + (l - (n - 1)) * this.step;
    else {
      const i = Math.floor(l);
      // The bar's own offset: around a clock change the shown time alone is ambiguous.
      return T[i] + (l - i) * (T[i + 1] - T[i]) - (T[i] - this.shown[i].time);
    }
    return t - this.shiftAt(t - this.shiftAt(t));
  }

  timeToX(utc) {
    const l = this.logicalOf(utc);
    return l == null ? null : this.chart.timeScale().logicalToCoordinate(l);
  }

  formatPrice(v) {
    return fmtFor(this.market, v);
  }

  // ---------- recorded history ----------
  get market() {
    return marketOf(this.cfg.symbol);
  }
  /** When a bar has finished, so a replay may show it. */
  barEnd(bar) {
    const m = this.market;
    return m ? barEnd(m, bar.time, this.cfg.tf) : endOf(this.cfg.symbol, bar.time, this.cfg.tf);
  }
  /** When a bar's trading began. A daily or longer futures candle opens at 18:00 New York the evening before. */
  barStart(bar) {
    const m = this.market;
    return m ? barStart(m, bar.time, this.cfg.tf) : bar.time;
  }
  /** Whether these bars show the moment `clock`, or are the last there are. */
  reaches(clock, bars = this.bars, more = this.moreAhead) {
    if (!bars.length || bars[0].time > clock) return false;
    const last = bars.at(-1), m = this.market;
    if (this.barEnd(last) >= clock) return true;
    // The candles under 1 minute come in separate months: the end of one isn't the end of the record.
    return !more && !(m && parseTf(this.cfg.tf).seconds < 60 && clock > closeOf(m, dayAt(m, last.time)));
  }
  /** The last bar that had finished by `clock`, or -1. */
  finishedBy(clock) {
    return lastWhere(this.bars, (b) => this.barEnd(b) <= clock);
  }
  /** Bars that finished after `from` and by `to`, among those the replay has shown. */
  finished(from, to) {
    const out = [];
    for (let i = this.replay.index; i >= 0; i--) {
      const b = this.bars[i], end = this.barEnd(b);
      if (end <= from) break;
      if (end <= to) out.unshift({ ...b, start: b.time, end });
    }
    return out;
  }
  // A chart is in a replay from the moment it is asked for, even while its candles load or fail to.
  get leads() {
    return this.replay ? !this.replay.follower : this.cfg.replay === "lead";
  }
  get follows() {
    return this.replay ? !!this.replay.follower : this.cfg.replay === "follow";
  }
  /** Names the replay this chart is in. Linked charts share it, and so do practice trades made there. */
  get run() {
    return this.replay?.run ?? this.cfg.run;
  }
  /** The replayed moment, or null outside a replay. */
  get moment() {
    return this.replay?.clock ?? (this.cfg.replay ? this.cfg.at : null) ?? null;
  }
  /** This chart's market details, asked for again if they were missing. Null for a live symbol. */
  async needMarket() {
    if (!isHistory(this.cfg.symbol)) return null;
    if (!this.market) await loadMarkets();
    if (!this.market) throw new Error("The recorded days couldn't be read.");
    return this.market;
  }
  /** The stretch of history to load around the chart's moment (`cfg.at`), or null on a live chart. */
  window(bars = this.app.settings.bars || 3000) {
    if (!this.market || this.cfg.at == null) return null;
    const back = Math.round(bars * 0.4);
    return { at: this.cfg.at, back, ahead: bars - back };
  }
  /** The stretch another market or size needs to cover this chart's bars, plus `warm` before them. */
  cover(tf = this.cfg.tf, warm = 0) {
    if (!this.market || !this.bars.length) return this.window();
    const last = this.bars.at(-1).time, at = this.cfg.at ?? last, size = parseTf(tf).seconds;
    const count = (s) => Math.max(0, Math.ceil(s / size)) + 2;
    return { at, back: count(at - this.bars[0].time) + warm, ahead: count(last - at) };
  }
  /** Bars of another size that had finished by the replay's moment (or by `end` outside one): never a later one. */
  async pastBars(tf, count, end = null) {
    const m = await this.needMarket();
    const clock = this.moment ?? end;
    if (!m || clock == null) return (await api.candles(this.cfg.symbol, tf, count)).candles;
    const r = await api.candles(this.cfg.symbol, tf, count, { at: clock, back: count, ahead: 0 });
    return r.candles.filter((b) => barEnd(m, b.time, tf) <= clock);
  }

  // ---------- data ----------
  async load({ keepView = false } = {}) {
    const token = (this.loadToken = {});
    this.stopLive();
    clearInterval(this.replayTimer);
    this.loading = true;
    this.failed = false;
    this.showMsg(`Loading ${ticker(this.cfg.symbol)}…`);
    try {
      const m = await this.needMarket();
      if (token !== this.loadToken) return;
      if (m && parseTf(this.cfg.tf).seconds < 60 && this.cfg.at != null && !m.seconds.has(dayAt(m, this.cfg.at).date))
        throw new Error(noSeconds(m));
      const limit = this.app.settings.bars || 3000, asked = this.cfg.at;
      const r = await api.candles(this.cfg.symbol, this.cfg.tf, limit, this.window(limit));
      if (token !== this.loadToken) return;
      // The replay moved on meanwhile, past what was asked for.
      if (m && this.cfg.at !== asked && !this.reaches(this.cfg.at, r.candles, r.more)) return this.load({ keepView });
      const held = this.heldReplay(r.symbol);
      this.loadedSymbol = r.symbol;
      this.moreAhead = !!r.more;
      const win = this.window(limit);
      this.moreBehind = !!win && r.candles.length > 0 && lastWhere(r.candles, (b) => b.time < win.at) + 1 >= win.back;
      this.shift = 0;
      this.cfg.symbol = r.symbol;
      this.provider = r.provider;
      this.notes = r.notes || [];
      this.bars = r.candles;
      this.mtf = {};
      this.retryAt = 0;
      this.replay = held && { ...held, index: this.finishedBy(held.clock), playing: false };
      if (this.replay?.index < 0 && !this.market) {
        this.replay = null;
        this.app.adoptFollowers();
        this.app.drawReplayBars();
        this.app.panels?.onReplayChange?.();
        this.app.toast(`${ticker(r.symbol)} ${this.cfg.tf} candles don't go back that far, so the replay ended.`);
      }
      if (this.replay) this.setPrice(held.price);
      this.drawReplayBar();
      this.drawings.setItems(this.app.getDrawings(r.symbol));
      this.showMsg(
        !this.bars.length
          ? "No data for this symbol and timeframe."
          : this.replay?.index < 0 && !this.replay.forming
            ? `No ${this.cfg.tf} candle had finished yet. Step forward to see the first one.`
            : "",
      );
      await this.loadCompare();
      if (token !== this.loadToken) return;
      this.loading = false;
      this.render(!keepView);
      this.startLive();
      this.app.onPaneLoaded(this);
      const { resume } = this;
      this.resume = 0;
      // A jump asked for in the meantime.
      if (this.market && this.leads && this.replay && this.cfg.at !== this.replay.clock) await this.goTo(this.cfg.at);
      if (resume && this.leads && !this.replay?.playing) this.toggleReplay(resume);
    } catch (e) {
      if (token !== this.loadToken) return;
      this.loading = false;
      this.failed = true;
      this.resume = 0;
      // The replay keeps its moment, so another candle size carries on from there.
      const held = this.heldReplay(this.cfg.symbol);
      this.replay = held && { ...held, index: -1, playing: false };
      this.drawReplayBar();
      this.moreAhead = this.moreBehind = false;
      this.retryAt = Date.now() + 2000;
      this.bars = [];
      if (held) this.setPrice(held.price);
      try {
        this.render(true);
      } catch {
        /* the message below says what went wrong */
      }
      this.app.onPaneFailed(this);
      this.showMsg(
        `Couldn't load ${esc(this.cfg.symbol)} on ${esc(this.cfg.tf)}.\n${esc(e.message)}`,
      );
    }
  }

  // The replay to carry over a reload (a new candle size, say). It keeps the moment, not the bar:
  // a 5-minute chart at 10:05 must not turn into a daily chart that shows the close.
  heldReplay(symbol) {
    if (isHistory(symbol)) {
      if (!this.cfg.replay || this.cfg.at == null) return null;
      const clock = this.cfg.at, was = this.replay;
      const price = was?.clock === clock && !was.pricing && this.loadedSymbol === symbol ? was.price : undefined;
      return { clock, price, run: (this.cfg.run ??= newRun()), follower: this.cfg.replay === "follow", speed: was?.speed || 2, dir: 1 };
    }
    return this.replay && this.loadedSymbol === symbol ? this.replay : null;
  }

  // Recorded history comes in stretches: fetch the next one as a replay nears the end of this one.
  async extend() {
    if (!this.moreAhead || this.extending || this.loading || Date.now() < this.retryAt) return;
    const token = this.loadToken;
    this.extending = true;
    try {
      const { tf, compare } = this.cfg, last = this.bars.at(-1), size = parseTf(tf).seconds;
      const ahead = this.app.settings.bars || 3000;
      const r = await api.candles(this.cfg.symbol, tf, 0, { at: last.time + 1, back: 0, ahead });
      if (token !== this.loadToken) return;
      const to = (r.candles.at(-1) ?? last).time;
      // Each compared market carries on from its own last bar. One that can't doesn't stop the replay.
      const others = await Promise.all(
        compare.filter(isHistory).map(async (s) => {
          const from = (this.compareData[s]?.at(-1) ?? last).time;
          const got = await api.candles(s, tf, 0, { at: from + 1, back: 0, ahead: Math.max(0, Math.ceil((to - from) / size)) + 1 }).catch(() => ({ candles: [] }));
          return [s, got.candles.filter((b) => b.time > from)];
        }),
      );
      if (token !== this.loadToken) return;
      this.moreAhead = !!r.more && r.candles.length > 0;
      this.bars.push(...r.candles);
      for (const [s, more] of others) (this.compareData[s] ||= []).push(...more);
      const drop = Math.max(0, (this.replay?.index ?? 0) - 2 * ahead);
      if (drop) {
        this.bars.splice(0, drop);
        this.replay.index -= drop;
        this.shift = (this.shift || 0) - drop;
        this.moreBehind = true;
      }
      this.mtf = {};
    } catch (e) {
      if (token === this.loadToken) {
        this.retryAt = Date.now() + 2000; // there are more: the next step after that asks again
        this.app.toast(`Couldn't load the next bars: ${e.message}`, "err");
      }
    } finally {
      this.extending = false;
    }
  }

  // The same for a replay that goes back: the bars before the first one.
  async extendBack() {
    if (!this.moreBehind || this.extending || this.loading || Date.now() < this.retryAt) return;
    const token = this.loadToken;
    this.extending = true;
    try {
      const { tf, compare } = this.cfg, first = this.bars[0], size = parseTf(tf).seconds;
      const back = this.app.settings.bars || 3000;
      const r = await api.candles(this.cfg.symbol, tf, 0, { at: first.time, back, ahead: 0 });
      const older = r.candles.filter((b) => b.time < first.time);
      const start = (older[0] ?? first).time;
      const others = await Promise.all(
        compare.filter(isHistory).map(async (s) => {
          const to = (this.compareData[s]?.[0] ?? first).time;
          const got = await api.candles(s, tf, 0, { at: to, back: Math.max(0, Math.ceil((to - start) / size)) + 1, ahead: 0 }).catch(() => ({ candles: [] }));
          return [s, got.candles.filter((b) => b.time >= start && b.time < to)];
        }),
      );
      if (token !== this.loadToken) return;
      this.moreBehind = older.length >= back;
      this.bars.unshift(...older);
      this.shift = (this.shift || 0) + older.length;
      if (this.replay) this.replay.index += older.length;
      for (const [s, more] of others) (this.compareData[s] ||= []).unshift(...more);
      const keep = (this.replay?.index ?? this.bars.length) + 2 * back;
      if (this.bars.length > keep) {
        this.bars.length = keep;
        this.moreAhead = true;
        const last = this.bars.at(-1).time;
        for (const [s, all] of Object.entries(this.compareData)) if (isHistory(s)) all.length = lastWhere(all, (b) => b.time <= last) + 1;
      }
      this.mtf = {};
      this.render(false, false);
    } catch (e) {
      if (token === this.loadToken) {
        this.retryAt = Date.now() + 2000;
        this.app.toast(`Couldn't load the earlier bars: ${e.message}`, "err");
      }
    } finally {
      this.extending = false;
    }
  }
  /** Fetches more bars when the replay nears either end of what is loaded. */
  refill() {
    const { index } = this.replay;
    if (this.bars.length - index < 300) this.extend();
    if (index < 300) this.extendBack();
  }

  async loadCompare() {
    this.compareData = {};
    await Promise.all(
      this.cfg.compare.map(async (sym) => {
        try {
          this.compareData[sym] = (
            await api.candles(sym, this.cfg.tf, this.app.settings.bars || 3000, this.cover())
          ).candles;
        } catch {
          this.compareData[sym] = [];
        }
      }),
    );
  }

  showMsg(text) {
    this.msgEl.classList.toggle("hidden", !text);
    this.msgEl.innerHTML = esc(text).replace(/\n/g, "<br>");
  }

  visibleBars() {
    const r = this.replay, raw = r ? this.bars.slice(0, r.index + 1) : this.bars;
    if (r?.forming && !WHOLE_ONLY.includes(this.cfg.type)) raw.push(r.forming);
    switch (this.cfg.type) {
      case "heikin": {
        const out = heikinAshi(raw);
        if (r?.forming) out.at(-1).forming = true;
        return out;
      }
      case "renko":
        return renko(raw);
      case "linebreak":
        return lineBreak(raw);
      case "range":
        return rangeBars(raw);
      case "kagi":
        return kagi(raw);
      case "pnf":
        return pointFigure(raw);
      default:
        return raw;
    }
  }

  pointFor(b, before) {
    const time = this.toChart(b.time);
    const paint = this.barColorAt?.get(b.time);
    switch (this.mainType) {
      case "line":
      case "linemarkers":
      case "step":
      case "area":
      case "baseline":
        return { time, value: b.close };
      case "kagi":
        return { time, value: b.close, color: b.color };
      case "columns":
        return {
          time,
          value: b.close,
          color: b.close >= b.open ? this.lookNow.up : this.lookNow.down,
        };
      case "volcandles":
        return { ...b, time, ...candleColors(b, before, this.lookNow, paint) };
      case "candles":
        return { time, open: b.open, high: b.high, low: b.low, close: b.close, ...candleColors(b, before, this.lookNow, paint) };
      case "bars":
        return { time, open: b.open, high: b.high, low: b.low, close: b.close, color: paint || (rising(b, before, this.lookNow) ? this.lookNow.up : this.lookNow.down) };
      default:
        return { time, open: b.open, high: b.high, low: b.low, close: b.close, ...(paint ? { color: paint, borderColor: paint, wickColor: paint } : {}) };
    }
  }

  volPoint(b, before) {
    return {
      time: this.toChart(b.time),
      value: b.volume || 0,
      color: (rising(b, before, this.lookNow) ? this.lookNow.up : this.lookNow.down) + "73",
    };
  }
  /** See-through candles would make the last-price line and label see-through too. */
  paintPriceLine() {
    const clear = this.mainType === "hollow" || (["candles", "volcandles"].includes(this.mainType) && !this.lookNow.body);
    const last = this.shown.at(-1);
    if (!clear || !last) return;
    const { up, down, borderUp, borderDown } = this.lookNow;
    const [hi, lo] = this.mainType === "hollow" ? [up, down] : [borderUp, borderDown];
    this.main.applyOptions({ priceLineColor: rising(last, this.shown.at(-2), this.lookNow) ? hi : lo });
  }

  /** `snap` brings the last candle into view. Without it, a chart that was moved stays where it is. */
  render(resetView, snap = !!this.replay) {
    this.lookNow = this.look();
    // Only these types colour by the previous close; volume bars must match their candle.
    if (!["candles", "volcandles", "bars"].includes(this.cfg.type)) this.lookNow.prevClose = false;
    const prevRange = this.chart.timeScale().getVisibleLogicalRange();
    const atEnd =
      prevRange && this.shown.length && prevRange.to >= this.shown.length - 3;
    if (
      this.mainType !== this.cfg.type ||
      !!this.volume !==
        (!PRICE_ONLY.includes(this.cfg.type) &&
          this.app.settings.volume !== false)
    )
      this.makeMainSeries();
    this.shown = this.visibleBars();
    this.times = this.shown.map((b) => this.toChart(b.time));
    const last = this.shown.at(-1)?.close || 1;
    const m = this.market;
    const precision = m ? m.decimals : last >= 100 ? 2 : last >= 1 ? 4 : last >= 0.01 ? 6 : 8;
    this.main.applyOptions({
      priceFormat: { type: "price", precision, minMove: m ? m.tick : 1 / 10 ** precision },
    });
    if (this.cfg.type === "baseline" && this.shown.length)
      this.main.applyOptions({
        baseValue: {
          type: "price",
          price: this.shown[Math.max(0, this.shown.length - 150)].close,
        },
      });
    // The old lines go first: Renko and range bars can end up at other times when more bars show,
    // and the chart library fails to draw while a line still holds the old ones.
    this.dropLines();
    const draw = () => {
      this.volume?.setData([]); // the same goes for volume bars from another date
      this.main.setData(this.shown.map((b, i, all) => this.pointFor(b, all[i - 1])));
      this.volume?.setData(this.shown.map((b, i, all) => this.volPoint(b, all[i - 1])));
    };
    try {
      draw();
    } catch {
      // The library can still trip over a crosshair held on bars that are gone: start clean.
      this.chart.clearCrosshairPosition();
      this.makeMainSeries();
      draw();
    }
    this.paintPriceLine();
    this.chart.applyOptions({
      timeScale: {
        timeVisible: isIntraday(this.cfg.tf),
        secondsVisible: parseTf(this.cfg.tf).seconds < 60,
      },
    });
    this.chart.priceScale("right").applyOptions({
      mode: this.cfg.compare.length
        ? LW.PriceScaleMode.Percentage
        : this.cfg.log
          ? LW.PriceScaleMode.Logarithmic
          : LW.PriceScaleMode.Normal,
    });
    this.renderCompare();
    this.renderIndicators();
    this.drawings.update();
    if (resetView && this.shown.length)
      this.chart.timeScale().setVisibleLogicalRange({
        from: Math.max(0, this.shown.length - 160),
        to: this.shown.length + 8,
      });
    const n = this.shown.length, shift = this.shift || 0;
    this.shift = 0;
    if (!resetView && n && (snap || atEnd || (this.replay && prevRange?.to + shift > n))) {
      const w = prevRange ? Math.max(20, prevRange.to - prevRange.from) : 160;
      this.chart
        .timeScale()
        .setVisibleLogicalRange({ from: n - w + 8, to: n + 8 });
    } else if (!resetView && n && prevRange && this.replay)
      this.chart.timeScale().setVisibleLogicalRange({ from: prevRange.from + shift, to: prevRange.to + shift });
    this.updateLegend();
  }

  /**
   * Draws only what a running replay changed: the candle still forming, and those that finished since.
   * Lines and the legend follow about once a second. False when it takes a full redraw.
   */
  drawTail() {
    const was = this.shown, now = this.visibleBars(), n = was.length, whole = WHOLE_ONLY.includes(this.cfg.type);
    if (!n || this.shift || this.mainType !== this.cfg.type || now.length < n || now.length > n + 60) return false;
    if (now[0].time !== was[0].time || now[n - 1].time !== was[n - 1].time) return false;
    if (whole && (now.length > n || now[n - 1].close !== was[n - 1].close)) return false;
    this.shown = now;
    for (let i = whole ? n : n - 1; i < now.length; i++) {
      this.times[i] = this.toChart(now[i].time);
      this.main.update(this.pointFor(now[i], now[i - 1]));
      this.volume?.update(this.volPoint(now[i], now[i - 1]));
    }
    this.paintPriceLine();
    this.renewMarks();
    const t = performance.now();
    if (t - (this.linesAt || 0) > (now.length > n ? 250 : 1000)) {
      this.renderCompare();
      this.renderIndicators();
      this.drawings.update();
      this.updateLegend(this.legendAt);
      this.linesAt = performance.now();
    } else if (this.legendAt == null) {
      const el = this.legendEl.querySelector(".ohlc");
      if (el) el.outerHTML = this.ohlcHtml(now.length - 1);
    }
    return true;
  }

  dropLines() {
    for (const list of [...this.indSeries.values(), this.compareSeries.values()]) for (const s of list) { try { this.chart.removeSeries(s); } catch { /* gone */ } }
    this.indSeries.clear();
    this.compareSeries.clear();
  }

  renderCompare() {
    for (const s of this.compareSeries.values()) this.chart.removeSeries(s);
    this.compareSeries.clear();
    const palette = ["#00bcd4", "#e91e63", "#8bc34a", "#9c27b0", "#ff9800"];
    this.cfg.compare.forEach((sym, k) => {
      // In a replay, only what had finished by its moment: a compared bar can end after the chart's own.
      const all = this.compareData?.[sym] || [], last = this.shown.at(-1)?.time;
      const data = this.replay ? all.slice(0, lastWhere(all, (b) => b.time <= last && endOf(sym, b.time, this.cfg.tf) <= this.replay.clock) + 1) : all;
      const s = this.chart.addSeries(LW.LineSeries, {
        color: palette[k % palette.length],
        lineWidth: 2,
        priceLineVisible: false,
        title: ticker(sym),
      });
      s.setData(
        data.map((b) => ({ time: this.toChart(b.time), value: b.close })),
      );
      this.compareSeries.set(sym, s);
    });
  }

  // Indicator values for one instance: on the chart's bars, on another indicator's output
  // (source "ind:<uid>:<output>"), or on a higher timeframe mapped back without look-ahead.
  computeIndicator(ind, bars) {
    const src = String(ind.params?.source || "");
    if (ind.tf && ind.tf !== this.cfg.tf) {
      const h = this.mtf[ind.tf];
      if (!h) { this.loadMtf(ind.tf); return { pending: true }; }
      if (h.error) return { error: h.error };
      let hb = h.bars;
      if (this.replay && bars.length) {
        // replay: only higher-timeframe bars that had finished by the replayed bar
        const cEnd = Math.min(this.barEnd(bars.at(-1)), this.replay.clock), hs = parseTf(ind.tf).seconds, m = this.market;
        hb = hb.filter((x, j) => (m ? barEnd(m, x.time, ind.tf) : j + 1 < hb.length ? hb[j + 1].time : x.time + hs) <= cEnd);
      }
      if (!hb.length) return {};
      const res = compute(ind.id, hb, src.startsWith("ind:") ? { ...ind.params, source: "close" } : ind.params);
      return mapToChart(res, hb, ind.tf, bars, this.cfg.tf);
    }
    if (src.startsWith("ind:")) {
      const [, uid, key] = src.split(":");
      const vals = this.indResults[uid]?.[key];
      if (!Array.isArray(vals)) return { error: "Its source indicator is missing" };
      const synth = bars.map((x, i) => { const v = vals[i]; return { ...x, open: v, high: v, low: v, close: v }; });
      return compute(ind.id, synth, { ...ind.params, source: "close" });
    }
    return compute(ind.id, bars, ind.params);
  }

  async loadMtf(tf) {
    this.mtfLoading ||= {};
    if (this.mtfLoading[tf]) return;
    this.mtfLoading[tf] = true;
    const token = this.loadToken;
    try {
      if (parseTf(tf).seconds < parseTf(this.cfg.tf).seconds) throw new Error(`Pick a timeframe at or above the chart's (${this.cfg.tf})`);
      const r = await api.candles(this.cfg.symbol, tf, 2000, this.cover(tf, 800));
      if (token === this.loadToken) this.mtf[tf] = { bars: r.candles, at: Date.now() };
    } catch (e) {
      if (token === this.loadToken) this.mtf[tf] = { error: e.message, at: Date.now() };
    }
    delete this.mtfLoading[tf];
    if (!this.loading) this.render(false, false); // a load draws the chart itself when it arrives
  }

  renderIndicators() {
    for (const list of this.indSeries.values())
      for (const s of list) {
        try { this.chart.removeSeries(s); } catch { /* already gone */ }
      }
    this.indSeries.clear();
    for (const vp of this.vpPrims || []) { try { this.main.detachPrimitive(vp); } catch { /* gone with the series */ } }
    this.vpPrims = [];
    while (this.chart.panes().length > 1) this.chart.removePane(this.chart.panes().length - 1);
    this.indResults = {};
    this.mtf ||= {};
    const dayClock = this.market ? tradingDay(this.market) : null;
    useDayClock(dayClock);
    const bars = this.shown, n = bars.length;
    const timeAt = (i) => (i < n ? this.times[i] : this.times[n - 1] + (i - n + 1) * this.step);
    // indicators built on another indicator's output go after their source
    const byUid = new Map(this.cfg.indicators.map((x) => [x.uid, x]));
    const depth = (x, seen = new Set()) => {
      const src = String(x.params?.source || "");
      if (!src.startsWith("ind:") || seen.has(x.uid)) return 0;
      seen.add(x.uid);
      const parent = byUid.get(src.split(":")[1]);
      return parent ? 1 + depth(parent, seen) : 0;
    };
    const ordered = [...this.cfg.indicators].sort((x, y) => depth(x) - depth(y));
    let paneIdx = 0;
    const paneOf = {};
    const markers = [];
    const barColorAt = new Map();
    for (const ind of ordered) {
      const def = BY_ID[ind.id];
      if (!def) continue;
      let res;
      try { res = n ? this.computeIndicator(ind, bars) : {}; } catch (e) { res = { error: e.message }; }
      this.indResults[ind.uid] = res;
      if (ind.hidden || !n) continue;
      if (res.markers && !ind.tf) markers.push(...res.markers);
      if (Array.isArray(res.barColors) && !ind.tf)
        res.barColors.forEach((c, i) => c && i < n && barColorAt.set(bars[i].time, c));
      if (res.volumeProfile) {
        const vp = new VolumeProfile(this, res.volumeProfile);
        this.main.attachPrimitive(vp);
        this.vpPrims.push(vp);
      }
      if (res.rangeProfile) {
        const rp = new RangeVolumeProfile(this, res.rangeProfile);
        this.main.attachPrimitive(rp);
        this.vpPrims.push(rp);
      }
      if (res.sessionProfile) {
        const sp = new SessionVolumeProfile(this, res.sessionProfile);
        sp.keyOf = dayClock ? (t, p) => periodKey(dayClock(t), p) : periodKey;
        sp.tfSeconds = parseTf(this.cfg.tf).seconds;
        this.main.attachPrimitive(sp);
        this.vpPrims.push(sp);
      }
      const outs = def.outputs.filter((o) => Array.isArray(res[o.key]));
      if (!outs.length) continue;
      const src = String(ind.params?.source || "");
      const parentPane = src.startsWith("ind:") ? paneOf[src.split(":")[1]] : undefined;
      const pane = parentPane !== undefined ? parentPane : def.overlay ? 0 : ++paneIdx;
      paneOf[ind.uid] = pane;
      const list = [];
      for (const out of outs) {
        const color = readable(ind.colors?.[out.key] || out.color);
        const opts = {
          ...(def.noAutoscale ? { autoscaleInfoProvider: () => null } : {}),
          ...(def.volumeFormat ? { priceFormat: { type: "volume" } } : {}),
          color,
          priceLineVisible: false,
          lastValueVisible: pane > 0,
          crosshairMarkerVisible: false,
          title: "",
        };
        const s = out.kind === "histogram"
          ? this.chart.addSeries(LW.HistogramSeries, opts, pane)
          : this.chart.addSeries(LW.LineSeries, { ...opts, lineWidth: out.lineWidth || 1, ...(out.dots ? { lineVisible: false, pointMarkersVisible: true, pointMarkersRadius: 1.5 } : {}) }, pane);
        const vals = res[out.key];
        s.setData(out.kind === "histogram" ? histData(vals, res.colors, timeAt, n) : lineData(vals, res.breaks, timeAt, n));
        list.push(s);
      }
      if (parentPane === undefined)
        for (const lv of def.levels || [])
          list[0].createPriceLine({ price: lv, color: css("--muted"), lineWidth: 1, lineStyle: LW.LineStyle.Dashed, axisLabelVisible: false });
      this.indSeries.set(ind.uid, list);
    }
    useDayClock(null);
    // candle colours from indicators (Pine's barcolor), only on charts drawn from the real bars
    const recolor = ["candles", "hollow", "volcandles", "bars"].includes(this.cfg.type) ? barColorAt : new Map();
    if (recolor.size || this.barColorAt?.size) {
      this.barColorAt = recolor;
      this.main.setData(bars.map((b, i) => this.pointFor(b, bars[i - 1])));
    }
    this.chart.panes().forEach((p, i) => p.setStretchFactor(i === 0 ? 1 : 0.28));
    // A strategy's marks belong to the market it ran on, and wait for their candle to finish.
    const tested = this.extraMarkers.filter((m) => m.symbol === this.cfg.symbol && !(this.replay && m.until > this.replay.clock));
    this.otherMarks = [...markers, ...tested];
    this.drawMarks();
  }

  drawMarks() {
    const own = this.dayMarks();
    this.marked = JSON.stringify(own);
    const all = [...(this.otherMarks ?? []), ...own]
      .map((m) => ({ ...m, time: this.toChart(m.time) }))
      .filter((m) => !this.replay || m.time <= this.times.at(-1));
    all.sort((x, y) => x.time - y.time);
    this.markers.setMarkers(all);
  }

  renewMarks() {
    if (JSON.stringify(this.dayMarks()) !== this.marked) this.drawMarks();
  }

  /** What a recorded day has to mark by now: its halts and the scanner. */
  dayMarks() {
    return [...this.haltMarks(), ...this.scannerMarks()];
  }
  /** Under the candle in which the scanner first had the stock at 4 of 5, and over the one in which it was added by hand. */
  scannerMarks() {
    return scannerMarks(this.market, this.moment ?? Infinity).flatMap(({ at, text, timed, above }) => {
      // Before the first trade of the day there is no candle: the first one gets it.
      const bar = this.shown[Math.max(lastWhere(this.shown, (b) => this.barStart(b) <= at), this.moreBehind ? -1 : 0)];
      if (!bar) return [];
      // Without a trade in that minute it is on another candle, and says its time.
      const own = this.barStart(bar) <= at && at - (at % 60) < this.barEnd(bar);
      return [{ time: bar.time, position: above ? "aboveBar" : "belowBar", shape: "circle", size: 0.6, color: css("--cyan"), text: this.inside(own ? text : timed, bar.time) }];
    });
  }
  /** The library centres a mark's text on its candle. Blanks on one side move it over, so the chart's edge doesn't cut it. */
  inside(text, time) {
    const scale = this.chart.timeScale(), x = scale.timeToCoordinate(this.toChart(time)), letter = 6.6; // of the 11px font
    const blanks = (room) => "\u00a0".repeat(Math.max(0, Math.min(text.length, Math.ceil(text.length - (2 * room) / letter))));
    return x == null ? text : blanks(x) + text + blanks(scale.width() - x);
  }

  /** An H over the candle each halt began in, with its minutes once it is over. A replay shows none before it comes. */
  haltMarks() {
    const now = this.moment ?? Infinity, at = new Map();
    for (const h of this.market?.halts ?? []) {
      const i = h.from <= now ? lastWhere(this.shown, (b) => this.barStart(b) <= h.from) : -1;
      if (i >= 0) at.set(i, [...(at.get(i) ?? []), h]);
    }
    const text = ([h, ...more]) => (more.length ? `H×${more.length + 1}` : h.to <= now && h.to < Infinity ? `H ${Math.max(1, Math.round((h.to - h.from) / 60))}m` : "H");
    return [...at].map(([i, list]) => ({ time: this.shown[i].time, position: "aboveBar", shape: "square", size: 0.6, color: css("--warn"), text: text(list) }));
  }

  // "14 on RSI 14 (1D)": the numeric inputs, what it's built on, and its timeframe.
  indicatorParamsLabel(ind) {
    const def = BY_ID[ind.id];
    if (!def) return "";
    const nums = (def.inputs || [])
      .filter((x) => x.type !== "source")
      .map((x) => {
        const v = ind.params?.[x.key] ?? x.default;
        if (x.type !== "time") return v;
        return v ? new Date(v * 1000).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" }) : x.key === "to" ? "latest" : "pick a bar";
      })
      .join(" ");
    const src = String(ind.params?.source || "");
    let on = "";
    if (src.startsWith("ind:")) {
      const parent = this.cfg.indicators.find((x) => x.uid === src.split(":")[1]);
      const pd = parent && BY_ID[parent.id];
      on = pd ? ` on ${(/\(([^)]+)\)$/.exec(pd.name)?.[1].split(" / ")[0] || pd.name)} ${this.indicatorParamsLabel(parent)}` : " on (missing)";
    }
    return `${nums}${on}${ind.tf && ind.tf !== this.cfg.tf ? ` (${ind.tf})` : ""}`;
  }

  // ---------- legend ----------
  onCrosshair(p) {
    if (this.app.tool !== "cursor" && this.drawings.temp && p.point) {
      const pts = this.drawings.temp.points;
      const pt = this.adjustPoint(this.pointAt(p), pts.at(-2), this.mods);
      if (pt) {
        pts[pts.length - 1] = pt;
        this.drawings.update();
      }
    }
    const i =
      p.logical != null && p.point
        ? Math.max(0, Math.min(this.shown.length - 1, Math.round(p.logical)))
        : null;
    this.updateLegend(i);
    if (this.app.settings.syncCrosshair && p.time && p.point)
      this.app.syncCrosshair(this, p);
  }

  ohlcHtml(i) {
    const b = this.shown[i], prev = this.shown[i - 1], px = (v) => this.formatPrice(v);
    const chg = prev ? ((b.close - prev.close) / prev.close) * 100 : null;
    const cls = chg == null ? "" : chg >= 0 ? "up" : "down";
    return `<span class="ohlc ${cls}"><span><b>O</b>${px(b.open)}</span><span><b>H</b>${px(b.high)}</span><span><b>L</b>${px(b.low)}</span><span><b>C</b>${px(b.close)}</span><span>${fmtPct(chg)}</span></span>`;
  }

  updateLegend(index = null) {
    this.legendAt = index;
    const i = index ?? this.shown.length - 1;
    const b = this.shown[i];
    const m = this.market;
    // A candle still forming only goes up to now.
    const end = b && (b.forming ? this.moment : this.barEnd(b));
    const day = m && b && dayAt(m, b.forming ? end - 1 : Math.max(b.time, end - 1));
    const before = !!day?.from && end <= day.at;
    const from = m?.stock ? "Nasdaq trades only" : day ? `${this.provider} ${before ? day.from : day.contract}` : this.provider || exchange(this.cfg.symbol);
    const px = (v) => this.formatPrice(v);
    let html = `<div class="row"><span class="title" data-act="symbol"><b class="sym">${esc(ticker(this.cfg.symbol))}</b> ${esc(this.cfg.tf)} <span class="from">${esc(from)}</span></span>`;
    if (b) html += this.ohlcHtml(i);
    html += "</div>";
    if (this.replay) html += `<div class="row when">${this.whenHtml()}</div>`;
    if (this.replay && m?.stock) html += `<div class="row scan">${esc(scannerText(m, this.replay.clock))}</div>`;
    if (day?.from && !before && isIntraday(this.cfg.tf))
      html += `<div class="row note">Contract changed ${esc(day.from)} → ${esc(day.contract)} this day: the jump where they join isn't a real move.</div>`;
    for (const sym of this.cfg.compare) {
      html += `<div class="row ind" data-compare="${esc(sym)}"><span class="name">${esc(ticker(sym))} (compare)</span><span class="acts"><button data-act="rmcompare" title="Remove">${ICON.x}</button></span></div>`;
    }
    for (const ind of this.cfg.indicators) {
      const def = BY_ID[ind.id];
      if (!def) continue;
      const res = this.indResults[ind.uid] || {};
      const params = this.indicatorParamsLabel(ind);
      const vals = res.error
        ? `<span class="down">${esc(res.error)}</span>`
        : res.pending
          ? '<span class="muted">loading…</span>'
          : def.outputs
            .map((o) => {
              const v = res[o.key]?.[i];
              return Number.isFinite(v)
                ? `<span style="color:${readable(ind.colors?.[o.key] || o.color)}">${def.overlay ? px(v) : fmtPrice(v)}</span>`
                : "";
            })
            .join(" ");
      const short =
        /\(([^)]+)\)$/.exec(def.name)?.[1].split(" / ")[0] || def.name;
      html += `<div class="row ind" data-uid="${ind.uid}" style="${ind.hidden ? "opacity:.45" : ""}"><span class="name">${esc(short)} ${esc(params)}</span><span class="vals">${vals}</span><span class="acts"><button data-act="settings" title="Settings">${ICON.gear}</button><button data-act="hide" title="Show/hide">${ICON.eye}</button><button data-act="remove" title="Remove">${ICON.x}</button></span></div>`;
    }
    for (const note of this.notes || [])
      html += `<div class="row note">${esc(note)}</div>`;
    this.legendEl.innerHTML = html;
    this.legendEl.onclick = (e) => {
      const btn = e.target.closest("[data-act]");
      if (!btn) return;
      const act = btn.dataset.act;
      if (act === "symbol") return this.app.openSymbolSearch();
      if (act === "rmcompare") {
        this.cfg.compare = this.cfg.compare.filter(
          (s) => s !== btn.closest("[data-compare]").dataset.compare,
        );
        this.app.persist();
        return this.load({ keepView: true });
      }
      const uid = btn.closest("[data-uid]")?.dataset.uid;
      const ind = this.cfg.indicators.find((x) => x.uid === uid);
      if (!ind) return;
      if (act === "remove") this.removeIndicator(uid);
      if (act === "hide") {
        ind.hidden = !ind.hidden;
        this.render(false);
        this.app.persist();
      }
      if (act === "settings") this.app.openIndicatorSettings(this, ind);
    };
  }

  // ---------- indicators ----------
  addIndicator(id, params = {}) {
    const uid = newUid();
    this.cfg.indicators.push({ uid, id, params });
    this.render(false);
    this.app.persist();
    return uid;
  }
  removeIndicator(uid) {
    this.cfg.indicators = this.cfg.indicators.filter((x) => x.uid !== uid);
    this.render(false);
    this.app.persist();
  }

  // ---------- drawing tools ----------
  pointAt(p) {
    if (p.paneIndex) return null; // drawings live on the price pane only
    if (!p.point || p.logical == null) return null;
    const logical =
      this.chart.timeScale().coordinateToLogical(p.point.x) ?? p.logical;
    const price = this.main.coordinateToPrice(p.point.y);
    const time = this.timeOfLogical(logical);
    return price == null || time == null ? null : { time, price };
  }

  onClick(p) {
    const tool = this.app.tool;
    if (tool === "anchor-pick") {
      const pick = this.app.pendingAnchor;
      const ind = pick?.pane === this && this.cfg.indicators.find((x) => x.uid === pick.uid);
      const pt = this.pointAt(p);
      if (!ind || !pt) return;
      // Snap to the raw bar under the click (works on Renko/Heikin Ashi too).
      let i = this.bars.findIndex((b) => b.time > pt.time) - 1;
      if (i < 0) i = this.bars.length - 1;
      ind.params = { ...ind.params, [pick.key]: this.bars[i].time };
      this.app.pendingAnchor = null;
      this.app.setTool("cursor");
      this.render(false);
      this.app.persist();
      this.app.toast("Anchored.");
      return;
    }
    if (tool === "replay-pick") {
      const pt = this.pointAt(p);
      if (!pt) return;
      // map the clicked time back to the raw bars (works for Renko/Heikin Ashi too)
      let i = this.bars.findIndex((b) => b.time > pt.time) - 1;
      if (i < 0) i = this.bars.length - 1;
      this.app.setTool("cursor");
      // In a replay, the chart that leads it goes there, and the others follow.
      const lead = this.replay && this.app.panes.find((p) => p.leads && p.run === this.run);
      // A click right of the last candle must not show what comes next.
      const to = lead && Math.min(i, this.replay.index);
      if (!lead) this.startReplay(Math.max(1, i));
      else if (to >= 0) lead.goTo(this.barEnd(this.bars[to]));
      return;
    }
    if (tool === "cursor") {
      if (!p.point) return;
      this.drawings.selected = this.drawings.hitTest(p.point.x, p.point.y);
      this.drawings.update();
      return;
    }
    const def = TOOL_BY_ID[tool];
    const d = this.drawings;
    const pt = this.adjustPoint(this.pointAt(p), d.temp?.points.at(-2), p.mods);
    if (!def || !pt) return;
    if (!d.temp) {
      d.temp = { id: newUid(), type: tool, points: [pt] };
      if (def.points > 1) d.temp.points.push({ ...pt });
    } else {
      d.temp.points[d.temp.points.length - 1] = pt;
      if (d.temp.points.length < def.points) d.temp.points.push({ ...pt });
      else d.temp.done = true;
    }
    if (def.points === 1) d.temp.done = true;
    if (d.temp.done) {
      const item = d.temp;
      delete item.done;
      d.temp = null;
      if (item.type === "text") {
        const text = prompt("Note text:", "");
        if (!text) {
          d.update();
          this.app.setTool("cursor");
          return;
        }
        item.text = text;
      }
      d.items.push(item);
      d.selected = item;
      this.app.saveDrawings(this.cfg.symbol, d.items);
      if (!this.app.settings.stayInDrawMode) this.app.setTool("cursor");
    }
    d.update();
  }

  // Shift locks the line to 45° steps from `anchor`; Ctrl (Cmd on Mac) snaps to the bar's open, high, low or close.
  adjustPoint(pt, anchor, mods) {
    if (!pt || !mods) return pt;
    let { time, price } = pt;
    if (mods.shiftKey && anchor) {
      const a = { x: this.timeToX(anchor.time), y: this.main.priceToCoordinate(anchor.price) };
      const b = { x: this.timeToX(time), y: this.main.priceToCoordinate(price) };
      if (a.x != null && a.y != null && b.x != null && b.y != null) {
        const c = constrain45(a, b);
        const t = this.timeOfLogical(this.chart.timeScale().coordinateToLogical(c.x));
        const pr = this.main.coordinateToPrice(c.y);
        if (t != null) time = c.axis === "v" ? anchor.time : t;
        if (pr != null) price = c.axis === "h" ? anchor.price : pr;
      }
    }
    if ((mods.ctrlKey || mods.metaKey) && this.shown.length) {
      const l = this.logicalOf(time);
      const bar = this.shown[Math.max(0, Math.min(this.shown.length - 1, Math.round(l)))];
      time = bar.time;
      price = snapToOHLC(bar, price);
    }
    return { ...pt, time, price };
  }

  // Cursor tool: drag a drawing to move it, or drag one of its points to resize it.
  startDrag(e) {
    if (this.app.tool !== "cursor" || e.button !== 0) return;
    const r = this.chartEl.getBoundingClientRect();
    const x0 = e.clientX - r.left,
      y0 = e.clientY - r.top;
    if (y0 > this.chart.panes()[0].getHeight()) return;
    const d = this.drawings;
    const handle = d.selected ? d.handleAt(d.selected, x0, y0) : -1;
    const item = handle >= 0 ? d.selected : d.hitTest(x0, y0);
    if (!item) return;
    e.stopPropagation(); // keeps the chart from panning while the drawing moves
    e.preventDefault();
    d.selected = item;
    d.update();
    const orig = item.points.map((p) => ({ ...p }));
    const ts = this.chart.timeScale();
    const move = (ev) => {
      const x = ev.clientX - r.left,
        y = ev.clientY - r.top;
      if (handle >= 0) {
        const pt = this.pointAt({ point: { x, y }, logical: ts.coordinateToLogical(x) });
        const anchor = orig[handle === 0 ? 1 : 0];
        if (pt) item.points[handle] = this.adjustPoint(pt, anchor, ev);
      } else {
        item.points = orig.map((p) => {
          const time = this.timeOfLogical(ts.coordinateToLogical(this.timeToX(p.time) + x - x0));
          const price = this.main.coordinateToPrice(this.main.priceToCoordinate(p.price) + y - y0);
          return time == null || price == null ? p : { ...p, time, price };
        });
      }
      d.update();
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      if (item.points.some((p, i) => p.time !== orig[i].time || p.price !== orig[i].price))
        this.app.saveDrawings(this.cfg.symbol, d.items);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  }

  deleteSelectedDrawing() {
    const d = this.drawings;
    if (!d.selected) return false;
    d.items = d.items.filter((x) => x !== d.selected);
    d.selected = null;
    d.update();
    this.app.saveDrawings(this.cfg.symbol, d.items);
    return true;
  }

  clearDrawings() {
    this.drawings.items = [];
    this.drawings.selected = null;
    this.drawings.temp = null;
    this.drawings.update();
    this.app.saveDrawings(this.cfg.symbol, []);
  }

  setInteractive(on) {
    this.chart.applyOptions({ handleScroll: on, handleScale: on });
    if (on && this.drawings.temp) {
      this.drawings.temp = null;
      this.drawings.update();
    }
  }

  // ---------- live updates ----------
  startLive() {
    this.stopLive();
    if (this.replay || !this.bars.length || isHistory(this.cfg.symbol)) return;
    const ex = exchange(this.cfg.symbol);
    const wsTf = BINANCE_WS_TF[this.cfg.tf];
    if (ex === "BINANCE" && this.provider === "Binance" && wsTf)
      this.openSocket(ticker(this.cfg.symbol).toLowerCase(), wsTf, 0);
    else if (ex === "BINANCE" && this.provider === "Binance futures" && wsTf && wsTf !== "1s")
      this.openSocket(ticker(this.cfg.symbol).toLowerCase().replace(/\.p$/, ""), wsTf, 0, ["wss://fstream.binance.com/ws/"]);
    else this.poll();
  }

  openSocket(sym, interval, hostIdx, hosts = [
    "wss://stream.binance.com:9443/ws/",
    "wss://data-stream.binance.vision/ws/",
  ]) {
    if (hostIdx >= hosts.length) return this.poll();
    let opened = false;
    const ws = new WebSocket(`${hosts[hostIdx]}${sym}@kline_${interval}`);
    this.ws = ws;
    ws.onopen = () => {
      opened = true;
      this.app.setStatus("ok");
    };
    ws.onmessage = (m) => {
      const k = JSON.parse(m.data).k;
      if (k)
        this.merge([
          {
            time: k.t / 1000,
            open: +k.o,
            high: +k.h,
            low: +k.l,
            close: +k.c,
            volume: +k.v,
          },
        ]);
    };
    ws.onclose = () => {
      if (this.ws !== ws) return;
      this.ws = null;
      if (!opened) this.openSocket(sym, interval, hostIdx + 1, hosts);
      else this.liveTimer = setTimeout(() => this.startLive(), 3000);
    };
  }

  poll() {
    const kind = ["BINANCE", "COINBASE", "KRAKEN", "BYBIT", "BLOFIN"].includes(
      exchange(this.cfg.symbol),
    )
      ? 3000
      : 10000;
    const tick = async () => {
      try {
        const r = await api.candles(this.cfg.symbol, this.cfg.tf, 5);
        this.merge(r.candles);
      } catch {
        /* keep trying */
      }
      this.liveTimer = setTimeout(tick, kind);
    };
    this.liveTimer = setTimeout(tick, kind);
  }

  stopLive() {
    clearTimeout(this.liveTimer);
    this.liveTimer = null;
    if (this.ws) {
      const ws = this.ws;
      this.ws = null;
      ws.close();
    }
  }

  merge(newBars) {
    if (!this.bars.length || this.replay) return;
    let changed = false;
    for (const b of newBars) {
      const last = this.bars.at(-1);
      if (b.time === last.time) {
        this.bars[this.bars.length - 1] = b;
        changed = true;
      } else if (b.time > last.time) {
        this.bars.push(b);
        changed = true;
      }
    }
    if (!changed) return;
    const last = this.bars.at(-1);
    this.app.onPrice(this.cfg.symbol, last.close);
    const simple = [
      "candles",
      "hollow",
      "volcandles",
      "bars",
      "line",
      "linemarkers",
      "step",
      "area",
      "baseline",
      "columns",
    ].includes(this.cfg.type);
    if (simple) {
      this.shown = this.bars;
      if (this.times.at(-1) !== this.toChart(last.time))
        this.times.push(this.toChart(last.time));
      this.main.update(this.pointFor(last, this.shown.at(-2)));
      this.volume?.update(this.volPoint(last, this.shown.at(-2)));
      this.paintPriceLine();
    }
    const now = Date.now();
    if (now - (this.mtfCheckedAt || 0) > 60000) {
      this.mtfCheckedAt = now;
      for (const [tf, h] of Object.entries(this.mtf || {})) if (now - h.at > 60000) this.loadMtf(tf);
    }
    if (!simple || now - (this.lastFull || 0) > 1500) {
      this.lastFull = now;
      if (simple) {
        this.renderIndicators();
        this.updateLegend();
      } else this.render(false);
    }
  }

  // ---------- bar replay ----------
  // `replay.clock` is the moment being replayed (UTC seconds) and `replay.index` the last bar that
  // had finished by then. Only stepping moves the clock.
  // `replay.price` is the last price traded by then: a large candle's own close can be hours old.
  // `replay.forming` is the candle under way at that moment, as far as it had got, while candles move.
  startReplay(index) {
    if (!this.bars.length) return;
    this.stopLive();
    clearInterval(this.replayTimer);
    const i = Math.min(Math.max(1, index), this.bars.length - 1);
    const was = this.replay, clock = this.barEnd(this.bars[i]);
    // Jumping ahead carries on the same replay; anything else starts a new one.
    const run = was && clock >= was.clock ? was.run : newRun();
    this.replay = { index: i, clock, run, price: this.bars[i].close, playing: false, dir: 1, speed: was?.speed || 2 };
    if (this.market) Object.assign(this.cfg, { replay: "lead", run });
    this.markClock();
    this.drawReplayBar();
    this.render(false);
    this.app.onReplayStart?.(this, was?.run);
    if (run === was?.run) this.app.onReplayBar?.(this);
  }

  /** Whether candles move as they form. Only recorded markets have prices finer than the candle. */
  get moves() {
    return !!this.market && candlesMove(this.app.settings);
  }
  /** What had traded by `clock`: the last price and the candle under way. A promise when they must load. */
  lookAt(clock) {
    const m = this.market, i = this.finishedBy(clock), bar = this.bars[i], next = this.bars[i + 1];
    const start = next && this.moves ? this.barStart(next) : Infinity;
    const last = bar && this.barEnd(bar) === clock ? { price: bar.close } : priceAt(m, clock);
    const soFar = start < clock ? candleSoFar(m, start, clock) : null;
    return both(last, soFar, (p, c) => ({ price: p?.price ?? bar?.close, guess: !!p?.guess, forming: c && { ...c, time: next.time, forming: true } }));
  }

  setPrice(known) {
    const r = this.replay, at = r.clock, still = () => this.replay === r && r.clock === at;
    Object.assign(r, { pricing: null, forming: null, guess: false, price: known ?? this.bars[r.index]?.close });
    if (!this.market) return;
    const got = this.lookAt(at);
    if (!(got instanceof Promise)) return void Object.assign(r, got);
    // Without an answer the price isn't known: the candle's own close can be hours old.
    const mine = (r.pricing = got.then((x) => void (still() && Object.assign(r, x)), () => void (still() && (r.price = known ?? null))).then(() => {
      if (r.pricing === mine) r.pricing = null;
      if (!still()) return;
      if (r.forming && !this.loading) {
        this.drawTail() || this.render(false, false);
        this.tellNone();
      }
      this.app.panels?.onReplayPrice?.();
    }));
  }
  /** Says so when no candle has begun yet at the replay's moment. */
  tellNone() {
    this.showMsg(this.replay?.index < 0 && !this.replay.forming ? `No ${this.cfg.tf} candle had finished by then.` : "");
  }

  /** The controls sit in one bar under the charts (replay-dock.js). */
  drawReplayBar() {
    this.app.dock?.draw();
  }

  /** "Replay Tue Jun 14, 2022 09:31 NY", with seconds while the clock runs, and whether those are a guess. */
  whenHtml() {
    const t = this.replay.clock, m = this.market;
    const inside = !!m && (t % 60 > 0 || (this.moves && !!this.app.panes.find((p) => p.leads && p.run === this.run)?.replay?.playing));
    const guess = inside && !m.seconds.has(dayAt(m, t).date);
    const text = m
      ? nyText(m, t, inside || parseTf(this.cfg.tf).seconds < 60)
      : new Date(this.axisTime(t) * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: isIntraday(this.cfg.tf) ? "short" : undefined, timeZone: "UTC" });
    const halt = haltAt(m, t);
    const halted = halt ? ` <span class="halted" title="Since ${nyText(m, halt.from, true)}. Nothing trades until it ends.">HALTED${halt.why ? `: ${esc(halt.why)}` : ""}</span>` : "";
    return `Replay ${esc(text)}${halted}${guess ? ' <span class="est" title="This day was recorded in whole minutes. Each minute&#39;s open, high, low and close are real. The way the price moves between them is a likely path, not the real one.">moves inside a minute are estimated</span>' : ""}`;
  }
  drawClock() {
    const el = this.legendEl.querySelector(".when");
    if (el && this.replay) el.innerHTML = this.whenHtml();
    const scan = this.legendEl.querySelector(".scan");
    if (scan && this.replay) scan.textContent = scannerText(this.market, this.replay.clock);
    if (this.app.dock?.lead === this) this.app.dock.tick();
  }

  // Remembers the moment with the layout, so a recorded chart comes back where it was.
  markClock() {
    if (this.market) this.cfg.at = this.replay.clock;
    this.drawClock();
  }

  /** Follow the `lead` chart's replay: show only the bars that had finished by its moment. */
  replayTo(lead) {
    const { clock, run } = lead.replay;
    const known = lead.cfg.symbol === this.cfg.symbol && !lead.replay.pricing ? lead.replay.price : undefined;
    if (this.market) Object.assign(this.cfg, { replay: "follow", at: clock, run });
    if (this.loading) {
      // It goes to this moment when its candles arrive.
      if (this.market) return;
      if (this.replay) Object.assign(this.replay, { clock, run, price: known, follower: true });
      else this.joins = run;
      return;
    }
    if (this.failed) {
      if (this.market && Date.now() >= this.retryAt) return this.load({ keepView: true });
      if (!this.replay) return;
      Object.assign(this.replay, { clock, run, follower: true });
      this.setPrice(known);
      return this.drawReplayBar();
    }
    if (this.market && !this.reaches(clock)) return this.load({ keepView: true });
    const first = !this.replay?.follower;
    if (first) {
      this.stopLive();
      clearInterval(this.replayTimer);
    }
    this.replay = { index: this.finishedBy(clock), clock, run, playing: false, dir: 1, speed: this.replay?.speed || 2, follower: true };
    this.setPrice(known);
    if (first) this.drawReplayBar();
    this.markClock();
    this.tellNone();
    this.refill();
    const { playing } = lead.replay;
    if (!(playing && lead.moves && this.drawTail())) this.render(false, !playing);
  }

  /** Takes over the replay's controls, when its lead chart went away. */
  takeLead() {
    if (this.market) this.cfg.replay = "lead";
    if (this.replay) this.replay.follower = false;
    this.drawReplayBar();
  }
  /** Goes on alone from this moment, as a replay of its own. */
  release() {
    if (!this.follows) return;
    const old = this.run, run = newRun();
    if (this.market) this.cfg.run = run;
    if (this.replay) this.replay.run = run;
    this.takeLead();
    this.app.panels?.moveTrades?.(this.cfg.symbol, old, run);
  }
  /** "Pick a candle" ends with the replay it was for. */
  dropPick() {
    if (this.app.tool === "replay-pick") this.app.setTool("cursor");
  }
  /** Drops the bars at once, before others load: after a replay none of them may show unmasked. */
  clear() {
    clearInterval(this.replayTimer);
    this.dropPick();
    this.replay = null;
    this.resume = 0;
    this.bars = [];
    this.drawReplayBar();
  }

  /**
   * Moves the replay this chart leads to any moment: typed, or picked on a chart or the timeline.
   * It stays the same replay, so linked charts and practice trades go along.
   */
  async goTo(clock) {
    const r = this.replay, m = this.market;
    if (!this.leads || !Number.isFinite(clock)) return;
    if (!m) {
      if (!r || this.loading || this.bars.length < 2) return;
      return this.moveTo(Math.min(Math.max(clock, this.barEnd(this.bars[1])), this.barEnd(this.bars.at(-1))));
    }
    clock = Math.round(Math.min(Math.max(clock, m.days[0].open + 60), closeOf(m, m.days.at(-1))));
    if (parseTf(this.cfg.tf).seconds < 60 && !m.seconds.has(dayAt(m, clock).date))
      return this.app.toast(noSeconds(m), "err");
    this.cfg.at = clock;
    if (this.loading) return; // it goes there when its candles arrive
    if (this.reaches(clock)) return this.moveTo(clock);
    this.resume = r.playing ? r.dir : 0;
    return this.load({ keepView: true });
  }
  /** Asks again for candles that couldn't be loaded, then does `job` if they came. */
  async retry(job) {
    await this.load({ keepView: true });
    if (!this.loading && !this.failed && this.replay) job();
  }

  /** Shows the replay at `clock`, and brings the linked charts and practice trades there. */
  moveTo(clock) {
    const r = this.replay;
    Object.assign(r, { index: this.finishedBy(clock), clock });
    this.setPrice();
    this.markClock();
    this.tellNone();
    this.refill();
    // While it plays, a chart that was moved to look at something else stays there.
    if (!(r.playing && this.moves && this.drawTail())) this.render(false, !r.playing);
    this.app.onReplayBar?.(this);
    if (this.market && !r.playing) this.app.persist();
  }

  replayStep(dir) {
    const r = this.replay;
    if (r && this.failed && !this.loading) return void this.retry(() => this.replayStep(dir));
    if (!r || this.loading || !this.bars.length) return;
    // Halfway through a candle, back means to where that candle started.
    const under = this.bars[r.index + 1], half = dir < 0 && under && this.barStart(under) < r.clock;
    const next = half ? r.index : r.index + dir;
    if (this.bars[next]) return this.moveTo(this.barEnd(this.bars[next]));
    if (dir > 0 ? this.moreAhead : this.moreBehind) return this.refill(); // more are on their way
    this.pause();
    if (this.market) this.app.toast(`That's the ${dir > 0 ? "last" : "first"} recorded ${this.cfg.tf} candle.`);
  }

  /** Plays forwards (`dir` 1) or backwards (-1), or pauses when it already does. */
  toggleReplay(dir = 1) {
    const r = this.replay;
    if (this.loading && this.leads) return this.playNext(this.resume === dir ? 0 : dir);
    if (!r || this.loading) return;
    if (this.failed) return void this.retry(() => this.toggleReplay(dir));
    Object.assign(r, { playing: !(r.playing && r.dir === dir), dir });
    clearInterval(this.replayTimer);
    if (r.playing && this.moves) this.runClock(dir);
    else if (r.playing) this.replayTimer = setInterval(() => this.replayStep(dir), 1000 / r.speed);
    else if (this.market) {
      if (this.moves) for (const p of this.linked) if (p.replay && !p.loading) p.render(false, false);
      this.app.persist();
    }
    this.app.dock?.tick();
  }
  /** This chart and those that follow it. */
  get linked() {
    return this.app.panes.filter((p) => p === this || (p.follows && p.run === this.run));
  }
  /** Seconds of the day for each real one: as picked for this candle size, else about 10 seconds a candle. */
  get liveSpeed() {
    const { tf } = this.cfg;
    return liveSpeed(this.app.settings.liveSpeeds?.[tf], parseTf(tf).seconds);
  }
  /** Lets time run, a little ten times a second, so candles move the way they did while they formed. */
  runClock(dir) {
    let was = performance.now(), due = 0, waiting = false;
    const wait = (job) => {
      waiting = true;
      job.catch((e) => {
        this.pause();
        this.app.toast(`Paused: the next prices couldn't be loaded. ${e.message}`, "err");
      }).finally(() => (waiting = false));
    };
    this.replayTimer = setInterval(() => {
      const now = performance.now(), { linked } = this;
      const spent = Math.min(now - was, 250) / 1000;
      was = now;
      // Every linked chart keeps up: the clock waits for the slowest one's prices.
      if (waiting || linked.some((p) => p.loading || p.replay?.pricing)) return;
      due += spent * this.liveSpeed;
      const secs = Math.floor(due);
      if (!secs) return;
      const to = this.momentAfter(dir * secs);
      if (to instanceof Promise) return wait(to);
      if (to == null) {
        this.pause();
        return this.app.toast(`That's the ${dir > 0 ? "last" : "first"} recorded ${this.cfg.tf} candle.`);
      }
      if (!this.reaches(to) && (dir > 0 ? this.moreAhead : this.moreBehind)) return void (dir > 0 ? this.extend() : this.extendBack());
      const loads = linked.filter((p) => p.market && p.bars.length).map((p) => p.lookAt(to)).filter((x) => x instanceof Promise);
      if (loads.length) return wait(Promise.all(loads));
      due -= secs;
      this.moveTo(to);
    }, 1000 / FRAMES);
  }
  /**
   * The moment `secs` from now (back when negative). It stops at the close, then goes on where trading
   * does. Null at either end of the record, a promise when prices must load first.
   */
  momentAfter(secs) {
    const m = this.market, { clock } = this.replay;
    const go = (bar) => {
      if (!bar) return null;
      const day = dayAt(m, bar.time);
      const to = secs > 0 ? Math.max(bar.time, Math.min(clock + secs, closeOf(m, day))) : Math.min(bar.time + 60, Math.max(clock + secs, day.open));
      // Candles under 1 minute stop with the days that have them.
      return parseTf(this.cfg.tf).seconds >= 60 || m.seconds.has(dayAt(m, to).date) ? to : null;
    };
    const near = nextMinute(m.symbol, clock, Math.sign(secs));
    return near instanceof Promise ? near.then(go) : go(near);
  }
  /** Which way it plays, or will once its candles are there: 1, -1, or 0 when paused. */
  get playing() {
    if (this.loading) return this.resume || 0;
    return this.replay?.playing ? this.replay.dir : 0;
  }
  /** What to do when the candles that are loading arrive: play (1 or -1), or stay paused (0). */
  playNext(dir) {
    this.resume = dir;
    this.app.dock?.tick();
  }
  pause() {
    if (this.loading) this.playNext(0);
    else if (this.replay?.playing) this.toggleReplay(this.replay.dir);
  }
  setSpeed(speed) {
    const r = this.replay;
    if (!r) return;
    if (this.moves) {
      this.app.settings.liveSpeeds = { ...this.app.settings.liveSpeeds, [this.cfg.tf]: speed };
      return this.app.persist(); // the running clock reads it
    }
    r.speed = speed;
    if (!r.playing || this.loading) return;
    r.playing = false;
    this.toggleReplay(r.dir);
  }

  /** Ends the replay. A chart of recorded days goes back to what it showed before. */
  stopReplay() {
    clearInterval(this.replayTimer);
    this.dropPick();
    const wasFollower = this.follows, run = this.run, recorded = isHistory(this.cfg.symbol);
    if (recorded && !wasFollower) this.app.rememberReplay(this);
    this.replay = null;
    delete this.cfg.replay;
    delete this.cfg.run;
    if (recorded) {
      Object.assign(this.cfg, this.app.homeOf(this.cfg));
      for (const k of ["home", "at"]) delete this.cfg[k];
      this.clear();
      this.load();
    } else if (this.failed) this.load();
    else {
      this.showMsg("");
      this.render(true);
      this.startLive();
    }
    this.drawReplayBar();
    if (recorded) this.app.persist();
    if (!wasFollower) this.app.onReplayStop?.(this, run);
  }

  // ---------- export ----------
  screenshot() {
    const canvas = this.chart.takeScreenshot(true);
    const ctx = canvas.getContext("2d");
    ctx.font = `600 14px ${css("--mono")}`;
    ctx.fillStyle = css("--text");
    ctx.fillText(`${ticker(this.cfg.symbol)} · ${this.cfg.tf}`, 12, 22);
    return canvas;
  }

  destroy() {
    this.stopLive();
    clearInterval(this.replayTimer);
    // Whatever is still on its way for this chart comes to nothing.
    Object.assign(this, { loadToken: {}, loading: true, replay: null, resume: 0 });
    this.chart.remove();
  }
}
