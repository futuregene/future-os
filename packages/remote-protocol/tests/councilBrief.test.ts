import { describe, expect, it } from 'vitest';
import type { CouncilEntry, CouncilEstimate, CouncilQuestion, CouncilSession, CouncilSnapshot } from '../src/council';
import { councilEstimate, councilFetchPage, councilReadPage, councilResolvePage } from '../src/council';
import { councilBrief, councilBriefOrder, councilNewBriefs, councilOutcomes, councilResultHistory, councilResultWindow, councilSeenBriefs, councilWaitingSession, councilIsDelivery, councilNeedsAttention, councilPick, councilTour, councilTourKey } from '../src/councilBrief';

const q: CouncilQuestion = { id: 'q', title: 'Paper?', context: 'Next issue', background: 'Use a print proof.', phase: 'plan', mode: 'single', options: [{ id: 'a', label: 'A' }, { id: 'b', label: 'B' }] };
const s: CouncilSession = { id: 's', runId: 'last', title: 'Pricing', cwd: 'studio', status: 'waiting', updatedAtMs: 10, question: q };
const entry: CouncilEntry = { id: 'w', revision: 1, title: 'Cover', text: 'Pick a finish', accept: 'Under budget', updatedAtMs: 1, projectId: 'p', sessionId: 's', runId: 'last', kind: 'work', status: 'accepted' };
const project = { id: 'p', name: 'Magazine', revision: 1, goal: 'Publish', brief: 'Print 500', description: '', sessionIds: ['s'], participation: 'decisions' as const, paused: false };
const view: CouncilSnapshot = { enabled: true, signedIn: true, scopeId: 'one', sessions: [s], projects: [project], entries: [entry], receipts: [], incidents: [], duties: [], memories: [], models: [], trials: [], agentAvailable: true, policy: { learning: 'off', frozen: false, mode: 'fixed', profiles: [], coordinatorModel: '', revision: 1 } };

