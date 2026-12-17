//! `future workspace` — manage the desktop app's workspaces.
//!
//! A workspace is the directory a workspace conversation is filed under. The
//! records live in the desktop app's database (`~/.future/app/app.db`), which is
//! the same store the app's own new-conversation dialog and a paired phone
//! write: a workspace added here shows up in the desktop app's sidebar and on
//! the phone once the app publishes its catalogue. No running desktop app is
//! needed for the write, exactly as `future desktop settings` needs none.
//!
//! The rules — `~` expansion, the directory having to exist, the name defaulting
//! to the directory's own name, and one directory meaning one workspace however
//! it is spelled — are `future-app-workspaces`, shared with the desktop backend,
//! so `future workspace add` and the app's dialog cannot drift apart. The same
//! crate owns the other way a workspace appears: a session cwd change files that
//! conversation under the directory's workspace, which is what
//! `session set --cwd` calls (`file_session_cwd` below) and what the desktop app
//! does when it observes the change.

use crate::help;
use crate::output::Output;
use future_app_workspaces as workspaces;
use rusqlite::Connection;
use serde_json::json;
use std::path::PathBuf;

type Result<T> = std::result::Result<T, String>;

/// The desktop app opens its database with these: foreign keys enforced, a write
/// lock waited for rather than failed, WAL. A CLI write into the same file uses
/// the same settings so the two writers see identical semantics.
const DESKTOP_PRAGMAS: &str =
    "PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000; PRAGMA journal_mode = WAL;";

/// `future workspace <command> [args]`.
pub async fn workspace(command: Option<&str>, rest: &[String], out: &Output) -> Result<()> {
    match command {
        None | Some("--help" | "-h") => {
            out.log(help::WORKSPACE_HELP);
            Ok(())
        }
        Some("list") => list(rest, out),
        Some("add") => add(rest, out),
        // Shelving is the desktop app's own Archived view, so it lives with the
        // rest of that store's operations in `archive`. No running app is needed.
        Some("archive") => super::archive::workspace_command(false, rest, out).await,
        Some("restore" | "unarchive") => {
            super::archive::workspace_command(true, rest, out).await
        }
        // Pinning is the same store's shortcut section — an ordering flag rather
        // than a shelf, so it lives in `pin` beside `archive`.
        Some("pin" | "unpin") => super::pin::workspace_command(command == Some("pin"), rest, out).await,
        Some(other) => Err(format!(
            "Unknown argument: {other}\nUsage: future workspace [list | add <path> | archive <path|id|name> | restore <path|id|name> | pin <path|id|name> | unpin <path|id|name>]\nRun `future workspace --help` for details."
        )),
    }
}

/// Which shelf `future workspace list` reports.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shelf {
    /// The default list: what the sidebar shows.
    Active,
    /// The archived view.
    Archived,
    /// The app's pinned section: the shortcut row that leads the sidebar.
    Pinned,
    /// The archived and pinned shelves together, for finding an id.
    All,
}

/// `future workspace list [--archived | --all] [--json]`
fn list(args: &[String], out: &Output) -> Result<()> {
    let (json_flag, shelf) = parse_list_arguments(args)?;

    // The pinned section is the app's own query over the store — the rail and a
    // paired phone read the same rows in the same order — so it does not go
    // through the list below, which orders by activity instead.
    if shelf == Shelf::Pinned {
        return list_pinned(json_flag, out);
    }

    // A database the desktop app has never created means the user has no
    // workspaces, not that the read failed — and listing must not create one.
    let Some(conn) = open_existing()? else {
        return report_empty(shelf, json_flag, out);
    };
    // The archived marker is the shelf itself, so the default view hides the
    // rows the app's sidebar hides. `list` used to show them as ordinary
    // workspaces because nothing could shelve one; the archive command makes
    // that a lie worth not telling.
    let workspaces: Vec<workspaces::Workspace> = user_workspaces(&conn)?
        .into_iter()
        .filter(|workspace| match shelf {
            Shelf::Active => workspace.archived_at.is_none(),
            Shelf::Archived => workspace.archived_at.is_some(),
            // `Pinned` returned above; the two shelves left here are the whole
            // store's rows.
            Shelf::Pinned | Shelf::All => true,
        })
        .collect();
    if workspaces.is_empty() {
        return report_empty(shelf, json_flag, out);
    }

    if json_flag {
        out.log(&serde_json::to_string_pretty(&workspaces).map_err(|error| error.to_string())?);
        return Ok(());
    }
    for workspace in &workspaces {
        // Only the `--all` view mixes the shelves, so it is the only one that
        // has to say which shelf a row is on; the archived view is all archived
        // rows and the default view is none of them.
        let marker = if shelf == Shelf::All && workspace.archived_at.is_some() {
            "  (archived)"
        } else {
            ""
        };
        out.log(&format!(
            "{:<24} {:<48} {}{marker}",
            workspace.name, workspace.path, workspace.id
        ));
    }
    Ok(())
}

