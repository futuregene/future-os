use super::*;

fn setup() -> Connection {
    let db = open(Path::new(":memory:")).unwrap();
    db.execute_batch(r#"UPDATE council_settings SET enabled=1;
        INSERT INTO council_projects VALUES ('p',3,'Maple','','','','decisions',0),('q',2,'Oak','','','','decisions',0);
        INSERT INTO council_memberships VALUES ('a','p'),('b','p'),('other','q');
        UPDATE council_discovery SET state='ready',generation='scan',counters='{"count":7,"minNewSessions":3}';"#).unwrap();
    db
}

fn batch(db: &Connection, pos: i64, name: &str, sessions: &[&str]) {
    let members = sessions.iter().map(|s| (s, "v")).collect::<Vec<_>>();
    db.execute(
        "INSERT INTO council_suggestions VALUES(?,?,?)",
        params![pos, name, json!(members).to_string()],
    )
    .unwrap();
    for id in sessions {
        db.execute(
            "INSERT INTO council_suggestion_members VALUES(?,?)",
            params![id, pos],
        )
        .unwrap();
    }
}

fn ignored(db: &Connection) -> Vec<String> {
    db.prepare("SELECT session FROM council_ignored_suggestions ORDER BY session")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn detach() -> Value {
    json!({"op":"removeFiledProject","projectId":"p","revision":3,"requestId":"detach","nowMs":now()})
}

fn dismiss_req() -> Value {
    json!({"op":"dismissSuggestion","name":"Maple","generation":"scan","requestId":"dismiss","nowMs":now()})
}

#[test]
fn dismissal_fences_every_batch_and_compacts_sparse_pages_without_losing_streams() {
    let mut db = setup();
    batch(&db, 0, "Maple", &["first", "a"]);
    batch(&db, 9, "MAPLE", &["last", "other"]);
    for i in 1..=5 {
        batch(&db, i * 3 + 10, "Keep", &[&format!("keep{i}")]);
    }
    db.execute("UPDATE council_organizer SET token='lease'", [])
        .unwrap();
    let before = ledger::membership(&db).unwrap();
    let epoch = page_epoch(&db).unwrap();
    let mut req = dismiss_req();
    let saved = store(&mut db, &req, false).unwrap();
    assert_eq!(store(&mut db, &req, true).unwrap(), saved);
    assert_eq!(ledger::membership(&db).unwrap(), before);
    assert_ne!(page_epoch(&db).unwrap(), epoch);
    assert_eq!(ignored(&db), ["first", "last"]);
    let summary = discovery::summary(&db).unwrap();
    assert_ne!(summary["generation"], "scan");
    assert_eq!(summary["count"], 5);
    assert_eq!(summary["pages"], 2);
    assert_eq!(summary["minNewSessions"], 3);
    assert_eq!(
        db.query_row("SELECT token FROM council_organizer", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        ""
    );
    assert_eq!(
        db.query_row(
            "SELECT position FROM council_suggestion_members WHERE session='keep5'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        4
    );
    assert!(discovery::check_suggestion(&db, "scan", "keep5", None).is_err());
    let current = field(&summary, "generation").unwrap();
    discovery::check_suggestion(&db, current, "keep5", None).unwrap();
    assert!(discovery::check_suggestion(&db, current, "first", None).is_err());
    req["name"] = "Keep".into();
    assert_eq!(store(&mut db, &req, true).unwrap_err(), CONFLICT);
    req["requestId"] = "late".into();
    assert_eq!(store(&mut db, &req, true).unwrap_err(), "COUNCIL_STALE");
    assert!(ledger::lookup(&db, "late").unwrap().is_none());
}

#[test]
fn batch_dismissal_is_atomic_across_names_and_pages() {
    let mut db = setup();
    batch(&db, 0, "Maple", &["first", "a"]);
    batch(&db, 1, "Keep", &["keep"]);
    batch(&db, 4, "MAPLE", &["last"]);
    batch(&db, 5, "Oak", &["new"]);
    let view = project_view(&mut db, "scope", false, "").unwrap();
    assert_eq!(view["canDismissMultipleSuggestions"], true);
    let before = ledger::membership(&db).unwrap();
    let mut req = json!({"op":"dismissSuggestions","names":[],"generation":"scan","requestId":"batch","nowMs":now()});
    for invalid in [
        json!([]),
        json!(["Maple", " "]),
        json!(["Maple", "MAPLE"]),
        json!([42]),
    ] {
        req["names"] = invalid;
        assert_eq!(store(&mut db, &req, true).unwrap_err(), INVALID);
    }
    req["names"] = json!(["Maple", "Missing"]);
    assert_eq!(store(&mut db, &req, true).unwrap_err(), "COUNCIL_STALE");
    assert_eq!(discovery::summary(&db).unwrap()["generation"], "scan");
    assert!(ignored(&db).is_empty());
    req["names"] = json!(["Maple", "Oak"]);
    let saved = store(&mut db, &req, false).unwrap();
    assert_eq!(store(&mut db, &req, true).unwrap(), saved);
    assert_eq!(ledger::membership(&db).unwrap(), before);
    assert_eq!(ignored(&db), ["first", "last", "new"]);
    let summary = discovery::summary(&db).unwrap();
    assert_eq!(summary["count"], 1);
    assert_ne!(summary["generation"], "scan");
    discovery::check_suggestion(&db, field(&summary, "generation").unwrap(), "keep", None).unwrap();
    req["requestId"] = "late".into();
    req["names"] = json!(["Keep"]);
    assert_eq!(store(&mut db, &req, true).unwrap_err(), "COUNCIL_STALE");
}

#[test]
fn targeted_dismissal_keeps_the_append_fence_even_when_empty_and_rejects_running_jobs() {
    let mut db = setup();
    batch(&db, 0, "Maple", &["new"]);
    db.execute_batch("INSERT INTO council_find VALUES('scan','p',3); UPDATE council_discovery SET state='running';").unwrap();
    let mut req = dismiss_req();
    assert_eq!(store(&mut db, &req, true).unwrap_err(), "COUNCIL_STALE");
    db.execute("UPDATE council_discovery SET state='ready'", [])
        .unwrap();
    req["sessions"] = json!(["forged"]);
    assert_eq!(store(&mut db, &req, true).unwrap_err(), INVALID);
    assert!(ignored(&db).is_empty());
    store(&mut db, &dismiss_req(), true).unwrap();
    let summary = discovery::summary(&db).unwrap();
    assert_eq!(summary["targetId"], "p");
    assert_eq!(summary["state"], "ready");
    assert_eq!(summary["pages"], 0);
    assert_eq!(ignored(&db), ["new"]);
    db.execute("INSERT INTO council_memberships VALUES('new','q')", [])
        .unwrap();
    assert!(ignored(&db).is_empty());
}

#[test]
fn detach_is_atomic_replayable_and_leaves_epoch_and_memory_tombstones() {
    let mut db = setup();
    batch(&db, 0, "Maple", &["a", "left"]);
    batch(&db, 1, "Original", &["b", "keep"]);
    let before = ledger::membership(&db).unwrap();
    let view = project_view(&mut db, "scope", false, "").unwrap();
    assert_eq!(view["canDismissSuggestions"], true);
    assert_eq!(check_project(&view, "p").unwrap()["detachable"], true);
    store(&mut db,&json!({"op":"saveMemory","requestId":"memory","nowMs":now(),"memory":{"projectId":"p","kind":"fact","text":"Note","source":"user","access":"localOnly","required":false}}),true).unwrap();
    let legacy = json!({"op":"removeProject","projectId":"p","id":"p","revision":3,"requestId":"legacy","nowMs":now()});
    assert_eq!(store(&mut db, &legacy, true).unwrap_err(), CONFLICT);
    let mut req = detach();
    req["revision"] = 2.into();
    assert_eq!(store(&mut db, &req, true).unwrap_err(), CONFLICT);
    let epoch = page_epoch(&db).unwrap();
    db.execute_batch("CREATE TRIGGER failure BEFORE DELETE ON council_projects BEGIN SELECT RAISE(ABORT,'rollback'); END;").unwrap();
    assert_eq!(store(&mut db, &detach(), true).unwrap_err(), STORAGE);
    assert!(ledger::lookup(&db, "detach").unwrap().is_none());
    assert!(ignored(&db).is_empty());
    assert_eq!(discovery::summary(&db).unwrap()["generation"], "scan");
    assert_eq!(page_epoch(&db).unwrap(), epoch);
    db.execute_batch("DROP TRIGGER failure").unwrap();
    let saved = store(&mut db, &detach(), false).unwrap();
    assert_eq!(saved["entryId"], "p");
    assert_eq!(store(&mut db, &detach(), true).unwrap(), saved);
    assert_eq!(ignored(&db), ["a", "b", "left"]);
    assert_ne!(page_epoch(&db).unwrap(), epoch);
    let after = ledger::membership(&db).unwrap();
    assert!(check_project(&after, "p").is_err());
    assert_eq!(
        check_project(&after, "q").unwrap(),
        check_project(&before, "q").unwrap()
    );
    assert!(db
        .query_row(
            "SELECT (SELECT epoch FROM council_binding_epochs WHERE session='a')=2
        AND (SELECT epoch FROM council_binding_epochs WHERE session='other')=1
        AND (SELECT removed FROM council_memory_projects WHERE project_id='p')=1
        AND NOT EXISTS(SELECT 1 FROM council_memory_versions WHERE project_id='p')
        AND (SELECT members FROM council_suggestions WHERE position=0)='[[\"keep\",\"v\"]]'
        AND NOT EXISTS(SELECT 1 FROM council_suggestion_members WHERE session IN ('a','b','left'))",
            [],
            |r| r.get::<_, bool>(0)
        )
        .unwrap());
}

#[test]
fn a_real_history_confirmation_can_be_detached_without_reusing_its_suggestion() {
    let mut db = setup();
    batch(&db, 0, "Birch", &["x", "y", "z"]);
    let rows = ["x", "y", "z"].map(|id| json!({"id":id,"status":"idle","submitStamp":"raw"}));
    let mut projected = rows.clone();
    binding::project(&db, &mut projected).unwrap();
    let members = projected
        .iter()
        .map(|s| json!({"id":s["id"],"stamp":s["submitStamp"]}))
        .collect::<Vec<_>>();
    let create = json!({"op":"createFromSessions","requestId":"create","generation":"scan","name":"Birch","sessions":members,"nowMs":now()});
    let saved = store_bound(&mut db, &create, true, None, &rows).unwrap();
    let pid = field(&saved, "entryId").unwrap();
    let view = project_view(&mut db, "scope", false, "").unwrap();
    let project = check_project(&view, pid).unwrap();
    assert_eq!(project["detachable"], true);
    let req = json!({"op":"removeFiledProject","projectId":pid,"revision":project["revision"],"requestId":"forget","nowMs":now()});
    store(&mut db, &req, false).unwrap();
    assert_eq!(ignored(&db), ["x", "y", "z"]);
    assert_eq!(discovery::summary(&db).unwrap()["count"], 0);
    assert!(discovery::check_suggestion(&db, "scan", "x", None).is_err());
    assert_eq!(store(&mut db, &create, true).unwrap(), saved);
    assert!(check_project(&ledger::membership(&db).unwrap(), pid).is_err());
}

#[test]
fn deleting_a_project_with_history_keeps_conversations_entries_and_chat() {
    let mut db = setup();
    db.execute_batch(
        "INSERT INTO council_entries(id,project_id,kind,title,body,updated_at_ms) VALUES('e','p','idea','t','b',1);
         INSERT INTO council_chat_messages(id,role,body,created_ms,project_id,revision,state) VALUES('m','user','hi',1,'p',1,'sent');
         INSERT INTO council_receipts(request_id,operation,session_id,status) VALUES('r','submit','b','pending');
         INSERT INTO council_receipts(request_id,operation,session_id,status) VALUES('r2','answer','a','unknown');
         INSERT INTO council_binding_context(session,project,epoch) VALUES('a','p',1);
         UPDATE council_review_policy SET mode='auto',project='p';",
    )
    .unwrap();
    let mut view = ledger::membership(&db).unwrap();
    view["duties"] = json!([]);
    project(&db, &mut view).unwrap();
    assert_eq!(check_project(&view, "p").unwrap()["detachable"], true);
    store(&mut db, &detach(), false).unwrap();
    assert!(check_project(&ledger::membership(&db).unwrap(), "p").is_err());
    assert_eq!(
        check_project(&ledger::membership(&db).unwrap(), "q").unwrap()["sessionIds"],
        json!(["other"])
    );
    let keep: (Option<String>, Option<String>) = db
        .query_row(
            "SELECT (SELECT project_id FROM council_entries WHERE id='e'),
                    (SELECT project_id FROM council_chat_messages WHERE id='m')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(keep, (None, None));
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM council_binding_context WHERE project='p'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn a_non_ended_source_duty_blocks_detach_even_after_a_membership_restore() {
    let mut db = setup();
    store(&mut db,&json!({"op":"saveDuty","requestId":"duty","nowMs":now(),"duty":{"projectId":"q","sourceId":"other","title":"Check","target":"v1","check":"Orders","freshnessMs":60000,"expiresAtMs":now()+3600000}}),true).unwrap();
    db.execute(
        "UPDATE council_memberships SET project_id='p' WHERE session_id='other'",
        [],
    )
    .unwrap();
    assert_eq!(
        store(&mut db, &detach(), true).unwrap_err(),
        "COUNCIL_DUTY_BLOCKED"
    );
    db.execute("UPDATE council_settings SET enabled=0", [])
        .unwrap();
    for req in [detach(), dismiss_req()] {
        assert_eq!(store(&mut db, &req, true).unwrap_err(), DISABLED);
    }
}
