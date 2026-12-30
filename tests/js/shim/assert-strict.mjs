// A stand-in for `node:assert/strict` with the checks the reference's lib tests use: equal,
// notEqual, strictEqual, deepEqual, deepStrictEqual, notDeepEqual, ok, match, throws, rejects.
// "strict" semantics as in Node: equal is Object.is, deepEqual is deepStrictEqual (same
// prototypes, Object.is for primitives, own enumerable keys both ways).

export class AssertionError extends Error {
  constructor(message) {
    super(message);
    this.name = "AssertionError";
    this.code = "ERR_ASSERTION";
  }
}

const show = (v) => {
  try {
    if (typeof v === "number") return Object.is(v, -0) ? "-0" : String(v);
    if (typeof v === "string") return JSON.stringify(v);
    if (v === undefined) return "undefined";
    if (typeof v === "function") return `[Function ${v.name || "anonymous"}]`;
    const s = JSON.stringify(v, (_, x) => (typeof x === "number" && !Number.isFinite(x) ? String(x) : x));
    return s && s.length > 300 ? s.slice(0, 300) + "..." : String(s);
  } catch {
    return String(v);
  }
};

function fail(message, fallback) {
  if (message instanceof Error) throw message;
  throw new AssertionError(message ?? fallback);
}

const tag = (x) => Object.prototype.toString.call(x);

function deepStrict(a, b, seen = new Map()) {
  if (Object.is(a, b)) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (Object.getPrototypeOf(a) !== Object.getPrototypeOf(b) || tag(a) !== tag(b)) return false;
  if (seen.get(a) === b) return true;
  seen.set(a, b);
  if (a instanceof Date) return Object.is(a.getTime(), b.getTime());
  if (a instanceof RegExp) return a.source === b.source && a.flags === b.flags;
  if (a instanceof Error && (a.message !== b.message || a.name !== b.name)) return false;
  if (Array.isArray(a) && a.length !== b.length) return false;
  if (a instanceof Map) {
    if (a.size !== b.size) return false;
    for (const [k, v] of a) if (!b.has(k) || !deepStrict(v, b.get(k), seen)) return false;
    return true;
  }
  if (a instanceof Set) {
    if (a.size !== b.size) return false;
    for (const v of a) if (!b.has(v)) return false;
    return true;
  }
  if (ArrayBuffer.isView(a)) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (!Object.is(a[i], b[i])) return false;
  }
  const ka = Object.keys(a), kb = Object.keys(b);
  if (ka.length !== kb.length) return false;
  for (const k of ka) if (!Object.prototype.hasOwnProperty.call(b, k) || !deepStrict(a[k], b[k], seen)) return false;
  return true;
}

export function ok(value, message) {
  if (!value) fail(message, `The expression evaluated to a falsy value:\n\n  assert.ok(${show(value)})\n`);
}
export function equal(actual, expected, message) {
  if (!Object.is(actual, expected)) fail(message, `Expected values to be strictly equal:\n\n${show(actual)} !== ${show(expected)}\n`);
}
export function notEqual(actual, expected, message) {
  if (Object.is(actual, expected)) fail(message, `Expected "actual" to be strictly unequal to: ${show(expected)}`);
}
export function deepEqual(actual, expected, message) {
  if (!deepStrict(actual, expected)) fail(message, `Expected values to be strictly deep-equal:\n${show(actual)}\n\nshould equal\n\n${show(expected)}`);
}
export function notDeepEqual(actual, expected, message) {
  if (deepStrict(actual, expected)) fail(message, `Expected "actual" not to be strictly deep-equal to: ${show(expected)}`);
}
export function match(string, re, message) {
  if (typeof string !== "string") fail(message, `The "string" argument must be of type string. Received ${show(string)}`);
  if (!re.test(string)) fail(message, `The input did not match the regular expression ${re}. Input:\n\n${show(string)}\n`);
}
export function doesNotMatch(string, re, message) {
  if (typeof string !== "string") fail(message, `The "string" argument must be of type string. Received ${show(string)}`);
  if (re.test(string)) fail(message, `The input was expected to not match the regular expression ${re}. Input:\n\n${show(string)}\n`);
}

// Node's expectedException: a RegExp is tested against String(error); a class by instanceof; a
// function as a validator; an object key by key (RegExp values test strings).
function checkError(err, expected, message) {
  if (expected === undefined) return;
  if (expected instanceof RegExp) {
    if (!expected.test(String(err))) fail(message, `The input did not match the regular expression ${expected}. Input:\n\n${show(String(err))}\n`);
    return;
  }
  if (typeof expected === "function") {
    if (expected.prototype !== undefined && err instanceof expected) return;
    if (Error.isPrototypeOf(expected) || expected === Error) fail(message, `The error is expected to be an instance of "${expected.name}".`);
    if (expected.call({}, err) !== true) fail(message, `The validation function is expected to return "true". Received false`);
    return;
  }
  if (typeof expected === "object" && expected !== null) {
    for (const k of Object.keys(expected)) {
      const want = expected[k], got = err?.[k];
      if (want instanceof RegExp && typeof got === "string" ? !want.test(got) : !deepStrict(got, want))
        fail(message, `Expected values to be strictly deep-equal (property ${k}): ${show(got)} vs ${show(want)}`);
    }
  }
}

export function throws(fn, expected, message) {
  if (typeof expected === "string") [message, expected] = [expected, undefined];
  try {
    fn();
  } catch (e) {
    checkError(e, expected, message);
    return;
  }
  fail(message, "Missing expected exception.");
}
export function doesNotThrow(fn, _expected, message) {
  try {
    fn();
  } catch (e) {
    fail(message, `Got unwanted exception.\nActual message: "${e && e.message}"`);
  }
}
export async function rejects(promiseOrFn, expected, message) {
  if (typeof expected === "string") [message, expected] = [expected, undefined];
  try {
    await (typeof promiseOrFn === "function" ? promiseOrFn() : promiseOrFn);
  } catch (e) {
    checkError(e, expected, message);
    return;
  }
  fail(message, "Missing expected rejection.");
}

export const strictEqual = equal;
export const notStrictEqual = notEqual;
export const deepStrictEqual = deepEqual;
export const notDeepStrictEqual = notDeepEqual;

function assert(value, message) {
  ok(value, message);
}
Object.assign(assert, {
  AssertionError, ok, equal, notEqual, strictEqual, notStrictEqual, deepEqual, deepStrictEqual,
  notDeepEqual, notDeepStrictEqual, match, doesNotMatch, throws, doesNotThrow, rejects,
});
assert.strict = assert;
export { assert as strict };
export default assert;
