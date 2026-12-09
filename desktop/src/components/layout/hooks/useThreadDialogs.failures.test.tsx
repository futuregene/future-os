// @vitest-environment jsdom
import type { StoredThread } from "../../../integrations/storage/threadStore";
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "../../../test/renderHook";
import { useThreadDialogs } from "./useThreadDialogs";

/**
 * The archive dialects' failure and re-entry arms.
 *
 * `useThreadDialogs.test.tsx` covers the happy paths. What is pinned here is
 * what a reader sees when a write is refused, when a click lands twice on a
 * dialog that is already submitting, and when the activity read that decides
 * "is anything running?" cannot be answered at all — the arm that must not turn
 * an unreadable list into a refusal to archive.
 */

const mocks = vi.hoisted(() => ({
  archiveThreadTree: vi.fn(),
  batchArchiveThreads: vi.fn(),
  listActiveThreads: vi.fn(),
  refreshStore: vi.fn(),
  stopThreads: vi.fn(),
}));

vi.mock("../../../integrations/storage/threadStore", () => ({
  archiveThreadTree: (...args: unknown[]) => mocks.archiveThreadTree(...args),
  batchArchiveThreads: (...args: unknown[]) => mocks.batchArchiveThreads(...args),
  batchDeleteThreads: vi.fn(),
  deleteThread: vi.fn(),
  generateThreadTitle: vi.fn(),
  getThreadCleanupSummary: vi.fn(),
  listActiveThreads: (...args: unknown[]) => mocks.listActiveThreads(...args),
  renameThread: vi.fn(),
  stopThreads: (...args: unknown[]) => mocks.stopThreads(...args),
}));

vi.mock("../../../integrations/agent/agentStateCache", () => ({
  invalidateAgentState: vi.fn(),
  prefetchAgentState: vi.fn(),
}));

function thread(id: string, overrides: Partial<StoredThread> = {}): StoredThread {
  return {
    id,
    agentSessionId: id,
    title: id,
    mode: "chat",
    workspaceId: `w-${id}`,
    status: "active",
    pinned: false,
    readonly: false,
    createdAt: 0,
    updatedAt: 0,
    ...overrides,
  };
}

function mount(
  rows: StoredThread[] = [],
  options: { cleanupPending?: boolean; onCleanupNoticeConfirmed?: () => void } = {},
) {
  return renderHook(() => useThreadDialogs({
    activeThreadId: "t1",
    archiveCleanupNoticePending: options.cleanupPending,
    onCleanupNoticeConfirmed: options.onCleanupNoticeConfirmed,
    refreshStore: mocks.refreshStore,
    threads: rows,
  }));
}

function toasts() {
  const seen: Array<{ message?: string; tone?: string }> = [];
  const capture = (event: Event) => seen.push((event as CustomEvent<{ message?: string; tone?: string }>).detail);
  window.addEventListener("futureos:toast", capture);
  return {
    seen,
    stop: () => window.removeEventListener("futureos:toast", capture),
  };
}

function deferred<T = unknown>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, reject, resolve };
}

beforeEach(() => {
  mocks.archiveThreadTree.mockReset().mockResolvedValue(undefined);
  mocks.batchArchiveThreads.mockReset().mockResolvedValue({ archivedCount: 1, skipped: [] });
  mocks.listActiveThreads.mockReset().mockResolvedValue([]);
  mocks.refreshStore.mockReset().mockResolvedValue(undefined);
  mocks.stopThreads.mockReset().mockResolvedValue(undefined);
});

describe("a failed single archive", () => {
  it("says so as a toast instead of leaving the row silently shelved", async () => {
    const toast = toasts();
    mocks.archiveThreadTree.mockRejectedValue(new Error("disk is read-only"));
    const harness = mount([thread("t1")]);

    await act(async () => {
      await harness.current.requestArchive(thread("t1"));
    });
    await act(async () => {
      await harness.current.confirmArchive();
    });

    expect(harness.current.archiveDialog).toBeNull();
    expect(toast.seen).toContainEqual({ message: "disk is read-only", tone: "error" });
    toast.stop();
    harness.unmount();
  });

  it("keeps the dialog open with the reason when the archive behind it fails", async () => {
    mocks.archiveThreadTree.mockRejectedValue(new Error("another host is archiving"));
    const harness = mount([thread("t1")], { cleanupPending: true });

    await act(async () => {
      await harness.current.requestArchive(thread("t1"));
    });
    expect(harness.current.archiveDialog?.cleanupNotice).toBe(true);

    await act(async () => {
      await harness.current.confirmArchive();
    });

    expect(harness.current.archiveDialog).toMatchObject({
      error: "another host is archiving",
      submitting: false,
    });
    harness.unmount();
  });

  it("runs one archive for a second confirm while the first is still writing", async () => {
    const pending = deferred();
    mocks.archiveThreadTree.mockReturnValue(pending.promise);
    const harness = mount([thread("t1")], { cleanupPending: true });
    await act(async () => {
      await harness.current.requestArchive(thread("t1"));
    });

    let first!: Promise<void>;
    act(() => {
      first = harness.current.confirmArchive();
    });
    await act(async () => {
      await harness.current.confirmArchive();
    });
    expect(mocks.archiveThreadTree).toHaveBeenCalledTimes(1);
    expect(harness.current.archiveDialog?.submitting).toBe(true);

    pending.resolve(undefined);
    await act(async () => {
      await first;
    });
    expect(harness.current.archiveDialog).toBeNull();
    harness.unmount();
  });
});

