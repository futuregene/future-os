// @vitest-environment jsdom
import type { ComponentProps, ReactElement } from "react";
import type { StoredThread, StoredWorkspace } from "../../integrations/storage/threadStore";
import type { ActivityRail } from "./ActivityRail";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { hasCommandHandler, runCommand } from "../../features/keyboard/commands";
import { resetAllCommandBindings, setCommandBinding } from "../../features/keyboard/shortcuts";
import { forgetHostCatalogue, warmHostCatalogue } from "../../features/remote-peer/remoteHostCatalog";
import i18n from "../../i18n";
import { defaultAgentModelId } from "../../integrations/agent/agentClient";
import { AppShell } from "./AppShell";

/** `Required` so the (optional) handler props are callable without a null check. */
type RailProps = Required<ComponentProps<typeof ActivityRail>>;

/** The module-boundary spies the shell consumes, one entry per integration. */
interface HookSpies {
  archiveWorkspace: (workspaceId: string) => Promise<unknown>;
  createWorkspace: (input: unknown) => Promise<unknown>;
  installAgentEventListener: () => void;
  /** The backend's own list of runs still in flight (archive asks it first). */
  listActiveThreads: () => Promise<StoredThread[]>;
  listThreads: () => Promise<StoredThread[]>;
  markThreadOpened: (threadId: string) => void;
  openExternalUrl: (url: string) => void;
  pinThread: (input: unknown) => void;
  pinWorkspace: (input: unknown) => void;
  reclamp: () => void;
  refreshAgentModels: ReturnType<typeof vi.fn>;
  refreshAuth: () => void;
  refreshBalance: () => void;
  refreshRemote: () => void;
  refreshRemotePeerLabels: ReturnType<typeof vi.fn>;
  refreshRemotePeers: ReturnType<typeof vi.fn>;
  refreshSkills: () => void;
  restoreThread: (threadId: string) => Promise<unknown>;
  restoreWorkspace: (workspaceId: string) => Promise<unknown>;
  stopThreads: (threadIds: string[]) => Promise<unknown>;
  revalidateAgentState: (threadId: string) => void;
  saveComposerDraft: (key: string, draft: unknown) => void;
  setSelectedModelId: (modelId: string) => void;
  stagePromptForThread: (threadId: string, content: string, attachments?: unknown[]) => void;
  startNewConversation: (input: unknown) => Promise<void>;
  toggleTerminal: () => void;
  useAgentStatus: () => unknown;
}

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

/**
 * Child components and hooks are stubbed so this file measures the shell's own
 * orchestration (state, handlers, conditional layout, event bridges).
 */
const children = vi.hoisted(() => ({
  activityRail: null as unknown,
  agentThread: null as unknown,
  council: null as unknown,
  appsView: null as unknown,
  appShellDialogs: null as unknown,
  contextPanel: null as unknown,
  conversationSettings: null as unknown,
  filesPanel: null as unknown,
  usageDialog: null as unknown,
  newConversation: null as unknown,
  onboardingGate: null as unknown,
  remoteComposer: null as unknown,
  remoteConversationView: null as unknown,
  remoteTerminalPanel: null as unknown,
  remoteHub: null as unknown,
  commandPalette: null as unknown,
  settingsDialog: null as unknown,
  shortcutCheatSheet: null as unknown,
  skillsView: null as unknown,
  tasksView: null as unknown,
  terminalPanel: null as unknown,
  workspaceDeviceDialog: null as unknown,
  remoteWorkspaceCreateDialog: null as unknown,
  workspaceDialogs: null as unknown,
}));

const mocks = vi.hoisted(() => ({
  agentConnectionArgs: undefined as Record<string, unknown> | undefined,
  changeSettings: vi.fn(async () => {}),
  currentSection: "chat" as string,
  decideApproval: vi.fn(async () => {}),
  emit: vi.fn(),
  futureEvents: {} as Record<string, (detail: unknown) => void>,
  geometry: { left: true, right: true },
  hooks: {} as HookSpies,
  nudgeLeftPanel: undefined as undefined | ReturnType<typeof vi.fn>,
  nudgeRightPanel: undefined as undefined | ReturnType<typeof vi.fn>,
  startRightPanelResize: undefined as undefined | ReturnType<typeof vi.fn>,
  remotePeers: undefined as undefined | { catalogs?: unknown[]; peers?: unknown[] },
  invoke: vi.fn<(command: string, args?: unknown) => Promise<unknown>>(async () => {}),
  isFullscreen: false,
  refreshStore: vi.fn(async (_threadId?: string) => {}),
  remoteStatus: { phase: "idle" } as Record<string, unknown>,
  startRemote: vi.fn(async () => {}),
  stopRemote: vi.fn(async () => {}),
  store: {} as Record<string, unknown>,
  setFullscreen: vi.fn(async (_value: boolean) => {}),
  approvalsThreadIds: [] as (string | null)[],
  tauriEvents: {} as Record<string, (payload: unknown) => void>,
  terminalTarget: null as string | null,
  remoteTerminalTarget: null as { desktopId: string; sessionId: string } | null,
}));

vi.mock("../../features/agent/AgentThread", async () => {
  const { createElement } = await import("react");
  return {
    AgentThread: (props: unknown) => {
      children.agentThread = props;
      return createElement("div", { "data-child": "agent-thread" });
    },
  };
});
vi.mock("../../features/apps/AppsView", async () => {
  const { createElement } = await import("react");
  return {
    AppsView: (props: unknown) => {
      children.appsView = props;
      return createElement("div", { "data-child": "apps-view" });
    },
  };
});
vi.mock("../../features/agent/NewConversation", async () => {
  const { createElement } = await import("react");
  return {
    NewConversation: (props: unknown) => {
      children.newConversation = props;
      return createElement("div", { "data-child": "new-conversation" });
    },
  };
});
vi.mock("../../features/remote/RemoteHubView", async () => {
  const { createElement } = await import("react");
  return {
    RemoteHubView: (props: unknown) => {
      children.remoteHub = props;
      return createElement("div", { "data-child": "remote-hub" });
    },
  };
});
// The client role's conversation surface: stubbed so the shell's own wiring can
// be read (which host a draft opens on, and the ids it adopts) without standing
// up a remote host.
vi.mock("../../features/remote-peer/RemoteConversationView", async () => {
  const { createElement } = await import("react");
  return {
    RemoteConversationView: (props: { composer?: unknown }) => {
      children.remoteConversationView = props;
      return createElement("div", { "data-child": "remote-conversation-view" }, props.composer as never);
    },
  };
});
vi.mock("../../features/remote-peer/RemoteComposer", async () => {
  const { createElement } = await import("react");
  return {
    RemoteComposer: (props: unknown) => {
      children.remoteComposer = props;
      return createElement("div", { "data-child": "remote-composer" });
    },
  };
});
vi.mock("../../features/remote-peer/RemoteConversationSettings", async () => {
  const { createElement } = await import("react");
  return {
    // Stubbed so the shell's wiring, not the picker, is what this file measures.
    RemoteConversationSettings: (props: unknown) => {
      children.conversationSettings = props;
      return createElement("div", { "data-child": "remote-settings" });
    },
  };
});
vi.mock("../../features/remote-peer/RemoteUsageDialog", async () => {
  const { createElement } = await import("react");
  return {
    RemoteUsageDialog: (props: unknown) => {
      children.usageDialog = props;
      return createElement("div", { "data-child": "remote-usage" });
    },
  };
});
vi.mock("../../features/remote-peer/WorkspaceDeviceDialog", async () => {
  const { createElement } = await import("react");
  return {
    WorkspaceDeviceDialog: (props: unknown) => {
      children.workspaceDeviceDialog = props;
      return createElement("div", { "data-child": "workspace-device-dialog" });
    },
  };
});
vi.mock("../../features/remote-peer/RemoteWorkspaceCreateDialog", async () => {
  const { createElement } = await import("react");
  return {
    RemoteWorkspaceCreateDialog: (props: unknown) => {
      children.remoteWorkspaceCreateDialog = props;
      return createElement("div", { "data-child": "remote-workspace-create" });
    },
  };
});
vi.mock("../../features/remote-peer/RemoteFilesPanel", async () => {
  const { createElement } = await import("react");
  return {
    RemoteFilesPanel: (props: { expanded: boolean }) => {
      children.filesPanel = props;
      // The collapsed panel is the floating affordance over the header; the
      // expanded one is the panel itself. The shell's test reads which it asked
      // for from the props it recorded.
      return createElement("div", { "data-child": "remote-files", "data-expanded": String(props.expanded) });
    },
  };
});
vi.mock("../../features/palette/CommandPalette", async () => {
  const { createElement } = await import("react");
  return {
    CommandPalette: (props: { open: boolean }) => {
      children.commandPalette = props;
      return props.open ? createElement("div", { "data-child": "command-palette" }) : null;
    },
  };
});
vi.mock("../../features/palette/ShortcutCheatSheet", async () => {
  const { createElement } = await import("react");
  return {
    ShortcutCheatSheet: (props: { open: boolean }) => {
      children.shortcutCheatSheet = props;
      return props.open ? createElement("div", { "data-child": "shortcut-cheat-sheet" }) : null;
    },
  };
});
vi.mock("../../features/settings/SettingsDialog", async () => {
  const { createElement } = await import("react");
  return {
    SettingsDialog: (props: { open: boolean }) => {
      children.settingsDialog = props;
      return props.open ? createElement("div", { "data-child": "settings-dialog" }) : null;
    },
  };
});
vi.mock("../../features/skills/SkillsView", async () => {
  const { createElement } = await import("react");
  return {
    SkillsView: (props: unknown) => {
      children.skillsView = props;
      return createElement("div", { "data-child": "skills-view" });
    },
  };
});
vi.mock("../../features/tasks/TasksView", async () => {
  const { createElement } = await import("react");
  return {
    TasksView: (props: unknown) => {
      children.tasksView = props;
      return createElement("div", { "data-child": "tasks-view" });
    },
  };
});
vi.mock("../../features/terminal/TerminalPanel", async () => {
  const { createElement } = await import("react");
  return {
    RemoteTerminalPanel: (props: unknown) => {
      children.remoteTerminalPanel = props;
      return createElement("div", { "data-child": "remote-terminal-panel" });
    },
    TerminalPanel: (props: unknown) => {
      children.terminalPanel = props;
      return createElement("div", { "data-child": "terminal-panel" });
    },
  };
});
vi.mock("../../features/terminal/TerminalToggleButton", async () => {
  const { createElement } = await import("react");
  return { TerminalToggleButton: () => createElement("button", { "data-child": "terminal-toggle", "type": "button" }) };
});
vi.mock("./AgentStatusGate", async () => {
  const { createElement } = await import("react");
  return {
    AgentStatusGate: (props: { status: { phase: string } }) =>
      createElement("div", { "data-child": "agent-status-gate", "data-phase": props.status.phase }),
  };
});
vi.mock("./AppShellDialogs", async () => {
  const { createElement } = await import("react");
  return {
    AppShellDialogs: (props: unknown) => {
      children.appShellDialogs = props;
      return createElement("div", { "data-child": "app-shell-dialogs" });
    },
  };
});
vi.mock("./ContextPanel", async () => {
  const { createElement } = await import("react");
  return {
    ContextPanel: (props: unknown) => {
      children.contextPanel = props;
      return createElement("div", { "data-child": "context-panel" });
    },
  };
});
vi.mock("./OnboardingGate", async () => {
  const { createElement } = await import("react");
  return {
    OnboardingGate: (props: unknown) => {
      children.onboardingGate = props;
      return createElement("div", { "data-child": "onboarding-gate" });
    },
  };
});
vi.mock("./WorkspaceDialogs", async () => {
  const { createElement } = await import("react");
  return {
    WorkspaceDialogs: (props: unknown) => {
      children.workspaceDialogs = props;
      return createElement("div", { "data-child": "workspace-dialogs" });
    },
  };
});
vi.mock("./ActivityRail", async () => {
  const { createElement } = await import("react");
  return {
    ActivityRail: (props: Record<string, unknown>) => {
      children.activityRail = props;
      // The rail owns section switching; render the same affordances the real
      // one does so the shell's handlers are driven through the DOM.
      return createElement("nav", { "data-child": "activity-rail" }, [
        createElement("button", { key: "chat", onClick: () => (props.onChange as (s: string) => void)("chat"), type: "button" }, "rail:chat"),
        createElement("button", { key: "skill", onClick: () => (props.onChange as (s: string) => void)("skill"), type: "button" }, "rail:skill"),
        createElement("button", { key: "tasks", onClick: () => (props.onChange as (s: string) => void)("tasks"), type: "button" }, "rail:tasks"),
        createElement("button", { key: "remote", onClick: () => (props.onChange as (s: string) => void)("remote"), type: "button" }, "rail:remote"),
        createElement("button", { key: "settings", onClick: () => (props.onChange as (s: string) => void)("settings"), type: "button" }, "rail:settings"),
      ]);
    },
  };
});

// ── shell-local hooks ────────────────────────────────────────────────────────
vi.mock("./hooks/panelGeometry", () => ({
  MIN_CENTER_PANEL_WIDTH: 384,
  MIN_LEFT_PANEL_WIDTH: 224,
  canShowLeftPanel: () => mocks.geometry.left,
  canShowRightPanel: () => mocks.geometry.right,
}));
vi.mock("./hooks/useAgentStatus", () => ({ useAgentStatus: () => mocks.hooks.useAgentStatus?.() }));
vi.mock("./hooks/useAgentDoneBell", () => ({ useAgentDoneBell: vi.fn() }));
vi.mock("./hooks/useAppSettings", () => ({
  useAppSettings: () => ({ appSettingsReady: true, appSettings: (mocks.store.appSettings as Record<string, unknown>) ?? {}, changeSettings: mocks.changeSettings }),
}));
vi.mock("./hooks/useAppStartup", () => ({ useAppStartup: () => (mocks.store.startup as Record<string, unknown>) ?? { phase: "ready", auth: { status: "authenticated" }, providers: { builtin: [], custom: [] } } }));
vi.mock("./hooks/useAutoUpgradeSkills", () => ({ useAutoUpgradeSkills: vi.fn() }));
vi.mock("./hooks/useUpdateChecker", () => ({
  useUpdateChecker: () => ({ cachedStatus: (mocks.store.cachedStatus as unknown) ?? null, hasUpdate: Boolean(mocks.store.hasUpdate), markSeen: vi.fn() }),
}));
vi.mock("./hooks/useFutureAccount", () => ({
  useFutureAccount: () => ({
    balance: (mocks.store.balance as number | null) ?? null,
    balanceStatus: "idle",
    email: (mocks.store.email as string | null) ?? null,
    refreshAuth: () => mocks.hooks.refreshAuth?.(),
    refreshBalance: () => mocks.hooks.refreshBalance?.(),
    status: (mocks.store.futureSessionStatus as string) ?? "authenticated",
  }),
}));
vi.mock("./hooks/useHasProviders", () => ({ useHasProviders: () => (mocks.store.hasProviders as Record<string, unknown>) }));
vi.mock("./hooks/useWindowWidth", () => ({ useWindowWidth: () => (mocks.store.windowWidth as number) ?? 1400 }));
vi.mock("./hooks/useLeftPanelWidth", () => ({
  useLeftPanelWidth: () => ({ maxWidth: 400, nudge: (mocks.nudgeLeftPanel ??= vi.fn()), resizing: Boolean(mocks.store.leftResizing), startResize: vi.fn(), width: (mocks.store.leftWidth as number) ?? 288 }),
}));
vi.mock("./hooks/useRightPanelWidth", () => ({
  useRightPanelWidth: () => ({
    nudge: (mocks.nudgeRightPanel ??= vi.fn()),
    reclamp: mocks.hooks.reclamp,
    resizing: Boolean(mocks.store.rightResizing),
    startResize: (mocks.startRightPanelResize ??= vi.fn()),
    width: 360,
  }),
}));
vi.mock("./hooks/useAgentConnection", () => ({
  useAgentConnection: (args: Record<string, unknown>) => {
    mocks.agentConnectionArgs = args;
    return {
      agentConnection: (mocks.store.agentConnection as unknown) ?? { status: "connected" },
      modelOptions: (mocks.store.modelOptions as unknown[]) ?? [],
      refreshAgentModels: mocks.hooks.refreshAgentModels,
      selectedModelId: (mocks.store.selectedModelId as string) ?? "future/m1",
      setSelectedModelId: mocks.hooks.setSelectedModelId,
      visibleModelOptions: (mocks.store.visibleModelOptions as unknown[]) ?? [],
    };
  },
}));
vi.mock("./hooks/useApprovals", () => ({
  useApprovals: (threadId: string | null = null) => {
    // Record the scope so a test can prove approvals are not left scoped to a
    // stale thread when nothing is selected.
    mocks.approvalsThreadIds.push(threadId);
    return { activeApproval: (mocks.store.activeApproval as unknown) ?? null, decideApproval: mocks.decideApproval, reloadApprovals: vi.fn() };
  },
}));
vi.mock("./hooks/useModelSelection", () => ({
  useModelSelection: () => ({
    activeThreadModelId: "future/m1",
    activeThinkingLevel: "medium",
    changeDraftModel: vi.fn(),
    changeDraftThinkingLevel: vi.fn(),
    changeModel: vi.fn(),
    changeThinkingLevel: vi.fn(),
    modelsEmptyReason: undefined,
    selectedThinkingLevel: "medium",
    // undefined = this thread's agent state reports no tier, so the composer
    // falls back to the app-wide default under test.
    sessionApprovalTier: undefined,
    syncSelection: vi.fn(),
  }),
}));
vi.mock("./hooks/useNewConversation", () => ({
  useNewConversation: () => ({
    consumePendingPrompt: vi.fn(),
    pendingPrompt: null,
    stagePromptForThread: mocks.hooks.stagePromptForThread,
    startNewConversation: mocks.hooks.startNewConversation,
  }),
}));
vi.mock("./hooks/useRemoteStatus", () => ({
  useRemoteStatus: () => ({ indicator: null, refresh: mocks.hooks.refreshRemote, status: mocks.remoteStatus }),
}));
// Stubbed so the shell can be given paired hosts and their catalogues; the real
// hook polls the backend.
vi.mock("./hooks/useRemotePeers", () => ({
  // `refresh` is supplied even when a test hands over only peers/catalogues:
  // every consumer of the hook gets it, and a shell handler that re-reads the
  // hosts after a write must not depend on which fields a test happened to set.
  useRemotePeers: () => ({
    catalogs: mocks.remotePeers?.catalogs ?? [],
    error: null,
    loading: false,
    launching: mocks.store.peersLaunching === true,
    peers: mocks.remotePeers?.peers ?? [],
    refresh: mocks.hooks.refreshRemotePeers,
    refreshPeers: mocks.hooks.refreshRemotePeerLabels,
  }),
}));
vi.mock("../../features/council/useCouncil", () => ({
  useCouncil: (signedIn: boolean) => ({
    enabled: signedIn && mocks.store.councilEnabled === true,
    book: mocks.store.councilBook,
    peer: mocks.store.councilPeer,
    target: mocks.store.councilPeer ? "paired" : "",
    problem: mocks.store.councilProblem,
    startup: mocks.store.councilStartup,
  }),
}));
vi.mock("../../features/council/CouncilView", async () => {
  const { createElement } = await import("react");
  return {
    CouncilView: (props: { onSettings: () => void; parked: boolean }) => {
      children.council = props;
      return createElement("button", { "data-child": "council", "hidden": props.parked, "onClick": props.onSettings });
    },
  };
});
vi.mock("../../features/apps/useApps", () => ({
  // The shell decides when the list is active; this suite only hands it a
  // snapshot so the palette's app rows and open request can be measured.
  useApps: (enabled: boolean) => ({
    error: null,
    loading: false,
    reload: vi.fn(),
    snapshot: enabled ? ((mocks.store.appsSnapshot as unknown) ?? null) : null,
  }),
}));
vi.mock("../../features/apps/useRemoteApps", () => ({
  // Mirrors the real hook's gate: enabled + open palette. The shell's rows are
  // what this suite measures; host reads have their own test file.
  useRemoteApps: (_peers: unknown[], enabled: boolean, active: boolean) => ({
    errors: {},
    loading: false,
    reload: vi.fn(),
    snapshots: enabled && active ? ((mocks.store.remoteAppsSnapshots as unknown) ?? {}) : {},
  }),
}));
vi.mock("./hooks/useThreadStore", () => ({ useThreadStore: () => mocks.store.threadStore }));
vi.mock("./hooks/useUnreadThreads", () => ({ useUnreadThreads: () => (mocks.store.unreadThreadIds as Set<string>) ?? new Set() }));
vi.mock("./hooks/useThreadDialogs", () => ({ useThreadDialogs: () => mocks.store.threadDialogs }));
vi.mock("./hooks/useWorkspaceDialogs", () => ({ useWorkspaceDialogs: () => mocks.store.workspaceDialogs }));
vi.mock("../../features/terminal/useTerminalPanel", () => ({
  useTerminalPanel: () => ({
    dock: mocks.store.terminalDock ?? "bottom",
    maximized: Boolean(mocks.store.terminalMaximized),
    open: Boolean(mocks.store.terminalOpen),
    shortcut: "mod+j",
    toggle: mocks.hooks.toggleTerminal,
    width: 420,
  }),
}));
vi.mock("../../features/terminal/panelTarget", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../features/terminal/panelTarget")>();
  // The rule itself is unit-tested (`panelTarget.test.ts`); this suite pins what
  // the shell does with its answer, so only the answer is stubbed.
  return {
    ...actual,
    terminalScope: () => (mocks.remoteTerminalTarget
      ? {
          kind: "remote",
          ...mocks.remoteTerminalTarget,
          key: `remote:${mocks.remoteTerminalTarget.desktopId}:${mocks.remoteTerminalTarget.sessionId}`,
        }
      : mocks.terminalTarget
        ? { kind: "local", threadId: mocks.terminalTarget, key: mocks.terminalTarget }
        : null),
  };
});

// ── integration layer ───────────────────────────────────────────────────────
vi.mock("../../integrations/agent/agentStateCache", () => ({
  installAgentEventListener: () => mocks.hooks.installAgentEventListener?.(),
  revalidateAgentState: (threadId: string) => mocks.hooks.revalidateAgentState?.(threadId),
  // The Vibe panel reads each cell's settings from the host's cached state; this shell
  // test has no host, so every cell falls back to the shell's own view.
  useCachedAgentState: () => undefined,
}));
vi.mock("../../integrations/agent/agentClient", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../integrations/agent/agentClient")>();
  return {
    ...actual,
    modelOption: (id: string, options: { provider: string; id: string }[]) =>
      options.find(option => `${option.provider}/${option.id}` === id),
    readLastUsedModel: () => (mocks.store.lastUsedModel as string | null) ?? null,
  };
});
vi.mock("../../integrations/agent/providers", () => ({
  getFutureEnvironment: async () => ({ platformUrl: "https://future.example" }),
  // The shell reads the account's plan for the composer's model gate and the
  // account menu. `mocks.store.futureTokenPlan` hands over a live plan; the
  // default is the inactive record, which gates nothing.
  getFutureTokenPlan: async () => (mocks.store.futureTokenPlan as unknown)
    ?? { active: false, grantedCredits: 0, usedCredits: 0, remainingCredits: 0, eligibleModels: [] },
  peekFutureTokenPlan: () => (mocks.store.futureTokenPlan as never) ?? null,
}));
vi.mock("../../integrations/skills/skillsClient", () => ({
  refreshSkills: () => mocks.hooks.refreshSkills?.(),
  // The remote conversation's skill recommendation reads this app's own
  // recommender for a local conversation and the host's for a remote one; this
  // shell test exercises neither, so the reads answer "nothing to recommend".
  //
  // The catalogue subscription is still made (a hook cannot be called
  // conditionally), so it is defined as the no-op it is when the caller brings
  // its own catalogue.
  getSkillCatalogRevision: () => 0,
  subscribeSkillCatalog: () => () => {},
  recordSkillReco: async () => {},
  skillRecoToday: async () => ({ count: 0, skillIds: [], messageHashes: [] }),
  suggestSkill: async () => null,
}));
vi.mock("../../integrations/storage/files", () => ({ openExternalUrl: (url: string) => mocks.hooks.openExternalUrl?.(url) }));
vi.mock("../../integrations/storage/threadStore", () => ({
  archiveWorkspace: (workspaceId: string) => mocks.hooks.archiveWorkspace?.(workspaceId),
  createWorkspace: (input: { createDirectory: boolean; path: string }) => mocks.hooks.createWorkspace?.(input),
  listActiveThreads: () => mocks.hooks.listActiveThreads?.() ?? Promise.resolve([]),
  listThreads: () => mocks.hooks.listThreads?.() ?? Promise.resolve([]),
  markThreadOpened: (threadId: string) => mocks.hooks.markThreadOpened?.(threadId),
  setForegroundThread: () => {},
  pinThread: (input: unknown) => mocks.hooks.pinThread?.(input),
  pinWorkspace: (input: unknown) => mocks.hooks.pinWorkspace?.(input),
  restoreThreadTree: (threadId: string) => mocks.hooks.restoreThread?.(threadId),
  restoreWorkspace: (workspaceId: string) => mocks.hooks.restoreWorkspace?.(workspaceId),
  stopThreads: (threadIds: string[]) => mocks.hooks.stopThreads?.(threadIds),
}));
vi.mock("../../integrations/tauri/invoke", () => ({
  invokeCommand: (command: string, args?: unknown) => mocks.invoke(command, args),
}));
vi.mock("../../features/remote/remoteClient", () => ({
  startRemote: (...args: unknown[]) => mocks.startRemote(...(args as [])),
  stopRemote: (...args: unknown[]) => mocks.stopRemote(...(args as [])),
}));
vi.mock("../../features/agent/composerDraft", () => ({
  saveComposerDraft: (key: string, draft: unknown) => mocks.hooks.saveComposerDraft?.(key, draft),
}));
vi.mock("../../lib/futureEvents", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../lib/futureEvents")>();
  return {
    ...actual,
    emitFutureEvent: (...args: unknown[]) => mocks.emit(...args),
    onFutureEvent: (name: string, handler: (detail: unknown) => void) => {
      mocks.futureEvents[name] = handler;
      return () => {};
    },
  };
});
vi.mock("../../lib/useTauriEvent", () => ({
  useTauriEvent: (name: string, handler: (payload: unknown) => void) => {
    mocks.tauriEvents[name] = handler;
  },
}));

