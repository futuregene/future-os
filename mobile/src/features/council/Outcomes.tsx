import { Text } from "react-native";
import type { CouncilEntry, CouncilSnapshot } from "@future-os/remote-protocol";
import { entryStatus, StatusCard } from "./StatusCard";
import { useStyles, useWords } from "./ui";

export function OutcomeRow({ data, host, entry, fleet, hideHost, onPress }: {
  data: CouncilSnapshot; host: string; entry: CouncilEntry; fleet?: boolean; hideHost?: boolean; onPress(): void;
}) {
  const s = useStyles(); const w = useWords();
  const project = data.projects.find(p => p.id === entry.projectId)?.name;
  // One host is already named in the single-computer header. In the combined
  // list the device must stay on each card, even when projects have the same name.
  const source = project || data.sessions.find(x => x.id === entry.sessionId)?.title;
  const date = new Date(entry.updatedAtMs).toLocaleDateString();
  const meta = [entry.pinned && w("置顶", "Pinned"), entry.series && `V${entry.series.number}`, entry.buildId, entry.seen && w("已阅", "Read"), date].filter(Boolean).join(" · ");
  return <StatusCard neutral={fleet} label={fleet ? `${host} · ${entry.title}` : undefined} status={entry.status === "accepted" ? "preview" : entryStatus(entry)}
    source={<Text numberOfLines={2} style={s.hint}>{[fleet && !hideHost && host, source].filter(Boolean).join(" · ")}</Text>} onPress={onPress}>
    <Text style={s.title} numberOfLines={3}>{entry.title}</Text>
    <Text style={s.summary} numberOfLines={2}>{entry.status === "accepted" ? entry.artifacts!.map(a => a.title).join(" · ") : entry.status === "saved" ? entry.text : entry.evidence}</Text>
    <Text style={s.hint}>{meta}</Text>
  </StatusCard>;
}
