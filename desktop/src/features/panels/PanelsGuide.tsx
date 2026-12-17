import type { RefObject } from "react";
import type { PanelsGuideStep } from "./panelsGuideState";
import { useCallback, useEffect, useId, useLayoutEffect, useReducer, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { cn } from "../../lib/cn";

interface Box {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

function readBox(rect: DOMRect): Box {
  return { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom };
}

function sameBox(a: Box | null, b: Box | null): boolean {
  if (a === b)
    return true;
  if (!a || !b)
    return false;
  return a.left === b.left && a.top === b.top && a.right === b.right && a.bottom === b.bottom;
}

const CARD_WIDTH = 320;
const GUTTER = 16;
const GAP = 12;

/**
 * A small first-run tour: a spotlight around one control on screen plus a card
 * explaining it, with Back / Next / Skip.
 *
 * The overlay never blocks pointer events (the spotlight is `pointer-events:
 * none` and the dim is its own box-shadow), so a step can point at a control
 * and let the reader click it if they want — the panel tour relies on that to
 * let someone pick an element while the card is still up. Escape ends the tour
 * like Skip.
 */
export function PanelsGuide({
  rootRef,
  steps,
  onDone,
  onStepChange,
}: {
  rootRef: RefObject<HTMLElement | null>;
  steps: PanelsGuideStep[];
  /** `completed` is false when the reader skipped or pressed Escape. */
  onDone: (completed: boolean) => void;
  onStepChange?: (index: number) => void;
}) {
  const { t } = useTranslation("panels");
  const [index, setIndex] = useState(0);
  const [box, setBox] = useState<Box | null>(null);
  const [card, setCard] = useState<{ left: number; top: number } | null>(null);
  const [, rerender] = useReducer((value: number) => value + 1, 0);
  const cardRef = useRef<HTMLDivElement | null>(null);
  const titleId = useId();
  const step = steps[Math.min(index, steps.length - 1)];
  const total = steps.length;

  useEffect(() => {
    onStepChange?.(index);
  }, [index, onStepChange]);

  // Bring an off-screen anchor into view when the step changes.
  const scrolledStepRef = useRef(-1);
  useEffect(() => {
    if (scrolledStepRef.current === index)
      return;
    scrolledStepRef.current = index;
    const root = rootRef.current;
    const element = step?.target && root ? root.querySelector<HTMLElement>(step.target) : null;
    if (!element || typeof element.scrollIntoView !== "function")
      return;
    const rect = element.getBoundingClientRect();
    if (rect.top < 0 || rect.bottom > window.innerHeight)
      element.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [index, rootRef, step]);

  useEffect(() => {
    const bump = () => rerender();
    window.addEventListener("resize", bump);
    document.addEventListener("scroll", bump, true);
    return () => {
      window.removeEventListener("resize", bump);
      document.removeEventListener("scroll", bump, true);
    };
  }, []);

  // Measured after every render (and on scroll/resize): anchors and the
  // composer appear or move as the parent reacts to the guide's step change.
  // The no-dependency form is deliberate — the update is guarded by value
  // comparisons above, so it settles after at most one extra render.
  // eslint-disable-next-line react/exhaustive-deps
  useLayoutEffect(() => {
    const root = rootRef.current;
    const element = step?.target && root ? root.querySelector<HTMLElement>(step.target) : null;
    const nextBox = element ? readBox(element.getBoundingClientRect()) : null;
    if (!sameBox(box, nextBox))
      setBox(nextBox);

    const cardEl = cardRef.current;
    const height = cardEl?.offsetHeight ?? 0;
    const viewportWidth = window.innerWidth;
    const viewportHeight = window.innerHeight;
    let nextCard: { left: number; top: number };
    if (nextBox) {
      const left = Math.max(GUTTER, Math.min(nextBox.left, viewportWidth - CARD_WIDTH - GUTTER));
      const below = nextBox.bottom + GAP;
      const above = nextBox.top - GAP - height;
      let top: number;
      if (below + height <= viewportHeight - GUTTER)
        top = below;
      else if (above >= GUTTER)
        top = above;
      else
        top = Math.max(GUTTER, Math.min(viewportHeight - height - GUTTER, below));
      nextCard = { left, top };
    }
    else {
      nextCard = {
        left: Math.max(GUTTER, (viewportWidth - CARD_WIDTH) / 2),
        top: Math.max(GUTTER, (viewportHeight - height) / 2),
      };
    }
    if (!card || Math.abs(card.left - nextCard.left) > 0.5 || Math.abs(card.top - nextCard.top) > 0.5)
      setCard(nextCard);
  });

  const finish = useCallback((completed: boolean) => {
    setIndex(0);
    onDone(completed);
  }, [onDone]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" && event.key !== "Esc")
        return;
      event.preventDefault();
      event.stopPropagation();
      finish(false);
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [finish]);

  if (!step)
    return null;

  const last = index >= total - 1;

  return createPortal(
    <div className="pointer-events-none fixed inset-0 z-80" data-testid="panels-guide-layer">
      {box
        ? (
            <div
              aria-hidden
              className="pointer-events-none fixed rounded-xl border-2 border-accent transition-all duration-200"
              data-testid="panels-guide-spotlight"
              style={{
                left: Math.round(box.left - 6),
                top: Math.round(box.top - 6),
                width: Math.round(box.right - box.left + 12),
                height: Math.round(box.bottom - box.top + 12),
                boxShadow: "0 0 0 9999px rgba(0, 0, 0, 0.38)",
              }}
            />
          )
        : <div aria-hidden className="pointer-events-none fixed inset-0 bg-black/38" />}
      <div
        aria-labelledby={titleId}
        aria-modal="false"
        className={cn(
          "pointer-events-auto fixed z-81 rounded-xl border border-line bg-surface p-3.5 shadow-panel",
        )}
        data-guide-step={index}
        data-testid="panels-guide"
        ref={cardRef}
        role="dialog"
        style={{
          left: card?.left ?? GUTTER,
          top: card?.top ?? GUTTER,
          width: CARD_WIDTH,
          visibility: card ? "visible" : "hidden",
        }}
      >
        <div className="flex items-center justify-between gap-2">
          <span className="text-[11px] font-medium tabular-nums text-ink-muted">
            {t("guide.step", { current: index + 1, total })}
          </span>
          <button
            className="rounded px-1.5 py-0.5 text-[11px] text-ink-muted transition-colors hover:bg-surface-subtle hover:text-ink"
            data-testid="panels-guide-skip"
            onClick={() => finish(false)}
            type="button"
          >
            {t("guide.skip")}
          </button>
        </div>
        <h3 className="mt-1 text-sm font-semibold text-ink" id={titleId}>{step.title}</h3>
        <p className="mt-1 text-xs leading-5 text-ink-soft">{step.body}</p>
        <div className="mt-3 flex items-center justify-between gap-2">
          <Button
            disabled={index === 0}
            data-testid="panels-guide-prev"
            onClick={() => setIndex(value => Math.max(0, value - 1))}
            size="xs"
            variant="secondary"
          >
            {t("guide.back")}
          </Button>
          <Button
            data-testid="panels-guide-next"
            onClick={() => {
              if (last)
                finish(true);
              else
                setIndex(value => value + 1);
            }}
            size="xs"
            variant="primary"
          >
            {last ? t("guide.done") : t("guide.next")}
          </Button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
