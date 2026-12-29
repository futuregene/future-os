import type { ChoiceAnswer } from "../../features/agent/composer/choiceAnswer";
import { Channel } from "@tauri-apps/api/core";
import { t } from "i18next";
import { reportUserMessage } from "../../lib/telemetry";
import { invokeCommand } from "../tauri/invoke";

/**
 * The legacy six-level vocabulary: what every client offered before the agent
 * sent a per-model `thinkingLevels` list.
 *
 * It is now only a fallback for an agent that omits the field (an older agent,
 * or an older remote host) — a current agent sends the model's own list, and
 * that list's implicit `default` entry means "send no parameter at all".
 */
export const legacyThinkingLevels = ["off", "minimal", "low", "medium", "high", "xhigh"] as const;

/**
 * A thinking level: any non-empty string the wire understands.
 *
 * `default` is the implicit level ("send no thinking/effort parameter"), `off`
 * explicitly disables thinking, and every other value is the provider's own
 * wire value, sent verbatim. Widened from a fixed union on purpose: the agent
 * publishes arbitrary `models.json` values (e.g. `max`), and a client-side
 * whitelist would drop them.
 */
export type ThinkingLevel = string;

/**
 * The implicit level a conversation starts at when nothing else is chosen: the
 * provider's own default, with no thinking/effort parameter on the wire.
 *
 * For an older agent (no `thinkingLevels`), `modelThinkingLevel` instead
 * returns its historical `medium` — never the literal `default`, which an old
 * agent would not understand.
 */
export const defaultThinkingLevel: ThinkingLevel = "default";

/**
 * Level names the product ships a translation for. This is **not** a wire
 * vocabulary — the custom-provider editor offers these as toggle chips, but a
 * model's list may hold any other token and it is sent verbatim.
 */
export const knownThinkingLevels = ["off", "minimal", "low", "medium", "high", "xhigh", "max"] as const;

export interface AgentModelOption {
  id: string;
  label: string;
  provider: string;
  supportsImages?: boolean;
  supportsAudio?: boolean;
  supportsVideo?: boolean;
  /**
   * Deprecated capability flag. Nothing branches on it anymore: whether a model
   * has thinking controls is `thinkingLevels` alone.
   */
  reasoning?: boolean | null;
  /** Historical single default level; superseded by `defaultThinkingLevel`. */
  thinkingLevel?: ThinkingLevel | string | null;
  /**
   * The model's effective levels, in display order. A current agent sends a
   * non-empty list that always starts with the implicit `default`; every other
   * entry is a wire value sent verbatim (`off` = explicitly disable). Absent on
   * an older agent, where the client falls back to {@link legacyThinkingLevels}.
   */
  thinkingLevels?: string[] | null;
  /**
   * The level a conversation starts at on this model, already clamped by the
   * agent — so seeding the picker from it cannot land on a level the model would
   * snap away. `"default"` for a current agent; absent on an older one, where
   * the desktop's historical `medium` stands.
   */
  defaultThinkingLevel?: ThinkingLevel | string | null;
  contextWindow?: number | null;
  isDefault?: boolean;
  /** Curated positioning blurb (Chinese) from the Future platform catalog; absent elsewhere. */
  description?: string | null;
  /** English counterpart of `description`; shown when the UI language is not Chinese. */
  descriptionEn?: string | null;
  /** Future-platform recommendation flag (drives the onboarding model picker). */
  recommended?: boolean;
  /**
   * The platform's declared default model: an explicit `default: true` in its
   * catalogue, else its first recommended entry. Lets a new account start on a
   * model the client never names itself.
   */
  recommendedDefault?: boolean;
  /**
   * The Future platform lists this model for everyone but only token-plan
   * subscribers may call it. Absent means "not gated" — every provider other
   * than Future leaves it unset.
   */
  requiresSubscription?: boolean;
}

/** Attachment wire shape accepted by the agent_prompt Tauri command. */
export interface AttachmentInput {
  path: string;
  kind: "image" | "audio" | "video" | "file";
  name: string;
  /** Cached-thumbnail path persisted in entry metadata for message reload. */
  thumbnail?: string;
}

/**
 * Stable terminal categories the backend reports on a reply that ended before a
 * clean `agent_end`, mirroring `agent_bridge::stream::termination_error`.
 */
