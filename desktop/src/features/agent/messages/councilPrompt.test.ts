import { describe, expect, it } from "vitest";
import { splitCouncilPrompt } from "./councilPrompt";

const autonomy = "Resolve routine, reversible details within the user's goal, existing permissions and budget. Never infer consent from silence.";
const outcome = "Lead with the result the user can use, not a process log. No new authority is granted.";
const report = "For a report without a requested file format, use a ```html block with a <title>. Honor the requested format instead of substituting HTML.";

describe("splitCouncilPrompt", () => {
  it("keeps the task, acceptance criteria and unrecognized follow-up visible", () => {
    const task = "**Rust**\n- 一页介绍";
    const rest = "Acceptance: 中文\n另附参考资料";
    const result = splitCouncilPrompt([task, autonomy, outcome, report, rest].join("\n"));
    expect(result?.task).toBe(task);
    expect(result?.rest).toBe(rest);
    expect(result?.sections.map(s => s.key)).toEqual(["autonomy", "outcome", "report"]);
    expect(result?.sections[1]?.markdown).toBe("- Lead with the result the user can use, not a process log.\n- No new authority is granted.");
    expect(result?.sections[2]?.markdown).toContain("`<title>`");
  });

  it("recognizes read-only exploration without autonomy instructions", () => {
    const result = splitCouncilPrompt(`Compare\r\n${outcome}\r\nExplore and compare only. Do not implement, publish or change files.`);
    expect(result?.sections.map(s => s.key)).toEqual(["outcome", "explore"]);
  });

  it("leaves isolated, quoted and interrupted instructions alone", () => {
    expect(splitCouncilPrompt(`Translate\n${outcome}`)).toBeNull();
    expect(splitCouncilPrompt(`Explain\n~~~\n${autonomy}\n${outcome}\n~~~`)).toBeNull();
    expect(splitCouncilPrompt(`Task\n${autonomy}\nmy own text\n${outcome}`)).toBeNull();
  });
});
