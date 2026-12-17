// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { PILL_ATTR, serialize } from "./mentionDom";

/**
 * A choice pill whose stored answer cannot be read back.
 *
 * The pill's `data-choice` is written by the build that drew it and parsed by
 * whatever build is running now, so an older pill (or a paste out of another
 * window) can carry an answer this build does not understand. Sending nothing
 * would silently drop what the reader picked, so the pill's own visible label is
 * what leaves the editor — the one thing both builds agree on.
 */

function editorWithPill(answer: string, label: string) {
  const editor = document.createElement("div");
  const pill = document.createElement("span");
  pill.setAttribute(PILL_ATTR, "choice");
  pill.setAttribute("data-choice", answer);
  pill.textContent = label;
  editor.appendChild(pill);
  return editor;
}

describe("serialising a choice pill", () => {
  it("falls back to the pill's label when its stored answer is unreadable", () => {
    const editor = editorWithPill("{ not json", "重画森林图");
    expect(serialize(editor).trim()).toBe("重画森林图");
  });

  it("keeps a pill with no stored answer at all readable as its label", () => {
    const editor = document.createElement("div");
    const pill = document.createElement("span");
    pill.setAttribute(PILL_ATTR, "choice");
    pill.textContent = "补一张实验流程图";
    editor.appendChild(pill);
    expect(serialize(editor).trim()).toBe("补一张实验流程图");
  });
});
