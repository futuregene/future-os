import { createHash } from "node:crypto";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import type { RemoteClient } from "../client";
import { useDesktopManagement } from "../useDesktopManagement";

jest.mock("@future-os/remote-client/readPages", () => ({
  requestReadPage: (client: { requestRetry: (command: unknown, session: string) => unknown }, command: unknown, session: string) => client.requestRetry(command, session),
}));

function mount() {
  // Untyped jest mocks: the seam under test is "which command and which lane",
  // and asserting that through a narrower fake would fight the real signature.
  const request: jest.Mock = jest.fn(async () => ({ data: {} }));
  const requestRetry: jest.Mock = jest.fn(async () => ({ data: {} }));
  const client = { request, requestRetry, accessIdentity: "bridge-one" };
  const ref = { current: client as unknown as RemoteClient | null };
  let api!: ReturnType<typeof useDesktopManagement>;
  function Host() { api = useDesktopManagement(ref); return null; }
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(Host)); });
  return { client, ref, api, tree, request, requestRetry };
}

test("collaboration reads use the selected session and writes never retry", async () => {
  const h = mount();
  await h.api.getSessionMultiAgent("s");
  expect(h.requestRetry).toHaveBeenCalledWith({ type: "get_session_multi_agent", sessionId: "s" }, "settings");
  h.request.mockRejectedValueOnce(new Error("timeout"));
  await expect(h.api.setSessionMultiAgent("s", false)).rejects.toThrow("timeout");
  expect(h.request).toHaveBeenCalledWith({ type: "set_session_multi_agent", sessionId: "s", enabled: false }, "settings", 60_000);
  expect(h.request).toHaveBeenCalledTimes(1);
  act(() => h.tree.unmount());
});

test("Council pins the machine, pages reads and never retries an uncertain answer", async () => {
  const h = mount();
  try {
    await expect(h.api.councilRequest("other", { op: "status" })).rejects.toThrow("stale_desktop");
    expect(h.requestRetry).not.toHaveBeenCalled();
    await h.api.councilRequest("default", { op: "snapshot", scopeId: "scope", projectId: "project" });
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "council_request", councilRequest: { op: "snapshot", scopeId: "scope", projectId: "project" } }, "settings");
    const answer = { op: "answer", scopeId: "scope", requestId: "r", sessionId: "s", questionId: "q", selectedIds: ["b"], text: "note" } as const;
    h.request.mockRejectedValueOnce(new Error("timeout"));
    await expect(h.api.councilRequest("default", { ...answer, selectedIds: [...answer.selectedIds] })).rejects.toThrow("timeout");
    expect(h.request).toHaveBeenCalledWith({ type: "council_request", councilRequest: answer }, "settings", 60_000);
    expect(h.request).toHaveBeenCalledTimes(1);
    expect(h.requestRetry).toHaveBeenCalledTimes(1);
  } finally { act(() => h.tree.unmount()); }
});

test.each(["start", "restart"] as const)("a paid discovery %s is sent once even on timeout; polls still use paged reads", async action => {
  const h = mount();
  try {
    const scan = { op: "discoverProjects", scopeId: "scope", action, generation: "", discoveryRevision: 7 } as const;
    h.request.mockRejectedValueOnce(new Error("timeout"));
    await expect(h.api.councilRequest("default", scan)).rejects.toThrow("timeout");
    expect(h.request).toHaveBeenCalledWith({ type: "council_request", councilRequest: scan }, "settings", 60_000);
    expect(h.request).toHaveBeenCalledTimes(1);
    expect(h.requestRetry).not.toHaveBeenCalled();
    const poll = { op: "discoverProjects", scopeId: "scope", action: "poll", generation: "g" } as const;
    await h.api.councilRequest("default", poll);
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "council_request", councilRequest: poll }, "settings");
  } finally { act(() => h.tree.unmount()); }
});

test("settings and skill changes are commands to the desktop, not phone preferences", async () => {
  const h = mount();
  try {
    await h.api.getDesktopSettings();
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "get_desktop_settings" }, "settings");
    await h.api.updateDesktopSettings({ autoTitleFirstTurn: true, hiddenModels: ["provider/model"] });
    expect(h.request).toHaveBeenCalledWith({ type: "update_desktop_settings", settings: { autoTitleFirstTurn: true, hiddenModels: ["provider/model"] } }, "settings", 60_000);
    await h.api.installSkill("research", "1.2.0");
    expect(h.request).toHaveBeenCalledWith({ type: "install_skill", skillId: "research", version: "1.2.0" }, "settings", 60_000);
    await h.api.uninstallSkill("research");
    expect(h.request).toHaveBeenCalledWith({ type: "uninstall_skill", skillId: "research" }, "settings", 60_000);
    await h.api.listSettingsModels();
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "list_settings_models" }, "settings");
  } finally { act(() => h.tree.unmount()); }
});

