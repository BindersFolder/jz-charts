// Broken on purpose: a syntax error.
export default {
  name: 'Syntax error',
  calc(bars, p, ta) {
    return { value: bars.map((b) => b.close ) ) };
  },
};
