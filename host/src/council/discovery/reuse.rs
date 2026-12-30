//! Reuse the last reviewed grouping only for an identical eligible inventory.
//! No second copy of the history, suggestions or model output is kept.
use super::*;
use sha2::{Digest, Sha256};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS council_discovery_key(singleton INTEGER PRIMARY KEY CHECK(singleton=1), fingerprint BLOB NOT NULL);
        CREATE TRIGGER IF NOT EXISTS council_discovery_forget_key AFTER DELETE ON council_suggestions
        BEGIN DELETE FROM council_discovery_key; END;").map_err(storage)
}

pub(super) fn key(
    scope: &str,
    revision: i64,
    model: &str,
    inventory: &Inventory,
    catalog: &global::Catalog,
) -> Vec<u8> {
    let mut digest = Sha256::new();
    digest.update(json!([global::GOAL, scope, revision, model, catalog]).to_string());
    // collect() orders by stable ID, not recency. Include the IDs and version
    // fences locally even though neither is sent to the model.
    for doc in &inventory.docs {
        digest.update(
            json!([
                doc.id,
                inventory.versions.get(&doc.id),
                doc.workspace,
                doc.title,
                doc.turns
            ])
            .to_string(),
        );
    }
    digest.finalize().to_vec()
}

pub(super) async fn lookup(
    who: &Account,
    generation: &str,
    key: Vec<u8>,
) -> Result<Option<planner::Plan>> {
    let id = generation.to_owned();
    database(who, move |db| {
        let tx = db.transaction().map_err(storage)?;
        load(&tx, &id, &key)
    })
    .await
}

fn load(db: &Connection, generation: &str, key: &[u8]) -> Result<Option<planner::Plan>> {
    let same: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM council_discovery_key JOIN council_discovery USING(singleton)
        WHERE generation=? AND state='running' AND fingerprint=?)",params![generation,key],|r|r.get(0)).map_err(storage)?;
    if !same {
        return Ok(None);
    }
    let plan = snapshot(db)?;
    Ok((!plan.groups.is_empty()).then_some(plan))
}

fn snapshot(db: &Connection) -> Result<planner::Plan> {
    let mut plan = planner::Plan::default();
    let mut q = db.prepare("SELECT g.name,s.session FROM council_suggestions g JOIN council_suggestion_members s USING(position) ORDER BY g.position,s.rowid").map_err(storage)?;
    let mut rows = q.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let name: String = row.get(0).map_err(storage)?;
        let session: String = row.get(1).map_err(storage)?;
        if plan.groups.last().is_none_or(|g| g.name != name) {
            plan.groups.push(cluster::Group {
                name,
                ids: Vec::new(),
            });
        }
        plan.groups.last_mut().unwrap().ids.push(session);
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_same_full_input_can_reuse_reviewed_batches() {
        let mut db = crate::council::open(std::path::Path::new(":memory:")).unwrap();
        db.execute_batch("UPDATE council_settings SET enabled=1; UPDATE council_decider SET enabled=1, revision=2").unwrap();
        let generation = begin_scan(&mut db, "start", "", None, Some(2))
            .unwrap()
            .unwrap();
        let catalog = global::Catalog::read(&db).unwrap();
        let mut inv = Inventory::default();
        for i in 0..67 {
            let id = format!("s{i:02}");
            inv.versions.insert(id.clone(), "v1".to_string());
            inv.docs.push(planner::Input {
                id,
                title: "Topic".into(),
                turns: vec!["private source".to_string()],
                workspace: None,
                incremental: false,
            });
        }
        let digest = key("a", 2, "model", &inv, &catalog);
        let plan = planner::Plan {
            groups: vec![cluster::Group {
                name: "Atlas".into(),
                ids: inv.docs.iter().map(|d| d.id.clone()).collect(),
            }],
        };
        let counts = Counts {
            method: Some("defaultModel".into()),
            ..Default::default()
        };
        let published_catalog = global::Catalog::read(&db).unwrap();
        publish_review(
            &mut db,
            &generation,
            counts,
            plan,
            Inventory {
                versions: inv.versions.clone(),
                docs: inv.docs.clone(),
                ..Default::default()
            },
            HashMap::new(),
            Some(global::Publication {
                catalog: published_catalog,
                fingerprint: Some(digest.clone()),
            }),
        )
        .unwrap();
        let next = begin_scan(&mut db, "restart", &generation, None, Some(2))
            .unwrap()
            .unwrap();
        assert!(page(&db, 0).unwrap().1.is_empty());
        assert!(load(&db, &generation, &digest).unwrap().is_none());
        let plan = load(&db, &next, &digest).unwrap().unwrap();
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].ids.len(), 67);
        assert_ne!(digest, key("a", 2, "other", &inv, &catalog));
        assert_ne!(digest, key("a", 3, "model", &inv, &catalog));
        assert_ne!(digest, key("b", 2, "model", &inv, &catalog));
        inv.docs[0].title.push('!');
        assert!(load(&db, &next, &key("a", 2, "model", &inv, &catalog))
            .unwrap()
            .is_none());
        begin_scan(&mut db, "skip", &next, None, None).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM council_discovery_key", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
