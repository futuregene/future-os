// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import type { AppsRuntimeStatus } from "./appsClient";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { AppDiagnosticsDialog } from "./AppDiagnosticsDialog";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const STATUS: AppsRuntimeStatus = {
  server: { running: true, pid: 4242, port: 5555, startedAt: Date.UTC(2026, 11, 21, 8, 0, 0) },
  caches: {
    route: {
      entries: 3,
      bytes: 2048,
      budgetEntries: 100,
      budgetAppBytes: 4 * 1024 * 1024,
      budgetTotalBytes: 32 * 1024 * 1024,
    },
    html: { entries: 2, bytes: 4096, budgetEntries: 50, budgetBytes: 1024 * 1024 },
    remoteResource: { entries: 1, bytes: 512, budgetEntries: 20, budgetBytes: 2 * 1024 * 1024 },
  },
  idle: { thresholdMs: 300000, unloaded: 4, dbsClosed: 2, loadedApps: ["demo"] },
  isolation: {
    enabled: true,
    idleMs: 60000,
    workers: ["demo"],
    spawns: 7,
    requests: 11,
    crashes: 1,
    idleExits: 2,
    fallbacks: 3,
  },
  apps: [
    {
      id: "demo",
      title: "Demo app",
      status: "ok",
      draft: false,
      hasBackend: true,
      ok: true,
      error: null,
      isolated: true,
      loaded: true,
      workerRunning: true,
      data: { path: "/home/.future/apps/demo/data", bytes: 2048, files: 3 },
    },
    {
      id: "broken",
      title: "Broken app",
      status: "backendError",
      draft: true,
      hasBackend: false,
      ok: false,
      error: "boom",
      isolated: false,
      loaded: false,
      workerRunning: false,
      data: { path: "/home/.future/apps/broken/data", bytes: 0, files: 0 },
    },
  ],
};

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

async function flush() {
  await act(async () => {
    for (let index = 0; index < 6; index += 1)
      await Promise.resolve();
  });
}

async function click(element: HTMLElement) {
  await act(async () => {
    element.click();
    await Promise.resolve();
  });
}

function makeAdapter(load: (ids?: string[]) => Promise<AppsRuntimeStatus> = async () => STATUS) {
  return { load: vi.fn(load) };
}

async function render(
  adapter: ReturnType<typeof makeAdapter>,
  options: { ids?: string[]; onClose?: () => void; runtimeAvailable?: boolean } = {},
) {
  const onClose = options.onClose ?? vi.fn();
  act(() => root.render(
    <AppDiagnosticsDialog
      adapter={adapter}
      ids={options.ids}
      onClose={onClose}
      open
      runtimeAvailable={options.runtimeAvailable}
    />,
  ));
  await flush();
  return onClose;
}

