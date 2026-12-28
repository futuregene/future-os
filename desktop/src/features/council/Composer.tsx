import type { CouncilEntry, CouncilInvolvement, CouncilMutation, CouncilPhase } from "@future-os/remote-protocol";
import type { MessageAttachment } from "@future-os/thread-projection";
import type { Desk, Reference } from "./navigation";
import type { Decision, Mode } from "./useComposerIntent";
import { SlidersHorizontal } from "lucide-react";
import { useId, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useCouncilAttachments } from "./CouncilAttachments";
import { owner, reference, sameReference } from "./navigation";
import { Routing } from "./Routing";
import { useComposerIntent } from "./useComposerIntent";
import { useCouncilDraft } from "./useCouncil";
import { Agreement } from "./WorkControl";

interface Target { projectId: string; sessionId: string; cwd: string }
const noFiles: MessageAttachment[] = [];

function composerKey(target: Target, entry?: CouncilEntry) {
  return JSON.stringify(["composer", target.projectId, target.sessionId, target.cwd, entry?.id, entry?.revision, entry?.buildId]);
}

export function Composer({ desk, projectId = "", sessionId = "", entry }: { desk: Desk; projectId?: string; sessionId?: string; entry?: CouncilEntry }) {
  const [advanced, setAdvanced] = useState(false);
  const [target, select] = useCouncilDraft(desk.board, JSON.stringify(["target", projectId, sessionId, entry?.id, entry?.revision]), { projectId, sessionId, cwd: "" });
  const key = composerKey(target, entry);
  return (
    <footer className="cc-footer">
      <Input
        key={key}
        draftKey={key}
        entry={entry}
        projectLocked={!!(projectId || sessionId || entry)}
        sessionLocked={!!sessionId}
        select={select}
        desk={desk}
        target={target}
        expanded={advanced}
        open={setAdvanced}
      />
    </footer>
  );
}

