// Contract tests for the bundled starter apps.
// Run with: node --test host/src/apps/defaults_contract.test.mjs
//
// Static checks cover manifest versions, declared actions and the shared
// lifecycle/render-budget adoption. The runtime check spawns the real app host
// with the bundled token-usage app in its isolated worker and a small SQLite
// fixture, proving health, route cache and fresh SQLite reads still work.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { Script } from "node:vm";

const root = dirname(fileURLToPath(import.meta.url));
const defaultsDir = join(root, "defaults");
const mainTs = process.argv[2] && process.argv[2].endsWith(".ts")
  ? process.argv[2]
  : join(root, "runtime", "main.ts");
function defaultRuntimeArgs() {
  if (process.versions.bun) return [];
  const parsed = process.versions.node.split(".").map(Number);
  const args = [];
  if (parsed[0] < 23 || (parsed[0] === 23 && parsed[1] < 6)) args.push("--experimental-strip-types");
  if (parsed[0] < 23 || (parsed[0] === 23 && parsed[1] < 4)) args.push("--experimental-sqlite");
  return args;
}
const runtimeArgs = JSON.parse(
  process.env.FUTURE_DEFAULTS_TEST_RUNTIME_ARGS || JSON.stringify(defaultRuntimeArgs()),
);

function appFile(id, name) {
  return readFileSync(join(defaultsDir, id, name), "utf8");
}

function manifest(id) {
  return JSON.parse(appFile(id, "app.json"));
}

