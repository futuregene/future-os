import AsyncStorage from "@react-native-async-storage/async-storage";
import type { CouncilChatQuote, CouncilNote, CouncilIntent, CouncilInvolvement, CouncilPhase, CouncilReceipt, CouncilReference } from "@future-os/remote-protocol";
import { createAsyncOperationQueue } from "../../remote/asyncOperationQueue";

// No host documents, messages, preview data or credentials are cached on disk.
// Store only what the user typed/selected, plus the identity of in-flight writes.
export interface Draft {
  text: string;
  selected?: string[];
  // Only the reference and a user-selected excerpt, never the surrounding chat.
  chatQuotes?: CouncilChatQuote[];
  reviewNotes?: CouncilNote[];
  chatProject?: string;
  references?: (CouncilReference & { projectId?: string })[];
  accept?: string;
  phase?: CouncilPhase;
  involvement?: CouncilInvolvement;
  intent?: CouncilIntent;
  // Absent on legacy drafts: opening one must not opt it into Decider.
  autoIntent?: boolean;
  model?: string;
  check?: string;
  target?: string;
  sourceId?: string;
  hours?: string;
  days?: string;
  build?: string;
  evidence?: string;
  version?: string;
}
export interface Journal {
  drafts: Record<string, Draft>;
  pending: { requestId: string; slot: string; version?: string; expected?: "accepted" | "saved" }[];
  all?: boolean;
  tiles?: boolean;
}
export function storageKey(desktopId: string, scopeId: string) {
  return `futureos.council.v1:${JSON.stringify([desktopId, scopeId])}`;
}
export function slot(...parts: (string | number | undefined)[]) { return JSON.stringify(parts); }
export const dutySlot = (id: string) => slot("controlDuty", id);
export function reserved(journal: Journal, key: string) {
  // Older versions stored no duty ID. Only the original receipt can safely
  // release that legacy reservation; new controls lock one duty at a time.
  // Drafts pin one correction to one version, but an uncertain delivery
  // must block every competing control for this work, even after refresh.
  const prefix = key.startsWith('["controlWork",') && slot("controlWork", JSON.parse(key)[1]).slice(0, -1) + ",";
  return journal.pending.some(p => p.slot === key || (prefix && p.slot.startsWith(prefix)) || (p.slot === "controlDuty" && key.startsWith('["controlDuty",')));
}
const enqueue = createAsyncOperationQueue();
function validDraft(key: string, draft: Draft) {
  const parts: unknown = JSON.parse(key);
  return Array.isArray(parts) && parts.every(x => x === null || typeof x === "string" || typeof x === "number")
    && ["chat", "compose", "answer", "duty", "feedback", "outcome", "controlWork", "review"].includes(parts[0])
    && (draft?.reviewNotes === undefined || (parts[0] === "review" && Array.isArray(draft.reviewNotes) && draft.reviewNotes.length <= 12
      && draft.reviewNotes.every(n => Number.isInteger(n?.page) && n.page >= 1 && n.page <= 100 && [n.x, n.y, n.width, n.height].every(v => Number.isFinite(v) && v >= 0 && v <= 1)
        && typeof n.comment === "string" && typeof n.quote === "string" && (n.selector === undefined || typeof n.selector === "string"))))
    && typeof draft?.text === "string"
    && (draft.chatProject === undefined || typeof draft.chatProject === "string")
    && (draft.chatQuotes === undefined || (Array.isArray(draft.chatQuotes) && draft.chatQuotes.every(q => typeof q?.id === "string" && !!q.id && Number.isSafeInteger(q.revision) && (q.excerpt === undefined || typeof q.excerpt === "string"))))
    && (draft.involvement === undefined || ["delegate", "decisions", "lead"].includes(draft.involvement))
    && (draft.autoIntent === undefined || typeof draft.autoIntent === "boolean")
    && (draft.intent === undefined || ["delegate", "explore", "idea", "duty"].includes(draft.intent))
    && (!draft.references || (Array.isArray(draft.references) && draft.references.every(r => typeof r?.id === "string" && typeof r.title === "string")))
    && (!draft.selected || (Array.isArray(draft.selected) && draft.selected.every(x => typeof x === "string")));
}
export function readJournal(key: string): Promise<Journal> {
  return enqueue(async () => {
    const raw = await AsyncStorage.getItem(key);
    if (raw === null) return { drafts: {}, pending: [] };
    const journal: Journal = JSON.parse(raw);
    // Fail closed: dropping an unreadable journal could duplicate a delivery.
    if (!journal.drafts || typeof journal.drafts !== "object" || Array.isArray(journal.drafts)
        || !Object.entries(journal.drafts).every(([key, draft]) => validDraft(key, draft))
        || !Array.isArray(journal.pending) || journal.pending.some(item => typeof item?.requestId !== "string" || !item.requestId || typeof item.slot !== "string" || !item.slot
          || (item.expected !== undefined && item.expected !== "accepted" && item.expected !== "saved"))
        || new Set(journal.pending.map(item => item.requestId)).size !== journal.pending.length)
      throw new Error("invalid_journal");
    // Retired duty editors have no UI. A legacy composer draft stays a note,
    // never starting unexpected work under a mode the user can no longer see.
    for (const [key, draft] of Object.entries(journal.drafts)) {
      const kind = JSON.parse(key)[0] as string;
      if (kind === "duty") delete journal.drafts[key];
      else if (kind === "compose" && (draft.intent as string) === "duty") draft.intent = "idea";
    }
    return journal;
  });
}
export function writeJournal(key: string, next: Journal) {
  return enqueue(() => AsyncStorage.setItem(key, JSON.stringify(next)));
}
// Rotate one bounded page per read. A permanently unknown first page must
// not starve later IDs. The cursor names the next item, not a shifting index.
export function receiptPage(pending: Journal["pending"], next?: string) {
  const start = Math.max(0, pending.findIndex(item => item.requestId === next));
  const ids = pending.slice(start, start + 32).map(item => item.requestId);
  return { query: ids.length ? { receiptIds: ids } : {}, next: pending[start + ids.length]?.requestId };
}

export function terminalReceipt(item: Journal["pending"][number], receipts: CouncilReceipt[]) {
  // Older journals predate `expected`. An answer needs a run, never just a
  // saved reservation. Legacy compose slots could also be saved ideas.
  const expected = item.expected ?? (item.slot.startsWith('["answer",') ? "accepted" : item.slot === "controlDuty" ? "saved" : undefined);
  return receipts.find(r => r.requestId === item.requestId && (r.status === "rejected"
    || ((r.status === "accepted" || r.status === "saved") && (!expected || expected === r.status))));
}

export function reconcile(journal: Journal, receipts: CouncilReceipt[]): Journal {
  const drafts = { ...journal.drafts };
  const pending = journal.pending.filter(item => {
    const receipt = terminalReceipt(item, receipts);
    if (!receipt) return true;
    // The user may have edited this draft since dispatch. A late receipt must
    // never erase those edits, nor may a rejection destroy a draft.
    if ((receipt.status === "accepted" || receipt.status === "saved") && item.version && drafts[item.slot]?.version === item.version)
      delete drafts[item.slot];
    return false;
  });
  return pending.length === journal.pending.length ? journal : { ...journal, drafts, pending };
}
