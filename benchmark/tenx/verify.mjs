#!/usr/bin/env node
/**
 * Independent D1-D6 verification runner for the FutureOS 10x round.
 *
 * Usage (from the repository root):
 *   node benchmark/tenx/verify.mjs benchmark    # D1-D6 independent checks + metrics
 *   node benchmark/tenx/verify.mjs regression   # affected desktop/mobile/remote suites
 *   node benchmark/tenx/verify.mjs all          # both (default)
 *
 * The script never writes product source or docs. It exits non-zero on the
 * first failing command so CI or a reviewer can reuse it directly.
 */
import { spawnSync } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const npx = process.platform === "win32" ? "npx.cmd" : "npx";
const npm = process.platform === "win32" ? "npm.cmd" : "npm";

const benchmark = [
  {
    label: "benchmark: D1-D6 independent verification",
    cwd: root,
    command: npx,
    args: ["vitest", "run", "--config", "benchmark/tenx/vitest.config.mts"],
  },
];

const regression = [
  {
    label: "desktop: agent + markdown + i18n + affected layout hooks",
    cwd: resolve(root, "desktop"),
    command: npx,
    args: [
      "vitest",
      "run",
      "src/features/agent",
      "src/features/markdown",
      "src/i18n",
      "src/components/layout/hooks/useFutureAccount.test.ts",
      "src/components/layout/hooks/useFutureAccount.events.test.ts",
      "src/components/layout/hooks/useThreadDialogs.test.tsx",
      "src/components/layout/hooks/useThreadDialogs.title.test.tsx",
      "src/components/layout/hooks/useThreadDialogs.failures.test.tsx",
      "src/components/layout/AppShell.test.tsx",
    ],
  },
  {
    label: "mobile: gen-version",
    cwd: resolve(root, "mobile"),
    command: npm,
    args: ["run", "gen-version"],
  },
  {
    label: "mobile: chat + approval + remote timeline controller",
    cwd: resolve(root, "mobile"),
    command: npx,
    args: [
      "jest",
      "--runInBand",
      "src/features/chat",
      "src/components/__tests__/approvalState.test.ts",
      "src/components/__tests__/PendingApprovalCard.test.ts",
      "src/remote/__tests__/useTimelineController.test.ts",
    ],
  },
  {
    label: "remote-client: full package suite",
    cwd: resolve(root, "packages/remote-client"),
    command: npx,
    args: ["jest", "--runInBand"],
  },
];

function runGroup(name, commands) {
  console.log(`\n=== ${name} ===`);
  const started = Date.now();
  for (const entry of commands) {
    console.log(`\n$ (cd ${entry.cwd} && ${entry.command} ${entry.args.join(" ")})`);
    const result = spawnSync(entry.command, entry.args, {
      cwd: entry.cwd,
      env: process.env,
      stdio: "inherit",
      shell: false,
    });
    if (result.error) {
      console.error(`${entry.label} failed to start: ${result.error.message}`);
      process.exit(1);
    }
    if (result.status !== 0) {
      console.error(`\n${entry.label} failed with exit code ${result.status}`);
      process.exit(result.status ?? 1);
    }
  }
  console.log(`\n${name}: all commands passed in ${((Date.now() - started) / 1000).toFixed(1)}s`);
}

const mode = process.argv[2] ?? "all";
if (mode === "benchmark")
  runGroup("benchmark", benchmark);
else if (mode === "regression")
  runGroup("regression", regression);
else if (mode === "all") {
  runGroup("benchmark", benchmark);
  runGroup("regression", regression);
}
else {
  console.error(`Unknown mode "${mode}". Use benchmark, regression, or all.`);
  process.exit(2);
}
