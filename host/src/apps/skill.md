---
version: 2.0.0
name: future-app
description: >
  Create or change a FutureOS app: a small local app made of HTML/JS plus an
  optional TypeScript backend, hosted with every other app on one loopback
  service and opened from the desktop's left rail (应用 / Apps, under 定时任务).
  Apps are off until enabled in Settings. Use when the user says "创建一个 xxx 的应用",
  "做个应用/看板/小工具", "把它做成应用", "把这个数据做成应用", "create an app for …",
  or asks to fix an app that will not open. Also covers changing an existing app's
  layout or backend, and declarative lite apps rendered natively from app.json.
  All apps live in one Git-backed workspace at `~/.future/apps`,
  each in its own subdirectory; commit changes in that shared repository.
category: tools
allowed-tools: Bash(future:*), Bash(git:*)
---

# FutureOS apps

All apps live in one FutureOS workspace and Git repository at `~/.future/apps`:
each app is a subdirectory named by its app id (`~/.future/apps/<id>/`) with an
`app.json`, an `index.html`, its assets, and an optional `server.ts`. A
**lite** app instead declares `lite.components` in `app.json` and is rendered
natively by the desktop without an `index.html` or frontend script. The
workspace has a shared `AGENTS.md` and a `shared/` directory for common
components. The desktop lists each app subdirectory and opens it inside the
app; the CLI validates it. Nothing else is involved — no build step, no
packaging, no registration.

**Apps are on by default.** If the feature is off (the entry is missing and
`future app list` shows no apps), tell the user to enable it in 设置 → 应用
(Settings → Apps), which installs this skill, the starter apps into the shared
workspace and checks for a TypeScript runtime — do not write app files the
desktop will not show.

**Discover the CLI instead of memorising it.** The `future app` command is the
single source of truth for what you can do: run `future app --help` to see
every command and `future app <command> --help` for its options before using
one you are unsure about. This file only spells out the commands that are part
of the workflow below; it is not a full command reference. If `future app` is
unknown to the shell, the installed `future` CLI predates apps — say so rather
than falling back to editing files by hand.

**Check the runtime before writing a backend.**

```bash
future app doctor
```

If it reports no Node.js 22.6+ or Bun, every backend app will fail. Ask the
user before installing anything system-wide, then install Node.js 22.6+ (or Bun)
and re-run `future app doctor`. Never install a runtime silently.

Every app shares **one** loopback service that the desktop supervises. Each
app is one path prefix on that one port:

```
http://127.0.0.1:<ephemeral>/a/<id>/          static files (entry: index.html)
http://127.0.0.1:<ephemeral>/a/<id>/api/...   the app's server.ts
```

The port changes on every start and the session token is per open, so never
hard-code a URL: the desktop mints it, and `future app open <id>` prints one
for a browser.

## Workflow

0. **In the shared workspace** (`~/.future/apps`) read `AGENTS.md` first. If the
   request names an app or subdirectory (for example `system-monitor/`), you are
   modifying only that app: change files inside its subdirectory, validate, and
   commit from the workspace root. Do not scaffold a new app or touch another
   app's subdirectory unless the request explicitly asks for a shared change.
   Start with `git log --oneline -10 -- <id>/` at the workspace root: it shows
   how that app was built and what was already asked for. Build on that history
   instead of rewriting what earlier requests settled.
1. **Understand the app before writing it.** What data, from where, how often
   refreshed, which language, does it need a backend at all? An app that only
   draws something needs no `server.ts`.
2. **Look at what exists.** `future app list --json` (ids, titles, state). Do
   not reuse an id, and prefer changing the existing app over adding a second
   one that does nearly the same thing.
3. **Scaffold it.**
   ```bash
   future app new <id> --title "<用户的话>" --description "<一句话>"
   ```
   `<id>` is the directory name and the URL segment: lowercase kebab, 2–48
   chars. Pick a name a person would recognise (`system-monitor`,
   `trade-os`, `nebula`).
