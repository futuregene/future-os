use super::*;
use crate::remote::test_support::{sign_in, MockPlatform};
use crate::test_support::agent::TestHome;

const MODEL: &str = "future/gpt-6.3-astra";
fn policy(mode: &str, revision: i64) -> Value {
    json!({"op":"setReviewPolicy","mode":mode,"projectId":"p","model":MODEL,"learn":true,"revision":revision,"dailyLimit":4,"nowMs":now(),"requestId":format!("save-{revision}")})
}
fn setup() -> Connection {
    let db = open(Path::new(":memory:")).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;INSERT INTO council_login VALUES(1,'scope',zeroblob(32));
        INSERT INTO council_projects VALUES('p',1,'Atlas','','','','delegate',0);
        INSERT INTO council_memberships VALUES('s','p');").unwrap();
    db
}

#[test]
fn opt_in_is_scoped_revisioned_and_does_not_survive_principal_changes() {
    let mut db = setup();
    assert_eq!(snapshot(&db, now()).unwrap()["reviewPolicy"]["mode"], "off");
    let mut req = policy("auto", 1);
    for (key, bad) in [
        ("mode", json!("all")),
        ("model", json!("codex-cli/gpt-6.3-astra")),
        ("dailyLimit", json!(31)),
        ("learn", json!("yes")),
        ("projectId", json!("gone")),
    ] {
        let mut r = req.clone();
        r[key] = bad;
        assert!(store(&mut db, &r, false).is_err());
    }
    store(&mut db, &req, true).unwrap();
    req["requestId"] = "late".into();
    assert_eq!(store(&mut db, &req, false).unwrap_err(), CONFLICT);
    assert!(!guidance(&db, "p").unwrap().is_empty());
    assert!(guidance(&db, "q").unwrap().is_empty());
    store(&mut db, &policy("off", 2), true).unwrap();
    assert!(guidance(&db, "p").unwrap().is_empty());
    store(&mut db, &policy("draft", 3), false).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=0;UPDATE council_settings SET enabled=1")
        .unwrap();
    assert_eq!(snapshot(&db, now()).unwrap()["reviewPolicy"]["mode"], "off");
    assert!(mutate(&mut db, |tx| apply(tx, &json!({"op":"fake","nowMs":1}))).is_err());
}

#[tokio::test]
async fn a_stale_or_signed_out_reviewer_never_uses_the_next_accounts_credential() {
    let _home = TestHome::new("review-stale");
    let server = MockPlatform::start().await;
    sign_in(server.url());
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"one","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    mutate(&mut db, |tx| account::remember(tx, &who)).unwrap();
    db.execute("UPDATE council_settings SET enabled=1", [])
        .unwrap();
    assert!(guard(&who, "gone").await.is_err());
    assert_eq!(server.requests().len(), 1);
    account::sign_out().await;
}

#[test]
fn forged_auto_flags_and_offline_feedback_never_grant_a_ticket() {
    let mut db = setup();
    let forged = json!({"op":"answer","sessionId":"s","requestId":"invented","questionId":"q","selectedIds":["short"],"automatic":true});
    assert_eq!(
        mutate(&mut db, |tx| authorize(
            tx,
            &forged,
            "r",
            Some("length"),
            Reply::Display,
            None
        ))
        .unwrap_err(),
        STALE
    );
    assert_eq!(
        mutate(&mut db, |tx| authorize(
            tx,
            &forged,
            "r",
            None,
            Reply::Display,
            None
        ))
        .unwrap_err(),
        STALE
    );
    assert_eq!(
        store(
            &mut db,
            &json!({"op":"stopReview","requestId":"stop","id":"unknown","nowMs":1}),
            true
        )
        .unwrap_err(),
        CONFLICT
    );
}
