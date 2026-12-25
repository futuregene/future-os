import type { RemoteAppBundle } from "../remote-peer/remotePeerClient";
import {
  openRemoteApp,
  remoteAppBridge,
  remoteAppManifest,
  remoteAppResource,
  renewRemoteAppToken,
} from "../remote-peer/remotePeerClient";

/**
 * Incremental remote app resources on desktop, mirroring the mobile client.
 *
 * The first open downloads each content-addressed file once and assembles the
 * same self-contained HTML page as `open_app`; a later open sends the hashes it
 * already has and fetches only changed or missing resources. An older host (or
 * a cache failure) falls back to the complete `open_app` bundle.
 */
const HASH_PATTERN = /^[a-f0-9]{64}$/;
const CACHE_KEY_SEPARATOR = "\u0000";
const MAX_MEMORY_CACHE_BYTES = 16 * 1024 * 1024;

export interface RemoteAppResource {
  path: string;
  hash: string;
  size: number;
  mime: string;
  url: string;
}

export interface RemoteAppManifest {
  appId: string;
  title: string;
  theme: string;
  revision: string;
  entry: string;
  resources: RemoteAppResource[];
}

export interface RemoteAppResourceLoader {
  manifest: (
    appId: string,
    theme: "dark" | "light",
    have: readonly string[],
  ) => Promise<RemoteAppManifest>;
  resource: (appId: string, hash: string) => Promise<Uint8Array>;
  bridge: (appId: string, token: string, theme: "dark" | "light") => Promise<string>;
  renewToken: (appId: string) => Promise<string>;
}

export interface RemoteResourceStore {
  get: (key: string) => Promise<Uint8Array | null>;
  set: (key: string, bytes: Uint8Array) => Promise<void>;
  keys: (prefix: string) => Promise<string[]>;
  delete: (key: string) => Promise<void>;
}

const DB_NAME = "futureos-remote-app-resources";
const STORE_NAME = "resources";

function openDatabase(): Promise<IDBDatabase | null> {
  return new Promise((resolve) => {
    if (typeof indexedDB === "undefined") {
      resolve(null);
      return;
    }
    try {
      const request = indexedDB.open(DB_NAME, 1);
      request.onupgradeneeded = () => {
        if (!request.result.objectStoreNames.contains(STORE_NAME))
          request.result.createObjectStore(STORE_NAME);
      };
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => resolve(null);
      request.onblocked = () => resolve(null);
    }
    catch {
      resolve(null);
    }
  });
}

function createIndexedDbStore(db: IDBDatabase): RemoteResourceStore {
  function request<T>(mode: IDBTransactionMode, run: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
    return new Promise((resolve, reject) => {
      try {
        const transaction = db.transaction(STORE_NAME, mode);
        const result = run(transaction.objectStore(STORE_NAME));
        result.onsuccess = () => resolve(result.result);
        result.onerror = () => reject(result.error ?? new Error("remote app cache request failed"));
      }
      catch (error) {
        reject(error);
      }
    });
  }
  return {
    async get(key) {
      const value = await request<unknown>("readonly", store => store.get(key));
      if (value instanceof Uint8Array)
        return value;
      if (value instanceof ArrayBuffer)
        return new Uint8Array(value);
      return null;
    },
    async set(key, bytes) {
      const copy = bytes.slice().buffer;
      await request("readwrite", store => store.put(copy, key));
    },
    async keys(prefix) {
      const keys = await request<IDBValidKey[]>("readonly", store => store.getAllKeys());
      return keys
        .filter((key): key is string => typeof key === "string" && key.startsWith(prefix));
    },
    async delete(key) {
      await request("readwrite", store => store.delete(key));
    },
  };
}

/** Fallback used when IndexedDB is unavailable (tests and restricted WebViews). */
function createMemoryStore(limit = MAX_MEMORY_CACHE_BYTES): RemoteResourceStore {
  const entries = new Map<string, Uint8Array>();
  let total = 0;
  return {
    async get(key) {
      const value = entries.get(key);
      if (!value)
        return null;
      // Refresh LRU position.
      entries.delete(key);
      entries.set(key, value);
      return value;
    },
    async set(key, bytes) {
      const previous = entries.get(key);
      if (previous)
        total -= previous.byteLength;
      const copy = bytes.slice();
      entries.set(key, copy);
      total += copy.byteLength;
      while (total > limit && entries.size > 0) {
        const oldest = entries.keys().next().value as string | undefined;
        if (oldest === undefined)
          break;
        total -= entries.get(oldest)?.byteLength ?? 0;
        entries.delete(oldest);
      }
    },
    async keys(prefix) {
      return Array.from(entries.keys()).filter(key => key.startsWith(prefix));
    },
    async delete(key) {
      const value = entries.get(key);
      if (value)
        total -= value.byteLength;
      entries.delete(key);
    },
  };
}

