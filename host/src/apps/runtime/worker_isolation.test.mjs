// Contract tests for worker-thread isolation (`app.json` `"isolate": true`).
// Spawns the app host on an ephemeral loopback port with an isolated home.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const mainTs = process.argv[2] ?? join(dirname(fileURLToPath(import.meta.url)), "main.ts");
const runtimeArgs = JSON.parse(process.env.FUTURE_WORKER_TEST_RUNTIME_ARGS || "[]");
let mtimeTick = 0;

function writeFile(path, contents) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, contents);
}

function rewriteWithNewMtime(path, contents) {
  writeFileSync(path, contents);
  mtimeTick += 1;
  const when = new Date(Date.now() + 10_000 + mtimeTick * 1_000);
  utimesSync(path, when, when);
}

function writeApp(home, id, backend, { isolate = false } = {}) {
  const dir = join(home, id);
  const manifest = { id, title: id, backend: "server.ts" };
  if (isolate) manifest.isolate = true;
  writeFile(join(dir, "app.json"), JSON.stringify(manifest));
  writeFile(join(dir, "server.ts"), backend);
}

async function startHost(env = {}) {
  const home = mkdtempSync(join(tmpdir(), "future-worker-isolation-"));
  const token = "host-token-test";
  const child = spawn(process.execPath, [...runtimeArgs, mainTs, "--port", "0", "--home", home, "--token", token], {
    env: { ...process.env, ...env },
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
    home,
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
  rmSync(host.home, { recursive: true, force: true });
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

async function health(host) {
  return control(host, "/__apps/health");
}

async function session(host, id) {
  const value = await control(host, "/__apps/session", { app: id });
  return value.token;
}

async function api(host, id, token, path, init = {}) {
  const response = await fetch(`${host.url}/a/${id}/api${path}`, {
    ...init,
    headers: { authorization: `Bearer ${token}`, ...(init.headers || {}) },
  });
  return response;
}

async function waitFor(label, check, timeoutMs = 6_000) {
  const started = Date.now();
  let last;
  while (Date.now() - started < timeoutMs) {
    last = await check();
    if (last) return last;
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
  throw new Error(`${label} timed out (last=${JSON.stringify(last)})`);
}

const BASIC_BACKEND = `
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { isMainThread, threadId } from "node:worker_threads";

let counter = 0;

export function health() {
  return { ready: true, isMainThread };
}

export const routes = {
  "GET /who": () => ({ isMainThread, threadId }),
  "POST /echo": async (req) => {
    const body = req.json();
    const db = await req.openDb("app");
    db.run("CREATE TABLE IF NOT EXISTS hits (n INTEGER)");
    db.run("INSERT INTO hits (n) VALUES (1)");
    const rows = db.get("SELECT COUNT(*) AS n FROM hits").n;
    const seed = readFileSync(join(req.dataDir, "seed.txt"), "utf8");
    return new Response(
      JSON.stringify({
        method: req.method,
        path: req.path,
        q: req.query.get("q"),
        probe: req.headers["x-probe"] ?? null,
        body,
        rows,
        seed,
        appId: req.appId,
        isMainThread,
      }),
      { status: 201, headers: { "content-type": "application/json", "x-echo": "worker" } },
    );
  },
  "GET /text": () => "plain text",
  "GET /bytes": () => Buffer.from([1, 2, 3]),
  "GET /none": () => undefined,
  "GET /cached": {
    cacheMs: 600000,
    cacheKey: (req) => "k:" + req.query.get("k"),
    handler: () => ({ n: ++counter, isMainThread }),
  },
};
`;

async function testIsolatedRouteRunsInWorkerAndForwardsRequestResponse() {
  const host = await startHost();
  try {
    writeApp(host.home, "iso-basic", BASIC_BACKEND, { isolate: true });
    writeFile(join(host.home, "iso-basic", "data", "seed.txt"), "seed-data");
    const token = await session(host, "iso-basic");

    const who = await api(host, "iso-basic", token, "/who");
    assert.equal(who.status, 200);
    const whoBody = await who.json();
    assert.equal(whoBody.isMainThread, false, JSON.stringify(whoBody));
    assert.equal(typeof whoBody.threadId, "number");

    const healthResponse = await api(host, "iso-basic", token, "/__health");
    assert.equal(healthResponse.status, 200);
    const healthBody = await healthResponse.json();
    assert.equal(healthBody.ok, true);
    assert.equal(healthBody.app, "iso-basic");
    assert.ok(healthBody.routes.includes("GET /who"), JSON.stringify(healthBody));
    assert.deepEqual(healthBody.health, { ready: true, isMainThread: false });

    const echo = await api(host, "iso-basic", token, "/echo?q=hello", {
      method: "POST",
      headers: { "content-type": "application/json", "x-probe": "yes" },
      body: JSON.stringify({ a: 1 }),
    });
    assert.equal(echo.status, 201);
    assert.equal(echo.headers.get("x-echo"), "worker");
    assert.match(echo.headers.get("content-type") || "", /application\/json/);
    const echoBody = await echo.json();
    assert.equal(echoBody.method, "POST");
    assert.equal(echoBody.path, "/echo");
    assert.equal(echoBody.q, "hello");
    assert.equal(echoBody.probe, "yes");
    assert.deepEqual(echoBody.body, { a: 1 });
    assert.equal(echoBody.rows, 1);
    assert.equal(echoBody.seed, "seed-data");
    assert.equal(echoBody.appId, "iso-basic");
    assert.equal(echoBody.isMainThread, false);

    const echo2 = await api(host, "iso-basic", token, "/echo", { method: "POST", body: "{}" });
    assert.equal((await echo2.json()).rows, 2);

    const textResponse = await api(host, "iso-basic", token, "/text");
    assert.equal(textResponse.status, 200);
    assert.match(textResponse.headers.get("content-type") || "", /text\/plain/);
    assert.equal(await textResponse.text(), "plain text");

    const bytesResponse = await api(host, "iso-basic", token, "/bytes");
    assert.equal(bytesResponse.status, 200);
    assert.match(bytesResponse.headers.get("content-type") || "", /application\/octet-stream/);
    assert.deepEqual(Array.from(new Uint8Array(await bytesResponse.arrayBuffer())), [1, 2, 3]);

    const none = await api(host, "iso-basic", token, "/none");
    assert.equal(none.status, 204);
    assert.equal(await none.text(), "");

    const miss = await api(host, "iso-basic", token, "/cached?k=a");
    assert.equal(miss.status, 200);
    assert.equal(miss.headers.get("x-app-cache"), "miss");
    const missBody = await miss.json();
    assert.equal(missBody.n, 1);
    assert.equal(missBody.isMainThread, false);
    const hit = await api(host, "iso-basic", token, "/cached?k=a");
    assert.equal(hit.headers.get("x-app-cache"), "hit");
    assert.equal((await hit.json()).n, 1);
    const otherKey = await api(host, "iso-basic", token, "/cached?k=b");
    assert.equal(otherKey.headers.get("x-app-cache"), "miss");
    assert.equal((await otherKey.json()).n, 2);
    const refreshed = await api(host, "iso-basic", token, "/cached?k=a", {
      headers: { "x-app-refresh": "1" },
    });
    assert.equal(refreshed.headers.get("x-app-cache"), "refresh");
    assert.equal((await refreshed.json()).n, 3);

    const missing = await api(host, "iso-basic", token, "/missing");
    assert.equal(missing.status, 404);
    assert.match((await missing.json()).error, /no route for GET \/missing/);

    const isolation = (await health(host)).isolation;
    assert.equal(isolation.enabled, true);
    assert.ok(isolation.workers.includes("iso-basic"), JSON.stringify(isolation));
    assert.ok(isolation.spawns >= 1, JSON.stringify(isolation));
    assert.ok(isolation.requests >= 1, JSON.stringify(isolation));
  } finally {
    await stopHost(host);
  }
}

const SLOW_BACKEND = `
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { isMainThread } from "node:worker_threads";
export const routes = {
  "GET /slow": (req) => {
    writeFileSync(join(req.dataDir, "started"), "1");
    const end = Date.now() + 900;
    while (Date.now() < end) {}
    return { ok: true, isMainThread };
  },
};
`;

const FAST_BACKEND = `
import { isMainThread } from "node:worker_threads";
export const routes = {
  "GET /fast": () => ({ ok: true, isMainThread }),
};
`;

async function testSlowSyncRouteInWorkerDoesNotBlockOtherApps() {
  const host = await startHost();
  try {
    writeApp(host.home, "iso-slow", SLOW_BACKEND, { isolate: true });
    writeApp(host.home, "plain-fast", FAST_BACKEND);
    writeApp(host.home, "iso-fast", FAST_BACKEND, { isolate: true });
    const slowToken = await session(host, "iso-slow");
    const fastToken = await session(host, "plain-fast");
    const isoFastToken = await session(host, "iso-fast");

    let slowDone = false;
    const slowStarted = Date.now();
    const slowPromise = api(host, "iso-slow", slowToken, "/slow").then(async (response) => {
      const body = await response.json();
      slowDone = true;
      return { status: response.status, body };
    });
    const marker = join(host.home, "iso-slow", "data", "started");
    await waitFor("slow handler to start", () => existsSync(marker));

    const fastStarted = Date.now();
    const fast = await api(host, "plain-fast", fastToken, "/fast");
    const fastElapsed = Date.now() - fastStarted;
    assert.equal(fast.status, 200);
    assert.equal((await fast.json()).isMainThread, true);
    assert.equal(slowDone, false, "slow handler should still be running");
    assert.ok(fastElapsed < 400, `in-process fast route took ${fastElapsed}ms while worker was busy`);

    const isoFastStarted = Date.now();
    const isoFast = await api(host, "iso-fast", isoFastToken, "/fast");
    const isoFastElapsed = Date.now() - isoFastStarted;
    assert.equal(isoFast.status, 200);
    const isoFastBody = await isoFast.json();
    assert.equal(isoFastBody.isMainThread, false);
    assert.equal(slowDone, false, "slow handler should still be running");
    assert.ok(isoFastElapsed < 400, `isolated fast route took ${isoFastElapsed}ms while slow worker was busy`);

    const slow = await slowPromise;
    const slowElapsed = Date.now() - slowStarted;
    assert.equal(slow.status, 200);
    assert.equal(slow.body.ok, true);
    assert.equal(slow.body.isMainThread, false);
    assert.ok(slowElapsed >= 800, `slow route returned too early: ${slowElapsed}ms`);
  } finally {
    await stopHost(host);
  }
}

const IDLE_BACKEND = `
import { appendFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { isMainThread } from "node:worker_threads";
const log = join(dirname(fileURLToPath(import.meta.url)), "data", "events.log");
appendFileSync(log, "import\\n");
export function dispose() {
  appendFileSync(log, "dispose\\n");
}
export const routes = {
  "GET /ping": () => ({ ok: true, isMainThread }),
};
`;

async function testWorkerIdleExitsAndIsRecycled() {
  const host = await startHost({ FUTURE_APP_WORKER_IDLE_MS: "150" });
  try {
    writeApp(host.home, "iso-idle", IDLE_BACKEND, { isolate: true });
    mkdirSync(join(host.home, "iso-idle", "data"), { recursive: true });
    const token = await session(host, "iso-idle");
    const first = await api(host, "iso-idle", token, "/ping");
    assert.equal(first.status, 200);
    assert.equal((await first.json()).isMainThread, false);
    const before = (await health(host)).isolation;
    assert.ok(before.workers.includes("iso-idle"), JSON.stringify(before));
    assert.equal(before.spawns, 1, JSON.stringify(before));

    const afterIdle = await waitFor("worker idle exit", async () => {
      const isolation = (await health(host)).isolation;
      return !isolation.workers.includes("iso-idle") && isolation.idleExits >= 1 ? isolation : null;
    });
    assert.equal(afterIdle.spawns, 1, JSON.stringify(afterIdle));
    const logPath = join(host.home, "iso-idle", "data", "events.log");
    const eventsAfterIdle = await waitFor("dispose written", () => {
      if (!existsSync(logPath)) return null;
      const text = readFileSync(logPath, "utf8");
      return text.includes("dispose") ? text : null;
    });
    assert.equal(eventsAfterIdle.match(/import/g)?.length, 1, eventsAfterIdle);
    assert.equal(eventsAfterIdle.match(/dispose/g)?.length, 1, eventsAfterIdle);

    const second = await api(host, "iso-idle", token, "/ping");
    assert.equal(second.status, 200);
    assert.equal((await second.json()).isMainThread, false);
    const afterSecond = (await health(host)).isolation;
    assert.ok(afterSecond.workers.includes("iso-idle"), JSON.stringify(afterSecond));
    assert.equal(afterSecond.spawns, 2, JSON.stringify(afterSecond));
  } finally {
    await stopHost(host);
  }
}

const CRASH_ON_WORKER_BACKEND = `
import { isMainThread } from "node:worker_threads";
if (!isMainThread) process.exit(1);
export const routes = {
  "GET /ping": () => ({ ok: true, isMainThread }),
  "GET /calc": () => ({ sum: 2 + 2, isMainThread }),
};
`;

async function testWorkerCrashFallsBackInProcess() {
  const host = await startHost();
  try {
    writeApp(host.home, "iso-crash", CRASH_ON_WORKER_BACKEND, { isolate: true });
    const token = await session(host, "iso-crash");
    const ping = await api(host, "iso-crash", token, "/ping");
    assert.equal(ping.status, 200);
    const pingBody = await ping.json();
    assert.equal(pingBody.ok, true);
    assert.equal(pingBody.isMainThread, true, JSON.stringify(pingBody));

    const isolation = (await health(host)).isolation;
    assert.ok(isolation.fallbacks >= 1, JSON.stringify(isolation));
    assert.ok(isolation.crashes >= 1, JSON.stringify(isolation));
    assert.ok(!isolation.workers.includes("iso-crash"), JSON.stringify(isolation));

    // During the cooldown the next request stays in-process and keeps working.
    const calc = await api(host, "iso-crash", token, "/calc");
    assert.equal(calc.status, 200);
    assert.deepEqual(await calc.json(), { sum: 4, isMainThread: true });
  } finally {
    await stopHost(host);
  }
}

const CRASH_WRITE_BACKEND = `
import { appendFileSync } from "node:fs";
import { isMainThread } from "node:worker_threads";
export const routes = {
  "POST /write": (req) => {
    appendFileSync(req.dataDir + "/writes.log", "write\\n");
    if (!isMainThread) process.exit(1);
    return { ok: true, isMainThread };
  },
};
`;

async function testWorkerCrashDoesNotReplayWritesInProcess() {
  const host = await startHost();
  try {
    writeApp(host.home, "iso-write", CRASH_WRITE_BACKEND, { isolate: true });
    const token = await session(host, "iso-write");
    const response = await api(host, "iso-write", token, "/write", { method: "POST", body: "{}" });
    assert.equal(response.status, 503);
    const body = await response.json();
    assert.match(body.error, /retry only after checking/);
    const log = readFileSync(join(host.home, "iso-write", "data", "writes.log"), "utf8");
    assert.equal(log, "write\n", "the write must not run a second time in the main thread");
  } finally {
    await stopHost(host);
  }
}

async function testIsolationCanBeDisabledByEnvironment() {
  const host = await startHost({ FUTURE_APP_WORKER: "0" });
  try {
    writeApp(host.home, "iso-off", FAST_BACKEND, { isolate: true });
    const token = await session(host, "iso-off");
    const fast = await api(host, "iso-off", token, "/fast");
    assert.equal(fast.status, 200);
    assert.equal((await fast.json()).isMainThread, true);
    const isolation = (await health(host)).isolation;
    assert.equal(isolation.enabled, false, JSON.stringify(isolation));
    assert.deepEqual(isolation.workers, []);
    assert.equal(isolation.spawns, 0);
  } finally {
    await stopHost(host);
  }
}

const RELOAD_BACKEND = (version) => `
import { appendFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
const log = join(dirname(fileURLToPath(import.meta.url)), "data", "events.log");
appendFileSync(log, "import\\n");
export function dispose() {
  appendFileSync(log, "dispose\\n");
}
export const routes = {
  "GET /version": () => ({ version: "${version}" }),
};
`;

async function testBackendReloadAndUnloadRecycleWorker() {
  const host = await startHost();
  try {
    writeApp(host.home, "iso-reload", RELOAD_BACKEND("v1"), { isolate: true });
    mkdirSync(join(host.home, "iso-reload", "data"), { recursive: true });
    const token = await session(host, "iso-reload");
    const first = await api(host, "iso-reload", token, "/version");
    assert.equal(first.status, 200);
    assert.equal((await first.json()).version, "v1");
    assert.equal((await health(host)).isolation.spawns, 1);

    rewriteWithNewMtime(join(host.home, "iso-reload", "server.ts"), RELOAD_BACKEND("v2"));
    const second = await api(host, "iso-reload", token, "/version");
    assert.equal(second.status, 200);
    assert.equal((await second.json()).version, "v2");
    const afterReload = (await health(host)).isolation;
    assert.equal(afterReload.spawns, 2, JSON.stringify(afterReload));
    assert.ok(afterReload.workers.includes("iso-reload"), JSON.stringify(afterReload));

    await control(host, "/__apps/unload", { app: "iso-reload" });
    const afterUnload = (await health(host)).isolation;
    assert.ok(!afterUnload.workers.includes("iso-reload"), JSON.stringify(afterUnload));
    const freshToken = await session(host, "iso-reload");
    const third = await api(host, "iso-reload", freshToken, "/version");
    assert.equal(third.status, 200);
    assert.equal((await third.json()).version, "v2");
    assert.equal((await health(host)).isolation.spawns, 3);
  } finally {
    await stopHost(host);
  }
}

const tests = [
  testIsolatedRouteRunsInWorkerAndForwardsRequestResponse,
  testSlowSyncRouteInWorkerDoesNotBlockOtherApps,
  testWorkerIdleExitsAndIsRecycled,
  testWorkerCrashFallsBackInProcess,
  testWorkerCrashDoesNotReplayWritesInProcess,
  testIsolationCanBeDisabledByEnvironment,
  testBackendReloadAndUnloadRecycleWorker,
];

let failed = 0;
for (const test of tests) {
  const started = Date.now();
  try {
    await test();
    console.log(`ok ${test.name} (${Date.now() - started}ms)`);
  } catch (error) {
    failed += 1;
    console.error(`not ok ${test.name}: ${error?.stack ?? error}`);
  }
}
if (failed > 0) process.exit(1);
