//! Local evidence only. Neither a model's topic nor an agreement rate can
//! authorize a reply or create learned examples.
use super::*;

pub(super) fn recent(db: &Connection) -> Result<Vec<Value>> {
    let mut q = db.prepare("SELECT r.id,e.project,e.session,r.question,r.title,r.model,
        iif(r.state='sending','unknown',r.state),r.updated,r.selected,r.label,r.reason,r.feedback,
        g.work IS NOT NULL AND a.review IS NULL,r.work,coalesce(r.category,a.topic),
        iif(v.project IS NOT NULL,'ask',NULL),
        CASE WHEN r.state='answered' AND NOT r.automatic AND s.review IS NOT NULL
             THEN iif(s.agreed,'agreed','different') END,
        (SELECT b.work FROM council_bound_runs b JOIN council_entries w ON w.id=b.work
          JOIN council_receipts x ON x.request_id=b.request AND x.operation='answer' AND x.question_id=r.question
          WHERE b.request=r.request AND b.session=e.session AND b.project=e.project
            AND w.source_id=e.work AND r.state IN ('sent','answered')),
        a.review IS NOT NULL
        FROM council_reviews r JOIN council_review_enrolled e USING(work)
        LEFT JOIN council_review_grants g USING(work)
        LEFT JOIN council_review_advice a ON a.review=r.id
        LEFT JOIN council_review_shadow s ON s.review=r.id
        LEFT JOIN council_review_ask v ON v.project=e.project AND v.category=coalesce(r.category,a.topic)
        ORDER BY r.updated DESC,r.rowid DESC LIMIT 24").map_err(storage)?;
    let reviews = q.query_map([], |r| {
        let mut item=json!({"id":r.get::<_,String>(0)?,"projectId":r.get::<_,String>(1)?,"sessionId":r.get::<_,String>(2)?,
          "questionId":r.get::<_,String>(3)?,"title":r.get::<_,String>(4)?,"model":r.get::<_,String>(5)?,"status":r.get::<_,String>(6)?,"updatedAtMs":r.get::<_,i64>(7)?,"workId":r.get::<_,String>(13)?});
        let execution = r.get::<_,bool>(12)?;
        if execution {item["execute"]=true.into();}
        for (i,key) in [(8,"selectedId"),(9,"label"),(10,"reason"),(11,"feedback"),(14,"category"),(15,"preference"),(16,"shadow"),(17,"nextWorkId")] {
            if let Some(v)=r.get::<_,Option<String>>(i)? {item[key]=v.into();}
        }
        if item["selectedId"].is_string() {
            let zh = item["title"].as_str().is_some_and(|s| s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)));
            item["basis"] = match (zh, r.get::<_,bool>(18)?, execution) {
                (true,true,_)=>"仅根据问题和选项提供建议，由你决定。",
                (false,true,_)=>"Advice from the question and options only. You decide.",
                (true,_,true)=>"对照原任务和验收要求，比较标准选项。",
                (false,_,true)=>"Standard options checked against the task and acceptance criteria.",
                (true,_,_)=>"根据问题和选项比较，不读取对话记录。",
                (false,_,_)=>"Based on the question and options, not the conversation history.",
            }.into();
        }
        Ok(item)
    }).map_err(storage)?.collect::<rusqlite::Result<Vec<_>>>().map_err(storage)?;
    Ok(reviews)
}

