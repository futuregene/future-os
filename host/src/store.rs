#[macro_use]
mod record_macro;

mod app_settings;
mod approval_assessments;
mod approvals;
mod artifacts;
mod cleanup;
mod db;
mod deletions;
mod legacy_history;
mod managed_cleanup;
mod markdown_refs;
mod migrations;
mod paging;
mod records;
mod review_snapshots;
mod runs;
mod schema;
mod skill_reco;
mod status;
mod thread_sources;
mod threads;
mod util;
mod watch;
mod workspace_files;
mod workspaces;

use db::*;

pub use app_settings::{
    get_app_settings, get_or_create_device_id, update_app_settings, AppSettings,
    UpdateAppSettingsInput,
};
pub use approval_assessments::{
    list_approval_assessments, record_approval_assessment, ApprovalAssessmentRecord,
};
pub use approvals::{
    decide_approval_request, ensure_approval_request, list_approval_requests,
    list_pending_approval_requests, list_review_file_changes, ApprovalRequestRecord,
};
pub use artifacts::{
    artifact_type_from_path, create_artifact, delete_artifact, ensure_artifact,
    import_attachment_artifact, list_artifacts, ArtifactRecord,
};
pub use cleanup::{
    archive_finished_runs, get_thread_cleanup_summary, list_active_runs, list_interrupted_runs,
    list_unverified_settled_runs, reanimate_run, reconcile_orphan_chat_workspaces,
    reconcile_orphan_images, reconcile_orphan_review_repos, revive_unverified_run,
    settle_interrupted_run_from_agent, settle_unverified_run_from_agent, ActiveRun,
    RevivedRunState, UnverifiedRun,
};
pub use db::{
    app_images_root, future_dir, get_approval_request, get_run, remote_previews_dir,
    thread_images_dir,
};
// Test-only: lets a fake-HOME guard release pooled connections before deleting
// its directory, since Windows cannot unlink an open database file.
#[cfg(any(test, feature = "test-support"))]
pub use db::close_pool;
#[cfg(any(test, feature = "test-support"))]
pub use deletions::pending_agent_session_deletes;
pub use deletions::{
    is_agent_session_tombstoned, pending_agent_session_deletes_with_sources,
    release_undeliverable_agent_session_deletes, settle_agent_session_deletes,
    undeliverable_agent_session_deletes,
};
pub use legacy_history::{
    has_legacy_history, legacy_history_entries, legacy_history_page, legacy_history_source_key,
    legacy_session_id,
};
pub use markdown_refs::resolve_markdown_references;
pub use paging::{
    list_pinned_threads, list_pinned_workspaces, list_threads_page, list_workspaces_page,
    search_threads, workspace_has_live_threads, ThreadScope, ThreadSearchResults, ThreadsPage,
    WorkspacesPage,
};
pub use records::*;
pub use review_snapshots::{
    create_review_snapshot, get_last_run_changeset, get_review_snapshot, get_run_changeset,
    latest_review_run, mark_run_overlapped, mark_snapshot_failed, prune_thread_changesets,
    upsert_run_changeset, ReviewChangesetRecord, ReviewFileChangeRecord, ReviewSnapshotRecord,
};
pub use runs::{
    active_run_sessions, advance_tool_projection, clear_all_run_events_files,
    clear_run_event_buffer, create_run, delete_run_events_file, dismiss_run_choice,
    fail_run_if_active, find_run_by_trigger_message_id, get_tool_call_input, has_active_run,
    latest_run, latest_run_infos, list_run_events, list_runs, list_runs_in_window,
    mark_remote_prompt_accepted, mark_run_logs_purged, mark_run_offers_choice, mark_run_queued,
    update_run_status_if_active, LatestRunInfo, RunEventRecord, RunRecord, ToolCallRecord,
    ToolOutputRecord,
};
#[cfg(any(test, feature = "test-support"))]
pub use runs::{append_run_event, flush_run_event_log_for_test, reset_run_event_writer_for_test};
pub use skill_reco::{record_skill_reco, skill_reco_today, SkillRecoToday};
/// Run-status vocabulary: terminal states, so callers stop re-listing them, and
/// `queued` — accepted but held behind another run, which is neither.
pub use status::{is_queued_run_status, is_terminal_run_status, QUEUED_RUN_STATUS};
pub use thread_sources::{record_thread_source, thread_source};
pub use threads::{
    archive_thread, archive_thread_tree, batch_archive_threads, bind_thread_session_id,
    create_thread, delete_thread, delete_thread_tree, delete_thread_trees,
    find_thread_by_agent_session, forget_thread_mirror, get_or_create_thread_for_agent_session,
    get_recent_thread, get_thread, inherit_thread_asset_root, list_active_threads, list_threads,
    mark_thread_opened, pin_thread, purge_soft_deleted_threads, record_thread_message_activity,
    rename_thread, reseed_thread_auto_title, restore_thread, restore_thread_tree,
    seed_thread_auto_title, set_thread_app, sync_thread_parent_session, sync_thread_title,
    thread_archive_closure, thread_asset_root_id, thread_delete_closure, update_thread_model,
    update_thread_thinking_level, ArchiveConflict, BatchArchiveResult, ThreadRecord,
};
pub use util::strip_verbatim_prefix;
pub use util::{
    catalog_dirty_peek, catalog_generation, create_id, create_run_id, now_millis,
    take_catalog_dirty,
};
pub use watch::{poll_catalogue_change, CatalogueFingerprint};
pub use workspace_files::{search_workspace_files, WorkspaceFileResult, WorkspaceFileSearchInput};
pub use workspaces::{
    archive_workspace, create_workspace, delete_summary, delete_workspace, file_session_workspace,
    find_workspace_by_path, fold_workspace_into, get_or_create_chat_workspace, get_workspace,
    list_workspaces, normalize_workspace_path, pin_workspace, purge_soft_deleted_workspaces,
    rename_workspace, restore_workspace, DeleteScope, WorkspaceDeleteSummary, WorkspaceRecord,
};

