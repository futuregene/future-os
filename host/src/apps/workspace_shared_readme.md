# Shared app components

Reusable frontend and backend helpers that belong to more than one FutureOS app
live here, in the same single workspace repository as the apps.

- From an app page or client-side asset, reference a file as
  `_shared/<path>` (for example `_shared/theme.css`); the app runtime resolves
  that prefix to this directory.
- From an app's `server.ts`, import it with a relative path such as
  `../shared/<file>.ts` (the workspace root is one level above every app
  subdirectory).
