//! Worker-thread entry for an app backend opted into isolation.
//!
//! `app.json` `"isolate": true` makes the host run `server.ts` in a dedicated
//! `worker_threads` worker instead of the shared event loop. One worker hosts
//! one app: it imports the backend once and answers a small message protocol
//! over `parentPort` (`describe`, `health`, `cacheKey`, `invoke`, `dispose`).
//! A synchronous handler can stall only this worker, so other apps keep
//! answering. The host owns the worker's lifetime (spawn, idle exit, unload)
//! and falls back to in-process execution when the worker is unavailable.
//!
//! No dependencies. Runs on Node and Bun.

import { parentPort, workerData } from "node:worker_threads";
import { mkdir } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

interface WorkerInit {
  home: string;
  id: string;
  backend: string;
  mtimeMs: number;
  epoch: number;
  dataDir: string;
}

interface AppDatabase {
  all: (sql: string, ...params: unknown[]) => unknown[];
  get: (sql: string, ...params: unknown[]) => unknown;
  run: (sql: string, ...params: unknown[]) => unknown;
  close: () => void;
}

interface AppRequest {
  method: string;
  path: string;
  query: URLSearchParams;
  headers: Record<string, string | string[] | undefined>;
  body: Buffer;
  appId: string;
  panelId: string;
  dataDir: string;
  openDb: (name?: string) => Promise<AppDatabase>;
  json: () => unknown;
  text: () => string;
}

type RouteHandler = (request: AppRequest) => unknown;

interface RouteDefinition {
  handler: RouteHandler;
  cacheMs?: number;
  staleMs?: number;
  cacheKey?: (request: AppRequest) => string;
}

interface RenderedResponse {
  status: number;
  headers: Array<[string, string]>;
  body: Buffer | null;
}

interface WireRequest {
  method: string;
  path: string;
  query: string;
  headers: Record<string, string | string[] | undefined>;
  body: Uint8Array;
}

const init = workerData as WorkerInit;
const port = parentPort;
if (!port) {
  process.stderr.write("app worker: missing parentPort\n");
  process.exit(2);
}

// SQLite for app backends, same defaults as the in-process host:
// `<dataDir>/<name>.db` with WAL and a busy timeout, on `node:sqlite` or
// `bun:sqlite` whichever driver the interpreter carries.
let sqliteDriverPromise: Promise<{ open: (file: string) => AppDatabase } | null> | null = null;

function loadSqliteDriver(): Promise<{ open: (file: string) => AppDatabase } | null> {
  if (!sqliteDriverPromise) {
    sqliteDriverPromise = (async () => {
      try {
        const mod = (await import("node:sqlite")) as unknown as {
          DatabaseSync: new (file: string) => {
            prepare: (sql: string) => {
              all: (...params: unknown[]) => unknown[];
              get: (...params: unknown[]) => unknown;
              run: (...params: unknown[]) => unknown;
            };
            close: () => void;
          };
        };
        return {
          open(file: string) {
            const db = new mod.DatabaseSync(file);
            return {
              all: (sql, ...params) => db.prepare(sql).all(...params),
              get: (sql, ...params) => db.prepare(sql).get(...params),
              run: (sql, ...params) => db.prepare(sql).run(...params),
              close: () => db.close(),
            };
          },
        };
      } catch {
        // Fall through to Bun.
      }
      try {
        const mod = (await import("bun:sqlite")) as unknown as {
          Database: new (file: string, options?: { create?: boolean }) => {
            query: (sql: string) => {
              all: (...params: unknown[]) => unknown[];
              get: (...params: unknown[]) => unknown;
              run: (...params: unknown[]) => unknown;
            };
            close: () => void;
          };
        };
        return {
          open(file: string) {
            const db = new mod.Database(file, { create: true });
            return {
              all: (sql, ...params) => db.query(sql).all(...params),
              get: (sql, ...params) => db.query(sql).get(...params),
              run: (sql, ...params) => db.query(sql).run(...params),
              close: () => db.close(),
            };
          },
        };
      } catch {
        return null;
      }
    })();
  }
  return sqliteDriverPromise;
}

