import type { CouncilDiscovery, CouncilMutation } from "@future-os/remote-protocol";
import type { ReactNode } from "react";
import type { Desk } from "./navigation";
import type { Discovery } from "./useDiscovery";
import { councilCreateProject, councilSessionStamp } from "@future-os/remote-protocol";
import { ChevronDown, FolderPlus, ListChecks, RefreshCw, Trash2 } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Confirm } from "./Shared";
import "./discovery.css";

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
    <button type="button" className="cc-primary" disabled={disabled} onClick={() => run(data.state === "error" ? { action: "restart" } : data.state === "new" ? { action: "start" } : { action: "poll", page: 0 })}>
      {t("scan.retry")}
    </button>
  );
}

export function Generating({ discovery, host }: { discovery: Discovery; host: string }) {
  const { t } = useTranslation("council");
  const { data, disabled, run, dismiss, failed, consent, paidScan, paidPending } = discovery;
  const { processed, total } = data;
  const known = data.state === "running" && !paidPending && !discovery.pendingTarget && total > 0 && processed >= 0;
  const grouping = known && processed >= total;
  const reading = known && !grouping;
  const error = failed || (!paidPending && !discovery.pendingTarget && data.state === "error");
  const offer = paidScan && (consent || (error && data.state === "error" && !data.targetId && !discovery.pendingTarget));
  return (
    <div className="cc-scroll cc-generating">
      <section className="cc-wrap cc-stack">
        <small>{[host, !paidPending && discovery.target?.name].filter(Boolean).join(" · ")}</small>
        <h1 aria-live="polite">{t(error ? "scan.error" : consent ? "scan.ask" : grouping ? "scan.grouping" : "scan.title")}</h1>
        {offer || consent
          ? <p>{t(offer ? paidScan.notice : "scan.notice")}</p>
          : error
            ? discovery.decider && data.state === "error" && <p>{t("scan.notice")}</p>
            : (
                <div className="cc-scan-progress">
                  {reading && <span>{t("scan.progress", { processed, total, percent: Math.min(99, Math.round(100 * processed / total)) })}</span>}
                  <progress max={reading ? total : undefined} value={reading ? processed : undefined} aria-label={t(grouping ? "scan.grouping" : "scan.title")} />
                </div>
              )}
        <div className="cc-row">
          {offer && (
            <button type="button" className="cc-primary" disabled={paidScan.disabled} onClick={() => paidScan.confirm(consent ? "start" : "restart")}>
              {t(consent ? "scan.start" : "scan.restart")}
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

function DiscoverySummary({ discovery, selecting, children }: { discovery: Discovery; selecting: boolean; children: ReactNode }) {
  const { t } = useTranslation("council");
  const { data, run, disabled, failed, loading, progress, paidScan } = discovery;
  const { state, count, stale, targetId } = data;
  const ready = state === "ready" && !failed && !loading;
  return (
    <div className="cc-discovery cc-stack">
      <div className="cc-row">
        <h2>
          <FolderPlus size={18} />
          {targetId ? t("scan.related", { name: discovery.target?.name ?? t("project") }) : ready && count ? t("scan.suggestions", { n: count }) : t("scan.heading")}
        </h2>
        {!(ready && selecting) && (discovery.decider || targetId
          ? (
              <Confirm
                key={JSON.stringify([data.generation, discovery.decider, paidScan?.revision, paidScan?.notice, disabled])}
                label={t("scan.restart")}
                disabled={paidScan?.disabled ?? disabled}
                detail={t(paidScan?.notice ?? (discovery.decider ? "scan.notice" : "manual.replace"))}
                onConfirm={() => paidScan ? paidScan.confirm("restart") : run({ action: "restart" })}
              />
            )
          : (
              <button type="button" className="cc-link cc-end" disabled={disabled} onClick={() => run({ action: "restart" })}>
                <RefreshCw size={15} />
                {t("scan.restart")}
              </button>
            ))}
        {ready && children}
      </div>
      {failed || state === "error"
        ? (
            <div className="cc-row">
              <p role="alert">{t("scan.error")}</p>
              {(!discovery.decider || targetId || (state !== "new" && state !== "error")) && <Retry discovery={discovery} />}
            </div>
          )
        : loading && <p role="status">{progress ? t("scan.checkingBatches", progress) : t("checking")}</p>}
      {ready && data.method === "localFallback" && <small role="status">{t("scan.localFallback")}</small>}
      {ready && data.method === "reused" && <small>{t("scan.reused")}</small>}
      {ready && !count && !stale && <small>{t(targetId ? "scan.none" : "scan.empty")}</small>}
      {ready && !!data.failed && <small className="cc-warn">{t("scan.incomplete")}</small>}
      {ready && !!stale && <small className="cc-warn" role="status">{t("scan.stale")}</small>}
    </div>
  );
}

type Idea = CouncilDiscovery["groups"][number];
type Bulk = Extract<CouncilMutation, { op: "addSuggestedProjects" }>;
interface Draft {
  title: string;
  omit: string[];
}

// Single, selected and all-project adds share the same drafts and validation.
function review(desk: Desk, idea: Idea, drafts: Map<string, Draft>) {
  const { board, discovery } = desk;
  const { name, projectId, projectRevision, generation } = idea;
  const key = JSON.stringify([board.binding, discovery?.data.generation, generation, projectId, projectRevision, name, idea.sessions.map(s => [s.id, councilSessionStamp(s)])]);
  const draft = drafts.get(key) ?? { title: name, omit: [] };
  const byId = new Map(idea.sessions.map(s => [s.id, s]));
  const sessions = [...byId.values()];
  const conflict = idea.sessions.some(s => councilSessionStamp(byId.get(s.id)!) !== councilSessionStamp(s));
  const chosen = sessions.filter(s => councilSessionStamp(s) && !draft.omit.includes(s.id));
  const adding = projectId !== undefined;
  const project = board.snapshot.projects.find(p => p.id === projectId);
  const stale = conflict || (adding && (!project || project.paused || project.revision !== projectRevision));
  const minimum = adding ? 1 : Math.max(1, idea.minNewSessions ?? discovery?.data.minNewSessions ?? 1);
  const single = councilCreateProject(project?.name ?? draft.title, chosen);
  if (projectId !== undefined)
    single.projectId = projectId;
  if (projectRevision !== undefined)
    single.projectRevision = projectRevision;
  if (generation !== undefined)
    single.generation = generation;
  const group = { name: single.name, ...(adding && { projectId, projectRevision }), sessions: single.sessions };
  const duplicate = !adding && board.snapshot.projects.some(p => p.name.trim().toLowerCase() === group.name.toLowerCase());
  const versioned = board.snapshot.addSuggestedProjects === true && !!generation && generation === discovery?.data.generation;
  const large = sessions.length > 32 && versioned;
  const change: CouncilMutation = large ? { op: "addSuggestedProjects", generation, groups: [group] } : single;
  const unsupported = !versioned && chosen.length > 32;
  const disabled = stale || duplicate || unsupported || !group.name || !chosen.length || chosen.length < minimum || !board.canSend || board.locked(change);
  return { key, draft, idea, sessions, group, change, versioned, adding, minimum, stale, duplicate, unsupported, disabled };
}

type Review = ReturnType<typeof review>;

function ProjectIdea({ desk, row, edit, expanded, toggle, checked }: { desk: Desk; row: Review; edit: (draft: Draft) => void; expanded: boolean; toggle: () => void; checked?: boolean }) {
  const { t } = useTranslation("council");
  const { draft, idea, sessions, group, change, adding, minimum, stale, duplicate, unsupported, disabled } = row;
  const { title, omit } = draft;
  const n = group.sessions.length;
  const { board, discovery } = desk;
  const dismiss = board.snapshot.canDismissSuggestions === true && idea.generation && idea.generation === discovery?.data.generation
    ? { op: "dismissSuggestion", generation: idea.generation, name: idea.name } as const
    : undefined;
  const summary = (
    <>
      <strong className="cc-grow" dir="auto">{adding ? t("scan.existing", { name: group.name }) : group.name || idea.name}</strong>
      <small>{t("projectList.conversations", { count: n })}</small>
    </>
  );
  if (checked !== undefined) {
    return (
      <article className="cc-idea">
        <label className="cc-idea-toggle">
          <input type="checkbox" checked={checked} disabled={board.busy} onChange={toggle} />
          {summary}
        </label>
        {stale && <small className="cc-warn">{t("scan.changed")}</small>}
      </article>
    );
  }
  return (
    <article className="cc-idea">
      <div className="cc-idea-head cc-row">
        <button type="button" className="cc-idea-toggle cc-grow" aria-expanded={expanded} onClick={toggle}>
          {summary}
          <ChevronDown size={16} />
        </button>
        {dismiss && (
          <Confirm
            key={JSON.stringify([stale, discovery?.data.stale])}
            icon={{ title: t("scan.dismissNamed", { name: group.name || idea.name }), glyph: <Trash2 size={16} /> }}
            label={t("scan.dismiss")}
            detail={t("scan.dismissHint", { name: idea.name })}
            disabled={stale || !!discovery?.data.stale || !board.writable || discovery?.verifying || board.locked(dismiss)}
            onConfirm={() => void board.mutate(dismiss)}
          />
        )}
      </div>
      {stale && <small className="cc-warn">{t("scan.changed")}</small>}
      {expanded && (
        <div className="cc-idea-review cc-stack">
          {!adding && (
            <label>
              {t("start.name")}
              <input maxLength={120} value={title} onChange={e => edit({ ...draft, title: e.target.value })} />
            </label>
          )}
          {duplicate && <small className="cc-warn">{t("start.taken")}</small>}
          <div className="cc-idea-sessions">
            {sessions.map(s => (
              <label key={s.id}>
                <input type="checkbox" disabled={!councilSessionStamp(s)} checked={!!councilSessionStamp(s) && !omit.includes(s.id)} onChange={e => edit({ ...draft, omit: e.target.checked ? omit.filter(id => id !== s.id) : [...omit, s.id] })} />
                <span className="cc-grow">{s.title}</span>
                {!councilSessionStamp(s) && <small>{t("scan.readOnly", { status: t(`state.${s.status}`) })}</small>}
              </label>
            ))}
          </div>
          {unsupported && <small className="cc-warn">{t("scan.update")}</small>}
          {minimum > 1 && n < minimum && <small className="cc-warn" role="status">{t("scan.minimum", { n: minimum })}</small>}
          <div className="cc-row">
            <Confirm
              key={JSON.stringify([change, stale, minimum])}
              label={adding ? t("scan.add", { name: group.name, n }) : t("start.create", { n })}
              detail={[board.host, group.name, t("projectList.conversations", { count: n })].join(" · ")}
              disabled={disabled}
              onConfirm={() => void board.mutate(change)}
            />
          </div>
        </div>
      )}
    </article>
  );
}

function BulkActions({ desk, rows, selected, select }: { desk: Desk; rows: Review[]; selected?: Set<string>; select: (keys?: Set<string>) => void }) {
  const { t } = useTranslation("council");
  const { board, discovery } = desk;
  const [ask, setAsk] = useState<"add" | "delete">();
  if (!discovery || !rows.length || !rows.every(row => row.versioned))
    return null;
  const chosen = selected ? rows.filter(row => selected.has(row.key)) : rows;
  const count = chosen.length;
  const { generation, stale, minNewSessions } = discovery.data;
  const groups = chosen.map(row => row.group);
  const add: Bulk = { op: "addSuggestedProjects", generation, groups };
  const duplicate = new Set(groups.map(group => group.name.toLowerCase())).size !== count;
  const disabled = !count || !!stale || duplicate || chosen.some(row => row.disabled) || board.locked(add);
  const sessions = groups.reduce((sum, group) => sum + group.sessions.length, 0);
  const detail = t("scan.confirmAll", { count, sessions: t("projectList.conversations", { count: sessions }) });
  const warning = duplicate && <small className="cc-warn" role="status">{t("start.taken")}</small>;
  if (!selected) {
    return (
      <>
        {warning}
        <button type="button" className="cc-sub" onClick={() => select(new Set())}>
          <ListChecks size={16} />
          {t("scan.select")}
        </button>
        <Confirm
          key={JSON.stringify([add, minNewSessions, disabled])}
          label={t("scan.addAll")}
          detail={detail}
          disabled={disabled}
          onConfirm={() => void board.mutate(add)}
        />
      </>
    );
  }
  const dismiss = { op: "dismissSuggestions", generation, names: chosen.map(row => row.idea.name) } as const;
  const canDismiss = board.snapshot.canDismissMultipleSuggestions === true;
  const cannotDismiss = !count || !canDismiss || !!stale || chosen.some(row => row.stale) || !board.writable || board.locked(dismiss);
  const all = count === rows.length;
  if (ask) {
    const deleting = ask === "delete";
    return (
      <div className="cc-row">
        <span>{deleting ? t("scan.confirmDismiss", { count }) : detail}</span>
        <button
          type="button"
          className={deleting ? "cc-sub cc-delete-ideas" : "cc-primary"}
          disabled={discovery.verifying || (deleting ? cannotDismiss : disabled)}
          onClick={async () => {
            setAsk(undefined);
            const receipt = await board.mutate(deleting ? dismiss : add);
            if (receipt?.status === "saved")
              select();
          }}
        >
          {t("confirm", { label: t(deleting ? "scan.dismissSelected" : "scan.addSelected") })}
        </button>
        <button type="button" onClick={() => setAsk(undefined)}>{t("cancel")}</button>
      </div>
    );
  }
  return (
    <>
      {warning}
      <small role="status">{t("scan.selected", { count })}</small>
      <button type="button" disabled={board.busy} onClick={() => select(new Set(all ? [] : rows.map(row => row.key)))}>{t(all ? "scan.clearSelection" : "scan.selectAll")}</button>
      {canDismiss && <button type="button" className="cc-sub cc-delete-ideas" disabled={cannotDismiss || discovery.verifying} onClick={() => setAsk("delete")}>{t("scan.dismissSelected")}</button>}
      <button type="button" className="cc-primary" disabled={disabled || discovery.verifying} onClick={() => setAsk("add")}>{t("scan.addSelected")}</button>
      <button type="button" disabled={board.busy} onClick={() => select()}>{t("cancel")}</button>
    </>
  );
}

export function ProjectIdeas({ desk, ideas }: { desk: Desk; ideas: Idea[] }) {
  const { t } = useTranslation("council");
  const { discovery } = desk;
  const [open, setOpen] = useState("");
  const [drafts, setDrafts] = useState(() => new Map<string, Draft>());
  const [selected, setSelected] = useState<Set<string>>();
  const rows = ideas.map(idea => review(desk, idea, drafts));
  const selecting = !!selected && !!rows.length && rows.every(row => row.versioned);
  function toggle(key: string) {
    if (!selecting) {
      setOpen(open === key ? "" : key);
      return;
    }
    const next = new Set(selected);
    if (next.has(key))
      next.delete(key);
    else
      next.add(key);
    setSelected(next);
  }
  return (
    <>
      {discovery && (
        <DiscoverySummary discovery={discovery} selecting={selecting}>
          <BulkActions
            key={selecting ? JSON.stringify(rows.filter(row => selected.has(row.key)).map(row => row.key)) : "all"}
            desk={desk}
            rows={rows}
            selected={selected}
            select={setSelected}
          />
        </DiscoverySummary>
      )}
      {!!rows.length && !discovery?.failed && (!discovery || discovery.data.state === "ready") && (
        <section className="cc-ideas" hidden={discovery?.loading}>
          {!discovery && (
            <h2>
              <FolderPlus size={18} />
              {t("scan.suggestions", { n: rows.length })}
            </h2>
          )}
          <div className="cc-idea-list cc-panel">
            {rows.map(row => (
              <ProjectIdea
                key={row.key}
                desk={desk}
                row={row}
                edit={draft => setDrafts(new Map(drafts).set(row.key, draft))}
                expanded={open === row.key}
                checked={selecting ? selected.has(row.key) : undefined}
                toggle={() => toggle(row.key)}
              />
            ))}
          </div>
        </section>
      )}
    </>
  );
}
