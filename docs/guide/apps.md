# Apps

An app is a small local app: an HTML/JS page plus an optional TypeScript
backend, stored in one directory under `~/.future/apps/`. The desktop lists
them behind one entry in the rail (between scheduled tasks and remote) and
opens an app in the main column; the agent creates and validates them with
`future app`. There is no build step, no packaging and no registration.

**Apps are on by default.** A fresh install shows the entry and installs the
`future-app` skill plus five starter apps (System resources, Token usage,
Minesweeper, Daily toolkit, Quick reference); turning them off in Settings → Apps hides the
entry, stops the service and removes the skill from the agent's skill
directory.

The design decision that shapes everything else: **one service hosts every
app**, on one loopback port, and an app is a path prefix on it. A second
Python/Node process per app would multiply startup cost, ports and failure
modes for no benefit — apps are small, and they are trusted code running as
the user.

```
http://127.0.0.1:<ephemeral>/a/<id>/          static entry + assets
http://127.0.0.1:<ephemeral>/a/<id>/api/...   the app's server.ts
http://127.0.0.1:<ephemeral>/__apps/*         supervisor control plane
```

## On disk

See [directory layout](directory-layout.md#futureapps--local-apps) for the
full map. `~/.future/apps/` itself is one FutureOS workspace and one Git
repository shared by every app: each app is a subdirectory `<id>/`, starter
apps live beside custom ones, and the root holds `AGENTS.md`, `shared/` for
common page components and backend helpers, and `.gitignore`. App pages fetch
shared assets as `_shared/<path>` (mapped to `shared/`), while a backend can
import `../shared/<file>`.

The two per-app files that matter:

`~/.future/apps/<id>/app.json`

```json
{
  "id": "system-monitor",
  "title": "系统资源",
  "description": "实时 CPU、GPU 与内存占用",
  "icon": "gauge",
  "entry": "index.html",
  "backend": "server.ts",
  "createdAt": "2026-12-14T10:00:00Z",
  "version": 1,
  "actions": [
    {
      "id": "refresh",
      "title": "Refresh",
      "description": "Re-read the latest data",
      "method": "POST",
      "path": "/api/refresh"
    }
  ]
}
```

- `id` must equal the directory name, and is the URL segment:
  `^[a-z0-9][a-z0-9-]{1,47}$` (kebab, 2–48 chars).
- `entry` and `backend` are relative paths inside the app; `..` and absolute
  paths are refused, and the file must exist.
- `backend` is omitted for a page-only app (`nebula` is one).
- `actions` is optional and lists the actions the agent or CLI can invoke by
  id (`future app actions <id>` / `future app action <id> <action>`). Each
  action's `id` is unique per app (1–48 lowercase letters, digits and dashes),
  `method` defaults to `GET` and must be `GET`, `POST`, `PUT`, `PATCH` or
  `DELETE`, and `path` must be an app-local backend path starting with `/api/`
  (no `..` segments, `//`, `#` or whitespace). `title` (≤80) and `description`
  (≤240) are optional. Actions require a `backend`; any invalid or duplicate
  declaration fails manifest validation, so `future app check` reports it.
- `isolate` (optional, default `false`) runs this app's `server.ts` in its own
  worker thread instead of the shared host event loop — see "Worker isolation"
  under the service below.
- `icon` is a name from a fixed list (`host/src/apps/` → `appIcons.ts`);
  unknown names fall back to the generic glyph. An unknown icon must never break
  the list.
- `AGENTS.md` at the apps root tells the agent that every app has its own
  subdirectory and that a modification request names the target app id, so it
  edits only that app. `shared/` holds cross-app components and utilities used
  through `_shared/` or `../shared/`.

`~/.future/apps/apps.json` holds only UI state — pinned ids in pin order and
each app's last-open time. Which apps exist is always the directory scan, so
writing a directory is all it takes to add one.

### Lite apps

An app may declare itself **lite** instead of shipping a page: FutureOS paints
the declared components natively (no iframe, no `index.html`, no frontend
JavaScript). The field is optional, so ordinary HTML/JS apps are unchanged:

```json
{
  "id": "quick-reference",
  "title": "Quick reference",
  "icon": "book",
  "version": 1,
  "lite": {
    "title": "At a glance",
    "refreshSeconds": 30,
    "components": [
      { "type": "metric", "label": "Open issues", "unit": "items", "source": { "api": "/api/summary", "path": "issues.open" } },
      { "type": "text", "title": "Note", "text": "Reads this app's own backend." },
      { "type": "list", "title": "Next steps", "items": ["Check today's logs"] },
      { "type": "table", "title": "Rows", "columns": ["Key", "Value"], "rows": [["a", 1]] },
      { "type": "bar", "title": "Counts", "items": [{ "label": "A", "value": 3 }] },
      { "type": "line", "title": "Trend", "points": [1, 2, 3] }
    ]
  }
}
```

- Supported component types are `metric`, `text`, `list`, `table`, `bar` and
  `line` (all read-only). Unknown fields or component types fail validation.
  A lite app lists 1–32 components; `lite.title` is optional (≤80 chars) and
  `lite.refreshSeconds` is optional (5–3600, absent means manual refresh).
- Every component carries **either** inline data **or** exactly one `source`,
  never both or neither. `source.api` is an app-local read-only route starting
  with `/api/` (no `..`, `//`, `#` or whitespace) and requires `backend`.
  `source.path` is an optional dot-separated selection into the JSON answer
  (`summary.today.tokens`, `rows.0.value`; segments `[A-Za-z0-9_-]+`, ≤160
  chars). The runtime GETs it with the app's normal per-app session; writes are
  not possible from a lite frame.
- Inline limits: metric `label` 1–60, `unit` ≤16, `hint` ≤160, `value` a
  string/number/bool ≤80; text 1–2000 (newlines and tabs allowed); list ≤50
  items of ≤200 chars each; table 1–8 columns (≤40 chars) and ≤100 rows where
  every row has exactly the declared column count, cells ≤200; bar ≤50 items
  with a ≤60-char label and a finite value; line ≤200 finite points. All
  single-line fields reject control characters.
- `entry` is not requested for a lite app, so `index.html` need not exist and
  is not checked; `backend` is still validated normally when present.
- `future app check` treats a lite app as follows: manifest validation is the
  whole check for a static lite app (no service started), while a lite app
  with a backend also checks backend health, requires every distinct
  `source.api` to be an advertised `GET` route, and fetches each one expecting
  a 2xx JSON response.
- The desktop renders lite apps in `LiteAppFrame`: semantic light/dark theme
  tokens, a responsive 1/2/3-column grid, loading/empty/error states, a refresh
  button and optional active-only auto-refresh. Lite apps never use the iframe
  path or a kept-alive slot. Its toolbar also carries Modify and the history /
  undo controls when the frame is given `onSendModify` and a history adapter
  (local apps use the shared apps repository by default): Modify opens a
  plain-text composer with optional pasted-image attachments, sends the same
  `Modify the app …` message through `onSendModify`, and closes; History reuses
  `AppHistoryButton`/`AppHistoryDialog`/`AppUndoButton` with the same dry-run
  preview, forward-commit rollback and undo-last-change flow, then refreshes the
  lite data and list snapshot. Both entries are hidden while the app is still
  building/draft, and lite cards in the list carry a `Lite` badge.
- On the **mobile**, a paired desktop's lite app is rendered natively by
  `LiteAppView` with React Native views (no WebView): inline components paint
  immediately, while sourced components mint an app session through
  `renew_app_token` and read each `source.api` over `app_http`, with loading,
  empty, invalid-data and per-source error states. The app header keeps back,
  refresh and (when the host advertises `apps_edit_v1` and the app is not a
  draft) Modify. Modify opens the shared draggable bottom composer as a
  plain-text request with optional image attachments: a lite app has no DOM
  elements to annotate, so there is no element picker or Add button. Sending
  reuses the normal `prepare_app_modify` conversation flow, sends the same
  `Modify the app …` prompt naming the lite app's title and id (or the
  image-only prompt when no text was entered), then closes and clears the
  composer. Ordinary HTML apps still take the WebView bundle/manifest path
  and their element-annotation flow.

