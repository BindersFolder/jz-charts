// The bit-keeping text of a JS value: what crates/qt-engine/src/maths/value.rs `to_canon` writes
// from the Rust side. Numbers are "#" + the 16 hex digits of their bits ("#NaN" for any NaN), so
// -0, the infinities and the last bit all show; an `undefined` array slot (or a hole) is "#NaN"
// too; an `undefined` property is left out; keys come in Object.keys order.
// Used by the Node vector generators (import) and by the cargo differential tests (the source of
// `canon` is read from this file and run inside QuickJS). Keep it free of imports and of anything
// QuickJS lacks.
export function canon(v) {
  const dv = new DataView(new ArrayBuffer(8));
  const h8 = (n) => n.toString(16).padStart(8, "0");
  const num = (x) => {
    if (x !== x) return "#NaN";
    dv.setFloat64(0, x);
    return "#" + h8(dv.getUint32(0)) + h8(dv.getUint32(4));
  };
  const walk = (x, inArray) => {
    if (x === undefined) return inArray ? "#NaN" : undefined;
    if (x === null) return "null";
    switch (typeof x) {
      case "number":
        return num(x);
      case "boolean":
        return x ? "true" : "false";
      case "string":
        return JSON.stringify(x);
      case "object": {
        const parts = [];
        if (Array.isArray(x)) {
          for (let i = 0; i < x.length; i++) parts.push(walk(x[i], true));
          return "[" + parts.join(",") + "]";
        }
        for (const k of Object.keys(x)) {
          const w = walk(x[k], false);
          if (w !== undefined) parts.push(JSON.stringify(k) + ":" + w);
        }
        return "{" + parts.join(",") + "}";
      }
      default:
        return '"<' + typeof x + '>"';
    }
  };
  const out = walk(v, false);
  return out === undefined ? "undefined" : out;
}
