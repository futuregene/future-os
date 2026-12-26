// Decorative contour lines are static; regenerating them on each poll or keypress is costly.
const ridges = Array.from({ length: 36 }, (_, i) => {
  const layer = Math.floor(i / 12);
  const row = i % 12;
  const peaks = [[224, 414, 513], [284, 465, 564], [165, 361, 553]][layer]!;
  return Array.from({ length: 161 }, (_, j) => {
    const x = j * 4;
    const height = peaks.reduce((sum, peak, n) => sum + (n === layer || n === 1 - layer ? 48 : 21) * Math.exp(-(((x - peak) / (n === 1 ? 52 : 76)) ** 2)), 0);
    const y = 128 + 7 * layer + row * 1.45 - height * (1 - row / 16) + 4 * Math.sin(x / 17 + layer + row / 7) + Math.cos(x / 6 + row / 6);
    return `${j ? "L" : "M"}${x} ${y.toFixed(1)}`;
  }).join("");
});

export function Landscape() {
  return (
    <svg viewBox="0 0 640 180" aria-hidden="true" className="cc-landscape">
      <circle cx="464" cy="65" r="29" fill="var(--cc-vermilion)" opacity="0.77" />
      <g stroke="currentColor" fill="none" strokeWidth="0.85" opacity="0.36">
        {ridges.map(d => <path key={d} d={d} />)}
      </g>
      <path stroke="currentColor" fill="none" strokeWidth="1.8" d="M302 62q7-2 11 3 2-6 10-7M331 45q6-1 9 3 1-5 8-6M352 64q4-1 7 2 2-4 7-4" />
      <path fill="currentColor" d="M394 146h37l-6 4h-25zM410 142l7-18v18zM419 129l8 13h-8z" />
    </svg>
  );
}