let storePromise: Promise<RemoteResourceStore> | null = null;
let storeOverride: RemoteResourceStore | null = null;

function resourceStore(): Promise<RemoteResourceStore> {
  if (storeOverride)
    return Promise.resolve(storeOverride);
  if (!storePromise) {
    storePromise = openDatabase().then(db => (db ? createIndexedDbStore(db) : createMemoryStore()));
  }
  return storePromise;
}

/** Test seam: replace the browser cache (pass `null` to restore the default). */
export function setRemoteResourceStoreForTest(store: RemoteResourceStore | null): void {
  storeOverride = store;
  if (!store)
    storePromise = null;
}

function scopePrefix(desktopId: string, appId: string): string {
  return `${encodeURIComponent(desktopId)}${CACHE_KEY_SEPARATOR}${encodeURIComponent(appId)}${CACHE_KEY_SEPARATOR}`;
}

function hashFromKey(prefix: string, key: string): string | null {
  const hash = key.slice(prefix.length);
  return HASH_PATTERN.test(hash) ? hash : null;
}

export function remoteResourceHash(bytes: Uint8Array): Promise<string> {
  const digestInput = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
  return crypto.subtle.digest("SHA-256", digestInput).then((digest) => {
    return Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, "0")).join("");
  });
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const step = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += step) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + step));
  }
  return btoa(binary);
}

function decodeUtf8(bytes: Uint8Array): string {
  return new TextDecoder().decode(bytes);
}

function dirName(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash < 0 ? "" : path.slice(0, slash);
}

function normalizeRelative(path: string): string | null {
  const parts: string[] = [];
  for (const segment of path.split("/")) {
    if (!segment || segment === ".")
      continue;
    if (segment === "..") {
      if (parts.length === 0)
        return null;
      parts.pop();
    }
    else {
      parts.push(segment);
    }
  }
  return parts.length > 0 ? parts.join("/") : null;
}

export function resolveRemoteAssetLogical(raw: string, baseDir: string): string | null {
  const value = raw.trim();
  if (!value || /^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i.test(value))
    return null;
  let clean = value.split("#")[0]!.split("?")[0]!;
  try {
    clean = decodeURIComponent(clean);
  }
  catch {
    return null;
  }
  if (!clean)
    return null;
  const cleanRel = clean.replace(/^\/+/, "");
  if (cleanRel.startsWith("_shared/")) {
    const rest = normalizeRelative(cleanRel.slice("_shared/".length));
    return rest ? `_shared/${rest}` : null;
  }
  if (baseDir === "_shared" || baseDir.startsWith("_shared/"))
    return null;
  return normalizeRelative(baseDir ? `${baseDir}/${cleanRel}` : cleanRel);
}

async function replaceAsync(
  text: string,
  pattern: RegExp,
  replacer: (...match: string[]) => Promise<string>,
): Promise<string> {
  const matches = Array.from(text.matchAll(pattern));
  if (matches.length === 0)
    return text;
  const replacements = await Promise.all(
    matches.map(match => replacer(...(match as unknown as string[]))),
  );
  let out = "";
  let last = 0;
  matches.forEach((match, index) => {
    const start = match.index ?? 0;
    out += text.slice(last, start) + replacements[index];
    last = start + match[0].length;
  });
  return out + text.slice(last);
}

