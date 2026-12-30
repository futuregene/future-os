import type { CouncilMutation, CouncilReceipt, CouncilSession } from "@future-os/remote-protocol";
import type { MessageAttachment } from "@future-os/thread-projection";
import { councilSeenBriefs } from "@future-os/remote-protocol";
import { deleteTempAttachment } from "../../integrations/storage/files";
import { operationKey } from "./client";

interface Draft {
  version: string;
  value: unknown;
}
interface Pending {
  key: string;
  requestId: string;
  expected: "saved" | "accepted";
  op: CouncilMutation["op"];
  draftKey?: string;
  version?: string;
}
interface Journal {
  drafts: [string, Draft][];
  pending: Pending[];
}

// Scope is the host's opaque login, target includes the remote pairing. Also
// partition by the controlling account without putting its email in the key.
export async function storageKey(identity: string | null, target: string, scopeId: string) {
  const binding = new TextEncoder().encode(JSON.stringify([identity, target, scopeId]));
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", binding));
  return `futureos.council.v1:${Array.from(digest, b => b.toString(16).padStart(2, "0")).join("")}`;
}

// The review component keys its live editor by the whole displayed question.
// Persist only its immutable host version, receiver and option IDs, not the
// conversation context, labels, or notes. Other editors already use IDs.
function slot(key: string) {
  if (key === "all")
    return key;
  const parts: unknown[] = JSON.parse(key);
  const optionsAt = parts.findIndex(Array.isArray);
  const options = parts[optionsAt];
  if (Array.isArray(options))
    return JSON.stringify(["answer", ...parts.slice(0, optionsAt - 2), options.map(option => option[0]), ...parts.slice(optionsAt + 1)]);
  return key;
}

// operationKey's generic fallback is the entire mutation, which can include
// host policy and private memory. Use just the affected object for those locks.
export function lockKey(change: CouncilMutation) {
  switch (change.op) {
    case "chat": return JSON.stringify([change.op, change.projectId, change.text.trim()]);
    case "saveMemory": return JSON.stringify([change.op, change.memory.projectId, change.memory.id]);
    case "saveDuty": return JSON.stringify([change.op, change.duty.projectId, change.duty.id]);
    case "reviewPreference":
    case "controlWork":
    case "reviewFeedback":
    case "stopReview":
    case "controlDuty": return JSON.stringify([change.op, change.id]);
    // Both first-use choices share the original enable reservation.
    case "enable": return operationKey({ op: "enable", enabled: change.enabled });
    case "resumeLocalFiling": return JSON.stringify(["setAutoOrganize"]);
    // Adding or dismissing may change the entire reviewed list. Share the
    // reservation, without persisting any names, sessions or stamps.
    case "dismissSuggestion":
    case "dismissSuggestions":
    case "addSuggestedProjects": return JSON.stringify(["createFromSessions"]);
    case "removeFiledProject":
    case "removeProject": return JSON.stringify(["removeProject", change.projectId]);
    case "setChatModel":
    case "setReviewPolicy":
    case "setDecider":
    case "setAutoOrganize":
    case "createFromSessions": return JSON.stringify([change.op]);
    case "saveProject": return JSON.stringify([change.op, change.id]);
    case "savePolicy": return JSON.stringify([change.op, change.policy.revision, change.policy.frozen]);
    case "feedback": return JSON.stringify([change.op, change.sourceId, change.revision]);
    default: return operationKey(change);
  }
}

