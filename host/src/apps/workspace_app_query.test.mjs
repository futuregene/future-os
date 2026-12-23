// Deterministic contract tests for the shared app query cache.
// Run with: node --test host/src/apps/workspace_app_query.test.mjs
// Uses an injected clock and in-memory storage, so it never sleeps or touches
// the host filesystem.

import assert from "node:assert/strict";
import test from "node:test";

import { createQuery } from "./workspace_app_query.js";
import { createLifecycle, createPoller } from "./workspace_app_lifecycle.js";

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const tick = () => new Promise((resolve) => setImmediate(resolve));

function memoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    getItem(key) {
      return map.has(key) ? map.get(key) : null;
    },
    setItem(key, value) {
      map.set(key, String(value));
    },
    removeItem(key) {
      map.delete(key);
    },
    keys() {
      return [...map.keys()].sort();
    },
    has(key) {
      return map.has(key);
    },
  };
}

function fakeVisibility() {
  const winListeners = new Map();
  const docListeners = new Map();
  const on = (map) => (type, fn) => {
    if (!map.has(type)) map.set(type, new Set());
    map.get(type).add(fn);
  };
  const off = (map) => (type, fn) => {
    if (map.has(type)) map.get(type).delete(fn);
  };
  const fire = (map, type) => {
    for (const fn of [...(map.get(type) || [])]) fn();
  };
  const win = {
    futureApp: { id: "query-demo", active: true },
    addEventListener: on(winListeners),
    removeEventListener: off(winListeners),
  };
  const doc = {
    hidden: false,
    addEventListener: on(docListeners),
    removeEventListener: off(docListeners),
  };
  win.document = doc;
  return {
    win,
    doc,
    hide() {
      win.futureApp.active = false;
      fire(winListeners, "futureapp:visibilitychange");
    },
    show() {
      win.futureApp.active = true;
      fire(winListeners, "futureapp:visibilitychange");
    },
    emitWin(type, event) {
      for (const fn of [...(winListeners.get(type) || [])]) fn(event);
    },
  };
}

test("fresh TTL hits the cache without refetching and reports fromCache", async () => {
  let clock = 1_000;
  let calls = 0;
  const events = [];
  const query = createQuery(
    async ({ key }) => {
      calls += 1;
      return { key, n: calls };
    },
    {
      key: () => "range-a",
      ttlMs: 1_000,
      staleMs: 5_000,
      now: () => clock,
      onData: (data, meta) => events.push({ kind: "data", data, meta }),
      onLoading: (loading) => events.push({ kind: "loading", loading }),
    },
  );
  const first = await query.load();
  assert.deepEqual(first, { key: "range-a", n: 1 });
  assert.equal(calls, 1);
  assert.equal(query.loading, false);
  assert.deepEqual(query.data, first);
  assert.equal(query.key, "range-a");

  clock += 500;
  const second = await query.load();
  assert.deepEqual(second, first);
  assert.equal(calls, 1, "within TTL the fetcher is not called again");
  const last = events.filter((event) => event.kind === "data").at(-1);
  assert.equal(last.meta.fromCache, true);
  assert.equal(last.meta.stale, false);
  assert.deepEqual(
    events.filter((event) => event.kind === "loading").map((event) => event.loading),
    [true, false],
    "a cache hit does not flip loading on again",
  );
  query.dispose();
});

