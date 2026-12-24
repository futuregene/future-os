import { emitFutureEvent } from "../../lib/futureEvents";
import { invokeCommand } from "../tauri/invoke";

/** The FutureOS builtin provider id — its key backs the signed-in account. */
export const FUTURE_PROVIDER_ID = "future";

export type CliAdapterArgs
  = [action: "status" | "enable" | "disable" | "recheck" | "all_models"]
    | [action: "set_models", modelIds: string[]];

export interface CliAdapterModel {
  id: string;
  label: string;
  enabled: boolean;
  free: boolean;
  supportsImages?: boolean;
  supportsAudio?: boolean;
  supportsVideo?: boolean;
}

export interface CliAdapterStatus {
  loginSuggested?: boolean;
  agyQuota?: {
    state: "reported" | "unavailable" | "api_key";
    limits?: { group: string; remainingFraction: number; resetAtMs?: number }[];
  };
  enabled: boolean;
  state: string;
  version: string | null;
  modelCount: number;
  checkedAtMs: number | null;
  models?: CliAdapterModel[];
  allModels?: boolean;
}

export function cliAdapterPayload([action, modelIds]: CliAdapterArgs) {
  return action === "set_models" ? { action, modelIds } : { action };
}

export function codexAdapter(...args: CliAdapterArgs) {
  return invokeCommand<CliAdapterStatus>("codex_adapter", cliAdapterPayload(args));
}

export function opencodeAdapter(...args: CliAdapterArgs) {
  return invokeCommand<CliAdapterStatus>("opencode_adapter", cliAdapterPayload(args));
}

export function agyAdapter(...args: CliAdapterArgs) {
  return invokeCommand<CliAdapterStatus>("agy_adapter", cliAdapterPayload(args));
}

/** Only the local desktop can initiate browser authorization. No auth data crosses IPC. */
export function signInCodex() {
  return invokeCommand<boolean>("sign_in_codex");
}

export function signInAgy() {
  return invokeCommand<boolean>("sign_in_agy");
}

export interface BuiltinProvider {
  id: string;
  name: string;
  baseUrl: string;
  hasApiKey: boolean;
  modelCount: number;
  /**
   * The catalog base URL is a placeholder (e.g. Azure's YOUR_RESOURCE); the user
   * must supply their own, so the Providers page shows a Base URL field.
   */
  requiresBaseUrl: boolean;
}

export interface CustomProviderModel {
  id: string;
  name: string;
  /** Whether the model accepts image input. Text input is always implied. */
  supportsImages: boolean;
  /** Whether the model accepts audio/video input. */
  supportsAudio?: boolean;
  supportsVideo?: boolean;
  /**
   * Legacy capability flag, round-tripped unchanged. Nothing branches on it:
   * `thinkingLevels` is what says whether the model has thinking controls.
   */
  reasoning: boolean;
  /**
   * The thinking levels this model accepts, in display order. Each entry is a
   * wire value sent verbatim (`off` = explicitly disable); the implicit
   * `default` level is always offered and never listed. Empty means the model
   * offers only `default`. On the edit path the desktop writes this list; a
   * client that predates the field leaves it undefined so the host preserves the
   * stored list (the `replace_thinking_levels` presence bit).
   */
  thinkingLevels?: string[] | null;
  /** Maximum total context window, in tokens. */
  contextWindow: number;
  /** Maximum tokens generated in one response. */
  maxTokens: number;
  /**
   * Per-1M-token prices (same currency as the amount shown in chat, CNY) used
   * to estimate what a request costs. The Future platform reports its own
   * authoritative billing, so prices only matter for other providers. 0 means
   * unpriced: the model contributes nothing to the displayed amount (or keeps
   * a matching built-in catalog price).
   */
  inputCost: number;
  outputCost: number;
  cacheReadCost: number;
  cacheWriteCost: number;
}

export interface CustomProvider {
  id: string;
  name: string;
  api: string;
  baseUrl: string;
  /**
   * True when the agent skips TLS certificate verification for this endpoint:
   * a self-hosted gateway on a self-signed certificate, or one issued by a CA
   * the platform store does not know. TLS still encrypts the connection. Absent
   * when the answering host predates the field — read it with `?? false`.
   */
  skipTlsVerify?: boolean;
  hasApiKey: boolean;
  models: CustomProviderModel[];
}

export interface ProvidersView {
  builtin: BuiltinProvider[];
  custom: CustomProvider[];
}

// Provider configuration rarely changes. Keep the last authoritative response
// in memory so settings tabs can render immediately when they remount, then
// still refresh from the agent in the background.
let providersCache: ProvidersView | null = null;

export function peekAgentProviders(): ProvidersView | null {
  return providersCache;
}

function cacheAgentProviders(view: ProvidersView): ProvidersView {
  providersCache = view;
  return view;
}

function clearAgentProvidersCache() {
  providersCache = null;
}

