use super::*;
use crate::council::{ledger, mutate};
use std::path::Path;

fn setup(path: &Path) -> Connection {
    let db = ledger::open(path).unwrap();
    // Upgrade a populated ledger without changing existing projects or membership.
    db.execute_batch(
        "INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES
         ('p','P','','','',0), ('q','Q','','','',0);
         INSERT INTO council_memberships VALUES ('b','p'),('a','p'),('c','q');",
    )
    .unwrap();
    init(&db).unwrap();
    db
}

fn project(db: &Connection, id: &str) -> Value {
    let mut view = ledger::membership(db).unwrap();
    enrich(db, &mut view).unwrap();
    crate::council::check_project(&view, id).unwrap().clone()
}

fn edit(db: &mut Connection, mut req: Value) -> Result<Value> {
    req["op"] = json!("workstream");
    req["requestId"] = json!("edit");
    if req.get("projectId").is_none() {
        req["projectId"] = json!("p");
    }
    if req.get("revision").is_none() {
        req["revision"] = revision(db, field(&req, "projectId")?)?.into();
    }
    mutate(db, |tx| apply(tx, &req))
}

fn label(db: &mut Connection, session: &str, labels: &[&str]) -> Result<()> {
    let labels = labels.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    mutate(db, |tx| suggest(tx, "p", session, &labels))
}

#[test]
fn overlapping_automatic_labels_are_stable_and_do_not_edit_the_ledger() {
    let mut db = setup(Path::new(":memory:"));
    let before = ledger::snapshot(&db).unwrap();
    let other = project(&db, "q");
    assert_eq!(other["workstreamRevision"], 1);
    assert_eq!(other["workstreams"], json!([]));
    assert_eq!(other["manualWorkstreams"], json!([]));
    label(&mut db, "a", &[" 移动端 ", "Remote", " remote "]).unwrap();
    label(&mut db, "b", &["REMOTE"]).unwrap();
    let view = project(&db, "p");
    let phone = &view["workstreams"][0]["id"];
    let remote = &view["workstreams"][1]["id"];
    assert_ne!(phone, remote);
    assert_eq!(
        view["workstreams"],
        json!([
            {"id":phone,"name":"移动端","sessionIds":["a"]},
            {"id":remote,"name":"Remote","sessionIds":["a","b"]}
        ])
    );
    assert_eq!(view["workstreamRevision"], 3);
    label(&mut db, "a", &["Remote", "移动端"]).unwrap();
    assert_eq!(project(&db, "p"), view);
    label(&mut db, "a", &["Remote"]).unwrap();
    assert_eq!(
        project(&db, "p")["workstreams"],
        json!([view["workstreams"][1]])
    );
    label(&mut db, "b", &[]).unwrap();
    assert_eq!(
        project(&db, "p")["workstreams"][0]["sessionIds"],
        json!(["a"])
    );
    assert_eq!(names(&db, "p").unwrap(), ["Remote"]);
    assert_eq!(project(&db, "q"), other);
    assert_eq!(ledger::snapshot(&db).unwrap(), before);
}

#[test]
fn user_names_alias_old_suggestions_and_delete_vetoes_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let mut db = setup(&path);
    let created = edit(&mut db, json!({"action":"create","name":"  发布 "})).unwrap();
    let id = &created["entryId"];
    assert!(id.is_string());
    assert_eq!(
        created,
        json!({"status":"saved","requestId":"edit","entryId":id})
    );
    label(&mut db, "a", &["发布", "mobile"]).unwrap();
    let renamed = project(&db, "p")["workstreams"][1]["id"].clone();
    edit(
        &mut db,
        json!({"action":"rename","id":renamed,"name":" Phones "}),
    )
    .unwrap();
    label(&mut db, "a", &[]).unwrap();
    assert_eq!(names(&db, "p").unwrap(), ["发布", "Phones"]);
    label(&mut db, "b", &["Mobile", "phones"]).unwrap();
    assert_eq!(
        project(&db, "p")["workstreams"],
        json!([
            {"id":id,"name":"发布","sessionIds":[]},
            {"id":renamed,"name":"Phones","sessionIds":["b"]}
        ])
    );
    edit(&mut db, json!({"action":"remove","id":renamed})).unwrap();
    drop(db);
    let mut db = ledger::open(&path).unwrap();
    init(&db).unwrap();
    let saved = project(&db, "p");
    label(&mut db, "b", &["mobile", " PHONES "]).unwrap();
    assert_eq!(project(&db, "p"), saved);
    assert_eq!(saved["sessionIds"], json!(["a", "b"]));
    assert_eq!(names(&db, "p").unwrap(), ["发布"]);
    let new = edit(&mut db, json!({"action":"create","name":"Mobile"})).unwrap();
    assert_ne!(new["entryId"], renamed);
    label(&mut db, "a", &["Mobile"]).unwrap();
    assert_eq!(
        project(&db, "p")["workstreams"][1]["sessionIds"],
        json!(["a"])
    );
}

