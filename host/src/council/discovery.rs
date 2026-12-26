//! First visit builds a review list, never memberships. All history and analysis
//! stay on the selected host. Only a short topic, session ids and version fences
//! survive a run. Verify visibility again for every page, even after a restart.
mod cluster;
pub(super) mod organize;
mod planner;
#[cfg(test)]
mod tests;

use super::{
    account::Account, binding, gateway::history, mutate, now, page_epoch, require_enabled, status,
    storage, Result, INVALID, STORAGE,
};
use futures::{stream, StreamExt};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::time::timeout;

const LEASE_MS: i64 = 120_000;
const PAGE: usize = 4;
const BATCH: usize = 4;

// A foreground request has already opened and initialized the account ledger.
// Polling and the worker must not race each other through the DDL migrations
// on every progress update, or recreate a removed account database.
async fn database<T: Send + 'static>(
    who: &Account,
    f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
) -> Result<T> {
    let who = who.clone();
    crate::runtime::run_blocking(move || {
        who.check()?;
        // Resolve system aliases (notably macOS /var) above the protected
        // Council directory. SQLite NOFOLLOW rejects any symlink in the path.
        let parent = who.path.parent().ok_or(STORAGE)?;
        if parent.is_symlink() || who.path.is_symlink() {
            return Err(STORAGE.into());
        }
        let path = parent
            .canonicalize()
            .map_err(|_| STORAGE)?
            .join(who.path.file_name().ok_or(STORAGE)?);
        let mut db = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(storage)?;
        db.busy_timeout(Duration::from_secs(5)).map_err(storage)?;
        db.execute_batch("PRAGMA secure_delete=ON; PRAGMA foreign_keys=ON;")
            .map_err(storage)?;
        who.check()?;
        require_enabled(&db)?;
        f(&mut db)
    })
    .await
    .map_err(|_| STORAGE)?
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS council_discovery(
        singleton INTEGER PRIMARY KEY CHECK(singleton=1), generation TEXT NOT NULL,
        state TEXT NOT NULL, updated INTEGER NOT NULL, counters TEXT NOT NULL);
        INSERT OR IGNORE INTO council_discovery VALUES(1,'','new',0,'{}');
        CREATE TABLE IF NOT EXISTS council_suggestions(
        position INTEGER PRIMARY KEY, name TEXT NOT NULL, members TEXT NOT NULL);
        CREATE TRIGGER IF NOT EXISTS council_discovery_off AFTER UPDATE OF enabled ON council_settings
        WHEN NEW.enabled=0 BEGIN
          DELETE FROM council_suggestions;
          UPDATE council_discovery SET generation='', state='new', updated=0, counters='{}';
        END;")
        .map_err(storage)
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Counts {
    total: usize,
    processed: usize,
    messages: usize,
    partial: usize,
    failed: usize,
    excluded: usize,
    count: usize,
}

struct Job {
    generation: String,
    state: String,
    counts: Counts,
}

impl Job {
    fn load(db: &Connection) -> Result<Self> {
        let (generation, mut state, time, counts): (String, String, i64, String) = db
            .query_row(
                "SELECT generation,state,updated,counters FROM council_discovery WHERE singleton=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(storage)?;
        if state == "running" && !(0..LEASE_MS).contains(&now().saturating_sub(time)) {
            state = "error".into();
        }
        Ok(Self {
            generation,
            state,
            counts: serde_json::from_str(&counts).map_err(|_| STORAGE)?,
        })
    }

    fn summary(&self) -> Value {
        let mut data = json!(self.counts);
        data["generation"] = json!(self.generation);
        data["state"] = json!(self.state);
        data["pages"] = json!(self.counts.count.div_ceil(PAGE));
        data["page"] = json!(0);
        data["groups"] = json!([]);
        data["stale"] = json!(0);
        data
    }
}

pub(super) fn summary(db: &Connection) -> Result<Value> {
    Ok(Job::load(db)?.summary())
}

fn begin(db: &mut Connection, action: &str, expected: &str) -> Result<Option<String>> {
    mutate(db, |tx| {
        require_enabled(tx)?;
        let current = Job::load(tx)?;
        // A delayed click from another device cannot cancel or restart a newer scan.
        if current.generation != expected
            || !match action {
                "start" => current.state == "new",
                "restart" => current.state != "running",
                "skip" => matches!(current.state.as_str(), "new" | "running" | "error"),
                _ => return Err(INVALID.into()),
            }
        {
            return Ok(None);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let state = if action == "skip" {
            "skipped"
        } else {
            "running"
        };
        tx.execute("DELETE FROM council_suggestions", [])
            .map_err(storage)?;
        tx.execute(
            "UPDATE council_discovery SET generation=?1,state=?2,updated=?3,counters='{}'",
            params![id, state, now()],
        )
        .map_err(storage)?;
        Ok((state == "running").then_some(id))
    })
}

fn checkpoint(db: &Connection, generation: &str, counts: &Counts, state: &str) -> Result<()> {
    require_enabled(db)?;
    if db
        .execute(
            "UPDATE council_discovery SET state=?1,updated=?2,counters=?3
        WHERE generation=?4 AND state='running' AND updated>?5 AND updated<=?2",
            params![
                state,
                now(),
                json!(counts).to_string(),
                generation,
                now() - LEASE_MS
            ],
        )
        .map_err(storage)?
        != 1
    {
        return Err("COUNCIL_STALE".into());
    }
    Ok(())
}

async fn progress(who: &Account, generation: &str, counts: &Counts) -> Result<()> {
    let generation = generation.to_owned();
    let counts = counts.clone();
    database(who, move |db| {
        checkpoint(db, &generation, &counts, "running")
    })
    .await
}

fn assigned(db: &Connection) -> Result<HashSet<String>> {
    let mut q = db
        .prepare("SELECT session_id FROM council_memberships")
        .map_err(storage)?;
    let rows = q.query_map([], |r| r.get(0)).map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

type Members = Vec<(String, String)>;
struct Suggestion {
    name: String,
    members: Members,
}

fn publish(
    db: &mut Connection,
    generation: &str,
    mut counts: Counts,
    groups: Vec<cluster::Group>,
    versions: HashMap<String, String>,
) -> Result<()> {
    mutate(db, |tx| {
        let owned = assigned(tx)?;
        let mut names = HashMap::<String, usize>::new();
        let mut taken = HashSet::new();
        let mut insert = tx
            .prepare("INSERT INTO council_suggestions(position,name,members) VALUES(?1,?2,?3)")
            .map_err(storage)?;
        for group in groups {
            let members: Members = group
                .ids
                .into_iter()
                .filter(|id| !owned.contains(id))
                .map(|id| {
                    let version = versions.get(&id).ok_or(STORAGE)?.clone();
                    Ok((id, version))
                })
                .collect::<Result<_>>()?;
            // Split only at the maximum size of an atomic membership check.
            // Keep every overflow conversation reviewable, with unique editable labels.
            let part = names.entry(group.name.to_lowercase()).or_insert(1);
            for chunk in members.chunks(super::create::MAX_MEMBERS) {
                let mut name = group.name.clone();
                while !taken.insert(name.to_lowercase()) {
                    *part += 1;
                    name = format!("{} · {part}", group.name);
                }
                insert
                    .execute(params![counts.count as i64, name, json!(chunk).to_string()])
                    .map_err(storage)?;
                counts.count += 1;
            }
        }
        checkpoint(tx, generation, &counts, "ready")
    })
}

async fn scan(who: &Account, generation: &str) -> Result<()> {
    scan_with(who, generation, planner::Planner::configured()?).await
}

async fn scan_with(who: &Account, generation: &str, model: Option<planner::Planner>) -> Result<()> {
    let ids = timeout(Duration::from_secs(30), history::ids())
        .await
        .map_err(|_| STORAGE)??;
    let mut counts = Counts {
        total: ids.len(),
        ..Counts::default()
    };
    let owned = database(who, |db| assigned(db)).await?;
    let mut docs = Vec::new();
    let mut window = Vec::new();
    let mut groups = Vec::new();
    let mut versions = HashMap::new();
    for batch in ids.chunks(BATCH) {
        progress(who, generation, &counts).await?;
        let reads = futures::future::join_all(
            batch
                .iter()
                .map(|id| timeout(Duration::from_secs(45), history::read(id))),
        )
        .await;
        for (id, result) in batch.iter().zip(reads) {
            counts.processed += 1;
            match result {
                Ok(Ok(Some(row))) if row.messages > 0 => {
                    counts.messages += row.messages;
                    counts.partial += usize::from(row.partial);
                    if owned.contains(id) {
                        continue;
                    }
                    versions.insert(id.clone(), row.version);
                    let document = cluster::Document {
                        id: id.clone(),
                        title: row.title,
                        cwd: row.cwd,
                        user: row.user,
                        assistant: row.assistant,
                    };
                    if model.is_some() {
                        window.push(document);
                    } else {
                        docs.push(cluster::extract(document));
                    }
                }
                Ok(Ok(_)) => counts.excluded += 1,
                _ => counts.failed += 1,
            }
        }
        if let Some(planner) = &model {
            if counts.processed != counts.total && !counts.processed.is_multiple_of(planner::BATCH)
            {
                continue;
            }
            let names = groups
                .iter()
                .map(|g: &cluster::Group| g.name.clone())
                .collect::<Vec<_>>();
            let proposals = planner
                .plan(&window, &names, || progress(who, generation, &counts))
                .await?;
            planner::merge(&mut groups, proposals);
            window.clear();
        }
    }
    progress(who, generation, &counts).await?;
    if counts.failed > 0 && counts.failed + counts.excluded == counts.total {
        return Err(STORAGE.into());
    }
    if model.is_none() {
        groups = crate::runtime::run_blocking(move || cluster::group(docs))
            .await
            .map_err(|_| STORAGE)?;
    }
    let generation = generation.to_owned();
    database(who, move |db| {
        publish(db, &generation, counts, groups, versions)
    })
    .await
}

async fn run(who: Account, generation: String) {
    if scan(&who, &generation).await.is_err() {
        let _ = database(&who, move |db| {
            db.execute(
                "UPDATE council_discovery SET state='error' WHERE generation=? AND state='running'",
                [generation],
            )
            .map_err(storage)
        })
        .await;
    }
}

fn page(db: &Connection, offset: usize) -> Result<(Job, Vec<Suggestion>)> {
    let tx = db.unchecked_transaction().map_err(storage)?;
    require_enabled(&tx)?;
    let job = Job::load(&tx)?;
    let mut groups = Vec::new();
    if job.state == "ready" {
        let mut q = tx.prepare("SELECT name,members FROM council_suggestions WHERE position>=? ORDER BY position LIMIT ?").map_err(storage)?;
        let mut rows = q
            .query(params![offset as i64, PAGE as i64])
            .map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            let members: String = row.get(1).map_err(storage)?;
            groups.push(Suggestion {
                name: row.get(0).map_err(storage)?,
                members: serde_json::from_str(&members).map_err(|_| STORAGE)?,
            });
        }
    }
    Ok((job, groups))
}

async fn verify(group: Suggestion) -> Option<(String, Vec<Value>)> {
    let mut sessions = Vec::new();
    for (id, expected) in group.members {
        let (title, stamp, version) = history::verify(&id).await.ok()??;
        if version != expected {
            return None;
        }
        let mut row = json!({"id":id,"title":title,"cwd":"","updatedAtMs":0,"status":"unknown"});
        if let Some(stamp) = stamp {
            row["submitStamp"] = stamp.into();
        }
        sessions.push(row);
    }
    Some((group.name, sessions))
}

pub(super) async fn request(who: Account, req: Value, local: bool) -> Result<Value> {
    let action = super::field(&req, "action")?.to_owned();
    let expected = req["generation"].as_str().ok_or(INVALID)?.to_owned();
    let index = match req.get("page") {
        None => 0,
        Some(p) => p
            .as_u64()
            .filter(|i| *i <= u32::MAX as u64)
            .ok_or(INVALID)? as usize,
    };
    if action != "poll" {
        if let Some(generation) = database(&who, move |db| begin(db, &action, &expected)).await? {
            crate::runtime::spawn(run(who.clone(), generation));
        }
    }
    let (job, groups) = database(&who, move |db| page(db, index * PAGE)).await?;
    let reads = stream::iter(groups)
        .map(verify)
        .buffered(PAGE)
        .collect::<Vec<_>>();
    let checked = timeout(Duration::from_secs(12), reads)
        .await
        .map_err(|_| "COUNCIL_AGENT_UNAVAILABLE")?;
    let scope = who.scope.clone();
    let result = database(&who, move |db| {
        let tx = db.transaction().map_err(storage)?;
        require_enabled(&tx)?;
        let current = Job::load(&tx)?;
        if current.generation != job.generation {
            return Err("COUNCIL_STALE".into());
        }
        let mut result = status(&scope, true);
        let mut contents = job.summary();
        contents["page"] = json!(index);
        let mut suggestions = Vec::new();
        let mut stale = 0;
        if !checked.is_empty() {
            let owned = assigned(&tx)?;
            for item in checked {
                let Some((name, mut members)) = item else {
                    stale += 1;
                    continue;
                };
                members.retain(|s| !owned.contains(s["id"].as_str().unwrap_or_default()));
                if members.is_empty() {
                    continue;
                }
                binding::project(&tx, &mut members)?;
                suggestions.push(json!({"name":name,"sessions":members}));
            }
        }
        contents["groups"] = Value::Array(suggestions);
        contents["stale"] = json!(stale);
        result["discovery"] = contents;
        if !local {
            result["_councilPageEpoch"] = page_epoch(&tx)?.into();
        }
        Ok(result)
    })
    .await?;
    who.check()?;
    Ok(result)
}
