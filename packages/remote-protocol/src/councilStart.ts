import type { CouncilMutation, CouncilPhase, CouncilPolicy, CouncilQuestion, CouncilSession, CouncilSnapshot } from './council';

/** Practice data is deliberately not a session: it has no recipient or submit stamp. */
export function councilExamples(zh: boolean): CouncilQuestion[] {
  const say = (cn: string, en: string) => zh ? cn : en;
  return [
    {
      id: 'print', mode: 'single', title: say('春刊印多少本，哪家更划算？', 'Which printer costs less for our spring issue?'),
      context: say('两家印厂的起印费和单价不同。切换印量，再试着选一家。', 'The printers charge different setup and unit prices. Change the quantity, then try a choice.'),
      brief: {
        kind: 'estimate-v1', quantity: say('印量', 'Copies'), source: say('示例报价 · 不含运费', 'Sample quotes · before shipping'), unit: say('元', 'CNY'),
        levels: [100, 300, 600], series: [
          { id: 'pine', fixed: 120, each: 5, totals: [620, 1620, 3120] },
          { id: 'dusk', fixed: 600, each: 3, totals: [900, 1500, 2400] },
        ],
      },
      options: [
        { id: 'pine', label: say('青岚印厂', 'Pine Press'), note: say('起印费低，少量打样更省。', 'Lower setup cost for a short run.') },
        { id: 'dusk', label: say('暮色印厂', 'Dusk Press'), note: say('单价更低，超过 240 本更省。', 'Lower unit cost for runs over 240 copies.') },
      ],
    },
    {
      id: 'outing', mode: 'single', title: say('周六有雨，亲子活动怎么安排？', 'Rain on Saturday. What about family day?'),
      context: say('12 个家庭已报名。室内场地还空着，改期则要重新确认人数。', 'Twelve families signed up. There’s an indoor room available; a new date means checking attendance again.'),
      options: [
        { id: 'inside', label: say('照常办，改到室内', 'Move indoors'), note: say('时间不变，把自然观察换成手作课。', 'Keep the time and swap the nature walk for crafts.') },
        { id: 'later', label: say('延到下周', 'Wait a week'), note: say('保留户外体验，先征求家长意见。', 'Keep the walk and check with parents first.') },
      ],
    },
    {
      id: 'story', mode: 'single', kind: 'invitation', title: say('新一期播客，想用什么开场？', 'How should the next podcast open?'),
      context: say('这期聊城市里的老店。开头有 30 秒，可以先听街声，也可以直接听店主讲故事。', 'The episode visits a neighborhood shop. Start with 30 seconds of street sounds or go straight to the owner’s story.'),
      options: [
        { id: 'sound', label: say('街角的声音', 'Street sounds'), note: say('从卷帘门升起的声音开始，让听众走进店里。', 'Let the opening shutters bring listeners inside.') },
        { id: 'voice', label: say('店主的故事', 'The owner’s story'), note: say('从第一位客人说起，更快进入主题。', 'Start with the very first customer and get to the story faster.') },
      ],
    },
  ];
}

// Never infer membership from private message bodies. A title prefix is a stronger
// signal than a directory; do not group unrelated chats under a generic root.
export function councilProjectIdeas(snapshot: CouncilSnapshot) {
  const taken = new Set(snapshot.projects.map(p => p.name.trim().toLowerCase()));
  const seen = new Set(snapshot.projects.flatMap(p => p.sessionIds));
  const groups = new Map<string, { name: string; sessions: CouncilSession[] }>();
  for (const session of [...snapshot.sessions].sort((a, b) => b.updatedAtMs - a.updatedAtMs)) {
    if (!session.id || !councilSessionStamp(session) || seen.has(session.id) || session.question || !['idle', 'completed', 'failed'].includes(session.status)) continue;
    seen.add(session.id);
    const title = session.title.replace(/[\u200b-\u200f\u202a-\u202e\u2066-\u2069]/gu, '').replace(/\s+/gu, ' ').trim();
    if (!title || title === session.id || /^(新会话|未命名|new (chat|session)|untitled)$/iu.test(title)) continue;
    const topic = /^(?:【([^】]{2,32})】|\[([^\]]{2,32})\]|(.{2,32}?)(?:[：·｜|]|: | [-–—] ))/u.exec(title);
    const folder = session.cwd.split(/[\\/]/u).filter(Boolean).pop();
    const usable = folder && !/^(?:\..*|chat|desktop|documents|downloads|home|users|tmp|workspace[s]?|[A-Za-z]:|[a-f0-9-]{24,})$/iu.test(folder)
      && !/(?:^|[\\/])(?:[Uu]sers|home)[\\/][^\\/]+[\\/]?$|[\\/]workspaces[\\/]chat[\\/]/u.test(session.cwd);
    const label = topic?.[1] ?? topic?.[2] ?? topic?.[3] ?? (usable ? folder : title);
    const name = Array.from(label.trim()).slice(0, 40).join('');
    if (!name || taken.has(name.toLowerCase())) continue;
    const key = JSON.stringify([session.cwd, name.toLowerCase()]);
    const group = groups.get(key) ?? { name, sessions: [] as CouncilSession[] };
    if (group.sessions.length < 8) group.sessions.push(session);
    groups.set(key, group);
  }
  const ideas = [];
  for (const group of groups.values()) {
    const key = group.name.toLowerCase();
    if (taken.has(key)) continue;
    taken.add(key);
    ideas.push(group);
    if (ideas.length === 3) break;
  }
  return ideas;
}

export function councilSessionStamp(session: Pick<CouncilSession, 'submitStamp' | 'assignStamp'>): string | undefined {
  return session.submitStamp ?? session.assignStamp;
}

export function councilCreateProject(name: string, sessions: CouncilSession[]): Extract<CouncilMutation, { op: 'createFromSessions' }> {
  return { op: 'createFromSessions', name: name.trim(), sessions: sessions.map(s => ({ id: s.id, stamp: councilSessionStamp(s)! })) };
}

export function councilPhaseModel(policy: CouncilPolicy, phase: CouncilPhase): string {
  return policy.profiles.find(p => p.phases.includes(phase))?.model ?? '';
}

/** An explicit single-model assignment replaces only that phase, never the other roles or a retained model’s local restriction. */
export function councilSetPhaseModel(policy: CouncilPolicy, phase: CouncilPhase, model: string): CouncilPolicy {
  const profiles = policy.profiles.map(p => {
    const rest = p.phases.filter(x => x !== phase);
    return { ...p, phases: p.model === model ? [...rest, phase] : rest };
  }).filter(p => p.phases.length);
  if (model && !profiles.some(p => p.model === model)) profiles.push({ model, phases: [phase], localOnly: false });
  return { ...policy, mode: 'auto', profiles };
}

export function councilPolicyValid(policy: CouncilPolicy, models: string[]) {
  return (!policy.coordinatorModel || models.includes(policy.coordinatorModel))
    && (policy.mode !== 'auto' || policy.profiles.length > 0) && policy.profiles.length <= 64
    && policy.profiles.every(p => p.phases.length > 0 && models.includes(p.model));
}
