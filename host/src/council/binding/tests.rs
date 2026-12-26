use super::*;
use crate::council::{attention, ledger, memory as memories, mutate};
use std::path::Path;

fn open(path: &Path) -> Connection {
    let db = ledger::open(path).unwrap();
    memories::init(&db).unwrap();
    init(&db).unwrap();
    db.execute_batch(
        "INSERT OR IGNORE INTO council_projects(id,name,description,goal,brief,paused)
         VALUES ('a','A','','','',0),('b','B','','','',0);",
    )
    .unwrap();
    db
}

fn assign(db: &mut Connection, sid: &str, from: Option<&str>, to: Option<&str>) {
    mutate(db, |tx| {
        ledger::apply(
            tx,
            &json!({"op":"assign","requestId":"assign",
        "sessionId":sid,"previousProjectId":from,"projectId":to}),
        )
    })
    .unwrap();
}

fn answer(db: &Connection, sid: &str) -> Value {
    let mut rows = [
        json!({"id":sid,"question":{"id":"q_agent","title":"Choose"}}),
        json!({"id":"idle"}),
    ];
    project(db, &mut rows).unwrap();
    assert_eq!(rows[0]["question"]["title"], "Choose");
    assert_eq!(rows[1], json!({"id":"idle"}));
    json!({"op":"answer","sessionId":sid,"questionId":rows[0]["question"]["id"],
        "requestId":"phone","selectedIds":["choice"],"text":""})
}

fn stale(db: &Connection, req: &Value) {
    for op in ["answer", "snooze"] {
        let mut req = req.clone();
        req["op"] = op.into();
        assert_eq!(check(db, &req).unwrap_err(), STALE);
    }
}

fn save(db: &mut Connection, required: bool) -> Value {
    mutate(db, |tx| {
        memories::apply(
            tx,
            &json!({"op":"saveMemory","nowMs":100,"requestId":"save",
        "memory":{"projectId":"a","kind":"decision","source":"note","text":"test on tablet",
          "required":required,"access":"shareable","topic":"review"}}),
        )
    })
    .unwrap()["entryId"]
        .clone()
}

fn forget(db: &mut Connection, id: &Value) {
    mutate(db, |tx| {
        memories::apply(
            tx,
            &json!({"op":"forgetMemory","nowMs":101,"requestId":"forget",
        "projectId":"a","id":id,"revision":1}),
        )
    })
    .unwrap();
}

#[test]
fn scope_survives_restart_but_not_moves_even_back_to_unassigned() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("ledger");
    let mut a = open(&path);
    let mut b = open(&path);
    let none = answer(&a, "s");
    let mut raw = none.clone();
    raw["questionId"] = "q_agent".into();
    assert_eq!(check(&b, &none).unwrap(), raw);
    stale(&b, &raw);
    let mut reminder = none.clone();
    reminder["op"] = "snooze".into();
    assert_eq!(check(&b, &reminder).unwrap()["questionId"], "q_agent");
    assign(&mut b, "s", None, Some("a"));
    stale(&a, &none);
    let first = answer(&a, "s");
    assign(&mut b, "other", None, Some("a"));
    assert_eq!(answer(&a, "s"), first);
    assign(&mut b, "s", Some("a"), Some("b"));
    stale(&a, &first);
    assign(&mut b, "s", Some("b"), Some("a"));
    stale(&a, &first);
    let latest = answer(&a, "s");
    drop(b);
    drop(a);
    a = open(&path);
    assert_eq!(latest, answer(&a, "s"));
    assert_eq!(check(&a, &latest).unwrap(), raw);
    assign(&mut a, "s", Some("a"), None);
    stale(&a, &latest);
    stale(&a, &none);
}

#[test]
fn renaming_membership_invalidates_both_sessions_only_on_commit() {
    let mut db = open(Path::new(":memory:"));
    assign(&mut db, "old", None, Some("a"));
    let old = answer(&db, "old");
    let new = answer(&db, "new");
    let rename = "UPDATE council_memberships SET session_id='new' WHERE session_id='old';
                  UPDATE council_memberships SET session_id='old' WHERE session_id='new';";
    let tx = db.transaction().unwrap();
    tx.execute_batch(rename).unwrap();
    stale(&tx, &old);
    stale(&tx, &new);
    tx.rollback().unwrap();
    check(&db, &old).unwrap();
    check(&db, &new).unwrap();
    db.execute_batch(rename).unwrap();
    stale(&db, &old);
    stale(&db, &new);
}

