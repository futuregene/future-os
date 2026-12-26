//! Optional, account-local filing, not a second discovery job. A claim charges
//! the interval up front (even on failure); its write authority expires much
//! sooner. Only ids, history versions and opaque topic hints survive a miss.
use super::{
    cluster, database, history, mutate, now, require_enabled, storage, Account, Result, STORAGE,
};
use crate::council::ledger;
use futures::{stream, StreamExt};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::timeout;

#[cfg(test)]
mod tests;

const INTERVAL: i64 = 15 * 60_000;
const LEASE: i64 = 60_000;
const WINDOW: usize = 12;
const STALE: &str = "COUNCIL_STALE";

pub(in crate::council) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_organizer(
           id INTEGER PRIMARY KEY CHECK(id=1), enabled INTEGER NOT NULL,
           token TEXT NOT NULL, started INTEGER NOT NULL, cursor TEXT NOT NULL);
         INSERT OR IGNORE INTO council_organizer VALUES(1,0,'',0,'');
         CREATE TABLE IF NOT EXISTS council_organizer_seen(
           session TEXT PRIMARY KEY NOT NULL, version TEXT NOT NULL, hint BLOB);
         CREATE INDEX IF NOT EXISTS council_organizer_hint ON council_organizer_seen(hint);
         CREATE TRIGGER IF NOT EXISTS council_organizer_off AFTER UPDATE OF enabled ON council_settings
           WHEN NEW.enabled=0 BEGIN UPDATE council_organizer SET enabled=0; END;
         CREATE TRIGGER IF NOT EXISTS council_organizer_reset AFTER UPDATE OF enabled ON council_organizer
           WHEN NEW.enabled=0 BEGIN
             UPDATE council_organizer SET token='',started=0,cursor='';
             DELETE FROM council_organizer_seen;
           END;
         CREATE TRIGGER IF NOT EXISTS council_organizer_restart AFTER UPDATE OF generation ON council_discovery
           WHEN NEW.generation<>OLD.generation BEGIN
             UPDATE council_organizer SET token='',cursor='';
             DELETE FROM council_organizer_seen;
           END;",
    ).map_err(storage)
}

pub(in crate::council) fn configure(tx: &Transaction<'_>, enabled: bool) -> Result<()> {
    if enabled {
        require_enabled(tx)?;
    }
    tx.execute("UPDATE council_organizer SET enabled=?", [enabled])
        .map_err(storage)?;
    Ok(())
}

pub(in crate::council) fn enabled(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT enabled FROM council_organizer WHERE id=1",
        [],
        |r| r.get(0),
    )
    .map_err(storage)
}

#[derive(Clone)]
struct Claim {
    token: String,
    cursor: String,
}

fn claim(db: &Connection, scope: &str, at: i64) -> Result<Option<Claim>> {
    db.query_row(
        "UPDATE council_organizer SET token=hex(randomblob(16)),started=?1
         WHERE enabled=1 AND (started<=?1-?2 OR started>?1)
           AND EXISTS(SELECT 1 FROM council_settings WHERE enabled=1)
           AND EXISTS(SELECT 1 FROM council_login WHERE scope=?3)
           AND EXISTS(SELECT 1 FROM council_discovery WHERE state='ready')
         RETURNING token,cursor",
        params![at, INTERVAL, scope],
        |r| {
            Ok(Claim {
                token: r.get(0)?,
                cursor: r.get(1)?,
            })
        },
    )
    .optional()
    .map_err(storage)
}

