import type { CouncilEntry, CouncilInvolvement, CouncilMutation, CouncilPhase } from "@future-os/remote-protocol";
import type { Desk, Reference } from "./navigation";
import type { Mode } from "./useComposerIntent";
import { ChevronDown, Minus, Plus } from "lucide-react";
import { useId, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { owner, reference, sameReference } from "./navigation";
import { Routing } from "./Routing";
import { useComposerIntent } from "./useComposerIntent";
import { useCouncilDraft } from "./useCouncil";
import { Agreement } from "./WorkControl";

interface Target { projectId: string; sessionId: string; cwd: string }
type Panel = "closed" | "quick" | "advanced";

function composerKey(target: Target, entry?: CouncilEntry) {
  return JSON.stringify(["composer", target.projectId, target.sessionId, target.cwd, entry?.id, entry?.revision, entry?.buildId]);
}

export function Composer({ desk, projectId = "", sessionId = "", entry }: { desk: Desk; projectId?: string; sessionId?: string; entry?: CouncilEntry }) {
  const [panel, setPanel] = useState<Panel>("closed");
  const [target, select] = useCouncilDraft(desk.board, JSON.stringify(["target", projectId, sessionId, entry?.id, entry?.revision]), { projectId, sessionId, cwd: "" });
  const [mode, setMode] = useState<Mode>("auto");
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
        initialMode={mode}
        setMode={setMode}
        desk={desk}
        target={target}
        panel={panel}
        open={setPanel}
      />
    </footer>
  );
}

