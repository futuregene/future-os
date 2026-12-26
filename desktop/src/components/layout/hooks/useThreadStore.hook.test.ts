import type { StoredThread, StoredWorkspace } from "../../../integrations/storage/threadStore";
import { act } from "react";
// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { flushAsync, renderHook } from "../../../test/renderHook";

import { RECENT_PAGE_SIZE } from "../recentOrder";
import { useThreadStore } from "./useThreadStore";

const listThreadsPage = vi.fn();
const listPinnedThreads = vi.fn();
const listActiveThreads = vi.fn();
const listWorkspacesPage = vi.fn();
const listPinnedWorkspaces = vi.fn();
const getWorkspace = vi.fn();
const initializeAppStore = vi.fn();
const getRecentOrCreateDefaultThread = vi.fn();
const listLatestRunInfos = vi.fn();
const listStreamingThreadIds = vi.fn();
const prefetchAgentState = vi.fn();

vi.mock("../../../integrations/storage/threadStore", () => ({
  listThreadsPage: (...args: unknown[]) => listThreadsPage(...args),
  listPinnedThreads: (...args: unknown[]) => listPinnedThreads(...args),
  listActiveThreads: (...args: unknown[]) => listActiveThreads(...args),
  listWorkspacesPage: (...args: unknown[]) => listWorkspacesPage(...args),
  listPinnedWorkspaces: (...args: unknown[]) => listPinnedWorkspaces(...args),
  getWorkspace: (...args: unknown[]) => getWorkspace(...args),
  initializeAppStore: (...args: unknown[]) => initializeAppStore(...args),
  getRecentOrCreateDefaultThread: (...args: unknown[]) => getRecentOrCreateDefaultThread(...args),
  listLatestRunInfos: (...args: unknown[]) => listLatestRunInfos(...args),
}));

vi.mock("../../../integrations/agent/agentStateCache", () => ({
  listStreamingThreadIds: (...args: unknown[]) => listStreamingThreadIds(...args),
  prefetchAgentState: (...args: unknown[]) => prefetchAgentState(...args),
}));

/**
 * One `listen` handler as this mock stores it. The map is keyed by event name,
 * so a single alias has to hold handlers for events whose payloads differ in
 * kind: `thread-activity-updated` carries an object, `remote-activity` carries a
 * bare thread id (`lib.rs` emits `thread_id.to_string()`). `unknown` is the only
 * honest payload type here — the tests below know each event's shape themselves.
 */
type Listener = (event: { payload: unknown }) => void;
const listeners = new Map<string, Listener>();

vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, handler: Listener) => {
    listeners.set(name, handler);
    return Promise.resolve(() => {});
  },
}));

function thread(id: string, workspaceId = "w1", status = "active", agentSessionId: string | null = `s-${id}`) {
  return { id, workspaceId, status, agentSessionId } as unknown as StoredThread;
}

const workspace: StoredWorkspace = { id: "w1", kind: "user" } as unknown as StoredWorkspace;

/** The chat scope's first page: what bootstrap asks for. */
function pageOf(
  threads: StoredThread[],
  nextCursor: string | null = null,
  totalRoots = threads.length,
) {
  return { threads, nextCursor, totalRoots };
}

function workspacesPageOf(workspaces: StoredWorkspace[], nextCursor: string | null = null) {
  return { workspaces, nextCursor };
}

beforeEach(() => {
  for (const mock of [
    listThreadsPage,
    listPinnedThreads,
    listActiveThreads,
    listWorkspacesPage,
    listPinnedWorkspaces,
    getWorkspace,
    initializeAppStore,
    getRecentOrCreateDefaultThread,
    listLatestRunInfos,
    listStreamingThreadIds,
    prefetchAgentState,
  ]) {
    mock.mockReset();
  }
  listeners.clear();
  initializeAppStore.mockResolvedValue(undefined);
  listThreadsPage.mockResolvedValue(pageOf([thread("t1"), thread("t2")]));
  listPinnedThreads.mockResolvedValue([]);
  listActiveThreads.mockResolvedValue([]);
  listWorkspacesPage.mockResolvedValue(workspacesPageOf([workspace]));
  listPinnedWorkspaces.mockResolvedValue([]);
  getWorkspace.mockResolvedValue(null);
  getRecentOrCreateDefaultThread.mockResolvedValue(thread("t1"));
  listLatestRunInfos.mockResolvedValue([]);
  listStreamingThreadIds.mockResolvedValue([]);
});

async function mountStore() {
  const h = renderHook(() => useThreadStore());
  await flushAsync();
  await flushAsync();
  return h;
}