### Save an artifact as an app

Text and HTML conversation artifacts can be turned into a page-only local app
in one step from the desktop artifact detail panel (**Save as app**). The
button is offered for text/code/markdown/HTML artifacts (file-backed or inline
`content`) and hidden for images, PDFs and empty artifacts.

- **Host API:** `future_host::apps::save_as_app(title, html)` (alias
  `create_from_html`; byte variant `save_as_app_bytes` rejects invalid UTF-8)
  writes a new app directory with `app.json`
  (`id`, `title`, `entry: "index.html"`, `version: 1`, `draft: false`, no
  `backend`) and `index.html` (executable inline `<script>` blocks become
  adjacent `saved-script-N.js` files and inline `on*=` attributes become
  `data-future-saved-handler` bindings in `saved-handlers.js`, so the app CSP
  `script-src 'self'` allows both), commits it to the shared apps workspace
  (best effort) and returns the new app id.
- **Id and conflicts:** the id is a lowercase kebab slug of the title
  (max 40 chars, non-ASCII-only titles fall back to `app`); if the directory
  already exists a `-2`, `-3`, … suffix is appended and the id stays within the
  48-character limit. The directory is claimed with an atomic `create_dir`, so
  an existing app is never overwritten. Titles are trimmed, capped at 80
  characters, and blank titles become `Saved app`.
- **Content rules:** UTF-8 text only, non-empty, no NUL characters, at most
  2 MiB. A complete HTML document (`<!doctype html>` / `<html>`) is stored
  verbatim; an HTML fragment is wrapped in a minimal responsive document with
  the escaped title; plain text is HTML-escaped inside a `<pre>` so it renders
  readably without executing markup.
- **Desktop wiring:** the `apps_save_as_app` Tauri command invokes the host
  function. `ArtifactDetailPanel` calls it with the artifact title and the
  loaded file preview (falling back to inline `content`), shows a success
  message with the generated id or the error text, calls `onChanged`, and
  dispatches `future:apps-changed` so `useApps` rescans the list immediately
  instead of waiting for its poll.

## The service

`host/src/apps/runtime/main.ts` is a single dependency-free TypeScript file.
It is compiled into the binary and extracted to `~/.future/apps/.runtime/<n>/`
on first use, so a packaged build and a development build run byte-identical
code, and `future app new` scaffolds against the same runtime the desktop uses.

**Interpreter.** Node ≥ 22.6 (type stripping; 22.6–23.5 needs
`--experimental-strip-types`, which the supervisor adds) or Bun. The supervisor
probes `PATH` *and* absolute locations (`/opt/homebrew/bin`, `/usr/local/bin`,
`~/.bun/bin`, `~/.local/bin`, `~/.volta/bin`, `~/.asdf/shims`, version managers,
and common Android/Termux paths: `$PREFIX/bin`, `$TERMUX_PREFIX/bin`,
`/data/data/com.termux/files/usr/bin`, `/data/local/tmp/usr/bin`,
`/data/local/tmp/futureos`), because a GUI-launched app gets a short `PATH`.
`FUTURE_APPS_RUNTIME` overrides the choice. Nothing found is the
one failure that stops every backend; `future app doctor` says so and the
desktop shows the same message.

**Start-up handshake.** The service binds `127.0.0.1:0` and prints one line —
`{"event":"ready","port":…}` — which the supervisor reads from the child's
stdout; everything after that is drained into the log. The port is ephemeral by
design: a fixed port collides with whatever else the user runs, and the token
already scopes access.