pub fn app_data_path() -> Result<AppDataPath, crate::Error> {
    Ok(AppDataPath {
        app_dir: app_dir()?.display().to_string(),
        db_path: db_path()?.display().to_string(),
    })
}

/// Open the Desktop database and bring its schema up to date. This is the only
/// part of startup that commands depend on, so it stays on the launch path.
///
/// Everything that converges *leftovers* (legacy soft-deleted rows, orphaned
/// image/chat/review directories) is deliberately NOT here: it walks the data
/// tree, and the Desktop runs it off the launch path — see
/// [`reconcile_after_startup`].
pub fn initialize_app_store() -> Result<(), crate::Error> {
    #[cfg(any(test, feature = "test-support"))]
    let mut timing =
        crate::test_support::timing::FixtureTiming::start("StoreInit", "initialize_app_store");
    ensure_app_dirs()?;
    let conn = connect()?;
    #[cfg(any(test, feature = "test-support"))]
    timing.mark("open_store");
    migrations::initialize(&conn)?;
    app_settings::migrate_community_edition(&conn)?;
    drop(conn);
    #[cfg(any(test, feature = "test-support"))]
    {
        timing.mark("store_setup");
        timing.finish();
    }
    Ok(())
}

/// Best-effort convergence of pre-existing leftovers: legacy soft-deleted rows
/// and directories whose owner is gone.
///
/// Runs after the window and event loop are live (and after the Agent is
/// startable), because none of it is needed to answer a command: every query
/// already filters `status != 'deleted'`. It is pure hygiene over the data
/// directory, so a slow or unreachable filesystem must never hold up the first
/// frame. Each step is independent and best-effort; failures are logged and
/// retried on the next launch.
pub fn reconcile_after_startup() {
    // Reconcile GUI threads against the agent's session list (orphan-session
    // cleanup) runs separately, once the agent is reachable — see
    // store::reconcile_orphan_sessions.
    // Hard-delete any threads left in the legacy soft-deleted state (and their
    // orphaned child rows). delete_thread now hard-deletes, so this only clears
    // pre-existing rows. Best-effort — never fail startup.
    log_purge(
        purge_soft_deleted_threads(),
        "soft-deleted thread(s)",
        "purge_soft_deleted_threads",
    );
    // Likewise hard-delete any legacy soft-deleted workspaces (and their scoped
    // rows). Runs after the thread purge so both are converged before the dir
    // reconcilers below reclaim the now-orphaned review/image/chat dirs.
    log_purge(
        purge_soft_deleted_workspaces(),
        "soft-deleted workspace(s)",
        "purge_soft_deleted_workspaces",
    );
    // Reclaim per-thread image dirs (thumbnails + workspace-mode originals) whose
    // thread is gone — including threads deleted out-of-band via the TUI/CLI.
    log_reconcile(
        cleanup::reconcile_orphan_images(),
        "reconcile_orphan_images",
    );
    // Reclaim per-thread temp chat-workspace scratch dirs whose thread is gone.
    log_reconcile(
        cleanup::reconcile_orphan_chat_workspaces(),
        "reconcile_orphan_chat_workspaces",
    );
    // Reclaim per-workspace shadow-review repos whose workspace is gone/deleted.
    log_reconcile(
        cleanup::reconcile_orphan_review_repos(),
        "reconcile_orphan_review_repos",
    );
}

