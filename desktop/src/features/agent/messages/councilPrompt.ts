// Council appends one paragraph per rule (host/src/council/dispatch.rs).
// History has no separate instructions field. Require the outcome paragraph
// and a second known rule; leave unfamiliar text and acceptance criteria visible.
const rules = {
  autonomy: ["Resolve routine, reversible details within the user's goal,", "Never infer consent from silence."],
  decisions: ["Ask the user before deciding on ", " if relevant and not already specified."],
  outcome: ["Lead with the result the user can use, not a process log.", "No new authority is granted."],
  delivery: ["One-time delivery. Finish the requested outcome in this run,", "Do not produce a success report on failure."],
  report: ["For a report without a requested file format,", "Honor the requested format instead of substituting HTML."],
  files: ["For a PDF or PowerPoint deliverable,", "Never run a converter outside your granted permissions."],
  estimate: ["For a single-choice comparison with known fixed and per-unit amounts only,", "Keep the choice self-contained without the calculator."],
  explore: ["Explore and compare only.", "Do not implement, publish or change files."],
} as const;

const keys = Object.keys(rules) as (keyof typeof rules)[];

function bullets(line: string) {
  return `- ${line.replace(/<title>/g, "`<title>`").replace(/```html/g, "```` ```html ````").replace(/\. (?=[A-Z])/g, ".\n- ")}`;
}

export function splitCouncilPrompt(content: string) {
  if (!content.includes(`\n${rules.outcome[0]}`))
    return null;
  const lines = content.split(/\r?\n/);
  const sections = [];
  for (let i = 1; i < lines.length; i++) {
    const line = lines[i]!;
    const key = keys.find(k => line.startsWith(rules[k][0]) && line.endsWith(rules[k][1]));
    if (!key) {
      if (sections.length)
        break;
      continue;
    }
    sections.push({ key, markdown: bullets(line), index: i });
  }
  if (sections.length < 2 || !sections.some(s => s.key === "outcome"))
    return null;
  const task = lines.slice(0, sections[0]!.index).join("\n");
  const rest = lines.slice(sections[sections.length - 1]!.index + 1).join("\n");
  if (!task.trim() || (task.match(/^\s*(?:```|~~~)/gm)?.length ?? 0) % 2)
    return null;
  return { task, sections, rest };
}
