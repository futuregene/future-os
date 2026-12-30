use super::*;
use crate::test_support::agent::TestHome;
use future_agent::{Manager, Session, SessionEntry};
use sha2::{Digest, Sha256};

// Use actual committed Agent entries for two artifacts and a third, unrelated
// answer. A test-only session title, receipt status or HTML string isn't proof.
fn fixture() -> (Connection, Value, Value) {
    let manager = Manager::new(crate::future_home_root().join("agent/sessions"));
    manager.initialize().unwrap();
    let app = Connection::open(manager.database_path()).unwrap();
    let source: String = app
        .query_row(
            "SELECT value FROM storage_meta WHERE key='database_id'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut session = Session::new(".", "fixture");
    session.entries.push(SessionEntry::session_info(
        json!({"cwd": "/workspace","model":"fixture"}),
        String::new(),
        String::new(),
    ));
    let sid = &session.id;
    let db = open(Path::new(":memory:")).unwrap();
    db.execute("UPDATE council_settings SET enabled=1", [])
        .unwrap();
    for (id, title) in [("first", "March"), ("edit", "April"), ("other", "Separate")] {
        let mut h = Sha256::new();
        for s in [source.as_str(), sid.as_str(), id] {
            h.update((s.len() as u64).to_be_bytes());
            h.update(s.as_bytes());
        }
        let run = format!("council_{:x}", h.finalize());
        let html=format!("Draft\n```html\n<html><head><title>Budget</title></head><body><p>{title} 42</p></body></html>\n```");
        let mut answer = SessionEntry::new_assistant(json!([{"type":"text","text":html}]), vec![]);
        answer.meta = Some(json!({"run_id":run}));
        session.entries.extend([
            SessionEntry::run_started(&run, 1),
            answer,
            SessionEntry::run_terminal(&run, "completed", 1, 1, None),
        ]);
        db.execute("INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id) VALUES(?1,'submit','accepted',?2,?3,?1)",params![id,sid,run]).unwrap();
        db.execute("INSERT INTO council_entries(id,kind,request_id,title,body,status,acceptance,session_id,run_id,updated_at_ms) VALUES(?1,'work',?1,'Report','Report','accepted','Compare',?2,?3,1)",params![id,sid,run]).unwrap();
        db.execute(
            "INSERT INTO council_handoffs VALUES(?1,'implement',10)",
            [id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO council_run_checks(work,run,checked_ms,done) VALUES(?1,?2,100,1)",
            params![id, run],
        )
        .unwrap();
    }
    manager.save(&session).unwrap();
    let mut view = json!({"entries":ledger::read_entries(&db,Some("first")).unwrap()});
    artifacts::project(&db, &mut view).unwrap();
    let work = view["entries"][0].take();
    let proof = artifacts::preview(
        &db,
        &json!({"op":"preview","id":"first","revision":1,"artifactId":work["artifacts"][0]["id"]}),
    )
    .unwrap();
    let note = json!({"page":1,"x":0.1,"y":0.4,"width":0.2,"height":0.05,"selector":"body>p:nth-child(1)","quote":"March","comment":"Change the month"});
    let mut second = note.clone();
    second["comment"] = "Keep the total".into();
    let req = json!({"op":"chat","automatic":true,"routing":true,"text":"Revise","review":{"mode":"revise","workId":"first","revision":1,"runId":proof["runId"],"artifactId":proof["id"],"digest":proof["digest"],"notes":[note,second]}});
    (db, work, req)
}

#[test]
fn one_batch_is_bound_to_the_exact_document_not_a_title_or_later_run() {
    let _home = TestHome::new("review-guards");
    let (db, _, req) = fixture();
    let admitted = admit(&db, &req, None).unwrap().unwrap();
    assert_eq!(admitted["version"], 1);
    assert_eq!(admitted["notes"][1]["comment"], "Keep the total");
    assert!(admitted["notes"][0]["context"]
        .as_str()
        .unwrap()
        .contains("March 42"));
    assert!(admit(&db, &req, Some("different")).is_err());
    for (key, value) in [
        ("revision", json!(2)),
        ("digest", json!("f".repeat(64))),
        ("runId", json!("other")),
        ("mode", json!("approve")),
        ("sessionId", json!("other")),
        ("notes", json!([])),
        ("notes", json!(vec![&req["review"]["notes"][0]; 13])),
    ] {
        let mut bad = req.clone();
        bad["review"][key] = value;
        assert!(admit(&db, &bad, None).is_err(), "{key}");
    }
    for (key, value) in [
        ("comment", json!(" ")),
        ("page", json!(2)),
        ("width", json!(1)),
        ("height", json!(-0.1)),
        ("selector", json!("file:///not-allowed")),
        ("context", json!("forged")),
    ] {
        let mut bad = req.clone();
        bad["review"]["notes"][1][key] = value;
        assert!(admit(&db, &bad, None).is_err(), "{key}");
    }
}

#[test]
fn only_a_bound_new_delivery_advances_a_series_and_the_old_edition_remains_readable() {
    let _home = TestHome::new("review-editions");
    let (mut db, base, mut req) = fixture();
    let review = admit(&db, &req, None).unwrap().unwrap();
    let tx = db.transaction().unwrap();
    tx.execute(
        "UPDATE council_entries SET status='pending' WHERE id='edit'",
        [],
    )
    .unwrap();
    editions::reserve(&tx, "edit", &base, Some(&review)).unwrap();
    editions::reconcile(&tx, now()).unwrap();
    assert_eq!(
        tx.query_row("SELECT count(*) FROM council_editions", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    tx.execute(
        "UPDATE council_entries SET status='accepted' WHERE id='edit'",
        [],
    )
    .unwrap();
    editions::reconcile(&tx, now()).unwrap();
    editions::reconcile(&tx, now()).unwrap();
    tx.commit().unwrap();
    init(&db).unwrap();
    editions::init(&db).unwrap();
    let mut view = json!({"entries":ledger::read_entries(&db,None).unwrap()});
    artifacts::project(&db, &mut view).unwrap();
    editions::project(&db, &mut view).unwrap();
    let entries = items(&view, "entries").unwrap();
    let history = &by_id(entries, "edit").unwrap()["series"];
    assert_eq!(history["number"], 2, "{view}");
    assert_eq!(history["versions"][1]["digest"], review["digest"]);
    assert_ne!(history["versions"][0]["digest"], review["digest"]);
    assert_eq!(history["versions"].as_array().unwrap().len(), 2);
    assert!(by_id(entries, "other").unwrap()["series"].is_null());
    assert!(admit(&db, &req, None).is_err());
    req["review"]["mode"] = "ask".into();
    let prior = admit(&db, &req, None).unwrap().unwrap();
    assert_eq!(prior["version"], 1);
    assert!(prior["notes"][0]["context"]
        .as_str()
        .unwrap()
        .contains("March"));
    db.execute("UPDATE council_entries SET folded=1 WHERE id='first'", [])
        .unwrap();
    assert!(admit(&db, &req, None).is_err());
}