fn report_empty(shelf: Shelf, json_flag: bool, out: &Output) -> Result<()> {
    if json_flag {
        out.log("[]");
        return Ok(());
    }
    match shelf {
        Shelf::Archived => out.log("No archived workspaces."),
        Shelf::Pinned => crate::axi::empty_state(out, super::pin::EMPTY_WORKSPACES),
        Shelf::Active | Shelf::All => {
            out.log("No workspaces. Add one with `future workspace add <path>`.")
        }
    }
    Ok(())
}

/// `future workspace list --pinned`: the app's shortcut section, in the order it
/// draws it (most recently opened first, not most recent conversation).
fn list_pinned(json_flag: bool, out: &Output) -> Result<()> {
    let pinned = super::pin::pinned_workspaces()?;
    if json_flag {
        out.log(&serde_json::to_string_pretty(&pinned).map_err(|error| error.to_string())?);
        return Ok(());
    }
    if pinned.is_empty() {
        return report_empty(Shelf::Pinned, false, out);
    }
    crate::axi::count_line(out, "", pinned.len());
    for workspace in &pinned {
        out.log(&format!(
            "{:<24} {:<48} {}",
            workspace.name, workspace.path, workspace.id
        ));
    }
    Ok(())
}

/// `future workspace add <path> [--name <name>] [--json]`
fn add(args: &[String], out: &Output) -> Result<()> {
    let mut name: Option<String> = None;
    let mut json_flag = false;
    let mut path: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => json_flag = true,
            "--name" => {
                index += 1;
                name = Some(
                    args.get(index)
                        .cloned()
                        .ok_or_else(|| "--name requires a value".to_string())?,
                );
            }
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            other => {
                if path.replace(other.to_string()).is_some() {
                    return Err(format!(
                        "too many arguments: expected one path, also got {other}"
                    ));
                }
            }
        }
        index += 1;
    }
    let path = path.ok_or_else(|| "a directory path is required".to_string())?;
    // Trimmed here rather than in the store, which stays faithful to whoever
    // wrote the row; the remote bridge does the same for the phone.
    let name = name
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    let (mut conn, database) = open_for_write()?;
    // Resolving first says whether this call created a row or reopened one; the
    // create below repeats the lookup, but a command that says "Added" for an
    // existing workspace would be lying.
    let directory =
        workspaces::resolve_directory(&path, false).map_err(|error| error.to_string())?;
    let existing =
        workspaces::find_user_by_path(&conn, &directory).map_err(|error| error.to_string())?;
    let workspace = workspaces::create(
        &mut conn,
        &path,
        name,
        None,
        false,
        workspaces::now_millis(),
    )
    .map_err(|error| error.to_string())?;
    let created = existing.map(|row| row.id) != Some(workspace.id.clone());

    if json_flag {
        let mut record = serde_json::to_value(&workspace).map_err(|error| error.to_string())?;
        if let Some(object) = record.as_object_mut() {
            object.insert("created".to_string(), json!(created));
            object.insert(
                "database".to_string(),
                json!(database.display().to_string()),
            );
        }
        out.log(&serde_json::to_string_pretty(&record).map_err(|error| error.to_string())?);
        return Ok(());
    }
    if created {
        out.log(&format!(
            "Added workspace {} ({})",
            workspace.name, workspace.id
        ));
    } else {
        out.log(&format!(
            "Workspace {} already covers this directory ({})",
            workspace.name, workspace.id
        ));
    }
    out.log(&format!("  path: {}", workspace.path));
    out.log(&format!("  database: {}", database.display()));
    Ok(())
}

