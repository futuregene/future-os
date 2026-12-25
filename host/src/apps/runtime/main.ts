//! The FutureOS app host: one loopback HTTP service for every app.
//!
//! Apps live under `~/.future/apps/<id>/`, each with a `app.json`, static
//! files and an optional `server.ts` backend. The supervisor in `future-host`
//! starts this process once, hands it a control token, and keeps it alive for as
//! long as the desktop needs apps. Every app is reached through its own
//! path prefix on the one port:
//!
//!   GET  /a/<id>/                 static entry, with the auth runtime injected
//!   ANY  /a/<id>/api/<rest>       the app's backend module
//!   GET  /a/<id>/__future_remote_manifest      content-addressed remote resource manifest
//!   GET  /a/<id>/__future_remote_asset/<hash>  one content-addressed remote resource
//!   GET  /a/<id>/__future_remote_bridge        remote page bridge script for a token/theme
//!   GET  /__apps/health         supervisor-only status
//!   POST /__apps/session        supervisor-only app session token
//!   POST /__apps/unload         supervisor-only drop of one app's code, caches and sessions
//!   GET  /__apps/remote-bundle-cache  supervisor-only remote bundle cache stats
//!   GET  /__apps/remote-resource-cache  supervisor-only remote resource cache stats
//!
//! Backends are TypeScript modules loaded with the runtime's own type stripping
//! (Node >= 22.6, or Bun). `export const routes = { "GET /path": handler }` and
//! `export default function handle(req)` are both accepted; a handler returns a
//! `Response`, a plain object (JSON), a string or bytes.
//!
//! No dependencies. Runs on Node and Bun.

import { createServer } from "node:http";
import type { IncomingMessage, ServerResponse } from "node:http";
import type { Worker } from "node:worker_threads";
import { createReadStream, readFileSync, realpathSync, unlinkSync } from "node:fs";
import { mkdir, readdir, readFile, realpath, stat } from "node:fs/promises";
import { createHash, randomBytes } from "node:crypto";
import { dirname, extname, join, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";

const MAX_BODY = 32 * 1024 * 1024;
const SESSION_TTL_MS = 12 * 60 * 60 * 1000;
const MAX_SESSIONS = 256;
const MAX_ROUTE_CACHE_ENTRIES = 64;
const MAX_ROUTE_CACHE_BYTES = 4 * 1024 * 1024;
const MAX_ROUTE_CACHE_TOTAL_BYTES = 32 * 1024 * 1024;
const MAX_HTML_CACHE_ENTRIES = 32;
const MAX_HTML_CACHE_BYTES = 8 * 1024 * 1024;
const DEFAULT_IDLE_UNLOAD_MS = 15 * 60 * 1000;

function idleUnloadThreshold(): number {
  const raw = process.env.FUTURE_APP_IDLE_UNLOAD_MS;
  if (typeof raw !== "string" || !raw.trim()) return DEFAULT_IDLE_UNLOAD_MS;
  const value = Number(raw);
  if (!Number.isFinite(value) || value < 0) return DEFAULT_IDLE_UNLOAD_MS;
  return value === 0 ? 0 : Math.floor(value);
}

// How long an app backend may sit without requests before its module, DBs and
// caches are reclaimed. 0 disables idle reclamation.
const IDLE_UNLOAD_MS = idleUnloadThreshold();

function positiveIntEnv(name: string, fallback: number): number {
  const raw = process.env[name];
  if (typeof raw !== "string" || !raw.trim()) return fallback;
  const value = Number(raw);
  return Number.isFinite(value) && value >= 1 ? Math.floor(value) : fallback;
}

function nonNegativeEnv(name: string, fallback: number): number {
  const raw = process.env[name];
  if (typeof raw !== "string" || !raw.trim()) return fallback;
  const value = Number(raw);
  if (!Number.isFinite(value) || value < 0) return fallback;
  return Math.floor(value);
}

// Heavy-query isolation (`app.json` `"isolate": true`): the backend runs in a
// per-app worker_threads worker so synchronous work cannot stall other apps.
// `FUTURE_APP_WORKER=0` turns isolation off globally; workers retire on their
// own after `FUTURE_APP_WORKER_IDLE_MS` of no requests (default 60 s, `0`
// disables the idle exit and leaves the worker to app unload/idle reclaim).
const WORKER_ISOLATION_ENABLED = !["0", "false", "off", "no"].includes(
  (process.env.FUTURE_APP_WORKER ?? "").trim().toLowerCase(),
);
const WORKER_IDLE_MS = nonNegativeEnv("FUTURE_APP_WORKER_IDLE_MS", 60_000);
const WORKER_COOLDOWN_MS = positiveIntEnv("FUTURE_APP_WORKER_COOLDOWN_MS", 10_000);
/** Global warm-worker budget; the least recently used idle worker is retired. */
const WORKER_MAX = positiveIntEnv("FUTURE_APP_WORKER_MAX", 4);

const MAX_REMOTE_BUNDLE_CACHE_ENTRIES = positiveIntEnv("FUTURE_APP_REMOTE_CACHE_ENTRIES", 16);
const MAX_REMOTE_BUNDLE_CACHE_BYTES = positiveIntEnv("FUTURE_APP_REMOTE_CACHE_BYTES", 8 * 1024 * 1024);
const REMOTE_BUNDLE_TOKEN_PLACEHOLDER = "__FUTURE_REMOTE_BUNDLE_TOKEN__";
const MAX_REMOTE_RESOURCE_CACHE_ENTRIES = positiveIntEnv("FUTURE_APP_REMOTE_RESOURCE_CACHE_ENTRIES", 16);
const MAX_REMOTE_RESOURCE_CACHE_BYTES = positiveIntEnv("FUTURE_APP_REMOTE_RESOURCE_CACHE_BYTES", 16 * 1024 * 1024);
const REMOTE_RESOURCE_HASH_PATTERN = /^[a-f0-9]{64}$/;

interface AppManifest {
  id: string;
  title: string;
  description?: string;
  icon?: string;
  entry?: string;
  backend?: string;
  createdAt?: string;
  /** Run this app's backend in its own worker thread (heavy-query isolation). */
  isolate?: boolean;
}

interface Session {
  app: string;
  expires: number;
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
  headers: IncomingMessage["headers"];
  body: Buffer;
  appId: string;
  /** Legacy alias of `appId`, kept for apps written before the rename. */
  panelId: string;
  dataDir: string;
  /** Open `data/<name>.db` (name defaults to `app`): WAL, busy_timeout 5 s. */
  openDb: (name?: string) => Promise<AppDatabase>;
  json: () => unknown;
  text: () => string;
}

interface LoadedApp {
  mtimeMs: number;
  module: Record<string, unknown>;
}

interface RemoteBundleDependency {
  path: string;
  /** -1 when the referenced file did not exist at build time. */
  mtimeMs: number;
  size: number;
}

interface RemoteBundleCacheEntry {
  /** HTML with the bridge token replaced by REMOTE_BUNDLE_TOKEN_PLACEHOLDER. */
  html: string;
  bytes: number;
  fingerprint: string;
  manifestSignature: string;
  dependencies: RemoteBundleDependency[];
}

interface RemoteResourceDescriptor {
  /** App-relative logical path (`_shared/...` for shared files). */
  path: string;
  /** SHA-256 hex of the resource bytes. */
  hash: string;
  size: number;
  mime: string;
}

interface RemoteResourceCacheEntry {
  entry: string;
  descriptors: RemoteResourceDescriptor[];
  /** Resource bytes keyed by content hash. */
  blobs: Map<string, Buffer>;
  bytes: number;
  revision: string;
  fingerprint: string;
  manifestSignature: string;
  dependencies: RemoteBundleDependency[];
}

type RouteHandler = (request: AppRequest) => unknown;

/**
 * A route entry may be a plain handler or an object that declares how the
 * runtime should cache its rendered response. Caching lives here rather than in
 * every app so slow reads (a database query, a system probe) get the same
 * single-flight + stale-while-revalidate behaviour everywhere.
 */
interface RouteDefinition {
  handler: RouteHandler;
  /** How long a rendered response stays fresh, in ms. 0 or absent disables caching. */
  cacheMs?: number;
  /** Extra window in ms after `cacheMs` where the stale response is served while refreshing. */
  staleMs?: number;
  /** Cache identity; defaults to method + path + query string. */
  cacheKey?: (request: AppRequest) => string;
}

interface RenderedResponse {
  status: number;
  headers: Array<[string, string]>;
  body: Buffer | null;
}

/** A response already rendered in a worker; skips the host-side render step. */
class RenderedResult {
  rendered: RenderedResponse;
  constructor(rendered: RenderedResponse) {
    this.rendered = rendered;
  }
}

interface WorkerDescription {
  hasRoutes: boolean;
  routes: Array<{ key: string; cacheMs: number; staleMs: number; hasCacheKey: boolean }>;
  hasDefault: boolean;
}

interface WorkerPending {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
  /** GET/HEAD-like work can safely run again after the worker dies. */
  idempotent: boolean;
}

interface WorkerEntry {
  id: string;
  worker: Worker;
  mtimeMs: number;
  seq: number;
  pending: Map<number, WorkerPending>;
  inflight: number;
  lastUsed: number;
  idleTimer: ReturnType<typeof setTimeout> | null;
  retiring: boolean;
  description?: WorkerDescription;
  disposeTimer?: ReturnType<typeof setTimeout>;
}

interface WireRequest {
  method: string;
  path: string;
  query: string;
  headers: IncomingMessage["headers"];
  body: Uint8Array;
}

/** The worker could not answer. Only certain failures may replay in-process. */
class WorkerUnavailableError extends Error {
  fallbackSafe: boolean;
  constructor(message: string, fallbackSafe = true) {
    super(message);
    this.name = "WorkerUnavailableError";
    this.fallbackSafe = fallbackSafe;
  }
}

/** The worker ran the app and the app (or its import) threw. */
class WorkerAppError extends Error {
  status: number;
  constructor(reply: { message?: string; stack?: string | null; status?: number }) {
    super(reply.message ?? "app worker error");
    this.name = "WorkerAppError";
    this.status = reply.status && reply.status >= 400 ? reply.status : 500;
    if (reply.stack) this.stack = reply.stack;
  }
}

interface CacheEntry {
  value: RenderedResponse;
  at: number;
  epoch: number;
  bytes: number;
}

interface HtmlCacheEntry {
  etag: string;
  body: Buffer;
  bytes: number;
}

function renderedBytes(value: RenderedResponse): number {
  return value.body ? value.body.length : 0;
}

/**
 * Route response cache bounded by entries and rendered bytes, per app and
 * across all apps. Order is least-recently-used first: a hit moves the entry
 * to the newest end, and a write evicts from the oldest end until the app
 * budget, the global budget and the entry cap all hold. A response larger
 * than the per-app budget is not kept, so one huge response cannot push every
 * other route of its app out of the cache.
 */
class RouteCache {
  private routes = new Map<string, Map<string, CacheEntry>>();
  private order = new Map<string, { app: string; key: string }>();
  private appBytes = new Map<string, number>();
  private total = 0;

  private static id(app: string, key: string): string {
    return `${app}\0${key}`;
  }

  get(app: string, key: string, epoch: number): CacheEntry | undefined {
    const entry = this.routes.get(app)?.get(key);
    if (!entry || entry.epoch !== epoch) return undefined;
    this.touch(app, key);
    return entry;
  }

  set(app: string, key: string, entry: CacheEntry): void {
    this.remove(app, key);
    if (entry.bytes > MAX_ROUTE_CACHE_BYTES || entry.bytes > MAX_ROUTE_CACHE_TOTAL_BYTES) return;
    let routes = this.routes.get(app);
    if (!routes) {
      routes = new Map();
      this.routes.set(app, routes);
    }
    routes.set(key, entry);
    this.order.set(RouteCache.id(app, key), { app, key });
    this.appBytes.set(app, (this.appBytes.get(app) ?? 0) + entry.bytes);
    this.total += entry.bytes;
    this.evict(app);
  }

  deleteApp(app: string): void {
    const routes = this.routes.get(app);
    if (!routes) return;
    for (const [key, entry] of routes) {
      this.order.delete(RouteCache.id(app, key));
      this.total -= entry.bytes;
    }
    this.routes.delete(app);
    this.appBytes.delete(app);
  }

  entryCount(): number {
    return this.order.size;
  }

  byteCount(): number {
    return this.total;
  }

  private touch(app: string, key: string): void {
    const id = RouteCache.id(app, key);
    const slot = this.order.get(id);
    if (!slot) return;
    this.order.delete(id);
    this.order.set(id, slot);
  }

  private remove(app: string, key: string): void {
    const routes = this.routes.get(app);
    const entry = routes?.get(key);
    if (!routes || !entry) return;
    routes.delete(key);
    this.order.delete(RouteCache.id(app, key));
    this.appBytes.set(app, (this.appBytes.get(app) ?? 0) - entry.bytes);
    this.total -= entry.bytes;
    if (routes.size === 0) {
      this.routes.delete(app);
      this.appBytes.delete(app);
    }
  }

  private evict(app: string): void {
    while (true) {
      const routes = this.routes.get(app);
      if (!routes) break;
      if (
        routes.size <= MAX_ROUTE_CACHE_ENTRIES &&
        (this.appBytes.get(app) ?? 0) <= MAX_ROUTE_CACHE_BYTES
      ) {
        break;
      }
      let oldest: string | null = null;
      for (const slot of this.order.values()) {
        if (slot.app === app) {
          oldest = slot.key;
          break;
        }
      }
      if (oldest === null) break;
      this.remove(app, oldest);
    }
    while (this.total > MAX_ROUTE_CACHE_TOTAL_BYTES) {
      const first = this.order.entries().next().value as [string, { app: string; key: string }] | undefined;
      if (!first) break;
      this.remove(first[1].app, first[1].key);
    }
  }
}

/** Normalize a path for HTML cache keys and prefix matching. Windows paths can
 *  arrive in short-name, forward-slash or `\\?\` form, and are
 *  case-insensitive; fold all of those so a write and its later unload agree. */
function htmlCachePathKey(path: string): string {
  let normalized = path.replace(/[\\/]+$/, "");
  if (process.platform === "win32") {
    normalized = normalized.replace(/\//g, "\\");
    if (normalized.startsWith("\\\\?\\")) normalized = normalized.slice(4);
    normalized = normalized.toLowerCase();
  }
  return normalized;
}

/** HTML entry cache with entry and byte limits, likewise LRU-ordered. */
class HtmlCache {
  private entries = new Map<string, HtmlCacheEntry>();
  private total = 0;

  get(key: string, etag: string): HtmlCacheEntry | undefined {
    key = htmlCachePathKey(key);
    const entry = this.entries.get(key);
    if (!entry || entry.etag !== etag) return undefined;
    this.entries.delete(key);
    this.entries.set(key, entry);
    return entry;
  }

  set(key: string, entry: HtmlCacheEntry): void {
    key = htmlCachePathKey(key);
    this.delete(key);
    if (entry.bytes > MAX_HTML_CACHE_BYTES) return;
    this.entries.set(key, entry);
    this.total += entry.bytes;
    while (this.entries.size > MAX_HTML_CACHE_ENTRIES || this.total > MAX_HTML_CACHE_BYTES) {
      const oldest = this.entries.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      this.delete(oldest);
    }
  }

  delete(key: string): void {
    key = htmlCachePathKey(key);
    const entry = this.entries.get(key);
    if (!entry) return;
    this.entries.delete(key);
    this.total -= entry.bytes;
  }

  deleteUnder(dir: string, prefix: string): void {
    const target = htmlCachePathKey(dir);
    const under = htmlCachePathKey(prefix) + sep;
    for (const key of Array.from(this.entries.keys())) {
      if (key === target || key.startsWith(under)) this.delete(key);
    }
  }

  entryCount(): number {
    return this.entries.size;
  }

  byteCount(): number {
    return this.total;
  }
}

function flag(name: string): string | undefined {
  const index = process.argv.indexOf(name);
  return index >= 0 ? process.argv[index + 1] : undefined;
}

const PORT = Number(flag("--port") ?? "0");
const HOME = resolve(flag("--home") ?? "");
const HOST_TOKEN = flag("--token") ?? "";
const DEV_TOKEN = flag("--dev-token") ?? "";
const WATCH_PARENT = process.argv.includes("--watch-parent");
const STARTED_AT = Date.now();
let boundPort = PORT;

if (!HOME || !HOST_TOKEN) {
  process.stderr.write("app host: --home and --token are required\n");
  process.exit(2);
}

const sessions = new Map<string, Session>();
const modules = new Map<string, LoadedApp>();
const manifests = new Map<string, { mtimeMs: number; manifest: AppManifest }>();
const appRoots = new Map<string, string>();
const htmlCache = new HtmlCache();
const ensuredDataDirs = new Set<string>();
const routeCache = new RouteCache();
const routeFlights = new Map<string, Promise<RenderedResponse>>();
const appEpochs = new Map<string, number>();
const remoteBundleCache = new Map<string, RemoteBundleCacheEntry>();
const remoteBundleFlights = new Map<string, Promise<RemoteBundleCacheEntry>>();
let remoteBundleCacheBytes = 0;
const remoteBundleCacheStats = { hits: 0, misses: 0, builds: 0, evictions: 0 };
const remoteResourceCache = new Map<string, RemoteResourceCacheEntry>();
const remoteResourceFlights = new Map<string, Promise<RemoteResourceCacheEntry>>();
let remoteResourceCacheBytes = 0;
const remoteResourceCacheStats = { hits: 0, misses: 0, builds: 0, evictions: 0 };
// Last app activity (any page, API, remote bundle or preload request), plus the
// number of requests/preloads currently in flight for that app. The idle
// sweeper only reclaims an app whose activity is older than IDLE_UNLOAD_MS and
// has no in-flight work, so an open request never loses its module under it.
const appActivity = new Map<string, number>();
const appActiveRequests = new Map<string, number>();
const idleStats = { unloaded: 0, dbsClosed: 0 };
let idleSweepTimer: ReturnType<typeof setInterval> | null = null;

// Per-app worker threads for `"isolate": true` apps, plus the short cooldown
// that keeps a crashing worker from being respawned on every request.
const workers = new Map<string, WorkerEntry>();
const workerCooldowns = new Map<string, number>();
const workerStats = { spawns: 0, requests: 0, crashes: 0, idleExits: 0, capacityEvictions: 0, fallbacks: 0 };

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".htm": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".gif": "image/gif",
  ".webp": "image/webp",
  ".ico": "image/x-icon",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".txt": "text/plain; charset=utf-8",
  ".map": "application/json; charset=utf-8",
  ".wasm": "application/wasm",
};

const APP_ORIGINS = [
  "tauri://localhost",
  "http://tauri.localhost",
  "http://localhost:5173",
  "http://127.0.0.1:5173",
  "http://localhost:5299",
  "http://127.0.0.1:5299",
];

function securityHeaders(res: ServerResponse, app: boolean): void {
  res.setHeader("X-Content-Type-Options", "nosniff");
  res.setHeader("Referrer-Policy", "no-referrer");
  if (app) {
    res.setHeader(
      "Content-Security-Policy",
      [
        "default-src 'self'",
        "script-src 'self'",
        "style-src 'self' 'unsafe-inline'",
        "img-src 'self' data: blob: https:",
        "connect-src 'self'",
        "font-src 'self' data:",
        `frame-ancestors ${APP_ORIGINS.join(" ")}`,
        "base-uri 'none'",
        "form-action 'self'",
      ].join("; "),
    );
  }
}

function json(res: ServerResponse, status: number, value: unknown): void {
  const body = Buffer.from(JSON.stringify(value));
  res.statusCode = status;
  res.setHeader("Content-Type", "application/json; charset=utf-8");
  res.setHeader("Content-Length", body.length);
  securityHeaders(res, false);
  res.end(body);
}

function text(res: ServerResponse, status: number, value: string): void {
  const body = Buffer.from(value);
  res.statusCode = status;
  res.setHeader("Content-Type", "text/plain; charset=utf-8");
  res.setHeader("Content-Length", body.length);
  securityHeaders(res, false);
  res.end(body);
}

function appIdFromPath(pathname: string): string | null {
  const match = /^\/a\/([a-z0-9][a-z0-9-]{1,47})(\/|$)/.exec(pathname);
  return match ? match[1] : null;
}

async function readManifest(id: string): Promise<AppManifest | null> {
  const path = join(HOME, id, "app.json");
  let info;
  try {
    info = await stat(path);
  } catch {
    manifests.delete(id);
    return null;
  }
  const cached = manifests.get(id);
  if (cached && cached.mtimeMs === info.mtimeMs) return cached.manifest;
  try {
    const raw = await readFile(path, "utf8");
    const value = JSON.parse(raw) as AppManifest;
    if (!value || typeof value.title !== "string" || !value.title.trim()) {
      manifests.delete(id);
      return null;
    }
    manifests.set(id, { mtimeMs: info.mtimeMs, manifest: value });
    return value;
  } catch {
    manifests.delete(id);
    return null;
  }
}

async function readBody(req: IncomingMessage): Promise<Buffer> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    const buf = chunk as Buffer;
    size += buf.length;
    if (size > MAX_BODY) throw Object.assign(new Error("request body too large"), { status: 413 });
    chunks.push(buf);
  }
  return Buffer.concat(chunks);
}

