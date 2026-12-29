import { describe, expect, it } from "vitest";
import { splitTaskPrompt } from "./taskEnvelope";

const header = [
  "task: PR | 合并 [dev] | id: tsk_a123 | prompt-version: 59",
  "run: kind=main | due=2026-12-29T17:15:41.273+08:00",
  "trigger: {\"mode\":\"interval\",\"every_minutes\":60}",
  "run settings: cwd=/work | timezone=Asia/Shanghai | session=new",
].join("\n");
const prompt = "**Check**\n\n```bash\ndate\n```\n\nCompletion contract:\nKeep this example.";
const envelope = `── future_tasks_run_envelope_v1 ──\n${header}\n\nInstruction:\n${prompt}\n\nCompletion contract:\n- Close with a short report.\n`;

describe("splitTaskPrompt", () => {
  it("keeps Markdown and embedded headings intact and links by id, not name", () => {
    expect(splitTaskPrompt(envelope)).toEqual({
      id: "tsk_a123",
      name: "PR | 合并 [dev]",
      header,
      prompt,
      contract: "- Close with a short report.\n",
    });
  });

  it("leaves ordinary, quoted, incomplete and unknown messages alone", () => {
    expect(splitTaskPrompt(prompt)).toBeNull();
    expect(splitTaskPrompt(`Example:\n${envelope}`)).toBeNull();
    expect(splitTaskPrompt(envelope.slice(0, envelope.indexOf("Completion contract:")))).toBeNull();
    expect(splitTaskPrompt(envelope.replace("_v1", "_v2"))).toBeNull();
    expect(splitTaskPrompt(envelope.replace("tsk_a123", "invalid"))).toBeNull();
  });
});
