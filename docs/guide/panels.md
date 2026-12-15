# Panels

A panel is a small local app: an HTML/JS page plus an optional TypeScript
backend, stored in one directory under `~/.future/panels/`. The desktop lists
them behind one entry at the top-left of the rail and opens a panel in the main
column; the agent creates and validates them with `future panel`. There is no
build step, no packaging and no registration.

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
`json()`, `text()`, `panelId`, `dataDir`. A handler returns an object/array
(JSON), a string (text/plain), a `Buffer`, or a `Response`. A thrown error is a
500 for that request only — the service and every other panel stay up. Requests
are served by a `ThreadingHTTPServer`-equivalent (Node's per-request async), so
one slow panel does not block the others' static files.

Limits: 32 MiB request body, standard library only, one process. A panel that
blocks the event loop for seconds (a synchronous `psql` exec, a huge sort)
delays everything else — keep such work bounded and cached.

## CLI

```text
future panel list [--json]                 every panel, state, whether the service runs
future panel new <id> --title "…"          scaffold (panel.json + page + server.ts stub)
future panel check [<id>…] [--json]        manifest → entry HTTP → backend import → health
future panel open <id> [--theme dark]      start/reuse the service, print a tokenised URL
future panel pin|unpin <id>                top of the desktop list
future panel rm <id> --yes                 delete the directory, data included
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
  *for*. It exists only while at least one panel does (`panelCount > 0`), and
  collapses into the icon column in the same slot.
- The list: search over id/title/description, pinned section first, then by last
  opened, then by title. Cards stretch to fill the row, so three panels read as
  a full page rather than as three islands in an empty one; each carries the
  icon, title, description and a "backend" mark, and a broken panel says why
  instead of disappearing.
- Opening fills the main column with the panel and a thin toolbar (close, title,
  reload, fullscreen, open in browser). The list keeps its query and scroll
  position behind it.
- Fullscreen takes the whole window: the rail and the app's chrome step aside
  and the window goes native-fullscreen, so the OS title bar goes too. `Esc`
  leaves, and so does closing the panel; a window the reader had already put in
  native fullscreen themselves is left in it.
- The list is polled every 5 s (plus window focus), because a panel appears
  because an agent wrote a directory — there is no event to listen to, and a
  scan is cheap.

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
  entry's visibility rule, pinning, and the frame's sandbox attributes.
- Screenshots: `scripts/screenshots/scenarios.d/panels.json` captures the entry,
  the list and all three example panels against the real panel service.