test.each(["desktop", "bridge"])("rejects a late response after the %s identity changes", async kind => {
  const h = mount();
  let finish!: (value: { data: object }) => void;
  h.request.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const pending = h.api.updateDesktopSettings({ autoConnectRemote: true });
  const rejected = expect(pending).rejects.toThrow("stale_desktop");
  if (kind === "desktop") h.ref.current = null;
  else h.client.accessIdentity = "bridge-two";
  finish({ data: {} });
  await rejected;
  act(() => h.tree.unmount());
});

test("offline writes fail immediately and are never queued", async () => {
  const h = mount();
  h.ref.current = null;
  await expect(h.api.updateDesktopSettings({ autoUpgradeSkills: true })).rejects.toThrow("not_connected");
  expect(h.request).not.toHaveBeenCalled();
  act(() => h.tree.unmount());
});

test("app management commands use the desktop's settings lane", async () => {
  const h = mount();
  try {
    await h.api.deleteApp("watchlist");
    expect(h.request).toHaveBeenCalledWith(
      { type: "delete_app", appId: "watchlist" },
      "settings",
      60_000,
    );
  } finally { act(() => h.tree.unmount()); }
});

test("the read surfaces unwrap their own field from the desktop's reply", async () => {
  const h = mount();
  h.requestRetry.mockImplementation(async (command: { type: string }) => {
    if (command.type === "list_skills") return { data: { skills: [{ id: "research" }] } };
    if (command.type === "list_available_skills") return { data: { skills: [{ id: "future-web" }] } };
    if (command.type === "list_settings_models") return { data: { models: [{ id: "m" }] } };
    if (command.type === "suggest_skill") return { data: { skill: { name: "future-web", description: "web" } } };
    if (command.type === "skill_reco_today") {
      return { data: { today: { count: 2, skillIds: ["future-web"], messageHashes: ["h"] } } };
    }
    return { data: {} };
  });
  try {
    // Each surface hands the caller the field it needs, not the envelope: a
    // caller that had to know the wire shape would break on every refactor.
    await expect(h.api.listInstalledSkills()).resolves.toEqual([{ id: "research" }]);
    await expect(h.api.listAvailableSkills()).resolves.toEqual([{ id: "future-web" }]);
    await expect(h.api.listSettingsModels()).resolves.toEqual([{ id: "m" }]);
    await expect(h.api.suggestSkill("find the web tool", [{ name: "future-web", description: "web" }]))
      .resolves.toEqual({ name: "future-web", description: "web" });
    expect(h.requestRetry).toHaveBeenCalledWith(
      { candidates: [{ name: "future-web", description: "web" }], query: "find the web tool", type: "suggest_skill" },
      "settings",
    );
    await expect(h.api.skillRecoToday()).resolves.toEqual({
      count: 2, skillIds: ["future-web"], messageHashes: ["h"],
    });
  } finally {
    act(() => h.tree.unmount());
  }
});

test("a declined recommendation is null rather than an absent field", async () => {
  const h = mount();
  h.requestRetry.mockResolvedValueOnce({ data: { skill: null } });
  try {
    await expect(h.api.suggestSkill("q", [])).resolves.toBeNull();
  } finally {
    act(() => h.tree.unmount());
  }
});

