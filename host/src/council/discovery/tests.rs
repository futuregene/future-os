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

#[tokio::test]
async fn recency_does_not_turn_a_mixed_topic_chat_into_a_new_cluster_anchor() {
    use crate::test_support::agent::{mock_agent, TestHome};
    let _home = TestHome::new("discovery-stable-order");
    let mock = mock_agent();
    // The middle conversation mentions both subjects. If it becomes the
    // representative merely by being opened, it can pull both projects together.
    let mut list = ["a", "b", "c", "d", "e", "f"].map(|id| {
        json!({"id":id,"model":"future/test","cwd":"/tmp","updatedAtMs":1,"isStreaming":false,"queryCount":1})
    });
    for _ in 0..list.len() {
        mock.push_typed_data("list_sessions", json!({"sessions":list}));
        let docs = history::ids()
            .await
            .unwrap()
            .into_iter()
            .map(|id| {
                let user = match id.as_str() {
                    "a" | "b" => "lunar landing",
                    "c" => "lunar landing; tidal currents",
                    _ => "tidal currents",
                };
                cluster::Document {
                    id,
                    user: user.into(),
                    title: String::new(),
                    cwd: "/tmp".into(),
                }
            })
            .collect();
        let plan = local_plan(docs, &HashSet::new());
        let result: Vec<_> = plan.groups.iter().map(|g| (&g.name, &g.ids)).collect();
        assert_eq!(
            json!(result),
            json!([
                ["lunar landing", ["a", "b", "c"]],
                ["tidal currents", ["d", "e", "f"]]
            ])
        );
        list.rotate_left(1);
    }
}

#[test]
fn projects_have_one_membership_and_reject_legacy_label_writes() {
    let mut db = setup();
    db.execute_batch(
        "INSERT INTO council_projects VALUES('p',1,'Atlas','','','','decisions',0);
        INSERT INTO council_memberships VALUES('chat','p');",
    )
    .unwrap();
    for table in [
        "council_workstreams",
        "council_direction_seen",
        "council_suggested_streams",
    ] {
        assert!(!db.table_exists(None, table).unwrap(), "{table}");
    }
    let old = json!({"op":"workstream","requestId":"obsolete","nowMs":now(),"projectId":"p","action":"create","name":"Print","revision":1});
    assert_eq!(store(&mut db, &old, true).unwrap_err(), INVALID);
    let state = crate::council::ledger::membership(&db).unwrap();
    assert_eq!(state["projects"][0]["sessionIds"], json!(["chat"]));
    assert_eq!(state["projects"][0]["revision"], 1);
}