// A repeat is another comparable manual decision in the same project, phase
// and topic. Do not count unanswered prompts, ratings or automatic answers.
pub(super) fn summary(db: &Connection) -> Result<Value> {
    let mut q = db.prepare("WITH observations AS (
        SELECT e.project,coalesce(r.category,a.topic) AS topic,h.phase,count(*) AS n,sum(s.agreed) AS agreed
        FROM council_review_shadow s JOIN council_reviews r ON s.review=r.id
        JOIN council_review_enrolled e USING(work) JOIN council_handoffs h USING(work)
        LEFT JOIN council_review_advice a ON a.review=r.id
        WHERE r.state='answered' AND NOT r.automatic AND coalesce(r.category,a.topic) IS NOT NULL
        GROUP BY e.project,coalesce(r.category,a.topic),h.phase
    ), totals AS (
        SELECT project,topic,sum(n) AS compared,sum(agreed) AS agreed,sum(n-1) AS repeated FROM observations
        GROUP BY project,topic
    ), topics AS (
        SELECT project,topic FROM totals UNION SELECT project,category FROM council_review_ask
    ) SELECT t.project,t.topic,coalesce(compared,0),coalesce(agreed,0),coalesce(repeated,0),v.project IS NOT NULL
        FROM topics t LEFT JOIN totals USING(project,topic)
        LEFT JOIN council_review_ask v ON v.project=t.project AND v.category=t.topic
        ORDER BY 5 DESC,3 DESC,t.project,t.topic LIMIT 64").map_err(storage)?;
    let rows = q
        .query_map([], |r| {
            Ok(json!({
                "projectId":r.get::<_,String>(0)?, "category":r.get::<_,String>(1)?,
                "compared":r.get::<_,i64>(2)?, "agreed":r.get::<_,i64>(3)?,
                "repeated":r.get::<_,i64>(4)?, "ask":r.get::<_,bool>(5)?
            }))
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    Ok(Value::Array(rows))
}

pub(super) fn preference(tx: &Transaction<'_>, req: &Value, at: i64) -> Result<()> {
    let id = field(req, "id")?;
    let (project,category):(String,String)=tx.query_row(
        "SELECT e.project,coalesce(r.category,a.topic) FROM council_reviews r
         JOIN council_review_enrolled e USING(work) LEFT JOIN council_review_advice a ON a.review=r.id
         WHERE r.id=? AND coalesce(r.category,a.topic) IN ('length','layout','order','format','prototype')",
        [id],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(storage)?.ok_or(CONFLICT)?;
    match field(req, "action")? {
        "ask" => {
            tx.execute(
                "INSERT OR IGNORE INTO council_review_ask VALUES(?,?)",
                params![project, category],
            )
            .map_err(storage)?;
            // Prevent a delayed finish, dispatch or reset from resurrecting
            // old automatic decisions. Never touch an authorized send.
            tx.execute(
                "UPDATE council_reviews SET state=iif(state='queued','draft','stopped'),updated=?
                WHERE category=? AND state IN ('checking','queued','sending') AND work IN
                (SELECT work FROM council_review_enrolled WHERE project=?)",
                params![at, category, project],
            )
            .map_err(storage)?;
        }
        "reset" => {
            if tx
                .execute(
                    "DELETE FROM council_review_ask WHERE project=? AND category=?",
                    params![project, category],
                )
                .map_err(storage)?
                != 1
            {
                return Err(CONFLICT.into());
            }
        }
        _ => return Err(INVALID.into()),
    }
    Ok(())
}

pub(super) fn asks(db: &Connection, project: &str, category: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM council_review_ask WHERE project=? AND category=?)",
        params![project, category],
        |r| r.get(0),
    )
    .map_err(storage)
}

/// Negative delivery evidence can narrow autonomy, never widen it. Compare
/// only actual continuations with the same owner, phase and exact topic. No
/// attempt to treat a lack of complaints as a successful delivery.
pub(super) fn needs_check(db: &Connection, id: &str, picked: &str) -> Result<bool> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM council_reviews current
        JOIN council_review_enrolled e ON e.work=current.work
        JOIN council_handoffs h ON h.work=e.work
        JOIN council_review_scope p ON p.project=e.project AND p.revision=e.revision AND p.learn
        JOIN council_reviews old ON old.category=current.category AND old.automatic AND old.state='sent' AND old.updated>=?2
        JOIN council_review_enrolled prior ON prior.work=old.work AND prior.project=e.project AND prior.revision=e.revision
        JOIN council_handoffs ph ON ph.work=prior.work AND ph.phase=h.phase
        JOIN council_receipts r ON r.request_id=old.request AND r.operation='answer' AND r.question_id=old.question
        JOIN council_bound_runs b ON b.request=r.request_id AND b.work=r.entry_id AND b.project=e.project AND b.session=prior.session
        JOIN council_entries child ON child.id=b.work AND child.source_id=old.work
        JOIN council_outcomes o ON o.work_id=b.work AND o.build_id=child.build_id AND o.outcome=child.status
        WHERE current.id=?1 AND old.selected=?3 AND child.status IN ('rework','failed'))",
        params![id,now()-30*DAY,picked],|r|r.get(0)).map_err(storage)
}
