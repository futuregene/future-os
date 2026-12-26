//! Shared read model for all native brief readers. The Agent supplies the
//! question, never its project, authority, workflow stage or user preference.
use super::{field, storage, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

/// Project within the same snapshot as membership and attention. An unrelated
/// run in the same conversation cannot contribute a stage to the current card.
pub(super) fn enrich(db: &Connection, sessions: &mut [Value]) -> Result<()> {
    let mut query=db.prepare_cached(
        "SELECT coalesce(p.phase_mode,project.participation), b.phase
         FROM council_memberships m JOIN council_projects project ON project.id=m.project_id
         LEFT JOIN (SELECT r.session_id, r.run_id, e.project_id, h.phase FROM council_receipts r
                    JOIN council_entries e ON e.request_id=r.request_id AND e.run_id=r.run_id AND e.session_id=r.session_id
                    JOIN council_handoffs h ON h.work=e.id WHERE r.status='accepted' AND e.kind='work') b
              ON b.session_id=m.session_id AND b.run_id=?2 AND b.project_id=project.id
         LEFT JOIN (SELECT project_id,phase,participation AS phase_mode FROM council_attention_phases) p
              ON p.project_id=project.id AND p.phase=b.phase
         WHERE m.session_id=?1"
    ).map_err(storage)?;
    for item in sessions {
        if item["status"] != "waiting" || !item["question"].is_object() {
            continue;
        }
        let row = query
            .query_row(params![field(item, "id")?, item["runId"].as_str()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .optional()
            .map_err(storage)?;
        let (mode, phase) = row.unwrap_or_default();
        let question = &mut item["question"];
        question["kind"] = if mode == "explore" {
            "invitation"
        } else {
            "decision"
        }
        .into();
        if let Some(phase) = phase {
            question["phase"] = phase.into();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn stage_comes_only_from_the_matching_assignment() {
        let db = super::super::open(Path::new(":memory:")).unwrap();
        db.execute_batch("INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES ('p','spring','','','',0);
          INSERT INTO council_memberships VALUES ('s','p');
          INSERT INTO council_attention_phases VALUES('p','plan','explore',1);
          INSERT INTO council_receipts(request_id,operation,status,session_id,run_id,entry_id) VALUES('id','submit','accepted','s','r','w');
          INSERT INTO council_entries(id,request_id,session_id,project_id,kind,status,title,body,run_id,updated_at_ms,acceptance)
             VALUES('w','id','s','p','work','accepted','cover','brief','r',1,'review');
          INSERT INTO council_handoffs VALUES('w','plan',1);").unwrap();
        let mut rows = [
            json!({"id":"s","runId":"r","status":"waiting","question":{}}),
            json!({"id":"s","runId":"other","status":"waiting","question":{}}),
            json!({"id":"unassigned","status":"waiting","question":{}}),
            json!({"id":"s","status":"approval"}),
            json!({"id":"s","status":"waiting"}),
        ];
        enrich(&db, &mut rows).unwrap();
        assert_eq!(
            rows[0]["question"],
            json!({"kind":"invitation","phase":"plan"})
        );
        for row in &rows[1..3] {
            assert_eq!(row["question"], json!({"kind":"decision"}));
        }
        for row in &rows[3..] {
            assert!(row.get("question").is_none());
        }
    }
}
