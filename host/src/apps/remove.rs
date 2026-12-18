//! Removing an app thoroughly.
//!
//! All apps live as subdirectories of one shared Git-backed workspace, so
//! deleting an app removes its subdirectory and data, its slice of the shared
//! repository's history, and any scheduled task that pointed at it. The shared
//! workspace itself and conversations in it are kept: they may cover other
//! apps too.

use std::path::Path;

use serde::Serialize;

use super::{git, manifest, server, state};

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveReport {
    pub id: String,
    /// The directory that was removed.
    pub directory: String,
    /// The shared workspace row is kept, so this stays `false`; the field is
    /// retained for wire compatibility with older desktop/mobile clients.
    pub workspace_deleted: bool,
    /// Conversations in the shared workspace are kept, so this stays `0`.
    pub conversations_deleted: usize,
    /// Scheduled tasks deleted because they belonged to the app.
    pub tasks_deleted: usize,
}

/// Delete one app: its scheduled tasks, its UI state, and its subdirectory
/// (files + `data/`). The shared apps workspace and its conversations remain.
///
/// The app is unloaded from the shared service (its module, caches and
/// sessions) but the service itself keeps running: stopping it would drop every
/// other app's session and break the pages still open behind the list.
pub async fn remove(id: &str) -> Result<RemoveReport, String> {
    if !manifest::valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    let dir = manifest::app_dir(&root, id);
    if !dir.is_dir() {
        return Err(format!("app {id} does not exist"));
    }
    if let Err(error) = server::unload(id) {
        tracing::warn!(
            event = "app_remove_unload_failed",
            app = id,
            %error,
            "FutureOS: could not unload the app from the shared service before removing it"
        );
    }
    let mut report = RemoveReport {
        id: id.to_string(),
        directory: dir.to_string_lossy().into_owned(),
        ..Default::default()
    };

    // Tasks first: a tick must not fire against a half-deleted app.
    report.tasks_deleted = remove_tasks(id, &dir);

    let _ = state::forget(&root, id);
    remove_dir_with_retry(&dir)
        .await
        .map_err(|error| format!("{}: {error}", dir.display()))?;
    if let Err(error) = git::commit_paths(&root, &[id], &format!("Remove app {id}")) {
        tracing::warn!(
            event = "app_remove_commit_failed",
            app = id,
            %error,
            "FutureOS: could not commit the removed app to the shared workspace"
        );
    }
    // Deliver queued agent-session deletions; best effort like any other delete.
    let _ = crate::agent_bridge::reconcile_delete_outbox().await;
    Ok(report)
}

