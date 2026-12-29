import type { MobileAttachment } from "./types";

/** The composer and durable outbox must agree on which files a receipt covers. */
export function samePromptAttachments(left: MobileAttachment[], right: MobileAttachment[]): boolean {
  if (left.length !== right.length) return false;
  const keys = (items: MobileAttachment[]) =>
    items.map(item => JSON.stringify([item.localUri, item.name, item.transferSize])).sort();
  const other = keys(right);
  return keys(left).every((key, index) => key === other[index]);
}
