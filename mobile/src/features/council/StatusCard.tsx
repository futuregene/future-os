import type { PropsWithChildren, ReactNode } from "react";
import { Text, View } from "react-native";
import { Activity, Bot, Check, CircleHelp, Clock, FileCheck, Inbox, MessagesSquare, PackageOpen, ShieldAlert, TriangleAlert } from "lucide-react-native";
import { councilIsDelivery, type CouncilEntry, type CouncilReceipt, type CouncilSession } from "@future-os/remote-protocol";
import { useTheme } from "../../theme/ThemeContext";
import { Card, labels, useInk, useStyles, useWords } from "./ui";

// Surface, outline, badge and badge ink. Quiet states never dim the card text.
const colors = {
  light: {
    choice: ["#FFF5DD", "#E7B65D", "#A25000", "#FFFFFF"],
    invite: ["#ECF9F5", "#8ACDBF", "#076B60", "#FFFFFF"],
    alert: ["#FFF0EC", "#E6A18F", "#A33525", "#FFFFFF"],
    review: ["#F1F6FC", "#B9CCE4", "#DCE8F8", "#244E7C"],
    quiet: ["#F1F2EF", "#D9DED9", "#E0E5E1", "#40534C"],
    info: ["#FFFEFA", "#DADCD3", "#EBEFED", "#40534C"],
  },
  dark: {
    choice: ["#392D1D", "#946A32", "#FFC361", "#372308"],
    invite: ["#153832", "#39796D", "#79D9C4", "#0B342D"],
    alert: ["#402824", "#A45D50", "#FFAA96", "#491811"],
    review: ["#1F303F", "#45647B", "#304B64", "#C3E2FF"],
    quiet: ["#202A2B", "#384848", "#334242", "#CFDDD9"],
    info: ["#1D2B2D", "#3E514D", "#304241", "#CFDDD9"],
  },
} as const;
export type CardStatus = CouncilSession["status"] | CouncilEntry["status"] | CouncilReceipt["status"]
  | "decision" | "invitation" | "later" | "auto" | "excerpt" | "check";
const states = {
  decision: ["choice", CircleHelp], invitation: ["invite", MessagesSquare],
  approval: ["alert", ShieldAlert], failed: ["alert", TriangleAlert], rejected: ["alert", TriangleAlert],
  unknown: ["alert", TriangleAlert], rework: ["alert", TriangleAlert], check: ["alert", TriangleAlert],
  delivered: ["review", PackageOpen], verified: ["quiet", FileCheck], completed: ["quiet", Check],
  later: ["quiet", Clock], auto: ["quiet", Bot], saved: ["info", Inbox], excerpt: ["info", Inbox],
  running: ["info", Activity], accepted: ["info", Inbox], pending: ["info", Clock], idle: ["quiet", Clock], waiting: ["info", Clock],
} as const satisfies Record<CardStatus, readonly [keyof typeof colors.light, typeof Check]>;
export function briefStatus(later: boolean, automatic: boolean, invitation: boolean) {
  return later ? "later" : automatic ? "auto" : invitation ? "invitation" : "decision";
}
export function entryStatus(entry: CouncilEntry): CardStatus {
  if (entry.kind === "result" && entry.status === "saved") return "excerpt";
  if ((entry.status === "delivered" || entry.status === "verified") && !councilIsDelivery(entry)) return "check";
  return entry.status;
}
function useStatus(raw: CardStatus, neutral = false) {
  // Older history pages can omit a status. Never imply a successful outcome.
  const status = Object.prototype.hasOwnProperty.call(states, raw) ? raw : "unknown";
  const w = useWords();
  const text = {
    ...labels(w), decision: w("待决定", "Decision"), invitation: w("共创邀请", "Invitation"),
    later: w("稍后提醒", "Snoozed"), auto: w("等待自动批复", "Auto-reply pending"),
    accepted: w("已送达 · 未确认完成", "Received · completion unconfirmed"),
    delivered: w("已交付 · 待验收", "Delivered · awaiting review"), completed: w("运行已完成", "Run completed"),
    excerpt: w("助手回复摘录 · 还不是成品", "Run excerpt · not delivered"), check: w("待核对", "Check needed"),
  }[status];
  const [tone, Icon] = states[status];
  // The combined inbox mixes many states. Keep the paper uniform and use
  // the small marker, not the whole card, to distinguish calls for action.
  const paper = useInk();
  const palette = colors[useTheme().scheme];
  const [backgroundColor, borderColor, badge, ink] = neutral
    ? [paper.card, paper.line, tone === "choice" ? paper.wash : paper.page,
        tone === "alert" ? paper.warning : tone === "choice" ? paper.accent : paper.muted] as const
    : palette[tone];
  const s = useStyles();
  return { text, surface: { backgroundColor, borderColor }, badge: <View testID={`council-status-${status}`} style={[s.row, {
    maxWidth: "100%", gap: 5, paddingVertical: 4, paddingHorizontal: 9, borderRadius: 9, backgroundColor: badge,
  }]}>
    <Icon size={15} color={ink} strokeWidth={2.2} />
    <Text style={[s.accent, { color: ink, fontWeight: "700" }]}>{text}</Text>
  </View> };
}

export function StatusBadge({ status }: { status: CardStatus }) {
  return useStatus(status).badge;
}

export function StatusCard({ status, source, children, label, onPress, neutral }: PropsWithChildren<{
  status: CardStatus; source?: ReactNode; label?: string; neutral?: boolean; onPress(): void;
}>) {
  const s = useStyles(); const state = useStatus(status, neutral);
  return <Card label={label} value={label && state.text} surface={state.surface} onPress={onPress}>
    <View style={s.wrap}>{state.badge}{source}</View>
    {children}
  </Card>;
}