4. **Write the app.** `app.json` (set `icon`), `index.html`, `app.js`,
   `style.css`, and `server.ts` when there is data to fetch. Set `"backend"` to
   `"server.ts"` only when that file exists; a pure visual app omits the key.
   For a small read-only dashboard, prefer a **lite app** (see below) with
   only `app.json` — no page, CSS or frontend script is needed.
   `future app new` marks the app `"draft": true`: until you clear it the
   desktop shows “应用正在制作中” instead of the page, and `future app check`
   refuses it. Once the app really is ready, set `"draft": false` in
   `app.json` (or remove the key) — that is the last step before validating.
5. **Validate end to end.**
   ```bash
   future app check <id>
   ```
   It checks the manifest, fetches the entry page, imports the backend, calls
   its `GET /api/__health`, and verifies manifest-declared routes: the `widget`
   path must be an advertised `GET` returning 2xx JSON (fetched read-only), and
   each `actions` entry's method + path must exist in the advertised route
   table (not invoked). For a lite app the entry fetch is skipped; a static
   lite app passes on manifest validation alone (and cannot declare widget or
   actions without a backend), while a backend-backed lite app must expose
   every `source.api` as a JSON `GET` route (check verifies and fetches each
   one). Non-zero exit means it is not done — including a
   app still marked `"draft": true`; read the error, fix it, run it again. The entry and backend lines also print their latency in
   ms — hold them to the budget in **Open speed** below before you call the
   app done.
6. **Commit it.** All apps share the Git repository and FutureOS workspace at
   `~/.future/apps` (one workspace, with each app in its own subdirectory). From
   the workspace root run `git status -- <id>/` and commit only the target app
   subdirectory (and `shared/` when you changed shared components) with a short
   message such as `app(<id>): add <what it shows>`. Leave `data/` and
   `.gitignore` staged as they are — `data/` is already ignored. Do not rewrite
   earlier commits, do not push anywhere, and never commit unrelated apps. Keep
   the initial `Create app` commit and every earlier `app(<id>):` commit as
   they are — never amend, squash or rebase them; one request, one small commit.
7. **Hand it over** in one or two sentences: the desktop entry is in the left
   rail, under 定时任务 and above 远程 (应用 / Apps), the app's title, and
   that editing a file and pressing reload in the app's own toolbar picks the
   change up. Do not ask the user to restart the app.

To delete an app when the user asks, run `future app rm <id> --yes`: it
removes the app subdirectory and its `data/` from the shared workspace and any
scheduled task that pointed at the app; the shared workspace and its
conversations stay.

To review or restore an earlier version of an app, run `future app history <id>`
for the commits touching its subdirectory and `future app rollback <id> <commit>`
(preview) or with `--yes` to restore its tracked files as one new forward commit
that leaves other apps and `data/` alone. Do not reset, rebase or amend the
shared repository's history.

## Declarative lite apps

A lite app has no `index.html`, `app.js` or `style.css`: the desktop paints its
`app.json` `lite` block with FutureOS's own components, following light/dark
theme and phone layout. It is still a normal subdirectory in the workspace and
goes through `future app check` and Git like any app.

```json
{
  "id": "quick-reference",
  "title": "快捷参考",
  "icon": "book",
  "version": 1,
  "lite": {
    "title": "速览",
    "refreshSeconds": 30,
    "components": [
      { "type": "metric", "label": "Tokens", "unit": "today", "source": { "api": "/api/summary", "path": "today" } },
      { "type": "text", "title": "Note", "text": "Static text." },
      { "type": "list", "title": "Steps", "items": ["First"] },
      { "type": "table", "title": "Rows", "columns": ["Key", "Value"], "rows": [["a", 1]] },
      { "type": "bar", "title": "Counts", "items": [{ "label": "A", "value": 3 }] },
      { "type": "line", "title": "Trend", "points": [1, 2, 3] }
    ]
  }
}
```

