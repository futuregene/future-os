//! A human verdict is useful evidence, not a permanent project rule. Capture
//! at most one unconfirmed, non-required note per work. No provider call,
//! model prose, credentials, global policy input or background activation.
use super::*;

fn candidate_id(work: &str) -> String {
    format!("review-{work}")
}

pub(in crate::council) fn capture_verdict(tx: &Transaction<'_>, req: &Value) -> Result<(), String> {
    let work = key(&req["id"])?;
    let id = candidate_id(work);
    let row = tx.query_row(
        "SELECT b.project, o.revision, o.outcome, o.build_id, o.evidence, o.at_ms
         FROM council_bound_runs b JOIN council_outcomes o ON o.work_id=b.work AND o.revision=b.revision
         WHERE b.work=? AND b.project IS NOT NULL AND o.outcome IN ('verified','rework','failed')",
        [work],|r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,i64>(5)?))
    ).optional().map_err(storage)?;
    let Some((project, revision, outcome, build, evidence, at)) = row else {
        return Ok(());
    };
    let prior = tx.query_row("SELECT revision,state FROM council_memory_versions WHERE project_id=? AND item_id=? ORDER BY revision DESC LIMIT 1",
        params![project,id], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional().map_err(storage)?;
    if prior
        .as_ref()
        .is_some_and(|(_, state)| state != "candidate")
    {
        // Explicitly edited or forgotten. Do not overwrite or resurrect it.
        return Ok(());
    }
    let mut note = json!({"projectId":project,"access":"localOnly","required":false,"kind":"experience",
        "text":format!("{build} · {outcome}: {}",evidence.trim()),"source":format!("work:{work}@{revision}"),"topic":"review"});
    if validate(&note).is_err() {
        // An unsafe or oversized correction cannot leave an older suggestion
        // looking current. Do not truncate evidence into a different claim.
        return discard_suggestion(tx, work);
    }
    if let Some((old, _)) = prior {
        note["id"] = id.clone().into();
        note["revision"] = old.into();
    } else {
        let count:i64=tx.query_row("SELECT count(*) FROM council_memory_versions v WHERE v.project_id=? AND v.state='candidate'
            AND NOT EXISTS(SELECT 1 FROM council_memory_versions n WHERE n.project_id=v.project_id AND n.item_id=v.item_id AND n.revision>v.revision)",
            [&project], |r|r.get(0)).map_err(storage)?;
        if count >= 20 {
            return Ok(());
        }
    }
    save(tx, &note, at, Some(&id))?;
    Ok(())
}

pub(in crate::council) fn discard_suggestion(
    tx: &Transaction<'_>,
    work: &str,
) -> Result<(), String> {
    // These suggestions never participate in handoff. Erase only the derived
    // draft versions, not a separate note explicitly saved by the user.
    tx.execute("UPDATE council_memory_versions SET body=NULL,state='revoked' WHERE item_id=? AND state='candidate'",[candidate_id(work)]).map_err(storage)?;
    Ok(())
}
