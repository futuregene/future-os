// Deterministic contract tests for the remote-app bundle cache in main.ts.
// Spawns the app host on an ephemeral loopback port with an isolated home.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const mainTs = process.argv[2] ?? join(dirname(fileURLToPath(import.meta.url)), "main.ts");
const runtimeArgs = JSON.parse(process.env.FUTURE_REMOTE_TEST_RUNTIME_ARGS || "[]");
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

function writeBundleApp(home, id = "cache-demo") {
  const dir = join(home, id);
  writeFile(join(home, "shared", "tile.svg"), "<svg>shared-tile</svg>");
  writeFile(join(home, "shared", "theme.css"), ":root { --accent: red; }");
  writeFile(
    join(dir, "app.json"),
    JSON.stringify({
      id,
      title: "Cache Demo",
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
  writeFile(join(dir, "app.js"), 'console.log("cache-demo-v1");');
  writeFile(join(dir, "pic.svg"), "<svg>pic-v1</svg>");
  writeFile(join(dir, "server.ts"), "export const routes = {};\n");
}

function writeTinyApp(home, id) {
  const dir = join(home, id);
  writeFile(join(dir, "app.json"), JSON.stringify({ id, title: `Tiny ${id}` }));
  writeFile(join(dir, "index.html"), `<!doctype html><html><body>${id}</body></html>`);
}

function writeBigImageApp(home, id) {
  const dir = join(home, id);
  writeFile(join(dir, "app.json"), JSON.stringify({ id, title: `Big ${id}` }));
  writeFile(join(dir, "index.html"), '<!doctype html><html><body><img src="big.bin"></body></html>');
  writeFile(join(dir, "big.bin"), Buffer.alloc(100_000, 97));
}

function writeDeferredScriptApp(home, id) {
  const dir = join(home, id);
  writeFile(join(dir, "app.json"), JSON.stringify({ id, title: `Defer ${id}` }));
  writeFile(
    join(dir, "index.html"),
    [
      "<!doctype html><html><head>",
      '<script src="first.js" defer></script>',
      '<script src="second.js" async></script>',
      '<script type="module" src="module.js" defer></script>',
      "</head><body>",
      '<div id="root"></div>',
      "</body></html>",
    ].join(""),
  );
  writeFile(join(dir, "first.js"), 'window.first = "first";');
  writeFile(join(dir, "second.js"), 'window.second = "second";');
  writeFile(join(dir, "module.js"), 'window.module = "module";');
}

async function startHost(env = {}) {
  const home = mkdtempSync(join(tmpdir(), "future-remote-cache-"));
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

async function getBundle(host, id, token, theme = "") {
  const query = new URLSearchParams({ token });
  if (theme) query.set("theme", theme);
  const response = await fetch(`${host.url}/a/${id}/__future_remote?${query}`);
  const body = await response.json();
  assert.equal(response.status, 200, JSON.stringify(body));
  return body;
}

async function cacheStats(host) {
  const response = await fetch(`${host.url}/__apps/remote-bundle-cache`, {
    headers: { "x-app-host-token": host.token },
  });
  assert.equal(response.status, 200);
  return response.json();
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

async function apiHealth(host, id) {
  const session = await control(host, "/__apps/session", { app: id });
  const response = await fetch(`${host.url}/a/${id}/api/__health`, {
    headers: { authorization: `Bearer ${session.token}` },
  });
  assert.equal(response.status, 200);
}

async function testReusesStaticBuildAndInjectsCurrentToken() {
  const host = await startHost();
  try {
    writeBundleApp(host.home);
    const first = await getBundle(host, "cache-demo", "token-one", "dark");
    assert.equal(first.title, "Cache Demo");
    assert.ok(first.html.includes('"token":"token-one"'), first.html.slice(0, 400));
    assert.ok(first.html.includes('"theme":"dark"'));
    assert.ok(first.html.includes("<style>\nbody { background: url(\"data:image/svg+xml;base64,"));
    assert.ok(first.html.includes("<style>\n:root { --accent: red; }\n</style>"));
    assert.ok(first.html.includes('src="data:image/svg+xml;base64,'));
    assert.ok(first.html.includes('<script>console.log("cache-demo-v1");</script>'));
    assert.ok(!first.html.includes("__FUTURE_REMOTE_BUNDLE_TOKEN__"));

    let stats = await cacheStats(host);
    assert.equal(stats.builds, 1);
    assert.equal(stats.hits, 0);
    assert.equal(stats.entries, 1);

    const second = await getBundle(host, "cache-demo", "token-two", "dark");
    assert.ok(second.html.includes('"token":"token-two"'));
    assert.ok(!second.html.includes("token-one"));
    stats = await cacheStats(host);
    assert.equal(stats.builds, 1, "token change must not rebuild");
    assert.equal(stats.hits, 1);
    assert.equal(stats.entries, 1);

    const light = await getBundle(host, "cache-demo", "token-light", "light");
    assert.ok(light.html.includes('"token":"token-light"'));
    assert.ok(light.html.includes('"theme":"light"'));
    stats = await cacheStats(host);
    assert.equal(stats.builds, 2, "theme change builds its own entry");
    assert.equal(stats.hits, 1);
    assert.equal(stats.entries, 2);

    const weird = `tok"<&$1`;
    const escaped = await getBundle(host, "cache-demo", weird, "dark");
    assert.ok(escaped.html.includes('"token":"tok\\"\\u003c&$1"'));
    assert.ok(escaped.html.includes('"theme":"dark"'));
    stats = await cacheStats(host);
    assert.equal(stats.builds, 2);
    assert.equal(stats.hits, 2);
  } finally {
    await stopHost(host);
  }
}

async function testInvalidatesOnSourceManifestBackendAndUnload() {
  const host = await startHost();
  try {
    writeBundleApp(host.home);
    await getBundle(host, "cache-demo", "t1", "dark");
    await apiHealth(host, "cache-demo");
    let stats = await cacheStats(host);
    assert.equal(stats.builds, 1);
    assert.equal(stats.entries, 1);

    // Entry content/size change.
    rewriteWithNewMtime(
      join(host.home, "cache-demo", "index.html"),
      [
        "<!doctype html><html><head>",
        '<link rel="stylesheet" href="style.css">',
        '<link rel="stylesheet" href="_shared/theme.css">',
        "</head><body>",
        '<img src="pic.svg">',
        '<script src="app.js"></script>',
        "<p>entry-v2</p>",
        "</body></html>",
      ].join(""),
    );
    let bundle = await getBundle(host, "cache-demo", "t2", "dark");
    assert.ok(bundle.html.includes("<p>entry-v2</p>"));
    stats = await cacheStats(host);
    assert.equal(stats.builds, 2);

    // mtime-only change (same bytes, newer mtime) of a linked stylesheet.
    const stylePath = join(host.home, "cache-demo", "style.css");
    rewriteWithNewMtime(stylePath, 'body { background: url("_shared/tile.svg"); }');
    bundle = await getBundle(host, "cache-demo", "t3", "dark");
    assert.ok(bundle.html.includes('url("data:image/svg+xml;base64,'));
    stats = await cacheStats(host);
    assert.equal(stats.builds, 3);

    // Script content change.
    rewriteWithNewMtime(join(host.home, "cache-demo", "app.js"), 'console.log("cache-demo-v2");');
    bundle = await getBundle(host, "cache-demo", "t4", "dark");
    assert.ok(bundle.html.includes('<script>console.log("cache-demo-v2");</script>'));
    stats = await cacheStats(host);
    assert.equal(stats.builds, 4);

    // Shared stylesheet change.
    rewriteWithNewMtime(join(host.home, "shared", "theme.css"), ":root { --accent: blue; }");
    bundle = await getBundle(host, "cache-demo", "t5", "dark");
    assert.ok(bundle.html.includes("--accent: blue"));
    stats = await cacheStats(host);
    assert.equal(stats.builds, 5);

    // Shared image change (referenced through CSS url()).
    rewriteWithNewMtime(join(host.home, "shared", "tile.svg"), "<svg>shared-tile-v2</svg>");
    bundle = await getBundle(host, "cache-demo", "t6", "dark");
    assert.ok(bundle.html.includes(Buffer.from("<svg>shared-tile-v2</svg>").toString("base64")));
    stats = await cacheStats(host);
    assert.equal(stats.builds, 6);

    // Backend reload clears the app's bundle cache.
    await apiHealth(host, "cache-demo");
    rewriteWithNewMtime(join(host.home, "cache-demo", "server.ts"), "export const routes = {}; // reloaded\n");
    await apiHealth(host, "cache-demo");
    stats = await cacheStats(host);
    assert.equal(stats.entries, 0, "backend reload drops cached bundles");
    assert.equal(stats.bytes, 0);
    await getBundle(host, "cache-demo", "t7", "dark");
    stats = await cacheStats(host);
    assert.equal(stats.builds, 7);
    assert.equal(stats.entries, 1);

    // Manifest + entry change (title is returned live and manifest signature changes).
    rewriteWithNewMtime(join(host.home, "cache-demo", "index2.html"), "<!doctype html><html><body><p>entry-two</p></body></html>");
    rewriteWithNewMtime(
      join(host.home, "cache-demo", "app.json"),
      JSON.stringify({
        id: "cache-demo",
        title: "Cache Demo v2",
        entry: "index2.html",
        backend: "server.ts",
      }),
    );
    bundle = await getBundle(host, "cache-demo", "t8", "dark");
    assert.equal(bundle.title, "Cache Demo v2");
    assert.ok(bundle.html.includes("<p>entry-two</p>"));
    stats = await cacheStats(host);
    assert.equal(stats.builds, 8);

    // App unload removes the cache entry.
    await control(host, "/__apps/unload", { app: "cache-demo" });
    stats = await cacheStats(host);
    assert.equal(stats.entries, 0);
    assert.equal(stats.bytes, 0);
    await getBundle(host, "cache-demo", "t9", "dark");
    stats = await cacheStats(host);
    assert.equal(stats.builds, 9);
    assert.equal(stats.entries, 1);
  } finally {
    await stopHost(host);
  }
}

async function testEvictsLruWithinEntryAndByteLimits() {
  const entryHost = await startHost({ FUTURE_APP_REMOTE_CACHE_ENTRIES: "3" });
  try {
    for (const id of ["evict-a", "evict-b", "evict-c", "evict-d"]) writeTinyApp(entryHost.home, id);
    for (const id of ["evict-a", "evict-b", "evict-c"]) await getBundle(entryHost, id, "t1", "dark");
    let stats = await cacheStats(entryHost);
    assert.equal(stats.entries, 3);
    assert.equal(stats.builds, 3);
    assert.equal(stats.evictions, 0);

    // Touch A so B becomes the least recently used entry.
    await getBundle(entryHost, "evict-a", "t2", "dark");
    stats = await cacheStats(entryHost);
    assert.equal(stats.hits, 1);
    assert.equal(stats.builds, 3);

    await getBundle(entryHost, "evict-d", "t1", "dark");
    stats = await cacheStats(entryHost);
    assert.equal(stats.entries, 3);
    assert.equal(stats.evictions, 1);
    assert.equal(stats.builds, 4);

    await getBundle(entryHost, "evict-a", "t3", "dark");
    stats = await cacheStats(entryHost);
    assert.equal(stats.hits, 2, "recently used A survived eviction");
    assert.equal(stats.builds, 4);

    await getBundle(entryHost, "evict-b", "t2", "dark");
    stats = await cacheStats(entryHost);
    assert.equal(stats.builds, 5, "least recently used B was evicted");
    assert.equal(stats.evictions, 2);
    assert.equal(stats.entries, 3);
    assert.ok(stats.bytes <= stats.maxBytes);
  } finally {
    await stopHost(entryHost);
  }

  const byteHost = await startHost({
    FUTURE_APP_REMOTE_CACHE_ENTRIES: "10",
    FUTURE_APP_REMOTE_CACHE_BYTES: "250000",
  });
  try {
    writeBigImageApp(byteHost.home, "big-a");
    writeBigImageApp(byteHost.home, "big-b");
    await getBundle(byteHost, "big-a", "t1", "dark");
    let stats = await cacheStats(byteHost);
    assert.equal(stats.entries, 1);
    assert.ok(stats.bytes > 100_000 && stats.bytes <= stats.maxBytes, JSON.stringify(stats));

    await getBundle(byteHost, "big-b", "t1", "dark");
    stats = await cacheStats(byteHost);
    assert.equal(stats.entries, 1, "byte cap evicted the older entry");
    assert.equal(stats.evictions, 1);
    assert.ok(stats.bytes <= stats.maxBytes, JSON.stringify(stats));

    await getBundle(byteHost, "big-a", "t2", "dark");
    stats = await cacheStats(byteHost);
    assert.equal(stats.entries, 1);
    assert.equal(stats.builds, 3, "byte-evicted A had to rebuild");
    assert.equal(stats.evictions, 2);
    assert.ok(stats.bytes <= stats.maxBytes, JSON.stringify(stats));
  } finally {
    await stopHost(byteHost);
  }
}

async function testInlinedDeferredScriptsRunAfterTheBody() {
  const host = await startHost();
  try {
    writeDeferredScriptApp(host.home, "defer-demo");
    const bundle = await getBundle(host, "defer-demo", "t1", "dark");
    const rootAt = bundle.html.indexOf('<div id="root"></div>');
    const firstAt = bundle.html.indexOf('window.first = "first";');
    const secondAt = bundle.html.indexOf('window.second = "second";');
    const moduleAt = bundle.html.indexOf('window.module = "module";');
    const bodyEnd = bundle.html.indexOf("</body>");
    assert.ok(rootAt >= 0 && firstAt > rootAt, bundle.html);
    assert.ok(secondAt > firstAt, "deferred scripts keep document order");
    assert.ok(firstAt < bodyEnd && secondAt < bodyEnd, "deferred scripts stay inside body");
    assert.ok(bundle.html.includes('<script>window.first = "first";</script>'));
    assert.ok(bundle.html.includes('<script>window.second = "second";</script>'));
    assert.ok(moduleAt >= 0 && moduleAt < rootAt, "module scripts stay in place");
  } finally {
    await stopHost(host);
  }
}

function writeDeferredScriptOrderApp(home, id) {
  const dir = join(home, id);
  writeFile(join(dir, "app.json"), JSON.stringify({ id, title: `Defer order ${id}` }));
  writeFile(
    join(dir, "index.html"),
    [
      "<!doctype html><html><head>",
      '<script src="large.js" defer></script>',
      '<script src="small.js" defer></script>',
      "</head><body>",
      '<div id="root"></div>',
      "</body></html>",
    ].join(""),
  );
  // Reading the large file takes longer than the tiny one, so the two
  // inlined scripts must not be parked in read-completion order.
  writeFile(join(dir, "large.js"), "window.large = 1;\n// " + "x".repeat(2_000_000) + "\n");
  writeFile(join(dir, "small.js"), 'window.small = "small";');
}

async function testDeferredScriptsKeepOrderWhenTheEarlierFileReadsSlower() {
  const host = await startHost();
  try {
    writeDeferredScriptOrderApp(host.home, "defer-order");
    const bundle = await getBundle(host, "defer-order", "t1", "dark");
    const largeAt = bundle.html.indexOf("window.large = 1;");
    const smallAt = bundle.html.indexOf('window.small = "small";');
    const bodyEnd = bundle.html.indexOf("</body>");
    assert.ok(largeAt >= 0 && smallAt >= 0, "both deferred scripts inlined");
    assert.ok(smallAt > largeAt, "deferred scripts keep document order across uneven reads");
    assert.ok(smallAt < bodyEnd, "deferred scripts stay inside body");
  } finally {
    await stopHost(host);
  }
}

await testReusesStaticBuildAndInjectsCurrentToken();
await testInvalidatesOnSourceManifestBackendAndUnload();
await testEvictsLruWithinEntryAndByteLimits();
await testInlinedDeferredScriptsRunAfterTheBody();
await testDeferredScriptsKeepOrderWhenTheEarlierFileReadsSlower();
console.log("remote bundle cache tests passed");
