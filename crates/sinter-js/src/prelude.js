// Web platform APIs implemented in JavaScript (see prelude.rs).
// Evaluated once per realm as a function of the native helpers `N`.
(function (N) {
  "use strict";
  const G = globalThis;
  const define = (obj, name, value) =>
    Object.defineProperty(obj, name, { value, writable: true, configurable: true, enumerable: false });
  const missing = (name) => typeof G[name] === "undefined";

  // --- structuredClone -------------------------------------------------------------
  define(G, "structuredClone", function structuredClone(value) {
    const seen = new Map();
    const fail = (what) => {
      throw new DOMException(`${what} could not be cloned.`, "DataCloneError");
    };
    const clone = (v) => {
      if (v === null || (typeof v !== "object" && typeof v !== "function")) {
        if (typeof v === "symbol") fail("Symbol");
        return v;
      }
      if (typeof v === "function") fail("Function");
      if (seen.has(v)) return seen.get(v);
      let out;
      if (Array.isArray(v)) {
        out = [];
        seen.set(v, out);
        for (let i = 0; i < v.length; i++) out[i] = clone(v[i]);
        return out;
      }
      if (v instanceof Date) out = new Date(v.getTime());
      else if (v instanceof RegExp) out = new RegExp(v.source, v.flags);
      else if (v instanceof ArrayBuffer) out = v.slice(0);
      else if (ArrayBuffer.isView(v)) out = new v.constructor(v.buffer.slice(v.byteOffset, v.byteOffset + v.byteLength));
      else if (v instanceof Map) {
        out = new Map();
        seen.set(v, out);
        for (const [k, x] of v) out.set(clone(k), clone(x));
        return out;
      } else if (v instanceof Set) {
        out = new Set();
        seen.set(v, out);
        for (const x of v) out.add(clone(x));
        return out;
      } else if (v instanceof Error) {
        out = new (G[v.name] || Error)(v.message);
      } else if (typeof Node !== "undefined" && v instanceof Node) fail("Node");
      else if (Object.getPrototypeOf(v) === Object.prototype || Object.getPrototypeOf(v) === null) {
        out = {};
        seen.set(v, out);
        for (const k of Object.keys(v)) out[k] = clone(v[k]);
        return out;
      } else fail(Object.prototype.toString.call(v));
      seen.set(v, out);
      return out;
    };
    return clone(value);
  });

  // --- dataset -----------------------------------------------------------------------
  const toAttr = (prop) => "data-" + prop.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase());
  const toProp = (attr) => attr.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
  if (typeof HTMLElement !== "undefined" && !("dataset" in HTMLElement.prototype)) {
    Object.defineProperty(HTMLElement.prototype, "dataset", {
      configurable: true,
      enumerable: true,
      get() {
        const el = this;
        const names = () => el.getAttributeNames().filter((n) => n.startsWith("data-")).map(toProp);
        return new Proxy({}, {
          get: (_, p) => (typeof p === "string" ? (el.hasAttribute(toAttr(p)) ? el.getAttribute(toAttr(p)) : undefined) : undefined),
          set: (_, p, v) => { if (typeof p === "string") el.setAttribute(toAttr(p), String(v)); return true; },
          has: (_, p) => typeof p === "string" && el.hasAttribute(toAttr(p)),
          deleteProperty: (_, p) => { if (typeof p === "string") el.removeAttribute(toAttr(p)); return true; },
          ownKeys: () => names(),
          getOwnPropertyDescriptor: (_, p) =>
            typeof p === "string" && el.hasAttribute(toAttr(p))
              ? { value: el.getAttribute(toAttr(p)), writable: true, enumerable: true, configurable: true }
              : undefined,
        });
      },
    });
  }

  // --- Observers ----------------------------------------------------------------------
  // There is no live layout feedback yet: IntersectionObserver reports every target
  // as fully visible once, ResizeObserver reports each target's size once, and
  // MutationObserver never reports (it exists so that pages do not fail on it).
  const rectOf = (el) => {
    const r = typeof el.getBoundingClientRect === "function" ? el.getBoundingClientRect() : null;
    return r || { x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 };
  };
  class IntersectionObserver {
    constructor(cb, options = {}) {
      if (typeof cb !== "function") throw new TypeError("IntersectionObserver: callback must be a function");
      define(this, "__cb", cb);
      define(this, "__targets", new Set());
      define(this, "root", options.root || null);
      define(this, "rootMargin", options.rootMargin || "0px");
      define(this, "thresholds", [].concat(options.threshold || 0));
    }
    observe(el) {
      if (this.__targets.has(el)) return;
      this.__targets.add(el);
      setTimeout(() => {
        if (!this.__targets.has(el)) return;
        const r = rectOf(el);
        this.__cb([{
          target: el, isIntersecting: true, intersectionRatio: 1, boundingClientRect: r,
          intersectionRect: r, rootBounds: null, time: performance.now(),
        }], this);
      }, 0);
    }
    unobserve(el) { this.__targets.delete(el); }
    disconnect() { this.__targets.clear(); }
    takeRecords() { return []; }
  }
  class ResizeObserver {
    constructor(cb) {
      if (typeof cb !== "function") throw new TypeError("ResizeObserver: callback must be a function");
      define(this, "__cb", cb);
      define(this, "__targets", new Set());
    }
    observe(el) {
      if (this.__targets.has(el)) return;
      this.__targets.add(el);
      setTimeout(() => {
        if (!this.__targets.has(el)) return;
        const r = rectOf(el);
        const size = [{ inlineSize: r.width, blockSize: r.height }];
        this.__cb([{
          target: el, contentRect: r, borderBoxSize: size, contentBoxSize: size, devicePixelContentBoxSize: size,
        }], this);
      }, 0);
    }
    unobserve(el) { this.__targets.delete(el); }
    disconnect() { this.__targets.clear(); }
  }
  class MutationObserver {
    constructor(cb) {
      if (typeof cb !== "function") throw new TypeError("MutationObserver: callback must be a function");
    }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  if (missing("IntersectionObserver")) define(G, "IntersectionObserver", IntersectionObserver);
  if (missing("ResizeObserver")) define(G, "ResizeObserver", ResizeObserver);
  if (missing("MutationObserver")) define(G, "MutationObserver", MutationObserver);

  if (missing("customElements")) {
    const registry = new Map(), waiting = new Map();
    define(G, "customElements", {
      define(name, ctor) {
        if (registry.has(name)) throw new DOMException(`'${name}' has already been defined`, "NotSupportedError");
        registry.set(name, ctor);
        (waiting.get(name) || []).forEach((r) => r(ctor));
        waiting.delete(name);
      },
      get(name) { return registry.get(name); },
      getName(ctor) { for (const [n, c] of registry) if (c === ctor) return n; return null; },
      whenDefined(name) {
        if (registry.has(name)) return Promise.resolve(registry.get(name));
        return new Promise((r) => waiting.set(name, (waiting.get(name) || []).concat(r)));
      },
      upgrade() {},
    });
  }
})
