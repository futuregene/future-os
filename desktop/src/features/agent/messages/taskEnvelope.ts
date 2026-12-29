import { createContext } from "react";

export const OpenTaskContext = createContext<((id: string) => void) | null>(null);

// Mirror compose_run_prompt in orchestration/tasks/src/kernel.rs. Only split
// complete envelopes; older formats and truncated history stay readable as-is.
const marker = "── future_tasks_run_envelope_v1 ──\n";
const instruction = "\n\nInstruction:\n";
const contract = "\n\nCompletion contract:\n";

export function splitTaskPrompt(text: string) {
  if (!text.startsWith(marker))
    return null;
  const start = text.indexOf(instruction);
  const end = text.lastIndexOf(contract);
  if (start < 0 || end <= start + instruction.length || !text.slice(end + contract.length).trim())
    return null;
  const header = text.slice(marker.length, start);
  const match = /^task: (.+) \| id: (tsk_[\w-]+) \| prompt-version: \d+\nrun: kind=(?:main|manual|chain)[^\n]*\ntrigger: .+\nrun settings: .+$/.exec(header);
  if (!match?.[1] || !match[2])
    return null;
  return {
    name: match[1],
    id: match[2],
    header,
    prompt: text.slice(start + instruction.length, end),
    contract: text.slice(end + contract.length),
  };
}
