export interface PairingCode {
  v: 2;
  nonce: string;
  claim_url: string;
  exp: number;
  /**
   * Present when the invitation was minted by a self-hosted relay instead of
   * the Future platform: the origin the claim endpoint belongs to. The payload
   * keeps `v: 2` because its *shape* did not change; the invitation URL says
   * `v=3`, which is what a v2-only client refuses.
   */
  relay?: string;
}


export interface RemoteSession {
  sessionId: string;
  threadId: string;
  title: string;
  mode?: "chat" | "workspace";
  workspaceId?: string;
  /** Agent lineage, omitted by older desktops. */
  parentSessionId?: string | null;
  /** Pinned to the top of the session list (desktop `threads.pinned`). */
  pinned?: boolean;
  /**
   * Shelved: the conversation (or the workspace holding it) is archived, so the
   * desktop's own lists hide it.
   *
   * Optional by contract: a desktop older than the field omits it, and a client
   * that does not read it lists the conversation as active — which is what such
   * a desktop still did. The desktop's archived rows stay in the catalogue
   * (rather than being filtered out) so a phone can show them in an archived
   * view without a second round trip.
   */
  archived?: boolean;
  streaming: boolean;
  status?: string;
  /**
   * This conversation's last finished reply closed with a choice card, so the
   * conversation is waiting on the reader's answer.
   *
   * Optional by contract: a desktop older than the field omits it, and a client
   * that does not read it draws no mark — which is what it did before. The mark
   * belongs to the run, so a follow-up turn clears it without any second write.
   */
  offersChoice?: boolean;
  /**
   * The name of the workspace this conversation sits in, as its own machine
   * calls it. Sent per session row (a client grouping a merged list needs the
   * name for its heading), omitted by a desktop older than the field.
   */
  workspaceName?: string | null;
  /** Whether that workspace is pinned *on its own machine*. */
  workspacePinned?: boolean | null;
  /** When that workspace itself was last touched on its own machine. */
  workspaceOrderedAt?: number | null;
  /**
   * Last activity (unix millis), from the desktop's own
   * `COALESCE(last_message_at, updated_at, created_at)`. Absent on a desktop
   * older than the field, in which case the session sorts below dated ones
   * rather than pretending to be current.
   */
  lastMessageAt?: number | null;
  /**
   * When the conversation was started (unix millis), from `threads.created_at`.
   *
   * A run rewrites `lastMessageAt` about once a second while it streams, so a
   * client that ranks the *running* conversations by that reshuffles the list
   * under the reader's thumb; the creation time does not move. Absent on a
   * desktop older than the field, and the client falls back to recency there.
   */
  createdAt?: number | null;
}

export interface RemoteWorkspace {
  id: string;
  name: string;
  path: string;
  description?: string;
  /** Pinned to the top of the workspace list (desktop `workspaces.pinned`). */
  pinned?: boolean;
  /**
   * Shelved: the workspace is archived, so the desktop hides it and every
   * conversation inside it. Optional by contract, like `RemoteSession.archived`.
   */
  archived?: boolean;
}

export interface PresenceSession {
  sessionId: string;
  threadId: string;
  title: string;
  mode?: "chat" | "workspace";
  workspaceId?: string;
  parentSessionId?: string | null;
  /** Desktop `threads.pinned` — hoisted to the top of the session list. */
  pinned?: boolean;
  /**
   * Shelved, exactly as `RemoteSession.archived` reads: the conversation itself,
   * or the workspace holding it.
   *
   * A delta packet's row is the same row a snapshot carries, minus the workspace
   * fields the packet's dictionary holds instead — the archived marker stays on
   * it, because the dictionary's workspaces do not carry one. Omitting it here
   * would tell a reader this lane never reports a shelf, which is what left the
   * archived view's rows looking active to anyone who trusted the type.
   */
  archived?: boolean;
  streaming: boolean;
  status?: string;
  /** Same wire field as `RemoteSession.offersChoice`: waiting on a card's answer. */
  offersChoice?: boolean;
  /** The workspace's own name, pin and place, as the host reports them per row. */
  workspaceName?: string | null;
  workspacePinned?: boolean | null;
  workspaceOrderedAt?: number | null;
  /** Same wire field as `RemoteSession.createdAt`: when the conversation began. */
  createdAt?: number | null;
}