test("stale window returns old data immediately and refreshes single-flight in background", async () => {
  let clock = 5_000;
  let calls = 0;
  const gates = [];
  const dataEvents = [];
  const query = createQuery(
    ({ key }) => {
      calls += 1;
      const gate = deferred();
      gates.push({ gate, key });
      return gate.promise;
    },
    {
      key: "s",
      ttlMs: 1_000,
      staleMs: 5_000,
      now: () => clock,
      onData: (data, meta) => dataEvents.push({ data, meta }),
    },
  );
  const firstLoad = query.load();
  gates[0].gate.resolve({ v: 1 });
  assert.deepEqual(await firstLoad, { v: 1 });
  assert.equal(calls, 1);

  clock += 1_500; // past TTL, inside stale window
  const staleOne = await query.load();
  assert.deepEqual(staleOne, { v: 1 });
  assert.equal(calls, 2, "background refresh started once");
  const staleTwo = await query.load();
  assert.deepEqual(staleTwo, { v: 1 });
  assert.equal(calls, 2, "concurrent stale loads share the same background refresh");
  assert.equal(query.loading, true);
  const staleMeta = dataEvents.at(-1).meta;
  assert.equal(staleMeta.fromCache, true);
  assert.equal(staleMeta.stale, true);

  gates[1].gate.resolve({ v: 2 });
  await tick();
  assert.deepEqual(query.data, { v: 2 });
  assert.equal(query.loading, false);
  assert.equal(dataEvents.at(-1).meta.fromCache, false);

  clock += 1;
  const fresh = await query.load();
  assert.deepEqual(fresh, { v: 2 });
  assert.equal(calls, 2, "refreshed data is fresh again");
  query.dispose();
});

test("stale refresh failure reports an error and keeps the cached data", async () => {
  let clock = 0;
  let calls = 0;
  const errors = [];
  const query = createQuery(
    async () => {
      calls += 1;
      if (calls === 1) return { v: "ok" };
      throw new Error("boom");
    },
    {
      ttlMs: 100,
      staleMs: 1_000,
      now: () => clock,
      onError: (error) => errors.push(error.message),
    },
  );
  assert.deepEqual(await query.load(), { v: "ok" });
  clock += 200;
  assert.deepEqual(await query.load(), { v: "ok" });
  await tick();
  assert.deepEqual(errors, ["boom"]);
  assert.equal(query.error.message, "boom");
  assert.deepEqual(query.data, { v: "ok" }, "cached data survives a failed refresh");
  assert.equal(query.loading, false);
  query.dispose();
});

test("force bypasses a fresh cache and resolves fresh data", async () => {
  let clock = 0;
  let calls = 0;
  const query = createQuery(
    async () => {
      calls += 1;
      return { n: calls };
    },
    { ttlMs: 10_000, now: () => clock, onData: () => {} },
  );
  assert.deepEqual(await query.load(), { n: 1 });
  assert.deepEqual(await query.load(), { n: 1 });
  assert.equal(calls, 1);
  assert.deepEqual(await query.force(), { n: 2 });
  assert.equal(calls, 2);
  assert.deepEqual(await query.load(), { n: 2 });
  assert.equal(calls, 2);
  query.dispose();
});

test("in-flight requests are deduplicated per key and isolated between keys", async () => {
  const gates = new Map();
  const calls = [];
  const query = createQuery(
    ({ key }) => {
      calls.push(key);
      const gate = deferred();
      gates.set(key, gate);
      return gate.promise;
    },
    { ttlMs: 1_000, now: () => 0 },
  );
  const a1 = query.load({ key: "a" });
  const a2 = query.load({ key: "a" });
  const b = query.load({ key: "b" });
  assert.deepEqual(calls, ["a", "b"]);
  gates.get("a").resolve({ key: "a" });
  gates.get("b").resolve({ key: "b" });
  assert.deepEqual(await Promise.all([a1, a2, b]), [{ key: "a" }, { key: "a" }, { key: "b" }]);
  assert.deepEqual(calls, ["a", "b"]);
  query.dispose();
});

test("a late response from a superseded request cannot overwrite newer data", async () => {
  const first = deferred();
  const second = deferred();
  let calls = 0;
  const dataEvents = [];
  const query = createQuery(
    () => {
      calls += 1;
      return calls === 1 ? first.promise : second.promise;
    },
    { ttlMs: 10_000, now: () => 0, onData: (data, meta) => dataEvents.push({ data, meta }) },
  );
  const oldLoad = query.load();
  const newLoad = query.force();
  second.resolve({ v: "new" });
  assert.deepEqual(await newLoad, { v: "new" });
  first.resolve({ v: "old" });
  assert.deepEqual(await oldLoad, { v: "old" }, "the superseded caller still gets its own result");
  await tick();
  assert.deepEqual(query.data, { v: "new" });
  assert.deepEqual(dataEvents.at(-1).data, { v: "new" });
  assert.equal(dataEvents.some((event) => event.data.v === "old"), false);
  query.dispose();
});