/// Remove a directory, retrying briefly when a file is still held open.
///
/// On Windows the just-unloaded backend's SQLite handles and any file still
/// being read by the shared service can outlive the unload request by a few
/// milliseconds; `remove_dir_all` then fails with `os error 32`. Retrying for
/// about a second lets those handles close instead of leaving a half-deleted
/// app behind.
async fn remove_dir_with_retry(dir: &Path) -> std::io::Result<()> {
    const ATTEMPTS: u32 = 10;
    let mut last = None;
    for attempt in 0..ATTEMPTS {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                last = Some(error);
                if attempt + 1 < ATTEMPTS {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
    }
    Err(last.expect("a failed attempt stored its error"))
}

/// Scheduled tasks that belong to the app: a task whose working directory is
/// the app (or inside it), or a command that names the app directory (or
/// targets it as a job). Deleted through the tasks service so the task list and
/// scheduler drop them the same way a user delete does.
fn remove_tasks(id: &str, dir: &Path) -> usize {
    let Ok(tasks) = crate::tasks::service::list_tasks() else {
        return 0;
    };
    let dir_text = dir.to_string_lossy().to_string();
    let canonical = std::fs::canonicalize(dir)
        .ok()
        .map(|path| path.to_string_lossy().to_string());
    let job_args = [format!("--job {id}"), format!("--job={id}")];
    let mut removed = 0;
    for task in tasks {
        let cwd = Path::new(&task.cwd);
        let cwd_match = cwd == dir
            || cwd.starts_with(dir)
            || canonical
                .as_deref()
                .is_some_and(|path| cwd == Path::new(path) || cwd.starts_with(path));
        let command_match = task.command.as_deref().is_some_and(|command| {
            command.contains(&dir_text)
                || canonical
                    .as_deref()
                    .is_some_and(|path| command.contains(path))
                || job_args.iter().any(|arg| command.contains(arg))
        });
        if (cwd_match || command_match)
            && crate::tasks::service::delete_task(task.id.clone()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_store::test_support::HomeGuard;

    fn init(label: &str) -> HomeGuard {
        let home = HomeGuard::new(label);
        crate::store::initialize_app_store().expect("init store");
        home
    }

    fn command_task(name: &str, cwd: &str) -> crate::tasks::service::TaskInput {
        crate::tasks::service::TaskInput {
            name: name.to_string(),
            prompt: String::new(),
            action: Some("command".to_string()),
            command: Some("echo hi".to_string()),
            command_timeout_secs: None,
            cwd: cwd.to_string(),
            model_id: None,
            thinking_level: None,
            timezone: None,
            session_policy: None,
            conversation_mode: None,
            session_retention: None,
            trigger_kind: None,
            trigger: None,
            enabled: Some(true),
        }
    }

    #[test]
    fn a_new_app_is_a_draft_until_the_agent_clears_it() {
        let _home = init("app_draft");
        let dir = crate::apps::create("demo", "Demo", None).expect("create");
        let root = manifest::root();
        assert!(manifest::load(&root, "demo").expect("manifest").draft);
        assert!(manifest::scan(&root).expect("scan")[0].draft);

        let report = crate::apps::check("demo");
        assert!(
            !report.ok,
            "a draft scaffold must not pass check: {report:?}"
        );
        assert!(report.draft);
        assert!(report.error.unwrap_or_default().contains("draft"));

        let text = std::fs::read_to_string(dir.join("app.json"))
            .unwrap()
            .replace("\"draft\": true", "\"draft\": false");
        std::fs::write(dir.join("app.json"), text).unwrap();
        let report = crate::apps::check("demo");
        assert!(report.ok, "{report:?}");
        assert!(!report.draft);
    }

    #[tokio::test]
    async fn removing_an_app_takes_tasks_and_files_but_keeps_the_shared_workspace() {
        let _home = init("app_remove");
        let dir = crate::apps::create("demo", "Demo app", None).expect("create");
        std::fs::write(dir.join("data").join("app.db"), b"data").unwrap();
        let workspace = crate::apps::workspace::ensure_workspace("demo").expect("workspace");
        let dir_text = dir.to_string_lossy().into_owned();
        crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Build demo".into()),
            workspace_id: Some(workspace.id.clone()),
            workspace_path: Some(dir_text.clone()),
            workspace_name: Some("Demo app".into()),
            agent_session_id: None,
        })
        .expect("thread");
        crate::tasks::service::create_task(command_task("app fetch", &dir_text)).expect("task");
        let other = std::env::temp_dir().join(format!("futureos-other-{}", std::process::id()));
        std::fs::create_dir_all(&other).unwrap();
        crate::tasks::service::create_task(command_task("unrelated", &other.to_string_lossy()))
            .expect("other task");

        let report = remove("demo").await.expect("remove");
        assert_eq!(report.tasks_deleted, 1);
        assert!(!report.workspace_deleted);
        assert_eq!(report.conversations_deleted, 0);
        assert!(!dir.exists(), "app directory still exists");
        assert!(
            crate::store::list_workspaces()
                .unwrap()
                .iter()
                .any(|row| row.id == workspace.id),
            "the shared workspace row was removed with one app"
        );
        assert_eq!(crate::store::list_threads().unwrap().len(), 1);
        let tasks = crate::tasks::service::list_tasks().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "unrelated");
        let _ = std::fs::remove_dir_all(&other);
    }
}
