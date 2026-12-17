import type { StoredWorkspace } from "../../integrations/storage/threadStore";
import { invokeCommand } from "../../integrations/tauri/invoke";

/**
 * The desktop's view of `~/.future/apps/`.
 *
 * Everything here is answered by `future-host`'s supervisor: scanning the
 * directory, the shared service's health, and a session token minted per open.
 * The renderer never touches the filesystem or the loopback port directly.
 */
export type AppState = "ok" | "invalid" | "backendError";

export interface AppSummary {
  id: string;
  title: string;
  description?: string | null;
  icon?: string | null;
  /** Whether the app ships a `server.ts`; the card shows a "backend" mark. */
  hasBackend: boolean;
  pinned: boolean;
  status: AppState;
  error?: string | null;
  /** Epoch ms of the last open — the tie-breaker inside the unpinned group. */
  lastOpened?: number | null;
  /** Still being built by an agent; the page shows a "being made" state. */
  draft?: boolean;
}

export interface AppsSnapshot {
  apps: AppSummary[];
  serverRunning: boolean;
  runtime?: { kind: string; program: string; version: string } | null;
  error?: string | null;
}

export interface AppsDoctor {
  root: string;
  runtimePath: string;
  interpreter: { kind: string; program: string; version: string } | null;
  error?: string | null;
  server: { url: string; port: number } | null;
  log: string;
}

export function listApps(): Promise<AppsSnapshot> {
  return invokeCommand<AppsSnapshot>("apps_list");
}

/** The iframe URL for one app, already carrying its session token. */
export function openApp(id: string, theme: "dark" | "light"): Promise<string> {
  return invokeCommand<string>("apps_open", { id, theme });
}

export function setAppPinned(id: string, pinned: boolean): Promise<void> {
  return invokeCommand<void>("apps_set_pinned", { id, pinned });
}

/** Move a card to `index` inside the pinned or unpinned group (flips pin on crossing). */
export function moveApp(id: string, pinned: boolean, index: number): Promise<void> {
  return invokeCommand<void>("apps_move", { id, pinned, index });
}

/** Edit a app's display name and description in its `app.json`. */
export function updateAppMeta(id: string, title: string, description: string | null): Promise<void> {
  return invokeCommand<void>("apps_update_meta", { id, title, description });
}

export interface AppRemoveReport {
  id: string;
  directory: string;
  workspaceDeleted: boolean;
  conversationsDeleted: number;
  tasksDeleted: number;
}

/** Delete a app thoroughly: directory + data, workspace, conversations, tasks. */
export function removeApp(id: string): Promise<AppRemoveReport> {
  return invokeCommand<AppRemoveReport>("apps_remove", { id });
}

export function restartApps(): Promise<{ url: string; port: number }> {
  return invokeCommand<{ url: string; port: number }>("apps_restart");
}

/**
 * Start the app host ahead of the first open. Best effort: a machine without
 * a runtime just gets the error when a app is actually opened.
 */
export function warmApps(): Promise<void> {
  return invokeCommand<void>("apps_warm").then(() => undefined, () => undefined);
}

export function appDoctor(): Promise<AppsDoctor> {
  return invokeCommand<AppsDoctor>("apps_doctor");
}

/**
 * The workspace behind one app: the app directory as a Git repository and a
 * user workspace row keyed by its path. Creates either when missing.
 */
export function ensureAppWorkspace(id: string): Promise<StoredWorkspace> {
  return invokeCommand<StoredWorkspace>("apps_ensure_workspace", { id });
}

export interface AppThreadContext {
  threadId: string;
  /** Display rows in the agent session, when one exists. */
  entries: number | null;
  tooLong: boolean;
}

/**
 * How full a app conversation's context is — the frame reuses the thread
 * unless `tooLong` asks for a fresh conversation in the same workspace.
 */
export function appThreadContext(threadId: string): Promise<AppThreadContext> {
  return invokeCommand<AppThreadContext>("apps_thread_context", { threadId });
}

/** What enabling apps has put on disk, without starting the service. */
export interface AppsSetupStatus {
  enabled: boolean;
  runtime?: { kind: string; program: string; version: string } | null;
  runtimeError?: string | null;
  skillInstalled: boolean;
  apps: number;
  defaultsInstalled: string[];
}

export function appsSetupStatus(enabled: boolean): Promise<AppsSetupStatus> {
  return invokeCommand<AppsSetupStatus>("apps_setup_status", { enabled });
}

/**
 * Apply the apps switch on disk: enabling installs the skill and the starter
 * apps, disabling stops the service and removes the skill.
 */
export function applyAppsEnabled(enabled: boolean): Promise<AppsSetupStatus> {
  return invokeCommand<AppsSetupStatus>("apps_apply_enabled", { enabled });
}

/**
 * The supervisor already returns cards in the saved order (pinned first, then
 * the dragged order). Keep that order and only repair a snapshot whose pinned
 * flag disagrees with its position — sorting again here would erase a drag.
 */
export function orderApps(apps: AppSummary[]): AppSummary[] {
  return [...apps.filter(app => app.pinned), ...apps.filter(app => !app.pinned)];
}

export function matchApps(apps: AppSummary[], query: string): AppSummary[] {
  const needle = query.trim().toLowerCase();
  if (!needle)
    return apps;
  return apps.filter(app =>
    [app.id, app.title, app.description ?? ""].some(field => field.toLowerCase().includes(needle)),
  );
}