test("starter manifests carry bumped versions, safe actions and matching routes", () => {
  const minimumVersions = {
    "system-monitor": 8,
    "token-usage": 12,
    minesweeper: 4,
    "daily-toolkit": 3,
  };
  const isolated = { "token-usage": true };
  for (const [id, minimum] of Object.entries(minimumVersions)) {
    const data = manifest(id);
    assert.equal(data.id, id, id);
    assert.ok(Number.isInteger(data.version) && data.version >= minimum, `${id}: ${data.version}`);
    // Every starter with a page must register the lifecycle helper; otherwise
    // the desktop treats its state as unsaved and never suspends its iframe.
    assert.match(appFile(id, "app.js"), /createLifecycle\(/, `${id} registers lifecycle`);
    assert.equal(Boolean(data.isolate), Boolean(isolated[id]), `${id} isolate flag`);
    assert.ok(data.backend, `${id} has a backend`);
    assert.ok(existsSync(join(defaultsDir, id, data.backend)), `${id} backend file exists`);
    assert.ok(existsSync(join(defaultsDir, id, data.entry)), `${id} entry file exists`);
    assert.ok(Array.isArray(data.actions) && data.actions.length > 0, `${id} declares actions`);
    const server = appFile(id, data.backend);
    const seen = new Set();
    for (const action of data.actions) {
      assert.match(action.id, /^[a-z0-9][a-z0-9-]{0,47}$/, `${id}: ${action.id}`);
      assert.ok(!seen.has(action.id), `${id} duplicate action ${action.id}`);
      seen.add(action.id);
      assert.ok(["GET", "POST", "PUT", "PATCH", "DELETE"].includes(action.method), `${id}: ${action.method}`);
      assert.ok(action.path.startsWith("/api/"), `${id}: ${action.path}`);
      assert.ok(
        server.includes(`"${action.method} ${action.path.slice("/api".length)}"`)
          || server.includes(`"${action.method} ${action.path}"`),
        `${id}: route for ${action.method} ${action.path} exists in ${data.backend}`,
      );
    }
  }
  const usage = manifest("token-usage");
  assert.equal(usage.isolate, true, "token-usage runs its heavy SQLite backend in a worker");
  assert.ok(usage.actions.some((action) => action.id === "refresh" && action.method === "POST"));
  const monitor = manifest("system-monitor");
  assert.ok(monitor.actions.some((action) => action.id === "refresh" && action.method === "POST"));
  const widget = monitor.widget;
  assert.ok(widget && typeof widget === "object", "system-monitor declares a widget");
  assert.equal(widget.path, "/api/summary", "system-monitor widget reuses the read-only summary route");
  assert.ok(Number.isInteger(widget.ttlSeconds) && widget.ttlSeconds >= 5 && widget.ttlSeconds <= 3600);
  assert.ok(Array.isArray(widget.fields) && widget.fields.length > 0, "widget declares display fields");
  assert.ok(widget.fields.every((field) => typeof field.label === "string" && field.label && typeof field.key === "string" && field.key));
  assert.equal(widget.updatedAt, "at", "widget reads the summary timestamp");
  const monitorServer = appFile("system-monitor", monitor.backend);
  assert.ok(
    monitorServer.includes(`"GET ${widget.path.slice("/api".length)}"`),
    "system-monitor: widget route exists in server.ts",
  );
});

test("only the four full starter apps ship; quick-reference is not a starter", () => {
  assert.deepEqual(
    readdirSync(defaultsDir, { withFileTypes: true })
      .filter((entry) => entry.isDirectory())
      .map((entry) => entry.name)
      .sort(),
    ["daily-toolkit", "minesweeper", "system-monitor", "token-usage"],
  );
});

test("daily-toolkit and minesweeper adopt shared lifecycle and render-budget contracts", () => {
  for (const id of ["daily-toolkit", "minesweeper"]) {
    const js = appFile(id, "app.js");
    const html = appFile(id, "index.html");
    const css = appFile(id, "style.css");
    assert.ok(js.includes('from "../shared/app-lifecycle.js"'), `${id} imports app-lifecycle`);
    assert.ok(js.includes('from "../shared/render-budget.js"'), `${id} imports render-budget`);
    assert.ok(js.includes("createLifecycle("), `${id} creates lifecycle`);
    assert.ok(js.includes("saveState"), `${id} saves state`);
    assert.ok(js.includes("restoreState"), `${id} restores state`);
    assert.ok(js.includes("detectRenderBudget("), `${id} detects render budget`);
    assert.ok(!js.includes('window.addEventListener("futureapp:visibilitychange"'), `${id} drops manual visibility listener`);
    assert.ok(html.includes('name="viewport"'), `${id} keeps mobile viewport`);
    assert.ok(css.includes("@media (max-width:"), `${id} keeps narrow-screen layout`);
    assert.ok(css.includes("prefers-reduced-motion"), `${id} honours reduced motion`);
  }
  assert.ok(appFile("minesweeper", "app.js").includes("createRenderLoop("), "minesweeper caps its confetti loop");
  assert.ok(
    appFile("daily-toolkit", "style.css").includes('data-render-tier="coarse"'),
    "daily-toolkit enlarges touch targets from the render budget tier",
  );
});

function writeFixtureDb(dbPath, now) {
  return import("node:sqlite").then(({ DatabaseSync }) => {
    mkdirSync(dirname(dbPath), { recursive: true });
    const db = new DatabaseSync(dbPath);
    // Match the local agent: a worker's read snapshot must not block the writer.
    db.exec(`
      PRAGMA journal_mode=WAL;
      CREATE TABLE sessions (id BLOB, model TEXT, title TEXT, current_metadata_json TEXT);
      CREATE TABLE runs (
        session_id BLOB, run_id BLOB, started_at_ms INTEGER, duration_ms INTEGER,
        input_tokens INTEGER, cache_read_tokens INTEGER, output_tokens INTEGER, cache_write_tokens INTEGER
      );
      CREATE TABLE entries (session_id BLOB, run_id BLOB, entry_type TEXT, timestamp_ms INTEGER, content_json TEXT);
      CREATE TABLE stream_runs (id INTEGER PRIMARY KEY, session_id BLOB, run_id BLOB);
      CREATE TABLE stream_changes (stream_id INTEGER, event_type TEXT, first_cursor INTEGER, metadata_json TEXT);
    `);
    const session = Buffer.from("00000000000000000000000000000001", "hex");
    const run1 = Buffer.from("00000000000000000000000000000011", "hex");
    db.prepare("INSERT INTO sessions (id, model, title, current_metadata_json) VALUES (?, ?, ?, ?)")
      .run(session, "test-model", "Test session", null);
    db.prepare(`INSERT INTO runs
      (session_id, run_id, started_at_ms, duration_ms, input_tokens, cache_read_tokens, output_tokens, cache_write_tokens)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?)`).run(session, run1, now - 5000, 400, 100, 20, 50, 0);
    const entry = db.prepare("INSERT INTO entries (session_id, run_id, entry_type, timestamp_ms) VALUES (?, ?, 'assistant', ?)");
    entry.run(session, run1, now - 4500);
    entry.run(session, run1, now - 4400);
    db.close();
    return session;
  });
}

function addFixtureRun(dbPath, session, now) {
  return mutateFixtureDb(dbPath, db => {
    const run2 = Buffer.from("00000000000000000000000000000022", "hex");
    db.prepare(`INSERT INTO runs
      (session_id, run_id, started_at_ms, duration_ms, input_tokens, cache_read_tokens, output_tokens, cache_write_tokens)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?)`).run(session, run2, now - 1000, 300, 100, 10, 50, 0);
    db.prepare("INSERT INTO entries (session_id, run_id, entry_type, timestamp_ms) VALUES (?, ?, 'assistant', ?)")
      .run(session, run2, now - 900);
  });
}

function mutateFixtureDb(dbPath, change) {
  return import("node:sqlite").then(({ DatabaseSync }) => {
    const db = new DatabaseSync(dbPath);
    try {
      // Publish related rows together, never a half-updated ledger.
      db.exec("BEGIN");
      change(db);
      db.exec("COMMIT");
    } finally {
      db.close();
    }
  });
}

async function startHost(home, appsRoot) {
  const token = "host-token-test";
  const child = spawn(process.execPath, [...runtimeArgs, mainTs, "--port", "0", "--home", appsRoot, "--token", token], {
    env: { ...process.env, FUTURE_HOME: home, FUTURE_AGENT_DB: "" },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stderr = "";
  child.stderr.on("data", (chunk) => {
    stderr += chunk.toString();
  });
  const ready = await new Promise((resolve, reject) => {
    let buffer = "";
    const timer = setTimeout(() => reject(new Error(`app host did not start: ${stderr}`)), 15_000);
    child.stdout.on("data", (chunk) => {
      buffer += chunk.toString();
      if (!buffer.includes("\n")) return;
      clearTimeout(timer);
      try {
        resolve(JSON.parse(buffer.split("\n")[0]));
      } catch (error) {
        reject(new Error(`bad ready line ${JSON.stringify(buffer.split("\n")[0])}: ${stderr}`));
      }
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`app host exited (${code}) before ready: ${stderr}`));
    });
  });
  return {
    token,
    child,
    url: `http://127.0.0.1:${ready.port}`,
    stderr: () => stderr,
  };
}

async function stopHost(host) {
  if (host.child.exitCode === null) {
    await new Promise((resolve) => {
      const timer = setTimeout(resolve, 3_000);
      host.child.once("exit", () => {
        clearTimeout(timer);
        resolve();
      });
      host.child.kill();
    });
  }
}

async function control(host, path, body) {
  const response = await fetch(`${host.url}${path}`, {
    method: body === undefined ? "GET" : "POST",
    headers: { "x-app-host-token": host.token, "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  assert.ok(response.ok, `${path} returned ${response.status}`);
  return response.json();
}

async function api(host, token, path, init = {}) {
  return fetch(`${host.url}/a/token-usage/api${path}`, {
    ...init,
    headers: { authorization: `Bearer ${token}`, ...(init.headers || {}) },
  });
}

test("both remote loading paths deliver self-contained starter scripts", async () => {
  const home = mkdtempSync(join(tmpdir(), "future-starters-remote-"));
  const appsRoot = join(home, "apps");
  const ids = ["system-monitor", "token-usage", "minesweeper", "daily-toolkit"];
  let host;
  try {
    for (const id of ids) cpSync(join(defaultsDir, id), join(appsRoot, id), { recursive: true });
    host = await startHost(home, appsRoot);
    for (const id of ids) {
      const base = `${host.url}/a/${id}`;
      const { resources } = await (await fetch(`${base}/__future_remote_manifest?token=test`)).json();
      const script = resources.find((asset) => asset.path === "dist/app.js");
      assert.ok(script, `${id}: bundle is in the incremental manifest`);
      const response = await fetch(host.url + script.url);
      assert.equal(response.status, 200);
      const js = await response.text();
      assert.equal(js, appFile(id, "dist/app.js"));
      // Inlined classic scripts cannot resolve module imports or shared URLs.
      new Script(js, { filename: `${id}/dist/app.js` });
      assert.doesNotMatch(js, /\bimport\s*\(|_shared\//);
      const { html } = await (await fetch(`${base}/__future_remote?token=test`)).json();
      assert.ok(html.includes(`<script>${js}</script>`), `${id}: full bundle inlines the same script`);
    }
  } finally {
    if (host) await stopHost(host);
    rmSync(home, { recursive: true, force: true });
  }
});

test("isolated token-usage keeps SQLite reads, route cache and health working", async () => {
  if (typeof import.meta.resolve !== "function") return;
  try {
    await import("node:sqlite");
  } catch {
    return; // A runtime without node:sqlite skips the fixture-backed check.
  }
  const home = mkdtempSync(join(tmpdir(), "future-defaults-"));
  const appsRoot = join(home, "apps");
  const dbPath = join(home, "agent", "agent.db");
  let host = null, snapshot;
  try {
    mkdirSync(appsRoot, { recursive: true });
    cpSync(join(defaultsDir, "token-usage"), join(appsRoot, "token-usage"), { recursive: true });
    const now = Date.now();
    const session = await writeFixtureDb(dbPath, now);
    await mutateFixtureDb(dbPath, db => db.exec("ALTER TABLE entries DROP COLUMN content_json"));
    // Keep the agent ledger open while the worker preloads the next range.
    // Otherwise two first openers race WAL recovery (SQLITE_BUSY_RECOVERY).
    // A pinned reader also proves that refresh sees new writes independently.
    const { DatabaseSync } = await import("node:sqlite");
    snapshot = new DatabaseSync(dbPath, { readOnly: true });
    snapshot.exec("BEGIN");
    const original = snapshot.prepare("SELECT count(*) AS n FROM runs");
    assert.equal(original.get().n, 1);
    host = await startHost(home, appsRoot);
    const token = (await control(host, "/__apps/session", { app: "token-usage" })).token;

    const healthResponse = await api(host, token, "/__health");
    assert.equal(healthResponse.status, 200, host.stderr());
    const health = await healthResponse.json();
    assert.equal(health.app, "token-usage");
    assert.equal(health.health?.ok, true, JSON.stringify(health));
    assert.ok(health.health.db.endsWith(join("agent", "agent.db")), JSON.stringify(health.health));
    assert.ok(health.routes.includes("GET /overview"), JSON.stringify(health.routes));
    assert.ok(health.routes.includes("GET /summary"), JSON.stringify(health.routes));
    assert.ok(health.routes.includes("POST /refresh"), JSON.stringify(health.routes));

    const summary = await api(host, token, "/summary");
    assert.equal(summary.status, 200, host.stderr());
    const summaryBody = await summary.json();
    const todayTokens = new Date(now - 5000).toDateString() === new Date().toDateString() ? 150 : 0;
    assert.equal(summaryBody.tokens, todayTokens, JSON.stringify(summaryBody));
    assert.equal(summaryBody.dailyTokens.length, 7, "widget uses a week of daily tokens");
    assert.equal(summaryBody.dailyTokens.at(-1), todayTokens);
    assert.deepEqual(summaryBody.dailyCredits, Array(7).fill(null), "missing credits are not zero");

    const first = await api(host, token, "/overview?range=30d&tz=0");
    assert.equal(first.status, 200, host.stderr());
    assert.equal(first.headers.get("x-app-cache"), "miss");
    const firstBody = await first.json();
    assert.equal(firstBody.available, true, JSON.stringify(firstBody));
    assert.equal(firstBody.totals.prompt, 100);
    assert.equal(firstBody.totals.cacheRead, 20);
    assert.equal(firstBody.totals.completion, 50);
    assert.equal(firstBody.totals.tokens, 150);
    assert.equal(firstBody.totals.requests, 2);
    assert.equal(firstBody.models[0].model, "模型未记录", "not the session's current model");
    assert.equal(firstBody.totals.requestsEstimated, true);
    assert.equal(firstBody.totals.credits, null);
    assert.equal(firstBody.totals.estimatedCostCny, null);
    assert.equal(firstBody.sessions[0].title, "Test session");

    const second = await api(host, token, "/overview?range=30d&tz=0");
    assert.equal(second.status, 200);
    assert.equal(second.headers.get("x-app-cache"), "hit");
    assert.equal((await second.json()).totals.tokens, 150);

    await addFixtureRun(dbPath, session, now);
    const refresh = await api(host, token, "/refresh", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ range: "30d" }),
    });
    assert.equal(refresh.status, 200, host.stderr());
    const refreshed = await refresh.json();
    assert.equal(refreshed.refreshed, true);
    assert.equal(refreshed.range, "30d");
    assert.equal(refreshed.available, true, JSON.stringify(refreshed));
    assert.equal(refreshed.totals.tokens, 300, "refresh bypasses the route cache and re-reads SQLite");
    assert.equal(refreshed.totals.requests, 3);
    assert.equal(original.get().n, 1, "the original reader still sees the initial snapshot");

    // A long-running run settles after newer runs moved the scan watermark
    // past its start. Its history is older than the cursor, but it is new and
    // must still be included rather than waiting for the 10-minute rebuild.
    const lateRun = Buffer.from("00000000000000000000000000000033", "hex");
    await mutateFixtureDb(dbPath, (db) => {
      db.prepare(`INSERT INTO runs
        (session_id, run_id, started_at_ms, duration_ms, input_tokens, cache_read_tokens, output_tokens, cache_write_tokens)
        VALUES (?, ?, ?, 300, 40, 5, 10, 0)`).run(session, lateRun, now - 3000);
      db.prepare("INSERT INTO entries (session_id, run_id, entry_type, timestamp_ms) VALUES (?, ?, 'assistant', ?)")
        .run(session, lateRun, now - 2900);
    });
    const late = await api(host, token, "/refresh", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ range: "30d" }),
    });
    assert.equal(late.status, 200, host.stderr());
    const lateBody = await late.json();
    assert.equal(lateBody.totals.tokens, 350, "a run that settles behind the cursor is included");
    assert.equal(lateBody.totals.requests, 4);

    // Editing an already-covered run keeps count and max timestamp identical.
    // A count/max-only watermark would reuse the stale totals here.
    const firstRun = Buffer.from("00000000000000000000000000000011", "hex");
    await mutateFixtureDb(dbPath, (db) => {
      db.prepare("UPDATE runs SET input_tokens = 120 WHERE run_id = ?").run(firstRun);
    });
    const edited = await api(host, token, "/refresh", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ range: "30d" }),
    });
    assert.equal(edited.status, 200, host.stderr());
    const editedBody = await edited.json();
    assert.equal(editedBody.totals.tokens, 370, "an edited old run invalidates the incremental bundle");
    assert.equal(editedBody.totals.prompt, 260);

    // Deleting an old run while adding a newer one keeps the row count equal
    // and still advances the cursor; the deleted run must not remain merged.
    const replacement = Buffer.from("00000000000000000000000000000044", "hex");
    await mutateFixtureDb(dbPath, (db) => {
      db.prepare("DELETE FROM runs WHERE run_id = ?").run(firstRun);
      db.prepare(`INSERT INTO runs
        (session_id, run_id, started_at_ms, duration_ms, input_tokens, cache_read_tokens, output_tokens, cache_write_tokens)
        VALUES (?, ?, ?, 300, 100, 0, 50, 0)`).run(session, replacement, now - 500);
      db.prepare("INSERT INTO entries (session_id, run_id, entry_type, timestamp_ms) VALUES (?, ?, 'assistant', ?)")
        .run(session, replacement, now - 400);
    });
    const replaced = await api(host, token, "/refresh", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ range: "30d" }),
    });
    assert.equal(replaced.status, 200, host.stderr());
    const replacedBody = await replaced.json();
    assert.equal(replacedBody.totals.tokens, 350, "a deletion paired with an append cannot hide stale rows");
    assert.equal(replacedBody.totals.requests, 3);

    const isolation = (await control(host, "/__apps/health")).isolation;
    assert.equal(isolation.enabled, true, JSON.stringify(isolation));
    assert.ok(isolation.workers.includes("token-usage"), JSON.stringify(isolation));
    assert.ok(isolation.spawns >= 1, JSON.stringify(isolation));
    assert.equal(isolation.fallbacks, 0, JSON.stringify(isolation));
  } finally {
    if (host) await stopHost(host);
    snapshot?.close();
    rmSync(home, { recursive: true, force: true });
  }
});