- Component types: `metric`, `text`, `list`, `table`, `bar`, `line` (read-only).
  Unknown keys/types fail validation. 1–32 components; optional `lite.title`
  (≤80), optional `refreshSeconds` (5–3600).
- Each component has **exactly one** of inline data or `source`. `source.api` is
  an app-local `/api/...` GET route (no `..`, `//`, `#`, whitespace) and requires
  `"backend": "server.ts"`; optional `source.path` is dot-separated keys/indexes
  (`summary.today`, `rows.0.value`) into the JSON response. Keep inline limits:
  metric label ≤60, unit ≤16, hint ≤160; text ≤2000 (newlines allowed); list ≤50
  items of ≤200; table 1–8 columns (≤40) and ≤100 rows with exact cell count
  (cells ≤200); bar ≤50 items (label ≤60, finite value); line ≤200 finite points.
- `future app check` skips the entry page for lite apps; with a backend it also
  verifies each `source.api` is a declared GET route returning JSON, and checks
  any declared `widget`/`actions` routes as described above. A backend
  route backing a lite component should be read-only and cheap — cache slow
  reads like any other API route.
- The desktop renders lite apps in place of an iframe, so they need no
  responsive page CSS, lifecycle helper, theme CSS or `localStorage` handling.
  For charts/controls/browsing a lite app cannot express, build an HTML app.

## Backend contract (`server.ts`)

Plain standard library TypeScript, run by the runtime's own type stripping
(Node ≥ 22.6 or Bun). No `node_modules`, no build step, no `tsconfig`.

```ts
type Request = {
  method: string;
  path: string;                        // "/quotes", without "/api"
  query: URLSearchParams;
  headers: IncomingHttpHeaders;
  body: Buffer;
  json: () => unknown;                 // throws on invalid JSON (400)
  text: () => string;
  appId: string;
  dataDir: string;                     // ~/.future/apps/<id>/data
  openDb: (name?: string) => Promise<AppDatabase>; // data/<name>.db, WAL + busy_timeout
};

// AppDatabase: { all(sql, ...params), get(sql, ...params), run(sql, ...params), close() }
// backed by node:sqlite (or bun:sqlite) — same API on both.

export const routes = {
  "GET /quotes": (req: Request) => ({ items: [] }),
  "POST /watch": (req: Request) => {
    const body = req.json() as { symbols: string[] };
    return { ok: true, count: body.symbols.length };
  },
};

export function health() {
  return { ok: true };                  // optional; shown by `future app check`
}
```

- A handler returns an object or array (JSON 200), a string (text/plain), a
  `Buffer`, or a `Response` for full control.
- **Cache slow reads in the route, not in the handler.** A route entry may be
  `{ handler, cacheMs, staleMs, cacheKey }`: for `cacheMs` the runtime serves the
  rendered bytes without calling `handler`; for the following `staleMs` it
  serves the stale response immediately and refreshes in the background
  (single-flight — concurrent requests share one refresh); `cacheKey` defaults
  to method + path + query. A handler reload drops that app's cache. The
  response says `X-App-Cache: hit|stale|miss|refresh`, and
  `x-app-refresh: 1` on the request forces a refresh. The cache is bounded by
  rendered bytes (4 MiB per app, 32 MiB across all apps, plus a 64-entry cap
  per app) and evicts least-recently-used entries; a response larger than
  4 MiB is served without staying cached.

  ```ts
  export const routes = {
    "GET /overview": {
      handler: (req: Request) => expensiveRead(req),
      cacheMs: 45_000,
      staleMs: 120_000,
    },
  };
  ```
- Throw to fail: an exception becomes a 500 for that request only. The service
  and the other apps stay up.
- Use `req.dataDir` for anything persistent. Files stay with the app and are
  removed with `future app rm <id>`. Never write anywhere else.