test("AbortSignal rejects the caller, aborts the request and allows a retry", async () => {
  let calls = 0;
  let seenSignal = null;
  const gate = deferred();
  const query = createQuery(
    ({ signal }) => {
      calls += 1;
      if (calls === 1) {
        seenSignal = signal;
        return gate.promise;
      }
      return Promise.resolve({ v: "retry" });
    },
    { ttlMs: 1_000, now: () => 0 },
  );
  const controller = new AbortController();
  const pending = query.load({ signal: controller.signal });
  assert.equal(query.loading, true);
  controller.abort();
  await assert.rejects(pending, (error) => error.name === "AbortError");
  assert.equal(seenSignal.aborted, true);
  assert.equal(query.loading, false);
  assert.equal(query.peek(), undefined);
  assert.deepEqual(await query.load(), { v: "retry" });
  assert.equal(calls, 2);

  const alreadyAborted = new AbortController();
  alreadyAborted.abort();
  await assert.rejects(query.load({ signal: alreadyAborted.signal }), (error) => error.name === "AbortError");
  assert.equal(calls, 2, "an already-aborted signal does not start a fetch");
  query.dispose();
});

test("invalidate clears memory and storage, and ignores an in-flight response", async () => {
  let calls = 0;
  const gate = deferred();
  const storage = memoryStorage();
  const query = createQuery(
    () => {
      calls += 1;
      if (calls === 1) return Promise.resolve({ v: 1 });
      return gate.promise;
    },
    {
      appId: "invalidate-app",
      ttlMs: 10_000,
      now: () => 0,
      persist: { storage },
    },
  );
  assert.deepEqual(await query.load(), { v: 1 });
  assert.equal(storage.has("futureapp:query:invalidate-app:default"), true);
  query.invalidate();
  assert.equal(storage.has("futureapp:query:invalidate-app:default"), false);
  assert.equal(query.peek(), undefined);

  const inFlight = query.load({ key: "default" });
  query.invalidate();
  gate.resolve({ v: 2 });
  assert.deepEqual(await inFlight, { v: 2 });
  await tick();
  assert.equal(query.peek(), undefined, "invalidated in-flight response is not cached");
  assert.equal(query.data, undefined);
  assert.equal(calls, 2);
  query.dispose();
});

test("persistence stores under the app id prefix and hydrates a new instance", async () => {
  const storage = memoryStorage();
  let calls = 0;
  const first = createQuery(
    async () => {
      calls += 1;
      return { v: 1 };
    },
    {
      key: () => "7d",
      appId: "token-demo",
      ttlMs: 1_000,
      staleMs: 5_000,
      now: () => 1_000,
      persist: { storage },
    },
  );
  await first.load();
  assert.deepEqual(storage.keys(), ["futureapp:query:token-demo:7d"]);
  first.dispose();

  const events = [];
  let secondCalls = 0;
  const second = createQuery(
    async () => {
      secondCalls += 1;
      return { v: 2 };
    },
    {
      key: () => "7d",
      appId: "token-demo",
      ttlMs: 1_000,
      staleMs: 5_000,
      now: () => 1_500,
      persist: { storage },
      onData: (data, meta) => events.push({ data, meta }),
    },
  );
  const hydrated = await second.load();
  assert.deepEqual(hydrated, { v: 1 });
  assert.equal(secondCalls, 0, "fresh persisted data needs no fetch");
  assert.equal(events.at(-1).meta.fromCache, true);
  second.dispose();
});