function authorized(req: IncomingMessage, id: string): boolean {
  const header = req.headers.authorization ?? "";
  const token = header.startsWith("Bearer ") ? header.slice(7) : "";
  if (!token) return false;
  if (DEV_TOKEN && token === DEV_TOKEN) return true;
  const session = sessions.get(token);
  return !!session && session.app === id && session.expires > Date.now();
}

function cleanSessions(): void {
  const now = Date.now();
  for (const [token, session] of sessions) {
    if (session.expires <= now) sessions.delete(token);
  }
  while (sessions.size > MAX_SESSIONS) {
    const first = sessions.keys().next().value as string | undefined;
    if (!first) break;
    sessions.delete(first);
  }
}

// SQLite for app backends. `req.openDb(name)` opens `<dataDir>/<name>.db`
// with WAL and a busy timeout, using whichever driver the interpreter carries:
// `node:sqlite` (Node >= 22.6; flag-gated on 22.6-23.3, which the supervisor
// turns on) or `bun:sqlite`. Keeping it here means every app gets the same
// safe defaults instead of copying a driver shim.
let sqliteDriverPromise: Promise<{
  open: (file: string) => AppDatabase;
} | null> | null = null;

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

let workerThreadsPromise: Promise<typeof import("node:worker_threads")> | null = null;

function loadWorkerThreads(): Promise<typeof import("node:worker_threads")> {
  if (!workerThreadsPromise) {
    workerThreadsPromise = (async () => {
      try {
        return await import("node:worker_threads");
      } catch (error) {
        workerThreadsPromise = null;
        throw new WorkerUnavailableError(`node:worker_threads unavailable: ${(error as Error).message}`);
      }
    })();
  }
  return workerThreadsPromise;
}

function setWorkerCooldown(id: string): void {
  workerCooldowns.set(id, Date.now() + WORKER_COOLDOWN_MS);
}

function shouldUseWorker(id: string, manifest: AppManifest): boolean {
  if (!WORKER_ISOLATION_ENABLED || manifest.isolate !== true) return false;
  const until = workerCooldowns.get(id);
  if (until === undefined) return true;
  if (until > Date.now()) return false;
  workerCooldowns.delete(id);
  return true;
}

function clearWorkerIdle(entry: WorkerEntry): void {
  if (entry.idleTimer) {
    clearTimeout(entry.idleTimer);
    entry.idleTimer = null;
  }
}

function scheduleWorkerIdle(entry: WorkerEntry): void {
  clearWorkerIdle(entry);
  if (WORKER_IDLE_MS <= 0 || entry.retiring) return;
  if (entry.inflight > 0 || workers.get(entry.id) !== entry) return;
  const delay = Math.max(1, WORKER_IDLE_MS - (Date.now() - entry.lastUsed));
  entry.idleTimer = setTimeout(() => {
    entry.idleTimer = null;
    if (entry.retiring || workers.get(entry.id) !== entry) return;
    if (entry.inflight > 0 || Date.now() - entry.lastUsed < WORKER_IDLE_MS) {
      scheduleWorkerIdle(entry);
      return;
    }
    retireWorker(entry.id, "idle");
  }, delay);
  const timer = entry.idleTimer as unknown as { unref?: () => void };
  if (typeof timer.unref === "function") timer.unref();
}

async function spawnWorker(id: string, backend: string, mtimeMs: number): Promise<WorkerEntry> {
  const threads = await loadWorkerThreads();
  // A fresh worker is a fresh module import, so bump the epoch and drop the
  // rendered route cache exactly like an in-process re-import does.
  const epoch = (appEpochs.get(id) ?? 0) + 1;
  appEpochs.set(id, epoch);
  routeCache.deleteApp(id);
  const dataDir = join(HOME, id, "data");
  let worker: Worker;
  try {
    worker = new threads.Worker(new URL("./worker.ts", import.meta.url), {
      workerData: { home: HOME, id, backend, mtimeMs, epoch, dataDir },
    });
  } catch (error) {
    setWorkerCooldown(id);
    throw new WorkerUnavailableError(`worker spawn failed: ${(error as Error).message}`);
  }
  const entry: WorkerEntry = {
    id,
    worker,
    mtimeMs,
    seq: 0,
    pending: new Map(),
    inflight: 0,
    lastUsed: Date.now(),
    idleTimer: null,
    retiring: false,
  };
  workers.set(id, entry);
  workerStats.spawns += 1;
  worker.on("message", (message: unknown) => {
    const reply = message as {
      seq?: number;
      ok?: boolean;
      value?: unknown;
      error?: { message?: string; stack?: string | null; status?: number };
    };
    if (typeof reply?.seq !== "number") return;
    const pending = entry.pending.get(reply.seq);
    if (!pending) return;
    entry.pending.delete(reply.seq);
    if (reply.ok) pending.resolve(reply.value);
    else pending.reject(new WorkerAppError(reply.error ?? {}));
  });
  worker.on("error", (error: Error) => {
    process.stderr.write(`[app:${id}] worker error: ${error.stack ?? error.message}\n`);
  });
  worker.on("exit", (code: number) => {
    clearWorkerIdle(entry);
    const current = workers.get(entry.id) === entry;
    if (current) workers.delete(entry.id);
    if (current && !entry.retiring) {
      workerStats.crashes += 1;
      setWorkerCooldown(entry.id);
    }
    const reason = entry.retiring ? "worker stopped" : `worker exited with code ${code}`;
    for (const [, pending] of entry.pending)
      pending.reject(new WorkerUnavailableError(reason, pending.idempotent));
    entry.pending.clear();
  });
  scheduleWorkerIdle(entry);
  return entry;
}

async function ensureWorker(id: string, manifest: AppManifest): Promise<WorkerEntry> {
  const backend = manifest.backend ?? "server.ts";
  const file = resolve(join(HOME, id), backend);
  const info = await stat(file);
  let entry = workers.get(id);
  if (entry && entry.mtimeMs !== info.mtimeMs) {
    retireWorker(id, "reload");
    entry = undefined;
  }
  if (entry) return entry;
  if (workers.size >= WORKER_MAX) {
    const idle = Array.from(workers.values())
      .filter(candidate => candidate.id !== id && candidate.inflight === 0 && !candidate.retiring)
      .sort((left, right) => left.lastUsed - right.lastUsed)[0];
    if (idle) {
      workerStats.capacityEvictions += 1;
      retireWorker(idle.id, "idle");
    }
  }
  return spawnWorker(id, backend, info.mtimeMs);
}

function workerCall(entry: WorkerEntry, op: string, payload: Record<string, unknown> = {}): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const seq = ++entry.seq;
    const wireRequest = (payload.request ?? null) as { method?: unknown } | null;
    const method = typeof wireRequest?.method === "string" ? wireRequest.method.toUpperCase() : "";
    const idempotent = op !== "invoke" || ["GET", "HEAD", "OPTIONS"].includes(method);
    entry.pending.set(seq, { resolve, reject, idempotent });
    entry.inflight += 1;
    entry.lastUsed = Date.now();
    workerStats.requests += 1;
    clearWorkerIdle(entry);
    try {
      entry.worker.postMessage({ op, seq, ...payload });
    } catch (error) {
      entry.pending.delete(seq);
      setWorkerCooldown(entry.id);
      reject(new WorkerUnavailableError(`worker postMessage failed: ${(error as Error).message}`, true));
    }
  }).finally(() => {
    entry.inflight = Math.max(0, entry.inflight - 1);
    entry.lastUsed = Date.now();
    scheduleWorkerIdle(entry);
  });
}

function retireWorker(id: string, reason: "idle" | "reload" | "unload" | "shutdown"): void {
  const entry = workers.get(id);
  if (!entry) return;
  workers.delete(id);
  entry.retiring = true;
  clearWorkerIdle(entry);
  if (reason === "idle") workerStats.idleExits += 1;
  if (reason === "reload") clearRemoteBundleCacheForApp(id);
  if (reason === "shutdown") {
    for (const [, pending] of entry.pending)
      pending.reject(new WorkerUnavailableError("worker stopped", pending.idempotent));
    entry.pending.clear();
    try {
      void entry.worker.terminate();
    } catch {
      // Already gone.
    }
    return;
  }
  let finished = false;
  const finish = () => {
    if (finished) return;
    finished = true;
    if (entry.disposeTimer) {
      clearTimeout(entry.disposeTimer);
      entry.disposeTimer = null;
    }
    try {
      void entry.worker.terminate();
    } catch {
      // Already gone.
    }
  };
  for (const [, pending] of entry.pending)
    pending.reject(new WorkerUnavailableError("worker stopped", pending.idempotent));
  entry.pending.clear();
  const seq = ++entry.seq;
  entry.pending.set(seq, { resolve: finish, reject: finish, idempotent: true });
  entry.disposeTimer = setTimeout(finish, 400);
  const timer = entry.disposeTimer as unknown as { unref?: () => void };
  if (typeof timer.unref === "function") timer.unref();
  try {
    entry.worker.postMessage({ op: "dispose", seq });
  } catch {
    finish();
  }
}

function terminateAllWorkers(): void {
  for (const id of Array.from(workers.keys())) retireWorker(id, "shutdown");
}

function toWireRequest(request: AppRequest): WireRequest {
  return {
    method: request.method,
    path: request.path,
    query: request.query.toString(),
    headers: request.headers,
    body: Uint8Array.from(request.body),
  };
}

function normalizeWorkerRendered(value: unknown): RenderedResponse {
  const rendered = value as { status?: number; headers?: unknown; body?: unknown } | null;
  if (!rendered || typeof rendered.status !== "number" || !Array.isArray(rendered.headers)) {
    throw new WorkerAppError({ message: "worker returned an invalid response" });
  }
  const headers: Array<[string, string]> = [];
  for (const pair of rendered.headers) {
    if (Array.isArray(pair) && pair.length >= 2) headers.push([String(pair[0]), String(pair[1])]);
  }
  let body: Buffer | null = null;
  if (rendered.body !== null && rendered.body !== undefined) {
    body = Buffer.isBuffer(rendered.body) ? rendered.body : Buffer.from(rendered.body as Uint8Array);
  }
  return { status: rendered.status, headers, body };
}

async function getWorkerDescription(entry: WorkerEntry): Promise<WorkerDescription> {
  if (entry.description) return entry.description;
  const value = (await workerCall(entry, "describe")) as WorkerDescription | null;
  if (!value || !Array.isArray(value.routes)) {
    throw new WorkerAppError({ message: "worker returned an invalid description" });
  }
  entry.description = value;
  return value;
}

async function invokeInWorker(entry: WorkerEntry, request: AppRequest): Promise<RenderedResponse> {
  const value = await workerCall(entry, "invoke", { request: toWireRequest(request) });
  return normalizeWorkerRendered(value);
}

async function handleIsolatedApi(
  req: IncomingMessage,
  res: ServerResponse,
  id: string,
  manifest: AppManifest,
  appRequest: AppRequest,
): Promise<void> {
  const entry = await ensureWorker(id, manifest);
  if (appRequest.path === "/__health") {
    const value = (await workerCall(entry, "health")) as { health?: unknown; routes?: unknown } | null;
    json(res, 200, {
      ok: true,
      app: id,
      routes: Array.isArray(value?.routes) ? value.routes : [],
      health: value?.health ?? null,
    });
    return;
  }
  const description = await getWorkerDescription(entry);
  if (description.hasRoutes) {
    const key = `${appRequest.method} ${appRequest.path}`;
    const byKey = new Map(description.routes.map((route) => [route.key, route]));
    const matched = byKey.get(key) ?? byKey.get(appRequest.path);
    if (!matched) {
      json(res, 404, { error: `no route for ${key}` });
      return;
    }
    if (matched.cacheMs > 0) {
      let cacheKey: string;
      if (matched.hasCacheKey) {
        const value = await workerCall(entry, "cacheKey", {
          routeKey: matched.key,
          request: toWireRequest(appRequest),
        });
        if (typeof value !== "string") {
          throw Object.assign(new Error("route cacheKey must return a string"), { status: 500 });
        }
        cacheKey = value;
      } else {
        cacheKey = defaultCacheKey(appRequest);
      }
      const forceRefresh = req.headers["x-app-refresh"] === "1";
      await serveCached(res, id, cacheKey, matched.cacheMs, matched.staleMs, forceRefresh, async () =>
        new RenderedResult(await invokeInWorker(entry, appRequest)),
      );
      return;
    }
    const rendered = await invokeInWorker(entry, appRequest);
    writeRendered(res, rendered);
    return;
  }
  if (description.hasDefault) {
    const rendered = await invokeInWorker(entry, appRequest);
    writeRendered(res, rendered);
    return;
  }
  json(res, 404, { error: `app ${id} has no backend routes` });
}

async function preloadIsolatedApp(id: string, manifest: AppManifest): Promise<void> {
  try {
    const entry = await ensureWorker(id, manifest);
    await getWorkerDescription(entry);
  } catch (error) {
    if (error instanceof WorkerUnavailableError) {
      setWorkerCooldown(id);
      process.stderr.write(`[app:${id}] worker unavailable, falling back: ${error.message}\n`);
      await loadApp(id, manifest);
      return;
    }
    throw error;
  }
}

const moduleFlights = new Map<string, Promise<Record<string, unknown>>>();
// Databases opened through `req.openDb`, per app: closed on unload so a removed
// app's files are not held open (on Windows an open SQLite file makes the
// directory undeletable).
const openDbs = new Map<string, Set<AppDatabase>>();

async function loadApp(id: string, manifest: AppManifest): Promise<Record<string, unknown>> {
  const backend = manifest.backend ?? "server.ts";
  const file = resolve(join(HOME, id), backend);
  const info = await stat(file);
  const cached = modules.get(id);
  if (cached && cached.mtimeMs === info.mtimeMs) return cached.module;
  // A rewritten backend replaces the old module: let it release its timers.
  if (cached) {
    disposeModule(id, cached.module);
    clearRemoteBundleCacheForApp(id);
    clearRemoteResourceCacheForApp(id);
  }
  // One import per (app, mtime), shared by the preload and by the first
  // request that arrives while it is still loading. Without this, opening a
  // app would import the backend twice and run its warm-up twice.
  const flightKey = `${id}:${info.mtimeMs}`;
  const existing = moduleFlights.get(flightKey);
  if (existing) return existing;
  const flight = (async () => {
    // The mtime + epoch query busts the module cache on edit and after an idle
    // reclaim (where the mtime is unchanged), which is how an app picks up a
    // fresh module without restarting the whole service. A reload also drops
    // that app's response cache, so a new route never answers with the old
    // module's rendered bytes.
    const epoch = (appEpochs.get(id) ?? 0) + 1;
    appEpochs.set(id, epoch);
    routeCache.deleteApp(id);
    const module = (await import(`${pathToFileURL(file).href}?v=${info.mtimeMs}&e=${epoch}`)) as Record<string, unknown>;
    modules.set(id, { mtimeMs: info.mtimeMs, module });
    touchAppActivity(id);
    return module;
  })().finally(() => {
    moduleFlights.delete(flightKey);
  });
  moduleFlights.set(flightKey, flight);
  return flight;
}

