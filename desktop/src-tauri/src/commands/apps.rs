//! Apps: the list, the iframe URL for one app, and pinning.
//!
//! Every call lands in `future_host::apps`, which owns discovery, the
//! supervisor and the shared loopback service. The supervisor starts a child
//! process and reads its handshake on a pipe, so each command runs on a
//! blocking thread instead of parking a tokio worker.

use crate::AppError;

#[tauri::command]
pub async fn apps_list() -> Result<future_host::apps::AppsSnapshot, AppError> {
    blocking(future_host::apps::list).await
}

/// Physical memory pressure used to shrink the desktop's kept-alive app pool.
#[tauri::command]
pub async fn apps_memory_status(
) -> Result<Option<future_host::apps::memory::MemoryStatus>, AppError> {
    blocking(future_host::apps::memory::status).await
}

/// The iframe URL for one app. `theme` is "dark" or "light"; the app reads
/// it from the URL fragment so a app opened while the app is dark stays dark.
#[tauri::command]
pub async fn apps_open(id: String, theme: Option<String>) -> Result<String, AppError> {
    blocking(move || future_host::apps::server::open(&id, theme.as_deref()))
        .await?
        .map_err(AppError::from)
}

/// Commits touching one app's subdirectory in the shared apps repository,
/// newest first. `limit` defaults to the host's history page size.
#[tauri::command]
pub async fn apps_history(
    id: String,
    limit: Option<usize>,
) -> Result<Vec<future_host::apps::AppCommit>, AppError> {
    let limit = limit.unwrap_or(future_host::apps::DEFAULT_HISTORY_LIMIT);
    blocking(move || future_host::apps::history(&id, limit))
        .await?
        .map_err(AppError::from)
}