/// Log a best-effort purge result; never propagate (startup must not block on
/// purge failures). Split out so all three arms are directly testable.
fn log_purge(result: Result<usize, crate::Error>, noun: &str, op: &str) {
    match result {
        Ok(0) => {}
        Ok(count) => {
            tracing::info!(event = "log_purge", count = count, noun = %noun,"purged {count} {noun}")
        }
        Err(error) => {
            tracing::warn!(event = "log_purge", op = %op, error = %error,"{op} failed: {error}")
        }
    }
}

/// Log a best-effort reconcile result; never propagate (startup must not block
/// on reclaim failures). Split out so the `Ok`/`Err` arms are directly testable.
fn log_reconcile(result: Result<usize, crate::Error>, op: &str) {
    if let Err(error) = result {
        tracing::warn!(event = "log_reconcile", op = %op, error = %error,"{op} failed: {error}");
    }
}

/// Wipe all GUI-local data and rebuild a pristine DB from the latest schema:
/// drop every table, then re-apply `apply_schema` (so a reset matches the
/// current schema even if the old DB predates a change — not just emptied rows
/// on a stale structure). Dropping in place avoids the Windows file-lock risk of
/// deleting the db file while a connection is open. Also removes the temp chat
/// workspaces and shadow-review repos. Agent config (`~/.future/agent`:
/// auth.json / models.json) is untouched, so login and providers survive. Used
/// by Settings ▸ Debug ▸ Reset.
pub fn clear_all_data() -> Result<(), crate::Error> {
    let conn = connect()?;
    // Device identity is installation-scoped control-plane state, not a UI
    // preference or projection. Preserve it when Debug ▸ Reset clears app
    // data so creatorId and remote pairing do not silently change identity.
    let device_id = app_settings::read_device_id(&conn)?;
    // Retain a durable deletion intent even though all display/projection data
    // is being reset. The table is deliberately control-plane state, not user
    // history, and startup will retry it against the Agent.
    deletions::enqueue_all_agent_session_deletes_in(&conn)?;
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    let tables: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    // DROP TABLE also removes the table's indexes and triggers.
    for table in &tables {
        if matches!(
            table.as_str(),
            "agent_delete_outbox" | "agent_delete_sources"
        ) {
            continue;
        }
        conn.execute(&format!("DROP TABLE IF EXISTS \"{table}\""), [])?;
    }
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    conn.pragma_update(None, "user_version", 0)?;
    // A reset retains only control-plane deletion intent. Create the known core
    // before adopting a new database identity; explicit reset already authorized it.
    apply_schema(&conn)?;
    migrations::initialize(&conn)?;
    app_settings::restore_device_id(&conn, device_id.as_deref())?;
    drop(conn);

    // Best effort: remove GUI-managed file trees; they're recreated on demand.
    let app = app_dir()?;
    let _ = std::fs::remove_dir_all(app.join("workspaces"));
    let _ = std::fs::remove_dir_all(app.join("review"));
    let _ = std::fs::remove_dir_all(app.join("images"));
    // Per-run event logs + their in-memory buffer.
    clear_all_run_events_files();
    // New chat workspace root (~/.future/workspaces/chat/), outside app_dir.
    let _ = std::fs::remove_dir_all(future_dir()?.join("workspaces").join("chat"));
    Ok(())
}

