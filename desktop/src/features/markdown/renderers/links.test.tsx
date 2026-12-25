import type { StoredFile } from "../../../integrations/storage/types";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RemoteAttachmentProvider } from "../../remote-peer/RemoteAttachmentOrigin";
import { PreviewMarkdownContext } from "../PreviewMarkdownContext";
import { FileLink } from "./FileLink";
import { LinkContextMenu } from "./LinkContextMenu";
import { SafeImage, SafeLink } from "./SafeLink";
import { useLinkContextMenu } from "./useLinkContextMenu";

const invokeMock = vi.fn<(cmd: string, args?: unknown) => Promise<unknown>>(() => Promise.resolve(null));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: unknown) => invokeMock(cmd, args),
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

function mount(node: React.ReactElement) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => {
    root.render(node);
  });
  return {
    container,
    root,
    cleanup: () => {
      act(() => root.unmount());
      container.remove();
    },
  };
}

function click(el: Element) {
  act(() => {
    el.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });
}

function rightClick(el: Element, coords: { clientX: number; clientY: number } = { clientX: 10, clientY: 10 }) {
  act(() => {
    el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, ...coords }));
  });
}

beforeEach(() => {
  invokeMock.mockClear();
});

describe("safeLink", () => {
  it("renders inert text for disallowed protocols", () => {
    // eslint-disable-next-line react/dom-no-script-url -- intentionally testing the sanitizer
    const html = renderToStaticMarkup(<SafeLink href="javascript:alert(1)">x</SafeLink>);
    expect(html).toContain("<span");
    expect(html).not.toContain("<a");
  });

  it("renders inert text for malformed URLs", () => {
    const html = renderToStaticMarkup(<SafeLink href="not a url">x</SafeLink>);
    expect(html).toContain("<span");
  });

  it("opens the URL in the system handler on click", () => {
    const { container, cleanup } = mount(<SafeLink href="https://example.com">site</SafeLink>);
    click(container.querySelector("a")!);
    expect(invokeMock).toHaveBeenCalledWith("open_external_url", { url: "https://example.com" });
    cleanup();
  });

  it("opens the context menu on right click and runs menu actions", async () => {
    const exec = vi.fn().mockReturnValue(true);
    Object.defineProperty(document, "execCommand", { value: exec, configurable: true });
    const { container, cleanup } = mount(<SafeLink href="https://example.com">site</SafeLink>);
    rightClick(container.querySelector("a")!);
    const menuButtons = [...document.querySelectorAll(".fixed button")];
    expect(menuButtons.length).toBe(2);
    // visit
    click(menuButtons[0]!);
    expect(invokeMock).toHaveBeenCalledWith("open_external_url", { url: "https://example.com" });
    // menu closed after selection
    expect(document.querySelectorAll(".fixed button").length).toBe(0);
    // copy link
    rightClick(container.querySelector("a")!);
    click([...document.querySelectorAll(".fixed button")][1]!);
    expect(exec).toHaveBeenCalledWith("copy");
    cleanup();
  });

  it("suppresses the custom menu in preview mode", () => {
    const { container, cleanup } = mount(
      <PreviewMarkdownContext value={{ basePath: "/w/doc.md" }}>
        <SafeLink href="https://example.com">site</SafeLink>
      </PreviewMarkdownContext>,
    );
    rightClick(container.querySelector("a")!);
    expect(document.querySelectorAll(".fixed button").length).toBe(0);
    cleanup();
  });
});