#[test]
fn exact_selection_including_none_is_protected_until_reset() {
    let mut db = setup(Path::new(":memory:"));
    label(&mut db, "a", &["One", "Two"]).unwrap();
    let view = project(&db, "p");
    let one = &view["workstreams"][0]["id"];
    let two = &view["workstreams"][1]["id"];
    let receipt = edit(
        &mut db,
        json!({"action":"set","sessionId":"b","ids":[two,one]}),
    )
    .unwrap();
    assert_eq!(
        receipt,
        json!({"status":"saved","requestId":"edit","sessionId":"b"})
    );
    edit(&mut db, json!({"action":"set","sessionId":"a","ids":[]})).unwrap();
    let locked = project(&db, "p");
    assert_eq!(locked["manualWorkstreams"], json!(["a", "b"]));
    for stream in locked["workstreams"].as_array().unwrap() {
        assert_eq!(stream["sessionIds"], json!(["b"]));
    }
    label(&mut db, "a", &["One", "New"]).unwrap();
    label(&mut db, "b", &[]).unwrap();
    assert_eq!(project(&db, "p"), locked);
    edit(&mut db, json!({"action":"reset","sessionId":"a"})).unwrap();
    label(&mut db, "a", &["Two"]).unwrap();
    let refreshed = project(&db, "p");
    assert_eq!(refreshed["manualWorkstreams"], json!(["b"]));
    assert_eq!(refreshed["workstreams"][1]["sessionIds"], json!(["a", "b"]));
    edit(&mut db, json!({"action":"remove","id":one})).unwrap();
    label(&mut db, "b", &["New"]).unwrap();
    assert_eq!(names(&db, "p").unwrap(), ["Two"]);
}

#[test]
fn bad_or_stale_edits_are_atomic_and_never_cross_projects() {
    let mut db = setup(Path::new(":memory:"));
    label(&mut db, "a", &["One", "Two"]).unwrap();
    let before = project(&db, "p");
    let id = &before["workstreams"][0]["id"];
    let foreign = edit(
        &mut db,
        json!({"projectId":"q","action":"create","name":"One"}),
    )
    .unwrap()["entryId"]
        .clone();
    for (req, err) in [
        (
            json!({"action":"create","name":"New","revision":1}),
            CONFLICT,
        ),
        (
            json!({"action":"create","name":"New","revision":0}),
            INVALID,
        ),
        (json!({"action":"create","name":" one "}), CONFLICT),
        (json!({"action":"rename","id":id,"name":"two"}), CONFLICT),
        (json!({"action":"rename","id":id,"name":"\n"}), INVALID),
        (json!({"action":"remove","id":foreign}), NOT_FOUND),
        (json!({"action":"reset","sessionId":"c"}), SCOPE),
        (
            json!({"action":"set","sessionId":"a","ids":[id,foreign]}),
            NOT_FOUND,
        ),
        (
            json!({"action":"set","sessionId":"a","ids":[id,id]}),
            INVALID,
        ),
        (
            json!({"action":"set","sessionId":"a","ids":[null]}),
            INVALID,
        ),
        (json!({"action":"set","sessionId":"a"}), INVALID),
        (json!({"action":"unknown"}), INVALID),
    ] {
        assert_eq!(edit(&mut db, req.clone()).unwrap_err(), err, "{req}");
    }
    assert_eq!(label(&mut db, "c", &["Three"]).unwrap_err(), SCOPE);
    for bad in [" ", "a\nb", &"x".repeat(513)] {
        assert_eq!(label(&mut db, "a", &["Three", bad]).unwrap_err(), INVALID);
    }
    assert_eq!(project(&db, "p"), before);
    assert_eq!(names(&db, "q").unwrap(), ["One"]);
}