#[test]
fn upgrade_keeps_project_members_and_reviewed_suggestions_without_using_old_labels() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("council.db");
    let db = open(&path).unwrap();
    db.execute_batch(r#"PRAGMA user_version=1;
        UPDATE council_settings SET enabled=1;
        INSERT INTO council_projects VALUES('p',7,'Atlas','','','','decisions',0);
        INSERT INTO council_memberships VALUES('chat','p');
        UPDATE council_discovery SET state='ready',generation='old';
        INSERT INTO council_suggestions VALUES(0,'Atlas','[["unfiled","v1"]]');
        DROP TABLE council_suggestion_members;
        CREATE TABLE council_suggested_streams(session TEXT PRIMARY KEY, position INTEGER NOT NULL REFERENCES council_suggestions(position) ON DELETE CASCADE, names TEXT NOT NULL);
        CREATE INDEX council_streams_by_position ON council_suggested_streams(position);
        INSERT INTO council_suggested_streams VALUES('unfiled',0,'["Print"]');
        CREATE TABLE council_workstream_revisions(project TEXT PRIMARY KEY, revision INTEGER);
        CREATE TRIGGER council_workstream_leave AFTER DELETE ON council_memberships BEGIN
            INSERT INTO council_workstream_revisions VALUES(OLD.project_id,2); END;
        UPDATE council_page_epoch SET token='old';"#).unwrap();
    let before = crate::council::ledger::membership(&db).unwrap();
    drop(db);
    for _ in 0..2 {
        let db = open(&path).unwrap();
        assert_eq!(crate::council::ledger::membership(&db).unwrap(), before);
        assert_ne!(page_epoch(&db).unwrap(), "old");
        assert!(!db.table_exists(None, "council_suggested_streams").unwrap());
        check_suggestion(&db, "old", "unfiled", Some("Atlas")).unwrap();
        assert!(check_suggestion(&db, "old", "unfiled", Some("Other")).is_err());
        assert!(check_suggestion(&db, "wrong", "unfiled", None).is_err());
        assert!(check_suggestion(&db, "old", "other", None).is_err());
    }
    let db = open(&path).unwrap();
    db.execute_batch("DELETE FROM council_memberships; DELETE FROM council_suggestions;")
        .unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_suggestion_members", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn startup_keeps_three_distinct_conversations_from_the_same_work_folder() {
    let mut db = setup();
    let generation = begin(&mut db, "start", "").unwrap().unwrap();
    let mut inventory = Inventory::default();
    for (i, goal) in [
        "修复首页样式",
        "检查移动端崩溃",
        "设置栏增加设备切换",
        "另一个主题",
        "未完成的工作",
    ]
    .iter()
    .enumerate()
    {
        inventory.add(
            &format!("s{i}"),
            history::Read {
                title: String::new(),
                cwd: if i == 3 {
                    "/work/OtherApp"
                } else {
                    "/work/FutureOS"
                }
                .into(),
                turns: vec![goal.to_string()],
                messages: 1,
                partial: i == 1,
                stamp: (i != 4).then(|| format!("file_{i}")),
                assign: (i != 4).then(|| format!("assign_{i}")),
                version: format!("v{i}"),
                live: String::new(),
            },
        );
    }
    let plan = local_plan(
        inventory.docs.iter().map(matching::offline).collect(),
        &HashSet::new(),
    );
    let counts = Counts {
        eligible: Some(inventory.docs.len()),
        ..Counts::default()
    };
    publish(&mut db, &generation, counts, plan, inventory.versions).unwrap();
    let (job, groups) = page(&db, 0).unwrap();
    assert_eq!(job.summary()["eligible"], 4);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "FutureOS");
    assert_eq!(groups[0].members.len(), 3);
    assert_eq!(
        crate::council::ledger::membership(&db).unwrap()["projects"],
        json!([])
    );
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
fn initial_review_counts_distinct_sessions_before_paging_and_does_not_strand_the_tail() {
    let mut db = setup();
    db.execute(
        "INSERT INTO council_projects VALUES('p',1,'Existing','','','','decisions',0)",
        [],
    )
    .unwrap();
    let generation = begin(&mut db, "start", "").unwrap().unwrap();
    let group = |name: &str, n| cluster::Group {
        name: name.into(),
        ids: (0..n).map(|i| format!("{name}-{i}")).collect(),
    };
    let max = super::super::create::MAX_MEMBERS;
    let mut tiny = group("Tiny", 2);
    tiny.ids.push(tiny.ids[0].clone());
    let plan = planner::Plan {
        groups: vec![
            tiny,
            group("Existing", 1),
            group("Zulu", 3),
            group("Atlas", 3),
            group("Meadow", max + 1),
        ],
    };
    let versions = plan
        .groups
        .iter()
        .flat_map(|g| &g.ids)
        .map(|id| (id.clone(), "v".into()))
        .collect();
    publish(&mut db, &generation, Counts::default(), plan, versions).unwrap();
    let (job, mut groups) = page(&db, 0).unwrap();
    groups.extend(page(&db, PAGE).unwrap().1);
    let sizes = groups
        .iter()
        .map(|g| (g.name.as_str(), g.members.len()))
        .collect::<Vec<_>>();
    assert_eq!(
        sizes,
        [
            ("Meadow", max - 2),
            ("Meadow", 3),
            ("Atlas", 3),
            ("Zulu", 3),
            ("Existing", 1)
        ]
    );
    assert_eq!(job.summary()["minNewSessions"], 3);
    assert_eq!(job.summary()["count"], 5);
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_discovery_deferred", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn explicit_singleton_review_clears_the_startup_deferral_fence() {
    let mut db = setup();
    db.execute(
        "UPDATE council_discovery SET generation='start',state='ready'",
        [],
    )
    .unwrap();
    organize::defer(&db, "solo", "v").unwrap();
    let generation = begin(&mut db, "restart", "start").unwrap().unwrap();
    assert_eq!(minimum(&db, &generation).unwrap(), 3);
    let tiny = planner::Plan {
        groups: vec![cluster::Group {
            name: "Solo".into(),
            ids: vec!["solo".into()],
        }],
    };
    publish(
        &mut db,
        &generation,
        Counts::default(),
        tiny,
        HashMap::from([("solo".into(), "v".into())]),
    )
    .unwrap();
    let count = |db: &Connection, sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(
        count(&db, "SELECT count(*) FROM council_discovery_deferred"),
        1
    );
    // A targeted explicit review lowers the threshold for this generation.
    db.execute(
        "INSERT INTO council_projects VALUES('p',1,'Existing','','','','decisions',0)",
        [],
    )
    .unwrap();
    let next = begin_for(&mut db, "restart", &generation, Some(("p".into(), 1)))
        .unwrap()
        .unwrap();
    let plan = planner::Plan {
        groups: vec![cluster::Group {
            name: "Existing".into(),
            ids: vec!["solo".into()],
        }],
    };
    publish(
        &mut db,
        &next,
        Counts::default(),
        plan,
        HashMap::from([("solo".into(), "v".into())]),
    )
    .unwrap();
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM council_suggestions WHERE name='Existing'"
        ),
        1
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM council_discovery_deferred"),
        0
    );
    let review: i64 = db
        .query_row(
            "SELECT count(*) FROM council_organizer_seen WHERE version LIKE 'review:%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(review, 0);
}