impl Claim {
    fn check(&self, db: &Connection, scope: &str, at: i64) -> Result<()> {
        let valid: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM council_organizer WHERE enabled=1 AND token=?1
             AND started<=?2 AND started>?2-?3
             AND EXISTS(SELECT 1 FROM council_login WHERE scope=?4)
             AND EXISTS(SELECT 1 FROM council_settings WHERE enabled=1)
             AND EXISTS(SELECT 1 FROM council_discovery WHERE state='ready'))",
                params![self.token, at, LEASE, scope],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if !valid {
            return Err(STALE.into());
        }
        Ok(())
    }

    // The Agent's summary RPC has no pagination. Reserve most slots for a
    // stable keyset walk, independent of churn in the recent conversations.
    fn select(&mut self, ids: &mut [String]) -> Vec<String> {
        let recent = ids.iter().take(super::BATCH).cloned().collect::<Vec<_>>();
        ids.sort_unstable();
        let start = ids.partition_point(|id| id <= &self.cursor);
        let mut page = ids[start..]
            .iter()
            .chain(&ids[..start])
            .take(WINDOW)
            .cloned()
            .collect::<Vec<_>>();
        self.cursor = page.last().cloned().unwrap_or_default();
        for id in recent {
            if !page.contains(&id) {
                page.push(id);
            }
        }
        page
    }
}

// No inference from a missing current membership: a tombstone, a previous
// send (including pending/unknown), or a duty is a durable veto.
fn untouched(db: &Connection, id: &str) -> Result<bool> {
    db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM council_memberships WHERE session_id=?1)
            AND NOT EXISTS(SELECT 1 FROM council_binding_epochs WHERE session=?1 AND epoch<>0)
            AND NOT EXISTS(SELECT 1 FROM council_binding_context WHERE session=?1)
            AND NOT EXISTS(SELECT 1 FROM council_receipts WHERE session_id=?1)
            AND NOT EXISTS(SELECT 1 FROM council_attention_snoozes WHERE session_id=?1)
            AND NOT EXISTS(SELECT 1 FROM council_care_duties WHERE json_extract(record,'$.duty.sourceId')=?1)",
        [id], |r| r.get(0),
    ).map_err(storage)
}

#[derive(PartialEq)]
struct Project {
    id: String,
    name: String,
    key: String,
    blocked: bool,
}

