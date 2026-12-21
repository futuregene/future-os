//! Host-side wiring for privacy-minimal usage telemetry.
//!
//! The shared `future-telemetry` crate owns the wire contract and local state.
//! This module supplies the host's identity, settings, snapshot values, and
//! hooks the desktop application calls at meaningful moments. Every call is
//! best-effort: telemetry must never fail or slow down a user action.

use serde_json::{json, Value};

use crate::build_info;

pub use future_telemetry::{self as store, ClientInfo, CrashInput, Snapshot};

/// Surface name for the desktop application (GUI + host process).
pub const SURFACE: &str = future_telemetry::SURFACE_DESKTOP;

/// Build info attached to every telemetry request.
pub fn client_info() -> ClientInfo {
    let channel = match build_info::channel() {
        build_info::BuildChannel::Release => "release",
        build_info::BuildChannel::Test => "test",
        build_info::BuildChannel::Nightly => "nightly",
        build_info::BuildChannel::Dev => "dev",
        build_info::BuildChannel::Local => "local",
    };
    let locale = crate::store::get_app_settings()
        .ok()
        .map(|settings| settings.title_language)
        .filter(|language| matches!(language.as_str(), "en" | "zh"))
        .unwrap_or_else(|| "en".to_string());
    ClientInfo {
        app_version: build_info::VERSION.to_string(),
        channel: channel.to_string(),
        locale,
    }
}

/// Seed the shared device id from the host's durable app.db identity and mirror
/// the settings switch into the shared config the TUI reads.
pub fn sync_identity_and_setting() {
    if let Ok(device_id) = crate::device_identity::device_id() {
        future_telemetry::seed_device_id(&device_id);
    }
    if let Ok(settings) = crate::store::get_app_settings() {
        let _ = future_telemetry::set_enabled(settings.telemetry_enabled);
    }
}

/// Mirror a settings change into the shared telemetry switch.
pub fn set_enabled(enabled: bool) {
    let _ = future_telemetry::set_enabled(enabled);
}

fn prefs_value() -> Option<Value> {
    let settings = crate::store::get_app_settings().ok()?;
    Some(json!({
        "community_edition": settings.community_edition,
        "apps_enabled": settings.apps_enabled,
        "auto_upgrade_skills": settings.auto_upgrade_skills,
        "skill_recommend": settings.skill_recommend,
        "choice_cards": settings.choice_cards,
        "approval_tier": settings.approval_tier,
    }))
}

fn snapshot_value() -> Snapshot {
    let installed_skills = count_installed_skills();
    let enabled_apps = crate::apps::list()
        .apps
        .iter()
        .filter(|app| !matches!(app.status, crate::apps::AppStatus::Invalid) && !app.draft)
        .count() as u32;
    let scheduled_tasks_active = crate::tasks::service::list_tasks()
        .ok()
        .map(|tasks| tasks.iter().filter(|task| task.enabled).count() as u32);
    Snapshot {
        installed_skills,
        enabled_apps: Some(enabled_apps),
        scheduled_tasks_active,
    }
}

fn count_installed_skills() -> Option<u32> {
    let root = crate::future_home_root().join("agent").join("skills");
    let entries = std::fs::read_dir(root).ok()?;
    let mut count = 0u32;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join("SKILL.md").is_file() {
            count += 1;
        }
    }
    Some(count)
}

/// Record this desktop launch (call once per process start after startup).
pub fn record_launch() {
    future_telemetry::record_launch(SURFACE);
}

/// Mark the current 10s activity bucket (frontend heartbeat while focused).
pub fn record_activity() {
    future_telemetry::record_activity(SURFACE);
}

/// Record a module use from the fixed module enum.
pub fn record_module(module: &str) {
    future_telemetry::record_module(SURFACE, module);
}

/// Count one user-sent message and the matching first-use milestones.
pub fn record_user_message() {
    future_telemetry::record_module(SURFACE, "chat");
    future_telemetry::record_counter(SURFACE, "user_messages", 1);
    future_telemetry::record_milestone(SURFACE, "first_message");
}

pub fn record_thread_created() {
    future_telemetry::record_counter(SURFACE, "threads_created", 1);
}

/// Handle a run reaching a terminal state. Called from the central store update
/// paths so GUI, TUI-facing host work, and remote-started runs all count once.
pub fn on_run_terminal(
    run_id: &str,
    status: &str,
    error_message: Option<&str>,
    error_type: Option<&str>,
) {
    if status == "completed" {
        future_telemetry::record_counter(SURFACE, "runs_completed", 1);
        future_telemetry::record_milestone(SURFACE, "first_run_success");
    } else if status == "failed" {
        future_telemetry::record_counter(SURFACE, "runs_failed", 1);
        let category = error_type
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                crate::run_error::classify_run_error(error_message.unwrap_or_default()).to_string()
            });
        let counter = format!("run_error:{category}");
        future_telemetry::record_counter(SURFACE, &counter, 1);
        if let Some(message) = error_message {
            let lower = message.to_lowercase();
            if lower.contains("insufficient")
                || lower.contains("payment required")
                || lower.contains("credit")
                || lower.contains("余额")
            {
                future_telemetry::record_counter(SURFACE, "paywall_hit_seen", 1);
                future_telemetry::record_counter(SURFACE, "upgrade_prompt_shown", 1);
                future_telemetry::record_milestone(SURFACE, "first_upgrade_prompt_seen");
            }
        }
    }
    if let Ok(Some(run)) = crate::store::get_run(run_id) {
        let source = match run.model_provider.as_deref() {
            Some("future") => Some("future"),
            Some(_) => Some("own"),
            None => None,
        };
        if let Some(source) = source {
            future_telemetry::record_model_source(SURFACE, source);
            if status == "completed" && source == "future" {
                future_telemetry::record_milestone(SURFACE, "first_model_reply");
            }
        }
    }
}