// The client role's settings window raises itself through this API when it hands
// a conversation to the main window; jsdom has no Tauri internals behind it.
const setFocus = vi.fn(() => Promise.resolve());
// The Vibe panel (mounted here by `vibe.toggle`) subscribes to the host's
// `approvals-updated` push; jsdom has no Tauri IPC behind `listen`.
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => {}) }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isFullscreen: () => Promise.resolve(mocks.isFullscreen),
    onResized: () => Promise.resolve(() => {}),
    setFocus: () => setFocus(),
    setFullscreen: (value: boolean) => mocks.setFullscreen(value),
  }),
}));

function thread(id: string, overrides: Partial<StoredThread> = {}): StoredThread {
  return {
    id,
    agentSessionId: id,
    title: `Title ${id}`,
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

const chatThread = thread("t1");
const workThread = thread("t2", { mode: "workspace", workspaceId: "w-t2" });
const chatWorkspace = { id: "w-t1", kind: "user", name: "Chat", path: "/tmp/chat" } as unknown as StoredWorkspace;
const workWorkspace = { id: "w-t2", kind: "user", name: "Work", path: "/tmp/work" } as unknown as StoredWorkspace;

const threadDialogFns = {
  confirmBatchDelete: vi.fn(async () => {}),
  confirmDelete: vi.fn(async () => {}),
  confirmRename: vi.fn(async () => {}),
  generateTitle: vi.fn(async () => {}),
  openBatchDelete: vi.fn(),
  openDelete: vi.fn(),
  openRename: vi.fn(),
  setBatchDeleteDialog: vi.fn(),
  setDeleteDialog: vi.fn(),
  setRenameDialog: vi.fn(),
};
const workspaceDialogFns = {
  confirmDelete: vi.fn(async () => {}),
  confirmRename: vi.fn(async () => {}),
  openDelete: vi.fn(),
  openRename: vi.fn(),
  setDeleteDialog: vi.fn(),
  setRenameDialog: vi.fn(),
};

function resetStore(overrides: Record<string, unknown> = {}) {
  mocks.store = {
    activeApproval: null,
    activeThread: chatThread,
    activeThreadId: "t1",
    activeWorkspace: chatWorkspace,
    agentConnection: { status: "connected" },
    appSettings: {
      approvalTier: "off",
      autoUpgradeSkills: false,
      bellOnComplete: true,
      communityEdition: false,
      hiddenModels: [],
      enabledModels: [],
      modelPickerGuideSeen: false,
      modelPickerNoticeSeen: false,
      skillGuideDismissed: false,
      skillIntroDismissed: true,
      skillRecommend: true,
    },
    balance: 12,
    email: "alice@example.com",
    futureSessionStatus: "authenticated",
    hasProviders: {
      byokMode: false,
      cancelLogin: vi.fn(),
      enableBYOK: vi.fn(),
      finishInit: vi.fn(),
      forceOnboarding: false,
      hasAnyProvider: true,
      initPending: false,
      showGate: false,
    },
    leftWidth: 288,
    modelOptions: [{ id: "m1", label: "M1", provider: "future" }],
    selectedModelId: "future/m1",
    startup: { auth: { status: "authenticated" }, phase: "ready", providers: { builtin: [], custom: [] } },
    threadDialogs: {
      ...threadDialogFns,
      archiveDialog: null,
      batchArchiveDialog: null,
      batchDeleteDialog: null,
      confirmArchive: vi.fn(async () => {}),
      confirmBatchArchive: vi.fn(async () => {}),
      deleteDialog: null,
      renameDialog: null,
      requestArchive: vi.fn(async () => {}),
      archiveThreads: vi.fn(async () => {}),
      setArchiveDialog: vi.fn(),
    },
    threadStore: {
      activeThread: chatThread,
      activeThreadId: "t1",
      activeWorkspace: chatWorkspace,
      loadingStore: false,
      ensureScope: vi.fn(),
      loadMore: vi.fn(async () => {}),
      loadMoreWorkspaces: vi.fn(async () => {}),
      refreshStore: mocks.refreshStore,
      // No recent stream in the mock store: the view draws the rows it is handed
      // (see `ActivityRailProps.recentThreadIds`).
      recentThreadIds: undefined,
      scopeHasMore: () => false,
      scopeLoading: () => false,
      selectThread: vi.fn(),
      setActiveThreadId: vi.fn(),
      workspacesHasMore: false,
      storeError: null,
      threadRunStatuses: {},
      threadStreamingStatuses: {},
      threads: [chatThread],
      workspaces: [chatWorkspace],
    },
    unreadThreadIds: new Set<string>(),
    visibleModelOptions: [{ id: "m1", label: "M1", provider: "future" }],
    windowWidth: 1400,
    workspaceDialogs: { ...workspaceDialogFns, deleteDialog: null, renameDialog: null },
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

const rail = () => children.activityRail as RailProps;
/** The bus/event maps are indexed lookups; a missing handler is a broken test. */
const bus = (name: string) => mocks.futureEvents[name]!;
const tauri = (name: string) => mocks.tauriEvents[name]!;
function railButton(container: HTMLElement, label: string) {
  return [...container.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === label)!;
}

/**
 * A control found by its accessible name.
 *
 * The machine rows in a device dialog draw a glyph and a status note around the
 * name, so `railButton`'s exact-text match cannot address them; the aria-label
 * is the name, which is what the reader of a screen reader hears too.
 */
function labeledButton(container: HTMLElement, label: string) {
  return [...container.querySelectorAll<HTMLButtonElement>("button[aria-label]")]
    .find(button => button.getAttribute("aria-label") === label)!;
}

/**
 * The per-test baseline: cleared child-prop captures, fresh module spies, an
 * empty store. Named so the lazy-section warm-up can install the same baseline
 * before it renders the shell.
 */
function installPerTestState() {
  // The child-prop captures are module-level, so a test that reads one without
  // first rendering that child would silently borrow whatever a *previous* test
  // left there. Clearing them turns that defect into an immediate failure
  // instead of a test that passes for the wrong reason (found via
  // `--sequence.shuffle`; see docs/testing/desktop-shell.md).
  for (const key of Object.keys(children))
    (children as Record<string, unknown>)[key] = null;
  // The host's own catalogue is cached per host for as long as the window is
  // open (`remoteHostCatalog`), so one test's models, settings and skills would
  // otherwise be the next one's — the same reason the child-prop captures above
  // are cleared.
  forgetHostCatalogue("desktop_a");
  mocks.approvalsThreadIds = [];
  mocks.agentConnectionArgs = undefined;
  mocks.changeSettings.mockClear();
  mocks.decideApproval.mockClear();
  mocks.emit.mockClear();
  mocks.futureEvents = {};
  mocks.geometry = { left: true, right: true };
  mocks.nudgeLeftPanel = undefined;
  mocks.invoke.mockReset().mockResolvedValue(undefined);
  mocks.isFullscreen = false;
  mocks.setFullscreen.mockClear();
  mocks.hooks = {
    archiveWorkspace: vi.fn(async () => chatWorkspace),
    createWorkspace: vi.fn(async () => chatWorkspace),
    installAgentEventListener: vi.fn(),
    listActiveThreads: vi.fn(async () => []),
    listThreads: vi.fn(async () => []),
    markThreadOpened: vi.fn(async () => {}),
    openExternalUrl: vi.fn(async () => {}),
    pinThread: vi.fn(async () => {}),
    pinWorkspace: vi.fn(async () => {}),
    reclamp: vi.fn(),
    refreshAgentModels: vi.fn(async () => {}),
    refreshRemote: vi.fn(),
    refreshRemotePeerLabels: vi.fn(),
    refreshRemotePeers: vi.fn(),
    refreshAuth: vi.fn(),
    refreshBalance: vi.fn(),
    refreshSkills: vi.fn(async () => {}),
    restoreThread: vi.fn(async () => chatThread),
    restoreWorkspace: vi.fn(async () => chatWorkspace),
    revalidateAgentState: vi.fn(),
    saveComposerDraft: vi.fn(),
    setSelectedModelId: vi.fn(),
    stagePromptForThread: vi.fn(),
    startNewConversation: vi.fn(async () => {}),
    stopThreads: vi.fn(async () => {}),
    toggleTerminal: vi.fn(),
    useAgentStatus: vi.fn(() => ({ agentVersion: null, desktopVersion: "1.0", phase: "ready", showWait: false })),
  };
  mocks.remoteStatus = { phase: "idle" };
  mocks.remotePeers = undefined;
  mocks.startRemote.mockClear();
  mocks.stopRemote.mockClear();
  mocks.tauriEvents = {};
  mocks.terminalTarget = null;
  mocks.remoteTerminalTarget = null;
  // The new-conversation target is remembered in webview storage, so without
  // this one test's created workspace would be the next one's default.
  localStorage.clear();
  resetStore();
}

// AppShell loads the sections it never opens *on* (skills, tasks, remote hub,
// settings) as lazy chunks, and this file drives them with a click followed by a
// synchronous assertion. `react.lazy` caches a resolved component for the rest
// of the run, so one warm-up mount — the second visit's path — makes every one
// of them synchronous for the tests below, including whichever test a shuffled
// order happens to run first.
beforeAll(async () => {
  installPerTestState();
  const view = mount(<AppShell />);
  await openSection(view.container, "rail:skill", "[data-child=\"skills-view\"]");
  await openSection(view.container, "rail:tasks", "[data-child=\"tasks-view\"]");
  await openSection(view.container, "rail:remote", "[data-child=\"remote-hub\"]");
  act(() => railButton(view.container, "rail:settings").click());
  await waitForView(view.container, "[data-child=\"settings-dialog\"]");
  view.unmount();
  // The warm-up ran the shell's own startup effects; none of their calls belong
  // to a test.
  vi.clearAllMocks();
});

beforeEach(installPerTestState);

// AppShell loads the sections it never opens *on* (skills, tasks, remote hub,
// settings) as lazy chunks, and this file drives them with a click followed by
// a synchronous assertion. `react.lazy` caches a resolved component for the
// rest of the run, so one warm-up mount — the second visit's path in the app —
// makes every one of them synchronous for the tests below, including whichever
// test a shuffled order happens to run first. `openSection`/`waitForView` below
// are how that warm-up waits.
async function openSection(container: HTMLElement, label: string, selector: string) {
  await act(async () => {
    railButton(container, label).click();
  });
  await waitForView(container, selector);
}

/**
 * Waits for a lazily imported section to mount.
 *
 * The chunk resolves outside the click's scope, and React retries the Suspense
 * boundary during a scope that is open when it lands — so the wait is a scope
 * with an inner timer, not a poll on the container (a commit lands when its
 * scope closes, so a poll inside would never see the view it is waiting for).
 * Capped, so a view that never arrives fails on the test's own assertion.
 */
async function waitForView(container: HTMLElement, selector: string) {
  for (let attempt = 0; attempt < 20 && container.querySelector(selector) === null; attempt++) {
    await act(async () => {
      await new Promise(resolve => setTimeout(resolve, 10));
    });
  }
}

describe("app shell readiness gate", () => {
  it("shows the agent status page until the agent is ready", () => {
    mocks.hooks.useAgentStatus = vi.fn(() => ({ agentVersion: null, desktopVersion: "1.0", phase: "starting", showWait: true }));
    const view = mount(<AppShell />);
    const gate = view.container.querySelector("[data-child=\"agent-status-gate\"]")!;
    expect(gate.getAttribute("data-phase")).toBe("starting");
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();
    view.unmount();
  });

  it("shows the status page while startup is pending and when it fails", () => {
    mocks.store.startup = { phase: "pending" };
    const pending = mount(<AppShell />);
    expect(pending.container.textContent).toContain("Loading account and provider settings");
    pending.unmount();

    mocks.store.startup = { phase: "failed", reason: "providersTimeout" };
    const failed = mount(<AppShell />);
    expect(failed.container.textContent).toContain("provider settings did not respond");
    expect(failed.container.querySelector("button")?.textContent).toContain("Try again");
    failed.unmount();
  });

  it("renders the onboarding gate instead of the shell while the gate is up", () => {
    mocks.store.hasProviders = {
      ...(mocks.store.hasProviders as Record<string, unknown>),
      forceOnboarding: true,
      hasAnyProvider: false,
      initPending: true,
      showGate: true,
    };
    const view = mount(<AppShell />);
    expect(view.container.querySelector("[data-child=\"onboarding-gate\"]")).not.toBeNull();
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();
    expect(children.onboardingGate).toMatchObject({ autoLogin: true, hasAnyProvider: false, initPending: true });
    view.unmount();
  });
});

/**
 * The rail and the transcript must agree about whether a reply is still
 * arriving. The rail reads the Host's one-second `thread-streaming-updated`
 * sample; the transcript is only as current as what the shell hands it, so this
 * wiring is what keeps a finished run from being drawn live for another 15-30
 * seconds (measured 2026-11-19: 47 seconds beside a rail that already filed the
 * conversation under "Earlier"; see docs/guide/desktop-agent.md).
 */
describe("the active thread's streaming answer", () => {
  const transcript = () => children.agentThread as { streaming?: boolean };
  function withStreamingStatuses(statuses: Record<string, boolean>) {
    mocks.store.threadStore = { ...(mocks.store.threadStore as Record<string, unknown>), threadStreamingStatuses: statuses };
  }

  it("hands the store's per-thread answer to the transcript", () => {
    withStreamingStatuses({ t1: false });
    const view = mount(<AppShell />);
    expect(transcript().streaming).toBe(false);
    view.unmount();
  });

  it("hands a run in flight over as true rather than as an answer", () => {
    withStreamingStatuses({ t1: true });
    const view = mount(<AppShell />);
    expect(transcript().streaming).toBe(true);
    view.unmount();
  });

  it("answers false for a thread the streaming set does not name", () => {
    // The store's map holds *only* the threads the Agent reports as streaming
    // (`streamingStatuses` records a `true` per id and rebuilds the map from the
    // new set), so "no entry" is this thread's answer, not a gap: a run that
    // ended leaves the set, and the pane has to hear that. Another thread's
    // entry must not be mistaken for this one's.
    withStreamingStatuses({ t2: true });
    const view = mount(<AppShell />);
    expect(transcript().streaming).toBe(false);
    view.unmount();
  });

  it("says nothing when there is no active thread at all", () => {
    // `undefined` is "nobody told me": with no conversation selected the
    // transcript settles only on its own push and the 15-30 second backstops,
    // which is what the surfaces that do not have a rail (the panel cells)
    // rely on.
    mocks.store.threadStore = { ...(mocks.store.threadStore as Record<string, unknown>), activeThread: null, activeThreadId: null };
    const view = mount(<AppShell />);
    expect(transcript().streaming).toBeUndefined();
    view.unmount();
  });
});

describe("app shell layout", () => {
  it("renders the thread view with rail, context panel and dialogs", () => {
    const view = mount(<AppShell />);
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).not.toBeNull();
    expect(view.container.querySelector("[data-child=\"agent-thread\"]")).not.toBeNull();
    expect(view.container.querySelector("[data-child=\"context-panel\"]")).not.toBeNull();
    expect(view.container.querySelector("[data-child=\"workspace-dialogs\"]")).not.toBeNull();
    expect(rail().active).toBe("chat");
    expect(rail().activeThreadId).toBe("t1");
    view.unmount();
  });

  it("renders with no thread or workspace selected, refreshing the store without an id", async () => {
    // A fresh install (and the moment after deleting the open thread) has no
    // active thread and no active workspace. Every `activeThread?.id ?? fallback`
    // in the shell has to degrade cleanly rather than keep pointing at the last
    // thread; this drives that state through the real component.
    const refreshStore = vi.fn(async (_threadId?: string) => {});
    resetStore({
      threadStore: {
        activeThread: null,
        activeThreadId: null,
        activeWorkspace: null,
        loadingStore: false,
        refreshStore,
        setActiveThreadId: vi.fn(),
        storeError: null,
        threadRunStatuses: {},
        threadStreamingStatuses: {},
        threads: [],
        workspaces: [],
      },
    });

    const view = mount(<AppShell />);

    // The shell still renders — \"nothing selected\" is a normal state, not an error.
    expect(view.container.querySelector("[data-child=\"agent-thread\"]")).not.toBeNull();
    expect(view.container.querySelector("[data-child=\"context-panel\"]")).not.toBeNull();
    // The rail is told there is no active thread (`key` falls back, not `undefined`).
    expect(rail().activeThreadId).toBeNull();

    // Approvals are scoped to *nothing* rather than to a stale thread id.
    expect(mocks.approvalsThreadIds).toContain(null);
    expect(mocks.approvalsThreadIds).not.toContain("t1");

    // The context panel is told there is no active thread to scope itself to.
    expect(children.contextPanel).toMatchObject({ activeThread: null });

    // Store refreshes issued while nothing is selected ask for the whole store.
    // Four handlers each carry an `activeThread?.id ?? undefined`: adding a
    // workspace, pinning a workspace group, deciding an approval, and the agent
    // view reporting activity. None of them may reach for a stale thread id.
    await act(async () => {
      await rail().onTogglePinWorkspace(workWorkspace);
    });
    await act(async () => {
      await (children.agentThread as { onApprovalDecision: (a: unknown, s: string) => Promise<void> })
        .onApprovalDecision({ id: "a1" }, "approved");
    });
    act(() => {
      (children.agentThread as { onThreadActivity: () => void }).onThreadActivity();
    });

    expect(refreshStore).toHaveBeenCalledWith(undefined);
    expect(refreshStore.mock.calls.every(([id]) => id === undefined)).toBe(true);

    // Adding a workspace from the new-conversation view with nothing selected
    // refreshes the whole store rather than a thread's slice.
    refreshStore.mockClear();
    act(() => rail().onNewChat());
    await act(async () => {
      await (children.newConversation as { onAddWorkspace: (input: unknown) => Promise<unknown> })
        .onAddWorkspace({ createDirectory: true, path: "/tmp/new" });
    });
    expect(refreshStore).toHaveBeenCalledWith(undefined);
    view.unmount();
  });

  it("folds the side panels away when the window is too narrow", () => {
    mocks.geometry = { left: false, right: false };
    const view = mount(<AppShell />);
    // Below the floor the rail is not rendered at all; only its hover edge is.
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();
    const edge = view.container.querySelector<HTMLElement>("[aria-hidden=\"true\"]")!;
    expect(edge.className).toContain("cursor-col-resize");
    act(() => edge.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).not.toBeNull();
    // The conversation yields to the panel: no context panel column. Its
    // affordance stays though — without it a narrow window could reach neither
    // Files, Runs nor Review.
    const panel = () => children.contextPanel as { expanded: boolean; floating?: boolean };
    expect(panel()).toMatchObject({ expanded: false, floating: true });
    view.unmount();
  });

  it("opens the context panel as a drawer when the window cannot host a column", () => {
    mocks.geometry = { left: false, right: false };
    const view = mount(<AppShell />);
    const panel = () => children.contextPanel as { expanded: boolean; floating?: boolean; onToggleExpanded: () => void };
    expect(panel()).toMatchObject({ expanded: false, floating: true });

    // The header toggle opens it over the conversation rather than beside it:
    // the panel floats (no layout width), so the center keeps its floor and
    // nothing is clipped off-screen.
    act(() => panel().onToggleExpanded());
    expect(panel()).toMatchObject({ expanded: true, floating: true });

    // And the same button closes it again, which is the only way back to the
    // conversation in this layout.
    act(() => panel().onToggleExpanded());
    expect(panel()).toMatchObject({ expanded: false, floating: true });
    view.unmount();
  });

  it("promotes a narrow drawer to the column when the window grows, and never pops one open on shrink", () => {
    mocks.geometry = { left: true, right: false };
    const view = mount(<AppShell />);
    const panel = () => children.contextPanel as { expanded: boolean; floating?: boolean; onToggleExpanded: () => void };
    act(() => panel().onToggleExpanded());
    expect(panel()).toMatchObject({ expanded: true, floating: true });

    // Room for the third column again: what the user opened becomes the column
    // instead of closing under them (or staying a drawer over a full layout).
    mocks.geometry = { left: true, right: true };
    view.rerender(<AppShell />);
    expect(panel()).toMatchObject({ expanded: true });
    expect(panel().floating).toBe(false);

    // Shrinking back folds the column away (the standing choice is kept for the
    // next grow) and does not slam a drawer over the conversation uninvited.
    mocks.geometry = { left: true, right: false };
    view.rerender(<AppShell />);
    expect(panel()).toMatchObject({ expanded: false, floating: true });
    mocks.geometry = { left: true, right: true };
    view.rerender(<AppShell />);
    expect(panel()).toMatchObject({ expanded: true });
    view.unmount();
  });

  it("ignores a stale hover edge that outlives its own collapsed layout", () => {
    // Falsification attempt for the `if (showLeftPanel) return;` guard in
    // `handlePreviewLeftPanel`. The hook's `showLeftPanel` is captured per render,
    // and both places that call the handler live inside `!showLeftPanel` blocks,
    // so the guard looks untakeable. The one way it *could* be reachable is a
    // hover event delivered to an edge node that has already been detached by the
    // layout flipping back to expanded. So: capture the edge while collapsed,
    // expand (which removes it), dispatch on the detached node, then collapse
    // again — and check the preview did not silently arm itself for later.
    mocks.geometry = { left: false, right: true };
    const view = mount(<AppShell />);
    const edge = view.container.querySelector<HTMLElement>("[aria-hidden=\"true\"]")!;
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();

    // Expand: the edge node is removed from the document in this same commit.
    mocks.geometry = { left: true, right: true };
    view.rerender(<AppShell />);
    expect(edge.isConnected).toBe(false);
    expect(view.container.querySelector("[aria-hidden=\"true\"]")).toBeNull();

    // Deliver a hover to the detached node.
    act(() => edge.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));

    // Collapse again. If the detached dispatch had reached the handler and set
    // `leftOverlayOpen`, the preview rail would now be on screen uninvited.
    mocks.geometry = { left: false, right: true };
    view.rerender(<AppShell />);
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();

    // A live edge still works, so the assertion above is about staleness, not
    // about the preview being broken.
    const freshEdge = view.container.querySelector<HTMLElement>("[aria-hidden=\"true\"]")!;
    act(() => freshEdge.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).not.toBeNull();
    view.unmount();
  });

  it("previews the collapsed rail on hover and drops it again on leave", () => {
    mocks.geometry = { left: false, right: true };
    const view = mount(<AppShell />);
    const edge = view.container.querySelector<HTMLElement>("[aria-hidden=\"true\"]")!;
    act(() => edge.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    const floating = view.container.querySelector<HTMLElement>("[data-child=\"activity-rail\"]")!;
    expect(rail().floating).toBe(true);

    act(() => floating.parentElement!.dispatchEvent(new MouseEvent("mouseout", { bubbles: true })));
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();

    // Below the two-column floor the toggle must not record "collapsed" as the
    // user's preference (checked here through the handler it wires).
    act(() => edge.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    act(() => rail().onToggleExpanded());
    expect(rail().expanded).toBe(true);
    view.unmount();
  });

  it("does not refresh skills or revalidate state while the agent connection is not connected", () => {
    // The reconnect effect exists to re-sync after a restart. While the
    // connection is anything but `connected` it must stay quiet: no skills
    // refresh and no forced `get_state` revalidation (which would overwrite a
    // draft model pick with the selected model's default).
    mocks.store.agentConnection = { status: "connecting" };
    const view = mount(<AppShell />);

    // `refreshSkills` is also triggered by a mount-time effect, so the
    // connection-gated effect is isolated by its own observable: the forced
    // `get_state` revalidation, which lives only inside that block.
    expect(mocks.hooks.revalidateAgentState).not.toHaveBeenCalled();
    const connectingCalls = (mocks.hooks.refreshSkills as ReturnType<typeof vi.fn>).mock.calls.length;
    // The shell still renders — a non-connected agent is a normal state.
    expect(view.container.querySelector("[data-child=\"agent-thread\"]")).not.toBeNull();

    // …and once it connects, the same effect does the sync exactly once.
    mocks.store.agentConnection = { status: "connected" };
    view.rerender(<AppShell />);
    expect((mocks.hooks.refreshSkills as ReturnType<typeof vi.fn>).mock.calls.length).toBe(connectingCalls + 1);
    expect(mocks.hooks.revalidateAgentState).toHaveBeenCalledWith("t1");
    view.unmount();
  });

  it("ignores non-arrow keys on the left panel's resize divider", () => {
    // The divider is focusable and nudges the panel width with the arrow keys.
    // Any other key must be left alone — no `preventDefault`, no width change.
    const view = mount(<AppShell />);
    const divider = view.container.querySelector<HTMLElement>("[tabindex=\"0\"][class*=cursor-col-resize]")
      ?? [...view.container.querySelectorAll<HTMLElement>("[tabindex=\"0\"]")]
        .find(node => node.className.includes("cursor-col-resize"))!;

    act(() => {
      divider.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "a" }));
    });
    expect(mocks.nudgeLeftPanel).not.toHaveBeenCalled();

    act(() => {
      divider.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "ArrowRight" }));
    });
    expect(mocks.nudgeLeftPanel).toHaveBeenCalledWith(16);
    view.unmount();
  });

  it("shows the resize overlays while a panel drag is in flight", () => {
    mocks.store.leftResizing = true;
    mocks.store.rightResizing = true;
    const view = mount(<AppShell />);
    const overlays = view.container.querySelectorAll("div.fixed.inset-0.z-50");
    expect(overlays.length).toBe(2);
    view.unmount();
  });

  it("surfaces a store failure in place of the conversation", () => {
    mocks.store.threadStore = { ...(mocks.store.threadStore as Record<string, unknown>), storeError: "database is locked" };
    const view = mount(<AppShell />);
    expect(view.container.textContent).toContain("database is locked");
    expect(view.container.querySelector("[data-child=\"agent-thread\"]")).toBeNull();
    view.unmount();
  });

  it("hides the right panel for the skill, remote and tasks sections", () => {
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:skill").click());
    expect(view.container.querySelector("[data-child=\"skills-view\"]")).not.toBeNull();
    expect(view.container.querySelector("[data-child=\"context-panel\"]")).toBeNull();

    act(() => railButton(view.container, "rail:remote").click());
    expect(view.container.querySelector("[data-child=\"remote-hub\"]")).not.toBeNull();
    expect(view.container.querySelector("[data-child=\"context-panel\"]")).toBeNull();

    // Tasks are their own list + detail view: the context panel beside them
    // would describe a conversation the view is not showing.
    act(() => railButton(view.container, "rail:tasks").click());
    expect(view.container.querySelector("[data-child=\"tasks-view\"]")).not.toBeNull();
    expect(view.container.querySelector("[data-child=\"context-panel\"]")).toBeNull();
    view.unmount();
  });

  it("ignores a renderer reload even with a verified Council startup preference", () => {
    const descriptor = Object.getOwnPropertyDescriptor(performance, "getEntriesByType");
    Object.defineProperty(performance, "getEntriesByType", { configurable: true, value: () => [{ type: "reload" }] });
    try {
      mocks.store.councilEnabled = true;
      mocks.store.councilStartup = true;
      const view = mount(<AppShell />);
      expect(children.activityRail).toMatchObject({ active: "chat" });
      expect(view.container.querySelector("[data-child=council]")).toBeNull();
      view.unmount();
    }
    finally {
      if (descriptor)
        Object.defineProperty(performance, "getEntriesByType", descriptor);
      else
        Reflect.deleteProperty(performance, "getEntriesByType");
    }
  });

  it.each([false, true])("opens Council on an idle launch once, never again after leaving (paired: %s)", async (paired) => {
    if (paired) {
      mocks.store.councilPeer = { desktopId: "studio" };
      mocks.store.peersLaunching = true;
    }
    mocks.store.councilProblem = paired ? "revoked" : "checking";
    const view = mount(<AppShell />);
    if (paired) {
      mocks.store.councilProblem = "offline";
      view.rerender(<AppShell />);
      mocks.store.peersLaunching = false;
      mocks.store.councilProblem = "checking";
      view.rerender(<AppShell />);
    }
    mocks.store.councilEnabled = true;
    mocks.store.councilProblem = undefined;
    mocks.store.councilStartup = true;
    view.rerender(<AppShell />);
    await waitForView(view.container, "[data-child=council]");
    act(() => (children.council as { onExit: () => void }).onExit());
    view.rerender(<AppShell />);
    expect(view.container.querySelector("[data-child=council]")).toBeNull();
    view.unmount();
  });

  it.each(["input", "chat", "thread", "settings", "new-chat", "offline"])("does not take focus after %s during launch", (action) => {
    mocks.store.councilProblem = action === "offline" ? "offline" : "checking";
    const view = mount(<AppShell />);
    act(() => {
      if (action === "input")
        window.dispatchEvent(new Event("input"));
      if (action === "chat" || action === "settings")
        rail().onChange(action);
      if (action === "thread")
        rail().onSelectThread(chatThread);
      if (action === "new-chat")
        rail().onNewChat();
    });
    mocks.store.councilEnabled = true;
    mocks.store.councilProblem = undefined;
    mocks.store.councilStartup = true;
    view.rerender(<AppShell />);
    expect(view.container.querySelector("[data-child=council]")).toBeNull();
    expect(children.activityRail).toMatchObject({ active: "chat" });
    view.unmount();
  });

  it("opens Council without conversation panels, routes settings and leaves on sign-out", async () => {
    const view = mount(<AppShell />);
    expect(children.activityRail).toMatchObject({ councilEnabled: false });
    mocks.store.councilEnabled = true;
    view.rerender(<AppShell />);
    expect(children.activityRail).toMatchObject({ councilEnabled: true });
    act(() => rail().onChange("council"));
    await waitForView(view.container, "[data-child=council]");
    expect(view.container.querySelector("[data-child=context-panel], [data-child=activity-rail], [data-child=agent-thread]")).toBeNull();
    act(() => view.container.querySelector<HTMLButtonElement>("[data-child=council]")!.click());
    expect(children.settingsDialog).toMatchObject({ initialTab: "council", open: true });
    mocks.store.futureSessionStatus = "signed_out";
    view.rerender(<AppShell />);
    expect(view.container.querySelector("[data-child=council]")).toBeNull();
    expect(children.activityRail).toMatchObject({ councilEnabled: false });
    view.unmount();
  });

  it.each([false, true])("keeps the same Council reader only during a bound conversation visit (remote: %s)", async (remote) => {
    mocks.store.councilEnabled = true;
    mocks.store.councilBook = {};
    if (remote)
      mocks.store.councilPeer = { desktopId: "studio" };
    const view = mount(<AppShell />);
    await act(async () => rail().onChange("council"));
    await waitForView(view.container, "[data-child=council]");
    const reader = view.container.querySelector<HTMLButtonElement>("[data-child=council]")!;
    async function visit() {
      const source = children.council as { onOpenLocal: (thread: StoredThread) => void; onOpenRemote: (id: string, session: string) => void };
      await act(async () => remote ? source.onOpenRemote("studio", "t1") : source.onOpenLocal(chatThread));
    }
    await visit();
    expect(reader.hidden).toBe(true);
    expect(reader.isConnected).toBe(true);
    const back = "[data-testid=council-return]";
    await act(async () => view.container.querySelector<HTMLButtonElement>(back)!.click());
    expect(reader.hidden).toBe(false);
    expect(view.container.querySelector("[data-child=council]")).toBe(reader);
    expect(view.container.querySelector(back)).toBeNull();
    await visit();
    if (remote)
      mocks.store.councilBook = {};
    else mocks.store.threadStore = { ...(mocks.store.threadStore as object), activeThread: thread("t1", { agentSessionId: "other" }) };
    view.rerender(<AppShell />);
    expect(view.container.querySelector(back)).toBeNull();
    expect(reader.isConnected).toBe(false);
    view.unmount();
  });

  it("opens the Tasks panel and follows a run to its conversation", () => {
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:tasks").click());
    expect(view.container.querySelector("[data-child=\"tasks-view\"]")).not.toBeNull();

    // A conversation the panel reports that the local list already knows about
    // is opened directly.
    const onOpenThread = (children.tasksView as { onOpenThread: (id: string) => void }).onOpenThread;
    act(() => onOpenThread("t1"));
    expect(view.container.querySelector("[data-child=\"agent-thread\"]")).not.toBeNull();

    // One the shell has not listed yet (the tick loop created it) still opens,
    // with a catalog refresh so the sidebar catches up.
    mocks.refreshStore.mockClear();
    act(() => onOpenThread("thread-not-listed"));
    expect(mocks.refreshStore).toHaveBeenCalledWith();
    view.unmount();
  });

  it("opens Settings on its own tab from the rail's settings entry", () => {
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:settings").click());
    expect(children.settingsDialog).toMatchObject({ initialTab: "appearance", open: true });
    act(() => (children.settingsDialog as { onClose: () => void }).onClose());
    expect((children.settingsDialog as { open: boolean }).open).toBe(false);
    view.unmount();
  });

  it("mounts the terminal panel only for a real conversation", () => {
    mocks.terminalTarget = "t1";
    mocks.store.terminalOpen = true;
    const view = mount(<AppShell />);
    expect(view.container.querySelector("[data-child=\"terminal-panel\"]")).not.toBeNull();
    expect(children.terminalPanel).toMatchObject({ threadId: "t1" });
    expect(children.agentThread).toMatchObject({ headerAction: expect.anything() });
    view.unmount();

    mocks.terminalTarget = null;
    const hidden = mount(<AppShell />);
    expect(hidden.container.querySelector("[data-child=\"terminal-panel\"]")).toBeNull();
    expect((children.agentThread as { headerAction: unknown }).headerAction).toBeNull();
    hidden.unmount();
  });

  it("docks the terminal where the panel says, and gives it the whole content area when maximized", () => {
    mocks.terminalTarget = "t1";
    mocks.store.terminalOpen = true;

    // Bottom (the default): a row under the conversation and the files panel,
    // so it spans both of them.
    const bottom = mount(<AppShell />);
    const bottomMain = bottom.container.querySelector("main")!;
    const bottomPanel = bottom.container.querySelector("[data-child=\"terminal-panel\"]")!;
    expect(bottomPanel.parentElement).toBe(bottomMain.parentElement?.parentElement);
    bottom.unmount();

    // Right: a column of its own at the window's edge — a sibling of the content
    // column (conversation + files panel), which is what makes that column the
    // anchor for the affordances drawn over the conversation.
    mocks.store.terminalDock = "right";
    const right = mount(<AppShell />);
    const rightMain = right.container.querySelector("main")!;
    const rightPanel = right.container.querySelector("[data-child=\"terminal-panel\"]")!;
    const contentColumn = rightMain.parentElement?.parentElement;
    expect(rightPanel.parentElement).toBe(contentColumn?.parentElement);
    expect(rightMain.compareDocumentPosition(rightPanel) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    right.unmount();

    // Maximized: the panel takes the content column and the conversation and the
    // files panel leave the layout — but stay mounted, so returning to them
    // keeps the transcript, the scroll position and the draft.
    mocks.store.terminalMaximized = true;
    const maximized = mount(<AppShell />);
    const maximizedMain = maximized.container.querySelector("main")!;
    const maximizedPanel = maximized.container.querySelector("[data-child=\"terminal-panel\"]")!;
    expect(maximizedMain.parentElement?.className.split(" ")).toContain("hidden");
    expect(maximizedPanel.parentElement).toBe(maximizedMain.parentElement?.parentElement);
    maximized.unmount();
  });

  it("opens the new-conversation view from the rail and returns to the thread", () => {
    const view = mount(<AppShell />);
    act(() => rail().onNewChat());
    expect(view.container.querySelector("[data-child=\"new-conversation\"]")).not.toBeNull();
    expect(view.container.querySelector("[data-child=\"context-panel\"]")).toBeNull();
    expect(children.newConversation).toMatchObject({ initialMode: "chat", initialWorkspaceId: null });

    act(() => railButton(view.container, "rail:chat").click());
    expect(view.container.querySelector("[data-child=\"agent-thread\"]")).not.toBeNull();
    view.unmount();
  });

  it("opens the new-conversation view bound to a workspace", () => {
    const view = mount(<AppShell />);
    act(() => rail().onNewChat("w-t2"));
    expect(children.newConversation).toMatchObject({ initialMode: "workspace", initialWorkspaceId: "w-t2" });
    expect(rail().active).toBe("workspace");
    view.unmount();
  });

  /**
   * The target the user created a conversation on last is where the next one
   * opens. Every new conversation used to start on a plain chat, so a reader who
   * works in one workspace re-picked it on every visit.
   */
  it("opens the new-conversation view on the target of the last created conversation", () => {
    const store = mocks.store.threadStore as { workspaces: unknown[] };
    store.workspaces = [chatWorkspace, workWorkspace];
    localStorage.setItem("future.newConversationTarget", JSON.stringify({ mode: "workspace", workspaceId: "w-t2" }));

    const view = mount(<AppShell />);
    act(() => rail().onNewChat());
    expect(children.newConversation).toMatchObject({ initialMode: "workspace", initialWorkspaceId: "w-t2" });
    // The rail highlights where the composer points, not the plain chat the
    // button used to imply.
    expect(rail().active).toBe("workspace");
    view.unmount();
  });

  /** A remembered workspace that is gone is not a target: the composer falls back to a plain chat. */
  it("opens a plain chat when the remembered workspace no longer exists", () => {
    const store = mocks.store.threadStore as { workspaces: unknown[] };
    store.workspaces = [chatWorkspace, workWorkspace];
    localStorage.setItem("future.newConversationTarget", JSON.stringify({ mode: "workspace", workspaceId: "w-gone" }));

    const view = mount(<AppShell />);
    act(() => rail().onNewChat());
    expect(children.newConversation).toMatchObject({ initialMode: "chat", initialWorkspaceId: null });
    expect(rail().active).toBe("chat");
    view.unmount();
  });

  /** A paired machine that answers, as the shell's own peer list reports it. */
  function connectedHost(overrides: Record<string, unknown> = {}) {
    return {
      agentAvailable: true,
      bridgeInstanceId: "bridge_1",
      connected: true,
      desktopId: "desktop_a",
      error: null,
      features: [],
      icon: "laptop",
      name: "Studio iMac",
      pairId: "pair_1",
      stopped: false,
      ...overrides,
    };
  }

  /**
   * A new conversation is made on one machine, so it is asked which — before
   * anything is created.
   *
   * The merged list holds several machines' conversations, and "new" used to
   * assume this computer: the button on the left made a local conversation
   * while the reader was looking at another machine's rows. The machine is the
   * question now, and ⌘N asks it too (see the test below), because a shortcut
   * that skipped it was the same mistake without a button under the pointer.
   */
  it("asks which machine a new conversation belongs to", () => {
    mocks.remotePeers = { catalogs: [], peers: [connectedHost()] };
    const view = mount(<AppShell />);
    expect(rail().deviceFilter).toEqual({ kind: "all" });

    act(() => rail().onNewChat());

    // Nothing was created: the machine comes first.
    expect(view.container.querySelector("[data-child='new-conversation']")).toBeNull();
    expect(view.container.textContent).toContain("Where should this conversation live?");
    const pick = (label: string) => labeledButton(view.container, label);

    act(() => pick("Studio iMac").click());
    // The machine's own composer takes the column, with the empty session id
    // that is the host's signal to create one.
    expect((children.remoteComposer as { desktopId?: string }).desktopId).toBe("desktop_a");
    expect((children.remoteComposer as { sessionId?: string }).sessionId).toBe("");
    expect(view.container.textContent).not.toContain("Where should this conversation live?");

    view.unmount();
  });

  /** This computer is one answer among the machines, not the assumption. */
  it("offers this computer as one of the answers", () => {
    mocks.remotePeers = { catalogs: [], peers: [connectedHost()] };
    const view = mount(<AppShell />);
    act(() => rail().onNewChat());
    expect(view.container.querySelector("[data-child='new-conversation']")).toBeNull();

    act(() => labeledButton(view.container, "This computer").click());

    expect(view.container.querySelector("[data-child='new-conversation']")).not.toBeNull();
    expect(view.container.textContent).not.toContain("Where should this conversation live?");
    // Nothing was addressed to the host: this draft is this machine's.
    expect(children.remoteComposer).toBeNull();
    view.unmount();
  });

  /**
   * The device picker above the list answers it when it names one machine, and
   * nothing is asked twice: asking again would be a dialog whose only content
   * is the label of the button beside it.
   */
  it("creates on the machine the picker names, without asking again", () => {
    mocks.remotePeers = { catalogs: [], peers: [connectedHost()] };
    const view = mount(<AppShell />);

    act(() => rail().onChangeDeviceFilter({ desktopId: null, kind: "device" }));
    act(() => rail().onNewChat());
    expect(view.container.querySelector("[data-child='new-conversation']")).not.toBeNull();

    act(() => rail().onChangeDeviceFilter({ desktopId: "desktop_a", kind: "device" }));
    act(() => rail().onNewChat());
    expect((children.remoteComposer as { desktopId?: string }).desktopId).toBe("desktop_a");
    expect(view.container.textContent).not.toContain("Where should this conversation live?");
    view.unmount();
  });

  /** With nothing paired there is one machine, and so no question to ask. */
  it("asks nothing when no other machine is paired", () => {
    mocks.remotePeers = { catalogs: [], peers: [] };
    const view = mount(<AppShell />);
    act(() => rail().onNewChat());
    expect(view.container.querySelector("[data-child='new-conversation']")).not.toBeNull();
    expect(view.container.textContent).not.toContain("Where should this conversation live?");
    view.unmount();
  });

  /** ⌘N is the same command as the button, so it asks the same question. */
  it("asks which machine from the new-conversation shortcut too", () => {
    mocks.remotePeers = { catalogs: [], peers: [connectedHost()] };
    const view = mount(<AppShell />);

    act(() => runCommand("chat.new"));

    expect(view.container.querySelector("[data-child='new-conversation']")).toBeNull();
    expect(view.container.textContent).toContain("Where should this conversation live?");
    act(() => labeledButton(view.container, "Studio iMac").click());
    expect((children.remoteComposer as { desktopId?: string }).desktopId).toBe("desktop_a");
    view.unmount();
  });

  /**
   * ⌘N and then Enter, without touching the mouse: the dialog takes the caret
   * when it opens, so the machine it opens on (this one) is reachable from the
   * keyboard the shortcut was pressed with.
   */
  it("answers the machine dialog with the keyboard, from the shortcut", () => {
    mocks.remotePeers = { catalogs: [], peers: [connectedHost()] };
    const view = mount(<AppShell />);

    act(() => runCommand("chat.new"));
    const row = labeledButton(view.container, "This computer");
    expect(document.activeElement).toBe(row);
    act(() => {
      row.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" }));
    });
    expect(view.container.querySelector("[data-child='new-conversation']")).not.toBeNull();
    view.unmount();
  });

  /**
   * A machine that cannot take work says so instead of being offered.
   *
   * Two ways to be there and still unable: offline (the link is down) and held
   * by another paired device (it answers, and refuses the work). Either would
   * accept the tap and fail the first prompt, so the row is disabled with the
   * reason the device picker already uses for it.
   */
  it("does not offer a machine that cannot take a new conversation", () => {
    mocks.remotePeers = {
      catalogs: [],
      peers: [
        connectedHost(),
        { ...connectedHost(), connected: false, desktopId: "desktop_b", error: "gone", name: "Offline Mac" },
        { ...connectedHost(), control: "standby", desktopId: "desktop_c", holder: { name: "Hui's phone" }, name: "Held Mac" },
      ],
    };
    const view = mount(<AppShell />);
    act(() => rail().onNewChat());

    expect(labeledButton(view.container, "Offline Mac").disabled).toBe(true);
    expect(labeledButton(view.container, "Held Mac").disabled).toBe(true);
    // A held machine is connected, so its status says nothing; the reason has to
    // be the one the device picker gives for the same fact.
    expect(view.container.textContent).toContain("Another device (Hui's phone) is in control");
    expect(view.container.textContent).toContain("Offline");
    view.unmount();
  });

  // The `#` menu drops the conversation being composed in, because referencing
  // yourself is a no-op. The new-chat screen is composing in no conversation —
  // the thread does not exist yet — so `activeThread` there is only where the
  // user came from, and dropping it hid the one conversation a first message is
  // most likely to reference (typing `#` and the title you just left matched
  // nothing). Reported as "the menu cannot find that conversation".
  it("offers the conversation it was opened from as a # reference on the new-chat screen", () => {
    const view = mount(<AppShell />);
    // On a real thread the conversation being composed in is dropped ...
    expect(
      (children.agentThread as { sessionMentions?: Array<{ sessionId: string }> }).sessionMentions,
    ).toEqual([]);

    // ... while the new-chat screen offers it (still minus none: it is the
    // only conversation there is, and it is the one worth referencing).
    act(() => rail().onNewChat());
    expect(
      (children.newConversation as { sessionMentions?: Array<{ sessionId: string }> }).sessionMentions,
    ).toMatchObject([{ sessionId: "t1" }]);
    view.unmount();
  });

  it("reopens the create-workspace form on every workspace '+' click", () => {
    const view = mount(<AppShell />);
    act(() => rail().onNewWorkspace());
    expect(children.newConversation).toMatchObject({ initialWorkspaceForm: "open" });
    const firstKey = (view.container.querySelector("[data-child=\"new-conversation\"]") as HTMLElement).getAttribute("data-child");
    act(() => rail().onNewWorkspace());
    // The remount nonce is part of the key; the view is recreated rather than
    // left with a cancelled dialog.
    expect(firstKey).toBe("new-conversation");
    expect(children.newConversation).toMatchObject({ initialWorkspaceForm: "open" });
    view.unmount();
  });
});

