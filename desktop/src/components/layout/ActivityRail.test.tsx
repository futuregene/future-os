// @vitest-environment jsdom
import type { ComponentProps } from "react";
import type { StoredThread, StoredWorkspace } from "../../integrations/storage/threadStore";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { flushAsync } from "../../test/renderHook";
import { ActivityRail } from "./ActivityRail";

vi.mock("../../integrations/skills/skillsClient", () => ({ listInstalledSkills: async () => [] }));
vi.mock("../../integrations/agent/agentStateCache", () => ({ useCachedAgentState: () => undefined }));
vi.mock("../../lib/useIsFullscreen", () => ({ useIsFullscreen: () => false }));
vi.mock("./hooks/usePendingApprovalCounts", () => ({ usePendingApprovalCounts: () => new Map() }));
vi.mock("../../lib/useFloatingScrollbar", () => ({
  useFloatingScrollbar: () => ({ scrollRef: { current: null }, scrollbar: { height: 0, top: 0, visible: false }, handleScroll: () => {}, handleThumbPointerDown: () => {} }),
}));

function thread(id: string, parentSessionId?: string): StoredThread {
  return { id, parentSessionId, agentSessionId: id, title: id, mode: "chat", workspaceId: id, status: "active", pinned: false, readonly: false, createdAt: 0, updatedAt: 0 };
}

/**
 * Toggle column (16) + gap (4) — the indent one tree level adds, and the offset
 * from a row's start to its title, mirroring ThreadListItem/PRODUCT.md §5.2.
 */
const TOGGLE_COLUMN = 20;

function workspaceThread(id: string, workspaceId: string): StoredThread {
  return { ...thread(id), mode: "workspace", workspaceId };
}

function storedWorkspace(
  id: string,
  name: string,
  extra: Partial<StoredWorkspace> = {},
): StoredWorkspace {
  return {
    id,
    name,
    kind: "user",
    path: `/tmp/${id}`,
    cleanupStatus: "active",
    createdAt: 0,
    updatedAt: 0,
    ...extra,
  };
}

function props(threads: StoredThread[]): ComponentProps<typeof ActivityRail> {
  return {
    active: "chat",
    expanded: true,
    activeThreadId: "root",
    threads,
    threadRunStatuses: {},
    threadStreamingStatuses: {},
    unreadThreadIds: new Set(),
    workspaces: [],
    skillIntroDismissed: true,
    onDismissSkillIntro: vi.fn(),
    onChange: vi.fn(),
    onBatchDeleteThreads: vi.fn(),
    onDeleteRemoteConversations: vi.fn(),
    onRemoteConversationDeleted: vi.fn(),
    onDeleteThread: vi.fn(),
    onNewChat: vi.fn(),
    onOpenModels: vi.fn(),
    onNewWorkspace: vi.fn(),
    onRenameThread: vi.fn(),
    onRenameWorkspace: vi.fn(),
    onDeleteWorkspace: vi.fn(),
    onRestoreThread: vi.fn(),
    onSelectWorkspace: vi.fn(),
    onSelectThread: vi.fn(),
    onTogglePinThread: vi.fn(),
    onTogglePinWorkspace: vi.fn(),
    onToggleExpanded: vi.fn(),
  };
}

