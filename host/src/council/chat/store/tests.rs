use super::*;
use std::path::Path;

fn setup() -> Connection {
    let db = crate::council::open(Path::new(":memory:")).unwrap();
    db.execute_batch(
        "UPDATE council_settings SET enabled=1;
        INSERT INTO council_projects(id,name,description,goal,brief,paused)
        VALUES ('a','Alpha','','','',0),('b','Beta','','','',0);",
    )
    .unwrap();
    db
}

fn history(db: &Connection, mut req: Value) -> Value {
    req["op"] = "chatHistory".into();
    page(db, &req, &json!({})).unwrap()
}

#[test]
fn interleaved_ties_survive_new_replies_and_a_forgotten_boundary() {
    let db = setup();
    db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<45)
        INSERT INTO council_entries(id,kind,body,title,updated_at_ms) SELECT 'n'||i,'idea','note','title',100 FROM n;
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<40)
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) SELECT 'chat:'||i,'user','text',100,1,'sent' FROM n;").unwrap();
    init(&db).unwrap();
    let first = history(&db, json!({}));
    assert_eq!(first["messages"].as_array().unwrap().len(), 40);
    assert_eq!(first["messages"][0]["id"], "chat:1");
    assert_eq!(first["messages"][39]["id"], "chat:40");
    db.execute_batch("DELETE FROM council_chat_messages WHERE id='chat:1';
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('chat:new','user','next',100,1,'sent');").unwrap();
    let next = history(&db, json!({"before":first["before"]}));
    assert_eq!(next["messages"][0]["id"], "entry:n6");
    assert_eq!(next["messages"][39]["id"], "entry:n45");
    let last = history(&db, json!({"before":next["before"]}));
    assert_eq!(last["messages"].as_array().unwrap().len(), 5);
    assert_eq!(last["more"], false);
    let jump = history(&db, json!({"around":"entry:n30"}));
    assert_eq!(jump["messages"][20]["id"], "entry:n30");
    assert_eq!(jump["messages"].as_array().unwrap().len(), 40);
    assert_eq!(
        page(
            &db,
            &json!({"op":"chatHistory","around":"chat:1"}),
            &Value::Null
        )
        .unwrap_err(),
        STALE
    );
}