#[test]
fn scope_is_not_transferable_across_ledger_session_or_agent_versions() {
    let db = open(Path::new(":memory:"));
    let other = open(Path::new(":memory:"));
    let input = answer(&db, "s");
    stale(&other, &input);
    let mut forged = input.clone();
    forged["sessionId"] = "other".into();
    stale(&db, &forged);
    let mut forged = input.clone();
    forged["questionId"] = input["questionId"]
        .as_str()
        .unwrap()
        .replace("q_agent", "q_new")
        .into();
    stale(&db, &forged);
    let submit = json!({"op":"submit","sessionId":"s","text":"continue"});
    assert_eq!(check(&db, &submit).unwrap(), submit);
}

#[test]
fn only_a_committed_final_send_pins_context_and_even_a_round_trip_needs_a_clean_session() {
    let mut db = open(Path::new(":memory:"));
    {
        let tx = db.transaction().unwrap();
        history(&tx, "s", None).unwrap();
        tx.rollback().unwrap();
    }
    assign(&mut db, "s", None, Some("a"));
    for _ in 0..2 {
        mutate(&mut db, |tx| history(tx, "s", Some("a"))).unwrap();
    }
    assign(&mut db, "s", Some("a"), Some("b"));
    assert_eq!(check(&db, &answer(&db, "s")).unwrap_err(), SCOPE);
    for target in [Some("b"), Some("a"), None] {
        assert_eq!(
            mutate(&mut db, |tx| history(tx, "s", target)).unwrap_err(),
            SCOPE
        );
    }
    assign(&mut db, "s", Some("b"), Some("a"));
    assert_eq!(
        mutate(&mut db, |tx| history(tx, "s", Some("a"))).unwrap_err(),
        SCOPE
    );
    mutate(&mut db, |tx| history(tx, "free", None)).unwrap();
    assign(&mut db, "free", None, Some("b"));
    assert_eq!(
        mutate(&mut db, |tx| history(tx, "free", Some("b"))).unwrap_err(),
        SCOPE
    );
}

#[test]
fn forgetting_invalidates_pending_questions_and_isolates_even_optional_context_after_refresh() {
    for required in [false, true] {
        let mut db = open(Path::new(":memory:"));
        assign(&mut db, "s", None, Some("a"));
        assign(&mut db, "other", None, Some("b"));
        let before = answer(&db, "s");
        let other = answer(&db, "other");
        let id = save(&mut db, required);
        stale(&db, &before);
        let pending = answer(&db, "s");
        mutate(&mut db, |tx| history(tx, "s", Some("a"))).unwrap();
        check(&db, &pending).unwrap();
        forget(&mut db, &id);
        stale(&db, &pending);
        stale(&db, &before);
        assert_eq!(other, answer(&db, "other"));
        assert_eq!(check(&db, &answer(&db, "s")).unwrap_err(), BLOCKED);
        assert_eq!(
            mutate(&mut db, |tx| history(tx, "s", Some("a"))).unwrap_err(),
            BLOCKED
        );
        assign(&mut db, "fresh", None, Some("a"));
        if required {
            assert_eq!(check(&db, &answer(&db, "fresh")).unwrap_err(), BLOCKED);
        } else {
            check(&db, &answer(&db, "fresh")).unwrap();
            mutate(&mut db, |tx| history(tx, "fresh", Some("a"))).unwrap();
        }
    }
}

#[test]
fn private_notes_do_not_pollute_history_but_restricting_a_shared_note_invalidates_it() {
    let mut db = open(Path::new(":memory:"));
    assign(&mut db, "s", None, Some("a"));
    let id = save(&mut db, false);
    mutate(&mut db, |tx| history(tx, "s", Some("a"))).unwrap();
    let mut note = json!({"op":"saveMemory","nowMs":110,"requestId":"private",
        "memory":{"projectId":"a","kind":"decision","source":"note","text":"private note",
            "required":false,"access":"localOnly"}});
    mutate(&mut db, |tx| memories::apply(tx, &note)).unwrap();
    mutate(&mut db, |tx| history(tx, "s", Some("a"))).unwrap();
    let input = answer(&db, "s");
    check(&db, &input).unwrap();
    note["requestId"] = "restrict".into();
    note["memory"]["id"] = id;
    note["memory"]["revision"] = 1.into();
    mutate(&mut db, |tx| memories::apply(tx, &note)).unwrap();
    stale(&db, &input);
    assert_eq!(check(&db, &answer(&db, "s")).unwrap_err(), BLOCKED);
    assert_eq!(
        mutate(&mut db, |tx| history(tx, "s", Some("a"))).unwrap_err(),
        BLOCKED
    );
}