describe("useThreadStore", () => {
  it("bootstraps from the first pages, not the whole store", async () => {
    const h = await mountStore();
    expect(initializeAppStore).toHaveBeenCalled();
    expect(h.current.loadingStore).toBe(false);
    expect(h.current.storeError).toBeNull();
    // Only the chat scope's first page was asked for; the other scopes load on
    // demand (a workspace when it is expanded, archived when it is opened).
    expect(listThreadsPage).toHaveBeenCalledTimes(1);
    expect(listThreadsPage.mock.calls[0]![0]).toBe("chat");
    expect(h.current.threads.map(t => t.id).sort()).toEqual(["t1", "t2"]);
    expect(h.current.activeThreadId).toBe("t1");
    expect(h.current.activeThread?.id).toBe("t1");
    expect(h.current.activeWorkspace?.id).toBe("w1");
    expect(h.current.activeThreads.map(t => t.id).sort()).toEqual(["t1", "t2"]);
    // Active thread prefetches agent state.
    expect(prefetchAgentState).toHaveBeenCalledWith("t1");
    h.unmount();
  });

  it("asks for the pinned shortcut rows separately and whole", async () => {
    listPinnedThreads.mockResolvedValue([thread("pin")]);
    listPinnedWorkspaces.mockResolvedValue([{ ...workspace, pinned: true } as StoredWorkspace]);
    const h = await mountStore();
    expect(listPinnedThreads).toHaveBeenCalledWith("recent");
    expect(h.current.threads.map(t => t.id)).toContain("pin");
    expect(h.current.workspaces.map(w => w.id)).toContain("w1");
    h.unmount();
  });

  it("does not overwrite a fresh thread's draft selection with null agent state", async () => {
    const fresh = thread("fresh", "w1", "active", null);
    listThreadsPage.mockResolvedValue(pageOf([fresh]));
    getRecentOrCreateDefaultThread.mockResolvedValue(fresh);

    const h = await mountStore();

    expect(h.current.activeThread?.id).toBe("fresh");
    expect(prefetchAgentState).not.toHaveBeenCalled();
    h.unmount();
  });

  it("surfaces a bootstrap failure as storeError", async () => {
    initializeAppStore.mockRejectedValue(new Error("db corrupt"));
    const h = await mountStore();
    expect(h.current.storeError).toBe("db corrupt");
    expect(h.current.loadingStore).toBe(false);
    h.unmount();
  });

  it("stays silent when the bootstrap fails after the store was torn down", async () => {
    // A failure that arrives after unmount must not be written into the dead
    // hook's state (nor replace a newer mount's error with a stale one). The
    // bootstrap is parked mid-flight, the hook is unmounted, and only then does
    // the store reject.
    let failBootstrap!: (error: Error) => void;
    getRecentOrCreateDefaultThread.mockReturnValue(new Promise((_resolve, reject) => {
      failBootstrap = reject;
    }));

    const h = renderHook(() => useThreadStore());
    await act(async () => {
      await Promise.resolve();
    });
    expect(h.current.loadingStore).toBe(true);

    h.unmount();

    await act(async () => {
      failBootstrap(new Error("db corrupt"));
      await Promise.resolve();
      await Promise.resolve();
    });

    // The hook is gone; nothing threw and no state was written back into it.
    expect(h.current.storeError).toBeNull();
  });

  it("refreshStore prefers the requested id, then the current, then keeps it", async () => {
    const h = await mountStore();
    // Prefer the requested id.
    await act(async () => {
      await h.current.refreshStore("t2");
    });
    expect(h.current.activeThreadId).toBe("t2");
    // An unknown requested id keeps the current selection.
    await act(async () => {
      await h.current.refreshStore("nope");
    });
    expect(h.current.activeThreadId).toBe("t2");
    h.unmount();
  });

  it("refreshStore drops a conversation its pages no longer return", async () => {
    const h = await mountStore();
    // The chat page now returns only t1 (t2 was archived elsewhere); the open
    // conversation is t2, which the refreshed rows do not hold — the store
    // keeps it addressable rather than selecting a stranger, but the archived
    // row itself leaves the visible set.
    h.current.setActiveThreadId("t1");
    listThreadsPage.mockResolvedValue(pageOf([thread("t1")]));
    await act(async () => {
      await h.current.refreshStore();
    });
    expect(h.current.threads.map(t => t.id)).toEqual(["t1"]);
    expect(h.current.activeThreadId).toBe("t1");
    h.unmount();
  });

  /**
   * A row a page stops returning is not the same evidence as a deleted row.
   *
   * Archiving leaves the open conversation addressable (the detail stays on
   * screen, read-only), which is why the store holds a row its scopes no longer
   * return. The delete path is the one caller that says otherwise — without
   * that distinction the two cases are indistinguishable, and the next two
   * tests are the bug that distinction fixes.
   */
  it("keeps the open conversation addressable when a refresh only lost its page", async () => {
    const h = await mountStore();
    expect(h.current.activeThreadId).toBe("t1");
    listThreadsPage.mockResolvedValue(pageOf([thread("t2")]));
    await act(async () => {
      await h.current.refreshStore();
    });
    expect(h.current.threads.map(t => t.id).sort()).toEqual(["t1", "t2"]);
    expect(h.current.activeThreadId).toBe("t1");
    h.unmount();
  });

  /**
   * Deleting the conversation that is open.
   *
   * Reported as "deleting the conversation I am reading leaves its row in the
   * sidebar and its history on screen": the delete removed the row in the
   * database, and the refresh that followed put it back — the store read "the
   * page does not return the open conversation" as "still open, just off this
   * page" and revived the row it was told was deleted.
   */
  it("deleting the open conversation drops its row and opens the nearest remaining one", async () => {
    const h = await mountStore();
    expect(h.current.activeThreadId).toBe("t1");
    // The page after the delete: t1 is gone. t9 is more recent but lives in
    // another workspace, so the fallback stays where the reader was working.
    listThreadsPage.mockResolvedValue(pageOf([
      { ...thread("t2", "w1"), lastMessageAt: 10 } as StoredThread,
      { ...thread("t9", "w2"), lastMessageAt: 99 } as StoredThread,
    ]));
    await act(async () => {
      await h.current.refreshStore(undefined, { removedThreadIds: ["t1"] });
    });
    expect(h.current.threads.map(t => t.id).sort()).toEqual(["t2", "t9"]);
    expect(h.current.activeThreadId).toBe("t2");
    expect(h.current.activeThread?.id).toBe("t2");
    h.unmount();
  });

  it("deleting the open conversation with nothing left opens nothing", async () => {
    const h = await mountStore();
    listThreadsPage.mockResolvedValue(pageOf([]));
    await act(async () => {
      await h.current.refreshStore(undefined, { removedThreadIds: ["t1", "t2"] });
    });
    expect(h.current.threads).toEqual([]);
    expect(h.current.activeThreadId).toBeNull();
    expect(h.current.activeThread).toBeNull();
    h.unmount();
  });

  it("does not restore a deleted conversation from a late recent page or a stale selection", async () => {
    const h = await mountStore();
    const deleted = h.current.activeThread!;
    let release!: (page: ReturnType<typeof pageOf>) => void;
    listThreadsPage.mockReturnValueOnce(new Promise<ReturnType<typeof pageOf>>((resolve) => {
      release = resolve;
    }));
    act(() => h.current.ensureScope("recent"));
    listThreadsPage.mockResolvedValue(pageOf([thread("t2")]));
    await act(async () => {
      await h.current.refreshStore(undefined, { removedThreadIds: [deleted.id] });
    });
    expect(h.current.activeThreadId).toBe("t2");
    await act(async () => release(pageOf([deleted, thread("t3")])));
    expect(h.current.threads.map(t => t.id).sort()).toEqual(["t2", "t3"]);
    expect(h.current.recentThreadIds?.has(deleted.id)).toBe(false);
    act(() => h.current.selectThread(deleted));
    expect(h.current.activeThreadId).toBe("t2");
    expect(h.current.threads).not.toContain(deleted);
    h.unmount();
  });

  it("keeps a deleted open thread removed when a later refresh races it", async () => {
    const h = await mountStore();
    let releaseFirst!: (page: ReturnType<typeof pageOf>) => void;
    listThreadsPage.mockReturnValueOnce(new Promise<ReturnType<typeof pageOf>>((resolve) => {
      releaseFirst = resolve;
    }));
    listThreadsPage.mockResolvedValue(pageOf([thread("t2")]));
    let firstRefresh!: Promise<void>;
    act(() => {
      firstRefresh = h.current.refreshStore(undefined, { removedThreadIds: ["t1"] });
    });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(listThreadsPage).toHaveBeenCalledTimes(2);
    await act(async () => {
      await h.current.refreshStore();
    });
    expect(h.current.threads.map(t => t.id)).toEqual(["t2"]);
    expect(h.current.activeThreadId).toBe("t2");
    await act(async () => {
      releaseFirst(pageOf([thread("t2")]));
      await firstRefresh;
    });
    h.unmount();
  });

  /**
   * Archiving the conversation that is open.
   *
   * The archive leaves the row in the database, so no listing contradicts the
   * refresh — and the store's own rule for that ambiguity ("not on this page,
   * still open") held the shelved conversation as the current one: its row
   * stayed in the active list and its history stayed on screen while nothing in
   * the sidebar pointed at it any more. The caller that archives has to say so.
   */
  it("archiving the open conversation drops its row and opens the nearest remaining one", async () => {
    const h = await mountStore();
    expect(h.current.activeThreadId).toBe("t1");
    // The pages after the archive: t1 is off them. t9 is more recent but lives
    // in another workspace, so the column stays where the reader was working.
    listThreadsPage.mockResolvedValue(pageOf([
      { ...thread("t2", "w1"), lastMessageAt: 10 } as StoredThread,
      { ...thread("t9", "w2"), lastMessageAt: 99 } as StoredThread,
    ]));
    await act(async () => {
      await h.current.refreshStore(undefined, { archivedThreadIds: ["t1"] });
    });
    expect(h.current.threads.map(t => t.id).sort()).toEqual(["t2", "t9"]);
    expect(h.current.activeThreads.map(t => t.id)).not.toContain("t1");
    expect(h.current.activeThreadId).toBe("t2");
    expect(h.current.activeThread?.id).toBe("t2");
    h.unmount();
  });

  it("archiving the open conversation moves off it even when a listing still returns it", async () => {
    // A conversation kept in the active stretch by a run another client started
    // is returned by `listActiveThreads` with its archived status. It is still
    // off the list the reader is reading, so the column must not stay on it.
    listActiveThreads.mockResolvedValue([thread("t1", "w1", "archived")]);
    const h = await mountStore();
    listThreadsPage.mockResolvedValue(pageOf([thread("t2")]));
    await act(async () => {
      await h.current.refreshStore(undefined, { archivedThreadIds: ["t1"] });
    });
    expect(h.current.threads.find(t => t.id === "t1")?.status).toBe("archived");
    expect(h.current.activeThreadId).toBe("t2");
    h.unmount();
  });

  it("archiving the open conversation with nothing left opens nothing", async () => {
    const h = await mountStore();
    listThreadsPage.mockResolvedValue(pageOf([]));
    await act(async () => {
      await h.current.refreshStore(undefined, { archivedThreadIds: ["t1", "t2"] });
    });
    expect(h.current.threads).toEqual([]);
    expect(h.current.activeThreadId).toBeNull();
    expect(h.current.activeThread).toBeNull();
    h.unmount();
  });

  /**
   * Archiving the workspace that holds the open conversation.
   *
   * Found by the UI harness: archiving a workspace from the rail removed its row
   * and wrote `archived_at`, left the rail's active workspaces correct — and the
   * conversation inside it kept the main area. The members' own statuses never
   * change (the *container* leaves the lists, by JOIN filter), so the refresh
   * that followed found exactly the "not on this page" evidence it treats as
   * "still open, read-only" and held the row it should have dropped. Nothing in
   * a listing can contradict that, so the caller names the workspace.
   */
  it("archiving a workspace takes its conversations off the list and moves the column off them", async () => {
    const h = await mountStore();
    expect(h.current.threads.map(t => t.id).sort()).toEqual(["t1", "t2"]);
    expect(h.current.activeThreadId).toBe("t1");
    // After the archive no listing returns the workspace's rows; the most recent
    // survivor lives in another one, which is where the column goes.
    listThreadsPage.mockResolvedValue(pageOf([
      { ...thread("t9", "w2"), lastMessageAt: 99 } as StoredThread,
    ]));
    await act(async () => {
      await h.current.refreshStore(undefined, { archivedWorkspaceIds: ["w1"] });
    });
    expect(h.current.threads.map(t => t.id)).toEqual(["t9"]);
    expect(h.current.activeThreads.map(t => t.id)).toEqual(["t9"]);
    expect(h.current.activeThreadId).toBe("t9");
    expect(h.current.activeThread?.workspaceId).toBe("w2");
    h.unmount();
  });

  it("archiving a workspace drops its rows even when a listing still returns one", async () => {
    // The active stretch (and a pinned shortcut) is the one place a row can come
    // back from a listing for reasons of its own; the workspace it is filed in
    // still went away, so the row goes with it.
    const h = await mountStore();
    listActiveThreads.mockResolvedValue([thread("t1", "w1")]);
    listThreadsPage.mockResolvedValue(pageOf([]));
    await act(async () => {
      await h.current.refreshStore(undefined, { archivedWorkspaceIds: ["w1"] });
    });
    expect(h.current.threads.map(t => t.id)).not.toContain("t1");
    expect(h.current.activeThreadId).toBeNull();
    h.unmount();
  });

  it("restoring a workspace lists its conversations again without re-opening one", async () => {
    const h = await mountStore();
    listThreadsPage.mockResolvedValue(pageOf([thread("t9", "w2")]));
    await act(async () => {
      await h.current.refreshStore(undefined, { archivedWorkspaceIds: ["w1"] });
    });
    expect(h.current.activeThreadId).toBe("t9");

    // The restore writes nothing either: the pages simply return the rows that
    // were being filtered out, which is all the store needs to draw them again.
    // The column stays where the archive put it rather than jumping back.
    listThreadsPage.mockResolvedValue(pageOf([thread("t1", "w1"), thread("t9", "w2")]));
    await act(async () => {
      await h.current.refreshStore();
    });
    expect(h.current.threads.map(t => t.id).sort()).toEqual(["t1", "t9"]);
    expect(h.current.activeThreadId).toBe("t9");
    h.unmount();
  });

  it("deleting a workspace takes its conversations off the list too", async () => {
    const h = await mountStore();
    listThreadsPage.mockResolvedValue(pageOf([]));
    await act(async () => {
      await h.current.refreshStore(undefined, { removedWorkspaceIds: ["w1"] });
    });
    expect(h.current.threads).toEqual([]);
    expect(h.current.activeThreadId).toBeNull();
    h.unmount();
  });

  it("drops a stale refreshStore response when a newer one is in flight", async () => {
    const h = await mountStore();
    let resolveSlow: ((value: unknown) => void) | null = null;
    let slowParked = false;
    listThreadsPage.mockImplementationOnce(() => new Promise((resolve) => {
      resolveSlow = resolve;
      slowParked = true;
    }));
    const slow = h.current.refreshStore("t2");
    // Let the slow refresh reach its page request (it awaits the pinned rows,
    // the workspace page and the active stretch first).
    for (let i = 0; i < 20; i += 1)
      await flushAsync();
    expect(slowParked).toBe(true);

    // A newer refresh supersedes the slow one.
    listThreadsPage.mockResolvedValue(pageOf([thread("t1")]));
    await act(async () => {
      await h.current.refreshStore("t1");
    });
    expect(h.current.activeThreadId).toBe("t1");
    // Now resolve the stale one — it must not overwrite the newer state.
    await act(async () => {
      resolveSlow!(pageOf([thread("t2")]));
      await slow;
    });
    expect(h.current.activeThreadId).toBe("t1");
    h.unmount();
  });

  /**
   * A re-list brings the workspace list with it, pin included.
   *
   * The rail orders its workspace groups by `pinned` and draws the marker from
   * the same flag, and a pin written on *another* machine — a phone pinning one
   * of this desktop's workspaces — reaches this window through the backend's
   * invalidation and this read. One that refreshed only the threads would leave
   * the group in its old place, unmarked, on the machine that owns it.
   */
  it("re-reads the workspace list, pin and all", async () => {
    const h = await mountStore();
    expect(h.current.workspaces).toEqual([workspace]);
    listWorkspacesPage.mockResolvedValue(workspacesPageOf([]));
    listPinnedWorkspaces.mockResolvedValue([{ ...workspace, pinned: true } as StoredWorkspace]);
    await act(async () => {
      await h.current.refreshStore();
    });
    expect(h.current.workspaces).toEqual([{ ...workspace, pinned: true }]);
    h.unmount();
  });

  /**
   * The recent view's own stream.
   *
   * Reported as "after a restart the recent list is missing most of my
   * conversations": the view ranked only the rows some *other* scope had
   * loaded (`chat`'s first page of ten roots, plus whatever workspace group was
   * expanded), and never asked for the one stream that spans the store. These
   * cases pin both halves of the fix down — the stream is requested, and it is
   * paged by the size its own control promises.
   */
  describe("the recent view's stream", () => {
    /**
     * `count` conversations from `offset`, as one page of roots.
     *
     * `total` is the whole stream's size, which the host reports with every page
     * (it describes the scope, not the page).
     */
    function recentPage(count: number, nextCursor: string | null, total: number, offset = 0) {
      return pageOf(
        Array.from({ length: count }, (_, index) => thread(`r${offset + index}`)),
        nextCursor,
        total,
      );
    }

    it("asks for the recent scope, thirty roots at a time", async () => {
      const h = await mountStore();
      listThreadsPage.mockClear();
      listThreadsPage.mockResolvedValue(recentPage(RECENT_PAGE_SIZE, null, RECENT_PAGE_SIZE));

      act(() => {
        h.current.ensureScope("recent");
      });
      await flushAsync();
      await flushAsync();

      expect(listThreadsPage).toHaveBeenCalledTimes(1);
      expect(listThreadsPage.mock.calls[0]![0]).toBe("recent");
      expect(listThreadsPage.mock.calls[0]![1]).toBeNull();
      // Thirty, not the tree's ten: the page is what the view's control names.
      expect(listThreadsPage.mock.calls[0]![2]).toBe(RECENT_PAGE_SIZE);
      // The stream holds its own rows, and only its own: the chat page's rows
      // are in the store but are not what this view draws.
      expect(h.current.recentThreadIds?.size).toBe(RECENT_PAGE_SIZE);
      expect(h.current.recentThreadIds?.has("t1")).toBe(false);
      h.unmount();
    });

    it("keeps the stream's own count and reveals all of it on one request", async () => {
      const h = await mountStore();
      listThreadsPage.mockReset();
      listThreadsPage
        .mockResolvedValueOnce(recentPage(RECENT_PAGE_SIZE, "cursor-1", 62))
        .mockResolvedValueOnce(recentPage(RECENT_PAGE_SIZE, "cursor-2", 62, RECENT_PAGE_SIZE))
        .mockResolvedValueOnce(recentPage(2, null, 62, 60));

      act(() => {
        h.current.ensureScope("recent");
      });
      await flushAsync();
      await flushAsync();

      // One page is in; the scope says where the stream ends, so the control can
      // name the real remainder instead of the loaded part.
      expect(h.current.scopeRemaining("recent")).toBe(32);

      await act(async () => {
        await h.current.loadRemaining("recent");
      });

      // Every page behind that one control, and the count is now zero.
      expect(listThreadsPage.mock.calls.map(call => call[1])).toEqual([null, "cursor-1", "cursor-2"]);
      expect(h.current.scopeRemaining("recent")).toBe(0);
      expect(h.current.scopeHasMore("recent")).toBe(false);
      expect(h.current.recentThreadIds?.size).toBe(62);
      h.unmount();
    });

    it("reports no stream at all until it is started", async () => {
      // The list must not read "empty" because nobody asked for it yet: absent
      // means "draw what you were handed", not "there is nothing".
      const h = await mountStore();
      expect(h.current.recentThreadIds).toBeUndefined();
      expect(h.current.scopeRemaining("recent")).toBe(0);
      h.unmount();
    });

    it("keeps a stream the reader opened while bootstrap was still running", async () => {
      // A window restored on the recent view asks for its stream at mount, which
      // is while bootstrap's own first pages are still in flight. The request
      // must not be thrown away — the view asks once per mount, so losing it left
      // the list on the chat page's rows until the reader switched views.
      let finishBootstrap: () => void = () => {};
      initializeAppStore.mockImplementation(() => new Promise<void>((resolve) => {
        finishBootstrap = resolve;
      }));
      listThreadsPage.mockImplementation((scope: unknown) => Promise.resolve(
        scope === "recent"
          ? recentPage(RECENT_PAGE_SIZE, "cursor-1", 62)
          : pageOf([thread("t1"), thread("t2")]),
      ));

      const h = renderHook(() => useThreadStore());
      act(() => {
        h.current.ensureScope("recent");
      });
      await flushAsync();
      // Held, not asked: the database this page is read from is not open yet.
      expect(listThreadsPage.mock.calls.filter(call => call[0] === "recent")).toHaveLength(0);

      finishBootstrap();
      await flushAsync();
      await flushAsync();
      await flushAsync();

      // The view draws its own page, still knows how much it holds back, and the
      // rows it read are in the store behind it.
      expect(h.current.recentThreadIds?.size).toBe(RECENT_PAGE_SIZE);
      expect(h.current.scopeRemaining("recent")).toBe(62 - RECENT_PAGE_SIZE);
      expect(h.current.threads.filter(thread => thread.id.startsWith("r"))).toHaveLength(RECENT_PAGE_SIZE);
      h.unmount();
    });

    it("keeps the rows a push brought in while bootstrap was still running", async () => {
      // Bootstrap contributes its first pages; it does not get to drop what a
      // refresh already merged (a `threads-updated` push lands during startup).
      let finishBootstrap: (recent: StoredThread) => void = () => {};
      getRecentOrCreateDefaultThread.mockImplementation(() => new Promise<StoredThread>((resolve) => {
        finishBootstrap = resolve;
      }));
      // Consumed by the push's refresh, not by bootstrap's own read.
      listPinnedThreads.mockResolvedValueOnce([thread("imported")]).mockResolvedValue([]);

      const h = renderHook(() => useThreadStore());
      await act(async () => {
        await h.current.refreshStore();
      });
      expect(h.current.threads.map(thread => thread.id)).toContain("imported");

      finishBootstrap(thread("t1"));
      await flushAsync();
      await flushAsync();

      expect(h.current.threads.map(thread => thread.id)).toContain("imported");
      h.unmount();
    });
  });

  it("can reopen a scope after its first page failed", async () => {
    const h = await mountStore();
    listThreadsPage.mockRejectedValueOnce(new Error("offline")).mockResolvedValueOnce(pageOf([thread("retried")]));
    act(() => h.current.ensureScope("recent"));
    await flushAsync();
    act(() => h.current.ensureScope("recent"));
    await flushAsync();
    expect(h.current.threads.map(row => row.id)).toContain("retried");
    h.unmount();
  });

  it("ensureScope starts a scope exactly once", async () => {
    const h = await mountStore();
    listThreadsPage.mockResolvedValue(pageOf([]));
    act(() => {
      h.current.ensureScope("workspace:w1");
    });
    await flushAsync();
    act(() => {
      h.current.ensureScope("workspace:w1");
    });
    await flushAsync();
    const calls = listThreadsPage.mock.calls.filter(call => call[0] === "workspace:w1");
    expect(calls).toHaveLength(1);
    h.unmount();
  });

  it("reduces a thread-runtime-updated batch into run statuses", async () => {
    const h = await mountStore();
    act(() => {
      listeners.get("thread-runtime-updated")?.({
        payload: { updates: [
          { threadId: "t1", runId: "r1", revision: 5, status: "running", resetProjection: false },
          { threadId: "t2", runId: "r2", revision: 6, status: "completed", resetProjection: false },
        ] },
      });
    });
    expect(h.current.threadRunStatuses.t1).toMatchObject({ runId: "r1", status: "running" });
    expect(h.current.threadRunStatuses.t2).toMatchObject({ runId: "r2", status: "completed" });
    h.unmount();
  });

  it("patches one row's activity stamp from the backend push", async () => {
    listThreadsPage.mockResolvedValue(pageOf([
      { ...thread("t1"), lastMessageAt: 100 } as unknown as StoredThread,
      { ...thread("t2"), lastMessageAt: 200 } as unknown as StoredThread,
    ]));
    const h = await mountStore();

    act(() => {
      listeners.get("thread-activity-updated")?.({ payload: { threadId: "t1", lastMessageAt: 900 } });
    });
    // The row is patched (its age label and place both read this), and the
    // entries this app did not name keep their values.
    const stamps = h.current.threads
      .filter(t => t.id === "t1" || t.id === "t2")
      .map(t => [t.id, t.lastMessageAt]);
    expect(stamps).toEqual([["t1", 900], ["t2", 200]]);

    // A push never reloads the store: the list is patched in place, so the
    // reader's list is not rebuilt (and SQLite is not re-read) per second.
    expect(listThreadsPage).toHaveBeenCalledTimes(1);

    // An equal or older stamp, and a thread this list does not hold, keep the
    // array's identity so React skips the render.
    const unchanged = h.current.threads;
    act(() => {
      listeners.get("thread-activity-updated")?.({ payload: { threadId: "t1", lastMessageAt: 900 } });
      listeners.get("thread-activity-updated")?.({ payload: { threadId: "t1", lastMessageAt: 500 } });
      listeners.get("thread-activity-updated")?.({ payload: { threadId: "gone", lastMessageAt: 900 } });
    });
    expect(h.current.threads).toBe(unchanged);
    expect(listThreadsPage).toHaveBeenCalledTimes(1);
    h.unmount();
  });

  it("applies the initial streaming snapshot and later pushes", async () => {
    listStreamingThreadIds.mockResolvedValue(["t1"]);
    const h = await mountStore();
    await flushAsync();
    expect(h.current.threadStreamingStatuses).toEqual({ t1: true });

    // A push with the streaming set changes it; a stale revision is ignored;
    // an identical set keeps object identity.
    act(() => {
      listeners.get("thread-streaming-updated")?.({ payload: { revision: 2, threadIds: ["t1", "t2"] } });
    });
    expect(h.current.threadStreamingStatuses).toEqual({ t1: true, t2: true });
    const same = h.current.threadStreamingStatuses;
    act(() => {
      listeners.get("thread-streaming-updated")?.({ payload: { revision: 1, threadIds: ["t9"] } });
    });
    expect(h.current.threadStreamingStatuses).toEqual({ t1: true, t2: true });
    act(() => {
      listeners.get("thread-streaming-updated")?.({ payload: { revision: 3, threadIds: ["t1", "t2"] } });
    });
    expect(h.current.threadStreamingStatuses).toBe(same);
    h.unmount();
  });

  it("discards the streaming snapshot when a push beat it", async () => {
    let resolveSnapshot!: (ids: string[]) => void;
    listStreamingThreadIds.mockImplementation(
      () => new Promise<string[]>((resolve) => {
        resolveSnapshot = resolve;
      }),
    );
    const h = renderHook(() => useThreadStore());
    await flushAsync();
    await flushAsync();
    act(() => {
      listeners.get("thread-streaming-updated")?.({ payload: { revision: 1, threadIds: ["t2"] } });
    });
    await act(async () => {
      resolveSnapshot(["t1"]);
      await Promise.resolve();
    });
    await flushAsync();
    expect(h.current.threadStreamingStatuses).toEqual({ t2: true });
    h.unmount();
  });

  it("reconciles run statuses on the polling tick, keeping entries on failure", async () => {
    vi.useFakeTimers();
    const h = renderHook(() => useThreadStore());
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    // First tick: infos for t1 only.
    listLatestRunInfos.mockResolvedValue([
      { threadId: "t1", runId: "r1", status: "running", endedAt: null },
    ]);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(h.current.threadRunStatuses.t1).toMatchObject({ runId: "r1", status: "running" });

    // A failing batch keeps the previous statuses.
    listLatestRunInfos.mockRejectedValue(new Error("ipc"));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(h.current.threadRunStatuses.t1).toMatchObject({ runId: "r1" });

    // Unchanged snapshot keeps object identity (no re-render).
    listLatestRunInfos.mockResolvedValue([
      { threadId: "t1", runId: "r1", status: "running", endedAt: null },
    ]);
    const before = h.current.threadRunStatuses;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(h.current.threadRunStatuses).toBe(before);
    h.unmount();
    vi.useRealTimers();
  });

  /**
   * A settled run carries a fact the push does not spell out: whether its reply
   * closed with a choice card (`offersChoice` on the row). The push is what says
   * "this run just ended", and the row read that follows is what puts the mark
   * on the rail — instead of the reader waiting up to the reconciliation pass for
   * a conversation they never opened.
   */
  it("re-reads a settled run's row so a reply that offered a choice is marked", async () => {
    const h = await mountStore();
    listLatestRunInfos.mockResolvedValue([
      { threadId: "t1", runId: "r2", status: "completed", endedAt: 5, offersChoice: true },
    ]);
    act(() => {
      listeners.get("thread-runtime-updated")?.({
        payload: {
          updates: [{ threadId: "t1", revision: 2, runId: "r2", status: "completed", resetProjection: false }],
        },
      });
    });
    await flushAsync();
    expect(h.current.threadRunStatuses.t1).toMatchObject({
      offersChoice: true,
      runId: "r2",
      status: "completed",
    });
    // A settling run that offered nothing clears any earlier mark, because the
    // row's own value is what the list draws.
    listLatestRunInfos.mockResolvedValue([
      { threadId: "t1", runId: "r3", status: "completed", endedAt: 9, offersChoice: false },
    ]);
    act(() => {
      listeners.get("thread-runtime-updated")?.({
        payload: {
          updates: [{ threadId: "t1", revision: 3, runId: "r3", status: "completed", resetProjection: false }],
        },
      });
    });
    await flushAsync();
    expect(h.current.threadRunStatuses.t1).toMatchObject({ offersChoice: false, runId: "r3" });
    h.unmount();
  });

  /**
   * A mark that moves with no status moving. Declining a choice card (§5.9.4)
   * clears `offers_choice` on the run row while the run stays `completed`, so no
   * runtime push announces it and the 30 s pass is the only other reader. The
   * host raises `remote-activity` for that write; the rows are re-read here, so
   * the rail's badge goes when the card is declined rather than up to half a
   * minute later.
   */
  it("re-reads run rows on remote activity so a declined choice's mark goes", async () => {
    const h = await mountStore();
    listLatestRunInfos.mockResolvedValue([
      { threadId: "t1", runId: "r2", status: "completed", endedAt: 5, offersChoice: true },
    ]);
    act(() => {
      listeners.get("thread-runtime-updated")?.({
        payload: {
          updates: [{ threadId: "t1", revision: 2, runId: "r2", status: "completed", resetProjection: false }],
        },
      });
    });
    await flushAsync();
    expect(h.current.threadRunStatuses.t1).toMatchObject({ offersChoice: true, status: "completed" });

    // The row changed and its status did not: nothing but a re-read reports it.
    listLatestRunInfos.mockClear();
    listLatestRunInfos.mockResolvedValue([
      { threadId: "t1", runId: "r2", status: "completed", endedAt: 5, offersChoice: false },
    ]);
    act(() => {
      listeners.get("remote-activity")?.({ payload: "t1" });
    });
    await flushAsync();
    expect(listLatestRunInfos).toHaveBeenCalled();
    expect(h.current.threadRunStatuses.t1).toMatchObject({
      offersChoice: false,
      runId: "r2",
      status: "completed",
    });
    h.unmount();
  });

  it("drops a stale reconciliation response when a push invalidated it", async () => {
    vi.useFakeTimers();
    const h = renderHook(() => useThreadStore());
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    let resolveInfos!: (value: unknown) => void;
    listLatestRunInfos.mockImplementation(() => new Promise((resolve) => {
      resolveInfos = resolve;
    }));
    // A tick starts, and then a push for the same thread arrives.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    act(() => {
      listeners.get("thread-runtime-updated")?.({
        payload: { updates: [{ threadId: "t1", runId: "r9", revision: 9, status: "running", resetProjection: false }] },
      });
    });
    await act(async () => {
      resolveInfos([{ threadId: "t1", runId: "r1", status: "completed", endedAt: 1 }]);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(h.current.threadRunStatuses.t1).toMatchObject({ runId: "r9" });
    h.unmount();
    vi.useRealTimers();
  });

  it("clears statuses when no active threads remain", async () => {
    const h = await mountStore();
    act(() => {
      listeners.get("thread-runtime-updated")?.({
        payload: { updates: [{ threadId: "t1", runId: "r1", revision: 5, status: "running", resetProjection: false }] },
      });
    });
    expect(h.current.threadRunStatuses.t1).toBeDefined();
    listThreadsPage.mockResolvedValue(pageOf([thread("t1", "w1", "archived")]));
    await act(async () => {
      await h.current.refreshStore();
    });
    expect(h.current.threadRunStatuses).toEqual({});
    expect(h.current.threadStreamingStatuses).toEqual({});
    h.unmount();
  });

  it("resolves a chat's own workspace by id instead of falling back to a user one", async () => {
    // A chat's workspace is `temporary`, so the rail's user-only list can never
    // hold it. Reading it by id is what keeps the Files tab on the chat's own
    // scratch directory — the fallback drew somebody else's folder there.
    const h = await mountStore();
    const scratch = { id: "w-chat", kind: "temporary", name: "Chat", path: "/scratch/chat" } as unknown as StoredWorkspace;
    listThreadsPage.mockResolvedValue(pageOf([thread("t1", "w-chat")]));
    listWorkspacesPage.mockResolvedValue(workspacesPageOf([workspace]));
    getWorkspace.mockResolvedValue(scratch);
    await act(async () => {
      await h.current.refreshStore("t1");
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(getWorkspace).toHaveBeenCalledWith("w-chat");
    expect(h.current.activeWorkspace?.path).toBe("/scratch/chat");
    h.unmount();
  });

  it("falls back to a user workspace only when the conversation names none", async () => {
    const h = await mountStore();
    listThreadsPage.mockResolvedValue(pageOf([thread("t1", "")]));
    listWorkspacesPage.mockResolvedValue(workspacesPageOf([workspace]));
    await act(async () => {
      await h.current.refreshStore("t1");
    });
    expect(h.current.activeWorkspace?.id).toBe("w1");
    h.unmount();
  });

  it("hands down no workspace when the conversation's own cannot be read", async () => {
    // The conversation names a workspace that no longer exists, and it is not in
    // the list either: a path is better absent than borrowed from another
    // conversation's folder.
    const h = await mountStore();
    listThreadsPage.mockResolvedValue(pageOf([thread("t1", "unknown-ws")]));
    listWorkspacesPage.mockResolvedValue(workspacesPageOf([workspace]));
    await act(async () => {
      await h.current.refreshStore("t1");
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(h.current.activeWorkspace).toBeNull();
    h.unmount();
  });

  it("ignores a bootstrap that resolves after unmount", async () => {
    let resolveThreads!: (value: unknown) => void;
    listThreadsPage.mockImplementationOnce(() => new Promise((resolve) => {
      resolveThreads = resolve;
    }));

    const h = renderHook(() => useThreadStore());
    // Let initializeAppStore and the recent-thread read settle, so the first
    // page request is the one still parked.
    await flushAsync();
    await flushAsync();

    h.unmount();

    await act(async () => {
      resolveThreads(pageOf([thread("t1")]));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(h.current.threads).toEqual([]);
  });

  it("selectThread makes a row the open conversation even when no page holds it", async () => {
    const h = await mountStore();
    const archived = thread("old", "w1", "archived");
    act(() => {
      h.current.selectThread(archived);
    });
    expect(h.current.activeThreadId).toBe("old");
    expect(h.current.activeThread?.id).toBe("old");
    h.unmount();
  });

  /**
   * The refusals and the bounds the store answers rather than hides.
   *
   * Each one is a way the outside world can fail a read — a directory that is
   * gone, a page that rejects, a listing that arrives behind a newer one — and
   * what the store must do about it: nothing borrowed, no cursor advanced over a
   * failed page, and no page from a read the reader has already replaced.
   */
  it("hands down no workspace when reading the conversation's own workspace fails", async () => {
    const h = await mountStore();
    listThreadsPage.mockResolvedValue(pageOf([thread("t1", "w-chat")]));
    listWorkspacesPage.mockResolvedValue(workspacesPageOf([workspace]));
    getWorkspace.mockRejectedValue(new Error("no such directory"));
    await act(async () => {
      await h.current.refreshStore("t1");
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(getWorkspace).toHaveBeenCalledWith("w-chat");
    expect(h.current.activeWorkspace).toBeNull();
    h.unmount();
  });

  it("keeps the failed page's cursor so the next attempt asks for it again", async () => {
    const h = await mountStore();
    listThreadsPage.mockReset();
    listThreadsPage.mockResolvedValueOnce(pageOf([thread("r0")], "cursor-1", 62));
    act(() => {
      h.current.ensureScope("recent");
    });
    await flushAsync();
    await flushAsync();
    const remaining = h.current.scopeRemaining("recent");

    listThreadsPage.mockRejectedValueOnce(new Error("db locked"));
    let failure: unknown = null;
    await act(async () => {
      try {
        await h.current.loadRemaining("recent");
      }
      catch (error) {
        failure = error;
      }
    });

    // The failure is the caller's to report, and the page it failed on is not
    // skipped: the cursor is where it was, and the scope is not left "loading".
    expect((failure as Error).message).toBe("db locked");
    expect(h.current.scopeRemaining("recent")).toBe(remaining);
    expect(h.current.scopeHasMore("recent")).toBe(true);

    listThreadsPage.mockResolvedValueOnce(pageOf([thread("r1")], null, 62));
    await act(async () => {
      await h.current.loadRemaining("recent");
    });
    expect(listThreadsPage.mock.calls[listThreadsPage.mock.calls.length - 1]![1]).toBe("cursor-1");
    h.unmount();
  });

  it("pages nothing for a scope nobody started", async () => {
    const h = await mountStore();
    listThreadsPage.mockClear();

    await act(async () => {
      await h.current.loadRemaining("recent");
    });

    // A control for a view that was never opened asks the store for nothing.
    expect(listThreadsPage).not.toHaveBeenCalled();
    h.unmount();
  });

  it("stops when a page hands back the cursor it was asked with", async () => {
    const h = await mountStore();
    listThreadsPage.mockReset();
    listThreadsPage.mockResolvedValue(pageOf([thread("r0")], "cursor-1", 62));
    act(() => {
      h.current.ensureScope("recent");
    });
    await flushAsync();
    await flushAsync();

    listThreadsPage.mockClear();
    await act(async () => {
      await h.current.loadRemaining("recent");
    });

    // The bound is the cursor refusing to move: one page, not five hundred.
    expect(listThreadsPage).toHaveBeenCalledTimes(1);
    h.unmount();
  });

  it("drops a refresh whose answer arrives after a newer one started", async () => {
    const h = await mountStore();
    let releaseFirst!: () => void;
    listActiveThreads.mockImplementationOnce(() => new Promise((resolve) => {
      releaseFirst = () => resolve([thread("stale")]);
    }));

    let first: Promise<void> = Promise.resolve();
    act(() => {
      first = h.current.refreshStore();
    });
    await flushAsync();
    await act(async () => {
      await h.current.refreshStore();
    });
    await act(async () => {
      releaseFirst();
      await first;
      await Promise.resolve();
    });

    // The older read answered late; what it read is not what the reader is
    // looking at any more.
    expect(h.current.threads.some(t => t.id === "stale")).toBe(false);
    h.unmount();
  });

  it("puts the restored conversation in the store when no page holds it", async () => {
    const restored = thread("restored", "w1");
    listThreadsPage.mockResolvedValue(pageOf([thread("t2")]));
    getRecentOrCreateDefaultThread.mockResolvedValue(restored);

    const h = await mountStore();

    // The session being restored is the one the window is about, so it is on
    // screen even though the page it would have come from did not list it.
    expect(h.current.threads.map(t => t.id)).toContain("restored");
    expect(h.current.activeThreadId).toBe("restored");
    h.unmount();
  });

  it("rebuilds the recent stream on a refresh, not just the rows", async () => {
    const h = await mountStore();
    listThreadsPage.mockReset();
    listThreadsPage.mockResolvedValue(pageOf([thread("r0")], null, 1));
    act(() => {
      h.current.ensureScope("recent");
    });
    await flushAsync();
    await flushAsync();
    expect(h.current.recentThreadIds?.has("r0")).toBe(true);

    listThreadsPage.mockResolvedValue(pageOf([thread("t1"), thread("t2")], null, 2));
    await act(async () => {
      await h.current.refreshStore();
    });

    // The stream is what a page returns now: a row it no longer holds leaves the
    // view with it, and the rows that came back are in it.
    expect(h.current.recentThreadIds?.has("r0")).toBe(false);
    expect(h.current.recentThreadIds?.has("t1")).toBe(true);
    h.unmount();
  });

  it("closes the conversation when a refresh is told nothing is open", async () => {
    const h = await mountStore();
    expect(h.current.activeThreadId).toBe("t1");

    await act(async () => {
      await h.current.refreshStore(null);
    });

    // `null` is "nothing is open", which is not "keep what is on screen".
    expect(h.current.activeThreadId).toBeNull();
    h.unmount();
  });

  it("says so when a refresh cannot read the store", async () => {
    const h = await mountStore();
    listThreadsPage.mockRejectedValue(new Error("disk gone"));

    await act(async () => {
      await h.current.refreshStore();
    });

    expect(h.current.storeError).toBe("disk gone");
    h.unmount();
  });

  it("keeps the open conversation a page omits while the store still holds it", async () => {
    const h = await mountStore();
    expect(h.current.activeThreadId).toBe("t1");

    listThreadsPage.mockResolvedValue(pageOf([thread("t2")]));
    await act(async () => {
      await h.current.refreshStore();
    });

    // A page is not the whole store: the open row stays, and with it the
    // selection — nothing was deleted, it is simply not on this page.
    expect(h.current.threads.map(t => t.id)).toContain("t1");
    expect(h.current.activeThreadId).toBe("t1");
    h.unmount();
  });
});
