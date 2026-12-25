use super::*;
use crate::council::{ledger, watch};
use crate::test_support::agent::{get_state_payload, mock_agent, TestHome};
use serde_json::{json, Value};
use std::path::Path;

const CLOCK: i64 = 1_700_000_000_000;
const SOURCE: &str = "test-agent-database";
const SESSION: &str = "42b489b7-1d95-4324-9570-d301afb975c9";

fn open(path: &Path) -> Connection {
    let db = ledger::open(path).unwrap();
    watch::init(&db).unwrap();
    init(&db).unwrap();
    db
}

fn apply(db: &mut Connection, mut request: Value) -> Value {
    request["requestId"] = uuid::Uuid::new_v4().to_string().into();
    request["nowMs"] = CLOCK.into();
    mutate(db, |tx| ledger::apply(tx, &request)).unwrap()
}

fn setup(db: &mut Connection) -> Value {
    apply(db, json!({"op":"enable","enabled":true}));
    let project = apply(db, json!({"op":"saveProject","name":"Report","description":"","goal":"","brief":"","paused":false}))["entryId"].clone();
    apply(
        db,
        json!({"op":"assign","sessionId":SESSION,"projectId":project,"previousProjectId":null}),
    );
    project
}

fn submit(db: &mut Connection, project: &Value, request: &str) -> String {
    let run = billing::identity(SOURCE, SESSION, request);
    mutate(db, |tx| {
        let req = json!({"requestId":request,"op":"submit","phase":"review","intent":"delegate","sessionId":SESSION,"projectId":project,"text":"Review the report","accept":"Check the totals","nowMs":CLOCK});
        ledger::reserve(tx,&req)?;
        let mut receipt = ledger::apply(tx,&req)?;
        watch::handoff(tx,receipt["entryId"].as_str().unwrap(),"review",CLOCK)?;
        receipt["status"]="accepted".into();
        receipt["runId"]=run.clone().into();
        ledger::settle(tx,&receipt)
    }).unwrap();
    run
}

fn fixture() -> Connection {
    let mut db = open(Path::new(":memory:"));
    let project = setup(&mut db);
    submit(&mut db, &project, "one");
    db
}

fn batch(db: &mut Connection, at: i64) -> Vec<Work> {
    mutate(db, |tx| claim(tx, at)).unwrap()
}

fn finish(db: &mut Connection, w: &Work, observation: Observation, at: i64) {
    mutate(db, |tx| record(tx, w, observation, at, at + 1)).unwrap();
}

fn entries(db: &Connection) -> Vec<Value> {
    ledger::snapshot(db).unwrap()["entries"]
        .as_array()
        .unwrap()
        .clone()
}

fn terminal(run: &str, status: &str) -> Value {
    let mut state = get_state_payload(SESSION, true);
    state["activeRun"] = json!({"runId":"newer","state":"running"});
    state["requestedRun"] = future_rpc::message::run_terminal(&json!({
        "run_id":run, "state":status, "run_tokens":2, "run_duration_ms":100
    }));
    state
}

fn answer(run: &str, text: &str) -> Value {
    json!({"kind":"assistant","role":"assistant","id":"assistant","createdAtMs":CLOCK,
        "runId":run,"run":{"status":"completed"},"usage":{"outputTokens":2},
        "blocks":[{"kind":"reasoning","text":"private"},{"kind":"text","text":text}]})
}

