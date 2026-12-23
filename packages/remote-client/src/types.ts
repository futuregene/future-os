// Client-owned credentials and projection data; wire DTOs come from Protocol.
import type { HistoryAttachment, ApprovalPayload, RpcResponse } from "@future-os/remote-protocol";
import type { HistoryFold, ShellResult } from "@future-os/thread-projection";
export * from "@future-os/remote-protocol";

/**
 * A command reply as this client hands it out: the wire response, plus the bytes
 * a negotiated page carried *outside* its JSON.
 *
 * `chunkBytes` is local and never on the wire (see `remoteJson.ts`, which
 * attaches it non-enumerably). It exists because the two carriers put the same
 * `readChunk` address in `data` and differ only in where the chunk's bytes are;
 * a caller that only looks at `data` — every caller except the pager — never
 * sees it.
 */
export interface ClientRpcResponse<T = unknown> extends RpcResponse<T> {
  chunkBytes?: Uint8Array;
}

export interface RemoteCredentials {
  /** JSON-encoded v2 identity bundle, stored only in the OS credential store. */
  secureBundle?: string;
  pairId: string;
  deviceId: string;
  seed: string;
  userJwt: string;
  refreshToken: string;
  natsWsUrl: string;
  tokenUrl: string;
  expectedDesktopId: string;
  expectedDesktopPublicKey: string;
}

/**
 * A tool activity row — mirrors the shared `AgentActivityItem` status surface.
 * `complete` is kept for the legacy flat-tool-row path; `status` is the
 * authoritative tool state (drives the failed style).
 */
export interface TimelineToolRow {
  name: string;
  complete: boolean;
  /** The call's display target (desktop parity): the shell command or
   *  file path, shown on the row and expandable on tap. */
  detail?: string;
  /** Authoritative tool state — "failed" renders a danger-styled row, and
   *  "interrupted" a call that never reported (it started and the run moved on). */
  status?: "running" | "completed" | "failed" | "interrupted";
  /** Present on a collapsed same-kind burst ("Edited 3 files") — the child
   *  calls the summary row stands for. */
  count?: number;
  children?: TimelineToolRow[];
  shellResult?: ShellResult;
  /** The call's identity and run, on rows projected from persisted entries.
   *  A lean history page omits a shell call's arguments, so a row with no
   *  target fetches its command back by this identity when opened. */
  toolCallId?: string;
  runId?: string;
}

/**
 * One ordered slice of an assistant reply bubble (shared `MessageSegment`
 * parity). Text/tool/thinking/compaction are kept in the chronological order
 * the agent produced them instead of being flattened. `id` is the stable
 * shared-projection segment id — React keys must use it, never `kind` (an
 * interleaved reply has many same-kind segments).
 */
export type TimelineSegment =
  | { id: string; kind: "text"; text: string }
  | { id: string; kind: "thinking"; text: string }
  | { id: string; kind: "tool"; tool: TimelineToolRow }
  | {
      id: string;
      kind: "compaction";
      /** Durable checkpoint this divider renders — see the shared model. */
      checkpointId?: string;
      tokensBefore?: number;
      /**
       * The agent's estimate of the prompt input tokens the next turn starts
       * from once the summary replaces the covered history (shared model's
       * `tokensAfter`). Absent when the agent reported no committed checkpoint.
       */
      tokensAfter?: number;
      trigger?: string;
      /** `interrupted` is a manual compaction this client never saw finish —
       * the session stopped compacting without a terminal frame (see
       * `settleInterruptedStandaloneCompactions`). */
      status?: "running" | "completed" | "failed" | "interrupted";
      error?: string;
    };

export type TimelineItem =
  | {
      id: string;
      kind: "message";
      role: "user" | "assistant";
      text: string;
      runId?: string;
      /**
       * The canonical persisted Agent entry this user bubble came from. Forking
       * points at this identity (never rendered text), and an optimistic bubble
       * that has no entry yet simply has none.
       */
      sourceEntryId?: string;
      /**
       * When the human wrote this prompt, ISO — the persisted entry's own
       * creation time, or the moment this client handed a prompt to a desktop
       * that has not made it durable yet. Set on user bubbles only: a reply's
       * clock is its run (`startedAt` / `durationMs`), so an assistant row
       * carries none. Absent on a projection with no durable record (the model
       * context view), and the row then draws no timestamp at all.
       */
      createdAt?: string;
      /**
       * Persistent Mode round this prompt opened automatically. The row is a
       * user-role entry (the model sees a real prompt) but the reader never
       * wrote it: renderers draw an "Auto-continued · round N" divider instead
       * of a user bubble.
       */
      persistentAutoRound?: number;
      // Live "in-flight" flag for assistant replies, mirroring the desktop app's
      // per-message `status === "streaming"`. While true the footer shows the
      // generating indicator instead of the copy button. Driven by agent_start /
      // text_chunk (set) and agent_end (cleared), so it survives a resync that
      // rebuilds the timeline from history (which carries no run indicator).
      streaming?: boolean;
      // Epoch-ms run-start anchor for the live elapsed timer. Comes from the
      // agent's `started_at_ms` when the event carries it (replay-safe), else
      // the local receipt time. Settled replies show the agent_end duration_ms
      // instead — receipt-time durations understate late-joined runs.
      startedAt?: number;
      durationMs?: number;
      /** Output tokens for the reply (real provider usage). */
      outputTokens?: number;
      /** Prompt (input) tokens of the run (billed side); absent on legacy. */
      inputTokens?: number;
      /** Cache-read tokens of the run (informational subset of input). */
      cacheReadTokens?: number;
      cacheWriteTokens?: number;
      reasoningTokens?: number;
      attachments?: HistoryAttachment[];
      /**
       * Ordered inline slices of an assistant reply — thinking/tool rows and
       * compaction markers render *inside* the bubble in stream order (desktop
       * parity), instead of the old merged-bubble-with-rows-above layout. Falls
       * back to `text` when absent (optimistic, legacy, plain history).
       */
      segments?: TimelineSegment[];
      /** The owning run failed. A handled tool error alone is not recoverable. */
      failed?: boolean;
      /** Raw agent error of a failed run — classified into the independent
       *  status note rendered after any partial assistant content. */
      error?: string;
      /** The user cancelled this run (agent_end state "cancelled"). */
      stopped?: boolean;
      /** The stream ended before the model finished (agent_end reason
       *  "incomplete") — the text is a truncated prefix, not a clean answer. */
      truncated?: boolean;
      /** Folded first-paint reply: process lazy-loaded from this ordinal range. */
      historyFold?: HistoryFold;
    }
  | {
      id: string;
      kind: "approval";
      payload: ApprovalPayload;
      decision?: "approved" | "rejected" | "cancelled";
      runId?: string;
    }
  | {
      id: string;
      kind: "notice";
      tone: "neutral" | "danger" | "warning";
      text: string;
      runId?: string;
    };
