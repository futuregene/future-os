import { createElement, useState } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { useRemote } from "../../../remote/RemoteContext";
import { draftPicksSkill, RECOMMEND_TIMEOUT_MS, utf8Length, useSkillRecommendation, type SkillRecommendationApi } from "../useSkillRecommendation";
import { messageHash, today } from "../skillRecoBudget";

jest.mock("../../../remote/RemoteContext", () => ({ useRemote: jest.fn() }));
jest.mock("@react-native-async-storage/async-storage", () => {
  const store = new Map<string, string>();
  return {
    __esModule: true,
    default: {
      getItem: jest.fn(async (key: string) => store.get(key) ?? null),
      setItem: jest.fn(async (key: string, value: string) => {
        store.set(key, value);
      }),
      removeItem: jest.fn(async (key: string) => {
        store.delete(key);
      }),
      __store: store,
    },
  };
});

const remoteMock = useRemote as jest.MockedFunction<typeof useRemote>;
const store = (AsyncStorage as unknown as { __store: Map<string, string> }).__store;
const STORAGE_KEY = "futureos.mobile.skill-reco.v1";

/** A draft comfortably past the 30-byte gate. */
const DRAFT = "please search the web for this thing";

function remote(overrides: Record<string, unknown> = {}) {
  return {
    suggestSkill: jest.fn(async () => null),
    listAvailableSkills: jest.fn(async () => [
      { id: "future-web", description: "search the web", descriptionZh: "搜索公开网页", latestVersion: "1.0" },
      { id: "future-paper", description: "find papers", descriptionZh: "检索文献", latestVersion: "2.0" },
    ]),
    listInstalledSkills: jest.fn(async () => [{ id: "future-paper" }]),
    installSkill: jest.fn(async () => undefined),
    ...overrides,
  } as unknown as ReturnType<typeof useRemote>;
}

function mount(api: { current: SkillRecommendationApi | null }, enabled = true, online = true, language = "en") {
  function Harness() {
    api.current = useSkillRecommendation(enabled, online, language);
    const [, force] = useState(0);
    (api as { rerender?: () => void }).rerender = () => force(value => value + 1);
    return null;
  }
  let tree!: ReactTestRenderer;
  act(() => {
    tree = create(createElement(Harness));
  });
  return tree;
}

beforeEach(() => {
  jest.clearAllMocks();
  store.clear();
  remoteMock.mockReturnValue(remote());
});

/** Evaluate and flush the state update, returning the answer. */
async function evaluate(api: { current: SkillRecommendationApi | null }, draft: string) {
  let answer = false;
  await act(async () => {
    answer = await api.current!.evaluate(draft);
  });
  return answer;
}

describe("the trigger gates", () => {
  it("asks only for real messages inside the length window", async () => {
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      // The long draft is askable; the recommender declines it here (the mock
      // returns null), so the message is sent normally.
      expect(await evaluate(api, DRAFT)).toBe(false);
      expect(remoteMock()!.suggestSkill).toHaveBeenCalledTimes(1);
      // The message is a slash command, not a message to recommend for.
      expect(await evaluate(api, "/skills")).toBe(false);
      // Too short: 9 汉字 is 27 bytes, under the 30-byte gate.
      expect(await evaluate(api, "单细胞测序如何分析")).toBe(false);
      // The user already picked a skill.
      expect(await evaluate(api, "帮我查一下 /future-web 这个基因")).toBe(false);
      // Only the askable draft reaches the recommender.
      expect(remoteMock()!.suggestSkill).toHaveBeenCalledTimes(1);
    } finally {
      act(() => tree.unmount());
    }
  });

  it("does not ask when the toggle is off or the desktop is offline", async () => {
    const off: { current: SkillRecommendationApi | null } = { current: null };
    const offline: { current: SkillRecommendationApi | null } = { current: null };
    const offTree = mount(off, false, true);
    const offlineTree = mount(offline, true, false);
    try {
      expect(await off.current!.evaluate(DRAFT)).toBe(false);
      expect(await offline.current!.evaluate(DRAFT)).toBe(false);
    } finally {
      act(() => offTree.unmount());
      act(() => offlineTree.unmount());
    }
  });

  it("does not ask when the desktop has no uninstalled skills", async () => {
    remoteMock.mockReturnValue(
      remote({
        listInstalledSkills: jest.fn(async () => [{ id: "future-web" }, { id: "future-paper" }]),
      }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      expect(await evaluate(api, DRAFT)).toBe(false);
    } finally {
      act(() => tree.unmount());
    }
  });
});

