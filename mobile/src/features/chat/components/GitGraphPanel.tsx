import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  ActivityIndicator,
  BackHandler,
  FlatList,
  Platform,
  Pressable,
  RefreshControl,
  ScrollView,
  StyleSheet,
  Text,
  View,
} from "react-native";
import Svg, { Circle, Path, Line as SvgLine } from "react-native-svg";
import type { GitCommitDetail, GitCommitRefs, GitGraphListing, GitGraphRow } from "../../../remote/types";
import { layout, radius, spacing } from "../../../theme/tokens";
import { createThemedStyles, useTheme } from "../../../theme/ThemeContext";
import {
  graphGeometry,
  laneCount,
  laneDrawing,
  patchLines,
  type GraphGeometry,
  type LaneMetrics,
  type PatchLine,
} from "../gitGraph";

/** A lane's width. Wide enough for a merge to read as a turn rather than a
 * kink, narrow enough that a six-lane history still fits a phone. */
const LANE_PITCH = 14;
const TURN_RADIUS = 6;
/** How much room a crossing opens around the lane it passes. */
const CROSSING_GAP = 3;
const THREAD_WIDTH = 2;
/** The commit's dot. A merge's is a ring, so `o` and `M` stay telling apart. */
const DOT_RADIUS = 3.75;
// Half-diagonal of the diamond drawn for a commit whose line is past the lane
// window: a little larger than the disc so the two read as different marks at
// the same 14pt pitch, not as a disc that came out small.
const FOLD_RADIUS = DOT_RADIUS + 1;
const DOT_STROKE = 1.75;
/** Room left and right of the picture, so a dot on lane 0 is not clipped. */
const GUTTER_PAD = LANE_PITCH / 2;
/** The row's floor height. It grows with the reader's text size — but it is one
 * number for the whole page, because the pictures only join up if every row is
 * drawn at the same height. */
const ROW_HEIGHT = 34;

const monospace = Platform.select({ ios: "Menlo", default: "monospace" });

/** The subject's line height, at the reader's text size. The row's picture puts
 * the commit's dot on this line, so the two are read together. */
const SUBJECT_LINE = 19;
/** The metadata line's height. It and the subject's are what the picture's axis
 * is computed from — see `CommitRow`. */
const META_LINE = 14;

/**
 * The conversation workspace's Git history: one row per commit, a lane per
 * column of work, and a tap opening that commit's patch.
 *
 * The lanes are drawn, not written. The host sends the picture as a grid of
 * box-drawing glyphs — the same string the TUI paints — and that grid is decoded
 * into strokes here: verticals that run the row's full height so they meet the
 * rows above and below, turns drawn as one curve, and crossings opened up so a
 * passing line does not appear to touch one that continues. The glyphs are never
 * rendered themselves: at phone size a monospace gutter reads as a column of
 * broken marks rather than as lines.
 *
 * An in-screen surface rather than a native Modal, for the same reason
 * `SessionFilesPanel` is: file previews and download dialogs can present above it
 * on iOS without competing UIKit modal presentations.
 *
 * The log is read a page at a time — the host caps one reply at 200 commits — so
 * reaching the end of the list appends the next page instead of stopping there.
 * The host lays each page out from the top of the history, which is what makes
 * the appended rows continue the lanes already on screen rather than starting
 * every line again at the left edge.
 */
