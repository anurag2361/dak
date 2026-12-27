// The `pm` API that Postman scripts expect. `__in`, `__send`, `__sleep` and `__dynamic` come from script.rs.
"use strict";
(() => {
  const input = JSON.parse(__in);
  const out = { tests: [], logs: [], ops: [], request: null };
  const unsupported = (name) => { throw new Error(`${name} is not supported by this app`); };
  const show = (v) => {
    if (typeof v === "string") return `'${v}'`;
    if (typeof v === "function") return "a function";
    if (v instanceof Error) return String(v);
    if (v === response) return `response ${v.code}`;
    try { return JSON.stringify(v) ?? String(v); } catch { return String(v); }
  };

  // ---- console ----
  const log = (level) => (...args) =>
    out.logs.push((level ? level + ": " : "") + args.map((a) => (typeof a === "string" ? a : show(a))).join(" "));
  globalThis.console = { log: log(""), info: log(""), debug: log(""), warn: log("warning"), error: log("error") };

  // ---- variables ----
  const asText = (v) => (v !== null && typeof v === "object" ? JSON.stringify(v) : String(v ?? ""));
  const scope = (name) => {
    const map = new Map(Object.entries(input.vars[name]));
    return {
      name: name === "env" ? input.envName : undefined,
      get: (k) => map.get(k),
      has: (k) => map.has(k),
      set: (k, v) => { map.set(k, v); out.ops.push([name, k, asText(v)]); },
      unset: (k) => { map.delete(k); out.ops.push([name, k, null]); },
      clear() { for (const k of [...map.keys()]) this.unset(k); },
      toObject: () => Object.fromEntries(map),
      replaceIn: (text) => replaceIn(text),
    };
  };
  const [local, env, collection, globals] = ["local", "env", "collection", "globals"].map(scope);
  const order = [local, env, collection, globals];
  const lookup = (k) => order.find((s) => s.has(k))?.get(k);
  const replaceIn = (text, depth = 0) =>
    String(text).replace(/\{\{([^{}]+)\}\}/g, (all, name) => {
      const value = lookup(name.trim());
      if (value === undefined) return __dynamic(name.trim()) ?? all;
      return depth < 8 ? replaceIn(asText(value), depth + 1) : all;
    });
  const variables = {
    ...local,
    get: lookup,
    has: (k) => order.some((s) => s.has(k)),
    toObject: () => Object.assign({}, ...order.map((s) => s.toObject()).reverse()),
  };

  // ---- key/value lists (headers, query) ----
  const list = (rows, sameKey) => ({
    get: (k) => rows.find((r) => !r.disabled && sameKey(r.key, k))?.value,
    has: (k) => rows.some((r) => !r.disabled && sameKey(r.key, k)),
    one: (k) => rows.find((r) => sameKey(r.key, k)),
    add: (row) => { rows.push(row); },
    upsert(row) {
      const old = this.one(row.key);
      if (old) Object.assign(old, { disabled: false }, row); else rows.push(row);
    },
    remove(k) {
      const key = typeof k === "string" ? k : k.key;
      for (let i = rows.length; i--; ) if (sameKey(rows[i].key, key)) rows.splice(i, 1);
    },
    clear: () => { rows.length = 0; },
    each: (fn) => rows.forEach((r) => fn(r)),
    all: () => rows,
    count: () => rows.length,
    toObject: () => Object.fromEntries(rows.filter((r) => !r.disabled).map((r) => [r.key, r.value])),
  });
  const exact = (a, b) => a === b;
  const anyCase = (a, b) => String(a).toLowerCase() === String(b).toLowerCase();

  // ---- request ----
  const raw = input.request;
  raw.header ??= [];
  const parseUrl = (text) => {
    const query = text.split("#")[0].split("?").slice(1).join("?");
    const rows = query.split("&").filter(Boolean).map((p) => {
      const [key, ...value] = p.split("=");
      return { key, value: value.join("=") };
    });
    const base = text.split(/[?#]/)[0].replace(/^[^/]*:\/\//, "");
    let written = JSON.stringify(rows);
    const url = {
      query: list(rows, exact),
      getHost: () => base.split("/")[0],
      getPath: () => "/" + base.split("/").slice(1).join("/"),
      getQueryString: () => rows.filter((r) => !r.disabled).map((r) => `${r.key}=${r.value}`).join("&"),
      toString() {
        if (JSON.stringify(rows) === written) return text;
        written = JSON.stringify(rows);
        const q = this.getQueryString();
        return (text = text.split("?")[0] + (q && "?" + q));
      },
      toJSON() { return this.toString(); },
    };
    return url;
  };
  const originalUrl = raw.url?.raw ?? raw.url ?? "";
  let url = parseUrl(originalUrl);
  const request = {
    method: raw.method,
    headers: list(raw.header, anyCase),
    body: raw.body ? Object.assign(raw.body, { toString: () => raw.body.raw ?? "" }) : undefined,
    get url() { return url; },
    set url(v) { url = parseUrl(String(v)); },
    addHeader(h) { this.headers.add(h); },
    removeHeader(k) { this.headers.remove(k); },
  };

  // ---- responses ----
  const makeResponse = (r, body) => {
    const rows = r.headers.map(([key, value]) => ({ key, value }));
    const res = {
      code: r.code, status: r.status, responseTime: r.time, responseSize: r.size,
      headers: list(rows, anyCase),
      text: () => body,
      json: () => JSON.parse(body),
      reason: () => r.status,
    };
    Object.defineProperty(res, "to", { get: () => assertion({ val: res, not: false }) });
    return res;
  };
  const response = input.response ? makeResponse(input.response, __body) : undefined;

  // ---- expect (the commonly used part of Chai) ----
  const isObject = (v) => v !== null && typeof v === "object";
  const equal = (a, b) => {
    if (Object.is(a, b)) return true;
    if (!isObject(a) || !isObject(b) || Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false;
    if (a instanceof Date) return +a === +b;
    if (a instanceof RegExp) return String(a) === String(b);
    if (a instanceof Map || a instanceof Set) return equal([...a], [...b]);
    const keys = Object.keys(a);
    return keys.length === Object.keys(b).length && keys.every((k) => Object.hasOwn(b, k) && equal(a[k], b[k]));
  };
  const same = (s) => (s.deep ? equal : (a, b) => a === b);
  const typeOf = (v) => (v === null ? "null" : Object.prototype.toString.call(v).slice(8, -1).toLowerCase());
  const at = (value, path) =>
    path.replace(/\[(\w+)\]/g, ".$1").split(".").filter(Boolean).reduce((v, k) => v?.[k], value);
  const size = (v) => v?.length ?? v?.size ?? (isObject(v) ? Object.keys(v).length : undefined);
  const includes = (s, x) => {
    if (typeof s.val === "string") return s.val.includes(x);
    if (Array.isArray(s.val)) return s.val.some((v) => same(s)(v, x));
    if (s.val instanceof Set || s.val instanceof Map) return s.val.has(x);
    if (isObject(s.val) && isObject(x)) return Object.keys(x).every((k) => same(s)(s.val[k], x[k]));
    throw new AssertionError(`cannot check what ${show(s.val)} includes`);
  };

  class AssertionError extends Error {}
  AssertionError.prototype.name = "AssertionError";

  const check = (s, ok, text, val = s.val) => {
    if (Boolean(ok) === s.not) {
      throw new AssertionError(`${s.msg ? s.msg + ": " : ""}expected ${show(s.val)} ${s.not ? "not " : ""}to ${text}`);
    }
    return assertion({ ...s, val });
  };
  const compare = (ok, text) => (s, limit) => {
    const v = s.size ? size(s.val) : s.val;
    if (typeof v !== "number" && !(v instanceof Date)) throw new AssertionError(`expected ${show(v)} to be a number or a date`);
    return check(s, ok(v, limit), `${s.size ? "have length" : "be"} ${text} ${show(limit)}`);
  };
  const codeBetween = (text, from, to = from) => (s) =>
    check(s, s.val.code >= from && s.val.code <= to, `be ${text}`);

  const WORDS = new Set("to be been is that which and has have with at of same but does still also".split(" "));
  const FLAGS = { not: (s) => ({ not: !s.not }), deep: () => ({ deep: true }), nested: () => ({ nested: true }), own: () => ({}), any: () => ({ any: true }), all: () => ({ any: false }) };

  const GETTERS = {
    ok: (s) => (s.val === response && response ? codeBetween("ok", 200, 299)(s) : check(s, s.val, "be truthy")),
    true: (s) => check(s, s.val === true, "be true"),
    false: (s) => check(s, s.val === false, "be false"),
    null: (s) => check(s, s.val === null, "be null"),
    undefined: (s) => check(s, s.val === undefined, "be undefined"),
    NaN: (s) => check(s, Number.isNaN(s.val), "be NaN"),
    exist: (s) => check(s, s.val != null, "exist"),
    empty: (s) => check(s, size(s.val) === 0, "be empty"),
    success: codeBetween("a success", 200, 299),
    redirection: codeBetween("a redirection", 300, 399),
    clientError: codeBetween("a client error", 400, 499),
    serverError: codeBetween("a server error", 500, 599),
    error: codeBetween("an error", 400, 599),
    accepted: codeBetween("accepted (202)", 202),
    badRequest: codeBetween("a bad request (400)", 400),
    unauthorized: codeBetween("unauthorized (401)", 401),
    forbidden: codeBetween("forbidden (403)", 403),
    notFound: codeBetween("not found (404)", 404),
    rateLimited: codeBetween("rate limited (429)", 429),
    withBody: (s) => check(s, s.val.text(), "have a body"),
    json: (s) => {
      let ok = true;
      try { s.val.json(); } catch { ok = false; }
      return check(s, ok, "have a JSON body");
    },
  };

  const instanceOf = (s, type) => check(s, s.val instanceof type, `be an instance of ${type.name}`);
  const METHODS = {
    equal: (s, x) => check(s, same(s)(s.val, x), `equal ${show(x)}`),
    eql: (s, x) => check(s, equal(s.val, x), `deeply equal ${show(x)}`),
    above: compare((a, b) => a > b, "above"),
    least: compare((a, b) => a >= b, "at least"),
    below: compare((a, b) => a < b, "below"),
    most: compare((a, b) => a <= b, "at most"),
    within(s, from, to) {
      const v = s.size ? size(s.val) : s.val;
      return check(s, v >= from && v <= to, `be within ${from}..${to}`);
    },
    closeTo: (s, x, delta) => check(s, Math.abs(s.val - x) <= delta, `be close to ${x} ± ${delta}`),
    match: (s, re) => check(s, re.test(s.val), `match ${re}`),
    string: (s, x) => check(s, typeof s.val === "string" && s.val.includes(x), `contain ${show(x)}`),
    oneOf: (s, options) => check(s, options.some((x) => same(s)(s.val, x)), `be one of ${show(options)}`),
    satisfy: (s, fn) => check(s, fn(s.val), "satisfy the given function"),
    instanceof: instanceOf,
    instanceOf,
    property(s, name, ...want) {
      const child = s.nested ? at(s.val, name) : s.val?.[name];
      const found = s.nested ? child !== undefined : s.val != null && name in Object(s.val);
      const ok = found && (!want.length || same(s)(child, want[0]));
      return check(s, ok, `have property ${show(name)}${want.length ? ` of ${show(want[0])}, got ${show(child)}` : ""}`, s.not ? s.val : child);
    },
    keys(s, ...names) {
      const want = names.flatMap((n) => (isObject(n) && !Array.isArray(n) ? Object.keys(n) : n)).map(String);
      const have = isObject(s.val) ? Object.keys(s.val) : [];
      const ok = s.any
        ? want.some((k) => have.includes(k))
        : want.every((k) => have.includes(k)) && (s.contains || want.length === have.length);
      return check(s, ok, `have keys ${show(want)}`);
    },
    members(s, want) {
      const has = (all, x) => all.some((v) => same(s)(v, x));
      const ok = Array.isArray(s.val) && want.every((x) => has(s.val, x)) &&
        (s.contains || (s.val.length === want.length && s.val.every((x) => has(want, x))));
      return check(s, ok, `have members ${show(want)}`);
    },
    throw(s, want) {
      let error;
      try { s.val(); } catch (e) { error = e; }
      const ok = error !== undefined && (want === undefined || (typeof want === "function" ? error instanceof want
        : want instanceof RegExp ? want.test(error?.message) : String(error?.message).includes(want)));
      return check(s, ok, "throw");
    },
    // Response checks
    status: (s, x) => check(s, typeof x === "number" ? s.val.code === x : s.val.status === x, `have status ${show(x)}, got ${s.val.code} ${s.val.status}`),
    header(s, name, ...want) {
      const got = s.val.headers.get(name);
      return check(s, got !== undefined && (!want.length || got === want[0]), `have header ${show(name)}${want.length ? ` of ${show(want[0])}, got ${show(got)}` : ""}`);
    },
    body(s, ...want) {
      const text = s.val.text(), [x] = want;
      return check(s, !want.length ? text : x instanceof RegExp ? x.test(text) : text === x, `have ${want.length ? "the given" : "a"} body`);
    },
    jsonBody(s, ...want) {
      let body;
      try { body = s.val.json(); } catch { return check(s, false, "have a JSON body"); }
      const [x, value] = want;
      const ok = !want.length || (typeof x === "string"
        ? (want.length > 1 ? equal(at(body, x), value) : at(body, x) !== undefined) : equal(body, x));
      return check(s, ok, `have JSON body ${want.map(show).join(" = ")}`);
    },
    jsonSchema: () => unsupported("jsonSchema"),
  };
  for (const [name, others] of Object.entries({
    equal: "equals eq", eql: "eqls", above: "gt greaterThan", least: "gte", below: "lt lessThan", most: "lte",
    closeTo: "approximately", match: "matches", property: "ownProperty haveOwnProperty", keys: "key", throw: "throws Throw", satisfy: "satisfies",
  })) for (const other of others.split(" ")) METHODS[other] = METHODS[name];

  // Words that can be called or chained: `.an('array')`, `.include(x)`, `.include.keys(…)`, `.length.above(1)`.
  const BOTH = {
    a: [(s, type) => check(s, typeOf(s.val) === type.toLowerCase(), `be a ${type}, got ${typeOf(s.val)}`), {}],
    include: [(s, x) => check(s, includes(s, x), `include ${show(x)}`), { contains: true }],
    length: [(s, n) => check(s, size(s.val) === n, `have length ${n}, got ${size(s.val)}`), { size: true }],
  };
  Object.assign(BOTH, { an: BOTH.a, includes: BOTH.include, contain: BOTH.include, contains: BOTH.include, lengthOf: BOTH.length });

  // Unknown words throw, so a typo or missing feature can never look like a passing test.
  const assertion = (s) => new Proxy({}, {
    get(_, word) {
      if (typeof word === "symbol" || word === "then" || word === "toJSON") return undefined;
      if (WORDS.has(word)) return assertion(s);
      if (Object.hasOwn(FLAGS, word)) return assertion({ ...s, ...FLAGS[word](s) });
      if (Object.hasOwn(GETTERS, word)) return GETTERS[word](s);
      if (Object.hasOwn(METHODS, word)) return (...args) => METHODS[word](s, ...args);
      if (Object.hasOwn(BOTH, word)) {
        const [call, flags] = BOTH[word];
        return new Proxy((...args) => call(s, ...args), { get: (_, next) => assertion({ ...s, ...flags })[next] });
      }
      return unsupported(`The check ".${word}"`);
    },
  });
  const expect = (val, msg) => assertion({ val, msg, not: false });
  expect.fail = (msg) => { throw new AssertionError(msg ?? "expect.fail()"); };

  // ---- tests ----
  const failure = (e) => (e instanceof Error ? (e instanceof AssertionError ? e.message : `${e.name}: ${e.message}`) : String(e));
  const test = (name, fn) => {
    const result = { name: String(name), passed: false, error: "did not finish" };
    out.tests.push(result);
    const pass = () => { result.passed = true; result.error = null; };
    const fail = (e) => { result.error = failure(e); };
    try {
      const value = fn.length ? new Promise((ok, no) => fn((e) => (e ? no(e) : ok()))) : fn();
      if (typeof value?.then === "function") value.then(pass, fail); else pass();
    } catch (e) { fail(e); }
  };
  test.skip = (name) => { out.tests.push({ name: String(name), passed: true, error: "skipped" }); };

  // ---- pm.sendRequest ----
  const sendRequest = (what, callback) => {
    const req = typeof what === "string" ? { url: what } : { ...what };
    req.url = replaceIn(req.url?.raw ?? req.url);
    const headers = req.header ?? req.headers ?? [];
    req.header = Array.isArray(headers) ? headers : Object.entries(headers).map(([key, value]) => ({ key, value }));
    if (typeof req.body === "string") req.body = { mode: "raw", raw: req.body };
    delete req.headers;
    const reply = JSON.parse(__send(JSON.stringify(req)));
    const error = reply.error ? new Error(reply.error) : null;
    const res = error ? undefined : makeResponse(reply, reply.body);
    if (callback) { callback(error, res); return; }
    return error ? Promise.reject(error) : Promise.resolve(res);
  };

  // ---- timers: run in order once the script has returned ----
  let timers = [], timerId = 0, clock = 0;
  const addTimer = (every) => (fn, ms = 0, ...args) => {
    timers.push({ id: ++timerId, at: clock + Math.max(+ms || 0, 1), fn: () => fn(...args), every: every && Math.max(+ms || 0, 1) });
    return timerId;
  };
  globalThis.setTimeout = addTimer(false);
  globalThis.setInterval = addTimer(true);
  globalThis.clearTimeout = globalThis.clearInterval = (id) => { timers = timers.filter((t) => t.id !== id); };
  globalThis.__tick = () => {
    if (!timers.length) return false;
    const next = timers.reduce((a, b) => (b.at < a.at ? b : a));
    __sleep(next.at - clock);
    clock = next.at;
    if (next.every) next.at += next.every; else clearTimeout(next.id);
    try { next.fn(); } catch (e) { scriptFailed("Timer")(e); }
    return true;
  };

  // ---- globals ----
  const strict = (name, object) => new Proxy(object, {
    get: (o, k) => (k in o || typeof k === "symbol" || k === "then" || k === "toJSON" ? o[k] : unsupported(`${name}.${String(k)}`)),
  });
  globalThis.pm = strict("pm", {
    environment: env, globals, collectionVariables: collection, variables, request, response, test, expect, sendRequest,
    info: { eventName: input.phase, requestName: input.name, requestId: "", iteration: 0, iterationCount: 1 },
    iterationData: { get: () => undefined, has: () => false, toObject: () => ({}) },
    execution: { setNextRequest() {} },
  });
  globalThis.postman = strict("postman", {
    setEnvironmentVariable: env.set, getEnvironmentVariable: env.get, clearEnvironmentVariable: env.unset,
    setGlobalVariable: globals.set, getGlobalVariable: globals.get, clearGlobalVariable: globals.unset,
    setNextRequest() {}, getResponseHeader: (k) => response?.headers.get(k),
  });
  const legacyTests = (globalThis.tests = {});
  if (response) {
    globalThis.responseBody = response.text();
    globalThis.responseCode = { code: response.code, name: response.status };
    globalThis.responseTime = response.responseTime;
  }
  globalThis.require = (name) => unsupported(`require("${name}")`);
  const ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  globalThis.btoa = (text) => {
    let bits = "";
    for (const c of String(text)) {
      if (c.charCodeAt(0) > 255) throw new Error("btoa: text contains characters outside Latin-1");
      bits += c.charCodeAt(0).toString(2).padStart(8, "0");
    }
    const encoded = (bits.match(/.{1,6}/g) ?? []).map((b) => ALPHABET[parseInt(b.padEnd(6, "0"), 2)]).join("");
    return encoded.padEnd(Math.ceil(encoded.length / 4) * 4, "=");
  };
  globalThis.atob = (text) => {
    const bits = [...String(text).replace(/[=\s]/g, "")].map((c) => {
      const n = ALPHABET.indexOf(c);
      if (n < 0) throw new Error("atob: invalid base64");
      return n.toString(2).padStart(6, "0");
    }).join("");
    return (bits.match(/.{8}/g) ?? []).map((b) => String.fromCharCode(parseInt(b, 2))).join("");
  };

  // ---- run ----
  const scriptFailed = (where) => (e) => { out.tests.push({ name: `${where} script`, passed: false, error: failure(e) }); };
  const AsyncFunction = (async () => {}).constructor;
  let finished = false;
  globalThis.__finish = () => {
    if (!finished) scriptFailed("Unfinished")(new Error("stopped before it completed"));
    for (const [name, passed] of Object.entries(legacyTests)) out.tests.push({ name, passed: !!passed, error: passed ? null : "is false" });
    if (input.phase === "prerequest") {
      raw.method = request.method;
      if (String(url) !== originalUrl) raw.url = { raw: String(url), query: url.query.all(), variable: raw.url?.variable };
      raw.body = request.body;
      out.request = raw;
    }
    return JSON.stringify(out);
  };

  // Must stay last: an endless script never gets past this point.
  (async () => {
    for (const { from, code } of input.scripts) {
      try { await new AsyncFunction(code)(); } catch (e) { scriptFailed(from)(e); }
    }
    finished = true;
  })();
})();
