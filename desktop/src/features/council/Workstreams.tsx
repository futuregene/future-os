import type { CouncilMutation, CouncilProject, CouncilWorkstream } from "@future-os/remote-protocol";
import type { projectStreams } from "./navigation";
import type { Board } from "./useCouncil";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Confirm } from "./Shared";

type Change = Extract<CouncilMutation, { op: "workstream" }>;
interface EditorProps {
  board: Board;
  project: CouncilProject;
  revision: number;
}

export function StreamFilter({ view, selected, select }: { view: ReturnType<typeof projectStreams>; selected: string; select: (id: string) => void }) {
  const { t } = useTranslation("council");
  const choices = [{ id: "", name: t("stream.all"), members: view.all }, ...view.streams];
  return (
    <div role="group" aria-label={t("stream.title")} className="cc-streams">
      {choices.map(({ id, name, members }) => (
        <button type="button" data-workstream={id} key={id} className="cc-sub" aria-pressed={id === selected} onClick={() => select(id)}>
          <span title={name}>{name}</span>
          <span>{members.size}</span>
        </button>
      ))}
    </div>
  );
}

function StreamName({ board, project, revision, stream }: EditorProps & { stream?: CouncilWorkstream }) {
  const { t } = useTranslation("council");
  const [text, setText] = useState(stream?.name ?? "");
  const name = text.trim();
  const base = { op: "workstream" as const, projectId: project.id, revision };
  const change: Change = stream ? { ...base, action: "rename", id: stream.id, name } : { ...base, action: "create", name };
  const disabled = !board.writable || board.locked(change);
  return (
    <div className="cc-row">
      <input className="cc-grow" aria-label={stream ? t("stream.renameLabel", { name: stream.name }) : t("stream.new")} placeholder={t("stream.new")} value={text} onChange={e => setText(e.target.value)} />
      <button type="button" className="cc-sub" disabled={disabled || !name || name === stream?.name} onClick={() => void board.mutate(change)}>{t(stream ? "stream.rename" : "stream.create")}</button>
      {stream && <Confirm label={t("stream.remove")} detail={t("stream.removeHint", { name: stream.name })} disabled={disabled} onConfirm={() => void board.mutate({ ...base, action: "remove", id: stream.id })} />}
    </div>
  );
}

export function StreamManager(props: EditorProps) {
  const { t } = useTranslation("council");
  return (
    <details className="cc-stream-manager">
      <summary>{t("stream.manage")}</summary>
      <div className="cc-stack" key={props.revision}>
        <small>{t("stream.hint")}</small>
        <StreamName {...props} />
        {props.project.workstreams?.map(stream => <StreamName key={stream.id} stream={stream} {...props} />)}
      </div>
    </details>
  );
}

export function SessionStreams({ board, project, revision, sessionId }: EditorProps & { sessionId: string }) {
  const { t } = useTranslation("council");
  const streams = project.workstreams ?? [];
  const manual = project.manualWorkstreams?.includes(sessionId);
  const [ids, setIds] = useState(() => streams.filter(stream => stream.sessionIds.includes(sessionId)).map(stream => stream.id));
  const base = { op: "workstream" as const, projectId: project.id, revision, sessionId };
  const change: Change = { ...base, action: "set", ids };
  const disabled = !board.writable || board.locked(change);
  if (!streams.length && !manual)
    return null;
  return (
    <section className="cc-stack cc-divider cc-session-streams">
      <h2>{t("stream.title")}</h2>
      <small>{t(manual ? "stream.manual" : "stream.auto")}</small>
      <div className="cc-row">
        {streams.map(({ id, name }) => (
          <label key={id}>
            <input type="checkbox" disabled={disabled} checked={ids.includes(id)} onChange={e => setIds(e.target.checked ? [...ids, id] : ids.filter(value => value !== id))} />
            {name}
          </label>
        ))}
      </div>
      <div className="cc-row">
        <button type="button" className="cc-sub" disabled={disabled} onClick={() => void board.mutate(change)}>{t("stream.save")}</button>
        {manual && <button type="button" className="cc-link" disabled={disabled} onClick={() => void board.mutate({ ...base, action: "reset" })}>{t("stream.reset")}</button>}
      </div>
    </section>
  );
}
