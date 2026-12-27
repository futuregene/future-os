//! Optional, account-local filing, not a second discovery job. A claim charges
//! the interval up front (even on failure); its write authority expires much
//! sooner. Only ids, history versions and opaque topic hints survive a miss.
use super::{
    cluster, database, history, mutate, now, require_enabled, storage, Account, Result, STORAGE,
};
use super::{matching, planner};
use crate::council::decisions;
use crate::council::{ledger, workstreams};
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
         CREATE TABLE IF NOT EXISTS council_direction_seen(
           session TEXT PRIMARY KEY REFERENCES council_memberships(session_id) ON DELETE CASCADE,
           version TEXT NOT NULL);
         CREATE TRIGGER IF NOT EXISTS council_directions_reset AFTER UPDATE OF enabled ON council_organizer
           WHEN NEW.enabled=0 BEGIN DELETE FROM council_direction_seen; END;
         CREATE TRIGGER IF NOT EXISTS council_direction_move AFTER UPDATE ON council_memberships
           BEGIN DELETE FROM council_direction_seen WHERE session=OLD.session_id; END;
         CREATE TRIGGER IF NOT EXISTS council_direction_unlock AFTER DELETE ON council_workstream_manual
           BEGIN DELETE FROM council_direction_seen WHERE session=OLD.session; END;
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
    revision: Option<i64>,
}

