use super::*;

fn database() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA user_version=17")
        .unwrap();
    init(&db).unwrap();
    db
}

fn merge(mut base: Value, fields: Value) -> Value {
    base.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    base
}

fn memory(name: &str, fields: Value) -> Value {
    merge(
        json!({
            "kind":"decision", "projectId":"alpha", "access":"shareable", "required":true,
            "source":format!("citation-{name}"), "text":format!("claim-{name}")
        }),
        fields,
    )
}

fn query(fields: Value) -> Value {
    merge(
        json!({
            "projectId":"alpha", "workId":"job", "build":"first", "phase":"implement",
            "topics":["cache"], "destination":"local", "nowMs":20, "optionalSlots":6
        }),
        fields,
    )
}

fn mutate(db: &Connection, now: i64, fields: Value) -> Result<Value, String> {
    let request = merge(
        json!({"requestId":Uuid::new_v4().to_string(),"nowMs":now}),
        fields,
    );
    let tx = db.unchecked_transaction().unwrap();
    let receipt = apply(&tx, &request)?;
    assert_eq!(receipt["requestId"], request["requestId"]);
    assert_eq!(receipt["status"], "saved");
    tx.commit().unwrap();
    Ok(receipt["entryId"].clone())
}

fn save_item(db: &Connection, time: i64, item: Value) -> Value {
    mutate(db, time, json!({"op":"saveMemory", "memory":item})).unwrap()
}

fn forget(db: &Connection, id: &Value, revision: i64) -> Value {
    mutate(
        db,
        55,
        json!({"op":"forgetMemory","id":id,"projectId":"alpha","revision":revision}),
    )
    .unwrap()
}

fn assert_selection(db: &Connection, case: &str, fields: Value, expected: Option<&[&str]>) {
    let result = resolve(db, &query(fields)).unwrap();
    assert_eq!(result["blocked"], expected.is_none(), "{case}: {result}");
    let mut actual = result["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            assert_eq!(item["state"], "active");
            let name = item["text"]
                .as_str()
                .unwrap()
                .strip_prefix("claim-")
                .unwrap();
            assert_eq!(item["source"], format!("citation-{name}"), "{case}");
            assert_eq!(
                item["revision"],
                if name == "new" { 2 } else { 1 },
                "{case}"
            );
            name
        })
        .collect::<Vec<_>>();
    actual.sort_unstable();
    assert_eq!(actual, expected.unwrap_or_default(), "{case}: {result}");
}

#[test]
fn replay_project_memory_cases_r01_through_r14() {
    // Same exercise as the v1 synthetic fixture. The protocol calls diagnosis
    // 'implement' and acceptance 'review'. Workspace admission is host-owned.
    let db = database();
    let decision = save_item(&db, 10, memory("old", json!({"validUntil":40})));
    save_item(&db, 10, memory("other", json!({"projectId":"beta"})));
    save_item(
        &db,
        13,
        memory("exception", json!({"workId":"job","phases":["implement"]})),
    );
    save_item(
        &db,
        14,
        memory(
            "fact",
            json!({"required":false,"kind":"fact","topic":"cache","build":"first"}),
        ),
    );
    let tip = save_item(
        &db,
        15,
        memory(
            "tip",
            json!({"required":false,"kind":"experience","topic":"cache"}),
        ),
    );
    let candidate = save_item(
        &db,
        16,
        memory(
            "candidate",
            json!({"required":false,"kind":"experience","topic":"cache"}),
        ),
    );
    // Only trusted service state can mark an unconfirmed hypothesis.
    db.execute(
        "UPDATE council_memory_versions SET state='candidate' WHERE item_id=?",
        [candidate.as_str().unwrap()],
    )
    .unwrap();
    save_item(
        &db,
        17,
        memory(
            "private",
            json!({"required":false,"kind":"fact","topic":"device","access":"localOnly"}),
        ),
    );
    save_item(
        &db,
        18,
        memory("guard", json!({"workId":"sensitive","access":"localOnly"})),
    );
    assert_eq!(
        save_item(
            &db,
            30,
            memory("new", json!({"id":decision,"revision":1,"validFrom":40}))
        ),
        decision
    );

    let cases: &[(&str, Value, Option<&[&str]>)] = &[
        (
            "R01",
            json!({"bindingValid":true}),
            Some(&["exception", "fact", "old", "tip"]),
        ),
        (
            "R02",
            json!({"projectId":"beta","workId":"other-job"}),
            Some(&["other"]),
        ),
        (
            "R03",
            json!({"phase":"review"}),
            Some(&["fact", "old", "tip"]),
        ),
        (
            "R04",
            json!({"workId":"next","build":"second"}),
            Some(&["old", "tip"]),
        ),
        (
            "R05",
            json!({"nowMs":39,"topics":[]}),
            Some(&["exception", "old"]),
        ),
        (
            "R06",
            json!({"nowMs":40,"workId":"next","topics":[]}),
            Some(&["new"]),
        ),
        (
            "R07",
            json!({"nowMs":55,"asOf":14}),
            Some(&["exception", "fact", "old"]),
        ),
        (
            "R08",
            json!({"destination":"cloud","topics":["device"]}),
            Some(&["exception", "old"]),
        ),
        (
            "R09",
            json!({"destination":"cloud","topics":["device"],"workId":"sensitive"}),
            None,
        ),
        (
            "R10",
            json!({"topics":["device"],"workId":"sensitive"}),
            Some(&["guard", "old", "private"]),
        ),
        (
            "R11",
            json!({"optionalSlots":0}),
            Some(&["exception", "old"]),
        ),
        (
            "R13",
            json!({"projectId":"beta","bindingValid":false}),
            None,
        ),
    ];
    for (case, input, expected) in cases {
        assert_selection(&db, case, input.clone(), *expected);
    }
    forget(&db, &tip, 1);
    assert_selection(
        &db,
        "R12",
        json!({"nowMs":55,"asOf":20}),
        Some(&["exception", "fact", "old"]),
    );
    forget(&db, &decision, 2);
    assert_selection(&db, "R14", json!({"nowMs":55,"asOf":20}), None);
}

