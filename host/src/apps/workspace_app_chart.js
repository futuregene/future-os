// Lightweight chart data helpers. Pure functions work in every WebView and
// can render compact SVG sparklines/lines without a charting dependency.

/** Downsample a numeric series to at most `maxPoints`, keeping first and last. */
export function downsampleSeries(values, maxPoints = 60) {
  const clean = values.filter(value => typeof value === "number" && Number.isFinite(value));
  if (maxPoints < 2) return clean.slice(0, Math.max(1, maxPoints));
  if (clean.length <= maxPoints) return clean;
  const step = (clean.length - 1) / (maxPoints - 1);
  return Array.from({ length: maxPoints }, (_, index) => clean[Math.round(index * step)]);
}

/** Project values into an SVG polyline point string inside width × height. */
export function linePoints(values, width = 100, height = 100, padding = 2) {
  if (values.length === 0) return "";
  const min = Math.min(...values);
  const max = Math.max(...values);
  const span = max - min || 1;
  const usableW = Math.max(1, width - padding * 2);
  const usableH = Math.max(1, height - padding * 2);
  const divisor = Math.max(1, values.length - 1);
  return values.map((value, index) => {
    const x = padding + (values.length === 1 ? usableW / 2 : (index / divisor) * usableW);
    const y = padding + (1 - (value - min) / span) * usableH;
    return `${x.toFixed(2)},${y.toFixed(2)}`;
  }).join(" ");
}

export function sparkline(values, { width = 120, height = 32, maxPoints = 48, className = "" } = {}) {
  const points = linePoints(downsampleSeries(values, maxPoints), width, height);
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
  svg.setAttribute("preserveAspectRatio", "none");
  svg.setAttribute("aria-hidden", "true");
  if (className) svg.setAttribute("class", className);
  const polyline = document.createElementNS("http://www.w3.org/2000/svg", "polyline");
  polyline.setAttribute("points", points);
  polyline.setAttribute("fill", "none");
  polyline.setAttribute("stroke", "currentColor");
  polyline.setAttribute("stroke-width", "1.6");
  polyline.setAttribute("stroke-linecap", "round");
  polyline.setAttribute("stroke-linejoin", "round");
  svg.append(polyline);
  return svg;
}

/** Human-readable summary of min/max/last/change, handy for chart captions. */
export function seriesSummary(values) {
  const clean = values.filter(value => typeof value === "number" && Number.isFinite(value));
  if (clean.length === 0) return null;
  const first = clean[0];
  const last = clean[clean.length - 1];
  return {
    count: clean.length,
    min: Math.min(...clean),
    max: Math.max(...clean),
    last,
    change: last - first,
  };
}