fn claim(db: &Connection, scope: &str, at: i64) -> Result<Option<Claim>> {
    db.query_row(
        "UPDATE council_organizer SET token=hex(randomblob(16)),started=?1
         WHERE enabled=1 AND (started<=?1-?2 OR started>?1)
           AND EXISTS(SELECT 1 FROM council_settings WHERE enabled=1)
           AND EXISTS(SELECT 1 FROM council_login WHERE scope=?3)
           AND EXISTS(SELECT 1 FROM council_discovery WHERE state='ready')
         RETURNING token,cursor,(SELECT revision FROM council_decider WHERE enabled=1)",
        params![at, INTERVAL, scope],
        |r| {
            Ok(Claim {
                token: r.get(0)?,
                cursor: r.get(1)?,
                revision: r.get(2)?,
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
            AND NOT EXISTS(SELECT 1 FROM council_suggested_streams JOIN council_find WHERE session=?1)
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
    goal: String,
    description: String,
    revision: i64,
    stream_revision: i64,
    streams: Vec<String>,
}

fn projects(db: &Connection) -> Result<Vec<Project>> {
    let mut q = db.prepare(
        "SELECT id,name,paused OR EXISTS(SELECT 1 FROM council_memory_projects WHERE project_id=p.id), goal, revision, description
         FROM council_projects p ORDER BY id",
    ).map_err(storage)?;
    let rows = q
        .query_map([], |r| {
            Ok(Project {
                id: r.get(0)?,
                name: r.get(1)?,
                key: r.get::<_, String>(1)?.trim().to_lowercase(),
                blocked: r.get(2)?,
                goal: r.get(3)?,
                revision: r.get(4)?,
                description: r.get(5)?,
                stream_revision: 0,
                streams: vec![],
            })
        })
        .map_err(storage)?;
    let mut result = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    for p in &mut result {
        p.stream_revision = workstreams::revision(db, &p.id)?;
        p.streams = workstreams::names(db, &p.id)?;
    }
    Ok(result)
}

fn summary(value: &str) -> String {
    let text: String = history::clean_turn(value).chars().take(120).collect();
    history::clean_label(&text)
}

fn available(projects: &[Project]) -> Vec<planner::Target> {
    projects
        .iter()
        .filter(|p| !p.blocked && !history::clean_label(&p.name).is_empty())
        .map(|p| planner::Target {
            name: p.name.clone(),
            goal: summary(&p.goal),
            description: summary(&p.description),
            workstreams: p
                .streams
                .iter()
                .map(|s| history::clean_label(s))
                .filter(|s| !s.is_empty())
                .collect(),
        })
        .collect()
}
pub(super) fn targets(db: &Connection, manual: Option<&str>) -> Result<Vec<planner::Target>> {
    let mut catalog = projects(db)?;
    // An explicit review is not unattended filing. The target was checked
    // active in this transaction; expose only its public description, not
    // memory contents. Do not relax the veto for the background organizer.
    if let Some(name) = manual {
        catalog.retain(|p| p.name == name);
        for p in &mut catalog {
            p.blocked = false;
        }
    }
    Ok(available(&catalog))
}

struct Evidence {
    id: String,
    version: String,
    stamp: Option<String>,
    title: String,
    topic: Option<cluster::Topic>,
    directions: Vec<String>,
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
            let doc = super::local_document(id.clone(), &row, seen.is_some());
            let names = projects.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
            let topic = if row.stamp.is_some() && !row.turns.is_empty() {
                cluster::local_topic(&doc, &names)
            } else {
                None
            };
            let directions = topic
                .as_ref()
                .map(|t| cluster::local_streams(&doc, &t.name))
                .unwrap_or_default();
            Some(Evidence {
                id,
                version: row.version,
                stamp: row.stamp,
                title: row.title,
                topic,
                directions,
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

fn file(
    tx: &Transaction<'_>,
    catalog: &[Project],
    rows: Vec<Evidence>,
    prefix: &str,
) -> Result<()> {
    // The name vetoes, including duplicates, were computed outside the lock.
    // A create, rename, removal, pause or memory edit can invalidate them.
    if projects(tx)? != catalog {
        return Err(STALE.into());
    }
    let mut groups = BTreeMap::<String, Vec<Evidence>>::new();
    for row in rows {
        if row.version.is_empty() || !untouched(tx, &row.id)? {
            continue;
        }
        tx.execute(
            "INSERT OR REPLACE INTO council_organizer_seen VALUES(?,?,?)",
            params![row.id, row.version, row.hint()],
        )
        .map_err(storage)?;
        if let Some(topic) = &row.topic {
            groups
                .entry(topic.name.to_lowercase())
                .or_default()
                .push(row);
        }
    }
    for (key, members) in groups {
        let request = uuid::Uuid::new_v4().to_string();
        let first = members[0].topic.as_ref().unwrap();
        let project = match catalog.iter().find(|p| p.key == key) {
            Some(p) if p.blocked => continue,
            Some(p) => p.id.clone(),
            None if members.len() < 2 && !first.strong => continue,
            None => {
                let saved = ledger::apply(
                    tx,
                    &json!({"op":"saveProject","requestId":request,
                    "name":first.name,"description":"","goal":"","brief":"","paused":false}),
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
        for Evidence {
            id,
            directions,
            version,
            ..
        } in members
        {
            ledger::apply(
                tx,
                &json!({"op":"assign","requestId":request,"sessionId":id,
                "projectId":project,"previousProjectId":null}),
            )?;
            workstreams::suggest(tx, &project, &id, &directions)?;
            tx.execute(
                "INSERT OR REPLACE INTO council_direction_seen VALUES(?,?)",
                params![id, format!("{prefix}{version}")],
            )
            .map_err(storage)?;
            tx.execute("DELETE FROM council_organizer_seen WHERE session=?", [id])
                .map_err(storage)?;
        }
    }
    Ok(())
}

// A closed-set miss can be a new project, but is not itself evidence of one.
// Without a generative planner only strong local evidence may name new work.
fn explicit_projects(novel: &[planner::Input], catalog: &[Project]) -> planner::Plan {
    let all = catalog.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
    let mut plan = planner::Plan::default();
    for item in novel {
        let doc = matching::offline(item);
        if let Some(topic) = cluster::local_topic(&doc, &all).filter(|t| t.strong) {
            plan.streams
                .insert(item.id.clone(), cluster::local_streams(&doc, &topic.name));
            planner::merge(
                &mut plan.groups,
                vec![cluster::Group {
                    name: topic.name,
                    ids: vec![item.id.clone()],
                }],
            );
        }
    }
    plan
}

// Read with the same eligibility checks as the offline worker. Only the model
// sees the excerpts; never use the model's output as a session or project ID.
async fn propose(
    who: &Account,
    job: &Claim,
    catalog: &[Project],
    inputs: Vec<Input>,
    model: Option<&planner::Planner>,
) -> Result<Vec<Evidence>> {
    let names = available(catalog);
    let key = match job.revision {
        Some(rev) => format!(
            "choice:{rev}:{:x}:",
            Sha256::digest(json!(names).to_string())
        ),
        None => model.ok_or(STALE)?.cache_key(&names),
    };
    let prefix = key.as_str();
    let rows = stream::iter(inputs)
        .map(|(id, seen)| async move {
            let version = seen.as_deref().and_then(|v| v.strip_prefix(prefix));
            let row = timeout(Duration::from_secs(6), history::for_planner(&id, version))
                .await
                .ok()?
                .ok()??;
            row.stamp.as_ref()?;
            if row.turns.is_empty() {
                return None;
            }
            let mut doc = planner::Input::from_history(id.clone(), &row, None);
            doc.incremental = seen.is_some();
            let info = Evidence {
                id: id.clone(),
                title: row.title.clone(),
                version: row.version,
                stamp: row.stamp,
                topic: None,
                directions: Vec::new(),
            };
            Some((info, doc))
        })
        .buffered(super::BATCH)
        .filter_map(std::future::ready)
        .collect::<Vec<_>>()
        .await;
    let (mut evidence, docs): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let guard = || {
        let scope = who.scope.clone();
        let claim = job.clone();
        database(who, move |db| claim.check(db, &scope, now()))
    };
    let groups = if let Some(rev) = job.revision {
        let mut plan = matching::choose(who, rev, &docs, &names).await?;
        let novel = matching::novel(&docs, &plan);
        let local = if let Some(local) = model {
            local.plan(&novel, &names, guard).await?
        } else {
            explicit_projects(&novel, catalog)
        };
        matching::add_new(&mut plan, local, &names);
        plan
    } else {
        model.ok_or(STALE)?.plan(&docs, &names, guard).await?
    };
    for g in groups.groups {
        let key = cluster::product_key(&g.name);
        let mut matches = catalog
            .iter()
            .filter(|p| cluster::product_key(&p.name) == key);
        let destination = matches.next();
        if destination.is_some_and(|p| p.blocked) || matches.next().is_some() {
            continue;
        }
        for row in evidence.iter_mut().filter(|r| g.ids.contains(&r.id)) {
            row.directions = groups.streams.get(&row.id).cloned().unwrap_or_default();
            row.topic = Some(cluster::Topic {
                name: destination.map_or(&g.name, |p| &p.name).clone(),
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

struct Update {
    project: String,
    session: String,
    version: String,
    labels: Option<Vec<String>>,
}

// Suggested directions change as other sessions arrive. They must not cause
// the whole project to be reclassified on every tick. A manual reset clears
// the individual marker; a model change invalidates it via the prefix.
fn member_prefix(model: Option<&planner::Planner>, revision: Option<i64>) -> String {
    if let Some(r) = revision {
        return format!("direction:{r}:");
    }
    model
        .map(|m| m.cache_key(&[]))
        .unwrap_or_else(|| "offline:".into())
}

// Project membership is fixed. Process each project's changes in an isolated
// prompt and never move a session, even when the model suggests another name.
async fn refresh_members(
    who: &Account,
    job: &Claim,
    catalog: &[Project],
    members: Vec<(String, String, Option<String>)>,
    model: Option<&planner::Planner>,
) -> Result<Vec<Update>> {
    let mut result = Vec::new();
    let key = member_prefix(model, job.revision);
    for project in catalog.iter().filter(|p| !p.blocked) {
        let names = available(std::slice::from_ref(project));
        if names.is_empty() {
            continue;
        }
        let mut rows = Vec::new();
        let mut docs = Vec::new();
        for (id, _, seen) in members.iter().filter(|(_, p, _)| p == &project.id) {
            let version = seen.as_deref().and_then(|s| s.strip_prefix(&key));
            let Ok(Ok(Some(row))) =
                timeout(Duration::from_secs(4), history::for_member(id, version)).await
            else {
                continue;
            };
            if row.stamp.is_none() || row.turns.is_empty() {
                continue;
            }
            docs.push(planner::Input::from_history(
                id.clone(),
                &row,
                Some(project.name.clone()),
            ));
            rows.push(row);
        }
        let mut tags = if let Some(rev) = job.revision.filter(|_| !project.streams.is_empty()) {
            matching::choose(who, rev, &docs, &names).await?.streams
        } else if let Some(model) = model {
            model
                .plan(&docs, &names, || {
                    let scope = who.scope.clone();
                    let claim = job.clone();
                    database(who, move |db| claim.check(db, &scope, now()))
                })
                .await?
                .streams
        } else {
            super::Streams::new()
        };
        for (row, doc) in rows.into_iter().zip(docs) {
            let Ok(Some(fresh)) = history::member_recheck(&doc.id).await else {
                continue;
            };
            if fresh.version != row.version || fresh.stamp != row.stamp || fresh.title != row.title
            {
                continue;
            }
            let labels =
                if model.is_some() || (job.revision.is_some() && !project.streams.is_empty()) {
                    tags.remove(&doc.id)
                } else {
                    let input = super::local_document(doc.id.clone(), &row, true);
                    Some(cluster::local_streams(&input, &project.name))
                };
            result.push(Update {
                session: doc.id,
                project: project.id.clone(),
                version: format!("{key}{}", row.version),
                labels,
            });
        }
    }
    Ok(result)
}

async fn scan(
    who: &Account,
    mut job: Claim,
    model: Option<&super::planner::Planner>,
) -> Result<()> {
    let mut listed = history::catalogue(true).await?;
    let ids = job.select(&mut listed);
    let scope = who.scope.clone();
    let (job, catalog, inputs, members) = database(who, move |db| {
        mutate(db, |tx| {
            job.check(tx, &scope, now())?;
            // Advance before RPCs so a slow or corrupt history can't starve the queue.
            tx.execute("UPDATE council_organizer SET cursor=?", [&job.cursor])
                .map_err(storage)?;
            let mut inputs = Vec::new();
            let mut members = Vec::new();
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
                } else if let Some((project, version)) = tx
                    .query_row(
                        "SELECT project_id,version FROM council_memberships
                     LEFT JOIN council_direction_seen ON session=session_id
                     WHERE session_id=?1 AND NOT EXISTS(
                         SELECT 1 FROM council_workstream_manual WHERE session=?1)",
                        [&id],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
                    )
                    .optional()
                    .map_err(storage)?
                {
                    members.push((id, project, version));
                }
            }
            Ok((job, projects(tx)?, inputs, members))
        })
    })
    .await?;
    let (job, rows) = if model.is_some() || job.revision.is_some() {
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
    let refreshed = Box::pin(refresh_members(who, &job, &catalog, members, model)).await?;
    let prefix = member_prefix(model, job.revision);
    let login = who.clone();
    database(who, move |db| {
        mutate(db, |tx| {
            job.check(tx, &login.scope, now())?;
            file(tx, &catalog, checked, &prefix)?;
            for update in refreshed {
                if let Some(tags) = update.labels {
                    workstreams::suggest(tx, &update.project, &update.session, &tags)?;
                }
                tx.execute(
                    "INSERT OR REPLACE INTO council_direction_seen VALUES(?,?)",
                    params![update.session, update.version],
                )
                .map_err(storage)?;
            }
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
            Box::pin(decisions::JOB.scope(
                decisions::Job::Organize(job.token.clone()),
                scan(who, job, configure()?.as_ref()),
            )),
        )
        .await
        .map_err(|_| STORAGE)?,
        Ok(None) => Ok(()),
        Err(e) if e == crate::council::DISABLED => Ok(()),
        Err(e) => Err(e),
    }
}
