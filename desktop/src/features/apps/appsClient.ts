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

/**
 * One read-only lite component declaration. The manifest validator enforces
 * the exact fields per type; the desktop also treats the API payload
 * defensively before rendering it as text.
 */
export interface LiteSource {
  /** App-local read-only route, starting with `/api/`. */
  api: string;
  /** Optional dot-separated selection inside the JSON response. */
  path?: string | null;
}

export interface LiteMetricComponent {
  type: "metric";
  label: string;
  unit?: string | null;
  hint?: string | null;
  value?: string | number | boolean;
  source?: LiteSource | null;
}

export interface LiteTextComponent {
  type: "text";
  title?: string | null;
  text?: string;
  source?: LiteSource | null;
}

export interface LiteListComponent {
  type: "list";
  title?: string | null;
  items?: string[];
  source?: LiteSource | null;
}

export interface LiteTableComponent {
  type: "table";
  title?: string | null;
  columns: string[];
  rows?: Array<Array<string | number | boolean | null>>;
  source?: LiteSource | null;
}

export interface LiteBarItem {
  label: string;
  value: number;
}

export interface LiteBarComponent {
  type: "bar";
  title?: string | null;
  items?: LiteBarItem[];
  source?: LiteSource | null;
}

export interface LiteLineComponent {
  type: "line";
  title?: string | null;
  points?: number[];
  source?: LiteSource | null;
}

export type LiteComponent
  = | LiteMetricComponent
    | LiteTextComponent
    | LiteListComponent
    | LiteTableComponent
    | LiteBarComponent
    | LiteLineComponent;

/** Declarative app rendered natively by `LiteAppFrame` (no iframe or JS). */
export interface LiteApp {
  title?: string | null;
  /** Auto-refresh interval in seconds (5–3600); absent means manual only. */
  refreshSeconds?: number | null;
  components: LiteComponent[];
}

export interface AppActionSummary {
  id: string;
  title?: string | null;
  description?: string | null;
  method: string;
  path: string;
}

export interface AppActionCallResult {
  app: string;
  action: AppActionSummary;
  status: number;
  ok: boolean;
  body: string;
}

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
  /** The manifest declares a `widget` summary for the card. */
  hasWidget?: boolean;
  /** Manifest-declared operations the palette can run directly. */
  actions?: AppActionSummary[];
  /** Present for a lite app: render natively instead of in an iframe. */
  lite?: LiteApp | null;
}

const LITE_COMPONENT_TYPES = new Set<LiteComponent["type"]>([
  "metric",
  "text",
  "list",
  "table",
  "bar",
  "line",
]);

/**
 * Read a lite declaration coming from outside this process (a paired host's
 * `list_apps` row). The host validates its manifests, but the remote payload
 * is still parsed defensively so a malformed row can never crash the native
 * renderer; an unrecognized declaration is treated as an ordinary HTML app.
 */
export function parseLiteApp(value: unknown): LiteApp | null {
  if (value === null || value === undefined || typeof value !== "object" || Array.isArray(value))
    return null;
  const raw = value as Record<string, unknown>;
  if (!Array.isArray(raw.components) || raw.components.length === 0)
    return null;
  const components: LiteComponent[] = [];
  for (const entry of raw.components) {
    if (entry === null || typeof entry !== "object" || Array.isArray(entry))
      return null;
    const component = entry as Record<string, unknown>;
    if (typeof component.type !== "string" || !LITE_COMPONENT_TYPES.has(component.type as LiteComponent["type"]))
      return null;
    if (component.type === "table" && !Array.isArray(component.columns))
      return null;
    components.push({ ...component } as unknown as LiteComponent);
  }
  const lite: LiteApp = { components };
  if (typeof raw.title === "string" || raw.title === null)
    lite.title = raw.title;
  if (typeof raw.refreshSeconds === "number" && Number.isFinite(raw.refreshSeconds))
    lite.refreshSeconds = raw.refreshSeconds;
  return lite;
}

export interface AppWidgetMetric {
  label: string;
  value: string;
}

/** One app's read-only card summary, fetched by the host without an iframe. */
export interface AppWidgetSummary {
  appId: string;
  metrics: AppWidgetMetric[];
  text?: string | null;
  /** Recent numeric points for a compact trend sparkline, when declared. */
  series?: number[];
  /** Epoch ms reported by the backend, when the widget declares it. */
  updatedAt?: number | null;
  /** Epoch ms when the host fetched (or cached) the summary. */
  fetchedAt: number;
}