describe("app shell workspace handlers", () => {
  /** A paired host whose agent answers — it can take work. */
  function hostPeer() {
    return {
      agentAvailable: true,
      bridgeInstanceId: "bridge_1",
      connected: true,
      desktopId: "desktop_a",
      error: null,
      features: [],
      icon: "laptop",
      name: "Studio iMac",
      pairId: "pair_1",
      stopped: false,
    };
  }

  it("creates a workspace and refreshes the store onto the active thread", async () => {
    const view = mount(<AppShell />);
    // Arrange: the composer's props only exist once the new-conversation view is
    // actually mounted. Without this the test read `children.newConversation`
    // left over from a *previous* test — so it passed for the wrong reason (and
    // failed under `--sequence.shuffle`). It now exercises its own render.
    act(() => rail().onNewChat());
    const created = await (children.newConversation as { onAddWorkspace: (input: unknown) => Promise<unknown> }).onAddWorkspace({ createDirectory: true, path: "/tmp/new" });
    expect((mocks.hooks.createWorkspace as ReturnType<typeof vi.fn>)).toHaveBeenCalledWith({ createDirectory: true, path: "/tmp/new" });
    expect(mocks.refreshStore).toHaveBeenCalledWith("t1");
    expect(created).toBe(chatWorkspace);
    view.unmount();
  });

  /**
   * The workspace "+" asks which machine before the form.
   *
   * The form behind it only browses *this* computer's disk, so with a host
   * paired the machine is the first question — the one the old flow quietly
   * answered for the user by opening the local folder picker.
   */
  it("hands the panel the shell's own callbacks, and they act on the shell", async () => {
    // The panel is drawn by this file, so its `view` is the shell's wiring: a decision
    // made in a cell has to refresh the store, a fork has to land on the fork, and the
    // approval tier a cell sets has to become the application's setting. The panel's
    // own rendering is `VibeStage.test.tsx`'s; here it is the seam between the two.
    // The panel draws only *pinned* conversations, and it re-renders the same
    // `AgentThread` the main window does — so the cell has to exist for the captured
    // props to be the panel's rather than the centre pane's.
    mocks.store.threadStore = {
      ...(mocks.store.threadStore as Record<string, unknown>),
      threads: [{ ...chatThread, pinned: true }],
    };
    const view = mount(<AppShell />);
    act(() => runCommand("vibe.toggle"));
    // The panel, not the main window's conversation: this is what makes the callbacks
    // below the shell's `view` rather than its center pane's props.
    expect(view.container.querySelector("[data-vibe-layer]")).not.toBeNull();
    const cell = children.agentThread as {
      onChangeApprovalTier: (tier: string) => void;
      onApprovalDecision: (approval: unknown, status: string) => Promise<void>;
      onForked: (threadId: string) => void;
      onRetryAgentConnection: () => void;
      onThreadActivity: () => void;
    };
    expect(cell, "a cell of the panel").toBeTruthy();
    mocks.changeSettings.mockClear();
    mocks.refreshStore.mockClear();
    mocks.hooks.refreshAgentModels.mockClear();

    act(() => cell.onChangeApprovalTier("manual"));
    expect(mocks.changeSettings).toHaveBeenCalledWith({ approvalTier: "manual" });

    await act(async () => {
      await cell.onApprovalDecision({ id: "ap1", threadId: "t1" }, "approved");
    });
    // The decision is persisted by the panel's own queue; the shell only catches up.
    expect(mocks.refreshStore).toHaveBeenCalledWith("t1");

    act(() => cell.onForked("t9"));
    expect(mocks.refreshStore).toHaveBeenCalledWith("t9");

    act(() => cell.onRetryAgentConnection());
    expect(mocks.hooks.refreshAgentModels).toHaveBeenCalledTimes(1);

    mocks.refreshStore.mockClear();
    act(() => cell.onThreadActivity());
    expect(mocks.refreshStore).toHaveBeenCalledWith("t1");
    view.unmount();
  });

  it("starts a new conversation from the panel's add tile", async () => {
    // The tile's menu is the keyboard's way into the picker (a remote has four arrows and
    // OK). Its "new conversation" row is the shell's own: close the panel, open the
    // composer, and arm the pin so the conversation it creates joins the panel it came
    // from.
    mocks.store.threadStore = {
      ...(mocks.store.threadStore as Record<string, unknown>),
      threads: [
        { ...chatThread, id: "t1", pinned: true },
        { ...chatThread, id: "t2", pinned: true },
        { ...chatThread, id: "t3", pinned: true },
      ],
    };
    const view = mount(<AppShell />);
    act(() => runCommand("vibe.toggle"));
    // Three cells are a 2×2 with one free square, so the tile is drawn and `4` rings it.
    act(() => runCommand("vibe.cell", { alt: false, code: "Digit4", ctrl: false, mod: false, shift: false }));
    act(() => runCommand("vibe.open"));
    const selected = () => document.querySelector("[aria-current=\"true\"]")?.getAttribute("data-vibe-menu-row") ?? null;
    for (let step = 0; step < 12 && selected() !== "add:new"; step++) {
      act(() => {
        window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "ArrowDown", key: "ArrowDown" }));
      });
    }
    expect(selected()).toBe("add:new");

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "Enter", key: "Enter" }));
    });

    // The panel gives the screen back, and the composer is up.
    expect(view.container.querySelector("[data-vibe-layer]")).toBeNull();
    expect(view.container.querySelector("[data-child='new-conversation']")).not.toBeNull();
    view.unmount();
  });

  it("unpins a host's cell on the host, through the host's own route", async () => {
    // The panel's per-cell menu is the same menu for both halves, but the write is not:
    // a host's pin goes to that host (by *thread id*, which the catalogue is what turns
    // its session id into), and the catalogue is re-read afterwards either way.
    mocks.store.threadStore = { ...(mocks.store.threadStore as Record<string, unknown>), threads: [] };
    mocks.remotePeers = {
      catalogs: [{
        desktopId: "desk_1",
        sessions: [{
          pinned: true,
          sessionId: "s1",
          status: "completed",
          threadId: "th_remote",
          title: "Remote",
        }],
      }],
      peers: [{
        agentAvailable: true,
        bridgeInstanceId: "bridge_1",
        connected: true,
        desktopId: "desk_1",
        error: null,
        features: [],
        icon: "laptop",
        name: "Studio",
        pairId: "pair_1",
        stopped: false,
      }],
    };
    const view = mount(<AppShell />);
    act(() => runCommand("vibe.toggle"));
    expect(view.container.querySelector("[data-vibe-cell]")).not.toBeNull();
    mocks.invoke.mockClear();
    mocks.hooks.refreshRemotePeers.mockClear();

    act(() => runCommand("vibe.menu"));
    const selected = () => document.querySelector("[aria-current=\"true\"]")?.getAttribute("data-vibe-menu-row") ?? null;
    for (let step = 0; step < 12 && selected() !== "remove"; step++) {
      act(() => {
        window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "ArrowDown", key: "ArrowDown" }));
      });
    }
    expect(selected()).toBe("remove");
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "Enter", key: "Enter" }));
      await Promise.resolve();
      await Promise.resolve();
    });

    // The host is addressed by its thread id, on the conversation's own lane.
    expect(mocks.invoke).toHaveBeenCalledWith("remote_peer_request", {
      command: { pinned: false, threadId: "th_remote", type: "set_session_pinned" },
      desktopId: "desk_1",
      lane: "s1",
    });
    // Either way the catalogue is re-read: a refused pin leaves the row as it was.
    expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalled();
    view.unmount();
  });

  it("says why a host refused a pin, and re-reads it either way", async () => {
    // A host can refuse (a session that is no longer there, a lane that dropped). The
    // panel's row must not claim the pin happened: the refusal is a toast, and the
    // catalogue is re-read so the row shows what the host actually holds.
    mocks.store.threadStore = { ...(mocks.store.threadStore as Record<string, unknown>), threads: [] };
    mocks.remotePeers = {
      catalogs: [{
        desktopId: "desk_1",
        sessions: [{ pinned: true, sessionId: "s1", status: "completed", threadId: "th_remote", title: "Remote" }],
      }],
      peers: [{
        agentAvailable: true,
        bridgeInstanceId: "bridge_1",
        connected: true,
        desktopId: "desk_1",
        error: null,
        features: [],
        icon: "laptop",
        name: "Studio",
        pairId: "pair_1",
        stopped: false,
      }],
    };
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "remote_peer_request")
        throw new Error("peer_not_connected");
      return undefined;
    });
    const view = mount(<AppShell />);
    mocks.emit.mockClear();

    act(() => runCommand("vibe.toggle"));
    act(() => runCommand("vibe.menu"));
    const selected = () => document.querySelector("[aria-current=\"true\"]")?.getAttribute("data-vibe-menu-row") ?? null;
    for (let step = 0; step < 12 && selected() !== "remove"; step++) {
      act(() => {
        window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "ArrowDown", key: "ArrowDown" }));
      });
    }
    mocks.hooks.refreshRemotePeers.mockClear();
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "Enter", key: "Enter" }));
      await Promise.resolve();
      await Promise.resolve();
    });

    // The refusal is spoken as an error toast, with the panel's own generic sentence
    // (the wire code is not something to put on screen).
    expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalled();
    expect(mocks.emit).toHaveBeenCalledWith("toast", expect.objectContaining({ tone: "error" }));
    view.unmount();
  });

  it("opens a host's cell in the shell from the panel, and closes the panel behind it", async () => {
    // The same double-click as a local cell's, on the other half: a host's conversation
    // opens as that host's session, and the panel gives the screen back.
    mocks.store.threadStore = { ...(mocks.store.threadStore as Record<string, unknown>), threads: [] };
    mocks.remotePeers = {
      catalogs: [{
        desktopId: "desk_1",
        sessions: [{ pinned: true, sessionId: "s1", status: "completed", threadId: "th_remote", title: "Remote" }],
      }],
      peers: [{
        agentAvailable: true,
        bridgeInstanceId: "bridge_1",
        connected: true,
        desktopId: "desk_1",
        error: null,
        features: [],
        icon: "laptop",
        name: "Studio",
        pairId: "pair_1",
        stopped: false,
      }],
    };
    const view = mount(<AppShell />);
    act(() => runCommand("vibe.toggle"));
    const header = view.container.querySelector<HTMLElement>("[data-vibe-cell] header");
    expect(header, "a host's cell").not.toBeNull();

    act(() => {
      header!.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });

    // The panel is gone, and the shell is showing that host's conversation.
    expect(view.container.querySelector("[data-vibe-layer]")).toBeNull();
    expect(children.remoteConversationView).toMatchObject({ desktopId: "desk_1" });
    view.unmount();
  });

  it("unpins a cell from the panel's own menu, through the shell's pinner", async () => {
    // The panel addresses a cell by its key, but the pin is written by id: the shell is
    // the one that owns the call, and the panel only says which conversation and whether.
    mocks.store.threadStore = {
      ...(mocks.store.threadStore as Record<string, unknown>),
      threads: [{ ...chatThread, pinned: true }],
    };
    const view = mount(<AppShell />);
    act(() => runCommand("vibe.toggle"));
    act(() => runCommand("vibe.menu"));
    const selected = () => document.querySelector("[aria-current=\"true\"]")?.getAttribute("data-vibe-menu-row") ?? null;
    for (let step = 0; step < 12 && selected() !== "remove"; step++) {
      act(() => {
        window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "ArrowDown", key: "ArrowDown" }));
      });
    }
    expect(selected()).toBe("remove");

    // The pin is asynchronous (store write, then a re-read), so the assertions come
    // after the shell's own continuations have run.
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "Enter", key: "Enter" }));
      await Promise.resolve();
    });

    expect(mocks.hooks.pinThread).toHaveBeenCalledWith({ pinned: false, threadId: "t1" });
    // …and the shell re-reads the store it just changed, onto the conversation it is on.
    expect(mocks.refreshStore).toHaveBeenCalledWith("t1");
    view.unmount();
  });

  it("opens the focused cell in the shell from the panel, and closes the panel behind it", () => {
    // The panel is a surface over the app, not a second app: opening a conversation in
    // the shell must also give the screen back.
    mocks.store.threadStore = {
      ...(mocks.store.threadStore as Record<string, unknown>),
      threads: [{ ...chatThread, pinned: true }],
    };
    const view = mount(<AppShell />);
    act(() => runCommand("vibe.toggle"));
    const header = view.container.querySelector<HTMLElement>("[data-vibe-cell] header");
    expect(header, "a cell of the panel").not.toBeNull();
    const setActiveThreadId = (mocks.store.threadStore as { setActiveThreadId: ReturnType<typeof vi.fn> }).setActiveThreadId;

    act(() => {
      header!.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });

    expect(setActiveThreadId).toHaveBeenLastCalledWith("t1");
    expect(view.container.querySelector("[data-vibe-layer]")).toBeNull();
    view.unmount();
  });

  it("closes the machine question without creating anything", () => {
    // The dismiss is the answer "not now": no form opens, no workspace is created, and
    // the question is gone — a dialog that stayed up would hold the only way in.
    mocks.remotePeers = { catalogs: [], peers: [hostPeer()] };
    const view = mount(<AppShell />);
    act(() => rail().onNewWorkspace());
    expect(view.container.querySelector("[data-child='workspace-device-dialog']")).not.toBeNull();

    act(() => (children.workspaceDeviceDialog as { onClose: () => void }).onClose());

    expect(view.container.querySelector("[data-child='workspace-device-dialog']")).toBeNull();
    expect(children.newConversation).toBeNull();
    expect(mocks.hooks.createWorkspace).not.toHaveBeenCalled();
    view.unmount();
  });

  it("closes the chat's machine question from its own dismiss", () => {
    // `DeviceChoiceDialog` is the real component here (the shell only supplies the
    // callbacks), so this presses the button a reader presses.
    mocks.remotePeers = { catalogs: [], peers: [hostPeer()] };
    const view = mount(<AppShell />);
    act(() => rail().onNewChat());
    const cancel = [...view.container.querySelectorAll<HTMLButtonElement>("button")]
      .find(button => button.textContent === "Cancel");
    expect(cancel, "the question's own way out").not.toBeUndefined();

    act(() => cancel!.click());

    // Nothing started: no composer, and the dialog is gone.
    expect([...view.container.querySelectorAll("button")].every(button => button.textContent !== "Cancel")).toBe(true);
    expect(children.newConversation).toBeNull();
    view.unmount();
  });

  it("closes the remote workspace form without creating a workspace on the host", () => {
    mocks.remotePeers = { catalogs: [], peers: [hostPeer()] };
    const view = mount(<AppShell />);
    act(() => rail().onNewWorkspace());
    act(() => (children.workspaceDeviceDialog as { onPickPeer: (peer: unknown) => void }).onPickPeer(hostPeer()));
    expect(view.container.querySelector("[data-child='remote-workspace-create']")).not.toBeNull();

    act(() => (children.remoteWorkspaceCreateDialog as { onClose: () => void }).onClose());

    expect(view.container.querySelector("[data-child='remote-workspace-create']")).toBeNull();
    expect(mocks.invoke).not.toHaveBeenCalledWith("remote_create_workspace", expect.anything());
    view.unmount();
  });

  it("asks which machine before opening the create-workspace form", () => {
    mocks.remotePeers = { catalogs: [], peers: [hostPeer()] };
    const view = mount(<AppShell />);
    act(() => rail().onNewWorkspace());

    expect(view.container.querySelector("[data-child='workspace-device-dialog']")).not.toBeNull();
    // No local form was opened on the way: the user is answering the machine
    // question first, exactly as the phone's dialog does.
    expect(children.newConversation).toBeNull();
    expect((children.workspaceDeviceDialog as { peers: unknown[] }).peers).toHaveLength(1);

    act(() => (children.workspaceDeviceDialog as { onPickLocal: () => void }).onPickLocal());
    expect(view.container.querySelector("[data-child='workspace-device-dialog']")).toBeNull();
    expect(children.newConversation).toMatchObject({ initialWorkspaceForm: "open" });
    view.unmount();
  });

  /**
   * The workspace "+" under a host's filter skips the machine question.
   *
   * The device picker already named the machine, so the shell opens the create
   * dialog addressed to it — the same answer the chat section's own "+" gives
   * under that filter, and the reason this path never draws the device dialog.
   */
  it("opens the create dialog for the host the picker names, without asking again", () => {
    mocks.remotePeers = { catalogs: [], peers: [hostPeer()] };
    const view = mount(<AppShell />);
    act(() => rail().onNewWorkspaceOnRemote("desktop_a"));

    expect(view.container.querySelector("[data-child='workspace-device-dialog']")).toBeNull();
    expect(view.container.querySelector("[data-child='remote-workspace-create']")).not.toBeNull();
    expect(children.remoteWorkspaceCreateDialog).toMatchObject({ peer: hostPeer() });
    view.unmount();
  });

  /**
   * A machine that answers wins the workspace "+" nothing: with no machine able
   * to take the workspace there is no choice to make, so the form opens in one
   * step as it always did.
   */
  it("opens the local form directly when no machine can take work", () => {
    mocks.remotePeers = { catalogs: [], peers: [{ ...hostPeer(), agentAvailable: false }] };
    const view = mount(<AppShell />);
    act(() => rail().onNewWorkspace());

    expect(view.container.querySelector("[data-child='workspace-device-dialog']")).toBeNull();
    expect(children.newConversation).toMatchObject({ initialWorkspaceForm: "open" });
    view.unmount();
  });

  it("creates the workspace on the host the picker named and lands in a draft there", async () => {
    mocks.remotePeers = { catalogs: [], peers: [hostPeer()] };
    const view = mount(<AppShell />);
    act(() => rail().onNewWorkspace());
    act(() => (children.workspaceDeviceDialog as { onPickPeer: (peer: unknown) => void }).onPickPeer(hostPeer()));

    expect(view.container.querySelector("[data-child='remote-workspace-create']")).not.toBeNull();
    expect(children.remoteWorkspaceCreateDialog).toMatchObject({ peer: hostPeer() });

    const created = { id: "ws_new", name: "New", path: "/tmp/new", pinned: false };
    await act(async () => {
      (children.remoteWorkspaceCreateDialog as { onCreated: (workspace: typeof created) => void }).onCreated(created);
    });

    // The host's catalogue is re-read so the new workspace shows under it...
    expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalled();
    // ...and the user lands where the local flow leaves them: a composer in the
    // new workspace, on the host — a draft there, which the first prompt turns
    // into a session.
    expect(children.remoteComposer).toMatchObject({ desktopId: "desktop_a", workspaceId: "ws_new" });
    view.unmount();
  });

  it("toggles a thread and a workspace pin, refreshing after each write", async () => {
    const view = mount(<AppShell />);
    await act(async () => {
      await rail().onTogglePinThread(chatThread);
    });
    expect(mocks.hooks.pinThread).toHaveBeenCalledWith({ pinned: true, threadId: "t1" });
    expect(mocks.refreshStore).toHaveBeenLastCalledWith("t1");

    await act(async () => {
      await rail().onTogglePinWorkspace(chatWorkspace);
    });
    expect(mocks.hooks.pinWorkspace).toHaveBeenCalledWith({ pinned: true, workspaceId: "w-t1" });
    expect(mocks.refreshStore).toHaveBeenLastCalledWith("t1");
    view.unmount();
  });

  it("unpins an already pinned thread", async () => {
    const view = mount(<AppShell />);
    await act(async () => {
      await rail().onTogglePinThread(thread("t9", { pinned: true }));
    });
    expect(mocks.hooks.pinThread).toHaveBeenCalledWith({ pinned: false, threadId: "t9" });
    view.unmount();
  });

  /**
   * A local pin is a local write, and nothing else.
   *
   * A conversation's pin is this machine's ordering flag. It must not address a
   * host — the host's own pin is set through its menu, from a row that carries
   * its thread id — so the only write is the local store's, and the local list is
   * what is re-read.
   */
  it("writes a pin to this machine's store and to no host", async () => {
    const remoteRequests: string[] = [];
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command.startsWith("remote_peer"))
        remoteRequests.push(command);
      return undefined;
    });
    const view = mount(<AppShell />);
    await act(async () => {
      await rail().onTogglePinThread(chatThread);
    });
    expect(mocks.hooks.pinThread).toHaveBeenCalledWith({ pinned: true, threadId: "t1" });
    expect(remoteRequests).toEqual([]);
    view.unmount();
  });

  /**
   * A batch that holds a host's conversations deletes them on that host.
   *
   * One command per conversation, because that is the host's own unit, and the
   * catalogue is re-read afterwards: a deletion is only known to have happened
   * when the host stops listing the row.
   */
  it("deletes a host's conversations on that host when a batch contains them", async () => {
    const commands: Array<Record<string, unknown>> = [];
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command === "remote_peer_request")
        commands.push((args as { command?: Record<string, unknown> })?.command ?? {});
      return undefined;
    });
    const view = mount(<AppShell />);
    await act(async () => {
      await rail().onDeleteRemoteConversations([{
        desktopId: "desktop_a",
        id: "sess_1",
        key: "desktop_a::sess_1",
        lastMessageAt: 1,
        mode: "chat",
        pinned: false,
        streaming: false,
        threadId: "thread_1",
        title: "a chat on the host",
        workspaceId: null,
      }]);
    });
    expect(commands).toContainEqual(expect.objectContaining({ type: "delete_session", threadId: "thread_1" }));
    expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalled();
    view.unmount();
  });

  /**
   * A batch can hold a *local* row beside the host's — the rail's selection is
   * one selection over both machines' rows — and a local row has no host to
   * address. It must be skipped rather than sent anywhere: sending its id to a
   * host would delete whatever that host happens to call by the same name.
   */
  it("sends nothing for a local row that shares a selection with a host's", async () => {
    const commands: Array<Record<string, unknown>> = [];
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command === "remote_peer_request")
        commands.push((args as { command?: Record<string, unknown> })?.command ?? {});
      return undefined;
    });
    const view = mount(<AppShell />);
    await act(async () => {
      await rail().onDeleteRemoteConversations([
        {
          desktopId: null,
          id: "local_1",
          key: "local::local_1",
          lastMessageAt: 1,
          mode: "chat",
          pinned: false,
          streaming: false,
          threadId: "local_1",
          title: "a local chat",
          workspaceId: null,
        },
        {
          desktopId: "desktop_a",
          id: "sess_1",
          key: "desktop_a::sess_1",
          lastMessageAt: 1,
          mode: "chat",
          pinned: false,
          streaming: false,
          threadId: "thread_1",
          title: "a chat on the host",
          workspaceId: null,
        },
      ] as never);
    });

    // Exactly one delete command, for the host's own row.
    const deletes = commands.filter(command => command.type === "delete_session");
    expect(deletes).toEqual([expect.objectContaining({ threadId: "thread_1" })]);
    expect(mocks.emit).not.toHaveBeenCalledWith("toast", expect.objectContaining({ tone: "error" }));
    view.unmount();
  });

  /**
   * A host that refuses one row of a batch does not stop the others, and the
   * user is told which ones failed.
   *
   * A silent partial delete is the worst outcome: the rows the host refused are
   * still there, and the list looks unchanged for reasons the reader cannot see.
   * The message names the conversation, because "delete failed" alone does not
   * say which of a batch of ten needs another try.
   */
  it("reports which conversations a host refused to delete, and keeps deleting the rest", async () => {
    const attempted: string[] = [];
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      if (command !== "remote_peer_request")
        return undefined;
      const body = (args as { command?: { threadId?: string } })?.command ?? {};
      attempted.push(body.threadId ?? "");
      if (body.threadId === "thread_bad")
        throw new Error("no such thread");
      return undefined;
    });
    const view = mount(<AppShell />);
    await act(async () => {
      await rail().onDeleteRemoteConversations([
        { desktopId: "desktop_a", id: "sess_bad", key: "desktop_a::sess_bad", lastMessageAt: 1, mode: "chat", pinned: false, streaming: false, threadId: "thread_bad", title: "the doomed one", workspaceId: null },
        { desktopId: "desktop_a", id: "sess_ok", key: "desktop_a::sess_ok", lastMessageAt: 1, mode: "chat", pinned: false, streaming: false, threadId: "thread_ok", title: "the fine one", workspaceId: null },
      ] as never);
    });

    // Both were attempted: one refusal must not abandon the rest of the batch.
    expect(attempted).toEqual(["thread_bad", "thread_ok"]);
    expect(mocks.emit).toHaveBeenCalledWith("toast", expect.objectContaining({
      message: expect.stringContaining("the doomed one"),
      tone: "error",
    }));
    expect(mocks.emit).toHaveBeenCalledWith("toast", expect.objectContaining({
      message: expect.stringContaining("no such thread"),
    }));
    // And the list is re-read either way, so what the host still holds is current.
    expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalled();
    view.unmount();
  });

  it("restores an archived thread onto its section", async () => {
    (mocks.hooks.restoreThread as ReturnType<typeof vi.fn>).mockResolvedValue(thread("t3", { mode: "workspace" }));
    const view = mount(<AppShell />);
    await act(async () => {
      await rail().onRestoreThread(thread("t3"));
    });
    expect(mocks.hooks.restoreThread).toHaveBeenCalledWith("t3");
    expect(mocks.refreshStore).toHaveBeenCalledWith("t3");
    expect(rail().active).toBe("workspace");
    view.unmount();
  });

  it("restores an archived chat thread back onto the chat section", async () => {
    // The sibling test above restores a *workspace* thread; a chat-mode restore
    // takes the other side of `restoredThread.mode === "workspace" ? … : …` and
    // must land on the chat section rather than the workspace one.
    (mocks.hooks.restoreThread as ReturnType<typeof vi.fn>).mockResolvedValue(thread("t4", { mode: "chat" }));
    const view = mount(<AppShell />);
    act(() => rail().onChange("workspace"));
    expect(rail().active).toBe("workspace");

    await act(async () => {
      await rail().onRestoreThread(thread("t4"));
    });
    expect(mocks.hooks.restoreThread).toHaveBeenCalledWith("t4");
    expect(rail().active).toBe("chat");
    view.unmount();
  });

  it("selects a thread, routing workspace threads to the workspace section", () => {
    const view = mount(<AppShell />);
    act(() => rail().onSelectThread(chatThread));
    expect(rail().active).toBe("chat");
    act(() => rail().onSelectThread(workThread));
    expect(rail().active).toBe("workspace");
    view.unmount();
  });

  it("selects a workspace's latest thread, or clears the selection when it is empty", () => {
    const view = mount(<AppShell />);
    const setActiveThreadId = (mocks.store.threadStore as { setActiveThreadId: ReturnType<typeof vi.fn> }).setActiveThreadId;

    act(() => rail().onSelectWorkspace(workWorkspace, [workThread]));
    expect(setActiveThreadId).toHaveBeenLastCalledWith("t2");
    expect(rail().active).toBe("workspace");

    act(() => rail().onSelectWorkspace(workWorkspace, []));
    expect(setActiveThreadId).toHaveBeenLastCalledWith(null);
    view.unmount();
  });

  it("records an approval decision and refreshes", async () => {
    const approval = { id: "a1", threadId: "t1" };
    const view = mount(<AppShell />);
    await act(async () => {
      await (children.agentThread as { onApprovalDecision: (a: unknown, s: string) => Promise<void> })
        .onApprovalDecision(approval, "approved");
    });
    expect(mocks.decideApproval).toHaveBeenCalledWith(approval, "approved");
    expect(mocks.refreshStore).toHaveBeenCalledWith("t1");
    view.unmount();
  });

  it("forks and refreshes onto the forked thread, and refreshes on thread activity", async () => {
    const view = mount(<AppShell />);
    const threadProps = children.agentThread as {
      onForked: (id: string) => void;
      onThreadActivity: () => void;
      onPromptConsumed: (id: string) => void;
      onRetryAgentConnection: () => void;
      onOpenAccount: () => void;
      onOpenModels: () => void;
      onOpenProviders: () => void;
      onChangeApprovalTier: (tier: string) => void;
    };
    act(() => threadProps.onForked("t7"));
    expect(mocks.refreshStore).toHaveBeenCalledWith("t7");
    act(() => threadProps.onThreadActivity());
    expect(mocks.refreshStore).toHaveBeenCalledWith("t1");
    act(() => threadProps.onPromptConsumed("p1"));
    act(() => threadProps.onRetryAgentConnection());
    expect(mocks.hooks.refreshAgentModels).toHaveBeenCalledTimes(1);
    act(() => threadProps.onChangeApprovalTier("manual"));
    expect(mocks.changeSettings).toHaveBeenCalledWith({ approvalTier: "manual" });
    act(() => threadProps.onOpenAccount());
    expect(children.settingsDialog).toMatchObject({ initialTab: "account", open: true });
    act(() => threadProps.onOpenModels());
    expect(children.settingsDialog).toMatchObject({ initialTab: "models" });
    act(() => threadProps.onOpenProviders());
    expect(children.settingsDialog).toMatchObject({ initialTab: "providers" });
    view.unmount();
  });

  it("dismisses the skill intro through the persisted setting", () => {
    const view = mount(<AppShell />);
    act(() => rail().onDismissSkillIntro());
    expect(mocks.changeSettings).toHaveBeenCalledWith({ skillIntroDismissed: true });
    view.unmount();
  });

  it("routes the account recharge and the update entry", async () => {
    const view = mount(<AppShell />);
    await act(async () => {
      rail().onRecharge();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(mocks.hooks.openExternalUrl).toHaveBeenCalledWith("https://future.example/platform/#recharge");

    act(() => rail().onOpenUpdate());
    expect(children.settingsDialog).toMatchObject({ initialTab: "update", open: true });
    view.unmount();
  });

  it("hands a live plan to the account menu and opens the subscription page", async () => {
    mocks.store.futureTokenPlan = {
      active: true,
      planCode: "plus",
      name: "Plus",
      grantedCredits: 8,
      usedCredits: 2.58,
      remainingCredits: 5.42,
      eligibleModels: [],
    };
    const view = mount(<AppShell />);
    expect(rail().futureSubscription).toMatchObject({ active: true, name: "Plus" });

    await act(async () => {
      rail().onOpenSubscription();
      await Promise.resolve();
      await Promise.resolve();
    });
    // The console's "我的订阅" view, where the plan's live quota window lives.
    expect(mocks.hooks.openExternalUrl).toHaveBeenCalledWith("https://future.example/platform/#plan");
    view.unmount();
  });

  it("leaves the account menu without a plan row for a lapsed subscription", async () => {
    mocks.store.futureTokenPlan = {
      active: false,
      name: "Plus",
      grantedCredits: 8,
      usedCredits: 8,
      remainingCredits: 0,
      eligibleModels: [],
    };
    const view = mount(<AppShell />);
    expect(rail().futureSubscription).toBeNull();
    view.unmount();
  });

  it("keeps a signed-in community edition's plan models in the picker", () => {
    // Community edition hides the balance and plan surfaces, but a signed-in
    // account's plan still decides which catalogue models the picker offers
    // (`future-free` is not recommended). Skipping the read here is what made
    // the free model vanish for a subscribed community-edition account.
    (mocks.store.appSettings as Record<string, unknown>).communityEdition = true;
    mocks.store.futureTokenPlan = {
      active: true,
      planCode: "plus",
      name: "Plus",
      grantedCredits: 8,
      usedCredits: 2.58,
      remainingCredits: 5.42,
      eligibleModels: ["future-free"],
    };
    const view = mount(<AppShell />);
    expect(mocks.agentConnectionArgs?.entitledModels).toEqual(["future-free"]);
    view.unmount();
  });

  it("starts the CLI adapter setup conversation with the adapter's prompt", async () => {
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:settings").click());
    const settings = children.settingsDialog as { onStartCliSetup: (adapter: "codex" | "opencode" | "agy") => void };
    await act(async () => {
      settings.onStartCliSetup("opencode");
    });
    expect(mocks.hooks.startNewConversation).toHaveBeenCalledWith(expect.objectContaining({
      content: i18n.t("settings:providers.opencode.setup.autoPrompt"),
      mode: "chat",
      modelId: "future/m1",
      thinkingLevel: "medium",
    }));
    expect((children.settingsDialog as { open: boolean }).open).toBe(false);
    view.unmount();
  });

  it("starts the coach conversation with the composer's current pick", async () => {
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:skill").click());
    await act(async () => {
      await (children.skillsView as { onStartCoachConversation: (c: string) => Promise<void> })
        .onStartCoachConversation("teach me");
    });
    expect(mocks.hooks.startNewConversation).toHaveBeenCalledWith({
      content: "teach me",
      mode: "chat",
      modelId: "future/m1",
      thinkingLevel: "medium",
    });
    view.unmount();
  });

  it("falls back to the agent's default model for the coach conversation when none is picked", async () => {
    // With no model selected, the coach conversation is created against
    // `defaultAgentModelId` rather than sending the empty selection through as
    // if it were a choice. (That constant is "" today, meaning \"let the agent
    // decide\", so the contract asserted here is the *precedence*: an empty
    // selection yields the default, never the empty string as a picked model.)
    resetStore({ selectedModelId: "" });
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:skill").click());
    await act(async () => {
      await (children.skillsView as { onStartCoachConversation: (c: string) => Promise<void> })
        .onStartCoachConversation("teach me");
    });
    const call = (mocks.hooks.startNewConversation as ReturnType<typeof vi.fn>).mock.calls[0]![0] as { modelId?: string };
    expect(call.modelId).toBe(defaultAgentModelId);
    // And the rest of the payload is unaffected by the missing pick.
    expect(call).toMatchObject({ content: "teach me", mode: "chat" });
    view.unmount();
  });

  it("pre-fills the new-chat draft when a skill is tried from the Skills page", () => {
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:skill").click());
    act(() => (children.skillsView as { onTrySkill: (name: string) => void }).onTrySkill("deep-research"));
    expect(mocks.hooks.saveComposerDraft).toHaveBeenCalledWith("new", { text: "/deep-research " });
    expect(view.container.querySelector("[data-child=\"new-conversation\"]")).not.toBeNull();
    view.unmount();
  });

  it("reuses the visible model options for the new-conversation composer", () => {
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:skill").click());
    act(() => (children.skillsView as { onTrySkill: (name: string) => void }).onTrySkill("x"));
    expect(children.newConversation).toMatchObject({
      modelId: "future/m1",
      modelOptions: [{ id: "m1", label: "M1", provider: "future" }],
      thinkingLevel: "medium",
    });
    view.unmount();
  });
});

