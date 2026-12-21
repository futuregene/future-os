# Shared app components

Reusable frontend and backend helpers that belong to more than one FutureOS app
live here, in the same single workspace repository as the apps.

- From an app page or client-side asset, reference a file as
  `_shared/<path>` (for example `_shared/theme.css`); the app runtime resolves
  that prefix to this directory.
- From an app's `server.ts`, import it with a relative path such as
  `../shared/<file>.ts` (the workspace root is one level above every app
  subdirectory).

## `render-budget.js` — canvas / WebGL / 3D apps

A phone runs apps in a real WebView, so the phone itself renders every frame;
an uncapped `requestAnimationFrame` loop on a 120 Hz display can overheat it.
This dependency-free ES module provides the budget and loop used by the voxel
castle (33% → 6.4% WebView CPU, Thermal 3 → 2 on a phone):

- `detectRenderBudget()` returns `{ coarse, narrow, reducedMotion, dprCap, fps, shadowSize }`.
  Touch devices default to 30 fps / 1.3× DPR / 1024 shadows, narrow windows to
  60 fps / 1.6× / 2048, desktop to 60 fps / 2× / 4096. Every value can be
  overridden through the options argument.
- `createRenderLoop(render, { fps, idleMs, isBusy })` runs a capped rAF loop.
  It parks after `idleMs` (default 20 s) without interaction unless `isBusy()`
  is true, and pauses while the app is hidden — both `document.hidden` and
  FutureOS's `futureApp.active` / `futureapp:visibilitychange` count. Pointer,
  key, wheel, touch and resize events wake it automatically. Returns
  `{ start, stop, wake, setFps, dispose, running, active, idle }`.
- `nextPaint()` resolves after two animation frames, so a loading veil can
  paint before heavy WebGL setup starts.

Import paths:

- Bundled app (esbuild): `import { detectRenderBudget, createRenderLoop, nextPaint } from '../shared/render-budget.js';`
  (esbuild resolves the workspace `shared/` at build time and bundles it).
- Unbundled app: `./_shared/render-budget.js` from the app root, or
  `../_shared/render-budget.js` from `src/`.

## Heavy canvas / 3D app recipe

1. **Vendor and bundle.** The app CSP blocks CDNs, so put the library in the app
   (for example `vendor/three.module.min.js`) and import it locally. Keep
   editable source in the app root and `src/`; build one ESM bundle with
   esbuild (wrapper `build.sh` in the app):

   ```sh
   npx --yes esbuild app.js --bundle --format=esm --minify --target=es2020 --legal-comments=none --outfile=dist/app.js
   ```

   Link `./dist/app.js` in `index.html` with `<link rel="modulepreload" href="./dist/app.js">`
   and commit `dist/app.js` so opening the app needs no build step. Re-run
   `build.sh` after every source edit and check the bundle actually changed.
2. **Paint the loading state first.** Put the veil/status DOM directly in
   `index.html`; `await nextPaint()` before creating the renderer, between heavy
   build stages and before the first frame, then hide the veil after the first
   rendered frame. Show a readable message if WebGL fails, and handle
   `webglcontextlost` / `webglcontextrestored` by redrawing.
3. **Spend pixels by device tier.** Use `detectRenderBudget()` for DPR, frame
   rate and shadow-map size (`renderer.setPixelRatio(Math.min(devicePixelRatio, budget.dprCap))`).
   On touch, start the first frame at 1× DPR, then raise it to the cap after a
   couple of frames; stop auto-orbit after a while (~100 s) so the idle park can
   reach 0 fps. Update the budget on resize/orientationchange.
4. **Mobile controls and motion.** Keep tap targets ≥ 44 px, support drag,
   pinch/wheel zoom and keyboard, widen the camera FOV on portrait screens, and
   honour `prefers-reduced-motion` (skip intro/auto-orbit).
5. **Verify.** Run `future app check <id>`, test at ~375 px and in touch
   emulation, and confirm the committed bundle contains the latest source.

## `app-lifecycle.js` — visibility, state persistence and polling

Kept-alive app frames stay mounted while another app or the list is on screen,
so `document.hidden` alone is not enough: FutureOS sets `window.futureApp.active`
and dispatches `futureapp:visibilitychange`. This dependency-free ES module
handles both that event and `document`'s `visibilitychange`:

