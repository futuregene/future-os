import type { StoredRun, StoredRunEvent } from "../../../integrations/storage/threadStore";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetRunProjection } from "../threadRunProjection";
import { loadThreadHistory } from "./loadThreadHistory";

const storage = vi.hoisted(() => ({
  getRun: vi.fn(),
  getSessionEntriesPage: vi.fn(),
  listRuns: vi.fn(),
  listRunEvents: vi.fn(),
  listRunEventsSince: vi.fn(),
  listRunEventsBulk: vi.fn(),
  storedTimeToIso: (value: number) => new Date(value).toISOString(),
}));
vi.mock("../../../integrations/storage/threadStore", () => storage);

const THREAD = "T1";
const T0 = Date.parse("2026-06-01T00:00:00Z");

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, reject, resolve };
}

function run(id: string, status: StoredRun["status"], patch: Partial<StoredRun> = {}): StoredRun {
  return {
    createdAt: T0,
    id,
    startedAt: T0,
    status,
    threadId: THREAD,
    updatedAt: T0,
    ...patch,
  };
}

function textEvent(runId: string, text: string, sequence = 0): StoredRunEvent {
  return {
    createdAt: T0 + sequence,
    eventType: "text_chunk",
    id: `${runId}_e${sequence}`,
    payload: JSON.stringify({ text }),
    runId,
    sequence,
  };
}

function userPage(text = "question") {
  return {
    entries: [{
      blocks: [{ kind: "text", text }],
      createdAtMs: T0,
      id: "u1",
      kind: "user",
      role: "user",
    }],
    hasMore: false,
    nextOffset: 0,
  };
}

const resetIds = ["R-active", "R-finished", "R-range", "R-stale", "R-late", "R-late-tail", "R-abort", "R-empty"];
beforeEach(() => {
  vi.clearAllMocks();
  storage.getRun.mockResolvedValue(null);
  storage.getSessionEntriesPage.mockResolvedValue(userPage());
  storage.listRuns.mockResolvedValue([]);
  storage.listRunEvents.mockResolvedValue([]);
  storage.listRunEventsSince.mockResolvedValue([]);
  storage.listRunEventsBulk.mockResolvedValue([]);
});

afterEach(() => {
  for (const id of resetIds)
    resetRunProjection(id);
});

describe("loadThreadHistory folded page", () => {
  it("keeps the lightweight answer, order and process fold metadata", async () => {
    const fold = { startOrdinal: 0, endOrdinal: 4, toolCalls: 2, thinking: 1, hasProcess: true };
    storage.getSessionEntriesPage.mockResolvedValueOnce({
      entries: [
        {
          blocks: [{ kind: "text", text: "question" }],
          createdAtMs: T0,
          id: "u1",
          kind: "user",
          role: "user",
        },
        {
          blocks: [{ kind: "text", text: "final answer" }],
          createdAtMs: T0 + 1000,
          id: "a1",
          kind: "assistant",
          metadata: { historyFold: fold },
          role: "assistant",
        },
      ],
      endOffset: 4,
      folded: true,
      hasMore: true,
      nextOffset: 0,
      total: 8,
    });

    const result = await loadThreadHistory(THREAD);

    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages).toHaveLength(2);
    expect(result.messages[0]).toMatchObject({ content: "question", role: "user" });
    expect(result.messages[1]).toMatchObject({
      content: "final answer",
      historyFold: fold,
      role: "assistant",
      status: "complete",
    });
    expect(result.hasMore).toBe(true);
    expect(result.nextOffset).toBe(0);
  });
});