describe("showing a recommendation", () => {
  // Keep the seeded record and the hook's asynchronous read on the same day.
  beforeEach(() => { jest.useFakeTimers({ now: new Date(2026, 10, 4, 12) }); });
  afterEach(() => { jest.useRealTimers(); });

  it("offers the skill and holds the draft on a hit", async () => {
    remoteMock.mockReturnValue(
      remote({ suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })) }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      expect(await evaluate(api, DRAFT)).toBe(true);
      expect(api.current!.suggestion?.skill.name).toBe("future-web");
      expect(api.current!.suggestion?.draft).toBe(DRAFT);
      // Spends the budget when shown.
      const stored = JSON.parse(store.get(STORAGE_KEY) as string);
      expect(stored.skills).toEqual(["future-web"]);
      expect(stored.messages).toEqual([messageHash(DRAFT)]);
    } finally {
      act(() => tree.unmount());
    }
  });

  it("shows the catalogue's Chinese description in a Chinese UI", async () => {
    remoteMock.mockReturnValue(
      remote({ suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })) }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api, true, true, "zh");
    try {
      expect(await evaluate(api, DRAFT)).toBe(true);
      expect(api.current!.suggestion?.skill.description).toBe("搜索公开网页");
      // The desktop is still asked in English: the routing payload is the one
      // the evaluation was tuned on, whatever the UI language is.
      expect(remoteMock()!.suggestSkill).toHaveBeenCalledWith(DRAFT, [
        { name: "future-web", description: "search the web" },
      ]);
    } finally {
      act(() => tree.unmount());
    }
  });

  it("keeps the English description in an English UI", async () => {
    remoteMock.mockReturnValue(
      remote({ suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })) }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      expect(await evaluate(api, DRAFT)).toBe(true);
      expect(api.current!.suggestion?.skill.description).toBe("search the web");
    } finally {
      act(() => tree.unmount());
    }
  });

  /**
   * The composer reports the whole evaluation wait, including storage and
   * catalogue reads, so a second submit cannot bypass the recommendation.
   */
  it("reports the wait while the desktop is being asked", async () => {
    let release!: (value: null) => void;
    const pending = new Promise<null>((resolve) => {
      release = resolve;
    });
    remoteMock.mockReturnValue(remote({ suggestSkill: jest.fn(() => pending) }));
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      expect(api.current!.evaluating).toBe(false);
      let answer: boolean | undefined;
      await act(async () => {
        void api.current!.evaluate(DRAFT).then((value) => {
          answer = value;
        });
      });
      expect(api.current!.evaluating).toBe(true);
      expect(answer).toBeUndefined();
      await act(async () => {
        release(null);
      });
      expect(api.current!.evaluating).toBe(false);
      expect(answer).toBe(false);
    } finally {
      act(() => tree.unmount());
    }
  });

  it("sends normally when the desktop declines, errors, or is unreachable", async () => {
    for (const suggestSkill of [
      jest.fn(async () => null),
      jest.fn(async () => {
        throw new Error("desktop busy");
      }),
    ]) {
      remoteMock.mockReturnValue(remote({ suggestSkill }));
      const api: { current: SkillRecommendationApi | null } = { current: null };
      const tree = mount(api);
      try {
        expect(await evaluate(api, DRAFT)).toBe(false);
        expect(api.current!.suggestion).toBeNull();
        expect(store.has(STORAGE_KEY)).toBe(false);
      } finally {
        act(() => tree.unmount());
      }
    }
  });

  it("skips a skill already shown today instead of offering another", async () => {
    store.set(
      STORAGE_KEY,
      JSON.stringify({
        // The same day the hook reads. `toISOString` is UTC here, while the
        // budget uses the local calendar day, so seeding it with the UTC date
        // silently wrote "yesterday" for the first hours of every local day and
        // the record was discarded as stale.
        day: today(),
        skills: ["future-web"],
        messages: [],
      }),
    );
    remoteMock.mockReturnValue(
      remote({ suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })) }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      expect(await evaluate(api, DRAFT)).toBe(false);
      expect(api.current!.suggestion).toBeNull();
    } finally {
      act(() => tree.unmount());
    }
  });

  it("does not ask twice about the same message", async () => {
    const suggestSkill = jest.fn(async () => null);
    remoteMock.mockReturnValue(remote({ suggestSkill }));
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      // The first evaluation records nothing (no recommendation), so the second
      // is a genuine retry — but a message that DID produce one is skipped.
      await evaluate(api, DRAFT);
      store.set(
        STORAGE_KEY,
        JSON.stringify({ day: today(), skills: ["future-web"], messages: [messageHash(DRAFT)] }),
      );
      expect(await evaluate(api, DRAFT)).toBe(false);
    } finally {
      act(() => tree.unmount());
    }
  });

  it("stops asking once the day's budget is spent", async () => {
    store.set(
      STORAGE_KEY,
      JSON.stringify({ day: today(), skills: ["a", "b", "c"], messages: [] }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      expect(await evaluate(api, DRAFT)).toBe(false);
      expect(remoteMock()!.suggestSkill).not.toHaveBeenCalled();
    } finally {
      act(() => tree.unmount());
    }
  });
});

