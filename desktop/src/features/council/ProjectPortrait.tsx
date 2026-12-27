import type { CouncilProject } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { ChevronRight, Folder } from "lucide-react";
import { useTranslation } from "react-i18next";
import { delivered, owner, projectStreams } from "./navigation";
import { Confirm } from "./Shared";

interface ProjectProps {
  desk: Desk;
  project: CouncilProject;
}

// Only quote a title that resolves to one current source. Do not fill gaps
// from the last conversation, project memory, working directory or message body.
function portrait({ desk, project }: ProjectProps) {
  const { entries } = desk.board.snapshot;
  const { id, portrait: profile } = project;
  const work = entries.filter(entry => entry.projectId === id && !entry.folded && !entry.sourceId && (entry.kind === "work" || entry.kind === "idea")
    && (!entry.sessionId || owner(desk.board, entry.sessionId)?.id === id));
  const recent = profile?.recent ?? work.sort((a, b) => b.updatedAtMs - a.updatedAtMs);
  const sources = recent.slice(0, 3).flatMap((source) => {
    const entry = work.find(item => item.id === source.id && item.title === source.title);
    if (!entry?.title.trim() || entries.filter(item => item.id === source.id).length !== 1)
      return [];
    return [entry];
  });
  const focus = profile?.focus ?? projectStreams(project).streams.filter(stream => stream.members.size).map(stream => stream.name);
  return { sources, focus: [...new Set(focus)].slice(0, 3) };
}

export function ProjectCard({ desk, project }: ProjectProps) {
  const { t } = useTranslation("council");
  const { entries, duties } = desk.board.snapshot;
  const { sources, focus } = portrait({ desk, project });
  const { id, name, participation, paused, goal, description, portrait: profile } = project;
  const results = profile?.delivered ?? entries.filter(item => item.projectId === id && delivered(item)).length;
  const active = duties.filter(item => item.projectId === id && item.state === "active").length;
  return (
    <button type="button" className="cc-panel cc-pad cc-stack cc-project-card" onClick={() => desk.go({ kind: "project", id })}>
      <h2>
        <Folder size={18} />
        {name}
      </h2>
      {(goal || description) && <p>{goal || description}</p>}
      {!!focus.length && <span className="cc-row cc-focus-tags">{focus.map(value => <span key={value}>{value}</span>)}</span>}
      {sources[0] && <small className="cc-recent-title">{t("portrait.latest", { title: sources[0].title })}</small>}
      <small className="cc-project-counts">
        {[
          t(paused ? "state.paused" : `participation.${participation}`),
          profile?.workCount && t("portrait.work", { n: profile.workCount }),
          results && t("outputCount", { n: results }),
          active && t("dutyCount", { n: active }),
        ].filter(Boolean).join(" · ")}
      </small>
    </button>
  );
}

export function ProjectSources({ desk, project }: ProjectProps) {
  const { t } = useTranslation("council");
  const { sources, focus } = portrait({ desk, project });
  if (!project.portrait && !sources.length)
    return null;
  return (
    <section className="cc-project-sources">
      {project.portrait && (
        <small>
          {[t("portrait.work", { n: project.portrait.workCount }), t("outputCount", { n: project.portrait.delivered }), ...focus].join(" · ")}
        </small>
      )}
      {!!sources.length && <h3>{t("portrait.recent")}</h3>}
      {sources.map(source => (
        <button className="cc-link" type="button" key={source.id} onClick={() => desk.go({ kind: "entry", entry: source })}>
          <span dir="auto">{source.title}</span>
          <ChevronRight size={15} />
        </button>
      ))}
    </section>
  );
}

export function FilingSuggestions({ desk }: { desk: Desk }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { sessions, projects, filingSuggestions } = board.snapshot;
  const suggestions = filingSuggestions?.flatMap(({ projectId, sessionId, stamp }) => {
    const targets = projects.filter(p => p.id === projectId);
    const matches = sessions.filter(s => s.id === sessionId);
    const project = targets[0];
    const session = matches[0];
    if (!stamp || !projectId || !sessionId || targets.length !== 1 || matches.length !== 1 || !project?.name.trim() || project.paused || !session?.title.trim()
      || owner(board, sessionId) || session.question || !["idle", "completed", "failed"].includes(session.status)) {
      return [];
    }
    const change = { op: "confirmFiling", sessionId, stamp, projectId } as const;
    return [
      <div className="cc-row" key={JSON.stringify([stamp, sessionId, session.title, session.submitStamp, session.updatedAtMs, projectId, project.revision, project.name])}>
        <button className="cc-link cc-grow" type="button" onClick={() => desk.go({ kind: "session", id: sessionId })}>{session.title}</button>
        <Confirm
          label={t("portrait.add", { project: project.name })}
          detail={t("portrait.consent", { host: board.host, session: session.title, project: project.name })}
          disabled={!board.canSend || !session.submitStamp || board.locked(change)}
          onConfirm={() => void board.mutate(change)}
        />
      </div>,
    ];
  });
  if (!suggestions?.length)
    return null;
  return (
    <section className="cc-panel cc-pad cc-filing-suggestions">
      <h2>{t("portrait.suggested")}</h2>
      <small>{t("portrait.review")}</small>
      {suggestions}
    </section>
  );
}
