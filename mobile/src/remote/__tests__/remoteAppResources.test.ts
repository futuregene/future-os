import { createHash } from "node:crypto";
import {
  assembleRemoteAppHtml,
  clearRemoteAppResourceCache,
  openRemoteAppWithResources,
  pruneRemoteAppResourceCache,
  remoteAppCachePrefix,
  resolveRemoteAssetLogical,
  type RemoteAppResourceLoader,
} from "../remoteAppResources";
import type { RemoteAppManifest, RemoteAppResource } from "../appTypes";

const mockData = new Map<string, string>();

jest.mock("@react-native-async-storage/async-storage", () => ({
  getItem: jest.fn(async (key: string) => mockData.get(key) ?? null),
  setItem: jest.fn(async (key: string, value: string) => {
    mockData.set(key, value);
  }),
  removeItem: jest.fn(async (key: string) => {
    mockData.delete(key);
  }),
  getAllKeys: jest.fn(async () => [...mockData.keys()]),
}));

function sha256Hex(bytes: Uint8Array): string {
  return createHash("sha256").update(Buffer.from(bytes)).digest("hex");
}

function encode(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString("base64url");
}

function encodeBase64UrlText(text: string): string {
  return encode(new TextEncoder().encode(text));
}

function base64Url(text: string): string {
  return Buffer.from(new TextEncoder().encode(text)).toString("base64url");
}

interface FakeApp {
  title: string;
  entry: string;
  files: Map<string, Uint8Array>;
}

function makeApp(files: Record<string, string>, title = "Demo"): FakeApp {
  return {
    title,
    entry: "index.html",
    files: new Map(Object.entries(files).map(([path, text]) => [path, new TextEncoder().encode(text)])),
  };
}

function mimeFor(path: string): string {
  if (path.endsWith(".html")) return "text/html; charset=utf-8";
  if (path.endsWith(".css")) return "text/css; charset=utf-8";
  if (path.endsWith(".js")) return "text/javascript; charset=utf-8";
  if (path.endsWith(".svg")) return "image/svg+xml";
  return "application/octet-stream";
}

function resourcesFor(app: FakeApp): RemoteAppResource[] {
  return [...app.files.entries()]
    .map(([path, bytes]) => ({
      path,
      hash: sha256Hex(bytes),
      size: bytes.length,
      mime: mimeFor(path),
      url: `/a/demo/__future_remote_asset/${sha256Hex(bytes)}`,
    }))
    .sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
}

function revisionFor(app: FakeApp): string {
  const parts = resourcesFor(app).map(resource => `${resource.path}\0${resource.hash}`);
  return sha256Hex(new TextEncoder().encode(parts.join("\n")));
}

function makeLoader(app: FakeApp) {
  const loader = {
    manifest: jest.fn(async (
      appId: string,
      theme: "dark" | "light",
      have: readonly string[],
    ): Promise<RemoteAppManifest> => {
      const resources = resourcesFor(app);
      const unique = Array.from(new Set(resources.map(resource => resource.hash)));
      const haveSet = new Set(have);
      const missing = unique.filter(hash => !haveSet.has(hash));
      return {
        appId,
        title: app.title,
        theme,
        revision: revisionFor(app),
        entry: app.entry,
        resources,
        missing,
        unchanged: unique.length - missing.length,
      };
    }),
    resource: jest.fn(async (_appId: string, hash: string) => {
      for (const [path, bytes] of app.files) {
        if (sha256Hex(bytes) === hash) return new Uint8Array(bytes);
        void path;
      }
      throw new Error(`unknown resource ${hash}`);
    }),
    bridge: jest.fn(async (appId: string, token: string, theme: string) =>
      `(function(){window.__bridge={appId:"${appId}",token:"${token}",theme:"${theme}"};})();`),
    renewToken: jest.fn(async () => "tok-1"),
  } satisfies RemoteAppResourceLoader;
  return loader;
}

const baseFiles = {
  "index.html": [
    "<!doctype html><html><head>",
    '<link rel="stylesheet" href="style.css">',
    '<link rel="stylesheet" href="_shared/theme.css">',
    "</head><body>",
    '<img src="pic.svg">',
    '<script src="app.js"></script>',
    "</body></html>",
  ].join(""),
  "style.css": 'body { background: url("_shared/tile.svg"); }',
  "_shared/theme.css": ":root { --accent: red; }",
  "_shared/tile.svg": "<svg>tile-v1</svg>",
  "pic.svg": "<svg>pic-v1</svg>",
  "app.js": 'console.log("v1");',
};