test("persistence swallows JSON, quota, storage and size problems and can be disabled", async () => {
  const malformed = memoryStorage({ "futureapp:query:p:default": "{not json" });
  let calls = 0;
  const query = createQuery(
    async () => {
      calls += 1;
      return { v: "ok" };
    },
    { appId: "p", ttlMs: 100, now: () => 0, persist: { storage: malformed } },
  );
  assert.deepEqual(await query.load(), { v: "ok" });

  const throwing = {
    getItem() {
      throw new Error("storage disabled");
    },
    setItem() {
      throw new Error("quota exceeded");
    },
    removeItem() {
      throw new Error("storage disabled");
    },
  };
  const quotaQuery = createQuery(
    async () => {
      calls += 1;
      return { v: "quota ok" };
    },
    { appId: "p", now: () => 0, persist: { storage: throwing } },
  );
  assert.deepEqual(await quotaQuery.load(), { v: "quota ok" });
  quotaQuery.invalidate();

  const circular = {};
  circular.self = circular;
  const circularQuery = createQuery(
    async () => circular,
    { appId: "p", now: () => 0, persist: { storage: memoryStorage() } },
  );
  assert.equal(await circularQuery.load(), circular);

  const small = memoryStorage();
  const sizedQuery = createQuery(
    async () => ({ text: "x".repeat(200) }),
    { appId: "p", now: () => 0, persist: { storage: small, maxBytes: 32 } },
  );
  await sizedQuery.load();
  assert.deepEqual(small.keys(), [], "results above maxBytes are not persisted");

  const disabled = memoryStorage();
  const plain = createQuery(
    async () => ({ v: 1 }),
    { appId: "p", now: () => 0, persist: false, storage: disabled },
  );
  assert.deepEqual(await plain.load(), { v: 1 });
  assert.deepEqual(disabled.keys(), []);
  assert.equal(calls, 2);
  query.dispose();
  plain.dispose();
});

test("errors reject load, set state and recover on the next load", async () => {
  let calls = 0;
  const errors = [];
  const query = createQuery(
    async () => {
      calls += 1;
      if (calls === 1) throw new Error("boom");
      return { v: "ok" };
    },
    {
      ttlMs: 1_000,
      now: () => 0,
      onError: (error) => errors.push(error.message),
      onLoading: () => {},
    },
  );
  await assert.rejects(query.load(), /boom/);
  assert.equal(query.error.message, "boom");
  assert.equal(query.loading, false);
  assert.deepEqual(errors, ["boom"]);
  assert.deepEqual(await query.load(), { v: "ok" });
  assert.equal(query.error, null);
  assert.deepEqual(query.data, { v: "ok" });
  query.dispose();
});

test("dispose aborts in-flight work and stops callbacks", async () => {
  let callbackCount = 0;
  let seenSignal = null;
  const gate = deferred();
  const query = createQuery(
    ({ signal }) => {
      seenSignal = signal;
      return gate.promise;
    },
    {
      onData: () => {
        callbackCount += 1;
      },
      onLoading: () => {
        callbackCount += 1;
      },
      onError: () => {
        callbackCount += 1;
      },
    },
  );
  const pending = query.load();
  const before = callbackCount;
  query.dispose();
  assert.equal(seenSignal.aborted, true);
  gate.resolve({ v: 1 });
  assert.deepEqual(await pending, { v: 1 });
  await tick();
  assert.equal(callbackCount, before, "no callbacks after dispose");
  assert.equal(await query.load(), undefined);
  query.dispose(); // idempotent
});

test("query.load pairs with createPoller for visibility paused polling", async () => {
  let calls = 0;
  const vis = fakeVisibility();
  const query = createQuery(
    async () => {
      calls += 1;
      return { n: calls };
    },
    { ttlMs: 0, now: () => 0, window: vis.win, document: vis.doc },
  );
  const poller = createPoller(() => query.load({ force: true }), {
    intervalMs: 60_000,
    immediate: true,
    window: vis.win,
    document: vis.doc,
  });
  poller.start();
  await tick();
  assert.equal(calls, 1);
  vis.hide();
  vis.show();
  await tick();
  assert.equal(calls, 2, "showing the app refreshes once through the existing poller");
  poller.dispose();
  query.dispose();
});