#[test]
fn search_uses_literal_text_and_the_hosts_local_calendar_only_on_history() {
    let db = setup();
    db.execute_batch("INSERT INTO council_entries(id,kind,body,title,project_id,updated_at_ms) VALUES
        ('idea','idea','Spring 10%_春','Title','a',86400000),('old','idea','Spring 10%_春','Old','a',0);
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state,project_id) VALUES
        ('chat:other','assistant','Spring 10%_春',86400000,1,'sent','b'),('chat:different','user','spring 105_春',86400000,1,'sent','a');").unwrap();
    let day: String = db
        .query_row("SELECT date(86400,'unixepoch','localtime')", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut req = json!({"projectId":"a","query":"spring 10%_春","day":day});
    let board = page(&db, &req, &json!({})).unwrap();
    assert_eq!(board["messages"].as_array().unwrap().len(), 4);
    let filtered = history(&db, req.clone());
    assert_eq!(filtered["messages"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["messages"][0]["id"], "entry:idea");
    req["op"] = "chatHistory".into();
    for outside in ["chat:other", "chat:different", "entry:old"] {
        req["around"] = outside.into();
        assert_eq!(page(&db, &req, &Value::Null).unwrap_err(), STALE);
    }
    req["day"] = "2026-02-29".into();
    assert_eq!(page(&db, &req, &Value::Null).unwrap_err(), INVALID);
}

fn work(db: &Connection) {
    db.execute_batch("INSERT INTO council_memberships VALUES('s','a');
        INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id) VALUES('req','submit','accepted','s','r','w');
        INSERT INTO council_entries(id,kind,body,title,updated_at_ms,request_id,project_id,session_id,run_id,acceptance,status,build_id,evidence)
        VALUES ('w','work','make a plan','Plan',1000,'req','a','s','r','proof','delivered','v1','evidence');
        INSERT INTO council_handoffs VALUES('w','implement',10);
        INSERT INTO council_entries(id,kind,body,title,project_id,session_id,run_id,source_id,updated_at_ms,build_id) VALUES
        ('result','result','方案一：出发','Plan','a','s','r','w',15,NULL),
        ('f','feedback','looks good','Feedback','a','s','r','w',20,'v1');").unwrap();
}

#[test]
fn automatic_work_has_one_original_turn_and_only_its_result_or_failure() {
    let db = setup();
    work(&db);
    db.execute_batch("DELETE FROM council_entries WHERE id='f';
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('chat:request','user','make a plan',1,1,'sent');
        INSERT INTO council_chat_delegations VALUES('chat:request','req');").unwrap();
    let view = json!({"entries":[{"id":"w","kind":"work","projectId":"a","sessionId":"s","runId":"r","revision":1,"buildId":"v1","artifacts":[{"id":"page","title":"Digest"}]}],"sessions":[{"id":"s","title":"Session"}]});
    let chat = super::super::page(&db, &json!({}), &view).unwrap();
    let messages = chat["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert!(messages[0].get("cards").is_none());
    assert_eq!(messages[1]["replyTo"], "chat:request");
    assert_eq!(messages[1]["cards"].as_array().unwrap().len(), 1);
    assert_eq!(messages[1]["cards"][0]["artifactId"], "page");
    db.execute_batch("DELETE FROM council_entries WHERE id='result'; UPDATE council_entries SET status='failed' WHERE id='w';").unwrap();
    let chat = super::super::page(&db, &json!({}), &view).unwrap();
    let messages = chat["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["state"], "failed");
    assert_eq!(messages[0]["cards"][0]["kind"], "work");
}

#[test]
fn a_decision_round_returns_to_the_original_chat_without_copying_the_request() {
    let db = setup();
    work(&db);
    db.execute_batch("DELETE FROM council_entries WHERE id IN ('result','f');
        UPDATE council_entries SET status='accepted',build_id=NULL,evidence=NULL WHERE id='w';
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('chat:q','user','make a plan',1,1,'sent');
        INSERT INTO council_chat_delegations VALUES('chat:q','req');").unwrap();
    let view = json!({"entries":[{"kind":"work","id":"w","status":"accepted","title":"Plan","revision":1,"sessionId":"s","projectId":"a","runId":"r"}],
        "sessions":[{"id":"s","title":"Plans","status":"waiting","runId":"r","question":{"id":"q1","title":"Which edition?","options":[{"id":"print","label":"Printed"},{"id":"web","label":"Web"}]}}]});
    let waiting = super::super::page(&db, &json!({}), &view).unwrap();
    assert_eq!(
        waiting["messages"][0]["workReturn"]["phase"], "waiting",
        "{waiting}"
    );
    assert_eq!(waiting["messages"][0]["cards"][0]["kind"], "brief");
    db.execute_batch("INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id) VALUES('pick','answer','accepted','s','r2','w2');
        INSERT INTO council_entries(id,kind,body,title,updated_at_ms,request_id,project_id,session_id,run_id,acceptance,status,source_id)
        VALUES('w2','work','make a plan','Plan',20,'pick','a','s','r2','proof','accepted','w');
        INSERT INTO council_handoffs VALUES('w2','implement',20);
        INSERT INTO council_entries(id,kind,body,title,project_id,session_id,run_id,source_id,updated_at_ms) VALUES ('out','result','Web edition','Plan','a','s','r2','w2',30);
        INSERT INTO council_chat_choices VALUES('w2','Which edition?','[\"Web\"]');").unwrap();
    let view = json!({"entries":[{"kind":"work","id":"w2","status":"accepted","title":"Plan","revision":1,"sessionId":"s","projectId":"a","runId":"r2","runStatus":"completed"}],"sessions":[{"id":"s","title":"Plans","status":"completed","runId":"r2"}]});
    let page = super::super::page(&db, &json!({}), &view).unwrap();
    let rows = page["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{page}");
    assert_eq!(rows[1]["replyTo"], "chat:q");
    assert_eq!(
        rows[0]["workReturn"]["decisions"][0]["selected"],
        json!(["Web"])
    );
    assert_eq!(rows[0]["workReturn"]["verified"], false);
    assert_eq!(rows[0]["workReturn"]["phase"], "ended");
    assert_eq!(
        history(&db, json!({"query":"Web"}))["messages"][0]["replyTo"],
        "chat:q"
    );
}

#[test]
fn first_open_backfills_old_entries_once_without_copying_their_bodies() {
    let db = setup();
    db.execute_batch(
        "DROP VIEW council_chat_visible;
        DROP TRIGGER council_chat_entry;
        DROP TRIGGER council_chat_turn;
        DROP TRIGGER council_chat_handoff;
        DROP TABLE council_chat_work_quotes;
        DROP TABLE council_chat_timeline;",
    )
    .unwrap();
    work(&db);
    init(&db).unwrap();
    init(&db).unwrap();
    let migrated = history(&db, json!({}));
    assert_eq!(migrated["messages"].as_array().unwrap().len(), 3);
    assert_eq!(migrated["messages"][0]["atMs"], 10);
    db.execute_batch("DELETE FROM council_entries WHERE id='result'")
        .unwrap();
    assert_eq!(history(&db, json!({"query":"方案"}))["messages"], json!([]));
}

#[test]
fn project_and_exact_run_links_use_handoff_time_and_current_versions() {
    let db = setup();
    work(&db);
    let mut view = json!({"entries":[{"id":"w","kind":"work","projectId":"a","sessionId":"s","runId":"r","revision":1,"buildId":"v1","artifactId":"correct","artifacts":[{"id":"other","title":"Other"},{"id":"correct","title":"Plan"}]}],
        "sessions":[{"id":"s","title":"Conversation","status":"waiting","runId":"r","question":{"id":"q","title":"Which?"}}]});
    let chat = page(&db, &json!({}), &view).unwrap();
    let rows = &chat["messages"];
    assert_eq!(rows[0]["atMs"], 10);
    assert_eq!(rows[0]["id"], "entry:w");
    assert_eq!(rows[1]["role"], "assistant");
    assert_eq!(rows[1]["replyTo"], rows[0]["id"]);
    assert_eq!(rows[2]["role"], "user");
    let cards = rows[1]["cards"].as_array().unwrap();
    assert!(cards.iter().any(|c| c["kind"] == "result"
        && c["id"] == "w"
        && c["buildId"] == "v1"
        && c["revision"] == 1
        && c["artifactId"] == "correct"));
    assert!(cards.iter().any(|c| c["kind"] == "brief"
        && c["id"] == "q"
        && c["runId"] == "r"
        && c["sessionId"] == "s"));
    assert!(cards
        .iter()
        .any(|c| c["kind"] == "session" && c["id"] == "s"));
    assert!(cards
        .iter()
        .any(|c| c["kind"] == "project" && c["id"] == "a"));
    view["sessions"][0]["runId"] = "later".into();
    db.execute_batch("UPDATE council_entries SET revision=2,build_id='v2' WHERE id='w';")
        .unwrap();
    let updated = page(&db, &json!({}), &view).unwrap();
    assert!(!updated.to_string().contains("artifactId"));
    assert!(!updated.to_string().contains("brief"));
    assert!(!updated["messages"][2].to_string().contains("v2"));
}

#[test]
fn a_saved_card_cannot_open_a_replacement_or_repeat_its_forbidden_title() {
    let db = setup();
    work(&db);
    let cards = json!([
        {"kind":"result","title":"original","id":"w","revision":1,"projectId":"a","sessionId":"s","runId":"r","buildId":"v1"},
        {"kind":"result","title":"wrong run","id":"w","revision":1,"projectId":"a","sessionId":"s","runId":"other","buildId":"v1"},
        {"kind":"project","title":"other project","id":"b","revision":1,"projectId":"b"},
        {"kind":"memory","title":"private","id":"m","revision":1,"projectId":"a"}
    ]);
    db.execute(
        "INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state,project_id,cards)
        VALUES ('chat:reply','assistant','read this',1,1,'sent','a',?)",
        [cards.to_string()],
    )
    .unwrap();
    let view = json!({"memories":[{"id":"m","projectId":"a","revision":1,"access":"localOnly"}]});
    let req = json!({"op":"chatHistory","query":"read this"});
    let first = page(&db, &req, &view).unwrap();
    assert_eq!(first["messages"][0]["cards"], json!([cards[0]]));
    db.execute_batch(
        "UPDATE council_entries SET revision=revision+1,build_id='replacement' WHERE id='w'",
    )
    .unwrap();
    assert!(page(&db, &req, &view).unwrap()["messages"][0]
        .get("cards")
        .is_none());
}

#[test]
fn both_roles_are_verbatim_and_never_cross_projects_or_follow_a_move() {
    let db = setup();
    work(&db);
    db.execute_batch("INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state,project_id) VALUES
        ('chat:other','user','other project',1,1,'sent','b'),('chat:none','assistant','unassigned',2,1,'sent',NULL);").unwrap();
    let refs = json!([{"id":"entry:w","revision":1},{"id":"entry:result","revision":1,"excerpt":"一：出发"}]);
    assert_eq!(quote_project(&db, &refs).unwrap().as_deref(), Some("a"));
    assert_eq!(
        quotes(&db, &refs, Some("a")).unwrap(),
        vec![
            json!({"id":"entry:w","revision":1,"role":"user","text":"make a plan"}),
            json!({"id":"entry:result","revision":1,"role":"assistant","text":"一：出发"})
        ]
    );
    assert_eq!(quotes(&db, &refs, None).unwrap_err(), SCOPE);
    assert_eq!(quotes(&db, &refs, Some("b")).unwrap_err(), SCOPE);
    let unassigned = json!({"id":"chat:none","revision":1});
    assert_eq!(
        quotes(&db, &json!([unassigned]), None).unwrap()[0]["text"],
        "unassigned"
    );
    for other in [unassigned, json!({"id":"chat:other","revision":1})] {
        assert_eq!(
            quote_project(&db, &json!([other, refs[1]])).unwrap_err(),
            SCOPE
        );
    }
    for bad in [
        json!([refs[0], refs[0]]),
        json!(vec![refs[0].clone(); 9]),
        json!({}),
        json!([{"id":"entry:w","revision":1,"role":"assistant"}]),
        json!([{"id":"entry:w","revision":1,"excerpt":"forged"}]),
    ] {
        assert_eq!(quotes(&db, &bad, Some("a")).unwrap_err(), INVALID);
    }
    db.execute_batch("UPDATE council_entries SET revision=revision+1 WHERE id='w'")
        .unwrap();
    assert_eq!(quote_project(&db, &refs).unwrap_err(), STALE);
    db.execute_batch("UPDATE council_memberships SET project_id='b' WHERE session_id='s'")
        .unwrap();
    assert_eq!(
        quotes(&db, &json!([refs[1]]), Some("a")).unwrap_err(),
        STALE
    );
    assert_eq!(history(&db, json!({"query":"方案"}))["messages"], json!([]));
}

#[test]
fn work_refs_outlive_a_jump_but_never_resurface_forgotten_text() {
    let mut db = setup();
    work(&db);
    db.execute_batch("INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('chat:ask','user','private note',1,1,'sent');").unwrap();
    let refs = json!([{"id":"chat:ask","revision":1,"excerpt":"private"}]);
    let tx = db.transaction().unwrap();
    remember_work(&tx, "w", &refs).unwrap();
    tx.commit().unwrap();
    let before = history(&db, json!({"projectId":"a"}));
    assert_eq!(before["messages"][0]["quotes"], refs);
    db.execute_batch("DELETE FROM council_chat_messages WHERE id='chat:ask'")
        .unwrap();
    let after = history(&db, json!({}));
    assert!(!after.to_string().contains("private"));
    assert_eq!(after["messages"][0]["quotes"][0]["id"], "chat:ask");
    db.execute_batch("UPDATE council_settings SET enabled=0")
        .unwrap();
    assert_eq!(
        page(&db, &json!({}), &Value::Null).unwrap_err(),
        "COUNCIL_DISABLED"
    );
    assert_eq!(quote_project(&db, &refs).unwrap_err(), "COUNCIL_DISABLED");
}