- `server.ts` is reloaded when its modification time changes, so a fix needs no
  restart.
- A backend may export `dispose()` to release module-level resources (timers,
  watchers). The runtime calls it when `server.ts` is replaced by a newer
  version or when the app is deleted/unloaded; an interval that keeps running
  after the app is gone is a leak.
- Only standard library modules. If a job needs a package, do it another way or
  tell the user why that app is not possible.

## Open speed

An app that takes a second to show is a broken app. **Opening speed — from
the click that opens it to the first useful data on screen — is a primary
metric**, and the backend is almost always where the time goes. Every app
gets checked on it before hand-over and is expected to keep it fast as it grows.

Budget on a local machine: entry and static assets ≤ 20 ms each, a cached API
answer ≤ 20 ms, the first answer of a cold backend as small as the data source
allows (aim for ≤ 150–200 ms). Anything slower needs a reason and a cache.

Measure, don't guess:

- `future app check <id>` prints entry and backend latency in ms:
  `entry HTTP 200 (2 ms)` / `backend HTTP 200 (18 ms)`.
- `future app logs` prints every API request with its latency and cache
  state: `[app:<id>] GET /overview 346ms (miss)` then `0ms (hit)`.

Make it fast, in this order:

1. **Never put the slow thing in the request path.** Move it to module load —
   the runtime preloads `server.ts` as soon as the app is opened, before the
   page's first `/api/` call, so import-time work overlaps the page loading.
   For data that is remote, expensive or slow-changing (a database somewhere
   else, an SSH command, a big query), keep the last successful snapshot on
   disk under `data/` (JSON or SQLite), serve the cached copy immediately and
   refresh it in the background with single-flight — the starter
   `future-server` app does this for SSH + psql, the starter `token-usage`
   for a large SQLite scan. Requests only read the cache or the local file.
2. **Warm at import and single-flight.** Start the one expensive read during
   module load and keep its promise; the first request awaits that promise
   instead of starting a second one. If the warm-up is synchronous SQLite work,
   delay it slightly (e.g. `setTimeout(..., 25)`) so the entry page and assets
   finish writing before the scan takes the event loop.
3. **Cache slow routes** with `{ handler, cacheMs, staleMs }` on the route
   entry (see the backend contract). Serve stale immediately and refresh in the
   background. Keep the cache in the route entry, not in a map filled by the
   handler — the runtime handles single-flight and invalidation.
4. **Compute wide, derive narrow.** One query for the widest range you need,
   then derive today / 7 days / 30 days in memory, instead of one query per
   view. Keep a read-only SQLite connection open rather than reopening it per
   request.
5. **Cache in the browser too.** Paint the last response from `localStorage`
   immediately and replace it when fresh data arrives.
6. **Parallelize, background, or drop slow commands.** Run independent probes
   with `Promise.all`; when one probe is slow (macOS `system_profiler` takes
   ~300 ms), read the fast source synchronously (`ioreg` is ~20 ms) and let the
   slow detail arrive in the background; cache subprocess results for a few
   seconds.
7. **One event loop serves every app.** Synchronous work inside a request (a
   big JSON parse, a synchronous SQLite scan, reading a huge file) stalls every
   other app's requests too. Keep synchronous work per request under ~50 ms;
   move anything heavier to a delayed import-time warm-up, a subprocess, or
   `worker_threads`.

Never block the first paint on data: render the shell and a loading state
immediately.

## Frontend rules

- **Mobile-compatible, not desktop-only.** An app is opened in a narrow
  desktop pane and on a phone, so its page must work at a phone width (~360–390
  px) — a PC-only layout is not acceptable. Build mobile-first: fluid widths
  (`%`, `fr`, `minmax()`, `clamp()`), wrapping flex/grid, one column and
  stacked cards on narrow screens, tables inside a horizontally scrollable
  wrapper or turned into stacked rows, tap targets ≥ 40 px, base text ≥ 14 px.
  Never set a fixed page width or rely on a wide multi-column layout; add
  `@media` breakpoints when a card grid needs them. Keep the `<meta name="viewport">`
  tag and check the result at ~375 px wide as well as desktop width.
