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
    "token-usage": 8,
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

test("quick-reference is a lite starter without entry, backend or frontend JS", () => {
  const data = manifest("quick-reference");
  assert.equal(data.id, "quick-reference");
  assert.ok(Number.isInteger(data.version) && data.version >= 1, `quick-reference: ${data.version}`);
  assert.equal(data.backend, undefined, "lite app needs no backend");
  assert.equal(data.entry, undefined, "lite app needs no entry page");
  assert.ok(data.lite && Array.isArray(data.lite.components), "lite components are declared");
  const types = new Set(data.lite.components.map((component) => component.type));
  for (const type of ["metric", "text", "list", "table", "bar", "line"]) {
    assert.ok(types.has(type), `quick-reference shows a ${type} component`);
  }
  // Only app.json ships: the desktop renders the components natively.
  assert.deepEqual(readdirSync(join(defaultsDir, "quick-reference")), ["app.json"]);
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
    db.exec(`
      CREATE TABLE sessions (id BLOB, model TEXT, title TEXT, current_metadata_json TEXT);
      CREATE TABLE runs (
        session_id BLOB, run_id BLOB, started_at_ms INTEGER, duration_ms INTEGER,
        input_tokens INTEGER, cache_read_tokens INTEGER, output_tokens INTEGER, cache_write_tokens INTEGER
      );
      CREATE TABLE entries (session_id BLOB, run_id BLOB, entry_type TEXT, timestamp_ms INTEGER);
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
  return import("node:sqlite").then(({ DatabaseSync }) => {
    const db = new DatabaseSync(dbPath);
    const run2 = Buffer.from("00000000000000000000000000000022", "hex");
    db.prepare(`INSERT INTO runs
      (session_id, run_id, started_at_ms, duration_ms, input_tokens, cache_read_tokens, output_tokens, cache_write_tokens)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?)`).run(session, run2, now - 1000, 300, 100, 10, 50, 0);
    db.prepare("INSERT INTO entries (session_id, run_id, entry_type, timestamp_ms) VALUES (?, ?, 'assistant', ?)")
      .run(session, run2, now - 900);
    db.close();
  });
}

function mutateFixtureDb(dbPath, change) {
  return import("node:sqlite").then(({ DatabaseSync }) => {
    const db = new DatabaseSync(dbPath);
    try {
      change(db);
    } finally {
      db.close();
    }
  });
}

async function startHost(home, appsRoot) {
  const token = "host-token-test";
  const child = spawn(process.execPath, [...runtimeArgs, mainTs, "--port", "0", "--home", appsRoot, "--token", token], {
    env: { ...process.env, FUTURE_HOME: home },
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
  let host = null;
  try {
    mkdirSync(appsRoot, { recursive: true });
    cpSync(join(defaultsDir, "token-usage"), join(appsRoot, "token-usage"), { recursive: true });
    const now = Date.now();
    const session = await writeFixtureDb(dbPath, now);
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
    assert.equal(summaryBody.tokens, 150, JSON.stringify(summaryBody));
    assert.equal(summaryBody.dailyCredits.length, 7, "widget sparkline keeps a week of daily credits");
    assert.ok(summaryBody.dailyCredits.every(value => typeof value === "number"), JSON.stringify(summaryBody.dailyCredits));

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
    assert.equal(firstBody.models[0].model, "test-model");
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
    rmSync(home, { recursive: true, force: true });
  }
});
