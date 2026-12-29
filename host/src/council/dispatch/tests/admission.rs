use super::*;
use crate::test_support::agent::{seed_workspace, TestHome};

#[test]
fn workspace_selection_never_falls_back_from_a_bad_target() {
    let home = TestHome::new("council-targets");
    let item = seed_workspace(home.path(), "Studio");
    let registered = json!({"cwd":item.path});
    assert_eq!(workspace(&registered).unwrap(), PathBuf::from(&item.path));
    assert_eq!(workspace(&json!({"cwd":"."})).unwrap_err(), SCOPE);
    assert_eq!(workspace(&json!({"cwd":home.path()})).unwrap_err(), SCOPE);
    assert_eq!(workspace(&json!({"cwd":42})).unwrap_err(), INVALID);
    crate::store::archive_workspace(&item.id, &[]).unwrap();
    assert_eq!(workspace(&registered).unwrap_err(), SCOPE);
    let first = workspace(&json!({})).unwrap();
    let second = workspace(&json!({"cwd":""})).unwrap();
    assert_ne!(first, second);
    assert_eq!(first.parent(), second.parent());
    assert!(!first.exists() && !second.exists());
}

#[test]
fn reviewed_instructions_bind_one_project_without_rewriting_the_request() {
    let _home = TestHome::new("council-new-project");
    let mut db = open(Path::new(":memory:")).unwrap();
    write(&mut db, json!({"op":"enable","enabled":true}));
    let req = json!({"requestId":"first","op":"submit","text":"Spring issue\nMake a sample","accept":"", "phase":"implement","intent":"delegate","nowMs":now()});
    let Admission::New(plan) = mutate(&mut db, |tx| {
        admit_request(
            tx,
            &req,
            &["demo/writer".into()],
            Some("demo/writer"),
            false,
        )
    })
    .unwrap() else {
        panic!("no fresh assignment")
    };
    assert_eq!(plan.model.as_deref(), Some("demo/writer"));
    let pid = plan.project.as_deref().unwrap();
    let data = ledger::snapshot(&db).unwrap();
    assert_eq!(data["projects"][0]["name"], "Spring issue");
    assert_eq!(data["entries"][0]["accept"], req["text"]);
    assert_eq!(req["accept"], "");
    let message = mutate(&mut db, |tx| prepare(tx, &plan, "new-session", &req)).unwrap();
    assert!(message.starts_with("Spring issue\nMake a sample"));
    let assigned = ledger::membership(&db).unwrap();
    assert!(in_project(active_project(&assigned, pid).unwrap(), "new-session").unwrap());
    assert!(matches!(
        mutate(&mut db, |tx| begin(tx, &req, &[])),
        Ok(Admission::Existing(_))
    ));
    assert_eq!(items(&assigned, "projects").unwrap().len(), 1);
}

#[test]
fn refused_assignment_rolls_back_the_claim_and_never_creates_a_work_record() {
    let mut db = open(Path::new(":memory:")).unwrap();
    let req = setup(&mut db);
    let q = scoped(&db);
    for (patch, code) in [
        (json!({"sessionId":"x".repeat(257)}), INVALID),
        (json!({"requestId":"x".repeat(257)}), INVALID),
        (json!({"model":"test/other"}), CONFLICT),
        (json!({"cwd":"/untrusted"}), CONFLICT),
        (json!({"projectId":"different"}), SCOPE),
        (json!({"sessionId":"not-member"}), SCOPE),
        (
            json!({"op":"answer","questionId":q,"selectedIds":[]}),
            INVALID,
        ),
        (
            json!({"op":"answer","questionId":q,"references":[],"selectedIds":["a"]}),
            INVALID,
        ),
        (
            json!({"op":"answer","questionId":q,"selectedIds":[""]}),
            INVALID,
        ),
        (json!({"op":"other"}), INVALID),
        (json!({"text":"  "}), INVALID),
    ] {
        let mut input = req.clone();
        input
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let result = mutate(&mut db, |tx| begin(tx, &input, &[]));
        assert_eq!(result.err().as_deref(), Some(code), "{patch}");
        assert!(ledger::lookup(&db, input["requestId"].as_str().unwrap())
            .unwrap()
            .is_none());
    }
    assert_eq!(ledger::snapshot(&db).unwrap()["entries"], json!([]));
}