export type ResponseTerminationKind
  = | "upstream_disconnected"
    | "response_timeout"
    | "output_limit"
    | "model_content_filter"
    | "model_response_error"
    | "model_paused"
    | "provider_cancelled"
    | "response_unconfirmed"
    /**
     * NOT a failure: the Agent accepted the prompt and queued it behind the run
     * already executing. The run is alive and its reply still arrives.
     */
    | "run_queued";

interface AgentPromptResponse {
  content: string;
  /** False when the agent stream ended before a clean `agent_end`. */
  complete?: boolean;
  /**
   * Stable terminal category when `complete` is false. Not necessarily a failure:
   * `run_queued` means the run is alive behind another one.
   */
  terminationKind?: ResponseTerminationKind;
  /** The stable Agent session id bound to this conversation. */
  sessionId?: string;
}

export const defaultAgentModelId = "";

export interface AgentPromptInput {
  message: string;
  modelContext?: string;
  threadId: string;
  sessionId?: string | null;
  runId?: string | null;
  modelId?: string | null;
  attachments?: AttachmentInput[];
  thinkingLevel?: string | null;
  /**
   * What this send means while the conversation's run is still in flight: an
   * Agent `BusyPolicy` value (`enqueue_coalescing`, `enqueue_if_busy`,
   * `supersede_session`), or absent for the Agent's own default. The queued
   * ack comes back as `terminationKind: "run_queued"`.
   */
  busyPolicy?: string;
  /**
   * The answer a `futureos-choice` card gave this prompt, when it came from one.
   *
   * The message already reads `[question → answer]`; this rides alongside so the
   * Agent can keep it with the accepted run and let a *waiting* row offer a
   * different pick before the run reads it (design §5.8). Absent otherwise.
   */
  choice?: ChoiceAnswer;
  /**
   * A new conversation's Computer Use opt-in, carried by its first prompt so
   * the Host can apply it to the session the prompt creates. Absent elsewhere.
   */
  computerUseEnabled?: boolean;
  multiAgentEnabled?: boolean;
  onAccepted?: () => void;
}

export async function sendPromptToFutureAgent({
  message,
  modelContext,
  threadId,
  sessionId,
  runId,
  modelId,
  attachments,
  thinkingLevel,
  busyPolicy,
  choice,
  computerUseEnabled,
  multiAgentEnabled,
  onAccepted,
}: AgentPromptInput) {
  const acceptance = onAccepted ? new Channel<null>(() => onAccepted()) : undefined;
  const response = await invokeCommand<AgentPromptResponse>("agent_prompt", {
    ...(acceptance ? { onAccepted: acceptance } : {}),
    request: {
      attachments: attachments ?? [],
      message,
      modelContext: modelContext ?? "",
      sessionId: sessionId ?? null,
      threadId,
      runId: runId ?? null,
      modelId: modelId ?? null,
      thinkingLevel: thinkingLevel ?? null,
      busyPolicy: busyPolicy ?? "",
      ...(choice ? { choice } : {}),
      ...(computerUseEnabled !== undefined ? { computerUseEnabled } : {}),
      ...(multiAgentEnabled !== undefined ? { multiAgentEnabled } : {}),
    },
  });
  reportUserMessage();
  return {
    content: response.content,
    complete: response.complete !== false,
    ...(response.terminationKind ? { terminationKind: response.terminationKind } : {}),
    sessionId: response.sessionId,
  };
}

export async function loadAgentModelOptions() {
  return normalizeAgentModelOptions(await invokeCommand<AgentModelOption[]>("list_agent_models"));
}

/**
 * Apply an approval tier to one conversation, in force now.
 *
 * Written through the host rather than to the settings store alone, because the
 * value a conversation shows is the one its Agent session reports: a local-only
 * write left an old conversation's control where it was until the next prompt,
 * which reads as the switch doing nothing. Resolves with the tier the machine
 * accepted (an unenforceable sandbox is downgraded, not claimed).
 */
export async function applyThreadApprovalTier(threadId: string, tier: string) {
  return invokeCommand<{ approvalTier: string }>("update_thread_approval_tier", { threadId, tier });
}

export interface CompactContextResult {
  operationId: string;
  accepted: true;
}

