// Deterministic contract tests for remote incremental resource sync in main.ts:
// content-addressed resource manifest, hash-addressed asset route, cache hits,
// single-resource changes, reload invalidation and path traversal safety.
// Spawns the app host on an ephemeral loopback port with an isolated home.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const mainTs = process.argv[2] ?? join(dirname(fileURLToPath(import.meta.url)), "main.ts");
const runtimeArgs = JSON.parse(process.env.FUTURE_REMOTE_TEST_RUNTIME_ARGS || "[]");
const HASH_RE = /^[a-f0-9]{64}$/;
let mtimeTick = 0;

function writeFile(path, contents) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, contents);
}

// Rewrite with a strictly newer mtime so Node never observes the same
// mtimeMs (the runtime's manifest and module caches key on it).
function rewriteWithNewMtime(path, contents) {
  writeFileSync(path, contents);
  mtimeTick += 1;
  const when = new Date(Date.now() + 10_000 + mtimeTick * 1_000);
  utimesSync(path, when, when);
}

function sha256(value) {
  return createHash("sha256").update(value).digest("hex");
}

function writeScopeApp(home, id = "sync-demo") {
  const dir = join(home, id);
  writeFile(join(home, "shared", "tile.svg"), "<svg>shared-tile</svg>");
  writeFile(join(home, "shared", "theme.css"), ":root { --accent: red; }");
  writeFile(
    join(dir, "app.json"),
    JSON.stringify({
      id,
      title: "Sync Demo",
      entry: "index.html",
      backend: "server.ts",
    }),
  );
  writeFile(
    join(dir, "index.html"),
    [
      "<!doctype html><html><head>",
      '<link rel="stylesheet" href="style.css">',
      '<link rel="stylesheet" href="_shared/theme.css">',
      "</head><body>",
      '<img src="pic.svg">',
      '<script src="app.js"></script>',
      "</body></html>",
    ].join(""),
  );
  writeFile(join(dir, "style.css"), 'body { background: url("_shared/tile.svg"); }');
  writeFile(join(dir, "app.js"), 'console.log("sync-demo-v1");');
  writeFile(join(dir, "pic.svg"), "<svg>pic-v1</svg>");
  writeFile(join(dir, "server.ts"), "export const routes = {};\n");
  writeFile(join(dir, "secret.txt"), "not referenced by the page");
}

function writeTinyApp(home, id) {
  const dir = join(home, id);
  writeFile(join(dir, "app.json"), JSON.stringify({ id, title: `Tiny ${id}` }));
  writeFile(join(dir, "index.html"), `<!doctype html><html><body>${id}</body></html>`);
}

async function startHost(env = {}) {
  const home = mkdtempSync(join(tmpdir(), "future-remote-sync-"));
  const token = "host-token-test";
  const child = spawn(process.execPath, [...runtimeArgs, mainTs, "--port", "0", "--home", home, "--token", token], {
    env: { ...process.env, ...env },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stderr = "";
  child.stderr.on("data", (chunk) => {
    stderr += chunk.toString();
  });
  const ready = await new Promise((resolve, reject) => {
    let buffer = "";
    const timer = setTimeout(() => reject(new Error(`app host did not start: ${stderr}`)), 15_000);
    child.stdout.on("data", (chunk) => {
      buffer += chunk.toString();
      if (!buffer.includes("\n")) return;
      clearTimeout(timer);
      try {
        resolve(JSON.parse(buffer.split("\n")[0]));
      } catch (error) {
        reject(new Error(`bad ready line ${JSON.stringify(buffer.split("\n")[0])}: ${stderr}`));
      }
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`app host exited (${code}) before ready: ${stderr}`));
    });
  });
  return {
    home,
    token,
    child,
    url: `http://127.0.0.1:${ready.port}`,
    stderr: () => stderr,
  };
}

async function stopHost(host) {
  if (host.child.exitCode === null) {
    await new Promise((resolve) => {
      const timer = setTimeout(resolve, 3_000);
      host.child.once("exit", () => {
        clearTimeout(timer);
        resolve();
      });
      host.child.kill();
    });
  }
  rmSync(host.home, { recursive: true, force: true });
}

