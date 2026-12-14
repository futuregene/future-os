// @vitest-environment jsdom
import type { ComponentProps } from "react";
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushAsync } from "../../test/renderHook";
import { ActivityRail } from "./ActivityRail";

/**
 * The panels entry in the rail's titlebar.
 *
 * Its rule is the whole point: no panels, no entry. An entry that opens an empty
 * page is worse than no entry — panels are made by asking the agent, and the
 * first one is what makes the surface appear.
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

beforeEach(() => {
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

function entries() {
  return [...container.querySelectorAll<HTMLButtonElement>("button[aria-label='Panels']")];
}

describe("panels entry", () => {
  it("is absent while no panel exists", async () => {
    act(() => root.render(<ActivityRail {...props()} />));
    await flushAsync();
    expect(entries()).toHaveLength(0);
  });

  it("appears as soon as one panel does, and selects the panels section", async () => {
    const onChange = vi.fn();
    act(() => root.render(<ActivityRail {...props()} onChange={onChange} panelCount={1} />));
    await flushAsync();
    const [entry] = entries();
    expect(entry).toBeDefined();
    act(() => entry!.click());
    expect(onChange).toHaveBeenCalledWith("panels");
  });

  it("collapses to the rail column rather than disappearing", async () => {
    act(() => root.render(<ActivityRail {...props()} expanded={false} panelCount={3} />));
    await flushAsync();
    expect(entries()).toHaveLength(1);
  });

  it("is not drawn when the section is not the active one but panels exist", async () => {
    act(() => root.render(<ActivityRail {...props()} active="settings" panelCount={2} />));
    await flushAsync();
    expect(entries()).toHaveLength(1);
  });
});
