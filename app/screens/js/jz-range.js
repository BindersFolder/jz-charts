// JZ Charts: range buttons (1H ... 1Y, ALL, Custom) in a strip under the charts.
// Added at build time by app/build.sh to the staged copy of the screens; reference/ is never edited.
//
// A range shows that much recent history on the active chart and picks a candle size for it
// (1H, 2H: 1m; 4H, 12H: 5m; 1D: 15m; 1W, 1M, 3M: 1h; 6M: 4h; 1Y: 1D; ALL keeps the current one).
// Change the candle size while a range is on and that choice is remembered for that range.
// Option-click a range to forget the choice and go back to the automatic candle size.
// The range sticks to the chart: it is applied again after a symbol or candle-size change.

const RANGES = [
  ["1H", 3600, "1m"],
  ["2H", 7200, "1m"],
  ["4H", 14400, "5m"],
  ["12H", 43200, "5m"],
  ["1D", 86400, "15m"],
  ["1W", 7 * 86400, "1h"],
  ["1M", 30 * 86400, "1h"],
  ["3M", 91 * 86400, "1h"],
  ["6M", 182 * 86400, "4h"],
  ["1Y", 365 * 86400, "1D"],
  ["ALL", Infinity, null],
];
const BY_KEY = Object.fromEntries(RANGES.map((r) => [r[0], r]));
const CUSTOM_HINT = "Any span: 90m, 36h, 10D, 2W, 3M, 1Y";

// Custom spans: m = minutes, h, D, W, M or mo = months, Y. Lower-case d/w/y work too.
function parseSpan(text) {
  const m = /^(\d+(?:\.\d+)?)\s*(m|min|h|d|w|mo|M|y)$/i.exec(text.trim());
  if (!m) return null;
  const n = Number(m[1]);
  let u = m[2];
  if (u === "M" || u.toLowerCase() === "mo") u = "mo";
  else if (u.toLowerCase() === "min" || u === "m") u = "m";
  else u = u.toLowerCase();
  const sec = { m: 60, h: 3600, d: 86400, w: 7 * 86400, mo: 30 * 86400, y: 365 * 86400 }[u];
  if (!(n > 0) || !sec) return null;
  return n * sec;
}

function autoTfForSpan(sec) {
  if (sec <= 2 * 3600) return "1m";
  if (sec <= 12 * 3600) return "5m";
  if (sec <= 86400) return "15m";
  if (sec <= 92 * 86400) return "1h";
  if (sec <= 183 * 86400) return "4h";
  return "1D";
}

// cfg.range is "1H" ... "ALL", or "C:<text>" for a custom span.
function spanOf(range) {
  if (!range) return null;
  if (range.startsWith("C:")) return parseSpan(range.slice(2));
  return BY_KEY[range]?.[1] ?? null;
}
function prefKey(range) {
  return range.startsWith("C:") ? "Custom" : range;
}
function autoTf(range) {
  if (range.startsWith("C:")) return autoTfForSpan(spanOf(range));
  return BY_KEY[range]?.[2] ?? null;
}

function human(sec) {
  const units = [["Y", 365 * 86400], ["M", 30 * 86400], ["W", 7 * 86400], ["D", 86400], ["h", 3600], ["m", 60]];
  for (const [u, s] of units) if (sec >= s) return `${Math.round((sec / s) * 10) / 10}${u}`;
  return `${Math.round(sec)}s`;
}

function css() {
  const s = document.createElement("style");
  s.textContent = `
.jz-range { display: flex; align-items: center; gap: 1px; height: 30px; flex: none;
  padding: 0 8px; border-top: 1px solid var(--border); background: var(--bg);
  overflow-x: auto; overflow-y: hidden; }
.jz-range::-webkit-scrollbar { height: 0; }
.jz-range .lbl { color: var(--muted); font-size: 12px; margin-right: 6px; flex: none; }
.jz-range button { height: 24px; min-width: 32px; border: 0; border-radius: 4px; background: transparent;
  color: inherit; cursor: pointer; padding: 0 6px; font: inherit; font-size: 12px; flex: none; }
.jz-range button:hover { background: var(--hover); }
.jz-range button.active { color: var(--accent); background: var(--accent-soft); }
.jz-range input { width: 64px; height: 22px; margin-left: 4px; border: 1px solid var(--border); border-radius: 4px;
  background: var(--input); color: inherit; padding: 0 6px; text-align: center; font: inherit; font-size: 12px; flex: none; }
.jz-range input.on { border-color: var(--accent); color: var(--accent); }
.jz-range .note { color: var(--muted); font-size: 12px; margin-left: 10px; white-space: nowrap; flex: none; }`;
  document.head.appendChild(s);
}