beforeEach(() => {
  mockData.clear();
  jest.clearAllMocks();
});

test("first open downloads every resource, assembles the inlined page and caches by hash", async () => {
  const app = makeApp(baseFiles);
  const loader = makeLoader(app);
  const bundle = await openRemoteAppWithResources({
    scope: "desktop-a",
    appId: "demo",
    theme: "dark",
    loader,
  });

  expect(loader.manifest).toHaveBeenCalledWith("demo", "dark", []);
  expect(loader.resource).toHaveBeenCalledTimes(6);
  expect(loader.renewToken).toHaveBeenCalledWith("demo");
  expect(loader.bridge).toHaveBeenCalledWith("demo", "tok-1", "dark");
  expect(bundle.appId).toBe("demo");
  expect(bundle.title).toBe("Demo");
  expect(bundle.token).toBe("tok-1");
  expect(bundle.html).toContain("<style>");
  expect(bundle.html).toContain(":root { --accent: red; }");
  expect(bundle.html).toContain('data:image/svg+xml;base64,');
  expect(bundle.html).toContain("console.log(\"v1\");");
  expect(bundle.html).not.toContain("<link");
  expect(bundle.html).not.toContain('src="app.js"');
  expect(bundle.html).toContain("window.__bridge={appId:\"demo\",token:\"tok-1\",theme:\"dark\"}");
  expect(bundle.html.indexOf("window.__bridge")).toBeLessThan(bundle.html.indexOf("</head>"));

  const prefix = remoteAppCachePrefix("desktop-a", "demo");
  const resources = resourcesFor(app);
  expect(mockData.has(`${prefix}meta`)).toBe(true);
  for (const resource of resources) {
    expect(mockData.has(`${prefix}blob:${resource.hash}`)).toBe(true);
  }
  const meta = JSON.parse(mockData.get(`${prefix}meta`)!) as { revision: string; resources: RemoteAppResource[] };
  expect(meta.revision).toBe(revisionFor(app));
  expect(meta.resources.map(resource => resource.path).sort()).toEqual(resources.map(resource => resource.path));
});

test("moves inlined deferred scripts after the body markup", async () => {
  const app = makeApp({
    "index.html": [
      "<!doctype html><html><head>",
      '<script src="app.js" defer></script>',
      '<script type="module" src="mod.js" defer></script>',
      "</head><body>",
      '<main id="app"></main>',
      "</body></html>",
    ].join(""),
    "app.js": 'document.getElementById("app").textContent = "ready";',
    "mod.js": "export const ok = 1;",
  });
  const bundle = await openRemoteAppWithResources({
    scope: "desktop-a",
    appId: "demo",
    theme: "dark",
    loader: makeLoader(app),
  });
  const mainAt = bundle.html.indexOf('<main id="app"></main>');
  const appAt = bundle.html.indexOf('document.getElementById("app").textContent = "ready";');
  const modAt = bundle.html.indexOf("export const ok = 1;");
  expect(mainAt).toBeGreaterThanOrEqual(0);
  expect(appAt).toBeGreaterThan(mainAt);
  expect(bundle.html).toContain('<script>document.getElementById("app").textContent = "ready";</script>');
  expect(modAt).toBeGreaterThanOrEqual(0);
  expect(modAt).toBeLessThan(mainAt);
});

test("reopening an unchanged app reuses cached resources and injects the fresh token and theme", async () => {
  const app = makeApp(baseFiles);
  const loader = makeLoader(app);
  await openRemoteAppWithResources({ scope: "desktop-a", appId: "demo", theme: "dark", loader });
  loader.manifest.mockClear();
  loader.resource.mockClear();
  loader.bridge.mockClear();
  loader.renewToken.mockClear();
  loader.renewToken.mockResolvedValueOnce("tok-2");

  const allHashes = Array.from(new Set(resourcesFor(app).map(resource => resource.hash))).sort();
  const bundle = await openRemoteAppWithResources({
    scope: "desktop-a",
    appId: "demo",
    theme: "light",
    loader,
  });

  expect(loader.manifest).toHaveBeenCalledWith("demo", "light", expect.arrayContaining(allHashes));
  expect((loader.manifest.mock.calls[0]![2] as string[]).sort()).toEqual(allHashes);
  expect(loader.resource).not.toHaveBeenCalled();
  expect(loader.bridge).toHaveBeenCalledWith("demo", "tok-2", "light");
  expect(bundle.token).toBe("tok-2");
  expect(bundle.html).toContain("token:\"tok-2\",theme:\"light\"");
});

