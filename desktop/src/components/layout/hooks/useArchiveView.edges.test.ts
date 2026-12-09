// @vitest-environment jsdom
import type { StoredThread, StoredWorkspace } from "../../../integrations/storage/threadStore";
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { emitFutureEvent } from "../../../lib/futureEvents";
import { flushAsync, renderHook } from "../../../test/renderHook";

import { useArchiveView } from "./useArchiveView";

/**
 * The archived view's edge arms: the reads it skips, the read it repeats when
 * something else changes the shelf, and the walks that must stop.
 *
 * `useArchiveView.test.ts` covers the happy paging path (count the remainder,
 * walk it to the end). These are the arms that decide what happens when there
 * is nothing to read yet, when a read fails, and when a host hands back the
 * same cursor twice — the three ways a "load everything" control can hang.
 */

const listThreadsPage = vi.fn();
const listWorkspacesPage = vi.fn();

vi.mock("../../../integrations/storage/threadStore", () => ({
  listThreadsPage: (...args: unknown[]) => listThreadsPage(...args),
  listWorkspacesPage: (...args: unknown[]) => listWorkspacesPage(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => {}),
}));

function thread(id: string): StoredThread {
  return { id, title: id, status: "archived", mode: "chat" } as unknown as StoredThread;
}

function workspace(id: string): StoredWorkspace {
  return { id, kind: "user", name: id, path: `/${id}` } as unknown as StoredWorkspace;
}

function page(rows: StoredThread[], nextCursor: string | null, totalRoots: number) {
  return { threads: rows, nextCursor, totalRoots };
}

function workspacePage(rows: StoredWorkspace[], nextCursor: string | null) {
  return { workspaces: rows, nextCursor };
}

beforeEach(() => {
  listThreadsPage.mockReset();
  listWorkspacesPage.mockReset();
  listWorkspacesPage.mockResolvedValue(workspacePage([], null));
});

async function mountArchive() {
  const h = renderHook(() => useArchiveView());
  act(() => h.current.ensureLoaded());
  await flushAsync();
  await flushAsync();
  return h;
}

describe("useArchiveView before it has read anything", () => {
  it("skips both paging calls while no first page has arrived", async () => {
    const h = renderHook(() => useArchiveView());
    await act(async () => {
      await h.current.refresh();
      await h.current.loadMoreThreads();
      await h.current.loadMoreWorkspaces();
    });
    // Nothing loaded: a refresh would overwrite the empty state with an empty
    // page, and a "next page" has no cursor to read from.
    expect(listThreadsPage).not.toHaveBeenCalled();
    expect(listWorkspacesPage).not.toHaveBeenCalled();
    expect(h.current.hasMoreThreads).toBe(false);
    expect(h.current.hasMoreWorkspaces).toBe(false);
    h.unmount();
  });
});

describe("useArchiveView and a shelf that changed underneath it", () => {
  it("re-reads both lists when an archive lands elsewhere in the shell", async () => {
    listThreadsPage.mockResolvedValue(page([thread("one")], null, 1));
    const h = await mountArchive();
    expect(h.current.threads.map(row => row.id)).toEqual(["one"]);

    listThreadsPage.mockResolvedValue(page([thread("two")], null, 1));
    await act(async () => {
      emitFutureEvent("archive-changed", undefined);
    });
    await flushAsync();
    await flushAsync();

    expect(listThreadsPage).toHaveBeenCalledTimes(2);
    expect(h.current.threads.map(row => row.id)).toEqual(["two"]);
    h.unmount();
  });
});

describe("useArchiveView's second page of workspaces", () => {
  it("walks the workspace list and then stops at its cursor", async () => {
    listWorkspacesPage
      .mockResolvedValueOnce(workspacePage([workspace("a")], "w2"))
      .mockResolvedValueOnce(workspacePage([workspace("b")], null));
    listThreadsPage.mockResolvedValue(page([], null, 0));

    const h = await mountArchive();
    expect(h.current.workspaces.map(row => row.id)).toEqual(["a"]);
    expect(h.current.hasMoreWorkspaces).toBe(true);

    await act(async () => {
      await h.current.loadMoreWorkspaces();
    });
    await flushAsync();

    const calls = listWorkspacesPage.mock.calls;
    expect(calls[calls.length - 1]).toEqual([true, "w2", 10]);
    expect(h.current.workspaces.map(row => row.id)).toEqual(["a", "b"]);
    expect(h.current.hasMoreWorkspaces).toBe(false);
    h.unmount();
  });
});

describe("useArchiveView when a group's read fails", () => {
  it("draws the group empty instead of retrying for ever", async () => {
    listThreadsPage.mockResolvedValue(page([], null, 0));
    const h = await mountArchive();

    listThreadsPage.mockRejectedValueOnce(new Error("host went away"));
    act(() => h.current.ensureWorkspaceThreads("w-broken"));
    await flushAsync();
    await flushAsync();

    expect(h.current.workspaceThreads["w-broken"]).toEqual([]);
    expect(h.current.workspaceNextCursor["w-broken"]).toBeNull();
    // One attempt: a failed read is not re-asked on the next render.
    expect(listThreadsPage).toHaveBeenCalledTimes(2);
    h.unmount();
  });
});

describe("useArchiveView's walks that must stop", () => {
  it("gives up when a host hands back the same conversation cursor", async () => {
    // A cursor that does not move would make "load all" loop until its 500-page
    // bound; the walk stops at the first repeat instead.
    listThreadsPage.mockResolvedValue(page([thread("stuck")], "same", 40));
    const h = await mountArchive();
    expect(h.current.threads).toHaveLength(1);

    await act(async () => {
      await h.current.loadAllThreads();
    });

    expect(listThreadsPage).toHaveBeenCalledTimes(2);
    h.unmount();
  });

  it("gives up when a host hands back the same workspace cursor", async () => {
    listThreadsPage.mockResolvedValue(page([], null, 0));
    const h = await mountArchive();

    listThreadsPage.mockResolvedValue(page([thread("stuck")], "same", 40));
    act(() => h.current.ensureWorkspaceThreads("w-stuck"));
    await flushAsync();
    await flushAsync();
    listThreadsPage.mockClear();

    await act(async () => {
      await h.current.loadAllWorkspaceThreads("w-stuck");
    });
    expect(listThreadsPage).toHaveBeenCalledTimes(1);
    h.unmount();
  });

  it("does not ask for a group's next page without a cursor", async () => {
    listThreadsPage.mockResolvedValue(page([thread("only")], null, 1));
    const h = await mountArchive();
    act(() => h.current.ensureWorkspaceThreads("w-done"));
    await flushAsync();
    await flushAsync();
    listThreadsPage.mockClear();

    await act(async () => {
      await h.current.loadMoreWorkspaceThreads("w-done");
    });
    expect(listThreadsPage).not.toHaveBeenCalled();
    h.unmount();
  });
});
