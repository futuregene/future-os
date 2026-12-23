import { createElement } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import type { RemoteClient } from "../client";
import {
  cachedPreviewForAttachment,
  downloadPrepared,
  prepareDownload,
  rememberPreparedPreview,
} from "../files";
import { loadLastModel, loadLastThinking, saveLastModel, saveLastThinking } from "../storage";
import { emptyTimeline } from "@future-os/remote-client/timeline";
import { modelReference, type DownloadInfo, type HistoryAttachment, type RemoteModel, type RemoteSessionState, type RemoteSessionUsage } from "../types";
import type { SyncEngine } from "@future-os/remote-client/syncEngine";
import { useConversationController } from "../useConversationController";

jest.mock("../files", () => ({
  prepareDownload: jest.fn(),
  cachedPreviewForAttachment: jest.fn(),
  downloadPrepared: jest.fn(),
  rememberPreparedPreview: jest.fn(),
  TransferCancelledError: class extends Error { constructor() { super("transfer_cancelled"); } },
}));

jest.mock("../storage", () => ({
  loadLastModel: jest.fn(),
  loadLastThinking: jest.fn(),
  saveLastModel: jest.fn(),
  saveLastThinking: jest.fn(),
}));

const mockedPrepareDownload = prepareDownload as jest.MockedFunction<typeof prepareDownload>;
const mockedCachedPreview = cachedPreviewForAttachment as jest.MockedFunction<
  typeof cachedPreviewForAttachment
>;
const mockedDownloadPrepared = downloadPrepared as jest.MockedFunction<typeof downloadPrepared>;
const mockedRememberPrepared = rememberPreparedPreview as jest.MockedFunction<
  typeof rememberPreparedPreview
>;
const mockedLoadLastModel = loadLastModel as jest.MockedFunction<typeof loadLastModel>;
const mockedLoadLastThinking = loadLastThinking as jest.MockedFunction<typeof loadLastThinking>;
const mockedSaveLastModel = saveLastModel as jest.MockedFunction<typeof saveLastModel>;
const mockedSaveLastThinking = saveLastThinking as jest.MockedFunction<typeof saveLastThinking>;

const downloadInfo: DownloadInfo = {
  transferId: "transfer-1",
  name: "a.jpg",
  mimeType: "image/jpeg",
  size: 10,
  contentHash: "hash",
  previewKind: "image",
  variant: "preview",
  chunkBytes: 4,
};

const historyAttachment: HistoryAttachment = { path: "a.jpg", name: "a.jpg", kind: "image" };

function model(id: string, provider?: string, extra: Partial<RemoteModel> = {}): RemoteModel {
  return { id, ...(provider ? { provider } : {}), ...extra };
}

function fakeEngine(): SyncEngine {
  return {
    open: jest.fn(),
    reconcile: jest.fn(),
    mutate: jest.fn(
      (_sessionId: string, apply: (tl: ReturnType<typeof emptyTimeline>) => unknown) => {
        apply(emptyTimeline());
      },
    ),
  } as unknown as SyncEngine;
}

async function flush(times = 20): Promise<void> {
  await act(async () => {
    for (let i = 0; i < times; i += 1) {
      await Promise.resolve();
    }
  });
}

interface MountOpts {
  client?: RemoteClient | null;
  selected?: string;
  models?: RemoteModel[];
  engine?: SyncEngine | null;
  requestRetry?: jest.Mock;
  request?: jest.Mock;
  removeSession?: jest.Mock;
  removeWorkspace?: jest.Mock;
  refreshSessions?: jest.Mock;
  closeConversation?: jest.Mock;
}

type ControllerResult = ReturnType<typeof useConversationController>;

async function mountController(opts: MountOpts = {}) {
  const requestRetry =
    opts.requestRetry ?? jest.fn(async () => ({ data: {} as RemoteSessionState }));
  const request = opts.request ?? jest.fn(async () => ({ data: {} }));
  const client = { requestRetry, request } as unknown as RemoteClient;
  const clientRef = {
    current: (opts.client === undefined ? client : opts.client) as RemoteClient | null,
  };
  const selectedRef = { current: opts.selected ?? "" };
  const syncEngineRef = { current: (opts.engine ?? null) as SyncEngine | null };
  if (syncEngineRef.current && jest.isMockFunction(syncEngineRef.current.open)) {
    (syncEngineRef.current.open as jest.Mock).mockImplementation(async (sessionId: string) =>
      (await requestRetry({ type: "get_state", sessionId }, sessionId)).data,
    );
  }
  const conversationEpochRef = { current: 0 };
  const setSelectedSessionId = jest.fn();
  const setDraft = jest.fn();
  const setDraftMode = jest.fn();
  const setDraftWorkspaceId = jest.fn();
  const setUnreadSessions = jest.fn();
  const setApprovalTierState = jest.fn();
  const ensureDraftTimeline = jest.fn();
  const prepareTimelineOpen = jest.fn();
  const recordError = jest.fn();
  const removeSession = opts.removeSession ?? jest.fn(async () => true);
  const removeWorkspace = opts.removeWorkspace ?? jest.fn(async () => true);
  const refreshSessions = opts.refreshSessions ?? jest.fn(async () => {});
  const closeConversation = opts.closeConversation ?? jest.fn();
  const result: { current: ControllerResult | null } = { current: null };
  let renderer!: ReactTestRenderer;

  function Harness() {
    result.current = useConversationController({
      clientRef,
      selectedRef,
      syncEngineRef,
      conversationEpochRef,
      models: opts.models ?? [],
      setSelectedSessionId,
      setDraft,
      setDraftMode,
      setDraftWorkspaceId,
      setUnreadSessions,
      setApprovalTierState,
      ensureDraftTimeline,
      prepareTimelineOpen,
      recordError,
      removeSession,
      removeWorkspace,
      refreshSessions,
      closeConversation,
    });
    return null;
  }

  await act(async () => {
    renderer = create(createElement(Harness));
  });
  await flush();

  return {
    result,
    renderer,
    requestRetry,
    request,
    clientRef,
    selectedRef,
    syncEngineRef,
    conversationEpochRef,
    setSelectedSessionId,
    setDraft,
    setDraftMode,
    setDraftWorkspaceId,
    setUnreadSessions,
    setApprovalTierState,
    ensureDraftTimeline,
    prepareTimelineOpen,
    recordError,
    removeSession,
    refreshSessions,
    closeConversation,
  };
}

function current(h: Awaited<ReturnType<typeof mountController>>): ControllerResult {
  return h.result.current!;
}

