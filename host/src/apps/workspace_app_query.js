/**
 * Shared query cache helpers for FutureOS apps.
 *
 * Data-backed apps (dashboards, monitors, lists) read the same endpoint from a
 * poller, from range switches and from explicit refresh buttons. This
 * dependency-free ES module adds one cache layer around a fetch function:
 *
 * - TTL fresh window: a cached result younger than `ttlMs` is returned without
 *   touching the network.
 * - Stale-while-revalidate window: for `staleMs` past the TTL the cached result
 *   is returned immediately while one background refresh runs.
 * - Single-flight per key: concurrent `load()` calls share the same request.
 * - `force` refresh bypasses the cache and supersedes an older in-flight
 *   request; a per-key generation counter makes sure a late response from an
 *   older request never overwrites a newer result.
 * - Optional `AbortSignal` cancels the awaiting call (and aborts the underlying
 *   request when it was the only waiter).
 * - Optional persistence of the latest small JSON result under a key prefixed
 *   with the app id (`futureapp:query:<appId>:<key>`); serialization, quota and
 *   disabled-storage errors are swallowed.
 * - `onData` / `onLoading` / `onError` callbacks and matching getters on the
 *   returned object.
 *
 * Pair it with `createPoller` from `./_shared/app-lifecycle.js` for visibility
 * aware polling instead of implementing another timer:
 *
 *   import { createLifecycle, createPoller } from "./_shared/app-lifecycle.js";
 *   import { createQuery } from "./_shared/app-query.js";
 *
 *   const query = createQuery(async ({ key, signal, force }) => {
 *     const response = await fetch(`./api/data?range=${key}${force ? "&refresh=1" : ""}`, { signal });
 *     if (!response.ok) throw new Error(`HTTP ${response.status}`);
 *     return response.json();
 *   }, {
 *     key: () => range,
 *     ttlMs: 30_000,
 *     staleMs: 10 * 60_000,
 *     persist: { maxBytes: 128 * 1024 },
 *     onData: (data, meta) => render(data, meta),
 *     onLoading: (loading) => { ... },
 *     onError: (error) => { ... },
 *   });
 *
 *   const poller = createPoller(() => query.load(), { intervalMs: 60_000 });
 *   poller.start();
 */

function resolveAppId(win, doc, explicit) {
  if (explicit) return String(explicit);
  if (win && win.futureApp && win.futureApp.id) return String(win.futureApp.id);
  if (doc && doc.documentElement && doc.documentElement.dataset && doc.documentElement.dataset.appId) {
    return String(doc.documentElement.dataset.appId);
  }
  return "app";
}

function resolveStorage(options) {
  if (options.storage) return options.storage;
  try {
    if (typeof localStorage !== "undefined") return localStorage;
  } catch {
    // access can throw when storage is disabled
  }
  try {
    if (typeof window !== "undefined" && window.localStorage) return window.localStorage;
  } catch {
    // ignore
  }
  return null;
}

function abortError() {
  const error = new Error("Aborted");
  error.name = "AbortError";
  return error;
}

function byteLength(text) {
  try {
    if (typeof TextEncoder !== "undefined") return new TextEncoder().encode(text).length;
  } catch {
    // fall through to the character count
  }
  return text.length;
}

/**
 * Create a cached query controller.
 *
 * @param {(context: { key: string, force: boolean, signal: AbortSignal }) => unknown | Promise<unknown>} fetcher
 * @param {{
 *   key?: string | (() => string),
 *   ttlMs?: number,
 *   staleMs?: number,
 *   persist?: boolean | { key?: string, appId?: string, storage?: Storage, maxBytes?: number },
 *   appId?: string,
 *   window?: Window,
 *   document?: Document,
 *   storage?: Storage,
 *   now?: () => number,
 *   onData?: (data: any, meta: { key: string, fromCache: boolean, stale: boolean, updatedAt: number }) => void,
 *   onLoading?: (loading: boolean, meta: { key: string }) => void,
 *   onError?: (error: unknown, meta: { key: string }) => void,
 * }} options
 */