#[test]
fn initial_retry_legacy_refresh_and_targeted_review_keep_distinct_policies() {
    let mut db = setup();
    let first = begin(&mut db, "start", "").unwrap().unwrap();
    assert_eq!(minimum(&db, &first).unwrap(), 3);
    checkpoint(&db, &first, &Counts::default(), "error").unwrap();
    let retry = begin(&mut db, "restart", &first).unwrap().unwrap();
    assert_eq!(minimum(&db, &retry).unwrap(), 3);
    assert_eq!(minimum(&db, &first).unwrap_err(), "COUNCIL_STALE");
    db.execute_batch("UPDATE council_discovery SET state='ready',counters='{}';INSERT INTO council_suggestions VALUES(0,'Past','[]');INSERT INTO council_projects VALUES('p',1,'Existing','','','','decisions',0)").unwrap();
    assert_eq!(minimum(&db, &retry).unwrap(), 1);
    assert!(summary(&db).unwrap().get("minNewSessions").is_none());
    let refresh = begin(&mut db, "restart", &retry).unwrap().unwrap();
    assert_eq!(minimum(&db, &refresh).unwrap(), 3);
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_suggestions", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    checkpoint(&db, &refresh, &Counts::default(), "ready").unwrap();
    let targeted = begin_for(&mut db, "restart", &refresh, Some(("p".into(), 1)))
        .unwrap()
        .unwrap();
    assert_eq!(minimum(&db, &targeted).unwrap(), 1);
}

