import type { CouncilPhase } from "@future-os/remote-protocol";
import type { ReactNode } from "react";
import type { Desk } from "./navigation";
import type { Council } from "./useCouncil";
import { ChevronDown, ChevronRight, MessageSquareText, Monitor } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/date";
import { peerBadgeText } from "../remote-peer/peerIcons";
import { peerKey } from "./client";

export function HostPicker({ council }: { council: Council }) {
  const { t } = useTranslation("council");
  const peers = council.peers.filter(peer => !peer.isSelf);
  return (
    <label className="cc-host" title={council.host}>
      <Monitor size={17} aria-hidden />
      <select aria-label={t("device")} value={council.target} onChange={event => council.select(event.target.value)}>
        <option value="">{t("local")}</option>
        {council.target && !council.peer && <option disabled value={council.target}>{t("revoked")}</option>}
        {peers.map(peer => (
          <option key={peerKey(peer)} value={peerKey(peer)}>{t("remote", { name: peerBadgeText(peer, peer.desktopId) })}</option>
        ))}
      </select>
      <ChevronDown size={16} aria-hidden />
    </label>
  );
}

export function Status({ council }: { council: Council }) {
  const { t, i18n } = useTranslation("council");
  const { problem, notice, busy, snapshot, at, peer, host, book } = council;
  const message = problem ?? (busy ? "sending" : notice);
  // Older hosts used partial for both pagination and failed reads.
  const legacyPartial = snapshot?.partial && snapshot.readIncomplete === undefined;
  const readWarning = snapshot?.readIncomplete || (legacyPartial && (
    !(snapshot.moreHistory || snapshot.historyPage) || snapshot.sessions.some(session => session.status === "unknown")
  ));
  return (
    <div className="cc-status" role="status" aria-live="polite">
      {readWarning ? <span className="cc-warn">{t("partial")}</span> : legacyPartial && <span>{t("partialHistory")}</span>}
      {peer && !problem && !snapshot?.partial && !readWarning && <span>{t("sync", { host })}</span>}
      {message && <span>{t(message)}</span>}
      {problem && at && <span>{t("last", { time: formatDateTime(new Date(at).toISOString(), i18n.language) })}</span>}
      {snapshot && (!snapshot.agentAvailable || (peer && !peer.agentAvailable)) && <span>{t("agentOffline")}</span>}
      {!busy && !!book?.pending.size && <span>{t("pending", { n: book.pending.size })}</span>}
    </div>
  );
}

export function Confirm({ label, detail, disabled, onConfirm, icon }: { label: string; detail: string; disabled?: boolean; onConfirm: () => void; icon?: { title: string; glyph: ReactNode } }) {
  const { t } = useTranslation("council");
  const [ask, setAsk] = useState(false);
  if (!ask && icon)
    return <button type="button" aria-label={icon.title} title={icon.title} disabled={disabled} onClick={() => setAsk(true)}>{icon.glyph}</button>;
  if (!ask)
    return <button type="button" className="cc-sub" disabled={disabled} onClick={() => setAsk(true)}>{label}</button>;
  return (
    <div className="cc-row">
      <span>{detail}</span>
      <button
        type="button"
        className="cc-primary"
        disabled={disabled}
        onClick={() => {
          setAsk(false);
          onConfirm();
        }}
      >
        {t("confirm", { label })}
      </button>
      <button type="button" onClick={() => setAsk(false)}>{t("cancel")}</button>
    </div>
  );
}

export function Row({ children, title, note, onClick }: { children?: ReactNode; title: string; note?: string; onClick: () => void }) {
  return (
    <button className="cc-item" type="button" onClick={onClick}>
      <span className="cc-grow">
        <b>{title}</b>
        {note && <small>{note}</small>}
      </span>
      {children ?? <ChevronRight size={16} />}
    </button>
  );
}

export function Phases({ value, onChange }: { value: CouncilPhase[]; onChange: (next: CouncilPhase[]) => void }) {
  const { t } = useTranslation("council");
  return (
    <div className="cc-row">
      {(["plan", "implement", "review"] as const).map(phase => (
        <label key={phase}>
          <input type="checkbox" checked={value.includes(phase)} onChange={event => onChange(event.target.checked ? [...value, phase] : value.filter(p => p !== phase))} />
          {t(phase)}
        </label>
      ))}
    </div>
  );
}

export function SourceLink({ desk, sessionId, disabled, label }: { desk: Desk; sessionId: string; disabled?: boolean; label?: string }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const available = board.snapshot.sessions.filter(s => s.id === sessionId).length === 1;
  return (
    <button className="cc-link cc-source" type="button" disabled={disabled || !!board.problem || !available} onClick={e => desk.conversation(sessionId, e.currentTarget)}>
      <MessageSquareText size={16} />
      {label ?? t("conversation")}
    </button>
  );
}

export function RecordDetails({ text }: { text: string }) {
  const { t } = useTranslation("council");
  return (
    <details>
      <summary>{t("identifiers")}</summary>
      <small className="cc-digest" dir="auto">{text}</small>
    </details>
  );
}

export function Fact({ label, text }: { label: string; text?: string }) {
  return text
    ? (
        <div className="cc-fact">
          <small>{label}</small>
          <p dir="auto">{text}</p>
        </div>
      )
    : null;
}
