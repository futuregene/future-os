import type { GitCommitDetail, GitGraphListing } from "./types";
// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, expect, it, vi } from "vitest";
import { GitHistoryPanel } from "./GitHistoryPanel";
import { FOLD_RADIUS, GUTTER_PAD, LANE_PITCH } from "./laneMetrics";

/**
 * The desktop's Git history page, for one conversation's workspace.
 *
 * Which machine answered is not this component's business — it takes a
 * `GitHistorySource` — so both paths are driven here through the one seam they
 * share. What belongs to the panel is the picture: a row per commit, a lane
 * colour per row, and a click opening the commit's patch. The geometry itself is
 * `@future-os/git-graph`'s, tested there.
 */

const listLocal = vi.fn<(path: string, cursor?: string) => Promise<GitGraphListing>>();
const getLocal = vi.fn<(path: string, sha: string) => Promise<GitCommitDetail>>();
const listRemote = vi.fn<(desktopId: string, sessionId: string, cursor?: string) => Promise<GitGraphListing>>();
const getRemote = vi.fn<(desktopId: string, sessionId: string, sha: string) => Promise<GitCommitDetail>>();

vi.mock("../../integrations/tauri/invoke", () => ({
  invokeCommand: (command: string, args: Record<string, unknown>) => {
    if (command === "get_git_history") {
      return listLocal(args.path as string, args.cursor as string | undefined);
    }
    return getLocal(args.path as string, args.sha as string);
  },
}));

vi.mock("../remote-peer/remotePeerClient", () => ({
  listRemoteGitCommits: (...args: Parameters<typeof listRemote>) => listRemote(...args),
  getRemoteGitCommit: (...args: Parameters<typeof getRemote>) => getRemote(...args),
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

/**
 * A history as the host writes gutters — copied from a real `git log` of this
 * repository, not invented: two worktrees' worth of merges feeding a trunk, so
 * commits sit on lane 0, 1 and 2 and lanes genuinely interleave. Copying real
 * output matters because the decoder reads glyphs, not a shape someone imagined.
 */
const COMMITS = [
  { graph: "o             ", subject: "trunk tip", short: "aaa111", decorations: "HEAD -> main", when: "2 hours ago", who: "Rin" },
  { graph: "M─┐           ", subject: "merge the branch", short: "bbb222", decorations: "", when: "3 hours ago", who: "Rin" },
  { graph: "│ o           ", subject: "work on the branch", short: "ccc333", decorations: "", when: "4 hours ago", who: "Kai" },
  { graph: "o─┘           ", subject: "branch rejoins", short: "ddd444", decorations: "origin/feat", when: "5 hours ago", who: "Kai" },
  { graph: "│ M─┐         ", subject: "second branch merged", short: "eee555", decorations: "", when: "6 hours ago", who: "Jun" },
];

function listing(commits = COMMITS, overrides: Partial<GitGraphListing> = {}): GitGraphListing {
  return {
    commits,
    isRepo: true,
    path: "/Users/reader/repo",
    repoName: "repo",
    truncated: false,
    ...overrides,
  };
}

let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;

async function flush() {
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, 0));
  });
}

async function mount(source: { kind: "local"; path: string } | { desktopId: string; kind: "remote"; sessionId: string }) {
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  await act(async () => {
    root.render(<GitHistoryPanel source={source} />);
  });
  await flush();
}

beforeEach(() => {
  document.body.innerHTML = "";
  listLocal.mockReset().mockResolvedValue(listing());
  getLocal.mockReset().mockResolvedValue({
    patch: "commit aaa111\nAuthor: Rin\n\n    third\n\ndiff --git a/src/a.ts b/src/a.ts\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,2 +1,3 @@\n context\n+added line\n-removed line\n",
    refs: {
      branches: ["main"],
      head: true,
      remotes: ["origin/main"],
      tags: ["v1.0", "v1.1"],
    },
    short: "aaa111",
    truncated: false,
  });
  listRemote.mockReset().mockResolvedValue(listing());
  getRemote.mockReset().mockResolvedValue({
    patch: "",
    refs: { branches: [], head: false, remotes: [], tags: [] },
    short: "aaa111",
    truncated: false,
  });
});

/** The commit rows, in order. */
const rows = () => [...container.querySelectorAll<HTMLButtonElement>("[data-git-commit]")];

