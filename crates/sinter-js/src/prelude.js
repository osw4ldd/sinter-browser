// Web platform APIs implemented in JavaScript (see prelude.rs).
// Evaluated once per realm as a function of the native helpers `N`.
(function (N) {
  "use strict";
  const G = globalThis;
  const define = (obj, name, value) =>
    Object.defineProperty(obj, name, { value, writable: true, configurable: true, enumerable: false });
  const missing = (name) => typeof G[name] === "undefined";

  // --- DOMException ----------------------------------------------------------
  if (missing("DOMException")) {
    class DOMException extends Error {
      constructor(message = "", name = "Error") {
        super(message);
        define(this, "name", String(name));
      }
    }
    define(G, "DOMException", DOMException);
  }

  // --- EventTarget (for objects that are not DOM nodes) ------------------------
  class SimpleTarget {
    constructor() {
      define(this, "__listeners", new Map());
    }
    addEventListener(type, fn, opts) {
      if (typeof fn !== "function" && !(fn && typeof fn.handleEvent === "function")) return;
      const once = typeof opts === "object" && opts !== null && !!opts.once;
      const list = this.__listeners.get(type) || [];
      if (!list.some((l) => l.fn === fn)) list.push({ fn, once });
      this.__listeners.set(type, list);
    }
    removeEventListener(type, fn) {
      const list = this.__listeners.get(type);
      if (list) this.__listeners.set(type, list.filter((l) => l.fn !== fn));
    }
    dispatchEvent(ev) {
      try {
        define(ev, "target", this);
        define(ev, "currentTarget", this);
      } catch (_) {}
      const handler = this["on" + ev.type];
      if (typeof handler === "function") handler.call(this, ev);
      for (const l of (this.__listeners.get(ev.type) || []).slice()) {
        if (l.once) this.removeEventListener(ev.type, l.fn);
        if (typeof l.fn === "function") l.fn.call(this, ev);
        else l.fn.handleEvent(ev);
      }
      return !ev.defaultPrevented;
    }
  }
  if (missing("EventTarget")) define(G, "EventTarget", SimpleTarget);

  // --- Event subclasses --------------------------------------------------------
  const eventClass = (name, fields) => {
    if (!missing(name) || missing("Event")) return;
    const C = function (type, init) {
      if (!new.target) throw new TypeError(`Failed to construct '${name}': use 'new'`);
      init = init || {};
      const ev = new Event(type, init);
      Object.setPrototypeOf(ev, C.prototype);
      for (const [k, d] of Object.entries(fields)) {
        Object.defineProperty(ev, k, { value: k in init ? init[k] : d, enumerable: true, configurable: true });
      }
      return ev;
    };
    C.prototype = Object.create(Event.prototype, { constructor: { value: C, writable: true, configurable: true } });
    Object.setPrototypeOf(C, Event);
    define(G, name, C);
  };
  const ui = { view: null, detail: 0 };
  const mods = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
  const mouse = Object.assign({}, ui, mods, {
    screenX: 0, screenY: 0, clientX: 0, clientY: 0, pageX: 0, pageY: 0,
    offsetX: 0, offsetY: 0, movementX: 0, movementY: 0,
    button: 0, buttons: 0, relatedTarget: null,
  });
  eventClass("UIEvent", ui);
  eventClass("MouseEvent", mouse);
  eventClass("PointerEvent", Object.assign({}, mouse, {
    pointerId: 0, width: 1, height: 1, pressure: 0, pointerType: "mouse", isPrimary: true,
  }));
  eventClass("WheelEvent", Object.assign({}, mouse, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 }));
  eventClass("KeyboardEvent", Object.assign({}, ui, mods, {
    key: "", code: "", location: 0, repeat: false, isComposing: false, keyCode: 0, charCode: 0, which: 0,
  }));
  eventClass("FocusEvent", Object.assign({}, ui, { relatedTarget: null }));
  eventClass("InputEvent", Object.assign({}, ui, { data: null, inputType: "", isComposing: false }));
  eventClass("ErrorEvent", { message: "", filename: "", lineno: 0, colno: 0, error: null });
  eventClass("PopStateEvent", { state: null });
  eventClass("HashChangeEvent", { oldURL: "", newURL: "" });
  eventClass("ProgressEvent", { lengthComputable: false, loaded: 0, total: 0 });

  // --- AbortController -------------------------------------------------------------
  class AbortSignal extends SimpleTarget {
    constructor() {
      super();
      define(this, "aborted", false);
      define(this, "reason", undefined);
      this.onabort = null;
    }
    throwIfAborted() { if (this.aborted) throw this.reason; }
    __abort(reason) {
      if (this.aborted) return;
      define(this, "aborted", true);
      define(this, "reason", reason === undefined ? new DOMException("signal is aborted without reason", "AbortError") : reason);
      const ev = new Event("abort");
      this.dispatchEvent(ev);
    }
    static abort(reason) {
      const s = new AbortSignal();
      s.__abort(reason);
      return s;
    }
    static timeout(ms) {
      const s = new AbortSignal();
      setTimeout(() => s.__abort(new DOMException("signal timed out", "TimeoutError")), ms);
      return s;
    }
    static any(signals) {
      const s = new AbortSignal();
      for (const o of signals) {
        if (o.aborted) { s.__abort(o.reason); break; }
        o.addEventListener("abort", () => s.__abort(o.reason), { once: true });
      }
      return s;
    }
  }
  Object.defineProperty(AbortSignal.prototype, "__abort", { enumerable: false });
  class AbortController {
    constructor() { define(this, "signal", new AbortSignal()); }
    abort(reason) { this.signal.__abort(reason); }
  }
  define(G, "AbortSignal", AbortSignal);
  define(G, "AbortController", AbortController);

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