/**
 * Start loading a app's backend as soon as it is opened (session minted or
 * page requested), before the page's first `/api/` call. A backend that does
 * its expensive work at import time (a warm-up query, a background probe) then
 * overlaps with the browser loading the HTML and scripts instead of holding up
 * the first request. Failures are logged once and do not fail the open: the
 * request that needs the module will report the same error.
 */
function preloadApp(id: string, manifest: AppManifest): void {
  if (!manifest.backend) return;
  // A preload is open work too: the sweeper must not reclaim the module while
  // its first import is still running.
  appActiveRequests.set(id, (appActiveRequests.get(id) ?? 0) + 1);
  touchAppActivity(id);
  const work = shouldUseWorker(id, manifest)
    ? preloadIsolatedApp(id, manifest)
    : loadApp(id, manifest);
  void work
    .catch((error: Error) => {
      process.stderr.write(`[app:${id}] preload failed: ${error.stack ?? error.message}\n`);
    })
    .finally(() => {
      releaseAppRequest(id);
    });
}

function touchAppActivity(id: string): void {
  appActivity.set(id, Date.now());
}

function releaseAppRequest(id: string): void {
  const remaining = (appActiveRequests.get(id) ?? 1) - 1;
  if (remaining <= 0) appActiveRequests.delete(id);
  else appActiveRequests.set(id, remaining);
  touchAppActivity(id);
}

async function withAppRequest<T>(id: string, work: () => Promise<T>): Promise<T> {
  touchAppActivity(id);
  appActiveRequests.set(id, (appActiveRequests.get(id) ?? 0) + 1);
  try {
    return await work();
  } finally {
    releaseAppRequest(id);
  }
}

/**
 * Drop everything this service remembers about one app: its imported module,
 * in-flight imports and renders, manifest/root caches, rendered HTML and route
 * caches, and every session minted for it. Used when a app is deleted, so
 * the shared service keeps serving every other app (stopping the process
 * would invalidate all their sessions) while a removed or rewritten app
 * starts clean.
 */
/** Ask a backend to release module-level resources (timers, watchers) before it is dropped. */
function disposeModule(id: string, module: Record<string, unknown>): void {
  const dispose = module.dispose;
  if (typeof dispose !== "function") return;
  try {
    const result = (dispose as () => unknown)();
    if (result && typeof (result as Promise<unknown>).then === "function") {
      (result as Promise<unknown>).catch((error: Error) => {
        process.stderr.write(`[app:${id}] dispose failed: ${error.stack ?? error.message}\n`);
      });
    }
  } catch (error) {
    const err = error as Error;
    process.stderr.write(`[app:${id}] dispose failed: ${err.stack ?? err.message}\n`);
  }
}

function dropAppRuntime(id: string, dropSessions: boolean): number {
  retireWorker(id, "unload");
  const loaded = modules.get(id);
  if (loaded) disposeModule(id, loaded.module);
  let closedDbs = 0;
  const dbs = openDbs.get(id);
  if (dbs) {
    for (const db of Array.from(dbs)) {
      try {
        db.close();
        closedDbs += 1;
      } catch (error) {
        const err = error as Error;
        process.stderr.write(`[app:${id}] closing db failed: ${err.stack ?? err.message}\n`);
      }
    }
    openDbs.delete(id);
  }
  modules.delete(id);
  manifests.delete(id);
  appRoots.delete(id);
  ensuredDataDirs.delete(id);
  routeCache.deleteApp(id);
  clearRemoteBundleCacheForApp(id);
  clearRemoteResourceCacheForApp(id);
  for (const key of Array.from(routeFlights.keys())) {
    if (key.startsWith(`${id}\0`)) routeFlights.delete(key);
  }
  for (const key of Array.from(moduleFlights.keys())) {
    if (key.startsWith(`${id}:`)) moduleFlights.delete(key);
  }
  const dir = join(HOME, id);
  htmlCache.deleteUnder(dir, dir + sep);
  try {
    // `.native` matches the async realpath used for cache keys: on Windows the
    // JS variant leaves short names and casing untouched.
    const canonical = realpathSync.native(dir);
    if (canonical !== dir) htmlCache.deleteUnder(canonical, canonical + sep);
  } catch {
    // The directory is already gone; the non-canonical prefix above covers it.
  }
  if (dropSessions) {
    for (const [token, session] of sessions) {
      if (session.app === id) sessions.delete(token);
    }
  }
  // Bump the epoch so the next import busts the ESM cache even when the file's
  // mtime is unchanged (idle reclaim).
  appEpochs.set(id, (appEpochs.get(id) ?? 0) + 1);
  return closedDbs;
}

function unloadApp(id: string): void {
  dropAppRuntime(id, true);
  appActivity.delete(id);
}

function hasInflightAppWork(id: string): boolean {
  if ((appActiveRequests.get(id) ?? 0) > 0) return true;
  const worker = workers.get(id);
  if (worker && (worker.inflight > 0 || worker.pending.size > 0)) return true;
  const routePrefix = `${id}\0`;
  for (const key of routeFlights.keys()) {
    if (key.startsWith(routePrefix)) return true;
  }
  for (const key of moduleFlights.keys()) {
    if (key.startsWith(`${id}:`)) return true;
  }
  for (const key of remoteBundleFlights.keys()) {
    if (key.startsWith(routePrefix)) return true;
  }
  if (remoteResourceFlights.has(id)) return true;
  return false;
}

function reclaimIdleApp(id: string, now: number): boolean {
  if (IDLE_UNLOAD_MS <= 0) return false;
  const last = appActivity.get(id);
  if (last === undefined) {
    appActivity.set(id, now);
    return false;
  }
  if (now - last < IDLE_UNLOAD_MS) return false;
  if (!modules.has(id) && !openDbs.has(id) && !workers.has(id)) return false;
  if (hasInflightAppWork(id)) return false;
  // The check and the drop happen in the same tick, so an incoming request
  // cannot observe a half-dropped app; it either sees the old module or
  // imports a fresh one after the epoch bump inside dropAppRuntime.
  const closedDbs = dropAppRuntime(id, false);
  appActivity.delete(id);
  idleStats.unloaded += 1;
  idleStats.dbsClosed += closedDbs;
  process.stderr.write(`[app:${id}] idle unloaded after ${now - last}ms\n`);
  return true;
}

function sweepIdleApps(): void {
  if (IDLE_UNLOAD_MS <= 0) return;
  const now = Date.now();
  for (const id of new Set([...modules.keys(), ...workers.keys()])) {
    reclaimIdleApp(id, now);
  }
}

function startIdleSweeper(): void {
  if (!(IDLE_UNLOAD_MS > 0) || idleSweepTimer) return;
  const interval = Math.max(10, Math.min(Math.floor(IDLE_UNLOAD_MS / 4), 30_000));
  idleSweepTimer = setInterval(sweepIdleApps, interval);
  const timer = idleSweepTimer as unknown as { unref?: () => void };
  if (typeof timer.unref === "function") timer.unref();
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
  // JSON is serialized once here, so a cache hit skips stringify entirely.
  return {
    status: 200,
    headers: [["Content-Type", "application/json; charset=utf-8"]],
    body: Buffer.from(JSON.stringify(result)),
  };
}

function writeRendered(
  res: ServerResponse,
  rendered: RenderedResponse,
  cacheState?: "hit" | "stale" | "miss" | "refresh",
): void {
  res.statusCode = rendered.status;
  for (const [key, value] of rendered.headers) res.setHeader(key, value);
  securityHeaders(res, false);
  res.setHeader("Cache-Control", "no-store");
  if (cacheState) res.setHeader("X-App-Cache", cacheState);
  if (rendered.body) {
    res.setHeader("Content-Length", rendered.body.length);
    res.end(rendered.body);
  } else {
    res.end();
  }
}

async function sendResult(res: ServerResponse, result: unknown): Promise<void> {
  writeRendered(res, await renderResult(result));
}

function defaultCacheKey(request: AppRequest): string {
  return `${request.method} ${request.path}?${request.query.toString()}`;
}

async function refreshRoute(
  id: string,
  key: string,
  epoch: number,
  compute: () => unknown,
): Promise<RenderedResponse> {
  const flightKey = `${id}\0${epoch}\0${key}`;
  const existing = routeFlights.get(flightKey);
  if (existing) return existing;
  const flight = (async () => {
    const result = await compute();
    const rendered = result instanceof RenderedResult ? result.rendered : await renderResult(result);
    if ((appEpochs.get(id) ?? 0) === epoch) {
      routeCache.set(id, key, {
        value: rendered,
        at: Date.now(),
        epoch,
        bytes: renderedBytes(rendered),
      });
    }
    return rendered;
  })();
  routeFlights.set(flightKey, flight);
  try {
    return await flight;
  } finally {
    if (routeFlights.get(flightKey) === flight) routeFlights.delete(flightKey);
  }
}

/**
 * Serve a cached GET route:
 *   fresh  -> hit immediately
 *   stale  -> stale immediately, refresh in the background (deduped)
 *   older  -> wait for one refresh, shared by every concurrent caller
 * A refresh failure only fails the request that had to wait; a stale hit keeps
 * serving the previous good response.
 */
async function serveCached(
  res: ServerResponse,
  id: string,
  key: string,
  cacheMs: number,
  staleMs: number,
  forceRefresh: boolean,
  compute: () => unknown,
): Promise<void> {
  const epoch = appEpochs.get(id) ?? 0;
  if (forceRefresh) {
    const fresh = await refreshRoute(id, key, epoch, compute);
    writeRendered(res, fresh, "refresh");
    return;
  }
  const entry = routeCache.get(id, key, epoch);
  if (entry) {
    const age = Date.now() - entry.at;
    if (age < cacheMs) {
      writeRendered(res, entry.value, "hit");
      return;
    }
    if (staleMs > 0 && age < cacheMs + staleMs) {
      void refreshRoute(id, key, epoch, compute).catch((error: Error) => {
        process.stderr.write(`[app:${id}] stale refresh failed: ${error.stack ?? error.message}\n`);
      });
      writeRendered(res, entry.value, "stale");
      return;
    }
  }
  const fresh = await refreshRoute(id, key, epoch, compute);
  writeRendered(res, fresh, "miss");
}

function injectRuntime(html: string, id: string): string {
  const tag = `<script src="/a/${id}/__future_app.js"></script>`;
  const head = /<\/head\s*>/i;
  if (head.test(html)) return html.replace(head, `${tag}</head>`);
  return `${tag}${html}`;
}

