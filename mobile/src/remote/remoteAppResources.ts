import AsyncStorage from "@react-native-async-storage/async-storage";
import sha256 from "sha256-universal";
import { decodeBase64Url, encodeBase64Url } from "./codec";
import type { RemoteAppBundle, RemoteAppManifest, RemoteAppResource } from "./appTypes";

/**
 * Incremental remote app resources (`__future_remote_manifest` / asset
 * protocol). The phone keeps a content-addressed cache of static resources so
 * reopening an app sends the hashes it already has and downloads only changed
 * or missing files, then assembles the same self-contained HTML page the full
 * `open_app` bundle would have returned (including the remote bridge script).
 */
const CACHE_VERSION = 1;
const CACHE_PREFIX = "futureos.remote.app-resource.v1:";
const HASH_PATTERN = /^[a-f0-9]{64}$/;

export interface RemoteAppResourceLoader {
  manifest(
    appId: string,
    theme: "dark" | "light",
    have: readonly string[],
  ): Promise<RemoteAppManifest>;
  resource(appId: string, hash: string): Promise<Uint8Array>;
  bridge(appId: string, token: string, theme: "dark" | "light"): Promise<string>;
  renewToken(appId: string): Promise<string>;
}

interface CachedResource {
  path: string;
  hash: string;
  size: number;
  mime: string;
}

interface CachedAppMeta {
  version: number;
  revision: string;
  entry: string;
  resources: CachedResource[];
}

function scopePrefix(scope: string): string {
  return `${CACHE_PREFIX}${encodeURIComponent(scope)}:`;
}

export function remoteAppCachePrefix(scope: string, appId: string): string {
  return `${scopePrefix(scope)}${encodeURIComponent(appId)}:`;
}

function metaKey(prefix: string): string {
  return `${prefix}meta`;
}

function blobKey(prefix: string, hash: string): string {
  return `${prefix}blob:${hash}`;
}

function isHash(value: string): boolean {
  return HASH_PATTERN.test(value);
}

export function remoteResourceHash(bytes: Uint8Array): string {
  const hash = sha256();
  hash.update(bytes);
  return hash.digest("hex");
}

function bytesToBase64(bytes: Uint8Array): string {
  const encoded = encodeBase64Url(bytes);
  const standard = encoded.replace(/-/g, "+").replace(/_/g, "/");
  const padding = (4 - (standard.length % 4)) % 4;
  return standard + "=".repeat(padding);
}

function decodeUtf8(bytes: Uint8Array): string {
  return new TextDecoder().decode(bytes);
}

function dirName(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash < 0 ? "" : path.slice(0, slash);
}

/** Normalize a slash-separated path, refusing to escape above its root. */
function normalizeRelative(path: string): string | null {
  const parts: string[] = [];
  for (const segment of path.split("/")) {
    if (!segment || segment === ".") continue;
    if (segment === "..") {
      if (parts.length === 0) return null;
      parts.pop();
    } else {
      parts.push(segment);
    }
  }
  return parts.length > 0 ? parts.join("/") : null;
}

/**
 * Resolve a page/stylesheet reference to its manifest logical path. Mirrors
 * the app runtime's `assetFile`: explicit `_shared/...` paths address shared
 * files, other references stay inside the app (and a `_shared` stylesheet's
 * relative references do not cross back into the app directory).
 */
export function resolveRemoteAssetLogical(raw: string, baseDir: string): string | null {
  const value = raw.trim();
  if (!value || /^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i.test(value)) return null;
  let clean = value.split("#")[0]!.split("?")[0]!;
  try {
    clean = decodeURIComponent(clean);
  } catch {
    return null;
  }
  if (!clean) return null;
  const cleanRel = clean.replace(/^\/+/, "");
  if (cleanRel.startsWith("_shared/")) {
    const rest = normalizeRelative(cleanRel.slice("_shared/".length));
    return rest ? `_shared/${rest}` : null;
  }
  if (baseDir === "_shared" || baseDir.startsWith("_shared/")) return null;
  return normalizeRelative(baseDir ? `${baseDir}/${cleanRel}` : cleanRel);
}