**Lifetime.** The desktop starts it lazily (first app open) and passes
`--watch-parent`, so the service exits when the app's stdin pipe closes — no
orphan process after a crash. The CLI is the opposite case: `future app open`
prints a URL and returns, and a person opens that URL later, so it starts the
host detached (no `--watch-parent`) and the service lives until it is closed
(the desktop's stop/restart, or ending the pid recorded in `.state/server.json`).
`.state/server.json` carries the pid, port and control token, so a second client
(the CLI, a second window) reuses a healthy service instead of starting another.
The host deletes that file when it exits, and only while the pid in it is still
its own; any client that reads a record naming a dead service drops it too, so a
stale pointer never survives on disk. `future app serve` runs the same runtime
in the foreground for debugging.

**Reloading.** Static files are read per request with `no-cache`. A backend is
imported once per app and re-imported when its mtime changes; the app's own
toolbar can also mint a new session and reload the frame.

## Auth and isolation

No cookies: the app's own page is `tauri://` and a loopback iframe would be a
third-party context, so a cookie-based session is exactly the thing browsers
drop.

1. Opening an app asks the supervisor to mint a **app session token**:
   random, bound to that app id, 12-hour TTL, in-memory (256 max).
2. The iframe URL carries it in the fragment:
   `/a/<id>/#__token=<session>&__theme=dark`. A fragment never reaches the
   server, so it stays out of request logs and `Referer`.
3. The injected `/a/<id>/__future_app.js` reads the fragment, moves the token
   into `sessionStorage` (survives a reload), strips the fragment from the
   address bar, and wraps `fetch`/`XMLHttpRequest` so requests to
   `/a/<id>/api/…` carry `Authorization: Bearer <session>`. App code does no
   auth work of its own.
4. Static files are readable on loopback with no token — but `api/`, `data/`,
   `app.json`, `server.ts` and dotfiles are not servable, and traversal or a
   symlink escape is refused.
5. API requests require a token whose bound app equals the path, so app A's
   token cannot call app B. `Host` must be `127.0.0.1:<port>` and the peer must
   be loopback, which is what defeats DNS rebinding.

Lite apps skip the page entirely: the desktop mints the same per-app session
through `apps_open` and fetches each `source.api` GET route with
`Authorization: Bearer <session>` from the native frame. API responses carry
CORS headers (`Access-Control-Allow-Origin: *`, `OPTIONS` preflight answers
204) so that native loopback fetch is legal; the token binding and path scope
are unchanged.

The page is served with a CSP that keeps the model simple and offline-safe:
`script-src 'self'`, `connect-src 'self'`, `frame-ancestors` limited to the app's
origins. No CDN, no inline script, no eval. Data that needs the network is
fetched by the backend, not by the page.

`iframe sandbox="allow-scripts allow-same-origin allow-forms allow-modals
allow-downloads allow-popups"` (no `allow-top-navigation`): an app cannot
navigate the app or reach Tauri's IPC. Note the honest part of this model: the
**backend** is ordinary code running as the user. Installing an app is running
a script, which is why the skill refuses to paste untrusted code into one.

## Backend contract

```ts
export const routes = {
  "GET /quotes": (req) => ({ items: [] }),
  "POST /watch": (req) => ({ ok: true }),
};

export function health() {
  return { ok: true }; // optional
}
```

`req` carries `method`, `path` (without `/api`), `query`, `headers`, `body`,
`json()`, `text()`, `appId`, `dataDir` and `openDb(name?)`. `openDb` opens
`data/<name>.db` (default `app.db`) with WAL and `busy_timeout = 5000`, on
`node:sqlite` or `bun:sqlite` whichever the runtime has, returning
`{ all, get, run, close }`. A handler returns an object/array
(JSON), a string (text/plain), a `Buffer`, or a `Response`. A thrown error is a
500 for that request only — the service and every other app stay up. Requests
are served by one Node event loop, so synchronous work inside a request (a big
parse, a synchronous SQLite scan) stalls every other app's requests too; keep
it under ~50 ms and move heavier work to warm-up, a subprocess, or a worker.

A backend may export `dispose()` to release module-level resources (timers,
watchers). The runtime calls it when `server.ts` is rewritten and re-imported,
when the app is unloaded (deleted), or when an idle backend is reclaimed.

Limits: 32 MiB request body, standard library only, one process.

**Unloading.** `POST /__apps/unload {app}` (control plane) drops one
app's imported module, route caches, manifest caches, remote bundle/resource
caches and sessions without
stopping the service — deleting an app uses it so the pages of other open
apps keep working. A `401` from an app API makes the injected runtime post
`future-app:unauthorized` to the app, which mints a fresh session and sends
`future-app:token` back to the page.

**Idle reclamation.** A loaded backend whose app has seen no API, page or
remote-bundle/manifest/asset request for `FUTURE_APP_IDLE_UNLOAD_MS` (default 15 minutes; `0`
disables) is reclaimed automatically — including an isolated app's worker:
when a worker dies after a request was sent, GET/HEAD/OPTIONS safely retry in
the shared process while other methods may already have committed a write and
return 503 so the caller can check the result instead of re-running the side effect;
`dispose()` runs, databases opened through `openDb` are closed, and the module,
manifest and route/HTML/remote bundle/remote resource caches are dropped — sessions
stay valid, so the next request transparently re-imports `server.ts`. An app with an in-flight request or
module/route/remote-bundle/remote-resource flight is never reclaimed. `GET /__apps/health`
reports `idle: { thresholdMs, unloaded, dbsClosed, loadedApps }` and
`caches.budgets` (`routeEntries`, `routeAppBytes`, `routeTotalBytes`,
`htmlEntries`, `htmlBytes`, `remoteResourceEntries`, `remoteResourceBytes`)
alongside the existing fields; the sweeper timer is unref'd and cleared on
shutdown, so it never keeps the host alive.

**Caching slow reads.** A route entry may be an object instead of a function:
`{ handler, cacheMs, staleMs, cacheKey }`. For `cacheMs` the runtime serves the
rendered bytes without running `handler`; for the next `staleMs` it answers
immediately with the stale bytes and refreshes in the background (one refresh
shared by concurrent callers). `cacheKey` defaults to method + path + query; a
backend reload drops that app's cache; responses carry `X-App-Cache:
hit|stale|miss|refresh`, and `x-app-refresh: 1` forces a refresh. Starters
such as `token-usage` use it for their SQLite reads. Rendered responses are
bounded by bytes as well as entries: 4 MiB per app, 32 MiB across all apps
(with the 64-entry per-app cap as a fallback), evicting least-recently-used
entries; a response over 4 MiB is served but not retained. Cached HTML pages
have their own 8 MiB LRU cache (32-entry cap).

**Opening speed is a product metric.** The runtime preloads an app's
`server.ts` as soon as the app is opened (session minted or entry page
requested) — one import shared with the first request — so import-time warm-up
overlaps the browser loading the page. Every API request is logged with its
latency and cache state (`[app:<id>] GET /overview 346ms (miss)` then `0ms
(hit)`), visible in `future app logs`; `future app check` prints the entry
and first-backend latency in ms, and `future app bench <id>` records a repeatable
cold/hot baseline for the list, open and every GET route without touching the
running service. The starters show the pattern: `system-monitor`
answers in ~20 ms by reading GPU details from `ioreg` and letting the slow
`system_profiler` refresh in the background; `token-usage` runs one 30-day
SQLite scan at import (single-flight, shared with the first `/overview`) and
derives every range from it, cached in the route and in `localStorage`. Later
refreshes compare a content summary of the already-covered history and scan
only appended runs; an edited/deleted old run, a late-settling run behind the
cursor, or a moved window falls back to a full rebuild so speed never leaves
stale totals behind.

**Page state does not survive a restart.** The app page's origin is
`http://127.0.0.1:<port>` and the port is ephemeral, so `localStorage` is a
fresh store on every service start (and shared by every app while the service
runs). Keep durable user data in the app's `data/` directory through the
backend; `localStorage` is only a short-lived cache keyed with the app id.

## The settings switch

Apps are on by default (`app_settings.apps_enabled = true`). A fresh install
runs this setup; turning the switch on in Settings → Apps after it was off:

1. installs the `future-app` skill at
   `~/.future/skills/future-app/SKILL.md` (rewritten only when the contents
   differ, so an upgrade replacing the skill text replaces the old copy) and
   refreshes the agent's skill cache, so the Skills page and the model see it
   immediately;
2. writes the five starter apps (`system-monitor`, `token-usage`, `minesweeper`, `daily-toolkit`, `quick-reference`) — only the
   directories that do not exist yet, so a starter app the user or agent
   edited is kept. Existing starters record source fingerprints in
   `data/.future-default-state.json`: when a bundled version is newer, an
   untouched starter is refreshed in place (keeping `data/` and extra files),
   while a source-edited or rolled-back starter keeps its version and records
   the bundled version so it is not overwritten repeatedly; they are embedded
   in the binary and install offline;
3. probes the TypeScript runtime. Found: done. Missing: Settings reports it and
   opens a new conversation that asks the agent to install Node ≥ 22.6 or Bun
   and verify with `future app doctor` and `future app list` (the prompt
   says to tell the user before installing system software).

A headless host (`future host`, for example a phone or TV box) runs the same
setup at startup; when apps are enabled but no runtime is available it opens a
setup conversation for the agent exactly once and records the marker in
`~/.future/apps/.state/runtime-setup.json` so restarts do not create a new chat
each time. The marker clears once a runtime is detected.

The entry follows the switch alone, not how many apps exist: once enabled the
rail entry is there even with zero apps, and the list page has its own empty
state. Turning the switch off stops the app service and uninstalls the skill
(the directory goes too when empty); the app directories stay, and turning it
back on brings them back. The app also reconciles the disk with the switch on
every launch (both directions are idempotent and write nothing when already
right): while apps are off the skill is not in the agent's skill directory,
so the agent never offers an app the user cannot open.

### Bundled starter apps

The five starter apps ship with the features other apps are expected to copy:

- `quick-reference` is a static lite app with only `app.json`: it exercises
  every read-only component type (`text`, `metric`, `list`, `table`, `bar`,
  `line`) and needs no `index.html`, script or backend.

- `token-usage` sets `"isolate": true`, so its heavy 30-day SQLite scan runs in
  a per-app worker thread without stalling other apps; its `/overview` route
  keeps the shared route cache (`cacheMs`/`staleMs`), and `/__health` reports
  the database path.
- `daily-toolkit` and `minesweeper` load `app.js` as an ES module and use the
  shared `_shared/app-lifecycle.js` (`createLifecycle`: state save/restore across
  hide and reload, pause while off screen) and `_shared/render-budget.js`:
  `minesweeper` caps its confetti canvas DPR/FPS and uses the visibility-aware
  render loop, while `daily-toolkit` raises calculator and button touch targets
  on coarse-pointer (touch) devices from the detected budget tier. Both keep
  their `<meta name="viewport">`, narrow-screen media queries and
  `prefers-reduced-motion` handling.
- Every starter declares safe actions in `app.json` — `system-monitor`
  (`refresh` POST `/api/refresh`, `summary` GET `/api/summary`), `token-usage`
  (`refresh` POST `/api/refresh`, `summary` GET `/api/summary`),
  `daily-toolkit` (`stats`, `notes`) and `minesweeper` (`scores`). `refresh`
  re-samples or re-reads without mutating app data; `token-usage`'s `refresh`
  bypasses both caches and returns the requested `range` (default `today`).
- `system-monitor` also declares a card `widget` over its existing read-only
  `GET /api/summary` route (`cpu`, `memory`, `gpu`, `disk` and the `at`
  timestamp), so its list card shows live usage without opening the app.
- Their bundled versions are bumped (`system-monitor` 6, `token-usage` 7,
  `minesweeper` 3, `daily-toolkit` 2, `quick-reference` 1), so existing
  installs refresh the bundled
  files in place while keeping `data/` and user-added files.

## CLI

```text
future app list [--json]                 every app, state, whether the service runs
future app status [<id>...] [--json]    live status: health, caches, idle/worker, data size
future app new <id> --title "…"          scaffold (app.json + page + server.ts stub)
future app check [<id>…] [--json]        manifest → entry HTTP → backend import → health → declared widget/actions routes (lite skips entry), with ms latencies
future app open <id> [--theme dark]      start/reuse the service, print a tokenised URL
future app api <id> [<path>] [--method M] [--data JSON] [--raw]
                                           read an app backend's data (empty path = routes)
future app actions <id> [--json]         list the actions declared in app.json
future app action <id> <action> [--json-body JSON] [--raw]
                                           invoke a declared action through its local route
future app pin|unpin <id>                top of the desktop list
future app rm <id> --yes                 remove the directory + data/ and app tasks; keep the shared workspace
future app serve [--port N]              the runtime in the foreground
future app doctor [--json]               interpreter, runtime files, service, log path
future app logs [--lines N] [--follow]   the service log
future app history <id> [--lines N] [--json]
                                           commits touching the app's subdirectory (default 20)
future app rollback <id> <commit> [--yes]
                                           restore the app to an earlier commit as a new commit
future app bench <id> [--iterations N] [--json] [--timeout MS] [--baseline FILE]
                                           cold/hot list, open and API latency baseline
future app skill [--print]               install the future-app agent skill
```

`check` is the acceptance step: it is what the skill runs, and what CI could run
against an example app. It exits non-zero on the first failing step and names
it. For a lite app the entry HTTP step is skipped; a static lite app passes on
manifest validation alone without starting the runtime, and a lite app with a
backend must expose every `source.api` as a `GET` route returning JSON.

After backend health, `check` also validates the routes the manifest declares
and reports them as `declared` lines in human output and `declaredRoutes` in
`--json` (`[{kind, id, method, path, ok, error?}]`, one per widget or action).
The `widget.path` must be advertised as a `GET` route in the backend's route
table and is fetched read-only, expecting a 2xx JSON response. Every action's
`method` + `path` must be advertised with that method; actions are matched
against the route table and never invoked, so check stays side-effect free. A
static lite app (no backend) cannot declare widget or actions — manifest
validation rejects both with "requires a backend".

`status [<id>...]` only reads the service that is already running; it never
starts one. With no ids it reports every app. Each app row carries its
manifest/health state, whether its backend is loaded, whether it is isolated
and whether a worker is currently running, plus the byte and file count of its
`data/` directory. The snapshot also includes the service pid/port/start time,
cache entries and bytes against their budgets (route: 64 entries / 4 MiB per
app / 32 MiB total; HTML: 32 entries / 8 MiB; remote resource: 16 entries /
16 MiB), idle reclamation counters and worker-isolation counters. With no live
service it exits non-zero with `app service is not running`; an unknown id
fails with `app <id> does not exist`, and invalid options are refused. `--json`
prints one stable camelCase object `{server, caches, idle, isolation, apps}`:
`caches` has `route`, `html` and `remoteResource` buckets (`entries`, `bytes`,
`budgetEntries`, `budgetBytes`; `route` also `budgetAppBytes` and
`budgetTotalBytes`), and each app has `{id, title, status, draft, hasBackend,
ok, error, isolated, loaded, workerRunning, data: {path, bytes, files}}`.

## App actions

An app may declare named actions in `app.json` so the agent or another
conversation can call a specific backend operation without knowing its route.
An action is one method + `/api/...` path on that app's backend, invoked
through the same loopback service and a freshly minted per-app session — the
app's auth boundary and path scope are unchanged. The bundled starters declare
read-mostly actions (`refresh`, `summary`, `stats`, `notes`, `scores`), which
are the safe template for new apps: keep action routes non-destructive and
avoid actions that hang on background work.

```text
future app actions system-monitor --json
future app action system-monitor refresh
future app action system-monitor refresh --json-body '{"force":true}'
```

The call has a 15 s timeout (one route, not a background job); a non-2xx
response, timeout or network error exits non-zero and reports the action and
status, with the response body when there is one. JSON responses are
pretty-printed; `--raw` prints the body verbatim.

The desktop command palette also lists actions declared by healthy, non-draft
local and paired-desktop apps next to the open-app rows (remote actions run
through the `app_action` command on the host); choosing one runs it and shows
the action, `app · HTTP status` and the formatted response in a dialog with
copy support. Actions should stay non-destructive: a non-GET action runs
immediately on the app backend without a confirmation step.

`bench <id>` measures the real cost of the paths the desktop pays: the app list
snapshot (`list`), opening the app — session mint plus entry request (`open`) —
and the backend's `__health` plus every `GET` route it advertises (`api`). Cold
values unload the app first, so module import, HTML/route caches and sessions
are gone; hot values repeat the request `--iterations N` times (default 5, max 100) and
report min/median/`p50`/`p95`/`p99`/max with every sample (linear-interpolated
percentiles). Requests run against a private
app-host process on its own ephemeral port, so a running desktop service, its
port and open app sessions are not disturbed; each request has a `--timeout MS`
budget (default 10000). Non-GET routes are listed in `skippedRoutes` instead of
being called, so measuring never mutates app data. `--json` prints the stable
report `{id, iterations, timeoutMs, isolated, runtime, list, open, api, ok}`
with timing fields `coldMs`, `hotMedianMs`, `hotP50Ms`, `hotP95Ms`, `hotP99Ms`,
`hotMinMs`, `hotMaxMs` and `samplesMs`; a failed or timed-out route carries
`ok: false`, `status` and `error`. Unknown apps, invalid options, a missing
runtime or a failing health check exit non-zero; a failing route still prints
the report and exits 1.

Save a `--json` report and pass it with `--baseline FILE` to compare a later
run: text output lists absolute and percentage deltas for `list`, `open`, `api
health` and each route (positive means slower) and flags added or removed
routes; `--json` adds a `baseline` object carrying the same per-metric
`deltaMs`, `deltaPercent`, baseline/current values and route presence flags.

## Card widgets

An app can declare a `widget` in `app.json` to show a compact read-only
summary on its card in the app list — no iframe, no page session and no
kept-alive slot. The host fetches the declared route through the app's normal
backend session, extracts only the listed fields, and caches the result:

```json
{
  "id": "system-monitor",
  "title": "System resources",
  "backend": "server.ts",
  "widget": {
    "path": "/api/summary",
    "ttlSeconds": 60,
    "text": "note",
    "updatedAt": "at",
    "fields": [
      { "label": "CPU", "key": "cpu", "suffix": "%" },
      { "label": "Memory", "key": "memory", "suffix": "%" }
    ]
  }
}
```

- `path` must be a read-only app-local `GET /api/...` route (same path rules as
  actions: no `..`, `//`, `#` or whitespace) and the app must have a backend.
  The host calls it with a freshly minted per-app session, so the app auth and
  loopback boundary are unchanged.
- `ttlSeconds` defaults to 60 and must be between 5 and 3600; the host keeps a
  per-app summary cache for that long and a cache hit starts no backend work.
  Changing `path` or `ttlSeconds` invalidates the entry early.
- `fields` lists up to 6 metrics; each `key` is a flat or dotted path into the
  summary JSON (`stats.today`, `items.0.value`), with optional `prefix` and
  `suffix` (at most 12 characters each). `text` and `updatedAt` name optional
  keys for one text line and the update time (ISO 8601 or epoch seconds/ms).
  Missing, null and object values are skipped; string, number and boolean
  values are rendered, with values capped at 48 characters and text at 160.
- The host surface is `future_host::apps::widget`: `summary(id)` fetches one
  app, and `summaries(ids)` returns a batch of `{ appId, summary?, error? }`
  entries (per-app failures never fail the whole batch). The desktop invokes
  it through `apps_widget_summaries` and requests only healthy, non-draft apps
  that declare `hasWidget` in the list snapshot.
- The desktop card renders metrics, the optional text and the update time from
  that summary. Loading shows a small skeleton, a failed first read falls back
  to a compact note on the ordinary card, and a failed refresh keeps showing
  the last good summary. Refreshes are batched on a slow 60-second cadence
  (plus focus/visibility and the list refresh button), paused while the window
  is hidden, the view is off screen or an app is open over the list, and no
  request is made when no listed app declares a widget.
- Remote app lists use the same summaries: `list_apps` carries `hasWidget`,
  and the desktop requests the visible widget apps in bounded
  `app_widget_summaries` batches (`{ ids: [...] }` with at most 32 non-empty
  string ids per batch and at most 4 in flight); one failed batch keeps the
  summaries already returned by the others. The command belongs to `apps_v1`; the host
  answers one `{ appId, summary?, error? }` entry per id, reuses the same TTL
  cache (a cache hit starts no backend), and keeps per-app failures in their
  own entry. The desktop keeps a separate last-good cache per desktop, renders
  the same card, and falls back to the compact unavailable note when an older
  host rejects the command; remote polling pauses while the list is hidden, an
  app is open over it, or another desktop is selected.
- The mobile Apps list renders the same native summary block on a paired
  desktop's cards (metrics, optional text and update time; no WebView). It asks
  each desktop's `app_widget_summaries` for the visible, healthy, non-draft
  `hasWidget` apps in chunks of at most 32 ids, dedupes identical in-flight
  batches, and keeps last-good summaries cached per desktop. Refreshes run on
  the 60-second cadence and when the app returns to the foreground; polling
  pauses while an app is open over the list or the phone app is backgrounded.
  A failed refresh keeps the last summary and marks it unavailable, while a
  failed first read shows a compact unavailable note on the ordinary card.

## Desktop

- The entry is a standing row in the rail, between scheduled tasks and remote —
  a place you keep going back to, next to the two things an app is usually
  *for*. It follows the settings switch (`appsEnabled`), not the number of
  apps, and collapses into the icon column in the same slot. Turning the
  switch off while the apps page is open returns to chat.
- A new app starts with `"draft": true` in `app.json`: its card shows a
  Building badge and opening it shows "This app is still being built" instead
  of the scaffold counter, without minting a session. When the agent clears the
  flag the 5-second list poll flips the snapshot and the real app opens by
  itself; `future app check` fails on a draft so the agent cannot forget.
- Delete: each card has a delete button (visible on hover) that asks first and
  lists what goes — the app directory with `data/` and any scheduled task that
  pointed at the app — then removes it (unloads that app from the shared
  service without stopping it — every other open app keeps its session —
  deletes tasks, commits the removal to the shared apps repository, deletes
  the directory, and forgets its pin/order state). The shared apps workspace
  and its conversations stay.
- Version history and rollback: the app toolbar's history button opens the
  app's commit list (summary, short SHA, author time), loaded from the shared
  apps repository. "Roll back to previous version" or any older row's button
  first runs a dry run through the host and shows the files that will be added,
  modified or deleted (with counts) before anything is touched; only then does
  Confirm apply the forward-commit rollback. The dialog disables duplicate
  actions while previewing/applying, keeps the preview on an apply failure so
  the same rollback can be retried, shows preview/load/rollback errors, and
  reports success while reloading the iframe with a fresh session. The toolbar
  also has an "Undo last change" button that opens the same dialog straight
  into the previous version's preview. Kept-alive frames only reload the app
  that rolled back; the other mounted documents stay untouched. The dialog
  takes a history adapter, so a paired desktop's app frame can supply the same
  operations over the remote lane once the host exposes them.
- Side-by-side live preview: when a history target is previewed, the dialog
  renders the current document and the target commit's document in two
  sandboxed iframes (host-served preview document, assets inlined) so a
  rollback can be compared before applying it.
- Update confirmation after modify: after a request is sent from the in-app
  modify box, the frame records the latest commit as a baseline and watches the
  app's history. When the agent commits a new version, the current page stays on
  the previous version and a top banner offers to compare it with the previous
  version (opening the history dialog) or load the new version. Rolling back or
  accepting clears the banner; switching apps does not mistake another commit
  for an update.
- Widgets and dashboard controls: widget cards render the declared metric,
  optional text and an SVG sparkline from `widget.series`, offer compact /
  regular / wide widths persisted per app, and expose the app's safe actions
  inline (non-GET actions ask for confirmation before running). Widget refresh
  is viewport-driven for large lists, and card rendering is windowed.
- App UI kit: shared SDK modules (`app-ui.js`, `app-chart.js`, `app-table.js`,
  `app-form.js`, `app-storage.js`, `app-tasks.js`, `app-diagnostics.js`) are
  installed into `shared/` alongside lifecycle and query helpers, so new apps
  get theme-aware controls, sparklines/downsampling, virtual tables, form
  validation, bounded storage, pooled/background tasks and timing/error
  diagnostics without extra dependencies.
- Command palette: searches and opens local and paired-desktop apps; actions
  declared by healthy, non-draft local and remote apps also appear (their
  subtitle names the source app/desktop) and run results open in a dialog.
- App diagnostics: the activity button in the app list header opens a
  read-only diagnostics dialog backed by the desktop's `apps_status` command
  on this computer, or the host's remote `app_status` command when a paired
  desktop's list is selected (both report the same data as `future app status`
  through the dialog's adapter seam). It shows the app service's state, pid,
  port and start time; route, HTML and remote-resource cache entries and bytes
  against their budgets; idle-unload counters; worker-isolation counters and
  the loaded/worker app ids; and for every app its status, health,
  backend/isolated/loaded/worker flags, error and `data/` bytes, files and path.
  Refresh reloads the snapshot and Close dismisses the dialog. Opening it never
  starts the service; a stopped app service, a desktop without an app runtime
  and an empty app list each get their own clear empty state, with a retry
  action after a failed load. On a remote list the button calls that host's
  `app_status` for every app and closes the dialog when the selected desktop
  changes; the local list and all other app actions behave as before. The
  dialog also shows the runtime memory snapshot, the worker-capacity budget
  and eviction count, and offers releasing loaded apps (idle/backend/worker
  resources) without stopping other apps' sessions; non-GET actions ask for
  confirmation before running.
- Saved artifacts: after “Save as app” succeeds, the artifact panel also
  offers “Open app” to jump straight into the newly saved app.
- Mobile: the app list caches the last catalog for offline viewing, shows an
  offline indicator, and runs declared actions (with confirmation for
  non-GET actions) from the app card menu.
- First-run guides: the first visit to the app list shows a five-step tour
  (add an app, pin, rename and describe, delete, reorder); the first time a
  app is opened a four-step tour shows clicking Modify, picking an element,
  pasting a screenshot and sending — the element step opens the modify box
  automatically. The overlay only intercepts its own buttons, so the page stays
  usable, and Esc or Skip closes it. Each tour is remembered in `localStorage`
  (`future.apps.guide.list` / `future.apps.guide.app`) and can be
  reopened from the `?` button on the list header and the app toolbar.
  opened, then by title. Cards are a fixed width so three apps read as three
  cards; each carries the icon, title and description, and a broken app says
  why instead of disappearing. Pressing and holding a card (past a small
  movement threshold) drags it: drop within a section to reorder, across the
  boundary to pin or unpin; dragging is disabled while a search narrows the
  list. Cards have no Modify button.
- Rename / description: hovering a card shows a pencil beside the pin and delete
  buttons; clicking it opens a name and description form in place (Escape or
  Cancel leaves, an empty name is rejected). Saving rewrites `title` and
  `description` in `app.json` (other fields kept verbatim, the manifest
  re-validated) and commits `Update app name and description` in the app
  shared apps repository; the list updates on refresh.
- The list starts with a **Create app** card (dashed border, first in the
  card area), which opens a new chat with the request prefilled
  (`Create an app that: ` / `请创建应用实现功能：`). Searching narrows the list to
  matching cards, so the create card steps out; the empty state has the same
  entry.
- **Keyboard.** While the Apps section is on screen it takes the bare keys
  (rebindable in Settings → Keyboard shortcuts → "Apps page"): `←`/`→` move
  the selected card in the list or switch to the previous/next app while one
  is open; `↩` opens the selected card; `f` toggles full screen; `Esc` steps back
  one layer — out of full screen, out of the modify box, back to the list. While
  an app's frame has focus, its injected runtime forwards the keys to the app;
  keys aimed at a field or a button stay with the control.
- The apps view remembers whether it was left on the list or on one app
  (localStorage): switching to another section and clicking Apps returns to
  the last-opened app; Back to list makes the list the remembered state; a
  app removed from disk falls back to the list.
- **Lite apps are rendered natively.** When `app.json` has a `lite` block the
  desktop opens `LiteAppFrame` instead of an iframe: components use the app's
  semantic theme tokens and a mobile-first grid (1 column, 2 from `sm`, 3 from
  `lg`), show loading, empty, invalid-data and per-source error states, refresh
  on demand and auto-refresh only while the frame is active, and support back
  and fullscreen. With `onSendModify` the toolbar shows Modify, which opens a
  plain-text change composer (optional pasted screenshot attachments) and sends
  the normal app-modify message; with a history adapter (this computer's
  repository by default) it also shows version history and undo-last-change,
  probing a dry-run preview before a rollback and refreshing the lite data and
  list snapshot afterwards. Both controls are hidden while building, and lite
  cards show a `Lite` badge. A lite app is not put in the kept-alive iframe
  pool, so it neither occupies nor evicts one of the three iframe slots, and
  opening it in the list or from the shell palette never mints an `apps_open`
  session unless it has a backend `source` to read. A draft lite app shows the
  same Building state as any draft. Lite apps on a paired desktop open the same
  way in the remote view (see Remote access), with Modify/history hidden unless
  the host supplies them.
- Opening fills the main column with the app and a thin toolbar (Modify,
  close, title, reload, fullscreen, open in browser). The app page fills that
  column edge to edge. The list keeps its query and scroll position behind it.
- **State is kept.** An app page that has been opened is never unmounted while
  warm: going back to the list, switching to another app, or leaving the section
  and returning only hides its iframe, so scroll position, typed input, chart
  state and running scripts are still there when it is shown again — no reload
  and no new session. The three most recently activated apps form the warm pool
  (opening or switching to an app makes it most recent, and reactivating a
  mounted app keeps its iframe); low-memory or memory-pressured machines keep a
  smaller pool. Memory pressure combines browser hints with the desktop host's
  probe of available physical memory (≤ 8% of total, sampled every 10 s while
  any warm frame is mounted), so WebKit and pressure elsewhere on the machine
  are covered too. Past the limit, or after the hidden grace period (60 s for
  plain apps, 20 s with a backend, 10 s under memory pressure), the host sends
  the hidden page `future-app:flush-state` and unmounts it only after an
  explicit successful acknowledgement. Pages that fail, time out, or never
  acknowledge stay mounted, so the pool can temporarily exceed its limit while
  a flush is pending. Leaving the app section can release every acknowledged
  page, including the open one. Reopening mounts it again, and apps using the
  updated `createLifecycle` restore saved state within the same service process;
  legacy or unintegrated pages stay warm until they can confirm. An unedited copy
  of the previous shared SDK is upgraded automatically; user edits are kept.
  A hidden app does not answer
  shortcuts, closes its modify box, and is told it is off screen: the runtime
  sets `window.futureApp.active = false` and fires
  `futureapp:visibilitychange`, so polling pauses until it is shown again.
- **No reload for theme or session renewal.** Switching light/dark posts
  `future-app:theme` to the live page (its runtime flips `data-theme` and
  fires `futureapp:themechange`) instead of reminting the URL; the URL is
  minted only on open and on the reload button. If a kept-alive app outlives
  its 12-hour session, its runtime reports `future-app:unauthorized` on a 401
  and the frame mints a fresh session and hands the new token to the same
  document (`future-app:token`), so the page recovers in place.
- **Modify in the page.** The toolbar's Modify puts the injected app runtime
  into an element picker: hovering outlines the element, and clicking an element
  opens a small comment box right beside it (inside a shadow root, so the
  app's own CSS cannot touch it; its colors and font are the app's resolved
  theme tokens, pushed into the frame with the annotate message, so it follows
  the current light/dark theme and palette rather than a fixed look). Add
  appends the comment to the list below
  and leaves the picker active for the next element. The bottom box also takes
  general requests (Add) and pasted images (kept as attachments on the message,
  up to four); Send to agent turns every element comment, general request and
  image into one message. Element text is what the user called out, so the
  prompt names the element, not just a redraw.
- Fullscreen takes the whole window: the rail, the app's chrome and the
  app's own title bar step aside, and the window goes native-fullscreen, so
  the OS title bar goes too. `Esc` leaves — from the app window or from inside
  the focused app (its runtime forwards the key) — and closing the app also
  leaves; a window the reader had already put in native fullscreen themselves
  is left in it.
- The list is polled every 5 s (plus window focus and returning to the window),
  because an app appears because an agent wrote a directory — there is no event
  to listen to. The poll only runs while the Apps view is on screen and the
  window is visible, and a scan whose result is unchanged does not replace the
  snapshot (no re-render). The host prepares shared files and starter apps once
  per apps root per process, and reuses each manifest summary while its
  `app.json` size/mtime and declared entry/backend existence are unchanged;
  invalid manifests are never cached, so a fixed app appears on the next poll.
  Entering the Apps view starts the app host in the background once
  (`apps_warm`), so the first click does not wait for the interpreter to boot.

## App workspaces and the default model

The whole apps root `~/.future/apps/` is one FutureOS workspace (named `应用` /
"Apps") and one Git repository shared by every app and starter app: installing
or creating an app commits its subdirectory to that repository, `.gitignore`
keeps `data/` and runtime scratch files out of history, and the root
`AGENTS.md` plus `shared/` describe and hold common components. Legacy
per-app workspace rows and Git repositories are folded into this root workspace
on upgrade, moving their conversations with them.

A message sent from the in-page modification composer runs in the shared apps
workspace: the prompt names the target app and its subdirectory
(`请修改应用「…」（子目录 \`<id>/\`）` / `Modify the app "…" (subdirectory \`<id>/\`)`)
so the agent cannot edit the wrong app. Each app has its own conversation: the
first modification of an app starts a conversation in the workspace and binds it
to that app (`threads.app_id`); later modifications of the same app reuse that
app's latest active conversation, while different apps keep separate
conversations. If the bound conversation has grown past 400 display entries, a
fresh conversation is started in the same workspace, bound to the same app, and
the message goes to it. Conversations created in the shared workspace before
per-app binding have no app id and are not reused; the first modification of an
app after upgrading starts a new bound conversation for it. The conversation
starts on the agent's default model
(`defaultModel` in `~/.future/agent/settings.json`): pick it from the **Default
model** dropdown at the top of Settings → Models (also `future config set
defaultModel provider/model` and the TUI's model picker). A saved choice wins even
when the platform catalogue declares its own default; only when nothing has
been picked, or the saved choice is now unavailable or hidden, does the agent
fall back to the platform-declared default and then the first available model.
Changes an agent makes to an app are therefore reviewable commits in the
shared repository (`git diff -- <id>/`, `git log -- <id>/`).

`future app history <id>` lists the commits touching one app's subdirectory
(short SHA, author date, author and subject; `--lines N` limits, default 20;
`--json` prints an array of `{sha, shortSha, time, author, subject, body}`).
`future app rollback <id> <commit>` restores the tracked files under that
app's subdirectory to the commit and records the result as one new forward
commit (`app(<id>): rollback to <short>`), without rewriting history, running
a reset, touching other apps' files, or including other apps' staged or
unstaged changes. It is a dry run unless `--yes` is passed; the app must have
no uncommitted changes, the target commit must contain the app directory, and
ignored/untracked `data/` is preserved. Any validation failure leaves the
working tree untouched.

## Remote access

Apps can be used from a remote client of a paired desktop (capability
`apps_v1`). The app runtime is loopback-only, so the remote host bridges it:

- `list_apps` returns the host's app catalogue (`apps::list()`).
- `open_app` returns one app as a self-contained HTML bundle: local CSS, JS
  and assets are inlined, and a small remote bridge overrides the page's
  `fetch`/`XMLHttpRequest` and announces the app surface. The bridge also
  carries the element-annotation picker, so an in-app modification works from
  a touch screen. This full-HTML route (`/a/<id>/__future_remote`) stays
  compatible for older clients.
- Incremental remote resource sync is available without changing that bundle:
  - `GET /a/<id>/__future_remote_manifest?token=…&theme=…&have=<hash,...>`
    returns `{ appId, title, theme, revision, entry, resources, missing,
    unchanged }`. Each resource is `{ path, hash, size, mime, url }`, where
    `hash` is the resource's SHA-256 hex, `path` is its app-relative logical
    path (`_shared/...` for shared files), and `url` is
    `/a/<id>/__future_remote_asset/<hash>`. `have` lists hashes the client
    already cached; only hashes outside it appear in `missing` (invalid or
    unknown entries are ignored). The response carries
    `ETag: W/"<revision>"`, so an unchanged app answers `If-None-Match` with
    `304` and an empty body.
  - `GET /a/<id>/__future_remote_asset/<sha256>` serves one resource's exact
    bytes with `ETag: "<hash>"` and `Cache-Control: public, max-age=31536000,
    immutable`; `If-None-Match` returns `304`. Only 64 lowercase hex characters
    are accepted, and lookups use the app's content-addressed resource map —
    paths such as `../app.json`, `server.ts`, `data/` or dotfiles can never be
    addressed, and an unknown hash is `404`.
  - The manifest covers the same referenced static files as the bundle: entry
    HTML, linked stylesheets and scripts, images, CSS `url()` assets and
    `_shared/...` files; unreferenced files are excluded. Resource cache entries
    are content-fingerprinted (mtime/size + manifest) and invalidated when one
    file changes, on backend reload, app unload or idle reclamation; in-flight
    manifest builds are protected like bundle flights. Cache limits are
    `FUTURE_APP_REMOTE_RESOURCE_CACHE_ENTRIES` (default 16) and
    `FUTURE_APP_REMOTE_RESOURCE_CACHE_BYTES` (default 16 MiB), and
    `GET /__apps/remote-resource-cache` reports
    `{ entries, bytes, maxEntries, maxBytes, hits, misses, builds, evictions }`.
    Changing one resource changes only its `hash` and revision, so a client
    reuses unchanged cached resources and downloads only the changed hash.
  - `GET /a/<id>/__future_remote_bridge?token=…&theme=…` serves the remote
    bridge script the full bundle injects (with the token, theme, fetch/XHR
    override and element-annotation picker) as `Cache-Control: no-store`, so
    an incremental client can assemble the page itself without fetching the
    full bundle.
  - Host helpers `apps::remote_manifest(id, theme, have)`,
    `apps::remote_resource(id, hash)` and `apps::remote_bridge(id, token, theme)`
    wrap these routes and validate ids and hashes.
- Incremental client commands (backed by the routes above):
  - `app_manifest` (`{ appId, appTheme, appRequest: { have } }`) returns the
    validated manifest including `missing` and `unchanged`.
  - `app_resource` (`{ appId, appRequest: { hash } }`) returns
    `{ appId, hash, size, body }` with `body` base64url; a single resource is
    capped at 512 KiB.
  - `app_bridge` (`{ appId, appToken, appTheme }`) returns
    `{ appId, script }` for the page bridge.
- Desktop remote apps also use `app_manifest` / `app_resource` / `app_bridge`:
  content-addressed resources are cached per paired desktop and app in
  IndexedDB (falling back to a 16 MiB in-memory LRU), existing hashes are sent
  in `have`, only missing resources are downloaded and SHA-256 checked, and the
  same self-contained HTML is assembled. Stale blobs for the app are pruned after
  a successful open; any failure falls back to the complete `open_app` bundle.
- `renew_app_token` mints a fresh app session token without rebuilding the
  HTML bundle; a client that receives a 401 swaps the token in place (older
  hosts fall back to `open_app`).
- `app_http` proxies one request from the page to the host's loopback runtime
  (`{method, path, headers?, body}`; body base64url) and answers
  `{status, headers, body}` with the body capped at 512 KiB per reply.
- With `apps_edit_v1`: `update_app_meta` rewrites an app's display name and
  description in `app.json` (`{title, description?}`), and
  `prepare_app_modify` resolves the shared apps workspace plus the latest
  short-enough conversation bound to that app to continue, or leaves the
  conversation for the client to create (also when that app has no bound
  conversation yet).
- With `apps_manage_v1`: `set_app_pinned` pins/unpins an app,
  `move_app` reorders it inside a pin group (`{pinned, index}`), and
  `delete_app` removes the app's files and tasks, keeps the shared workspace and
  conversations, and commits the removal.
- `app_status` reports the live diagnostics snapshot (`apps::status::status`):
  no `appRequest`, or `appRequest: { ids }` (at most 64 non-empty string ids; an
  empty list means every app). It returns the same server, cache, idle,
  isolation and per-app payload as `future app status --json`, reports
  malformed/unknown ids and a stopped app service with the same errors as the
  local command, and never starts the service.

On the **desktop**, the Apps page always opens on this computer (even when its
list is empty) and remembers another desktop only while the view stays
mounted. The header's desktop selector appears once any paired desktop
advertises `apps_v1`; a remote desktop with an empty list shows the same empty
state and **Create app** card as local — creating starts a new conversation on
that host with the create-app prompt. A remote list uses the local card layout
and actions: drag to reorder, pin/unpin, rename/describe and delete (gated by
`apps_edit_v1` / `apps_manage_v1`). Opening a remote app renders the bundle in
a sandboxed iframe that relays bridge requests through `app_http`. A remote
**lite** app keeps its `lite` declaration in `listRemoteApps` and is painted
natively with `LiteAppFrame` instead of an iframe: static lite apps call no
host open/token command at all (the host runtime is not started), while a lite
app with `source` routes mints an app session through `renew_app_token`
(falling back to `open_app` on older hosts) and reads each distinct route
through `app_http`, with loading, empty, invalid-data and per-source error
states. Remote lite frames hide Modify and history unless the host supplies an
adapter (no remote modify/history lane yet). Remote cards whose app declares `hasWidget` also show the widget
summary block, fetched from that host with `app_widget_summaries` without
opening its bundle or starting a page session. The diagnostics button is also
shown on the remote list: it opens the same dialog and loads that host's
`app_status` snapshot, with the same service-down, empty and retryable-error
states.

On the **mobile**, the conversation list's **More** menu (`⋯`) has an **Apps**
destination, shown when at least one paired desktop advertises `apps_v1` —
even if its app list is empty. It probes every paired desktop that advertises
`apps_v1` and the device dropdown lists all of them; a desktop that currently
has apps is selected automatically (the active one first), while no desktop
is selected when all are empty or disconnected, showing a blank no-apps page
instead of an error. Tap **Create app with Agent** on an empty desktop or the
dashed **Create app** card above an existing list. Both open a new conversation
in the selected desktop's shared Git workspace for apps (`~/.future/apps` by
default). The create-app prompt stays in the composer until you send it.
`list_apps` returns the shared `workspaceId` and keeps each app's
`lite` block, so tapping a lite app opens the native `LiteAppView` instead —
no WebView, manifest download, asset cache or `open_app` bundle: inline
components render directly and sourced components use `renew_app_token` plus
`app_http` GETs, and back/refresh/Modify work as usual (Modify is a plain-text
composer with optional images when the desktop advertises `apps_edit_v1`; no
page element picker). Tapping an HTML
app opens the bundle in a WebView whose bridge messages go through `app_http`, with the
token renewed on `future-app:unauthorized` and the theme kept in step with the
phone. Opening a remote app first tries the incremental manifest/asset
commands: the phone keeps a content-addressed per-desktop/app cache in
AsyncStorage (`futureos.remote.app-resource.v1:<desktop>:<appId>:meta` and
`:blob:<hash>`), sends its cached hashes as `have`, downloads only missing
hashes, verifies each SHA-256 before use, and assembles the same self-contained
HTML with the freshly renewed token and theme through `app_bridge`. Any
failure in the incremental path falls back to the full `open_app` bundle, so
older hosts still open apps; a failed manifest clears that app's cache, stale
blobs are pruned on each successful open, and `list_apps` drops caches for apps
no longer in the desktop's catalogue. Cards whose remote app declares
`hasWidget` also render the native widget summary block (metrics, text and
update time) from `app_widget_summaries` without opening the bundle or
creating a WebView; only visible, healthy, non-draft widget apps are requested,
in 32-id chunks per desktop, with the last-good summary cached per desktop.
Swipe/back first leaves the open app for that desktop's app list, and
only the next back leaves the Apps screen. With `apps_manage_v1`, each app card
has a pin/unpin button and a drag handle that reorders it within its pinned or
unpinned group (`set_app_pinned` / `move_app`).

With `apps_edit_v1`, a remote app can also be edited like a local one: each
app card has a small pencil beside its title that edits its name and description
(`update_app_meta`), and the open app's header has **Modify** — the same
element picker as on the desktop for HTML apps, with an overall request and
optional images. For a lite app the same Modify box takes only a plain-text
request (and optional images), with no element annotations or Add button; it
is hidden while the lite app is still building/draft. The modify box can be
dragged up and down so it does not cover the page behind it. Sending asks the host
for the app's modification target (`prepare_app_modify`), opens the app's
bound conversation or starts one for it in the shared apps workspace (each app
keeps its own conversation), sends the prompt through the normal outbox, and
returns to the phone's conversation screen.

## Security summary

| Surface | Trust |
|---|---|
| App page | Untrusted-ish: separate origin, sandboxed, CSP `'self'`, no Tauri IPC |
| App backend | Trusted local code: same user, same filesystem, standard library |
| Static files | Loopback-readable, no token; secrets must not live in them |
| API | App-bound session token, loopback + `Host` check |
| Control plane | Process token held only by the supervisor, `0600` state file |

The one thing this does not do is isolate apps **from each other** at the OS
level: they share a process, so an app that calls `process.exit()` takes the
service down for everyone until the supervisor restarts it. That restart is
automatic; an app that keeps crashing is visible in the list and the log.

## Reading an app's data from another conversation

An app's data is also useful outside the app page: an app exposing a
production problem can be inspected from any conversation. `future app api`
reaches the same API the page uses — it starts or reuses the service, mints
its own session and prints the body (JSON pretty-printed):

```bash
future app api future-server            # health: lists the routes the backend exposes
future app api future-server /overview  # GET /a/future-server/api/overview
future app api token-usage '/overview?range=7d'
future app api <id> /refresh --method POST --data '{"force":true}'
```

`--raw` keeps the response body verbatim; a non-2xx status exits non-zero with
the status and body. `future app api` is read-only in spirit — it hands an
agent the numbers, not a reason to edit the app. Apps without a backend
(no `server.ts`) have no API; their data files live under
`~/.future/apps/<id>/data/` and can be read directly.

## Debugging

1. `future app list` — manifest invalid? The reason is printed under the id.
2. `future app check <id>` — which step failed: entry, import, health, a lite
   `source`, or a declared widget/action route (missing advertisement, method
   mismatch, or a widget that does not return JSON).
3. `future app logs --follow` — the backend exception and stack.
4. `future app doctor` — interpreter missing is the failure that stops all
   backends.
5. `future app open <id>` — a tokenised URL to try in a real browser, where
   devtools are available.

## Tests

- `host/src/apps/runtime/main.ts` is exercised end to end by `future app
  check` against a live service; the smoke path is
  `FUTURE_HOME=/tmp/x future app new demo && future app check demo`.
- Rust: manifest validation and scanning (`host/src/apps/manifest.rs`,
  including lite schema/limits and `AppSummary.lite`), state ordering
  (`state.rs`), the skill's presence (`skill.rs`), and `future app check`
  behavior in `mod.rs` (static lite passes without a service, invalid lite
  declarations fail, declared widget/action routes are checked for advertised
  method/path and widget JSON). The CLI check contract (human `declared` lines
  and JSON `declaredRoutes`) is covered by `cli/tests/app_cli.rs`.
- Desktop: `desktop/src/features/apps/*.test.tsx` covers ordering/search, the
  entry's visibility rule (follows the settings switch), pinning, and the
  frame's sandbox attributes. Lite apps add `liteData.test.ts`
  (source collection, session/path resolution, fetch/error isolation),
  `LiteAppFrame.test.tsx` (all component types, theme tokens, grid, loading,
  empty/invalid/error, refresh, auto-refresh, draft, Modify composer text and
  pasted-image send, history open/rollback and undo-last-change with data
  refresh, controls hidden when the host supplies no adapter/`onSendModify`),
  and AppsView coverage that lite apps open natively without `apps_open`/iframe,
  never take a kept-alive slot, carry the `Lite` badge, send a lite Modify
  request, and roll back/undo a lite app through the shared apps repository. Remote lite coverage adds `remotePeerClient.test.ts` for
  keeping `lite` in `listRemoteApps`, `remoteLiteData.test.ts` (session mint,
  `app_http` decoding, token fallback, per-route errors), and remote lite cases
  in `RemoteAppFrame.test.tsx` and `AppsView.test.tsx` (static and sourced
  remote lite apps render natively with no iframe).
- Mobile: `mobile/src/remote/__tests__/liteApp.test.ts` covers `lite` parsing,
  source collection, path resolution, session + `app_http` fetching and error
  isolation; `components/__tests__/LiteAppView.test.ts` covers all six component
  types, loading/empty/invalid/error and refresh; `screens/__tests__/AppsScreen.test.ts`
  covers opening lite apps natively without `open_app`/WebView, sourced
  refresh/error, draft handoff, and the lite plain-text Modify composer
  (`prepare_app_modify` + prompt content + close/clear, hidden while draft or
  without `apps_edit_v1`) while HTML apps keep the WebView and annotation path;
  `remote/__tests__/useDesktopManagement.test.ts` covers `list_apps` preserving
  `lite` and dropping malformed declarations.
- Settings: `host/src/apps/setup.rs` and `defaults/mod.rs` cover installing
  the skill and starter apps on enable, refreshing outdated starter apps when
  their bundled version is newer while keeping edits at the current version
  and `data/`/extra files during an update, and removing the skill while
  keeping apps on disable.
- Card widgets: `host/src/apps/widget.rs` covers declared-field extraction,
  value caps, timestamp parsing, TTL cache reuse and per-entry batch errors;
  `manifest.rs` covers the `widget` schema checks; the remote command's id
  validation, per-entry errors and cache-hit-without-backend path are covered
  in `host/src/remote_host/business/apps.rs`. Desktop
  `useAppWidgets.test.tsx`, `AppWidgetCard.test.tsx` and the widget cases in
  `AppsView.test.tsx` cover batch caching, slow polling, hidden-window pause,
  failure fallback, no-iframe rendering and remote-desktop widget batches
  (per-scope cache, pausing while an app is open, unavailable fallback).
- App diagnostics: `AppDiagnosticsDialog.test.tsx` and `AppsView.test.tsx`
  cover the local dialog and the remote list's `app_status` flow (service,
  cache, idle, isolation and per-app content, empty state, service-down and
  load-error retry); `remotePeerClient.test.ts` covers the `app_status` command
  shape, selected ids and defensive parsing; `host/src/remote_host/business/apps.rs`
  covers id validation/limit, live snapshot parity and error parity with the
  local status command.
