//! Tests for the Fusion command handlers.

use crate::test_support::TestHome;

use crate::rpc::commands::test_support::*;
use crate::rpc::handle_command_internal;

/// `get_fusion_status` is the only way a client learns whether Fusion is on,
/// which models a panel would consult and which policy versions the answer was
/// built against. It reads the session store's identity and the Fusion store's
/// settings, so the assertion is against those two sources rather than against
/// literals: a status that drifted from the store it describes is the bug this
/// guards.
#[test]
fn get_fusion_status_reports_the_database_panel_and_policy_versions() {
    let _home = TestHome::new();
    let state = make_app_state();

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_fusion_status"),
    ));
    assert_eq!(resp["success"], true, "{resp}");
    let data = &resp["data"];

    // The store's own settings, read the same way the handler reads them.
    let settings = future_fusion::Store::open(&crate::utils::future_home())
        .expect("open the fusion store")
        .settings()
        .expect("read fusion settings");
    assert_eq!(data["enabled"], settings.enabled, "{resp}");
    let panel: Vec<&str> = data["panel_models"]
        .as_array()
        .expect("panel_models is an array")
        .iter()
        .map(|model| model.as_str().expect("panel model is a string"))
        .collect();
    let expected: Vec<&str> = settings
        .configuration
        .panel
        .iter()
        .map(|role| role.model.as_str())
        .collect();
    assert_eq!(panel, expected, "{resp}");
    assert_eq!(
        data["moderator_model"], settings.configuration.moderator.model,
        "{resp}"
    );

    // `<database id>:<restore generation>` names the database the answer
    // describes; a restore must move it, or the client would read the status of
    // a database that no longer exists.
    let identity = state
        .session_manager
        .storage()
        .expect("session storage")
        .storage_identity()
        .expect("storage identity");
    assert_eq!(
        data["database_id"].as_str().expect("database_id"),
        format!("{}:{}", identity.database_id, identity.restore_generation)
    );

    // The four policy versions are the crate's constants, not a copy of them.
    assert_eq!(
        data["context_budget_version"],
        future_fusion::CONTEXT_POLICY_VERSION
    );
    assert_eq!(
        data["generation_policy_version"],
        future_fusion::GENERATION_POLICY_VERSION
    );
    assert_eq!(
        data["input_policy_version"],
        future_fusion::INPUT_POLICY_VERSION
    );
    assert_eq!(
        data["resilience_policy_version"],
        future_fusion::RESILIENCE_POLICY_VERSION
    );

    // The instance and revision let a client tell a stale cached panel from a
    // fresh one after the agent restarts or its configuration is rewritten.
    assert_eq!(data["agent_instance_id"], state.agent_instance_id);
    assert_eq!(
        data["config_revision"],
        state.control_plane.current_config_revision()
    );
    assert!(data["available"].is_boolean(), "{resp}");
}

/// A session store that cannot name itself makes the whole status unresolvable:
/// the answer would have to invent a database id, and a client that cached it
/// would consult a database that may not be the one it is talking to.
#[test]
fn get_fusion_status_fails_when_the_session_store_cannot_be_read() {
    let _home = TestHome::new();
    let dir = test_session_dir();
    std::fs::create_dir_all(dir.join("agent.db")).unwrap();
    let state = make_app_state_with(
        dir,
        std::sync::Arc::new(crate::runtime::GlobalQueueBudget::defaults()),
    );

    let resp = parse_response(&handle_command_internal(
        &state,
        make_cmd("get_fusion_status"),
    ));
    assert_eq!(resp["success"], false, "{resp}");
    assert!(resp["error"].is_string(), "{resp}");
}
