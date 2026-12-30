// market-info vectors: runs the ORIGINAL reference/lib/market-info.js over
// crates/qt-engine/tests/vectors/market-info/cases.json with fetch stubbed (saved payloads only, no
// network) and the clock pinned per case, in the zone TZ names (Date.parse reads a string without
// a zone as local time), and prints what each call returned and requested, plus Date.parse for the
// listed strings. tests/market_info_vectors.rs checks the Rust port under the same zone. One file
// per zone:
//   for z in UTC America/New_York Asia/Kolkata; do
//     tools/bl env TZ=$z node tests/gen/market-info-vectors.mjs > crates/qt-engine/tests/vectors/market-info/node.$(echo $z | tr / _).json
//   done

if (!process.env.TZ) {
  console.error("Set TZ (e.g. TZ=America/New_York): the output depends on the local zone.");
  process.exit(2);
}
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const REF = process.env.QT_REFERENCE || path.resolve("reference");
const DIR = "crates/qt-engine/tests/vectors/market-info";
const C = JSON.parse(fs.readFileSync(path.join(DIR, "cases.json"), "utf8"));

const RealDate = Date;
let NOW = RealDate.UTC(2026, 11, 3);
globalThis.Date = class extends RealDate {
  constructor(...a) {
    if (a.length) super(...a);
    else super(NOW);
  }
  static now() {
    return NOW;
  }
};

// Only market-info's own requests are compared (resolve() may ask other hosts; they get 451).
const OWN = [/^api\.nasdaq\.com\/api\/(calendar\/|news\/topic\/articlebysymbol\?|company\/|quote\/|analyst\/)/, /^api\.coingecko\.com\/api\/v3\/coins\/markets/, /^cointelegraph\.com\/rss/, /^decrypt\.co\/feed/];
let serve = {};
let seen = [];
const body = (s) => (s.file ? fs.readFileSync(path.join(DIR, s.file)) : s.inline !== undefined ? (typeof C.inline[s.inline] === "string" ? C.inline[s.inline] : JSON.stringify(C.inline[s.inline])) : "text" in s ? s.text : JSON.stringify(s.json));
globalThis.fetch = async (url, opts = {}) => {
  const u = new URL(url);
  const h = Object.fromEntries(Object.entries(opts.headers || {}).map(([k, v]) => [k.toLowerCase(), v]));
  const key = u.host + u.pathname + u.search;
  if (OWN.some((re) => re.test(key))) seen.push({ url: key, ua: h["user-agent"] ?? null, origin: h.origin ?? null, referer: h.referer ?? null });
  const s = serve[key] ?? serve[u.host + u.pathname];
  if (!s) return new Response("blocked", { status: 451 });
  return new Response(body(s), { status: s.status ?? 200, headers: { "content-type": s.contentType ?? "application/json" } });
};

const info = await import(pathToFileURL(path.join(REF, "lib/market-info.js")).href);
const providers = await import(pathToFileURL(path.join(REF, "lib/providers.js")).href);

const out = { tz: process.env.TZ, dates: {}, cases: [] };
for (const d of C.dates) {
  const t = Date.parse(d);
  out.dates[d] = Number.isNaN(t) ? null : t;
}
for (const c of C.cases) {
  NOW = RealDate.parse(c.now);
  serve = c.serve;
  const rec = { name: c.name };
  if (c.symbol !== undefined) rec.resolved = await providers.resolve(c.symbol);
  seen = [];
  try {
    const r =
      c.fn === "earnings" ? await info.earnings(c.days)
      : c.fn === "dividends" ? await info.dividends(c.days)
      : c.fn === "news" ? await info.news(c.symbol)
      : await info.financials(c.symbol, c.frequency);
    rec.result = JSON.stringify(r);
  } catch (e) {
    rec.error = { message: e.message, status: e.status ?? 0, upstream: Boolean(e.upstream) };
  }
  rec.requests = seen.sort((a, b) => (a.url < b.url ? -1 : a.url > b.url ? 1 : 0));
  out.cases.push(rec);
}
process.stdout.write(JSON.stringify(out, null, 1) + "\n");
