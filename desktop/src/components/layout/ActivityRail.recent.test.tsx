// @vitest-environment jsdom
import type { ComponentProps, ReactElement } from "react";
import type { StoredThread } from "../../integrations/storage/threadStore";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { resetAllCommandBindings } from "../../features/keyboard/shortcuts";
import { installShortcuts } from "../../test/installShortcuts";
import { ActivityRail } from "./ActivityRail";
import { RECENT_PAGE_SIZE } from "./recentOrder";

/**
 * The rail's second view: every conversation in one list, split by whether its
 * run is still in flight.
 *
 * The assertions read the *document order of the drawn rows*, because that is
 * what the view is: where a row sits relative to the others. "The title is
 * somewhere on the page" would pass for a list in any order at all.
 */

vi.mock("../../integrations/skills/skillsClient", () => ({ listInstalledSkills: async () => [] }));
vi.mock("../../integrations/agent/agentStateCache", () => ({ useCachedAgentState: () => undefined }));
vi.mock("../../lib/useIsFullscreen", () => ({ useIsFullscreen: () => false }));
vi.mock("./hooks/usePendingApprovalCounts", () => ({ usePendingApprovalCounts: () => new Map() }));
vi.mock("../../lib/useFloatingScrollbar", () => ({
  useFloatingScrollbar: () => ({ scrollRef: { current: null }, scrollbar: { height: 0, top: 0, visible: false }, handleScroll: () => {}, handleThumbPointerDown: () => {} }),
}));

const minute = 60_000;
const hour = 60 * minute;
const now = Date.UTC(2026, 9, 21, 12, 0, 0);

function thread(id: string, overrides: Partial<StoredThread> = {}): StoredThread {
  return {
    id,
    agentSessionId: id,
    title: id,
    mode: "chat",
    workspaceId: `ws-${id}`,
    status: "active",
    pinned: false,
    readonly: false,
    createdAt: now - 24 * hour,
    updatedAt: now,
    lastMessageAt: now,
    ...overrides,
  };
}

function mount(node: ReactElement) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => root.render(node));
  return {
    container,
    rerender: (next: ReactElement) => act(() => root.render(next)),
    unmount: () => {
      act(() => root.unmount());
      container.remove();
    },
  };
}

function props(
  threads: StoredThread[],
  overrides: Partial<ComponentProps<typeof ActivityRail>> = {},
): ComponentProps<typeof ActivityRail> {
  return {
    active: "chat" as const,
    activeThreadId: null,
    expanded: true,
    futureSessionStatus: "authenticated",
    onBatchDeleteThreads: vi.fn(),
    onDeleteRemoteConversations: vi.fn(),
    onRemoteConversationDeleted: vi.fn(),
    onChange: vi.fn(),
    onDeleteThread: vi.fn(),
    onDeleteWorkspace: vi.fn(),
    onDismissSkillIntro: vi.fn(),
    onNewChat: vi.fn(),
    onNewWorkspace: vi.fn(),
    onOpenModels: vi.fn(),
    onRenameThread: vi.fn(),
    onRenameWorkspace: vi.fn(),
    onRestoreThread: vi.fn(),
    onSelectThread: vi.fn(),
    onSelectWorkspace: vi.fn(),
    onToggleExpanded: vi.fn(),
    onTogglePinThread: vi.fn(),
    onTogglePinWorkspace: vi.fn(),
    skillIntroDismissed: true,
    threadRunStatuses: {},
    threadStreamingStatuses: {},
    threads,
    unreadThreadIds: new Set<string>(),
    userEmail: "alice@example.com",
    workspaces: [],
    ...overrides,
  };
}

/**
 * The rows' own checkboxes, by label.
 *
 * The batch's toolbar has its own select-all box; these are the rows'.
 */
function rowCheckboxes(container: HTMLElement): string[] {
  return [...container.querySelectorAll("input[type=\"checkbox\"]")]
    .map(box => box.getAttribute("aria-label") ?? "")
    .filter(label => label.startsWith("Select "));
}

/** Switch the rail to the second view, the way a reader does. */
function showRecent(container: HTMLElement) {
  const trigger = container.querySelector<HTMLButtonElement>("[data-testid=\"rail-view-recent\"]")!;
  act(() => trigger.click());
}

/** A workspace, for the cases that need the tree half to have something to draw. */
function workspace(id: string, name: string) {
  return {
    id,
    name,
    kind: "user" as const,
    path: `/tmp/${id}`,
    cleanupStatus: "active" as const,
    createdAt: 0,
    updatedAt: 0,
  };
}

/** The row titles the list draws, in document order. */
function drawnTitles(container: HTMLElement): string[] {
  const list = container.querySelector("[data-testid=\"recent-rows\"]");
  if (!list)
    return [];
  // The title is the row's full-width click target, so this reads what the row
  // *is* rather than what its text happens to contain (the age is on the row
  // too, and would otherwise be read as part of the title).
  return [...list.querySelectorAll<HTMLElement>("[data-testid=\"recent-row\"]")]
    .map(row => row.querySelector("button")?.getAttribute("aria-label") ?? "");
}

/** What each caption says, in order, with the count it reports. */
function captions(container: HTMLElement): string[] {
  const list = container.querySelector("[data-testid=\"recent-rows\"]");
  if (!list)
    return [];
  return [...list.querySelectorAll<HTMLElement>("[data-recent-section]")].map((section) => {
    const kind = section.getAttribute("data-recent-section");
    const label = section.querySelector("[data-recent-count]")?.parentElement?.textContent?.replace(/\d+$/, "") ?? "";
    const count = section.querySelector("[data-recent-count]")?.getAttribute("data-recent-count");
    return `${kind}:${label.trim()}:${count}`;
  });
}

beforeEach(() => {
  localStorage.clear();
});
afterEach(() => {
  localStorage.clear();
});