describe('Council native brief contract', () => {
  it('joins result context without reusing the page tag or hiding ambiguous identities', () => {
    const previous = councilResultHistory({ ...view, sessions: [s, { ...s, id: 'unrelated' }] });
    const delivery = { ...entry, status: 'delivered' as const, revision: 2, evidence: 'Checked', buildId: 'r2' };
    const page = { ...view, historyPage: 1, snapshotTag: 'page-one', sessions: [], entries: [delivery] };
    const merged = councilResultWindow(page, previous);
    expect(merged.sessions).toEqual([s]);
    expect(merged.entries).toEqual([delivery]);
    expect(merged.snapshotTag).toBeUndefined();
    expect(page.snapshotTag).toBe('page-one');
    expect(councilResultWindow(page, { ...previous, scopeId: 'other' })).toBe(page);
    const ambiguous = councilResultWindow({ ...page, entries: [delivery, delivery] }, previous);
    expect(councilOutcomes(ambiguous.entries).deliveries).toEqual([]);
  });

  it('keeps a bounded seen history, not a count or a single last-read timestamp', () => {
    expect(councilNewBriefs(undefined, [])).toBe(false);
    expect(councilNewBriefs([''], [])).toBe(false);
    const previous = ['a', 'b'];
    const seen = councilSeenBriefs(['c', 'b', 'c'], previous);
    expect(seen).toEqual(['c', 'b', 'a']);
    expect(previous).toEqual(['a', 'b']);
    expect(councilNewBriefs(['a', 'b'], seen)).toBe(false);
    expect(councilNewBriefs(['a', 'd'], seen)).toBe(true);
    const many = councilSeenBriefs(['last'], Array.from({ length: 520 }, (_, i) => String(i)));
    expect(many).toHaveLength(512);
    expect(many[0]).toBe('last');
  });

  it('keeps the same user journey in both languages', () => {
    expect(councilTourKey).toBeTruthy();
    const en = councilTour(false);
    const zh = councilTour(true);
    expect(en.map(x => x.key)).toEqual(['start', 'compose', 'brief', 'project', 'watch', 'more']);
    expect(zh.map(x => x.key)).toEqual(en.map(x => x.key));
    for (const cn of [true, false]) {
      const phone = councilTour(cn, true);
      expect(phone.map(x => x.key)).toEqual(en.map(x => x.key));
      expect(phone[1].body).not.toBe(councilTour(cn)[1].body);
      expect(phone[5].body).toContain(cn ? '军机处使用指南' : 'Council guide');
    }
    expect(zh[4].body).toContain('成果');
    expect(en[4].body).toContain('Results');
    expect(zh[0].title).toBe('事情交给我，时间留给你。');
    en.forEach((step, i) => expect(step.body).not.toBe(zh[i]!.body));
  });
  it('never treats picking or an estimate as submission', () => {
    expect(councilPick(q, [], 'b')).toEqual(['b']);
    expect(councilPick(q, ['a'], 'b')).toEqual(['b']);
    expect(councilPick(q, ['a'], 'a')).toEqual([]);
    expect(councilPick({ ...q, mode: 'multi' }, ['a'], 'b')).toEqual(['a', 'b']);
    expect(councilPick(q, ['a'], 'x')).toEqual(['a']);
    expect(councilPick(q, ['x'], 'a')).toEqual(['x']);
    expect(councilPick({ ...q, options: [q.options[0]!, q.options[0]!] }, [], 'a')).toEqual([]);
  });
  it('returns a usable summary with current evidence only', () => {
    expect(councilBrief(view, s)).toEqual({ sourceTitle: 'Pricing', projectName: 'Magazine', request: 'Pick a finish', accept: 'Under budget', goal: 'Publish', brief: 'Print 500', background: q.background, phase: 'plan', kind: 'decision' });
    const reminder = { sessionId: 's', questionId: 'q', untilMs: 1, kind: 'decision' as const, dueMs: 3 };
    const pref = { projectId: 'p', phase: 'plan' as const, revision: 1, participation: 'explore' as const };
    const overrides = { ...view, phasePreferences: [{ ...pref, projectId: 'other' }, { ...pref, phase: 'review' as const }, pref] };
    expect(councilBrief(overrides, s).kind).toBe('invitation');
    expect(councilBrief({ ...overrides, attention: [{ ...reminder, sessionId: 'x' }, { ...reminder, questionId: 'old' }, reminder] }, s)).toMatchObject({ kind: 'decision', dueMs: 3 });
    const explicit: CouncilSession = { ...s, question: { ...q, kind: 'invitation', phase: undefined, background: q.title } };
    expect(councilBrief({ ...view, sessions: [explicit] }, explicit).kind).toBe('invitation');
    expect(councilBrief({ ...view, sessions: [explicit] }, explicit).background).toBeUndefined();
    expect(councilBrief({ ...view, projects: [{ ...project, participation: 'explore' }] }, s).kind).toBe('invitation');
    expect(councilBrief({ ...view, projects: [] }, s).goal).toBeUndefined();
    expect(councilBrief({ ...view, entries: [entry, entry] }, s).request).toBeUndefined();
    const unbound = { ...s, runId: undefined };
    expect(councilBrief({ ...view, sessions: [unbound] }, unbound).request).toBeUndefined();
    for (const change of [{ kind: 'feedback' as const }, { runId: 'yesterday' }, { projectId: 'p2' }, { sessionId: 'x' }]) {
      expect(councilBrief({ ...view, entries: [{ ...entry, ...change }] }, s).request).toBeUndefined();
    }
  });
  it('does not cross a changed authority, approval, owner or turn', () => {
    for (const patch of [{ enabled: false }, { signedIn: false }, { scopeId: '' }, { sessions: [] }, { sessions: [s, s] }, { projects: [project, project] }, { sessions: [{ ...s, status: 'approval' as const }] }, { sessions: [{ ...s, runId: 'x' }] }, { sessions: [{ ...s, question: undefined }] }]) {
      expect(councilBrief({ ...view, ...patch }, s)).toEqual({ sourceTitle: s.title, kind: 'decision' });
    }
    expect(councilBrief(view, { ...s, question: undefined }).projectName).toBeUndefined();
    expect(councilBrief(view, { ...s, status: 'approval' }).projectName).toBeUndefined();
  });
  it('distinguishes a delivered version from a report or monitoring gap', () => {
    const result = { ...entry, buildId: 'v', evidence: 'proof', status: 'verified' as const };
    expect(councilIsDelivery(result)).toBe(true);
    expect(councilIsDelivery({ ...result, kind: 'result', status: 'delivered' })).toBe(true);
    expect(councilIsDelivery(entry)).toBe(false);
    expect(councilIsDelivery({ ...result, buildId: '' })).toBe(false);
    expect(councilIsDelivery({ ...result, evidence: undefined })).toBe(false);
    expect(councilIsDelivery({ ...result, kind: 'idea' })).toBe(false);
    const duty = { id: 'd', projectId: 'p', revision: 1, title: 'Watch', sourceId: 's', target: 't', check: 'test', freshnessMs: 10, expiresAtMs: 100, state: 'active', health: 'healthy', coverage: 'fresh' } as const;
    expect(councilNeedsAttention(duty)).toBe(false);
    expect(councilNeedsAttention({ ...duty, coverage: 'missing' })).toBe(true);
    expect(councilNeedsAttention({ ...duty, health: 'suspect' })).toBe(true);
    expect(councilNeedsAttention({ ...duty, state: 'expired' })).toBe(true);
    expect(councilNeedsAttention({ ...duty, state: 'paused' })).toBe(false);
  });
  it('falls back to text on inconsistent or malformed calculations', () => {
    const row = { id: 'a', fixed: 1, each: 2, totals: [3, 5] };
    const brief: CouncilEstimate = { kind: 'estimate-v1', quantity: 'copies', source: 'quote', unit: 'USD', levels: [1, 2], series: [row, { ...row, id: 'b' }] };
    expect(councilEstimate(q)).toBeUndefined();
    expect(councilEstimate({ ...q, brief })).toEqual(brief);
    expect(councilEstimate({ ...q, mode: 'multi', brief })).toBeUndefined();
    for (const patch of [{ kind: 'unknown' }, { quantity: ' ' }, { source: '<' }, { unit: 'x'.repeat(25) }, { levels: null }, { levels: [1] }, { levels: [1, 2, 3, 4, 5, 6] }, { levels: [1, 1] }, { levels: [-1, 2] }, { series: null }, { series: [row] }]) {
      expect(councilEstimate({ ...q, brief: { ...brief, ...patch } as CouncilEstimate })).toBeUndefined();
    }
    for (const patch of [{ id: 'x' }, { each: -1 }, { fixed: 2.5 }, { totals: null }, { totals: [] }, { totals: [2, 5] }, { totals: [3, Infinity] }]) {
      expect(councilEstimate({ ...q, brief: { ...brief, series: [{ ...row, ...patch }, brief.series[1]] } as CouncilEstimate })).toBeUndefined();
    }
  });
});


