// Node's answers for the maths cases (Node is the truth), one hash per case.
//   node tests/gen/maths-vectors.mjs              every group
//   node tests/gen/maths-vectors.mjs averages     one group (cases-averages.json or strategies-averages.json)
//   node tests/gen/maths-vectors.mjs --dump '<case key>'   print one case's full bit-keeping text
// Reads crates/qt-engine/tests/vectors/maths/{cases,strategies}-<group>.json and bars/*.json (and
// the reference's btc-1d fixture); writes expected-<group>.json next to them: { caseKey: hash }.
// The hash is the first 24 hex digits of SHA-256 over the canon text (tests/js/canon.mjs) of the
// result, or over "throws:<message>" when the original throws. The cargo tests hash what the Rust
// maths returns the same way (crates/qt-engine/tests/support/maths_diff.rs).
//
// A strategies file whose name starts with "strategies-quant" runs quantChecks(); any other
// strategies file runs backtest().
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import { pathToFileURL } from "node:url";
import { canon } from "../js/canon.mjs";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const lib = (f) => import(pathToFileURL(path.join(REF, "public/lib", f)).href);
const ind = await lib("indicators.js");
const bt = await lib("backtest.js");
const qn = await lib("quant.js");
for (const f of ["ema-ribbon-squeeze", "trend-signals"]) {
  const mod = await import(pathToFileURL(path.join(REF, "custom", f + ".js")).href);
  ind.registerIndicator({ ...mod.default, id: "custom:" + f });
}

const DIR = path.resolve("crates/qt-engine/tests/vectors/maths");
const sha = (t) => crypto.createHash("sha256").update(t).digest("hex").slice(0, 24);
const barCache = new Map();
const barsOf = (name) => {
  if (!barCache.has(name)) {
    const file = name === "btc-1d" ? path.join(REF, "test/fixtures/btc-1d.json") : path.join(DIR, "bars", name + ".json");
    barCache.set(name, JSON.parse(fs.readFileSync(file, "utf8")));
  }
  return barCache.get(name);
};
const setNames = ["btc-1d", ...fs.readdirSync(path.join(DIR, "bars")).filter((f) => f.endsWith(".json")).map((f) => f.slice(0, -5)).sort()];
const DEFAULT_STRATEGY_SETS = ["btc-1d", "walk-1500", "stocks-800", "short-30"];
const answer = (f) => {
  try {
    return canon(f());
  } catch (e) {
    return "throws:" + e.message;
  }
};

const args = process.argv.slice(2);
const dump = args[0] === "--dump" ? args[1] : null;
const groups = (dump ? [] : args).length ? args : fs.readdirSync(DIR).map((f) => /^(cases|strategies)-(.+)\.json$/.exec(f)).filter(Boolean).map((m) => m[2]);

for (const group of [...new Set(groups)]) {
  const out = {};
  const casesFile = path.join(DIR, `cases-${group}.json`);
  if (fs.existsSync(casesFile)) {
    const { cases = {} } = JSON.parse(fs.readFileSync(casesFile, "utf8"));
    for (const [id, list] of Object.entries(cases))
      for (const params of list)
        for (const set of setNames) {
          const key = `${id}|${JSON.stringify(params)}|${set}`;
          const text = answer(() => ind.compute(id, barsOf(set), params));
          if (dump === key) { console.log(text); process.exit(0); }
          out[key] = sha(text);
        }
  }
  const stratFile = path.join(DIR, `strategies-${group}.json`);
  if (fs.existsSync(stratFile)) {
    const quant = group.startsWith("quant");
    for (const c of JSON.parse(fs.readFileSync(stratFile, "utf8")))
      for (const set of c.bars?.length ? c.bars : DEFAULT_STRATEGY_SETS) {
        const key = `${c.name}|${set}`;
        const subBars = c.sub ? barsOf(c.sub) : null;
        const text = answer(() => (quant ? qn.quantChecks(barsOf(set), c.strategy, { subBars }) : bt.backtest(barsOf(set), c.strategy, { subBars })));
        if (dump === key) { console.log(text); process.exit(0); }
        out[key] = sha(text);
      }
  }
  if (dump) continue;
  const keys = Object.keys(out).sort();
  fs.writeFileSync(path.join(DIR, `expected-${group}.json`), "{\n" + keys.map((k) => `${JSON.stringify(k)}:${JSON.stringify(out[k])}`).join(",\n") + "\n}\n");
  console.error(`${group}: ${keys.length} cases`);
}
if (dump) { console.error("no such case: " + dump); process.exit(1); }
