export {
  PairingCode,
  RemoteSession,
  RemoteWorkspace,
  PresenceSession,
  CatalogDeltaPacket,
  CatalogWorkspace,
  SnapshotVersion,
  SessionActivity,
  CatalogRevisions,
  Presence,
  RemoteSkill,
  DesktopSettings,
  RemoteBuiltinProvider,
  RemoteProviderModel,
  RemoteCustomProvider,
  CUSTOM_PROVIDER_APIS,
  ProvidersView,
  CustomProviderUpsert,
  BuiltinProviderUpdate,
  ThinkingLevelProbeInput,
  ThinkingLevelProbeOutcome,
  InstalledSkill,
  AvailableSkill,
  RemoteModel,
  modelReference,
  modelProviderFromReference,
  modelIdFromReference,
  resolveModelReference,
  modelLabelForReference,
  modelThinkingLevels,
  defaultThinkingLevelForModel,
  resolveModelThinkingLevel,
  isModelPickerVisible,
  localizedModelDescription,
  THINKING_LEVELS,
  DEFAULT_THINKING_LEVEL,
  RemoteSessionUsage,
  RemoteSessionState,
  ThinkingLevel,
  HistoryMessage,
  HistoryAttachment,
  SessionFileEntry,
  SessionFileListing,
  GitGraphRow,
  GitGraphListing,
  GitRepoProbe,
  GitCommitDetail,
  GitCommitRefs,
  DownloadInfo,
  HistoryEntry,
  StreamEvent,
  ApprovalPayload,
  RpcResponse,
  SessionsData,
  ModelsData,
  WorkspacesData,
  HistoryData,
  EntriesData,
  PromptAck,
  RemoteCommand,
} from "@future-os/remote-protocol";

export type ConnectionPhase =
  | "booting"
  /** Desktop explicitly ended the remote session; wait for a user retry. */
  | "stopped"
  | "unpaired"
  | "claiming"
  | "connecting"
  | "ready"
  | "reconnecting"
  | "refreshing"
  | "failed"
  | "revoked";

/**
 * A desktop this phone has paired with. Selecting one drives the connection;
 * the optional name is a local label only (see `storage.renameDesktop`).
 */
export interface PairedDesktop {
  desktopId: string;
  pairId: string;
  /** Absent until the user renames the desktop; the id is shown instead. */
  name?: string;
  /**
   * A glyph id from the fixed set (`src/remote/peerIcons.ts` here,
   * `desktop/src/features/remote-peer/peerIcons.ts` there — the same ids),
   * chosen by the user. Stored as the id rather than the glyph so the set can
   * be restyled or translated later without rewriting saved labels — and so an
   * unknown value renders the default instead of arbitrary stored text.
   */
  icon?: string;
}

export type { RemoteCredentials, TimelineItem, TimelineSegment, TimelineToolRow } from "@future-os/remote-client/types";

/**
 * A conversation the composer's draft refers to. The draft carries it as a
 * compact token (`#title`) and the message it sends carries the link
 * `[title](futureos://session/<id>)` — the id is the payload.
 */
export interface SessionReferenceTarget {
  sessionId: string;
  title: string;
}

/**
 * The references a draft holds, keyed by the token that stands in for each one.
 * Kept with the draft (see `draftStorage`) because the token alone does not
 * carry the id: losing the map would turn a reference back into plain text.
 */
export type SessionReferenceMap = Record<string, SessionReferenceTarget>;

/**
 * Terminal result of a context compaction, correlated by operation id.
 *
 * The Agent accepts a manual compaction asynchronously: the request returns an
 * operation id before the summary runs, and the outcome arrives later on the
 * session event stream. `timeout` means no terminal event was observed in time
 * — never that the operation failed.
 */
export type CompactionOutcome =
  | { status: "committed" }
  | { status: "failed"; error?: string }
  | { status: "unchanged"; alreadyCompacted: boolean; reused: boolean }
  /** No terminal event reached this client, but the session stopped compacting. */
  | { status: "unobserved" }
  | { status: "cancelled" }
  | { status: "timeout" };

export interface MobileAttachment {
  localUri: string;
  /** Original user-facing name; remains unchanged after JPEG conversion. */
  name: string;
  /** On-wire/on-disk name when converted bytes need a different extension. */
  transferName?: string;
  mimeType: string;
  kind: "image" | "file";
  /** Quota accounting always uses the original, pre-compression byte size. */
  originalSize: number;
  transferSize: number;
  /** True when localUri is an app-cache derivative that we own and may delete. */
  temporary?: boolean;
  mobilePreviewUnsupported?: boolean;
  uploadId?: string;
  contentHash?: string;
}

/** Server-owned Persistent Mode task, as answered by `get_persistent`. */
export interface PersistentTask {
  id: string;
  revision: number;
  generation: number;
  phase: "active" | "waiting" | "paused" | "done" | "stopped";
  enabled: boolean;
  objective: string;
  clarification?: string;
  progress?: string;
  rounds: number;
  spentMicros: number;
  reservedMicros?: number;
  softLimitWarned?: boolean;
  wakeAtMs?: number;
  pauseReason?: string;
  limits: { maxRounds: number; maxDurationMs: number; maxCreditsMicros?: number | null; softCreditLimitMicros?: number | null };
  finishSummary?: string;
}
export interface PersistentSnapshot {
  enabled: boolean;
  task?: PersistentTask | null;
}

/** Per-conversation Computer Use opt-in, as answered by `get_session_computer_use`. */
export interface SessionComputerUseState {
  enabled: boolean;
  globalEnabled: boolean;
  effective: boolean;
  modelSupportsImages?: boolean;
}

export interface ComputerUsePrerequisite {
  id: string;
  ok: boolean;
  required: boolean;
  detail: string;
}

/** Global Computer Use switch, helper and OS permission status on the desktop. */
export interface ComputerUseStatus {
  enabled: boolean;
  platformSupported: boolean;
  permissionsRequired?: boolean;
  helperInstalled: boolean;
  helperPath: string;
  socketPath: string;
  running: boolean;
  permissions: { screenRecording: boolean; accessibility: boolean; secureInput?: boolean };
  helperVersion: string;
  frontmost?: { app?: string; title?: string } | null;
  error?: string | null;
  backend?: string | { name?: string; id?: string; kind?: string; platform?: string; route?: string } | null;
  capabilities?: Record<string, boolean | string | number | string[] | null | undefined> | string[] | null;
  features?: Record<string, boolean | string | number | string[] | null | undefined> | string[] | null;
  degradation?: string | string[] | { active?: boolean; degraded?: boolean; reason?: string; reasons?: string[]; detail?: string } | null;
  lastRequestMs?: number | null;
  prerequisites?: ComputerUsePrerequisite[];
}
