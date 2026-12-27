import type { CouncilDiscovery, CouncilQuestion } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { councilCreateProject, councilExamples, councilProjectIdeas } from "@future-os/remote-protocol";
import { ArrowRight, Calculator, CalendarDays, Check, ChevronDown, FolderPlus, Headphones } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Estimate } from "./Estimate";
import { Confirm } from "./Shared";
import "./getting-started.css";

const icons = [Calculator, CalendarDays, Headphones];

// No session, controller or outbox: a practice choice can never be submitted.
function Practice({ question, index }: { question: CouncilQuestion; index: number }) {
  const { t } = useTranslation("council");
  const [picked, setPicked] = useState("");
  const [expanded, setExpanded] = useState(false);
  const Icon = icons[index]!;
  return (
    <details className="cc-practice cc-panel" onToggle={e => setExpanded(e.currentTarget.open)}>
      <summary>
        <span className="cc-icon"><Icon size={19} /></span>
        <span className="cc-grow">
          <small>{t("start.example", { n: index + 1 })}</small>
          <strong>{question.title}</strong>
        </span>
        {picked && <Check size={16} />}
        <ChevronDown size={17} />
      </summary>
      <div className="cc-stack">
        <p>{question.context}</p>
        {expanded && question.brief && <Estimate question={question} />}
        <div className="cc-row">
          {question.options.map(option => (
            <button type="button" key={option.id} className="cc-sub" aria-pressed={picked === option.id} onClick={() => setPicked(option.id)}>{option.label}</button>
          ))}
        </div>
        {picked && <p role="status">{question.options.find(o => o.id === picked)!.note}</p>}
      </div>
    </details>
  );
}

export function PracticeBriefs({ book }: { book: Desk["board"]["book"] }) {
  const { t, i18n } = useTranslation("council");
  const [hidden, setHidden] = useState(book.examplesHidden);
  return (
    <section className="cc-practice-list">
      <div className="cc-row">
        <small className="cc-grow">{t(hidden ? "example" : "start.hint")}</small>
        <button
          type="button"
          className="cc-link"
          onClick={() => {
            book.examplesHidden = !hidden;
            setHidden(!hidden);
          }}
        >
          {t(hidden ? "start.show" : "start.hide")}
        </button>
      </div>
      {!hidden && councilExamples(i18n.language.startsWith("zh")).map((question, index) => <Practice question={question} index={index} key={question.id} />)}
    </section>
  );
}

export function ProjectInvite({ desk, open }: { desk: Desk; open: () => void }) {
  const { t } = useTranslation("council");
  const { snapshot } = desk.board;
  if (snapshot.projects.length || !(desk.discovery ? desk.discovery.data.count : councilProjectIdeas(snapshot).length))
    return null;
  return (
    <button type="button" className="cc-invite cc-panel cc-pad" onClick={open}>
      <FolderPlus size={21} />
      <span className="cc-grow">
        <strong>{t("start.ideas")}</strong>
        <small>{desk.discovery ? t("scan.suggestions", { n: desk.discovery.data.count }) : t("start.preview")}</small>
      </span>
      <ArrowRight size={16} />
    </button>
  );
}

type Idea = CouncilDiscovery["groups"][number];

function ProjectIdea({ desk, idea }: { desk: Desk; idea: Idea }) {
  const { name, sessions, workstreams, projectId, projectRevision, generation } = idea;
  const { t } = useTranslation("council");
  const [title, setTitle] = useState(name);
  const [omit, setOmit] = useState<string[]>([]);
  const chosen = sessions.filter(s => s.submitStamp && !omit.includes(s.id));
  const { board } = desk;
  const adding = projectId !== undefined;
  const project = board.snapshot.projects.find(p => p.id === projectId);
  const stale = adding && (!project || project.paused || project.revision !== projectRevision);
  const change = councilCreateProject(project?.name ?? title, chosen);
  if (projectId !== undefined)
    change.projectId = projectId;
  if (projectRevision !== undefined)
    change.projectRevision = projectRevision;
  if (generation !== undefined)
    change.generation = generation;
  const duplicate = !adding && board.snapshot.projects.some(p => p.name.trim().toLowerCase() === change.name.toLowerCase());
  return (
    <article className="cc-panel cc-pad cc-idea">
      {adding
        ? <h3>{change.name}</h3>
        : (
            <label>
              {t("start.name")}
              <input maxLength={120} value={title} onChange={e => setTitle(e.target.value)} />
            </label>
          )}
      {stale && <small className="cc-warn">{t("scan.changed")}</small>}
      {!!workstreams?.length && <small>{t("scan.streams", { names: workstreams.join(" · ") })}</small>}
      {duplicate && <small className="cc-warn">{t("start.taken")}</small>}
      <div>
        {sessions.map(s => (
          <label key={s.id}>
            <input type="checkbox" disabled={!s.submitStamp} checked={!!s.submitStamp && !omit.includes(s.id)} onChange={e => setOmit(e.target.checked ? omit.filter(id => id !== s.id) : [...omit, s.id])} />
            <span className="cc-grow">{s.title}</span>
            {!s.submitStamp && <small>{t("scan.readOnly", { status: t(`state.${s.status}`) })}</small>}
          </label>
        ))}
      </div>
      <Confirm
        key={JSON.stringify([change, stale])}
        label={adding ? t("scan.add", { name: change.name, n: chosen.length }) : t("start.create", { n: chosen.length })}
        detail={[board.host, change.name, ...chosen.map(s => s.title)].join(" · ")}
        disabled={stale || duplicate || !change.name || !chosen.length || !board.canSend || board.locked(change)}
        onConfirm={() => void board.mutate(change)}
      />
    </article>
  );
}

export function ProjectIdeas({ desk }: { desk: Desk }) {
  const { t } = useTranslation("council");
  const { discovery } = desk;
  if (discovery && (discovery.failed || discovery.data.state !== "ready"))
    return null;
  const ideas: Idea[] = discovery ? discovery.data.groups : councilProjectIdeas(desk.board.snapshot);
  if (!ideas.length)
    return null;
  return (
    <section className="cc-ideas" hidden={discovery?.loading}>
      {!discovery && (
        <>
          <h2>
            <FolderPlus size={18} />
            {t("start.ideas")}
          </h2>
          <p>{t("start.explain")}</p>
        </>
      )}
      <div className="cc-projects">
        {ideas.map((idea) => {
          const key = [desk.board.binding, discovery?.data.generation, idea.generation, idea.projectId, idea.projectRevision, idea.name, idea.workstreams, idea.sessions.map(s => [s.id, s.submitStamp])];
          return <ProjectIdea key={JSON.stringify(key)} desk={desk} idea={idea} />;
        })}
      </div>
    </section>
  );
}