/// The user's own workspaces, most recently opened first. The chat scratch
/// directories the app manages live in the same table and are not the user's.
pub(crate) fn user_workspaces(conn: &Connection) -> Result<Vec<workspaces::Workspace>> {
    Ok(workspaces::list(conn)
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|workspace| workspace.kind == "user")
        .collect())
}

/// Reject anything but the shelf flags, so a typo is reported instead of
/// silently ignored — `--archive` meaning `--archived` would be a quiet way to
/// read the wrong list.
fn parse_list_arguments(args: &[String]) -> Result<(bool, Shelf)> {
    let mut json_flag = false;
    let mut shelf = Shelf::Active;
    for argument in args {
        match argument.as_str() {
            "--json" => json_flag = true,
            "--archived" => shelf = Shelf::Archived,
            "--pinned" => shelf = Shelf::Pinned,
            "--all" => shelf = Shelf::All,
            other => return Err(format!("unknown option: {other}")),
        }
    }
    Ok((json_flag, shelf))
}

/// `~/.future/app/app.db`, or `None` when the desktop app has never created it.
pub(crate) fn open_existing() -> Result<Option<Connection>> {
    let path = future_app_settings::app_db_path().map_err(|error| error.to_string())?;
    if !path.exists() {
        return Ok(None);
    }
    let conn =
        Connection::open(&path).map_err(|error| format!("open {}: {error}", path.display()))?;
    conn.execute_batch(DESKTOP_PRAGMAS)
        .map_err(|error| error.to_string())?;
    // The app's connection creates the file before any schema exists; a
    // database without the table means nothing has been written to it yet,
    // which reads as "no workspaces" rather than as a failure.
    if !table_exists(&conn)? {
        return Ok(None);
    }
    Ok(Some(conn))
}

/// The same database, opened for writing: the directory, the file and the
/// `workspaces` table are created when they do not exist yet, so a workspace can
/// be added before the desktop app has ever run.
fn open_for_write() -> Result<(Connection, PathBuf)> {
    let path = future_app_settings::app_db_path().map_err(|error| error.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let conn =
        Connection::open(&path).map_err(|error| format!("open {}: {error}", path.display()))?;
    conn.execute_batch(DESKTOP_PRAGMAS)
        .map_err(|error| error.to_string())?;
    workspaces::ensure_table(&conn).map_err(|error| error.to_string())?;
    Ok((conn, path))
}

fn table_exists(conn: &Connection) -> Result<bool> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'workspaces'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    Ok(count > 0)
}

/// File a session's desktop conversation under the workspace for a new cwd —
/// what the desktop app itself does when it observes a `cwd_changed`, so a cwd
/// set from the CLI lands the same way with the app closed as with it open.
///
/// Never fails the caller: the cwd change is the agent's and has already been
/// applied, so a store that cannot be written is reported as a note rather than
/// turned into an error about a change that did happen.
#[derive(Debug)]
pub enum SessionFiling {
    /// No desktop app store on this machine (never run, or no `app.db`): there
    /// is nothing to file, and nothing worth saying.
    NoDesktopApp,
    /// The desktop has never imported this session. The workspace follows the
    /// directory when it does, so nothing is filed now.
    NotImported,
    /// A chat scratch directory: the conversation's temporary workspace follows
    /// the path, which is what the app does for its own chat conversations.
    ChatWorkspaceUpdated,
    /// Filed under the workspace for the directory.
    Filed {
        name: String,
        path: String,
        created: bool,
    },
    /// The directory could not be filed under (usually: it does not exist), or
    /// the store could not be written.
    Refused(String),
}

impl SessionFiling {
    /// What to tell the user, when saying nothing would leave them guessing.
    pub fn note(&self) -> Option<String> {
        match self {
            SessionFiling::NoDesktopApp | SessionFiling::ChatWorkspaceUpdated => None,
            SessionFiling::Filed {
                name,
                path,
                created,
            } => Some(if *created {
                format!("workspace: created \"{name}\" for {path}")
            } else {
                format!("workspace: filed under \"{name}\" ({path})")
            }),
            SessionFiling::NotImported => Some(
                "workspace: the desktop app has not imported this session yet; it will file the \
                 conversation under this directory when it does"
                    .to_string(),
            ),
            // The cwd change itself succeeded, so a refusal is a note, and the
            // advice names the case that actually happens: a directory that is
            // not there yet.
            SessionFiling::Refused(reason) if reason.contains("does not exist") => Some(format!(
                "workspace: not filed ({reason}); create the directory, then run \
                 `future workspace add <path>`"
            )),
            SessionFiling::Refused(reason) => Some(format!(
                "workspace: not filed ({reason}); the desktop app's store could not be \
                 written"
            )),
        }
    }
}

