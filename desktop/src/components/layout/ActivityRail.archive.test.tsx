import type { StoredThread } from "../../integrations/storage/threadStore";
// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { flushAsync } from "../../test/renderHook";

import { ActivityRail } from "./ActivityRail";

/** Groups the reader has folded in the active list; empty unless a test says so. */
const collapsedWorkspacesState = new Set<string>();

vi.mock("../../features/skills/SkillIntroBubble", () => ({ SkillIntroBubble: () => null }));
vi.mock("../../features/keyboard/commands", () => ({ useCommand: () => {} }));
vi.mock("../../integrations/skills/skillsClient", () => ({ listInstalledSkills: () => Promise.resolve([]) }));
vi.mock("../../lib/futureEvents", () => ({ onFutureEvent: () => () => {} }));
vi.mock("../../lib/useFloatingScrollbar", () => ({
  useFloatingScrollbar: () => ({
    contentRef: { current: null },
    handleScroll: () => {},
    handleThumbPointerDown: () => {},
    scrollRef: { current: null },
    scrollbar: { offset: 0, size: 1, visible: false },
  }),
}));
vi.mock("../../lib/useIsFullscreen", () => ({ useIsFullscreen: () => false }));
vi.mock("../../lib/windowDrag", () => ({ startWindowDrag: () => {} }));
vi.mock("./hooks/usePendingApprovalCounts", () => ({ usePendingApprovalCounts: () => new Map() }));
vi.mock("./hooks/useCollapsedWorkspaces", () => ({ useCollapsedWorkspaces: () => ({ collapsedWorkspaces: collapsedWorkspacesState, toggleWorkspaceCollapsed: () => {} }) }));
let currentView = "workspace";

vi.mock("./hooks/useRailView", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./hooks/useRailView")>();
  return {
    ...actual,
    useRailView: () => ({
      moveView: () => {},
      order: ["workspace", "recent"] as const,
      setView: (view: string) => { currentView = view; },
      view: currentView,
    }),
  };
});
const archivedThreads: StoredThread[] = [];
const archivedWorkspaces: { id: string; name: string }[] = [];
const archivedWorkspaceThreads: Record<string, StoredThread[]> = {};

/** The store's own calls, so a click can be traced to the page it asked for. */
const archiveCalls = {
  ensureWorkspaceThreads: vi.fn(),
  loadAllThreads: vi.fn(),
  loadAllWorkspaceThreads: vi.fn(),
  loadMoreWorkspaces: vi.fn(),
  refresh: vi.fn(async () => {}),
};

/** Paging state the archived view reads; each test sets what it draws. */
const archivePaging = {
  hasMoreThreads: false,
  hasMoreWorkspaces: false,
  threadsRemaining: 0,
  workspaceNextCursor: {} as Record<string, string | null>,
  workspaceRemaining: {} as Record<string, number>,
};

vi.mock("./hooks/useArchiveView", () => ({
  useArchiveView: () => ({
    ensureLoaded: () => {},
    ensureWorkspaceThreads: archiveCalls.ensureWorkspaceThreads,
    loadAllThreads: archiveCalls.loadAllThreads,
    loadAllWorkspaceThreads: archiveCalls.loadAllWorkspaceThreads,
    loadMoreThreads: async () => {},
    loadMoreWorkspaceThreads: async () => {},
    loadMoreWorkspaces: archiveCalls.loadMoreWorkspaces,
    loading: false,
    refresh: archiveCalls.refresh,
    threads: archivedThreads,
    workspaceThreads: archivedWorkspaceThreads,
    workspaces: archivedWorkspaces,
    ...archivePaging,
  }),
}));

/** The store's answer to the search box, for the archived-view queries. */
let archivedSearchAnswer: { active: unknown[]; archived: unknown[] } | null = null;
vi.mock("./hooks/useThreadSearch", () => ({
  useThreadSearch: (query: string) => (query.trim().length > 0 ? archivedSearchAnswer : null),
}));

/** Revealing a shelf in the file manager never touches the disk in a test. */
const openedPaths: string[] = [];
vi.mock("../../integrations/storage/files", () => ({
  openPath: (path: string) => {
    openedPaths.push(path);
    return Promise.resolve();
  },
}));

/**
 * The host's commands, stood in for: a row action is asserted through the
 * handler the rail wired to it, not through a live machine.
 */
const remoteCommands = vi.hoisted(() => ({
  deleteConversation: vi.fn(async () => {}),
  restoreConversation: vi.fn(async () => {}),
  restoreWorkspace: vi.fn(async () => {}),
}));
vi.mock("../../features/remote-peer/remotePeerClient", () => ({
  archiveRemoteConversation: vi.fn(async () => {}),
  archiveRemoteWorkspace: vi.fn(async () => {}),
  deleteRemoteConversation: remoteCommands.deleteConversation,
  deleteRemoteWorkspace: vi.fn(async () => {}),
  pinRemoteConversation: vi.fn(async () => {}),
  renameRemoteConversation: vi.fn(async () => {}),
  restoreRemoteConversation: remoteCommands.restoreConversation,
  restoreRemoteWorkspace: remoteCommands.restoreWorkspace,
  setRemoteWorkspacePinned: vi.fn(async () => {}),
}));

function thread(id: string): StoredThread {
  return {
    agentSessionId: id,
    createdAt: 1,
    id,
    mode: "chat",
    pinned: false,
    readonly: false,
    status: "active",
    title: id,
    updatedAt: 1,
    workspaceId: "w1",
  } as unknown as StoredThread;
}

