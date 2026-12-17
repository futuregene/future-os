// @vitest-environment jsdom
import type { FutureBalanceStatus, FutureSessionStatus } from "../../components/layout/hooks/useFutureAccount";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { onFutureEvent } from "../../lib/futureEvents";
import { AccountPage } from "./AccountPage";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const mocks = vi.hoisted(() => ({
  clearTokenPlanCache: vi.fn(),
  getFutureEnvironment: vi.fn(),
  getFutureTokenPlan: vi.fn(),
  logoutFutureProvider: vi.fn(),
  openExternalUrl: vi.fn(),
  peekFutureTokenPlan: vi.fn(),
}));

vi.mock("../../integrations/agent/providers", () => ({
  clearFutureTokenPlanCache: mocks.clearTokenPlanCache,
  getFutureEnvironment: mocks.getFutureEnvironment,
  getFutureTokenPlan: mocks.getFutureTokenPlan,
  logoutFutureProvider: mocks.logoutFutureProvider,
  peekFutureTokenPlan: mocks.peekFutureTokenPlan,
}));
vi.mock("../../integrations/storage/files", () => ({ openExternalUrl: mocks.openExternalUrl }));

const PRODUCTION = { environment: "production", platformUrl: "https://platform.example.com" };

/**
 * An account that never subscribed: the platform answers with an inactive,
 * empty snapshot rather than an error.
 */
const NO_SUBSCRIPTION = {
  active: false,
  grantedCredits: 0,
  usedCredits: 0,
  remainingCredits: 0,
  eligibleModels: [],
};

const ACTIVE_PLAN = {
  active: true,
  planCode: "plus",
  name: "Plus",
  status: "active",
  startsAt: "2026-11-01T00:00:00Z",
  endsAt: "2026-12-25T15:59:00Z",
  windowStart: "2026-11-26T00:00:00Z",
  windowEnd: "2026-11-26T04:00:00Z",
  windowResetsAt: "2026-11-26T04:00:00Z",
  grantedCredits: 5,
  usedCredits: 1.5,
  remainingCredits: 3.5,
  eligibleModels: ["deepseek-v3"],
};

const roots: { root: ReturnType<typeof createRoot>; container: HTMLElement }[] = [];

beforeEach(() => {
  mocks.clearTokenPlanCache.mockReset();
  mocks.getFutureEnvironment.mockReset();
  mocks.getFutureEnvironment.mockResolvedValue(PRODUCTION);
  mocks.logoutFutureProvider.mockReset();
  mocks.logoutFutureProvider.mockResolvedValue({ builtin: [], custom: [] });
  mocks.openExternalUrl.mockReset();
  mocks.openExternalUrl.mockResolvedValue(undefined);
  mocks.peekFutureTokenPlan.mockReset();
  mocks.peekFutureTokenPlan.mockReturnValue(null);
  mocks.getFutureTokenPlan.mockReset();
  mocks.getFutureTokenPlan.mockResolvedValue(NO_SUBSCRIPTION);
});

afterEach(() => {
  for (const { root, container } of roots.splice(0)) {
    act(() => root.unmount());
    container.remove();
  }
});

interface PageOverrides {
  balance?: number | null;
  balanceStatus?: FutureBalanceStatus;
  communityEdition?: boolean;
  email?: string | null;
  onRefreshAuth?: () => void;
  onRefreshBalance?: () => void;
  sessionStatus?: FutureSessionStatus;
}

async function renderPage(overrides: PageOverrides = {}) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push({ container, root });
  await act(async () => {
    root.render(
      <AccountPage
        balance={overrides.balance ?? null}
        balanceStatus={overrides.balanceStatus ?? "available"}
        communityEdition={overrides.communityEdition ?? false}
        email={overrides.email === undefined ? "user@example.com" : overrides.email}
        sessionStatus={overrides.sessionStatus ?? "authenticated"}
        onRefreshAuth={overrides.onRefreshAuth ?? (() => {})}
        onRefreshBalance={overrides.onRefreshBalance ?? (() => {})}
      />,
    );
  });
  return container;
}

function button(container: HTMLElement, text: string) {
  return [...container.querySelectorAll("button")].find(item => item.textContent === text) as HTMLButtonElement | undefined;
}

function alertText(container: HTMLElement) {
  return container.querySelector("[role=alert]")?.textContent ?? null;
}

