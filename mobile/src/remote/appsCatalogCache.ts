import AsyncStorage from "@react-native-async-storage/async-storage";
import type { RemoteAppSnapshot } from "./appTypes";

/**
 * Last known app catalogue per paired desktop. The Apps tab still opens while
 * the desktop is offline or the connection is weak, showing cached cards in a
 * read-only state until a fresh catalogue arrives.
 */
const KEY_PREFIX = "futureos.remote.apps.v1:";

export interface CachedAppsCatalog {
  snapshot: RemoteAppSnapshot;
  savedAt: number;
}

function storageKey(desktopId: string): string {
  return `${KEY_PREFIX}${desktopId}`;
}

export async function saveAppsCatalogCache(desktopId: string, snapshot: RemoteAppSnapshot): Promise<void> {
  if (!desktopId) return;
  try {
    await AsyncStorage.setItem(storageKey(desktopId), JSON.stringify({ version: 1, savedAt: Date.now(), snapshot }));
  } catch {
    // A full or disabled store only loses offline access.
  }
}

export async function loadAppsCatalogCache(desktopId: string): Promise<CachedAppsCatalog | null> {
  if (!desktopId) return null;
  try {
    const raw = await AsyncStorage.getItem(storageKey(desktopId));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as { version?: unknown; savedAt?: unknown; snapshot?: unknown };
    if (parsed.version !== 1 || typeof parsed.savedAt !== "number" || !parsed.snapshot || typeof parsed.snapshot !== "object")
      return null;
    const snapshot = parsed.snapshot as RemoteAppSnapshot;
    if (!Array.isArray(snapshot.apps))
      return null;
    return { snapshot, savedAt: parsed.savedAt };
  } catch {
    return null;
  }
}

export async function clearAppsCatalogCache(desktopId: string): Promise<void> {
  try {
    await AsyncStorage.removeItem(storageKey(desktopId));
  } catch {
    // Best effort cleanup.
  }
}
