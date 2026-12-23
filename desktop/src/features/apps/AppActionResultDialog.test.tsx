// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { formatActionResultBody } from "./appActionResult";
import { AppActionResultDialog } from "./AppActionResultDialog";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const result = {
  app: "token-usage",
  action: { id: "summary", title: "Read today's usage", method: "GET", path: "/api/summary" },
  status: 200,
  ok: true,
  body: "{\"tokens\":128}",
};

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

async function renderDialog(onClose: () => void, value: typeof result | null = result) {
  await act(async () => {
    root.render(<AppActionResultDialog onClose={onClose} result={value} />);
    await Promise.resolve();
  });
}

describe("appActionResultDialog", () => {
  it("pretty-prints JSON responses and falls back to raw text", () => {
    expect(formatActionResultBody("{\"tokens\":128}")).toBe("{\n  \"tokens\": 128\n}");
    expect(formatActionResultBody("plain text")).toBe("plain text");
    expect(formatActionResultBody("  ")).toBe("");
  });

  it("shows the action result and closes on the footer button", async () => {
    const onClose = vi.fn();
    await renderDialog(onClose);
    expect(container.textContent).toContain("Read today's usage");
    expect(container.textContent).toContain("token-usage · HTTP 200");
    expect(container.querySelector("[data-testid='app-action-result-body']")?.textContent).toContain("\"tokens\": 128");
    const close = [...container.querySelectorAll("button")].find(button => button.textContent === "Close");
    await act(async () => {
      close!.click();
      await Promise.resolve();
    });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows an empty marker when the route returned no body", async () => {
    await renderDialog(() => {}, { ...result, status: 204, body: "" });
    expect(container.querySelector("[data-testid='app-action-result-body']")?.textContent).toBe("(empty response)");
  });
});
