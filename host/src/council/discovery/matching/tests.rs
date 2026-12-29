use super::*;
use crate::council::{discovery, open};
use serde_json::json;
use std::path::Path;

#[test]
fn scoped_review_has_one_target_and_is_invalidated_by_project_edits_or_deletion() {
    let mut db = open(Path::new(":memory:")).unwrap();
    db.execute_batch("UPDATE council_settings SET enabled=1;INSERT INTO council_projects VALUES('p',1,'Atlas','','','','decisions',0);").unwrap();
    for invalid in [
        json!({"action":"start","projectId":"p"}),
        json!({"action":"restart","projectRevision":1}),
        json!({"action":"restart","projectId":"p"}),
    ] {
        assert!(parse(&invalid).is_err());
    }
    let requested =
        parse(&json!({"action":"restart","projectId":"p","projectRevision":1})).unwrap();
    assert!(discovery::begin_for(&mut db, "restart", "", Some(("p".into(), 2))).is_err());
    assert_eq!(discovery::summary(&db).unwrap()["state"], "new");
    let generation = discovery::begin_for(&mut db, "restart", "", requested)
        .unwrap()
        .unwrap();
    assert_eq!(name(&db).unwrap().as_deref(), Some("Atlas"));
    assert_eq!(discovery::summary(&db).unwrap()["targetId"], "p");
    db.execute("UPDATE council_projects SET revision=2", [])
        .unwrap();
    assert_eq!(name(&db).unwrap_err(), CONFLICT);
    db.execute("UPDATE council_projects SET goal='new'", [])
        .unwrap();
    assert!(target(&db).unwrap().is_none());
    let current = discovery::summary(&db).unwrap();
    assert_ne!(current["generation"], generation);
    discovery::begin_for(
        &mut db,
        "restart",
        current["generation"].as_str().unwrap(),
        Some(("p".into(), 2)),
    )
    .unwrap();
    db.execute("DELETE FROM council_projects", []).unwrap();
    assert!(target(&db).unwrap().is_none());
}

#[test]
fn only_relevant_existing_chats_are_reviewed_and_unknowns_never_force_an_append() {
    let doc = |id: &str, name: &str| planner::Input {
        id: id.into(),
        title: "More".into(),
        workspace: None,
        turns: vec![
            "Fix the images".into(),
            "Scale the photos".into(),
            name.into(),
        ],
        incremental: true,
        fixed: None,
    };
    let docs = vec![
        doc("a", "Atlas cover"),
        doc("b", "FutureOS"),
        doc("c", "AtlasWeather"),
    ];
    let mut output = local(docs.iter().map(offline).collect(), "Atlas");
    assert_eq!(output.groups[0].ids, ["a"]);
    let unknown = novel(&docs, &output);
    assert_eq!(unknown.len(), 2);
    let next = planner::Plan {
        groups: vec![
            cluster::Group {
                name: "ATLAS".into(),
                ids: vec!["c".into()],
            },
            cluster::Group {
                name: "Other".into(),
                ids: vec!["b".into()],
            },
        ],
        streams: std::collections::HashMap::from([("b".to_string(), vec!["Print".to_string()])]),
    };
    add_new(&mut output, next, &["Atlas".into()]);
    assert_eq!(output.groups.len(), 2);
    assert_eq!(output.streams["b"], ["Print"]);
    restrict(&mut output, Some("Atlas"));
    assert_eq!(output.groups.len(), 1);
    assert_eq!(output.groups[0].ids, ["a"]);
}
