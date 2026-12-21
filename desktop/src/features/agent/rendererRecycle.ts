import type { ComposerDraft } from "./composerDraft";
import { loadComposerDraft } from "./composerDraft";

/**
 * Pure trigger policy for recycling the macOS WebContent renderer after the
 * reader leaves a deeply paged conversation.
 *
 * The memory high-water lives in WebKit's graphics allocations, not in React
 * state, so the only effective remedy is replacing this app's WebContent
 * process (measured in benchmark/tenx/webview-native and release-memory). The
 * product trigger is deliberately narrow: macOS only, only when the switch
 * leaves a conversation that loaded many older history pages, and only while
 * the shell is conservatively idle so an in-flight run, approval, stop
 * confirmation or unsent draft is never disturbed. The main process owns the
 * authoritative cooldown and the actual process replacement; this module keeps
 * the renderer-side decision testable and side-effect free.
 */

/**
 * Older history pages a conversation must have loaded before leaving it makes
 * the renderer worth recycling. Mirrors `DEFAULT_MIN_OLDER_PAGES` in
 * `desktop/src-tauri/src/renderer_recycle.rs`.
 */
export const RENDERER_RECYCLE_MIN_OLDER_PAGES = 10;

/**
 * How long after the switch the request may still be made once the shell
 * becomes idle. A run that outlasts this window is left alone (the reader can
 * trigger another cycle naturally on a later switch).
 */
export const RENDERER_RECYCLE_SWITCH_GRACE_MS = 15_000;

const olderPagesByThread = new Map<string, number>();
const stoppingThreads = new Set<string>();

/** Count one older history page successfully loaded for a conversation. */
export function recordOlderHistoryPage(threadId: string | null | undefined): void {
  if (!threadId)
    return;
  olderPagesByThread.set(threadId, (olderPagesByThread.get(threadId) ?? 0) + 1);
}

/** Older history pages loaded for a conversation in this renderer lifetime. */
export function olderHistoryPagesLoaded(threadId: string | null | undefined): number {
  if (!threadId)
    return 0;
  return olderPagesByThread.get(threadId) ?? 0;
}

/** Test/teardown reset for the module-level tracker. */
export function resetRendererRecycleTracking(): void {
  olderPagesByThread.clear();
  stoppingThreads.clear();
}

/** Note that a conversation's stop is awaiting the agent's confirmation. */
export function setThreadStopping(threadId: string | null | undefined, stopping: boolean): void {
  if (!threadId)
    return;
  if (stopping)
    stoppingThreads.add(threadId);
  else
    stoppingThreads.delete(threadId);
}

export function stoppingThreadIds(): string[] {
  return [...stoppingThreads];
}

/**
 * Conversations whose latest run is not settled (queued, running, waiting
 * approval). Any of these makes the renderer busy. A `history:*` run is the
 * synthetic placeholder an imported legacy conversation carries until the
 * agent/watchdog settles it; it is not a live run (a live stream is still
 * caught by `streamingThreadIds`), so treating it as running would block
 * recycling every imported conversation forever.
 */
export function activeRunThreadIds(
  statuses: Readonly<Record<string, { status: string; runId?: string } | undefined>>,
): string[] {
  const active: string[] = [];
  for (const [threadId, info] of Object.entries(statuses)) {
    if (!info)
      continue;
    if (info.status === "completed" || info.status === "failed" || info.status === "cancelled")
      continue;
    if (info.status === "running" && info.runId?.startsWith("history:"))
      continue;
    active.push(threadId);
  }
  return active;
}

/** Thread ids the shell's streaming map marks as live. */
export function streamingThreadIds(
  statuses: Readonly<Record<string, boolean | undefined>>,
): string[] {
  return Object.entries(statuses)
    .filter(([, streaming]) => streaming === true)
    .map(([threadId]) => threadId);
}

/**
 * A stored composer draft is always non-empty: `saveComposerDraft` clears the
 * slot for blank drafts.
 */
