use super::*;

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
