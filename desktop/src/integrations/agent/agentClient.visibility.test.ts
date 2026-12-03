// @vitest-environment jsdom
import type { AgentModelOption } from "./agentClient";
import { beforeEach, describe, expect, it } from "vitest";
import {
  isModelVisible,
  platformDefaultModelOption,
  resolveInitialModelId,
  visibleModelOptions,
} from "./agentClient";

function model(
  id: string,
  provider: string,
  extra: Partial<AgentModelOption> = {},
): AgentModelOption {
  return { id, label: id, provider, ...extra };
}

const FUTURE_PRO = model("kimi-k3.1-pro", "future", { recommended: true });
const FUTURE_FLASH = model("deepseek-flash", "future", { recommended: true });
const FUTURE_HIDDEN = model("qwen4-max", "future");
const MINE = model("house-model", "acme");

const NONE = { hiddenModels: [], enabledModels: [] };

beforeEach(() => {
  window.localStorage.clear();
});

describe("model visibility", () => {
  it("keeps a user model visible without any recommendation or opt-in", () => {
    expect(isModelVisible(MINE, NONE)).toBe(true);
  });

  it("shows a platform model only when recommended or explicitly enabled", () => {
    expect(isModelVisible(FUTURE_PRO, NONE)).toBe(true);
    expect(isModelVisible(FUTURE_HIDDEN, NONE)).toBe(false);
    expect(isModelVisible(FUTURE_HIDDEN, { hiddenModels: [], enabledModels: ["future/qwen4-max"] })).toBe(true);
  });

  it("lets an explicit off win over a recommendation and an opt-in", () => {
    expect(isModelVisible(FUTURE_PRO, { hiddenModels: ["future/kimi-k3.1-pro"], enabledModels: [] })).toBe(false);
    expect(isModelVisible(FUTURE_HIDDEN, {
      hiddenModels: ["future/qwen4-max"],
      enabledModels: ["future/qwen4-max"],
    })).toBe(false);
    // …including for a model the user configured themselves.
    expect(isModelVisible(MINE, { hiddenModels: ["acme/house-model"], enabledModels: [] })).toBe(false);
  });

  it("orders the visible list by catalogue order, keeping platform and user entries apart", () => {
    const both = [FUTURE_PRO, FUTURE_HIDDEN, MINE];
    expect(visibleModelOptions(both, NONE).map(model => `${model.provider}/${model.id}`)).toEqual([
      "future/kimi-k3.1-pro",
      "acme/house-model",
    ]);
    // The same underlying model configured twice stays two selectable entries:
    // each carries its own credentials and quota.
    const duplicated = [FUTURE_PRO, model("kimi-k3.1-pro", "acme")];
    expect(visibleModelOptions(duplicated, NONE)).toHaveLength(2);
  });
});

describe("platform default model", () => {
  it("prefers the platform's explicit default flag", () => {
    const explicit = model("kimi-k3.1-pro", "future", { recommended: true, recommendedDefault: true });
    expect(platformDefaultModelOption([FUTURE_FLASH, explicit])).toBe(explicit);
  });

  it("falls back to the first recommended entry, then to the first model", () => {
    expect(platformDefaultModelOption([FUTURE_FLASH, FUTURE_PRO])).toBe(FUTURE_FLASH);
    expect(platformDefaultModelOption([FUTURE_HIDDEN])).toBe(FUTURE_HIDDEN);
    expect(platformDefaultModelOption([])).toBeUndefined();
  });

  it("seeds the initial selection from the platform default, not a baked-in model id", () => {
    expect(resolveInitialModelId([FUTURE_FLASH, FUTURE_PRO])).toBe("future/deepseek-flash");
    expect(resolveInitialModelId([FUTURE_PRO, FUTURE_FLASH])).toBe("future/kimi-k3.1-pro");
  });

  it("lets the last-used model win over the platform default", () => {
    window.localStorage.setItem("futureos:last-used-model", "acme/house-model");
    expect(resolveInitialModelId([FUTURE_PRO, MINE])).toBe("acme/house-model");
  });

  it("ignores a last-used model that left the catalogue", () => {
    window.localStorage.setItem("futureos:last-used-model", "future/retired-model");
    expect(resolveInitialModelId([FUTURE_PRO])).toBe("future/kimi-k3.1-pro");
  });
});
