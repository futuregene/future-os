import type { CouncilAnchor } from "@future-os/remote-protocol";
import { councilEntirePage } from "@future-os/remote-protocol";
import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

export interface Pick {
  anchor: CouncilAnchor;
  index?: number;
  comment: string;
}

// Keep typing in the trusted parent, never in the delivered HTML. Measure the
// actual page (which can be centered or much taller than its scrollport).
export function ReviewPopover({ pick, number, onSave, onCancel }: {
  pick: Pick;
  number: number;
  onSave: (text: string) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation("council");
  const [text, setText] = useState(pick.comment);
  const boxRef = useRef<HTMLDivElement>(null);
  const markRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const { anchor } = pick;
  const whole = councilEntirePage(anchor);

  useLayoutEffect(() => {
    const box = boxRef.current!;
    const mark = markRef.current!;
    const main = box.parentElement!;
    const page = main.querySelector<HTMLElement>(".cc-page-stage, .cc-report-annotate");
    const scroll = main.closest<HTMLElement>(".cc-scroll");
    const panel = main.parentElement?.querySelector<HTMLElement>(".cc-arev-panel");
    if (!page)
      return;
    const position = (reveal = false) => {
      const r = page.getBoundingClientRect();
      const origin = main.getBoundingClientRect();
      const viewport = scroll?.getBoundingClientRect();
      const top = Math.max(0, viewport?.top ?? 0) + 8;
      const bottom = Math.min(window.innerHeight, viewport?.bottom ?? Infinity, panel?.getBoundingClientRect().top ?? Infinity) - 8;
      const left = r.left + r.width * anchor.x;
      const y = r.top + r.height * anchor.y;
      const w = r.width * anchor.width;
      const h = r.height * anchor.height;
      const height = box.offsetHeight;
      const width = box.offsetWidth;
      const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));
      if (reveal && scroll && !whole && r.height && (y < top || y + Math.min(h, 24) > bottom)) {
        scroll.scrollTop += y - top - Math.max(12, (bottom - top - height) / 2);
        position();
        return;
      }
      Object.assign(mark.style, { top: `${y - origin.top}px`, left: `${left - origin.left}px`, width: `${w}px`, height: `${h}px` });
      let x = left;
      let target = y + h + 10;
      if (whole) {
        target = bottom - height;
        x = origin.left + (origin.width - width) / 2;
      }
      else if (target + height > bottom) {
        if (y - height - 10 >= top) {
          target = y - height - 10;
        }
        else {
          x = left + w + width + 12 < origin.right ? left + w + 12 : left - width - 12;
          target = y;
        }
      }
      box.style.left = `${clamp(x - origin.left, 0, origin.width - width)}px`;
      box.style.top = `${clamp(target, Math.max(top, origin.top), Math.min(bottom, origin.bottom) - height) - origin.top}px`;
    };
    const refresh = () => position();
    position(true);
    inputRef.current?.focus({ preventScroll: true });
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(refresh);
    observer?.observe(page);
    observer?.observe(box);
    if (panel)
      observer?.observe(panel);
    window.addEventListener("resize", refresh);
    scroll?.addEventListener("scroll", refresh);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", refresh);
      scroll?.removeEventListener("scroll", refresh);
    };
  }, [anchor, whole]);

  return (
    <>
      <div ref={markRef} aria-hidden="true" className={anchor.width || anchor.height ? "cc-pick-target" : "cc-pick-target is-point"} hidden={whole} />
      <div
        role="dialog"
        className="cc-pick"
        aria-label={t("margins.comment", { n: number })}
        ref={boxRef}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.nativeEvent.isComposing)
            return;
          if (event.key === "Escape") {
            event.preventDefault();
            onCancel();
          }
          if ((event.ctrlKey || event.metaKey) && event.key === "Enter" && text.trim()) {
            event.preventDefault();
            onSave(text.trim());
          }
        }}
      >
        <div className="cc-pick-location">
          <span className="cc-arev-num">{number}</span>
          <span dir="auto">{anchor.quote || (whole ? t("margins.general") : anchor.selector ? t("margins.htmlLoc") : t("margins.pageLoc", { page: anchor.page }))}</span>
        </div>
        <textarea
          ref={inputRef}
          rows={3}
          value={text}
          maxLength={600}
          aria-label={t("margins.comment", { n: number })}
          placeholder={t("margins.commentHint")}
          onChange={e => setText(e.target.value)}
        />
        <div className="cc-pick-buttons">
          <button type="button" className="cc-sub" onClick={onCancel}>{t("margins.cancel")}</button>
          <button type="button" className="cc-primary cc-pick-save" disabled={!text.trim()} onClick={() => onSave(text.trim())}>
            {pick.index === undefined ? t("margins.add") : t("margins.save")}
          </button>
        </div>
      </div>
    </>
  );
}
