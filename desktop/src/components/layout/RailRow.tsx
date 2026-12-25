import type { ReactNode, Ref } from "react";
import type { ThreadRunInfo } from "./hooks/useThreadStore";
import { Minus, MoreHorizontal, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "../../lib/cn";

/**
 * The frame, the run indicator and the actions trigger that every row in the
 * activity rail shares.
 *
 * These three are extracted because they are what makes a list look like one
 * list, and because keeping them in two components had already let them diverge:
 * the local row reserved a fixed 20px slot for its indicator and revealed its
 * menu without moving anything, while the remote row drew a smaller dot inline
 * and held its menu open with a 24px button that stayed in the layout — so the
 * merged list's rows were a different height, a different indent and a different
 * spacing from the local ones. Two implementations that must look identical is a
 * rule nothing enforces; one implementation is.
 *
 * What is *not* here is deliberate: the approval badge, the selection checkbox
 * and the source icon are each one list's own, and a shared slot for all of them
 * would be a prop bag rather than a shell. The tree toggle *is* here, because
 * both lists draw one and it has to be the same control in both.
 */

/** A row's frame: geometry, the full-width click target, and hover/active. */
export function RailRow({
  active,
  children,
  compact,
  depth = 0,
  onContextMenu,
  onSelect,
  rowRef,
  subline,
  title,
  trailing,
}: {
  active: boolean;
  /** Row content, laid out left to right after the click target. */
  children: ReactNode;
  /**
   * Whether this is a row inside a group rather than a top-level one.
   *
   * The rail's own rule, unchanged: a workspace's conversations are one step in
   * and a notch shorter, so a group and its heading read as one unit.
   */
  compact?: boolean;
  depth?: number;
  /** Right-click anywhere on the row opens the same menu as its trigger. */
  onContextMenu?: () => void;
  onSelect: () => void;
  rowRef?: Ref<HTMLDivElement>;
  /**
   * What the row says *under* its title: where the conversation lives.
   *
   * The phone's own shape, for the phone's own reason. Its list is flat — every
   * row is a conversation on some desktop, in some workspace — so the second
   * line is where a reader finds that out, and the desktop's flat list (最近 /
   * 归档) had nothing to say where a row's workspace *was*, because it said it
   * with headings instead. A list with no headings has no headings to say it.
   *
   * Absent wherever a heading already names the workspace (the tree view, a
   * group's contents): a second line repeating the heading above it is the same
   * fact twice, and it costs the row's density for nothing.
   *
   * No glyph belongs to this line on its own account — on the phone a folder
   * heads a *workspace group*, never a conversation row. A machine's mark is
   * the caller's, and it rides here because that is where the phone puts it.
   */
  subline?: ReactNode;
  /** Also the frame's `aria-label` and tooltip via the click target. */
  title: string;
  /**
   * The row's right-hand control: its actions trigger, or the batch checkbox
   * that replaces it.
   *
   * A sibling of the row's text rather than one more element inside it, so a
   * two-line row keeps the control vertically centred on the whole row instead
   * of riding the first line. In a one-line row the two are the same thing.
   */
  trailing?: ReactNode;
}) {
  return (
    <div
      ref={rowRef}
      className={cn(
        "group/thread relative flex w-full items-center gap-1 rounded-md pr-2 text-left transition-colors",
        // A two-line row is set by its own content — a fixed height is what
        // would clip the second line — with the phone's own breathing room.
        subline ? "py-1" : compact ? "h-7" : "h-8",
        // Selection is its own surface, never the hover one: while the pointer
        // is over a second row, `surface-subtle` on both left the reader unable
        // to tell which conversation they were hovering from which they were
        // in — and in the dark rendition the two were 1.07:1 apart to begin
        // with. See `--color-surface-selected`.
        //
        // The hover stays off the selected row rather than being overridden by
        // it: a `hover:` variant outranks the plain class, so keeping both would
        // make pointing at the open conversation paint it as an ordinary hover.
        active ? "bg-surface-selected text-ink" : "hover:bg-surface-subtle",
      )}
      // Row start = the title column of a leaf (chat/pinned 16, workspace 28,
      // unchanged); each level adds 16px of toggle + 4px of gap, so a child's
      // row start lands exactly on its parent's title column.
      style={{ paddingLeft: (compact ? 28 : 16) + depth * 20 }}
      onContextMenu={onContextMenu
        ? (event) => {
            event.preventDefault();
            onContextMenu();
          }
        : undefined}
    >
      {/* Full-row click target so the whole (highlighted) row selects it.
          Content below sits on top but is pointer-events-none so clicks fall
          through to this button; the actions trigger and menu keep a higher
          stacking (z-10 / z-40) so they stay clickable and never mis-fire. */}
      <button
        aria-label={title}
        className="absolute inset-0 rounded-md"
        onClick={onSelect}
        title={title}
        type="button"
      />
      {subline
        ? (
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              <div className="flex min-w-0 items-center gap-1">{children}</div>
              {/* Muted and one size down, the phone's own treatment: a
                  qualifier of the title above it, never a second column. */}
              <div
                className="pointer-events-none flex min-w-0 items-center gap-1 text-2xs text-ink-muted"
                data-row-subline="true"
              >
                {typeof subline === "string" || typeof subline === "number"
                  ? <span className="truncate">{subline}</span>
                  : subline}
              </div>
            </div>
          )
        : children}
      {trailing}
    </div>
  );
}

/**
 * The "load more" control that continues a list of conversations.
 *
 * It is the *next row* of the list, so it starts where those rows start: a
 * control sitting at the section heading's left edge while the conversations
 * above it are indented reads as a different list's button, and the one thing it
 * must say is "more of these". `compact` picks the column the rows it continues
 * use — the rail's own two (16 for a section's own conversations, 28 for the
 * conversations inside a group), never a third value invented here.
 *
 * One control for every list, deliberately. The recent view used to draw its own
 * copy centred in an accent-tinted bordered pill while the workspace view drew
 * this left-aligned one, so the same sentence read as two different kinds of
 * control a tab apart, and only one of them lined up with the conversations it
 * continued.
 */
export function RailLoadMoreRow({
  compact,
  count,
  disabled,
  onClick,
  testId = "rail-load-more",
}: {
  compact?: boolean;
  /**
   * How many rows this click will add — the list's real remainder.
   *
   * Passed in rather than read here because only the list's own store knows it,
   * and rendered here because it is the same sentence in every list: a control
   * that says "476" must load 476, so the caller pairs this count with a walk to
   * the end of its cursor.
   */
  count: number;
  disabled?: boolean;
  onClick: () => void;
  /**
   * The view's own test hook, so a view that has several lists can still be
   * asserted on by which one it is. Appearance is never per-view.
   */
  testId?: string;
}) {
  const { t } = useTranslation("layout");
  if (count <= 0)
    return null;
  return (
    <button
      className="flex h-7 w-full items-center rounded-md text-xs text-ink-muted transition-colors hover:bg-surface-subtle hover:text-ink-soft disabled:opacity-50"
      data-load-more={count}
      data-testid={testId}
      disabled={disabled}
      onClick={onClick}
      style={{ paddingLeft: compact ? 28 : 16 }}
      type="button"
    >
      {t("activityRail.showMore", { count })}
    </button>
  );
}

/**
 * The leading tree toggle: a `+`/`−` tree node that folds a conversation's forks.
 *
 * Shared because both lists draw it and it is the same control in both — a
 * conversation on another machine is forked the same way — while two copies of
 * the same markup and classes are exactly how these two rows drifted apart
 * before. The label comes from the caller, since each list names it in its own
 * vocabulary.
 *
 * Deliberately *not* the chevron a workspace or section heading folds with: the
 * same glyph one row apart read as the same control (see PRODUCT.md §5.2).
 */
export function RailRowTreeToggle({
  expanded,
  label,
  onToggle,
}: {
  expanded: boolean;
  label: string;
  onToggle: () => void;
}) {
  return (
    <button
      aria-expanded={expanded}
      aria-label={label}
      // Always inline in the row's own content flow — same placement as
      // chat/pinned rows. Absolutely placing it in the row's left gutter (as
      // workspace rows did) pinned it to the exact column of the workspace
      // group's own collapse chevron, so a conversation with sub-conversations
      // read as a second "collapse workspace" toggle.
      className="relative z-10 inline-flex size-4 shrink-0 items-center justify-center rounded text-ink-muted hover:text-ink-soft"
      onClick={onToggle}
      type="button"
    >
      {expanded ? <Minus className="size-3.5 shrink-0" /> : <Plus className="size-3.5 shrink-0" />}
    </button>
  );
}

/**
 * The suffix a forked conversation's name carries.
 *
 * The host mints a fork's own name as `<parent> (fork)` (see
 * `fork_agent_session` in `host/src/agent_bridge/session.rs`, and the same
 * suffix the agent's own fork writes), so the marker is *inside* the title
 * string a row draws — and a row draws one truncated line, which cut it off the
 * end of a long title: "make install 全流程安装成功 (fo…". A fork was then
 * recognisable only by its indent, in a list where the indent is shared with
 * every other child.
 */
const FORK_MARKER = " (fork)";

/**
 * A row's title, at the one size and weight every row uses.
 *
 * `text-13` (13px), not `text-sm`: at 14px a row's title, its workspace heading
 * and the navigation entry above them were all the same size *and* the same
 * weight, so the level had to be carried by one step of ink alone. 13px is the
 * macOS source-list size, which is what a 224–480px column of one-line labels
 * is, and in the 203px title column it fits about one more CJK character than
 * 14px did — enough that the longest demo title stops clipping.
 *
 * A trailing fork marker is drawn out of the truncated span: the title keeps the
 * flexible width (and its ellipsis), the marker keeps its own and is never
 * clipped. The row's text is unchanged — `"<title> (fork)"` either way.
 */
export function RailRowTitle({ children, grow = true, muted }: { children: ReactNode; grow?: boolean; muted?: boolean }) {
  const forked = typeof children === "string" && children.endsWith(FORK_MARKER);
  const title = forked ? (children as string).slice(0, -FORK_MARKER.length) : children;
  const ink = muted ? "text-ink-muted" : "text-ink-soft";
  return (
    <>
      <span
        className={cn(
          "pointer-events-none min-w-0 truncate text-13 font-medium",
          // `flex-1` while the title is the row's last flexible element (its
          // indicator and menu belong at the right edge). A row that puts a
          // qualifier *after* the title — the machine a conversation is on —
          // passes `grow={false}` and adds the spacer itself, so the qualifier
          // sits against the title instead of a pane's width away from it.
          grow && "flex-1",
          ink,
        )}
        data-row-title="true"
      >
        {title}
      </span>
      {forked
        ? (
            <span
              // `shrink-0`, never `truncate`: this is the part of the title that
              // says what the row *is*, so the width it needs comes out of the
              // title's flexible share before the ellipsis does.
              className={cn("pointer-events-none shrink-0 text-13 font-medium", ink)}
              data-fork-marker="true"
            >
              {FORK_MARKER}
            </span>
          )
        : null}
    </>
  );
}

/**
 * The flexible space between a row's content and its right-hand controls.
 *
 * Needed wherever something follows the title, because the title then cannot be
 * the flexible element itself.
 */
export function RailRowSpacer() {
  return <span className="min-w-0 flex-1" />;
}

/**
 * The row's run indicator, in a slot whose width is always reserved.
 *
 * The reservation is the point: without it a row with nothing to report is
 * narrower than one that is running, and every title in the list shifts the
 * moment a run starts or finishes.
 *
 * The reservation has to hold *while the pointer is over the row* too, which is
 * when the row is busiest: the actions trigger takes the indicator's place on
 * hover. Hiding only the glyph inside left this wrapper in the layout as a
 * zero-width flex item, and its two gaps stayed — so the title, which is the
 * row's flexible element, lost 4px and re-wrapped its last word under the
 * pointer, while a remote row (whose title cannot flex) did not move at all.
 * Hide the slot itself; the trailing width is then the same either way, and the
 * trigger lands exactly where the indicator was.
 */
export function RailRowIndicator({ status, unread }: { status?: ThreadRunInfo["status"]; unread?: boolean }) {
  return (
    <span className="pointer-events-none flex shrink-0 group-hover/thread:hidden">
      <RunIndicator status={status} unread={unread} />
    </span>
  );
}

export function RunIndicator({ status, unread }: { status?: ThreadRunInfo["status"]; unread?: boolean }) {
  const { t } = useTranslation("layout");
  // Reserved-width placeholder so idle rows (and the hover state) stay aligned.
  const placeholder = <span className="size-5 shrink-0" />;

  if (status === "queued" || status === "running" || status === "waiting_approval") {
    return (
      <span
        aria-label={t("activityRail.running")}
        className="inline-flex size-5 shrink-0 items-center justify-center"
        title={t("activityRail.running")}
      >
        <span className="size-3 animate-spin rounded-full border-2 border-accent-soft border-t-accent" />
      </span>
    );
  }

  // A finished run is "unread" until the row is opened: green when it
  // completed, red when it failed. Once read no dot shows. `cancelled` is a
  // deliberate user action (they aborted the run), so it never needs surfacing
  // as unread — it falls through to the empty placeholder below.
  if (unread && (status === "completed" || status === "failed")) {
    const failed = status === "failed";
    const label = failed ? t("activityRail.failed") : t("activityRail.completed");
    return (
      <span
        aria-label={label}
        className="inline-flex size-5 shrink-0 items-center justify-center"
        title={label}
      >
        <span className={cn("size-2 rounded-full", failed ? "bg-danger" : "bg-success")} />
      </span>
    );
  }

  return placeholder;
}

/**
 * The row's actions trigger.
 *
 * `hidden` → `inline-flex` rather than opacity: the indicator's slot already
 * keeps the column steady, and a trigger that occupies space while invisible
 * would shift the title on hover instead. It stays mounted either way, so a
 * control that appears on hover is still reachable by keyboard focus.
 */
export function RailRowMenuButton({
  buttonRef,
  label,
  menuOpen,
  onToggle,
}: {
  buttonRef?: Ref<HTMLButtonElement>;
  label: string;
  menuOpen: boolean;
  onToggle: () => void;
}) {
  return (
    <button
      ref={buttonRef}
      aria-expanded={menuOpen}
      aria-haspopup="menu"
      aria-label={label}
      className={cn(
        "relative z-10 hidden size-5 shrink-0 items-center justify-center rounded text-ink-muted transition-colors hover:bg-surface-subtle hover:text-ink-soft group-hover/thread:inline-flex",
        menuOpen && "inline-flex",
      )}
      onClick={(event) => {
        // Without this the click would also reach the row's click target
        // underneath and open what the user wanted to act on.
        event.stopPropagation();
        onToggle();
      }}
      title={label}
      type="button"
    >
      <MoreHorizontal className="size-3.5" />
    </button>
  );
}
