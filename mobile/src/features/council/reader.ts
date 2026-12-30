import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilNewBriefs, councilSeenBriefs } from "@future-os/remote-protocol";
import { createAsyncOperationQueue } from "../../remote/asyncOperationQueue";

// Navigation preferences and opaque brief IDs stay on this phone. A new
// pairing with the same computer is a different reader, even for one account.
export function readerKey(desktopId: string, pairId: string, scopeId: string) {
  return `futureos.council.reader:${JSON.stringify([desktopId, pairId, scopeId])}`;
}

const enqueue = createAsyncOperationQueue();

// A navigation hint only. The picker still has to verify the live pairing.
const lastComputer = "futureos.council.lastComputer";
export function readLastComputer() {
  return enqueue(() => AsyncStorage.getItem(lastComputer)).catch(() => null);
}
export function rememberComputer(key: string) {
  void enqueue(() => AsyncStorage.setItem(lastComputer, key)).catch(() => {});
}

// Existing opt-ins are for one computer. Only a deliberate choice from the
// all-desktops shortcut may widen this reader's normal launch.
export type StartupMode = "off" | "single" | "all";
export function readStartupMode(key: string): Promise<StartupMode> {
  return enqueue(async () => {
    const stored = await AsyncStorage.getItem(`${key}:startup`);
    return stored === "all" ? "all" : stored === "1" ? "single" : "off";
  });
}
export async function readStartup(key: string) {
  return await readStartupMode(key) !== "off";
}
export function saveStartup(key: string, value: boolean, all = false) {
  return enqueue(() => AsyncStorage.setItem(`${key}:startup`, value ? (all ? "all" : "1") : "0"));
}

async function seen(key: string): Promise<string[]> {
  const stored: unknown = JSON.parse(await AsyncStorage.getItem(key) ?? "[]");
  if (!Array.isArray(stored) || !stored.every(id => typeof id === "string")) throw new Error("Invalid Council brief IDs");
  return stored;
}

// A fast Back must observe the preceding view, even if storage is still busy.
export function hasNewBriefs(key: string, keys: string[]) {
  return enqueue(async () => councilNewBriefs(keys, await seen(key)));
}
export function acknowledgeBriefs(key: string, keys: string[]) {
  return enqueue(async () => {
    const previous = await seen(key);
    const next = councilSeenBriefs(keys, previous);
    if (JSON.stringify(previous) !== JSON.stringify(next)) await AsyncStorage.setItem(key, JSON.stringify(next));
  });
}
