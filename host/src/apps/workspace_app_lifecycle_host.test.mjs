// Contract tests for the injected app runtime's lifecycle flush handshake.
// Extracts the embedded runtime script and runs it against a minimal window so
// a change to the parent/iframe protocol is caught without launching a browser.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("./runtime/main.ts", import.meta.url), "utf8");
const embedded = source.match(/const RUNTIME_JS = String\.raw`([\s\S]*?)`;\n/);
assert.ok(embedded, "main.ts embeds RUNTIME_JS");

function loadRuntime(options = {}) {
  const listeners = new Map();
  const reports = [];
  const frames = [];
  const parent = {
    postMessage(message) {
      reports.push(message);
    },
  };
  const documentElement = { setAttribute() {}, style: {} };
  const doc = {
    hidden: false,
    readyState: options.readyState ?? "loading",
    documentElement,
    body: {},
    addEventListener(type, fn) {
      listeners.set(`document:${type}`, fn);
    },
    removeEventListener() {},
  };
  const win = {
    parent,
    document: doc,
    location: { pathname: "/a/demo/index.html", search: "", hash: "" },
    history: { replaceState() {} },
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    addEventListener(type, fn) {
      listeners.set(`window:${type}`, fn);
    },
    removeEventListener() {},
    dispatchEvent() {},
    fetch: async () => new Response(""),
    requestAnimationFrame(fn) {
      frames.push(fn);
      return frames.length;
    },
  };
  const performance = {
    now: () => 42.25,
    getEntriesByType(type) {
      if (type === "navigation") {
        return [{ responseStart: 4.2, domInteractive: 11.8, domContentLoadedEventEnd: 12.1, loadEventEnd: 19.9 }];
      }
      if (type === "paint") return [{ name: "first-contentful-paint", startTime: 23.4 }];
      return [];
    },
  };
  const context = vm.createContext({
    window: win,
    document: doc,
    location: win.location,
    history: win.history,
    sessionStorage: { getItem: () => "session-token", setItem() {} },
    localStorage: win.localStorage,
    URLSearchParams,
    Headers,
    CustomEvent: class CustomEvent {
      constructor(type, init) {
        this.type = type;
        this.detail = init?.detail;
      }
    },
    Response,
    performance,
    setTimeout(fn) {
      fn();
      return 1;
    },
    console,
  });
  vm.runInContext(embedded[1], context);
  return {
    app: win.futureApp,
    reports,
    flush(requestId) {
      listeners.get("window:message")({
        source: parent,
        data: { type: "future-app:flush-state", requestId },
      });
      // postMessage structured-clones into the parent realm; JSON does the
      // same for these plain records and avoids cross-realm prototype checks.
      return JSON.parse(JSON.stringify(reports.at(-1)));
    },
    painted(triggerLoad = true) {
      if (triggerLoad && doc.readyState !== "complete") listeners.get("window:load")?.();
      while (frames.length) frames.shift()();
      const report = reports.find(message => message.type === "future-app:painted");
      return report ? JSON.parse(JSON.stringify(report)) : null;
    },
  };
}

test("an app without registered lifecycle savers is not safe to discard", () => {
  const runtime = loadRuntime();
  assert.deepEqual(runtime.flush(1), {
    type: "future-app:state",
    requestId: 1,
    registered: false,
    ok: false,
  });
});

test("the runtime announces paint timing after load and two animation frames", () => {
  const delayed = loadRuntime();
  assert.equal(delayed.painted(false), null, "waiting for load keeps the first frame quiet");
  assert.equal(delayed.painted().at, 42.3);
});

test("paint timing includes browser navigation and first-contentful paint", () => {
  const ready = loadRuntime({ readyState: "complete" });
  assert.deepEqual(ready.painted(), {
    type: "future-app:painted",
    id: "demo",
    at: 42.3,
    responseStart: 4.2,
    domInteractive: 11.8,
    domContentLoaded: 12.1,
    loadEventEnd: 19.9,
    firstContentfulPaint: 23.4,
  });
});

test("lifecycle flush reports success only when every registered saver succeeds", () => {
  const runtime = loadRuntime();
  let calls = 0;
  const unregisterGood = runtime.app.registerLifecycle({
    save() {
      calls += 1;
      return true;
    },
  });
  assert.deepEqual(runtime.flush(2), {
    type: "future-app:state",
    requestId: 2,
    registered: true,
    ok: true,
  });
  assert.equal(calls, 1, "flush invokes the saver once");

  const unregisterBad = runtime.app.registerLifecycle({ save: () => false });
  assert.equal(runtime.flush(3).ok, false, "a failed save rejects the flush");
  unregisterBad();

  const unregisterThrow = runtime.app.registerLifecycle({
    save() {
      throw new Error("quota");
    },
  });
  assert.equal(runtime.flush(4).ok, false, "a throwing saver rejects the flush");
  unregisterThrow();
  unregisterThrow(); // idempotent

  assert.equal(runtime.flush(5).ok, true, "only the successful saver remains");
  unregisterGood();
  assert.equal(runtime.flush(6).registered, false, "unregister removes the saver");
});

test("an invalid registration is ignored and a second saver cannot hide a failure", () => {
  const runtime = loadRuntime();
  const unregister = runtime.app.registerLifecycle({});
  assert.equal(typeof unregister, "function");
  assert.equal(runtime.flush(7).registered, false);

  runtime.app.registerLifecycle({ save: () => true });
  runtime.app.registerLifecycle({ save: () => false });
  assert.equal(runtime.flush(8).ok, false);
});
