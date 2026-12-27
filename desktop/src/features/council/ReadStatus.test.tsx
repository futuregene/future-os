// @vitest-environment jsdom
import type { CouncilSnapshot } from "@future-os/remote-protocol";
import type { Council } from "./useCouncil";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import i18n from "../../i18n";
import en from "../../i18n/locales/en/council.json";
import zh from "../../i18n/locales/zh/council.json";
import { Status } from "./Shared";

async function status(fields: Partial<CouncilSnapshot>, lang = "en") {
  await i18n.changeLanguage(lang);
  const snapshot = { ...exampleCouncil("studio", true), partial: true, moreHistory: true, ...fields };
  const council = { snapshot, peer: { agentAvailable: true }, host: "Studio" } as Council;
  const node = document.createElement("div");
  node.innerHTML = renderToStaticMarkup(<Status council={council} />);
  return node.querySelector("[role=status]")!;
}

it("does not warn or claim full sync for a successfully read first or last page", async () => {
  for (const historyPage of [0, 1]) {
    const notice = await status({ readIncomplete: false, historyPage, moreHistory: !historyPage });
    expect(notice.textContent).toBe("");
  }
});

it("keeps a failed read visible even when older pages are available", async () => {
  const notice = await status({ readIncomplete: true, sessions: [] });
  expect(notice.querySelector(".cc-warn")?.textContent).toBe(en.partial);
  expect(notice.textContent).not.toContain("Synced");
});

it("uses a neutral caveat for ambiguous older hosts but still warns for unknown sessions", async () => {
  for (const historyPage of [0, 1]) {
    const legacy = await status({ historyPage, moreHistory: !historyPage }, "zh");
    expect(legacy.querySelector(".cc-warn")).toBeNull();
    expect(legacy.textContent).toBe(zh.partialHistory);
  }
  const session = exampleCouncil("older", true).sessions[0]!;
  const uncertain = await status({ sessions: [{ ...session, status: "unknown" }] });
  expect(uncertain.querySelector(".cc-warn")?.textContent).toBe(en.partial);
});