/** Run standalone semantic compaction for an existing conversation. */
export function compactThreadContext(threadId: string) {
  return invokeCommand<CompactContextResult>("compact_thread_context", { threadId });
}

/** Result of an explicit Future model sync (agent warms its cache + registry). */
export interface SyncFutureModelsResult {
  synced: boolean;
  modelCount: number;
  revision: number;
}

/**
 * Fetch the Future provider's models inside the agent, warming its cache and
 * rebuilding its registry. Used by onboarding and the Settings manual action;
 * the backend scheduler calls the same execution path directly.
 */
export async function syncFutureModels() {
  return invokeCommand<SyncFutureModelsResult>("sync_future_models");
}

/** Result of a background Future catalogue refresh request. */
export interface RequestFutureModelsRefreshResult {
  /**
   * Whether the agent started a refresh; `false` means the backoff window was
   * still open, a refresh was already running, or no Future credential exists.
   */
  requested: boolean;
}

/**
 * Ask the agent to refresh the Future catalogue **in the background**. The call
 * returns once the fetch is scheduled; the refreshed list reaches the UI later
 * through the agent's `provider-config-changed` event (which the desktop
 * republishes as `providers-changed`), so nothing needs to await it.
 */
export async function requestFutureModelsRefresh() {
  return invokeCommand<RequestFutureModelsRefreshResult>("request_future_models_refresh");
}

function normalizeAgentModelOptions(models: AgentModelOption[]) {
  const seen = new Set<string>();
  return models
    .filter(model => model.id.trim().length > 0)
    .filter((model) => {
      const key = `${model.provider}/${model.id}`;
      if (seen.has(key))
        return false;
      seen.add(key);
      return true;
    });
}

/**
 * Provider-qualified model identifier (`provider/id`) — the canonical id passed
 * around the GUI and down to the agent. A bare `id` is ambiguous: two providers
 * can expose the same model id, and the agent resolves a bare id to the first
 * match, which may be the wrong provider (wrong base URL / API key). The agent's
 * `resolve()` handles the `provider/model` form exactly.
 */
export function modelKey(model: Pick<AgentModelOption, "id" | "provider">) {
  return model.provider ? `${model.provider}/${model.id}` : model.id;
}

/**
 * Pick the catalog blurb that matches the UI language. The Future platform
 * supplies a Chinese `description` and an English `descriptionEn`; return the
 * variant matching `language` (everything except "en" is treated as Chinese,
 * mirroring the `i18n.language !== "en"` convention used elsewhere), falling
 * back to the other variant when the preferred one is missing so a model row is
 * never left blank. Trimmed; `null` when neither variant is present.
 *
 * Pure on purpose: callers pass `i18n.language` in rather than this helper
 * importing i18n, so it stays testable and side-effect free.
 */
export function localizedModelDescription(
  model: Pick<AgentModelOption, "description" | "descriptionEn">,
  language: string | undefined,
): string | null {
  const preferred = language === "en" ? model.descriptionEn : model.description;
  const fallback = language === "en" ? model.description : model.descriptionEn;
  return preferred?.trim() || fallback?.trim() || null;
}

/** Built-in Future provider id (display name "Future"). */
const FUTURE_PROVIDER_ID = "future";

/** The two lists that decide which models the picker offers. */
export interface ModelVisibility {
  /** Model keys the user turned off (`provider/id`). CLI adapters use their own allowlists. */
  hiddenModels: string[];
  /** Platform model keys the user turned on beyond the recommended set. */
  enabledModels: string[];
  /**
   * Models the account's active plan pays for, as the platform lists them in
   * `eligible_models` (bare ids, though a qualified `future/id` is accepted).
   * They are shown even when the platform does not recommend them: a model the
   * reader bought must not be missing from the list they choose from.
   */
  entitledModels?: string[];
}

/**
 * A platform (Future) catalogue model, as opposed to one the user configured.
 * Custom models are never subject to the "recommended by default" rule: a model
 * the user paid to configure must not disappear because the platform chose not
 * to recommend it.
 */
function isPlatformModel(model: Pick<AgentModelOption, "provider">): boolean {
  return model.provider === FUTURE_PROVIDER_ID;
}