/** One workspace, as a delta packet's dictionary carries it. */
export interface CatalogWorkspace {
  id: string;
  name?: string | null;
  pinned?: boolean | null;
  /** When the workspace itself was last touched, in the host's own clock. */
  orderedAt?: number | null;
}

/**
 * One `state.sessions` packet, for a client that declared `catalog_delta_v1`.
 *
 * `full` says whether `rows` is the whole catalogue or only the part that
 * changed. A reader must not infer a deletion from a row's absence — removals
 * are always named in `removed`, which is what makes a delta safe to apply. The
 * workspace dictionary rides here as well (on a full packet, or whenever it
 * moved) because a row in this lane carries only its `workspaceId`.
 */
export interface CatalogDeltaPacket {
  full: boolean;
  rows: PresenceSession[];
  removed: string[];
  workspaces?: CatalogWorkspace[];
  version?: SnapshotVersion;
  /** Windowed catalogue: the cursor for the next page, when the host sends a window. */
  nextCursor?: string | null;
  totalRoots?: number | null;
}

export interface SnapshotVersion {
  epoch: string;
  revision: number;
}

/**
 * One row of a catalog activity packet: the session, and the activity
 * timestamp it now has.
 *
 * A streaming run rewrites its conversation's activity timestamp about once a
 * second, and that value is the list's ordering key. Sending the whole session
 * list for it cost ~95 KB per second on a desktop with a few hundred
 * conversations; this packet carries only the rows that moved.
 */
export interface SessionActivity {
  sessionId: string;
  lastMessageAt: number;
}

/** Per-domain catalog revisions advertised on a presence heartbeat. */
export interface CatalogRevisions {
  epoch?: string;
  sessions?: number;
  workspaces?: number;
}

export interface Presence {
  catalogEpoch?: string;
  sessionsVersion?: SnapshotVersion;
  workspacesVersion?: SnapshotVersion;
  /**
   * Catalog revisions as of this heartbeat. A revision newer than the one this
   * client applied proves a pushed snapshot was lost (core NATS is
   * at-most-once), so the client pulls the catalogue itself. The desktop no
   * longer re-sends an unchanged snapshot on a timer, which is what makes an
   * idle directory cost only this packet.
   */
  catalogVersion?: CatalogRevisions;
  agentAvailable?: boolean;
  online: boolean;
  /** An intentional desktop disconnect; `online: false` is authoritative. */
  disconnected?: boolean;
  /** Why Desktop explicitly ended the remote session. */
  reason?: string;
  /** Immediate desktop-originated unpair notice; server revocation backs it up. */
  unpaired?: boolean;
  pairId: string;
  bridgeInstanceId: string;
  /**
   * Whether this device may drive the desktop right now.
   *
   * `standby` means another paired device holds it. Additive on the wire: a
   * desktop that predates this field sends nothing, and an absent value is read
   * as "in control" — that is what every older desktop meant by being connected.
   */
  control?: "active" | "standby";
  /**
   * Who holds the desktop, when it is not this device.
   *
   * This is what lets the phone ask "taking over disconnects <name>?" instead of
   * either stealing the machine silently or refusing without saying why. A
   * holder that never declared a name is described neutrally.
   */
  holder?: { pairId?: string | null; name?: string; kind?: string } | null;
  lastHeartbeatTs: number;
  sessions?: PresenceSession[];
  workspaces?: RemoteWorkspace[];
}


/** Installed skills discovered by the connected Agent (same catalogue as desktop). */
export interface RemoteSkill {
  name: string;
  description: string;
  nameZh?: string | null;
  descriptionZh?: string | null;
}