describe("the rail's view switch", () => {
  it("opens on the tree, and the switch says which list is showing", () => {
    const view = mount(<ActivityRail {...props([thread("a")])} />);
    const tree = view.container.querySelector("[data-testid=\"rail-view-workspace\"]")!;
    const recent = view.container.querySelector("[data-testid=\"rail-view-recent\"]")!;
    expect(tree.getAttribute("aria-pressed")).toBe("true");
    expect(recent.getAttribute("aria-pressed")).toBe("false");
    // No recent list yet: the tree is what is drawn.
    expect(view.container.querySelector("[data-testid=\"recent-rows\"]")).toBeNull();
    view.unmount();
  });

  it("draws every conversation flat, with no heading for where it lives", () => {
    const view = mount(
      <ActivityRail {...props([
        thread("in-workspace", { mode: "workspace", title: "In a workspace" }),
        thread("a-chat", { mode: "chat", title: "A chat" }),
      ])}
      />,
    );
    showRecent(view.container);
    // The tree's headings are gone: the list is the flat rows and their two
    // captions, with no workspace heading and no chats heading above them.
    const list = view.container.querySelector("[data-testid=\"recent-rows\"]")!;
    expect(list).not.toBeNull();
    expect(captions(view.container)).toEqual(["earlier:Earlier:2"]);
    expect(drawnTitles(view.container)).toEqual(["A chat", "In a workspace"]);
    // The only "Workspaces" left on screen is the switch's own label.
    expect(list.textContent).not.toContain("Workspaces");
    view.unmount();
  });
});

describe("the recent view's order", () => {
  it("puts the runs in flight above the rest, ranked by when they started", () => {
    const view = mount(
      <ActivityRail {...props(
        [
        // Started first, spoke most recently: by activity it would lead, by
        // creation it is the last of the running rows. This is the jump the
        // ordering exists to remove.
          thread("busy-old", { title: "Busy old", createdAt: now - 3 * hour, lastMessageAt: now - 1_000 }),
          thread("busy-new", { title: "Busy new", createdAt: now - minute, lastMessageAt: now - minute }),
          // A run waiting on the reader: not streaming, and the first thing the
          // view should offer once it is the newest conversation of the bunch.
          thread("approval", { title: "Approval", createdAt: now - minute / 2, lastMessageAt: now - 30 * minute }),
          thread("idle-new", { title: "Idle new", createdAt: now - 10 * minute, lastMessageAt: now - 2 * minute }),
          thread("idle-old", { title: "Idle old", createdAt: now - 5 * hour, lastMessageAt: now - 90 * minute }),
        ],
        {
          threadRunStatuses: {
            "busy-old": { status: "running", endedAt: null },
            "busy-new": { status: "running", endedAt: null },
            "approval": { status: "waiting_approval", endedAt: null },
          },
        },
      )}
      />,
    );
    showRecent(view.container);

    expect(captions(view.container)).toEqual(["active:Active:3", "earlier:Earlier:2"]);
    expect(drawnTitles(view.container)).toEqual([
      // Active, by start time: the approval row started after both runs.
      "Approval",
      "Busy new",
      "Busy old",
      // Earlier, by last reply.
      "Idle new",
      "Idle old",
    ]);
    view.unmount();
  });

  it("follows a run the agent reports as streaming without a local run row", () => {
    const view = mount(
      <ActivityRail {...props(
        [thread("tui-run", { title: "Started elsewhere", lastMessageAt: now - 5 * minute })],
        { threadStreamingStatuses: { "tui-run": true } },
      )}
      />,
    );
    showRecent(view.container);
    expect(captions(view.container)).toEqual(["active:Active:1"]);
    view.unmount();
  });

  it("keeps a pinned conversation in its place, with its marker still drawn", () => {
    const pinned = thread("pinned-stale", { title: "Pinned stale", pinned: true, lastMessageAt: now - 90 * minute });
    const fresh = thread("fresh", { title: "Fresh", lastMessageAt: now - minute });
    const view = mount(
      <ActivityRail {...props([pinned, fresh], {
        // The view draws the rows its stream returned, and the recent page
        // carries pins (host `pinned_page_clause`): a pinned conversation that
        // is in the stream is an ordinary row here, not a section of its own.
        recentThreadIds: new Set([pinned.id, fresh.id]),
      })}
      />,
    );
    showRecent(view.container);
    // No pinned section: this view ranks by one clock and draws the pin as a
    // marker, so the row is not lifted to the top.
    expect(captions(view.container)).toEqual(["earlier:Earlier:2"]);
    expect(drawnTitles(view.container)).toEqual(["Fresh", "Pinned stale"]);
    view.unmount();
  });

  it("keeps this machine's order when a paired machine's rows are in the list", () => {
    const view = mount(
      <ActivityRail {...props(
        [thread("local", { title: "Local", lastMessageAt: now - 10 * minute })],
        {
          remoteCatalogs: [{
            desktopId: "desk-b",
            sessions: [{
              sessionId: "remote",
              title: "Remote",
              mode: "chat",
              streaming: true,
              // Started later than the local row: it leads the active stretch.
              createdAt: now - minute,
              lastMessageAt: now - 20_000,
            }],
          }],
        },
      )}
      />,
    );
    showRecent(view.container);
    expect(captions(view.container)).toEqual(["active:Active:1", "earlier:Earlier:1"]);
    // The remote row names its machine in its own label: in a flat list of
    // several machines' conversations, which pane a row came from is not
    // something a heading above it can say.
    expect(drawnTitles(view.container)).toEqual(["Remote · desk-b", "Local"]);
    view.unmount();
  });

  /**
   * The age a row draws, which is computed from the row's own activity stamp.
   *
   * Read from the row's stamp span rather than its title, because the title is
   * the button's accessible name and never contains the age. The row is
   * addressed by its merged key, which names its machine as well as its id.
   */
  function rowAge(container: HTMLElement, key: string): string | null {
    const row = container.querySelector(`[data-recent-row="local::${key}"]`);
    return row?.querySelector("span.text-2xs")?.textContent ?? null;
  }

  /**
   * A row whose activity stamp advanced must re-age and re-place itself.
   *
   * This is what an externally-driven run now pushes (the row's `lastMessageAt`
   * changed, nothing else): the label was cached against the old row data, so a
   * list that rendered the moved stamp but kept the old age would show "an hour
   * ago" under a conversation that is answering right now, in the old place.
   */
  it("re-ages and re-places a row whose activity stamp advanced", () => {
    const stale = thread("stale", { title: "Stale", createdAt: now - 3 * hour, lastMessageAt: now - 90 * minute });
    const other = thread("other", { title: "Other", createdAt: now - 2 * hour, lastMessageAt: now - minute });
    const view = mount(<ActivityRail {...props([stale, other])} />);
    showRecent(view.container);
    expect(drawnTitles(view.container)).toEqual(["Other", "Stale"]);
    expect(rowAge(view.container, "stale")).not.toBe("just now");

    // The backend recorded activity for the stale conversation (a CLI/scheduled
    // run) and the store patched its row: nothing else about the row changed.
    view.rerender(
      <ActivityRail {...props([{ ...stale, lastMessageAt: Date.now() }, other])} />,
    );
    expect(rowAge(view.container, "stale")).toBe("just now");
    expect(drawnTitles(view.container)).toEqual(["Stale", "Other"]);
    view.unmount();
  });
});

