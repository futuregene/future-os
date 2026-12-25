import type { CouncilEntry, CouncilProject, CouncilSession, CouncilSnapshot } from "@future-os/remote-protocol";
import { slot } from "./journal";
import type { Controller } from "./useCouncil";

export type Tab = "today" | "projects" | "activity";
export type Question = { session: CouncilSession; projectId?: string };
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
export function questions(data: CouncilSnapshot): Question[] {
  return data.sessions.filter(session => session.question && session.status !== "approval").map(session => ({ session, projectId: projectFor(data, session.id)?.id }));
}
export const isResult = (e: CouncilEntry) => e.kind === "result" || (e.kind === "work" && (e.status === "verified" || e.status === "delivered"));
export function currentQuestion(data: CouncilSnapshot, original: Question) {
  const latest = data.sessions.find(s => s.id === original.session.id);
  return !!latest?.question && latest.status !== "approval" && latest.question.id === original.session.question?.id && projectFor(data, latest.id)?.id === original.projectId;
}