#[test]
fn idle_user_sessions_only_and_no_title_or_internal_fragment_as_a_new_product() {
    let mut inventory = Inventory::default();
    inventory.add(
        "busy",
        history::Read {
            title: "busy".into(),
            cwd: "/work/Atlas".into(),
            turns: vec!["Project Atlas".into()],
            messages: 1,
            partial: false,
            stamp: None,
            assign: None,
            version: "v".into(),
            live: String::new(),
        },
    );
    assert!(inventory.docs.is_empty() && inventory.versions.is_empty());
    // A historical conversation that cannot accept a new prompt still has an
    // assignment revision, so it stays in the review inventory.
    inventory.add(
        "old",
        history::Read {
            title: "old".into(),
            cwd: "/work/Atlas".into(),
            turns: vec!["Project Atlas".into()],
            messages: 1,
            partial: false,
            stamp: None,
            assign: Some("assign".into()),
            version: "v2".into(),
            live: String::new(),
        },
    );
    assert_eq!(inventory.docs.len(), 1);
    assert_eq!(inventory.docs[0].id, "old");
    assert_eq!(
        inventory.versions.get("old").map(String::as_str),
        Some("v2")
    );
    let docs = [
        "重新排版大屏管理界面",
        "请优化大屏管理界面",
        "检查大屏管理界面",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, user)| cluster::Document {
        id: i.to_string(),
        title: "Shared title".into(),
        user: user.into(),
        cwd: "/tmp".into(),
    })
    .collect();
    let plan = local_plan(docs, &HashSet::new());
    assert!(plan.groups.iter().any(|g| g.name == "大屏管理界面"));
    assert!(plan
        .groups
        .iter()
        .all(|g| g.name != "管理界面" && g.name != "Shared title"));
}

#[test]
fn lone_evidence_can_seed_a_named_product_or_append_but_not_invent_a_product_from_a_task() {
    let docs = [
        "项目名称：星河",
        "Project Atlas",
        "coral reef",
        "quick correction",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, user)| cluster::Document {
        id: i.to_string(),
        cwd: String::new(),
        title: String::new(),
        user: user.into(),
    })
    .collect();
    let plan = local_plan(docs, &HashSet::from(["coralreef".into()]));
    let labels = plan
        .groups
        .iter()
        .map(|g| g.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(labels, ["星河", "Atlas", "coral reef"]);
}

#[test]
fn review_declines_sentence_fragments_even_if_the_request_repeats() {
    let mut docs = Vec::new();
    for (n, text) in [
        "加个大家都会",
        "面板最",
        "各可能常见",
        "这几个都能",
        "项目名称：星河。请优化移动端",
        "社区读书会的活动",
    ]
    .into_iter()
    .enumerate()
    {
        for i in 0..3 {
            docs.push(cluster::Document {
                id: format!("{n}-{i}"),
                cwd: String::new(),
                title: String::new(),
                user: text.into(),
            });
        }
    }
    let plan = local_plan(docs, &HashSet::new());
    let mut labels = plan
        .groups
        .iter()
        .map(|g| g.name.as_str())
        .collect::<Vec<_>>();
    labels.sort();
    assert_eq!(labels, ["星河", "社区读书会"]);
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

#[test]
fn registered_aliases_keep_the_same_display_name_on_every_scan() {
    let versions = HashMap::from([("a".into(), "v".into()), ("b".into(), "v".into())]);
    for _ in 0..32 {
        let labels = HashMap::from([
            ("a".into(), "map-seed".into()),
            ("b".into(), "MapSeed".into()),
        ]);
        let mut groups = vec![cluster::Group {
            name: "map-seed".into(),
            ids: vec!["a".into()],
        }];
        let small = workspace::recover(
            &mut groups,
            &[],
            labels,
            &versions,
            INITIAL_MINIMUM,
            &rank::Evidence::default(),
        );
        assert_eq!(small.len(), 2);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "MapSeed");
        assert_eq!(groups[0].ids, ["a", "b"]);
    }
}