describe("a row with no activity stamp", () => {
  it("draws a host's row without an age instead of inventing one", () => {
    // A local row's stamp is coalesced (`lastMessageAt ?? updatedAt ?? createdAt`), so it
    // is never null. A *host's* row is whatever its catalogue sent: a host that predates
    // the field sends none, and an age built from null would print 1970. The row keeps
    // its place (ranked by creation) and simply says nothing about when it last spoke.
    const view = mount(
      <ActivityRail {...props([], {
        remoteCatalogs: [{
          desktopId: "desk-c",
          sessions: [{ sessionId: "say-nothing", title: "Quiet host row", mode: "chat", streaming: false, createdAt: now - hour }],
        }],
      })}
      />,
    );
    showRecent(view.container);

    const row = view.container.querySelector("[data-recent-row=\"desk-c::say-nothing\"]");
    expect(row, "the host's row").not.toBeNull();
    expect(row!.textContent).not.toContain("ago");
    view.unmount();
  });

  it("still counts as a search result, so the list does not claim there are none", () => {
    // The same row has to be findable: `hasSearchResults` reads the recent list first in
    // this view, and a row drawn by a filter that "found nothing" is the contradiction
    // this asserts against.
    const unstamped = thread("unstamped", { title: "Needle", createdAt: now - hour, lastMessageAt: null });
    const view = mount(<ActivityRail {...props([unstamped])} />);
    showRecent(view.container);
    act(() => view.container.querySelector<HTMLButtonElement>("button[aria-label='Search conversations']")!.click());
    const input = view.container.querySelector<HTMLInputElement>("input[aria-label='Search conversations']")!;
    act(() => {
      const descriptor = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
      descriptor?.set?.call(input, "needle");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });

    expect(drawnTitles(view.container)).toEqual(["Needle"]);
    expect(view.container.textContent).not.toContain("No conversations match");
    view.unmount();
  });
});

