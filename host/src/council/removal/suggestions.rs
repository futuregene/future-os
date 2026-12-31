//! A discovery subject can span many transport pages. Its member list, not
//! client-supplied session IDs or a cached page, determines the rejection.
use super::*;

const STALE: &str = "COUNCIL_STALE";

pub(super) fn dismiss(
    tx: &Transaction<'_>,
    generation: &str,
    subjects: &HashSet<String>,
) -> Result<()> {
    let ready: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM council_discovery WHERE state='ready' AND generation=?)",
            [generation],
            |r| r.get(0),
        )
        .map_err(storage)?;
    // A missing subject rejects the transaction, including any earlier matches.
    if !ready || prune(tx, subjects, &HashSet::new())? != subjects.len() {
        return Err(STALE.into());
    }
    Ok(())
}

pub(super) fn unlink(
    tx: &Transaction<'_>,
    pid: &str,
    name: Option<&str>,
    members: &HashSet<&str>,
) -> Result<()> {
    // Record IDs before removing their only authoritative links. Include
    // unclaimed filing hints for this destination before FK/trigger cleanup.
    tx.execute(
        "INSERT OR IGNORE INTO council_ignored_suggestions(session)
         SELECT session_id FROM council_memberships WHERE project_id=?1
         UNION ALL SELECT session FROM council_filing_suggestions f WHERE project=?1
            AND NOT EXISTS(SELECT 1 FROM council_memberships WHERE session_id=f.session)",
        [pid],
    )
    .map_err(storage)?;
    let target = discovery::matching::target(tx)?;
    let subject = name.filter(|_| target.as_deref().is_none_or(|t| t == pid));
    // Never convert a running scan to ready. Publication rechecks ignored
    // IDs, and matching's project-delete trigger cancels a deleted target.
    let ready: bool = tx
        .query_row("SELECT state='ready' FROM council_discovery", [], |r| {
            r.get(0)
        })
        .map_err(storage)?;
    if ready {
        let subjects = subject
            .into_iter()
            .map(|s| s.trim().to_lowercase())
            .collect();
        prune(tx, &subjects, members)?;
    }
    Ok(())
}

fn prune(
    tx: &Transaction<'_>,
    subjects: &HashSet<String>,
    unlinked: &HashSet<&str>,
) -> Result<usize> {
    let mut select = tx
        .prepare("SELECT position,name,members FROM council_suggestions ORDER BY position")
        .map_err(storage)?;
    let rows = select
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    let mut ignore = tx
        .prepare(
            "INSERT OR IGNORE INTO council_ignored_suggestions(session)
         SELECT ?1 WHERE NOT EXISTS(SELECT 1 FROM council_memberships WHERE session_id=?1)",
        )
        .map_err(storage)?;
    let mut matched = HashSet::new();
    let mut changed = false;
    let mut count = 0i64;
    for (pos, name, raw) in rows {
        let mut members: Vec<(String, String)> = serde_json::from_str(&raw).map_err(|_| STORAGE)?;
        if let Some(key) = subjects.get(&name.trim().to_lowercase()) {
            for (id, _) in &members {
                ignore.execute([id]).map_err(storage)?;
            }
            members.clear();
            matched.insert(key);
        } else {
            // A group may have been renamed on confirmation. Keep unrelated
            // members, but remove even the old confirmation index for each ID.
            let before = members.len();
            members.retain(|(id, _)| !unlinked.contains(id.as_str()));
            if before != members.len() {
                changed = true;
                tx.execute(
                    "DELETE FROM council_suggestion_members WHERE position=?1 AND session NOT IN
                     (SELECT json_extract(value,'$[0]') FROM json_each(?2))",
                    params![pos, json!(members).to_string()],
                )
                .map_err(storage)?;
            }
        }
        if members.is_empty() {
            changed = true;
            tx.execute("DELETE FROM council_suggestions WHERE position=?", [pos])
                .map_err(storage)?;
            continue;
        }
        // Discovery uses position >= page * size. Fill holes in ascending
        // order, moving the children before deleting the old parent (CASCADE).
        let encoded = json!(members).to_string();
        if pos != count {
            changed = true;
            tx.execute(
                "INSERT INTO council_suggestions VALUES(?,?,?)",
                params![count, name, encoded],
            )
            .map_err(storage)?;
            tx.execute(
                "UPDATE council_suggestion_members SET position=? WHERE position=?",
                params![count, pos],
            )
            .map_err(storage)?;
            tx.execute("DELETE FROM council_suggestions WHERE position=?", [pos])
                .map_err(storage)?;
        } else if encoded != raw {
            tx.execute(
                "UPDATE council_suggestions SET members=? WHERE position=?",
                params![encoded, pos],
            )
            .map_err(storage)?;
        }
        count += 1;
    }
    if changed {
        replace_generation(tx, count)?;
    }
    Ok(matched.len())
}

fn replace_generation(tx: &Transaction<'_>, count: i64) -> Result<()> {
    // Generation changes revoke organizer leases and invalidate confirmations,
    // but also fire council_find_reset. Restore only this exact target fence;
    // never widen an append-only review into a general discovery job.
    let target = tx
        .query_row(
            "SELECT target,revision FROM council_find JOIN council_discovery USING(generation)",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(storage)?;
    // A renamed group's member list can change without deleting any rows,
    // so the normal after-delete cache invalidation is not sufficient.
    tx.execute("DELETE FROM council_discovery_key", [])
        .map_err(storage)?;
    let generation = uuid::Uuid::new_v4().to_string();
    if tx.execute(
        "UPDATE council_discovery SET generation=?,updated=?,counters=json_set(counters,'$.count',?) WHERE state='ready'",
        params![generation,now(),count],
    ).map_err(storage)? != 1 {
        return Err(STALE.into());
    }
    if let Some((id, revision)) = target {
        tx.execute(
            "INSERT INTO council_find VALUES(?,?,?)",
            params![generation, id, revision],
        )
        .map_err(storage)?;
    }
    tx.execute(
        "UPDATE council_page_epoch SET token=hex(randomblob(16))",
        [],
    )
    .map_err(storage)?;
    Ok(())
}
