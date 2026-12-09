import type { GitReview, StoredArtifact, StoredRun, StoredThread, StoredToolCall } from "../../../integrations/storage/threadStore";
import type { WorkspaceReviewCapabilities } from "../../../integrations/storage/types";
import { matchesSettledRun } from "@future-os/thread-projection";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  ensureWorkspaceGit,
  getGitReview,
  getWorkspaceReviewCapabilities,
  listArtifacts,
  listRuns,
  listToolCallsBulk,
} from "../../../integrations/storage/threadStore";
import { usePolling } from "../../../lib/usePolling";

export type ContextTab = "runs" | "review" | "artifacts" | "files";

// On a thread switch, hold off blanking + showing the loading spinner: a local
// fetch usually resolves in tens of ms, so the previous thread's data simply
// swaps for the new one with no flash. Only if the fetch is still running after
// this delay do we blank and show the spinner...
const LOADING_SPINNER_DELAY_MS = 200;
// ...and once shown, keep it visible at least this long so it can't itself flash.
const LOADING_SPINNER_MIN_MS = 200;

interface UseContextDataInput {
  activeThreadId: string | null;
  activeThreadMode: StoredThread["mode"] | null;
  activeWorkspaceId: string | null;
  activeWorkspacePath: string | null;
  workspaceScopeReady: boolean;
  activeTab: ContextTab;
  expanded: boolean;
  /**
   * Whether the reader is looking at a view that draws the working tree, inside
   * the Review tab. The tab's *history* view draws `git log` lanes and shows
   * neither the branch delta nor the uncommitted diff, so while it is the one on
   * screen the two whole-tree diffs are not read at all. Defaults to `true`, so
   * a caller that says nothing keeps the old behaviour.
   */
  reviewDiffWanted?: boolean;
}

export interface RunsContextScope {
  threadId: string;
  workspaceId: string | null;
  workspacePath: string | null;
}

interface RunsContextSnapshot {
  scope: RunsContextScope | null;
  runs: StoredRun[];
  toolsByRun: Record<string, StoredToolCall[]>;
}

export interface GitReviewTabs {
  branch: GitReview | null;
  uncommitted: GitReview | null;
}

const EMPTY_GIT_REVIEWS: GitReviewTabs = { branch: null, uncommitted: null };

const EMPTY_RUNS_SNAPSHOT: RunsContextSnapshot = { scope: null, runs: [], toolsByRun: {} };

/** One shared empty list, so a workspace conversation hands React the same value every tick. */
const EMPTY_ARTIFACTS: StoredArtifact[] = [];

/** See `toolCacheRef` in `useContextData`. */
interface ToolCache {
  threadId: string | null;
  final: Set<string>;
  byRun: Record<string, StoredToolCall[]>;
  /**
   * A batch still in flight for this conversation. Mounting the panel starts
   * several refreshes at once (thread bootstrap, tab change, the poll's first
   * tick), and on a long conversation each of them would otherwise ask the
   * Agent for the same hundreds of runs; a later refresh joins this instead.
   */
  pending: Promise<void> | null;
}

/**
 * Owns the right-context data pipeline: fetches runs/tools/artifacts/git-review
 * for the active thread, drives the flash-free loading spinner, polls while the
 * panel is open, and mirrors the fetched objects into the markdown reference
 * store. Kept out of `ContextPanel` so the panel is a pure view over this data
 * (GUI principle 5).
 */
