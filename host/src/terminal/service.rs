//! This process's terminal registry, seen by the remote control plane.
//!
//! `Manager` is the whole implementation: a paired device drives the same shells
//! the person at this machine sees — in a window, or on a box running
//! `future host` with no GUI at all — scoped to the same conversations, and torn
//! down by the same rules (deleting a conversation closes its shells). Nothing
//! here duplicates state; the trait it implements
//! (`crate::terminal_service::TerminalService`) is the seam a test can replace
//! with a registry that spawns nothing.
//!
//! Two details are load-bearing:
//!
//! * **`read` attaches and detaches immediately.** The registry's replay is
//!   built from the retained tail plus an absolute cursor (`Session::attach`),
//!   which is exactly a paged read; registering a live viewer for a poll would
//!   accumulate one subscriber per request. `Attachment` has no `Drop`, so the
//!   detach below is the only thing that releases it.
//! * **Errors keep their stable codes.** The client's terminal code branches on
//!   `TERMINAL_NOT_FOUND` / `TERMINAL_CLOSED` / `CAPACITY_EXCEEDED` for the same
//!   reasons it does over loopback, so the loopback codes are what travel — an
//!   error that reached the wire as a sentence would turn a restartable tab into
//!   an unexplained failure.

use crate::terminal_service::{TerminalError, TerminalInfo, TerminalPage, TerminalService};

use super::manager::{Manager, ManagerError};
use super::session::Status;

impl TerminalService for Manager {
    fn list(&self, thread_id: &str) -> Vec<TerminalInfo> {
        self.list(Some(thread_id))
            .iter()
            .map(info)
            .collect::<Vec<_>>()
    }

