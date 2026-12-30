// `node:fs` inside QuickJS, for the reference's tests reading their fixtures: readFileSync only,
// through the host's `__qtReadFile(path)` (text). Accepts a path or a file: URL.
const toPath = (p) => (typeof p === "string" ? (p.startsWith("file://") ? decodeURIComponent(p.slice(7)) : p) : decodeURIComponent(p.pathname));
export function readFileSync(p, _encoding) {
  return globalThis.__qtReadFile(toPath(p));
}
export function existsSync(p) {
  try {
    globalThis.__qtReadFile(toPath(p));
    return true;
  } catch {
    return false;
  }
}
export default { readFileSync, existsSync };
