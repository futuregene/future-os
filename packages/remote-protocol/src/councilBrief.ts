import type { CouncilDuty, CouncilEntry, CouncilPhase, CouncilQuestion, CouncilSession, CouncilSnapshot } from './council';

/** The native clients share the story and its meaning, not a webview or a timer. */
export const councilTourKey = 'futureos.council.intro.1';

export function councilTour(zh: boolean) {
  const say = (cn: string, en: string) => zh ? cn : en;
  return [
    {
      key: 'start',
      title: say('事情交给我，时间留给你。', 'Hand off the work. Keep your time.'),
      body: say('军机处帮你照看几件事，把需要你拿主意的放在一起。想亲自做的部分，随时可以接回来。', 'Council keeps an eye on your projects and brings decisions to you. Take back the parts you enjoy at any time.'),
      example: say('为春刊选一张封面', 'Pick a cover for the spring issue'),
      action: say('先说说你想做什么', 'Start with what you want'),
    },
    {
      key: 'brief',
      title: say('一张奏折，讲清一件事', 'One brief, one decision'),
      body: say('打开奏折，看为什么要选、各有什么代价。想看前因后果，可以去原会话，再回到这里。选好后，点提交才会发出。', 'Open a brief to compare options. Visit the conversation for details, then come right back. Your choice stays a draft until you submit.'),
      example: say('印 600 本，哪种方案更合适？', 'Which option works for 600 copies?'),
      action: say('先试算，再选择', 'Compare before choosing'),
    },
    {
      key: 'project',
      title: say('把相关的事放在一起', 'Keep related work together'),
      body: say('在「项目」里看目标、记下重要决定。你可以和助手一起想方案，把具体制作交给它。', 'Open Projects to set a goal and remember decisions. You can plan together and hand off production.'),
      example: say('春刊 · 先看样刊，不直接付印', 'Spring issue · Proof before printing'),
      action: say('选你想参与的部分', 'Choose where to join in'),
    },
    {
      key: 'watch',
      title: say('不用一直盯着进度', 'No need to keep checking'),
      body: say('「运行中」告诉你哪些事还在做。想长期照看一件事，先定好看什么、看到哪天，再开启。没有新消息，不代表一切正常。', 'Activity shows work in progress. For ongoing checks, choose what to watch and when to stop, then turn them on. Missing reports are not an all-clear.'),
      example: say('印前检查 · 还没收到报告', 'Print check · Waiting for a report'),
      action: say('随时可以暂停', 'Pause at any time'),
    },
    {
      key: 'result',
      title: say('看过成果，再说好不好', 'Review the actual result'),
      body: say('点开成果，对照原来的要求。哪里不合适，就在这一版上留言。想知道助手建议怎么改进工作方式，可以看「分工与改进」。', 'Open a result and check it against your request. Leave feedback on that version. Look in the work settings for suggested improvements.'),
      example: say('第三版 · 把标题再放大一点', 'Third proof · Make the title larger'),
      action: say('从今天的奏折开始', 'Start with today’s briefs'),
    },
  ] as const;
}

export function councilIsDelivery(entry: CouncilEntry) {
  return (entry.kind === 'work' || entry.kind === 'result')
    && (entry.status === 'delivered' || entry.status === 'verified')
    && !!entry.buildId?.trim() && !!entry.evidence?.trim();
}

export function councilNeedsAttention(duty: CouncilDuty) {
  return duty.state === 'expired' || (duty.state === 'active' && (duty.coverage !== 'fresh' || duty.health !== 'healthy'));
}

/** Only edits a draft. Reject stale input instead of silently accepting a subset. */
export function councilPick(q: CouncilQuestion, selectedIds: string[], id: string): string[] {
  const ids = new Set(q.options.map(option => option.id));
  if (ids.size !== q.options.length || !ids.has(id) || selectedIds.some(item => !ids.has(item))) return selectedIds;
  if (selectedIds.includes(id)) return selectedIds.filter(item => item !== id);
  return q.mode === 'multi' ? [...selectedIds, id] : [id];
}

/** Do not infer context from recency, a matching title, or a different run.
 * Focus routes can outlive the projection; never mix two versions on refresh. */
export function councilBrief(view: CouncilSnapshot, session: CouncilSession): {
  sourceTitle: string; projectName?: string; request?: string; accept?: string;
  background?: string; goal?: string; brief?: string; phase?: CouncilPhase;
  kind: 'decision' | 'invitation'; dueMs?: number;
} {
  const blank = { sourceTitle: session.title, kind: 'decision' as const };
  const q = session.question;
  if (!view.enabled || !view.signedIn || !view.scopeId || !q?.id || session.status !== 'waiting') return blank;
  const live = view.sessions.filter(s => s.id === session.id);
  if (live.length !== 1 || live[0]!.status !== 'waiting' || live[0]!.question?.id !== q.id || live[0]!.runId !== session.runId) return blank;
  const owners = view.projects.filter(p => p.sessionIds.includes(session.id));
  if (owners.length > 1) return blank;
  const project = owners[0];
  const works = session.runId ? view.entries.filter(e => e.kind === 'work' && e.runId === session.runId && e.sessionId === session.id && e.projectId === project?.id) : [];
  const work = works.length === 1 ? works[0] : undefined;
  const reminder = view.attention?.find(a => a.sessionId === session.id && a.questionId === q.id);
  const phase = q.phase;
  const preference = phase && project && view.phasePreferences?.find(p => p.phase === phase && p.projectId === project.id);
  const kind = q.kind ?? reminder?.kind ?? ((preference?.participation ?? project?.participation) === 'explore' ? 'invitation' : 'decision');
  const seen = new Set([q.title.trim(), q.context.trim(), session.title.trim()]);
  function distinct(value?: string) {
    const s = value?.trim();
    if (!s || seen.has(s)) return undefined;
    seen.add(s);
    return s;
  }
  return {
    sourceTitle: session.title,
    projectName: project?.name,
    request: distinct(work?.text),
    accept: distinct(work?.accept),
    background: distinct(q.background),
    goal: distinct(project?.goal),
    brief: distinct(project?.brief),
    phase, kind, dueMs: reminder?.dueMs,
  };
}

/** Only open the exact work's outstanding question. Without a project, a
 * current accepted dispatch can still be waiting for input, but a historical
 * delivery must not acquire a question merely because its project disappeared. */
export function councilWaitingSession(view: CouncilSnapshot, entry: CouncilEntry) {
  if (entry.kind !== 'work' || !entry.sessionId || !entry.runId || (!entry.projectId && entry.status !== 'accepted')) return;
  const matches = view.sessions.filter(item => item.id === entry.sessionId);
  if (matches.length !== 1) return;
  const session = matches[0]!;
  if (session.runId !== entry.runId || session.status !== 'waiting' || !session.question?.id || !session.question.options.length) return;
  const owners = view.projects.filter(project => project.sessionIds.includes(session.id));
  if (owners.length <= 1 && owners[0]?.id === entry.projectId) return session;
}

/** Same priority on a phone and a desktop. A tied pair keeps catalogue order. */
export function councilBriefOrder(aDue: number | undefined, aInvite: boolean, bDue: number | undefined, bInvite: boolean) {
  return (aDue ?? Infinity) - (bDue ?? Infinity) || Number(aInvite) - Number(bInvite);
}
