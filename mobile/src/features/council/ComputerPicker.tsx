import { useLayoutEffect, useReducer } from "react";
import { SelectionSheet } from "../../components/SelectionSheet";
import { DesktopScope, useRemoteControls } from "../../remote/RemoteContext";
import { councilDevices, deviceKey, type Device } from "./FleetFeed";
import { useGate } from "./Gate";
import { rememberComputer } from "./reader";
import { useWords } from "./ui";

// The single-computer workspace already verified its own host. Probe peers
// only while the picker is open, without loading their chats or projects.
type Change = { key: string; ready: boolean };
function Peer({ device, report }: { device: Device; report(change: Change): void }) {
  const gate = useGate(device.desktopId);
  const key = deviceKey(device);
  const ready = gate.verified && gate.allowed && gate.desktopOnline && gate.readable && gate.pairId === device.pairId;
  useLayoutEffect(() => {
    if (!ready) return;
    report({ key, ready: true });
    return () => report({ key, ready: false });
  }, [key, ready, report]);
  return null;
}

export function ComputerPicker({ desktopId, currentReady, onClose, onSwitch }: {
  desktopId: string; currentReady: boolean; onClose(): void; onSwitch(id: string): void;
}) {
  const w = useWords();
  const { desktops } = useRemoteControls();
  const [ready, report] = useReducer((previous: Set<string>, { key, ready }: Change) => {
    const next = new Set(previous);
    if (ready) next.add(key); else next.delete(key);
    return next;
  }, new Set<string>());
  const devices = councilDevices(desktops);
  const available = devices.filter(d => d.desktopId === desktopId ? currentReady : ready.has(deviceKey(d)));
  return <>
    {devices.filter(d => d.desktopId !== desktopId).map(device => (
      <DesktopScope key={deviceKey(device)} desktopId={device.desktopId}><Peer device={device} report={report} /></DesktopScope>
    ))}
    <SelectionSheet visible title={w("工作电脑", "Work computer")}
      options={available.map(d => ({ value: d.desktopId, label: d.name }))} selectedValue={desktopId}
      onClose={onClose} closeLabel={w("关闭", "Close")} emptyLabel={w("暂无可用电脑", "No computers available")}
      onSelect={value => {
        const selected = available.find(d => d.desktopId === value);
        if (!selected) return;
        rememberComputer(deviceKey(selected));
        if (value !== desktopId) onSwitch(value);
      }} />
  </>;
}
