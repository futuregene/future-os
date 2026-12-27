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
fn leases_are_opt_in_durable_and_die_on_generation_scope_or_either_switch() {
    let mut db = setup();
    let at = now();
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
