import type { MachineStatus, MachineSummary } from "../../remote/desktopStatus";
import type { RemoteSession, RemoteWorkspace } from "../../remote/types";
import {
  activeWorkspaces,
  archivedCatalogRows,
  isArchivedSession,
  isArchivedWorkspace,
  splitArchived,
  unreadableShelfMachines,
} from "../archived";
import {
  archivedRows,
  filterArchivedRows,
  pageArchivedRows,
  type CatalogRow,
} from "../sessionTree";

const session = (
  id: string,
  extra: Partial<RemoteSession> = {},
): RemoteSession => ({
  sessionId: id,
  threadId: `t-${id}`,
  title: id,
  streaming: false,
  ...extra,
});
const workspace = (
  id: string,
  extra: Partial<RemoteWorkspace> = {},
): RemoteWorkspace => ({ id, name: id, path: `C:\\work\\${id}`, ...extra });

const never = () => false;
const keys = (rows: CatalogRow[]) => rows.map(row => row.key);
const sessionKeys = (rows: CatalogRow[]) =>
  rows.filter(row => row.kind === "session").map(row => row.key);

describe("what counts as archived", () => {
  it("is the row's own flag, and nothing else", () => {
    expect(isArchivedSession(session("a", { archived: true }))).toBe(true);
    expect(isArchivedSession(session("a"))).toBe(false);
    // A desktop too old to report the field says nothing, which reads as active
    // — exactly what that desktop's own list still did.
    expect(isArchivedSession(session("a", { archived: undefined }))).toBe(false);
    expect(isArchivedWorkspace(workspace("w", { archived: true }))).toBe(true);
    expect(isArchivedWorkspace(workspace("w"))).toBe(false);
  });

  it("splits a list in two without dropping a row", () => {
    const { active, archived } = splitArchived([
      { session: session("a") },
      { session: session("b", { archived: true }) },
      { session: session("c") },
    ]);
    expect(active.map(row => row.session.sessionId)).toEqual(["a", "c"]);
    expect(archived.map(row => row.session.sessionId)).toEqual(["b"]);
  });

  it("hides archived workspaces from the default pages", () => {
    // Their conversations are hidden too, so a heading over none of them would
    // be a group the reader could open and find nothing in.
    expect(activeWorkspaces([workspace("open"), workspace("shelved", { archived: true })])
      .map(item => item.id)).toEqual(["open"]);
  });
});

