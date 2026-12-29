import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import type { DeviceFilter, MergedConversation, RemoteWorkspaceRow, RemoteWorkspaceTarget } from "../../features/remote-peer/mergeConversations";
import type { RemotePeer } from "../../features/remote-peer/remotePeerClient";
import type { FutureTokenPlan } from "../../integrations/agent/providers";
import type { StoredThread, StoredWorkspace } from "../../integrations/storage/threadStore";
import type { FutureSessionStatus } from "./hooks/useFutureAccount";
import type { RemoteIndicator } from "./hooks/useRemoteStatus";
import type { ThreadRunInfo } from "./hooks/useThreadStore";
import type { ThreadTreeRow, TreeNode } from "./threadTree";
import {
  Archive,
  Blocks,
  ChevronDown,
  ChevronRight,
  Folder,
  ListChecks,
  MessageSquare,
  MonitorSmartphone,
  PanelLeft,
  Pin,
  Plus,
  SearchX,
  Sparkles,
  SquarePen,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { APPS_GLYPH } from "../../features/apps/appIcons";
import { CouncilIcon } from "../../features/council/CouncilIcon";
import { useCommand } from "../../features/keyboard/commands";
import { archivedRemoteShelves, filterArchivedRemoteShelves, groupMergedRows, mergeConversations, rowKey } from "../../features/remote-peer/mergeConversations";
import { PeerIconGlyph } from "../../features/remote-peer/PeerIconGlyph";
import { peerCanArchive, peersDotState } from "../../features/remote-peer/peerStatus";
import { RemoteWorkspaceMenu } from "../../features/remote-peer/RemoteWorkspaceMenu";
import { SkillIntroBubble } from "../../features/skills/SkillIntroBubble";
import { listInstalledSkills } from "../../integrations/skills/skillsClient";
import { openPath } from "../../integrations/storage/files";
import { cn } from "../../lib/cn";
import { formatMessageTimestamp } from "../../lib/date";
import { onFutureEvent } from "../../lib/futureEvents";
import { isMacOS } from "../../lib/platform";
import { useFloatingScrollbar } from "../../lib/useFloatingScrollbar";
import { useIsFullscreen } from "../../lib/useIsFullscreen";
import { startWindowDrag } from "../../lib/windowDrag";
import { FloatingScrollbar } from "../ui/FloatingScrollbar";
import { IconButton } from "../ui/IconButton";
import { ActivityRailAccountFooter } from "./ActivityRailAccountFooter";
import { ArchivedWorkspaceMenu, ChatSectionMenu, WorkspaceHeaderMenu } from "./ActivityRailMenus";
import { ActivityRailSelectionToolbar } from "./ActivityRailSelectionToolbar";
import { ArchivedEmpty, ArchivedSectionHeading, ArchivedThreadRow, ArchivedWorkspaceContents, ArchivedWorkspaceGroup } from "./ArchivedRows";
import { ArchiveGuideBubble } from "./ArchiveGuideBubble";
import { archiveScopeEntries, archiveThreadScopes } from "./archiveScopes";
import { ConversationSearch } from "./ConversationSearch";
import { DeviceSelector } from "./DeviceSelector";
import { useArchiveView } from "./hooks/useArchiveView";
import { useCollapsedWorkspaces } from "./hooks/useCollapsedWorkspaces";
import { usePendingApprovalCounts } from "./hooks/usePendingApprovalCounts";
import { useRailNav } from "./hooks/useRailNav";
import { useRailSelection } from "./hooks/useRailSelection";
import { useRailView } from "./hooks/useRailView";
import { useThreadSearch } from "./hooks/useThreadSearch";
import { MergedRows } from "./MergedRows";
import { RailDisclosure, RailHeaderButton } from "./RailChrome";
import { RailLoadMoreRow } from "./RailRow";
import { RailViewSwitch } from "./RailViewSwitch";
import { expandRecent, inFlightRowKeys, isActiveRun, recentSplit, recentTree } from "./recentOrder";
import { RemoteConversationRow } from "./RemoteConversationRow";
import { ThreadListItem } from "./ThreadListItem";
import { buildThreadTree, buildTree, threadParentIds, visibleArchivedThreadRows, visibleThreadRows, visibleTreeRows } from "./threadTree";

export type ActivitySection = "chat" | "workspace" | "skill" | "tasks" | "remote" | "apps" | "council" | "settings";

/** Development builds only: a packaged app strips the controls gated on this. */
const DEV = import.meta.env.DEV;

/**
 * "Nothing is folded", for the lists that unfold themselves while a query is
 * on. A module constant rather than a fresh `new Set()` so the prop does not
 * change identity on every render, which would re-render every merged group.
 */
const NO_FOLDED_GROUPS: ReadonlySet<string> = new Set<string>();

interface ActivityRailProps {
  active: ActivitySection;
  expanded: boolean;
  /**
   * Whether apps are switched on in Settings. The entry follows the switch,
   * not the number of apps on disk: once enabled, the list page (with its
   * empty state) is a place the user can always go to.
   */
  appsEnabled?: boolean;
  councilEnabled?: boolean;
  councilNewBriefs?: boolean;
  floating?: boolean;
  activeThreadId: string | null;
  hasUpdate?: boolean;
  threads: StoredThread[];
  /**
   * The conversations the recent view's own paged stream holds.
   *
   * The recent view draws these rather than every row some scope happens to
   * have loaded: its page is what its own "show more" advances, so a reader who
   * never opened a workspace group still sees the history the view pages
   * through, and a group opened earlier does not inflate the list. Absent (a
   * fixture, a host-only list) means "no stream to respect": the view draws
   * every row it is handed.
   */
  recentThreadIds?: ReadonlySet<string>;
  threadRunStatuses: Record<string, ThreadRunInfo | undefined>;
  threadStreamingStatuses: Record<string, boolean>;
  unreadThreadIds: Set<string>;
  workspaces: StoredWorkspace[];
  onChange: (section: ActivitySection) => void;
  onBatchDeleteThreads: (threads: StoredThread[]) => void;
  /**
   * Delete a batch of conversations on the hosts that own them.
   *
   * The remote half of `onBatchDeleteThreads`: one selection can hold both
   * machines' rows, and they are removed by different code — a local store here,
   * a command per conversation there.
   */
  onDeleteRemoteConversations: (rows: MergedConversation[]) => void;
  /**
   * A single conversation was deleted from its own row's menu.
   *
   * Separate from the batch above because it is a separate action: the batch
   * removes what a selection holds, while this is the one row the user acted
   * on — and only the shell knows whether that row is the conversation it is
   * currently drawing.
   */
  onRemoteConversationDeleted: (conversation: MergedConversation) => void;
  onDeleteThread: (thread: StoredThread) => void;
  onNewChat: (workspaceId?: string) => void;
  onOpenModels: () => void;
  onNewWorkspace: () => void;
  onRenameThread: (thread: StoredThread) => void;
  onRenameWorkspace: (workspace: StoredWorkspace) => void;
  onTogglePinWorkspace: (workspace: StoredWorkspace) => void;
  onDeleteWorkspace: (workspace: StoredWorkspace) => void;
  /**
   * Delete a workspace *from the archived shelf*.
   *
   * A workspace can sit in both lists at once — in use, but still holding a
   * conversation the reader shelved — and the two deletes are opposites: the
   * workspace list's takes its live conversations, the shelf's takes the
   * shelved ones. The click says which, so the two entries carry it through;
   * without it the shelf asks the workspace list's question, which is what every
   * caller did before the two were told apart.
   */
  onDeleteArchivedWorkspace?: (workspace: StoredWorkspace) => void;
  onRestoreThread: (thread: StoredThread) => void;
  /** The workspace whose conversations are on screen; its heading reads as selected. */
  activeWorkspaceId?: string | null;
  onSelectWorkspace: (workspace: StoredWorkspace, threads: StoredThread[]) => void;
  onSelectThread: (thread: StoredThread) => void;
  onTogglePinThread: (thread: StoredThread) => void;
  /**
   * Archive a conversation tree from its row's menu.
   *
   * Absent means "this list has no archive column" — the shell supplies it, and
   * the menu item is drawn only when it does.
   */
  onArchiveThread?: (thread: StoredThread) => void;
  /** Archive a user workspace from its heading's menu. */
  onArchiveWorkspace?: (workspace: StoredWorkspace) => void;
  /** Restore a shelved workspace from the archived view. */
  onRestoreWorkspace?: (workspace: StoredWorkspace) => void;
  /** Open a shelved conversation read-only (the archived view's browse action). */
  onOpenArchivedThread?: (thread: StoredThread) => void;
  /** Archive the selected conversations (whole trees) from the selection toolbar. */
  onBatchArchiveThreads?: (threads: StoredThread[]) => void;
  /** Restore the selected archived conversations from the archived view's toolbar. */
  onBatchRestoreThreads?: (threads: StoredThread[]) => Promise<void>;
  /**
   * The first-archive guide: a coachmark anchored to the archive entry.
   *
   * The shell owns when it appears (after the first successful archive, once per
   * installation) and what acknowledging it writes; the rail only draws it.
   */
  archiveGuide?: {
    visible: boolean;
    onDismiss: () => void;
    onView: () => void;
  } | null;
  /** True for a moment after an archive, to pulse the entry that just took it. */
  archivePulse?: boolean;
  /**
   * Show the archive guide again, from the archived view.
   *
   * A development affordance only: the released build renders this link only
   * when Vite's DEV flag is set, so a packaged app carries no control whose
   * whole purpose is to replay onboarding.
   */
  onShowArchiveGuide?: () => void;
  /** Ask for a scope's first page (lazy workspace groups). */
  ensureThreadScope?: (scope: string) => void;
  /**
   * Fetch every remaining page of a scope.
   *
   * One page per click would make every "show the rest" control a lie, so the
   * lists ask for the remainder they just named, in pages of the store's own
   * size.
   */
  loadRemainingThreadScope?: (scope: string) => Promise<void>;
  threadScopeHasMore?: (scope: string) => boolean;
  /** How many roots a scope still holds back — the count its control offers. */
  threadScopeRemaining?: (scope: string) => number;
  threadScopeLoading?: (scope: string) => boolean;
  onToggleExpanded: () => void;
  /** Remote bridge connection state for the nav indicator dot. */
  remoteIndicator?: RemoteIndicator;
  /** The remote desktops this machine is paired with (client role). */
  remotePeers?: RemotePeer[];
  /** Each connected remote desktop's session snapshot. */
  remoteCatalogs?: import("../../features/remote-peer/mergeConversations").RemoteCatalog[];
  /**
   * Conversations the paired machines hold beyond the window each sent.
   *
   * The merged list draws what it was sent; this is the honest remainder behind
   * its own "show the rest" row (`onLoadMoreRemoteSessions` fetches it).
   */
  remoteSessionsRemaining?: number;
  /** Walk every host's remaining pages to the end (one click, the whole rest). */
  onLoadMoreRemoteSessions?: () => Promise<void>;
  /** Which machines the conversation list shows. */
  deviceFilter?: DeviceFilter;
  onChangeDeviceFilter?: (filter: DeviceFilter) => void;
  /** Open a conversation that lives on another machine. */
  onOpenRemoteConversation?: (conversation: MergedConversation) => void;
  /** Rename a conversation on the machine that owns it. */
  onRenameRemoteConversation?: (conversation: MergedConversation) => void;
  /** Rename a workspace on the machine that owns it. */
  onRenameRemoteWorkspace?: (target: RemoteWorkspaceTarget) => void;
  /** Re-read paired hosts and their catalogues (after a remote row action). */
  onRemoteConversationsChanged?: () => void;
  /**
   * Take a machine another paired device drives, from the device picker.
   *
   * The picker lists the machine and says it is held; this is the way back from
   * that same list, so the user does not have to leave the conversation list for
   * the Remote page to get its rows. The caller owns the request and re-reads
   * the list afterwards.
   */
  onTakeControlRemote?: (desktopId: string) => Promise<void> | void;
  /**
   * Start a conversation in a workspace on another machine.
   *
   * The remote counterpart of the local heading's own "new chat" control: the
   * workspace is on that host, so the request has to name it there rather than
   * carry a path this machine cannot resolve.
   */
  onNewChatOnRemote?: (desktopId: string, workspaceId: string | null) => void;
  /**
   * Create a workspace on another machine, from that machine's own section.
   *
   * The remote counterpart of `onNewWorkspace`: offered while the device picker
   * names a host, because a workspace is a directory *there* and this machine's
   * form can only browse its own disk.
   */
  onNewWorkspaceOnRemote?: (desktopId: string) => void;
  /** Jump to the Remote Desktops screen. */
  onManageDesktops?: () => void;
  /** The remote conversation currently open (client role), if any. */
  activeRemoteKey?: string | null;
  /** FutureOS credit balance (null when signed out). */
  futureBalance?: number | null;
  /** Signed-in FutureOS email (null when signed out). Drives the account menu. */
  userEmail?: string | null;
  /** Platform-verified account state. Controls FutureOS-only navigation. */
  futureSessionStatus?: FutureSessionStatus;
  /** Community edition deliberately keeps account identity and billing out of the footer. */
  communityEdition?: boolean;
  /** The account's live plan, if it has one; a lapsed plan is not shown in the footer. */
  futureSubscription?: FutureTokenPlan | null;
  /** Opens the recharge page in the system browser. */
  onRecharge?: () => void;
  /** Opens the site's subscription page in the system browser. */
  onOpenSubscription?: () => void;
  /** Opens the Settings dialog on the "Check for updates" tab. */
  onOpenUpdate?: () => void;
  /** The user acknowledged the Skills intro bubble; dot + bubble hide once set. */
  skillIntroDismissed: boolean;
  onDismissSkillIntro: () => void;
}

// Data / Skill entries are temporarily hidden from the navigation:
// these modules have been deprioritised (see PLAN.md "Next Priorities").
// Section handling logic is preserved; only the left-nav items are removed —
// add them back to restore. (Research was removed entirely; see PRODUCT.md §4.9.)
const featureItems: Array<{ id: ActivitySection; label: string; icon: LucideIcon }> = [];

export function ActivityRail({
  active,
  activeThreadId,
  expanded,
  appsEnabled = false,
  councilEnabled = false,
  councilNewBriefs = false,
  floating,
  hasUpdate,
  threads,
  recentThreadIds,
  threadRunStatuses,
  threadStreamingStatuses,
  unreadThreadIds,
  workspaces,
  onChange,
  onBatchDeleteThreads,
  onDeleteRemoteConversations,
  onRemoteConversationDeleted,
  onDeleteThread,
  onNewChat,
  onOpenModels,
  onNewWorkspace,
  onRenameThread,
  onRenameWorkspace,
  onTogglePinWorkspace,
  onDeleteWorkspace,
  onDeleteArchivedWorkspace,
  onRestoreThread,
  onArchiveThread,
  onArchiveWorkspace,
  onRestoreWorkspace,
  onOpenArchivedThread,
  onBatchArchiveThreads,
  onBatchRestoreThreads,
  archiveGuide,
  archivePulse,
  onShowArchiveGuide,
  ensureThreadScope,
  loadRemainingThreadScope,
  threadScopeHasMore,
  threadScopeRemaining,
  threadScopeLoading,
  activeWorkspaceId,
  onSelectWorkspace,
  onSelectThread,
  onTogglePinThread,
  onToggleExpanded,
  remoteIndicator,
  remotePeers = [],
  remoteCatalogs = [],
  remoteSessionsRemaining = 0,
  onLoadMoreRemoteSessions,
  deviceFilter = { kind: "all" },
  onChangeDeviceFilter,
  onOpenRemoteConversation,
  onRenameRemoteConversation,
  onRenameRemoteWorkspace,
  onRemoteConversationsChanged,
  onTakeControlRemote,
  onNewChatOnRemote,
  onNewWorkspaceOnRemote,
  onManageDesktops,
  activeRemoteKey = null,
  futureBalance,
  userEmail,
  communityEdition,
  onRecharge,
  onOpenSubscription,
  futureSubscription,
  onOpenUpdate,
  skillIntroDismissed,
  onDismissSkillIntro,
}: ActivityRailProps) {
  const { i18n, t } = useTranslation("layout");
  const railNav = useRailNav();
  const councilDot = councilNewBriefs && (
    <span
      data-testid="council-new-briefs"
      className="absolute -right-1 -top-1 size-2 rounded-full bg-success ring-1 ring-surface"
      role="img"
      aria-label={t("council:newBriefs")}
      title={t("council:newBriefs")}
    />
  );
  const noMatchesText = t("activityRail.noMatches");
  // Pending approvals across all threads — badged on rail items so a background
  // conversation's approval is visible without opening it.
  const pendingApprovalCounts = usePendingApprovalCounts();
  // Shared overlay scrollbar for the conversation list, matching the chat view.
  const listScrollbar = useFloatingScrollbar();
  // Connection indicator overlaid on the Remote nav icon.
  //
  // It answers for the *paired* machines when there are any (the phone's own
  // rule): blue only when every one of them is up **and** drivable, amber when
  // some are — a machine held by another paired device answers and still cannot
  // contribute a row — and red when none are. Because the merged conversation
  // list is short of exactly the machines it cannot read, and that is the fact
  // the reader has to be able to see without opening the page. With nothing
  // paired it keeps its other meaning: this machine's own host bridge (blue while
  // devices can connect in, amber while it is being established, red when it is
  // down, nothing before pairing).
  const peersDot = peersDotState(remotePeers);
  const dotState: "up" | "partial" | "down" | null = peersDot
    ?? (remoteIndicator === "connected"
      ? "up"
      : remoteIndicator === "connecting"
        ? "partial"
        : remoteIndicator === "disconnected"
          ? "down"
          : null);
  const remoteDotLabel = dotState === "up"
    ? t("activityRail.remoteStateUp")
    : dotState === "partial"
      ? t("activityRail.remoteStatePartial")
      : dotState === "down"
        ? t("activityRail.remoteStateDown")
        : null;
  const remoteDot = dotState && remoteDotLabel
    ? (
        <span
          // What the dot means, in words: the colour alone read as an unread
          // badge — a red mark next to "Remote" that no unopened conversation
          // explains and nothing clears — and a status a reader cannot ask about
          // is a status they cannot act on.
          aria-label={remoteDotLabel}
          role="img"
          title={remoteDotLabel}
          className={cn(
            "absolute -right-1 -top-1 size-2 rounded-full",
            dotState === "up"
              ? "bg-accent"
              : dotState === "partial"
                ? "bg-warning"
                : "bg-danger",
            dotState === "partial" && "animate-pulse",
          )}
          data-testid="remote-status-dot"
          data-state={dotState}
        />
      )
    : null;
  // Reserve the top-left inset for the macOS traffic lights, except in
  // fullscreen where the lights are hidden and the inset is dead space.
  const isFullscreen = useIsFullscreen();
  const reserveTrafficLights = isMacOS && !isFullscreen;
  const [openThreadMenuId, setOpenThreadMenuId] = useState<string | null>(null);
  const [openWorkspaceMenuId, setOpenWorkspaceMenuId] = useState<string | null>(null);
  const [expandedThreads, setExpandedThreads] = useState<Set<string>>(() => new Set());
  const toggleThreadExpanded = useCallback((thread: StoredThread) => {
    setExpandedThreads((current) => {
      const next = new Set(current);
      if (next.has(thread.id))
        next.delete(thread.id);
      else next.add(thread.id);
      return next;
    });
  }, []);
  /**
   * The same fold state for conversations on another machine.
   *
   * Its own set rather than one over both: a local row is addressed by thread id
   * and a remote one by its row key, and one set keyed two ways is how a local
   * thread and a remote session that happen to share an id would fold together.
   * Kept here, next to the local fold state, because it is one question over the
   * list and the rows are the rail's to draw.
   */
  const [expandedRemoteThreads, setExpandedRemoteThreads] = useState<Set<string>>(() => new Set());
  const toggleRemoteThreadExpanded = useCallback((key: string) => {
    setExpandedRemoteThreads((current) => {
      const next = new Set(current);
      if (next.has(key))
        next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);
  // Persisted across restarts (see useCollapsedWorkspaces).
  const { collapsedWorkspaces, toggleWorkspaceCollapsed } = useCollapsedWorkspaces();
  // Collapse state for the two top-level list sections (Workspace / Chat),
  // independent of the per-workspace group collapse above.
  const [workspaceSectionCollapsed, setWorkspaceSectionCollapsed] = useState(false);
  const [chatSectionCollapsed, setChatSectionCollapsed] = useState(false);
  // The archived view's two sections fold like the active ones (one click each,
  // no need to fold every workspace heading by hand).
  const [archivedWorkspacesCollapsed, setArchivedWorkspacesCollapsed] = useState(false);
  const [archivedThreadsCollapsed, setArchivedThreadsCollapsed] = useState(false);
  // Chat section header menu.
  const [chatSectionMenuOpen, setChatSectionMenuOpen] = useState(false);
  // Which list the rail shows: the tree (its own shape, and the default) or the
  // recent view. Persisted — it is how this window lists things, and a restart
  // should bring back the list the reader left. The switch's own left/right
  // order is persisted alongside it, since a reader who exchanged the two
  // segments meant to keep them that way.
  const {
    moveView: moveRailView,
    order: railViewOrder,
    setView: setRailView,
    view: railView,
  } = useRailView();
  // The archived view's own paged streams (shelved workspaces + shelved
  // conversations), loaded when the entry is first opened.
  const archiveView = useArchiveView();
  /**
   * The archived view's rows, as the selection addresses them.
   *
   * One scope for the whole shelved list — it is one flat list, and a batch
   * there means "put these back" rather than "the conversations under this
   * heading". The rows come from the archived stream, not the store, so they
   * are offered to the selection explicitly.
   */
  interface ArchivedScopeEntry { scope: string; thread: StoredThread }
  const archiveViewThreads = useMemo<ArchivedScopeEntry[]>(
    () => archiveScopeEntries(archiveView.threads, archiveView.workspaceThreads),
    [archiveView.threads, archiveView.workspaceThreads],
  );
  const archivedThreadScopes = useMemo(
    () => archiveThreadScopes(archiveView.threads, archiveView.workspaceThreads),
    [archiveView.threads, archiveView.workspaceThreads],
  );
  /** The archived rows the selection can address (flat, both kinds of shelf). */
  const archivedSelectableThreads = useMemo(
    () => archiveViewThreads.map(entry => entry.thread),
    [archiveViewThreads],
  );

  const refreshArchiveView = archiveView.refresh;
  // Archived workspace groups the reader has expanded to browse.
  const [expandedArchivedWorkspaces, setExpandedArchivedWorkspaces] = useState<Set<string>>(() => new Set());
  // Which archived workspace heading has its actions menu open (one at a time).
  const [openArchivedWorkspaceMenuId, setOpenArchivedWorkspaceMenuId] = useState<string | null>(null);
  const ensureArchivedLoaded = useCallback(() => {
    archiveView.ensureLoaded();
  }, [archiveView]);
  useEffect(() => {
    if (railView === "archived")
      ensureArchivedLoaded();
  }, [ensureArchivedLoaded, railView]);
  const toggleArchivedWorkspace = useCallback((workspaceId: string) => {
    setExpandedArchivedWorkspaces((current) => {
      const next = new Set(current);
      if (next.has(workspaceId))
        next.delete(workspaceId);
      else next.add(workspaceId);
      return next;
    });
  }, []);
  const archivedTreeMembers = useCallback((thread: StoredThread): number => {
    let members = 1;
    for (const candidate of archiveView.threads) {
      if (candidate.id === thread.id || !candidate.parentSessionId)
        continue;
      // Descendants share the lineage; count the ones whose chain reaches this
      // thread through agent session ids.
      let parent: string | null = candidate.parentSessionId;
      let depth = 0;
      while (parent && depth < 64) {
        const owner: StoredThread | undefined = archiveView.threads.find(item => item.agentSessionId === parent);
        if (!owner)
          break;
        if (owner.id === thread.id) {
          members += 1;
          break;
        }
        parent = owner.parentSessionId ?? null;
        depth += 1;
      }
    }
    return members;
  }, [archiveView.threads]);
  const restoreArchivedWorkspace = useCallback((workspace: StoredWorkspace) => {
    onRestoreWorkspace?.(workspace);
    void refreshArchiveView();
  }, [onRestoreWorkspace, refreshArchiveView]);
  // Text search for the conversation list. Not persisted: the list is huge
  // and a leftover query after restart would feel like a stale filter.
  const [searchQuery, setSearchQuery] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  // Closing takes the filter with it: a hidden field must not keep filtering a
  // list the reader thinks is complete.
  const closeSearch = useCallback(() => {
    setSearchOpen(false);
    setSearchQuery("");
  }, []);
  // Attention state for the Skills nav entry: pulsed for a few seconds when
  // the skill-guide banner is dismissed (its notice says the tutorial can be
  // reopened from the Skills page).
  const [skillAttention, setSkillAttention] = useState(false);
  useEffect(() => {
    if (!skillAttention)
      return;
    const timer = window.setTimeout(setSkillAttention, 4000, false);
    return () => window.clearTimeout(timer);
  }, [skillAttention]);
  useEffect(() => onFutureEvent("skill-guide-dismissed", () => setSkillAttention(true)), []);
  // Installed-skills count for the nav badge + intro bubble. Refreshes on
  // "skills-changed" (install/uninstall); stays null while loading or when
  // the agent is unreachable (badge/bubble wait for a later launch).
  const [skillCount, setSkillCount] = useState<number | null>(null);
  useEffect(() => {
    let cancelled = false;
    const load = () => {
      listInstalledSkills()
        .then((skills) => {
          if (!cancelled)
            setSkillCount(skills.length);
        })
        .catch(() => {
          // Backend not connected — leave the count unknown this session.
        });
    };
    load();
    const unsubscribe = onFutureEvent("skills-changed", load);
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  const handleThreadMenuOpenChange = useCallback((thread: StoredThread, open: boolean) => {
    setOpenThreadMenuId(open ? thread.id : null);
  }, []);

  // Derived thread lists are memoized: the rail re-renders whenever any
  // run/streaming status changes, but these depend only on the thread list
  // and selection scope — recomputing the sort + filters (O(W×T) with the
  // workspace grouping) on every render was wasted churn (M3).
  /**
   * The store's answer to the search box.
   *
   * The lists are paged, so what a window holds is what its groups and views
   * asked for — a folded workspace, an unexpanded shelf or anything older than
   * the first page is simply not here to be filtered. The store is asked
   * instead, and its rows are folded into the lists below beside the loaded
   * ones, so a search finds a conversation whether or not its page arrived.
   */
  const threadSearch = useThreadSearch(searchQuery);
  /** The rows the store matched, whichever half they are shelved in. */
  const searchHitIds = useMemo(
    () => new Set([...(threadSearch?.active ?? []), ...(threadSearch?.archived ?? [])].map(thread => thread.id)),
    [threadSearch],
  );

  const visibleThreads = useMemo(() => {
    const loaded = threads.filter(thread => thread.status === "active");
    const found = threadSearch?.active ?? [];
    if (found.length === 0)
      return sortThreads(loaded);
    // Added, not substituted: a loaded row carries the state this window has
    // been patching (a run, a fresh title), and the union is keyed by id, so a
    // row both halves know is still one row.
    const byId = new Map(loaded.map(thread => [thread.id, thread] as const));
    for (const thread of found) {
      if (thread.status === "active")
        byId.set(thread.id, thread);
    }
    return sortThreads([...byId.values()]);
  }, [threads, threadSearch]);

  const threadTree = useMemo(() => buildThreadTree(visibleThreads), [visibleThreads]);
  const threadScopes = useMemo(() => {
    const allExpanded = new Set(visibleThreads.map(thread => thread.id));
    const scopes = new Map<string, string>();
    for (const root of threadTree) {
      const scope = root.item.mode === "chat" ? "chat" : root.item.workspaceId;
      for (const { thread } of visibleThreadRows([root], allExpanded)) scopes.set(thread.id, scope);
    }
    return scopes;
  }, [threadTree, visibleThreads]);

  /**
   * This machine's pinned workspaces, by id.
   *
   * Read by the merged list's local rows, so a pinned workspace leads there too,
   * and by the local heading's pin marker. One source for both: the merged list
   * orders a group by the pin its *rows* carry, and this is what a row of this
   * machine's carries.
   */
  const pinnedWorkspaceIds = useMemo(
    () => new Set(workspaces.filter(workspace => workspace.pinned).map(workspace => workspace.id)),
    [workspaces],
  );

  /**
   * What a flat list's row says under its title: where the conversation lives.
   *
   * The same two facts the phone's rows give — its workspace, or "对话" for a
   * conversation with none — because a list with no headings has to say it per
   * row or not at all. Read through a function rather than precomputed per list:
   * both row factories ask it, and a row built by either must answer the same.
   */
  const workspaceNames = useMemo(
    () => new Map(workspaces.map(workspace => [workspace.id, workspace.name])),
    [workspaces],
  );
  const whereLabelFor = useCallback(
    (thread: StoredThread) => thread.mode === "chat"
      ? t("activityRail.chat")
      : workspaceNames.get(thread.workspaceId) ?? t("activityRail.workspace"),
    [t, workspaceNames],
  );

  /**
   * This machine's workspaces, by when *they* were last touched.
   *
   * The same key `list_workspaces` orders its own rows by
   * (`COALESCE(last_opened_at, updated_at)`), read here so a local group holds
   * its place in the merged list exactly as it holds it in the local one: a
   * conversation arriving inside a workspace must not move the workspace.
   */
  const workspaceOrder = useMemo(
    () => new Map(workspaces.map(workspace => [
      workspace.id,
      workspace.lastOpenedAt ?? workspace.updatedAt,
    ])),
    [workspaces],
  );

  const normalizedQuery = searchQuery.trim().toLowerCase();
  const queryActive = normalizedQuery.length > 0;

  /**
   * Which thread each of this machine's threads was forked from.
   *
   * The rail's own tree resolves it (a fork names its parent by agent session id),
   * and the merged list is handed the same answer so a local fork is hung under
   * the row it came from — the local list's own tree, in the list that holds both
   * machines' rows.
   */
  const threadParents = useMemo(() => threadParentIds(visibleThreads), [visibleThreads]);

  /**
   * The active conversation's ancestors, as a value that changes only when the
   * answer does.
   *
   * The chain is a *string*, not the map it was read from. `threadParents` is
   * rebuilt whenever the thread list is — and the list gets a new array about
   * once a second while a run streams, because the backend advances the running
   * conversation's activity stamp and the store patches that row into a new
   * array. An effect keyed on the map therefore re-ran on every one of those
   * pushes, and re-opened the fold the reader had just closed: the reported
   * "click − and it folds, then unfolds by itself". The chain joined is the same
   * string while the ancestry is the same, so a rebuild that answers the same
   * question moves nothing. (Thread ids are generated and contain no newline.)
   */
  const activeAncestorKey = useMemo(() => {
    if (!activeThreadId)
      return "";
    const ancestors: string[] = [];
    let parent = threadParents.get(activeThreadId);
    while (parent && !ancestors.includes(parent)) {
      ancestors.push(parent);
      parent = threadParents.get(parent);
    }
    return ancestors.join("\n");
  }, [activeThreadId, threadParents]);

  /**
   * The conversation on screen is never folded away.
   *
   * A fork lands *under* the turn it came from, and the tree starts folded, so
   * creating one left its row hidden: the center showed the new conversation
   * while the list did not, and the reader had to guess which `+` had swallowed
   * it. Selecting a row that is hidden is not specific to forks — the palette,
   * a link or a restored window can do the same — so the rule is stated once,
   * for whatever is active: open the ancestors of the active row.
   *
   * Only ancestors are opened. Folding a row the reader collapsed by hand is
   * their decision, and this effect does not run again until the selection
   * moves — which is why it is keyed on the *chain* above, not on the map it was
   * read from.
   */
  useEffect(() => {
    if (!activeAncestorKey)
      return;
    const ancestors = activeAncestorKey.split("\n");
    setExpandedThreads((current) => {
      if (ancestors.every(id => current.has(id)))
        return current;
      const next = new Set(current);
      for (const id of ancestors) next.add(id);
      return next;
    });
  }, [activeAncestorKey]);

  const remoteRows = useMemo(
    () => mergeConversations(
      visibleThreads.map(thread => ({
        id: thread.id,
        title: thread.title,
        mode: thread.mode,
        pinned: thread.pinned,
        status: thread.status,
        workspaceId: thread.workspaceId,
        workspacePinned: pinnedWorkspaceIds.has(thread.workspaceId),
        workspaceOrderedAt: workspaceOrder.get(thread.workspaceId) ?? null,
        lastMessageAt: thread.lastMessageAt,
        updatedAt: thread.updatedAt,
        createdAt: thread.createdAt,
        parentThreadId: threadParents.get(thread.id) ?? null,
      })),
      remoteCatalogs,
      deviceFilter,
      // Group headings for the local half of the merged list.
      new Map(workspaces.map(workspace => [workspace.id, workspace.name])),
    ),
    [visibleThreads, remoteCatalogs, deviceFilter, workspaces, workspaceOrder, pinnedWorkspaceIds, threadParents],
  );
  /**
   * The rows the *active* lists draw.
   *
   * A host keeps shelved conversations in the same catalogue (the phone reads
   * them back from there too), so the merge holds both. Splitting here rather
   * than in the merge keeps one list of rows with one order; what the active
   * lists must not draw is the other machine's shelf — that content belongs to
   * the archived view, exactly as this machine's archived threads do.
   */
  const activeRemoteRows = useMemo(
    () => remoteRows.filter(row => !row.archived),
    [remoteRows],
  );
  const hasRemoteRows = remoteRows.some(row => row.desktopId !== null && !row.archived);
  /**
   * The merged mode, and the one rule that turns it on.
   *
   * A user with no remote desktops keeps today's list *exactly*: grouped by
   * workspace, chat section, selection mode. Only once a remote row is actually
   * present does the list become the flat, time-ordered merged view, because that
   * view is a different information architecture — the workspace grouping stops
   * being meaningful when a group name can exist on two machines at once.
   */
  const mergedMode = hasRemoteRows || (deviceFilter.kind === "device" && deviceFilter.desktopId !== null);

  /**
   * The shown hosts' workspaces, for the headings that have no rows under them.
   *
   * Only the machines the picker names are here — a workspace belongs to the
   * machine that holds the folder, and drawing another machine's empty heading
   * under this one's filter is the same mistake as drawing its conversations.
   *
   * The search narrows it the way it narrows this machine's own groups: a
   * workspace whose name matches stays (its rows are filtered separately), and
   * one that does not is left out — otherwise a query would keep every empty
   * heading on screen, which reads as "nothing matched, but here is everything
   * else".
   */
  const mergedWorkspaces = useMemo(() => {
    const shown = new Map<string, RemoteWorkspaceRow[]>();
    // This machine's own workspaces belong in this map too, and that was the
    // bug: the merged list builds a workspace heading from the *rows* under it,
    // so a folder nobody has written in — just created from the "＋", or one
    // whose only conversations were archived — had nothing to be built from and
    // went unlisted. Under "本机" the rail draws its headings straight from the
    // workspace store and an empty folder shows, which is why the same folder
    // appeared there and vanished under "全部设备".
    //
    // Not in the archived view (its headings come from `archivedRemoteShelves`,
    // and the rail draws this machine's own shelf beside them), and not under a
    // filter naming another machine.
    const localShown = deviceFilter.kind === "device" && deviceFilter.desktopId !== null
      ? false
      : railView !== "archived";
    if (localShown) {
      const localRows: RemoteWorkspaceRow[] = workspaces
        .filter(workspace =>
          workspace.kind === "user"
          && !workspace.archivedAt
          && (!queryActive || workspace.name.toLowerCase().includes(normalizedQuery)))
        .map(workspace => ({
          id: workspace.id,
          name: workspace.name,
          path: workspace.path,
          pinned: workspace.pinned === true,
          kind: "user",
          orderedAt: workspace.updatedAt,
        }));
      if (localRows.length > 0)
        shown.set("local", localRows);
    }
    for (const catalog of remoteCatalogs) {
      if (deviceFilter.kind === "device" && deviceFilter.desktopId !== catalog.desktopId)
        continue;
      const rows = catalog.workspaces?.filter(workspace =>
        // A shelved workspace belongs to the archived view, not to a heading in
        // the active list: its conversations are hidden from that list by the
        // same rule, and an empty heading for it would be the one trace left.
        !workspace.archived
        && (!queryActive || workspace.name.toLowerCase().includes(normalizedQuery)));
      if (rows && rows.length > 0)
        shown.set(catalog.desktopId, rows);
    }
    return shown;
  }, [deviceFilter, normalizedQuery, queryActive, railView, remoteCatalogs, workspaces]);

  // Filtering: include a row if its title or its workspace name matches.
  const rowMatchesQuery = useCallback((row: MergedConversation): boolean => {
    if (!queryActive)
      return true;
    if (row.title.toLowerCase().includes(normalizedQuery))
      return true;
    if (row.workspaceName && row.workspaceName.toLowerCase().includes(normalizedQuery))
      return true;
    // The store matched it. Its answer is the authority on its own rows: a
    // workspace name this window does not hold (an unloaded group, another
    // machine's folder) is a reason to keep the row, not to drop it.
    return searchHitIds.has(row.id);
  }, [normalizedQuery, queryActive, searchHitIds]);

  const visibleRemoteRows = useMemo(
    () => (mergedMode ? activeRemoteRows : []),
    [mergedMode, activeRemoteRows],
  );
  /**
   * Which batch each listed remote row belongs to.
   *
   * The same scopes the local rows use, in the merged list's own vocabulary: the
   * chat section is one scope and a workspace is one, keyed by the group key the
   * list already groups and folds by. A batch is then "the rows under this
   * heading" wherever they live.
   */
  const remoteScopes = useMemo(
    () => new Map(visibleRemoteRows.map(row => [
      row.key,
      row.mode === "workspace" ? `${row.desktopId ?? ""}::${row.workspaceId ?? ""}` : "chat",
    ])),
    [visibleRemoteRows],
  );

  const filteredRemoteRows = useMemo(
    () => (mergedMode ? activeRemoteRows.filter(row => rowMatchesQuery(row)) : []),
    [mergedMode, activeRemoteRows, rowMatchesQuery],
  );

  /**
   * The shared list's tree: where each row sits, what a fold hides, and the
   * conversation each row hangs under.
   *
   * One tree over **both machines' rows**, not one per half. A fork's parent is a
   * row of this list or it is not, and only the list can answer that: this
   * machine's sessions name their parent by agent session id (resolved to a local
   * row key in the merge) and a host's by its own session id, so the two halves
   * are two branches of the same question, drawn with the same indent and folded
   * by the same toggle.
   *
   * This replaces what the list used to do for a folded local parent — a second
   * walk whose only job was to hide that parent's descendants — because the rows
   * it now hides are the same ones, for either machine, and the answer is the tree
   * the rows are drawn from.
   */
  const mergedRowTree = useMemo(() => {
    const nodes = buildTree(filteredRemoteRows, row => ({
      key: row.key,
      parentKey: row.parentKey ?? null,
      pinned: row.pinned,
    }));
    // One fold state, in the list's vocabulary: a local row's own expansion is
    // keyed by thread id and a host's by row key, so the local half is translated
    // into the key its merged row carries.
    const expanded = new Set(expandedRemoteThreads);
    for (const threadId of expandedThreads) expanded.add(rowKey(null, threadId));
    // A search draws every match: a fork folded under its parent would be a
    // hit the list claims to have and does not show.
    if (queryActive) {
      for (const row of filteredRemoteRows) expanded.add(row.key);
    }
    const visible = visibleTreeRows(nodes, row => row.key, expanded);
    const meta = new Map(visible.map(row => [row.item.key, row] as const));
    // Which conversation each row hangs under. Section and order are decided
    // outside this component (`groupMergedRows`), so the rail's tree — the only
    // place that knows a fork's parent is a row *of this list* — is handed over
    // with them rather than rebuilt from the parent links.
    const roots = new Map<string, MergedConversation>();
    const tag = (branch: TreeNode<MergedConversation>[], root: MergedConversation) => {
      for (const node of branch) {
        roots.set(node.item.key, root);
        tag(node.children, root);
      }
    };
    for (const node of nodes) tag([node], node.item);
    return { meta, roots, rows: visible.map(row => row.item) };
  }, [expandedRemoteThreads, expandedThreads, filteredRemoteRows, queryActive]);

  /**
   * The archived view, filtered by the search box.
   *
   * Its rows do not come from the store's pages, so the rail's client-side
   * filter never saw them: typing a title while looking at the archive did
   * nothing. Both kinds of shelf are matched — a conversation by its title or
   * its workspace's name, a workspace by its own name or any conversation in it.
   */
  const archivedQuery = normalizedQuery;
  /** Each workspace's name, from both lists that hold one. */
  const workspaceNameById = useMemo(
    () => new Map([
      ...workspaces.map(workspace => [workspace.id, workspace.name] as const),
      ...archiveView.workspaces.map(workspace => [workspace.id, workspace.name] as const),
    ]),
    [archiveView.workspaces, workspaces],
  );
  /** The store's shelved matches, by id, for the rows it answered for. */
  const archivedSearchIds = useMemo(
    () => new Set((threadSearch?.archived ?? []).map(thread => thread.id)),
    [threadSearch],
  );
  const archivedMatches = useCallback((thread: StoredThread, workspaceName?: string | null): boolean => {
    if (archivedQuery.length === 0)
      return true;
    // The store's own answer wins: it matched on a workspace name this window
    // may not hold at all (a shelf whose group never loaded), and dropping that
    // row would be dropping a real hit.
    if (archivedSearchIds.has(thread.id))
      return true;
    if (thread.title.toLowerCase().includes(archivedQuery))
      return true;
    return Boolean(workspaceName && workspaceName.toLowerCase().includes(archivedQuery));
  }, [archivedQuery, archivedSearchIds]);

  /**
   * This machine's shelved conversations: the loaded page plus the store's
   * matches.
   *
   * The page is ten rows and the shelf is as long as the reader's own history;
   * a query that could only see the page answered "nothing" for everything
   * behind it. Both halves are keyed by id, so a row in both is one row.
   */
  const archivedThreadsForList = useMemo(() => {
    const found = queryActive && threadSearch ? threadSearch.archived : [];
    if (found.length === 0)
      return archiveView.threads;
    const byId = new Map(archiveView.threads.map(thread => [thread.id, thread] as const));
    for (const thread of found) byId.set(thread.id, thread);
    return [...byId.values()];
  }, [archiveView.threads, queryActive, threadSearch]);
  const filteredArchivedThreads = useMemo(
    () => archivedThreadsForList.filter(thread =>
      archivedMatches(thread, workspaceNameById.get(thread.workspaceId) ?? null)),
    [archivedThreadsForList, archivedMatches, workspaceNameById],
  );
  /** Workspaces the store shelved rows in, whether or not their heading loaded. */
  const archivedMatchWorkspaceIds = useMemo(
    () => new Set((threadSearch?.archived ?? []).map(thread => thread.workspaceId)),
    [threadSearch],
  );
  /**
   * One shelved workspace's conversations: its own loaded page plus the store's
   * matches for it.
   *
   * A group the reader has not expanded has no page at all, so a query that
   * matched a conversation inside it used to keep the heading and show it
   * empty. The store's rows fill it; the group's page takes precedence where
   * both hold the same row, because that is the copy this window keeps patching.
   */
  const archivedThreadsForWorkspace = useCallback((workspaceId: string): StoredThread[] | undefined => {
    const loaded = archiveView.workspaceThreads[workspaceId];
    const found = queryActive && threadSearch
      ? threadSearch.archived.filter(thread => thread.workspaceId === workspaceId)
      : [];
    let rows: StoredThread[] | undefined = loaded;
    if (found.length > 0) {
      const byId = new Map((loaded ?? []).map(thread => [thread.id, thread] as const));
      for (const thread of found) {
        if (!byId.has(thread.id))
          byId.set(thread.id, thread);
      }
      rows = [...byId.values()];
    }
    // A query narrows a group to its own hits, the same rule the sections
    // above follow: the heading says how many are shown, and the count is only
    // honest if the rows under it are the ones counted.
    if (archivedQuery.length === 0)
      return rows;
    return rows?.filter(thread => archivedMatches(thread, workspaceNameById.get(workspaceId) ?? null));
  }, [archiveView.workspaceThreads, archivedMatches, archivedQuery, queryActive, threadSearch, workspaceNameById]);
  const filteredArchivedWorkspaces = useMemo(
    () => archiveView.workspaces.filter((workspace) => {
      if (archivedQuery.length === 0)
        return true;
      if (workspace.name.toLowerCase().includes(archivedQuery))
        return true;
      if (archivedMatchWorkspaceIds.has(workspace.id))
        return true;
      return (archiveView.workspaceThreads[workspace.id] ?? []).some(thread => archivedMatches(thread, workspace.name));
    }),
    [archiveView.workspaces, archiveView.workspaceThreads, archivedMatches, archivedMatchWorkspaceIds, archivedQuery],
  );

  /**
   * Shelved conversations that belong to a workspace which is still active.
   *
   * Archiving is per conversation: shelving one of a workspace's chats leaves
   * the workspace and its other conversations in place. Drawing that row loose
   * under "archived conversations" hid the one fact the reader needs — which
   * workspace it came from, and therefore what restoring it goes back to — so
   * the archived view files it under that workspace's own heading, the same
   * heading a shelved workspace gets, with the count of what is shelved in it.
   *
   * A conversation whose workspace is itself shelved is not here: its workspace
   * is a shelf of its own (`filteredArchivedWorkspaces`), and the store's
   * `archived` scope excludes those rows precisely so one conversation is not
   * drawn under two headings.
   *
   * The query narrows this section the same way it narrows the headings: a
   * shelved conversation is a hit by its own title or by its workspace's name,
   * and the store's matches are hits too. Without that, typing in the search
   * box while looking at the archive kept every shelved conversation on
   * screen — the archive was the one list the search did not reach.
   */
  const archivedWorkspaceIds = useMemo(
    () => new Set(filteredArchivedWorkspaces.map(workspace => workspace.id)),
    [filteredArchivedWorkspaces],
  );
  const looseArchivedThreads = useMemo(
    () => filteredArchivedThreads.filter(thread =>
      !(thread.mode === "workspace"
        && thread.workspaceId
        && archivedWorkspaceIds.has(thread.workspaceId))),
    [filteredArchivedThreads, archivedWorkspaceIds],
  );
  /**
   * The folds the archived shelf honours.
   *
   * A search opens every row: a match hidden inside a closed fork would be a hit
   * the list claims to have and does not show — the rule the active lists follow
   * for the same reason.
   */
  const archivedRowExpansion = useMemo<ReadonlySet<string>>(
    () => (queryActive
      ? new Set(looseArchivedThreads.map(thread => thread.id))
      : expandedThreads),
    [queryActive, looseArchivedThreads, expandedThreads],
  );
  /**
   * The loose shelf's rows, as trees.
   *
   * The same builder the active list uses, because it is the same relation: a
   * fork names its parent by agent session id. A fork whose parent is not on this
   * page (behind the cursor, restored on its own, or filed under a workspace)
   * stays a root, so nothing is lost.
   */
  const looseArchivedRows = useMemo(
    () => visibleArchivedThreadRows(looseArchivedThreads, archivedRowExpansion),
    [looseArchivedThreads, archivedRowExpansion],
  );

  /**
   * The archived view's remote half.
   *
   * A host's shelved rows are already in its catalogue — the list is split on
   * this side, exactly as it is on the phone — so the archived view draws them
   * without a second read. The device picker narrows it here the same way it
   * narrows the merged list: a machine the user filtered out does not keep a
   * shelf on screen.
   *
   * The search is applied with the local half's rule through
   * `filterArchivedRemoteShelves`: a shelf survives on its own name (keeping its
   * conversations) or because one of them matches.
   */
  const archivedRemote = useMemo(
    () => filterArchivedRemoteShelves(
      archivedRemoteShelves(remoteCatalogs, deviceFilter),
      archivedQuery,
    ),
    [remoteCatalogs, deviceFilter, archivedQuery],
  );

  /**
   * Whether a shelved group is open. A search opens every group: a match hidden
   * inside a folded shelf is a match the reader cannot see, which is the rule the
   * phone's archived view and the active lists' search both follow.
   */
  const archivedGroupExpanded = useCallback(
    (key: string) => archivedQuery.length > 0 || expandedArchivedWorkspaces.has(key),
    [archivedQuery, expandedArchivedWorkspaces],
  );

  /**
   * An expanded group with no contents re-reads them.
   *
   * Opening a group is the only other trigger, and a group can be expanded while
   * its page is gone — the workspace left the shelf (its entry was dropped) and
   * came back after one conversation was archived into it. The heading then sat
   * on "loading" until the reader folded it and opened it again.
   */
  useEffect(() => {
    if (railView !== "archived")
      return;
    // Only the headings on screen: a query opens them all, and every shelved
    // workspace in the store is not the same set as the ones it draws.
    for (const workspace of filteredArchivedWorkspaces) {
      if (archivedGroupExpanded(workspace.id) && archiveView.workspaceThreads[workspace.id] === undefined)
        archiveView.ensureWorkspaceThreads(workspace.id);
    }
  }, [archiveView, archivedGroupExpanded, filteredArchivedWorkspaces, railView]);

  const threadMatchesQuery = useCallback((thread: StoredThread): boolean => {
    if (!queryActive)
      return true;
    if (thread.title.toLowerCase().includes(normalizedQuery))
      return true;
    const workspace = workspaces.find(ws => ws.id === thread.workspaceId);
    if (workspace && workspace.name.toLowerCase().includes(normalizedQuery))
      return true;
    // A row the store matched but this window cannot explain: its workspace's
    // name is not loaded here (the group's page never arrived), so the store's
    // answer is the only one available — and the one the reader asked for.
    return searchHitIds.has(thread.id);
  }, [normalizedQuery, queryActive, workspaces, searchHitIds]);

  const filteredVisibleThreads = useMemo(
    () => visibleThreads.filter(thread => threadMatchesQuery(thread)),
    [visibleThreads, threadMatchesQuery],
  );

  /**
   * Ask for the recent view's own stream the first time that view is shown.
   *
   * The view's page is its own (`recent` scope, 30 conversations a page), not
   * whatever the tree's scopes happen to have loaded: a reader who opens it on a
   * fresh window sees the last 30 conversations and can page back from there,
   * instead of the handful of rows the chat section's first page happened to
   * hold.
   */
  useEffect(() => {
    if (railView === "recent")
      ensureThreadScope?.("recent");
  }, [ensureThreadScope, railView]);

  /**
   * The recent view's rows: every conversation its own stream holds (plus the
   * running ones, which are read whole), in one list, with the two facts it is
   * ordered and split by.
   *
   * `remoteRows` already holds this machine's threads and every listed host's
   * sessions, under the same filter the tree draws with. The local half is then
   * narrowed to the rows the `recent` stream has actually paged in — otherwise
   * the list would rank whatever a workspace group was expanded earlier, which
   * is neither the view's page nor the whole store. Only one kind of row is
   * exempt: a conversation with a run in flight, together with the rows under
   * it, because the active stretch is read whole (`list_active_threads`) and a
   * worker can be the only thing moving under a conversation the page never
   * reached. A pinned conversation is *not* exempt — the tree keeps the pinned
   * section, and drawing a pin the stream has not reached interleaved a
   * twelve-day-old conversation under yesterday's rows, which read as a hole in
   * the list. Hosts' rows are not paged this way.
   * A run's state is read per row: this machine's threads from the rail's own
   * per-thread run statuses (the same source the row's indicator uses), a host's
   * from what it reports on its row.
   *
   * How much of the "earlier" stretch is drawn is the stream's business, not
   * this list's: a page is the size its "show more" promises, so nothing here
   * windows it a second time.
   *
   * A child — a fork, or a session an agent started for one piece of work — is
   * not ranked here: the stretches rank the conversations that have no parent in
   * the list, and a row's children are drawn only inside its fold. A run under a
   * conversation is that conversation's, though, so one whose worker is still
   * producing output is filed under "Active" with it (the split's rule, in
   * `recentOrder.ts`) rather than sinking to "Earlier" while its work moved out
   * of sight. The fold state is the rail's (`expandedThreads` /
   * `expandedRemoteThreads`), the same one the tree folds with, so the two views
   * cannot disagree about whether a row is open.
   */
  const recent = useMemo(() => {
    const listed = activeRemoteRows
      .filter(rowMatchesQuery)
      .map(row => ({
        ...row,
        active: row.desktopId === null
          ? isActiveRun(
              threadRunStatuses[row.id]?.status,
              threadStreamingStatuses[row.id],
            )
          : isActiveRun(row.runStatus, row.streaming),
        createdAt: row.createdAt ?? null,
        lastActivityAt: row.lastMessageAt,
        parentKey: row.parentKey ?? null,
      }));
    // Read the hierarchy *before* the window: which conversation a row hangs
    // under is a fact about the store, and a conversation lifted into "Active"
    // by a worker has to bring that worker's rows into the list with it, or the
    // split would see a conversation with nothing running.
    const loaded = recentTree(listed);
    const inFlight = inFlightRowKeys(loaded);
    const rows = listed.filter(row =>
      row.desktopId !== null
      || !recentThreadIds
      || recentThreadIds.has(row.id)
      // A search reaches the whole store: its rows are drawn here even
      // though this view's stream never paged them in.
      || queryActive
      // A run in flight is drawn even before its page arrives: the active
      // stretch is read whole from `list_active_threads`, so a conversation
      // the reader just started (here or on the phone) is never missing from
      // the top of the list.
      || inFlight.has(row.key));
    const tree = recentTree(rows);
    const split = recentSplit(tree, -1);
    // One fold state, in the list's vocabulary: a local row's own expansion is
    // keyed by thread id and a host's by row key, so the local half is translated
    // into the key its merged row carries — the same translation the tree makes.
    const expanded = new Set(expandedRemoteThreads);
    for (const threadId of expandedThreads) expanded.add(rowKey(null, threadId));
    // A search draws every match: a fork folded under its parent here would be
    // a hit the list claims to have and does not show.
    if (queryActive) {
      for (const row of rows) expanded.add(row.key);
    }
    const meta = new Map<string, { depth: number; hasChildren: boolean }>();
    const roots = new Map<string, string>();
    const sections = split.sections.map((section) => {
      const expansion = expandRecent(section.rows, tree, expanded);
      for (const [key, seat] of expansion.meta) meta.set(key, seat);
      for (const [key, root] of expansion.roots) roots.set(key, root);
      return { ...section, rows: expansion.rows };
    });
    return { meta, roots, rows: sections.flatMap(section => section.rows), sections };
  }, [expandedRemoteThreads, expandedThreads, recentThreadIds, activeRemoteRows, queryActive, rowMatchesQuery, threadRunStatuses, threadStreamingStatuses]);

  /**
   * What the view still holds back, and the control that reveals it.
   *
   * The count is the scope's own remainder — the stream reports how many
   * conversations it holds, so the number under the list is the real one, not
   * the size of the page behind it. Clicking it reveals all of them: a control
   * that says "476 more" and loads 30 is a lie in the other direction.
   */
  const recentMore = railView === "recent" ? (threadScopeRemaining?.("recent") ?? 0) : 0;
  const recentLoading = threadScopeLoading?.("recent") ?? false;

  /**
   * The age each recent row shows, by row key.
   *
   * The activity stamp, not the start time: a row's age answers "how long since
   * this last moved", which is what the reader is scanning the list for. The
   * start time only decides *where* the running rows sit (see `recentOrder.ts`).
   */
  const recentAgeLabels = useMemo(() => {
    const labels = new Map<string, string>();
    const now = Date.now();
    for (const row of recent.rows) {
      if (row.lastMessageAt === null)
        continue;
      labels.set(row.key, formatMessageTimestamp(new Date(row.lastMessageAt).toISOString(), i18n.language, {
        now,
        justNowLabel: t("activityRail.recentJustNow"),
      }));
    }
    return labels;
  }, [i18n.language, recent.rows, t]);

  /**
   * The scopes a recent-view batch is assembled from.
   *
   * One scope for the whole view: it is one flat list, and the tree's scopes
   * (the chat section, one workspace) do not exist here. Pinning is a marker on
   * this view rather than a section, so a pinned conversation is an ordinary row
   * and joins the batch — the opposite of the tree, where a pin lifts a row out
   * of its group (see `useRailSelection`).
   */
  const recentThreadScopes = useMemo(() => {
    // Only what the view actually lists: its own stream's page (and the rows it
    // never drops), not every row some scope loaded — a selection here must not
    // reach a conversation the reader cannot see.
    const listed = new Set(recent.rows.filter(row => row.desktopId === null).map(row => row.id));
    return new Map(
      visibleThreads
        .filter(thread => listed.has(thread.id))
        .map(thread => [thread.id, "recent"] as const),
    );
  }, [recent.rows, visibleThreads]);
  const recentRemoteScopes = useMemo(
    () => new Map(activeRemoteRows.filter(row => row.desktopId !== null).map(row => [row.key, "recent"] as const)),
    [activeRemoteRows],
  );
  /** This machine's threads the recent view lists — the batch's local half. */
  const recentThreads = useMemo(() => {
    // Only the rows the view draws: a child inside a folded parent is not on the
    // list, so a batch opened here must not sweep it up behind the reader's back.
    const listed = new Set(recent.rows.filter(row => row.desktopId === null).map(row => row.id));
    return filteredVisibleThreads.filter(thread => listed.has(thread.id));
  }, [filteredVisibleThreads, recent.rows]);
  /** The hosts' rows the recent view lists — the batch's remote half. */
  const recentRemoteRows = useMemo(
    () => recent.rows.filter(row => row.desktopId !== null),
    [recent.rows],
  );

  const {
    deleteSelected,
    deselectAll,
    enterSelectionMode,
    exitSelectionMode,
    handleRowSelect,
    isRemoteRowSelectable,
    isThreadInScope,
    scopedThreads,
    selectAll,
    selectedCount,
    selectedRemoteKeys,
    selectedThreadIds,
    selectionMode,
    selectionScope,
    toggleRemoteSelection,
    toggleThreadSelection,
    totalCount,
  } = useRailSelection({
    onBatchDeleteThreads,
    onDeleteRemoteConversations,
    onSelectThread,
    // The batch is assembled from what the current view draws, in that view's
    // own scopes: one workspace or the chat section in the tree, and the whole
    // flat list in the recent view — where a pin is a marker rather than a
    // section, so a pinned row joins the batch instead of being lifted out of it.
    pinnedAreShortcuts: railView !== "recent" && railView !== "archived",
    remoteScopes: railView === "recent" ? recentRemoteScopes : remoteScopes,
    threadScopes: railView === "recent"
      ? recentThreadScopes
      : railView === "archived"
        ? archivedThreadScopes
        : threadScopes,
    visibleRemoteRows: railView === "recent"
      ? recentRemoteRows
      : mergedMode
        ? filteredRemoteRows
        : visibleRemoteRows,
    visibleThreads: railView === "recent"
      ? recentThreads
      : railView === "archived"
        ? archivedSelectableThreads
        : mergedMode
          ? filteredVisibleThreads
          : visibleThreads,
    // A batch belongs to the list it was opened from: switching lists ends it
    // rather than leaving a toolbar over rows the reader can no longer see.
    view: railView,
  });

  const showListTools = !selectionMode || Boolean(onChangeDeviceFilter && remotePeers.length > 0);

  /** The local conversations a batch currently holds (its remote half is the shell's). */
  const selectedLocalThreads = useMemo(
    () => scopedThreads.filter(thread => selectedThreadIds.has(thread.id)),
    [scopedThreads, selectedThreadIds],
  );

  /** Whether this thread should show a selection checkbox. */
  function threadSelectionMode(thread: StoredThread): boolean {
    return selectionMode && isThreadInScope(thread) && threadMatchesQuery(thread);
  }

  // Pinned threads are hoisted into a single global section (regardless of
  // workspace/chat); the per-group lists show only the unpinned rest.
  /**
   * Which forks are drawn open.
   *
   * A search opens them all. A fold hides a row inside the row it forked from,
   * which is a browsing convenience while nothing is being looked for — and a
   * filter that silently keeps a match behind a `+` while saying "no matches"
   * is a wrong answer. Outside a query the reader's own fold state is used, so
   * nothing unfolds by itself.
   */
  const rowExpansion = useMemo(
    () => (queryActive ? new Set(visibleThreads.map(thread => thread.id)) : expandedThreads),
    [expandedThreads, queryActive, visibleThreads],
  );
  const pinnedThreads = useMemo(() => visibleThreadRows(threadTree.filter(node => node.item.pinned), rowExpansion), [threadTree, rowExpansion]);
  const chatThreads = useMemo(() => visibleThreadRows(threadTree.filter(node => node.item.mode === "chat" && !node.item.pinned), rowExpansion), [threadTree, rowExpansion]);
  const workspaceRoots = useMemo(() => threadTree.filter(node => node.item.mode === "workspace" && !node.item.pinned), [threadTree]);
  // The store keeps its recency order (the new-conversation picker reads
  // `workspaces[0]` as "most recent"); pinning is this list's own rule, so the
  // groups are ordered here. Within each half the store's order is kept.
  const workspaceGroups = useMemo(() => {
    const groups = workspaces.filter(
      workspace => workspace.kind === "user" || workspaceRoots.some(node => node.item.workspaceId === workspace.id),
    );
    return [...groups.filter(workspace => workspace.pinned), ...groups.filter(workspace => !workspace.pinned)]
      .map((workspace) => {
        const roots = workspaceRoots.filter(node => node.item.workspaceId === workspace.id);
        const rows = visibleThreadRows(roots, rowExpansion);
        return {
          workspace,
          rows,
          threads: visibleThreadRows(roots, new Set(visibleThreads.map(thread => thread.id))).map(row => row.thread),
          // Whether this group's own page has more trees behind it (the
          // "load more" affordance is drawn under the group's rows).
          more: threadScopeHasMore?.(`workspace:${workspace.id}`) ?? false,
          loading: threadScopeLoading?.(`workspace:${workspace.id}`) ?? false,
        };
      })
      .filter((group) => {
        if (normalizedQuery.length === 0)
          return true;
        return group.workspace.name.toLowerCase().includes(normalizedQuery)
          || group.rows.some(row => threadMatchesQuery(row.thread));
      })
      .map(group => ({
        ...group,
        rows: group.rows.filter(({ thread }) => threadMatchesQuery(thread)),
        threads: group.threads.filter(thread => threadMatchesQuery(thread)),
      }));
  }, [workspaceRoots, workspaces, rowExpansion, visibleThreads, threadMatchesQuery, normalizedQuery, threadScopeHasMore, threadScopeLoading]);

  /**
   * Ask for the first page of every group the reader can see.
   *
   * A group's conversations live in their own page (`workspace:<id>`), and the
   * disclosure used to be the only thing that asked for one — so a group that
   * started *expanded* (which is the default, and every group after a restart)
   * drew no rows at all until the reader folded and unfolded it by hand. The
   * tree is the list's primary shape; a group that is open and empty is a
   * missing conversation, not a lazy one. Collapsing still saves the fetch, and
   * this effect asks again for whatever is open.
   */
  useEffect(() => {
    if (railView === "archived" || workspaceSectionCollapsed)
      return;
    for (const group of workspaceGroups) {
      if (!collapsedWorkspaces.has(group.workspace.id))
        ensureThreadScope?.(`workspace:${group.workspace.id}`);
    }
  }, [collapsedWorkspaces, ensureThreadScope, railView, workspaceGroups, workspaceSectionCollapsed]);

  const filteredPinnedThreads = useMemo(
    () => pinnedThreads.filter(({ thread }) => threadMatchesQuery(thread)),
    [pinnedThreads, threadMatchesQuery],
  );
  const filteredChatThreads = useMemo(
    () => chatThreads.filter(({ thread }) => threadMatchesQuery(thread)),
    [chatThreads, threadMatchesQuery],
  );

  // Memoized rather than computed inline: these three are dependencies of the
  // walkable-row list below (and of the row builders), and a fresh array every
  // render would rebuild all of it on every keystroke elsewhere in the app.
  const visibleWorkspaceGroups = useMemo(
    // A search shows every group: a match inside a folded group is a match the
    // reader cannot see, which is exactly what the search box is for.
    () => (workspaceSectionCollapsed && !queryActive ? [] : workspaceGroups),
    [workspaceSectionCollapsed, queryActive, workspaceGroups],
  );
  const visiblePinnedThreads = filteredPinnedThreads;
  const visibleChatThreads = useMemo(
    () => (chatSectionCollapsed && !queryActive ? [] : filteredChatThreads),
    [chatSectionCollapsed, queryActive, filteredChatThreads],
  );
  const hasAnyVisibleRow = useMemo(() => {
    if (!queryActive)
      return true;
    // The recent view draws every row of the filtered list, so it is the one
    // place that can answer this without asking its sections: a row the tree
    // folds away is still a row here.
    if (railView === "recent")
      return recent.rows.length > 0;
    // The archived view draws its own streams, not the active lists', so it too
    // answers from what it filtered — both machines' halves, and a shelved
    // workspace whose name matched counts even with no rows under it.
    if (railView === "archived") {
      return filteredArchivedThreads.length > 0
        || filteredArchivedWorkspaces.length > 0
        || archivedRemote.rows.length > 0
        || archivedRemote.workspaces.length > 0;
    }
    if (mergedMode) {
      return filteredRemoteRows.length > 0
        // An empty workspace heading is a hit too: its name matched, and the
        // heading is the whole of what this list has to show for it.
        || [...mergedWorkspaces.values()].some(rows => rows.length > 0);
    }
    return filteredPinnedThreads.length > 0
      || filteredChatThreads.length > 0
      || workspaceGroups.length > 0;
  }, [
    queryActive,
    mergedMode,
    railView,
    recent.rows.length,
    filteredRemoteRows,
    filteredPinnedThreads,
    filteredChatThreads,
    mergedWorkspaces,
    workspaceGroups,
    filteredArchivedThreads,
    filteredArchivedWorkspaces,
    archivedRemote,
  ]);

  /**
   * Which row is "current". A local thread is current while a list is showing
   * (both the chat and the workspace section draw conversation rows); a remote
   * row is current once its conversation is the one on screen.
   *
   * The workspace section used to be excluded, so a workspace thread was never
   * "current": the keyboard walk had no place to start and always jumped to the
   * first (or last) row — which is exactly the "within a workspace" step this
   * navigation needs.
   */
  const activeConversationKey = (active === "chat" || active === "workspace") && activeThreadId
    ? `local::${activeThreadId}`
    : activeRemoteKey;

  /**
   * One shelved conversation's row, shared by the loose list and the workspace
   * groups so a row cannot gain the restore menu in one place and lose it in
   * the other.
   *
   * `depth`/`hasChildren`/`expanded` are the archived tree's: archiving shelves a
   * conversation with every fork under it, so the shelf has to draw them nested
   * or it shows one tree as several unrelated conversations.
   */
  function renderArchivedRow(row: ThreadTreeRow): React.ReactNode {
    const thread = row.thread;
    return (
      <ArchivedThreadRow
        active={thread.id === activeThreadId}
        depth={row.depth}
        expanded={archivedRowExpansion.has(thread.id)}
        hasChildren={row.hasChildren}
        key={thread.id}
        members={archivedTreeMembers(thread)}
        onDelete={onDeleteThread}
        onOpen={onOpenArchivedThread ?? onSelectThread}
        onRename={onRenameThread}
        onRestore={onRestoreThread}
        onToggleExpanded={toggleThreadExpanded}
        onToggleSelection={threadSelectionMode(thread) ? toggleThreadSelection : undefined}
        selected={selectedThreadIds.has(thread.id)}
        selectionMode={threadSelectionMode(thread)}
        thread={thread}
        whereLabel={whereLabelFor(thread)}
      />
    );
  }

  /**
   * One local row, built once and reused by both list modes. Extracted rather
   * than duplicated so a future row prop cannot be added to one list and
   * forgotten in the other.
   */
  function renderLocalRow(
    thread: StoredThread,
    depth = 0,
    hasChildren = false,
    compact = false,
    ageLabel?: string,
  ): React.ReactNode {
    return (
      <ThreadListItem
        active={thread.id === activeThreadId && (active === "chat" || railView === "recent")}
        ageLabel={ageLabel}
        archived={thread.status === "archived"}
        key={thread.id}
        compact={compact}
        menuOpen={openThreadMenuId === thread.id}
        pendingApprovalCount={pendingApprovalCounts.get(thread.id)}
        runStatus={threadRunStatuses[thread.id]}
        isStreaming={threadStreamingStatuses[thread.id]}
        selected={selectedThreadIds.has(thread.id)}
        selectionMode={threadSelectionMode(thread)}
        thread={thread}
        // The flat view says where a conversation lives on its own row; the
        // tree view leaves that to the heading above it. One row component, one
        // decision, taken where the list shape is known.
        whereLabel={railView === "recent" ? whereLabelFor(thread) : undefined}
        depth={depth}
        hasChildren={hasChildren}
        expanded={expandedThreads.has(thread.id)}
        onToggleExpanded={toggleThreadExpanded}
        unread={unreadThreadIds.has(thread.id)}
        onDeleteThread={onDeleteThread}
        onMenuOpenChange={handleThreadMenuOpenChange}
        onRenameThread={onRenameThread}
        onRestoreThread={onRestoreThread}
        onArchiveThread={onArchiveThread}
        onSelectThread={handleRowSelect}
        onTogglePinThread={onTogglePinThread}
        onToggleSelection={threadSelectionMode(thread) ? toggleThreadSelection : undefined}
      />
    );
  }

  const threadById = useMemo(
    () => new Map(visibleThreads.map(thread => [thread.id, thread])),
    [visibleThreads],
  );

  /**
   * Open a merged-list row: this machine's thread, or the host's conversation.
   *
   * A callback rather than a function declaration, because both walks below are
   * memoized rows producers and this is what they call to act.
   */
  const openRow = useCallback((row: MergedConversation) => {
    if (row.desktopId === null) {
      const thread = threadById.get(row.id);
      if (thread)
        onSelectThread(thread);
      return;
    }
    onOpenRemoteConversation?.(row);
  }, [onOpenRemoteConversation, onSelectThread, threadById]);

  /**
   * What the list draws, as the two navigation levels read it.
   *
   * **One description, two views.** A block is a conversation together with the
   * forks drawn under it — the unit the list ranks. A workspace's block is the
   * whole workspace, because that is how it is drawn: one heading, its
   * conversations under it.
   *
   * The fine move (`thread.*`) flattens the blocks that the current section shows;
   * the coarse move (`group.*`) steps between all of them, because a chat and a
   * workspace are siblings in the user's model even though the rail draws them in
   * two sections. Both read this one array, so they cannot disagree about what
   * comes next — the first version derived them separately and, in the merged
   * list, the fine move followed the tree order while the coarse move followed
   * the grouped order, so a step down and a step sideways disagreed about where a
   * workspace began.
   */
  const walkBlocks = useMemo(() => {
    type Section = "pinned" | "workspace" | "chat" | "recent";
    interface WalkBlock {
      section: Section;
      rows: { key: string; open: () => void }[];
      /** What the coarse move opens: the block's first conversation. */
      open: () => void;
    }
    /** Split consecutive rows that share a root into one block each. */
    const byRoot = <T,>(rows: T[], rootOf: (row: T) => string): T[][] => {
      const blocks: T[][] = [];
      let root: string | null = null;
      for (const row of rows) {
        const owner = rootOf(row);
        if (owner !== root || blocks.length === 0) {
          root = owner;
          blocks.push([]);
        }
        blocks[blocks.length - 1]!.push(row);
      }
      return blocks;
    };
    const toBlock = (section: Section, rows: { key: string; open: () => void }[], open?: () => void): WalkBlock => ({
      section,
      rows,
      open: open ?? (() => rows[0]?.open()),
    });

    if (railView === "recent") {
      // One block per conversation and the children its fold reveals: the view
      // draws a child only under its parent, so stepping by conversation must
      // not land on a row the reader cannot see, and the next stop after a
      // parent is the next conversation on the list rather than a worker the
      // parent explains.
      return byRoot(recent.rows, row => recent.roots.get(row.key) ?? row.key)
        .map(rows => toBlock("recent", rows.map(row => ({
          key: row.key,
          open: () => openRow(row),
        }))));
    }

    if (mergedMode) {
      // The merged list's own grouping decides its blocks — pinned, then the
      // workspaces, then the chats — so this cannot be a second opinion about
      // where a workspace begins.
      const { chats, pinned, workspaces } = groupMergedRows(mergedRowTree.rows, mergedRowTree.roots);
      const rootOf = (row: MergedConversation) => mergedRowTree.roots.get(row.key)?.key ?? row.key;
      const toRows = (row: MergedConversation) => ({ key: row.key, open: () => openRow(row) });
      return [
        ...byRoot(pinned, rootOf).map(rows => toBlock("pinned", rows.map(toRows))),
        // A folded-away section has no rows on screen, so the walk must not stop
        // on them either: the keyboard follows what is drawn, and the local list
        // already answers the same fold this way.
        ...(workspaceSectionCollapsed && !queryActive
          ? []
          : workspaces.map(group => toBlock("workspace", group.rows.map(toRows)))),
        ...byRoot(chats, rootOf).map(rows => toBlock("chat", rows.map(toRows))),
      ];
    }

    // This machine's list: a fork's root is decided by the thread tree, so a
    // pinned conversation and its forks are one block, and so is a chat.
    const rootOf = (id: string): string => {
      let current = id;
      for (let guard = 0; guard < 64; guard += 1) {
        const parent = threadParents.get(current);
        if (!parent)
          return current;
        current = parent;
      }
      return current;
    };
    const toRows = (row: { thread: StoredThread }) => ({
      key: `local::${row.thread.id}`,
      open: () => onSelectThread(row.thread),
    });
    return [
      ...byRoot(visiblePinnedThreads, row => rootOf(row.thread.id))
        .map(rows => toBlock("pinned", rows.map(toRows))),
      ...visibleWorkspaceGroups.map(group => toBlock(
        "workspace",
        group.rows.map(toRows),
        // A workspace with no conversations is still a stop, and opening it
        // selects the workspace rather than a row it does not have.
        () => (group.rows[0]
          ? onSelectThread(group.rows[0].thread)
          : onSelectWorkspace(group.workspace, [])),
      )),
      ...byRoot(visibleChatThreads, row => rootOf(row.thread.id))
        .map(rows => toBlock("chat", rows.map(toRows))),
    ];
  }, [
    mergedMode,
    mergedRowTree.rows,
    mergedRowTree.roots,
    onSelectThread,
    onSelectWorkspace,
    openRow,
    queryActive,
    railView,
    recent.roots,
    recent.rows,
    threadParents,
    workspaceSectionCollapsed,
    visibleChatThreads,
    visiblePinnedThreads,
    visibleWorkspaceGroups,
  ]);

  const firstResult = queryActive && railView !== "archived"
    ? walkBlocks.find(block => block.rows.length > 0)?.rows[0]
    : undefined;

  /** The rows the fine move walks: the blocks the current section draws. */
  const walkableRows = useMemo(
    () => walkBlocks
      .filter(block =>
        // The recent view is not split into the rail's sections — it is one list
        // whichever section the shell thinks is open — so every block it built
        // is walkable.
        block.section === "recent"
        || block.section === "pinned"
        || (active === "workspace" ? block.section === "workspace" : block.section === "chat"))
      .flatMap(block => block.rows),
    [active, walkBlocks],
  );

  /**
   * The coarse stops: **a workspace, or one conversation** — the two kinds of
   * thing the rail lists, and the level "which workspace / which chat" answers.
   *
   * This list spans *both* sections on purpose; opening a conversation is what
   * switches the section, because the shell derives it from the conversation's own
   * mode. Each stop carries the conversation ids that count as "on" it, so
   * stepping backwards from a fork returns to its own workspace rather than to
   * the next one over.
   */
  const groupStops = useMemo(
    () => walkBlocks.map(block => ({ keys: new Set(block.rows.map(row => row.key)), open: block.open })),
    [walkBlocks],
  );

  /** Move the selection by one row; from nothing, `next` opens the first row. */
  const stepConversation = useCallback((delta: 1 | -1) => {
    if (walkableRows.length === 0)
      return;
    const index = walkableRows.findIndex(row => row.key === activeConversationKey);
    const target = index === -1
      ? walkableRows[delta === 1 ? 0 : walkableRows.length - 1]
      : walkableRows[index + delta];
    target?.open();
  }, [activeConversationKey, walkableRows]);

  /**
   * Move to the next workspace or conversation.
   *
   * It lands on that stop's first conversation in both directions: the coarse
   * move means "take me to that workspace / that conversation", and the fine
   * move is then available to walk inside it. With nothing selected it starts
   * from the first (or last) stop, like the fine move does.
   */
  const stepGroup = useCallback((delta: 1 | -1) => {
    if (groupStops.length === 0)
      return;
    const index = activeConversationKey === null
      ? -1
      : groupStops.findIndex(stop => stop.keys.has(activeConversationKey));
    if (index === -1) {
      groupStops[delta === 1 ? 0 : groupStops.length - 1]?.open();
      return;
    }
    groupStops[index + delta]?.open();
  }, [activeConversationKey, groupStops]);

  // Only while the rail is showing a list: on Skills, Tasks or Remote there is no
  // order to walk, and the keys stay unclaimed instead of moving an invisible
  // selection.
  const listShowing = active === "chat" || active === "workspace";
  useCommand("thread.previous", () => stepConversation(-1), listShowing && walkableRows.length > 0);
  useCommand("thread.next", () => stepConversation(1), listShowing && walkableRows.length > 0);
  // A single stop has nowhere to step to, so the keys stay free rather than being
  // consumed for nothing.
  useCommand("group.previous", () => stepGroup(-1), listShowing && groupStops.length > 1);
  useCommand("group.next", () => stepGroup(1), listShowing && groupStops.length > 1);
  // Filtering the list is a jump to the field, not a search of its own: the
  // command palette (a separate, later entry) navigates, this narrows.
  useCommand("rail.search", () => setSearchOpen(true), listShowing);
  // Which list is drawn, one key per answer. The switch on screen has two
  // segments; a key that named one of them and meant "the other one when this is
  // already on" is a key whose second press does what its label does not say.
  useCommand("rail.view.recent", () => setRailView("recent"), listShowing);
  useCommand("rail.view.workspace", () => setRailView("workspace"), listShowing);

  /**
   * The device filter as one ring, in the order the picker above the list draws
   * it: all machines, this machine, then each paired machine.
   *
   * A cycle rather than a key that opens the picker: its menu is a pointer target
   * (plain buttons, no roving focus), so opening it from the keyboard would get a
   * reader somewhere they still have to click. "The next machine" is one press.
   */
  const stepDevice = useCallback(() => {
    if (!onChangeDeviceFilter)
      return;
    const filterKey = (filter: DeviceFilter) => filter.kind === "all"
      ? "all"
      : `device::${filter.desktopId ?? "local"}`;
    const ring: DeviceFilter[] = [
      { kind: "all" },
      { desktopId: null, kind: "device" },
      ...remotePeers.map(peer => ({ desktopId: peer.desktopId, kind: "device" }) as const),
    ];
    const index = ring.findIndex(entry => filterKey(entry) === filterKey(deviceFilter));
    // A filter naming a machine this build no longer knows (`-1`) starts the
    // ring over instead of guessing where it would have been.
    onChangeDeviceFilter(ring[(index + 1) % ring.length]!);
  }, [deviceFilter, onChangeDeviceFilter, remotePeers]);
  // With no other machine paired the picker is not drawn either, and the key
  // stays unclaimed rather than consuming a press that changes nothing.
  useCommand("rail.device.next", stepDevice, listShowing && Boolean(onChangeDeviceFilter) && remotePeers.length > 0);

  /**
   * One workspace's heading, built once and used by both list modes.
   *
   * The merged list is handed this same node for this machine's workspaces, so a
   * workspace heading is not merely *like* the local list's — with its folder,
   * its pin marker, its menu and its click-to-select — it is the one the local
   * list renders. A second, similar heading in the merged list is how the two
   * lists drifted apart in the first place.
   */
  function renderWorkspaceHeader(workspace: StoredWorkspace, groupThreads: StoredThread[]): React.ReactNode {
    // A search opens every group (see `visibleWorkspaceGroups`): the toggle
    // must say what the list is actually doing.
    const collapsed = !queryActive && collapsedWorkspaces.has(workspace.id);
    const selected = activeWorkspaceId === workspace.id;
    return (
      // Right-click anywhere on the heading opens the same actions menu as the
      // `...` button.
      <div
        // The heading's group is *named*: its controls (the actions menu, the
        // "new chat" plus) are revealed by hovering this heading. The rail's
        // list area is itself an unnamed `group` — what the floating scrollbar
        // reveals on — so naming this one is what keeps the pointer anywhere
        // over the list from revealing every heading's controls at once.
        //
        // A selected heading is filled *and* ringed: the rail's hover is a pale
        // fill, so a fill alone left the reader unable to tell "this is the one
        // I opened" from "the pointer happens to be here".
        className={cn(
          "group/workspace flex h-7 w-full items-center gap-1 rounded-md px-2 text-left transition-colors hover:bg-surface-subtle",
          selected && "bg-surface-subtle ring-1 ring-inset ring-accent/40",
        )}
        aria-current={selected ? "true" : undefined}
        data-selected={selected ? "true" : undefined}
        onContextMenu={(event) => {
          event.preventDefault();
          setOpenWorkspaceMenuId(workspace.id);
        }}
      >
        <RailDisclosure
          collapsed={collapsed}
          label={collapsed ? t("activityRail.expandWorkspace") : t("activityRail.collapseWorkspace")}
          onToggle={() => {
            // Collapsing becomes real lazy loading: the group's conversations are
            // fetched when the group is first opened, not before.
            if (collapsed && ensureThreadScope)
              ensureThreadScope(`workspace:${workspace.id}`);
            toggleWorkspaceCollapsed(workspace.id);
          }}
        />
        <button
          className="flex min-w-0 flex-1 items-center gap-1 text-left"
          onClick={() => onSelectWorkspace(workspace, groupThreads)}
          type="button"
        >
          <Folder className="size-4 shrink-0 text-ink-soft" />
          {/* Named for the merged list's sake: the merged list renders *this*
              heading for this machine's workspaces, and its own assertions have
              to be able to address it (a heading whose rows come from another
              component is the pair that can disagree). */}
          <span
            className="min-w-0 flex-1 truncate text-13 font-semibold text-ink"
            data-testid="local-group-heading"
            title={workspace.name}
          >
            {workspace.name}
          </span>
          {/* A pinned group leads the list; the marker stays visible on hover
              like the row's own pin state, without a second control. */}
          {workspace.pinned
            ? <Pin aria-hidden className="size-3.5 shrink-0 text-accent" />
            : null}
        </button>
        <WorkspaceHeaderMenu
          open={openWorkspaceMenuId === workspace.id}
          workspace={workspace}
          onArchive={onArchiveWorkspace}
          onDelete={onDeleteWorkspace}
          onOpenChange={open => setOpenWorkspaceMenuId(open ? workspace.id : null)}
          onRename={onRenameWorkspace}
          onTogglePin={onTogglePinWorkspace}
          onSelect={selectionMode ? undefined : () => enterSelectionMode(workspace.id)}
        />
        <RailHeaderButton
          icon={<Plus className="size-3.5" />}
          label={t("activityRail.newChatInWorkspace", { name: workspace.name })}
          onClick={() => onNewChat(workspace.id)}
          // A group heading folds its controls away: the pointer crosses this
          // heading on the way to the list, and the group is already named by
          // the row below it. The remote workspace heading draws the same
          // control from the same component, so the two can no longer disagree
          // about whether it is visible.
          revealOnHover
        />
      </div>
    );
  }

  const toggleLabel = floating
    ? t("activityRail.pinSidebar")
    : expanded
      ? t("activityRail.collapseSidebar")
      : t("activityRail.expandSidebar");

  return (
    <nav
      className={cn(
        "relative flex h-full flex-col bg-surface transition-[width] duration-200",
        floating
          ? "w-full rounded-r-lg border-r border-line-soft/70 shadow-sidebar-floating"
          : "shrink-0 border-r border-line-soft/70",
        expanded ? "w-full" : "w-14 items-center",
      )}
    >
      <div
        className={cn(
          "relative flex h-12 shrink-0 select-none items-center px-2",
          expanded ? "justify-start" : "justify-center",
        )}
        onMouseDown={startWindowDrag}
      >
        <button
          aria-label={toggleLabel}
          title={toggleLabel}
          className={cn(
            "inline-flex size-8 items-center justify-center rounded-md border border-transparent text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink",
            // macOS reserves the top-left for the traffic lights; other platforms
            // (and macOS fullscreen, where the lights hide) sit near the edge.
            expanded && (reserveTrafficLights ? "absolute left-20 top-2" : "absolute left-2 top-2"),
          )}
          onClick={onToggleExpanded}
          type="button"
        >
          <PanelLeft className="size-3.5" />
        </button>
      </div>
      <div className={cn("flex min-h-0 flex-1 flex-col p-2", expanded ? "w-full" : "items-center gap-2")}>
        {expanded
          ? (
              <>
                {/* Named so a test can click a standing entry by its own label.
                    Clicking by body text was ambiguous: a conversation titled
                    "远程桌面…" also matched "远程", and the harness clicks the last
                    match, so the click opened a session instead of the rail entry. */}
                <div className="mb-3 shrink-0 space-y-0.5" data-testid="rail-nav">
                  {/* New Chat is pinned first and always drawn: the settings page
                      can reorder and hide the standing entries below it, never
                      this one. */}
                  <NavButton icon={SquarePen} label={t("activityRail.newChat")} onClick={() => onNewChat()} primary />
                  {railNav.entries.map((entry) => {
                    if (!entry.visible)
                      return null;
                    switch (entry.id) {
                      case "council":
                        return councilEnabled && <NavButton key="council" icon={CouncilIcon} indicator={councilDot} label={t("council:brand")} active={active === "council"} onClick={() => onChange("council")} />;
                      case "models":
                        return <NavButton key="models" icon={Sparkles} label={t("activityRail.models")} onClick={onOpenModels} />;
                      case "skills":
                        return (
                          <div className="relative" key="skills">
                            <NavButton
                              attention={skillAttention}
                              badge={skillCount != null && skillCount > 0 ? skillCount : null}
                              dot={!skillIntroDismissed}
                              icon={Blocks}
                              label={t("activityRail.skills")}
                              active={active === "skill"}
                              onClick={() => {
                                setSkillAttention(false);
                                onChange("skill");
                              }}
                            />
                            {!skillIntroDismissed && skillCount !== null
                              ? (
                                  <SkillIntroBubble
                                    count={skillCount}
                                    onDismiss={onDismissSkillIntro}
                                    onGo={() => {
                                      onDismissSkillIntro();
                                      setSkillAttention(false);
                                      onChange("skill");
                                    }}
                                  />
                                )
                              : null}
                          </div>
                        );
                      case "tasks":
                        return <NavButton key="tasks" icon={ListChecks} label={t("activityRail.tasks")} active={active === "tasks"} onClick={() => onChange("tasks")} />;
                      case "apps":
                        // Apps stay gated on their own switch as well as on
                        // this entry's visibility: a hidden Apps switch means
                        // the section does not exist at all.
                        return appsEnabled
                          ? (
                              <NavButton
                                key="apps"
                                active={active === "apps"}
                                icon={APPS_GLYPH}
                                label={t("activityRail.apps")}
                                onClick={() => onChange("apps")}
                              />
                            )
                          : null;
                      case "remote":
                        return (
                          <NavButton
                            key="remote"
                            active={active === "remote"}
                            icon={MonitorSmartphone}
                            indicator={remoteDot}
                            label={t("activityRail.remote")}
                            onClick={() => onChange("remote")}
                          />
                        );
                    }
                    return null;
                  })}
                </div>
                {featureItems.length > 0
                  ? (
                      <div className="mb-3 shrink-0 space-y-0.5">
                        {featureItems.map(item => (
                          <NavButton
                            key={item.id}
                            icon={item.icon}
                            label={item.label}
                            active={active === item.id}
                            onClick={() => onChange(item.id)}
                          />
                        ))}
                      </div>
                    )
                  : null}
                {/* Two rows, and each has one job — in this order.

                    The first narrows the list: the machine whose rows these are,
                    and the search. It sits *above* the switch, directly over the
                    list it filters, which is where it has always been; putting it
                    under the switch read as if the filter belonged to whichever
                    list happened to be selected.

                    The second answers "which list" — only the switch, nothing
                    else. Neither row offers a create action or a batch: those act
                    on something *inside* the list, so they live on the heading
                    they act on (a workspace, the chats section), which is also the
                    only place a reader can see what they mean. */}
                {showListTools
                  ? (
                      <div className="mb-2 flex shrink-0 items-center gap-1" data-testid="rail-list-tools">
                        {/* One machine standing behind the list is named by the
                            picker, `compact` because it shares this row with the
                            search. */}
                        {onChangeDeviceFilter && remotePeers.length > 0
                          ? (
                              <DeviceSelector
                                compact
                                filter={deviceFilter}
                                onChange={onChangeDeviceFilter}
                                onManage={() => onManageDesktops?.()}
                                onTakeControl={onTakeControlRemote}
                                peers={remotePeers}
                              />
                            )
                          : null}
                        {/* A compact search control that expands in place into
                            the field, keeping the conversation list in the same
                            spot when the reader starts typing. */}
                        {selectionMode
                          ? null
                          : (
                              <ConversationSearch
                                onClose={closeSearch}
                                onQueryChange={setSearchQuery}
                                onOpenResult={firstResult
                                  ? () => {
                                      firstResult.open();
                                      closeSearch();
                                    }
                                  : undefined}
                                onToggleOpen={() => setSearchOpen(current => !current)}
                                open={searchOpen}
                                query={searchQuery}
                              />
                            )}
                      </div>
                    )
                  : null}
                <div className="mb-2 flex h-7 shrink-0 items-center gap-1" data-testid="rail-view-band">
                  <div className="min-w-0 flex-1">
                    <RailViewSwitch
                      onChange={setRailView}
                      onMove={moveRailView}
                      order={railViewOrder}
                      view={railView}
                    />
                  </div>
                  {/*
                    The archive entry: a destination, not a third segment.

                    Quiet at rest — a small icon at the row's end, a notch below the
                    switch's own weight — but unmistakably *on* while the archived
                    view is showing: the switch's two segments are both off then, so
                    this icon is the only thing that can say which list the reader is
                    looking at. A pale hover fill would not carry that, so the active
                    state is the accent's own soft fill plus a ring.

                    The first archive pulses it once (with the guide bubble anchored
                    beside it) so a reader learns where a shelved conversation went.
                  */}
                  <span className="relative ml-auto shrink-0">
                    <button
                      aria-label={t("activityRail.viewArchived")}
                      aria-pressed={railView === "archived"}
                      className={cn(
                        "inline-flex size-6 items-center justify-center rounded-md transition-colors",
                        railView === "archived"
                          ? "bg-accent-soft text-accent ring-1 ring-inset ring-accent/50"
                          : "text-ink-muted hover:bg-surface-subtle hover:text-ink-soft",
                        archivePulse && "animate-archive-entry-pulse",
                      )}
                      data-testid="rail-archive-entry"
                      data-active={railView === "archived" ? "true" : undefined}
                      onClick={() => setRailView(railView === "archived" ? "workspace" : "archived")}
                      title={t("activityRail.viewArchived")}
                      type="button"
                    >
                      <Archive className="size-3.5" />
                    </button>
                    {archiveGuide?.visible
                      ? (
                          <ArchiveGuideBubble
                            onDismiss={archiveGuide.onDismiss}
                            onView={() => {
                            // "View archived" is the lesson: show the reader the
                            // destination, not a description of it.
                              setRailView("archived");
                              archiveGuide.onView();
                            }}
                          />
                        )
                      : null}
                  </span>
                </div>
                <div className="flex min-h-0 flex-1 flex-col">
                  <div className="group relative -mx-2 flex min-h-0 flex-1">
                    <div
                      ref={listScrollbar.scrollRef}
                      className="floating-scrollbar min-h-0 flex-1 overflow-y-auto px-2"
                      data-activity-rail-scroll="true"
                      onScroll={listScrollbar.handleScroll}
                    >
                      <div ref={listScrollbar.contentRef} className="flex min-h-full flex-col" data-activity-rail-content="true">
                        {!hasAnyVisibleRow
                          ? (
                              <div className="flex flex-col items-center gap-2 px-3 py-8 text-center" data-testid="no-matches" role="status">
                                <SearchX aria-hidden className="size-5 text-ink-muted" />
                                <div className="text-13 font-medium text-ink">{noMatchesText}</div>
                                <p className="text-xs leading-5 text-ink-muted">{t("activityRail.searchHint")}</p>
                              </div>
                            )
                          : null}
                        {railView === "archived"
                          ? (
                              <div className="space-y-3" data-testid="rail-archived-view">
                                <div className="space-y-0.5">
                                  <ArchivedSectionHeading
                                    collapsed={archivedWorkspacesCollapsed && !queryActive}
                                    icon={<Folder className="size-3.5" />}
                                    label={t("activityRail.archivedWorkspacesHeader")}
                                    onToggle={() => setArchivedWorkspacesCollapsed(value => !value)}
                                  />
                                  {archivedWorkspacesCollapsed && !queryActive
                                    ? null
                                    : filteredArchivedWorkspaces.length === 0
                                      && archivedRemote.workspaces.length === 0
                                      ? (queryActive ? null : <ArchivedEmpty label={t("activityRail.archivedWorkspacesEmpty")} />)
                                      : (
                                          <>
                                            {filteredArchivedWorkspaces.map((workspace) => {
                                              const groupThreads = archivedThreadsForWorkspace(workspace.id);
                                              return (
                                                <ArchivedWorkspaceGroup
                                                  count={groupThreads?.length ?? null}
                                                  expanded={archivedGroupExpanded(workspace.id)}
                                                  key={workspace.id}
                                                  menu={(
                                                    <ArchivedWorkspaceMenu
                                                      open={openArchivedWorkspaceMenuId === workspace.id}
                                                      onDelete={onDeleteArchivedWorkspace ?? onDeleteWorkspace}
                                                      onOpenChange={open => setOpenArchivedWorkspaceMenuId(open ? workspace.id : null)}
                                                      onRename={onRenameWorkspace}
                                                      onRestore={restoreArchivedWorkspace}
                                                      onReveal={() => void openPath(workspace.path).catch(() => {})}
                                                      onSelectConversations={() => enterSelectionMode(`archived-workspace:${workspace.id}`)}
                                                      workspace={workspace}
                                                    />
                                                  )}
                                                  name={workspace.name}
                                                  onOpenMenu={() => setOpenArchivedWorkspaceMenuId(workspace.id)}
                                                  onToggle={() => {
                                                    const next = !expandedArchivedWorkspaces.has(workspace.id);
                                                    if (next)
                                                      archiveView.ensureWorkspaceThreads(workspace.id);
                                                    toggleArchivedWorkspace(workspace.id);
                                                  }}
                                                >
                                                  <ArchivedWorkspaceContents
                                                    expanded={archivedRowExpansion}
                                                    hasMore={archiveView.workspaceNextCursor[workspace.id] !== null
                                                      && archiveView.workspaceNextCursor[workspace.id] !== undefined}
                                                    loading={archiveView.loading}
                                                    onDelete={onDeleteThread}
                                                    onLoadMore={() => void archiveView.loadAllWorkspaceThreads(workspace.id)}
                                                    onRename={onRenameThread}
                                                    onRestore={onRestoreThread}
                                                    onToggleExpanded={toggleThreadExpanded}
                                                    remaining={archiveView.workspaceRemaining[workspace.id] ?? 0}
                                                    onOpen={onOpenArchivedThread ?? onSelectThread}
                                                    onToggleSelection={toggleThreadSelection}
                                                    selectedIds={selectedThreadIds}
                                                    selectionMode={selectionMode && selectionScope === `archived-workspace:${workspace.id}`}
                                                    threads={groupThreads}
                                                  />
                                                </ArchivedWorkspaceGroup>
                                              );
                                            })}
                                            {/* A host's shelves, drawn with the same
                                                heading and the machine's glyph:
                                                the archived view is where both
                                                machines' hidden work lives, and a
                                                shelf that only appeared on the
                                                other machine's own screen would
                                                be the one thing this list could
                                                not reach. */}
                                            {archivedRemote.workspaces.map((group) => {
                                              const desktopId = group.desktopId;
                                              if (!desktopId)
                                                return null;
                                              const peer = remotePeers.find(entry => entry.desktopId === desktopId);
                                              const name = group.label ?? t("activityRail.workspace");
                                              const workspaceId = group.workspaceId ?? "";
                                              return (
                                                <ArchivedWorkspaceGroup
                                                  count={group.rows.length}
                                                  deviceIcon={(
                                                    <span aria-hidden className="pointer-events-none shrink-0" data-testid="remote-source-icon">
                                                      <PeerIconGlyph className="size-3" id={peer?.icon} />
                                                    </span>
                                                  )}
                                                  expanded={archivedGroupExpanded(group.key)}
                                                  key={group.key}
                                                  menu={(
                                                    <RemoteWorkspaceMenu
                                                      archived
                                                      canArchive={peerCanArchive(peer)}
                                                      desktopId={desktopId}
                                                      name={name}
                                                      onChanged={() => onRemoteConversationsChanged?.()}
                                                      onRename={onRenameRemoteWorkspace
                                                        ? () => onRenameRemoteWorkspace({ desktopId, name: group.label ?? "", workspaceId })
                                                        : undefined}
                                                      pinned={false}
                                                      workspaceId={workspaceId}
                                                    />
                                                  )}
                                                  name={name}
                                                  onToggle={() => toggleArchivedWorkspace(group.key)}
                                                >
                                                  {group.rows.length === 0
                                                    ? (
                                                        <div className="px-4 py-1 text-xs text-ink-muted">
                                                          {t("activityRail.archivedThreadsEmpty")}
                                                        </div>
                                                      )
                                                    : (
                                                        <div className="space-y-0.5 pl-2">
                                                          {group.rows.map(row => (
                                                            <RemoteConversationRow
                                                              active={row.key === activeRemoteKey}
                                                              archived
                                                              canArchive={peerCanArchive(peer)}
                                                              compact
                                                              conversation={row}
                                                              depth={1}
                                                              key={row.key}
                                                              onChanged={() => onRemoteConversationsChanged?.()}
                                                              onDeletedRemote={conversation => onRemoteConversationDeleted(conversation)}
                                                              onOpen={conversation => onOpenRemoteConversation?.(conversation)}
                                                              onOpenRename={conversation => onRenameRemoteConversation?.(conversation)}
                                                              peer={peer}
                                                            />
                                                          ))}
                                                        </div>
                                                      )}
                                                </ArchivedWorkspaceGroup>
                                              );
                                            })}
                                          </>
                                        )}
                                  {!archivedWorkspacesCollapsed && archiveView.hasMoreWorkspaces && archivedQuery.length === 0
                                    ? (
                                        <button
                                          className="w-full rounded-md px-2 py-1 text-left text-xs text-ink-muted transition-colors hover:bg-surface-subtle hover:text-ink-soft"
                                          data-testid="rail-archived-workspaces-more"
                                          onClick={() => void archiveView.loadMoreWorkspaces()}
                                          type="button"
                                        >
                                          {t("activityRail.loadMore")}
                                        </button>
                                      )
                                    : null}
                                </div>
                                <div className="space-y-0.5">
                                  <ArchivedSectionHeading
                                    action={archiveView.threads.length > 0 && !selectionMode
                                      ? (
                                          <ChatSectionMenu
                                            label={t("activityRail.archivedThreadsActions")}
                                            open={chatSectionMenuOpen}
                                            onOpenChange={setChatSectionMenuOpen}
                                            onSelect={() => enterSelectionMode("archived")}
                                          />
                                        )
                                      : null}
                                    collapsed={archivedThreadsCollapsed && !queryActive}
                                    icon={<MessageSquare className="size-3.5" />}
                                    label={t("activityRail.archivedThreadsHeader")}
                                    onToggle={() => setArchivedThreadsCollapsed(value => !value)}
                                  />
                                  {archivedThreadsCollapsed && !queryActive
                                    ? null
                                    : looseArchivedRows.length === 0 && archivedRemote.rows.length === 0
                                      ? (queryActive ? null : <ArchivedEmpty label={t("activityRail.archivedThreadsEmpty")} />)
                                      : (
                                          <>
                                            {looseArchivedRows.map(row => renderArchivedRow(row))}
                                            {/* Conversations a host shelved on
                                                their own (a chat, or one its
                                                workspace list no longer covers),
                                                drawn as plain rows with the
                                                machine's glyph. A shelved
                                                workspace's conversations stay
                                                under its heading above. */}
                                            {archivedRemote.rows.map((row) => {
                                              const peer = row.desktopId
                                                ? remotePeers.find(entry => entry.desktopId === row.desktopId)
                                                : undefined;
                                              return (
                                                <RemoteConversationRow
                                                  active={row.key === activeRemoteKey}
                                                  archived
                                                  canArchive={peerCanArchive(peer)}
                                                  conversation={row}
                                                  key={row.key}
                                                  onChanged={() => onRemoteConversationsChanged?.()}
                                                  onDeletedRemote={conversation => onRemoteConversationDeleted(conversation)}
                                                  onOpen={conversation => onOpenRemoteConversation?.(conversation)}
                                                  onOpenRename={conversation => onRenameRemoteConversation?.(conversation)}
                                                  peer={peer}
                                                  // The shelf is flat too: a shelved
                                                  // conversation says where it lived,
                                                  // as the recent view's rows do.
                                                  whereLabel={row.mode === "chat"
                                                    ? t("activityRail.chat")
                                                    : row.workspaceName ?? t("activityRail.workspace")}
                                                />
                                              );
                                            })}
                                          </>
                                        )}
                                  {!archivedThreadsCollapsed && archiveView.hasMoreThreads
                                    ? (
                                        <RailLoadMoreRow
                                          compact
                                          count={archiveView.threadsRemaining}
                                          disabled={archiveView.loading}
                                          onClick={() => void archiveView.loadAllThreads()}
                                        />
                                      )
                                    : null}
                                  {/* Development only: a released build has no
                                      "show the guide again" control. */}
                                  {DEV && onShowArchiveGuide
                                    ? (
                                        <button
                                          className="mt-2 w-full rounded-md px-2 py-1 text-left text-xs text-ink-muted underline decoration-line-soft underline-offset-2 transition-colors hover:text-ink-soft"
                                          data-testid="rail-archive-guide-again"
                                          onClick={onShowArchiveGuide}
                                          type="button"
                                        >
                                          {t("activityRail.archiveGuideAgain")}
                                        </button>
                                      )
                                    : null}
                                </div>
                              </div>
                            )
                          : null}
                        {/* One list component for both views and both list modes:
                            the recent view holds a host's rows and this machine's
                            together, which is exactly the merge, and the tree view
                            is the merge grouped by workspace. */}
                        {railView === "archived"
                          ? null
                          : mergedMode || railView === "recent"
                            ? (
                                <MergedRows
                                  activeKey={activeConversationKey}
                                  searching={queryActive}
                                  ageLabels={railView === "recent" ? recentAgeLabels : undefined}
                                  chatSectionCollapsed={queryActive ? false : chatSectionCollapsed}
                                  collapsedWorkspaces={queryActive ? NO_FOLDED_GROUPS : collapsedWorkspaces}
                                  filter={deviceFilter}
                                  onChangedRemote={() => onRemoteConversationsChanged?.()}
                                  onDeletedRemote={conversation => onRemoteConversationDeleted(conversation)}
                                  onNewChat={() => onNewChat()}
                                  onNewChatInWorkspace={(desktopId, workspaceId) =>
                                    onNewChatOnRemote?.(desktopId, workspaceId)}
                                  onNewWorkspace={onNewWorkspace}
                                  onNewWorkspaceOnRemote={onNewWorkspaceOnRemote}
                                  onOpenRemote={conversation => onOpenRemoteConversation?.(conversation)}
                                  onRenameRemote={conversation => onRenameRemoteConversation?.(conversation)}
                                  onRenameRemoteWorkspace={target => onRenameRemoteWorkspace?.(target)}
                                  onSelectChats={() => enterSelectionMode("chat")}
                                  onSelectWorkspaceChats={groupKey => enterSelectionMode(groupKey)}
                                  onToggleChatSection={() => setChatSectionCollapsed(value => !value)}
                                  onToggleRemoteExpanded={toggleRemoteThreadExpanded}
                                  onToggleWorkspace={toggleWorkspaceCollapsed}
                                  onToggleWorkspaceSection={() => setWorkspaceSectionCollapsed(value => !value)}
                                  workspaceSectionCollapsed={queryActive ? false : workspaceSectionCollapsed}
                                  peers={remotePeers}
                                  remoteSelection={{
                                    selectable: isRemoteRowSelectable,
                                    selected: row => selectedRemoteKeys.has(row.key),
                                    toggle: toggleRemoteSelection,
                                  }}
                                  expandedRemoteRows={expandedRemoteThreads}
                                  rowMeta={railView === "recent" ? recent.meta : mergedRowTree.meta}
                                  rowRoots={mergedRowTree.roots}
                                  renderLocalGroupHeader={(workspaceId) => {
                                    const found = visibleWorkspaceGroups.find(item => item.workspace.id === workspaceId);
                                    return found ? renderWorkspaceHeader(found.workspace, found.threads) : null;
                                  }}
                                  renderLocalRow={renderLocalRow}
                                  recentMore={railView === "recent" ? recentMore : undefined}
                                  recentMoreBusy={recentLoading}
                                  remoteMore={remoteSessionsRemaining}
                                  onShowMoreRemote={onLoadMoreRemoteSessions
                                    ? () => void onLoadMoreRemoteSessions()
                                    : undefined}
                                  recentSections={railView === "recent" ? recent.sections : undefined}
                                  rows={railView === "recent" ? recent.rows : mergedRowTree.rows}
                                  selectionMode={selectionMode}
                                  threadById={threadById}
                                  view={railView === "recent" ? "recent" : "tree"}
                                  workspaces={mergedWorkspaces}
                                  onShowMoreRecent={() => void loadRemainingThreadScope?.("recent")}
                                />
                              )
                            : null}
                        {railView === "recent" || mergedMode || railView === "archived"
                          ? null
                          : (
                              <>
                                {visiblePinnedThreads.length > 0
                                  ? (
                                      <div className="mb-3 space-y-0.5">
                                        <div className="sticky top-0 z-20 flex h-6 items-center bg-surface px-2 text-xs font-medium text-ink-muted">
                                          <span>{t("activityRail.pinnedHeader")}</span>
                                        </div>
                                        {visiblePinnedThreads.map(({ thread, depth, hasChildren }) => (
                                          <ThreadListItem
                                            active={thread.id === activeThreadId}
                                            archived={thread.status === "archived"}
                                            key={thread.id}
                                            menuOpen={openThreadMenuId === thread.id}
                                            pendingApprovalCount={pendingApprovalCounts.get(thread.id)}
                                            runStatus={threadRunStatuses[thread.id]}
                                            selected={selectedThreadIds.has(thread.id)}
                                            selectionMode={threadSelectionMode(thread)}
                                            thread={thread}
                                            depth={depth}
                                            hasChildren={hasChildren}
                                            expanded={expandedThreads.has(thread.id)}
                                            onToggleExpanded={toggleThreadExpanded}
                                            isStreaming={threadStreamingStatuses[thread.id]}
                                            unread={unreadThreadIds.has(thread.id)}
                                            onDeleteThread={onDeleteThread}
                                            onMenuOpenChange={handleThreadMenuOpenChange}
                                            onRenameThread={onRenameThread}
                                            onRestoreThread={onRestoreThread}
                                            onArchiveThread={onArchiveThread}
                                            onSelectThread={handleRowSelect}
                                            onTogglePinThread={onTogglePinThread}
                                            onToggleSelection={threadSelectionMode(thread) ? toggleThreadSelection : undefined}
                                          />
                                        ))}
                                      </div>
                                    )
                                  : null}
                                <div className="space-y-0.5">
                                  <div className="sticky top-0 z-20 flex h-6 items-center justify-between bg-surface px-2 text-xs font-medium text-ink-muted">
                                    <span>{t("activityRail.workspace")}</span>
                                    <div className="flex items-center gap-0.5">
                                      <SectionToggle
                                        collapsed={workspaceSectionCollapsed}
                                        label={workspaceSectionCollapsed
                                          ? t("activityRail.expandWorkspaceSection")
                                          : t("activityRail.collapseWorkspaceSection")}
                                        onToggle={() => setWorkspaceSectionCollapsed(value => !value)}
                                      />
                                      <button
                                        aria-label={t("activityRail.newWorkspace")}
                                        className="inline-flex size-5 items-center justify-center rounded text-ink-muted transition-colors hover:bg-surface-subtle hover:text-ink-soft"
                                        onClick={onNewWorkspace}
                                        title={t("activityRail.newWorkspace")}
                                        type="button"
                                      >
                                        <Plus className="size-3.5" />
                                      </button>
                                    </div>
                                  </div>
                                  {!queryActive && !workspaceSectionCollapsed && workspaceGroups.length === 0 && (filteredChatThreads.length === 0 || chatSectionCollapsed)
                                    ? (
                                        <div className="px-2 py-1 text-xs text-ink-muted" data-testid="no-matches-workspace">{t("activityRail.noWorkspaceThreads")}</div>
                                      )
                                    : null}
                                  {visibleWorkspaceGroups.map(({ workspace, threads: groupThreads, rows, more, loading }) => {
                                    const collapsed = !queryActive && collapsedWorkspaces.has(workspace.id);
                                    return (
                                      <div key={workspace.id} className="space-y-0.5">
                                        {renderWorkspaceHeader(workspace, groupThreads)}
                                        {!collapsed && groupThreads.length > 0
                                          ? (
                                              <div className="space-y-0.5">
                                                {rows.map(({ thread, depth, hasChildren }) => (
                                                  <ThreadListItem
                                                    active={thread.id === activeThreadId}
                                                    archived={thread.status === "archived"}
                                                    key={thread.id}
                                                    menuOpen={openThreadMenuId === thread.id}
                                                    pendingApprovalCount={pendingApprovalCounts.get(thread.id)}
                                                    runStatus={threadRunStatuses[thread.id]}
                                                    selected={selectedThreadIds.has(thread.id)}
                                                    selectionMode={threadSelectionMode(thread)}
                                                    thread={thread}
                                                    depth={depth}
                                                    hasChildren={hasChildren}
                                                    expanded={expandedThreads.has(thread.id)}
                                                    onToggleExpanded={toggleThreadExpanded}
                                                    isStreaming={threadStreamingStatuses[thread.id]}
                                                    unread={unreadThreadIds.has(thread.id)}
                                                    compact
                                                    onDeleteThread={onDeleteThread}
                                                    onMenuOpenChange={handleThreadMenuOpenChange}
                                                    onRenameThread={onRenameThread}
                                                    onRestoreThread={onRestoreThread}
                                                    onArchiveThread={onArchiveThread}
                                                    onSelectThread={handleRowSelect}
                                                    onTogglePinThread={onTogglePinThread}
                                                    onToggleSelection={threadSelectionMode(thread) ? toggleThreadSelection : undefined}
                                                  />
                                                ))}
                                                {more
                                                  ? (
                                                      <RailLoadMoreRow
                                                        compact
                                                        count={threadScopeRemaining?.(`workspace:${workspace.id}`) ?? 0}
                                                        disabled={loading}
                                                        onClick={() => void loadRemainingThreadScope?.(`workspace:${workspace.id}`)}
                                                      />
                                                    )
                                                  : null}
                                              </div>
                                            )
                                          : null}
                                      </div>
                                    );
                                  })}
                                </div>
                                <div className="mt-3 flex flex-1 flex-col space-y-0.5">
                                  <div className="sticky top-0 z-20 flex h-6 items-center justify-between bg-surface px-2 text-xs font-medium text-ink-muted">
                                    <span>{t("activityRail.chatHeader")}</span>
                                    <div className="flex items-center gap-0.5">
                                      <SectionToggle
                                        collapsed={chatSectionCollapsed}
                                        label={chatSectionCollapsed
                                          ? t("activityRail.expandChatSection")
                                          : t("activityRail.collapseChatSection")}
                                        onToggle={() => setChatSectionCollapsed(value => !value)}
                                      />
                                      {!selectionMode
                                        ? (
                                            <ChatSectionMenu
                                              open={chatSectionMenuOpen}
                                              onOpenChange={setChatSectionMenuOpen}
                                              onSelect={() => enterSelectionMode("chat")}
                                            />
                                          )
                                        : null}
                                      <button
                                        aria-label={t("activityRail.newChatShort")}
                                        className="inline-flex size-5 items-center justify-center rounded text-ink-muted transition-colors hover:bg-surface-subtle hover:text-ink-soft"
                                        onClick={() => onNewChat()}
                                        title={t("activityRail.newChatShort")}
                                        type="button"
                                      >
                                        <Plus className="size-3.5" />
                                      </button>
                                    </div>
                                  </div>
                                  {!queryActive && !chatSectionCollapsed && filteredChatThreads.length === 0
                                    ? (
                                        <div className="px-2 py-1 text-xs text-ink-muted">{t("activityRail.noChats")}</div>
                                      )
                                    : null}
                                  <div className="shrink-0 space-y-0.5">
                                    {visibleChatThreads.map(({ thread, depth, hasChildren }) => renderLocalRow(thread, depth, hasChildren))}
                                    {(threadScopeHasMore?.("chat") ?? false)
                                      ? (
                                          <RailLoadMoreRow
                                            count={threadScopeRemaining?.("chat") ?? 0}
                                            disabled={threadScopeLoading?.("chat") ?? false}
                                            onClick={() => void loadRemainingThreadScope?.("chat")}
                                          />
                                        )
                                      : null}
                                  </div>
                                </div>
                              </>
                            )}
                      </div>
                    </div>
                    <FloatingScrollbar
                      scrollbar={listScrollbar.scrollbar}
                      onPointerDown={listScrollbar.handleThumbPointerDown}
                    />
                  </div>
                  {selectionMode
                    ? (
                        <ActivityRailSelectionToolbar
                          onArchive={railView === "archived" || !onBatchArchiveThreads
                            ? undefined
                            : () => onBatchArchiveThreads(selectedLocalThreads)}
                          onRestore={railView === "archived" && onBatchRestoreThreads
                            ? () => void onBatchRestoreThreads(selectedLocalThreads)
                            : undefined}
                          selectedCount={selectedCount}
                          totalCount={totalCount}
                          onCancel={exitSelectionMode}
                          onDelete={deleteSelected}
                          onToggleAll={selectedCount === totalCount && totalCount > 0 ? deselectAll : selectAll}
                        />
                      )
                    : null}
                </div>
              </>
            )
          : (
              <>
                <IconButton
                  icon={<SquarePen className="size-4" />}
                  label={t("activityRail.newChatShort")}
                  active={false}
                  onClick={() => onNewChat()}
                />
                {railNav.entries.map((entry) => {
                  if (!entry.visible)
                    return null;
                  switch (entry.id) {
                    case "council":
                      return councilEnabled && (
                        <IconButton
                          key="council"
                          icon={(
                            <span className="relative inline-flex">
                              <CouncilIcon className="size-4" />
                              {councilDot}
                            </span>
                          )}
                          label={councilNewBriefs ? `${t("council:brand")} · ${t("council:newBriefs")}` : t("council:brand")}
                          active={active === "council"}
                          onClick={() => onChange("council")}
                        />
                      );
                    case "models":
                      return (
                        <IconButton
                          key="models"
                          icon={<Sparkles className="size-4" />}
                          label={t("activityRail.models")}
                          active={false}
                          onClick={onOpenModels}
                        />
                      );
                    case "skills":
                      return (
                        <IconButton
                          key="skills"
                          icon={<Blocks className="size-4" />}
                          label={t("activityRail.skills")}
                          active={active === "skill"}
                          onClick={() => {
                            setSkillAttention(false);
                            onChange("skill");
                          }}
                        />
                      );
                    case "tasks":
                      return (
                        <IconButton
                          key="tasks"
                          icon={<ListChecks className="size-4" />}
                          label={t("activityRail.tasks")}
                          active={active === "tasks"}
                          onClick={() => onChange("tasks")}
                        />
                      );
                    case "apps":
                      return appsEnabled
                        ? (
                            <IconButton
                              key="apps"
                              icon={<APPS_GLYPH className="size-4" />}
                              label={t("activityRail.apps")}
                              active={active === "apps"}
                              onClick={() => onChange("apps")}
                            />
                          )
                        : null;
                    case "remote":
                      return (
                        <IconButton
                          key="remote"
                          icon={(
                            <span className="relative inline-flex">
                              <MonitorSmartphone className="size-4" />
                              {remoteDot}
                            </span>
                          )}
                          label={t("activityRail.remote")}
                          active={active === "remote"}
                          onClick={() => onChange("remote")}
                        />
                      );
                  }
                  return null;
                })}
                {featureItems.map((item) => {
                  const Icon = item.icon;
                  return (
                    <IconButton
                      key={item.id}
                      icon={<Icon className="size-4" />}
                      label={item.label}
                      active={active === item.id}
                      onClick={() => onChange(item.id)}
                    />
                  );
                })}
                <IconButton
                  icon={<Folder className="size-4" />}
                  label={t("activityRail.workspace")}
                  active={active === "workspace"}
                  onClick={() => onChange("workspace")}
                />
                <IconButton
                  icon={<MessageSquare className="size-4" />}
                  label={t("activityRail.chat")}
                  active={active === "chat"}
                  onClick={() => onChange("chat")}
                />
              </>
            )}
      </div>
      <ActivityRailAccountFooter
        active={active}
        balance={futureBalance ?? null}
        communityEdition={communityEdition}
        expanded={expanded}
        hasUpdate={hasUpdate}
        onChange={onChange}
        onOpenUpdate={onOpenUpdate}
        onOpenSubscription={onOpenSubscription}
        onRecharge={onRecharge}
        subscription={futureSubscription}
        userEmail={userEmail}
      />
      {!floating ? <div className="pointer-events-none absolute inset-y-0 right-0 z-30 w-6 shadow-sidebar-divider" /> : null}
    </nav>
  );
}

/**
 * This machine's list order: active before archived, pinned before the rest,
 * then newest started.
 *
 * The last key is the conversation's *creation* time, not its last reply. A
 * streaming run rewrites the activity stamp about once a second, so ranking by
 * that swapped rows under the reader's thumb for as long as a run was going —
 * a row would climb above its neighbours and back again. A creation time does
 * not move, so a row — pinned or not — keeps the place it was given when the
 * conversation was made. `sort` is stable, so the store's order breaks a tie
 * (two conversations created in the same millisecond).
 */
function sortThreads(items: StoredThread[]) {
  return [...items].sort((a, b) => {
    if (a.status !== b.status)
      return a.status === "active" ? -1 : 1;
    if (a.pinned !== b.pinned)
      return a.pinned ? -1 : 1;
    return b.createdAt - a.createdAt;
  });
}

/**
 * Collapse/expand chevron for a top-level list section header (Workspace / Chat),
 * sized to sit next to that header's `+` button.
 */
function SectionToggle({
  collapsed,
  label,
  onToggle,
}: {
  collapsed: boolean;
  label: string;
  onToggle: () => void;
}) {
  return (
    <button
      aria-expanded={!collapsed}
      aria-label={label}
      className="inline-flex size-5 items-center justify-center rounded text-ink-muted transition-colors hover:bg-surface-subtle hover:text-ink-soft"
      onClick={onToggle}
      title={label}
      type="button"
    >
      {collapsed ? <ChevronRight className="size-3.5" /> : <ChevronDown className="size-3.5" />}
    </button>
  );
}

/**
 * A full-width expanded-rail nav button (New Chat, Models, feature entries). The
 * Settings entry keeps its own accent active style and isn't built on this.
 */
function NavButton({
  icon: Icon,
  label,
  onClick,
  active = false,
  primary = false,
  indicator = null,
  attention = false,
  badge = null,
  dot = false,
}: {
  icon: LucideIcon;
  label: string;
  onClick: () => void;
  active?: boolean;
  /** New Chat: solid ink label with no hover recolor, muted icon. */
  primary?: boolean;
  /** Optional dot overlaid on the icon's top-right (e.g. remote connection). */
  indicator?: ReactNode;
  /** Short accent pulse drawing the eye to this entry (skill-guide dismissal). */
  attention?: boolean;
  /** Count capsule at the row's right edge (Skills installed count). */
  badge?: number | null;
  /** Blue "unread intro" dot at the row's right edge. */
  dot?: boolean;
}) {
  return (
    <button
      className={cn(
        "flex h-8 w-full items-center gap-2 rounded-md border border-transparent px-2 text-sm font-medium transition-colors hover:bg-surface-subtle",
        primary ? "text-ink" : "text-ink-soft hover:text-ink",
        active && "bg-surface-subtle text-ink",
        attention && "animate-skill-entry-pulse border-accent/50 bg-accent-soft text-accent",
      )}
      onClick={onClick}
      type="button"
    >
      <span className="relative inline-flex shrink-0">
        <Icon className={cn("size-4", primary && "text-ink-soft")} />
        {indicator}
      </span>
      <span className="truncate">{label}</span>
      {(badge != null && badge > 0) || dot
        ? (
            <span className="ml-auto flex shrink-0 items-center gap-1.5">
              {badge != null && badge > 0
                ? (
                    <span className="rounded-full bg-accent-soft px-1.5 py-0.5 text-2xs font-semibold leading-none text-accent">
                      {badge}
                    </span>
                  )
                : null}
              {dot ? <span className="size-2 rounded-full bg-accent" /> : null}
            </span>
          )
        : null}
    </button>
  );
}
