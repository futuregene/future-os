//! Chat retention is independent of project, run, and delivery retention.
use super::*;

pub(super) fn head(db: &Connection) -> Result<i64> {
    db.query_row(
        "SELECT coalesce(max(seq),0) FROM council_chat_timeline",
        [],
        |r| r.get(0),
    )
    .map_err(storage)
}

pub(in crate::council) fn remove(tx: &Transaction<'_>, req: &Value) -> Result<Value> {
    let clear = req["op"] == "clearChat";
    if req.as_object().ok_or(INVALID)?.keys().any(|k| {
        !matches!(k.as_str(), "op" | "scopeId" | "requestId" | "nowMs")
            && !(if clear {
                k == "through"
            } else {
                k == "id" || k == "revision"
            })
    }) {
        return Err(INVALID.into());
    }
    if clear {
        // Do not consume another device's new question, or a late answer,
        // while the confirmation is open. Timeline keys are never recycled.
        if req["through"].as_i64() != Some(head(tx)?) {
            return Err(STALE.into());
        }
        tx.execute_batch(
            "DELETE FROM council_chat_messages;
            DELETE FROM council_chat_work_quotes;
            UPDATE council_chat_timeline SET entry_id=NULL WHERE entry_id IS NOT NULL;",
        )
        .map_err(storage)?;
    } else {
        let id = field(req, "id")?;
        let row = lookup(tx, id)?.ok_or(STALE)?;
        if req["revision"].as_i64() != Some(row.revision) {
            return Err(STALE.into());
        }
        if row.kind.is_none() {
            // reply_to has ON DELETE CASCADE. Keep the independent answer,
            // but revoke any action that relied on the missing original.
            tx.execute(
                "UPDATE council_chat_messages SET reply_to=NULL WHERE reply_to=?",
                [id],
            )
            .map_err(storage)?;
            // The automatic work copy must not appear when its link cascades.
            tx.execute("UPDATE council_chat_timeline SET entry_id=NULL WHERE entry_id IN
                (SELECT r.entry_id FROM council_chat_delegations d JOIN council_receipts r ON r.request_id=d.request WHERE d.message=?)",[id]).map_err(storage)?;
            tx.execute("DELETE FROM council_chat_messages WHERE id=?", [id])
                .map_err(storage)?;
        } else {
            tx.execute(
                "UPDATE council_chat_timeline SET entry_id=NULL WHERE seq=?",
                [row.key.1],
            )
            .map_err(storage)?;
        }
        // Stored selections contain verbatim excerpts. Remove those too.
        for (table, column) in [
            ("council_chat_messages", "quotes"),
            ("council_chat_work_quotes", "refs"),
        ] {
            tx.execute(&format!("UPDATE {table} SET {column}=(SELECT json_group_array(json(value)) FROM json_each({column}) WHERE json_extract(value,'$.id')<>?1) WHERE EXISTS(SELECT 1 FROM json_each({column}) WHERE json_extract(value,'$.id')=?1)"),[id]).map_err(storage)?;
        }
    }
    tx.execute_batch("UPDATE council_page_epoch SET token=hex(randomblob(16));")
        .map_err(storage)?;
    Ok(json!({"requestId":req["requestId"],"status":"saved"}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::council::{chat::context, open, store};
    #[test]
    fn terminal_observation_after_clear_stays_in_results_not_the_next_chat() {
        let mut db = open(std::path::Path::new(":memory:")).unwrap();
        db.execute_batch("UPDATE council_settings SET enabled=1;
            INSERT INTO council_receipts(request_id,operation) VALUES('initial','submit');
            INSERT INTO council_entries(id,kind,title,body,updated_at_ms,request_id,acceptance) VALUES('w','work','Estimate','Ask',1,'initial','Check');").unwrap();
        let clear =
            json!({"op":"clearChat","requestId":"clear","through":head(&db).unwrap(),"nowMs":2});
        store(&mut db, &clear, true).unwrap();
        db.execute_batch(
            "INSERT INTO council_entries(id,kind,title,body,updated_at_ms,source_id)
            VALUES('late','result','Estimate','Old answer',3,'w');",
        )
        .unwrap();
        assert!(lookup(&db, "entry:late").unwrap().is_none());
        assert_eq!(
            db.query_row(
                "SELECT body FROM council_entries WHERE id='late'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "Old answer"
        );
    }

    #[test]
    fn erase_either_side_and_reset_across_pages_without_erasing_work() {
        let mut db = open(std::path::Path::new(":memory:")).unwrap();
        db.execute_batch("UPDATE council_settings SET enabled=1;
            INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('chat:q','user','private question',1,1,'sent');
            INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state,reply_to) VALUES('chat:a','assistant','answer',2,1,'sent','chat:q');
            INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state,quotes) VALUES('chat:next','user','next',3,1,'sent','[{\"id\":\"chat:q\",\"revision\":1,\"excerpt\":\"private\"}]');
            WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<55) INSERT INTO council_entries(id,kind,body,title,updated_at_ms) SELECT 'e'||i,'idea','entry','title',i+5 FROM n;").unwrap();
        let delete = |id: &str| json!({"op":"deleteChatMessage","id":id,"revision":1,"requestId":id,"nowMs":120});
        store(&mut db, &delete("chat:q"), true).unwrap();
        assert!(lookup(&db, "chat:q").unwrap().is_none());
        assert!(lookup(&db, "chat:a").unwrap().unwrap().reply.is_none());
        assert_eq!(lookup(&db, "chat:next").unwrap().unwrap().refs, "[]");
        assert_eq!(context::recent(&db, None).unwrap().len(), 2);
        store(&mut db, &delete("chat:a"), true).unwrap();
        store(&mut db, &delete("entry:e5"), true).unwrap();
        assert!(lookup(&db, "entry:e5").unwrap().is_none());
        let mut clear =
            json!({"op":"clearChat","requestId":"reset","through":head(&db).unwrap(),"nowMs":125});
        let insert="INSERT INTO council_chat_messages(id,role,body,created_ms,revision,state) VALUES('chat:new','user','late',100,1,'sent')";
        db.execute_batch(insert).unwrap();
        assert!(store(&mut db, &clear, true).is_err());
        assert!(lookup(&db, "chat:new").unwrap().is_some());
        clear["through"] = head(&db).unwrap().into();
        store(&mut db, &clear, true).unwrap();
        assert!(context::recent(&db, None).unwrap().is_empty());
        assert_eq!(
            page(&db, &json!({}), &Value::Null).unwrap()["messages"],
            json!([])
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM council_entries", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            55
        );
        db.execute_batch(insert).unwrap();
        store(&mut db, &clear, true).unwrap();
        assert!(lookup(&db, "chat:new").unwrap().is_some());
    }
}
