import type { Root } from "react-dom/client";
// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { MachineBadge } from "../../components/layout/MachineBadge";
import { WorkspaceBadge } from "../../components/layout/WorkspaceBadge";
import { installShortcuts } from "../../test/installShortcuts";
import { ThreadHeader } from "./ThreadHeader";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock("../../lib/windowDrag", () => ({ startWindowDrag: () => {} }));
vi.mock("../../components/layout/LeftPanelTitlebarToggle", () => ({
  LeftPanelTitlebarToggle: () => null,
}));

const revalidateUsage = vi.fn();
vi.mock("../../integrations/agent/agentStateCache", () => ({
  revalidateAgentState: (threadId: string) => revalidateUsage(threadId),
}));

const thread = {
  id: "t1",
  title: "Priced conversation",
  agentSessionId: "s1",
} as unknown as Parameters<typeof ThreadHeader>[0]["thread"];

const usage = {
  inputTokens: 1_000_000,
  outputTokens: 100_000,
  reasoningTokens: 1234,
  cacheReadTokens: 200_000,
  cacheWriteTokens: 50_000,
  costCny: 99,
  providerCredits: 7.1234,
  estimatedCostCny: 1.2345,
  estimatedCostUsd: 1.2345 / 7,
  openCodeCostUsd: 0.00732,
  costInputCny: 0.75,
  costOutputCny: 0.4,
  costCacheReadCny: 0.08,
  costCacheWriteCny: 0.0045,
};

let roots: Root[] = [];
afterEach(() => {
  const mounted = roots;
  roots = [];
  act(() => mounted.forEach(root => root.unmount()));
  document.body.innerHTML = "";
});

function render(element: Parameters<Root["render"]>[0]) {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  roots.push(root);
  act(() => root.render(element));
  return container;
}

it("opens the breakdown from an icon, and keeps the amount out of the header", async () => {
  revalidateUsage.mockClear();
  const container = render(
    <ThreadHeader
      leftPanelExpanded
      onToggleLeftPanel={() => {}}
      thread={thread}
      usage={usage}
    />,
  );
  const button = container.querySelector<HTMLButtonElement>("[data-testid=thread-usage]")!;
  // An icon, not the figure: the header is for the conversation.
  expect(button.textContent).toBe("");
  expect(button.getAttribute("aria-label")).toBe("Token usage, credits and estimates");
  expect(button.querySelector("svg")).not.toBeNull();
  expect(container.textContent).not.toContain("¥");

  await act(async () => button.click());

  // Opening the panel re-reads the session: a cached figure can be a run behind,
  // and the panel's whole job is to show what this conversation spent.
  expect(revalidateUsage).toHaveBeenCalledWith("t1");

  // The dialog names the conversation and splits the tokens by category, with
  // the non-cached input remainder billed as plain input.
  expect(document.body.textContent).toContain("Token usage, credits and estimates");
  expect(document.body.textContent).toContain("Priced conversation");
  const row = (label: string) =>
    document.querySelector(`[data-testid="usage-row-${label}"]`)?.textContent;
  expect(document.body.textContent).toContain("Provider credits used");
  expect(document.body.textContent).toContain("API-equivalent estimate");
  expect(document.querySelector("[data-testid=usage-usd]")!.textContent).toContain("$0.176357");
  expect(document.querySelector("[data-testid=usage-opencode]")!.textContent).toBe("$0.00732");
  expect(document.body.textContent).not.toContain("¥99");
  expect(document.querySelector("[data-testid=usage-credits]")!.textContent).toBe("7.1234");
  expect(row("Input")).toContain("750,000");
  expect(row("Input")).toContain("¥0.75");
  expect(row("Output")).toContain("100,000");
  expect(document.body.textContent).toContain("Cache hit 20.0%");
  expect(document.body.textContent).toContain("Output includes 1,234 reasoning tokens");
  expect(row("Output")).toContain("¥0.4");
  expect(row("Cache read")).toContain("¥0.08");
  expect(row("Cache write")).toContain("¥0.0045");
  expect(document.querySelector("[data-testid=usage-total]")!.textContent).toBe("¥1.2345");
});

it("omits the button without an agent session and reports missing usage honestly", async () => {
  const container = render(
    <ThreadHeader
      leftPanelExpanded
      onToggleLeftPanel={() => {}}
      thread={{ ...thread, agentSessionId: null } as typeof thread}
    />,
  );
  expect(container.querySelector("[data-testid=thread-usage]")).toBeNull();

  const withSession = render(
    <ThreadHeader
      leftPanelExpanded
      onToggleLeftPanel={() => {}}
      thread={thread}
    />,
  );
  expect(withSession.querySelector("[data-testid=thread-usage]")).not.toBeNull();
  await act(async () => withSession.querySelector<HTMLButtonElement>("[data-testid=thread-usage]")!.click());
  expect(document.body.textContent).toContain("No usage recorded for this conversation yet.");
});

