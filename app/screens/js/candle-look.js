// How candles are drawn: the original's look settings plus a body switch, separate border and wick
// colours, and colouring by the previous close. An empty colour follows the body's colour.
import { LOOK_DEFAULTS, chartLook } from "../lib/look.js";

export const CANDLE_DEFAULTS = { ...LOOK_DEFAULTS, body: true, prevClose: false, borderUp: "", borderDown: "", wickUp: "", wickDown: "" };

const HEX = /^#[0-9a-f]{6}$/i;
const CLEAR = "rgba(0,0,0,0)";

export function candleLook(look, theme) {
  const saved = look || {};
  const l = chartLook(saved, theme);
  const own = (v, body) => (HEX.test(v || "") ? v : body);
  return {
    ...l,
    body: saved.body !== false,
    prevClose: !!saved.prevClose,
    borderUp: own(saved.borderUp, l.up),
    borderDown: own(saved.borderDown, l.down),
    wickUp: own(saved.wickUp, l.up),
    wickDown: own(saved.wickDown, l.down),
  };
}

/** Is this an up candle? Against its own open, or the candle before it when that setting is on. */
export const rising = (bar, before, look) => bar.close >= (look.prevClose && before ? before.close : bar.open);

/** One candle's colours. `paint` is an indicator's bar colour, which wins over the settings. */
export function candleColors(bar, before, look, paint) {
  const up = rising(bar, before, look);
  return {
    color: look.body ? paint || (up ? look.up : look.down) : CLEAR,
    borderColor: paint || (up ? look.borderUp : look.borderDown),
    wickColor: paint || (up ? look.wickUp : look.wickDown),
  };
}
