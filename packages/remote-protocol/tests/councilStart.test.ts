import { describe, expect, it } from 'vitest';
import type { CouncilPolicy, CouncilSession, CouncilSnapshot } from '../src/council';
import { councilEstimate } from '../src/council';
import { councilCreateProject, councilExamples, councilPhaseModel, councilPolicyValid, councilProjectIdeas, councilSessionStamp, councilSetPhaseModel } from '../src/councilStart';

const policy: CouncilPolicy = { revision: 4, mode: 'fixed', profiles: [], coordinatorModel: '', learning: 'off', frozen: false };
const session: CouncilSession = { id: 's', submitStamp: 'version', title: 'Spring: Cover', cwd: '/work/press', status: 'completed', updatedAtMs: 1 };
const base: CouncilSnapshot = { signedIn: true, enabled: true, agentAvailable: true, scopeId: 'host', sessions: [], projects: [], entries: [], memories: [], duties: [], receipts: [], incidents: [], trials: [], policy, models: [] };

describe('Council first visit', () => {
  it('offers three bilingual, independently resettable, recipient-free examples with checked arithmetic', () => {
    const zh = councilExamples(true);
    const en = councilExamples(false);
    expect(zh).toHaveLength(3);
    expect(zh.map(q => q.id)).toEqual(en.map(q => q.id));
    expect(zh[1]!.title).not.toBe(en[1]!.title);
    for (const set of [zh, en]) {
      expect(councilEstimate(set[0]!)?.series.map(r => r.totals[2])).toEqual([3120, 2400]);
      expect(set.every(q => q.options.length >= 2 && !('sessionId' in q))).toBe(true);
    }
    zh[0]!.options.length = 0;
    expect(councilExamples(true)[0]!.options).toHaveLength(2);
  });

  it('ranks by recency, groups a title topic only within a workspace and never sends the source text', () => {
    const sessions = [session, { ...session, id: 'other', cwd: '/else' }, { ...session, id: 'two', title: '[Spring] Layout', updatedAtMs: 3 },
      { ...session, id: 'three', title: '【New shop】Open', updatedAtMs: 2 }, { ...session, id: 'four', title: 'Logo' }, { ...session, id: 'five', title: 'Fifth · sample' }];
    const ideas = councilProjectIdeas({ ...base, sessions });
    expect(ideas.map(x => x.name)).toEqual(['Spring', 'New shop', 'press']);
    expect(councilCreateProject('  My issue ', ideas[0]!.sessions)).toEqual({ op: 'createFromSessions', name: 'My issue', sessions: [{ id: 'two', stamp: 'version' }, { id: 's', stamp: 'version' }] });
    expect(sessions[0]!.id).toBe('s');
  });

  it('leaves owned, busy, stale, untitled and duplicate rows alone; avoids anonymous workspace names', () => {
    const sessions: CouncilSession[] = [session, { ...session, id: '' }, { ...session, id: 'unstamped', submitStamp: undefined },
      { ...session, id: 'busy', status: 'running' }, { ...session, id: 'q', question: councilExamples(true)[0] },
      { ...session, id: 'blank', title: '  ' }, { ...session, id: 'id', title: 'id' }, { ...session, id: 'default', title: 'New chat' },
      { ...session, id: 'owned' }, { ...session, id: 'windows', cwd: 'C:\\Work\\Book', title: 'Index' },
      { ...session, id: 'chat', cwd: '/Users/u/.future/workspaces/chat/xyz', title: '  Field   notes' }, { ...session, id: 'chat' }];
    expect(councilProjectIdeas({ ...base, sessions, projects: [{ name: 'spring', sessionIds: ['owned'], id: 'p', revision: 1, brief: '', goal: '', description: '', participation: 'lead', paused: false }] }).map(i => i.name)).toEqual(['Book', 'Field notes']);
    expect(councilProjectIdeas({ ...base, sessions: Array.from({ length: 10 }, (_, i) => ({ ...session, id: String(i) })) })[0]!.sessions).toHaveLength(8);
    expect(councilProjectIdeas(base)).toEqual([]);
  });

  it('organizes and creates from an assignment-only revision', () => {
    const assigned: CouncilSession = { ...session, submitStamp: undefined, assignStamp: 'assign' };
    const busy: CouncilSession = { ...session, id: 'busy', submitStamp: undefined, assignStamp: undefined };
    const ideas = councilProjectIdeas({ ...base, sessions: [assigned, busy] });
    expect(ideas.map(i => i.name)).toEqual(['Spring']);
    expect(councilCreateProject('My issue', ideas[0]!.sessions)).toEqual({ op: 'createFromSessions', name: 'My issue', sessions: [{ id: 's', stamp: 'assign' }] });
    expect(councilSessionStamp(assigned)).toBe('assign');
    expect(councilSessionStamp({ ...assigned, submitStamp: 'submit' })).toBe('submit');
  });

  it('keeps other roles, restrictions and revision intact and rejects unavailable or empty choices', () => {
    const config: CouncilPolicy = { ...policy, profiles: [{ model: 'one', phases: ['review', 'plan'], localOnly: true }, { model: 'two', phases: ['plan'], localOnly: false }] };
    expect(councilPhaseModel(policy, 'review')).toBe('');
    const next = councilSetPhaseModel(config, 'plan', 'three');
    expect(next).toEqual({ ...policy, mode: 'auto', profiles: [{ model: 'one', phases: ['review'], localOnly: true }, { model: 'three', phases: ['plan'], localOnly: false }] });
    expect(councilPhaseModel(config, 'plan')).toBe('one');
    expect(councilSetPhaseModel(next, 'plan', 'one').profiles).toEqual(config.profiles.slice(0, 1));
    expect(councilPhaseModel(councilSetPhaseModel(next, 'plan', ''), 'plan')).toBe('');
    expect(councilPolicyValid(policy, [])).toBe(true);
    expect(councilPolicyValid({ ...policy, mode: 'auto' }, [])).toBe(false);
    expect(councilPolicyValid({ ...policy, coordinatorModel: 'absent' }, [])).toBe(false);
    expect(councilPolicyValid(next, ['one'])).toBe(false);
    expect(councilPolicyValid(next, ['one', 'three'])).toBe(true);
    expect(councilPolicyValid({ ...policy, profiles: [{ model: 'one', phases: [], localOnly: false }] }, ['one'])).toBe(false);
  });
});