function validDraft(key: string, value: unknown) {
  const parts = JSON.parse(key);
  if (!Array.isArray(parts))
    return false;
  if (["feedback", "control", "correction"].includes(parts[0]))
    return typeof value === "string";
  if (!value || typeof value !== "object")
    return false;
  const draft = value as Record<string, unknown>;
  const strings = (...fields: string[]) => fields.every(field => typeof draft[field] === "string");
  const files = draft.files === undefined || (Array.isArray(draft.files) && draft.files.every(f => typeof f?.path === "string" && !!f.path && typeof f.name === "string"
    && ["image", "audio", "video", "file"].includes(f.kind) && (f.temporary === undefined || typeof f.temporary === "boolean")));
  switch (parts[0]) {
    case "chat": return strings("text", "projectId") && (draft.work === undefined || typeof draft.work === "boolean") && files && Array.isArray(draft.quotes)
      && draft.quotes.every(q => typeof q?.id === "string" && !!q.id && Number.isSafeInteger(q.revision) && (q.excerpt === undefined || typeof q.excerpt === "string"));
    case "composer": return strings("text", "accept", "model", "phase", "intent") && (draft.involvement === undefined || ["delegate", "lead", "decisions"].includes(String(draft.involvement))) && Array.isArray(draft.refs) && files
      && draft.refs.every(r => typeof r?.id === "string" && typeof r.title === "string");
    case "target": return strings("projectId", "sessionId", "cwd");
    case "answer": return strings("text") && Array.isArray(draft.selectedIds) && draft.selectedIds.every(id => typeof id === "string");
    case "memory": return strings("text", "source", "topic", "build", "workId") && Array.isArray(draft.phases);
    case "duty": return strings("title", "sourceId", "target", "check");
    case "review": {
      const notes = draft.notes;
      return (draft.general === undefined || (typeof draft.general === "string" && draft.general.length <= 600))
        && (draft.mode === "ask" || draft.mode === "revise") && Array.isArray(notes) && notes.length <= 12 && notes.every((note) => {
        if (!note || typeof note !== "object")
          return false;
        const n = note as Record<string, unknown>;
        return Number.isSafeInteger(n.page) && Number(n.page) >= 1 && ["x", "y", "width", "height"].every(key => typeof n[key] === "number" && Number.isFinite(n[key]) && Number(n[key]) >= 0 && Number(n[key]) <= 1)
          && Number(n.x) + Number(n.width) <= 1.000001 && Number(n.y) + Number(n.height) <= 1.000001
          && typeof n.quote === "string" && [...n.quote].length <= 300 && (n.selector === undefined || (typeof n.selector === "string" && n.selector.length <= 512))
          && typeof n.comment === "string" && [...n.comment].length <= 600;
      });
    }
    default: return false;
  }
}

export const chatKey = JSON.stringify(["chat"]);

// Approval requests have no separate record ID in the board projection. Bind
// the dismissal to this observed request, not every future one in the session.
export function approvalKey(session: Pick<CouncilSession, "id" | "runId" | "updatedAtMs">) {
  return JSON.stringify([session.id, session.runId ?? "", session.updatedAtMs]);
}

// A successful editor reset is not a new draft. In particular a previously
// selected intent must not make the next launch start in the wrong mode.
function durable([key, { value }]: [string, Draft]) {
  if (key === "all" || value === "")
    return false;
  if (key === chatKey) {
    const draft = value as { text: string; quotes: unknown[]; files?: unknown[] };
    return !!(draft.text || draft.quotes.length || draft.files?.length);
  }
  if (key.startsWith("[\"review\",")) {
    const draft = value as { notes?: unknown[]; general?: string };
    return !!(draft.notes?.length || draft.general?.trim());
  }
  if (!key.startsWith("[\"composer\","))
    return true;
  const draft = value as { text: string; accept: string; model: string; refs: unknown[]; files?: unknown[] };
  return !!(draft.text || draft.accept || draft.model || draft.refs.length || draft.files?.length);
}

/**
 * One synchronous write-ahead record per authority. There is deliberately no
 * resend method. A read failure must not become an empty, writable outbox.
 */
export class Book {
  readonly scopeId: string;
  readonly pending = new Map<string, Pending>();
  readonly answered = new Set<string>();
  private readonly records = new Map<string, Draft>();
  readonly storage: string;
  seen: string[];
  private readonly changed: () => void;
  private last: string | null;
  private nextReceipt?: string;
  private readonly hiddenApprovals = new Set<string>(this.readHiddenApprovals());
  briefList = false; // Shared by Today and All for this visit, never sent or persisted.
  examplesHidden = false; // Device view preference for this visit, never sent or written to the journal.
  storageError = false;

