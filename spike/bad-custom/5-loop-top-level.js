// Broken on purpose: the module body itself never finishes.
while (true) {}
export default { name: 'Loop at top level', calc: (bars) => ({ value: bars.map(() => 0) }) };
