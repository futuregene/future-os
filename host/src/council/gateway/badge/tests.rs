use super::*;
use crate::council::{open, store};
use std::path::Path;

#[test]
fn only_real_unsnoozed_runs_light_the_rail_and_rebinding_a_question_is_not_a_new_run() {
    let mut card = json!({"id":"s","status":"waiting","runId":"run","question":{"id":"one","title":"private","kind":"invitation"}});
    let notices = json!({"attention":[{"sessionId":"s","questionId":"other","untilMs":10}]});
    let result = keys(
        "a",
        &[
            card.clone(),
            json!({"status":"approval"}),
            json!({"status":"waiting"}),
            json!({"status":"waiting","question":{}}),
        ],
        &notices,
    )
    .unwrap();
    assert_eq!(result.len(), 1);
    assert!(!result[0].contains("private"));
    let session = std::slice::from_ref(&card);
    assert_ne!(keys("other", session, &notices).unwrap(), result);
    assert!(keys(
        "a",
        session,
        &json!({"attention":[{"sessionId":"s","questionId":"one","untilMs":12}]})
    )
    .unwrap()
    .is_empty());
    assert_eq!(
        keys(
            "a",
            session,
            &json!({"attention":[{"sessionId":"s","questionId":"one","untilMs":0}]})
        )
        .unwrap(),
        result
    );
    card["question"]["id"] = "two".into();
    assert_eq!(
        keys("a", std::slice::from_ref(&card), &notices).unwrap(),
        result
    );
    card["runId"] = "next".into();
    assert_ne!(keys("a", &[card], &notices).unwrap(), result);
}

#[test]
fn a_new_account_or_disable_cannot_reuse_the_old_epoch() {
    let _home = crate::test_support::agent::TestHome::new("council-badge-epoch");
    let mut db = open(Path::new(":memory:")).unwrap();
    store(
        &mut db,
        &json!({"op":"enable","enabled":true,"requestId":"enable","nowMs":now()}),
        true,
    )
    .unwrap();
    let epoch = page_epoch(&db).unwrap();
    let instant = Instant::now();
    publish("local", epoch.clone(), instant, vec!["one".to_string()]);
    publish("local", epoch, instant - Duration::from_secs(1), vec![]);
    assert_eq!(read(&db, "local").unwrap().unwrap(), ["one"]);
    assert_eq!(read(&db, "other").unwrap(), None);
    db.execute("UPDATE council_settings SET enabled=0", [])
        .unwrap();
    db.execute("UPDATE council_settings SET enabled=1", [])
        .unwrap();
    assert_eq!(read(&db, "local").unwrap(), None);
}
