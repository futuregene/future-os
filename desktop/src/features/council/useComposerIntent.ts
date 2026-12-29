import type { CouncilIntent, CouncilPhase } from "@future-os/remote-protocol";
import type { Board } from "./useCouncil";
import { councilAutoIntent, councilLocalIntent } from "@future-os/remote-protocol";
import { useLayoutEffect, useMemo, useRef, useState } from "react";

export type Mode = CouncilIntent | "auto";
interface RequestDraft { intent: Mode; text: string; phase: CouncilPhase }
export interface Decision { intent: CouncilIntent; projectId?: string }

/** A paid check belongs to a single click, never to an effect or a restored draft. */
export function useComposerIntent(board: Board, draftKey: string, draft: RequestDraft, automatic: boolean, projectId?: string) {
  const { snapshot, book, settings, writable, canSend } = board;
  const { decider } = snapshot;
  const { text, phase } = draft;
  const local = draft.intent === "auto" ? councilLocalIntent(text) : draft.intent;
  const intake = !board.target ? snapshot.intake : undefined;
  const check = automatic && draft.intent === "auto" && snapshot.autoIntent === true && !!text.trim()
    && (intake === "local" || intake === "rules" || !!decider?.enabled);
  const cloud = check && (!intake || intake === "decider");
  const context = useMemo(() => ({ book, draft, snapshot, settings, writable, canSend }), [book, draft, snapshot, settings, writable, canSend]);
  const [attempt, setAttempt] = useState<{ context: typeof context; pending: boolean }>();
  const activeRef = useRef<typeof context | undefined>(undefined);
  // Even editing a single character and undoing it cancels the click.
  useLayoutEffect(() => () => {
    activeRef.current = undefined;
  }, [context]);
  const current = attempt?.context.draft === draft ? attempt : undefined;
  const checking = current?.context === context && current.pending;
  const uncertain = !!current && !checking;

  async function send(dispatch: (decision: Decision) => Promise<boolean>) {
    if (activeRef.current || current || settings || book.drafts.get(draftKey) !== draft)
      return;
    if (!check)
      return dispatch({ intent: local, projectId });
    activeRef.current = context;
    setAttempt({ context, pending: true });
    const reply = await board.inspect({ op: "suggest", automatic: true, intake, deciderRevision: cloud ? decider?.revision : undefined, text, phase, intent: "delegate", projectId }, view => view).catch(() => undefined);
    if (activeRef.current !== context)
      return;
    activeRef.current = undefined;
    const decision = councilAutoIntent(snapshot, reply, text, projectId, intake);
    if (!decision || book.drafts.get(draftKey) !== draft) {
      setAttempt({ context, pending: false });
      return;
    }
    setAttempt(undefined);
    if (!await dispatch(decision))
      setAttempt({ context, pending: false });
  }

  return { local, cloud, check, checking, uncertain, send };
}