/// Test fixture: a fake HOME whose pooled connection already has the schema
/// applied (the connection is dropped back into the pool), so subsequent
/// `connect()`-backed store calls from other modules observe the tables.
#[cfg(any(test, feature = "test-support"))]
pub fn test_schema_home(label: &str) -> crate::auth_store::test_support::HomeGuard {
    let (home, conn) = db::test_support::guarded_conn(label);
    drop(conn);
    home
}

pub use cleanup::{
    empty_conversation_candidates, record_thread_has_messages, session_reconcile_candidates,
    SessionReconcileCandidates,
};
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_store::test_support::HomeGuard;

    fn err() -> crate::Error {
        "boom".to_string().into()
    }

    #[test]
    fn log_purge_covers_all_arms() {
        log_purge(Ok(0), "thing(s)", "op");
        log_purge(Ok(3), "thing(s)", "op");
        log_purge(Err(err()), "thing(s)", "op");
    }

    #[test]
    fn log_reconcile_covers_ok_and_err() {
        log_reconcile(Ok(0), "op");
        log_reconcile(Err(err()), "op");
    }

    #[test]
    fn initialize_app_store_purges_soft_deleted_rows() {
        let _home = HomeGuard::new("store-init-purge");
        initialize_app_store().unwrap();
        // Seed a legacy soft-deleted thread and workspace, then re-initialize
        // and reconcile: the purge branches (Ok(count)) must run and
        // hard-delete them.
        {
            let conn = connect().unwrap();
            conn.execute(
                "INSERT INTO workspaces (id, name, kind, path, cleanup_status, created_at, updated_at, deleted_at)
                 VALUES ('ws-soft', 'w', 'user', '/tmp/w', 'active', 1, 1, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO threads (id, workspace_id, mode, title, status, created_at, updated_at, deleted_at)
                 VALUES ('th-soft', 'ws-soft', 'chat', 't', 'deleted', 1, 1, 1)",
                [],
            )
            .unwrap();
        }
        initialize_app_store().unwrap();
        reconcile_after_startup();
        let conn = connect().unwrap();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM threads WHERE id = 'th-soft'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        let ws_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM workspaces WHERE id = 'ws-soft'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ws_count, 0);
    }

    #[test]
    fn clear_all_data_rebuilds_pristine_schema() {
        let _home = HomeGuard::new("store-clear");
        initialize_app_store().unwrap();
        let device_id = get_or_create_device_id("desktop-reset-stable").unwrap();
        clear_all_data().unwrap();
        assert_eq!(
            get_or_create_device_id("desktop-should-not-win").unwrap(),
            device_id
        );
        // The reset re-applies the schema: a fresh query against the core table
        // must succeed and be empty.
        let conn = connect().unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM workspaces", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}

mod reconcile;
pub use reconcile::{
    reconcile_empty_conversations, reconcile_orphan_sessions,
    reconcile_undeliverable_delete_intents,
};
