/**
 * Shared app lifecycle helpers for FutureOS apps.
 *
 * Kept-alive app frames stay mounted while another app (or the app list) is on
 * screen, so `document.hidden` alone cannot tell an app it is off screen:
 * FutureOS sets `window.futureApp.active` and dispatches
 * `futureapp:visibilitychange`. These helpers listen to both that event and
 * `document`'s `visibilitychange`, persist a small state snapshot across
 * hide/unload, and drive a paused-when-hidden poller.
 *
 * Usage (ES module, unbundled app):
 *   import { createLifecycle, createPoller } from "./_shared/app-lifecycle.js";
 *
 *   const lifecycle = createLifecycle({
 *     storageKey: "view",                 // scoped to futureApp.id automatically
 *     saveState: () => ({ range, selectedDay }),
 *     restoreState: (state) => { ... },
 *   });
 *
 *   const poller = createPoller(() => tick(), { intervalMs: 2000 });
 *   poller.start();
 */

/** Whether this app page is actually visible right now. */
export function appIsActive(win = typeof window !== "undefined" ? window : null) {
  const doc = win && win.document ? win.document : typeof document !== "undefined" ? document : null;
  if (doc && doc.hidden) return false;
  return !(win && win.futureApp && win.futureApp.active === false);
}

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

/**
 * Visibility-aware lifecycle with optional JSON state persistence.
 *
 * Calls `save()` (which runs `saveState()` and stores the JSON result in
 * `localStorage`) when the app hides, and `restoreState(parsed)` once at
 * startup (or whenever `load()` is called). Storage and serialization errors
 * are caught so a full or disabled localStorage never breaks the app.
 *
 * @param {{
 *   saveState?: () => unknown,
 *   restoreState?: (state: any) => void,
 *   storageKey?: string,
 *   appId?: string,
 *   storage?: Storage,
 *   onSuspend?: () => void,
 *   onResume?: () => void,
 * }} options
 */
export function createLifecycle(options = {}) {
  const win = options.window ?? (typeof window !== "undefined" ? window : null);
  const doc = options.document ?? (win && win.document ? win.document : typeof document !== "undefined" ? document : null);
  const appId = resolveAppId(win, doc, options.appId);
  const suffix = options.storageKey ? String(options.storageKey) : "state";
  const key = `futureapp:lifecycle:${appId}:${suffix}`;

  let active = appIsActive(win);
  let disposed = false;
  const storage = () => resolveStorage(options);

  /** Persist a snapshot and report whether it is safe to discard the page. */
  function persist() {
    if (disposed) return false;
    try {
      const value = typeof options.saveState === "function" ? options.saveState() : undefined;
      if (value === undefined) return true;
      const raw = JSON.stringify(value);
      if (raw === undefined) return true;
      const store = storage();
      if (!store) return false;
      store.setItem(key, raw);
      // A Storage implementation may accept a write that did not stick (for
      // example a full quota it swallows). Verify before the host unmounts.
      return store.getItem(key) === raw;
    } catch {
      // serialization (circular data) or storage (quota/disabled) errors
      return false;
    }
  }

  function save() {
    if (disposed) return null;
    try {
      const value = typeof options.saveState === "function" ? options.saveState() : undefined;
      if (value === undefined) return null;
      const raw = JSON.stringify(value);
      if (raw === undefined) return null;
      const store = storage();
      if (!store) return null;
      store.setItem(key, raw);
      return value;
    } catch {
      // serialization (circular data) or storage (quota/disabled) errors
      return null;
    }
  }

  function load() {
    try {
      const store = storage();
      if (!store) return null;
      const raw = store.getItem(key);
      if (raw == null) return null;
      const value = JSON.parse(raw);
      if (typeof options.restoreState === "function") options.restoreState(value);
      return value;
    } catch {
      // malformed JSON or unavailable storage
      return null;
    }
  }

  function clear() {
    try {
      const store = storage();
      if (store) store.removeItem(key);
    } catch {
      // ignore
    }
  }

  function sync() {
    if (disposed) return;
    const next = appIsActive(win);
    if (next === active) return;
    active = next;
    if (!active) {
      save();
      if (typeof options.onSuspend === "function") options.onSuspend();
    } else if (typeof options.onResume === "function") {
      options.onResume();
    }
  }

  const onDocumentVisibility = () => sync();
  const onHostVisibility = () => sync();
  // A reload or navigation can happen while the app is still visible, so
  // persist on pagehide/beforeunload as well as on hide.
  const onPageHide = () => save();
  // The injected runtime owns the iframe. Before releasing it, the desktop asks
  // for a flushed snapshot and only unmounts on an explicit `ok`. An app with
  // no lifecycle helper never acknowledges, so the desktop keeps it warm rather
  // than discarding unsaved form contents. The remote bridge has no register
  // hook and keeps using the visibility/pagehide path above.
  const runtime = win && win.futureApp;
  const unregister = runtime && typeof runtime.registerLifecycle === "function"
    ? runtime.registerLifecycle({ save: persist })
    : null;
  if (doc && doc.addEventListener) doc.addEventListener("visibilitychange", onDocumentVisibility);
  if (win && win.addEventListener) {
    win.addEventListener("futureapp:visibilitychange", onHostVisibility);
    win.addEventListener("pagehide", onPageHide);
    win.addEventListener("beforeunload", onPageHide);
  }

  // Restore any persisted state as soon as the app boots.
  load();

  function dispose() {
    if (disposed) return;
    disposed = true;
    if (typeof unregister === "function") unregister();
    if (doc && doc.removeEventListener) doc.removeEventListener("visibilitychange", onDocumentVisibility);
    if (win && win.removeEventListener) {
      win.removeEventListener("futureapp:visibilitychange", onHostVisibility);
      win.removeEventListener("pagehide", onPageHide);
      win.removeEventListener("beforeunload", onPageHide);
    }
  }

  return {
    key,
    get active() {
      return active;
    },
    isActive: () => active,
    save,
    load,
    clear,
    dispose,
  };
}