test("the provider surfaces read and write through the same command seam", async () => {
  const h = mount();
  h.request.mockImplementation(async () => ({ data: { builtin: [], custom: [] } }));
  h.requestRetry.mockImplementation(async (command: { type: string }) =>
    command.type === "list_providers" ? { data: { builtin: [], custom: [] } } : { data: {} });
  try {
    await expect(h.api.listProviders()).resolves.toEqual({ builtin: [], custom: [] });
    // Listing is a read: it must not claim the mutation lane or a 60 s budget.
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "list_providers" }, "settings");

    const provider = { id: "future", apiKey: "k", baseUrl: "https://x" } as never;
    await h.api.updateBuiltinProvider(provider);
    expect(h.request).toHaveBeenCalledWith(
      { provider, type: "update_builtin_provider" }, "settings", 60_000);
    await h.api.upsertCustomProvider({ id: "acme" } as never);
    expect(h.request).toHaveBeenCalledWith(
      { provider: { id: "acme" }, type: "upsert_custom_provider" }, "settings", 60_000);
    await h.api.deleteCustomProvider("acme");
    expect(h.request).toHaveBeenCalledWith(
      { providerId: "acme", type: "delete_custom_provider" }, "settings", 60_000);

    // recordSkillReco is a best-effort write: its reply is discarded, not
    // returned to the caller.
    await h.api.recordSkillReco("future-web", "hash");
    expect(h.request).toHaveBeenCalledWith(
      { messageHash: "hash", skillId: "future-web", type: "record_skill_reco" }, "settings", 60_000);
  } finally {
    act(() => h.tree.unmount());
  }
});


test("task commands address the desktop, with the phone never keeping a copy", async () => {
  const h = mount();
  try {
    h.request.mockImplementation(async (command: { type: string }) => ({ data: command.type === "list_tasks" ? { tasks: [{ id: "tsk_1" }] } : {} }));
    await h.api.listTasks();
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "list_tasks" }, "settings");

    h.requestRetry.mockImplementation(async (command: { type: string }) => ({ data: command.type === "get_task" ? { id: "tsk_1" } : {} }));
    await h.api.getTask("tsk_1");
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "get_task", taskId: "tsk_1" }, "settings");

    const draft = { name: "n", prompt: "p", cwd: "/tmp" };
    await h.api.createTask(draft);
    expect(h.request).toHaveBeenCalledWith({ type: "create_task", task: draft }, "settings", 60_000);
    await h.api.updateTask("tsk_1", draft);
    expect(h.request).toHaveBeenCalledWith({ type: "update_task", taskId: "tsk_1", task: draft }, "settings", 60_000);
    await h.api.deleteTask("tsk_1");
    expect(h.request).toHaveBeenCalledWith({ type: "delete_task", taskId: "tsk_1" }, "settings", 60_000);
    await h.api.setTaskEnabled("tsk_1", false);
    expect(h.request).toHaveBeenCalledWith({ type: "set_task_enabled", taskId: "tsk_1", enabled: false }, "settings", 60_000);
    await h.api.runTask("tsk_1");
    expect(h.request).toHaveBeenCalledWith({ type: "run_task", taskId: "tsk_1" }, "settings", 60_000);

    h.requestRetry.mockImplementation(async (command: { type: string }) => ({ data: { runs: [{ id: "trn_1" }] } }));
    await expect(h.api.listTaskRuns("tsk_1")).resolves.toEqual([{ id: "trn_1" }]);
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "list_task_runs", taskId: "tsk_1", limit: 20 }, "settings");
    await h.api.listTaskRuns("tsk_1", 5);
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "list_task_runs", taskId: "tsk_1", limit: 5 }, "settings");
  } finally { act(() => h.tree.unmount()); }
});

/**
 * Remote apps: the incremental manifest/asset protocol runs first, injects the
 * renewed token through the bridge command, and falls back to the full
 * `open_app` bundle when a host does not support the new commands.
 */