/** The description sub-text of the first settings row (the account row). */
function accountDescription(container: HTMLElement) {
  const row = container.querySelector("[class*='py-3.5']")!;
  return row.querySelector("[class*='mt-0.5']")?.textContent ?? null;
}

describe("accountPage session labels", () => {
  it.each([
    ["checking", null, "Checking sign-in…"],
    ["checking", "user@example.com", "user@example.com · Checking sign-in…"],
    ["invalid", "user@example.com", "Sign-in expired"],
    ["signed_out", "user@example.com", "Not signed in"],
    ["unavailable", null, "Account temporarily unavailable"],
    ["unavailable", "user@example.com", "user@example.com · Account temporarily unavailable"],
    ["authenticated", "user@example.com", "user@example.com"],
    // No email yet: the row renders no description at all rather than flashing a
    // generic "Signed in" label (the row collapses to its title).
    ["authenticated", null, null],
  ] as const)("describes a %s session with email %j", async (sessionStatus, email, expected) => {
    const container = await renderPage({ sessionStatus, email });

    expect(accountDescription(container)).toBe(expected);
  });

  it("offers no account action while the session is still being checked", async () => {
    const container = await renderPage({ sessionStatus: "checking" });

    expect(container.querySelectorAll("button")).toHaveLength(0);
  });

  it("asks for a fresh sign-in on an expired session", async () => {
    const events: unknown[] = [];
    const off = onFutureEvent("show-onboarding", () => events.push("onboarding"));
    try {
      const container = await renderPage({ sessionStatus: "invalid" });

      expect(button(container, "Sign in again")).toBeTruthy();
      act(() => button(container, "Sign in again")!.click());
      expect(events).toEqual(["onboarding"]);
    }
    finally {
      off();
    }
  });

  it("offers a plain sign-in when signed out", async () => {
    const container = await renderPage({ sessionStatus: "signed_out" });

    expect(button(container, "Sign in")).toBeTruthy();
    expect(button(container, "Sign out")).toBeUndefined();
  });
});

describe("accountPage authenticated actions", () => {
  it("opens the platform account page in the system browser", async () => {
    const container = await renderPage();

    await act(async () => {
      button(container, "View account info")!.click();
    });

    expect(mocks.openExternalUrl).toHaveBeenCalledExactlyOnceWith("https://platform.example.com/platform/");
  });

  it("opens the recharge page from the balance row", async () => {
    const container = await renderPage({ balance: 42.75 });

    expect(container.textContent).toContain("42 credits");

    await act(async () => {
      button(container, "Recharge")!.click();
    });

    expect(mocks.openExternalUrl).toHaveBeenCalledExactlyOnceWith("https://platform.example.com/platform/#recharge");
  });

  it("signs out through the confirmation row", async () => {
    const container = await renderPage();

    act(() => button(container, "Sign out")!.click());
    expect(container.textContent).toContain("Sign out?");

    act(() => button(container, "Cancel")!.click());
    expect(mocks.logoutFutureProvider).not.toHaveBeenCalled();
    expect(container.textContent).not.toContain("Sign out?");

    act(() => button(container, "Sign out")!.click());
    await act(async () => {
      button(container, "Sign out")!.click();
    });

    expect(mocks.logoutFutureProvider).toHaveBeenCalledTimes(1);
    expect(container.textContent).not.toContain("Sign out?");
    expect(alertText(container)).toBeNull();
  });

  it("reports a failed sign-out and keeps the confirmation row", async () => {
    mocks.logoutFutureProvider.mockRejectedValue(new Error("platform unreachable"));
    const container = await renderPage();

    act(() => button(container, "Sign out")!.click());
    await act(async () => {
      button(container, "Sign out")!.click();
    });

    expect(alertText(container)).toBe("platform unreachable");
    expect(container.textContent).toContain("Sign out?");
  });

  it("stringifies a non-Error sign-out failure", async () => {
    mocks.logoutFutureProvider.mockRejectedValue("ipc gone");
    const container = await renderPage();

    act(() => button(container, "Sign out")!.click());
    await act(async () => {
      button(container, "Sign out")!.click();
    });

    expect(alertText(container)).toBe("ipc gone");
  });
});

