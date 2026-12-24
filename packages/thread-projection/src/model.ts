import type { ShellResult } from "./shellResult";

/**
 * Platform-agnostic thread display model: the typed surface both the desktop
 * and mobile renderers consume. Pure data — no DOM/RN/React dependencies.
 */

export type MessageRole = "user" | "assistant" | "system";

export type AgentActivityKind = "thinking" | "read" | "shell" | "edit" | "write" | "fusion";

export interface AgentActivityItem {
  id: string;
  kind: AgentActivityKind;
  /**
   * `interrupted` is a call that started and never reported back: the run ended
   * (or a later call did, which proves this one had stopped) without a result
   * for it. It is not `failed` — nothing said it failed — and it is certainly
   * not `completed`, which is what a result-less call used to claim.
   */
  status: "running" | "completed" | "failed" | "interrupted";
  target?: string;
  detail?: string;
  count?: number;
  additions?: number;
  deletions?: number;
  /**
   * The individual tool calls a collapsed summary row stands for (e.g. the 4
   * commands behind "Ran 4 commands"). Present only on grouped items; each child
   * is a leaf item carrying its own target/detail. Drives the row's inline
   * preview and its expandable sub-list.
   */
  children?: AgentActivityItem[];
  shellResult?: ShellResult;
  /**
   * The tool call's own identity and the run it belongs to. Set on both paths:
   * a persisted entry carries them already, and the live lane attaches them as
   * a call starts, because the lean feed omits a shell call's arguments on
   * either one. This is what lets the row fetch its command back when it is
   * opened (`get_tool_call_args`) and cache it.
   */
  toolCallId?: string;
  runId?: string;
}

/**
 * One ordered slice of an assistant reply. Text and tool activity are kept in
 * the chronological order the agent produced them (Claude-style inline tool
 * calls), instead of being flattened into "all text, then all tools".
 */
export type MessageSegment
  = | { kind: "text"; id: string; text: string }
    | { kind: "thinking"; id: string; text: string }
    | { kind: "activity"; id: string; item: AgentActivityItem }
    // A context-compaction marker (history summarized mid-run). `tokensBefore` is
    // the pre-compaction token count when the agent reported one (0/omitted for
    // the retry-path compaction, which carries no count).
    | {
        kind: "compaction";
        id: string;
        /**
         * The durable checkpoint this divider renders. One compaction reaches a
         * client twice — as a history row and, while its run is live, as part of
         * that run's streamed reply — under unrelated ids, so this is the only
         * identity the two copies share. Absent for a checkpoint the agent never
         * named (a running divider, a released journal).
         */
        checkpointId?: string;
        tokensBefore?: number;
        /**
         * The agent's **estimate** of the prompt input tokens the next turn
         * starts from once the summary replaces the covered history (the
         * checkpoint's `tokens_after`). Estimated, not provider-reported: it
         * sums the local per-message estimate of the kept history plus the
         * fixed system/tools overhead. Absent when no checkpoint was committed
         * (a running/failed divider, a released run journal).
         */
        tokensAfter?: number;
        /** Why the checkpoint was created; `manual` marks an explicit user action. */
        trigger?: string;
        status?: "running" | "completed" | "failed";
        error?: string;
      };

export interface MessageAttachment {
  name: string;
  /** Absolute path read by the agent on demand. */
  path: string;
  /** image | audio | video | file — media sends inline (when supported); files send as a path. */
  kind?: "image" | "audio" | "video" | "file" | null;
  /** Absolute path to a cached thumbnail (images only), rendered via convertFileSrc. */
  thumbnail?: string | null;
  /** Composer-owned temporary input that must be promoted before sending. */
  temporary?: boolean;
}

export interface StreamRetryState {
  attempt: number;
  maxRetries: number;
  delayMs: number;
}

/**
 * The client cannot read this run's events right now, so the reply on screen is
 * the last projection it managed to build — the text has not stopped because the
 * model stopped. Presentation only: it says "paused", never "failed", and it is
 * dropped as soon as a read succeeds.
 */
export interface PreviewSyncStall {
  /** Which stage of the preview gave up: reading the events, or projecting them. */
  stage: "read" | "projection";
  /** Raw diagnostic for the reader who opens the note (not localized copy). */
  reason: string;
  /** Consecutive failed attempts in this streak. */
  attempts: number;
  /** Epoch ms of the first failure in this streak. */
  since: number;
}

