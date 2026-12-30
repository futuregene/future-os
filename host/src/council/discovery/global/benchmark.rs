//! Test-only bridge for benchmark/council/run.py. No provider, account or user DB.
use super::*;
use std::io::BufRead;

#[derive(Deserialize)]
struct Case {
    sessions: Vec<(String, String, Vec<String>, String)>,
    #[serde(default)]
    active: HashSet<String>,
    #[serde(default)]
    existing: Vec<String>,
    #[serde(default)]
    paused: Vec<String>,
    order: Vec<usize>,
    reply: Option<String>,
}

fn evaluate(case: Case, mode: &str) -> Value {
    let mut db = crate::council::open(std::path::Path::new(":memory:")).unwrap();
    db.execute("UPDATE council_settings SET enabled=1", [])
        .unwrap();
    let generation = begin(&mut db, "start", "").unwrap().unwrap();
    let mut reserved = HashSet::new();
    for name in case.existing.iter().chain(&case.paused) {
        db.execute(
            "INSERT INTO council_projects VALUES(?1,1,?1,'','','','decisions',?2)",
            params![name, case.paused.contains(name)],
        )
        .unwrap();
        reserved.insert(cluster::product_key(name));
    }
    let mut catalog = Catalog::read(&db).unwrap();
    let review = if mode == "local" {
        Review {
            existing: organize::targets(&db, None).unwrap(),
            reserved,
            target: None,
            revision: None,
        }
    } else {
        catalog.review()
    };
    let ids: Vec<_> = (0..case.sessions.len())
        .map(|i| format!("s{i:04}"))
        .collect();
    for (id, &index) in ids.iter().zip(&case.order) {
        match case.sessions[index].3.as_str() {
            flag if flag == "owned" || flag.starts_with("owned:") => {
                let project = flag
                    .strip_prefix("owned:")
                    .unwrap_or_else(|| case.existing[0].as_str());
                db.execute(
                    "INSERT INTO council_memberships VALUES(?,?)",
                    params![id, project],
                )
                .unwrap();
            }
            "dismissed" => {
                db.execute("INSERT INTO council_ignored_suggestions VALUES(?)", [id])
                    .unwrap();
            }
            "" | "busy" => (),
            flag => panic!("unexpected flag: {flag}"),
        }
    }
    let owned = assigned(&db).unwrap();
    let mut samples = Sampler::read(&db).unwrap();
    let mut labels = HashMap::new();
    let mut inventory = Inventory::default();
    for (id, &index) in ids.iter().zip(&case.order) {
        let (cwd, title, raw, flag) = &case.sessions[index];
        let turns: Vec<_> = raw
            .iter()
            .map(|s| history::clean_turn(s))
            .filter(|s| !s.is_empty())
            .collect();
        if turns.is_empty() {
            continue;
        }
        let row = history::Read {
            title: title.clone(),
            cwd: cwd.clone(),
            messages: turns.len(),
            turns,
            partial: false,
            stamp: None,
            assign: (flag != "busy").then(|| "assign".into()),
            version: "v".into(),
            live: String::new(),
        };
        if owned.contains(id) {
            samples.consider(id, &row);
            continue;
        }
        if let Some(name) = workspace::candidate(&row, &case.active) {
            labels.insert(id.clone(), name);
        }
        inventory.add(id, row);
    }
    samples.finish(&mut catalog);
    let docs = &inventory.docs;
    let offline = || docs.iter().map(matching::offline).collect();
    let (plan, method) = match mode {
        "local" => {
            let mut plan = local_plan(offline(), &review.reserved);
            reuse_names(&mut plan.groups, &review.existing);
            (plan, "local")
        }
        "request" | "replay" => {
            let (selected, input) =
                request_input(docs, &review.existing, &catalog.examples).unwrap();
            assert!(
                !selected.is_empty()
                    && (selected.len() >= INITIAL_MINIMUM || !review.existing.is_empty())
            );
            if mode == "request" {
                return json!({"prompt":GOAL,"input":input});
            }
            match proposal(case.reply.as_deref().unwrap(), &selected, &review) {
                Some(plan) => (plan, "defaultModel"),
                None => (fallback(offline(), review), "localFallback"),
            }
        }
        _ => panic!("unexpected mode: {mode}"),
    };
    publish_review(
        &mut db,
        &generation,
        Counts::default(),
        plan,
        inventory.versions,
        labels,
        (method == "defaultModel").then_some(Publication {
            catalog,
            fingerprint: None,
        }),
    )
    .unwrap();
    let mut names = vec![String::new(); ids.len()];
    let mut offset = 0;
    loop {
        let (job, groups) = page(&db, offset).unwrap();
        for group in groups {
            for (id, _) in group.members {
                let index = case.order[ids.binary_search(&id).unwrap()];
                assert!(names[index].is_empty() && case.sessions[index].3.is_empty());
                names[index].clone_from(&group.name);
            }
        }
        offset += PAGE;
        if offset >= job.counts.count {
            break;
        }
    }
    assert_eq!(assigned(&db).unwrap(), owned);
    json!({"names":names,"method":method})
}

#[test]
#[ignore = "run with benchmark/council/run.py"]
fn frozen_inventories() {
    let Ok(input) = std::env::var("COUNCIL_BENCH_INPUT") else {
        return;
    };
    let mode = std::env::var("COUNCIL_BENCH_MODE").unwrap();
    let file = std::fs::File::open(input).unwrap();
    for row in std::io::BufReader::new(file).lines() {
        let case: Case = serde_json::from_str(&row.unwrap()).unwrap();
        println!("COUNCIL_RESULT {}", evaluate(case, &mode));
    }
}