describe("app shell event bridges", () => {
  it("observes the active agent session and refreshes the store when the cwd moves", async () => {
    const view = mount(<AppShell />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(mocks.invoke).toHaveBeenCalledWith("observe_session", { sessionId: "t1", threadId: "t1" });
    expect(mocks.hooks.markThreadOpened).toHaveBeenCalledWith("t1");

    mocks.refreshStore.mockClear();
    await act(async () => {
      window.dispatchEvent(new Event("future:cwd-changed"));
      await Promise.resolve();
    });
    expect(mocks.refreshStore).toHaveBeenCalled();
    view.unmount();
  });

  it("re-scans skills on startup and again whenever the agent reconnects", async () => {
    const view = mount(<AppShell />);
    await act(async () => {
      await Promise.resolve();
    });
    // Once for the startup scan, once for the connected transition.
    expect((mocks.hooks.refreshSkills as ReturnType<typeof vi.fn>).mock.calls.length).toBeGreaterThanOrEqual(1);
    expect(mocks.hooks.revalidateAgentState).toHaveBeenCalledWith("t1");
    expect(mocks.hooks.installAgentEventListener).toHaveBeenCalledTimes(1);

    // A new thread has no authoritative agent state yet, so its draft cache
    // must not be force-revalidated.
    const revalidate = vi.fn();
    const fresh = thread("t9", { agentSessionId: null as unknown as string });
    mocks.store.threadStore = { ...(mocks.store.threadStore as Record<string, unknown>), activeThread: fresh, activeThreadId: "t9" };
    view.unmount();
    mocks.hooks.revalidateAgentState = revalidate;
    const other = mount(<AppShell />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(revalidate).not.toHaveBeenCalled();
    other.unmount();
  });

  it("keeps a last-used model the platform stopped recommending", () => {
    // The picker offers the platform's recommended set. A model this user was
    // actually on must survive that set changing underneath them — it is kept by
    // being opted in once, so the picker reads "recommended + last used".
    mocks.store.lastUsedModel = "future/legacy";
    mocks.store.modelOptions = [{ id: "legacy", label: "Legacy", provider: "future", recommended: false }];
    const view = mount(<AppShell />);
    expect(mocks.changeSettings).toHaveBeenCalledWith({ enabledModels: ["future/legacy"] });
    view.unmount();
  });

  it("leaves a hidden last-used model hidden", () => {
    // An explicit off is the user's own decision; the migration must not undo it.
    mocks.store.lastUsedModel = "future/legacy";
    mocks.store.modelOptions = [{ id: "legacy", label: "Legacy", provider: "future", recommended: false }];
    mocks.store.appSettings = { ...(mocks.store.appSettings as Record<string, unknown>), hiddenModels: ["future/legacy"] };
    const view = mount(<AppShell />);
    expect(mocks.changeSettings).not.toHaveBeenCalledWith({ enabledModels: ["future/legacy"] });
    view.unmount();
  });

  it("adopts the model the onboarding gate picked", () => {
    mocks.store.lastUsedModel = "future/m1";
    const view = mount(<AppShell />);
    const setSelectedModelId = mocks.hooks.setSelectedModelId as ReturnType<typeof vi.fn>;
    setSelectedModelId.mockClear();
    act(() => bus("future-models-synced")(undefined));
    expect(setSelectedModelId).toHaveBeenCalledWith("future/m1");
    view.unmount();
  });

  it("ignores a last-used model that the catalog no longer offers", () => {
    mocks.store.lastUsedModel = "future/gone";
    const view = mount(<AppShell />);
    const setSelectedModelId = mocks.hooks.setSelectedModelId as ReturnType<typeof vi.fn>;
    setSelectedModelId.mockClear();
    act(() => bus("future-models-synced")(undefined));
    expect(setSelectedModelId).not.toHaveBeenCalled();
    view.unmount();
  });

  it("bridges the backend's catalogue refresh into the frontend invalidation path", () => {
    const view = mount(<AppShell />);
    act(() => tauri("scheduler-future-models")({ synced: true }));
    expect(mocks.emit).toHaveBeenCalledWith("future-models-synced", undefined);
    mocks.emit.mockClear();
    act(() => tauri("scheduler-future-models")({ synced: false }));
    expect(mocks.emit).not.toHaveBeenCalled();
    view.unmount();
  });

  it("refreshes the thread list from the backend's own events", async () => {
    const view = mount(<AppShell />);
    mocks.refreshStore.mockClear();
    await act(async () => {
      tauri("threads-updated")(undefined);
      tauri("remote-activity")(undefined);
      await Promise.resolve();
    });
    expect(mocks.refreshStore).toHaveBeenCalledTimes(2);
    act(() => tauri("skills_changed")(undefined));
    expect(mocks.emit).toHaveBeenCalledWith("skills-changed", undefined);
    act(() => tauri("review-updated")("t1"));
    expect(mocks.emit).toHaveBeenCalledWith("review-updated", { threadId: "t1" });
    view.unmount();
  });

  /**
   * A phone's archive/restore arrives as its own event, not as a thread refresh.
   *
   * The archived shelf holds its own paged streams (`archived`,
   * `workspace-archived:<id>`), which `refreshStore` does not touch. Restoring a
   * workspace on the phone therefore left its heading on this window's shelf with
   * no conversations under it until some local archive action re-read the view —
   * and it must re-read it through `archive-changed`, the event the shelf already
   * listens to, rather than a second path invented for the phone.
   */
  it("re-reads the archived shelf when another client moved it", async () => {
    const view = mount(<AppShell />);
    mocks.emit.mockClear();
    mocks.refreshStore.mockClear();
    act(() => tauri("archive-changed")(undefined));
    expect(mocks.emit).toHaveBeenCalledWith("archive-changed", undefined);
    // The shelf's own signal is not a reason to re-list the live conversations:
    // one event, one reader, and the store's list was not what moved.
    expect(mocks.refreshStore).not.toHaveBeenCalled();
    view.unmount();
  });

  it("opens Settings on the About tab from the macOS menu event", () => {
    const view = mount(<AppShell />);
    act(() => tauri("open-settings")(undefined));
    // … and the menu's own items name a command id, so they run whatever binding it
    // has today: the macOS menu carries no accelerator (see `menu.rs`).
    act(() => tauri("menu-command")("chat.new"));
    expect(view.container.querySelector("[data-child=\"new-conversation\"]")).not.toBeNull();
    // An id this build does not know is ignored instead of guessed at.
    act(() => tauri("menu-command")("vibe.nonsense"));
    expect(view.container.querySelector("[data-child=\"new-conversation\"]")).not.toBeNull();
    expect(children.settingsDialog).toMatchObject({ initialTab: "about", open: true });
    view.unmount();
  });

  it("opens Settings on Providers when the user chose bring-your-own-key", () => {
    mocks.store.hasProviders = { ...(mocks.store.hasProviders as Record<string, unknown>), byokMode: true };
    const view = mount(<AppShell />);
    expect(children.settingsDialog).toMatchObject({ initialTab: "providers", open: true });
    view.unmount();
  });
});

describe("app shell account + remote coordination", () => {
  /**
   * Signing out no longer throws the user off the Remote page.
   *
   * It used to, because the whole page needed the FutureOS account. Only the
   * host* half does — and the client half (the computers this one connects out
   * to) is exactly what a signed-out user may still be looking at. Dropping them
   * back to chat would take away a page that still works.
   */
  it("stays on the Remote page when the account signs out", () => {
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:remote").click());
    expect(rail().active).toBe("remote");

    mocks.store.futureSessionStatus = "signed_out";
    view.rerender(<AppShell />);
    expect(rail().active).toBe("remote");
    view.unmount();
  });

  it("stops the remote bridge when the account is signed out", async () => {
    const view = mount(<AppShell />);
    await act(async () => {
      await Promise.resolve();
    });
    mocks.store.futureSessionStatus = "invalid";
    await act(async () => {
      view.rerender(<AppShell />);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(mocks.stopRemote).toHaveBeenCalled();
    view.unmount();
  });

  it("re-checks the account when remote reports an authorization failure", async () => {
    mocks.remoteStatus = { phase: "failed", reason: "account_authorization" };
    const view = mount(<AppShell />);
    await act(async () => {
      await Promise.resolve();
    });
    expect(mocks.hooks.refreshAuth).toHaveBeenCalled();
    view.unmount();
  });

  it("retries the persisted pairing once a reauthentication succeeds", async () => {
    mocks.remoteStatus = { pairId: "pair-1", phase: "failed", reason: "account_authorization" };
    mocks.store.futureSessionStatus = "checking";
    const view = mount(<AppShell />);

    // Checking → authenticated is the reauthentication signal.
    mocks.store.futureSessionStatus = "authenticated";
    await act(async () => {
      view.rerender(<AppShell />);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(mocks.startRemote).toHaveBeenCalledWith({});
    expect(mocks.hooks.refreshRemote).toHaveBeenCalled();
    view.unmount();
  });

  it("keeps a stale remote failure untouched when no pairing exists to retry", async () => {
    mocks.remoteStatus = { pairId: null, phase: "failed", reason: "account_authorization" };
    mocks.store.futureSessionStatus = "checking";
    const view = mount(<AppShell />);
    mocks.store.futureSessionStatus = "authenticated";
    await act(async () => {
      view.rerender(<AppShell />);
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(mocks.startRemote).not.toHaveBeenCalled();
    view.unmount();
  });

  /**
   * A local conversation's header names this computer only once there is another
   * computer to be on.
   *
   * The header's job is to answer "where am I"; with nothing paired there is one
   * answer and so no question, and a badge reading "本机" on every conversation
   * would be a word that never varies. The word and the glyph are the device
   * selector's own, so the same machine is named the same way in both places.
   */
  it("names this computer in the header only when a host is paired", () => {
    const bare = mount(<AppShell />);
    expect((children.agentThread as { headerMachine?: unknown }).headerMachine).toBeNull();
    bare.unmount();

    mocks.remotePeers = { catalogs: [], peers: [{ desktopId: "desktop_a", name: "Studio iMac" }] };
    const paired = mount(<AppShell />);
    const badge = (children.agentThread as { headerMachine?: { props: { label: string } } }).headerMachine;
    expect(badge?.props.label).toBe("This computer");
    paired.unmount();
  });

  /**
   * A local conversation in a workspace names it in the header, as a remote one
   * already did.
   *
   * The rail says it per heading, but a conversation read in the flat recent
   * list, or in the transcript once the list is out of sight, had nothing left
   * to say which folder it was in — while the same conversation on a paired host
   * carried it. So the shell hands its own header the same badge, from the row
   * the rail groups by: a workspace conversation names its workspace, and a chat
   * conversation names nothing rather than the scratch directory it works in.
   */
  it("names the workspace a local conversation is in, and nothing for a chat", () => {
    // Chat first. The fixture's chat conversation points at the only workspace
    // there is, so a header keyed on the workspace row rather than on the mode
    // would name a folder this conversation is not listed under — chat rows sit
    // in the rail's chat section whatever their scratch directory is called.
    const chat = mount(<AppShell />);
    expect((children.agentThread as { headerWorkspace?: unknown }).headerWorkspace).toBeNull();
    chat.unmount();

    resetStore({
      threadStore: {
        ...(mocks.store.threadStore as Record<string, unknown>),
        activeThread: workThread,
        activeThreadId: "t2",
        activeWorkspace: workWorkspace,
        threads: [chatThread, workThread],
        workspaces: [chatWorkspace, workWorkspace],
      },
    });
    const inWorkspace = mount(<AppShell />);
    const badge = (children.agentThread as { headerWorkspace?: { props: { name: string } } }).headerWorkspace;
    expect(badge?.props.name).toBe("Work");
    inWorkspace.unmount();

    // A workspace the store has stopped listing is not replaced by the fallback:
    // naming somebody else's folder is worse than naming none.
    resetStore({
      threadStore: {
        ...(mocks.store.threadStore as Record<string, unknown>),
        activeThread: workThread,
        activeThreadId: "t2",
        activeWorkspace: chatWorkspace,
        threads: [workThread],
        workspaces: [chatWorkspace],
      },
    });
    const orphaned = mount(<AppShell />);
    expect((children.agentThread as { headerWorkspace?: unknown }).headerWorkspace).toBeNull();
    orphaned.unmount();
  });
});

describe("app shell dialogs wiring", () => {
  it("opens the rename dialog and confirms through the thread-dialog hook", async () => {
    const view = mount(<AppShell />);
    act(() => rail().onRenameThread(chatThread));
    expect(threadDialogFns.openRename).toHaveBeenCalledWith(chatThread);
    act(() => rail().onDeleteThread(chatThread));
    expect(threadDialogFns.openDelete).toHaveBeenCalledWith(chatThread);
    act(() => rail().onBatchDeleteThreads([chatThread]));
    expect(threadDialogFns.openBatchDelete).toHaveBeenCalledWith([chatThread]);
    act(() => rail().onRenameWorkspace(chatWorkspace));
    expect(workspaceDialogFns.openRename).toHaveBeenCalledWith(chatWorkspace);
    act(() => rail().onDeleteWorkspace(chatWorkspace));
    expect(workspaceDialogFns.openDelete).toHaveBeenCalledWith(chatWorkspace);
    view.unmount();
  });

  /**
   * Archiving a workspace has to name it to the refresh.
   *
   * The workspace archive changes only the container: every conversation inside
   * keeps its status, so no listing ever reports that they left, and a plain
   * refresh reads the open one as "open, just off this page" and keeps drawing
   * it under a rail entry that just disappeared (the UI harness caught exactly
   * that with `archive-workspace-with-open-chat`).
   */
  it("names the archived workspace on the refresh that follows it", async () => {
    const view = mount(<AppShell />);
    await act(async () => {
      await rail().onArchiveWorkspace(chatWorkspace);
    });
    expect(mocks.hooks.archiveWorkspace).toHaveBeenCalledWith("w-t1");
    expect(mocks.refreshStore).toHaveBeenCalledWith(undefined, { archivedWorkspaceIds: ["w-t1"] });
    view.unmount();
  });

  it("forwards every dialog confirmation to its hook", async () => {
    const view = mount(<AppShell />);
    const dialogs = children.appShellDialogs as {
      onConfirmBatchDeleteThread: () => void;
      onConfirmDeleteThread: () => void;
      onConfirmRenameThread: () => void;
      onGenerateTitle: () => void;
    };
    await act(async () => {
      dialogs.onConfirmBatchDeleteThread();
      dialogs.onConfirmDeleteThread();
      dialogs.onConfirmRenameThread();
      dialogs.onGenerateTitle();
      await Promise.resolve();
    });
    expect(threadDialogFns.confirmBatchDelete).toHaveBeenCalled();
    expect(threadDialogFns.confirmDelete).toHaveBeenCalled();
    expect(threadDialogFns.confirmRename).toHaveBeenCalled();
    expect(threadDialogFns.generateTitle).toHaveBeenCalled();

    const workspaceDialogs = children.workspaceDialogs as {
      onConfirmDeleteWorkspace: () => void;
      onConfirmRenameWorkspace: () => void;
    };
    await act(async () => {
      workspaceDialogs.onConfirmDeleteWorkspace();
      workspaceDialogs.onConfirmRenameWorkspace();
      await Promise.resolve();
    });
    expect(workspaceDialogFns.confirmDelete).toHaveBeenCalled();
    expect(workspaceDialogFns.confirmRename).toHaveBeenCalled();
    view.unmount();
  });
});

describe("app shell collapsed-panel affordances", () => {
  it("shows the rail only as a hover overlay while collapsed", () => {
    mocks.geometry = { left: false, right: true };
    const view = mount(<AppShell />);
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();
    const edge = view.container.querySelector<HTMLElement>("[aria-hidden=\"true\"]")!;
    expect(edge).not.toBeNull();
    act(() => edge.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    expect(view.container.querySelectorAll("[data-child=\"activity-rail\"]").length).toBe(1);
    view.unmount();
  });

  it("keeps the expanded rail when the window can hold it", () => {
    const view = mount(<AppShell />);
    expect(view.container.querySelector("[aria-hidden=\"true\"]")).toBeNull();
    expect(view.container.querySelector("[role=\"separator\"]")).not.toBeNull();
    view.unmount();
  });

  it("exposes the left resize divider as a coherent ARIA separator", () => {
    // The divider is not only a drag handle: it carries the ARIA separator
    // pattern (role, orientation, value range, focusability), which is what makes
    // it operable without a pointer. The earlier test asserted `min` and `now`
    // individually; what it could not catch is a **broken range** — the classic
    // slider bug where `now` falls outside `[min, max]`. So the invariant is
    // asserted, not just the attributes, plus `aria-valuemax` (which tracks the
    // panel hook's computed ceiling rather than a hard-coded number) and
    // focusability.
    const view = mount(<AppShell />);
    const separator = view.container.querySelector<HTMLElement>("[role=\"separator\"]")!;
    const min = Number(separator.getAttribute("aria-valuemin"));
    const max = Number(separator.getAttribute("aria-valuemax"));
    const now = Number(separator.getAttribute("aria-valuenow"));

    expect([min, max, now].every(Number.isFinite)).toBe(true);
    expect(min).toBeLessThanOrEqual(now);
    expect(now).toBeLessThanOrEqual(max);
    // The ceiling is the hook's computed max for this window (400 in this mock),
    // so a regression to a hard-coded/absent value shows up here.
    expect(max).toBe(400);
    // Focusable, or the arrow-key nudge is unreachable by keyboard.
    expect(separator.tabIndex).toBe(0);
    separator.focus();
    expect(document.activeElement).toBe(separator);
    expect(separator.getAttribute("aria-orientation")).toBe("vertical");
    view.unmount();
  });

  it("collapses the rail from its own toggle and reopens it from the hover edge", () => {
    const leftPanel = mocks.store as Record<string, unknown>;
    void leftPanel;
    const view = mount(<AppShell />);
    const separator = view.container.querySelector<HTMLElement>("[role=\"separator\"]")!;
    expect(separator.getAttribute("aria-valuemin")).toBe("224");
    expect(separator.getAttribute("aria-valuenow")).toBe("288");

    // Keyboard resizing goes through the panel hook's nudge with a signed delta.
    act(() => {
      separator.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowRight" }));
    });
    expect(children.contextPanel).toBeTruthy();
    act(() => {
      separator.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowLeft" }));
    });
    expect(separator.getAttribute("aria-orientation")).toBe("vertical");

    // The rail's own toggle collapses it; the hover edge then reopens the
    // floating preview instead of the inline column.
    act(() => rail().onToggleExpanded());
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();
    const edge = view.container.querySelector<HTMLElement>("[aria-hidden=\"true\"]")!;
    act(() => edge.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    expect(rail().floating).toBe(true);
    // The floating rail keeps the hover alive through its own mouseenter.
    act(() => view.container.querySelector<HTMLElement>("[data-child=\"activity-rail\"]")!.parentElement!.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
    expect(rail().floating).toBe(true);
    view.unmount();
  });

  it("forwards the composer's tier and guide-dismissal edits to the settings write", () => {
    const view = mount(<AppShell />);
    act(() => rail().onNewChat());
    const composer = children.newConversation as {
      onChangeApprovalTier: (tier: string) => void;
      onDismissSkillGuide: () => void;
    };
    act(() => composer.onChangeApprovalTier("sandbox"));
    expect(mocks.changeSettings).toHaveBeenCalledWith({ approvalTier: "sandbox" });
    act(() => composer.onDismissSkillGuide());
    expect(mocks.changeSettings).toHaveBeenCalledWith({ skillGuideDismissed: true });
    view.unmount();
  });

  it("forwards the remote view's refresh callbacks", () => {
    const view = mount(<AppShell />);
    act(() => railButton(view.container, "rail:remote").click());
    const remote = children.remoteHub as {
      onRefreshRemote: () => void;
      onToggleLeftPanel: () => void;
    };
    act(() => remote.onRefreshRemote());
    expect(mocks.hooks.refreshRemote).toHaveBeenCalled();
    // Collapsing removes the rail column entirely, so the collapsed state is
    // observable as its absence rather than through its props.
    act(() => remote.onToggleLeftPanel());
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();
    view.unmount();
  });

  it("forwards the context panel's expand toggle and the settings provider refresh", () => {
    const view = mount(<AppShell />);
    const contextPanel = children.contextPanel as { expanded: boolean; onToggleExpanded: () => void };
    expect(contextPanel.expanded).toBe(false);
    act(() => contextPanel.onToggleExpanded());
    expect((children.contextPanel as { expanded: boolean }).expanded).toBe(true);

    act(() => (children.settingsDialog as { onProvidersChanged: () => void }).onProvidersChanged());
    expect(mocks.hooks.refreshAgentModels).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  describe("the client role's conversation lifecycle", () => {
    /** A conversation as the merged list hands it to the shell. */
    function remoteConversation(overrides: Record<string, unknown> = {}) {
      return {
        desktopId: "desktop_a",
        id: "sess_1",
        key: "desktop_a::sess_1",
        lastMessageAt: 1,
        mode: "chat",
        pinned: false,
        streaming: false,
        threadId: "thread_1",
        title: "Remote conversation",
        workspaceId: null,
        ...overrides,
      } as never;
    }

    const composer = () => children.remoteComposer as {
      onCreated?: (id: string) => void;
      sessionId: string;
      skillRecommendation?: {
        card: { name: string; description: string } | null;
        onEvaluate: (draft: string) => Promise<{ name: string; description: string } | null>;
        onInstall: (card: { name: string; description: string }) => Promise<boolean>;
      };
      streaming: boolean;
    };

    it("opens a remote conversation on the machine that owns it", () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      expect(children.remoteConversationView).not.toBeNull();
      expect(composer().sessionId).toBe("sess_1");
      view.unmount();
    });

    it("tells the remote terminal panel when another device holds the host", () => {
      mocks.remoteTerminalTarget = { desktopId: "desktop_a", sessionId: "sess_1" };
      mocks.store.terminalOpen = true;
      mocks.remotePeers = {
        catalogs: [],
        peers: [{
          agentAvailable: true,
          bridgeInstanceId: "bridge_1",
          connected: true,
          control: "standby",
          desktopId: "desktop_a",
          error: null,
          features: ["terminal_v1"],
          holder: { name: "Hui's phone" },
          icon: "laptop",
          name: "Studio iMac",
          pairId: "pair_1",
          stopped: false,
        }],
      };
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      // The host refuses terminal commands with `superseded` while another
      // device drives it; the panel is given the holder and the way back.
      expect(children.remoteTerminalPanel).toMatchObject({
        desktopId: "desktop_a",
        held: true,
        holderName: "Hui's phone",
        sessionId: "sess_1",
      });
      expect((children.remoteTerminalPanel as { onTakeControl?: unknown }).onTakeControl).toEqual(expect.any(Function));
      view.unmount();
    });

    /**
     * The open conversation is titled from the *host's* catalogue, not from the
     * row the user clicked.
     *
     * Two things make that the right source: a row can be opened from a place
     * that knows only ids (a task run, a notification), where there is no row to
     * carry a title at all; and the host's own title is what the conversation is
     * called on the machine that owns it, so a rename there is what the reader
     * should see here. The row's title is only a fallback for the moment before
     * the catalogue has caught up.
     */
    it("titles an open conversation from the host's catalogue", () => {
      mocks.remotePeers = {
        catalogs: [{
          desktopId: "desktop_a",
          sessions: [{ lastMessageAt: 1, sessionId: "sess_1", title: "Renamed on the host" }],
        }],
        peers: [{ desktopId: "desktop_a", name: "Studio iMac" }],
      };
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation({ title: "a stale row title" })));

      expect((children.remoteConversationView as { title?: string }).title).toBe("Renamed on the host");
      view.unmount();
    });

    /**
     * And it falls back to the session id, not to a blank header.
     *
     * A conversation the catalogue has not caught up with yet is still *open*: a
     * blank title reads as a broken view, while the id says which conversation
     * this is and that the picture is still being read.
     */
    it("falls back to the session id when the catalogue has not caught up", () => {
      mocks.remotePeers = { catalogs: [], peers: [{ desktopId: "desktop_a", name: "Studio iMac" }] };
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      expect((children.remoteConversationView as { title?: string }).title).toBe("sess_1");
      view.unmount();
    });

    /**
     * And it keeps the name it last read when the host stops reporting the row.
     *
     * This is what another paired device taking the machine over does: the host
     * refuses this client's reads and sends it no more snapshots, so every row of
     * that host leaves the catalogue — and the open conversation fell back to its
     * session id, turning the header of a conversation the reader was in the
     * middle of into `sess_1`. The transcript survived because it had already
     * been read; the title had to survive the same way.
     */
    it("keeps the last title when the host stops reporting the row", () => {
      mocks.remotePeers = {
        catalogs: [{
          desktopId: "desktop_a",
          sessions: [{ lastMessageAt: 1, sessionId: "sess_1", title: "Deadlock in the revive pass" }],
        }],
        peers: [{ desktopId: "desktop_a", name: "Studio iMac" }],
      };
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      expect((children.remoteConversationView as { title?: string }).title).toBe("Deadlock in the revive pass");

      // Someone else took the machine: the rows of that host are gone, the
      // conversation is still on screen.
      mocks.remotePeers = {
        catalogs: [],
        peers: [{ control: "standby", desktopId: "desktop_a", holder: { name: "Hui's phone" }, name: "Studio iMac" }],
      };
      view.rerender(<AppShell />);

      expect((children.remoteConversationView as { title?: string }).title).toBe("Deadlock in the revive pass");
      view.unmount();
    });

    /**
     * A catalogue that blinks must not cost the reader their place.
     *
     * Rows can go missing for reasons that say nothing about the host — a store
     * busy serving a page of history, one round trip that timed out — and the
     * same reasoning that keeps a silent host's rows in the rail
     * (`keepUnanswered`) applies to the conversation those rows opened: only a
     * deletion the host confirmed closes it. Anything else that read "no row" as
     * "no conversation" would empty the column under a reader who was reading it.
     */
    it("keeps the conversation open when the catalogue blinks", () => {
      mocks.remotePeers = {
        catalogs: [{
          desktopId: "desktop_a",
          sessions: [{ lastMessageAt: 1, sessionId: "sess_1", title: "Remote conversation" }],
        }],
        peers: [{ desktopId: "desktop_a", name: "Studio iMac" }],
      };
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      // One failed read: the catalogue answers with nothing at all.
      mocks.remotePeers = { catalogs: [], peers: [{ desktopId: "desktop_a", name: "Studio iMac" }] };
      view.rerender(<AppShell />);

      expect(children.remoteConversationView).not.toBeNull();
      expect(composer().sessionId).toBe("sess_1");
      expect((children.remoteConversationView as { title?: string }).title).toBe("Remote conversation");

      // …and the next read puts the rows back without a second open.
      mocks.remotePeers = {
        catalogs: [{
          desktopId: "desktop_a",
          sessions: [{ lastMessageAt: 1, sessionId: "sess_1", title: "Renamed while away" }],
        }],
        peers: [{ desktopId: "desktop_a", name: "Studio iMac" }],
      };
      view.rerender(<AppShell />);
      expect((children.remoteConversationView as { title?: string }).title).toBe("Renamed while away");
      view.unmount();
    });

    /**
     * The machine's own pointer, from inside the conversation it stopped serving.
     *
     * The notice names the device holding it and offers the way back; the act
     * behind that button is the same `takeover` command the device picker sends,
     * followed by a re-read so the conversation's own state lands in this render
     * rather than on the next poll.
     */
    it("takes the machine back from the conversation's own notice", async () => {
      mocks.remotePeers = {
        catalogs: [],
        peers: [{
          connected: true,
          control: "standby",
          desktopId: "desktop_a",
          holder: { name: "Hui's phone" },
          name: "Studio iMac",
        }],
      };
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      const takeOver = (children.remoteConversationView as { onTakeControl?: () => Promise<unknown> }).onTakeControl;
      expect(takeOver).toBeTypeOf("function");
      await act(async () => {
        await takeOver!();
      });

      expect(mocks.invoke).toHaveBeenCalledWith(
        "remote_peer_request",
        expect.objectContaining({
          command: { type: "takeover" },
          desktopId: "desktop_a",
        }),
      );
      // The list is re-read, so the machine's rows (and the title) come back now.
      expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalled();
      view.unmount();
    });

    /**
     * A slow catalogue re-read must not keep the takeover itself pending.
     *
     * The command has already answered and control has moved; waiting on the
     * per-host reads (each retried up to three command timeouts) left the
     * caller's button stuck on its waiting state, and in the picker disabled
     * every other held machine's takeover with it.
     */
    it("settles a takeover once the host answers, even while the re-read is pending", async () => {
      mocks.remotePeers = {
        catalogs: [],
        peers: [{
          connected: true,
          control: "standby",
          desktopId: "desktop_a",
          holder: { name: "Hui's phone" },
          name: "Studio iMac",
        }],
      };
      mocks.hooks.refreshRemotePeers.mockReturnValue(new Promise(() => {}));
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      const takeOver = (children.remoteConversationView as { onTakeControl?: () => Promise<unknown> }).onTakeControl;
      expect(takeOver).toBeTypeOf("function");
      const winner = await Promise.race([
        Promise.resolve(takeOver!()).then(() => "settled"),
        new Promise(resolve => setTimeout(resolve, 100, "stuck")),
      ]);

      expect(winner).toBe("settled");
      expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalled();
      view.unmount();
    });

    /**
     * Opening a conversation costs the phone's commands, and nothing else.
     *
     * Everything a remote conversation needs from the *host* — its newest page,
     * the run in flight, and that run's log — is asked for here, and that is all.
     * What this app used to ask for on the same path belongs to the *machine*: its
     * model catalogue, its own settings and the skills those ask for are read as
     * the connection is established (which is when the phone reads them, and what
     * `warmHostCatalogue` is the peer list calling below), and a second
     * `get_state` for the settings picker was one command more than the phone
     * spends on the same conversation. Every tool call's command was fetched here
     * too — dozens on a real conversation, one round trip each.
     *
     * The three commands asserted are the phone's own three: state, page, log.
     */
    it("reads a remote conversation with the phone's commands, and no others", async () => {
      const types: string[] = [];
      mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
        if (command !== "remote_peer_request")
          return undefined;
        const body = (args as { command?: { type?: string } })?.command ?? {};
        const type = body.type ?? "";
        types.push(type);
        if (type === "get_session_entries_folded") {
          // A lean page: the calls are there, their arguments are not.
          return {
            entries: [
              { id: "u1", kind: "user", role: "user", createdAtMs: 1, blocks: [{ kind: "text", text: "run it" }] },
              { id: "a1", kind: "assistant", role: "assistant", createdAtMs: 2, runId: "run_1", blocks: [{ kind: "tool_call", name: "shell", toolCallId: "call_1" }] },
            ],
            hasMore: false,
            nextOffset: 0,
          };
        }
        if (type === "get_state")
          return { activeRun: { runId: "run_1" }, model: "openai/gpt-5", thinkingLevel: "high" };
        if (type === "get_events_since")
          return { events: [], watermark: 0 };
        if (type === "list_models")
          return { models: [] };
        if (type === "get_desktop_settings")
          return { skillRecommend: false };
        return undefined;
      });

      // What the peer list does as the connection is established: the host's own
      // catalogue is read there, and it is a cache hit for the conversation that
      // then opens.
      warmHostCatalogue("desktop_a");
      await act(async () => {
        for (let i = 0; i < 8; i += 1) await Promise.resolve();
      });
      types.length = 0;

      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      await act(async () => {
        for (let i = 0; i < 8; i += 1) await Promise.resolve();
      });

      expect(types).toEqual(["get_session_entries_folded", "get_state", "get_events_since"]);
      view.unmount();
    });

    /**
     * Deleting a host's conversation from its own row menu closes it.
     *
     * The batch path always did this and the single-row menu did not, so the same
     * delete behaved differently depending on how it was asked for: from the menu
     * the conversation was really gone on the host and its row left the list,
     * while the column went on drawing its history — with nothing on screen
     * saying it was gone, which is exactly how it was reported.
     */
    it("closes the conversation when its own row menu deletes it", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      expect(document.querySelector("[data-child='remote-conversation-view']")).not.toBeNull();

      await act(async () => {
        await rail().onRemoteConversationDeleted(remoteConversation());
      });
      // Asserted on the rendered tree, as elsewhere: the stubs record their props
      // when they render and are never cleared, so a stale record proves nothing.
      expect(document.querySelector("[data-child='remote-conversation-view']")).toBeNull();
      view.unmount();
    });

    /**
     * A delete of some other conversation leaves the open one alone.
     *
     * The row's menu is one row's action: closing whatever the reader happens to
     * be reading because something else was deleted would be its own bug, so the
     * check is by machine and session id rather than by "a remote row went away".
     */
    it("keeps the open conversation when a different one is deleted", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      await act(async () => {
        await rail().onRemoteConversationDeleted(remoteConversation({ id: "sess_2", key: "desktop_a::sess_2" }));
      });
      expect(document.querySelector("[data-child='remote-conversation-view']")).not.toBeNull();
      view.unmount();
    });

    /**
     * Skill recommendation for a remote conversation goes to *that* host.
     *
     * The card installs a skill somewhere, and the budget it spends is a budget
     * on that machine — so every read and write on this path has to name the
     * host, not this app's own recommender. The command asserted below is the
     * paired computer's.
     */
    it("asks that host to recommend a skill for a remote conversation", async () => {
      const types: string[] = [];
      mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
        if (command !== "remote_peer_request")
          return undefined;
        const type = (args as { command?: { type?: string } })?.command?.type ?? "";
        types.push(type);
        if (type === "get_desktop_settings")
          return { skillRecommend: true };
        if (type === "list_available_skills") {
          return {
            skills: [{
              id: "pdf-tools",
              name: "PDF tools",
              description: "Read PDFs",
              latestVersion: "1.0.0",
            }],
          };
        }
        if (type === "list_skills")
          return { skills: [] };
        if (type === "skill_reco_today")
          return { today: { count: 0, skillIds: [], messageHashes: [] } };
        if (type === "suggest_skill")
          return { skill: { name: "pdf-tools", description: "Read PDFs" } };
        return undefined;
      });

      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      await act(async () => {
        for (let i = 0; i < 8; i += 1)
          await Promise.resolve();
      });

      const reco = composer().skillRecommendation!;
      expect(reco).toBeTruthy();
      const card = await act(async () =>
        await reco.onEvaluate("please summarise this long pdf document for me"));

      expect(card).toEqual({ name: "pdf-tools", description: "Read PDFs" });
      // Both the budget and the recommendation were that machine's.
      expect(types).toContain("skill_reco_today");
      expect(types).toContain("suggest_skill");
      view.unmount();
    });

    /**
     * Installing the recommended skill happens on that host, at the version its
     * catalogue publishes — the recommender names a skill, never a version.
     */
    it("installs the recommended skill on that host", async () => {
      const installs: Array<{ skillId: string; version: string }> = [];
      mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
        if (command !== "remote_peer_request")
          return undefined;
        const body = (args as { command?: Record<string, unknown> })?.command ?? {};
        const type = body.type ?? "";
        if (type === "get_desktop_settings")
          return { skillRecommend: true };
        if (type === "list_available_skills") {
          return {
            skills: [{
              id: "pdf-tools",
              name: "PDF tools",
              description: "Read PDFs",
              latestVersion: "1.0.0",
            }],
          };
        }
        if (type === "list_skills")
          return { skills: [] };
        if (type === "skill_reco_today")
          return { today: { count: 0, skillIds: [], messageHashes: [] } };
        if (type === "suggest_skill")
          return { skill: { name: "pdf-tools", description: "Read PDFs" } };
        if (type === "install_skill")
          installs.push({ skillId: String(body.skillId), version: String(body.version) });
        return undefined;
      });

      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      await act(async () => {
        for (let i = 0; i < 8; i += 1)
          await Promise.resolve();
      });

      const reco = composer().skillRecommendation!;
      const card = await act(async () =>
        await reco.onEvaluate("please summarise this long pdf document for me"));
      const installed = await act(async () => await reco.onInstall(card!));

      expect(installed).toBe(true);
      expect(installs).toEqual([{ skillId: "pdf-tools", version: "1.0.0" }]);
      view.unmount();
    });

    /**
     * A skill the host's catalogue publishes no version for cannot be installed
     * from here, and saying so keeps the card up rather than sending a message
     * that names a skill nobody installed.
     */
    it("refuses to install a skill the host publishes no version for", async () => {
      const installs: string[] = [];
      mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
        if (command !== "remote_peer_request")
          return undefined;
        const type = (args as { command?: { type?: string } })?.command?.type ?? "";
        if (type === "get_desktop_settings")
          return { skillRecommend: true };
        // No `latestVersion`: an installable list that names nothing to install.
        if (type === "list_available_skills")
          return { skills: [{ id: "pdf-tools", name: "PDF tools", description: "Read PDFs" }] };
        if (type === "list_skills")
          return { skills: [] };
        if (type === "install_skill")
          installs.push("pdf-tools");
        return undefined;
      });

      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      await act(async () => {
        for (let i = 0; i < 8; i += 1)
          await Promise.resolve();
      });

      const installed = await act(async () =>
        await composer().skillRecommendation!.onInstall({ name: "pdf-tools", description: "d" }));

      expect(installed).toBe(false);
      expect(installs).toEqual([]);
      view.unmount();
    });

    /** A refused install is reported as "not installed", not thrown at the card. */
    it("reports a refused install as not installed", async () => {
      mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
        if (command !== "remote_peer_request")
          return undefined;
        const type = (args as { command?: { type?: string } })?.command?.type ?? "";
        if (type === "get_desktop_settings")
          return { skillRecommend: true };
        if (type === "list_available_skills") {
          return {
            skills: [{
              id: "pdf-tools",
              name: "PDF tools",
              description: "Read PDFs",
              latestVersion: "1.0.0",
            }],
          };
        }
        if (type === "list_skills")
          return { skills: [] };
        if (type === "install_skill")
          throw new Error("skill_not_found");
        return undefined;
      });

      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      await act(async () => {
        for (let i = 0; i < 8; i += 1)
          await Promise.resolve();
      });

      const installed = await act(async () =>
        await composer().skillRecommendation!.onInstall({ name: "pdf-tools", description: "d" }));

      expect(installed).toBe(false);
      view.unmount();
    });

    /**
     * A remote conversation opened by ids — a task run names its conversation
     * that way — lands in the chat column, addressed to the host it belongs to.
     */
    it("opens a remote conversation from the ids a task run gave", () => {
      const view = mount(<AppShell />);
      act(() => rail().onManageDesktops?.());
      const hub = children.remoteHub as {
        onOpenRemoteSession: (desktopId: string, sessionId: string) => void;
      };

      act(() => hub.onOpenRemoteSession("desktop_a", "sess_task"));

      expect(children.remoteConversationView).not.toBeNull();
      expect(composer().sessionId).toBe("sess_task");
      view.unmount();
    });

    /**
     * The two destinations are exclusive, and the remote one is checked first in
     * the column — so opening a conversation of *this* machine has to leave the
     * remote one. Without that, clicking a local row after looking at a remote
     * conversation rendered the remote transcript for a local thread: the row
     * highlighted on one side and the other machine's conversation on the other.
     */
    it("shows a local conversation after a remote one was open", () => {
      const view = mount(<AppShell />);
      act(() => rail().onManageDesktops?.());
      const hub = children.remoteHub as {
        onOpenRemoteSession: (desktopId: string, sessionId: string) => void;
      };
      act(() => hub.onOpenRemoteSession("desktop_a", "sess_remote"));
      expect(children.remoteConversationView).not.toBeNull();

      act(() => rail().onSelectThread(thread("th_local", { agentSessionId: "sess_local" })));

      // Asserted on the rendered tree: the stubs above record their props when
      // they render and are never cleared, so a stale record proves nothing.
      expect(document.querySelector("[data-child='remote-conversation-view']")).toBeNull();
      expect(document.querySelector("[data-child='agent-thread']")).not.toBeNull();
      view.unmount();
    });

    /**
     * And the other way round: opening a remote conversation while a draft is in
     * the column must actually show it, rather than leaving the new-chat screen
     * on top of it.
     */
    it("shows a remote conversation opened while a draft is up", () => {
      const view = mount(<AppShell />);
      act(() => rail().onManageDesktops?.());
      act(() => rail().onNewChat?.());
      expect(document.querySelector("[data-child='new-conversation']")).not.toBeNull();

      act(() => rail().onNewChatOnRemote?.("desktop_a", null));

      // The machine's composer takes the column: the draft is addressed with an
      // empty session id, which is the host's own signal to create one.
      expect(document.querySelector("[data-child='new-conversation']")).toBeNull();
      expect(composer().sessionId).toBe("");

      act(() => composer().onCreated?.("sess_new"));
      expect(composer().sessionId).toBe("sess_new");
      view.unmount();
    });

    /**
     * A draft is addressed with an empty session id — the host's own signal to
     * create the conversation. The shell must *adopt* the ids in the ack, or the
     * next prompt would create a second conversation.
     */
    it("starts a draft on a chosen host and adopts the conversation the host creates", () => {
      const view = mount(<AppShell />);
      act(() => rail().onNewChatOnRemote?.("desktop_a", null));
      expect(composer().sessionId).toBe("");

      act(() => composer().onCreated?.("sess_new"));
      expect(composer().sessionId).toBe("sess_new");
      view.unmount();
    });

    /**
     * The composer must carry the machine the conversation belongs to. A prompt
     * with the wrong `desktopId` is delivered to another host — the failure this
     * whole screen is built to avoid.
     */
    it("points the composer at the machine that owns the conversation", () => {
      mocks.remotePeers = {
        catalogs: [],
        peers: [{ desktopId: "desktop_a", name: "Studio iMac" }],
      };
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      const props = children.remoteComposer as { desktopId: string; peer?: { name?: string } };
      expect(props.desktopId).toBe("desktop_a");
      expect(props.peer?.name).toBe("Studio iMac");
      view.unmount();
    });

    /** A remote row action re-reads the hosts, so the list reflects it. */
    it("re-reads paired hosts when a remote conversation changes", () => {
      const view = mount(<AppShell />);
      act(() => rail().onRemoteConversationsChanged?.());
      expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalledTimes(1);
      view.unmount();
    });

    it("opens the rename dialog for a remote conversation", () => {
      const view = mount(<AppShell />);
      expect(view.container.textContent).not.toContain("Rename conversation");

      act(() => rail().onRenameRemoteConversation?.(remoteConversation()));
      expect(view.container.textContent).toContain("Rename conversation");

      // And it closes again, so the dialog is not stuck on screen.
      act(() => railButton(view.container, "Cancel").click());
      expect(view.container.textContent).not.toContain("Rename conversation");
      view.unmount();
    });

    /**
     * A workspace on another machine is renamed on that machine.
     *
     * The dialog is this app's own rename shell with the remote namespace's words,
     * and saving sends the *host's* command — the local `rename_workspace` would
     * write this machine's store for a workspace it may not even have.
     */
    it("opens the rename dialog for a remote workspace, and renames it on its host", async () => {
      const commands: Array<Record<string, unknown>> = [];
      mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
        if (command === "remote_peer_request")
          commands.push((args as { command?: Record<string, unknown> })?.command ?? {});
        return undefined;
      });
      const view = mount(<AppShell />);
      expect(view.container.textContent).not.toContain("Rename “图表脚本”");

      act(() => rail().onRenameRemoteWorkspace?.({ desktopId: "desktop_a", name: "图表脚本", workspaceId: "ws_9" }));
      expect(view.container.textContent).toContain("Rename “图表脚本”");

      const input = view.container.querySelector("input")!;
      await act(async () => {
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
        setter.call(input, "Renamed there");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => railButton(view.container, "Save").click());
      await act(async () => {
        for (let i = 0; i < 4; i += 1) await Promise.resolve();
      });

      expect(commands).toContainEqual(expect.objectContaining({
        type: "rename_workspace",
        workspaceId: "ws_9",
        name: "Renamed there",
      }));
      // The host's own store is not written by this machine's command.
      expect(mocks.invoke).not.toHaveBeenCalledWith("rename_workspace", expect.anything());
      expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalled();
      expect(view.container.textContent).not.toContain("Rename “图表脚本”");
      view.unmount();
    });

    /**
     * A completed rename re-reads the host, which is the only thing that brings
     * the new title into the list.
     */
    it("re-reads the host after a remote conversation is renamed", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onRenameRemoteConversation?.(remoteConversation()));

      const input = view.container.querySelector("input")!;
      await act(async () => {
        const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
        setter.call(input, "Renamed remotely");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => railButton(view.container, "Save").click());
      await act(async () => {
        for (let i = 0; i < 4; i += 1) await Promise.resolve();
      });

      expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalledTimes(1);
      expect(view.container.textContent).not.toContain("Rename conversation");
      view.unmount();
    });

    /**
     * A fork re-reads the host (the child is a new row in its catalogue) and
     * opens the child from the ids the host chose — never from a guess.
     */
    it("forks a remote conversation at a stored turn and opens the child", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      const conversationView = children.remoteConversationView as {
        onFork: (sourceEntryId: string, forkable: boolean) => void;
      };

      mocks.invoke.mockResolvedValue({ sessionId: "sess_child", threadId: "thread_child" });
      await act(async () => {
        conversationView.onFork("entry_u1", true);
        for (let i = 0; i < 4; i += 1) await Promise.resolve();
      });

      expect(mocks.invoke).toHaveBeenCalledWith("remote_peer_request", expect.objectContaining({
        command: { type: "fork_session", sessionId: "sess_1", sourceEntryId: "entry_u1" },
        desktopId: "desktop_a",
      }));
      expect(mocks.hooks.refreshRemotePeers).toHaveBeenCalled();
      expect(composer().sessionId).toBe("sess_child");
      view.unmount();
    });

    /**
     * A turn the host has not stored cannot be a fork point. Sending its id
     * anyway would come back as the host's "fork source could not be loaded",
     * which describes a bug rather than the situation the user is in.
     */
    it("refuses to fork an unstored turn, and says so instead of sending", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      await act(async () => {
        (children.remoteConversationView as { onFork: (id: string, forkable: boolean) => void })
          .onFork("s_1:r_1:1:7", false);
        for (let i = 0; i < 4; i += 1) await Promise.resolve();
      });

      // Specific to the fork command: opening the conversation also talks to
      // the host (the history read), so a bare "nothing was sent" would be
      // asserting the wrong thing.
      const forkCalls = mocks.invoke.mock.calls.filter(([, args]) =>
        (args as { command?: { type?: string } } | undefined)?.command?.type === "fork_session");
      expect(forkCalls).toEqual([]);
      expect(mocks.emit).toHaveBeenCalledWith("toast", expect.objectContaining({ tone: "error" }));
      view.unmount();
    });

    it("reports a fork the host refused, and keeps the open conversation", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      mocks.invoke.mockRejectedValue(new Error("peer_not_connected"));
      await act(async () => {
        (children.remoteConversationView as { onFork: (id: string, forkable: boolean) => void })
          .onFork("entry_u1", true);
        for (let i = 0; i < 4; i += 1) await Promise.resolve();
      });

      expect(mocks.emit).toHaveBeenCalledWith("toast", expect.objectContaining({ tone: "error" }));
      expect(composer().sessionId).toBe("sess_1");
      view.unmount();
    });

    /**
     * The host's persisted ids have to reach the transcript: it is what decides
     * whether a given reply can be branched from at all.
     */
    it("passes the host's persisted ids through to the transcript", async () => {
      mocks.invoke.mockImplementation(async (_command: string, args?: unknown) => {
        const type = (args as { command?: { type?: string } } | undefined)?.command?.type;
        if (type === "get_session_entries_folded") {
          return {
            entries: [{ id: "entry_u1", kind: "message", role: "user", createdAtMs: 1, blocks: [] }],
            hasMore: false,
            nextOffset: 0,
          };
        }
        return undefined;
      });
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      await act(async () => {
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      const props = children.remoteConversationView as { persistedEntryIds: ReadonlySet<string> };
      expect([...props.persistedEntryIds]).toEqual(["entry_u1"]);
      view.unmount();
    });

    /**
     * Compact is the host's operation, so the shell asks it and then re-reads:
     * the checkpoint a committed compaction produces is content, and waiting for
     * the next open to show it would make the action look like it did nothing.
     */
    it("asks the host to compact and re-reads the transcript", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      mocks.invoke.mockResolvedValue({ accepted: true, operationId: "op_1" });
      await act(async () => {
        (children.remoteComposer as { onCompact: () => void }).onCompact();
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      const commands = mocks.invoke.mock.calls.map(([, args]) =>
        (args as { command?: { type?: string } } | undefined)?.command?.type);
      expect(commands).toContain("compact_context");
      // The re-read is the second history read: one on open, one after the ack.
      expect(commands.filter(type => type === "get_session_entries_folded").length).toBeGreaterThan(1);
      view.unmount();
    });

    it("reports a compaction the host did not accept", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      mocks.invoke.mockResolvedValue({ accepted: false });
      await act(async () => {
        (children.remoteComposer as { onCompact: () => void }).onCompact();
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      expect(mocks.emit).toHaveBeenCalledWith("toast", expect.objectContaining({ tone: "error" }));
      view.unmount();
    });

    /**
     * A draft has no conversation on the host, so there is no context to
     * compact and nothing to address the request with.
     */
    it("does not ask a host to compact a conversation that does not exist yet", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onManageDesktops?.());
      act(() => rail().onNewChatOnRemote?.("desktop_a", null));

      await act(async () => {
        (children.remoteComposer as { onCompact: () => void }).onCompact();
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      const commands = mocks.invoke.mock.calls.map(([, args]) =>
        (args as { command?: { type?: string } } | undefined)?.command?.type);
      expect(commands).not.toContain("compact_context");
      expect(mocks.emit).not.toHaveBeenCalledWith("toast", expect.objectContaining({ tone: "error" }));
      view.unmount();
    });

    /**
     * The files browser belongs to one conversation and lists that session: it
     * is keyed on the open conversation, so switching cannot leave another
     * one's files on screen under the new title.
     */
    it("gives the open remote conversation a files panel, closed by default", () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      // The panel belongs to the conversation on screen, and starts collapsed:
      // the reader opens it, and the collapsed state is the header's own toggle.
      expect(children.filesPanel).toMatchObject({
        desktopId: "desktop_a",
        expanded: false,
        sessionId: "sess_1",
      });

      act(() => (children.filesPanel as { onToggleExpanded: () => void }).onToggleExpanded());
      expect(view.container.querySelector("[data-child='remote-files']")).not.toBeNull();
      expect(children.filesPanel).toMatchObject({ expanded: true });
      // The remote column is the local one's column: the same drag-resized
      // width and the same divider callbacks, so a drag on either keeps one
      // width for both (a fixed 320px column is what this guards against).
      expect(children.filesPanel).toMatchObject({ width: 360 });
      act(() => (children.filesPanel as { onResizeNudge: (deltaPx: number) => void }).onResizeNudge(16));
      expect(mocks.nudgeRightPanel).toHaveBeenCalledWith(16);
      view.unmount();
    });

    /**
     * A narrow window keeps the remote files reachable too: the panel is the
     * same drawer the local one becomes there, rather than disappearing along
     * with the column that cannot fit.
     */
    it("offers the remote files as a drawer in a narrow window", () => {
      // Wide enough for the rail, too narrow for the third column.
      mocks.geometry = { left: true, right: false };
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      expect(children.filesPanel).toMatchObject({ expanded: false, floating: true });
      act(() => (children.filesPanel as { onToggleExpanded: () => void }).onToggleExpanded());
      expect(children.filesPanel).toMatchObject({ expanded: true, floating: true });
      view.unmount();
    });

    /**
     * Starting a chat from a remote workspace heading names that workspace.
     *
     * The workspace belongs to the host, so the request carries its id — the
     * conversation is created *there*, in that folder. A draft started from the
     * machine's own page carries no workspace, which is what the negative half
     * of this asserts.
     */
    it("carries the workspace when a conversation starts in one on a host", () => {
      const view = mount(<AppShell />);
      act(() => rail().onNewChatOnRemote?.("desktop_a", "ws_9"));

      // The conversation is on screen, and its composer is told where to create
      // it. The host resolves the id; this machine never sees a path.
      const composer = children.remoteComposer as { workspaceId?: string | null };
      expect(composer.workspaceId).toBe("ws_9");
      view.unmount();
    });

    /** A draft with no workspace in mind does not invent one. */
    it("sends no workspace for a draft started from the rail", () => {
      const view = mount(<AppShell />);
      act(() => rail().onNewChatOnRemote?.("desktop_a", null));

      expect((children.remoteComposer as { workspaceId?: string | null }).workspaceId).toBeNull();
      view.unmount();
    });

    /**
     * A draft on a host asks the same question as this machine's own composer:
     * a workspace, or a plain conversation.
     *
     * It used to ask nothing: a draft opened in a workspace only when it was
     * started from that workspace's heading, and the new-conversation path made
     * a chat without saying so. The answer is carried to the host as an id (it
     * resolves the folder), and the header names the workspace — a draft has no
     * catalogue row, so that name comes from the same read the menu draws from.
     */
    it("lets a draft choose a workspace on the host, or a plain conversation", async () => {
      mocks.invoke.mockImplementation(async command => command === "remote_peer_workspaces"
        ? { workspaces: [{ id: "ws_1", name: "future-os", path: "/Users/me/code/future-os" }] }
        : undefined);
      const view = mount(<AppShell />);
      act(() => rail().onNewChatOnRemote?.("desktop_a", null));
      await act(async () => {
        for (let i = 0; i < 4; i += 1) await Promise.resolve();
      });

      // A draft starts on a plain conversation, and says so.
      expect(view.container.querySelector("[data-testid='remote-draft-target']")).not.toBeNull();
      expect((children.remoteComposer as { workspaceId?: string | null }).workspaceId).toBeNull();
      expect((children.remoteConversationView as { title?: string }).title).toBe("New conversation");

      // The host's folder is what the menu offers, and choosing it moves the
      // draft — the composer sends the id, the header names the workspace.
      act(() => railButton(view.container, "Workspaces").click());
      act(() => railButton(view.container, "future-os/Users/me/code/future-os").click());
      expect((children.remoteComposer as { workspaceId?: string | null }).workspaceId).toBe("ws_1");
      expect((children.remoteConversationView as { workspaceName?: string | null }).workspaceName)
        .toBe("future-os");

      // And back: the chat control beside it is the other half of the question.
      act(() => railButton(view.container, "Chat").click());
      expect((children.remoteComposer as { workspaceId?: string | null }).workspaceId).toBeNull();
      view.unmount();
    });

    /** A conversation that exists has a place already: there is nothing to ask. */
    it("asks nothing about the place of a conversation that already exists", () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      expect(view.container.querySelector("[data-testid='remote-draft-target']")).toBeNull();
      view.unmount();
    });

    /**
     * The conversation's account book is its own, on the host that spent it.
     *
     * Opened from the transcript's header, and quoting that host's figures: the
     * tokens were spent there, so a dialog that recomputed them here would report
     * a number the host never charged.
     */
    it("opens the conversation's usage from its transcript", () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      expect(view.container.querySelector("[data-child='remote-usage']")).toBeNull();

      act(() => (children.remoteConversationView as { onOpenUsage: () => void }).onOpenUsage());
      expect(view.container.querySelector("[data-child='remote-usage']")).not.toBeNull();
      expect(children.usageDialog).toMatchObject({ desktopId: "desktop_a", sessionId: "sess_1" });

      act(() => (children.usageDialog as { onClose: () => void }).onClose());
      expect(view.container.querySelector("[data-child='remote-usage']")).toBeNull();
      view.unmount();
    });

    /**
     * A draft's composer is told the model and level the picker is showing.
     *
     * The conversation does not exist on the host yet, so there is nothing there
     * to set: the choice has to travel with the first prompt, or the picker would
     * show one model and the host would run another.
     */
    it("hands a draft's model and level to its composer", () => {
      const view = mount(<AppShell />);
      act(() => rail().onManageDesktops?.());
      act(() => rail().onNewChatOnRemote?.("desktop_a", null));

      const composer = children.remoteComposer as { freshModelId?: string | null; freshThinkingLevel?: string | null };
      expect(composer).toHaveProperty("freshModelId");
      expect(composer).toHaveProperty("freshThinkingLevel");
      view.unmount();
    });

    /** A draft has no conversation on the host, so it has no files to browse. */
    it("offers no files panel for a conversation that does not exist yet", () => {
      const view = mount(<AppShell />);
      act(() => rail().onManageDesktops?.());
      act(() => rail().onNewChatOnRemote?.("desktop_a", null));

      // A draft has no session on the host, so there is nothing to list: the
      // panel is not merely empty, it is not rendered at all.
      expect(view.container.querySelector("[data-child='remote-files']")).toBeNull();
      expect(children.filesPanel).toBeNull();
      view.unmount();
    });

    /**
     * A conversation's settings control is given the *open conversation's*
     * settings: a picker wired to another one would change a conversation the
     * user is not looking at.
     */
    it("hands the conversation's model control to its composer", () => {
      const view = mount(<AppShell />);
      expect(children.remoteConversationView).toBeNull();
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      // The composer renders it in its control row, beside the send button it
      // applies to — which is where this app's own model control is. What the
      // shell owns is that the open conversation's composer is given one.
      const props = children.remoteComposer as { controls?: unknown };
      expect(props.controls).toBeDefined();
      expect(props.controls).not.toBeNull();
      view.unmount();
    });

    /** A draft has no conversation on the host, so it has no settings to change. */
    it("offers no settings for a conversation that does not exist yet", () => {
      const view = mount(<AppShell />);
      act(() => rail().onManageDesktops?.());
      act(() => rail().onNewChatOnRemote?.("desktop_a", null));

      expect(children.conversationSettings).toBeNull();
      view.unmount();
    });

    /**
     * A continuation reaches the host that stopped the run, and the transcript
     * is re-read so the resumed turn appears as it did before.
     */
    it("continues a failed remote run on its own host", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      const before = mocks.invoke.mock.calls.length;

      await act(async () => {
        (children.remoteConversationView as { onContinueRun: (runId: string) => void })
          .onContinueRun("run_7");
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      const commands = mocks.invoke.mock.calls.slice(before).map(([, args]) =>
        (args as { command?: { type?: string; runId?: string } } | undefined)?.command);
      expect(commands).toContainEqual(expect.objectContaining({ type: "continue_run", runId: "run_7" }));
      expect(commands.filter(command => command?.type === "get_session_entries_folded").length)
        .toBeGreaterThan(0);
      view.unmount();
    });

    it("reports a continuation the host refused", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));

      mocks.invoke.mockRejectedValue(new Error("Only a failed run can be continued."));
      await act(async () => {
        (children.remoteConversationView as { onContinueRun: (runId: string) => void })
          .onContinueRun("run_7");
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      expect(mocks.emit).toHaveBeenCalledWith("toast", expect.objectContaining({ tone: "error" }));
      view.unmount();
    });

    /**
     * A send re-reads the conversation and nothing else.
     *
     * The host pushes `state.sessions` when a conversation of its own changes,
     * so a per-peer catalogue read here was a transfer nobody was waiting for —
     * on the same link the transcript's refresh needs, immediately after the
     * host accepted the message. `onCreated` still refreshes the peers, which is
     * what brings a brand-new conversation's row into the list.
     */
    it("re-reads the conversation, not the catalogue, when a message is sent", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      mocks.hooks.refreshRemotePeers.mockClear();
      const before = mocks.invoke.mock.calls.length;

      await act(async () => {
        (children.remoteComposer as { onSent: () => void }).onSent();
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      const types = mocks.invoke.mock.calls.slice(before).map(([, args]) =>
        (args as { command?: { type?: string } } | undefined)?.command?.type);
      expect(types).toContain("get_session_entries_folded");
      expect(mocks.hooks.refreshRemotePeers).not.toHaveBeenCalled();
      view.unmount();
    });

    /**
     * The transcript's own callbacks all have to reach the thing that owns the
     * behaviour: a decision to the approvals, the rest to the timeline. A prop
     * wired to the wrong collaborator would look right and do nothing.
     */
    it("routes the transcript's callbacks to the timeline and the approvals", async () => {
      const view = mount(<AppShell />);
      act(() => rail().onOpenRemoteConversation?.(remoteConversation()));
      const conversationView = children.remoteConversationView as {
        onDecideApproval: (approval: unknown, decision: string) => void;
        onLoadOlder: () => void;
        onRetry: () => void;
      };
      const composer = children.remoteComposer as { onSent: () => void };
      const before = mocks.invoke.mock.calls.length;

      await act(async () => {
        conversationView.onRetry();
        conversationView.onLoadOlder();
        conversationView.onDecideApproval({ id: "ap_1", sessionId: "sess_1" }, "allow");
        composer.onSent();
        for (let i = 0; i < 6; i += 1) await Promise.resolve();
      });

      const types = mocks.invoke.mock.calls.slice(before).map(([, args]) =>
        (args as { command?: { type?: string } } | undefined)?.command?.type);
      // The decision goes to the approvals, which build its command.
      expect(types).toContain("approval_decision");
      // And the rest ask the host for the conversation again.
      expect(types.filter(type => type === "get_session_entries_folded").length).toBeGreaterThan(0);
      view.unmount();
    });
  });
});