/**
 * Poll `fn` on an interval, pausing while the app is hidden and refreshing
 * once immediately when it becomes visible again. Calls never overlap: a
 * trigger while `fn` is still running is coalesced into one follow-up run.
 *
 * @param {() => unknown | Promise<unknown>} fn
 * @param {{
 *   intervalMs?: number,
 *   immediate?: boolean,
 *   window?: Window,
 *   document?: Document,
 *   onError?: (error: unknown) => void,
 * }} options
 */
export function createPoller(fn, options = {}) {
  const {
    intervalMs = 10000,
    immediate = true,
    onError,
  } = options;
  const win = options.window ?? (typeof window !== "undefined" ? window : null);
  const doc = options.document ?? (win && win.document ? win.document : typeof document !== "undefined" ? document : null);

  let started = false;
  let disposed = false;
  let active = appIsActive(win);
  let running = false;
  let pending = false;
  let timer = 0;

  function clearTimer() {
    if (timer) {
      clearInterval(timer);
      timer = 0;
    }
  }

  function schedule() {
    clearTimer();
    if (!started || !active || disposed) return;
    timer = setInterval(() => {
      if (active) run();
    }, intervalMs);
  }

  async function run() {
    if (disposed) return;
    if (running) {
      pending = true;
      return;
    }
    running = true;
    try {
      await fn();
    } catch (error) {
      if (typeof onError === "function") onError(error);
    } finally {
      running = false;
      if (pending && active && !disposed) {
        pending = false;
        run();
      }
    }
  }

  function sync() {
    if (!started || disposed) return;
    const next = appIsActive(win);
    if (next === active) return;
    active = next;
    if (active) {
      schedule();
      run();
    } else {
      clearTimer();
    }
  }

  const onDocumentVisibility = () => sync();
  const onHostVisibility = () => sync();

  function start() {
    if (started || disposed) return;
    started = true;
    active = appIsActive(win);
    if (doc && doc.addEventListener) doc.addEventListener("visibilitychange", onDocumentVisibility);
    if (win && win.addEventListener) win.addEventListener("futureapp:visibilitychange", onHostVisibility);
    schedule();
    if (active && immediate) run();
  }

  function stop() {
    if (!started) return;
    started = false;
    clearTimer();
    if (doc && doc.removeEventListener) doc.removeEventListener("visibilitychange", onDocumentVisibility);
    if (win && win.removeEventListener) win.removeEventListener("futureapp:visibilitychange", onHostVisibility);
  }

  function pause() {
    active = false;
    clearTimer();
  }

  function resume() {
    active = true;
    schedule();
    run();
  }

  function dispose() {
    stop();
    disposed = true;
  }

  return {
    start,
    stop,
    dispose,
    run,
    pause,
    resume,
    get active() {
      return active;
    },
    isRunning: () => running,
  };
}
