import { defineConfig } from "vitest/config";

// Running `npx vitest run` at the repository root used to collect every
// workspace's test files at once (desktop's 460 plus each `packages/*`), with
// no project config at all — so desktop's `setupFiles`
// (`desktop/src/test/i18nTestSetup.ts`), its jsdom environment and its path
// aliases never applied, and 324 files failed on `NO_I18NEXT_INSTANCE`.
//
// The front-end suite is one project with its own config: `desktop/vite.config.ts`.
// Point the root command at it so a bare `npx vitest run` means "the desktop
// lane" instead of an unconfigured merge of unrelated workspaces. `packages/*`
// keep their own configs and are run per workspace (`npm --prefix packages/x test`).
export default defineConfig({
  test: {
    projects: ["desktop"],
  },
});