describe("app diagnostics dialog", () => {
  it("shows service, caches, idle, isolation and per-app health, worker and data usage", async () => {
    const adapter = makeAdapter();
    await render(adapter);

    expect(adapter.load).toHaveBeenCalledWith(undefined);
    const service = container.querySelector("[data-testid='app-diagnostics-service']")!;
    expect(service.textContent).toContain("Running");
    expect(service.textContent).toContain("4,242");
    expect(service.textContent).toContain("5,555");

    const route = container.querySelector("[data-testid='app-diagnostics-cache-route']")!.textContent!;
    expect(route).toContain("3 / 100 entries");
    expect(route).toContain("2.0 KiB / 32.0 MiB");
    expect(route).toContain("Per-app budget 4.0 MiB");
    const html = container.querySelector("[data-testid='app-diagnostics-cache-html']")!.textContent!;
    expect(html).toContain("2 / 50 entries");
    expect(html).toContain("4.0 KiB / 1.0 MiB");
    const remote = container.querySelector("[data-testid='app-diagnostics-cache-remoteResource']")!.textContent!;
    expect(remote).toContain("1 / 20 entries");
    expect(remote).toContain("512 B / 2.0 MiB");

    const idle = container.querySelector("[data-testid='app-diagnostics-idle']")!.textContent!;
    expect(idle).toContain("300,000 ms");
    expect(idle).toContain("demo");
    expect(container.querySelector("[data-testid='app-diagnostics-idle-loaded']")!.textContent).toContain("demo");

    const isolation = container.querySelector("[data-testid='app-diagnostics-isolation']")!.textContent!;
    expect(isolation).toContain("Enabled");
    expect(isolation).toContain("60,000 ms");
    expect(isolation).toContain("Spawns");
    expect(isolation).toContain("Fallbacks");
    expect(container.querySelector("[data-testid='app-diagnostics-isolation-workers']")!.textContent).toContain("demo");

    const apps = [...container.querySelectorAll("[data-testid='app-diagnostics-app']")];
    expect(apps).toHaveLength(2);
    const demo = container.querySelector<HTMLElement>("[data-app-id='demo']")!;
    expect(demo.getAttribute("data-status")).toBe("ok");
    expect(demo.textContent).toContain("Demo app");
    expect(demo.textContent).toContain("Healthy");
    expect(demo.textContent).toContain("Isolated");
    expect(demo.textContent).toContain("2.0 KiB in 3 file(s)");
    expect(demo.textContent).toContain("/home/.future/apps/demo/data");
    expect(demo.querySelector("[data-testid='app-diagnostics-app-worker']")!.textContent).toContain("Running");
    expect(demo.querySelector("[data-testid='app-diagnostics-app-error']")!.textContent).toContain("None");

    const broken = container.querySelector<HTMLElement>("[data-app-id='broken']")!;
    expect(broken.getAttribute("data-status")).toBe("backendError");
    expect(broken.textContent).toContain("Backend error");
    expect(broken.textContent).toContain("Unhealthy");
    expect(broken.textContent).toContain("Draft");
    expect(broken.textContent).toContain("boom");
    expect(broken.querySelector("[data-testid='app-diagnostics-app-worker']")!.textContent).toContain("Stopped");
  });

  it("refreshes and closes from the dialog footer", async () => {
    const adapter = makeAdapter();
    const onClose = await render(adapter);
    expect(adapter.load).toHaveBeenCalledTimes(1);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-diagnostics-refresh']")!);
    await flush();
    expect(adapter.load).toHaveBeenCalledTimes(2);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-diagnostics-close']")!);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows a clear empty state when the app service is not running and retries", async () => {
    let calls = 0;
    const adapter = makeAdapter(async () => {
      calls += 1;
      if (calls === 1)
        throw new Error("app service is not running (start it with `future app open <id>` or open an app in the desktop)");
      return STATUS;
    });
    await render(adapter);

    const down = container.querySelector("[data-testid='app-diagnostics-service-down']")!;
    expect(down.textContent).toContain("App service is not running");
    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-diagnostics-retry']")!);
    await flush();
    expect(adapter.load).toHaveBeenCalledTimes(2);
    expect(container.querySelector("[data-testid='app-diagnostics-service-down']")).toBeNull();
    expect(container.querySelectorAll("[data-testid='app-diagnostics-app']")).toHaveLength(2);
  });

  it("reports a generic load failure with its error message", async () => {
    const adapter = makeAdapter(async () => {
      throw new Error("permission denied");
    });
    await render(adapter);
    const error = container.querySelector("[data-testid='app-diagnostics-error']")!;
    expect(error.textContent).toContain("Could not read app status: permission denied");
    expect(container.querySelector("[data-testid='app-diagnostics-service-down']")).toBeNull();
  });

  it("shows a no-backend empty state without calling the host", async () => {
    const adapter = makeAdapter();
    await render(adapter, { runtimeAvailable: false });
    expect(adapter.load).not.toHaveBeenCalled();
    const state = container.querySelector("[data-testid='app-diagnostics-no-runtime']")!;
    expect(state.textContent).toContain("No app backend available");
  });

  it("shows a no-apps empty state when the service reports none", async () => {
    const adapter = makeAdapter(async () => ({ ...STATUS, apps: [] }));
    await render(adapter);
    const state = container.querySelector("[data-testid='app-diagnostics-empty']")!;
    expect(state.textContent).toContain("No apps to diagnose");
  });

  it("recovers from a paired desktop's failed load when retried", async () => {
    let calls = 0;
    const adapter = makeAdapter(async () => {
      calls += 1;
      if (calls === 1)
        throw new Error("Unsupported command: app_status");
      return STATUS;
    });
    await render(adapter);
    const error = container.querySelector("[data-testid='app-diagnostics-error']")!;
    expect(error.textContent).toContain("Could not read app status: Unsupported command: app_status");

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-diagnostics-retry']")!);
    await flush();
    expect(adapter.load).toHaveBeenCalledTimes(2);
    expect(container.querySelector("[data-testid='app-diagnostics-error']")).toBeNull();
    expect(container.querySelector("[data-testid='app-diagnostics-service']")?.textContent).toContain("Running");
    expect(container.querySelectorAll("[data-testid='app-diagnostics-app']")).toHaveLength(2);
  });

  it("can request specific app ids", async () => {
    const adapter = makeAdapter(async () => ({ ...STATUS, apps: [STATUS.apps[0]!] }));
    await render(adapter, { ids: ["demo"] });
    expect(adapter.load).toHaveBeenCalledWith(["demo"]);
  });

  it("releases loaded app resources and reloads the diagnostics", async () => {
    const adapter = {
      load: vi.fn(async () => STATUS),
      release: vi.fn(async () => ["demo"]),
    };
    await render(adapter as ReturnType<typeof makeAdapter>);
    const button = container.querySelector<HTMLButtonElement>("[data-testid='app-diagnostics-release']")!;
    await click(button);
    await flush();
    expect(adapter.release).toHaveBeenCalledTimes(1);
    expect(adapter.load).toHaveBeenCalledTimes(2);
  });
});