  constructor(scopeId: string, storage: string, changed: () => void) {
    this.scopeId = scopeId;
    this.storage = storage;
    this.changed = changed;
    this.seen = this.readSeen();
    this.last = localStorage.getItem(storage);
    if (this.last === null)
      return;
    const journal: Journal = JSON.parse(this.last);
    if (!Array.isArray(journal.drafts) || !Array.isArray(journal.pending))
      throw new TypeError("invalid_journal");
    for (const [key, draft] of journal.drafts) {
      if (typeof key !== "string" || this.records.has(key) || typeof draft?.version !== "string" || !draft.version || !validDraft(key, draft.value))
        throw new Error("invalid_draft");
      // Retired duty editors have no UI. A legacy composer draft stays a note,
      // never making an unexpected run under a mode the user can no longer see.
      if (key.startsWith("[\"duty\","))
        continue;
      const value = draft.value as { intent?: string };
      if (key.startsWith("[\"composer\",") && value.intent === "duty")
        draft.value = { ...value, intent: "idea" };
      this.records.set(key, draft);
    }
    const seen = new Set<string>();
    for (const item of journal.pending) {
      if (typeof item?.key !== "string" || !item.key || this.pending.has(item.key) || typeof item.requestId !== "string" || !item.requestId || seen.has(item.requestId)
        || typeof item.op !== "string" || (item.expected !== "saved" && item.expected !== "accepted") || (item.draftKey !== undefined && typeof item.draftKey !== "string")) {
        throw new TypeError("invalid_reservation");
      }
      seen.add(item.requestId);
      this.pending.set(item.key, item);
    }
  }

  // Local reading history is independent of the write-ahead journal. Losing
  // this preference must not block a send or change any pending request.
  private readHiddenApprovals(): string[] {
    try {
      const value: unknown = JSON.parse(localStorage.getItem(`${this.storage}:approvals`) ?? "[]");
      return Array.isArray(value) ? value.filter(key => typeof key === "string") : [];
    }
    catch {
      return [];
    }
  }

  approvalHidden(session: CouncilSession) {
    return session.status === "approval" && this.hiddenApprovals.has(approvalKey(session));
  }

  hideApproval(session: CouncilSession) {
    this.hiddenApprovals.add(approvalKey(session));
    const kept = [...this.hiddenApprovals].slice(-256);
    this.hiddenApprovals.clear();
    for (const key of kept)
      this.hiddenApprovals.add(key);
    try {
      localStorage.setItem(`${this.storage}:approvals`, JSON.stringify(kept));
    }
    catch {
      // The card stays hidden for this visit even when storage is full.
    }
    if (session.briefKey)
      this.markSeen([session.briefKey]);
    this.changed();
  }

  private readSeen(): string[] {
    try {
      const value: unknown = JSON.parse(localStorage.getItem(`${this.storage}:seen`) ?? "[]");
      return Array.isArray(value) ? value.filter(key => typeof key === "string") : [];
    }
    catch {
      return [];
    }
  }

  markSeen(keys: string[]) {
    const next = councilSeenBriefs(keys, [...this.seen, ...this.readSeen()]);
    const raw = JSON.stringify(next);
    if (raw === JSON.stringify(this.seen))
      return;
    this.seen = next;
    try {
      localStorage.setItem(`${this.storage}:seen`, raw);
    }
    catch {
      // Keep the acknowledgement for this visit even if storage is full.
    }
    this.changed();
  }

  // Keep the existing Map-like surface so copies and explicit draft deletes
  // outside useCouncilDraft are persisted too. The tab switch is UI state.
  readonly drafts = {
    get: (key: string) => this.records.get(slot(key))?.value,
    has: (key: string) => this.records.has(slot(key)),
    set: (key: string, value: unknown) => {
      this.records.set(slot(key), { version: crypto.randomUUID(), value });
      if (key !== "all")
        this.flush();
    },
    delete: (key: string) => {
      if (this.records.delete(slot(key)))
        this.flush();
    },
  };

  private flush() {
    const failed = this.storageError;
    try {
      // A stale window must not silently overwrite a different reservation.
      if (localStorage.getItem(this.storage) !== this.last)
        throw new Error("journal_changed");
      const journal: Journal = { drafts: [...this.records].filter(durable), pending: [...this.pending.values()] };
      const raw = JSON.stringify(journal);
      localStorage.setItem(this.storage, raw);
      this.last = raw;
      this.storageError = false;
    }
    catch {
      this.storageError = true;
    }
    if (this.storageError !== failed)
      this.changed();
    return !this.storageError;
  }

  // Signing out or disabling removes ordinary drafts, never the record of
  // an ambiguous send (including subsequent edits to that same draft).
  clearUnsent() {
    const pending = [...this.pending.values()];
    const keep = new Set(pending.map(p => p.draftKey));
    const uncertainDuty = pending.some(p => !p.draftKey && p.op === "saveDuty");
    this.answered.clear();
    let dirty = false;
    for (const key of this.records.keys()) {
      if (!keep.has(key) && !(uncertainDuty && key.startsWith("[\"duty\","))) {
        this.records.delete(key);
        dirty = true;
      }
    }
    if (dirty || this.storageError)
      this.flush();
  }

