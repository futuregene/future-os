import type { ComponentProps } from "react";
import type { Root } from "react-dom/client";
// @vitest-environment jsdom
import type { StoredThread, StoredWorkspace } from "../../integrations/storage/threadStore";
import type { ArchiveDialogState, ArchiveWorkspaceDialogState, BatchArchiveDialogState } from "./AppShellDialogs";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { setLanguage } from "../../i18n";
import { AppShellDialogs } from "./AppShellDialogs";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLDivElement;
type Setter<K extends keyof ComponentProps<typeof AppShellDialogs>> = NonNullable<
  ComponentProps<typeof AppShellDialogs>[K]
>;

let setters: {
  archive: Setter<"setArchiveDialog">;
  archiveWorkspace: Setter<"setArchiveWorkspaceDialog">;
  batchArchive: Setter<"setBatchArchiveDialog">;
  batchDelete: Setter<"setBatchDeleteDialog">;
  delete: Setter<"setDeleteDialog">;
  rename: Setter<"setRenameDialog">;
};

beforeEach(() => {
  setLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  setters = {
    archive: vi.fn<Setter<"setArchiveDialog">>(),
    archiveWorkspace: vi.fn<Setter<"setArchiveWorkspaceDialog">>(),
    batchArchive: vi.fn<Setter<"setBatchArchiveDialog">>(),
    batchDelete: vi.fn<Setter<"setBatchDeleteDialog">>(),
    delete: vi.fn<Setter<"setDeleteDialog">>(),
    rename: vi.fn<Setter<"setRenameDialog">>(),
  };
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

function thread(id: string, title: string): StoredThread {
  return { id, title, mode: "chat" } as StoredThread;
}

function workspace(id: string, name: string): StoredWorkspace {
  return { id, name } as StoredWorkspace;
}

function archive(over: Partial<ArchiveDialogState> = {}): ArchiveDialogState {
  return { cleanupNotice: false, error: null, members: 1, running: [], submitting: false, thread: thread("t-0", "Main conversation"), ...over };
}

function workspaceArchive(over: Partial<ArchiveWorkspaceDialogState> = {}): ArchiveWorkspaceDialogState {
  return { cleanupNotice: false, error: null, running: [], submitting: false, workspace: workspace("w-1", "future-os"), ...over };
}

function batchArchive(over: Partial<BatchArchiveDialogState> = {}): BatchArchiveDialogState {
  return { cleanupNotice: false, error: null, running: [], threads: [], submitting: false, ...over };
}

function render(dialogs: { archiveDialog?: ArchiveDialogState | null; archiveWorkspaceDialog?: ArchiveWorkspaceDialogState | null; batchArchiveDialog?: BatchArchiveDialogState | null } = {}) {
  act(() => root.render(
    <AppShellDialogs
      archiveDialog={dialogs.archiveDialog ?? null}
      archiveWorkspaceDialog={dialogs.archiveWorkspaceDialog ?? null}
      batchArchiveDialog={dialogs.batchArchiveDialog ?? null}
      batchDeleteDialog={null}
      deleteDialog={null}
      renameDialog={null}
      onOpenArchiveSettings={vi.fn()}
      onConfirmArchiveThread={vi.fn()}
      onConfirmArchiveWorkspace={vi.fn()}
      onConfirmBatchArchive={vi.fn()}
      onConfirmBatchDeleteThread={vi.fn()}
      onConfirmDeleteThread={vi.fn()}
      onConfirmRenameThread={vi.fn()}
      onGenerateTitle={vi.fn()}
      setArchiveDialog={setters.archive}
      setArchiveWorkspaceDialog={setters.archiveWorkspace}
      setBatchArchiveDialog={setters.batchArchive}
      setBatchDeleteDialog={setters.batchDelete}
      setDeleteDialog={setters.delete}
      setRenameDialog={setters.rename}
    />,
  ));
}

function dialog(title: string) {
  const found = [...container.querySelectorAll<HTMLElement>("[role=dialog]")].find(item => item.querySelector("h2")?.textContent === title);
  expect(found, `an open dialog titled "${title}"`).toBeTruthy();
  return found!;
}

function press(scope: HTMLElement, label: string) {
  const button = [...scope.querySelectorAll("button")].find(item => item.textContent?.trim() === label);
  expect(button, `a "${label}" control among ${[...scope.querySelectorAll("button")].map(item => item.textContent).join(" | ")}`).toBeTruthy();
  act(() => button!.click());
}

it("names the runs an archive waits on, the fork tree it carries, and keeps the conversation itself out of the list", () => {
  const main = thread("t-0", "Main conversation");
  render({
    archiveDialog: archive({
      members: 3,
      running: [main, thread("t-1", "First fork"), thread("t-2", "Second fork"), thread("t-3", "Third fork"), thread("t-4", "Fourth fork")],
      thread: main,
    }),
  });

  const prompt = dialog("This conversation is running");
  expect(prompt.textContent, "the fork tree is named first").toContain("The conversation and its 3 forked conversations will be archived together.");
  expect(prompt.textContent, "the waiting run is named too").toContain("5 conversation(s) are still running; finish or stop them before archiving.");
  const list = prompt.querySelector("[data-testid=archive-running-list]");
  expect(list?.textContent, "three runs are named and the rest counted").toContain("Third fork");
  expect(list?.textContent).toContain("and 1 more running");
  expect(list?.textContent, "the conversation the prompt is about is not listed again as a run").not.toContain("Main conversation");
  expect([...prompt.querySelectorAll("li")].filter(item => item.textContent === "Main conversation")).toHaveLength(0);
  expect(prompt.textContent, "the confirm says the run has to stop first").toContain("Stop and archive");
});

it("closes each archive prompt from its own Cancel control", () => {
  render({
    archiveDialog: archive({ running: [thread("t-1", "First fork")] }),
    archiveWorkspaceDialog: workspaceArchive({ running: [thread("t-2", "Second fork")] }),
    batchArchiveDialog: batchArchive({ running: [thread("t-3", "Third fork")], threads: [thread("t-3", "Third fork")] }),
  });

  const conversation = dialog("This conversation is running");
  press(conversation, "Cancel");
  expect(setters.archive).toHaveBeenCalledWith(null);

  const space = dialog("Conversations in this workspace are running");
  expect(space.textContent, "a workspace prompt names the workspace and its run count").toContain("\"future-os\" has 1 running conversations");
  press(space, "Cancel");
  expect(setters.archiveWorkspace).toHaveBeenCalledWith(null);

  const selection = dialog("Some selected conversations are running");
  expect(selection.textContent, "a batch prompt counts the runs among the selection").toContain("1 of the selected conversations are still running");
  press(selection, "Cancel");
  expect(setters.batchArchive).toHaveBeenCalledWith(null);
});

it("opens the archive settings from the cleanup notice and closes the prompt behind it", () => {
  const onOpenArchiveSettings = vi.fn();
  act(() => root.render(
    <AppShellDialogs
      archiveDialog={archive({ cleanupNotice: true })}
      archiveWorkspaceDialog={null}
      batchArchiveDialog={null}
      batchDeleteDialog={null}
      deleteDialog={null}
      renameDialog={null}
      onOpenArchiveSettings={onOpenArchiveSettings}
      onConfirmArchiveThread={vi.fn()}
      onConfirmArchiveWorkspace={vi.fn()}
      onConfirmBatchArchive={vi.fn()}
      onConfirmBatchDeleteThread={vi.fn()}
      onConfirmDeleteThread={vi.fn()}
      onConfirmRenameThread={vi.fn()}
      onGenerateTitle={vi.fn()}
      setArchiveDialog={setters.archive}
      setArchiveWorkspaceDialog={setters.archiveWorkspace}
      setBatchArchiveDialog={setters.batchArchive}
      setBatchDeleteDialog={setters.batchDelete}
      setDeleteDialog={setters.delete}
      setRenameDialog={setters.rename}
    />,
  ));

  const prompt = dialog("Archive this conversation?");
  expect(prompt.textContent, "the cleanup notice explains what is cleared").toContain("Command output and run replay will be cleared permanently.");
  expect(prompt.textContent, "the confirm carries the cleanup's own word").toContain("Archive and Clear Run Logs");

  press(prompt, "View Archive Settings");
  expect(setters.archive, "the prompt closes when its settings open").toHaveBeenCalledWith(null);
  expect(onOpenArchiveSettings).toHaveBeenCalledTimes(1);
});
