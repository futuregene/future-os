//! First visit builds a review list, never memberships. All history and analysis
//! stay local unless the user authorizes model assistance. Only project names,
//! destination and member IDs, and version fences survive a run. Verify visibility
//! again for every page, even after a restart.
mod classify;
mod cluster;
mod global;
pub(super) mod matching;
mod rank;
mod reuse;
mod workspace;
use super::decisions::{self, JOB};
pub(super) use cluster::catch_all;
pub(super) mod organize;
mod planner;
pub(super) use planner::intake;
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
const INITIAL_MINIMUM: usize = 3;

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
        super::persist_wal(&db)?;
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
        CREATE TABLE IF NOT EXISTS council_suggestion_members(
            session TEXT PRIMARY KEY, position INTEGER NOT NULL REFERENCES council_suggestions(position) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS council_suggestion_destinations(
            session TEXT PRIMARY KEY NOT NULL REFERENCES council_suggestion_members(session) ON DELETE CASCADE,
            project TEXT NOT NULL);
        -- Historical name: host-verified exceptions for small review groups,
        -- both registered workspaces and independently supported projects.
        CREATE TABLE IF NOT EXISTS council_small_workspace(
            session TEXT PRIMARY KEY NOT NULL REFERENCES council_suggestion_members(session) ON DELETE CASCADE);
        CREATE INDEX IF NOT EXISTS council_suggestion_positions ON council_suggestion_members(position);
        CREATE TABLE IF NOT EXISTS council_ignored_suggestions(session TEXT PRIMARY KEY NOT NULL);
        CREATE TRIGGER IF NOT EXISTS council_ignored_restore AFTER INSERT ON council_memberships
          BEGIN DELETE FROM council_ignored_suggestions WHERE session=NEW.session_id; END;
        CREATE TRIGGER IF NOT EXISTS council_discovery_off AFTER UPDATE OF enabled ON council_settings
        WHEN NEW.enabled=0 BEGIN
          DELETE FROM council_suggestions;
          UPDATE council_discovery SET generation='', state='new', updated=0, counters='{}';
        END;")
        .map_err(storage)?;
    matching::init(db)?;
    reuse::init(db)
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Counts {
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    total: usize,
    processed: usize,
    messages: usize,
    partial: usize,
    failed: usize,
    excluded: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    eligible: Option<usize>,
    count: usize,
    #[serde(rename = "minNewSessions", skip_serializing_if = "Option::is_none")]
    min_new_sessions: Option<usize>,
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

pub(super) fn chat_home(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT state IN ('ready','skipped') FROM council_discovery WHERE singleton=1",
        [],
        |row| row.get(0),
    )
    .map_err(storage)
}

pub(super) fn summary(db: &Connection) -> Result<Value> {
    Ok(Job::load(db)?.summary())
}

// Confirmation must use the policy of the generation actually reviewed, not
// the current client version or a threshold supplied in its request.
pub(super) fn minimum(db: &Connection, generation: &str) -> Result<usize> {
    let job = Job::load(db)?;
    if job.generation != generation {
        return Err("COUNCIL_STALE".into());
    }
    Ok(job.counts.min_new_sessions.unwrap_or(1))
}

#[cfg(test)]
fn begin(db: &mut Connection, action: &str, expected: &str) -> Result<Option<String>> {
    begin_for(db, action, expected, None)
}
#[cfg(test)]
fn begin_for(
    db: &mut Connection,
    action: &str,
    expected: &str,
    target: Option<(String, i64)>,
) -> Result<Option<String>> {
    begin_scan(db, action, expected, target, None)
}

#[cfg(test)]
fn begin_scan(
    db: &mut Connection,
    action: &str,
    expected: &str,
    target: Option<(String, i64)>,
    grant: Option<i64>,
) -> Result<Option<String>> {
    begin_scan_with(db, action, expected, target, grant, |_, id| Ok(id))
}

fn begin_scan_with<T>(
    db: &mut Connection,
    action: &str,
    expected: &str,
    target: Option<(String, i64)>,
    grant: Option<i64>,
    acknowledge: impl FnOnce(&Connection, String) -> Result<T>,
) -> Result<Option<T>> {
    mutate(db, |tx| {
        require_enabled(tx)?;
        if let Some(revision) = grant {
            if target.is_some()
                || !matches!(action, "start" | "restart")
                || super::consent(tx)? != Some(revision)
            {
                return Err(super::CONFLICT.into());
            }
        }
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
        // A new generation immediately fences old confirmations. Keep only
        // a validated global review for a possible exact-input replay.
        if grant.is_none()
            || current.state != "ready"
            || !matches!(
                current.counts.method.as_deref(),
                Some("defaultModel" | "reused")
            )
        {
            tx.execute("DELETE FROM council_suggestions", [])
                .map_err(storage)?;
        }
        // A retry must not lose the startup policy. Refreshing the general
        // review replaces old suggestions, including those from pre-upgrade
        // scans. An explicit search for one project is always an append.
        let initial = target.is_none()
            && (action == "start"
                || (action == "restart"
                    && current.target.is_none()
                    && (current.state == "ready" || current.counts.min_new_sessions.is_some())));
        let counters = if initial || grant.is_some() {
            json!({"minNewSessions":INITIAL_MINIMUM})
        } else {
            json!({})
        };
        tx.execute(
            "UPDATE council_discovery SET generation=?1,state=?2,updated=?3,counters=?4",
            params![id, state, now(), counters.to_string()],
        )
        .map_err(storage)?;
        if let Some((project, revision)) = target {
            matching::set(tx, &id, &project, revision)?;
        }
        if state == "running" {
            return acknowledge(tx, id).map(Some);
        }
        Ok(None)
    })
}

fn checkpoint(db: &Connection, generation: &str, counts: &Counts, state: &str) -> Result<()> {
    require_enabled(db)?;
    if db
        .execute(
            "UPDATE council_discovery SET state=?1,updated=?2,counters=json_patch(counters,?3)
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
        .prepare("SELECT session_id FROM council_memberships UNION ALL SELECT session FROM council_ignored_suggestions WHERE NOT EXISTS(SELECT 1 FROM council_find)")
        .map_err(storage)?;
    let rows = q.query_map([], |r| r.get(0)).map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

type Members = Vec<(String, String)>;
struct Suggestion {
    name: String,
    destination: Option<String>,
    members: Members,
    small_workspace: bool,
}

#[cfg(test)]
fn publish(
    db: &mut Connection,
    generation: &str,
    counts: Counts,
    plan: planner::Plan,
    versions: HashMap<String, String>,
) -> Result<()> {
    publish_review(
        db,
        generation,
        counts,
        plan,
        Inventory {
            versions,
            ..Default::default()
        },
        HashMap::new(),
        None,
    )
}

fn publish_review(
    db: &mut Connection,
    generation: &str,
    mut counts: Counts,
    plan: planner::Plan,
    inventory: Inventory,
    labels: HashMap<String, String>,
    publication: Option<global::Publication>,
) -> Result<()> {
    let mut versions = inventory.versions;
    let evidence = rank::Evidence::new(&inventory.docs, &plan.groups, publication.is_some());
    mutate(db, |tx| {
        let targeted = matching::name(tx)?.is_some();
        if let Some(global) = &publication {
            global.catalog.validate(tx)?;
        }
        tx.execute("DELETE FROM council_suggestions", [])
            .map_err(storage)?;
        tx.execute("DELETE FROM council_discovery_key", [])
            .map_err(storage)?;
        let min = minimum(tx, generation)?;
        let mut seen = assigned(tx)?;
        versions.retain(|id, _| !seen.contains(id));
        let mut groups = plan.groups;
        groups.retain(|g| !catch_all(&g.name));
        for group in &mut groups {
            group.ids.retain(|id| seen.insert(id.clone()));
        }
        let projects = super::ledger::membership(tx)?;
        let projects = super::items(&projects, "projects")?;
        let mut small = HashSet::new();
        if !targeted {
            small = workspace::recover(&mut groups, projects, labels, &versions, min, &evidence);
        }
        let mut insert = tx
            .prepare("INSERT INTO council_suggestions(position,name,members) VALUES(?1,?2,?3)")
            .map_err(storage)?;
        for group in groups {
            let project = destination(projects, &group.name);
            let pinned = publication
                .as_ref()
                .and_then(|p| p.catalog.ids.get(&group.name));
            if publication.is_some()
                && project.and_then(|p| p["id"].as_str()) != pinned.map(String::as_str)
            {
                return Err("COUNCIL_STALE".into());
            }
            if project.is_none() && !cluster::review_label(&group.name) {
                continue;
            }
            let members: Members = group
                .ids
                .into_iter()
                .map(|id| {
                    let version = versions.remove(&id).ok_or(STORAGE)?;
                    Ok((id, version))
                })
                .collect::<Result<_>>()?;
            // Any page might be confirmed first. Borrow from the penultimate
            // batch rather than leaving a tail too small to confirm on its own.
            let mut remaining = members.as_slice();
            while !remaining.is_empty() {
                let max = super::create::MAX_MEMBERS;
                let n = if remaining.len() > max {
                    max.min(remaining.len() - min)
                } else {
                    remaining.len()
                };
                let (chunk, rest) = remaining.split_at(n);
                remaining = rest;
                insert
                    .execute(params![
                        counts.count as i64,
                        group.name,
                        json!(chunk).to_string()
                    ])
                    .map_err(storage)?;
                for (id, _) in chunk {
                    tx.execute(
                        "INSERT INTO council_suggestion_members VALUES(?,?)",
                        params![id, counts.count as i64],
                    )
                    .map_err(storage)?;
                    if let Some(project) = pinned {
                        tx.execute(
                            "INSERT INTO council_suggestion_destinations VALUES(?,?)",
                            params![id, project],
                        )
                        .map_err(storage)?;
                    }
                    if small.contains(id) {
                        tx.execute("INSERT INTO council_small_workspace VALUES(?)", [id])
                            .map_err(storage)?;
                    }
                }
                counts.count += 1;
            }
        }
        organize::reset_deferred(tx)?;
        if min > 1 {
            for (id, version) in versions {
                organize::defer(tx, &id, &version)?;
            }
        }
        if let Some(key) = publication.and_then(|p| p.fingerprint).filter(|_| {
            counts.count > 0
                && counts.failed == 0
                && matches!(counts.method.as_deref(), Some("defaultModel" | "reused"))
        }) {
            tx.execute("INSERT INTO council_discovery_key VALUES(1,?)", [key])
                .map_err(storage)?;
        }
        checkpoint(tx, generation, &counts, "ready")
    })
}

fn destination<'a>(projects: &'a [Value], name: &str) -> Option<&'a Value> {
    let key = name.trim().to_lowercase();
    let mut matching = projects.iter().filter(|p| {
        p["name"]
            .as_str()
            .is_some_and(|v| v.trim().to_lowercase() == key)
    });
    let project = matching.next()?;
    (matching.next().is_none() && project["paused"] == false).then_some(project)
}

// Called inside the confirmation transaction after the provisional assignment.
// For an append, check the actual new owner, not just the displayed spelling.
pub(super) fn check_suggestion(
    db: &Connection,
    generation: &str,
    id: &str,
    target: Option<&str>,
) -> Result<()> {
    let name: String = db
        .query_row(
            "SELECT g.name FROM council_suggestion_members s
         JOIN council_suggestions g ON g.position=s.position
         JOIN council_discovery d ON d.singleton=1
         LEFT JOIN council_suggestion_destinations t ON t.session=s.session
         WHERE d.state='ready' AND d.generation=? AND s.session=?
           AND (t.project IS NULL OR EXISTS(SELECT 1 FROM council_memberships m
                WHERE m.session_id=s.session AND m.project_id=t.project))",
            params![generation, id],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?
        .ok_or("COUNCIL_STALE")?;
    // Names of new projects are editable. An append, however, is valid only
    // for the specific suggested destination the user reviewed.
    if catch_all(&name)
        || target.is_some_and(|t| t.trim().to_lowercase() != name.trim().to_lowercase())
    {
        return Err("COUNCIL_STALE".into());
    }
    Ok(())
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

fn local_plan(docs: Vec<cluster::Document>, known: &HashSet<String>) -> planner::Plan {
    let features = docs.into_iter().map(cluster::extract).collect();
    planner::Plan {
        groups: cluster::overview(features, known),
    }
}

#[derive(Clone, Copy)]
struct Grant {
    revision: i64,
    history: bool,
}

async fn scan(who: &Account, generation: &str, grant: Option<Grant>) -> Result<()> {
    let model = if grant.is_none() {
        planner::Planner::configured()?
    } else {
        None
    };
    collect(who, generation, model, grant).await
}

struct Review {
    existing: Vec<planner::Target>,
    reserved: HashSet<String>,
    target: Option<String>,
    revision: Option<i64>,
}

#[derive(Default)]
struct Inventory {
    docs: Vec<planner::Input>,
    truncated: HashSet<String>,
    versions: HashMap<String, String>,
}

impl Inventory {
    fn add(&mut self, id: &str, row: history::Read) {
        // An assignment revision is fenced to an idle, complete row even when
        // no new prompt may be sent (e.g. unrestricted historical sessions).
        if row.assign.is_none() {
            return;
        }
        let (doc, more) = planner::Input::overview(id.to_owned(), &row);
        if more {
            self.truncated.insert(id.to_owned());
        }
        self.docs.push(doc);
        self.versions.insert(id.to_owned(), row.version);
    }

    async fn plan(
        self,
        who: &Account,
        generation: &str,
        counts: &Counts,
        model: Option<planner::Planner>,
        review: Review,
    ) -> Result<(planner::Plan, Self)> {
        let Self {
            docs: inventory,
            truncated,
            versions,
        } = self;
        let Review {
            existing,
            target,
            revision,
            reserved,
        } = review;
        // Freeze the comparison set *before* making any assignment. The first
        // batch sees products found at the end of history, and model output never
        // becomes evidence for the next batch. No assistant or raw path survives.
        let focus = target.clone();
        let (inventory, mut baseline, reserved) = crate::runtime::run_blocking(move || {
            let docs = inventory.iter().map(matching::offline).collect();
            let local = match focus {
                Some(name) => matching::local(docs, &name),
                None => local_plan(docs, &reserved),
            };
            (inventory, local, reserved)
        })
        .await
        .map_err(|_| STORAGE)?;
        let mut plan = planner::Plan::default();
        if model.is_none() && revision.is_none() {
            plan = baseline;
        } else {
            let names = if target.is_some() {
                existing.clone()
            } else {
                matching::catalog(&existing, reserved, &baseline)
            };
            let mut offline = false;
            for window in inventory.chunks(planner::BATCH) {
                progress(who, generation, counts).await?;
                let mut selected = planner::Plan::default();
                if let Some(revision) = revision.filter(|_| !offline) {
                    match JOB
                        .scope(
                            decisions::Job::Discovery(generation.to_owned()),
                            matching::choose(who, revision, window, &names),
                        )
                        .await
                    {
                        Ok(votes) => selected = votes,
                        // Keep locally evidenced *new* suggestions on an outage or
                        // exhausted daily budget. Never substitute an existing
                        // destination, bypass revocation or bill more batches.
                        Err(e) if e == "COUNCIL_DECIDER_UNAVAILABLE" && target.is_none() => {
                            offline = true
                        }
                        Err(e) => return Err(e),
                    }
                }
                // Targeted abstention is final. A local model may propose a new
                // project, but may never reverse a refusal to append to a real one.
                if let Some(model) = model
                    .as_ref()
                    .filter(|_| target.is_none() || revision.is_none())
                {
                    let mut novel = matching::novel(window, &selected);
                    for doc in novel.iter_mut().filter(|doc| truncated.contains(&doc.id)) {
                        // Keep tool reads intact without holding every 48 KiB
                        // sample. Reopen only the current local model's window.
                        progress(who, generation, counts).await?;
                        let row = timeout(Duration::from_secs(45), history::read(&doc.id))
                            .await
                            .map_err(|_| STORAGE)??
                            .ok_or("COUNCIL_STALE")?;
                        let expected = versions.get(&doc.id);
                        let unchanged = expected.is_some_and(|version| {
                            if version.starts_with("live_") {
                                row.live == *version
                            } else {
                                row.version == *version
                            }
                        });
                        if row.assign.is_none() || !unchanged {
                            return Err("COUNCIL_STALE".into());
                        }
                        doc.turns = row.turns;
                    }
                    let local = model
                        .plan(&novel, &names, || progress(who, generation, counts))
                        .await?;
                    if revision.is_some() {
                        matching::add_new(&mut selected, local, &existing);
                    } else {
                        selected = local;
                    }
                }
                planner::merge(&mut plan.groups, selected.groups);
            }
            if (model.is_none() || offline) && target.is_none() {
                // Weak votes may fall back to a *new* review group. Keep the
                // original global grouping, not a re-cluster of just the misses.
                let chosen = plan
                    .groups
                    .iter()
                    .flat_map(|g| &g.ids)
                    .collect::<HashSet<_>>();
                for group in &mut baseline.groups {
                    group.ids.retain(|id| !chosen.contains(id));
                }
                baseline.groups.retain(|g| !g.ids.is_empty());
                matching::add_new(&mut plan, baseline, &existing);
            }
        }
        reuse_names(&mut plan.groups, &existing);
        matching::restrict(&mut plan, target.as_deref());
        Ok((
            plan,
            Self {
                docs: inventory,
                truncated,
                versions,
            },
        ))
    }
}

#[cfg(test)]
async fn scan_with(who: &Account, generation: &str, model: Option<planner::Planner>) -> Result<()> {
    collect(who, generation, model, None).await
}

async fn collect(
    who: &Account,
    generation: &str,
    model: Option<planner::Planner>,
    grant: Option<Grant>,
) -> Result<()> {
    // Capture the effective default before reading history. Never change the
    // recipient mid-scan, even when the user edits Settings on another device.
    let selected = if grant.is_some() {
        global::selected_model().await
    } else {
        None
    };
    let ids = timeout(Duration::from_secs(30), history::ids())
        .await
        .map_err(|_| STORAGE)??;
    let mut counts = Counts {
        total: ids.len(),
        eligible: Some(0),
        ..Counts::default()
    };
    let (owned, review, mut samples) = database(who, move |db| {
        let tx = db.transaction().map_err(storage)?;
        if let Some(grant) = grant {
            // Only an explicitly disclosed scan can use existing members as
            // evidence. A legacy names-only client has no such authority.
            let samples = grant
                .history
                .then(|| global::Sampler::read(&tx))
                .transpose()?;
            return Ok((assigned(&tx)?, None, samples));
        }
        let target = matching::name(&tx)?;
        let existing = organize::targets(&tx, target.as_deref())?;
        let mut q = tx
            .prepare("SELECT name FROM council_projects")
            .map_err(storage)?;
        let reserved = q
            .query_map([], |r| Ok(cluster::product_key(&r.get::<_, String>(0)?)))
            .map_err(storage)?
            .collect::<rusqlite::Result<HashSet<_>>>()
            .map_err(storage)?;
        Ok((
            assigned(&tx)?,
            Some(Review {
                existing,
                target,
                revision: super::consent(&tx)?,
                reserved,
            }),
            None,
        ))
    })
    .await?;
    let active = if review.as_ref().is_none_or(|review| review.target.is_none()) {
        crate::runtime::run_blocking(workspace::active)
            .await
            .map_err(|_| STORAGE)?
    } else {
        HashSet::new()
    };
    let mut labels = HashMap::new();
    let mut inventory = Inventory::default();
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
                    if !owned.contains(id) {
                        if let Some(label) = workspace::candidate(&row, &active) {
                            labels.insert(id.clone(), label);
                        }
                        inventory.add(id, row);
                        counts.eligible = Some(inventory.docs.len());
                    } else if let Some(pool) = &mut samples {
                        pool.consider(id, &row);
                    }
                }
                Ok(Ok(_)) => counts.excluded += 1,
                _ => counts.failed += 1,
            }
        }
    }
    progress(who, generation, &counts).await?;
    if counts.failed > 0 && counts.failed + counts.excluded == counts.total {
        return Err(STORAGE.into());
    }
    let mut publication = None;
    let (plan, inventory) = if let Some(Grant { revision, .. }) = grant {
        // Someone may have filed or dismissed a chat while history was being
        // read. Recheck ownership in the same snapshot as the destinations,
        // before fingerprinting or sending any excerpts.
        let (catalog, claimed) = database(who, move |db| {
            let tx = db.transaction().map_err(storage)?;
            let mut catalog = global::Catalog::read(&tx)?;
            if let Some(pool) = samples {
                pool.finish(&mut catalog);
            }
            Ok((catalog, assigned(&tx)?))
        })
        .await?;
        inventory.docs.retain(|doc| !claimed.contains(&doc.id));
        inventory.versions.retain(|id, _| !claimed.contains(id));
        counts.eligible = Some(inventory.docs.len());
        let review = catalog.review();
        let mut fingerprint = None;
        if let Some(model) = selected.as_deref().filter(|_| counts.failed == 0) {
            let key = reuse::key(&who.scope, revision, model, &inventory, &catalog);
            global::check(who, generation, revision, &catalog.examples).await?;
            let cached = reuse::lookup(who, generation, key.clone()).await?;
            fingerprint = Some(key);
            if let Some(plan) = cached {
                counts.method = Some("reused".into());
                let generation = generation.to_owned();
                return database(who, move |db| {
                    publish_review(
                        db,
                        &generation,
                        counts,
                        plan,
                        inventory,
                        labels,
                        Some(global::Publication {
                            catalog,
                            fingerprint,
                        }),
                    )
                })
                .await;
            }
        }
        let (plan, method) = global::discover(
            who,
            generation,
            revision,
            selected.as_deref(),
            &inventory.docs,
            review,
            &catalog.examples,
        )
        .await?;
        if method == "defaultModel" {
            publication = Some(global::Publication {
                catalog,
                fingerprint,
            });
        }
        counts.method = Some(method.into());
        (plan, inventory)
    } else {
        inventory
            .plan(who, generation, &counts, model, review.ok_or(STORAGE)?)
            .await?
    };
    let generation = generation.to_owned();
    database(who, move |db| {
        publish_review(
            db,
            &generation,
            counts,
            plan,
            inventory,
            labels,
            publication,
        )
    })
    .await
}

