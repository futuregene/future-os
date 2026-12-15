import type { StoredWorkspace } from "../../integrations/storage/threadStore";
import { invokeCommand } from "../../integrations/tauri/invoke";

/**
 * The desktop's view of `~/.future/panels/`.
 *
 * Everything here is answered by `future-host`'s supervisor: scanning the
 * directory, the shared service's health, and a session token minted per open.
 * The renderer never touches the filesystem or the loopback port directly.
 */
export type PanelState = "ok" | "invalid" | "backendError";

export interface PanelSummary {
  id: string;
  title: string;
  description?: string | null;
  icon?: string | null;
  /** Whether the panel ships a `server.ts`; the card shows a "backend" mark. */
  hasBackend: boolean;
  pinned: boolean;
  status: PanelState;
  error?: string | null;
  /** Epoch ms of the last open — the tie-breaker inside the unpinned group. */
  lastOpened?: number | null;
  /** Still being built by an agent; the page shows a "being made" state. */
  draft?: boolean;
}

export interface PanelsSnapshot {
  panels: PanelSummary[];
  serverRunning: boolean;
  runtime?: { kind: string; program: string; version: string } | null;
  error?: string | null;
}

export interface PanelsDoctor {
  root: string;
  runtimePath: string;
  interpreter: { kind: string; program: string; version: string } | null;
  error?: string | null;
  server: { url: string; port: number } | null;
  log: string;
}

export function listPanels(): Promise<PanelsSnapshot> {
  return invokeCommand<PanelsSnapshot>("panels_list");
}

/** The iframe URL for one panel, already carrying its session token. */
export function openPanel(id: string, theme: "dark" | "light"): Promise<string> {
  return invokeCommand<string>("panels_open", { id, theme });
}

export function setPanelPinned(id: string, pinned: boolean): Promise<void> {
  return invokeCommand<void>("panels_set_pinned", { id, pinned });
}

/** Move a card to `index` inside the pinned or unpinned group (flips pin on crossing). */
export function movePanel(id: string, pinned: boolean, index: number): Promise<void> {
  return invokeCommand<void>("panels_move", { id, pinned, index });
}

/** Edit a panel's display name and description in its `panel.json`. */
export function updatePanelMeta(id: string, title: string, description: string | null): Promise<void> {
  return invokeCommand<void>("panels_update_meta", { id, title, description });
}

export interface PanelRemoveReport {
  id: string;
  directory: string;
  workspaceDeleted: boolean;
  conversationsDeleted: number;
  tasksDeleted: number;
}

/** Delete a panel thoroughly: directory + data, workspace, conversations, tasks. */
export function removePanel(id: string): Promise<PanelRemoveReport> {
  return invokeCommand<PanelRemoveReport>("panels_remove", { id });
}

export function restartPanels(): Promise<{ url: string; port: number }> {
  return invokeCommand<{ url: string; port: number }>("panels_restart");
}

/**
 * Start the panel host ahead of the first open. Best effort: a machine without
 * a runtime just gets the error when a panel is actually opened.
 */
export function warmPanels(): Promise<void> {
  return invokeCommand<void>("panels_warm").then(() => undefined, () => undefined);
}

export function panelDoctor(): Promise<PanelsDoctor> {
  return invokeCommand<PanelsDoctor>("panels_doctor");
}

/**
 * The workspace behind one panel: the panel directory as a Git repository and a
 * user workspace row keyed by its path. Creates either when missing.
 */
export function ensurePanelWorkspace(id: string): Promise<StoredWorkspace> {
  return invokeCommand<StoredWorkspace>("panels_ensure_workspace", { id });
}

export interface PanelThreadContext {
  threadId: string;
  /** Display rows in the agent session, when one exists. */
  entries: number | null;
  tooLong: boolean;
}

/**
 * How full a panel conversation's context is — the frame reuses the thread
 * unless `tooLong` asks for a fresh conversation in the same workspace.
 */
export function panelThreadContext(threadId: string): Promise<PanelThreadContext> {
  return invokeCommand<PanelThreadContext>("panels_thread_context", { threadId });
}

/** What enabling panels has put on disk, without starting the service. */
export interface PanelsSetupStatus {
  enabled: boolean;
  runtime?: { kind: string; program: string; version: string } | null;
  runtimeError?: string | null;
  skillInstalled: boolean;
  panels: number;
  defaultsInstalled: string[];
}

export function panelsSetupStatus(enabled: boolean): Promise<PanelsSetupStatus> {
  return invokeCommand<PanelsSetupStatus>("panels_setup_status", { enabled });
}

/**
 * Apply the panels switch on disk: enabling installs the skill and the starter
 * panels, disabling stops the service and removes the skill.
 */
export function applyPanelsEnabled(enabled: boolean): Promise<PanelsSetupStatus> {
  return invokeCommand<PanelsSetupStatus>("panels_apply_enabled", { enabled });
}

/**
 * The supervisor already returns cards in the saved order (pinned first, then
 * the dragged order). Keep that order and only repair a snapshot whose pinned
 * flag disagrees with its position — sorting again here would erase a drag.
 */
export function orderPanels(panels: PanelSummary[]): PanelSummary[] {
  return [...panels.filter(panel => panel.pinned), ...panels.filter(panel => !panel.pinned)];
}

export function matchPanels(panels: PanelSummary[], query: string): PanelSummary[] {
  const needle = query.trim().toLowerCase();
  if (!needle)
    return panels;
  return panels.filter(panel =>
    [panel.id, panel.title, panel.description ?? ""].some(field => field.toLowerCase().includes(needle)),
  );
}
