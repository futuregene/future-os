import type { MouseEvent as ReactMouseEvent } from "react";
import type { FusionSelection } from "../../features/fusion/types";
import type {
  StoredRun,
  StoredThread,
  StoredWorkspace,
} from "../../integrations/storage/threadStore";
import type { ContextTab } from "./hooks/useContextData";
import { PanelRightClose, PanelRightOpen } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArtifactDetailPanel } from "../../features/artifacts/ArtifactDetailPanel";
import { ArtifactsPanel } from "../../features/artifacts/ArtifactsPanel";
import { FileTreePanel } from "../../features/filetree/FileTreePanel";
import { FusionDiscussionPanel } from "../../features/fusion/FusionDiscussionPanel";
import { ReviewPanel } from "../../features/review/ReviewPanel";
import { RunInspectPanel } from "../../features/runs/RunInspectPanel";
import { RunsPanel } from "../../features/runs/RunsPanel";
import {
  abortRun,
  archiveFinishedRuns,
} from "../../integrations/storage/threadStore";
import { cn } from "../../lib/cn";
import { onFutureEvent } from "../../lib/futureEvents";
import { startWindowDrag } from "../../lib/windowDrag";
import { EmptyState } from "../ui/EmptyState";
import { IconButton } from "../ui/IconButton";
import { Select } from "../ui/Select";
import { useContextData } from "./hooks/useContextData";

export type { ContextTab };

// The Files tab appears for every thread — its root is the thread's workspace
// path (chat threads use their temporary workspace), which is available
// immediately, independent of the git/review capability probe.
const gitTabs = [
  { value: "files", labelKey: "contextPanel.files" },
  { value: "runs", labelKey: "contextPanel.runs" },
  { value: "review", labelKey: "contextPanel.review" },
] satisfies Array<{ value: ContextTab; labelKey: string }>;

// Artifacts is hidden pending a decision on what the tab is for (PRODUCT.md
// §4.8). Chat's workspace is a per-thread empty directory, so every file in it
// is by definition this conversation's output — Files already lists exactly
// that, from the same `activeWorkspace.path`, and it can't miss the ones the shell tool
// produced. The artifacts table instead records write/edit tool calls, which is
// a strictly smaller, lossier view of the same directory, and the three things
// that once justified it are all gone: `@`-referencing artifacts is disabled
// (`isFutureReferenceType`), the cards deliberately show no summary or type
// badge, and Research (the "reusable output" consumer) was removed entirely.
//
// Scanning the directory instead would close the gap on recall, but the deeper
// problem is that "output" is a semantic claim and a filesystem only carries
// syntax (path, extension, mtime) — no scan can assert *this one matters*. If
// this tab comes back, it likely belongs on roadmap item 4 next to unified `@`
// references, and curated (the Agent or the user marks a deliverable) rather
// than scanned. Everything below it — panel, detail view, store, upload — is
// left intact and reachable only from here.
//   { value: "artifacts", labelKey: "contextPanel.artifacts" },
const fileTabs = [
  { value: "files", labelKey: "contextPanel.files" },
  { value: "runs", labelKey: "contextPanel.runs" },
] satisfies Array<{ value: ContextTab; labelKey: string }>;

const pendingTabs = [
  { value: "files", labelKey: "contextPanel.files" },
  { value: "runs", labelKey: "contextPanel.runs" },
] satisfies Array<{ value: ContextTab; labelKey: string }>;

/**
 * Width one segment needs to hold its label, padding included. The longest
 * label is a single word (`contextPanel.review`: two CJK glyphs, or six Latin
 * ones), so this is generous at the default text size and still fits the
 * largest one.
 */
const TAB_SEGMENT_WIDTH = 72;
/** The header's own horizontal padding (`px-4`). */
const HEADER_PADDING = 32;
/** The gap between the tabs and the collapse button. */
const HEADER_GAP = 8;
/** The collapse button at the header's right edge. */
const COLLAPSE_BUTTON_WIDTH = 32;

/**
 * Whether the panel is wide enough to lay the tabs out side by side instead of
 * behind a dropdown. A segment squeezed below `TAB_SEGMENT_WIDTH` would truncate
 * its label, so the picker keeps the dropdown until there is room for all of
 * them plus the collapse button and the header's padding.
 */
function fitsInlineTabs(panelWidth: number, tabCount: number): boolean {
  return panelWidth
    >= HEADER_PADDING + HEADER_GAP + COLLAPSE_BUTTON_WIDTH + tabCount * TAB_SEGMENT_WIDTH;
}

