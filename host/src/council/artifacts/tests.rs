use super::*;
use crate::council::{ledger, mutate, watch};
use crate::test_support::agent::TestHome;
use future_agent::{Manager, Session, SessionEntry};
use uuid::Uuid;

const ANSWER: &str = "结果：42\nReviewed totals.";
const INLINE: &str = "Report: totals by region";

fn fixture() -> Connection {
    // Exercise real Agent encoding, including native UUIDs, segmented text and
    // a newer, unrelated run. No live Agent or model calls.
    let manager = Manager::new(crate::future_home_root().join("agent/sessions"));
    manager.initialize().unwrap();
    let agent = Connection::open(manager.database_path()).unwrap();
    let source: String = agent
        .query_row(
            "SELECT value FROM storage_meta WHERE key='database_id'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut session = Session::new(".", "synthetic");
    let sid = &session.id;
    let request = Uuid::new_v4().to_string();
    let run = format!("council_{}", hash_fields(&[&source, sid, &request]));
    session.entries.push(SessionEntry::session_info(
        json!({"cwd":".","model":"synthetic"}),
        String::new(),
        String::new(),
    ));
    for (key, text) in [(run.as_str(), ANSWER), ("newer", "unrelated")] {
        session.entries.push(SessionEntry::run_started(key, 1));
        let mut answer = SessionEntry::new_assistant(
            json!([{"type":"reasoning","text":"private"},{"type":"text","text":text}]),
            vec![],
        );
        answer.meta = Some(json!({"run_id":key}));
        session.entries.push(answer);
        session
            .entries
            .push(SessionEntry::run_terminal(key, "completed", 1, 1, None));
    }
    manager.save(&session).unwrap();

    let mut db = crate::council::open(std::path::Path::new(":memory:")).unwrap();
    init(&db).unwrap();
    mutate(&mut db, |tx| {
        ledger::apply(tx,&json!({"op":"enable","requestId":"on","enabled":true}))?;
        let p=ledger::apply(tx,&json!({"op":"saveProject","requestId":"p","name":"test","goal":"","description":"","brief":"","paused":false}))?["entryId"].clone();
        ledger::apply(tx,&json!({"op":"assign","requestId":"a","sessionId":sid,"projectId":p,"previousProjectId":null}))?;
        let submit=json!({"op":"submit","sessionId":sid,"projectId":p,"requestId":request,"text":"report","phase":"review","intent":"delegate","accept":"check totals","nowMs":1});
        ledger::reserve(tx,&submit)?;
        let mut receipt=ledger::apply(tx,&submit)?;
        watch::handoff(tx,field(&receipt,"entryId")?,"review",1)?;
        receipt["status"]="accepted".into();
        receipt["runId"]=json!(run);
        ledger::settle(tx,&receipt)
    }).unwrap();
    let app = app();
    app.execute_batch("INSERT INTO workspaces(id,name,kind,path,created_at,updated_at) VALUES ('w','w','user','.',1,1);
        INSERT INTO threads(id,workspace_id,mode,title,created_at,updated_at) VALUES('t','w','workspace','Test',1,1),('other','w','workspace','Other',1,1);
        INSERT INTO runs(id,thread_id,status,created_at,updated_at) VALUES('newer','t','completed',1,1);").unwrap();
    app.execute("UPDATE threads SET agent_session_id=? WHERE id='t'", [sid])
        .unwrap();
    app.execute(
        "INSERT INTO runs(id,thread_id,status,created_at,updated_at) VALUES(?,'t','completed',1,1)",
        [&run],
    )
    .unwrap();
    app.execute("INSERT INTO artifacts(id,workspace_id,thread_id,run_id,title,artifact_type,content,content_storage,path,created_at,updated_at,deleted_at) VALUES
        ('inline','w','t',?1,'Report','document',?2,'inline',NULL,1,1,NULL),
        ('wrong-thread','w','other',?1,'other','document','bad','inline',NULL,1,1,NULL),
        ('wrong-run','w','t','newer','other','document','bad','inline',NULL,1,1,NULL),
        ('deleted','w','t',?1,'other','document','bad','inline',NULL,1,1,2),
        ('path','w','t',?1,'other','document','bad','inline','../escape',1,1,NULL),
        ('file','w','t',?1,'other','document','bad','file',NULL,1,1,NULL)",params![run,INLINE]).unwrap();
    db
}

fn app() -> Connection {
    Connection::open(future_app_settings::app_db_path().unwrap()).unwrap()
}

fn row(db: &Connection) -> Value {
    let mut view = ledger::snapshot(db).unwrap();
    project(db, &mut view).unwrap();
    view["entries"][0].take()
}

fn request(row: &Value, index: usize) -> Value {
    json!({"op":"preview","id":row["id"],"revision":row["revision"],"artifactId":row["artifacts"][index]["id"]})
}

fn resolve(db: &mut Connection, outcome: &str, build: &str, proof: Option<&Value>) -> Result<()> {
    let row = row(db);
    let mut req = json!({"op":"resolveWork","id":row["id"],"revision":row["revision"],"outcome":outcome,"buildId":build,"evidence":"human check","requestId":Uuid::new_v4().to_string(),"nowMs":10});
    if let Some(p) = proof {
        req["artifactId"] = p["id"].clone();
        req["artifactDigest"] = p["digest"].clone();
    }
    crate::council::store(db, &req, true).map(|_| ())
}

#[test]
fn projection_lists_only_matching_outputs_and_preview_never_includes_other_blocks() {
    let _home = TestHome::new("proof-source");
    let db = fixture();
    let work = row(&db);
    let items = work["artifacts"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{items:?}");
    for (i, body) in [INLINE, ANSWER].into_iter().enumerate() {
        assert_eq!(items[i].as_object().unwrap().len(), 2);
        let preview = preview(&db, &request(&work, i)).unwrap();
        assert_eq!(
            preview,
            json!({"workId":work["id"],"runId":work["runId"],"revision":work["revision"],"id":items[i]["id"],"title":items[i]["title"],"content":body,"mime":"text/plain","digest":format!("{:x}",Sha256::digest(body.as_bytes()))})
        );
    }
}

#[test]
fn only_current_membership_revision_and_exact_receipt_can_open_or_bind() {
    let _home = TestHome::new("proof-scope");
    let mut db = fixture();
    let work = row(&db);
    let req = request(&work, 0);
    let proof = preview(&db, &req).unwrap();
    for (k, v) in [
        ("artifactId", json!("../file")),
        ("artifactId", json!("0".repeat(64))),
        ("path", json!("file:///escape")),
        ("sessionId", json!("other")),
        ("id", json!("other")),
        ("revision", json!(1)),
    ] {
        let mut invalid = req.clone();
        invalid[k] = v;
        assert!(preview(&db, &invalid).is_err(), "{invalid}");
    }
    for sql in [
        "UPDATE council_projects SET paused=1",
        "DELETE FROM council_memberships",
        "UPDATE council_receipts SET session_id='other'",
        "UPDATE council_receipts SET run_id='other'",
        "DELETE FROM council_handoffs",
    ] {
        db.execute_batch("SAVEPOINT bad").unwrap();
        db.execute_batch(sql).unwrap();
        assert!(preview(&db, &req).is_err(), "{sql}");
        assert!(row(&db).get("artifacts").is_none());
        db.execute_batch("ROLLBACK TO bad; RELEASE bad").unwrap();
    }
    db.execute_batch("DELETE FROM council_memberships").unwrap();
    assert!(resolve(&mut db, "delivered", "a", Some(&proof)).is_err());
    db.execute_batch("UPDATE council_settings SET enabled=0")
        .unwrap();
    assert_eq!(preview(&db, &req).unwrap_err(), super::super::DISABLED);
}

#[test]
fn delivery_locks_exact_proof_and_build_while_manual_work_remains_manual() {
    let _home = TestHome::new("proof-verdict");
    let mut db = fixture();
    let work = row(&db);
    let a = preview(&db, &request(&work, 0)).unwrap();
    let b = preview(&db, &request(&work, 1)).unwrap();
    resolve(&mut db, "delivered", "a", Some(&a)).unwrap();
    assert!(preview(&db, &request(&work, 0)).is_err());
    let current = row(&db);
    assert_eq!(current["artifactId"], a["id"]);
    assert_eq!(current["artifactDigest"], a["digest"]);
    for (outcome, build, proof) in [
        ("verified", "a", None),
        ("verified", "b", Some(&a)),
        ("verified", "a", Some(&b)),
        ("delivered", "a", None),
        ("delivered", "b", Some(&a)),
        ("delivered", "a", Some(&b)),
    ] {
        assert!(
            resolve(&mut db, outcome, build, proof).is_err(),
            "{outcome} {build}"
        );
        assert_eq!(row(&db), current);
    }
    resolve(&mut db, "verified", "a", Some(&a)).unwrap();
    resolve(&mut db, "rework", "a", None).unwrap();
    resolve(&mut db, "delivered", "b", Some(&b)).unwrap();
    assert!(resolve(&mut db, "verified", "b", Some(&a)).is_err());
    resolve(&mut db, "verified", "b", Some(&b)).unwrap();
    resolve(&mut db, "delivered", "manual", None).unwrap();
    assert!(row(&db).get("artifactId").is_none());
    assert!(resolve(&mut db, "verified", "manual", Some(&b)).is_err());
    resolve(&mut db, "verified", "manual", None).unwrap();
}

#[test]
fn replacement_deletion_and_digest_mismatch_never_authorize_a_verdict() {
    let _home = TestHome::new("proof-replaced");
    let mut db = fixture();
    let req = request(&row(&db), 0);
    let proof = preview(&db, &req).unwrap();
    let mut spoof = proof.clone();
    spoof["digest"] = json!("0".repeat(64));
    assert!(resolve(&mut db, "delivered", "v1", Some(&spoof)).is_err());
    resolve(&mut db, "delivered", "v1", Some(&proof)).unwrap();
    let req = request(&row(&db), 0);
    let app = app();
    app.execute(
        "UPDATE artifacts SET content='changed' WHERE id='inline'",
        [],
    )
    .unwrap();
    assert!(preview(&db, &req).is_err());
    let replacement = preview(&db, &request(&row(&db), 0)).unwrap();
    assert_ne!(replacement["id"], proof["id"]);
    for p in [&proof, &replacement] {
        assert!(resolve(&mut db, "verified", "v1", Some(p)).is_err());
    }
    app.execute(
        "UPDATE artifacts SET content=?,deleted_at=3 WHERE id='inline'",
        [INLINE],
    )
    .unwrap();
    assert!(preview(&db, &req).is_err());
    assert_eq!(row(&db)["artifactDigest"], proof["digest"]);
    assert!(resolve(&mut db, "verified", "v1", Some(&proof)).is_err());
    resolve(&mut db, "rework", "v1", None).unwrap();
}

#[test]
fn oversized_or_active_content_and_damaged_sealed_bytes_are_not_candidates() {
    let _home = TestHome::new("proof-bounds");
    let db = fixture();
    let req = request(&row(&db), 1);
    let app = app();
    for body in [
        "<script>alert(1)</script>",
        "<svg onload=bad>",
        "hidden\0tail",
        "\u{202e}bad",
        &"界".repeat(MAX_BYTES / 3 + 1),
    ] {
        app.execute("UPDATE artifacts SET content=? WHERE id='inline'", [body])
            .unwrap();
        assert_eq!(row(&db)["artifacts"].as_array().unwrap().len(), 1);
    }
    let agent = Connection::open(crate::future_home_root().join("agent/agent.db")).unwrap();
    assert_eq!(
        agent
            .execute(
                "UPDATE content_segments SET body='changed' WHERE body=?",
                [ANSWER]
            )
            .unwrap(),
        1
    );
    assert!(preview(&db, &req).is_err());
    assert!(row(&db).get("artifacts").is_none());
    app.execute("UPDATE artifacts SET content=? WHERE id='inline'", [INLINE])
        .unwrap();
    agent
        .execute(
            "UPDATE storage_meta SET value='other' WHERE key='database_id'",
            [],
        )
        .unwrap();
    assert!(row(&db).get("artifacts").is_none());
}

#[test]
fn stale_or_partial_pairs_and_failed_ledger_writes_leave_no_binding_or_receipt() {
    let _home = TestHome::new("proof-rollback");
    let mut db = fixture();
    let work = row(&db);
    let proof = preview(&db, &request(&work, 0)).unwrap();
    let req = json!({"op":"resolveWork","id":work["id"],"revision":work["revision"],
        "outcome":"delivered","buildId":"v1","evidence":"valid","requestId":"delivery","nowMs":10,
        "artifactId":proof["id"],"artifactDigest":proof["digest"]});
    for key in ["artifactId", "artifactDigest", "evidence"] {
        let mut invalid = req.clone();
        invalid.as_object_mut().unwrap().remove(key);
        assert!(crate::council::store(&mut db, &invalid, false).is_err());
        assert_eq!(row(&db), work);
        assert!(ledger::lookup(&db, "delivery").unwrap().is_none());
        assert_eq!(
            db.query_row("SELECT count(*) FROM council_artifact_bindings", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap(),
            0
        );
    }
    let receipt = crate::council::store(&mut db, &req, false).unwrap();
    assert_eq!(crate::council::store(&mut db, &req, true).unwrap(), receipt);
    let mut stale = req;
    stale["requestId"] = "stale".into();
    assert_eq!(
        crate::council::store(&mut db, &stale, false).unwrap_err(),
        CONFLICT
    );
}

#[test]
fn archived_or_tombstoned_sources_and_incomplete_runs_are_not_live_evidence() {
    let _home = TestHome::new("proof-tombstone");
    let db = fixture();
    let work = row(&db);
    let req = request(&work, 0);
    let app = app();
    for (sql, undo) in [
        (
            "UPDATE threads SET archived_at=2",
            "UPDATE threads SET archived_at=NULL",
        ),
        (
            "UPDATE workspaces SET deleted_at=2",
            "UPDATE workspaces SET deleted_at=NULL",
        ),
        (
            "UPDATE runs SET status='running'",
            "UPDATE runs SET status='completed'",
        ),
        (
            "INSERT INTO thread_sources VALUES ('t','s','other','0')",
            "DELETE FROM thread_sources",
        ),
    ] {
        app.execute_batch(sql).unwrap();
        assert!(preview(&db, &req).is_err(), "{sql}");
        assert!(preview(&db, &request(&work, 1)).is_err(), "{sql}");
        app.execute_batch(undo).unwrap();
        assert_eq!(preview(&db, &req).unwrap()["content"], INLINE);
    }
    app.execute_batch("UPDATE threads SET agent_session_id='other' WHERE id='t'")
        .unwrap();
    assert!(preview(&db, &req).is_err());
    assert!(preview(&db, &request(&work, 1)).is_err());
    app.execute(
        "UPDATE threads SET agent_session_id=? WHERE id='t'",
        [work["sessionId"].as_str().unwrap()],
    )
    .unwrap();
    app.execute(
        "INSERT INTO agent_delete_outbox(session_id,requested_at) VALUES(?,1)",
        [work["sessionId"].as_str().unwrap()],
    )
    .unwrap();
    assert!(row(&db).get("artifacts").is_none());
    app.execute_batch("DELETE FROM agent_delete_outbox")
        .unwrap();
    let agent = Connection::open(crate::future_home_root().join("agent/agent.db")).unwrap();
    agent
        .execute_batch("INSERT INTO session_tombstones SELECT id,1 FROM sessions")
        .unwrap();
    assert!(row(&db).get("artifacts").is_none());
    agent
        .execute_batch("DELETE FROM session_tombstones; UPDATE runs SET status='running'")
        .unwrap();
    assert!(row(&db).get("artifacts").is_none());
    agent
        .execute_batch("UPDATE runs SET status='completed'")
        .unwrap();
    assert_eq!(row(&db), work);
    // An Agent-only session has no conflicting GUI store record.
    app.execute_batch("DELETE FROM artifacts; DELETE FROM runs; DELETE FROM threads")
        .unwrap();
    assert_eq!(preview(&db, &request(&work, 1)).unwrap()["content"], ANSWER);
    agent
        .execute_batch("DELETE FROM entries WHERE entry_type='run_terminal'")
        .unwrap();
    assert!(row(&db).get("artifacts").is_none());
}

#[test]
fn bounded_gzip_preserves_original_seal_but_rejects_oversized_expansion() {
    use std::io::Write;
    let _home = TestHome::new("proof-compressed");
    let db = fixture();
    let req = request(&row(&db), 1);
    let before = preview(&db, &req).unwrap();
    let agent = Connection::open(crate::future_home_root().join("agent/agent.db")).unwrap();
    let id: i64 = agent
        .query_row(
            "SELECT content_id FROM content_segments WHERE body=?",
            [ANSWER],
            |r| r.get(0),
        )
        .unwrap();
    agent
        .execute(
            "INSERT INTO content_compressed(content_id,encoding) VALUES (?,'gzip')",
            [id],
        )
        .unwrap();
    let replace = |s: &str| {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(s.as_bytes()).unwrap();
        agent
            .execute(
                "UPDATE content_segments SET body=? WHERE content_id=?",
                params![encoder.finish().unwrap(), id],
            )
            .unwrap();
    };
    replace(ANSWER);
    assert_eq!(preview(&db, &req).unwrap(), before);
    replace(&"a".repeat(MAX_BYTES * 2));
    assert!(preview(&db, &req).is_err());
}

#[cfg(unix)]
#[test]
fn symlinked_agent_directory_cannot_authorize_even_real_bytes() {
    use std::{fs, os::unix::fs::symlink};
    let _home = TestHome::new("proof-link");
    let db = fixture();
    let work = row(&db);
    let root = crate::future_home_root();
    let dir = root.join("agent");
    let moved = root.join("different");
    fs::rename(&dir, &moved).unwrap();
    symlink(&moved, &dir).unwrap();
    assert!(row(&db).get("artifacts").is_none());
    assert!(preview(&db, &request(&work, 1)).is_err());
    fs::remove_file(&dir).unwrap();
    fs::rename(&moved, &dir).unwrap();
    assert_eq!(row(&db), work);
}
