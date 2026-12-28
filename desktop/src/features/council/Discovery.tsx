import type { CouncilDiscovery } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import type { Discovery } from "./useDiscovery";
import { councilCreateProject, councilProjectIdeas } from "@future-os/remote-protocol";
import { ArrowLeft, ArrowRight, ChevronDown, FolderPlus, RefreshCw } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Confirm } from "./Shared";
import "./discovery.css";

function Counts({ discovery }: { discovery: Discovery }) {
  const { t } = useTranslation("council");
  const { total, processed, messages, excluded, partial, failed } = discovery.data;
  return (
    <div className="cc-counts">
      <div className="cc-row">
        <strong>{t("scan.sessions", { total, processed })}</strong>
        <span className="cc-end">{t("scan.messages", { n: messages })}</span>
      </div>
      <progress max={total || 1} value={total ? processed : undefined} aria-label={t("scan.title")} />
      {!!(excluded || partial || failed) && <small>{t("scan.details", { excluded, partial, failed })}</small>}
    </div>
  );
}

function Retry({ discovery }: { discovery: Discovery }) {
  const { t } = useTranslation("council");
  const { data, run, disabled, target } = discovery;
  if (discovery.pendingTarget)
    return <button type="button" className="cc-primary" disabled={disabled} onClick={() => run({ action: "poll", page: 0 })}>{t("scan.retry")}</button>;
  if (data.state === "error" && data.targetId) {
    return target && !target.paused
      ? <button type="button" className="cc-primary" disabled={disabled} onClick={() => run({ action: "restart", projectId: target.id, projectRevision: target.revision })}>{t("scan.retry")}</button>
      : <small>{t("scan.changed")}</small>;
  }
  return (
    <button type="button" className="cc-primary" disabled={disabled} onClick={() => run(data.state === "error" ? { action: "restart" } : data.state === "new" ? { action: "start" } : { action: "poll", page: data.page })}>
      {t("scan.retry")}
    </button>
  );
}

export function Generating({ discovery, host }: { discovery: Discovery; host: string }) {
  const { t } = useTranslation("council");
  const { data, disabled, run, dismiss, failed, consent, flash, flashPending } = discovery;
  const error = failed || (!flashPending && !discovery.pendingTarget && data.state === "error");
  const offer = flash && (consent || (error && data.state === "error" && !data.targetId && !discovery.pendingTarget));
  return (
    <div className="cc-scroll cc-generating">
      <section className="cc-wrap cc-stack">
        <small>{[host, !flashPending && discovery.target?.name].filter(Boolean).join(" · ")}</small>
        <h1 aria-live="polite">{t(error ? "scan.error" : offer ? "scan.flashAsk" : consent ? "scan.ask" : "scan.title")}</h1>
        <p>{t(offer ? "scan.flashNotice" : "scan.hint")}</p>
        {offer && <p>{t("scan.flashOnly")}</p>}
        {!flashPending && discovery.decider && (!flash || discovery.pendingTarget || data.targetId) && <p>{t("decider.history")}</p>}
        {!consent && !flashPending && !discovery.pendingTarget && <Counts discovery={discovery} />}
        <div className="cc-row">
          {offer && (
            <button type="button" className="cc-primary" disabled={flash.disabled} onClick={() => flash.confirm(consent ? "start" : "restart")}>
              {t(consent ? "scan.flashStart" : "scan.flashRestart")}
            </button>
          )}
          {!offer && error && <Retry discovery={discovery} />}
          {!offer && !error && consent && <button type="button" className="cc-primary" disabled={disabled} onClick={() => run({ action: "start" })}>{t("scan.start")}</button>}
          <button type="button" className="cc-sub" disabled={disabled} onClick={() => run({ action: "skip" })}>{t("tour.skip")}</button>
          {(error || disabled) && <button type="button" onClick={dismiss}>{t("scan.continue")}</button>}
        </div>
      </section>
    </div>
  );
}