#[test]
fn reminders_keep_the_scoped_id_and_a_stale_claim_rolls_back() {
    let mut db = open(Path::new(":memory:"));
    attention::init(&db).unwrap();
    assign(&mut db, "s", None, Some("a"));
    let input = answer(&db, "s");
    let reminder = json!({"op":"snooze","requestId":"later","sessionId":"s",
        "questionId":input["questionId"],"nowMs":100,"untilMs":200});
    mutate(&mut db, |tx| {
        assert_eq!(check(tx, &reminder)?["questionId"], "q_agent");
        attention::apply(tx, &reminder)
    })
    .unwrap();
    let saved = attention::snapshot(&db, 120).unwrap()["attention"][0]["questionId"].clone();
    assert_eq!(saved, input["questionId"]);
    assign(&mut db, "s", Some("a"), Some("b"));
    assert_ne!(saved, answer(&db, "s")["questionId"]);
    assert_eq!(check(&db, &reminder).unwrap_err(), STALE);
    let result = mutate(&mut db, |tx| {
        assert!(ledger::reserve(tx, &input)?.is_none());
        check(tx, &input)
    });
    assert_eq!(result.unwrap_err(), STALE);
    assert!(ledger::lookup(&db, "phone").unwrap().is_none());
}

#[test]
fn scheduled_and_expiring_constraints_change_the_stamp_without_another_write() {
    let mut db = open(Path::new(":memory:"));
    mutate(&mut db, |tx| {
        memories::apply(
            tx,
            &json!({"op":"saveMemory","nowMs":5,"requestId":"rule",
        "memory":{"projectId":"a","kind":"decision","source":"memo","text":"hold release",
          "required":true,"access":"shareable","validFrom":10,"validUntil":20}}),
        )
    })
    .unwrap();
    let stamp = |at| memory(&db, Some("a"), at).unwrap().stamp;
    assert_ne!(stamp(9), stamp(10));
    assert_eq!(stamp(10), stamp(19));
    assert_ne!(stamp(19), stamp(20));
}

#[test]
fn legacy_possible_sends_cannot_be_relabelled_as_clean_context() {
    let mut db = ledger::open(Path::new(":memory:")).unwrap();
    memories::init(&db).unwrap();
    db.execute_batch(
        "INSERT INTO council_receipts(request_id,operation,session_id,status) VALUES
        ('legacy','submit','old','unknown'),('rejected','answer','clean','rejected');",
    )
    .unwrap();
    init(&db).unwrap();
    assert_eq!(
        mutate(&mut db, |tx| history(tx, "old", None)).unwrap_err(),
        SCOPE
    );
    mutate(&mut db, |tx| history(tx, "clean", None)).unwrap();
}

#[test]
fn shared_project_context_does_not_make_question_ids_interchangeable() {
    let mut db = open(Path::new(":memory:"));
    save(&mut db, true);
    let mut rows = ["one", "two"].map(|sid| {
        assign(&mut db, sid, None, Some("a"));
        json!({"id":sid,"question":{"id":"turn.1"}})
    });
    project(&db, &mut rows).unwrap();
    for row in &rows {
        let mut req =
            json!({"op":"answer","sessionId":row["id"],"questionId":row["question"]["id"]});
        assert_eq!(check(&db, &req).unwrap()["questionId"], "turn.1");
        req["sessionId"] = if row["id"] == "one" { "two" } else { "one" }.into();
        stale(&db, &req);
    }
}

#[test]
fn overlong_scoped_id_is_rejected_instead_of_truncated() {
    let db = open(Path::new(":memory:"));
    let mut rows = [json!({"id":"one","question":{"id":"q".repeat(512)}})];
    let original = rows.clone();
    assert_eq!(project(&db, &mut rows).unwrap_err(), STORAGE);
    assert_eq!(rows, original);
}
