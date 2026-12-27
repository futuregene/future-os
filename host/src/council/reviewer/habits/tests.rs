use super::*;
use crate::council::{open, STORAGE};
use std::path::Path;

fn seeded() -> Connection {
    let db = open(Path::new(":memory:")).unwrap();
    db.execute_batch(
        "INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES
            ('a','A','','','',0), ('b','B','','','',0);
         INSERT INTO council_memberships(session_id,project_id) VALUES
            ('first','a'), ('second','a'), ('other','b');",
    )
    .unwrap();
    db
}

fn stored(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM council_review_habits", [], |row| {
        row.get(0)
    })
    .unwrap()
}

#[test]
fn only_static_labels_and_counts_cross_the_project_and_category_boundary() {
    let mut db = seeded();
    let tx = db.transaction().unwrap();
    for (session, question, category, choice) in [
        ("first", "private-bound-id", "length", "short"),
        ("second", "q2", "length", "detailed"),
        ("second", "q3", "length", "short"),
        ("first", "q4", "layout", "bullets"),
        ("second", "q5", "layout", "paragraphs"),
    ] {
        record(&tx, "a", session, question, category, choice, 1).unwrap();
    }
    record(
        &tx,
        "b",
        "other",
        "private-bound-id",
        "length",
        "detailed",
        1,
    )
    .unwrap();
    tx.commit().unwrap();

    assert_eq!(
        counts(&db, "a", "length", 1).unwrap(),
        json!({"Short":2,"Detailed":1})
    );
    assert_eq!(
        counts(&db, "a", "layout", 1).unwrap(),
        json!({"Bullets":1,"Paragraphs":1})
    );
    assert_eq!(
        counts(&db, "b", "length", 1).unwrap(),
        json!({"Detailed":1})
    );
    assert_eq!(counts(&db, "b", "layout", 1).unwrap(), json!({}));
    assert_eq!(examples(&db, "a", 1).unwrap(), 5);
    assert_eq!(examples(&db, "b", 1).unwrap(), 1);
    assert_eq!(examples(&db, "missing", 1).unwrap(), 0);
    let hashed: i64 = db
        .query_row(
            "SELECT count(*) FROM council_review_habits
             WHERE typeof(question)='blob' AND length(question)=32",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(hashed, 6);
}

#[test]
fn unknown_choices_and_stale_membership_never_become_examples() {
    let mut db = seeded();
    let tx = db.transaction().unwrap();
    for (session, question, category, choice) in [
        ("first", "", "length", "short"),
        ("first", "q1", "length", "Short with notes"),
        ("first", "q2", "layout", "short"),
        ("first", "q3", "approval", "short"),
        ("other", "q4", "length", "short"),
        ("unknown", "q5", "layout", "bullets"),
    ] {
        record(&tx, "a", session, question, category, choice, 1).unwrap();
    }
    assert_eq!(stored(&tx), 0);
    // Simulate a formerly known option that is no longer on the allowlist.
    record(&tx, "a", "first", "q6", "length", "short", 1).unwrap();
    tx.execute(
        "UPDATE council_review_habits SET selected='private text'",
        [],
    )
    .unwrap();
    assert_eq!(counts(&tx, "a", "length", 1).unwrap(), json!({}));
    assert_eq!(examples(&tx, "a", 1).unwrap(), 0);
}

#[test]
fn one_vote_per_question_even_on_conflicting_retries_and_no_ttl_extension() {
    let mut db = seeded();
    let tx = db.transaction().unwrap();
    record(&tx, "a", "first", "q", "length", "short", 10).unwrap();
    record(&tx, "a", "first", "q", "length", "short", 11).unwrap();
    record(&tx, "a", "second", "q", "length", "detailed", 12).unwrap();
    record(&tx, "a", "first", "q", "layout", "bullets", 13).unwrap();
    assert_eq!(stored(&tx), 1);
    assert_eq!(counts(&tx, "a", "length", 9).unwrap(), json!({}));
    assert_eq!(examples(&tx, "a", 9).unwrap(), 0);
    assert_eq!(counts(&tx, "a", "length", 10).unwrap(), json!({"Short":1}));
    let expiry = 10 + 90 * 86_400_000_i64;
    assert_eq!(examples(&tx, "a", expiry - 1).unwrap(), 1);
    assert_eq!(counts(&tx, "a", "length", expiry).unwrap(), json!({}));
    assert_eq!(examples(&tx, "a", expiry).unwrap(), 0);
    record(&tx, "b", "other", "new", "layout", "bullets", expiry).unwrap();
    assert_eq!(stored(&tx), 1);
    assert_eq!(examples(&tx, "b", expiry).unwrap(), 1);
}

#[test]
fn reopening_purges_expired_history_even_without_a_new_choice() {
    let mut db = seeded();
    let at = now();
    let tx = db.transaction().unwrap();
    record(&tx, "a", "first", "new", "length", "short", at).unwrap();
    record(
        &tx,
        "b",
        "other",
        "old",
        "layout",
        "bullets",
        at - TTL_MS - 1,
    )
    .unwrap();
    tx.commit().unwrap();
    assert_eq!(stored(&db), 2);
    init(&db).unwrap();
    assert_eq!(stored(&db), 1);
    assert_eq!(examples(&db, "a", at).unwrap(), 1);
}

#[test]
fn latest_observations_win_ties_and_late_arrivals_without_evicting_other_groups() {
    let mut db = seeded();
    let tx = db.transaction().unwrap();
    record(&tx, "a", "first", "layout", "layout", "bullets", 1).unwrap();
    record(&tx, "b", "other", "other", "length", "short", 1).unwrap();
    record(&tx, "a", "first", "tie", "length", "short", 3).unwrap();
    for i in 0..PER_CATEGORY {
        record(&tx, "a", "second", &i.to_string(), "length", "detailed", 3).unwrap();
    }
    record(&tx, "a", "first", "late", "length", "short", 2).unwrap();
    assert_eq!(stored(&tx), PER_CATEGORY + 2);
    assert_eq!(
        counts(&tx, "a", "length", 3).unwrap(),
        json!({"Detailed":PER_CATEGORY})
    );
    assert_eq!(counts(&tx, "a", "layout", 3).unwrap(), json!({"Bullets":1}));
    assert_eq!(counts(&tx, "b", "length", 3).unwrap(), json!({"Short":1}));
}

#[test]
fn membership_changes_irreversibly_forget_only_the_affected_session() {
    let mut db = seeded();
    let tx = db.transaction().unwrap();
    record(&tx, "a", "first", "q1", "length", "short", 1).unwrap();
    record(&tx, "a", "second", "q2", "length", "detailed", 1).unwrap();
    record(&tx, "b", "other", "q3", "layout", "bullets", 1).unwrap();
    tx.execute("UPDATE council_memberships SET project_id=project_id", [])
        .unwrap();
    assert_eq!(stored(&tx), 3);
    tx.execute(
        "UPDATE council_memberships SET project_id='b' WHERE session_id='first'",
        [],
    )
    .unwrap();
    record(&tx, "a", "first", "q1", "length", "short", 2).unwrap();
    assert_eq!(examples(&tx, "b", 2).unwrap(), 1);
    tx.execute(
        "UPDATE council_memberships SET project_id='a' WHERE session_id='first'",
        [],
    )
    .unwrap();
    assert_eq!(
        counts(&tx, "a", "length", 2).unwrap(),
        json!({"Detailed":1})
    );
    tx.execute(
        "UPDATE council_memberships SET session_id='renamed' WHERE session_id='second'",
        [],
    )
    .unwrap();
    assert_eq!(examples(&tx, "a", 2).unwrap(), 0);
    tx.execute_batch(
        "DELETE FROM council_memberships WHERE session_id='other';
         INSERT INTO council_memberships VALUES ('other','b');",
    )
    .unwrap();
    assert_eq!(stored(&tx), 0);
    tx.execute_batch("DELETE FROM council_memberships; DELETE FROM council_projects;")
        .unwrap();
    tx.commit().unwrap();
}

#[test]
fn revocation_is_scoped_and_clear_is_atomic_with_its_callers_transaction() {
    let mut db = seeded();
    let tx = db.transaction().unwrap();
    record(&tx, "a", "first", "same", "length", "short", 1).unwrap();
    record(&tx, "b", "other", "same", "length", "short", 1).unwrap();
    record(&tx, "a", "second", "keep", "length", "detailed", 1).unwrap();
    forget(&tx, "a", "same").unwrap();
    forget(&tx, "a", "same").unwrap();
    assert_eq!(
        counts(&tx, "a", "length", 1).unwrap(),
        json!({"Detailed":1})
    );
    assert_eq!(examples(&tx, "b", 1).unwrap(), 1);
    tx.commit().unwrap();
    let tx = db.transaction().unwrap();
    clear(&tx).unwrap();
    assert_eq!(stored(&tx), 0);
    tx.rollback().unwrap();
    assert_eq!(stored(&db), 2);
    let tx = db.transaction().unwrap();
    clear(&tx).unwrap();
    tx.commit().unwrap();
    assert_eq!(stored(&db), 0);
}

#[test]
fn storage_faults_are_not_misreported_as_empty_evidence_or_success() {
    let mut db = seeded();
    let tx = db.transaction().unwrap();
    tx.execute_batch("DROP TABLE council_review_habits")
        .unwrap();
    assert_eq!(counts(&tx, "a", "length", 1).unwrap_err(), STORAGE);
    assert_eq!(examples(&tx, "a", 1).unwrap_err(), STORAGE);
    assert_eq!(
        record(&tx, "a", "first", "q", "length", "short", 1).unwrap_err(),
        STORAGE
    );
    assert_eq!(forget(&tx, "a", "q").unwrap_err(), STORAGE);
    assert_eq!(clear(&tx).unwrap_err(), STORAGE);
}