- Mobile widgets: `mobile/src/remote/__tests__/useDesktopManagement.test.ts`
  covers `list_apps` `hasWidget` and `app_widget_summaries`
  empty-batch/parse/per-entry-error handling, while `useAppWidgets.test.ts`,
  `AppWidgetCard.test.ts` and the widget cases in `AppsScreen.test.ts` cover
  32-id chunking, per-desktop cache, in-flight dedupe, background/open-app
  pause and foreground refresh, failure fallback, native card rendering and no
  WebView or `open_app` bundle.
- Starter apps: `host/src/apps/defaults/mod.rs` and
  `host/src/apps/defaults_contract.test.mjs` cover bundled versions, manifest
  actions against backend routes, the `system-monitor` widget declaration, the lifecycle/render-budget adoption of
  `daily-toolkit` and `minesweeper`, the static lite `quick-reference`
  declaration, and a live `token-usage` run in its
  isolated worker with a SQLite fixture (health, route cache hit/miss and a
  cache-bypassing `POST /api/refresh`). `workspace_app_query.test.mjs` covers
  `createLifecycle` state restore, hide/pagehide persistence and `createPoller`.
- Screenshots: `scripts/screenshots/scenarios.d/apps.json` captures the entry,
  the list and all three example apps against the real app service.