test("changing one resource downloads only its hash and prunes the stale cached blob", async () => {
  const app = makeApp(baseFiles);
  const loader = makeLoader(app);
  await openRemoteAppWithResources({ scope: "desktop-a", appId: "demo", theme: "dark", loader });
  const prefix = remoteAppCachePrefix("desktop-a", "demo");
  const oldHash = sha256Hex(new TextEncoder().encode(baseFiles["app.js"]));

  app.files.set("app.js", new TextEncoder().encode('console.log("v2-changed");'));
  const newHash = sha256Hex(app.files.get("app.js")!);
  expect(newHash).not.toBe(oldHash);
  loader.manifest.mockClear();
  loader.resource.mockClear();

  const bundle = await openRemoteAppWithResources({
    scope: "desktop-a",
    appId: "demo",
    theme: "dark",
    loader,
  });

  expect(loader.manifest).toHaveBeenCalledWith("demo", "dark", expect.arrayContaining([oldHash]));
  expect(loader.resource).toHaveBeenCalledTimes(1);
  expect(loader.resource).toHaveBeenCalledWith("demo", newHash);
  expect(bundle.html).toContain('console.log("v2-changed");');
  expect(bundle.html).not.toContain('console.log("v1");');
  expect(bundle.html).toContain(":root { --accent: red; }");
  expect(mockData.has(`${prefix}blob:${oldHash}`)).toBe(false);
  expect(mockData.has(`${prefix}blob:${newHash}`)).toBe(true);
  const meta = JSON.parse(mockData.get(`${prefix}meta`)!) as { revision: string };
  expect(meta.revision).toBe(revisionFor(app));
});

test("a corrupt cached blob is re-downloaded instead of reused", async () => {
  const app = makeApp(baseFiles);
  const loader = makeLoader(app);
  await openRemoteAppWithResources({ scope: "desktop-a", appId: "demo", theme: "dark", loader });
  const prefix = remoteAppCachePrefix("desktop-a", "demo");
  const jsHash = sha256Hex(new TextEncoder().encode(baseFiles["app.js"]));
  mockData.set(`${prefix}blob:${jsHash}`, base64Url("corrupted"));
  loader.resource.mockClear();
  loader.manifest.mockClear();

  await openRemoteAppWithResources({ scope: "desktop-a", appId: "demo", theme: "dark", loader });

  expect(loader.resource).toHaveBeenCalledTimes(1);
  expect(loader.resource).toHaveBeenCalledWith("demo", jsHash);
  expect(loader.manifest.mock.calls[0]![2]).not.toContain(jsHash);
  expect(mockData.get(`${prefix}blob:${jsHash}`)).toBe(base64Url(baseFiles["app.js"]));
});

test("a resource whose bytes do not match its hash fails the open", async () => {
  const app = makeApp({ "index.html": "<!doctype html><html><body>hi</body></html>" });
  const loader = makeLoader(app);
  loader.resource.mockResolvedValueOnce(new TextEncoder().encode("wrong bytes"));
  await expect(openRemoteAppWithResources({
    scope: "desktop-a",
    appId: "demo",
    theme: "dark",
    loader,
  })).rejects.toThrow("did not match its content hash");
});