it("reads a local workspace's history through the local command", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  expect(listLocal).toHaveBeenCalledWith("/Users/reader/repo", "");
  expect(listRemote).not.toHaveBeenCalled();
  expect(rows()).toHaveLength(COMMITS.length);
  expect(container.textContent).toContain("trunk tip");
  expect(container.textContent).toContain("HEAD -> main");
});

it("does not read the history again when a parent re-renders with an equal source", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  expect(listLocal).toHaveBeenCalledTimes(1);
  // The review panel is re-rendered on every context poll (every 1.5 s while a
  // run is live, every 5 s once it settles), and what it hands down describes
  // the same workspace each time — but in a fresh object. A read is keyed by the
  // description, so replaying it must not buy another page of `git log`.
  for (let index = 0; index < 3; index++) {
    await act(async () => {
      root.render(<GitHistoryPanel source={{ kind: "local", path: "/Users/reader/repo" }} />);
    });
    await flush();
  }
  expect(listLocal).toHaveBeenCalledTimes(1);
  expect(rows()).toHaveLength(COMMITS.length);
});

it("does not redraw its rows when a parent re-renders with the same page", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  const before = rows()[0]!;
  await act(async () => {
    root.render(<GitHistoryPanel source={{ kind: "local", path: "/Users/reader/repo" }} />);
  });
  await flush();
  // The same DOM nodes survived: the rows are memoized on their own commit, its
  // geometry and the panel's stable open handler.
  expect(rows()[0]).toBe(before);
});

it("reads a remote conversation's history from the peer it belongs to", async () => {
  await mount({ desktopId: "desktop_a", kind: "remote", sessionId: "sess_1" });
  expect(listRemote).toHaveBeenCalledWith("desktop_a", "sess_1", "");
  expect(listLocal).not.toHaveBeenCalled();
  expect(rows()).toHaveLength(COMMITS.length);
});

it("draws lanes as strokes rather than glyphs", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  // Scoped to the lane pictures: the panel's own toolbar icons are SVG too.
  const svgs = container.querySelectorAll("[data-lane-graph]");
  // One picture per row.
  expect(svgs.length).toBe(COMMITS.length);
  // Every row has at least a commit dot; the box-drawing characters the host
  // sent are not in the DOM at all.
  expect(svgs[0]!.querySelector("circle")).not.toBeNull();
  // The box-drawing characters the host sent are in no text node: they were a
  // description of the picture, and the picture is strokes. (`o` is not checked
  // — it is an ordinary letter, and this fixture's subjects contain it.)
  for (const glyph of ["│", "─", "┴", "┘", "┐", "├", "┤", "┬"]) {
    expect(container.textContent).not.toContain(glyph);
  }
});

it("draws the bundle's thread dashed, and a lane's solid", async () => {
  // `┊` is the host's thread in the window's last column on a row that has no
  // commit of its own there: the lines past the window still run, but nothing
  // landed in that column, so the stroke may not claim a lane.
  listLocal.mockResolvedValue(listing([
    { graph: "o ", subject: "trunk tip", short: "aaa111", decorations: "HEAD -> main", when: "2 hours ago", who: "Rin" },
    { graph: "│ ┊ ", subject: "inside the window", short: "bbb222", decorations: "", when: "3 hours ago", who: "Kai" },
    { graph: "│ │ ", subject: "a plain lane", short: "ccc333", decorations: "", when: "4 hours ago", who: "Kai" },
  ]));
  await mount({ kind: "local", path: "/Users/reader/repo" });
  const strokes = (sha: string) => [...rows().find(row => row.textContent!.includes(sha))!.querySelectorAll("[data-lane-graph] line")]
    .map(line => line.getAttribute("stroke-dasharray"));
  // Only the bundle's own thread in that row is dashed; its neighbour is a lane.
  expect(strokes("bbb222")).toEqual([null, "2 4"]);
  expect(strokes("ccc333")).toEqual([null, null]);
  // A dashed thread is still a lane: the two rows lay their columns out alike.
  const xs = (sha: string) => [...rows().find(row => row.textContent!.includes(sha))!.querySelectorAll("[data-lane-graph] line")]
    .map(line => line.getAttribute("x1"));
  expect(xs("bbb222")).toEqual(xs("ccc333"));
});