/** Authoritative desktop preferences. Never write these to phone storage. */
export interface DesktopSettings {
  autoUpgradeSkills: boolean;
  autoTitleFirstTurn: boolean;
  autoConnectRemote: boolean;
  hiddenModels: string[];
  /**
   * Platform models the user turned on beyond the recommended set
   * (`provider/id`). The picker lists a platform model when it is recommended
   * **or** listed here, and never when it is in `hiddenModels`. Absent on an
   * older desktop that predates the shortened picker; read it as empty.
   */
  enabledModels?: string[];
  /**
   * Models the signed-in account's plan pays for (bare ids, e.g. `future-free`).
   * Account state rather than a setting: the host answers it alongside the
   * snapshot so the phone's switches can read a plan model as on. Absent or
   * empty whenever no plan is active, which adds nothing and hides nothing.
   */
  entitledModels?: string[];
  /**
   * Offer a fitting skill before sending a message (PRD v1.6 §3). On by
   * default, so an older desktop that omits it must not read as "off".
   */
  skillRecommend?: boolean;
  /**
   * Draw `futureos-choice` cards (and teach the model the fence). Off by default,
   * so an absent value reads as "off" on the phone exactly as it does on the
   * desktop: the cards and their prompt section are one switch.
   */
  choiceCards?: boolean;
  /**
   * Clear a conversation's Shell output and run replay when it is archived.
   * On by default, so an older desktop that omits it must not read as "off".
   */
  archiveRunLogCleanup?: boolean;
  /**
   * The one-time notice that archiving clears run logs has been shown. Kept on
   * the desktop so the phone and the desktop tell the reader once between
   * them, not once each.
   */
  archiveRunLogNoticeSeen?: boolean;
  /** Archive conversations whose last meaningful activity is older than
   * `autoArchiveIdleDays`. Off by default: absent reads as "off". */
  autoArchiveEnabled?: boolean;
  /** Idle days before automatic archiving (1-365, 30 by default). */
  autoArchiveIdleDays?: number;
}

/**
 * A catalog provider on the desktop. `hasApiKey` is all the phone ever learns
 * about the credential: keys are write-only from here (set or cleared, never
 * read back).
 */
export interface RemoteBuiltinProvider {
  id: string;
  name: string;
  baseUrl: string;
  hasApiKey: boolean;
  modelCount: number;
  /** The catalog base URL is a placeholder; the user must supply their own. */
  requiresBaseUrl: boolean;
}

/** One model of a custom provider. Absent fields mean the desktop default. */
export interface RemoteProviderModel {
  id: string;
  name?: string;
  supportsImages?: boolean;
  supportsAudio?: boolean;
  supportsVideo?: boolean;
  /**
   * Kept for the wire (an older desktop still reads it) but it no longer gates
   * anything: the levels below decide whether the model has thinking controls.
   */
  reasoning?: boolean;
  /**
   * The thinking levels this model accepts, in display order — each entry a wire
   * value sent verbatim. `"default"` is implicit (an empty list means only
   * `default`) and is never stored here. Absent on an older host, which also
   * ignores it on an upsert.
   */
  thinkingLevels?: string[];
  contextWindow?: number;
  maxTokens?: number;
  /** Per-1M-token prices; 0 means unpriced (adds nothing to the amount). */
  inputCost?: number;
  outputCost?: number;
  cacheReadCost?: number;
  cacheWriteCost?: number;
}

export interface RemoteCustomProvider {
  id: string;
  name: string;
  api: string;
  baseUrl: string;
  /**
   * True when the agent skips TLS certificate verification for this provider's
   * endpoint — a self-hosted gateway on a self-signed certificate, or one no
   * platform CA knows, where TLS is wanted for encryption only. Absent means
   * verified (the default), so an older host that never sends it stays safe.
   */
  skipTlsVerify?: boolean;
  hasApiKey: boolean;
  models: RemoteProviderModel[];
}

/** API shapes a custom provider may speak (mirrors the desktop's choices). */
export const CUSTOM_PROVIDER_APIS = ["openai-completions", "openai-responses", "anthropic"] as const;

export interface ProvidersView {
  builtin: RemoteBuiltinProvider[];
  custom: RemoteCustomProvider[];
}

/** The write payload of one custom provider (mirrors UpsertCustomProviderInput). */
export interface CustomProviderUpsert {
  id: string;
  name: string;
  api: string;
  baseUrl: string;
  /**
   * Opt out of TLS certificate verification for this endpoint. Omitted keeps
   * whatever is stored (so a client without the control cannot silently switch
   * verification back on); `false` clears it.
   */
  skipTlsVerify?: boolean | null;
  /** Absent keeps the stored key; the desktop writes it only when non-empty. */
  apiKey?: string | null;
  models: RemoteProviderModel[];
  create: boolean;
}