- **Relative paths only.** The page lives at `/a/<id>/`, so `./app.js`,
  `./api/quotes`. `/api/quotes` is a 404, and so is `/app.js`.
- **External scripts and styles.** The app CSP is `script-src 'self'`; inline
  `<script>` and inline handlers do not run. `style` attributes are allowed.
- **No CDN.** A library must be a file in the app directory, or the backend
  fetches the data and the app draws it. This keeps the app working offline
  and keeps the CSP honest.
- **API calls need no auth code.** The runtime injects a script that adds the
  session's `Authorization` header to every `/a/<id>/api/` request made with
  `fetch` or `XMLHttpRequest`. `window.futureApp.api(path, init)` is available
  if an explicit call is easier.
- **Theme.** The runtime sets `data-theme="dark"` or `"light"` on `<html>` to
  match the app, and updates it live when the user switches (dispatching
  `futureapp:themechange`); a theme switch does not reload the page. Write
  both renditions with CSS variables; an app that is dark only looks like a
  web page that escaped its app.
- **Visibility.** Opened apps stay mounted while hidden (the list or another
  app is on screen), so `document.hidden` stays false. `window.futureApp.active`
  is false while the app is off screen, and the runtime dispatches
  `futureapp:visibilitychange` (with `detail.active`) when that changes. Pause
  timers, polling, animation loops and audio (Web Audio / `<audio>`) while
  inactive, and resume (with one refresh) when it becomes active again; a
  hidden app that keeps polling or playing sound wastes work and battery.
  `requestAnimationFrame` already stops while hidden, `setInterval`,
  `setTimeout` loops and audio do not.
- `prefers-reduced-motion` is honoured by the app's own chrome — respect it in
  animation too (drop particle counts or stop the animation).
- **Canvas / 3D apps.** Bundle large libraries into one committed ESM file
  (keep the library under the app's `vendor/`, build with esbuild) and use the
  workspace `shared/render-budget.js` helper (`detectRenderBudget`,
  `createRenderLoop`, `nextPaint`) to cap fps/DPR/shadows on touch and park the
  loop when idle or off screen. See `shared/README.md` in the apps workspace.
- **Wrapping a local web page / service.** Proxy through `server.ts` and keep a
  fallback when the upstream is down; remote WebViews may lack Service Worker,
  so include an HTML-inlining/iframe fallback. The remote bridge caps one app
  response at 512 KiB — use `shared/chunked-response.ts` +
  `shared/chunked-fetch.js` for larger payloads, recreate the iframe per
  navigation, and see `shared/README.md` for the injection/storage recipe.

## Reading an app's data from another conversation

When the user asks you to look at an app's data (for example to diagnose a
problem the app is surfacing in another system — not to change the app),
read it through the app's own API instead of guessing from files:

```bash
future app api <id>              # health + the list of routes the backend exposes
future app api <id> /overview    # GET /a/<id>/api/overview (JSON pretty-printed)
future app api <id> '/x?range=7d'
future app api <id> /refresh --method POST --data '{"force":true}'
```

`future app api` starts or reuses the shared service, mints its own session
and prints the body; it never needs the desktop or a token. Check the app's
`server.ts` when you want to know what a route returns or which query
parameters it takes. An app without a backend has no API: read its files under
`~/.future/apps/<id>/data/` directly (SQLite via the `sqlite3` CLI if
needed). Keep this read-only: do not edit app files when the task is only to
inspect its data, and report the numbers with their timestamps (many apps
cache or snapshot, so say how fresh the data is).

When an app declares named `actions` in `app.json`, prefer those over raw
routes when you need to *do* something (refresh, recompute, run a check):