/**
 * The shell registers the commands that are its own (navigation, panels,
 * settings) and installs the one dispatcher. What each command *does* is covered
 * where it lives; this measures that the wiring exists and points at the right
 * state — a shell that forgot to register `section.tasks` would otherwise pass
 * every other test in this file.
 */
describe("app shell keyboard commands", () => {
  function press(init: KeyboardEventInit) {
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
    });
  }

  beforeEach(() => {
    // A rebinding test would otherwise leak its binding into the next one.
    resetAllCommandBindings();
  });

  it("opens a new conversation on the accelerator", () => {
    const view = mount(<AppShell />);
    press({ ctrlKey: true, key: "n" });
    expect(view.container.querySelector("[data-child=\"new-conversation\"]")).not.toBeNull();
    view.unmount();
  });

  it("leaves fullscreen when the panel closes", async () => {
    // The panel is the only surface that offers fullscreen, so a panel closed while
    // fullscreen used to leave a window with no way back to windowed (Windows draws no
    // title bar in fullscreen). Closing the panel is the state before it was opened.
    mocks.isFullscreen = true;
    const view = mount(<AppShell />);
    press({ ctrlKey: true, shiftKey: true, key: "v" });
    expect(view.container.querySelector("[data-vibe-layer]")).not.toBeNull();
    press({ ctrlKey: true, shiftKey: true, key: "v" });
    expect(view.container.querySelector("[data-vibe-layer]")).toBeNull();
    await act(async () => {
      await Promise.resolve();
    });
    expect(mocks.setFullscreen).toHaveBeenCalledWith(false);
    view.unmount();
  });

  it("switches sections with the number row", () => {
    const view = mount(<AppShell />);
    press({ ctrlKey: true, key: "3" });
    expect(view.container.querySelector("[data-child=\"skills-view\"]")).not.toBeNull();
    press({ ctrlKey: true, key: "2" });
    expect(view.container.querySelector("[data-child=\"skills-view\"]")).toBeNull();
    expect(rail().active).toBe("workspace");
    view.unmount();
  });

  it("toggles the sidebar and the context panel", () => {
    const view = mount(<AppShell />);
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).not.toBeNull();
    press({ ctrlKey: true, key: "d" });
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).toBeNull();
    press({ ctrlKey: true, key: "d" });
    expect(view.container.querySelector("[data-child=\"activity-rail\"]")).not.toBeNull();

    const panelExpanded = () => (children.contextPanel as { expanded: boolean }).expanded;
    expect(panelExpanded()).toBe(false);
    press({ ctrlKey: true, shiftKey: true, key: "b" });
    expect(panelExpanded()).toBe(true);
    view.unmount();
  });

  it("toggles the context panel's drawer from the keyboard in a narrow window", () => {
    // The shortcut must not go quiet where the panel needs it most: in a narrow
    // window it opens the drawer, the same thing the header button does.
    mocks.geometry = { left: false, right: false };
    const view = mount(<AppShell />);
    const panelExpanded = () => (children.contextPanel as { expanded: boolean }).expanded;
    expect(panelExpanded()).toBe(false);
    press({ ctrlKey: true, shiftKey: true, key: "b" });
    expect(panelExpanded()).toBe(true);
    expect((children.contextPanel as { floating?: boolean }).floating).toBe(true);
    view.unmount();
  });

  it("opens the command palette on mod+p, and closes it again", () => {
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    expect(view.container.querySelector("[data-child=\"command-palette\"]")).not.toBeNull();
    expect((children.commandPalette as { open: boolean }).open).toBe(true);

    act(() => (children.commandPalette as { onClose: () => void }).onClose());
    expect(view.container.querySelector("[data-child=\"command-palette\"]")).toBeNull();
    view.unmount();
  });

  it("offers the commands whose handlers are live, and the conversations and workspaces", () => {
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    const props = children.commandPalette as {
      commands: Array<{ id: string; label: string }>;
      targets: Array<{ kind: string; title: string }>;
    };
    // A shell command and a rail command: the rail is mounted, so its row order
    // commands are live too.
    expect(props.commands.map(command => command.id)).toEqual(expect.arrayContaining(["chat.new", "panel.left", "thread.next"]));
    // … while the palette's own two entries are left out: a command palette entry
    // inside the command palette is noise.
    expect(props.commands.map(command => command.id)).not.toContain("palette.open");
    expect(props.commands.map(command => command.id)).not.toContain("shortcuts.help");

    expect(props.targets).toEqual(expect.arrayContaining([
      expect.objectContaining({ kind: "conversation", title: expect.any(String) }),
      expect.objectContaining({ kind: "workspace" }),
    ]));
    view.unmount();
  });

  it("runs a palette row: a conversation here, a host's conversation, a workspace", () => {
    // The palette's rows are the shell's own handlers, not a second copy of them: a
    // conversation row selects that conversation, a host's row opens it on that host,
    // and a workspace row opens the workspace's latest conversation — each through the
    // same path the rail uses.
    // Two conversations in the one workspace, listed oldest first, so the workspace
    // row has to choose: it opens the most recently updated one, not the first in
    // the store's order.
    const newest = { ...chatThread, id: "t0", title: "Newest", updatedAt: 200 } as typeof chatThread;
    mocks.store.threadStore = {
      ...(mocks.store.threadStore as Record<string, unknown>),
      threads: [chatThread, newest],
    };
    mocks.remotePeers = {
      catalogs: [{
        desktopId: "desktop_a",
        sessions: [{ pinned: false, sessionId: "s1", status: "completed", title: "Remote one" }],
      }],
      peers: [{
        agentAvailable: true,
        bridgeInstanceId: "bridge_1",
        connected: true,
        desktopId: "desktop_a",
        error: null,
        features: [],
        icon: "laptop",
        name: "Studio iMac",
        pairId: "pair_1",
        stopped: false,
      }],
    };
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    const targets = (children.commandPalette as {
      targets: Array<{ key: string; kind: string; run: () => void; title: string }>;
    }).targets;
    const row = (key: string) => {
      const found = targets.find(target => target.key === key);
      expect(found, key).toBeDefined();
      return found!;
    };
    const setActiveThreadId = (mocks.store.threadStore as { setActiveThreadId: ReturnType<typeof vi.fn> }).setActiveThreadId;

    act(() => row("local:t1").run());
    expect(setActiveThreadId).toHaveBeenLastCalledWith("t1");

    act(() => row("remote:desktop_a:s1").run());
    // A host's conversation is opened on the host, which also clears this machine's
    // selection: the shell is showing one conversation at a time.
    expect(setActiveThreadId).toHaveBeenLastCalledWith(null);
    expect(rail().active).toBe("chat");

    // The workspace row carries that workspace's own conversations (newest first), so
    // it opens the most recent one rather than an empty centre.
    const workspace = targets.find(target => target.kind === "workspace" && target.key === "workspace:w-t1")!;
    expect(workspace).toBeDefined();
    act(() => workspace.run());
    expect(setActiveThreadId).toHaveBeenLastCalledWith("t0");
    expect(rail().active).toBe("workspace");
    view.unmount();
  });

  it("lists apps in the palette and opens the chosen one in the apps section", async () => {
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: true,
    };
    mocks.store.appsSnapshot = {
      apps: [
        { description: "Live CPU, GPU and memory", hasBackend: true, icon: "gauge", id: "system-monitor", pinned: true, status: "ok", title: "System monitor" },
        { description: "Quotes, macro and a watchlist", hasBackend: true, icon: "chart-line", id: "trade-os", pinned: false, status: "ok", title: "Trade OS" },
      ],
      serverRunning: true,
    };
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    const targets = (children.commandPalette as {
      targets: Array<{ icon?: string; key: string; kind: string; run: () => void; subtitle?: string; title: string }>;
    }).targets;
    const appRow = targets.find(target => target.key === "app:system-monitor");
    expect(appRow).toMatchObject({
      icon: "gauge",
      kind: "app",
      subtitle: "Live CPU, GPU and memory",
      title: "System monitor",
    });

    await act(async () => {
      appRow!.run();
      await Promise.resolve();
    });
    expect(rail().active).toBe("apps");
    await vi.waitFor(() => expect(children.appsView).toBeTruthy());
    expect((children.appsView as { openRequest: { id: string } }).openRequest).toMatchObject({
      id: "system-monitor",
    });
    view.unmount();
  });

  it("creates a new app in the shared apps workspace", async () => {
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: true,
    };
    const appsWorkspace: StoredWorkspace = {
      cleanupStatus: "active",
      createdAt: 1,
      description: "FutureOS 应用",
      id: "ws-apps",
      kind: "user",
      name: "应用",
      path: "/tmp/apps",
      updatedAt: 1,
    };
    mocks.store.threadStore = {
      ...(mocks.store.threadStore as Record<string, unknown>),
      workspaces: [workWorkspace, appsWorkspace],
    };
    // The user was working in another folder; 「创建应用」 must still target
    // the apps workspace instead of inheriting that folder.
    localStorage.setItem("future.newConversationTarget", JSON.stringify({ mode: "workspace", workspaceId: workWorkspace.id }));
    const view = mount(<AppShell />);
    act(() => rail().onChange("apps"));
    await vi.waitFor(() => expect(children.appsView).toBeTruthy());
    act(() => (children.appsView as { onCreateApp: () => void }).onCreateApp());

    expect(children.newConversation).toMatchObject({
      initialMode: "workspace",
      initialWorkspaceId: appsWorkspace.id,
    });
    expect(rail().active).toBe("workspace");
    expect(mocks.hooks.saveComposerDraft).toHaveBeenCalledWith("new", { text: expect.any(String) });
    view.unmount();
  });

  it("leaves the workspace unbound when creating an app without an apps workspace", async () => {
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: true,
    };
    mocks.store.threadStore = {
      ...(mocks.store.threadStore as Record<string, unknown>),
      workspaces: [workWorkspace],
    };
    localStorage.setItem("future.newConversationTarget", JSON.stringify({ mode: "workspace", workspaceId: workWorkspace.id }));
    const view = mount(<AppShell />);
    act(() => rail().onChange("apps"));
    await vi.waitFor(() => expect(children.appsView).toBeTruthy());
    act(() => (children.appsView as { onCreateApp: () => void }).onCreateApp());

    expect(children.newConversation).toMatchObject({
      initialMode: "chat",
      initialWorkspaceId: null,
    });
    expect(rail().active).toBe("chat");
    view.unmount();
  });

  it("continues only the conversation bound to the modified app", async () => {
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: true,
    };
    mocks.store.appsSnapshot = {
      apps: [
        { description: "Alpha", hasBackend: false, icon: "app", id: "alpha", pinned: false, status: "ok", title: "Alpha" },
        { description: "Beta", hasBackend: false, icon: "app", id: "beta", pinned: false, status: "ok", title: "Beta" },
      ],
      serverRunning: true,
    };
    const workspace: StoredWorkspace = {
      cleanupStatus: "active",
      createdAt: 1,
      id: "ws-apps",
      kind: "user",
      name: "应用",
      path: "/tmp/apps",
      updatedAt: 1,
    };
    const threadFor = (appId: string, updatedAt: number) => ({
      appId,
      createdAt: updatedAt,
      id: `t-${appId}`,
      mode: "workspace",
      pinned: false,
      readonly: false,
      status: "active",
      title: appId,
      updatedAt,
      workspaceId: workspace.id,
    }) as StoredThread;
    const alphaThread = threadFor("alpha", 10);
    const betaThread = threadFor("beta", 20);
    mocks.hooks.listThreads = vi.fn(async () => [alphaThread, betaThread]);
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "apps_ensure_workspace")
        return workspace;
      if (command === "apps_thread_context")
        return { entries: 3, threadId: alphaThread.id, tooLong: false };
      return undefined;
    });
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    const targets = (children.commandPalette as {
      targets: Array<{ key: string; run: () => void }>;
    }).targets;
    const appRow = targets.find(target => target.key === "app:alpha")!;
    await act(async () => {
      appRow.run();
      await Promise.resolve();
    });
    await vi.waitFor(() => expect(children.appsView).toBeTruthy());
    const onSendModify = (children.appsView as {
      onSendModify: (appId: string, prompt: string) => Promise<void>;
    }).onSendModify;
    await act(async () => {
      await onSendModify("alpha", "Make the header blue");
      await Promise.resolve();
    });
    // Beta has the newer activity; alpha must still reuse alpha's own conversation.
    expect(mocks.hooks.stagePromptForThread).toHaveBeenCalledWith(alphaThread.id, "Make the header blue", undefined);
    expect(mocks.hooks.startNewConversation).not.toHaveBeenCalled();
    view.unmount();
  });

  it("sends a paired desktop's app modification through that host's app workspace", async () => {
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: true,
    };
    mocks.invoke.mockImplementation(async (command: string, args: unknown) => {
      if (command === "remote_peer_request") {
        const payload = args as { command: { type: string } };
        if (payload.command.type === "prepare_app_modify")
          return { workspace: { id: "ws-remote-apps", name: "应用", path: "/host/apps" }, sessionId: null, threadId: null };
        if (payload.command.type === "prompt")
          return { sessionId: "sess-new", threadId: "thread-new" };
      }
      return undefined;
    });
    const view = mount(<AppShell />);
    act(() => rail().onChange("apps"));
    await vi.waitFor(() => expect(children.appsView).toBeTruthy());
    const onSendRemoteModify = (children.appsView as {
      onSendRemoteModify: (desktopId: string, appId: string, prompt: string) => Promise<void>;
    }).onSendRemoteModify;
    await act(async () => {
      await onSendRemoteModify("desktop_studio", "trade-os", "Make the header blue");
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(mocks.invoke).toHaveBeenCalledWith("remote_peer_request", {
      command: { appId: "trade-os", type: "prepare_app_modify" },
      desktopId: "desktop_studio",
      lane: "list",
    });
    expect(mocks.invoke).toHaveBeenCalledWith("remote_peer_request", {
      command: expect.objectContaining({
        busyPolicy: "enqueue_coalescing",
        message: "Make the header blue",
        mode: "workspace",
        sessionId: "",
        type: "prompt",
        workspaceId: "ws-remote-apps",
      }),
      desktopId: "desktop_studio",
      lane: "new",
    });
    view.unmount();
  });

  it("runs a local app action from the palette and shows its response", async () => {
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: true,
    };
    mocks.store.appsSnapshot = {
      apps: [
        {
          actions: [
            { description: "Read the current summary", id: "summary", method: "GET", path: "/api/summary", title: "Read summary" },
          ],
          description: "Live CPU, GPU and memory",
          hasBackend: true,
          icon: "gauge",
          id: "system-monitor",
          pinned: true,
          status: "ok",
          title: "System monitor",
        },
      ],
      serverRunning: true,
    };
    mocks.invoke.mockImplementation(async (command: string) => {
      if (command === "apps_call_action") {
        return {
          action: { id: "summary", method: "GET", path: "/api/summary", title: "Read summary" },
          app: "system-monitor",
          body: "{\"cpu\":12}",
          ok: true,
          status: 200,
        };
      }
      return undefined;
    });
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    const targets = (children.commandPalette as {
      targets: Array<{ key: string; run: () => void }>;
    }).targets;
    const actionRow = targets.find(target => target.key === "app-action:system-monitor:summary");
    expect(actionRow).toBeDefined();
    await act(async () => {
      actionRow!.run();
      await Promise.resolve();
    });
    await vi.waitFor(() => {
      expect(mocks.invoke).toHaveBeenCalledWith("apps_call_action", {
        actionId: "summary",
        body: undefined,
        id: "system-monitor",
      });
      expect(document.body.textContent).toContain("\"cpu\": 12");
    });
    view.unmount();
  });

  it("runs a paired desktop's app action from the palette and shows its response", async () => {
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: true,
    };
    mocks.store.remoteAppsSnapshots = {
      desktop_studio: {
        apps: [
          {
            actions: [
              { description: "Read the current summary", id: "summary", method: "GET", path: "/api/summary", title: "Read summary" },
            ],
            description: "Live CPU, GPU and memory",
            hasBackend: true,
            icon: "gauge",
            id: "system-monitor",
            pinned: true,
            status: "ok",
            title: "System monitor",
          },
        ],
        serverRunning: true,
      },
    };
    mocks.remotePeers = {
      catalogs: [],
      peers: [{
        agentAvailable: true,
        bridgeInstanceId: "bridge_1",
        connected: true,
        desktopId: "desktop_studio",
        error: null,
        features: ["apps_v1", "apps_edit_v1"],
        icon: "laptop",
        name: "Studio iMac",
        pairId: "pair_1",
        stopped: false,
      }],
    };
    mocks.invoke.mockImplementation(async (command: string, args?: unknown) => {
      const request = args as { command?: { type?: string } } | undefined;
      if (command === "remote_peer_request" && request?.command?.type === "app_action") {
        return {
          action: { id: "summary", method: "GET", path: "/api/summary", title: "Read summary" },
          app: "system-monitor",
          body: "{\"cpu\":12}",
          ok: true,
          status: 200,
        };
      }
      return undefined;
    });
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    const targets = (children.commandPalette as {
      targets: Array<{ key: string; run: () => void }>;
    }).targets;
    const actionRow = targets.find(target => target.key === "remote-app-action:desktop_studio:system-monitor:summary");
    expect(actionRow).toBeDefined();
    await act(async () => {
      actionRow!.run();
      await Promise.resolve();
    });
    await vi.waitFor(() => {
      expect(mocks.invoke).toHaveBeenCalledWith("remote_peer_request", {
        command: {
          appActionBody: "",
          appActionId: "summary",
          appId: "system-monitor",
          type: "app_action",
        },
        desktopId: "desktop_studio",
        lane: "list",
      });
      expect(document.body.textContent).toContain("\"cpu\": 12");
    });
    view.unmount();
  });

  it("lists remote apps in the palette with their source and opens one on its desktop", async () => {
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: true,
    };
    mocks.store.remoteAppsSnapshots = {
      desktop_studio: {
        apps: [
          { description: "Live CPU, GPU and memory", hasBackend: true, icon: "gauge", id: "system-monitor", pinned: true, status: "ok", title: "System monitor" },
          { description: "Quotes, macro and a watchlist", hasBackend: true, icon: "chart-line", id: "trade-os", pinned: false, status: "ok", title: "Trade OS" },
        ],
        serverRunning: true,
      },
    };
    mocks.remotePeers = {
      catalogs: [],
      peers: [{
        agentAvailable: true,
        bridgeInstanceId: "bridge_1",
        connected: true,
        desktopId: "desktop_studio",
        error: null,
        features: ["apps_v1", "apps_edit_v1"],
        icon: "laptop",
        name: "Studio iMac",
        pairId: "pair_1",
        stopped: false,
      }],
    };
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    const targets = (children.commandPalette as {
      targets: Array<{ aliases?: string[]; icon?: string; key: string; kind: string; run: () => void; subtitle?: string; title: string }>;
    }).targets;
    const rows = targets.filter(target => target.kind === "app");
    expect(rows.map(row => row.key)).toEqual([
      "remote-app:desktop_studio:system-monitor",
      "remote-app:desktop_studio:trade-os",
    ]);
    expect(rows[1]).toMatchObject({
      icon: "chart-line",
      kind: "app",
      subtitle: "On Studio iMac · Quotes, macro and a watchlist",
      title: "Trade OS",
    });
    expect(rows[1]!.aliases).toContain("Quotes, macro and a watchlist");
    expect(rows[1]!.aliases).toContain("Studio iMac");

    await act(async () => {
      rows[1]!.run();
      await Promise.resolve();
    });
    expect(rail().active).toBe("apps");
    await vi.waitFor(() => expect(children.appsView).toBeTruthy());
    expect((children.appsView as { openRequest: { desktopId?: string; id: string } }).openRequest).toMatchObject({
      desktopId: "desktop_studio",
      id: "trade-os",
    });
    view.unmount();
  });

  it("leaves out remote apps from offline, unsupported or empty hosts, and when apps are off", () => {
    const app = { description: "Remote only", hasBackend: false, id: "remote-one", pinned: false, status: "ok", title: "Remote one" };
    mocks.store.remoteAppsSnapshots = {
      desktop_empty: { apps: [], serverRunning: true },
      desktop_off: { apps: [app], serverRunning: true },
      desktop_old: { apps: [app], serverRunning: true },
    };
    mocks.remotePeers = {
      catalogs: [],
      peers: [
        { connected: false, desktopId: "desktop_off", features: ["apps_v1"], name: "Offline PC" },
        { connected: true, desktopId: "desktop_old", features: ["apps_edit_v1"], name: "Old PC" },
        { connected: true, desktopId: "desktop_empty", features: ["apps_v1"], name: "Empty PC" },
      ],
    };
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: true,
    };
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    const appTargets = () => (children.commandPalette as { targets: Array<{ kind: string }> }).targets.filter(target => target.kind === "app");
    expect(appTargets()).toEqual([]);
    view.unmount();

    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      appsEnabled: false,
    };
    mocks.remotePeers = {
      catalogs: [],
      peers: [{ connected: true, desktopId: "desktop_empty", features: ["apps_v1"], name: "Empty PC" }],
    };
    mocks.store.remoteAppsSnapshots = {
      desktop_empty: { apps: [app], serverRunning: true },
    };
    const disabled = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    expect(appTargets()).toEqual([]);
    disabled.unmount();
  });

  it("opens the cheat sheet on mod+/, and closes it again", () => {
    const view = mount(<AppShell />);
    press({ code: "Slash", ctrlKey: true, key: "/" });
    expect(view.container.querySelector("[data-child=\"shortcut-cheat-sheet\"]")).not.toBeNull();

    act(() => (children.shortcutCheatSheet as { onClose: () => void }).onClose());
    expect(view.container.querySelector("[data-child=\"shortcut-cheat-sheet\"]")).toBeNull();
    view.unmount();
  });

  it("follows a rebinding of the palette's own key", () => {
    // The palette is an ordinary command: a user who moves it off its default must
    // find it on the new key and nowhere else.
    act(() => setCommandBinding("palette.open", "mod+shift+p"));
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    expect(view.container.querySelector("[data-child=\"command-palette\"]")).toBeNull();

    press({ code: "KeyP", ctrlKey: true, key: "P", shiftKey: true });
    expect(view.container.querySelector("[data-child=\"command-palette\"]")).not.toBeNull();
    view.unmount();
  });

  it("opens settings on its own accelerator", () => {
    const view = mount(<AppShell />);
    press({ ctrlKey: true, code: "Comma", key: "," });
    expect((children.settingsDialog as { open: boolean; initialTab: string }).open).toBe(true);
    // The first page, unchanged: `⌘⇧,` is the one that goes to the shortcuts page.
    expect((children.settingsDialog as { initialTab: string }).initialTab).toBe("appearance");
    view.unmount();
  });

  it("opens settings straight on the shortcuts page on its own accelerator", () => {
    const view = mount(<AppShell />);
    press({ code: "Comma", ctrlKey: true, key: ",", shiftKey: true });
    expect((children.settingsDialog as { open: boolean; initialTab: string }).open).toBe(true);
    expect((children.settingsDialog as { initialTab: string }).initialTab).toBe("shortcuts");
    view.unmount();
  });

  it("reaches the same page from the palette, as an ordinary command", () => {
    // `⌘⇧,` is in the table like every other command, so the palette lists it and
    // runs it through the registry — no second "open settings" path.
    const view = mount(<AppShell />);
    press({ code: "KeyP", ctrlKey: true, key: "p" });
    const offered = (children.commandPalette as { commands: Array<{ id: string; label: string }> }).commands;
    expect(offered).toEqual(expect.arrayContaining([
      expect.objectContaining({ id: "shortcuts.settings", label: "Keyboard shortcut settings" }),
    ]));
    act(() => runCommand("shortcuts.settings"));
    expect((children.settingsDialog as { initialTab: string }).initialTab).toBe("shortcuts");
    view.unmount();
  });

  it("announces the default model only to a profile with no conversations", () => {
    // A fresh install: nothing in the store. A remembered pick stays
    // irrelevant — signing in no longer seeds one, and an older build's seed
    // must not turn a first run into an "upgrade".
    mocks.store.threadStore = {
      ...(mocks.store.threadStore as Record<string, unknown>),
      activeThread: null,
      activeThreadId: null,
      threads: [],
    };
    window.localStorage.setItem("futureos:last-used-model", "future/m1");
    const view = mount(<AppShell />);
    // Whichever surface the shell lands on (a new-chat page or an empty thread),
    // it carries the same one-time message.
    const hint = ((children.newConversation ?? children.agentThread) as { modelPickerHint?: { message: string } } | null)
      ?.modelPickerHint;
    expect(hint?.message).toContain("is selected by default");
    view.unmount();
  });

  it("tells an existing profile that the other models were hidden, not withdrawn", () => {
    // The harness profile already holds a conversation, which is what makes it
    // an upgrade: it must not be told "X is selected by default" as if the
    // account were new, and its own pick stays untouched.
    const view = mount(<AppShell />);
    const hint = (children.agentThread as { modelPickerHint?: { message: string } }).modelPickerHint;
    expect(hint?.message).toContain("The model picker is shorter now");
    expect(hint?.message).not.toContain("is selected by default");
    view.unmount();
  });

  it("does nothing behind the onboarding gate", () => {
    mocks.store.hasProviders = {
      ...(mocks.store.hasProviders as Record<string, unknown>),
      forceOnboarding: true,
      hasAnyProvider: false,
      initPending: true,
      showGate: true,
    };
    const view = mount(<AppShell />);
    expect(view.container.querySelector("[data-child=\"onboarding-gate\"]")).not.toBeNull();
    // No conversation exists to start, so the shell registers nothing: the key is
    // unclaimed rather than answered by a handler with nowhere to put the result.
    expect(hasCommandHandler("chat.new")).toBe(false);
    expect(hasCommandHandler("panel.left")).toBe(false);
    press({ ctrlKey: true, key: "n" });
    expect(view.container.querySelector("[data-child=\"new-conversation\"]")).toBeNull();
    view.unmount();
  });
});

