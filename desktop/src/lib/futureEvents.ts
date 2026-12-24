/**
 * Typed application event bus. A thin wrapper over `window` CustomEvents so the
 * event names and payloads are checked at the call sites (emit and subscribe)
 * instead of being stringly-typed. The transport is unchanged — these are still
 * DOM CustomEvents on `window` — so cross-component, no-prop-drilling signaling
 * works exactly as before.
 */
export interface FutureEventMap {
  "inspect-run": { runId: string };
  /** Open the Runs panel and select a specific tool call by id. */
  "inspect-tool": { runId: string; toolId: string };
  /** A Fusion read stays bound to its original local or remote parent run. */
  "inspect-fusion": {
    runId: string;
    toolCallId: string;
    status?: string;
    resolveTarget?: (input: { runId: string; toolCallId: string; stepId?: string; offset?: number; fusion?: boolean }) => Promise<string | null>;
  };
  "inspect-artifact": { artifactId: string };
  "open-review": { reviewId: string };
  "review-updated": { threadId: string };
  "recover-run": {
    action: "continue" | "retry";
    runId: string;
    triggerMessageId?: string | null;
  };
  "toast": { message: string; tone?: "error" | "info" };
  // Attach a workspace file to the composer as an `@`-mention pill. `path` is
  // workspace-relative (the form the mention pill stores); emitted by the file
  // tree, consumed by the active thread's Composer.
  "attach-file-to-context": { path: string; name: string };
  /**
   * Emitted when the agent completes a write/edit/shell tool — the file tree
   * should re-read so newly created or modified files appear.
   */
  "file-tree-refresh": void;
  /**
   * Emitted when installed skills change out-of-band (e.g. the silent
   * auto-upgrade) — an open Skills view should reload its lists.
   */
  "skills-changed": void;
  /**
   * Emitted when the FutureOS account login state changes (device login
   * authorized, sign-out, or the `future` builtin key edited by hand) — the
   * app-wide login gate reloads so the forced-login overlay appears / clears.
   */
  "future-auth-changed": void;
  /** Agent-confirmed provider/auth commit, shared by every local UI surface. */
  "providers-changed": {
    revision: number;
    providerId: string;
    operation: string;
    authChanged: boolean;
    modelsChanged: boolean;
  };
  /** Show the onboarding gate (e.g. when the user clicks "Connect" in Settings). */
  "show-onboarding": void;
  /**
   * The skill-guide banner was dismissed — the left rail pulses the Skills
   * entry so the "reopen from the Skills page" hint points somewhere findable.
   */
  "skill-guide-dismissed": void;
  /** Emitted when a conversation finishes (agent_end stream event). */
  "agent_end": void;
  /**
   * An archive/restore/delete changed what the archived view lists. The rail's
   * archived streams re-read when they are (or become) loaded; a mutation from
   * anywhere in the shell can therefore invalidate them without the shell owning
   * their state.
   */
  "archive-changed": void;
  /**
   * Put the caret back in the active thread's composer. Emitted when the
   * terminal panel collapses (shortcut or its ✕): the panel is gone from the
   * layout, so focus left on a hidden terminal would swallow the next
   * keystrokes. The Composer ignores this while it cannot hold a caret.
   */
  "focus-composer": void;
  /** The local # picker needs the recent page even if the rail is in tree view. */
  "session-mentions-requested": void;
  /**
   * The onboarding init flow finished syncing the Future model catalog into the
   * agent — `useAgentConnection` should refresh immediately so the composer has
   * models the instant the gate closes (no "no models configured" banner flash).
   */
  "future-models-synced": void;
}

type FutureEventName = keyof FutureEventMap;

function channel(type: FutureEventName): string {
  return `futureos:${type}`;
}

export function emitFutureEvent<K extends FutureEventName>(type: K, detail: FutureEventMap[K]): void {
  window.dispatchEvent(new CustomEvent(channel(type), { detail }));
}

/**
 * Subscribe to a typed event. Returns an unsubscribe function suitable for
 * returning directly from a `useEffect`.
 */
export function onFutureEvent<K extends FutureEventName>(
  type: K,
  handler: (detail: FutureEventMap[K]) => void,
): () => void {
  const listener = (event: Event) => {
    handler((event as CustomEvent<FutureEventMap[K]>).detail);
  };
  window.addEventListener(channel(type), listener);
  return () => {
    window.removeEventListener(channel(type), listener);
  };
}
