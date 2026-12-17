import type { LucideIcon } from "lucide-react";
import {
  Activity,
  BarChart3,
  Bomb,
  BookOpen,
  Boxes,
  Calendar,
  CandlestickChart,
  CheckSquare,
  Coins,
  Cpu,
  Database,
  FileText,
  Gauge,
  Globe,
  Image,
  Kanban,
  LayoutGrid,
  LineChart,
  ListTodo,
  Music,
  PanelsTopLeft,
  PieChart,
  Puzzle,
  Radar,
  Server,
  Sparkles,
  Table,
  Terminal,
  Timer,
  TrendingUp,
  Wallet,
  Wrench,
} from "lucide-react";

/**
 * The icons a panel may name in `app.json`.
 *
 * A closed map rather than a dynamic lookup: bundles must stay tree-shakeable,
 * and a manifest written by an agent must never be able to pull an arbitrary
 * export out of lucide. An unknown name falls back to the panels glyph, which
 * is the same one the entry uses.
 */
export const PANEL_ICONS: Record<string, LucideIcon> = {
  activity: Activity,
  bar: BarChart3,
  bomb: Bomb,
  book: BookOpen,
  boxes: Boxes,
  calendar: Calendar,
  candles: CandlestickChart,
  chart: LineChart,
  check: CheckSquare,
  coins: Coins,
  cpu: Cpu,
  database: Database,
  file: FileText,
  gauge: Gauge,
  globe: Globe,
  grid: LayoutGrid,
  image: Image,
  kanban: Kanban,
  list: ListTodo,
  music: Music,
  pie: PieChart,
  puzzle: Puzzle,
  radar: Radar,
  server: Server,
  sparkles: Sparkles,
  table: Table,
  terminal: Terminal,
  timer: Timer,
  trend: TrendingUp,
  wallet: Wallet,
  wrench: Wrench,
};

/**
 * The key a manifest's icon name maps to.
 *
 * Separate from the lookup so a component can index `PANEL_ICONS` directly:
 * a bare `PANEL_ICONS[key]` is statically a component reference, while a call
 * that *returns* one reads to `react/static-components` as a component created
 * during render.
 */
export function panelIconKey(name: string | null | undefined): string {
  return name ? name.trim().toLowerCase() : "";
}

/**
 * Shown in the rail's entry and on the list's empty state.
 *
 * The two-pane glyph rather than a chart: a panel is a place, and the rail's
 * neighbouring entries already use chart shapes for usage and history.
 */
export const PANELS_GLYPH = PanelsTopLeft;
