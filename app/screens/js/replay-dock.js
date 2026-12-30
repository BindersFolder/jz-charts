// The replay controls: one bar under the charts, so it never covers a candle or an indicator.
// It moves the replay of the active chart, or the only one there is. When a replay of recorded
// days ends, the bar stays to offer the way back.
import { isIntraday, parseTf } from "../lib/series.js";
import { ticker } from "./api.js";
import { closeOf, dayAt, dayOn, isHistory, lastWhere, moment, nyText } from "./history.js";
import { liveSpeeds } from "./replay-speed.js";
import { DepthPanel } from "./depth.js";

const svg = (d) => `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${d}"/></svg>`;
const ICON = {
  rewind: svg("M12 5v14L2 12zM22 5v14l-10-7z"),
  back: svg("M20 5v14L9 12zM4 5h3v14H4z"),
  play: svg("M6 4v16l14-8z"),
  pause: svg("M6 4h4v16H6zM14 4h4v16h-4z"),
  fwd: svg("M4 5v14l11-7zM17 5h3v14h-3z"),
};
const SPEEDS = [0.5, 1, 2, 5, 10, 20];
const liveText = (s) => (s === 1 ? "Real time" : s < 60 ? `${s}x` : s < 3600 ? `${s / 60} min/s` : "1 hour/s");
const pad = (n) => String(n).padStart(2, "0");

export class ReplayDock {
  constructor(app) {
    this.app = app;
    this.el = document.createElement("div");
    this.el.className = "replay-dock hidden";
    this.el.innerHTML = `
      <div class="rd-when">
        <b class="rd-name"></b>
        <input type="date" data-r="date" aria-label="Day">
        <input type="time" data-r="time" step="1" aria-label="Time">
        <button data-r="go" title="Go to this day and time (Enter)">Go</button>
        <span class="rd-edge" data-r="from"></span>
        <input type="range" data-r="line" min="0" max="1" step="1" aria-label="Move through the day">
        <span class="rd-edge" data-r="to"></span>
      </div>
      <div class="rd-moves">
        <button data-r="rewind" title="Play backwards">${ICON.rewind}</button>
        <button data-r="back" title="Back one candle">${ICON.back}</button>
        <button data-r="play" class="play" title="Play / pause">${ICON.play}</button>
        <button data-r="fwd" title="Forward one candle">${ICON.fwd}</button>
        <select data-r="speed"></select>
        <label title="Candles grow as they trade, the way a live chart does. Without the tick, whole candles appear one at a time."><input type="checkbox" data-r="live"> Live candles</label>
        <button data-r="scan" title="Go to the moment your scanner first showed it with 4 of 5 or more">Start when it hit my scanner</button>
        <button data-r="pick" title="Click a candle to go back to it">Pick a candle</button>
        <button data-r="next" title="The next trading day, at the same start time">Next day</button>
        <button data-r="day" title="Another market, day, time or candle size">Change…</button>
        <button data-r="trade" title="Practice orders that fill at the replayed prices">Practice trade</button>
        <button data-r="depth" title="Show or hide Nasdaq's order book and its trades at this moment">Level 2</button>
        <button data-r="jzt" title="Open this moment on JZ Terminal's Replay page">JZ Terminal</button>
        <label title="Move every chart in the layout to the same moment"><input type="checkbox" data-r="sync"> All charts</label>
        <button data-r="exit" title="End the replay and go back to your own charts">Exit</button>
      </div>
      <div class="rd-over">
        <span data-r="was"></span>
        <button data-r="resume" class="play">Resume replay</button>
        <button data-r="other">Another day…</button>
        <button data-r="forget" title="Close this bar">✕</button>
      </div>`;
    document.getElementById("grid").after(this.el);
    this.at = Object.fromEntries([...this.el.querySelectorAll("[data-r]")].map((x) => [x.dataset.r, x]));
    this.name = this.el.querySelector(".rd-name");
    this.depth = new DepthPanel(app, this.at.depth);
    this.bind();
  }

