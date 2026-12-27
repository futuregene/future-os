//! A bounded review pass reuses the badge's fresh Agent readings. A model
//! response is a proposal, not authority. Submission still goes through the
//! ordinary answer arbiter and a final, independent pre-send check.
use super::*;
use uuid::Uuid;

const GRACE: i64 = 60_000;
const EXPIRE: i64 = 15 * 60_000;
const CHECK_TIMEOUT: i64 = 120_000;

struct Assessment {
    ticket: String,
    model: String,
    preferences: Value,
    question: Value,
    work: Option<(String, String)>,
}

enum Action {
    Assess(Assessment),
    Send(Value, Reply),
}

type Card = (Value, Option<&'static str>);

struct Eligible {
    work: String,
    project: String,
    model: String,
    learn: bool,
    automatic: bool,
    execute: bool,
}
fn eligible(tx: &Connection, session: &str, question: &str, run: &str) -> Result<Option<Eligible>> {
    tx.query_row("SELECT e.work,e.project,p.model,p.learn,
        p.mode='auto' AND e.delegated AND coalesce(a.participation,j.participation)='delegate',p.execution
        FROM council_review_enrolled e JOIN council_review_scope p ON e.revision=p.revision AND e.project=p.project
        JOIN council_bound_runs b ON b.work=e.work AND b.project=e.project AND b.session=e.session
        JOIN council_handoffs h ON h.work=b.work JOIN council_projects j ON j.id=b.project
        LEFT JOIN council_attention_phases a ON a.project_id=b.project AND a.phase=h.phase
        WHERE b.status='accepted' AND e.session=?1 AND b.run=?2
          AND p.execution=EXISTS(SELECT 1 FROM council_review_grants WHERE work=e.work)
          AND coalesce(a.participation,j.participation) NOT IN ('lead','explore')
          AND NOT EXISTS(SELECT 1 FROM council_attention_snoozes WHERE session_id=?1 AND question_id=?3)
          AND NOT EXISTS(SELECT 1 FROM council_receipts WHERE session_id=?1 AND (question_id=?3 OR status IN ('pending','unknown')))",
        params![session,run,question],|r|Ok(Eligible {
            work:r.get(0)?,project:r.get(1)?,model:r.get(2)?,learn:r.get(3)?,automatic:r.get(4)?,execute:r.get(5)?,
        })).optional().map_err(storage)
}

// Each ticket names one exact answer target. Keep title, model and a short
// explanation for the activity list, never full prompts or conversation text.
fn next(tx: &Transaction<'_>, scope: &str, cards: Vec<Card>, at: i64) -> Result<Option<Action>> {
    require_enabled(tx)?;
    let active:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM council_review_policy p JOIN council_login l ON l.id=p.id WHERE l.scope=? AND p.mode<>'off')",[scope],|r|r.get(0)).map_err(storage)?;
    if !active {
        return Ok(None);
    }
    tx.execute("UPDATE council_reviews SET state='stopped' WHERE (state IN ('checking','sending') AND updated<?1) OR (state='queued' AND (updated<?2 OR updated>?3))",params![at-CHECK_TIMEOUT,at-EXPIRE,at]).map_err(storage)?;
    tx.execute("DELETE FROM council_review_enrolled WHERE work IN (SELECT work FROM council_handoffs WHERE created_ms<?)",[at-90*DAY]).map_err(storage)?;
    let mut candidate = None;
    for (item, template) in cards {
        let q = &item["question"];
        if q["mode"] != "single" {
            continue;
        }
        let sid = field(&item, "id")?;
        let key = field(q, "id")?;
        let run = field(&item, "runId")?;
        let Some(Eligible {
            work,
            project,
            model,
            learn,
            automatic,
            execute,
        }) = eligible(tx, sid, key, run)?
        else {
            continue;
        };
        let mut check = json!({"op":"answer","sessionId":sid,"questionId":key});
        if binding::check(tx, &check).is_err() {
            continue;
        }
        let category = template.filter(|s| {
            boundary::category(q) == Some(*s) && (execute || matches!(*s, "length" | "layout"))
        });
        // Unsupported execution cards must not reserve a paid slot or
        // fall back to an ordinary review with a weaker policy.
        if execute && (!automatic || category.is_none()) {
            continue;
        }
        let prior=tx.query_row("SELECT id,question,state,updated,selected,category FROM council_reviews WHERE work=?",[&work],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,Option<String>>(4)?,r.get::<_,Option<String>>(5)?))).optional().map_err(storage)?;
        if let Some((id, old, state, updated, selected, kind)) = prior {
            if state == "queued"
                && updated <= at - GRACE
                && automatic
                && old == key
                && category.is_some()
                && kind.as_deref() == category
            {
                let request = Uuid::new_v4().to_string();
                check["requestId"] = request.clone().into();
                check["nowMs"] = at.into();
                check["selectedIds"] = json!([selected]);
                let reply = if execute {
                    Reply::Execute
                } else {
                    Reply::Display
                };
                check["text"] = if execute {
                    if q["title"].as_str().is_some_and(|t|t.is_ascii()) {
                        "Council resolved this choice. Continue the original assignment now, using only its existing permissions. Deliver and verify the result against the original requirements. No new authority is granted."
                    }else{
                        "军机处已代批该选项。请直接继续原委托，在原有授权范围内完成工作并按原要求验证、交付。此批复不授予任何新权限。"
                    }
                } else if q["title"].as_str().is_some_and(|s| s.starts_with("报告")) {
                    "军机处代选，仅用于本次报告的展示方式，不授权执行任何操作。"
                } else {
                    "Council selected a display preference only. No action is authorized."
                }
                .into();
                tx.execute(
                    "UPDATE council_reviews SET state='sending',request=?,updated=? WHERE id=?",
                    params![request, at, id],
                )
                .map_err(storage)?;
                return Ok(Some(Action::Send(check, reply)));
            }
            continue;
        }
        if candidate.is_none() {
            let preferences = if let Some(kind) = category.filter(|_| learn) {
                habits::counts(tx, &project, kind, at)?
            } else {
                json!({})
            };
            let title = q["title"]
                .as_str()
                .map(gateway::history::clean_label)
                .unwrap_or_default();
            let contract = if execute {
                let (task, accept): (String, String) = tx
                    .query_row(
                        "SELECT body,acceptance FROM council_entries WHERE id=?",
                        [&work],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .map_err(storage)?;
                if !critic::can_assess_execution(&model, q, &preferences, &task, &accept) {
                    continue;
                }
                Some((task, accept))
            } else {
                None
            };
            candidate = Some((
                work,
                category,
                title,
                Assessment {
                    ticket: Uuid::new_v4().to_string(),
                    model,
                    preferences,
                    question: q.clone(),
                    work: contract,
                },
            ));
        }
    }
    let Some((work, category, title, job)) = candidate else {
        return Ok(None);
    };
    let reserved = tx
        .execute(
            "UPDATE council_review_policy SET day=?1,spent=iif(day=?1,spent,0)+1
        WHERE day<?1 OR (day=?1 AND spent<daily_limit)",
            [at / DAY],
        )
        .map_err(storage)?;
    if reserved != 1 {
        return Ok(None);
    }
    tx.execute("INSERT INTO council_reviews(id,work,question,title,model,state,updated,category) VALUES(?,?,?,?,?,'checking',?,?)",params![job.ticket,work,field(&job.question,"id")?,title,job.model,at,category]).map_err(storage)?;
    Ok(Some(Action::Assess(job)))
}

