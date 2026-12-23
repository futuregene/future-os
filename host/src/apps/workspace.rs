//! The single FutureOS apps workspace.
//!
//! Every app directory under the apps root is a subdirectory of one Git-backed
//! FutureOS workspace (`~/.future/apps`): the starter and user apps share one
//! repository, one `AGENTS.md`, and a `shared/` directory for common components.
//! Modification conversations run from the root and are told which app
//! subdirectory to touch.

use std::path::{Path, PathBuf};

use crate::store;

use super::{git, manifest};

/// Stored on the workspace row so it is recognisable among the user's own
/// directories.
pub const WORKSPACE_DESCRIPTION: &str = "FutureOS 应用";
pub const WORKSPACE_NAME: &str = "应用";
const AGENTS_MD: &str = include_str!("workspace_agents.md");
const SHARED_README: &str = include_str!("workspace_shared_readme.md");
const SHARED_RENDER_BUDGET_JS: &str = include_str!("workspace_render_budget.js");
const SHARED_CHUNKED_RESPONSE_TS: &str = include_str!("workspace_chunked_response.ts");
const SHARED_CHUNKED_FETCH_JS: &str = include_str!("workspace_chunked_fetch.js");
const SHARED_APP_LIFECYCLE_JS: &str = include_str!("workspace_app_lifecycle.js");
const SHARED_APP_LIFECYCLE_V1_JS: &str = include_str!("workspace_app_lifecycle_v1.js");
const SHARED_APP_QUERY_JS: &str = include_str!("workspace_app_query.js");
const SHARED_APP_UI_JS: &str = include_str!("workspace_app_ui.js");
const SHARED_APP_CHART_JS: &str = include_str!("workspace_app_chart.js");
const SHARED_APP_TABLE_JS: &str = include_str!("workspace_app_table.js");
const SHARED_APP_FORM_JS: &str = include_str!("workspace_app_form.js");
const SHARED_APP_STORAGE_JS: &str = include_str!("workspace_app_storage.js");
const SHARED_APP_TASKS_JS: &str = include_str!("workspace_app_tasks.js");
const SHARED_APP_DIAGNOSTICS_JS: &str = include_str!("workspace_app_diagnostics.js");

