import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { Badge } from "./Badge";
import { Button } from "./Button";
import { IconButton } from "./IconButton";
import { MenuPanel } from "./MenuPanel";
import { Overlay } from "./Overlay";
import { SelectMenuItem } from "./SelectMenu";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

describe("badge", () => {
  it("renders each tone with its styling and children", () => {
    const html = renderToStaticMarkup(
      createElement(Badge, { tone: "success", className: "extra" }, "done"),
    );
    expect(html).toContain("bg-success-soft");
    expect(html).toContain("extra");
    expect(html).toContain("done");
  });
});

describe("button", () => {
  it("renders variant/size classes with a left icon", () => {
    const html = renderToStaticMarkup(
      createElement(Button, {
        "variant": "primary",
        "size": "xs",
        "leftIcon": createElement("span", { "data-icon": true }),
        "aria-label": "go",
      }, "Go"),
    );
    expect(html).toContain("bg-accent");
    expect(html).toContain("h-7");
    expect(html).toContain("data-icon");
    expect(html).toContain("aria-label=\"go\"");
  });

  /**
   * A button's label never wraps.
   *
   * A two-character label in a squeezed flex row wrapped into two stacked lines
   * — measured in the host-settings page, where "保存" rendered as 保 over 存 in
   * a 44px box. The class is the fix and this is the guard: a layout that cannot
   * fit the label has to give it room rather than break the word.
   */
  it("keeps its label on one line", () => {
    const html = renderToStaticMarkup(
      createElement(Button, { "aria-label": "save" }, "保存"),
    );
    expect(html).toContain("whitespace-nowrap");
  });

  it("keeps a disabled primary readable in both themes", () => {
    // The dark disabled fill is dark, so the old accent ink on it measured
    // 1.72:1. `text-ink` flips with the theme and clears AA on the disabled
    // fill (palettes.test.ts holds every palette to it); dropping the
    // whole-button opacity keeps that contrast at the rendered pixel.
    const primary = renderToStaticMarkup(
      createElement(Button, { variant: "primary", disabled: true }, "Allow once"),
    );
    expect(primary).toContain("disabled:bg-accent-fill-disabled");
    expect(primary).toContain("disabled:text-ink");
    expect(primary).not.toContain("disabled:text-accent-fill-hover");
    expect(primary).not.toContain("disabled:opacity-50");

    // Other variants keep their existing 50% disabled treatment.
    const toolbar = renderToStaticMarkup(
      createElement(Button, { variant: "toolbar", disabled: true }, "Deny"),
    );
    expect(toolbar).toContain("disabled:opacity-50");
  });
});

describe("iconButton", () => {
  it("renders the active state and aria label", () => {
    const html = renderToStaticMarkup(
      createElement(IconButton, { icon: createElement("i"), label: "Refresh", active: true }),
    );
    expect(html).toContain("aria-label=\"Refresh\"");
    expect(html).toContain("bg-accent-soft");
  });
});

describe("menuPanel", () => {
  it("renders the panel surface with style and children", () => {
    const html = renderToStaticMarkup(
      <MenuPanel className="w-40" style={{ top: 4 }}>menu</MenuPanel>,
    );
    expect(html).toContain("shadow-panel");
    expect(html).toContain("w-40");
    expect(html).toContain("top:4px");
    expect(html).toContain("menu");
  });
});

describe("selectMenuItem", () => {
  it("keeps an unavailable option visible but non-interactive", () => {
    const onSelect = vi.fn();
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    act(() => {
      root.render(<SelectMenuItem disabled onSelect={onSelect} selected={false}>Sandbox unavailable</SelectMenuItem>);
    });
    const button = container.querySelector("button")!;
    expect(button.disabled).toBe(true);
    expect(button.textContent).toContain("Sandbox unavailable");
    act(() => button.click());
    expect(onSelect).not.toHaveBeenCalled();
    act(() => root.unmount());
    container.remove();
  });
});

describe("overlay", () => {
  function mountOverlay(open: boolean, onClose: () => void) {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    act(() => {
      root.render(<Overlay onClose={onClose} open={open}><div>body</div></Overlay>);
    });
    return { container, root };
  }

  it("renders nothing when closed", () => {
    const { container, root } = mountOverlay(false, vi.fn());
    expect(container.innerHTML).toBe("");
    act(() => root.unmount());
  });

  it("closes on backdrop click", () => {
    const onClose = vi.fn();
    const { container, root } = mountOverlay(true, onClose);
    const backdrop = container.querySelector("button")!;
    act(() => {
      backdrop.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(onClose).toHaveBeenCalledTimes(1);
    act(() => root.unmount());
  });

  it("closes on Escape only when topmost", () => {
    const parentClose = vi.fn();
    const childClose = vi.fn();
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    act(() => {
      root.render(
        <div>
          <Overlay onClose={parentClose} open>{null}</Overlay>
          <Overlay onClose={childClose} open>{null}</Overlay>
        </div>,
      );
    });
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });
    // Only the topmost (last-mounted) overlay handles Escape.
    expect(childClose).toHaveBeenCalledTimes(1);
    expect(parentClose).not.toHaveBeenCalled();
    // Non-Escape keys are ignored.
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
    });
    expect(childClose).toHaveBeenCalledTimes(1);
    act(() => root.unmount());
    container.remove();
  });
});