describe("child conversations in the recent view", () => {
  /**
   * The `/future-goal` shape: a conversation that started a worker session for
   * each piece of work. The workers are newer than the conversation, so a list
   * that ranked every session put them above it — which is what the reader was
   * complaining about: the conversations they made were buried under the work.
   */
  function goal(): StoredThread[] {
    return [
      thread("goal", { title: "Goal", createdAt: now - 3 * hour, lastMessageAt: now - 2 * minute }),
      thread("worker", {
        title: "Worker",
        parentSessionId: "goal",
        createdAt: now - 2 * minute,
        lastMessageAt: now - minute,
      }),
      thread("helper", {
        title: "Helper",
        parentSessionId: "worker",
        createdAt: now - minute,
        lastMessageAt: now - 30_000,
      }),
      thread("other", { title: "Other", createdAt: now - 5 * hour, lastMessageAt: now - 10 * minute }),
    ];
  }

  it("lists the conversation, not the sessions it started", () => {
    const view = mount(<ActivityRail {...props(goal())} />);
    showRecent(view.container);

    // The workers are absent from the list even though they are the newest
    // rows in it, and the caption counts the conversations the reader made.
    expect(drawnTitles(view.container)).toEqual(["Goal", "Other"]);
    expect(captions(view.container)).toEqual(["earlier:Earlier:2"]);
    view.unmount();
  });

  it("files the conversation under Active while its worker runs", () => {
    // A child is never a row of the view's own: its work is its conversation's.
    // So the conversation is what the stretch moves, not the worker — filing the
    // conversation under "Earlier" while a worker produced output put the one
    // conversation that was working with the ones that had stopped. The phone's
    // 最近 page splits by the same rule; this is the two lists being one list.
    const view = mount(
      <ActivityRail {...props(goal(), {
        threadRunStatuses: { worker: { status: "running", endedAt: null } },
      })}
      />,
    );
    showRecent(view.container);

    expect(captions(view.container)).toEqual(["active:Active:1", "earlier:Earlier:1"]);
    // The conversation leads, and its worker is still inside the fold rather
    // than drawn as a row that claimed to be running.
    expect(drawnTitles(view.container)).toEqual(["Goal", "Other"]);
    expect(view.container.querySelector("[data-recent-row=\"local::worker\"]")).toBeNull();
    view.unmount();
  });

  it("keeps the conversation even when its page has not arrived", () => {
    // A long goal run speaks through its worker, not through the conversation:
    // the conversation's own reply can be older than the page's window, so the
    // rows that make it "active" have to be kept by the promotion, not by
    // whatever the stream happened to page in.
    const view = mount(
      <ActivityRail {...props(goal(), {
        recentThreadIds: new Set(["other", "worker"]),
        threadRunStatuses: { worker: { status: "running", endedAt: null } },
      })}
      />,
    );
    showRecent(view.container);

    expect(drawnTitles(view.container)).toEqual(["Goal", "Other"]);
    expect(captions(view.container)).toEqual(["active:Active:1", "earlier:Earlier:1"]);
    view.unmount();
  });

  it("draws the children under their conversation when its + is opened", () => {
    const view = mount(<ActivityRail {...props(goal())} />);
    showRecent(view.container);

    const row = (key: string) => view.container.querySelector<HTMLElement>(`[data-recent-row="local::${key}"]`)!;
    const rowStyle = (key: string) => row(key).querySelector<HTMLElement>("div[style]")!.style;
    const toggle = (key: string) => row(key).querySelector<HTMLButtonElement>("button[aria-expanded]:not([aria-haspopup])")!;
    // A childless conversation has no + at all.
    expect(toggle("other")).toBeNull();
    expect(toggle("goal").getAttribute("aria-expanded")).toBe("false");

    act(() => toggle("goal").click());

    // Only the direct worker appears: a child's own children need its own open.
    expect(drawnTitles(view.container)).toEqual(["Goal", "Worker", "Other"]);
    // One level in, on the tree's own 20px step — the row lands on its parent's
    // title column rather than merely looking nested.
    expect(rowStyle("goal").paddingLeft).toBe("16px");
    expect(rowStyle("worker").paddingLeft).toBe("36px");
    // The caption still counts conversations: the worker is not one of them.
    expect(captions(view.container)).toEqual(["earlier:Earlier:2"]);

    act(() => toggle("worker").click());
    expect(drawnTitles(view.container)).toEqual(["Goal", "Worker", "Helper", "Other"]);

    act(() => toggle("goal").click());
    // Folding the conversation takes its whole subtree with it.
    expect(drawnTitles(view.container)).toEqual(["Goal", "Other"]);
    view.unmount();
  });

  it("lifts a conversation on another machine by its worker's run the same way", () => {
    // The merged list is one list: whose catalogue named the child does not
    // change the rule, and the host reports its worker's state on the row it
    // sent.
    const view = mount(
      <ActivityRail {...props([], {
        remoteCatalogs: [{
          desktopId: "desk-b",
          sessions: [
            {
              sessionId: "parent",
              title: "Remote goal",
              mode: "chat",
              createdAt: now - hour,
              lastMessageAt: now - 10 * minute,
            },
            {
              sessionId: "worker",
              title: "Remote worker",
              mode: "chat",
              parentSessionId: "parent",
              status: "running",
              createdAt: now - minute,
              lastMessageAt: now - 30_000,
            },
          ],
        }],
      })}
      />,
    );
    showRecent(view.container);

    expect(captions(view.container)).toEqual(["active:Active:1"]);
    expect(drawnTitles(view.container)).toEqual(["Remote goal · desk-b"]);
    view.unmount();
  });

  it("hides a worker whose conversation sits on another machine the same way", () => {
    // The lineage is the host's to report, and the merged list is one list: a
    // child is a child whichever machine's catalogue named it.
    const view = mount(
      <ActivityRail {...props([], {
        remoteCatalogs: [{
          desktopId: "desk-b",
          sessions: [
            {
              sessionId: "parent",
              title: "Remote goal",
              mode: "chat",
              createdAt: now - hour,
              lastMessageAt: now - 10 * minute,
            },
            {
              sessionId: "worker",
              title: "Remote worker",
              mode: "chat",
              parentSessionId: "parent",
              createdAt: now - minute,
              lastMessageAt: now - minute,
            },
          ],
        }],
      })}
      />,
    );
    showRecent(view.container);

    expect(drawnTitles(view.container)).toEqual(["Remote goal · desk-b"]);
    const toggle = view.container.querySelector<HTMLButtonElement>(
      "[data-recent-row=\"desk-b::parent\"] button[aria-expanded]:not([aria-haspopup])",
    )!;
    act(() => toggle.click());
    expect(drawnTitles(view.container)).toEqual(["Remote goal · desk-b", "Remote worker · desk-b"]);
    view.unmount();
  });
});

/**
 * The recent view pages its own stream.
 *
 * Reported as "after a restart the recent list lost most of my conversations":
 * the view used to rank whatever rows some other scope had loaded — the chat
 * section's first page of ten, plus whichever workspace group happened to be
 * expanded — and never asked for the one stream that spans the store. These
 * cases pin the contract down: the rows drawn are the stream's page (not every
 * loaded row), the number under the list is the stream's real remainder, and one
 * click reveals exactly that many.
 */