function ScanResult({ data }: { data: CouncilDiscovery }) {
  const { t } = useTranslation("council");
  const { groups, targetId, stale, count, minNewSessions, eligible, processed, total, excluded, partial, failed } = data;
  const empty = !groups.length && !stale;
  const counts = [
    empty && t("scan.sessions", { processed, total }),
    empty && eligible !== undefined && t("scan.usable", { n: eligible }),
    empty && excluded > 0 && t("scan.excluded", { n: excluded }),
    partial > 0 && t("scan.sampled", { n: partial }),
  ].filter(Boolean).join(" · ");
  return (
    <>
      {data.method === "flash" && <small>{t("scan.flashResult")}</small>}
      {data.method === "localFallback" && <small className="cc-warn" role="status">{t("scan.flashFallback")}</small>}
      {data.method === "local" && <small>{t("scan.flashLocal")}</small>}
      {!!groups.length && <small>{t(targetId ? "scan.review" : "scan.explain")}</small>}
      {empty && <small>{t(targetId ? "scan.none" : count ? "scan.noPage" : "scan.empty")}</small>}
      {empty && !targetId && !count && minNewSessions !== undefined && minNewSessions > 1 && <small>{t("scan.threshold", { n: minNewSessions })}</small>}
      {counts && <small>{counts}</small>}
      {!!failed && <small className="cc-warn">{[t("scan.failed", { n: failed }), t(targetId ? "scan.retryProject" : "scan.incomplete")].join(" ")}</small>}
      {!!stale && <p className="cc-warn" role="status">{t("scan.stale", { n: stale })}</p>}
    </>
  );
}

export function DiscoverySummary({ discovery }: { discovery: Discovery }) {
  const { t } = useTranslation("council");
  const { data, run, disabled, failed, loading, flash } = discovery;
  const { state, count, page, pages, stale, targetId } = data;
  return (
    <div className="cc-discovery cc-stack">
      <div className="cc-row">
        <h2>
          <FolderPlus size={18} />
          {targetId ? t("scan.related", { name: discovery.target?.name ?? t("project") }) : stale ? t("start.ideas") : t("scan.suggestions", { n: count })}
        </h2>
        {discovery.decider || targetId
          ? (
              <Confirm
                key={JSON.stringify([data.generation, discovery.decider, flash?.revision, flash && disabled])}
                label={t(flash ? "scan.flashRestart" : "scan.all")}
                disabled={flash?.disabled ?? disabled}
                detail={flash ? `${t("manual.replace")} ${t("scan.flashNotice")}` : t("manual.replace")}
                onConfirm={() => flash ? flash.confirm("restart") : run({ action: "restart" })}
              />
            )
          : (
              <button type="button" className="cc-link cc-end" disabled={disabled} onClick={() => run({ action: "restart" })}>
                <RefreshCw size={15} />
                {t("scan.restart")}
              </button>
            )}
      </div>
      {discovery.decider && !flash && <small>{t("decider.history")}</small>}
      {failed || state === "error"
        ? (
            <div className="cc-row">
              <p role="alert">{t("scan.error")}</p>
              {(!flash || targetId || (state !== "new" && state !== "error")) && <Retry discovery={discovery} />}
            </div>
          )
        : state !== "ready"
          ? <p>{t("scan.hint")}</p>
          : loading
            ? <p role="status">{t("checking")}</p>
            : (
                <>
                  <ScanResult data={data} />
                  {pages > 1 && (
                    <div className="cc-row cc-pagination">
                      <button type="button" disabled={disabled || page === 0} onClick={() => run({ action: "poll", page: page - 1 })}>
                        <ArrowLeft size={15} />
                        {t("scan.previous")}
                      </button>
                      <small>{t("scan.page", { page: page + 1, pages })}</small>
                      <button type="button" disabled={disabled || page + 1 >= pages} onClick={() => run({ action: "poll", page: page + 1 })}>
                        {t("scan.next")}
                        <ArrowRight size={15} />
                      </button>
                    </div>
                  )}
                </>
              )}
    </div>
  );
}

type Idea = CouncilDiscovery["groups"][number];