/**
 * Whether a model belongs in the picker.
 *
 * - CLI adapters send only allowed models; for other providers an explicit "off" wins;
 * - user-configured models are on unless turned off;
 * - platform models are on when the platform recommends them, or when the user
 *   enabled them from model settings.
 *
 * Platform and user-configured entries are never merged, even when they point
 * at the same underlying model: each keeps its own credentials and quota, so
 * both stay selectable and are told apart by their group in the picker.
 */
export function isModelVisible(
  model: Pick<AgentModelOption, "id" | "provider" | "recommended" | "isDefault">,
  visibility: ModelVisibility,
): boolean {
  // CLI catalogues already contain only the host's allowlisted models. Ignore
  // legacy visibility entries so they cannot veto a model re-enabled there.
  if (model.provider === "codex-cli" || model.provider === "opencode-cli" || model.provider === "agy-cli")
    return true;
  const key = modelKey(model);
  if (visibility.hiddenModels.includes(key))
    return false;
  if (!isPlatformModel(model))
    return true;
  // The account's default is visible by construction: a catalogue that marks a
  // model `default` without also recommending it would otherwise be selected
  // by nobody and announced to nobody, which reads as a broken picker.
  return Boolean(model.isDefault)
    || Boolean(model.recommended)
    || visibility.enabledModels.includes(key)
    || isEntitledModel(model, visibility.entitledModels);
}

/**
 * Whether the account's plan includes this platform model. The platform sends
 * bare ids (`future-free`); a qualified `future/future-free` is accepted too, so
 * a change on either side of that contract does not silently hide a paid model.
 */
export function isEntitledModel(
  model: Pick<AgentModelOption, "id" | "provider">,
  entitledModels: string[] | undefined,
): boolean {
  if (!entitledModels || entitledModels.length === 0)
    return false;
  return entitledModels.includes(model.id) || entitledModels.includes(modelKey(model));
}

/**
 * The models the picker may offer, in the order it offers them:
 *
 * 1. Platform models, ranked the way a reader picks: the account's default
 *    first, then the platform's recommendations, then what the current plan
 *    pays for, then anything turned on by hand. Within a rank the platform's
 *    own catalogue order survives, so operations can reorder without a client
 *    release.
 * 2. The reader's own models after them: their count and names are theirs, and
 *    mixing them into the platform run is what made the short list long again
 *    (and made one model look listed twice with no explanation).
 */
export function visibleModelOptions(
  models: AgentModelOption[],
  visibility: ModelVisibility,
): AgentModelOption[] {
  const visible = models.filter(model => isModelVisible(model, visibility));
  const rank = (model: AgentModelOption): number => {
    if (model.isDefault)
      return 0;
    if (model.recommended)
      return 1;
    if (isEntitledModel(model, visibility.entitledModels))
      return 2;
    return 3;
  };
  const decorated = visible.map((model, index) => ({ model, index }));
  decorated.sort((left, right) => {
    // `isPlatformModel` splits the two runs first: 0 for a platform model, 1 for
    // the reader's own. The stable index keeps the agent's order inside a rank.
    const leftGroup = isPlatformModel(left.model) ? 0 : 1;
    const rightGroup = isPlatformModel(right.model) ? 0 : 1;
    return leftGroup - rightGroup
      || (leftGroup === 0 ? rank(left.model) - rank(right.model) : 0)
      || left.index - right.index;
  });
  return decorated.map(entry => entry.model);
}

/**
 * The model this account starts on. The agent's effective default (`isDefault`)
 * wins: it is the backend setting — a saved choice outranks the platform's own
 * declaration, and the agent already resolved that order. Older agents that
 * send no `isDefault` fall back to the platform's declaration
 * (`recommendedDefault`, else the first recommended entry), then the first
 * Future model.
 */
export function defaultModelOption(
  models: AgentModelOption[],
): AgentModelOption | undefined {
  return models.find(model => model.isDefault)
    ?? models.find(model => model.recommendedDefault)
    ?? models.find(model => model.recommended && isPlatformModel(model))
    ?? models.find(model => model.recommended)
    ?? models.find(model => model.provider === FUTURE_PROVIDER_ID)
    ?? models[0];
}
/** localStorage key holding the last user-picked model, as `provider/id`. */
const LAST_USED_MODEL_STORAGE_KEY = "futureos:last-used-model";
/** localStorage key holding the last user-picked thinking level. */
const LAST_USED_THINKING_LEVEL_STORAGE_KEY = "futureos:last-used-thinking-level";