/// Roll one app's tracked files back to an earlier commit. `apply = false` is
/// a dry run; `apply = true` restores the files and records a new forward
/// commit without rewriting history.
#[tauri::command]
pub async fn apps_rollback(
    id: String,
    commit: String,
    apply: bool,
) -> Result<future_host::apps::RollbackReport, AppError> {
    blocking(move || future_host::apps::rollback(&id, &commit, apply))
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn apps_preview_document(id: String, commit: String) -> Result<String, AppError> {
    blocking(move || future_host::apps::preview_document(&id, &commit))
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn apps_set_pinned(id: String, pinned: bool) -> Result<(), AppError> {
    blocking(move || future_host::apps::set_pinned(&id, pinned))
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn apps_move(id: String, pinned: bool, index: usize) -> Result<(), AppError> {
    blocking(move || future_host::apps::move_app(&id, pinned, index))
        .await?
        .map_err(AppError::from)
}

/// Live runtime status for the local app service: service identity, caches,
/// idle reclamation, worker isolation, and every app's health and data use.
/// `ids` selects specific apps; absent or empty reports all of them. Never
/// starts the service — with no live host the host's clear error is returned.
#[tauri::command]
pub async fn apps_status(
    ids: Option<Vec<String>>,
) -> Result<future_host::apps::status::AppsStatus, AppError> {
    blocking(move || future_host::apps::status::status(&ids.unwrap_or_default()))
        .await?
        .map_err(AppError::from)
}

/// Release every loaded app backend from the shared service. The apps stay
/// installed and reopen on demand; this only drops modules, caches and
/// sessions now instead of waiting for the idle sweep.
#[tauri::command]
pub async fn apps_release_loaded() -> Result<Vec<String>, AppError> {
    blocking(|| {
        let snapshot = future_host::apps::status::status(&[])?;
        let mut released = Vec::new();
        for id in snapshot.idle.loaded_apps {
            if future_host::apps::server::unload(&id).is_ok() {
                released.push(id);
            }
        }
        Ok::<_, String>(released)
    })
    .await?
    .map_err(AppError::from)
}

/// Read-only widget summaries for a batch of local apps, served from the
/// host's TTL cache and the apps' normal backend sessions. No iframe or page
/// session is created.
#[tauri::command]
pub async fn apps_widget_summaries(
    ids: Vec<String>,
) -> Result<Vec<future_host::apps::widget::AppWidgetEntry>, AppError> {
    blocking(move || future_host::apps::widget::summaries(&ids)).await
}

/// Invoke one action declared in an app's manifest and return its HTTP result.
#[tauri::command]
pub async fn apps_call_action(
    id: String,
    action_id: String,
    body: Option<String>,
) -> Result<future_host::apps::actions::ActionCallResult, AppError> {
    blocking(move || future_host::apps::actions::call_result(&id, &action_id, body.as_deref()))
        .await?
        .map_err(AppError::from)
}

/// Edit a app's display name and description in its `app.json`.
#[tauri::command]
pub async fn apps_update_meta(
    id: String,
    title: String,
    description: Option<String>,
) -> Result<(), AppError> {
    blocking(move || {
        future_host::apps::update_meta(&id, &title, description.as_deref()).map(|_| ())
    })
    .await?
    .map_err(AppError::from)
}

/// Save HTML or plain text from a conversation artifact as a new page-only
/// app. Returns the generated app id (duplicate titles get a numeric suffix).
#[tauri::command]
pub async fn apps_save_as_app(title: String, html: String) -> Result<String, AppError> {
    blocking(move || future_host::apps::save_as_app(&title, &html))
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn apps_restart() -> Result<future_host::apps::server::ServerInfo, AppError> {
    blocking(future_host::apps::server::restart)
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn apps_doctor() -> Result<future_host::apps::server::Doctor, AppError> {
    blocking(future_host::apps::server::doctor).await
}

/// Delete a app thoroughly: its directory and data, its workspace row and every
/// conversation in it, its scheduled tasks, and its UI state.
#[tauri::command]
pub async fn apps_remove(id: String) -> Result<future_host::apps::RemoveReport, AppError> {
    future_host::apps::remove(&id).await.map_err(AppError::from)
}

/// The workspace behind one app: the app directory as a Git repository and a
/// user workspace row keyed by its path. Creates either when missing.
#[tauri::command]
pub async fn apps_ensure_workspace(
    id: String,
) -> Result<future_host::store::WorkspaceRecord, AppError> {
    blocking(move || future_host::apps::workspace::ensure_workspace(&id))
        .await?
        .map_err(AppError::from)
}

/// How full a app conversation's context is — the caller reuses the thread
/// unless `tooLong` asks for a fresh conversation in the same workspace.
#[tauri::command]
pub async fn apps_thread_context(
    thread_id: String,
) -> Result<future_host::apps::conversation::AppThreadContext, AppError> {
    future_host::apps::conversation::thread_context(&thread_id)
        .await
        .map_err(AppError::from)
}

/// What enabling apps has put on disk right now: runtime available, skill
/// installed, starter apps present. Read-only — never starts the service.
#[tauri::command]
pub async fn apps_setup_status(
    enabled: bool,
) -> Result<future_host::apps::setup::AppsSetupStatus, AppError> {
    blocking(move || future_host::apps::setup::status(enabled)).await
}

/// Apply the apps switch: enabling installs the skill and the starter apps,
/// disabling stops the service and removes the skill. The agent's skill cache is
/// refreshed afterwards so the Skills page and the model see the change without
/// an app restart.
#[tauri::command]
pub async fn apps_apply_enabled(
    enabled: bool,
) -> Result<future_host::apps::setup::AppsSetupStatus, AppError> {
    let status = blocking(move || future_host::apps::setup::apply_enabled(enabled))
        .await?
        .map_err(AppError::from)?;
    // Only when the skill file actually changed: re-applying the switch on the
    // app's normal start used to reload the agent's skill cache every launch.
    if status.skill_changed {
        let _ = future_host::application::skills::refresh_skills().await;
    }
    Ok(status)
}

/// Start the app host before the first app is opened, so the first click
/// does not pay for the interpreter booting and shaking hands. Best effort:
/// with no runtime installed the same error surfaces when a app is opened.
#[tauri::command]
pub async fn apps_warm() -> Result<(), AppError> {
    let _ = blocking(|| future_host::apps::server::warm().map(|_| ())).await?;
    Ok(())
}

/// Run one supervisor operation off the async runtime. The inner `Result` is
/// the operation's own; the outer one only reports a panicked worker.
async fn blocking<T, F>(operation: F) -> Result<T, AppError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(operation)
        .await
        .map_err(|error| AppError::from(format!("app operation failed: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &std::path::Path, contents: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, contents).expect("write fixture file");
    }

    /// The status command validates ids before touching the service (bad and
    /// unknown ids report their own errors) and surfaces the host's clear
    /// no-service error instead of starting the backend.
    #[tokio::test]
    async fn status_command_validates_ids_and_reports_missing_service() {
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd-apps-status");
        let root = future_host::apps::manifest::root();
        write(
            &root.join("demo/app.json"),
            r#"{"id":"demo","title":"Demo"}"#,
        );
        write(&root.join("demo/index.html"), "<h1>demo</h1>");

        let invalid = apps_status(Some(vec!["../bad".into()]))
            .await
            .expect_err("invalid id");
        assert!(invalid.to_string().contains("invalid app id"), "{invalid}");

        let unknown = apps_status(Some(vec!["ghost".into()]))
            .await
            .expect_err("unknown app");
        assert!(unknown.to_string().contains("does not exist"), "{unknown}");

        let one = apps_status(Some(vec!["demo".into()]))
            .await
            .expect_err("no service");
        assert!(
            one.to_string().contains("app service is not running"),
            "{one}"
        );

        let all = apps_status(None).await.expect_err("no service");
        assert!(
            all.to_string().contains("app service is not running"),
            "{all}"
        );
    }

    /// The batch widget command returns a per-entry error for an invalid id
    /// instead of failing the whole list, without starting the app service.
    #[tokio::test]
    async fn widget_summary_command_reports_invalid_ids_per_entry() {
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd-apps-widget");
        let entries = apps_widget_summaries(vec!["../bad".into()])
            .await
            .expect("widget batch");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].app_id, "../bad");
        assert!(entries[0].summary.is_none());
        assert!(entries[0]
            .error
            .as_deref()
            .expect("error")
            .contains("invalid app id"));
    }

    /// The desktop's history and rollback commands round-trip through the
    /// shared host repository: history lists the app's commits, rollback
    /// restores the earlier file as a new forward commit, and a bad request
    /// surfaces the host's error text to the UI.
    #[tokio::test]
    async fn history_and_rollback_commands_use_the_shared_apps_repository() {
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd-apps-history");
        let _author = future_host::test_support::EnvGuard::set(
            "GIT_AUTHOR_NAME",
            std::ffi::OsStr::new("FutureOS"),
        );
        let _author_email = future_host::test_support::EnvGuard::set(
            "GIT_AUTHOR_EMAIL",
            std::ffi::OsStr::new("fixture@example.com"),
        );
        let _committer = future_host::test_support::EnvGuard::set(
            "GIT_COMMITTER_NAME",
            std::ffi::OsStr::new("FutureOS"),
        );
        let _committer_email = future_host::test_support::EnvGuard::set(
            "GIT_COMMITTER_EMAIL",
            std::ffi::OsStr::new("fixture@example.com"),
        );
        let root = future_host::apps::manifest::root();
        write(
            &root.join("demo/app.json"),
            r#"{"id":"demo","title":"Demo"}"#,
        );
        write(&root.join("demo/index.html"), "<h1>v1</h1>");
        future_host::apps::workspace::prepare_root(&root).expect("prepare apps repo");
        let commits = apps_history("demo".into(), None)
            .await
            .expect("default history");
        assert_eq!(commits.len(), 1, "{commits:?}");
        let v1 = commits[0].sha.clone();
        assert_eq!(commits[0].subject, "Create app");

        write(&root.join("demo/index.html"), "<h1>v2</h1>");
        future_host::apps::git::commit_paths(&root, &["demo"], "app(demo): v2").expect("commit v2");
        let commits = apps_history("demo".into(), Some(5)).await.expect("history");
        assert_eq!(commits.len(), 2, "{commits:?}");
        assert_eq!(commits[0].subject, "app(demo): v2");

        let dry = apps_rollback("demo".into(), v1.clone(), false)
            .await
            .expect("dry run");
        assert!(!dry.applied);
        assert!(dry.commit.is_none());
        assert!(
            dry.files
                .iter()
                .any(|file| file.path == "demo/index.html" && file.status == "modified"),
            "{dry:?}"
        );
        let untouched = std::fs::read_to_string(root.join("demo/index.html")).expect("read index");
        assert_eq!(untouched, "<h1>v2</h1>");
        assert_eq!(
            apps_history("demo".into(), Some(5))
                .await
                .expect("history after dry run")
                .len(),
            2
        );

        let report = apps_rollback("demo".into(), v1.clone(), true)
            .await
            .expect("rollback");
        assert!(report.applied);
        assert_eq!(report.target_short, v1[..7]);
        let restored = std::fs::read_to_string(root.join("demo/index.html")).expect("read index");
        assert_eq!(restored, "<h1>v1</h1>");
        assert!(report.commit.is_some());

        let missing = apps_history("ghost".into(), Some(5))
            .await
            .expect_err("missing app");
        assert!(missing.to_string().contains("does not exist"), "{missing}");
        let bad = apps_rollback("demo".into(), "not-a-commit".into(), true)
            .await
            .expect_err("bad commit");
        assert!(bad.to_string().contains("not a valid commit"), "{bad}");
    }

    #[tokio::test]
    async fn save_as_app_command_creates_unique_page_only_apps() {
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd-apps-save-as-app");
        let _author = future_host::test_support::EnvGuard::set(
            "GIT_AUTHOR_NAME",
            std::ffi::OsStr::new("FutureOS"),
        );
        let _author_email = future_host::test_support::EnvGuard::set(
            "GIT_AUTHOR_EMAIL",
            std::ffi::OsStr::new("fixture@example.com"),
        );
        let _committer = future_host::test_support::EnvGuard::set(
            "GIT_COMMITTER_NAME",
            std::ffi::OsStr::new("FutureOS"),
        );
        let _committer_email = future_host::test_support::EnvGuard::set(
            "GIT_COMMITTER_EMAIL",
            std::ffi::OsStr::new("fixture@example.com"),
        );

        let first = apps_save_as_app("Quarterly Report".into(), "<h1>Q1</h1>".into())
            .await
            .expect("first save");
        assert_eq!(first, "quarterly-report");
        let second = apps_save_as_app("Quarterly Report".into(), "<h1>Q2</h1>".into())
            .await
            .expect("duplicate title");
        assert_eq!(second, "quarterly-report-2");

        let root = future_host::apps::manifest::root();
        let loaded = future_host::apps::manifest::load(&root, &first).expect("saved manifest");
        assert_eq!(loaded.title, "Quarterly Report");
        assert_eq!(loaded.entry, "index.html");
        assert_eq!(loaded.version, Some(1));
        assert!(!loaded.draft);
        assert!(loaded.backend.is_none());
        let html = std::fs::read_to_string(root.join(&first).join("index.html")).unwrap();
        assert!(html.contains("<h1>Q1</h1>"), "{html}");

        let snapshot = apps_list().await.expect("list after save");
        let saved = snapshot
            .apps
            .iter()
            .find(|app| app.id == first)
            .expect("saved app in list");
        assert_eq!(saved.title, "Quarterly Report");
        assert!(!saved.has_backend);
        assert!(!saved.draft);
        assert!(snapshot.apps.iter().any(|app| app.id == second));

        let empty = apps_save_as_app("Empty".into(), "   ".into())
            .await
            .expect_err("empty content");
        assert!(empty.to_string().contains("empty"), "{empty}");
    }
}
