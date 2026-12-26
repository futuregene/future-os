import { councilTour } from "@future-os/remote-protocol";
import { ArrowLeft, ArrowRight, Check, Clock3, FileText, FolderOpen, Split, Stamp } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Landscape } from "./Briefs";

const icons = { start: FileText, brief: Split, project: FolderOpen, watch: Clock3, result: Stamp };

/** One illustrated example at a time. The reader, not a timer, turns pages. */
export function Tour({ close }: { close: () => void }) {
  const { t, i18n } = useTranslation("council");
  const [index, setIndex] = useState(0);
  const steps = councilTour(i18n.language.startsWith("zh"));
  const step = steps[index]!;
  const Icon = icons[step.key];
  const last = index === steps.length - 1;
  const headingRef = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => {
    headingRef.current?.focus({ preventScroll: true });
  }, [index]);
  return (
    <div className="cc-scroll cc-tour" data-step={step.key} key={step.key}>
      <section className="cc-wrap cc-tight cc-panel" aria-label={t("tour.open")}>
        <div className="cc-row">
          <small>{t("tour.position", { n: index + 1, total: steps.length })}</small>
          <div className="cc-progress" aria-hidden="true">{steps.map((page, i) => <span key={page.key} className={i <= index ? "cc-filled" : ""} />)}</div>
          <button className="cc-end" type="button" onClick={close}>{t("tour.skip")}</button>
        </div>
        <div className="cc-story">
          <div className="cc-paper-scene">
            <Landscape />
            <div className="cc-illustration" aria-hidden="true">
              <span />
              <span />
              <Icon size={48} strokeWidth={1.4} />
              <Check size={20} />
            </div>
            <div className="cc-example">
              <small>{t("tour.example")}</small>
              <b>{step.example}</b>
              <small>{step.action}</small>
            </div>
          </div>
          <div>
            <h1 tabIndex={-1} ref={headingRef}>{step.title}</h1>
            <p>{step.body}</p>
          </div>
        </div>
        <div className="cc-row">
          {index > 0 && (
            <button type="button" onClick={() => setIndex(index - 1)}>
              <ArrowLeft size={16} />
              {t("tour.previous")}
            </button>
          )}
          <button type="button" className="cc-primary cc-end" onClick={last ? close : () => setIndex(index + 1)}>
            {t(last ? "tour.done" : "tour.next")}
            <ArrowRight size={16} />
          </button>
        </div>
      </section>
    </div>
  );
}