- `createLifecycle({ saveState, restoreState, storageKey, appId, onSuspend, onResume })`
  restores persisted state at startup, saves `JSON.stringify(saveState())` to
  `localStorage` under `futureapp:lifecycle:<appId>:<storageKey>` when the app
  hides, and calls `onSuspend` / `onResume` on visibility changes. Storage and
  serialization errors are caught. When `window.futureApp.registerLifecycle` is
  available it registers a flusher with the runtime. The desktop sends
  `future-app:flush-state` before releasing a hidden iframe; the helper writes
  its snapshot immediately and verifies it with a read-back, and the runtime
  replies `future-app:state` with `{ requestId, registered, ok }` to the parent.
  Only an explicit `registered: true, ok: true` lets the desktop discard the
  page. A missing/flaky storage write, serialization error, or a page without
  this registration stays mounted instead of losing unsaved input. The
  acknowledgement covers in-process suspension only: `localStorage` is still
  cleared when the app service restarts. Returns `{ key, active, isActive, save,
  load, clear, dispose }`.
- `createPoller(fn, { intervalMs, immediate, onError })` runs `fn` on an
  interval, pauses while hidden, refreshes once immediately on show, and never
  runs two calls concurrently (a trigger during a call is coalesced into one
  follow-up). Returns `{ start, stop, dispose, run, pause, resume, active,
  isRunning }`.

```js
// app.js (loaded as an ES module)
import { createLifecycle, createPoller } from "./_shared/app-lifecycle.js";

const lifecycle = createLifecycle({
  storageKey: "view",
  saveState: () => ({ range, selectedDay }),
  restoreState: (state) => { /* apply saved state */ },
});
const poller = createPoller(() => load(), { intervalMs: 60_000 });
poller.start();
```

`appId` defaults to `window.futureApp.id`, so persisted keys stay scoped per app.

## `app-query.js` — cached queries, stale refresh and persistence

Data-backed apps (dashboards, monitors, lists) read the same endpoint from a
poller, from range switches and from an explicit refresh button. This
dependency-free ES module wraps that fetch in one cache layer:

- `createQuery(fetcher, { key, ttlMs, staleMs, persist, appId, onData, onLoading, onError })`
  returns `{ load, force, peek, invalidate, getState, dispose, key, data,
  loading, error, updatedAt }`.
- `fetcher` receives `{ key, force, signal }` and returns the data (or a
  promise). The request is passed the `AbortSignal`, so `fetch(url, { signal })`
  participates in cancellation.
- **TTL + stale window.** A cached result younger than `ttlMs` (default 30 s)
  is returned without a request. For `staleMs` past that, `load()` resolves the
  cached result immediately and starts one background refresh (single-flight);
  older results wait for the fresh fetch.
- **Single-flight and force.** Concurrent `load()` calls for the same key share
  one request. `force()` / `load({ force: true })` bypasses the cache and
  supersedes an in-flight request; a per-key generation counter drops late
  responses from older requests so they never overwrite newer data.
- **Cancellation.** `load({ signal })` rejects with an `AbortError` when the
  signal aborts; when that caller was the only waiter the underlying request
  signal is aborted too. An already-aborted signal starts no request.
- **Callbacks and state.** `onData(data, { key, fromCache, stale, updatedAt })`,
  `onLoading(loading, { key })` and `onError(error, { key })` fire alongside
  the returned object's `data` / `loading` / `error` / `updatedAt` getters.
  `peek(key)` reads cached data, `invalidate(key)` clears memory and storage
  (and ignores in-flight responses), and `dispose()` aborts requests and
  silences callbacks.
- **Optional persistence.** `persist: true` or
  `persist: { key, appId, storage, maxBytes }` stores the latest small JSON
  result (`maxBytes` default 64 KiB) in `localStorage` under
  `futureapp:query:<appId>:<key>` (with `persist.key` inserted before `<key>`).
  Malformed JSON, circular data, quota errors and disabled storage are caught;
  `persist: false` (the default) turns persistence off.
- **Visibility-aware polling.** Pair `load` with `createPoller` from
  `app-lifecycle.js` instead of writing another timer.