#[test]
fn replay_and_page_invalidation_do_not_change_answer_or_submit_authority() {
    use crate::council::{binding, open, page_epoch, store};
    let mut db = open(Path::new(":memory:")).unwrap();
    db.execute_batch(
        "UPDATE council_settings SET enabled=1;
         INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES ('p','P','','','',0);
         INSERT INTO council_memberships VALUES ('a','p');",
    ).unwrap();
    let authority = |db: &Connection| {
        let mut rows = [json!({"id":"a","submitStamp":"stamp","question":{"id":"question"}})];
        binding::project(db, &mut rows).unwrap();
        rows
    };
    let before = authority(&db);
    let original = page_epoch(&db).unwrap();
    let mut req = json!({"op":"workstream","requestId":"new","projectId":"p","revision":1,
                         "action":"create","name":"Mobile","nowMs":1});
    let saved = store(&mut db, &req, true).unwrap();
    let after = page_epoch(&db).unwrap();
    assert_ne!(original, after);
    assert_eq!(store(&mut db, &req, false).unwrap(), saved);
    assert_eq!(page_epoch(&db).unwrap(), after);
    req["name"] = json!("Changed");
    assert_eq!(store(&mut db, &req, false).unwrap_err(), CONFLICT);
    let select = json!({"op":"workstream","requestId":"select","projectId":"p","revision":2,
                        "action":"set","sessionId":"a","ids":[saved["entryId"]],"nowMs":2});
    store(&mut db, &select, false).unwrap();
    assert_ne!(page_epoch(&db).unwrap(), after);
    assert_eq!(authority(&db), before);
    assert_eq!(project(&db, "p")["revision"], 1);
}

#[test]
fn assignments_invalidate_old_editors_and_project_removal_wipes_the_catalogue() {
    let mut db = setup(Path::new(":memory:"));
    label(&mut db, "a", &["A"]).unwrap();
    let id = project(&db, "p")["workstreams"][0]["id"].clone();
    edit(&mut db, json!({"action":"rename","id":id,"name":"Renamed"})).unwrap();
    edit(&mut db, json!({"action":"set","sessionId":"a","ids":[id]})).unwrap();
    edit(&mut db, json!({"action":"set","sessionId":"b","ids":[]})).unwrap();
    let stale = revision(&db, "p").unwrap();
    for (session, from, to) in [
        ("a", "p", Some("q")),
        ("a", "q", Some("p")),
        ("b", "p", None),
    ] {
        mutate(&mut db, |tx| ledger::apply(tx,&json!({"op":"assign","requestId":"assign","sessionId":session,"previousProjectId":from,"projectId":to}))).unwrap();
    }
    let view = project(&db, "p");
    assert_eq!(view["workstreams"][0]["sessionIds"], json!([]));
    assert_eq!(view["manualWorkstreams"], json!([]));
    assert_eq!(
        edit(
            &mut db,
            json!({"action":"set","sessionId":"a","revision":stale,"ids":[]})
        )
        .unwrap_err(),
        CONFLICT
    );
    label(&mut db, "a", &["Temporary"]).unwrap();
    mutate(&mut db, |tx| {
        ledger::apply(tx,&json!({"op":"assign","requestId":"leave","sessionId":"a","previousProjectId":"p","projectId":null}))?;
        assert_eq!(names(tx,"p")?,["Renamed"]);
        let current = project(tx,"p");
        ledger::apply(tx,&json!({"op":"removeProject","requestId":"delete","projectId":"p","id":"p","revision":current["revision"]}))
    }).unwrap();
    assert_eq!(revision(&db, "p").unwrap_err(), NOT_FOUND);
    for table in [
        "workstreams",
        "workstream_aliases",
        "workstream_links",
        "workstream_manual",
        "workstream_revisions",
    ] {
        let count: i64 = db
            .query_row(&format!("SELECT count(*) FROM council_{table}"), [], |r| {
                r.get(0)
            })
            .unwrap();
        // The untouched project's editor was also invalidated when a left it.
        assert_eq!(count, i64::from(table == "workstream_revisions"), "{table}");
    }
}

#[test]
fn broken_storage_never_looks_like_an_unlocked_or_empty_selection() {
    let mut db = setup(Path::new(":memory:"));
    let mut view = ledger::membership(&db).unwrap();
    db.execute_batch("DROP TABLE council_workstream_manual")
        .unwrap();
    assert_eq!(enrich(&db, &mut view).unwrap_err(), STORAGE);
    db.execute_batch("DROP TABLE council_workstream_links")
        .unwrap();
    let tx = db.transaction().unwrap();
    assert_eq!(replace(&tx, "a", BTreeSet::new()).unwrap_err(), STORAGE);
}
