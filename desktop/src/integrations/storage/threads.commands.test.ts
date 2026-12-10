import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  archiveThreadTree,
  archiveWorkspace,
  batchArchiveThreads,
  listActiveThreads,
  listPinnedThreads,
  listPinnedWorkspaces,
  listThreadsPage,
  listWorkspacesPage,
  restoreThreadTree,
  restoreWorkspace,
  searchThreads,
  setForegroundThread,
  workspaceDeleteSummary,
} from "./threads";

/**
 * The thin command wrappers: each is one `invoke` with a host-side command name
 * and an argument object.
 *
 * Nothing here is clever, and that is exactly why it is tested as a table: a
 * renamed command or a field the host reads under another key fails silently in
 * production (the host answers "unknown command" far from the caller), and the
 * table makes the wire contract readable in one place.
 */

const invokeMock = vi.fn<(cmd: string, args?: unknown) => Promise<unknown>>();

vi.mock("../tauri/invoke", () => ({
  invokeCommand: (cmd: string, args?: unknown) => invokeMock(cmd, args),
}));
vi.mock("./historyTransfer", async () => ({
  readHistoryTransfer: vi.fn(),
  TAIL_WAIT_MS: 0,
}));

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue({});
});

interface Case {
  /** What the caller asks for, in words. */
  what: string;
  run: () => Promise<unknown>;
  command: string;
  args?: unknown;
}

const CASES: Case[] = [
  {
    args: { deleteScope: "archived", workspaceId: "w-1" },
    command: "workspace_delete_summary",
    run: () => workspaceDeleteSummary("w-1", "archived"),
    what: "a delete summary is scoped to the workspace and the scope asked for",
  },
  {
    args: { workspaceId: "w-1" },
    command: "archive_workspace",
    run: () => archiveWorkspace("w-1"),
    what: "archiving names one workspace",
  },
  {
    args: { workspaceId: "w-1" },
    command: "restore_workspace",
    run: () => restoreWorkspace("w-1"),
    what: "restoring names one workspace",
  },
  {
    args: { archived: true, cursor: "c-1", limit: 20 },
    command: "list_workspaces_page",
    run: () => listWorkspacesPage(true, "c-1", 20),
    what: "a page carries the shelf, the cursor and the size",
  },
  {
    args: { archived: false, cursor: null, limit: 50 },
    command: "list_workspaces_page",
    run: () => listWorkspacesPage(false),
    what: "the defaults are the active shelf, no cursor and fifty rows",
  },
  {
    command: "list_pinned_workspaces",
    run: () => listPinnedWorkspaces(),
    what: "the pinned workspaces are asked for whole",
  },
  {
    args: { threadId: null },
    command: "set_foreground_thread",
    run: () => setForegroundThread(null),
    what: "clearing the foreground conversation is an explicit null",
  },
  {
    args: { threadId: "t-1" },
    command: "set_foreground_thread",
    run: () => setForegroundThread("t-1"),
    what: "the foreground conversation is named by id",
  },
  {
    args: { scope: "workspace" },
    command: "list_pinned_threads",
    run: () => listPinnedThreads("workspace"),
    what: "pinned conversations are asked for per scope",
  },
  {
    args: { cursor: null, limit: 50, scope: "recent" },
    command: "list_threads_page",
    run: () => listThreadsPage("recent"),
    what: "a page of conversations carries its scope, a null cursor and the page size",
  },
  {
    command: "list_active_threads",
    run: () => listActiveThreads(),
    what: "the running conversations are asked for with no arguments",
  },
  {
    args: { limit: 100, query: "notes" },
    command: "search_threads",
    run: () => searchThreads("notes"),
    what: "a search carries its query and a wide default limit",
  },
  {
    args: { limit: 7, query: "notes" },
    command: "search_threads",
    run: () => searchThreads("notes", 7),
    what: "a search limit the caller set wins over the default",
  },
  {
    args: { threadId: "t-1" },
    command: "archive_thread_tree",
    run: () => archiveThreadTree("t-1"),
    what: "a tree is archived by its root id",
  },
  {
    args: { threadId: "t-1" },
    command: "restore_thread_tree",
    run: () => restoreThreadTree("t-1"),
    what: "a tree is restored by its root id",
  },
  {
    args: { threadIds: ["t-1", "t-2"] },
    command: "batch_archive_threads",
    run: () => batchArchiveThreads(["t-1", "t-2"]),
    what: "a batch archive carries the whole selection",
  },
];

describe("the storage command wrappers", () => {
  it.each(CASES)("$what", async ({ what, run, command, args }) => {
    invokeMock.mockResolvedValueOnce({ marker: command });

    const answer = await run();

    expect(invokeMock, `"${what}" runs the host's \`${command}\``).toHaveBeenCalledWith(command, args);
    expect(answer, "the wrapper hands the host's answer back untouched").toEqual({ marker: command });
  });
});