describe("the recent view's stream", () => {
  /** `count` conversations of a stream, from `offset`. */
  function streamed(count: number, offset = 0) {
    return Array.from({ length: count }, (_, index) => thread(`idle-${offset + index}`, {
      title: `Idle ${offset + index}`,
      createdAt: now - (offset + index + 2) * minute,
      lastMessageAt: now - (offset + index + 1) * minute,
    }));
  }

  it("draws everything the stream has loaded, with no second window on top", () => {
    // Two pages are in (60 conversations, six times the tree's ten). The list
    // draws all sixty: "how much of the earlier stretch is shown" is the
    // stream's business now, and a client-side window applied here as well would
    // hide rows that are already paid for — and hide them from the keyboard walk
    // that steps this same order.
    const loaded = streamed(2 * RECENT_PAGE_SIZE);
    const view = mount(
      <ActivityRail {...props(loaded, {
        recentThreadIds: new Set(loaded.map(row => row.id)),
        threadScopeRemaining: scope => (scope === "recent" ? 300 - 2 * RECENT_PAGE_SIZE : 0),
      })}
      />,
    );
    showRecent(view.container);

    expect(drawnTitles(view.container)).toHaveLength(2 * RECENT_PAGE_SIZE);
    expect(captions(view.container)).toEqual([`earlier:Earlier:${2 * RECENT_PAGE_SIZE}`]);
    view.unmount();
  });

  it("draws the stream's rows only, not every row another scope loaded", () => {
    // Twenty rows are in the store because their workspace group was opened;
    // the stream's page holds ten of them. Drawing the other ten would make the
    // list's order depend on which groups the reader visited.
    const loaded = streamed(20);
    const page = loaded.slice(0, 10);
    const view = mount(
      <ActivityRail {...props(loaded, {
        recentThreadIds: new Set(page.map(row => row.id)),
        threadScopeRemaining: () => 10,
      })}
      />,
    );
    showRecent(view.container);

    expect(drawnTitles(view.container)).toEqual(page.map(row => row.title));
    view.unmount();
  });

  it("names the stream's real remainder and reveals all of it in one go", () => {
    // 476 behind the page: the control says 476, and one click asks for all of
    // them (the store walks the cursor). A control that names the page size, or
    // that loads one page after naming the remainder, is the defect this fixes.
    const page = streamed(RECENT_PAGE_SIZE);
    const loadRemainingThreadScope = vi.fn(async () => {});
    const view = mount(
      <ActivityRail {...props(page, {
        loadRemainingThreadScope,
        recentThreadIds: new Set(page.map(row => row.id)),
        threadScopeRemaining: scope => (scope === "recent" ? 476 : 0),
      })}
      />,
    );
    showRecent(view.container);

    const more = view.container.querySelector<HTMLButtonElement>("[data-testid=\"recent-show-more\"]")!;
    expect(more.textContent).toContain("476");

    act(() => more.click());
    expect(loadRemainingThreadScope).toHaveBeenCalledWith("recent");
    view.unmount();
  });

  /**
   * One control across both views.
   *
   * Reported as “the `show N more` under Recent and under Workspace look
   * different, and the Recent one is not aligned with the titles”. The recent
   * view drew its own centred, bordered, accent-tinted pill while every other
   * list drew the left-aligned muted row — so the same sentence was two
   * different kinds of button a tab apart, and only one of them started on the
   * conversations' column. Both now render `RailLoadMoreRow`.
   */
  it("draws the same load-more control, on the same column, as the workspace list", () => {
    const page = streamed(RECENT_PAGE_SIZE);
    const view = mount(
      <ActivityRail {...props(page, {
        loadRemainingThreadScope: vi.fn(async () => {}),
        recentThreadIds: new Set(page.map(row => row.id)),
        threadScopeHasMore: () => true,
        threadScopeRemaining: (scope: string) => (scope === "recent" ? 5 : 7),
        workspaces: [workspace("ws", "Workspace")],
      })}
      />,
    );

    // The workspace view's own control — the shape both must share.
    const workspaceMore = [...view.container.querySelectorAll<HTMLButtonElement>("[data-testid=\"rail-load-more\"]")]
      .find(row => row.textContent?.includes("7"));
    expect(workspaceMore).toBeTruthy();

    showRecent(view.container);
    const recentMore = view.container.querySelector<HTMLButtonElement>("[data-testid=\"recent-show-more\"]")!;
    expect(recentMore).toBeTruthy();

    // Same element classes, and the same left inset as the control it replaces:
    // the recent list's rows are top-level, so it must not be the 28px in-group
    // column either.
    expect(recentMore.className).toBe(workspaceMore!.className);
    expect(recentMore.style.paddingLeft).toBe("16px");
    // And it is neither centred nor painted as an accent pill, which is what the
    // report was about.
    expect(recentMore.className).not.toContain("justify-center");
    expect(recentMore.className).not.toContain("accent");
    view.unmount();
  });

  it("offers nothing when the stream has no remainder", () => {
    const page = streamed(RECENT_PAGE_SIZE);
    const view = mount(
      <ActivityRail {...props(page, {
        recentThreadIds: new Set(page.map(row => row.id)),
        threadScopeRemaining: () => 0,
      })}
      />,
    );
    showRecent(view.container);

    expect(view.container.querySelector("[data-testid=\"recent-show-more\"]")).toBeNull();
    view.unmount();
  });

  /**
   * One list, one control, whatever the remainders are made of.
   *
   * Reported as "why are there two, one 213 and one 702?": this view interleaves
   * this machine's stream with every paired host's catalogue window, and each
   * kept its own tail behind its own cursor — so two buttons with the same
   * sentence sat under one list and neither said which rows it continued. The
   * count is the sum because the click loads both, in one go.
   */
  it("says one number for both machines' remainders, and one click loads both", () => {
    const page = streamed(RECENT_PAGE_SIZE);
    const loadRemainingThreadScope = vi.fn(async () => {});
    const onLoadMoreRemoteSessions = vi.fn(async () => {});
    const view = mount(
      <ActivityRail {...props(page, {
        loadRemainingThreadScope,
        onLoadMoreRemoteSessions,
        recentThreadIds: new Set(page.map(row => row.id)),
        remoteCatalogs: [{
          desktopId: "desk-b",
          sessions: [{
            sessionId: "remote",
            title: "Remote",
            mode: "chat",
            createdAt: now - minute,
            lastMessageAt: now - minute,
          }],
          totalRoots: 3,
          nextCursor: "1:remote",
        }],
        remoteSessionsRemaining: 2,
        threadScopeRemaining: scope => (scope === "recent" ? 476 : 0),
      })}
      />,
    );
    showRecent(view.container);

    // One control, naming what the list holds back on both machines.
    const more = [...view.container.querySelectorAll<HTMLButtonElement>("[data-testid=\"recent-show-more\"]")];
    const remote = view.container.querySelector("[data-testid=\"rail-load-more\"]");
    expect(more).toHaveLength(1);
    expect(remote).toBeNull();
    expect(more[0]!.textContent).toContain("478");

    act(() => more[0]!.click());
    expect(loadRemainingThreadScope).toHaveBeenCalledWith("recent");
    expect(onLoadMoreRemoteSessions).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it("still draws the control when only a host holds a remainder", () => {
    // This machine's stream is at its end and a host is not: the sum is the
    // host's remainder alone, and the click must not ask this machine for a page
    // it does not have.
    const page = streamed(RECENT_PAGE_SIZE);
    const loadRemainingThreadScope = vi.fn(async () => {});
    const onLoadMoreRemoteSessions = vi.fn(async () => {});
    const view = mount(
      <ActivityRail {...props(page, {
        loadRemainingThreadScope,
        onLoadMoreRemoteSessions,
        recentThreadIds: new Set(page.map(row => row.id)),
        remoteSessionsRemaining: 702,
        threadScopeRemaining: () => 0,
      })}
      />,
    );
    showRecent(view.container);

    const more = view.container.querySelector<HTMLButtonElement>("[data-testid=\"recent-show-more\"]")!;
    expect(more.textContent).toContain("702");

    act(() => more.click());
    expect(onLoadMoreRemoteSessions).toHaveBeenCalledTimes(1);
    expect(loadRemainingThreadScope).not.toHaveBeenCalled();
    view.unmount();
  });

  /**
   * A conversation the stream has not reached stays out of the list.
   *
   * Reported as "how does it jump from a day ago straight to twelve days ago":
   * pinned conversations are fetched whole as shortcuts, so a pin from twelve
   * days ago was drawn under yesterday's rows while everything between stayed
   * behind "show the rest" — a hole in what is supposed to be one recency order.
   * A pin the page *does* hold keeps its place and its marker.
   */
  it("does not slip a pinned conversation in ahead of the page it has not reached", () => {
    const page = streamed(RECENT_PAGE_SIZE);
    const inPage = thread("pinned-in-page", {
      title: "Pinned in page",
      pinned: true,
      lastMessageAt: now - 2 * minute,
    });
    const far = thread("pinned-far", {
      title: "Pinned twelve days ago",
      pinned: true,
      createdAt: now - 12 * 24 * hour,
      lastMessageAt: now - 12 * 24 * hour,
    });
    const view = mount(
      <ActivityRail {...props([...page, inPage, far], {
        recentThreadIds: new Set([...page.map(row => row.id), inPage.id]),
        threadScopeRemaining: () => 0,
      })}
      />,
    );
    showRecent(view.container);

    const titles = drawnTitles(view.container);
    expect(titles).toContain("Pinned in page");
    expect(titles).not.toContain("Pinned twelve days ago");
    // The page plus that one pin: nothing older slipped in.
    expect(titles).toHaveLength(RECENT_PAGE_SIZE + 1);
    view.unmount();
  });

  it("asks for the stream when the view is opened, and not before", () => {
    const ensureThreadScope = vi.fn();
    const view = mount(<ActivityRail {...props([thread("a")], { ensureThreadScope })} />);
    // The tree is the first screen; nothing has asked for the recent stream.
    expect(ensureThreadScope).not.toHaveBeenCalled();

    showRecent(view.container);
    expect(ensureThreadScope).toHaveBeenCalledWith("recent");
    view.unmount();
  });
});

describe("a batch in the recent view", () => {
  it("reaches a pinned conversation, which the tree leaves out", () => {
    // The tree lifts a pin above its groups, so a group's "select all" must not
    // sweep it up and it carries no checkbox. This view opens no such section —
    // the pin is a marker — so the row is one of the list's own rows, and leaving
    // it unselectable would put one row of this very list beyond the batch.
    const threads = [
      thread("pinned", { title: "Pinned one", pinned: true, lastMessageAt: now - minute }),
      thread("plain", { title: "Plain one", lastMessageAt: now - hour }),
    ];
    const view = mount(<ActivityRail {...props(threads)} />);

    // The tree: the pinned row is its own section, outside every group, so the
    // chat section's batch leaves it out.
    act(() => view.container.querySelector<HTMLButtonElement>("[aria-label=\"Chat section actions\"]")!.click());
    act(() => [...view.container.querySelectorAll<HTMLElement>("button")]
      .find(element => element.textContent === "Select chats")!
      .click());
    expect(rowCheckboxes(view.container)).toEqual(["Select Plain one"]);
    view.unmount();
  });

  /**
   * The recent list has no batch of its own.
   *
   * A batch is "the rows under this heading" — a workspace, the chats section —
   * and this list's only boundary is time, so a selection here would mean every
   * conversation on the machine. Nothing above the list offers one either, so a
   * conversation is removed from this view by its own row's menu.
   */
  it("offers no batch entry anywhere while the recent view is the list", () => {
    const threads = [
      thread("pinned", { title: "Pinned one", pinned: true, lastMessageAt: now - minute }),
      thread("plain", { title: "Plain one", lastMessageAt: now - hour }),
    ];
    const view = mount(<ActivityRail {...props(threads)} />);
    showRecent(view.container);

    expect(view.container.querySelector("button[aria-label='Recent list actions']")).toBeNull();
    // Both rows are drawn, and each keeps its own menu — that is how something
    // leaves this list.
    expect(rowCheckboxes(view.container)).toEqual([]);
    expect(view.container.querySelector("button[aria-label='Thread actions for Plain one']")).not.toBeNull();
    view.unmount();
  });
});

/**
 * Opening a conversation from this list keeps the reader in this list.
 *
 * Reported as "in the recent list, clicking a conversation jumps the sidebar to
 * the workspaces". The cause was that opening a conversation moved the list
 * selection along with it: the shell sets its section from the conversation's own
 * mode, and the rail followed that into the workspace list — so the row the
 * reader had just clicked disappeared from under the pointer. The list they
 * chose is theirs to change.
 *
 * The shell's half of that is asserted here too: `active` goes to "workspace"
 * (what the shell does for a workspace conversation) and the drawn list must not
 * move with it.
 */
describe("opening a conversation from the recent list", () => {
  it("keeps the recent list, whatever list the conversation belongs to", () => {
    const threads = [
      thread("in-workspace", { mode: "workspace", title: "In a workspace", workspaceId: "ws" }),
      thread("a-chat", { mode: "chat", title: "A chat" }),
    ];
    // A real workspace, so the tree half has something to draw: without one, a
    // regression that rendered both halves at once would look like a clean recent
    // list.
    const workspaces = [workspace("ws", "Charts")];
    const view = mount(<ActivityRail {...props(threads, { active: "chat", workspaces })} />);
    showRecent(view.container);
    expect(drawnTitles(view.container)).toEqual(["A chat", "In a workspace"]);

    // The shell selects the workspace conversation, and its section follows the
    // conversation's mode — the exact condition that used to move the list.
    view.rerender(
      <ActivityRail {...props(threads, { active: "workspace", activeThreadId: "in-workspace", workspaces })} />,
    );

    // Still the recent list, and *only* it: same rows, same caption, and none of
    // the tree's own furniture (a workspace group heading above the rows).
    expect(drawnTitles(view.container)).toEqual(["A chat", "In a workspace"]);
    expect(captions(view.container)).toEqual(["earlier:Earlier:2"]);
    expect(view.container.querySelector("[data-testid='local-group-heading']")).toBeNull();
    expect(view.container.querySelector("button[aria-label='Collapse workspace']")).toBeNull();
    view.unmount();
  });
});

describe("the recent view from the keyboard", () => {
  it("skips the children a folded conversation is hiding", async () => {
    resetAllCommandBindings();
    const uninstallShortcuts = installShortcuts();
    const onSelectThread = vi.fn();
    const threads = () => [
      thread("goal", { title: "Goal", createdAt: now - hour, lastMessageAt: now - minute }),
      thread("worker", {
        title: "Worker",
        parentSessionId: "goal",
        createdAt: now - minute,
        lastMessageAt: now,
      }),
      thread("other", { title: "Other", createdAt: now - 2 * hour, lastMessageAt: now - 10 * minute }),
    ];
    const view = mount(<ActivityRail {...props(threads(), { onSelectThread })} />);
    showRecent(view.container);

    const press = (init: KeyboardEventInit) => act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
    });
    // The fine move: `thread.next`. The coarse move (`group.next`, the same key
    // with shift) steps between conversations, so a child — drawn inside its
    // parent — is never one of its stops either way; this test is about the row
    // walk, which is the one a reader uses inside a conversation's subtree.
    const next = () => press({ code: "BracketRight", ctrlKey: true, key: "]" });

    // The worker is the newest row in the data and the last row the list draws:
    // a walk that stepped it would land somewhere the reader cannot see.
    next();
    expect(onSelectThread).toHaveBeenLastCalledWith(expect.objectContaining({ id: "goal" }));
    view.rerender(<ActivityRail {...props(threads(), { activeThreadId: "goal", onSelectThread })} />);
    next();
    expect(onSelectThread).toHaveBeenLastCalledWith(expect.objectContaining({ id: "other" }));

    // Opened, it is a row of the order like any other.
    act(() =>
      view.container
        .querySelector<HTMLButtonElement>("[data-recent-row=\"local::goal\"] button[aria-expanded]:not([aria-haspopup])")!
        .click());
    next();
    expect(onSelectThread).toHaveBeenLastCalledWith(expect.objectContaining({ id: "worker" }));

    view.unmount();
    uninstallShortcuts();
    resetAllCommandBindings();
  });

  it("walks the drawn order, not the tree's", async () => {
    // The rail's walk and the list it walks are one order: a view that drew one
    // list and stepped another would move the selection somewhere the reader
    // cannot see. The two orders must *differ* in this fixture or a walk that
    // still used the tree's would pass: `busy` started last and spoke longest
    // ago, so it is last in the tree and first here.
    resetAllCommandBindings();
    const uninstallShortcuts = installShortcuts();
    const onSelectThread = vi.fn();
    const view = mount(
      <ActivityRail {...props(
        [
          thread("busy", { title: "Busy", createdAt: now - minute, lastMessageAt: now - 3 * hour }),
          thread("fresh", { title: "Fresh", createdAt: now - 5 * hour, lastMessageAt: now - minute }),
          thread("idle-old", { title: "Idle old", createdAt: now - 6 * hour, lastMessageAt: now - 5 * hour }),
        ],
        { onSelectThread, threadRunStatuses: { busy: { status: "running", endedAt: null } } },
      )}
      />,
    );
    showRecent(view.container);

    const press = (init: KeyboardEventInit) => act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
    });
    // Nothing selected: the fine move starts at the first drawn row, which is the
    // active one — the same order the list draws.
    press({ code: "BracketRight", ctrlKey: true, key: "]", shiftKey: true });
    expect(onSelectThread).toHaveBeenLastCalledWith(expect.objectContaining({ id: "busy" }));

    // From the active row, the next stop is the finished one under it.
    view.rerender(
      <ActivityRail {...props(
        [
          thread("busy", { title: "Busy", createdAt: now - minute, lastMessageAt: now - 3 * hour }),
          thread("fresh", { title: "Fresh", createdAt: now - 5 * hour, lastMessageAt: now - minute }),
          thread("idle-old", { title: "Idle old", createdAt: now - 6 * hour, lastMessageAt: now - 5 * hour }),
        ],
        {
          activeThreadId: "busy",
          onSelectThread,
          threadRunStatuses: { busy: { status: "running", endedAt: null } },
        },
      )}
      />,
    );
    press({ code: "BracketRight", ctrlKey: true, key: "]", shiftKey: true });
    // The next stop is the row drawn under it — the newest *finished* conversation,
    // which is the tree's first row.
    expect(onSelectThread).toHaveBeenLastCalledWith(expect.objectContaining({ id: "fresh" }));

    view.unmount();
    uninstallShortcuts();
    resetAllCommandBindings();
  });
});