/** Persist the last model the user picked in the composer, for the next launch. */
export function rememberLastUsedModel(modelId: string): void {
  if (!modelId)
    return;
  try {
    window.localStorage.setItem(LAST_USED_MODEL_STORAGE_KEY, modelId);
  }
  catch {
    // localStorage may be unavailable (private mode / disabled) — best effort.
  }
}

export function readLastUsedModel(): string | null {
  try {
    return window.localStorage.getItem(LAST_USED_MODEL_STORAGE_KEY);
  }
  catch {
    return null;
  }
}

/**
 * Pick the model to select when there is no valid in-session choice yet.
 * Priority: the last user-picked model → the platform's declared default → the
 * first Future model → the first model in the catalog.
 *
 * No model id is baked in here: which model a new account starts on is decided
 * by the agent's default (`isDefault`, which already folds in the platform
 * catalogue's `recommendedDefault` / first recommended entry).
 *
 * When the catalog is empty (models haven't loaded yet), returns the
 * last-used model or the empty fallback — harmless because reconciliation
 * will correct it once the catalog arrives.
 */
export function resolveInitialModelId(models: AgentModelOption[]): string {
  const lastUsed = readLastUsedModel();
  // Last-used model is valid in the current catalog? Use it.
  const lastOption = lastUsed ? modelOption(lastUsed, models) : undefined;
  if (lastOption)
    return modelKey(lastOption);
  // Catalog not loaded yet — return last-used as best-effort seed (if any).
  if (models.length === 0)
    return lastUsed || defaultAgentModelId;
  // Full catalog available — follow the account's default, then the catalog.
  const preferred = defaultModelOption(models);
  if (preferred)
    return modelKey(preferred);
  return defaultAgentModelId;
}

/** Persist the last thinking level the user picked in the composer. */
export function rememberLastUsedThinkingLevel(level: string): void {
  if (!level)
    return;
  try {
    window.localStorage.setItem(LAST_USED_THINKING_LEVEL_STORAGE_KEY, level);
  }
  catch {
    // localStorage may be unavailable (private mode / disabled) — best effort.
  }
}

export function readLastUsedThinkingLevel(): string | null {
  try {
    return window.localStorage.getItem(LAST_USED_THINKING_LEVEL_STORAGE_KEY);
  }
  catch {
    return null;
  }
}

/**
 * Pick the thinking level for a fresh draft. Priority: the last user-picked
 * level (if this model still offers it) → the model's own starting level.
 */
export function resolveInitialThinkingLevel(modelId: string, models: AgentModelOption[]): ThinkingLevel {
  const allowed = modelThinkingLevels(modelId, models);
  const lastUsed = readLastUsedThinkingLevel();
  if (lastUsed && allowed.includes(lastUsed))
    return lastUsed;
  return modelThinkingLevel(modelId, models);
}

/**
 * Display label for a model id, or `undefined` when there's no match and no id
 * to fall back on. The integration layer stays i18n-free: call sites supply a
 * localized fallback (e.g. `modelLabel(...) ?? t("common:modelFallback")`).
 */
export function modelLabel(modelId: string, models: AgentModelOption[]): string | undefined {
  return modelOption(modelId, models)?.label ?? (modelId || undefined);
}

/**
 * Whether the platform reserves this model for token-plan subscribers: it stays
 * in the catalogue (so a picker can explain it) while a non-subscriber's call
 * is refused. Only the Future catalogue sets the flag; every other provider's
 * models are callable on their own key, so none of them is gated.
 */
export function modelRequiresSubscription(model: AgentModelOption): boolean {
  return model.requiresSubscription === true;
}

/**
 * Whether the account cannot use this model right now: the platform reserves it
 * and the account is known to have no live subscription.
 *
 * `subscriptionActive` is `null` when the plan could not be read (signed out,
 * community edition, platform unreachable). Unknown locks nothing — a transient
 * read failure must not turn the catalogue into something the user cannot pick
 * from.
 */