export function GitGraphPanel({
  online,
  supported,
  listCommits,
  getCommit,
  onClose,
  registerBack,
}: {
  online: boolean;
  supported: boolean;
  /** One page of the log, read from `cursor`: the sheet appends what it lacks. */
  listCommits: (cursor?: string) => Promise<GitGraphListing>;
  getCommit: (gitRef: string) => Promise<GitCommitDetail>;
  onClose: () => void;
  /**
   * Hands the conversation's own back control a way to step back one level
   * inside this surface. The bar above already carries the only back arrow on
   * screen, so a second one here would be the same gesture twice in the same
   * corner: `true` means the press was taken (a patch was popped back to the
   * list), `false` means there is nothing left to pop and the caller should
   * leave the history.
   */
  registerBack?: (handler: () => boolean) => void;
}) {
  const styles = useStyles();
  const { colors, graphColors, font, leading } = useTheme();
  const { t } = useTranslation();
  const [revision, setRevision] = useState(0);
  const [result, setResult] = useState<{
    request: object;
    listing: GitGraphListing | null;
    failed: boolean;
  } | null>(null);
  const [selected, setSelected] = useState<GitGraphRow | null>(null);
  const [commitCache] = useState<CommitCache>(() => new Map());
  // The pages past the first. Keyed by the same identity object as the first
  // page, so a refresh (or another conversation) drops them instead of stitching
  // two different reads into one list — the derived value below simply stops
  // matching.
  const [older, setOlder] = useState<{
    request: object;
    rows: GitGraphRow[];
    /** Whether the page read last said another one follows. */
    truncated: boolean;
    /** Where that page stopped; "" once the last one answered. */
    cursor: string;
    /**
     * A host that predates paging answered with the first page again: nothing
     * new arrived but it still claims more. The list stops offering a button
     * that cannot advance, and says the rest is not shown.
     */
    stale: boolean;
    loading: boolean;
    failed: boolean;
  } | null>(null);
  // One page in flight at a time: `onEndReached` fires again on every re-render
  // near the end of a list, and without this one scroll would append the same
  // page three times.
  const askingRef = useRef(false);
  // Whether the reader has scrolled this list at all. React Native's list calls
  // `onEndReached` on mount, before it has measured the content, so without this
  // the sheet reads a second page every time it opens — a page nobody asked for,
  // and on a history shorter than the screen the one thing that would have hidden
  // the "load older" button. Reaching the end means scrolling to it.
  const scrolledRef = useRef(false);

  // One identity object per read, so an answer that arrives after the sheet was
  // refreshed (or after the reader opened another commit) is discarded rather
  // than painted over the newer state.
  const request = useMemo(
    () => ({ listCommits, revision, online, supported }),
    [listCommits, revision, online, supported],
  );
  const available = online && supported;
  const settled = result?.request === request;
  const listing = available && settled ? result.listing : null;
  const failed = available && settled && result.failed;
  const loading = available && !settled;

  useEffect(() => {
    let current = true;
    // A new read starts at the top of a list that has not been scrolled yet.
    scrolledRef.current = false;
    if (request.online && request.supported) {
      void request.listCommits().then(
        next => { if (current) setResult({ request, listing: next, failed: false }); },
        () => { if (current) setResult({ request, listing: null, failed: true }); },
      );
    }
    return () => { current = false; };
  }, [request]);

  useEffect(() => {
    // The bar's back button steps back one level here before it leaves, so the
    // list is reached the same way a system back reaches it.
    registerBack?.(() => {
      if (!selected) return false;
      setSelected(null);
      return true;
    });
  }, [registerBack, selected]);

  useEffect(() => {
    // A commit's detail owns system back while it is open, so Android's edge
    // gesture leaves the patch rather than the whole sheet.
    const subscription = BackHandler.addEventListener("hardwareBackPress", () => {
      if (selected) setSelected(null);
      else onClose();
      return true;
    });
    return () => subscription.remove();
  }, [onClose, selected]);

  const refresh = () => {
    setSelected(null);
    setRevision(value => value + 1);
  };
  const status = !online ? t("git.offline")
    : !supported ? t("git.updateDesktop")
      : failed ? t("git.loadFailed")
        : t("git.empty");

  // The pages this reader asked for, when they belong to the read on screen.
  const appended = older?.request === request ? older : null;
  const commits = useMemo(() => {
    const first = listing?.commits ?? [];
    return appended && appended.rows.length > 0 ? [...first, ...appended.rows] : first;
  }, [listing, appended]);
  // Whether the log goes on: the page read last is the authority once there is
  // one, and the first page's own flag says so before that.
  const more = appended ? appended.truncated : listing?.truncated === true;

  /**
   * Append the next page.
   *
   * The cursor is where the page on screen stopped: the host reads the next page
   * from it, so the appended rows continue the lanes above them even when those
   * rows arrived minutes ago — and the read costs one page however far the reader
   * has scrolled.
   */
  const loadOlder = async () => {
    const asked = request;
    if (!asked.online || !asked.supported || !settled || !listing) return;
    if (askingRef.current || !more) return;
    askingRef.current = true;
    const cursor = appended?.cursor ?? listing.cursor ?? "";
    setOlder(prev => ({
      request: asked,
      rows: prev?.request === asked ? prev.rows : [],
      truncated: prev?.request === asked ? prev.truncated : more,
      cursor: prev?.request === asked ? prev.cursor : cursor,
      stale: prev?.request === asked ? prev.stale : false,
      loading: true,
      failed: false,
    }));
    try {
      const next = await asked.listCommits(cursor);
      setOlder(prev => {
        const rows = prev?.request === asked ? prev.rows : [];
        // A commit that landed between the two reads shifts the page's start and
        // the row arrives twice; the sha is what says it is the same commit.
        const seen = new Set([...(listing.commits), ...rows].map(row => row.short));
        const fresh = next.commits.filter(row => !seen.has(row.short));
        // A host that cannot page answers every request with the first page:
        // nothing new arrives, yet it still reports more. Stopping is what keeps
        // the button from doing nothing forever. Read off the rows rather than
        // the cursor, so it holds for a host that sends no cursor at all.
        const stale = fresh.length === 0 && next.truncated;
        return {
          request: asked,
          rows: [...rows, ...fresh],
          truncated: stale ? false : next.truncated,
          cursor: next.cursor ?? "",
          stale,
          loading: false,
          failed: false,
        };
      });
    } catch {
      setOlder(prev => ({
        request: asked,
        rows: prev?.request === asked ? prev.rows : [],
        truncated: prev?.request === asked ? prev.truncated : more,
        cursor: prev?.request === asked ? prev.cursor : cursor,
        stale: prev?.request === asked ? prev.stale : false,
        loading: false,
        failed: true,
      }));
    } finally {
      askingRef.current = false;
    }
  };

  // Decoded once per page rather than once per row: it is one linear pass, and
  // a row cannot be decoded alone anyway — whether a thread exists above a dot
  // depends on the row before it.
  const geometry = useMemo(() => graphGeometry(commits, graphColors), [commits, graphColors]);
  const rowHeight = Math.max(ROW_HEIGHT, leading(SUBJECT_LINE) + font(11) + 8);
  // Where the commit dot goes: the centre of the row's *first* line, not the
  // row's middle. The row stacks a subject and a metadata line, so its middle is
  // the gap between them — a dot there sits beside neither. Derived from the two
  // line heights rather than written as a number, because both scale with the
  // reader's text size and the row's own padding is what centres the pair.
  const dotCenter = (rowHeight - (leading(SUBJECT_LINE) + leading(META_LINE))) / 2
    + leading(SUBJECT_LINE) / 2;
  const metrics = useMemo<LaneMetrics>(
    () => ({ pitch: LANE_PITCH, radius: TURN_RADIUS, gap: CROSSING_GAP }),
    [],
  );
  // One gutter width per row, not one for the page: a row with a single lane
  // paints two lanes' width, so its subject starts right after the line instead
  // of after the busiest row of the page.
  const widthOf = (row: { graph: string }) => Math.max(1, laneCount([row])) * LANE_PITCH + GUTTER_PAD;

  return (
    <View style={styles.panel}>
      {/* No header and no back arrow on either page. The conversation's own bar
          is still on screen above this surface, and its back button already
          steps back through it: from a patch to the list, from the list out of
          the history (`registerBack` is how it knows which). A second arrow
          here would be the same control twice, one under the other, in the same
          corner.
          That is also why neither page draws a title bar: the commits, then the
          patch, are one continuous surface, and a bar would spend a row of a
          phone screen repeating what the page already is. */}

      {selected ? (
        <CommitDetailPane commit={selected} getCommit={getCommit} cache={commitCache} />
      ) : loading ? (
        <View style={styles.empty}>
          <ActivityIndicator color={colors.accent} />
          <Text style={styles.status}>{t("git.loading")}</Text>
        </View>
      ) : (
        <FlatList
          data={commits}
          keyExtractor={commit => commit.short}
          contentContainerStyle={commits.length === 0 ? styles.empty : styles.list}
          // The same gesture as the transcript's: the history is what the desktop
          // answers with now, and re-reading it is not a rare operation — which is
          // why the refresh button the header used to carry is not missed.
          refreshControl={
            <RefreshControl refreshing={loading} onRefresh={refresh} tintColor={colors.inkMuted} />
          }
          ListEmptyComponent={
            <View style={styles.emptyContent}>
              <Text style={styles.status}>{status}</Text>
              {failed && available && (
                <Pressable accessibilityRole="button" onPress={refresh} style={styles.retry}>
                  <Text style={styles.retryLabel}>{t("common.retry")}</Text>
                </Pressable>
              )}
            </View>
          }
          ListFooterComponent={
            commits.length === 0
              ? undefined
              : more
                ? (
                    <Pressable
                      accessibilityRole="button"
                      accessibilityLabel={appended?.failed ? t("git.loadMoreFailed") : t("git.loadMore")}
                      onPress={() => { void loadOlder(); }}
                      style={styles.loadMore}
                    >
                      {appended?.loading
                        ? <ActivityIndicator color={colors.inkMuted} size="small" />
                        : null}
                      <Text style={styles.loadMoreLabel}>
                        {appended?.failed
                          ? t("git.loadMoreFailed")
                          : appended?.loading ? t("git.loadingMore") : t("git.loadMore")}
                      </Text>
                    </Pressable>
                  )
                // Only once the reader has paged: a history that fit in one page
                // has nothing to explain, and a line saying "this is the oldest
                // commit" under a five-commit log answers a question nobody had.
                : appended?.stale
                  ? <Text style={styles.footer}>{t("git.truncated")}</Text>
                  : appended
                    ? <Text style={styles.footer}>{t("git.historyEnd")}</Text>
                    : undefined
          }
          // Reaching the end appends the next page: on a phone, the log is
          // scrolled and rarely paged by hand. Only a scroll counts as reaching
          // it — see `scrolledRef`. The footer above stays a button as well, so
          // the same page can be asked for by a press that a screen reader can
          // find.
          onScroll={() => { scrolledRef.current = true; }}
          scrollEventThrottle={16}
          onEndReached={commits.length === 0
            ? undefined
            : () => { if (scrolledRef.current) void loadOlder(); }}
          onEndReachedThreshold={0.6}
          renderItem={({ item, index }) => (
            <CommitRow
              commit={item}
              lane={geometry[index]?.marker?.lane ?? 0}
              row={geometry[index] ?? null}
              height={rowHeight}
              center={dotCenter}
              width={widthOf(item)}
              metrics={metrics}
              onPress={() => setSelected(item)}
            />
          )}
        />
      )}
    </View>
  );
}

