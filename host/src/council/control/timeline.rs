//! A projection of this handoff only. Never copy excerpts, review prompts or
//! evidence into the control log; forgotten records must disappear on reread.
use super::super::*;

pub(super) fn init(db: &Connection) -> Result<()> {
    // Receipts have no timestamp. Capture the transition in the settlement
    // transaction (including reconciliation), not a later mutable update time.
    db.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS council_control_accepted
         AFTER UPDATE OF status ON council_entries
         WHEN NEW.kind='work' AND NEW.status='accepted' AND OLD.status IN ('saved','pending','unknown')
         BEGIN
           INSERT INTO council_control_events(work,kind,at_ms)
             SELECT NEW.id,'accepted',CAST(unixepoch('subsec')*1000 AS INTEGER)
             FROM council_receipts r JOIN council_handoffs h ON h.work=NEW.id
             WHERE r.request_id=NEW.request_id AND r.entry_id=NEW.id AND r.status='accepted'
               AND r.operation IN ('submit','answer') AND r.session_id=NEW.session_id AND r.run_id=NEW.run_id;
         END;",
    )
    .map_err(storage)
}

// Keep the original handoff plus the most recent facts. Equal timestamps are
// ordered by source and the source's own durable sequence, never by label.
// Drive indexed lookups from the one work, not every receipt on each page.
const HISTORY: &str = "
WITH target AS MATERIALIZED (
    SELECT b.* FROM council_bound_runs b
    WHERE b.work=?1 AND b.session<>'' AND b.run<>''
      AND NOT EXISTS (SELECT 1 FROM council_receipts d WHERE d.run_id=b.run
          AND d.status='accepted' AND d.request_id<>b.request)
), verdicts AS (
    SELECT o.work_id,o.revision,o.outcome,o.build_id,o.at_ms,
           lead(o.at_ms) OVER (ORDER BY o.revision) AS next_ms
    FROM council_outcomes o WHERE o.work_id=?1
), facts(kind,at_ms,body,stage,seq) AS (
    SELECT 'submitted',created_ms,NULL,0,0 FROM target
    UNION ALL
    SELECT c.kind,c.at_ms,CASE WHEN c.kind IN ('supplement','redirect') THEN c.body END,1,c.seq
    FROM target b CROSS JOIN council_control_events c ON c.work=b.work
    WHERE c.kind IN ('accepted','paused','resumed','stop','ended','supplement','redirect',
                     'cancelPending','delegate','decisions','lead','forwarded','blocked','unknown')
    UNION ALL
    SELECT 'ended',c.checked_ms,NULL,2,0
    FROM target b JOIN council_run_checks c ON c.work=b.work AND c.run=b.run AND c.done=1
    WHERE NOT EXISTS (SELECT 1 FROM council_control_events x WHERE x.work=b.work AND x.kind='ended')
    UNION ALL
    SELECT CASE WHEN v.automatic=1 THEN 'automatic' ELSE 'answered' END,a.created_ms,
           CASE v.feedback WHEN 'good' THEN '建议有帮助 / Helpful suggestion'
                           WHEN 'bad' THEN '建议没帮助 / Unhelpful suggestion' END,3,e.rowid
    FROM target b CROSS JOIN council_entries e ON e.source_id=b.work AND e.kind='work'
    CROSS JOIN council_bound_runs a ON a.work=e.id AND a.project IS b.project AND a.session=b.session
    CROSS JOIN council_receipts r ON r.request_id=a.request AND r.operation='answer' AND r.question_id<>''
    LEFT JOIN council_review_enrolled n ON n.work=b.work AND n.session=b.session AND n.project=b.project
    LEFT JOIN council_reviews v ON v.work=n.work AND v.question=r.question_id AND v.request=a.request
    WHERE a.created_ms>=b.created_ms AND a.run<>'' AND a.run<>b.run
      AND NOT EXISTS (SELECT 1 FROM council_receipts d WHERE d.run_id=a.run
          AND d.status='accepted' AND d.request_id<>a.request)
    UNION ALL
    SELECT o.outcome,o.at_ms,(
        SELECT '反馈 / Feedback: ' || f.body FROM council_entries f
        WHERE f.source_id=b.work AND f.kind='feedback' AND f.build_id=o.build_id
          AND f.project_id IS b.project AND f.session_id=b.session AND f.run_id=b.run
          AND f.updated_at_ms>=o.at_ms AND (o.next_ms IS NULL OR f.updated_at_ms<o.next_ms)
        ORDER BY f.updated_at_ms DESC,f.rowid DESC LIMIT 1
    ),4,o.revision
    FROM target b JOIN verdicts o ON o.work_id=b.work
    WHERE o.outcome IN ('delivered','verified','failed','rework')
), recent AS (
    SELECT * FROM facts WHERE at_ms BETWEEN 0 AND 9007199254740991
    ORDER BY stage=0 DESC,at_ms DESC,stage DESC,seq DESC LIMIT 24
)
SELECT kind,at_ms,CASE WHEN length(body)>240 THEN substr(body,1,239)||'…' ELSE body END
FROM recent ORDER BY at_ms,stage,seq";