describe("the archived shelf's rows", () => {
  it("draws a shelved workspace with its conversations, then the loose ones", () => {
    const rows = archivedRows(
      [
        session("in-shelf", { mode: "workspace", workspaceId: "w", archived: true }),
        session("loose", { archived: true }),
        // Archived because its workspace is, even though its own thread is not.
        session("carried", { mode: "workspace", workspaceId: "w", archived: true }),
        session("active", { mode: "workspace", workspaceId: "w" }),
      ],
      [workspace("w", { archived: true })],
      () => true,
    );
    expect(keys(rows)).toEqual([
      "archived-workspace:w",
      "in-shelf",
      "carried",
      "loose",
    ]);
    const heading = rows[0];
    expect(heading?.kind).toBe("workspace");
    expect(heading?.kind === "workspace" ? heading.count : null).toBe(2);
    // A conversation under a shelf sits one level in; a loose one starts at 0.
    expect(rows.map(row => (row.kind === "session" ? row.depth : "heading")))
      .toEqual(["heading", 1, 1, 0]);
  });

  it("files a workspace's shelved conversation under that workspace's heading", () => {
    const rows = archivedRows(
      [
        session("one", { mode: "workspace", workspaceId: "w", archived: true }),
        session("chat", { archived: true }),
      ],
      // The workspace itself is still in the active list; its heading earns its
      // place from the shelved row under it.
      [workspace("w", { name: "Live project" })],
      () => true,
    );
    expect(keys(rows)).toEqual(["archived-workspace:w", "one", "chat"]);
    const heading = rows[0];
    expect(heading?.kind).toBe("workspace");
    if (heading?.kind === "workspace") {
      expect(heading.workspace.name).toBe("Live project");
      expect(heading.count).toBe(1);
    }
  });

  it("leaves out conversations the caller does not own and rows that are active", () => {
    const rows = archivedRows(
      [
        session("elsewhere", { archived: true }),
        session("here", { archived: true }),
      ],
      [],
      item => item.sessionId === "here",
    );
    expect(sessionKeys(rows)).toEqual(["here"]);
  });

  it("folds a shelved workspace by the same id the active pages fold it by", () => {
    const sessions = [
      session("a", { mode: "workspace", workspaceId: "w", archived: true }),
    ];
    const open = archivedRows(sessions, [workspace("w", { archived: true })], () => true);
    expect(keys(open)).toEqual(["archived-workspace:w", "a"]);
    const folded = archivedRows(
      sessions,
      [workspace("w", { archived: true })],
      () => true,
      new Set(["w"]),
    );
    // The heading stays with its count, so a folded shelf still says how much is
    // behind it — the active pages' behaviour for a folded group.
    expect(keys(folded)).toEqual(["archived-workspace:w"]);
    expect(folded[0]?.kind === "workspace" ? folded[0].count : null).toBe(1);
  });

  it("shows both sections' empty case as an empty list", () => {
    expect(archivedRows([session("active")], [workspace("w")], () => true)).toEqual([]);
    expect(archivedRows([], [], never)).toEqual([]);
  });

  /**
   * Archiving shelves a conversation *with every fork under it*, so the shelf
   * holds trees. Drawing them back flat said a fork was an unrelated
   * conversation that happened to be shelved at the same time — reported as “I
   * archived the parent and two separate conversations appeared in the archive”.
   */
  it("keeps a parent and its forks as one tree, one level in", () => {
    const rows = archivedRows(
      [
        session("parent", { archived: true }),
        session("fork", { archived: true, parentSessionId: "parent" }),
      ],
      [],
      () => true,
    );
    // Parents are before children; the fold starts closed, so only the root is
    // drawn until it is opened.
    expect(sessionKeys(rows)).toEqual(["parent"]);
    expect(rows[0]?.kind === "session" ? rows[0].hasChildren : null).toBe(true);

    const open = archivedRows(
      [
        session("parent", { archived: true }),
        session("fork", { archived: true, parentSessionId: "parent" }),
      ],
      [],
      () => true,
      new Set(),
      undefined,
      new Set(["parent"]),
    );
    expect(sessionKeys(open)).toEqual(["parent", "fork"]);
    expect(open.map(row => (row.kind === "session" ? row.depth : null))).toEqual([0, 1]);
  });

  it("nests a shelved workspace's forks under their parent, one level deeper", () => {
    const rows = archivedRows(
      [
        session("parent", { mode: "workspace", workspaceId: "w", archived: true }),
        session("fork", { mode: "workspace", workspaceId: "w", archived: true, parentSessionId: "parent" }),
      ],
      [workspace("w", { archived: true })],
      () => true,
      new Set(),
      undefined,
      new Set(["parent"]),
    );
    expect(keys(rows)).toEqual(["archived-workspace:w", "parent", "fork"]);
    expect(rows.map(row => (row.kind === "session" ? row.depth : "heading")))
      .toEqual(["heading", 1, 2]);
  });

  it("treats a fork whose parent is not on the shelf as a root", () => {
    // The parent was restored on its own, or sits behind the page window: its
    // child is still a conversation the reader must be able to see and restore.
    const rows = archivedRows(
      [session("orphan", { archived: true, parentSessionId: "gone" })],
      [],
      () => true,
    );
    expect(sessionKeys(rows)).toEqual(["orphan"]);
    expect(rows[0]?.kind === "session" ? rows[0].depth : null).toBe(0);
  });
});

