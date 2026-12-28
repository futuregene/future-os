import type { CouncilProject, CouncilSession } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { councilProjectIdeas, councilProjectList } from "@future-os/remote-protocol";
import { ChevronDown, ChevronUp, FolderPlus, ShieldAlert } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { ProjectIdeas } from "./Discovery";
import { HistoryPager } from "./HistoryPager";
import { Memory } from "./Memory";
import { delivered, owner, projectStreams, questionFor } from "./navigation";
import { FilingSuggestions, ProjectCard, ProjectSources } from "./ProjectPortrait";
import { Confirm, RecordDetails, Row, SourceLink } from "./Shared";
import { SessionStreams, StreamFilter, StreamManager } from "./Workstreams";
import "./project-list.css";

function NewProject({ desk, close }: { desk: Desk; close: () => void }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const [name, setName] = useState("");
  const [goal, setGoal] = useState("");
  const [description, setDescription] = useState("");
  const change = { op: "saveProject", name: name.trim(), goal: goal.trim(), description: description.trim(), brief: "", paused: false } as const;
  const taken = board.snapshot.projects.some(item => item.name.trim().toLowerCase() === change.name.toLowerCase());
  const disabled = !change.name || taken || !board.writable || board.locked(change);
  return (
    <form
      className="cc-create-project cc-panel cc-pad cc-stack"
      onSubmit={async (event) => {
        event.preventDefault();
        if (disabled)
          return;
        const form = event.currentTarget;
        const receipt = await board.mutate(change);
        if (receipt?.status === "saved") {
          close();
          if (receipt.entryId && form.isConnected && !form.closest("[hidden]"))
            desk.go({ kind: "project", id: receipt.entryId });
        }
      }}
    >
      <div className="cc-row">
        <label className="cc-grow">
          {t("start.name")}
          <input name="name" required maxLength={120} disabled={board.busy} value={name} onChange={e => setName(e.target.value)} />
        </label>
        <label className="cc-grow">
          {t("goal")}
          <input name="goal" maxLength={240} disabled={board.busy} value={goal} onChange={e => setGoal(e.target.value)} />
        </label>
      </div>
      <label>
        {t("description")}
        <textarea name="description" rows={2} maxLength={1000} disabled={board.busy} value={description} onChange={e => setDescription(e.target.value)} />
      </label>
      {taken && <small role="alert" className="cc-warn">{t("start.taken")}</small>}
      <div className="cc-row">
        <small className="cc-grow">{t("manual.hint")}</small>
        <button type="button" onClick={close}>{t("cancel")}</button>
        <button type="submit" className="cc-primary" disabled={disabled}>{t("manual.create")}</button>
      </div>
    </form>
  );
}

export function Projects({ desk }: { desk: Desk }) {
  const { t } = useTranslation("council");
  const [creating, setCreating] = useState(false);
  const [order, setOrder] = useState<"recent" | "name" | "size">("recent");
  const { sessions, decider } = desk.board.snapshot;
  const projects = councilProjectList(desk.board.snapshot, order);
  const ideas = desk.discovery?.data.groups ?? councilProjectIdeas(desk.board.snapshot);
  const [expanded, setExpanded] = useState(!!projects.length && !!desk.discovery?.showResults);
  const panelRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (expanded)
      panelRef.current?.scrollIntoView?.({ block: "nearest" });
  }, [expanded]);
  const unassigned = sessions.filter(item => !owner(desk.board, item.id));
  return (
    <>
      <div className="cc-row cc-heading">
        <h1>{t("projects")}</h1>
        {projects.length > 1 && (
          <label className="cc-project-sort">
            {t("projectList.sort")}
            <select value={order} onChange={event => setOrder(event.target.value as typeof order)}>
              {(["recent", "name", "size"] as const).map(value => <option key={value} value={value}>{t(`projectList.${value}`)}</option>)}
            </select>
          </label>
        )}
        <div className="cc-row cc-end">
          {!!projects.length && (desk.discovery || !!ideas.length) && (
            <button type="button" className="cc-ideas-toggle" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
              {t("start.ideas")}
              {expanded ? <ChevronUp size={15} /> : <ChevronDown size={15} />}
            </button>
          )}
        </div>
        {decider && !creating && (
          <button type="button" className="cc-new-project cc-primary" disabled={!desk.board.writable} onClick={() => setCreating(true)}>
            <FolderPlus size={17} />
            {t("manual.new")}
          </button>
        )}
      </div>
      {decider && creating && <NewProject desk={desk} close={() => setCreating(false)} />}
      {!projects.length && !desk.discovery && <p>{t("projectHint")}</p>}
      {!!projects.length && (
        <div className="cc-projects cc-project-list cc-panel">
          {projects.map(project => <ProjectCard key={project.id} project={project} desk={desk} />)}
        </div>
      )}
      {(!projects.length || expanded) && (
        <div ref={panelRef}>
          <ProjectIdeas desk={desk} ideas={ideas} />
        </div>
      )}
      <FilingSuggestions desk={desk} />
      {!!unassigned.length && (
        <details className="cc-unassigned">
          <summary>{t("unassigned")}</summary>
          <div className="cc-panel cc-group">
            {unassigned.map(item => <Row key={item.id} title={item.title} note={t(`state.${item.status}`)} onClick={() => desk.go({ kind: "session", id: item.id })} />)}
          </div>
        </details>
      )}
    </>
  );
}