export interface FutureEnvironment {
  /** `production` | `test` | `custom`. */
  environment: string;
  /** Resolved platform root currently in effect (no `/api`). */
  platformUrl: string;
}

/** The platform environment currently in effect (owned by the Tauri backend). */
export function getFutureEnvironment() {
  return invokeCommand<FutureEnvironment>("get_future_environment");
}

export async function listAgentProviders() {
  return cacheAgentProviders(await invokeCommand<ProvidersView>("list_agent_providers"));
}

export async function upsertCustomProvider(input: {
  id: string;
  name: string;
  api: string;
  baseUrl: string;
  /**
   * Opt out of TLS certificate verification for this endpoint. The editor always
   * sends it (the form owns the answer); omitted means "leave the stored
   * setting alone", which is what an older client sends.
   */
  skipTlsVerify?: boolean | null;
  apiKey?: string | null;
  models: CustomProviderModel[];
  /** True when adding a new provider; the backend then rejects a colliding id. */
  create: boolean;
}) {
  return cacheAgentProviders(await invokeCommand<ProvidersView>("upsert_custom_provider", { input }));
}

/**
 * Editing the FutureOS provider by hand — its key, or the base URL the account
 * lives on — changes the account itself, so the app-wide account state (email,
 * balance, sign-in gate) must re-read rather than keep showing what it last saw.
 *
 * Both built-in edit paths file through here on purpose: only one of them used
 * to, and the drift silently left a stale account on screen for the path the
 * Providers page actually uses.
 */
function announceFutureProviderChange(id: string) {
  if (id !== FUTURE_PROVIDER_ID)
    return;
  clearFutureProfileCache();
  clearFutureBalanceCache();
  clearFutureTokenPlanCache();
  emitFutureEvent("future-auth-changed", undefined);
}

export async function updateBuiltinProviderKey(input: {
  id: string;
  apiKey?: string | null;
}) {
  const view = cacheAgentProviders(await invokeCommand<ProvidersView>("update_builtin_provider_key", { input }));
  announceFutureProviderChange(input.id);
  return view;
}

export async function updateBuiltinProvider(input: {
  id: string;
  baseUrl?: string;
  apiKey?: string | null;
  updateApiKey: boolean;
}) {
  const view = cacheAgentProviders(await invokeCommand<ProvidersView>("update_builtin_provider", { input }));
  announceFutureProviderChange(input.id);
  return view;
}

export async function setBuiltinProviderBaseUrl(input: {
  id: string;
  /** Empty string clears the override, reverting to the catalog placeholder. */
  baseUrl: string;
}) {
  return cacheAgentProviders(await invokeCommand<ProvidersView>("set_builtin_provider_base_url", { input }));
}

export async function deleteCustomProvider(id: string) {
  return cacheAgentProviders(await invokeCommand<ProvidersView>("delete_custom_provider", { id }));
}

/**
 * One thinking-level detection request, against the provider that is still
 * being edited — nothing is saved first.
 *
 * One level per call: the editor probes the implicit `default` first (which
 * proves the endpoint, key and model id work at all), then each candidate, and
 * keeps the ones the endpoint accepts.
 */
export interface ThinkingLevelProbeInput {
  /** Wire protocol: `openai-completions`, `openai-responses` or `anthropic`. */
  api: string;
  baseUrl: string;
  /** The key typed into the form; empty means "use the stored key". */
  apiKey?: string | null;
  /** Provider / model id, so the agent can reuse a saved model's wire settings. */
  providerId?: string;
  modelId: string;
  /** The level to test; `default` (or empty) sends no thinking parameter. */
  level?: string;
  /**
   * Detect over an unverified TLS connection, matching the form's switch.
   * Omitted lets the agent fall back to the saved provider's own setting.
   */
  skipTlsVerify?: boolean | null;
}

export interface ThinkingLevelProbeOutcome {
  level: string;
  /** True when the endpoint accepted the request carrying this level. */
  ok: boolean;
  /** The provider's own message when it refused the level. */
  error?: string | null;
}

/**
 * Ask the agent whether one thinking level works for the provider in the
 * editor. `ok: false` is an answer about the level, not a failed call.
 */
export function probeThinkingLevel(input: ThinkingLevelProbeInput) {
  return invokeCommand<ThinkingLevelProbeOutcome>("probe_thinking_level", { input });
}

export interface FutureLoginStart {
  userCode: string;
  verificationUri: string;
  verificationUriComplete: string;
  /** Server-suggested poll interval, in seconds. */
  interval: number;
  /** Device-code lifetime, in seconds. */
  expiresIn: number;
  deviceCode: string;
}

export type FutureLoginStatus
  = | "pending"
    | "slow_down"
    | "retry"
    | "malformed"
    | "authorized"
    | "denied"
    | "expired"
    | "error";

export interface FutureLoginPoll {
  status: FutureLoginStatus;
  message?: string | null;
  /** Server-requested delay for a retryable response such as HTTP 429. */
  retryAfterSeconds?: number | null;
}