  bind() {
    const { at, app } = this;
    this.el.addEventListener("click", (e) => {
      const act = e.target.closest("button[data-r]")?.dataset.r;
      const lead = this.lead;
      if (act === "resume") return app.resumeReplay();
      if (act === "other") return app.openReplay();
      if (act === "forget") return app.forgetReplay();
      if (!act || !lead) return;
      if (act === "go") this.typed();
      if (act === "rewind") lead.toggleReplay(-1);
      if (act === "back") lead.replayStep(-1);
      if (act === "play") lead.toggleReplay();
      if (act === "fwd") lead.replayStep(1);
      if (act === "scan") lead.goTo(lead.market.scanner[0].from);
      if (act === "pick") app.pickReplayBar(true);
      if (act === "next") app.nextHistoryDay(lead);
      if (act === "day") this.other(lead);
      if (act === "trade") {
        if (app.active?.run !== lead.run) app.setActive(lead);
        app.panels?.showBottom("paper");
      }
      if (act === "depth") {
        this.depth.toggle();
        this.depth.follow(lead);
      }
      if (act === "jzt") app.openInTerminal(lead);
      if (act === "exit") lead.stopReplay();
    });
    at.speed.onchange = () => this.lead?.setSpeed(Number(at.speed.value));
    at.live.onchange = () => app.setLiveCandles(at.live.checked);
    at.sync.onchange = () => this.lead && app.linkReplay(this.lead, at.sync.checked);

    // A typed moment waits for Enter, Go or leaving the boxes: moving at each digit would jump about.
    for (const box of [at.date, at.time]) {
      box.addEventListener("input", () => this.setTyping(true));
      box.addEventListener("keydown", (e) => {
        if (e.key === "Enter") {
          box.blur(); // first, so the box shows the replay's time again
          this.typed();
        }
        if (e.key === "Escape") {
          this.setTyping(false);
          box.blur();
          this.tick();
        }
      });
      box.addEventListener("blur", (e) => {
        if (![at.date, at.time, at.go].includes(e.relatedTarget)) this.typed();
      });
    }
    at.line.oninput = () => {
      const { lead } = this;
      this.sliding ||= lead && { ...this.lineOf(lead), lead, run: lead.run, from: this.lineAt };
      if (this.sliding) this.showTime(lead, this.sliding.at(Number(at.line.value)));
    };
    const slid = () => {
      const line = this.sliding, to = Number(at.line.value);
      this.sliding = null;
      if (line && to !== line.from) line.lead.goTo(line.at(to));
      if (line) this.tick();
    };
    at.line.onchange = slid;
    // Let go where it started, and the browser reports no change.
    for (const end of ["pointerup", "pointercancel"]) window.addEventListener(end, () => this.sliding && setTimeout(slid));
    at.line.addEventListener("blur", slid);

    this.el.addEventListener("wheel", (e) => this.wheel(e, this.lead), { passive: false });
    // On a chart the plain wheel zooms, so stepping there takes the Option key.
    document.getElementById("grid").addEventListener(
      "wheel",
      (e) => {
        if (!e.altKey) return;
        const pane = app.panes.find((p) => p.el.contains(e.target));
        const lead = pane?.run && app.panes.find((p) => p.leads && p.run === pane.run);
        if (lead) this.wheel(e, lead);
      },
      { passive: false, capture: true },
    );
  }

  /** One candle per notch, which can be a move of only 4 when turned slowly. A trackpad's many small moves add up to one. */
  wheel(e, lead) {
    if (!lead?.replay) return;
    e.preventDefault();
    e.stopPropagation();
    const move = (Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY) * (e.deltaMode === 1 ? 20 : 1);
    const now = performance.now();
    if (now - (this.wheelAt || 0) > 250 || Math.sign(move) !== Math.sign(this.rolled || 0)) this.rolled = Math.sign(move) * (Math.abs(move) < 3 ? 20 : 40);
    this.wheelAt = now;
    this.rolled += move;
    if (Math.abs(this.rolled) < 40) return;
    const dir = Math.sign(this.rolled);
    this.rolled = dir;
    lead.pause();
    lead.replayStep(dir);
  }

  /** The chart whose replay the bar moves. */
  get lead() {
    const { panes, active } = this.app;
    return panes.find((p) => p.leads && p.run === active?.run) ?? panes.find((p) => p.leads);
  }

  /** What the timeline covers: a trading day, the whole record for large candles, or a live chart's bars. */
  lineOf(lead) {
    const m = lead.market, t = lead.moment;
    if (!m) {
      const last = lead.bars.length - 1;
      return { min: 1, max: last, now: lead.replay?.index ?? 1, at: (i) => lead.barEnd(lead.bars[i]), from: "", to: "" };
    }
    if (!isIntraday(lead.cfg.tf)) {
      const last = m.days.length - 1, year = (d) => d.date.slice(0, 7);
      return { min: 0, max: last, now: m.days.indexOf(dayAt(m, t)), at: (i) => closeOf(m, m.days[i]), from: year(m.days[0]), to: year(m.days[last]) };
    }
    const { open } = dayAt(m, t), step = Math.max(1, Math.min(60, parseTf(lead.cfg.tf).seconds));
    return { min: step, max: m.length, step, now: t - open, at: (s) => open + s, from: m.stock ? "04:00" : "18:00", to: m.stock ? "20:00" : "17:00", day: true };
  }

  setTyping(on) {
    // Clicking another chart ends the typing, but the time is still for the chart it was typed for.
    if (on && !this.typing) this.typedFor = this.lead;
    this.typing = on;
    this.el.classList.toggle("typing", on);
  }

