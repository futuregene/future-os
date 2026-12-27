import type { CouncilEntry, CouncilInvolvement, CouncilMutation, CouncilPhase } from "@future-os/remote-protocol";
import type { Desk, Reference } from "./navigation";
import { Minus, Plus } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { owner, reference, sameReference } from "./navigation";
import { Routing } from "./Routing";
import { useCouncilDraft } from "./useCouncil";
import { Agreement } from "./WorkControl";

type Intent = "delegate" | "explore" | "idea" | "duty";

interface Target { projectId: string; sessionId: string; cwd: string }

function composerKey(target: Target, entry?: CouncilEntry) {
  return JSON.stringify(["composer", target.projectId, target.sessionId, target.cwd, entry?.id, entry?.revision, entry?.buildId]);
}

export function Composer({ desk, projectId = "", sessionId = "", entry }: { desk: Desk; projectId?: string; sessionId?: string; entry?: CouncilEntry }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { projects, sessions } = board.snapshot;
  const [expanded, setExpanded] = useState(false);
  const [target, select] = useCouncilDraft(board, JSON.stringify(["target", projectId, sessionId, entry?.id, entry?.revision]), { projectId, sessionId, cwd: "" });
  const [intent, setIntent] = useState<Intent>("delegate");
  const project = projects.find(item => item.id === target.projectId);
  const session = sessions.find(item => item.id === target.sessionId);
  const available = sessions.filter(item => (owner(board, item.id)?.id ?? "") === target.projectId);
  // A session cwd may be private scratch, not a permitted destination for a new run.
  const folders = Array.from(new Set(desk.workspacePaths.filter(Boolean)));
  const key = composerKey(target, entry);
  return (
    <footer className="cc-footer">
      {expanded && (
        <div className="cc-compose-options cc-row">
          <label>
            {t("project")}
            <select disabled={!!sessionId || !!projectId} value={target.projectId} onChange={e => select({ projectId: e.target.value, sessionId: "", cwd: "" })}>
              <option value="">{t("noProject")}</option>
              {projects.map(item => <option value={item.id} key={item.id}>{item.name}</option>)}
            </select>
          </label>
          <label>
            {t("sessionLabel")}
            <select disabled={!!sessionId} value={target.sessionId} onChange={e => select({ ...target, sessionId: e.target.value, cwd: "" })}>
              <option value="">{t("newSession")}</option>
              {available.map(item => <option key={item.id} value={item.id}>{item.title}</option>)}
            </select>
          </label>
          {!session && (
            <label>
              {t("workspace")}
              <select value={target.cwd} onChange={e => select({ ...target, cwd: e.target.value })}>
                <option value="">{t("defaultWorkspace")}</option>
                {folders.map(folder => <option key={folder}>{folder}</option>)}
              </select>
            </label>
          )}
        </div>
      )}
      <Input
        key={key}
        draftKey={key}
        entry={entry}
        select={projectId || sessionId || entry ? undefined : select}
        initialIntent={intent}
        setIntent={setIntent}
        desk={desk}
        target={target}
        invalid={(!!target.projectId && !project) || (!!target.sessionId && !available.includes(session!)) || (!!target.cwd && !folders.includes(target.cwd))}
        expanded={expanded}
        expand={setExpanded}
      />
    </footer>
  );
}

