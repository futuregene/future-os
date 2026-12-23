import type {
  StoredThread,
  StoredWorkspace,
  ThreadCleanupSummary,
} from "./types";
import { invokeCommand } from "../tauri/invoke";
import { readHistoryTransfer, TAIL_WAIT_MS } from "./historyTransfer";

// ─── Workspaces ──────────────────────────────────────────────────────────

export async function listWorkspaces() {
  return invokeCommand<StoredWorkspace[]>("list_workspaces");
}

export async function createWorkspace(input: {
  name?: string | null;
  path: string;
  description?: string | null;
  createDirectory?: boolean | null;
}) {
  return invokeCommand<StoredWorkspace>("create_workspace", { input });
}

export async function ensureWorkspaceGit(workspaceId: string) {
  return invokeCommand<boolean>("ensure_workspace_git", { workspaceId });
}

export async function renameWorkspace(input: {
  workspaceId: string;
  name: string;
}) {
  return invokeCommand<StoredWorkspace>("rename_workspace", { input });
}

/**
 * Which list a workspace delete was started from.
 *
 * A workspace can sit in both lists at once — in use, but still holding a
 * conversation the reader shelved — so the two lists ask different questions and
 * the delete has to be told which one it answers. `active` takes the
 * conversations the workspace list shows; `archived` takes the ones the shelf
 * draws. The other half survives, untouched.
 */
export type WorkspaceDeleteScope = "active" | "archived";

export async function deleteWorkspace(workspaceId: string, scope: WorkspaceDeleteScope = "active") {
  return invokeCommand<StoredWorkspace>("delete_workspace", { deleteScope: scope, workspaceId });
}

/**
 * What deleting a workspace removes, and what it keeps.
 *
 * A delete is not an archive delete: conversations shelved out of the workspace
 * survive as independent chats. The confirmation names both numbers, and this is
 * the only source for them — the client's lists hold just the loaded pages.
 */
export interface WorkspaceDeleteSummary {
  /** Conversations deleted together with the workspace. */
  deletedThreads: number;
  /** Conversations that survive as live chats, in the conversations list. */
  keptLiveThreads: number;
  /** Conversations that survive as shelved chats, in that list's archived section. */
  keptArchivedThreads: number;
}

export async function workspaceDeleteSummary(
  workspaceId: string,
  scope: WorkspaceDeleteScope = "active",
) {
  return invokeCommand<WorkspaceDeleteSummary>("workspace_delete_summary", { deleteScope: scope, workspaceId });
}

export async function pinWorkspace(input: {
  workspaceId: string;
  pinned: boolean;
}) {
  return invokeCommand<StoredWorkspace>("pin_workspace", { input });
}

/** Shelve a user workspace; refuses (with the running members named) while any conversation inside runs. */
export async function archiveWorkspace(workspaceId: string) {
  return invokeCommand<StoredWorkspace>("archive_workspace", { workspaceId });
}

export async function restoreWorkspace(workspaceId: string) {
  return invokeCommand<StoredWorkspace>("restore_workspace", { workspaceId });
}

/** One page of the workspace list; `archived: true` is the archived view. */
export async function listWorkspacesPage(
  archived: boolean,
  cursor: string | null = null,
  limit = 50,
) {
  return invokeCommand<WorkspacesPage>("list_workspaces_page", { archived, cursor, limit });
}

/** The pinned user workspaces, whole. */
export async function listPinnedWorkspaces() {
  return invokeCommand<StoredWorkspace[]>("list_pinned_workspaces");
}

/**
 * One workspace by id, whatever its kind.
 *
 * The rail's list (`list_workspaces_page` / `list_pinned_workspaces`) holds the
 * user's own directories only, so a chat conversation's per-thread scratch
 * workspace is never in it. Anything that has a workspace id — the open
 * conversation's own `workspaceId` — asks here instead of searching that list.
 */
export async function getWorkspace(workspaceId: string) {
  return invokeCommand<StoredWorkspace | null>("get_workspace", { workspaceId });
}

export interface WorkspacesPage {
  workspaces: StoredWorkspace[];
  nextCursor: string | null;
}