#[tokio::test]
async fn older_run_after_restart_generates_one_review_not_a_verdict_and_stays_forgotten() {
    let _home = TestHome::new("results-history");
    let mock = mock_agent();
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("council.db");
    let mut db = open(&file);
    let project = setup(&mut db);
    let run = submit(&mut db, &project, "first");
    let at = now();
    mock.push_typed_data(&format!("get_state#{run}"), terminal(&run, "completed"));
    mock.push_typed_data(
        "get_session_entries",
        json!({"entries":[answer("newer","Wrong run")],"nextOffset":9,"total":10,"hasMore":true}),
    );
    let (w, observed) = poll(batch(&mut db, at)).await.pop().unwrap();
    finish(&mut db, &w, observed, at);
    assert_eq!(entries(&db).len(), 1);
    drop(db);
    let mut db = open(&file);
    let at = at + POLL_MS;
    mock.push_typed_data(&format!("get_state#{run}"), terminal(&run, "completed"));
    mock.push_typed_data("get_session_entries",json!({"entries":[answer(&run,"Earlier step"),answer(&run,"Totals match.\nNo further output needed.")],"nextOffset":7,"total":10,"hasMore":true}));
    let (w, observed) = poll(batch(&mut db, at)).await.pop().unwrap();
    assert_eq!(mock.requests_of("get_session_entries")[1].before, Some(9));
    assert!(mock
        .requests_of("get_state")
        .iter()
        .all(|r| r.run_id == run && r.session_id == SESSION));
    assert!(mock.requests_of("prompt").is_empty());
    finish(&mut db, &w, observed, at);
    finish(&mut db, &w, Observation::Failure(FAILED), at);
    let rows = entries(&db);
    assert_eq!(rows.len(), 2);
    let result = rows.iter().find(|r| r["kind"] == "result").unwrap();
    let work = rows.iter().find(|r| r["kind"] == "work").unwrap();
    assert_eq!(work["status"], "accepted");
    assert_eq!(work["evidence"], REVIEW);
    assert_eq!(result["text"], "Totals match.…");
    assert_eq!(result["runId"], run);
    assert_eq!(result["sessionId"], SESSION);
    assert_eq!(result["projectId"], project);
    assert_eq!(result["sourceId"], work["id"]);
    assert_eq!(result["status"], "saved");
    assert!(result["buildId"].is_null());
    assert!(!watch::has_pending(&db).unwrap());
    apply(
        &mut db,
        json!({"op":"forgetEntry","projectId":project,"id":result["id"],"revision":result["revision"]}),
    );
    drop(db);
    let mut db = open(&file);
    assert!(batch(&mut db, at + POLL_MS).is_empty());
    assert_eq!(entries(&db).len(), 1);
    apply(
        &mut db,
        json!({"op":"forgetEntry","projectId":project,"id":work["id"],"revision":work["revision"]}),
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_run_checks", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn missing_session_does_not_fail_an_accepted_run_or_fetch_its_history() {
    let _home = TestHome::new("results-missing");
    let mock = mock_agent();
    let mut db = fixture();
    let at = CLOCK + STALE_MS;
    mock.push_data(
        "get_session_presence",
        json!({
            "databaseId":SOURCE,"restoreGeneration":"test-generation",
            "sessions":[{"sessionId":SESSION,"status":"deleted"}]
        }),
    );
    let (w, observed) = poll(batch(&mut db, at)).await.pop().unwrap();
    finish(&mut db, &w, observed, at);
    assert_eq!(entries(&db)[0]["evidence"], MISSING);
    assert_eq!(entries(&db)[0]["status"], "accepted");
    assert!(mock.requests_of("get_state").is_empty());
    assert!(mock.requests_of("get_session_entries").is_empty());

    // Check our source fence against the actual gateway's run-key contract.
    let mut live = get_state_payload(SESSION, true);
    live["activeRun"] = json!({"runId":w.run,"state":"running"});
    mock.push_run_state(&w.run, live.clone());
    assert_eq!(
        crate::council::gateway::lookup(SESSION, &w.request)
            .await
            .unwrap(),
        Some(w.run.clone())
    );
    mock.push_run_state(&w.run, live);
    let at = at + POLL_MS;
    let (w, observed) = poll(batch(&mut db, at)).await.pop().unwrap();
    finish(&mut db, &w, observed, at);
    assert!(entries(&db)[0]["evidence"].is_null());
    assert_eq!(entries(&db)[0]["status"], "accepted");
}

#[tokio::test]
async fn foreign_identity_live_queue_and_failure_do_not_consume_a_reply() {
    let _home = TestHome::new("results-failures");
    let mock = mock_agent();
    let mut db = fixture();
    let at = now();
    let mut wrong = batch(&mut db, at);
    wrong[0].request = "another request".into();
    assert!(poll(wrong).await.is_empty());
    assert!(mock.requests_of("get_state").is_empty());
    let w = batch(&mut db, at + POLL_MS).pop().unwrap();
    let agent = crate::agent_client::connect_agent().await.unwrap();
    let mut wrong_session = terminal(&w.run, "completed");
    wrong_session["sessionId"] = "other".into();
    for state in [wrong_session, terminal("different", "completed")] {
        mock.push_typed_data(&format!("get_state#{}", w.run), state);
        assert!(observe::probe(agent.clone(), &w).await.is_none());
    }
    let mut state = terminal(&w.run, "completed");
    state["activeRun"]["runId"] = json!(w.run);
    mock.push_typed_data(&format!("get_state#{}", w.run), state);
    assert!(matches!(
        observe::probe(agent.clone(), &w).await,
        Some(Observation::Live)
    ));
    let mut queued = get_state_payload(SESSION, true);
    queued["queuedRuns"] = json!([{"runId":w.run,"clientRequestId":w.run,"runSequence":2,"state":"queued","queuePosition":1,"acceptedAt":"timestamp","displayText":"private"}]);
    mock.push_run_state(&w.run, queued);
    assert!(matches!(
        observe::probe(agent.clone(), &w).await,
        Some(Observation::Live)
    ));
    for status in ["cancelled", "interrupted", "failed"] {
        let mut state = terminal(&w.run, status);
        state["requestedRun"]["error"] = "sensitive logs".into();
        mock.push_typed_data(&format!("get_state#{}", w.run), state);
        let result = observe::probe(agent.clone(), &w).await.unwrap();
        assert!(matches!(result, Observation::Failure(_)));
        if status == "failed" {
            finish(&mut db, &w, result, at + POLL_MS);
        }
    }
    assert!(mock.requests_of("get_session_entries").is_empty());
    let rows = entries(&db);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["evidence"], FAILED);
    assert!(!watch::has_pending(&db).unwrap());
}

