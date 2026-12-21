// @vitest-environment jsdom
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import i18n from "../../i18n";
import { AppWidgetCard } from "./AppWidgetCard";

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

function render(state: Parameters<typeof AppWidgetCard>[0]["state"]) {
  act(() => root.render(<AppWidgetCard state={state} />));
}

describe("app widget card", () => {
  it("renders declared metrics, text and the update time", () => {
    render({
      loading: false,
      error: null,
      summary: {
        appId: "system-monitor",
        metrics: [
          { label: "CPU", value: "12%" },
          { label: "内存", value: "48%" },
        ],
        text: "All systems nominal",
        updatedAt: new Date(2026, 11, 21, 9, 30).getTime(),
        fetchedAt: 1,
      },
    });
    const widget = container.querySelector<HTMLElement>("[data-testid='app-widget']")!;
    expect(widget.textContent).toContain("CPU");
    expect(widget.textContent).toContain("12%");
    expect(widget.textContent).toContain("内存");
    expect(widget.textContent).toContain("48%");
    expect(widget.textContent).toContain("All systems nominal");
    expect(widget.textContent).toContain("Updated");
    expect(widget.textContent).toMatch(/09:30/);
    expect(widget.getAttribute("data-stale")).toBeNull();
  });

  it("shows a loading skeleton before the first summary arrives", () => {
    render(undefined);
    expect(container.querySelector("[data-testid='app-widget-loading']")).not.toBeNull();
    expect(container.textContent).toContain("Loading summary");
  });

  it("falls back to a compact note when the first read failed", () => {
    render({ loading: false, error: "host down" });
    const error = container.querySelector<HTMLElement>("[data-testid='app-widget-error']")!;
    expect(error.textContent).toBe("Summary unavailable");
    expect(error.getAttribute("title")).toBe("host down");
  });

  it("keeps a stale summary visible when a refresh fails", () => {
    render({
      loading: false,
      error: "host down",
      summary: {
        appId: "a",
        metrics: [{ label: "CPU", value: "3%" }],
        updatedAt: null,
        fetchedAt: new Date(2026, 11, 21, 9, 30).getTime(),
      },
    });
    const widget = container.querySelector<HTMLElement>("[data-testid='app-widget']")!;
    expect(widget.textContent).toContain("3%");
    expect(widget.getAttribute("data-stale")).toBe("true");
  });

  it("renders the series sparkline, safe action shortcuts and resize control", () => {
    let resized = 0;
    const ran: string[] = [];
    act(() => root.render(
      <AppWidgetCard
        actions={[
          { id: "refresh", title: "Refresh", method: "POST", path: "/api/refresh" },
          { id: "stats", title: "Stats", method: "GET", path: "/api/stats" },
          { id: "extra", title: "Extra", method: "GET", path: "/api/extra" },
        ]}
        onResize={() => { resized += 1; }}
        onRunAction={id => ran.push(id)}
        size="wide"
        state={{
          loading: false,
          error: null,
          summary: {
            appId: "demo",
            metrics: [],
            series: [1, 3, 2, 4],
            fetchedAt: 1,
          },
        }}
      />,
    ));
    const widget = container.querySelector<HTMLElement>("[data-testid='app-widget']")!;
    expect(widget.getAttribute("data-size")).toBe("wide");
    expect(container.querySelector("[data-testid='app-widget-sparkline'] polyline")?.getAttribute("points"))
      .toBe("0.0,22.0 33.3,8.7 66.7,15.3 100.0,2.0");
    const actionButtons = [...container.querySelectorAll<HTMLButtonElement>("[data-testid='app-widget-action']")];
    expect(actionButtons.map(button => button.textContent)).toEqual(["Refresh", "Stats"]);
    act(() => actionButtons[0]!.click());
    expect(ran).toEqual(["refresh"]);
    act(() => container.querySelector<HTMLButtonElement>("[data-testid='app-widget-resize']")!.click());
    expect(resized).toBe(1);
  });
});
