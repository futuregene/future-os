// @vitest-environment jsdom
import type { AgentMessage } from "@future-os/thread-projection";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { MessageBlock } from "./MessageBlock";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

function autoRoundMessage(round: number): AgentMessage {
  return {
    id: `m_auto_${round}`,
    role: "user",
    authorKey: "author.you",
    content: "<persistent_round>\nPersistent Mode is active",
    createdAt: new Date().toISOString(),
    status: "complete",
    persistentAutoRound: round,
  };
}

it("draws an automatic Persistent Mode round as a divider, not a user bubble", async () => {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  await act(async () =>
    root.render(
      <MessageBlock message={autoRoundMessage(2)} hovered={false} onHover={vi.fn()} onLeave={vi.fn()} />,
    ));
  try {
    const divider = container.querySelector("[role=\"status\"]");
    expect(divider?.textContent).toBe("Auto-continued · round 2");
    expect(container.textContent).not.toContain("<persistent_round>");
    expect(container.textContent).not.toContain("You");
    await act(async () => {
      await i18n.changeLanguage("zh");
    });
    expect(divider?.textContent).toBe("自动继续 · 第 2 轮");
  }
  finally {
    act(() => root.unmount());
    container.remove();
    await i18n.changeLanguage("en");
  }
});