describe("loadThreadHistory early run read", () => {
  it("reads the active run in parallel with the page and overlays its preview", async () => {
    const runId = "R-active";
    const running = run(runId, "running");
    const early = deferred<StoredRun | null>();
    const page = deferred<ReturnType<typeof userPage>>();
    const events = deferred<StoredRunEvent[]>();
    const tail = deferred<StoredRun | null>();
    storage.getRun.mockImplementationOnce(() => early.promise).mockImplementationOnce(() => tail.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);
    storage.listRunEventsSince.mockReturnValueOnce(events.promise);

    const loading = loadThreadHistory(THREAD, runId, T0);
    // Both reads are dispatched before either settles: the page time boundary
    // is not known yet, but the known run id can already be looked up.
    expect(storage.getRun).toHaveBeenCalledWith(runId);
    expect(storage.getSessionEntriesPage).toHaveBeenCalledTimes(1);

    early.resolve(running);
    await Promise.resolve();
    await Promise.resolve();
    page.resolve(userPage());
    await vi.waitFor(() => expect(storage.listRunEventsSince).toHaveBeenCalledWith(runId, -1));
    // The preview is already in flight while the authoritative end check is
    // still pending, giving the early hint a net latency benefit.
    expect(storage.getRun).toHaveBeenCalledTimes(2);

    events.resolve([textEvent(runId, "live partial")]);
    tail.resolve(running);
    const result = await loading;

    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    const assistants = result.messages.filter(message => message.role === "assistant");
    expect(assistants).toHaveLength(1);
    expect(assistants[0]).toMatchObject({
      content: "live partial",
      runId,
      status: "streaming",
    });
  });

  it("skips the end recheck and preview when the early read already proves a terminal run", async () => {
    const runId = "R-finished";
    const finished = run(runId, "completed", { endedAt: T0 + 500, updatedAt: T0 + 500 });
    const page = deferred<ReturnType<typeof userPage>>();
    storage.getRun.mockResolvedValueOnce(finished);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);

    const loading = loadThreadHistory(THREAD, runId, T0);
    await Promise.resolve();
    await Promise.resolve();
    page.resolve(userPage());
    const result = await loading;

    expect(storage.getRun).toHaveBeenCalledTimes(1);
    expect(storage.listRunEventsSince).not.toHaveBeenCalled();
    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages.some(message => message.role === "assistant")).toBe(false);
  });

  it("prefers a newer terminal run from the range records over the early active hint", async () => {
    const runId = "R-range";
    const early = deferred<StoredRun | null>();
    const page = deferred<ReturnType<typeof userPage>>();
    const cancelled = run(runId, "cancelled", { endedAt: T0 + 900, updatedAt: T0 + 900 });
    storage.getRun.mockImplementationOnce(() => early.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);
    storage.listRuns.mockResolvedValueOnce([cancelled]);

    const loading = loadThreadHistory(THREAD, runId, T0);
    early.resolve(run(runId, "running"));
    await Promise.resolve();
    await Promise.resolve();
    page.resolve(userPage());
    const result = await loading;

    // Terminal proof came from the range records, so no end recheck and no
    // speculative preview were needed.
    expect(storage.getRun).toHaveBeenCalledTimes(1);
    expect(storage.listRunEventsSince).not.toHaveBeenCalled();
    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages.map(message => message.role)).toEqual(["user"]);
  });

  it("rejects a load whose source was switched before the authoritative check", async () => {
    const runId = "R-stale";
    const running = run(runId, "running");
    const early = deferred<StoredRun | null>();
    const page = deferred<ReturnType<typeof userPage>>();
    const tail = deferred<StoredRun | null>();
    let current = true;
    storage.getRun.mockImplementationOnce(() => early.promise).mockImplementationOnce(() => tail.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);

    const loading = loadThreadHistory(THREAD, runId, T0, null, undefined, () => current);
    early.resolve(running);
    await Promise.resolve();
    await Promise.resolve();
    page.resolve(userPage());
    await vi.waitFor(() => expect(storage.getRun).toHaveBeenCalledTimes(2));
    current = false;
    tail.resolve(running);
    const result = await loading;

    expect(result).toEqual({ status: "failed", error: "stale_history_transfer" });
  });

  it("ignores a late early response after a terminal range record has committed", async () => {
    const runId = "R-late";
    const early = deferred<StoredRun | null>();
    const page = deferred<ReturnType<typeof userPage>>();
    const finished = run(runId, "completed", { endedAt: T0 + 800, updatedAt: T0 + 800 });
    storage.getRun.mockImplementationOnce(() => early.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);
    storage.listRuns.mockResolvedValueOnce([finished]);

    const loading = loadThreadHistory(THREAD, runId, T0);
    page.resolve(userPage());
    const result = await loading;
    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages.map(message => message.role)).toEqual(["user"]);

    // The stale hint arrives long after the commit: neither resurrects the run
    // nor starts a background preview.
    early.resolve(run(runId, "running"));
    await Promise.resolve();
    await Promise.resolve();
    expect(storage.listRunEventsSince).not.toHaveBeenCalled();
    expect(result.messages.map(message => message.role)).toEqual(["user"]);
  });

  it("does not let a late active hint override an authoritative terminal end check", async () => {
    const runId = "R-late-tail";
    const early = deferred<StoredRun | null>();
    const page = deferred<ReturnType<typeof userPage>>();
    const tail = deferred<StoredRun | null>();
    storage.getRun.mockImplementationOnce(() => early.promise).mockImplementationOnce(() => tail.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);

    const loading = loadThreadHistory(THREAD, runId, T0);
    page.resolve(userPage());
    await vi.waitFor(() => expect(storage.getRun).toHaveBeenCalledTimes(2));
    tail.resolve(run(runId, "failed", { endedAt: T0 + 700, errorMessage: "boom", updatedAt: T0 + 700 }));
    const result = await loading;

    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    expect(result.messages.some(message => message.role === "assistant" && message.status === "streaming")).toBe(false);
    early.resolve(run(runId, "running"));
    await Promise.resolve();
    await Promise.resolve();
    expect(result.messages.some(message => message.status === "streaming")).toBe(false);
    expect(storage.listRunEventsSince).not.toHaveBeenCalled();
  });

  it("recovers an aborted turn and discards the speculative preview when the run terminated meanwhile", async () => {
    const runId = "R-abort";
    const early = deferred<StoredRun | null>();
    const page = deferred<{
      entries: Array<Record<string, unknown>>;
      hasMore: boolean;
      nextOffset: number;
    }>();
    const bulk = deferred<Array<[string, StoredRunEvent[]]>>();
    const preview = deferred<StoredRunEvent[]>();
    const tail = deferred<StoredRun | null>();
    const cancelled = run(runId, "cancelled", { endedAt: T0 + 600, updatedAt: T0 + 600 });
    storage.getRun.mockImplementationOnce(() => early.promise).mockImplementationOnce(() => tail.promise);
    storage.getSessionEntriesPage.mockReturnValueOnce(page.promise);
    storage.listRunEventsBulk.mockReturnValueOnce(bulk.promise);
    storage.listRunEventsSince.mockReturnValueOnce(preview.promise);

    const loading = loadThreadHistory(THREAD, runId, T0);
    early.resolve(run(runId, "running"));
    await Promise.resolve();
    await Promise.resolve();
    page.resolve({
      entries: [{
        blocks: [{ kind: "text", text: "question" }],
        createdAtMs: T0,
        id: "u1",
        kind: "user",
        role: "user",
        run: { status: "cancelled" },
        runId,
      }],
      hasMore: false,
      nextOffset: 0,
    });
    await vi.waitFor(() => expect(storage.listRunEventsBulk).toHaveBeenCalledWith([runId]));
    expect(storage.listRunEventsSince).toHaveBeenCalledWith(runId, -1);
    bulk.resolve([[runId, [textEvent(runId, "half answer")]]]);
    tail.resolve(cancelled);
    const result = await loading;

    expect(result.status).toBe("loaded");
    if (result.status !== "loaded")
      return;
    const assistant = result.messages.find(message => message.role === "assistant");
    expect(assistant).toMatchObject({
      content: "half answer",
      runId,
      status: "complete",
      stopped: true,
    });
    expect(result.messages.some(message => message.status === "streaming")).toBe(false);
  });

  it("keeps returning an empty page when there is no history to merge", async () => {
    const runId = "R-empty";
    storage.getSessionEntriesPage.mockResolvedValueOnce({ entries: [], hasMore: false, nextOffset: 0 });
    storage.getRun.mockResolvedValueOnce(run(runId, "running"));

    const result = await loadThreadHistory(THREAD, runId, T0);
    expect(result).toEqual({
      status: "loaded",
      messages: [],
      hasMore: false,
      nextOffset: 0,
      truncated: false,
    });
    expect(storage.listRunEventsSince).not.toHaveBeenCalled();
  });
});
