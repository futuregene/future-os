//! Read models are disposable. No cached content or page cursor can authorize a write.
use super::{field, items, ledger, status, storage, Result, INVALID, STORAGE};
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE INDEX IF NOT EXISTS council_project_history ON council_entries(project_id, updated_at_ms DESC);
        CREATE INDEX IF NOT EXISTS council_work_runs ON council_entries(run_id) WHERE kind='work';
        CREATE INDEX IF NOT EXISTS council_open_writes ON council_entries(status) WHERE status IN ('pending','unknown');
        CREATE INDEX IF NOT EXISTS council_starred ON council_entries(updated_at_ms DESC) WHERE pinned=1 AND folded=0;
        CREATE INDEX IF NOT EXISTS council_delivery_counts ON council_entries(project_id,status) WHERE kind='work' AND status IN ('delivered','verified');
        CREATE INDEX IF NOT EXISTS council_unseen_outputs ON council_entries(updated_at_ms DESC) WHERE status IN ('delivered','verified') AND seen=0 AND folded=0;
        CREATE INDEX IF NOT EXISTS council_read_outputs ON council_entries(updated_at_ms DESC) WHERE status IN ('delivered','verified') AND seen=1 AND folded=0;
        CREATE INDEX IF NOT EXISTS council_reply_excerpts ON council_entries(updated_at_ms DESC) WHERE kind='result' AND status='saved' AND folded=0;
        CREATE INDEX IF NOT EXISTS council_work_summary ON council_entries(project_id, status) WHERE kind='work' AND source_id IS NULL;").map_err(storage)
}

pub(super) fn page(input: &Value) -> Result<usize> {
    match input.get("historyPage") {
        None => Ok(0),
        Some(n) => n
            .as_u64()
            .filter(|n| *n <= 1_000_000)
            .map(|n| n as usize)
            .ok_or_else(|| INVALID.into()),
    }
}

pub(super) fn project(
    db: &Connection,
    focus: &str,
    page: usize,
    sessions: &[Value],
) -> Result<Value> {
    let mut view = ledger::membership(db)?;
    let (entries, more) = ledger::window(db, focus, page, sessions)?;
    view["entries"] = Value::Array(entries);
    view["receipts"] = Value::Array(ledger::recent_receipts(db)?);
    view["historyPage"] = page.into();
    view["moreHistory"] = more.into();
    Ok(view)
}