describe("accountPage unavailable session", () => {
  it("cancels the confirmation in the unavailable branch", async () => {
    const container = await renderPage({ sessionStatus: "unavailable" });

    act(() => button(container, "Sign out")!.click());
    expect(container.textContent).toContain("Sign out?");

    act(() => button(container, "Cancel")!.click());

    expect(container.textContent).not.toContain("Sign out?");
    expect(button(container, "Retry")).toBeTruthy();
    expect(mocks.logoutFutureProvider).not.toHaveBeenCalled();
  });

  it("offers a retry and a confirmed sign-out", async () => {
    const onRefreshAuth = vi.fn();
    const container = await renderPage({ sessionStatus: "unavailable", onRefreshAuth });

    expect(button(container, "View account info")).toBeUndefined();
    act(() => button(container, "Retry")!.click());
    expect(onRefreshAuth).toHaveBeenCalledTimes(1);

    act(() => button(container, "Sign out")!.click());
    expect(container.textContent).toContain("Sign out?");
    await act(async () => {
      button(container, "Sign out")!.click();
    });
    expect(mocks.logoutFutureProvider).toHaveBeenCalledTimes(1);
  });
});

describe("accountPage balance states", () => {
  it.each([
    ["loading", null, "Refreshing…"],
    ["unavailable", null, "Balance temporarily unavailable"],
    ["available", null, "Balance not loaded yet"],
    ["available", 0, "0 credits · used up"],
    ["available", 7.9, "7 credits"],
    ["idle", 3, "3 credits"],
  ] as const)("shows %s / %j as %j", async (balanceStatus, balance, expected) => {
    const container = await renderPage({ balanceStatus, balance });

    expect(container.textContent).toContain(expected);
  });

  it("explains what a zero balance stops instead of leaving the number bare", async () => {
    const container = await renderPage({ balance: 0 });

    expect(container.textContent).toContain("0 credits · used up");
    expect(container.textContent).toContain("runs can't start until you top up");
    // The top-up action stays: it is the answer to the sentence above it.
    expect(button(container, "Recharge")).toBeTruthy();
  });

  it("says what credits pay for while the balance row is shown", async () => {
    const container = await renderPage({ balance: 42 });

    expect(container.textContent).toContain("Credits pay for model calls on the platform.");
  });

  it("does not explain credits to a signed-out reader", async () => {
    const container = await renderPage({ sessionStatus: "signed_out" });

    expect(container.textContent).not.toContain("Credits pay for model calls");
  });

  it("explains why the community edition shows no balance at all", async () => {
    const container = await renderPage({ communityEdition: true, balance: 100 });

    expect(container.textContent).toContain("community edition runs with your own models");
  });

  it("retries the balance instead of recharging while it is unavailable", async () => {
    const onRefreshBalance = vi.fn();
    const container = await renderPage({ balanceStatus: "unavailable", onRefreshBalance });

    await act(async () => {
      button(container, "Retry")!.click();
    });

    expect(onRefreshBalance).toHaveBeenCalled();
    expect(mocks.openExternalUrl).not.toHaveBeenCalled();
  });

  it("disables the recharge button until the platform URL is known", async () => {
    let resolveEnv!: (value: unknown) => void;
    mocks.getFutureEnvironment.mockReturnValue(new Promise((resolve) => {
      resolveEnv = resolve;
    }));
    const container = await renderPage({ balance: 5 });

    expect(button(container, "Recharge")!.disabled).toBe(true);
    expect(button(container, "View account info")!.disabled).toBe(true);

    await act(async () => {
      resolveEnv(PRODUCTION);
    });
    expect(button(container, "Recharge")!.disabled).toBe(false);
  });

  it("does nothing when the environment lookup failed (no platform URL)", async () => {
    mocks.getFutureEnvironment.mockRejectedValue(new Error("agent offline"));
    const container = await renderPage({ balance: 5 });

    // The failed lookup is silent on this page; the balance is still shown and
    // both platform-dependent actions stay disabled.
    expect(container.textContent).toContain("5 credits");
    expect(button(container, "Recharge")!.disabled).toBe(true);
    expect(button(container, "View account info")!.disabled).toBe(true);

    // Fault injection: drop React's disabled gate so the handlers themselves run
    // and must refuse to open a URL built from an undefined platform root.
    const recharge = button(container, "Recharge")!;
    const viewInfo = button(container, "View account info")!;
    recharge.removeAttribute("disabled");
    viewInfo.removeAttribute("disabled");
    await act(async () => {
      recharge.click();
      viewInfo.click();
    });

    expect(mocks.openExternalUrl).not.toHaveBeenCalled();
  });

  it("keeps retry enabled when the platform URL is unknown but the balance is unavailable", async () => {
    mocks.getFutureEnvironment.mockRejectedValue(new Error("agent offline"));
    const onRefreshBalance = vi.fn();
    const container = await renderPage({ balanceStatus: "unavailable", onRefreshBalance });

    expect(button(container, "Retry")!.disabled).toBe(false);
    await act(async () => {
      button(container, "Retry")!.click();
    });
    expect(onRefreshBalance).toHaveBeenCalled();
  });
});

