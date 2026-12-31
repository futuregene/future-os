import type { CouncilIntake, CouncilIntent, CouncilProject, CouncilSnapshot } from './council';

/** Compare within a single computer. A busy namesake on a different computer
 * must never change this project's rank. Older hosts have no ledger aggregate. */
export function councilProjectActivity(view: CouncilSnapshot, source: 'all' | 'sessions' = 'all'): Map<string, number> {
  const sessions = new Map(view.sessions.map(s => [s.id, s.updatedAtMs]));
  const byProject = new Map<string, number>();
  for (const p of view.projects) {
    let latest = source === 'sessions' ? 0 : p.lastActivityMs ?? 0;
    for (const id of p.sessionIds) latest = Math.max(latest, sessions.get(id) ?? 0);
    byProject.set(p.id, latest);
  }
  if (source === 'sessions') return byProject;
  for (const e of view.entries) {
    if (e.projectId && byProject.has(e.projectId) && !e.folded) {
      byProject.set(e.projectId, Math.max(e.updatedAtMs, byProject.get(e.projectId)!));
    }
  }
  return byProject;
}

export function councilProjectList(view: CouncilSnapshot, order: 'recent' | 'name' | 'size' = 'size'): CouncilProject[] {
  const activity = order === 'name' ? undefined : councilProjectActivity(view, order === 'size' ? 'sessions' : 'all');
  return [...view.projects].sort((a, b) => {
    const size = order === 'size' ? b.sessionIds.length - a.sessionIds.length : 0;
    const latest = activity ? activity.get(b.id)! - activity.get(a.id)! : 0;
    return size || latest || a.name.localeCompare(b.name) || a.id.localeCompare(b.id);
  });
}

/** Only explicit wording changes the normal local composer action. In
 * particular a request to discuss or take a note is not permission to edit. */
export function councilLocalIntent(text: string): CouncilIntent {
  const input = text.trim();
  if (/^(?:请|麻烦)?(?:你)?(?:帮我)?(?:只(?:要|需)?(?:记下|记录|记住|保存)|记个想法|记一下这个想法|备忘[:：]|想法[:：])|^(?:please )?(?:(?:just|only) (?:save|note|remember|record)\b|(?:idea|note to self):)/iu.test(input)) return 'idea';
  if (/(?:只讨论|先讨论|先聊|先别动|先别改|不要(?:改动|修改|动手|执行|写代码)|不用改|只分析|一起探索|先分析一下)|\b(?:(?:just|only) (?:discuss|explore|analyze)|discuss first|do not (?:edit|modify|change|execute)|don['’]t (?:edit|change|execute)|no changes)\b/iu.test(input)) return 'explore';
  return 'delegate';
}

/** No request ID, tools, workspace, existing conversation or model override
 * can be selected here. An explicit project can never be replaced. */
export function councilAutoIntent(snapshot: CouncilSnapshot, reply: CouncilSnapshot | undefined, text: string, projectId?: string, intake?: CouncilIntake): { intent: CouncilIntent; projectId?: string } | undefined {
  const choice = reply?.suggestion;
  const local = councilLocalIntent(text);
  const intent = intake === 'rules' ? local : choice?.intent;
  if (!text.trim() || !snapshot.enabled || !snapshot.signedIn || !snapshot.scopeId || !snapshot.autoIntent
    || !reply?.enabled || !reply.signedIn || reply.scopeId !== snapshot.scopeId || !reply.autoIntent
    || !choice || choice.intake !== intake || (intake && (snapshot.intake !== intake || reply.intake !== intake))
    || ((!intake || intake === 'decider') && (!snapshot.decider?.enabled || !reply.decider?.enabled || !choice.decider))
    || reply.decider?.revision !== snapshot.decider?.revision || reply.policy.revision !== snapshot.policy.revision
    || !intent || intent === 'duty' || !['delegate', 'idea', 'explore'].includes(intent)
    || choice.sessionId || !Array.isArray(choice.alternatives) || choice.alternatives.length || choice.reason === 'ambiguous'
    || (projectId && choice.projectId !== projectId)) return;
  if (choice.projectId !== undefined) {
    const id = choice.projectId;
    const before = snapshot.projects.find(p => p.id === id);
    const current = reply.projects.find(p => p.id === id);
    if (!id || !before || !current || before.paused || current.paused || before.revision !== current.revision || before.name !== current.name) return;
  }
  if (local !== 'delegate' && intent !== local) return;
  return { intent, projectId: choice.projectId };
}

/** Pick only for a new grant. An unavailable, previously approved reviewer
 * must not be silently replaced by a different paid service. */
export function councilReviewModel(view: CouncilSnapshot): string | undefined {
  const available = view.models.filter(model => model.length <= 103 && /^future\/[a-z0-9]+(?:[._-][a-z0-9]+)*$/i.test(model)
    && model.startsWith('future/') && !/[/._-](?:cli|decider|systemone)(?:$|[-._])/i.test(model));
  const policy = view.reviewPolicy;
  if (policy && policy.mode !== 'off') return available.find(model => model === policy.model);
  return available.find(model => model === 'future/gpt-6.3-astra') ?? available.find(model => !/[/._-](?:image|embed(?:ding)?|voice|audio|tts|rerank)(?:$|[-._])/i.test(model));
}

/** An upgrade is not consent. Don't imply a legacy restriction or a pinned
 * model has been replaced just because the host now supports one switch. */
export function councilAutomationNotice(view: CouncilSnapshot): 'legacyGrant' | 'waitingForModel' | undefined {
  if (view.automationRevision === undefined || !view.enabled) return;
  const policy = view.reviewPolicy;
  if (!view.decider?.enabled || !view.autoOrganize || view.organizeLocalOnly || policy?.mode !== 'execute') return 'legacyGrant';
  if (policy.managed) return policy.model ? undefined : 'waitingForModel';
  if (!view.models.includes(policy.model)) return 'legacyGrant';
}
