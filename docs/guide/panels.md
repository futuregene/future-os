# Panels

A panel is a small local app: an HTML/JS page plus an optional TypeScript
backend, stored in one directory under `~/.future/panels/`. The desktop lists
them behind one entry in the rail (between scheduled tasks and remote) and
opens a panel in the main column; the agent creates and validates them with
`future panel`. There is no build step, no packaging and no registration.

**Panels are off by default.** Turning them on in Settings → Panels is what
shows the entry and installs the `future-panel` skill plus two starter panels
(System resources, Token usage); turning them off hides the entry, stops the
service and removes the skill from the agent's skill directory.

The design decision that shapes everything else: **one service hosts every
panel**, on one loopback port, and a panel is a path prefix on it. A second
Python/Node process per panel would multiply startup cost, ports and failure
modes for no benefit — panels are small, and they are trusted code running as
the user.

```
http://127.0.0.1:<ephemeral>/p/<id>/          static entry + assets
http://127.0.0.1:<ephemeral>/p/<id>/api/...   the panel's server.ts
http://127.0.0.1:<ephemeral>/__panels/*       supervisor control plane
```

## On disk

See [directory layout](directory-layout.md#futurepanels--local-panels) for the
full map. The two files that matter:

`~/.future/panels/<id>/panel.json`

```json
{
  "id": "system-monitor",
  "title": "系统资源",
  "description": "实时 CPU、GPU 与内存占用",
  "icon": "gauge",
  "entry": "index.html",
  "backend": "server.ts",
  "createdAt": "2026-12-14T10:00:00Z",
  "version": 1
}
```

- `id` must equal the directory name, and is the URL segment:
  `^[a-z0-9][a-z0-9-]{1,47}$` (kebab, 2–48 chars).
- `entry` and `backend` are relative paths inside the panel; `..` and absolute
  paths are refused, and the file must exist.
- `backend` is omitted for a page-only panel (`nebula` is one).
- `icon` is a name from a fixed list (`host/src/panels/` → `panelIcons.ts`);
  unknown names fall back to the generic glyph. An unknown icon must never break
  the list.

`~/.future/panels/panels.json` holds only UI state — pinned ids in pin order and
each panel's last-open time. Which panels exist is always the directory scan, so
writing a directory is all it takes to add one.

## The service

`host/src/panels/runtime/main.ts` is a single dependency-free TypeScript file.
It is compiled into the binary and extracted to `~/.future/panels/.runtime/<n>/`
on first use, so a packaged build and a development build run byte-identical
code, and `future panel new` scaffolds against the same runtime the desktop uses.

**Interpreter.** Node ≥ 22.6 (type stripping; 22.6–23.5 needs
`--experimental-strip-types`, which the supervisor adds) or Bun. The supervisor
probes `PATH` *and* absolute locations (`/opt/homebrew/bin`, `/usr/local/bin`,
`~/.bun/bin`, `~/.volta/bin`, `~/.asdf/shims`), because a GUI-launched app gets a
short `PATH`. `FUTURE_PANELS_RUNTIME` overrides the choice. Nothing found is the
one failure that stops every backend; `future panel doctor` says so and the
desktop shows the same message.

**Start-up handshake.** The service binds `127.0.0.1:0` and prints one line —
`{"event":"ready","port":…}` — which the supervisor reads from the child's
stdout; everything after that is drained into the log. The port is ephemeral by
design: a fixed port collides with whatever else the user runs, and the token
already scopes access.

**Lifetime.** The desktop starts it lazily (first panel open) and passes
`--watch-parent`, so the service exits when the app's stdin pipe closes — no
orphan process after a crash. The CLI is the opposite case: `future panel open`
prints a URL and returns, and a person opens that URL later, so it starts the
host detached (no `--watch-parent`) and the service lives until it is closed
(the desktop's stop/restart, or ending the pid recorded in `.state/server.json`).
`.state/server.json` carries the pid, port and control token, so a second client
(the CLI, a second window) reuses a healthy service instead of starting another.
The host deletes that file when it exits, and only while the pid in it is still
its own; any client that reads a record naming a dead service drops it too, so a
stale pointer never survives on disk. `future panel serve` runs the same runtime
in the foreground for debugging.

**Reloading.** Static files are read per request with `no-cache`. A backend is
imported once per panel and re-imported when its mtime changes; the panel's own
toolbar can also mint a new session and reload the frame.

## Auth and isolation

No cookies: the app's own page is `tauri://` and a loopback iframe would be a
third-party context, so a cookie-based session is exactly the thing browsers
drop.

1. Opening a panel asks the supervisor to mint a **panel session token**:
   random, bound to that panel id, 12-hour TTL, in-memory (256 max).
2. The iframe URL carries it in the fragment:
   `/p/<id>/#__token=<session>&__theme=dark`. A fragment never reaches the
   server, so it stays out of request logs and `Referer`.
3. The injected `/p/<id>/__future_panel.js` reads the fragment, moves the token
   into `sessionStorage` (survives a reload), strips the fragment from the
   address bar, and wraps `fetch`/`XMLHttpRequest` so requests to
   `/p/<id>/api/…` carry `Authorization: Bearer <session>`. Panel code does no
   auth work of its own.
4. Static files are readable on loopback with no token — but `api/`, `data/`,
   `panel.json`, `server.ts` and dotfiles are not servable, and traversal or a
   symlink escape is refused.
5. API requests require a token whose bound panel equals the path, so panel A's
   token cannot call panel B. `Host` must be `127.0.0.1:<port>` and the peer must
   be loopback, which is what defeats DNS rebinding.

The page is served with a CSP that keeps the model simple and offline-safe:
`script-src 'self'`, `connect-src 'self'`, `frame-ancestors` limited to the app's
origins. No CDN, no inline script, no eval. Data that needs the network is
fetched by the backend, not by the page.

`iframe sandbox="allow-scripts allow-same-origin allow-forms allow-modals
allow-downloads allow-popups"` (no `allow-top-navigation`): a panel cannot
navigate the app or reach Tauri's IPC. Note the honest part of this model: the
**backend** is ordinary code running as the user. Installing a panel is running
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
`json()`, `text()`, `panelId`, `dataDir` and `openDb(name?)`. `openDb` opens
`data/<name>.db` (default `panel.db`) with WAL and `busy_timeout = 5000`, on
`node:sqlite` or `bun:sqlite` whichever the runtime has, returning
`{ all, get, run, close }`. A handler returns an object/array
(JSON), a string (text/plain), a `Buffer`, or a `Response`. A thrown error is a
500 for that request only — the service and every other panel stay up. Requests
are served by one Node event loop, so synchronous work inside a request (a big
parse, a synchronous SQLite scan) stalls every other panel's requests too; keep
it under ~50 ms and move heavier work to warm-up, a subprocess, or a worker.

A backend may export `dispose()` to release module-level resources (timers,
watchers). The runtime calls it when `server.ts` is rewritten and re-imported
or when the panel is unloaded (deleted).

Limits: 32 MiB request body, standard library only, one process.

**Unloading.** `POST /__panels/unload {panel}` (control plane) drops one
panel's imported module, route caches, manifest caches and sessions without
stopping the service — deleting a panel uses it so the pages of other open
panels keep working. A `401` from a panel API makes the injected runtime post
`future-panel:unauthorized` to the app, which mints a fresh session and sends
`future-panel:token` back to the page.

**Caching slow reads.** A route entry may be an object instead of a function:
`{ handler, cacheMs, staleMs, cacheKey }`. For `cacheMs` the runtime serves the
rendered bytes without running `handler`; for the next `staleMs` it answers
immediately with the stale bytes and refreshes in the background (one refresh
shared by concurrent callers). `cacheKey` defaults to method + path + query; a
backend reload drops that panel's cache; responses carry `X-Panel-Cache:
hit|stale|miss|refresh`, and `x-panel-refresh: 1` forces a refresh. Starters
such as `token-usage` use it for their SQLite reads.

**Opening speed is a product metric.** The runtime preloads a panel's
`server.ts` as soon as the panel is opened (session minted or entry page
requested) — one import shared with the first request — so import-time warm-up
overlaps the browser loading the page. Every API request is logged with its
latency and cache state (`[panel:<id>] GET /overview 346ms (miss)` then `0ms
(hit)`), visible in `future panel logs`; `future panel check` prints the entry
and first-backend latency in ms. The starters show the pattern: `system-monitor`
answers in ~20 ms by reading GPU details from `ioreg` and letting the slow
`system_profiler` refresh in the background; `token-usage` runs one 30-day
SQLite scan at import (single-flight, shared with the first `/overview`) and
derives every range from it, cached in the route and in `localStorage`.

**Page state does not survive a restart.** The panel page's origin is
`http://127.0.0.1:<port>` and the port is ephemeral, so `localStorage` is a
fresh store on every service start (and shared by every panel while the service
runs). Keep durable user data in the panel's `data/` directory through the
backend; `localStorage` is only a short-lived cache keyed with the panel id.

## The settings switch

Panels are off by default (`app_settings.panels_enabled = false`). Turning the
switch on in Settings → Panels:

1. installs the `future-panel` skill at
   `~/.future/skills/future-panel/SKILL.md` (rewritten only when the contents
   differ, so an upgrade replacing the skill text replaces the old copy) and
   refreshes the agent's skill cache, so the Skills page and the model see it
   immediately;
2. writes the two starter panels (`system-monitor`, `token-usage`) — only the
   directories that do not exist yet, so a starter panel the user or agent
   edited is kept; they are embedded in the binary and install offline;
3. probes the TypeScript runtime. Found: done. Missing: Settings reports it and
   opens a new conversation that asks the agent to install Node ≥ 22.6 or Bun
   and verify with `future panel doctor` and `future panel list` (the prompt
   says to tell the user before installing system software).

The entry follows the switch alone, not how many panels exist: once enabled the
rail entry is there even with zero panels, and the list page has its own empty
state. Turning the switch off stops the panel service and uninstalls the skill
(the directory goes too when empty); the panel directories stay, and turning it
back on brings them back. The app also reconciles the disk with the switch on
every launch (both directions are idempotent and write nothing when already
right): while panels are off the skill is not in the agent's skill directory,
so the agent never offers a panel the user cannot open.

## CLI

```text
future panel list [--json]                 every panel, state, whether the service runs
future panel new <id> --title "…"          scaffold (panel.json + page + server.ts stub)
future panel check [<id>…] [--json]        manifest → entry HTTP → backend import → health, with ms latencies
future panel open <id> [--theme dark]      start/reuse the service, print a tokenised URL
future panel api <id> [<path>] [--method M] [--data JSON] [--raw]
                                           read a panel backend's data (empty path = routes)
future panel pin|unpin <id>                top of the desktop list
future panel rm <id> --yes                 remove the directory + data/, workspace, conversations, panel tasks
future panel serve [--port N]              the runtime in the foreground
future panel doctor [--json]               interpreter, runtime files, service, log path
future panel logs [--lines N] [--follow]   the service log
future panel skill [--print]               install the future-panel agent skill
```

`check` is the acceptance step: it is what the skill runs, and what CI could run
against an example panel. It exits non-zero on the first failing step and names
it.

## Desktop

- The entry is a standing row in the rail, between scheduled tasks and remote —
  a place you keep going back to, next to the two things a panel is usually
  *for*. It follows the settings switch (`panelsEnabled`), not the number of
  panels, and collapses into the icon column in the same slot. Turning the
  switch off while the panels page is open returns to chat.
- A new panel starts with `"draft": true` in `panel.json`: its card shows a
  Building badge and opening it shows "This panel is still being built" instead
  of the scaffold counter, without minting a session. When the agent clears the
  flag the 5-second list poll flips the snapshot and the real panel opens by
  itself; `future panel check` fails on a draft so the agent cannot forget.
- Delete: each card has a delete button (visible on hover) that asks first and
  lists what goes — the panel directory with `data/`, its workspace and the
  conversations inside it, and any scheduled task that pointed at the panel —
  then removes all of it (unloads that panel from the shared service without
  stopping it — every other open panel keeps its session — deletes tasks,
  thread trees, the workspace row, the directory, and forgets its pin/order
  state).
- First-run guides: the first visit to the panel list shows a five-step tour
  (add a panel, pin, rename and describe, delete, reorder); the first time a
  panel is opened a four-step tour shows clicking Modify, picking an element,
  pasting a screenshot and sending — the element step opens the modify box
  automatically. The overlay only intercepts its own buttons, so the page stays
  usable, and Esc or Skip closes it. Each tour is remembered in `localStorage`
  (`future.panels.guide.list` / `future.panels.guide.panel`) and can be
  reopened from the `?` button on the list header and the panel toolbar.
  opened, then by title. Cards are a fixed width so three panels read as three
  cards; each carries the icon, title and description, and a broken panel says
  why instead of disappearing. Pressing and holding a card (past a small
  movement threshold) drags it: drop within a section to reorder, across the
  boundary to pin or unpin; dragging is disabled while a search narrows the
  list. Cards have no Modify button.
- Rename / description: hovering a card shows a pencil beside the pin and delete
  buttons; clicking it opens a name and description form in place (Escape or
  Cancel leaves, an empty name is rejected). Saving rewrites `title` and
  `description` in `panel.json` (other fields kept verbatim, the manifest
  re-validated) and commits `Update panel name and description` in the panel
  repository; the list updates on refresh.
- The list starts with a **Create panel** card (dashed border, first in the
  card area), which opens a new chat with the request prefilled
  (`Create a panel that: ` / `请创建面板实现功能：`). Searching narrows the list to
  matching cards, so the create card steps out; the empty state has the same
  entry.
- **Keyboard.** While the Panels section is on screen it takes the bare keys
  (rebindable in Settings → Keyboard shortcuts → "Panels page"): `←`/`→` move
  the selected card in the list or switch to the previous/next panel while one
  is open; `↩` opens the selected card; `f` toggles full screen; `Esc` steps back
  one layer — out of full screen, out of the modify box, back to the list. While
  a panel's frame has focus, its injected runtime forwards the keys to the app;
  keys aimed at a field or a button stay with the control.
- The panels view remembers whether it was left on the list or on one panel
  (localStorage): switching to another section and clicking Panels returns to
  the last-opened panel; Back to list makes the list the remembered state; a
  panel removed from disk falls back to the list.
- Opening fills the main column with the panel and a thin toolbar (Modify,
  close, title, reload, fullscreen, open in browser). The panel page fills that
  column edge to edge. The list keeps its query and scroll position behind it.
- **State is kept.** A panel page that has been opened is never unmounted: going
  back to the list, switching to another panel, or leaving the section and
  returning only hides its iframe, so scroll position, typed input, chart state
  and running scripts are still there when it is shown again — no reload and no
  new session. The three most recently opened panels stay alive; older ones
  reload the next time they are opened. A hidden panel does not answer
  shortcuts, closes its modify box, and is told it is off screen: the runtime
  sets `window.futurePanel.active = false` and fires
  `futurepanel:visibilitychange`, so polling pauses until it is shown again.
- **No reload for theme or session renewal.** Switching light/dark posts
  `future-panel:theme` to the live page (its runtime flips `data-theme` and
  fires `futurepanel:themechange`) instead of reminting the URL; the URL is
  minted only on open and on the reload button. If a kept-alive panel outlives
  its 12-hour session, its runtime reports `future-panel:unauthorized` on a 401
  and the frame mints a fresh session and hands the new token to the same
  document (`future-panel:token`), so the page recovers in place.
- **Modify in the page.** The toolbar's Modify puts the injected panel runtime
  into an element picker: hovering outlines the element, and clicking an element
  opens a small comment box right beside it (inside a shadow root, so the
  panel's own CSS cannot touch it; its colors and font are the app's resolved
  theme tokens, pushed into the frame with the annotate message, so it follows
  the current light/dark theme and palette rather than a fixed look). Add
  appends the comment to the list below
  and leaves the picker active for the next element. The bottom box also takes
  general requests (Add) and pasted images (kept as attachments on the message,
  up to four); Send to agent turns every element comment, general request and
  image into one message. Element text is what the user called out, so the
  prompt names the element, not just a redraw.
- Fullscreen takes the whole window: the rail, the app's chrome and the
  panel's own title bar step aside, and the window goes native-fullscreen, so
  the OS title bar goes too. `Esc` leaves — from the app window or from inside
  the focused panel (its runtime forwards the key) — and closing the panel also
  leaves; a window the reader had already put in native fullscreen themselves
  is left in it.
- The list is polled every 5 s (plus window focus and returning to the window),
  because a panel appears because an agent wrote a directory — there is no event
  to listen to, and a scan is cheap. The poll only runs while the Panels view
  is on screen and the window is visible, and a scan whose result is unchanged
  does not replace the snapshot (no re-render). Entering the Panels view starts
  the panel host in the background once (`panels_warm`), so the first click
  does not wait for the interpreter to boot.

## Panel workspaces and the default model

Every panel directory is also a Git repository and a FutureOS workspace
(`~/.future/panels/<id>`): when a panel is installed or created the directory is
`git init`-ed with an initial commit, and `.gitignore` keeps `data/` out of
history.

A message sent from the in-page modification composer runs in that panel's
workspace: the first modification starts a conversation in it, later ones reuse
the latest active conversation there. If that conversation has grown past 400
display entries, a fresh conversation is started in the same workspace and the
message goes to it. The conversation starts on the agent's default model
(`defaultModel` in `~/.future/agent/settings.json`): pick it from the **Default
model** dropdown at the top of Settings → Models (also `future config set
defaultModel provider/model` and the TUI's model picker). A saved choice wins even
when the platform catalogue declares its own default; only when nothing has
been picked, or the saved choice is now unavailable or hidden, does the agent
fall back to the platform-declared default and then the first available model.
Changes an agent makes to a panel are therefore
reviewable commits in that repository (`git diff` / `git log`).

## Security summary

| Surface | Trust |
|---|---|
| Panel page | Untrusted-ish: separate origin, sandboxed, CSP `'self'`, no Tauri IPC |
| Panel backend | Trusted local code: same user, same filesystem, standard library |
| Static files | Loopback-readable, no token; secrets must not live in them |
| API | Panel-bound session token, loopback + `Host` check |
| Control plane | Process token held only by the supervisor, `0600` state file |

The one thing this does not do is isolate panels **from each other** at the OS
level: they share a process, so a panel that calls `process.exit()` takes the
service down for everyone until the supervisor restarts it. That restart is
automatic; a panel that keeps crashing is visible in the list and the log.

## Reading a panel's data from another conversation

A panel's data is also useful outside the panel page: a panel exposing a
production problem can be inspected from any conversation. `future panel api`
reaches the same API the page uses — it starts or reuses the service, mints
its own session and prints the body (JSON pretty-printed):

```bash
future panel api future-server            # health: lists the routes the backend exposes
future panel api future-server /overview  # GET /p/future-server/api/overview
future panel api token-usage '/overview?range=7d'
future panel api <id> /refresh --method POST --data '{"force":true}'
```

`--raw` keeps the response body verbatim; a non-2xx status exits non-zero with
the status and body. `future panel api` is read-only in spirit — it hands an
agent the numbers, not a reason to edit the panel. Panels without a backend
(no `server.ts`) have no API; their data files live under
`~/.future/panels/<id>/data/` and can be read directly.

## Debugging

1. `future panel list` — manifest invalid? The reason is printed under the id.
2. `future panel check <id>` — which step failed: entry, import, or health.
3. `future panel logs --follow` — the backend exception and stack.
4. `future panel doctor` — interpreter missing is the failure that stops all
   backends.
5. `future panel open <id>` — a tokenised URL to try in a real browser, where
   devtools are available.

## Tests

- `host/src/panels/runtime/main.ts` is exercised end to end by `future panel
  check` against a live service; the smoke path is
  `FUTURE_HOME=/tmp/x future panel new demo && future panel check demo`.
- Rust: manifest validation and scanning (`host/src/panels/manifest.rs`), state
  ordering (`state.rs`), and the skill's presence (`skill.rs`).
- Desktop: `desktop/src/features/panels/*.test.tsx` covers ordering/search, the
  entry's visibility rule (follows the settings switch), pinning, and the
  frame's sandbox attributes.
- Settings: `host/src/panels/setup.rs` and `defaults/mod.rs` cover installing
  the skill and starter panels on enable, never overwriting an existing
  directory, and removing the skill while keeping panels on disable.
- Screenshots: `scripts/screenshots/scenarios.d/panels.json` captures the entry,
  the list and all three example panels against the real panel service.