function start(app) {
  app.state.rangeTf ||= {};
  const prefs = app.state.rangeTf;

  const bar = document.createElement("div");
  bar.className = "jz-range";
  bar.innerHTML =
    `<span class="lbl">Range</span>` +
    RANGES.map(([k]) => `<button data-range="${k}">${k}</button>`).join("") +
    `<input class="jz-custom" placeholder="Custom" title="${CUSTOM_HINT}. Enter to apply." size="6">` +
    `<span class="note"></span>`;
  const center = document.getElementById("grid").parentElement;
  center.insertBefore(bar, document.getElementById("bottom"));
  const input = bar.querySelector(".jz-custom");
  const note = bar.querySelector(".note");

  const tfFor = (range) => prefs[prefKey(range)] || autoTf(range);

  // Show the chosen span on a pane. Called after every load and when a range is picked.
  function apply(pane) {
    const range = pane?.cfg.range;
    if (!range || !pane.shown?.length) return;
    const shown = pane.shown;
    const n = shown.length;
    const ts = pane.chart.timeScale();
    const span = spanOf(range);
    if (span == null) return;
    if (span === Infinity) {
      ts.setVisibleLogicalRange({ from: -1, to: n + 2 });
      if (pane === app.active) note.textContent = "";
      return;
    }
    const last = shown[n - 1].time;
    const startT = last - span;
    let i = 0;
    while (i < n && shown[i].time <= startT) i++;
    if (i >= n) i = n - 1;
    const pad = Math.max(2, Math.round((n - i) * 0.04));
    ts.setVisibleLogicalRange({ from: i - 0.5, to: n - 1 + pad });
    if (pane === app.active) {
      const have = last - shown[0].time;
      note.textContent =
        i === 0 && have < span * 0.9
          ? `Only ${human(have)} of history loaded at ${pane.cfg.tf} candles`
          : "";
    }
  }

  function sync() {
    const p = app.active;
    const range = p?.cfg.range || "";
    bar.querySelectorAll("button[data-range]").forEach((b) => {
      const k = b.dataset.range;
      b.classList.toggle("active", k === range);
      const tf = tfFor(k);
      const mine = prefs[k] ? "your choice" : "auto";
      b.title =
        k === "ALL"
          ? "Everything loaded" + (prefs.ALL ? `, ${prefs.ALL} candles (your choice)` : ", current candle size") + ". Option-click: automatic."
          : `Last ${k}, ${tf} candles (${mine}). Option-click: automatic candle size.`;
    });
    const custom = range.startsWith("C:");
    input.classList.toggle("on", custom);
    if (custom && document.activeElement !== input) input.value = range.slice(2);
    if (!custom && document.activeElement !== input) input.value = "";
    if (!range) note.textContent = "";
  }

  let internal = false;
  function pick(range, { reset = false } = {}) {
    const p = app.active;
    if (!p) return;
    if (reset) delete prefs[prefKey(range)];
    p.cfg.range = range;
    const tf = tfFor(range);
    if (tf && tf !== p.cfg.tf) {
      internal = true;
      try {
        app.setTf(tf); // loads; onPaneLoaded applies the range
      } finally {
        internal = false;
      }
    } else {
      apply(p);
      app.persist();
    }
    sync();
  }

  bar.addEventListener("click", (e) => {
    const k = e.target.dataset?.range;
    if (k) pick(k, { reset: e.altKey });
  });
  input.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      input.value = "";
      input.blur();
      return;
    }
    if (e.key !== "Enter") return;
    const text = input.value.trim();
    if (!text) return;
    if (parseSpan(text) == null) {
      app.toast?.(`"${text}" isn't a span. ${CUSTOM_HINT}`, "err");
      return;
    }
    pick(`C:${text}`, { reset: e.altKey });
    input.blur();
  });

  // A manual candle-size change while a range is on: remember it for that range.
  const setTf = app.setTf.bind(app);
  app.setTf = (tf) => {
    const range = app.active?.cfg.range;
    if (!internal && range) prefs[prefKey(range)] = tf;
    setTf(tf);
    sync();
  };
  const onPaneLoaded = app.onPaneLoaded.bind(app);
  app.onPaneLoaded = (pane) => {
    onPaneLoaded(pane);
    apply(pane);
    if (pane === app.active) sync();
  };
  const syncToolbar = app.syncToolbar.bind(app);
  app.syncToolbar = () => {
    syncToolbar();
    sync();
  };

  // Panes that finished loading before this ran.
  for (const p of app.panes) apply(p);
  sync();
}

css();
(function wait(tries = 0) {
  const app = window.app;
  if (app?.panes?.length && app.active && document.getElementById("bottom")) start(app);
  else if (tries < 600) setTimeout(() => wait(tries + 1), 50);
  else console.warn("jz-range: the app never finished starting; range buttons not added");
})();
