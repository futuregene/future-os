import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { flushAsync } from "../../test/renderHook";
import { RemoteAttachmentProvider } from "../remote-peer/RemoteAttachmentOrigin";

import { MarkdownContent } from "./MarkdownContent";

const resolveReferencesMock = vi.fn<(w: string, refs: unknown[]) => Promise<Array<Record<string, unknown>>>>(
  () => Promise.resolve([]),
);
const resolvePreviewLinkMock = vi.fn<(base: string, target: string) => Promise<{ path: string; name: string }>>();
const prepareImagePreviewUrlMock = vi.fn<(path: string) => Promise<string>>(path => Promise.resolve(`asset:${path}`));

vi.mock("../../integrations/storage/markdownReferences", () => ({
  resolveMarkdownReferences: (w: string, refs: unknown[]) => resolveReferencesMock(w, refs),
}));

vi.mock("../../integrations/storage/files", () => ({
  openPath: () => Promise.resolve(),
  openExternalUrl: () => Promise.resolve(),
  prepareImagePreviewUrl: (path: string) => prepareImagePreviewUrlMock(path),
  readTextFilePreview: () => Promise.resolve({ content: "", size: 0, truncated: false }),
  resolvePreviewLinkPath: (base: string, target: string) => resolvePreviewLinkMock(base, target),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: () => Promise.resolve(() => {}),
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

/** Flush the reference store's 0ms batching timer + the resolve promise chain. */
async function flushStore() {
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, 10));
  });
}

function mount(node: React.ReactElement) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => {
    root.render(node);
  });
  return {
    container,
    cleanup: () => {
      act(() => root.unmount());
      container.remove();
    },
  };
}

describe("markdownContent block rendering", () => {
  it("retains shared-parser heading levels, ordered starts and safe table breaks", () => {
    const html = renderToStaticMarkup(createElement(MarkdownContent, {
      content: "#### Four\n\n##### Five\n\n###### Six\n\n0. Zero\n1. One\n\n| A |\n|---|\n| first<br>second |",
    }));
    for (const level of [4, 5, 6]) expect(html).toContain(`<h${level}`);
    expect(html).toContain("start=\"0\"");
    expect(html).toContain("first<br/>second");
  });

  it("renders headings, lists, blockquotes, tables and breaks", () => {
    const html = renderToStaticMarkup(createElement(MarkdownContent, {
      content: [
        "## Second",
        "",
        "### Third",
        "",
        "1. one",
        "2. two",
        "",
        "> quoted",
        "",
        "| a | b |",
        "| :--- | ---: |",
        "| 1 | 2 |",
        "",
        "---",
        "",
        "hard  ",
        "break",
      ].join("\n"),
    }));
    expect(html).toContain("<h2");
    expect(html).toContain("<h3");
    expect(html).toContain("<ol");
    expect(html).toContain("<blockquote");
    expect(html).toContain("text-align:left");
    expect(html).toContain("text-align:right");
    expect(html).toContain("<hr");
    expect(html).toContain("<br");
  });

  it("renders task lists and loose lists with nested blocks", () => {
    const html = renderToStaticMarkup(createElement(MarkdownContent, {
      content: "- [ ] todo\n- [x] done\n- loose\n\n  nested paragraph",
    }));
    expect(html).toContain("type=\"checkbox\"");
    expect(html).toContain("nested paragraph");
  });

  it("renders italic and strong inline spans", () => {
    const html = renderToStaticMarkup(createElement(MarkdownContent, {
      content: "an *italic* and a **bold** span",
    }));
    expect(html).toContain("<em class=\"italic\">italic</em>");
    expect(html).toContain("<strong");
  });

  it("renders inline code, images and links", () => {
    const html = renderToStaticMarkup(createElement(MarkdownContent, {
      content: "some `code` and ![alt](https://x/y.png) and [site](https://example.com)",
    }));
    expect(html).toContain("<code");
    expect(html).toContain("<img");
    expect(html).toContain("href=\"https://example.com\"");
  });

  it("renders an inline file reference as a pending chip under SSR", () => {
    const html = renderToStaticMarkup(createElement(MarkdownContent, {
      content: "[report](/abs/report.md)",
      workspaceId: "w1",
    }));
    expect(html).toContain("report");
  });

  it("renders a local-file link in a remote transcript without a workspace", () => {
    const html = renderToStaticMarkup(createElement(RemoteAttachmentProvider, {
      value: { desktopId: "desk", sessionId: "sess" },
    }, createElement(MarkdownContent, { content: "[查看](/abs/pic.png)" })));
    expect(html).toContain("href=\"file:///abs/pic.png\"");
    expect(html).toContain("查看");
  });
});