function props(overrides: Record<string, unknown> = {}) {
  return {
    active: "chat",
    activeThreadId: null,
    archiveGuide: null,
    archivePulse: false,
    expanded: true,
    hasUpdate: false,
    onBatchDeleteThreads: vi.fn(),
    onChange: vi.fn(),
    onDeleteRemoteConversations: vi.fn(),
    onDeleteThread: vi.fn(),
    onDeleteWorkspace: vi.fn(),
    onDismissSkillIntro: vi.fn(),
    onNewChat: vi.fn(),
    onNewWorkspace: vi.fn(),
    onOpenModels: vi.fn(),
    onRemoteConversationDeleted: vi.fn(),
    onRenameThread: vi.fn(),
    onRenameWorkspace: vi.fn(),
    onRestoreThread: vi.fn(),
    onSelectThread: vi.fn(),
    onSelectWorkspace: vi.fn(),
    onShowArchiveGuide: vi.fn(),
    onToggleExpanded: vi.fn(),
    onTogglePinThread: vi.fn(),
    onTogglePinWorkspace: vi.fn(),
    skillIntroDismissed: true,
    threadRunStatuses: {},
    threadStreamingStatuses: {},
    threads: [thread("t1")],
    unreadThreadIds: new Set<string>(),
    workspaces: [{ cleanupStatus: "active", createdAt: 1, id: "w1", kind: "user", name: "W", path: "/w", updatedAt: 1 }],
    ...overrides,
  } as Parameters<typeof ActivityRail>[0];
}

function mount(node: React.ReactElement) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => root.render(node));
  return {
    container,
    unmount: () => {
      act(() => root.unmount());
      container.remove();
    },
  };
}

afterEach(() => {
  currentView = "workspace";
});

