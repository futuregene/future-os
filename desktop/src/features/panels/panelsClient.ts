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

export function restartPanels(): Promise<{ url: string; port: number }> {
  return invokeCommand<{ url: string; port: number }>("panels_restart");
}

export function panelDoctor(): Promise<PanelsDoctor> {
  return invokeCommand<PanelsDoctor>("panels_doctor");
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
 * Pinned first (newest pin first), then by most recently opened, then by title.
 * The backend returns the filesystem's order; this is the order a reader
 * expects and it must be stable across a re-scan.
 */
export function orderPanels(panels: PanelSummary[]): PanelSummary[] {
  return [...panels].sort((a, b) => {
    if (a.pinned !== b.pinned)
      return a.pinned ? -1 : 1;
    const opened = (b.lastOpened ?? 0) - (a.lastOpened ?? 0);
    if (opened !== 0)
      return opened;
    return a.title.localeCompare(b.title);
  });
}

export function matchPanels(panels: PanelSummary[], query: string): PanelSummary[] {
  const needle = query.trim().toLowerCase();
  if (!needle)
    return panels;
  return panels.filter(panel =>
    [panel.id, panel.title, panel.description ?? ""].some(field => field.toLowerCase().includes(needle)),
  );
}
