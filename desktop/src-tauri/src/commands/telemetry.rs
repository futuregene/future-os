//! Tauri commands for privacy-minimal client telemetry. All calls are
//! best-effort and never return errors to the UI.

use future_host::telemetry;

#[tauri::command]
pub fn telemetry_activity() {
    telemetry::record_activity();
}

#[tauri::command]
pub fn telemetry_note_module(module: String) {
    telemetry::record_module(&module);
}

#[tauri::command]
pub fn telemetry_user_message() {
    telemetry::record_user_message();
}

#[tauri::command]
pub fn telemetry_upgrade_prompt_shown() {
    telemetry::record_upgrade_prompt_shown();
}

#[tauri::command]
pub fn telemetry_upgrade_prompt_clicked() {
    telemetry::record_upgrade_prompt_clicked();
}

#[tauri::command]
pub fn telemetry_upgrade_target(target: String) {
    telemetry::record_upgrade_target(&target);
}

#[tauri::command]
pub fn telemetry_webview_error(source: Option<String>, message: String, stack: Option<String>) {
    telemetry::record_webview_error(source.as_deref(), &message, stack.as_deref());
}