it("closes the usage dialog without unmounting the header", async () => {
  // interaction: the dialog's own close path (`onClose` -> `setUsageOpen(false)`).
  // Without it the panel could only ever be opened, and the header's open state
  // would have no way back.
  const container = render(
    <ThreadHeader
      leftPanelExpanded
      onToggleLeftPanel={() => {}}
      thread={thread}
      usage={usage}
    />,
  );
  await act(async () => container.querySelector<HTMLButtonElement>("[data-testid=thread-usage]")!.click());
  expect(document.body.textContent).toContain("Token usage, credits and estimates");

  // Escape is the overlay's close gesture.
  await act(async () => {
    document.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "Escape" }));
  });

  expect(document.body.textContent).not.toContain("Token usage, credits and estimates");
  // The header itself is still there, and can open it again.
  expect(container.querySelector("[data-testid=thread-usage]")).not.toBeNull();
  await act(async () => container.querySelector<HTMLButtonElement>("[data-testid=thread-usage]")!.click());
  expect(document.body.textContent).toContain("Token usage, credits and estimates");
});

it("falls back to the default title and renders with no shell action", async () => {
  // boundary: `thread?.title ?? t("thread.defaultTitle")` (twice - the heading and the
  // usage dialog's own title) and the optional `action` slot. An untitled thread and
  // an absent action are both ordinary: a conversation created before it was named,
  // and a caller that passes no shell action. Neither may render an empty heading.
  const untitled = { ...thread, title: null } as unknown as typeof thread;
  const container = render(
    <ThreadHeader
      leftPanelExpanded
      onToggleLeftPanel={() => {}}
      thread={untitled}
      usage={usage}
    />,
  );

  // The heading falls back to the product's neutral name rather than nothing.
  expect(container.textContent).toContain("FutureOS");

  // Opening the dialog shows the same fallback in its title.
  await act(async () => container.querySelector<HTMLButtonElement>("[data-testid=thread-usage]")!.click());
  expect(document.body.textContent).toContain("FutureOS");
  expect(document.body.textContent).toContain("Token usage, credits and estimates");

  // The dialog is named after the conversation, and with no `action` prop the
  // trailing slot contributes no element at all.
  expect(container.querySelector("[data-action]")).toBeNull();

  // Supplying an action renders it in the trailing slot.
  const withAction = render(
    <ThreadHeader
      action={<span data-action="yes">Compact</span>}
      leftPanelExpanded
      onToggleLeftPanel={() => {}}
      thread={thread}
      usage={usage}
    />,
  );
  expect(withAction.querySelector("[data-action]")?.textContent).toBe("Compact");
});

const noSplit = { costInputCny: 0, costOutputCny: 0, costCacheReadCny: 0, costCacheWriteCny: 0 };

it.each([
  { fields: { providerCredits: 0, creditsPartial: true, estimatedCostCny: undefined }, credits: "Some requests only0", estimate: "—", output: "—" },
  { fields: { providerCredits: undefined, estimatedCostCny: 0 }, credits: undefined, estimate: "¥0", output: "¥0" },
  { fields: { providerCredits: 0.00001, estimatedCostCny: 0.42, estimatePartial: true, costOutputCny: 0.42 }, credits: "<0.0001", estimate: "Some requests only¥0.42", output: "¥0.42" },
  { fields: { providerCredits: undefined, estimatedCostCny: undefined }, credits: undefined, estimate: "—", output: "—" },
])("keeps credits ($credits) separate from the estimate ($estimate)", async ({ fields, credits, estimate, output }) => {
  const container = render(
    <ThreadHeader
      leftPanelExpanded
      onToggleLeftPanel={() => {}}
      thread={thread}
      usage={{ ...usage, ...noSplit, estimatedCostUsd: undefined, openCodeCostUsd: undefined, ...fields }}
    />,
  );
  await act(async () => container.querySelector<HTMLButtonElement>("[data-testid=thread-usage]")!.click());
  expect(document.querySelector(`[data-testid="usage-row-Output"] td:last-child`)!.textContent).toBe(output);
  expect(document.querySelector("[data-testid=usage-credits]")?.textContent).toBe(credits);
  expect(document.querySelector("[data-testid=usage-total]")!.textContent).toBe(estimate);
  expect(document.body.textContent).not.toContain("¥99");
});

/**
 * The header names the machine the conversation is on, when it is told to.
 *
 * A node rather than a value, like the header's other shell-owned slot: what a
 * machine *is* belongs to the shell (this header does not know what pairing is),
 * and where its badge goes — after the title it qualifies — belongs here.
 */