function ProjectForm({ desk, project }: { desk: Desk; project: CouncilProject }) {
  const { t } = useTranslation("council");
  const { id, revision, name, description, goal, brief, paused } = project;
  const [draft, setDraft] = useState({ name, description, goal, brief, paused });
  return (
    <details>
      <summary>{t("editProject")}</summary>
      <div className="cc-stack">
        <small>{t("revision", { n: revision })}</small>
        {(["name", "description", "goal", "brief"] as const).map(field => (
          <label key={field}>
            {t(field)}
            <textarea value={draft[field]} rows={field === "name" ? 1 : 3} onChange={e => setDraft({ ...draft, [field]: e.target.value })} />
          </label>
        ))}
        <label>
          <input type="checkbox" checked={draft.paused} onChange={e => setDraft({ ...draft, paused: e.target.checked })} />
          {t("pauseProject")}
        </label>
        <small>{t("pauseHint")}</small>
        <button type="button" className="cc-primary" disabled={!desk.board.writable || !draft.name.trim()} onClick={() => void desk.board.mutate({ op: "saveProject", id, revision, ...draft })}>{t("save")}</button>
      </div>
    </details>
  );
}

export function ProjectDetail({ desk, project }: { desk: Desk; project: CouncilProject }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { id, revision, name, goal, description, sessionIds, brief, participation, paused, workstreamRevision } = project;
  const { snapshot } = board;
  // Retired checks survive only as host-side locks, explained and removable here.
  const bindings = snapshot.duties.filter(item => item.projectId === id && item.state !== "ended");
  const entries = snapshot.entries.filter(item => item.projectId === id);
  const [selected, setSelected] = useState("");
  const view = projectStreams(project);
  const stream = view.streams.find(item => item.id === selected);
  const members = stream?.members ?? view.all;
  const visibleEntries = stream ? entries.filter(item => item.sessionId && members.has(item.sessionId)) : entries;
  const outputs = visibleEntries.filter(delivered);
  const sessions = new Map(snapshot.sessions.filter(item => members.has(item.id)).map(item => [item.id, item]));
  // Absence from a single page, an offline cache or a partial catalogue
  // cannot establish that the underlying conversation disappeared.
  const complete = board.memoryProject === id && !board.problem && snapshot.agentAvailable && !snapshot.partial && !snapshot.moreHistory && !snapshot.historyPage && !board.page;
  const deletable = !sessionIds.length && !entries.length && !project.portrait?.workCount && !bindings.length;
  const supportsStreams = workstreamRevision !== undefined;
  const questions = [...sessions.values()].map((session) => {
    const item = questionFor(board, session);
    return item && <Row key={session.id} title={item.question.title} note={t(item.context.kind === "invitation" ? "invite" : "decision")} onClick={() => desk.go({ kind: "review", questions: [item] })} />;
  });
  const history = (
    <>
      <h2>{t("history")}</h2>
      <HistoryPager board={board} />
      <div className="cc-history">
        {stream && !members.size && <p>{t("stream.empty")}</p>}
        {visibleEntries.filter(item => !delivered(item)).map(item => <Row key={item.id} title={item.title} note={t(`state.${item.status}`)} onClick={() => desk.go({ kind: "entry", entry: item })} />)}
        {[...view.all].filter(key => members.has(key) && (complete || sessions.has(key))).map((sessionId) => {
          const session = sessions.get(sessionId);
          if (!session) {
            const change = { op: "assign", previousProjectId: id, projectId: null, sessionId } as const;
            return <Confirm key={sessionId} label={t("detach")} detail={[board.host, name, sessionId].join(" · ")} disabled={!board.writable || board.locked(change)} onConfirm={() => void board.mutate(change)} />;
          }
          const tags = view.streams.filter(item => item.members.has(sessionId)).map(item => item.name);
          return <Row key={sessionId} title={session.title} note={[t(`state.${session.status}`), ...tags].join(" · ")} onClick={() => desk.go({ kind: "session", id: sessionId })} />;
        })}
      </div>
    </>
  );
  return (
    <>
      {paused && <strong className="cc-warn">{t("state.paused")}</strong>}
      <h1>{name}</h1>
      {(goal || description) && <p>{goal || description}</p>}
      {brief && (
        <details>
          <summary>{t("brief")}</summary>
          <p>{brief}</p>
        </details>
      )}
      {supportsStreams && <StreamFilter view={view} selected={stream?.id ?? ""} select={setSelected} />}
      {!!outputs.length && <h2>{t("outputs")}</h2>}
      {outputs.map(item => <Row key={item.id} title={item.title} note={item.buildId} onClick={() => desk.go({ kind: "entry", entry: item })} />)}
      {supportsStreams && questions}
      {!stream && <ProjectSources project={project} desk={desk} />}
      {snapshot.decider && desk.discovery && (
        <div className="cc-related cc-row">
          <Confirm
            key={JSON.stringify([revision, snapshot.decider.revision, desk.discovery.data.generation])}
            label={t("manual.find")}
            detail={[board.host, name, t(snapshot.decider.enabled ? "scan.notice" : "manual.replace")].join(" · ")}
            disabled={paused || desk.discovery.disabled}
            onConfirm={() => desk.discovery!.run({ action: "restart", projectId: id, projectRevision: revision })}
          />
          <small className="cc-grow">{t(snapshot.autoOrganize ? "manual.automatic" : "manual.future")}</small>
        </div>
      )}
      {supportsStreams && history}
      {supportsStreams && <StreamManager board={board} project={project} revision={workstreamRevision} />}
      {!supportsStreams && questions}
      <details className="cc-participation cc-divider">
        <summary>{[t("participate"), t(`participation.${participation}`)].join(" · ")}</summary>
        <div className="cc-row">
          {(["delegate", "decisions", "explore", "lead"] as const).map(mode => (
            <button
              className="cc-sub"
              key={mode}
              type="button"
              aria-pressed={participation === mode}
              disabled={!board.writable}
              onClick={() => void board.mutate({ op: "participation", id, revision, participation: mode })}
            >
              {t(`participation.${mode}`)}
            </button>
          ))}
        </div>
        <small>{t("participationHint")}</small>
      </details>
      <details>
        <summary>{t("phasePrefs")}</summary>
        {(["plan", "implement", "review"] as const).map((phase) => {
          const preference = snapshot.phasePreferences?.find(p => p.projectId === id && p.phase === phase);
          const change = { op: "phaseParticipation" as const, phase, projectId: id, revision: preference?.revision ?? 0, participation: preference?.participation ?? participation };
          return (
            <label className="cc-pad" key={phase}>
              {t(phase)}
              <select
                aria-label={t(phase)}
                disabled={!board.writable || board.locked(change)}
                value={preference?.participation ?? ""}
                onChange={e => void board.mutate({ ...change, participation: e.target.value as CouncilProject["participation"] })}
              >
                <option disabled value="">
                  {t("projectDefault")}
                  {" "}
                  ·
                  {" "}
                  {t(`participation.${participation}`)}
                </option>
                {["delegate", "decisions", "explore", "lead"].map(mode => <option value={mode} key={mode}>{t(`participation.${mode}`)}</option>)}
              </select>
            </label>
          );
        })}
      </details>
      <Memory desk={desk} projectId={id} />
      {!supportsStreams && history}
      {!!bindings.length && (
        <details className="cc-divider">
          <summary>{t("legacyBindings")}</summary>
          <small>{t("unlinkHint")}</small>
          {bindings.map((item) => {
            const change = { op: "controlDuty", id: item.id, revision: item.revision, action: "end" } as const;
            const source = snapshot.sessions.find(s => s.id === item.sourceId)?.title ?? item.sourceId;
            return (
              <Confirm
                key={`${item.id}:${item.revision}`}
                label={t("unlink", { title: item.title })}
                detail={`${board.host} · ${name} · ${source} · ${item.title} · ${t("unlinkHint")}`}
                disabled={!board.writable || board.locked(change)}
                onConfirm={() => void board.mutate(change)}
              />
            );
          })}
        </details>
      )}
      <ProjectForm key={`form:${revision}`} project={project} desk={desk} />
      <Confirm
        key={revision}
        label={t("removeProject")}
        disabled={!deletable || !board.writable}
        detail={t("removeHint", { name, host: board.host })}
        onConfirm={async () => {
          const receipt = await board.mutate({ op: "removeProject", id, projectId: id, revision });
          if (receipt?.status === "saved")
            desk.back();
        }}
      />
      {!deletable && <small>{t("notEmpty")}</small>}
    </>
  );
}