#[test]
fn unassigned_work_does_not_acquire_a_project_during_the_send() {
    let mut db = open(Path::new(":memory:")).unwrap();
    let mut input = setup(&mut db);
    let pid = input.as_object_mut().unwrap().remove("projectId").unwrap();
    input["sessionId"] = "other".into();
    input["intent"] = "delegate".into();
    input["phase"] = "implement".into();
    let plan = admit(&mut db, &input);
    assert!(plan.project.is_none());
    let text = mutate(&mut db, |tx| prepare(tx, &plan, "other", &input)).unwrap();
    assert!(!text.contains("Project background"));
    write(
        &mut db,
        json!({"op":"assign","sessionId":"other","previousProjectId":null,"projectId":pid}),
    );
    assert_eq!(
        mutate(&mut db, |tx| prepare(tx, &plan, "other", &input)).unwrap_err(),
        SCOPE
    );
}

#[test]
fn stage_instructions_are_authoritative_and_change_at_the_last_check() {
    let mut db = open(Path::new(":memory:")).unwrap();
    let mut req = setup(&mut db);
    req["intent"] = "delegate".into();
    let pid = req["projectId"].as_str().unwrap();
    let stage = |revision, mode: &str| json!({"op":"phaseParticipation","projectId":pid,"phase":"plan","participation":mode,"revision":revision});
    write(&mut db, stage(0, "lead"));
    let plan = admit(&mut db, &req);
    assert!(plan.read_only);
    let text = mutate(&mut db, |tx| prepare(tx, &plan, "s1", &req)).unwrap();
    assert!(text.contains("user leads"));
    write(&mut db, stage(1, "explore"));
    assert!(context(&db, pid, &req, "w")
        .unwrap()
        .contains("Compare alternatives"));
    write(&mut db, stage(2, "delegate"));
    assert!(context(&db, pid, &req, "w")
        .unwrap()
        .contains("existing permissions"));
    assert_eq!(
        mutate(&mut db, |tx| prepare(tx, &plan, "s1", &req)).unwrap_err(),
        CONFLICT
    );
}

#[test]
fn routine_progress_does_not_require_a_reviewer_or_eclipse_a_human_role() {
    for (role, intent, independent) in [
        ("delegate", "delegate", true),
        ("decisions", "delegate", true),
        ("lead", "delegate", false),
        ("delegate", "explore", false),
    ] {
        let mut db = open(Path::new(":memory:")).unwrap();
        let mut req = setup(&mut db);
        req["intent"] = intent.into();
        req["involvement"] = role.into();
        let plan = admit(&mut db, &req);
        let message = mutate(&mut db, |tx| prepare(tx, &plan, "s1", &req)).unwrap();
        assert!(message.contains("Lead with the result"), "{message}");
        assert_eq!(
            message.contains("Resolve routine, reversible details"),
            independent,
            "{message}"
        );
        assert_eq!(plan.read_only, !independent);
        assert!(message.contains("No new authority"));
        assert!(!message.contains("How long should the report be?"));
        assert!(message.contains("100 identical queries"));
        assert_eq!(
            reviewer::snapshot(&db, now()).unwrap()["reviewPolicy"]["today"],
            0
        );
    }
}

#[test]
fn a_reserved_choice_constrains_the_initial_run_even_without_paid_review() {
    let mut db = open(Path::new(":memory:")).unwrap();
    let mut req = setup(&mut db);
    req["intent"] = "delegate".into();
    let pid = field(&req, "projectId").unwrap();
    let plan = admit(&mut db, &req);
    let before = mutate(&mut db, |tx| prepare(tx, &plan, "s1", &req)).unwrap();
    for topic in ["format", "order", "prototype", "length", "layout"] {
        db.execute("INSERT INTO council_review_ask VALUES(?,?)", [pid, topic])
            .unwrap();
    }
    let changed = mutate(&mut db, |tx| prepare(tx, &plan, "s1", &req)).unwrap();
    assert_ne!(
        before, changed,
        "a late veto must invalidate the earlier prepared request"
    );
    assert_eq!(changed.matches("Ask the user before deciding").count(), 5);
    assert!(changed.contains("report layout"));
    assert!(changed.contains("not already specified"));
    let mut other = String::new();
    reviewer::reserved_decisions(&db, "unrelated", &mut other).unwrap();
    assert!(other.is_empty());
    db.execute_batch("PRAGMA ignore_check_constraints=ON;")
        .unwrap();
    db.execute("INSERT INTO council_review_ask VALUES(?,'bogus')", [pid])
        .unwrap();
    assert_eq!(
        mutate(&mut db, |tx| prepare(tx, &plan, "s1", &req)).unwrap_err(),
        STORAGE
    );
}
