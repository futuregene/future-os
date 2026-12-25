import type { CouncilPhase } from "@future-os/remote-protocol";
import type { ReactNode } from "react";
import type { Council } from "./useCouncil";
import { ChevronRight, Monitor } from "lucide-react";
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
      <Monitor size={15} />
      <select aria-label={t("device")} value={council.target} onChange={event => council.select(event.target.value)}>
        <option value="">{t("local")}</option>
        {council.target && !council.peer && <option disabled value={council.target}>{t("revoked")}</option>}
        {peers.map(peer => (
          <option key={peerKey(peer)} value={peerKey(peer)}>{t("remote", { name: peerBadgeText(peer, peer.desktopId) })}</option>
        ))}
      </select>
    </label>
  );
}

export function Status({ council }: { council: Council }) {
  const { t, i18n } = useTranslation("council");
  const { problem, notice, busy, snapshot, at, peer, host, book } = council;
  const message = problem ?? (busy ? "sending" : notice);
  return (
    <div className="cc-status" role="status" aria-live="polite">
      {peer && !problem && <span>{t("sync", { host })}</span>}
      {message && <span>{t(message)}</span>}
      {problem && at && <span>{t("last", { time: formatDateTime(new Date(at).toISOString(), i18n.language) })}</span>}
      {snapshot && (!snapshot.agentAvailable || (peer && !peer.agentAvailable)) && <span>{t("agentOffline")}</span>}
      {!busy && !!book?.pending.size && <span>{t("pending", { n: book.pending.size })}</span>}
    </div>
  );
}

export function Confirm({ label, detail, disabled, onConfirm }: { label: string; detail: string; disabled?: boolean; onConfirm: () => void }) {
  const { t } = useTranslation("council");
  const [ask, setAsk] = useState(false);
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