/** Assemble the self-contained app page from content-addressed files. */
export async function assembleRemoteAppHtml(
  manifest: RemoteAppManifest,
  blobs: ReadonlyMap<string, Uint8Array>,
  bridgeScript: string,
): Promise<string> {
  const byPath = new Map<string, RemoteAppResource>();
  for (const resource of manifest.resources) byPath.set(resource.path, resource);
  const entry = byPath.get(manifest.entry);
  const entryBytes = entry ? blobs.get(entry.hash) : undefined;
  if (!entry || !entryBytes)
    throw new Error(`remote app entry ${manifest.entry} is missing`);
  const bytesAt = (logical: string | null): Uint8Array | null => {
    if (!logical)
      return null;
    const resource = byPath.get(logical);
    if (!resource)
      return null;
    return blobs.get(resource.hash) ?? null;
  };
  const textAt = (logical: string | null): string | null => {
    const bytes = bytesAt(logical);
    return bytes ? decodeUtf8(bytes) : null;
  };
  const dataUrlAt = (logical: string | null): string | null => {
    const bytes = bytesAt(logical);
    if (!bytes)
      return null;
    const resource = byPath.get(logical!)!;
    return `data:${resource.mime || "application/octet-stream"};base64,${bytesToBase64(bytes)}`;
  };
  const inlineCss = async (css: string, cssDir: string): Promise<string> =>
    replaceAsync(
      css,
      /url\(\s*(?:"([^"]+)"|'([^']+)'|([^)'"\s]+))\s*\)/gi,
      async (_full, doubleQuoted, singleQuoted, bare) => {
        const raw = doubleQuoted || singleQuoted || bare;
        const logical = resolveRemoteAssetLogical(raw, cssDir);
        const data = dataUrlAt(logical);
        return data ? `url("${data}")` : `url(${raw})`;
      },
    );

  const entryDir = dirName(manifest.entry);
  let html = decodeUtf8(entryBytes);
  html = await replaceAsync(html, /<link\b[^>]+>/gi, async (tag) => {
    const hrefMatch = /\bhref\s*=\s*["']([^"']+)["']/i.exec(tag);
    const relMatch = /\brel\s*=\s*["']([^"']*)["']/i.exec(tag);
    if (!hrefMatch || (relMatch && !/stylesheet/i.test(relMatch[1]!)))
      return tag;
    const logical = resolveRemoteAssetLogical(hrefMatch[1]!, entryDir);
    const css = textAt(logical);
    if (css === null)
      return tag;
    return `<style>\n${await inlineCss(css, dirName(logical!))}\n</style>`;
  });
  // Inlining turns `<script src="..." defer>` into an inline `<script defer>`,
  // and `defer`/`async` only apply to external scripts: an inlined script runs
  // immediately while the page is still parsing, so top-level DOM lookups can
  // see a partial document. Park deferred classic scripts and emit them at the
  // end of `<body>`; module scripts are deferred by the parser either way.
  const deferredScripts: string[] = [];
  html = await replaceAsync(
    html,
    /<script\b([^>]+)\bsrc\s*=\s*["']([^"']+)["']([^>]*)>\s*<\/script>/gi,
    async (tag, before, src, after) => {
      let attrs = (`${before} ${after}`).replace(/\s+/g, " ").trim();
      const logical = resolveRemoteAssetLogical(src, entryDir);
      const js = textAt(logical);
      if (js === null)
        return tag;
      const safe = js.replace(/<\/script/gi, "<\\/script");
      const isModule = /(?:^|\s)type\s*=\s*(?:"module"|'module'|module)(?=\s|$)/i.test(attrs);
      const deferred = !isModule && /(?:^|\s)(?:defer|async)(?:=(?:"[^"]*"|'[^']*'|\S+))?(?=\s|$)/i.test(attrs);
      if (deferred) {
        attrs = attrs.replace(/(?:^|\s)(?:defer|async)(?:=(?:"[^"]*"|'[^']*'|\S+))?(?=\s|$)/gi, " ").replace(/\s+/g, " ").trim();
        deferredScripts.push(`<script${attrs ? ` ${attrs}` : ""}>${safe}</script>`);
        return "";
      }
      return `<script${attrs ? ` ${attrs}` : ""}>${safe}</script>`;
    },
  );
  html = await replaceAsync(
    html,
    /(<img\b[^>]+?\bsrc\s*=\s*["'])([^"']+)(["'])/gi,
    async (full, before, src, quote) => {
      const logical = resolveRemoteAssetLogical(src, entryDir);
      const data = dataUrlAt(logical);
      return data ? before + data + quote : full;
    },
  );
  if (deferredScripts.length > 0) {
    const block = deferredScripts.join("");
    html = /<\/body\s*>/i.test(html)
      ? html.replace(/<\/body\s*>/i, match => block + match)
      : html + block;
  }
  const script = bridgeScript.replace(/<\/script/gi, "<\\/script");
  const tag = `<script>${script}</script>`;
  if (/<\/head\s*>/i.test(html))
    html = html.replace(/<\/head\s*>/i, match => tag + match);
  else html = tag + html;
  return html;
}

function parseManifest(raw: unknown, appId: string, theme: "dark" | "light"): RemoteAppManifest {
  if (!raw || typeof raw !== "object")
    throw new Error("remote app manifest was empty");
  const row = raw as Record<string, unknown>;
  if (typeof row.revision !== "string" || !row.revision)
    throw new Error("remote app manifest had no revision");
  if (typeof row.entry !== "string" || !row.entry)
    throw new Error("remote app manifest had no entry");
  if (!Array.isArray(row.resources))
    throw new TypeError("remote app manifest had no resources");
  const resources = row.resources.flatMap((entry): RemoteAppResource[] => {
    if (!entry || typeof entry !== "object")
      return [];
    const item = entry as Record<string, unknown>;
    if (typeof item.path !== "string" || typeof item.hash !== "string" || !HASH_PATTERN.test(item.hash))
      throw new Error("remote app manifest resource was invalid");
    return [{
      path: item.path,
      hash: item.hash,
      size: typeof item.size === "number" ? item.size : 0,
      mime: typeof item.mime === "string" && item.mime ? item.mime : "application/octet-stream",
      url: typeof item.url === "string" ? item.url : "",
    }];
  });
  return {
    appId: typeof row.appId === "string" && row.appId ? row.appId : appId,
    title: typeof row.title === "string" && row.title ? row.title : appId,
    theme: typeof row.theme === "string" ? row.theme : theme,
    revision: row.revision,
    entry: row.entry,
    resources,
  };
}

/** Open a remote app through the content-addressed cache, returning the assembled HTML page. */
export async function openRemoteAppWithResources(input: {
  scope: string;
  appId: string;
  theme: "dark" | "light";
  loader: RemoteAppResourceLoader;
}): Promise<RemoteAppBundle> {
  const { scope, appId, theme, loader } = input;
  const store = await resourceStore();
  const prefix = scopePrefix(scope, appId);
  const cachedBlobs = new Map<string, Uint8Array>();
  for (const key of await store.keys(prefix).catch(() => [] as string[])) {
    const hash = hashFromKey(prefix, key);
    if (!hash)
      continue;
    const bytes = await store.get(key).catch(() => null);
    if (bytes)
      cachedBlobs.set(hash, bytes);
  }
  const manifest = await loader.manifest(appId, theme, Array.from(cachedBlobs.keys()));
  const needed = new Set<string>();
  for (const resource of manifest.resources) {
    if (!resource || typeof resource.path !== "string" || !HASH_PATTERN.test(resource.hash))
      throw new Error("remote app manifest resource was invalid");
    needed.add(resource.hash);
  }
  const blobs = new Map<string, Uint8Array>();
  for (const hash of needed) {
    const cached = cachedBlobs.get(hash);
    if (cached)
      blobs.set(hash, cached);
  }
  const missing = Array.from(needed).filter(hash => !blobs.has(hash));
  const fetched = new Map<string, Uint8Array>();
  let cursor = 0;
  const worker = async () => {
    while (cursor < missing.length) {
      const hash = missing[cursor++]!;
      const bytes = await loader.resource(appId, hash);
      if (await remoteResourceHash(bytes) !== hash)
        throw new Error(`remote app resource ${hash} did not match its content hash`);
      fetched.set(hash, bytes);
      blobs.set(hash, bytes);
    }
  };
  await Promise.all(Array.from({ length: Math.min(4, missing.length) }, worker));
  for (const [hash, bytes] of fetched) {
    await store.set(`${prefix}${hash}`, bytes).catch(() => {});
  }
  for (const hash of cachedBlobs.keys()) {
    if (!needed.has(hash))
      await store.delete(`${prefix}${hash}`).catch(() => {});
  }
  const token = await loader.renewToken(appId);
  const bridge = await loader.bridge(appId, token, theme);
  if (!bridge.trim())
    throw new Error("remote app bridge was empty");
  const html = await assembleRemoteAppHtml(manifest, blobs, bridge);
  return {
    appId: manifest.appId || appId,
    title: manifest.title || appId,
    token,
    html,
  };
}

function remoteLoader(desktopId: string): RemoteAppResourceLoader {
  return {
    manifest: async (appId, theme, have) =>
      parseManifest(await remoteAppManifest(desktopId, appId, theme, have), appId, theme),
    resource: (appId, hash) => remoteAppResource(desktopId, appId, hash),
    bridge: (appId, token, theme) => remoteAppBridge(desktopId, appId, token, theme),
    renewToken: appId => renewRemoteAppToken(desktopId, appId),
  };
}

/** Incremental open, falling back to the legacy complete bundle. */
export async function openRemoteAppCached(
  desktopId: string,
  appId: string,
  theme: "dark" | "light",
): Promise<RemoteAppBundle> {
  try {
    return await openRemoteAppWithResources({
      scope: desktopId,
      appId,
      theme,
      loader: remoteLoader(desktopId),
    });
  }
  catch {
    return openRemoteApp(desktopId, appId, theme);
  }
}