test("both remote app resource commands run and an older host falls back", async () => {
  const h = mount();
  try {
    const html = "<html><head></head><body>hello</body></html>";
    const bytes = new TextEncoder().encode(html);
    const hash = createHash("sha256").update(Buffer.from(bytes)).digest("hex");
    h.requestRetry.mockImplementation(async (command: { type: string }) => {
      if (command.type === "app_manifest") {
        return {
          data: {
            appId: "demo",
            title: "Demo",
            theme: "dark",
            revision: hash,
            entry: "index.html",
            resources: [{ path: "index.html", hash, size: bytes.length, mime: "text/html", url: "" }],
            missing: [hash],
            unchanged: 0,
          },
        };
      }
      if (command.type === "app_resource") {
        return { data: { appId: "demo", hash, size: bytes.length, body: Buffer.from(bytes).toString("base64url") } };
      }
      if (command.type === "renew_app_token") return { data: { token: "tok-1" } };
      if (command.type === "app_bridge") {
        return { data: { appId: "demo", script: "window.__bridge={token:\"tok-1\"};" } };
      }
      if (command.type === "open_app") {
        return { data: { appId: "demo", title: "Demo", token: "legacy", html: "<html>legacy</html>" } };
      }
      return { data: {} };
    });

    const bundle = await h.api.openApp("demo", "dark");
    expect(h.requestRetry).toHaveBeenCalledWith(
      { type: "app_manifest", appId: "demo", appTheme: "dark", appRequest: { have: [] } },
      "settings",
    );
    expect(h.requestRetry).toHaveBeenCalledWith(
      { type: "app_resource", appId: "demo", appRequest: { hash } },
      "settings",
    );
    expect(h.requestRetry).toHaveBeenCalledWith(
      { type: "app_bridge", appId: "demo", appToken: "tok-1", appTheme: "dark" },
      "settings",
    );
    expect(bundle.token).toBe("tok-1");
    expect(bundle.html).toContain("hello");
    expect(bundle.html).toContain("window.__bridge");

    // Second open sends the cached hash and downloads nothing.
    h.requestRetry.mockClear();
    await h.api.openApp("demo", "dark");
    expect(h.requestRetry).toHaveBeenCalledWith(
      { type: "app_manifest", appId: "demo", appTheme: "dark", appRequest: { have: [hash] } },
      "settings",
    );
    expect(h.requestRetry).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "app_resource" }),
      "settings",
    );

    // An older desktop with no `app_manifest` command falls back to `open_app`.
    h.requestRetry.mockImplementation(async (command: { type: string }) => {
      if (command.type === "app_manifest") throw new Error("unsupported command");
      if (command.type === "open_app") {
        return { data: { appId: "legacy-demo", title: "Legacy", token: "old", html: "<html>legacy</html>" } };
      }
      return { data: {} };
    });
    const legacy = await h.api.openApp("legacy-demo", "light");
    expect(legacy.html).toBe("<html>legacy</html>");
    expect(h.requestRetry).toHaveBeenCalledWith(
      { type: "open_app", appId: "legacy-demo", appTheme: "light" },
      "settings",
    );
  } finally { act(() => h.tree.unmount()); }
});

/**
 * The fusion editor's two reads and the thinking-level probe.
 *
 * The probe is one level per call and lives on the *mutation* lane even though
 * it only answers a question: the desktop waits for the provider's first stream
 * frame, which outlives the ordinary command budget.
 */
test("list_apps keeps a desktop's declarative lite manifest and drops malformed ones", async () => {
  const h = mount();
  try {
    h.requestRetry.mockResolvedValueOnce({
      data: {
        serverRunning: true,
        apps: [
          {
            id: "quick-reference",
            title: "Quick reference",
            description: null,
            icon: "book",
            hasBackend: false,
            pinned: false,
            status: "ok",
            error: null,
            lastOpened: null,
            draft: false,
            lite: {
              title: "At a glance",
              refreshSeconds: 30,
              components: [
                { type: "metric", label: "Open", value: 3 },
                { type: "text", text: "Hi" },
              ],
            },
          },
          {
            id: "html-app",
            title: "HTML app",
            hasBackend: false,
            pinned: false,
            status: "ok",
          },
          {
            id: "broken-lite",
            title: "Broken lite",
            hasBackend: true,
            pinned: false,
            status: "ok",
            lite: { components: [{ type: "mystery" }] },
          },
        ],
      },
    });
    const snapshot = await h.api.listApps();
    expect(snapshot.apps[0]!.lite).toEqual({
      title: "At a glance",
      refreshSeconds: 30,
      components: [
        { type: "metric", label: "Open", unit: null, hint: null, value: 3 },
        { type: "text", title: null, text: "Hi" },
      ],
    });
    expect(snapshot.apps[1]!.lite).toBeNull();
    expect(snapshot.apps[2]!.lite).toBeNull();
  } finally { act(() => h.tree.unmount()); }
});

test("list_apps returns the catalogue while stale resource cleanup is still pending", async () => {
  const h = mount();
  let finishScan!: (keys: string[]) => void;
  const scan = new Promise<string[]>(resolve => { finishScan = resolve; });
  const getKeys = jest.spyOn(AsyncStorage, "getAllKeys").mockReturnValueOnce(scan);
  try {
    h.requestRetry.mockResolvedValueOnce({ data: { apps: [{ id: "monitor" }] } });
    const loaded = h.api.listApps();
    // Let the mocked desktop reply, but keep the storage read blocked.
    const result = await Promise.race([loaded, new Promise<null>(resolve => setTimeout(() => resolve(null), 0))]);
    expect(getKeys).toHaveBeenCalled();
    expect(result?.apps[0]?.id).toBe("monitor");
  } finally {
    finishScan([]);
    getKeys.mockRestore();
    act(() => h.tree.unmount());
  }
});

