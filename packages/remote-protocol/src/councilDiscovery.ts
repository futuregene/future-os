import type { CouncilDiscovery } from './council';

type Suggestion = CouncilDiscovery['groups'][number];

/** Pages and 32-session batches are transport details, not project identities.
 * Only poll the same generation. Never return a partial list for “Add all”. */
export async function collectCouncilDiscovery(
  first: CouncilDiscovery,
  read: (page: number) => Promise<CouncilDiscovery | undefined>,
): Promise<CouncilDiscovery> {
  if (first.state !== 'ready') return first;
  const groups = new Map<string, Suggestion>();
  const owners = new Map<string, string>();
  let stale = 0;
  if (!Number.isSafeInteger(first.pages) || first.pages < 0 || first.page < 0 || first.page >= Math.max(1, first.pages)) {
    throw new Error('COUNCIL_STALE');
  }
  for (let i = 0; i < Math.max(1, first.pages); i++) {
    const page = i === first.page ? first : await read(i);
    if (!page || page.page !== i || page.state !== 'ready' || page.pages !== first.pages
      || page.generation !== first.generation || page.targetId !== first.targetId || page.minNewSessions !== first.minNewSessions) {
      throw new Error('COUNCIL_STALE');
    }
    stale += page.stale;
    for (const group of page.groups) {
      const key = group.name.trim().toLowerCase();
      const prev = groups.get(key);
      if (prev && (prev.projectId !== group.projectId || prev.projectRevision !== group.projectRevision || prev.generation !== group.generation)) {
        throw new Error('COUNCIL_STALE');
      }
      for (const session of group.sessions) {
        const owner = owners.get(session.id);
        if (owner !== undefined && owner !== key) throw new Error('COUNCIL_STALE');
        owners.set(session.id, key);
      }
      if (!prev) {
        groups.set(key, { ...group, sessions: [...group.sessions] });
      } else {
        prev.sessions.push(...group.sessions);
        prev.workstreams = [...new Set([...(prev.workstreams ?? []), ...(group.workstreams ?? [])])];
      }
    }
  }
  return { ...first, stale, groups: [...groups.values()], count: groups.size, page: 0, pages: groups.size ? 1 : 0 };
}
