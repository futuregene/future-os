//! What turning apps on means on disk.
//!
//! The settings switch is more than a boolean: enabling installs the
//! `future-app` skill (so the agent knows the feature exists), writes the
//! starter apps, and reports whether a TypeScript runtime is present so the
//! desktop can offer to install one. Disabling stops the service and removes
//! the skill — an agent that cannot see the skill will not offer to build a
//! app the user has no way to open.
//!
//! File work only; clearing the agent's skill cache is the caller's job
//! (`application::skills::refresh_skills`), since that is async.

use serde::Serialize;
use std::path::{Path, PathBuf};

use super::{defaults, manifest, server, skill, workspace};

/// Marker recording that the headless host already opened the setup
/// conversation for a missing runtime. Kept under the ignored `.state/` dir so
/// it never dirties the shared apps workspace repository.
const RUNTIME_SETUP_MARKER: &str = ".state/runtime-setup.json";

fn runtime_setup_marker(root: &Path) -> PathBuf {
    root.join(RUNTIME_SETUP_MARKER)
}

fn runtime_setup_requested_at(root: &Path) -> bool {
    runtime_setup_marker(root).is_file()
}

fn write_runtime_setup_marker(
    root: &Path,
    thread_id: &str,
    session_id: &str,
) -> Result<(), String> {
    let path = runtime_setup_marker(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let body = serde_json::json!({
        "threadId": thread_id,
        "sessionId": session_id,
    });
    std::fs::write(&path, body.to_string()).map_err(|error| format!("{}: {error}", path.display()))
}

fn clear_runtime_setup_marker(root: &Path) {
    let _ = std::fs::remove_file(runtime_setup_marker(root));
}

fn runtime_setup_title(language: &str) -> &'static str {
    if language == "zh" {
        "安装应用运行环境"
    } else {
        "Install app runtime"
    }
}