/**
 * One atomic built-in provider write (mirrors UpdateBuiltinProviderInput):
 * `updateApiKey` decides whether `apiKey` is applied at all, and a null/empty
 * `apiKey` then clears the stored credential.
 */
export interface BuiltinProviderUpdate {
  id: string;
  baseUrl?: string;
  apiKey?: string | null;
  updateApiKey: boolean;
}

/**
 * One thinking-level probe against the provider a client is editing
 * (mirrors `agent_providers::ThinkingLevelProbeInput`).
 *
 * The payload is the form's live state, not stored config: nothing is saved
 * before a probe. `apiKey` absent/empty means "use the key the host already
 * stores for `providerId`", and `level` absent/empty is the calibration call,
 * which sends no thinking parameter at all.
 */
export interface ThinkingLevelProbeInput {
  api: string;
  baseUrl: string;
  apiKey?: string | null;
  providerId?: string;
  modelId: string;
  level?: string;
  /**
   * Probe over TLS without verifying the certificate, matching the editor's
   * `skipTlsVerify` switch. Absent means the agent falls back to the saved
   * provider's own setting, so a `provider/model` probe needs nothing here.
   */
  skipTlsVerify?: boolean | null;
}

/** One probe's verdict, as the editor renders it. */
export interface ThinkingLevelProbeOutcome {
  /** `default` for the calibration call, else the level that was tested. */
  level: string;
  /** True when the endpoint accepted the request carrying this level. */
  ok: boolean;
  /** The provider's own message when it did not. */
  error?: string;
}

export interface InstalledSkill extends RemoteSkill {
  id: string;
  version?: string | null;
}

export interface AvailableSkill {
  id: string;
  name: string;
  description: string;
  nameZh?: string;
  descriptionZh?: string;
  latestVersion?: string | null;
}

export interface RemoteModel {
  id: string;
  label?: string;
  provider?: string;
  isDefault?: boolean;
  /** Whether the model's input modality accepts images (agent catalogue). */
  supportsImages?: boolean;
  /** Whether the model accepts audio/video input (agent catalogue). */
  supportsAudio?: boolean;
  supportsVideo?: boolean;
  /**
   * The platform recommends this model, so the picker lists it without the user
   * turning it on. Absent on an older host, which read as "not recommended" —
   * the picker then falls back to what it can see rather than offering more.
   */
  recommended?: boolean;
  /**
   * Curated positioning blurb from the platform catalogue, in the account's two
   * shipped languages; absent for built-in and user-configured models.
   */
  description?: string;
  descriptionEn?: string;
  /**
   * The levels this model offers, in display order. The host sends the list
   * already resolved: always non-empty, always starting with `"default"`, and
   * every other entry is a wire value sent verbatim (`"off"` disables thinking
   * explicitly; `"max"` and arbitrary provider tokens are allowed).
   *
   * Absent on an older host: treat that model as offering the legacy
   * [`THINKING_LEVELS`] and starting at `"medium"` — never send the literal
   * `"default"` to a host that predates the field.
   */
  thinkingLevels?: string[] | null;
  /**
   * The level a conversation starts at on this model, already clamped to
   * `thinkingLevels` by the host. `"default"` for a current host; unset on an
   * older one.
   */
  defaultThinkingLevel?: string | null;
}

/**
 * The model's curated blurb in the active UI language, falling back to the
 * other variant when the preferred one is missing so a row is never left blank.
 * Trimmed; `null` when neither variant is present.
 */
export function localizedModelDescription(
  model: Pick<RemoteModel, "description" | "descriptionEn">,
  language: string | undefined,
): string | null {
  const preferred = language === "en" ? model.descriptionEn : model.description;
  const fallback = language === "en" ? model.description : model.descriptionEn;
  return preferred?.trim() || fallback?.trim() || null;
}

/**
 * Whether the picker lists this model.
 *
 * The host answers this same rule for a paired device
 * (`host/src/remote_host/business/settings.rs`), so the phone's model sheet can
 * render its list directly. The settings page is the place that shows every
 * model, including the ones this returns false for: it needs the rule to draw
 * each switch in the position the picker would honour.
 */
