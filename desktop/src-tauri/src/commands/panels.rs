//! Panels: the list, the iframe URL for one panel, and pinning.
//!
//! Every call lands in `future_host::panels`, which owns discovery, the
//! supervisor and the shared loopback service. The supervisor starts a child
//! process and reads its handshake on a pipe, so each command runs on a
//! blocking thread instead of parking a tokio worker.

use crate::AppError;

#[tauri::command]
pub async fn panels_list() -> Result<future_host::panels::PanelsSnapshot, AppError> {
    blocking(future_host::panels::list).await
}

/// The iframe URL for one panel. `theme` is "dark" or "light"; the panel reads
/// it from the URL fragment so a panel opened while the app is dark stays dark.
#[tauri::command]
pub async fn panels_open(id: String, theme: Option<String>) -> Result<String, AppError> {
    blocking(move || future_host::panels::server::open(&id, theme.as_deref()))
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn panels_set_pinned(id: String, pinned: bool) -> Result<(), AppError> {
    blocking(move || future_host::panels::set_pinned(&id, pinned))
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn panels_move(id: String, pinned: bool, index: usize) -> Result<(), AppError> {
    blocking(move || future_host::panels::move_panel(&id, pinned, index))
        .await?
        .map_err(AppError::from)
}

/// Edit a panel's display name and description in its `panel.json`.
#[tauri::command]
pub async fn panels_update_meta(
    id: String,
    title: String,
    description: Option<String>,
) -> Result<(), AppError> {
    blocking(move || {
        future_host::panels::update_meta(&id, &title, description.as_deref()).map(|_| ())
    })
    .await?
    .map_err(AppError::from)
}

#[tauri::command]
pub async fn panels_restart() -> Result<future_host::panels::server::ServerInfo, AppError> {
    blocking(future_host::panels::server::restart)
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn panels_doctor() -> Result<future_host::panels::server::Doctor, AppError> {
    blocking(future_host::panels::server::doctor).await
}

/// Delete a panel thoroughly: its directory and data, its workspace row and every
/// conversation in it, its scheduled tasks, and its UI state.
#[tauri::command]
pub async fn panels_remove(id: String) -> Result<future_host::panels::RemoveReport, AppError> {
    future_host::panels::remove(&id)
        .await
        .map_err(AppError::from)
}

/// The workspace behind one panel: the panel directory as a Git repository and a
/// user workspace row keyed by its path. Creates either when missing.
#[tauri::command]
pub async fn panels_ensure_workspace(
    id: String,
) -> Result<future_host::store::WorkspaceRecord, AppError> {
    blocking(move || future_host::panels::workspace::ensure_workspace(&id))
        .await?
        .map_err(AppError::from)
}

/// How full a panel conversation's context is — the caller reuses the thread
/// unless `tooLong` asks for a fresh conversation in the same workspace.
#[tauri::command]
pub async fn panels_thread_context(
    thread_id: String,
) -> Result<future_host::panels::conversation::PanelThreadContext, AppError> {
    future_host::panels::conversation::thread_context(&thread_id)
        .await
        .map_err(AppError::from)
}

/// What enabling panels has put on disk right now: runtime available, skill
/// installed, starter panels present. Read-only — never starts the service.
#[tauri::command]
pub async fn panels_setup_status(
    enabled: bool,
) -> Result<future_host::panels::setup::PanelsSetupStatus, AppError> {
    blocking(move || future_host::panels::setup::status(enabled)).await
}

/// Apply the panels switch: enabling installs the skill and the starter panels,
/// disabling stops the service and removes the skill. The agent's skill cache is
/// refreshed afterwards so the Skills page and the model see the change without
/// an app restart.
#[tauri::command]
pub async fn panels_apply_enabled(
    enabled: bool,
) -> Result<future_host::panels::setup::PanelsSetupStatus, AppError> {
    let status = blocking(move || future_host::panels::setup::apply_enabled(enabled))
        .await?
        .map_err(AppError::from)?;
    // Only when the skill file actually changed: re-applying the switch on the
    // app's normal start used to reload the agent's skill cache every launch.
    if status.skill_changed {
        let _ = future_host::application::skills::refresh_skills().await;
    }
    Ok(status)
}

/// Start the panel host before the first panel is opened, so the first click
/// does not pay for the interpreter booting and shaking hands. Best effort:
/// with no runtime installed the same error surfaces when a panel is opened.
#[tauri::command]
pub async fn panels_warm() -> Result<(), AppError> {
    let _ = blocking(|| future_host::panels::server::warm().map(|_| ())).await?;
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
        .map_err(|error| AppError::from(format!("panel operation failed: {error}")))
}
