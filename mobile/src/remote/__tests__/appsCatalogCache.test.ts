import type { RemoteAppSnapshot } from "../appTypes";

import {
  clearAppsCatalogCache,
  loadAppsCatalogCache,
  saveAppsCatalogCache,
} from "../appsCatalogCache";

const mockData = new Map<string, string>();

jest.mock("@react-native-async-storage/async-storage", () => ({
  __esModule: true,
  default: {
    getItem: jest.fn(async (key: string) => mockData.get(key) ?? null),
    setItem: jest.fn(async (key: string, value: string) => {
      mockData.set(key, value);
    }),
    removeItem: jest.fn(async (key: string) => {
      mockData.delete(key);
    }),
  },
}));

const snapshot: RemoteAppSnapshot = {
  apps: [
    {
      id: "ledger",
      title: "Ledger",
      description: "Track spending",
      hasBackend: true,
      hasWidget: false,
      pinned: false,
      status: "ok",
      actions: [{ id: "add", title: "Add entry", method: "POST", path: "/api/entries" }],
    },
  ],
  serverRunning: true,
};

describe("remote apps catalog cache", () => {
  beforeEach(() => {
    mockData.clear();
  });

  test("round-trips a snapshot per desktop and clears it", async () => {
    await saveAppsCatalogCache("desk-a", snapshot);
    const cached = await loadAppsCatalogCache("desk-a");
    expect(cached?.snapshot).toEqual(snapshot);
    expect(typeof cached?.savedAt).toBe("number");
    expect(await loadAppsCatalogCache("desk-b")).toBeNull();

    await clearAppsCatalogCache("desk-a");
    expect(await loadAppsCatalogCache("desk-a")).toBeNull();
  });

  test("ignores corrupt or incompatible cached entries", async () => {
    mockData.set("futureos.remote.apps.v1:desk-a", "{bad json");
    expect(await loadAppsCatalogCache("desk-a")).toBeNull();

    mockData.set("futureos.remote.apps.v1:desk-a", JSON.stringify({
      version: 2,
      savedAt: 1,
      snapshot,
    }));
    expect(await loadAppsCatalogCache("desk-a")).toBeNull();
  });
});
