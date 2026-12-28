// @vitest-environment jsdom
import type { MessageAttachment } from "@future-os/thread-projection";
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useCouncilAttachments } from "./CouncilAttachments";

const api = vi.hoisted(() => ({
  open: vi.fn(),
  listen: vi.fn(),
  stop: vi.fn(),
  inspectAttachment: vi.fn(),
  validateImageAttachment: vi.fn(),
  prepareImagePreviewUrl: vi.fn(),
  readNativeClipboardFilePaths: vi.fn(),
  readNativeClipboardImage: vi.fn(),
  savePastedFile: vi.fn(),
  savePastedImage: vi.fn(),
  deleteTempAttachment: vi.fn(),
}));
vi.mock("@tauri-apps/api/webview", () => ({ getCurrentWebview: () => ({ onDragDropEvent: api.listen }) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: api.open }));
vi.mock("../../integrations/storage/files", () => api);
vi.mock("../filepreview/FilePreviewOverlay", () => ({
  FilePreviewOverlay: ({ path }: { path: string }) => <div role="dialog">{path}</div>,
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
let host: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
const changed = vi.fn();
function Harness({ enabled = true, disabled = false, hidden = false }: { enabled?: boolean; disabled?: boolean; hidden?: boolean }) {
  const [files, setFiles] = useState<MessageAttachment[]>([]);
  const { button, tray, onPaste, busy } = useCouncilAttachments({
    files,
    enabled,
    disabled,
    onChange(next) {
      changed(next);
      setFiles(next);
    },
  });
  return (
    <footer hidden={hidden} className="cc-footer" aria-busy={busy}>
      {tray}
      <div className="cc-compose">
        {button}
        <textarea onPaste={onPaste} />
      </div>
    </footer>
  );
}

function paste(files: File[] = [], text = "", uri = "") {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  Object.defineProperty(event, "clipboardData", { value: { files, getData: (type: string) => type === "text/plain" ? text : uri } });
  host.querySelector("textarea")!.dispatchEvent(event);
  return event.defaultPrevented;
}

function click(label: string) {
  host.querySelector<HTMLButtonElement>(`[aria-label="${label}"]`)!.click();
}

beforeEach(async () => {
  vi.resetAllMocks();
  api.listen.mockResolvedValue(api.stop);
  api.inspectAttachment.mockResolvedValue({ isDir: false, size: 10 });
  api.prepareImagePreviewUrl.mockResolvedValue("asset://photo");
  api.deleteTempAttachment.mockResolvedValue(undefined);
  api.readNativeClipboardFilePaths.mockResolvedValue([]);
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root.render(<Harness />));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

it("classifies local paths, deduplicates, explains rejections and previews the original image", async () => {
  api.open.mockResolvedValue(["/folder", "/photo.jpg", "/photo.jpg", "C:\\work\\notes.txt"]);
  api.inspectAttachment.mockResolvedValueOnce({ isDir: true });
  await act(async () => click("Attach files"));
  expect(api.open).toHaveBeenCalledWith(expect.objectContaining({ multiple: true }));
  expect(changed).toHaveBeenCalledWith([
    { name: "photo.jpg", path: "/photo.jpg", kind: "image" },
    { name: "notes.txt", path: "C:\\work\\notes.txt", kind: "file" },
  ]);
  expect(host.querySelector("[role=alert]")?.textContent).toContain("Folders are not supported");
  expect(host.querySelector("img")?.getAttribute("src")).toBe("asset://photo");
  act(() => click("photo.jpg"));
  expect(host.querySelector("[role=dialog]")?.textContent).toBe("/photo.jpg");
  act(() => click("Remove photo.jpg"));
  expect(api.deleteTempAttachment).not.toHaveBeenCalled();
  expect(host.querySelector("img")).toBeNull();
});

it("leaves ordinary text alone and attaches local file URLs before clipboard byte copies", async () => {
  await act(async () => {
    expect(paste([], "words")).toBe(false);
    expect(paste([], "doc", "file:///work/my%20doc.md")).toBe(true);
  });
  expect(api.readNativeClipboardFilePaths).not.toHaveBeenCalled();
  expect(changed).toHaveBeenCalledWith([{ kind: "file", name: "my doc.md", path: "/work/my doc.md" }]);
});

it("merges overlapping paste and picker operations and releases removed copies only", async () => {
  let finish!: (paths: string[]) => void;
  api.open.mockReturnValue(new Promise<string[]>((resolve) => {
    finish = resolve;
  }));
  api.savePastedFile.mockResolvedValue({ path: "/tmp/1.txt" });
  const file = new File(["a"], "note.txt");
  file.arrayBuffer = async () => new Uint8Array([97]).buffer;
  await act(async () => {
    click("Attach files");
    paste([file]);
  });
  expect(host.querySelector("footer")?.getAttribute("aria-busy")).toBe("true");
  await act(async () => finish(["/work/a.md"]));
  expect(changed).toHaveBeenLastCalledWith([
    { path: "/tmp/1.txt", kind: "file", name: "note.txt", temporary: true },
    { path: "/work/a.md", kind: "file", name: "a.md" },
  ]);
  expect(host.querySelector("footer")?.getAttribute("aria-busy")).toBe("false");
  act(() => click("Remove note.txt"));
  expect(api.deleteTempAttachment).toHaveBeenCalledWith("/tmp/1.txt");
});

it("hit-tests the active footer at the webview pixel scale and ignores hidden or disabled composers", async () => {
  const handler = api.listen.mock.calls[0]![0];
  const drop = () => handler({ payload: { type: "drop", paths: ["/a.pdf"], position: { x: 64, y: 88 } } });
  vi.stubGlobal("devicePixelRatio", 2);
  const hit = vi.fn().mockReturnValueOnce(document.body).mockReturnValue(host.querySelector("textarea"));
  Object.defineProperty(document, "elementFromPoint", { value: hit, configurable: true });
  try {
    await act(async () => drop());
    expect(hit).toHaveBeenCalledWith(32, 44);
    expect(api.inspectAttachment).not.toHaveBeenCalled();
    await act(async () => drop());
    expect(api.inspectAttachment).toHaveBeenCalledWith("/a.pdf");
    act(() => root.render(<Harness hidden />));
    await act(async () => drop());
    act(() => root.render(<Harness disabled />));
    await act(async () => {
      drop();
      paste();
      click("Attach files");
    });
    expect(api.stop).toHaveBeenCalledOnce();
    expect(api.inspectAttachment).toHaveBeenCalledOnce();
    expect(api.open).not.toHaveBeenCalled();
    expect(api.readNativeClipboardFilePaths).not.toHaveBeenCalled();
    act(() => root.render(<Harness enabled={false} />));
    expect(host.querySelector("button")).toBeNull();
    expect(host.querySelector(".cc-attachments")).toBeNull();
  }
  finally {
    Reflect.deleteProperty(document, "elementFromPoint");
  }
});

it.each(["hidden", "unmounted", "disabled"])("reclaims a pending native paste when the draft is %s", async (state) => {
  let finish!: (result: { path: string; name: string }) => void;
  api.readNativeClipboardImage.mockReturnValue(new Promise((resolve) => {
    finish = resolve;
  }));
  await act(async () => {
    paste();
  });
  act(() => root.render(state === "unmounted" ? null : <Harness hidden={state === "hidden"} disabled={state === "disabled"} />));
  if (state === "disabled")
    act(() => root.render(<Harness />));
  await act(async () => finish({ path: "/tmp/clip.png", name: "clip.png" }));
  expect(changed).not.toHaveBeenCalled();
  expect(api.deleteTempAttachment).toHaveBeenCalledWith("/tmp/clip.png");
});