export function createQuery(fetcher, options = {}) {
  if (typeof fetcher !== "function") {
    throw new TypeError("createQuery requires a fetcher function");
  }
  const ttlMs = Math.max(0, Number.isFinite(Number(options.ttlMs)) ? Number(options.ttlMs) : 30_000);
  const staleMs = Math.max(0, Number.isFinite(Number(options.staleMs)) ? Number(options.staleMs) : 0);
  const now = typeof options.now === "function" ? options.now : () => Date.now();
  const win = options.window ?? (typeof window !== "undefined" ? window : null);
  const doc =
    options.document ??
    (win && win.document ? win.document : typeof document !== "undefined" ? document : null);
  const appId = resolveAppId(win, doc, options.appId);

  const persistOption = options.persist;
  const persistEnabled = persistOption === true || (typeof persistOption === "object" && persistOption !== null);
  const persistConfig =
    typeof persistOption === "object" && persistOption !== null ? persistOption : {};
  const persistAppId = persistConfig.appId ? String(persistConfig.appId) : appId;
  const maxBytes = Number.isFinite(Number(persistConfig.maxBytes))
    ? Number(persistConfig.maxBytes)
    : 64 * 1024;
  const storageFor = () => persistConfig.storage ?? options.storage ?? resolveStorage(options);
  const storageKeyFor = (key) =>
    `futureapp:query:${persistAppId}:${persistConfig.key ? `${persistConfig.key}:${key}` : key}`;

  const keyOption = options.key;
  function resolveKey(explicit) {
    const raw =
      explicit !== undefined && explicit !== null
        ? explicit
        : typeof keyOption === "function"
          ? keyOption()
          : (keyOption ?? "default");
    return String(raw);
  }

  const entries = new Map();
  let lastKey = null;
  let disposed = false;

  function entryFor(key) {
    let entry = entries.get(key);
    if (!entry) {
      entry = { hasData: false, data: undefined, updatedAt: 0, error: null, generation: 0, inflight: null };
      entries.set(key, entry);
    }
    return entry;
  }

  function emitData(data, meta) {
    if (disposed || typeof options.onData !== "function") return;
    try {
      options.onData(data, meta);
    } catch {
      // an app callback must never corrupt cache state
    }
  }

  function emitLoading(loading, key) {
    if (disposed || typeof options.onLoading !== "function") return;
    try {
      options.onLoading(loading, { key });
    } catch {
      // ignore
    }
  }

  function emitError(error, key) {
    if (disposed || typeof options.onError !== "function") return;
    try {
      options.onError(error, { key });
    } catch {
      // ignore
    }
  }

  function readPersisted(key) {
    if (!persistEnabled) return null;
    try {
      const storage = storageFor();
      if (!storage) return null;
      const raw = storage.getItem(storageKeyFor(key));
      if (raw == null) return null;
      const parsed = JSON.parse(raw);
      if (
        !parsed ||
        typeof parsed !== "object" ||
        typeof parsed.at !== "number" ||
        !Number.isFinite(parsed.at) ||
        !Object.prototype.hasOwnProperty.call(parsed, "data")
      ) {
        return null;
      }
      return { at: parsed.at, data: parsed.data };
    } catch {
      // malformed JSON or unavailable storage
      return null;
    }
  }

  function writePersisted(key, data, at) {
    if (!persistEnabled || disposed) return;
    try {
      const raw = JSON.stringify({ at, data });
      if (raw === undefined) return;
      if (maxBytes >= 0 && byteLength(raw) > maxBytes) return;
      const storage = storageFor();
      if (!storage) return;
      storage.setItem(storageKeyFor(key), raw);
    } catch {
      // quota, circular data or disabled storage
    }
  }

  function removePersisted(key) {
    if (!persistEnabled) return;
    try {
      const storage = storageFor();
      if (storage) storage.removeItem(storageKeyFor(key));
    } catch {
      // ignore
    }
  }

  function ensureEntry(key) {
    const entry = entryFor(key);
    if (!entry.hasData && !entry.inflight) {
      const saved = readPersisted(key);
      if (saved) {
        entry.hasData = true;
        entry.data = saved.data;
        entry.updatedAt = saved.at;
      }
    }
    return entry;
  }

  function startRequest(key, entry, force) {
    if (entry.inflight && !force) return entry.inflight;
    if (entry.inflight) {
      const previous = entry.inflight;
      entry.generation += 1;
      entry.inflight = null;
      try {
        previous.controller.abort();
      } catch {
        // ignore
      }
    } else {
      entry.generation += 1;
    }
    const generation = entry.generation;
    const controller = new AbortController();
    const request = { key, entry, controller, generation, waiters: 0, settled: false, promise: null };
    entry.inflight = request;
    emitLoading(true, key);
    let pending;
    try {
      pending = Promise.resolve(fetcher({ key, force: !!force, signal: controller.signal }));
    } catch (error) {
      pending = Promise.reject(error);
    }
    request.promise = pending.then(
      (data) => {
        request.settled = true;
        if (entry.inflight === request) entry.inflight = null;
        if (disposed || entry.generation !== generation) return data;
        entry.hasData = true;
        entry.data = data;
        entry.updatedAt = now();
        entry.error = null;
        writePersisted(key, data, entry.updatedAt);
        emitData(data, { key, fromCache: false, stale: false, updatedAt: entry.updatedAt });
        emitLoading(false, key);
        return data;
      },
      (error) => {
        request.settled = true;
        if (entry.inflight === request) entry.inflight = null;
        if (!disposed && entry.generation === generation) {
          entry.error = error;
          emitError(error, key);
          emitLoading(false, key);
        }
        throw error;
      },
    );
    // Background stale refreshes have no awaiter: keep rejections handled while
    // still letting `load()`'s waiter see them through `request.promise`.
    request.promise.catch(() => {});
    return request;
  }

  function waitForRequest(request, entry, key, signal) {
    request.waiters += 1;
    return new Promise((resolvePromise, rejectPromise) => {
      let done = false;
      const cleanup = () => {
        if (signal) signal.removeEventListener("abort", onAbort);
      };
      const release = () => {
        request.waiters = Math.max(0, request.waiters - 1);
      };
      function onAbort() {
        if (done) return;
        done = true;
        cleanup();
        release();
        if (request.waiters === 0 && !request.settled && entry.inflight === request) {
          entry.generation += 1;
          entry.inflight = null;
          try {
            request.controller.abort();
          } catch {
            // ignore
          }
          emitLoading(false, key);
        }
        rejectPromise(abortError());
      }
      if (signal) {
        if (signal.aborted) {
          onAbort();
          return;
        }
        signal.addEventListener("abort", onAbort, { once: true });
      }
      request.promise.then(
        (value) => {
          if (done) return;
          done = true;
          cleanup();
          release();
          resolvePromise(value);
        },
        (error) => {
          if (done) return;
          done = true;
          cleanup();
          release();
          rejectPromise(error);
        },
      );
    });
  }

  function load(callOptions = {}) {
    if (disposed) return Promise.resolve(undefined);
    const key = resolveKey(callOptions.key);
    lastKey = key;
    const force = !!callOptions.force;
    const signal = callOptions.signal;
    if (signal && signal.aborted) return Promise.reject(abortError());
    const entry = ensureEntry(key);
    if (entry.hasData && !force) {
      const age = Math.max(0, now() - entry.updatedAt);
      if (age <= ttlMs) {
        emitData(entry.data, { key, fromCache: true, stale: false, updatedAt: entry.updatedAt });
        return Promise.resolve(entry.data);
      }
      if (age <= ttlMs + staleMs) {
        emitData(entry.data, { key, fromCache: true, stale: true, updatedAt: entry.updatedAt });
        if (!entry.inflight) startRequest(key, entry, false);
        return Promise.resolve(entry.data);
      }
    }
    const request = startRequest(key, entry, force);
    return waitForRequest(request, entry, key, signal);
  }

  function force(callOptions = {}) {
    return load({ ...callOptions, force: true });
  }

  function peek(explicitKey) {
    const key = resolveKey(explicitKey);
    const entry = entries.get(key);
    if (entry && entry.hasData) return entry.data;
    const saved = readPersisted(key);
    return saved ? saved.data : undefined;
  }

  function invalidate(explicitKey) {
    const key = resolveKey(explicitKey);
    const entry = entries.get(key);
    if (entry) {
      entry.generation += 1;
      if (entry.inflight) {
        const request = entry.inflight;
        entry.inflight = null;
        try {
          request.controller.abort();
        } catch {
          // ignore
        }
        emitLoading(false, key);
      }
      entry.hasData = false;
      entry.data = undefined;
      entry.updatedAt = 0;
      entry.error = null;
    }
    removePersisted(key);
  }

  function getState(explicitKey) {
    const key = explicitKey !== undefined ? resolveKey(explicitKey) : (lastKey ?? resolveKey());
    const entry = entries.get(key);
    return {
      key,
      data: entry && entry.hasData ? entry.data : undefined,
      loading: !!(entry && entry.inflight),
      error: entry ? entry.error : null,
      updatedAt: entry && entry.hasData ? entry.updatedAt : 0,
    };
  }

  function dispose() {
    if (disposed) return;
    disposed = true;
    for (const entry of entries.values()) {
      entry.generation += 1;
      if (entry.inflight) {
        const request = entry.inflight;
        entry.inflight = null;
        try {
          request.controller.abort();
        } catch {
          // ignore
        }
      }
    }
  }

  return {
    load,
    force,
    peek,
    invalidate,
    getState,
    dispose,
    get key() {
      return lastKey ?? resolveKey();
    },
    get data() {
      return getState().data;
    },
    get loading() {
      return getState().loading;
    },
    get error() {
      return getState().error;
    },
    get updatedAt() {
      return getState().updatedAt;
    },
  };
}