describe("markdownContent reference resolution", () => {
  it.each(["https://example.com/report", "./report.md"])("resolves local images inside a link to %s", async (href) => {
    resolveReferencesMock.mockImplementation(async (_workspace, refs) => (refs as Array<{ targetId: string }>).map(ref => ({
      targetType: "file",
      targetId: ref.targetId,
      status: "resolved",
      data: { path: `/w/${ref.targetId}`, name: ref.targetId, insideWorkspace: true, relativePath: ref.targetId },
    })));
    const { container, cleanup } = mount(<MarkdownContent content={`[![chart](assets/linked.png)](${href})`} workspaceId={`linked-${href}`} />);
    await flushStore();
    await flushAsync();
    expect(container.querySelector("a img")?.getAttribute("src")).toBe("asset:/w/assets/linked.png");
    expect(container.querySelector("a button")).toBeNull();
    cleanup();
  });

  it("automatically loads resolved workspace-external images", async () => {
    prepareImagePreviewUrlMock.mockClear();
    resolveReferencesMock.mockResolvedValue([{
      targetType: "file",
      targetId: "/outside/a.png",
      status: "resolved",
      data: { path: "/outside/a.png", name: "a.png", insideWorkspace: false, relativePath: null },
    }]);
    const { container, cleanup } = mount(<MarkdownContent content="![outside](/outside/a.png)" workspaceId="outside-image" />);
    await flushStore();
    await flushAsync();
    expect(prepareImagePreviewUrlMock).toHaveBeenCalledWith("/outside/a.png");
    expect(container.querySelector("img")).not.toBeNull();
    cleanup();
  });

  it("resolves a file reference into a FileLink once the store resolves", async () => {
    resolveReferencesMock.mockResolvedValue([{
      targetType: "file",
      targetId: "/abs/report.md",
      status: "resolved",
      data: { path: "/abs/report.md", name: "report.md", insideWorkspace: false },
    }]);
    const { container, cleanup } = mount(createElement(MarkdownContent, {
      content: "[report](/abs/report.md)",
      workspaceId: "w-resolve",
    }));
    await flushStore();
    await flushAsync();
    const anchor = container.querySelector("a");
    expect(anchor?.getAttribute("href")).toBe("file:///abs/report.md");
    cleanup();
  });

  it("resolves a futureos-file block embed into a FileLink", async () => {
    resolveReferencesMock.mockResolvedValue([{
      targetType: "file",
      targetId: "/abs/embed.md",
      status: "resolved",
      data: { path: "/abs/embed.md", name: "embed.md", insideWorkspace: false },
    }]);
    const { container, cleanup } = mount(createElement(MarkdownContent, {
      content: "```futureos-file\nid: /abs/embed.md\n```",
      workspaceId: "w-embed",
    }));
    await flushStore();
    await flushAsync();
    expect(container.querySelector("a")?.getAttribute("href")).toBe("file:///abs/embed.md");
    cleanup();
  });

  it("resolves preview-mode file links against the previewed file", async () => {
    resolvePreviewLinkMock.mockResolvedValue({ path: "/w/dir/pic.md", name: "pic.md" });
    const { container, cleanup } = mount(createElement(MarkdownContent, {
      content: "[pic](dir/pic.md)",
      basePath: "/w/doc.md",
    }));
    await flushAsync();
    const anchor = container.querySelector("a");
    expect(anchor?.getAttribute("href")).toBe("file:///w/dir/pic.md");
    cleanup();
  });

  it("renders a workspace-relative local Markdown image", async () => {
    resolveReferencesMock.mockResolvedValue([{
      targetType: "file",
      targetId: "assets/pic.png",
      status: "resolved",
      data: { path: "/w/assets/pic.png", name: "pic.png", insideWorkspace: true, relativePath: "assets/pic.png" },
    }]);
    const { container, cleanup } = mount(createElement(MarkdownContent, {
      content: "![diagram](assets/pic.png)",
      workspaceId: "w-local-image",
    }));
    await flushStore();
    await flushAsync();
    expect(container.querySelector("img")?.getAttribute("src")).toBe("asset:/w/assets/pic.png");
    expect(prepareImagePreviewUrlMock).toHaveBeenCalledWith("/w/assets/pic.png");
    cleanup();
  });

  it("falls back to a chip when a resolved local image fails to load", async () => {
    resolveReferencesMock.mockResolvedValue([{
      targetType: "file",
      targetId: "assets/pic.png",
      status: "resolved",
      data: { path: "/w/assets/pic.png", name: "pic.png", insideWorkspace: true, relativePath: "assets/pic.png" },
    }]);
    const { container, cleanup } = mount(createElement(MarkdownContent, {
      content: "![diagram](assets/pic.png)",
      workspaceId: "w-local-image-fail",
    }));
    await flushStore();
    await flushAsync();
    const img = container.querySelector("img");
    expect(img).toBeTruthy();
    act(() => {
      img!.dispatchEvent(new Event("error"));
    });
    await flushAsync();
    expect(container.querySelector("img")).toBeNull();
    cleanup();
  });

  it("renders a local Markdown image relative to the previewed file", async () => {
    resolvePreviewLinkMock.mockResolvedValue({ path: "/w/assets/pic.png", name: "pic.png" });
    const { container, cleanup } = mount(createElement(MarkdownContent, {
      content: "![diagram](assets/pic.png)",
      basePath: "/w/doc.md",
    }));
    await flushAsync();
    await flushAsync();
    expect(container.querySelector("img")?.getAttribute("src")).toBe("asset:/w/assets/pic.png");
    cleanup();
  });

  it("shows a pending placeholder while the preview link resolves", () => {
    resolvePreviewLinkMock.mockReturnValue(new Promise(() => {}));
    const { container, cleanup } = mount(createElement(MarkdownContent, {
      content: "[pic](dir/pic.md)",
      basePath: "/w/doc.md",
    }));
    expect(container.textContent).toContain("pic");
    expect(container.querySelector("a")).toBeNull();
    cleanup();
  });
});