const RUNTIME_JS = String.raw`(function () {
  var match = location.pathname.match(/^\/a\/([a-z0-9][a-z0-9-]{1,47})\//);
  var id = match ? match[1] : "";
  var key = "future-app:" + id;
  var hash = new URLSearchParams(location.hash.slice(1));
  var token = hash.get("__token") || "";
  if (token) {
    try { sessionStorage.setItem(key, token); } catch (error) {}
  } else {
    try { token = sessionStorage.getItem(key) || ""; } catch (error) {}
  }
  var theme = hash.get("__theme");
  if (theme === "light" || theme === "dark") document.documentElement.setAttribute("data-theme", theme);
  if (hash.has("__token")) {
    hash.delete("__token");
    hash.delete("__theme");
    var rest = hash.toString();
    history.replaceState(null, "", location.pathname + location.search + (rest ? "#" + rest : ""));
  }
  var base = location.pathname.replace(/\/?$/, "/") + "api";
  function withAuth(init) {
    var headers = new Headers((init && init.headers) || {});
    if (token) headers.set("authorization", "Bearer " + token);
    var next = Object.assign({}, init || {});
    next.headers = headers;
    next.credentials = "same-origin";
    return next;
  }
  var original = window.fetch.bind(window);
  var lastUnauthorizedAt = 0;
  function notifyUnauthorized() {
    var now = Date.now();
    if (now - lastUnauthorizedAt < 5000) return;
    lastUnauthorizedAt = now;
    try { window.parent.postMessage({ type: "future-app:unauthorized", id: id }, "*"); } catch (error) {}
  }
  // App code calls fetch("./api/x"), so the check has to resolve the URL the
  // way the browser will: a raw prefix test never matches a relative path.
  function isAppApi(url) {
    if (!url) return false;
    try {
      var target = new URL(url, location.href);
      return target.origin === location.origin && target.pathname.indexOf(base + "/") === 0;
    } catch (error) {
      return false;
    }
  }
  window.fetch = function (input, init) {
    var url = typeof input === "string" ? input : (input && input.url) || "";
    var api = isAppApi(url);
    if (api) init = withAuth(init);
    var pending = original(input, init);
    if (!api) return pending;
    // An expired session answers 401; tell the app so it can mint a fresh
    // token instead of leaving a kept-alive app broken until a manual reload.
    return pending.then(function (response) {
      if (response && response.status === 401) notifyUnauthorized();
      return response;
    });
  };
  var open = window.XMLHttpRequest && window.XMLHttpRequest.prototype.open;
  if (open) {
    window.XMLHttpRequest.prototype.open = function (method, url) {
      this.__futureAppApi = isAppApi(String(url));
      return open.apply(this, arguments);
    };
    var send = window.XMLHttpRequest.prototype.send;
    window.XMLHttpRequest.prototype.send = function () {
      if (this.__futureAppApi && token) this.setRequestHeader("authorization", "Bearer " + token);
      var xhr = this;
      if (xhr.__futureAppApi) xhr.addEventListener("load", function () {
        if (xhr.status === 401) notifyUnauthorized();
      });
      return send.apply(this, arguments);
    };
  }
  var appApi = {
    id: id,
    token: token,
    theme: theme || "",
    // Whether the app has this app on screen. Frames kept alive behind the
    // list or another app stay mounted, so document.hidden is still false;
    // this flag is how a app knows to stop polling until it is shown again.
    active: true,
    api: function (path, init) { return original(base + path, withAuth(init)); }
  };
  // State savers registered by the lifecycle SDK. The desktop flushes them
  // before releasing a hidden iframe, and only discards the page on an
  // explicit acknowledgement. No registered saver means the page is not safe
  // to discard (it may hold unsaved form contents), not "nothing to save".
  var lifecycleHooks = [];
  appApi.registerLifecycle = function (hook) {
    if (!hook || typeof hook.save !== "function") return function () {};
    lifecycleHooks.push(hook);
    var registered = true;
    return function () {
      if (!registered) return;
      registered = false;
      var at = lifecycleHooks.indexOf(hook);
      if (at >= 0) lifecycleHooks.splice(at, 1);
    };
  };
  function flushLifecycle() {
    if (!lifecycleHooks.length) return { registered: false, ok: false };
    var ok = true;
    var hooks = lifecycleHooks.slice();
    for (var i = 0; i < hooks.length; i++) {
      try {
        if (hooks[i].save() !== true) ok = false;
      } catch (error) {
        ok = false;
      }
    }
    return { registered: true, ok: ok };
  }
  window.futureApp = appApi;
  // Legacy alias for apps written before panels were renamed to apps.
  window.futurePanel = appApi;

  // The app's frame is another origin, so keys pressed while it has focus
  // never reach the app's window: Esc while fullscreen, the app shortcut
  // keys (f, left/right, Esc, Enter ...) and any app shortcut all have to be
  // forwarded. The app re-dispatches them as real keydowns and its shortcut
  // dispatcher decides what they mean.
  //
  // A key aimed at something the reader is typing into or operating (a field,
  // a button, a link, a control, the focused element) stays with the page, so
  // the app's own widgets keep their keyboard. Escape is always forwarded.
  function appKeyStaysInPage(event) {
    if (event.key === "Escape" || event.key === "Esc") return false;
    var path = event.composedPath ? event.composedPath() : [event.target];
    for (var i = 0; i < path.length; i++) {
      var node = path[i];
      if (!node || node.nodeType !== 1) continue;
      if (node === document.body || node === document.documentElement) break;
      var tag = node.tagName ? node.tagName.toLowerCase() : "";
      if (tag === "input" || tag === "textarea" || tag === "select" || tag === "button" || tag === "a"
        || tag === "video" || tag === "audio") return true;
      if (node.isContentEditable) return true;
      var editable = node.getAttribute && node.getAttribute("contenteditable");
      if (editable === "" || editable === "true") return true;
      var role = node.getAttribute && node.getAttribute("role");
      if (role && /^(button|link|textbox|searchbox|slider|switch|combobox|menu|menuitem|tab|checkbox|radio)$/.test(role)) return true;
      if (node.hasAttribute && node.hasAttribute("tabindex")) return true;
    }
    return false;
  }
  window.addEventListener("keydown", function (event) {
    if (annotatePopoverOpen) return;
    if (appKeyStaysInPage(event)) return;
    try {
      window.parent.postMessage({
        type: "future-app:key",
        key: event.key,
        code: event.code,
        altKey: event.altKey,
        ctrlKey: event.ctrlKey,
        metaKey: event.metaKey,
        shiftKey: event.shiftKey,
        repeat: event.repeat
      }, "*");
    } catch (error) {}
  }, true);

  // Element annotation mode. The app cannot read this document (another
  // origin), so when its app toolbar asks for "modify", this script runs the
  // picker inside the page. Clicking an element opens a small comment box
  // right beside it, in a shadow root so the app's own CSS cannot touch it;
  // adding a comment posts the selector, element text and comment to the
  // parent, which keeps the collected list below its own composer.
  var annotateOn = false;
  var annotatePopoverOpen = false;
  var annotateHostOrigin = "*";
  var annotateLabels = {};
  var annotateHoverTarget = null;
  var annotatePickTarget = null;
  var annotateShadowHost = null;
  var annotateShadow = null;
  var annotateHoverBox = null;
  var annotatePickBox = null;
  var annotateTag = null;
  var annotatePopover = null;
  var annotatePopInput = null;
  var annotatePopSubmit = null;
  var annotatePopCancel = null;
  var annotatePopSelector = null;
  // The app sends its resolved semantic color tokens so the comment box
  // matches the app's current theme and palette instead of a fixed palette.
  var annotatePaletteVars = {
    surface: "--fp-surface",
    surfaceSubtle: "--fp-surface-subtle",
    ink: "--fp-ink",
    inkMuted: "--fp-ink-muted",
    line: "--fp-line",
    accent: "--fp-accent",
    accentFill: "--fp-accent-fill",
    accentFillHover: "--fp-accent-fill-hover",
    accentFillDisabled: "--fp-accent-fill-disabled",
    focus: "--fp-focus",
    warning: "--fp-warning",
    shadowDialog: "--fp-shadow-dialog",
    font: "--fp-font"
  };
  function annotateApplyPalette(palette) {
    if (!annotateShadowHost || !palette || typeof palette !== "object") return;
    for (var key in annotatePaletteVars) {
      if (!Object.prototype.hasOwnProperty.call(annotatePaletteVars, key)) continue;
      var value = palette[key];
      if (typeof value === "string" && value.trim())
        annotateShadowHost.style.setProperty(annotatePaletteVars[key], value.trim());
    }
  }
  function ensureAnnotateNodes() {
    if (annotateShadowHost) return;
    annotateShadowHost = document.createElement("div");
    annotateShadowHost.setAttribute("data-future-app-overlay", "root");
    annotateShadowHost.style.cssText = "position:fixed;inset:0;z-index:2147483647;pointer-events:none;";
    if (window.futureApp && window.futureApp.theme === "dark")
      annotateShadowHost.className = "theme-dark";
    annotateShadow = annotateShadowHost.attachShadow({ mode: "open" });
    var style = document.createElement("style");
    style.textContent = [
      // Light/dark fallback (the app's default futureos palette). When the
      // app sends its resolved tokens, they arrive as inline --fp-* values on
      // the host and win over both blocks.
      ":host { all: initial; --fp-surface: #ffffff; --fp-surface-subtle: #f1f4f8; --fp-ink: #172033; --fp-ink-muted: #818c9f; --fp-line: #d9dee7; --fp-accent: #2563eb; --fp-accent-fill: #2563eb; --fp-accent-fill-hover: #1d4ed8; --fp-accent-fill-disabled: #bfdbfe; --fp-focus: #93c5fd; --fp-warning: #b45309; --fp-shadow-dialog: 0 24px 60px rgba(15, 23, 42, 0.18); --fp-font: -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif; }",
      ":host(.theme-dark) { --fp-surface: #161b22; --fp-surface-subtle: #1d232c; --fp-ink: #e6ebf2; --fp-ink-muted: #78828f; --fp-line: #2b333d; --fp-accent: #60a5fa; --fp-accent-fill: #2563eb; --fp-accent-fill-hover: #1d4ed8; --fp-accent-fill-disabled: #1e3a5f; --fp-focus: #3b82f6; --fp-warning: #fbbf24; --fp-shadow-dialog: 0 24px 60px rgba(0, 0, 0, 0.55); }",
      ".box, .tag, .pop { box-sizing: border-box; font-family: var(--fp-font); }",
      ".box { position: fixed; pointer-events: none; display: none; border-radius: 4px; }",
      ".hover { border: 1px solid var(--fp-accent); background: color-mix(in srgb, var(--fp-accent) 12%, transparent); z-index: 1; }",
      ".pick { border: 2px solid var(--fp-warning); background: color-mix(in srgb, var(--fp-warning) 10%, transparent); z-index: 2; }",
      ".tag { position: fixed; pointer-events: none; display: none; padding: 2px 6px; border-radius: 4px; background: var(--fp-ink); color: var(--fp-surface); font-size: 11px; line-height: 1.4; white-space: nowrap; max-width: 340px; overflow: hidden; text-overflow: ellipsis; z-index: 3; }",
      ".pop { position: fixed; display: none; width: 340px; max-width: calc(100vw - 16px); padding: 8px; border-radius: 10px; border: 1px solid var(--fp-line); background: var(--fp-surface); color: var(--fp-ink); box-shadow: var(--fp-shadow-dialog); font-size: 12px; line-height: 1.4; pointer-events: auto; z-index: 4; }",
      ".sel { font: 10px/1.4 ui-monospace, SFMono-Regular, Menlo, monospace; color: var(--fp-ink-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; margin-bottom: 6px; }",
      "textarea { display: block; box-sizing: border-box; width: 100%; min-height: 58px; resize: vertical; border: 1px solid var(--fp-line); border-radius: 6px; padding: 6px 8px; font: inherit; color: var(--fp-ink); background: var(--fp-surface); outline: none; }",
      "textarea::placeholder { color: var(--fp-ink-muted); }",
      "textarea:focus { border-color: var(--fp-accent); box-shadow: 0 0 0 2px var(--fp-focus); }",
      ".row { display: flex; justify-content: flex-end; gap: 6px; margin-top: 6px; }",
      "button { border: 1px solid var(--fp-line); background: var(--fp-surface); color: var(--fp-ink); border-radius: 6px; padding: 3px 10px; font: inherit; cursor: pointer; }",
      "button:hover { background: var(--fp-surface-subtle); }",
      "button.primary { background: var(--fp-accent-fill); border-color: var(--fp-accent-fill); color: #ffffff; }",
      "button.primary:hover { background: var(--fp-accent-fill-hover); border-color: var(--fp-accent-fill-hover); }",
      "button.primary:disabled { background: var(--fp-accent-fill-disabled); border-color: var(--fp-accent-fill-disabled); color: var(--fp-accent-fill-hover); opacity: .5; cursor: default; }"
    ].join("\n");
    annotateShadow.appendChild(style);
    annotateHoverBox = document.createElement("div");
    annotateHoverBox.className = "box hover";
    annotateShadow.appendChild(annotateHoverBox);
    annotatePickBox = document.createElement("div");
    annotatePickBox.className = "box pick";
    annotateShadow.appendChild(annotatePickBox);
    annotateTag = document.createElement("div");
    annotateTag.className = "tag";
    annotateShadow.appendChild(annotateTag);
    annotatePopover = document.createElement("div");
    annotatePopover.className = "pop";
    var sel = document.createElement("div");
    sel.className = "sel";
    annotatePopSelector = sel;
    annotatePopover.appendChild(sel);
    annotatePopInput = document.createElement("textarea");
    annotatePopInput.rows = 3;
    annotatePopover.appendChild(annotatePopInput);
    var row = document.createElement("div");
    row.className = "row";
    annotatePopCancel = document.createElement("button");
    annotatePopCancel.type = "button";
    annotatePopSubmit = document.createElement("button");
    annotatePopSubmit.type = "button";
    annotatePopSubmit.className = "primary";
    row.appendChild(annotatePopCancel);
    row.appendChild(annotatePopSubmit);
    annotatePopover.appendChild(row);
    annotateShadow.appendChild(annotatePopover);
    annotatePopInput.addEventListener("input", function () {
      annotatePopSubmit.disabled = !annotatePopInput.value.trim();
    });
    annotatePopInput.addEventListener("keydown", function (event) {
      // The box lives in a shadow root on the page, so the app sees its keys
      // retargeted to the overlay host; its document-level shortcuts (such as
      // a calculator's Backspace) would otherwise cancel the edit. Keep the
      // typing keys inside the comment box.
      event.stopPropagation();
      // Only the Add button submits a comment: Enter stays a newline in the
      // textarea, so a half-written note is never sent by accident.
      if (event.key === "Escape" || event.key === "Esc") {
        event.preventDefault();
        if (event.stopImmediatePropagation) event.stopImmediatePropagation();
        annotateClosePopover();
        return;
      }
    });
    annotatePopInput.addEventListener("keyup", function (event) { event.stopPropagation(); });
    annotatePopSubmit.addEventListener("click", annotateSubmit);
    annotatePopCancel.addEventListener("click", annotateClosePopover);
    document.documentElement.appendChild(annotateShadowHost);
  }
  function annotateCssEscape(value) {
    return String(value).replace(/[^a-zA-Z0-9_-]/g, "\\$&");
  }
  function annotateSelector(el) {
    var parts = [];
    var node = el;
    var depth = 0;
    while (node && node.nodeType === 1 && depth < 4 && node !== document.body && node !== document.documentElement) {
      var piece = node.tagName.toLowerCase();
      if (node.id) {
        parts.unshift(piece + "#" + annotateCssEscape(node.id));
        break;
      }
      var classes = (node.getAttribute("class") || "").trim().split(/\s+/).filter(Boolean).slice(0, 3);
      if (classes.length) {
        piece += "." + classes.map(annotateCssEscape).join(".");
      }
      var parent = node.parentElement;
      if (parent) {
        var sameTag = 0;
        var index = 0;
        for (var i = 0; i < parent.children.length; i += 1) {
          if (parent.children[i].tagName === node.tagName) {
            sameTag += 1;
            if (parent.children[i] === node) index = sameTag;
          }
        }
        if (sameTag > 1) piece += ":nth-of-type(" + index + ")";
      }
      parts.unshift(piece);
      node = parent;
      depth += 1;
    }
    return parts.join(" > ") || el.tagName.toLowerCase();
  }
  function annotateText(el) {
    var text = "";
    try { text = (el.innerText || el.textContent || "").replace(/\s+/g, " ").trim(); } catch (error) {}
    if (!text) text = el.getAttribute("aria-label") || el.getAttribute("title") || "";
    return text.slice(0, 80);
  }
  function annotatePlaceBox(node, target) {
    if (!node) return;
    if (!annotateOn || !target) { node.style.display = "none"; return; }
    var rect = target.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) { node.style.display = "none"; return; }
    node.style.display = "block";
    node.style.left = rect.left + "px";
    node.style.top = rect.top + "px";
    node.style.width = rect.width + "px";
    node.style.height = rect.height + "px";
  }
  function annotatePlacePopover() {
    if (!annotatePopover || !annotatePickTarget) return;
    var rect = annotatePickTarget.getBoundingClientRect();
    annotatePopover.style.visibility = "hidden";
    annotatePopover.style.display = "block";
    var width = annotatePopover.offsetWidth;
    var height = annotatePopover.offsetHeight;
    var left = Math.min(Math.max(8, rect.left), Math.max(8, window.innerWidth - width - 8));
    var top = rect.bottom + 8;
    if (top + height > window.innerHeight - 8) top = rect.top - height - 8;
    if (top < 8) top = 8;
    annotatePopover.style.left = left + "px";
    annotatePopover.style.top = top + "px";
    annotatePopover.style.visibility = "visible";
    if (annotatePopSelector) annotatePopSelector.textContent = annotateSelector(annotatePickTarget);
  }
  function annotateRefresh() {
    if (!annotateOn) {
      // Nothing may stay on screen once annotation mode is off: a stale
      // pick box would read as "this element is still selected".
      if (annotateHoverBox) annotateHoverBox.style.display = "none";
      if (annotatePickBox) annotatePickBox.style.display = "none";
      if (annotateTag) annotateTag.style.display = "none";
      if (annotatePopover) annotatePopover.style.display = "none";
      return;
    }
    if (annotatePopoverOpen && annotatePickTarget) {
      if (annotateHoverBox) annotateHoverBox.style.display = "none";
      annotatePlaceBox(annotatePickBox, annotatePickTarget);
      annotatePlacePopover();
    } else {
      annotatePlaceBox(annotateHoverBox, annotateHoverTarget);
      annotatePlaceBox(annotatePickBox, annotatePickTarget);
      if (annotatePopover) annotatePopover.style.display = "none";
    }
    if (annotateTag && annotatePickTarget) {
      var rect = annotatePickTarget.getBoundingClientRect();
      annotateTag.textContent = annotateSelector(annotatePickTarget);
      annotateTag.style.display = "block";
      annotateTag.style.left = Math.max(4, rect.left) + "px";
      annotateTag.style.top = Math.max(4, rect.top - 22) + "px";
    } else if (annotateTag) {
      annotateTag.style.display = "none";
    }
  }
  function annotateInOverlay(event) {
    var path = event.composedPath ? event.composedPath() : [];
    return annotateShadowHost ? path.indexOf(annotateShadowHost) >= 0 || event.target === annotateShadowHost : false;
  }
  function annotateMove(event) {
    if (!annotateOn || annotatePopoverOpen) return;
    if (annotateInOverlay(event)) return;
    var el = event.target;
    if (!el || el.nodeType !== 1) return;
    if (el === annotateHoverTarget) return;
    annotateHoverTarget = el;
    annotateRefresh();
  }
  function annotateLeave() {
    annotateHoverTarget = null;
    if (annotateHoverBox) annotateHoverBox.style.display = "none";
  }
  function annotateOpenPopover(el) {
    ensureAnnotateNodes();
    annotatePickTarget = el;
    annotatePopoverOpen = true;
    annotateHoverTarget = null;
    if (annotateHoverBox) annotateHoverBox.style.display = "none";
    annotatePopInput.value = "";
    annotatePopSubmit.disabled = true;
    annotatePopInput.placeholder = annotateLabels.placeholder || "Describe the change for this element";
    annotatePopSubmit.textContent = annotateLabels.add || "Add";
    annotatePopCancel.textContent = annotateLabels.cancel || "Cancel";
    annotateRefresh();
    try { annotatePopInput.focus(); } catch (error) {}
  }
  function annotateClosePopover() {
    annotatePopoverOpen = false;
    if (annotatePopover) annotatePopover.style.display = "none";
    annotatePickTarget = null;
    if (annotateTag) annotateTag.style.display = "none";
    if (annotatePickBox) annotatePickBox.style.display = "none";
    if (annotateHoverBox) annotateHoverBox.style.display = "none";
  }
  function annotateSubmit() {
    if (!annotatePopoverOpen || !annotatePickTarget) return;
    var comment = (annotatePopInput.value || "").trim();
    if (!comment) return;
    var selector = annotateSelector(annotatePickTarget);
    var text = annotateText(annotatePickTarget);
    window.parent.postMessage({
      type: "future-app:comment",
      selector: selector,
      text: text,
      comment: comment
    }, annotateHostOrigin);
    annotateClosePopover();
  }
  function annotateClick(event) {
    if (!annotateOn) return;
    if (annotateInOverlay(event)) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.stopImmediatePropagation) event.stopImmediatePropagation();
    var el = event.target;
    if (!el || el.nodeType !== 1) return;
    annotateOpenPopover(el);
  }
  function annotateKeydown(event) {
    if (event.key !== "Escape" && event.key !== "Esc") return;
    if (!annotatePopoverOpen) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.stopImmediatePropagation) event.stopImmediatePropagation();
    annotateClosePopover();
  }
  function annotateScroll() {
    if (annotateOn) annotateRefresh();
  }
  function setAnnotate(enabled) {
    ensureAnnotateNodes();
    if (annotateOn === enabled) {
      if (enabled) annotateRefresh();
      return;
    }
    annotateOn = enabled;
    if (enabled) {
      document.addEventListener("mousemove", annotateMove, true);
      document.addEventListener("click", annotateClick, true);
      document.addEventListener("mouseleave", annotateLeave, true);
      document.addEventListener("keydown", annotateKeydown, true);
      window.addEventListener("scroll", annotateScroll, true);
      window.addEventListener("resize", annotateScroll, true);
      document.documentElement.style.cursor = "crosshair";
    } else {
      document.removeEventListener("mousemove", annotateMove, true);
      document.removeEventListener("click", annotateClick, true);
      document.removeEventListener("mouseleave", annotateLeave, true);
      document.removeEventListener("keydown", annotateKeydown, true);
      window.removeEventListener("scroll", annotateScroll, true);
      window.removeEventListener("resize", annotateScroll, true);
      document.documentElement.style.cursor = "";
      annotateHoverTarget = null;
      annotateClosePopover();
    }
  }
  window.addEventListener("message", function (event) {
    if (event.source !== window.parent) return;
    var data = event.data || {};
    if (data.type === "future-app:annotate") {
      annotateHostOrigin = event.origin && event.origin !== "null" ? event.origin : "*";
      ensureAnnotateNodes();
      annotateApplyPalette(data.palette);
      if (data.labels && typeof data.labels === "object") annotateLabels = data.labels;
      setAnnotate(Boolean(data.enabled));
    } else if (data.type === "future-app:clear-selection") {
      annotateClosePopover();
    } else if (data.type === "future-app:theme") {
      var nextTheme = data.theme === "light" || data.theme === "dark" ? data.theme : "";
      if (nextTheme) {
        document.documentElement.setAttribute("data-theme", nextTheme);
        if (annotateShadowHost) annotateShadowHost.className = nextTheme === "dark" ? "theme-dark" : "";
      }
      if (window.futureApp) window.futureApp.theme = nextTheme;
      try { window.dispatchEvent(new CustomEvent("futureapp:themechange", { detail: { theme: nextTheme } })); } catch (error) {}
      try { window.dispatchEvent(new CustomEvent("futurepanel:themechange", { detail: { theme: nextTheme } })); } catch (error) {}
    } else if (data.type === "future-app:visibility") {
      var active = data.active !== false;
      if (window.futureApp) window.futureApp.active = active;
      try { window.dispatchEvent(new CustomEvent("futureapp:visibilitychange", { detail: { active: active } })); } catch (error) {}
      try { window.dispatchEvent(new CustomEvent("futurepanel:visibilitychange", { detail: { active: active } })); } catch (error) {}
    } else if (data.type === "future-app:flush-state") {
      var flushed = flushLifecycle();
      try {
        window.parent.postMessage({
          type: "future-app:state",
          requestId: typeof data.requestId === "number" ? data.requestId : null,
          registered: flushed.registered,
          ok: flushed.ok
        }, "*");
      } catch (error) {}
    } else if (data.type === "future-app:token") {
      if (typeof data.token === "string" && data.token) {
        token = data.token;
        try { sessionStorage.setItem(key, token); } catch (error) {}
        if (window.futureApp) window.futureApp.token = token;
      }
    }
  });
  if (!token) document.documentElement.setAttribute("data-app-auth", "missing");
  // End-to-end timing for the desktop and performance tooling: announce after
  // two animation frames once the load event has fired. The browser's own
  // navigation and paint timings travel with it so "clicked to painted" is not
  // confused with the backend HTTP benchmark.
  function announcePainted() {
    var frames = window.requestAnimationFrame
      ? function (fn) { return window.requestAnimationFrame(fn); }
      : function (fn) { return setTimeout(fn, 16); };
    frames(function () {
      frames(function () {
        setTimeout(function () {
          var nav = null;
          var fcp = null;
          try {
            if (typeof performance !== "undefined" && performance.getEntriesByType) {
              nav = (performance.getEntriesByType("navigation") || [])[0] || null;
              var paints = performance.getEntriesByType("paint") || [];
              for (var i = 0; i < paints.length; i++) {
                if (paints[i].name === "first-contentful-paint") fcp = paints[i].startTime;
              }
            }
          } catch (error) {}
          var round = function (value) { return typeof value === "number" && isFinite(value) ? Math.round(value * 10) / 10 : null; };
          var now = typeof performance !== "undefined" && performance.now ? performance.now() : 0;
          try {
            window.parent.postMessage({
              type: "future-app:painted",
              id: id,
              at: round(now),
              responseStart: nav ? round(nav.responseStart) : null,
              domInteractive: nav ? round(nav.domInteractive) : null,
              domContentLoaded: nav ? round(nav.domContentLoadedEventEnd) : null,
              loadEventEnd: nav ? round(nav.loadEventEnd) : null,
              firstContentfulPaint: round(fcp)
            }, "*");
          } catch (error) {}
        }, 0);
      });
    });
  }
  if (document.readyState === "complete") announcePainted();
  else window.addEventListener("load", announcePainted);
})();`;

