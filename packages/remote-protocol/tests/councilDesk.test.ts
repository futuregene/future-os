import { describe, expect, it } from 'vitest';
import type { CouncilEntry, CouncilSnapshot } from '../src/council';
import { councilAutomationNotice, councilAutoIntent, councilLocalIntent, councilProjectActivity, councilProjectList, councilReviewModel } from '../src/councilDesk';
import { councilOutcomes } from '../src/councilBrief';

const project = { id: 'p', name: 'Print', sessionIds: ['s'], revision: 2, paused: false, description: '', goal: '', brief: '', participation: 'delegate' as const };
const view: CouncilSnapshot = {
  autoIntent: true, scopeId: 'host', enabled: true, signedIn: true, agentAvailable: true,
  decider: { enabled: true, revision: 2 }, projects: [project], sessions: [], entries: [], models: [],
  receipts: [], trials: [], incidents: [], duties: [], memories: [],
  policy: { revision: 1, coordinatorModel: '', learning: 'observe', mode: 'fixed', profiles: [], frozen: false },
};
const entry: CouncilEntry = { id: 'w', kind: 'work', status: 'accepted', projectId: 'p', sessionId: 's', runId: 'r', revision: 1, updatedAtMs: 9, text: 'Print cover', title: 'Cover' };

describe('Council desk shortcuts', () => {
  it('orders a copy of the current host only, including activity outside the history window', () => {
    const data = { ...view, sessions: [{ id: 's', title: 'Cover', updatedAtMs: 6, cwd: '', status: 'idle' as const }],
      entries: [entry, { ...entry, folded: true, updatedAtMs: 99 }],
      projects: [project, { ...project, id: 'a', name: 'Atlas', sessionIds: [], lastActivityMs: 11 }, { ...project, id: 'b', name: 'Bike', sessionIds: ['b1', 'b2'] }] };
    expect(councilProjectActivity(data).get('p')).toBe(9);
    expect(councilProjectActivity({ ...data, entries: [] }).get('p')).toBe(6);
    expect(councilProjectList(data, 'recent').map(p => p.id)).toEqual(['a', 'p', 'b']);
    expect(councilProjectList(data, 'size').map(p => p.id)).toEqual(['b', 'p', 'a']);
    expect(councilProjectList(data, 'name').map(p => p.id)).toEqual(['a', 'b', 'p']);
    expect(data.projects[0]).toBe(project);
  });
  it('defaults to conversation count, breaking ties by the newest member conversation only', () => {
    const session = (id: string, updatedAtMs: number) => ({ id, updatedAtMs, title: id, cwd: '', status: 'idle' as const });
    const data = { ...view, sessions: [session('s', 4), session('z1', 1), session('z2', 7), session('solo', 20)],
      entries: [entry], projects: [
        { ...project, sessionIds: ['s', 'unloaded'], lastActivityMs: 30 },
        { ...project, id: 'solo', name: 'Atlas', sessionIds: ['solo'] },
        { ...project, id: 'z', name: 'Zebra', sessionIds: ['z1', 'z2'] },
      ] };
    expect(councilProjectList(data).map(p => p.id)).toEqual(['z', 'p', 'solo']);
    expect(councilProjectList(data, 'size').map(p => p.id)).toEqual(['z', 'p', 'solo']);
    expect(councilProjectList(data, 'recent').map(p => p.id)).toEqual(['p', 'solo', 'z']);
  });
  it('does not promote a live work item or its excerpt to a result', () => {
    const live = { ...entry, control: { version: 1, mode: 'delegate' as const, paused: false, phase: 'implement' as const, readOnly: false, active: true, events: [] } };
    const excerpt = { ...entry, id: 'excerpt', sourceId: 'w', status: 'saved' as const, kind: 'result' as const };
    expect(councilOutcomes([live, excerpt]).excerpts).toEqual([]);
    expect(councilOutcomes([{ ...live, status: 'delivered', evidence: 'draft', buildId: 'v1' }]).deliveries).toEqual([]);
  });
  it('does not require users to choose a mode before writing', () => {
    expect(councilLocalIntent('只记录这个想法：把封面换成风景')).toBe('idea');
    expect(councilLocalIntent('先聊方案，不要修改文件')).toBe('explore');
    expect(councilLocalIntent('Keep an eye on build health')).toBe('delegate');
    expect(councilLocalIntent('长期照看这个项目')).toBe('delegate');
    expect(councilLocalIntent('帮我写一份露营清单')).toBe('delegate');
  });
  it('does not carry authority or an old project suggestion over a scope or permission change', () => {
    const choice = { decider: true, intent: 'delegate' as const, projectId: 'p', reason: 'name' as const, alternatives: [] };
    const reply = { ...view, suggestion: choice };
    expect(councilAutoIntent(view, reply, 'Print')).toEqual({ intent: 'delegate', projectId: 'p' });
    for (const change of [{ signedIn: false }, { scopeId: 'other' }, { decider: { enabled: true, revision: 3 } },
      { projects: [{ ...project, paused: true }] }, { projects: [{ ...project, revision: 3 }] }, { projects: [] },
      { suggestion: { ...choice, sessionId: 's' } }, { suggestion: { ...choice, alternatives: ['a'] } },
      { suggestion: { ...choice, intent: undefined } }, { suggestion: { ...choice, decider: false } }]) {
      expect(councilAutoIntent(view, { ...reply, ...change }, 'Print')).toBeUndefined();
    }
    expect(councilAutoIntent(view, { ...reply, suggestion: { ...choice, intent: 'duty' } }, 'Print')).toBeUndefined();
    expect(councilAutoIntent(view, reply, '只讨论')).toBeUndefined();
    expect(councilAutoIntent(view, reply, 'Print', 'b')).toBeUndefined();
    expect(councilAutoIntent(view, undefined, 'Print')).toBeUndefined();
  });
  it('binds a local routing decision to its advertised source without requiring a cloud grant', () => {
    const local = { ...view, intake: 'local' as const, decider: { enabled: false, revision: 4 } };
    const suggestion = { intake: local.intake, intent: 'explore' as const, projectId: 'p', reason: 'none' as const, alternatives: [] };
    const answer = { ...local, suggestion };
    expect(councilAutoIntent(local, answer, 'Compare paper', undefined, 'local')).toEqual({ projectId: 'p', intent: 'explore' });
    expect(councilAutoIntent(local, answer, 'Compare paper')).toBeUndefined();
    expect(councilAutoIntent(local, { ...answer, intake: 'decider' }, 'Compare paper', undefined, 'local')).toBeUndefined();
    const rules = { ...local, intake: 'rules' as const };
    expect(councilAutoIntent(rules, { ...rules, suggestion: { ...suggestion, intake: 'rules', intent: 'delegate' } }, '只记录 Print', undefined, 'rules')).toEqual({ projectId: 'p', intent: 'idea' });
  });
  it('avoids non-chat routes and never substitutes another service for an active grant', () => {
    const models = ['codex-cli/app', 'future/decider', 'future/cli-1', 'future/image-2', 'future/gpt-6.3-astra'];
    expect(councilReviewModel({ ...view, models })).toBe('future/gpt-6.3-astra');
    models.pop();
    expect(councilReviewModel({ ...view, models })).toBeUndefined();
    models.push('future/flash');
    expect(councilReviewModel({ ...view, models })).toBe('future/flash');
    const reviewPolicy = { mode: 'execute', model: 'future/old' } as CouncilSnapshot['reviewPolicy'];
    expect(councilReviewModel({ ...view, models, reviewPolicy })).toBeUndefined();
  });
});

it('distinguishes legacy opt-outs, a missing pinned model and a temporarily empty host catalogue', () => {
  const policy = { mode: 'execute' as const, revision: 2, model: 'future/old', dailyLimit: 5, today: 0, examples: 0, learn: false, projectId: '' };
  const active = { ...view, automationRevision: 3, autoOrganize: true, reviewPolicy: policy, models: ['future/new'] };
  expect(councilAutomationNotice(view)).toBeUndefined();
  expect(councilAutomationNotice(active)).toBe('legacyGrant');
  expect(councilAutomationNotice({ ...active, models: [policy.model] })).toBeUndefined();
  expect(councilAutomationNotice({ ...active, reviewPolicy: { ...policy, managed: true, model: '' } })).toBe('waitingForModel');
  expect(councilAutomationNotice({ ...active, organizeLocalOnly: true })).toBe('legacyGrant');
});