// ─── Threads ─────────────────────────────────────────────────────────────

export async function getRecentThread() {
  return invokeCommand<StoredThread | null>("get_recent_thread");
}

/** Record a visit for startup restoration. It intentionally does not reorder the sidebar. */
export async function markThreadOpened(threadId: string) {
  return invokeCommand<void>("mark_thread_opened", { threadId });
}

/** Bind a conversation to the app it modifies in the shared apps workspace. */
export async function setThreadApp(threadId: string, appId: string) {
  return invokeCommand<void>("set_thread_app", { threadId, appId });
}

/** Keep the daily auto-archiver from shelving the conversation being read. */
export async function setForegroundThread(threadId: string | null) {
  return invokeCommand<void>("set_foreground_thread", { threadId });
}

export async function listThreads() {
  return invokeCommand<StoredThread[]>("list_threads");
}

/**
 * One page of a conversation list.
 *
 * `scope` is `chat`, `recent`, `archived` or `workspace:<id>`; a page is a set
 * of complete fork trees (roots plus their descendants), so `threads` may hold
 * more rows than the `limit` of roots.
 */
export async function listThreadsPage(
  scope: string,
  cursor: string | null = null,
  limit = 50,
) {
  return invokeCommand<ThreadsPage>("list_threads_page", { scope, cursor, limit });
}

/** The pinned conversations of a scope, whole (the rail's shortcut section). */
export async function listPinnedThreads(scope: string) {
  return invokeCommand<StoredThread[]>("list_pinned_threads", { scope });
}

/** Every conversation whose run has not finished, for the recent view. */
export async function listActiveThreads() {
  return invokeCommand<StoredThread[]>("list_active_threads");
}

/** Server-side title/workspace search, split into active and archived results. */
export async function searchThreads(query: string, limit = 100) {
  return invokeCommand<ThreadSearchResults>("search_threads", { query, limit });
}

export interface ThreadsPage {
  threads: StoredThread[];
  nextCursor: string | null;
  /** How many roots the whole scope holds, not just this page. */
  totalRoots: number;
}

export interface ThreadSearchResults {
  active: StoredThread[];
  archived: StoredThread[];
}

// `defaultTitle` is supplied by the UI-layer caller (localized there) so this
// integration module stays free of an i18n dependency.
export async function createDefaultChatThread(defaultTitle: string) {
  return invokeCommand<StoredThread>("create_thread", {
    input: {
      mode: "chat",
      title: defaultTitle,
    },
  });
}

// Bootstrap can run more than once concurrently (React StrictMode double-mounts
// the store hook in dev). Without dedupe, each run sees an empty DB and creates
// its own "New Chat", leaving duplicates. Share one in-flight promise so
// concurrent callers resolve to a single thread; clear it once settled (on
// success and failure) so this only dedupes concurrent bootstraps and never
// hands a later remount a stale (possibly since-deleted) cached thread.
let recentOrDefaultThreadPromise: Promise<StoredThread> | null = null;

export function getRecentOrCreateDefaultThread(defaultTitle: string) {
  recentOrDefaultThreadPromise ??= (async () =>
    (await getRecentThread()) ?? createDefaultChatThread(defaultTitle))()
    .then((thread) => {
      recentOrDefaultThreadPromise = null;
      return thread;
    })
    .catch((error) => {
      recentOrDefaultThreadPromise = null;
      throw error;
    });
  return recentOrDefaultThreadPromise;
}

export async function createThread(input: {
  mode: StoredThread["mode"];
  title?: string | null;
  workspaceId?: string | null;
  workspacePath?: string | null;
  workspaceName?: string | null;
  modelProvider?: string | null;
  modelId?: string | null;
  thinkingLevel?: string | null;
  agentSessionId?: string | null;
}) {
  return invokeCommand<StoredThread>("create_thread", { input });
}

export async function generateThreadTitle(threadId: string, language: string) {
  return invokeCommand<{ title: string; model: string }>("generate_thread_title", { threadId, language });
}

export async function renameThread(input: { threadId: string; title: string }) {
  return invokeCommand<StoredThread>("rename_thread", { input });
}