const RUNTIME_JS_BUFFER = Buffer.from(RUNTIME_JS);
const RUNTIME_JS_ETAG = `W/"${createHash("sha1").update(RUNTIME_JS_BUFFER).digest("base64url").slice(0, 16)}"`;


async function replaceAsync(text: string, pattern: RegExp, replacer: (...match: string[]) => Promise<string>): Promise<string> {
  const matches = Array.from(text.matchAll(pattern));
  if (matches.length === 0) return text;
  // The replacer also receives its match index: replacements finish in
  // readFile completion order, so anything a replacer parks outside the
  // returned string (like deferred scripts) needs the document position.
  const replacements = await Promise.all(matches.map((match, index) => replacer(...(match as unknown as string[]), String(index))));
  let out = "";
  let last = 0;
  matches.forEach((match, index) => {
    const start = match.index ?? 0;
    out += text.slice(last, start) + replacements[index];
    last = start + match[0].length;
  });
  return out + text.slice(last);
}

function assetFile(appDir: string, raw: string, baseDir?: string, sharedDir?: string): string | null {
  const value = raw.trim();
  if (!value || /^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i.test(value)) return null;
  let clean = value.split("#")[0].split("?")[0];
  try { clean = decodeURIComponent(clean); } catch { return null; }
  if (!clean) return null;
  const cleanRel = clean.replace(/^\/+/, "");
  if (sharedDir && cleanRel.startsWith("_shared/")) {
    const root = resolve(sharedDir);
    const abs = resolve(root, cleanRel.slice("_shared/".length));
    if (abs !== root && !abs.startsWith(root + sep)) return null;
    return abs;
  }
  const base = baseDir ? resolve(appDir, baseDir) : resolve(appDir);
  const abs = resolve(base, cleanRel);
  const root = resolve(appDir);
  if (abs !== root && !abs.startsWith(root + sep)) return null;
  return abs;
}

async function readRemoteBundleStat(
  file: string,
  deps?: RemoteBundleDependency[],
): Promise<{ mtimeMs: number; size: number } | null> {
  const info = await stat(file).catch(() => null);
  if (!info || !info.isFile()) {
    if (deps) deps.push({ path: file, mtimeMs: -1, size: -1 });
    return null;
  }
  if (deps) deps.push({ path: file, mtimeMs: info.mtimeMs, size: info.size });
  return { mtimeMs: info.mtimeMs, size: info.size };
}

async function assetDataUrl(file: string, deps?: RemoteBundleDependency[]): Promise<string | null> {
  const info = await readRemoteBundleStat(file, deps);
  if (!info || info.size > 8 * 1024 * 1024) return null;
  try {
    const bytes = await readFile(file);
    const type = MIME[extname(file).toLowerCase()] ?? "application/octet-stream";
    return `data:${type};base64,${bytes.toString("base64")}`;
  } catch {
    return null;
  }
}