#[test]
fn snapshots_are_scoped_and_never_reveal_hidden_heads() {
    let db = database();
    let id = save_item(&db, 10, memory("old", json!({})));
    save_item(
        &db,
        12,
        memory(
            "private",
            json!({"id":id,"revision":1,"access":"localOnly","validFrom":40}),
        ),
    );
    save_item(&db, 14, memory("other", json!({"projectId":"beta"})));
    let empty = json!({"memories":[]});
    for project in ["", "alpha", "unknown"] {
        assert_eq!(snapshot(&db, project).unwrap(), empty);
    }
    assert_eq!(snapshot(&database(), "beta").unwrap(), empty);
    let local = snapshot_for_ui(&db, "alpha", true).unwrap();
    assert_eq!(local["memories"].as_array().unwrap().len(), 1);
    assert_eq!(local["memories"][0]["text"], "claim-private");
    assert_eq!(local["memories"][0]["revision"], 2);
    assert_selection(
        &db,
        "immediate access reduction",
        json!({"destination":"cloud","asOf":11}),
        None,
    );
    let old = resolve(&db, &query(json!({}))).unwrap();
    assert_eq!(old["items"][0]["access"], "localOnly");
    assert_eq!(old["items"][0]["text"], "claim-old");
    assert_eq!(
        snapshot(&db, "beta").unwrap()["memories"][0]["text"],
        "claim-other"
    );
}

#[test]
fn revalidation_detects_only_project_changes_and_rechecks_time() {
    let db = database();
    let id = save_item(&db, 5, memory("old", json!({})));
    let before = resolve(&db, &query(json!({}))).unwrap();
    let check = json!({"expectedRevision":before["revision"]});
    save_item(&db, 6, memory("other", json!({"projectId":"beta"})));
    assert_eq!(resolve(&db, &query(check.clone())).unwrap(), before);
    save_item(
        &db,
        10,
        memory(
            "new",
            json!({"id":id,"revision":1,"validFrom":30,"validUntil":32,"build":"second"}),
        ),
    );
    assert_selection(&db, "epoch mismatch", check, None);
    let current = resolve(&db, &query(json!({}))).unwrap();
    assert_eq!(current["items"], before["items"]);
    assert_selection(
        &db,
        "scheduled correction",
        json!({"nowMs":30,"expectedRevision":current["revision"],"build":"second"}),
        Some(&["new"]),
    );
    assert_selection(
        &db,
        "no fallback on scope mismatch",
        json!({"nowMs":30}),
        Some(&[]),
    );
    assert_selection(
        &db,
        "exclusive end",
        json!({"nowMs":32,"build":"second"}),
        Some(&[]),
    );
    let view = snapshot(&db, "alpha").unwrap();
    assert_eq!(view["memories"][0]["state"], "stale");
}