describe("the shelf across machines", () => {
  it("draws each machine's half, stamped with the machine that owns it", () => {
    const rows = archivedCatalogRows([
      { desktopId: "desk-a", sessions: [session("a", { archived: true })], workspaces: [] },
      {
        desktopId: "desk-b",
        sessions: [session("b", { mode: "workspace", workspaceId: "w-b", workspaceName: "B project", archived: true })],
        workspaces: [],
      },
    ], new Set());

    // The second machine's workspace list was never read, yet its shelved
    // conversation still gets the heading named by its row — and both rows keep
    // distinct keys, so one FlatList can hold them.
    expect(rows.map(row => row.key)).toEqual(["desk-a::a", "archived-workspace:desk-b:w-b", "desk-b::b"]);
    expect(rows.map(row => (row.kind === "section" ? undefined : row.desktopId)))
      .toEqual(["desk-a", "desk-b", "desk-b"]);
    const heading = rows[1];
    expect(heading?.kind === "workspace" ? heading.workspace.name : null).toBe("B project");
  });

  it("prefers the machine's own workspace list when it has one", () => {
    const rows = archivedCatalogRows([
      {
        desktopId: "desk-a",
        sessions: [],
        // A shelved workspace with nothing left inside it exists only here.
        workspaces: [workspace("w-empty", { name: "Empty shelf", archived: true })],
      },
    ], new Set());
    expect(rows.map(row => row.key)).toEqual(["archived-workspace:desk-a:w-empty"]);
  });

  it("draws one heading for a workspace that is in use and has a shelved conversation", () => {
    // The 115 build's duplicate: shelving one conversation out of a workspace
    // that stays in use. The machine's own workspace list already names that
    // workspace (it is active, not shelved), and the derivation that exists for
    // a *missing* list added a second copy of it — so the shelf drew the same
    // folder twice, each heading opening onto the same conversation.
    const rows = archivedCatalogRows([
      {
        desktopId: "desk-a",
        sessions: [
          session("hello", { mode: "workspace", workspaceId: "w-case", workspaceName: "case", archived: true }),
        ],
        workspaces: [workspace("w-case", { name: "case" })],
      },
    ], new Set());

    expect(rows.filter(row => row.kind === "workspace").length).toBe(1);
    expect(rows.map(row => row.key)).toEqual(["archived-workspace:desk-a:w-case", "desk-a::hello"]);
  });

  /**
   * The shelf opens a conversation by the key its own row's toggle reports.
   *
   * Reported from the phone: fork a conversation, archive the parent, follow the
   * archive entry, press the row's `+` — the glyph flipped and no fork appeared.
   * The row reported (and toggled) a machine-stamped key while the tree looked
   * the fold up by the bare session id, so the two never agreed.
   */
  it("opens a conversation's fork by the fold id its own row reports", () => {
    const sessions = [
      session("shelf-parent", { archived: true }),
      session("shelf-fork", { archived: true, parentSessionId: "shelf-parent" }),
    ];
    const closed = archivedCatalogRows([{ desktopId: "desk-a", sessions }], new Set());
    const parent = closed[0];
    expect(parent?.kind === "session" ? parent.hasChildren : null).toBe(true);

    const open = archivedCatalogRows(
      [{ desktopId: "desk-a", sessions }],
      new Set(),
      new Set([parent?.kind === "session" ? parent.foldId : ""]),
    );
    expect(sessionKeys(open)).toEqual(["desk-a::shelf-parent", "desk-a::shelf-fork"]);
    expect(open.map(row => (row.kind === "session" ? row.depth : null))).toEqual([0, 1]);
  });

  /**
   * The machine the phone is talking to folds by its bare session id, as its
   * conversations do on the three pages; a peer keeps its machine in the key.
   */
  it("shares the active machine's fold key with the pages it came from", () => {
    const sessions = [
      session("shelf-parent", { archived: true }),
      session("shelf-fork", { archived: true, parentSessionId: "shelf-parent" }),
    ];
    const own = archivedCatalogRows(
      [{ desktopId: "desk-a", sessions }],
      new Set(),
      new Set(["shelf-parent"]),
      "desk-a",
    );
    expect(own[0]?.kind === "session" ? own[0].foldId : null).toBe("shelf-parent");
    expect(sessionKeys(own)).toEqual(["desk-a::shelf-parent", "desk-a::shelf-fork"]);

    // A peer's id is that machine's: one fold must not open another's twin.
    const peer = archivedCatalogRows(
      [{ desktopId: "desk-b", sessions }],
      new Set(),
      new Set(["shelf-parent"]),
      "desk-a",
    );
    expect(sessionKeys(peer)).toEqual(["desk-b::shelf-parent"]);
  });

  it("honours the fold set by workspace id, as the active pages do", () => {
    const rows = archivedCatalogRows([
      {
        desktopId: "desk-a",
        sessions: [session("a", { mode: "workspace", workspaceId: "w", archived: true })],
        workspaces: [workspace("w", { archived: true })],
      },
    ], new Set(["w"]));
    expect(rows.map(row => row.kind)).toEqual(["workspace"]);
  });
});