describe("accepting and dismissing", () => {
  it("installs the suggestion and returns the draft with the command appended", async () => {
    remoteMock.mockReturnValue(
      remote({ suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })) }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      await evaluate(api, DRAFT);
      let composed: string | null = null;
      await act(async () => {
        composed = await api.current!.installAndUse();
      });
      expect(composed).toBe(`${DRAFT} /future-web`);
      // Installed at the catalogue's latest version, and the card is gone.
      expect(remoteMock()!.installSkill).toHaveBeenCalledWith("future-web", "1.0");
      expect(api.current!.suggestion).toBeNull();
    } finally {
      act(() => tree.unmount());
    }
  });

  it("accepting a recommendation uses the edited draft, not the recommendation snapshot", async () => {
    remoteMock.mockReturnValue(remote({
      suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })),
    }));
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      await evaluate(api, DRAFT);
      const edited = "please search the web for the revised question";
      let composed: string | null = null;
      await act(async () => { composed = await api.current!.installAndUse(edited); });
      expect(composed).toBe(`${edited} /future-web`);
    } finally { act(() => tree.unmount()); }
  });

  it("keeps the card up when the install fails", async () => {
    remoteMock.mockReturnValue(
      remote({
        suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })),
        installSkill: jest.fn(async () => {
          throw new Error("desktop offline");
        }),
      }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      await evaluate(api, DRAFT);
      let composed: string | null = "unset";
      await act(async () => {
        composed = await api.current!.installAndUse();
      });
      expect(composed).toBeNull();
      // The user can retry or dismiss; the draft is untouched.
      expect(api.current!.suggestion?.skill.name).toBe("future-web");
    } finally {
      act(() => tree.unmount());
    }
  });

  it("dismiss clears the suggestion without installing", async () => {
    remoteMock.mockReturnValue(
      remote({ suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })) }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      await evaluate(api, DRAFT);
      act(() => api.current!.dismiss());
      expect(api.current!.suggestion).toBeNull();
      expect(remoteMock()!.installSkill).not.toHaveBeenCalled();
    } finally {
      act(() => tree.unmount());
    }
  });

  it("installing with nothing suggested is a no-op, not a crash", async () => {
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      let composed: string | null = "unset";
      await act(async () => { composed = await api.current!.installAndUse(); });
      expect(composed).toBeNull();
      expect(remoteMock()!.installSkill).not.toHaveBeenCalled();
    } finally {
      act(() => tree.unmount());
    }
  });

  it("a skill the catalogue no longer versions cannot be installed from the card", async () => {
    remoteMock.mockReturnValue(
      remote({
        suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })),
        // The catalogue entry lost its version (a side-loaded or older desktop
        // catalogue): there is nothing to install, so the card must not pretend.
        listAvailableSkills: jest.fn(async () => [
          { id: "future-web", description: "search the web" },
        ]),
      }),
    );
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      await evaluate(api, DRAFT);
      let composed: string | null = "unset";
      await act(async () => { composed = await api.current!.installAndUse(); });
      expect(composed).toBeNull();
      expect(remoteMock()!.installSkill).not.toHaveBeenCalled();
      // The card stays so the user can dismiss or retry rather than silently
      // losing the message.
      expect(api.current!.suggestion?.skill.name).toBe("future-web");
    } finally {
      act(() => tree.unmount());
    }
  });
});