test("token-usage bundle retries with bounded backoff and reloads on a parent token", async () => {
  const timers = new Map();
  const requests = [];
  const parent = {};
  const messages = [];
  const document = {
    addEventListener() {},
    getElementById: () => ({ dataset: {}, addEventListener() {} }),
  };
  let success = false;
  new Script(appFile("token-usage", "dist/app.js")).runInNewContext({
    window: { parent, document, addEventListener(type, fn) { if (type === "message") messages.push(fn); } },
    document, AbortController, URLSearchParams,
    setInterval: () => 1, clearInterval() {},
    setTimeout(fn, delay) { timers.set(fn, delay); return fn; },
    clearTimeout(fn) { timers.delete(fn); },
    fetch(url) {
      requests.push(url);
      return { ok: success, status: 401, json: () => ({ available: false }) };
    },
  });
  const settle = () => new Promise(resolve => setImmediate(resolve));
  const retry = async delay => {
    await settle();
    assert.deepEqual([...timers.values()], [delay]);
    const [fn] = timers.keys();
    timers.delete(fn);
    fn();
  };
  for (const delay of [1000, 2000, 4000, ...Array(7).fill(8000)]) await retry(delay);
  await settle();
  assert.equal(timers.size, 0);
  assert.equal(requests.length, 11);
  const send = (source, token) => messages.forEach(fn => fn({ source, data: { type: "future-app:token", token } }));
  send({}, "other");
  send(parent, "");
  assert.equal(requests.length, 11);
  send(parent, "renewed");
  await settle();
  assert.equal(requests.length, 12);
  assert.deepEqual([...timers.values()], [1000]);
  success = true;
  send(parent, "replacement");
  assert.equal(requests.length, 13);
  assert.match(requests.at(-1), /refresh=1/);
  await settle();
  assert.equal(timers.size, 0, "renewal cancels the pending retry");
});

