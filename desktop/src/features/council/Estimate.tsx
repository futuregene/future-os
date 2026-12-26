import type { CouncilQuestion } from "@future-os/remote-protocol";
import { councilEstimate } from "@future-os/remote-protocol";
import { useState } from "react";
import { useTranslation } from "react-i18next";

/** Isolated display state: no reference to the composer, permissions or IPC. */
export function Estimate({ question }: { question: CouncilQuestion }) {
  const { t, i18n } = useTranslation("council");
  const [level, setLevel] = useState(0);
  const brief = councilEstimate(question);
  if (!brief || level >= brief.levels.length)
    return null;
  const { quantity, levels, series, source, unit } = brief;
  const values = series.map(row => row.totals[level]!);
  const scale = Math.max(1, ...values);
  const format = new Intl.NumberFormat(i18n.language).format;
  return (
    <section className="cc-estimate" aria-label={t("estimate.title")}>
      <div className="cc-row">
        <h3>{t("estimate.title")}</h3>
        <small className="cc-end">{t("estimate.scope")}</small>
      </div>
      <div role="group" aria-label={quantity} className="cc-row">
        <b>{quantity}</b>
        {levels.map((n, i) => <button type="button" key={n} aria-pressed={level === i} onClick={() => setLevel(i)}>{format(n)}</button>)}
      </div>
      <div aria-live="polite" aria-atomic="true">
        {series.map((row, i) => (
          <div className="cc-estimate-row" key={row.id}>
            <span>{question.options[i]!.label}</span>
            <span className="cc-track" aria-hidden="true"><span style={{ width: `${100 * values[i]! / scale}%` }} /></span>
            <b>{`${format(values[i]!)} ${unit}`}</b>
          </div>
        ))}
      </div>
      <details>
        <summary>{t("estimate.basis")}</summary>
        <small>{source}</small>
        {series.map((row, i) => <div key={row.id}>{`${question.options[i]!.label} · ${format(row.fixed)} + ${format(levels[level]!)} × ${format(row.each)} ${unit}`}</div>)}
      </details>
    </section>
  );
}