export function isModelPickerVisible(
  model: Pick<RemoteModel, "id" | "provider" | "recommended" | "isDefault">,
  visibility: {
    hiddenModels: string[];
    enabledModels?: string[];
    entitledModels?: string[];
  },
): boolean {
  const key = modelReference(model);
  if (visibility.hiddenModels.includes(key))
    return false;
  // A model the user connected themselves is theirs to see; the platform's
  // recommendation policy does not reach it.
  if (model.provider !== "future")
    return true;
  const entitled = visibility.entitledModels ?? [];
  return Boolean(model.isDefault)
    || Boolean(model.recommended)
    || (visibility.enabledModels ?? []).includes(key)
    // The platform sends bare ids (`future-free`); a qualified key is accepted
    // too, so a change on either side of that contract cannot hide a paid model.
    || entitled.includes(model.id)
    || entitled.includes(key);
}

/** Stable agent model identifier; model ids are only unique within a provider. */
export function modelReference(model: Pick<RemoteModel, "id" | "provider">): string {
  // Catalogue ids are raw provider-local ids, even when they contain '/' or
  // already begin with the provider's name (for example openrouter/auto).
  return model.provider ? `${model.provider}/${model.id}` : model.id;
}

export function modelProviderFromReference(modelReference: string): string | undefined {
  const separator = modelReference.indexOf("/");
  return separator > 0 ? modelReference.slice(0, separator) : undefined;
}

/**
 * The model's own id inside a reference: the reference minus its provider
 * segment.
 *
 * A reference is `provider/id`, so exactly one leading segment is the provider
 * and nothing more can be assumed from the string: `openrouter`'s model really
 * is called `openrouter/auto`, and its reference `openrouter/openrouter/auto`
 * must reduce to that id — not to `auto`. Deciding whether a second `provider/`
 * is a stray prefix needs the catalogue, which is
 * [`resolveModelReference`]'s job.
 *
 * `omlx/Qwen3.8-27B-oQ4e-mtp` → `Qwen3.8-27B-oQ4e-mtp`, `p/missing` → `missing`,
 * `gpt-5` → `gpt-5`.
 */
export function modelIdFromReference(modelReference: string): string {
  const trimmed = modelReference.trim();
  const separator = trimmed.indexOf("/");
  return separator > 0 ? trimmed.slice(separator + 1) : trimmed;
}

/**
 * The catalogue entry a stored reference names, if any.
 *
 * A reference is `provider/id` and the id is whatever the provider calls the
 * model, slashes and provider names included — so `openrouter/openrouter/auto`
 * is the *correct* reference for openrouter's `openrouter/auto`, while
 * `omlx/omlx/Qwen3.8-27B-oQ4e-mtp` is a client that prefixed an id already
 * beginning with its provider. The string alone cannot tell them apart; only
 * the catalogue can. So: an exact reference wins, then one leading provider
 * segment at a time is collapsed and the first level the catalogue recognizes
 * is taken, then a legacy bare id that exactly one provider owns.
 *
 * `undefined` means "this reference names no model the host offers" — the
 * caller decides what to show, rather than having a guess made for it.
 */
export function resolveModelReference<M extends Pick<RemoteModel, "id" | "provider">>(
  reference: string,
  models: readonly M[],
): M | undefined {
  const trimmed = reference.trim();
  if (!trimmed) return undefined;
  const exact = models.find(model => modelReference(model) === trimmed);
  if (exact) return exact;
  // Only a provider the catalogue actually has can be the repeated segment;
  // anything else is part of the model's own id and must not be eaten.
  let candidate = trimmed;
  for (;;) {
    const separator = candidate.indexOf("/");
    if (separator <= 0) break;
    const provider = candidate.slice(0, separator);
    if (!models.some(model => model.provider === provider)) break;
    candidate = candidate.slice(separator + 1);
    const collapsed = models.find(model => modelReference(model) === candidate);
    if (collapsed) return collapsed;
  }
  const legacy = models.filter(model => model.id === trimmed);
  return legacy.length === 1 ? legacy[0] : undefined;
}

/**
 * The name to put in a model chip for a stored reference.
 *
 * A model the catalogue knows is shown under its label (or its id); one it does
 * not — an unlisted model, or a catalogue the host could not answer with — shows
 * the reference's bare model id instead of the whole `provider/id` string, which
 * is what left a doubled `omlx/omlx/...` reference on screen verbatim.
 */