async function openAppDb(dataDir: string, name: string): Promise<AppDatabase> {
  const driver = await loadSqliteDriver();
  if (!driver) {
    throw Object.assign(
      new Error("no SQLite driver in this runtime (needs Node 22.6+ or Bun)"),
      { status: 500 },
    );
  }
  const clean = /^[a-z0-9][a-z0-9._-]{0,47}$/i.test(name) ? name : "app";
  const file = join(dataDir, clean.endsWith(".db") ? clean : `${clean}.db`);
  await mkdir(dataDir, { recursive: true });
  const db = driver.open(file);
  try {
    db.run("PRAGMA journal_mode = WAL");
    db.run("PRAGMA busy_timeout = 5000");
  } catch {
    // A driver without PRAGMA support still answers queries.
  }
  return db;
}

const openDbs = new Set<AppDatabase>();

let loaded: Promise<Record<string, unknown>> | null = null;

function loadModule(): Promise<Record<string, unknown>> {
  if (!loaded) {
    const file = resolve(join(init.home, init.id), init.backend);
    const pending = import(`${pathToFileURL(file).href}?v=${init.mtimeMs}&e=${init.epoch}`) as Promise<
      Record<string, unknown>
    >;
    pending.catch(() => {
      if (loaded === pending) loaded = null;
    });
    loaded = pending;
  }
  return loaded;
}

function buildRequest(wire: WireRequest): AppRequest {
  const body = Buffer.from(wire.body ?? new Uint8Array());
  const query = new URLSearchParams(wire.query ?? "");
  return {
    method: wire.method,
    path: wire.path,
    query,
    headers: wire.headers ?? {},
    body,
    appId: init.id,
    panelId: init.id,
    dataDir: init.dataDir,
    openDb: async (name?: string) => {
      const db = await openAppDb(init.dataDir, name ?? "app");
      openDbs.add(db);
      return {
        all: (sql, ...params) => db.all(sql, ...params),
        get: (sql, ...params) => db.get(sql, ...params),
        run: (sql, ...params) => db.run(sql, ...params),
        close: () => {
          openDbs.delete(db);
          db.close();
        },
      };
    },
    json: () => JSON.parse(body.toString("utf8")),
    text: () => body.toString("utf8"),
  };
}

function isRouteDefinition(entry: unknown): entry is RouteDefinition {
  return typeof entry === "object" && entry !== null && typeof (entry as RouteDefinition).handler === "function";
}

async function renderResult(result: unknown): Promise<RenderedResponse> {
  if (result instanceof Response) {
    const headers: Array<[string, string]> = [];
    result.headers.forEach((value, key) => {
      if (key.toLowerCase() !== "content-length") headers.push([key, value]);
    });
    const body = result.body ? Buffer.from(await result.arrayBuffer()) : null;
    return { status: result.status, headers, body };
  }
  if (result === undefined || result === null) {
    return { status: 204, headers: [], body: null };
  }
  if (typeof result === "string") {
    return {
      status: 200,
      headers: [["Content-Type", "text/plain; charset=utf-8"]],
      body: Buffer.from(result),
    };
  }
  if (Buffer.isBuffer(result)) {
    return {
      status: 200,
      headers: [["Content-Type", "application/octet-stream"]],
      body: result,
    };
  }
  return {
    status: 200,
    headers: [["Content-Type", "application/json; charset=utf-8"]],
    body: Buffer.from(JSON.stringify(result)),
  };
}

async function invoke(wire: WireRequest): Promise<RenderedResponse> {
  const module = await loadModule();
  const request = buildRequest(wire);
  const routes = module.routes as Record<string, RouteHandler | RouteDefinition> | undefined;
  if (routes && typeof routes === "object") {
    const key = `${request.method} ${request.path}`;
    const entry = routes[key] ?? routes[request.path];
    if (typeof entry === "function") return renderResult(await entry(request));
    if (isRouteDefinition(entry)) return renderResult(await entry.handler(request));
    throw Object.assign(new Error(`no route for ${key}`), { status: 404 });
  }
  const handler = (module.default ?? module.handle) as ((request: AppRequest) => unknown) | undefined;
  if (typeof handler === "function") return renderResult(await handler(request));
  throw Object.assign(new Error(`app ${init.id} has no backend routes`), { status: 404 });
}