/**
 * One commit: its lane picture, the refs it carries and its subject.
 *
 * The picture is a handful of SVG strokes rather than a run of glyphs — a
 * twelve-lane history drawn per cell would be thousands of native views, and
 * strokes are what let a vertical continue across rows instead of appearing as a
 * column of separate marks.
 */
function CommitRow({
  commit,
  row,
  lane,
  height,
  center,
  width,
  metrics,
  onPress,
}: {
  commit: GitGraphRow;
  row: GraphGeometry | null;
  /** The lane the commit sits on, for the row's spoken hint. The picture draws
   * it; nothing on the row is tinted with it. */
  lane: number;
  height: number;
  /** The y the commit's dot is drawn at: the centre of the first text line. */
  center: number;
  width: number;
  metrics: LaneMetrics;
  onPress: () => void;
}) {
  const styles = useStyles();
  const { t } = useTranslation();
  const drawing = useMemo(
    () => (row ? laneDrawing(row, metrics, height, center) : null),
    [row, metrics, height, center],
  );

  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={t("git.openCommit", { sha: commit.short, subject: commit.subject })}
      accessibilityHint={t("git.graphLabel", { sha: commit.short, lane: lane + 1 })}
      onPress={onPress}
      style={({ pressed }) => [styles.row, { height }, pressed && styles.pressed]}
    >
      {/* Hidden from assistive tech: the row's own label already names the
          commit, and a picture of lanes has no useful reading order. The lane
          number is in the row's hint instead. */}
      <View pointerEvents="none" style={{ width, height }}>
        <Svg width={width} height={height} importantForAccessibility="no">
          {drawing?.threads.map((thread, index) => (
            <SvgLine
              key={`t${index}`}
              x1={thread.x}
              y1={thread.y1}
              x2={thread.x}
              y2={thread.y2}
              stroke={thread.color}
              strokeWidth={THREAD_WIDTH}
              strokeLinecap="round"
              // The bundle's thread on a row with no commit in that column:
              // dashed, so the work continuing past the window is not read as a
              // lane of this row's own.
              strokeDasharray={thread.dashed ? `${THREAD_WIDTH} ${THREAD_WIDTH * 2}` : undefined}
            />
          ))}
          {drawing?.runs.map((run, index) => (
            <Path
              key={`r${index}`}
              d={run.path}
              stroke={run.color}
              strokeWidth={THREAD_WIDTH}
              strokeLinecap="round"
              fill="none"
            />
          ))}
          {drawing?.dots.map((dot, index) => (
            // A merge is a ring, a plain commit a disc — the same distinction the
            // TUI's `M` and `o` make, drawn the same way so a reader who knows
            // one reads the other. A commit whose line is folded into the bundle
            // is a diamond, the TUI's `*`: a disc there would claim it sat on the
            // line that column draws, and that column is shared by several.
            dot.folded ? (
              <Path
                key={`d${index}`}
                d={`M ${dot.x} ${dot.y - FOLD_RADIUS} L ${dot.x + FOLD_RADIUS} ${dot.y} L ${dot.x} ${dot.y + FOLD_RADIUS} L ${dot.x - FOLD_RADIUS} ${dot.y} Z`}
                fill={dot.color}
              />
            ) : (
              <Circle
                key={`d${index}`}
                cx={dot.x}
                cy={dot.y}
                r={dot.merged ? DOT_RADIUS + DOT_STROKE / 2 : DOT_RADIUS}
                fill={dot.merged ? "none" : dot.color}
                stroke={dot.color}
                strokeWidth={dot.merged ? DOT_STROKE : 0}
              />
            )
          ))}
        </Svg>
      </View>
      <View style={styles.body}>
        {/* One line: a commit list is for finding a commit, and a second line
            halves how many fit on a screen. The detail page has the full
            subject when it matters. */}
        <Text numberOfLines={1} style={styles.subject}>
          {commit.decorations ? (
            <Text style={styles.decorations}>{commit.decorations} </Text>
          ) : null}
          {commit.subject}
        </Text>
        <Text numberOfLines={1} style={styles.meta}>
          {commit.when} · {commit.short} · {commit.who}
        </Text>
      </View>
    </Pressable>
  );
}