function Input({ desk, target, draftKey, expanded, open, select, entry, projectLocked, sessionLocked }: {
  select: (target: Target) => void;
  entry?: CouncilEntry;
  desk: Desk;
  target: Target;
  projectLocked: boolean;
  sessionLocked: boolean;
  draftKey: string;
  expanded: boolean;
  open: (expanded: boolean) => void;
}) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { projects, sessions, models, policy, decider } = board.snapshot;
  const footnoteId = useId();
  const editorRef = useRef<HTMLTextAreaElement>(null);
  const session = sessions.find(item => item.id === target.sessionId);
  const available = useMemo(() => sessions.filter(item => (owner(board, item.id)?.id ?? "") === target.projectId), [board, sessions, target.projectId]);
  // A session cwd may be private scratch, not a permitted destination for a new run.
  const folders = Array.from(new Set(desk.workspacePaths.filter(Boolean)));
  const pinned = !!(target.sessionId || target.cwd || entry);
  const empty = { involvement: "delegate" as CouncilInvolvement, text: "", accept: "", model: "", phase: "implement" as CouncilPhase, intent: "auto" as Mode, files: noFiles, refs: (entry ? [reference(entry)] : []) as Reference[] };
  const [draft, update] = useCouncilDraft(board, draftKey, empty);
  const { text, accept, model, phase, refs, involvement = "delegate", files = noFiles } = draft;
  const automatic = !pinned && !refs.length && !model && !accept && phase === "implement" && involvement === "delegate";
  const { local: intent, cloud, check, checking, uncertain, send } = useComposerIntent(board, draftKey, draft, automatic, target.projectId || undefined);
  // Picker results, removals and text input can land before the next render.
  // Merge each change into the current slot, not a captured draft.
  function patch(change: Partial<typeof draft>) {
    const latest = board.book.drafts.get(draftKey) as typeof draft | undefined;
    update({ ...(latest ?? draft), ...change });
  }
  const supportsFiles = !board.target && board.snapshot.submitAttachments === true;
  const attachments = useCouncilAttachments({
    files,
    enabled: supportsFiles,
    disabled: board.busy || checking,
    retained: path => board.book.retainsFile(path),
    onChange: next => patch({ files: next }),
  });
  const projectId = target.projectId;
  const project = projects.find(item => item.id === projectId);
  const invalid = (!!projectId && !project) || (!!target.sessionId && !available.includes(session!)) || (!!target.cwd && !folders.includes(target.cwd));
  const preference = board.snapshot.phasePreferences?.find(p => p.projectId === project?.id && p.phase === phase)?.participation ?? project?.participation;
  const readOnly = involvement === "lead" || intent === "explore" || preference === "lead" || preference === "explore";
  const missingControl = !board.snapshot.workControl && involvement !== "delegate";
  // A draft can outlive its recipient selection. Sharing consent cannot.
  const [consent, setConsent] = useState<{ refs: Reference[]; receiver: string }>();
  const receiver = JSON.stringify([project?.revision, session?.model, session?.submitStamp, board.peer?.bridgeInstanceId, board.snapshot.policy.revision]);
  const crossProject = consent?.refs === refs && consent.receiver === receiver;
  const stale = refs.some(ref => !board.snapshot.entries.some(item => sameReference(ref, item)));
  const crossing = refs.some(ref => !project || ref.projectId !== project.id);
  const references = refs.length ? refs.map(({ id, title }) => ({ id, title })) : undefined;
  const referenceTitles = refs.map((ref) => {
    const source = ref.projectId !== project?.id && projects.find(p => p.id === ref.projectId)?.name;
    return [source, ref.title].filter(Boolean).join(" · ");
  });
  const work = intent === "delegate" || intent === "explore";
  const advanced = work && expanded;
  const mayChooseModel = decider?.enabled && policy.mode === "auto" && work && !session && !model
    && policy.profiles.filter(p => !p.localOnly && p.phases.includes(phase) && models.includes(p.model)).length > 1;
  function mutationFor(decision: Decision): CouncilMutation | null {
    const { projectId, intent } = decision;
    if (intent === "duty")
      return null;
    if (intent === "idea")
      return { op: "saveEntry", kind: "idea", text, projectId };
    return {
      op: "submit",
      ...(board.snapshot.workControl && { involvement }),
      projectId,
      sessionId: session?.id,
      sessionStamp: session?.submitStamp,
      cwd: target.cwd || undefined,
      intent,
      text,
      accept,
      phase,
      model: model || undefined,
      references,
      crossProject: (crossing && crossProject) || undefined,
      ...(files.length && { attachments: files.map(({ name, path, kind, temporary }) => ({ name, path, kind: kind ?? "file", temporary })) }),
    };
  }
  const mutation = mutationFor({ intent, projectId: project?.id });
  const blocked = missingControl || project?.paused || session?.status === "approval" || !!session?.question || (!!model && !models.includes(model));
  const fileConflict = !!files.length && (!supportsFiles || !work);
  const disabled = !text.trim() || invalid || board.busy || !board.writable || checking || uncertain || attachments.busy || (intent === "duty" && !project && !check) || fileConflict || (work && (blocked || !board.canSend || stale || (crossing && (!project || !crossProject)))) || (mutation && board.locked(mutation));
  const destination = work ? [project?.name ?? (session ? t("noProject") : !check && t("newProject")), session?.title ?? t("newSession"), target.cwd, t(readOnly ? "steer.noTools" : "steer.limits")] : [project?.name, t(`intent.${intent}`)];
  const action = t(`submit.${intent}`);

  function customize(change: Partial<typeof draft>) {
    setConsent(undefined);
    patch(change);
  }

  async function dispatch(decision: Decision) {
    if (editorRef.current?.closest("[hidden], [inert]") || board.book.drafts.get(draftKey) !== draft)
      return false;
    const change = mutationFor(decision);
    if (files.length && change?.op !== "submit")
      return false;
    if (!change) {
      if (!decision.projectId)
        return false;
      desk.go({ kind: "draft", projectId: decision.projectId, title: text });
      return true;
    }
    if (board.locked(change) || (change.op === "submit" && (!board.canSend || blocked)))
      return false;
    const receipt = await board.mutate(change, draftKey);
    if (receipt?.status === (change.op === "submit" ? "accepted" : "saved")) {
      setConsent(undefined);
      update(empty);
      open(false);
    }
    return true;
  }

  function submit() {
    if (!disabled)
      void send(dispatch);
  }

  return (
    <>
      {advanced && (
        <div className="cc-compose-advanced">
          <div className="cc-compose-options cc-row">
            <label>
              {t("sessionLabel")}
              <select aria-label={t("sessionLabel")} disabled={sessionLocked} value={target.sessionId} onChange={e => select({ ...target, sessionId: e.target.value, cwd: "" })}>
                <option value="">{t("newSession")}</option>
                {available.map(item => <option key={item.id} value={item.id}>{item.title}</option>)}
              </select>
            </label>
            {!session && (
              <label>
                {t("workspace")}
                <select aria-label={t("workspace")} value={target.cwd} onChange={e => select({ ...target, cwd: e.target.value })}>
                  <option value="">{t("defaultWorkspace")}</option>
                  {folders.map(folder => <option key={folder}>{folder}</option>)}
                </select>
              </label>
            )}
          </div>
          <div className="cc-compose-options cc-row">
            <label>
              {t("phase")}
              <select aria-label={t("phase")} value={phase} onChange={e => customize({ phase: e.target.value as CouncilPhase })}>
                {["plan", "implement", "review"].map(item => <option key={item} value={item}>{t(item)}</option>)}
              </select>
            </label>
            {!session && (
              <label>
                {t("model")}
                <select aria-label={t("model")} value={model} onChange={e => customize({ model: e.target.value })}>
                  <option value="">{t("defaultModel")}</option>
                  {models.map(item => <option key={item}>{item}</option>)}
                </select>
              </label>
            )}
            <input className="cc-grow" aria-label={t("accept")} placeholder={t("accept")} value={accept} onChange={e => customize({ accept: e.target.value })} />
          </div>
          <Routing
            key={JSON.stringify([board.peer?.bridgeInstanceId, board.problem])}
            board={board}
            invalid={invalid || stale || checking}
            projectId={project?.id}
            text={text}
            phase={phase}
            intent={intent}
            refs={refs}
            crossProject={crossProject}
            onShare={share => setConsent(share ? { refs, receiver } : undefined)}
            onChange={next => customize({ refs: next })}
            onModel={session ? undefined : value => customize({ model: value })}
            onChoose={!session && !target.cwd && !entry
              ? (projectId, sessionId) => {
                  if (projectLocked && projectId !== target.projectId)
                    return false;
                  const next = { projectId, sessionId, cwd: "" };
                  const key = composerKey(next);
                  const prior = board.book.drafts.get(key) as typeof draft | undefined;
                  if (prior && (prior.text || prior.accept || prior.model || prior.refs.length || prior.files?.length))
                    return false;
                  board.book.drafts.set(key, { ...draft, model: sessionId ? "" : model });
                  select(next);
                  return true;
                }
              : undefined}
          />
          {board.snapshot.workControl && <Agreement mode={involvement} change={value => customize({ involvement: value })} />}
        </div>
      )}
      {(uncertain || fileConflict || (intent === "duty" && !project && !check)) && (
        <div className="cc-compose-options cc-row cc-advice" role="status">
          <span className="cc-grow">{t(fileConflict ? "fileConflict" : intent === "duty" ? "dutyProject" : "intentUncertain")}</span>
          {uncertain && (
            <button
              type="button"
              className="cc-link"
              onClick={() => {
                update({ ...draft });
                editorRef.current?.focus();
              }}
            >
              {t("intentAdjust")}
            </button>
          )}
        </div>
      )}
      {attachments.tray}
      <div className="cc-compose">
        {attachments.button}
        <textarea
          ref={editorRef}
          rows={1}
          onPaste={attachments.onPaste}
          value={text}
          aria-label={t("input")}
          aria-describedby={footnoteId}
          placeholder={t(board.problem ? "draftOnly" : `prompt.${intent}`)}
          disabled={board.busy}
          onChange={e => patch({ text: e.target.value })}
          onKeyDown={(e) => {
            if (!e.nativeEvent.isComposing && e.keyCode !== 229 && e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              submit();
            }
          }}
        />
        {checking && <button type="button" className="cc-link" onClick={() => update({ ...draft })}>{t("cancel")}</button>}
        {work && (
          <button type="button" aria-label={t("advancedOptions")} title={t("advancedOptions")} aria-expanded={advanced} className="cc-toggle" onClick={() => open(!advanced)}>
            <SlidersHorizontal size={16} />
          </button>
        )}
        <button type="button" className="cc-primary" disabled={!!disabled} onClick={submit}>
          {checking ? t("intentChecking") : action}
        </button>
      </div>
      <div className="cc-footnote" id={footnoteId}>
        {check && board.snapshot.intake === "local" && <small>{t("localIntake")}</small>}
        {cloud
          ? <small>{[t("intentCost"), mayChooseModel && t("intentModelCost")].filter(Boolean).join(" ")}</small>
          : mayChooseModel && <small>{t("decider.dispatch")}</small>}
        {work && crossing && !advanced && <small className="cc-warn">{t(crossProject ? "sharing" : "checkSharing")}</small>}
        {(!!board.target || readOnly || pinned || !!project || invalid || blocked || board.problem || advanced) && [board.host, ...(invalid ? [t("conflict")] : destination), work && blocked && t("blocked"), work && stale && t("conflict"), work && referenceTitles.join(" / "), board.problem && t("draftOnly")].filter(Boolean).join(" · ")}
        {!projectLocked && projectId && <button type="button" className="cc-link" onClick={() => select({ projectId: "", sessionId: "", cwd: "" })}>{t("autoTarget")}</button>}
      </div>
    </>
  );
}
