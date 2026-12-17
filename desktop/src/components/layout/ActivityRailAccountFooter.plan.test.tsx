// @vitest-environment jsdom
import type { ReactElement } from "react";
import type { FutureTokenPlan } from "../../integrations/agent/providers";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { ActivityRailAccountFooter } from "./ActivityRailAccountFooter";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const cleanups: Array<() => void> = [];
afterEach(() => cleanups.splice(0).forEach(cleanup => cleanup()));

function mount(node: ReactElement) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => root.render(node));
  cleanups.push(() => {
    act(() => root.unmount());
    container.remove();
  });
  return container;
}

const plan: FutureTokenPlan = {
  active: true,
  planCode: "pro",
  name: "Pro",
  status: "active",
  grantedCredits: 1000,
  usedCredits: 10,
  remainingCredits: 990,
  eligibleModels: [],
};

function footer(overrides: { plan?: FutureTokenPlan | null; onOpenSubscription?: () => void } = {}) {
  return mount(
    <ActivityRailAccountFooter
      active="chat"
      balance={990}
      expanded
      onChange={() => {}}
      onOpenSubscription={overrides.onOpenSubscription}
      subscription={overrides.plan === undefined ? plan : overrides.plan}
      userEmail="reader@example.com"
    />,
  );
}

/**
 * The rail's account menu is where a paid plan is managed, and a lapsed plan is
 * deliberately not a row here: renewing belongs to the account page's own row.
 */
describe("rail account menu plan row", () => {
  it("opens the subscription page from the plan row and closes the menu", () => {
    const onOpenSubscription = vi.fn();
    const container = footer({ onOpenSubscription });
    const trigger = container.querySelector<HTMLButtonElement>("button[aria-haspopup=menu]")!;
    act(() => trigger.click());

    const rowLabel = i18n.t("layout:userMenu.plan", { name: "Pro" });
    const row = [...container.querySelectorAll("button")]
      .find(button => button.textContent?.includes(rowLabel));
    expect(row, "the active plan is a row in the menu").toBeTruthy();
    act(() => row!.click());

    expect(onOpenSubscription).toHaveBeenCalledTimes(1);
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
  });

  it("leaves a lapsed plan out of the menu", () => {
    const container = footer({ plan: { ...plan, active: false } });
    const trigger = container.querySelector<HTMLButtonElement>("button[aria-haspopup=menu]")!;
    act(() => trigger.click());
    const rowLabel = i18n.t("layout:userMenu.plan", { name: "Pro" });
    expect([...container.querySelectorAll("button")]
      .some(button => button.textContent?.includes(rowLabel))).toBe(false);
  });
});