describe("safeImage", () => {
  it("recovers after a failed source is replaced and allows retry of the same source", () => {
    const { container, root, cleanup } = mount(<SafeImage alt="chart" src="https://x/old.png" />);
    act(() => container.querySelector("img")!.dispatchEvent(new Event("error")));
    expect(container.querySelector("img")).toBeNull();
    click(container.querySelector("button")!);
    expect(container.querySelector("img")?.getAttribute("src")).toBe("https://x/old.png");
    act(() => container.querySelector("img")!.dispatchEvent(new Event("error")));
    act(() => root.render(<SafeImage alt="chart" src="https://x/new.png" />));
    expect(container.querySelector("img")?.getAttribute("src")).toBe("https://x/new.png");
    cleanup();
  });

  it("previews tall images without injecting buttons into image links", () => {
    const { container, root, cleanup } = mount(<SafeImage alt="chart" src="https://x/tall.png" />);
    const img = container.querySelector("img")!;
    expect(img.className).toContain("max-h-80");
    click(img);
    expect(document.querySelector("[role=dialog] img")?.getAttribute("src")).toBe("https://x/tall.png");
    act(() => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
    expect(document.querySelector("[role=dialog]")).toBeNull();
    act(() => root.render(<SafeImage alt="chart" linked src="https://x/tall.png" />));
    expect(container.querySelector("button")).toBeNull();
    cleanup();
  });

  it("renders the fallback chip for disallowed protocols", () => {
    const html = renderToStaticMarkup(createElement(SafeImage, { alt: "pic", src: "data:image/png;base64,x" }));
    expect(html).toContain("pic");
    expect(html).not.toContain("<img");
  });

  it("renders the img and falls back on error", () => {
    const { container, cleanup } = mount(createElement(SafeImage, { alt: "", src: "https://x/y.png", title: "t" }));
    const img = container.querySelector("img")!;
    expect(img.getAttribute("src")).toBe("https://x/y.png");
    act(() => {
      img.dispatchEvent(new Event("error"));
    });
    expect(container.querySelector("img")).toBeNull();
    // alt empty → localized "unavailable" label
    expect(container.textContent).toContain("Image unavailable");
    cleanup();
  });
});

describe("linkContextMenu", () => {
  function controller(position: { x: number; y: number } | null) {
    return { close: vi.fn(), layerRef: { current: null }, position };
  }

  it("renders nothing without a position", () => {
    const html = renderToStaticMarkup(createElement(LinkContextMenu, {
      controller: controller(null),
      items: [{ label: "a", onSelect: () => {} }],
    }));
    expect(html).toBe("");
  });

  /// The agent writes a document reference as `**中文设计文档**`, so the link sits
  /// inside `<strong>`; the menu is a DOM sibling of that anchor and inherited its
  /// weight, which drew every row bold. A menu is chrome — its weight must not
  /// follow the sentence it was opened from.
  it("keeps its own weight when opened from a bold link", () => {
    const md: StoredFile = { path: "/w/doc.md", name: "doc.md", relativePath: "doc.md", insideWorkspace: true };
    const { cleanup } = mount(
      createElement("strong", { className: "font-semibold" }, createElement(FileLink, { file: md })),
    );
    rightClick(document.querySelector("a")!);
    const panel = document.querySelector(".fixed.z-50");
    expect(panel?.className).toContain("font-normal");
    cleanup();
  });

  it("renders dividers and danger styling, and selects items", () => {
    const onSelect = vi.fn();
    const close = vi.fn();
    const { cleanup } = mount(createElement(LinkContextMenu, {
      controller: { close, layerRef: { current: null }, position: { x: 5, y: 5 } },
      items: [
        { label: "safe", onSelect },
        { divider: true, danger: true, label: "del", onSelect },
      ],
    }));
    const buttons = [...document.querySelectorAll("button")];
    expect(buttons.length).toBe(2);
    expect(document.querySelector(".border-t")).not.toBeNull();
    expect(buttons[1]!.className).toContain("text-danger");
    click(buttons[0]!);
    expect(close).toHaveBeenCalled();
    expect(onSelect).toHaveBeenCalled();
    cleanup();
  });

  it("clamps the menu inside the viewport once measured", () => {
    const rect = {
      width: 200,
      height: 100,
      top: 0,
      left: 0,
      right: 200,
      bottom: 100,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    } as DOMRect;
    const spy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(rect);
    const { cleanup } = mount(createElement(LinkContextMenu, {
      controller: { close: vi.fn(), layerRef: { current: null }, position: { x: 99999, y: -50 } },
      items: [{ label: "a", onSelect: () => {} }],
    }));
    const panel = document.querySelector(".fixed") as HTMLElement;
    const maxX = window.innerWidth - 8 - 200;
    expect(panel.style.left).toBe(`${maxX}px`);
    expect(panel.style.top).toBe("8px");
    spy.mockRestore();
    cleanup();
  });

  it("uses the raw cursor position when the layer ref is not attached", () => {
    // React assigns ref.current during commit; a write-swallowing ref object
    // keeps it null so the layout effect takes the fallback branch.
    const layerRef = Object.defineProperty({}, "current", {
      get: () => null,
      set: () => {},
    }) as React.RefObject<HTMLDivElement | null>;
    const { cleanup } = mount(createElement(LinkContextMenu, {
      controller: { close: vi.fn(), layerRef, position: { x: 12, y: 34 } },
      items: [{ label: "a", onSelect: () => {} }],
    }));
    const panel = document.querySelector(".fixed") as HTMLElement;
    expect(panel.style.left).toBe("12px");
    expect(panel.style.top).toBe("34px");
    cleanup();
  });

  it("portals the menu to the body so a layout-contained block cannot shift it", () => {
    // A streamed markdown block carries `contain: layout`, which makes it the
    // containing block for a `position: fixed` descendant and used to offset
    // the menu away from the cursor.
    const { cleanup } = mount(
      createElement("div", { style: { contain: "layout" } }, createElement(LinkContextMenu, {
        controller: { close: vi.fn(), layerRef: { current: null }, position: { x: 12, y: 34 } },
        items: [{ label: "a", onSelect: () => {} }],
      })),
    );
    const panel = document.querySelector(".fixed") as HTMLElement;
    expect(panel.parentElement).toBe(document.body);
    cleanup();
  });
});

describe("useLinkContextMenu", () => {
  it("opens at the cursor and closes on demand", () => {
    let controller!: ReturnType<typeof useLinkContextMenu>;
    function Probe() {
      controller = useLinkContextMenu();
      return null;
    }
    const { cleanup } = mount(createElement(Probe));
    expect(controller.position).toBeNull();
    act(() => {
      controller.open({ preventDefault: vi.fn(), clientX: 3, clientY: 4 } as unknown as React.MouseEvent<HTMLElement>);
    });
    expect(controller.position).toEqual({ x: 3, y: 4 });
    act(() => {
      controller.close();
    });
    expect(controller.position).toBeNull();
    cleanup();
  });
});

describe("fileLink", () => {
  const file: StoredFile = { path: "/w/src/a.bin", name: "a.bin", relativePath: "src/a.bin", insideWorkspace: true };

  it("shows the workspace-relative path and opens with the OS handler on click", () => {
    const { container, cleanup } = mount(createElement(FileLink, { file }));
    const anchor = container.querySelector("a")!;
    expect(anchor.textContent).toBe("src/a.bin");
    expect(anchor.getAttribute("href")).toBe("file:///w/src/a.bin");
    click(anchor);
    expect(invokeMock).toHaveBeenCalledWith("open_path", { path: "/w/src/a.bin" });
    cleanup();
  });

  it("shows the full path for files outside the workspace", () => {
    const outside: StoredFile = { path: "/tmp/x.bin", name: "x.bin", insideWorkspace: false };
    const { container, cleanup } = mount(createElement(FileLink, { file: outside }));
    expect(container.querySelector("a")!.textContent).toBe("/tmp/x.bin");
    cleanup();
  });

  it("normalizes Windows paths in the href", () => {
    const win: StoredFile = { path: "C:\\docs\\x.bin", name: "x.bin", insideWorkspace: false };
    const { container, cleanup } = mount(createElement(FileLink, { file: win }));
    expect(container.querySelector("a")!.getAttribute("href")).toBe("file:///C:/docs/x.bin");
    cleanup();
  });

  it("toasts when the OS handler reports the file missing", async () => {
    invokeMock.mockRejectedValueOnce(new Error("no such file"));
    const events: CustomEvent[] = [];
    window.addEventListener("futureos:toast", e => events.push(e as CustomEvent));
    const { container, cleanup } = mount(createElement(FileLink, { file }));
    click(container.querySelector("a")!);
    await act(async () => {
      await Promise.resolve();
    });
    expect(events).toHaveLength(1);
    expect(events[0]?.detail.tone).toBe("error");
    cleanup();
  });

  it("offers preview / copy / reveal actions in the context menu", async () => {
    const exec = vi.fn().mockReturnValue(true);
    Object.defineProperty(document, "execCommand", { value: exec, configurable: true });
    const md: StoredFile = { path: "/w/doc.md", name: "doc.md", relativePath: "doc.md", insideWorkspace: true };
    const { container, cleanup } = mount(createElement(FileLink, { file: md }));
    rightClick(container.querySelector("a")!);
    const labels = [...document.querySelectorAll(".fixed button")].map(b => b.textContent);
    expect(labels.length).toBe(6); // preview, copy path, copy relative, copy name, reveal, open

    // Each copy action writes its slice of the path to the clipboard.
    click([...document.querySelectorAll(".fixed button")][1]!); // copy path
    rightClick(container.querySelector("a")!);
    click([...document.querySelectorAll(".fixed button")][2]!); // copy relative path
    rightClick(container.querySelector("a")!);
    click([...document.querySelectorAll(".fixed button")][3]!); // copy filename
    expect(exec).toHaveBeenCalledTimes(3);

    // Revealing is what "where is this file?" asks for — a distinct command from
    // opening it, which would launch the default app instead.
    rightClick(container.querySelector("a")!);
    click([...document.querySelectorAll(".fixed button")][4]!); // show in folder
    expect(invokeMock).toHaveBeenCalledWith("reveal_in_file_manager", { path: md.path });
    expect(invokeMock).not.toHaveBeenCalledWith("open_path", { path: md.path });

    // The preview action opens the in-app overlay.
    rightClick(container.querySelector("a")!);
    click([...document.querySelectorAll(".fixed button")][0]!);
    expect(document.querySelector(".fixed.inset-0")).not.toBeNull();
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });
    cleanup();
  });

  it("a reveal that fails leaves the message alone instead of raising a toast", async () => {
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "reveal_in_file_manager")
        return Promise.reject(new Error("no file manager"));
      return Promise.resolve(null);
    });
    const md: StoredFile = { path: "/w/doc.md", name: "doc.md", relativePath: "doc.md", insideWorkspace: true };
    const events: CustomEvent[] = [];
    window.addEventListener("futureos:toast", e => events.push(e as CustomEvent));
    const { container, cleanup } = mount(createElement(FileLink, { file: md }));
    rightClick(container.querySelector("a")!);
    click([...document.querySelectorAll(".fixed button")][4]!);
    await act(async () => {
      await Promise.resolve();
    });
    expect(events).toHaveLength(0);
    cleanup();
  });

  it("outside pointerdown dismisses an open context menu", () => {
    const md: StoredFile = { path: "/w/doc.md", name: "doc.md", relativePath: "doc.md", insideWorkspace: true };
    const { container, cleanup } = mount(createElement(FileLink, { file: md }));
    rightClick(container.querySelector("a")!);
    expect(document.querySelectorAll(".fixed button").length).toBeGreaterThan(0);
    act(() => {
      document.body.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
    });
    expect(document.querySelectorAll(".fixed button").length).toBe(0);
    cleanup();
  });

  it("left-click opens the in-app preview for previewable types", () => {
    const md: StoredFile = { path: "/w/doc.md", name: "doc.md", relativePath: "doc.md", insideWorkspace: true };
    const { container, cleanup } = mount(createElement(FileLink, { file: md }));
    click(container.querySelector("a")!);
    // Overlay mounted (open=true) — backdrop button present.
    expect(document.querySelector(".fixed.inset-0")).not.toBeNull();
    // Close via Escape.
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });
    expect(document.querySelector(".fixed.inset-0")).toBeNull();
    cleanup();
  });

  it("preview mode opens every target with the OS handler when it cannot nest", () => {
    const md: StoredFile = { path: "/w/doc.md", name: "doc.md", relativePath: "doc.md", insideWorkspace: true };
    const { container, cleanup } = mount(
      <PreviewMarkdownContext value={{ basePath: "/w/other.md" }}>
        <FileLink file={md} />
      </PreviewMarkdownContext>,
    );
    click(container.querySelector("a")!);
    expect(invokeMock).toHaveBeenCalledWith("open_path", { path: "/w/doc.md" });
    expect(document.querySelector(".fixed.inset-0")).toBeNull();
    rightClick(container.querySelector("a")!);
    expect(document.querySelectorAll(".fixed button").length).toBe(0);
    cleanup();
  });

  it("preview mode follows a previewable link one level deeper instead of leaving the app", () => {
    const md: StoredFile = { path: "/w/doc.md", name: "doc.md", relativePath: "doc.md", insideWorkspace: true };
    const openPreview = vi.fn();
    const { container, cleanup } = mount(
      <PreviewMarkdownContext value={{ basePath: "/w/other.md", openPreview }}>
        <FileLink file={md} />
      </PreviewMarkdownContext>,
    );
    click(container.querySelector("a")!);
    expect(openPreview).toHaveBeenCalledWith({ name: "doc.md", path: "/w/doc.md" });
    expect(invokeMock).not.toHaveBeenCalled();
    cleanup();
  });

  it("preview mode still hands a target it cannot preview to the OS, nested or not", () => {
    const pdf: StoredFile = { path: "/w/paper.pdf", name: "paper.pdf", relativePath: "paper.pdf", insideWorkspace: true };
    const openPreview = vi.fn();
    const { container, cleanup } = mount(
      <PreviewMarkdownContext value={{ basePath: "/w/other.md", openPreview }}>
        <FileLink file={pdf} />
      </PreviewMarkdownContext>,
    );
    click(container.querySelector("a")!);
    expect(openPreview).not.toHaveBeenCalled();
    expect(invokeMock).toHaveBeenCalledWith("open_path", { path: "/w/paper.pdf" });
    cleanup();
  });
});