/**
 * Server-side fold summary carried by a first-paint history page: this reply is
 * represented by its final answer only, and the process rows in
 * `startOrdinal..endOrdinal` are fetched when the reader opens them.
 */
export interface HistoryFold {
  startOrdinal: number;
  endOrdinal: number;
  toolCalls: number;
  thinking: number;
  failed?: boolean;
  hasProcess?: boolean;
}

export interface AgentMessage {
  id: string;
  /** Canonical persisted Agent journal identity; never replaced by optimistic UI ids. */
  sourceEntryId?: string | null;
  runId?: string | null;
  /**
   * The run whose reply this is, while `runId` is deliberately withheld.
   *
   * A reload during a run finds the agent's mid-run assistant snapshot already
   * on disk, stamped with the run it belongs to. `applyRunMetadata` strips that
   * stamp so the live-bubble guards (which read `runId` as "this run settled")
   * keep drawing the growing reply — but the identity is still needed elsewhere:
   * a prompt is placed above the reply that answers it by matching run ids, and
   * without one a queued prompt landed *below* its own answer (reported: reply
   * bubble above the question, and the wrong order survived a thread switch
   * because the warm snapshot kept it). So the stamp moves here instead of being
   * dropped, and is cleared when the run settles and `runId` is restored.
   */
  inFlightRunId?: string | null;
  role: MessageRole;
  /**
   * i18n key (in the `agent` namespace) for the author, e.g. `author.you`. It is
   * resolved at render time so the author label follows the active language even
   * for messages already in state — never pre-resolve it in the logic layer.
   */
  authorKey: string;
  content: string;
  status?: "complete" | "streaming" | "failed";
  createdAt: string;
  activityItems?: AgentActivityItem[];
  /**
   * Ordered text/activity slices for inline rendering. Falls back to
   * content + activityItems when absent (optimistic, error, legacy data).
   */
  segments?: MessageSegment[];
  attachments?: MessageAttachment[];
  /**
   * Model id of the run that produced this assistant reply (resolved to a
   * display label at render time).
   */
  modelId?: string | null;
  /** Epoch ms anchor for the live elapsed timer while streaming. */
  runStartedAt?: number | null;
  /**
   * The Persistent Mode round this prompt opened automatically. Set on the
   * user-role entry that carries an automatic continuation; renderers draw it
   * as an "Auto-continued · round N" divider instead of a bubble the reader
   * wrote.
   */
  persistentAutoRound?: number;
  /** Final model run duration (ms), set once the run settles. */
  durationMs?: number | null;
  /** Tokens this reply generated (summed completion tokens across the run). */
  outputTokens?: number | null;
  /** Reported subset of outputTokens; not an additional billable count. */
  reasoningTokens?: number | null;
  /**
   * Prompt (input) tokens of the run (provider-billed side). Present once the
   * run settles and the session journal carries usage; absent on legacy
   * sessions, where the footer falls back to output-only display.
   */
  inputTokens?: number | null;
  /** Cache-read tokens of the run (discounted subset of inputTokens). */
  cacheReadTokens?: number | null;
  cacheWriteTokens?: number | null;
  /** Folded first-paint reply: process is lazy-loaded from this ordinal range. */
  historyFold?: HistoryFold;
  /** The reply was interrupted by the user (its run was cancelled mid-stream). */
  stopped?: boolean;
  /**
   * User-facing explanation shown after a partial/stopped reply. Kept separate
   * from `content`/`segments` so a terminal failure cannot be hidden when the
   * reply already has streamed text, reasoning, or tool activity.
   */
  terminationNotice?: string;
  /** Short failure state rendered in the status divider above the guidance. */
  terminationTitle?: string;
  /** Raw terminal run diagnostic, separate from localized presentation copy. */
  runError?: string;
  /**
   * The stream ended before the model finished (`agent_end` reason
   * "incomplete"): the text is a truncated prefix, not a finished answer, and
   * must not render as a clean completion.
   */
  truncated?: boolean;
  /**
   * The model is mid-reasoning with nothing visible yet. Drives the footer
   * "thinking…" hint while streaming, until inline reasoning is available.
   */
  thinkingActive?: boolean;
  /** Transient upstream reconnect state, never assistant content. */
  reconnecting?: StreamRetryState;
  /**
   * The live preview has been unable to read this run's events for long enough
   * that the reply on screen is no longer growing. Set only while streaming and
   * cleared by the first successful read (see `PREVIEW_STALL_AFTER_MS`).
   */
  previewStalled?: PreviewSyncStall;
}