```bash
future app actions <id>            # list declared actions (id, method, path)
future app actions <id> --json
future app action <id> <action>    # run it through the app's local route
future app action <id> <action> --json-body '{"force":true}'
```

Actions are one `/api/...` route each with a 15 s timeout; a non-2xx response
or timeout exits non-zero with the status and body. When you add a backend
operation an agent will call repeatedly, declare it in `actions` alongside
implementing the route, and keep the declaration valid (`id` unique and
kebab-case, path under `/api/`, no `..`).

To inspect the live runtime state of one or more apps (with no id, every
app), run `future app status [<id>...] [--json]`: it reports service pid/port,
each app's health and state, whether its backend is loaded, whether it is
isolated or has a running worker, cache entries/bytes against their budgets,
idle reclamation counters and the size of `data/`. It never starts the
service — with none running it exits non-zero saying `app service is not
running`.

## Saving state between runs

The app page lives at `http://127.0.0.1:<ephemeral>/a/<id>/` and the port
changes every time the service starts, so `localStorage` is keyed by a
different origin on every launch: it survives navigation, not a restart — and
while the app is running every app shares that origin. Never keep user data
there. A high score, a saved board, a chosen setting belongs in the app's
own `data/` directory through the backend (temporary file + rename, like the
`minesweeper` starter's `data/scores.json`); `localStorage` is only for a
short-lived cache of the current run, with keys prefixed by the app id.

## Changing an existing app (visual work included)

Visual requests are the most common ones and the easiest to overdo. History of
real apps shows the usual waste: a whole-theme rewrite that had to be
reverted commit by commit, the same card moved three times, one gauge value
resized twice.

- Put the palette, radii, spacing and type scale in `:root` custom properties
  at the top of `style.css`, and the card grid in one place. A theme change is
  then a small block that can be removed in one revert; never swap the whole
  stylesheet for a "style pass".
- Do exactly what the comment asks, on the element it names. Do not restyle or
  move unrelated cards in the same commit; a one-line request is a one-line
  change.
- Check both `data-theme="dark"` and `"light"` after any visual change, and keep
  numbers, units and labels readable — a prettier card that hides the data is
  a regression.
- After every change (visual or not) run `future app check <id>` and keep the
  latency it prints within the **Open speed** budget; a CSS-only edit should
  not slow the backend down, and a visual rewrite often silently does.

## Requests from the Modify composer

The user can click 修改 on the app toolbar, click elements inside the page
(an inline comment box opens beside each element), leave a comment on each, and
send them together — optionally with pasted images attached to the message.
Such a message looks like:

```
请修改应用「系统资源」（子目录 `system-monitor/`）：

1. 关于元素 `main > section.card-cpu`（文字：CPU 18%）：
这张卡片太高了，会压到下面的磁盘
2. 关于元素 `section.card-net > header`（文字：网络）：
加上下行和上行的峰值标记
3. 整体：
整体再紧凑一点
```

The prompt names the target app and its workspace subdirectory (such as
`system-monitor/`). Treat every numbered item as one requested change inside
that app subdirectory only: find the element that the CSS selector names in the
app's `index.html` / `app.js` / `style.css`, make the smallest change that
satisfies that comment, apply the general request separately, then run
`future app check <id>`. Selectors come from the live DOM (including classes
added by `app.js`), so search both the markup and the script that renders it.
Never rewrite the whole app when a comment names one element, and never edit a
sibling app subdirectory.

## What a good app looks like

The bar is "a small tool I would leave on a second monitor", not "a demo":

- One screen, no navigation. If it needs pages, it is an app.
- Fits a phone as well as the desktop pane: nothing clipped or side-scrolling
  at ~360 px, the number and controls still first.
- The number or the picture first, controls second, prose last.
- Real units and real labels (`M3 Ultra · 80 核`, `10 年美债 5.01%`), never
  `value1`/`count`.
- Dense enough to be useful: an app with two facts should be one card, not a
  page of empty space.
- Empty and error states that say what happened and what to do, in the user's
  language. An app that shows `undefined` is a broken app.
- No emoji, no gradients for their own sake, no fake data presented as real. If
  a value is unavailable, say so.

Five starter apps are installed when the user enables apps, and are worth
copying from: `system-monitor` (polling backend, per-core bars, CPU/memory/GPU
disk/network cards), `token-usage` (reads a local SQLite file through
`node:sqlite`, cached for 45 s, daily stacked bars and leaderboards),
`minesweeper` (a game whose backend persists scores under `data/`),
`daily-toolkit` (calculator, notes and a pomodoro timer in one app) and
`quick-reference` (a static lite app showing every declarative component type
from `app.json` alone).

## Shared components

Common code lives in `~/.future/apps/shared/` inside the same workspace Git
repository, so several apps can reuse it without duplicating files:

- From an app page or asset, reference it as `_shared/<path>` (for example
  `<script src="_shared/format.js"></script>` or
  `<link rel="stylesheet" href="_shared/theme.css">`); the runtime maps the
  `_shared/` prefix to the workspace's `shared/` directory.
- From an app's `server.ts`, import it with `../shared/<file>.ts`.
- Put only genuinely shared, reusable pieces there; keep app-specific code in
  that app's subdirectory, and commit `shared/` changes with the app change that
  needed them.

## Data sources

- **Local machine**: `node:os`, `node:fs`, or a platform command through
  `child_process` with a timeout. The desktop launches the service with a short
  PATH, so probe absolute paths (`/opt/homebrew/bin/...`, `/usr/bin/...`) and
  fall back to `PATH`.
- **A local database**: `node:sqlite` (`DatabaseSync`, read-only) on Node, or
  `bun:sqlite`, or `psql` / `sqlite3` through `execFile` with a timeout. Keep
  queries bounded and cache the result (30–60 s) so opening the app does not
  hammer the database.
- **The network**: only from the backend (`fetch`), never from the app page,
  and say in the app where the data comes from. Cache it.
- **Remote systems** (SSH, a production database, `psql` / an API with a slow
  query): run it only during a warm-up or a background refresh, never in a
  request. Write the snapshot to `data/` so a restart still opens with data,
  return the stale snapshot with its timestamp while refreshing, and show the
  time of the data on the page. The starter `future-server` app is the
  reference.

## Debugging an app that does not open

1. `future app list` — is the manifest `invalid`? The error is printed under
   the id.
2. `future app check <id>` — which step fails: entry, backend import, health,
   a lite `source` route, or a declared widget/action route (lite apps have no
   entry check).
3. `future app logs --lines 50` — the backend's exception and its stack.
4. `future app status <id>` — is the service running and the app loaded? Is an
   isolated app's worker live, how much cache is in use, how big is `data/`?
   It only reads a running service and also takes `--json`.
5. `future app doctor` — no Node/Bun found is the one failure that stops every
   backend; the app page shows the same message. Tell the user to install
   Node.js 22.6+ or Bun (asking first) or to enable apps in Settings.
6. Still stuck after a backend change: `future app open <id>` starts a fresh
   service and prints a URL to try in a browser.

## Hard rules

- When modifying an app, stay inside the subdirectory named by the request;
  only edit `shared/` when the request needs a shared component.
- Do not copy untrusted code (a page, a snippet, an attachment) into an app.
  An app backend runs as the user, with their permissions.
- No secrets in app files. If an app needs a key, the answer is a different
  design.
- Do not edit `.runtime/`, `.state/` or `logs/`; they belong to the service.
- Do not move an app's data out of `data/`, and do not delete an app the user
  did not ask to remove (`future app rm <id> --yes`).
- Every user-visible string follows the language the user is speaking.
- Do not enable or disable apps on the user's behalf (no editing settings
  files to flip the switch); the setting belongs to them.