```js
// app.js (loaded as an ES module)
import { createLifecycle, createPoller } from "./_shared/app-lifecycle.js";
import { createQuery } from "./_shared/app-query.js";

let range = "7d";
const query = createQuery(async ({ key, force, signal }) => {
  const params = new URLSearchParams({ range: key, tz: String(-new Date().getTimezoneOffset()) });
  if (force) params.set("refresh", "1");
  const response = await fetch(`./api/overview?${params.toString()}`, { signal });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  return response.json();
}, {
  key: () => range,
  ttlMs: 30_000,
  staleMs: 10 * 60_000,
  persist: { maxBytes: 128 * 1024 },
  onData: (data) => render(data),
  onError: (error) => showError(error),
});

const poller = createPoller(() => query.load(), { intervalMs: 60_000 });
poller.start();

refreshButton.addEventListener("click", () => query.force());
```

Import paths:

- Unbundled app: `./_shared/app-query.js` from the app root, or
  `../_shared/app-query.js` from `src/`.
- Bundled app (esbuild): `../shared/app-query.js`.

## `chunked-response.ts` + `chunked-fetch.js` — large responses over remote

The remote bridge carries one app HTTP response in a single message and caps it
at 512 KiB raw (base64 adds a third on the wire): larger responses fail with
`app response is ... bytes, above the ... remote limit` even though localhost
works. These helpers split a payload into 350 KB parts and reassemble it in the
browser.

Server (`server.ts`, standard library):

```ts
import { chunkedResponse } from "../shared/chunked-response.ts";

if (req.path === "/page") {
  const html = await buildPage();
  return chunkedResponse(Buffer.from(html, "utf8"), req.query, {
    contentType: "text/html; charset=utf-8",
    gzip: req.query.get("gz") === "1",
  });
}
```

It sets `x-app-parts` (total parts) and `x-app-gzip: 1` when compressed;
`part=N` returns raw chunk bytes. Client:

```js
import { fetchChunkedText, fetchChunkedJson } from "../shared/chunked-fetch.js";
// unbundled app: "./_shared/chunked-fetch.js"
const html = await fetchChunkedText("./api/page");
```

`fetchChunkedText` tries gzip when `DecompressionStream` exists and retries
uncompressed (some WebViews lack it), joins parts as bytes before UTF-8
decoding, and has `fetchChunkedBytes` / `fetchChunkedJson` companions.

## Remote incremental resources (`_shared/` included)

Remote clients can sync an app's static files by content hash instead of
re-downloading the whole inlined HTML page. The app runtime exposes:

- `GET /a/<id>/__future_remote_manifest?theme=…&have=<sha256,...>` — the
  resource inventory (`{ path, hash, size, mime, url }`) plus `revision`,
  `entry`, `missing` and `unchanged`. `_shared/<path>` files appear with their
  logical `_shared/...` path and are hashed like app files. The response
  supports `If-None-Match: W/"<revision>"` (`304`).
- `GET /a/<id>/__future_remote_asset/<sha256>` — immutable content-addressed
  bytes (`ETag: "<hash>"`, `304` on `If-None-Match`; malformed or unknown
  hashes are `404`).
- `GET /a/<id>/__future_remote_bridge?token=…&theme=…` — the remote bridge
  script (token, theme, fetch/XHR override, element picker) with
  `Cache-Control: no-store`, used by incremental clients that assemble the
  page themselves.

Clients keep a hash → bytes cache, send cached hashes as `have`, and fetch only
`missing` hashes; any change to an app or `_shared/` asset changes only its
hash and the manifest `revision`. The existing full bundle
(`/a/<id>/__future_remote`) is unchanged for older clients, and
`GET /__apps/remote-resource-cache` reports the runtime's resource cache
statistics. Remote commands `app_manifest`, `app_resource` (one resource per
call, body base64url, capped at 512 KiB) and `app_bridge` expose this protocol
to paired clients; clients validate hashes, reuse unchanged blobs, expire the
cache on manifest failure or deletion, and fall back to `open_app` on failure.

## App UI kit (`app-ui.js`, `app-chart.js`, `app-table.js`, `app-form.js`)

Dependency-free browser helpers for common app surfaces. They are copied to
`shared/` and available as `_shared/app-*.js`:

