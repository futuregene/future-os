# FutureOS Apps workspace

This directory is the single FutureOS workspace and Git repository shared by
all apps. Every app lives in its own subdirectory; the directory name is the
app id (for example `system-monitor/`).

- **Stay inside the requested app.** A modification message names the app and
  its subdirectory, such as `system-monitor/`. Only change that subdirectory
  unless the request explicitly also asks for a shared component.
- Each app directory has `app.json`, `index.html`, its assets and an optional
  `server.ts`. Keep each app's persistent user data in its own `data/`
  directory (ignored by Git).
- Reusable code shared by several apps lives in `shared/`. App pages can
  reference it as `_shared/<path>` (the runtime maps that prefix to this
  directory's `shared/`); `server.ts` can import it with `../shared/<path>`.
- `.runtime/`, `.state/`, `logs/`, `apps.json` and `package.json` belong to the
  app service — do not edit them by hand.
- Validate with `future app check <id>` and commit with an `app(<id>): ...`
  message. Do not rewrite earlier commits.
