import { useEffect, useLayoutEffect, useMemo, useReducer, useState, type ComponentProps } from "react";
import { Pressable, Text, View } from "react-native";
import { ChevronRight } from "lucide-react-native";
import { DesktopScope, useRemoteControls } from "../../remote/RemoteContext";
import { useTheme } from "../../theme/ThemeContext";
import { useGate, type CouncilEntryPoint, type CouncilStartup } from "./Gate";
import { hasNewBriefs, readStartupMode, type StartupMode } from "./reader";
import { Brand, useInk, useStyles, useWords } from "./ui";

type Summary = {
  desktopId: string; pairId: string; reader: string; target: string; checking: boolean;
  count?: number; dot: boolean;
};

function update(previous: Map<string, Summary>, change: Summary | string) {
  const next = new Map(previous);
  if (typeof change === "string") next.delete(change);
  else next.set(change.desktopId, change);
  return next;
}

// One gate per pairing. Only the summary leaves this scope: brief keys are
// opaque to other desktops and may even be identical across machines.
function Probe({ desktopId, onStartup, report }: {
  desktopId: string; onStartup?: CouncilStartup; report(change: Summary | string): void;
}) {
  const gate = useGate(desktopId);
  const { status, pairId, target, checking, verified, failed } = gate;
  const reader = verified && gate.readable && gate.desktopOnline ? gate.reader : undefined;
  const keys = useMemo(() => Array.isArray(status?.briefKeys)
    ? [...new Set(status.briefKeys.filter(key => typeof key === "string" && key.length > 0))]
    : undefined, [status]);
  const [unread, setUnread] = useState<typeof keys>();
  useEffect(() => {
    if (!reader || !keys?.length) return;
    let current = true;
    void hasNewBriefs(reader, keys).then(value => { if (current && value) setUnread(keys); }).catch(() => {});
    return () => { current = false; };
  }, [reader, keys]);
  const dot = !!keys && keys === unread;
  useLayoutEffect(() => {
    if (!reader || !pairId) return;
    report({ desktopId, pairId, reader, target, checking, count: keys?.length, dot });
    return () => report(desktopId);
  }, [desktopId, pairId, reader, target, checking, keys, dot, report]);

  // A peer can supply the manual entry point, never a startup preference.
  useEffect(() => {
    if (!onStartup || !pairId || checking || (!verified && !failed)) return;
    let current = true;
    const offer = (mode: StartupMode) => {
      if (!current) return;
      if (mode === "all") onStartup(desktopId, pairId, status?.scopeId, true);
      else onStartup(desktopId, pairId, mode === "single" ? status?.scopeId : undefined);
    };
    if (reader) void readStartupMode(reader).then(offer, () => offer("off"));
    else offer("off");
    return () => { current = false; };
  }, [onStartup, desktopId, pairId, checking, verified, failed, reader, status]);
  return null;
}

export function FleetEntry({ desktopId, onOpen, onStartup, shortcut, compact, renderEntry = row => row }: ComponentProps<typeof CouncilEntryPoint>) {
  const { desktops } = useRemoteControls();
  // Remounting a probe after re-pairing does not give it a second launch.
  const [offered, setOffered] = useState(false);
  const offer = useMemo<CouncilStartup | undefined>(() => !onStartup || offered ? undefined : (...args) => {
    setOffered(true);
    onStartup(...args);
  }, [onStartup, offered]);
  const [summaries, report] = useReducer(update, new Map<string, Summary>());
  const s = useStyles(); const c = useInk(); const w = useWords(); const { colors } = useTheme();
  const available = desktops.flatMap(device => {
    const item = summaries.get(device.desktopId);
    return item?.pairId === device.pairId ? [item] : [];
  });
  const selected = available.find(item => item.desktopId === desktopId);
  const anchor = selected ?? available[0];
  const dot = available.some(item => item.dot);
  const count = available.reduce((sum, item) => sum + (item.count ?? 0), 0);
  const incomplete = available.length !== desktops.length;
  const partial = incomplete || available.some(item => item.count === undefined);
  const number = `${count}${partial ? "+" : ""}`;
  const pending = count ? w(`${number} 待答`, `${number} waiting`) : partial ? w("待答未知", "Count unknown") : undefined;
  const coverage = incomplete ? `${available.length}/${desktops.length}` : `${available.length}`;
  const hosts = w(`${coverage} 台电脑`, `${coverage} desktops`);
  const label = [dot ? w("军机处，有新待办", "Council, new to-dos") : w("军机处", "Council"), pending, hosts,
    ...available.map(item => item.target)].filter(Boolean).join(" · ");
  return <>
    {desktops.map(device => <DesktopScope key={JSON.stringify([device.desktopId, device.pairId])} desktopId={device.desktopId}>
      <Probe desktopId={device.desktopId} report={report} onStartup={device.desktopId === desktopId ? offer : undefined} />
    </DesktopScope>)}
    {renderEntry(anchor && <View testID="council-home-entry" style={[s.row, { gap: 0, borderRadius: 14, backgroundColor: c.wash }]}>
      <Pressable accessibilityRole="button" testID="open-council" onPress={() => onOpen(anchor.desktopId)} accessibilityLabel={label}
        style={({ pressed }) => [s.row, s.fill, { minHeight: 48, gap: 6, paddingLeft: 10, paddingRight: 5 }, pressed && s.pressed]}>
        <View style={{ flexShrink: 1 }}>
          <Brand />
          {dot && <View testID="council-new-briefs" style={{ position: "absolute", top: 0, left: 19, width: 12, height: 12,
            borderRadius: 6, borderWidth: 2, borderColor: c.wash, backgroundColor: colors.success }} />}
        </View>
        <View style={[s.fill, { alignItems: "flex-end" }]}>
          {pending && <Text testID="council-waiting" numberOfLines={1} style={[s.hint, { color: c.accent, fontWeight: "600" }]}>{pending}</Text>}
          <Text testID="council-home-host" numberOfLines={1} style={s.hint}>{hosts}</Text>
        </View>
        {!compact && <ChevronRight color={c.accent} size={16} />}
      </Pressable>
      {selected && shortcut?.(selected.reader, selected.target, selected.checking)}
    </View>)}
  </>;
}
