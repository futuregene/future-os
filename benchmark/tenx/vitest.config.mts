import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const require = createRequire(import.meta.url);

export default defineConfig({
  root,
  resolve: {
    alias: {
      // Match desktop/vite.config.ts: the DOM entry touches `document` at
      // import time, which breaks the Markdown worker/parser in Node.
      "decode-named-character-reference": require.resolve("decode-named-character-reference"),
    },
  },
  test: {
    include: ["benchmark/tenx/tests/**/*.test.{ts,tsx}"],
    environment: "node",
    maxWorkers: "50%",
    testTimeout: 120_000,
    hookTimeout: 30_000,
    // Individual jsdom tests opt in with `// @vitest-environment jsdom`.
    setupFiles: [path.join(root, "desktop/src/test/i18nTestSetup.ts")],
  },
});
