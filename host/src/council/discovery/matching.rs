//! Matching against existing projects is a different question from inventing
//! a name. A narrow search must never create an alternative folder or move an
//! already-owned conversation, even if the destination is removed mid-scan.
use super::{cluster, history, planner, Account, Result, INVALID};
use crate::council::{field, storage, CONFLICT};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

#[cfg(test)]
mod tests;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS council_find(
        generation TEXT PRIMARY KEY,target TEXT NOT NULL,revision INTEGER NOT NULL);
        CREATE TRIGGER IF NOT EXISTS council_find_reset AFTER UPDATE OF generation ON council_discovery
            WHEN NEW.generation<>OLD.generation BEGIN DELETE FROM council_find; END;
        CREATE TRIGGER IF NOT EXISTS council_find_delete AFTER DELETE ON council_projects
            WHEN EXISTS(SELECT 1 FROM council_find WHERE target=OLD.id) BEGIN
            DELETE FROM council_suggestions; DELETE FROM council_find;
            UPDATE council_discovery SET generation=hex(randomblob(16)),state='ready',counters='{}'; END;
        CREATE TRIGGER IF NOT EXISTS council_find_edit AFTER UPDATE OF name,description,goal,paused ON council_projects
            WHEN EXISTS(SELECT 1 FROM council_find WHERE target=NEW.id) BEGIN
            DELETE FROM council_suggestions; DELETE FROM council_find;
            UPDATE council_discovery SET generation=hex(randomblob(16)),state='ready',counters='{}'; END;")
        .map_err(storage)
}

pub(super) fn parse(req: &Value) -> Result<Option<(String, i64)>> {
    if req.get("projectId").is_none() && req.get("projectRevision").is_none() {
        return Ok(None);
    }
    if req["action"] != "restart" {
        return Err(INVALID.into());
    }
    Ok(Some((
        field(req, "projectId")?.to_string(),
        req["projectRevision"].as_i64().ok_or(INVALID)?,
    )))
}

pub(super) fn set(db: &Connection, generation: &str, target: &str, revision: i64) -> Result<()> {
    let accepted=db.execute(
        "INSERT INTO council_find SELECT ?1,id,revision FROM council_projects p
         WHERE id=?2 AND revision=?3 AND paused=0
           AND NOT EXISTS(SELECT 1 FROM council_projects WHERE id<>p.id AND name=p.name COLLATE NOCASE)",
        params![generation,target,revision],
    ).map_err(storage)?;
    if accepted != 1 {
        return Err(CONFLICT.into());
    }
    Ok(())
}

pub(in crate::council) fn target(db: &Connection) -> Result<Option<String>> {
    db.query_row(
        "SELECT target FROM council_find JOIN council_discovery USING(generation)",
        [],
        |r| r.get(0),
    )
    .optional()
    .map_err(storage)
}

// Invalidate a running scan on project changes. After publication, the user's
// own confirmations legitimately advance the revision with every batch.
pub(super) fn name(db: &Connection) -> Result<Option<String>> {
    let row = db
        .query_row(
            "SELECT p.name,p.paused=0 AND p.revision=f.revision FROM council_find f
        JOIN council_discovery USING(generation) JOIN council_projects p ON p.id=f.target",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()
        .map_err(storage)?;
    match row {
        None => Ok(None),
        Some((name, true)) => Ok(Some(name)),
        _ => Err(CONFLICT.into()),
    }
}

pub(super) fn restrict(plan: &mut planner::Plan, name: Option<&str>) {
    if let Some(target) = name {
        plan.groups.retain(|g| g.name == target);
    }
}

// Direct matches are sufficient for a review list even without a model.
// Keep workspace evidence useful, but never use a blank/generic directory or
// a title by itself to authorize automatic filing.
pub(super) fn local(docs: Vec<cluster::Document>, target: &str) -> planner::Plan {
    let mut plan = planner::Plan::default();
    let mut ids = Vec::new();
    let key = cluster::product_key(target);
    for doc in docs {
        let label = cluster::workspace(&doc.cwd);
        let text = format!("{}\n{}", doc.title, doc.user).to_lowercase();
        if cluster::mentions(&text, &target.to_lowercase())
            || label.is_some_and(|name| cluster::product_key(&name) == key)
        {
            plan.streams
                .insert(doc.id.clone(), cluster::local_streams(&doc, target));
            ids.push(doc.id);
        }
    }
    if !ids.is_empty() {
        plan.groups.push(cluster::Group {
            name: target.to_string(),
            ids,
        });
        super::directions::compact(&mut plan);
    }
    plan
}

// Both guided routes compare against the same project inventory, including
// evidence discovered beyond the first batch. Never turn a protected or
// ambiguous destination into a provisional (apparently new) project.
pub(super) fn catalog(
    existing: &[planner::Target],
    mut reserved: std::collections::HashSet<String>,
    overview: &planner::Plan,
) -> Vec<planner::Target> {
    let mut names = existing.to_vec();
    let slots = 254usize.saturating_sub(names.len());
    names.extend(
        overview
            .targets(&[])
            .into_iter()
            .filter(|p| reserved.insert(cluster::product_key(&p.name)))
            .take(slots),
    );
    names
}

// Decider is a closed-set classifier. It cannot invent a project. A local
// tool model, when configured, can still discover previously unknown work.
// Never turn abstention into an automatic write to a known project.
pub(super) async fn choose(
    who: &Account,
    revision: i64,
    docs: &[planner::Input],
    targets: &[planner::Target],
) -> Result<planner::Plan> {
    Box::pin(super::classify::classify(who, revision, docs, targets)).await
}

pub(super) fn novel(docs: &[planner::Input], choices: &planner::Plan) -> Vec<planner::Input> {
    docs.iter()
        .filter(|d| !choices.groups.iter().any(|g| g.ids.contains(&d.id)))
        .cloned()
        .collect()
}

pub(super) fn add_new(
    plan: &mut planner::Plan,
    mut discovered: planner::Plan,
    targets: &[planner::Target],
) {
    discovered.groups.retain(|g| {
        !targets
            .iter()
            .any(|p| cluster::product_key(&p.name) == cluster::product_key(&g.name))
    });
    for id in discovered.groups.iter().flat_map(|g| &g.ids) {
        if let Some(tags) = discovered.streams.remove(id) {
            plan.streams.insert(id.clone(), tags);
        }
    }
    planner::merge(&mut plan.groups, discovered.groups);
}

pub(super) fn offline(doc: &planner::Input) -> cluster::Document {
    let mut user = doc.turns[..doc.turns.len().min(2)].join("\n");
    if doc.incremental && doc.turns.len() > 2 {
        user.push('\n');
        user.push_str(doc.turns.last().unwrap());
    }
    cluster::Document {
        id: doc.id.clone(),
        title: history::clean_label(&doc.title),
        cwd: doc.workspace.clone().unwrap_or_default(),
        user,
    }
}
