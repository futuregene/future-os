import type { CouncilIntent, CouncilPhase } from "@future-os/remote-protocol";
import type { Board } from "./useCouncil";
import { councilAutoIntent, councilLocalIntent } from "@future-os/remote-protocol";
import { useLayoutEffect, useMemo, useRef, useState } from "react";

export type Mode = CouncilIntent | "auto";
interface RequestDraft { intent: Mode; text: string; phase: CouncilPhase }

/** A paid check belongs to a single click, never to an effect or a restored draft. */
export function useComposerIntent(board: Board, draftKey: string, draft: RequestDraft, automatic: boolean, projectId?: string) {
  const { snapshot, book, settings, writable, canSend } = board;
  const { decider } = snapshot;
  const { text, phase } = draft;
  const local = draft.intent === "auto" ? councilLocalIntent(text) : draft.intent;
  const cloud = automatic && draft.intent === "auto" && snapshot.autoIntent === true && decider?.enabled && !!text.trim();
  const context = useMemo(() => ({ book, draft, snapshot, settings, writable, canSend }), [book, draft, snapshot, settings, writable, canSend]);
  const [attempt, setAttempt] = useState<{ context: typeof context; pending?: boolean; proposal?: ReturnType<typeof councilAutoIntent> }>();
  const activeRef = useRef<typeof context | undefined>(undefined);
  // Changing even one character and then undoing it still cancels the click.
  // inspect also checks the host binding and the live projection on both sides.
  useLayoutEffect(() => () => {
    activeRef.current = undefined;
  }, [context]);

  const current = attempt?.context.draft === draft ? attempt : undefined;
  const valid = current?.context === context;
  const checking = valid && !!current.pending;
  const proposal = valid ? current.proposal : undefined;
  const uncertain = !!current && !checking && !proposal;

  async function send(dispatch: () => Promise<void>) {
    if (activeRef.current || current || settings || book.drafts.get(draftKey) !== draft)
      return;
    if (!cloud)
      return dispatch();
    activeRef.current = context;
    setAttempt({ context, pending: true });
    const reply = await board.inspect({ op: "suggest", automatic: true, deciderRevision: decider.revision, text, phase, intent: "delegate", projectId }, view => view).catch(() => undefined);
    if (activeRef.current !== context)
      return;
    activeRef.current = undefined;
    const decision = councilAutoIntent(snapshot, reply, text, projectId);
    if (!decision || book.drafts.get(draftKey) !== draft) {
      setAttempt({ context });
      return;
    }
    if (decision.intent !== local || decision.projectId !== projectId) {
      setAttempt({ context, proposal: decision });
      return;
    }
    setAttempt(undefined);
    await dispatch();
  }

  return { local, cloud, checking, proposal, uncertain, send };
}
