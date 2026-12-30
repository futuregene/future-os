use super::*;
use crate::council::open;

fn db() -> Connection {
    let db = open(std::path::Path::new(":memory:")).unwrap();
    db.execute_batch(
        "UPDATE council_settings SET enabled=1;
        INSERT INTO council_projects VALUES
        ('active-id',1,'Atlas','hidden description','hidden goal','hidden notes','decisions',0),
        ('untitled-id',1,'Breeze','','','','decisions',0),
        ('third-id',1,'医疗记录','','','','decisions',0),
        ('paused-id',1,'Asleep','','','','decisions',1),
        ('removed-id',1,'Removed','','','','decisions',0),
        ('duplicate-id',1,'Green Hill','','','','decisions',0),
        ('twin-id',1,'GreenHill','','','','decisions',0);
        INSERT INTO council_memory_projects VALUES('removed-id',1,1),('active-id',1,0);
        INSERT INTO council_memberships VALUES
        ('first','active-id'),('second','active-id'),('third','active-id'),('fourth','active-id'),
        ('patient','third-id'),('sleep','paused-id'),('gone','removed-id'),('twin','duplicate-id');
        INSERT INTO council_ignored_suggestions VALUES('ignored');",
    )
    .unwrap();
    db
}

fn row(title: &str, turn: &str) -> history::Read {
    history::Read {
        title: title.into(),
        cwd: "/Users/hidden/user".into(),
        turns: vec![turn.into(), "second hidden turn".into()],
        messages: 2,
        partial: false,
        stamp: None,
        assign: Some("hidden-stamp".into()),
        version: "hidden-version".into(),
        live: String::new(),
    }
}

fn sample(db: &Connection, rows: &[(&str, &str, &str)]) -> Catalog {
    let mut catalog = Catalog::read(db).unwrap();
    let mut pool = Sampler::read(db).unwrap();
    for &(id, title, turn) in rows {
        pool.consider(id, &row(title, turn));
    }
    pool.finish(&mut catalog);
    catalog
}

fn wire(catalog: &Catalog) -> Value {
    let docs = [planner::Input::overview("new".into(), &row("地图", "校对图例")).0];
    let (selected, text) =
        request_input(&docs, &catalog.review().existing, &catalog.examples).unwrap();
    assert_eq!(selected.len(), 1);
    serde_json::from_str(&text).unwrap()
}