async function control(host, path, body) {
  const response = await fetch(`${host.url}${path}`, {
    method: body === undefined ? "GET" : "POST",
    headers: { "x-app-host-token": host.token, "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  assert.ok(response.ok, `${path} returned ${response.status}`);
  return response.json();
}

async function getManifest(host, id, { token = "t1", theme = "", have = null, headers = {} } = {}) {
  const query = new URLSearchParams({ token });
  if (theme) query.set("theme", theme);
  if (have !== null) query.set("have", have.join(","));
  const response = await fetch(`${host.url}/a/${id}/__future_remote_manifest?${query}`, { headers });
  return response;
}

async function manifestJson(host, id, options) {
  const response = await getManifest(host, id, options);
  const body = await response.json();
  assert.equal(response.status, 200, JSON.stringify(body));
  return { response, body };
}

async function resourceStats(host) {
  return control(host, "/__apps/remote-resource-cache");
}

async function bundleStats(host) {
  return control(host, "/__apps/remote-bundle-cache");
}

async function apiHealth(host, id) {
  const session = await control(host, "/__apps/session", { app: id });
  const response = await fetch(`${host.url}/a/${id}/api/__health`, {
    headers: { authorization: `Bearer ${session.token}` },
  });
  assert.equal(response.status, 200);
}

function byPath(manifest) {
  return new Map(manifest.resources.map((resource) => [resource.path, resource]));
}

function uniqueHashes(manifest) {
  return [...new Set(manifest.resources.map((resource) => resource.hash))].sort();
}

async function testManifestAssetsAndCacheHit() {
  const host = await startHost();
  try {
    writeScopeApp(host.home);
    const { response, body } = await manifestJson(host, "sync-demo", { theme: "dark" });
    assert.equal(body.appId, "sync-demo");
    assert.equal(body.title, "Sync Demo");
    assert.equal(body.theme, "dark");
    assert.equal(body.entry, "index.html");
    assert.equal(body.revision.length, 64);
    assert.match(body.revision, HASH_RE);

    const resources = byPath(body);
    assert.deepEqual(
      [...resources.keys()].sort(),
      ["_shared/theme.css", "_shared/tile.svg", "app.js", "index.html", "pic.svg", "style.css"],
    );
    for (const resource of body.resources) {
      assert.match(resource.hash, HASH_RE, resource.path);
      assert.equal(resource.url, `/a/sync-demo/__future_remote_asset/${resource.hash}`);
      assert.ok(resource.mime.length > 0);
      assert.ok(!resource.path.includes(".."));
      assert.ok(!resource.path.startsWith("/"));
    }
    assert.equal(resources.get("app.js").hash, sha256('console.log("sync-demo-v1");'));
    assert.equal(resources.get("_shared/theme.css").url, `/a/sync-demo/__future_remote_asset/${resources.get("_shared/theme.css").hash}`);
    const expectedUnique = uniqueHashes(body);
    assert.deepEqual([...body.missing].sort(), expectedUnique);
    assert.equal(body.unchanged, 0);
    const etag = response.headers.get("etag");
    assert.ok(etag && etag.includes(body.revision), `etag ${etag}`);

    let stats = await resourceStats(host);
    assert.equal(stats.builds, 1);
    assert.equal(stats.hits, 0);
    assert.equal(stats.entries, 1);
    assert.ok(stats.bytes > 0);

    // Repeating the manifest is a cache hit, not a rebuild.
    const second = await manifestJson(host, "sync-demo", { theme: "light" });
    assert.equal(second.body.revision, body.revision);
    assert.equal(second.body.theme, "light");
    stats = await resourceStats(host);
    assert.equal(stats.builds, 1);
    assert.equal(stats.hits, 1);
    assert.equal(stats.entries, 1);

    // If-None-Match on the revision returns 304.
    const notModified = await getManifest(host, "sync-demo", { headers: { "if-none-match": etag } });
    assert.equal(notModified.status, 304);
    assert.equal((await notModified.arrayBuffer()).byteLength, 0);

    // A client that has every resource cached only gets an empty missing list.
    const cached = await manifestJson(host, "sync-demo", { have: expectedUnique });
    assert.deepEqual(cached.body.missing, []);
    assert.equal(cached.body.unchanged, expectedUnique.length);

    // Fetch one content-addressed asset and verify bytes/headers/304.
    const appJs = resources.get("app.js");
    const assetResponse = await fetch(`${host.url}${appJs.url}`);
    assert.equal(assetResponse.status, 200);
    assert.equal(assetResponse.headers.get("content-type"), "text/javascript; charset=utf-8");
    assert.equal(assetResponse.headers.get("etag"), `"${appJs.hash}"`);
    assert.ok(assetResponse.headers.get("cache-control").includes("immutable"));
    assert.equal(await assetResponse.text(), 'console.log("sync-demo-v1");');
    const assetNotModified = await fetch(`${host.url}${appJs.url}`, {
      headers: { "if-none-match": `"${appJs.hash}"` },
    });
    assert.equal(assetNotModified.status, 304);
    assert.equal((await assetNotModified.arrayBuffer()).byteLength, 0);

    // The bridge script exposes only the page bridge for a token/theme, so an
    // incremental client can assemble the page locally without the full bundle.
    const bridgeResponse = await fetch(
      `${host.url}/a/sync-demo/__future_remote_bridge?token=bridge-tok&theme=dark`,
    );
    assert.equal(bridgeResponse.status, 200);
    assert.ok(bridgeResponse.headers.get("content-type").includes("javascript"));
    assert.equal(bridgeResponse.headers.get("cache-control"), "no-store");
    const bridgeScript = await bridgeResponse.text();
    assert.ok(bridgeScript.includes('"appId":"sync-demo"'));
    assert.ok(bridgeScript.includes('"token":"bridge-tok"'));
    assert.ok(bridgeScript.includes('"theme":"dark"'));
    assert.ok(bridgeScript.includes("__futureRemoteApp"));

    // Existing full HTML bundle remains compatible and keeps its own cache.
    const bundleResponse = await fetch(`${host.url}/a/sync-demo/__future_remote?token=legacy-token`);
    const bundle = await bundleResponse.json();
    assert.equal(bundleResponse.status, 200);
    assert.ok(bundle.html.includes('"token":"legacy-token"'));
    assert.ok(bundle.html.includes("sync-demo-v1"));
    const legacyStats = await bundleStats(host);
    assert.equal(legacyStats.builds, 1);
    assert.equal(legacyStats.entries, 1);
  } finally {
    await stopHost(host);
  }
}

async function testSingleResourceChangeAndReloadInvalidation() {
  const host = await startHost();
  try {
    writeScopeApp(host.home);
    const first = (await manifestJson(host, "sync-demo", { theme: "dark" })).body;
    const firstResources = byPath(first);
    const oldHashes = uniqueHashes(first);
    assert.equal((await resourceStats(host)).builds, 1);

    // Unchanged manifest with have=... reports nothing missing.
    const quiet = (await manifestJson(host, "sync-demo", { have: oldHashes })).body;
    assert.deepEqual(quiet.missing, []);

    // Single resource change: only app.js gets a new hash, and only it is missing.
    rewriteWithNewMtime(join(host.home, "sync-demo", "app.js"), 'console.log("sync-demo-v2");');
    const second = (await manifestJson(host, "sync-demo", { have: oldHashes, theme: "dark" })).body;
    assert.notEqual(second.revision, first.revision);
    const secondResources = byPath(second);
    assert.equal(secondResources.get("app.js").hash, sha256('console.log("sync-demo-v2");'));
    for (const [path, descriptor] of firstResources) {
      if (path === "app.js") continue;
      assert.equal(secondResources.get(path).hash, descriptor.hash, `${path} must stay unchanged`);
    }
    assert.deepEqual(second.missing, [secondResources.get("app.js").hash]);
    assert.equal(second.unchanged, oldHashes.length - 1);
    const changedResponse = await fetch(`${host.url}${secondResources.get("app.js").url}`);
    assert.equal(changedResponse.status, 200);
    assert.equal(await changedResponse.text(), 'console.log("sync-demo-v2");');
    assert.equal((await resourceStats(host)).builds, 2);

    // Shared stylesheet change invalidates too and only changes that hash.
    rewriteWithNewMtime(
      join(host.home, "shared", "theme.css"),
      ":root { --accent: blue; }",
    );
    const third = (await manifestJson(host, "sync-demo", { theme: "dark" })).body;
    assert.notEqual(third.revision, second.revision);
    assert.notEqual(byPath(third).get("_shared/theme.css").hash, secondResources.get("_shared/theme.css").hash);
    assert.equal(byPath(third).get("app.js").hash, secondResources.get("app.js").hash);

    // Manifest title/entry change changes the revision even without touching assets.
    rewriteWithNewMtime(
      join(host.home, "sync-demo", "app.json"),
      JSON.stringify({
        id: "sync-demo",
        title: "Sync Demo v2",
        entry: "index.html",
        backend: "server.ts",
      }),
    );
    const renamed = (await manifestJson(host, "sync-demo", { theme: "dark" })).body;
    assert.equal(renamed.title, "Sync Demo v2");
    assert.notEqual(renamed.revision, third.revision);

    // Backend reload drops this app's resource cache.
    await apiHealth(host, "sync-demo");
    rewriteWithNewMtime(join(host.home, "sync-demo", "server.ts"), "export const routes = {}; // reloaded\n");
    await apiHealth(host, "sync-demo");
    let stats = await resourceStats(host);
    assert.equal(stats.entries, 0, "backend reload drops cached remote resources");
    assert.equal(stats.bytes, 0);
    const afterReload = await manifestJson(host, "sync-demo", { theme: "dark" });
    assert.equal(afterReload.body.title, "Sync Demo v2");
    stats = await resourceStats(host);
    assert.equal(stats.entries, 1);
    assert.equal(stats.builds, 5);

    // Unload also drops the resource cache and the next request rebuilds.
    await control(host, "/__apps/unload", { app: "sync-demo" });
    stats = await resourceStats(host);
    assert.equal(stats.entries, 0);
    assert.equal(stats.bytes, 0);
    await manifestJson(host, "sync-demo", { theme: "dark" });
    stats = await resourceStats(host);
    assert.equal(stats.entries, 1);
    assert.equal(stats.builds, 6);
  } finally {
    await stopHost(host);
  }
}

async function testRejectsPathTraversalAndUnknownAssets() {
  const host = await startHost();
  try {
    writeScopeApp(host.home);
    const manifest = (await manifestJson(host, "sync-demo")).body;
    const resources = byPath(manifest);
    const appJs = resources.get("app.js");
    assert.ok(!resources.has("app.json"));
    assert.ok(!resources.has("server.ts"));
    assert.ok(!resources.has("secret.txt"));
    for (const resource of manifest.resources) {
      assert.ok(
        resource.path.split("/").every((segment) => segment && segment !== "." && segment !== ".." && !segment.startsWith(".")),
        resource.path,
      );
    }

    // Valid resource with a traversal-looking query still resolves by hash only.
    const withQuery = await fetch(`${host.url}${appJs.url}?path=../../server.ts`);
    assert.equal(withQuery.status, 200);
    assert.equal(await withQuery.text(), 'console.log("sync-demo-v1");');

    const badAssetPaths = [
      "/a/sync-demo/__future_remote_asset/../app.json",
      "/a/sync-demo/__future_remote_asset/%2e%2e%2fapp.json",
      "/a/sync-demo/__future_remote_asset/..%2F..%2Fserver.ts",
      "/a/sync-demo/__future_remote_asset/%2e%2e/%2e%2e/app.json",
      `/a/sync-demo/__future_remote_asset/${appJs.hash}%2f..%2f..%2fapp.json`,
      `/a/sync-demo/__future_remote_asset/${appJs.hash}/extra`,
      "/a/sync-demo/__future_remote_asset/",
      `/a/sync-demo/__future_remote_asset/${appJs.hash.toUpperCase()}`,
      `/a/sync-demo/__future_remote_asset/${"0".repeat(64)}`,
      "/a/sync-demo/__future_remote_manifest/../app.json",
      "/a/sync-demo/__future_remote_manifest%2f..%2fapp.json",
    ];
    for (const path of badAssetPaths) {
      const response = await fetch(`${host.url}${path}`);
      assert.equal(response.status, 404, `${path} returned ${response.status}`);
    }

    // Invalid have entries are ignored and do not suppress real missing hashes.
    const withBadHave = (
      await manifestJson(host, "sync-demo", {
        have: ["../app.json", appJs.hash, "not-a-hash", "A".repeat(64)],
      })
    ).body;
    assert.ok(!withBadHave.missing.includes(appJs.hash));
    assert.equal(withBadHave.unchanged, 1);
    assert.deepEqual(
      [...withBadHave.missing].sort(),
      uniqueHashes(manifest).filter((hash) => hash !== appJs.hash),
    );
  } finally {
    await stopHost(host);
  }
}

async function testEvictsResourceCacheLru() {
  const host = await startHost({ FUTURE_APP_REMOTE_RESOURCE_CACHE_ENTRIES: "1" });
  try {
    writeTinyApp(host.home, "resource-a");
    writeTinyApp(host.home, "resource-b");
    await manifestJson(host, "resource-a");
    await manifestJson(host, "resource-a");
    let stats = await resourceStats(host);
    assert.equal(stats.entries, 1);
    assert.equal(stats.builds, 1);
    assert.equal(stats.hits, 1);
    assert.equal(stats.evictions, 0);

    await manifestJson(host, "resource-b");
    stats = await resourceStats(host);
    assert.equal(stats.entries, 1);
    assert.equal(stats.builds, 2);
    assert.equal(stats.evictions, 1);

    await manifestJson(host, "resource-a");
    stats = await resourceStats(host);
    assert.equal(stats.entries, 1);
    assert.equal(stats.builds, 3);
    assert.equal(stats.evictions, 2);
    assert.ok(stats.bytes <= stats.maxBytes);
  } finally {
    await stopHost(host);
  }
}

await testManifestAssetsAndCacheHit();
await testSingleResourceChangeAndReloadInvalidation();
await testRejectsPathTraversalAndUnknownAssets();
await testEvictsResourceCacheLru();
console.log("remote resource sync tests passed");