describe("accountPage refresh and community edition", () => {
  it("leaves the account button enabled but opens nothing for an empty platform URL", async () => {
    // The account row is gated on `environment.data` being present, so a
    // resolved-but-empty platform root reaches the row; the handler then has no
    // address to open, and the assertion that matters is that nothing is opened
    // behind the reader's back.
    mocks.getFutureEnvironment.mockResolvedValue({ environment: "custom", platformUrl: "" });
    const container = await renderPage({ balance: 5 });

    expect(button(container, "View account info")!.disabled).toBe(false);
    await act(async () => {
      button(container, "View account info")!.click();
    });

    expect(mocks.openExternalUrl).not.toHaveBeenCalled();
  });

  it("refreshes the balance once for an authenticated session", async () => {
    const onRefreshBalance = vi.fn();
    await renderPage({ onRefreshBalance });

    expect(onRefreshBalance).toHaveBeenCalledTimes(1);
  });

  it("also refreshes for an unavailable session (the cached balance may be stale)", async () => {
    const onRefreshBalance = vi.fn();
    await renderPage({ sessionStatus: "unavailable", onRefreshBalance });

    expect(onRefreshBalance).toHaveBeenCalledTimes(1);
  });

  it("does not refresh while signed out", async () => {
    const onRefreshBalance = vi.fn();
    await renderPage({ sessionStatus: "signed_out", onRefreshBalance });

    expect(onRefreshBalance).not.toHaveBeenCalled();
  });

  it("hides the balance and skips the refresh in the community edition", async () => {
    const onRefreshBalance = vi.fn();
    const container = await renderPage({ communityEdition: true, balance: 100, onRefreshBalance });

    expect(container.textContent).not.toContain("Balance");
    expect(button(container, "Recharge")).toBeUndefined();
    expect(onRefreshBalance).not.toHaveBeenCalled();
    // The account actions themselves are still offered.
    expect(button(container, "View account info")).toBeTruthy();
  });
});

