// Volume candles: each candle is as wide as its volume. The busiest tenth of the candles in view
// fill their slot and the rest are drawn in proportion, so one huge bar doesn't thin out the others.
const LW = window.LightweightCharts;

/** Widths from 0 to 1 for the volumes in view. Without volume (forex, say) every candle is equal. */
export function volumeWidths(volumes) {
  const sorted = volumes.filter((v) => v > 0).sort((a, b) => a - b);
  const full = sorted[Math.floor((sorted.length - 1) * 0.9)];
  return volumes.map((v) => (full ? Math.min(1, Math.max(0, v || 0) / full) : 0.8));
}

class Renderer {
  draw(target, toY) {
    const { data, options } = this;
    if (!data?.bars.length || !data.visibleRange) return;
    const { from, to } = data.visibleRange;
    const bars = data.bars.slice(from, to);
    const widths = volumeWidths(bars.map((b) => b.originalData.volume));
    target.useBitmapCoordinateSpace(({ context: ctx, horizontalPixelRatio: hr, verticalPixelRatio: vr }) => {
      const slot = data.barSpacing * hr * 0.92;
      const wick = Math.max(1, Math.floor(hr));
      bars.forEach((bar, i) => {
        const d = bar.originalData;
        const [open, high, low, close] = [d.open, d.high, d.low, d.close].map((p) => Math.round(toY(p) * vr));
        const x = Math.round(bar.x * hr);
        const w = Math.max(wick, Math.round(slot * widths[i]));
        const left = x - Math.floor(w / 2);
        const top = Math.min(open, close);
        const tall = Math.max(wick, Math.abs(close - open));
        if (options.wickVisible) {
          ctx.fillStyle = d.wickColor;
          ctx.fillRect(x - Math.floor(wick / 2), high, wick, top - high);
          ctx.fillRect(x - Math.floor(wick / 2), top + tall, wick, low - top - tall);
        }
        ctx.fillStyle = bar.barColor;
        ctx.fillRect(left, top, w, tall);
        if (!options.borderVisible) return;
        ctx.fillStyle = d.borderColor;
        if (w <= 2 * wick || tall <= 2 * wick) return ctx.fillRect(left, top, w, tall);
        ctx.fillRect(left, top, w, wick);
        ctx.fillRect(left, top + tall - wick, w, wick);
        ctx.fillRect(left, top, wick, tall);
        ctx.fillRect(left + w - wick, top, wick, tall);
      });
    });
  }
}

export class VolumeCandles {
  view = new Renderer();
  renderer() {
    return this.view;
  }
  update(data, options) {
    Object.assign(this.view, { data, options });
  }
  priceValueBuilder(d) {
    return [d.high, d.low, d.close];
  }
  isWhitespace(d) {
    return d.close === undefined;
  }
  defaultOptions() {
    return { ...LW.customSeriesDefaultOptions, wickVisible: true, borderVisible: false };
  }
}