fn write_if_missing(path: &Path, contents: &str) -> Result<(), String> {
    if path.is_file() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    std::fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

/// Install a shared file, upgrading only copies that are byte-for-byte one of
/// the versions FutureOS previously shipped. User edits stay untouched.
fn write_if_missing_or_shipped(
    path: &Path,
    contents: &str,
    previous: &[&str],
) -> Result<(), String> {
    if path.is_file() {
        let Ok(existing) = std::fs::read_to_string(path) else {
            return Ok(());
        };
        let existing = existing.replace("\r\n", "\n");
        if previous
            .iter()
            .any(|old| old.replace("\r\n", "\n") == existing)
        {
            std::fs::write(path, contents)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        }
        return Ok(());
    }
    write_if_missing(path, contents)
}

/// The single workspace directory for all apps under `root`.
pub fn workspace_dir(root: &Path) -> PathBuf {
    root.to_path_buf()
}

/// Write the shared workspace files and initialise the one Git repository.
/// Returns `true` when a repository was created, `false` when it existed.
pub fn prepare_root(root: &Path) -> Result<bool, String> {
    std::fs::create_dir_all(root).map_err(|error| format!("{}: {error}", root.display()))?;
    write_if_missing(&root.join("AGENTS.md"), AGENTS_MD)?;
    write_if_missing(&root.join("shared").join("README.md"), SHARED_README)?;
    write_if_missing(
        &root.join("shared").join("render-budget.js"),
        SHARED_RENDER_BUDGET_JS,
    )?;
    write_if_missing(
        &root.join("shared").join("chunked-response.ts"),
        SHARED_CHUNKED_RESPONSE_TS,
    )?;
    write_if_missing(
        &root.join("shared").join("chunked-fetch.js"),
        SHARED_CHUNKED_FETCH_JS,
    )?;
    write_if_missing_or_shipped(
        &root.join("shared").join("app-lifecycle.js"),
        SHARED_APP_LIFECYCLE_JS,
        &[SHARED_APP_LIFECYCLE_V1_JS],
    )?;
    write_if_missing(
        &root.join("shared").join("app-query.js"),
        SHARED_APP_QUERY_JS,
    )?;
    write_if_missing(&root.join("shared").join("app-ui.js"), SHARED_APP_UI_JS)?;
    write_if_missing(
        &root.join("shared").join("app-chart.js"),
        SHARED_APP_CHART_JS,
    )?;
    write_if_missing(
        &root.join("shared").join("app-table.js"),
        SHARED_APP_TABLE_JS,
    )?;
    write_if_missing(&root.join("shared").join("app-form.js"), SHARED_APP_FORM_JS)?;
    write_if_missing(
        &root.join("shared").join("app-storage.js"),
        SHARED_APP_STORAGE_JS,
    )?;
    write_if_missing(
        &root.join("shared").join("app-tasks.js"),
        SHARED_APP_TASKS_JS,
    )?;
    write_if_missing(
        &root.join("shared").join("app-diagnostics.js"),
        SHARED_APP_DIAGNOSTICS_JS,
    )?;
    git::ensure_repo(root)
}

/// Fold legacy per-app workspace rows into the shared root workspace so the
/// sidebar lists one workspace instead of one per app. Best effort.
fn migrate_legacy_workspaces(root: &Path, target: &store::WorkspaceRecord) {
    let Ok(rows) = store::list_workspaces() else {
        return;
    };
    let root_canonical = std::fs::canonicalize(root).ok();
    let root_path = store::normalize_workspace_path(root);
    for row in rows {
        if row.id == target.id || row.kind != "user" {
            continue;
        }
        if row.description.as_deref() != Some(WORKSPACE_DESCRIPTION) {
            continue;
        }
        let path = Path::new(&row.path);
        let direct_child = match &root_canonical {
            Some(canonical) => std::fs::canonicalize(path)
                .ok()
                .and_then(|candidate| candidate.parent().map(Path::to_path_buf))
                .is_some_and(|parent| parent == *canonical),
            None => path.parent() == Some(root_path.as_path()),
        };
        if !direct_child {
            continue;
        }
        if let Err(error) = store::fold_workspace_into(&row.id, &target.id) {
            tracing::warn!(
                event = "app_workspace_migration_failed",
                workspace = %row.id,
                %error,
                "FutureOS: could not fold a legacy app workspace into the shared workspace"
            );
        }
    }
}

/// The shared workspace row behind the apps root, creating its files, Git
/// repository and row when they do not exist yet.
pub fn ensure_workspace_root(root: &Path) -> Result<store::WorkspaceRecord, String> {
    prepare_root(root)?;
    let workspace = match store::find_workspace_by_path(root) {
        Ok(Some(existing)) => existing,
        Ok(None) | Err(_) => store::create_workspace(store::CreateWorkspaceInput {
            name: Some(WORKSPACE_NAME.to_string()),
            path: root.to_string_lossy().into_owned(),
            description: Some(WORKSPACE_DESCRIPTION.to_string()),
            create_directory: Some(false),
        })
        .map_err(|error| error.to_string())?,
    };
    migrate_legacy_workspaces(root, &workspace);
    Ok(workspace)
}

/// The shared workspace row used to modify `id`. Reopening an existing app
/// returns the same row; `id` still has to be an existing app.
pub fn ensure_workspace(id: &str) -> Result<store::WorkspaceRecord, String> {
    if !manifest::valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    let dir = manifest::app_dir(&root, id);
    if !dir.is_dir() {
        return Err(format!("app {id} does not exist"));
    }
    ensure_workspace_root(&root)
}

/// Prepare the shared workspace. Best effort by design: one broken app or a
/// missing store must not stop the others from being listed.
pub fn ensure_all() {
    let root = manifest::root();
    if let Err(error) = prepare_root(&root) {
        tracing::warn!(
            event = "app_workspace_prepare_failed",
            %error,
            "FutureOS: could not prepare the shared apps workspace"
        );
    }
    if let Err(error) = ensure_workspace_root(&root) {
        tracing::warn!(
            event = "app_workspace_failed",
            %error,
            "FutureOS: could not create the shared apps workspace"
        );
    }
}

/// Ensure the shared workspace repository for a test/setup root. Returns
/// whether the repository was created by this call.
pub fn ensure_workspace_at(root: &Path, id: &str) -> Result<bool, String> {
    let dir = manifest::app_dir(root, id);
    if !dir.is_dir() {
        return Err(format!("app {id} does not exist"));
    }
    prepare_root(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_store::test_support::HomeGuard;

    #[test]
    fn apps_share_one_workspace_repository_and_shared_files() {
        let _home = HomeGuard::new("apps-unified-workspace");
        crate::store::initialize_app_store().expect("init store");
        let first = crate::apps::create("first-app", "First", None).expect("create first");
        let _second = crate::apps::create("second-app", "Second", None).expect("create second");
        assert!(first.starts_with(manifest::root()));

        let a = ensure_workspace("first-app").expect("workspace a");
        let b = ensure_workspace("second-app").expect("workspace b");
        assert_eq!(a.id, b.id, "every app shares one workspace row");
        assert_eq!(a.name, WORKSPACE_NAME);
        let root = manifest::root();
        assert!(root.join("AGENTS.md").is_file());
        assert!(root.join("shared").join("README.md").is_file());
        assert!(root.join("shared").join("render-budget.js").is_file());
        assert!(root.join("shared").join("chunked-response.ts").is_file());
        assert!(root.join("shared").join("chunked-fetch.js").is_file());
        assert!(root.join("shared").join("app-lifecycle.js").is_file());
        assert!(root.join("shared").join("app-query.js").is_file());
        let readme = std::fs::read_to_string(root.join("shared").join("README.md")).unwrap();
        assert!(
            readme.contains("app-lifecycle.js"),
            "shared README lists app-lifecycle.js"
        );
        assert!(
            readme.contains("app-query.js"),
            "shared README lists app-query.js"
        );
        assert!(root.join(".git").exists(), "one root Git repository");
        assert!(!root.join("first-app").join(".git").exists());
        assert!(!root.join("second-app").join(".git").exists());

        let output = std::process::Command::new("git")
            .args(["-C", &root.to_string_lossy(), "ls-files"])
            .output()
            .expect("git ls-files");
        let tracked = String::from_utf8_lossy(&output.stdout);
        assert!(tracked.contains("AGENTS.md"), "{tracked}");
        assert!(tracked.contains("shared/README.md"), "{tracked}");
        assert!(tracked.contains("shared/render-budget.js"), "{tracked}");
        assert!(tracked.contains("shared/chunked-response.ts"), "{tracked}");
        assert!(tracked.contains("shared/chunked-fetch.js"), "{tracked}");
        assert!(tracked.contains("shared/app-lifecycle.js"), "{tracked}");
        assert!(tracked.contains("shared/app-query.js"), "{tracked}");
        assert!(tracked.contains("shared/app-ui.js"), "{tracked}");
        assert!(tracked.contains("shared/app-chart.js"), "{tracked}");
        assert!(tracked.contains("shared/app-table.js"), "{tracked}");
        assert!(tracked.contains("shared/app-form.js"), "{tracked}");
        assert!(tracked.contains("shared/app-storage.js"), "{tracked}");
        assert!(tracked.contains("shared/app-tasks.js"), "{tracked}");
        assert!(tracked.contains("shared/app-diagnostics.js"), "{tracked}");
        assert!(tracked.contains("first-app/app.json"), "{tracked}");
        assert!(tracked.contains("second-app/app.json"), "{tracked}");
    }

    #[test]
    fn shared_files_do_not_overwrite_user_edits() {
        let _home = HomeGuard::new("apps-shared-preserve");
        crate::store::initialize_app_store().expect("init store");
        let root = manifest::root();
        prepare_root(&root).expect("prepare");
        let lifecycle = root.join("shared").join("app-lifecycle.js");
        assert!(lifecycle.is_file());
        let query = root.join("shared").join("app-query.js");
        assert!(query.is_file());
        let customized = "// user customized lifecycle\n";
        std::fs::write(&lifecycle, customized).expect("edit shared file");
        let customized_query = "// user customized query\n";
        std::fs::write(&query, customized_query).expect("edit shared query file");
        prepare_root(&root).expect("prepare again");
        assert_eq!(std::fs::read_to_string(&lifecycle).unwrap(), customized);
        assert_eq!(std::fs::read_to_string(&query).unwrap(), customized_query);
    }

    #[test]
    fn shipped_lifecycle_sdk_upgrades_without_overwriting_custom_edits() {
        let _home = HomeGuard::new("apps-shared-lifecycle-upgrade");
        crate::store::initialize_app_store().expect("init store");
        let root = manifest::root();
        prepare_root(&root).expect("prepare");
        let lifecycle = root.join("shared").join("app-lifecycle.js");

        std::fs::write(&lifecycle, SHARED_APP_LIFECYCLE_V1_JS).expect("install shipped v1");
        prepare_root(&root).expect("upgrade shipped copy");
        assert_eq!(
            std::fs::read_to_string(&lifecycle).unwrap(),
            SHARED_APP_LIFECYCLE_JS,
            "an unedited copy from the previous release receives state-flush support"
        );

        let customized = "// user changed the shared lifecycle helper\n";
        std::fs::write(&lifecycle, customized).expect("customize lifecycle");
        prepare_root(&root).expect("preserve custom copy");
        assert_eq!(std::fs::read_to_string(&lifecycle).unwrap(), customized);
    }

    #[test]
    fn shared_query_sdk_contract_tests_pass() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/apps");
        let output = std::process::Command::new("node")
            .arg("--test")
            .arg(root.join("workspace_app_query.test.mjs"))
            .arg(root.join("workspace_app_lifecycle_host.test.mjs"))
            .stdin(std::process::Stdio::null())
            .output();
        let output = match output {
            Ok(output) => output,
            // Nodes are part of the app runtime, but skip cleanly on a bare dev box.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => panic!("run node query SDK tests: {error}"),
        };
        assert!(
            output.status.success(),
            "query SDK tests failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn legacy_per_app_workspaces_fold_into_the_shared_workspace() {
        let _home = HomeGuard::new("apps-workspace-migration");
        crate::store::initialize_app_store().expect("init store");
        crate::apps::create("alpha", "Alpha", None).expect("create alpha");
        let root = manifest::root();
        let alpha_dir = manifest::app_dir(&root, "alpha");
        let legacy = crate::store::create_workspace(crate::store::CreateWorkspaceInput {
            name: Some("Alpha".into()),
            path: alpha_dir.to_string_lossy().into_owned(),
            description: Some(WORKSPACE_DESCRIPTION.into()),
            create_directory: Some(false),
        })
        .expect("legacy workspace");
        let thread = crate::store::create_thread(crate::store::CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Build alpha".into()),
            workspace_id: Some(legacy.id.clone()),
            workspace_path: Some(alpha_dir.to_string_lossy().into_owned()),
            workspace_name: Some("Alpha".into()),
            agent_session_id: None,
        })
        .expect("thread");

        let shared = ensure_workspace("alpha").expect("shared workspace");
        assert_ne!(shared.id, legacy.id);
        let workspaces = crate::store::list_workspaces().expect("list");
        assert!(workspaces.iter().all(|row| row.id != legacy.id));
        assert!(workspaces.iter().any(|row| row.id == shared.id));
        let reloaded = crate::store::get_thread(&thread.id)
            .expect("thread")
            .expect("exists");
        assert_eq!(reloaded.workspace_id, shared.id);
    }
}
