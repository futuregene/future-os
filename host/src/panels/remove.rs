//! Removing a panel thoroughly.
//!
//! A panel is more than a directory: its folder is also a Git repository and a
//! workspace row, that workspace holds conversations (with agent sessions and
//! scratch folders), and a scheduled task may have been created to run inside
//! it. Deleting only the directory would leave a dangling workspace in the
//! sidebar, conversations that keep their history, and a task that fires
//! against a folder that no longer exists. This module removes all of it, using
//! the same deletion paths the workspace list and the tasks page use.

use std::path::Path;

use serde::Serialize;

use crate::store;

use super::{manifest, server, state};

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveReport {
    pub id: String,
    /// The directory that was removed.
    pub directory: String,
    /// Whether a workspace row was found and deleted with the panel.
    pub workspace_deleted: bool,
    /// Conversations (threads) deleted from that workspace.
    pub conversations_deleted: usize,
    /// Scheduled tasks deleted because they belonged to the panel.
    pub tasks_deleted: usize,
}

/// Delete a panel and everything attached to it: its scheduled tasks, its
/// workspace and conversations (with their agent sessions), its UI state, and
/// finally its directory (files + `data/`).
///
/// The panel is unloaded from the shared service (its module, caches and
/// sessions) but the service itself keeps running: stopping it would drop every
/// other panel's session and break the pages still open behind the list.
pub async fn remove(id: &str) -> Result<RemoveReport, String> {
    if !manifest::valid_id(id) {
        return Err(format!("invalid panel id {id:?}"));
    }
    let root = manifest::root();
    let dir = manifest::panel_dir(&root, id);
    if !dir.is_dir() {
        return Err(format!("panel {id} does not exist"));
    }
    if let Err(error) = server::unload(id) {
        tracing::warn!(
            event = "panel_remove_unload_failed",
            panel = id,
            %error,
            "FutureOS: could not unload the panel from the shared service before removing it"
        );
    }
    let mut report = RemoveReport {
        id: id.to_string(),
        directory: dir.to_string_lossy().into_owned(),
        ..Default::default()
    };

    // Tasks first: a tick must not fire against a half-deleted panel.
    report.tasks_deleted = remove_tasks(id, &dir);

    // The directory is also a workspace row; delete the workspace and every
    // conversation in it with the same cleanup path the workspace list uses.
    // A home without a desktop store (pure CLI use) has no workspace row to
    // remove; the rest of the cleanup still runs.
    let workspace = match store::find_workspace_by_path(&dir) {
        Ok(workspace) => workspace,
        Err(error) => {
            tracing::warn!(
                event = "panel_remove_workspace_lookup_failed",
                panel = id,
                %error,
                "FutureOS: could not look up a panel's workspace before removing it"
            );
            None
        }
    };
    if let Some(workspace) = workspace {
        let threads: Vec<_> = store::list_threads()
            .map_err(|error| error.to_string())?
            .into_iter()
            .filter(|thread| thread.workspace_id == workspace.id)
            .collect();
        for thread in &threads {
            if crate::events::has_presentation() {
                crate::events::publish(crate::events::Event::CloseThreadTerminals(&thread.id));
            }
            store::delete_thread(&thread.id).map_err(|error| error.to_string())?;
            report.conversations_deleted += 1;
        }
        crate::workspaces::delete_workspace(workspace.id.clone(), store::DeleteScope::Active)
            .await
            .map_err(|error| error.to_string())?;
        report.workspace_deleted = true;
    }

    let _ = state::forget(&root, id);
    remove_dir_with_retry(&dir)
        .await
        .map_err(|error| format!("{}: {error}", dir.display()))?;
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
/// panel behind.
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

/// Scheduled tasks that belong to the panel: a task whose working directory is
/// the panel (or inside it), or a command that names the panel directory (or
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
    fn a_new_panel_is_a_draft_until_the_agent_clears_it() {
        let _home = init("panel_draft");
        let dir = crate::panels::create("demo", "Demo", None).expect("create");
        let root = manifest::root();
        assert!(manifest::load(&root, "demo").expect("manifest").draft);
        assert!(manifest::scan(&root).expect("scan")[0].draft);

        let report = crate::panels::check("demo");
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
        let report = crate::panels::check("demo");
        assert!(report.ok, "{report:?}");
        assert!(!report.draft);
    }

    #[tokio::test]
    async fn removing_a_panel_takes_workspace_conversations_tasks_and_files() {
        let _home = init("panel_remove");
        let dir = crate::panels::create("demo", "Demo panel", None).expect("create");
        std::fs::write(dir.join("data").join("panel.db"), b"data").unwrap();
        let workspace = crate::panels::workspace::ensure_workspace("demo").expect("workspace");
        let dir_text = dir.to_string_lossy().into_owned();
        crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Build demo".into()),
            workspace_id: Some(workspace.id.clone()),
            workspace_path: Some(dir_text.clone()),
            workspace_name: Some("Demo panel".into()),
            agent_session_id: None,
        })
        .expect("thread");
        crate::tasks::service::create_task(command_task("panel fetch", &dir_text)).expect("task");
        let other = std::env::temp_dir().join(format!("futureos-other-{}", std::process::id()));
        std::fs::create_dir_all(&other).unwrap();
        crate::tasks::service::create_task(command_task("unrelated", &other.to_string_lossy()))
            .expect("other task");

        let report = remove("demo").await.expect("remove");
        assert_eq!(report.tasks_deleted, 1);
        assert!(report.workspace_deleted);
        assert_eq!(report.conversations_deleted, 1);
        assert!(!dir.exists(), "panel directory still exists");
        assert!(
            crate::store::list_workspaces()
                .unwrap()
                .iter()
                .all(|row| row.id != workspace.id),
            "workspace row survived"
        );
        assert!(crate::store::list_threads().unwrap().is_empty());
        let tasks = crate::tasks::service::list_tasks().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "unrelated");
        let _ = std::fs::remove_dir_all(&other);
    }
}