#[test]
fn forget_scrubs_history_and_blocks_only_affected_work() {
    let db = database();
    let scope = json!({"workId":"job","phases":["implement","review"],"build":"first","topic":"private label"});
    let id = save_item(&db, 5, memory("old", scope.clone()));
    save_item(
        &db,
        7,
        memory("new", merge(scope, json!({"id":id,"revision":1}))),
    );
    let epoch = resolve(&db, &query(json!({}))).unwrap()["revision"].clone();
    assert_eq!(forget(&db, &id, 2), id);
    init(&db).unwrap();
    assert_eq!(
        snapshot_for_ui(&db, "alpha", true).unwrap(),
        json!({"memories":[]})
    );
    let scrubbed: i64 = db
        .query_row(
            "SELECT count(*) FROM council_memory_versions WHERE body IS NULL AND state='revoked'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(scrubbed, 2);
    assert_selection(&db, "missing required evidence", json!({"nowMs":60}), None);
    assert_selection(&db, "historical view", json!({"nowMs":60,"asOf":6}), None);
    for input in [
        json!({"workId":"another"}),
        json!({"phase":"plan"}),
        json!({"build":"different"}),
    ] {
        assert_selection(&db, "unaffected scope", input, Some(&[]));
    }
    assert_selection(
        &db,
        "old snapshot invalidated",
        json!({"workId":"another","expectedRevision":epoch}),
        None,
    );
    let stale = memory("late", json!({"id":id,"revision":2}));
    assert_eq!(
        mutate(&db, 61, json!({"op":"saveMemory","memory":stale})).unwrap_err(),
        CONFLICT
    );
}

#[test]
fn compare_and_swap_rejects_stale_edits_and_cross_project_deletion() {
    let db = database();
    let id = save_item(&db, 5, memory("old", json!({})));
    let update = json!({"id":id,"revision":1});
    save_item(&db, 6, memory("new", update.clone()));
    let before = resolve(&db, &query(json!({}))).unwrap();
    for request in [
        json!({"op":"saveMemory","memory":memory("lost", update)}),
        json!({"op":"saveMemory","memory":memory("move", json!({"id":id,"revision":2,"projectId":"beta"}))}),
        json!({"op":"forgetMemory","projectId":"alpha","id":id,"revision":1}),
        json!({"op":"forgetMemory","projectId":"beta","id":id,"revision":2}),
    ] {
        assert_eq!(mutate(&db, 7, request).unwrap_err(), CONFLICT);
    }
    let tx = db.unchecked_transaction().unwrap();
    apply(&tx,&json!({"requestId":"x","nowMs":8,"op":"forgetMemory","projectId":"alpha","id":id,"revision":2})).unwrap();
    assert_selection(&tx, "in-flight deletion", json!({}), None);
    tx.rollback().unwrap();
    assert_eq!(resolve(&db, &query(json!({}))).unwrap(), before);
}

#[test]
fn optional_limits_deduplicate_evidence_never_drop_or_truncate_constraints() {
    let db = database();
    save_item(&db, 1, memory("old", json!({})));
    for n in 0..10 {
        let item = memory(
            &n.to_string(),
            json!({"required":false,"topic":"cache","source":format!("source-{}",n/2)}),
        );
        save_item(&db, n + 2, item);
    }
    let result = resolve(&db, &query(json!({"optionalSlots":100}))).unwrap();
    let items = result["items"].as_array().unwrap();
    assert_eq!(items.len(), 6);
    assert_eq!(items[0]["text"], "claim-old");
    assert_eq!(items[1]["text"], "claim-9");
    assert_selection(
        &db,
        "no optional bytes",
        json!({"optionalBytes":1}),
        Some(&["old"]),
    );
    assert_selection(&db, "no required room", json!({"maxBytes":8}), None);
    assert_selection(
        &db,
        "topic not substring",
        json!({"topics":["cach"]}),
        Some(&["old"]),
    );
    save_item(
        &db,
        19,
        memory("same-source", json!({"source":"citation-old"})),
    );
    let both = resolve(&db, &query(json!({"optionalSlots":0}))).unwrap();
    assert_eq!(both["items"].as_array().unwrap().len(), 2);
}

#[test]
fn invalid_metadata_cannot_widen_scope_set_authority_or_persist_credentials() {
    let db = database();
    for fields in [
        json!({"projectId":" "}),
        json!({"id":"supplied"}),
        json!({"revision":1}),
        json!({"text":""}),
        json!({"access":"public"}),
        json!({"required":1}),
        json!({"source":null}),
        json!({"state":"active"}),
        json!({"source":"Bearer fake-example"}),
        json!({"topic":"password=fake"}),
        json!({"text":"api_key=fake"}),
        json!({"kind":"approval"}),
        json!({"phases":[]}),
        json!({"phases":["plan","plan"]}),
        json!({"workId":null}),
        json!({"phases":["run"]}),
        json!({"build":""}),
        json!({"validFrom":10,"validUntil":10}),
        json!({"validFrom":-1}),
        json!({"validUntil":1.2}),
        json!({"text":"x".repeat(4097)}),
    ] {
        let input = json!({"op":"saveMemory","memory":memory("bad",fields.clone())});
        assert_eq!(mutate(&db, 1, input).unwrap_err(), INVALID, "{fields}");
    }
    for fields in [
        json!({"destination":"other"}),
        json!({"phase":"unknown"}),
        json!({"asOf":21}),
        json!({"optionalSlots":-1}),
        json!({"topics":"not-an-array"}),
    ] {
        assert_eq!(resolve(&db, &query(fields)).unwrap_err(), INVALID);
    }
    assert_eq!(
        resolve(&db, &query(json!({}))).unwrap(),
        json!({"items":[],"revision":0,"blocked":false})
    );
}

#[test]
fn revocation_invalidates_pending_context_across_connections_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON")
        .unwrap();
    init(&writer).unwrap();
    let reader = Connection::open(&path).unwrap();
    init(&reader).unwrap();
    let id = save_item(
        &writer,
        10,
        memory("tip", json!({"topic":"cache","required":false})),
    );
    let pin = reader.unchecked_transaction().unwrap();
    let pending = resolve(&pin, &query(json!({}))).unwrap();
    assert_eq!(pending["items"][0]["text"], "claim-tip");
    forget(&writer, &id, 1);
    let recheck = json!({"nowMs":60, "expectedRevision":pending["revision"]});
    assert_selection(&writer, "committed withdrawal", recheck.clone(), None);
    // A read transaction pins an older view. Dispatch must use a fresh read,
    // not revalidate in the same long-running transaction that did selection.
    pin.commit().unwrap();
    assert_selection(&reader, "second connection", recheck.clone(), None);
    drop(reader);
    drop(writer);
    let reopened = Connection::open(path).unwrap();
    init(&reopened).unwrap();
    assert_selection(&reopened, "reopened epoch", recheck, None);
    assert_selection(
        &reopened,
        "reopened history",
        json!({"nowMs":60,"asOf":15}),
        Some(&[]),
    );
    assert_eq!(
        snapshot(&reopened, "alpha").unwrap(),
        json!({"memories":[]})
    );
}

