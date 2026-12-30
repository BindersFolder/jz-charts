// A tiny stand-in for `node:test`: test() only registers; tests/js/run-lib-tests.mjs runs them.
const tests = () => (globalThis.__qtTests ||= []);

export function test(name, options, fn) {
  if (typeof options === "function") [fn, options] = [options, {}];
  tests().push({ name: String(name), fn, skip: Boolean(options && (options.skip || options.todo)) });
}
export const it = test;
export function describe(_name, fn) {
  fn();
}
export function before(fn) {
  (globalThis.__qtBefore ||= []).push(fn);
}
export function after(fn) {
  (globalThis.__qtAfter ||= []).push(fn);
}
export default test;