describe("the recent view and the tree do not leak into each other", () => {
  it("leaves the tree's order and grouping exactly as they were", () => {
    const threads = [
      thread("pinned", { title: "Pinned one", pinned: true, lastMessageAt: now - hour }),
      thread("ws-new", {
        mode: "workspace",
        workspaceId: "ws-alpha",
        title: "Workspace newest",
        lastMessageAt: now - minute,
      }),
      thread("ws-old", {
        mode: "workspace",
        workspaceId: "ws-alpha",
        title: "Workspace older",
        lastMessageAt: now - 2 * hour,
      }),
    ];
    const workspaces = [{
      cleanupStatus: "active" as const,
      createdAt: 0,
      id: "ws-alpha",
      kind: "user" as const,
      name: "Alpha",
      path: "/tmp/alpha",
      updatedAt: now,
    }];
    const view = mount(
      <ActivityRail {...props(threads, {
      // A run in flight, which the recent view would lift to the top. It must not
      // move inside the tree.
        threadRunStatuses: { "ws-old": { status: "running", endedAt: null } },
        workspaces,
      })}
      />,
    );

    // The tree: the pinned row above the workspace group, and the group's rows in
    // their own recency order — the running one stays second.
    const treeText = view.container.textContent ?? "";
    expect(treeText.indexOf("Pinned one")).toBeLessThan(treeText.indexOf("Workspace newest"));
    expect(treeText.indexOf("Workspace newest")).toBeLessThan(treeText.indexOf("Workspace older"));

    // And switching away and back changes nothing about it.
    showRecent(view.container);
    act(() => view.container.querySelector<HTMLButtonElement>("[data-testid=\"rail-view-workspace\"]")!.click());
    const again = view.container.textContent ?? "";
    expect(again.indexOf("Pinned one")).toBeLessThan(again.indexOf("Workspace newest"));
    expect(again.indexOf("Workspace newest")).toBeLessThan(again.indexOf("Workspace older"));
    view.unmount();
  });

  it("remembers the view across mounts", () => {
    const first = mount(<ActivityRail {...props([thread("a")])} />);
    showRecent(first.container);
    first.unmount();

    const second = mount(<ActivityRail {...props([thread("a")])} />);
    expect(second.container.querySelector("[data-testid=\"recent-rows\"]")).not.toBeNull();
    expect(second.container.querySelector("[data-testid=\"rail-view-recent\"]")!.getAttribute("aria-pressed"))
      .toBe("true");
    second.unmount();
  });
});