describe('Cross-device decision routes', () => {
  it('uses the same priority for deadlines, decisions and optional collaboration', () => {
    expect(councilBriefOrder(10, true, 20, false)).toBeLessThan(0);
    expect(councilBriefOrder(undefined, false, 10, true)).toBeGreaterThan(0);
    expect(councilBriefOrder(10, true, undefined, false)).toBeLessThan(0);
    expect(councilBriefOrder(undefined, false, undefined, true)).toBeLessThan(0);
    expect(councilBriefOrder(14, true, 14, true)).toBe(0);
  });
  it('requires one matching owner, session and current question, including an unassigned dispatch', () => {
    expect(councilWaitingSession(view, entry)).toBe(s);
    const unassigned = { ...entry, projectId: undefined };
    expect(councilWaitingSession({ ...view, projects: [] }, unassigned)).toBe(s);
    for (const patch of [{ kind: 'idea' as const }, { sessionId: undefined }, { runId: undefined }, { runId: 'old' }, { projectId: 'q' }, { projectId: undefined, status: 'verified' as const }]) {
      expect(councilWaitingSession(view, { ...entry, ...patch })).toBeUndefined();
    }
    for (const patch of [{ sessions: [] }, { sessions: [s, s] }, { projects: [project, project] }, { sessions: [{ ...s, status: 'idle' as const }] }, { sessions: [{ ...s, question: undefined }] }, { sessions: [{ ...s, question: { ...q, options: [] } }] }]) {
      expect(councilWaitingSession({ ...view, ...patch }, entry)).toBeUndefined();
    }
  });
});


