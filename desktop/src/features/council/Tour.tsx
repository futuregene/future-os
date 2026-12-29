import type { CouncilChat } from "@future-os/remote-protocol";
import { councilTour } from "@future-os/remote-protocol";
import { ArrowRight, Check } from "lucide-react";
import { useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { BriefState } from "./BriefState";
import { chatMode } from "./chat";

const chatTour = { legacy: "chat.legacyTour", automatic: "chat.tourBody", routing: "chat.routingTour" } as const;

const targets = {
  start: ".cc-brand",
  compose: ".cc-footer .cc-compose",
  brief: "[data-tip=today]",
  project: "[data-tip=projects]",
  watch: "[data-tip=results]",
  more: "[data-tip=settings]",
};

// The spotlight is relative to the Council pane, not the window. Sidebar
// resizing and narrow windows can move the nav to a second row.
function position(layer: HTMLElement, target: HTMLElement, ring: HTMLElement, card: HTMLElement) {
  const bounds = layer.getBoundingClientRect();
  const rect = target.getBoundingClientRect();
  const cx = (rect.left + rect.right) / 2 - bounds.left;
  const x = Math.max(3, rect.left - bounds.left - 5);
  const y = Math.max(3, rect.top - bounds.top - 5);
  const bottom = Math.min(bounds.height - 3, rect.bottom - bounds.top + 5);
  const above = y > bounds.height - bottom;
  const room = above ? y : bounds.height - bottom;
  const width = card.offsetWidth;
  const left = Math.max(12, Math.min(cx - width / 2, bounds.width - width - 12));
  const arrow = Math.max(22, Math.min(cx - left, width - 22));
  Object.assign(ring.style, {
    left: `${x}px`,
    top: `${y}px`,
    height: `${bottom - y}px`,
    width: `${Math.min(rect.right - bounds.left + 5, bounds.width - 3) - x}px`,
  });
  card.dataset.side = above ? "above" : "below";
  card.style.setProperty("--tip-arrow", `${arrow}px`);
  card.style.setProperty("--tip-height", `${Math.max(0, room - 30)}px`);
  card.style.left = `${left}px`;
  card.style.top = above ? "auto" : `${bottom + 15}px`;
  card.style.bottom = above ? `${bounds.height - y + 15}px` : "auto";
}

/** Like the Apps guide, but don't allow a click through to a real submission. */
export function Tour({ close, chat }: { close: () => void; chat?: CouncilChat }) {
  const { t, i18n } = useTranslation("council");
  const [index, setIndex] = useState(0);
  const steps = councilTour(i18n.language.startsWith("zh"));
  const step = steps[index]!;
  const composing = step.key === "compose" && chat;
  const last = index === steps.length - 1;
  const titleId = useId();
  const layerRef = useRef<HTMLDivElement>(null);
  const ringRef = useRef<HTMLDivElement>(null);
  const cardRef = useRef<HTMLDivElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => {
    const layer = layerRef.current!;
    const root = layer.parentElement!;
    const ring = ringRef.current!;
    const card = cardRef.current!;
    const anchor = root.querySelector<HTMLElement>(targets[step.key])!;
    const footer = anchor.closest<HTMLElement>(".cc-footer");
    const offset = footer?.scrollTop;
    if (footer)
      footer.scrollTop = footer.scrollHeight;
    // A visible question is more useful than a tab. With an empty inbox,
    // another tab or a scrolled list, point at the always-present entry.
    const measure = () => {
      const question = step.key === "brief" && root.querySelector<HTMLElement>(".cc-task[data-tone=decision]");
      let target = anchor;
      if (question) {
        const r = question.getBoundingClientRect();
        const clip = question.closest(".cc-scroll")!.getBoundingClientRect();
        if (r.height > 0 && r.top >= clip.top && r.bottom <= clip.bottom && layer.clientHeight - r.height > 510)
          target = question;
      }
      position(layer, target, ring, card);
    };
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(layer);
    observer?.observe(anchor);
    observer?.observe(root.querySelector(".cc-bar")!);
    window.addEventListener("resize", measure);
    titleRef.current!.focus({ preventScroll: true });
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
      if (footer)
        footer.scrollTop = offset!;
    };
  }, [step.key]);
  const next = () => last ? close() : setIndex(index + 1);
  const back = () => setIndex(Math.max(0, index - 1));
  return (
    <div
      className="cc-tour"
      data-step={step.key}
      ref={layerRef}
      onKeyDown={(e) => {
        if (e.nativeEvent.isComposing)
          return;
        if (e.key === "ArrowRight")
          next();
        if (e.key === "ArrowLeft")
          back();
        if (e.key === "Tab") {
          const buttons = cardRef.current!.querySelectorAll<HTMLButtonElement>("button:not(:disabled)");
          const first = buttons[0]!;
          const end = buttons[buttons.length - 1]!;
          if (e.shiftKey && (e.target === first || e.target === titleRef.current)) {
            e.preventDefault();
            end.focus();
          }
          else if (!e.shiftKey && e.target === end) {
            e.preventDefault();
            first.focus();
          }
        }
      }}
    >
      <div className="cc-tour-ring" ref={ringRef} aria-hidden="true" />
      <div className="cc-tour-tip" ref={cardRef} role="dialog" aria-labelledby={titleId} aria-describedby={`${titleId}-body`}>
        <div className="cc-tour-inner" key={step.key}>
          <div className="cc-row">
            <small>{t("tour.position", { n: index + 1, total: steps.length })}</small>
            <div className="cc-progress" aria-hidden="true">{steps.map((page, i) => <span key={page.key} className={i <= index ? "cc-filled" : ""} />)}</div>
            <button type="button" className="cc-end" onClick={close}>{t("tour.skip")}</button>
          </div>
          <h3 ref={titleRef} id={titleId} tabIndex={-1}>{composing ? t("chat.tourTitle") : step.title}</h3>
          {step.key === "brief" && (
            <div className="cc-row cc-tour-key">
              <BriefState tone="decision" />
              <BriefState tone="invite" />
              <BriefState tone="verified" />
            </div>
          )}
          <p id={`${titleId}-body`}>{composing ? t(chatTour[chatMode(chat)]) : step.body}</p>
          <div className="cc-row">
            {index > 0 && <button type="button" onClick={back}>{t("tour.previous")}</button>}
            <button className="cc-primary cc-end" type="button" onClick={next}>
              {t(last ? "tour.done" : "tour.next")}
              {last ? <Check size={16} /> : <ArrowRight size={16} />}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