#[tokio::test]
async fn model_claims_tools_secrets_and_nonfinal_text_cannot_create_verification() {
    let _home = TestHome::new("results-redaction");
    let mock = mock_agent();
    let mut db = fixture();
    let w = batch(&mut db, CLOCK).pop().unwrap();
    let mut step = answer(&w.run, "Step, not a final response");
    step["usage"] = Value::Null;
    let mut tool = answer(&w.run, "Tool diagnostics");
    tool["blocks"][1]["kind"] = "tool_result".into();
    for row in [
        step,
        tool,
        answer(&w.run, "Authorization: Bearer private"),
        answer(&w.run, "```sh"),
        answer(&w.run, "https://example.test/internal"),
    ] {
        mock.push_run_state(&w.run, terminal(&w.run, "completed"));
        mock.push_typed_data(
            "get_session_entries",
            json!({"entries":[row],"nextOffset":0,"hasMore":false}),
        );
        let agent = crate::agent_client::connect_agent().await.unwrap();
        assert!(matches!(
            observe::probe(agent, &w).await,
            Some(Observation::Ended(None))
        ));
    }
    finish(
        &mut db,
        &w,
        Observation::Ended(Some("I verified this build.".into())),
        CLOCK,
    );
    assert!(entries(&db)
        .iter()
        .all(|r| r["status"] != "verified" && r["status"] != "delivered"));
    assert!(!watch::has_pending(&db).unwrap());
}

#[test]
fn telemetry_is_bound_to_the_committed_run_and_requires_complete_provider_charges() {
    let _home = TestHome::new("results-cost");
    let mut db = fixture();
    let work = batch(&mut db, CLOCK).pop().unwrap();
    let run = work.run;
    let path = crate::future_home_root().join("agent").join("agent.db");
    assert!(!path.exists());
    assert_eq!(telemetry(&db, &run).unwrap(), None);
    assert!(!path.exists());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let agent = Connection::open(path).unwrap();
    agent.execute_batch(
        "CREATE TABLE storage_meta(key TEXT PRIMARY KEY,value TEXT);
         CREATE TABLE runs(session_id TEXT,run_id TEXT,request_usage_json TEXT);
         CREATE TABLE entries(session_id TEXT,run_id TEXT,position INTEGER,entry_type TEXT,content_json TEXT);"
    ).unwrap();
    agent
        .execute(
            "INSERT INTO storage_meta VALUES ('database_id',?)",
            [SOURCE],
        )
        .unwrap();
    let id = uuid::Uuid::parse_str(SESSION).unwrap();
    let native = id.as_bytes().as_slice();
    agent
        .execute("INSERT INTO runs VALUES (?,?,NULL)", params![native, run])
        .unwrap();
    let model = "future/actual";
    let mut header = json!({"state":"completed","run_id":run,"model":model,"run_tokens":4,"input_tokens":6,
        "cache_read_tokens":2,"cache_write_tokens":0,"request_usage":[]});
    agent
        .execute(
            "INSERT INTO entries VALUES (?,?,1,'run_terminal',?)",
            params![native, run, header.to_string()],
        )
        .unwrap();
    let check = |cost| {
        assert_eq!(
            telemetry(&db, &run).unwrap(),
            Some((model.to_owned(), cost))
        )
    };
    check(None);
    let row = json!({"source":"provider","model":model,"inputTokens":3,"outputTokens":2,
        "cacheReadTokens":1,"cacheWriteTokens":0,"requestId":"a","creditCost":0.125});
    let mut second = row.clone();
    second["requestId"] = "b".into();
    second["creditCost"] = json!(0.0000018);
    let overflow = json!([row, row, second]);
    agent
        .execute(
            "UPDATE runs SET request_usage_json=?",
            [overflow.to_string()],
        )
        .unwrap();
    check(Some(125002));
    agent
        .execute("UPDATE runs SET request_usage_json=NULL", [])
        .unwrap();
    let update = |header: &Value| {
        agent
            .execute("UPDATE entries SET content_json=?", [header.to_string()])
            .unwrap()
    };
    header["request_usage"] = json!([row, second]);
    update(&header);
    check(Some(125002));
    agent
        .execute(
            "UPDATE runs SET request_usage_json=?",
            [json!([row]).to_string()],
        )
        .unwrap();
    check(None);
    agent
        .execute("UPDATE runs SET request_usage_json=NULL", [])
        .unwrap();
    for bad in [
        json!([row]),
        json!([row,second,{"requestId":"a","creditCost":2}]),
        json!([row,{"requestId":"b","source":"estimate","estimatedCostCny":1}]),
    ] {
        header["request_usage"] = bad;
        update(&header);
        check(None);
    }
    header["request_usage"] = json!([row, second]);
    for item in header["request_usage"].as_array_mut().unwrap() {
        item["creditCost"] = 0.into();
    }
    update(&header);
    check(Some(0));
    agent
        .execute("INSERT INTO runs VALUES (?,?,NULL)", params![SESSION, run])
        .unwrap();
    assert_eq!(telemetry(&db, &run).unwrap(), None);
    agent
        .execute("DELETE FROM runs WHERE session_id=?", [SESSION])
        .unwrap();
    agent
        .execute("UPDATE storage_meta SET value='unrelated-agent'", [])
        .unwrap();
    assert_eq!(telemetry(&db, &run).unwrap(), None);
    agent
        .execute("UPDATE storage_meta SET value=?", [SOURCE])
        .unwrap();
    let project = entries(&db)[0]["projectId"].clone();
    apply(
        &mut db,
        json!({"op":"assign","sessionId":SESSION,"previousProjectId":project,"projectId":null}),
    );
    assert_eq!(telemetry(&db, &run).unwrap(), None);
}