describe('Council chat first paint', () => {
  const input = councilReadPage('one', undefined, 0);
  const history: CouncilSnapshot = { ...view, chat: { model: '', revision: 1, more: false, messages: [
    { id: 'u', role: 'user', text: 'Hello', revision: 1, atMs: 1, cards: [{ kind: 'project', id: 'p', title: 'Magazine' }] },
  ] } };

  it('publishes only scoped messages, never treats the preview as a checked board', async () => {
    for (const page of [history, { ...history, scopeId: 'other' }, { ...history, signedIn: false }, { ...history, enabled: false }, view]) {
      const seen: CouncilSnapshot[] = [];
      const full = await councilFetchPage(input, undefined, async r => r.op === 'chatHistory' ? page : view, preview => seen.push(preview));
      expect(full).toBe(view);
      expect(seen).toHaveLength(page === history ? 1 : 0);
      if (page === history) {
        expect(seen[0]).toMatchObject({ agentAvailable: false, projects: [], sessions: [], entries: [], chat: { messages: [{ text: 'Hello' }] } });
        expect(seen[0]?.chat?.messages[0]?.cards).toBeUndefined();
        expect(history.chat?.messages[0]?.cards).toHaveLength(1);
      }
    }
  });

  it('never waits for late history or replaces a finished or failed snapshot', async () => {
    for (const fail of [false, true]) {
      let release!: (value: CouncilSnapshot) => void;
      const pending = new Promise<CouncilSnapshot>(resolve => { release = resolve; });
      const seen: CouncilSnapshot[] = [];
      const full = councilFetchPage(input, undefined, r => {
        if (r.op === 'chatHistory') return pending;
        return fail ? Promise.reject(new Error('COUNCIL_SCOPE')) : Promise.resolve(view);
      }, preview => seen.push(preview));
      if (fail) await expect(full).rejects.toThrow('COUNCIL_SCOPE');
      else await expect(full).resolves.toBe(view);
      release(history);
      await pending;
      expect(seen).toEqual([]);
    }
  });

  it('falls back on history failure and never adds a read to paging or refresh', async () => {
    const calls: string[] = [];
    const read = async ({ op }: { op: string }) => {
      calls.push(op);
      if (op === 'chatHistory') throw new Error('Unavailable');
      return view;
    };
    const seen: CouncilSnapshot[] = [];
    const show = (preview: CouncilSnapshot) => seen.push(preview);
    expect(await councilFetchPage(input, undefined, read, show)).toBe(view);
    await councilFetchPage(input, view, read, show);
    await councilFetchPage({ ...input, projectId: 'p' }, undefined, read, show);
    await councilFetchPage({ ...input, historyPage: 2 }, undefined, read, show);
    await councilFetchPage(input, undefined, read);
    expect(calls).toEqual(['chatHistory', 'snapshot', 'snapshot', 'snapshot', 'snapshot', 'snapshot']);
    expect(seen).toEqual([]);
  });
});

describe('Council conditional paging', () => {
  it('requests only the bound page and checks the current host before reusing a snapshot', () => {
    const cached = { ...view, historyPage: 2, snapshotTag: 'v1' };
    const input = councilReadPage('one', 'p', 2, cached);
    expect(input).toEqual({ op: 'snapshot', scopeId: 'one', projectId: 'p', historyPage: 2, ifSnapshot: 'v1' });
    expect(councilReadPage('two', 'p', 2, cached).ifSnapshot).toBeUndefined();
    expect(councilReadPage('one', 'p', 3, cached).ifSnapshot).toBeUndefined();
    const first = councilReadPage('one', undefined, 0);
    expect(first.historyPage).toBeUndefined();
    const same = { ...cached, unchanged: true, sessions: [] };
    expect(councilResolvePage(input, same, cached)).toBe(cached);
    expect(councilResolvePage(input, view, cached)).toBe(view);
    for (const patch of [{ signedIn: false }, { enabled: false }, { scopeId: 'two' }, { snapshotTag: 'other' }]) {
      expect(() => councilResolvePage(input, { ...same, ...patch }, cached)).toThrow(/STALE/);
    }
    expect(() => councilResolvePage(input, same)).toThrow(/STALE/);
    expect(() => councilResolvePage(first, same, cached)).toThrow(/STALE/);
    expect(() => councilResolvePage(input, same, { ...cached, scopeId: 'other' })).toThrow(/STALE/);
    expect(() => councilResolvePage(input, same, { ...cached, snapshotTag: 'other' })).toThrow(/STALE/);
  });
});