it("draws a commit past the lane window as a diamond, not as the column's dot", async () => {
  // `*` is the host's mark for a commit whose line is folded into the sixth
  // column: the column is not that line's own, so the mark may not be the disc
  // that says "this column's commit".
  listLocal.mockResolvedValue(listing([
    { graph: "o           ", subject: "trunk tip", short: "aaa111", decorations: "HEAD -> main", when: "2 hours ago", who: "Rin" },
    { graph: "│ │ │ │ │ * ", subject: "folded branch tip", short: "bbb222", decorations: "origin/seventh", when: "3 hours ago", who: "Kai" },
  ]));
  await mount({ kind: "local", path: "/Users/reader/repo" });
  const folded = rows()[1]!.querySelector("[data-lane-graph]")!;
  expect(folded.querySelector("circle")).toBeNull();
  // The diamond is the only filled path in the row: threads are `<line>`s and a
  // connection is a path with `fill="none"`.
  const diamond = folded.querySelector("path:not([fill='none'])");
  expect(diamond).not.toBeNull();
  // `M <x> <top> L <right> <axis> L <x> <bottom> L <left> <axis> Z`: a square
  // turned 45°, whose four points sit on the dot's axis and column — not the
  // elbow a connection draws.
  const [x, top, right, axis, xAgain, bottom, left, axisAgain] = (diamond!.getAttribute("d") ?? "")
    .match(/-?\d+(\.\d+)?/g)!
    .map(Number) as [number, number, number, number, number, number, number, number];
  expect(xAgain).toBe(x);
  expect(axisAgain).toBe(axis);
  expect(right - x).toBe(FOLD_RADIUS);
  expect(x - left).toBe(FOLD_RADIUS);
  expect(axis - top).toBe(FOLD_RADIUS);
  expect(bottom - axis).toBe(FOLD_RADIUS);
  // It is drawn on the sixth column, and the window stops there: no seventh.
  expect(x).toBe(LANE_PITCH * 5 + GUTTER_PAD);
  // The row has no disc at all: the folded commit is marked, not drawn as the
  // column's own commit.
  expect(folded.querySelectorAll("circle")).toHaveLength(0);
});

it("puts the commit's dot on the subject's line, not in the gap between the lines", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  const dot = rows()[0]!.querySelector("circle")!;
  // The row stacks a subject and a metadata line, so the row's middle is the gap
  // between them: a dot there sits beside neither. It belongs on the first line,
  // which with a 17px subject line and a 15px metadata line in a 34px row puts
  // its centre at (34 - 32)/2 + 8.5 = 9.5.
  expect(dot.getAttribute("cy")).toBe("9.5");
  // A connection runs on the dot's own axis, so a merge's elbow leaves the dot's
  // height rather than the row's middle.
  const elbow = rows()[1]!.querySelector("path")!.getAttribute("d")!;
  expect(elbow).toContain(" 9.5 ");
});

it("says when, then the hash, then who made it", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  // One line, three fields: the date first ("is this the change I am after?"),
  // then the hash you copy out, then the author.
  expect(rows()[0]!.textContent).toContain("2 hours ago · aaa111 · Rin");
});

it("lists every ref on the open commit, one kind per row", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  await act(async () => {
    rows()[0]!.click();
  });
  await flush();

  // The row's decoration is one line and drops local branches once a commit
  // carries several; the detail asks for the whole set instead.
  const refs = container.querySelector("[data-git-refs]");
  expect(refs).not.toBeNull();
  const text = refs!.textContent ?? "";
  for (const name of ["main", "origin/main", "v1.0", "v1.1"]) {
    expect(text).toContain(name);
  }
  expect(text).toContain("Branches");
  expect(text).toContain("Remote");
  expect(text).toContain("Tags");
  // HEAD points at this commit, so the checkout is named too.
  expect(text).toContain("Here");
});

it("draws no refs block for a commit no ref points at", async () => {
  getLocal.mockResolvedValueOnce({
    patch: "commit aaa111\n",
    refs: { branches: [], head: false, remotes: [], tags: [] },
    short: "aaa111",
    truncated: false,
  });
  await mount({ kind: "local", path: "/Users/reader/repo" });
  await act(async () => {
    rows()[0]!.click();
  });
  await flush();

  expect(container.querySelector("[data-git-refs]")).toBeNull();
});

it("says which lane a row is on in words, not with a tinted edge", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  // The picture is what says which column a commit is on. A hairline of the
  // lane's colour used to sit at the row's left edge; pinned to the row rather
  // than to the lane column, it read as a stray border beside the graph.
  expect(container.querySelectorAll("[data-lane-stripe]")).toHaveLength(0);
  // The lane is still there to be read — in the picture, where the dot's x is
  // the lane column.
  const lanes = [...container.querySelectorAll("[data-lane-graph] circle")]
    .map((dot) => {
      return dot.getAttribute("cx");
    });
  expect(new Set(lanes).size).toBeGreaterThan(1);
});