pub fn record_skill_installed() {
    future_telemetry::record_module(SURFACE, "skills");
    future_telemetry::record_milestone(SURFACE, "first_skill");
}

pub fn record_task_created() {
    future_telemetry::record_module(SURFACE, "tasks");
    future_telemetry::record_counter(SURFACE, "tasks_created", 1);
    future_telemetry::record_milestone(SURFACE, "first_task_created");
}

pub fn record_remote_connection(role: &str, peer: Option<&str>) {
    future_telemetry::record_module(SURFACE, "remote");
    future_telemetry::record_remote_connection(SURFACE, role, peer);
    future_telemetry::record_milestone(
        SURFACE,
        if role == "host" {
            "first_remote_host_connection"
        } else {
            "first_remote_client_connection"
        },
    );
}

pub fn record_upgrade_prompt_shown() {
    future_telemetry::record_counter(SURFACE, "upgrade_prompt_shown", 1);
}

pub fn record_upgrade_prompt_clicked() {
    future_telemetry::record_counter(SURFACE, "upgrade_prompt_clicked", 1);
    future_telemetry::record_milestone(SURFACE, "first_upgrade_click");
}

pub fn record_upgrade_target(target: &str) {
    future_telemetry::record_counter(SURFACE, "upgrade_page_opened", 1);
    future_telemetry::record_upgrade_target(SURFACE, target);
}

/// Queue a webview frontend error (uncaught error / unhandled rejection).
pub fn record_webview_error(source: Option<&str>, message: &str, stack: Option<&str>) {
    future_telemetry::queue_crash(
        SURFACE,
        CrashInput {
            kind: future_telemetry::CRASH_WEBVIEW_ERROR.to_string(),
            source: source.map(str::to_string),
            message: Some(message.to_string()),
            stack: stack.map(str::to_string),
            phase: Some("running".to_string()),
            ..Default::default()
        },
    );
}

/// Compress a std backtrace to its first few distinct frames for crash upload.
pub fn compress_backtrace(backtrace: &std::backtrace::Backtrace) -> String {
    let text = backtrace.to_string();
    let mut frames: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with("stack backtrace:") || line.starts_with("note:") {
            continue;
        }
        if frames.last().copied() == Some(line) {
            continue;
        }
        frames.push(line);
        if frames.len() >= 8 {
            break;
        }
    }
    frames.join("\n")
}

/// Queue a host panic written by the crash hook (phase/startup step included).
pub fn queue_host_panic(
    location: Option<&str>,
    payload: &str,
    startup_step: Option<(&str, f64)>,
    backtrace: &std::backtrace::Backtrace,
) {
    let compressed = compress_backtrace(backtrace);
    future_telemetry::queue_crash(
        SURFACE,
        CrashInput {
            kind: future_telemetry::CRASH_PANIC.to_string(),
            location: location.map(str::to_string),
            message: Some(payload.to_string()),
            backtrace: (!compressed.is_empty()).then_some(compressed),
            startup_step: startup_step.map(|(step, _)| step.to_string()),
            phase: Some(if startup_step.is_some() {
                "startup".to_string()
            } else {
                "running".to_string()
            }),
            uptime_secs: startup_step.map(|(_, secs)| secs.max(0.0) as u64),
            ..Default::default()
        },
    );
}

/// Send today's snapshot and any pending days/milestones/crashes.
pub async fn flush_now() -> Result<future_telemetry::FlushOutcome, future_telemetry::Error> {
    let info = client_info();
    let prefs = prefs_value();
    let snapshot = snapshot_value();
    future_telemetry::flush(SURFACE, &info, Some(&snapshot), prefs.as_ref()).await
}

/// Background sender: one initial attempt shortly after launch, then a slow
/// check that catches day rollover while the app stays open. Silent on failure.
pub async fn run_periodic() {
    // Spread devices so the platform does not see a thundering herd.
    let jitter_secs = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        future_telemetry::device_id().hash(&mut hasher);
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() / 86_400)
            .unwrap_or(0)
            .hash(&mut hasher);
        60 + (hasher.finish() % 240)
    };
    tokio::time::sleep(std::time::Duration::from_secs(jitter_secs)).await;
    loop {
        let _ = flush_now().await;
        tokio::time::sleep(std::time::Duration::from_secs(30 * 60)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_store::test_support::HomeGuard;

    #[test]
    fn client_info_uses_version_and_channel() {
        let _home = HomeGuard::new("telemetry_client_info");
        crate::store::initialize_app_store().expect("init store");
        let info = client_info();
        assert_eq!(info.app_version, build_info::VERSION);
        assert!(!info.channel.is_empty());
    }

    #[test]
    fn sync_mirrors_settings_switch() {
        let _home = HomeGuard::new("telemetry_sync_switch");
        crate::store::initialize_app_store().expect("init store");
        sync_identity_and_setting();
        assert!(future_telemetry::is_enabled());
        crate::store::update_app_settings(crate::store::UpdateAppSettingsInput {
            telemetry_enabled: Some(false),
            ..Default::default()
        })
        .expect("update settings");
        set_enabled(false);
        assert!(!future_telemetry::is_enabled());
        assert!(!future_telemetry::device_id().is_empty());
    }

    #[test]
    fn backtrace_compression_keeps_first_distinct_frames() {
        let bt = std::backtrace::Backtrace::force_capture();
        let compressed = compress_backtrace(&bt);
        assert!(compressed.lines().count() <= 8);
    }
}