#[test]
fn inactive_evidence_fails_closed_and_optional_count_is_bounded() {
    let db = database();
    for n in 0..9 {
        save_item(
            &db,
            n,
            memory(&n.to_string(), json!({"required":false,"topic":"cache"})),
        );
    }
    let result = resolve(&db, &query(json!({"optionalSlots":100}))).unwrap();
    assert_eq!(result["items"].as_array().unwrap().len(), 6);
    let id = save_item(&db, 11, memory("guard", json!({"phases":["review"]})));
    for state in ["candidate", "stale", "disputed", "superseded"] {
        db.execute(
            "UPDATE council_memory_versions SET state=? WHERE item_id=?",
            params![state, id.as_str().unwrap()],
        )
        .unwrap();
        assert_selection(&db, state, json!({"phase":"review"}), None);
        assert_selection(&db, state, json!({"phase":"plan","topics":[]}), Some(&[]));
    }
}

#[test]
fn deletion_retires_project_and_schema_is_independent() {
    let db = database();
    save_item(&db, 1, memory("old", json!({})));
    save_item(&db, 2, memory("other", json!({"projectId":"beta"})));
    mutate(
        &db,
        3,
        json!({"op":"removeProject","id":"alpha","projectId":"alpha","revision":1}),
    )
    .unwrap();
    init(&db).unwrap();
    assert_selection(&db, "retired project", json!({"asOf":2}), None);
    assert_selection(
        &db,
        "other project",
        json!({"projectId":"beta"}),
        Some(&["other"]),
    );
    assert_eq!(
        mutate(
            &db,
            4,
            json!({"op":"saveMemory","memory":memory("late",json!({}))})
        )
        .unwrap_err(),
        CONFLICT
    );
    let version: i64 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 17);
    db.execute("UPDATE council_memory_schema SET version=2", [])
        .unwrap();
    assert_eq!(init(&db).unwrap_err(), "COUNCIL_SCHEMA");
}
