//! Workspace IPC adaptation for the shared application services.

use crate::store;

#[cfg_attr(feature = "gui", tauri::command)]
pub fn list_workspaces() -> Result<Vec<store::WorkspaceRecord>, crate::AppError> {
    future_host::workspaces::list_workspaces()
}

#[cfg_attr(feature = "gui", tauri::command)]
pub fn create_workspace(
    input: store::CreateWorkspaceInput,
) -> Result<store::WorkspaceRecord, crate::AppError> {
    future_host::workspaces::create_workspace(input)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub fn ensure_workspace_git(workspace_id: String) -> Result<bool, crate::AppError> {
    future_host::workspaces::ensure_workspace_git(workspace_id)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub fn get_or_create_chat_workspace(
    thread_id: String,
    title: Option<String>,
) -> Result<store::WorkspaceRecord, crate::AppError> {
    future_host::workspaces::get_or_create_chat_workspace(thread_id, title)
}

/// One workspace by id, whatever its kind — the open conversation's own
/// workspace, which the rail's user-only list never holds for a chat.
#[cfg_attr(feature = "gui", tauri::command)]
pub fn get_workspace(
    workspace_id: String,
) -> Result<Option<store::WorkspaceRecord>, crate::AppError> {
    future_host::workspaces::get_workspace(workspace_id)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub fn rename_workspace(
    input: store::RenameWorkspaceInput,
) -> Result<store::WorkspaceRecord, crate::AppError> {
    future_host::workspaces::rename_workspace(input)
}

#[cfg_attr(feature = "gui", tauri::command)]
pub fn pin_workspace(
    input: store::PinWorkspaceInput,
) -> Result<store::WorkspaceRecord, crate::AppError> {
    future_host::workspaces::pin_workspace(input)
}

/// Shelve a user workspace; refuses while any conversation inside is running.
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn archive_workspace(
    workspace_id: String,
) -> Result<store::WorkspaceRecord, crate::AppError> {
    future_host::workspaces::archive_workspace(workspace_id).await
}

#[cfg_attr(feature = "gui", tauri::command)]
pub fn restore_workspace(workspace_id: String) -> Result<store::WorkspaceRecord, crate::AppError> {
    future_host::workspaces::restore_workspace(workspace_id)
}

/// One page of the workspace list (`archived = true` is the archived view).
#[cfg_attr(feature = "gui", tauri::command)]
pub fn list_workspaces_page(
    archived: bool,
    cursor: Option<String>,
    limit: i64,
) -> Result<store::WorkspacesPage, crate::AppError> {
    future_host::workspaces::list_workspaces_page(archived, cursor, limit)
}

/// The pinned user workspaces, whole.
#[cfg_attr(feature = "gui", tauri::command)]
pub fn list_pinned_workspaces() -> Result<Vec<store::WorkspaceRecord>, crate::AppError> {
    future_host::workspaces::list_pinned_workspaces()
}

#[cfg_attr(feature = "gui", tauri::command)]
pub async fn delete_workspace(
    workspace_id: String,
    delete_scope: Option<String>,
) -> Result<store::WorkspaceRecord, crate::AppError> {
    let scope = store::DeleteScope::parse(delete_scope.as_deref().unwrap_or_default());
    future_host::workspaces::delete_workspace(workspace_id, scope).await
}

/// What a workspace delete removes and what it keeps, for its confirmation.
#[cfg_attr(feature = "gui", tauri::command)]
pub fn workspace_delete_summary(
    workspace_id: String,
    delete_scope: Option<String>,
) -> Result<store::WorkspaceDeleteSummary, crate::AppError> {
    let scope = store::DeleteScope::parse(delete_scope.as_deref().unwrap_or_default());
    future_host::workspaces::delete_summary(workspace_id, scope)
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    #![allow(clippy::await_holding_lock)]
    use super::*;
    use crate::store::{CreateThreadInput, CreateWorkspaceInput, RenameWorkspaceInput};

    #[test]
    fn async_command_wrapper_rejects_malformed_body() {
        crate::commands::ipc_harness::assert_all_reject_bad_body(
            tauri::generate_handler![delete_workspace, archive_workspace],
            &["delete_workspace", "archive_workspace"],
        );
        // `delete_scope` is an `Option`, so the second argument is failed by a
        // wrong type rather than by a missing key — that is the `?` the macro
        // attributes to the attribute line.
        crate::commands::ipc_harness::assert_all_reject_bodies(
            tauri::generate_handler![delete_workspace],
            &[(
                "delete_workspace",
                serde_json::json!({ "workspaceId": "w", "deleteScope": 5 }),
            )],
        );
    }

    /// One round trip per command: the value each wrapper returns is the shared
    /// service's own record, so a forwarded argument that got dropped (or a
    /// record read from the wrong row) fails the assertion, and the two
    /// non-default answers — a non-git user workspace, and a chat workspace that
    /// already exists — are what proves the argument reached the service rather
    /// than a default being handed back.
    #[tokio::test]
    async fn every_workspace_command_forwards_its_arguments() {
        let _lock = crate::commands::agent_mock::mock_agent_lock();
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd_workspaces_wave");
        crate::store::initialize_app_store().expect("init store");
        // `delete_workspace` drains the agent delete outbox; without a mock the
        // drain settles its rows against an unreachable agent and returns.
        crate::commands::agent_mock::ensure_mock_agent();

        let root = std::env::temp_dir().join(format!("futureos-ws-{}", std::process::id()));
        let created = create_workspace(CreateWorkspaceInput {
            name: Some("Wave".into()),
            path: root.join("wave-ws").display().to_string(),
            description: Some("described".into()),
            create_directory: Some(true),
        })
        .expect("create workspace");
        assert_eq!(created.name, "Wave");
        assert_eq!(created.description.as_deref(), Some("described"));

        let listed = list_workspaces().expect("list");
        let ids: Vec<&str> = listed.iter().map(|ws| ws.id.as_str()).collect();
        assert!(ids.contains(&created.id.as_str()), "{listed:?}");

        // A plain directory is not a git repository, so the answer is the
        // *negative* one the wrapper must pass straight through.
        assert!(
            !ensure_workspace_git(created.id.clone()).expect("git probe"),
            "a fresh temp directory is not a git workspace"
        );

        let renamed = rename_workspace(RenameWorkspaceInput {
            workspace_id: created.id.clone(),
            name: "Renamed".into(),
        })
        .expect("rename");
        assert_eq!(renamed.id, created.id);
        assert_eq!(renamed.name, "Renamed");

        let pinned = pin_workspace(crate::store::PinWorkspaceInput {
            workspace_id: created.id.clone(),
            pinned: true,
        })
        .expect("pin");
        assert!(pinned.pinned);

        // The chat workspace is keyed by thread id: asking twice with a
        // different title must answer the same row, which is only true if the
        // thread id is forwarded rather than the title.
        let thread = crate::store::create_thread(CreateThreadInput {
            mode: "chat".into(),
            title: Some("Chat".into()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("create thread");
        let chat = get_or_create_chat_workspace(thread.id.clone(), Some("First".into()))
            .expect("chat workspace");
        let again = get_or_create_chat_workspace(thread.id.clone(), Some("Second".into()))
            .expect("existing chat workspace");
        assert_eq!(chat.id, again.id);
        assert_eq!(
            chat.kind, "temporary",
            "a chat workspace is the per-conversation scratch workspace"
        );

        let deleted = delete_workspace(created.id.clone(), None)
            .await
            .expect("delete workspace");
        assert_eq!(deleted.id, created.id);
        assert!(
            !list_workspaces()
                .expect("list after delete")
                .iter()
                .any(|ws| ws.id == created.id),
            "the deleted workspace is gone from the list"
        );
    }

    /// The rail's shelf surface and the delete confirmation. Every assertion is
    /// derived from an argument the caller passed — the id `get_workspace`
    /// looks up (including the chat scratch workspace the *list* never holds),
    /// the `limit` and `cursor` that decide a page's size and its successor,
    /// the `pinned` flag that selects the leading section, and the delete
    /// **scope**, which is the one argument whose two values produce different
    /// numbers on the same database.
    #[tokio::test]
    async fn the_shelf_page_and_summary_commands_forward_their_arguments() {
        let _lock = crate::commands::agent_mock::mock_agent_lock();
        let _home = crate::auth_store::test_support::HomeGuard::new("cmd_workspaces_shelf");
        crate::store::initialize_app_store().expect("init store");
        // `archive_workspace` asks the Agent which sessions are still streaming
        // before it refuses; an unreachable Agent answers "none".
        crate::commands::agent_mock::ensure_mock_agent();

        let root = std::env::temp_dir().join(format!("futureos-ws-shelf-{}", std::process::id()));
        let make = |name: &str| {
            create_workspace(CreateWorkspaceInput {
                name: Some(name.into()),
                path: root.join(name).display().to_string(),
                description: None,
                create_directory: Some(true),
            })
            .expect("create workspace")
        };
        let alpha = make("alpha");
        let beta = make("beta");

        // A chat's scratch workspace is a container, not a list item: only the
        // by-id read can answer for it.
        let thread = crate::store::create_thread(CreateThreadInput {
            mode: "chat".into(),
            title: Some("Chat".into()),
            workspace_id: None,
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("create thread");
        let scratch = get_or_create_chat_workspace(thread.id.clone(), None).expect("scratch");
        assert_eq!(
            get_workspace(scratch.id.clone())
                .expect("by id")
                .map(|ws| ws.kind),
            Some("temporary".to_string()),
            "the by-id read answers for the workspace the list leaves out"
        );
        assert!(
            !list_workspaces_page(false, None, 50)
                .expect("page")
                .workspaces
                .iter()
                .any(|ws| ws.id == scratch.id),
            "and the list still leaves it out — the read above is the by-id path"
        );
        assert!(
            get_workspace("ws_absent".into()).expect("absent").is_none(),
            "an unknown id answers None"
        );

        // `limit` decides the page's size and, because a row is left over, the
        // cursor that follows it; the cursor is what reaches the second row.
        let first_page = list_workspaces_page(false, None, 1).expect("first page");
        assert_eq!(first_page.workspaces.len(), 1, "the limit is forwarded");
        let cursor = first_page
            .next_cursor
            .expect("one row was left, so the page offers the cursor past it");
        let second_page = list_workspaces_page(false, Some(cursor), 10).expect("second page");
        assert_eq!(second_page.workspaces.len(), 1);
        assert_ne!(
            first_page.workspaces[0].id, second_page.workspaces[0].id,
            "the cursor is forwarded, not a fresh first page"
        );
        assert!(
            second_page.next_cursor.is_none(),
            "the list is exhausted, so there is no cursor past the second page"
        );

        // The leading section: exactly the workspace whose `pinned` was set.
        pin_workspace(crate::store::PinWorkspaceInput {
            workspace_id: alpha.id.clone(),
            pinned: true,
        })
        .expect("pin");
        let pinned = list_pinned_workspaces().expect("pinned");
        assert_eq!(
            pinned.iter().map(|ws| ws.id.as_str()).collect::<Vec<_>>(),
            vec![alpha.id.as_str()],
            "the pinned section is the flag's answer, whole"
        );
        assert!(
            !list_workspaces_page(false, None, 50)
                .expect("page after pin")
                .workspaces
                .iter()
                .any(|ws| ws.id == alpha.id),
            "and a pinned workspace leaves the paged list it leads"
        );

        // Shelve and unshelve: the two sides of the same id.
        let archived = archive_workspace(alpha.id.clone()).await.expect("archive");
        assert!(archived.archived_at.is_some(), "{archived:?}");
        let shelf = list_workspaces_page(true, None, 50).expect("shelf");
        assert!(
            shelf.workspaces.iter().any(|ws| ws.id == alpha.id),
            "the shelved workspace is on the shelf page"
        );
        let restored = restore_workspace(alpha.id.clone()).expect("restore");
        assert_eq!(restored.archived_at, None, "{restored:?}");
        assert!(
            !list_workspaces_page(true, None, 50)
                .expect("shelf after restore")
                .workspaces
                .iter()
                .any(|ws| ws.id == alpha.id),
            "and a restored workspace is off the shelf"
        );

        // The delete summary's numbers are decided by the **scope**: one live
        // and one shelved conversation, and each list takes its own half.
        let live = crate::store::create_thread(CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Live".into()),
            workspace_id: Some(beta.id.clone()),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("live thread");
        let shelved = crate::store::create_thread(CreateThreadInput {
            mode: "workspace".into(),
            title: Some("Shelved".into()),
            workspace_id: Some(beta.id.clone()),
            workspace_path: None,
            workspace_name: None,
            agent_session_id: None,
        })
        .expect("shelved thread");
        crate::store::archive_thread(&shelved.id).expect("archive thread");

        let from_list = workspace_delete_summary(beta.id.clone(), None).expect("summary");
        assert_eq!(from_list.deleted_threads, 1, "{from_list:?}");
        assert_eq!(from_list.kept_live_threads, 0, "{from_list:?}");
        assert_eq!(
            from_list.kept_archived_threads, 1,
            "the default scope takes the live half and keeps the shelved one: {from_list:?}"
        );
        let from_shelf =
            workspace_delete_summary(beta.id.clone(), Some("archived".into())).expect("summary");
        assert_eq!(from_shelf.deleted_threads, 1, "{from_shelf:?}");
        assert_eq!(
            from_shelf.kept_live_threads, 1,
            "the shelf scope takes the shelved half and keeps the live one: {from_shelf:?}"
        );
        assert_eq!(from_shelf.kept_archived_threads, 0, "{from_shelf:?}");
        assert!(
            live.id != shelved.id,
            "the two conversations the scopes disagree about are distinct"
        );
    }
}