/**
 * The two views from the keyboard.
 *
 * The switch on screen is for a pointer; these are its keys. One key per answer
 * rather than a toggle, so pressing "the recent ones" twice stays where it is
 * instead of flipping to the list its label does not name.
 */
describe("the rail's two views from the keyboard", () => {
  let uninstallShortcuts: () => void;
  beforeEach(() => {
    resetAllCommandBindings();
    uninstallShortcuts = installShortcuts();
  });
  afterEach(() => {
    uninstallShortcuts();
    resetAllCommandBindings();
  });

  const press = (init: KeyboardEventInit) => act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
  });
  const pressed = (container: HTMLElement, id: string) =>
    container.querySelector(`[data-testid="rail-view-${id}"]`)?.getAttribute("aria-pressed");

  it("switches to the recent list and back to the tree", () => {
    const view = mount(<ActivityRail {...props([thread("one")])} />);
    expect(pressed(view.container, "workspace")).toBe("true");

    press({ altKey: true, code: "Digit1", ctrlKey: true, key: "1" });
    expect(pressed(view.container, "recent")).toBe("true");
    expect(pressed(view.container, "workspace")).toBe("false");

    // The same key again is still "the recent ones".
    press({ altKey: true, code: "Digit1", ctrlKey: true, key: "1" });
    expect(pressed(view.container, "recent")).toBe("true");

    press({ altKey: true, code: "Digit2", ctrlKey: true, key: "2" });
    expect(pressed(view.container, "workspace")).toBe("true");
    expect(pressed(view.container, "recent")).toBe("false");
    view.unmount();
  });

  it("leaves the keys unclaimed on a section with no list", () => {
    const view = mount(<ActivityRail {...props([thread("one")], { active: "skill" })} />);
    const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, altKey: true, code: "Digit1", ctrlKey: true, key: "1" });
    act(() => window.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(false);
    view.unmount();
  });
});