#[test]
fn registered_projects_recover_one_two_two_without_bypassing_review_or_reopening_dismissals() {
    let mut db = setup();
    db.execute_batch("INSERT INTO council_ignored_suggestions VALUES('ignore'); INSERT INTO council_projects VALUES('p',1,'Moon Bay','','','','decisions',1)").unwrap();
    let generation = begin(&mut db, "start", "").unwrap().unwrap();
    let mut labels = HashMap::new();
    let mut versions = HashMap::new();
    let mut active = HashSet::new();
    for (id, name) in [
        ("a", "trade-os"),
        ("b", "life-journal"),
        ("c", "life-journal"),
        ("d", "future-speech-input"),
        ("e", "future-speech-input"),
        ("f", "Documents"),
        ("g", "Other"),
        ("h", "moon-bay"),
        ("i", "Unregistered"),
        ("chat", "AnotherApp"),
        ("ignore", "trade-os"),
    ] {
        let row = history::Read {
            cwd: format!("/work/{name}"),
            title: "Review".into(),
            turns: vec![if id == "chat" {
                "你有什么技能？"
            } else {
                "Update layout"
            }
            .into()],
            messages: 1,
            partial: false,
            stamp: None,
            assign: Some("assign".into()),
            version: "revision".into(),
            live: String::new(),
        };
        if id != "i" {
            active.insert(row.cwd.clone());
        }
        if let Some(label) = workspace::candidate(&row, &active) {
            labels.insert(id.to_owned(), label);
        }
        versions.insert(id.to_owned(), row.version);
    }
    let plan = planner::Plan {
        groups: vec![
            cluster::Group {
                name: "其他".into(),
                ids: vec!["a".into(), "b".into(), "c".into()],
            },
            cluster::Group {
                name: "Tiny".into(),
                ids: vec!["d".into(), "e".into()],
            },
        ],
    };
    publish_review(
        &mut db,
        &generation,
        Counts::default(),
        plan,
        Inventory {
            versions,
            ..Default::default()
        },
        labels,
        None,
    )
    .unwrap();
    let (job, groups) = page(&db, 0).unwrap();
    assert_eq!(job.counts.min_new_sessions, Some(3));
    assert_eq!(
        groups
            .iter()
            .map(|g| (g.name.as_str(), g.members.len(), g.small_workspace))
            .collect::<Vec<_>>(),
        [
            ("future-speech-input", 2, true),
            ("life-journal", 2, true),
            ("trade-os", 1, true)
        ]
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_memberships", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(check_suggestion(&db, &generation, "ignore", None).is_err());
    db.execute(
        "UPDATE council_suggestions SET name='Other' WHERE name='trade-os'",
        [],
    )
    .unwrap();
    assert_eq!(page(&db, 0).unwrap().1.len(), 2);
    assert!(check_suggestion(&db, &generation, "a", None).is_err());
    begin(&mut db, "restart", &generation).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM council_small_workspace", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn review_ranks_independent_project_evidence_before_volume() {
    let mut db = setup();
    let generation = begin(&mut db, "start", "").unwrap().unwrap();
    let mut inventory = Inventory::default();
    let mut labels = HashMap::new();
    let mut add = |cwd: &str, title: &str, text: &str| {
        let id = format!("s{}", inventory.docs.len());
        if !cwd.is_empty() {
            labels.insert(id.clone(), cwd.to_owned());
        }
        inventory.versions.insert(id.clone(), "v".into());
        inventory.docs.push(planner::Input {
            id,
            workspace: (!cwd.is_empty()).then(|| cwd.into()),
            title: title.into(),
            turns: vec![text.into()],
            incremental: false,
        });
    };
    for _ in 0..16 {
        add("", "", "天气预报");
    }
    for task in ["修复布局", "完善导航", "优化导出", "调整字体"] {
        add("FutureOS", "", task);
    }
    for task in ["场地", "灯光", "海报"] {
        add("", "", &format!("山茶画展的{task}"));
    }
    add("", "", "星河项目：设计官网");
    add("", "", "星河项目：实现注册页");
    add("", "", "项目名称：青穗。制作首期样刊");
    add("", "", "今天吃什么");
    add("", "", "今天吃什么");
    add("", "春季海报", "春季海报");
    let plan = local_plan(
        inventory.docs.iter().map(matching::offline).collect(),
        &HashSet::new(),
    );
    publish_review(
        &mut db,
        &generation,
        Counts::default(),
        plan,
        inventory,
        labels,
        None,
    )
    .unwrap();
    let (_, mut groups) = page(&db, 0).unwrap();
    groups.extend(page(&db, PAGE).unwrap().1);
    let rows = groups
        .iter()
        .map(|g| (g.name.as_str(), g.members.len(), g.small_workspace))
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            ("FutureOS", 4, false),
            ("星河", 2, true),
            ("青穗", 1, true),
            ("山茶画展", 3, false),
            ("天气预报", 16, false)
        ]
    );
    assert!(assigned(&db).unwrap().is_empty());
}
