import { useEffect } from "react";
import { invokeCommand } from "../integrations/tauri/invoke";

/** Fixed module names accepted by the host telemetry store. */
export type TelemetryModule
  = | "chat"
    | "terminal"
    | "git_review"
    | "skills"
    | "tasks"
    | "apps"
    | "remote"
    | "files";

/** Record one module use. Always best-effort; never blocks the UI. */
export function noteModule(module: TelemetryModule): void {
  void invokeCommand("telemetry_note_module", { module }).catch(() => {});
}

/** Count one user-sent message (best-effort). */
export function reportUserMessage(): void {
  void invokeCommand("telemetry_user_message").catch(() => {});
}

export function reportUpgradePromptShown(): void {
  void invokeCommand("telemetry_upgrade_prompt_shown").catch(() => {});
}

export function reportUpgradePromptClicked(): void {
  void invokeCommand("telemetry_upgrade_prompt_clicked").catch(() => {});
}

export function reportUpgradeTarget(target: "recharge" | "plan"): void {
  void invokeCommand("telemetry_upgrade_target", { target }).catch(() => {});
}

/**
 * Mark the current 10-second activity bucket while the app is focused, visible
 * and has seen user input in the last five minutes. The host deduplicates
 * buckets, so overlapping calls are harmless.
 */
export function useTelemetryActivity(): void {
  useEffect(() => {
    const idleCutoffMs = 5 * 60 * 1000;
    let lastInputAt = Date.now();
    const markInput = () => {
      lastInputAt = Date.now();
    };
    const events: Array<keyof WindowEventMap> = ["pointerdown", "pointermove", "keydown", "wheel", "touchstart", "focus"];
    for (const event of events)
      window.addEventListener(event, markInput, { passive: true });

    const tick = () => {
      if (document.visibilityState !== "visible" || !document.hasFocus())
        return;
      if (Date.now() - lastInputAt > idleCutoffMs)
        return;
      void invokeCommand("telemetry_activity").catch(() => {});
    };
    tick();
    const timer = window.setInterval(tick, 10_000);
    return () => {
      window.clearInterval(timer);
      for (const event of events)
        window.removeEventListener(event, markInput);
    };
  }, []);
}

/**
 * Report uncaught webview errors and unhandled promise rejections to the host
 * crash queue. Message and stack are truncated/sanitized host-side.
 */
export function installWebviewErrorReporting(): () => void {
  const onError = (event: ErrorEvent) => {
    const message = event.message || (event.error instanceof Error ? event.error.message : String(event.error ?? "error"));
    const stack = event.error instanceof Error ? event.error.stack : undefined;
    void invokeCommand("telemetry_webview_error", {
      source: "webview",
      message,
      stack: stack ?? null,
    }).catch(() => {});
  };
  const onRejection = (event: PromiseRejectionEvent) => {
    const reason = event.reason;
    const message = reason instanceof Error
      ? reason.message
      : typeof reason === "string"
        ? reason
        : "unhandledrejection";
    const stack = reason instanceof Error ? reason.stack : undefined;
    void invokeCommand("telemetry_webview_error", {
      source: "webview",
      message,
      stack: stack ?? null,
    }).catch(() => {});
  };
  window.addEventListener("error", onError);
  window.addEventListener("unhandledrejection", onRejection);
  return () => {
    window.removeEventListener("error", onError);
    window.removeEventListener("unhandledrejection", onRejection);
  };
}
