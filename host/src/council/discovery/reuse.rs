//! Reuse the last reviewed grouping only for an identical eligible inventory.
//! No second copy of the history, suggestions or model output is kept.
use super::*;
use sha2::{Digest, Sha256};

pub(super) fn init(db: &Connection) -> Result<()> {
    // This table also marks the transition from per-chat keywords to a
    // project summary. Only tidy provisional labels, never established projects.
    if db
        .table_exists(None, "council_discovery_key")
        .map_err(storage)?
    {
        return Ok(());
    }
    let tx = db.unchecked_transaction().map_err(storage)?;
    if !tx
        .table_exists(None, "council_discovery_key")
        .map_err(storage)?
    {
        tx.execute_batch("CREATE TABLE council_discovery_key(singleton INTEGER PRIMARY KEY CHECK(singleton=1), fingerprint BLOB NOT NULL);
            CREATE TRIGGER council_discovery_forget_key AFTER DELETE ON council_suggestions
            BEGIN DELETE FROM council_discovery_key; END;").map_err(storage)?;
        let ready:bool=tx.query_row("SELECT state='ready' AND NOT EXISTS(SELECT 1 FROM council_find) FROM council_discovery",[],|r|r.get(0)).map_err(storage)?;
        if ready {
            let mut prior = snapshot(&tx)?;
            directions::compact(&mut prior);
            for id in prior.groups.iter().flat_map(|g| &g.ids) {
                let labels = prior.streams.get(id).map(Vec::as_slice).unwrap_or_default();
                tx.execute(
                    "UPDATE council_suggested_streams SET names=? WHERE session=?",
                    params![json!(labels).to_string(), id],
                )
                .map_err(storage)?;
            }
        }
    }
    tx.commit().map_err(storage)
}

pub(super) fn key(
    scope: &str,
    revision: i64,
    model: &str,
    inventory: &Inventory,
    review: &Review,
) -> Vec<u8> {
    let mut reserved = review.reserved.iter().collect::<Vec<_>>();
    reserved.sort();
    let mut digest = Sha256::new();
    digest.update(
        json!([
            global::GOAL,
            scope,
            revision,
            model,
            reserved,
            review.existing
        ])
        .to_string(),
    );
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
    let mut q = db.prepare("SELECT g.name,s.session,s.names FROM council_suggestions g JOIN council_suggested_streams s USING(position) ORDER BY g.position,s.rowid").map_err(storage)?;
    let mut rows = q.query([]).map_err(storage)?;
    while let Some(row) = rows.next().map_err(storage)? {
        let name: String = row.get(0).map_err(storage)?;
        let session: String = row.get(1).map_err(storage)?;
        let raw: String = row.get(2).map_err(storage)?;
        plan.streams.insert(
            session.clone(),
            serde_json::from_str(&raw).map_err(|_| STORAGE)?,
        );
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
    fn upgrade_tidies_pending_labels_without_a_paid_rescan() {
        let db = crate::council::open(std::path::Path::new(":memory:")).unwrap();
        db.execute_batch(r#"DROP TRIGGER council_discovery_forget_key; DROP TABLE council_discovery_key;
            UPDATE council_discovery SET state='ready';
            INSERT INTO council_suggestions VALUES(0,'Atlas','[]'),(1,'Atlas','[]');
            INSERT INTO council_suggested_streams VALUES('s',0,'["手机排版","时候","读凭据"]'),('t',1,'["收起","读凭据","手机排版","孤立片段"]');"#).unwrap();
        init(&db).unwrap();
        init(&db).unwrap();
        let plan = snapshot(&db).unwrap();
        assert_eq!(plan.groups[0].ids, ["s", "t"]);
        assert_eq!(plan.streams["s"], ["手机排版"]);
        assert_eq!(plan.streams["t"], ["手机排版"]);
    }
    #[test]
    fn only_the_same_full_input_can_reuse_reviewed_batches() {
        let mut db = crate::council::open(std::path::Path::new(":memory:")).unwrap();
        db.execute_batch("UPDATE council_settings SET enabled=1; UPDATE council_decider SET enabled=1, revision=2").unwrap();
        let generation = begin_scan(&mut db, "start", "", None, Some(2))
            .unwrap()
            .unwrap();
        let review = Review {
            existing: vec![],
            reserved: HashSet::new(),
            revision: Some(2),
            target: None,
        };
        let mut inv = Inventory::default();
        for i in 0..67 {
            let id = format!("s{i:02}");
            inv.versions.insert(id.clone(), "v1".to_string());
            inv.docs.push(planner::Input {
                id,
                title: "Topic".into(),
                turns: vec!["private source".to_string()],
                workspace: None,
                fixed: None,
                incremental: false,
            });
        }
        let digest = key("a", 2, "model", &inv, &review);
        let plan = planner::Plan {
            groups: vec![cluster::Group {
                name: "Atlas".into(),
                ids: inv.docs.iter().map(|d| d.id.clone()).collect(),
            }],
            streams: HashMap::from([("s00".into(), vec!["Mobile design".into()])]),
        };
        let counts = Counts {
            method: Some("defaultModel".into()),
            ..Default::default()
        };
        publish_review(
            &mut db,
            &generation,
            counts,
            plan,
            inv.versions.clone(),
            Some(digest.clone()),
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
        assert_eq!(plan.streams["s00"], ["Mobile design"]);
        assert_ne!(digest, key("a", 2, "other", &inv, &review));
        assert_ne!(digest, key("a", 3, "model", &inv, &review));
        assert_ne!(digest, key("b", 2, "model", &inv, &review));
        inv.docs[0].title.push('!');
        assert!(load(&db, &next, &key("a", 2, "model", &inv, &review))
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