describe("the recommender's failure modes all mean 'send the message'", () => {
  it("an answer that never arrives is abandoned at the round-trip budget", async () => {
    jest.useFakeTimers();
    const api: { current: SkillRecommendationApi | null } = { current: null };
    // The desktop accepts the request and then says nothing: the phone must not
    // hold the composer (or the draft) past the budget.
    remoteMock.mockReturnValue(remote({ suggestSkill: jest.fn(() => new Promise(() => {})) }));
    const tree = mount(api);
    try {
      let answer: boolean | undefined;
      await act(async () => {
        const pending = api.current!.evaluate(DRAFT);
        await jest.advanceTimersByTimeAsync(3_000);
        answer = await pending;
      });
      expect(answer).toBe(false);
      expect(api.current!.suggestion).toBeNull();
      expect(api.current!.evaluating).toBe(false);
      expect(store.has(STORAGE_KEY)).toBe(false);
    } finally {
      act(() => tree.unmount());
      jest.useRealTimers();
    }
  });

  it("an unreadable skill catalogue is treated as no candidates, not as an error", async () => {
    const api: { current: SkillRecommendationApi | null } = { current: null };
    remoteMock.mockReturnValue(
      remote({
        listAvailableSkills: jest.fn(async () => { throw new Error("desktop offline"); }),
        listInstalledSkills: jest.fn(async () => { throw new Error("desktop offline"); }),
        suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search the web" })),
      }),
    );
    const tree = mount(api);
    try {
      expect(await evaluate(api, DRAFT)).toBe(false);
      expect(remoteMock()!.suggestSkill).not.toHaveBeenCalled();
      expect(api.current!.suggestion).toBeNull();
    } finally {
      act(() => tree.unmount());
    }
  });
});
describe("helpers", () => {
  it("detects a picked skill only on a real slash token", () => {
    expect(draftPicksSkill("/future-web")).toBe(true);
    expect(draftPicksSkill("帮我查一下 /future-web")).toBe(true);
    expect(draftPicksSkill("帮我查一下")).toBe(false);
    expect(draftPicksSkill("/")).toBe(false);
  });

  it("measures UTF-8 bytes without TextEncoder", () => {
    expect(utf8Length("abc")).toBe(3);
    expect(utf8Length("单细胞测序如何分析")).toBe(27);
    expect(utf8Length("单细胞测序如何分析流")).toBe(30);
  });
});