test("list_apps keeps the workspace and skips desktop-only widget and action metadata", async () => {
  const h = mount();
  try {
    h.requestRetry.mockResolvedValueOnce({
      data: {
        serverRunning: true,
        workspaceId: "ws-apps",
        apps: [{
          id: "monitor", title: "Monitor", hasBackend: true, hasWidget: true, pinned: true, status: "ok",
          actions: [{ id: "refresh", method: "POST", path: "/api/refresh" }],
        }],
      },
    });
    const snapshot = await h.api.listApps();
    expect(snapshot.workspaceId).toBe("ws-apps");
    expect(snapshot.apps[0]).toMatchObject({ id: "monitor", title: "Monitor", pinned: true });
    expect(snapshot.apps[0]).not.toHaveProperty("hasWidget");
    expect(snapshot.apps[0]).not.toHaveProperty("actions");
    expect(h.requestRetry).toHaveBeenCalledTimes(1);
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "list_apps" }, "settings");
  } finally { act(() => h.tree.unmount()); }
});

test("the fusion editor reads and writes on the settings lane", async () => {
  const h = mount();
  try {
    await h.api.getFusionSettings();
    expect(h.requestRetry).toHaveBeenCalledWith({ type: "get_fusion_settings" }, "settings");
    // The write carries the revision it expects, so a stale editor is refused
    // rather than overwriting a change another surface made.
    await h.api.updateFusionSettings({ expected_revision: 3, enabled: true });
    expect(h.request).toHaveBeenCalledWith(
      { type: "update_fusion_settings", fusionSettings: { expected_revision: 3, enabled: true } },
      "settings",
      60_000,
    );
    const outcome = { ok: false, level: "max", detail: "unsupported" };
    h.request.mockResolvedValueOnce({ data: outcome });
    const probe = { api: "openai", providerId: "custom", modelId: "m", level: "max", baseUrl: "", apiKey: "" };
    await expect(h.api.probeThinkingLevel(probe)).resolves.toEqual(outcome);
    expect(h.request).toHaveBeenCalledWith(
      { type: "probe_thinking_level", probe },
      "settings",
      60_000,
    );
  } finally { act(() => h.tree.unmount()); }
});

test.each(["codex", "agy"] as const)("%s actions go to the desktop on the settings lane, with the raw status as the reply", async adapter => {
  const h = mount();
  try {
    const status = { enabled: true, state: "ready", version: "0.179.0", modelCount: 2, checkedAtMs: 123 };
    for (const action of ["status", "enable", "recheck", "disable"] as const) {
      h.request.mockResolvedValueOnce({ data: status });
      await expect(h.api[`${adapter}Adapter`](action)).resolves.toEqual(status);
      expect(h.request).toHaveBeenCalledWith({ type: `${adapter}_adapter`, action }, "settings", 60_000);
    }
  } finally { act(() => h.tree.unmount()); }
});

test("adapter settings preserve raw slash IDs, empty selections, and automatic all", async () => {
  const h = mount();
  try {
    h.request.mockResolvedValue({ data: {} });
    await h.api.opencodeAdapter("set_models", ["opencode-go/bar-free", "opencode-go/foo"]);
    await h.api.codexAdapter("set_models", []);
    await h.api.opencodeAdapter("all_models");
    await h.api.agyAdapter("set_models", ["gemini-4-neon-high"]);
    await h.api.agyAdapter("all_models");
    expect(h.request.mock.calls).toStrictEqual([
      [{ type: "opencode_adapter", action: "set_models", modelIds: ["opencode-go/bar-free", "opencode-go/foo"] }, "settings", 60_000],
      [{ type: "codex_adapter", action: "set_models", modelIds: [] }, "settings", 60_000],
      [{ type: "opencode_adapter", action: "all_models" }, "settings", 60_000],
      [{ type: "agy_adapter", action: "set_models", modelIds: ["gemini-4-neon-high"] }, "settings", 60_000],
      [{ type: "agy_adapter", action: "all_models" }, "settings", 60_000],
    ]);
  } finally { act(() => h.tree.unmount()); }
});
