import type { CouncilMemory, CouncilPhase } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import { useTranslation } from "react-i18next";
import { Confirm, Phases } from "./Shared";
import { useCouncilDraft } from "./useCouncil";

function localTime(ms: number | undefined) {
  if (!ms)
    return "";
  const date = new Date(ms);
  return new Date(ms - date.getTimezoneOffset() * 60000).toISOString().slice(0, 16);
}

function MemoryForm({ desk, projectId, item }: { desk: Desk; projectId: string; item?: CouncilMemory }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const key = JSON.stringify(["memory", projectId, item?.id, item?.revision]);
  const initial = {
    text: item?.text ?? "",
    source: item?.source ?? "",
    kind: item?.kind ?? "decision",
    required: item?.required ?? false,
    access: item?.access ?? (board.peer ? "shareable" : "localOnly"),
    phases: item?.phases ?? ["plan", "implement", "review"] as CouncilPhase[],
    topic: item?.topic ?? "",
    build: item?.build ?? "",
    workId: item?.workId ?? "",
    validFrom: item?.validFrom,
    validUntil: item?.validUntil,
  };
  const [value, update] = useCouncilDraft(board, key, initial);
  const { text, source, phases, topic, build, workId } = value;
  const works = board.snapshot.entries.filter(entry => entry.projectId === projectId && entry.kind === "work");
  return (
    <div className="cc-stack">
      <div className="cc-row">
        <select aria-label={t("kind")} value={value.kind} onChange={e => update({ ...value, kind: e.target.value as CouncilMemory["kind"] })}>
          {["decision", "fact", "experience", "preference"].map(kind => <option key={kind} value={kind}>{t(`memoryKind.${kind}`)}</option>)}
        </select>
        <select aria-label={t("accessLabel")} disabled={!!board.peer} value={value.access} onChange={e => update({ ...value, access: e.target.value as CouncilMemory["access"] })}>
          {!board.peer && <option value="localOnly">{t("localOnly")}</option>}
          <option value="shareable">{t("shareable")}</option>
        </select>
        <label>
          <input type="checkbox" checked={value.required} onChange={e => update({ ...value, required: e.target.checked })} />
          {t("required")}
        </label>
      </div>
      <textarea value={text} aria-label={t("memoryText")} placeholder={t("memoryText")} onChange={e => update({ ...value, text: e.target.value })} />
      <input value={source} aria-label={t("source")} placeholder={t("source")} onChange={e => update({ ...value, source: e.target.value })} />
      <div className="cc-row">
        <label>
          {t("topic")}
          <input value={topic} onChange={e => update({ ...value, topic: e.target.value })} />
        </label>
        <label>
          {t("build")}
          <input value={build} onChange={e => update({ ...value, build: e.target.value })} />
        </label>
        <label>
          {t("workScope")}
          <select value={workId} onChange={e => update({ ...value, workId: e.target.value })}>
            <option value="">{t("wholeProject")}</option>
            {workId && !works.some(work => work.id === workId) && <option value={workId}>{workId}</option>}
            {works.map(work => <option key={work.id} value={work.id}>{work.title}</option>)}
          </select>
        </label>
      </div>
      <div className="cc-row">
        {(["validFrom", "validUntil"] as const).map(field => (
          <label key={field}>
            {t(field)}
            <input type="datetime-local" value={localTime(value[field])} onChange={e => update({ ...value, [field]: Date.parse(e.target.value) || undefined })} />
          </label>
        ))}
      </div>
      <Phases value={phases} onChange={next => update({ ...value, phases: next })} />
      <button
        type="button"
        className="cc-primary"
        disabled={!board.writable || !text.trim() || !source.trim() || !phases.length}
        onClick={async () => {
          const memory = { ...value, id: item?.id, revision: item?.revision, projectId, topic: topic.trim() || undefined, build: build.trim() || undefined, workId: workId || undefined };
          const receipt = await board.mutate({ op: "saveMemory", memory });
          if (receipt?.status === "saved")
            board.book.drafts.delete(key);
        }}
      >
        {t("saveMemory")}
      </button>
    </div>
  );
}

export function Memory({ desk, projectId }: { desk: Desk; projectId: string }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const items = board.snapshot.memories.filter(item => item.projectId === projectId && (!board.peer || item.access === "shareable"));
  if (board.memoryProject !== projectId)
    return <p>{t("checking")}</p>;
  return (
    <>
      <h2>{t("memory")}</h2>
      <small>{t(board.peer ? "remoteMemory" : "memoryHint")}</small>
      {items.map(item => (
        <article className="cc-panel cc-pad cc-stack" key={`${item.id}:${item.revision}`}>
          <small>{[t(`memoryKind.${item.kind}`), t(`state.${item.state}`), t(item.access), item.required && t("required")].filter(Boolean).join(" · ")}</small>
          <p>{item.text}</p>
          <small>
            {t("source")}
            {" "}
            ·
            {" "}
            {item.source}
          </small>
          <details>
            <summary>{t("scopeEdit")}</summary>
            <small>{t("revision", { n: item.revision })}</small>
            <MemoryForm desk={desk} projectId={projectId} item={item} />
          </details>
          <Confirm
            label={t("forget")}
            detail={t("forgetHint", { host: board.host })}
            disabled={!board.writable}
            onConfirm={() => void board.mutate({ op: "forgetMemory", projectId, id: item.id, revision: item.revision })}
          />
        </article>
      ))}
      <details>
        <summary>{t("addMemory")}</summary>
        <MemoryForm desk={desk} projectId={projectId} />
      </details>
    </>
  );
}