export function modelLabelForReference<M extends Pick<RemoteModel, "id" | "provider" | "label">>(
  reference: string,
  models: readonly M[],
): string {
  const model = resolveModelReference(reference, models);
  if (model) return model.label || model.id;
  return modelIdFromReference(reference);
}

/**
 * Session usage from get_state. Credits and API estimates are independent:
 * an omitted figure is unknown, while an explicit zero is meaningful.
 * Per-category CNY estimates are zero when no model rates are available.
 */
export interface RemoteSessionUsage {
  inputTokens: number;
  outputTokens: number;
  /** Provider-reported subset of outputTokens. Missing is not zero. */
  reasoningTokens?: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  /** @deprecated Mixed legacy total; neither a credit count nor a CNY amount. */
  costCny: number;
  /** Future credits reported by the provider. */
  providerCredits?: number;
  creditsPartial?: boolean;
  /** API cost estimated from model rates, in CNY. */
  estimatedCostCny?: number;
  estimatePartial?: boolean;
  /** Same API estimate as estimatedCostCny, expressed in USD by the host. */
  estimatedCostUsd?: number;
  /** Independent OpenCode session amount, not necessarily an actual charge. */
  openCodeCostUsd?: number;
  openCodePartial?: boolean;
  costInputCny: number;
  costOutputCny: number;
  costCacheReadCny: number;
  costCacheWriteCny: number;
}

export interface RemoteSessionState {
  isCompacting?: boolean;
  model?: string;
  thinkingLevel?: ThinkingLevel;
  /** Token usage + amount for the session; absent until the agent reports it. */
  usage?: RemoteSessionUsage | null;
  /** The session's active (in-flight) run, if any — the tail of its events
   *  can be backfilled from `get_events_since` to resync on open/reconnect. */
  activeRun?: { runId?: string } | null;
  /**
   * The run the session's journal records as never having ended, reported only
   * when no run is live (the agent crashed or restarted mid-run). It is the
   * host's answer to "this reply's log has no terminal, and nobody is working
   * on it" — the one thing that tells a dead run apart from one still being
   * written, which the log alone cannot say. An older host omits it.
   */
  interruptedRun?: { runId?: string } | null;
}

/** A level every client has a label for. The wire accepts any other token too. */
export type KnownThinkingLevel = "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";

/**
 * A model's thinking level as it travels the wire: the host declares the values
 * it accepts and the client sends one back verbatim, so this is deliberately an
 * open string rather than the known union.
 */
export type ThinkingLevel = string;

/** The implicit "send no thinking parameter" level, always available on a current host. */
export const DEFAULT_THINKING_LEVEL = "default";

/**
 * The vocabulary and starting level of a host that predates `thinkingLevels`.
 *
 * Only a fallback: a current host declares its own list (which always starts
 * with `"default"`), so this is what an older host's models offer and where its
 * conversations start. It is also the never-send rule: `"default"` is not in it.
 */
export const THINKING_LEVELS: readonly KnownThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "xhigh"];

/** Where an older host's conversations start (its model list has no `"default"`). */
export const LEGACY_DEFAULT_THINKING_LEVEL = "medium";

/**
 * The levels a model offers, in the host's display order.
 *
 * The host already resolved the list, so it is returned as-is — arbitrary wire
 * values (`"max"`, a provider-specific token) must reach the picker, not be
 * filtered down to a client-side vocabulary. Absent (or empty, which a current
 * host never sends) means an older host: the legacy six, unchanged behaviour.
 */
export function modelThinkingLevels(
  model: Pick<RemoteModel, "thinkingLevels"> | undefined,
): readonly ThinkingLevel[] {
  const declared = model?.thinkingLevels;
  return declared && declared.length > 0 ? declared : THINKING_LEVELS;
}

/**
 * The level a conversation starts at on `model` when none is chosen.
 *
 * A current host declares it (`defaultThinkingLevel`, `"default"` in practice).
 * An older host has no such list, so it keeps its legacy `"medium"` — sending
 * `"default"` there would be a value it never offered.
 */
export function defaultThinkingLevelForModel(
  model: Pick<RemoteModel, "thinkingLevels" | "defaultThinkingLevel"> | undefined,
): ThinkingLevel {
  const declared = model?.thinkingLevels;
  if (!declared || declared.length === 0)
    return LEGACY_DEFAULT_THINKING_LEVEL;
  const stated = model?.defaultThinkingLevel;
  if (stated && declared.includes(stated))
    return stated;
  return declared.includes(DEFAULT_THINKING_LEVEL) ? DEFAULT_THINKING_LEVEL : declared[0]!;
}

