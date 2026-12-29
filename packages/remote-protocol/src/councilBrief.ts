import type { CouncilDuty, CouncilEntry, CouncilPhase, CouncilQuestion, CouncilSession, CouncilSnapshot } from './council';

/** Council's folded brief, in a 24-unit view box. The title slip is a cutout,
 * not a white rectangle: native and desktop surfaces supply their own ink. */
export const councilMark = {
  pages: 'M2 6.8 6.4 4.2l4.4 2.6 4.4-2.6v13.2L10.8 20l-4.4-2.6L2 20ZM6.4 4.2v13.2m4.4-10.6V20',
  cover: 'M14.45 4.2q0-1 .98-.74l6.63 2.62q.74.29.74 1.08V19.7q0 1.45-1.3.96l-7.05-2.79ZM18.35 7.55l2.1.82v6.1l-2.1-.82Z',
  stroke: 1.65,
} as const;

/** Seen is per reader, not an answer, host mutation or delivery receipt. */
export function councilNewBriefs(keys: string[] | undefined, seen: string[]): boolean {
  const known = new Set(seen);
  return !!keys?.some(key => !!key && !known.has(key));
}

export function councilSeenBriefs(keys: string[], seen: string[]): string[] {
  // Recent views go first, including already-seen questions that remain open.
  return [...new Set([...keys, ...seen].filter(Boolean))].slice(0, 512);
}

/** Shared copy for the six live controls. Each surface owns its anchors. */
export const councilTourKey = 'futureos.council.tips.1';

export function councilTour(zh: boolean, mobile = false) {
  const say = (cn: string, en: string) => zh ? cn : en;
  return [
    {
      key: 'start',
      title: say('事情交给我，时间留给你。', 'Hand off the work. Keep your time.'),
      body: say('告诉助手你想要什么结果、有哪些限制。日常细节交给助手，重要取舍由你决定。', 'Describe the result you want and any limits. Your assistant handles routine details and leaves important decisions to you.'),
    },
    {
      key: 'compose',
      title: say('从这里交代一件事', 'Start with a request'),
      body: mobile
        ? say('试着写「帮我比较两份报价」。也可以直接说「只讨论」或「只记录」。', 'Try “Compare two quotes for me.” You can also say “Just discuss” or “Just save a note.”')
        : say('比如「帮我比较两份报价，先别下单」。说清需要什么，发出前看一眼交给了谁。', 'Try “Compare two quotes, but don’t order yet.” Check the destination before sending.'),
    },
    {
      key: 'brief',
      title: mobile ? say('打开待办，看看怎么选', 'Open a to-do to decide') : say('先看「待决定」', 'Start with Decision cards'),
      body: mobile
        ? say('先看各个方案的差别。想了解来龙去脉，可以去原会话再回来。选项会留着，点提交才发出。', 'Compare options or visit the conversation for details. Your choice stays here when you return. Only Submit sends it.')
        : say('「一起选」是邀请，可以跳过。点卡片看详情，提交才会送出。事情多时，点「逐件看」。', 'Invitations are optional. Open a card for details. Only Send answer submits your choice. Use Review one by one to focus.'),
    },
    {
      key: 'project',
      title: say('让助手记住项目约定', 'Keep project decisions together'),
      body: say('在「项目」里写下目标，把下次还要用的决定存进记忆。换个会话，也不用从头讲起。', 'Set a goal in Projects and save decisions in memory so the next conversation can pick up where you left off.'),
    },
    {
      key: 'watch',
      title: say('在这里看成果', 'Find your results here'),
      body: say('打开「成果」看交付的内容和版本。助手的回复摘录会单独列出，不用逐条确认。需要改变方向时，再到「运行中」找这件事。', 'Open Results to see deliveries and versions. Reply excerpts are separate and need no sign-off. Use Activity if you need to change course.'),
    },
    {
      key: 'more',
      title: say('按你的方式一起工作', 'Choose how to work together'),
      body: mobile
        ? say('在「军机处设置」管理这台电脑的授权。想再看一遍提示，选「军机处使用指南」。', 'Manage permissions for this computer in Council settings. Choose Council guide to replay these tips.')
        : say('点齿轮打开「设置 → 军机处」，查看这台电脑的授权。想再看一遍提示，点旁边的问号。', 'Open Settings → Council to check permissions for this computer. Use the question mark nearby to replay these tips.'),
    },
  ] as const;
}

export function councilIsDelivery(entry: CouncilEntry) {
  return (entry.kind === 'work' || entry.kind === 'result')
    && (entry.status === 'delivered' || entry.status === 'verified')
    && !!entry.buildId?.trim() && !!entry.evidence?.trim();
}

export type CouncilResultHistory = Pick<CouncilSnapshot, 'scopeId' | 'entries' | 'sessions'>;

