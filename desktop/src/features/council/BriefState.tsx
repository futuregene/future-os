import type { CouncilEntry, CouncilSession } from "@future-os/remote-protocol";
import { Activity, Check, CheckCircle2, CircleAlert, Clock3, FileCheck2, FileText, Hand, Inbox, MessageCircleQuestion, MessagesSquare, Timer, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";

const icons = {
  decision: MessageCircleQuestion,
  invite: MessagesSquare,
  snoozed: Clock3,
  queued: Timer,
  approval: Hand,
  running: Activity,
  waiting: Clock3,
  completed: Check,
  failed: TriangleAlert,
  idle: FileText,
  unknown: CircleAlert,
  saved: FileText,
  pending: Clock3,
  accepted: Inbox,
  delivered: FileCheck2,
  verified: CheckCircle2,
  rework: CircleAlert,
};

export type BriefTone = CouncilSession["status"] | CouncilEntry["status"] | "decision" | "invite" | "snoozed" | "queued";

const knownTones = new Set(Object.keys(icons));

export function BriefState({ tone: status }: { tone: BriefTone }) {
  const { t } = useTranslation("council");
  const tone = knownTones.has(status) ? status : "unknown";
  const Icon = icons[tone];
  const label = tone === "queued"
    ? t("briefReview.status.queued")
    : tone === "decision" || tone === "invite" || tone === "snoozed" ? t(tone) : t(`state.${tone}`);
  return (
    <span className="cc-state" data-tone={tone}>
      <Icon size={15} strokeWidth={2} aria-hidden="true" />
      {label}
    </span>
  );
}