/**
 * The level to show for a conversation on `model`.
 *
 * A stored level the model no longer offers is not a level this conversation can
 * run at — the host clamps it — so it is replaced by the model's starting level
 * rather than displayed as the current effort. An unknown model keeps the caller's
 * own value (undefined): there is no list to resolve against yet.
 */
export function resolveModelThinkingLevel(
  level: string | null | undefined,
  model: Pick<RemoteModel, "thinkingLevels" | "defaultThinkingLevel"> | undefined,
): ThinkingLevel | undefined {
  if (!model)
    return undefined;
  if (level && modelThinkingLevels(model).includes(level))
    return level;
  return defaultThinkingLevelForModel(model);
}


export interface HistoryMessage {
  role: "user" | "assistant" | "tool" | string;
  blocks: import("@future-os/thread-projection").SessionEntry["blocks"];
  metadata?: Record<string, unknown> | null;
  runId?: string | null;
}

/** Attachment chip on a user entry — mirrors the desktop `meta.attachments`. */
export interface HistoryAttachment {
  path: string;
  name: string;
  kind?: "image" | "audio" | "video" | "file" | null;
  /** Local optimistic hint; durable desktop history enforces this server-side. */
  mobilePreviewUnsupported?: boolean;
}


export interface SessionFileEntry {
  name: string;
  path: string;
  isDir: boolean;
  size: number;
}

export interface SessionFileListing {
  rootPath: string;
  path: string;
  entries: SessionFileEntry[];
  hasMore?: boolean;
  nextCursor?: string | null;
}

/**
 * One row of the session workspace's Git history.
 *
 * `graph` is the lane gutter for this row: two characters per lane, spaces where
 * nothing is drawn, and every row of one listing the same length so the subjects
 * line up in one column. A lane `n` sits at character `2n`, and the character to
 * its right carries the connection toward the next lane — which is what lets the
 * phone colour a glyph by its column (`index / 2`) instead of parsing the
 * drawing.
 *
 * The vocabulary is the TUI Git panel's (`tui/src/workbench/git_panel.rs`): `o` a
 * commit that continues its line, `M` one that joins lines, `│ ─ ┐ ┘ ┤ ┬ ┴` the
 * connections, and a space where nothing is drawn.
 */
export interface GitGraphRow {
  /** The abbreviated id — the row's key, and what a tap asks the detail for. */
  short: string;
  /** `YYYY-MM-DD HH:MM`, minute precision and no zone. */
  when: string;
  /**
   * The *author's* name, as git prints it. Not the committer: a squash merge on
   * GitHub, a rebase or a cherry-pick all rewrite the committer, so reading that
   * field made a page of real work look like it was done by "GitHub".
   */
  who: string;
  /** `HEAD -> main, origin/main, tag: v1`, empty when the commit has no refs. */
  decorations: string;
  subject: string;
  graph: string;
}

/**
 * The history list's reply.
 *
 * `isRepo` is answered by the same read rather than by a probe command of its
 * own: whether a workspace is a repository is a property of the directory, not of
 * the conversation, and the phone draws no Git entry at all when this is false.
 */
export interface GitGraphListing {
  isRepo: boolean;
  /** The repository's directory name, for the sheet's title. Empty when `!isRepo`. */
  repoName: string;
  /** The workspace the history was read in — a workspace can hold several checkouts. */
  path: string;
  commits: GitGraphRow[];
  /** The log was cut at the page size; the oldest row is not the root. */
  truncated: boolean;
  /**
   * Where this page stopped, for the next read; "" on the last page. Opaque —
   * the host that wrote it is the only reader, and a sheet only hands it back.
   *
   * A position rather than a count, which keeps a deep page as cheap as the first
   * and lets the appended rows continue the lanes above them. Absent from a host
   * that predates paging, which then answers every request with its first page.
   */
  cursor?: string;
}

export interface GitRepoProbe {
  isRepo: boolean;
  repoName: string;
  path: string;
}

