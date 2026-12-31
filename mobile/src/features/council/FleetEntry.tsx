import { useEffect, useLayoutEffect, useMemo, useReducer, useState, type ComponentProps } from "react";
import { CouncilMenuRow } from "./CouncilMenuRow";
import { DesktopScope, useRemoteControls } from "../../remote/RemoteContext";
import { useGate, type CouncilEntryPoint, type CouncilStartup } from "./Gate";
import { hasNewBriefs, readStartupMode, type StartupMode } from "./reader";

type Summary = {
  desktopId: string; pairId: string; reader: string; target: string; checking: boolean;
  dot: boolean;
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
    report({ desktopId, pairId, reader, target, checking, dot });
    return () => report(desktopId);
  }, [desktopId, pairId, reader, target, checking, dot, report]);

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

export function FleetEntry({ desktopId, onOpen, onStartup, shortcut, renderEntry = row => row }: ComponentProps<typeof CouncilEntryPoint>) {
  const { desktops } = useRemoteControls();
  // Remounting a probe after re-pairing does not give it a second launch.
  const [offered, setOffered] = useState(false);
  const offer = useMemo<CouncilStartup | undefined>(() => !onStartup || offered ? undefined : (...args) => {
    setOffered(true);
    onStartup(...args);
  }, [onStartup, offered]);
  const [summaries, report] = useReducer(update, new Map<string, Summary>());
  const available = desktops.flatMap(device => {
    const item = summaries.get(device.desktopId);
    return item?.pairId === device.pairId ? [item] : [];
  });
  const selected = available.find(item => item.desktopId === desktopId);
  const anchor = selected ?? available[0];
  const dot = available.some(item => item.dot);
  return <>
    {desktops.map(device => <DesktopScope key={JSON.stringify([device.desktopId, device.pairId])} desktopId={device.desktopId}>
      <Probe desktopId={device.desktopId} report={report} onStartup={device.desktopId === desktopId ? offer : undefined} />
    </DesktopScope>)}
    {renderEntry(anchor && <CouncilMenuRow dot={dot} onOpen={() => onOpen(anchor.desktopId)}>
      {selected && shortcut?.(selected.reader, selected.target, selected.checking)}
    </CouncilMenuRow>)}
  </>;
}