function Input({ desk, target, draftKey, panel, open, initialMode, setMode, select, entry, projectLocked, sessionLocked }: {
  select: (target: Target) => void;
  entry?: CouncilEntry;
  initialMode: Mode;
  setMode: (mode: Mode) => void;
  desk: Desk;
  target: Target;
  projectLocked: boolean;
  sessionLocked: boolean;
  draftKey: string;
  panel: Panel;
  open: (panel: Panel) => void;
}) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { projects, sessions, models, policy, decider } = board.snapshot;
  const footnoteId = useId();
  const editorRef = useRef<HTMLTextAreaElement>(null);
  const expanded = panel !== "closed";
  const session = sessions.find(item => item.id === target.sessionId);
  const available = useMemo(() => sessions.filter(item => (owner(board, item.id)?.id ?? "") === target.projectId), [board, sessions, target.projectId]);
  // A session cwd may be private scratch, not a permitted destination for a new run.
  const folders = Array.from(new Set(desk.workspacePaths.filter(Boolean)));
  const pinned = !!(target.sessionId || target.cwd || entry);
  const empty = { involvement: "delegate" as CouncilInvolvement, text: "", accept: "", model: "", phase: "implement" as CouncilPhase, intent: pinned && initialMode === "auto" ? "delegate" as const : initialMode, refs: (entry ? [reference(entry)] : []) as Reference[] };
  const [draft, update] = useCouncilDraft(board, draftKey, empty);
  const { text, accept, model, phase, refs, involvement = "delegate" } = draft;
  const automatic = !pinned && !refs.length && !model && !accept && phase === "implement" && involvement === "delegate";
  const { local, cloud, checking, proposal, uncertain, send } = useComposerIntent(board, draftKey, draft, automatic, target.projectId || undefined);
  // Preview the proposed action using the ordinary permissions, locks and cost
  // notices. Do not change targets, touch the destination draft or reuse a session.
  const intent = proposal?.intent ?? local;
  const projectId = proposal?.projectId ?? target.projectId;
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
  const advanced = work && panel === "advanced" && !proposal;
  const mayChooseModel = decider?.enabled && policy.mode === "auto" && work && !session && !model
    && policy.profiles.filter(p => !p.localOnly && p.phases.includes(phase) && models.includes(p.model)).length > 1;
  const mutation: CouncilMutation | null = work
    ? { op: "submit", ...(board.snapshot.workControl && { involvement }), projectId: project?.id, sessionId: session?.id, sessionStamp: session?.submitStamp, cwd: target.cwd || undefined, intent, text, accept, phase, model: model || undefined, references, crossProject: (crossing && crossProject) || undefined }
    : intent === "idea" ? { op: "saveEntry", kind: "idea", text, projectId: project?.id } : null;
  const blocked = missingControl || project?.paused || session?.status === "approval" || !!session?.question || (!!model && !models.includes(model));
  const disabled = !text.trim() || invalid || board.busy || !board.writable || checking || uncertain || (work && (blocked || !board.canSend || stale || (crossing && (!project || !crossProject)))) || (mutation && board.locked(mutation));
  const destination = work ? [project?.name ?? (session ? t("noProject") : t("newProject")), session?.title ?? t("newSession"), target.cwd, t(readOnly ? "steer.noTools" : "steer.limits")] : [project?.name, t(`intent.${intent}`)];
  const checkOnSend = cloud && !proposal && !uncertain;
  const action = t(intent === "duty" && !project && !checkOnSend ? "chooseProject" : `submit.${intent}`);

  function chooseMode(mode: Mode) {
    setConsent(undefined);
    setMode(mode);
    update({ ...draft, intent: mode });
  }

  function customize(change: Partial<typeof draft>) {
    setConsent(undefined);
    update({ ...draft, intent: local, ...change });
  }

  function changeProject(projectId: string) {
    const next = { projectId, sessionId: "", cwd: "" };
    // A duty needs a project even if the user started from the global input.
    if (local === "duty" && !target.projectId && !pinned && !board.book.drafts.has(composerKey(next)))
      board.book.drafts.set(composerKey(next), { ...empty, intent: local, text });
    select(next);
  }

  async function dispatch() {
    if (editorRef.current?.closest("[hidden], [inert]") || board.book.drafts.get(draftKey) !== draft)
      return;
    if (!mutation) {
      if (project) {
        desk.go({ kind: "draft", projectId: project.id, title: text });
      }
      else {
        chooseMode("duty");
        open("quick");
      }
      return;
    }
    const receipt = await board.mutate(mutation, draftKey);
    if (receipt?.status === (work ? "accepted" : "saved")) {
      setConsent(undefined);
      setMode("auto");
      update({ ...empty, intent: pinned ? "delegate" : "auto" });
      open("closed");
    }
  }

  function submit() {
    if (!disabled && !proposal)
      void send(dispatch);
  }

  return (
    <>
      {expanded && (
        <div className="cc-compose-options cc-row">
          <label>
            {t("project")}
            <select aria-label={t("project")} disabled={projectLocked} value={target.projectId} onChange={e => changeProject(e.target.value)}>
              <option value="">{t("noProject")}</option>
              {projects.map(item => <option value={item.id} key={item.id}>{item.name}</option>)}
            </select>
          </label>
          <label>
            {t("intentLabel")}
            <select aria-label={t("intentLabel")} value={draft.intent} onChange={e => chooseMode(e.target.value as Mode)}>
              {automatic && <option value="auto">{t("automaticIntent")}</option>}
              {["delegate", "explore", "idea", "duty"].map(value => <option key={value} value={value}>{t(`intent.${value}`)}</option>)}
            </select>
          </label>
          {work && !proposal && (
            <button type="button" className="cc-link" aria-expanded={advanced} onClick={() => open(advanced ? "quick" : "advanced")}>
              {t("advancedOptions")}
              <ChevronDown size={15} />
            </button>
          )}
        </div>
      )}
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
            onChoose={!projectLocked && !session && !target.cwd
              ? (projectId, sessionId) => {
                  const next = { projectId, sessionId, cwd: "" };
                  const key = composerKey(next);
                  const prior = board.book.drafts.get(key) as typeof draft | undefined;
                  if (prior && (prior.text || prior.accept || prior.model || prior.refs.length))
                    return false;
                  board.book.drafts.set(key, { ...draft, intent, model: sessionId ? "" : model });
                  select(next);
                  return true;
                }
              : undefined}
          />
          {board.snapshot.workControl && <Agreement mode={involvement} change={value => customize({ involvement: value })} />}
        </div>
      )}
      {(proposal || uncertain) && (
        <div className="cc-compose-options cc-row cc-advice" role="status">
          <span className="cc-grow">{proposal ? t("intentProposal", { action: [t(`intent.${intent}`), project?.name].filter(Boolean).join(" · ") }) : t("intentUncertain")}</span>
          {proposal && <button type="button" className="cc-primary" disabled={!!disabled} onClick={() => void dispatch()}>{t("intentConfirm", { action })}</button>}
          <button
            type="button"
            className="cc-link"
            onClick={() => {
              chooseMode(local);
              open("quick");
            }}
          >
            {t("intentAdjust")}
          </button>
        </div>
      )}
      <div className="cc-compose">
        <button type="button" aria-label={t("options")} title={t("options")} aria-expanded={expanded} className="cc-toggle" onClick={() => open(expanded ? "closed" : "quick")}>
          {expanded ? <Minus size={18} /> : <Plus size={18} />}
        </button>
        <textarea
          ref={editorRef}
          rows={1}
          value={text}
          aria-label={t("input")}
          aria-describedby={footnoteId}
          placeholder={t(board.problem ? "draftOnly" : `prompt.${local}`)}
          disabled={board.busy}
          onChange={e => update({ ...draft, text: e.target.value })}
          onKeyDown={(e) => {
            if (!e.nativeEvent.isComposing && e.keyCode !== 229 && e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              submit();
            }
          }}
        />
        {checking && <button type="button" className="cc-link" onClick={() => update({ ...draft })}>{t("cancel")}</button>}
        {!proposal && (
          <button type="button" className="cc-primary" disabled={!!disabled} onClick={submit}>
            {checking ? t("intentChecking") : action}
          </button>
        )}
      </div>
      <div className="cc-footnote" id={footnoteId}>
        {checkOnSend
          ? <small>{[t("intentCost"), mayChooseModel && t("intentModelCost")].filter(Boolean).join(" ")}</small>
          : mayChooseModel && <small>{t("decider.dispatch")}</small>}
        {work && crossing && !advanced && <small className="cc-warn">{t(crossProject ? "sharing" : "checkSharing")}</small>}
        {[board.host, ...(invalid ? [t("conflict")] : destination), work && blocked && t("blocked"), work && stale && t("conflict"), work && referenceTitles.join(" / "), board.problem && t("draftOnly")].filter(Boolean).join(" · ")}
      </div>
    </>
  );
}
