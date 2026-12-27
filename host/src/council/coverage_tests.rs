//! Cross-module tests. The profile server and the Agent are test fixtures;
//! account checks, request handling, SQLite and the wire codecs are real.
use super::*;
use crate::auth_store;
use crate::remote::test_support::MockPlatform;
use crate::test_support::agent::{get_state_payload, mock_agent, MockAgentGuard, Reply, TestHome};

mod badge;
mod create;
mod decider;
mod discovery;
mod handoff;
mod reviewer_flow;
mod transitions;

#[tokio::test]
async fn malformed_envelopes_are_rejected_before_account_discovery() {
    for input in [
        Value::Null,
        json!({"op":"status","text":"x".repeat(128 * 1024)}),
        json!({"op":"status\n"}),
    ] {
        assert_eq!(local(input.clone()).await.unwrap_err().to_string(), INVALID);
        assert_eq!(remote(input).await.unwrap_err().to_string(), INVALID);
    }
}

async fn profile(server: &MockPlatform, key: &str, status: u16, body: Value) -> Result<Value> {
    auth_store::set_future_login(key, &format!("{}/api", server.url())).unwrap();
    server.push("/client/v1/account/profile", status, body);
    request(json!({"op":"status"}), true).await
}

async fn login() -> String {
    let server = MockPlatform::start().await;
    let view = profile(
        &server,
        "test-login",
        200,
        json!({"user_id":"test","email":""}),
    )
    .await
    .unwrap();
    assert_eq!(view["enabled"], false);
    field(&view, "scopeId").unwrap().into()
}

fn session(mock: &MockAgentGuard) {
    mock.default_data("list_models",json!({"models":[{"provider":"future","id":"test","label":"Test","supportsImages":false,"thinkingLevel":"default","contextWindow":1000,"isDefault":true,"recommended":false}],"defaultModel":"future/test","isScoped":false}));
    mock.default_data("list_sessions",json!({"sessions":[{"id":"s","cwd":".","model":"future/test","sessionName":"Orders","queryCount":1,"isStreaming":false,"updatedAtMs":123}]}));
    mock.default_data("get_session_presence",json!({"databaseId":"test-agent-database","restoreGeneration":"test-generation","sessions":[{"sessionId":"s","status":"present","revision":7}]}));
    mock.default_data("get_state", idle());
    mock.default_data(
        "get_session_entries",
        json!({"entries":[],"total":0,"nextOffset":0,"hasMore":false}),
    );
}

fn idle() -> Value {
    let mut state = get_state_payload("s", false);
    state["permissionLevel"] = "workspace".into();
    state["sandboxTier"] = "manual".into();
    state
}

async fn send(scope: &str, mut input: Value) -> Result<Value> {
    input["scopeId"] = scope.into();
    request(input, false).await
}

async fn enable(scope: &str) -> Value {
    let view = send(
        scope,
        json!({"op":"enable","enabled":true,"requestId":"on"}),
    )
    .await
    .unwrap();
    assert_eq!(view["enabled"], true);
    assert_eq!(view["receipt"]["status"], "saved");
    view
}

#[tokio::test]
async fn profile_failure_is_not_signed_out_and_unverified_email_never_owns_a_scope() {
    let _home = TestHome::new("council-identity");
    let server = MockPlatform::start().await;
    let off = remote(json!({"op":"status"})).await.unwrap();
    assert_eq!(off["signedIn"], false);
    assert_eq!(
        local(json!({"op":"snapshot"}))
            .await
            .unwrap_err()
            .to_string(),
        "COUNCIL_AUTH_REQUIRED"
    );
    assert_eq!(
        profile(&server, "expired", 401, json!({})).await.unwrap(),
        off
    );
    for (status, body) in [
        (503, json!({"message":"internal detail"})),
        (200, json!({"email":"unverified@example.invalid"})),
        (200, json!({"email":" ","email_verified":true})),
    ] {
        assert_eq!(
            profile(&server, "invalid", status, body).await.unwrap_err(),
            "COUNCIL_AUTH_UNAVAILABLE"
        );
    }
    let valid = profile(
        &server,
        "valid",
        200,
        json!({"email":"Test@example.invalid","email_verified":true}),
    )
    .await
    .unwrap();
    assert_eq!(valid["signedIn"], true);
    assert!(!valid.to_string().contains("example.invalid"));
    let account = account::verified().await.unwrap().unwrap();
    assert!(
        !account.path.exists(),
        "status must not provision a database"
    );
    auth_store::clear_future_key().unwrap();
    assert_eq!(local(json!({"op":"status"})).await.unwrap(), off);
    assert_eq!(account.check().unwrap_err(), SCOPE);
    assert!(!account.path.exists());
}

#[tokio::test]
async fn a_remote_snapshot_cannot_be_completed_after_forgetting_or_reenabling() {
    let _home = TestHome::new("council-page-token");
    let mock = mock_agent();
    session(&mock);
    let scope = login().await;
    let enabled = enable(&scope).await;
    let token = field(&enabled, "_councilPageEpoch").unwrap();
    assert!(page_current(&scope, token).await);
    assert!(!page_current("another-scope", token).await);
    let saved = send(
        &scope,
        json!({"op":"saveEntry","kind":"idea","requestId":"idea","text":"Private draft"}),
    )
    .await
    .unwrap();
    let id = field(&saved["receipt"], "entryId").unwrap();
    let forgotten = send(
        &scope,
        json!({"op":"forgetEntry","projectId":"","requestId":"forget","id":id,"revision":1}),
    )
    .await
    .unwrap();
    assert!(!page_current(&scope, token).await);
    let next = field(&forgotten, "_councilPageEpoch").unwrap();
    assert!(page_current(&scope, next).await);
    send(
        &scope,
        json!({"op":"enable","requestId":"disable","enabled":false}),
    )
    .await
    .unwrap();
    assert!(!page_current(&scope, next).await);
    let reopened = send(
        &scope,
        json!({"op":"enable","requestId":"enable-again","enabled":true}),
    )
    .await
    .unwrap();
    assert!(!page_current(&scope, next).await);
    let fresh = field(&reopened, "_councilPageEpoch").unwrap();
    assert!(page_current(&scope, fresh).await);
    auth_store::clear_future_key().unwrap();
    assert!(!page_current(&scope, fresh).await);
}