export function SessionDetail({ desk, session }: { desk: Desk; session: CouncilSession }) {
  const { t, i18n } = useTranslation("council");
  const { board } = desk;
  const project = owner(board, session.id);
  const question = questionFor(board, session);
  const [target, setTarget] = useState(project?.id ?? "");
  const approval = session.status === "approval";
  return (
    <>
      <small>{[project?.name ?? t("noProject"), t(`state.${session.status}`), formatDateTime(new Date(session.updatedAtMs).toISOString(), i18n.language)].filter(Boolean).join(" · ")}</small>
      <h1>{session.title}</h1>
      <p>{session.summary}</p>
      {approval && (
        <div className="cc-row cc-warn">
          <ShieldAlert size={18} />
          {t("approvalHint")}
        </div>
      )}
      <div className="cc-row">
        <SourceLink desk={desk} sessionId={session.id} label={t(approval ? "authorize" : "conversation")} />
        {question && <button type="button" className="cc-sub" onClick={() => desk.go({ kind: "review", questions: [question] })}>{question.question.title}</button>}
      </div>
      {board.snapshot.entries.filter(item => item.sessionId === session.id).map(entry => <Row key={entry.id} title={entry.title} note={t(`state.${entry.status}`)} onClick={() => desk.go({ kind: "entry", entry })} />)}
      <details className="cc-assignment">
        <summary>{t("assignment")}</summary>
        <div className="cc-row">
          <label>
            {t("project")}
            <select value={target} onChange={e => setTarget(e.target.value)}>
              <option value="">{t("noProject")}</option>
              {board.snapshot.projects.map(item => <option value={item.id} key={item.id}>{item.name}</option>)}
            </select>
          </label>
          <button type="button" className="cc-sub" disabled={!board.writable || target === (project?.id ?? "")} onClick={() => void board.mutate({ op: "assign", projectId: target || null, previousProjectId: project?.id ?? null, sessionId: session.id })}>{t("assign")}</button>
        </div>
        {project?.workstreamRevision !== undefined && <SessionStreams key={project.workstreamRevision} board={board} project={project} revision={project.workstreamRevision} sessionId={session.id} />}
      </details>
      <RecordDetails text={[session.cwd, session.model, session.runId].filter(Boolean).join(" · ")} />
    </>
  );
}
