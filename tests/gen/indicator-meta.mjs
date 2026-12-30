// The built-in indicators' descriptions (id, name, inputs, output keys), read from the ORIGINAL
// indicators.js, for the Rust registry (crates/qt-engine/src/maths/registry.rs embeds the file).
//   node tests/gen/indicator-meta.mjs > crates/qt-engine/src/maths/builtin_meta.json
// A cargo test (tests/maths_registry.rs) checks the embedded file against the reference at test
// time, so it can't drift unnoticed.
import path from "node:path";
import { pathToFileURL } from "node:url";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const ind = await import(pathToFileURL(path.join(REF, "public/lib/indicators.js")).href);

const out = ind.INDICATORS.map((d) => ({
  id: d.id,
  name: d.name,
  inputs: (d.inputs || []).map(({ key, label, type, default: def, options }) => ({ key, label, type, default: def, ...(options ? { options } : {}) })),
  outputs: (d.outputs || []).map((o) => o.key),
}));
process.stdout.write("[\n" + out.map((d) => JSON.stringify(d)).join(",\n") + "\n]\n");