it("draws the shell's machine badge after the title, and nothing when it is absent", async () => {
  const bare = render(
    <ThreadHeader
      leftPanelExpanded
      onToggleLeftPanel={() => {}}
      thread={thread}
      usage={usage}
    />,
  );
  expect(bare.querySelector("[data-testid=thread-machine]")).toBeNull();

  const withMachine = render(
    <ThreadHeader
      leftPanelExpanded
      machine={<span data-testid="thread-machine">🖥 本机</span>}
      onToggleLeftPanel={() => {}}
      thread={thread}
      usage={usage}
    />,
  );
  const badge = withMachine.querySelector("[data-testid=thread-machine]")!;
  const title = [...withMachine.querySelectorAll("div")].find(node => node.textContent === "Priced conversation")!;
  // After the title, not before it: the badge qualifies the conversation rather
  // than labelling the header.
  expect(title.compareDocumentPosition(badge) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});

/**
 * The header names the workspace the conversation is in, when the shell has one
 * to name.
 *
 * The same shell-owned slot the machine badge sits in, and drawn after it, so a
 * reader goes conversation → machine → folder in both headers (this computer's
 * and a paired host's, which draws the same pair).
 */
it("draws the shell's workspace badge after the machine, and nothing when it is absent", async () => {
  const bare = render(
    <ThreadHeader
      leftPanelExpanded
      onToggleLeftPanel={() => {}}
      thread={thread}
      usage={usage}
    />,
  );
  expect(bare.querySelector("[data-testid=thread-workspace]")).toBeNull();

  const withBoth = render(
    <ThreadHeader
      leftPanelExpanded
      machine={<span data-testid="thread-machine">🖥 本机</span>}
      onToggleLeftPanel={() => {}}
      thread={thread}
      usage={usage}
      workspace={<WorkspaceBadge name="future-os" />}
    />,
  );
  const machine = withBoth.querySelector("[data-testid=thread-machine]")!;
  const workspace = withBoth.querySelector("[data-testid=thread-workspace]")!;
  // The badge the shell hands in is the one a remote conversation draws too, so
  // it names the workspace and carries it as the tooltip here as well.
  expect(workspace.textContent).toBe("future-os");
  expect(workspace.getAttribute("title")).toBe("future-os");
  // Machine first, workspace second: the workspace is the narrower fact, and the
  // two headers must agree on the order or the same conversation reads
  // differently on the machine it is on and on the one watching it.
  expect(machine.compareDocumentPosition(workspace) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});

it("protects the title from the qualifier badges at narrow widths", async () => {
  // Layout regression guard (I-02): at 390/430 px the badges used to keep
  // their full width and squeeze the title to 0 px (and paint over the header
  // buttons). The title holds a minimum width below `lg`, and both badges can
  // shrink (truncate) on >= sm and hide below `sm`.
  const container = render(
    <ThreadHeader
      leftPanelExpanded
      machine={<MachineBadge glyph={<span />} label="This computer" />}
      onToggleLeftPanel={() => {}}
      thread={thread}
      usage={usage}
      workspace={<WorkspaceBadge name="Dopamine and Decisions" />}
    />,
  );
  const title = [...container.querySelectorAll("div")].find(node => node.textContent === "Priced conversation")!;
  expect(title.className).toContain("truncate");
  expect(title.className).toContain("sm:min-w-24");
  expect(title.className).toContain("lg:min-w-0");

  const machine = container.querySelector("[data-testid=thread-machine]")!;
  const workspace = container.querySelector("[data-testid=thread-workspace]")!;
  for (const badge of [machine, workspace]) {
    expect(badge.className).toContain("hidden");
    expect(badge.className).toContain("sm:inline-flex");
    expect(badge.className).toContain("shrink");
    expect(badge.className).not.toContain("shrink-0");
    expect(badge.lastElementChild!.className).toContain("truncate");
  }
});

it("opens the same account book from the keyboard", async () => {
  revalidateUsage.mockClear();
  const uninstall = installShortcuts();
  try {
    render(
      <ThreadHeader
        leftPanelExpanded
        onToggleLeftPanel={() => {}}
        thread={thread}
        usage={usage}
      />,
    );
    act(() => window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, altKey: true, code: "KeyU", ctrlKey: true, key: "u" })));
    // The key is the button's own path, not a second one: it re-reads the session
    // and then shows the same dialog.
    expect(revalidateUsage).toHaveBeenCalledWith("t1");
    await act(async () => {});
    expect(document.body.textContent).toContain("Token usage, credits and estimates");
  }
  finally {
    uninstall();
  }
});

it("leaves the usage key unclaimed on a conversation with no agent session", () => {
  const uninstall = installShortcuts();
  try {
    render(
      <ThreadHeader
        leftPanelExpanded
        onToggleLeftPanel={() => {}}
        thread={{ ...thread, agentSessionId: null } as typeof thread}
      />,
    );
    const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, altKey: true, code: "KeyU", ctrlKey: true, key: "u" });
    act(() => window.dispatchEvent(event));
    // Nothing to account for: the press stays free and no empty dialog appears.
    expect(event.defaultPrevented).toBe(false);
    expect(document.body.textContent).not.toContain("Token usage, credits and estimates");
  }
  finally {
    uninstall();
  }
});