beforeEach(() => {
  jest.clearAllMocks();
  mockedLoadLastModel.mockResolvedValue(null);
  mockedLoadLastThinking.mockResolvedValue(null);
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

describe("installed skills", () => {
  it("loads the connected Agent catalogue without requiring a saved session", async () => {
    const skills = [{ name: "web", description: "Search" }];
    const h = await mountController({ request: jest.fn(async () => ({ data: { skills } })) });
    await expect(h.result.current!.listSkills()).resolves.toEqual(skills);
    expect(h.request).toHaveBeenCalledWith({ type: "list_skills" });
    act(() => h.renderer.unmount());
  });

  it("rejects late results after switching conversation or desktop", async () => {
    for (const change of ["conversation", "desktop"]) {
      let resolve!: (response: unknown) => void;
      const h = await mountController({ request: jest.fn(() => new Promise(yes => { resolve = yes; })) });
      const pending = h.result.current!.listSkills();
      const rejected = expect(pending).rejects.toThrow("skills_context_changed");
      if (change === "conversation") h.conversationEpochRef.current += 1;
      else h.clientRef.current = null;
      resolve({ data: { skills: [] } });
      await rejected;
      act(() => h.renderer.unmount());
    }
  });

  it("refuses to ask a disconnected desktop for the skill list", async () => {
    const h = await mountController({ client: null });
    // The skills page stays reachable while the pairing is down (its list is
    // cached), so the call has to fail with its own named error instead of
    // dereferencing a null client.
    await expect(h.result.current!.listSkills()).rejects.toThrow("skills_not_connected");
    expect(h.request).not.toHaveBeenCalled();
    act(() => h.renderer.unmount());
  });

  it("does not mistake a malformed response for an empty skill list", async () => {
    const h = await mountController({ request: jest.fn(async () => ({ data: {} })) });
    await expect(h.result.current!.listSkills()).rejects.toThrow("skills_invalid_response");
    act(() => h.renderer.unmount());
  });

  it("fills missing zh text from the platform catalogue and keeps frontmatter's own", async () => {
    const skills = [
      { name: "future-software-install", description: "Install tools" },
      { name: "my-skill", description: "Mine", nameZh: "我的技能", descriptionZh: "自述" },
    ];
    const catalogue = [
      { id: "future-software-install", name: "Software install", nameZh: "轻量软件安装", descriptionZh: "安装命令行工具" },
      { id: "my-skill", name: "Mine", nameZh: "目录名", descriptionZh: "目录自述" },
    ];
    const requestRetry = jest.fn(async () => ({ data: { skills: catalogue } }));
    const h = await mountController({ request: jest.fn(async () => ({ data: { skills } })), requestRetry });
    await expect(current(h).listSkills()).resolves.toEqual([
      { name: "future-software-install", description: "Install tools",
        nameZh: "轻量软件安装", descriptionZh: "安装命令行工具" },
      // Frontmatter wins over the catalogue, which only fills gaps.
      { name: "my-skill", description: "Mine", nameZh: "我的技能", descriptionZh: "自述" },
    ]);
    // The catalogue is read once per connection, not on every open of the menu.
    await current(h).listSkills();
    expect(requestRetry).toHaveBeenCalledTimes(1);
    expect(requestRetry).toHaveBeenCalledWith(
      { type: "list_available_skills", chunkedRead: true }, "settings",
    );
    act(() => h.renderer.unmount());
  });

  it("still lists skills when the catalogue is unavailable", async () => {
    const skills = [{ name: "web", description: "Search" }];
    const h = await mountController({
      request: jest.fn(async () => ({ data: { skills } })),
      requestRetry: jest.fn(async () => { throw new Error("offline"); }),
    });
    await expect(current(h).listSkills()).resolves.toEqual(skills);
    act(() => h.renderer.unmount());
  });
});

describe("session file browsing", () => {
  it("scopes chunked directory reads to the selected session", async () => {
    const listing = { rootPath: "/work", path: "/work/sub", entries: [] };
    const h = await mountController({ selected: "session-a", requestRetry: jest.fn().mockResolvedValue({ data: listing }) });
    await expect(current(h).listSessionFiles("/work/sub")).resolves.toEqual(listing);
    expect(h.requestRetry).toHaveBeenCalledWith({
      type: "list_session_files", sessionId: "session-a", filePath: "/work/sub", limit: 200, chunkedRead: true,
    }, "session-a");
    act(() => h.renderer.unmount());
  });

  it("rejects a listing completed after switching sessions", async () => {
    const pending = deferred<{ data: unknown }>();
    const h = await mountController({ selected: "a", requestRetry: jest.fn().mockReturnValue(pending.promise) });
    const result = current(h).listSessionFiles();
    h.selectedRef.current = "b";
    pending.resolve({ data: { rootPath: "/a", path: "/a", entries: [] } });
    await expect(result).rejects.toThrow("stale_sync_lane");
    act(() => h.renderer.unmount());
  });

  it("does not request a directory for an unsent draft", async () => {
    const h = await mountController();
    await expect(current(h).listSessionFiles()).rejects.toThrow("attachment_no_session");
    expect(h.requestRetry).not.toHaveBeenCalled();
    act(() => h.renderer.unmount());
  });
});

describe("navigation races", () => {
  it.each(["resolve", "reject"] as const)("an old A response (%s) cannot clear B's opening state", async outcome => {
    const a = deferred<{ data: RemoteSessionState }>();
    const b = deferred<{ data: RemoteSessionState }>();
    const h = await mountController({ requestRetry: jest.fn().mockReturnValueOnce(a.promise).mockReturnValueOnce(b.promise) });
    let openA!: Promise<void>;
    let openB!: Promise<void>;
    await act(async () => { openA = current(h).selectSession("a"); });
    await act(async () => { openB = current(h).selectSession("b"); });
    await act(async () => {
      if (outcome === "resolve") a.resolve({ data: { model: "old", thinkingLevel: "high" } });
      else a.reject(new Error("old connection"));
      await openA;
    });
    expect(current(h).openingSession).toBe(true);
    expect(current(h).modelId).toBe("");
    expect(h.recordError).not.toHaveBeenCalled();
    await act(async () => { b.resolve({ data: { model: "new", thinkingLevel: "off" } }); await openB; });
    expect(current(h).modelId).toBe("new");
    expect(current(h).openingSession).toBe(false);
    act(() => h.renderer.unmount());
  });

  it("a late A state cannot overwrite an already-open B", async () => {
    const a = deferred<{ data: RemoteSessionState }>();
    const h = await mountController({ requestRetry: jest.fn().mockReturnValueOnce(a.promise).mockResolvedValueOnce({ data: { model: "b", thinkingLevel: "low" } }) });
    let opening!: Promise<void>;
    await act(async () => { opening = current(h).selectSession("a"); });
    await act(async () => { await current(h).selectSession("b"); });
    await act(async () => { a.resolve({ data: { model: "a", thinkingLevel: "high" } }); await opening; });
    expect(current(h).modelId).toBe("b");
    expect(current(h).thinkingLevel).toBe("low");
    act(() => h.renderer.unmount());
  });

  it("slow draft preferences cannot navigate away from a subsequently opened session", async () => {
    const preference = deferred<string | null>();
    mockedLoadLastModel.mockReturnValueOnce(preference.promise);
    const h = await mountController({ requestRetry: jest.fn().mockResolvedValue({ data: { model: "b" } }) });
    let draft!: Promise<void>;
    await act(async () => { draft = current(h).newConversation(); });
    expect(h.selectedRef.current).toBe("");
    await act(async () => { await current(h).selectSession("b"); });
    await act(async () => { preference.resolve("old"); await draft; });
    expect(h.selectedRef.current).toBe("b");
    expect(current(h).modelId).toBe("b");
    act(() => h.renderer.unmount());
  });

  it.each(["model", "thinking"] as const)("a slow %s preference write cannot send the command to another session", async setting => {
    const saved = deferred<void>();
    if (setting === "model") mockedSaveLastModel.mockReturnValueOnce(saved.promise);
    else mockedSaveLastThinking.mockReturnValueOnce(saved.promise);
    const h = await mountController({ selected: "a" });
    let changing!: Promise<void>;
    await act(async () => { changing = setting === "model" ? current(h).setModel("p/m") : current(h).setThinkingLevel("high"); });
    h.selectedRef.current = "b";
    await act(async () => { saved.resolve(); await changing; });
    expect(h.request).toHaveBeenCalledWith(expect.objectContaining({ sessionId: "a" }), "a");
    act(() => h.renderer.unmount());
  });
});

describe("desktop session setting synchronization", () => {
  test("only the two settings notifications change model or thinking level", async () => {
    const h = await mountController({ selected: "s1" });
    await act(async () => {
      // A frame that is not a settings notification must not be parsed as one:
      // an agent_end payload carrying `model` would otherwise silently retarget
      // the composer to another model.
      current(h).handleSessionSettingsEvent({ type: "agent_end", data: '{"model":"p/rogue"}' }, "s1");
      // …and a payload that is not an object (a bare number, a bare string) has
      // no field to read, so it is ignored before any `in` check runs.
      current(h).handleSessionSettingsEvent({ type: "model_changed", data: "123" }, "s1");
      current(h).handleSessionSettingsEvent({ type: "thinking_level_changed", data: '"high"' }, "s1");
    });
    expect(current(h).modelId).not.toBe("p/rogue");
    expect(current(h).thinkingLevel).not.toBe("high");
    expect(h.request).not.toHaveBeenCalled();
    act(() => h.renderer.unmount());
  });

  test("live model/thinking changes update only the active conversation, without sending commands back", async () => {
    const h = await mountController({ selected: "s1" });
    await act(async () => {
      current(h).handleSessionSettingsEvent({ type: "model_changed", data: '{"model":"p/org/new"}' }, "s1");
      current(h).handleSessionSettingsEvent({ type: "thinking_level_changed", data: '{"level":"high"}' }, "s1");
    });
    expect(current(h).modelId).toBe("p/org/new");
    expect(current(h).thinkingLevel).toBe("high");
    await act(async () => {
      current(h).handleSessionSettingsEvent({ type: "model_changed", data: '{"model":"background"}' }, "other");
      current(h).handleSessionSettingsEvent({ type: "model_changed", data: 'not-json' }, "s1");
      // An empty level is not a level: the host always declares a non-empty one.
      current(h).handleSessionSettingsEvent({ type: "thinking_level_changed", data: '{"level":""}' }, "s1");
      current(h).handleSessionSettingsEvent({ type: "thinking_level_changed", data: '{"level":7}' }, "s1");
    });
    expect(current(h).modelId).toBe("p/org/new");
    expect(current(h).thinkingLevel).toBe("high");
    expect(h.request).not.toHaveBeenCalled();
    act(() => h.renderer.unmount());
  });

  test("accepts any level the host declares instead of a client-side whitelist", async () => {
    const h = await mountController({ selected: "s1" });
    // The host owns the vocabulary: "default" is implicit, "max" and a
    // provider's own token are wire values it may legitimately run at.
    for (const level of ["default", "max", "turbo"]) {
      act(() => current(h).handleSessionSettingsEvent(
        { type: "thinking_level_changed", data: JSON.stringify({ level }) }, "s1",
      ));
      expect(current(h).thinkingLevel).toBe(level);
    }
    expect(h.request).not.toHaveBeenCalled();
    act(() => h.renderer.unmount());
  });

  test("starts a phone with no open conversation on the implicit default level", async () => {
    const h = await mountController();
    expect(current(h).thinkingLevel).toBe("default");
    act(() => h.renderer.unmount());
  });

  test("reconnect state restores missed model changes without closing the conversation", async () => {
    const h = await mountController({ selected: "s1" });
    act(() => current(h).applySessionSettings("s1", { model: "p/restored", thinkingLevel: "medium" }));
    expect(current(h).modelId).toBe("p/restored");
    expect(current(h).thinkingLevel).toBe("medium");
    act(() => current(h).applySessionSettings("other", { model: "wrong" }));
    expect(current(h).modelId).toBe("p/restored");
    act(() => h.renderer.unmount());
  });

  test("an old open response cannot overwrite a newer desktop model notification", async () => {
    let resolve!: (value: unknown) => void;
    const requestRetry = jest.fn(() => new Promise(yes => { resolve = yes; }));
    const h = await mountController({ requestRetry });
    let opening!: Promise<void>;
    act(() => { opening = current(h).selectSession("s1"); });
    act(() => current(h).handleSessionSettingsEvent({ type: "model_changed", data: '{"model":"p/new"}' }, "s1"));
    await act(async () => { resolve({ data: { model: "p/old" } }); await opening; });
    expect(current(h).modelId).toBe("p/new");
    expect(current(h).openingSession).toBe(false);
    act(() => h.renderer.unmount());
  });
});

describe("session usage", () => {
  const usage: RemoteSessionUsage = {
    inputTokens: 1_000,
    outputTokens: 200,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    costCny: 0.5,
    providerCredits: 0,
    creditsPartial: true,
    estimatedCostCny: 0.5,
    estimatePartial: false,
    costInputCny: 0.3,
    costOutputCny: 0.2,
    costCacheReadCny: 0,
    costCacheWriteCny: 0,
  };

  it("shows the amount the agent reported as soon as the conversation opens", async () => {
    const h = await mountController({
      selected: "s1",
      engine: fakeEngine(),
      requestRetry: jest.fn(async () => ({
        data: { model: "openai/gpt-4", thinkingLevel: "high", usage } as RemoteSessionState,
      })),
    });
    expect(current(h).sessionUsage).toBeNull();
    await act(async () => {
      await current(h).selectSession("s1");
    });
    expect(current(h).sessionUsage).toEqual(usage);
    act(() => h.renderer.unmount());
  });

  it("refreshes on a later state read and survives a settings-only update", async () => {
    const h = await mountController({ selected: "s1" });
    act(() => current(h).applySessionSettings("s1", { usage }));
    expect(current(h).sessionUsage).toEqual(usage);
    // Every reconnect / run settle read replaces the figures.
    const later = { ...usage, providerCredits: 2, estimatedCostCny: 0.9, estimatePartial: true };
    act(() => current(h).applySessionSettings("s1", { usage: later }));
    expect(current(h).sessionUsage).toEqual(later);
    // A model/thinking notification carries no usage: it must not wipe the
    // amount, and another conversation's state must not leak in.
    act(() => current(h).applySessionSettings("s1", { model: "p/other" }));
    expect(current(h).sessionUsage).toEqual(later);
    act(() => current(h).applySessionSettings("other", { usage: null }));
    expect(current(h).sessionUsage).toEqual(later);
    // An agent that reports no usage leaves the header blank rather than at ¥0.
    act(() => current(h).applySessionSettings("s1", { usage: null }));
    expect(current(h).sessionUsage).toBeNull();
    act(() => h.renderer.unmount());
  });

  it("refreshSessionUsage reads the open conversation and applies what came back", async () => {
    const requestRetry = jest.fn(async () => ({
      data: { model: "openai/gpt-4", thinkingLevel: "high", usage } as RemoteSessionState,
    }));
    const h = await mountController({ selected: "s1", requestRetry });
    expect(current(h).sessionUsage).toBeNull();
    await act(async () => { await current(h).refreshSessionUsage(); });
    expect(requestRetry).toHaveBeenCalledWith({ type: "get_state", sessionId: "s1" }, "s1");
    expect(current(h).sessionUsage).toEqual(usage);
    act(() => h.renderer.unmount());
  });

  it("a failed refresh keeps the last known figures and never blanks the sheet", async () => {
    const h = await mountController({ selected: "s1" });
    act(() => current(h).applySessionSettings("s1", { usage }));
    const requestRetry = jest.fn(async () => { throw new Error("offline"); });
    (h.clientRef as { current: unknown }).current = { requestRetry };
    await act(async () => { await current(h).refreshSessionUsage(); });
    expect(requestRetry).toHaveBeenCalled();
    expect(current(h).sessionUsage).toEqual(usage);
    // No conversation open: nothing to read, and no request either.
    h.selectedRef.current = "";
    await act(async () => { await current(h).refreshSessionUsage(); });
    expect(requestRetry).toHaveBeenCalledTimes(1);
    act(() => h.renderer.unmount());
  });
});

describe("selectSession", () => {
  it("is a no-op when the client is absent", async () => {
    const h = await mountController({ client: null });
    await act(async () => {
      await current(h).selectSession("s1");
    });
    expect(h.setSelectedSessionId).not.toHaveBeenCalled();
  });

  it("opens a session and applies the remote state", async () => {
    const h = await mountController({
      selected: "s1",
      engine: fakeEngine(),
      models: [model("gpt-4", "openai")],
      requestRetry: jest.fn(async () => ({
        data: { model: "openai/gpt-4", thinkingLevel: "high" } as RemoteSessionState,
      })),
    });
    await act(async () => {
      await current(h).selectSession("s1");
    });
    expect(h.setSelectedSessionId).toHaveBeenCalledWith("s1");
    expect(h.prepareTimelineOpen).toHaveBeenCalledWith("s1");
    expect(h.setDraft).toHaveBeenCalledWith(false);
    expect(current(h).modelId).toBe("openai/gpt-4");
    expect(current(h).thinkingLevel).toBe("high");
    const engine = h.syncEngineRef.current as unknown as { open: jest.Mock };
    expect(engine.open).toHaveBeenCalledWith("s1");
  });

  it("keeps the raw model reference when no catalogue model matches", async () => {
    const h = await mountController({
      selected: "s1",
      models: [model("gpt-4", "openai")],
      requestRetry: jest.fn(async () => ({
        data: { model: "custom/model", thinkingLevel: undefined } as RemoteSessionState,
      })),
    });
    await act(async () => {
      await current(h).selectSession("s1");
    });
    expect(current(h).modelId).toBe("custom/model");
    // No level in the state: the current host's own implicit starting level.
    expect(current(h).thinkingLevel).toBe("default");
  });

  it("clears a session from the unread set only when present", async () => {
    const h = await mountController({ selected: "s1" });
    await act(async () => {
      await current(h).selectSession("s1");
    });
    const updater = h.setUnreadSessions.mock.calls[0][0] as (previous: Set<string>) => Set<string>;
    expect(updater(new Set(["s1", "s2"]))).toEqual(new Set(["s2"]));
    const untouched = new Set(["s2"]);
    expect(updater(untouched)).toBe(untouched);
  });

  it("records a state-fetch failure", async () => {
    const h = await mountController({
      selected: "s1",
      engine: fakeEngine(),
      requestRetry: jest.fn(async () => {
        throw new Error("offline");
      }),
    });
    await act(async () => {
      await current(h).selectSession("s1");
    });
    expect(h.recordError).toHaveBeenCalledWith(expect.objectContaining({ message: "offline" }));
    const engine = h.syncEngineRef.current as unknown as { open: jest.Mock };
    expect(engine.open).toHaveBeenCalledWith("s1");
  });
});

describe("forkConversation", () => {
  it("forks the open conversation at the entry, then opens the child", async () => {
    const request: jest.Mock = jest.fn(async () => ({ data: { sessionId: "child-1", threadId: "t-1" } }));
    const h = await mountController({
      selected: "parent-1",
      request,
      engine: fakeEngine(),
    });
    await act(async () => {
      await current(h).forkConversation("entry-1");
    });
    const command = request.mock.calls[0][0] as { type: string; id: string; sessionId: string; sourceEntryId: string };
    expect(command.type).toBe("fork_session");
    expect(command.sessionId).toBe("parent-1");
    expect(command.sourceEntryId).toBe("entry-1");
    expect(command.id).toMatch(/^mobile-fork:/);
    expect(request.mock.calls[0][1]).toBe("parent-1");
    // The child is a store row the catalogue has not pulled yet.
    expect(h.refreshSessions).toHaveBeenCalledTimes(1);
    expect(h.setSelectedSessionId).toHaveBeenCalledWith("child-1");
  });

  it("reuses one request id across a failed retry so a lost reply cannot branch twice", async () => {
    const request: jest.Mock = jest
      .fn()
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce({ data: { sessionId: "child-1", threadId: "t-1" } });
    const h = await mountController({ selected: "parent-1", request });
    await act(async () => {
      await expect(current(h).forkConversation("entry-1")).rejects.toThrow("offline");
    });
    await act(async () => {
      await current(h).forkConversation("entry-1");
    });
    const first = request.mock.calls[0][0] as { id: string };
    const second = request.mock.calls[1][0] as { id: string };
    expect(second.id).toBe(first.id);
  });

  it("leaves the conversation put when the desktop refuses the fork", async () => {
    const request = jest.fn(async () => {
      throw new Error("Fork did not return a session.");
    });
    const h = await mountController({ selected: "parent-1", request });
    await act(async () => {
      await expect(current(h).forkConversation("entry-1")).rejects.toThrow(
        "Fork did not return a session.",
      );
    });
    expect(h.refreshSessions).not.toHaveBeenCalled();
    expect(h.setSelectedSessionId).not.toHaveBeenCalled();
  });

  it("refuses a fork with no source entry or no open conversation", async () => {
    const h = await mountController({ selected: "parent-1" });
    await act(async () => {
      await expect(current(h).forkConversation("  ")).rejects.toThrow("fork_source_missing");
    });
    expect(h.request).not.toHaveBeenCalled();

    const closed = await mountController({ selected: "" });
    await act(async () => {
      await expect(current(closed).forkConversation("entry-1")).rejects.toThrow("not_connected");
    });
  });
});

describe("newConversation", () => {
  it("never carries a draft's persistent opt-in into a new conversation", async () => {
    const h = await mountController({ models: [] });
    await act(async () => current(h).newConversation());
    act(() => current(h).setDraftPersistent(true));
    expect(current(h).draftPersistent).toBe(true);
    await act(async () => current(h).newConversation("workspace", "ws-1"));
    expect(current(h).draftPersistent).toBe(false);
  });

  it("reuses the last model when it still exists", async () => {
    mockedLoadLastModel.mockResolvedValue("openai/gpt-4");
    const h = await mountController({ models: [model("gpt-4", "openai")] });
    await act(async () => {
      await current(h).newConversation();
    });
    expect(current(h).modelId).toBe("openai/gpt-4");
    expect(h.setDraft).toHaveBeenCalledWith(true);
    expect(h.ensureDraftTimeline).toHaveBeenCalled();
  });

  it("falls back to the default model when the last model is gone", async () => {
    mockedLoadLastModel.mockResolvedValue("gone/model");
    const h = await mountController({
      models: [model("gpt-4", "openai", { isDefault: true }), model("other", "x")],
    });
    await act(async () => {
      await current(h).newConversation();
    });
    expect(current(h).modelId).toBe("openai/gpt-4");
  });

  it("falls back to the first model when there is no default", async () => {
    const h = await mountController({ models: [model("m", "p")] });
    await act(async () => {
      await current(h).newConversation();
    });
    expect(current(h).modelId).toBe("p/m");
  });

  it("leaves the model empty when there are no models", async () => {
    const h = await mountController({ models: [] });
    await act(async () => {
      await current(h).newConversation();
    });
    expect(current(h).modelId).toBe("");
  });

  it("starts a workspace draft with the requested mode and workspace", async () => {
    const h = await mountController({ models: [model("m", "p")] });
    await act(async () => {
      await current(h).newConversation("workspace", "ws-1");
    });
    expect(h.setDraftMode).toHaveBeenCalledWith("workspace");
    expect(h.setDraftWorkspaceId).toHaveBeenCalledWith("ws-1");
    expect(h.setSelectedSessionId).toHaveBeenCalledWith("");
  });

  it("starts a draft on the model's declared default level", async () => {
    const h = await mountController({
      models: [model("m", "p", { thinkingLevels: ["default", "off", "high"], defaultThinkingLevel: "default" })],
    });
    await act(async () => {
      await current(h).newConversation();
    });
    expect(current(h).thinkingLevel).toBe("default");
  });

  it("never carries a remembered default level onto an older host", async () => {
    // A host that predates `thinkingLevels` never offered "default": its
    // conversations start at the legacy "medium", so a remembered "default"
    // from a newer host must be clamped before it is sent back.
    mockedLoadLastThinking.mockResolvedValue("default");
    const h = await mountController({ models: [model("m", "p")] });
    await act(async () => {
      await current(h).newConversation();
    });
    expect(current(h).thinkingLevel).toBe("medium");
  });
});

describe("attachment helpers", () => {
  it("prepareAttachment throws without a client or session", async () => {
    const h = await mountController({ client: null });
    await expect(current(h).prepareAttachment(historyAttachment)).rejects.toThrow(
      "attachment_no_session",
    );
  });

  it("prepareAttachment prepares and remembers a preview", async () => {
    mockedPrepareDownload.mockResolvedValue(downloadInfo);
    const h = await mountController({ selected: "s1" });
    const info = await current(h).prepareAttachment(historyAttachment);
    expect(info).toBe(downloadInfo);
    expect(mockedPrepareDownload).toHaveBeenCalledWith(
      expect.anything(),
      "s1",
      historyAttachment,
      "preview",
      undefined,
      undefined,
    );
    expect(mockedRememberPrepared).toHaveBeenCalledWith(h.clientRef.current, "s1", historyAttachment, downloadInfo);
  });

  it("cachedAttachment delegates to the cache", async () => {
    const cached = { info: downloadInfo, file: {} as never };
    mockedCachedPreview.mockReturnValue(cached as never);
    const h = await mountController({ selected: "s1" });
    expect(current(h).cachedAttachment(historyAttachment)).toBe(cached);
    expect(mockedCachedPreview).toHaveBeenCalledWith(h.clientRef.current, "s1", historyAttachment, "preview");
  });

  it.each(["desktop", "session", "epoch"])("discards a prepared attachment after changing %s", async change => {
    const deferredInfo = deferred<DownloadInfo>();
    mockedPrepareDownload.mockReturnValueOnce(deferredInfo.promise);
    const h = await mountController({ selected: "s1" });
    const pending = current(h).prepareAttachment(historyAttachment);
    if (change === "desktop") h.clientRef.current = null;
    else if (change === "session") h.selectedRef.current = "s2";
    else h.conversationEpochRef.current += 1;
    deferredInfo.resolve(downloadInfo);
    await expect(pending).rejects.toThrow("transfer_cancelled");
    expect(mockedRememberPrepared).not.toHaveBeenCalled();
    expect(h.request).toHaveBeenCalledWith({ type: "download_cancel", transferId: downloadInfo.transferId }, "transfer");
    act(() => h.renderer.unmount());
  });

  it("a failed best-effort cancel does not replace the cancellation error", async () => {
    const deferredInfo = deferred<DownloadInfo>();
    mockedPrepareDownload.mockReturnValueOnce(deferredInfo.promise);
    // The conversation moved on, and the desktop is unreachable again, so the
    // cancel RPC itself fails.
    const h = await mountController({
      selected: "s1",
      request: jest.fn(async () => { throw new Error("socket closed"); }),
    });
    const pending = current(h).prepareAttachment(historyAttachment);
    h.selectedRef.current = "s2";
    deferredInfo.resolve(downloadInfo);
    // The caller must see the cancellation it caused, not the transport failure
    // of a cleanup nobody is waiting for.
    await expect(pending).rejects.toThrow("transfer_cancelled");
    expect(h.request).toHaveBeenCalledWith(
      { type: "download_cancel", transferId: downloadInfo.transferId },
      "transfer",
    );
    act(() => h.renderer.unmount());
  });

  it("downloadAttachment throws without a client", async () => {
    const h = await mountController({ client: null });
    await expect(current(h).downloadAttachment(downloadInfo)).rejects.toThrow(
      "attachment_not_connected",
    );
  });

  it("downloadAttachment delegates to the downloader", async () => {
    mockedDownloadPrepared.mockResolvedValue({} as never);
    const h = await mountController({});
    await current(h).downloadAttachment(downloadInfo);
    expect(mockedDownloadPrepared).toHaveBeenCalledWith(
      expect.anything(),
      downloadInfo,
      undefined,
      undefined,
      undefined,
    );
  });
});

describe("command dispatchers", () => {
  it("sends distinct qualified identities for two providers sharing a slash-containing id", async () => {
    const catalog = [
      model("deepseek/deepseek-v4-flash", "deepseek"),
      model("deepseek/deepseek-v4-flash", "ambient"),
    ];
    const h = await mountController({ selected: "s1", models: catalog });
    for (const selected of catalog) {
      await act(async () => current(h).setModel(modelReference(selected)));
    }
    expect(h.request.mock.calls.map(([command]) => command.modelId)).toEqual([
      "deepseek/deepseek/deepseek-v4-flash",
      "ambient/deepseek/deepseek-v4-flash",
    ]);
    expect(h.request.mock.calls.map(([command]) => command.providerId)).toEqual(["deepseek", "ambient"]);
  });

  it("abort is a no-op without a session", async () => {
    const h = await mountController({});
    await act(async () => {
      await current(h).abort();
    });
    expect(h.request).not.toHaveBeenCalled();
  });

  it("abort rejects instead of falsely acknowledging when the client is disconnected", async () => {
    const h = await mountController({ client: null, selected: "s1" });
    await expect(current(h).abort()).rejects.toThrow("not_connected");
    expect(h.request).not.toHaveBeenCalled();
  });

  it("abort sends the abort command for the selected session", async () => {
    const h = await mountController({ selected: "s1" });
    await act(async () => {
      await current(h).abort();
    });
    expect(h.request).toHaveBeenCalledWith({ type: "abort", sessionId: "s1" }, "s1");
  });

  it("compactContext sends the manual compaction for the selected session", async () => {
    const request = jest.fn(async () => ({ data: { accepted: true, operationId: "cmp-1" } }));
    const h = await mountController({ selected: "s1", request });
    await expect(current(h).compactContext()).resolves.toEqual({
      sessionId: "s1",
      operationId: "cmp-1",
    });
    expect(request).toHaveBeenCalledWith({ type: "compact_context", sessionId: "s1" }, "s1");
  });

  it("compactContext never invents an operation for a missing acknowledgement", async () => {
    const request = jest.fn(async () => ({ data: { accepted: true } }));
    const h = await mountController({ selected: "s1", request });
    await expect(current(h).compactContext()).rejects.toThrow("compaction_invalid_ack");
    const disconnected = await mountController({ client: null, selected: "s1" });
    await expect(current(disconnected).compactContext()).rejects.toThrow("not_connected");
  });

  it("setModel persists the model and sends set_model when connected", async () => {
    const h = await mountController({ selected: "s1" });
    await act(async () => {
      await current(h).setModel("openai/gpt-5");
    });
    expect(mockedSaveLastModel).toHaveBeenCalledWith("openai/gpt-5");
    expect(h.request).toHaveBeenCalledWith(
      {
        type: "set_model",
        sessionId: "s1",
        modelId: "openai/gpt-5",
        providerId: "openai",
      },
      "s1",
    );
  });

  it("setModel skips the command when no session is selected", async () => {
    const h = await mountController({ selected: "" });
    await act(async () => {
      await current(h).setModel("openai/gpt-5");
    });
    expect(mockedSaveLastModel).toHaveBeenCalledWith("openai/gpt-5");
    expect(h.request).not.toHaveBeenCalled();
  });

  it("setThinkingLevel persists and sends set_thinking_level when connected", async () => {
    const h = await mountController({ selected: "s1" });
    await act(async () => {
      await current(h).setThinkingLevel("high");
    });
    expect(mockedSaveLastThinking).toHaveBeenCalledWith("high");
    expect(h.request).toHaveBeenCalledWith(
      { type: "set_thinking_level", sessionId: "s1", level: "high" },
      "s1",
    );
  });

  it("setThinkingLevel skips the command when no session is selected", async () => {
    const h = await mountController({ selected: "" });
    await act(async () => {
      await current(h).setThinkingLevel("high");
    });
    expect(mockedSaveLastThinking).toHaveBeenCalledWith("high");
    expect(h.request).not.toHaveBeenCalled();
  });

  it("setApprovalTier throws without a client", async () => {
    const h = await mountController({ client: null });
    await expect(current(h).setApprovalTier("auto")).rejects.toThrow("not_connected");
  });

  it("setApprovalTier sends the command and applies the response", async () => {
    const h = await mountController({
      request: jest.fn(async () => ({ data: { approvalTier: "manual" } })),
    });
    await act(async () => {
      await current(h).setApprovalTier("manual");
    });
    expect(h.setApprovalTierState).toHaveBeenCalledWith("manual");
  });

  it("setApprovalTier names the open session so the host updates its live policy", async () => {
    const request = jest.fn(async () => ({ data: { approvalTier: "off" } }));
    const h = await mountController({ selected: "s1", request });
    await act(async () => {
      await current(h).setApprovalTier("off");
    });
    expect(request).toHaveBeenCalledWith(
      { type: "set_approval_tier", tier: "off", sessionId: "s1" },
      "list",
    );
  });

  it("does not apply a previous desktop's approval tier to the new desktop", async () => {
    const response = deferred<{ data: { approvalTier: string } }>();
    const h = await mountController({ request: jest.fn().mockReturnValue(response.promise) });
    const pending = current(h).setApprovalTier("off");
    h.clientRef.current = null;
    response.resolve({ data: { approvalTier: "off" } });
    await pending;
    expect(h.setApprovalTierState).not.toHaveBeenCalled();
    act(() => h.renderer.unmount());
  });

  it("does not apply an old desktop's approval decision to a replacement timeline", async () => {
    const response = deferred<{ data: object }>();
    const h = await mountController({ selected: "s1", engine: fakeEngine(), request: jest.fn().mockReturnValue(response.promise) });
    const pending = current(h).decideApproval("approval", "approved");
    h.clientRef.current = null;
    const replacement = fakeEngine();
    h.syncEngineRef.current = replacement;
    response.resolve({ data: {} });
    await pending;
    expect(replacement.mutate).not.toHaveBeenCalled();
    act(() => h.renderer.unmount());
  });

  it("deleteSession closes the conversation when removal succeeds", async () => {
    const closeConversation = jest.fn();
    const h = await mountController({ closeConversation });
    await act(async () => {
      await current(h).deleteSession("s1", "thread-1");
    });
    expect(closeConversation).toHaveBeenCalled();
  });

  it("deleteSession keeps the conversation open when removal fails", async () => {
    const closeConversation = jest.fn();
    const removeSession = jest.fn(async () => false);
    const h = await mountController({ closeConversation, removeSession });
    await act(async () => {
      await current(h).deleteSession("s1", "thread-1");
    });
    expect(closeConversation).not.toHaveBeenCalled();
  });

  it("deleteWorkspace closes the conversation the deletion just removed", async () => {
    // Deleting a workspace takes every thread inside it, so a conversation the
    // user is reading can be gone with it: the open thread must not stay on a
    // session the desktop no longer serves.
    const closeConversation = jest.fn();
    const h = await mountController({ closeConversation });
    await act(async () => {
      await current(h).deleteWorkspace("w1");
    });
    expect(closeConversation).toHaveBeenCalled();
  });

  it("deleteWorkspace keeps the open conversation when the desktop refused", async () => {
    const closeConversation = jest.fn();
    const removeWorkspace = jest.fn(async () => false);
    const h = await mountController({ closeConversation, removeWorkspace });
    await act(async () => {
      await current(h).deleteWorkspace("w1");
    });
    expect(closeConversation).not.toHaveBeenCalled();
  });

  it("decideApproval is a no-op without a client or session", async () => {
    const h = await mountController({ client: null });
    await act(async () => {
      await current(h).decideApproval("a1", "approved");
    });
    expect(h.request).not.toHaveBeenCalled();
  });

  it("decideApproval sends the decision and mutates the timeline", async () => {
    const h = await mountController({ selected: "s1", engine: fakeEngine() });
    await act(async () => {
      await current(h).decideApproval("a1", "rejected");
    });
    expect(h.request).toHaveBeenCalledWith(
      { type: "approval_decision", sessionId: "s1", entryId: "a1", mode: "rejected" },
      "s1",
    );
    const engine = h.syncEngineRef.current as unknown as { mutate: jest.Mock };
    expect(engine.mutate).toHaveBeenCalledWith("s1", expect.any(Function));
  });
});

/**
 * The lean history lane drops a shell call's arguments from the page, so the
 * row fetches them by identity when the user opens it. The controller owns the
 * one-fetch-per-call cache: the list virtualizes, and a remounted row must not
 * turn a scroll into another request.
 */
describe("lean tool-argument fetch", () => {
  const argsCalls = (requestRetry: jest.Mock) =>
    requestRetry.mock.calls.filter(([command]: [{ type: string }]) =>
      command.type === "get_tool_call_args");

  it("fetches a call once and serves the cache to a remounted row", async () => {
    const requestRetry = jest.fn(async () => ({
      data: { toolCallId: "c1", name: "shell", arguments: { command: "ls -la", timeout: 30 } },
    }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveToolCallTarget("c1", "run-1")).resolves.toBe("ls -la");
    expect(argsCalls(requestRetry)).toEqual([[
      { type: "get_tool_call_args", sessionId: "session-a", runId: "run-1", toolCallId: "c1" },
      "session-a",
    ]]);
    // The row mounted, unmounted and came back: no second request.
    await expect(current(h).resolveToolCallTarget("c1", "run-1")).resolves.toBe("ls -la");
    expect(argsCalls(requestRetry)).toHaveLength(1);
    act(() => h.renderer.unmount());
  });

  it("never serves one conversation's call to another", async () => {
    const requestRetry = jest.fn(async () => ({
      data: { name: "shell", arguments: { command: "pwd" } },
    }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveToolCallTarget("c1", "run-1")).resolves.toBe("pwd");
    h.selectedRef.current = "session-b";
    requestRetry.mockResolvedValueOnce({ data: { name: "shell", arguments: { command: "whoami" } } });
    await expect(current(h).resolveToolCallTarget("c1", "run-1")).resolves.toBe("whoami");
    expect(argsCalls(requestRetry)).toHaveLength(2);
    expect(argsCalls(requestRetry)[1]![0]).toMatchObject({ sessionId: "session-b" });
    act(() => h.renderer.unmount());
  });

  it("remembers a call whose arguments yield no target instead of re-asking", async () => {
    const requestRetry = jest.fn(async () => ({
      data: { toolCallId: "c1", name: "read", arguments: null },
    }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveToolCallTarget("c1", "run-1")).resolves.toBeNull();
    await expect(current(h).resolveToolCallTarget("c1", "run-1")).resolves.toBeNull();
    expect(argsCalls(requestRetry)).toHaveLength(1);
    act(() => h.renderer.unmount());
  });

  it("rejects when the desktop has no such route, so the row can stay as it was", async () => {
    const requestRetry = jest.fn(async () => {
      throw new Error("Unsupported command: get_tool_call_args");
    });
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveToolCallTarget("c1", "run-1")).rejects.toThrow(
      "Unsupported command",
    );
    act(() => h.renderer.unmount());
  });
});

/**
 * The lean lanes send a reasoning row's boundaries and not its body, so the row
 * asks for the text when the reader opens it. The controller owns the
 * one-fetch-per-block cache — and deliberately does not use it for a reply that
 * is still streaming, whose block keeps growing.
 */
describe("on-demand reasoning fetch", () => {
  const reasoningCalls = (requestRetry: jest.Mock) =>
    requestRetry.mock.calls.filter(([command]: [{ type: string }]) =>
      command.type === "get_reasoning");

  it("fetches a settled block once and serves the cache to a remounted row", async () => {
    const requestRetry = jest.fn(async () => ({
      data: { runId: "run-1", index: 0, text: "why it broke" },
    }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveReasoning("run-1", 0)).resolves.toBe("why it broke");
    expect(reasoningCalls(requestRetry)).toEqual([[
      { type: "get_reasoning", sessionId: "session-a", runId: "run-1", offset: 0 },
      "session-a",
    ]]);
    await expect(current(h).resolveReasoning("run-1", 0)).resolves.toBe("why it broke");
    expect(reasoningCalls(requestRetry)).toHaveLength(1);
    act(() => h.renderer.unmount());
  });

  it("reads a streaming block fresh every time, because it is still growing", async () => {
    const requestRetry = jest.fn(async () => ({
      data: { runId: "run-1", index: 0, text: "half a thought" },
    }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveReasoning("run-1", 0, false)).resolves.toBe("half a thought");
    await expect(current(h).resolveReasoning("run-1", 0, false)).resolves.toBe("half a thought");
    expect(reasoningCalls(requestRetry)).toHaveLength(2);
    act(() => h.renderer.unmount());
  });

  it("keeps a miss as a miss instead of asking again", async () => {
    const requestRetry = jest.fn(async () => ({
      data: { runId: "run-1", index: 3, text: null },
    }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveReasoning("run-1", 3)).resolves.toBeNull();
    await expect(current(h).resolveReasoning("run-1", 3)).resolves.toBeNull();
    expect(reasoningCalls(requestRetry)).toHaveLength(1);
    act(() => h.renderer.unmount());
  });

  it("never serves one conversation's block to another", async () => {
    const requestRetry = jest.fn(async () => ({
      data: { runId: "run-1", index: 0, text: "session a thought" },
    }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveReasoning("run-1", 0)).resolves.toBe("session a thought");
    h.selectedRef.current = "session-b";
    requestRetry.mockResolvedValueOnce({
      data: { runId: "run-1", index: 0, text: "session b thought" },
    });
    await expect(current(h).resolveReasoning("run-1", 0)).resolves.toBe("session b thought");
    expect(reasoningCalls(requestRetry)).toHaveLength(2);
    act(() => h.renderer.unmount());
  });

  it("rejects when the desktop has no such route, so the row can say so", async () => {
    const requestRetry = jest.fn(async () => {
      throw new Error("Unsupported command: get_reasoning");
    });
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveReasoning("run-1", 0)).rejects.toThrow("Unsupported command");
    act(() => h.renderer.unmount());
  });
});


/**
 * A fusion chart's step body is read on demand, like a lean tool row's
 * arguments: the row names a step and an offset, and the controller turns the
 * answered entry into the JSON string the viewer parses. The reply is a JSON
 * document, not a text field, so a failure has to surface as an error the row
 * can show rather than as `"null"` painted on the page.
 */
describe("fusion step body read", () => {
  it("answers with the entry the desktop returned, as JSON", async () => {
    const requestRetry = jest.fn(async () => ({
      success: true,
      data: { summary: "把两步并成一步", steps: [{ id: "s1", title: "重画森林图" }] },
    }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveToolCallTarget("c1", "run-1", { stepId: "s1", offset: 0 }))
      .resolves.toBe(JSON.stringify({ summary: "把两步并成一步", steps: [{ id: "s1", title: "重画森林图" }] }));
    expect(requestRetry).toHaveBeenCalledWith(
      { type: "get_fusion", sessionId: "session-a", runId: "run-1", toolCallId: "c1", entryId: "s1", offset: 0 },
      "session-a",
    );
    act(() => h.renderer.unmount());
  });

  it("rejects with the desktop's error so the row says why it is empty", async () => {
    const requestRetry = jest.fn(async () => ({ success: false, error: "fusion_step_missing" }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveToolCallTarget("c1", "run-1", { stepId: "s9" }))
      .rejects.toThrow("fusion_step_missing");
    act(() => h.renderer.unmount());
  });

  it("falls back to its own message when the desktop gives none", async () => {
    const requestRetry = jest.fn(async () => ({ success: false }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).resolveToolCallTarget("c1", "run-1", { stepId: "s9" }))
      .rejects.toThrow("fusion_read_failed");
    act(() => h.renderer.unmount());
  });
});

/**
 * The commit sheet's two reads. They are plain pages, not a live lane, so a
 * failure is the sheet's to show — and a page that returns after the reader
 * switched conversations must not answer the one now on screen.
 */
describe("commit sheet reads", () => {
  it("forwards the cursor and hands back the page", async () => {
    const page = { isRepo: true, path: "/repo", commits: [], truncated: false };
    const requestRetry = jest.fn(async () => ({ data: page }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).listGitCommits("at:5")).resolves.toBe(page);
    expect(requestRetry).toHaveBeenCalledWith(
      { type: "list_git_commits", sessionId: "session-a", cursor: "at:5", chunkedRead: true },
      "session-a",
    );
    act(() => h.renderer.unmount());
  });

  it("reads the first page when the sheet opens without a cursor", async () => {
    const requestRetry = jest.fn(async () => ({ data: { isRepo: true, path: "/repo", commits: [] } }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await current(h).listGitCommits();
    expect(requestRetry).toHaveBeenCalledWith(
      expect.objectContaining({ type: "list_git_commits", cursor: "" }),
      "session-a",
    );
    act(() => h.renderer.unmount());
  });

  it("refuses to read a history with no conversation open", async () => {
    const h = await mountController({ selected: "" });
    await expect(current(h).listGitCommits()).rejects.toThrow("git_no_session");
    await expect(current(h).getGitCommit("4c1a7e2")).rejects.toThrow("git_no_session");
    act(() => h.renderer.unmount());
  });

  it("returns one commit's patch with its refs", async () => {
    const detail = { short: "4c1a7e2", patch: " x | 1 +\n", truncated: false, refs: { branches: [], remotes: [], tags: [], head: false } };
    const requestRetry = jest.fn(async () => ({ data: detail }));
    const h = await mountController({ selected: "session-a", requestRetry });
    await expect(current(h).getGitCommit("4c1a7e2")).resolves.toBe(detail);
    expect(requestRetry).toHaveBeenCalledWith(
      { type: "get_git_commit", sessionId: "session-a", gitRef: "4c1a7e2" },
      "session-a",
    );
    act(() => h.renderer.unmount());
  });

  it("drops a patch that arrives after the reader left the conversation", async () => {
    let settle: (value: unknown) => void = () => {};
    const requestRetry = jest.fn(() => new Promise((resolve) => { settle = resolve; }));
    const h = await mountController({ selected: "session-a", requestRetry });
    // The rejection is expected: attach its handler before the reply lands, or
    // the act() below sees it as unhandled.
    const pending = current(h).getGitCommit("4c1a7e2").catch((error: Error) => error);
    h.selectedRef.current = "session-b";
    await act(async () => { settle({ data: { short: "4c1a7e2", patch: "", truncated: false } }); });
    expect(((await pending) as Error).message).toBe("stale_sync_lane");
    act(() => h.renderer.unmount());
  });
});

/**
 * Stop-and-archive acts on a list row, so the command names its session rather
 * than the selected one. Nothing to stop is not an error: the button stays
 * pressable while a run is ending.
 */
describe("stopping another conversation's run", () => {
  it("names the row's session instead of the selected one", async () => {
    const h = await mountController({ selected: "session-a" });
    await current(h).abortSession("session-b");
    expect(h.request).toHaveBeenCalledWith({ type: "abort", sessionId: "session-b" }, "session-b");
    act(() => h.renderer.unmount());
  });

  it("sends nothing for an empty session id", async () => {
    const h = await mountController({ selected: "session-a" });
    await current(h).abortSession("   ");
    expect(h.request).not.toHaveBeenCalled();
    act(() => h.renderer.unmount());
  });

  it("reports a disconnected desktop rather than silently doing nothing", async () => {
    const h = await mountController({ selected: "session-a", client: null });
    await expect(current(h).abortSession("session-b")).rejects.toThrow("not_connected");
    act(() => h.renderer.unmount());
  });
});