/** One app's summary or the reason it could not be read. */
export interface AppWidgetEntry {
  appId: string;
  summary?: AppWidgetSummary | null;
  error?: string | null;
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

/** Live identity of the shared app service (from `GET /__apps/health`). */
export interface AppServerStatus {
  running: boolean;
  pid?: number | null;
  port?: number | null;
  startedAt?: number | null;
}

export interface AppRouteCacheStatus {
  entries: number;
  bytes: number;
  budgetEntries: number;
  budgetAppBytes: number;
  budgetTotalBytes: number;
}

export interface AppCacheBucketStatus {
  entries: number;
  bytes: number;
  budgetEntries: number;
  budgetBytes: number;
}

export interface AppCacheStatus {
  route: AppRouteCacheStatus;
  html: AppCacheBucketStatus;
  remoteResource: AppCacheBucketStatus;
}

export interface AppIdleStatus {
  thresholdMs: number;
  unloaded: number;
  dbsClosed: number;
  loadedApps: string[];
}

export interface AppIsolationStatus {
  enabled: boolean;
  idleMs: number;
  maxWorkers?: number;
  workers: string[];
  spawns: number;
  requests: number;
  crashes: number;
  idleExits: number;
  capacityEvictions?: number;
  fallbacks: number;
}

export interface AppServiceMemoryStatus {
  rssBytes: number;
  heapUsedBytes: number;
  externalBytes: number;
}

export interface AppDataUsage {
  path: string;
  bytes: number;
  files: number;
}

export interface AppRuntimeStatus {
  id: string;
  title: string;
  status: AppState;
  draft: boolean;
  hasBackend: boolean;
  ok: boolean;
  error?: string | null;
  isolated: boolean;
  loaded: boolean;
  workerRunning: boolean;
  data: AppDataUsage;
}

/** Snapshot returned by the host's `apps::status` diagnostics. */
export interface AppsRuntimeStatus {
  server: AppServerStatus;
  memory?: AppServiceMemoryStatus;
  caches: AppCacheStatus;
  idle: AppIdleStatus;
  isolation: AppIsolationStatus;
  apps: AppRuntimeStatus[];
}

export interface AppMemoryStatus {
  totalBytes: number;
  availableBytes: number;
  underPressure: boolean;
}

/** Physical memory reported by the desktop host's operating-system probe. */
export function appMemoryStatus(): Promise<AppMemoryStatus | null> {
  return invokeCommand<AppMemoryStatus | null>("apps_memory_status");
}

export function listApps(): Promise<AppsSnapshot> {
  return invokeCommand<AppsSnapshot>("apps_list");
}

/** The iframe URL for one app, already carrying its session token. */
export function openApp(id: string, theme: "dark" | "light"): Promise<string> {
  return invokeCommand<string>("apps_open", { id, theme });
}

/** One commit touching an app's subdirectory in the shared apps repository. */
export interface AppCommit {
  sha: string;
  shortSha: string;
  /** Author date in ISO 8601 form. */
  time: string;
  author: string;
  subject: string;
  body: string;
}

export interface RollbackChange {
  path: string;
  /** `added`, `modified`, `deleted` or `changed`. */
  status: string;
}

export interface RollbackReport {
  appId: string;
  target: string;
  targetShort: string;
  targetSubject: string;
  targetTime: string;
  current: string;
  /** The new forward commit created by an applied rollback. */
  commit?: string | null;
  files: RollbackChange[];
  applied: boolean;
}

/** Commits touching one app, newest first; the host's default page when omitted. */
export function appHistory(id: string, limit?: number): Promise<AppCommit[]> {
  return invokeCommand<AppCommit[]>("apps_history", { id, limit });
}

/**
 * Restore an app's tracked files to an earlier commit. `apply = true` records
 * one new forward commit; `false` is a dry run.
 */
export function rollbackApp(id: string, commit: string, apply = true): Promise<RollbackReport> {
  return invokeCommand<RollbackReport>("apps_rollback", { id, commit, apply });
}

/** A historical commit's page with local CSS/JS inlined, for live preview. */
export function previewAppDocument(id: string, commit: string): Promise<string> {
  return invokeCommand<string>("apps_preview_document", { id, commit });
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

/**
 * Save an artifact's HTML or text as a new page-only local app. The host
 * derives a unique id from `title` (duplicates get a numeric suffix) and
 * returns the id of the created app.
 */
export function saveArtifactAsApp(title: string, html: string): Promise<string> {
  return invokeCommand<string>("apps_save_as_app", { title, html });
}

/** Batch-fetch read-only card summaries for apps that declare a widget. */
export function appWidgetSummaries(ids: string[]): Promise<AppWidgetEntry[]> {
  return invokeCommand<AppWidgetEntry[]>("apps_widget_summaries", { ids });
}

/** Invoke one action declared in an app manifest through its local route. */
export function callAppAction(
  id: string,
  actionId: string,
  body?: string,
): Promise<AppActionCallResult> {
  return invokeCommand<AppActionCallResult>("apps_call_action", { id, actionId, body });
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
 * Live runtime status of the local app service. `ids` narrows the report to
 * those apps; omitted asks for every app. Never starts the service.
 */
export function appStatus(ids?: string[]): Promise<AppsRuntimeStatus> {
  return invokeCommand<AppsRuntimeStatus>("apps_status", { ids: ids ?? null });
}

/** Immediately unload every loaded app backend; apps reopen on demand. */
export function releaseLoadedApps(): Promise<string[]> {
  return invokeCommand<string[]>("apps_release_loaded");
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