describe("app shell workspace archive prompts", () => {
  it("asks about a workspace's running conversations, then stops them before shelving it", async () => {
    mocks.hooks.listActiveThreads = vi.fn(async () => [workThread, chatThread]);
    const view = mount(<AppShell />);

    await act(async () => {
      await rail().onArchiveWorkspace(workWorkspace);
    });
    interface WorkspacePrompt { archiveWorkspaceDialog: { error: string | null; running: StoredThread[]; submitting: boolean } | null; onConfirmArchiveWorkspace: () => void }
    const asked = () => children.appShellDialogs as WorkspacePrompt;
    expect(asked().archiveWorkspaceDialog?.running.map(item => item.id), "only the workspace's own run is named").toEqual(["t2"]);
    expect(mocks.hooks.archiveWorkspace, "nothing is shelved before the answer").not.toHaveBeenCalled();

    await act(async () => {
      asked().onConfirmArchiveWorkspace();
      await Promise.resolve();
    });
    expect(mocks.hooks.stopThreads).toHaveBeenCalledWith(["t2"]);
    expect(mocks.hooks.archiveWorkspace).toHaveBeenCalledWith("w-t2");
    expect(mocks.refreshStore, "the archive names its workspace on the refresh").toHaveBeenCalledWith(undefined, { archivedWorkspaceIds: ["w-t2"] });
    expect(asked().archiveWorkspaceDialog, "the prompt closes once the archive lands").toBeNull();
    view.unmount();
  });

  it("keeps a workspace prompt up, with the reason, when stopping its runs fails", async () => {
    mocks.hooks.listActiveThreads = vi.fn(async () => [workThread]);
    mocks.hooks.stopThreads = vi.fn(async () => {
      throw new Error("host refused");
    });
    const view = mount(<AppShell />);

    await act(async () => {
      await rail().onArchiveWorkspace(workWorkspace);
    });
    const asked = () => children.appShellDialogs as { archiveWorkspaceDialog: { error: string | null; submitting: boolean } | null; onConfirmArchiveWorkspace: () => void };
    await act(async () => {
      asked().onConfirmArchiveWorkspace();
      await Promise.resolve();
    });

    expect(asked().archiveWorkspaceDialog?.error, "the prompt says why it is still up").toBe("host refused");
    expect(asked().archiveWorkspaceDialog?.submitting, "a failed stop re-enables the control").toBe(false);
    expect(mocks.hooks.archiveWorkspace, "a workspace whose runs did not stop is not shelved").not.toHaveBeenCalled();
    view.unmount();
  });

  it("shelves a workspace directly when nothing in it is running", async () => {
    mocks.hooks.listActiveThreads = vi.fn(async () => [chatThread]);
    const view = mount(<AppShell />);

    await act(async () => {
      await rail().onArchiveWorkspace(workWorkspace);
    });

    expect((children.appShellDialogs as { archiveWorkspaceDialog: unknown }).archiveWorkspaceDialog, "no runs, no prompt").toBeNull();
    expect(mocks.hooks.archiveWorkspace).toHaveBeenCalledWith("w-t2");
    view.unmount();
  });
});

