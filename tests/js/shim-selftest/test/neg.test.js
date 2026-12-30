// Self-test of the shims: these must FAIL (all but the last), or the shims prove nothing.
//   QT_REFERENCE=tests/js/shim-selftest node tests/js/run-lib-tests.mjs --file=neg
import { test } from 'node:test';
import assert from 'node:assert/strict';
test('equal fails', () => assert.equal(1, 2));
test('deepEqual fails', () => assert.deepEqual({ a: [1, 2] }, { a: [1, 3] }));
test('throws fails', () => assert.throws(() => {}));
test('throws regex mismatch fails', () => assert.throws(() => { throw new Error('x'); }, /y/));
test('equal 0 vs -0 fails', () => assert.equal(0, -0));
test('ok fails', () => assert.ok(''));
test('match fails', () => assert.match('abc', /z/));
test('passes', () => assert.deepEqual([NaN, { b: 1 }], [NaN, { b: 1 }]));
