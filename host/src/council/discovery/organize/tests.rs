use super::*;
use crate::council::{account, open};
use crate::test_support::agent::{get_state_payload, mock_agent, Reply, TestHome};
use std::path::Path;

fn setup() -> Connection {
    let db = open(Path::new(":memory:")).unwrap();
    db.execute_batch(
        "UPDATE council_settings SET enabled=1;
        INSERT INTO council_login VALUES(1,'scope',zeroblob(32));
        INSERT INTO council_projects VALUES('p',1,'Atlas','','','', 'decisions',0);
        INSERT INTO council_projects VALUES('q',1,'Violet','','','', 'decisions',1);
        INSERT INTO council_projects VALUES('m',1,'Pebble','','','', 'decisions',0);
        INSERT INTO council_memory_projects VALUES('m',1,0);",
    )
    .unwrap();
    db
}

#[test]
fn a_dismissed_chat_is_not_reintroduced_by_background_or_global_scans() {
    let db = setup();
    db.execute(
        "INSERT INTO council_ignored_suggestions VALUES('declined')",
        [],
    )
    .unwrap();
    assert!(!untouched(&db, "declined").unwrap());
    assert!(untouched(&db, "new").unwrap());
    assert!(super::super::assigned(&db).unwrap().contains("declined"));
    db.execute_batch("UPDATE council_discovery SET generation='manual'; INSERT INTO council_find VALUES('manual','p',1);").unwrap();
    assert!(!super::super::assigned(&db).unwrap().contains("declined"));
    assert!(!untouched(&db, "declined").unwrap());
    db.execute("INSERT INTO council_memberships VALUES('declined','p')", [])
        .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM council_ignored_suggestions",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn text_only_default_waits_for_ready_and_never_inherits_model_consent() {
    let mut db = setup();
    db.execute_batch("UPDATE council_decider SET enabled=1,revision=4")
        .unwrap();
    init(&db).unwrap();
    assert!(enabled(&db).unwrap());
    assert!(local_only(&db).unwrap());
    let at = now();
    for state in ["new", "skipped", "running", "error"] {
        db.execute("UPDATE council_discovery SET state=?", [state])
            .unwrap();
        assert!(claim(&db, "scope", at).unwrap().is_none());
    }
    db.execute_batch("UPDATE council_discovery SET generation='a',state='ready'")
        .unwrap();
    assert!(claim(&db, "other", at).unwrap().is_none());
    let local = claim(&db, "scope", at).unwrap().unwrap();
    assert!(local.local_only);
    assert_eq!(local.revision, None);
    local.check(&db, "scope", at).unwrap();
    // An older worker or Decider reservation guard may claim only mode 1.
    assert_eq!(
        db.execute(
            "UPDATE council_organizer SET token='old' WHERE enabled=1",
            []
        )
        .unwrap(),
        0
    );
    mutate(&mut db, |tx| configure(tx, true)).unwrap();
    assert_eq!(local.check(&db, "scope", at).unwrap_err(), STALE);
    init(&db).unwrap();
    assert!(enabled(&db).unwrap());
    assert!(!local_only(&db).unwrap());
    let explicit = claim(&db, "scope", at + INTERVAL).unwrap().unwrap();
    assert!(!explicit.local_only);
    assert_eq!(explicit.revision, Some(4));
    mutate(&mut db, |tx| configure(tx, false)).unwrap();
    init(&db).unwrap();
    assert!(!enabled(&db).unwrap());
    assert!(!local_only(&db).unwrap());
    assert!(claim(&db, "scope", at + 2 * INTERVAL).unwrap().is_none());
    // Even a pre-organizer ledger is not a new account if it was in use.
    db.execute("DELETE FROM council_organizer", []).unwrap();
    init(&db).unwrap();
    assert!(!enabled(&db).unwrap());
}

