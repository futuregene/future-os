//! The FutureOS panel host: one loopback HTTP service for every panel.
//!
//! Panels live under `~/.future/panels/<id>/`, each with a `panel.json`, static
//! files and an optional `server.ts` backend. The supervisor in `future-host`
//! starts this process once, hands it a control token, and keeps it alive for as
//! long as the desktop needs panels. Every panel is reached through its own
//! path prefix on the one port:
//!
//!   GET  /p/<id>/                 static entry, with the auth runtime injected
//!   ANY  /p/<id>/api/<rest>       the panel's backend module
//!   GET  /__panels/health         supervisor-only status
//!   POST /__panels/session        supervisor-only panel session token
//!
//! Backends are TypeScript modules loaded with the runtime's own type stripping
//! (Node >= 22.6, or Bun). `export const routes = { "GET /path": handler }` and
//! `export default function handle(req)` are both accepted; a handler returns a
//! `Response`, a plain object (JSON), a string or bytes.
//!
//! No dependencies. Runs on Node and Bun.

import { createServer } from "node:http";
import type { IncomingMessage, ServerResponse } from "node:http";
import { createReadStream, readFileSync, unlinkSync } from "node:fs";
import { mkdir, readFile, realpath, stat } from "node:fs/promises";
import { randomBytes } from "node:crypto";
import { extname, join, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";

const MAX_BODY = 32 * 1024 * 1024;
const SESSION_TTL_MS = 12 * 60 * 60 * 1000;
const MAX_SESSIONS = 256;

interface PanelManifest {
  id: string;
  title: string;
  description?: string;
  icon?: string;
  entry?: string;
  backend?: string;
  createdAt?: string;
}

interface Session {
  panel: string;
  expires: number;
}

interface PanelRequest {
  method: string;
  path: string;
  query: URLSearchParams;
  headers: IncomingMessage["headers"];
  body: Buffer;
  panelId: string;
  dataDir: string;
  json: () => unknown;
  text: () => string;
}

interface LoadedPanel {
  mtimeMs: number;
  module: Record<string, unknown>;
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

if (!HOME || !HOST_TOKEN) {
  process.stderr.write("panel host: --home and --token are required\n");
  process.exit(2);
}

const sessions = new Map<string, Session>();
const modules = new Map<string, LoadedPanel>();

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

function securityHeaders(res: ServerResponse, panel: boolean): void {
  res.setHeader("X-Content-Type-Options", "nosniff");
  res.setHeader("Referrer-Policy", "no-referrer");
  if (panel) {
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

function panelIdFromPath(pathname: string): string | null {
  const match = /^\/p\/([a-z0-9][a-z0-9-]{1,47})(\/|$)/.exec(pathname);
  return match ? match[1] : null;
}

async function readManifest(id: string): Promise<PanelManifest | null> {
  try {
    const raw = await readFile(join(HOME, id, "panel.json"), "utf8");
    const value = JSON.parse(raw) as PanelManifest;
    if (!value || typeof value.title !== "string" || !value.title.trim()) return null;
    return value;
  } catch {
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
  return !!session && session.panel === id && session.expires > Date.now();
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

async function loadPanel(id: string, manifest: PanelManifest): Promise<Record<string, unknown>> {
  const backend = manifest.backend ?? "server.ts";
  const file = resolve(join(HOME, id), backend);
  const info = await stat(file);
  const cached = modules.get(id);
  if (cached && cached.mtimeMs === info.mtimeMs) return cached.module;
  // The mtime query busts the module cache on edit, which is how a panel picks
  // up a changed backend without restarting the whole service.
  const module = (await import(`${pathToFileURL(file).href}?v=${info.mtimeMs}`)) as Record<string, unknown>;
  modules.set(id, { mtimeMs: info.mtimeMs, module });
  return module;
}

async function sendResult(res: ServerResponse, result: unknown): Promise<void> {
  if (result instanceof Response) {
    res.statusCode = result.status;
    result.headers.forEach((value, key) => {
      if (key.toLowerCase() !== "content-length") res.setHeader(key, value);
    });
    const body = result.body ? Buffer.from(await result.arrayBuffer()) : null;
    if (body) res.setHeader("Content-Length", body.length);
    res.end(body ?? undefined);
    return;
  }
  if (result === undefined || result === null) {
    res.statusCode = 204;
    res.end();
    return;
  }
  if (typeof result === "string") {
    text(res, 200, result);
    return;
  }
  if (Buffer.isBuffer(result)) {
    res.statusCode = 200;
    res.setHeader("Content-Type", "application/octet-stream");
    res.setHeader("Content-Length", result.length);
    res.end(result);
    return;
  }
  json(res, 200, result);
}

function injectRuntime(html: string, id: string): string {
  const tag = `<script src="/p/${id}/__future_panel.js"></script>`;
  const head = /<\/head\s*>/i;
  if (head.test(html)) return html.replace(head, `${tag}</head>`);
  return `${tag}${html}`;
}

const RUNTIME_JS = String.raw`(function () {
  var match = location.pathname.match(/^\/p\/([a-z0-9][a-z0-9-]{1,47})\//);
  var id = match ? match[1] : "";
  var key = "future-panel:" + id;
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
  // Panel code calls fetch("./api/x"), so the check has to resolve the URL the
  // way the browser will: a raw prefix test never matches a relative path.
  function isPanelApi(url) {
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
    if (isPanelApi(url)) init = withAuth(init);
    return original(input, init);
  };
  var open = window.XMLHttpRequest && window.XMLHttpRequest.prototype.open;
  if (open) {
    window.XMLHttpRequest.prototype.open = function (method, url) {
      this.__futurePanelApi = isPanelApi(String(url));
      return open.apply(this, arguments);
    };
    var send = window.XMLHttpRequest.prototype.send;
    window.XMLHttpRequest.prototype.send = function () {
      if (this.__futurePanelApi && token) this.setRequestHeader("authorization", "Bearer " + token);
      return send.apply(this, arguments);
    };
  }
  window.futurePanel = {
    id: id,
    token: token,
    theme: theme || "",
    api: function (path, init) { return original(base + path, withAuth(init)); }
  };
  if (!token) document.documentElement.setAttribute("data-panel-auth", "missing");
})();`;

async function servePanel(req: IncomingMessage, res: ServerResponse, id: string, pathname: string): Promise<void> {
  const manifest = await readManifest(id);
  if (!manifest) {
    text(res, 404, `panel ${id} not found`);
    return;
  }
  const rest = pathname.replace(new RegExp(`^/p/${id}`), "");
  if (rest === "") {
    res.statusCode = 302;
    res.setHeader("Location", `/p/${id}/`);
    res.end();
    return;
  }
  if (rest === "/__future_panel.js") {
    res.statusCode = 200;
    res.setHeader("Content-Type", "text/javascript; charset=utf-8");
    res.setHeader("Content-Length", Buffer.byteLength(RUNTIME_JS));
    securityHeaders(res, true);
    res.end(RUNTIME_JS);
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
  manifest: PanelManifest,
  apiPath: string,
): Promise<void> {
  if (!authorized(req, id)) {
    json(res, 401, { error: "missing or invalid panel session; reopen this panel from the list" });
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
  const panelRequest: PanelRequest = {
    method: (req.method ?? "GET").toUpperCase(),
    path: apiPath || "/",
    query,
    headers: req.headers,
    body,
    panelId: id,
    dataDir: join(HOME, id, "data"),
    json: () => JSON.parse(body.toString("utf8")),
    text: () => body.toString("utf8"),
  };
  try {
    await mkdir(panelRequest.dataDir, { recursive: true });
    const module = await loadPanel(id, manifest);
    if (panelRequest.path === "/__health") {
      const health = typeof module.health === "function" ? await (module.health as () => unknown)() : null;
      const routes = module.routes && typeof module.routes === "object" ? Object.keys(module.routes as object) : [];
      json(res, 200, { ok: true, panel: id, routes, health });
      return;
    }
    const routes = module.routes as Record<string, unknown> | undefined;
    if (routes && typeof routes === "object") {
      const key = `${panelRequest.method} ${panelRequest.path}`;
      const handler = (routes[key] ?? routes[panelRequest.path]) as ((request: PanelRequest) => unknown) | undefined;
      if (typeof handler === "function") {
        await sendResult(res, await handler(panelRequest));
        return;
      }
      json(res, 404, { error: `no route for ${key}` });
      return;
    }
    const handler = (module.default ?? module.handle) as ((request: PanelRequest) => unknown) | undefined;
    if (typeof handler === "function") {
      await sendResult(res, await handler(panelRequest));
      return;
    }
    json(res, 404, { error: `panel ${id} has no backend routes` });
  } catch (error) {
    const err = error as Error & { status?: number };
    const status = err.status && err.status >= 400 ? err.status : 500;
    process.stderr.write(`[panel:${id}] ${err.stack ?? err.message}\n`);
    json(res, status, { error: err.message, stack: err.stack });
  }
}

async function serveStatic(
  req: IncomingMessage,
  res: ServerResponse,
  id: string,
  manifest: PanelManifest,
  rest: string,
): Promise<void> {
  let relative = decodeURIComponent(rest);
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
    segment === "panel.json" ||
    /^server\.(ts|js|mjs|cjs)$/.test(segment),
  );
  if (blocked) {
    text(res, 404, "not found");
    return;
  }
  const panelDir = join(HOME, id);
  const file = resolve(panelDir, relative);
  const root = await realpath(panelDir).catch(() => panelDir);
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
    const html = await readFile(real, "utf8");
    const body = Buffer.from(injectRuntime(html, id));
    res.setHeader("Content-Length", body.length);
    res.end(body);
    return;
  }
  if (req.method === "HEAD") {
    res.end();
    return;
  }
  createReadStream(real).pipe(res);
}

async function handleControl(req: IncomingMessage, res: ServerResponse, pathname: string): Promise<boolean> {
  if (!pathname.startsWith("/__panels/")) return false;
  const bearer = req.headers["x-panel-host-token"];
  if (bearer !== HOST_TOKEN) {
    json(res, 401, { error: "invalid panel host token" });
    return true;
  }
  if (pathname === "/__panels/health" && req.method === "GET") {
    const panels: unknown[] = [];
    const { readdir } = await import("node:fs/promises");
    const entries = await readdir(HOME, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
      if (!entry.isDirectory() || entry.name.startsWith(".")) continue;
      // A directory without a manifest is not a panel: the root also holds
      // `logs/`, and reporting that as a broken panel is a false alarm.
      const manifestPath = join(HOME, entry.name, "panel.json");
      if (!(await stat(manifestPath).catch(() => null))?.isFile()) continue;
      const manifest = await readManifest(entry.name);
      if (!manifest) {
        panels.push({ id: entry.name, title: entry.name, backend: false, ok: false, error: "invalid panel.json" });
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
      panels.push({ id: entry.name, title: manifest.title, backend, ok: !error, error });
    }
    json(res, 200, { ok: true, pid: process.pid, port: PORT, startedAt: STARTED_AT, panels });
    return true;
  }
  if (pathname === "/__panels/session" && req.method === "POST") {
    try {
      const body = JSON.parse((await readBody(req)).toString("utf8")) as { panel?: string };
      const id = body.panel ?? "";
      if (!/^[a-z0-9][a-z0-9-]{1,47}$/.test(id) || !(await readManifest(id))) {
        json(res, 404, { error: `panel ${id} not found` });
        return true;
      }
      cleanSessions();
      const token = randomBytes(24).toString("hex");
      const expires = Date.now() + SESSION_TTL_MS;
      sessions.set(token, { panel: id, expires });
      json(res, 200, { token, expiresAt: expires });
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
    const id = panelIdFromPath(pathname);
    if (!id) {
      text(res, 404, "not found");
      return;
    }
    await servePanel(req, res, id, pathname);
  };
  run().catch((error: Error) => {
    process.stderr.write(`[panel-host] ${error.stack ?? error.message}\n`);
    if (!res.headersSent) json(res, 500, { error: error.message });
    else res.end();
  });
});

server.listen(PORT, "127.0.0.1", () => {
  const address = server.address();
  const port = typeof address === "object" && address ? address.port : PORT;
  process.stdout.write(`${JSON.stringify({ event: "ready", port, pid: process.pid })}\n`);
});

// The supervisor reads the ready line from stdout and drains everything after
// it. A client that goes away — the CLI that printed a URL, or an app that
// crashed — closes that pipe, and an unhandled EPIPE on the next log line would
// take the whole service down with it. Losing the reader is not a failure of
// the host, so the writes become no-ops instead.
process.stdout.on("error", () => {});
process.stderr.on("error", () => {});

function shutdown(): void {
  forgetStateFile();
  server.close(() => process.exit(0));
  setTimeout(() => process.exit(0), 1500).unref();
}

/// The supervisor keeps `.state/server.json` so the next client reuses this
/// process instead of starting another. Once this process stops, the file only
/// points at a dead port: `future panel list` would report a service that no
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