  hasPending(change: CouncilMutation) {
    if (this.pending.has(lockKey(change)))
      return true;
    // Older journals serialized the entire control, including revision and
    // action. Keep original request IDs until each one is settled.
    const removal = change.op === "removeProject" || change.op === "removeFiledProject";
    if (!removal && change.op !== "controlDuty")
      return false;
    const id = removal ? change.projectId : change.id;
    return [...this.pending.values()].some((item) => {
      if (item.op !== (removal ? "removeProject" : "controlDuty") || item.key.startsWith("["))
        return false;
      try {
        const legacy = JSON.parse(item.key);
        return !legacy.id || legacy.id === id;
      }
      catch {
        return true; // No way to identify the object in an opaque old lock.
      }
    });
  }

  reserve(change: CouncilMutation, requestId: string, editor?: string) {
    const key = lockKey(change);
    if (this.hasPending(change))
      return;
    let draftKey = editor && slot(editor);
    if (change.op === "saveMemory") {
      const { projectId, id, revision } = change.memory;
      draftKey = JSON.stringify(["memory", projectId, id, revision]);
    }
    if (change.op === "saveDuty") {
      // A new duty's editor key includes the *initial* title, which may
      // have been edited. Never clear a sibling just because titles match.
      const { projectId, id, revision, ...fields } = change.duty;
      const prefix = JSON.stringify(["duty", projectId, id, revision]).slice(0, -1);
      const matches = [...this.records].filter(([k, d]) => k.startsWith(`${prefix},`)
        && Object.entries(fields).every(([name, value]) => (d.value as Record<string, unknown>)[name] === value));
      if (matches.length === 1)
        draftKey = matches[0]![0];
    }
    const item: Pending = {
      key,
      requestId,
      draftKey,
      version: draftKey ? this.records.get(draftKey)?.version : undefined,
      expected: change.op === "submit" || change.op === "answer" ? "accepted" : "saved",
      op: change.op,
    };
    this.pending.set(key, item);
    if (this.flush())
      return item;
    // Nothing went on the wire. Keep the editable draft, not a phantom lock.
    this.pending.delete(key);
  }

  unchanged(item: Pending) {
    return !item.draftKey || this.records.get(item.draftKey)?.version === item.version;
  }

  receiptPage() {
    const items = [...this.pending.values()];
    const start = Math.max(0, items.findIndex(item => item.requestId === this.nextReceipt));
    const ids = items.slice(start, start + 32).map(item => item.requestId);
    this.nextReceipt = items[start + ids.length]?.requestId;
    return ids.length ? { receiptIds: ids } : {};
  }

  retainsFile(path: string) {
    for (const [key, record] of this.records) {
      if ((key === chatKey || key.startsWith("[\"composer\",")) && (record.value as { files?: MessageAttachment[] }).files?.some(file => file.path === path))
        return true;
    }
    return false;
  }

  reconcile(receipts: CouncilReceipt[]) {
    let settled: CouncilReceipt | undefined;
    const promoted = new Set<string>();
    for (const [key, item] of this.pending) {
      const receipt = receipts.find(r => r.requestId === item.requestId && (r.status === item.expected || r.status === "rejected"));
      if (!receipt)
        continue;
      this.pending.delete(key);
      settled = receipt;
      if (receipt.status === "rejected")
        continue;
      if (item.draftKey && this.unchanged(item)) {
        if (item.op === "submit" && (item.draftKey === chatKey || item.draftKey.startsWith("[\"composer\","))) {
          const draft = this.records.get(item.draftKey)?.value as { files?: MessageAttachment[] } | undefined;
          for (const file of draft?.files ?? []) {
            if (file.temporary)
              promoted.add(file.path);
          }
        }
        this.records.delete(item.draftKey);
      }
      if (item.op === "answer")
        this.answered.add(key);
    }
    // The host now owns durable copies. Unknown or refused requests, later
    // edits and any other draft sharing a source must keep their originals.
    if ((settled || this.storageError) && this.flush() && promoted.size) {
      for (const path of promoted) {
        if (!this.retainsFile(path))
          void deleteTempAttachment(path).catch(() => {});
      }
    }
    return settled;
  }
}
