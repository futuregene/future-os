import type { MessageAttachment } from "@future-os/thread-projection";
import type { ChoiceAnswer, ChoiceCardQuestion } from "../../features/agent/composer/choiceAnswer";
import type { ApprovalChipTier } from "../../features/agent/composer/ComposerControls";
import type { PendingAppAction } from "../../features/apps/AppActionConfirmDialog";
import type { AppActionCallResult, AppActionSummary } from "../../features/apps/appsClient";
import type { PaletteCommand, PaletteTarget } from "../../features/palette/paletteItems";
import type { DeviceFilter, MergedConversation, RemoteWorkspaceTarget } from "../../features/remote-peer/mergeConversations";
import type { RemoteComposerHandle } from "../../features/remote-peer/RemoteComposer";
import type { RemoteIdentityMemory } from "../../features/remote-peer/remoteConversationIdentity";
import type { RemotePeer, RemoteWorkspaceRow } from "../../features/remote-peer/remotePeerClient";
import type { SettingsTab } from "../../features/settings/SettingsDialog";
import type { CliAdapter } from "../../features/settings/useCliAdapter";
import type { VibeThreadViewProps } from "../../features/vibe/VibeStage";
import type { FutureAuthState, ProvidersView } from "../../integrations/agent/providers";
import type { ApprovalTier } from "../../integrations/storage/appSettings";
import type { StoredApprovalRequest, StoredThread, StoredWorkspace } from "../../integrations/storage/threadStore";
import type { ActivitySection } from "./ActivityRail";
import type { ArchiveWorkspaceDialogState } from "./AppShellDialogs";
import type { ContextTab } from "./ContextPanel";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AgentThread } from "../../features/agent/AgentThread";
import { saveComposerDraft } from "../../features/agent/composerDraft";
import { OpenTaskContext } from "../../features/agent/messages/taskEnvelope";
import { NewConversation } from "../../features/agent/NewConversation";
import { activeRunThreadIds, stoppingThreadIds, streamingThreadIds } from "../../features/agent/rendererRecycle";
import { sessionMentionOptions } from "../../features/agent/sessionMention";
import { useRendererRecycle } from "../../features/agent/useRendererRecycle";
import { useSkillRecommendation } from "../../features/agent/useSkillRecommendation";
import { actionNeedsConfirmation } from "../../features/apps/appActionConfirm";
import { AppActionConfirmDialog } from "../../features/apps/AppActionConfirmDialog";
import { AppActionResultDialog } from "../../features/apps/AppActionResultDialog";
import { appThreadContext, callAppAction, ensureAppWorkspace, warmApps } from "../../features/apps/appsClient";
import { sendRemoteAppModify } from "../../features/apps/remoteAppModify";
import { useApps } from "../../features/apps/useApps";
import { useAppsSetup } from "../../features/apps/useAppsSetup";
import { useRemoteApps } from "../../features/apps/useRemoteApps";
import { COMMANDS, isCommandId } from "../../features/keyboard/catalog";
import { runCommand, useCommand } from "../../features/keyboard/commands";
import { useShortcutDispatcher } from "../../features/keyboard/useDispatcher";
import { ChoiceCardsProvider } from "../../features/markdown/ChoiceCardsContext";
import { CommandPalette } from "../../features/palette/CommandPalette";
import { ShortcutCheatSheet } from "../../features/palette/ShortcutCheatSheet";
import { DeviceChoiceDialog } from "../../features/remote-peer/DeviceChoiceDialog";
import { PeerIconGlyph } from "../../features/remote-peer/PeerIconGlyph";
import { peerBadgeText } from "../../features/remote-peer/peerIcons";
import { peerDrivable, peerHolderName, peerStatus } from "../../features/remote-peer/peerStatus";
import { RemoteComposer } from "../../features/remote-peer/RemoteComposer";
import { saveRemoteComposerDraft } from "../../features/remote-peer/remoteComposerDraft";
import { rememberRemoteIdentities, remoteConversationIdentity } from "../../features/remote-peer/remoteConversationIdentity";
import { RemoteConversationSettings } from "../../features/remote-peer/RemoteConversationSettings";
import { RemoteConversationView } from "../../features/remote-peer/RemoteConversationView";
import { RemoteDraftTargetChooser } from "../../features/remote-peer/RemoteDraftTargetChooser";
import { RemoteFilesPanel } from "../../features/remote-peer/RemoteFilesPanel";
import { callRemoteAppAction, compactRemoteConversation, deleteRemoteConversation, dismissRemoteChoice, forkRemoteConversation, installRemoteSkill, pinRemoteConversation, takeoverRemotePeer } from "../../features/remote-peer/remotePeerClient";
import { sendRemoteContinuation } from "../../features/remote-peer/remotePromptOutbox";
import { RemoteRenameDialog } from "../../features/remote-peer/RemoteRenameDialog";
import { remoteSkillRecoSource } from "../../features/remote-peer/remoteSkillRecoSource";
import { RemoteUsageDialog } from "../../features/remote-peer/RemoteUsageDialog";
import { RemoteWorkspaceCreateDialog } from "../../features/remote-peer/RemoteWorkspaceCreateDialog";
import { RemoteWorkspaceRenameDialog } from "../../features/remote-peer/RemoteWorkspaceRenameDialog";
import { useRemoteApprovals } from "../../features/remote-peer/useRemoteApprovals";
import { useRemoteChoiceCards } from "../../features/remote-peer/useRemoteChoiceCards";
import { useRemoteConversationSettings } from "../../features/remote-peer/useRemoteConversationSettings";
import { useRemoteSkillCatalog } from "../../features/remote-peer/useRemoteSkillCatalog";
import { useRemoteSkillRecommend } from "../../features/remote-peer/useRemoteSkillRecommend";
import { useRemoteTimeline } from "../../features/remote-peer/useRemoteTimeline";
import { useRemoteWorkspaceRows } from "../../features/remote-peer/useRemoteWorkspaces";
import { WorkspaceDeviceDialog } from "../../features/remote-peer/WorkspaceDeviceDialog";
import { startRemote, stopRemote } from "../../features/remote/remoteClient";
import { remoteTerminalUnsupported, terminalScope } from "../../features/terminal/panelTarget";
import { RemoteTerminalPanel, TerminalPanel } from "../../features/terminal/TerminalPanel";
import { TerminalToggleButton } from "../../features/terminal/TerminalToggleButton";
import { useTerminalPanel } from "../../features/terminal/useTerminalPanel";
import { exitNativeFullscreen } from "../../features/vibe/fullscreen";
import { VibeStage } from "../../features/vibe/VibeStage";
import { applyThreadApprovalTier, callableModelOptions, defaultAgentModelId, defaultModelOption, modelKey, modelOption, modelThinkingLevel, readLastUsedModel, resolveInitialModelId } from "../../integrations/agent/agentClient";
import { installAgentEventListener, revalidateAgentState } from "../../integrations/agent/agentStateCache";
import { getFutureEnvironment } from "../../integrations/agent/providers";
import { refreshSkills } from "../../integrations/skills/skillsClient";
import { isApprovalTier } from "../../integrations/storage/appSettings";
import { openExternalUrl } from "../../integrations/storage/files";
import {
  archiveWorkspace,
  createWorkspace,
  listActiveThreads,
  listThreads,
  markThreadOpened,
  pinThread,
  pinWorkspace,
  restoreThreadTree,
  restoreWorkspace,
  setForegroundThread,
  stopThreads,
} from "../../integrations/storage/threadStore";
import { invokeCommand } from "../../integrations/tauri/invoke";
import { errorMessage } from "../../lib/errors";
import { emitFutureEvent, onFutureEvent } from "../../lib/futureEvents";
import { isMacOS } from "../../lib/platform";
import { reportUpgradePromptClicked, reportUpgradeTarget } from "../../lib/telemetry";
import { useTauriEvent } from "../../lib/useTauriEvent";
import { ToastHost } from "../ui/ToastHost";
import { ActivityRail } from "./ActivityRail";
import { AgentStatusGate } from "./AgentStatusGate";
import { AppShellDialogs } from "./AppShellDialogs";
import { AppStartupGate } from "./AppStartupGate";
import { ContextPanel } from "./ContextPanel";
import {
  defaultNewConversationTarget,
  readNewConversationTarget,
} from "./hooks/newConversationTarget";
import { canShowLeftPanel, canShowRightPanel, MIN_CENTER_PANEL_WIDTH, MIN_LEFT_PANEL_WIDTH } from "./hooks/panelGeometry";
import { useAgentConnection } from "./hooks/useAgentConnection";
import { useAgentDoneBell } from "./hooks/useAgentDoneBell";
import { useAgentStatus } from "./hooks/useAgentStatus";
import { useApprovals } from "./hooks/useApprovals";
import { useAppSettings } from "./hooks/useAppSettings";
import { useAppStartup } from "./hooks/useAppStartup";
import { useAutoUpgradeSkills } from "./hooks/useAutoUpgradeSkills";
import { useCouncilStartup, useCouncilVisit } from "./hooks/useCouncilVisit";
import { useFutureAccount } from "./hooks/useFutureAccount";
import { useFutureSubscription } from "./hooks/useFutureSubscription";
import { useHasProviders } from "./hooks/useHasProviders";
import { useLeftPanelWidth } from "./hooks/useLeftPanelWidth";
import { useModelSelection } from "./hooks/useModelSelection";
import { useNewConversation } from "./hooks/useNewConversation";
import { useRemoteDoneBell } from "./hooks/useRemoteDoneBell";
import { useRemotePeers } from "./hooks/useRemotePeers";
import { useRemoteStatus } from "./hooks/useRemoteStatus";
import { useRightPanelWidth } from "./hooks/useRightPanelWidth";
import { useThreadDialogs } from "./hooks/useThreadDialogs";
import { useThreadStore } from "./hooks/useThreadStore";
import { useUnreadThreads } from "./hooks/useUnreadThreads";
import { useUpdateChecker } from "./hooks/useUpdateChecker";
import { useWindowWidth } from "./hooks/useWindowWidth";
import { useWorkspaceDialogs } from "./hooks/useWorkspaceDialogs";
import { MachineBadge } from "./MachineBadge";
import { ModelSetupDialog } from "./ModelSetupDialog";
import { OnboardingGate } from "./OnboardingGate";
import { WorkspaceBadge } from "./WorkspaceBadge";
import { WorkspaceDialogs } from "./WorkspaceDialogs";

export type { AgentConnectionState } from "./hooks/useAgentConnection";

/**
 * Views the app never opens *on* — the shell starts in a conversation — load as
 * their own chunks, on first visit. Each is fetched from disk when the rail (or
 * the settings button) asks for it, so a feature's growth no longer adds to the
 * entry chunk every launch has to parse. The entry chunk had reached 2.06 MB
 * with these inlined; the chat, the rail and the composer stay eager because
 * they are on screen before the first frame can be drawn.
 */
const SkillsView = lazy(async () => ({ default: (await import("../../features/skills/SkillsView")).SkillsView }));
const CouncilView = lazy(async () => ({ default: (await import("../../features/council/CouncilView")).CouncilView }));
const TasksView = lazy(async () => ({ default: (await import("../../features/tasks/TasksView")).TasksView }));
const RemoteHubView = lazy(async () => ({ default: (await import("../../features/remote/RemoteHubView")).RemoteHubView }));
const AppsView = lazy(async () => ({ default: (await import("../../features/apps/AppsView")).AppsView }));
const SettingsDialog = lazy(async () => ({ default: (await import("../../features/settings/SettingsDialog")).SettingsDialog }));

interface WorkspaceCreateRequest {
  name?: string | null;
  path: string;
  createDirectory: boolean;
}

export function AppShell() {
  const agentStatus = useAgentStatus();
  if ((!agentStatus.admitted && agentStatus.phase !== "ready")
    || agentStatus.phase === "stopping"
    || agentStatus.phase === "restart_required"
    || agentStatus.phase === "incompatible") {
    return <AgentStatusGate showWait={agentStatus.showWait} status={agentStatus} />;
  }
  return <StartingAppShell />;
}

function StartingAppShell() {
  const [attempt, setAttempt] = useState(0);
  const startup = useAppStartup(true, attempt);
  if (startup.phase !== "ready")
    return <AppStartupGate onRetry={() => setAttempt(current => current + 1)} startup={startup} />;
  return <ReadyAppShell initialAuth={startup.auth} initialProviders={startup.providers} />;
}

/** Development builds only: a packaged app strips the controls gated on this. */
const DEV = import.meta.env.DEV;