function Input({ desk, target, invalid, draftKey, expanded, expand, initialIntent, setIntent, select, entry }: {
  select?: (target: Target) => void;
  entry?: CouncilEntry;
  initialIntent: Intent;
  setIntent: (intent: Intent) => void;
  desk: Desk;
  target: Target;
  invalid: boolean;
  draftKey: string;
  expanded: boolean;
  expand: (open: boolean) => void;
}) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { projects, sessions, models, policy, decider } = board.snapshot;
  const project = projects.find(item => item.id === target.projectId);
  const session = sessions.find(item => item.id === target.sessionId);
  const empty = { involvement: "delegate" as CouncilInvolvement, text: "", accept: "", model: "", phase: "implement" as CouncilPhase, intent: initialIntent, refs: (entry ? [reference(entry)] : []) as Reference[] };
  const [draft, update] = useCouncilDraft(board, draftKey, empty);
  const { text, accept, model, phase, intent, refs, involvement = "delegate" } = draft;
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
  const mayChooseModel = decider?.enabled && policy.mode === "auto" && work && !session && !model
    && policy.profiles.filter(p => !p.localOnly && p.phases.includes(phase) && models.includes(p.model)).length > 1;
  const mutation: CouncilMutation | null = work
    ? { op: "submit", ...(board.snapshot.workControl && { involvement }), projectId: project?.id, sessionId: session?.id, sessionStamp: session?.submitStamp, cwd: target.cwd || undefined, intent, text, accept, phase, model: model || undefined, references, crossProject: (crossing && crossProject) || undefined }
    : intent === "idea" ? { op: "saveEntry", kind: "idea", text, projectId: project?.id } : null;
  const blocked = missingControl || project?.paused || session?.status === "approval" || !!session?.question || (!!model && !models.includes(model));
  const disabled = !text.trim() || invalid || board.busy || (work && (blocked || !board.canSend || stale || (crossing && (!project || !crossProject)))) || (mutation && (!board.writable || board.locked(mutation)));
  const destination = work ? [project?.name ?? (session ? t("noProject") : t("newProject")), session?.title ?? t("newSession"), target.cwd] : [project?.name, t(`intent.${intent}`)];

  async function send() {
    if (disabled)
      return;
    if (!mutation) {
      if (project)
        desk.go({ kind: "draft", projectId: project.id, title: text });
      else expand(true);
      return;
    }
    const receipt = await board.mutate(mutation, draftKey);
    if (receipt?.status === (work ? "accepted" : "saved")) {
      setConsent(undefined);
      update({ ...empty, intent });
      expand(false);
    }
  }

  return (
    <>
      {work && expanded && (
        <div className="cc-compose-options cc-row">
          <label>
            {t("phase")}
            <select
              value={phase}
              onChange={(e) => {
                setConsent(undefined);
                update({ ...draft, phase: e.target.value as CouncilPhase });
              }}
            >
              {["plan", "implement", "review"].map(item => <option key={item} value={item}>{t(item)}</option>)}
            </select>
          </label>
          {!session && (
            <label>
              {t("model")}
              <select
                value={model}
                onChange={(e) => {
                  setConsent(undefined);
                  update({ ...draft, model: e.target.value });
                }}
              >
                <option value="">{t("defaultModel")}</option>
                {models.map(item => <option key={item}>{item}</option>)}
              </select>
            </label>
          )}
          <input className="cc-grow" aria-label={t("accept")} placeholder={t("accept")} value={accept} onChange={e => update({ ...draft, accept: e.target.value })} />
        </div>
      )}
      {work && expanded && (
        <Routing
          key={JSON.stringify([board.peer?.bridgeInstanceId, board.problem])}
          board={board}
          invalid={invalid || stale}
          projectId={project?.id}
          text={text}
          phase={phase}
          intent={intent}
          refs={refs}
          crossProject={crossProject}
          onShare={share => setConsent(share ? { refs, receiver } : undefined)}
          onChange={next => update({ ...draft, refs: next })}
          onModel={session
            ? undefined
            : (value) => {
                setConsent(undefined);
                update({ ...draft, model: value });
              }}
          onChoose={select && !session && !target.cwd
            ? (projectId, sessionId) => {
                const next = { projectId, sessionId, cwd: "" };
                const key = composerKey(next);
                const prior = board.book.drafts.get(key) as typeof draft | undefined;
                if (prior && (prior.text || prior.accept || prior.model || prior.refs.length))
                  return false;
                board.book.drafts.set(key, { ...draft, model: sessionId ? "" : model });
                select(next);
                return true;
              }
            : undefined}
        />
      )}
      {work && expanded && board.snapshot.workControl && (
        <Agreement mode={involvement} phase={phase} readOnly={readOnly} accept={accept} change={value => update({ ...draft, involvement: value })} />
      )}
      <div className="cc-compose">
        <button type="button" aria-expanded={expanded} className="cc-toggle" onClick={() => expand(!expanded)}>
          {expanded ? <Minus size={16} /> : <Plus size={16} />}
          {t("options")}
        </button>
        <textarea
          rows={1}
          value={text}
          aria-label={t("input")}
          placeholder={t(board.problem ? "draftOnly" : `prompt.${intent}`)}
          disabled={board.busy}
          onChange={e => update({ ...draft, text: e.target.value })}
          onKeyDown={(e) => {
            if (!e.nativeEvent.isComposing && e.keyCode !== 229 && e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              void send();
            }
          }}
        />
        {expanded && (
          <select
            aria-label={t("intentLabel")}
            value={intent}
            onChange={(e) => {
              setConsent(undefined);
              setIntent(e.target.value as Intent);
              update({ ...draft, intent: e.target.value as Intent });
              if (e.target.value === "duty" && !project)
                expand(true);
            }}
          >
            {["delegate", "explore", "idea", "duty"].map(value => <option key={value} value={value}>{t(`intent.${value}`)}</option>)}
          </select>
        )}
        <button type="button" className="cc-primary" disabled={!!disabled} onClick={() => void send()}>
          {t(intent === "duty" && !project ? "chooseProject" : `submit.${intent}`)}
        </button>
      </div>
      <div className="cc-footnote">
        {mayChooseModel && <small>{t("decider.dispatch")}</small>}
        {work && crossing && !expanded && <small className="cc-warn">{t(crossProject ? "sharing" : "checkSharing")}</small>}
        {[board.host, ...(invalid ? [t("conflict")] : destination), work && blocked && t("blocked"), work && stale && t("conflict"), work && referenceTitles.join(" / "), intent === "duty" && !project && t("chooseProject"), board.problem && t("draftOnly")].filter(Boolean).join(" · ")}
      </div>
    </>
  );
}
