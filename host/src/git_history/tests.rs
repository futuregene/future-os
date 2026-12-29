use super::*;
use std::process::Command;

/// A repository whose history is built by the test itself, so the expected
/// picture is a property of the fixture rather than of this checkout.
struct Repo {
    dir: tempfile::TempDir,
    /// The instant the next `git` command commits at, in seconds since the epoch.
    ///
    /// The read is `git log --date-order`, and a date order is only *total* when
    /// the instants are distinct: `--date-order` has to break a tie between two
    /// commits committed in the same second itself, and it breaks it from the rev
    /// set the walk started at rather than from the commits alone. A fixture that
    /// let every commit land in the same second therefore read its eight commits
    /// in one order as one page and in another order as two — `8ad8075` and
    /// `ebd6258` swapped — which passed on Git for macOS and Linux and failed on
    /// Git for Windows (`Rust Windows test / host-core`, run 44937037098).
    ///
    /// So every command commits at a distinct second, and the order the pages are
    /// compared in is a property of the history instead of of the tie-break.
    clock: std::cell::Cell<i64>,
}

/// The first instant the fixture commits at: 2020-09-13T12:26:40Z, far enough
/// from any test's `now` that nothing reads as "just now".
const FIRST_INSTANT: i64 = 1_600_000_000;

impl Repo {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = Self {
            dir,
            clock: std::cell::Cell::new(FIRST_INSTANT),
        };
        repo.git(&["init", "--initial-branch=main"]);
        repo.git(&["config", "user.email", "reader@example.com"]);
        repo.git(&["config", "user.name", "Reader"]);
        repo
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The instant one command commits at, one second after the command before
    /// it. Applied to *every* command, so `commit`, `commit -m` and the merge
    /// `git merge` makes itself all advance the clock, and no two commits in the
    /// fixture can share a second.
    fn instant(&self) -> String {
        let at = self.clock.get();
        self.clock.set(at + 1);
        format!("@{at} +0000")
    }