/// Derive a live portrait from user-authored labels and traceable work. Never
/// write an inferred description into a project's durable brief or memory.
pub(super) fn portraits(db: &Connection, view: &mut Value) -> Result<()> {
    let mut counts=db.prepare_cached("SELECT (SELECT count(*) FROM council_entries WHERE project_id=?1 AND kind='work' AND source_id IS NULL),
            (SELECT count(*) FROM council_entries WHERE project_id=?1 AND kind='work' AND status IN ('delivered','verified')),
            (SELECT coalesce(max(updated_at_ms),0) FROM council_entries WHERE project_id=?1 AND folded=0)").map_err(storage)?;
    let mut recent=db.prepare_cached("SELECT id,title FROM council_entries WHERE project_id=? AND kind IN ('work','idea') AND source_id IS NULL AND folded=0 ORDER BY updated_at_ms DESC,rowid DESC LIMIT 3").map_err(storage)?;
    for p in view["projects"].as_array_mut().ok_or(STORAGE)? {
        let id = field(p, "id")?;
        let (work, delivered, latest) = counts
            .query_row([id], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(storage)?;
        let activity = recent
            .query_map([id], |r| {
                Ok(json!({"id":r.get::<_,String>(0)?,"title":r.get::<_,String>(1)?}))
            })
            .map_err(storage)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?;
        p["lastActivityMs"] = latest.into();
        let mut directions: Vec<_> = items(p, "workstreams")?
            .iter()
            .filter_map(|s| {
                let members = s["sessionIds"].as_array()?;
                (!members.is_empty())
                    .then_some((std::cmp::Reverse(members.len()), s["name"].as_str()?))
            })
            .collect();
        directions.sort_unstable();
        let focus: Vec<_> = directions
            .into_iter()
            .take(3)
            .map(|(_, label)| label)
            .collect();
        p["portrait"] =
            json!({"focus":focus,"recent":activity,"workCount":work,"delivered":delivered});
    }
    Ok(())
}

/// The validator is over the *current authorized response*, including device
/// scope, page, Agent revisions, question IDs, receipts and remote page epoch.
/// Never accept a caller-provided hash in lieu of doing the visibility checks.
pub(super) fn conditional(mut view: Value, scope: &str, previous: Option<&str>) -> Result<Value> {
    // Hash sections independently so a new receipt doesn't require shipping
    // every title, loaded project and work body again. No server-side body cache.
    const SECTIONS: [&str; 3] = ["sessions", "projects", "entries"];
    let mut tags = Vec::with_capacity(4);
    for key in ["", "sessions", "projects", "entries"] {
        let mut digest = Sha256::new();
        let body = if key.is_empty() { &view } else { &view[key] };
        serde_json::to_writer(&mut digest, &(scope, key, &view["historyPage"], body))
            .map_err(|_| STORAGE)?;
        tags.push(format!("{:x}", digest.finalize()));
    }
    let tag = tags.join(".");
    if previous == Some(&tag) {
        view = status(scope, true);
        view["unchanged"] = true.into();
    } else if let Some(base) = previous {
        let parts: Vec<_> = base.split('.').take(5).collect();
        if parts.len() == 4
            && parts
                .iter()
                .all(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            let mut retained = Vec::new();
            for (idx, field) in SECTIONS.iter().enumerate() {
                if parts[idx + 1] == tags[idx + 1]
                    && view[*field].as_array().is_some_and(|a| !a.is_empty())
                {
                    view[*field] = json!([]);
                    retained.push(*field);
                }
            }
            if !retained.is_empty() {
                view["retained"] = json!(retained);
            }
        }
    }
    view["snapshotTag"] = tag.into();
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    #[test]
    fn changing_page_or_account_cannot_rehydrate_a_cached_body() {
        assert_eq!(page(&json!({})).unwrap(), 0);
        assert_eq!(page(&json!({"historyPage":2})).unwrap(), 2);
        for bad in [json!(-1), json!(1_000_001), json!(1.5), Value::Null] {
            assert_eq!(page(&json!({"historyPage":bad})).unwrap_err(), INVALID);
        }
        let mut view = status("home", true);
        view["entries"] = json!([{"text":"sensitive"}]);
        let first = conditional(view.clone(), "home", None).unwrap();
        let tag = first["snapshotTag"].as_str();
        let same = conditional(view.clone(), "home", tag).unwrap();
        assert_eq!(same["unchanged"], true);
        assert!(!same.to_string().contains("sensitive"));
        let mut changed = view.clone();
        changed["sessions"] = json!([{"id":"new"}]);
        let delta = conditional(changed.clone(), "home", tag).unwrap();
        assert_eq!(delta["retained"], json!(["entries"]));
        assert_eq!(delta["entries"], json!([]));
        assert_eq!(delta["sessions"], changed["sessions"]);
        assert_eq!(
            conditional(changed, "other", tag).unwrap()["entries"],
            view["entries"]
        );
        assert_eq!(
            conditional(view.clone(), "home", Some("invalid")).unwrap()["entries"],
            view["entries"]
        );
        for key in [
            "scopeId",
            "historyPage",
            "_councilPageEpoch",
            "entries",
            "briefKeys",
        ] {
            let mut updated = view.clone();
            updated[key] = "different".into();
            assert_ne!(
                conditional(updated, "home", tag).unwrap()["snapshotTag"],
                first["snapshotTag"]
            );
        }
    }
    #[test]
    fn scaled_history_reads_a_bounded_slice_and_omits_unchanged_bodies() {
        let mut db = super::super::open(Path::new(":memory:")).unwrap();
        db.execute_batch("UPDATE council_settings SET enabled=1;INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES ('p','P','','','',0);").unwrap();
        let mut start = 0;
        for end in [1000, 10000, 100000] {
            db.execute("WITH RECURSIVE ids(n) AS (VALUES(?1) UNION ALL SELECT n+1 FROM ids WHERE n<?2) INSERT INTO council_entries(id,kind,project_id,body,title,updated_at_ms) SELECT 'id'||n,'idea','p',printf('%0256d',n),'Idea '||n,n FROM ids",rusqlite::params![start+1,end]).unwrap();
            let mut times = Vec::new();
            let (mut full, mut fresh) = (0, 0);
            for _ in 0..20 {
                let before = std::time::Instant::now();
                let view =
                    super::super::history_view(&mut db, "home", false, "", vec![], &[], (0, None))
                        .unwrap();
                let result = conditional(view.clone(), "home", None).unwrap();
                times.push(before.elapsed().as_micros());
                assert_eq!(result["entries"].as_array().unwrap().len(), 40);
                assert_eq!(result["entries"][0]["updatedAtMs"], end);
                assert_eq!(result["projects"][0]["lastActivityMs"], end);
                let same = conditional(view, "home", result["snapshotTag"].as_str()).unwrap();
                full = result.to_string().len();
                fresh = same.to_string().len();
                assert!(same["unchanged"] == true && same["entries"] == json!([]));
            }
            times.sort_unstable();
            eprintln!(
                "Reader only: {end} ideas, p95={} us, page={full} bytes, unchanged={fresh} bytes",
                times[18]
            );
            start = end;
        }
    }

    #[test]
    fn old_waiting_context_and_uncertain_writes_survive_history_paging() {
        let db = super::super::open(Path::new(":memory:")).unwrap();
        db.execute_batch("INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES ('p','P','','','',0),('other','X','','','',0);
          INSERT INTO council_receipts(request_id,operation,status,run_id,session_id) VALUES ('w','submit','accepted','r','s'),('u','submit','unknown',NULL,'other');
          INSERT INTO council_entries(id,kind,session_id,run_id,project_id,request_id,acceptance,body,title,updated_at_ms,status) VALUES ('work','work','s','r','p','w','accept','task','Task',1,'accepted'), ('unknown','work','other',NULL,'other','u','check','wait','Wait',2,'unknown');
          WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<100) INSERT INTO council_entries(id,kind,project_id,body,title,updated_at_ms) SELECT 'note'||n,'idea','p','body','Note '||n,10+n FROM ids;").unwrap();
        let sessions = [json!({"status":"waiting","runId":"r"})];
        let mut first = project(&db, "", 0, &sessions).unwrap();
        super::super::workstreams::enrich(&db, &mut first).unwrap();
        portraits(&db, &mut first).unwrap();
        let p = &first["projects"][1]["portrait"];
        assert_eq!(p["workCount"], 1);
        assert_eq!(p["recent"][0]["title"], "Note 100");
        assert_eq!(first["moreHistory"], true);
        assert_eq!(first["entries"].as_array().unwrap().len(), 42);
        let mut ids = std::collections::HashSet::new();
        for n in 0..3 {
            let next = project(&db, "p", n, &sessions).unwrap();
            assert_eq!(next["moreHistory"], n < 2);
            let rows = items(&next, "entries").unwrap();
            assert!(rows.iter().any(|r| r["id"] == "unknown"));
            assert_eq!(rows.iter().filter(|r| r["id"] == "work").count(), 1);
            for idea in rows.iter().filter(|r| r["kind"] == "idea") {
                assert!(ids.insert(idea["id"].clone()));
            }
        }
        assert_eq!(ids.len(), 100);
    }
}

#[cfg(test)]
mod paging_tests {
    use super::*;
    #[test]
    fn old_continuation_delivery_counts_once_and_recent_excerpt_keeps_source() {
        let db = super::super::open(std::path::Path::new(":memory:")).unwrap();
        db.execute_batch("INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES('p','P','','','',0);
         INSERT INTO council_memberships VALUES('s','p');INSERT INTO council_workstreams VALUES('d','p','Print','print',0),('z','p','Empty','empty',1);INSERT INTO council_workstream_links VALUES('s','d');
         INSERT INTO council_receipts(request_id,operation,status,session_id,run_id) VALUES('one','submit','accepted','s','a'),('two','answer','accepted','s','b');
         INSERT INTO council_entries(id,project_id,kind,request_id,source_id,status,title,body,acceptance,updated_at_ms,build_id,evidence) VALUES('parent','p','work','one',NULL,'accepted','Task','work','proof',1,NULL,NULL),('child','p','work','two','parent','verified','Done','answer','proof',2,'build','verified');
         WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<60) INSERT INTO council_entries(id,kind,project_id,body,title,updated_at_ms) SELECT 'note'||n,'idea','p','body','Note '||n,10+n FROM ids;
         INSERT INTO council_entries(id,kind,project_id,body,title,source_id,updated_at_ms) VALUES('result','result','p','report','Report','parent',90);").unwrap();
        let mut view = project(&db, "p", 0, &[]).unwrap();
        super::super::workstreams::enrich(&db, &mut view).unwrap();
        portraits(&db, &mut view).unwrap();
        let p = &view["projects"][0]["portrait"];
        assert_eq!(p["focus"], json!(["Print"]));
        assert_eq!(p["delivered"], 1);
        assert_eq!(p["workCount"], 1);
        for id in ["child", "parent", "result"] {
            assert_eq!(
                items(&view, "entries")
                    .unwrap()
                    .iter()
                    .filter(|r| r["id"] == id)
                    .count(),
                1
            );
        }
        db.execute_batch("DROP TABLE council_entries").unwrap();
        for scope in ["", "p"] {
            assert_eq!(ledger::window(&db, scope, 0, &[]).unwrap_err(), STORAGE);
        }
    }
}

#[cfg(test)]
mod outcome_tests {
    use super::*;
    #[test]
    fn a_busy_history_does_not_bury_recent_read_deliveries_or_their_reply_context() {
        let db = super::super::open(std::path::Path::new(":memory:")).unwrap();
        db.execute_batch("INSERT INTO council_projects(id,name,description,goal,brief,paused) VALUES('p','Spring','','','',0),('q','Other','','','',0);
        INSERT INTO council_receipts(request_id,operation,status,session_id,run_id) VALUES('one','submit','accepted','s','r'),('two','submit','accepted','s','r2'),('three','submit','accepted','other','r3');
        INSERT INTO council_entries(id,project_id,kind,request_id,status,title,body,acceptance,updated_at_ms,build_id,evidence,seen,session_id,run_id) VALUES
        ('read','p','work','one','verified','Proof','body','criteria',1,'v1','actual check',1,'s','r'),
        ('source','p','work','two','accepted','Task','body','criteria',2,NULL,NULL,0,'s','r2'),
        ('other','q','work','three','delivered','Report','body','criteria',3,'v2','other evidence',1,'other','r3');
        INSERT INTO council_entries(id,project_id,kind,source_id,status,title,body,updated_at_ms,session_id,run_id) VALUES('note','p','result','source','saved','Summary','summary',4,'s','r2');
        WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<80) INSERT INTO council_entries(id,kind,project_id,title,body,updated_at_ms) SELECT 'i'||n,'idea','p','Idea','Text',n+10 FROM ids;").unwrap();
        for scope in ["", "p"] {
            let (rows, more) = ledger::window(&db, scope, 0, &[]).unwrap();
            assert!(more);
            for id in ["read", "source", "note"] {
                assert_eq!(rows.iter().filter(|e| e["id"] == id).count(), 1, "{id}");
            }
            assert_eq!(rows.iter().any(|e| e["id"] == "other"), scope.is_empty());
            assert_eq!(rows.iter().filter(|e| e["kind"] == "idea").count(), 40);
        }
        db.execute(
            "UPDATE council_entries SET folded=1 WHERE id IN ('read','note')",
            [],
        )
        .unwrap();
        assert_eq!(ledger::window(&db, "p", 0, &[]).unwrap().0.len(), 40);
    }
}
