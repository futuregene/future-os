import type { CouncilQuestion } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { councilExamples, councilProjectIdeas } from "@future-os/remote-protocol";
import { ArrowRight, Calculator, CalendarDays, Check, ChevronDown, FolderPlus, Headphones } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Estimate } from "./Estimate";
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
        <small>{desk.discovery?.data.groups.length ? t("scan.suggestions", { n: desk.discovery.data.groups.length }) : t("start.preview")}</small>
      </span>
      <ArrowRight size={16} />
    </button>
  );
}