fn runtime_setup_prompt(language: &str) -> &'static str {
    if language == "zh" {
        "应用页面需要 Node.js 22.6+ 或 Bun 才能运行，但这台设备上还没有可用的运行时。请帮我安装并完成应用功能的准备工作。\n\n步骤：\n1. 先运行 `future app doctor` 查看当前状态。\n2. 如果找不到可用的 Node.js 22.6+ / Bun，请按当前设备平台安装一个（Android/电视盒子可安装适配 aarch64 的 Bun 或 Node 静态版本；如果不在 PATH 里，可设置 FUTURE_APPS_RUNTIME 指过去）。\n3. 再运行 `future app doctor`，确认已经识别到运行时。\n4. 运行 `future app list`，确认默认应用（系统资源、Token 消耗、扫雷、常用小工具、快捷参考）已经装上且状态正常。\n5. 完成后简短告诉我结果；如果无法自动安装，请说明需要什么文件或路径。\n\n只做运行时的安装和检查，不要新建或修改任何应用。"
    } else {
        "The apps pages need Node.js 22.6+ or Bun, and no usable runtime is installed on this device yet. Please install one and finish setting up apps.\n\nSteps:\n1. Run `future app doctor` to see the current state.\n2. If no usable Node.js 22.6+ / Bun is found, install one for this platform (on Android/TV boxes use an aarch64 Bun or Node build; if it is not on PATH, point FUTURE_APPS_RUNTIME at it).\n3. Run `future app doctor` again and confirm the runtime is detected.\n4. Run `future app list` and confirm the starter apps (System resources, Token usage, Minesweeper, Daily toolkit, Quick reference) are installed and healthy.\n5. Report the result briefly; if you cannot install it automatically, say exactly which binary/path is needed.\n\nOnly install and check the runtime; do not create or edit any app."
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppsSetupStatus {
    pub enabled: bool,
    pub runtime: Option<server::RuntimeInfo>,
    pub runtime_error: Option<String>,
    pub skill_installed: bool,
    pub apps: usize,
    pub defaults_installed: Vec<String>,
    /// Set by `apply_enabled`: whether the skill file on disk changed, so the
    /// caller only refreshes the agent's skill cache when there is something to
    /// pick up. Not part of the status payload.
    #[serde(skip)]
    pub skill_changed: bool,
}

/// Read-only view of what enabling apps has put on disk. Never writes and
/// never starts the service.
pub fn status(enabled: bool) -> AppsSetupStatus {
    let root = manifest::root();
    let doctor = server::doctor();
    AppsSetupStatus {
        enabled,
        runtime: doctor.interpreter,
        runtime_error: doctor.error,
        skill_installed: skill::is_installed(),
        apps: manifest::scan(&root).map(|apps| apps.len()).unwrap_or(0),
        defaults_installed: defaults::installed(&root),
        skill_changed: false,
    }
}

/// Apply the switch as it is stored in the app settings. Entry points without
/// the desktop window — the headless host and a phone reading the catalogue —
/// never call `apps_apply_enabled`, so this is how they put the `future-app`
/// skill and the starter apps on disk (or remove the skill when the user turned
/// apps off). Unreadable settings fall back to the document's default (on).
/// Idempotent in both directions: an existing app directory at its current
/// manifest version is never touched; an outdated starter app's bundled files
/// are refreshed in place.
pub fn reconcile() -> Result<AppsSetupStatus, String> {
    let enabled = crate::store::get_app_settings()
        .map(|settings| settings.apps_enabled)
        .unwrap_or(true);
    apply_enabled(enabled)
}

/// Apply the switch. Enabling installs the skill (when missing or changed) and
/// any starter app whose directory does not exist yet; disabling stops the
/// app service and uninstalls the skill. Both directions are idempotent.
pub fn apply_enabled(enabled: bool) -> Result<AppsSetupStatus, String> {
    let skill_changed = if enabled {
        let (_, changed) = skill::install_skill().map_err(|error| error.to_string())?;
        defaults::install_missing().map_err(|error| error.to_string())?;
        // Every app is a subdirectory of the one shared Git-backed workspace.
        // Best effort: a app without a repo still opens, and the next launch
        // (or modification) retries.
        workspace::ensure_all();
        // A app created while the service was running is picked up by the
        // next snapshot; nothing to restart here.
        changed
    } else {
        server::stop();
        skill::uninstall_skill().map_err(|error| error.to_string())?
    };
    let mut current = status(enabled);
    current.skill_changed = skill_changed;
    Ok(current)
}

/// Open a headless setup conversation when apps are enabled but no runtime is
/// available. Used by the headless host right after reconciling starter apps:
/// there is no settings window to offer the prompt, so the agent gets a normal
/// chat conversation asking it to install Node/Bun. The marker prevents a new
/// conversation on every restart; it is cleared once a runtime is detected or
/// the prompt was never accepted.
pub async fn ensure_runtime_setup_conversation() -> Result<Option<String>, String> {
    ensure_runtime_setup_conversation_with(server::runtime_info().is_some()).await
}

async fn ensure_runtime_setup_conversation_with(
    runtime_present: bool,
) -> Result<Option<String>, String> {
    let settings = crate::store::get_app_settings().ok();
    let enabled = settings
        .as_ref()
        .map(|settings| settings.apps_enabled)
        .unwrap_or(true);
    if !enabled {
        return Ok(None);
    }
    let root = manifest::root();
    if runtime_present {
        clear_runtime_setup_marker(&root);
        return Ok(None);
    }
    if runtime_setup_requested_at(&root) {
        return Ok(None);
    }
    crate::agent_client::connect_agent_retrying_transport().await?;
    let language = settings
        .as_ref()
        .map(|settings| settings.title_language.as_str())
        .unwrap_or("en");
    let title = runtime_setup_title(language).to_string();
    let thread = crate::application::threads::create_thread(crate::store::CreateThreadInput {
        mode: "chat".to_string(),
        title: Some(title.clone()),
        workspace_id: None,
        workspace_path: None,
        workspace_name: None,
        agent_session_id: None,
    })
    .map_err(|error| error.to_string())?;
    crate::emit_remote_activity(&thread.id);
    let session_id = match crate::agent_bridge::provision_agent_session_with_policy(
        &thread.id,
        &title,
        None,
        None,
        "all",
        Some("off"),
    )
    .await
    {
        Ok(session_id) => session_id,
        Err(error) => {
            let _ = crate::store::delete_thread(&thread.id);
            return Err(error.to_string());
        }
    };
    let thread = crate::store::get_thread(&thread.id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "runtime setup thread disappeared".to_string())?;
    let prepared = crate::agent_bridge::prepare_prompt_persisted_with_trigger(
        &thread,
        runtime_setup_prompt(language).to_string(),
        None,
        None,
        Vec::new(),
        None,
    )
    .map_err(|error| error.to_string())?;
    write_runtime_setup_marker(&root, &thread.id, &session_id)?;
    let marker_root = root;
    let thread_id = thread.id.clone();
    let task_thread_id = thread_id.clone();
    crate::runtime::spawn(async move {
        let (accepted_tx, accepted_rx) = tokio::sync::oneshot::channel();
        let (result, accepted) = tokio::join!(
            crate::agent_bridge::run_prepared_prompt_with_acceptance(prepared, accepted_tx),
            accepted_rx
        );
        let accepted = matches!(accepted, Ok(Ok(())));
        if !accepted {
            clear_runtime_setup_marker(&marker_root);
        }
        match result {
            Ok(()) => tracing::info!(
                event = "apps_runtime_setup_finished",
                thread_id = %task_thread_id,
                "FutureOS: apps runtime setup conversation finished"
            ),
            Err(error) => tracing::warn!(
                event = "apps_runtime_setup_failed",
                thread_id = %task_thread_id,
                %error,
                "FutureOS: apps runtime setup conversation failed"
            ),
        }
    });
    Ok(Some(thread_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabling_installs_the_skill_and_starter_apps() {
        let root = std::env::temp_dir().join(format!("futureos-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let skill_path = root.join("skill").join("SKILL.md");
        skill::install_skill_at(&skill_path).unwrap();
        defaults::install_missing_at(&root).unwrap();
        assert!(skill::is_installed_at(&skill_path));
        assert_eq!(
            defaults::installed(&root).len(),
            defaults::DEFAULT_APPS.len()
        );
        // Disabling removes the skill but leaves the apps alone: the user's
        // files are never deleted by a settings toggle.
        assert!(skill::uninstall_skill_at(&skill_path).unwrap());
        assert_eq!(
            defaults::installed(&root).len(),
            defaults::DEFAULT_APPS.len()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn runtime_setup_marker_round_trips_under_state() {
        let root = std::env::temp_dir().join(format!(
            "futureos-runtime-setup-marker-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        assert!(!runtime_setup_requested_at(&root));
        write_runtime_setup_marker(&root, "thread-1", "session-1").expect("write marker");
        assert!(runtime_setup_requested_at(&root));
        assert!(root.join(".state/runtime-setup.json").is_file());
        clear_runtime_setup_marker(&root);
        assert!(!runtime_setup_requested_at(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn runtime_setup_prompt_names_the_doctor_and_platform_hint() {
        let zh = runtime_setup_prompt("zh");
        assert!(zh.contains("future app doctor"));
        assert!(zh.contains("FUTURE_APPS_RUNTIME"));
        let en = runtime_setup_prompt("en");
        assert!(en.contains("future app doctor"));
        assert!(en.contains("FUTURE_APPS_RUNTIME"));
        assert_eq!(runtime_setup_title("zh"), "安装应用运行环境");
        assert_eq!(runtime_setup_title("en"), "Install app runtime");
    }

    #[tokio::test]
    async fn missing_runtime_opens_one_setup_conversation_and_sends_the_prompt() {
        let _home = crate::remote::test_support::HomeGuard::new("apps-runtime-setup-chat");
        crate::remote::test_support::init_store();
        let agent = crate::remote::test_support::ensure_mock_agent();
        agent.clear_scripts();
        agent.clear_requests();

        let thread_id = ensure_runtime_setup_conversation_with(false)
            .await
            .expect("start setup conversation")
            .expect("a new conversation");
        let thread = crate::store::get_thread(&thread_id)
            .expect("thread")
            .expect("exists");
        assert!(thread.agent_session_id.is_some(), "session bound");
        let root = manifest::root();
        assert!(runtime_setup_requested_at(&root), "marker written");
        assert!(
            ensure_runtime_setup_conversation_with(false)
                .await
                .expect("second check")
                .is_none(),
            "a second headless start must not open another conversation"
        );

        let mut sent = None;
        for _ in 0..100 {
            if let Some(request) = agent.last_full_request("prompt") {
                sent = Some(request.message);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let message = sent.expect("setup prompt reached the agent");
        assert!(message.contains("future app doctor"), "{message}");

        assert!(ensure_runtime_setup_conversation_with(true)
            .await
            .expect("runtime present")
            .is_none());
        assert!(
            !runtime_setup_requested_at(&root),
            "marker cleared once runtime exists"
        );
    }
}
