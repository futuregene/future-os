// @vitest-environment jsdom
import type { MessageAttachment } from "@future-os/thread-projection";
import type { ReactElement } from "react";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AttachmentChip } from "./AttachmentChip";

const mocks = vi.hoisted(() => ({
  convertFileSrc: vi.fn((path: string) => `asset://localhost/${path}`),
  copyImageToClipboard: vi.fn<(input: { path?: string | null; url?: string | null }) => Promise<void>>(),
  exportArtifactFile: vi.fn<(input: { destinationPath: string; sourcePath?: string | null }) => Promise<void>>(),
  save: vi.fn<(options: { defaultPath?: string; title?: string }) => Promise<string | null>>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ convertFileSrc: mocks.convertFileSrc }));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: (options: { defaultPath?: string; title?: string }) => mocks.save(options),
}));
vi.mock("../../../integrations/storage/files", () => ({
  copyImageToClipboard: (input: { path?: string | null; url?: string | null }) => mocks.copyImageToClipboard(input),
  exportArtifactFile: (input: { destinationPath: string; sourcePath?: string | null }) => mocks.exportArtifactFile(input),
}));
vi.mock("../../../integrations/storage/threadStore", () => ({ openPath: vi.fn(async () => {}) }));
vi.mock("../../filepreview/FilePreviewOverlay", () => ({
  FilePreviewOverlay: ({ open }: { open: boolean }) => <div data-open={String(open)} data-preview="" />,
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const attachment: MessageAttachment = {
  kind: "image",
  name: "shot.png",
  path: "/Users/me/.future/app/images/thread-1/origin/shot.png",
  thumbnail: "/Users/me/.future/app/images/thread-1/thumb/1.png",
};

const cleanups: Array<() => void> = [];
beforeEach(() => {
  mocks.copyImageToClipboard.mockReset().mockResolvedValue(undefined);
  mocks.exportArtifactFile.mockReset().mockResolvedValue(undefined);
  mocks.save.mockReset().mockResolvedValue("/out/saved.png");
});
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

function menuItem(label: string) {
  return [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === label);
}

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

describe("session attachment image menu", () => {
  it("replaces the native menu and saves the original attachment through the save dialog", async () => {
    const container = mount(<AttachmentChip attachment={attachment} />);
    const trigger = container.querySelector("button")!;
    const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 40, clientY: 30 });
    act(() => trigger.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(true);
    expect(menuItem("Save Image As…")).toBeTruthy();
    expect(menuItem("Copy Image")).toBeTruthy();
    expect(menuItem("Copy Image Link")).toBeTruthy();

    await act(async () => {
      menuItem("Save Image As…")!.click();
    });
    await flush();
    expect(mocks.save).toHaveBeenCalledWith({ defaultPath: "shot.png", title: "Save Image" });
    expect(mocks.exportArtifactFile).toHaveBeenCalledWith({ destinationPath: "/out/saved.png", sourcePath: attachment.path });

    act(() => trigger.dispatchEvent(event));
    await act(async () => {
      menuItem("Copy Image")!.click();
    });
    await flush();
    expect(mocks.copyImageToClipboard).toHaveBeenCalledWith({ path: attachment.path, url: null });
  });
});
