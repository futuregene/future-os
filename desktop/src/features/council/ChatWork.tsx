import type { CouncilWorkReturn } from "@future-os/remote-protocol";
import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { pathBasename } from "../../lib/workspacePath";
import { StateBadge } from "./BriefState";

const labels = {
  queued: "chat.work.queued",
  running: "state.running",
  waiting: "chat.work.waiting",
  approval: "chat.work.approval",
  ended: "chat.work.ended",
  delivered: "state.delivered",
  verified: "state.verified",
  rework: "state.rework",
  failed: "chat.work.failed",
  blocked: "chat.work.blocked",
  cancelled: "chat.work.cancelled",
  unknown: "chat.work.unknown",
} as const;
const knownPhases = new Set(Object.keys(labels));

function workPhase({ phase, deliveryRegistered, verified }: CouncilWorkReturn) {
  // A run ending, a reply or a file write is not a delivery or acceptance.
  if (phase === "delivered" || phase === "verified") {
    if (deliveryRegistered !== true)
      return "ended";
    return phase === "verified" && verified === true ? "verified" : "delivered";
  }
  return knownPhases.has(phase) ? phase : "unknown";
}

export function ChatWork({ work, children }: { work: CouncilWorkReturn; children: ReactNode }) {
  const { t } = useTranslation("council");
  const phase = workPhase(work);
  const tone = phase === "waiting" ? "decision" : phase === "blocked" ? "failed" : phase;
  const names = work.files?.map(file => pathBasename(file.name)).filter(Boolean) ?? [];
  const decisions = work.decisions?.filter(item => item.selected.length) ?? [];
  const details = (
    <>
      {decisions.map(({ title, selected }, index) => (
        <small key={JSON.stringify([title, index])}>
          <bdi>{title}</bdi>
          {" "}
          <strong>{t("chat.work.selected", { choices: selected.join(" · ") })}</strong>
        </small>
      ))}
      {!!names.length && <small>{t("chat.work.files", { names: names.join(" · ") })}</small>}
    </>
  );
  return (
    <div className="cc-chat-work">
      <div className="cc-row">
        <span role="status"><StateBadge tone={tone} label={t(labels[phase])} /></span>
        {children}
      </div>
      {decisions.length + names.length > 3
        ? (
            <details>
              <summary>{t("chat.work.records", { choices: decisions.length, files: names.length })}</summary>
              {details}
            </details>
          )
        : details}
    </div>
  );
}
