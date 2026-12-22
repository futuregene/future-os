import type { ReactNode } from "react";
import type { DeviceFilter, MergedConversation, RemoteWorkspaceRow, RemoteWorkspaceTarget } from "../../features/remote-peer/mergeConversations";
import type { RemotePeer } from "../../features/remote-peer/remotePeerClient";
import type { StoredThread } from "../../integrations/storage/threadStore";
import type { RecentSection, RecentSectionKind } from "./recentOrder";
import { Plus } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { groupMergedRows } from "../../features/remote-peer/mergeConversations";
import { PeerIconGlyph } from "../../features/remote-peer/PeerIconGlyph";
import { peerBadgeText } from "../../features/remote-peer/peerIcons";
import { peerCanArchive } from "../../features/remote-peer/peerStatus";
import { RemoteWorkspaceMenu } from "../../features/remote-peer/RemoteWorkspaceMenu";
import { ChatSectionMenu } from "./ActivityRailMenus";
import { RailGroupHeader, RailHeaderButton, RailSectionHeader, RailSectionToggle } from "./RailChrome";
import { RailLoadMoreRow } from "./RailRow";
import { RemoteConversationRow } from "./RemoteConversationRow";

/**
 * The merged list's rows: pinned, then workspaces, then chats.
 *
 * The same shape, headings, folding and controls as the local list, because they
 * are the same list to the reader. Where it differs, it says why:
 *
 * - A group is keyed by `(machine, workspace id)`, not by name: a workspace
 *   called "future-os" exists on two machines at once, and merging them would
 *   file one machine's rows under the other's heading.
 * - A group heading carries the machine's icon (after the name), since with
 *   several machines in one list the name alone does not say where it is from.
 *
 * Local rows are supplied by the rail as already-built nodes, and so are local
 * group headings. That is deliberate: the rail owns their props (selection mode,
 * approvals, run status, unread, the workspace menu), and rebuilding them here
 * would mean two places to update whenever either gains a prop — which is how
 * one list ends up subtly different from the other.
 *
 * **The fold state is the rail's, passed in.** This component used to call
 * `useCollapsedWorkspaces` again, which is a *second* `useState` over the same
 * localStorage key — so the rail's copy drove the heading (chevron, label) and
 * this copy drove the rows. They agree only at mount, and then: folding a
 * workspace flipped the heading while its conversations stayed, and expanding
 * one after a restart flipped the heading while the conversations stayed hidden.
 * That is the reported "a local workspace's list is empty", and it is why there
 * is one instance now.
 */