pub(super) fn events(db: &Connection, work: &str) -> Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(HISTORY).map_err(storage)?;
    let rows = stmt
        .query_map([work], |row| {
            let kind: String = row.get(0)?;
            let at: i64 = row.get(1)?;
            let text: Option<String> = row.get(2)?;
            let mut event = json!({"kind":kind,"atMs":at});
            if let Some(text) = text.filter(|s| !s.trim().is_empty()) {
                event["text"] = text.into();
            }
            Ok(event)
        })
        .map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Connection {
        let mut db = open(Path::new(":memory:")).unwrap();
        db.execute_batch(
            "INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES('p','P','','','',0);
             INSERT INTO council_memberships VALUES('s','p');
             INSERT INTO council_receipts(request_id,operation,entry_id,session_id,status)
                VALUES('k','submit','w','s','pending');
             INSERT INTO council_requests(id,fingerprint,receipt_id) VALUES('k',X'00','k');
             INSERT INTO council_entries(id,kind,project_id,session_id,request_id,title,body,acceptance,status,updated_at_ms)
                VALUES('w','work','p','s','k','Title','Task','Criteria','pending',1);
             INSERT INTO council_handoffs VALUES('w','plan',1);",
        ).unwrap();
        mutate(&mut db, |tx| {
            ledger::settle(
                tx,
                &json!({"requestId":"k","runId":"r","status":"accepted"}),
            )
        })
        .unwrap();
        db
    }

    #[test]
    fn settlement_has_its_own_time_and_an_end_is_not_a_delivery() {
        let db = fixture();
        let initial = events(&db, "w").unwrap();
        assert_eq!(initial.len(), 2);
        assert_eq!(initial[0], json!({"kind":"submitted","atMs":1}));
        assert_eq!(initial[1]["kind"], "accepted");
        let accepted = initial[1]["atMs"].as_i64().unwrap();
        assert!(accepted > 1);
        db.execute(
            "INSERT INTO council_run_checks(work,run,checked_ms,done) VALUES('w','r',?,1)",
            [accepted + 1],
        )
        .unwrap();
        db.execute(
            "UPDATE council_entries SET updated_at_ms=?,evidence='private' WHERE id='w'",
            [accepted + 2],
        )
        .unwrap();
        let ended = events(&db, "w").unwrap();
        assert_eq!(ended[..2], initial);
        assert_eq!(ended[2..], [json!({"kind":"ended","atMs":accepted+1})]);
        db.execute("UPDATE council_run_checks SET run='other'", [])
            .unwrap();
        assert_eq!(events(&db, "w").unwrap(), initial);
        db.execute("DELETE FROM council_memberships", []).unwrap();
        assert!(events(&db, "w").unwrap().is_empty());
        db.execute(
            "UPDATE council_entries SET project_id=NULL WHERE id='w'",
            [],
        )
        .unwrap();
        assert_eq!(events(&db, "w").unwrap(), initial);
        db.execute(
            "INSERT INTO council_receipts(request_id,operation,session_id,run_id,status)
            VALUES('duplicate','submit','other','r','accepted')",
            [],
        )
        .unwrap();
        assert!(events(&db, "w").unwrap().is_empty());
    }

    fn dated_fixture() -> Connection {
        let db = fixture();
        db.execute(
            "UPDATE council_control_events SET at_ms=2 WHERE kind='accepted'",
            [],
        )
        .unwrap();
        db
    }

    #[test]
    fn feedback_is_live_and_bound_to_the_build_and_scope() {
        let db = dated_fixture();
        db.execute_batch(
            "INSERT INTO council_outcomes VALUES('w',3,'delivered','a','private evidence',5),
                ('w',4,'verified','a','private evidence',6),('w',5,'rework','b','private evidence',9);
             INSERT INTO council_entries(id,source_id,kind,project_id,session_id,run_id,title,body,updated_at_ms,build_id) VALUES
                ('f','w','feedback','p','s','r','','Check spelling',7,'a'),
                ('unscoped','w','feedback',NULL,'s','r','','private',8,'a'),
                ('stale','w','feedback','p','s','r','','private',8,'b');",
        ).unwrap();
        let list = events(&db, "w").unwrap();
        assert_eq!(list[2], json!({"kind":"delivered","atMs":5}));
        assert_eq!(list[3]["kind"], "verified");
        assert!(list[3]["text"]
            .as_str()
            .unwrap()
            .ends_with("Check spelling"));
        assert_eq!(list[4], json!({"kind":"rework","atMs":9}));
        assert!(!json!(list).to_string().contains("private"));
        db.execute("DELETE FROM council_entries WHERE id='f'", [])
            .unwrap();
        assert!(events(&db, "w")
            .unwrap()
            .iter()
            .all(|v| v.get("text").is_none()));
    }

    #[test]
    fn only_the_accepted_child_and_exact_review_identify_an_automatic_reply() {
        let db = dated_fixture();
        db.execute_batch(
            "INSERT INTO council_receipts(request_id,operation,entry_id,session_id,run_id,status,question_id)
                VALUES('reply','answer','child','s','next','accepted','q');
             INSERT INTO council_entries(id,kind,project_id,session_id,run_id,request_id,source_id,title,body,acceptance,status,updated_at_ms)
                VALUES('child','work','p','s','next','reply','w','title','task','criteria','accepted',6);
             INSERT INTO council_handoffs VALUES('child','plan',5);
             INSERT INTO council_review_enrolled VALUES('w','p','s',1,1);
             INSERT INTO council_reviews(id,work,question,title,model,state,updated,request,automatic,feedback)
                VALUES('v','w','q','private','private','sent',9,'reply',1,'good');",
        ).unwrap();
        let reply = events(&db, "w").unwrap()[2].clone();
        assert_eq!(reply["kind"], "automatic");
        assert_eq!(reply["atMs"], 5);
        assert!(!reply.to_string().contains("private"));
        db.execute("UPDATE council_reviews SET request='different'", [])
            .unwrap();
        assert_eq!(
            events(&db, "w").unwrap()[2],
            json!({"kind":"answered","atMs":5})
        );
        db.execute(
            "UPDATE council_receipts SET status='unknown' WHERE request_id='reply'",
            [],
        )
        .unwrap();
        assert_eq!(events(&db, "w").unwrap().len(), 2);
    }

    #[test]
    fn keep_the_handoff_and_newest_events_in_stable_order() {
        let db = dated_fixture();
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<40)
             INSERT INTO council_control_events(work,kind,at_ms,body)
                SELECT 'w','supplement',3,CAST(i AS TEXT) FROM n;
             INSERT INTO council_control_events(work,kind,at_ms,body) VALUES
                ('w','paused',4,'private'),('w','unrecognized',5,'private');",
        )
        .unwrap();
        let list = events(&db, "w").unwrap();
        assert_eq!(list.len(), 24);
        assert_eq!(list[0]["kind"], "submitted");
        assert_eq!(list[1]["text"], "19");
        assert_eq!(list[22]["text"], "40");
        assert_eq!(list[23], json!({"kind":"paused","atMs":4}));
    }
}
