import type { RemoteAppManifest, RemoteAppResourceLoader, RemoteResourceStore } from "./remoteAppResources";
import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  assembleRemoteAppHtml,
  openRemoteAppWithResources,
  setRemoteResourceStoreForTest,
} from "./remoteAppResources";

function sha256(bytes: Uint8Array): string {
  return createHash("sha256").update(Buffer.from(bytes)).digest("hex");
}

function memoryStore(): RemoteResourceStore {
  const values = new Map<string, Uint8Array>();
  return {
    get: async key => values.get(key) ?? null,
    set: async (key, bytes) => { values.set(key, bytes.slice()); },
    keys: async prefix => Array.from(values.keys()).filter(key => key.startsWith(prefix)),
    delete: async (key) => { values.delete(key); },
  };
}

function appResources(files: Record<string, string>) {
  return Object.entries(files).map(([path, content]) => {
    const bytes = new TextEncoder().encode(content);
    const hash = sha256(bytes);
    return {
      path,
      hash,
      size: bytes.length,
      mime: path.endsWith(".html") ? "text/html" : path.endsWith(".css") ? "text/css" : path.endsWith(".svg") ? "image/svg+xml" : "text/javascript",
      url: `/a/demo/__future_remote_asset/${hash}`,
      bytes,
    };
  });
}

function loaderFor(files: Record<string, string>, resourceSpy = vi.fn()) {
  const resources = appResources(files);
  const manifest = (): RemoteAppManifest => ({
    appId: "demo",
    title: "Demo",
    theme: "dark",
    revision: "rev-1",
    entry: "index.html",
    resources: resources.map(({ bytes: _bytes, ...resource }) => resource),
  });
  const loader: RemoteAppResourceLoader = {
    manifest: vi.fn(async (_appId, _theme, have) => {
      resourceSpy(have);
      return manifest();
    }),
    resource: vi.fn(async (_appId, hash) => {
      const found = resources.find(resource => resource.hash === hash);
      if (!found)
        throw new Error(`missing ${hash}`);
      return found.bytes;
    }),
    renewToken: vi.fn(async () => "token-1"),
    bridge: vi.fn(async () => "window.bridge = true;"),
  };
  return { loader, resources, resourceSpy };
}

afterEach(() => setRemoteResourceStoreForTest(null));

describe("desktop remote app resources", () => {
  it("downloads resources once and reuses unchanged files on the next open", async () => {
    const store = memoryStore();
    setRemoteResourceStoreForTest(store);
    const files = {
      "index.html": "<!doctype html><link rel=\"stylesheet\" href=\"./style.css\"><img src=\"./logo.svg\"><script src=\"./app.js\"></script>",
      "style.css": "body{color:red}",
      "app.js": "console.log('demo')",
      "logo.svg": "<svg></svg>",
    };
    const first = loaderFor(files);
    const opened = await openRemoteAppWithResources({ scope: "desktop_a", appId: "demo", theme: "dark", loader: first.loader });
    expect(first.loader.resource).toHaveBeenCalledTimes(4);
    expect(opened.html).toContain("body{color:red}");
    expect(opened.html).toContain("console.log('demo')");
    expect(opened.html).toContain("data:image/svg+xml;base64,");
    expect(opened.html).toContain("window.bridge = true;");

    const second = loaderFor(files);
    await openRemoteAppWithResources({ scope: "desktop_a", appId: "demo", theme: "dark", loader: second.loader });
    expect(second.loader.resource).not.toHaveBeenCalled();
    const have = second.resourceSpy.mock.calls[0]?.[0] as string[];
    expect([...have].sort()).toEqual(first.resources.map(resource => resource.hash).sort());

    const changedFiles = { ...files, "style.css": "body{color:blue}" };
    const changed = loaderFor(changedFiles);
    const html = await openRemoteAppWithResources({ scope: "desktop_a", appId: "demo", theme: "dark", loader: changed.loader });
    expect(changed.loader.resource).toHaveBeenCalledTimes(1);
    expect(html.html).toContain("body{color:blue}");
  });

  it("rejects a resource whose bytes do not match the manifest hash", async () => {
    setRemoteResourceStoreForTest(memoryStore());
    const { loader } = loaderFor({ "index.html": "<h1>demo</h1>" });
    (loader.resource as ReturnType<typeof vi.fn>).mockResolvedValue(new TextEncoder().encode("corrupt"));
    await expect(openRemoteAppWithResources({
      scope: "desktop_a",
      appId: "demo",
      theme: "dark",
      loader,
    })).rejects.toThrow("did not match");
  });

  it("moves inlined deferred scripts after the body markup", async () => {
    const { loader } = loaderFor({
      "index.html": [
        "<!doctype html><html><head>",
        "<script src=\"./app.js\" defer></script>",
        "<script type=\"module\" src=\"./mod.js\" defer></script>",
        "</head><body><main id=\"app\"></main></body></html>",
      ].join(""),
      "app.js": "document.getElementById('app').textContent = 'ready';",
      "mod.js": "export const ok = 1;",
    });
    const opened = await openRemoteAppWithResources({
      scope: "desktop_a",
      appId: "demo",
      theme: "dark",
      loader,
    });
    const mainAt = opened.html.indexOf("<main id=\"app\"></main>");
    const appAt = opened.html.indexOf("document.getElementById('app').textContent = 'ready';");
    const modAt = opened.html.indexOf("export const ok = 1;");
    expect(mainAt).toBeGreaterThanOrEqual(0);
    expect(appAt).toBeGreaterThan(mainAt);
    expect(opened.html).toContain("<script>document.getElementById('app').textContent = 'ready';</script>");
    expect(modAt).toBeGreaterThanOrEqual(0);
    expect(modAt).toBeLessThan(mainAt);
  });

  it("inlines scripts without closing the containing script tag", async () => {
    const bytes = new TextEncoder().encode("const value = '</script>';");
    const hash = sha256(bytes);
    const manifest: RemoteAppManifest = {
      appId: "demo",
      title: "Demo",
      theme: "dark",
      revision: "r",
      entry: "index.html",
      resources: [
        { path: "index.html", hash: sha256(new TextEncoder().encode("<script src=\"./app.js\"></script>")), size: 0, mime: "text/html", url: "" },
        { path: "app.js", hash, size: bytes.length, mime: "text/javascript", url: "" },
      ],
    };
    const html = await assembleRemoteAppHtml(
      manifest,
      new Map([
        [manifest.resources[0]!.hash, new TextEncoder().encode("<script src=\"./app.js\"></script>")],
        [hash, bytes],
      ]),
      "bridge()",
    );
    expect(html).toContain("<\\/script>");
    expect(html).toContain("bridge()");
  });
});
