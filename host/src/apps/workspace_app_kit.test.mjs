import assert from "node:assert/strict";
import test from "node:test";
import { downsampleSeries, linePoints, seriesSummary } from "./workspace_app_chart.js";
import { createDiagnostics, summarizeTimings } from "./workspace_app_diagnostics.js";
import { pageInfo, sortRows, windowRows } from "./workspace_app_table.js";
import { validateForm } from "./workspace_app_form.js";
import { createStorage } from "./workspace_app_storage.js";
import { runPool, createBackgroundTasks } from "./workspace_app_tasks.js";

test("chart helpers downsample and project finite series", () => {
  assert.deepEqual(downsampleSeries([0, 1, 2, 3, 4], 3), [0, 2, 4]);
  assert.equal(downsampleSeries([1, NaN, Infinity, 3], 10).length, 2);
  const points = linePoints([1, 3, 2], 100, 30, 2);
  assert.equal(points.split(" ").length, 3);
  assert.equal(points.startsWith("2.00,28.00"), true);
  assert.deepEqual(seriesSummary([1, 4, 2]), { count: 3, min: 1, max: 4, last: 2, change: 1 });
});

test("table helpers window, page and sort without mutating the source", () => {
  const rows = [{ n: 3 }, { n: 1 }, { n: 2 }];
  assert.deepEqual(windowRows(rows, { offset: 1, limit: 1 }), [{ n: 1 }]);
  assert.deepEqual(pageInfo(120, 50, 50), { page: 2, pages: 3, from: 51, to: 100, total: 120 });
  assert.deepEqual(sortRows(rows, row => row.n).map(row => row.n), [1, 2, 3]);
  assert.deepEqual(rows.map(row => row.n), [3, 1, 2]);
});

test("forms validate required, range and pattern rules", () => {
  const check = validateForm({ amount: 5, email: "bad" }, {
    amount: { type: "number", min: 1, max: 10, required: true },
    email: { required: true, pattern: "@" },
  });
  assert.equal(check.ok, false);
  assert.ok(check.errors.email);
  assert.equal(validateForm({ amount: 2 }, { amount: { type: "number", min: 1 } }).ok, true);
});

test("storage namespaces values and bounds size safely", () => {
  const map = new Map();
  const storage = { getItem: key => map.get(key) ?? null, setItem: (key, value) => map.set(key, value), removeItem: key => map.delete(key), key: index => [...map.keys()][index] ?? null, get length() { return map.size; } };
  const store = createStorage({ appId: "demo", storage, maxBytes: 20 });
  assert.equal(store.set("note", { text: "ok" }), true);
  assert.deepEqual(store.get("note"), { text: "ok" });
  assert.equal(store.set("big", { text: "x".repeat(50) }), false);
  assert.deepEqual(store.keys(), ["note"]);
  store.remove("note");
  assert.equal(store.get("note", "fallback"), "fallback");
});

test("task pool preserves order and scheduler coalesces jobs", async () => {
  const order = [];
  const results = await runPool([
    async () => { order.push(1); return "a"; },
    async () => { order.push(2); return "b"; },
    async () => { order.push(3); return "c"; },
  ], 2);
  assert.deepEqual(results, ["a", "b", "c"]);
  assert.equal(order.length, 3);
  let runs = 0;
  const tasks = createBackgroundTasks({ intervalMs: 10_000, isVisible: () => true });
  tasks.register("tick", async () => { runs += 1; });
  await tasks.run("tick");
  await tasks.run("tick");
  assert.equal(runs, 2);
  tasks.dispose();
  await tasks.run("tick");
  assert.equal(runs, 2);
});

test("diagnostics summarize timing samples", () => {
  assert.deepEqual(summarizeTimings([5, 1, 3]), { min: 1, p50: 3, p95: 5, max: 5, count: 3 });
  const diagnostics = createDiagnostics({ appId: "demo" });
  diagnostics.count("requests");
  diagnostics.error(new Error("boom"), "fetch");
  const snapshot = diagnostics.snapshot();
  assert.equal(snapshot.counters.requests, 1);
  assert.equal(snapshot.errors[0].message, "boom");
});
