// Deep-diff node-detail.json against quickjs-detail.json: every number, string and shape.
//   node spike/compare.mjs <out dir>
import fs from "node:fs";
import path from "node:path";

const dir = process.argv[2];
const A = JSON.parse(fs.readFileSync(path.join(dir, "node-detail.json"), "utf8"));
const B = JSON.parse(fs.readFileSync(path.join(dir, "quickjs-detail.json"), "utf8"));

const sections = {}; // name -> { numbers, exact, maxAbs, maxRel, worst, mismatches: [] }
const sec = (name) =>
  (sections[name] ??= { numbers: 0, exactNumbers: 0, maxAbs: 0, maxRel: 0, worstAt: null, mismatches: [] });

function walk(a, b, at, s) {
  if (typeof a === "number" && typeof b === "number") {
    s.numbers++;
    if (Object.is(a, b)) return void s.exactNumbers++;
    const abs = Math.abs(a - b);
    const rel = abs / Math.max(Math.abs(a), Math.abs(b));
    if (abs > s.maxAbs) s.maxAbs = abs;
    if (rel > s.maxRel) { s.maxRel = rel; s.worstAt = { at, node: a, quickjs: b }; }
    return;
  }
  if (Array.isArray(a) && Array.isArray(b)) {
    if (a.length !== b.length) s.mismatches.push({ at, why: `length ${a.length} vs ${b.length}` });
    for (let i = 0; i < Math.min(a.length, b.length); i++) walk(a[i], b[i], `${at}[${i}]`, s);
    return;
  }
  if (a && b && typeof a === "object" && typeof b === "object" && !Array.isArray(a) && !Array.isArray(b)) {
    const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
    for (const k of keys) {
      if (!(k in a) || !(k in b)) s.mismatches.push({ at: `${at}.${k}`, why: `only in ${k in a ? "node" : "quickjs"}` });
      else walk(a[k], b[k], `${at}.${k}`, s);
    }
    return;
  }
  if (a !== b) s.mismatches.push({ at, node: a, quickjs: b });
}

walk(A.backtest, B.backtest, "backtest", sec("backtest"));
walk(A.quant, B.quant, "quant", sec("quantChecks"));
walk(A.custom, B.custom, "custom", sec("custom"));
const perIndicator = {};
for (const id of new Set([...Object.keys(A.indicators), ...Object.keys(B.indicators)])) {
  const s = { numbers: 0, exactNumbers: 0, maxAbs: 0, maxRel: 0, worstAt: null, mismatches: [] };
  if (!(id in A.indicators) || !(id in B.indicators)) s.mismatches.push({ at: id, why: "missing on one side" });
  else walk(A.indicators[id], B.indicators[id], `indicators.${id}`, s);
  perIndicator[id] = s;
  const all = sec("indicators");
  all.numbers += s.numbers;
  all.exactNumbers += s.exactNumbers;
  all.maxAbs = Math.max(all.maxAbs, s.maxAbs);
  if (s.maxRel > all.maxRel) { all.maxRel = s.maxRel; all.worstAt = s.worstAt; }
  all.mismatches.push(...s.mismatches);
}

const mathFns = {};
for (const fn of Object.keys(A.math || {})) {
  const s = { numbers: 0, exactNumbers: 0, maxAbs: 0, maxRel: 0, worstAt: null, mismatches: [] };
  walk(A.math[fn], B.math?.[fn], `math.${fn}`, s);
  mathFns[fn] = { numbers: s.numbers, notBitExact: s.numbers - s.exactNumbers, maxRel: s.maxRel };
}
const trim = (s) => ({ ...s, mismatchCount: s.mismatches.length, mismatches: s.mismatches.slice(0, 10) });
const differing = Object.entries(perIndicator)
  .filter(([, s]) => s.mismatches.length || s.exactNumbers !== s.numbers)
  .map(([id, s]) => ({ id, numbers: s.numbers, notBitExact: s.numbers - s.exactNumbers, maxAbs: s.maxAbs, maxRel: s.maxRel, mismatches: s.mismatches.length, worstAt: s.worstAt }));
console.log(
  JSON.stringify(
    {
      sections: Object.fromEntries(Object.entries(sections).map(([k, s]) => [k, trim(s)])),
      indicatorsNotBitExact: differing,
      mathProbe: mathFns,
    },
    null,
    1,
  ),
);
