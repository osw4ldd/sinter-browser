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

  // --- URLSearchParams -----------------------------------------------------------
  const formEncode = (s) =>
    encodeURIComponent(s)
      .replace(/%20/g, "+")
      .replace(/[!'()~]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase());
  const formDecode = (s) => {
    s = s.replace(/\+/g, " ");
    try {
      return decodeURIComponent(s);
    } catch (_) {
      return s;
    }
  };
  const PARAMS = new WeakMap();
  class URLSearchParams {
    constructor(init = "") {
      const list = [];
      PARAMS.set(this, { list, url: null });
      if (init instanceof URLSearchParams) {
        for (const [k, v] of init) list.push([k, v]);
      } else if (init !== null && typeof init === "object") {
        if (typeof init[Symbol.iterator] === "function") {
          for (const pair of init) {
            const p = Array.from(pair);
            if (p.length !== 2) throw new TypeError("URLSearchParams: each pair needs two items");
            list.push([String(p[0]), String(p[1])]);
          }
        } else {
          for (const k of Object.keys(init)) list.push([k, String(init[k])]);
        }
      } else {
        this.__parse(String(init));
      }
    }
    __parse(s) {
      const list = PARAMS.get(this).list;
      list.length = 0;
      if (s.startsWith("?")) s = s.slice(1);
      for (const part of s.split("&")) {
        if (!part) continue;
        const i = part.indexOf("=");
        list.push(i < 0 ? [formDecode(part), ""] : [formDecode(part.slice(0, i)), formDecode(part.slice(i + 1))]);
      }
    }
    __changed() {
      const u = PARAMS.get(this).url;
      if (u) u.__setSearch(this.toString(), true);
    }
    get size() { return PARAMS.get(this).list.length; }
    append(k, v) { PARAMS.get(this).list.push([String(k), String(v)]); this.__changed(); }
    delete(k, v) {
      const st = PARAMS.get(this);
      k = String(k);
      st.list = st.list.filter(([a, b]) => !(a === k && (v === undefined || b === String(v))));
      this.__changed();
    }
    get(k) {
      const e = PARAMS.get(this).list.find(([a]) => a === String(k));
      return e ? e[1] : null;
    }
    getAll(k) { return PARAMS.get(this).list.filter(([a]) => a === String(k)).map((e) => e[1]); }
    has(k, v) {
      return PARAMS.get(this).list.some(([a, b]) => a === String(k) && (v === undefined || b === String(v)));
    }
    set(k, v) {
      const st = PARAMS.get(this);
      k = String(k);
      const i = st.list.findIndex(([a]) => a === k);
      if (i < 0) st.list.push([k, String(v)]);
      else {
        st.list[i] = [k, String(v)];
        st.list = st.list.filter(([a], j) => a !== k || j === i);
      }
      this.__changed();
    }
    sort() {
      PARAMS.get(this).list.sort((x, y) => (x[0] < y[0] ? -1 : x[0] > y[0] ? 1 : 0));
      this.__changed();
    }
    forEach(fn, thisArg) {
      for (const [k, v] of PARAMS.get(this).list.slice()) fn.call(thisArg, v, k, this);
    }
    *entries() { for (const e of PARAMS.get(this).list.slice()) yield [e[0], e[1]]; }
    *keys() { for (const e of PARAMS.get(this).list.slice()) yield e[0]; }
    *values() { for (const e of PARAMS.get(this).list.slice()) yield e[1]; }
    [Symbol.iterator]() { return this.entries(); }
    toString() { return PARAMS.get(this).list.map(([k, v]) => formEncode(k) + "=" + formEncode(v)).join("&"); }
    get [Symbol.toStringTag]() { return "URLSearchParams"; }
  }
  for (const m of ["__parse", "__changed"]) {
    Object.defineProperty(URLSearchParams.prototype, m, { enumerable: false });
  }
  define(G, "URLSearchParams", URLSearchParams);

  // --- URL ---------------------------------------------------------------------
  const URLS = new WeakMap();
  const PARTS = ["href", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"];
  class URL {
    constructor(url, base) {
      const parts = N.urlParse(String(url), base === undefined ? undefined : String(base));
      if (!parts) throw new TypeError(`Failed to construct 'URL': Invalid URL '${url}'`);
      const params = new URLSearchParams(parts.search);
      URLS.set(this, { parts, params });
      PARAMS.get(params).url = this;
    }
    static canParse(url, base) {
      return !!N.urlParse(String(url), base === undefined ? undefined : String(base));
    }
    static parse(url, base) {
      try {
        return new URL(url, base);
      } catch (_) {
        return null;
      }
    }
    __setSearch(search, fromParams) {
      const st = URLS.get(this);
      const href = N.urlSet(st.parts.href, "search", search);
      if (href !== null) st.parts = N.urlParse(href);
      if (!fromParams) st.params.__parse(st.parts.search);
    }
    get origin() { return URLS.get(this).parts.origin; }
    get searchParams() { return URLS.get(this).params; }
    toString() { return this.href; }
    toJSON() { return this.href; }
    get [Symbol.toStringTag]() { return "URL"; }
  }
  Object.defineProperty(URL.prototype, "__setSearch", { enumerable: false });
  for (const part of PARTS) {
    Object.defineProperty(URL.prototype, part, {
      configurable: true,
      enumerable: true,
      get() { return URLS.get(this).parts[part]; },
      set(v) {
        const st = URLS.get(this);
        if (part === "href") {
          const p = N.urlParse(String(v));
          if (!p) throw new TypeError(`Invalid URL '${v}'`);
          st.parts = p;
        } else if (part === "search") {
          return this.__setSearch(String(v), false);
        } else {
          const href = N.urlSet(st.parts.href, part, String(v));
          if (href === null) return;
          st.parts = N.urlParse(href);
        }
        st.params.__parse(st.parts.search);
      },
    });
  }
  define(G, "URL", URL);

  // --- Text encoding -------------------------------------------------------------
  const utf8Encode = (s) => {
    const out = [];
    for (let i = 0; i < s.length; i++) {
      let c = s.charCodeAt(i);
      if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
        const d = s.charCodeAt(i + 1);
        if (d >= 0xdc00 && d <= 0xdfff) {
          c = 0x10000 + ((c - 0xd800) << 10) + (d - 0xdc00);
          i++;
        } else c = 0xfffd;
      } else if (c >= 0xd800 && c <= 0xdfff) c = 0xfffd;
      if (c < 0x80) out.push(c);
      else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 63));
      else if (c < 0x10000) out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      else out.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
    }
    return new Uint8Array(out);
  };
  const bytesOf = (input) => {
    if (input === undefined) return new Uint8Array(0);
    if (input instanceof ArrayBuffer) return new Uint8Array(input);
    if (ArrayBuffer.isView(input)) return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
    throw new TypeError("The provided value is not an ArrayBuffer or ArrayBufferView");
  };
  const utf8Decode = (b, fatal) => {
    let out = "";
    let i = 0;
    const bad = () => {
      if (fatal) throw new TypeError("The encoded data was not valid utf-8");
      out += "�";
    };
    while (i < b.length) {
      const c = b[i];
      let n = 0, cp = 0, min = 0;
      if (c < 0x80) { out += String.fromCharCode(c); i++; continue; }
      else if (c >= 0xc2 && c <= 0xdf) { n = 1; cp = c & 31; min = 0x80; }
      else if (c >= 0xe0 && c <= 0xef) { n = 2; cp = c & 15; min = 0x800; }
      else if (c >= 0xf0 && c <= 0xf4) { n = 3; cp = c & 7; min = 0x10000; }
      else { bad(); i++; continue; }
      let j = 1;
      for (; j <= n; j++) {
        const d = b[i + j];
        if (d === undefined || (d & 0xc0) !== 0x80) break;
        cp = (cp << 6) | (d & 63);
      }
      if (j <= n || cp < min || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) {
        bad();
        i += Math.max(1, j);
        continue;
      }
      out += String.fromCodePoint(cp);
      i += n + 1;
    }
    return out;
  };
  class TextEncoder {
    get encoding() { return "utf-8"; }
    encode(s = "") { return utf8Encode(String(s)); }
    encodeInto(s, dest) {
      const b = utf8Encode(String(s));
      const n = Math.min(b.length, dest.length);
      dest.set(b.subarray(0, n));
      return { read: String(s).length, written: n };
    }
  }
  const DECODER = new WeakMap();
  class TextDecoder {
    constructor(label = "utf-8", options = {}) {
      const l = String(label).trim().toLowerCase();
      if (!["utf-8", "utf8", "unicode-1-1-utf-8"].includes(l)) {
        throw new RangeError(`The encoding label provided ('${label}') is not supported.`);
      }
      DECODER.set(this, { fatal: !!(options && options.fatal), ignoreBOM: !!(options && options.ignoreBOM) });
    }
    get encoding() { return "utf-8"; }
    get fatal() { return DECODER.get(this).fatal; }
    get ignoreBOM() { return DECODER.get(this).ignoreBOM; }
    decode(input) {
      let b = bytesOf(input);
      const st = DECODER.get(this);
      if (!st.ignoreBOM && b[0] === 0xef && b[1] === 0xbb && b[2] === 0xbf) b = b.subarray(3);
      return utf8Decode(b, st.fatal);
    }
  }
  define(G, "TextEncoder", TextEncoder);
  define(G, "TextDecoder", TextDecoder);

  // --- Base64 ----------------------------------------------------------------------
  const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  define(G, "btoa", function btoa(s) {
    s = String(s);
    let out = "";
    for (let i = 0; i < s.length; i += 3) {
      const a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2);
      if (a > 255 || b > 255 || c > 255) {
        throw new DOMException("The string to be encoded contains characters outside of the Latin1 range.", "InvalidCharacterError");
      }
      const n = (a << 16) | ((b || 0) << 8) | (c || 0);
      out += B64[n >> 18] + B64[(n >> 12) & 63] +
        (i + 1 < s.length ? B64[(n >> 6) & 63] : "=") + (i + 2 < s.length ? B64[n & 63] : "=");
    }
    return out;
  });
  define(G, "atob", function atob(s) {
    s = String(s).replace(/[\t\n\f\r ]/g, "");
    if (s.length % 4 === 0) s = s.replace(/==?$/, "");
    if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) {
      throw new DOMException("The string to be decoded is not correctly encoded.", "InvalidCharacterError");
    }
    let out = "", bits = 0, acc = 0;
    for (const ch of s) {
      acc = (acc << 6) | B64.indexOf(ch);
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        out += String.fromCharCode((acc >> bits) & 255);
      }
    }
    return out;
  });

  // --- crypto ----------------------------------------------------------------------
  const cryptoObj = {
    getRandomValues(ta) {
      if (!ArrayBuffer.isView(ta) || ta instanceof Float32Array || ta instanceof Float64Array || ta instanceof DataView) {
        throw new DOMException("The provided ArrayBufferView is not an integer array.", "TypeMismatchError");
      }
      if (ta.byteLength > 65536) {
        throw new DOMException("The ArrayBufferView's byte length exceeds 65536.", "QuotaExceededError");
      }
      new Uint8Array(ta.buffer, ta.byteOffset, ta.byteLength).set(N.randomBytes(ta.byteLength));
      return ta;
    },
    randomUUID() {
      const b = N.randomBytes(16);
      b[6] = (b[6] & 0x0f) | 0x40;
      b[8] = (b[8] & 0x3f) | 0x80;
      const h = b.map((x) => x.toString(16).padStart(2, "0")).join("");
      return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
    },
  };
  if (missing("crypto")) define(G, "crypto", cryptoObj);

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

  // --- Headers / Request / Response ---------------------------------------------------
  const HEADERS = new WeakMap();
  class Headers {
    constructor(init) {
      HEADERS.set(this, []);
      if (init instanceof Headers) for (const [k, v] of init) this.append(k, v);
      else if (Array.isArray(init) || (init && typeof init[Symbol.iterator] === "function")) {
        for (const [k, v] of init) this.append(k, v);
      } else if (init && typeof init === "object") for (const k of Object.keys(init)) this.append(k, init[k]);
    }
    append(k, v) { HEADERS.get(this).push([String(k).toLowerCase(), String(v).trim()]); }
    delete(k) { k = String(k).toLowerCase(); HEADERS.set(this, HEADERS.get(this).filter((e) => e[0] !== k)); }
    get(k) {
      k = String(k).toLowerCase();
      const v = HEADERS.get(this).filter((e) => e[0] === k).map((e) => e[1]);
      return v.length ? v.join(", ") : null;
    }
    has(k) { k = String(k).toLowerCase(); return HEADERS.get(this).some((e) => e[0] === k); }
    set(k, v) { this.delete(k); this.append(k, v); }
    forEach(fn, thisArg) { for (const [k, v] of this) fn.call(thisArg, v, k, this); }
    *entries() {
      const names = [...new Set(HEADERS.get(this).map((e) => e[0]))].sort();
      for (const n of names) yield [n, this.get(n)];
    }
    *keys() { for (const [k] of this.entries()) yield k; }
    *values() { for (const [, v] of this.entries()) yield v; }
    [Symbol.iterator]() { return this.entries(); }
  }
  define(G, "Headers", Headers);

  const bodyText = (body) =>
    body === undefined || body === null ? null
      : body instanceof URLSearchParams ? body.toString()
      : typeof FormData !== "undefined" && body instanceof FormData ? body
      : String(body);

  class Request {
    constructor(input, init = {}) {
      const base = typeof input === "object" && input instanceof Request ? input : null;
      define(this, "url", base ? base.url : new URL(String(input), location.href).href);
      define(this, "method", String(init.method || (base && base.method) || "GET").toUpperCase());
      define(this, "headers", new Headers(init.headers || (base && base.headers) || undefined));
      define(this, "signal", init.signal || (base && base.signal) || new AbortController().signal);
      define(this, "__body", "body" in init ? bodyText(init.body) : base ? base.__body : null);
      define(this, "credentials", init.credentials || "same-origin");
      define(this, "mode", init.mode || "cors");
    }
    clone() { return new Request(this); }
    text() { return Promise.resolve(this.__body === null ? "" : String(this.__body)); }
    json() { return this.text().then(JSON.parse); }
  }
  define(G, "Request", Request);

  // Responses made by scripts (`fetch()` returns the engine's own response objects).
  class Response {
    constructor(body = null, init = {}) {
      define(this, "__text", body === null ? "" : String(bodyText(body)));
      define(this, "status", init.status === undefined ? 200 : init.status | 0);
      define(this, "statusText", init.statusText || "");
      define(this, "ok", this.status >= 200 && this.status < 300);
      define(this, "headers", new Headers(init.headers));
      define(this, "type", "default");
      define(this, "url", "");
      define(this, "redirected", false);
      define(this, "bodyUsed", false);
    }
    static json(data, init = {}) {
      const r = new Response(JSON.stringify(data), init);
      if (!r.headers.has("content-type")) r.headers.set("content-type", "application/json");
      return r;
    }
    static error() { const r = new Response(null, { status: 0 }); define(r, "type", "error"); return r; }
    static redirect(url, status = 302) { return new Response(null, { status, headers: { location: String(url) } }); }
    text() { return Promise.resolve(this.__text); }
    json() { return this.text().then(JSON.parse); }
    clone() { return new Response(this.__text, this); }
  }
  define(G, "Response", Response);

  // --- FormData ------------------------------------------------------------------------
  const FORMS = new WeakMap();
  class FormData {
    constructor(form) {
      const list = [];
      FORMS.set(this, list);
      if (!form) return;
      for (const el of form.querySelectorAll("input, select, textarea")) {
        const name = el.getAttribute("name");
        if (!name || el.hasAttribute("disabled")) continue;
        const tag = el.tagName.toLowerCase();
        const type = (el.getAttribute("type") || "").toLowerCase();
        if (tag === "input" && ["submit", "button", "reset", "image", "file"].includes(type)) continue;
        if (tag === "input" && (type === "checkbox" || type === "radio")) {
          if (el.checked || el.hasAttribute("checked")) list.push([name, el.getAttribute("value") || "on"]);
          continue;
        }
        list.push([name, String(el.value === undefined ? el.getAttribute("value") || "" : el.value)]);
      }
    }
    append(k, v) { FORMS.get(this).push([String(k), String(v)]); }
    delete(k) { FORMS.set(this, FORMS.get(this).filter((e) => e[0] !== String(k))); }
    get(k) { const e = FORMS.get(this).find((x) => x[0] === String(k)); return e ? e[1] : null; }
    getAll(k) { return FORMS.get(this).filter((x) => x[0] === String(k)).map((x) => x[1]); }
    has(k) { return FORMS.get(this).some((x) => x[0] === String(k)); }
    set(k, v) { this.delete(k); this.append(k, v); }
    forEach(fn, thisArg) { for (const [k, v] of FORMS.get(this).slice()) fn.call(thisArg, v, k, this); }
    *entries() { for (const e of FORMS.get(this).slice()) yield [e[0], e[1]]; }
    *keys() { for (const e of FORMS.get(this).slice()) yield e[0]; }
    *values() { for (const e of FORMS.get(this).slice()) yield e[1]; }
    [Symbol.iterator]() { return this.entries(); }
  }
  define(G, "FormData", FormData);

  // `fetch` accepts Request objects and URLSearchParams / FormData bodies.
  if (typeof G.fetch === "function") {
    const nativeFetch = G.fetch;
    const multipart = (fd) => {
      const b = "----SinterFormBoundary" + crypto.randomUUID().replace(/-/g, "");
      const esc = (s) => s.replace(/"/g, "%22").replace(/\r/g, "%0D").replace(/\n/g, "%0A");
      let body = "";
      for (const [k, v] of fd) body += `--${b}\r\nContent-Disposition: form-data; name="${esc(k)}"\r\n\r\n${v}\r\n`;
      return { body: body + `--${b}--\r\n`, type: "multipart/form-data; boundary=" + b };
    };
    define(G, "fetch", function fetch(input, init) {
      let url = input, opts = Object.assign({}, init || {});
      if (input instanceof Request) {
        url = input.url;
        opts = Object.assign({ method: input.method, headers: input.headers, body: input.__body }, opts);
      } else if (input instanceof URL) url = input.href;
      if (opts.signal && opts.signal.aborted) return Promise.reject(opts.signal.reason);
      const headers = new Headers(opts.headers);
      if (opts.body instanceof URLSearchParams) {
        if (!headers.has("content-type")) headers.set("content-type", "application/x-www-form-urlencoded;charset=UTF-8");
        opts.body = opts.body.toString();
      } else if (opts.body instanceof FormData) {
        const m = multipart(opts.body);
        headers.set("content-type", m.type);
        opts.body = m.body;
      }
      const plain = {};
      for (const [k, v] of headers) plain[k] = v;
      opts.headers = plain;
      const p = nativeFetch.call(G, String(url), opts);
      if (!opts.signal) return p;
      return new Promise((resolve, reject) => {
        opts.signal.addEventListener("abort", () => reject(opts.signal.reason), { once: true });
        p.then(resolve, reject);
      });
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

  // --- Small globals --------------------------------------------------------------------
  if (missing("Image")) {
    define(G, "Image", function Image(width, height) {
      const img = document.createElement("img");
      if (width !== undefined) img.setAttribute("width", String(width));
      if (height !== undefined) img.setAttribute("height", String(height));
      return img;
    });
  }
  if (missing("screen")) {
    const w = () => G.innerWidth || 1024, h = () => G.innerHeight || 768;
    define(G, "screen", Object.freeze({
      get width() { return w(); }, get height() { return h(); },
      get availWidth() { return w(); }, get availHeight() { return h(); },
      availLeft: 0, availTop: 0, colorDepth: 24, pixelDepth: 24,
      orientation: Object.freeze({ type: "landscape-primary", angle: 0 }),
    }));
  }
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