export function hasUnsentComposerDraft(draft: ComposerDraft | null): boolean {
  return draft !== null;
}

export function loadUnsentComposerDraft(threadId: string | null | undefined): boolean {
  if (!threadId)
    return false;
  return hasUnsentComposerDraft(loadComposerDraft(threadId));
}

export interface RendererRecycleIdleInput {
  /** Threads with a live streaming reply. */
  streamingThreadIds: readonly string[];
  /** Threads whose latest run is queued/running/waiting approval. */
  activeRunThreadIds: readonly string[];
  /** Stops still awaiting the agent's confirmation. */
  stoppingThreadIds: readonly string[];
  /** A pending approval card is on screen for the active conversation. */
  hasActiveApproval: boolean;
  /** A staged first prompt for a new conversation is waiting to be consumed. */
  hasPendingPrompt: boolean;
  /** The target conversation's composer holds an unsent draft. */
  hasActiveDraft: boolean;
  /** The departed conversation's composer holds an unsent draft. */
  hasDepartedDraft: boolean;
  /** The local thread view is the unobstructed, foreground surface. */
  localThreadVisible: boolean;
  /** A modal/dialog/panel (settings, palette, rename, …) is open. */
  overlayOpen: boolean;
}

/**
 * Conservative idle verdict: nothing anywhere is streaming, stopping, queued,
 * awaiting approval, staged, drafted or covered by a dialog.
 */
export function isRendererRecycleIdle(input: RendererRecycleIdleInput): boolean {
  return input.streamingThreadIds.length === 0
    && input.activeRunThreadIds.length === 0
    && input.stoppingThreadIds.length === 0
    && !input.hasActiveApproval
    && !input.hasPendingPrompt
    && !input.hasActiveDraft
    && !input.hasDepartedDraft
    && input.localThreadVisible
    && !input.overlayOpen;
}

export type RendererRecycleSkipReason
  = | "unsupported-platform"
    | "no-switch"
    | "not-deeply-paged"
    | "busy"
    | "in-flight";

export interface RendererRecycleDecisionInput {
  isMacOS: boolean;
  fromThreadId: string | null;
  toThreadId: string | null;
  fromOlderPages: number;
  idle: boolean;
  /** A request is already awaiting the main process. */
  inFlight: boolean;
  minOlderPages?: number;
}

export type RendererRecycleDecision
  = | { action: "request" }
    | { action: "skip"; reason: RendererRecycleSkipReason };

/** Pure renderer-side trigger: platform, real switch, paging threshold, idle. */
export function decideRendererRecycle(input: RendererRecycleDecisionInput): RendererRecycleDecision {
  if (!input.isMacOS)
    return { action: "skip", reason: "unsupported-platform" };
  if (!input.fromThreadId || !input.toThreadId || input.fromThreadId === input.toThreadId)
    return { action: "skip", reason: "no-switch" };
  if (input.fromOlderPages < (input.minOlderPages ?? RENDERER_RECYCLE_MIN_OLDER_PAGES))
    return { action: "skip", reason: "not-deeply-paged" };
  if (!input.idle)
    return { action: "skip", reason: "busy" };
  if (input.inFlight)
    return { action: "skip", reason: "in-flight" };
  return { action: "request" };
}

export interface PendingRendererRecycle {
  fromThreadId: string;
  toThreadId: string;
  fromOlderPages: number;
  switchedAtMs: number;
}

/**
 * A switch candidate stays eligible only while the reader is still on the
 * target conversation and inside the post-switch grace window.
 */
export function isPendingRendererRecycleFresh(
  pending: PendingRendererRecycle | null,
  nowMs: number,
  activeThreadId: string | null,
  graceMs: number = RENDERER_RECYCLE_SWITCH_GRACE_MS,
): boolean {
  if (!pending || activeThreadId !== pending.toThreadId)
    return false;
  const elapsed = nowMs - pending.switchedAtMs;
  return elapsed >= 0 && elapsed <= graceMs;
}
