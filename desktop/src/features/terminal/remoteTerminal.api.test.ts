import type { TerminalInfo } from "./types";

import { describe, expect, it, vi } from "vitest";
import {
  createRemoteTerminal,
  listRemoteTerminals,
  remoteTerminalError,
  removeRemoteTerminal,
  updateRemoteTerminal,
} from "./remoteTerminal";

/**
 * The registry half of the remote terminal API: the calls the panel makes
 * before any transport exists.
 *
 * The wire shape is the contract with the paired host, so the assertions below
 * pin the *exact* request object — an omitted field and a field sent as
 * `undefined` are different messages on this route.
 */

const hoisted = vi.hoisted(() => ({ request: vi.fn() }));

vi.mock("../remote-peer/remotePeerClient", () => ({
  requestRemotePeer: (...args: unknown[]) => hoisted.request(...args),
}));

const request = hoisted.request;

function payloadOf(call = 0): unknown {
  return request.mock.calls[call]?.[1];
}

function codedRefusal(cause: unknown): { code: string | null; message: string } {
  const error = remoteTerminalError(cause) as { code?: string; message: string };
  return { code: error.code ?? null, message: error.message };
}

describe("listRemoteTerminals", () => {
  it("maps the host's rows and drops the ones it cannot address", async () => {
    request.mockResolvedValueOnce({
      terminals: [
        { cols: 100, cwd: "/home/me", exitCode: 3, id: "t-1", rows: 30, status: "exited", threadId: "th-1", title: "build" },
        { id: "" },
        "junk",
        null,
      ],
    });

    const listed = await listRemoteTerminals("desk-1", "sess-1");

    expect(listed, "an id-less row and non-object rows are not terminals").toHaveLength(1);
    expect(listed[0], "the wire carries no program or pid, and the panel keeps them empty").toEqual<TerminalInfo>({
      args: [],
      cols: 100,
      command: "",
      cwd: "/home/me",
      exitCode: 3,
      id: "t-1",
      pid: null,
      rows: 30,
      status: "exited",
      threadId: "th-1",
      title: "build",
    });
  });

  it("asks on the conversation's own session route", async () => {
    request.mockResolvedValueOnce({ terminals: [] });

    await listRemoteTerminals("desk-1", "sess-1");

    expect(request, "the list is scoped to the conversation the panel belongs to").toHaveBeenCalledWith(
      "desk-1",
      { sessionId: "sess-1", type: "terminal_list" },
      "sess-1",
    );
  });

  it("keeps the host's code when the list itself is refused", async () => {
    request.mockRejectedValueOnce(new Error("TERMINALS_UNSUPPORTED: this host runs no shells"));

    await expect(listRemoteTerminals("desk-1", "sess-1")).rejects.toMatchObject({
      code: "TERMINALS_UNSUPPORTED",
      message: "this host runs no shells",
    });
  });

  it("lists nothing when the host's answer carries no array", async () => {
    request.mockResolvedValueOnce({ terminals: "not an array" });

    await expect(listRemoteTerminals("desk-1", "sess-1")).resolves.toEqual([]);
  });

  it("keeps a running shell's missing exit code null rather than zero", async () => {
    request.mockResolvedValueOnce({ terminals: [{ id: "t-1" }] });

    const [only] = await listRemoteTerminals("desk-1", "sess-1");

    expect(only).toMatchObject({ cols: 0, exitCode: null, rows: 0, status: "running", title: "" });
  });
});

describe("createRemoteTerminal", () => {
  it("returns the shell the host created", async () => {
    request.mockResolvedValueOnce({ terminal: { cols: 80, id: "t-2", rows: 24, status: "running", title: "logs" } });

    const created = await createRemoteTerminal("desk-1", "sess-1", { cols: 80, rows: 24, title: "logs" });

    expect(created).toMatchObject({ cols: 80, id: "t-2", rows: 24, title: "logs" });
    expect(payloadOf(), "the create names the conversation it belongs to").toStrictEqual({
      cols: 80,
      rows: 24,
      sessionId: "sess-1",
      title: "logs",
      type: "terminal_create",
    });
  });

  it("omits a field the caller left unset instead of sending null", async () => {
    request.mockResolvedValueOnce({ terminal: { id: "t-2" } });

    await createRemoteTerminal("desk-1", "sess-1", {});

    expect([...Object.keys(payloadOf() as object)], "only the fields the caller set are on the wire").toEqual([
      "type",
      "sessionId",
    ]);
  });

  it("refuses a terminal the host returned without an id", async () => {
    request.mockResolvedValueOnce({ terminal: { title: "logs" } });

    await expect(createRemoteTerminal("desk-1", "sess-1", { title: "logs" })).rejects.toMatchObject({
      code: "REQUEST_FAILED",
      message: "the host returned no terminal",
    });
  });

  it("keeps the host's code on a refused create", async () => {
    request.mockRejectedValueOnce(new Error("TERMINAL_LIMIT: too many shells"));

    await expect(createRemoteTerminal("desk-1", "sess-1", {})).rejects.toMatchObject({
      code: "TERMINAL_LIMIT",
      message: "too many shells",
    });
  });
});

describe("updateRemoteTerminal", () => {
  it("sends only the title when that is all that changed", async () => {
    request.mockResolvedValueOnce({});

    await updateRemoteTerminal("desk-1", "t-1", { title: "renamed" });

    expect(payloadOf(), "a resize and a rename travel as separate patches").toStrictEqual({
      terminalId: "t-1",
      title: "renamed",
      type: "terminal_update",
    });
    expect(request.mock.calls[0]?.[2], "the update rides the list route").toBe("list");
  });

  it("sends both numbers of a resize", async () => {
    request.mockResolvedValueOnce({});

    await updateRemoteTerminal("desk-1", "t-1", { cols: 120, rows: 40 });

    expect(payloadOf()).toStrictEqual({ cols: 120, rows: 40, terminalId: "t-1", type: "terminal_update" });
  });

  it("sends a bare update when the patch is empty", async () => {
    request.mockResolvedValueOnce({});

    await updateRemoteTerminal("desk-1", "t-1", {});

    expect(payloadOf()).toStrictEqual({ terminalId: "t-1", type: "terminal_update" });
  });

  it("keeps the host's code on a refused update", async () => {
    request.mockRejectedValueOnce(new Error("TERMINAL_NOT_FOUND: t-1 is gone"));

    expect(codedRefusal(await updateRemoteTerminal("desk-1", "t-1", { cols: 1, rows: 1 }).catch(cause => cause))).toEqual({
      code: "TERMINAL_NOT_FOUND",
      message: "t-1 is gone",
    });
  });
});

describe("removeRemoteTerminal", () => {
  it("deletes on the list route with the terminal's id", async () => {
    request.mockResolvedValueOnce({});

    await expect(removeRemoteTerminal("desk-1", "t-1")).resolves.toBeUndefined();

    expect(request).toHaveBeenCalledWith("desk-1", { terminalId: "t-1", type: "terminal_delete" }, "list");
  });

  it("keeps the host's code on a refused delete", async () => {
    request.mockRejectedValueOnce(new Error("REQUEST_FAILED: host unreachable"));

    await expect(removeRemoteTerminal("desk-1", "t-1")).rejects.toMatchObject({ code: "REQUEST_FAILED" });
  });
});
