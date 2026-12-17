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

/// The iframe URL for one app. `theme` is "dark" or "light"; the app reads
/// it from the URL fragment so a app opened while the app is dark stays dark.
#[tauri::command]
pub async fn apps_open(id: String, theme: Option<String>) -> Result<String, AppError> {
    blocking(move || future_host::apps::server::open(&id, theme.as_deref()))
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
    future_host::apps::remove(&id)
        .await
        .map_err(AppError::from)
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
