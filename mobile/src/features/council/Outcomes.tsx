import { Pressable, Text } from "react-native";
import { Activity, ChevronRight } from "lucide-react-native";
import type { CouncilEntry, CouncilSnapshot } from "@future-os/remote-protocol";
import { entryStatus, StatusCard } from "./StatusCard";
import { time, useInk, useStyles, useWords } from "./ui";

export function ActivityLink({ snapshots, partial, onPress }: {
  snapshots: CouncilSnapshot[]; partial: boolean; onPress(): void;
}) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const count = snapshots.reduce((sum, data) => sum + data.sessions.filter(x => x.status === "running").length, 0);
  const label = w("运行中", "Activity");
  const value = partial ? w(`已载入 ${count}`, `Loaded: ${count}`) : String(count);
  return <Pressable testID="council-activity" accessibilityRole="button" accessibilityLabel={label} accessibilityValue={{ text: value }}
    style={[s.row, s.control]} onPress={onPress}>
    <Activity size={16} color={ink.muted} /><Text style={[s.hint, s.fill]}>{label} · {value}</Text><ChevronRight size={16} color={ink.muted} />
  </Pressable>;
}

export function OutcomeRow({ data, host, entry, fleet, onPress }: {
  data: CouncilSnapshot; host: string; entry: CouncilEntry; fleet?: boolean; onPress(): void;
}) {
  const s = useStyles(); const w = useWords();
  const project = data.projects.find(p => p.id === entry.projectId)?.name;
  const source = data.sessions.find(x => x.id === entry.sessionId)?.title;
  const meta = [entry.pinned && w("置顶", "Pinned"), entry.buildId, entry.seen && w("已阅", "Read"), time(entry.updatedAtMs)].filter(Boolean).join(" · ");
  return <StatusCard neutral={fleet} label={fleet ? `${host} · ${entry.title}` : undefined} status={entry.status === "accepted" ? "preview" : entryStatus(entry)}
    source={<Text style={s.hint}>{[host, project, source].filter(Boolean).join(" · ")}</Text>} onPress={onPress}>
    <Text style={s.title} numberOfLines={3}>{entry.title}</Text>
    <Text style={s.text} numberOfLines={3}>{entry.status === "accepted" ? entry.artifacts!.map(a => a.title).join(" · ") : entry.status === "saved" ? entry.text : entry.evidence}</Text>
    <Text style={s.hint}>{meta}  ›</Text>
  </StatusCard>;
}