#[test]
fn rotation_reclaims_crashes_ignores_stale_reads_and_never_fails_an_unknown_run() {
    let mut db = fixture();
    let project = entries(&db)[0]["projectId"].clone();
    for i in 0..BATCH {
        submit(&mut db, &project, &i.to_string());
    }
    let first = batch(&mut db, CLOCK + 1);
    assert_eq!(first.len(), BATCH);
    let last = batch(&mut db, CLOCK + 1);
    assert_eq!(last.len(), 1);
    assert!(first.iter().all(|w| w.id != last[0].id));
    assert!(batch(&mut db, CLOCK + 1).is_empty());
    let at = CLOCK + STALE_MS;
    let reclaimed = batch(&mut db, at);
    let w = &reclaimed[0];
    finish(&mut db, w, Observation::Failure(FAILED), CLOCK + 1);
    finish(&mut db, w, Observation::Missing, at);
    let row = entries(&db).into_iter().find(|r| r["id"] == w.id).unwrap();
    assert_eq!(row["status"], "accepted");
    assert_eq!(row["evidence"], MISSING);
}

#[test]
fn writeback_revalidates_pause_membership_enabled_work_and_human_decision() {
    for change in ["pause", "move", "disable", "forget", "resolve", "race"] {
        let mut db = fixture();
        let w = batch(&mut db, CLOCK).pop().unwrap();
        let row = entries(&db)[0].clone();
        let project = &row["projectId"];
        let request = match change {
            "pause" => {
                json!({"op":"saveProject","id":project,"revision":2,"name":"Report","description":"","goal":"","brief":"","paused":true})
            }
            "move" => {
                json!({"op":"assign","sessionId":SESSION,"previousProjectId":project,"projectId":null})
            }
            "disable" => json!({"op":"enable","enabled":false}),
            "forget" => {
                json!({"op":"forgetEntry","id":w.id,"projectId":project,"revision":w.revision})
            }
            "resolve" => {
                json!({"op":"resolveWork","id":w.id,"revision":w.revision,"outcome":"delivered","buildId":"build","evidence":"human evidence"})
            }
            _ => json!({"op":"mark","id":w.id,"revision":w.revision,"seen":true}),
        };
        apply(&mut db, request);
        let prior = entries(&db);
        finish(
            &mut db,
            &w,
            Observation::Ended(Some("Late reply".into())),
            CLOCK,
        );
        assert_eq!(entries(&db), prior, "{change}");
        assert_eq!(
            batch(&mut db, CLOCK + POLL_MS).is_empty(),
            change != "race",
            "{change}"
        );
    }
}