export async function startFutureLogin() {
  return invokeCommand<FutureLoginStart>("start_future_login");
}

export async function pollFutureLogin(deviceCode: string) {
  const result = await invokeCommand<FutureLoginPoll>("poll_future_login", { deviceCode });
  // A completed device login writes a new key — invalidate here so it doesn't
  // matter which page (Account or Providers) ran the login dialog, and tell the
  // app-wide login gate to clear.
  if (result.status === "authorized") {
    clearFutureProfileCache();
    clearAgentProvidersCache();
    emitFutureEvent("future-auth-changed", undefined);
  }
  return result;
}

export async function logoutFutureProvider() {
  const view = cacheAgentProviders(await invokeCommand<ProvidersView>("logout_future_provider"));
  clearFutureProfileCache();
  emitFutureEvent("future-auth-changed", undefined);
  return view;
}

/** The signed-in FutureOS account, from `{platform}/client/v1/account/profile`. */
export interface FutureProfile {
  email: string;
  userId: string;
  emailVerified: boolean;
  createdAt: string | null;
}

export type FutureAuthStatus = "signed_out" | "authenticated" | "invalid" | "unavailable";

export interface FutureAuthState {
  status: FutureAuthStatus;
  profile: FutureProfile | null;
}

export interface FutureBalance {
  credits: number;
}

/**
 * The signed-in account's subscription and current quota window, from
 * `{platform}/client/v1/token-plan`. Fields are absent (not null) when the
 * account has never subscribed; `active` and the three credit totals are always
 * present.
 */
export interface FutureTokenPlan {
  active: boolean;
  planCode?: string;
  name?: string;
  status?: "active" | "scheduled" | "expired" | "canceled";
  startsAt?: string;
  endsAt?: string;
  windowStart?: string;
  windowEnd?: string;
  windowResetsAt?: string;
  grantedCredits: number;
  usedCredits: number;
  remainingCredits: number;
  eligibleModels: string[];
}

/** Verify whether the stored FutureOS key is currently accepted by the platform. */
export function getFutureAuthState(): Promise<FutureAuthState> {
  return invokeCommand<FutureAuthState>("get_future_auth_state");
}

// ── Balance cache ────────────────────────────────────────────────────────

let balanceCache: FutureBalance | null = null;

/**
 * Fetch the signed-in account credit balance, served from the session cache
 *  after the first call. Pass `force` to bypass the cache. Rejects when
 *  signed out or on error.
 */
export async function getFutureBalance(force = false): Promise<FutureBalance> {
  if (force || !balanceCache)
    balanceCache = await invokeCommand<FutureBalance>("get_future_balance");
  return balanceCache;
}

/** The cached balance if one was fetched, else null (sync read). */
export function peekFutureBalance(): FutureBalance | null {
  return balanceCache;
}

/** Accept a balance pushed by the backend scheduler. */
export function storeFutureBalance(balance: FutureBalance): void {
  balanceCache = balance;
}

/** Drop the cached balance so the next fetch refetches (call on logout). */
export function clearFutureBalanceCache(): void {
  balanceCache = null;
}

// ── Subscription cache ───────────────────────────────────────────────────

let tokenPlanCache: FutureTokenPlan | null = null;

/**
 * Fetch the signed-in account's subscription and current quota window. The
 * cache only avoids a duplicate request within one page visit; the account page
 * forces a fresh read when it opens and after a run ends, because the window's
 * used credits move with every model call.
 */
export async function getFutureTokenPlan(force = false): Promise<FutureTokenPlan> {
  if (force || !tokenPlanCache)
    tokenPlanCache = await invokeCommand<FutureTokenPlan>("get_future_token_plan");
  return tokenPlanCache;
}

/** The cached subscription if one was fetched, else null (sync read). */
export function peekFutureTokenPlan(): FutureTokenPlan | null {
  return tokenPlanCache;
}

/** Drop the cached subscription so the next fetch refetches (call on logout). */
export function clearFutureTokenPlanCache(): void {
  tokenPlanCache = null;
}

// ── Profile cache ────────────────────────────────────────────────────────

// The profile rarely changes (only on logout/login), so cache it in-memory for
// the app session: reopening the account page reuses this instead of refetching
// (which flashed the label). Cleared on logout; `force` refetches after login.
let profileCache: FutureProfile | null = null;

/**
 * Fetch the signed-in account profile, served from the session cache after the
 * first call. Pass `force` to bypass the cache (e.g. right after a login).
 * Rejects when signed out or on error.
 */
export async function getFutureProfile(force = false): Promise<FutureProfile> {
  if (force || !profileCache)
    profileCache = await invokeCommand<FutureProfile>("get_future_profile");
  return profileCache;
}

/** The cached profile if one was fetched this session, else null (sync read). */
export function peekFutureProfile(): FutureProfile | null {
  return profileCache;
}

/** Drop the cached profile so the next login refetches (call on logout). */
export function clearFutureProfileCache(): void {
  profileCache = null;
}