describe("recommendation operation lifetime", () => {
  it("locks before storage completes and a second evaluation cannot bypass it", async () => {
    let resolve!: (value: string | null) => void;
    jest.mocked(AsyncStorage.getItem).mockImplementationOnce(() => new Promise(done => { resolve = done; }));
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const tree = mount(api);
    try {
      let first!: Promise<boolean>;
      act(() => { first = api.current!.evaluate(DRAFT); });
      expect(api.current!.evaluating).toBe(true);
      expect(await evaluate(api, DRAFT)).toBe(true);
      await act(async () => { resolve(null); expect(await first).toBe(false); });
      expect(api.current!.evaluating).toBe(false);
    } finally { act(() => tree.unmount()); }
  });

  it.each(["storage", "catalogue", "record"])("the whole deadline covers a stalled %s operation", async phase => {
    jest.useFakeTimers();
    const api: { current: SkillRecommendationApi | null } = { current: null };
    const value = remote({ suggestSkill: jest.fn(async () => ({ name: "future-web", description: "search" })) });
    if (phase === "storage") jest.mocked(AsyncStorage.getItem).mockImplementationOnce(() => new Promise(() => {}));
    if (phase === "catalogue") jest.mocked(value.listAvailableSkills).mockImplementationOnce(() => new Promise(() => {}));
    if (phase === "record") {
      jest.mocked(AsyncStorage.getItem).mockResolvedValueOnce(null)
        .mockImplementationOnce(() => new Promise(() => {}));
    }
    remoteMock.mockReturnValue(value);
    const tree = mount(api);
    try {
      await act(async () => {
        const pending = api.current!.evaluate(DRAFT);
        await jest.advanceTimersByTimeAsync(RECOMMEND_TIMEOUT_MS);
        expect(await pending).toBe(false);
      });
      expect(api.current!.evaluating).toBe(false);
      expect(api.current!.suggestion).toBeNull();
      expect(jest.getTimerCount()).toBe(0);
    } finally { act(() => tree.unmount()); jest.useRealTimers(); }
  });

  it("A → B → A never revives an old evaluation or its late suggestion", async () => {
    let resolve!: (value: { name: string; description: string }) => void;
    const value = remote({ selectedSessionId: "A", suggestSkill: jest.fn(() => new Promise(done => { resolve = done; })) });
    const api: { current: SkillRecommendationApi | null } = { current: null };
    function Harness({ session }: { session: string }) {
      remoteMock.mockReturnValue({ ...value, selectedSessionId: session });
      api.current = useSkillRecommendation(true, true, "en");
      return null;
    }
    let tree!: ReactTestRenderer;
    act(() => { tree = create(createElement(Harness, { session: "A" })); });
    try {
      let pending!: Promise<boolean>;
      await act(async () => { pending = api.current!.evaluate(DRAFT); await Promise.resolve(); await Promise.resolve(); });
      expect(value.suggestSkill).toHaveBeenCalled();
      act(() => tree.update(createElement(Harness, { session: "B" })));
      act(() => tree.update(createElement(Harness, { session: "A" })));
      expect(api.current!.evaluating).toBe(false);
      await act(async () => { resolve({ name: "future-web", description: "late" }); expect(await pending).toBe(true); });
      expect(api.current!.suggestion).toBeNull();
      expect(store.has(STORAGE_KEY)).toBe(false);
    } finally { act(() => tree.unmount()); }
  });

  it("streamed context changes preserve the recommendation API and callbacks", () => {
    const value = remote({ selectedSessionId: "A" });
    remoteMock.mockReturnValue(value);
    const api: { current: SkillRecommendationApi | null; rerender?: () => void } = { current: null };
    const tree = mount(api);
    try {
      const before = api.current;
      remoteMock.mockReturnValue({ ...value, timeline: { ...value.timeline, items: [] } });
      act(() => api.rerender!());
      expect(api.current).toBe(before);
    } finally { act(() => tree.unmount()); }
  });
});


it("a superseded connection releases the evaluation spinner without showing its answer", async () => {
  let current = true;
  let resolve!: (value: { name: string; description: string }) => void;
  remoteMock.mockReturnValue(remote({
    captureConversationOperation: () => () => current,
    suggestSkill: jest.fn(() => new Promise(done => { resolve = done; })),
  }));
  const api: { current: SkillRecommendationApi | null } = { current: null };
  const tree = mount(api);
  try {
    let pending!: Promise<boolean>;
    await act(async () => { pending = api.current!.evaluate(DRAFT); });
    expect(api.current!.evaluating).toBe(true);
    current = false;
    await act(async () => { resolve({ name: "future-web", description: "old answer" }); await pending; });
    expect(api.current!.suggestion).toBeNull();
    expect(api.current!.evaluating).toBe(false);
  } finally { act(() => tree.unmount()); }
});