describe("activity rail conversation hierarchy", () => {
  it("restores collapsed workspace groups persisted by the previous session", async () => {
    localStorage.setItem("future.collapsedWorkspaces", JSON.stringify(["ws-a"]));
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const p: ComponentProps<typeof ActivityRail> = {
      ...props([workspaceThread("ws-thread", "ws-a")]),
      workspaces: [{ id: "ws-a", name: "Alpha", kind: "user", path: "/tmp/alpha", cleanupStatus: "active", createdAt: 0, updatedAt: 0 }],
    };
    act(() => root.render(<ActivityRail {...p} />));
    await flushAsync();
    const byTitle = (title: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="${title}"]`);
    try {
      // Restored collapsed: the group chevron offers to expand and its chats stay hidden.
      expect(byTitle("Expand workspace")).not.toBeNull();
      expect(byTitle("ws-thread")).toBeNull();
      act(() => byTitle("Expand workspace")!.click());
      expect(byTitle("Collapse workspace")).not.toBeNull();
      expect(byTitle("ws-thread")).not.toBeNull();
      expect(JSON.parse(localStorage.getItem("future.collapsedWorkspaces")!)).toEqual([]);
    }
    finally {
      act(() => root.unmount());
      container.remove();
      localStorage.clear();
    }
  });

  it("expands independently from selection, starts collapsed, and retains state on status updates", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const p = props([thread("grandchild", "child"), thread("child", "root"), thread("root")]);
    act(() => root.render(<ActivityRail {...p} />));
    await flushAsync();
    const byTitle = (title: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="${title}"]`);
    try {
      expect(byTitle("child")).toBeNull();
      act(() => byTitle("root")!.click());
      expect(p.onSelectThread).toHaveBeenCalledWith(p.threads[2]);
      expect(byTitle("child")).toBeNull();
      const expand = byTitle("root")!.parentElement!.querySelector<HTMLButtonElement>("button[aria-expanded=false]")!;
      act(() => expand.click());
      expect(byTitle("child")).not.toBeNull();
      expect(byTitle("grandchild")).toBeNull();
      expect(p.onSelectThread).toHaveBeenCalledTimes(1);
      act(() => root.render(<ActivityRail {...p} threadStreamingStatuses={{ child: true }} />));
      expect(byTitle("child")).not.toBeNull();
      const childRow = byTitle("child")!.parentElement!;
      act(() => childRow.querySelector<HTMLButtonElement>("button[aria-expanded=false]")!.click());
      expect(byTitle("grandchild")).not.toBeNull();
      const rootRow = byTitle("root")!.parentElement!;
      act(() => rootRow.querySelector<HTMLButtonElement>("button[aria-expanded=true]")!.click());
      expect(byTitle("child")).toBeNull();
      expect(byTitle("grandchild")).toBeNull();
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });

  it.each([false, true])("does not reserve an expander for unrelated roots (workspace=%s)", async (workspace) => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const parent = workspace ? workspaceThread("parent", "ws") : thread("parent");
    const sibling = workspace ? workspaceThread("sibling", "ws") : thread("sibling");
    const pinned = { ...workspaceThread("pinned", "ws"), pinned: true };
    const p = {
      ...props([parent, sibling, pinned]),
      workspaces: [{ id: "ws", name: "Workspace", kind: "user" as const, path: "/tmp/ws", cleanupStatus: "active" as const, createdAt: 0, updatedAt: 0 }],
    };
    const row = (id: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="${id}"]`)!.parentElement!;
    const expectCompactRoots = () => {
      for (const id of ["sibling", "pinned"]) {
        const current = row(id);
        expect(current.style.paddingLeft).toBe(workspace && id !== "pinned" ? "28px" : "16px");
        expect(current.querySelector("span.truncate")?.previousElementSibling).toBe(current.firstElementChild);
      }
    };
    act(() => root.render(<ActivityRail {...p} />));
    await flushAsync();
    try {
      expectCompactRoots();
      const withChild = { ...p, threads: [...p.threads, { ...thread("child", "parent"), mode: parent.mode, workspaceId: parent.workspaceId }] };
      act(() => root.render(<ActivityRail {...withChild} />));
      expectCompactRoots();
      const expander = row("parent").querySelector<HTMLButtonElement>("button[aria-expanded=false]:not([aria-haspopup])")!;
      act(() => expander.click());
      expect(row("child")).not.toBeNull();
      expectCompactRoots();
      // Descendant titles line up with the parent title: each level adds the
      // toggle column (16) + gap (4), so a child's row start *is* the parent's
      // title column — parent padding + toggle + gap.
      const parentRow = row("parent");
      const parentTitleOffset = Number.parseFloat(parentRow.style.paddingLeft) + TOGGLE_COLUMN;
      expect(Number.parseFloat(row("child").style.paddingLeft)).toBe(parentTitleOffset);
      expect(p.onSelectThread).not.toHaveBeenCalled();
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });

  /**
   * A list's "load more" is the next row of *that* list.
   *
   * Reported as "the load-more under the conversations is not indented like
   * them": the control sat at the section heading's left edge (8px) while the
   * conversations above it started at their own column, so it read as another
   * list's button. It now takes the column of the rows it continues — 16 for a
   * section's own conversations, 28 for the ones inside a workspace group.
   */
  it("puts each list's load-more on the column of the rows it continues", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const loadRemainingThreadScope = vi.fn(async () => {});
    const p: ComponentProps<typeof ActivityRail> = {
      ...props([thread("chat-row"), { ...thread("group-row", "ws"), mode: "workspace", workspaceId: "ws" }]),
      loadRemainingThreadScope,
      threadScopeHasMore: () => true,
      threadScopeRemaining: (scope: string) => (scope === "chat" ? 45 : 660),
      workspaces: [{ id: "ws", name: "Workspace", kind: "user" as const, path: "/tmp/ws", cleanupStatus: "active" as const, createdAt: 0, updatedAt: 0 }],
    };
    act(() => root.render(<ActivityRail {...p} />));
    await flushAsync();
    try {
      const moreRows = [...container.querySelectorAll<HTMLButtonElement>("[data-testid=\"rail-load-more\"]")];
      expect(moreRows).toHaveLength(2);
      // Each names what is really behind it, and loads exactly that in one go.
      expect(moreRows[0]!.textContent).toContain("660");
      expect(moreRows[0]!.getAttribute("data-load-more")).toBe("660");
      expect(moreRows[1]!.textContent).toContain("45");
      act(() => moreRows[0]!.click());
      expect(loadRemainingThreadScope).toHaveBeenLastCalledWith("workspace:ws");
      act(() => moreRows[1]!.click());
      expect(loadRemainingThreadScope).toHaveBeenLastCalledWith("chat");
      // The workspaces come first in this view, then the chat section: each
      // control lines up with the rows above it, not with the heading above them.
      const [groupMore, chatMore] = moreRows;
      expect(Number.parseFloat(groupMore!.style.paddingLeft)).toBe(28);
      expect(Number.parseFloat(chatMore!.style.paddingLeft)).toBe(16);
      expect(container.querySelector<HTMLButtonElement>("button[aria-label=\"chat-row\"]")!.parentElement!.style.paddingLeft).toBe("16px");
      expect(container.querySelector<HTMLButtonElement>("button[aria-label=\"group-row\"]")!.parentElement!.style.paddingLeft).toBe("28px");
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });

  it("hides the load-more row when the scope reports no rows left", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const p: ComponentProps<typeof ActivityRail> = {
      ...props([thread("chat-row")]),
      threadScopeHasMore: () => true,
      threadScopeRemaining: () => 0,
    };
    act(() => root.render(<ActivityRail {...p} />));
    await flushAsync();
    try {
      expect(container.querySelector("[data-testid='rail-load-more']")).toBeNull();
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });

  it("keeps the workspace header's name on its first-level title column", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const p = {
      ...props([{ ...thread("first-level", "row-a"), mode: "workspace", workspaceId: "ws" }]),
      workspaces: [{ id: "ws", name: "Workspace", kind: "user" as const, path: "/tmp/ws", cleanupStatus: "active" as const, createdAt: 0, updatedAt: 0 }],
    };
    act(() => root.render(<ActivityRail {...p} />));
    await flushAsync();
    try {
      // The folder icon fills the header's toggle column, so the name must sit
      // one 4px gap behind it — the same column as the group's row titles.
      const select = [...container.querySelectorAll("button")].find(button => button.textContent === "Workspace")!;
      expect(select.classList.contains("gap-1")).toBe(true);
      expect(select.classList.contains("gap-2")).toBe(false);
      expect(container.querySelector<HTMLButtonElement>("button[aria-label=\"first-level\"]")!.parentElement!.style.paddingLeft).toBe("28px");
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });

  it.each([false, true])("uses a +/− tree toggle for sub-conversations, never the header chevron (workspace=%s)", async (workspace) => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const parent = workspace ? workspaceThread("parent", "ws") : thread("parent");
    const p = {
      ...props([parent, { ...thread("child", "parent"), mode: parent.mode, workspaceId: parent.workspaceId }]),
      workspaces: [{ id: "ws", name: "Workspace", kind: "user" as const, path: "/tmp/ws", cleanupStatus: "active" as const, createdAt: 0, updatedAt: 0 }],
    };
    act(() => root.render(<ActivityRail {...p} />));
    await flushAsync();
    try {
      const row = container.querySelector<HTMLButtonElement>("button[aria-label=\"parent\"]")!.parentElement!;
      const threadToggle = row.querySelector<HTMLButtonElement>("button[aria-expanded=false]:not([aria-haspopup])")!;
      expect(threadToggle.querySelector("svg")!.classList.contains("lucide-plus")).toBe(true);
      // The workspace group header keeps its chevron — section toggles unaffected.
      const headerToggle = container.querySelector<HTMLButtonElement>("button[aria-label=\"Collapse workspace\"], button[aria-label=\"Expand workspace\"]");
      if (workspace)
        expect(headerToggle!.querySelector("svg")!.classList.contains("lucide-chevron-down")).toBe(true);
      for (const toggle of [headerToggle, container.querySelector<HTMLButtonElement>("button[aria-label=\"Collapse chat section\"]")]) {
        if (toggle)
          expect(toggle.querySelector("svg")!.classList.contains("lucide-plus")).toBe(false);
      }
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });

  it("keeps the selection toolbar outside the shared workspace/chat viewport", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    act(() => root.render(<ActivityRail {...props([thread("root")])} />));
    await flushAsync();
    try {
      const menuTrigger = container.querySelector<HTMLButtonElement>("button[aria-label=\"Chat section actions\"]")!;
      act(() => menuTrigger.click());
      act(() => container.querySelector<HTMLButtonElement>("[role=\"menuitem\"]")!.click());

      const viewport = container.querySelector("[data-activity-rail-scroll=\"true\"]")!;
      const toolbar = container.querySelector("[data-activity-rail-selection-toolbar=\"true\"]")!;
      expect(viewport.contains(toolbar)).toBe(false);
      expect(viewport.parentElement?.parentElement?.contains(toolbar)).toBe(true);
      expect(viewport.querySelector("[data-activity-rail-content=\"true\"]")).not.toBeNull();
      expect(toolbar.classList.contains("-mb-2")).toBe(false);
      expect(toolbar.querySelectorAll(".activity-rail-selection-action")).toHaveLength(2);
      expect(toolbar.querySelectorAll(".activity-rail-selection-action-label")).toHaveLength(2);
      expect(toolbar.querySelector<HTMLButtonElement>("button[aria-label=\"Delete\"]")?.title).toBe("Delete");
      expect(toolbar.querySelector<HTMLButtonElement>("button[aria-label=\"Cancel\"]")?.title).toBe("Cancel");
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });
});

describe("activity rail workspace pinning", () => {
  /** Workspace groups in DOM order — the rail's own pinned-first rule. */
  const groupOrder = (container: HTMLElement) =>
    [...container.querySelectorAll<HTMLButtonElement>("button[aria-label^=\"Workspace actions for \"]")]
      .map(button => button.getAttribute("aria-label")!.replace("Workspace actions for ", ""));

  it("leads with pinned groups and keeps recency inside each half", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    // The store hands the rail its recency order (alpha, beta, gamma).
    const alpha = storedWorkspace("ws-a", "Alpha");
    const beta = storedWorkspace("ws-b", "Beta", { pinned: true });
    const gamma = storedWorkspace("ws-c", "Gamma");
    const p: ComponentProps<typeof ActivityRail> = {
      ...props([workspaceThread("t-a", "ws-a"), workspaceThread("t-b", "ws-b"), workspaceThread("t-c", "ws-c")]),
      workspaces: [alpha, beta, gamma],
    };
    act(() => root.render(<ActivityRail {...p} />));
    await flushAsync();
    try {
      expect(groupOrder(container)).toEqual(["Beta", "Alpha", "Gamma"]);
      // The pinned header carries the marker; the unpinned ones do not.
      expect(container.querySelectorAll("svg.lucide-pin")).toHaveLength(1);
      // Unpinning drops the group back to its recency position.
      act(() => root.render(<ActivityRail {...p} workspaces={[alpha, { ...beta, pinned: false }, gamma]} />));
      expect(groupOrder(container)).toEqual(["Alpha", "Beta", "Gamma"]);
      expect(container.querySelectorAll("svg.lucide-pin")).toHaveLength(0);
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });

  it("toggles the flag from the group menu, offering unpin once it is set", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const alpha = storedWorkspace("ws-a", "Alpha");
    const p: ComponentProps<typeof ActivityRail> = {
      ...props([workspaceThread("t-a", "ws-a")]),
      workspaces: [alpha],
    };
    act(() => root.render(<ActivityRail {...p} />));
    await flushAsync();
    const menuItem = (label: string) =>
      [...container.querySelectorAll<HTMLButtonElement>("[role=\"menuitem\"]")]
        .find(item => item.textContent === label);
    try {
      act(() => container.querySelector<HTMLButtonElement>("button[aria-label=\"Workspace actions for Alpha\"]")!.click());
      act(() => menuItem("Pin")!.click());
      expect(p.onTogglePinWorkspace).toHaveBeenCalledWith(alpha);

      act(() => root.render(<ActivityRail {...p} workspaces={[{ ...alpha, pinned: true }]} />));
      act(() => container.querySelector<HTMLButtonElement>("button[aria-label=\"Workspace actions for Alpha\"]")!.click());
      expect(menuItem("Pin")).toBeUndefined();
      act(() => menuItem("Unpin")!.click());
      expect(p.onTogglePinWorkspace).toHaveBeenLastCalledWith({ ...alpha, pinned: true });
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });
});

describe("activity rail FutureOS session navigation", () => {
  it("keeps Remote available during a temporary account check failure", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    act(() => root.render(
      <ActivityRail
        {...props([])}
        futureSessionStatus="unavailable"
        userEmail={null}
      />,
    ));
    await flushAsync();
    try {
      expect(isRemoteEntryThere(container)).toBe(true);
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });

  /**
   * The entry is no longer gated on the account at all.
   *
   * It used to be hidden unless signed in, because the *host* half issues its
   * pairing code through the FutureOS service. But the client half needs no
   * account, so hiding the entry hid a feature that worked — and a signed-out
   * user who wants to connect out to their other computer is exactly the user
   * this entry is for. The section that does need an account says so itself.
   */
  it("keeps Remote available even after the platform rejects the account key", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    act(() => root.render(
      <ActivityRail
        {...props([])}
        futureSessionStatus="invalid"
        userEmail="stale@example.com"
      />,
    ));
    await flushAsync();
    try {
      expect(isRemoteEntryThere(container)).toBe(true);
    }
    finally {
      act(() => root.unmount());
      container.remove();
    }
  });
});

/** The one nav entry for both directions of remote. */
function isRemoteEntryThere(container: HTMLElement): boolean {
  return [...container.querySelectorAll("button")].some(button => button.textContent === "Remote");
}
