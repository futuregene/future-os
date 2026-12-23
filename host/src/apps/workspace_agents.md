# FutureOS Apps workspace

This directory is the single FutureOS workspace and Git repository shared by
all apps. Every app lives in its own subdirectory; the directory name is the
app id (for example `system-monitor/`).

- **Stay inside the requested app.** A modification message names the app and
  its subdirectory, such as `system-monitor/`. Only change that subdirectory
  unless the request explicitly also asks for a shared component.
- Each app directory has `app.json`, `index.html`, its assets and an optional
  `server.ts`. Keep each app's persistent user data in its own `data/`
  directory (ignored by Git). A **lite app** declares `lite.components` in
  `app.json` (types `metric`, `text`, `list`, `table`, `bar`, `line`) and is
  rendered natively by FutureOS; it needs no `index.html`, frontend script or
  CSS, and a component either has inline data or one backend `/api/...`
  `source` read with GET. Validate it with `future app check <id>` too.
- Reusable code shared by several apps lives in `shared/`. App pages can
  reference it as `_shared/<path>` (the runtime maps that prefix to this
  directory's `shared/`); `server.ts` can import it with `../shared/<path>`.
- `.runtime/`, `.state/`, `logs/`, `apps.json` and `package.json` belong to the
  app service — do not edit them by hand.
- Validate with `future app check <id>` and commit with an `app(<id>): ...`
  message. Do not rewrite earlier commits.
- **Remote pages can show the shell without running the app.** `future app check`
  checks the entry and backend, not browser execution. Remote loading follows
  HTML asset links, not JavaScript imports (including `./_shared/...`). Bundle
  dependencies from `../shared/` into one script linked from `index.html`. For
  bundled starters, edit `app.js`, run `bun build.mjs` in the app directory and
  commit `dist/app.js` with the source. Reload alone does not rebuild it.
- **Verify the remote page**, not just localhost. Check the console, the first
  populated value and one interaction at desktop and phone widths. For known
  JSON routes use `response.json()` on success even if the bridge omits
  `Content-Type`. For wide boards, test both scroll edges: use `margin: auto`
  on a non-shrinking flex child so centering cannot hide the first column.
- **Heavy canvas / 3D apps** have no runtime build step: keep large libraries
  in `vendor/` (the CSP blocks CDNs), bundle `src/` into one committed ESM file
  (for example `dist/app.js` via `build.sh` + esbuild), and link it with
  `rel="modulepreload"`. Show a loading veil and `await nextPaint()` before
  heavy init. A phone renders the canvas itself, not a video stream: cap frames,
  DPR and shadows with `_shared/render-budget.js`, and park the loop when idle
  or off screen. See `shared/README.md` for the recipe and helper API.
- **Wrapping a local web page / service:** proxy through `server.ts`, keep a
  fallback when the upstream is down, and do not rely on Service Worker alone
  (remote WebViews may lack it) — have an HTML-inlining/iframe fallback. The
  remote bridge caps one app response at 512 KiB: use
  `shared/chunked-response.ts` + `shared/chunked-fetch.js` for large payloads.
  Recreate the iframe per navigation and inject the storage/fetch/EventSource
  shim described in `shared/README.md`.
