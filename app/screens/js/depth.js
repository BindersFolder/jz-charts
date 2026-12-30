// The order book (Level 2) and the tape of a recorded stock, beside the charts. Both stand at the
// replay's moment: what is asked for ends there, and what is on screen from later goes at once.
import { api, fmtNum } from "./api.js";
import { covers, haltAt, nyText } from "./history.js";

const LEVELS = 10;
const TRADES = 60;

/**
 * Keeps a book and a tape up to the clock and never past it. One question at a time, always for the
 * clock as it is then: at a fast speed the moments in between are skipped, not queued.
 */
export class DepthFeed {
  constructor(ask, draw) {
    Object.assign(this, { ask, draw, symbol: null, clock: null, asking: false });
    this.empty();
  }
  empty() {
    Object.assign(this, { book: null, trades: [], error: "", asked: null });
  }
  follow(symbol, clock) {
    if (symbol !== this.symbol || clock == null) this.empty();
    Object.assign(this, { symbol, clock });
    // The replay went back. A book saved by then is still the right one, a later one isn't.
    if (this.book?.at > clock) this.book = null;
    if (this.trades.at(-1)?.[0] >= clock) this.trades = this.trades.filter(([t]) => t < clock);
    this.draw(this);
    return this.next();
  }
  async next() {
    const { symbol, clock } = this;
    if (this.asking || symbol == null || clock == null || this.asked === clock) return;
    this.asking = true;
    this.asked = clock;
    let got = null, error = "";
    try {
      got = await this.ask(symbol, clock);
    } catch (e) {
      error = e.message;
    }
    this.asking = false;
    if (symbol === this.symbol) {
      // An answer for a moment the replay has gone back from is the future by now.
      if (got && got.to <= this.clock) Object.assign(this, { book: got.book, trades: got.trades, error });
      else if (error) Object.assign(this, { book: null, trades: [], error });
      this.draw(this);
    }
    return this.next();
  }
}

/** A stock's price: in cents, or in its smaller steps where it has them. */
export const priceText = (m, v) => v.toFixed(Math.abs(v * 100 - Math.round(v * 100)) < 1e-6 ? m.decimals : 4);
export const sizeText = (n) => (n >= 1e6 ? fmtNum(n) : n.toLocaleString("en-US"));

const node = (tag, cls, parent, text) => {
  const el = document.createElement(tag);
  if (cls) el.className = cls;
  if (text) el.textContent = text;
  parent?.append(el);
  return el;
};
// The rows stay and only what changed is written: this runs ten times a second.
const put = (el, text) => {
  if (el.textContent !== text) el.textContent = text;
};

export class DepthPanel {
  /** `button` turns both panels on and off. It is there only for a stock whose book was recorded. */
  constructor(app, button) {
    Object.assign(this, { app, button });
    this.el = node("aside", "depth hidden");
    this.el.ariaLabel = "Level 2 and tape";
    const part = (cls, name, note, title) => {
      const box = node("section", cls, this.el), head = node("div", "dp-head", box);
      node("b", "", head, name);
      node("span", "", head, note).title = title;
      return box;
    };
    const book = part("dp-book", "Level 2", "Nasdaq's own book only", "Orders resting on Nasdaq itself. Those on other exchanges and in dark pools are not in it, so there was more for sale and wanted than this.");
    this.note = node("div", "dp-note", book);
    const sides = node("div", "dp-sides", book);
    // The ask side is the mirror of the bid side, so the two best prices meet in the middle.
    const side = (cls, names) => {
      const box = node("div", cls, sides), row = (c) => {
        const el = node("div", c, box), cells = ["n", "size", "price"].map((k) => node("span", k));
        el.append(...(cls === "asks" ? [...cells].reverse() : cells));
        return { el, cells };
      };
      row("dp-row dp-names").cells.forEach((c, i) => put(c, names[i]));
      return Array.from({ length: LEVELS }, () => row("dp-row"));
    };
    this.bids = side("bids", ["#", "Size", "Bid"]);
    this.asks = side("asks", ["#", "Size", "Ask"]);
    const tape = part("dp-tape", "Tape", "Nasdaq's own trades only", "Green: a buyer took an offer. Red: a seller hit a bid. Grey: not known, as in an auction or against a hidden order.");
    const list = node("div", "dp-list", tape);
    this.rows = Array.from({ length: TRADES }, () => {
      const el = node("div", "dp-trade", list);
      return { el, cells: ["time", "price", "size"].map((k) => node("span", k, el)) };
    });
    document.querySelector(".main .center").after(this.el);
    this.feed = new DepthFeed((symbol, to) => api.get(`/api/depth?symbol=${encodeURIComponent(symbol)}&to=${to}&trades=${TRADES}`), () => this.draw());
  }

  get on() {
    return this.app.settings.depth !== false;
  }
  toggle() {
    this.app.settings.depth = !this.on;
    this.app.persist();
  }

  /** Goes to the moment of the replay `lead` leads, for the stock on the active chart when that is in it too. */
  follow(lead) {
    const { active } = this.app;
    const m = lead && (active?.run === lead.run && active.market?.depth ? active.market : lead.market);
    this.button.classList.toggle("hidden", !m?.depth);
    this.button.classList.toggle("on", this.on);
    this.market = m?.depth && this.on ? m : null;
    this.el.classList.toggle("hidden", !this.market);
    // A linked chart may still be on the day the replay has just left: its last book is not of this moment.
    this.feed.follow(this.market?.symbol ?? null, this.market && covers(m, lead.moment) ? lead.moment : null);
  }

  /** Hidden or not: without a stock the rows are emptied, so none of them outlives its moment. */
  draw() {
    const { market: m, feed } = this;
    const { bids = [], asks = [] } = feed.book ?? {};
    const most = Math.max(1, ...bids.map((l) => l[1]), ...asks.map((l) => l[1]));
    for (const [rows, levels] of [[this.bids, bids], [this.asks, asks]])
      rows.forEach(({ el, cells }, i) => {
        const [price, size, orders] = levels[i] ?? [];
        [orders ? String(orders) : "", size ? sizeText(size) : "", size ? priceText(m, price) : ""].forEach((text, k) => put(cells[k], text));
        el.style.setProperty("--w", size ? `${Math.max(1, Math.round((size / most) * 100))}%` : "0%");
      });
    put(this.note, this.noteText(m, bids[0]?.[0], asks[0]?.[0]));
    this.rows.forEach(({ el, cells }, i) => {
      const [t, price, size, side] = feed.trades.at(-1 - i) ?? [];
      const cls = `dp-trade${side > 0 ? " up" : side < 0 ? " down" : ""}`;
      if (el.className !== cls) el.className = cls;
      [t ? nyText(m, t, true).slice(-11, -3) : "", t ? priceText(m, price) : "", t ? sizeText(size) : ""].forEach((text, k) => put(cells[k], text));
    });
  }
  noteText(m, bid, ask) {
    const { feed } = this, halt = haltAt(m, feed.clock);
    if (feed.error) return feed.error;
    if (halt) return `Halted${halt.why ? `: ${halt.why}` : ""}. Orders can still come and go.`;
    if (bid == null && ask == null) return feed.book ? "No orders" : "";
    if (bid == null || ask == null) return "Orders on one side only";
    return ask > bid ? `Spread ${priceText(m, ask - bid)}` : "Bid and ask overlap";
  }
}