test("clearing one app's cache and pruning deleted apps leave live or other-desktop entries alone", async () => {
  const app = makeApp({ "index.html": "<!doctype html><html><body>demo</body></html>" });
  await openRemoteAppWithResources({
    scope: "desktop-a",
    appId: "alpha",
    theme: "dark",
    loader: makeLoader(app),
  });
  await openRemoteAppWithResources({
    scope: "desktop-a",
    appId: "beta",
    theme: "dark",
    loader: makeLoader(app),
  });
  await openRemoteAppWithResources({
    scope: "desktop-b",
    appId: "alpha",
    theme: "dark",
    loader: makeLoader(app),
  });

  const alphaPrefix = remoteAppCachePrefix("desktop-a", "alpha");
  await clearRemoteAppResourceCache("desktop-a", "alpha");
  expect([...mockData.keys()].some(key => key.startsWith(alphaPrefix))).toBe(false);
  expect([...mockData.keys()].some(key => key.startsWith(remoteAppCachePrefix("desktop-a", "beta")))).toBe(true);
  expect([...mockData.keys()].some(key => key.startsWith(remoteAppCachePrefix("desktop-b", "alpha")))).toBe(true);

  await openRemoteAppWithResources({
    scope: "desktop-a",
    appId: "gamma",
    theme: "dark",
    loader: makeLoader(app),
  });
  await pruneRemoteAppResourceCache("desktop-a", ["beta"]);
  expect([...mockData.keys()].some(key => key.startsWith(remoteAppCachePrefix("desktop-a", "beta")))).toBe(true);
  expect([...mockData.keys()].some(key => key.startsWith(remoteAppCachePrefix("desktop-a", "gamma")))).toBe(false);
  expect([...mockData.keys()].some(key => key.startsWith(remoteAppCachePrefix("desktop-b", "alpha")))).toBe(true);
});

test("malformed cached metadata is ignored and rebuilt", async () => {
  const app = makeApp({ "index.html": "<!doctype html><html><body>demo</body></html>" });
  const loader = makeLoader(app);
  const prefix = remoteAppCachePrefix("desktop-a", "demo");
  mockData.set(`${prefix}meta`, "not json{");
  const bundle = await openRemoteAppWithResources({
    scope: "desktop-a",
    appId: "demo",
    theme: "dark",
    loader,
  });
  expect(loader.resource).toHaveBeenCalledTimes(1);
  expect(bundle.html).toContain("demo");
});

test("missing entry resource and unreadable references behave predictably in assembly", async () => {
  const manifest: RemoteAppManifest = {
    appId: "demo",
    title: "Demo",
    theme: "dark",
    revision: "r1",
    entry: "index.html",
    resources: [{
      path: "index.html",
      hash: "a".repeat(64),
      size: 1,
      mime: "text/html",
      url: "/a/demo/__future_remote_asset/" + "a".repeat(64),
    }],
    missing: [],
    unchanged: 0,
  };
  await expect(assembleRemoteAppHtml(manifest, new Map(), "bridge")).rejects.toThrow("missing");
  const htmlBytes = new TextEncoder().encode(
    '<!doctype html><html><head><link rel="stylesheet" href="missing.css"></head><body><img src="http://example.test/x.png"><script src="missing.js"></script></body></html>',
  );
  const text = await assembleRemoteAppHtml(
    manifest,
    new Map([[manifest.resources[0]!.hash, htmlBytes]]),
    "</script>bridge",
  );
  expect(text).toContain('<link rel="stylesheet" href="missing.css">');
  expect(text).toContain('<img src="http://example.test/x.png">');
  expect(text).toContain('<script src="missing.js"></script>');
  expect(text).toContain("<\\/script>bridge");
});

test("asset references resolve shared files, relative paths and reject escapes or external URLs", () => {
  expect(resolveRemoteAssetLogical("style.css", "")).toBe("style.css");
  expect(resolveRemoteAssetLogical("./style.css?x=1#frag", "")).toBe("style.css");
  expect(resolveRemoteAssetLogical("images/pic.svg", "assets/css")).toBe("assets/css/images/pic.svg");
  expect(resolveRemoteAssetLogical("../pic.svg", "assets/css")).toBe("assets/pic.svg");
  expect(resolveRemoteAssetLogical("_shared/tile.svg", "assets")).toBe("_shared/tile.svg");
  expect(resolveRemoteAssetLogical("tile.svg", "_shared")).toBeNull();
  expect(resolveRemoteAssetLogical("_shared/tile.svg", "_shared")).toBe("_shared/tile.svg");
  expect(resolveRemoteAssetLogical("../../escape.svg", "assets")).toBeNull();
  expect(resolveRemoteAssetLogical("https://example.test/a.png", "")).toBeNull();
  expect(resolveRemoteAssetLogical("data:image/png;base64,AAAA", "")).toBeNull();
  expect(resolveRemoteAssetLogical("//example.test/a.png", "")).toBeNull();
  expect(resolveRemoteAssetLogical("#frag", "")).toBeNull();
  expect(resolveRemoteAssetLogical("bad%ZZ", "")).toBeNull();
});

test("encodeBase64UrlText helper matches the transport's base64url shape", () => {
  expect(encodeBase64UrlText("hi")).toBe("aGk");
});
