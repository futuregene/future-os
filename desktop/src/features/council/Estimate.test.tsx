// @vitest-environment jsdom
import type { CouncilQuestion, CouncilSnapshot } from "@future-os/remote-protocol";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import i18n from "../../i18n";
import { Estimate } from "./Estimate";

let node: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let data: CouncilSnapshot;
beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  await i18n.changeLanguage("en");
  node = document.createElement("div");
  document.body.append(node);
  root = createRoot(node);
  data = exampleCouncil("studio", true);
});
afterEach(() => {
  act(() => root.unmount());
  node.remove();
  vi.unstubAllGlobals();
});
const button = (text: string) => [...node.querySelectorAll("button")].find(b => b.textContent?.trim() === text)!;
const click = (text: string) => act(async () => button(text).click());
it("keeps an all-zero comparison legible without suggesting a winner", async () => {
  const question = data.sessions[0]!.question!;
  for (const row of question.brief!.series)
    Object.assign(row, { fixed: 0, each: 0, totals: [0, 0, 0] });
  await i18n.changeLanguage("zh");
  act(() => root.render(<Estimate question={question} />));
  expect(node.textContent).toContain("并列最低: Mountain mist / Dusk · 0 CNY");
  expect(node.querySelector<HTMLElement>(".cc-track span")!.style.width).toBe("0%");
  expect(node.textContent).not.toContain("比次低方案少");
});

it("compares each total with the minimum, preserves ties, exposes the author’s source and ignores malformed totals", async () => {
  const question: CouncilQuestion = data.sessions[0]!.question!;
  question.options.push({ id: "c", label: "Third" });
  question.brief!.series.push({ id: "c", fixed: 20, each: 6, totals: [620, 1820, 3620] });
  const show = () => act(() => root.render(<Estimate question={question} />));
  show();
  const summary = () => node.querySelector("[role=status]")!.textContent;
  expect(summary()).toContain("Copies 100 · Tied for lowest: Mountain mist / Third · 620 CNY");
  expect(node.textContent).toContain("280 CNY above lowest");
  expect(node.textContent).toContain(question.brief!.source);
  expect(node.textContent).toContain("not independently verified");
  await click("600");
  show();
  expect(button("600").getAttribute("aria-pressed")).toBe("true");
  expect(summary()).toContain("Copies 600 · Lowest estimate: Dusk · 720 CNY less");
  expect(node.textContent).toContain("1,220 CNY above lowest");
  expect(node.textContent).toContain("600 + 600 × 3 CNY");
  question.brief!.series[0]!.totals[0] = 0;
  show();
  expect(node.childElementCount).toBe(0);
});
