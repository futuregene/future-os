use super::*;

fn setup() -> Connection {
    let db = open(Path::new(":memory:")).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1; INSERT INTO council_login VALUES(1,'host',zeroblob(32));").unwrap();
    db
}

#[test]
fn account_and_consent_are_pinned_before_spending_and_replay_never_reenables() {
    let mut db = setup();
    assert_eq!(consent(&db).unwrap(), None);
    let command =
        json!({"op":"setDecider","enabled":true,"requestId":"yes","revision":1,"nowMs":now()});
    let saved = store(&mut db, &command, false).unwrap();
    assert_eq!(consent(&db).unwrap(), Some(2));
    assert_eq!(store(&mut db,&json!({"requestId":"stale","op":"setDecider","enabled":true,"revision":1,"nowMs":now()}),true).unwrap_err(),CONFLICT);
    for (scope, rev, count) in [
        ("host", 1, 1),
        ("other", 2, 1),
        ("host", 2, 0),
        ("host", 2, 33),
    ] {
        assert!(mutate(&mut db, |tx| reserve(tx, scope, rev, count, now())).is_err());
    }
    let day = 86_400_000;
    db.execute(
        "UPDATE council_decider SET day=3,calls=10,questions=?",
        [MAX_QUESTIONS - 1],
    )
    .unwrap();
    assert!(mutate(&mut db, |tx| reserve(tx, "host", 2, 2, 3 * day)).is_err());
    mutate(&mut db, |tx| reserve(tx, "host", 2, 1, 3 * day)).unwrap();
    assert!(mutate(&mut db, |tx| reserve(tx, "host", 2, 1, 3 * day)).is_err());
    assert!(mutate(&mut db, |tx| reserve(tx, "host", 2, 1, day)).is_err());
    mutate(&mut db, |tx| reserve(tx, "host", 2, 1, 4 * day)).unwrap();
    let usage: (i64, i64) = db
        .query_row("SELECT calls,questions FROM council_decider", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(usage, (1, 1));
    db.execute_batch("UPDATE council_discovery SET generation='scan',state='running';UPDATE council_organizer SET enabled=1,token='tick';").unwrap();
    let scan = Job::Discovery("scan".into());
    let tick = Job::Organize("tick".into());
    scan.check(&db).unwrap();
    tick.check(&db).unwrap();
    store(
        &mut db,
        &json!({"op":"setDecider","revision":2,"enabled":false,"requestId":"off","nowMs":now()}),
        true,
    )
    .unwrap();
    assert_eq!(store(&mut db, &command, true).unwrap(), saved);
    assert_eq!(consent(&db).unwrap(), None);
    assert!(scan.check(&db).is_err() && tick.check(&db).is_err());
    db.execute_batch("UPDATE council_decider SET enabled=1; UPDATE council_settings SET enabled=0;UPDATE council_settings SET enabled=1;").unwrap();
    assert_eq!(consent(&db).unwrap(), None);
}

#[test]
fn calls_past_384_are_counted_but_only_questions_limit_the_daily_volume() {
    let mut db = setup();
    db.execute(
        "UPDATE council_decider SET enabled=1,day=1,calls=384,questions=400",
        [],
    )
    .unwrap();
    for count in [1, 32] {
        mutate(&mut db, |tx| reserve(tx, "host", 1, count, 86_400_000)).unwrap();
    }
    let usage: (i64, i64) = db
        .query_row("SELECT calls,questions FROM council_decider", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(usage, (386, 433));
}

#[test]
fn new_or_edited_projects_reconsider_previous_misses_without_resetting_manual_choices() {
    let db = setup();
    for sql in ["INSERT INTO council_projects(id,name,goal,description,brief,paused) VALUES('x','Studio','','','',0)","UPDATE council_projects SET goal='Spring issue' WHERE id='x'"] {
        db.execute_batch("INSERT OR REPLACE INTO council_organizer_seen VALUES('miss','v',NULL);").unwrap();db.execute_batch(sql).unwrap();
        assert_eq!(db.query_row("SELECT COUNT(*) FROM council_organizer_seen WHERE version<>''",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    }
}
