use super::*;
use crate::council::{open, store};
use std::path::Path;

fn setup() -> Connection {
    let mut db = open(Path::new(":memory:")).unwrap();
    store(
        &mut db,
        &json!({"op":"enable","enabled":true,"requestId":"enable","nowMs":now()}),
        true,
    )
    .unwrap();
    db
}

#[test]
fn one_generation_survives_simultaneous_starts_but_never_a_skip_or_disable() {
    let mut db = setup();
    assert_eq!(summary(&db).unwrap()["state"], "new");
    assert_eq!(begin(&mut db, "mistake", "").unwrap_err(), INVALID);
    let id = begin(&mut db, "start", "").unwrap().unwrap();
    assert!(begin(&mut db, "start", "").unwrap().is_none());
    assert!(begin(&mut db, "restart", &id).unwrap().is_none());
    let counts = Counts {
        total: 17,
        processed: 4,
        ..Counts::default()
    };
    checkpoint(&db, &id, &counts, "running").unwrap();
    assert_eq!(summary(&db).unwrap()["processed"], 4);
    begin(&mut db, "skip", &id).unwrap();
    assert_eq!(summary(&db).unwrap()["state"], "skipped");
    assert!(checkpoint(&db, &id, &counts, "ready").is_err());
    let skipped = Job::load(&db).unwrap().generation;
    let next = begin(&mut db, "restart", &skipped).unwrap().unwrap();
    begin(&mut db, "skip", &id).unwrap();
    assert_eq!(summary(&db).unwrap()["generation"], next);
    db.execute("UPDATE council_discovery SET updated=0", [])
        .unwrap();
    assert_eq!(summary(&db).unwrap()["state"], "error");
    let retry = begin(&mut db, "restart", &next).unwrap().unwrap();
    assert!(checkpoint(&db, &next, &counts, "ready").is_err());
    db.execute("UPDATE council_settings SET enabled=0", [])
        .unwrap();
    assert_eq!(summary(&db).unwrap()["state"], "new");
    assert!(checkpoint(&db, &retry, &counts, "running").is_err());
}

#[test]
fn every_conversation_can_be_reviewed_beyond_first_page_and_stale_publish_is_atomic() {
    let mut db = setup();
    let generation = begin(&mut db, "start", "").unwrap().unwrap();
    let ids: Vec<_> = (0..(super::super::create::MAX_MEMBERS * 4 + 7))
        .map(|n| format!("s{n}"))
        .collect();
    let versions = ids
        .iter()
        .map(|id| (id.clone(), "v".to_owned()))
        .collect::<HashMap<_, _>>();
    let group = || planner::Plan {
        groups: vec![cluster::Group {
            name: "Orchard".into(),
            ids: ids.clone(),
        }],
        streams: Streams::new(),
    };
    let counts = Counts {
        total: ids.len(),
        processed: ids.len(),
        ..Counts::default()
    };
    assert!(publish(&mut db, "old", counts.clone(), group(), versions.clone()).is_err());
    publish(&mut db, &generation, counts, group(), versions).unwrap();
    let (job, mut groups) = page(&db, 0).unwrap();
    assert_eq!(job.summary()["pages"], 2);
    assert_eq!(groups.len(), 4);
    groups.extend(page(&db, PAGE).unwrap().1);
    assert_eq!(groups.len(), 5);
    assert_eq!(groups.last().unwrap().name, "Orchard");
    assert_eq!(
        groups
            .into_iter()
            .flat_map(|g| g.members.into_iter().map(|m| m.0))
            .collect::<Vec<_>>(),
        ids
    );
    db.execute("UPDATE council_settings SET enabled=0", [])
        .unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_suggestions", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn reuse_an_existing_product_spelling_only_when_unambiguous() {
    let mut groups = [cluster::Group {
        name: "future-os".into(),
        ids: vec!["s".into()],
    }];
    reuse_names(&mut groups, &["Future OS".into(), "FutureOS".into()]);
    assert_eq!(groups[0].name, "future-os");
    reuse_names(&mut groups, &["FutureOS".into()]);
    assert_eq!(groups[0].name, "FutureOS");
}