#[test]
fn context_uses_only_confirmed_eligible_members_and_never_numbers_them_as_candidates() {
    let db = db();
    let mut pool = Sampler::read(&db).unwrap();
    for id in ["sleep", "gone", "twin", "ignored", "spare"] {
        pool.consider(id, &row("not allowed", "not allowed"));
    }
    let mut ineligible = row("not allowed", "invalid source");
    ineligible.assign = None;
    pool.consider("third", &ineligible);
    let mut forwarded = row("relay", "会话总管转达 private");
    forwarded.turns.truncate(1);
    pool.consider("fourth", &forwarded);
    let mut first = row(
        "春季地图",
        "<file name=\"demo\">hidden attachment</file> 修订海图 /tmp/home 密码：hidden",
    );
    first.turns.truncate(1);
    pool.consider("first", &first);
    pool.consider("patient", &row("patient", "改善就诊记录 secret: xyz"));
    let mut catalog = Catalog::read(&db).unwrap();
    pool.finish(&mut catalog);
    catalog.validate(&db).unwrap();
    let data = wire(&catalog);
    assert_eq!(
        data["existing"],
        json!([[-1, "Atlas"], [-2, "Breeze"], [-3, "医疗记录"]])
    );
    assert_eq!(
        data["project_context"],
        json!({
          "-1":{"history":[{"title":"春季地图","user_excerpt":"修订海图"}]},
          "-3":{"history":[{"title":"","user_excerpt":"改善就诊记录"}]}
        })
    );
    assert_eq!(data["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(data["sessions"][0]["id"], 1);
    assert!(wire(&Catalog::read(&db).unwrap())
        .get("project_context")
        .is_none());
}

#[test]
fn two_distinct_bounded_openings_survive_order_changes_and_duplicates() {
    let db = db();
    let title = "文".repeat(48);
    let message = "照".repeat(128);
    let mut rows = [
        ("first", "简短", "改字"),
        ("second", title.as_str(), message.as_str()),
        (
            "third",
            "复核图幅",
            "Compare map legends across the two print editions",
        ),
        (
            "fourth",
            "复核图幅",
            "Compare map legends across the two print editions!",
        ),
    ];
    let live = sample(&db, &rows);
    let original = wire(&live);
    let history = original["project_context"]["-1"]["history"]
        .as_array()
        .unwrap();
    assert_eq!(history.len(), 2);
    assert!(history
        .iter()
        .any(|v| v["title"] == "文".repeat(32) && v["user_excerpt"] == "照".repeat(80)));
    assert!(history.iter().any(|v| v["title"] == "复核图幅"));
    for _ in 0..rows.len() {
        rows.rotate_left(1);
        assert_eq!(wire(&sample(&db, &rows)), original);
    }
    rows.reverse();
    assert_eq!(wire(&sample(&db, &rows)), original);
}

#[test]
fn a_shared_template_does_not_displace_a_distinct_example() {
    let db = db();
    let template =
        "请把这周的工作进度整理成一份报告，先列结论和下周要做的事情，再把需要我决定的放在后面。";
    let mut rows = [
        ("first", "周报", template),
        ("second", "图例", "标出山脊"),
        ("third", "图幅", "使用等高线"),
        ("patient", "周报", template),
    ];
    let original = wire(&sample(&db, &rows));
    let history = &original["project_context"]["-1"]["history"];
    assert_eq!(history.as_array().unwrap().len(), 2);
    assert!(!history.to_string().contains(template));
    // It is still the only available hint for the other destination.
    assert_eq!(
        original["project_context"]["-3"]["history"][0]["user_excerpt"],
        template
    );
    rows.reverse();
    assert_eq!(wire(&sample(&db, &rows)), original);
}

#[test]
fn changed_or_rebound_sources_invalidate_the_cache_and_pending_publication() {
    let db = db();
    let rows = [("first", "草图", "给地图增加比例尺")];
    let old = sample(&db, &rows);
    let key = |c: &Catalog| reuse::key("scope", 2, "m", &Inventory::default(), c);
    assert_ne!(key(&old), key(&Catalog::read(&db).unwrap()));
    assert_ne!(
        key(&old),
        key(&sample(&db, &[("first", "另一本", "绘制索引")]))
    );
    db.execute_batch(
        "UPDATE council_memberships SET project_id='untitled-id' WHERE session_id='first';",
    )
    .unwrap();
    assert!(old.examples.check(&db).is_err());
    db.execute_batch(
        "UPDATE council_memberships SET project_id='active-id' WHERE session_id='first';",
    )
    .unwrap();
    assert!(old.validate(&db).is_err());
    assert_ne!(key(&sample(&db, &rows)), key(&old));
    let latest = sample(&db, &rows);
    db.execute_batch("UPDATE council_projects SET paused=1 WHERE id='active-id'")
        .unwrap();
    assert!(latest.examples.check(&db).is_err());
}

#[test]
fn context_shrinks_uniformly_before_touching_the_inventory() {
    let db = db();
    let catalog = sample(
        &db,
        &[
            ("first", "甲图", "先设计一版冰川图例"),
            ("second", "乙图", "再校对春季地图图例"),
            ("patient", "病历", "补录就诊历史"),
        ],
    );
    let existing = catalog.review().existing;
    let append = |base: usize| {
        let mut s = "x".repeat(base);
        catalog.examples.append(&mut s, &existing);
        s[base..].to_string()
    };
    let both = append(0);
    // Exactly one byte short once the outer object's closing brace is counted.
    let one = append(MAX_INPUT - both.len());
    let data: Value = serde_json::from_str(&format!("{{\"sessions\":[]{one}}}")).unwrap();
    for k in ["-1", "-3"] {
        assert_eq!(
            data["project_context"][k]["history"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    assert_eq!(append(MAX_INPUT - one.len() - 1), one);
    assert!(append(MAX_INPUT - one.len()).is_empty());
    assert_eq!(append(MAX_INPUT - both.len() - 1), both);
}
