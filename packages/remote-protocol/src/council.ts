/** The host owns the entire projection. Never combine two hosts' identities. */
export type CouncilParticipation = 'delegate' | 'decisions' | 'explore' | 'lead';
export type CouncilIntent = 'delegate' | 'explore' | 'idea';
export type CouncilPhase = 'plan' | 'implement' | 'review';
export interface CouncilEstimate {
  kind: 'estimate-v1';
  source: string;
  quantity: string;
  unit: string;
  levels: number[];
  series: { id: string; fixed: number; each: number; totals: number[] }[];
}
export interface CouncilQuestion {
  /** Short prose preceding the question. Never interpreted as a command. */
  background?: string;
  phase?: CouncilPhase;
  kind?: 'decision' | 'invitation';
  brief?: CouncilEstimate;
  id: string;
  title: string;
  context: string;
  mode: 'single' | 'multi';
  options: { id: string; label: string; note?: string }[];
}
// Optional views must never prevent a plain decision or change its option ids.
export function councilEstimate(q: CouncilQuestion): CouncilEstimate | undefined {
  const b = q.brief;
  const integer = (n: number) => Number.isSafeInteger(n) && n >= 0;
  const label = (s: string, limit: number) => typeof s === 'string' && !!s.trim() && s.length <= limit && !/[<>`\u200b-\u200f\u202a-\u202e\u2066-\u2069]/u.test(s);
  if (!b || b.kind !== 'estimate-v1' || q.mode !== 'single' || !label(b.source, 192) || !label(b.quantity, 48) || !label(b.unit, 24)
    || !Array.isArray(b.levels) || b.levels.length < 2 || b.levels.length > 5
    || !Array.isArray(b.series) || b.series.length !== q.options.length || b.series.length < 2 || b.series.length > 6
    || !b.levels.every((n, i) => integer(n) && (!i || n > b.levels[i - 1]!))) return;
  if (b.series.every((r, i) => r && r.id === q.options[i]?.id && integer(r.fixed) && integer(r.each)
    && Array.isArray(r.totals) && r.totals.length === b.levels.length
    && r.totals.every((n, j) => integer(n) && n === r.fixed + b.levels[j]! * r.each))) return b;
}

export interface CouncilSession {
  /** Opaque reader identity; never use this as answer authority. */
  briefKey?: string;
  id: string;
  /** Host-bound expectation for new work in this exact conversation, never an authorization. */
  submitStamp?: string;
  /** Host-bound expectation for recording project membership, valid when new work is not permitted. */
  assignStamp?: string;
  title: string;
  cwd: string;
  updatedAtMs: number;
  status: 'running' | 'approval' | 'waiting' | 'completed' | 'failed' | 'idle' | 'unknown';
  question?: CouncilQuestion;
  summary?: string;
  runId?: string;
  model?: string;
}
export interface CouncilProject {
  /** Host verified that a filed group can be removed without losing work. */
  detachable?: true;
  lastActivityMs?: number;
  portrait?: { recent: { id: string; title: string }[]; workCount: number; delivered: number };
  id: string;
  revision: number;
  name: string;
  description: string;
  goal: string;
  brief: string;
  sessionIds: string[];
  participation: CouncilParticipation;
  paused: boolean;
}
export interface CouncilAnchor {
  /** Page / slide is one-based. The rectangle is normalized to the page. */
  page: number; x: number; y: number; width: number; height: number;
  quote: string; selector?: string;
}
export interface CouncilNote extends CouncilAnchor { comment: string }
export interface CouncilReview {
  mode: 'ask' | 'revise'; workId: string; revision: number; runId: string;
  artifactId: string; digest: string; notes: CouncilNote[];
}
export interface CouncilDocument {
  format: 'pdf' | 'ppt' | 'pptx'; name: string; sourceDigest: string;
  pages: { image: string; text: string }[];
}
export interface CouncilVersion {
  number: number; workId: string; revision: number; runId: string;
  artifactId: string; title: string; digest: string; atMs: number;
}
export interface CouncilArtifact { id: string; title: string; mime?: 'text/plain' | 'text/html' | 'image/png' | 'image/jpeg' | 'application/vnd.futureos.pages+json' }
export interface CouncilPreview extends CouncilArtifact {
  workId: string;
  revision: number;
  runId: string;
  digest: string;
  mime: NonNullable<CouncilArtifact['mime']>;
  /** UTF-8 text, HTML or a paged review bundle, or standard base64 for raster images. */
  content: string;
}
/** A work-specific override can only narrow an existing delegation. */
export type CouncilInvolvement = 'delegate' | 'decisions' | 'lead';
export interface CouncilWorkControl {
  version: number;
  mode: CouncilInvolvement;
  paused: boolean;
  phase: CouncilPhase;
  readOnly: boolean;
  active: boolean;
  stop?: 'requested' | 'ended' | 'unknown';
  pending?: { kind: 'supplement' | 'redirect'; text: string; atMs: number; state: 'waiting' | 'blocked' | 'sending' | 'unknown' };
  events: { kind: string; atMs: number; text?: string }[];
}
export interface CouncilEntry {
  series?: { id: string; number: number; latest: number; versions: CouncilVersion[] };
  /** No change to the referenced result. Keep the chat reply but collapse the duplicate. */
  unchangedFrom?: string;
  control?: CouncilWorkControl;
  artifacts?: CouncilArtifact[];
  artifactId?: string;
  artifactDigest?: string;
  id: string;
  revision: number;
  projectId?: string;
  sessionId?: string;
  runId?: string;
  kind: 'idea' | 'work' | 'result' | 'feedback';
  title: string;
  text: string;
  updatedAtMs: number;
  status: 'saved' | 'pending' | 'accepted' | 'unknown' | 'delivered' | 'verified' | 'rework' | 'failed';
  accept?: string;
  evidence?: string;
  buildId?: string;
  sourceId?: string;
  pinned?: boolean;
  seen?: boolean;
  folded?: boolean;
}
export interface CouncilReceipt {
  requestId: string;
  status: 'saved' | 'pending' | 'accepted' | 'unknown' | 'rejected';
  sessionId?: string;
  runId?: string;
  entryId?: string;
  detail?: string;
}
export interface CouncilDuty {
  id: string;
  projectId: string;
  revision: number;
  title: string;
  sourceId: string;
  target: string;
  check: string;
  freshnessMs: number;
  expiresAtMs: number;
  state: 'draft' | 'active' | 'paused' | 'expired' | 'ended';
  health: 'unknown' | 'suspect' | 'deviated' | 'recovering' | 'healthy';
  coverage: 'baseline' | 'fresh' | 'missing';
  lastCheckMs?: number;
  evidence?: string;
}
export interface CouncilIncident {
  id: string;
  dutyId: string;
  openedAtMs: number;
  closedAtMs?: number;
  evidence: string;
}
export interface CouncilMemory {
  id: string;
  projectId: string;
  revision: number;
  kind: 'decision' | 'fact' | 'experience' | 'preference';
  text: string;
  source: string;
  access: 'localOnly' | 'shareable';
  state: 'candidate' | 'active' | 'disputed' | 'stale' | 'superseded';
  required: boolean;
  validFrom?: number;
  validUntil?: number;
  workId?: string;
  phases?: CouncilPhase[];
  build?: string;
  topic?: string;
}
export interface CouncilPolicy {
  revision: number;
  mode: 'fixed' | 'suggest' | 'auto';
  coordinatorModel: string;
  profiles: { model: string; phases: CouncilPhase[]; localOnly: boolean }[];
  learning: 'off' | 'observe' | 'propose' | 'managed';
  frozen: boolean;
}
export interface CouncilTrial {
  id: string;
  revision: number;
  projectId: string;
  title: string;
  status: 'candidate' | 'shadow' | 'trial' | 'stable' | 'rejected' | 'revoked';
  evidence: string;
}
export interface CouncilReference { id: string; title: string }
export interface CouncilAttention {
  sessionId: string;
  questionId: string;
  untilMs: number;
  kind?: 'decision' | 'invitation';
  dueMs?: number;
}
export interface CouncilPhasePreference {
  projectId: string;
  phase: CouncilPhase;
  participation: CouncilParticipation;
  revision: number;
}
export type CouncilIntake = 'local' | 'decider' | 'rules';
export interface CouncilSuggestion {
  intake?: CouncilIntake;
  // An older host can still recommend the retired standing-duty mode.
  intent?: CouncilIntent | 'duty';
  decider?: boolean;
  reason: 'explicit' | 'reference' | 'name' | 'ambiguous' | 'none';
  projectId?: string;
  sessionId?: string;
  alternatives: string[];
  model?: string;
}
export interface CouncilCohort {
  count: number;
  verified: number;
  problems: number;
  costMicros: number | null;
}
export interface CouncilImprovement {
  version?: number;
  result?: 'withdrawn' | 'expired' | 'invalidated' | 'failed' | 'healthy' | 'inconclusive';
  candidate?: CouncilCohort;
  control?: CouncilCohort;
  id: string;
  projectId: string;
  phase: CouncilPhase;
  kind: 'handoff' | 'verification' | 'simplify';
  sampleCount: number;
  problemCount: number;
  revision: number;
  state: 'suggested' | 'active' | 'withdrawn';
}
export interface CouncilDiscovery {
  /** A single explicitly requested global scan. No implicit retry or background grant. */
  method?: 'flash' | 'defaultModel' | 'reused' | 'localFallback' | 'local';
  /** Unassigned conversations with usable user text and an assignable revision. */
  eligible?: number;
  minNewSessions?: number;
  targetId?: string;
  generation: string;
  state: 'new' | 'running' | 'ready' | 'skipped' | 'error';
  total: number;
  processed: number;
  messages: number;
  partial: number;
  failed: number;
  excluded: number;
  count: number;
  page: number;
  pages: number;
  stale: number;
  groups: { name: string; sessions: CouncilSession[]; minNewSessions?: number; projectId?: string; projectRevision?: number; generation?: string }[];
}
export interface CouncilReviewPolicy {
  /** Host-managed review. An empty model means no eligible model is available. */
  managed?: true;
  /** Optional paid advice for non-standard questions, never extra execution authority. */
  semantic?: boolean;
  insights?: { category: string; compared: number; agreed: number; repeated: number; ask: boolean; projectId: string }[];
  supportsGlobal?: boolean;
  global?: boolean;
  shadow?: { compared: number; agreed: number };
  revision: number;
  mode: 'off' | 'draft' | 'auto' | 'execute';
  projectId: string;
  model: string;
  dailyLimit: number;
  learn: boolean;
  today: number;
  examples: number;
}
export interface CouncilBriefReview {
  workId?: string;
  category?: string;
  preference?: 'ask';
  basis?: string;
  shadow?: 'agreed' | 'different';
  nextWorkId?: string;
  execute?: boolean;
  id: string;
  projectId: string;
  sessionId: string;
  questionId: string;
  title: string;
  model: string;
  status: 'checking' | 'draft' | 'manual' | 'queued' | 'sent' | 'unknown' | 'failed' | 'answered' | 'stopped';
  selectedId?: string;
  label?: string;
  reason?: string;
  updatedAtMs: number;
  feedback?: 'good' | 'bad';
}
/** A reference binds an exact version. An excerpt must be verbatim, never extra instructions. */
export interface CouncilChatQuote { id: string; revision: number; excerpt?: string }
export interface CouncilChatCard {
  kind: 'brief' | 'result' | 'project' | 'session' | 'work' | 'memory' | 'delegate';
  id: string;
  title: string;
  revision?: number;
  projectId?: string;
  sessionId?: string;
  runId?: string;
  buildId?: string;
  artifactId?: string;
}
export interface CouncilWorkReturn {
  workId: string;
  sessionId?: string;
  runId?: string;
  phase: 'queued' | 'running' | 'waiting' | 'approval' | 'ended' | 'delivered' | 'verified' | 'rework' | 'failed' | 'cancelled' | 'unknown' | 'blocked';
  /** True only for an exact, versioned delivery / acceptance, never a run acknowledgement. */
  deliveryRegistered: boolean;
  verified: boolean;
  /** Answer labels from committed choices, not inferred from assistant prose. */
  decisions?: { title: string; selected: string[] }[];
  /** Names of recorded writes only; never file access grants. */
  files?: { name: string; bytes?: number; digest?: string }[];
}
export interface CouncilChatMessage {
  id: string;
  revision: number;
  role: 'user' | 'assistant';
  text: string;
  atMs: number;
  replyTo?: string;
  quotes?: CouncilChatQuote[];
  cards?: CouncilChatCard[];
  projectId?: string;
  state?: 'pending' | 'failed' | 'unknown' | 'sent';
  /** Populated on the original user turn. Independent of any reply excerpt. */
  workReturn?: CouncilWorkReturn;
  /** A host-defined category for failed chat turns, never raw model output. */
  failure?: 'model' | 'response' | 'changed' | 'lookup' | 'handoff';
}
export interface CouncilChat {
  /** Last allocated timeline key. Only hosts supporting chat removal advertise it. */
  through?: number;
  /** Explicit opt-in for this host’s scoped work lookup and session routing. */
  routing?: true;
  /** This host can validate version-bound annotations on chat sends. */
  annotations?: true;
  /** This host can route clear work requests from a unified message. */
  automatic?: true;
  /** Only models that can run without tools. Never changes the worker pool. */
  models?: string[];
  model: string;
  revision: number;
  messages: CouncilChatMessage[];
  more: boolean;
  before?: number;
}
export interface CouncilSnapshot {
  /** Status only: the host opens on chat rather than first-run discovery. */
  chatHome?: true;
  chat?: CouncilChat;
  /** Supports a per-scan request to the work computer’s default model. This does not itself authorize a call. */
  defaultDiscovery?: true;
  /** An explicit global review may include two short examples per project. */
  projectHistoryDiscovery?: true;
  /** Can atomically confirm several reviewed suggestions or one large project. */
  addSuggestedProjects?: true;
  canDismissSuggestions?: true;
  /** Can remove multiple original suggestion names in one generation-checked write. */
  canDismissMultipleSuggestions?: true;
  /** Openable roots of live runs, deduplicated by the serving host. Empty is authoritative. */
  runningSessionIds?: string[];
  /** Independent from the inbox: a failed live probe cannot certify an idle machine. */
  runningIncomplete?: boolean;
  /** First activation offer, not a grant. Omitted for existing ledgers and older hosts. */
  automationDefaults?: true;
  /** Host bundles automation. Echo the disabled status revision only after confirming activation. */
  automationRevision?: number;
  /** The activation offer or active automatic reviewer follows the Council main model. */
  reviewFollowsMain?: true;
  /** Supported by this host, not permission to send text. */
  autoIntent?: true;
  /** Explicit desktop host capabilities; never infer file access on a paired machine. */
  intake?: CouncilIntake;
  submitAttachments?: true;
  /** Requested session projection is incomplete, independent of normal history pagination. */
  readIncomplete?: boolean;
  workControl?: true;
  reviewPolicy?: CouncilReviewPolicy;
  briefReviews?: CouncilBriefReview[];
  decider?: { enabled: boolean; revision: number };
  /** Opaque version keys only, never brief titles or choices. Missing means not yet known. */
  briefKeys?: string[];
  /** Only reuse the exact previous projection on the same authenticated host. */
  snapshotTag?: string;
  unchanged?: boolean;
  retained?: ('sessions' | 'projects' | 'entries')[];
  runHealth?: boolean;
  moreHistory?: boolean;
  historyPage?: number;
  organizeLocalOnly?: boolean;
  filingSuggestions?: { projectId: string; sessionId: string; stamp: string }[];
  modelStats?: { model: string; phase: CouncilPhase; attempts: number; failed: number; rework: number; verified: number; knownCosts: number; totalCostMicros: number }[];
  /** Host-scoped filing preference. An older host omits this. */
  autoOrganize?: boolean;
  /** Summaries contain only counters. Request a page explicitly for current suggestions. */
  discovery?: CouncilDiscovery;
  partial?: boolean;
  improvements?: CouncilImprovement[];
  attention?: CouncilAttention[];
  phasePreferences?: CouncilPhasePreference[];
  suggestion?: CouncilSuggestion;
  preview?: CouncilPreview;
  signedIn: boolean;
  enabled: boolean;
  /** Opaque lifetime of an account/host binding, never a secret. */
  scopeId: string;
  projects: CouncilProject[];
  sessions: CouncilSession[];
  entries: CouncilEntry[];
  receipts: CouncilReceipt[];
  duties: CouncilDuty[];
  incidents: CouncilIncident[];
  memories: CouncilMemory[];
  policy: CouncilPolicy;
  trials: CouncilTrial[];
  models: string[];
  receipt?: CouncilReceipt;
  agentAvailable: boolean;
}
export type CouncilMutation =
  | { op: 'dismissSuggestion'; generation: string; name: string }
  | { op: 'dismissSuggestions'; generation: string; names: string[] }
  | { op: 'removeFiledProject'; projectId: string; revision: number }
  | { op: 'chat'; automatic?: true; routing?: true; review?: CouncilReview; text: string; quotes?: CouncilChatQuote[]; projectId?: string; revision: number }
  | { op: 'setChatModel'; model: string; revision: number }
  | { op: 'clearChat'; through: number }
  | { op: 'deleteChatMessage'; id: string; revision: number }
  | ({ op: 'setReviewPolicy' } & Omit<CouncilReviewPolicy, 'today' | 'examples' | 'supportsGlobal' | 'shadow' | 'insights'>)
  | { op: 'reviewFeedback'; id: string; feedback: 'good' | 'bad' }
  | { op: 'stopReview'; id: string }
  | { op: 'reviewPreference'; id: string; action: 'ask' | 'reset' }
  | { op: 'controlWork'; id: string; revision: number; version: number; sessionId: string; runId: string; projectId?: string;
      action: 'pause' | 'resume' | 'stop' | 'supplement' | 'redirect' | 'cancelPending' | CouncilInvolvement; text?: string }
  | { op: 'setDecider'; enabled: boolean; revision: number }
  | { op: 'resumeLocalFiling' }
  | { op: 'setAutoOrganize'; enabled: boolean }
  | { op: 'addSuggestedProjects'; generation: string; groups: { name: string; projectId?: string; projectRevision?: number; sessions: { id: string; stamp: string }[] }[] }
  | { op: 'createFromSessions'; name: string; projectId?: string; projectRevision?: number; generation?: string; sessions: { id: string; stamp: string }[] }
  | { op: 'improvement'; id: string; revision: number; action: 'adopt' | 'withdraw' }
  | { op: 'enable'; enabled: boolean; automationDefaults?: true; automationRevision?: number }
  | { op: 'saveProject'; id?: string; revision?: number; name: string; description: string; goal: string; brief: string; paused: boolean }
  | { op: 'confirmFiling'; projectId: string; sessionId: string; stamp: string }
  | { op: 'assign'; sessionId: string; projectId: string | null; previousProjectId: string | null }
  | { op: 'participation'; id: string; revision: number; participation: CouncilParticipation }
  | { op: 'removeProject' | 'forgetEntry' | 'forgetMemory'; id: string; revision: number; projectId: string }
  | { op: 'saveEntry'; kind: 'idea'; text: string; projectId?: string }
  | { op: 'mark'; id: string; revision: number; seen?: boolean; pinned?: boolean; folded?: boolean }
  | { op: 'feedback'; sourceId: string; revision: number; buildId: string; text: string }
  | { op: 'resolveWork'; id: string; revision: number; outcome: 'delivered' | 'verified' | 'rework' | 'failed'; buildId: string; evidence: string; artifactId?: string; artifactDigest?: string }
  | { op: 'answer'; sessionId: string; questionId: string; selectedIds: string[]; text: string }
  | ({ op: 'snooze' } & CouncilAttention)
  | ({ op: 'phaseParticipation' } & CouncilPhasePreference)
  | { op: 'submit'; chatSource?: string; chatQuotes?: CouncilChatQuote[]; attachments?: { path: string; name: string; kind: 'image' | 'audio' | 'video' | 'file'; temporary?: boolean }[]; involvement?: CouncilInvolvement; projectId?: string; sessionId?: string; sessionStamp?: string; cwd?: string; text: string; intent: 'explore' | 'delegate'; accept: string; phase: CouncilPhase; model?: string; references?: CouncilReference[]; crossProject?: boolean }
  | { op: 'saveMemory'; memory: Omit<CouncilMemory, 'id' | 'revision' | 'state'> & { id?: string; revision?: number } }
  | { op: 'saveDuty'; duty: Pick<CouncilDuty, 'projectId' | 'title' | 'sourceId' | 'target' | 'check' | 'freshnessMs' | 'expiresAtMs'> & { id?: string; revision?: number } }
  | { op: 'controlDuty'; id: string; revision: number; action: 'activate' | 'pause' | 'resume' | 'end' }
  | { op: 'savePolicy'; policy: CouncilPolicy }
  | { op: 'trialControl'; id: string; revision: number; action: 'shadow' | 'start' | 'promote' | 'reject' | 'revoke' };
export type CouncilRequest = { op: 'status' } | { op: 'snapshot'; scopeId: string; projectId?: string; receiptIds?: string[]; historyPage?: number; ifSnapshot?: string }
  | { op: 'chatHistory'; scopeId: string; before?: number; query?: string; projectId?: string; day?: string; around?: string }
  | { op: 'discoverProjects'; scopeId: string; discoveryRevision?: number; includeProjectNames?: true; includeProjectHistory?: true; projectId?: string; projectRevision?: number; action: 'start' | 'poll' | 'restart' | 'skip'; generation: string; page?: number }
  | { op: 'preview'; scopeId: string; id: string; revision: number; artifactId: string }
  | { op: 'suggest'; intake?: CouncilIntake; automatic?: true; deciderRevision?: number; scopeId: string; text: string; phase: CouncilPhase; intent: 'explore' | 'delegate'; projectId?: string; references?: CouncilReference[] }
  | (CouncilMutation & { requestId: string; scopeId: string });

/** A tag is only a bandwidth hint. Never reuse data from another authority or
 * trust an unchanged response not tied to our exact base. */
export function councilReadPage(scopeId: string, projectId: string | undefined, historyPage: number, cached?: CouncilSnapshot) {
  const input: Extract<CouncilRequest, { op: 'snapshot' }> = { op: 'snapshot', scopeId, projectId };
  if (historyPage) input.historyPage = historyPage;
  if (cached?.snapshotTag && cached.scopeId === scopeId && cached.historyPage === historyPage) input.ifSnapshot = cached.snapshotTag;
  return input;
}

/** A scoped history read can paint the conversation while the host checks
 * sessions. It is never a cache base, receipt source or permission to send. */
export async function councilFetchPage(
  input: Extract<CouncilRequest, { op: 'snapshot' }>,
  cached: CouncilSnapshot | undefined,
  read: (request: CouncilRequest) => Promise<CouncilSnapshot>,
  showChat?: (preview: CouncilSnapshot) => void,
) {
  let pending = true;
  if (showChat && !cached && !input.projectId && !input.historyPage) {
    const loadChat = async () => {
      const { signedIn, enabled, scopeId, chat, policy } = await read({ op: 'chatHistory', scopeId: input.scopeId });
      if (!pending || signedIn !== true || enabled !== true || scopeId !== input.scopeId
          || !chat || !Array.isArray(chat.messages)) return;
      // Only the conversation is displayable. Links, receipts, membership
      // and capabilities must come from the separately verified board.
      const messages = chat.messages.map(message => ({ ...message, cards: undefined }));
      showChat({ signedIn, enabled, scopeId, policy, chat: { ...chat, messages }, agentAvailable: false,
        projects: [], sessions: [], entries: [], receipts: [], duties: [], incidents: [], memories: [], trials: [], models: [] });
    };
    void loadChat().catch(() => { /* Optional read: the snapshot owns errors and recovery. */ });
  }
  try {
    return councilResolvePage(input, await read(input), cached);
  } finally {
    pending = false;
  }
}

export function councilResolvePage(input: Extract<CouncilRequest, { op: 'snapshot' }>, reply: CouncilSnapshot, cached?: CouncilSnapshot) {
  if (!reply.unchanged && !reply.retained) return reply;
  if (!cached || !reply.enabled || !reply.signedIn || reply.scopeId !== input.scopeId || cached.scopeId !== input.scopeId
    || !input.ifSnapshot || input.ifSnapshot !== cached.snapshotTag || !reply.snapshotTag) throw new Error('COUNCIL_STALE');
  if (reply.unchanged) {
    if (input.ifSnapshot !== reply.snapshotTag || reply.retained) throw new Error('COUNCIL_STALE');
    return cached;
  }
  const before = input.ifSnapshot.split('.');
  const after = reply.snapshotTag.split('.');
  const retained = reply.retained;
  if (before.length !== 4 || after.length !== 4 || !Array.isArray(retained) || retained.length > 3
    || reply.historyPage !== cached.historyPage) throw new Error('COUNCIL_STALE');
  const result = { ...reply };
  delete result.retained;
  for (const key of retained) {
    const position = ['sessions', 'projects', 'entries'].indexOf(key) + 1;
    if (!position || !before[position] || before[position] !== after[position] || reply[key].length) throw new Error('COUNCIL_STALE');
    Object.assign(result, { [key]: cached[key] });
  }
  return result;
}

/** Display only the host's measured arms. Missing cost is not zero, and a
 * completed trial is not a permanent policy or a product-quality verdict. */
export function councilComparison(item: CouncilImprovement, zh: boolean): string[] {
  if (!item.version) return [];
  const say = (cn: string, en: string) => zh ? cn : en;
  const reasons = {
    expired: say('已到期', 'Expired'), withdrawn: say('已撤回', 'Withdrawn'), invalidated: say('依据已失效', 'Evidence no longer available'),
    failed: say('结果变差，已停止', 'Stopped after a setback'), healthy: say('本轮未发现退步', 'No regression observed'), inconclusive: say('证据不足，暂不推广', 'Inconclusive, no rollout'),
  };
  const result = item.result ? reasons[item.result] : say('新旧方法轮流试，最多 6 次或 30 天', 'Alternate methods for up to 6 assignments or 30 days');
  const lines = [say(`第 ${item.version} 轮 · ${result}`, `Round ${item.version} · ${result}`)];
  for (const key of ['candidate', 'control'] as const) {
    const arm = item[key];
    if (!arm) continue;
    const name = key === 'candidate' ? say('新方法', 'New') : say('原方法', 'Original');
    const cost = arm.costMicros === null ? say('费用未齐', 'Cost incomplete') : say(`${arm.costMicros / 1e6} 积分`, `${arm.costMicros / 1e6} credits`);
    lines.push(say(`${name} ${arm.count} 次 · 核实 ${arm.verified} · 问题 ${arm.problems} · ${cost}`, `${name}: ${arm.count} · ${arm.verified} verified · ${arm.problems} issues · ${cost}`));
  }
  return lines;
}