/// `future session set --cwd` calls this after the agent accepted the new cwd.
pub fn file_session_cwd(session_id: &str, cwd: &str) -> SessionFiling {
    let conn = match open_existing() {
        Ok(Some(conn)) => conn,
        // A read that fails is not "there is no desktop app" — but it is still
        // not worth failing a cwd change over; say what could not be done.
        Err(error) => return SessionFiling::Refused(error),
        Ok(None) => return SessionFiling::NoDesktopApp,
    };
    let mut conn = conn;
    match workspaces::file_session_for_cwd(&mut conn, session_id, cwd, workspaces::now_millis()) {
        Err(error) => SessionFiling::Refused(error.to_string()),
        Ok(None) => SessionFiling::NoDesktopApp,
        Ok(Some(workspaces::CwdFiling::NotImported)) => SessionFiling::NotImported,
        Ok(Some(workspaces::CwdFiling::ChatWorkspaceUpdated)) => {
            SessionFiling::ChatWorkspaceUpdated
        }
        Ok(Some(workspaces::CwdFiling::WorkspaceCreated(id))) => filed(&conn, &id, true),
        Ok(Some(workspaces::CwdFiling::WorkspaceReused(id))) => filed(&conn, &id, false),
    }
}

fn filed(conn: &Connection, workspace_id: &str, created: bool) -> SessionFiling {
    match workspaces::get(conn, workspace_id) {
        Ok(Some(workspace)) => SessionFiling::Filed {
            name: workspace.name,
            path: workspace.path,
            created,
        },
        Ok(None) => SessionFiling::Refused("the filed workspace disappeared".to_string()),
        Err(error) => SessionFiling::Refused(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::EnvGuard;
    use future_app_workspaces::Workspace;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    /// A throwaway home with `HOME` pointed at it. The desktop app's database
    /// lives under the real home, not `FUTURE_HOME`, matching the app.
    struct Home {
        dir: tempfile::TempDir,
        _env: EnvGuard,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let env = EnvGuard::set(&[("HOME", dir.path().as_os_str().to_owned())]);
            Home { dir, _env: env }
        }
        fn database(&self) -> PathBuf {
            self.dir.path().join(".future").join("app").join("app.db")
        }
        fn dir(&self, name: &str) -> PathBuf {
            let path = self.dir.path().join(name);
            std::fs::create_dir_all(&path).expect("create directory");
            path
        }
    }

    fn text(captured: std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> String {
        String::from_utf8(captured.lock().unwrap().clone()).expect("utf8")
    }

    /// The listed row for `dir`, if the view printed one.
    ///
    /// The table prints the stored absolute path, so the row is found by that
    /// path's last component in front of the host's separator: a hard-coded `/`
    /// matches nothing on Windows, where the same row reads `…\active`.
    fn row<'a>(printed: &'a str, dir: &std::path::Path) -> Option<&'a str> {
        let name = dir
            .file_name()
            .expect("a named directory")
            .to_str()
            .expect("utf8");
        let needle = format!("{sep}{name}", sep = std::path::MAIN_SEPARATOR);
        printed.lines().find(|line| line.contains(&needle))
    }

    /// `add` writes the desktop app's own table, in the desktop app's database,
    /// with the directory's name unless one is given — and `list` reads it back.
    #[tokio::test]
    async fn add_writes_the_desktop_store_and_list_reads_it() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("projects/demo");

        let (out, captured) = Output::memory();
        add(&args(&[project.to_str().unwrap()]), &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("Added workspace demo"), "{printed}");
        assert!(
            printed.contains(&home.database().display().to_string()),
            "the write names the store it landed in: {printed}"
        );

        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("demo"), "{printed}");
        assert!(
            printed.contains(&workspaces::normalize_path(&project).display().to_string()),
            "the stored path is canonical: {printed}"
        );

        // The row is the desktop's, in the desktop's table.
        let conn = Connection::open(home.database()).unwrap();
        let stored: Workspace = conn
            .query_row(
                &format!("SELECT {0} FROM workspaces", workspaces::COLUMNS),
                [],
                workspaces::from_row,
            )
            .expect("the desktop schema decodes the CLI's row");
        assert_eq!(stored.kind, "user");
        assert_eq!(stored.name, "demo");
        assert_eq!(stored.cleanup_status, "active");
    }

    /// A path that already has a workspace reopens it: the second call must not
    /// add a row, and it must say so instead of claiming it added something.
    #[tokio::test]
    async fn adding_the_same_directory_twice_reopens_it() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("demo");

        let (out, _) = Output::memory();
        add(&args(&[project.to_str().unwrap()]), &out).unwrap();

        let (out, captured) = Output::memory();
        add(
            &args(&[project.to_str().unwrap(), "--name", "Renamed"]),
            &out,
        )
        .unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("already covers"), "{printed}");
        assert!(
            printed.contains("demo"),
            "the stored name wins over the one passed in: {printed}"
        );

        let conn = Connection::open(home.database()).unwrap();
        assert_eq!(user_workspaces(&conn).unwrap().len(), 1);
    }

    /// A directory that does not exist is refused with the store's own reason,
    /// and nothing is written.
    #[tokio::test]
    async fn a_missing_directory_is_refused_and_writes_nothing() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let missing = home.dir("here").join("not-there");

        let (out, _) = Output::memory();
        let error = add(&args(&[missing.to_str().unwrap()]), &out).unwrap_err();
        assert!(error.contains("does not exist"), "got: {error}");

        let conn = Connection::open(home.database()).unwrap();
        assert!(user_workspaces(&conn).unwrap().is_empty());
    }

    /// `~` means the same directory here as it does in the desktop app.
    #[tokio::test]
    async fn a_tilde_path_is_expanded() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("tilde-project");

        let (out, _) = Output::memory();
        add(&args(&["~/tilde-project"]), &out).unwrap();

        let (out, captured) = Output::memory();
        list(&args(&["--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed[0]["name"], "tilde-project");
        assert_eq!(
            parsed[0]["path"],
            workspaces::normalize_path(&project).display().to_string()
        );
    }

    /// Reading before the app has ever run reports an empty list rather than
    /// failing, and does not create the database.
    #[tokio::test]
    async fn listing_without_a_database_reports_no_workspaces() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();

        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        assert!(text(captured.out).contains("No workspaces"));
        assert!(
            !home.database().exists(),
            "a read must not create the desktop app's database"
        );

        let (out, captured) = Output::memory();
        list(&args(&["--json"]), &out).unwrap();
        assert_eq!(text(captured.out).trim(), "[]");
    }

    /// The chat scratch directories share the table; `list` shows only the
    /// user's own workspaces, while a workspace added next to one still lands.
    #[tokio::test]
    async fn list_hides_the_apps_chat_scratch_directories() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("demo");
        let (out, _) = Output::memory();
        add(&args(&[project.to_str().unwrap()]), &out).unwrap();

        let conn = Connection::open(home.database()).unwrap();
        conn.execute(
            "INSERT INTO workspaces (id, name, kind, path, cleanup_status, created_at, updated_at)
             VALUES ('ws_chat', 'New Chat Workspace', 'temporary', '/tmp/chat', 'active', 9, 9)",
            [],
        )
        .unwrap();
        drop(conn);

        let conn = Connection::open(home.database()).unwrap();
        let listed = user_workspaces(&conn).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "demo");
    }

    /// `--json` is the scriptable form: the row's own fields plus which call
    /// this was and where it was written.
    #[tokio::test]
    async fn add_json_reports_the_record_and_whether_it_was_created() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("demo");

        let (out, captured) = Output::memory();
        add(&args(&[project.to_str().unwrap(), "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed["name"], "demo");
        assert_eq!(parsed["kind"], "user");
        assert_eq!(parsed["created"], true);
        assert_eq!(parsed["database"], home.database().display().to_string());
        assert!(parsed["id"].as_str().unwrap().starts_with("ws-"));

        let (out, captured) = Output::memory();
        add(&args(&[project.to_str().unwrap(), "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed["created"], false);
    }

    /// Argument errors are the command's own, and are reported before the
    /// database is touched.
    #[tokio::test]
    async fn bad_arguments_are_refused_before_any_write() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _) = Output::memory();

        assert!(add(&args(&[]), &out)
            .unwrap_err()
            .contains("path is required"));
        assert!(add(&args(&["/tmp", "--name"]), &out)
            .unwrap_err()
            .contains("--name requires a value"));
        assert!(add(&args(&["/tmp", "/var"]), &out)
            .unwrap_err()
            .contains("too many arguments"));
        assert!(add(&args(&["/tmp", "--nope"]), &out)
            .unwrap_err()
            .contains("unknown option"));
        assert!(list(&args(&["--every"]), &out)
            .unwrap_err()
            .contains("unknown option"));
        assert!(!home.database().exists());
    }

    /// The session-cwd filing says nothing on a machine that has no desktop app
    /// store, and says which case it was when there is one: a cwd change must
    /// not become noisy for someone who never installed the app.
    #[tokio::test]
    async fn filing_a_session_cwd_reports_only_what_happened() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("project");

        // No desktop app: nothing to file, nothing to say.
        assert!(matches!(
            file_session_cwd("sess-1", project.to_str().unwrap()),
            SessionFiling::NoDesktopApp
        ));
        assert!(file_session_cwd("sess-1", project.to_str().unwrap())
            .note()
            .is_none());

        // A store exists but has never imported the session: the import will
        // file it later, and the note says so rather than pretending it is done.
        let (out, _) = Output::memory();
        add(&args(&[project.to_str().unwrap()]), &out).unwrap();
        let filing = file_session_cwd("sess-1", project.to_str().unwrap());
        assert!(matches!(filing, SessionFiling::NotImported), "{filing:?}");
        let note = filing.note().expect("a note");
        assert!(note.contains("has not imported"), "{note}");
    }

    /// Group dispatch: a bare group prints its help, an unknown subcommand is an
    /// error naming the usage.
    #[tokio::test]
    async fn group_dispatch_prints_help_and_refuses_unknown_subcommands() {
        let (out, captured) = Output::memory();
        workspace(None, &[], &out).await.unwrap();
        assert_eq!(text(captured.out).trim_end(), help::WORKSPACE_HELP);

        let (out, _) = Output::memory();
        let error = workspace(Some("remove"), &[], &out).await.unwrap_err();
        assert!(error.contains("Unknown argument: remove"), "{error}");
        assert!(
            error.contains("archive <path|id|name> | restore <path|id|name>"),
            "{error}"
        );
    }

    /// Three ways of having nothing to list — no store, a store whose schema the
    /// app has not written yet, and a store with the table but no rows — all read
    /// as "no workspaces" rather than as a failure, and none of them writes.
    #[tokio::test]
    async fn every_empty_store_shape_lists_as_empty_without_writing() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        std::fs::create_dir_all(home.database().parent().expect("app dir")).unwrap();

        // The app creates the database file before it writes any schema.
        std::fs::write(home.database(), b"").unwrap();
        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("No workspaces"), "{printed}");
        let conn = Connection::open(home.database()).unwrap();
        assert!(
            !table_exists(&conn).unwrap(),
            "listing a schema-less store must not create the schema"
        );
        drop(conn);

        // The schema exists, the user has no workspace yet.
        {
            let conn = Connection::open(home.database()).unwrap();
            workspaces::ensure_table(&conn).unwrap();
        }
        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("No workspaces"), "{printed}");
    }

    /// The filing notes are the only thing a user sees of this code, so each
    /// case has to say the case it *was*: a store that could not be written has
    /// nothing to do with a directory that is not there yet, and the advice for
    /// one would send the reader to fix the wrong thing.
    #[test]
    fn a_refused_filing_names_the_store_as_what_could_not_be_written() {
        let note = SessionFiling::Refused("attempt to write a readonly database".to_string())
            .note()
            .expect("a refusal is always said");
        assert!(
            note.contains("not filed (attempt to write a readonly database)"),
            "{note}"
        );
        assert!(note.contains("store could not be written"), "{note}");
        assert!(
            !note.contains("create the directory"),
            "a write failure is not a missing directory: {note}"
        );

        // The missing directory keeps the advice that fits it.
        let note = SessionFiling::Refused(
            "Workspace path does not exist or is not a directory: /nope".to_string(),
        )
        .note()
        .expect("a refusal is always said");
        assert!(
            note.contains("create the directory, then run `future workspace add <path>`"),
            "{note}"
        );

        // The silent cases stay silent; a filing that landed names the
        // workspace and says whether it was made for this path.
        assert!(SessionFiling::NoDesktopApp.note().is_none());
        assert!(SessionFiling::ChatWorkspaceUpdated.note().is_none());
        assert_eq!(
            SessionFiling::Filed {
                name: "demo".to_string(),
                path: "/p/demo".to_string(),
                created: true,
            }
            .note()
            .as_deref(),
            Some("workspace: created \"demo\" for /p/demo")
        );
        assert_eq!(
            SessionFiling::Filed {
                name: "demo".to_string(),
                path: "/p/demo".to_string(),
                created: false,
            }
            .note()
            .as_deref(),
            Some("workspace: filed under \"demo\" (/p/demo)")
        );
        assert!(SessionFiling::NotImported
            .note()
            .unwrap()
            .contains("has not imported"));
    }

    /// `filed` reads the row back after the filing: an id that resolves to no
    /// row is a refusal rather than a `Filed` naming a workspace nobody can
    /// open, and a store that cannot answer at all is a refusal, not a panic.
    #[tokio::test]
    async fn filed_reports_a_vanished_workspace_and_an_unreadable_store() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();

        let (conn, _path) = open_for_write().expect("store");
        let vanished = filed(&conn, "ws-not-there", true);
        assert!(
            matches!(vanished, SessionFiling::Refused(_)),
            "{vanished:?}"
        );
        let note = vanished.note().expect("a refusal is said");
        assert!(note.contains("disappeared"), "{note}");

        // A connection with no `workspaces` table: the read itself fails.
        let broken = Connection::open_in_memory().unwrap();
        let refused = filed(&broken, "ws-1", false);
        assert!(matches!(refused, SessionFiling::Refused(_)), "{refused:?}");
        assert!(refused.note().unwrap().contains("could not be written"));
    }

    /// A cwd that trims away to nothing — including the bare root — is nothing
    /// to file under: the store answers `Ok(None)`, which the caller reads as
    /// "no desktop app", not as an error about a change that did happen.
    #[tokio::test]
    async fn filing_an_empty_or_root_cwd_says_nothing() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("project");
        let (out, _) = Output::memory();
        // A store with the app's schema, so the read is the *existing* store.
        add(&args(&[project.to_str().unwrap()]), &out).unwrap();

        for cwd in ["", "   ", "/", "\\"] {
            let filing = file_session_cwd("sess-1", cwd);
            assert!(
                matches!(filing, SessionFiling::NoDesktopApp),
                "{cwd:?}: {filing:?}"
            );
            assert!(filing.note().is_none(), "{cwd:?}");
        }
    }

    /// A conversation whose cwd becomes the app's chat scratch directory follows
    /// it: no workspace row is created for a scratch path, and there is nothing
    /// to tell the user (the cwd change is the whole story).
    #[tokio::test]
    async fn filing_a_chat_conversation_updates_its_scratch_workspace() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("project");
        let (out, _) = Output::memory();
        add(&args(&[project.to_str().unwrap()]), &out).unwrap();

        // The app has imported the session into a thread. `last_message_at` and
        // `created_at` are there because the workspace ordering ranks by
        // `COALESCE(last_message_at, updated_at, created_at)` of the newest
        // conversation — a real (migrated) store always carries them.
        let conn = Connection::open(home.database()).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS threads (
                 id TEXT PRIMARY KEY,
                 workspace_id TEXT NOT NULL DEFAULT '',
                 mode TEXT NOT NULL DEFAULT 'chat',
                 agent_session_id TEXT,
                 status TEXT NOT NULL DEFAULT 'active',
                 last_message_at INTEGER,
                 created_at INTEGER NOT NULL DEFAULT 0,
                 updated_at INTEGER NOT NULL DEFAULT 0
             );
             INSERT INTO threads (id, workspace_id, agent_session_id, status, last_message_at, updated_at)
             VALUES ('thr-1', 'ws-1', 'sess-1', 'active', 1, 1);",
        )
        .expect("the app's threads table");
        drop(conn);

        let scratch = workspaces::chat_workspaces_root()
            .expect("chat root")
            .join("thr-1");
        let filing = file_session_cwd("sess-1", scratch.to_str().unwrap());
        assert!(
            matches!(filing, SessionFiling::ChatWorkspaceUpdated),
            "{filing:?}"
        );
        assert!(filing.note().is_none());

        // No workspace was invented for the scratch path.
        let conn = Connection::open(home.database()).unwrap();
        assert_eq!(user_workspaces(&conn).unwrap().len(), 1);
    }

    /// The default list is the sidebar's: a shelved workspace leaves it,
    /// `--archived` is the archived view, and `--all` is how an id to restore is
    /// found — marked, because that view mixes two shelves.
    #[tokio::test]
    async fn archived_workspaces_leave_the_default_list() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let active = home.dir("active");
        let shelved = home.dir("shelved");
        let (out, _) = Output::memory();
        add(&args(&[active.to_str().unwrap()]), &out).unwrap();
        add(&args(&[shelved.to_str().unwrap()]), &out).unwrap();
        {
            let conn = Connection::open(home.database()).unwrap();
            conn.execute(
                "UPDATE workspaces SET archived_at = 7 WHERE name = 'shelved'",
                [],
            )
            .unwrap();
        }

        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        let printed = text(captured.out);
        assert!(row(&printed, &active).is_some(), "{printed}");
        assert!(
            row(&printed, &shelved).is_none(),
            "the default list is the active shelf: {printed}"
        );

        let (out, captured) = Output::memory();
        list(&args(&["--archived"]), &out).unwrap();
        let printed = text(captured.out);
        assert!(row(&printed, &shelved).is_some(), "{printed}");
        assert!(row(&printed, &active).is_none(), "{printed}");

        let (out, captured) = Output::memory();
        list(&args(&["--all"]), &out).unwrap();
        let printed = text(captured.out);
        let shelved_line = row(&printed, &shelved).expect("the shelved row is in --all");
        assert!(shelved_line.ends_with("(archived)"), "{shelved_line}");
        let active_line = row(&printed, &active).expect("the active row is in --all");
        assert!(!active_line.contains("(archived)"), "{active_line}");

        // `--json` follows the same shelf, so a script cannot see a shelved row
        // in the default view either.
        let (out, captured) = Output::memory();
        list(&args(&["--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 1);
        assert_eq!(parsed[0]["name"], "active");

        let (out, captured) = Output::memory();
        workspace(Some("restore"), &args(&["shelved"]), &out)
            .await
            .expect("the group dispatches restore");
        assert!(text(captured.out).contains("Restored workspace shelved"));
        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        let printed = text(captured.out);
        assert!(
            row(&printed, &shelved).is_some(),
            "restored workspace returns to the active shelf: {printed}"
        );
    }

    /// An empty archived view says so instead of reusing the "add one" advice,
    /// which is about the active shelf.
    #[tokio::test]
    async fn an_empty_archived_view_says_there_is_nothing_archived() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("demo");
        let (out, _) = Output::memory();
        add(&args(&[project.to_str().unwrap()]), &out).unwrap();

        let (out, captured) = Output::memory();
        list(&args(&["--archived"]), &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("No archived workspaces."), "{printed}");
    }

    /// A store the CLI cannot read is a refusal carrying the store's own reason:
    /// the cwd change has already been applied by the agent, so this is a note
    /// rather than a failed command.
    #[tokio::test]
    async fn filing_a_cwd_over_an_unreadable_store_is_refused_with_the_reason() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let project = home.dir("project");
        std::fs::create_dir_all(home.database().parent().expect("app dir")).unwrap();
        std::fs::write(home.database(), b"this is not a sqlite database").unwrap();

        let filing = file_session_cwd("sess-1", project.to_str().unwrap());
        assert!(matches!(filing, SessionFiling::Refused(_)), "{filing:?}");
        // The reason is the store's own, and it is *not* a missing directory:
        // the note therefore advises about the store, not about creating a
        // directory that is already there.
        let note = filing.note().expect("a refusal is always said");
        assert!(note.contains("not filed"), "{note}");
        assert!(note.contains("store could not be written"), "{note}");
        assert!(!note.contains("create the directory"), "{note}");
    }
}
