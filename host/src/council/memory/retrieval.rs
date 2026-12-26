use super::{key, number, phase_bit, project_item, scope_key, storage, INVALID, STORAGE};
use rusqlite::{named_params, Connection};
use serde_json::{json, Value};
use std::collections::HashSet;

// These are conservative serialized byte ceilings, not estimates of a model's
// token window. The host may lower either budget, never evict a required item.
const MAX_HANDOFF_BYTES: usize = 32 * 1024;
const MAX_OPTIONAL_BYTES: usize = 1500;
const MAX_OPTIONAL_ITEMS: usize = 6;

fn limit(query: &Value, name: &str, ceiling: usize) -> Result<usize, String> {
    let value = query
        .get(name)
        .map(number)
        .transpose()?
        .unwrap_or(ceiling as i64);
    Ok(value.min(ceiling as i64) as usize)
}

fn scope(
    query: &Value,
    project: &str,
    name: &str,
    dimension: &str,
) -> Result<Option<Vec<u8>>, String> {
    match query.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(v) if v == "" => Ok(None),
        Some(v) => Ok(Some(scope_key(project, dimension, key(v)?))),
    }
}

fn blocked(revision: i64) -> Value {
    json!({"revision":revision, "blocked":true, "items":[]})
}

// Select a revision *before* checking its expiry, scope or visibility. Otherwise
// a revoked, expired or narrower correction could revive an older claim. The
// clock and all rows are read in one SQLite snapshot, even outside a transaction.
const SELECT_ITEMS: &str = "
    WITH clock AS (
        SELECT coalesce(max(revision), 0) AS epoch, coalesce(max(removed), 0) AS removed
        FROM council_memory_projects WHERE project_id=:project
    )
    SELECT clock.epoch, clock.removed, v.item_id, v.revision, v.state, v.local_only, v.required,
           CASE WHEN v.state='active' AND (:local OR v.local_only=0) THEN v.body END AS body
    FROM clock LEFT JOIN council_memory_versions v
      ON v.project_id=:project AND v.recorded_at<=:time AND v.valid_from<=:time
     AND NOT EXISTS (
         SELECT 1 FROM council_memory_versions n
         WHERE n.project_id=v.project_id AND n.item_id=v.item_id AND n.revision>v.revision
           AND n.recorded_at<=:time AND n.valid_from<=:time
     )
     AND (v.valid_until IS NULL OR :time<v.valid_until)
     AND (v.work_key IS NULL OR v.work_key=:work)
     AND (v.build_key IS NULL OR v.build_key=:build)
     AND v.phases & :phase != 0
     AND (v.required OR (
          :optional AND v.state='active' AND (:local OR v.local_only=0)
          AND json_extract(v.body, '$.topic') IN (SELECT value FROM json_each(:topics))
     ))
    ORDER BY v.required DESC, v.work_key IS NOT NULL DESC, v.build_key IS NOT NULL DESC,
             v.recorded_at DESC, v.item_id";

/// Trusted host query only, never a client-selected destination. A caller must
/// establish the project binding and re-resolve just before dispatch: an epoch
/// invalidates pending inputs on writes, but time boundaries also change answers.
/// `asOf` is for inspection only; today's access/revocation checks still apply.
pub(crate) fn resolve(db: &Connection, query: &Value) -> Result<Value, String> {
    if query["projectId"] == "" || query.get("bindingValid").is_some_and(|v| v != true) {
        return Ok(blocked(0));
    }
    let project = key(&query["projectId"])?;
    let local = match query["destination"].as_str() {
        Some("local") => true,
        Some("cloud") => false,
        _ => return Err(INVALID.into()),
    };
    let now = number(&query["nowMs"])?;
    let time = query.get("asOf").map(number).transpose()?.unwrap_or(now);
    if time > now {
        return Err(INVALID.into());
    }
    let expected = query.get("expectedRevision").map(number).transpose()?;
    let phase = phase_bit(&query["phase"])?;
    let work = scope(query, project, "workId", "work")?;
    let build = scope(query, project, "build", "build")?;
    let topics = query["topics"]
        .as_array()
        .filter(|v| v.len() <= 64)
        .ok_or(INVALID)?;
    for topic in topics {
        key(topic)?;
    }
    let mut slots = limit(query, "optionalSlots", MAX_OPTIONAL_ITEMS)?;
    let mut optional_bytes = limit(query, "optionalBytes", MAX_OPTIONAL_BYTES)?;
    let mut bytes = limit(query, "maxBytes", MAX_HANDOFF_BYTES)?.saturating_sub(2);
    let mut statement = db.prepare(SELECT_ITEMS).map_err(storage)?;
    let mut rows = statement
        .query(named_params! {
            ":project":project, ":time":time, ":work":work, ":build":build, ":phase":phase,
            ":local":local, ":optional":slots>0 && !topics.is_empty() && optional_bytes>0,
            ":topics":query["topics"].to_string(),
        })
        .map_err(storage)?;
    let mut items = Vec::new();
    let mut sources = HashSet::new();
    let mut revision = 0;
    while let Some(row) = rows.next().map_err(storage)? {
        revision = row.get("epoch").map_err(storage)?;
        if row.get::<_, bool>("removed").map_err(storage)?
            || expected.is_some_and(|r| r != revision)
        {
            return Ok(blocked(revision));
        }
        let Some(required) = row.get::<_, Option<bool>>("required").map_err(storage)? else {
            break;
        };
        if !required && slots == 0 {
            break;
        }
        if matches!(
            row.get_ref("body").map_err(storage)?,
            rusqlite::types::ValueRef::Null
        ) {
            // SELECT_ITEMS already filters inaccessible optional rows. A null
            // body is a withheld requirement, never permission to omit it.
            return Ok(blocked(revision));
        }
        let item = project_item(row)?;
        let source = item["source"].as_str().ok_or(STORAGE)?;
        let size = item.to_string().len() + usize::from(!items.is_empty());
        if !required {
            if size > bytes || size > optional_bytes || sources.contains(source) {
                continue;
            }
            slots -= 1;
            optional_bytes -= size;
        }
        if size > bytes {
            return Ok(blocked(revision));
        }
        bytes -= size;
        sources.insert(source.to_owned());
        items.push(item);
    }
    Ok(json!({"revision":revision,"blocked":false,"items":items}))
}
