import { invokeCommand } from "../tauri/invoke";

/** Request payload for the `recycle_renderer` Tauri command. */
export interface RendererRecycleRequest {
  fromThreadId: string;
  toThreadId: string;
  fromOlderPages: number;
  idle: boolean;
}

export type RendererRecycleStatus = "recycled" | "skipped" | "failed";

/** Result the main process reports (diagnostics only; never shown in the UI). */
export interface RendererRecycleOutcome {
  status: RendererRecycleStatus;
  reason: string | null;
  oldPid: number | null;
  newPid: number | null;
  fallbackReload: boolean;
  recovered: boolean;
  elapsedMs: number;
}

/**
 * Ask the macOS main process to replace this app's WebContent process. The
 * main process re-validates platform, switch, paging threshold, idle, cooldown
 * and the in-flight guard before signalling anything.
 */
export async function requestRendererRecycle(
  input: RendererRecycleRequest,
): Promise<RendererRecycleOutcome> {
  return invokeCommand<RendererRecycleOutcome>("recycle_renderer", { input });
}
