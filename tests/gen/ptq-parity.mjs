// PTQ request-level parity: runs the ORIGINAL reference/lib/ptq.js (a temp copy, with public/ beside
// it) through crates/qt-engine/tests/vectors/ptq/scenarios.json against a recording fake PTQ, and
// prints what each scenario sent and returned. tests/ptq_parity.rs compares the Rust module with it.
//   tools/bl node tests/gen/ptq-parity.mjs > crates/qt-engine/tests/vectors/ptq/node.json
// PTQ_URL is always set to a port this script opened (or just closed, for "absent"): it never
// reaches a real PTQ.

import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const SC = JSON.parse(fs.readFileSync("crates/qt-engine/tests/vectors/ptq/scenarios.json", "utf8"));
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "qt-ptq-parity-"));
fs.mkdirSync(path.join(tmp, "lib"));
fs.copyFileSync(path.join(REF, "lib/ptq.js"), path.join(tmp, "lib/ptq.js"));
fs.symlinkSync(path.join(REF, "public"), path.join(tmp, "public"));
const { EXAMPLE_STRATEGIES } = await import(pathToFileURL(path.join(REF, "public/lib/backtest.js")).href);

const examples = (v) =>
  Array.isArray(v)
    ? v.map(examples)
    : v && typeof v === "object"
      ? "$example" in v
        ? structuredClone(EXAMPLE_STRATEGIES[v.$example])
        : Object.fromEntries(Object.entries(v).map(([k, x]) => [k, examples(x)]))
      : v;

const fileText = (c) => (c && typeof c === "object" && "$raw" in c ? c.$raw : JSON.stringify(c));
const MASK_ID = /strat_qt_[0-9a-f]{10}/g;

function startFake(routes, seen) {
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      const body = Buffer.concat(chunks).toString("utf8");
      seen.push({ method: req.method, target: req.url, authorization: req.headers.authorization ?? null, contentType: req.headers["content-type"] ?? null, contentLength: req.headers["content-length"] ?? null, body });
      const p = req.url.split("?")[0];
      const r = routes.find((x) => (!x.method || x.method === req.method) && (!x.path || x.path === p) && (!x.pathRe || new RegExp(x.pathRe).test(p)));
      const reply = r
        ? { status: r.status ?? 200, headers: { "content-type": "application/json", ...(r.headers || {}) }, text: r.echo ? body : "text" in r ? r.text : JSON.stringify(r.json), delayMs: r.delayMs || 0, stallMs: r.stallMs || 0 }
        : { status: 404, headers: { "content-type": "application/json" }, text: JSON.stringify({ error: "not in fake" }), delayMs: 0, stallMs: 0 };
      setTimeout(() => {
        if (res.destroyed) return;
        res.writeHead(reply.status, reply.headers);
        const buf = Buffer.from(reply.text, "utf8");
        if (reply.stallMs && buf.length) {
          res.write(buf.subarray(0, 1));
          setTimeout(() => !res.destroyed && res.end(buf.subarray(1)), reply.stallMs);
        } else res.end(buf);
      }, reply.delayMs);
    });
  });
  return new Promise((r) => server.listen(0, "127.0.0.1", () => r(server)));
}

const out = [];
for (const [i, sc] of SC.scenarios.entries()) {
  const dir = path.join(tmp, `s${i}`);
  const ptqhome = path.join(dir, "ptqhome");
  const home = path.join(dir, "home");
  for (const d of [ptqhome, path.join(home, ".ptq"), path.join(home, ".trading-os")]) fs.mkdirSync(d, { recursive: true });
  for (const [where, content] of Object.entries(sc.files ?? SC.defaultFiles))
    fs.writeFileSync(path.join(where === "ptqhome" ? ptqhome : path.join(home, where.slice(5)), "license.json"), fileText(content));
  process.env.PTQ_HOME = ptqhome;
  process.env.HOME = home;

  const seen = [];
  const routes = [...(sc.routes || []), ...(sc.use ? SC.presets[sc.use] : [])];
  let server = null;
  let port;
  if (sc.ptq === "absent") {
    const s = await startFake([], seen);
    port = s.address().port;
    await new Promise((r) => s.close(r));
  } else {
    server = await startFake(routes, seen);
    port = server.address().port;
  }
  const base = `http://127.0.0.1:${port}`;
  process.env.PTQ_URL = base + (sc.urlSuffix || "");
  const ptq = await import(`${pathToFileURL(path.join(tmp, "lib/ptq.js")).href}?s=${i}`);
  if (!ptq.PTQ_URL.startsWith(base)) throw new Error(`PTQ_URL is ${ptq.PTQ_URL}, not the fake`);

  const call = sc.call;
  const run =
    call === "status" ? () => ptq.status()
    : call === "overview" ? () => ptq.overview()
    : call === "kill" ? () => ptq.engageKillSwitch()
    : "disarm" in call ? () => ptq.disarm(call.disarm)
    : () => ptq.check(examples(call.check));
  const mask = (s) => s.split(base).join("PTQ_URL").replace(MASK_ID, "strat_qt_ID");
  const rec = { name: sc.name };
  try {
    rec.result = mask(JSON.stringify(await run()));
  } catch (e) {
    rec.error = { message: mask(e.message), status: e.status ?? 0, code: e.code ?? null, problems: e.problems ?? [], notes: e.notes ?? [] };
  }
  // Let a request that arrived late (a timeout) be recorded before the server goes.
  await new Promise((r) => setTimeout(r, 50));
  if (server) {
    server.closeAllConnections();
    await new Promise((r) => server.close(r));
  }
  rec.requests = seen.map((q) => ({ ...q, target: mask(q.target), body: mask(q.body) }));
  out.push(rec);
  process.stderr.write(`${i + 1}/${SC.scenarios.length} ${sc.name}\n`);
}
fs.rmSync(tmp, { recursive: true, force: true });
process.stdout.write(JSON.stringify(out, null, 1) + "\n");