pub(super) fn valid(db: &Connection, id: &str, state: &str, scope: &str) -> Result<bool> {
    let (session,question,run)=db.query_row("SELECT b.session,r.question,b.run FROM council_reviews r JOIN council_bound_runs b USING(work)
        JOIN council_login l ON l.scope=? WHERE r.id=? AND r.state=?",params![scope,id,state],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional().map_err(storage)?.ok_or(STALE)?;
    binding::check(
        db,
        &json!({"op":"answer","sessionId":session,"questionId":question}),
    )?;
    Ok(eligible(db, &session, &question, &run)?
        .ok_or(STALE)?
        .automatic)
}

// History may veto the model, never authorize it. A split vote has no
// unambiguous majority. Use the current counts again after the grace period.
fn consistent(db: &Connection, id: &str, selected: &str) -> Result<bool> {
    let row=db.query_row("SELECT e.project,r.category FROM council_reviews r JOIN council_review_enrolled e USING(work)
        JOIN council_review_scope p ON p.project=e.project AND p.revision=e.revision AND p.learn
        WHERE r.id=? AND r.category IS NOT NULL",[id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional().map_err(storage)?;
    let Some((project, category)) = row else {
        return Ok(true);
    };
    let label = boundary::preference(&category, selected).ok_or(INVALID)?;
    let counts = habits::counts(db, &project, &category, now())?;
    let support = counts[label].as_u64().unwrap_or_default();
    Ok(counts.as_object().is_some_and(|values| {
        values
            .iter()
            .all(|(name, v)| name == label || v.as_u64().is_some_and(|n| n < support))
    }))
}

fn finish(
    tx: &Transaction<'_>,
    scope: &str,
    job: &Assessment,
    response: Result<Option<critic::Verdict>>,
    at: i64,
) -> Result<()> {
    let Ok(auto) = valid(tx, &job.ticket, "checking", scope) else {
        tx.execute(
            "UPDATE council_reviews SET state='stopped' WHERE id=? AND state='checking'",
            [&job.ticket],
        )
        .map_err(storage)?;
        return Ok(());
    };
    let verdict = match response {
        Ok(Some(v)) => v,
        other => {
            let status = if other.is_err() { "failed" } else { "manual" };
            tx.execute(
                "UPDATE council_reviews SET state=?,updated=? WHERE id=?",
                params![status, at, job.ticket],
            )
            .map_err(storage)?;
            return Ok(());
        }
    };
    let label = items(&job.question, "options")?
        .iter()
        .find(|o| o["id"] == verdict.selected_id)
        .and_then(|o| o["label"].as_str())
        .ok_or(INVALID)?;
    tx.execute(
        "UPDATE council_reviews SET updated=?1, selected=?2,label=?3,reason=?4,
          state=CASE WHEN ?5 AND category IS NOT NULL THEN 'queued' ELSE 'draft' END WHERE id=?6",
        params![
            at,
            verdict.selected_id,
            label,
            verdict.reason,
            auto && verdict.automatic && consistent(tx, &job.ticket, &verdict.selected_id)?,
            job.ticket
        ],
    )
    .map_err(storage)?;
    Ok(())
}

// Runs in dispatch's final pre-send transaction, after the fresh Agent read
// and before atomic Agent admission. Only an internal marker reaches here.
pub(in crate::council) fn authorize(
    tx: &Transaction<'_>,
    req: &Value,
    run: &str,
    kind: Option<&str>,
    reply: Reply,
    environment: Option<&str>,
) -> Result<()> {
    let category = kind.ok_or(STALE)?;
    let picked = req["selectedIds"][0].as_str().ok_or(INVALID)?;
    let request = field(req, "requestId")?;
    let proof = match reply {
        Reply::Execute => Some(environment.ok_or(STALE)?),
        Reply::Display => None,
    };
    let matched=tx.execute("UPDATE council_reviews AS r SET state='unknown',automatic=1 WHERE r.state='sending' AND r.request=?1
        AND r.question=?2 AND r.category=?3 AND r.selected=?4 AND r.updated BETWEEN ?7-60000 AND ?7
        AND ((?8 IS NULL AND r.category IN ('length','layout') AND NOT EXISTS(SELECT 1 FROM council_review_grants WHERE work=r.work))
         OR (?8 IS NOT NULL AND EXISTS(SELECT 1 FROM council_review_grants g JOIN council_review_enrolled e USING(work)
              JOIN council_review_execute x ON x.revision=e.revision JOIN council_entries w ON w.id=g.work
              JOIN council_turn_limits t ON t.request=w.request_id AND t.read_only=0
              WHERE g.work=r.work AND g.environment=?8 AND length(trim(w.acceptance))>0)))
        AND EXISTS(SELECT 1 FROM council_review_enrolled e JOIN council_review_scope p
              ON p.project=e.project AND p.revision=e.revision
            JOIN council_bound_runs b ON b.work=e.work AND b.project=e.project AND b.session=e.session
            JOIN council_projects j ON j.id=b.project JOIN council_handoffs h ON h.work=b.work
            LEFT JOIN council_attention_phases a ON a.project_id=b.project AND a.phase=h.phase
            WHERE e.work=r.work AND e.session=?5 AND b.run=?6 AND b.status='accepted'
            AND e.delegated AND p.mode='auto' AND p.execution=(?8 IS NOT NULL)
            AND coalesce(a.participation,j.participation)='delegate'
            AND NOT EXISTS(SELECT 1 FROM council_attention_snoozes WHERE session_id=?5 AND question_id=?2))",
        params![request,field(req,"questionId")?,category,picked,field(req,"sessionId")?,run,now(),proof]).map_err(storage)?;
    if matched != 1 {
        return Err(STALE.into());
    }
    let ticket: String = tx
        .query_row(
            "SELECT id FROM council_reviews WHERE request=?",
            [request],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if !consistent(tx, &ticket, picked)? {
        return Err(STALE.into());
    }
    Ok(())
}

pub(in crate::council) fn tick(
    who: &Account,
    cards: Vec<Card>,
) -> futures::future::BoxFuture<'_, Result<()>> {
    Box::pin(run(who, cards))
}
async fn run(who: &Account, cards: Vec<Card>) -> Result<()> {
    let scope = who.scope.clone();
    let action = discovery::database(who, move |db| {
        mutate(db, |tx| next(tx, &scope, cards, now()))
    })
    .await?;
    match action {
        None => Ok(()),
        Some(Action::Assess(job)) => {
            let response = match gateway::review_model(&job.model).await {
                Ok(()) => {
                    if let Some((task, accept)) = &job.work {
                        critic::assess_execution(
                            who,
                            &job.ticket,
                            &job.model,
                            &job.question,
                            &job.preferences,
                            task,
                            accept,
                        )
                        .await
                    } else {
                        critic::assess(
                            who,
                            &job.ticket,
                            &job.model,
                            &job.question,
                            &job.preferences,
                        )
                        .await
                    }
                }
                Err(e) => Err(e),
            };
            let scope = who.scope.clone();
            discovery::database(who, move |db| {
                mutate(db, |tx| finish(tx, &scope, &job, response, now()))
            })
            .await
        }
        Some(Action::Send(request, reply)) => {
            let key = field(&request, "requestId")?.to_owned();
            let outcome = Box::pin(dispatch::automatic(who, request, reply)).await;
            // If the check before transmission failed, do not retry or claim
            // that the model's choice was accepted by the original session.
            discovery::database(who,move |db|{
                db.execute("UPDATE council_reviews SET state='stopped' WHERE request=? AND state='sending'",[key]).map_err(storage)?;
                Ok(())
            }).await?;
            outcome.map(|_| ())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_assessment_cannot_publish_after_the_reader_stops_or_context_changes() {
        let mut db = open(Path::new(":memory:")).unwrap();
        db.execute_batch("UPDATE council_settings SET enabled=1;
          INSERT INTO council_login VALUES(1,'scope',zeroblob(32));
          INSERT INTO council_projects VALUES('p',1,'P','','','','delegate',0);
          INSERT INTO council_memberships VALUES('s','p');
          INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id) VALUES('k','submit','accepted','s','r','w');
          INSERT INTO council_entries(id,project_id,request_id,session_id,run_id,kind,status,title,body,updated_at_ms,acceptance) VALUES('w','p','k','s','r','work','accepted','t','',1,'');
          INSERT INTO council_handoffs VALUES('w','plan',1);
          UPDATE council_review_policy SET project='p',mode='draft';
          INSERT INTO council_review_enrolled VALUES('w','p','s',1,0);
          INSERT INTO council_reviews(id,work,question,title,model,state,updated) VALUES('t','w','invalid','title','future/test','checking',1);").unwrap();
        let job = Assessment {
            ticket: "t".into(),
            model: "future/test".into(),
            preferences: json!({}),
            question: json!({}),
            work: None,
        };
        assert!(valid(&db, "t", "checking", "scope").is_err());
        mutate(&mut db, |tx| finish(tx, "scope", &job, Ok(None), now())).unwrap();
        assert_eq!(
            snapshot(&db, now()).unwrap()["briefReviews"][0]["status"],
            "stopped"
        );
        db.execute_batch("UPDATE council_reviews SET state='sent',category=NULL,selected=NULL")
            .unwrap();
        mutate(&mut db, |tx| {
            feedback(tx, &json!({"id":"t","feedback":"good"}), now())
        })
        .unwrap();
        assert_eq!(snapshot(&db, now()).unwrap()["reviewPolicy"]["examples"], 0);
        assert_eq!(
            mutate(&mut db, |tx| apply(
                tx,
                &json!({"op":"stopReview","id":"t","nowMs":1})
            ))
            .unwrap_err(),
            CONFLICT
        );
    }
}
