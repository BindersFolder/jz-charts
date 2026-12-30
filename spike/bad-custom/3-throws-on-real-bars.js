// Broken on purpose: passes the 300-bar trial run, throws on the 1000-bar fixture at compute time.
export default {
  name: 'Throws on real bars',
  calc(bars, p, ta) {
    if (bars.length > 500) return { value: bars.map((b) => b.close.nope.deeper) };
    return { value: ta.source(bars, 'close') };
  },
};
