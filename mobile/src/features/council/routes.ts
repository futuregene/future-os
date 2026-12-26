import { useEffect, useState } from "react";
import { councilBrief, councilIsDelivery } from "@future-os/remote-protocol";
import type { CouncilAttention, CouncilEntry, CouncilProject, CouncilSession, CouncilSnapshot } from "@future-os/remote-protocol";
import { slot } from "./journal";
import type { Controller } from "./useCouncil";

export type Tab = "today" | "projects" | "activity";
export type Question = { session: CouncilSession; projectId?: string; invitation: boolean; reminder?: CouncilAttention };
export type Target = { projectId?: string; sessionId?: string; cwd?: string; workId?: string; buildId?: string };
export type Route =
  | { page: "compose"; target: Target }
  | { page: "focus"; batch: Question[] }
  | { page: "entry"; entry: CouncilEntry }
  | { page: "project" | "memory" | "dutyForm"; projectId: string; dutyId?: string }
  | { page: "duty"; dutyId: string }
  | { page: "session"; sessionId: string }
  | { page: "duties" | "policy" | "receipts" | "drafts" };
export interface ScreenProps { c: Controller; push(route: Route): void; back(): void }
export const composeKey = (t: Target) => slot("compose", t.projectId, t.sessionId, t.cwd, t.workId, t.buildId);
export const answerKey = ({ session, projectId }: Question) => slot("answer", projectId, session.id, session.question?.id);
export const projectFor = (data: CouncilSnapshot, sessionId: string): CouncilProject | undefined =>
  data.projects.find(project => project.sessionIds.includes(sessionId));
function questionFor(data: CouncilSnapshot, session: CouncilSession): Question {
  const project = projectFor(data, session.id);
  const reminder = data.attention?.find(a => a.sessionId === session.id && a.questionId === session.question?.id);
  const invitation = councilBrief(data, session).kind === "invitation";
  return { session, projectId: project?.id, invitation, reminder };
}
export function workQuestion(data: CouncilSnapshot, entry: CouncilEntry) {
  if (entry.kind !== "work" || !entry.sessionId || !entry.runId || !entry.projectId) return;
  const session = data.sessions.find(s => s.id === entry.sessionId && s.runId === entry.runId);
  if (!session) return;
  const item = questionFor(data, session);
  if (item.projectId === entry.projectId && currentQuestion(data, item)) return item;
}
export function questions(data: CouncilSnapshot): Question[] {
  return data.sessions.filter(session => session.question?.id && session.status === "waiting").map(session => questionFor(data, session))
    .sort((a, b) => (a.reminder?.dueMs ?? Infinity) - (b.reminder?.dueMs ?? Infinity) || Number(a.invitation) - Number(b.invitation));
}
export function wakeAt({ reminder }: Question) {
  return Math.min(reminder?.untilMs ?? 0, reminder?.dueMs ?? Infinity);
}
// The screen can stay mounted across a reminder boundary without a host refresh.
export function useReminderClock(items: Question[], synced: number) {
  const [clock, tick] = useState(Date.now);
  const now = Math.max(clock, synced);
  const wake = items.reduce((min, item) => {
    const cutoff = (item.reminder?.dueMs ?? 0) - 3_600_000;
    return Math.min(min, cutoff > now ? cutoff : Infinity, wakeAt(item) > now ? wakeAt(item) : Infinity);
  }, Infinity);
  useEffect(() => {
    if (!Number.isFinite(wake)) return;
    const timer = setTimeout(() => tick(Date.now()), Math.max(1, Math.min(2_147_483_647, wake - Date.now())));
    return () => clearTimeout(timer);
  }, [wake, now]);
  return now;
}
export const isResult = councilIsDelivery;
export function currentQuestion(data: CouncilSnapshot, original: Question) {
  const sessions = data.sessions.filter(s => s.id === original.session.id);
  const latest = sessions[0];
  const owners = data.projects.filter(p => p.sessionIds.includes(original.session.id));
  return sessions.length === 1 && latest?.status === "waiting" && !!latest.question?.id
    && latest.question.id === original.session.question?.id && latest.runId === original.session.runId
    && owners.length <= 1 && owners[0]?.id === original.projectId;
}
