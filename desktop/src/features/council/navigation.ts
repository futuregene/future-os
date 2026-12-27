import type { CouncilAttention, CouncilDuty, CouncilEntry, CouncilProject, CouncilQuestion, CouncilSession } from "@future-os/remote-protocol";
import type { Board } from "./useCouncil";
import type { Discovery } from "./useDiscovery";
import { councilBrief, councilIsDelivery, councilWaitingSession } from "@future-os/remote-protocol";

export { councilNeedsAttention as attention, councilIsDelivery as delivered } from "@future-os/remote-protocol";

export type Question = CouncilSession & { question: CouncilQuestion; context: ReturnType<typeof councilBrief>; project?: CouncilProject; reminder?: CouncilAttention };
export type Tab = "today" | "all" | "projects" | "activity";
export type Detail
  = | { kind: "review"; questions: Question[] }
    | { kind: "session" | "project" | "duty"; id: string }
    | { kind: "entry"; entry: CouncilEntry }
    | { kind: "draft"; projectId: string; title: string }
    | { kind: "duties" | "receipts" | "pile" | "decisions" };

export interface Desk {
  board: Board;
  discovery?: Discovery;
  workspacePaths: string[];
  go: (detail: Detail) => void;
  back: () => void;
  conversation: (sessionId: string, opener: HTMLElement) => void;
}

// Workstreams can overlap, but never extend beyond the current project.
export function projectStreams(project: CouncilProject) {
  const all = new Set(project.sessionIds);
  const streams = project.workstreamRevision === undefined ? [] : project.workstreams ?? [];
  return {
    all,
    streams: streams.map(({ id, name, sessionIds }) => ({ id, name, members: new Set(sessionIds.filter(key => all.has(key))) })),
  };
}

export function owner(board: Board, sessionId: string) {
  return board.snapshot.projects.find(project => project.sessionIds.includes(sessionId));
}

export function questionFor(board: Board, session: CouncilSession): Question | null {
  if (session.status !== "waiting" || !session.question?.id || !session.question.options?.length)
    return null;
  const reminder = board.snapshot.attention?.find(item => item.sessionId === session.id && item.questionId === session.question?.id
    && Number.isSafeInteger(item.untilMs) && item.untilMs <= 8640000000000000 && item.untilMs > (board.at ?? 0)
    && (item.dueMs === undefined || item.untilMs < item.dueMs));
  return { ...session, context: councilBrief(board.snapshot, session), question: session.question, project: owner(board, session.id), reminder };
}

export function workQuestion(board: Board, entry: CouncilEntry) {
  const session = councilWaitingSession(board.snapshot, entry);
  return session && questionFor(board, session);
}

export function questionKey(item: Question) {
  return JSON.stringify([item.id, item.project?.id, item.question.id, item.question.mode, item.question.title, item.question.context, item.question.options.map(o => [o.id, o.label, o.note])]);
}

export function invitation(item: Question) {
  return item.context.kind === "invitation";
}

// Match the exact project and question, never just a reused conversation id.
export function questionTone(board: Board, item: Question): "decision" | "invite" | "snoozed" | "queued" {
  if (item.reminder)
    return "snoozed";
  if (board.snapshot.briefReviews?.some(r => r.status === "queued" && r.sessionId === item.id && r.questionId === item.question.id && r.projectId === item.project?.id))
    return "queued";
  return invitation(item) ? "invite" : "decision";
}

export function entryTone(entry: CouncilEntry) {
  if ((entry.status === "verified" || entry.status === "delivered") && !councilIsDelivery(entry))
    return "unknown";
  return entry.status;
}

export function sourceWork(item: CouncilEntry, entries: CouncilEntry[]) {
  if (!item.sourceId || !item.runId || !item.sessionId)
    return;
  return entries.find(source => source.kind === "work" && item.sourceId === source.id
    && source.projectId === item.projectId && source.sessionId === item.sessionId && (source.runId === item.runId || item.kind === "work"));
}

export function needsReview(item: CouncilEntry, entries: CouncilEntry[]) {
  const source = sourceWork(item, entries);
  return item.kind === "result" && item.status === "saved" && source?.status === "accepted";
}

export function dutyState(duty: CouncilDuty) {
  if (duty.state !== "active")
    return duty.state;
  return duty.coverage === "fresh" ? duty.health : duty.coverage;
}

// The draft pins its source version locally. Only the agreed id/title pair is sent.
export type Reference = Pick<CouncilEntry, "id" | "title" | "projectId" | "revision" | "buildId" | "sessionId" | "runId">;

export function reference(item: CouncilEntry): Reference {
  const { id, title, projectId, revision, buildId, sessionId, runId } = item;
  return { id, title, projectId, revision, buildId, sessionId, runId };
}

export function sameReference(saved: Reference, item: CouncilEntry) {
  return saved.id === item.id && saved.title === item.title && saved.projectId === item.projectId && saved.revision === item.revision
    && saved.buildId === item.buildId && saved.runId === item.runId && saved.sessionId === item.sessionId;
}