describe("where a flat row's conversation lives", () => {
  // The phone's flat list says it under each title. The rail's recent view is
  // the same list with the same gap — no heading above a row — so it says it the
  // same way; the tree view keeps saying it with headings.
  it("names the workspace under each recent row, and says Chat for a chat", () => {
    const view = mount(
      <ActivityRail {...props(
        [
          thread("in-workspace", { mode: "workspace", workspaceId: "ws-research", title: "In a workspace" }),
          thread("a-chat", { mode: "chat", title: "A chat" }),
        ],
        { workspaces: [workspace("ws-research", "Research")] },
      )}
      />,
    );
    try {
      showRecent(view.container);
      const subline = (key: string) =>
        view.container.querySelector(`[data-recent-row="local::${key}"] [data-row-subline]`)?.textContent;
      expect(subline("in-workspace")).toBe("Research");
      // A conversation with no workspace still says where it is, as the phone's
      // rows do: "Chat", not an empty line.
      expect(subline("a-chat")).toBe("Chat");
    }
    finally {
      view.unmount();
    }
  });

  it("leaves it to the tree view's headings", () => {
    const view = mount(
      <ActivityRail {...props(
        [thread("in-workspace", { mode: "workspace", workspaceId: "ws-research", title: "In a workspace" })],
        { workspaces: [workspace("ws-research", "Research")] },
      )}
      />,
    );
    try {
      // The tree draws this conversation under a heading named "Research", so
      // the row itself carries no second line.
      expect(view.container.textContent).toContain("Research");
      expect(view.container.querySelector("[data-row-subline]")).toBeNull();
    }
    finally {
      view.unmount();
    }
  });
});