async fn run(who: Account, generation: String, grant: Option<Grant>) {
    if scan(&who, &generation, grant).await.is_err() {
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
        let mut q = tx.prepare("SELECT name,members,EXISTS(
            SELECT 1 FROM council_suggestion_members s JOIN council_small_workspace w USING(session)
            WHERE s.position=g.position), (SELECT t.project FROM council_suggestion_members s
            JOIN council_suggestion_destinations t USING(session) WHERE s.position=g.position LIMIT 1)
            FROM council_suggestions g WHERE position>=? ORDER BY position LIMIT ?").map_err(storage)?;
        let mut rows = q
            .query(params![offset as i64, PAGE as i64])
            .map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            let members: String = row.get(1).map_err(storage)?;
            let name: String = row.get(0).map_err(storage)?;
            if catch_all(&name) {
                continue;
            }
            groups.push(Suggestion {
                name,
                small_workspace: row.get(2).map_err(storage)?,
                destination: row.get(3).map_err(storage)?,
                members: serde_json::from_str(&members).map_err(|_| STORAGE)?,
            });
        }
    }
    Ok((job, groups))
}

async fn verify(group: Suggestion) -> Option<(String, Vec<Value>, bool, Option<String>)> {
    let mut sessions = Vec::new();
    for (id, expected) in group.members {
        let (title, stamp, assign, version) =
            history::verify_member(&id, &expected).await.ok()??;
        if version != expected {
            return None;
        }
        let mut row = json!({"id":id,"title":title,"cwd":"","updatedAtMs":0,"status":"unknown"});
        if let Some(stamp) = stamp {
            row["submitStamp"] = stamp.into();
        }
        if let Some(stamp) = assign {
            row["assignStamp"] = stamp.into();
        }
        sessions.push(row);
    }
    Some((
        group.name,
        sessions,
        group.small_workspace,
        group.destination,
    ))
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
    // Neither a vendor-specific grant nor an older summaries-only confirmation
    // covers the expanded input. Require the new disclosure on the same click.
    if req.get("flashRevision").is_some() {
        return Err(INVALID.into());
    }
    let grant = match (
        req.get("discoveryRevision"),
        req.get("includeProjectNames"),
        req.get("includeProjectHistory"),
    ) {
        (None, None, None) => None,
        (Some(value), Some(Value::Bool(true)), history @ (None | Some(Value::Bool(true))))
            if matches!(action.as_str(), "start" | "restart") && target.is_none() && index == 0 =>
        {
            Some(Grant {
                revision: value.as_i64().filter(|r| *r > 0).ok_or(INVALID)?,
                history: history.is_some(),
            })
        }
        _ => return Err(INVALID.into()),
    };
    if action != "poll" {
        // A fresh scan has no groups to verify yet. Build its initial page and
        // page epoch inside the admitting transaction instead of reopening the
        // database right after the worker is spawned: that reopen races the
        // worker's own WAL setup while the admitting connection closes. A
        // failed acknowledgement also rolls the new generation back instead of
        // consuming it.
        let scope = who.scope.clone();
        if let Some((generation, result)) = database(&who, move |db| {
            begin_scan_with(
                db,
                &action,
                &expected,
                target,
                grant.map(|g| g.revision),
                |tx, id| {
                    let mut result = status(&scope, true);
                    result["discovery"] = summary(tx)?;
                    result["discovery"]["page"] = json!(index);
                    if !local {
                        result["_councilPageEpoch"] = page_epoch(tx)?.into();
                    }
                    Ok((id, result))
                },
            )
        })
        .await?
        {
            crate::runtime::spawn(run(who.clone(), generation, grant));
            who.check()?;
            return Ok(result);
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
                    "SELECT EXISTS(SELECT 1 FROM council_suggestion_members)",
                    [],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            for item in checked {
                let Some((name, mut members, small_workspace, pinned)) = item else {
                    stale += 1;
                    continue;
                };
                members.retain(|s| {
                    (s["submitStamp"].is_string() || s["assignStamp"].is_string())
                        && !owned.contains(s["id"].as_str().unwrap_or_default())
                });
                if members.is_empty() {
                    continue;
                }
                binding::project(&tx, &mut members)?;
                let mut suggestion = json!({"name":name,"sessions":members});
                let project = destination(projects, &name).filter(|_| has_plan);
                if pinned
                    .as_ref()
                    .is_some_and(|id| project.is_none_or(|p| p["id"] != *id))
                {
                    // Never transform a stale append into a create or a same-name replacement.
                    stale += 1;
                    continue;
                }
                if let Some(project) = project {
                    suggestion["projectId"] = project["id"].clone();
                    suggestion["projectRevision"] = project["revision"].clone();
                } else if small_workspace {
                    suggestion["minNewSessions"] = json!(1);
                } else if members.len() < job.counts.min_new_sessions.unwrap_or(1) {
                    // Some sessions may have been claimed since publication.
                    stale += 1;
                    continue;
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