it("opens a commit's patch, coloured by line role", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  await act(async () => {
    rows()[0]!.click();
  });
  await flush();

  expect(getLocal).toHaveBeenCalledWith("/Users/reader/repo", "aaa111");
  expect(container.textContent).toContain("added line");
  expect(container.textContent).toContain("removed line");

  const added = [...container.querySelectorAll("[data-patch-role]")]
    .find(node => node.getAttribute("data-patch-role") === "added");
  const removed = [...container.querySelectorAll("[data-patch-role]")]
    .find(node => node.getAttribute("data-patch-role") === "removed");
  expect(added?.className).toContain("text-success");
  expect(removed?.className).toContain("text-danger");
  // A tinted band and a bar at the left, not a text hue alone — the same
  // reading the phone gives a patch, so one patch looks the same on both.
  expect(added?.className).toContain("bg-success-soft");
  expect(added?.className).toContain("border-success");
  expect(removed?.className).toContain("bg-danger-soft");
  expect(removed?.className).toContain("border-danger");

  // Context is neither tinted nor barred, so the tinted rows are what stands
  // out. The bar is kept (transparent) so every line indents by the same
  // amount and the patch columns stay aligned.
  const context = [...container.querySelectorAll("[data-patch-role]")]
    .find(node => node.getAttribute("data-patch-role") === "plain");
  expect(context?.className).toContain("border-transparent");
  expect(context?.className).not.toContain("bg-success-soft");
  expect(context?.className).not.toContain("bg-danger-soft");
});

it("reads a remote commit's patch from the peer, not from this machine", async () => {
  await mount({ desktopId: "desktop_a", kind: "remote", sessionId: "sess_1" });
  await act(async () => {
    rows()[1]!.click();
  });
  await flush();
  expect(getRemote).toHaveBeenCalledWith("desktop_a", "sess_1", "bbb222");
  expect(getLocal).not.toHaveBeenCalled();
});

it("goes back from the patch to the list", async () => {
  await mount({ kind: "local", path: "/Users/reader/repo" });
  await act(async () => {
    rows()[0]!.click();
  });
  await flush();
  expect(rows()).toHaveLength(0);

  const back = container.querySelector<HTMLButtonElement>("[data-git-back]");
  await act(async () => {
    back!.click();
  });
  await flush();
  expect(rows()).toHaveLength(COMMITS.length);
});

it("says so instead of offering rows when the workspace is not a repository", async () => {
  listLocal.mockResolvedValue(listing([], { isRepo: false, repoName: "" }));
  await mount({ kind: "local", path: "/Users/reader/notes" });
  expect(rows()).toHaveLength(0);
  expect(container.textContent).toContain("not a Git repository");
});

it("shows a failure rather than an empty history", async () => {
  listLocal.mockRejectedValue(new Error("git not found"));
  await mount({ kind: "local", path: "/Users/reader/repo" });
  expect(container.textContent).toContain("git not found");
  expect(rows()).toHaveLength(0);
});

it("appends the next page instead of stopping at the first one", async () => {
  listLocal.mockResolvedValueOnce(listing(COMMITS, { truncated: true, cursor: "at:eee555" }));
  listLocal.mockResolvedValueOnce(listing([
    { decorations: "", graph: "│ o  ", short: "fff666", subject: "older work", when: "7 hours ago", who: "Jun" },
  ]));
  await mount({ kind: "local", path: "/Users/reader/repo" });
  expect(rows()).toHaveLength(COMMITS.length);

  const more = container.querySelector<HTMLButtonElement>("[data-git-load-more]")!;
  expect(more.textContent).toContain("Load older commits");
  await act(async () => {
    more.click();
  });
  await flush();

  // The cursor is where the page on screen stopped: one log, read from there.
  expect(listLocal).toHaveBeenLastCalledWith("/Users/reader/repo", "at:eee555");
  expect(rows()).toHaveLength(COMMITS.length + 1);
  expect(rows()[COMMITS.length]!.textContent).toContain("older work");
  // Nothing is left past this page, and the panel says so rather than leaving
  // the reader looking at a button that would return nothing.
  expect(container.querySelector("[data-git-load-more]")).toBeNull();
  expect(container.textContent).toContain("This is the oldest commit.");
});