describe("searching the shelf", () => {
  const rows = archivedRows(
    [
      session("alpha", { mode: "workspace", workspaceId: "w", archived: true }),
      session("beta", { mode: "workspace", workspaceId: "w", archived: true }),
      session("gamma", { archived: true }),
    ],
    [workspace("w", { archived: true })],
    () => true,
  );

  it("keeps the shelf when its own name matches", () => {
    // The reader asked for the shelf, so all of its conversations come with it.
    expect(sessionKeys(filterArchivedRows(rows, "w"))).toEqual(["alpha", "beta"]);
  });

  it("keeps only the conversations that match", () => {
    expect(sessionKeys(filterArchivedRows(rows, "alpha"))).toEqual(["alpha"]);
    expect(sessionKeys(filterArchivedRows(rows, "gamma"))).toEqual(["gamma"]);
  });

  it("keeps a matching conversation's forks with it", () => {
    // A match shown without the work it started is a row the reader cannot
    // explain; the subtree travels with the row it hangs under.
    const withFork = archivedRows(
      [
        session("parent", { archived: true }),
        session("fork", { archived: true, parentSessionId: "parent" }),
        session("other", { archived: true }),
      ],
      [],
      () => true,
      new Set(),
      undefined,
      new Set(["parent"]),
    );
    expect(sessionKeys(filterArchivedRows(withFork, "parent"))).toEqual(["parent", "fork"]);
    // A fork's own match is drawn on its own: the shelf cannot show it under a
    // parent that did not match.
    expect(sessionKeys(filterArchivedRows(withFork, "fork"))).toEqual(["fork"]);
  });

  it("drops a shelf with nothing left rather than drawing an empty heading", () => {
    const filtered = filterArchivedRows(rows, "gamma");
    expect(keys(filtered)).toEqual(["gamma"]);
    expect(filtered.some(row => row.kind === "workspace")).toBe(false);
  });


  it("passes over a recency caption, which belongs to the other page", () => {
    // The shelf and the recency page share one row type. Filtering the shelf must
    // not read a caption's title as a conversation's, and must not drop it *into*
    // a shelf either: it is skipped and the next row is judged on its own.
    const withCaption: CatalogRow[] = [
      { kind: "section", key: "section:active", titleKey: "sessions.activeSection", count: 1 },
      ...rows,
    ];
    expect(sessionKeys(filterArchivedRows(withCaption, "alpha"))).toEqual(["alpha"]);
    expect(filterArchivedRows(withCaption, "w").some(row => row.kind === "section")).toBe(false);
  });

  it("is case-insensitive and ignores a blank query", () => {
    expect(sessionKeys(filterArchivedRows(rows, "ALPHA"))).toEqual(["alpha"]);
    expect(filterArchivedRows(rows, "   ")).toBe(rows);
  });
});

