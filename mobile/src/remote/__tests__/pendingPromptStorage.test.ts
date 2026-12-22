import AsyncStorage from "@react-native-async-storage/async-storage";
import {
  clearPendingPrompt,
  discardPendingPrompt,
  loadPendingPrompt,
  savePendingPrompt,
  type PendingPrompt,
} from "../pendingPromptStorage";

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

const mockedAsync = AsyncStorage as jest.Mocked<typeof AsyncStorage>;
const pending: PendingPrompt = {
  version: 2,
  pairId: "pair",
  expectedDesktopId: "desktop",
  commandId: "prompt_1",
  draftKey: "s1",
  sessionId: "s1",
  text: "hello",
  attachments: [],
  modelId: "provider/model",
  thinkingLevel: "medium",
  mode: "chat",
  workspaceId: "",
  createdAt: 1,
};

describe("pending prompt storage", () => {
  beforeEach(() => {
    mockData.clear();
    jest.clearAllMocks();
  });

  test("keeps pending prompts isolated across desktops", async () => {
    const other = { ...pending, pairId: "pair-2", expectedDesktopId: "desktop-2" };
    await savePendingPrompt(pending, pending.pairId);
    await savePendingPrompt(other, other.pairId);
    expect(await loadPendingPrompt(pending.pairId)).toEqual(pending);
    expect(await loadPendingPrompt(other.pairId)).toEqual(other);
    await clearPendingPrompt(pending.commandId, pending.pairId);
    expect(await loadPendingPrompt(other.pairId)).toEqual(other);
    await discardPendingPrompt(pending.pairId);
    expect(await loadPendingPrompt(other.pairId)).toEqual(other);
  });

  test("migrates a legacy prompt only for its own desktop", async () => {
    await savePendingPrompt(pending);
    expect(await loadPendingPrompt("another-pair")).toBeNull();
    expect(await loadPendingPrompt(pending.pairId)).toEqual(pending);
    expect(await loadPendingPrompt()).toBeNull();
  });

  test("round-trips a staged prompt", async () => {
    await savePendingPrompt(pending);
    expect(mockedAsync.setItem).toHaveBeenCalledWith(
      "futureos.remote.pending-prompt.v1",
      JSON.stringify(pending),
    );
    mockedAsync.getItem.mockResolvedValueOnce(JSON.stringify(pending));
    await expect(loadPendingPrompt()).resolves.toEqual(pending);
  });

  test("ignores a record with an invalid shape", async () => {
    mockedAsync.getItem.mockResolvedValueOnce(JSON.stringify({ version: 1 }));
    await expect(loadPendingPrompt()).resolves.toBeNull();
    mockedAsync.getItem.mockResolvedValueOnce(JSON.stringify({ ...pending, appId: 7 }));
    await expect(loadPendingPrompt()).resolves.toBeNull();
  });

  test.each([
    { ...pending, version: 1 },
    { ...pending, pairId: undefined },
    { ...pending, expectedDesktopId: "" },
  ])("never replays legacy or unidentified records: %j", async record => {
    mockedAsync.getItem.mockResolvedValueOnce(JSON.stringify(record));
    await expect(loadPendingPrompt()).resolves.toBeNull();
  });

  test("ignores a record with corrupt JSON", async () => {
    mockedAsync.getItem.mockResolvedValueOnce("not json{");
    await expect(loadPendingPrompt()).resolves.toBeNull();
  });

  test("surfaces storage read failures", async () => {
    mockedAsync.getItem.mockRejectedValueOnce(new Error("storage unavailable"));
    await expect(loadPendingPrompt()).rejects.toThrow("storage unavailable");
  });

  test("a stale completion cannot clear a newer prompt", async () => {
    mockedAsync.getItem.mockResolvedValueOnce(JSON.stringify(pending));
    await clearPendingPrompt("prompt_old");
    expect(mockedAsync.removeItem).not.toHaveBeenCalled();
  });

  test("the matching completion clears its record", async () => {
    mockedAsync.getItem.mockResolvedValueOnce(JSON.stringify(pending));
    await clearPendingPrompt("prompt_1");
    expect(mockedAsync.removeItem).toHaveBeenCalledWith("futureos.remote.pending-prompt.v1");
  });

  test("a matching clear cannot delete a newer prompt saved concurrently", async () => {
    await savePendingPrompt(pending);
    let releaseRead!: () => void;
    const readStarted = new Promise<void>(resolve => {
      mockedAsync.getItem.mockImplementationOnce(async () => {
        resolve();
        await new Promise<void>(release => {
          releaseRead = release;
        });
        return JSON.stringify(pending);
      });
    });

    const clearing = clearPendingPrompt(pending.commandId);
    await readStarted;
    const newer = { ...pending, commandId: "prompt_2", text: "newer" };
    const saving = savePendingPrompt(newer);

    expect(mockedAsync.setItem).toHaveBeenCalledTimes(1);
    releaseRead();
    await Promise.all([clearing, saving]);
    await expect(loadPendingPrompt()).resolves.toEqual(newer);
  });
});

test("discarding a pair drops its legacy record too, so an upgrade cannot replay it", async () => {
  await savePendingPrompt(pending);
  mockData.set("futureos.remote.pending-prompt.v1", JSON.stringify(pending));
  await discardPendingPrompt(pending.pairId);
  expect(mockData.has(`futureos.remote.pending-prompt.v1.${pending.pairId}`)).toBe(false);
  expect(mockData.has("futureos.remote.pending-prompt.v1")).toBe(false);
});

test("discarding one pair leaves another pair's legacy record alone", async () => {
  mockData.set("futureos.remote.pending-prompt.v1", JSON.stringify(pending));
  await discardPendingPrompt("another-pair");
  expect(mockData.has("futureos.remote.pending-prompt.v1")).toBe(true);
});

test("discarding without a pair id clears only the bare slot", async () => {
  mockData.set("futureos.remote.pending-prompt.v1", JSON.stringify(pending));
  await discardPendingPrompt();
  expect(mockData.has("futureos.remote.pending-prompt.v1")).toBe(false);
});