export function isModelLockedBySubscription(model: AgentModelOption, subscriptionActive: boolean | null): boolean {
  return subscriptionActive === false && modelRequiresSubscription(model);
}

/**
 * The models the account can call right now, in catalogue order.
 *
 * Same list while the plan is live or unknown — this narrows only when the
 * platform says the account has no subscription, so a picker can step through
 * what it may actually use without re-deriving the rule.
 */
export function callableModelOptions(models: AgentModelOption[], subscriptionActive: boolean | null): AgentModelOption[] {
  return models.filter(model => !isModelLockedBySubscription(model, subscriptionActive));
}

/**
 * The thinking levels a model offers, in display order, exactly as the agent
 * published them.
 *
 * A current agent sends the model's effective list: non-empty, starting with
 * the implicit `default`, every other entry a wire value sent verbatim. The
 * list is passed through untouched — no client-side vocabulary — so a model
 * declaring `max` (or any other token) shows it, and `default` alone means the
 * model has no thinking controls to choose from.
 *
 * No list — an agent older than the field, or an older remote host — keeps the
 * legacy six, which is what every client offered before this field existed.
 */
export function modelThinkingLevels(modelId: string, models: AgentModelOption[]): readonly ThinkingLevel[] {
  const declared = modelOption(modelId, models)?.thinkingLevels;
  if (declared && declared.length > 0)
    return declared;
  return legacyThinkingLevels;
}

/**
 * The level a conversation starts at on this model.
 *
 * The agent sends the level already clamped to the model's list, so it is
 * preferred whenever it is offered. A current agent sends `default`, whose
 * position in the list is the implicit first entry. An older agent (no list)
 * keeps the desktop's historical `medium` — the literal `default` is never sent
 * to it, because it predates the value.
 */
export function modelThinkingLevel(modelId: string, models: AgentModelOption[]): ThinkingLevel {
  const option = modelOption(modelId, models);
  const allowed = modelThinkingLevels(modelId, models);
  const starting = option?.defaultThinkingLevel;
  if (starting && allowed.includes(starting))
    return starting;
  // A declared list is a current agent; its first entry is the implicit default.
  if (option?.thinkingLevels && option.thinkingLevels.length > 0)
    return allowed[0]!;
  return "medium";
}

/**
 * A level to show for a model, replacing any value the model does not offer.
 *
 * Display-only: a stored level from another model (a thread saved before this
 * model narrowed its list, a task written on a different machine) is not shown as
 * the current effort, because it is not one this model can run at. The
 * replacement is the model's own starting level — the agent's clamp of the
 * implicit default — rather than a client-side "nearest level" rule.
 */
export function resolveThinkingLevel(level: string | null | undefined, modelId: string, models: AgentModelOption[]): ThinkingLevel {
  const allowed = modelThinkingLevels(modelId, models);
  if (level && allowed.includes(level))
    return level;
  return modelThinkingLevel(modelId, models);
}

/**
 * Coerce a level from outside this module (agent state, a stored thread, an
 * emitted event) into a safe wire value.
 *
 * Any non-empty string is a legal level now, so only emptiness falls back to
 * the implicit default. Whether the model offers the value is a separate
 * question — `resolveThinkingLevel` answers that.
 */
export function normalizeThinkingLevel(level?: string | null): ThinkingLevel {
  const trimmed = level?.trim();
  return trimmed || defaultThinkingLevel;
}

/** Translate display labels only. Other provider-defined levels keep their wire spelling. */
export function thinkingLevelName(level?: string | null): string {
  const value = normalizeThinkingLevel(level);
  return value === "ultra" || value === "persistent"
    ? t(`agent:composer.thinkingLevelLabels.${value}`, { defaultValue: value })
    : value;
}

export function modelOption(modelId: string, models: AgentModelOption[]) {
  // Prefer an exact provider-qualified match so we resolve the right provider
  // when several expose the same model id.
  const exact = models.find(model => modelKey(model) === modelId);
  if (exact)
    return exact;
  // Legacy bare ids may themselves contain slashes. Only a unique exact id
  // can be upgraded safely; stripping a prefix or choosing the first provider
  // can change the endpoint/credentials behind the user's selection.
  const legacyMatches = models.filter(model => model.id === modelId);
  return legacyMatches.length === 1 ? legacyMatches[0] : undefined;
}