describe("app shell restore and shelf actions", () => {
  it("refuses nothing when a workspace restore succeeds, and says so when it does not", async () => {
    const view = mount(<AppShell />);
    await act(async () => {
      await rail().onRestoreWorkspace!(workWorkspace);
    });
    expect(mocks.hooks.restoreWorkspace).toHaveBeenCalledWith("w-t2");
    expect(mocks.emit).toHaveBeenCalledWith("archive-changed", undefined);
    expect(mocks.refreshStore).toHaveBeenCalled();

    mocks.hooks.restoreWorkspace = vi.fn(async () => {
      throw new Error("not shelved");
    });
    mocks.emit.mockClear();
    await act(async () => {
      await rail().onRestoreWorkspace!(workWorkspace);
    });
    expect(mocks.emit, "a refused restore is reported, not swallowed").toHaveBeenCalledWith("toast", { message: "not shelved", tone: "error" });
    view.unmount();
  });

  it("restores a batch member by member and reports only the failures", async () => {
    mocks.hooks.restoreThread = vi.fn(async (threadId: string) => {
      if (threadId === "t4")
        throw new Error("forbidden");
      return chatThread;
    });
    mocks.emit.mockClear();
    const view = mount(<AppShell />);

    await act(async () => {
      await rail().onBatchRestoreThreads!([chatThread, thread("t4", { title: "Fourth" })]);
      await Promise.resolve();
    });

    expect(mocks.hooks.restoreThread, "every selected conversation is restored from its own tree").toHaveBeenCalledTimes(2);
    expect(mocks.hooks.restoreThread).toHaveBeenNthCalledWith(1, "t1");
    expect(mocks.hooks.restoreThread).toHaveBeenNthCalledWith(2, "t4");
    expect(mocks.refreshStore, "one re-read for the whole batch").toHaveBeenCalledTimes(1);
    expect(mocks.emit).toHaveBeenCalledWith("toast", { message: "Fourth: forbidden", tone: "error" });
    view.unmount();
  });

  it("opens a shelved conversation in the section that owns it", async () => {
    const view = mount(<AppShell />);

    act(() => rail().onOpenArchivedThread!(workThread));
    expect(
      (mocks.store.threadStore as { selectThread: unknown }).selectThread,
      "the shelved conversation becomes the open one",
    ).toHaveBeenCalledWith(workThread);
    expect(rail().active, "a workspace conversation opens the workspace section").toBe("workspace");

    act(() => rail().onOpenArchivedThread!(chatThread));
    expect(rail().active, "a chat conversation opens the chat section").toBe("chat");
    view.unmount();
  });

  it("deletes a workspace from the shelf's own list, naming where the click came from", async () => {
    const view = mount(<AppShell />);
    act(() => rail().onDeleteArchivedWorkspace!(workWorkspace));
    expect(workspaceDialogFns.openDelete).toHaveBeenCalledWith(workWorkspace, "archived");
    view.unmount();
  });
});

