import { createElement, type MutableRefObject } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { useSessionCatalog } from "../useSessionCatalog";
import { mergeSessions } from "../mergeSessions";
import type { RemoteClient } from "../client";
import type { RemoteSession } from "../types";

type Catalog = ReturnType<typeof useSessionCatalog>;

function session(id: string, status?: string): RemoteSession {
  return {
    sessionId: id,
    threadId: `thread-${id}`,
    title: `Title ${id}`,
    streaming: false,
    status,
  };
}

describe("useSessionCatalog", () => {
  let clientRef: { current: RemoteClient | null };
  let selectedRef: { current: string };
  let request: jest.Mock;
  let onFinished: jest.Mock;
  let result: { current: Catalog };
  let renderer: ReactTestRenderer | null;
  let consoleError: jest.SpyInstance;

  function TestComponent(): null {
    result.current = useSessionCatalog(
      clientRef as MutableRefObject<RemoteClient | null>,
      selectedRef as MutableRefObject<string>,
      onFinished,
    );
    return null;
  }

  function render(): void {
    act(() => {
      renderer = create(createElement(TestComponent));
    });
  }

  beforeEach(() => {
    consoleError = jest.spyOn(console, "error");
    request = jest.fn();
    onFinished = jest.fn();
    clientRef = {
      current: { request, requestRetry: request } as unknown as RemoteClient,
    };
    selectedRef = { current: "s1" };
    result = { current: undefined as unknown as Catalog };
    renderer = null;
  });

  afterEach(() => {
    if (renderer) {
      act(() => renderer!.unmount());
      renderer = null;
    }
    try { expect(consoleError).not.toHaveBeenCalled(); }
    finally { consoleError.mockRestore(); }
  });

  test("100 concurrent refreshes share one request and one trailing freshness read", async () => {
    let finish!: (value: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
      .mockResolvedValueOnce({ data: { sessions: [session("latest")] } });
    render();
    let pending!: Promise<void>[];
    act(() => { pending = Array.from({ length: 100 }, () => result.current.refreshSessions()); });
    expect(request).toHaveBeenCalledTimes(1);
    expect(new Set(pending).size).toBe(1);
    await act(async () => { finish({ data: { sessions: [session("older")] } }); await Promise.all(pending); });
    expect(request).toHaveBeenCalledTimes(2);
    expect(result.current.sessions.map(item => item.sessionId)).toEqual(["latest"]);
  });

  /**
   * The slow self-heal read must not undo a name this phone just set.
   *
   * Both halves matter and they pull in opposite directions: the read may not
   * clobber an overlay the desktop has not confirmed (a rename in flight), and a
   * change the desktop *has* made must still arrive. `keepOptimistic` is what
   * separates them — it is the same override path, entered from the client's own
   * clock instead of from the acknowledgement.
   */
  test("a self-heal read keeps a title this phone set and the desktop has not confirmed", async () => {
    request.mockImplementation((command: { type: string }) =>
      command.type === "list_sessions"
        ? Promise.resolve({ data: { sessions: [session("s1")] } })
        : Promise.resolve({ data: {} }),
    );
    render();
    await act(async () => {
      await result.current.refreshSessions();
    });
    expect(result.current.sessions[0]?.title).toBe("Title s1");

    // The rename's own trailing read fails (a connection lost right after), so
    // the overlay is what the phone is showing.
    request.mockImplementation((command: { type: string }) => {
      if (command.type === "list_sessions") return Promise.reject(new Error("offline"));
      return Promise.resolve({ data: {} });
    });
    await act(async () => {
      await result.current.rename("s1", "本地改的名字");
    });
    expect(result.current.sessions.find(item => item.sessionId === "s1")?.title).toBe("本地改的名字");

    // The self-heal read now answers with the desktop's older copy.
    request.mockImplementation((command: { type: string }) =>
      command.type === "list_sessions"
        ? Promise.resolve({ data: { sessions: [session("s1")] } })
        : Promise.resolve({ data: {} }),
    );
    await act(async () => {
      await result.current.refreshSessions({ keepOptimistic: true });
    });
    expect(result.current.sessions.find(item => item.sessionId === "s1")?.title).toBe("本地改的名字");
  });

  test("a self-heal read shows a rename the desktop did make", async () => {
    request.mockImplementation((command: { type: string }) =>
      command.type === "list_sessions"
        ? Promise.resolve({ data: { sessions: [session("s1")] } })
        : Promise.resolve({ data: {} }),
    );
    render();
    await act(async () => {
      await result.current.refreshSessions({ keepOptimistic: true });
    });
    expect(result.current.sessions[0]?.title).toBe("Title s1");

    request.mockImplementation((command: { type: string }) =>
      command.type === "list_sessions"
        ? Promise.resolve({
            data: { sessions: [{ ...session("s1"), title: "桌面改的名字" }] },
          })
        : Promise.resolve({ data: {} }),
    );
    await act(async () => {
      await result.current.refreshSessions({ keepOptimistic: true });
    });
    expect(result.current.sessions[0]?.title).toBe("桌面改的名字");
  });

  test("a replaced client starts a fresh refresh without waiting for the old flight", async () => {
    let finish!: (value: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    render();
    let old!: Promise<void>;
    act(() => { old = result.current.refreshSessions(); });
    const nextRequest = jest.fn().mockResolvedValue({ data: { sessions: [session("new")] } });
    clientRef.current = { requestRetry: nextRequest } as unknown as RemoteClient;
    await act(async () => { await result.current.refreshSessions(); });
    await act(async () => { finish({ data: { sessions: [session("old")] } }); await old; });
    expect(result.current.sessions.map(item => item.sessionId)).toEqual(["new"]);
  });

  test("late pull cannot overwrite a more recent pushed sessions snapshot", async () => {
    render();
    let resolve!: (value: unknown) => void;
    request.mockReturnValueOnce(
      new Promise((done) => {
        resolve = done;
      }),
    );
    let pulling!: Promise<void>;
    act(() => { pulling = result.current.refreshSessions(); });
    act(() => void result.current.applySessionSnapshot([session("new")]));
    await act(async () => {
      resolve({ data: { sessions: [session("old")] } });
      await pulling;
    });
    expect(result.current.sessions.map((item) => item.sessionId)).toEqual(["new"]);
  });

  test("forgetting a taken-over catalogue keeps the epoch so the next snapshot is not rejected", () => {
    render();
    act(() => result.current.setCatalogEpoch("E"));
    let applied = false;
    act(() => {
      applied = result.current.applySessionSnapshot(
        [session("s1"), session("s2")],
        { epoch: "E", revision: 4 },
      ) === true;
    });
    expect(applied).toBe(true);
    act(() => result.current.setUnreadSessions(new Set(["s1"])));
    act(() => result.current.setTitleOverrides({ s1: "Mine" }));

    act(() => result.current.forgetCatalogue());

    expect(result.current.sessions).toEqual([]);
    expect(result.current.unreadSessions.size).toBe(0);
    expect(result.current.titleOverrides).toEqual({});
    expect(result.current.catalogSync.sessions).toBe("idle");

    // A host whose catalogue did not move while it withheld it re-sends the
    // revision this client already applied. A gate left holding that revision
    // would refuse it as a duplicate for as long as nothing changed, and the
    // list would stay empty after control returned.
    let reapplied = false;
    act(() => {
      reapplied = result.current.applySessionSnapshot(
        [session("s1")],
        { epoch: "E", revision: 4 },
      ) === true;
    });
    expect(reapplied).toBe(true);
    expect(result.current.sessions.map((item) => item.sessionId)).toEqual(["s1"]);
  });

  test("reset fences outstanding directory and settings requests", async () => {
    render();
    let resolve!: (value: unknown) => void;
    request.mockReturnValue(
      new Promise((done) => {
        resolve = done;
      }),
    );
    let pulling!: Promise<void[]>;
    act(() => {
      pulling = Promise.all([
        result.current.refreshSessions(),
        result.current.refreshWorkspaces(),
        result.current.refreshSettings(),
      ]);
    });
    act(() => result.current.reset());
    await act(async () => {
      resolve({
        data: {
          sessions: [session("old")],
          workspaces: [{ id: "old" }],
          approvalTier: "manual",
          sandboxAvailable: true,
        },
      });
      await pulling;
    });
    expect(result.current.sessions).toEqual([]);
    expect(result.current.workspaces).toEqual([]);
    expect(result.current.approvalTier).toBe("off");
    expect(result.current.sandboxAvailable).toBe(false);
  });

  test("late delete completion cannot close or remove a new pairing's conversation", async () => {
    render();
    let resolve!: (value: unknown) => void;
    request.mockReturnValueOnce(
      new Promise((done) => {
        resolve = done;
      }),
    );
    const deleting = result.current.deleteSession("s1", "thread-s1");
    act(() => {
      result.current.reset();
      result.current.applySessionSnapshot([session("s1")]);
    });
    let close = true;
    await act(async () => {
      resolve({ data: {} });
      close = await deleting;
    });
    expect(close).toBe(false);
    expect(result.current.sessions.map((item) => item.sessionId)).toEqual(["s1"]);
  });

  test("completion callbacks include the open session, deduplicate snapshots, and skip initial history/cancellation", () => {
    render();
    act(() => { result.current.applySessionSnapshot([session("s1", "completed")]); });
    expect(onFinished).not.toHaveBeenCalled();
    act(() => { result.current.applySessionSnapshot([session("s1", "running")]); });
    act(() => { result.current.applySessionSnapshot([session("s1", "completed")]); });
    act(() => { result.current.applySessionSnapshot([session("s1", "completed")]); });
    expect(onFinished).toHaveBeenCalledTimes(1);
    expect(onFinished).toHaveBeenCalledWith(expect.objectContaining({ sessionId: "s1", status: "completed" }));
    expect(result.current.unreadSessions.size).toBe(0);
    act(() => { result.current.applySessionSnapshot([session("s1", "running")]); });
    act(() => { result.current.applySessionSnapshot([session("s1", "cancelled")]); });
    expect(onFinished).toHaveBeenCalledTimes(1);
    act(() => { result.current.reset(); result.current.applySessionSnapshot([session("s1", "failed")]); });
    expect(onFinished).toHaveBeenCalledTimes(1);
  });

  test("live completion covers fast runs and deduplicates the later snapshot and repeated terminal event", () => {
    render();
    const event = { type: "agent_end", data: "{}", runId: "r1", idx: 2 };
    act(() => { result.current.observeRunEvent({ ...event, type: "agent_start" }, "s1"); });
    act(() => { result.current.observeRunEvent(event, "s1"); });
    expect(onFinished).toHaveBeenCalledTimes(1);
    act(() => {
      result.current.applySessionSnapshot([session("s1", "running")]);
      result.current.applySessionSnapshot([session("s1", "completed")]);
      result.current.observeRunEvent(event, "s1");
    });
    expect(onFinished).toHaveBeenCalledTimes(1);
    act(() => { result.current.observeRunEvent({ ...event, runId: "r2", data: '{"state":"cancelled"}' }, "s1"); });
    expect(onFinished).toHaveBeenCalledTimes(1);
  });

  test("a snapshot arriving before the live terminal only reminds once; the next run still reminds", () => {
    render();
    const event = { type: "agent_start", data: "{}", runId: "r1" };
    act(() => {
      result.current.observeRunEvent(event, "s1");
      result.current.applySessionSnapshot([session("s1", "running")]);
      result.current.applySessionSnapshot([session("s1", "failed")]);
      result.current.observeRunEvent({ ...event, type: "agent_end", data: '{"state":"failed"}' }, "s1");
    });
    expect(onFinished).toHaveBeenCalledTimes(1);
    act(() => {
      result.current.applySessionSnapshot([session("s1", "running")]);
      result.current.applySessionSnapshot([session("s1", "completed")]);
    });
    expect(onFinished).toHaveBeenCalledTimes(2);
  });

  test.each(['{"state":"error"}', '{"state":"incomplete"}', '{"error":"failed to spawn"}', '{"reason":"incomplete"}'])("live failure payload %s is never announced as success", data => {
    render();
    act(() => { result.current.observeRunEvent({ type: "agent_end", data, runId: "r1" }, "s1"); });
    expect(onFinished).toHaveBeenCalledWith(expect.objectContaining({ status: "failed" }));
  });

  test("streaming-only running state is detected and reset prevents cross-desktop history alerts", () => {
    render();
    act(() => { result.current.applySessionSnapshot([{ ...session("s1"), streaming: true }]); });
    act(() => { result.current.applySessionSnapshot([session("s1", "completed")]); });
    expect(onFinished).toHaveBeenCalledTimes(1);
    act(() => {
      result.current.observeRunEvent({ type: "agent_end", data: "{}", runId: "r1" }, "s1");
      result.current.reset();
      result.current.applySessionSnapshot([session("s1", "completed")]);
    });
    const count = onFinished.mock.calls.length;
    act(() => { result.current.observeRunEvent({ type: "agent_end", data: "{}", runId: "r1" }, "s1"); });
    expect(onFinished).toHaveBeenCalledTimes(count + 1);
  });

  test("a confirming push retires a title overlay so later Desktop renames are visible", () => {
    render();
    act(() => {
      result.current.setCatalogEpoch("epoch");
      result.current.applySessionSnapshot([session("s1")], { epoch: "epoch", revision: 1 });
      result.current.setTitleOverrides({ s1: "Phone name" });
      result.current.applySessionSnapshot([{ ...session("s1"), title: "Phone name" }], { epoch: "epoch", revision: 2 });
    });
    expect(result.current.titleOverrides).toEqual({});
    act(() => { result.current.applySessionSnapshot([{ ...session("s1"), title: "Desktop name" }], { epoch: "epoch", revision: 3 }); });
    expect(result.current.sessions[0]?.title).toBe("Desktop name");
  });

  test.each([1, 2])("a fresh read retires overlays even when confirmation was missed (revision %s)", async revision => {
    render();
    act(() => {
      result.current.setCatalogEpoch("epoch");
      result.current.applySessionSnapshot([session("s1")], { epoch: "epoch", revision: 1 });
      result.current.setTitleOverrides({ s1: "Phone name" });
    });
    request.mockResolvedValue({ data: { sessions: [session("s1")], version: { epoch: "epoch", revision } } });
    await act(async () => { await result.current.refreshSessions(); });
    expect(result.current.titleOverrides).toEqual({});
    expect(result.current.sessions[0]?.title).toBe("Title s1");
  });

  test("a pre-rename read cannot retire the new overlay; the trailing post-ack read can", async () => {
    render();
    act(() => {
      result.current.setCatalogEpoch("epoch");
      result.current.applySessionSnapshot([session("s1")], { epoch: "epoch", revision: 1 });
    });
    let oldReply!: (value: unknown) => void;
    let newReply!: (value: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { oldReply = resolve; }))
      .mockResolvedValueOnce({ data: {} })
      .mockReturnValueOnce(new Promise(resolve => { newReply = resolve; }));
    let pending!: Promise<void>;
    act(() => { pending = result.current.refreshSessions(); });
    await act(async () => { await result.current.rename("s1", "Phone name"); });
    await act(async () => {
      oldReply({ data: { sessions: [session("s1")], version: { epoch: "epoch", revision: 2 } } });
      for (let i = 0; i < 10; i++) await Promise.resolve();
    });
    expect(result.current.titleOverrides.s1).toBe("Phone name");
    expect(result.current.sessions[0]?.title).toBe("Phone name");
    await act(async () => {
      newReply({ data: { sessions: [{ ...session("s1"), title: "Desktop newer" }], version: { epoch: "epoch", revision: 3 } } });
      await pending;
    });
    expect(result.current.titleOverrides).toEqual({});
    expect(result.current.sessions[0]?.title).toBe("Desktop newer");
  });

  /**
   * The catalog activity packet exists so a streaming run's ordering change
   * costs a few dozen bytes instead of re-sending every conversation the desktop
   * owns, about once a second. These tests are the client half of that contract:
   * the row moves, nothing else does, and the packet cannot invent or resurrect
   * a row.
   */
  describe("catalog activity packets", () => {
    function catalog(...ids: string[]): RemoteSession[] {
      return ids.map(id => ({ ...session(id), lastMessageAt: 1_000 }));
    }

    test("a packet moves the row's ordering timestamp and leaves every other field alone", () => {
      render();
      act(() => {
        result.current.setCatalogEpoch("epoch");
        result.current.applySessionSnapshot(catalog("s1", "s2"), { epoch: "epoch", revision: 1 });
      });
      expect(result.current.sessions.map(item => item.lastMessageAt)).toEqual([1_000, 1_000]);

      act(() => {
        result.current.applySessionActivity(
          [{ sessionId: "s2", lastMessageAt: 9_000 }],
          { epoch: "epoch", revision: 2 },
        );
      });

      expect(result.current.sessions.map(item => item.lastMessageAt)).toEqual([1_000, 9_000]);
      // Identity, title and status are not the packet's business: it carries one
      // value per moved row and must not disturb what the snapshot set.
      expect(result.current.sessions.map(item => item.sessionId)).toEqual(["s1", "s2"]);
      expect(result.current.sessions.map(item => item.title)).toEqual(["Title s1", "Title s2"]);
      expect(result.current.unreadSessions.size).toBe(0);
      expect(onFinished).not.toHaveBeenCalled();
    });

    test("the merged list re-orders from the patched value", () => {
      render();
      act(() => {
        result.current.setCatalogEpoch("epoch");
        result.current.applySessionSnapshot(catalog("older", "newer"), { epoch: "epoch", revision: 1 });
      });
      act(() => {
        result.current.applySessionActivity(
          [{ sessionId: "older", lastMessageAt: 9_000 }],
          { epoch: "epoch", revision: 2 },
        );
      });
      // What the packet is for: the conversation that just spoke leads the list.
      const merged = mergeSessions(
        [{ desktopId: "d1", label: "d1", status: "connected", sessions: result.current.sessions }],
        { kind: "all" },
      );
      expect(merged.map(row => row.session.sessionId)).toEqual(["older", "newer"]);
    });

    test("a packet cannot add a row the catalogue has never seen", () => {
      render();
      act(() => {
        result.current.setCatalogEpoch("epoch");
        result.current.applySessionSnapshot(catalog("s1"), { epoch: "epoch", revision: 1 });
      });
      act(() => {
        result.current.applySessionActivity(
          [
            { sessionId: "s1", lastMessageAt: 2_000 },
            { sessionId: "just-created", lastMessageAt: 2_000 },
          ],
          { epoch: "epoch", revision: 2 },
        );
      });
      // A row with no title, mode or workspace cannot be drawn; the host's own
      // structural push is what announces it.
      expect(result.current.sessions.map(item => item.sessionId)).toEqual(["s1"]);
      expect(result.current.sessions[0]?.lastMessageAt).toBe(2_000);
    });

    test("a repeated or older packet is refused by the version gate", () => {
      render();
      act(() => {
        result.current.setCatalogEpoch("epoch");
        result.current.applySessionSnapshot(catalog("s1"), { epoch: "epoch", revision: 1 });
        result.current.applySessionActivity(
          [{ sessionId: "s1", lastMessageAt: 5_000 }],
          { epoch: "epoch", revision: 2 },
        );
      });
      act(() => {
        // Same packet twice: at-most-once delivery makes a duplicate normal, and
        // it must not be applied again.
        result.current.applySessionActivity(
          [{ sessionId: "s1", lastMessageAt: 5_000 }],
          { epoch: "epoch", revision: 2 },
        );
        // And an *older* packet — a value that is behind by one second — must not
        // drag the row back.
        result.current.applySessionActivity(
          [{ sessionId: "s1", lastMessageAt: 4_000 }],
          { epoch: "epoch", revision: 1 },
        );
      });
      expect(result.current.sessions[0]?.lastMessageAt).toBe(5_000);
    });

    test("a packet is refused before the epoch is authenticated", () => {
      render();
      act(() => {
        result.current.applySessionSnapshot(catalog("s1"), undefined);
      });
      act(() => {
        result.current.applySessionActivity(
          [{ sessionId: "s1", lastMessageAt: 5_000 }],
          { epoch: "epoch", revision: 1 },
        );
      });
      // A version that names an epoch this client has not authenticated
      // describes a desktop generation it cannot trust.
      expect(result.current.sessions[0]?.lastMessageAt).toBe(1_000);
    });

    test("a packet with no rows, and a malformed one, change nothing", () => {
      render();
      act(() => {
        result.current.setCatalogEpoch("epoch");
        result.current.applySessionSnapshot(catalog("s1"), { epoch: "epoch", revision: 1 });
      });
      act(() => {
        result.current.applySessionActivity([], { epoch: "epoch", revision: 2 });
        result.current.applySessionActivity(
          [
            { sessionId: "s1", lastMessageAt: Number.NaN },
            { sessionId: "" as string, lastMessageAt: 5_000 },
          ],
          { epoch: "epoch", revision: 3 },
        );
      });
      expect(result.current.sessions[0]?.lastMessageAt).toBe(1_000);
    });
  });

  test("an older version cannot retire overlays even when returned to a fresh request", async () => {
    render();
    act(() => {
      result.current.setCatalogEpoch("epoch");
      result.current.applySessionSnapshot([session("s1")], { epoch: "epoch", revision: 5 });
      result.current.setTitleOverrides({ s1: "Phone name" });
    });
    request.mockResolvedValue({ data: { sessions: [session("s1")], version: { epoch: "epoch", revision: 4 } } });
    await act(async () => { await result.current.refreshSessions(); });
    expect(result.current.titleOverrides.s1).toBe("Phone name");
  });

  test("returns the full catalogue surface on mount", () => {
    render();
    expect(result.current.sessions).toEqual([]);
    expect(result.current.unreadSessions).toEqual(new Set());
    expect(result.current.workspaces).toEqual([]);
    expect(result.current.models).toEqual([]);
    expect(result.current.approvalTier).toBe("off");
    expect(result.current.sandboxAvailable).toBe(false);
    expect(result.current.titleOverrides).toEqual({});
    expect(typeof result.current.applySessionSnapshot).toBe("function");
  });

  test("applySessionSnapshot decorates titles and detects a finished transition", async () => {
    render();
    // Baseline: s2 is running (establishes lastStatusRef).
    act(() => void result.current.applySessionSnapshot([session("s2", "running")]));
    expect(result.current.sessions[0]?.title).toBe("Title s2");

    // Rename s2 to install a title override (synced to titleOverridesRef via effect).
    request.mockResolvedValueOnce({ data: {} });
    await act(async () => {
      await result.current.rename("s2", "Custom Title");
    });

    // Second snapshot: s2 completed — uses the override and flags unread.
    act(() => void result.current.applySessionSnapshot([session("s2", "completed")]));
    expect(result.current.sessions[0]).toMatchObject({
      sessionId: "s2",
      title: "Custom Title",
    });
    expect(result.current.unreadSessions.has("s2")).toBe(true);
  });

  test("applySessionSnapshot leaves the selected session out of unread", () => {
    render();
    act(() => void result.current.applySessionSnapshot([session("s1", "running")]));
    act(() => void result.current.applySessionSnapshot([session("s1", "completed")]));
    expect(result.current.unreadSessions.has("s1")).toBe(false);
  });

  test("refreshSessions applies the pushed snapshot", async () => {
    render();
    request.mockResolvedValueOnce({
      data: { sessions: [session("s2", "running")] },
    });
    await act(async () => {
      await result.current.refreshSessions();
    });
    expect(result.current.sessions).toHaveLength(1);
    expect(request).toHaveBeenCalledWith({ type: "list_sessions", limit: 50 }, "list");
  });

  test("refreshSessions tolerates a missing sessions array", async () => {
    render();
    request.mockResolvedValueOnce({ data: {} });
    await act(async () => {
      await result.current.refreshSessions();
    });
    expect(result.current.sessions).toEqual([]);
  });

  test("refreshSessions swallows a dropped connection", async () => {
    render();
    request.mockRejectedValueOnce(new Error("not_connected"));
    await act(async () => {
      await result.current.refreshSessions();
    });
    expect(result.current.sessions).toEqual([]);
  });

  test("refreshModels returns models on the first attempt", async () => {
    render();
    request.mockResolvedValueOnce({
      data: { models: [{ id: "m1", label: "M1" }] },
    });
    await act(async () => {
      await result.current.refreshModels();
    });
    expect(result.current.models).toEqual([{ id: "m1", label: "M1" }]);
    expect(request).toHaveBeenCalledTimes(1);
  });

  test("hiding every desktop model clears a previous catalogue without warm-up retries, then restores it", async () => {
    jest.useFakeTimers();
    try {
      render();
      request.mockResolvedValueOnce({ data: { models: [{ id: "m1" }] } });
      await act(async () => { await result.current.refreshModels(); });
      request.mockResolvedValueOnce({ data: { models: [], allModelsHidden: true } });
      await act(async () => { await result.current.refreshModels(); });
      expect(result.current.models).toEqual([]);
      expect(result.current.catalogSync.models).toBe("ready");
      await act(async () => { await jest.runAllTimersAsync(); });
      expect(request).toHaveBeenCalledTimes(2);
      request.mockResolvedValueOnce({ data: { models: [{ id: "m1" }], allModelsHidden: false } });
      await act(async () => { await result.current.refreshModels(); });
      expect(result.current.models).toEqual([{ id: "m1" }]);
    } finally {
      jest.useRealTimers();
    }
  });

  test("a stale model response cannot resurrect models after all are hidden", async () => {
    render();
    let resolve!: (value: unknown) => void;
    request.mockReturnValueOnce(new Promise(yes => { resolve = yes; }));
    let stale!: Promise<void>;
    act(() => { stale = result.current.refreshModels(); });
    request.mockResolvedValueOnce({ data: { models: [], allModelsHidden: true } });
    await act(async () => { await result.current.refreshModels(); });
    await act(async () => {
      resolve({ data: { models: [{ id: "hidden" }] } });
      await stale;
    });
    expect(result.current.models).toEqual([]);
    expect(result.current.catalogSync.models).toBe("ready");
  });

  test("refreshModels retries in the background after an empty first answer", async () => {
    jest.useFakeTimers();
    try {
      render();
      request
        .mockResolvedValueOnce({ data: { models: [] } })
        .mockResolvedValueOnce({ data: { models: [{ id: "m1" }] } });
      let pending: Promise<void> | undefined;
      act(() => {
        pending = result.current.refreshModels();
      });
      await act(async () => {
        await jest.runAllTimersAsync();
      });
      await act(async () => {
        await pending;
      });
      expect(result.current.models).toEqual([{ id: "m1" }]);
      expect(request).toHaveBeenCalledTimes(2);
    } finally {
      jest.useRealTimers();
    }
  });

  test("refreshModels clears a never-populated list after the retry budget is spent", async () => {
    jest.useFakeTimers();
    try {
      render();
      request.mockResolvedValue({ data: { models: [] } });
      let pending: Promise<void> | undefined;
      act(() => {
        pending = result.current.refreshModels();
      });
      await act(async () => {
        await jest.runAllTimersAsync();
      });
      await act(async () => {
        await pending;
      });
      // All four retry delays elapsed with an empty list; the catalogue stays
      // empty (and is explicitly cleared because no previous list exists).
      expect(result.current.models).toEqual([]);
      expect(request).toHaveBeenCalledTimes(5);
    } finally {
      jest.useRealTimers();
    }
  });

  test("refreshModels retries in the background after a failed first attempt", async () => {
    jest.useFakeTimers();
    try {
      render();
      request
        .mockRejectedValueOnce(new Error("warming up"))
        .mockResolvedValueOnce({ data: { models: [{ id: "m2" }] } });
      let pending: Promise<void> | undefined;
      act(() => {
        pending = result.current.refreshModels();
      });
      await act(async () => {
        await jest.runAllTimersAsync();
      });
      await act(async () => {
        await pending;
      });
      expect(result.current.models).toEqual([{ id: "m2" }]);
    } finally {
      jest.useRealTimers();
    }
  });

  test("refreshSettings updates approval tier and sandbox availability", async () => {
    render();
    request.mockResolvedValueOnce({
      data: { approvalTier: "high", sandboxAvailable: true },
    });
    await act(async () => {
      await result.current.refreshSettings();
    });
    expect(result.current.approvalTier).toBe("high");
    expect(result.current.sandboxAvailable).toBe(true);
  });

  test("keeps the remote sandbox diagnostic and clears it for an older host or reset", async () => {
    render();
    request.mockResolvedValueOnce({ data: { approvalTier: "auto", sandboxAvailable: true, sandboxCode: "available_write_only" } });
    await act(async () => { await result.current.refreshSettings(); });
    expect(result.current.sandboxCode).toBe("available_write_only");
    request.mockResolvedValueOnce({ data: { approvalTier: "sandbox", sandboxAvailable: true } });
    await act(async () => { await result.current.refreshSettings(); });
    expect(result.current.sandboxCode).toBeUndefined();
    request.mockResolvedValueOnce({ data: { approvalTier: "auto", sandboxAvailable: true, sandboxCode: "available_write_only" } });
    await act(async () => { await result.current.refreshSettings(); });
    await act(async () => { result.current.reset(); });
    expect(result.current.sandboxCode).toBeUndefined();
  });

  test("a failed settings read is recorded as failed and keeps the previous tier", async () => {
    render();
    request.mockResolvedValueOnce({ data: { approvalTier: "sandbox", sandboxAvailable: true } });
    await act(async () => { await result.current.refreshSettings(); });
    expect(result.current.approvalTier).toBe("sandbox");
    request.mockRejectedValueOnce(new Error("desktop offline"));
    await act(async () => { await result.current.refreshSettings(); });
    // The domain reports `failed` so the panel can offer a retry, and the tier
    // the desktop last confirmed is not replaced by a guess.
    expect(result.current.catalogSync.settings).toBe("failed");
    expect(result.current.approvalTier).toBe("sandbox");
  });

  test("refreshWorkspaces updates the workspace list", async () => {
    render();
    request.mockResolvedValueOnce({
      data: { workspaces: [{ id: "w1", name: "W", path: "/w" }] },
    });
    await act(async () => {
      await result.current.refreshWorkspaces();
    });
    expect(result.current.workspaces).toEqual([{ id: "w1", name: "W", path: "/w" }]);
  });

  test("refreshWorkspaces preserves the last snapshot on error", async () => {
    render();
    request.mockResolvedValueOnce({
      data: { workspaces: [{ id: "w1", name: "W", path: "/w" }] },
    });
    await act(async () => {
      await result.current.refreshWorkspaces();
    });
    request.mockRejectedValueOnce(new Error("gone"));
    await act(async () => {
      await result.current.refreshWorkspaces();
    });
    expect(result.current.workspaces).toEqual([{ id: "w1", name: "W", path: "/w" }]);
  });

  test("reset clears catalogue state", async () => {
    render();
    request.mockResolvedValueOnce({
      data: { sessions: [session("s2", "running")] },
    });
    await act(async () => {
      await result.current.refreshSessions();
    });
    expect(result.current.sessions).toHaveLength(1);
    act(() => result.current.reset());
    expect(result.current.sessions).toEqual([]);
    expect(result.current.workspaces).toEqual([]);
    expect(result.current.titleOverrides).toEqual({});
  });

  test("title suggestion uses the chosen session and locale without renaming", async () => {
    render();
    act(() => void result.current.applySessionSnapshot([session("s1", "running")]));
    const originalTitle = result.current.sessions[0]!.title;
    request.mockResolvedValueOnce({ success: true, data: { title: "Suggested" } });
    let title = "";
    await act(async () => { title = await result.current.generateTitle("s1", "zh"); });
    expect(title).toBe("Suggested");
    expect(request).toHaveBeenCalledWith(
      { type: "generate_session_title", sessionId: "s1", mode: "zh" }, "s1", 65_000,
    );
    expect(result.current.sessions[0]!.title).toBe(originalTitle);
    expect(result.current.titleOverrides).toEqual({});
  });

  test("rename trims the name and updates both the override and the session", async () => {
    render();
    act(
      () =>
        void result.current.applySessionSnapshot([
          session("s1", "running"),
          session("s2", "running"),
        ]),
    );
    request.mockResolvedValueOnce({ data: {} });
    await act(async () => {
      await result.current.rename("s2", "  New Name  ");
    });
    expect(request).toHaveBeenCalledWith(
      { type: "set_session_name", sessionId: "s2", name: "New Name" },
      "s2",
    );
    expect(result.current.titleOverrides["s2"]).toBe("New Name");
    expect(
      result.current.sessions.map((s) => (s.sessionId === "s2" ? s.title : s.sessionId)),
    ).toEqual(["s1", "New Name"]);
  });

  test("rename ignores an empty session id or a blank name", async () => {
    render();
    await act(async () => {
      await result.current.rename("", "name");
    });
    await act(async () => {
      await result.current.rename("s2", "   ");
    });
    expect(request).not.toHaveBeenCalled();
  });

  test("deleteSession drops the session and reports the selected one", async () => {
    render();
    act(
      () =>
        void result.current.applySessionSnapshot([
          session("s1", "running"),
          session("s2", "running"),
        ]),
    );
    request.mockResolvedValueOnce({ data: {} });
    let selected = false;
    await act(async () => {
      selected = await result.current.deleteSession("s1", "thread-s1");
    });
    expect(selected).toBe(true);
    expect(result.current.sessions.map((s) => s.sessionId)).toEqual(["s2"]);
  });

  test("deleteSession drops the deleted session's descendants too", async () => {
    render();
    act(
      () =>
        void result.current.applySessionSnapshot([
          session("s1"),
          { ...session("s2"), parentSessionId: "s1", pinned: true },
          { ...session("s3"), parentSessionId: "s2" },
          session("s4"),
        ]),
    );
    selectedRef.current = "s4";
    request.mockResolvedValueOnce({ data: {} });
    let selected = false;
    await act(async () => {
      selected = await result.current.deleteSession("s1", "thread-s1");
    });
    // A pinned child is still a child: the desktop deletes it, so the phone
    // must not keep it either.
    expect(result.current.sessions.map((s) => s.sessionId)).toEqual(["s4"]);
    expect(selected).toBe(false);
  });

  test("deleteSession closes the conversation when the selected session is a descendant", async () => {
    render();
    act(
      () =>
        void result.current.applySessionSnapshot([
          session("s1"),
          { ...session("s2"), parentSessionId: "s1" },
        ]),
    );
    selectedRef.current = "s2";
    request.mockResolvedValueOnce({ data: {} });
    let selected = false;
    await act(async () => {
      selected = await result.current.deleteSession("s1", "thread-s1");
    });
    expect(selected).toBe(true);
    expect(result.current.sessions).toHaveLength(0);
  });

  test("deleteSession returns false for a non-selected session", async () => {
    render();
    act(() => void result.current.applySessionSnapshot([session("s2", "running")]));
    request.mockResolvedValueOnce({ data: {} });
    let selected = false;
    await act(async () => {
      selected = await result.current.deleteSession("s2", "thread-s2");
    });
    expect(selected).toBe(false);
  });

  test("deleteSession rejects invalid requests rather than reporting a successful deletion", async () => {
    render();
    await expect(result.current.deleteSession("", "")).rejects.toThrow("Session unavailable");
    expect(request).not.toHaveBeenCalled();
  });

  test("deleteSession rejects a dropped connection and retains the catalogue for retry", async () => {
    render();
    act(() => void result.current.applySessionSnapshot([session("s1")]));
    clientRef.current = null;
    await expect(result.current.deleteSession("s1", "thread-s1")).rejects.toThrow(
      "Session unavailable",
    );
    expect(result.current.sessions).toHaveLength(1);
    expect(request).not.toHaveBeenCalled();
  });

  test("deleteWorkspace rejects a dropped connection and retains the catalogue for retry", async () => {
    render();
    act(() => void result.current.applySessionSnapshot([session("s1")]));
    clientRef.current = null;
    await expect(result.current.deleteWorkspace("w1")).rejects.toThrow("Workspace unavailable");
    expect(result.current.sessions).toHaveLength(1);
    expect(request).not.toHaveBeenCalled();
  });

  test("deleteWorkspace rejects an empty id rather than reporting a successful deletion", async () => {
    render();
    await expect(result.current.deleteWorkspace("")).rejects.toThrow("Workspace unavailable");
    expect(request).not.toHaveBeenCalled();
  });

  test("deleteWorkspace drops the workspace, its sessions and their unread markers", async () => {
    render();
    selectedRef.current = "";
    request.mockResolvedValueOnce({
      data: { workspaces: [{ id: "w1", name: "W", path: "/w" }] },
    });
    await act(async () => {
      await result.current.refreshWorkspaces();
    });
    const inWorkspace = (id: string, workspaceId: string): RemoteSession => ({
      ...session(id, "running"),
      mode: "workspace",
      workspaceId,
    });
    act(
      () =>
        void result.current.applySessionSnapshot([
          inWorkspace("s1", "w1"),
          inWorkspace("s2", "w2"),
        ]),
    );
    // Both finish while nothing is selected, so both are flagged unread.
    act(
      () =>
        void result.current.applySessionSnapshot([
          { ...inWorkspace("s1", "w1"), status: "completed" },
          { ...inWorkspace("s2", "w2"), status: "completed" },
        ]),
    );
    expect(result.current.unreadSessions).toEqual(new Set(["s1", "s2"]));

    request.mockResolvedValueOnce({ data: {} });
    let selected = false;
    await act(async () => {
      selected = await result.current.deleteWorkspace("w1");
    });
    expect(request).toHaveBeenCalledWith(
      { deleteScope: "active", type: "delete_workspace", workspaceId: "w1" },
      "list",
    );
    expect(result.current.workspaces).toEqual([]);
    // The rows this client holds are not the authority on which conversations
    // survive — the host's own lists are (a shelved folder keeps what it hid,
    // an active one keeps what was shelved out of it). So the delete drops its
    // heading and re-reads, rather than guessing from the catalogue's merged
    // `archived` flag.
    expect(request).toHaveBeenCalledWith({ type: "list_sessions", limit: 50 }, "list");
    // Nothing is dropped locally until that read lands, which is why the rows
    // are still here: a guess would either strand a conversation the desktop
    // kept or keep one it deleted.
    expect(result.current.sessions.map((s) => s.sessionId)).toEqual(["s1", "s2"]);
    // The selected session (none) was not inside the deleted workspace.
    expect(selected).toBe(false);
  });

  test("deleteWorkspace reports a deleted selected session so the caller closes it", async () => {
    render();
    const inWorkspace = (id: string): RemoteSession => ({
      ...session(id),
      mode: "workspace",
      workspaceId: "w1",
    });
    act(() => void result.current.applySessionSnapshot([inWorkspace("s1")]));
    selectedRef.current = "s1";
    request.mockResolvedValueOnce({ data: {} });
    let selected = false;
    await act(async () => {
      selected = await result.current.deleteWorkspace("w1");
    });
    // The caller closes the open conversation because it was inside the
    // workspace that just went — known without asking the host.
    expect(selected).toBe(true);
  });

  test("deleteWorkspace leaves the surviving conversations to the host's re-read", async () => {
    // Which conversations survive depends on which list the delete started from
    // (see `delete_workspace_in`), and this client cannot tell the two cases
    // apart: the catalogue's `archived` flag means "shelved, or hidden by a
    // shelved workspace". Guessing from it emptied the shelf when the desktop
    // kept a row, or kept a row the desktop had deleted — so the rows stay until
    // the host answers.
    render();
    const inWorkspace = (id: string, archived: boolean): RemoteSession => ({
      ...session(id),
      archived,
      mode: "workspace",
      workspaceId: "w1",
    });
    act(() => void result.current.applySessionSnapshot([
      inWorkspace("live", false),
      inWorkspace("shelved", true),
    ]));
    request.mockResolvedValueOnce({ data: {} });
    await act(async () => {
      await result.current.deleteWorkspace("w1");
    });
    expect(request).toHaveBeenCalledWith({ type: "list_sessions", limit: 50 }, "list");
    expect(result.current.sessions.map(item => item.sessionId)).toEqual(["live", "shelved"]);
  });

  test("deleteWorkspace keeps the local catalogue when the desktop refuses", async () => {
    render();
    act(
      () =>
        void result.current.applySessionSnapshot([
          { ...session("s1"), mode: "workspace", workspaceId: "w1" },
        ]),
    );
    request.mockRejectedValueOnce(new Error("workspace not found"));
    await expect(result.current.deleteWorkspace("w1")).rejects.toThrow("workspace not found");
    expect(result.current.sessions.map((s) => s.sessionId)).toEqual(["s1"]);
  });

  test("deleting a workspace also drops the phone-side titles of its sessions", async () => {
    // A title override is keyed by session id and outlives the session. If it
    // were kept, a later session that reuses the id would show a name the user
    // typed for an unrelated conversation.
    render();
    act(() => void result.current.applySessionSnapshot([
      { ...session("s1"), mode: "workspace", workspaceId: "w1" },
    ]));
    act(() => result.current.setTitleOverrides({ s1: "Phone name", "elsewhere": "Kept" }));
    request.mockResolvedValueOnce({ data: {} });
    await act(async () => { await result.current.deleteWorkspace("w1"); });
    expect(result.current.titleOverrides).toEqual({ elsewhere: "Kept" });
  });

  test("createWorkspace registers the typed path and applies the answered catalogue", async () => {
    renderWorkspaceCatalog();
    request.mockResolvedValueOnce({
      data: {
        version: { epoch: "source", revision: 2 },
        workspaces: [
          { id: "w", name: "Workspace", path: "/w" },
          { id: "w2", name: "New", path: "/host/new" },
        ],
        workspace: { id: "w2", name: "New", path: "/host/new" },
      },
    });
    let created: unknown;
    await act(async () => {
      created = await result.current.createWorkspace("/host/new", "  New  ");
    });
    // The name is trimmed, and the path travels as the user typed it (the
    // desktop canonicalizes what it stores).
    expect(request).toHaveBeenLastCalledWith(
      { type: "create_workspace", path: "/host/new", name: "New" },
      "list",
    );
    expect(created).toEqual({ id: "w2", name: "New", path: "/host/new" });
    expect(result.current.workspaces.map((w) => w.id)).toEqual(["w", "w2"]);
  });

  test("createWorkspace rejects an empty path rather than asking the desktop", async () => {
    render();
    await expect(result.current.createWorkspace("   ", "New")).rejects.toThrow(
      "Workspace path unavailable",
    );
    expect(request).not.toHaveBeenCalled();
  });

  test("createWorkspace refuses an answer that carries no created row", async () => {
    // Selecting a workspace the desktop did not confirm would let the phone
    // start a workspace conversation against an id it invented.
    render();
    request.mockResolvedValueOnce({ data: { workspaces: [] } });
    await expect(result.current.createWorkspace("/host/new", "")).rejects.toThrow(
      "Invalid workspace snapshot",
    );
  });

  test("createWorkspace surfaces the desktop's refusal and keeps the catalogue", async () => {
    renderWorkspaceCatalog();
    request.mockRejectedValueOnce(new Error("path does not exist"));
    await expect(result.current.createWorkspace("/host/missing", "")).rejects.toThrow(
      "path does not exist",
    );
    expect(result.current.workspaces.map((w) => w.id)).toEqual(["w"]);
  });

  test("a live finish marks a session the user is not reading as unread", async () => {
    render();
    selectedRef.current = "other";
    act(() => {
      result.current.observeRunEvent({ type: "agent_start", data: "{}", runId: "r1" }, "s1");
      result.current.observeRunEvent({ type: "agent_end", data: "{}", runId: "r1" }, "s1");
    });
    expect(onFinished).toHaveBeenCalledWith(expect.objectContaining({ sessionId: "s1" }));
    expect(result.current.unreadSessions.has("s1")).toBe(true);
    // The one on screen is not flagged: the user is looking at it.
    act(() => {
      result.current.observeRunEvent({ type: "agent_start", data: "{}", runId: "r2" }, "other");
      result.current.observeRunEvent({ type: "agent_end", data: "{}", runId: "r2" }, "other");
    });
    expect(result.current.unreadSessions.has("other")).toBe(false);
  });

  test("archiveSession and restoreSession are the host's own routes, then a re-read", async () => {
    render();
    request.mockResolvedValue({ data: {} });
    await act(async () => {
      await result.current.archiveSession("s1", "thread-s1");
    });
    expect(request).toHaveBeenCalledWith(
      { type: "archive_session", sessionId: "s1", threadId: "thread-s1" },
      "s1",
    );
    request.mockClear();
    await act(async () => {
      await result.current.restoreSession("s1", "thread-s1");
    });
    expect(request).toHaveBeenCalledWith(
      { type: "restore_session", sessionId: "s1", threadId: "thread-s1" },
      "s1",
    );
    // A row with no thread id cannot be addressed: the host takes the thread,
    // and the session id is only the lane.
    await expect(result.current.archiveSession("s1", "")).rejects.toThrow("Session unavailable");
  });

  test("archiveWorkspace and restoreWorkspace name the workspace on the list lane", async () => {
    render();
    request.mockResolvedValue({ data: {} });
    await act(async () => {
      await result.current.archiveWorkspace("w1");
    });
    expect(request).toHaveBeenCalledWith({ type: "archive_workspace", workspaceId: "w1" }, "list");
    request.mockClear();
    await act(async () => {
      await result.current.restoreWorkspace("w1");
    });
    expect(request).toHaveBeenCalledWith({ type: "restore_workspace", workspaceId: "w1" }, "list");
  });

  test("setSessionPinned sends the pin and reorders pinned sessions to the top", async () => {
    render();
    act(
      () =>
        void result.current.applySessionSnapshot([
          session("a", "running"),
          session("b", "running"),
        ]),
    );
    request.mockResolvedValueOnce({ data: {} });
    await act(async () => {
      await result.current.setSessionPinned("b", "thread-b", true);
    });
    expect(request).toHaveBeenLastCalledWith(
      { type: "set_session_pinned", sessionId: "b", threadId: "thread-b", pinned: true },
      "b",
    );
    expect(result.current.sessions.map((s) => s.sessionId)).toEqual(["b", "a"]);
    // Unpinning is the same command from the other side. The optimistic reorder
    // is a stable partition, so the row keeps its place until the desktop's own
    // ordering arrives in the next snapshot — the flag is what must move now.
    request.mockResolvedValueOnce({ data: {} });
    await act(async () => {
      await result.current.setSessionPinned("b", "thread-b", false);
    });
    expect(request).toHaveBeenLastCalledWith(
      { type: "set_session_pinned", sessionId: "b", threadId: "thread-b", pinned: false },
      "b",
    );
    expect(result.current.sessions.find((s) => s.sessionId === "b")?.pinned).toBe(false);
    act(() =>
      void result.current.applySessionSnapshot([session("a", "running"), session("b", "running")]),
    );
    expect(result.current.sessions.map((s) => s.sessionId)).toEqual(["a", "b"]);
  });

  /**
   * A pin is a command with a caller waiting on it, so a row this store cannot
   * address is refused rather than skipped: resolving would tell the caller the
   * desktop took the pin. `deleteSession` and `setWorkspacePinned` answer the
   * same way, and the reader's only way to learn a tap did nothing is that
   * rejection.
   */
  test("setSessionPinned refuses an empty id instead of resolving", async () => {
    render();
    await expect(result.current.setSessionPinned("", "", true))
      .rejects.toThrow("Session unavailable");
    // The desktop's own id for the row, which a session notice can lack (see
    // `onFinished`'s `threadId: ""`): the session id alone cannot address it.
    await expect(result.current.setSessionPinned("s1", "", true))
      .rejects.toThrow("Session unavailable");
    expect(request).not.toHaveBeenCalled();
  });

  test("setSessionPinned refuses to answer for a missing connection", async () => {
    render();
    clientRef.current = null;
    await expect(result.current.setSessionPinned("s1", "thread-s1", true))
      .rejects.toThrow("Session unavailable");
    expect(request).not.toHaveBeenCalled();
  });

  const workspaceSnapshot = (revision: number, pinned: boolean, epoch = "source") => ({
    version: { epoch, revision },
    workspaces: [{ id: "w", name: "Workspace", path: "/w", pinned }],
  });
  function renderWorkspaceCatalog() {
    render();
    act(() => {
      result.current.setCatalogEpoch("source");
      const initial = workspaceSnapshot(1, false);
      result.current.setWorkspaces(initial.workspaces, initial.version);
    });
  }

  test("workspace pin acknowledgements update through the versioned snapshot", async () => {
    renderWorkspaceCatalog();
    for (const [revision, pinned] of [[2, true], [3, false]] as const) {
      request.mockResolvedValueOnce({ data: workspaceSnapshot(revision, pinned) });
      await act(async () => { await result.current.setWorkspacePinned("w", pinned); });
      expect(result.current.workspaces[0]?.pinned).toBe(pinned);
      expect(request).toHaveBeenLastCalledWith(
        { type: "set_workspace_pinned", workspaceId: "w", pinned }, "list",
      );
    }
  });

  test("a late pin acknowledgement cannot undo a newer unpin or its repeated push", async () => {
    renderWorkspaceCatalog();
    let finishPin!: (response: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finishPin = resolve; }));
    let pin!: Promise<void>;
    act(() => { pin = result.current.setWorkspacePinned("w", true); });
    // The server committed the pin; its push arrives before its acknowledgement.
    act(() => {
      const snapshot = workspaceSnapshot(2, true);
      result.current.setWorkspaces(snapshot.workspaces, snapshot.version);
    });
    request.mockResolvedValueOnce({ data: workspaceSnapshot(3, false) });
    await act(async () => { await result.current.setWorkspacePinned("w", false); });
    await act(async () => {
      finishPin({ data: workspaceSnapshot(2, true) });
      await pin;
    });
    expect(result.current.workspaces[0]?.pinned).toBe(false);
    act(() => {
      const snapshot = workspaceSnapshot(3, false);
      result.current.setWorkspaces(snapshot.workspaces, snapshot.version);
    });
    expect(result.current.workspaces[0]?.pinned).toBe(false);
  });

  test("an in-flight old workspace pull cannot undo an acknowledged pin", async () => {
    renderWorkspaceCatalog();
    let finishRead!: (response: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finishRead = resolve; }));
    let read!: Promise<void>;
    act(() => { read = result.current.refreshWorkspaces(); });
    request.mockResolvedValueOnce({ data: workspaceSnapshot(3, true) });
    await act(async () => { await result.current.setWorkspacePinned("w", true); });
    await act(async () => { finishRead({ data: workspaceSnapshot(2, false) }); await read; });
    expect(result.current.workspaces[0]?.pinned).toBe(true);
  });

  test.each(["client", "epoch"])("workspace pin replies cannot cross a changed %s", async change => {
    renderWorkspaceCatalog();
    let finish!: (response: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    let pin!: Promise<void>;
    act(() => { pin = result.current.setWorkspacePinned("w", true); });
    act(() => {
      if (change === "client") clientRef.current = { request } as unknown as RemoteClient;
      else result.current.setCatalogEpoch("replacement");
    });
    await act(async () => { finish({ data: workspaceSnapshot(2, true) }); await pin; });
    expect(result.current.workspaces[0]?.pinned).toBe(false);
  });

  test("workspace pin failures and malformed replies leave the catalog intact", async () => {
    renderWorkspaceCatalog();
    request.mockRejectedValueOnce(new Error("offline"));
    await expect(result.current.setWorkspacePinned("w", true)).rejects.toThrow("offline");
    request.mockResolvedValueOnce({ data: {} });
    await expect(result.current.setWorkspacePinned("w", true)).rejects.toThrow("Invalid workspace snapshot");
    expect(result.current.workspaces[0]?.pinned).toBe(false);
  });

  test("setWorkspacePinned rejects an empty id or missing connection", async () => {
    render();
    await expect(result.current.setWorkspacePinned("", true)).rejects.toThrow("Workspace unavailable");
    clientRef.current = null;
    await expect(result.current.setWorkspacePinned("w", true)).rejects.toThrow("Workspace unavailable");
    expect(request).not.toHaveBeenCalled();
  });

  test("rename_workspace speaks the host's command and applies the name it answers", async () => {
    renderWorkspaceCatalog();
    const renamed = { version: { epoch: "source", revision: 2 }, workspaces: [{ id: "w", name: "Renamed", path: "/w", pinned: false }] };
    request.mockResolvedValueOnce({ data: renamed });
    await act(async () => { await result.current.renameWorkspace("w", "  Renamed  "); });
    // The wire shape is the host's: `rename_workspace` with `workspaceId` + `name`.
    expect(request).toHaveBeenLastCalledWith(
      { type: "rename_workspace", workspaceId: "w", name: "Renamed" }, "list",
    );
    expect(result.current.workspaces[0]?.name).toBe("Renamed");
  });

  test("a refused rename reports the host's reason and leaves the catalogue alone", async () => {
    renderWorkspaceCatalog();
    request.mockRejectedValueOnce(new Error("offline"));
    await expect(result.current.renameWorkspace("w", "Renamed")).rejects.toThrow("offline");
    request.mockResolvedValueOnce({ data: {} });
    await expect(result.current.renameWorkspace("w", "Renamed")).rejects.toThrow("Invalid workspace snapshot");
    expect(result.current.workspaces[0]?.name).toBe("Workspace");
  });

  test("a blank name never reaches the desktop, and neither does a rename without a connection", async () => {
    render();
    await act(async () => { await result.current.renameWorkspace("w", "   "); });
    clientRef.current = null;
    await act(async () => { await result.current.renameWorkspace("w", "Renamed"); });
    expect(request).not.toHaveBeenCalled();
  });
  test("versioned pulls and pushes converge at one commit point and report sync readiness", async () => {
    render();
    act(() => {
      result.current.setCatalogEpoch("source");
      result.current.applySessionSnapshot([session("new")], { epoch: "source", revision: 2 });
    });
    request.mockResolvedValueOnce({
      data: { sessions: [session("latest")], version: { epoch: "source", revision: 3 } },
    });
    await act(async () => {
      await result.current.refreshSessions();
    });
    act(() => {
      result.current.applySessionSnapshot([session("old")], { epoch: "source", revision: 1 });
    });
    expect(result.current.sessions[0]?.sessionId).toBe("latest");
    expect(result.current.catalogSync.sessions).toBe("ready");
    request.mockResolvedValueOnce({
      data: { sessions: [session("latest")], version: { epoch: "source", revision: 3 } },
    });
    await act(async () => {
      await result.current.refreshSessions();
    });
    expect(result.current.catalogSync.sessions).toBe("ready");
  });

  /**
   * The presence heartbeat is the only recovery signal left for a catalog push
   * that the at-most-once event lane dropped: the desktop no longer re-sends an
   * unchanged snapshot on a timer. Both directions matter — missing the pull
   * leaves the phone permanently stale, and pulling on a revision that already
   * arrived turns every heartbeat into a redundant round trip.
   */
  test("a presence revision newer than the applied snapshot pulls, a current one does not", async () => {
    render();
    act(() => { result.current.setCatalogEpoch("E"); });
    // Both domains applied, so the heartbeat below is exactly current.
    act(() => {
      result.current.applySessionSnapshot([session("s1")], { epoch: "E", revision: 4 });
      result.current.setWorkspaces([], { epoch: "E", revision: 2 });
    });
    // The heartbeat agrees with what was applied: the push arrived, nothing to do.
    act(() => { result.current.noteCatalogRevisions({ epoch: "E", sessions: 4, workspaces: 2 }); });
    expect(request).not.toHaveBeenCalled();

    // Newer than applied proves the pushed snapshot was lost, so pull.
    request.mockResolvedValue({
      data: { sessions: [session("s1")], version: { epoch: "E", revision: 5 } },
    });
    await act(async () => {
      result.current.noteCatalogRevisions({ epoch: "E", sessions: 5, workspaces: 2 });
    });
    expect(request).toHaveBeenCalledWith({ type: "list_sessions", limit: 50 }, "list");
  });

  test("presence revisions are ignored across epochs and drive each domain separately", async () => {
    render();
    act(() => { result.current.setCatalogEpoch("E"); });
    // Another desktop generation: the reconnect path owns that transition.
    act(() => { result.current.noteCatalogRevisions({ epoch: "OTHER", sessions: 9, workspaces: 9 }); });
    expect(request).not.toHaveBeenCalled();

    // Pre-handshake presence carries no authenticated epoch to compare against.
    act(() => { result.current.setCatalogEpoch(undefined); });
    act(() => { result.current.noteCatalogRevisions({ epoch: "E", sessions: 9, workspaces: 9 }); });
    expect(request).not.toHaveBeenCalled();

    // A workspaces-only advance pulls only workspaces.
    act(() => { result.current.setCatalogEpoch("E"); });
    request.mockResolvedValue({
      data: { workspaces: [], version: { epoch: "E", revision: 1 } },
    });
    await act(async () => {
      result.current.noteCatalogRevisions({ epoch: "E", workspaces: 1 });
    });
    expect(request).toHaveBeenCalledWith({ type: "list_workspaces" }, "list");
    expect(request).not.toHaveBeenCalledWith({ type: "list_sessions", limit: 50 }, "list");
  });

  test("a revision beacon with nothing to compare against is ignored", () => {
    render();
    act(() => { result.current.noteCatalogRevisions(undefined); });
    // An absent beacon must not be dereferenced (a TypeError here would take
    // the presence handler down with it) and must not trigger a pull.
    expect(request).not.toHaveBeenCalled();
  });

  test("catalogue refreshes without a client are no-ops", async () => {
    render();
    clientRef.current = null;
    await act(async () => {
      await result.current.refreshSessions();
      await result.current.refreshSettings();
      await result.current.refreshWorkspaces();
      await result.current.refreshModels();
    });
    // Nothing to read from: no request may be sent on a torn-down coupling.
    expect(request).not.toHaveBeenCalled();
  });

  test("a live terminal event with an unusable payload is not announced", () => {
    render();
    const base = { runId: "r1", type: "agent_end" } as never;
    act(() => {
      // No run to attribute it to, and a type that carries no completion.
      result.current.observeRunEvent({ type: "agent_start" } as never, "s1");
      result.current.observeRunEvent({ ...(base as object), type: "message" } as never, "s1");
      result.current.observeRunEvent({ ...(base as object), runId: undefined } as never, "s1");
      result.current.observeRunEvent({ ...(base as object), data: "{" } as never, "s1");
      result.current.observeRunEvent({ ...(base as object), data: "[]" } as never, "s1");
    });
    // A completion whose payload cannot be read (truncated JSON, an array where
    // an object is promised) must not be reported as a finished run.
    expect(onFinished).not.toHaveBeenCalled();
  });

  test("the notified-run ledger stays bounded without losing recent deduplication", () => {
    render();
    const finish = (runId: string) => act(() => {
      result.current.observeRunEvent({ runId, type: "agent_end", data: "{}" } as never, "s1");
    });
    for (let index = 0; index < 513; index += 1) finish(`run-${index}`);
    expect(onFinished).toHaveBeenCalledTimes(513);
    // The oldest entries are dropped to keep the ledger bounded, but the run
    // that just finished is still remembered: a repeated terminal frame must not
    // announce the same completion twice.
    finish("run-512");
    expect(onFinished).toHaveBeenCalledTimes(513);
  });

  test("a model recovery timer that outlives the catalogue is cleared on unmount", async () => {
    jest.useFakeTimers();
    try {
      render();
      request.mockResolvedValue({ data: { models: [] } });
      await act(async () => { await result.current.refreshModels(); });
      expect(request).toHaveBeenCalledTimes(1);
      await act(async () => { renderer!.unmount(); renderer = null; });
      await act(async () => { await jest.runAllTimersAsync(); });
      // The warm-up retries belong to a catalogue that no longer exists.
      expect(request).toHaveBeenCalledTimes(1);
    } finally {
      jest.useRealTimers();
    }
  });

  test("a newer model refresh abandons the pending warm-up retry", async () => {
    jest.useFakeTimers();
    try {
      render();
      request.mockResolvedValue({ data: { models: [] } });
      await act(async () => { await result.current.refreshModels(); });
      expect(request).toHaveBeenCalledTimes(1);
      // A reconnect asks again before the first retry fires.
      await act(async () => { await result.current.refreshModels(); });
      expect(request).toHaveBeenCalledTimes(2);
      await act(async () => { await jest.runAllTimersAsync(); });
      // The superseded timer was cancelled: only the newer generation's retries
      // may run, so the request count follows one recovery chain, not two.
      expect(request).toHaveBeenCalledTimes(6);
    } finally {
      jest.useRealTimers();
    }
  });

  test("a warm-up retry whose epoch was replaced or client removed does nothing", async () => {
    jest.useFakeTimers();
    try {
      render();
      request.mockResolvedValue({ data: { models: [] } });
      await act(async () => { await result.current.refreshModels(); });
      expect(request).toHaveBeenCalledTimes(1);
      // A new authenticated epoch invalidates the catalogue generation.
      act(() => { result.current.setCatalogEpoch("E2"); });
      await act(async () => { await jest.advanceTimersByTimeAsync(5_000); });
      expect(request).toHaveBeenCalledTimes(1);

      await act(async () => { await result.current.refreshModels(); });
      expect(request).toHaveBeenCalledTimes(2);
      clientRef.current = null;
      await act(async () => { await jest.advanceTimersByTimeAsync(5_000); });
      expect(request).toHaveBeenCalledTimes(2);
    } finally {
      jest.useRealTimers();
    }
  });

  test("reset cancels a pending model warm-up", async () => {
    jest.useFakeTimers();
    try {
      render();
      request.mockResolvedValue({ data: { models: [] } });
      await act(async () => { await result.current.refreshModels(); });
      act(() => { result.current.reset(); });
      await act(async () => { await jest.runAllTimersAsync(); });
      // An unpaired catalogue must not keep probing the desktop it just left.
      expect(request).toHaveBeenCalledTimes(1);
    } finally {
      jest.useRealTimers();
    }
  });

  test("title generation refuses to run without a connection or a session", async () => {
    render();
    clientRef.current = null;
    await expect(result.current.generateTitle("s1", "en")).rejects.toThrow("not_connected");
    clientRef.current = { request, requestRetry: request } as unknown as RemoteClient;
    await expect(result.current.generateTitle("", "en")).rejects.toThrow("not_connected");
    expect(request).not.toHaveBeenCalled();
  });

  test("title generation refuses a reply from a desktop generation that was replaced", async () => {
    render();
    let finish!: (value: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    const pending = result.current.generateTitle("s1", "en");
    // The desktop re-authenticated while the title was being written.
    act(() => { result.current.setCatalogEpoch("E2"); });
    finish({ success: true, data: { title: "Renamed" } });
    await expect(pending).rejects.toThrow("connection_changed");
  });

  test("title generation refuses an empty or refused answer", async () => {
    render();
    request.mockResolvedValueOnce({ success: false, error: "title_unavailable" });
    await expect(result.current.generateTitle("s1", "en")).rejects.toThrow("title_unavailable");
    request.mockResolvedValueOnce({ success: true, data: { title: "   " } });
    // A blank title is not a title: accepting it would rename the session to
    // nothing.
    await expect(result.current.generateTitle("s1", "en")).rejects.toThrow("title_generation_failed");
  });

  test("a rename acknowledged by a replaced desktop generation is dropped", async () => {
    render();
    let finish!: (value: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    const pending = result.current.rename("s1", "Renamed");
    act(() => { result.current.setCatalogEpoch("E2"); });
    finish({ data: {} });
    await act(async () => { await pending; });
    // The overlay and the local title belong to the pairing that asked for the
    // rename, not to whatever desktop is connected now.
    expect(result.current.titleOverrides).toEqual({});
    expect(result.current.sessions.some(item => item.title === "Renamed")).toBe(false);
  });

  test("a deletion acknowledged by a replaced desktop generation keeps the session", async () => {
    render();
    await act(async () => {
      request.mockResolvedValue({ data: { sessions: [session("s1")] } });
      await result.current.refreshSessions();
    });
    let finish!: (value: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    const pending = result.current.deleteSession("s1", "thread-s1");
    act(() => { result.current.setCatalogEpoch("E2"); });
    finish({ data: {} });
    // `false` means the conversation must stay open: the delete was answered by
    // a desktop generation this screen no longer shows.
    await expect(pending).resolves.toBe(false);
    expect(result.current.sessions.map(item => item.sessionId)).toEqual(["s1"]);
  });

  test("a workspace deletion acknowledged by a replaced desktop generation keeps the catalogue", async () => {
    render();
    await act(async () => {
      request.mockResolvedValue({
        data: { sessions: [{ ...session("s1"), workspaceId: "w1" }] },
      });
      await result.current.refreshSessions();
    });
    let finish!: (value: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    const pending = result.current.deleteWorkspace("w1");
    act(() => { result.current.setCatalogEpoch("E2"); });
    finish({ data: {} });
    // `false` keeps the caller's conversation open and leaves the local
    // catalogue intact: the cascade was answered by a desktop this screen no
    // longer shows.
    await expect(pending).resolves.toBe(false);
    expect(result.current.sessions.map(item => item.sessionId)).toEqual(["s1"]);
  });

  test("a pin acknowledged by a replaced desktop generation does not reorder", async () => {
    render();
    await act(async () => {
      request.mockResolvedValue({ data: { sessions: [session("s1"), session("s2")] } });
      await result.current.refreshSessions();
    });
    const before = result.current.sessions.map(item => item.sessionId);
    let finish!: (value: unknown) => void;
    request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    const pending = result.current.setSessionPinned("s2", "thread-s2", true);
    act(() => { result.current.setCatalogEpoch("E2"); });
    finish({ data: {} });
    await act(async () => { await pending; });
    expect(result.current.sessions.map(item => item.sessionId)).toEqual(before);
  });

  /**
   * The row-level delta lane (`catalog_delta_v1`) commits through the same
   * snapshot path as a full list, so a run that finished inside a packet is
   * reported exactly as a snapshot would report it. A packet carrying a version
   * the gate has not authenticated is dropped whole: applying half of it would
   * put rows from another epoch on screen.
   */
  test("a burst of unrelated deltas cannot undo a completed run before React renders", () => {
    render();
    const version = (revision: number) => ({ epoch: "E", revision });
    act(() => {
      result.current.setCatalogEpoch("E");
      result.current.applySessionSnapshot([{ ...session("a", "running"), streaming: true }], version(1));
    });
    act(() => {
      result.current.applySessionDelta({ full: false, removed: [], rows: [session("a", "completed")], version: version(2) });
      result.current.applySessionActivity([{ sessionId: "a", lastMessageAt: 9000 }], version(3));
      result.current.applySessionDelta({ full: false, removed: [], rows: [session("b", "running")], version: version(4) });
    });
    expect(result.current.sessions.find(row => row.sessionId === "a")).toMatchObject({
      status: "completed", streaming: false, lastMessageAt: 9000,
    });
    expect(onFinished).toHaveBeenCalledTimes(1);
  });

  test.each(["activity", "delta"])("a later %s cannot hide a missed completion from the heartbeat", async kind => {
    render();
    const version = { epoch: "E", revision: 3 };
    act(() => {
      result.current.setCatalogEpoch("E");
      result.current.applySessionSnapshot([{ ...session("a", "running"), streaming: true }], { ...version, revision: 1 });
    });
    request.mockResolvedValue({ data: { sessions: [session("a", "completed")], version } });
    await act(async () => {
      if (kind === "activity") result.current.applySessionActivity([{ sessionId: "b", lastMessageAt: 9000 }], version);
      else result.current.applySessionDelta({ full: false, removed: [], rows: [session("b")], version });
      result.current.noteCatalogRevisions({ epoch: "E", sessions: 3 });
    });
    expect(request).toHaveBeenCalledTimes(1);
    expect(result.current.sessions[0]).toMatchObject({ status: "completed", streaming: false });
  });

  test("a foreground read repairs a stale row at the same revision, unlike a duplicate push", async () => {
    render();
    const version = { epoch: "E", revision: 5 };
    const finished = [session("a", "completed")];
    act(() => {
      result.current.setCatalogEpoch("E");
      result.current.applySessionSnapshot([{ ...session("a", "running"), streaming: true }], version);
      result.current.setTitleOverrides({ a: "Phone" });
      expect(result.current.applySessionSnapshot(finished, version)).toBe(false);
    });
    request.mockResolvedValue({ data: { sessions: finished, version } });
    await act(async () => { await result.current.refreshSessions({ keepOptimistic: true }); });
    expect(result.current.sessions[0]).toMatchObject({ title: "Phone", status: "completed", streaming: false });
  });

  test("a row-level packet merges into the catalogue the phone already holds", () => {
    render();
    act(() => void result.current.applySessionSnapshot([session("a", "running"), session("b", "done")]));
    // An old desktop never versions its packets, and the gate takes those as it
    // always has.
    let accepted = false;
    act(() => {
      accepted = result.current.applySessionDelta({
        full: false,
        rows: [{ sessionId: "b", threadId: "thread-b", title: "Title b", streaming: false, status: "done" },
          { sessionId: "c", threadId: "thread-c", title: "Title c", streaming: true, status: "running" }],
        removed: [],
      });
    });
    expect(accepted).toBe(true);
    // The row the packet did not mention is kept: absence is not a deletion.
    expect(result.current.sessions.map((row) => row.sessionId).sort()).toEqual(["a", "b", "c"]);
  });

  test("a packet from an unauthenticated epoch is refused instead of half-applied", () => {
    render();
    act(() => void result.current.applySessionSnapshot([session("a", "running")]));
    let accepted = true;
    act(() => {
      accepted = result.current.applySessionDelta({
        full: true,
        rows: [{ sessionId: "z", threadId: "thread-z", title: "From elsewhere", streaming: false }],
        removed: [],
        version: { epoch: "another-desktop", revision: 9 },
      });
    });
    expect(accepted).toBe(false);
    expect(result.current.sessions.map((row) => row.sessionId)).toEqual(["a"]);
  });

  /**
   * Answering a card's question is a badge disappearing, so the row is patched
   * here: waiting for the desktop's next push would leave the tap looking like it
   * failed. The command still names the thread — a row this client cannot address
   * is refused rather than resolved by guesswork.
   */
  test("dismissSessionChoice clears the badge on the row it names", async () => {
    render();
    act(() => void result.current.applySessionSnapshot([
      { ...session("a"), offersChoice: true },
      session("b"),
    ]));
    request.mockResolvedValueOnce({ data: {} });
    await act(async () => {
      await result.current.dismissSessionChoice("a", "thread-a");
    });
    expect(request).toHaveBeenLastCalledWith(
      { type: "dismiss_choice", sessionId: "a", threadId: "thread-a" },
      "a",
    );
    expect(result.current.sessions.find((row) => row.sessionId === "a")?.offersChoice).toBe(false);
    // The other row's badge is untouched.
    expect(result.current.sessions.find((row) => row.sessionId === "b")?.offersChoice).toBeUndefined();
  });

  test("dismissSessionChoice refuses a row it cannot address", async () => {
    render();
    await expect(result.current.dismissSessionChoice("a", ""))
      .rejects.toThrow("Session unavailable");
    clientRef.current = null;
    await expect(result.current.dismissSessionChoice("a", "thread-a"))
      .rejects.toThrow("Session unavailable");
    expect(request).not.toHaveBeenCalled();
  });

  /**
   * Restoring a conversation out of a shelved *workspace* reopens the workspace
   * and leaves its siblings shelved on their own, so both lists are re-read; the
   * workspace verbs do the same, because their rows carry the workspace heading.
   */
  test("restoreSession re-reads both lists after the desktop accepts it", async () => {
    render();
    request.mockResolvedValue({ data: { sessions: [session("a")], workspaces: [] } });
    await act(async () => {
      await result.current.restoreSession("a", "thread-a");
    });
    expect(request).toHaveBeenCalledWith(
      { type: "restore_session", sessionId: "a", threadId: "thread-a" },
      "a",
    );
    expect(request).toHaveBeenCalledWith({ type: "list_sessions", limit: 50 }, "list");
    expect(request).toHaveBeenCalledWith({ type: "list_workspaces" }, "list");
  });

  test("restoreSession refuses a row it cannot address", async () => {
    render();
    await expect(result.current.restoreSession("", "thread-a"))
      .rejects.toThrow("Session unavailable");
    expect(request).not.toHaveBeenCalled();
  });

  /**
   * The re-read after a shelf verb is best effort: the host already took the
   * command, so a list that fails to refresh must not turn the restore into an
   * error the reader sees. The rows stay as they were until a push or the next
   * pull brings the catalogue.
   */
  test("a failed re-read after a shelf verb is swallowed, not reported as a failed restore", async () => {
    render();
    request.mockImplementation((command: { type: string }) => (
      command.type.startsWith("list_")
        ? Promise.reject(new Error("offline"))
        : Promise.resolve({ data: {} })
    ));
    await act(async () => {
      await result.current.restoreSession("a", "thread-a");
      await result.current.archiveWorkspace("w1");
      await result.current.restoreWorkspace("w1");
    });
    expect(request).toHaveBeenCalledWith({ type: "restore_session", sessionId: "a", threadId: "thread-a" }, "a");
    expect(request).toHaveBeenCalledWith({ type: "archive_workspace", workspaceId: "w1" }, "list");
    expect(request).toHaveBeenCalledWith({ type: "restore_workspace", workspaceId: "w1" }, "list");
    // Nothing was thrown and no row was invented from the failed reads.
    expect(result.current.sessions).toEqual([]);
  });

  /**
   * Both catalogue reads swallow their own failures — the last snapshot stays on
   * screen rather than flashing empty — so the promise a shelf verb awaits never
   * rejects. That is what makes the `.catch(() => undefined)` on each re-read a
   * defensive arm rather than the thing that keeps a restore from failing.
   */
  test("a failed catalogue read resolves instead of rejecting", async () => {
    render();
    request.mockImplementation(() => Promise.reject(new Error("offline")));
    await act(async () => {
      await expect(result.current.refreshSessions()).resolves.toBeUndefined();
      await expect(result.current.refreshWorkspaces()).resolves.toBeUndefined();
    });
    expect(request).toHaveBeenCalledWith({ type: "list_sessions", limit: 50 }, "list");
    expect(request).toHaveBeenCalledWith({ type: "list_workspaces" }, "list");
  });
});
