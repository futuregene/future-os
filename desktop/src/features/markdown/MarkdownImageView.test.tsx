// @vitest-environment jsdom
import type { ReactElement } from "react";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createImageGallery, ImageGalleryContext } from "./imageGallery";
import { MarkdownImageView } from "./renderers/MarkdownImageView";

const mocks = vi.hoisted(() => ({
  copyImageToClipboard: vi.fn<(input: { path?: string | null; url?: string | null }) => Promise<void>>(),
  copyText: vi.fn<(value: string) => Promise<void>>(),
  downloadImage: vi.fn<(input: { url: string; destinationPath: string }) => Promise<void>>(),
  exportArtifactFile: vi.fn<(input: { destinationPath: string; sourcePath?: string | null }) => Promise<void>>(),
  save: vi.fn<(options: { defaultPath?: string; title?: string }) => Promise<string | null>>(),
}));

vi.mock("../../lib/clipboard", () => ({
  copyText: (value: string) => mocks.copyText(value),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: (options: { defaultPath?: string; title?: string }) => mocks.save(options),
}));

vi.mock("../../integrations/storage/files", () => ({
  copyImageToClipboard: (input: { path?: string | null; url?: string | null }) => mocks.copyImageToClipboard(input),
  downloadImage: (input: { url: string; destinationPath: string }) => mocks.downloadImage(input),
  exportArtifactFile: (input: { destinationPath: string; sourcePath?: string | null }) => mocks.exportArtifactFile(input),
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const cleanups: Array<() => void> = [];
beforeEach(() => {
  mocks.copyImageToClipboard.mockReset().mockResolvedValue(undefined);
  mocks.copyText.mockReset().mockResolvedValue(undefined);
  mocks.downloadImage.mockReset().mockResolvedValue(undefined);
  mocks.exportArtifactFile.mockReset().mockResolvedValue(undefined);
  mocks.save.mockReset().mockResolvedValue("/out/saved.png");
});
afterEach(() => cleanups.splice(0).forEach(cleanup => cleanup()));

function mount(node: ReactElement) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  const render = (value: ReactElement) => act(() => root.render(value));
  render(node);
  cleanups.push(() => {
    act(() => root.unmount());
    container.remove();
  });
  return { container, render };
}

function click(element: Element | null) {
  expect(element).not.toBeNull();
  act(() => element!.dispatchEvent(new MouseEvent("click", { bubbles: true })));
}

function rightClick(element: Element | null) {
  expect(element).not.toBeNull();
  const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 40, clientY: 30 });
  act(() => element!.dispatchEvent(event));
  return event;
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

function menuItem(label: string) {
  return [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === label);
}

describe("markdown image preview", () => {
  it.each(["https://example.com/chart.png", "asset:/workspace/chart.png"])("opens %s in a portal and restores focus after Escape", (src) => {
    const { container } = mount(<MarkdownImageView alt="chart" src={src} />);
    const trigger = container.querySelector<HTMLButtonElement>("button[aria-haspopup=dialog]")!;
    trigger.focus();
    click(container.querySelector("img"));
    const dialog = document.querySelector("[role=dialog]")!;
    expect(dialog).not.toBeNull();
    expect(container.contains(dialog)).toBe(false);
    expect(dialog.querySelector("img")?.getAttribute("src")).toBe(src);
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.contains(document.activeElement)).toBe(true);
    act(() => document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true })));
    expect(dialog.contains(document.activeElement)).toBe(true);
    act(() => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
    expect(document.querySelector("[role=dialog]")).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it.each(["button.absolute", "button.fixed"])("closes using %s", (selector) => {
    const { container } = mount(<MarkdownImageView alt="chart" src="https://example.com/chart.png" />);
    click(container.querySelector("img"));
    click(document.querySelector(`[role=dialog] ${selector}`));
    expect(document.querySelector("[role=dialog]")).toBeNull();
  });

  it("keeps linked images free of nested buttons and preview actions", () => {
    const { container } = mount(<a href="https://example.com"><MarkdownImageView alt="chart" linked src="https://example.com/chart.png" /></a>);
    expect(container.querySelector("a img")).not.toBeNull();
    expect(container.querySelector("a button")).toBeNull();
    expect(document.querySelector("[role=dialog]")).toBeNull();
  });

  it("keeps long images compact with only the click-to-preview action", () => {
    const { container } = mount(<MarkdownImageView alt="chart" src="https://example.com/chart.png" />);
    const image = container.querySelector("img")!;
    Object.defineProperty(image, "naturalHeight", { value: 1200 });
    act(() => image.dispatchEvent(new Event("load")));
    expect(image.className).toContain("max-h-80");
    expect(container.querySelectorAll("button")).toHaveLength(1);
    expect(container.querySelector("button[aria-expanded]")).toBeNull();
    click(image);
    expect(document.querySelector("[role=dialog]")).not.toBeNull();
    act(() => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
    expect(image.className).toContain("max-h-80");
  });

  it("retries failed images and resets preview state when the source changes", () => {
    const { container, render } = mount(<MarkdownImageView alt="chart" src="https://example.com/first.png" />);
    act(() => container.querySelector("img")!.dispatchEvent(new Event("error")));
    expect(container.querySelector("img")).toBeNull();
    click(container.querySelector("button"));
    click(container.querySelector("img"));
    expect(document.querySelector("[role=dialog]")).not.toBeNull();
    render(<MarkdownImageView alt="chart" src="https://example.com/second.png" />);
    expect(document.querySelector("[role=dialog]")).toBeNull();
    expect(container.querySelector("img")?.getAttribute("src")).toBe("https://example.com/second.png");
  });

  it("dismisses a preview that fails to load without losing the inline image", () => {
    const { container } = mount(<MarkdownImageView alt="chart" src="https://example.com/chart.png" />);
    click(container.querySelector("img"));
    act(() => document.querySelector("[role=dialog] img")!.dispatchEvent(new Event("error")));
    expect(document.querySelector("[role=dialog]")).toBeNull();
    expect(container.querySelector("img")).not.toBeNull();
  });
});

describe("markdown image save menu", () => {
  it("replaces the native menu on local images and saves the original file", async () => {
    const { container } = mount(<MarkdownImageView alt="chart" sourcePath="/ws/out/chart.png" src="asset://localhost/ws/out/chart.png" />);
    const event = rightClick(container.querySelector("button[aria-haspopup=dialog]"));
    expect(event.defaultPrevented).toBe(true);
    const item = menuItem("Save Image As…");
    expect(item).toBeTruthy();
    await act(async () => {
      item!.click();
    });
    await flush();
    expect(mocks.save).toHaveBeenCalledWith({ defaultPath: "chart.png", title: "Save Image" });
    expect(mocks.exportArtifactFile).toHaveBeenCalledWith({ destinationPath: "/out/saved.png", sourcePath: "/ws/out/chart.png" });
  });

  it("does nothing when the save dialog is cancelled", async () => {
    mocks.save.mockResolvedValue(null);
    const { container } = mount(<MarkdownImageView alt="chart" sourcePath="/ws/chart.png" src="asset://localhost/ws/chart.png" />);
    rightClick(container.querySelector("button"));
    await act(async () => {
      menuItem("Save Image As…")!.click();
    });
    await flush();
    expect(mocks.exportArtifactFile).not.toHaveBeenCalled();
  });

  it("reports a save failure as an error toast", async () => {
    mocks.exportArtifactFile.mockRejectedValue(new Error("EXPORT_FAILED: disk full"));
    const toasts: Array<{ message?: string; tone?: string }> = [];
    const listener = (event: Event) => toasts.push((event as CustomEvent).detail);
    window.addEventListener("futureos:toast", listener);
    try {
      const { container } = mount(<MarkdownImageView alt="chart" sourcePath="/ws/chart.png" src="asset://localhost/ws/chart.png" />);
      rightClick(container.querySelector("button"));
      await act(async () => {
        menuItem("Save Image As…")!.click();
      });
      await flush();
      expect(toasts).toEqual([{ message: "Couldn't save image: EXPORT_FAILED: disk full", tone: "error" }]);
    }
    finally {
      window.removeEventListener("futureos:toast", listener);
    }
  });

  it("offers Save Image on the enlarged image too", async () => {
    const { container } = mount(<MarkdownImageView alt="chart" sourcePath="/ws/chart.png" src="asset://localhost/ws/chart.png" />);
    click(container.querySelector("img"));
    const dialog = document.querySelector("[role=dialog]")!;
    const event = rightClick(dialog.querySelector("img"));
    expect(event.defaultPrevented).toBe(true);
    const item = [...document.querySelectorAll<HTMLButtonElement>(".fixed button")].find(button => button.textContent === "Save Image As…");
    expect(item).toBeTruthy();
    await act(async () => {
      item!.click();
    });
    await flush();
    expect(mocks.save).toHaveBeenCalledWith({ defaultPath: "chart.png", title: "Save Image" });
    expect(mocks.exportArtifactFile).toHaveBeenCalledWith({ destinationPath: "/out/saved.png", sourcePath: "/ws/chart.png" });
  });

  it("saves the image the gallery lightbox is currently showing", async () => {
    const gallery = createImageGallery();
    const { container } = mount(
      <ImageGalleryContext value={gallery}>
        <MarkdownImageView alt="first" sourcePath="/ws/first.png" src="asset://localhost/first.png" />
        <MarkdownImageView alt="second" sourcePath="/ws/second.png" src="asset://localhost/second.png" />
      </ImageGalleryContext>,
    );
    const triggers = container.querySelectorAll("button[aria-haspopup=dialog]");
    expect(triggers).toHaveLength(2);
    click(triggers[1]!);
    const dialog = document.querySelector("[role=dialog]")!;
    expect(dialog.querySelector("img")?.getAttribute("alt")).toBe("second");
    rightClick(dialog.querySelector("img"));
    await act(async () => {
      menuItem("Save Image As…")!.click();
    });
    await flush();
    expect(mocks.save).toHaveBeenCalledWith({ defaultPath: "second.png", title: "Save Image" });
    expect(mocks.exportArtifactFile).toHaveBeenCalledWith({ destinationPath: "/out/saved.png", sourcePath: "/ws/second.png" });
  });

  it("gives remote images the same app menu and downloads the chosen image", async () => {
    const { container } = mount(<MarkdownImageView alt="chart" src="https://example.com/chart.png" />);
    const event = rightClick(container.querySelector("img"));
    expect(event.defaultPrevented).toBe(true);
    expect(menuItem("Copy Image")).toBeTruthy();
    expect(menuItem("Copy Image Link")).toBeTruthy();
    const save = menuItem("Save Image As…");
    expect(save).toBeTruthy();
    await act(async () => {
      save!.click();
    });
    await flush();
    expect(mocks.save).toHaveBeenCalledWith({ defaultPath: "chart.png", title: "Save Image" });
    expect(mocks.exportArtifactFile).not.toHaveBeenCalled();
    expect(mocks.downloadImage).toHaveBeenCalledWith({ destinationPath: "/out/saved.png", url: "https://example.com/chart.png" });
  });

  it.each([
    ["plots%2Ffig%201.png", "fig 1.png"],
    ["plots%5Cfig.png", "fig.png"],
    ["100%.png", "100%.png"],
    ["", "chart.png"],
  ])("suggests only a filename for a remote image at %s", async (name, expected) => {
    const src = `https://example.com/${name}?signature=private`;
    const { container } = mount(<MarkdownImageView alt="results/chart.png" src={src} />);
    rightClick(container.querySelector("img"));
    await act(async () => {
      menuItem("Save Image As…")!.click();
    });
    expect(mocks.save).toHaveBeenCalledWith({ defaultPath: expected, title: "Save Image" });
    expect(mocks.downloadImage).toHaveBeenCalledWith({ destinationPath: "/out/saved.png", url: src });
  });

  it("copies a local image and its link from the same menu", async () => {
    const { container } = mount(<MarkdownImageView alt="chart" sourcePath="/ws/chart.png" src="asset://localhost/ws/chart.png" />);
    rightClick(container.querySelector("button"));
    await act(async () => {
      menuItem("Copy Image")!.click();
    });
    await flush();
    expect(mocks.copyImageToClipboard).toHaveBeenCalledWith({ path: "/ws/chart.png", url: null });
    rightClick(container.querySelector("button"));
    await act(async () => {
      menuItem("Copy Image Link")!.click();
    });
    await flush();
    expect(mocks.copyText).toHaveBeenCalledWith("/ws/chart.png");
  });

  it("keeps linked local images out of the image menu", () => {
    const { container } = mount(<a href="https://example.com"><MarkdownImageView alt="chart" linked sourcePath="/ws/chart.png" src="asset://localhost/ws/chart.png" /></a>);
    rightClick(container.querySelector("img"));
    expect(menuItem("Save Image As…")).toBeUndefined();
  });
});