async function replaceAsync(
  text: string,
  pattern: RegExp,
  replacer: (...match: string[]) => Promise<string>,
): Promise<string> {
  const matches = Array.from(text.matchAll(pattern));
  if (matches.length === 0) return text;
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

/**
 * Build the self-contained app page from cached resources, mirroring the
 * runtime's remote bundle inlining (stylesheets, scripts, images, CSS `url()`
 * assets) and installing the supplied remote bridge script.
 */
export async function assembleRemoteAppHtml(
  manifest: RemoteAppManifest,
  blobs: ReadonlyMap<string, Uint8Array>,
  bridgeScript: string,
): Promise<string> {
  const byPath = new Map<string, RemoteAppResource>();
  for (const resource of manifest.resources) byPath.set(resource.path, resource);
  const entry = byPath.get(manifest.entry);
  const entryBytes = entry ? blobs.get(entry.hash) : undefined;
  if (!entry || !entryBytes) {
    throw new Error(`remote app entry ${manifest.entry} is missing`);
  }
  const bytesAt = (logical: string | null): Uint8Array | null => {
    if (!logical) return null;
    const resource = byPath.get(logical);
    if (!resource) return null;
    return blobs.get(resource.hash) ?? null;
  };
  const textAt = (logical: string | null): string | null => {
    const bytes = bytesAt(logical);
    return bytes ? decodeUtf8(bytes) : null;
  };
  const dataUrlAt = (logical: string | null): string | null => {
    const bytes = bytesAt(logical);
    if (!bytes) return null;
    const resource = byPath.get(logical!)!;
    return `data:${resource.mime || "application/octet-stream"};base64,${bytesToBase64(bytes)}`;
  };
  const inlineCss = async (css: string, cssDir: string): Promise<string> =>
    replaceAsync(css, /url\(\s*(['"]?)([^)'"]+)\1\s*\)/gi, async (_full, _quote, raw) => {
      const logical = resolveRemoteAssetLogical(raw, cssDir);
      const data = dataUrlAt(logical);
      return data ? `url("${data}")` : `url(${raw})`;
    });

  const entryDir = dirName(manifest.entry);
  let html = decodeUtf8(entryBytes);
  html = await replaceAsync(html, /<link\b[^>]*>/gi, async (tag) => {
    const hrefMatch = /\bhref\s*=\s*["']([^"']+)["']/i.exec(tag);
    const relMatch = /\brel\s*=\s*["']([^"']*)["']/i.exec(tag);
    if (!hrefMatch || (relMatch && !/stylesheet/i.test(relMatch[1]!))) return tag;
    const logical = resolveRemoteAssetLogical(hrefMatch[1]!, entryDir);
    const css = textAt(logical);
    if (css === null) return tag;
    return "<style>\n" + await inlineCss(css, dirName(logical!)) + "\n</style>";
  });
  // Inlining turns `<script src="..." defer>` into an inline `<script defer>`,
  // and `defer`/`async` only apply to external scripts: an inlined script runs
  // immediately while the page is still parsing, so top-level DOM lookups can
  // see a partial document. Park deferred classic scripts and emit them at the
  // end of `<body>`; module scripts are deferred by the parser either way.
  const deferredScripts: string[] = [];
  html = await replaceAsync(
    html,
    /<script\b([^>]*)\bsrc\s*=\s*["']([^"']+)["']([^>]*)>\s*<\/script>/gi,
    async (tag, before, src, after) => {
      let attrs = (before + " " + after).replace(/\s+/g, " ").trim();
      const logical = resolveRemoteAssetLogical(src, entryDir);
      const js = textAt(logical);
      if (js === null) return tag;
      const safe = js.replace(/<\/script/gi, "<\\/script");
      const isModule = /(?:^|\s)type\s*=\s*(?:"module"|'module'|module)(?=\s|$)/i.test(attrs);
      const deferred = !isModule && /(?:^|\s)(?:defer|async)(?:=(?:"[^"]*"|'[^']*'|\S+))?(?=\s|$)/i.test(attrs);
      if (deferred) {
        attrs = attrs.replace(/(?:^|\s)(?:defer|async)(?:=(?:"[^"]*"|'[^']*'|\S+))?(?=\s|$)/gi, " ").replace(/\s+/g, " ").trim();
        deferredScripts.push("<script" + (attrs ? " " + attrs : "") + ">" + safe + "</script>");
        return "";
      }
      return "<script" + (attrs ? " " + attrs : "") + ">" + safe + "</script>";
    },
  );
  html = await replaceAsync(
    html,
    /(<img\b[^>]*?\bsrc\s*=\s*["'])([^"']+)(["'])/gi,
    async (full, before, src, quote) => {
      const logical = resolveRemoteAssetLogical(src, entryDir);
      const data = dataUrlAt(logical);
      return data ? before + data + quote : full;
    },
  );
  if (deferredScripts.length > 0) {
    const block = deferredScripts.join("");
    html = /<\/body\s*>/i.test(html) ? html.replace(/<\/body\s*>/i, match => block + match) : html + block;
  }
  const script = bridgeScript.replace(/<\/script/gi, "<\\/script");
  const tag = "<script>" + script + "</script>";
  if (/<\/head\s*>/i.test(html)) html = html.replace(/<\/head\s*>/i, match => tag + match);
  else html = tag + html;
  return html;
}

async function readCachedMeta(prefix: string): Promise<CachedAppMeta | null> {
  const raw = await AsyncStorage.getItem(metaKey(prefix)).catch(() => null);
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object") return null;
    const record = parsed as Record<string, unknown>;
    if (record.version !== CACHE_VERSION) return null;
    if (typeof record.entry !== "string" || !record.entry) return null;
    if (typeof record.revision !== "string") return null;
    if (!Array.isArray(record.resources)) return null;
    const resources: CachedResource[] = [];
    for (const item of record.resources) {
      if (!item || typeof item !== "object") return null;
      const row = item as Record<string, unknown>;
      if (typeof row.path !== "string" || typeof row.hash !== "string" || !isHash(row.hash)) {
        return null;
      }
      if (typeof row.size !== "number" || typeof row.mime !== "string") return null;
      resources.push({ path: row.path, hash: row.hash, size: row.size, mime: row.mime });
    }
    return {
      version: CACHE_VERSION,
      revision: record.revision,
      entry: record.entry,
      resources,
    };
  } catch {
    return null;
  }
}

async function readCachedBlob(prefix: string, hash: string): Promise<Uint8Array | null> {
  const raw = await AsyncStorage.getItem(blobKey(prefix, hash)).catch(() => null);
  if (!raw) return null;
  const bytes = decodeBase64Url(raw);
  if (!bytes) return null;
  return remoteResourceHash(bytes) === hash ? bytes : null;
}

async function saveCachedApp(
  prefix: string,
  manifest: RemoteAppManifest,
  fetched: ReadonlyMap<string, Uint8Array>,
  neededHashes: ReadonlySet<string>,
): Promise<void> {
  try {
    for (const [hash, bytes] of fetched) {
      await AsyncStorage.setItem(blobKey(prefix, hash), encodeBase64Url(bytes));
    }
    const meta: CachedAppMeta = {
      version: CACHE_VERSION,
      revision: manifest.revision,
      entry: manifest.entry,
      resources: manifest.resources.map(({ path, hash, size, mime }) => ({ path, hash, size, mime })),
    };
    await AsyncStorage.setItem(metaKey(prefix), JSON.stringify(meta));
    const keys = await AsyncStorage.getAllKeys();
    const blobPrefix = `${prefix}blob:`;
    for (const key of keys) {
      if (!key.startsWith(blobPrefix)) continue;
      const hash = key.slice(blobPrefix.length);
      if (!neededHashes.has(hash)) await AsyncStorage.removeItem(key);
    }
  } catch {
    // The cache is an optimization: a storage failure never fails an open.
  }
}

/**
 * Open a remote app through the manifest/asset cache. Fetches every resource
 * the local cache lacks, verifies its content hash, reuses unchanged cached
 * resources across opens, prunes stale blobs/metadata, and injects the current
 * session token and theme through the bridge script.
 */
export async function openRemoteAppWithResources(input: {
  scope: string;
  appId: string;
  theme: "dark" | "light";
  loader: RemoteAppResourceLoader;
}): Promise<RemoteAppBundle> {
  const { scope, appId, theme, loader } = input;
  const prefix = remoteAppCachePrefix(scope, appId);
  const meta = await readCachedMeta(prefix);
  const cachedBlobs = new Map<string, Uint8Array>();
  if (meta) {
    const hashes = Array.from(new Set(meta.resources.map(resource => resource.hash)));
    const loaded = await Promise.all(hashes.map(async hash => [hash, await readCachedBlob(prefix, hash)] as const));
    for (const [hash, bytes] of loaded) {
      if (bytes) cachedBlobs.set(hash, bytes);
    }
  }
  const have = Array.from(cachedBlobs.keys());
  const manifest = await loader.manifest(appId, theme, have);
  if (
    !manifest
    || typeof manifest.revision !== "string"
    || typeof manifest.entry !== "string"
    || !Array.isArray(manifest.resources)
  ) {
    throw new Error("remote app manifest was invalid");
  }
  const neededHashes = new Set<string>();
  for (const resource of manifest.resources) {
    if (
      !resource
      || typeof resource.path !== "string"
      || typeof resource.hash !== "string"
      || !isHash(resource.hash)
    ) {
      throw new Error("remote app manifest resource was invalid");
    }
    neededHashes.add(resource.hash);
  }
  const blobs = new Map<string, Uint8Array>();
  for (const hash of neededHashes) {
    const cached = cachedBlobs.get(hash);
    if (cached) blobs.set(hash, cached);
  }
  const fetched = new Map<string, Uint8Array>();
  const missing = Array.from(neededHashes).filter(hash => !blobs.has(hash));
  await Promise.all(missing.map(async hash => {
    const bytes = await loader.resource(appId, hash);
    if (remoteResourceHash(bytes) !== hash) {
      throw new Error(`remote app resource ${hash} did not match its content hash`);
    }
    fetched.set(hash, bytes);
    blobs.set(hash, bytes);
  }));
  await saveCachedApp(prefix, manifest, fetched, neededHashes);
  const token = await loader.renewToken(appId);
  const bridge = await loader.bridge(appId, token, theme);
  if (!bridge.trim()) throw new Error("remote app bridge was empty");
  const html = await assembleRemoteAppHtml(manifest, blobs, bridge);
  return {
    appId: typeof manifest.appId === "string" && manifest.appId ? manifest.appId : appId,
    title: typeof manifest.title === "string" && manifest.title ? manifest.title : appId,
    token,
    html,
  };
}

/** Remove every cached resource and its metadata for one app. */
export async function clearRemoteAppResourceCache(scope: string, appId: string): Promise<void> {
  const prefix = remoteAppCachePrefix(scope, appId);
  try {
    const keys = await AsyncStorage.getAllKeys();
    for (const key of keys) {
      if (key.startsWith(prefix)) await AsyncStorage.removeItem(key);
    }
  } catch {
    // Best-effort invalidation.
  }
}

/**
 * Drop cached resources for apps no longer present in a desktop's catalogue
 * (app deleted or hidden). Apps in `liveAppIds` are kept.
 */
export async function pruneRemoteAppResourceCache(
  scope: string,
  liveAppIds: Iterable<string>,
): Promise<void> {
  const keep = new Set(Array.from(liveAppIds, appId => encodeURIComponent(appId)));
  const prefix = scopePrefix(scope);
  try {
    const keys = await AsyncStorage.getAllKeys();
    for (const key of keys) {
      if (!key.startsWith(prefix)) continue;
      const rest = key.slice(prefix.length);
      const colon = rest.indexOf(":");
      if (colon < 0) continue;
      if (!keep.has(rest.slice(0, colon))) await AsyncStorage.removeItem(key);
    }
  } catch {
    // Best-effort invalidation.
  }
}