describe("accountPage subscription", () => {
  it("shows the plan, its end date and the current window's usage", async () => {
    mocks.getFutureTokenPlan.mockResolvedValue(ACTIVE_PLAN);
    const container = await renderPage({ balance: 12 });

    expect(container.textContent).toContain("Subscription");
    expect(container.textContent).toContain("Plus · Active");
    expect(container.textContent).toContain("Ends");
    expect(container.textContent).toContain("1.5 of 5 credits used");
    expect(container.textContent).toContain("3.5 credits left");
    const bar = container.querySelector("[role=progressbar]")!;
    expect(bar.getAttribute("aria-valuenow")).toBe("30");
    expect(button(container, "Subscription details")).toBeTruthy();
  });

  it("opens the console's 我的订阅 view while subscribed", async () => {
    mocks.getFutureTokenPlan.mockResolvedValue(ACTIVE_PLAN);
    const container = await renderPage({ balance: 12 });

    await act(async () => {
      button(container, "Subscription details")!.click();
    });

    // Managing a live plan is the console view that shows its quota window;
    // buying is the public plans page, which the no-subscription row opens.
    expect(mocks.openExternalUrl).toHaveBeenCalledExactlyOnceWith("https://platform.example.com/platform/#plan");
  });

  it("sends a visitor without a subscription to the site's subscription page", async () => {
    const container = await renderPage({ balance: 12 });

    expect(container.textContent).toContain("No subscription yet");
    expect(container.textContent).toContain("grants quota per window");

    await act(async () => {
      button(container, "Subscribe now")!.click();
    });

    expect(mocks.openExternalUrl).toHaveBeenCalledExactlyOnceWith("https://platform.example.com/plans");
  });

  it("retries a failed subscription read instead of pretending there is none", async () => {
    mocks.getFutureTokenPlan.mockRejectedValue(new Error("platform unreachable"));
    const container = await renderPage({ balance: 12 });

    expect(container.textContent).toContain("Subscription temporarily unavailable");
    const calls = mocks.getFutureTokenPlan.mock.calls.length;

    await act(async () => {
      button(container, "Retry")!.click();
    });

    expect(mocks.getFutureTokenPlan.mock.calls.length).toBe(calls + 1);
  });

  it("shows a loading row until the subscription answers", async () => {
    mocks.getFutureTokenPlan.mockReturnValue(new Promise(() => {}));
    const container = await renderPage({ balance: 12 });

    expect(container.textContent).toContain("Loading subscription…");
    expect(container.querySelector("[role=progressbar]")).toBeNull();
  });

  it("marks an expired subscription and explains why no window is shown", async () => {
    mocks.getFutureTokenPlan.mockResolvedValue({
      ...ACTIVE_PLAN,
      active: false,
      status: "expired",
      usedCredits: 5,
      remainingCredits: 0,
    });
    const container = await renderPage({ balance: 12 });

    expect(container.textContent).toContain("Plus · Expired");
    expect(container.textContent).toContain("renewing grants the current window again");
    expect(container.querySelector("[role=progressbar]")).toBeNull();
  });

  it("styles a window overrun as full and says so", async () => {
    mocks.getFutureTokenPlan.mockResolvedValue({
      ...ACTIVE_PLAN,
      usedCredits: 7,
      remainingCredits: 0,
    });
    const container = await renderPage({ balance: 12 });

    expect(container.textContent).toContain("7 of 5 credits used");
    expect(container.textContent).toContain("over this window's quota");
    expect(container.querySelector("[role=progressbar]")!.getAttribute("aria-valuenow")).toBe("100");
  });

  it("hides the subscription in the community edition and does not fetch it", async () => {
    const container = await renderPage({ communityEdition: true, balance: 12 });

    expect(container.textContent).not.toContain("Subscription");
    expect(mocks.getFutureTokenPlan).not.toHaveBeenCalled();
  });

  it("hides the subscription while signed out and does not fetch it", async () => {
    const container = await renderPage({ sessionStatus: "signed_out" });

    expect(container.textContent).not.toContain("Subscription");
    expect(mocks.getFutureTokenPlan).not.toHaveBeenCalled();
  });
});

describe("accountPage subscription links", () => {
  it("opens the console's plan view, and reports it when the browser refuses", async () => {
    mocks.getFutureTokenPlan.mockResolvedValue(ACTIVE_PLAN);
    mocks.openExternalUrl.mockRejectedValueOnce(new Error("no browser"));
    const container = await renderPage();

    await act(async () => {
      button(container, "Subscription details")!.click();
    });
    expect(mocks.openExternalUrl).toHaveBeenCalledExactlyOnceWith("https://platform.example.com/platform/#plan");
    // A refused open is the reader's only feedback: the row would otherwise look
    // like the click did nothing.
    expect(alertText(container)).toContain("no browser");
  });

  it("opens the public plans page, and reports it when the browser refuses", async () => {
    mocks.openExternalUrl.mockRejectedValueOnce(new Error("no browser"));
    const container = await renderPage();

    await act(async () => {
      button(container, "Subscribe now")!.click();
    });
    expect(mocks.openExternalUrl).toHaveBeenCalledExactlyOnceWith("https://platform.example.com/plans");
    expect(alertText(container)).toContain("no browser");
  });

  it("refuses to build either URL from an unknown platform root", async () => {
    mocks.getFutureEnvironment.mockRejectedValue(new Error("agent offline"));
    mocks.getFutureTokenPlan.mockResolvedValue(ACTIVE_PLAN);
    const container = await renderPage();

    const details = button(container, "Subscription details")!;
    details.removeAttribute("disabled");
    await act(async () => {
      details.click();
    });
    expect(mocks.openExternalUrl).not.toHaveBeenCalled();
  });

  it("says a plan window was never recorded instead of inventing one", async () => {
    // An active plan the platform has not opened a window for: there is no start
    // or end to print, and the row says so rather than showing an empty range.
    mocks.getFutureTokenPlan.mockResolvedValue({ ...ACTIVE_PLAN, windowEnd: undefined, windowResetsAt: undefined });
    const container = await renderPage();
    expect(container.textContent).toContain("No quota window recorded yet.");
  });
});
