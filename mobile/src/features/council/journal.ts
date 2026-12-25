import AsyncStorage from "@react-native-async-storage/async-storage";
import type { CouncilPhase, CouncilReceipt, CouncilReference } from "@future-os/remote-protocol";
import { createAsyncOperationQueue } from "../../remote/asyncOperationQueue";

// No host documents, messages, preview data or credentials are cached on disk.
// Store only what the user typed/selected, plus the identity of in-flight writes.
export interface Draft {
  text: string;
  selected?: string[];
  references?: (CouncilReference & { projectId?: string })[];
  accept?: string;
  phase?: CouncilPhase;
  intent?: "idea" | "explore" | "delegate" | "duty";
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
  pending: { requestId: string; slot: string; version?: string }[];
  all?: boolean;
  tiles?: boolean;
}
export function storageKey(desktopId: string, scopeId: string) {
  return `futureos.council.v1:${JSON.stringify([desktopId, scopeId])}`;
}
export function slot(...parts: (string | number | undefined)[]) { return JSON.stringify(parts); }
const enqueue = createAsyncOperationQueue();
function validDraft(key: string, draft: Draft) {
  const parts: unknown = JSON.parse(key);
  return Array.isArray(parts) && parts.every(x => x === null || typeof x === "string" || typeof x === "number")
    && ["compose", "answer", "duty", "feedback", "outcome"].includes(parts[0])
    && typeof draft?.text === "string"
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
        || !Array.isArray(journal.pending) || journal.pending.some(item => !item.requestId || !item.slot))
      throw new Error("invalid_journal");
    return journal;
  });
}
export function writeJournal(key: string, next: Journal) {
  return enqueue(() => AsyncStorage.setItem(key, JSON.stringify(next)));
}
export function reconcile(journal: Journal, receipts: CouncilReceipt[]): Journal {
  const drafts = { ...journal.drafts };
  const pending = journal.pending.filter(item => {
    const receipt = receipts.find(r => r.requestId === item.requestId);
    if (!receipt || receipt.status === "unknown" || receipt.status === "pending") return true;
    // The user may have edited this draft since dispatch. A late receipt must
    // never erase those edits, nor may a rejection destroy a draft.
    if ((receipt.status === "accepted" || receipt.status === "saved") && item.version && drafts[item.slot]?.version === item.version)
      delete drafts[item.slot];
    return false;
  });
  return pending.length === journal.pending.length ? journal : { ...journal, drafts, pending };
}
