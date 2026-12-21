// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { actionNeedsConfirmation } from "./appActionConfirm";
import { AppActionConfirmDialog } from "./AppActionConfirmDialog";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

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

describe("app action confirmation", () => {
  it("only confirms methods that can change state", () => {
    expect(actionNeedsConfirmation({ method: "GET" })).toBe(false);
    expect(actionNeedsConfirmation({ method: "head" })).toBe(false);
    expect(actionNeedsConfirmation({ method: "POST" })).toBe(true);
    expect(actionNeedsConfirmation({ method: "DELETE" })).toBe(true);
  });

  it("runs the pending action once after confirmation", () => {
    const run = vi.fn();
    const onClose = vi.fn();
    act(() => root.render(
      <AppActionConfirmDialog
        onClose={onClose}
        pending={{
          app: "ledger",
          appTitle: "Ledger",
          action: {
            id: "add",
            title: "Add entry",
            method: "POST",
            path: "/api/entries",
            description: "Adds one entry",
          },
          run,
        }}
      />,
    ));
    expect(container.textContent).toContain("Add entry");
    expect(container.textContent).toContain("Ledger · POST /api/entries");
    act(() => container.querySelector<HTMLButtonElement>("[data-testid='app-action-confirm']")!.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(run).toHaveBeenCalledTimes(1);
  });
});