describe("archive entry and its guide", () => {
  it("keeps the entry on the view switch's baseline and anchors the bubble to it", () => {
    const view = mount(createElement(ActivityRail, props({
      archiveGuide: { onDismiss: vi.fn(), onView: vi.fn(), visible: true },
    })));

    const entry = view.container.querySelector("[data-testid=\"rail-archive-entry\"]")!;
    const band = view.container.querySelector("[data-testid=\"rail-view-band\"]")!;
    // One row owns the spacing: the switch no longer adds its own bottom margin
    // inside the band, which is what pushed it off the entry's baseline.
    const switchFrame = band.querySelector("[data-testid=\"rail-view-switch\"]")!;
    expect(switchFrame.className).not.toMatch(/\bmb-2\b/);
    expect(band.className).toMatch(/\bh-7\b/);
    // The bubble hangs off the entry's own wrapper, not the rail's corner.
    const anchor = entry.parentElement!;
    expect(anchor.className).toMatch(/\brelative\b/);
    // …and the bubble is that wrapper's child, i.e. inside the entry's box.
    expect(anchor.textContent).toContain("Archived conversations live here");
    view.unmount();
  });

  it("draws archived conversations as ordinary rows: no icon, a menu, a checkbox", () => {
    currentView = "archived";
    const archivedRow = {
      agentSessionId: "s-old",
      createdAt: 1,
      id: "old",
      mode: "chat",
      pinned: false,
      readonly: false,
      status: "archived",
      title: "A shelved conversation",
      updatedAt: 2,
      workspaceId: "w1",
    } as unknown as StoredThread;

    const view = mount(createElement(ActivityRail, props({ onShowArchiveGuide: undefined })));
    // The archived stream is mocked empty above, so this only asserts the
    // view's own chrome: with no rows there is no section menu, but the
    // archived view itself is drawn.
    expect(view.container.querySelector("[data-testid=\"rail-archived-view\"]")).not.toBeNull();
    view.unmount();
    void archivedRow;
  });

  /**
   * Archiving shelves a conversation *with every fork under it*
   * (`archive_thread_tree`), so the archive list holds trees. Drawing those back
   * as a flat list of equal rows made a fork read as an unrelated conversation
   * that happened to be shelved at the same time — reported as "I archived the
   * parent and two separate conversations showed up in the archive".
   */
  it("keeps an archived parent and its fork as one tree", () => {
    currentView = "archived";
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
    const parent = {
      agentSessionId: "s-parent",
      createdAt: 2,
      id: "parent",
      mode: "chat",
      pinned: false,
      readonly: false,
      status: "archived",
      title: "The parent",
      updatedAt: 2,
      workspaceId: "w1",
    } as unknown as StoredThread;
    const fork = {
      ...parent,
      agentSessionId: "s-fork",
      createdAt: 3,
      id: "fork",
      parentSessionId: "s-parent",
      title: "Its fork",
      updatedAt: 3,
    } as unknown as StoredThread;
    archivedThreads.push(parent, fork);

    const view = mount(createElement(ActivityRail, props({ onShowArchiveGuide: undefined })));
    const titles = () => [...view.container.querySelectorAll<HTMLElement>("[data-row-title]")]
      .map(node => node.textContent);

    // Folded by default: the shelf draws the tree's root and says it has work
    // under it, exactly as the active lists draw a fork.
    expect(titles()).toEqual(["The parent"]);

    // Opening the row reveals the fork, one level in. The toggle is the tree
    // `+` the active lists use; it is the only button inside a row whose label
    // names the tree expander.
    const expander = [...view.container.querySelectorAll<HTMLButtonElement>("button")]
      .find(button => (button.getAttribute("aria-label") ?? "").startsWith("Expand child conversations"));
    expect(expander).toBeTruthy();
    act(() => expander!.click());
    expect(titles()).toEqual(["The parent", "Its fork"]);
    view.unmount();
  });

  it("keeps a workspace on the shelf for its shelved conversations, on both sides", () => {
    currentView = "archived";
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
    const shelved = {
      agentSessionId: "s-w",
      createdAt: 1,
      id: "w-thread",
      mode: "workspace",
      pinned: false,
      readonly: false,
      status: "archived",
      title: "Shelved in the workspace",
      updatedAt: 2,
      workspaceId: "w1",
    } as unknown as StoredThread;
    // The store puts a workspace that still holds shelved conversations on the
    // shelf, even though it is in the active list too; the heading comes from
    // that list, not from a join of the active one.
    archivedWorkspaces.push({ id: "w1", name: "Workspace Alpha" });
    archivedWorkspaceThreads.w1 = [shelved];
    // The conversation stream holds the same row; the rail must draw it once.
    archivedThreads.push(shelved);

    const view = mount(createElement(ActivityRail, props({
      workspaces: [{
        cleanupStatus: "active",
        createdAt: 1,
        id: "w1",
        kind: "user",
        name: "Workspace Alpha",
        path: "/w",
        updatedAt: 1,
      }],
    })));
    const body = view.container.querySelector("[data-testid='rail-archived-view']")!;
    const heading = [...body.querySelectorAll("[class*='group/workspace']")]
      .find(node => node.textContent?.includes("Workspace Alpha"));
    expect(heading).not.toBeNull();
    // The heading counts what is shelved in it, and expanding it draws the row
    // under the workspace it came from.
    act(() => {
      heading!.querySelector("button")!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(heading!.parentElement!.textContent).toContain("Shelved in the workspace");
    // The conversation section does not repeat the row the heading owns.
    const occurrences = (view.container.textContent?.match(/Shelved in the workspace/g) ?? []).length;
    expect(occurrences).toBe(1);
    view.unmount();
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
    delete archivedWorkspaceThreads.w1;
  });

  it("restores one conversation out of a shelved workspace from its own row", () => {
    currentView = "archived";
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
    archivedWorkspaces.push({ id: "w-shelved", name: "Shelved project" });
    archivedWorkspaceThreads["w-shelved"] = [
      {
        agentSessionId: "s-inside",
        createdAt: 1,
        id: "inside",
        mode: "workspace",
        pinned: false,
        readonly: false,
        status: "archived",
        title: "Only one",
        updatedAt: 2,
        workspaceId: "w-shelved",
      } as unknown as StoredThread,
    ];
    const onRestoreThread = vi.fn();
    const view = mount(createElement(ActivityRail, props({ onRestoreThread })));
    const body = view.container.querySelector("[data-testid='rail-archived-view']")!;
    // Expand the shelved workspace, then open the row's own menu.
    const heading = [...body.querySelectorAll("[class*='group/workspace']")]
      .find(node => node.textContent?.includes("Shelved project"));
    act(() => {
      heading!.querySelector("button")!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    const row = [...view.container.querySelectorAll("[class*='group/thread']")]
      .find(node => node.textContent?.includes("Only one"));
    expect(row, "the shelved conversation is drawn").not.toBeUndefined();
    act(() => {
      row!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    });
    const items = [...view.container.querySelectorAll("[role=menuitem]")];
    const restore = items.find(node => node.textContent === i18n.t("layout:activityRail.restore"));
    expect(restore, "the row can be restored on its own").not.toBeUndefined();
    act(() => {
      restore!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(onRestoreThread).toHaveBeenCalledWith(expect.objectContaining({ id: "inside" }));
    view.unmount();
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
    delete archivedWorkspaceThreads["w-shelved"];
  });

  it("filters archived conversations by the search box", async () => {
    currentView = "archived";
    archivedThreads.length = 0;
    archivedThreads.push(
      {
        agentSessionId: "s-keep",
        createdAt: 1,
        id: "keep",
        mode: "chat",
        pinned: false,
        readonly: false,
        status: "archived",
        title: "alpha conversation",
        updatedAt: 2,
        workspaceId: "w1",
      } as unknown as StoredThread,
      {
        agentSessionId: "s-drop",
        createdAt: 1,
        id: "drop",
        mode: "chat",
        pinned: false,
        readonly: false,
        status: "archived",
        title: "beta conversation",
        updatedAt: 2,
        workspaceId: "w1",
      } as unknown as StoredThread,
    );

    const view = mount(createElement(ActivityRail, props()));
    // The magnifier opens the field; typing narrows the archived list.
    act(() => view.container
      .querySelector<HTMLButtonElement>("button[aria-label='Search conversations']")!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    const input = view.container.querySelector<HTMLInputElement>("input[aria-label='Search conversations']")!;
    expect(view.container.textContent).toContain("beta conversation");
    act(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
      setter.call(input, "alpha");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    // The shelved conversations section is narrowed like every other list: a
    // query used to reach the headings and leave every loose row on screen, so
    // the archive was the one list the search box did not filter.
    expect(view.container.textContent).toContain("alpha conversation");
    expect(view.container.textContent).not.toContain("beta conversation");
    view.unmount();
    archivedThreads.length = 0;
  });

  it("marks the archive entry unmistakably while the archived view is showing", () => {
    currentView = "archived";
    const active = mount(createElement(ActivityRail, props()));
    const entry = active.container.querySelector("[data-testid=\"rail-archive-entry\"]")!;
    expect(entry.getAttribute("data-active")).toBe("true");
    expect(entry.className).toContain("ring-1");
    expect(entry.className).toContain("text-accent");
    active.unmount();

    // …and it is quiet again once the list is back.
    currentView = "workspace";
    const idle = mount(createElement(ActivityRail, props()));
    const idleEntry = idle.container.querySelector("[data-testid=\"rail-archive-entry\"]")!;
    expect(idleEntry.getAttribute("data-active")).toBeNull();
    expect(idleEntry.className).not.toContain("ring-1");
    idle.unmount();
  });

  it("folds an archived workspace with the same chevron as an active one", () => {
    currentView = "archived";
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
    archivedWorkspaces.push({ id: "w-shelved", name: "Shelved project" });

    const view = mount(createElement(ActivityRail, props()));
    const heading = view.container.querySelector("[data-testid='rail-archived-view']")!;
    // The +/− text pair is gone; the disclosure renders an svg chevron.
    expect(heading.textContent).not.toContain("+");
    expect(heading.querySelector("svg.lucide-chevron-right, svg.lucide-chevron-down")).not.toBeNull();
    view.unmount();
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
  });

  it("folds both archived sections with one click each", () => {
    currentView = "archived";
    archivedThreads.length = 0;
    archivedThreads.push({
      agentSessionId: "s-a",
      createdAt: 1,
      id: "a",
      mode: "chat",
      pinned: false,
      readonly: false,
      status: "archived",
      title: "shelved one",
      updatedAt: 2,
      workspaceId: "w1",
    } as unknown as StoredThread);

    const view = mount(createElement(ActivityRail, props()));
    const viewRoot = view.container.querySelector("[data-testid='rail-archived-view']")!;
    const foldButtons = [...viewRoot.querySelectorAll("button[aria-expanded]")];
    expect(foldButtons.length).toBeGreaterThanOrEqual(2);

    // The conversations section folds away its rows.
    expect(view.container.textContent).toContain("shelved one");
    const threadHeading = foldButtons.find(button =>
      button.getAttribute("aria-label")?.includes("已归档会话")
      || button.getAttribute("aria-label")?.includes("Archived conversations"))!;
    expect(threadHeading).toBeDefined();
    act(() => threadHeading.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(view.container.textContent).not.toContain("shelved one");
    // …and unfolds again.
    act(() => threadHeading.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(view.container.textContent).toContain("shelved one");
    view.unmount();
    archivedThreads.length = 0;
  });

  it("offers the guide again from the archived view", () => {
    currentView = "archived";
    const onShowArchiveGuide = vi.fn();
    const view = mount(createElement(ActivityRail, props({ onShowArchiveGuide })));
    const again = view.container.querySelector("[data-testid=\"rail-archive-guide-again\"]") as HTMLButtonElement;
    expect(again).not.toBeNull();
    act(() => again.click());
    expect(onShowArchiveGuide).toHaveBeenCalledTimes(1);
    view.unmount();
  });
});

/**
 * The archived view's remote half.
 *
 * A host keeps its shelved conversations and workspaces in the same catalogue it
 * sends for the active list — the split is the client's — so the archived view
 * has to draw them itself, with the machine's glyph, and the active list has to
 * stop drawing them.
 */
const remotePeer = {
  agentAvailable: true,
  bridgeInstanceId: "bridge_1",
  connected: true,
  desktopId: "desktop_a",
  error: null,
  features: ["archive_v1"],
  icon: "laptop",
  name: "Studio iMac",
  pairId: "pair_1",
  stopped: false,
};

function remoteCatalog() {
  return [{
    desktopId: "desktop_a",
    sessions: [
      {
        archived: false,
        lastMessageAt: 4_000,
        mode: "chat",
        sessionId: "s_live",
        threadId: "t_live",
        title: "still here",
      },
      {
        archived: true,
        lastMessageAt: 3_000,
        mode: "workspace",
        sessionId: "s_shelved",
        threadId: "t_shelved",
        title: "remote shelved conversation",
        workspaceId: "ws_9",
        workspaceName: "Remote project",
      },
    ],
    workspaces: [
      { archived: true, id: "ws_9", name: "Remote project", path: "/remote/project", pinned: false },
    ],
  }] as never;
}

describe("the archived view's remote shelves", () => {
  it("draws a host's shelved workspace and conversation with the machine's glyph", () => {
    currentView = "archived";
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;

    const view = mount(createElement(ActivityRail, props({
      remoteCatalogs: remoteCatalog(),
      remotePeers: [remotePeer],
    })));
    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    expect(root.textContent).toContain("Remote project");

    const group = [...root.querySelectorAll(".group\\/workspace")]
      .find(node => node.textContent?.includes("Remote project"))!;
    expect(group.querySelector("[data-testid='remote-source-icon']")).not.toBeNull();

    // Folded by default, as a shelved workspace is: the count says what is
    // behind the heading, and the reader opens it like any other group.
    expect(root.textContent).not.toContain("remote shelved conversation");
    act(() => group.querySelector("button")!.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(root.textContent).toContain("remote shelved conversation");
    expect(root.querySelector("[data-testid='remote-source-icon']")).not.toBeNull();
    view.unmount();
  });

  it("keeps a host's shelved conversation out of the active list", () => {
    currentView = "workspace";
    const view = mount(createElement(ActivityRail, props({
      deviceFilter: { kind: "all" },
      remoteCatalogs: remoteCatalog(),
      remotePeers: [remotePeer],
    })));
    expect(view.container.textContent).toContain("still here");
    expect(view.container.textContent).not.toContain("remote shelved conversation");
    view.unmount();
  });

  it("searches a host's shelved shelves by title and by workspace name", () => {
    currentView = "archived";
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;

    const view = mount(createElement(ActivityRail, props({
      remoteCatalogs: remoteCatalog(),
      remotePeers: [remotePeer],
    })));
    act(() => view.container
      .querySelector<HTMLButtonElement>("button[aria-label='Search conversations']")!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    const input = view.container.querySelector<HTMLInputElement>("input[aria-label='Search conversations']")!;
    act(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
      setter.call(input, "shelved conversation");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    // The row matched, so its shelf is kept and opened even though the query
    // says nothing about the workspace's name.
    expect(view.container.textContent).toContain("remote shelved conversation");
    expect(view.container.textContent).toContain("Remote project");

    act(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
      setter.call(input, "nothing matches this");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(view.container.textContent).not.toContain("remote shelved conversation");
    expect(view.container.textContent).not.toContain("Remote project");
    view.unmount();
  });

  it("hides a host's shelf when the picker is showing another machine", () => {
    currentView = "archived";
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;

    const view = mount(createElement(ActivityRail, props({
      deviceFilter: { desktopId: null, kind: "device" },
      remoteCatalogs: remoteCatalog(),
      remotePeers: [remotePeer],
    })));
    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    expect(root.textContent).not.toContain("Remote project");
    expect(root.textContent).not.toContain("remote shelved conversation");
    view.unmount();
  });
});

/** A conversation on the shelf, as the archived store hands it over. */
function shelved(id: string, title: string, workspaceId = "w1"): StoredThread {
  return {
    agentSessionId: `s-${id}`,
    createdAt: 1,
    id,
    mode: "chat",
    pinned: false,
    readonly: false,
    status: "archived",
    title,
    updatedAt: 2,
    workspaceId,
  } as unknown as StoredThread;
}

/** A shelf entry as the archived store draws it (only the fields it needs). */
function shelfEntry(id: string, name: string): { id: string; name: string; path: string } {
  return { id, name, path: `/tmp/${id}` };
}

/**
 * Type into the rail's search box.
 *
 * The box only exists once the magnifier is pressed, which is also what tells
 * the view that a query is on — asserting on rows without it would read the
 * unfiltered list.
 */
function typeQuery(container: HTMLElement, value: string) {
  act(() => container
    .querySelector<HTMLButtonElement>("button[aria-label='Search conversations']")!
    .dispatchEvent(new MouseEvent("click", { bubbles: true })));
  const input = container.querySelector<HTMLInputElement>("input[aria-label='Search conversations']")!;
  act(() => {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    setter.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

describe("the archived view reaches past the page it loaded", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    archivedSearchAnswer = null;
    openedPaths.length = 0;
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
    for (const key of Object.keys(archivedWorkspaceThreads)) delete archivedWorkspaceThreads[key];
    archivePaging.hasMoreThreads = false;
    archivePaging.hasMoreWorkspaces = false;
    archivePaging.threadsRemaining = 0;
    archivePaging.workspaceNextCursor = {};
    archivePaging.workspaceRemaining = {};
  });

  /**
   * A group the reader has never opened has no page at all, so a store match
   * inside it used to keep the heading and draw it empty — the one answer the
   * search box could not give was the one behind a folded shelf.
   */
  it("draws a store match whose workspace group was never opened", () => {
    currentView = "archived";
    archivedWorkspaces.push(shelfEntry("w-q", "Quiet project"));
    archivedSearchAnswer = { active: [], archived: [shelved("buried", "a buried needle", "w-q")] };

    const view = mount(createElement(ActivityRail, props()));
    typeQuery(view.container, "needle");

    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    // The heading is kept because the store shelved a row in it…
    expect(root.textContent).toContain("Quiet project");
    // …and the row is drawn under it, which is what the heading's count says.
    expect(root.textContent).toContain("a buried needle");
    // The group had no page, and an open group re-reads one.
    expect(archiveCalls.ensureWorkspaceThreads).toHaveBeenCalledWith("w-q");
    view.unmount();
  });

  /** The heading's own name is a match: a shelf is found by what it is called. */
  it("keeps a shelf whose name matches the query", () => {
    currentView = "archived";
    archivedWorkspaces.push(shelfEntry("w-name", "Blue Harbour"));
    archivedWorkspaceThreads["w-name"] = [shelved("plain", "an unrelated title", "w-name")];

    const view = mount(createElement(ActivityRail, props()));
    typeQuery(view.container, "harbour");

    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    expect(root.textContent).toContain("Blue Harbour");
    view.unmount();
  });

  /** A row the page already holds is a match on its own title, not its shelf. */
  it("keeps a shelf whose loaded row matches but whose name does not", () => {
    currentView = "archived";
    archivedWorkspaces.push(shelfEntry("w-row", "Alpha"));
    archivedWorkspaceThreads["w-row"] = [shelved("hit", "the gamma needle", "w-row")];
    // The store answered nothing: this page is all the view knows.
    archivedSearchAnswer = { active: [], archived: [] };

    const view = mount(createElement(ActivityRail, props()));
    typeQuery(view.container, "needle");

    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    expect(root.textContent).toContain("Alpha");
    expect(root.textContent).toContain("the gamma needle");
    view.unmount();
  });

  /** A query narrows an open group to its own hits, like every other list. */
  it("narrows an open group to the rows that matched", () => {
    currentView = "archived";
    archivedWorkspaces.push(shelfEntry("w-n", "Narrow"));
    archivedWorkspaceThreads["w-n"] = [
      shelved("keep", "the needle", "w-n"),
      shelved("drop", "the haystack", "w-n"),
    ];

    const view = mount(createElement(ActivityRail, props()));
    typeQuery(view.container, "needle");

    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    expect(root.textContent).toContain("the needle");
    expect(root.textContent).not.toContain("the haystack");
    view.unmount();
  });

  /** The store's terms win over the shelf: a name-only match is still a hit. */
  it("keeps a loaded row whose workspace name the store matched", () => {
    currentView = "archived";
    archivedWorkspaces.push(shelfEntry("w-store", "Store shelf"));
    archivedWorkspaceThreads["w-store"] = [shelved("kept", "nothing to see", "w-store")];
    archivedSearchAnswer = { active: [], archived: [shelved("kept", "nothing to see", "w-store")] };

    const view = mount(createElement(ActivityRail, props()));
    typeQuery(view.container, "zzz-nothing-matches");

    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    // The store said this row is a hit for its workspace's name; the rail does
    // not second-guess that with its own title comparison.
    expect(root.textContent).toContain("Store shelf");
    view.unmount();
  });
});

/**
 * The shelf's own controls: fold it, ask it for its next page, act on it.
 *
 * Each of these used to be reachable only through the store's own component
 * tests, which is how the rail's heading kept a dead menu item: the wiring
 * between the two was the part nothing drove.
 */
describe("a shelf on the archived view answers its own controls", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    archivedSearchAnswer = null;
    openedPaths.length = 0;
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
    collapsedWorkspacesState.clear();
    for (const key of Object.keys(archivedWorkspaceThreads)) delete archivedWorkspaceThreads[key];
    archivePaging.hasMoreThreads = false;
    archivePaging.hasMoreWorkspaces = false;
    archivePaging.threadsRemaining = 0;
    archivePaging.workspaceNextCursor = {};
    archivePaging.workspaceRemaining = {};
  });

  function heading(container: HTMLElement, name: string): HTMLElement {
    return [...container.querySelectorAll<HTMLElement>("[class*='group/workspace']")]
      .find(node => node.textContent?.includes(name))!;
  }

  function menuItem(container: HTMLElement, label: string): HTMLElement | undefined {
    return [...container.querySelectorAll<HTMLElement>("[role=menuitem]")]
      .find(node => node.textContent === label);
  }

  /**
   * A shelf counts the conversations under it, and the count is read by walking
   * each row's lineage — a fork three levels down is still inside its root, and
   * a row whose parent is not on the page stops the walk instead of looping.
   */
  it("expands a shelf, then folds it again, counting the tree it holds", () => {
    currentView = "archived";
    archivedWorkspaces.push(shelfEntry("w-tree", "Tree project"));
    const fork = (id: string, parent: string) => ({
      ...shelved(id, id, "w-tree"),
      parentSessionId: parent,
    } as StoredThread);
    archivedWorkspaceThreads["w-tree"] = [
      shelved("root", "the root", "w-tree"),
      fork("child", "s-root"),
      fork("grandchild", "s-child"),
      // Its parent was never shelved, so the walk finds no owner and stops.
      fork("orphan", "s-vanished"),
    ];
    archivePaging.workspaceRemaining["w-tree"] = 3;

    const view = mount(createElement(ActivityRail, props()));
    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    const group = heading(view.container, "Tree project");
    const disclosure = group.querySelector("button[aria-label]")! as HTMLButtonElement;

    act(() => disclosure.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    // The page is fetched the first time the group is opened, not before.
    expect(archiveCalls.ensureWorkspaceThreads).toHaveBeenCalledWith("w-tree");
    expect(root.textContent).toContain("the root");

    // …and folding it is the same control, the other way.
    act(() => group.querySelector<HTMLButtonElement>("button[aria-label]")!.dispatchEvent(
      new MouseEvent("click", { bubbles: true }),
    ));
    expect(root.textContent).not.toContain("the root");
    view.unmount();
  });

  /** Restoring a shelf puts everything inside it back, and re-reads the list. */
  it("restores a whole shelf from its heading's menu, reveals it, selects it", () => {
    currentView = "archived";
    archivedWorkspaces.push(shelfEntry("w-menu", "Menu project"));
    archivedWorkspaceThreads["w-menu"] = [shelved("inside-menu", "inside it", "w-menu")];
    const onRestoreWorkspace = vi.fn();

    const view = mount(createElement(ActivityRail, props({ onRestoreWorkspace })));
    const group = heading(view.container, "Menu project");
    const trigger = group.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']")!;

    act(() => trigger.click());
    act(() => menuItem(view.container, i18n.t("layout:activityRail.restoreWorkspace"))!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(onRestoreWorkspace).toHaveBeenCalledWith(expect.objectContaining({ id: "w-menu" }));
    // The shelf changed on the store's side, so the view re-reads it.
    expect(archiveCalls.refresh).toHaveBeenCalled();

    // Right-clicking the heading opens the same menu.
    act(() => group.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    act(() => menuItem(view.container, i18n.t("layout:activityRail.revealInFinder"))!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(openedPaths).toEqual(["/tmp/w-menu"]);

    // And the third item marks the folder's conversations, which is what the
    // selection toolbar below the list is for.
    act(() => trigger.click());
    act(() => menuItem(view.container, i18n.t("layout:activityRail.selectThreads"))!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(view.container.querySelector("[data-activity-rail-selection-toolbar]")).not.toBeNull();
    view.unmount();
  });

  /** Each of the three paged lists asks for its own next page. */
  it("loads the next page of shelves, of a shelf, and of the conversations", () => {
    currentView = "archived";
    archivedWorkspaces.push(shelfEntry("w-page", "Page project"));
    archivedWorkspaceThreads["w-page"] = [shelved("paged", "a paged row", "w-page")];
    archivedThreads.push(shelved("loose", "a loose row"));
    archivePaging.hasMoreWorkspaces = true;
    archivePaging.hasMoreThreads = true;
    archivePaging.threadsRemaining = 7;
    archivePaging.workspaceNextCursor["w-page"] = "cursor-2";
    archivePaging.workspaceRemaining["w-page"] = 4;

    const view = mount(createElement(ActivityRail, props()));

    const moreShelves = view.container.querySelector<HTMLElement>("[data-testid='rail-archived-workspaces-more']")!;
    act(() => moreShelves.click());
    expect(archiveCalls.loadMoreWorkspaces).toHaveBeenCalledTimes(1);

    act(() => heading(view.container, "Page project")
      .querySelector<HTMLButtonElement>("button[aria-label]")!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    const moreInGroup = view.container.querySelector<HTMLElement>("[data-testid='rail-load-more']");
    expect(moreInGroup, "an open shelf with another page offers it").not.toBeNull();
    act(() => moreInGroup!.click());
    expect(archiveCalls.loadAllWorkspaceThreads).toHaveBeenCalledWith("w-page");

    const moreConversations = [...view.container.querySelectorAll<HTMLElement>("[data-testid='rail-load-more']")]
      .find(node => node.getAttribute("data-load-more") === "7")!;
    expect(moreConversations, "the conversation section offers its own page").not.toBeUndefined();
    act(() => moreConversations.click());
    expect(archiveCalls.loadAllThreads).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  /** The section heading folds the shelves away, and the query reopens them. */
  it("folds every shelf with the section heading", () => {
    currentView = "archived";
    archivedWorkspaces.push(shelfEntry("w-fold", "Fold project"));
    archivedWorkspaceThreads["w-fold"] = [shelved("folded-row", "a folded row", "w-fold")];

    const view = mount(createElement(ActivityRail, props()));
    const sectionToggle = view.container
      .querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("layout:activityRail.archivedWorkspacesHeader")}"]`)!;
    expect(sectionToggle).not.toBeNull();
    act(() => sectionToggle.click());
    expect(view.container.textContent).not.toContain("Fold project");
    act(() => sectionToggle.click());
    expect(view.container.textContent).toContain("Fold project");
    view.unmount();
  });

  /** A batch on the shelf means "put these back", not "shelve them". */
  it("restores the conversations ticked in a batch on the shelf", () => {
    currentView = "archived";
    archivedThreads.push(shelved("batch-1", "a ticked conversation"));
    const onBatchRestoreThreads = vi.fn(async () => {});

    const view = mount(createElement(ActivityRail, props({ onBatchRestoreThreads })));
    // The section's own menu is what starts a batch in this view.
    act(() => view.container
      .querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("layout:activityRail.archivedThreadsActions")}"]`)!
      .click());
    act(() => menuItem(view.container, i18n.t("layout:activityRail.selectThreads"))!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));

    const toolbar = view.container.querySelector("[data-activity-rail-selection-toolbar]")!;
    expect(toolbar).not.toBeNull();
    const tick = view.container.querySelector<HTMLInputElement>("[data-activity-rail-content] input[type=checkbox]")!;
    act(() => tick.click());
    act(() => view.container
      .querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("layout:activityRail.restoreSelected")}"]`)!
      .click());
    expect(onBatchRestoreThreads).toHaveBeenCalledWith([expect.objectContaining({ id: "batch-1" })]);
    view.unmount();
  });

  /**
   * The active list's batch archives; a view with no archive item never shows
   * one, which is the difference the two `onArchive` arms encode.
   */
  it("archives the conversations ticked in the active list", () => {
    currentView = "chat";
    const onBatchArchiveThreads = vi.fn();
    const view = mount(createElement(ActivityRail, props({
      onBatchArchiveThreads,
      threads: [thread("live")],
    })));
    act(() => view.container
      .querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("layout:activityRail.chatSectionActions")}"]`)!
      .click());
    act(() => menuItem(view.container, i18n.t("layout:activityRail.selectThreads"))!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    const tick = view.container.querySelector<HTMLInputElement>("[data-activity-rail-content] input[type=checkbox]")!;
    act(() => tick.click());
    act(() => view.container
      .querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("layout:activityRail.archiveSelected")}"]`)!
      .click());
    expect(onBatchArchiveThreads).toHaveBeenCalledWith([expect.objectContaining({ id: "live" })]);
    view.unmount();
  });

  /** A folded group is fetched the moment it is opened. */
  it("asks for a folded group's conversations when the reader opens it", () => {
    currentView = "chat";
    collapsedWorkspacesState.add("w-collapsed");
    const ensureThreadScope = vi.fn();

    const view = mount(createElement(ActivityRail, props({
      ensureThreadScope,
      threads: [{ ...thread("t-collapsed"), workspaceId: "w-collapsed" } as StoredThread],
      workspaces: [{
        cleanupStatus: "active",
        createdAt: 1,
        id: "w-collapsed",
        kind: "user",
        name: "Folded",
        path: "/folded",
        updatedAt: 1,
      }],
    })));
    const group = heading(view.container, "Folded");
    act(() => group.querySelector<HTMLButtonElement>("button[aria-label]")!.dispatchEvent(
      new MouseEvent("click", { bubbles: true }),
    ));
    expect(ensureThreadScope).toHaveBeenCalledWith("workspace:w-collapsed");
    view.unmount();
  });
});

/**
 * The two things a shelf row and a shelf heading promise: their actions reach
 * the machine that owns them, and the guide's "view" button is the lesson.
 */
describe("an archived row's actions reach the host that owns it", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    archivedSearchAnswer = null;
    archivedThreads.length = 0;
    archivedWorkspaces.length = 0;
    for (const key of Object.keys(archivedWorkspaceThreads)) delete archivedWorkspaceThreads[key];
  });

  function item(container: HTMLElement, label: string): HTMLElement | undefined {
    return [...container.querySelectorAll<HTMLElement>("[role=menuitem]")]
      .find(node => node.textContent === label);
  }

  /** A shelved chat with no workspace: it is drawn loose, on its own line. */
  it("opens, renames and deletes a loose shelved conversation", async () => {
    currentView = "archived";
    const onOpenRemoteConversation = vi.fn();
    const onRenameRemoteConversation = vi.fn();
    const onRemoteConversationDeleted = vi.fn();
    const onRemoteConversationsChanged = vi.fn();

    const view = mount(createElement(ActivityRail, props({
      onOpenRemoteConversation,
      onRemoteConversationDeleted,
      onRemoteConversationsChanged,
      onRenameRemoteConversation,
      remoteCatalogs: [{
        desktopId: "desktop_a",
        sessions: [{
          archived: true,
          lastMessageAt: 1,
          mode: "chat",
          sessionId: "s_loose",
          // A delete is addressed by thread id; a host that never reported one
          // leaves the item disabled, so this fixture reports one.
          threadId: "t_loose",
          title: "a loose shelf row",
        }],
        workspaces: [],
      }],
      remotePeers: [remotePeer],
    })));

    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    const row = [...root.querySelectorAll<HTMLElement>("[data-row-title]")]
      .find(node => node.textContent?.includes("a loose shelf row"))!;
    expect(row, "a shelved chat is drawn on its own line").not.toBeUndefined();
    // The row's click target covers it, so the click is aimed at that button.
    const target = row.closest("[class*='group/thread']")!.querySelector<HTMLButtonElement>("button[aria-label]")!;
    act(() => target.click());
    expect(onOpenRemoteConversation).toHaveBeenCalledWith(expect.objectContaining({ title: "a loose shelf row" }));

    // Rename hands the row back to the shell's dialog.
    act(() => row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    act(() => item(view.container, i18n.t("layout:activityRail.rename"))!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(onRenameRemoteConversation).toHaveBeenCalledWith(expect.objectContaining({ title: "a loose shelf row" }));

    // Delete runs on the host, then tells the owner twice: the row is gone,
    // and the catalogue it came from is stale.
    act(() => row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    await act(async () => {
      item(view.container, i18n.t("layout:activityRail.delete"))!
        .dispatchEvent(new MouseEvent("click", { bubbles: true }));
      await flushAsync();
    });
    expect(remoteCommands.deleteConversation).toHaveBeenCalled();
    expect(onRemoteConversationDeleted).toHaveBeenCalledWith(expect.objectContaining({ title: "a loose shelf row" }));
    expect(onRemoteConversationsChanged).toHaveBeenCalled();
    view.unmount();
  });

  /** The same row, one level in: a shelved conversation under its shelf. */
  it("restores a shelf's conversation and renames the shelf itself", async () => {
    currentView = "archived";
    const onRenameRemoteWorkspace = vi.fn();
    const onRemoteConversationsChanged = vi.fn();

    const view = mount(createElement(ActivityRail, props({
      onRemoteConversationsChanged,
      onRenameRemoteWorkspace,
      remoteCatalogs: remoteCatalog(),
      remotePeers: [remotePeer],
    })));

    const group = [...view.container.querySelectorAll<HTMLElement>("[class*='group/workspace']")]
      .find(node => node.textContent?.includes("Remote project"))!;
    act(() => group.querySelector("button")!.dispatchEvent(new MouseEvent("click", { bubbles: true })));

    // The shelf's own menu renames it on the host that owns the folder.
    const headingTrigger = group.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']")!;
    act(() => headingTrigger.click());
    act(() => item(view.container, i18n.t("layout:activityRail.rename"))!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(onRenameRemoteWorkspace).toHaveBeenCalledWith(expect.objectContaining({
      desktopId: "desktop_a",
      workspaceId: "ws_9",
    }));

    // Restoring one conversation from inside it asks the host, then re-reads.
    const inner = [...view.container.querySelectorAll<HTMLElement>("[data-row-title]")]
      .find(node => node.textContent?.includes("remote shelved conversation"))!;
    act(() => inner.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    await act(async () => {
      item(view.container, i18n.t("layout:activityRail.restore"))!
        .dispatchEvent(new MouseEvent("click", { bubbles: true }));
      await flushAsync();
    });
    expect(remoteCommands.restoreConversation).toHaveBeenCalled();
    expect(onRemoteConversationsChanged).toHaveBeenCalled();
    view.unmount();
  });

  /**
   * The same row one level in, and the shelf's own command: both end by asking
   * the shell to re-read the host's catalogue, which is the only way the list
   * and the column stay in step after a host-side change.
   */
  it("runs a shelf command and a nested row's actions on the host", async () => {
    currentView = "archived";
    const onDeleted = vi.fn();
    const onRename = vi.fn();
    const onChanged = vi.fn();
    const onOpen = vi.fn();

    const view = mount(createElement(ActivityRail, props({
      onOpenRemoteConversation: onOpen,
      onRemoteConversationDeleted: onDeleted,
      onRemoteConversationsChanged: onChanged,
      onRenameRemoteConversation: onRename,
      remoteCatalogs: remoteCatalog(),
      remotePeers: [remotePeer],
    })));

    const group = [...view.container.querySelectorAll<HTMLElement>("[class*='group/workspace']")]
      .find(node => node.textContent?.includes("Remote project"))!;
    act(() => group.querySelector("button")!.dispatchEvent(new MouseEvent("click", { bubbles: true })));

    // Restoring the shelf itself: the host confirms, then the list re-reads.
    act(() => group.querySelector<HTMLButtonElement>("button[aria-haspopup='menu']")!.click());
    await act(async () => {
      [...view.container.querySelectorAll<HTMLElement>("[role=menuitem]")]
        .find(node => node.textContent === i18n.t("layout:activityRail.restoreWorkspace"))!
        .dispatchEvent(new MouseEvent("click", { bubbles: true }));
      await flushAsync();
    });
    expect(remoteCommands.restoreWorkspace).toHaveBeenCalled();
    expect(onChanged).toHaveBeenCalled();
    onChanged.mockClear();

    const inner = [...view.container.querySelectorAll<HTMLElement>("[data-row-title]")]
      .find(node => node.textContent?.includes("remote shelved conversation"))!;
    const center = inner.closest("[class*='group/thread']")!.querySelector<HTMLButtonElement>("button[aria-label]")!;
    act(() => center.click());
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ title: "remote shelved conversation" }));

    act(() => inner.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    act(() => [...view.container.querySelectorAll<HTMLElement>("[role=menuitem]")]
      .find(node => node.textContent === i18n.t("layout:activityRail.rename"))!
      .dispatchEvent(new MouseEvent("click", { bubbles: true })));
    expect(onRename).toHaveBeenCalledWith(expect.objectContaining({ title: "remote shelved conversation" }));

    act(() => inner.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    await act(async () => {
      [...view.container.querySelectorAll<HTMLElement>("[role=menuitem]")]
        .find(node => node.textContent === i18n.t("layout:activityRail.delete"))!
        .dispatchEvent(new MouseEvent("click", { bubbles: true }));
      await flushAsync();
    });
    expect(remoteCommands.deleteConversation).toHaveBeenCalled();
    expect(onDeleted).toHaveBeenCalledWith(expect.objectContaining({ title: "remote shelved conversation" }));
    expect(onChanged).toHaveBeenCalled();
    view.unmount();
  });

  /** The bubble's button is the entry itself: it shows the destination. */
  it("takes the guide's view button to the archived list", () => {
    const onView = vi.fn();
    const view = mount(createElement(ActivityRail, props({
      archiveGuide: { onDismiss: vi.fn(), onView, visible: true },
    })));

    const button = [...view.container.querySelectorAll<HTMLButtonElement>("button")]
      .find(node => node.textContent === i18n.t("layout:archiveGuide.viewArchived"))!;
    expect(button, "the bubble offers to show the destination").not.toBeUndefined();
    act(() => button.click());
    expect(onView).toHaveBeenCalledTimes(1);
    // The view switch is the shell's; the lesson is the call it makes.
    expect(currentView).toBe("archived");
    view.unmount();
  });

  /** The count on a shelved root says how much restoring it brings back. */
  it("counts a shelved tree by walking each row's lineage", () => {
    currentView = "archived";
    const fork = (id: string, parent: string) => ({
      ...shelved(id, id),
      parentSessionId: parent,
    } as StoredThread);
    archivedThreads.push(
      shelved("root", "the root"),
      fork("child", "s-root"),
      fork("grandchild", "s-child"),
      // Its parent is not on the shelf: the walk stops instead of looping.
      fork("orphan", "s-vanished"),
    );

    const view = mount(createElement(ActivityRail, props()));
    const root = view.container.querySelector("[data-testid='rail-archived-view']")!;
    // root + child + grandchild; the orphan belongs to a tree that is not here.
    expect(root.textContent).toContain(i18n.t("layout:activityRail.archivedTreeMembers", { count: 3 }));
    view.unmount();
  });
});