it('applies only the named matching sections, never reuses decisions after a changed receipt or an unrelated page', () => {
  const cached = { ...view, historyPage: 0, snapshotTag: 'old.s.p.e' };
  const input = councilReadPage('one', undefined, 0, cached);
  const delta: CouncilSnapshot = { ...cached, sessions: [], entries: [], projects: [], snapshotTag: 'new.s.p.x', retained: ['sessions', 'projects'], receipts: [{ requestId: 'submitted', status: 'saved' }] };
  const next = councilResolvePage(input, delta, cached);
  expect(next.sessions).toBe(view.sessions);
  expect(next.projects).toBe(view.projects);
  expect(next.entries).toEqual([]);
  expect(next.receipts).toBe(delta.receipts);
  expect(next.retained).toBeUndefined();
  for (const changed of [{ sessions: view.sessions }, { historyPage: 1 }, { snapshotTag: 'other.a.p.e' }, { retained: ['policy'] }, { retained: ['entries'] }]) {
    expect(() => councilResolvePage(input, { ...delta, ...changed } as CouncilSnapshot, cached)).toThrow(/STALE/);
  }
});


describe('Council results are a view, not an acceptance action', () => {
  const done: CouncilEntry = { ...entry, status: 'delivered', seen: true, buildId: 'v1', evidence: 'Build notes.' };
  const excerpt: CouncilEntry = { ...entry, id: 'e', kind: 'result', sourceId: 'w', status: 'saved', text: 'Notes.' };
  it('keeps read deliveries visible in time order without changing the ledger', () => {
    const accepted: CouncilEntry = { ...done, id: 'second', updatedAtMs: 20, status: 'verified' };
    const rows = Object.freeze([done, excerpt, accepted]);
    expect(councilOutcomes(rows)).toEqual({ previews: [], deliveries: [accepted, done], excerpts: [] });
    expect(rows[0]).toBe(done);
    for (const patch of [{ evidence: ' ' }, { status: 'failed' }, { status: 'rework' }, { buildId: '' }, { folded: true } ] as const) {
      expect(councilOutcomes([{ ...done, ...patch }, excerpt])).toEqual({ previews: [], deliveries: [], excerpts: [] });
    }
    expect(councilOutcomes([{ ...done, id: 'next', sourceId: 'w', runId: 'next-run' }, done]).deliveries.map(x => x.id)).toEqual(['next']);
  });
  it('opens a preview-only work without counting it as delivered or duplicating an excerpt', () => {
    const image = { ...entry, artifacts: [{ id: 'image', title: 'Page 2' }] };
    expect(councilOutcomes([image])).toEqual({ previews: [image], deliveries: [], excerpts: [] });
    expect(councilOutcomes([image, excerpt])).toEqual({ previews: [], deliveries: [], excerpts: [excerpt] });
    for (const patch of [{ folded: true }, { runId: '' }, { sessionId: '' }, { status: 'rework' }, { artifacts: [{ id: 'image', title: ' ' }] },
      { control: { mode: 'lead', version: 1, phase: 'plan', paused: false, readOnly: true, active: true, events: [] } }] as const) {
      expect(councilOutcomes([{ ...image, ...patch } as CouncilEntry]).previews).toEqual([]);
    }
  });
  it('never promotes an excerpt, crosses scope, or surfaces a turn already continued', () => {
    expect(councilOutcomes([entry, excerpt])).toEqual({ previews: [], deliveries: [], excerpts: [excerpt] });
    const other = { ...entry, id: 'other', runId: 'other-run' };
    const newer = { ...excerpt, id: 'newer', sourceId: other.id, runId: other.runId, updatedAtMs: 3 };
    expect(councilOutcomes([entry, other, excerpt, newer]).excerpts).toEqual([newer, excerpt]);
    for (const patch of [{ sessionId: 'wrong' }, { projectId: 'wrong' }, { runId: 'wrong' }, { sessionId: '' }, { runId: '' }, { folded: true }, { text: ' ' }, { sourceId: '' }]) {
      expect(councilOutcomes([entry, { ...excerpt, ...patch }]).excerpts).toEqual([]);
    }
    for (const rows of [[entry, entry], [excerpt, entry], [{ ...entry, folded: true }], [{ ...entry, kind: 'idea' as const }], [entry, { ...other, sourceId: 'w', status: 'pending' as const }], []]) {
      expect(councilOutcomes([...rows, excerpt]).excerpts).toEqual([]);
    }
  });
});
