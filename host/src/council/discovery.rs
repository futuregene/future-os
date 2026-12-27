//! First visit builds a review list, never memberships. All history and analysis
//! stay local unless the user opts into Future Decider. Only suggested labels and version fences
//! survive a run. Verify visibility again for every page, even after a restart.
mod classify;
mod cluster;
pub(super) mod matching;
use super::decisions::{self, JOB};
pub(super) mod organize;
mod planner;
#[cfg(test)]
mod tests;

use super::{
    account::Account, binding, gateway::history, mutate, now, page_epoch, require_enabled, status,
    storage, Result, INVALID, STORAGE,
};
use futures::{stream, StreamExt};
use rusqlite::{params, Connection, OptionalExtension};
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
pub(super) async fn database<T: Send + 'static>(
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
        CREATE TABLE IF NOT EXISTS council_suggested_streams(
            session TEXT PRIMARY KEY, position INTEGER NOT NULL REFERENCES council_suggestions(position) ON DELETE CASCADE,
            names TEXT NOT NULL);
        CREATE TRIGGER IF NOT EXISTS council_discovery_off AFTER UPDATE OF enabled ON council_settings
        WHEN NEW.enabled=0 BEGIN
          DELETE FROM council_suggestions;
          UPDATE council_discovery SET generation='', state='new', updated=0, counters='{}';
        END;")
        .map_err(storage)?;
    matching::init(db)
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
    target: Option<String>,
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
            target: matching::target(db)?,
            counts: serde_json::from_str(&counts).map_err(|_| STORAGE)?,
        })
    }

    fn summary(&self) -> Value {
        let mut data = json!(self.counts);
        if let Some(target) = &self.target {
            data["targetId"] = json!(target);
        }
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

#[cfg(test)]
fn begin(db: &mut Connection, action: &str, expected: &str) -> Result<Option<String>> {
    begin_for(db, action, expected, None)
}
fn begin_for(
    db: &mut Connection,
    action: &str,
    expected: &str,
    target: Option<(String, i64)>,
) -> Result<Option<String>> {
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
        if let Some((project, revision)) = target {
            matching::set(tx, &id, &project, revision)?;
        }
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

type Streams = HashMap<String, Vec<String>>;

fn publish(
    db: &mut Connection,
    generation: &str,
    mut counts: Counts,
    plan: planner::Plan,
    versions: HashMap<String, String>,
) -> Result<()> {
    mutate(db, |tx| {
        matching::name(tx)?;
        let owned = assigned(tx)?;
        let mut insert = tx
            .prepare("INSERT INTO council_suggestions(position,name,members) VALUES(?1,?2,?3)")
            .map_err(storage)?;
        for group in plan.groups {
            let members: Members = group
                .ids
                .into_iter()
                .filter(|id| !owned.contains(id))
                .map(|id| {
                    let version = versions.get(&id).ok_or(STORAGE)?.clone();
                    Ok((id, version))
                })
                .collect::<Result<_>>()?;
            // A confirmation batch is not a new project. Following pages can
            // append to the project established by an earlier confirmation.
            for chunk in members.chunks(super::create::MAX_MEMBERS) {
                insert
                    .execute(params![
                        counts.count as i64,
                        group.name,
                        json!(chunk).to_string()
                    ])
                    .map_err(storage)?;
                for (id, _) in chunk {
                    let tags = plan.streams.get(id).map(Vec::as_slice).unwrap_or_default();
                    tx.execute(
                        "INSERT INTO council_suggested_streams VALUES(?,?,?)",
                        params![id, counts.count as i64, json!(tags).to_string()],
                    )
                    .map_err(storage)?;
                }
                counts.count += 1;
            }
        }
        checkpoint(tx, generation, &counts, "ready")
    })
}

// Never accept suggested labels from the client. Verify that this session
// was in the generation the user reviewed; stamps protect the actual turn.
pub(super) fn suggested(
    db: &Connection,
    generation: &str,
    id: &str,
    target: Option<&str>,
) -> Result<Vec<String>> {
    let (raw, name): (String, String) = db
        .query_row(
            "SELECT s.names, g.name FROM council_suggested_streams s
         JOIN council_suggestions g ON g.position=s.position
         JOIN council_discovery d ON d.singleton=1
         WHERE d.state='ready' AND d.generation=? AND s.session=?",
            params![generation, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(storage)?
        .ok_or("COUNCIL_STALE")?;
    // Names of new projects are editable. An append, however, is valid only
    // for the specific suggested destination the user reviewed.
    if target.is_some_and(|t| t.trim().to_lowercase() != name.trim().to_lowercase()) {
        return Err("COUNCIL_STALE".into());
    }
    serde_json::from_str(&raw).map_err(|_| STORAGE.into())
}

fn local_document(id: String, row: &history::Read, revisit: bool) -> cluster::Document {
    let mut user = row.turns[..row.turns.len().min(2)].join("\n");
    if revisit && row.turns.len() > 2 {
        user.push('\n');
        user.push_str(row.turns.last().unwrap());
    }
    cluster::Document {
        id,
        title: history::clean_label(&row.title),
        cwd: row.cwd.clone(),
        user,
    }
}

// Prefer the unique spelling already used by the owner (e.g. FutureOS
// instead of its folder future-os). Never choose between ambiguous targets.
fn reuse_names(groups: &mut [cluster::Group], existing: &[planner::Target]) {
    for group in groups {
        let key = cluster::product_key(&group.name);
        let mut matches = existing
            .iter()
            .filter(|p| cluster::product_key(&p.name) == key);
        if let (Some(p), None) = (matches.next(), matches.next()) {
            group.name.clone_from(&p.name);
        }
    }
}

fn local_plan(docs: Vec<cluster::Document>) -> planner::Plan {
    let mut streams = Streams::new();
    let features = docs
        .into_iter()
        .map(|doc| {
            let product = cluster::workspace(&doc.cwd).unwrap_or_default();
            streams.insert(doc.id.clone(), cluster::local_streams(&doc, &product));
            cluster::extract(doc)
        })
        .collect();
    let groups = cluster::group(features);
    planner::Plan { groups, streams }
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
    let mut plan = planner::Plan::default();
    let (existing, target, revision) = database(who, |db| {
        let tx = db.transaction().map_err(storage)?;
        let target = matching::name(&tx)?;
        let existing = organize::targets(&tx, target.as_deref())?;
        Ok((existing, target, super::consent(&tx)?))
    })
    .await?;
    let guided = model.is_some() || revision.is_some();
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
                Ok(Ok(Some(row))) if !row.turns.is_empty() => {
                    counts.messages += row.messages;
                    counts.partial += usize::from(row.partial);
                    if owned.contains(id) || (target.is_some() && row.stamp.is_none()) {
                        continue;
                    }
                    if guided {
                        window.push(planner::Input::from_history(id.clone(), &row, None));
                    } else {
                        docs.push(local_document(id.clone(), &row, false));
                    }
                    versions.insert(id.clone(), row.version);
                }
                Ok(Ok(_)) => counts.excluded += 1,
                _ => counts.failed += 1,
            }
        }
        if guided
            && (counts.processed == counts.total || counts.processed.is_multiple_of(planner::BATCH))
        {
            let mut names = plan.targets(&existing);
            // A new account has no options to choose from. Seed the very
            // first comparison with local candidates, never persisted as
            // real projects without review. Do not expand a targeted search.
            if revision.is_some() && names.is_empty() && target.is_none() && model.is_none() {
                let seed = local_plan(window.iter().map(matching::offline).collect());
                names = seed.targets(&[]);
                names.retain(|p| p.name != "未命名项目");
            }
            let mut selected = planner::Plan::default();
            if let Some(revision) = revision {
                progress(who, generation, &counts).await?;
                selected = JOB
                    .scope(
                        decisions::Job::Discovery(generation.to_owned()),
                        matching::choose(who, revision, &window, &names),
                    )
                    .await?;
                window = matching::novel(&window, &selected);
            }
            // A targeted scan never turns an abstention into a positive. A
            // general scan may still discover genuinely new projects locally.
            if target.is_none() || revision.is_none() {
                if let Some(planner) = &model {
                    let local = planner
                        .plan(&window, &names, || progress(who, generation, &counts))
                        .await?;
                    if revision.is_some() {
                        matching::add_new(&mut selected, local, &names);
                    } else {
                        selected = local;
                    }
                } else {
                    docs.extend(window.iter().map(matching::offline));
                }
            }
            planner::merge(&mut plan.groups, selected.groups);
            plan.streams.extend(selected.streams);
            window.clear();
        }
    }
    progress(who, generation, &counts).await?;
    if counts.failed > 0 && counts.failed + counts.excluded == counts.total {
        return Err(STORAGE.into());
    }
    if !docs.is_empty() {
        let focus = target.clone();
        let local = crate::runtime::run_blocking(move || match focus {
            Some(name) => matching::local(docs, &name),
            None => local_plan(docs),
        })
        .await
        .map_err(|_| STORAGE)?;
        if revision.is_some() {
            matching::add_new(&mut plan, local, &existing);
        } else {
            plan = local;
        }
    }
    reuse_names(&mut plan.groups, &existing);
    matching::restrict(&mut plan, target.as_deref());
    let generation = generation.to_owned();
    database(who, move |db| {
        publish(db, &generation, counts, plan, versions)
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
    let target = matching::parse(&req)?;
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
        if let Some(generation) =
            database(&who, move |db| begin_for(db, &action, &expected, target)).await?
        {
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
            let projects = super::ledger::membership(&tx)?;
            let projects = super::items(&projects, "projects")?;
            let has_plan: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM council_suggested_streams)",
                    [],
                    |r| r.get(0),
                )
                .map_err(storage)?;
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
                let mut tags = std::collections::BTreeSet::new();
                for member in &members {
                    // Legacy suggestions may predate direction metadata.
                    let id = super::field(member, "id")?;
                    if let Some(raw) = tx
                        .query_row(
                            "SELECT names FROM council_suggested_streams WHERE session=?",
                            [id],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                        .map_err(storage)?
                    {
                        tags.extend(
                            serde_json::from_str::<Vec<String>>(&raw).map_err(|_| STORAGE)?,
                        );
                    }
                }
                let mut suggestion = json!({"name":name,"sessions":members,"workstreams":tags});
                let matches: Vec<_> = projects
                    .iter()
                    .filter(|p| {
                        has_plan
                            && p["name"].as_str().is_some_and(|v| {
                                v.trim().to_lowercase() == name.trim().to_lowercase()
                            })
                    })
                    .collect();
                if let [project] = matches.as_slice() {
                    suggestion["projectId"] = project["id"].clone();
                    suggestion["projectRevision"] = project["revision"].clone();
                }
                if job
                    .target
                    .as_ref()
                    .is_some_and(|id| suggestion["projectId"] != *id)
                {
                    stale += 1;
                    continue;
                }
                if has_plan {
                    suggestion["generation"] = job.generation.clone().into();
                }
                suggestions.push(suggestion);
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