describe("app shell archive follow-ups", () => {
  it("confirms a conversation archive and a batch archive from the dialogs", async () => {
    const view = mount(<AppShell />);
    const dialogs = () => children.appShellDialogs as { onConfirmArchiveThread: () => void; onConfirmBatchArchive: () => void };

    await act(async () => {
      dialogs().onConfirmArchiveThread();
      await Promise.resolve();
    });
    expect(
      (mocks.store.threadDialogs as { confirmArchive: unknown }).confirmArchive,
      "the shell's own confirm is what the dialog runs",
    ).toHaveBeenCalled();

    await act(async () => {
      dialogs().onConfirmBatchArchive();
      await Promise.resolve();
    });
    expect((mocks.store.threadDialogs as { confirmBatchArchive: unknown }).confirmBatchArchive).toHaveBeenCalled();
    view.unmount();
  });

  it("opens the storage tab of settings from an archive prompt", () => {
    const view = mount(<AppShell />);
    act(() => (children.appShellDialogs as { onOpenArchiveSettings: () => void }).onOpenArchiveSettings());
    expect(children.settingsDialog, "the archive's settings are the storage tab, not the page's first tab").toMatchObject({ initialTab: "storage", open: true });
    view.unmount();
  });

  it("says an archive happened when the background sweep reports one", () => {
    const view = mount(<AppShell />);
    mocks.emit.mockClear();
    act(() => tauri("auto-archive-completed")({ cleanupEnabled: false, count: 2, idleDays: 30 }));
    expect(mocks.emit).toHaveBeenCalledWith("archive-changed", undefined);
    expect(mocks.emit).toHaveBeenCalledWith("toast", expect.objectContaining({ tone: "info" }));
    view.unmount();
  });

  it("clears the run-log notice once when the archive applies the cleanup", async () => {
    mocks.store.appSettings = {
      ...(mocks.store.appSettings as Record<string, unknown>),
      archiveGuideSeen: true,
      archiveRunLogCleanup: true,
      archiveRunLogNoticeSeen: false,
    };
    const view = mount(<AppShell />);

    await act(async () => {
      await rail().onArchiveWorkspace(workWorkspace);
    });
    const prompt = () => children.appShellDialogs as { archiveWorkspaceDialog: { cleanupNotice: boolean } | null; onConfirmArchiveWorkspace: () => void };
    expect(prompt().archiveWorkspaceDialog?.cleanupNotice, "the first archive explains the cleanup").toBe(true);

    mocks.changeSettings.mockClear();
    await act(async () => {
      prompt().onConfirmArchiveWorkspace();
      await Promise.resolve();
    });
    expect(mocks.changeSettings).toHaveBeenCalledWith({ archiveRunLogNoticeSeen: true });
    expect(mocks.changeSettings, "a guide already seen is not marked again").not.toHaveBeenCalledWith({ archiveGuideSeen: true });
    view.unmount();
  });

  it("reports a workspace archive the backend refused", async () => {
    mocks.hooks.archiveWorkspace = vi.fn(async () => {
      throw new Error("still running");
    });
    mocks.emit.mockClear();
    const view = mount(<AppShell />);

    await act(async () => {
      await rail().onArchiveWorkspace(workWorkspace);
    });

    expect(mocks.emit).toHaveBeenCalledWith("toast", { message: "still running", tone: "error" });
    expect(mocks.refreshStore, "a refused archive does not re-read the list").not.toHaveBeenCalledWith(undefined, { archivedWorkspaceIds: ["w-t2"] });
    view.unmount();
  });

  it("dismisses and accepts the archive guide from the rail", () => {
    const view = mount(<AppShell />);
    const guide = () => rail().archiveGuide!;
    expect(guide().visible, "the guide is not offered before anything was archived").toBe(false);

    act(() => rail().onShowArchiveGuide!());
    expect(guide().visible, "the shell can raise the guide on request").toBe(true);

    act(() => guide().onDismiss());
    expect(guide().visible, "dismissing accepts it once").toBe(false);

    act(() => rail().onShowArchiveGuide!());
    act(() => rail().onChange("remote"));
    act(() => guide().onView());
    expect(guide().visible, "accepting closes it too").toBe(false);
    expect(rail().active, "the guide's own call to action lands on the conversation list").toBe("chat");
    view.unmount();
  });
});

/**
 * "There is no model to send with" is a choice, and the shell owns it.
 *
 * The dialog is where an install with no account and no provider is told what
 * to do, so the wiring that raises it — the transcript's own answer, not a
 * disabled send button — and the three routes out of it are the shell's.
 */
describe("the shell's no-model dialog", () => {
  it("opens from the transcript's answer and routes every row out of it", () => {
    const view = mount(<AppShell />);
    const dialog = () => view.container.querySelector("[role=dialog]");
    expect(dialog(), "nothing to answer before a send is attempted").toBeNull();

    // The transcript is the one that learns a send has no model behind it.
    act(() => (children.agentThread as { onNeedsModel: () => void }).onNeedsModel());
    expect(dialog(), "the answer is a choice, not a held button").not.toBeNull();

    act(() => railButton(view.container, i18n.t("common:cancel")).click());
    expect(dialog(), "cancelling leaves the transaction where it was").toBeNull();

    // The recommended row takes the reader to the model list it needs.
    act(() => (children.agentThread as { onNeedsModel: () => void }).onNeedsModel());
    act(() => railButton(view.container, i18n.t("agent:modelSetup.openModels")).click());
    expect(children.settingsDialog).toMatchObject({ initialTab: "models", open: true });
    expect(dialog(), "the dialog stands down once settings has the question").toBeNull();

    // …and the other row takes them to their own provider keys.
    act(() => (children.agentThread as { onNeedsModel: () => void }).onNeedsModel());
    act(() => railButton(view.container, i18n.t("agent:modelSetup.configureOwn")).click());
    expect(children.settingsDialog).toMatchObject({ initialTab: "providers", open: true });
    view.unmount();
  });

  it("reopens the onboarding gate to sign in, from the dialog and the composer", () => {
    const view = mount(<AppShell />);
    act(() => (children.agentThread as { onNeedsModel: () => void }).onNeedsModel());
    // Signing in is the account flow's own door: the gate is what holds it.
    act(() => (children.agentThread as { onSignIn: () => void }).onSignIn());
    expect(mocks.emit).toHaveBeenCalledWith("show-onboarding", undefined);
    expect(view.container.querySelector("[role=dialog]"), "the question is answered elsewhere").toBeNull();
    view.unmount();
  });

  it("raises the same dialog from the new-conversation composer", () => {
    const view = mount(<AppShell />);
    // The rail's own "new conversation" is what puts the composer on screen.
    act(() => rail().onNewChat());
    const composer = children.newConversation as { onNeedsModel: () => void } | null;
    expect(composer, "the composer is on screen").not.toBeNull();
    act(() => composer!.onNeedsModel());
    expect(view.container.querySelector("[role=dialog]")).not.toBeNull();
    view.unmount();
  });
});