#[tokio::test]
async fn rotating_login_disarms_the_previous_owner_and_rejects_stale_device_requests() {
    let _home = TestHome::new("council-rotate");
    let mock = mock_agent();
    session(&mock);
    let server = MockPlatform::start().await;
    let user = json!({"user_id":"same-account","email":""});
    let first = profile(&server, "first", 200, user.clone()).await.unwrap();
    let scope = field(&first, "scopeId").unwrap();
    assert_eq!(
        send(scope, json!({"op":"snapshot"})).await.unwrap_err(),
        DISABLED
    );
    let view = enable(scope).await;
    assert_eq!(view["sessions"][0]["status"], "idle");
    let prior = account::verified().await.unwrap().unwrap();
    let second = profile(&server, "second", 200, user).await.unwrap();
    assert_ne!(second["scopeId"], scope);
    assert_eq!(second["enabled"], false);
    assert_eq!(prior.check().unwrap_err(), SCOPE);
    assert_eq!(
        send(
            scope,
            json!({"op":"enable","enabled":true,"requestId":"retry"})
        )
        .await
        .unwrap_err(),
        SCOPE
    );
    let scope = field(&second, "scopeId").unwrap();
    send(
        scope,
        json!({"op":"enable","requestId":"resume","enabled":true}),
    )
    .await
    .unwrap();
    assert_eq!(
        remote(json!({"op":"status"})).await.unwrap()["enabled"],
        true
    );
    let off = send(
        scope,
        json!({"op":"enable","requestId":"stop","enabled":false}),
    )
    .await
    .unwrap();
    assert_eq!(off["sessions"], json!([]));
    assert_eq!(off["receipt"]["status"], "saved");
    send(
        scope,
        json!({"op":"enable","requestId":"again","enabled":true}),
    )
    .await
    .unwrap();
    sign_out().await;
    assert!(!enabled(&open(&prior.path).unwrap()).unwrap());
    assert!(mock.requests_of("prompt").is_empty());
    assert_eq!(
        server.requests().len(),
        2,
        "one profile request per credential"
    );
    sign_out().await;
}

#[tokio::test]
async fn legacy_enabled_ledger_without_a_login_binding_requires_fresh_consent() {
    let _home = TestHome::new("council-legacy-login");
    let server = MockPlatform::start().await;
    let body = json!({"user_id":"legacy","email":""});
    let first = profile(&server, "old", 200, body.clone()).await.unwrap();
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    sign_out().await;
    let mut db = ledger::open(&who.path).unwrap();
    mutate(&mut db, |tx| {
        ledger::apply(
            tx,
            &json!({"op":"enable","requestId":"legacy","enabled":true}),
        )
    })
    .unwrap();
    assert!(enabled(&db).unwrap());
    let next = profile(&server, "new", 200, body).await.unwrap();
    assert_ne!(next["scopeId"], first["scopeId"]);
    assert_eq!(next["enabled"], false);
    assert!(!enabled(&db).unwrap());
    sign_out().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_replaced_ledger_is_never_followed_on_enable_or_reauthentication() {
    let home = TestHome::new("council-symlink");
    let server = MockPlatform::start().await;
    let body = json!({"user_id":"local","email":""});
    let first = profile(&server, "first", 200, body.clone()).await.unwrap();
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let other = home.path().join("unrelated.db");
    std::fs::write(&other, b"untouched").unwrap();
    std::os::unix::fs::symlink(&other, &who.path).unwrap();
    assert_eq!(
        send(
            field(&first, "scopeId").unwrap(),
            json!({"op":"enable","enabled":true,"requestId":"try"})
        )
        .await
        .unwrap_err(),
        STORAGE
    );
    sign_out().await;
    assert_eq!(
        profile(&server, "next", 200, body).await.unwrap_err(),
        STORAGE
    );
    assert_eq!(std::fs::read(&other).unwrap(), b"untouched");
}

#[tokio::test]
async fn malformed_auth_and_damaged_storage_never_leave_a_reusable_cached_login() {
    let _home = TestHome::new("council-bad-login");
    let server = MockPlatform::start().await;
    let user = json!({"user_id":"local","email":""});
    let first = profile(&server, "first", 200, user.clone()).await.unwrap();
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    std::fs::write(&who.path, b"not a ledger").unwrap();
    sign_out().await;
    std::fs::remove_file(&who.path).unwrap();
    let next = profile(&server, "first", 200, user).await.unwrap();
    assert_ne!(next["scopeId"], first["scopeId"]);
    sign_out().await;
    std::fs::write(auth_store::auth_json_path().unwrap(), b"{").unwrap();
    assert_eq!(
        request(json!({"op":"status"}), true).await.unwrap_err(),
        "COUNCIL_AUTH_UNAVAILABLE"
    );
}