type CommitFetcher = (gitRef: string) => Promise<GitCommitDetail>;
type CommitCache = Map<string, GitCommitDetail>;
const COMMIT_CACHE_LIMIT = 20;
function rememberCommit(cache: CommitCache, gitRef: string, detail: GitCommitDetail) {
  cache.delete(gitRef);
  cache.set(gitRef, detail);
  while (cache.size > COMMIT_CACHE_LIMIT) {
    const oldest = cache.keys().next().value;
    if (oldest === undefined) break;
    cache.delete(oldest);
  }
}

/** One commit's stat and patch, coloured by line role rather than by git's own
 * ANSI (which would ride along in the text the reader copies). */
function CommitDetailPane({
  commit,
  getCommit,
  cache,
}: {
  commit: GitGraphRow;
  getCommit: CommitFetcher;
  cache: CommitCache;
}) {
  const styles = useStyles();
  const { colors } = useTheme();
  const { t } = useTranslation();
  const [fetched, setFetched] = useState<{
    key: string;
    detail: GitCommitDetail | null;
    failed: boolean;
  } | null>(null);
  const cached = cache.get(commit.short);
  const settled = fetched?.key === commit.short || cached !== undefined;
  const detail = fetched?.key === commit.short ? fetched.detail : cached ?? null;
  const failed = fetched?.key === commit.short && fetched.failed;

  useEffect(() => {
    if (cache.has(commit.short)) return;
    let current = true;
    void getCommit(commit.short).then(
      response => {
        rememberCommit(cache, commit.short, response);
        if (current) setFetched({ key: commit.short, detail: response, failed: false });
      },
      () => { if (current) setFetched({ key: commit.short, detail: null, failed: true }); },
    );
    return () => { current = false; };
  }, [cache, commit.short, getCommit]);

  const lines = useMemo(
    () => (settled && detail ? patchLines(detail.patch) : []),
    [settled, detail],
  );
  // Render the diff in chunks instead of handing every patch line to one
  // ScrollView at once: a 2,000-line / 256 KB patch otherwise mounts thousands
  // of Text nodes before the reader sees line one. More lines append as the
  // thumb approaches the end (with a button for accessibility/tests). The count
  // is keyed by commit so opening another commit starts back at the first chunk.
  const detailKey = fetched?.key ?? commit.short;
  const [visible, setVisible] = useState<{ key: string; count: number } | null>(null);
  const visibleCount = visible?.key === detailKey ? visible.count : 120;
  const shown = lines.slice(0, visibleCount);
  const hasMoreLines = shown.length < lines.length;
  const loadMoreLines = () => {
    if (hasMoreLines) {
      setVisible({ key: detailKey, count: Math.min(lines.length, visibleCount + 200) });
    }
  };

  if (!settled) {
    return (
      <View style={styles.empty}>
        <ActivityIndicator color={colors.accent} />
        <Text style={styles.status}>{t("git.loading")}</Text>
      </View>
    );
  }
  if (failed || !detail) {
    return (
      <View style={styles.empty}>
        <Text style={styles.status}>{t("git.commitFailed")}</Text>
      </View>
    );
  }
  return (
    <ScrollView
      contentContainerStyle={styles.detail}
      onScroll={({ nativeEvent }) => {
        const { layoutMeasurement, contentOffset, contentSize } = nativeEvent;
        if (layoutMeasurement.height + contentOffset.y >= contentSize.height - 320) loadMoreLines();
      }}
      scrollEventThrottle={64}
    >
      {/* The patch page carries no header, so what the header used to say lives
          here: the commit and its line, then who wrote it and when, in the same
          order the list row uses. The short sha is selectable because it is the
          thing a reader copies out. */}
      <Text selectable style={styles.detailSubject}>{commit.subject}</Text>
      <Text style={styles.detailMeta}>
        {`${commit.when} · `}
        <Text selectable style={styles.detailSha}>{commit.short}</Text>
        {` · ${commit.who}`}
      </Text>
      <CommitRefs refs={detail.refs} />
      <View style={styles.patch}>
        {shown.map((line, index) => (
          <Text key={index} selectable style={[styles.patchLine, roleStyle(styles, line.role)]}>
            {line.text === "" ? " " : line.text}
          </Text>
        ))}
        {hasMoreLines && (
          <Pressable accessibilityRole="button" onPress={loadMoreLines} style={styles.retry}>
            <Text style={styles.retryLabel}>{t("git.morePatchLines")}</Text>
          </Pressable>
        )}
      </View>
    </ScrollView>
  );
}

