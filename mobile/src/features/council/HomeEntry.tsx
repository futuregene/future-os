import { useEffect, useRef, useState } from "react";
import { Modal, Pressable, Text, useWindowDimensions, View } from "react-native";
import { Button } from "../../components/Button";
import { DialogSurface } from "../../components/DialogSurface";
import { useTheme } from "../../theme/ThemeContext";
import { SettingsSwitch, useSettingsStyles } from "../settings/SettingsPrimitives";
import { FleetEntry } from "./FleetEntry";
import { CouncilEntryPoint, type CouncilStartup } from "./Gate";
import { readStartupMode, saveStartup, type StartupMode } from "./reader";
import { useInk, useStyles, useWords } from "./ui";

export function CouncilHomeEntry({ desktopId, all, onOpen, onStartup, onInteract, renderEntry }: {
  desktopId: string;
  all?: boolean;
  onOpen(id: string, all?: boolean): void;
  onStartup?: CouncilStartup;
  onInteract?(): void;
  renderEntry?(row: React.ReactNode): React.ReactNode;
}) {
  const { width, fontScale } = useWindowDimensions();
  const { font } = useTheme();
  const Entry = all ? FleetEntry : CouncilEntryPoint;
  return <Entry desktopId={desktopId} onStartup={onStartup} renderEntry={renderEntry}
    compact={width < 360 * fontScale * font(16) / 16}
    onOpen={id => { onInteract?.(); if (all) onOpen(id, true); else onOpen(id); }}
    shortcut={(reader, target, checking) => <StartupShortcut key={reader} reader={reader} target={target} all={all}
      checking={checking} onInteract={onInteract} />} />;
}

// The gate owns the only status probe. Losing the verified reader also
// dismisses its dialog; a new pairing or account never inherits an open one.
function StartupShortcut({ reader, target, all, checking, onInteract }: {
  reader: string; target: string; all?: boolean; checking: boolean; onInteract?(): void;
}) {
  const [open, setOpen] = useState(false);
  const s = useStyles(); const ink = useInk(); const w = useWords();
  return <>
    <View style={{ height: 20, width: 1, backgroundColor: ink.line }} />
    <Pressable testID="council-startup-shortcut" accessibilityRole="button"
      accessibilityLabel={`${w("军机处启动页设置", "Council startup settings")} · ${target}`}
      onPress={() => { onInteract?.(); setOpen(true); }}
      style={({ pressed }) => [s.touch, { maxWidth: "30%", paddingHorizontal: 10 }, pressed && s.pressed]}>
      <Text style={[s.hint, { color: ink.accent, fontWeight: "600" }]} numberOfLines={1}>{w("启动页", "Startup")}</Text>
    </Pressable>
    {open && <StartupDialog reader={reader} target={target} all={all} checking={checking} onClose={() => setOpen(false)} />}
  </>;
}

function StartupDialog({ reader, target, all, checking, onClose }: {
  reader: string; target: string; all?: boolean; checking: boolean; onClose(): void;
}) {
  const w = useWords(); const s = useSettingsStyles();
  const [mode, setMode] = useState<StartupMode>();
  const [failed, setFailed] = useState(false);
  const [saving, setSaving] = useState(false);
  const lock = useRef(false);
  useEffect(() => {
    void readStartupMode(reader).then(setMode, () => setFailed(true));
  }, [reader]);
  const enabled = mode === "all" || (!all && mode === "single");
  const disabled = mode === undefined || checking || saving;
  async function change(value: boolean) {
    if (disabled || lock.current || value === enabled) return;
    lock.current = true;
    setSaving(true);
    try {
      await saveStartup(reader, value, all);
      setMode(value ? (all ? "all" : "single") : "off");
      setFailed(false);
    } catch { setFailed(true); }
    finally { lock.current = false; setSaving(false); }
  }
  return <Modal transparent animationType="fade" visible onRequestClose={() => { if (!saving) onClose(); }}>
    <DialogSurface>
      <Text testID="council-startup-dialog" accessibilityRole="header" style={s.label}>{w("启动页", "Startup")} · {target}</Text>
      <Text style={s.description}>{all
        ? w("仅在这部手机上生效。正常启动时，若选中并连上这台电脑，就先打开所有可用配对电脑的军机处。各台电脑的设置不变。",
          "Only on this phone. On a normal launch with this computer selected and connected, open Council for all available paired desktops. Desktop settings won’t change.")
        : w("仅在这部手机上生效。下次正常启动时，若选中并连上这台电脑，就先打开军机处。",
          "Only on this phone. Open Council first on a normal launch when this computer is selected and connected.")}</Text>
      {all && mode === "single" && <Text style={s.description}>{w("目前启动时只打开这台电脑的军机处。开启后将替换此选择。",
        "Startup currently opens only this computer’s Council. Turning this on replaces that choice.")}</Text>}
      <SettingsSwitch label={all ? w("启动时打开所有电脑的军机处", "Open Council for all desktops on startup")
        : w("启动时打开军机处", "Open Council on startup")} value={enabled} disabled={disabled} onChange={change} />
      {failed && <Text accessibilityRole="alert" style={s.error}>{w("无法读写启动设置，请稍后重试。", "Couldn’t access startup settings. Try again later.")}</Text>}
      <Button label={w("关闭", "Close")} disabled={saving} onPress={onClose} />
    </DialogSurface>
  </Modal>;
}
