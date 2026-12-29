import { councilMark } from "@future-os/remote-protocol";
import { createLucideIcon } from "lucide-react";

// Keep the rail and settings monochrome. Only the reader styles the cover.
export const CouncilIcon = createLucideIcon("CouncilBrief", [
  ["path", { key: "pages", className: "cc-pages", d: councilMark.pages, strokeWidth: councilMark.stroke }],
  ["path", { key: "cover", className: "cc-cover", d: councilMark.cover, fill: "currentColor", fillRule: "evenodd", stroke: "none" }],
]);
