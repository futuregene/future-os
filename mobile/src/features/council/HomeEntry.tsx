import { useEffect, useRef, useState } from "react";
import { Modal, Pressable, Text, useWindowDimensions, View } from "react-native";
import { Button } from "../../components/Button";
import { DialogSurface } from "../../components/DialogSurface";
import { useTheme } from "../../theme/ThemeContext";
import { SettingsSwitch, useSettingsStyles } from "../settings/SettingsPrimitives";
import { CouncilEntryPoint, type CouncilStartup } from "./Gate";
import { readStartup, saveStartup } from "./reader";
import { useInk, useStyles, useWords } from "./ui";

export function CouncilHomeEntry({ desktopId, onOpen, onStartup, onInteract }: {
  desktopId: string;
  onOpen(id: string): void;
  onStartup?: CouncilStartup;
  onInteract?(): void;
}) {
  const { width, fontScale } = useWindowDimensions();
  const { font } = useTheme();
  return <CouncilEntryPoint desktopId={desktopId} onStartup={onStartup}
    compact={width < 360 * fontScale * font(16) / 16}
    onOpen={id => { onInteract?.(); onOpen(id); }}
    shortcut={(reader, target, checking) => <StartupShortcut key={reader} reader={reader} target={target}
      checking={checking} onInteract={onInteract} />} />;
}

// The gate owns the only status probe. Losing the verified reader also
// dismisses its dialog; a new pairing or account never inherits an open one.
function StartupShortcut({ reader, target, checking, onInteract }: {
  reader: string; target: string; checking: boolean; onInteract?(): void;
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
    {open && <StartupDialog reader={reader} target={target} checking={checking} onClose={() => setOpen(false)} />}
  </>;
}

function StartupDialog({ reader, target, checking, onClose }: {
  reader: string; target: string; checking: boolean; onClose(): void;
}) {
  const w = useWords(); const s = useSettingsStyles();
  const [enabled, setEnabled] = useState<boolean>();
  const [failed, setFailed] = useState(false);
  const [saving, setSaving] = useState(false);
  const lock = useRef(false);
  useEffect(() => {
    void readStartup(reader).then(setEnabled, () => setFailed(true));
  }, [reader]);
  const disabled = enabled === undefined || checking || saving;
  async function change(value: boolean) {
    if (disabled || lock.current || value === enabled) return;
    lock.current = true;
    setSaving(true);
    try {
      await saveStartup(reader, value);
      setEnabled(value);
      setFailed(false);
    } catch { setFailed(true); }
    finally { lock.current = false; setSaving(false); }
  }
  return <Modal transparent animationType="fade" visible onRequestClose={() => { if (!saving) onClose(); }}>
    <DialogSurface>
      <Text testID="council-startup-dialog" accessibilityRole="header" style={s.label}>{w("启动页", "Startup")} · {target}</Text>
      <Text style={s.description}>{w("仅在这部手机上生效。下次正常启动时，若选中并连上这台电脑，就先打开军机处。",
        "Only on this phone. Open Council first on a normal launch when this computer is selected and connected.")}</Text>
      <SettingsSwitch label={w("启动时打开军机处", "Open Council on startup")} value={!!enabled} disabled={disabled} onChange={change} />
      {failed && <Text accessibilityRole="alert" style={s.error}>{w("无法读写启动设置，请稍后重试。", "Couldn’t access startup settings. Try again later.")}</Text>}
      <Button label={w("关闭", "Close")} disabled={saving} onPress={onClose} />
    </DialogSurface>
  </Modal>;
}