function ReadyAppShell({
  initialAuth,
  initialProviders,
}: {
  initialAuth: FutureAuthState;
  initialProviders: ProvidersView;
}) {
  const { t } = useTranslation("layout");
  // The command names live in the shortcuts namespace — the same strings the
  // settings page shows, so the palette cannot rename a command the settings page
  // calls something else.
  const { t: tShortcuts } = useTranslation("shortcuts");
  // The remote peer's own namespace: its strings describe another machine, and
  // folding them into `layout` would put them where no other remote string is.
  const { t: tRemotePeer } = useTranslation("remotePeer");
  /** The terminal's own words: the header's disabled affordance needs a key. */
  const { t: tTerminal } = useTranslation("terminal");
  // The local new-conversation screen's words, for its remote twin: a draft on
  // another machine is titled and described exactly as this machine's is, and
  // its header reads "新对话" for the same reason.
  const { t: tAgent } = useTranslation("agent");
  const [section, setSection] = useState<ActivitySection>("chat");
  const [centerMode, setCenterMode] = useState<"thread" | "new-chat">("thread");
  /**
   * Whether the apps view has ever been on screen. Once it has, it stays
   * mounted (hidden) behind every other section, so the apps opened in it —
   * and their page state — survive a trip to chat and back.
   */
  const [appsMounted, setAppsMounted] = useState(false);
  /** The first-archive coachmark is on screen (one archive per installation). */
  const [archiveGuideVisible, setArchiveGuideVisible] = useState(false);
  /** The archive entry is pulsing: the row just left, and this says where it went. */
  const [archivePulse, setArchivePulse] = useState(false);
  /**
   * Whether the Vibe panel has the screen.
   *
   * Shell state rather than a route: the panel replaces the shell's columns but
   * not the shell, so the store, the run statuses, the approval queue and the
   * remote polling keep running behind it — that shared state is the whole reason
   * the panel is a view here instead of a window of its own.
   */
  const [vibeOpen, setVibeOpen] = useState(false);
  /**
   * Close the panel — and leave native fullscreen with it.
   *
   * Every way out of the panel goes through here (its own button and `Esc`, the
   * `vibe.toggle` accelerator, and the three "open it in the shell" routes), because
   * the panel is the only surface that offers fullscreen at all: its bar's icon, its
   * menu row and `vibe.fullscreen` are registered with it, so a panel closed while
   * fullscreen used to strand the reader in a window with no way back.
   * `exitNativeFullscreen` holds the rest of the reasoning.
   */
  const closeVibe = useCallback(() => {
    setVibeOpen(false);
    void exitNativeFullscreen();
  }, []);
  /**
   * Which machines the conversation list shows. Kept at the shell rather than
   * in the rail so the choice survives the rail remounting when the sidebar
   * collapses.
   */
  const [deviceFilter, setDeviceFilter] = useState<DeviceFilter>({ kind: "all" });
  /**
   * The remote conversation on screen, if any.
   *
   * Its own state rather than a third `centerMode`: the two are different kinds
   * of thing (a local thread id vs a `(desktopId, sessionId)` pair), and the
   * new-chat flows only know how to leave the thread view — giving them a mode
   * they never set is how a stale remote view reappears.
   */
  const [activeRemote, setActiveRemote] = useState<{
    desktopId: string;
    sessionId: string;
    /**
     * The workspace a *draft* belongs in, on that host.
     *
     * Set when the draft was started from a workspace heading; the host resolves
     * the id against its own store when the first prompt creates the session.
     * Null for a draft started with no workspace in mind.
     */
    workspaceId: string | null;
  } | null>(null);
  /**
   * A draft on another machine, if that is what is on screen.
   *
   * An empty session id is the host's own signal for "this conversation does not
   * exist yet", so it is also the answer to "may the reader still choose where
   * it lives": a conversation that already exists has a workspace and cannot be
   * moved, while a draft can be pointed at any of that host's workspaces (or at
   * none) until its first prompt creates it.
   */
  const remoteDraft = activeRemote?.sessionId === "" ? activeRemote : null;
  /**
   * The answer to the closing `futureos-choice` card of the open remote
   * conversation, and the composer that owns it.
   *
   * Lifted here because the card lives in the transcript (`RemoteConversationView`)
   * while the answer lives in the composer (`RemoteComposer`) — the same split
   * this app's own `AgentThread` bridges with its `choiceSurface`. The ref is how
   * the transcript's rows reach the composer's write without either one owning
   * the other.
   */
  const remoteComposerRef = useRef<RemoteComposerHandle | null>(null);
  const [remoteChoice, setRemoteChoice] = useState<ChoiceAnswer | null>(null);
  const handleRemoteChoiceSelect = useCallback((optionId: string, card: ChoiceCardQuestion) => {
    remoteComposerRef.current?.selectChoice(optionId, card);
  }, []);
  // The answer belongs to one conversation: opening another must not leave the
  // previous one's card marked. The composer reports its own restore, which is
  // what refills this when a draft is reopened.
  useEffect(() => {
    setRemoteChoice(null);
  }, [activeRemote?.desktopId, activeRemote?.sessionId]);
  /**
   * That host's workspaces, read while a draft is open.
   *
   * Read here rather than inside the chooser because two things need the names:
   * the chooser's menu, and the draft's header badge — which otherwise has no
   * catalogue row to read a workspace name from, since the conversation does not
   * exist on the host yet.
   */
  const draftWorkspaces = useRemoteWorkspaceRows(remoteDraft?.desktopId ?? null);
  /** The remote conversation whose rename dialog is open, if any. */
  const [remoteRename, setRemoteRename] = useState<MergedConversation | null>(null);
  /**
   * A workspace archive waiting on the reader's decision about running work.
   *
   * The rail's "archive workspace" is one click, but its conversations may be
   * mid-run. Rather than a bare refusal, the click opens this dialog naming how
   * many are running, with the reader's two real choices: cancel, or stop them
   * and archive.
   */
  const [archiveWorkspaceDialog, setArchiveWorkspaceDialog] = useState<ArchiveWorkspaceDialogState | null>(null);
  /** The remote *workspace* whose rename dialog is open, if any. */
  const [remoteWorkspaceRename, setRemoteWorkspaceRename] = useState<RemoteWorkspaceTarget | null>(null);
  /** Whether the open remote conversation's account book is showing. */
  const [remoteUsageOpen, setRemoteUsageOpen] = useState(false);
  const [leftExpanded, setLeftExpanded] = useState(true);
  const [leftOverlayOpen, setLeftOverlayOpen] = useState(false);
  const [rightExpanded, setRightExpanded] = useState(false);
  // The right panel opened as an overlay, which is how it is reachable on a
  // window too narrow to host it as a column (see `handleToggleRightPanel`).
  // Deliberately not folded into `rightExpanded`: the column is the user's
  // standing choice and comes back when the window grows, while the drawer is
  // asked for in the narrow layout and must not pop over the conversation on
  // its own when the window shrinks.
  const [rightDrawerOpen, setRightDrawerOpen] = useState(false);
  // Panels open on the content tab (Files/Review), not Runs; ContextPanel seeds
  // the exact tab each time the panel opens (not per thread — a mid-open thread
  // switch keeps the current tab). Files is the default in both modes while the
  // Artifacts tab is hidden (see `fileTabs` in ContextPanel).
  const [contextTab, setContextTab] = useState<ContextTab>("files");
  const [newChatWorkspaceId, setNewChatWorkspaceId] = useState<string | null>(null);
  const [newConversationMode, setNewConversationMode] = useState<"workspace" | "chat">("chat");
  const [newWorkspaceForm, setNewWorkspaceForm] = useState<"open" | null>(null);
  // Bumped on every workspace-header "+" click so the new-conversation view
  // remounts and re-opens the create dialog even when we're already on it.
  const [newWorkspaceNonce, setNewWorkspaceNonce] = useState(0);
  /**
   * The workspace "+" flow's machine step.
   *
   * The form behind it only knows this computer's folder picker, so with
   * another machine paired the machine is asked for first — the same first
   * question the phone's new-conversation dialog opens on.
   */
  const [workspaceDeviceChoice, setWorkspaceDeviceChoice] = useState(false);
  /**
   * The machine step in front of a new conversation.
   *
   * A conversation lives on one machine and runs there, so "new conversation"
   * cannot create anything until it knows which machine — and the rail's list
   * can be showing one machine or all of them. The create controls used to
   * assume this computer: with a host's conversations on screen, the button
   * and ⌘N made a local conversation, which is a different disk, a different
   * agent and a different place from the one the reader was looking at.
   *
   * The device picker above the list answers the question when it names one
   * machine, and that case asks nothing (`handleNewConversationRequest`).
   */
  const [newChatDeviceChoice, setNewChatDeviceChoice] = useState(false);
  /** The host whose create-workspace form is open, if any. */
  const [remoteWorkspaceHost, setRemoteWorkspaceHost] = useState<RemotePeer | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  /**
   * The "no model to send with" dialog (see `ModelSetupDialog`). Opened by the
   * new-conversation composer when its send has nothing to carry.
   */
  const [modelSetupOpen, setModelSetupOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  /**
   * The local app the command palette asked the apps view to open. A nonce
   * makes choosing the same app again a new request; the object only changes
   * when the palette chooses an app, so `memo(AppsView)` keeps its identity
   * across the shell's streaming re-renders.
   */
  const [appOpenRequest, setAppOpenRequest] = useState<{ desktopId: string; id: string; nonce: number } | null>(null);
  /** Result of an app action run from the palette, shown in a dialog. */
  const [appActionResult, setAppActionResult] = useState<AppActionCallResult | null>(null);
  const [pendingAppAction, setPendingAppAction] = useState<PendingAppAction | null>(null);
  const [cheatSheetOpen, setCheatSheetOpen] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("appearance");

  const { hasUpdate, cachedStatus, cachedCheckedAt, markSeen: markUpdateSeen } = useUpdateChecker();
  // Drives the onboarding gate below. Kept with the other top-level hooks so
  // the early returns further down stay after every hook call (rules of hooks).
  const {
    balance: futureBalance,
    balanceStatus: futureBalanceStatus,
    email: futureEmail,
    refreshAuth: refreshFutureAuth,
    refreshBalance: refreshFutureBalance,
    status: futureSessionStatus,
  } = useFutureAccount(initialAuth);
  const { appSettings, appSettingsReady, changeSettings } = useAppSettings(futureSessionStatus);
  const { t: tApps } = useTranslation("apps");
  // Provider setup prompts live beside the CLI rows they explain.
  const { t: tSettings } = useTranslation("settings");
  // The palette's source caption for a remote app row.
  const { t: tPalette } = useTranslation("palette");
  // The rail's apps entry follows the settings switch, and while apps are
  // off the shell does not poll the directory at all. The poll also pauses
  // while the apps view is not on screen: nothing visible can change.
  const appsActive = section === "apps" && centerMode !== "new-chat";
  // The palette lists apps too, so loading the list while it is open is what
  // lets "open an app" work from any section, not only after a prior visit.
  const apps = useApps(appSettings.appsEnabled, appsActive || paletteOpen);

  useEffect(() => {
    if (section === "apps")
      setAppsMounted(true);
  }, [section]);

  // Booting the app host (Node + handshake) costs ~130 ms on the click path.
  // Start it when the apps view is first entered and apps are enabled, so
  // the first card opens without paying for it; failures surface on open.
  const appsWarmedRef = useRef(false);
  useEffect(() => {
    if (!appSettings.appsEnabled || section !== "apps" || appsWarmedRef.current)
      return;
    appsWarmedRef.current = true;
    void warmApps();
  }, [appSettings.appsEnabled, section]);
  // Turning the switch on installs the skill and starter apps; with no
  // TypeScript runtime the setup conversation is the next step, not an error
  // dialog the user has to decode first.
  const startAppsRuntimeSetup = () => {
    setSettingsOpen(false);
    return handleStartCoachConversation(tApps("runtime.setupPrompt"));
  };
  const appsSetup = useAppsSetup({
    enabled: appSettings.appsEnabled,
    ready: appSettingsReady,
    onApplied: () => apps.reload(),
    onNeedsRuntime: startAppsRuntimeSetup,
  });
  // Apps off: the surface is gone, so a shell parked on it has to leave
  // rather than render a list nobody can open.
  useEffect(() => {
    if (!appSettings.appsEnabled && section === "apps")
      setSection("chat");
  }, [appSettings.appsEnabled, section]);
  // Commercial is the default edition; only an explicit community choice
  // (test builds) turns the community presentation on.
  const communityEdition = appSettingsReady && appSettings.communityEdition;
  // Whether the account holds a live token-plan subscription: `null` while it
  // is unknown (signed out, platform unreachable), and unknown must not lock
  // anything. The composer greys out catalogue models the platform reserves for
  // subscribers (only `future-free` today). This is entitlement, not a billing
  // surface: the community edition still reads it for a signed-in account, so
  // models the plan pays for but the catalogue does not recommend stay in the
  // picker; balance and plan rows remain hidden by `communityEdition` where
  // they are rendered.
  const futureSubscription = useFutureSubscription(futureSessionStatus === "authenticated");
  const subscriptionActive = futureSubscription?.active ?? null;
  // Remote desktops (client role). Enabled for the whole session: the merged
  // conversation list is the chat section's own list, so a peer appearing must
  // update it without the user having visited the Remote Desktops screen first.
  //
  // The same list is what the Remote page's client section draws, and that is
  // deliberate: it is the one that is live. That section used to read its own
  // copy once, when the page opened, so a machine taken over from another device
  // kept saying "Connected" — until the user left the page and came back.
  const {
    peers: remotePeers,
    catalogs: remoteCatalogs,
    error: remotePeersError,
    loading: remotePeersLoading,
    launching: peersLaunching,
    refresh: refreshRemotePeers,
    refreshPeers: refreshRemotePeerLabels,
    reconnectAll: reconnectRemotePeers,
    sessionsRemaining: remoteSessionsRemaining,
    loadMoreSessions: loadMoreRemoteSessions,
  } = useRemotePeers(true);
  const councilActive = section === "council" && centerMode !== "new-chat";
  const authenticated = futureSessionStatus === "authenticated";
  const { t: tCouncil } = useTranslation("council");
  useEffect(() => {
    if (councilActive && !authenticated)
      setSection("chat");
  }, [authenticated, councilActive]);
  // Remote apps follow the same gate as local ones and are only listed while
  // the palette is open. The hook shares its short-lived list cache with the
  // Apps view, so choosing a remote row does not ask the host a second time.
  const remoteApps = useRemoteApps(remotePeers, appSettings.appsEnabled, paletteOpen);
  /**
   * Close the open remote conversation's card without answering it (§5.9.4).
   *
   * The mirror of `handleRemoteChoiceSelect`: the chip goes first (the reader
   * dismissed the question, so an answer sitting in the box would claim a reply
   * they never sent), then the host clears its own mark — no prompt, nothing for
   * its agent to read. The merged list is re-read afterwards because that flag
   * rides on the host's catalogue rows, which this window draws beside its own.
   */
  const handleRemoteChoiceDismiss = useCallback(() => {
    const remote = activeRemote;
    if (!remote || !remote.sessionId)
      return;
    remoteComposerRef.current?.clearChoice();
    void dismissRemoteChoice(remote.desktopId, remote.sessionId)
      .then(() => {
        emitFutureEvent("toast", { message: tRemotePeer("choiceDismissed") });
        void refreshRemotePeers();
      })
      .catch(() => emitFutureEvent("toast", { message: tRemotePeer("choiceDismissFailed"), tone: "error" }));
  }, [activeRemote, refreshRemotePeers, tRemotePeer]);
  useAutoUpgradeSkills(appSettings.autoUpgradeSkills);
  useAgentDoneBell(appSettings.bellOnComplete);
  useRemoteDoneBell(appSettings.bellOnComplete);
  const { showGate, byokMode, enableBYOK, finishInit, cancelLogin, hasAnyProvider, forceOnboarding, initPending } = useHasProviders(futureSessionStatus, initialProviders);

  const windowWidth = useWindowWidth();
  // Side panels yield to the conversation: when the window is too narrow to
  // keep the center at its floor alongside a panel, the panel folds instead of
  // squeezing (or overflowing) the center. The user's own collapsed/expanded
  // choice is kept, so the panel comes back on its own when the window grows.
  const rightPanelAvailable = canShowRightPanel(windowWidth);
  // Without the room for a third column the panel still opens — as an overlay
  // over the conversation, which is the one way to show Files/Runs/Review in a
  // narrow window without stealing from the center. `floating` says which of
  // the two the panel is drawing, `rightPanelOpen` whether it is on screen.
  const rightPanelFloating = !rightPanelAvailable;
  const rightPanelOpen = rightPanelAvailable ? rightExpanded : rightDrawerOpen;
  const showLeftPanel = !councilActive && leftExpanded && canShowLeftPanel(windowWidth);
  const leftPanel = useLeftPanelWidth(rightPanelOpen && rightPanelAvailable);
  const centerRef = useRef<HTMLElement>(null);
  /**
   * Width of the right-docked terminal's column, read by the context panel's
   * clamp.
   *
   * A ref rather than the hook's own state because of the order of the two
   * hooks: the terminal's preferences belong to a conversation, so that hook can
   * only be declared after the thread list is. The clamp paths run from events
   * and effects, where this holds the latest render's value, so nothing is
   * stale by the time it is read.
   */
  const terminalColumnRef = useRef(0);
  const {
    width: rightPanelWidth,
    resizing: rightPanelResizing,
    startResize: startRightPanelResize,
    reclamp: reclampRightPanel,
    nudge: nudgeRightPanel,
  } = useRightPanelWidth(centerRef, () => terminalColumnRef.current);

  // The left rail's width changes the center's left edge, so a collapse/expand
  // can shrink the space available to the center — re-clamp the right panel.
  useEffect(() => {
    reclampRightPanel();
  }, [showLeftPanel, leftPanel.width, reclampRightPanel]);

  // A drawer has no meaning once the window can host the column again: promote
  // what the user opened into the column instead of closing it under them, so
  // resizing back and forth never loses the panel.
  useEffect(() => {
    if (!rightPanelAvailable || !rightDrawerOpen)
      return;
    setRightDrawerOpen(false);
    setRightExpanded(true);
  }, [rightPanelAvailable, rightDrawerOpen]);

  // Install the Tauri event listener for real-time agent state updates
  // (settings changes from other clients).  Only runs once.
  useEffect(() => {
    installAgentEventListener();
  }, []);

  // On startup, tell the agent to re-scan skills so any skills installed
  // outside the GUI (e.g. via CLI) are visible without a restart.
  useEffect(() => {
    void refreshSkills();
  }, []);

  const {
    threads,
    workspaces,
    activeThread,
    activeWorkspace,
    activeThreadId,
    setActiveThreadId,
    selectThread,
    threadRunStatuses,
    threadStreamingStatuses,
    loadingStore,
    storeError,
    recentThreadIds,
    refreshStore,
    ensureScope,
    loadRemaining,
    scopeHasMore,
    scopeLoading,
    scopeRemaining,
  } = useThreadStore();
  const { council, visiting, remember } = useCouncilVisit(authenticated, futureEmail, remotePeers, councilActive, centerMode === "thread" && (section === "chat" || section === "workspace"), activeThread, activeRemote);

  // Start observing the active thread's agent session for real-time
  // settings-change events (model, thinking, name, cwd, etc.).
  useEffect(() => {
    const threadId = activeThread?.id;
    const sessionId = activeThread?.agentSessionId;
    if (threadId && sessionId) {
      invokeCommand("observe_session", { threadId, sessionId }).catch(() => {});
    }
  }, [activeThread?.id, activeThread?.agentSessionId]);

  // Unopened folders have not populated the rail yet. Fetch recents on demand.
  useEffect(() => onFutureEvent("session-mentions-requested", () => ensureScope("recent")), [ensureScope]);

  // Conversations the composer's `#` menu offers: the rail's order, minus the
  // conversation being composed in (referencing yourself would be a no-op). On
  // the new-chat screen nothing is being composed *in* — the thread does not
  // exist until the first message is sent — so nothing is excluded there.
  // `activeThread` is only the conversation the user came from, and excluding it
  // would hide the very conversation a first message most often references:
  // opening a fresh chat to ask about what you were just doing found "no
  // matches" for the one title you could be sure of. The id is still dropped on
  // a real thread, where the composer does have a conversation of its own.
  const sessionMentions = useMemo(
    () => sessionMentionOptions(
      threads,
      workspaces,
      centerMode === "new-chat" ? null : activeThread?.agentSessionId,
    ),
    [centerMode, threads, workspaces, activeThread?.agentSessionId],
  );

  // Refresh the store when the agent session's cwd changes (e.g. TUI /cwd),
  // so the thread moves to the correct workspace in the sidebar.
  useEffect(() => {
    const handler = () => {
      refreshStore().catch(() => {});
    };
    window.addEventListener("future:cwd-changed", handler);
    return () => window.removeEventListener("future:cwd-changed", handler);
  }, [refreshStore]);

  // Keep the startup/default thread and every user-selected thread eligible
  // for next-launch restoration. This timestamp is intentionally excluded
  // from the sidebar's recency sort.
  useEffect(() => {
    void setForegroundThread(activeThreadId);
    if (activeThreadId)
      void markThreadOpened(activeThreadId);
  }, [activeThreadId]);

  const { activeApproval, decideApproval } = useApprovals(activeThread?.id ?? null);
  const {
    agentConnection,
    modelOptions,
    visibleModelOptions,
    selectedModelId,
    setSelectedModelId,
    refreshAgentModels,
  } = useAgentConnection({
    hiddenModels: appSettings.hiddenModels,
    enabledModels: appSettings.enabledModels,
    // A plan's models are the ones the reader paid for: they stay in the picker
    // even when the platform does not recommend them. `active` is the gate — an
    // expired plan's list must not keep offering models it no longer covers,
    // and `null` (plan unknown) adds nothing rather than hiding anything.
    entitledModels: subscriptionActive ? futureSubscription?.eligibleModels : undefined,
  });

  const loggedIn = futureSessionStatus === "authenticated";

  // ── Model-picker upgrades ────────────────────────────────────────────────
  // The picker now shows only platform-recommended models plus the ones the
  // user turned on. Two one-time messages explain that without blocking: a new
  // account is told which default it got (never to an anonymous user), and an
  // upgraded account is told the other platform models are hidden, not gone.
  const defaultModel = useMemo(
    () => defaultModelOption(modelOptions),
    [modelOptions],
  );
  // A profile that already holds conversations is an upgrade, not a first run.
  // It hears "the other models were hidden, not withdrawn" — announcing a
  // default model to a reader who has been using one for weeks is the wrong
  // story, and their composer keeps their own pick.
  //
  // Conversations, not the remembered pick: signing in seeds nothing, and a
  // fresh profile that merely opened the picker once is still a first run.
  const hasModelHistory = useMemo(() => threads.length > 0, [threads.length]);

  const modelPickerHint = useMemo<{ message: string } | null>(() => {
    if (!appSettingsReady)
      return null;
    if (!appSettings.modelPickerGuideSeen && loggedIn && defaultModel && !hasModelHistory) {
      return { message: tAgent("composer.modelGuide", { model: defaultModel.label }) };
    }
    if (!appSettings.modelPickerNoticeSeen && (appSettings.modelPickerGuideSeen || hasModelHistory)) {
      return { message: tAgent("composer.modelNotice") };
    }
    return null;
  }, [appSettings, appSettingsReady, loggedIn, defaultModel, hasModelHistory, tAgent]);

  // Dismissing the guide also settles the notice: a brand-new account has no
  // "models disappeared" story to hear.
  const dismissModelPickerHint = useCallback(() => {
    void changeSettings(
      appSettings.modelPickerGuideSeen
        ? { modelPickerNoticeSeen: true }
        : { modelPickerGuideSeen: true, modelPickerNoticeSeen: true },
    );
  }, [appSettings.modelPickerGuideSeen, changeSettings]);

  // Upgrade migration: the model this user was actually using must not vanish
  // because it is no longer recommended. Record it as enabled once, when the
  // catalogue is known. An explicit choice in either list is left alone.
  const modelMigrationDoneRef = useRef(false);
  useEffect(() => {
    if (!appSettingsReady || modelMigrationDoneRef.current || modelOptions.length === 0)
      return;
    modelMigrationDoneRef.current = true;
    const lastUsed = readLastUsedModel();
    if (!lastUsed)
      return;
    const model = modelOption(lastUsed, modelOptions);
    if (!model || model.provider !== "future" || model.recommended)
      return;
    const key = modelKey(model);
    if (appSettings.enabledModels.includes(key) || appSettings.hiddenModels.includes(key))
      return;
    void changeSettings({ enabledModels: [...appSettings.enabledModels, key] });
  }, [appSettings, appSettingsReady, changeSettings, modelOptions]);

  // A draft pick the account cannot call — a subscription that lapsed since it
  // was chosen — must not survive: the picker greys that row out, and starting
  // a conversation on it would only fail at the platform. A per-thread choice is
  // left alone; it is that conversation's own record, not a draft.
  useEffect(() => {
    const callable = callableModelOptions(visibleModelOptions, subscriptionActive);
    if (callable.length === 0 || callable.length === visibleModelOptions.length)
      return;
    if (callable.some(model => modelKey(model) === selectedModelId))
      return;
    setSelectedModelId(resolveInitialModelId(callable));
  }, [subscriptionActive, selectedModelId, visibleModelOptions, setSelectedModelId]);

  // When the onboarding gate finalizes a model choice it writes the pick to the
  // composer's last-used slot and emits `future-models-synced`. Apply that pick
  // to the live selection explicitly so the first composer after the gate closes
  // shows the chosen model — not whatever `resolveInitialModelId` would default
  // to. Harmless on the init-phase emit (the last-used slot is empty/old then, so
  // the guard no-ops and normal reconciliation owns the value).
  useEffect(
    () => onFutureEvent("future-models-synced", () => {
      const lastUsed = readLastUsedModel();
      if (lastUsed && modelOption(lastUsed, visibleModelOptions))
        setSelectedModelId(lastUsed);
    }),
    [visibleModelOptions, setSelectedModelId],
  );
  // Bridge the backend's silent 24-hour Future catalogue refresh into the
  // existing frontend invalidation path used by onboarding and manual sync.
  useTauriEvent<{ synced: boolean }>("scheduler-future-models", (result) => {
    if (result.synced)
      emitFutureEvent("future-models-synced", undefined);
  });

  // Poll the remote bridge status (for the sidebar indicator dot) at the app
  // level. Returns { status, indicator, refresh } — the Remote page reads
  // `status` and the rail reads `indicator`, from this one source.
  // directly so its blue dot always matches the sidebar indicator.
  const { status: remoteStatus, indicator: remoteIndicator, refresh: refreshRemote } = useRemoteStatus(true);

  // Remote credential renewal can be the first place a revoked account key is
  // observed. Recheck the account through the same authoritative profile path.
  // A freshly issued bridge credential rejected by NATS remains a separate
  // service-side failure and must not be presented as an account logout.
  useEffect(() => {
    if (remoteStatus?.phase === "failed" && remoteStatus.reason === "account_authorization")
      refreshFutureAuth();
  }, [remoteStatus?.phase, remoteStatus?.reason, refreshFutureAuth]);

  useEffect(() => {
    if (futureSessionStatus === "signed_out" || futureSessionStatus === "invalid")
      void stopRemote().then(refreshRemote).catch(() => {});
  }, [futureSessionStatus, refreshRemote]);

  // Account reauthentication replaces the rejected FutureOS key. If Remote
  // stopped specifically because that key was invalid, immediately retry the
  // persisted pairing with the new key instead of leaving a stale terminal
  // error for the user to clear manually.
  const previousFutureSessionStatusRef = useRef(futureSessionStatus);
  useEffect(() => {
    const previousStatus = previousFutureSessionStatusRef.current;
    previousFutureSessionStatusRef.current = futureSessionStatus;
    if (
      futureSessionStatus === "authenticated"
      && previousStatus === "checking"
      && remoteStatus?.phase === "failed"
      && remoteStatus.reason === "account_authorization"
      && Boolean(remoteStatus.pairId)
    ) {
      void startRemote({}).then(refreshRemote).catch(() => {});
    }
  }, [futureSessionStatus, remoteStatus?.phase, remoteStatus?.reason, remoteStatus?.pairId, refreshRemote]);

  const handleRecharge = () => {
    reportUpgradePromptClicked();
    reportUpgradeTarget("recharge");
    getFutureEnvironment().then(env => openExternalUrl(`${env.platformUrl}/platform/#recharge`)).catch(() => {});
  };

  // The plan row is management, not purchase: it opens the console's
  // "我的订阅" view (`#plan`), the page that shows the live quota window, its
  // usage and the renewal date. Buying or renewing stays on the site's public
  // `/plans` page, which the account page's "去订阅" takes.
  const handleOpenSubscription = () => {
    getFutureEnvironment().then(env => openExternalUrl(`${env.platformUrl}/platform/#plan`)).catch(() => {});
  };

  const handleOpenUpdate = () => {
    setSettingsTab("update");
    setSettingsOpen(true);
  };

  // When the agent becomes available (startup, restart, or recovery after
  // a disconnect), re-trigger the skills scan.  The agent has a 5 s rate
  // limit so rapid repeats are harmless.
  useEffect(() => {
    if (agentConnection.status === "connected") {
      void refreshSkills();
      // Cached per-thread agent state may predate the restart/reconnect —
      // possibly by less than the TTL, which would short-circuit a plain
      // prefetch — so force-revalidate the viewed thread. Other threads
      // revalidate on their next activation.
      // A new thread has no authoritative Agent state until its first prompt
      // creates a session. Preserve its explicit draft model/thinking cache;
      // forcing get_state now would return nulls and replace the user's pick
      // with the selected model's default.
      if (activeThread?.agentSessionId)
        revalidateAgentState(activeThread.id);
    }
  }, [activeThread?.id, activeThread?.agentSessionId, agentConnection.status]);

  // BYOK (bring your own key): the user chose to skip FutureOS sign-in and add
  // their own provider. Open Settings → Providers so they can configure it.
  useEffect(() => {
    if (byokMode) {
      setSettingsTab("providers");
      setSettingsOpen(true);
    }
  }, [byokMode]);

  const {
    selectedThinkingLevel,
    modelsEmptyReason,
    activeThreadModelId,
    activeThinkingLevel,
    changeModel,
    changeDraftModel,
    changeDraftThinkingLevel,
    changeThinkingLevel,
    sessionApprovalTier,
    syncSelection,
  } = useModelSelection({
    activeThread,
    selectedModelId,
    setSelectedModelId,
    modelOptions,
    visibleModelOptions,
    refreshStore,
  });
  /**
   * What the composer should say when its model list is empty.
   *
   * `useModelSelection` only sees the list, so it can say "nothing loaded" but
   * not *why*. The connection probe knows: a settled, empty catalogue with no
   * credentials at all is `needs_login`, which is the one case where the answer
   * is the account rather than model settings. And while the probe has not
   * answered, the catalogue is genuinely still loading (`modelsLoading`), so the
   * composer keeps waiting instead of asking for something.
   */
  const composerModelsEmptyReason: "no_models" | "all_disabled" | "needs_login" | undefined
    = modelsEmptyReason === "no_models" && agentConnection.readiness === "needs_login"
      ? "needs_login"
      : modelsEmptyReason;
  /**
   * What the composer's approval badge renders for the open conversation.
   *
   * The app-wide `approvalTier` is only the default a *new* conversation starts
   * from: it reaches an agent session when this app sends a prompt. A session
   * another client created or drives (a CLI, another agent) keeps its own tier,
   * so rendering the default claimed 完全访问 at a conversation whose gate kept
   * asking for approval. Render the session's own tier instead, and say
   * "unknown" when the agent reports none — falling back to the default there
   * would repeat the very claim this reads.
   *
   * A thread with no agent session yet (`agentSessionId` unset) has nothing to
   * read, and the default IS what its session will be created with, so it shows
   * that.
   */
  const approvalChipTier: ApprovalChipTier = appSettingsReady
    ? appSettings.approvalTier
    // Settings have not landed yet: show what the session reports (or nothing,
    // rather than a mode nobody picked).
    : (sessionApprovalTier ?? (activeThread?.agentSessionId ? "unknown" : appSettings.approvalTier));
  /**
   * Set by the Vibe panel's add tile right before it opens the new-conversation screen.
   *
   * Read (and cleared) once, at the moment a thread is created, so "add a conversation" and
   * "pin what you create" stay one promise without the panel having to watch the store for
   * a thread it did not create.
   */
  const pinNextCreatedRef = useRef(false);
  const {
    pendingPrompt,
    startNewConversation,
    stagePromptForThread,
    consumePendingPrompt,
  } = useNewConversation({
    refreshStore,
    syncSelection,
    setSection,
    setCenterMode,
    pinCreated: () => {
      const armed = pinNextCreatedRef.current;
      pinNextCreatedRef.current = false;
      return armed;
    },
  });
  const {
    renameDialog,
    deleteDialog,
    batchDeleteDialog,
    archiveDialog,
    batchArchiveDialog,
    setRenameDialog,
    setDeleteDialog,
    setBatchDeleteDialog,
    setArchiveDialog,
    setBatchArchiveDialog,
    openRename,
    confirmRename,
    generateTitle,
    openDelete,
    confirmDelete,
    openBatchDelete,
    confirmBatchDelete,
    requestArchive,
    confirmArchive,
    archiveThreads,
    confirmBatchArchive,
  } = useThreadDialogs({
    activeThreadId,
    archiveCleanupNoticePending: appSettings.archiveRunLogCleanup && !appSettings.archiveRunLogNoticeSeen,
    onArchived: handleFirstArchive,
    onCleanupNoticeConfirmed: handleCleanupNoticeConfirmed,
    refreshStore,
    threads,
  });
  const {
    renameDialog: workspaceRenameDialog,
    deleteDialog: workspaceDeleteDialog,
    setRenameDialog: setWorkspaceRenameDialog,
    setDeleteDialog: setWorkspaceDeleteDialog,
    openRename: openWorkspaceRename,
    confirmRename: confirmWorkspaceRename,
    openDelete: openWorkspaceDelete,
    confirmDelete: confirmWorkspaceDelete,
  } = useWorkspaceDialogs({ refreshStore });
  const unreadThreadIds = useUnreadThreads(threadRunStatuses, activeThreadId);
  const shellOverlayOpen = settingsOpen || modelSetupOpen || paletteOpen || cheatSheetOpen || vibeOpen
    || renameDialog !== null || deleteDialog !== null || batchDeleteDialog !== null
    || archiveDialog !== null || batchArchiveDialog !== null
    || workspaceRenameDialog !== null || workspaceDeleteDialog !== null
    || archiveWorkspaceDialog !== null || remoteRename !== null || remoteWorkspaceRename !== null
    || appActionResult !== null || pendingAppAction !== null
    || workspaceDeviceChoice || newChatDeviceChoice || remoteWorkspaceHost !== null;
  const cancelCouncilStartup = useCouncilStartup(
    council,
    peersLaunching,
    authenticated && !showGate && !shellOverlayOpen && !pendingPrompt && !activeRemote && section === "chat" && centerMode === "thread",
    setSection,
  );

  // Stable identity: an inline `.filter()` would hand NewConversation a fresh
  // array every render (and this component re-renders on every poll tick),
  // re-firing its workspace-adoption effect.
  const userWorkspaces = useMemo(
    () => workspaces.filter(workspace => workspace.kind === "user"),
    [workspaces],
  );
  const hideRightPanel
    = centerMode === "new-chat"
      || section === "skill"
      || section === "remote"
      // Tasks are their own two-pane view (list + detail); the context panel
      // beside them would describe whichever conversation happened to be active
      // before, which is not what the tasks view is about.
      || section === "tasks"
      || councilActive
      // The apps page is a surface of its own; the context panel would
      // describe whichever conversation was last active.
      || section === "apps";

  /** The paired machine this conversation is on, for its own label and capabilities. */
  const activeRemotePeer = activeRemote
    ? remotePeers.find(peer => peer.desktopId === activeRemote.desktopId)
    : undefined;
  // The terminal belongs to a conversation: it is offered only while a real
  // conversation is on screen, so the shortcut and the panel state never apply
  // to the new-chat / skills / phone-control views. A remote conversation's
  // shells run on *its* machine, which is why the target names a host rather
  // than a local thread id (see `terminalScope`).
  const terminalInput = {
    section,
    centerMode,
    threadId: activeThread?.id,
    remote: activeRemote
      ? {
          desktopId: activeRemote.desktopId,
          sessionId: activeRemote.sessionId,
          terminalSupported: (activeRemotePeer?.features ?? []).includes("terminal_v1"),
        }
      : null,
  };
  const terminalTarget = terminalScope(terminalInput);
  // A right-docked terminal is a column of its own at the window's edge, so the
  // conversation's floor has to leave room for it: the rail when it is a column,
  // the center's own floor, and the files column when that one is a column too
  // (a floating drawer takes no layout space).
  const rightColumnWidth = hideRightPanel || !(rightPanelOpen && rightPanelAvailable)
    ? 0
    // Both panels are the same column at the same drag-resized width; only what
    // they show differs (the local context tabs, or the remote machine's files).
    : rightPanelWidth;
  // Preferences are per conversation, and a remote conversation's key is
  // namespaced by host, so the two machines never share one panel state.
  const terminalPanel = useTerminalPanel(terminalTarget?.key ?? null, {
    reservedWidth: (showLeftPanel ? leftPanel.width : 0) + MIN_CENTER_PANEL_WIDTH + rightColumnWidth,
  });
  // The panel has the whole content area (its own "fullscreen"): the conversation
  // and the files panel stay mounted but leave the layout, so returning from it
  // restores the same scroll position and the same draft.
  const terminalMaximized = Boolean(terminalTarget) && terminalPanel.open && terminalPanel.maximized;
  const terminalRightDocked
    = Boolean(terminalTarget) && terminalPanel.open && !terminalMaximized && terminalPanel.dock === "right";
  // The context panel's clamp reserves this column, read through
  // `terminalColumnRef` so the shell declares the terminal's hook after the
  // conversation's (see its declaration).
  const terminalColumnWidth = terminalRightDocked ? terminalPanel.width : 0;
  useEffect(() => {
    terminalColumnRef.current = terminalColumnWidth;
  }, [terminalColumnWidth]);
  // The column appearing takes room from the right panel the same way the rail's
  // width does; it is never given back automatically, exactly like a rail that
  // was collapsed and re-expanded.
  useEffect(() => {
    reclampRightPanel();
  }, [terminalRightDocked, reclampRightPanel]);
  // A remote conversation whose host serves no shells: the header says so
  // instead of leaving the control out. An absent button and a broken one look
  // the same, which is exactly how this was reported.
  const terminalUnavailable = remoteTerminalUnsupported(terminalInput);
  const terminalHeaderAction = terminalTarget
    ? (
        <TerminalToggleButton
          onToggle={terminalPanel.toggle}
          open={terminalPanel.open}
          shortcut={terminalPanel.shortcut}
        />
      )
    : terminalUnavailable && activeRemote
      ? (
          <TerminalToggleButton
            onToggle={terminalPanel.toggle}
            open={false}
            shortcut=""
            unavailableReason={tTerminal("unsupported", {
              machine: activeRemotePeer
                ? peerBadgeText(activeRemotePeer, activeRemote.desktopId)
                : activeRemote.desktopId,
            })}
          />
        )
      : null;

  /**
   * The panel itself, built once and placed by where it is docked.
   *
   * Three slots, never two at a time: the window's right edge (a column beside
   * the content column), the bottom row (under the conversation and the files
   * panel), or the whole content area when maximized. One element rather than
   * three conditions means the dock and the maximize state cannot disagree
   * about which panel is on screen. Both owner kinds go through it — a paired
   * desktop's shells are the same panel with another host (see
   * `RemoteTerminalPanel`), so a dock or a maximize works there for free.
   */
  const terminalPanelElement = terminalTarget && terminalPanel.open
    ? terminalTarget.kind === "remote"
      ? (
          <RemoteTerminalPanel
            desktopId={terminalTarget.desktopId}
            held={activeRemotePeer?.control === "standby"}
            holderName={activeRemotePeer ? peerHolderName(activeRemotePeer) : null}
            hostLabel={activeRemotePeer
              ? peerBadgeText(activeRemotePeer, terminalTarget.desktopId)
              : terminalTarget.desktopId}
            onTakeControl={() => takeOverRemotePeer(terminalTarget.desktopId)}
            panel={terminalPanel}
            sessionId={terminalTarget.sessionId}
          />
        )
      : (
          <TerminalPanel
            panel={terminalPanel}
            threadId={terminalTarget.threadId}
          />
        )
    : null;

  /**
   * Which machine a local conversation is on — this one.
   *
   * Said only when there is another machine in the list: the header's job is to
   * answer "where am I", and with nothing paired there is one answer and no
   * question. The word and the icon are the device selector's own (`本机`, the
   * monitor glyph), so the same machine is named the same way in both places.
   */
  const localMachineBadge = remotePeers.length > 0
    ? (
        <MachineBadge
          glyph={<PeerIconGlyph className="size-3.5" id="desktop" />}
          label={tRemotePeer("selector.local")}
        />
      )
    : null;

  /**
   * Which workspace the open conversation works in, named the way the rail's
   * heading names it.
   *
   * Read from the thread, not from `activeWorkspace`: that one falls back to the
   * first workspace when the thread's own is gone, and a header naming somebody
   * else's folder is worse than one that says nothing. The rail's own rule is
   * the mode — a chat conversation is listed under the chat section however the
   * agent's cwd has filed it, and a workspace conversation under its workspace —
   * so a chat names nothing here either, and the two lists keep saying the same
   * thing about the same conversation.
   */
  const activeThreadWorkspace = activeThread?.mode === "workspace"
    ? workspaces.find(workspace => workspace.id === activeThread.workspaceId)
    : undefined;
  const localWorkspaceBadge = activeThreadWorkspace
    ? <WorkspaceBadge name={activeThreadWorkspace.name} />
    : null;

  // Bridge the backend's deferred shadow-review notification (C1) onto the
  // typed event bus so the Review panel refreshes when the changeset lands.
  useTauriEvent<string>("review-updated", (threadId) => {
    emitFutureEvent("review-updated", { threadId });
  });

  // macOS app menu "About FutureOS" opens the in-app About page (there is no
  // native About dialog). The backend emits this event from the menu handler.
  useTauriEvent("open-settings", () => {
    setSettingsTab("about");
    setSettingsOpen(true);
  });

  // The rest of the macOS menu (New Conversation, Settings…) names a **command**,
  // not an action or a key: the item carries no accelerator, so this is where the
  // user's current binding, the palette and the menu converge on one handler. An
  // id this build does not know is ignored rather than guessed at.
  useTauriEvent<string>("menu-command", (id) => {
    cancelCouncilStartup();
    if (isCommandId(id))
      runCommand(id);
  });

  // Remote (phone) activity: a phone client created or drove a thread. Refresh
  // the thread list + runs so it appears and updates live in the GUI.
  useTauriEvent("remote-activity", () => {
    void refreshStore();
  });

  // Sessions created outside the GUI (TUI/CLI/channels) were imported into the
  // store by the backend — refresh the thread list so they appear in the
  // sidebar without a user action.
  useTauriEvent("skills_changed", () => {
    emitFutureEvent("skills-changed", undefined);
  });

  useTauriEvent("threads-updated", () => {
    void refreshStore();
  });

  // The archived shelf moved behind this window's back: a phone shelved or
  // restored a conversation or a workspace over Remote. The shelf holds its own
  // paged streams, so `refreshStore` above does not reach it — restoring a
  // workspace on the phone left its heading on this shelf, with no
  // conversations under it, until some local archive action re-read the view.
  // Raised as the shell's own `archive-changed` so the shelf re-reads through
  // the path a local archive already uses.
  useTauriEvent("archive-changed", () => {
    emitFutureEvent("archive-changed", undefined);
  });

  useTauriEvent<{ count: number; idleDays: number; cleanupEnabled: boolean }>(
    "auto-archive-completed",
    ({ count, idleDays, cleanupEnabled }) => {
      emitFutureEvent("archive-changed", undefined);
      emitFutureEvent("toast", {
        message: t(cleanupEnabled
          ? "autoArchive.completedWithCleanup"
          : "autoArchive.completed", { count, idleDays }),
        tone: "info",
      });
    },
  );

  /** Open an app (local or on a paired desktop) from the command palette. */
  const handleOpenAppFromPalette = useCallback((appId: string, desktopId = "local") => {
    setSection("apps");
    setCenterMode("thread");
    setNewChatWorkspaceId(null);
    setAppOpenRequest(current => ({
      desktopId,
      id: appId,
      nonce: (current?.nonce ?? 0) + 1,
    }));
  }, []);

  /** Run a local app action from the palette and show its response. */
  const handleRunAppAction = useCallback((appId: string, actionId: string) => {
    void callAppAction(appId, actionId)
      .then(result => setAppActionResult(result))
      .catch(error => emitFutureEvent("toast", { message: errorMessage(error), tone: "error" }));
  }, []);

  /** Run a paired host's app action from the palette and show its response. */
  const handleRunRemoteAppAction = useCallback((desktopId: string, appId: string, actionId: string) => {
    void callRemoteAppAction(desktopId, appId, actionId)
      .then(result => setAppActionResult(result))
      .catch(error => emitFutureEvent("toast", { message: errorMessage(error), tone: "error" }));
  }, []);

  /** Confirm a write action before running it; read-only actions run directly. */
  const requestAppAction = useCallback((appTitle: string, action: AppActionSummary, run: () => void) => {
    if (actionNeedsConfirmation(action))
      setPendingAppAction({ app: action.id, appTitle, action, run });
    else
      run();
  }, []);

  const [initialTaskId, setInitialTaskId] = useState<string>();

  function handleSectionChange(nextSection: ActivitySection, taskId?: string) {
    setInitialTaskId(taskId);
    cancelCouncilStartup();
    if (nextSection === "settings") {
      setSettingsTab("appearance");
      setSettingsOpen(true);
      return;
    }
    setSection(nextSection);
    setCenterMode("thread");
    setNewChatWorkspaceId(null);
  }

  // Stable by construction (they only set two pieces of shell state), which is
  // what lets a panel cell's prop object keep its identity across a re-render:
  // without this, every streaming push would hand every cell a new "open models"
  // and re-render the whole grid.
  const handleOpenModels = useCallback(() => {
    setSettingsTab("models");
    setSettingsOpen(true);
  }, []);

  const handleOpenAccount = useCallback(() => {
    setSettingsTab("account");
    setSettingsOpen(true);
  }, []);

  const handleOpenProviders = useCallback(() => {
    setSettingsTab("providers");
    setSettingsOpen(true);
  }, []);

  /**
   * Start the FutureOS sign-in flow from anywhere in the shell.
   *
   * The account flow lives in the onboarding gate, and `show-onboarding` reopens
   * that gate in its reconnect mode — which auto-starts the device login instead
   * of showing the first-launch buttons. Reusing it keeps one entry point for
   * signing in (`AccountPage` and the remote views already do the same).
   */
  const handleSignIn = useCallback(() => {
    setModelSetupOpen(false);
    emitFutureEvent("show-onboarding", undefined);
  }, []);

  function handleSelectThread(thread: StoredThread) {
    cancelCouncilStartup();
    setSection(thread.mode === "workspace" ? "workspace" : "chat");
    setActiveThreadId(thread.id);
    setCenterMode("thread");
    setNewChatWorkspaceId(null);
    // Opening a conversation of *this* machine leaves the remote one. Without
    // this the remote conversation stays selected and the column keeps rendering
    // it (the remote branch is checked first), so clicking a local row appeared
    // to open the other machine's conversation — with the remote transcript.
    setActiveRemote(null);
  }

  /// Open the conversation a task run produced (from the Tasks panel).
  function handleOpenTaskThread(threadId: string) {
    cancelCouncilStartup();
    const thread = threads.find(candidate => candidate.id === threadId);
    if (thread) {
      handleSelectThread(thread);
      return;
    }
    // A run's conversation may not be in the local list yet (it was created by
    // the tick loop); refresh the catalog and open it by id.
    setSection("chat");
    setActiveThreadId(threadId);
    setCenterMode("thread");
    setNewChatWorkspaceId(null);
    // As in `handleSelectThread`: this is a local conversation.
    setActiveRemote(null);
    void refreshStore();
  }

  function handleSelectWorkspace(_workspace: StoredWorkspace, workspaceThreads: StoredThread[]) {
    const latestThread = workspaceThreads[0];
    setSection("workspace");
    setNewChatWorkspaceId(null);
    if (latestThread) {
      setActiveThreadId(latestThread.id);
      setCenterMode("thread");
    }
    else {
      setActiveThreadId(null);
      setCenterMode("thread");
    }
  }

  function handleOpenNewChat(workspaceId?: string) {
    // A workspace named by the caller (a workspace heading's "+") is an explicit
    // target. Anything else is the plain "new conversation", which opens on the
    // target the user created last: a workspace they keep working in should not
    // have to be picked again on every visit (see `newConversationTarget.ts`).
    const target = workspaceId
      ? { mode: "workspace" as const, workspaceId }
      : defaultNewConversationTarget(
          readNewConversationTarget(),
          id => userWorkspaces.some(workspace => workspace.id === id),
        );
    // The section follows the target so the rail highlights where the composer
    // is pointing, the same way the workspace "+" flow does.
    setSection(target.mode === "workspace" ? "workspace" : "chat");
    setNewChatWorkspaceId(target.workspaceId);
    setNewConversationMode(target.mode);
    setNewWorkspaceForm(null);
    setCenterMode("new-chat");
  }

  // Skills page 「试试」: pre-fill the new-chat composer with the `/skill` token
  // (restored as a pill), then open the new-chat screen.
  function handleTrySkill(skillName: string) {
    saveComposerDraft("new", { text: `/${skillName} ` });
    handleOpenNewChat();
  }

  // Apps page 「创建应用」: open the new-chat composer with the request
  // prefilled so the agent (with the app skill) can take it from there —
  // same hand-off the Skills page uses. New apps live in the shared apps
  // workspace (`~/.future/apps`); without one, leave the composer unbound so
  // the user chooses a workspace instead of inheriting the last one they used.
  function handleCreateApp() {
    saveComposerDraft("new", { text: tApps("createPrompt") });
    const appsWorkspace = userWorkspaces.find(workspace =>
      !workspace.archivedAt
      && (workspace.description === "FutureOS 应用" || workspace.name === "应用"),
    );
    if (appsWorkspace) {
      handleOpenNewChat(appsWorkspace.id);
      return;
    }
    setSection("chat");
    setNewChatWorkspaceId(null);
    setNewConversationMode("chat");
    setNewWorkspaceForm(null);
    setCenterMode("new-chat");
  }

  // Remote apps page 「创建应用」: open a new draft conversation on that
  // desktop with the same prompt, so the app is created on the machine whose
  // list the reader is looking at.
  function handleCreateAppOnRemote(desktopId: string) {
    saveRemoteComposerDraft(desktopId, "", { text: tApps("createPrompt") });
    startRemoteConversation(desktopId);
  }

  // Apps page in-page modification on a paired desktop: the host resolves the
  // app workspace and its bound conversation, then the request joins that
  // conversation's queue as an ordinary remote prompt. Failures surface as a
  // toast so a closed modify box never swallows the error.
  async function handleSendRemoteAppModify(desktopId: string, appId: string, content: string, attachments?: MessageAttachment[]) {
    try {
      await sendRemoteAppModify(desktopId, appId, content, attachments);
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: tApps("modifyFailed", { error: errorMessage(error) }),
        tone: "error",
      });
    }
  }

  // Apps page in-page modification composer: an app's directory is its
  // workspace (a Git repo) and its conversation lives in it. Reuse that
  // conversation unless its context has grown too long — then open a fresh one
  // in the same workspace. New conversations start on the default model chosen
  // in Settings (or the platform/agent default when none is chosen).
  async function handleSendAppModify(appId: string, content: string, attachments?: MessageAttachment[]) {
    let prepared: { workspace: StoredWorkspace; reusable: StoredThread | null } | null = null;
    try {
      const workspace = await ensureAppWorkspace(appId);
      const candidates = (await listThreads())
        .filter(thread =>
          thread.workspaceId === workspace.id
          && thread.appId === appId
          && thread.status === "active"
          && !thread.archivedAt,
        )
        .sort((left, right) =>
          (right.lastMessageAt ?? right.updatedAt ?? right.createdAt)
          - (left.lastMessageAt ?? left.updatedAt ?? left.createdAt),
        );
      const latest = candidates[0];
      const context = latest ? await appThreadContext(latest.id) : null;
      prepared = { workspace, reusable: latest && context && !context.tooLong ? latest : null };
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: tApps("modifyFailed", { error: errorMessage(error) }),
        tone: "error",
      });
      return;
    }
    if (prepared.reusable) {
      handleSelectThread(prepared.reusable);
      stagePromptForThread(prepared.reusable.id, content, attachments);
      return;
    }
    const modelId = (defaultModel ? modelKey(defaultModel) : "")
      || selectedModelId
      || defaultAgentModelId;
    const thinkingLevel = modelId === selectedModelId
      ? selectedThinkingLevel
      : modelThinkingLevel(modelId, visibleModelOptions);
    try {
      await startNewConversation({
        appId,
        content,
        ...(attachments && attachments.length > 0 ? { attachments } : {}),
        mode: "workspace",
        workspace: {
          id: prepared.workspace.id,
          label: prepared.workspace.name,
          path: prepared.workspace.path,
        },
        modelId,
        thinkingLevel,
      });
    }
    catch {
      // startNewConversation already reported the failure.
    }
  }

  /**
   * The rail's plain "new conversation": device first, then the conversation.
   *
   * Three answers, in the order they cost the reader:
   *
   * - **One machine on screen**: the picker above the list already names it, and
   *   that is the answer — asking again would be a dialog whose only content is
   *   what the button beside it says. This is the ordinary case and it creates
   *   straight away, on that machine.
   * - **One machine paired**: nothing to choose between, so nothing is asked.
   * - **The merged list with machines to choose from**: the machine *is* the
   *   question, so it is asked — in a dialog, because this is also what ⌘N does
   *   and a shortcut has no button to hang a menu under.
   *
   * A conversation started inside a workspace skips all of this
   * (`handleOpenNewChat(workspaceId)`): that workspace is a folder on this
   * machine's disk, and there is no question left to ask.
   */
  function handleNewConversationRequest() {
    if (deviceFilter.kind === "device") {
      if (deviceFilter.desktopId === null) {
        handleOpenNewChat();
        return;
      }
      startRemoteConversation(deviceFilter.desktopId);
      return;
    }
    // Only a machine that can take the work is something to choose between: a
    // machine that is offline, restarting, or driven by another paired device
    // would answer the tap and then refuse the first prompt.
    if (!remotePeers.some(peerDrivable)) {
      handleOpenNewChat();
      return;
    }
    setNewChatDeviceChoice(true);
  }

  // Skills page 「教我使用技能」: create the coach conversation (same flow as
  // the banner) with the platform coach prompt as the first message.
  function handleStartCoachConversation(content: string) {
    return startNewConversation({
      content,
      mode: "chat",
      modelId: selectedModelId || defaultAgentModelId,
      thinkingLevel: selectedThinkingLevel,
    });
  }

  // Settings → Providers: when a host CLI (codex/opencode/agy) is missing or
  // signed out, the button opens a conversation that installs it and signs in.
  function startCliAdapterSetup(adapter: CliAdapter) {
    setSettingsOpen(false);
    return startNewConversation({
      content: tSettings(`providers.${adapter}.setup.autoPrompt`),
      mode: "chat",
      modelId: selectedModelId || defaultAgentModelId,
      thinkingLevel: selectedThinkingLevel,
    });
  }

  // Workspace header "+" → always (re)open the create-workspace dialog, even if
  // we're already on the new-conversation view. The nonce forces a remount so a
  // previously-cancelled dialog reopens.
  function handleOpenNewWorkspace() {
    // A machine that can take work makes "which disk is this folder on?" the
    // first question: the form behind this button only browses *this*
    // computer. With nothing else able to answer there is nothing to choose,
    // and the form opens straight away as it always did.
    if (remotePeers.some(peer => peerStatus(peer) === "connected")) {
      setWorkspaceDeviceChoice(true);
      return;
    }
    openLocalWorkspaceForm();
  }

  /** The local half of the workspace "+": the form's picker browses this disk. */
  function openLocalWorkspaceForm() {
    setSection("workspace");
    setNewChatWorkspaceId(null);
    setNewConversationMode("workspace");
    setNewWorkspaceForm("open");
    setNewWorkspaceNonce(nonce => nonce + 1);
    setCenterMode("new-chat");
  }

  /**
   * The workspace "+" from a host's own list.
   *
   * The device picker above the list has already named the machine, so there is
   * no disk to choose: the form opens addressed to that host, the same answer
   * `handleNewConversationRequest` gives under the same filter.
   */
  function handleNewWorkspaceOnRemote(desktopId: string) {
    const peer = remotePeers.find(candidate => candidate.desktopId === desktopId);
    if (peer)
      setRemoteWorkspaceHost(peer);
  }

  /**
   * A workspace was just created on a host.
   *
   * The host's catalogue is re-read so the row shows under that machine, and
   * the user lands where the local flow leaves them: a composer in the new
   * workspace — a draft on the host, which creates the session when the first
   * prompt is sent.
   */
  function handleRemoteWorkspaceCreated(desktopId: string, workspace: RemoteWorkspaceRow) {
    setRemoteWorkspaceHost(null);
    void refreshRemotePeers();
    // The draft's chooser lists that host's workspaces, and the one just created
    // is not in the list it read — a workspace picked from a menu that does not
    // contain it would read as unnamed.
    void draftWorkspaces.reload();
    startRemoteConversation(desktopId, workspace.id);
  }

  async function handleAddWorkspace(input: WorkspaceCreateRequest) {
    const workspace = await createWorkspace(input);
    await refreshStore(activeThread?.id ?? undefined);
    return workspace;
  }

  /**
   * Delete a batch of conversations, each on the host that owns it.
   *
   * One command per conversation, because that is the host's own unit: its
   * `delete_session` takes a thread id and is idempotent, so a parent deleted
   * before its child (or a row another client already removed) is answered
   * rather than refused. A failure is reported with the host's reason and does
   * not stop the rest — a batch that half-deleted is still a batch to be honest
   * about, and the catalogue is re-read either way so the list shows what is
   * actually there.
   */
  async function handleDeleteRemoteConversations(rows: MergedConversation[]) {
    const failures: string[] = [];
    for (const row of rows) {
      if (!row.desktopId)
        continue;
      try {
        await deleteRemoteConversation(row.desktopId, { sessionId: row.id, threadId: row.threadId });
      }
      catch (error) {
        failures.push(`${row.title}: ${errorMessage(error)}`);
      }
    }
    await refreshRemotePeers();
    if (failures.length > 0) {
      emitFutureEvent("toast", {
        message: tRemotePeer("deleteFailed", { message: failures.join("; ") }),
        tone: "error",
      });
    }
    for (const row of rows) {
      if (row.desktopId)
        forgetRemoteConversation(row.desktopId, row.id);
    }
  }

  /**
   * Stop drawing a conversation that no longer exists.
   *
   * Both ways of deleting one land here. Only the batch did, which is why the
   * same delete behaved differently depending on how it was asked for: from a
   * row's own menu the conversation was really deleted on the host, its row went
   * out of the list, and the column went on drawing its history — nothing on
   * screen said it was gone.
   *
   * Decided here rather than inferred from the catalogue, because a host that
   * does not answer drops out of the catalogue too (`useRemotePeers` keeps only
   * the hosts that replied), and closing what the reader is reading because the
   * network blinked would be worse than the bug.
   */
  function forgetRemoteConversation(desktopId: string, sessionId: string) {
    if (activeRemote?.desktopId === desktopId && activeRemote.sessionId === sessionId) {
      setActiveRemote(null);
      setCenterMode("thread");
    }
  }

  async function handleRemoteConversationDeleted(conversation: MergedConversation) {
    if (conversation.desktopId)
      forgetRemoteConversation(conversation.desktopId, conversation.id);
    await refreshRemotePeers();
  }

  /**
   * Pin or unpin this machine's conversation **by id**.
   *
   * The panel addresses a cell by its key, and the cell it removes is one it may have
   * just taken out of the list it is drawing: the id is the stable handle, and the
   * store is what knows the current flag.
   */
  async function pinLocalThread(threadId: string, pinned: boolean) {
    await pinThread({ pinned, threadId });
    await refreshStore(activeThread?.id ?? undefined);
  }

  /**
   * Pin or unpin a host's conversation.
   *
   * The host's own route takes a **thread id** and refuses a session id, so the
   * catalogue is what turns the panel's key into an address; a host too old to report
   * one is reported rather than guessed at (`pinRemoteConversation` refuses).
   */
  async function pinRemoteSession(desktopId: string, sessionId: string, pinned: boolean) {
    const row = remoteCatalogs
      .find(catalog => catalog.desktopId === desktopId)
      ?.sessions
      .find(session => session.sessionId === sessionId);
    try {
      await pinRemoteConversation(desktopId, { sessionId, threadId: row?.threadId ?? null }, pinned);
    }
    catch (error) {
      emitFutureEvent("toast", { message: errorMessage(error), tone: "error" });
    }
    // Either way the catalogue is re-read: a pin the host refused leaves the row as it
    // was, and the panel should show that instead of assuming it worked.
    await refreshRemotePeers();
  }

  async function handleTogglePinThread(thread: StoredThread) {
    await pinThread({ threadId: thread.id, pinned: !thread.pinned });
    await refreshStore(thread.id);
  }

  // Workspace pinning is the same ordering flag as a conversation's: the
  // group menu toggles it and the rail re-sorts on the refreshed store.
  async function handleTogglePinWorkspace(workspace: StoredWorkspace) {
    await pinWorkspace({ workspaceId: workspace.id, pinned: !workspace.pinned });
    await refreshStore(activeThread?.id ?? undefined);
  }

  async function handleApprovalDecision(
    approval: StoredApprovalRequest,
    status: "approved" | "rejected",
  ) {
    await decideApproval(approval, status);
    await refreshStore(activeThread?.id ?? undefined);
  }

  async function handleRestoreThread(thread: StoredThread) {
    const restoredThread = await restoreThreadTree(thread.id);
    // Re-read the archived view too: a restored row leaves it.
    emitFutureEvent("archive-changed", undefined);
    await refreshStore(restoredThread.id);
    setSection(restoredThread.mode === "workspace" ? "workspace" : "chat");
    setCenterMode("thread");
  }

  /**
   * Show the archive guide: the pulse on the entry plus its coachmark.
   *
   * One-time per installation, which the flag decides — but "one-time" must not
   * mean "unrecoverable", so the archived view can ask for it again (see
   * `onShowArchiveGuide` below). A manual re-show writes nothing: the flag is
   * already set.
   */
  function showArchiveGuide() {
    setArchiveGuideVisible(true);
    setArchivePulse(true);
    window.setTimeout(setArchivePulse, 2900, false);
    window.setTimeout(setArchiveGuideVisible, 8000, false);
  }

  /**
   * The first-archive trigger: teach it once, then never again.
   *
   * The flag is app settings (the same path `skillIntroDismissed` uses),
   * written when the guide is shown rather than when it is dismissed, so a
   * crash mid-bubble cannot teach it twice.
   */
  function handleFirstArchive() {
    if (appSettings.archiveGuideSeen)
      return;
    void changeSettings({ archiveGuideSeen: true });
    showArchiveGuide();
  }

  function handleCleanupNoticeConfirmed() {
    void changeSettings({ archiveRunLogNoticeSeen: true });
  }

  function handleOpenArchiveSettings() {
    // Archiving and the storage pass share one page, so the "view archive
    // settings" affordance lands on it directly instead of on a page whose
    // other rows have nothing to do with archiving.
    setSettingsTab("storage");
    setSettingsOpen(true);
  }

  /**
   * Archive a workspace, after asking about anything still running.
   *
   * A workspace archive is one click in the rail, so the question has to be the
   * click's answer rather than a refusal toast: the reader either cancels or
   * chooses to stop the running conversations first. The activity read is the
   * backend's own — runs this store recorded plus runs another client started —
   * so the number the dialog names is the number the archive would refuse on.
   */
  async function handleArchiveWorkspace(workspace: StoredWorkspace) {
    let running: StoredThread[] = [];
    try {
      const active = await listActiveThreads();
      running = active.filter(thread => thread.workspaceId === workspace.id);
    }
    catch {
      // The archive still refuses a running member by name; the dialog is the
      // nicer path, not the only guard.
    }
    const cleanupNotice = appSettings.archiveRunLogCleanup && !appSettings.archiveRunLogNoticeSeen;
    if (running.length > 0 || cleanupNotice) {
      setArchiveWorkspaceDialog({ cleanupNotice, error: null, running, submitting: false, workspace });
      return;
    }
    try {
      await archiveWorkspaceNow(workspace);
    }
    catch (error) {
      emitFutureEvent("toast", { message: errorMessage(error), tone: "error" });
    }
  }

  /** The workspace write itself, shared by the plain and the stop-first path. */
  async function archiveWorkspaceNow(workspace: StoredWorkspace) {
    await archiveWorkspace(workspace.id);
    if (appSettings.archiveRunLogCleanup && !appSettings.archiveRunLogNoticeSeen)
      handleCleanupNoticeConfirmed();
    handleFirstArchive();
    emitFutureEvent("archive-changed", undefined);
    // The workspace takes its conversations with it, and none of them was
    // archived itself — every member keeps its status, so no listing can say
    // the open one is gone. Naming the workspace is what moves the column off
    // a conversation whose rail entry just disappeared (see
    // `RefreshStoreOptions.archivedWorkspaceIds`).
    await refreshStore(undefined, { archivedWorkspaceIds: [workspace.id] });
  }

  /** Stop the workspace's running conversations, then archive it. */
  async function confirmArchiveWorkspace() {
    if (!archiveWorkspaceDialog || archiveWorkspaceDialog.submitting)
      return;
    const dialog = archiveWorkspaceDialog;
    setArchiveWorkspaceDialog(current => current ? { ...current, error: null, submitting: true } : current);
    try {
      await stopThreads(dialog.running.map(thread => thread.id));
      await archiveWorkspaceNow(dialog.workspace);
      setArchiveWorkspaceDialog(null);
    }
    catch (error) {
      setArchiveWorkspaceDialog(current =>
        current
          ? { ...current, error: errorMessage(error), submitting: false }
          : current,
      );
    }
  }

  async function handleRestoreWorkspace(workspace: StoredWorkspace) {
    try {
      await restoreWorkspace(workspace.id);
      emitFutureEvent("archive-changed", undefined);
      // No options: restoring re-lists every conversation the folder showed —
      // the ones it was hiding and the ones shelved on their own — so one
      // refresh is the whole answer.
      await refreshStore();
    }
    catch (error) {
      emitFutureEvent("toast", { message: errorMessage(error), tone: "error" });
    }
  }

  /**
   * Restore a batch of archived conversations.
   *
   * Each selection is its own tree (the backend restores a tree from any
   * member), so a batch is a loop of tree restores; the archived view is
   * re-read once at the end, not once per row.
   */
  async function restoreArchivedThreads(threads: StoredThread[]) {
    const failures: string[] = [];
    for (const thread of threads) {
      try {
        await restoreThreadTree(thread.id);
      }
      catch (error) {
        failures.push(`${thread.title}: ${errorMessage(error)}`);
      }
    }
    emitFutureEvent("archive-changed", undefined);
    await refreshStore();
    if (failures.length > 0) {
      emitFutureEvent("toast", { message: failures[0]!, tone: "error" });
    }
  }

  /** Open a shelved conversation read-only (its banner carries the restore). */
  function handleOpenArchivedThread(thread: StoredThread) {
    cancelCouncilStartup();
    selectThread(thread);
    setSection(thread.mode === "workspace" ? "workspace" : "chat");
    setCenterMode("thread");
    setActiveRemote(null);
  }

  function handleToggleLeftPanel() {
    // Below the two-column floor the rail has nowhere to open into, so the
    // toggle must not commit "collapsed" as the user's preference — the rail
    // would then stay hidden after the window grows back.
    if (!canShowLeftPanel(windowWidth))
      return;
    setLeftOverlayOpen(false);
    setLeftExpanded(expanded => !expanded);
  }

  function handlePreviewLeftPanel(open: boolean) {
    if (showLeftPanel)
      return;
    setLeftOverlayOpen(open);
  }

  function handleToggleRightPanel() {
    // Same question as the left rail's toggle, answered with the drawer: below
    // the three-column floor there is no column to open, and going silent
    // would leave the panel's button doing nothing. The drawer takes no layout
    // space, so the conversation keeps its floor while the panel is on screen.
    if (rightPanelAvailable)
      setRightExpanded(value => !value);
    else
      setRightDrawerOpen(value => !value);
  }

  const remoteTimeline = useRemoteTimeline(
    activeRemote?.desktopId ?? null,
    activeRemote?.sessionId ?? null,
    activeRemote !== null,
  );
  const remoteApprovals = useRemoteApprovals(
    activeRemote?.desktopId ?? null,
    activeRemote?.sessionId ?? null,
  );
  // The conversation's model and thinking level, which the *host* owns.
  // Enabled whenever a remote conversation is on screen — *including* a draft.
  // A draft has no session to read, but it still needs the host's catalogue (the
  // model picker was empty, and so disabled) and the level a new conversation
  // will run with, and both travel with the first prompt. This used to require a
  // session id, which is exactly why a draft offered neither.
  const remoteSettings = useRemoteConversationSettings(
    activeRemote?.desktopId ?? null,
    activeRemote?.sessionId ?? null,
    activeRemote !== null,
    // The timeline has already read this conversation's `get_state` — it must,
    // for the run in flight — and the model and thinking level are the same
    // reply. Handing it over is what keeps an open from spending two of them,
    // which is one more than the phone spends on the same conversation.
    remoteTimeline.sessionState,
  );

  /**
   * Skill recommendation for a remote conversation, from that host.
   *
   * The same hook this app's own composer uses, with the data pointed at the
   * host and the catalogue read from there — so the trigger rules are the ones
   * that were tuned, not a second set written for this path.
   *
   * `sessionStatus: "unavailable"` / `balance: null` is this hook's own way of
   * saying "the account state is not knowable here": it is the paired
   * computer's account that matters, this machine cannot read it, and the host
   * answers "no recommendation" when its own account cannot produce one.
   */
  /**
   * That machine's own choice-card switch. Read here rather than in the
   * transcript because it is a fact about the *host*: it also decides whether
   * that machine's agent is taught the fence, so its conversations draw what it
   * allows, whatever this machine's Settings says.
   */
  const remoteChoiceCards = useRemoteChoiceCards(activeRemote?.desktopId ?? "");
  const remoteSkillRecommend = useRemoteSkillRecommend(activeRemote?.desktopId ?? "");
  const remoteCatalog = useRemoteSkillCatalog(
    activeRemote?.desktopId ?? "",
    remoteSkillRecommend,
  );
  const remoteSkillSource = useMemo(
    () => remoteSkillRecoSource(activeRemote?.desktopId ?? ""),
    [activeRemote?.desktopId],
  );
  const remoteSkillReco = useSkillRecommendation({
    balance: null,
    catalog: remoteCatalog,
    enabled: remoteSkillRecommend,
    sessionStatus: "unavailable",
    source: remoteSkillSource,
  });
  /**
   * The card's install, on the machine the card is about.
   *
   * The recommender names a skill but never a version, so the version comes
   * from that host's own catalogue — and a catalogue that does not publish one
   * cannot be installed from here.
   */
  const installRecommended = useCallback((card: { name: string }) => {
    const desktopId = activeRemote?.desktopId;
    const version = desktopId
      ? remoteCatalog.catalogue.find(entry => entry.id === card.name)?.version
      : undefined;
    if (!desktopId || !version)
      return Promise.resolve(false);
    return installRemoteSkill(desktopId, card.name, version)
      .then(() => {
        // The card was chosen from a candidate set that no longer exists once it
        // is installed, so the catalogue is re-read.
        remoteCatalog.reload();
        return true;
      })
      .catch(() => {
        // The card stays up and the draft is not sent: the message was written
        // for a skill that is not there.
        return false;
      });
  }, [activeRemote, remoteCatalog]);
  const remoteSkillRecommendation = useMemo(() => ({
    card: remoteSkillReco.state.recommendation,
    onDismiss: remoteSkillReco.dismiss,
    onEvaluate: remoteSkillReco.evaluate,
    onInstall: installRecommended,
  }), [
    remoteSkillReco.state.recommendation,
    remoteSkillReco.dismiss,
    remoteSkillReco.evaluate,
    installRecommended,
  ]);
  /**
   * What the open conversation is called, and where it lives on its host.
   *
   * Read from the host's catalogue — that is the authority — and remembered
   * past the moment the catalogue stops carrying it, which is what another
   * device taking the machine over does to every row of that host (see
   * `remoteConversationIdentity`). A failed read is the other case: it empties
   * the rows for a round, and it must not rename the conversation either.
   */
  const remoteIdentitiesRef = useRef<RemoteIdentityMemory>(new Map());
  const activeRemoteContext = useMemo(() => {
    // Idempotent (a re-render rewrites the same titles), and display-only: the
    // catalogue's own row is still what wins whenever there is one.
    rememberRemoteIdentities(remoteCatalogs, remoteIdentitiesRef.current);
    return activeRemote
      ? remoteConversationIdentity(remoteCatalogs, activeRemote, remoteIdentitiesRef.current)
      : null;
  }, [activeRemote, remoteCatalogs]);
  /**
   * The workspace a remote draft is in, named as the host names it.
   *
   * A draft has no catalogue row, so `activeRemoteContext` cannot supply this —
   * the chooser's own read of that host's workspaces does, which is why the read
   * lives here at the shell rather than inside the menu. `null` while the list
   * has not arrived (or when the draft has no workspace), and the header then
   * leaves the badge off rather than drawing an id.
   */
  const draftWorkspace = remoteDraft?.workspaceId
    ? (draftWorkspaces.rows.find(row => row.id === remoteDraft.workspaceId) ?? null)
    : null;
  /**
   * That host's conversations, for the remote composer's `#` menu.
   *
   * The same snapshot the list is drawn from, so a reference can point at any
   * conversation the reader can see, including one this client never opened —
   * and without a second request to the host while a draft is being typed.
   */
  const remoteConversations = useMemo(
    () => (activeRemote
      ? remoteCatalogs.find(catalog => catalog.desktopId === activeRemote.desktopId)?.sessions ?? []
      : []),
    [remoteCatalogs, activeRemote],
  );
  /**
   * Whether the open conversation is shelved on its host.
   *
   * Read from that host's catalogue row, which carries the flag for the
   * conversation itself and for its workspace. `false` when there is no row (a
   * draft, or a catalogue round that has not landed): the composer stays as it
   * was, and the host's own refusal is the backstop.
   */
  const activeRemoteArchived = useMemo(() => {
    if (!activeRemote)
      return false;
    const catalog = remoteCatalogs.find(entry => entry.desktopId === activeRemote.desktopId);
    return catalog?.sessions.find(session => session.sessionId === activeRemote.sessionId)?.archived === true;
  }, [activeRemote, remoteCatalogs]);

  /**
   * Ask a host to compact a conversation's context.
   *
   * Resolving here means the host *accepted* it. What follows — commit, failure,
   * or nothing to do — arrives as the host's own events, which is why the
   * transcript is re-read afterwards: the checkpoint that comes out of a
   * committed compaction is content, and waiting for a later open to show it
   * would make the action look like it did nothing.
   */
  async function compactRemoteConversationOn(desktopId: string, sessionId: string) {
    if (!sessionId)
      return;
    try {
      await compactRemoteConversation(desktopId, sessionId);
      await remoteTimeline.refresh();
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: tRemotePeer("compactFailed", { message: errorMessage(error) }),
        tone: "error",
      });
    }
  }

  /**
   * Resume a failed run on a host.
   *
   * A continuation re-runs the same turn with what it already had — including any
   * attachment it carried — which is why nothing is re-sent here. The transcript
   * is re-read afterwards so the resumed turn appears as it did before.
   */
  async function continueRemoteRunOn(desktopId: string, sessionId: string, runId: string) {
    try {
      // Queue the continuation through the outbox so an unreachable host does
      // not lose the user's request; it will be retried automatically.
      await sendRemoteContinuation(desktopId, sessionId, runId);
      await remoteTimeline.refresh();
      await refreshRemotePeers();
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: tRemotePeer("continueFailed", { message: errorMessage(error) }),
        tone: "error",
      });
    }
  }

  function openRemoteConversation(conversation: MergedConversation) {
    if (conversation.desktopId === null)
      return;
    setActiveRemote({ desktopId: conversation.desktopId, sessionId: conversation.id, workspaceId: null });
    setSection("chat");
    // The mirror of `handleSelectThread`: opening a remote conversation leaves
    // the local one, and it has to actually be *shown* — a draft left in the
    // column would otherwise keep the new-chat screen up over it.
    setActiveThreadId(null);
    setCenterMode("thread");
    setNewChatWorkspaceId(null);
  }

  /**
   * Open one of a paired computer's conversations from its ids.
   *
   * The same destination as opening a row, for callers that have the ids rather
   * than a row — a task run names its conversation by session id.
   */
  function openRemoteSession(desktopId: string, sessionId: string) {
    setActiveRemote({ desktopId, sessionId, workspaceId: null });
    setSection("chat");
    setActiveThreadId(null);
    setCenterMode("thread");
    setNewChatWorkspaceId(null);
  }

  /**
   * Branch a remote conversation at a settled turn and open the child.
   *
   * The host owns the fork; the ack's ids are the only way to know the child, so
   * the child is opened from them (not guessed). `forkable` is false when the
   * turn is not persisted on that host yet — reported instead of sent, because
   * the host would resolve the id against its store and refuse, and its refusal
   * ("Fork source thread could not be loaded") describes a bug rather than the
   * situation the user is in.
   */
  async function forkRemoteConversationAt(desktopId: string, sessionId: string, sourceEntryId: string, forkable: boolean) {
    if (!forkable) {
      emitFutureEvent("toast", { message: tRemotePeer("forkNotSaved"), tone: "error" });
      return;
    }
    try {
      const child = await forkRemoteConversation(desktopId, sessionId, sourceEntryId);
      await refreshRemotePeers();
      setActiveRemote({ desktopId, sessionId: child.sessionId, workspaceId: null });
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: tRemotePeer("forkFailed", { message: errorMessage(error) }),
        tone: "error",
      });
    }
  }

  /**
   * A conversation that does not exist yet on a host.
   *
   * The empty session id *is* the request: the host creates the thread and
   * answers with the ids it chose. A draft is therefore not an error state to
   * guard against — it is the only way to start a conversation remotely, since
   * the client cannot mint a host-side session id.
   */
  function startRemoteConversation(desktopId: string, workspaceId: string | null = null) {
    setActiveRemote({ desktopId, sessionId: "", workspaceId });
    setSection("chat");
    // A draft on a machine is still "a conversation in the column": without
    // this, asking for one from the new-chat screen left that screen up and the
    // machine's composer was never shown.
    setActiveThreadId(null);
    setCenterMode("thread");
    setNewChatWorkspaceId(null);
  }

  /**
   * Ask `desktopId` to let this computer drive it, then re-read the machine.
   *
   * One command, two places that send it: the device picker's row and the notice
   * in a conversation the machine no longer serves. The re-read starts here so
   * the list and composer do not wait for the next poll, but it is not awaited:
   * it reads every connected host's catalogue, each read retried up to three
   * command timeouts, and the takeover itself has already answered. Holding the
   * caller's pending state on that would leave the button that asked looking
   * stuck long after control moved.
   *
   * A refusal is the caller's to report: the host went away, or another device
   * moved first, and neither is this function's to assume.
   */
  async function takeOverRemotePeer(desktopId: string) {
    await takeoverRemotePeer(desktopId);
    void refreshRemotePeers();
  }

  // ---- Keyboard shortcuts ---------------------------------------------
  // One listener for the whole window, and the commands that are the *shell's*
  // own: navigation, apps, settings. Everything that belongs to a view — the
  // transcript's find bar, the composer's caret, the rail's row order, a run's
  // interrupt — is registered by that view while it is mounted (see
  // `features/keyboard`), which is also what makes a command unavailable
  // instead of silently inert.
  useShortcutDispatcher();
  // Nothing on the onboarding gate: there is no conversation, no rail and no
  // settings page to reach yet.
  const shortcutsLive = !showGate;
  // ⌘N is the rail's "new conversation" button under a different name, so it
  // asks the same question — a shortcut that made something on a machine other
  // than the one on screen was wrong for the same reason the button was.
  useCommand("chat.new", () => handleNewConversationRequest(), shortcutsLive);
  useCommand("vibe.toggle", () => {
    if (vibeOpen)
      closeVibe();
    else
      setVibeOpen(true);
  }, shortcutsLive);
  useCommand("panel.left", handleToggleLeftPanel, shortcutsLive);

  // Stable entry points for the memoised apps view. The shell re-renders on
  // every streamed chunk and unrelated state change; passing freshly created
  // closures would defeat `memo(AppsView)` and reconcile the kept-alive app
  // frames on each of those renders. The refs always point at the latest
  // closures, so behaviour is identical.
  const appActionsRef = useRef({
    create: handleCreateApp,
    createOnRemote: handleCreateAppOnRemote,
    modify: handleSendAppModify,
    modifyRemote: handleSendRemoteAppModify,
    toggle: handleToggleLeftPanel,
  });
  appActionsRef.current = {
    create: handleCreateApp,
    createOnRemote: handleCreateAppOnRemote,
    modify: handleSendAppModify,
    modifyRemote: handleSendRemoteAppModify,
    toggle: handleToggleLeftPanel,
  };
  const handleCreateAppAction = useCallback(() => appActionsRef.current.create(), []);
  const handleCreateAppOnRemoteAction = useCallback(
    (desktopId: string) => appActionsRef.current.createOnRemote(desktopId),
    [],
  );
  const handleSendAppModifyAction = useCallback(
    (appId: string, content: string, attachments?: MessageAttachment[]) =>
      appActionsRef.current.modify(appId, content, attachments),
    [],
  );
  const handleSendRemoteAppModifyAction = useCallback(
    (desktopId: string, appId: string, content: string, attachments?: MessageAttachment[]) =>
      appActionsRef.current.modifyRemote(desktopId, appId, content, attachments),
    [],
  );
  const handleToggleLeftPanelAction = useCallback(() => appActionsRef.current.toggle(), []);
  useCommand("panel.right", handleToggleRightPanel, shortcutsLive && !hideRightPanel);
  useCommand("settings.open", () => {
    setSettingsTab("appearance");
    setSettingsOpen(true);
  }, shortcutsLive);
  // The same dialog on the page that edits the binds — what `⌘/` points at. A
  // separate command rather than a flag on `settings.open`: two intents, two
  // rebindable keys, and `⌘,` keeps opening the page it always did.
  useCommand("shortcuts.settings", () => {
    setSettingsTab("shortcuts");
    setSettingsOpen(true);
  }, shortcutsLive);
  useCommand("section.chat", () => handleSectionChange("chat"), shortcutsLive);
  useCommand("section.workspace", () => handleSectionChange("workspace"), shortcutsLive);
  useCommand("section.skill", () => handleSectionChange("skill"), shortcutsLive);
  useCommand("section.tasks", () => handleSectionChange("tasks"), shortcutsLive);
  useCommand("section.remote", () => handleSectionChange("remote"), shortcutsLive);
  useCommand("palette.open", () => setPaletteOpen(true), shortcutsLive);
  useCommand("shortcuts.help", () => setCheatSheetOpen(true), shortcutsLive);

  /**
   * What the command palette offers.
   *
   * Built here rather than inside the dialog because only the shell knows which
   * conversations, workspaces and machines exist. Two rules shape it:
   *
   * - **A command with no handler is not listed**, but that question is answered
   *   by the palette at the moment it opens (`hasCommandHandler`), not here: the
   *   handlers this shell registers are installed by an effect, so a list built
   *   during the first render would be a list of nothing.
   * - **The palette's own two commands are left out.** Nothing is more confusing
   *   than a "command palette" entry inside the command palette.
   */
  const paletteCommands = useMemo<PaletteCommand[]>(
    () => COMMANDS
      .filter(spec => spec.category !== "palette")
      .map(spec => ({
        aliases: tShortcuts(`keywords.${spec.id}`, { defaultValue: [], returnObjects: true }) as unknown as string[],
        category: spec.category,
        id: spec.id,
        label: tShortcuts(`commands.${spec.id}`),
      })),
    [tShortcuts],
  );

  const paletteTargets = useMemo<PaletteTarget[]>(() => {
    const workspaceNames = new Map(workspaces.map(workspace => [workspace.id, workspace.name]));
    const peerNames = new Map(remotePeers.map(peer => [peer.desktopId, peer.name]));
    const local: PaletteTarget[] = threads
      .filter(thread => thread.status !== "deleted")
      .map(thread => ({
        key: `local:${thread.id}`,
        kind: "conversation",
        run: () => handleSelectThread(thread),
        subtitle: thread.mode === "chat"
          ? t("activityRail.chat")
          : workspaceNames.get(thread.workspaceId) ?? undefined,
        title: thread.title,
      }));
    const remote: PaletteTarget[] = remoteCatalogs.flatMap(catalog => catalog.sessions.map(session => ({
      key: `remote:${catalog.desktopId}:${session.sessionId}`,
      kind: "conversation" as const,
      run: () => openRemoteSession(catalog.desktopId, session.sessionId),
      subtitle: [peerNames.get(catalog.desktopId), session.workspaceName ?? undefined]
        .filter(Boolean)
        .join(" · ") || undefined,
      title: session.title,
    })));
    const workspaceTargets: PaletteTarget[] = workspaces
      .filter(workspace => workspace.kind === "user")
      .map(workspace => ({
        key: `workspace:${workspace.id}`,
        kind: "workspace",
        run: () => handleSelectWorkspace(
          workspace,
          threads
            .filter(thread => thread.workspaceId === workspace.id && thread.status === "active")
            .sort((left, right) => right.updatedAt - left.updatedAt),
        ),
        subtitle: workspace.path,
        title: workspace.name,
      }));
    const appTargets: PaletteTarget[] = appSettings.appsEnabled
      ? [
          ...(apps.snapshot?.apps ?? []).flatMap((app): PaletteTarget[] => {
            const open: PaletteTarget = {
              aliases: app.description ? [app.description] : undefined,
              icon: app.icon ?? undefined,
              key: `app:${app.id}`,
              kind: "app",
              run: () => handleOpenAppFromPalette(app.id),
              subtitle: app.description ?? undefined,
              title: app.title,
            };
            if (app.status !== "ok" || app.draft || !app.actions?.length)
              return [open];
            const actions = app.actions.map((action): PaletteTarget => ({
              aliases: [action.description, action.id, app.title].filter((value): value is string => Boolean(value)),
              icon: app.icon ?? undefined,
              key: `app-action:${app.id}:${action.id}`,
              kind: "app",
              run: () => requestAppAction(app.title, action, () => handleRunAppAction(app.id, action.id)),
              subtitle: [tPalette("sources.action", { app: app.title }), action.description]
                .filter((value): value is string => Boolean(value))
                .join(" · "),
              title: action.title || action.id,
            }));
            return [open, ...actions];
          }),
          ...remotePeers.flatMap((peer): PaletteTarget[] => {
            // A disconnected host or one without `apps_v1` has nothing the
            // palette can open; an empty/error list simply contributes no rows.
            if (!peer.connected || !peer.features.includes("apps_v1"))
              return [];
            const snapshot = remoteApps.snapshots[peer.desktopId];
            if (!snapshot)
              return [];
            const desktop = peer.name || peer.desktopId;
            const source = tPalette("sources.remote", { desktop });
            return snapshot.apps.flatMap((app): PaletteTarget[] => {
              const open: PaletteTarget = {
                aliases: [app.description, desktop].filter((value): value is string => Boolean(value)),
                icon: app.icon ?? undefined,
                key: `remote-app:${peer.desktopId}:${app.id}`,
                kind: "app",
                run: () => handleOpenAppFromPalette(app.id, peer.desktopId),
                subtitle: [source, app.description].filter(Boolean).join(" · ") || undefined,
                title: app.title,
              };
              if (app.status !== "ok" || app.draft || !app.actions?.length)
                return [open];
              const actions = app.actions.map((action): PaletteTarget => ({
                aliases: [action.description, action.id, app.title, desktop]
                  .filter((value): value is string => Boolean(value)),
                icon: app.icon ?? undefined,
                key: `remote-app-action:${peer.desktopId}:${app.id}:${action.id}`,
                kind: "app",
                run: () => requestAppAction(`${app.title} · ${desktop}`, action, () => handleRunRemoteAppAction(peer.desktopId, app.id, action.id)),
                subtitle: [source, action.description]
                  .filter((value): value is string => Boolean(value))
                  .join(" · "),
                title: action.title || action.id,
              }));
              return [open, ...actions];
            });
          }),
        ]
      : [];
    return [...local, ...remote, ...workspaceTargets, ...appTargets];
    // The handlers are stable in what they do (they read current state through
    // setters and refs), and listing them would rebuild this list — and with it
    // every row's identity — on every render of a shell that re-renders on every
    // poll tick and every streaming push.
    // eslint-disable-next-line react/exhaustive-deps
  }, [
    appSettings.appsEnabled,
    apps.snapshot,
    handleOpenAppFromPalette,
    handleRunAppAction,
    handleRunRemoteAppAction,
    requestAppAction,
    remoteApps.snapshots,
    remoteCatalogs,
    remotePeers,
    tPalette,
    threads,
    workspaces,
  ]);

  const activityRailProps = {
    active: section,
    activeThreadId: centerMode === "new-chat" ? null : activeThreadId,
    appsEnabled: appSettings.appsEnabled,
    councilEnabled: council.enabled,
    councilNewBriefs: council.newBriefs,
    remotePeers,
    remoteCatalogs,
    remoteSessionsRemaining,
    onLoadMoreRemoteSessions: loadMoreRemoteSessions,
    deviceFilter,
    onChangeDeviceFilter: setDeviceFilter,
    onOpenRemoteConversation: openRemoteConversation,
    onRenameRemoteConversation: setRemoteRename,
    onRenameRemoteWorkspace: setRemoteWorkspaceRename,
    onNewChatOnRemote: (desktopId: string, workspaceId: string | null) => startRemoteConversation(desktopId, workspaceId),
    onNewWorkspaceOnRemote: handleNewWorkspaceOnRemote,
    onRemoteConversationsChanged: () => void refreshRemotePeers(),
    // The device picker's own takeover: the same `takeover` command the Remote
    // page sends, then a re-read so the machine's rows appear in the merged list
    // the picker sits above (the host's `control` push would get there a poll
    // later at the latest, but the list is right there under the button).
    onTakeControlRemote: takeOverRemotePeer,
    onManageDesktops: () => handleSectionChange("remote"),
    activeRemoteKey: activeRemote
      ? `${activeRemote.desktopId}::${activeRemote.sessionId}`
      : null,
    hasUpdate,
    threads,
    recentThreadIds,
    threadRunStatuses,
    threadStreamingStatuses,
    unreadThreadIds,
    workspaces,
    onChange: handleSectionChange,
    onOpenModels: handleOpenModels,
    // The rail's create controls: a plain new conversation asks which machine
    // first (`handleNewConversationRequest`); one started inside a workspace
    // names its machine already — that folder is on this disk.
    onNewChat: (workspaceId?: string) => {
      if (workspaceId) {
        handleOpenNewChat(workspaceId);
        return;
      }
      handleNewConversationRequest();
    },
    onNewWorkspace: handleOpenNewWorkspace,
    onBatchDeleteThreads: openBatchDelete,
    onDeleteRemoteConversations: handleDeleteRemoteConversations,
    onRemoteConversationDeleted: handleRemoteConversationDeleted,
    onDeleteThread: openDelete,
    onRenameThread: openRename,
    onDeleteWorkspace: openWorkspaceDelete,
    // The shelf's own delete: the two lists take opposite halves of a workspace
    // that sits in both, so the click has to name which one it came from.
    onDeleteArchivedWorkspace: (workspace: StoredWorkspace) => openWorkspaceDelete(workspace, "archived"),
    onRenameWorkspace: openWorkspaceRename,
    onTogglePinWorkspace: handleTogglePinWorkspace,
    onRestoreThread: handleRestoreThread,
    onArchiveThread: requestArchive,
    onArchiveWorkspace: handleArchiveWorkspace,
    onRestoreWorkspace: handleRestoreWorkspace,
    onOpenArchivedThread: handleOpenArchivedThread,
    onBatchArchiveThreads: archiveThreads,
    onBatchRestoreThreads: restoreArchivedThreads,
    archiveGuide: {
      visible: archiveGuideVisible,
      onDismiss: () => setArchiveGuideVisible(false),
      onView: () => {
        setArchiveGuideVisible(false);
        setSection("chat");
      },
    },
    archivePulse,
    // Development only: the rail renders the link only when Vite's DEV flag is
    // set, so a released build cannot reach this handler.
    onShowArchiveGuide: DEV ? showArchiveGuide : undefined,
    ensureThreadScope: ensureScope,
    loadRemainingThreadScope: loadRemaining,
    threadScopeHasMore: scopeHasMore,
    threadScopeLoading: scopeLoading,
    threadScopeRemaining: scopeRemaining,
    onSelectWorkspace: handleSelectWorkspace,
    onSelectThread: handleSelectThread,
    onTogglePinThread: handleTogglePinThread,
    onToggleExpanded: handleToggleLeftPanel,
    remoteIndicator,
    futureBalance,
    futureSessionStatus,
    userEmail: futureEmail,
    communityEdition,
    // Only a live plan is a subscription here; a lapsed one belongs to the
    // renewal flow on the account page, not to this menu.
    futureSubscription: futureSubscription?.active ? futureSubscription : null,
    onRecharge: handleRecharge,
    onOpenSubscription: handleOpenSubscription,
    onOpenUpdate: handleOpenUpdate,
    skillIntroDismissed: appSettings.skillIntroDismissed,
    onDismissSkillIntro: () => void changeSettings({ skillIntroDismissed: true }),
  };

  /**
   * Switch the approval tier: for the conversation on screen, and for new ones.
   *
   * The chip draws the live Agent session's own tier, so writing only the
   * settings store left an existing conversation's control frozen at its old
   * value — reported as "切换成其他等级，切换无效，选项没有变化". Measured again after the
   * host started applying the tier to that session directly: the choice did
   * reach the gate (the next message ran with it) but the chip still showed the
   * old mode until that message was sent, because it waits for a state read and
   * the value only changed on the machine's next prompt.
   *
   * So the press updates the chip first — the reader's choice, which is also
   * what the next prompt sends — and the machine's own answer then corrects it
   * if it kept something else (an unenforceable sandbox is downgraded, never
   * claimed). A failed round trip leaves the choice showing: the preference is
   * durable and the next prompt applies it anyway.
   */
  const changeApprovalTier = useCallback((value: ApprovalTier) => {
    const conversation = activeThread?.agentSessionId ? activeThread : null;
    // The reader's choice is written first, and synchronously: it is what the
    // chip draws (the setting) and what the next prompt sends, so the control
    // answers the press itself instead of waiting on a round trip.
    void changeSettings({ approvalTier: value });
    if (!conversation)
      return;
    // Then the conversation is told, so the gate follows now rather than at the
    // next message. Its answer is the machine's own verdict (an unenforceable
    // sandbox is downgraded, never claimed) and is what the setting becomes.
    void applyThreadApprovalTier(conversation.id, value)
      .then((applied) => {
        const tier = isApprovalTier(applied?.approvalTier) ? applied.approvalTier : value;
        if (tier !== value)
          void changeSettings({ approvalTier: tier });
        // Only after the machine was told is its own state worth re-reading.
        revalidateAgentState(conversation.id);
      })
      // A failed round trip keeps the stored choice, which the next prompt
      // applies anyway. No re-read here: asking the machine what tier it is on
      // would answer with the old one and undo what the reader just chose.
      .catch(() => undefined);
  }, [activeThread, changeSettings]);
  /**
   * What a panel cell's conversation view needs from the shell.
   *
   * Built here because only the shell has it: the agent connection, the model
   * catalog, the approval tier, the composer's mention list. Memoized on those,
   * not on `activeThread*`, so a cell never remounts — or re-reads its history —
   * because the *main window's* selection moved.
   */
  const vibeView: VibeThreadViewProps = useMemo(() => ({
    agentConnection,
    approvalTier: appSettings.approvalTier,
    futureBalance,
    futureSessionStatus,
    loadingStore,
    modelId: activeThreadModelId,
    modelOptions: visibleModelOptions,
    onChangeApprovalTier: value => void changeApprovalTier(value),
    // A decision is persisted by the panel's own queue; this only brings the
    // shell's view back in step with it.
    onApprovalDecided: () => void refreshStore(activeThread?.id ?? undefined),
    onForked: (threadId: string) => void refreshStore(threadId),
    onModelChange: changeModel,
    onOpenAccount: handleOpenAccount,
    onOpenModels: handleOpenModels,
    onOpenProviders: handleOpenProviders,
    onRetryAgentConnection: () => void refreshAgentModels(),
    onSignIn: handleSignIn,
    onThinkingLevelChange: changeThinkingLevel,
    sessionMentions,
    skillRecommend: appSettings.skillRecommend,
    thinkingLevel: activeThinkingLevel,
    // A cell's own activity refresh: no thread id, so the store reloads whatever
    // it considers current instead of pinning the shell's selection.
    onThreadActivity: () => void refreshStore(activeThread?.id ?? undefined),
  }), [
    activeThinkingLevel,
    activeThreadModelId,
    activeThread?.id,
    agentConnection,
    appSettings.approvalTier,
    appSettings.skillRecommend,
    changeApprovalTier,
    changeModel,
    changeThinkingLevel,
    futureBalance,
    futureSessionStatus,
    handleOpenAccount,
    handleOpenModels,
    handleOpenProviders,
    handleSignIn,
    loadingStore,
    refreshAgentModels,
    refreshStore,
    sessionMentions,
    visibleModelOptions,
  ]);

  // The startup coordinator has already settled the first account/provider
  // snapshot, so this branch can choose its first visible page atomically.
  // Renderer recycling is a hook, so it runs above the onboarding early return.
  const recycleStreaming = useMemo(() => streamingThreadIds(threadStreamingStatuses), [threadStreamingStatuses]);
  const recycleActiveRuns = useMemo(() => activeRunThreadIds(threadRunStatuses), [threadRunStatuses]);
  const recycleStopping = stoppingThreadIds();
  useRendererRecycle({
    activeThreadId: activeThread?.id ?? null,
    isMacOS,
    localThreadVisible: centerMode === "thread" && (section === "chat" || section === "workspace") && activeRemote === null,
    overlayOpen: shellOverlayOpen,
    streamingThreadIds: recycleStreaming,
    activeRunThreadIds: recycleActiveRuns,
    stoppingThreadIds: recycleStopping,
    hasActiveApproval: activeApproval !== null,
    hasPendingPrompt: pendingPrompt !== null,
  });
  if (showGate)
    return <OnboardingGate communityEdition={communityEdition} autoLogin={forceOnboarding} hasAnyProvider={hasAnyProvider} initPending={initPending} modelsReady={modelOptions.length > 0} onEnableBYOK={enableBYOK} onInitComplete={finishInit} onCancelLogin={cancelLogin} />;

  return (
    <ChoiceCardsProvider value={appSettings.choiceCards}>
      <div className="relative flex h-full min-h-0 overflow-hidden bg-canvas text-ink">
        {/* The panel replaces the shell's columns instead of covering them: an editor
        left mounted underneath would be a second place a dictation could land, and
        the panel's whole design rests on there being exactly one. Everything the
        shell owns above this return — the store, run statuses, approvals, remote
        polling — stays mounted either way, which is why the panel is drawn from
        here and not from a second window. */}
        {vibeOpen
          ? (
              <VibeStage
                catalogs={remoteCatalogs}
                onClose={closeVibe}
                onOpenInShell={(thread) => {
                  handleSelectThread(thread);
                  closeVibe();
                }}
                onOpenRemoteInShell={(desktopId, sessionId) => {
                  openRemoteSession(desktopId, sessionId);
                  closeVibe();
                }}
                onNewConversation={() => {
                  pinNextCreatedRef.current = true;
                  closeVibe();
                  handleOpenNewChat();
                }}
                onPinLocal={(threadId, pinned) => void pinLocalThread(threadId, pinned)}
                onPinRemote={(desktopId, sessionId, pinned) => void pinRemoteSession(desktopId, sessionId, pinned)}
                peers={remotePeers}
                runStatuses={threadRunStatuses}
                threads={threads}
                unreadThreadIds={unreadThreadIds}
                view={vibeView}
                workspaces={workspaces}
              />
            )
          : (
              <>
                {showLeftPanel
                  ? (
                      <div className="relative h-full shrink-0" style={{ width: leftPanel.width }}>
                        <ActivityRail expanded {...activityRailProps} />
                        <div
                          role="separator"
                          aria-label={t("activityRail.resizeSidebar")}
                          aria-orientation="vertical"
                          aria-valuemin={MIN_LEFT_PANEL_WIDTH}
                          aria-valuemax={leftPanel.maxWidth}
                          aria-valuenow={leftPanel.width}
                          className="absolute inset-y-0 -right-1 z-40 w-2 cursor-col-resize touch-none focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus"
                          tabIndex={0}
                          onPointerDown={leftPanel.startResize}
                          onKeyDown={(event) => {
                            if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
                              event.preventDefault();
                              leftPanel.nudge(event.key === "ArrowRight" ? 16 : -16);
                            }
                          }}
                        />
                      </div>
                    )
                  : null}
                {leftPanel.resizing ? <div className="fixed inset-0 z-50 cursor-col-resize select-none" /> : null}
                {!showLeftPanel
                  ? (
                      <div
                        aria-hidden="true"
                        className="absolute left-0 top-0 z-30 h-full w-2 cursor-col-resize"
                        onMouseEnter={() => handlePreviewLeftPanel(true)}
                      />
                    )
                  : null}
                {!showLeftPanel && leftOverlayOpen
                  ? (
                      <div
                        className="absolute left-0 top-0 z-40 h-full"
                        style={{ width: leftPanel.width }}
                        onMouseEnter={() => handlePreviewLeftPanel(true)}
                        onMouseLeave={() => handlePreviewLeftPanel(false)}
                      >
                        <ActivityRail expanded floating {...activityRailProps} />
                      </div>
                    )
                  : null}
                {/* `relative` is the anchor for the affordances drawn over the
                conversation — the collapsed files panel's button and the panel's
                own drawer. They used to resolve against the window, which was
                the same thing only while nothing sat to the right of this
                column; a right-docked terminal does, and the button landed on
                the terminal's header. */}
                <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
                  {/* A maximized terminal takes the column; the conversation and
            the files panel stay mounted behind `hidden` (not unmounted), so
            scroll positions, a draft and the mounted transcript all survive
            the trip. One display utility or the other, never both: the winner
            would depend on Tailwind's ordering rather than on this comment. */}
                  {visiting && !terminalMaximized && (
                    <div className="cc cc-return">
                      <button type="button" data-testid="council-return" onClick={() => handleSectionChange("council")}>
                        <span aria-hidden="true">←</span>
                        {tCouncil("returnBrief")}
                      </button>
                      <small>{council.host}</small>
                    </div>
                  )}
                  <div className={terminalMaximized ? "hidden" : "flex min-h-0 min-w-0 flex-1"}>
                    <main ref={centerRef} className="min-w-0 flex-1 bg-surface">
                      {centerMode === "new-chat"
                        ? (
                            <NewConversation
                              key={`${newConversationMode}:${newWorkspaceForm ?? ""}:${newChatWorkspaceId ?? ""}:${newWorkspaceNonce}`}
                              initialWorkspaceForm={newWorkspaceForm}
                              initialMode={newConversationMode}
                              initialWorkspaceId={newChatWorkspaceId}
                              leftPanelExpanded={showLeftPanel}
                              modelId={selectedModelId}
                              modelOptions={visibleModelOptions}
                              modelsEmptyReason={composerModelsEmptyReason}
                              modelsLoading={agentConnection.status === "checking"}
                              onNeedsModel={() => setModelSetupOpen(true)}
                              onAddWorkspace={handleAddWorkspace}
                              onModelChange={changeDraftModel}
                              onOpenModels={handleOpenModels}
                              modelPickerHint={modelPickerHint}
                              onDismissModelPickerHint={dismissModelPickerHint}
                              thinkingLevel={selectedThinkingLevel}
                              onThinkingLevelChange={changeDraftThinkingLevel}
                              approvalTier={appSettings.approvalTier}
                              onChangeApprovalTier={value => void changeSettings({ approvalTier: value })}
                              onStart={startNewConversation}
                              onToggleLeftPanel={handleToggleLeftPanel}
                              skillGuideDismissed={appSettings.skillGuideDismissed}
                              onDismissSkillGuide={() => void changeSettings({ skillGuideDismissed: true })}
                              workspaces={userWorkspaces}
                              skillRecommend={appSettings.skillRecommend}
                              sessionMentions={sessionMentions}
                              futureSessionStatus={futureSessionStatus}
                              futureBalance={futureBalance}
                              subscriptionActive={subscriptionActive}
                            />
                          )
                        : section === "apps" || councilActive
                          ? null
                          : section === "skill"
                            ? (
                                <Suspense fallback={null}>
                                  <SkillsView leftPanelExpanded={showLeftPanel} onToggleLeftPanel={handleToggleLeftPanel} onStartCoachConversation={handleStartCoachConversation} onTrySkill={handleTrySkill} />
                                </Suspense>
                              )
                            : section === "tasks"
                              ? (
                                  <Suspense fallback={null}>
                                    <TasksView
                                      initialTaskId={initialTaskId}
                                      leftPanelExpanded={showLeftPanel}
                                      modelOptions={visibleModelOptions}
                                      onOpenThread={handleOpenTaskThread}
                                      onToggleLeftPanel={handleToggleLeftPanel}
                                    />
                                  </Suspense>
                                )
                              : section === "remote"
                                ? (
                                    <Suspense fallback={null}>
                                      <RemoteHubView
                                        leftPanelExpanded={showLeftPanel}
                                        onOpenRemoteSession={openRemoteSession}
                                        onReconnectRemoteAll={reconnectRemotePeers}
                                        onRefreshLabels={refreshRemotePeerLabels}
                                        onRefreshPeers={refreshRemotePeers}
                                        onRefreshRemote={refreshRemote}
                                        onToggleLeftPanel={handleToggleLeftPanel}
                                        peers={remotePeers}
                                        peersError={remotePeersError}
                                        peersLoading={remotePeersLoading}
                                        remoteStatus={remoteStatus}
                                      />
                                    </Suspense>
                                  )
                                : section === "chat" && activeRemote
                                  ? (
                                      <RemoteConversationView
                                      // One instance per remote conversation: switching
                                      // conversations remounts, so a conversation's
                                      // transcript, its viewport (where the reader had
                                      // scrolled to) and its in-flight reads can never
                                      // bleed into another. The hook resets on the same
                                      // key for the frames that reuse this view in place.
                                        key={`${activeRemote.desktopId}:${activeRemote.sessionId}`}
                                        approvals={remoteApprovals.approvals}
                                        approvalErrors={remoteApprovals.errors}
                                        approvalPending={remoteApprovals.pending}
                                        choiceCards={remoteChoiceCards}
                                        choiceSelectedIds={remoteChoice?.selectedIds}
                                        desktopId={activeRemote.desktopId}
                                        onChoiceDismiss={handleRemoteChoiceDismiss}
                                        onChoiceSelect={handleRemoteChoiceSelect}
                                        composer={(
                                          // The composer and, for a draft, the row that
                                          // decides where the conversation will live. One
                                          // card, as on this app's own new-conversation
                                          // screen: the footer belongs to the box it sits
                                          // under, so the two are wrapped together and the
                                          // box's bottom corners are handed to the footer.
                                          <div className="pointer-events-auto mx-auto w-full max-w-3xl">
                                            <RemoteComposer
                                              key={`remote-composer:${activeRemote.desktopId}:${activeRemote.sessionId}`}
                                              ref={remoteComposerRef}
                                              onChoiceChange={setRemoteChoice}
                                              archived={activeRemoteArchived}
                                              canCompact={remoteTimeline.canCompact}
                                              // The conversation frame places the composer: the
                                              // band over the transcript's foot, at the same
                                              // width the local composer is given.
                                              className={remoteDraft ? "w-full rounded-b-none" : "w-full"}
                                              conversations={remoteConversations}
                                              desktopId={activeRemote.desktopId}
                                              // The host-owned model and thinking level live in
                                              // the composer's control row, beside the send
                                              // button they apply to — the same place this
                                              // app's own model and thinking controls are.
                                              controls={<RemoteConversationSettings settings={remoteSettings} />}
                                              freshModelId={remoteSettings.model}
                                              freshThinkingLevel={remoteSettings.thinkingLevel}
                                              onCompact={() => void compactRemoteConversationOn(activeRemote.desktopId, activeRemote.sessionId)}
                                              onCreated={(createdSessionId) => {
                                                // Adopt the conversation the host just made, so
                                                // the next prompt goes to it by name instead
                                                // of creating a second one.
                                                setActiveRemote({ desktopId: activeRemote.desktopId, sessionId: createdSessionId, workspaceId: null });
                                                void refreshRemotePeers();
                                              }}
                                              onSent={() => {
                                                // The conversation is re-read; the catalogue is
                                                // not. A host pushes `state.sessions` when a
                                                // conversation of its own changes, and the slow
                                                // catalogue poll covers one that does not, so a
                                                // per-peer catalogue read here bought nothing —
                                                // and it crossed the same link the transcript's
                                                // own refresh was waiting on, right after the
                                                // host accepted the message.
                                                //
                                                // A *new* conversation is the exception that is
                                                // already handled: `onCreated` above refreshes the
                                                // peers, so its row appears without this.
                                                void remoteTimeline.refresh();
                                              }}
                                              peer={activeRemotePeer}
                                              sessionId={activeRemote.sessionId}
                                              skillRecommendation={remoteSkillRecommendation}
                                              streaming={remoteTimeline.streaming}
                                              workspaceId={activeRemote.workspaceId}
                                            />
                                            {remoteDraft
                                              ? (
                                                  <RemoteDraftTargetChooser
                                                    error={draftWorkspaces.error}
                                                    loading={draftWorkspaces.loading}
                                                    onOpenWorkspace={activeRemotePeer
                                                      ? () => setRemoteWorkspaceHost(activeRemotePeer)
                                                      : undefined}
                                                    onSelect={workspaceId => setActiveRemote(current =>
                                                      current ? { ...current, workspaceId } : current)}
                                                    rows={draftWorkspaces.rows}
                                                    workspaceId={remoteDraft.workspaceId}
                                                  />
                                                )
                                              : null}
                                          </div>
                                        )}
                                        leftPanelExpanded={showLeftPanel}
                                        liveReplies={remoteTimeline.liveReplies}
                                        messages={remoteTimeline.messages}
                                        error={remoteTimeline.error}
                                        hasMore={remoteTimeline.hasMore}
                                        loading={remoteTimeline.loading}
                                        loadingOlder={remoteTimeline.loadingOlder}
                                        onToggleLeftPanel={handleToggleLeftPanel}
                                        onContinueRun={runId => void continueRemoteRunOn(activeRemote.desktopId, activeRemote.sessionId, runId)}
                                        onDecideApproval={(approval, decision) => void remoteApprovals.decide(approval, decision)}
                                        onFork={(sourceEntryId, forkable) =>
                                          void forkRemoteConversationAt(
                                            activeRemote.desktopId,
                                            activeRemote.sessionId,
                                            sourceEntryId,
                                            forkable,
                                          )}
                                        onLoadOlder={() => remoteTimeline.loadOlder()}
                                        olderHistoryFailed={remoteTimeline.olderHistoryFailed}
                                        onOpenUsage={() => setRemoteUsageOpen(true)}
                                        onRetry={() => void remoteTimeline.refresh()}
                                        // The machine's own pointer, moved from inside the
                                        // conversation it stopped serving: the notice there
                                        // says another device holds it, and this is the act
                                        // that takes it back (the same command the device
                                        // picker and the Remote page send).
                                        onTakeControl={activeRemotePeer
                                          ? () => takeOverRemotePeer(activeRemote.desktopId)
                                          : undefined}
                                        peer={activeRemotePeer}
                                        persistedEntryIds={remoteTimeline.persistedEntryIds}
                                        terminalAction={terminalHeaderAction}
                                        sessionId={activeRemote.sessionId}
                                        streaming={remoteTimeline.streaming}
                                        inFlightRunId={remoteTimeline.inFlightRunId}
                                        title={remoteDraft
                                        // A draft is named as this machine's own new
                                        // conversation is, rather than by the empty
                                        // session id that is about to exist.
                                          ? tAgent("newConversation.headerTitle")
                                          : (activeRemoteContext?.title ?? activeRemote.sessionId)}
                                        workspaceName={activeRemoteContext?.workspaceName ?? draftWorkspace?.name ?? null}
                                      />
                                    )
                                  : storeError
                                    ? (
                                        <div className="flex h-full items-center justify-center p-8 text-sm text-ink-soft">
                                          {t("appShell.storeInitFailed")}
                                          {storeError}
                                        </div>
                                      )
                                    : (
                                        <OpenTaskContext value={id => handleSectionChange("tasks", id)}>
                                          <AgentThread
                                            // One instance per conversation: switching threads
                                            // remounts, so a conversation's messages, listeners and
                                            // in-flight writes can never bleed into another.
                                            key={activeThread?.id ?? "__none"}
                                            activeApproval={activeApproval}
                                            agentConnection={agentConnection}
                                            approvalTier={approvalChipTier}
                                            loadingStore={loadingStore}
                                            modelId={activeThreadModelId}
                                            modelCatalog={modelOptions}
                                            modelOptions={visibleModelOptions}
                                            onModelChange={changeModel}
                                            onChangeApprovalTier={value => void changeSettings({ approvalTier: value })}
                                            thinkingLevel={activeThinkingLevel}
                                            onThinkingLevelChange={changeThinkingLevel}
                                            pendingPrompt={pendingPrompt}
                                            thread={activeThread}
                                            sessionMentions={sessionMentions}
                                            workspacePath={activeWorkspace?.path ?? null}
                                            onApprovalDecision={handleApprovalDecision}
                                            leftPanelExpanded={showLeftPanel}
                                            onRetryAgentConnection={() => void refreshAgentModels()}
                                            onOpenAccount={handleOpenAccount}
                                            onOpenModels={handleOpenModels}
                                            modelPickerHint={modelPickerHint}
                                            onDismissModelPickerHint={dismissModelPickerHint}
                                            onOpenProviders={handleOpenProviders}
                                            onSignIn={handleSignIn}
                                            onNeedsModel={() => setModelSetupOpen(true)}
                                            onToggleLeftPanel={handleToggleLeftPanel}
                                            skillRecommend={appSettings.skillRecommend}
                                            // The store's map names only the threads the
                                            // Agent reports as streaming, so "no entry" is
                                            // this conversation's answer: `=== true` turns
                                            // it into the `false` the transcript settles
                                            // a finished reply on.
                                            streaming={activeThread
                                              ? threadStreamingStatuses[activeThread.id] === true
                                              : undefined}
                                            futureSessionStatus={futureSessionStatus}
                                            futureBalance={futureBalance}
                                            subscriptionActive={subscriptionActive}
                                            headerAction={terminalHeaderAction}
                                            headerMachine={localMachineBadge}
                                            headerWorkspace={localWorkspaceBadge}
                                            onPromptConsumed={consumePendingPrompt}
                                            onForked={(forkedThreadId: string) => {
                                              void refreshStore(forkedThreadId);
                                            }}
                                            onThreadActivity={() => {
                                              void refreshStore(activeThread?.id ?? undefined);
                                            }}
                                            onRestoreArchived={handleRestoreThread}
                                          />
                                        </OpenTaskContext>
                                      )}
                      {(councilActive || visiting) && authenticated && (
                        <Suspense fallback={null}>
                          <CouncilView
                            parked={visiting}
                            covered={shellOverlayOpen}
                            council={council}
                            workspacePaths={council.target
                              ? (remoteCatalogs.find(catalog => catalog.desktopId === council.peer?.desktopId)?.workspaces ?? [])
                                  .filter(workspace => workspace.kind === "user" && !workspace.archived)
                                  .map(workspace => workspace.path)
                              : userWorkspaces.filter(workspace => !workspace.archivedAt && !workspace.deletedAt).map(workspace => workspace.path)}
                            onExit={() => handleSectionChange(activeRemote || activeThread?.mode !== "workspace" ? "chat" : "workspace")}
                            onSettings={() => {
                              setSettingsTab("council");
                              setSettingsOpen(true);
                            }}
                            onRemote={() => handleSectionChange("remote")}
                            onTakeOver={takeOverRemotePeer}
                            onOpenRemote={(desktopId, sessionId) => {
                              remember({ desktopId, sessionId });
                              openRemoteSession(desktopId, sessionId);
                            }}
                            onOpenLocal={(thread) => {
                              remember({ threadId: thread.id, sessionId: thread.agentSessionId! });
                              selectThread(thread);
                              handleSelectThread(thread);
                            }}
                          />
                        </Suspense>
                      )}
                      {appsMounted || section === "apps"
                        ? (
                            <div
                              className={section === "apps" && centerMode !== "new-chat"
                                ? "h-full min-h-0"
                                : "hidden"}
                              data-testid="apps-section"
                            >
                              <Suspense fallback={null}>
                                <AppsView
                                  active={appsActive}
                                  error={apps.error}
                                  leftPanelExpanded={showLeftPanel}
                                  loading={apps.loading}
                                  onCreateApp={handleCreateAppAction}
                                  onCreateAppOnRemote={handleCreateAppOnRemoteAction}
                                  onSendModify={handleSendAppModifyAction}
                                  onSendRemoteModify={handleSendRemoteAppModifyAction}
                                  onReload={apps.reload}
                                  onToggleLeftPanel={handleToggleLeftPanelAction}
                                  openRequest={appOpenRequest}
                                  remotePeers={remotePeers}
                                  snapshot={apps.snapshot}
                                />
                              </Suspense>
                            </div>
                          )
                        : null}
                    </main>
                    {/* Views without thread context hide the right panel entirely, including
          the collapsed expand affordance. */}
                    {/* A remote conversation's right panel reads that machine's files
          and selected Fusion discussions. The local panel's other tabs (review, runs, artifacts)
          describe *this* machine, so they have no remote counterpart to show;
          the panel is hidden entirely while a remote conversation is open and
          this one is drawn instead. */}
                    {hideRightPanel || activeRemote
                      ? null
                      : (
                          <ContextPanel
                            activeThread={activeThread}
                            activeWorkspace={activeWorkspace}
                            activeTab={contextTab}
                            expanded={rightPanelOpen}
                            floating={rightPanelFloating}
                            width={rightPanelWidth}
                            onResizeStart={startRightPanelResize}
                            onResizeNudge={nudgeRightPanel}
                            onTabChange={setContextTab}
                            onToggleExpanded={handleToggleRightPanel}
                            onOpenApp={handleOpenAppFromPalette}
                          />
                        )}
                    {activeRemote && activeRemote.sessionId !== "" && !hideRightPanel
                      ? (
                          <RemoteFilesPanel
                            desktopId={activeRemote.desktopId}
                            expanded={rightPanelOpen}
                            floating={rightPanelFloating}
                            onResizeNudge={nudgeRightPanel}
                            onResizeStart={startRightPanelResize}
                            onToggleExpanded={handleToggleRightPanel}
                            peer={activeRemotePeer}
                            sessionId={activeRemote.sessionId}
                            width={rightPanelWidth}
                          />
                        )
                      : null}
                    {/* While dragging the divider, a full-window overlay keeps the cursor and
          captures mouse events even over embedded iframes (PDF preview). */}
                    {rightPanelResizing && !hideRightPanel
                      ? <div className="fixed inset-0 z-50 cursor-col-resize select-none" />
                      : null}
                  </div>
                  {/* The terminal takes the edge it is docked to: a row under the
            conversation and the files panel (both of which it spans), or —
            rendered outside this column, below — a column at the window's edge.
            Collapsing it removes it from the layout entirely, so the
            conversation keeps the full space. */}
                  {terminalMaximized ? terminalPanelElement : null}
                  {terminalPanelElement && !terminalMaximized && terminalPanel.dock === "bottom"
                    ? terminalPanelElement
                    : null}
                </div>
                {/* The right-docked terminal takes the window's edge as a column of
            its own, a sibling of the content column rather than a child of it:
            that is what leaves the column (conversation + files panel) as the
            containing block for the affordances anchored above, so they never
            land on the terminal. */}
                {terminalRightDocked ? terminalPanelElement : null}
              </>
            )}
        <AppShellDialogs
          archiveDialog={archiveDialog}
          archiveWorkspaceDialog={archiveWorkspaceDialog}
          batchArchiveDialog={batchArchiveDialog}
          batchDeleteDialog={batchDeleteDialog}
          deleteDialog={deleteDialog}
          renameDialog={renameDialog}
          setArchiveDialog={setArchiveDialog}
          setArchiveWorkspaceDialog={setArchiveWorkspaceDialog}
          setBatchArchiveDialog={setBatchArchiveDialog}
          setBatchDeleteDialog={setBatchDeleteDialog}
          setDeleteDialog={setDeleteDialog}
          setRenameDialog={setRenameDialog}
          onOpenArchiveSettings={handleOpenArchiveSettings}
          onConfirmArchiveThread={() => void confirmArchive()}
          onConfirmArchiveWorkspace={() => void confirmArchiveWorkspace()}
          onConfirmBatchArchive={() => void confirmBatchArchive()}
          onConfirmBatchDeleteThread={() => void confirmBatchDelete()}
          onConfirmDeleteThread={() => void confirmDelete()}
          onConfirmRenameThread={() => void confirmRename()}
          onGenerateTitle={() => void generateTitle()}
        />
        <ModelSetupDialog
          communityEdition={communityEdition}
          connection={agentConnection}
          loggedIn={loggedIn}
          onClose={() => setModelSetupOpen(false)}
          onOpenModels={() => {
            setModelSetupOpen(false);
            handleOpenModels();
          }}
          onOpenProviders={() => {
            setModelSetupOpen(false);
            handleOpenProviders();
          }}
          onRetry={() => {
            setModelSetupOpen(false);
            void refreshAgentModels();
          }}
          onSignIn={handleSignIn}
          open={modelSetupOpen}
          reason={composerModelsEmptyReason}
        />
        <WorkspaceDialogs
          deleteDialog={workspaceDeleteDialog}
          renameDialog={workspaceRenameDialog}
          setDeleteDialog={setWorkspaceDeleteDialog}
          setRenameDialog={setWorkspaceRenameDialog}
          onConfirmDeleteWorkspace={() => void confirmWorkspaceDelete()}
          onConfirmRenameWorkspace={() => void confirmWorkspaceRename()}
        />
        {remoteRename
          ? (
              <RemoteRenameDialog
                conversation={remoteRename}
                onClose={() => setRemoteRename(null)}
                onRenamed={() => void refreshRemotePeers()}
              />
            )
          : null}
        {workspaceDeviceChoice
          ? (
              <WorkspaceDeviceDialog
                onClose={() => setWorkspaceDeviceChoice(false)}
                onPickLocal={() => {
                  setWorkspaceDeviceChoice(false);
                  openLocalWorkspaceForm();
                }}
                onPickPeer={(peer) => {
                  setWorkspaceDeviceChoice(false);
                  setRemoteWorkspaceHost(peer);
                }}
                peers={remotePeers}
              />
            )
          : null}
        {newChatDeviceChoice
          ? (
              <DeviceChoiceDialog
                description={tRemotePeer("chooseChatDeviceHint")}
                onClose={() => setNewChatDeviceChoice(false)}
                onPickLocal={() => {
                  setNewChatDeviceChoice(false);
                  handleOpenNewChat();
                  // The dialog had the caret, and this is the screen the question
                  // is about to be typed on: give it back. A composer that mounts
                  // in this same commit focuses itself; the event is for the one
                  // already on screen (⌘N pressed again on the new-chat screen),
                  // which no remount would have reached.
                  emitFutureEvent("focus-composer", undefined);
                }}
                onPickPeer={(peer) => {
                  setNewChatDeviceChoice(false);
                  startRemoteConversation(peer.desktopId);
                  // Same reason as above, on the machine that was picked: the
                  // draft this opens may already be the one on screen.
                  emitFutureEvent("focus-composer", undefined);
                }}
                peers={remotePeers}
                title={tRemotePeer("chooseChatDevice")}
              />
            )
          : null}
        {remoteWorkspaceHost
          ? (
              <RemoteWorkspaceCreateDialog
                onClose={() => setRemoteWorkspaceHost(null)}
                onCreated={workspace => handleRemoteWorkspaceCreated(remoteWorkspaceHost.desktopId, workspace)}
                peer={remoteWorkspaceHost}
              />
            )
          : null}
        {/* A workspace on another machine is renamed on that machine, so this uses
          the shared dialog shell (as this app's own workspace rename does) and the
          remote namespace for its words: which computer it belongs to is the one
          thing the reader needs that the local dialog never says. */}
        {remoteWorkspaceRename
          ? (
              <RemoteWorkspaceRenameDialog
                onClose={() => setRemoteWorkspaceRename(null)}
                onRenamed={() => void refreshRemotePeers()}
                target={remoteWorkspaceRename}
              />
            )
          : null}
        {/* The conversation's account book, as the local header's is: token usage
          and amount for the *host's* session, read from the host's own state. */}
        {remoteUsageOpen && activeRemote
          ? (
              <RemoteUsageDialog
                desktopId={activeRemote.desktopId}
                onClose={() => setRemoteUsageOpen(false)}
                sessionId={activeRemote.sessionId}
                title={activeRemoteContext?.title ?? activeRemote.sessionId}
              />
            )
          : null}
        <CommandPalette
          commands={paletteCommands}
          onClose={() => setPaletteOpen(false)}
          open={paletteOpen}
          targets={paletteTargets}
        />
        <AppActionResultDialog
          onClose={() => setAppActionResult(null)}
          result={appActionResult}
        />
        <AppActionConfirmDialog
          onClose={() => setPendingAppAction(null)}
          pending={pendingAppAction}
        />
        <ShortcutCheatSheet
          onClose={() => setCheatSheetOpen(false)}
          open={cheatSheetOpen}
        />
        <Suspense fallback={null}>
          <SettingsDialog
            council={council}
            appSettings={appSettings}
            appsSetup={{
              status: appsSetup.status,
              busy: appsSetup.busy,
              error: appsSetup.error,
              onRecheck: appsSetup.recheck,
              onStartRuntimeSetup: startAppsRuntimeSetup,
            }}
            cachedUpdateStatus={cachedStatus}
            cachedUpdateCheckedAt={cachedCheckedAt}
            futureBalance={futureBalance}
            futureBalanceStatus={futureBalanceStatus}
            futureEmail={futureEmail}
            futureSessionStatus={futureSessionStatus}
            onRefreshFutureAuth={refreshFutureAuth}
            onRefreshFutureBalance={refreshFutureBalance}
            hasUpdate={hasUpdate}
            initialTab={settingsTab}
            modelOptions={modelOptions}
            entitledModels={subscriptionActive ? futureSubscription?.eligibleModels : undefined}
            onChangeSettings={changeSettings}
            onClose={() => setSettingsOpen(false)}
            onProvidersChanged={() => void refreshAgentModels()}
            onStartCliSetup={adapter => void startCliAdapterSetup(adapter).catch(() => {})}
            onUpdateSeen={markUpdateSeen}
            open={settingsOpen}
          />
        </Suspense>
        <ToastHost />
      </div>
    </ChoiceCardsProvider>
  );
}
