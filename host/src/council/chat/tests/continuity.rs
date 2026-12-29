use super::*;

#[tokio::test]
async fn manual_decision_replaces_the_proposal_without_opening_the_rest_of_the_project() {
    let _home = TestHome::new("council-ledger-continuity");
    let (_server, _mock, who) = start().await;
    let mut db = open(&who.path).unwrap();
    db.execute_batch("INSERT INTO council_projects VALUES('project',1,'Conference','','','','decisions',0);
        INSERT INTO council_memberships VALUES('worker','project'),('other','project');
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('proposal','user','Compare halls',1,1,'sent');
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state,reply_to) VALUES('draft','assistant','Choose A or B',2,1,'sent','proposal');").unwrap();
    for (id, text) in [("worker", "Make a budget"), ("other", "Private contract")] {
        let mut req = json!({"op":"submit","requestId":id,"phase":"implement","intent":"delegate","text":text,"accept":""});
        if id == "other" {
            req["projectId"] = "project".into();
        }
        let tx = db.transaction().unwrap();
        ledger::reserve(&tx, &req).unwrap();
        tx.execute("UPDATE council_receipts SET session_id=?1,run_id=?1,entry_id=?1,status='accepted' WHERE request_id=?1",[id]).unwrap();
        tx.execute("INSERT INTO council_entries(id,kind,project_id,request_id,session_id,run_id,title,body,updated_at_ms,status,acceptance)
            VALUES(?1,'work','project',?1,?1,?1,?2,?2,3,'accepted',?2)",params![id,text]).unwrap();
        tx.commit().unwrap();
    }
    db.execute_batch("INSERT INTO council_chat_global_work VALUES('worker');
        INSERT INTO council_receipts(request_id,operation,session_id,run_id,entry_id,status) VALUES('answer','answer','worker','latest','child','accepted');
        INSERT INTO council_entries(id,kind,project_id,request_id,session_id,run_id,title,body,updated_at_ms,status,source_id,acceptance) VALUES
        ('child','work','project','answer','worker','latest','Budget','Make a budget',4,'accepted','worker','Make a budget'),
        ('proof','result','project',NULL,'worker','latest','Budget','Hall A, 3800',5,'saved','child',NULL);
        INSERT INTO council_chat_choices VALUES('child','Venue?','[\"Hall A\"]');").unwrap();
    let (_, turn)=send(&who,json!({"op":"chat","routing":true,"automatic":true,"revision":1,"requestId":"ask","text":"Which hall?"})).await.unwrap();
    let mut turn = turn.unwrap();
    turn.input["cards"] = json!([]);
    let view = json!({"agentAvailable":true,"projects":[{"id":"project","name":"Conference","paused":false}],
        "sessions":[{"id":"worker","runId":"latest","status":"completed"},{"id":"other","runId":"other","status":"completed"}],
        "entries":[{"id":"child","revision":1,"kind":"work","projectId":"project","sessionId":"worker","runId":"latest","status":"accepted","control":{},"text":"Make a budget"},
        {"id":"other","revision":1,"kind":"work","projectId":"project","sessionId":"other","runId":"other","status":"accepted","control":{},"text":"Private contract"}]});
    for legacy in [false, true] {
        if legacy {
            db.execute("DELETE FROM council_chat_global_work", [])
                .unwrap();
        }
        let data = scheduler::records_for_test(&db, &turn, &view);
        let recent = items(&data, "recent").unwrap();
        assert_eq!(recent.len(), 2, "{data}");
        assert_eq!(recent[0]["answer"], "Choose A or B");
        assert_eq!(recent[1]["text"], "Make a budget");
        assert_eq!(recent[1]["answer"], "Hall A, 3800");
        assert_eq!(
            recent[1]["confirmedUserChoices"][0]["selected"],
            json!(["Hall A"])
        );
        assert_eq!(recent[1]["verified"], false);
        assert_eq!(items(&data, "items").unwrap().len(), 1);
        assert!(!data.to_string().contains("Private contract"));
    }
    db.execute(
        "UPDATE council_chat_timeline SET entry_id=NULL WHERE entry_id='worker'",
        [],
    )
    .unwrap();
    let hidden = scheduler::records_for_test(&db, &turn, &view);
    assert!(!hidden.to_string().contains("Hall A"));
    sign_out().await;
}

#[tokio::test]
async fn recent_pairs_by_original_request_across_intervening_turns_without_another_model_call() {
    use crate::test_support::agent::TestHome;
    let _home = TestHome::new("council-context-pair");
    let (server, mock, who) = start().await;
    let db = open(&who.path).unwrap();
    db.execute_batch("INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES
        ('chat:first','user','Compare the spring proof',1,1,'sent'),('chat:second','user','Compare the summer proof',2,1,'sent');
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state,reply_to) VALUES
        ('chat:fast','assistant','Summer is 48',3,1,'sent','chat:second'),('chat:slow','assistant','Spring is 42',4,1,'sent','chat:first');
        WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<12)
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) SELECT 'chat:gap'||i,'user','Intervening question '||i,i+4,1,'sent' FROM n;
        INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('chat:fail','user','hidden failed input',21,1,'failed');").unwrap();
    answer(&server, "Summer, by six.");
    let v=call(&who,json!({"op":"chat","revision":1,"requestId":"ask-again","automatic":true,"routing":true,"text":"Which proof was higher?"})).await.unwrap();
    settled(&who, field(&v["receipt"], "entryId").unwrap()).await;
    let sent = posts(&server);
    assert_eq!(sent.len(), 1);
    let data: Value =
        serde_json::from_str(sent[0]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(data["recent"][0]["answer"], "Spring is 42");
    assert_eq!(data["recent"][1]["answer"], "Summer is 48");
    assert!(!data.to_string().contains("hidden failed input"));
    assert!(!data.to_string().contains("chat:first"));
    assert!(mock.requests_of("new_session").is_empty());
    crate::council::sign_out().await;
}