/**
 * Every ref that points at this commit.
 *
 * The list row has one line and shows git's short decoration, which drops local
 * branches once a commit carries several. Here there is room: the branches it is
 * on, the remote-tracking branches that carry it, and the tags cut on it — each
 * on its own row, because "is this released?" and "is this pushed?" are
 * different questions and a single run-together line answers neither well.
 */
function CommitRefs({ refs }: { refs: GitCommitRefs }) {
  const styles = useStyles();
  const { t } = useTranslation();
  // `HEAD` is listed first when the checkout is this commit: it is the answer to
  // "what am I looking at", and it can be true with no branch at all.
  const rows: { key: string; label: string; names: string[] }[] = [];
  if (refs.head) {
    rows.push({ key: "head", label: t("git.ref.checkedOut"), names: [] });
  }
  if (refs.branches.length) {
    rows.push({ key: "branches", label: t("git.ref.branches"), names: refs.branches });
  }
  if (refs.remotes.length) {
    rows.push({ key: "remotes", label: t("git.ref.remotes"), names: refs.remotes });
  }
  if (refs.tags.length) {
    rows.push({ key: "tags", label: t("git.ref.tags"), names: refs.tags });
  }
  if (rows.length === 0) {
    return null;
  }
  return (
    <View style={styles.refs}>
      {rows.map(row => (
        <View key={row.key} style={styles.refRow}>
          <Text style={styles.refLabel}>{row.label}</Text>
          <View style={styles.refChips}>
            {row.names.length === 0
              ? <Text style={styles.refChip}>{t("git.ref.yes")}</Text>
              : row.names.map(name => (
                  <Text key={name} selectable style={styles.refChip}>{name}</Text>
                ))}
          </View>
        </View>
      ))}
    </View>
  );
}