- `app-ui.js`: `el(tag, props, children)`, `button(label, onClick, options)`,
  `field(label, input)`, `toast(message, { durationMs })`, `mount(root, node)`.
- `app-chart.js`: `downsampleSeries(values, maxPoints)`, `linePoints(...)`,
  `sparkline(values, options)` and `seriesSummary(values)` for finite,
  bounded SVG trends.
- `app-table.js`: `windowRows(rows, { offset, limit })`, `pageInfo`,
  `sortRows(rows, valueOf, direction)` and `createTable` for virtual windows
  without mutating source arrays.
- `app-form.js`: `readForm(form, schema)`, `validateForm(values, schema)` and
  `showFormErrors(form, errors)` for required/range/pattern validation.

## App runtime SDK (`app-storage.js`, `app-tasks.js`, `app-diagnostics.js`)

- `app-storage.js`: `createStorage({ appId, prefix, storage, maxBytes })`
  namespaces JSON values, bounds stored size and degrades when storage is full.
- `app-tasks.js`: `runPool(tasks, concurrency)` bounds concurrent async work;
  `createBackgroundTasks({ intervalMs, isVisible })` coalesces scheduled jobs
  and pauses when the app is hidden.
- `app-diagnostics.js`: `createDiagnostics({ appId, maxErrors })` records timing
  marks, counters and recent errors; `summarizeTimings(samples)` reports
  count/min/median/p95/max.

All seven files are installed automatically into the shared workspace, alongside
`app-lifecycle.js` and `app-query.js`.

## Wrapping an existing local web page / service

Recipe for apps like “把本地 X 的管理页放进应用”:

1. **Proxy through `server.ts`.** The page cannot call `127.0.0.1` directly
   (cross-origin, CSP, upstream auth). Read the local URL/key on the server,
   forward method/body/selected headers through `/api/proxy/*` with a timeout,
   set upstream auth server-side, strip hop-by-hop headers (`host`, `origin`,
   `referer`, `cookie`, `connection`, `content-length`, `transfer-encoding`,
   `accept-encoding`, `authorization`), and return `cache-control: no-store`.
   Add a `/api/status` health probe; poll it, show an "upstream down" fallback
   with summary/retry, and pause polling while the app is off screen.
2. **Always ship a no-Service-Worker path.** A Service Worker is the cleanest
   wrapper on desktop (`/embed/*` → `/api/proxy/*`, rewrite absolute paths,
   drop upstream `content-security-policy` / `x-frame-options`), but the remote
   desktop WebView may not provide `navigator.serviceWorker`. Detect it and
   fall back to backend HTML inlining: fetch the upstream page, inline CSS,
   scripts and images, rewrite absolute paths to the proxy prefix, and write
   the result into an iframe. Support `?inline=1` to force this path for tests.
3. **Inlining pitfalls.** Rewrite absolute paths through a placeholder first so
   they are not prefixed twice. Escape `</script` inside inlined JS as
   `<\/script`. Insert deferred/async scripts before the **last** `</body>`
   (case-insensitive) — the first match can sit inside a JS string template.
   Skip multi-megabyte fonts (let system fonts render) and cache the built page
   for a short time.
4. **Give each iframe navigation a fresh realm.** Reusing one iframe with
   `document.open()/write()` keeps the JS realm, so the page's top-level
   `const`/`let` throw "has already been declared" on the second page (chat and
   Markdown init break). Replace the iframe element per navigation, guard stale
   fetches with a sequence number, and inject a small shim into `<head>` that:
   - overrides `localStorage` with a parent-owned key/value store (remote
     WebView storage may not persist; fall back to `sessionStorage` in the
     shell) so keys, theme and chat history survive navigations;
   - routes `fetch` and `EventSource` through the parent page's `fetch` (that
     is where FutureOS injects the app Authorization header), including a
     streaming SSE parser for EventSource;
   - turns internal link clicks into `postMessage` navigation handled by the
     shell;
   - syncs the app theme (`futureapp:themechange` → frame root `data-theme`).
5. **Test the degraded path explicitly.** Open the app with `?inline=1` (or
   headless Chrome with `navigator.serviceWorker` hidden and
   `DecompressionStream` deleted), and verify gzip and raw chunk loading,
   navigation, theme persistence, storage and zero console errors.
