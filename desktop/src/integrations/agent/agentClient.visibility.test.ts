// @vitest-environment jsdom
import type { AgentModelOption } from "./agentClient";
import { beforeEach, describe, expect, it } from "vitest";
import {
  defaultModelOption,
  isModelVisible,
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
  it("does not let old hidden keys veto the adapters' current allowlists", () => {
    const cli = [model("gpt", "codex-cli"), model("opencode-go/foo", "opencode-cli"), model("gemini", "agy-cli")];
    const hiddenModels = ["codex-cli/gpt", "opencode-cli/opencode-go/foo", "agy-cli/gemini", "acme/house-model"];
    expect(visibleModelOptions([...cli, MINE], { ...NONE, hiddenModels })).toEqual(cli);
  });

  it("keeps a user model visible without any recommendation or opt-in", () => {
    expect(isModelVisible(MINE, NONE)).toBe(true);
  });

  it("shows a platform model only when recommended or explicitly enabled", () => {
    expect(isModelVisible(FUTURE_PRO, NONE)).toBe(true);
    expect(isModelVisible(FUTURE_HIDDEN, NONE)).toBe(false);
    expect(isModelVisible(FUTURE_HIDDEN, { hiddenModels: [], enabledModels: ["future/qwen4-max"] })).toBe(true);
  });

  it("shows a model the account's plan pays for, recommended or not", () => {
    // A Pro plan lists `future-free` in `eligible_models`; it is not a
    // recommended model, and hiding it would hide something already bought.
    const plan = { hiddenModels: [], enabledModels: [], entitledModels: ["future-free"] };
    expect(isModelVisible(model("future-free", "future"), plan)).toBe(true);
    // Bare and qualified ids both count: the platform sends the bare one.
    expect(isModelVisible(model("future-free", "future"), { ...plan, entitledModels: ["future/future-free"] })).toBe(true);
    // Nothing entitled (expired plan, or an unknown one) → back to the default rule.
    expect(isModelVisible(model("future-free", "future"), NONE)).toBe(false);
    // An explicit off still wins over the plan.
    expect(isModelVisible(model("future-free", "future"), { ...plan, hiddenModels: ["future/future-free"] })).toBe(false);
  });

  it("keeps the account's default model visible even if it is not recommended", () => {
    // The catalogue may name a default that it does not also recommend (a
    // config mistake the platform guards against separately). It still has to
    // appear: a picker whose first row is a model nobody can select is worse
    // than one that lists it.
    const start = model("kimi-k3.1-pro", "future", { isDefault: true });
    expect(isModelVisible(start, NONE)).toBe(true);
    // …while an explicit off still wins.
    expect(isModelVisible(start, { hiddenModels: ["future/kimi-k3.1-pro"], enabledModels: [] })).toBe(false);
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

  it("leads with the account's default model", () => {
    // The agent resolves the default (a saved choice, else the platform's); the
    // picker borrows that answer so the row the account starts on is the first
    // one, without the client knowing any model id.
    const flashDefault = { ...FUTURE_FLASH, isDefault: true };
    expect(visibleModelOptions([FUTURE_PRO, flashDefault], NONE).map(model => `${model.provider}/${model.id}`)).toEqual([
      "future/deepseek-flash",
      "future/kimi-k3.1-pro",
    ]);
    // A default the catalogue forgot to recommend is still listed (and leads):
    // the account starts on it, so a picker that hid it would announce a model
    // nobody could pick.
    const oddDefault = { ...FUTURE_HIDDEN, isDefault: true };
    expect(visibleModelOptions([FUTURE_PRO, oddDefault], NONE).map(model => model.id)).toEqual(["qwen4-max", "kimi-k3.1-pro"]);
    // A default the user switched off cannot lead: it is not in the list at all.
    expect(visibleModelOptions([FUTURE_PRO, oddDefault], { hiddenModels: ["future/qwen4-max"], enabledModels: [] }).map(model => model.id))
      .toEqual(["kimi-k3.1-pro"]);
  });

  it("ranks default → recommended → plan → turned-on, then the reader's own models", () => {
    // The order a reader picks by: what I start on, what the product suggests,
    // what I paid for, what I turned on myself — and my own providers last,
    // where their count cannot push the curated rows out of sight.
    const turnedOn = model("old-flash", "future");
    const plan = model("future-free", "future");
    const recommended = model("kimi-k3.1-pro", "future", { recommended: true });
    const start = model("deepseek-flash", "future", { recommended: true, isDefault: true });
    const mine = model("house-model", "acme");
    const visibility = { hiddenModels: [], enabledModels: ["future/old-flash"], entitledModels: ["future-free"] };

    const ordered = visibleModelOptions([turnedOn, mine, plan, recommended, start], visibility);
    expect(ordered.map(model => model.id)).toEqual([
      "deepseek-flash",
      "kimi-k3.1-pro",
      "future-free",
      "old-flash",
      "house-model",
    ]);
    // Within one rank the catalogue order survives (the agent's input order).
    expect(ordered[1]).toBe(recommended);
  });
});

describe("default model", () => {
  it("takes the agent's effective default over the platform's declaration", () => {
    // The backend setting wins: the agent already folded a saved choice over the
    // platform's `default: true` when it computed `isDefault`.
    const kimiDefault = model("kimi-k3.1-pro", "future", { recommended: true, isDefault: true });
    const platformSays = model("deepseek-flash", "future", { recommended: true, recommendedDefault: true });
    expect(defaultModelOption([platformSays, kimiDefault])).toBe(kimiDefault);
  });

  it("falls back to the platform's flag, first recommended entry, then the first model", () => {
    const explicit = model("kimi-k3.1-pro", "future", { recommended: true, recommendedDefault: true });
    expect(defaultModelOption([FUTURE_FLASH, explicit])).toBe(explicit);
    expect(defaultModelOption([FUTURE_FLASH, FUTURE_PRO])).toBe(FUTURE_FLASH);
    expect(defaultModelOption([FUTURE_HIDDEN])).toBe(FUTURE_HIDDEN);
    expect(defaultModelOption([])).toBeUndefined();
  });

  it("seeds the initial selection from the default model, not a baked-in model id", () => {
    const kimiDefault = { ...FUTURE_PRO, isDefault: true };
    expect(resolveInitialModelId([FUTURE_FLASH, kimiDefault])).toBe("future/kimi-k3.1-pro");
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
