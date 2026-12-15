//! A panel's directory is also its FutureOS workspace.
//!
//! Each panel directory under `~/.future/panels/<id>` is a user workspace (one
//! `workspaces` row keyed by its path) and a Git repository, so a conversation
//! about that panel runs with the panel's own files as its working directory
//! and its edits can be reviewed as a diff.

use std::path::Path;

use crate::store;

use super::{git, manifest};

/// Stored on the workspace row so it is recognisable among the user's own
/// directories.
pub const WORKSPACE_DESCRIPTION: &str = "FutureOS 面板";

/// The workspace row behind `id`, creating the Git repository and the row when
/// they do not exist yet. Reopening an existing panel returns the same row.
pub fn ensure_workspace(id: &str) -> Result<store::WorkspaceRecord, String> {
    if !manifest::valid_id(id) {
        return Err(format!("invalid panel id {id:?}"));
    }
    let root = manifest::root();
    let dir = manifest::panel_dir(&root, id);
    if !dir.is_dir() {
        return Err(format!("panel {id} does not exist"));
    }
    if let Err(error) = git::ensure_repo(&dir) {
        // A missing or failing git binary must not make the panel unusable;
        // the workspace row is still worth creating so conversations can run.
        tracing::warn!(
            event = "panel_git_init_failed",
            panel = id,
            %error,
            "FutureOS: could not initialise the panel Git repository"
        );
    }
    // Already a workspace: return the row without opening a write transaction
    // or marking the phone's workspace catalog dirty. This runs on every app
    // launch for every panel, so the read path is the common one.
    if let Ok(Some(existing)) = store::find_workspace_by_path(&dir) {
        return Ok(existing);
    }
    let title = manifest::load(&root, id)
        .map(|manifest| manifest.title)
        .unwrap_or_else(|_| id.to_string());
    store::create_workspace(store::CreateWorkspaceInput {
        name: Some(title),
        path: dir.to_string_lossy().into_owned(),
        description: Some(WORKSPACE_DESCRIPTION.to_string()),
        create_directory: Some(false),
    })
    .map_err(|error| error.to_string())
}

/// Give every panel its repository and workspace row. Best effort by design:
/// one broken panel must not stop the others from being prepared. Called when
/// panels are applied on launch and when the switch is turned on.
pub fn ensure_all() {
    let root = manifest::root();
    let panels = match manifest::scan(&root) {
        Ok(panels) => panels,
        Err(error) => {
            tracing::warn!(
                event = "panel_workspace_scan_failed",
                %error,
                "FutureOS: could not scan panels for workspace setup"
            );
            return;
        }
    };
    for panel in panels {
        let dir = manifest::panel_dir(&root, &panel.id);
        if let Err(error) = git::ensure_repo(&dir) {
            tracing::warn!(
                event = "panel_git_init_failed",
                panel = %panel.id,
                %error,
                "FutureOS: could not initialise the panel Git repository"
            );
            continue;
        }
        if let Err(error) = ensure_workspace(&panel.id) {
            tracing::warn!(
                event = "panel_workspace_failed",
                panel = %panel.id,
                %error,
                "FutureOS: could not create the panel workspace"
            );
        }
    }
}

/// Ensure the workspace row and repository for one panel directory that is not
/// necessarily under the current [`manifest::root`] (testing and setup use).
pub fn ensure_workspace_at(root: &Path, id: &str) -> Result<bool, String> {
    let dir = manifest::panel_dir(root, id);
    if !dir.is_dir() {
        return Err(format!("panel {id} does not exist"));
    }
    git::ensure_repo(&dir)
}
