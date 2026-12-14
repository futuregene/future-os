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
pub async fn panels_restart() -> Result<future_host::panels::server::ServerInfo, AppError> {
    blocking(future_host::panels::server::restart)
        .await?
        .map_err(AppError::from)
}

#[tauri::command]
pub async fn panels_doctor() -> Result<future_host::panels::server::Doctor, AppError> {
    blocking(future_host::panels::server::doctor).await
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
