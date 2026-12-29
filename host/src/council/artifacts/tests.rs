use super::*;
use crate::council::{ledger, mutate, watch};
use crate::test_support::agent::TestHome;
use future_agent::{Manager, Session, SessionEntry};
use uuid::Uuid;

mod files;
mod pictures;

const ANSWER: &str = "结果：42\nReviewed totals.";
const INLINE: &str = "Report: totals by region";

const CHOICE: &str = "```futureos-choice\ntitle: Which?\noption: a | A\noption: b | B\n```";

fn fixture() -> Connection {
    with_reply(ANSWER, false)
}

fn with_reply(reply: &str, continuation: bool) -> Connection {
    with_blocks(text_blocks(reply), continuation)
}

fn text_blocks(text: &str) -> Value {
    json!([{"type":"reasoning","text":"private"},{"type":"text","text":text}])
}

fn with_blocks(blocks: Value, continuation: bool) -> Connection {
    with_history(blocks, continuation, |_| Vec::new())
}

fn with_history(
    blocks: Value,
    continuation: bool,
    mut tools: impl FnMut(usize) -> Vec<SessionEntry>,
) -> Connection {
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
        json!({"cwd":crate::future_home_root().join("workspace"),"model":"synthetic"}),
        String::new(),
        String::new(),
    ));
    let next = format!("council_{}", hash_fields(&[&source, sid, "followup"]));
    let mut runs = vec![(run.as_str(), blocks), ("newer", text_blocks("unrelated"))];
    if continuation {
        runs.push((&next, text_blocks(ANSWER)));
    }
    for (index, (key, content)) in runs.into_iter().enumerate() {
        session.entries.push(SessionEntry::run_started(key, 1));
        for mut entry in tools(index) {
            entry.meta = Some(json!({"run_id":key}));
            session.entries.push(entry);
        }
        let mut answer = SessionEntry::new_assistant(content, vec![]);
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
        ledger::settle(tx,&receipt)?;
        if continuation {
            let input = json!({"op":"answer","requestId":"followup","sessionId":sid,"questionId":"q","selectedIds":["b"],"text":""});
            ledger::reserve(tx,&input)?;
            tx.execute("INSERT INTO council_entries(id,project_id,session_id,request_id,kind,title,body,updated_at_ms,status,acceptance,source_id)
                SELECT 'child',project_id,session_id,'followup','work',title,body,updated_at_ms+1,'pending',acceptance,id
                FROM council_entries WHERE request_id=?", [&request]).unwrap();
            watch::handoff(tx,"child","review",2)?;
            ledger::settle(tx,&json!({"requestId":"followup","entryId":"child","runId":next,"status":"accepted"}))?;
        }
        Ok(())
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
    let mut req = json!({"op":"resolveWork","id":row["id"],"revision":row["revision"],"outcome":outcome,"buildId":build,"evidence":"human check","requestId":Uuid::new_v4().to_string(),"nowMs":crate::council::now()+100});
    if let Some(p) = proof {
        req["artifactId"] = p["id"].clone();
        req["artifactDigest"] = p["digest"].clone();
    }
    crate::council::store(db, &req, true).map(|_| ())
}

fn activate(db: &mut Connection, work: &Value, target: &str, check: &str) {
    let at = crate::council::now() - 1000;
    let draft = json!({"op":"saveDuty","requestId":"draft","nowMs":at,"duty":{
        "projectId":work["projectId"],"sourceId":work["sessionId"],"title":"Check report",
        "target":target,"check":check,"freshnessMs":60_000,"expiresAtMs":at+3_600_000}});
    let saved = crate::council::store(db, &draft, true).unwrap();
    let enable = json!({"op":"controlDuty","requestId":"activate","nowMs":at+1,
        "action":"activate","id":saved["entryId"],"revision":1});
    crate::council::store(db, &enable, true).unwrap();
}

fn duty(db: &Connection) -> Value {
    crate::council::care::snapshot(db).unwrap()["duties"][0].take()
}

#[test]
fn inline_integrity_is_an_independent_precommitted_byte_check_not_a_general_pass() {
    for (case, expected) in [
        ("pinned", "healthy"),
        ("mismatch", "deviated"),
        ("stale", "unknown"),
        ("reactivated", "unknown"),
        ("rework", "deviated"),
        ("manual", "unknown"),
        ("answer", "unknown"),
        ("late", "unknown"),
        ("other-check", "unknown"),
        ("other-build", "unknown"),
    ] {
        let _home = TestHome::new("proof-inline-measure");
        let mut db = fixture();
        let work = row(&db);
        let proof = preview(&db, &request(&work, usize::from(case == "answer"))).unwrap();
        let expected_bytes = match case {
            "answer" => ANSWER,
            "mismatch" => "different bytes",
            _ => INLINE,
        };
        let target = format!("sha256:{:x}", Sha256::digest(expected_bytes.as_bytes()));
        let check = if case == "other-check" {
            "test on phone"
        } else {
            "council:inline-sha256:v1"
        };
        activate(&mut db, &work, &target, check);
        if case != "late" {
            db.execute(
                "UPDATE council_handoffs SET created_ms=?",
                [crate::council::now()],
            )
            .unwrap();
        }
        let build = if case == "other-build" {
            "alternate"
        } else {
            &target
        };
        resolve(
            &mut db,
            "delivered",
            build,
            (case != "manual").then_some(&proof),
        )
        .unwrap();
        if case == "stale" {
            app()
                .execute(
                    "UPDATE artifacts SET content='changed' WHERE id='inline'",
                    [],
                )
                .unwrap();
        }
        if case == "reactivated" {
            let at = crate::council::now() + 1;
            for action in ["pause", "resume"] {
                let d = duty(&db);
                let req = json!({"op":"controlDuty","requestId":action,"nowMs":at,
                    "action":action,"id":d["id"],"revision":d["revision"]});
                crate::council::store(&mut db, &req, true).unwrap();
            }
        }
        if case == "rework" {
            resolve(&mut db, "rework", build, None).unwrap();
        }
        watch::refresh(&mut db).unwrap();
        assert_eq!(duty(&db)["health"], expected, "{case}");
        assert_eq!(
            row(&db)["status"],
            if case == "rework" {
                "rework"
            } else {
                "delivered"
            }
        );
        if case == "pinned" {
            assert!(duty(&db)["evidence"].as_str().unwrap().contains(&target));
        }
        if !matches!(case, "stale" | "rework") {
            resolve(
                &mut db,
                "verified",
                build,
                (case != "manual").then_some(&proof),
            )
            .unwrap();
            watch::refresh(&mut db).unwrap();
            assert_eq!(duty(&db)["health"], expected, "{case}");
        }
        let observations: i64 = db
            .query_row("SELECT count(*) FROM council_care_reports", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(observations, i64::from(expected != "unknown"), "{case}");
    }
}

#[test]
fn human_approval_and_matching_final_text_never_measure_health_or_reward_the_model() {
    let _home = TestHome::new("proof-human");
    let mut db = fixture();
    let work = row(&db);
    activate(&mut db, &work, "release", "test on a phone");
    let agent = Connection::open(crate::future_home_root().join("agent/agent.db")).unwrap();
    agent.execute_batch("UPDATE entries SET content_json=json_set(content_json,'$.model','provider/model') WHERE entry_type='run_terminal'").unwrap();
    assert!(
        crate::council::results::telemetry(&db, work["runId"].as_str().unwrap())
            .unwrap()
            .is_some()
    );
    let proof = preview(&db, &request(&work, 1)).unwrap();
    resolve(&mut db, "delivered", "release", Some(&proof)).unwrap();
    resolve(&mut db, "verified", "release", Some(&proof)).unwrap();
    assert_eq!(row(&db)["status"], "verified");
    assert!(!watch::has_pending(&db).unwrap());
    // Simulate a positive still queued at upgrade, before the observer ran.
    db.execute_batch("INSERT OR IGNORE INTO council_verifications(work,revision,at_ms,outcome,build)
        SELECT work_id,revision,at_ms,outcome,build_id FROM council_outcomes WHERE outcome='verified'").unwrap();
    watch::refresh(&mut db).unwrap();
    assert!(!watch::has_pending(&db).unwrap());
    assert_eq!(duty(&db)["health"], "unknown");
    assert_eq!(duty(&db)["coverage"], "baseline");
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_policy_samples", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    resolve(&mut db, "rework", "release", None).unwrap();
    watch::refresh(&mut db).unwrap();
    assert_eq!(duty(&db)["health"], "deviated");
    let sample: String = db
        .query_row("SELECT outcome FROM council_policy_samples", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(sample, "rework");
    resolve(&mut db, "delivered", "manual", None).unwrap();
    resolve(&mut db, "verified", "manual", None).unwrap();
    assert!(!watch::has_pending(&db).unwrap());
    watch::refresh(&mut db).unwrap();
    assert_eq!(duty(&db)["health"], "deviated");
    let sample: String = db
        .query_row("SELECT outcome FROM council_policy_samples", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(sample, "rework");
}

#[test]
fn an_unmarked_choice_in_the_actual_reply_blocks_manual_and_inline_delivery() {
    let _home = TestHome::new("proof-choice");
    let mut db = with_reply(CHOICE, false);
    for outcome in ["rework", "failed"] {
        assert_eq!(resolve(&mut db, outcome, "a", None).unwrap_err(), CONFLICT);
        assert_eq!(row(&db)["status"], "accepted");
        assert!(!watch::has_pending(&db).unwrap());
    }
    assert_eq!(
        resolve(&mut db, "delivered", "a", None).unwrap_err(),
        CONFLICT
    );
    assert!(row(&db).get("artifacts").is_none());
}

#[test]
fn answer_is_a_new_run_and_only_its_exact_output_can_be_accepted() {
    let _home = TestHome::new("proof-continuation");
    let mut db = with_reply(CHOICE, true);
    let child = row(&db);
    assert_eq!(child["id"], "child");
    let proof = preview(&db, &request(&child, 0)).unwrap();
    assert_eq!(proof["content"], ANSWER);
    assert_eq!(proof["runId"], child["runId"]);
    activate(&mut db, &child, "report-v1", "Check report");
    resolve(&mut db, "delivered", "report-v1", Some(&proof)).unwrap();
    resolve(&mut db, "verified", "report-v1", Some(&proof)).unwrap();
    watch::refresh(&mut db).unwrap();
    assert_eq!(duty(&db)["health"], "unknown");
    assert_eq!(duty(&db)["coverage"], "baseline");
    let parent = &ledger::snapshot(&db).unwrap()["entries"][1];
    assert_eq!(parent["id"], child["sourceId"]);
    assert_eq!(parent["status"], "accepted");
    assert_ne!(parent["runId"], child["runId"]);
}

#[test]
fn even_a_clean_old_reply_cannot_supersede_its_continuation_or_a_failure() {
    let _home = TestHome::new("proof-superseded");
    let mut db = with_reply("Earlier reply", true);
    let mut view = ledger::snapshot(&db).unwrap();
    project(&db, &mut view).unwrap();
    let parent = &view["entries"][1];
    assert!(parent.get("artifacts").is_none());
    let stale = json!({"op":"resolveWork","requestId":"old","nowMs":20,
        "id":parent["id"],"revision":parent["revision"],"buildId":"old","outcome":"delivered","evidence":"ok"});
    assert_eq!(
        crate::council::store(&mut db, &stale, false).unwrap_err(),
        CONFLICT
    );
    let proof = preview(&db, &request(&row(&db), 0)).unwrap();
    resolve(&mut db, "failed", "a", None).unwrap();
    assert_eq!(
        resolve(&mut db, "delivered", "b", None).unwrap_err(),
        CONFLICT
    );
    resolve(&mut db, "rework", "a", None).unwrap();
    assert_eq!(
        resolve(&mut db, "delivered", "b", Some(&proof)).unwrap_err(),
        CONFLICT
    );
}

#[test]
fn every_positive_transition_rechecks_the_authoritative_terminal_even_without_a_digest() {
    let _home = TestHome::new("proof-terminal");
    let mut db = fixture();
    let agent = Connection::open(crate::future_home_root().join("agent/agent.db")).unwrap();
    let work = row(&db);
    let proof = preview(&db, &request(&work, 0)).unwrap();
    resolve(&mut db, "delivered", "manual", None).unwrap();
    agent.execute_batch("CREATE TEMP TABLE original AS SELECT position,content_json FROM entries WHERE entry_type='run_terminal'").unwrap();
    for sql in [
        "UPDATE runs SET status='running'",
        "UPDATE runs SET status='cancelled'",
        "UPDATE runs SET error='failed'",
        "UPDATE entries SET content_json=json_set(content_json,'$.offers_choice',json('true')) WHERE entry_type='run_terminal'",
        "UPDATE entries SET content_json=json_set(content_json,'$.error','failed') WHERE entry_type='run_terminal'",
        "UPDATE entries SET content_json=json_set(content_json,'$.state','cancelled') WHERE entry_type='run_terminal'",
        "UPDATE entries SET role='tool' WHERE entry_type='assistant'",
        "UPDATE entries SET entry_type='start_missing' WHERE entry_type='run_started'",
        "UPDATE entries SET entry_type='missing' WHERE entry_type='run_terminal'",
    ] {
        agent.execute_batch(sql).unwrap();
        assert_eq!(resolve(&mut db, "verified", "manual", None).unwrap_err(), CONFLICT, "{sql}");
        assert_eq!(resolve(&mut db, "delivered", "new", None).unwrap_err(), CONFLICT, "{sql}");
        assert_eq!(resolve(&mut db, "delivered", "inline", Some(&proof)).unwrap_err(), CONFLICT, "{sql}");
        agent.execute_batch("UPDATE runs SET status='completed',error=NULL;
            UPDATE entries SET role='assistant' WHERE entry_type='assistant';
            UPDATE entries SET entry_type='run_started' WHERE entry_type='start_missing';
            UPDATE entries SET entry_type='run_terminal',content_json=(SELECT content_json FROM original WHERE position=entries.position)
            WHERE position IN (SELECT position FROM original)").unwrap();
    }
    resolve(&mut db, "verified", "manual", None).unwrap();
}

#[test]
fn projection_lists_only_matching_outputs_and_preview_never_includes_other_blocks() {
    let _home = TestHome::new("proof-source");
    let db = fixture();
    let work = row(&db);
    let items = work["artifacts"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{items:?}");
    for (i, body) in [INLINE, ANSWER].into_iter().enumerate() {
        assert_eq!(items[i].as_object().unwrap().len(), 3);
        assert_eq!(items[i]["mime"], "text/plain");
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

#[test]
fn projection_never_attaches_a_binding_to_unrelated_or_stale_rows() {
    let _home = TestHome::new("proof-mixed-view");
    let mut db = fixture();
    let proof = preview(&db, &request(&row(&db), 0)).unwrap();
    resolve(&mut db, "delivered", "report", Some(&proof)).unwrap();
    let current = ledger::snapshot(&db).unwrap()["entries"][0].take();
    let mut rows = vec![
        json!({"kind":"idea","text":"draft"}),
        json!({"kind":"work","status":"pending"}),
    ];
    for key in ["sessionId", "runId"] {
        let mut stale = current.clone();
        stale[key] = "unrelated".into();
        rows.push(stale);
    }
    let mut view = json!({"entries":rows});
    view["entries"].as_array_mut().unwrap().push(current);
    project(&db, &mut view).unwrap();
    let projected = view["entries"].as_array().unwrap();
    assert_eq!(&projected[..rows.len()], rows.as_slice());
    assert_eq!(projected[rows.len()]["artifactDigest"], proof["digest"]);
}

#[test]
fn negative_outcomes_reject_proof_and_a_superseded_build_cannot_be_reused() {
    let _home = TestHome::new("proof-rejected-bindings");
    let mut db = fixture();
    let work = row(&db);
    let proof = preview(&db, &request(&work, 0)).unwrap();
    let extra = json!({"op":"resolveWork","id":work["id"],"revision":work["revision"],
        "outcome":"delivered","buildId":"a","evidence":"checked","path":"report.txt",
        "requestId":"untrusted-path","nowMs":10});
    assert_eq!(
        crate::council::store(&mut db, &extra, false).unwrap_err(),
        INVALID
    );
    assert!(ledger::lookup(&db, "untrusted-path").unwrap().is_none());
    for outcome in ["failed", "rework"] {
        assert_eq!(
            resolve(&mut db, outcome, "a", Some(&proof)).unwrap_err(),
            INVALID
        );
        assert_eq!(row(&db), work);
    }
    resolve(&mut db, "delivered", "a", Some(&proof)).unwrap();
    resolve(&mut db, "delivered", "b", None).unwrap();
    let manual = row(&db);
    for stale in [None, Some(&proof)] {
        assert_eq!(
            resolve(&mut db, "delivered", "a", stale).unwrap_err(),
            CONFLICT
        );
        assert_eq!(row(&db), manual);
    }
}

#[test]
fn inline_outbox_retries_storage_failure_but_never_credits_superseded_or_detached_work() {
    for case in ["retry", "manual-replacement", "detached"] {
        let _home = TestHome::new("proof-outbox");
        let mut db = fixture();
        let work = row(&db);
        let proof = preview(&db, &request(&work, 0)).unwrap();
        let target = format!("sha256:{}", proof["digest"].as_str().unwrap());
        activate(&mut db, &work, &target, "council:inline-sha256:v1");
        db.execute(
            "UPDATE council_handoffs SET created_ms=?",
            [crate::council::now()],
        )
        .unwrap();
        resolve(&mut db, "delivered", &target, Some(&proof)).unwrap();
        let pending = |db: &Connection| {
            db.query_row("SELECT count(*) FROM council_inline_checks", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
        };
        assert_eq!(pending(&db), 1);
        match case {
            "retry" => {
                db.execute_batch("PRAGMA query_only=ON").unwrap();
                assert_eq!(observe_inline(&mut db).unwrap_err(), STORAGE);
                db.execute_batch("PRAGMA query_only=OFF").unwrap();
                assert_eq!(pending(&db), 1);
                assert_eq!(duty(&db)["health"], "unknown");
            }
            "manual-replacement" => resolve(&mut db, "delivered", "manual", None).unwrap(),
            _ => {
                let detach = json!({"op":"assign","requestId":"detach","sessionId":work["sessionId"],
                    "previousProjectId":work["projectId"],"projectId":null});
                mutate(&mut db, |tx| ledger::apply(tx, &detach)).unwrap();
            }
        }
        observe_inline(&mut db).unwrap();
        assert_eq!(pending(&db), 0, "{case}");
        assert_eq!(
            duty(&db)["health"],
            if case == "retry" {
                "healthy"
            } else {
                "unknown"
            },
            "{case}"
        );
        let reports: i64 = db
            .query_row("SELECT count(*) FROM council_care_reports", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(reports, i64::from(case == "retry"), "{case}");
    }
}

#[test]
fn missing_inline_store_cannot_substitute_a_reply_for_an_existing_binding() {
    let _home = TestHome::new("proof-missing-inline");
    let mut db = fixture();
    let proof = preview(&db, &request(&row(&db), 0)).unwrap();
    resolve(&mut db, "delivered", "build", Some(&proof)).unwrap();
    let delivered = row(&db);
    let reply = request(&delivered, 1);
    app()
        .execute_batch("ALTER TABLE artifacts RENAME TO artifacts_unavailable")
        .unwrap();
    let current = row(&db);
    assert_eq!(current["artifactId"], proof["id"]);
    assert_eq!(current["artifacts"], json!([delivered["artifacts"][1]]));
    assert_eq!(preview(&db, &reply).unwrap()["content"], ANSWER);
    assert_eq!(
        resolve(&mut db, "verified", "build", Some(&proof)).unwrap_err(),
        CONFLICT
    );
}

#[test]
fn legacy_text_blocks_are_contiguous_and_share_one_utf8_byte_budget() {
    let _home = TestHome::new("proof-legacy-blocks");
    let db = fixture();
    let expected = preview(&db, &request(&row(&db), 1)).unwrap();
    let agent = Connection::open(crate::future_home_root().join("agent/agent.db")).unwrap();
    // Legacy messages store the text in the block, not a sealed reference.
    agent.execute("DELETE FROM content_references WHERE content_id IN (SELECT content_id FROM content_segments WHERE body=?)", [ANSWER]).unwrap();
    agent
        .execute(
            "UPDATE message_blocks SET text=? WHERE kind='text'",
            [ANSWER],
        )
        .unwrap();
    assert_eq!(preview(&db, &request(&row(&db), 1)).unwrap(), expected);
    agent
        .execute_batch(
            "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,metadata_json)
        SELECT session_id,entry_position,2,'text','界','{}' FROM message_blocks WHERE ordinal=1",
        )
        .unwrap();
    let prefix = "x".repeat(MAX_BYTES - "界".len());
    agent
        .execute(
            "UPDATE message_blocks SET text=? WHERE ordinal=1",
            [&prefix],
        )
        .unwrap();
    let exact = request(&row(&db), 1);
    assert_eq!(
        preview(&db, &exact).unwrap()["content"],
        format!("{prefix}界")
    );
    for (change, undo) in [
        ("SET text='界!'", "SET text='界'"),
        ("SET kind='tool_call'", "SET kind='text'"),
        ("SET ordinal=3", "SET ordinal=2"),
    ] {
        agent
            .execute_batch(&format!("UPDATE message_blocks {change} WHERE ordinal=2"))
            .unwrap();
        assert!(row(&db).get("artifacts").is_none(), "{change}");
        assert_eq!(preview(&db, &exact).unwrap_err(), CONFLICT, "{change}");
        agent
            .execute_batch(&format!("UPDATE message_blocks {undo} WHERE ordinal>=2"))
            .unwrap();
    }
    assert_eq!(
        preview(&db, &exact).unwrap()["content"],
        format!("{prefix}界")
    );
}

#[test]
fn partial_references_gapped_segments_and_unknown_compression_invalidate_the_reply() {
    let _home = TestHome::new("proof-segments");
    let db = fixture();
    let original = row(&db);
    let req = request(&original, 1);
    let agent = Connection::open(crate::future_home_root().join("agent/agent.db")).unwrap();
    let id: i64 = agent
        .query_row(
            "SELECT content_id FROM content_segments WHERE body=?",
            [ANSWER],
            |r| r.get(0),
        )
        .unwrap();
    for (damage, repair) in [
        (
            "UPDATE content_references SET byte_length=byte_length-1 WHERE content_id=?",
            "UPDATE content_references SET byte_length=byte_length+1 WHERE content_id=?",
        ),
        (
            "UPDATE content_segments SET byte_offset=1 WHERE content_id=?",
            "UPDATE content_segments SET byte_offset=0 WHERE content_id=?",
        ),
    ] {
        assert_eq!(agent.execute(damage, [id]).unwrap(), 1);
        assert!(row(&db).get("artifacts").is_none(), "{damage}");
        assert_eq!(preview(&db, &req).unwrap_err(), CONFLICT);
        agent.execute(repair, [id]).unwrap();
        assert_eq!(row(&db), original);
    }
    // Simulate a newer Agent store: today's schema allows only text and gzip.
    // An older host must not treat an unfamiliar codec as raw text, even if
    // these bytes happen to match the existing seal.
    agent.execute_batch("DROP TABLE content_compressed;
        CREATE TABLE content_compressed(content_id INTEGER PRIMARY KEY REFERENCES content_objects(id) ON DELETE CASCADE,
            encoding TEXT NOT NULL CHECK(encoding IN ('gzip','text','zstd')))").unwrap();
    agent
        .execute("INSERT INTO content_compressed VALUES (?,'text')", [id])
        .unwrap();
    assert_eq!(row(&db), original);
    agent
        .execute(
            "UPDATE content_compressed SET encoding='zstd' WHERE content_id=?",
            [id],
        )
        .unwrap();
    assert_eq!(preview(&db, &req).unwrap_err(), CONFLICT);
    assert!(row(&db).get("artifacts").is_none());
}

#[cfg(unix)]
#[test]
fn symlinked_home_cannot_supply_the_agent_or_app_store() {
    use std::{fs, os::unix::fs::symlink};
    let home = TestHome::new("proof-root-link");
    let db = fixture();
    let original = row(&db);
    let root = crate::future_home_root();
    let moved = home.path().join("original-store");
    fs::rename(&root, &moved).unwrap();
    symlink(&moved, &root).unwrap();
    let hidden = row(&db);
    let result = preview(&db, &request(&original, 0));
    fs::remove_file(&root).unwrap();
    fs::rename(&moved, &root).unwrap();
    assert!(hidden.get("artifacts").is_none());
    assert_eq!(result.unwrap_err(), CONFLICT);
    assert_eq!(row(&db), original);
}

#[test]
fn digest_title_and_exact_preview_agree() {
    let _home = TestHome::new("proof-digest");
    let page = "<html><head><title>Hacker News · 30 条精选</title></head><body>新闻</body></html>";
    let db = with_reply(
        &format!("[file](./digest.html)\n```html\n{page}\n```"),
        false,
    );
    let work = row(&db);
    assert_eq!(work["artifacts"][0]["title"], "Hacker News · 30 条精选");
    let proof = preview(&db, &request(&work, 0)).unwrap();
    assert_eq!(proof["title"], work["artifacts"][0]["title"]);
    assert_eq!(proof["content"], page);
}

#[test]
fn a_fenced_html_report_is_the_only_result_candidate_and_keeps_its_bytes() {
    let page = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><style>body{{font:16px sans-serif}}</style></head><body><h1>军机处</h1><p>{}</p></body></html>",
        "奏折内容 ".repeat(9000)
    );
    assert!(page.len() > MAX_BYTES && page.len() <= MAX_REPORT);
    let reply = format!("报告已完成：\n```html\n{page}\n```\n以上。");
    {
        let _home = TestHome::new("proof-report");
        let mut db = with_reply(&reply, false);
        let work = row(&db);
        let items = work["artifacts"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0]["mime"], "text/html");
        let proof = preview(&db, &request(&work, 0)).unwrap();
        assert_eq!(proof["mime"], "text/html");
        assert_eq!(proof["content"], page);
        assert_eq!(proof["title"], "成果报告 / Report");
        assert_eq!(
            proof["digest"],
            format!("{:x}", Sha256::digest(page.as_bytes()))
        );
        assert_eq!(items[0]["id"], proof["id"]);
        resolve(&mut db, "delivered", "报告-v1", Some(&proof)).unwrap();
        assert_eq!(row(&db)["status"], "delivered");
        assert_eq!(row(&db)["artifactId"], proof["id"]);
    }
    // Markup in the reply never turns it into a second candidate while a
    // report page exists, and an upper-case fence language is still HTML.
    {
        let _home = TestHome::new("proof-report-markup");
        let plain = format!("**结论**\n```HTML\n{}\n```", "<b>ok</b>");
        let db = with_reply(&plain, false);
        let work = row(&db);
        assert_eq!(work["artifacts"].as_array().unwrap().len(), 1);
        assert_eq!(
            preview(&db, &request(&work, 0)).unwrap()["content"],
            "<b>ok</b>"
        );
    }
    // Without a closed or nonempty block the reply stays an ordinary answer.
    for reply in [
        "no block",
        "```html\n<p>cut",
        "```html\n   \n```",
        "```js\n1\n```",
    ] {
        let _home = TestHome::new("proof-report-plain");
        let db = with_reply(reply, false);
        let work = row(&db);
        let items = work["artifacts"].as_array().unwrap();
        assert!(!items.is_empty(), "{reply}");
        for i in 0..items.len() {
            assert_eq!(
                preview(&db, &request(&work, i)).unwrap()["mime"],
                "text/plain",
                "{reply} #{i}"
            );
        }
    }
}