/** One commit's `git show --stat --patch`, already bounded by the host. */
export interface GitCommitDetail {
  short: string;
  patch: string;
  /** The host cut the patch at its row/byte ceiling and said so in `patch`. */
  truncated: boolean;
  /** Every ref pointing at this commit, split the way a reader asks for them. */
  refs: GitCommitRefs;
}

/**
 * The refs on one commit.
 *
 * The list row carries git's short decoration, which drops local branches once
 * a commit has several. The detail page asks `for-each-ref --points-at` instead,
 * so a commit on five branches lists five.
 */
export interface GitCommitRefs {
  /** Local branches, without `refs/heads/`. */
  branches: string[];
  /** Remote-tracking branches, without `refs/remotes/` (`origin/main`). */
  remotes: string[];
  /** Tags, without `refs/tags/`. */
  tags: string[];
  /** `HEAD` is this commit — a detached checkout names no branch. */
  head: boolean;
}

export interface DownloadInfo {
  transferId: string;
  name: string;
  mimeType: string;
  size: number;
  contentHash: string;
  previewKind: "image" | "markdown" | "text" | "json" | "file";
  variant: "preview" | "original";
  chunkBytes: number;
}

/**
 * Display-shaped session entry from `get_session_entries` (the agent's JSONL,
 * same source the desktop app renders). Content is plain text; user entries
 * carry attachments on `meta`, and assistant entries may carry the model's
 * thinking and the tool calls it introduced.
 */
export type HistoryEntry = import("@future-os/thread-projection").SessionEntry;

export interface StreamEvent {
  type: string;
  data: string;
  runId?: string;
  idx?: number;
  /**
   * How many source events this one carries, when the desktop merged a run's
   * text fragments (see `event_coalescing_v1`). The merged event occupies the
   * newest source index and its text is the concatenation of all of them, so a
   * client must treat `idx` as the end of a range instead of a single step.
   */
  coalescedCount?: number;
}

export interface ApprovalPayload {
  approval_request_id: string;
  tool_name?: string;
  risk_level?: string;
  kind?: string;
  title?: string;
  summary?: string;
  /** Agent-built action object (writes/paths/command) — path is surfaced to the user. */
  action?: unknown;
}


export interface RpcResponse<T = unknown> {
  success: boolean;
  data: T;
  error?: string;
}


export interface SessionsData {
  version?: SnapshotVersion;
  sessions: RemoteSession[];
  /** Windowed catalogue: true when the host sent one page and a next cursor. */
  windowed?: boolean;
  nextCursor?: string | null;
  totalRoots?: number | null;
}

export interface ModelsData {
  models: RemoteModel[];
  /** Desktop deliberately hid every model; unlike warm-up, this is final. */
  allModelsHidden?: boolean;
}

export interface WorkspacesData {
  version?: SnapshotVersion;
  workspaces: RemoteWorkspace[];
  /** create_workspace echoes the created row; the catalogue list omits it. */
  workspace?: RemoteWorkspace;
}

export interface HistoryData {
  messages: HistoryMessage[];
  total?: number;
  hasMore?: boolean;
  nextOffset?: number;
}

export interface EntriesData {
  entries: HistoryEntry[];
  total?: number;
  hasMore?: boolean;
  nextOffset?: number;
  /** Exclusive end ordinal of a folded page (server-reported, for gap integrity). */
  endOffset?: number;
  /** This page is folded: only prompts and final answers, process on demand. */
  folded?: boolean;
  /**
   * The page holds fewer user exchanges than the client asked for, so it is a
   * slice of the window rather than the window itself. Two bounds shorten one:
   * the bridge sheds whole oldest exchanges to fit its page byte budget, and the
   * Agent cuts a backward read at its own row and byte limits (a tool-dense
   * exchange then arrives as a fragment of itself). A client that asked for a
   * window must keep reading while `hasMore` holds and prepend what it gets —
   * installing a short page as the whole transcript shows a reply with nothing
   * above it, and `hasMore` alone does not distinguish the two.
   */
  trimmed?: boolean;
}

export interface PromptAck {
  sessionId: string;
  threadId: string;
  runId: string;
}

export interface HandshakeConfirmation {
  confirmed: boolean;
  pairId: string;
  desktopId: string;
  bridgeInstanceId: string;
  deviceId: string;
  desktopNonce: string;
  presence: Presence;
  features?: string[];
}