async function describe(): Promise<{
  hasRoutes: boolean;
  routes: Array<{ key: string; cacheMs: number; staleMs: number; hasCacheKey: boolean }>;
  hasDefault: boolean;
}> {
  const module = await loadModule();
  const rawRoutes = module.routes as Record<string, unknown> | undefined;
  const hasRoutes = !!rawRoutes && typeof rawRoutes === "object";
  const routes: Array<{ key: string; cacheMs: number; staleMs: number; hasCacheKey: boolean }> = [];
  if (hasRoutes) {
    for (const [key, entry] of Object.entries(rawRoutes as Record<string, unknown>)) {
      if (typeof entry === "function") {
        routes.push({ key, cacheMs: 0, staleMs: 0, hasCacheKey: false });
      } else if (isRouteDefinition(entry)) {
        routes.push({
          key,
          cacheMs: Math.max(0, Number(entry.cacheMs ?? 0) || 0),
          staleMs: Math.max(0, Number(entry.staleMs ?? 0) || 0),
          hasCacheKey: typeof entry.cacheKey === "function",
        });
      }
    }
  }
  const hasDefault = typeof (module.default ?? module.handle) === "function";
  return { hasRoutes, routes, hasDefault };
}

async function health(): Promise<{ health: unknown; routes: string[] }> {
  const module = await loadModule();
  const value = typeof module.health === "function" ? await (module.health as () => unknown)() : null;
  const rawRoutes = module.routes;
  const routes = rawRoutes && typeof rawRoutes === "object" ? Object.keys(rawRoutes as object) : [];
  return { health: value ?? null, routes };
}

async function cacheKey(routeKey: string, wire: WireRequest): Promise<unknown> {
  const module = await loadModule();
  const rawRoutes = module.routes as Record<string, unknown> | undefined;
  const entry = rawRoutes && typeof rawRoutes === "object" ? rawRoutes[routeKey] : undefined;
  if (!isRouteDefinition(entry) || typeof entry.cacheKey !== "function") {
    throw Object.assign(new Error(`route ${routeKey} has no cacheKey`), { status: 500 });
  }
  return entry.cacheKey(buildRequest(wire));
}

async function disposeAll(): Promise<void> {
  let module: Record<string, unknown> | null = null;
  try {
    module = await loadModule();
  } catch {
    module = null;
  }
  if (module && typeof module.dispose === "function") {
    try {
      await (module.dispose as () => unknown)();
    } catch (error) {
      const err = error as Error;
      process.stderr.write(`[app:${init.id}] dispose failed: ${err.stack ?? err.message}\n`);
    }
  }
  for (const db of Array.from(openDbs)) {
    try {
      db.close();
    } catch (error) {
      const err = error as Error;
      process.stderr.write(`[app:${init.id}] closing db failed: ${err.stack ?? err.message}\n`);
    }
  }
  openDbs.clear();
}

async function perform(message: { op?: string; routeKey?: string; request?: WireRequest }): Promise<unknown> {
  switch (message.op) {
    case "describe":
      return describe();
    case "health":
      return health();
    case "cacheKey":
      return cacheKey(message.routeKey ?? "", message.request as WireRequest);
    case "invoke":
      return invoke(message.request as WireRequest);
    case "dispose":
      await disposeAll();
      return null;
    default:
      throw new Error(`unknown worker op ${String(message.op)}`);
  }
}

port.on("message", (message: { seq?: number; op?: string; routeKey?: string; request?: WireRequest }) => {
  const seq = message?.seq;
  void (async () => {
    try {
      const value = await perform(message);
      port.postMessage({ seq, ok: true, value });
    } catch (error) {
      const err = error as Error & { status?: number };
      const status = err.status && err.status >= 400 ? err.status : 500;
      port.postMessage({
        seq,
        ok: false,
        error: {
          message: err.message ?? String(error),
          stack: err.stack ?? null,
          status,
        },
      });
    }
  })();
});
