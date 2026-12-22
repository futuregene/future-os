// Run `bun build.mjs` here to rebuild all starters, or in an installed app
// to rebuild just that app. Opening the app never requires a build tool.
import { existsSync } from "node:fs";
import { join } from "node:path";

const root = import.meta.dir;
const installed = existsSync(join(root, "app.json"));
const apps = installed ? ["."] : ["daily-toolkit", "minesweeper", "system-monitor", "token-usage"];
for (const app of apps) {
  const result = await Bun.build({
    entrypoints: [join(root, app, "app.js")],
    outdir: join(root, app, "dist"),
    target: "browser",
    format: "iife",
    minify: true,
    // In a checkout the workspace's shared/ files are embedded by workspace.rs.
    plugins: installed ? [] : [{
      name: "workspace-helpers",
      setup(build) {
        build.onResolve({ filter: /^\.\.\/shared\// }, ({ path }) => ({
          path: join(root, "..", "workspace_" + path.slice("../shared/".length).replaceAll("-", "_")),
        }));
      },
    }],
  });
  if (!result.success) throw new AggregateError(result.logs, `Failed to build ${app}`);
}