export function useContextData({
  activeThreadId,
  activeThreadMode,
  activeWorkspaceId,
  activeWorkspacePath,
  workspaceScopeReady,
  activeTab,
  expanded,
  reviewDiffWanted = true,
}: UseContextDataInput) {
  // Runs, their projected tool calls, and the workspace root that formats file
  // targets form one scope-bound snapshot. Keeping them together prevents a
  // thread switch from rendering stale rows through a newer workspace path.
  const [runsSnapshot, setRunsSnapshot] = useState<RunsContextSnapshot>(EMPTY_RUNS_SNAPSHOT);
  const [artifacts, setArtifacts] = useState<StoredArtifact[]>(EMPTY_ARTIFACTS);
  const [gitReviews, setGitReviews] = useState<GitReviewTabs>(EMPTY_GIT_REVIEWS);
  const [reviewCapabilities, setReviewCapabilities] = useState<WorkspaceReviewCapabilities | null>(null);
  const [loading, setLoading] = useState(false);
  const refreshGenerationRef = useRef(0);
  /**
   * The thread+workspace the reviews on screen were read for. A skipped read
   * (the reader is on the history view) keeps the reviews only while this says
   * they belong to the same conversation still on screen.
   */
  const reviewsScopeRef = useRef<string | null>(null);
  /**
   * Tool calls already read, per run, with the reads that are final.
   *
   * The Agent writes a run's tool list while the run runs; once the run
   * settles that list is history and re-reading it every poll buys nothing. A
   * read is marked final only when it happened while the run was *already*
   * settled — one that raced the run's own completion may have missed its last
   * entry, so that run gets one more read afterwards. The cache belongs to one
   * conversation: another thread's run ids mean nothing here.
   */
  const toolCacheRef = useRef<ToolCache>({ threadId: null, final: new Set(), byRun: {}, pending: null });
  /**
   * The conversation the artifacts on screen were read for.
   *
   * Artifacts belong to chat threads only, and the tab that draws them is
   * hidden pending a product decision (PRODUCT.md §4.8) — so this read answers
   * one per conversation instead of one per tick, and again when the reader
   * opens the tab that shows them.
   */
  const artifactsScopeRef = useRef<string | null>(null);

  const refreshContext = useCallback(async (options?: { ensureGit?: boolean }) => {
    const refreshGeneration = refreshGenerationRef.current + 1;
    refreshGenerationRef.current = refreshGeneration;
    const isCurrentRefresh = () => refreshGenerationRef.current === refreshGeneration;
    // What the reviews on screen describe; see `reviewsScopeRef`.
    const reviewScope = `${activeThreadId ?? ""}:${activeWorkspaceId ?? ""}`;

    if (!activeThreadId) {
      setRunsSnapshot(EMPTY_RUNS_SNAPSHOT);
      setArtifacts(EMPTY_ARTIFACTS);
      artifactsScopeRef.current = null;
      setGitReviews(EMPTY_GIT_REVIEWS);
      setLoading(false);
      return;
    }

    // The store may briefly expose a fallback workspace while the active
    // thread's actual workspace is still resolving. Keep the previous complete
    // snapshot until the new thread and root can be committed together.
    if (!workspaceScopeReady)
      return;

    // A different conversation's runs are not this one's: start its tool cache
    // empty, so each of its runs is read at least once.
    if (toolCacheRef.current.threadId !== activeThreadId)
      toolCacheRef.current = { threadId: activeThreadId, final: new Set(), byRun: {}, pending: null };

    // Note: blanking + the loading spinner are driven by the thread-switch
    // bootstrap effect (delayed + min-duration), not here — so a fast local
    // refresh just swaps data in without a flash, and polls never blank.
    try {
      // When a workspace thread is opened, make sure its directory is under git
      // before the review query runs, so the Review tab and branch changes show
      // up on first load instead of after the next poll. Best-effort: a missing
      // git binary or a temporary chat workspace is a no-op on the backend.
      if (options?.ensureGit && activeWorkspaceId && activeThreadMode === "workspace") {
        try {
          await ensureWorkspaceGit(activeWorkspaceId);
        }
        catch {
          // git is optional; fall through to the review query regardless.
        }
        if (!isCurrentRefresh())
          return;
      }

      const [nextRuns, nextGitReviews, nextCapabilities] = await Promise.all([
        listRuns(activeThreadId),
        // C3: only run the whole-tree git diff while the Review tab is showing
        // it — and, inside that tab, only while the reader is on one of the two
        // working-tree views. The history view paints `git log` lanes and never
        // reads these two diffs, so asking for them there is two whole-tree
        // diffs (and their JSON) per poll for something nothing displays.
        activeWorkspaceId && activeTab === "review" && reviewDiffWanted
          ? Promise.all([
              getGitReview({ base: "branch", workspaceId: activeWorkspaceId }),
              getGitReview({ base: "head", workspaceId: activeWorkspaceId }),
            ]).then(([branch, uncommitted]) => ({ branch, uncommitted }))
          : Promise.resolve(null),
        activeWorkspaceId && activeThreadMode === "workspace"
          ? getWorkspaceReviewCapabilities(activeWorkspaceId)
          : Promise.resolve(null),
      ]);
      // Only chat threads use Artifacts; workspace threads show Review (§14.6).
      // Read once per conversation (and again when the hidden tab is opened),
      // not once per tick: the tab that draws this list is still hidden pending
      // a product decision (PRODUCT.md §4.8), so a tick's answer can only ever
      // repeat the previous one.
      let nextArtifacts: StoredArtifact[] | null = null;
      if (activeThreadMode === "workspace") {
        nextArtifacts = EMPTY_ARTIFACTS;
      }
      else if (activeTab === "artifacts" || artifactsScopeRef.current !== activeThreadId) {
        nextArtifacts = await listArtifacts(activeThreadId);
      }
      // Tool calls are read only while the Runs view is on screen — the host
      // answers this per run (a session lookup plus a `list_tool_calls` round
      // trip to the Agent, serially), and the panel opens on Files, so it was
      // being paid every tick for rows nothing but that view draws — and only
      // for runs whose answer can still change (`toolCacheRef`).
      const toolCache = toolCacheRef.current;
      // Joining a batch counts as a read: its merged map is newer than the one
      // this refresh's snapshot started from.
      let readToolCalls = false;
      if (toolCache.pending) {
        await toolCache.pending;
        readToolCalls = true;
      }
      const settledRunIds = new Set(
        nextRuns.filter(item => matchesSettledRun(item.status)).map(item => item.id),
      );
      const toolRunIds = activeTab === "runs"
        ? nextRuns.filter(item => !toolCache.final.has(item.id)).map(item => item.id)
        : [];
      if (toolRunIds.length > 0) {
        readToolCalls = true;
        const pending = (async () => {
          const entries = await listToolCallsBulk(toolRunIds);
          for (const [runId, tools] of entries) {
            toolCache.byRun[runId] = tools;
            // Read while the run was already settled: nothing can be added to it.
            if (settledRunIds.has(runId))
              toolCache.final.add(runId);
          }
        })();
        toolCache.pending = pending;
        try {
          await pending;
        }
        finally {
          if (toolCache.pending === pending)
            toolCache.pending = null;
        }
      }

      if (!isCurrentRefresh())
        return;

      setRunsSnapshot(previous => ({
        scope: {
          threadId: activeThreadId,
          workspaceId: activeWorkspaceId,
          workspacePath: activeWorkspacePath,
        },
        runs: nextRuns,
        // A read merges into what earlier ticks already answered (a poll only
        // asks about the runs that changed); a skipped one keeps the previous
        // map *by identity*, so a settled conversation does not hand the Runs
        // view a new object to rebuild its rows from on every tick — unless the
        // map belongs to another thread, which must not render here at all.
        toolsByRun: readToolCalls
          ? { ...toolCache.byRun }
          : previous.scope?.threadId === activeThreadId
            ? previous.toolsByRun
            : {},
      }));
      if (nextArtifacts) {
        setArtifacts(nextArtifacts);
        artifactsScopeRef.current = activeThreadId;
      }
      // A skipped read keeps what is already on screen — the reader is on the
      // history view, and the working-tree views should still have their last
      // answer when they are switched back to (the switch itself refetches).
      if (nextGitReviews) {
        setGitReviews(nextGitReviews);
        reviewsScopeRef.current = reviewScope;
      }
      // …unless the asked-for read was skipped *for another thread or
      // workspace*: those reviews describe something else, and showing them
      // under this conversation's title is the mistake the history view's own
      // `workspacePath` prop exists to avoid.
      else if (reviewsScopeRef.current !== reviewScope) {
        setGitReviews(EMPTY_GIT_REVIEWS);
        reviewsScopeRef.current = null;
      }
      setReviewCapabilities(nextCapabilities);
    }
    catch {
      if (isCurrentRefresh()) {
        setRunsSnapshot(EMPTY_RUNS_SNAPSHOT);
        setArtifacts(EMPTY_ARTIFACTS);
        artifactsScopeRef.current = null;
        setGitReviews(EMPTY_GIT_REVIEWS);
      }
    }
  }, [activeTab, activeThreadId, activeThreadMode, activeWorkspaceId, activeWorkspacePath, workspaceScopeReady, reviewDiffWanted]);

  // Always invoke the latest refreshContext through this ref: it closes over
  // activeThreadId/activeTab/… so its identity changes on nearly
  // every navigation, but its callers have their own narrower triggers (the
  // poll's fixed interval, the effects' explicit dep keys). Depending on the
  // callback directly would refire all of them on every identity change.
  const refreshContextRef = useRef(refreshContext);
  refreshContextRef.current = refreshContext;

  // Thread-changed bootstrap: fetch the new thread's context (and ensure git),
  // but avoid the loading flash on fast local switches. We keep showing the
  // previous thread's data and only blank + show the spinner if the fetch is
  // still running after LOADING_SPINNER_DELAY_MS; once shown, the spinner stays
  // for at least LOADING_SPINNER_MIN_MS so it can't flash off immediately.
  useEffect(() => {
    if (activeThreadId === null) {
      void refreshContextRef.current();
      return;
    }
    let cancelled = false;
    let spinnerShownAt: number | null = null;
    let minTimer: ReturnType<typeof setTimeout> | undefined;

    const spinnerTimer = setTimeout(() => {
      if (cancelled)
        return;
      spinnerShownAt = performance.now();
      setRunsSnapshot(EMPTY_RUNS_SNAPSHOT);
      setArtifacts(EMPTY_ARTIFACTS);
      artifactsScopeRef.current = null;
      setGitReviews(EMPTY_GIT_REVIEWS);
      setLoading(true);
    }, LOADING_SPINNER_DELAY_MS);

    void refreshContextRef.current({ ensureGit: true }).finally(() => {
      if (cancelled)
        return;
      clearTimeout(spinnerTimer);
      if (spinnerShownAt === null) {
        // Fast path: spinner never appeared — data just swapped in. (Also
        // clears any spinner stranded true by a rapid earlier switch.)
        setLoading(false);
        return;
      }
      const remaining = LOADING_SPINNER_MIN_MS - (performance.now() - spinnerShownAt);
      if (remaining <= 0) {
        setLoading(false);
        return;
      }
      minTimer = setTimeout(() => {
        if (!cancelled)
          setLoading(false);
      }, remaining);
    });

    return () => {
      cancelled = true;
      clearTimeout(spinnerTimer);
      if (minTimer)
        clearTimeout(minTimer);
    };
  }, [activeThreadId, activeWorkspaceId, activeWorkspacePath, workspaceScopeReady]);

  // Parameter-driven refresh: re-fetch for the current tab without blanking
  // already-loaded state. The Review tab's working-tree views are the other
  // parameter: switching from the history view to one of them is what makes the
  // two diffs wanted again, so this is also where they get read.
  useEffect(() => {
    void refreshContextRef.current();
  }, [activeTab, reviewDiffWanted]);

  // Poll cadence follows activity: fast while a run is live (tool calls and
  // statuses accumulate in near real time), slow once everything settles —
  // idle-panel data (git review, artifacts) moves rarely, and the expensive
  // queries behind it are already cached/batched. External changes (another
  // client driving the session) surface within the slow tick.
  const hasActiveRun = runsSnapshot.runs.some(run => !matchesSettledRun(run.status));
  usePolling(() => refreshContextRef.current(), hasActiveRun ? 1500 : 5000, {
    enabled: Boolean(activeThreadId) && expanded,
    // Intentionally no refreshContext dep: the parameter-driven effect above
    // owns param-change fetches; the poll only needs to tick periodically.
    deps: [hasActiveRun],
  });

  return {
    runs: runsSnapshot.runs,
    runsScope: runsSnapshot.scope,
    toolsByRun: runsSnapshot.toolsByRun,
    artifacts,
    gitReviews,
    reviewCapabilities,
    loading,
    refreshContext,
  };
}