function roleStyle(styles: PanelStyles, role: PatchLine["role"]) {
  switch (role) {
    case "added": return styles.patchAdded;
    case "removed": return styles.patchRemoved;
    case "hunk": return styles.patchHunk;
    case "header": return styles.patchHeader;
    case "meta": return styles.patchMeta;
    default: return styles.patchPlain;
  }
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  panel: { position: "absolute", top: 0, bottom: 0, left: 0, right: 0, zIndex: 4, backgroundColor: theme.colors.surface },
  pressed: { backgroundColor: theme.colors.surfaceSubtle },
  list: { paddingTop: spacing.sm, paddingBottom: spacing.lg },
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    paddingLeft: spacing.sm,
    paddingRight: layout.gutter,
  },
  body: { flex: 1, minWidth: 0 },
  subject: { color: theme.colors.ink, fontSize: theme.font(14), lineHeight: theme.leading(19) },
  decorations: { color: theme.colors.accent, fontWeight: "600" },
  meta: { color: theme.colors.inkMuted, fontSize: theme.font(11), lineHeight: theme.leading(META_LINE) },
  detailSubject: { color: theme.colors.inkStrong, fontSize: theme.font(15), fontWeight: "700", lineHeight: theme.leading(22) },
  detailMeta: { color: theme.colors.inkMuted, fontSize: theme.font(11), marginTop: spacing.xs },
  detailSha: { color: theme.colors.inkSoft, fontFamily: monospace },
  // The refs block: a label per kind and its names as chips, so "released" and
  // "pushed" stay separate answers instead of one run-together string.
  refs: { marginTop: spacing.sm, gap: spacing.xs },
  refRow: { flexDirection: "row", alignItems: "flex-start", gap: spacing.sm },
  refLabel: { color: theme.colors.inkMuted, fontSize: theme.font(11), lineHeight: theme.leading(18), minWidth: 48 },
  refChips: { flex: 1, flexDirection: "row", flexWrap: "wrap", gap: spacing.xs },
  refChip: {
    color: theme.colors.accent,
    fontSize: theme.font(11),
    lineHeight: theme.leading(18),
    backgroundColor: theme.colors.accentSoft,
    borderRadius: radius.sm,
    paddingHorizontal: spacing.xs,
    overflow: "hidden",
  },
  empty: { flexGrow: 1, alignItems: "center", justifyContent: "center", gap: spacing.md, padding: spacing.lg },
  emptyContent: { alignItems: "center", gap: spacing.md },
  status: { color: theme.colors.inkMuted, textAlign: "center", fontSize: theme.font(14) },
  footer: { color: theme.colors.inkMuted, fontSize: theme.font(12), paddingVertical: spacing.md, textAlign: "center" },
  // The paging row: a full touch target rather than a line of text, because it
  // is the only way to the older half of a long history.
  loadMore: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: spacing.sm,
    minHeight: layout.touchTarget,
    paddingHorizontal: spacing.md,
    marginBottom: spacing.sm,
  },
  loadMoreLabel: { color: theme.colors.accent, fontSize: theme.font(13) },
  retry: { minHeight: layout.touchTarget, justifyContent: "center", paddingHorizontal: spacing.md, borderRadius: radius.md },
  retryLabel: { color: theme.colors.accent, fontSize: theme.font(14) },
  detail: { padding: layout.gutter, paddingBottom: spacing.lg },
  // The card is the frame; the *lines* carry the tint, so the colour runs the
  // full width of a row rather than stopping where the text does. The container
  // therefore has no padding of its own — each line pads itself.
  patch: {
    backgroundColor: theme.colors.surfaceSubtle,
    borderRadius: radius.md,
    marginTop: spacing.md,
    overflow: "hidden",
  },
  patchLine: {
    fontFamily: monospace,
    fontSize: theme.font(11),
    lineHeight: theme.leading(16),
    color: theme.colors.ink,
    paddingHorizontal: spacing.sm,
    // A blank patch line is a real line (context); it must keep its height.
    minHeight: theme.leading(16),
  },
  // A line's role is carried by a tinted band plus a solid bar at the left, not
  // by its text colour alone: on a phone the monospaced 11px text is small, and
  // a hue difference alone is hard to scan down a page of it. The bar is what a
  // reader follows with their thumb; the tint says which side of the diff they
  // are on without reading a single character.
  patchAdded: {
    color: theme.colors.success,
    backgroundColor: theme.colors.successSoft,
    borderLeftWidth: 2,
    borderLeftColor: theme.colors.success,
  },
  patchRemoved: {
    color: theme.colors.danger,
    backgroundColor: theme.colors.dangerSoft,
    borderLeftWidth: 2,
    borderLeftColor: theme.colors.danger,
  },
  patchHunk: {
    color: theme.colors.info,
    backgroundColor: theme.colors.infoSoft,
    borderLeftWidth: 2,
    borderLeftColor: theme.colors.info,
    marginTop: spacing.xs,
  },
  patchHeader: {
    color: theme.colors.inkSoft,
    fontWeight: "600",
    borderLeftWidth: 2,
    borderLeftColor: theme.colors.line,
  },
  patchMeta: { color: theme.colors.inkMuted, borderLeftWidth: 2, borderLeftColor: "transparent" },
  patchPlain: { color: theme.colors.inkSoft, borderLeftWidth: 2, borderLeftColor: "transparent" },
}));

type PanelStyles = ReturnType<typeof useStyles>;