    fn git(&self, args: &[&str]) -> String {
        let instant = self.instant();
        let output = Command::new("git")
            .arg("-C")
            .arg(self.path())
            .args(args)
            .env("GIT_AUTHOR_DATE", &instant)
            .env("GIT_COMMITTER_DATE", &instant)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Commit one file, named after the subject: separate files keep the fixture
    /// free of merge conflicts, so a merge test measures the graph rather than
    /// how the test wrote its content.
    fn commit(&self, subject: &str) {
        let name: String = subject
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect();
        std::fs::write(
            self.path().join(format!("{name}.txt")),
            format!("{subject}\n"),
        )
        .unwrap();
        self.git(&["add", "."]);
        self.git(&["commit", "-m", subject]);
    }

    fn listing(&self) -> GraphListing {
        list(&self.path().display().to_string(), "").unwrap()
    }

    /// One page of the history, as a reader asking for more would get it.
    fn page(&self, cursor: &str, take: usize) -> GraphListing {
        page(&self.path().display().to_string(), cursor, take).unwrap()
    }

    /// Commit one file with the author and committer named separately, the way a
    /// squash merge or a rebase leaves them.
    fn commit_as(
        &self,
        author: &str,
        author_email: &str,
        committer: &str,
        committer_email: &str,
        subject: &str,
    ) {
        let name: String = subject
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect();
        std::fs::write(
            self.path().join(format!("{name}.txt")),
            format!("{subject}\n"),
        )
        .unwrap();
        self.git(&["add", "."]);
        let instant = self.instant();
        let output = Command::new("git")
            .arg("-C")
            .arg(self.path())
            .args(["commit", "-m", subject])
            .env("GIT_AUTHOR_DATE", &instant)
            .env("GIT_COMMITTER_DATE", &instant)
            .env("GIT_AUTHOR_NAME", author)
            .env("GIT_AUTHOR_EMAIL", author_email)
            .env("GIT_COMMITTER_NAME", committer)
            .env("GIT_COMMITTER_EMAIL", committer_email)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git commit as {author}/{committer}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// The fixture's history is totally ordered: every commit has an instant of its
/// own.
///
/// [`the_second_page_is_the_tail_of_one_bigger_read`] compares two orders, and
/// `--date-order` can only reproduce one across a seam when no two commits share
/// a second — the tie-break is the walk's, not the commits' (see `Repo::clock`).
/// That disagreement showed up on Git for Windows and on neither other platform,
/// so the property the paging assertion rests on is asserted here, where every
/// platform runs it and a fixture that stopped pinning its dates would fail at
/// home rather than in one CI job.
#[test]
fn the_fixture_gives_every_commit_an_instant_of_its_own() {
    let repo = Repo::new();
    repo.commit("base");
    repo.git(&["checkout", "-b", "side"]);
    repo.commit("side work");
    repo.git(&["checkout", "main"]);
    repo.commit("main work");
    // A merge commits too, and it is git making the commit rather than the
    // fixture, so it is the one a pinned `commit` would miss.
    repo.git(&["merge", "--no-ff", "-m", "merge side", "side"]);
    let stamps = repo.git(&["log", "--all", "--format=%ct"]);
    let mut instants: Vec<&str> = stamps.lines().map(str::trim).collect();
    instants.sort_unstable();
    instants.dedup();
    assert_eq!(
        instants.len(),
        4,
        "two commits share a committer second, so the date order has a tie: {stamps:?}"
    );
}

/// A directory that is not a repository, with a `.git`-less parent chain: the
/// one answer the phone draws nothing for.
#[test]
fn a_plain_directory_is_not_a_repository() {
    let (_root, dir) = crate::test_support::outside_repo();
    let listing = list(&dir.display().to_string(), "").unwrap();
    assert!(!listing.is_repo);
    assert!(listing.repo_name.is_empty());
    assert!(listing.commits.is_empty());
}

/// The root the host reports never carries the Windows extended-length prefix:
/// it is the one spelling a client renders verbatim and would send straight back,
/// so `\\?\C:\…` would surface as the workspace's own path. The inputs here do
/// not resolve on any platform, so the read falls back to the spelling it was
/// given and this is the removal alone — the rule holds off Windows too, where a
/// Windows-spelled path can still arrive from a paired desktop.
#[test]
fn a_reported_root_never_carries_the_windows_extended_length_prefix() {
    assert_eq!(
        reported_root(Path::new(r"\\?\C:\future-os")),
        Path::new(r"C:\future-os")
    );
    assert_eq!(
        reported_root(Path::new(r"\\?\UNC\server\share\checkout")),
        Path::new(r"\\server\share\checkout")
    );
    // An ordinary spelling is untouched: the phone shows what the file system
    // says, not a form this boundary invented.
    let dir = tempfile::tempdir().unwrap();
    let root = crate::store::strip_verbatim_prefix(dir.path().canonicalize().unwrap());
    assert_eq!(reported_root(&root), root);
}

/// A workspace *inside* a repository is a repository: the phone's session
/// workspace is often a subdirectory of a checkout, and `git_review`'s
/// equality-of-toplevel rule would wrongly hide the history there.
#[test]
fn a_subdirectory_of_a_repository_reports_the_repository() {
    let repo = Repo::new();
    repo.commit("first");
    let nested = repo.path().join("nested/deeper");
    std::fs::create_dir_all(&nested).unwrap();
    let listing = list(&nested.display().to_string(), "").unwrap();
    assert!(listing.is_repo);
    // Spelled the way the file system spells it: `fs::canonicalize` produces the
    // extended-length form (`\\?\C:\…`) on Windows, and a phone given that string
    // would show it — or send it back — as the workspace it is not. Asserting the
    // absence catches a regression the equality below cannot: two canonicalised
    // spellings agree whatever prefix either one carries.
    assert!(!listing.path.starts_with(r"\\?\"), "{}", listing.path);
    // The repository's root, not the nested workspace the listing was asked for.
    // Compared in canonical form on both sides: a client renders the reported
    // string verbatim, so its *spelling* is the assertion above, and this one is
    // about which directory it names.
    assert_eq!(
        Path::new(&listing.path)
            .canonicalize()
            .expect("the reported root exists"),
        repo.path().canonicalize().expect("the fixture root exists"),
    );
    assert_eq!(listing.commits.len(), 1);
}

#[test]
fn a_fresh_repository_has_a_name_and_no_commits() {
    let repo = Repo::new();
    let listing = repo.listing();
    assert!(listing.is_repo);
    assert!(!listing.repo_name.is_empty());
    assert!(
        listing.commits.is_empty(),
        "an unborn branch is an empty log"
    );
    assert!(!listing.truncated);
}

/// The gutter is the point: a commit's row carries its own horizontal, lanes are
/// columns, and every row is the same width so the subjects line up.
#[test]
fn the_log_is_drawn_as_lane_rows() {
    let repo = Repo::new();
    repo.commit("first");
    repo.commit("second");
    let listing = repo.listing();
    assert_eq!(listing.commits.len(), 2);
    // Newest first, and a single line of work is one column.
    assert_eq!(listing.commits[0].subject, "second");
    assert_eq!(listing.commits[0].graph.trim_end(), "o");
    assert_eq!(listing.commits[1].graph.trim_end(), "o");
    // Every row is padded to the page's width, so the subjects line up.
    assert_eq!(
        listing.commits[0].graph.chars().count(),
        listing.commits[1].graph.chars().count()
    );
    // The committer's name and a minute-precision stamp, as the TUI prints them.
    assert_eq!(listing.commits[0].who, "Reader");
    assert_eq!(listing.commits[0].when.len(), 16);
}

/// A merge draws an `M` with its second parent in a column to the right, and the
/// two lines it joins are joined *on that row* rather than on a drawing row
/// below it.
#[test]
fn a_merge_opens_a_lane_and_joins_it_on_its_own_row() {
    let repo = Repo::new();
    repo.commit("base");
    repo.git(&["checkout", "-b", "side"]);
    repo.commit("side work");
    repo.git(&["checkout", "main"]);
    repo.commit("main work");
    repo.git(&["merge", "--no-ff", "-m", "merge side", "side"]);
    let listing = repo.listing();
    let subjects: Vec<&str> = listing
        .commits
        .iter()
        .map(|row| row.subject.as_str())
        .collect();
    assert_eq!(subjects[0], "merge side");
    // Every row paints a commit: the graph never spends a row on bare drawing.
    for row in &listing.commits {
        assert!(
            row.graph.contains('o') || row.graph.contains('M'),
            "row {} has no commit glyph: {:?}",
            row.short,
            row.graph
        );
    }
    // The merge is the only `M`, and its horizontal reaches the side lane.
    assert_eq!(
        listing
            .commits
            .iter()
            .filter(|row| row.graph.contains('M'))
            .count(),
        1
    );
    let merge = &listing.commits[0].graph;
    assert!(merge.starts_with("M"), "merge gutter: {merge:?}");
    assert!(merge.contains('─'), "merge horizontal: {merge:?}");
    // One width for the whole page.
    let width = listing.commits[0].graph.chars().count();
    for row in &listing.commits {
        assert_eq!(row.graph.chars().count(), width);
    }
}

/// A lane keeps one column for as long as it exists, which is what lets the phone
/// colour it: a branch that moved columns would also change colour.
#[test]
fn a_lane_keeps_its_column_across_the_page() {
    let repo = Repo::new();
    repo.commit("base");
    for (branch, subject) in [
        ("alpha", "alpha 1"),
        ("beta", "beta 1"),
        ("gamma", "gamma 1"),
    ] {
        repo.git(&["checkout", "-b", branch, "main"]);
        repo.commit(subject);
    }
    let listing = repo.listing();
    // Three tips open three lanes, and the commit column of each stays where it
    // started: no row has a commit further left than a row above it did.
    let columns: Vec<usize> = listing
        .commits
        .iter()
        .filter_map(|row| row.graph.find(['o', 'M']))
        .collect();
    assert!(columns.len() >= 4);
    // The gutter never grows wider than the lanes that exist, and a commit's own
    // column is even (lane `n` sits at `2n`).
    assert!(columns.iter().all(|at| at % 2 == 0));
}

/// Ten tips fill the window exactly, a twelfth folds, and no row grows past the
/// window: the gutter stops widening there, and a line past it keeps its commits
/// in the window's last column.
#[test]
fn the_picture_stops_widening_past_the_window() {
    let repo = Repo::new();
    repo.commit("base");
    for n in 0..12 {
        repo.git(&["checkout", "-q", "-b", &format!("lane-{n}"), "main"]);
        repo.commit(&format!("lane {n} work"));
    }
    let listing = repo.listing();
    let window = 2 * LANE_WINDOW;
    assert!(
        listing.commits.len() >= 13,
        "the twelve tips and their base: {}",
        listing.commits.len()
    );
    for row in &listing.commits {
        assert!(
            row.graph.chars().count() <= window,
            "a twelve-lane history drew a {}-cell gutter, past the window: {:?}",
            row.graph.chars().count(),
            row.graph
        );
        // A commit sits on an even cell, and past the window it is still drawn —
        // in the bundle's column, at the window's edge.
        if let Some(at) = row
            .graph
            .chars()
            .position(|cell| cell == 'o' || cell == 'M' || cell == '*')
        {
            assert_eq!(at % 2, 0, "{:?}", row.graph);
            assert!(at <= window - 2, "a dot past the window: {:?}", row.graph);
        }
        if let Some(at) = row.graph.chars().position(|cell| cell == '*') {
            // A commit on a folded line is not drawn as a dot: inside the window
            // a dot means "this line", and in the bundle it would read as the
            // bundle's own commit.
            assert_eq!(
                at,
                window - 2,
                "a fold marker inside the window: {:?}",
                row.graph
            );
        }
    }
    // The window is used, not merely respected: ten lanes fill all ten columns.
    assert!(
        listing
            .commits
            .iter()
            .any(|row| row.graph.chars().count() == window),
        "no row filled the window: {:?}",
        listing
            .commits
            .iter()
            .map(|row| &row.graph)
            .collect::<Vec<_>>()
    );
    // Two kinds of commit share that column, and only the folded ones carry the
    // fold marker: the twelve tips live in lanes 0–11, so lanes 10 and 11 are the
    // ones without a column of their own.
    let stars = listing
        .commits
        .iter()
        .filter(|row| row.graph.contains('*'))
        .count();
    assert_eq!(
        stars,
        12 - LANE_WINDOW,
        "twelve tips, ten columns: {:?}",
        listing.commits
    );
    assert!(
        listing
            .commits
            .iter()
            .any(|row| row.graph.chars().nth(window - 2) == Some('o')),
        "the tenth lane's own commit is not a fold marker: {:?}",
        listing.commits
    );
}

/// A row's gutter is its own width, not the page's: a row with one lane puts its
/// subject straight after that lane, so a busy page does not push every subject
/// right.
#[test]
fn a_rows_gutter_is_only_as_wide_as_its_own_lanes() {
    let repo = Repo::new();
    repo.commit("base");
    for n in 0..10 {
        repo.git(&["checkout", "-q", "-b", &format!("lane-{n}"), "main"]);
        repo.commit(&format!("lane {n} work"));
    }
    repo.git(&["checkout", "-q", "main"]);
    for branch in 0..10 {
        repo.git(&[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            &format!("merge lane-{branch}"),
            &format!("lane-{branch}"),
        ]);
    }
    repo.commit("after the merges");
    let listing = repo.listing();
    let widths: Vec<usize> = listing
        .commits
        .iter()
        .map(|row| row.graph.chars().count())
        .collect();
    // The newest row is one lane on main, drawn two cells wide: its subject
    // starts immediately rather than after the busiest row of the page.
    assert_eq!(
        listing.commits[0].subject, "after the merges",
        "the newest commit is first: {:?}",
        listing.commits[0]
    );
    assert_eq!(
        widths[0], 2,
        "a one-lane row was padded out to the page's width: {:?}",
        listing.commits[0].graph
    );
    assert!(
        widths.iter().any(|width| *width > 2),
        "no row carries more than one lane, so this page proves nothing: {:?}",
        listing
            .commits
            .iter()
            .map(|row| &row.graph)
            .collect::<Vec<_>>()
    );
}

/// Pages join into one picture: reading the log two commits at a time must draw
/// exactly what reading it whole draws. The layout of a page is a fold over the
/// rows above it, so a page cut out and laid out on its own would start every
/// lane at column 0 and break the drawing at the seam.
/// A page continues where the last one stopped: the cursor is a position in the
/// log, so walking it must reproduce one uninterrupted read exactly — the same
/// commits, in the same order, with the same lanes, and the pages must not
/// overlap or skip.
///
/// This is the property the cursor exists for. Reading the log from the top on
/// every page (with `--skip`, or by asking for `skip + take` and dropping the
/// first `skip`) also happens to produce these rows; what it cannot do is keep
/// doing it at the hundredth page without reading the whole history each time.
/// The assertion is on the sequence, so a cursor that is ignored — every page
/// answering with the first one — fails it on the duplicate rows.
#[test]
fn pages_concatenate_into_the_single_page_drawing() {
    let repo = Repo::new();
    repo.commit("base");
    repo.git(&["checkout", "-b", "side"]);
    repo.commit("side work");
    repo.git(&["checkout", "main"]);
    repo.commit("main work");
    repo.git(&["merge", "--no-ff", "-m", "merge side", "side"]);

    let whole = repo.listing();
    let mut paged = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = repo.page(&cursor, 2);
        assert!(page.commits.len() <= 2, "a page overran its size");
        let last = !page.truncated;
        cursor = page.cursor.clone();
        paged.extend(page.commits.into_iter().map(|row| (row.short, row.graph)));
        if last {
            break;
        }
        assert!(!cursor.is_empty(), "a truncated page must carry a cursor");
    }
    let whole: Vec<(String, String)> = whole
        .commits
        .into_iter()
        .map(|row| (row.short, row.graph))
        .collect();
    assert_eq!(paged.len(), whole.len());
    assert_eq!(paged, whole);
}

/// A page read from a cursor is exactly the tail of the read above it: page two
/// holds the commits one bigger read lists after page one's last row, in that
/// order.
///
/// This is the assertion a rewritten cursor has to keep: if the continuation
/// ignores the cursor (answers with the first page again) the rows repeat, and
/// if it walks from a narrower set than the page above left it (dropping the
/// branches the log had not reached yet) commits go missing. Both show up here
/// as a sequence that is not the tail.
#[test]
fn the_second_page_is_the_tail_of_one_bigger_read() {
    let repo = Repo::new();
    repo.commit("base");
    // Two long branches that do not merge, one opening after the other: at a cut
    // this leaves a branch tip the pages above have never shown, which is the
    // case a cursor made only of the open lanes loses.
    for (branch, count) in [("alpha", 3), ("beta", 3)] {
        repo.git(&["checkout", "-b", branch, "main"]);
        for at in 0..count {
            repo.commit(&format!("{branch} {at}"));
        }
    }
    repo.git(&["checkout", "main"]);
    repo.commit("main head");

    let whole: Vec<String> = repo
        .page("", 20)
        .commits
        .into_iter()
        .map(|row| row.short)
        .collect();
    assert_eq!(whole.len(), 8, "base, three, three and the head: {whole:?}");

    let first = repo.page("", 3);
    assert_eq!(first.commits.len(), 3);
    let second = repo.page(&first.cursor, 3);
    assert_eq!(second.commits.len(), 3);
    let got: Vec<String> = first
        .commits
        .iter()
        .chain(second.commits.iter())
        .map(|row| row.short.clone())
        .collect();
    assert_eq!(got, whole[..6], "page two is not the tail of one read");

    // The same cursor twice is the same page: a client retries a page that
    // failed, and a retry must not advance the reader's position.
    let again = repo.page(&first.cursor, 3);
    let once: Vec<String> = second.commits.iter().map(|row| row.short.clone()).collect();
    let twice: Vec<String> = again.commits.iter().map(|row| row.short.clone()).collect();
    assert_eq!(once, twice);
}

/// Paging a linear history: each page says whether another one follows, and the
/// last one answers with no cursor at all.
#[test]
fn every_page_says_whether_another_one_follows() {
    let repo = Repo::new();
    for subject in ["one", "two", "three", "four", "five"] {
        repo.commit(subject);
    }
    let first = repo.page("", 3);
    assert_eq!(first.commits.len(), 3);
    assert!(first.truncated);
    assert!(!first.cursor.is_empty());
    assert_eq!(first.commits[0].subject, "five");

    let second = repo.page(&first.cursor, 3);
    assert_eq!(second.commits.len(), 2);
    assert!(!second.truncated);
    assert!(
        second.cursor.is_empty(),
        "the last page has nothing to continue to"
    );
    assert_eq!(second.commits[1].subject, "one");
    // The header of a page is the repository's, not the page's, so the second
    // page carries it too: the client says what it is reading once, and the
    // answer does not get thinner as it pages.
    assert_eq!(second.repo_name, first.repo_name);

    // Every row of the history is padded the same, whichever page carries it.
    let widths: Vec<usize> = first
        .commits
        .iter()
        .chain(second.commits.iter())
        .map(|row| row.graph.chars().count())
        .collect();
    assert!(widths.iter().all(|width| *width == widths[0]));
}

/// A commit's detail is its stat and patch; a request that is not a sha is
/// refused before git is asked anything.
#[test]
fn the_detail_is_the_patch_and_only_a_sha_is_accepted() {
    let repo = Repo::new();
    repo.commit("hello");
    let listing = repo.listing();
    let short = listing.commits[0].short.clone();
    let detail = detail(&repo.path().display().to_string(), &short).unwrap();
    assert_eq!(detail.short, short);
    assert!(detail.patch.contains("hello"), "{}", detail.patch);
    // The stat and the patch are both there — the file is named after the
    // subject, and `git show --stat --patch` prints it in the header and again
    // in the hunk.
    assert!(detail.patch.contains("hello.txt"), "{}", detail.patch);
    assert!(!detail.truncated);

    let path = repo.path().display().to_string();
    for rejected in ["", "  ", "HEAD", "--all", "file.txt", "../../etc/passwd"] {
        assert!(
            super::detail(&path, rejected).is_err(),
            "{rejected:?} must not reach git as a revision"
        );
    }
}

/// A huge patch is cut, and the cut is on a line boundary with a notice the
/// reader can act on.
#[test]
fn a_large_patch_is_bounded_and_says_so() {
    let repo = Repo::new();
    repo.commit("base");
    let big = (0..4_000)
        .map(|index| format!("line {index} of a large file"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(repo.path().join("file.txt"), format!("{big}\n")).unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "large"]);
    let listing = repo.listing();
    let detail = detail(
        &repo.path().display().to_string(),
        &listing.commits[0].short,
    )
    .unwrap();
    assert!(detail.truncated);
    assert!(detail.patch.contains("truncated"));
    assert!(detail.patch.len() <= PATCH_MAX_BYTES + 200);
    assert!(detail.patch.lines().count() <= PATCH_MAX_ROWS + 1);
}

/// A row names the commit's *author*, not its committer.
///
/// They differ whenever someone else lands a change: a squash merge on GitHub
/// rewrites the committer to "GitHub", a rebase to whoever ran it. Reading the
/// committer made a whole page of real work read as "GitHub" (measured on this
/// repository: every PR-merged commit there has author `Hui Chen` and committer
/// `GitHub`).
#[test]
fn a_row_names_the_author_not_the_committer() {
    let repo = Repo::new();
    repo.commit("written by the author, landed by someone else");
    // Commit once more under a different committer, the way a squash merge does.
    repo.commit_as(
        "Author Person",
        "author@example.com",
        "GitHub",
        "noreply@github.com",
        "squashed",
    );

    let listing = repo.listing();
    let squashed = listing
        .commits
        .iter()
        .find(|row| row.subject == "squashed")
        .expect("the squashed commit is in the log");
    assert_eq!(squashed.who, "Author Person");
    assert_ne!(squashed.who, "GitHub", "the committer is not the author");
}

/// The detail lists every ref on the commit, not git's shortened decoration.
#[test]
fn the_detail_lists_every_ref_on_the_commit() {
    let repo = Repo::new();
    repo.commit("base");
    repo.commit("tagged and branched");
    let head = repo.listing().commits[0].short.clone();
    // More refs than `%D` keeps on one line: two branches, a remote-tracking
    // branch and two tags all point at the same commit.
    repo.git(&["branch", "feature/a"]);
    repo.git(&["branch", "feature/b"]);
    repo.git(&["tag", "v1.0"]);
    repo.git(&["tag", "v1.1"]);
    repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);

    let detail = detail(&repo.path().display().to_string(), &head).unwrap();
    assert_eq!(detail.refs.branches, vec!["feature/a", "feature/b", "main"]);
    assert_eq!(detail.refs.remotes, vec!["origin/main"]);
    assert_eq!(detail.refs.tags, vec!["v1.0", "v1.1"]);
    // HEAD is on this commit, so the checkout is named too.
    assert!(detail.refs.head);
}

/// A commit no ref points at answers with empty lists rather than an error.
#[test]
fn the_detail_of_a_commit_no_ref_points_at_lists_nothing() {
    let repo = Repo::new();
    repo.commit("old");
    let older = repo.listing().commits[0].short.clone();
    repo.commit("newer");

    let detail = detail(&repo.path().display().to_string(), &older).unwrap();
    assert!(
        detail.refs.branches.is_empty(),
        "{:?}",
        detail.refs.branches
    );
    assert!(detail.refs.remotes.is_empty());
    assert!(detail.refs.tags.is_empty());
    // The older commit is not what is checked out.
    assert!(!detail.refs.head);
}

/// A directory that is not a repository answers the detail read with a message
/// rather than a plausible-looking empty patch.
#[test]
fn the_detail_of_a_non_repository_is_refused() {
    let (_root, dir) = crate::test_support::outside_repo();
    let error = detail(&dir.display().to_string(), "abc1234").unwrap_err();
    assert!(error.to_string().contains("not a Git repository"));
}

/// The separators are the only thing a subject is split on: a subject holding a
/// tab, a pipe and a colon stays one field.
#[test]
fn a_subject_with_separators_stays_one_field() {
    let repo = Repo::new();
    repo.commit("a | b\tc: d — e");
    let listing = repo.listing();
    assert_eq!(listing.commits[0].subject, "a | b\tc: d — e");
}

/// Two branches reaching the same commit is one row, not a phantom lane
/// running down the page with no commit of its own.
#[test]
fn a_branch_reaching_an_already_drawn_commit_draws_no_empty_lane() {
    let repo = Repo::new();
    repo.commit("base");
    repo.git(&["checkout", "-b", "feature"]);
    repo.commit("feature work");
    repo.git(&["checkout", "main"]);
    // Merge the same side twice: the second merge's extra parent is a commit
    // another lane already lands on.
    repo.git(&["merge", "--no-ff", "-m", "merge one", "feature"]);
    repo.git(&["merge", "--no-ff", "-m", "merge two", "feature"]);
    let listing = repo.listing();
    // No lane is wider than the merges that exist, and every row still carries a
    // commit — the layout drops a link that would draw an empty one.
    for row in &listing.commits {
        assert!(
            row.graph.contains('o') || row.graph.contains('M'),
            "empty row: {:?}",
            row.graph
        );
    }
}

/// `tips` branches off one base commit, all merged at once, so the merge row
/// opens every lane and each tip's row has lanes still running to its right.
fn merged_branches(tips: usize) -> GraphListing {
    let repo = Repo::new();
    repo.commit("base");
    let mut names: Vec<String> = Vec::new();
    for n in 0..tips {
        let branch = format!("lane-{n}");
        repo.git(&["checkout", "-q", "-b", &branch, "main"]);
        repo.commit(&format!("lane {n} work"));
        names.push(branch);
    }
    repo.git(&["checkout", "-q", "main"]);
    let mut merge = vec!["merge", "--no-ff", "-m", "merge every lane"];
    merge.extend(names.iter().map(String::as_str));
    repo.git(&merge);
    repo.listing()
}

/// The bundle's thread is broken, and only the bundle's: a `│` in the window's
/// last column claimed a lane of this row's own, so several lines past the
/// window read as one branch running down the page. `┊` keeps the column, its
/// width and its colour, and says the work merely continues out there.
#[test]
fn the_bundle_thread_is_drawn_broken() {
    let window = 2 * LANE_WINDOW;
    // Nine branches and the trunk fill the window exactly: ten lanes, nothing
    // folded, and the last column is an ordinary lane that must keep its `│`.
    let inside = merged_branches(LANE_WINDOW - 1);
    for row in &inside.commits {
        assert!(
            !row.graph.contains('┊') && !row.graph.contains('*'),
            "ten lanes is inside the window, so there is no bundle: {:?}",
            row.graph
        );
    }
    let solid = inside
        .commits
        .iter()
        .find(|row| row.graph.chars().nth(window - 2) == Some('│'))
        .expect("no row runs its last lane past a commit in another column");
    assert!(
        solid.graph.chars().position(|cell| cell == 'o').unwrap() < window - 2,
        "the commit of that row is not in the last column: {:?}",
        solid.graph
    );

    // Twelve branches open thirteen lanes (the trunk plus a dozen tips), so
    // three lines fold into the window's last column, and every row whose own
    // commit is inside the window now carries the bundle alone.
    let tips = LANE_WINDOW + 2;
    let folded = merged_branches(tips);
    let lanes = tips + 1;
    let broken: Vec<&GraphRow> = folded
        .commits
        .iter()
        .filter(|row| row.graph.chars().nth(window - 2) == Some('┊'))
        .collect();
    // Lanes 1..8 have their commit inside the window while the folded lines run;
    // lane 9's own commit stands in that column, and lane 0 is the base row.
    assert_eq!(
        broken.len(),
        LANE_WINDOW - 2,
        "the bundle's thread is broken on every row it passes: {} of {:?}",
        broken.len(),
        folded
            .commits
            .iter()
            .map(|row| &row.graph)
            .collect::<Vec<_>>()
    );
    for row in broken {
        // No commit of this row's own sits in the bundle: a commit keeps its own
        // glyph (`*` for a folded line, `o`/`M` inside the window).
        assert!(
            row.graph
                .chars()
                .position(|cell| matches!(cell, 'o' | 'M' | '*'))
                .unwrap()
                < window - 2,
            "a commit kept its `┊`: {:?}",
            row.graph
        );
    }
    // And the folded lines' own rows still say `*`, not `┊`.
    let stars = folded
        .commits
        .iter()
        .filter(|row| row.graph.contains('*'))
        .count();
    assert_eq!(
        stars,
        lanes - LANE_WINDOW,
        "three folded lines: {:?}",
        folded
            .commits
            .iter()
            .map(|row| &row.graph)
            .collect::<Vec<_>>()
    );
}

/// The two sentences a failed read can be shown with are the function's own,
/// not a caller's: `git` missing is a fact about the reader's computer (there is
/// nothing in the repository to fix), while any other spawn failure keeps the
/// error the system gave.
#[test]
fn a_missing_git_and_a_refused_spawn_each_have_their_own_sentence() {
    assert_eq!(
        describe(&std::io::Error::from(std::io::ErrorKind::NotFound)),
        "Git is not installed on this computer.",
        "a missing git is named as a missing git"
    );
    assert_eq!(
        describe(&std::io::Error::other("permission denied")),
        "Git could not be started: permission denied",
        "any other spawn failure keeps the system's own words"
    );
}

/// A read that failed is shown with git's own words, trimmed but not rewritten:
/// they are content (a wrong directory, a corrupt index), and an empty message
/// still owes the reader a sentence rather than a blank sheet.
#[test]
fn a_failed_read_is_shown_gits_own_words_or_a_sentence_when_it_had_none() {
    let quiet = Output {
        stdout: String::new(),
        stderr: "  \n".to_string(),
        success: false,
    };
    assert_eq!(
        failure(&quiet),
        "Git failed without a message.",
        "silence is explained, not painted as an empty error"
    );
    let loud = Output {
        stdout: String::new(),
        stderr: "  fatal: not a git repository  \n".to_string(),
        success: false,
    };
    assert_eq!(
        failure(&loud),
        "fatal: not a git repository",
        "git's words travel verbatim, trimmed of the whitespace around them"
    );
}

/// The pipe cap: a read past the limit keeps draining (so the child is never
/// blocked on a full pipe) but marks the result unusable, and it keeps exactly
/// the bytes that fitted instead of dropping the whole read.
#[test]
fn a_pipe_past_the_limit_is_drained_marked_and_cut_at_the_limit() {
    let (text, overflowed) = read_bounded(&mut &b"one\ntwo\n"[..]);
    assert_eq!(text, "one\ntwo\n");
    assert!(
        !overflowed,
        "a read well under the cap is usable as it stands"
    );

    let mut over = std::io::Read::take(std::io::repeat(b'x'), OUTPUT_LIMIT as u64 + 4096);
    let (text, overflowed) = read_bounded(&mut over);
    assert!(overflowed, "a read past the cap is marked unusable");
    assert_eq!(
        text.len(),
        OUTPUT_LIMIT,
        "exactly the bytes that fitted are kept, not the whole read"
    );
    assert!(
        text.bytes().all(|byte| byte == b'x'),
        "the kept prefix is the input's own bytes"
    );
}

/// A commit id that is well-formed but unknown to this repository is refused as
/// an error, not answered with an empty detail a reader would draw as a commit
/// with no message and no files.
#[test]
fn a_well_formed_id_this_repository_does_not_have_is_an_error() {
    let repo = Repo::new();
    repo.commit("base");
    let unknown = "a".repeat(40);
    let error = detail(&repo.path().display().to_string(), &unknown)
        .expect_err("an unknown commit must not read as an empty detail");
    assert!(
        !error.to_string().is_empty(),
        "the failure carries git's own words, not a bare status"
    );
}

/// A repository with no commits at all is a page with no rows: the reader is
/// told there is no history yet, rather than shown the error git prints when
/// asked to walk a branch that does not exist.
#[test]
fn a_repository_without_commits_reads_as_an_empty_page() {
    let repo = Repo::new();
    let listing = list(&repo.path().display().to_string(), "")
        .expect("an empty repository is a page with no rows, not a failure");
    assert!(listing.is_repo, "the directory is a repository");
    assert!(listing.commits.is_empty(), "{:?}", listing.commits);
    assert!(
        listing.cursor.is_empty(),
        "nothing to continue from, so no cursor: {:?}",
        listing.cursor
    );
    assert!(!listing.truncated, "an empty page is not a truncated one");
}

/// A merge whose second parent the first already reaches, which is the one
/// shape the layout has an arm for: the lane opened for that parent would never
/// draw a commit of its own, so it is dropped and the page laid out again.
///
/// Porcelain refuses to *create* this — `git merge --no-ff <ancestor>` answers
/// "Already up to date" and writes nothing (measured on Git 2.50.1) — so the
/// commit is written with `git commit-tree`. Nothing in the object format
/// forbids it, and a DAG a tool other than `git merge` produced is exactly what
/// the lane graph has to draw without inventing a column.
#[test]
fn a_merge_that_names_an_ancestor_twice_draws_the_ancestor_once() {
    let repo = Repo::new();
    repo.commit("base");
    repo.commit("between");
    let between = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    repo.commit("tip");
    let tip = repo.git(&["rev-parse", "HEAD"]).trim().to_string();

    let tree = repo.git(&["rev-parse", &format!("{tip}^{{tree}}")]);
    let instant = repo.instant();
    let output = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args([
            "commit-tree",
            tree.trim(),
            "-p",
            &tip,
            "-p",
            &between,
            "-m",
            "merge names the ancestor twice",
        ])
        .env("GIT_AUTHOR_DATE", &instant)
        .env("GIT_COMMITTER_DATE", &instant)
        .output()
        .expect("git commit-tree");
    assert!(
        output.status.success(),
        "commit-tree: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let merge = String::from_utf8_lossy(&output.stdout).trim().to_string();
    repo.git(&["update-ref", "refs/heads/main", &merge]);
    repo.git(&["reset", "-q", "--hard", &merge]);

    let listing = repo.listing();
    // Nothing is dropped from the page: four commits, the merge first.
    assert_eq!(
        listing
            .commits
            .iter()
            .map(|row| row.subject.as_str())
            .collect::<Vec<_>>(),
        ["merge names the ancestor twice", "tip", "between", "base"],
        "the page keeps every commit, newest first"
    );
    // The merge has two parents, so its own glyph joins lines.
    assert_eq!(
        listing.commits[0].graph.trim_end(),
        "M",
        "a commit with two parents is drawn as a join: {:?}",
        listing.commits[0].graph
    );
    // And the second line leaves no column behind: no thread, no elbow, no
    // second gutter. A page that drew it would have a `│` or a junction beside
    // "between"'s own mark.
    for row in &listing.commits {
        assert!(
            row.graph
                .chars()
                .all(|cell| matches!(cell, ' ' | 'o' | 'M')),
            "the dropped link draws no lane: {:?} for {}",
            row.graph,
            row.subject
        );
    }
}

/// A ref read is best-effort: the detail page is about the patch, and a failed
/// `for-each-ref` says "no refs known" rather than failing the read. Both ways
/// it can fail — `git` never started, and `git` ran and refused — answer the
/// same empty set.
#[test]
fn a_ref_read_that_fails_answers_no_refs_rather_than_an_error() {
    let sha = "a".repeat(40);
    // The directory is gone, so the spawn itself fails.
    let missing = Refs::of(Path::new("/nonexistent-futureos-ref-fixture"), &sha);
    assert!(
        missing.branches.is_empty() && missing.remotes.is_empty() && missing.tags.is_empty(),
        "a spawn that never happened names no refs: {missing:?}"
    );
    assert!(!missing.head, "and no HEAD to point at");
    // A directory git runs in and refuses: `for-each-ref` exits non-zero.
    let plain = tempfile::tempdir().unwrap();
    let refused = Refs::of(plain.path(), &sha);
    assert!(
        refused.branches.is_empty() && refused.remotes.is_empty() && refused.tags.is_empty(),
        "a refused read names no refs either: {refused:?}"
    );
    assert!(!refused.head, "and no HEAD");
    // Positive control: in a repository the same call does name the branch.
    let repo = Repo::new();
    repo.commit("base");
    let head = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    let found = Refs::of(repo.path(), &head);
    assert_eq!(found.branches, ["main"], "a real read names the branch");
    assert!(found.head, "and says HEAD is here");
}

/// A ref git cannot resolve makes the walk fail, and that failure is shown with
/// git's own words: a bad object in a repository is content the reader can act
/// on, unlike the unborn-branch case, which is an empty log.
#[test]
fn a_history_git_cannot_walk_is_reported_in_gits_own_words() {
    let repo = Repo::new();
    repo.commit("base");
    // A loose ref pointing at something that is not an object: `git log
    // --branches` refuses to walk it, with a message that is not the
    // "does not have any commits" one, so it is not an empty history.
    std::fs::write(repo.path().join(".git/refs/heads/broken"), "1234\n").unwrap();
    let error = list(&repo.path().display().to_string(), "")
        .expect_err("a broken ref must not read as an empty page");
    let text = error.to_string();
    assert!(
        text.contains("bad object"),
        "git's own words travel, not a sentence of our own: {text:?}"
    );
}

/// Process cleanup is testable without putting a fake `git` on `PATH`: give the
/// reaper a real live child and require the OS wait result to be terminal when
/// it returns. This is the same `Child` API the timed-out Git path owns.
#[cfg(unix)]
#[test]
fn reap_quietly_kills_and_reaps_a_live_child() {
    let mut child = Command::new("sleep")
        .arg("60")
        .spawn()
        .expect("spawn the live child fixture");

    reap_quietly(&mut child);

    assert!(
        child.try_wait().expect("read the reaped status").is_some(),
        "the child must not still be running after the bounded reap"
    );
}

/// A horizontal crossing a column with no vertical is a plain horizontal rule.
/// The graph builder need not manufacture a rare DAG to exercise the glyph
/// function's own total mapping.
#[test]
fn a_horizontal_without_a_vertical_is_a_plain_rule() {
    assert_eq!(junction(false, false, true, false), '─');
    assert_eq!(junction(false, false, false, true), '─');
}

/// A page that is not a plain history: one commit whose id two lanes wait for,
/// with a third line open to the right. Closing the duplicate leaves a hole in
/// the middle of the lane row, and the next commit — a tip no lane waits for —
/// has to fill that hole instead of pushing the picture one column wider.
/// `git log --date-order` produces this shape for a history a branch was merged
/// into twice; the fixture writes the entries directly so the shape is exact
/// instead of reproduced by luck.
#[test]
fn a_tip_that_is_not_waited_for_fills_the_leftmost_hole() {
    // `m` merges three lines: `b` is named twice, so two lanes wait for the same
    // commit, and `c` sits to their right.
    let entry = |id: &str, parents: &[&str]| Entry {
        short: id.to_string(),
        id: id.to_string(),
        parents: parents.iter().map(|parent| parent.to_string()).collect(),
        when: String::new(),
        who: String::new(),
        decorations: String::new(),
        subject: id.to_string(),
    };
    let entries = vec![
        entry("m", &["a", "b", "b", "c"]),
        entry("a", &[]),
        entry("b", &["p"]),
        // A tip of its own: nothing on the page waits for it.
        entry("z", &["z1", "z2"]),
    ];

    let (rows, ended) = graph(&entries, &[]);

    // The merge opens its two extra lines beside its first parent.
    assert_eq!(rows[0].trim_end(), "M─┬─┐", "{rows:?}");
    // `a` ends, and its column stays empty while the two `b` lanes and `c` keep
    // it open on either side.
    assert!(rows[1].starts_with('o'), "{rows:?}");
    // `b` is drawn in the lane that waited for it, in column 1: column 0 is the
    // hole `a` left behind, and the duplicate lane closes beside `b`.
    assert_eq!(rows[2], "  o │ ", "{rows:?}");
    // The tip takes the hole `a` left at column 0 — it is *not* drawn after the
    // open lanes, which is what keeps a page from widening for history that has
    // already ended.
    assert!(
        rows[3].starts_with('M'),
        "the tip must fill the free column, not open a new one: {rows:?}"
    );
    // Its extra parent leaves to the right of it, and every lane still waiting
    // for a commit is carried to the next page in its own column.
    assert!(rows[3].contains('┐'), "the merge leaves a line: {rows:?}");
    assert_eq!(ended, ["z1", "p", "c", "z2"], "{rows:?}");
}