    fn create(
        &self,
        thread_id: &str,
        title: Option<&str>,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalInfo, TerminalError> {
        self.create(super::manager::CreateRequest {
            thread_id: thread_id.to_string(),
            title: title.map(str::to_string),
            // 0 means "not stated": fall back to the size every terminal client
            // has used since the feature shipped, so a poll-only client that
            // never resized still gets a usable shell.
            cols: if cols > 0 { cols } else { 80 },
            rows: if rows > 0 { rows } else { 24 },
        })
        .map(|info| self::info(&info))
        .map_err(terminal_error)
    }

    fn update(
        &self,
        id: &str,
        title: Option<&str>,
        size: Option<(u16, u16)>,
    ) -> Result<TerminalInfo, TerminalError> {
        self.update(id, title.map(str::to_string), size)
            .map(|info| self::info(&info))
            .map_err(terminal_error)
    }

    fn delete(&self, id: &str) -> Result<(), TerminalError> {
        self.remove(id).map_err(terminal_error)
    }

    fn read(&self, id: &str, cursor: i64) -> Result<TerminalPage, TerminalError> {
        let session = self.session(id).map_err(terminal_error)?;
        let mut attachment = session.attach(Some(cursor));
        let mut bytes = Vec::new();
        for chunk in &attachment.replay {
            bytes.extend_from_slice(chunk);
        }
        let page = TerminalPage {
            bytes,
            cursor: attachment.cursor,
            start: attachment.start,
            status: status(session.info().status),
            exit_code: attachment.exit_code,
        };
        // `Attachment` registers a live viewer; a paged read must release it or
        // every poll leaves one behind.
        attachment.detach();
        Ok(page)
    }

    fn write(&self, id: &str, bytes: &[u8]) -> Result<(), TerminalError> {
        let session = self.session(id).map_err(terminal_error)?;
        if !session.is_running() {
            return Err(TerminalError::Closed);
        }
        session.write(bytes).map_err(TerminalError::Unusable)
    }
}

fn info(info: &super::session::Info) -> TerminalInfo {
    TerminalInfo {
        id: info.id.clone(),
        thread_id: info.thread_id.clone(),
        title: info.title.clone(),
        cwd: info.cwd.clone(),
        status: status(info.status),
        exit_code: info.exit_code,
        cols: info.cols,
        rows: info.rows,
    }
}

fn status(status: Status) -> String {
    match status {
        Status::Running => "running".to_string(),
        Status::Exited => "exited".to_string(),
    }
}

/// The loopback transport's stable codes, carried through unchanged.
fn terminal_error(error: ManagerError) -> TerminalError {
    match error {
        ManagerError::NotFound(_) => TerminalError::NotFound,
        ManagerError::ThreadNotWritable(_) => TerminalError::ThreadNotWritable,
        ManagerError::Capacity(detail) => TerminalError::Capacity(detail),
        // Everything else already has a coded sentence (`SHELL_UNAVAILABLE:`,
        // `CWD_INVALID:`, `SPAWN_FAILED:`, `TERMINAL_STOPPING:`) that the local
        // webview renders and the remote client parses the same way.
        other => TerminalError::Unusable(format!("{}: {}", other.code(), other.message())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loopback_code_survives_the_hop_to_the_wire() {
        let refusal = terminal_error(ManagerError::NotFound("term_1".into()));
        assert_eq!(refusal.code(), "TERMINAL_NOT_FOUND");
        assert!(refusal.message().starts_with("TERMINAL_NOT_FOUND: "));

        let unavailable = terminal_error(ManagerError::ShellUnavailable(
            "SHELL_UNAVAILABLE: no usable shell here".into(),
        ));
        // `Unusable` carries its sentence verbatim, so the code the local
        // transport would have shown is still the first word on the wire.
        assert_eq!(
            unavailable.message(),
            "SHELL_UNAVAILABLE: SHELL_UNAVAILABLE: no usable shell here"
        );
    }

    #[test]
    fn a_capacity_refusal_keeps_its_own_variant() {
        let refusal = terminal_error(ManagerError::Capacity(
            "CAPACITY_EXCEEDED: at most 8 terminals per conversation".into(),
        ));
        assert_eq!(refusal.code(), "CAPACITY_EXCEEDED");
        assert!(refusal
            .message()
            .starts_with("CAPACITY_EXCEEDED: at most 8"));
    }

    /// The trait is what a paired device talks to, so these drive `Manager`
    /// through it rather than through its own methods: the mapping (fields,
    /// status words, exit codes, stable refusal codes) is the product surface,
    /// and `Manager`'s own tests never see it.
    mod over_the_wire {
        use super::super::{TerminalError, TerminalService};
        use crate::terminal::manager::Manager;
        use crate::terminal::test_support as fixture;
        use std::time::Duration;

        /// One idle shell on `thread`, spawned against an explicit program so
        /// the test never depends on the machine's login shell.
        fn shell_on(manager: &Manager, thread: &str, title: Option<&str>) -> String {
            let (program, args) = fixture::idle_command();
            manager
                .create_with(
                    thread.into(),
                    title.map(str::to_string),
                    program,
                    args,
                    fixture::working_dir(),
                    100,
                    40,
                )
                .expect("an idle shell")
                .id
        }

        fn exited_on(manager: &Manager, thread: &str, code: i32) -> String {
            let (program, args) = fixture::exit_command(code);
            let info = manager
                .create_with(
                    thread.into(),
                    None,
                    program,
                    args,
                    fixture::working_dir(),
                    80,
                    24,
                )
                .expect("a shell that exits");
            let session = manager.session_for_test(&info.id).expect("the session");
            assert!(
                session.wait_for_child_exit(Duration::from_secs(10)),
                "the child must exit for this fixture to mean anything"
            );
            // ConPTY never delivers the master EOF that would normally record
            // this transition. Ask through the manager's ordinary request path:
            // it must settle the reaped child rather than answering as though
            // the shell were still running.
            let exited = manager
                .get(&info.id)
                .expect("the exited shell stays listed");
            assert_eq!(exited.status, super::super::super::session::Status::Exited);
            assert_eq!(exited.exit_code, Some(code));
            info.id
        }

        #[test]
        fn the_wire_list_is_scoped_to_the_conversation_that_opened_the_shell() {
            let _pty = fixture::pty_heavy_guard();
            let manager = Manager::new();
            let mine = shell_on(&manager, "thread-a", Some("build"));
            let theirs = shell_on(&manager, "thread-b", None);

            let listed = <Manager as TerminalService>::list(&manager, "thread-a");
            assert_eq!(listed.len(), 1, "only thread-a's shell: {listed:?}");
            assert_eq!(listed[0].id, mine);
            assert_eq!(listed[0].thread_id, "thread-a");
            assert_eq!(listed[0].title, "build");
            assert_eq!(listed[0].status, "running");
            assert_eq!((listed[0].cols, listed[0].rows), (100, 40));
            assert_eq!(listed[0].exit_code, None);

            let other = <Manager as TerminalService>::list(&manager, "thread-b");
            assert_eq!(other.len(), 1);
            assert_eq!(other[0].id, theirs);
            assert_ne!(other[0].id, mine);

            manager.close_thread("thread-a");
            manager.close_thread("thread-b");
        }

        /// A paged read is the replay the client applies before live output: the
        /// absolute offsets it reports are what the next poll resumes from, so a
        /// second read at the returned cursor must not rewind.
        #[test]
        fn a_page_read_reports_absolute_offsets_the_next_poll_resumes_from() {
            let _pty = fixture::pty_heavy_guard();
            let manager = Manager::new();
            let id = shell_on(&manager, "thread-page", Some("page"));

            let first = <Manager as TerminalService>::read(&manager, &id, 0).expect("a page");
            assert_eq!(first.status, "running");
            assert_eq!(first.exit_code, None);
            assert!(
                first.start <= first.cursor,
                "start {} end {}",
                first.start,
                first.cursor
            );

            let second = <Manager as TerminalService>::read(&manager, &id, first.cursor as i64)
                .expect("a page");
            assert!(
                second.cursor >= first.cursor,
                "a resumed read must not rewind: {} then {}",
                first.cursor,
                second.cursor
            );
            assert!(
                second.start >= first.start,
                "the retained window may slide forward, never back: {} then {}",
                first.start,
                second.start
            );
            manager.close_thread("thread-page");
        }

        /// Writing is for a live shell. A shell that has exited answers with the
        /// code the client branches on, not with a sentence.
        #[test]
        fn a_write_reaches_a_running_shell_and_a_closed_one_refuses_with_its_code() {
            let _pty = fixture::pty_heavy_guard();
            let manager = Manager::new();
            let live = shell_on(&manager, "thread-write", None);
            <Manager as TerminalService>::write(&manager, &live, b"ignored\n")
                .expect("a running shell takes input");

            let dead = exited_on(&manager, "thread-dead", 0);
            let refusal = <Manager as TerminalService>::write(&manager, &dead, b"x")
                .expect_err("an exited shell takes nothing");
            assert_eq!(refusal.code(), "TERMINAL_CLOSED");

            manager.close_thread("thread-write");
            manager.close_thread("thread-dead");
        }

        /// Update and delete answer with the loopback codes, and a delete really
        /// empties the conversation's list — a tab the client removed must not
        /// come back on the next poll.
        #[test]
        fn update_and_delete_keep_the_loopback_codes() {
            let _pty = fixture::pty_heavy_guard();
            let manager = Manager::new();
            let id = shell_on(&manager, "thread-edit", Some("original"));

            let renamed = <Manager as TerminalService>::update(
                &manager,
                &id,
                Some("renamed"),
                Some((132, 50)),
            )
            .expect("a live shell can be renamed and resized");
            assert_eq!(renamed.title, "renamed");
            assert_eq!(
                (renamed.cols, renamed.rows),
                (132, 50),
                "the size the client set"
            );

            let missing =
                <Manager as TerminalService>::update(&manager, "term_missing", None, None)
                    .expect_err("an unknown id is not a shell");
            assert_eq!(missing.code(), "TERMINAL_NOT_FOUND");

            <Manager as TerminalService>::delete(&manager, &id).expect("the shell goes");
            assert!(
                <Manager as TerminalService>::list(&manager, "thread-edit").is_empty(),
                "a deleted shell must not be listed again"
            );
            let gone = <Manager as TerminalService>::delete(&manager, &id)
                .expect_err("deleting twice is not a success");
            assert_eq!(gone.code(), "TERMINAL_NOT_FOUND");
            manager.close_thread("thread-edit");
        }

        /// An exited shell still replays its last screen, and says how it ended.
        #[test]
        fn an_exited_shell_replays_its_last_screen_with_its_exit_code() {
            let _pty = fixture::pty_heavy_guard();
            let manager = Manager::new();
            let id = exited_on(&manager, "thread-exited", 3);

            let page =
                <Manager as TerminalService>::read(&manager, &id, 0).expect("the last screen");
            assert_eq!(page.status, "exited");
            assert_eq!(page.exit_code, Some(3), "the code the client shows");

            let unknown = <Manager as TerminalService>::read(&manager, "term_missing", 0)
                .expect_err("an unknown id is not a shell");
            assert_eq!(unknown.code(), "TERMINAL_NOT_FOUND");
            assert_eq!(
                TerminalError::NotFound.code(),
                unknown.code(),
                "the same word the loopback routes use"
            );
            manager.close_thread("thread-exited");
        }

        /// The one entry point the other five tests cannot reach: `create`
        /// resolves its directory and shell through the store, so a fixture has
        /// to seed a conversation to drive it. Two things matter to a client: a
        /// poll-only one that never resized still gets a usable shell (`0` means
        /// "not stated"), and a stated size is kept.
        #[test]
        fn a_create_without_a_stated_size_falls_back_to_the_size_clients_have_always_seen() {
            use crate::store::test_support::{seed_thread, seed_workspace};
            use crate::test_support::agent::TestHome;

            let _pty = fixture::pty_heavy_guard();
            let home = TestHome::new("terminal-create-size");
            let workspace = seed_workspace(home.path(), "term-size");
            let thread = seed_thread(&workspace.id, Some("sess-create-size"));
            let manager = Manager::new();

            let poll_only =
                <Manager as TerminalService>::create(&manager, &thread.id, Some("poll-only"), 0, 0)
                    .expect("a shell at the default size");
            assert_eq!(
                (poll_only.cols, poll_only.rows),
                (80, 24),
                "0 means the client never stated a size"
            );
            assert_eq!(poll_only.title, "poll-only");
            assert_eq!(poll_only.thread_id, thread.id);
            assert_eq!(poll_only.status, "running");
            assert!(
                !poll_only.cwd.is_empty(),
                "the directory the shell started in travels back"
            );

            let stated = <Manager as TerminalService>::create(&manager, &thread.id, None, 132, 43)
                .expect("a shell at the stated size");
            assert_eq!(
                (stated.cols, stated.rows),
                (132, 43),
                "a stated size is kept verbatim"
            );

            manager.close_thread(&thread.id);
        }

        /// A conversation that cannot host a shell answers with the loopback
        /// code, and an unknown conversation keeps its sentence — the client
        /// branches on the first and shows the second.
        #[test]
        fn a_create_answers_the_loopback_code_for_a_conversation_that_cannot_host_a_shell() {
            use crate::store::test_support::{seed_thread, seed_workspace};
            use crate::test_support::agent::TestHome;

            let _pty = fixture::pty_heavy_guard();
            let home = TestHome::new("terminal-create-refused");
            let workspace = seed_workspace(home.path(), "term-refused");
            let thread = seed_thread(&workspace.id, Some("sess-create-refused"));
            let manager = Manager::new();

            // `readonly` is an ordinary column and the store offers no
            // transition for it, so the fixture flags it over a raw connection —
            // the same way `terminal::cwd`'s own read-only fixture does.
            let db = future_app_settings::app_db_path().expect("db path");
            let conn = rusqlite::Connection::open(db).expect("open db");
            let flagged = conn
                .execute(
                    "UPDATE threads SET readonly = 1 WHERE id = ?1",
                    [&thread.id],
                )
                .expect("mark read-only");
            assert_eq!(flagged, 1, "the thread row must actually be flagged");
            drop(conn);

            let refusal = <Manager as TerminalService>::create(&manager, &thread.id, None, 80, 24)
                .expect_err("a read-only conversation accepts no shells");
            assert_eq!(refusal.code(), "THREAD_READONLY");

            let unknown =
                <Manager as TerminalService>::create(&manager, "thread_missing", None, 80, 24)
                    .expect_err("an unknown conversation is not a shell host");
            assert_eq!(unknown.code(), "TERMINAL_UNAVAILABLE");
            assert!(
                unknown.message().starts_with("THREAD_NOT_FOUND: "),
                "the loopback sentence travels with the refusal: {}",
                unknown.message()
            );
        }
    }
}
