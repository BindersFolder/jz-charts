// Node globals the reference's TEST files use (not the libs): `new URL('./fixtures/x.json',
// import.meta.url)`. Evaluated as a plain script in QuickJS before the tests; Node has its own.
if (typeof URL === "undefined") {
  globalThis.URL = class URL {
    constructor(input, base) {
      input = String(input);
      if (/^[a-z][a-z0-9+.-]*:/i.test(input)) this.href = input;
      else {
        if (base === undefined) throw new TypeError(`Invalid URL: ${input}`);
        const b = String(base instanceof URL ? base.href : base);
        const m = /^([a-z][a-z0-9+.-]*:\/\/[^/]*)(\/[^?#]*)?/i.exec(b);
        if (!m) throw new TypeError(`Invalid URL: ${b}`);
        const dir = (m[2] || "/").replace(/[^/]*$/, "");
        const out = [];
        for (const p of (input.startsWith("/") ? input : dir + input).split("/")) {
          if (p === "..") out.length > 1 && out.pop();
          else if (p !== ".") out.push(p);
        }
        this.href = m[1] + out.join("/");
      }
      const u = /^([a-z][a-z0-9+.-]*:)(\/\/[^/]*)?([^?#]*)/i.exec(this.href);
      this.protocol = u[1];
      this.pathname = u[3] || "/";
    }
    toString() {
      return this.href;
    }
  };
}