interface ContextPanelProps {
  activeThread: StoredThread | null;
  activeWorkspace: StoredWorkspace | null;
  activeTab: ContextTab;
  expanded: boolean;
  /**
   * Draw the panel over the conversation instead of as a column beside it.
   * Set when the window is too narrow to host the third column: an overlay
   * takes no layout space, so the conversation keeps its width floor while the
   * panel is on screen.
   */
  floating?: boolean;
  /** Current panel width in px (drag-resized, session-persisted). */
  width: number;
  onResizeStart: (event: ReactMouseEvent) => void;
  /** Keyboard-driven resize (arrow keys on the divider), in px. */
  onResizeNudge: (deltaPx: number) => void;
  onTabChange: (tab: ContextTab) => void;
  onToggleExpanded: () => void;
  onOpenApp?: (id: string) => void;
}

export function ContextPanel({
  activeThread,
  activeWorkspace,
  activeTab,
  expanded,
  floating,
  width,
  onResizeStart,
  onResizeNudge,
  onTabChange,
  onToggleExpanded,
  onOpenApp,
}: ContextPanelProps) {
  const { t } = useTranslation("layout");
  const [selectedArtifactId, setSelectedArtifactId] = useState<string | null>(
    null,
  );
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [selectedToolId, setSelectedToolId] = useState<string | null>(null);
  const [selectedFusion, setSelectedFusion] = useState<(FusionSelection & { threadId: string }) | null>(null);
  // Guards the once-per-open default-tab seed: armed (false) while the panel is
  // closed, tripped (true) after seeding so a thread switch mid-open never
  // re-seeds. See the seeding effect below.
  const seededForOpenRef = useRef(false);
  const activeThreadId = activeThread?.id ?? null;
  const activeThreadMode = activeThread?.mode ?? null;
  const activeWorkspaceId = activeThread?.workspaceId ?? null;
  const workspaceScopeReady
    = activeThreadId === null || activeWorkspace?.id === activeWorkspaceId;
  const activeWorkspacePath = workspaceScopeReady
    ? (activeWorkspace?.path ?? null)
    : null;
  /**
   * Whether the Review tab is drawing the working tree, rather than the
   * conversation's history.
   *
   * The history view reads `git log` and paints lanes; the branch delta and the
   * uncommitted diff are two whole-tree diffs that it never shows. The panel
   * reports which view it put on screen, and the context pipeline stops reading
   * them while it is the history — see `useContextData`'s `reviewDiffWanted`.
   *
   * Starts `false` because that is how a Git workspace opens: the panel seeds
   * its opening view after mount (it needs the thread's path for the log), and
   * this is what keeps the opening from reading two diffs the reader never asked
   * for. From the second frame on the panel's own report is what decides.
   */
  const [workingTreeShown, setWorkingTreeShown] = useState(false);

  const {
    runs,
    runsScope,
    toolsByRun,
    artifacts,
    gitReviews,
    reviewCapabilities,
    loading,
    refreshContext,
  } = useContextData({
    activeThreadId,
    activeThreadMode,
    activeWorkspaceId,
    activeWorkspacePath,
    workspaceScopeReady,
    activeTab,
    expanded,
    reviewDiffWanted: workingTreeShown,
  });

  // Workspace-mode threads (git or not) show Review (§14.6); chat keeps Artifacts.
  // Tab choice is driven by capabilities (cheap), not the whole-tree git diff (C3).
  const isWorkspaceThread = activeThreadMode === "workspace";
  const workspaceKindPending
    = activeThreadId !== null && isWorkspaceThread && reviewCapabilities === null;
  const tabs = workspaceKindPending
    ? pendingTabs
    : isWorkspaceThread
      ? gitTabs
      : fileTabs;
  const changePreview = reviewCapabilities?.changePreview ?? "ready";
  // The tabs sit side by side when the panel is wide enough for all of them;
  // otherwise the picker stays a dropdown, where a squeezed segment would only
  // truncate its own label.
  const inlineTabs = fitsInlineTabs(width, tabs.length);
  const hasContextData
    = runs.length > 0
      || artifacts.length > 0
      || (gitReviews.branch?.files.length ?? 0) > 0
      || (gitReviews.uncommitted?.files.length ?? 0) > 0;
  const showInitialLoading
    = loading && (!hasContextData || workspaceKindPending);
  const selectedArtifact = selectedArtifactId
    ? (artifacts.find(artifact => artifact.id === selectedArtifactId) ?? null)
    : null;
  // The Runs panel drills into a single tool call; find it (and its owning run)
  // across the per-run tool map so the inspector reuses the run detail view.
  // Memoized on what it scans: the panel re-renders on every poll, and walking a
  // long conversation's whole tool map per render is work nobody asked for.
  const selectedTool = useMemo(() => {
    if (!selectedToolId)
      return null;
    for (const [runId, tools] of Object.entries(toolsByRun)) {
      const tool = tools.find(entry => entry.id === selectedToolId);
      if (!tool)
        continue;
      const run = runs.find(entry => entry.id === runId);
      return run ? { run, tool } : null;
    }
    return null;
  }, [runs, selectedToolId, toolsByRun]);

  useEffect(() => {
    if (!tabs.some(tab => tab.value === activeTab)) {
      const first = tabs[0];
      if (first)
        onTabChange(first.value);
    }
  }, [activeTab, onTabChange, tabs]);

  async function handleTerminateRun(threadId: string, run: StoredRun) {
    await abortRun({ runId: run.id, threadId });
    await refreshContext();
  }

  async function handleArchiveFinishedRuns(threadId: string) {
    await archiveFinishedRuns(threadId);
    await refreshContext();
  }

  const handleSelectRun = useCallback(
    (runId: string) => {
      setSelectedFusion(null);
      setSelectedRunId(runId);
      setSelectedToolId(null);
      setSelectedArtifactId(null);
      if (activeTab !== "runs") {
        onTabChange("runs");
      }
    },
    [activeTab, onTabChange],
  );

  const handleSelectTool = useCallback(
    (toolId: string) => {
      const tool = Object.values(toolsByRun).flat().find(tool => tool.id === toolId);
      if (tool?.name?.trim().toLowerCase() === "fusion" && activeThreadId) {
        setSelectedFusion({ threadId: activeThreadId, runId: tool.runId, toolCallId: tool.id, status: tool.status });
        setSelectedToolId(null);
        setSelectedRunId(null);
        setSelectedArtifactId(null);
        onTabChange("runs");
        return;
      }
      setSelectedFusion(null);
      setSelectedToolId(toolId);
      setSelectedRunId(null);
      setSelectedArtifactId(null);
      if (activeTab !== "runs") {
        onTabChange("runs");
      }
    },
    [activeTab, onTabChange, toolsByRun, activeThreadId],
  );

  const handleSelectArtifact = useCallback(
    (artifactId: string) => {
      setSelectedFusion(null);
      setSelectedArtifactId(artifactId);
      setSelectedRunId(null);
      if (activeTab !== "artifacts") {
        onTabChange("artifacts");
      }
      setSelectedToolId(null);
    },
    [activeTab, onTabChange],
  );

  useEffect(() => {
    setSelectedArtifactId(null);
    setSelectedRunId(null);
    setSelectedToolId(null);
    setSelectedFusion(null);
  }, [activeThreadId]);

  // Seed the content tab (Review for workspace threads, Files for chat) each
  // time the panel is OPENED MANUALLY (toggle button). When an inspect-run or
  // inspect-tool event opens the panel, the event handler already set the tab;
  // don't override it.
  useEffect(() => {
    if (!expanded) {
      seededForOpenRef.current = false; // Re-arm for the next open.
      return;
    }
    if (
      activeThreadId === null
      || workspaceKindPending
      || seededForOpenRef.current
    ) {
      return;
    }
    seededForOpenRef.current = true;
    // If a tool / run inspection just opened the panel it already picked the
    // runs tab — leave that choice alone.
    if (selectedToolId || selectedRunId || selectedFusion?.threadId === activeThreadId)
      return;
    const preferred: ContextTab = "files";
    if (activeTab !== preferred)
      onTabChange(preferred);
  }, [
    expanded,
    activeThreadId,
    workspaceKindPending,
    activeTab,
    onTabChange,
    selectedToolId,
    selectedRunId,
    selectedFusion,
  ]);

  useEffect(() => {
    const unsubscribers = [
      onFutureEvent("inspect-fusion", (detail) => {
        if (!activeThreadId || detail.resolveTarget)
          return;
        setSelectedFusion({ threadId: activeThreadId, runId: detail.runId, toolCallId: detail.toolCallId, status: detail.status });
        setSelectedToolId(null);
        setSelectedRunId(null);
        setSelectedArtifactId(null);
        onTabChange("runs");
        if (!expanded)
          onToggleExpanded();
      }),
      onFutureEvent("inspect-run", (detail) => {
        handleSelectRun(detail.runId);
        if (!expanded) {
          onToggleExpanded();
        }
      }),
      onFutureEvent("inspect-tool", (detail) => {
        handleSelectTool(detail.toolId);
        setSelectedRunId(detail.runId);
        if (!expanded) {
          onToggleExpanded();
        }
      }),
      onFutureEvent("inspect-artifact", (detail) => {
        handleSelectArtifact(detail.artifactId);
        if (!expanded) {
          onToggleExpanded();
        }
      }),
      onFutureEvent("open-review", () => {
        setSelectedFusion(null);
        setSelectedArtifactId(null);
        setSelectedRunId(null);
        setSelectedToolId(null);
        onTabChange("review");
        if (!expanded) {
          onToggleExpanded();
        }
      }),
    ];
    return () => unsubscribers.forEach(unsubscribe => unsubscribe());
  }, [
    expanded,
    handleSelectArtifact,
    handleSelectRun,
    handleSelectTool,
    onTabChange,
    onToggleExpanded,
    activeThreadId,
  ]);

  if (!expanded) {
    // Collapsed, this toggle floats over the conversation header instead of
    // living in a panel header, so its inset is spelled out here. 16px + a 32px
    // button is the 56px (`pr-14`) that header reserves, which leaves the same
    // 8px gap the usage button has from the terminal button, and puts this
    // button where it sits once the panel is expanded (that header uses `px-4`).
    return (
      <button
        aria-label={t("contextPanel.expand")}
        title={t("contextPanel.expand")}
        className="absolute right-4 top-2 z-30 inline-flex size-8 items-center justify-center rounded-md border border-transparent bg-transparent text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink"
        onClick={onToggleExpanded}
        type="button"
      >
        <PanelRightOpen className="size-3.5" />
      </button>
    );
  }

  return (
    // Floated, the panel is anchored to the window's right edge and lifted off
    // the conversation with the panel shadow, like the rail's floating preview;
    // as a column it is a normal shrink-0 child of the three-column row.
    <aside
      className={
        floating
          ? "absolute inset-y-0 right-0 z-40 flex flex-col border-l border-line-soft bg-surface-panel shadow-panel"
          : "relative flex shrink-0 flex-col border-l border-line-soft bg-surface-panel"
      }
      style={{ width }}
    >
      {/* Divider: drag to resize the center/right split. Sits astride the left
          border with a wider invisible hit area — no visual line, just the
          resize cursor. */}
      <div
        aria-label={t("contextPanel.resize")}
        aria-orientation="vertical"
        className="absolute -left-1 top-0 z-20 h-full w-2 cursor-col-resize"
        onMouseDown={onResizeStart}
        onKeyDown={(event) => {
          if (event.key === "ArrowLeft") {
            event.preventDefault();
            onResizeNudge(16);
          }
          else if (event.key === "ArrowRight") {
            event.preventDefault();
            onResizeNudge(-16);
          }
        }}
        role="separator"
        tabIndex={0}
      />
      <header
        className="flex h-12 shrink-0 select-none items-center justify-between gap-2 px-4"
        onMouseDown={startWindowDrag}
      >
        {inlineTabs
          ? (
              // One click per tab instead of open-the-dropdown-then-pick. The
              // same segmented control the remote files panel puts in this slot
              // (`PeerPanelTab`, RemoteFilesPanel), so the panel's header does
              // not change shape when the conversation is on another machine.
              // `#context-panel-view` is the panel's view-switch anchor either
              // way — screenshot scenarios use it to tell an open panel from a
              // closed one.
              <div
                aria-label={t("contextPanel.panelView")}
                className="grid min-w-0 flex-1 gap-1 rounded-md border border-line-soft p-0.5"
                id="context-panel-view"
                role="group"
                style={{ gridTemplateColumns: `repeat(${tabs.length}, minmax(0, 1fr))` }}
              >
                {tabs.map((tab) => {
                  const selected = tab.value === activeTab;
                  return (
                    <button
                      aria-pressed={selected}
                      className={cn(
                        "h-7 min-w-0 truncate rounded px-2 text-sm font-medium transition-colors",
                        // The selected segment takes the accent tint rather than
                        // a raised surface: in the dark palettes `surface` and
                        // `surface-subtle` are one shade apart, and a segment
                        // chosen by name has to be readable at a glance.
                        selected
                          ? "bg-accent-soft/70 text-accent"
                          : "text-ink-soft hover:text-ink",
                      )}
                      data-context-tab={tab.value}
                      key={tab.value}
                      onClick={() => onTabChange(tab.value)}
                      title={t(tab.labelKey)}
                      type="button"
                    >
                      {t(tab.labelKey)}
                    </button>
                  );
                })}
              </div>
            )
          : (
              <div className="inline-block max-w-full">
                <label className="sr-only" htmlFor="context-panel-view">
                  {t("contextPanel.panelView")}
                </label>
                <Select
                  className="w-fit min-w-24 max-w-full py-0 font-normal hover:border-line"
                  id="context-panel-view"
                  onChange={event => onTabChange(event.target.value as ContextTab)}
                  size="sm"
                  value={activeTab}
                  wrapperClassName="max-w-full"
                >
                  {tabs.map(tab => (
                    <option key={tab.value} value={tab.value}>
                      {t(tab.labelKey)}
                    </option>
                  ))}
                </Select>
              </div>
            )}
        <IconButton
          className="size-8 shrink-0"
          icon={<PanelRightClose className="size-3.5" />}
          label={t("contextPanel.collapse")}
          onClick={onToggleExpanded}
        />
      </header>
      <div
        className={
          activeTab === "files"
            ? "min-h-0 flex-1 overflow-hidden"
            : activeTab === "runs"
              ? "min-h-0 flex-1 overflow-hidden"
              : activeTab === "review"
                ? "min-h-0 flex-1 overflow-hidden pt-2"
                : "min-h-0 flex-1 overflow-auto px-4 pb-4 pt-2"
        }
      >
        {showInitialLoading
          ? (
              <div className="py-4 text-sm text-ink-muted">
                {t("contextPanel.loading")}
              </div>
            )
          : null}
        {!showInitialLoading && !activeThread
          ? (
              <EmptyState title={t("contextPanel.noThreadSelected")} />
            )
          : null}
        {!showInitialLoading && activeThread && activeTab === "runs"
          ? (
              selectedFusion?.threadId === activeThread.id
                ? <FusionDiscussionPanel key={`${selectedFusion.runId}:${selectedFusion.toolCallId}`} {...selectedFusion} onBack={() => setSelectedFusion(null)} />
                : selectedTool
                  ? (
                      <div className="h-full overflow-auto px-4 pb-4">
                        <RunInspectPanel
                          compact
                          run={selectedTool.run}
                          tools={[selectedTool.tool]}
                          onBack={() => setSelectedToolId(null)}
                        />
                      </div>
                    )
                  : selectedToolId
                    ? (
                        <div className="px-4 py-4 text-sm text-ink-muted">
                          {t("contextPanel.loading")}
                        </div>
                      )
                    : (
                        <RunsPanel
                          runs={runs}
                          toolsByRun={toolsByRun}
                          scope={runsScope}
                          onArchiveFinished={handleArchiveFinishedRuns}
                          onInspectTool={handleSelectTool}
                          onTerminateRun={handleTerminateRun}
                        />
                      )
            )
          : null}
        {!showInitialLoading && activeThread && activeTab === "review"
          ? (
              <ReviewPanel
                changePreview={changePreview}
                branchReview={gitReviews.branch}
                isGitWorkspace={reviewCapabilities?.isGitWorkspace ?? null}
                uncommittedReview={gitReviews.uncommitted}
                threadId={activeThread.id}
                workspacePath={activeWorkspacePath}
                onWorkingTreeShownChange={setWorkingTreeShown}
              />
            )
          : null}
        {/* Unreachable while Artifacts is hidden: no tab selects it, and the
            only other way in — `inspect-artifact` from ArtifactEmbed — needs the
            disabled `@`-reference renderer. Kept wired so restoring the tab is a
            one-line change. */}
        {!showInitialLoading && activeThread && activeTab === "artifacts"
          ? (
              selectedArtifact
                ? (
                    <ArtifactDetailPanel
                      artifact={selectedArtifact}
                      onBack={() => setSelectedArtifactId(null)}
                      onChanged={refreshContext}
                      onOpenApp={onOpenApp}
                    />
                  )
                : (
                    <ArtifactsPanel
                      artifacts={artifacts}
                      onChanged={refreshContext}
                      onSelectArtifact={handleSelectArtifact}
                      threadId={activeThread.id}
                      workspacePath={activeWorkspace?.path ?? null}
                    />
                  )
            )
          : null}
        {/* The Files tab reads `activeWorkspacePath`, not
            `activeWorkspace?.path`: the store's workspace falls back to the
            first user workspace while the thread's own is unresolved, so
            handing that down listed another project's folder while the Review
            tab queried the thread's (issue #1541). */}
        {!showInitialLoading && activeThread && activeTab === "files"
          ? (
              <FileTreePanel
                isWorkspace={isWorkspaceThread}
                rootPath={activeWorkspacePath}
              />
            )
          : null}
      </div>
    </aside>
  );
}