export async function updateThreadModel(input: {
  threadId: string;
  modelProvider?: string | null;
  modelId?: string | null;
}) {
  return invokeCommand<StoredThread>("update_thread_model", { input });
}

export async function updateThreadThinkingLevel(input: {
  threadId: string;
  thinkingLevel?: string | null;
}) {
  return invokeCommand<StoredThread>("update_thread_thinking_level", { input });
}

export async function pinThread(input: { threadId: string; pinned: boolean }) {
  return invokeCommand<StoredThread>("pin_thread", { input });
}

export async function restoreThread(threadId: string) {
  return invokeCommand<StoredThread>("restore_thread", { threadId });
}

/**
 * Archive one fork tree (the conversation plus every descendant).
 *
 * Refused while any member is running or waiting for approval; the error names
 * the member, so the UI can surface it without its own judgement of activity.
 */
export async function archiveThreadTree(threadId: string) {
  return invokeCommand<StoredThread>("archive_thread_tree", { threadId });
}

/** Bring a shelved tree back; archived members become active. */
export async function restoreThreadTree(threadId: string) {
  return invokeCommand<StoredThread>("restore_thread_tree", { threadId });
}

/** Archive each selected tree, reporting the ones a running member kept back. */
export async function batchArchiveThreads(threadIds: string[]) {
  return invokeCommand<BatchArchiveResult>("batch_archive_threads", { threadIds });
}

export interface BatchArchiveResult {
  archivedCount: number;
  skipped: Array<{ threadId: string; title: string }>;
}

export async function deleteThread(input: {
  threadId: string;
  deleteFiles?: boolean;
}) {
  return invokeCommand<StoredThread>("delete_thread", { input });
}

export async function batchDeleteThreads(input: {
  threadIds: string[];
  deleteFiles?: boolean;
}) {
  return invokeCommand<{ deletedCount: number; failed: string[] }>(
    "batch_delete_threads",
    { input },
  );
}

export async function getThreadCleanupSummary(threadId: string) {
  return invokeCommand<ThreadCleanupSummary>("get_thread_cleanup_summary", {
    threadId,
  });
}

/**
 * Fork the agent session through the settled turn started by a canonical
 * persisted user entry. `requestId` makes UI retries converge on one child.
 */
export function forkThread(
  threadId: string,
  sourceEntryId: string,
  requestId: string,
) {
  return invokeCommand<string>("fork_thread", {
    threadId,
    sourceEntryId,
    requestId,
  });
}

/** Fetch session entries from the agent (primary message source). */
export async function getSessionEntries(threadId: string) {
  return invokeCommand<{ entries: Record<string, unknown>[] }>(
    "get_session_entries",
    { threadId },
  );
}

export interface HistoryStatus {
  source: "agent" | "legacy" | "none";
  availability: string;
  canContinue: boolean;
  sourceKey: string;
}

export interface SessionHistoryPage {
  history?: HistoryStatus;
  entries: Record<string, unknown>[];
  hasMore: boolean;
  nextOffset: number;
  /** The page was folded: each reply carries prompts, answers and process counts only. */
  folded?: boolean;
  /** Exclusive display-row boundary of a folded page. */
  endOffset?: number;
  total?: number;
  /**
   * The page does not start where its oldest turn starts: the turn is too large
   * to send whole, so the page opens mid-turn. The projection drops such a
   * fragment (no user row, no turn), which is why the reader is told rather than
   * left to notice a missing question.
   */
  truncated?: boolean;
}

/**
 * The newest page (`before === null`) is the first paint of a conversation, so
 * it waits out the running transfers instead of painting a refusal.
 */
export async function getSessionEntriesPage(
  threadId: string,
  before: number | null = null,
  limit = 10,
  historySource?: string,
  isCurrent?: () => boolean,
) {
  return readHistoryTransfer<SessionHistoryPage>({
    threadId,
    before,
    limit,
    folded: true,
    ...(historySource ? { historySource } : {}),
  }, isCurrent, before === null ? TAIL_WAIT_MS : undefined);
}
