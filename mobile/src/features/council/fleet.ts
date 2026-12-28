import type { CouncilChat, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { Question, Route } from "./routes";

/** A project has an owner even when two computers use the same local id. A
 * future display group can reference these keys without changing ownership. */
export interface Origin { desktopId: string; pairId: string; scopeId: string }
export type HistoryQuery = Omit<Extract<CouncilRequest, { op: "chatHistory" }>, "op" | "scopeId">;
export type HistoryReader = (query: HistoryQuery) => Promise<CouncilChat | undefined>;
export interface Feed extends Origin { name: string; reader: string; data: CouncilSnapshot; synced: number; history?: HistoryReader }
export interface Ticket { feed: Feed; item: Question }
export function ownerKey(source: Origin) { return JSON.stringify([source.desktopId, source.pairId, source.scopeId]); }
export function projectKey(source: Origin, projectId: string) { return JSON.stringify([ownerKey(source), projectId]); }
export type Visit = { owner: Origin; route?: Route };
export type Progress = "sent" | "pending" | "snoozed" | "skipped";
export type Step = { reader: string; index: number; total: number; next(result: Progress): void };
