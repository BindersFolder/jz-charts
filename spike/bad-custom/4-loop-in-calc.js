// Broken on purpose: calc never returns (runs inside indicatorProblems' try/catch during registration).
export default {
  name: 'Loop in calc',
  calc(bars, p, ta) {
    while (true) {}
  },
};