fn projects(db: &Connection) -> Result<Vec<Project>> {
    let mut q = db.prepare(
        "SELECT id,name,paused OR EXISTS(SELECT 1 FROM council_memory_projects WHERE project_id=p.id)
         FROM council_projects p ORDER BY id",
    ).map_err(storage)?;
    let rows = q
        .query_map([], |r| {
            Ok(Project {
                id: r.get(0)?,
                name: r.get(1)?,
                key: r.get::<_, String>(1)?.trim().to_lowercase(),
                blocked: r.get(2)?,
            })
        })
        .map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

struct Evidence {
    id: String,
    version: String,
    stamp: Option<String>,
    title: String,
    topic: Option<cluster::Topic>,
}

impl Evidence {
    fn hint(&self) -> Option<[u8; 32]> {
        let topic = self.topic.as_ref()?;
        (!topic.strong).then(|| Sha256::digest(topic.name.to_lowercase()).into())
    }

    async fn verify(mut self) -> Self {
        if self.topic.is_some() {
            let fresh = history::recheck(&self.id).await.ok().flatten();
            if !fresh.is_some_and(|r| {
                r.version == self.version && r.stamp == self.stamp && r.title == self.title
            }) {
                self.topic = None;
                // A transient failure must not suppress a later retry.
                self.version.clear();
            }
        }
        self
    }
}

type Input = (String, Option<String>);

async fn read(inputs: Vec<Input>, projects: &[Project]) -> Vec<Evidence> {
    stream::iter(inputs)
        .map(|(id, seen)| async move {
            let row = timeout(
                Duration::from_secs(4),
                history::routine(&id, seen.as_deref()),
            )
            .await
            .ok()?
            .ok()??;
            let topic = if row.stamp.is_some() && !row.partial {
                cluster::topic(
                    &row.user,
                    &row.assistant,
                    &row.title,
                    projects.iter().map(|p| p.key.as_str()),
                )
            } else {
                None
            };
            Some(Evidence {
                id,
                version: row.version,
                stamp: row.stamp,
                title: row.title,
                topic,
            })
        })
        .buffered(super::BATCH)
        .filter_map(std::future::ready)
        .collect()
        .await
}

// A matching digest only schedules one bounded reread. It is never evidence
// on its own: even a peer from an earlier window must pass every check again.
fn peers(db: &Connection, rows: &[Evidence], listed: &[String]) -> Result<Vec<Input>> {
    let mut peers = Vec::new();
    for hint in rows.iter().filter_map(Evidence::hint) {
        let other: Option<String> = db
            .query_row(
                "SELECT session FROM council_organizer_seen WHERE hint=? LIMIT 1",
                [hint],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?;
        if let Some(id) = other {
            if listed.binary_search(&id).is_ok()
                && !rows.iter().any(|r| r.id == id)
                && !peers.iter().any(|(p, _)| p == &id)
                && untouched(db, &id)?
            {
                peers.push((id, None));
            }
        }
        if peers.len() == super::BATCH {
            break;
        }
    }
    Ok(peers)
}

fn file(tx: &Transaction<'_>, catalog: &[Project], rows: Vec<Evidence>) -> Result<()> {
    // The name vetoes, including duplicates, were computed outside the lock.
    // A create, rename, removal, pause or memory edit can invalidate them.
    if projects(tx)? != catalog {
        return Err(STALE.into());
    }
    let mut groups = BTreeMap::<String, Vec<(String, cluster::Topic)>>::new();
    for row in rows {
        if row.version.is_empty() || !untouched(tx, &row.id)? {
            continue;
        }
        tx.execute(
            "INSERT OR REPLACE INTO council_organizer_seen VALUES(?,?,?)",
            params![row.id, row.version, row.hint()],
        )
        .map_err(storage)?;
        if let Some(topic) = row.topic {
            groups
                .entry(topic.name.to_lowercase())
                .or_default()
                .push((row.id, topic));
        }
    }
    for (key, members) in groups {
        let request = uuid::Uuid::new_v4().to_string();
        let project = match catalog.iter().find(|p| p.key == key) {
            Some(p) if p.blocked => continue,
            Some(p) => p.id.clone(),
            None if members.len() < 2 && !members[0].1.strong => continue,
            None => {
                let saved = ledger::apply(
                    tx,
                    &json!({"op":"saveProject","requestId":request,
                    "name":members[0].1.name,"description":"","goal":"","brief":"","paused":false}),
                )?;
                saved["entryId"].as_str().ok_or(STORAGE)?.to_owned()
            }
        };
        // A previously inconclusive peer can now match an actual project on
        // its next visit, even if it fell outside the corroboration budget.
        tx.execute(
            "DELETE FROM council_organizer_seen WHERE hint=?",
            [Sha256::digest(&key).as_slice()],
        )
        .map_err(storage)?;
        for (id, _) in members {
            ledger::apply(
                tx,
                &json!({"op":"assign","requestId":request,"sessionId":id,
                "projectId":project,"previousProjectId":null}),
            )?;
            tx.execute("DELETE FROM council_organizer_seen WHERE session=?", [id])
                .map_err(storage)?;
        }
    }
    Ok(())
}

// Read with the same eligibility checks as the offline worker. Only the model
// sees the excerpts; never use the model's output as a session or project ID.
async fn propose(
    who: &Account,
    job: &Claim,
    catalog: &[Project],
    inputs: Vec<Input>,
    model: &super::planner::Planner,
) -> Result<Vec<Evidence>> {
    let names = catalog
        .iter()
        .filter(|p| !p.blocked)
        .map(|p| p.name.clone())
        .collect::<Vec<_>>();
    let key = model.cache_key(&names);
    let prefix = key.as_str();
    let rows = stream::iter(inputs)
        .map(|(id, seen)| async move {
            let version = seen.as_deref().and_then(|v| v.strip_prefix(prefix));
            let row = timeout(Duration::from_secs(6), history::for_planner(&id, version))
                .await
                .ok()?
                .ok()??;
            row.stamp.as_ref()?;
            if row.user.is_empty() {
                return None;
            }
            let info = Evidence {
                id: id.clone(),
                title: row.title.clone(),
                version: row.version,
                stamp: row.stamp,
                topic: None,
            };
            let doc = cluster::Document {
                id,
                title: row.title,
                cwd: row.cwd,
                user: row.user,
                assistant: row.assistant,
            };
            Some((info, doc))
        })
        .buffered(super::BATCH)
        .filter_map(std::future::ready)
        .collect::<Vec<_>>()
        .await;
    let (mut evidence, docs): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let groups = model
        .plan(&docs, &names, || {
            let scope = who.scope.clone();
            let claim = job.clone();
            database(who, move |db| claim.check(db, &scope, now()))
        })
        .await?;
    for g in groups {
        let key = g.name.to_lowercase();
        let mut matches = catalog.iter().filter(|p| p.key == key);
        if matches.next().is_some_and(|p| p.blocked) || matches.next().is_some() {
            continue;
        }
        for row in evidence.iter_mut().filter(|r| g.ids.contains(&r.id)) {
            row.topic = Some(cluster::Topic {
                name: g.name.clone(),
                strong: true,
            });
        }
    }
    for row in &mut evidence {
        if row.topic.is_none() {
            row.version.insert_str(0, prefix);
        }
    }
    Ok(evidence)
}

async fn scan(
    who: &Account,
    mut job: Claim,
    model: Option<&super::planner::Planner>,
) -> Result<()> {
    let mut listed = history::catalogue(true).await?;
    let ids = job.select(&mut listed);
    let scope = who.scope.clone();
    let (job, catalog, inputs) = database(who, move |db| {
        mutate(db, |tx| {
            job.check(tx, &scope, now())?;
            // Advance before RPCs so a slow or corrupt history can't starve the queue.
            tx.execute("UPDATE council_organizer SET cursor=?", [&job.cursor])
                .map_err(storage)?;
            let mut inputs = Vec::new();
            for id in ids {
                if untouched(tx, &id)? {
                    let seen = tx
                        .query_row(
                            "SELECT version FROM council_organizer_seen WHERE session=?",
                            [&id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(storage)?;
                    inputs.push((id, seen));
                }
            }
            Ok((job, projects(tx)?, inputs))
        })
    })
    .await?;
    let (job, rows) = if let Some(model) = model {
        let rows = propose(who, &job, &catalog, inputs, model).await?;
        (job, rows)
    } else {
        let rows = read(inputs, &catalog).await;
        let scope = who.scope.clone();
        let (job, mut rows, more) = database(who, move |db| {
            job.check(db, &scope, now())?;
            let more = peers(db, &rows, &listed)?;
            Ok((job, rows, more))
        })
        .await?;
        rows.extend(read(more, &catalog).await);
        (job, rows)
    };
    let checked = stream::iter(rows)
        .map(Evidence::verify)
        .buffered(super::BATCH)
        .collect()
        .await;
    let login = who.clone();
    database(who, move |db| {
        mutate(db, |tx| {
            job.check(tx, &login.scope, now())?;
            file(tx, &catalog, checked)?;
            login.check()?;
            tx.execute("UPDATE council_organizer SET token=''", [])
                .map_err(storage)?;
            Ok(())
        })
    })
    .await
}

pub(in crate::council) async fn tick(who: &Account) -> Result<()> {
    tick_with(who, super::planner::Planner::configured).await
}

pub(super) async fn tick_with(
    who: &Account,
    configure: impl FnOnce() -> Result<Option<super::planner::Planner>>,
) -> Result<()> {
    let scope = who.scope.clone();
    match database(who, move |db| claim(db, &scope, now())).await {
        Ok(Some(job)) => timeout(
            Duration::from_secs(35),
            scan(who, job, configure()?.as_ref()),
        )
        .await
        .map_err(|_| STORAGE)?,
        Ok(None) => Ok(()),
        Err(e) if e == crate::council::DISABLED => Ok(()),
        Err(e) => Err(e),
    }
}