  /** Goes to the typed day and time. */
  typed() {
    if (!this.typing) return;
    const lead = this.typedFor, { date, time } = this.at;
    this.setTyping(false);
    // A box with a part left empty has no value: nothing to go to.
    if (!lead?.leads || !this.app.panes.includes(lead) || !date.value) return this.tick();
    const m = lead.market, big = !isIntraday(lead.cfg.tf);
    if (!big && !time.value) return this.tick();
    if (!m) {
      const typed = Date.parse(`${date.value}T${big ? "23:59:59" : time.value}Z`) / 1000;
      const bar = big && lead.bars[lastWhere(lead.bars, (b) => b.time <= typed)];
      if (!big || bar) lead.goTo(big ? lead.barEnd(bar) : typed - lead.shiftAt(typed));
      return this.tick();
    }
    const [h, min, s = 0] = big ? [17, 0] : time.value.split(":").map(Number);
    const day = dayOn(m, date.value);
    if (day.date !== date.value) this.app.toast(`Nothing traded on ${date.value}, so this is ${day.date}.`);
    // No futures trade from 5 to 6 pm: that hour means the close.
    const at = Math.min(moment(m, day.date, `${pad(h)}:${pad(min)}`) + s, closeOf(m, day));
    lead.goTo(big ? closeOf(m, day) : at);
    this.tick();
  }

  other(lead) {
    if (!lead.market) return this.app.pickReplayBar();
    this.app.setActive(lead);
    this.app.openReplay(lead.cfg.symbol);
  }

  /** Redraws the bar after a replay started, ended or changed hands. */
  draw() {
    const { app, at } = this, lead = this.lead, was = !lead && app.state.lastReplay;
    this.depth.follow(lead);
    this.el.classList.toggle("hidden", !lead && !was);
    this.el.classList.toggle("over", !lead);
    if (was) {
      const c = was.charts[0];
      at.was.textContent = `Replay ended: ${ticker(c.symbol)}, ${was.text}`;
    }
    if (!lead) {
      this.setTyping(false);
      this.sliding = null;
      return;
    }
    if (this.sliding && (this.sliding.lead !== lead || this.sliding.run !== lead.run)) this.sliding = null;
    const m = lead.market, big = !isIntraday(lead.cfg.tf);
    if (this.market !== m) {
      // Another market: a day or time being typed was for the one before.
      this.market = m;
      this.setTyping(false);
      for (const box of [at.date, at.time]) box.blur();
    }
    for (const [k, on] of [["next", m], ["jzt", m && !m.stock], ["scan", m?.scanner?.length], ["time", !big]]) at[k].classList.toggle("hidden", !on);
    at.sync.parentElement.classList.toggle("hidden", app.panes.length < 2);
    at.sync.checked = app.panes.some((p) => p.follows && p.run === lead.run);
    at.live.parentElement.classList.toggle("hidden", !m);
    at.live.checked = lead.moves;
    const { moves } = lead, speeds = moves ? liveSpeeds(parseTf(lead.cfg.tf).seconds) : SPEEDS, offered = `${moves} ${speeds}`;
    if (this.offered !== offered) {
      this.offered = offered;
      at.speed.innerHTML = speeds.map((s) => `<option value="${s}">${moves ? liveText(s) : `${s}x`}</option>`).join("");
      at.speed.title = moves ? "How fast time runs" : "Candles per second";
    }
    at.speed.value = String(lead.moves ? lead.liveSpeed : (lead.replay?.speed ?? 2));
    // A recorded stock has one day: another one is another chart, picked with Change.
    at.date.disabled = !!m?.stock;
    at.date.title = m?.stock ? "Pick another stock or day with Change" : m ? "Trading day. It opens at 6 PM New York time the evening before." : "Day";
    [at.next.textContent, at.next.title] = m?.stock ? ["Random stock", "Another stock and day you didn't choose, at the same start time"] : ["Next day", "The next trading day, at the same start time"];
    at.time.title = m ? "New York time" : this.app.settings.utc ? "UTC" : "Your time";
    [at.date.min, at.date.max] = m ? [m.days[0].date, m.days.at(-1).date] : ["", ""];
    this.tick();
  }

  /** Shows the replay's moment. What is being typed or dragged stays as it is. */
  tick() {
    const lead = this.lead, { at } = this;
    this.depth.follow(lead);
    if (!lead || lead.moment == null || (isHistory(lead.cfg.symbol) && !lead.market)) return;
    const state = lead.playing;
    if (this.state !== state) {
      this.state = state;
      at.play.innerHTML = state > 0 ? ICON.pause : ICON.play;
      at.rewind.innerHTML = state < 0 ? ICON.pause : ICON.rewind;
    }
    at.rewind.classList.toggle("on", state < 0);
    this.name.textContent = `${ticker(lead.cfg.symbol)} ${lead.cfg.tf}`;
    if (this.sliding) return;
    const line = this.lineOf(lead);
    this.el.classList.toggle("day", !!line.day);
    Object.assign(at.line, { min: line.min, max: line.max, step: line.step || 1 });
    at.line.value = line.now;
    this.lineAt = Number(at.line.value);
    [at.from.textContent, at.to.textContent] = [line.from, line.to];
    this.showTime(lead, lead.moment);
  }

  showTime(lead, t) {
    const { at } = this, m = lead.market, busy = document.activeElement;
    if (this.typing || busy === at.date || busy === at.time) return;
    if (m) {
      at.date.value = dayAt(m, t).date;
      at.time.value = nyText(m, t, true).slice(-11, -3);
      return;
    }
    const d = new Date(lead.axisTime(t) * 1000).toISOString();
    [at.date.value, at.time.value] = [d.slice(0, 10), d.slice(11, 19)];
  }
}