describe("fileLink (remote)", () => {
  const remote: StoredFile = { path: "/host/shots/a.png", name: "a.png", insideWorkspace: false, relativePath: null };
  const remoteDoc: StoredFile = { path: "/host/docs/doc.md", name: "doc.md", insideWorkspace: false, relativePath: null };

  async function flush() {
    await act(async () => {
      await new Promise(resolve => setTimeout(resolve, 10));
    });
  }

  function mountRemote(file: StoredFile) {
    return mount(
      <RemoteAttachmentProvider value={{ desktopId: "desk", sessionId: "sess" }}>
        <FileLink file={file}>查看</FileLink>
      </RemoteAttachmentProvider>,
    );
  }

  it("fetches the host file on click and previews the fetched copy in-app", async () => {
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "remote_peer_preview_file")
        return Promise.resolve({ name: "doc.md", path: "/cache/doc.md" });
      return Promise.resolve(null);
    });
    const { container, cleanup } = mountRemote(remoteDoc);
    click(container.querySelector("a")!);
    await flush();
    expect(invokeMock).toHaveBeenCalledWith("remote_peer_preview_file", {
      desktopId: "desk",
      name: "doc.md",
      path: "/host/docs/doc.md",
      sessionId: "sess",
    });
    expect(document.querySelector(".fixed.inset-0")).not.toBeNull();
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });
    cleanup();
  });

  it("fetches a non-previewable remote file and opens the fetched copy with the OS handler", async () => {
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "remote_peer_preview_file")
        return Promise.resolve({ name: "archive.zip", path: "/cache/archive.zip" });
      return Promise.resolve(null);
    });
    const zip: StoredFile = { path: "/host/archive.zip", name: "archive.zip", insideWorkspace: false, relativePath: null };
    const { container, cleanup } = mountRemote(zip);
    click(container.querySelector("a")!);
    await flush();
    expect(invokeMock).toHaveBeenCalledWith("open_path", { path: "/cache/archive.zip" });
    cleanup();
  });

  it("toasts when the host file cannot be fetched", async () => {
    invokeMock.mockImplementation((cmd) => {
      if (cmd === "remote_peer_preview_file")
        return Promise.reject(new Error("unreachable"));
      return Promise.resolve(null);
    });
    const events: CustomEvent[] = [];
    const listener = (e: Event) => events.push(e as CustomEvent);
    window.addEventListener("futureos:toast", listener);
    const { container, cleanup } = mountRemote(remote);
    click(container.querySelector("a")!);
    await flush();
    expect(events).toHaveLength(1);
    expect(events[0]?.detail.tone).toBe("error");
    window.removeEventListener("futureos:toast", listener);
    cleanup();
  });
});