export function MergedRows({
  activeKey,
  searching = false,
  ageLabels,
  chatSectionCollapsed,
  collapsedWorkspaces,
  filter,
  onChangedRemote,
  onDeletedRemote,
  onNewChat,
  onNewChatInWorkspace,
  onNewWorkspace,
  onNewWorkspaceOnRemote,
  onOpenRemote,
  onRenameRemote,
  onRenameRemoteWorkspace,
  onSelectChats,
  onSelectWorkspaceChats,
  onToggleChatSection,
  onToggleRemoteExpanded,
  onToggleWorkspace,
  peers,
  remoteSelection,
  renderLocalGroupHeader,
  onShowMoreRecent,
  recentMore,
  recentMoreBusy,
  onShowMoreRemote,
  remoteMore,
  recentSections,
  renderLocalRow,
  rowMeta,
  rowRoots,
  rows,
  selectionMode,
  threadById,
  expandedRemoteRows,
  view = "tree",
  workspaceSectionCollapsed,
  onToggleWorkspaceSection,
  workspaces: hostWorkspaces,
}: {
  searching?: boolean;
  activeKey: string | null;
  /** The age label to draw on a row, by row key (the recent view only). */
  ageLabels?: ReadonlyMap<string, string>;
  /**
   * The recent view's stretches, already split, ranked, windowed and expanded.
   *
   * Split by the rail rather than here because the rail also has to walk the
   * same rows with the keyboard: two splits of the same list would be two
   * answers to "which row is next", and the window is a piece of that order.
   * A stretch ranks the conversations that have no parent in this list; a
   * conversation's children are in `rows` only when its fold is open, drawn
   * after it, and `rowMeta` says how far in each one sits.
   */
  recentSections?: RecentSection<MergedConversation>[];
  /**
   * Conversations the view still holds back, and how to reveal them.
   *
   * The count is the stream's own remainder, and one click reveals exactly that
   * many: the number under the list is a promise about what is below it, not the
   * size of the page a click happens to fetch. In the recent view this is one
   * half of that promise — the list interleaves a host's rows with this
   * machine's, so the control under it sums both remainders (see `remoteMore`).
   */
  recentMore?: number;
  recentMoreBusy?: boolean;
  onShowMoreRecent?: () => void;
  /**
   * Conversations the paired machines hold beyond the window this list drew.
   *
   * A host that speaks `catalog_window_v1` sends its newest conversations and
   * keeps the rest a page away. `0` (or absent) means every host sent everything
   * it holds. In the recent view this is added to `recentMore`, because the list
   * under this control is both machines' rows in one order and one sentence has
   * to name all of it; the tree view draws it as its own row, where the two
   * halves are two visibly separate sections.
   */
  remoteMore?: number;
  onShowMoreRemote?: () => void;
  chatSectionCollapsed: boolean;
  /** The rail's fold state: the same instance that draws the local headings. */
  collapsedWorkspaces: ReadonlySet<string>;
  /**
   * Which machines the list is showing.
   *
   * Read for one decision: whether this machine's *creation* controls (new
   * workspace, new chat) are offered at all. Those make something on this
   * machine, which under another device's filter the user could not see.
   */
  filter: DeviceFilter;
  /** Re-read a host's catalogue after one of its rows was acted on. */
  onChangedRemote: () => void;
  /**
   * One of the host's conversations no longer exists.
   *
   * Forwarded to the row rather than settled here because the rail's selection
   * is what holds the open conversation; this list only knows its rows.
   */
  onDeletedRemote: (conversation: MergedConversation) => void;
  /**
   * Ask for a new conversation.
   *
   * The machine is *not* decided here: the list can hold one machine's rows or
   * several, and a control that guessed would make something on a disk the
   * reader was not looking at. The shell asks when there is something to ask
   * and creates otherwise.
   */
  onNewChat?: () => void;
  /**
   * Start a conversation on another machine: in a workspace, or with none.
   *
   * `null` is a conversation with no workspace of its own — the same thing the
   * chat section's own control asks for on this machine.
   */
  onNewChatInWorkspace?: (desktopId: string, workspaceId: string | null) => void;
  onNewWorkspace?: () => void;
  /**
   * Create a workspace on another machine.
   *
   * The counterpart of `onNewWorkspace` for a list narrowed to a host: the picker
   * directly above the list already names the machine, so the dialog behind this
   * is addressed to it rather than asking which disk the folder is on. Only
   * offered by a host that advertises `workspace_create_v1` — an older one
   * answers the command with "Unsupported command".
   */
  onNewWorkspaceOnRemote?: (desktopId: string) => void;
  onOpenRemote: (conversation: MergedConversation) => void;
  onRenameRemote: (conversation: MergedConversation) => void;
  /** Mark the chats section for a batch action. */
  onSelectChats?: () => void;
  /**
   * Rename a workspace on the machine that owns it.
   *
   * Addressed by host and workspace id, never by name: the name is what is being
   * changed, and two machines can hold the same one.
   */
  onRenameRemoteWorkspace?: (target: RemoteWorkspaceTarget) => void;
  /**
   * Mark one workspace's conversations for a batch action, by group key.
   *
   * The same control the local heading's menu has, for a workspace on another
   * machine: the batch it starts is assembled from the rows under that heading,
   * wherever they live.
   */
  onSelectWorkspaceChats?: (groupKey: string) => void;
  onToggleChatSection: () => void;
  /** Fold or unfold the forks of one conversation on another machine, by row key. */
  onToggleRemoteExpanded: (key: string) => void;
  onToggleWorkspace: (key: string) => void;
  /** Whether the workspace section is folded away, and how to unfold it. */
  workspaceSectionCollapsed: boolean;
  onToggleWorkspaceSection: () => void;
  /**
   * Which remote conversations have their forks on screen.
   *
   * Keyed by row key, and held by the rail for the same reason the local
   * expansion is: it is one fold state over the list, and a second `useState`
   * over the same question is how a heading and its rows come to disagree.
   */
  expandedRemoteRows: ReadonlySet<string>;
  /**
   * Where each listed row sits, by row key: its indent and whether it folds.
   *
   * One map for both machines' rows, because it is one tree: a conversation
   * forked from one on the other machine is drawn with the same indent and
   * folded by the same toggle as a local one, and two maps meant two places to
   * be right about a row's depth. Built by the rail from the tree the current
   * view folds with — the tree in the tree view, the recent view's own
   * hierarchy in the recent one — because a fold decides which rows are *here*,
   * not how deep any of them are.
   */
  rowMeta: ReadonlyMap<string, { depth: number; hasChildren: boolean }>;
  peers: RemotePeer[];
  /**
   * The batch, as it applies to a host's rows.
   *
   * The rail owns the selection state (it is one selection over both machines'
   * rows), so what arrives here is the three questions the list asks of it per
   * row: is it ticked, does clicking it tick it, and tick it. Absent when there
   * is no remote row at all.
   */
  remoteSelection?: {
    selected: (conversation: MergedConversation) => boolean;
    selectable: (conversation: MergedConversation) => boolean;
    toggle: (conversation: MergedConversation) => void;
  };
  /** The local rail's own workspace heading, so both lists show one heading. */
  renderLocalGroupHeader: (workspaceId: string) => ReactNode;
  /**
   * This machine's own row factory.
   *
   * `compact` is the *group's* answer — a row inside a workspace is one notch
   * shorter than a top-level one — and the rail is what knows that, so it is
   * passed in rather than guessed at here.
   */
  renderLocalRow: (
    thread: StoredThread,
    depth?: number,
    hasChildren?: boolean,
    compact?: boolean,
    /** The recent view's second column; absent in the tree view. */
    ageLabel?: string,
  ) => ReactNode;
  /**
   * Which conversation each listed row hangs under, by row key — its root.
   *
   * The rail's tree, handed over rather than rebuilt: the rail is what knows
   * whether a fork's parent is one of *these* rows (the device filter, a fold, a
   * parent that is gone), and a fork is drawn under that row — in its section, at
   * its height — instead of taking a place of its own by time.
   */
  rowRoots: ReadonlyMap<string, MergedConversation>;
  rows: MergedConversation[];
  /** Whether a batch is being assembled, so "select chats" is not offered again. */
  selectionMode: boolean;
  threadById: Map<string, StoredThread>;
  /**
   * Which list to draw.
   *
   * `tree` is the rail's own shape — pinned, workspaces, chats — and the default.
   * `recent` is the second view over the same rows: no headings for where a
   * conversation lives, two stretches instead ("active", "earlier"), each ranked
   * by one clock (`recentOrder.ts`) and holding a conversation's children inside
   * its fold rather than as rows of their own. Both are drawn from the rows this
   * component is handed, so switching views moves nothing about a conversation
   * itself.
   */
  view?: "tree" | "recent";
  /**
   * The shown hosts' workspaces, by desktop id.
   *
   * The headings of folders nobody has written in yet: a group is built from the
   * rows under it, so a workspace created a moment ago — from this list's own
   * "＋" — has nothing to be built from and went unlisted on this machine while
   * existing on that one. This machine's own empty workspaces are drawn from its
   * workspace store for the same reason.
   */
  workspaces?: ReadonlyMap<string, readonly RemoteWorkspaceRow[]>;
}) {
  const { t } = useTranslation("layout");
  // The sections and their order: a fork is a conversation's, so the rows are
  // ranked by the conversation each one hangs under, and a fork lands in that
  // conversation's section rather than one its own fields would pick.
  const { chats, pinned, workspaces: workspaceGroups } = groupMergedRows(rows, rowRoots, hostWorkspaces);

  // The chat section's menu is the rail's own control, which owns its open state
  // through props — so the state lives here, next to the header that draws it.
  const [chatMenuOpen, setChatMenuOpen] = useState(false);
  // Creating a workspace or a chat makes one on *this* machine, so the controls
  // that do it belong only where this machine's rows are listed: under a remote
  // device's filter they would add something the user cannot see.
  const showLocalActions = filter.kind === "all" || filter.desktopId === null;
  // The machine the filter names, when it is another one — the answer to "which
  // disk is this folder on?" that the picker above the list has already given.
  const filteredPeer = filter.kind === "device" && filter.desktopId
    ? peers.find(peer => peer.desktopId === filter.desktopId) ?? null
    : null;
  // A host that predates the command refuses it, so the control is withheld
  // rather than offered and then answered with an error — the same rule the
  // host's own settings page applies to its workspaces link.
  const canCreateOnFilteredPeer = filteredPeer?.features.includes("workspace_create_v1") === true;

  function renderRow(
    conversation: MergedConversation,
    compact: boolean,
    /**
     * The recent view's own column.
     *
     * The age a row draws, which only this view has a place for. Where the row
     * sits (its indent, whether it folds) is not an override: both views read it
     * from `rowMeta`, because in both it is the same question — which row is
     * above this one — asked of the tree that view draws.
     */
    recent?: { age?: string },
  ): ReactNode {
    if (conversation.desktopId === null) {
      const thread = threadById.get(conversation.id);
      // A local row without a thread cannot happen (the merge is built from the
      // same list), but rendering nothing beats rendering a broken row.
      if (!thread)
        return null;
      const meta = rowMeta.get(conversation.key);
      // `compact` travels with the row, and it is the *group's* answer, not the
      // row's own: a conversation inside a workspace is one notch shorter than a
      // top-level one. Passing it only to the remote row (as this did) left the
      // two kinds at different heights inside one list — a local workspace row at
      // 32px beside a remote one at 28px — and made the same local conversation
      // change height when the device filter changed, because the local-only list
      // always draws its workspace rows compact and this one did not.
      return renderLocalRow(
        thread,
        meta?.depth ?? 0,
        // A fork or a worker session folds here too: its children are drawn
        // under it when it is opened, the same `+`/`−` the tree uses.
        meta?.hasChildren ?? false,
        compact,
        recent?.age,
      );
    }
    const selectable = remoteSelection?.selectable(conversation) === true;
    const meta = rowMeta.get(conversation.key);
    const peer = peers.find(entry => entry.desktopId === conversation.desktopId);
    return (
      <RemoteConversationRow
        active={activeKey === conversation.key}
        ageLabel={recent?.age}
        canArchive={peerCanArchive(peer)}
        compact={compact}
        conversation={conversation}
        depth={meta?.depth ?? 0}
        expanded={expandedRemoteRows.has(conversation.key)}
        hasChildren={meta?.hasChildren ?? false}
        key={conversation.key}
        onChanged={onChangedRemote}
        onDeletedRemote={onDeletedRemote}
        onOpen={(row) => {
          // In selection mode a click ticks the row instead of opening it — the
          // local row's rule, from the same state.
          if (remoteSelection?.selectable(row)) {
            remoteSelection.toggle(row);
            return;
          }
          onOpenRemote(row);
        }}
        onOpenRename={onRenameRemote}
        onToggleExpanded={row => onToggleRemoteExpanded(row.key)}
        onToggleSelection={conversation => remoteSelection?.toggle(conversation)}
        peer={peer}
        selected={remoteSelection?.selected(conversation) === true}
        selectionMode={selectable}
        // The recent view has no headings, so its rows say where they live; the
        // tree view's rows sit under the heading that already says it.
        whereLabel={view === "recent"
          ? conversation.mode === "chat"
            ? t("activityRail.chat")
            : conversation.workspaceName ?? t("activityRail.workspace")
          : undefined}
      />
    );
  }

  if (rows.length === 0 && workspaceGroups.length === 0 && !remoteMore) {
    return searching ? null : <div className="px-2 py-1 text-xs text-ink-muted">{t("activityRail.noChats")}</div>;
  }

  if (view === "recent" && recentSections) {
    // The second view: two stretches, no headings for where a conversation
    // lives. A row keeps the machine it is on (a merged list is several
    // machines) and loses its indent — there is no parent above it here, and a
    // fork is a row of its own at its own age.
    const sectionLabel: Record<RecentSectionKind, string> = {
      active: t("activityRail.recentActive"),
      earlier: t("activityRail.recentEarlier"),
    };
    // One list, one remainder.
    //
    // This view draws two stores' rows in one order — this machine's stream and
    // each paired host's catalogue window — and each holds its own tail behind
    // its own cursor. Two controls under one list said "show N more" twice, and
    // nothing in either said which stretch it continued: reported as "why two,
    // one 213 and one 702?". They are one list here, so they are one control,
    // and its count is the sum because that is what its click loads — a control
    // that names N must load N (see `RailLoadMoreRow`).
    //
    // Each half counts only where its rows are listed: under a filter naming one
    // machine the other half's tail is not behind this list, and a sum that
    // included it would name rows the click fetches and the list never draws.
    const localRemaining = showLocalActions ? (recentMore ?? 0) : 0;
    const remoteRemaining = filter.kind === "all" || filter.desktopId !== null ? (remoteMore ?? 0) : 0;
    const recentRemaining = localRemaining + remoteRemaining;
    const revealRemainder = () => {
      if (localRemaining > 0)
        onShowMoreRecent?.();
      if (remoteRemaining > 0)
        onShowMoreRemote?.();
    };
    return (
      <div className="space-y-0.5" data-testid="recent-rows">
        {recentSections.map(section => (
          <div className="space-y-0.5" data-recent-section={section.kind} key={section.kind}>
            <RailSectionHeader>
              {sectionLabel[section.kind]}
              {/* What the caption counts is the whole stretch, not the drawn
                  part: "Earlier 42" stays true whether 30 or all of them are
                  under it. */}
              <span className="ml-1 tabular-nums text-ink-muted/70" data-recent-count={section.all.length}>
                {section.all.length}
              </span>
            </RailSectionHeader>
            {section.rows.map(row => (
              <div data-recent-row={row.key} data-testid="recent-row" key={row.key}>
                {renderRow(row, false, {
                  age: ageLabels?.get(row.key),
                })}
              </div>
            ))}
          </div>
        ))}
        {recentRemaining > 0
          ? (
              // The same control the workspace list draws, one list over: the
              // recent view used to paint its own centred accent pill here, so
              // the same sentence read as a different kind of button a tab away
              // and did not line up with the titles above it. The section's rows
              // are top-level (`renderRow(row, false)`), so `compact` stays off
              // and the label starts on the conversations' own column.
              <RailLoadMoreRow
                count={recentRemaining}
                disabled={recentMoreBusy}
                onClick={revealRemainder}
                testId="recent-show-more"
              />
            )
          : null}
      </div>
    );
  }

  return (
    <>
      {pinned.length > 0
        ? (
            <div className="mb-3 space-y-0.5">
              <RailSectionHeader>{t("activityRail.pinnedHeader")}</RailSectionHeader>
              {pinned.map(row => renderRow(row, false))}
            </div>
          )
        : null}
      <div className="space-y-0.5">
        <RailSectionHeader
          controls={(
            <>
              <RailSectionToggle
                collapsed={workspaceSectionCollapsed}
                label={workspaceSectionCollapsed
                  ? t("activityRail.expandWorkspaceSection")
                  : t("activityRail.collapseWorkspaceSection")}
                onToggle={onToggleWorkspaceSection}
              />
              {showLocalActions && onNewWorkspace
                ? (
                    <RailHeaderButton
                      icon={<Plus className="size-3.5" />}
                      label={t("activityRail.newWorkspace")}
                      onClick={onNewWorkspace}
                    />
                  )
                : null}
              {/* Under another machine's filter the same control stays, addressed
                  to that machine: its workspaces are the ones on screen, and
                  being unable to add one there was the gap between this list and
                  the phone's workspace tab. */}
              {!showLocalActions && filteredPeer && canCreateOnFilteredPeer && onNewWorkspaceOnRemote
                ? (
                    <RailHeaderButton
                      icon={<Plus className="size-3.5" />}
                      label={t("activityRail.newWorkspaceOn", { host: peerBadgeText(filteredPeer, filteredPeer.desktopId) })}
                      onClick={() => onNewWorkspaceOnRemote(filteredPeer.desktopId)}
                    />
                  )
                : null}
            </>
          )}
        >
          {t("activityRail.workspace")}
        </RailSectionHeader>
        {workspaceSectionCollapsed
          ? null
          : !searching && workspaceGroups.length === 0
              ? <div className="px-2 py-1 text-xs text-ink-muted">{t("activityRail.noWorkspaceThreads")}</div>
              : null}
        {workspaceSectionCollapsed
          ? null
          : workspaceGroups.map((group) => {
              // A group of this machine's rows is this machine's workspace, and
              // the rail already renders that heading — with its menu, its
              // click-to-select and its pin marker. Using it here is what makes
              // the two lists one list rather than two that resemble each other.
              if (group.desktopId === null && group.workspaceId !== null) {
                const collapsed = collapsedWorkspaces.has(group.workspaceId);
                return (
                  <div className="space-y-0.5" key={group.key}>
                    {renderLocalGroupHeader(group.workspaceId)}
                    {collapsed
                      ? null
                      : group.rows.map(row => renderRow(row, true))}
                  </div>
                );
              }
              const collapsed = collapsedWorkspaces.has(group.key);
              const desktopId = group.desktopId;
              const workspaceId = group.workspaceId;
              return (
                <div className="space-y-0.5" key={group.key}>
                  <RailGroupHeader
                    collapsed={collapsed}
                    collapsedLabel={t("activityRail.expandWorkspace")}
                    expandedLabel={t("activityRail.collapseWorkspace")}
                    glyph={<GroupGlyph desktopId={desktopId} peers={peers} />}
                    menu={desktopId && workspaceId
                      ? (
                          <>
                            {/* A workspace on another machine takes the same
                                controls the local one has, in the same order:
                                the actions menu first, then the way to start a
                                conversation in it. */}
                            <RemoteWorkspaceMenu
                              canArchive={peerCanArchive(peers.find(peer => peer.desktopId === desktopId))}
                              desktopId={desktopId}
                              name={group.label ?? t("activityRail.workspace")}
                              onChanged={onChangedRemote}
                              onRename={onRenameRemoteWorkspace
                                ? () => onRenameRemoteWorkspace({
                                    // The heading's *current* name, which is what the
                                    // dialog opens with and what the host is
                                    // addressed by id to replace.
                                    desktopId,
                                    name: group.label ?? "",
                                    workspaceId,
                                  })
                                : undefined}
                              onSelect={selectionMode
                                ? undefined
                                : () => onSelectWorkspaceChats?.(group.key)}
                              pinned={group.pinned}
                              workspaceId={workspaceId}
                            />
                            <RailHeaderButton
                              icon={<Plus className="size-3.5" />}
                              label={t("activityRail.newChatInWorkspace", {
                                name: group.label ?? t("activityRail.workspace"),
                              })}
                              onClick={() => onNewChatInWorkspace?.(desktopId, workspaceId)}
                              // A *group* heading, not a section heading: the plus
                              // is the same control the local workspace heading
                              // draws, revealed the same way. Drawing it plainly
                              // here left a permanently visible glyph in the
                              // remote heading and a hidden one in the local
                              // heading directly above it.
                              revealOnHover
                            />
                          </>
                        )
                      : null}
                    name={group.label ?? t("activityRail.workspace")}
                    onToggle={() => onToggleWorkspace(group.key)}
                    pinned={group.pinned}
                    testId="merged-group-heading"
                  />
                  {collapsed ? null : group.rows.map(row => renderRow(row, true))}
                </div>
              );
            })}
      </div>
      <div className="mt-3 flex flex-1 flex-col space-y-0.5">
        <RailSectionHeader
          controls={(
            <>
              <RailSectionToggle
                collapsed={chatSectionCollapsed}
                label={chatSectionCollapsed
                  ? t("activityRail.expandChatSection")
                  : t("activityRail.collapseChatSection")}
                onToggle={onToggleChatSection}
              />
              {/* The chat section's own menu, as the local list has. It marks
                  conversations for a batch action, and the batch can hold any
                  machine's rows — a remote row carries the same checkbox a local
                  one does — so it is offered wherever the section lists
                  anything. */}
              {onSelectChats
                ? (
                    <ChatSectionMenu
                      open={chatMenuOpen}
                      onOpenChange={setChatMenuOpen}
                      onSelect={onSelectChats}
                    />
                  )
                : null}
              {/* One button, one question: a conversation lives on one
                  machine, and the shell asks which when the list shows several
                  (`handleNewConversationRequest`). This control used to ask it
                  here, in a menu of its own — so the same question had two
                  shapes depending on which of the two "new" buttons was
                  pressed. It now hands the request up, like ⌘N does. */}
              {onNewChat
                ? (
                    <RailHeaderButton
                      icon={<Plus className="size-3.5" />}
                      label={t("activityRail.newChatShort")}
                      onClick={onNewChat}
                    />
                  )
                : null}
            </>
          )}
        >
          {t("activityRail.chatHeader")}
        </RailSectionHeader>
        {!searching && !chatSectionCollapsed && chats.length === 0
          ? <div className="px-2 py-1 text-xs text-ink-muted">{t("activityRail.noChats")}</div>
          : null}
        <div className="shrink-0 space-y-0.5" data-testid="merged-conversations">
          {chatSectionCollapsed ? null : chats.map(row => renderRow(row, false))}
          {/* A remote host's conversations beyond the window it sent: the rest
              of the list, one click away, exactly as this machine's own
              "load more" row works under its chats. */}
          {!chatSectionCollapsed && remoteMore !== undefined && remoteMore > 0
            ? <RailLoadMoreRow compact count={remoteMore} onClick={() => onShowMoreRemote?.()} />
            : null}
        </div>
      </div>
    </>
  );
}

/**
 * Which machine a heading belongs to.
 *
 * Local headings are the rail's own; a remote one carries that machine's icon,
 * because a group's name alone does not say which machine holds it. Drawn under
 * every filter, including the one that names a single machine: the same rule the
 * rows follow, so a heading and the conversations under it are marked alike
 * whichever filter is in effect.
 */
function GroupGlyph({ desktopId, peers }: { desktopId: string | null; peers: RemotePeer[] }) {
  if (desktopId === null)
    return null;
  return (
    <span aria-hidden className="shrink-0">
      <PeerIconGlyph className="size-3" id={peers.find(peer => peer.desktopId === desktopId)?.icon} />
    </span>
  );
}
