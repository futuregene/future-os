import { describe, expect, it, vi } from 'vitest';
import { collectCouncilDiscovery } from '../src/councilDiscovery';
import type { CouncilDiscovery } from '../src/council';

const suggestion = (name: string, count: number, offset = 0): CouncilDiscovery['groups'][number] => ({
  name, generation: 'g',
  sessions: Array.from({ length: count }, (_, i) => ({
    id: `${name}-${i + offset}`, title: 'Design', status: 'idle', cwd: '', updatedAtMs: 0, submitStamp: `v${i + offset}`,
  })),
});
const first: CouncilDiscovery = {
  state: 'ready', generation: 'g', count: 11, pages: 3, page: 0, stale: 0,
  total: 134, processed: 134, excluded: 0, failed: 0, messages: 250, partial: 1, minNewSessions: 3,
  groups: [suggestion('FutureOS', 32), suggestion('FutureOS', 32, 32), suggestion('FutureOS', 29, 64), suggestion('Usage', 6)],
};

describe('One list of proposed projects', () => {
  it('reads all pages, counts products not transport batches, and keeps the full 93-chat selection', async () => {
    const read = vi.fn(async (page: number) => ({ ...first, page, stale: page === 1 ? 1 : 0,
      groups: page === 1 ? [suggestion('A', 3), suggestion('B', 3), suggestion('C', 3)]
        : [suggestion('D', 3), suggestion('Usage', 4, 6), suggestion('E', 3)] }));
    const result = await collectCouncilDiscovery(first, read);
    expect(read.mock.calls).toEqual([[1], [2]]);
    expect(result.groups.map(g => [g.name, g.sessions.length])).toEqual([
      ['FutureOS', 93], ['Usage', 10], ['A', 3], ['B', 3], ['C', 3], ['D', 3], ['E', 3],
    ]);
    expect(result.groups[0]).toMatchObject({ name: 'FutureOS', generation: 'g' });
    expect(result.groups[0]!.sessions[92]).toMatchObject({ id: 'FutureOS-92', submitStamp: 'v92' });
    expect(result).toMatchObject({ count: 7, pages: 1, page: 0, stale: 1 });
    expect(first.groups[0]!.sessions).toHaveLength(32);
  });
  it('never collects partial, mismatched or stale pages as a complete selection', async () => {
    const page = { ...first, page: 1 };
    for (const changed of [undefined, first, { ...page, pages: 2 }, { ...page, state: 'running' as const },
      { ...page, generation: 'other' }, { ...page, targetId: 'other' }, { ...page, minNewSessions: 1 },
      { ...page, groups: [{ ...first.groups[0]!, minNewSessions: 1 }] },
      { ...page, groups: [{ ...first.groups[0]!, projectId: 'other' }] },
      { ...page, groups: [{ ...first.groups[0]!, name: 'another' }] }]) {
      await expect(collectCouncilDiscovery(first, async () => changed)).rejects.toThrow('COUNCIL_STALE');
    }
  });
  it('does not poll on an empty result or while scanning', async () => {
    const read = vi.fn();
    const empty = { ...first, count: 0, groups: [], pages: 0 };
    expect(await collectCouncilDiscovery(empty, read)).toEqual(empty);
    const running = { ...first, state: 'running' as const };
    expect(await collectCouncilDiscovery(running, read)).toEqual(running);
    expect(read).not.toHaveBeenCalled();
  });
});