/** Keep only the source conversations needed by the accumulated records. */
export function councilResultHistory({ scopeId, entries, sessions }: CouncilSnapshot): CouncilResultHistory {
  const sources = new Set(entries.map(row => row.sessionId));
  return { scopeId, entries, sessions: sessions.filter(row => sources.has(row.id)) };
}

/** Display projection only. Keep the original page for conditional reads. A
 * fresh copy replaces repeated context, but ambiguous IDs within one page
 * must remain ambiguous to the outcome and preview checks. */
export function councilResultWindow(page: CouncilSnapshot, prior?: CouncilResultHistory): CouncilSnapshot {
  if (!prior || prior.scopeId !== page.scopeId || !page.enabled || !page.signedIn) return page;
  function combine<T extends { id: string }>(previous: T[], current: T[]) {
    const rows = new Map<string, T[]>();
    for (const row of previous) {
      const group = rows.get(row.id);
      if (group) group.push(row);
      else rows.set(row.id, [row]);
    }
    // Clear the older copies without changing their position among ties.
    for (const row of current) rows.set(row.id, []);
    for (const row of current) rows.get(row.id)!.push(row);
    return Array.from(rows.values()).flat();
  }
  return { ...page, snapshotTag: undefined, entries: combine(prior.entries, page.entries), sessions: combine(prior.sessions, page.sessions) };
}

/** One host snapshot at a time. Never join different computers by a local ID.
 * An assistant excerpt is useful reading, not proof of delivery or acceptance. */
export function councilOutcomes(entries: readonly CouncilEntry[]) {
  const unique = new Map<string, CouncilEntry | null>();
  const continued = new Set<string>();
  for (const row of entries) {
    unique.set(row.id, unique.has(row.id) ? null : row);
    if (row.kind === 'work' && row.sourceId) continued.add(row.sourceId);
  }
  // History remains navigable from its original chat turn. In Results, a
  // published series has one card, even across accumulated history pages.
  // Never infer lineage from a conversation, title, or arrival order.
  const latest = new Map<string, number>();
  const key = (e: CouncilEntry) => JSON.stringify([e.projectId, e.sessionId, e.series?.id]);
  for (const row of entries) {
    const s = row.series;
    if (row.kind === 'work' && s?.id && row.sessionId && !row.folded && !row.control?.active && unique.get(row.id) === row
      && s.versions.some(v => v.workId === row.id && v.runId === row.runId && v.number === s.number)
      && (councilIsDelivery(row) || (row.status === 'accepted' && row.artifacts?.length))) {
      latest.set(key(row), Math.max(s.number, latest.get(key(row)) ?? 0));
    }
  }
  for (const row of entries) {
    if (row.series && row.series.number < (latest.get(key(row)) ?? 0)) continued.add(row.id);
    const base = row.unchangedFrom && unique.get(row.unchangedFrom);
    if (base && base.series && latest.has(key(base)) && row.kind === 'work' && row.status === 'accepted'
      && base.sessionId === row.sessionId && base.projectId === row.projectId && base.id !== row.id) continued.add(row.id);
  }
  const deliveries: CouncilEntry[] = [];
  const excerpts: CouncilEntry[] = [];
  const previews: CouncilEntry[] = [];
  for (const entry of entries) {
    if (!entry.id || unique.get(entry.id) !== entry || entry.folded || entry.control?.active || continued.has(entry.id)) continue;
    if (councilIsDelivery(entry)) {
      deliveries.push(entry);
      continue;
    }
    // An image or formatted reply may have no safe plain excerpt. Keep the
    // original work as the target for the host's version-checked preview, not
    // a synthetic delivery, and do not fetch the contents while browsing.
    if (entry.kind === 'work' && entry.status === 'accepted' && entry.sessionId && entry.runId
      && entry.artifacts?.some(a => a.id.trim() && a.title.trim())) {
      previews.push(entry);
    }
    if (entry.kind !== 'result' || entry.status !== 'saved' || !entry.text.trim()
      || !entry.sourceId || !entry.runId || !entry.sessionId || continued.has(entry.sourceId)) continue;
    const source = unique.get(entry.sourceId);
    if (source?.series && latest.has(key(source))) continue;
    if (source?.kind === 'work' && !source.folded && !source.control?.active && source.status === 'accepted'
      && source.sessionId === entry.sessionId && source.runId === entry.runId
      && source.projectId === entry.projectId) excerpts.push(entry);
  }
  const newest = (a: CouncilEntry, b: CouncilEntry) => b.updatedAtMs - a.updatedAtMs;
  const summarized = new Set(excerpts.map(e => e.sourceId));
  return {
    deliveries: deliveries.sort(newest),
    excerpts: excerpts.sort(newest),
    previews: previews.filter(e => !summarized.has(e.id)).sort(newest),
  };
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