async function inlineCss(
  css: string,
  cssDir: string,
  appDir: string,
  sharedDir: string | undefined,
  deps: RemoteBundleDependency[],
): Promise<string> {
  return replaceAsync(css, /url\(\s*(['"]?)([^)'"]+)\1\s*\)/gi, async (_full, _quote, raw) => {
    const file = assetFile(appDir, raw, cssDir, sharedDir);
    if (!file) return `url(${raw})`;
    const data = await assetDataUrl(file, deps);
    return data ? `url("${data}")` : `url(${raw})`;
  });
}

function remoteBundleCacheKey(id: string, theme: string): string {
  return `${id}\0${theme}`;
}

function uniqueRemoteBundleDependencies(dependencies: RemoteBundleDependency[]): RemoteBundleDependency[] {
  const unique = new Map<string, RemoteBundleDependency>();
  for (const dep of dependencies) unique.set(dep.path, dep);
  return Array.from(unique.values());
}

function remoteBundleDependencyFingerprint(
  manifest: AppManifest,
  dependencies: RemoteBundleDependency[],
): string {
  const sorted = dependencies.slice().sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  const parts = [`manifest:${JSON.stringify(manifest)}`];
  for (const dep of sorted) parts.push(`${dep.path}\0${dep.mtimeMs}\0${dep.size}`);
  return createHash("sha1").update(parts.join("\n")).digest("hex");
}

async function remoteBundleCacheEntryFresh(entry: RemoteBundleCacheEntry, manifest: AppManifest): Promise<boolean> {
  if (JSON.stringify(manifest) !== entry.manifestSignature) return false;
  const infos = await Promise.all(entry.dependencies.map((dep) => stat(dep.path).catch(() => null)));
  const fresh: RemoteBundleDependency[] = [];
  for (let index = 0; index < entry.dependencies.length; index += 1) {
    const dep = entry.dependencies[index];
    const info = infos[index];
    if (!info || !info.isFile()) {
      if (dep.mtimeMs !== -1 || dep.size !== -1) return false;
      fresh.push({ path: dep.path, mtimeMs: -1, size: -1 });
    } else {
      if (dep.mtimeMs === -1 || dep.size === -1) return false;
      if (info.mtimeMs !== dep.mtimeMs || info.size !== dep.size) return false;
      fresh.push({ path: dep.path, mtimeMs: info.mtimeMs, size: info.size });
    }
  }
  return remoteBundleDependencyFingerprint(manifest, fresh) === entry.fingerprint;
}

function removeRemoteBundleCacheEntry(key: string): void {
  const entry = remoteBundleCache.get(key);
  if (!entry) return;
  remoteBundleCache.delete(key);
  remoteBundleCacheBytes = Math.max(0, remoteBundleCacheBytes - entry.bytes);
}

function clearRemoteBundleCacheForApp(id: string): void {
  const prefix = `${id}\0`;
  for (const key of Array.from(remoteBundleCache.keys())) {
    if (key.startsWith(prefix)) removeRemoteBundleCacheEntry(key);
  }
  for (const key of Array.from(remoteBundleFlights.keys())) {
    if (key.startsWith(prefix)) remoteBundleFlights.delete(key);
  }
}

function storeRemoteBundleCacheEntry(key: string, entry: RemoteBundleCacheEntry): void {
  removeRemoteBundleCacheEntry(key);
  if (entry.bytes > MAX_REMOTE_BUNDLE_CACHE_BYTES) return;
  remoteBundleCache.set(key, entry);
  remoteBundleCacheBytes += entry.bytes;
  while (
    remoteBundleCache.size > MAX_REMOTE_BUNDLE_CACHE_ENTRIES ||
    remoteBundleCacheBytes > MAX_REMOTE_BUNDLE_CACHE_BYTES
  ) {
    const oldest = remoteBundleCache.keys().next().value as string | undefined;
    if (!oldest) break;
    removeRemoteBundleCacheEntry(oldest);
    remoteBundleCacheStats.evictions += 1;
  }
}

function injectRemoteBundleToken(template: string, token: string): string {
  const escaped = JSON.stringify(token).slice(1, -1).replace(/</g, "\\u003c");
  return template.replace(REMOTE_BUNDLE_TOKEN_PLACEHOLDER, () => escaped);
}

function remoteBundleCacheSnapshot(): Record<string, number> {
  return {
    entries: remoteBundleCache.size,
    bytes: remoteBundleCacheBytes,
    maxEntries: MAX_REMOTE_BUNDLE_CACHE_ENTRIES,
    maxBytes: MAX_REMOTE_BUNDLE_CACHE_BYTES,
    hits: remoteBundleCacheStats.hits,
    misses: remoteBundleCacheStats.misses,
    builds: remoteBundleCacheStats.builds,
    evictions: remoteBundleCacheStats.evictions,
  };
}

function validRemoteResourcePath(path: string): boolean {
  if (!path || path.startsWith("/") || path.includes("\\") || path.includes("\0")) return false;
  const segments = path.split("/");
  if (segments.some(segment =>
    segment === "" ||
    segment === "." ||
    segment === ".." ||
    segment.startsWith(".") ||
    segment === "app.json" ||
    segment === "api" ||
    segment === "data" ||
    /^server\.(ts|js|mjs|cjs)$/.test(segment),
  )) return false;
  return true;
}

function remoteResourceLogicalPath(file: string, appDir: string, sharedDir: string): string | null {
  const abs = resolve(file);
  const appRoot = resolve(appDir);
  const sharedRoot = resolve(sharedDir);
  let relative: string | null = null;
  if (abs.startsWith(appRoot + sep)) relative = abs.slice(appRoot.length + 1);
  else if (abs.startsWith(sharedRoot + sep)) relative = `_shared/${abs.slice(sharedRoot.length + 1)}`;
  if (relative === null) return null;
  const logical = relative.split(sep).join("/");
  return validRemoteResourcePath(logical) ? logical : null;
}

function remoteResourceRevision(manifest: AppManifest, descriptors: RemoteResourceDescriptor[]): string {
  const parts = [`manifest:${JSON.stringify(manifest)}`];
  for (const descriptor of descriptors) {
    parts.push(`${descriptor.path}\0${descriptor.hash}\0${descriptor.size}`);
  }
  return createHash("sha256").update(parts.join("\n")).digest("hex");
}

async function remoteResourceCacheEntryFresh(entry: RemoteResourceCacheEntry, manifest: AppManifest): Promise<boolean> {
  if (JSON.stringify(manifest) !== entry.manifestSignature) return false;
  const infos = await Promise.all(entry.dependencies.map((dep) => stat(dep.path).catch(() => null)));
  const fresh: RemoteBundleDependency[] = [];
  for (let index = 0; index < entry.dependencies.length; index += 1) {
    const dep = entry.dependencies[index];
    const info = infos[index];
    if (!info || !info.isFile()) {
      if (dep.mtimeMs !== -1 || dep.size !== -1) return false;
      fresh.push({ path: dep.path, mtimeMs: -1, size: -1 });
    } else {
      if (dep.mtimeMs === -1 || dep.size === -1) return false;
      if (info.mtimeMs !== dep.mtimeMs || info.size !== dep.size) return false;
      fresh.push({ path: dep.path, mtimeMs: info.mtimeMs, size: info.size });
    }
  }
  return remoteBundleDependencyFingerprint(manifest, fresh) === entry.fingerprint;
}

function removeRemoteResourceCacheEntry(id: string): void {
  const entry = remoteResourceCache.get(id);
  if (!entry) return;
  remoteResourceCache.delete(id);
  remoteResourceCacheBytes = Math.max(0, remoteResourceCacheBytes - entry.bytes);
}

function clearRemoteResourceCacheForApp(id: string): void {
  removeRemoteResourceCacheEntry(id);
  remoteResourceFlights.delete(id);
}

function storeRemoteResourceCacheEntry(id: string, entry: RemoteResourceCacheEntry): void {
  removeRemoteResourceCacheEntry(id);
  if (entry.bytes > MAX_REMOTE_RESOURCE_CACHE_BYTES) return;
  remoteResourceCache.set(id, entry);
  remoteResourceCacheBytes += entry.bytes;
  while (
    remoteResourceCache.size > MAX_REMOTE_RESOURCE_CACHE_ENTRIES ||
    remoteResourceCacheBytes > MAX_REMOTE_RESOURCE_CACHE_BYTES
  ) {
    const oldest = remoteResourceCache.keys().next().value as string | undefined;
    if (!oldest) break;
    removeRemoteResourceCacheEntry(oldest);
    remoteResourceCacheStats.evictions += 1;
  }
}

function remoteResourceCacheSnapshot(): Record<string, number> {
  return {
    entries: remoteResourceCache.size,
    bytes: remoteResourceCacheBytes,
    maxEntries: MAX_REMOTE_RESOURCE_CACHE_ENTRIES,
    maxBytes: MAX_REMOTE_RESOURCE_CACHE_BYTES,
    hits: remoteResourceCacheStats.hits,
    misses: remoteResourceCacheStats.misses,
    builds: remoteResourceCacheStats.builds,
    evictions: remoteResourceCacheStats.evictions,
  };
}

function remoteBridgeScript(appId: string, token: string, theme: string): string {
  const config = JSON.stringify({ appId, token, theme }).replace(/</g, "\\u003c");
  return String.raw`(function () {
  var config = ` + config + String.raw`;
  var appId = config.appId;
  var token = config.token || "";
  var theme = config.theme || "";
  var virtualBase = "http://future-app.local/a/" + appId + "/";
  var nativeFetch = window.fetch.bind(window);
  var pending = {};
  var nextId = 0;
  var lastUnauthorizedAt = 0;
  function bytesToBase64(bytes) {
    var bin = "";
    for (var i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
    return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }
  function base64ToBytes(value) {
    var normalized = String(value || "").replace(/-/g, "+").replace(/_/g, "/");
    while (normalized.length % 4 !== 0) normalized += "=";
    var bin = atob(normalized);
    var out = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
    return out;
  }
  function postToHost(message) {
    if (window.ReactNativeWebView && window.ReactNativeWebView.postMessage) {
      window.ReactNativeWebView.postMessage(JSON.stringify(message));
    } else {
      window.parent.postMessage(message, "*");
    }
  }
  function notifyUnauthorized() {
    var now = Date.now();
    if (now - lastUnauthorizedAt < 5000) return;
    lastUnauthorizedAt = now;
    postToHost({ type: "future-app:unauthorized", id: appId });
  }
  function settle(id, response) {
    var entry = pending[id];
    if (!entry) return;
    delete pending[id];
    entry.resolve(response);
  }
  function reject(id, message) {
    var entry = pending[id];
    if (!entry) return;
    delete pending[id];
    entry.reject(new Error(message || "app request failed"));
  }
  function remoteRequest(request) {
    return new Promise(function (resolve, rejectFn) {
      nextId += 1;
      var id = String(nextId);
      pending[id] = { resolve: resolve, reject: rejectFn };
      postToHost({ type: "future-remote-app:request", requestId: id, request: request });
    });
  }
  function localPath(url) {
    if (!url) return null;
    var value = String(url);
    if (value.indexOf("blob:") === 0 || value.indexOf("data:") === 0) return null;
    var pathname = null;
    var search = "";
    if (value.indexOf("http://") === 0 || value.indexOf("https://") === 0) {
      var parsed = new URL(value);
      if (parsed.origin !== "http://future-app.local" && parsed.pathname.indexOf("/a/" + appId + "/") !== 0) return null;
      pathname = parsed.pathname;
      search = parsed.search;
    } else {
      try {
        var target = new URL(value, virtualBase);
        if (target.origin !== "http://future-app.local") return null;
        pathname = target.pathname;
        search = target.search;
      } catch (error) {
        return null;
      }
    }
    var prefix = "/a/" + appId;
    if (pathname.indexOf(prefix + "/") !== 0) return null;
    return pathname.slice(prefix.length) + search;
  }
  function collectHeaders(raw) {
    var out = {};
    if (!raw) return out;
    if (typeof raw.forEach === "function") {
      raw.forEach(function (value, key) { out[key] = value; });
    } else if (Array.isArray(raw)) {
      raw.forEach(function (pair) { out[pair[0]] = pair[1]; });
    } else {
      Object.keys(raw).forEach(function (key) { out[key] = raw[key]; });
    }
    return out;
  }
  function bridgeFetch(input, init) {
    var url = typeof input === "string" ? input : (input && input.url) || String(input || "");
    var path = localPath(url);
    if (path === null) return nativeFetch(input, init);
    var options = init || {};
    var method = (options.method || (input && input.method) || "GET").toUpperCase();
    var headers = collectHeaders(options.headers || (input && input.headers));
    var body = options.body;
    var bodyPromise;
    if (body === undefined || body === null) {
      bodyPromise = Promise.resolve(null);
    } else if (typeof body === "string") {
      bodyPromise = Promise.resolve(bytesToBase64(new TextEncoder().encode(body)));
    } else if (body instanceof Uint8Array) {
      bodyPromise = Promise.resolve(bytesToBase64(body));
    } else if (body instanceof ArrayBuffer) {
      bodyPromise = Promise.resolve(bytesToBase64(new Uint8Array(body)));
    } else {
      bodyPromise = Promise.resolve().then(function () { return new Response(body).arrayBuffer(); }).then(function (buffer) {
        return bytesToBase64(new Uint8Array(buffer));
      });
    }
    return bodyPromise.then(function (encoded) {
      var request = { method: method, path: path, headers: headers };
      if (encoded !== null) request.body = encoded;
      return remoteRequest(request).then(function (response) {
        var status = response && response.status ? response.status : 200;
        var responseHeaders = new Headers();
        var rawHeaders = (response && response.headers) || {};
        Object.keys(rawHeaders).forEach(function (key) { responseHeaders.set(key, rawHeaders[key]); });
        var bytes = base64ToBytes((response && response.body) || "");
        var payload = status === 204 || status === 304 ? null : bytes;
        var result = new Response(payload, { status: status, headers: responseHeaders });
        if (status === 401) notifyUnauthorized();
        return result;
      });
    });
  }
  window.fetch = bridgeFetch;

  function BridgeXHR() {
    this.readyState = 0;
    this.status = 0;
    this.statusText = "";
    this.responseText = "";
    this.response = "";
    this.responseType = "";
    this._headers = {};
    this._listeners = {};
  }
  BridgeXHR.prototype.open = function (method, url) {
    this._method = method;
    this._url = url;
    this.readyState = 1;
  };
  BridgeXHR.prototype.setRequestHeader = function (key, value) {
    this._headers[key] = value;
  };
  BridgeXHR.prototype.addEventListener = function (type, listener) {
    this._listeners[type] = this._listeners[type] || [];
    this._listeners[type].push(listener);
  };
  BridgeXHR.prototype.removeEventListener = function (type, listener) {
    var list = this._listeners[type] || [];
    this._listeners[type] = list.filter(function (item) { return item !== listener; });
  };
  BridgeXHR.prototype.getResponseHeader = function (key) {
    if (!this._responseHeaders) return null;
    var found = null;
    this._responseHeaders.forEach(function (value, name) {
      if (name.toLowerCase() === String(key).toLowerCase()) found = value;
    });
    return found;
  };
  BridgeXHR.prototype.getAllResponseHeaders = function () {
    var lines = [];
    if (this._responseHeaders) {
      this._responseHeaders.forEach(function (value, name) { lines.push(name + ": " + value); });
    }
    return lines.join("\r\n");
  };
  BridgeXHR.prototype.abort = function () {};
  BridgeXHR.prototype.send = function (body) {
    var self = this;
    var init = { method: this._method || "GET", headers: this._headers };
    if (body !== undefined && body !== null) init.body = body;
    bridgeFetch(this._url, init).then(function (response) {
      self.status = response.status;
      self.statusText = response.statusText;
      self._responseHeaders = response.headers;
      return response.text().then(function (text) {
        self.responseText = text;
        self.response = self.responseType === "json" ? (function () {
          try { return JSON.parse(text); } catch (error) { return null; }
        })() : text;
        self.readyState = 4;
        (self._listeners.load || []).forEach(function (listener) { listener.call(self, { target: self }); });
        if (typeof self.onload === "function") self.onload({ target: self });
        (self._listeners.loadend || []).forEach(function (listener) { listener.call(self, { target: self }); });
      });
    }).catch(function (error) {
      self.readyState = 4;
      (self._listeners.error || []).forEach(function (listener) { listener.call(self, { target: self, error: error }); });
      if (typeof self.onerror === "function") self.onerror({ target: self, error: error });
    });
  };
  window.XMLHttpRequest = BridgeXHR;

  function applyTheme(next) {
    var value = next === "light" || next === "dark" ? next : "";
    if (value) {
      document.documentElement.setAttribute("data-theme", value);
      theme = value;
      if (annotateShadowHost) annotateShadowHost.className = value === "dark" ? "theme-dark" : "";
      if (window.futureApp) window.futureApp.theme = value;
    }
    try { window.dispatchEvent(new CustomEvent("futureapp:themechange", { detail: { theme: value } })); } catch (error) {}
    try { window.dispatchEvent(new CustomEvent("futurepanel:themechange", { detail: { theme: value } })); } catch (error) {}
  }
  function applyVisibility(active) {
    if (window.futureApp) window.futureApp.active = active;
    try { window.dispatchEvent(new CustomEvent("futureapp:visibilitychange", { detail: { active: active } })); } catch (error) {}
    try { window.dispatchEvent(new CustomEvent("futurepanel:visibilitychange", { detail: { active: active } })); } catch (error) {}
  }
  function applyToken(next) {
    if (typeof next === "string" && next) {
      token = next;
      if (window.futureApp) window.futureApp.token = token;
    }
  }
  var annotateOn = false;
  var annotatePopoverOpen = false;
  var annotateLabels = {};
  var annotatePickTarget = null;
  var annotateShadowHost = null;
  var annotateShadow = null;
  var annotatePickBox = null;
  var annotateTag = null;
  var annotatePopover = null;
  var annotatePopInput = null;
  var annotatePopSubmit = null;
  var annotatePopCancel = null;
  var annotatePopSelector = null;
  var annotatePaletteVars = {
    surface: "--fp-surface", surfaceSubtle: "--fp-surface-subtle", ink: "--fp-ink",
    inkMuted: "--fp-ink-muted", line: "--fp-line", accent: "--fp-accent",
    accentFill: "--fp-accent-fill", accentFillHover: "--fp-accent-fill-hover",
    accentFillDisabled: "--fp-accent-fill-disabled", focus: "--fp-focus", warning: "--fp-warning",
    shadowDialog: "--fp-shadow-dialog", font: "--fp-font"
  };
  function annotateApplyPalette(palette) {
    if (!annotateShadowHost || !palette || typeof palette !== "object") return;
    for (var key in annotatePaletteVars) {
      if (!Object.prototype.hasOwnProperty.call(annotatePaletteVars, key)) continue;
      var value = palette[key];
      if (typeof value === "string" && value.trim())
        annotateShadowHost.style.setProperty(annotatePaletteVars[key], value.trim());
    }
  }
  function ensureAnnotateNodes() {
    if (annotateShadowHost) return;
    annotateShadowHost = document.createElement("div");
    annotateShadowHost.setAttribute("data-future-app-overlay", "root");
    annotateShadowHost.style.cssText = "position:fixed;inset:0;z-index:2147483647;pointer-events:none;";
    if (theme === "dark") annotateShadowHost.className = "theme-dark";
    annotateShadow = annotateShadowHost.attachShadow({ mode: "open" });
    var style = document.createElement("style");
    style.textContent = [
      ":host { all: initial; --fp-surface: #ffffff; --fp-surface-subtle: #f1f4f8; --fp-ink: #172033; --fp-ink-muted: #818c9f; --fp-line: #d9dee7; --fp-accent: #2563eb; --fp-accent-fill: #2563eb; --fp-accent-fill-hover: #1d4ed8; --fp-accent-fill-disabled: #bfdbfe; --fp-focus: #93c5fd; --fp-warning: #b45309; --fp-shadow-dialog: 0 24px 60px rgba(15, 23, 42, 0.18); --fp-font: -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif; }",
      ":host(.theme-dark) { --fp-surface: #161b22; --fp-surface-subtle: #1d232c; --fp-ink: #e6ebf2; --fp-ink-muted: #78828f; --fp-line: #2b333d; --fp-accent: #60a5fa; --fp-accent-fill: #2563eb; --fp-accent-fill-hover: #1d4ed8; --fp-accent-fill-disabled: #1e3a5f; --fp-focus: #3b82f6; --fp-warning: #fbbf24; --fp-shadow-dialog: 0 24px 60px rgba(0, 0, 0, 0.55); }",
      ".box, .tag, .pop { box-sizing: border-box; font-family: var(--fp-font); }",
      ".box { position: fixed; pointer-events: none; display: none; border-radius: 4px; }",
      ".pick { border: 2px solid var(--fp-warning); background: color-mix(in srgb, var(--fp-warning) 10%, transparent); z-index: 2; }",
      ".tag { position: fixed; pointer-events: none; display: none; padding: 2px 6px; border-radius: 4px; background: var(--fp-ink); color: var(--fp-surface); font-size: 11px; line-height: 1.4; white-space: nowrap; max-width: 340px; overflow: hidden; text-overflow: ellipsis; z-index: 3; }",
      ".pop { position: fixed; display: none; width: 340px; max-width: calc(100vw - 16px); padding: 8px; border-radius: 10px; border: 1px solid var(--fp-line); background: var(--fp-surface); color: var(--fp-ink); box-shadow: var(--fp-shadow-dialog); font-size: 12px; line-height: 1.4; pointer-events: auto; z-index: 4; }",
      ".sel { font: 10px/1.4 ui-monospace, SFMono-Regular, Menlo, monospace; color: var(--fp-ink-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; margin-bottom: 6px; }",
      "textarea { display: block; box-sizing: border-box; width: 100%; min-height: 58px; resize: vertical; border: 1px solid var(--fp-line); border-radius: 6px; padding: 6px 8px; font: inherit; color: var(--fp-ink); background: var(--fp-surface); outline: none; }",
      "textarea::placeholder { color: var(--fp-ink-muted); }",
      "textarea:focus { border-color: var(--fp-accent); box-shadow: 0 0 0 2px var(--fp-focus); }",
      ".row { display: flex; justify-content: flex-end; gap: 6px; margin-top: 6px; }",
      "button { border: 1px solid var(--fp-line); background: var(--fp-surface); color: var(--fp-ink); border-radius: 6px; padding: 3px 10px; font: inherit; cursor: pointer; }",
      "button.primary { background: var(--fp-accent-fill); border-color: var(--fp-accent-fill); color: #ffffff; }",
      "button.primary:disabled { opacity: .5; cursor: default; }"
    ].join("\n");
    annotateShadow.appendChild(style);
    annotatePickBox = document.createElement("div");
    annotatePickBox.className = "box pick";
    annotateShadow.appendChild(annotatePickBox);
    annotateTag = document.createElement("div");
    annotateTag.className = "tag";
    annotateShadow.appendChild(annotateTag);
    annotatePopover = document.createElement("div");
    annotatePopover.className = "pop";
    var sel = document.createElement("div");
    sel.className = "sel";
    annotatePopSelector = sel;
    annotatePopover.appendChild(sel);
    annotatePopInput = document.createElement("textarea");
    annotatePopInput.rows = 3;
    annotatePopover.appendChild(annotatePopInput);
    var row = document.createElement("div");
    row.className = "row";
    annotatePopCancel = document.createElement("button");
    annotatePopCancel.type = "button";
    annotatePopSubmit = document.createElement("button");
    annotatePopSubmit.type = "button";
    annotatePopSubmit.className = "primary";
    row.appendChild(annotatePopCancel);
    row.appendChild(annotatePopSubmit);
    annotatePopover.appendChild(row);
    annotateShadow.appendChild(annotatePopover);
    annotatePopInput.addEventListener("input", function () {
      annotatePopSubmit.disabled = !annotatePopInput.value.trim();
    });
    annotatePopInput.addEventListener("keydown", function (event) {
      // Keep typing keys in the shadow-root comment box away from the app's
      // own document-level shortcuts.
      event.stopPropagation();
      if (event.key === "Escape" || event.key === "Esc") {
        event.preventDefault();
        annotateClosePopover();
      }
    });
    annotatePopInput.addEventListener("keyup", function (event) { event.stopPropagation(); });
    annotatePopSubmit.addEventListener("click", annotateSubmit);
    annotatePopCancel.addEventListener("click", annotateClosePopover);
    document.documentElement.appendChild(annotateShadowHost);
  }
  function annotateCssEscape(value) {
    return String(value).replace(/[^a-zA-Z0-9_-]/g, "\\$&");
  }
  function annotateSelector(el) {
    var parts = [];
    var node = el;
    var depth = 0;
    while (node && node.nodeType === 1 && depth < 4 && node !== document.body && node !== document.documentElement) {
      var piece = node.tagName.toLowerCase();
      if (node.id) {
        parts.unshift(piece + "#" + annotateCssEscape(node.id));
        break;
      }
      var classes = (node.getAttribute("class") || "").trim().split(/\s+/).filter(Boolean).slice(0, 3);
      if (classes.length) piece += "." + classes.map(annotateCssEscape).join(".");
      var parent = node.parentElement;
      if (parent) {
        var sameTag = 0;
        var index = 0;
        for (var i = 0; i < parent.children.length; i += 1) {
          if (parent.children[i].tagName === node.tagName) {
            sameTag += 1;
            if (parent.children[i] === node) index = sameTag;
          }
        }
        if (sameTag > 1) piece += ":nth-of-type(" + index + ")";
      }
      parts.unshift(piece);
      node = parent;
      depth += 1;
    }
    return parts.join(" > ") || el.tagName.toLowerCase();
  }
  function annotateText(el) {
    var text = "";
    try { text = (el.innerText || el.textContent || "").replace(/\s+/g, " ").trim(); } catch (error) {}
    if (!text) text = el.getAttribute("aria-label") || el.getAttribute("title") || "";
    return text.slice(0, 80);
  }
  function annotatePlaceBox(node, target) {
    if (!node) return;
    if (!annotateOn || !target) { node.style.display = "none"; return; }
    var rect = target.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) { node.style.display = "none"; return; }
    node.style.display = "block";
    node.style.left = rect.left + "px";
    node.style.top = rect.top + "px";
    node.style.width = rect.width + "px";
    node.style.height = rect.height + "px";
  }
  function annotatePlacePopover() {
    if (!annotatePopover || !annotatePickTarget) return;
    var rect = annotatePickTarget.getBoundingClientRect();
    annotatePopover.style.visibility = "hidden";
    annotatePopover.style.display = "block";
    var width = annotatePopover.offsetWidth;
    var height = annotatePopover.offsetHeight;
    var left = Math.min(Math.max(8, rect.left), Math.max(8, window.innerWidth - width - 8));
    var top = rect.bottom + 8;
    if (top + height > window.innerHeight - 8) top = rect.top - height - 8;
    if (top < 8) top = 8;
    annotatePopover.style.left = left + "px";
    annotatePopover.style.top = top + "px";
    annotatePopover.style.visibility = "visible";
    if (annotatePopSelector) annotatePopSelector.textContent = annotateSelector(annotatePickTarget);
  }
  function annotateRefresh() {
    if (!annotateOn) {
      if (annotatePickBox) annotatePickBox.style.display = "none";
      if (annotateTag) annotateTag.style.display = "none";
      if (annotatePopover) annotatePopover.style.display = "none";
      return;
    }
    if (annotatePopoverOpen && annotatePickTarget) {
      annotatePlaceBox(annotatePickBox, annotatePickTarget);
      annotatePlacePopover();
    } else {
      annotatePlaceBox(annotatePickBox, annotatePickTarget);
      if (annotatePopover) annotatePopover.style.display = "none";
    }
    if (annotateTag && annotatePickTarget) {
      var rect = annotatePickTarget.getBoundingClientRect();
      annotateTag.textContent = annotateSelector(annotatePickTarget);
      annotateTag.style.display = "block";
      annotateTag.style.left = Math.max(4, rect.left) + "px";
      annotateTag.style.top = Math.max(4, rect.top - 22) + "px";
    } else if (annotateTag) {
      annotateTag.style.display = "none";
    }
  }
  function annotateInOverlay(event) {
    var path = event.composedPath ? event.composedPath() : [];
    return annotateShadowHost ? path.indexOf(annotateShadowHost) >= 0 || event.target === annotateShadowHost : false;
  }
  function annotateOpenPopover(el) {
    ensureAnnotateNodes();
    annotatePickTarget = el;
    annotatePopoverOpen = true;
    annotatePopInput.value = "";
    annotatePopSubmit.disabled = true;
    annotatePopInput.placeholder = annotateLabels.placeholder || "Describe the change for this element";
    annotatePopSubmit.textContent = annotateLabels.add || "Add";
    annotatePopCancel.textContent = annotateLabels.cancel || "Cancel";
    annotateRefresh();
    try { annotatePopInput.focus(); } catch (error) {}
  }
  function annotateClosePopover() {
    annotatePopoverOpen = false;
    if (annotatePopover) annotatePopover.style.display = "none";
    annotatePickTarget = null;
    if (annotateTag) annotateTag.style.display = "none";
    if (annotatePickBox) annotatePickBox.style.display = "none";
  }
  function annotateSubmit() {
    if (!annotatePopoverOpen || !annotatePickTarget) return;
    var comment = (annotatePopInput.value || "").trim();
    if (!comment) return;
    postToHost({
      type: "future-app:comment",
      selector: annotateSelector(annotatePickTarget),
      text: annotateText(annotatePickTarget),
      comment: comment
    });
    annotateClosePopover();
  }
  function annotateClick(event) {
    if (!annotateOn) return;
    if (annotateInOverlay(event)) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.stopImmediatePropagation) event.stopImmediatePropagation();
    var el = event.target;
    if (!el || el.nodeType !== 1) return;
    annotateOpenPopover(el);
  }
  function annotateKeydown(event) {
    if (event.key !== "Escape" && event.key !== "Esc") return;
    if (!annotatePopoverOpen) return;
    event.preventDefault();
    event.stopPropagation();
    annotateClosePopover();
  }
  function annotateScroll() {
    if (annotateOn) annotateRefresh();
  }
  function setAnnotate(enabled) {
    ensureAnnotateNodes();
    if (annotateOn === enabled) {
      if (enabled) annotateRefresh();
      return;
    }
    annotateOn = enabled;
    if (enabled) {
      document.addEventListener("click", annotateClick, true);
      document.addEventListener("keydown", annotateKeydown, true);
      window.addEventListener("scroll", annotateScroll, true);
      window.addEventListener("resize", annotateScroll, true);
    } else {
      document.removeEventListener("click", annotateClick, true);
      document.removeEventListener("keydown", annotateKeydown, true);
      window.removeEventListener("scroll", annotateScroll, true);
      window.removeEventListener("resize", annotateScroll, true);
      annotateClosePopover();
    }
  }
  function dispatchMessage(data) {
    if (!data) return;
    if (data.type === "future-remote-app:response") settle(data.requestId, data.response);
    else if (data.type === "future-remote-app:reject") reject(data.requestId, data.error);
    else if (data.type === "future-app:theme" || data.type === "future-remote-app:theme") applyTheme(data.theme);
    else if (data.type === "future-app:visibility") applyVisibility(data.active !== false);
    else if (data.type === "future-app:token") applyToken(data.token);
    else if (data.type === "future-app:annotate") {
      ensureAnnotateNodes();
      annotateApplyPalette(data.palette);
      if (data.labels && typeof data.labels === "object") annotateLabels = data.labels;
      setAnnotate(Boolean(data.enabled));
    } else if (data.type === "future-app:clear-selection") {
      annotateClosePopover();
    }
  }
  window.addEventListener("message", function (event) { dispatchMessage(event.data || {}); });
  window.__futureRemoteApp = {
    resolve: function (id, response) { settle(id, response); },
    reject: function (id, message) { reject(id, message); },
    event: function (message) { dispatchMessage(message); }
  };

  if (theme === "light" || theme === "dark") document.documentElement.setAttribute("data-theme", theme);
  var appApi = {
    id: appId,
    token: token,
    theme: theme,
    active: true,
    api: function (path, init) { return bridgeFetch("/a/" + appId + "/api" + path, init); },
    request: function (path, init) { return bridgeFetch("/a/" + appId + (path.charAt(0) === "/" ? path : "/" + path), init); }
  };
  window.futureApp = appApi;
  window.futurePanel = appApi;

  window.addEventListener("keydown", function (event) {
    if (annotatePopoverOpen) return;
    try {
      postToHost({
        type: "future-app:key",
        key: event.key,
        code: event.code,
        altKey: event.altKey,
        ctrlKey: event.ctrlKey,
        metaKey: event.metaKey,
        shiftKey: event.shiftKey,
        repeat: event.repeat
      });
    } catch (error) {}
  }, true);
})();`;
}

async function buildRemoteBundle(
  id: string,
  manifest: AppManifest,
  theme: string,
): Promise<{ html: string; dependencies: RemoteBundleDependency[] }> {
  const appDir = resolve(join(HOME, id));
  const sharedDir = resolve(join(HOME, "shared"));
  const rawDeps: RemoteBundleDependency[] = [];
  await readRemoteBundleStat(resolve(join(HOME, id, "app.json")), rawDeps);
  if (manifest.backend) {
    await readRemoteBundleStat(resolve(join(HOME, id), manifest.backend), rawDeps);
  }
  const entryFile = assetFile(appDir, manifest.entry ?? "index.html", undefined, sharedDir);
  if (!entryFile) throw new Error("app entry not found");
  await readRemoteBundleStat(entryFile, rawDeps);
  let html = await readFile(entryFile, "utf8");
  html = await replaceAsync(html, /<link\b[^>]*>/gi, async (tag) => {
    const hrefMatch = /\bhref\s*=\s*["']([^"']+)["']/i.exec(tag);
    const relMatch = /\brel\s*=\s*["']([^"']*)["']/i.exec(tag);
    if (!hrefMatch || (relMatch && !/stylesheet/i.test(relMatch[1]))) return tag;
    const file = assetFile(appDir, hrefMatch[1], dirname(entryFile), sharedDir);
    if (!file) return tag;
    await readRemoteBundleStat(file, rawDeps);
    const css = await readFile(file, "utf8").catch(() => null);
    if (css === null) return tag;
    return "<style>\n" + await inlineCss(css, dirname(file), appDir, sharedDir, rawDeps) + "\n</style>";
  });
  // Inlining turns `<script src="..." defer>` into an inline `<script defer>`,
  // and `defer`/`async` only apply to external scripts: an inlined script runs
  // immediately while the page is still parsing, so its top-level DOM lookups
  // can see a partial document. Park deferred classic scripts and emit them at
  // the end of `<body>` instead; module scripts are deferred by the parser
  // whether inline or external, so they stay where they are.
  // Parked with their document index: the replacer awaits file reads and the
  // replacements complete in completion order, so pushing directly would
  // reorder the scripts. Emit them sorted by position instead.
  const deferredScripts: Array<{ index: number; html: string }> = [];
  html = await replaceAsync(html, /<script\b([^>]*)\bsrc\s*=\s*["']([^"']+)["']([^>]*)>\s*<\/script>/gi, async (_tag, before, src, after, index) => {
    let attrs = (before + " " + after).replace(/\s+/g, " ").trim();
    const file = assetFile(appDir, src, dirname(entryFile), sharedDir);
    if (!file) return _tag;
    await readRemoteBundleStat(file, rawDeps);
    const js = await readFile(file, "utf8").catch(() => null);
    if (js === null) return _tag;
    const safe = js.replace(/<\/script/gi, "<\\/script");
    const isModule = /(?:^|\s)type\s*=\s*(?:"module"|'module'|module)(?=\s|$)/i.test(attrs);
    const deferred = !isModule && /(?:^|\s)(?:defer|async)(?:=(?:"[^"]*"|'[^']*'|\S+))?(?=\s|$)/i.test(attrs);
    if (deferred) {
      attrs = attrs.replace(/(?:^|\s)(?:defer|async)(?:=(?:"[^"]*"|'[^']*'|\S+))?(?=\s|$)/gi, " ").replace(/\s+/g, " ").trim();
      deferredScripts.push({ index: Number(index), html: "<script" + (attrs ? " " + attrs : "") + ">" + safe + "</script>" });
      return "";
    }
    return "<script" + (attrs ? " " + attrs : "") + ">" + safe + "</script>";
  });
  html = await replaceAsync(html, /(<img\b[^>]*?\bsrc\s*=\s*["'])([^"']+)(["'])/gi, async (full, before, src, quote) => {
    const file = assetFile(appDir, src, dirname(entryFile), sharedDir);
    if (!file) return full;
    const data = await assetDataUrl(file, rawDeps);
    return data ? before + data + quote : full;
  });
  if (deferredScripts.length > 0) {
    const block = deferredScripts.sort((a, b) => a.index - b.index).map(entry => entry.html).join("");
    html = /<\/body\s*>/i.test(html)
      ? html.replace(/<\/body\s*>/i, (match) => block + match)
      : html + block;
  }
  const script = remoteBridgeScript(id, REMOTE_BUNDLE_TOKEN_PLACEHOLDER, theme).replace(/<\/script/gi, "<\\/script");
  const tag = "<script>" + script + "</script>";
  if (/<\/head\s*>/i.test(html)) html = html.replace(/<\/head\s*>/i, tag + "</head>");
  else html = tag + html;
  return { html, dependencies: uniqueRemoteBundleDependencies(rawDeps) };
}

async function remoteBundleFor(id: string, manifest: AppManifest, token: string, theme: string): Promise<string> {
  const key = remoteBundleCacheKey(id, theme);
  const cached = remoteBundleCache.get(key);
  if (cached && await remoteBundleCacheEntryFresh(cached, manifest)) {
    remoteBundleCacheStats.hits += 1;
    remoteBundleCache.delete(key);
    remoteBundleCache.set(key, cached);
    return injectRemoteBundleToken(cached.html, token);
  }
  const inFlight = remoteBundleFlights.get(key);
  if (inFlight) return injectRemoteBundleToken((await inFlight).html, token);
  remoteBundleCacheStats.misses += 1;
  let flight!: Promise<RemoteBundleCacheEntry>;
  flight = (async () => {
    const built = await buildRemoteBundle(id, manifest, theme);
    remoteBundleCacheStats.builds += 1;
    const entry: RemoteBundleCacheEntry = {
      html: built.html,
      bytes: Buffer.byteLength(built.html, "utf8"),
      fingerprint: remoteBundleDependencyFingerprint(manifest, built.dependencies),
      manifestSignature: JSON.stringify(manifest),
      dependencies: built.dependencies,
    };
    if (remoteBundleFlights.get(key) === flight) storeRemoteBundleCacheEntry(key, entry);
    return entry;
  })();
  remoteBundleFlights.set(key, flight);
  try {
    return injectRemoteBundleToken((await flight).html, token);
  } finally {
    if (remoteBundleFlights.get(key) === flight) remoteBundleFlights.delete(key);
  }
}

async function serveRemoteBundle(
  req: IncomingMessage,
  res: ServerResponse,
  id: string,
  manifest: AppManifest,
  url: URL,
): Promise<void> {
  const token = url.searchParams.get("token") || "";
  const themeParam = url.searchParams.get("theme");
  const theme = themeParam === "light" || themeParam === "dark" ? themeParam : "";
  try {
    preloadApp(id, manifest);
    const html = await remoteBundleFor(id, manifest, token, theme);
    json(res, 200, { html, title: manifest.title });
  } catch (error) {
    json(res, 500, { error: (error as Error).message });
  }
}

async function serveRemoteBridge(
  req: IncomingMessage,
  res: ServerResponse,
  id: string,
  manifest: AppManifest,
  url: URL,
): Promise<void> {
  const token = url.searchParams.get("token") || "";
  const themeParam = url.searchParams.get("theme");
  const theme = themeParam === "light" || themeParam === "dark" ? themeParam : "";
  try {
    preloadApp(id, manifest);
    const script = Buffer.from(remoteBridgeScript(id, token, theme), "utf8");
    res.statusCode = 200;
    res.setHeader("Content-Type", "text/javascript; charset=utf-8");
    res.setHeader("Content-Length", script.length);
    res.setHeader("Cache-Control", "no-store");
    securityHeaders(res, false);
    res.end(req.method === "HEAD" ? undefined : script);
  } catch (error) {
    json(res, 500, { error: (error as Error).message });
  }
}

async function buildRemoteResources(
  id: string,
  manifest: AppManifest,
): Promise<{
  entry: string;
  descriptors: RemoteResourceDescriptor[];
  blobs: Map<string, Buffer>;
  dependencies: RemoteBundleDependency[];
}> {
  const appDir = resolve(join(HOME, id));
  const sharedDir = resolve(join(HOME, "shared"));
  const rawDeps: RemoteBundleDependency[] = [];
  const blobs = new Map<string, Buffer>();
  const byPath = new Map<string, RemoteResourceDescriptor>();
  await readRemoteBundleStat(resolve(join(HOME, id, "app.json")), rawDeps);
  if (manifest.backend) {
    await readRemoteBundleStat(resolve(join(HOME, id), manifest.backend), rawDeps);
  }
  const entryFile = assetFile(appDir, manifest.entry ?? "index.html", undefined, sharedDir);
  if (!entryFile) throw new Error("app entry not found");
  const entryLogical = remoteResourceLogicalPath(entryFile, appDir, sharedDir);
  if (!entryLogical) throw new Error("app entry is not a static resource");
  async function addFile(file: string): Promise<RemoteResourceDescriptor | null> {
    const info = await readRemoteBundleStat(file, rawDeps);
    if (!info) return null;
    const logical = remoteResourceLogicalPath(file, appDir, sharedDir);
    if (!logical) return null;
    const existing = byPath.get(logical);
    if (existing) return existing;
    let bytes: Buffer;
    try {
      bytes = await readFile(file);
    } catch {
      return null;
    }
    const hash = createHash("sha256").update(bytes).digest("hex");
    const descriptor: RemoteResourceDescriptor = {
      path: logical,
      hash,
      size: bytes.length,
      mime: MIME[extname(file).toLowerCase()] ?? "application/octet-stream",
    };
    if (!blobs.has(hash)) blobs.set(hash, bytes);
    byPath.set(logical, descriptor);
    return descriptor;
  }
  const entryDescriptor = await addFile(entryFile);
  if (!entryDescriptor) throw new Error("app entry not found");
  const html = await readFile(entryFile, "utf8");
  await replaceAsync(html, /<link\b[^>]*>/gi, async (tag) => {
    const hrefMatch = /\bhref\s*=\s*["']([^"']+)["']/i.exec(tag);
    const relMatch = /\brel\s*=\s*["']([^"']*)["']/i.exec(tag);
    if (!hrefMatch || (relMatch && !/stylesheet/i.test(relMatch[1]))) return tag;
    const file = assetFile(appDir, hrefMatch[1], dirname(entryFile), sharedDir);
    if (!file) return tag;
    const descriptor = await addFile(file);
    if (!descriptor) return tag;
    const css = await readFile(file, "utf8").catch(() => null);
    if (css === null) return tag;
    await replaceAsync(css, /url\(\s*(['"]?)([^)'"]+)\1\s*\)/gi, async (_full, _quote, raw) => {
      const asset = assetFile(appDir, raw, dirname(file), sharedDir);
      if (asset) await addFile(asset);
      return _full;
    });
    return tag;
  });
  await replaceAsync(html, /<script\b[^>]*\bsrc\s*=\s*["']([^"']+)["'][^>]*>\s*<\/script>/gi, async (_tag, src) => {
    const file = assetFile(appDir, src, dirname(entryFile), sharedDir);
    if (file) await addFile(file);
    return _tag;
  });
  await replaceAsync(html, /<img\b[^>]*?\bsrc\s*=\s*["']([^"']+)["']/gi, async (_tag, src) => {
    const file = assetFile(appDir, src, dirname(entryFile), sharedDir);
    if (file) await addFile(file);
    return _tag;
  });
  const descriptors = Array.from(byPath.values()).sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  return {
    entry: entryLogical,
    descriptors,
    blobs,
    dependencies: uniqueRemoteBundleDependencies(rawDeps),
  };
}

async function remoteResourcesFor(id: string, manifest: AppManifest): Promise<RemoteResourceCacheEntry> {
  const cached = remoteResourceCache.get(id);
  if (cached && await remoteResourceCacheEntryFresh(cached, manifest)) {
    remoteResourceCacheStats.hits += 1;
    remoteResourceCache.delete(id);
    remoteResourceCache.set(id, cached);
    return cached;
  }
  const inFlight = remoteResourceFlights.get(id);
  if (inFlight) return await inFlight;
  remoteResourceCacheStats.misses += 1;
  let flight!: Promise<RemoteResourceCacheEntry>;
  flight = (async () => {
    const built = await buildRemoteResources(id, manifest);
    remoteResourceCacheStats.builds += 1;
    let bytes = 0;
    for (const blob of built.blobs.values()) bytes += blob.length;
    const entry: RemoteResourceCacheEntry = {
      entry: built.entry,
      descriptors: built.descriptors,
      blobs: built.blobs,
      bytes,
      revision: remoteResourceRevision(manifest, built.descriptors),
      fingerprint: remoteBundleDependencyFingerprint(manifest, built.dependencies),
      manifestSignature: JSON.stringify(manifest),
      dependencies: built.dependencies,
    };
    if (remoteResourceFlights.get(id) === flight) storeRemoteResourceCacheEntry(id, entry);
    return entry;
  })();
  remoteResourceFlights.set(id, flight);
  try {
    return await flight;
  } finally {
    if (remoteResourceFlights.get(id) === flight) remoteResourceFlights.delete(id);
  }
}

function parseRemoteResourceHave(url: URL): Set<string> {
  const have = new Set<string>();
  for (const raw of url.searchParams.getAll("have")) {
    for (const part of raw.split(",")) {
      const value = part.trim();
      if (REMOTE_RESOURCE_HASH_PATTERN.test(value)) have.add(value);
    }
  }
  return have;
}

async function serveRemoteManifest(
  req: IncomingMessage,
  res: ServerResponse,
  id: string,
  manifest: AppManifest,
  url: URL,
): Promise<void> {
  const themeParam = url.searchParams.get("theme");
  const theme = themeParam === "light" || themeParam === "dark" ? themeParam : "";
  try {
    preloadApp(id, manifest);
    const entry = await remoteResourcesFor(id, manifest);
    const etag = `W/"${entry.revision}"`;
    res.setHeader("ETag", etag);
    res.setHeader("Cache-Control", "no-cache");
    if (req.headers["if-none-match"] === etag) {
      res.statusCode = 304;
      securityHeaders(res, false);
      res.end();
      return;
    }
    const have = parseRemoteResourceHave(url);
    const resources = entry.descriptors.map((descriptor) => ({
      ...descriptor,
      url: `/a/${id}/__future_remote_asset/${descriptor.hash}`,
    }));
    const uniqueHashes = Array.from(new Set(resources.map((resource) => resource.hash)));
    const missing = uniqueHashes.filter((hash) => !have.has(hash));
    const body = {
      appId: id,
      title: manifest.title,
      theme,
      revision: entry.revision,
      entry: entry.entry,
      resources,
      missing,
      unchanged: uniqueHashes.length - missing.length,
    };
    const bytes = Buffer.from(JSON.stringify(body));
    res.statusCode = 200;
    res.setHeader("Content-Type", "application/json; charset=utf-8");
    res.setHeader("Content-Length", bytes.length);
    securityHeaders(res, false);
    res.end(req.method === "HEAD" ? undefined : bytes);
  } catch (error) {
    json(res, 500, { error: (error as Error).message });
  }
}

async function serveRemoteAsset(
  req: IncomingMessage,
  res: ServerResponse,
  id: string,
  manifest: AppManifest,
  hash: string,
): Promise<void> {
  if (!REMOTE_RESOURCE_HASH_PATTERN.test(hash)) {
    text(res, 404, "not found");
    return;
  }
  try {
    preloadApp(id, manifest);
    const entry = await remoteResourcesFor(id, manifest);
    const descriptor = entry.descriptors.find((resource) => resource.hash === hash);
    const blob = descriptor ? entry.blobs.get(hash) : undefined;
    if (!descriptor || !blob) {
      text(res, 404, "not found");
      return;
    }
    const etag = `"${hash}"`;
    res.setHeader("ETag", etag);
    res.setHeader("Cache-Control", "public, max-age=31536000, immutable");
    securityHeaders(res, true);
    if (req.headers["if-none-match"] === etag) {
      res.statusCode = 304;
      res.end();
      return;
    }
    res.statusCode = 200;
    res.setHeader("Content-Type", descriptor.mime);
    res.setHeader("Content-Length", blob.length);
    res.end(req.method === "HEAD" ? undefined : blob);
  } catch (error) {
    json(res, 500, { error: (error as Error).message });
  }
}

async function serveApp(req: IncomingMessage, res: ServerResponse, id: string, pathname: string): Promise<void> {
  const manifest = await readManifest(id);
  if (!manifest) {
    text(res, 404, `app ${id} not found`);
    return;
  }
  const rest = pathname.slice(`/a/${id}`.length);
  if (rest === "") {
    res.statusCode = 302;
    res.setHeader("Location", `/a/${id}/`);
    res.end();
    return;
  }
  if (rest === "/__future_remote") {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    await serveRemoteBundle(req, res, id, manifest, url);
    return;
  }
  if (rest === "/__future_remote_manifest") {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    await serveRemoteManifest(req, res, id, manifest, url);
    return;
  }
  if (rest.startsWith("/__future_remote_asset/")) {
    await serveRemoteAsset(req, res, id, manifest, rest.slice("/__future_remote_asset/".length));
    return;
  }
  if (rest === "/__future_remote_bridge") {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    await serveRemoteBridge(req, res, id, manifest, url);
    return;
  }
  if (rest === "/__future_app.js") {
    if (req.headers["if-none-match"] === RUNTIME_JS_ETAG) {
      res.statusCode = 304;
      res.end();
      return;
    }
    res.statusCode = 200;
    res.setHeader("Content-Type", "text/javascript; charset=utf-8");
    res.setHeader("Content-Length", RUNTIME_JS_BUFFER.length);
    res.setHeader("Cache-Control", "no-cache");
    res.setHeader("ETag", RUNTIME_JS_ETAG);
    securityHeaders(res, true);
    res.end(req.method === "HEAD" ? undefined : RUNTIME_JS_BUFFER);
    return;
  }
  if (rest.startsWith("/api/")) {
    await handleApi(req, res, id, manifest, rest.slice("/api".length).split("?")[0]);
    return;
  }
  if (rest.startsWith("/api")) {
    await handleApi(req, res, id, manifest, "/");
    return;
  }
  await serveStatic(req, res, id, manifest, rest);
}

async function handleApi(
  req: IncomingMessage,
  res: ServerResponse,
  id: string,
  manifest: AppManifest,
  apiPath: string,
): Promise<void> {
  const started = Date.now();
  // The desktop renders lite apps natively and reads their read-only routes
  // directly from the app host origin, so API responses allow the app window
  // origin (and the preflight for the Authorization header). The session token
  // is still required for every route.
  res.setHeader("Access-Control-Allow-Origin", "*");
  res.setHeader(
    "Access-Control-Allow-Headers",
    "Authorization, Content-Type, X-App-Refresh, If-None-Match",
  );
  res.setHeader("Access-Control-Allow-Methods", "GET, POST, PUT, PATCH, DELETE, OPTIONS");
  res.setHeader("Access-Control-Allow-Private-Network", "true");
  try {
    await handleApiInner(req, res, id, manifest, apiPath);
  } finally {
    const cache = res.getHeader("X-App-Cache");
    const method = (req.method ?? "GET").toUpperCase();
    process.stderr.write(
      `[app:${id}] ${method} ${apiPath || "/"} ${Date.now() - started}ms${cache ? ` (${String(cache)})` : ""}\n`,
    );
  }
}

async function handleApiInner(
  req: IncomingMessage,
  res: ServerResponse,
  id: string,
  manifest: AppManifest,
  apiPath: string,
): Promise<void> {
  if ((req.method ?? "").toUpperCase() === "OPTIONS") {
    res.statusCode = 204;
    res.end();
    return;
  }
  if (!authorized(req, id)) {
    json(res, 401, { error: "missing or invalid app session; reopen this app from the list" });
    return;
  }
  let body: Buffer;
  try {
    body = await readBody(req);
  } catch (error) {
    const status = (error as { status?: number }).status ?? 400;
    json(res, status, { error: (error as Error).message });
    return;
  }
  const query = new URL(req.url ?? "/", "http://127.0.0.1").searchParams;
  const dataDir = join(HOME, id, "data");
  const appRequest: AppRequest = {
    method: (req.method ?? "GET").toUpperCase(),
    path: apiPath || "/",
    query,
    headers: req.headers,
    body,
    appId: id,
    panelId: id,
    dataDir,
    openDb: async (name?: string) => {
      const db = await openAppDb(dataDir, name ?? "app");
      let dbs = openDbs.get(id);
      if (!dbs) {
        dbs = new Set<AppDatabase>();
        openDbs.set(id, dbs);
      }
      const set = dbs;
      set.add(db);
      const wrapped: AppDatabase = {
        all: (sql, ...params) => db.all(sql, ...params),
        get: (sql, ...params) => db.get(sql, ...params),
        run: (sql, ...params) => db.run(sql, ...params),
        close: () => {
          set.delete(db);
          db.close();
        },
      };
      return wrapped;
    },
    json: () => JSON.parse(body.toString("utf8")),
    text: () => body.toString("utf8"),
  };
  try {
    if (!ensuredDataDirs.has(id)) {
      await mkdir(dataDir, { recursive: true });
      ensuredDataDirs.add(id);
    }
    if (manifest.isolate && WORKER_ISOLATION_ENABLED) {
      if (shouldUseWorker(id, manifest)) {
        try {
          await handleIsolatedApi(req, res, id, manifest, appRequest);
          return;
        } catch (error) {
          if (error instanceof WorkerUnavailableError) {
            setWorkerCooldown(id);
            if (!error.fallbackSafe) {
              // A write may already have committed before the worker died.
              // Replaying it in-process could record the same operation twice.
              process.stderr.write(`[app:${id}] worker died during write: ${error.message}\n`);
              json(res, 503, {
                error: `worker stopped after the request was sent; retry only after checking whether it took effect: ${error.message}`,
              });
              return;
            }
            workerStats.fallbacks += 1;
            process.stderr.write(`[app:${id}] worker fallback: ${error.message}\n`);
          } else {
            throw error;
          }
        }
      } else {
        workerStats.fallbacks += 1;
      }
    }
    const module = await loadApp(id, manifest);
    if (appRequest.path === "/__health") {
      const health = typeof module.health === "function" ? await (module.health as () => unknown)() : null;
      const routes = module.routes && typeof module.routes === "object" ? Object.keys(module.routes as object) : [];
      json(res, 200, { ok: true, app: id, routes, health });
      return;
    }
    const routes = module.routes as Record<string, RouteHandler | RouteDefinition> | undefined;
    if (routes && typeof routes === "object") {
      const key = `${appRequest.method} ${appRequest.path}`;
      const entry = routes[key] ?? routes[appRequest.path];
      if (typeof entry === "function") {
        await sendResult(res, await entry(appRequest));
        return;
      }
      if (isRouteDefinition(entry)) {
        const cacheMs = Math.max(0, Number(entry.cacheMs ?? 0) || 0);
        if (cacheMs > 0) {
          const staleMs = Math.max(0, Number(entry.staleMs ?? 0) || 0);
          const cacheKey = entry.cacheKey ? entry.cacheKey(appRequest) : defaultCacheKey(appRequest);
          if (typeof cacheKey !== "string") {
            throw Object.assign(new Error("route cacheKey must return a string"), { status: 500 });
          }
          const forceRefresh = req.headers["x-app-refresh"] === "1";
          await serveCached(res, id, cacheKey, cacheMs, staleMs, forceRefresh, () => entry.handler(appRequest));
        } else {
          await sendResult(res, await entry.handler(appRequest));
        }
        return;
      }
      json(res, 404, { error: `no route for ${key}` });
      return;
    }
    const handler = (module.default ?? module.handle) as ((request: AppRequest) => unknown) | undefined;
    if (typeof handler === "function") {
      await sendResult(res, await handler(appRequest));
      return;
    }
    json(res, 404, { error: `app ${id} has no backend routes` });
  } catch (error) {
    const err = error as Error & { status?: number };
    const status = err.status && err.status >= 400 ? err.status : 500;
    process.stderr.write(`[app:${id}] ${err.stack ?? err.message}\n`);
    json(res, status, { error: err.message, stack: err.stack });
  }
}

async function serveStatic(
  req: IncomingMessage,
  res: ServerResponse,
  id: string,
  manifest: AppManifest,
  rest: string,
): Promise<void> {
  let relative: string;
  try {
    relative = decodeURIComponent(rest);
  } catch {
    text(res, 400, "bad path");
    return;
  }
  if (relative.endsWith("/")) relative += manifest.entry ?? "index.html";
  relative = relative.replace(/^\/+/, "");
  const segments = relative.split("/");
  const blocked = segments.some(segment =>
    segment === "" ||
    segment === "." ||
    segment === ".." ||
    segment === "api" ||
    segment === "data" ||
    segment.startsWith(".") ||
    segment === "app.json" ||
    /^server\.(ts|js|mjs|cjs)$/.test(segment),
  );
  if (blocked) {
    text(res, 404, "not found");
    return;
  }
  const sharedPath = relative.startsWith("_shared/");
  const baseDir = sharedPath ? join(HOME, "shared") : join(HOME, id);
  const serveRelative = sharedPath ? relative.slice("_shared/".length) : relative;
  const file = resolve(baseDir, serveRelative);
  const rootKey = sharedPath ? `${id}:_shared` : id;
  let root = appRoots.get(rootKey);
  if (!root) {
    root = await realpath(baseDir).catch(() => baseDir);
    appRoots.set(rootKey, root);
  }
  const real = await realpath(file).catch(() => file);
  if (real !== root && !real.startsWith(root + sep)) {
    text(res, 404, "not found");
    return;
  }
  let info;
  try {
    info = await stat(real);
  } catch {
    text(res, 404, "not found");
    return;
  }
  if (!info.isFile()) {
    text(res, 404, "not found");
    return;
  }
  const type = MIME[extname(real).toLowerCase()] ?? "application/octet-stream";
  if (type.startsWith("text/html")) preloadApp(id, manifest);
  const etag = `W/"${info.mtimeMs}-${info.size}"`;
  if (req.headers["if-none-match"] === etag) {
    res.statusCode = 304;
    res.end();
    return;
  }
  res.setHeader("Content-Type", type);
  res.setHeader("Content-Length", info.size);
  res.setHeader("Cache-Control", "no-cache");
  res.setHeader("ETag", etag);
  securityHeaders(res, true);
  if (type.startsWith("text/html")) {
    const cached = htmlCache.get(real, etag);
    let body: Buffer;
    if (cached) {
      body = cached.body;
    } else {
      const html = await readFile(real, "utf8");
      body = Buffer.from(injectRuntime(html, id));
      htmlCache.set(real, { etag, body, bytes: body.length });
    }
    res.setHeader("Content-Length", body.length);
    res.end(req.method === "HEAD" ? undefined : body);
    return;
  }
  if (req.method === "HEAD") {
    res.end();
    return;
  }
  createReadStream(real).pipe(res);
}

async function handleControl(req: IncomingMessage, res: ServerResponse, pathname: string): Promise<boolean> {
  if (!pathname.startsWith("/__apps/")) return false;
  const bearer = req.headers["x-app-host-token"];
  if (bearer !== HOST_TOKEN) {
    json(res, 401, { error: "invalid app host token" });
    return true;
  }
  if (pathname === "/__apps/health" && req.method === "GET") {
    const apps: unknown[] = [];
    const entries = await readdir(HOME, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
      if (!entry.isDirectory() || entry.name.startsWith(".")) continue;
      // A directory without a manifest is not a app: the root also holds
      // `logs/`, and reporting that as a broken app is a false alarm.
      const manifestPath = join(HOME, entry.name, "app.json");
      if (!(await stat(manifestPath).catch(() => null))?.isFile()) continue;
      const manifest = await readManifest(entry.name);
      if (!manifest) {
        apps.push({ id: entry.name, title: entry.name, backend: false, ok: false, error: "invalid app.json" });
        continue;
      }
      let backend = false;
      let error: string | null = null;
      if (manifest.backend) {
        try {
          backend = (await stat(join(HOME, entry.name, manifest.backend))).isFile();
        } catch {
          error = `backend ${manifest.backend} not found`;
        }
      }
      apps.push({ id: entry.name, title: manifest.title, backend, ok: !error, error });
    }
    json(res, 200, {
      ok: true,
      pid: process.pid,
      port: boundPort,
      startedAt: STARTED_AT,
      apps,
      caches: {
        routeEntries: routeCache.entryCount(),
        routeBytes: routeCache.byteCount(),
        htmlEntries: htmlCache.entryCount(),
        htmlBytes: htmlCache.byteCount(),
        remoteResourceEntries: remoteResourceCache.size,
        remoteResourceBytes: remoteResourceCacheBytes,
        budgets: {
          routeEntries: MAX_ROUTE_CACHE_ENTRIES,
          routeAppBytes: MAX_ROUTE_CACHE_BYTES,
          routeTotalBytes: MAX_ROUTE_CACHE_TOTAL_BYTES,
          htmlEntries: MAX_HTML_CACHE_ENTRIES,
          htmlBytes: MAX_HTML_CACHE_BYTES,
          remoteResourceEntries: MAX_REMOTE_RESOURCE_CACHE_ENTRIES,
          remoteResourceBytes: MAX_REMOTE_RESOURCE_CACHE_BYTES,
        },
      },
      idle: {
        thresholdMs: IDLE_UNLOAD_MS,
        unloaded: idleStats.unloaded,
        dbsClosed: idleStats.dbsClosed,
        loadedApps: Array.from(new Set([...modules.keys(), ...workers.keys()])).sort(),
      },
      isolation: {
        enabled: WORKER_ISOLATION_ENABLED,
        idleMs: WORKER_IDLE_MS,
        maxWorkers: WORKER_MAX,
        workers: Array.from(workers.keys()).sort(),
        spawns: workerStats.spawns,
        requests: workerStats.requests,
        crashes: workerStats.crashes,
        idleExits: workerStats.idleExits,
        capacityEvictions: workerStats.capacityEvictions,
        fallbacks: workerStats.fallbacks,
      },
      memory: {
        rssBytes: process.memoryUsage().rss,
        heapUsedBytes: process.memoryUsage().heapUsed,
        externalBytes: process.memoryUsage().external,
      },
    });
    return true;
  }
  if (pathname === "/__apps/session" && req.method === "POST") {
    try {
      const body = JSON.parse((await readBody(req)).toString("utf8")) as { app?: string };
      const id = body.app ?? "";
      if (!/^[a-z0-9][a-z0-9-]{1,47}$/.test(id) || !(await readManifest(id))) {
        json(res, 404, { error: `app ${id} not found` });
        return true;
      }
      cleanSessions();
      const token = randomBytes(24).toString("hex");
      const expires = Date.now() + SESSION_TTL_MS;
      sessions.set(token, { app: id, expires });
      touchAppActivity(id);
      json(res, 200, { token, expiresAt: expires });
      const manifest = await readManifest(id);
      if (manifest) preloadApp(id, manifest);
    } catch (error) {
      json(res, 400, { error: (error as Error).message });
    }
    return true;
  }
  if (pathname === "/__apps/remote-bundle-cache" && req.method === "GET") {
    json(res, 200, remoteBundleCacheSnapshot());
    return true;
  }
  if (pathname === "/__apps/remote-resource-cache" && req.method === "GET") {
    json(res, 200, remoteResourceCacheSnapshot());
    return true;
  }
  if (pathname === "/__apps/unload" && req.method === "POST") {
    try {
      const body = JSON.parse((await readBody(req)).toString("utf8")) as { app?: string };
      const id = body.app ?? "";
      if (!/^[a-z0-9][a-z0-9-]{1,47}$/.test(id)) {
        json(res, 400, { error: "invalid app id" });
        return true;
      }
      unloadApp(id);
      json(res, 200, { ok: true, app: id });
    } catch (error) {
      json(res, 400, { error: (error as Error).message });
    }
    return true;
  }
  json(res, 404, { error: "unknown control route" });
  return true;
}

const server = createServer((req, res) => {
  const run = async () => {
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    let pathname: string;
    try {
      pathname = decodeURIComponent(url.pathname);
    } catch {
      text(res, 400, "bad path");
      return;
    }
    if (await handleControl(req, res, pathname)) return;
    const id = appIdFromPath(pathname);
    if (!id) {
      text(res, 404, "not found");
      return;
    }
    await withAppRequest(id, () => serveApp(req, res, id, pathname));
  };
  run().catch((error: Error) => {
    process.stderr.write(`[app-host] ${error.stack ?? error.message}\n`);
    if (!res.headersSent) json(res, 500, { error: error.message });
    else res.end();
  });
});

// The desktop polls some apps every two seconds; a 5 s idle timeout closes
// the keep-alive socket between polls and reconnects every time.
server.keepAliveTimeout = 30_000;
server.headersTimeout = 35_000;

server.listen(PORT, "127.0.0.1", () => {
  const address = server.address();
  const port = typeof address === "object" && address ? address.port : PORT;
  boundPort = port;
  process.stdout.write(`${JSON.stringify({ event: "ready", port, pid: process.pid })}\n`);
});

// Reclaim idle app backends. The timer is unref'd and cleared on shutdown so
// it never keeps the host alive when the supervisor closes stdin.
startIdleSweeper();

// The supervisor reads the ready line from stdout and drains everything after
// it. A client that goes away — the CLI that printed a URL, or an app that
// crashed — closes that pipe, and an unhandled EPIPE on the next log line would
// take the whole service down with it. Losing the reader is not a failure of
// the host, so the writes become no-ops instead.
process.stdout.on("error", () => {});
process.stderr.on("error", () => {});

function shutdown(): void {
  forgetStateFile();
  if (idleSweepTimer) {
    clearInterval(idleSweepTimer);
    idleSweepTimer = null;
  }
  terminateAllWorkers();
  server.close(() => process.exit(0));
  setTimeout(() => process.exit(0), 1500).unref();
}

/// The supervisor keeps `.state/server.json` so the next client reuses this
/// process instead of starting another. Once this process stops, the file only
/// points at a dead port: `future app list` would report a service that no
/// longer answers. Remove it — but only when it still names this process, since
/// a newer host may have replaced it already.
function forgetStateFile(): void {
  const path = join(HOME, ".state", "server.json");
  try {
    const state = JSON.parse(readFileSync(path, "utf8")) as { pid?: number };
    if (state.pid === process.pid) unlinkSync(path);
  } catch {
    // Absent, or half-written by a client that is about to replace it.
  }
}

process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
if (WATCH_PARENT) {
  process.stdin.resume();
  process.stdin.on("end", shutdown);
  process.stdin.on("close", shutdown);
}