test("token-usage rejects inconsistent ledgers without losing durable counters", async t => {
  try { await import("node:sqlite"); } catch { return t.skip("requires node:sqlite"); }
  const home = mkdtempSync(join(tmpdir(), "future-token-reconciliation-"));
  const appsRoot = join(home, "apps");
  const dbPath = join(home, "agent", "agent.db");
  let host, snapshot;
  try {
    cpSync(join(defaultsDir, "token-usage"), join(appsRoot, "token-usage"), { recursive: true });
    await writeFixtureDb(dbPath, Date.now());
    await mutateFixtureDb(dbPath, db => db.exec(`
      ALTER TABLE runs ADD COLUMN reasoning_tokens INTEGER;
      ALTER TABLE runs ADD COLUMN request_usage_json TEXT;
      UPDATE runs SET reasoning_tokens=12;
      INSERT INTO entries SELECT session_id, run_id, 'run_terminal', started_at_ms, '{}' FROM runs;
    `));
    // The worker preloads a snapshot on a timer. Hold an equivalent read open
    // so every ledger edit overlaps a reader, independent of timer scheduling.
    const { DatabaseSync } = await import("node:sqlite");
    snapshot = new DatabaseSync(dbPath, { readOnly: true });
    snapshot.exec("BEGIN");
    const terminal = snapshot.prepare("SELECT content_json FROM entries WHERE entry_type='run_terminal'");
    assert.equal(terminal.get().content_json, "{}");
    host = await startHost(home, appsRoot);
    const token = (await control(host, "/__apps/session", { app: "token-usage" })).token;
    const read = async (items, overflow = null) => {
      await mutateFixtureDb(dbPath, db => {
        db.prepare("UPDATE entries SET content_json=? WHERE entry_type='run_terminal'")
          .run(JSON.stringify({ request_usage: items }));
        db.prepare("UPDATE runs SET request_usage_json=?").run(overflow && JSON.stringify(overflow));
      });
      const response = await api(host, token, "/overview?range=7d&tz=0&refresh=1");
      const body = await response.json();
      assert.equal(body.available, true, JSON.stringify(body));
      assert.equal(body.totals.tokens, 150);
      return body;
    };
    const a = { requestId: "a", model: "one", inputTokens: 10, outputTokens: 5, cacheReadTokens: 5,
      cacheWriteTokens: 0, estimatedCostCny: 0, creditCost: 0 };
    const b = { ...a, requestId: "b", model: "two", inputTokens: 90, outputTokens: 45, cacheReadTokens: 15 };
    for (const items of [
      [a], [a, { ...b, outputTokens: 44 }], [a, { ...b, cacheReadTokens: 14 }],
      [{ ...a, creditCost: 7 }, a, b], [a, b, { ...b, model: "conflict" }],
      [{ ...a, cacheReadTokens: 11 }, { ...b, cacheReadTokens: 9 }],
      [{ ...a, reasoningTokens: 6 }, b], [{ ...a, reasoningTokens: -1 }, b],
    ]) {
      const { totals, models } = await read(items);
      assert.equal(totals.requestsEstimated, true, JSON.stringify(items));
      assert.equal(totals.credits, null);
      assert.equal(totals.estimatedCostCny, null);
      assert.equal(totals.reasoningTokens, 12);
      assert.equal(totals.cacheHitRate, 0.2);
      assert.deepEqual(models.map(m => m.model), ["模型未记录"]);
    }
    await mutateFixtureDb(dbPath, db => {
      db.exec("INSERT INTO stream_runs SELECT 1, session_id, run_id FROM runs");
      db.prepare("INSERT INTO stream_changes VALUES(1,'usage',1,?)").run(JSON.stringify({ data: { usage: {
        prompt_tokens: 100, completion_tokens: 50, cache_read_tokens: 20, cache_write_tokens: 0,
        credit_cost: 0, model: "journal",
      } } }));
    });
    const recovered = await read([a], [b]);
    assert.equal(recovered.totals.credits, 0);
    assert.equal(recovered.totals.estimatedCostCny, null);
    assert.equal(recovered.totals.reasoningTokens, 12);
    assert.equal(recovered.models[0].model, "journal");
    const valid = await read([a], [a, b, Object.fromEntries(Object.entries(a).reverse())]);
    assert.equal(valid.totals.requestsEstimated, false);
    assert.equal(valid.totals.requests, 2);
    assert.equal(valid.totals.credits, 0);
    assert.equal(valid.totals.estimatedCostCny, 0);
    assert.equal(valid.totals.reasoningTokens, 12);
    assert.equal(valid.sessions[0].reasoningTokens, 12);
    assert.equal(valid.daily.find(day => day.tokens).reasoningTokens, 12);
    assert.ok(valid.models.every(model => model.reasoningTokens === null));
    const agy = await read([{ ...a, model: "agy-cli/gemini", estimatePartial: true, estimatedCostCny: 0.75 }, b]);
    assert.equal(agy.totals.estimatedCostCny, 0.75);
    assert.equal(agy.totals.missingEstimate, true);
    assert.equal(agy.sessions[0].missingEstimate, true);
    assert.equal(agy.models.find(m => m.model === "agy-cli/gemini").missingEstimate, true);
    const oc = { ...a, model: "opencode-cli/opencode-go/demo", providerCostUsd: 0, estimatedCostCny: 1.25 };
    const missing = { ...b, model: oc.model };
    const partial = await read([oc, oc, missing]);
    for (const row of [partial.totals, partial.sessions[0], partial.models[0], partial.daily.find(day => day.tokens)]) {
      assert.equal(row.openCodeReports, 1);
      assert.equal(row.openCodeRequests, 2);
      assert.equal(row.openCodeCostUsd, 0);
      assert.equal(row.estimatedCostCny, 1.25);
      assert.equal(row.credits, 0);
    }
    const mixed = await read([{ ...oc, providerCostUsd: 0.00732 }, { ...b, providerCostUsd: 10 }]);
    assert.equal(mixed.totals.openCodeCostUsd, 0.00732);
    assert.equal(mixed.totals.openCodeRequests, 1);
    assert.equal(mixed.totals.estimatedCostCny, 1.25);
    assert.equal(mixed.models.find(row => row.model === b.model).openCodeCostUsd, null);
    const absent = await read([{ ...oc, providerCostUsd: -1 }, missing]);
    assert.equal(absent.totals.openCodeCostUsd, null);
    assert.equal(absent.totals.openCodeReports, 0);
    await mutateFixtureDb(dbPath, db => db.exec(`
      DELETE FROM entries WHERE entry_type='run_terminal';
      UPDATE runs SET cache_read_tokens=110, reasoning_tokens=0;
    `));
    const invalid = await read(null, [{ ...a, cacheReadTokens: 95 }, b]);
    assert.equal(invalid.totals.reasoningTokens, 0);
    assert.equal(invalid.totals.credits, null);
    for (const row of [invalid.totals, ...invalid.models, ...invalid.daily, ...invalid.sessions]) {
      assert.equal(row.uncached + row.cacheRead + row.cacheWrite, row.prompt);
    }
    assert.ok(invalid.totals.cacheHitRate <= 1);
    await mutateFixtureDb(dbPath, db => db.exec(`
      UPDATE runs SET cache_read_tokens=95, cache_write_tokens=10, reasoning_tokens=51;
    `));
    const impossible = await read(null);
    assert.equal(impossible.totals.reasoningTokens, null);
    assert.equal(impossible.totals.uncached + impossible.totals.cacheRead + impossible.totals.cacheWrite, 100);
    assert.equal(terminal.get().content_json, "{}", "the original snapshot survives edits and deletion");
  } finally {
    snapshot?.close();
    if (host) await stopHost(host);
    rmSync(home, { recursive: true, force: true });
  }
});

