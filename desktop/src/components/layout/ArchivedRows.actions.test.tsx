// @vitest-environment jsdom
import type { StoredThread } from "../../integrations/storage/threadStore";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ArchivedThreadRow, ArchivedWorkspaceContents, ArchivedWorkspaceGroup } from "./ArchivedRows";

/**
 * The archived shelf's controls — the ones a reader actually presses.
 *
 * The sibling `ArchivedRows.test.tsx` pins the row's *shape* (flat shelf vs a
 * shelved workspace's own list). This file pins the behaviour behind that
 * shape: opening a row, ticking it in a batch, its own actions menu, the
 * workspace heading's right-click, and the three states a group's list can be
 * in before it has rows to draw.
 */

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

function thread(id = "shelved", overrides: Partial<StoredThread> = {}): StoredThread {
  return {
    id,
    agentSessionId: id,
    title: `Conversation ${id}`,
    mode: "workspace",
    workspaceId: "ws-research",
    status: "archived",
    pinned: false,
    readonly: false,
    createdAt: 0,
    updatedAt: 0,
    ...overrides,
  };
}

function mount(node: React.ReactElement) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => root.render(node));
  return {
    container,
    rerender: (next: React.ReactElement) => act(() => root.render(next)),
    unmount: () => {
      act(() => root.unmount());
      container.remove();
    },
  };
}

beforeEach(() => {
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    setTimeout(callback, 0, 0);
    return 0;
  });
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function rowHandlers() {
  return {
    onDelete: vi.fn(),
    onOpen: vi.fn(),
    onRename: vi.fn(),
    onRestore: vi.fn(),
  };
}

describe("a shelved row's controls", () => {
  it("opens the conversation from the row itself", () => {
    const handlers = rowHandlers();
    const target = thread("shelved-open");
    const view = mount(
      <ArchivedThreadRow active={false} members={1} thread={target} {...handlers} />,
    );
    act(() => view.container.querySelector<HTMLButtonElement>("button[aria-label=\"Conversation shelved-open\"]")!.click());
    expect(handlers.onOpen).toHaveBeenCalledWith(target);
    view.unmount();
  });

  it("ticks a row in a batch without also opening it", () => {
    const handlers = {
      ...rowHandlers(),
      onToggleExpanded: vi.fn(),
      onToggleSelection: vi.fn(),
    };
    const target = thread("ticked");
    const view = mount(
      <ArchivedThreadRow
        active={false}
        members={1}
        selected={false}
        selectionMode
        thread={target}
        {...handlers}
      />,
    );
    const box = view.container.querySelector<HTMLInputElement>("input[type=\"checkbox\"]")!;
    expect(box.getAttribute("aria-label")).toBe("Select Conversation ticked");
    act(() => box.click());
    expect(handlers.onToggleSelection).toHaveBeenCalledWith(target);
    expect(handlers.onOpen).not.toHaveBeenCalled();
    view.unmount();
  });

  it("opens its actions menu, runs Unarchive / Rename / Delete, and closes on Escape", () => {
    const handlers = rowHandlers();
    const target = thread("menu");
    const view = mount(
      <ArchivedThreadRow active={false} members={1} thread={target} {...handlers} />,
    );
    const trigger = view.container.querySelector<HTMLButtonElement>(
      "button[aria-label=\"Thread actions for Conversation menu\"]",
    )!;
    expect(trigger.getAttribute("aria-expanded")).toBe("false");

    act(() => trigger.click());
    expect(view.container.querySelector("[role=\"menu\"]")).not.toBeNull();

    const item = (label: string) =>
      [...view.container.querySelectorAll<HTMLButtonElement>("[role=\"menuitem\"]")]
        .find(button => button.textContent === label)!;
    act(() => item("Rename").click());
    expect(handlers.onRename).toHaveBeenCalledWith(target);
    act(() => trigger.click());
    act(() => item("Delete").click());
    expect(handlers.onDelete).toHaveBeenCalledWith(target);
    act(() => trigger.click());
    act(() => item("Unarchive").click());
    expect(handlers.onRestore).toHaveBeenCalledWith(target);

    // Last one: the layer's own two dismiss routes, escape first.
    act(() => trigger.click());
    act(() => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(view.container.querySelector("[role=\"menu\"]")).toBeNull();
    expect(document.activeElement).toBe(trigger);

    act(() => trigger.click());
    act(() => {
      document.body.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    });
    expect(view.container.querySelector("[role=\"menu\"]")).toBeNull();
    view.unmount();
  });
});

describe("a shelved workspace's heading", () => {
  it("asks the owner for the same menu on right-click, and folds on the disclosure", () => {
    const onOpenMenu = vi.fn();
    const onToggle = vi.fn();
    const view = mount(
      <ArchivedWorkspaceGroup
        count={2}
        expanded={false}
        menu={<span />}
        name="Research"
        onOpenMenu={onOpenMenu}
        onToggle={onToggle}
      >
        <div>one row</div>
      </ArchivedWorkspaceGroup>,
    );
    const heading = view.container.firstElementChild!.firstElementChild as HTMLElement;
    const contextMenu = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    act(() => {
      heading.dispatchEvent(contextMenu);
    });
    expect(onOpenMenu).toHaveBeenCalledTimes(1);
    expect(contextMenu.defaultPrevented).toBe(true);
    // Folded, so the children stay off screen until the disclosure says otherwise.
    expect(view.container.textContent).not.toContain("one row");
    act(() => view.container.querySelector<HTMLButtonElement>("button")!.click());
    expect(onToggle).toHaveBeenCalledTimes(1);

    view.rerender(
      <ArchivedWorkspaceGroup
        count={2}
        expanded
        menu={<span />}
        name="Research"
        onOpenMenu={onOpenMenu}
        onToggle={onToggle}
      >
        <div>one row</div>
      </ArchivedWorkspaceGroup>,
    );
    expect(view.container.textContent).toContain("one row");
    view.unmount();
  });
});

describe("a group's list before it has rows", () => {
  const common = {
    loading: false,
    onDelete: vi.fn(),
    onOpen: vi.fn(),
    onRename: vi.fn(),
    onRestore: vi.fn(),
  };

  it("says it is loading while the store has not answered", () => {
    const view = mount(<ArchivedWorkspaceContents {...common} loading threads={undefined} />);
    expect(view.container.textContent).toBe("Loading…");
    view.unmount();
  });

  it("still says loading for a first page that has not arrived", () => {
    const view = mount(<ArchivedWorkspaceContents {...common} loading threads={[]} />);
    expect(view.container.textContent).toBe("Loading…");
    view.unmount();
  });

  it("says the shelf is empty once a loaded page has no rows", () => {
    const view = mount(<ArchivedWorkspaceContents {...common} loading={false} threads={[]} />);
    expect(view.container.textContent).toBe("No archived conversations.");
    view.unmount();
  });

  it("asks for the next page from the load-more row it draws", () => {
    const onLoadMore = vi.fn();
    const view = mount(
      <ArchivedWorkspaceContents
        {...common}
        hasMore
        loading={false}
        onLoadMore={onLoadMore}
        remaining={7}
        threads={[thread("paged")]}
      />,
    );
    const more = view.container.querySelector<HTMLElement>("[data-testid=\"rail-load-more\"]")!;
    expect(more.textContent).toContain("7");
    act(() => more.click());
    expect(onLoadMore).toHaveBeenCalledTimes(1);
    view.unmount();
  });
});