function ProjectIdea({ desk, idea, expanded, toggle }: { desk: Desk; idea: Idea; expanded: boolean; toggle: () => void }) {
  const { name, workstreams, projectId, projectRevision, generation } = idea;
  const { t } = useTranslation("council");
  const [title, setTitle] = useState(name);
  const [omit, setOmit] = useState<string[]>([]);
  // A repeated row is not a second conversation. Never choose between
  // conflicting versions of a session on the reader's behalf.
  const byId = new Map(idea.sessions.map(s => [s.id, s]));
  const sessions = [...byId.values()];
  const conflict = idea.sessions.some(s => byId.get(s.id)!.submitStamp !== s.submitStamp);
  const eligible = sessions.filter(s => s.submitStamp);
  const chosen = eligible.filter(s => !omit.includes(s.id));
  const { board } = desk;
  const adding = projectId !== undefined;
  const project = board.snapshot.projects.find(p => p.id === projectId);
  const stale = conflict || (adding && (!project || project.paused || project.revision !== projectRevision));
  const minimum = adding ? 1 : desk.discovery?.data.minNewSessions ?? 1;
  const change = councilCreateProject(project?.name ?? title, chosen);
  if (projectId !== undefined)
    change.projectId = projectId;
  if (projectRevision !== undefined)
    change.projectRevision = projectRevision;
  if (generation !== undefined)
    change.generation = generation;
  const duplicate = !adding && board.snapshot.projects.some(p => p.name.trim().toLowerCase() === change.name.toLowerCase());
  return (
    <article className="cc-idea">
      <button type="button" className="cc-idea-toggle" aria-expanded={expanded} onClick={toggle}>
        <strong className="cc-grow" dir="auto">{adding ? t("scan.existing", { name: change.name }) : change.name || name}</strong>
        <small>{t("scan.eligible", { n: eligible.length })}</small>
        <ChevronDown size={16} />
      </button>
      {stale && <small className="cc-warn">{t("scan.changed")}</small>}
      {expanded && (
        <div className="cc-idea-review cc-stack">
          {!adding && (
            <label>
              {t("start.name")}
              <input maxLength={120} value={title} onChange={e => setTitle(e.target.value)} />
            </label>
          )}
          {duplicate && <small className="cc-warn">{t("start.taken")}</small>}
          {!!workstreams?.length && <small>{t("scan.streams", { names: workstreams.join(" · ") })}</small>}
          <div>
            {sessions.map(s => (
              <label key={s.id}>
                <input type="checkbox" disabled={!s.submitStamp} checked={!!s.submitStamp && !omit.includes(s.id)} onChange={e => setOmit(e.target.checked ? omit.filter(id => id !== s.id) : [...omit, s.id])} />
                <span className="cc-grow">{s.title}</span>
                {!s.submitStamp && <small>{t("scan.readOnly", { status: t(`state.${s.status}`) })}</small>}
              </label>
            ))}
          </div>
          {minimum > 1 && chosen.length < minimum && <small className="cc-warn" role="status">{t("scan.minimum", { n: minimum })}</small>}
          <Confirm
            key={JSON.stringify([change, stale, minimum])}
            label={adding ? t("scan.add", { name: change.name, n: chosen.length }) : t("start.create", { n: chosen.length })}
            detail={[board.host, change.name, ...chosen.map(s => s.title)].join(" · ")}
            disabled={stale || duplicate || !change.name || !chosen.length || chosen.length < minimum || !board.canSend || board.locked(change)}
            onConfirm={() => void board.mutate(change)}
          />
        </div>
      )}
    </article>
  );
}

export function ProjectIdeas({ desk }: { desk: Desk }) {
  const { t } = useTranslation("council");
  const { discovery } = desk;
  const [open, setOpen] = useState("");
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
      <div className="cc-idea-list cc-panel">
        {ideas.map((idea) => {
          const key = JSON.stringify([desk.board.binding, discovery?.data.generation, idea.generation, idea.projectId, idea.projectRevision, idea.name, idea.workstreams, idea.sessions.map(s => [s.id, s.submitStamp])]);
          return <ProjectIdea key={key} desk={desk} idea={idea} expanded={open === key} toggle={() => setOpen(open === key ? "" : key)} />;
        })}
      </div>
    </section>
  );
}