test("token-usage reconciles legacy journals and prioritizes the terminal request ledger", async t => {
  try { await import("node:sqlite"); } catch { return t.skip("requires node:sqlite"); }
  const home = mkdtempSync(join(tmpdir(), "future-token-ledger-"));
  const appsRoot = join(home, "apps");
  const dbPath = join(home, "agent", "agent.db");
  const now = Date.now();
  let host;
  try {
    cpSync(join(defaultsDir, "token-usage"), join(appsRoot, "token-usage"), { recursive: true });
    const session = await writeFixtureDb(dbPath, now);
    const rid = "run-111";
    const data = (n, credit, extra = {}) => ({ usage: {
      prompt_tokens: n, completion_tokens: n / 2, cache_read_tokens: n / 5, cache_write_tokens: n / 10,
      credit_cost: credit, ...extra,
    } });
    await mutateFixtureDb(dbPath, db => {
      db.exec("CREATE TABLE run_pricing(session_id BLOB, run_id TEXT, sequence INTEGER, payload TEXT)");
      db.prepare("UPDATE runs SET run_id=?,cache_write_tokens=10").run(rid);
      db.prepare("UPDATE entries SET run_id=?").run(rid);
      db.prepare("INSERT INTO stream_runs VALUES(1,?,?)").run(session, rid);
      const stream = db.prepare("INSERT INTO stream_changes VALUES(1,?,?,?)");
      const frame = (i, kind, data) => stream.run(kind, i, JSON.stringify({ data, timestamp: new Date(now + i).toISOString() }));
      frame(1, "usage", data(40, "0.125", { model: "old/a", request_id: "a" }));
      frame(2, "usage", { request_id: "a", usage: { prompt_tokens: 39, completion_tokens: 19 } });
      frame(3, "model_changed", { model: "old/b" });
      frame(4, "usage", data(60, 0.25));
    });
    host = await startHost(home, appsRoot);
    const token = (await control(host, "/__apps/session", { app: "token-usage" })).token;
    const read = async (query = "") => {
      const response = await api(host, token, `/overview?range=7d&tz=0${query}`);
      assert.equal(response.status, 200, host.stderr());
      const body = await response.json();
      assert.equal(body.available, true, JSON.stringify(body));
      return body;
    };
    const legacy = await read();
    assert.equal(legacy.totals.credits, 0.375, "same millisecond range does not merge separate requests");
    assert.equal(legacy.totals.requests, 2);
    assert.equal(legacy.totals.requestsEstimated, false);
    assert.equal(legacy.totals.estimatedCostCny, null);
    assert.deepEqual(legacy.models.map(m => m.model), ["old/b", "old/a"]);
    assert.equal(legacy.totals.cacheWrite, 10);
    assert.equal(legacy.totals.uncached, 70);
    assert.equal(legacy.totals.tokens, 150);

    // A compacted journal may still have live copies. Session totals must not
    // be re-priced as credits; an explicit provider zero is not an absence.
    await mutateFixtureDb(dbPath, db => {
      db.prepare("INSERT INTO run_pricing VALUES(?,?,1,?)").run(session, rid,
        JSON.stringify({ event_type: "usage", data: JSON.stringify(data(100, 0)) }));
      db.prepare("UPDATE sessions SET current_metadata_json=?").run(JSON.stringify({
        tokens_in: 100, tokens_out: 50, tokens_cache_r: 20, tokens_cache_w: 10,
        cost_split: { input: 7, output: 2, cache_read: 1, cache_write: 3 },
      }));
    });
    const compacted = await read("&refresh=1");
    assert.equal(compacted.totals.requests, 1);
    assert.equal(compacted.totals.credits, 0);
    assert.equal(compacted.totals.estimatedCostCny, 13);
    assert.equal(compacted.models[0].model, "模型未记录");
    assert.equal((await read()).totals.credits, 0, "refresh invalidates regular route keys");

    const item = (requestId, model, extra) => ({ requestId, model, source: "test", inputTokens: 50,
      outputTokens: 25, cacheReadTokens: 10, cacheWriteTokens: 5, ...extra });
    const a = item("1", "codex-cli/a", { estimatedCostCny: 0.005, reasoningTokens: 8 });
    const b = item("2", "future/b", { creditCost: 1.5, estimatedCostCny: 0 });
    await mutateFixtureDb(dbPath, db => {
      db.prepare("INSERT INTO entries VALUES(?,?,'run_terminal',?,?)").run(session, rid, now,
        JSON.stringify({ request_usage: [a, b, a] }));
    });
    const actual = await read("&refresh=1");
    assert.equal(actual.totals.runs, 1);
    assert.equal(actual.totals.sessions, 1);
    assert.equal(actual.totals.requests, 2);
    assert.equal(actual.totals.tokens, 150);
    assert.equal(actual.totals.reasoningTokens, 8);
    assert.equal(actual.totals.missingReasoning, true);
    assert.equal(actual.totals.cacheHitRate, 0.2);
    assert.equal(actual.totals.uncached, 70);
    assert.equal(actual.totals.estimatedCostCny, 0.005);
    assert.equal(actual.totals.credits, 1.5);
    assert.equal(actual.totals.missingCredits, true);
    assert.equal(actual.totals.missingEstimate, false);
    assert.equal(actual.models.find(m => m.model === a.model).credits, null);
    assert.equal(actual.models.find(m => m.model === b.model).estimatedCostCny, 0);
    assert.equal(actual.sessions[0].model, "codex-cli/a / future/b");
    assert.equal(actual.daily.find(day => day.tokens).cacheWrite, 10);
    assert.equal(actual.sessions[0].runs, 1);

    // Same token totals and timestamps: a ledger-only edit plus append must
    // not leave an old price cached in the prefix or merge the two models.
    await mutateFixtureDb(dbPath, db => {
      db.prepare("UPDATE entries SET content_json=? WHERE entry_type='run_terminal'")
        .run(JSON.stringify({ request_usage: [a, { ...b, creditCost: 0 }] }));
    });
    await addFixtureRun(dbPath, session, now);
    const refreshed = await (await api(host, token, "/refresh", { method: "POST", body: JSON.stringify({ range: "7d" }) })).json();
    assert.equal(refreshed.totals.tokens, 300);
    assert.equal(refreshed.totals.credits, 0);
    assert.equal((await read()).totals.credits, 0);

    // No force refresh on restart. A persistent cache from before a ledger
    // edit must not be reused even if every runs column is identical.
    await stopHost(host);
    await mutateFixtureDb(dbPath, db => {
      db.prepare("UPDATE entries SET content_json=? WHERE entry_type='run_terminal'")
        .run(JSON.stringify({ request_usage: [a, { ...b, creditCost: 2.25 }] }));
    });
    host = await startHost(home, appsRoot);
    const nextToken = (await control(host, "/__apps/session", { app: "token-usage" })).token;
    const result = await (await api(host, nextToken, "/overview?range=7d&tz=0")).json();
    assert.equal(result.totals.credits, 2.25);
  } finally {
    if (host) await stopHost(host);
    rmSync(home, { recursive: true, force: true });
  }
});
