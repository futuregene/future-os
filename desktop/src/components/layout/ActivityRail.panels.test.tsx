// @vitest-environment jsdom
import type { ComponentProps } from "react";
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { flushAsync } from "../../test/renderHook";
import { ActivityRail } from "./ActivityRail";

/**
 * The panels entry in the rail's nav column.
 *
 * Its rule is the settings switch, not the number of panels on disk: once the
 * user enables panels the entry is there — the list page has its own empty
 * state — and while panels are off (the default) the entry does not exist.
 */

vi.mock("../../integrations/skills/skillsClient", () => ({ listInstalledSkills: async () => [] }));
vi.mock("../../integrations/agent/agentStateCache", () => ({ useCachedAgentState: () => undefined }));
vi.mock("../../lib/useIsFullscreen", () => ({ useIsFullscreen: () => false }));
vi.mock("./hooks/usePendingApprovalCounts", () => ({ usePendingApprovalCounts: () => new Map() }));
vi.mock("../../lib/useFloatingScrollbar", () => ({
  useFloatingScrollbar: () => ({ scrollRef: { current: null }, scrollbar: { height: 0, top: 0, visible: false }, handleScroll: () => {}, handleThumbPointerDown: () => {} }),
}));

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

function props(): ComponentProps<typeof ActivityRail> {
  return {
    active: "chat",
    expanded: true,
    activeThreadId: null,
    threads: [],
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

/** The label a reader (or a screen reader) sees on a rail button. */
function labelOf(button: HTMLButtonElement): string {
  // `textContent`, not `innerText`: jsdom does not implement the latter, and the
  // nav rows carry their label as text rather than as an aria-label.
  return (button.getAttribute("aria-label") ?? (button.textContent ?? "").trim()).trim();
}

function entries() {
  return [...container.querySelectorAll<HTMLButtonElement>("button")]
    .filter(button => labelOf(button) === "Panels");
}

/** The rail's nav rows in DOM order. */
function navOrder(): string[] {
  const nav = container.querySelector("[data-testid='rail-nav']");
  return [...(nav?.querySelectorAll<HTMLButtonElement>("button") ?? [])].map(labelOf);
}

describe("panels entry", () => {
  it("is absent while panels are switched off", async () => {
    act(() => root.render(<ActivityRail {...props()} />));
    await flushAsync();
    expect(entries()).toHaveLength(0);
  });

  it("appears as soon as panels are enabled, even with no panels on disk", async () => {
    const onChange = vi.fn();
    act(() => root.render(<ActivityRail {...props()} onChange={onChange} panelsEnabled />));
    await flushAsync();
    const [entry] = entries();
    expect(entry).toBeDefined();
    act(() => entry!.click());
    expect(onChange).toHaveBeenCalledWith("panels");
  });

  it("collapses to the rail column rather than disappearing", async () => {
    act(() => root.render(<ActivityRail {...props()} expanded={false} panelsEnabled />));
    await flushAsync();
    expect(entries()).toHaveLength(1);
  });

  it("stays drawn when another section is active", async () => {
    act(() => root.render(<ActivityRail {...props()} active="settings" panelsEnabled />));
    await flushAsync();
    expect(entries()).toHaveLength(1);
  });

  it("sits between the tasks and the remote entries, not in the titlebar", async () => {
    act(() => root.render(<ActivityRail {...props()} panelsEnabled />));
    await flushAsync();
    const order = navOrder();
    const at = (label: string) => order.indexOf(label);
    // A standing place, ordered with the other ones you keep coming back to.
    expect(at("Panels")).toBeGreaterThan(at("Scheduled tasks"));
    expect(at("Panels")).toBeLessThan(at("Remote"));
    // In the nav column: the titlebar row holds only the sidebar toggle.
    const entry = entries()[0]!;
    expect(entry.closest("[data-testid='rail-nav']")).not.toBeNull();
    expect(entry.className).not.toContain("absolute");
  });
});