describe("a batch archive", () => {
  it("does nothing for an empty selection", async () => {
    const harness = mount([thread("t1")]);
    await act(async () => {
      await harness.current.archiveThreads([]);
    });
    expect(mocks.listActiveThreads).not.toHaveBeenCalled();
    expect(harness.current.batchArchiveDialog).toBeNull();
    harness.unmount();
  });

  it("acknowledges the cleanup notice only after the batch lands", async () => {
    const onCleanupNoticeConfirmed = vi.fn();
    const harness = mount([thread("t1")], { cleanupPending: true, onCleanupNoticeConfirmed });
    await act(async () => {
      await harness.current.archiveThreads([thread("t1")]);
    });
    await act(async () => {
      await harness.current.confirmBatchArchive();
    });
    expect(mocks.batchArchiveThreads).toHaveBeenCalledWith(["t1"]);
    expect(onCleanupNoticeConfirmed).toHaveBeenCalledOnce();
    expect(harness.current.batchArchiveDialog).toBeNull();
    harness.unmount();
  });

  it("runs one write for a second confirm while the batch is in flight", async () => {
    const pending = deferred<{ archivedCount: number; skipped: never[] }>();
    mocks.batchArchiveThreads.mockReturnValue(pending.promise);
    const harness = mount([thread("t1"), thread("t2")], { cleanupPending: true });
    await act(async () => {
      await harness.current.archiveThreads([thread("t1"), thread("t2")]);
    });
    expect(harness.current.batchArchiveDialog).not.toBeNull();

    let first!: Promise<void>;
    act(() => {
      first = harness.current.confirmBatchArchive();
    });
    await act(async () => {
      await harness.current.confirmBatchArchive();
    });
    expect(mocks.batchArchiveThreads).toHaveBeenCalledTimes(1);

    pending.resolve({ archivedCount: 2, skipped: [] });
    await act(async () => {
      await first;
    });
    expect(harness.current.batchArchiveDialog).toBeNull();
    harness.unmount();
  });

  it("keeps the batch dialog open with the reason when stopping a run fails", async () => {
    mocks.listActiveThreads.mockResolvedValue([thread("t2")]);
    mocks.stopThreads.mockRejectedValue(new Error("run would not stop"));
    const harness = mount([thread("t1"), thread("t2")]);
    await act(async () => {
      await harness.current.archiveThreads([thread("t1"), thread("t2")]);
    });
    expect(harness.current.batchArchiveDialog?.running.map(row => row.id)).toEqual(["t2"]);

    await act(async () => {
      await harness.current.confirmBatchArchive();
    });

    expect(mocks.batchArchiveThreads).not.toHaveBeenCalled();
    expect(harness.current.batchArchiveDialog).toMatchObject({
      error: "run would not stop",
      submitting: false,
    });
    harness.unmount();
  });
});

describe("an activity read that cannot be answered", () => {
  it("archives a single tree straight away rather than refusing on a failed read", async () => {
    mocks.listActiveThreads.mockRejectedValue(new Error("agent unreachable"));
    const harness = mount([thread("t1")]);

    await act(async () => {
      await harness.current.requestArchive(thread("t1"));
    });
    await act(async () => {
      await harness.current.confirmArchive();
    });

    // No dialog: an unreadable activity list is "nothing running", and the write
    // itself still refuses anything alive.
    expect(harness.current.archiveDialog).toBeNull();
    expect(mocks.archiveThreadTree).toHaveBeenCalledWith("t1");
    harness.unmount();
  });

  it("archives a batch straight away rather than refusing on a failed read", async () => {
    mocks.listActiveThreads.mockRejectedValue(new Error("agent unreachable"));
    const harness = mount([thread("t1"), thread("t2")]);

    await act(async () => {
      await harness.current.archiveThreads([thread("t1"), thread("t2")]);
    });

    expect(harness.current.batchArchiveDialog).toBeNull();
    expect(mocks.batchArchiveThreads).toHaveBeenCalledWith(["t1", "t2"]);
    harness.unmount();
  });
});
