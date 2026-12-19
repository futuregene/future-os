// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { probeLegacyReceipt, probeMark, probeOn, probeRows, probeStart } from "./sendTiming";

const prompt = vi.fn(async () => ({ sessionId: "s", threadId: "t" }));
const receipt = vi.fn(async () => null);

vi.mock("./remotePeerClient", () => ({
  promptRemoteConversation: (...args: unknown[]) => prompt(...(args as [])),
  getRemotePromptReceipt: (...args: unknown[]) => receipt(...(args as [])),
  continueRemoteRun: vi.fn(),
}));

beforeEach(() => {
  localStorage.clear();
  prompt.mockClear();
  receipt.mockClear();
});

it("is silent, and records nothing, unless the flag is set", () => {
  probeStart();
  probeMark("hidden");
  expect(probeOn()).toBe(false);
  expect(probeRows()).toEqual([]);
});

it("records marks relative to the press once switched on", () => {
  localStorage.setItem("future.sendTiming", "1");
  probeStart();
  probeMark("send-now");
  probeMark("ack", "session=yes");
  const rows = probeRows();
  expect(rows.map(row => row.name)).toEqual(["press", "send-now", "ack"]);
  expect(rows[2]!.extra).toBe("session=yes");
  expect(rows.every(row => row.at >= 0)).toBe(true);
});

it("switches the outbox back to asking for a receipt first", async () => {
  const { sendRemotePrompt } = await import("./remotePromptOutbox");
  localStorage.setItem("future.sendTiming", "1");

  localStorage.removeItem("future.sendTiming.legacyReceipt");
  await sendRemotePrompt("d", "s", {
    text: "b",
    attachments: [],
    workspaceId: null,
    freshModelId: null,
    freshThinkingLevel: null,
  });
  expect(receipt).not.toHaveBeenCalled();

  localStorage.setItem("future.sendTiming.legacyReceipt", "1");
  expect(probeLegacyReceipt()).toBe(true);
  await sendRemotePrompt("d", "s", {
    text: "a",
    attachments: [],
    workspaceId: null,
    freshModelId: null,
    freshThinkingLevel: null,
  });
  expect(receipt).toHaveBeenCalledTimes(1);
});