describe("paging the shelf", () => {
  const many = (count: number) => Array.from(
    { length: count },
    (_, index) => session(`s${index}`, { archived: true }),
  );

  it("shows the first ten conversations and counts the rest", () => {
    const { rows, more } = pageArchivedRows(archivedRows(many(13), [], () => true), 10);
    expect(sessionKeys(rows)).toHaveLength(10);
    expect(more).toBe(3);
  });

  it("draws whole shelves, never a heading over nothing", () => {
    const sessions = [
      session("a", { mode: "workspace", workspaceId: "w1", archived: true }),
      session("b", { mode: "workspace", workspaceId: "w1", archived: true }),
      session("c", { mode: "workspace", workspaceId: "w2", archived: true }),
      session("d", { mode: "workspace", workspaceId: "w2", archived: true }),
    ];
    const rows = archivedRows(
      sessions,
      [workspace("w1", { archived: true }), workspace("w2", { archived: true })],
      () => true,
    );
    // A limit of three cannot hold two whole shelves of two, so the window ends
    // after the first shelf instead of cutting the second in half.
    const page = pageArchivedRows(rows, 3);
    expect(keys(page.rows)).toEqual(["archived-workspace:w1", "a", "b"]);
    expect(page.more).toBe(2);
  });


  it("counts an empty shelf as nothing when paging", () => {
    // A heading whose conversations were filtered away elsewhere costs no room:
    // it is stepped over, and the budget goes to the rows that have something
    // under them.
    const orphan: CatalogRow[] = [
      {
        kind: "workspace",
        key: "archived-workspace:w",
        workspace: workspace("w", { archived: true }),
        workspaceId: "w",
        count: 0,
      },
      ...archivedRows(many(3), [], () => true),
    ];
    const page = pageArchivedRows(orphan, 2);
    // Two real rows fit, not one: the empty heading did not spend part of the
    // budget on nothing.
    expect(sessionKeys(page.rows)).toEqual(["s0", "s1"]);
    expect(page.more).toBe(1);
  });

  it("always draws the first shelf, however large", () => {
    // Otherwise a limit smaller than one shelf would leave the reader a page
    // with no footer to open any further.
    const sessions = Array.from(
      { length: 12 },
      (_, index) => session(`s${index}`, { mode: "workspace", workspaceId: "w", archived: true }),
    );
    const rows = archivedRows(sessions, [workspace("w", { archived: true })], () => true);
    const page = pageArchivedRows(rows, 10);
    expect(sessionKeys(page.rows)).toHaveLength(12);
    expect(page.more).toBe(0);
  });

  it("counts nothing held back when the list fits", () => {
    const page = pageArchivedRows(archivedRows(many(2), [], () => true), 10);
    expect(sessionKeys(page.rows)).toHaveLength(2);
    expect(page.more).toBe(0);
  });
});

/**
 * An empty shelf is a statement about the machines the phone can read, not about
 * the archive: the page drew its catalogues only for machines that are
 * `connected`, and then worded the result as "nothing archived yet".
 */
describe("the machines whose shelves cannot be read", () => {
  const machine = (desktopId: string, status: MachineStatus): MachineSummary =>
    ({ desktopId, status, label: desktopId, active: false });

  it("names the paired machines that are not answering", () => {
    const machines = [
      machine("here", "connected"),
      machine("office", "offline"),
      machine("laptop", "preparing"),
    ];
    expect(unreadableShelfMachines(machines, { kind: "all" }).map(item => item.desktopId))
      .toEqual(["office", "laptop"]);
  });

  it("says nothing on a shelf where every machine answers", () => {
    expect(unreadableShelfMachines([machine("here", "connected")], { kind: "all" })).toEqual([]);
  });

  it("follows the picker's scope: a filtered-out machine is not one being asked about", () => {
    const machines = [machine("here", "connected"), machine("office", "offline")];
    expect(unreadableShelfMachines(machines, { kind: "desktop", desktopId: "here" })).toEqual([]);
    expect(unreadableShelfMachines(machines, { kind: "desktop", desktopId: "office" }))
      .toEqual([machine("office", "offline")]);
  });
});