#[test]
fn leases_are_durable_and_die_on_generation_scope_or_either_switch() {
    let mut db = setup();
    let at = now();
    mutate(&mut db, |tx| configure(tx, false)).unwrap();
    assert!(!enabled(&db).unwrap());
    mutate(&mut db, |tx| configure(tx, true)).unwrap();
    for state in ["new", "skipped", "running", "error"] {
        db.execute("UPDATE council_discovery SET state=?", [state])
            .unwrap();
        assert!(claim(&db, "scope", at).unwrap().is_none());
    }
    db.execute_batch("UPDATE council_discovery SET state='ready',generation='a'")
        .unwrap();
    assert!(claim(&db, "other", at).unwrap().is_none());
    let first = claim(&db, "scope", at).unwrap().unwrap();
    init(&db).unwrap();
    assert!(claim(&db, "scope", at + INTERVAL - 1).unwrap().is_none());
    first.check(&db, "scope", at + LEASE - 1).unwrap();
    assert!(first.check(&db, "scope", at + LEASE).is_err());
    assert!(first.check(&db, "other", at).is_err());
    let next = claim(&db, "scope", at + INTERVAL).unwrap().unwrap();
    db.execute_batch("UPDATE council_discovery SET generation='b'")
        .unwrap();
    assert!(next.check(&db, "scope", at + INTERVAL).is_err());
    for sql in [
        "UPDATE council_organizer SET enabled=0",
        "UPDATE council_settings SET enabled=0",
    ] {
        let old = claim(&db, "scope", now() + 2 * INTERVAL).unwrap().unwrap();
        db.execute_batch("INSERT INTO council_organizer_seen VALUES('old','v',NULL)")
            .unwrap();
        db.execute_batch(sql).unwrap();
        assert!(!enabled(&db).unwrap());
        db.execute_batch(
            "UPDATE council_settings SET enabled=1; UPDATE council_discovery SET state='ready'",
        )
        .unwrap();
        mutate(&mut db, |tx| configure(tx, true)).unwrap();
        assert!(old.check(&db, "scope", now() + 2 * INTERVAL).is_err());
        assert_eq!(
            db.query_row("SELECT count(*) FROM council_organizer_seen", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn busy_front_of_catalog_does_not_hide_backlog() {
    let mut job = Claim {
        local_only: true,
        revision: None,
        token: String::new(),
        cursor: String::new(),
    };
    let ids: Vec<_> = (0..50).rev().map(|n| format!("s{n:02}")).collect();
    let mut visited = std::collections::HashSet::new();
    for _ in 0..5 {
        let page = job.select(&mut ids.clone());
        assert!(page.len() <= WINDOW + super::super::BATCH);
        assert!(page.contains(&ids[0]));
        visited.extend(page);
    }
    assert_eq!(visited.len(), ids.len());
    assert!(job.select(&mut []).is_empty());
}

fn evidence(id: &str, name: &str, strong: bool) -> Evidence {
    Evidence {
        id: id.into(),
        version: "v".into(),
        cache_prefix: String::new(),
        stamp: Some("stamp".into()),
        title: String::new(),
        directions: Vec::new(),
        topic: Some(cluster::Topic {
            name: name.into(),
            strong,
        }),
    }
}

#[test]
fn startup_deferral_only_blocks_recreating_the_same_old_work() {
    let mut db = setup();
    db.execute_batch("UPDATE council_discovery SET generation='first',state='ready'")
        .unwrap();
    for id in ["old", "edited", "pending"] {
        defer(&db, id, "v").unwrap();
    }
    let submit = |db: &mut Connection, rows| {
        let catalog = projects(db).unwrap();
        mutate(db, |tx| file(tx, &catalog, rows, "offline:")).unwrap();
    };
    let old = || evidence("old", "Comet", true);
    let pending = || evidence("pending", "Wren", true);
    submit(&mut db, vec![old(), pending()]);
    assert!(untouched(&db, "old").unwrap());
    assert!(untouched(&db, "pending").unwrap());
    let mut edited = evidence("edited", "Comet", true);
    edited.version = "new".into();
    submit(&mut db, vec![edited]);
    assert!(!untouched(&db, "edited").unwrap());
    // Reconsidering the catalog permits a real append, not an unrelated
    // singleton based on the same evidence that startup rejected.
    submit(&mut db, vec![old(), pending()]);
    assert!(!untouched(&db, "old").unwrap());
    assert!(untouched(&db, "pending").unwrap());
    let remaining = || {
        db.query_row("SELECT count(*) FROM council_discovery_deferred", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(remaining(), 1);
    db.execute_batch("UPDATE council_settings SET enabled=0")
        .unwrap();
    assert_eq!(remaining(), 0);
}

#[test]
fn pending_review_owns_sessions_even_without_stream_metadata() {
    for kind in ["legacy", "first", "find"] {
        let mut db = setup();
        let catalog = projects(&db).unwrap();
        db.execute_batch(
            r#"UPDATE council_discovery SET generation='a',state='ready';
            INSERT INTO council_suggestions VALUES(0,'Atlas','[["a","v"],["b","v"]]');"#,
        )
        .unwrap();
        if kind != "legacy" {
            db.execute_batch(
                "INSERT INTO council_suggested_streams VALUES('a',0,'[]'),('b',0,'[]')",
            )
            .unwrap();
        }
        if kind == "find" {
            matching::set(&db, "a", "p", 1).unwrap();
        }
        for id in ["a", "b"] {
            assert!(!untouched(&db, id).unwrap(), "{kind}");
        }
        assert!(untouched(&db, "elsewhere").unwrap());
        let rows = vec![evidence("a", "Atlas", true), evidence("b", "Pebble", true)];
        mutate(&mut db, |tx| file(tx, &catalog, rows, "offline:")).unwrap();
        assert!(suggestions(&db).unwrap().is_empty());
        assert_eq!(
            db.query_row("SELECT count(*) FROM council_memberships", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        db.execute_batch(
            "DELETE FROM council_suggestions; UPDATE council_discovery SET generation='b'",
        )
        .unwrap();
        assert!(untouched(&db, "a").unwrap());
    }
}

fn suggested_db() -> Connection {
    let mut db = setup();
    db.execute_batch("UPDATE council_discovery SET generation='a',state='ready'")
        .unwrap();
    let catalog = projects(&db).unwrap();
    let mut candidate = evidence("s", "Pebble", true);
    candidate.directions = vec!["Private subject".into()];
    candidate.title = "Private title".into();
    let mut unverified = evidence("bad", "Pebble", true);
    unverified.stamp = None;
    let mut changed = evidence("stale", "Pebble", true);
    changed.version.clear();
    let rows = vec![
        candidate,
        unverified,
        changed,
        evidence("paused", "Violet", true),
    ];
    mutate(&mut db, |tx| file(tx, &catalog, rows, "offline:")).unwrap();
    assert!(projects(&db).unwrap() == catalog);
    assert!(untouched(&db, "s").unwrap());
    assert!(workstreams::names(&db, "m").unwrap().is_empty());
    assert_eq!(
        suggestions(&db).unwrap(),
        vec![json!({"projectId":"m","sessionId":"s"})]
    );
    db
}

#[test]
fn memory_match_is_only_an_index_hint_until_a_manual_assignment() {
    let mut db = suggested_db();
    init(&db).unwrap();
    let row = json!({"id":"s","status":"completed","submitStamp":"stamp"});
    let visible = visible_suggestions(&db, std::slice::from_ref(&row)).unwrap();
    let stamp = visible[0]["stamp"].as_str().unwrap();
    assert_eq!(stamp.len(), 64);
    assert!(stamp.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        visible,
        vec![json!({"projectId":"m","sessionId":"s","stamp":stamp})]
    );
    assert!(visible_suggestions(&db, &[]).unwrap().is_empty());
    for (field, value) in [
        ("id", json!("other")),
        ("status", json!("running")),
        ("status", json!("approval")),
        ("status", json!("unknown")),
        ("question", json!({})),
        ("submitStamp", Value::Null),
        ("submitStamp", json!("new revision")),
    ] {
        let mut stale = row.clone();
        stale[field] = value;
        assert!(
            visible_suggestions(&db, &[stale]).unwrap().is_empty(),
            "{field}"
        );
    }
    for table in [
        "council_memberships",
        "council_direction_seen",
        "council_binding_context",
        "council_binding_epochs",
        "council_receipts",
    ] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0,
            "{table}"
        );
    }
    mutate(&mut db, |tx| ledger::apply(tx, &json!({"op":"assign","requestId":"manual","previousProjectId":null,"projectId":"m","sessionId":"s"}))).unwrap();
    assert!(visible_suggestions(&db, &[row]).unwrap().is_empty());
    assert_eq!(
        db.query_row(
            "SELECT project_id FROM council_memberships WHERE session_id='s'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "m"
    );
    db.execute("DELETE FROM council_memberships", []).unwrap();
    assert!(!untouched(&db, "s").unwrap());
    assert!(suggestions(&db).unwrap().is_empty());
}

fn confirmation(db: &Connection) -> (Value, Value) {
    let row = json!({"id":"s","status":"completed","submitStamp":"stamp"});
    let mut request = visible_suggestions(db, std::slice::from_ref(&row))
        .unwrap()
        .remove(0);
    request["op"] = "confirmFiling".into();
    request["requestId"] = "confirm".into();
    request["scopeId"] = "scope".into();
    request["nowMs"] = 1.into();
    (request, row)
}

#[test]
fn batch_suggestions_ignore_unidentified_probes_and_never_share_confirmation_stamps() {
    let mut db = suggested_db();
    let (mut request, first) = confirmation(&db);
    let catalog = projects(&db).unwrap();
    mutate(&mut db, |tx| {
        file(
            tx,
            &catalog,
            vec![evidence("t", "Pebble", true)],
            "offline:",
        )
    })
    .unwrap();
    // Even when the Agent stamp and destination coincide, a malformed row
    // cannot stand in for a missing session or suppress another valid match.
    let unidentified = json!({"status":"completed","submitStamp":"stamp"});
    let second = json!({"id":"t","status":"completed","submitStamp":"stamp"});
    let partial = visible_suggestions(&db, &[unidentified.clone(), second.clone()]).unwrap();
    assert_eq!(partial.len(), 1);
    assert_eq!(partial[0]["sessionId"], "t");
    let batch = [second, unidentified, first];
    let visible = visible_suggestions(&db, &batch).unwrap();
    assert_eq!(visible.len(), 2);
    assert!(visible.contains(&partial[0]));
    assert_ne!(partial[0]["stamp"], request["stamp"]);
    // Without a transport scope field, the stamp must still bind the exact
    // proposal and session. Exercise the admission helper, not the wire API.
    request.as_object_mut().unwrap().remove("scopeId");
    request["sessionId"] = "t".into();
    assert_eq!(
        mutate(&mut db, |tx| confirm(tx, &request, &batch)).unwrap_err(),
        STALE
    );
    assert!(untouched(&db, "s").unwrap());
    assert!(untouched(&db, "t").unwrap());
    assert_eq!(visible_suggestions(&db, &batch).unwrap(), visible);
}

#[test]
fn guarded_confirmation_reserves_the_original_request_and_only_assigns_once() {
    let mut db = suggested_db();
    let (req, row) = confirmation(&db);
    assert_eq!(req, confirmation(&db).0);
    let receipt = crate::council::store_bound(&mut db, &req, false, None, &[row]).unwrap();
    assert_eq!(
        receipt,
        json!({"requestId":"confirm","status":"saved","sessionId":"s"})
    );
    assert_eq!(
        db.query_row(
            "SELECT project_id FROM council_memberships WHERE session_id='s'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "m"
    );
    assert!(suggestions(&db).unwrap().is_empty());
    assert!(workstreams::names(&db, "m").unwrap().is_empty());
    assert_eq!(
        crate::council::store_bound(&mut db, &req, false, None, &[]).unwrap(),
        receipt
    );
    let mut forged = req;
    forged["stamp"] = "changed".into();
    assert!(crate::council::store_bound(&mut db, &forged, false, None, &[]).is_err());
}

#[test]
fn confirmation_rejects_stale_or_missing_probes_and_never_downgrades_to_assign() {
    let mut db = suggested_db();
    let (req, row) = confirmation(&db);
    for (key, value) in [
        ("op", json!("assign")),
        ("projectId", json!("p")),
        ("sessionId", json!("other")),
        ("scopeId", json!("other")),
        ("stamp", json!("stamp")),
        ("stamp", Value::Null),
    ] {
        let mut bad = req.clone();
        bad[key] = value;
        assert!(
            mutate(&mut db, |tx| confirm(tx, &bad, std::slice::from_ref(&row))).is_err(),
            "{key}"
        );
    }
    let mut probes = vec![vec![], vec![row.clone(), row.clone()]];
    for (key, value) in [
        ("submitStamp", Value::Null),
        ("submitStamp", json!("changed")),
        ("id", json!("other")),
        ("status", json!("waiting")),
        ("status", json!("approval")),
        ("status", json!("running")),
        ("question", json!({"id":"new"})),
    ] {
        let mut changed = row.clone();
        changed[key] = value;
        probes.push(vec![changed]);
    }
    for probe in probes {
        assert_eq!(
            mutate(&mut db, |tx| confirm(tx, &req, &probe)).unwrap_err(),
            STALE,
            "{probe:?}"
        );
    }
    assert!(untouched(&db, "s").unwrap());
    assert_eq!(confirmation(&db).0, req);
}

#[test]
fn confirmation_binds_target_memory_scope_history_suggestion_and_membership_epoch() {
    for change in [
        "UPDATE council_projects SET revision=revision+1 WHERE id='m'",
        "UPDATE council_memory_projects SET revision=revision+1 WHERE project_id='m'",
        "UPDATE council_organizer_seen SET version='revisited' WHERE session='s'",
        "UPDATE council_organizer_seen SET version='' WHERE session='s'",
        "UPDATE council_binding_meta SET salt=randomblob(32)",
        "UPDATE council_login SET scope='next'; UPDATE council_filing_suggestions SET scope='next'",
        "UPDATE council_projects SET name='renamed',paused=1 WHERE id='m'",
        "UPDATE council_discovery SET generation='next'",
        "UPDATE council_organizer SET enabled=0",
        "INSERT INTO council_binding_epochs VALUES('s',1)",
        "INSERT INTO council_memberships VALUES('s','p'); DELETE FROM council_memberships",
        "DELETE FROM council_filing_suggestions",
        "INSERT INTO council_projects VALUES('twin',1,'Peb-ble','','','','decisions',0)",
        "INSERT INTO council_receipts(request_id,operation,session_id,status) VALUES('r','submit','s','unknown')",
    ] {
        let mut db = suggested_db();
        let (mut req, row) = confirmation(&db);
        db.execute_batch(change).unwrap();
        if change.starts_with("UPDATE council_login") {
            req["scopeId"] = "next".into();
        }
        assert_eq!(mutate(&mut db, |tx| {
            assert!(ledger::reserve(tx, &req)?.is_none());
            confirm(tx, &req, &[row])
        }).unwrap_err(), STALE, "{change}");
        assert!(ledger::lookup(&db, "confirm").unwrap().is_none());
        assert_eq!(db.query_row("SELECT count(*) FROM council_memberships", [], |r| r.get::<_,i64>(0)).unwrap(), 0, "{change}");
    }
    // An identical match after disabling and resuming is a new suggestion,
    // even if the project, discovery generation and Agent stamp are unchanged.
    let mut db = suggested_db();
    let (old, row) = confirmation(&db);
    mutate(&mut db, |tx| {
        configure(tx, false)?;
        resume_local(tx)?;
        file(
            tx,
            &projects(tx)?,
            vec![evidence("s", "Pebble", true)],
            "offline:",
        )
    })
    .unwrap();
    let (new, _) = confirmation(&db);
    assert_ne!(old["stamp"], new["stamp"]);
    assert_eq!(
        mutate(&mut db, |tx| confirm(tx, &old, std::slice::from_ref(&row))).unwrap_err(),
        STALE
    );
    mutate(&mut db, |tx| confirm(tx, &new, &[row])).unwrap();
}

#[test]
fn suggestions_expire_on_scope_generation_project_and_eligibility_changes() {
    for change in [
        "UPDATE council_settings SET enabled=0; UPDATE council_settings SET enabled=1",
        "UPDATE council_organizer SET enabled=0; UPDATE council_organizer SET enabled=1",
        "UPDATE council_discovery SET generation='b'",
        "UPDATE council_discovery SET state='running'",
        "UPDATE council_login SET scope='changed'",
        "UPDATE council_projects SET paused=1 WHERE id='m'",
        "UPDATE council_projects SET name='Different' WHERE id='m'",
        "DELETE FROM council_projects WHERE id='m'",
        "UPDATE council_memory_projects SET removed=1",
        "INSERT INTO council_projects VALUES('twin',1,'PEB-BLE','','','','decisions',0)",
        "INSERT INTO council_receipts(request_id,operation,session_id,status) VALUES('r','submit','s','pending')",
        "INSERT INTO council_care_duties(id,record) VALUES('d','{\"duty\":{\"sourceId\":\"s\"}}')",
        "INSERT INTO council_suggestions VALUES(0,'Atlas','[]'); INSERT INTO council_suggested_streams VALUES('s',0,'[]')",
        "INSERT INTO council_binding_context(session,epoch) VALUES('s',0)",
        "INSERT INTO council_attention_snoozes VALUES('s','q',10,10,NULL,NULL)",
    ] {
        let db = suggested_db();
        db.execute_batch(change).unwrap();
        assert!(suggestions(&db).unwrap().is_empty(), "{change}");
    }
    let mut db = suggested_db();
    let catalog = projects(&db).unwrap();
    let mut miss = evidence("s", "Pebble", true);
    miss.topic = None;
    mutate(&mut db, |tx| file(tx, &catalog, vec![miss], "offline:")).unwrap();
    assert!(suggestions(&db).unwrap().is_empty());
    db.execute("UPDATE council_memory_projects SET revision=revision+1", [])
        .unwrap();
    assert_eq!(
        mutate(&mut db, |tx| file(
            tx,
            &catalog,
            vec![evidence("s", "Pebble", true)],
            "offline:"
        ))
        .unwrap_err(),
        STALE
    );
}

#[test]
fn commit_checks_current_ownership_history_duties_and_project_protection() {
    let mut db = setup();
    let catalog = projects(&db).unwrap();
    db.execute_batch(
        "INSERT INTO council_memberships VALUES('owned','p'),('unassigned','p');
        DELETE FROM council_memberships WHERE session_id='unassigned';
        INSERT INTO council_receipts(request_id,operation,session_id,status) VALUES
        ('r','submit','pending','pending'),('old','answer','history','rejected');
        INSERT INTO council_care_duties(id,record) VALUES('d','{\"duty\":{\"sourceId\":\"duty\"}}');
        INSERT INTO council_binding_context(session,epoch) VALUES('bound',0);
        INSERT INTO council_attention_snoozes VALUES('later','q',10,10,NULL,NULL);
        INSERT INTO council_suggestions VALUES(0,'prior','[]');",
    )
    .unwrap();
    // Leaving a project changes its direction revision, fencing old passes.
    assert_eq!(
        mutate(&mut db, |tx| file(tx, &catalog, vec![], "offline:")).unwrap_err(),
        STALE
    );
    let catalog = projects(&db).unwrap();
    let mut rows: Vec<_> = [
        "owned",
        "unassigned",
        "pending",
        "history",
        "duty",
        "bound",
        "later",
    ]
    .into_iter()
    .map(|id| evidence(id, "Nova", true))
    .collect();
    rows.extend([
        evidence("paused", "Violet", true),
        evidence("memory", "Pebble", true),
        evidence("existing", "Atlas", true),
        evidence("one", "BlueSky", false),
        evidence("two", "Bluesky", false),
        evidence("alone", "Rainfall", false),
    ]);
    mutate(&mut db, |tx| file(tx, &catalog, rows, "offline:")).unwrap();
    let all = ledger::membership(&db).unwrap();
    let groups = all["projects"].as_array().unwrap();
    assert_eq!(groups.len(), 4);
    assert_eq!(groups[0]["sessionIds"], json!(["one", "two"]));
    assert_eq!(groups[3]["sessionIds"], json!(["existing", "owned"]));
    assert_eq!(groups[3]["revision"], 2);
    assert_eq!(
        peers(
            &db,
            &[evidence("another", "Rainfall", false)],
            &["alone".into()]
        )
        .unwrap(),
        vec![("alone".to_owned(), None)]
    );
    assert_eq!(
        db.query_row("SELECT name FROM council_suggestions", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "prior"
    );
    assert_eq!(
        mutate(&mut db, |tx| file(tx, &catalog, vec![], "offline:")).unwrap_err(),
        STALE
    );
}

#[test]
fn failed_project_or_membership_writes_roll_back_the_entire_group_and_cache() {
    for table in ["council_projects", "council_memberships"] {
        let mut db = setup();
        let catalog = projects(&db).unwrap();
        db.execute_batch(&format!(
            "CREATE TRIGGER reject BEFORE INSERT ON {table}
            BEGIN SELECT RAISE(ABORT,'simulated failure'); END;"
        ))
        .unwrap();
        let rows = vec![evidence("s", "Moonrise", true)];
        assert_eq!(
            mutate(&mut db, |tx| file(tx, &catalog, rows, "offline:")).unwrap_err(),
            STORAGE
        );
        assert!(projects(&db).unwrap() == catalog);
        assert!(untouched(&db, "s").unwrap());
        assert_eq!(
            db.query_row("SELECT count(*) FROM council_organizer_seen", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn corroboration_is_bounded_and_does_not_resurrect_unlisted_peers() {
    let mut db = setup();
    let listed: Vec<_> = (0..6).map(|i| format!("old{i}")).collect();
    let catalog = projects(&db).unwrap();
    let misses = listed.iter().map(|id| evidence(id, id, false)).collect();
    mutate(&mut db, |tx| file(tx, &catalog, misses, "offline:")).unwrap();
    let next: Vec<_> = listed
        .iter()
        .map(|id| evidence(&format!("new{id}"), id, false))
        .collect();
    assert!(
        peers(&db, &[evidence("another", "unknown", false)], &listed)
            .unwrap()
            .is_empty()
    );
    assert!(peers(&db, &next, &[]).unwrap().is_empty());
    assert_eq!(peers(&db, &next, &listed).unwrap().len(), 4);
}

#[test]
fn body_evidence_must_identify_one_safe_subject() {
    let topic = |u: &str| cluster::topic(u, "New chat", ["atlas", "blue moon", "星河"].into_iter());
    for (user, name, strong) in [
        ("Project Orion: fix navigation", "Orion", true),
        ("为星河项目设计海报", "星河", true),
        ("项目名称：晨星。", "晨星", true),
        ("Update Blue Moon routes", "blue moon", true),
        ("Use OrbitDesk", "OrbitDesk", false),
        ("OrbitDesk now. Review OrbitDesk again.", "OrbitDesk", true),
    ] {
        let found = topic(user).unwrap_or_else(|| panic!("no topic for {user}"));
        assert_eq!((found.name.as_str(), found.strong), (name, strong));
    }
    for user in [
        "Project Orion, project Atlas",
        "Atlas and Blue Moon",
        "Project Atlas secret",
        "Project Solo /private",
        "Project Name",
        "Project Apollo and Project Delta",
        "Project Orion 12345",
        "continue",
        "Project Budget",
    ] {
        assert!(topic(user).is_none(), "{user}");
    }
    assert!(cluster::topic("continue", "Atlas", ["atlas"].into_iter()).is_none());
    assert!(cluster::topic("Project Atlas", "", ["atlas", "atlas"].into_iter()).is_none());
}

#[tokio::test]
async fn default_tick_files_only_fresh_local_evidence_even_with_decider_enabled() {
    let _home = TestHome::new("organize-local-only");
    let server = crate::remote::test_support::MockPlatform::start().await;
    crate::auth_store::set_future_login("organize-local", &format!("{}/api", server.url()))
        .unwrap();
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"local","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    mutate(&mut db, |tx| {
        account::remember(tx, &who)?;
        tx.execute_batch(
            "UPDATE council_settings SET enabled=1;
            UPDATE council_decider SET enabled=1,revision=2;
            UPDATE council_discovery SET generation='first',state='ready';
            INSERT INTO council_projects VALUES('m',1,'Pebble','','','','decisions',0);
            INSERT INTO council_memory_projects VALUES('m',1,0);
            INSERT INTO council_suggestions VALUES(0,'Pebble','[]');
            INSERT INTO council_suggested_streams VALUES('s',0,'[]')",
        )
        .unwrap();
        Ok(())
    })
    .unwrap();
    let mock = mock_agent();
    mock.default_data("list_sessions",json!({"sessions":[{"id":"s","cwd":".","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":123}]}));
    let no_model = || -> Result<Option<planner::Planner>> {
        panic!("a default tick must not resolve the configured planner")
    };
    let calls = server.requests().len();
    tick_with(&who, no_model).await.unwrap();
    assert!(mock.requests_of("get_session_presence").is_empty());
    assert!(mock.requests_of("get_session_entries").is_empty());
    db.execute_batch("DELETE FROM council_suggestions; UPDATE council_discovery SET generation='later'; UPDATE council_organizer SET started=0").unwrap();
    let mut state = get_state_payload("s", false);
    state["permissionLevel"] = "none".into();
    mock.default_data("get_state", state);
    for (rev, name) in [(1, "Pebble"), (2, "MeadowLark")] {
        let text = format!("Project {name}: prepare the spring exhibition.");
        let page = json!({"total":1,"nextOffset":1,"entries":[{"id":"u","kind":"user","role":"user","createdAtMs":1,"blocks":[{"kind":"text","text":text}],"run":{"status":"completed"}}]});
        mock.default_data("get_session_presence", json!({"databaseId":"db","restoreGeneration":"gen","sessions":[{"sessionId":"s","status":"present","revision":rev}]}));
        mock.push_data("get_session_entries", page.clone());
        mock.push_data(
            "get_session_entries",
            json!({"entries":[],"nextOffset":1,"total":1}),
        );
        mock.push_data("get_session_entries", page);
        tick_with(&who, no_model).await.unwrap();
        if rev == 1 {
            assert!(untouched(&db, "s").unwrap());
            assert_eq!(
                suggestions(&db).unwrap(),
                vec![json!({"projectId":"m","sessionId":"s"})]
            );
            db.execute("UPDATE council_organizer SET started=0", [])
                .unwrap();
        }
    }
    assert!(suggestions(&db).unwrap().is_empty());
    let view = ledger::membership(&db).unwrap();
    assert_eq!(view["projects"][0]["name"], "MeadowLark");
    assert_eq!(view["projects"][0]["sessionIds"], json!(["s"]));
    assert_eq!(view["projects"][1]["sessionIds"], json!([]));
    assert_eq!(server.requests().len(), calls);
    assert_eq!(
        db.query_row("SELECT calls FROM council_decider", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    account::sign_out().await;
}

#[tokio::test]
async fn only_verified_idle_version_is_filed_and_unchanged_misses_are_not_reread() {
    let _home = TestHome::new("organize");
    let server = crate::remote::test_support::MockPlatform::start().await;
    crate::auth_store::set_future_login("organize", &format!("{}/api", server.url())).unwrap();
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"id","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    mutate(&mut db, |tx| {
        account::remember(tx,&who)?;
        tx.execute_batch("UPDATE council_settings SET enabled=1; UPDATE council_discovery SET state='ready',generation='ready'").unwrap();
        Ok(())
    }).unwrap();
    let mock = mock_agent();
    mutate(&mut db, |tx| configure(tx, false)).unwrap();
    tick(&who).await.unwrap();
    assert!(mock.requests_of("list_sessions").is_empty());
    mutate(&mut db, |tx| configure(tx, true)).unwrap();
    mock.default_data("list_sessions",json!({"sessions":[{"id":"s","cwd":".","model":"future/test","queryCount":1,"isStreaming":false,"updatedAtMs":123}]}));
    let presence = |rev| json!({"databaseId":"db","restoreGeneration":"gen","sessions":[{"sessionId":"s","status":"present","revision":rev}]});
    mock.default_data("get_session_presence", presence(1));
    let mut state = get_state_payload("s", false);
    state["permissionLevel"] = "none".into();
    mock.default_data("get_state", state.clone());
    let page = |text: &str| json!({"total":1,"nextOffset":1,"entries":[{"id":"u","kind":"user","role":"user","createdAtMs":1,"blocks":[{"kind":"text","text":text}],"run":{"status":"completed"}}]});
    mock.default_data(
        "get_session_entries",
        json!({"entries":[],"nextOffset":0,"total":65,"hasMore":true}),
    );
    tick(&who).await.unwrap();
    tick(&who).await.unwrap();
    assert_eq!(mock.requests_of("list_sessions").len(), 1);
    let due = || {
        db.execute("UPDATE council_organizer SET started=0", [])
            .unwrap()
    };
    due();
    tick(&who).await.unwrap();
    assert_eq!(mock.requests_of("get_session_entries").len(), 1);
    mock.default_data("get_session_presence", presence(2));
    let row = page("Project MeadowLark: prepare the spring exhibition.");
    for stale in [true, false] {
        due();
        mock.push_data("get_session_entries", row.clone());
        mock.push_data(
            "get_session_entries",
            json!({"entries":[],"nextOffset":1,"total":1}),
        );
        mock.push_data("get_session_entries", row.clone());
        if stale {
            for rev in [2, 2, 3, 3] {
                mock.push_data("get_session_presence", presence(rev));
            }
        }
        tick(&who).await.unwrap();
        assert_eq!(untouched(&db, "s").unwrap(), stale);
    }
    let projects = ledger::membership(&db).unwrap();
    assert_eq!(projects["projects"][0]["name"], "MeadowLark");
    assert_eq!(projects["projects"][0]["sessionIds"], json!(["s"]));
    assert!(!projects.to_string().contains("spring"));
    for cmd in ["new_session", "prompt", "list_models"] {
        assert!(mock.requests_of(cmd).is_empty());
    }
    due();
    // A cheap revision check is needed for workstreams. No unchanged body
    // may be reread or classified a second time.
    let before = mock.requests_of("get_session_entries").len();
    let probes = mock.requests_of("get_session_presence").len();
    tick(&who).await.unwrap();
    assert_eq!(mock.requests_of("get_session_presence").len(), probes + 1);
    assert_eq!(mock.requests_of("get_session_entries").len(), before);
    // Recheck an already assigned member locally. Failed, empty and changed
    // reads must not consume the revision or change the project.
    mock.default_data("get_session_presence", presence(4));
    db.execute_batch(
        "INSERT INTO council_projects VALUES('unsafe',1,'/private/file','','','', 'decisions',0)",
    )
    .unwrap();
    let mut three = page("Project MeadowLark: prepare the exhibition.");
    for (id, text) in [("u2", "Choose a topic"), ("u3", "Gallery design")] {
        let mut turn = page(text)["entries"][0].clone();
        turn["id"] = id.into();
        three["entries"].as_array_mut().unwrap().push(turn);
    }
    three["total"] = 3.into();
    three["nextOffset"] = 3.into();
    due();
    mock.push_data(
        "get_session_entries",
        json!({"total":0,"nextOffset":0,"entries":[]}),
    );
    tick(&who).await.unwrap();
    due();
    mock.push_data("get_session_entries", three.clone());
    mock.push_data("get_session_presence", presence(4));
    mock.push_data("get_session_presence", presence(4));
    mock.push_data(
        "get_session_presence",
        json!({"databaseId":"db","restoreGeneration":"gen","sessions":[]}),
    );
    tick(&who).await.unwrap();
    due();
    mock.push_data("get_session_entries", three.clone());
    mock.push_data(
        "get_session_entries",
        json!({"total":3,"nextOffset":3,"entries":[]}),
    );
    mock.push_data(
        "get_session_entries",
        json!({"total":3,"nextOffset":3,"entries":[three["entries"][2]]}),
    );
    tick(&who).await.unwrap();
    let count = mock.requests_of("get_session_entries").len();
    due();
    tick(&who).await.unwrap();
    assert_eq!(mock.requests_of("get_session_entries").len(), count);
    due();
    let (entered, started) = tokio::sync::oneshot::channel();
    let (reply, data) = tokio::sync::oneshot::channel();
    mock.push("list_sessions", Reply::Deferred { entered, data });
    let cancel = async {
        timeout(Duration::from_secs(3), started)
            .await
            .unwrap()
            .unwrap();
        db.execute_batch(
            "UPDATE council_organizer SET enabled=0; UPDATE council_organizer SET enabled=1",
        )
        .unwrap();
        reply.send(json!({"sessions":[]})).unwrap();
    };
    let (result, ()) = tokio::join!(tick(&who), cancel);
    assert_eq!(result.unwrap_err(), STALE);
    account::sign_out().await;
    assert!(!enabled(&db).unwrap());
    tick(&who).await.unwrap();
    crate::auth_store::set_future_login("rotated", &format!("{}/api", server.url())).unwrap();
    assert_eq!(tick(&who).await.unwrap_err(), crate::council::SCOPE);
}
