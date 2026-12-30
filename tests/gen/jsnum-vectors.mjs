// Node's own answers for the number rules in crates/qt-engine/src/maths/jsnum.rs (Node is the truth).
//   node tests/gen/jsnum-vectors.mjs > crates/qt-engine/tests/vectors/jsnum.json
// Numbers travel as 16 hex digits of their bits, so NaN, -0 and the last bit all survive.

const buf = new DataView(new ArrayBuffer(8));
const hex = (x) => {
  buf.setFloat64(0, x);
  return buf.getUint32(0).toString(16).padStart(8, "0") + buf.getUint32(4).toString(16).padStart(8, "0");
};
// A fixed pseudo-random stream (no Math.random: the file must come out the same every time).
let seed = 123456789;
const rand = () => {
  seed = (seed + 0x6d2b79f5) >>> 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const fromBits = (hi, lo) => {
  buf.setUint32(0, hi);
  buf.setUint32(4, lo);
  return buf.getFloat64(0);
};
const special = [0, -0, 1, -1, 2, 10, 100, 0.5, 0.1, 1e-300, 5e-324, 2.2250738585072014e-308, 1.7976931348623157e308,
  Infinity, -Infinity, NaN, Math.E, Math.PI, 1e21, 1e-7, 0.999999999999, 1.000000000001, 1000, 1e15, 3, 7, 0.3, 1 / 3];
const xs = [...special];
for (let i = 0; i < 4000; i++) {
  const k = i % 5;
  if (k === 0) xs.push(rand() * 2);                         // around 1 (ratios, returns)
  else if (k === 1) xs.push(rand() * 100000);               // prices
  else if (k === 2) xs.push(Math.abs(fromBits((rand() * 0x7ff00000) >>> 0, (rand() * 4294967296) >>> 0))); // any magnitude
  else if (k === 3) xs.push(1 + (rand() - 0.5) * 1e-3);     // very near 1
  else xs.push((rand() - 0.5) * 60);                        // exp arguments, signed
}
const one = (f) => xs.map((x) => hex(f(x)));
const pows = [];
for (let i = 0; i < 3000; i++) {
  const k = i % 6;
  let a, b;
  if (k === 0) { a = rand() * 3; b = 4; }
  else if (k === 1) { a = rand() * 2 + 0.2; b = 1 / (rand() * 10 + 0.01); }   // CAGR: (end/start) ** (1/years)
  else if (k === 2) { a = (rand() - 0.5) * 10; b = 2; }
  else if (k === 3) { a = rand() * 5; b = 3; }
  else if (k === 4) { a = rand() * 1000; b = (rand() - 0.5) * 8; }
  else { a = special[i % special.length]; b = special[(i * 7) % special.length]; }
  pows.push([hex(a), hex(b), hex(a ** b)]);
}
for (const a of special) for (const b of special) pows.push([hex(a), hex(b), hex(a ** b)]);
const fixed = [];
const fx = [0, -0, 0.125, 2.5, -2.5, 1.005, -0.001, 999.995, 999.9951, 1e21, 1e20, 123.456, 0.5, 1.5, -1.5, 0.045, 1.45, 8.345,
  NaN, Infinity, 5e-324, 0.000001, 1234567.891, 0.05, 0.15, 0.25, 0.35, 99.995, -99.995, 1e-10, 4.35, 43137.94];
for (let i = 0; i < 1500; i++) fx.push(i % 3 === 0 ? (rand() - 0.5) * 2000 : i % 3 === 1 ? Math.round(rand() * 100000) / 1000 : (rand() - 0.5) * 2);
for (let i = 0; i < 400; i++) fx.push((Math.round(rand() * 2000) - 1000) / 8, (Math.round(rand() * 4000) - 2000) / 16 + 0.03125);
for (const x of fx) fixed.push([hex(x), [0, 1, 2, 3].map((d) => x.toFixed(d))]);

process.stdout.write(JSON.stringify({
  xs: xs.map(hex),
  log: one(Math.log), log10: one(Math.log10), exp: one(Math.exp), acos: one((x) => Math.acos(x > 1 ? 1 / x : x)),
  acosArg: xs.map((x) => hex(x > 1 ? 1 / x : x)),
  round: one(Math.round), sign: one(Math.sign), str: xs.map((x) => String(x)),
  u32: xs.map((x) => (x * 1000003) >>> 0), u32Arg: xs.map((x) => hex(x * 1000003)),
  pow: pows, fixed,
}));