test("createLifecycle persists for a host flush and reports storage failures", () => {
  const vis = fakeVisibility();
  const storage = memoryStorage();
  let hook = null;
  let unregistered = 0;
  vis.win.futureApp.registerLifecycle = (registered) => {
    hook = registered;
    return () => {
      hook = null;
      unregistered += 1;
    };
  };
  let draft = { range: "7d", note: "unsaved" };
  let broken = false;
  let silent = false;
  const flaky = {
    getItem: (key) => storage.getItem(key),
    setItem: (key, value) => {
      if (broken) throw new Error("quota");
      if (!silent) storage.setItem(key, value);
    },
    removeItem: (key) => storage.removeItem(key),
  };
  const lifecycle = createLifecycle({
    storageKey: "draft",
    appId: "life-demo",
    storage: flaky,
    window: vis.win,
    document: vis.doc,
    saveState: () => draft,
  });
  assert.equal(typeof hook.save, "function");
  assert.equal(hook.save(), true);
  assert.deepEqual(JSON.parse(storage.getItem("futureapp:lifecycle:life-demo:draft")), draft);
  draft = { range: "30d", note: "later" };
  assert.equal(hook.save(), true);
  assert.deepEqual(JSON.parse(storage.getItem("futureapp:lifecycle:life-demo:draft")), draft);
  broken = true;
  assert.equal(hook.save(), false, "a storage exception is not safe to discard");
  broken = false;
  silent = true;
  draft = { range: "30d", note: "changed but dropped" };
  assert.equal(hook.save(), false, "a write that does not stick is not safe to discard");
  silent = false;
  lifecycle.dispose();
  lifecycle.dispose();
  assert.equal(unregistered, 1);
  assert.equal(hook, null);
});

test("createLifecycle with nothing to persist acknowledges a host flush", () => {
  const vis = fakeVisibility();
  let hook = null;
  vis.win.futureApp.registerLifecycle = (registered) => {
    hook = registered;
    return () => {};
  };
  const lifecycle = createLifecycle({
    appId: "no-state",
    storage: null,
    window: vis.win,
    document: vis.doc,
  });
  assert.equal(hook.save(), true, "no saveState means there is no draft to lose");
  lifecycle.dispose();
});

test("createLifecycle restores state, saves on hide and pagehide, and cleans listeners", () => {
  const vis = fakeVisibility();
  const storage = memoryStorage();
  const key = "futureapp:lifecycle:life-demo:view";
  let restored = null;
  const first = createLifecycle({
    storageKey: "view",
    appId: "life-demo",
    storage,
    window: vis.win,
    document: vis.doc,
    saveState: () => ({ range: "7d" }),
    restoreState: (state) => {
      restored = state;
    },
  });
  assert.equal(first.active, true);
  assert.equal(restored, null, "nothing persisted yet");
  first.save();
  assert.deepEqual(JSON.parse(storage.getItem(key)), { range: "7d" });

  let restoredSecond = null;
  const second = createLifecycle({
    storageKey: "view",
    appId: "life-demo",
    storage,
    window: vis.win,
    document: vis.doc,
    restoreState: (state) => {
      restoredSecond = state;
    },
  });
  assert.deepEqual(restoredSecond, { range: "7d" });

  const events = [];
  const third = createLifecycle({
    storageKey: "view",
    appId: "life-demo",
    storage,
    window: vis.win,
    document: vis.doc,
    saveState: () => ({ range: "today" }),
    onSuspend: () => events.push("suspend"),
    onResume: () => events.push("resume"),
  });
  vis.hide();
  assert.deepEqual(events, ["suspend"]);
  assert.deepEqual(JSON.parse(storage.getItem(key)), { range: "today" });
  vis.show();
  assert.deepEqual(events, ["suspend", "resume"]);
  first.dispose();
  second.dispose();
  third.dispose();

  let current = "pagehide-state";
  const fourth = createLifecycle({
    storageKey: "view",
    appId: "life-demo",
    storage,
    window: vis.win,
    document: vis.doc,
    saveState: () => ({ range: current }),
  });
  vis.emitWin("pagehide");
  assert.deepEqual(JSON.parse(storage.getItem(key)), { range: "pagehide-state" });
  vis.emitWin("beforeunload");
  assert.deepEqual(JSON.parse(storage.getItem(key)), { range: "pagehide-state" });
  fourth.dispose();
  current = "after-dispose";
  vis.emitWin("pagehide");
  assert.deepEqual(
    JSON.parse(storage.getItem(key)),
    { range: "pagehide-state" },
    "dispose removes pagehide/beforeunload listeners",
  );
});
