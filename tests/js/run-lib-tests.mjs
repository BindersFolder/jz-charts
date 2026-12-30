// Runs the ORIGINAL's own lib tests, unchanged: reference/test/{indicators,reference,series,
// backtest,quant}.test.js (67 tests), with small stand-ins for `node:test` and
// `node:assert/strict` (tests/js/shim/). One runner, two hosts:
//
// * Inside the engine's QuickJS: `cargo test -p qt-engine --test js_lib_tests` loads this module,
//   maps node:test / node:assert/strict / node:fs to the shims, and calls run(file) per file, each
//   file in a fresh runtime (as node --test gives each file its own process).
// * In Node, with the same shims (a resolve hook): `node tests/js/run-lib-tests.mjs [--json]`.
//   Each file runs in its own child process. This proves the shims themselves: Node + shims must
//   give what `node --test` gives (all pass), and the Rust test compares QuickJS with this.

export const FILES = ["indicators", "reference", "series", "backtest", "quant"];

// Imports one test file (which registers its tests), then runs them in order. JSON text:
// [{ name, status: "pass" | "fail" | "skip", error? }].
export async function run(file) {
  globalThis.__qtTests = [];
  await import(file);
  for (const f of globalThis.__qtBefore || []) await f();
  const out = [];
  for (const t of globalThis.__qtTests) {
    if (t.skip) {
      out.push({ name: t.name, status: "skip" });
      continue;
    }
    try {
      await t.fn({});
      out.push({ name: t.name, status: "pass" });
    } catch (e) {
      out.push({ name: t.name, status: "fail", error: String((e && e.message) || e).slice(0, 800) });
    }
  }
  for (const f of globalThis.__qtAfter || []) await f();
  return JSON.stringify(out);
}

// ---------------------------------------------------------------- Node entry point
const isNodeMain = typeof process !== "undefined" && process.argv?.[1] && import.meta.url.endsWith(process.argv[1].split("/").pop());
if (isNodeMain) {
  const { register } = await import("node:module");
  const { pathToFileURL, fileURLToPath } = await import("node:url");
  const path = await import("node:path");
  const { spawnSync } = await import("node:child_process");
  const here = path.dirname(fileURLToPath(import.meta.url));
  const ref = path.resolve(process.env.QT_REFERENCE || path.join(here, "../../reference"));
  const fileArg = process.argv.find((a) => a.startsWith("--file="));
  if (fileArg) {
    const shim = (f) => pathToFileURL(path.join(here, "shim", f)).href;
    const hooks = `
      const map = { "node:test": ${JSON.stringify(shim("node-test.mjs"))}, "node:assert/strict": ${JSON.stringify(shim("assert-strict.mjs"))} };
      export async function resolve(spec, ctx, next) {
        return map[spec] ? { url: map[spec], shortCircuit: true } : next(spec, ctx);
      }`;
    register("data:text/javascript," + encodeURIComponent(hooks));
    const name = fileArg.slice(7);
    process.stdout.write(await run(pathToFileURL(path.join(ref, "test", `${name}.test.js`)).href));
  } else {
    const all = {};
    for (const name of FILES) {
      const r = spawnSync(process.execPath, [fileURLToPath(import.meta.url), `--file=${name}`], { encoding: "utf8", env: { ...process.env, QT_REFERENCE: ref }, maxBuffer: 64 << 20 });
      try {
        all[name] = JSON.parse(r.stdout);
      } catch {
        all[name] = [{ name: "(file)", status: "fail", error: (r.stderr || r.stdout).slice(0, 800) }];
      }
    }
    if (process.argv.includes("--json")) process.stdout.write(JSON.stringify(all));
    else {
      let pass = 0, total = 0;
      for (const [name, rows] of Object.entries(all))
        for (const t of rows) {
          total++;
          if (t.status === "pass") pass++;
          console.log(`${t.status.padEnd(5)} ${name}: ${t.name}${t.error ? `\n      ${t.error}` : ""}`);
        }
      console.log(`\nNode + shims: ${pass}/${total} pass`);
      process.exitCode = pass === total ? 0 : 1;
    }
  }
}