it("keeps the rows already read when a page fails, and offers the retry", async () => {
  listLocal.mockResolvedValueOnce(listing(COMMITS, { truncated: true, cursor: "at:eee555" }));
  listLocal.mockRejectedValueOnce(new Error("git timed out"));
  await mount({ kind: "local", path: "/Users/reader/repo" });

  await act(async () => {
    container.querySelector<HTMLButtonElement>("[data-git-load-more]")!.click();
  });
  await flush();

  expect(rows()).toHaveLength(COMMITS.length);
  const more = container.querySelector<HTMLButtonElement>("[data-git-load-more]")!;
  expect(more.textContent).toContain("Could not read older commits");

  listLocal.mockResolvedValueOnce(listing([
    { decorations: "", graph: "│ o  ", short: "fff666", subject: "older work", when: "7 hours ago", who: "Jun" },
  ]));
  await act(async () => {
    more.click();
  });
  await flush();
  // The retry asks from the same place: the page that failed left the cursor
  // where it was, so nothing is skipped and nothing repeats.
  expect(listLocal).toHaveBeenLastCalledWith("/Users/reader/repo", "at:eee555");
  expect(rows()).toHaveLength(COMMITS.length + 1);
});

it("stops at the page it has when the peer cannot page, and says so", async () => {
  // A peer that predates paging answers the second request with the first page
  // again: nothing new arrives, and it still reports that more exists.
  listRemote.mockResolvedValueOnce(listing(COMMITS, { truncated: true }));
  listRemote.mockResolvedValueOnce(listing(COMMITS, { truncated: true }));
  await mount({ desktopId: "desktop_a", kind: "remote", sessionId: "sess_1" });

  await act(async () => {
    container.querySelector<HTMLButtonElement>("[data-git-load-more]")!.click();
  });
  await flush();

  expect(listRemote).toHaveBeenCalledTimes(2);
  // No row is drawn twice…
  expect(rows()).toHaveLength(COMMITS.length);
  // …and the button is gone, because pressing it again could not do anything.
  expect(container.querySelector("[data-git-load-more]")).toBeNull();
  expect(container.textContent).toContain("The oldest commits are not shown.");
});

it("re-reads the history when the reader asks for it again", async () => {
  // The refresh is the only way to see a commit made since the panel opened;
  // it re-reads the first page and drops the pages read past it.
  listLocal.mockResolvedValueOnce(listing(COMMITS, { truncated: true, cursor: "at:eee555" }));
  listLocal.mockResolvedValueOnce(listing([
    { decorations: "", graph: "│ o  ", short: "fff666", subject: "older work", when: "7 hours ago", who: "Jun" },
  ]));
  await mount({ kind: "local", path: "/Users/reader/repo" });
  await act(async () => {
    container.querySelector<HTMLButtonElement>("[data-git-load-more]")!.click();
  });
  await flush();
  expect(rows()).toHaveLength(COMMITS.length + 1);

  listLocal.mockResolvedValue(listing(COMMITS));
  await act(async () => {
    container.querySelector<HTMLButtonElement>("button[aria-label='Refresh history']")!.click();
  });
  await flush();
  // The first page again, not the appended rows: a refresh is not a page.
  expect(rows()).toHaveLength(COMMITS.length);
  expect(container.textContent).not.toContain("older work");
});

it("reads one page when the reader double-clicks, not two", async () => {
  // The button's `disabled` only exists after the next render, so two clicks in
  // one tick both arrive. The second must be ignored: the cursor it would send
  // is the same one, and two pages would splice the log onto itself.
  listLocal.mockResolvedValueOnce(listing(COMMITS, { truncated: true, cursor: "at:eee555" }));
  listLocal.mockResolvedValueOnce(listing([
    { decorations: "", graph: "│ o  ", short: "fff666", subject: "older work", when: "7 hours ago", who: "Jun" },
  ]));
  await mount({ kind: "local", path: "/Users/reader/repo" });
  const more = container.querySelector<HTMLButtonElement>("[data-git-load-more]")!;
  await act(async () => {
    more.click();
    more.click();
  });
  await flush();
  expect(listLocal).toHaveBeenCalledTimes(2);
  expect(rows()).toHaveLength(COMMITS.length + 1);
});

it("shows why a patch could not be read instead of an empty diff", async () => {
  getLocal.mockRejectedValue(new Error("patch too large"));
  await mount({ kind: "local", path: "/Users/reader/repo" });
  await act(async () => {
    rows()[0]!.click();
  });
  await flush();
  expect(container.textContent).toContain("patch too large");
  expect(container.querySelector("[data-patch-role]")).toBeNull();
});
