use super::*;
use crate::council::{account, open, store_bound};
use crate::remote::test_support::{sign_in, MockPlatform};
use crate::test_support::agent::{mock_agent, TestHome};

const PATH: &str = "/api/v1/chat/completions";
fn doc(n: usize) -> planner::Input {
    planner::Input::overview(
        format!("private-id-{n}"),
        &history::Read {
            title: format!("Report {n}"),
            cwd: "/Users/private-user/OrbitDesk".into(),
            turns: vec![
                "Prepare the layout secret: do-not-send".into(),
                "Check the illustrations".into(),
                "third-turn".into(),
            ],
            messages: 3,
            partial: false,
            stamp: Some("private-stamp".into()),
            assign: Some("private-assign".into()),
            version: "v".into(),
            live: String::new(),
        },
    )
    .0
}
fn review() -> Review {
    Review {
        existing: vec![],
        reserved: HashSet::new(),
        target: None,
        revision: Some(7),
    }
}
fn completion(text: &str) -> Value {
    json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":text}}]})
}

#[tokio::test]
async fn custom_default_stream_has_no_tools_and_rejects_truncation() {
    use future_agent::llm::schema::ResolvedModelTarget;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    for reason in ["stop", "length"] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert!(stream.read_line(&mut line).await.unwrap() > 0);
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse::<usize>().unwrap();
                }
            }
            let mut raw = vec![0; length];
            stream.read_exact(&mut raw).await.unwrap();
            let request: Value = serde_json::from_slice(&raw).unwrap();
            assert_eq!(request["model"], "chosen-local");
            assert!(request.get("tools").is_none() || request["tools"] == json!([]));
            assert!(request["messages"].to_string().contains("catalogue"));
            let delta =
                json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"{}"}}]});
            let stop = json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]});
            let body = format!("data: {delta}\n\ndata: {stop}\n\ndata: [DONE]\n\n");
            stream.get_mut().write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        });
        let target =
            ResolvedModelTarget::openai_chat_compatible("chosen-local", &url, "", None, None);
        let answer = timeout(
            Duration::from_secs(10),
            complete(target, "catalogue".into()),
        )
        .await
        .unwrap();
        timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        if reason == "stop" {
            assert_eq!(answer.unwrap(), "{}");
        } else {
            assert!(answer.is_err());
        }
    }
}

#[test]
fn only_clean_short_evidence_and_complete_unique_answers() {
    let mut first = doc(1);
    first.turns[0] = "春".repeat(190);
    let row = evidence(&first, 9).unwrap();
    assert_eq!(row["u"][0].as_str().unwrap().chars().count(), 150);
    assert_eq!(row["id"], 9);
    first.title = "私人医疗记录".into();
    first.workspace = Some("家庭隐私".into());
    first.turns = vec!["核对持仓和孩子的体检费用 密码：不能发送".into()];
    assert_eq!(
        evidence(&first, 1).unwrap(),
        json!({
            "id": 1, "w": "家庭隐私", "t": "私人医疗记录", "u": ["核对持仓和孩子的体检费用"]
        })
    );
    first.title.clear();
    first.turns = vec!["会话总管转达 abc".into()];
    assert!(evidence(&first, 1).is_none());
    let second = doc(2);
    let docs = [&first, &second];
    for votes in [
        r#"{"1":0,"1":1,"2":1}"#,
        r#"{"1":1}"#,
        r#"{"0":1,"2":1}"#,
        r#"{"1":1,"2":2}"#,
        r#"{"1":1,"2":1,"3":0}"#,
        r#"{"1":"1","2":1}"#,
    ] {
        assert!(
            decode(
                &format!(r#"{{"projects":[["OrbitDesk","layout"]],"by_id":{votes}}}"#),
                &docs,
                &[]
            )
            .is_none(),
            "{votes}"
        );
    }
    for names in [
        json!([["OrbitDesk", ""], ["orbit-desk", ""]]),
        json!([["/tmp/key", ""]]),
        json!([["面板最", ""]]),
        json!([["", ""]]),
    ] {
        assert!(decode(
            &json!({"projects":names,"by_id":{"1":1,"2":0}}).to_string(),
            &docs,
            &[]
        )
        .is_none());
    }
    assert!(
        decode(r#"{"projects":[],"by_id":{"2":0,"1":0}}"#, &docs, &[])
            .unwrap()
            .groups
            .is_empty()
    );
}

#[test]
fn catalog_references_and_new_projects_share_one_complete_vote() {
    let docs = (1..=5).map(doc).collect::<Vec<_>>();
    let inputs = docs.iter().collect::<Vec<_>>();
    let mut review = review();
    review.existing = vec!["Atlas".into(), "持仓分析".into()];
    review.reserved = ["Atlas", "持仓分析", "Frozen"]
        .map(cluster::product_key)
        .into();
    let mut answer = json!({"projects":[["医疗软件",""],["Frozen",""]],
        "by_id":{"1":-2,"2":1,"3":-1,"4":2,"5":0}});
    let propose = |a: &Value| proposal(&a.to_string(), &inputs, &review);
    let plan = propose(&answer).unwrap();
    assert_eq!(plan.groups.len(), 3);
    for (name, i) in [("持仓分析", 0), ("医疗软件", 1), ("Atlas", 2)] {
        let g = plan.groups.iter().find(|g| g.name == name).unwrap();
        assert_eq!(g.ids, [docs[i].id.clone()]);
    }
    for bad in [
        json!(-3),
        json!(isize::MIN),
        json!("-1"),
        json!("Atlas"),
        json!(1.5),
    ] {
        answer["by_id"]["1"] = bad.clone();
        assert!(propose(&answer).is_none(), "{bad}");
    }
}

#[test]
fn review_accepts_one_fenced_json_object_but_no_extra_content() {
    let first = doc(1);
    let docs = [&first];
    let body = r#"{"projects":[["Orchard",""]],"by_id":{"1":1}}"#;
    let fenced = format!("```json\n{body}\n```");
    for answer in [&fenced, &format!(" ```\r\n{body}\r\n```\n")] {
        assert_eq!(
            decode(answer, &docs, &[]).unwrap().groups[0].name,
            "Orchard"
        );
    }
    for answer in [
        format!("notes\n{fenced}"),
        format!("{fenced}\n{body}"),
        format!("{fenced}\n{fenced}"),
        fenced.replace("json", "text"),
        fenced.replace("\"1\":1", "\"1\":1,\"1\":0"),
        fenced.replace("Orchard", "/tmp/path"),
        format!("```json\n{body}"),
    ] {
        assert!(decode(&answer, &docs, &[]).is_none(), "{answer}");
    }
}

#[test]
fn generic_slots_defer_without_renumbering_or_relaxing_validation() {
    let docs = (1..=4).map(doc).collect::<Vec<_>>();
    let inputs = docs.iter().collect::<Vec<_>>();
    let mut answer = json!({
        "projects": [["其它项目", ""], ["Atlas", ""], ["Misc.", ""], ["OtherApp", ""]],
        "by_id": {"1": 4, "2": 1, "3": 2, "4": 3}
    });
    let plan = decode(&answer.to_string(), &inputs, &[]).unwrap();
    assert_eq!(plan.groups.len(), 2);
    assert_eq!(plan.groups[0].name, "Atlas");
    assert_eq!(plan.groups[0].ids, [docs[2].id.clone()]);
    assert_eq!(plan.groups[1].name, "OtherApp");
    assert_eq!(plan.groups[1].ids, [docs[0].id.clone()]);
    answer["projects"][0][0] = json!("你有什么技能？");
    let plan = decode(&answer.to_string(), &inputs, &[]).unwrap();
    assert_eq!(plan.groups.len(), 2);
    assert_eq!(plan.groups[0].ids, [docs[2].id.clone()]);
    assert_eq!(plan.groups[1].ids, [docs[0].id.clone()]);
    answer["by_id"]["2"] = json!(5);
    assert!(decode(&answer.to_string(), &inputs, &[]).is_none());
    answer["by_id"]["2"] = json!(1);
    answer["projects"][0][0] = json!("/tmp/Other");
    assert!(decode(&answer.to_string(), &inputs, &[]).is_none());
}

#[test]
fn workspace_recovery_needs_distinct_unclaimed_votes_and_a_new_product() {
    let mut review = review();
    review.reserved.insert(cluster::product_key("HarborView"));
    review.existing.push("Cloud Atlas".into());
    let mut docs = Vec::new();
    for label in [
        "Harbor-View",
        "CloudAtlas",
        "Orbit Desk",
        "Shared",
        "Misc",
        "Northwind",
        "MapBook",
        "Cedar",
        "ArchiveBox",
    ] {
        for i in 0..INITIAL_MINIMUM {
            let mut d = doc(docs.len());
            d.workspace = Some(label.into());
            d.turns = vec!["Revise the chapter layout".into()];
            if i == 0 {
                match label {
                    "MapBook" => d.turns = vec!["Project Aurora: revise the maps".into()],
                    "Cedar" => d.turns = vec!["会话总管转达 abc".into()],
                    "ArchiveBox" => d.turns = vec!["Fix chapterId rendering".into()],
                    _ => (),
                }
            }
            docs.push(d);
        }
    }
    let assigned = docs
        .iter()
        .find(|d| d.workspace.as_deref() == Some("Northwind"))
        .unwrap();
    let mut plan = planner::Plan {
        groups: vec![cluster::Group {
            name: "OrbitDesk".into(),
            ids: vec![assigned.id.clone()],
        }],
    };
    let selected = docs.iter().chain(docs.iter()).collect::<Vec<_>>();
    supplement_workspaces(&mut plan, &selected, &review);
    assert_eq!(plan.groups.len(), 2);
    assert_eq!(plan.groups[0].ids, std::slice::from_ref(&assigned.id));
    assert_eq!(plan.groups[1].name, "ArchiveBox");
    assert_eq!(plan.groups[1].ids.len(), INITIAL_MINIMUM);
}

fn project_rows(workspace: Option<&str>, users: &[&str]) -> Vec<planner::Input> {
    users
        .iter()
        .enumerate()
        .map(|(i, user)| planner::Input {
            id: format!("s{i:02}"),
            title: String::new(),
            turns: vec![(*user).to_owned()],
            workspace: workspace.map(str::to_owned),
            incremental: false,
        })
        .collect()
}

fn proposed(docs: &[planner::Input], name: &str, review: &Review) -> Vec<cluster::Group> {
    let ids = (1..=docs.len())
        .map(|i| (i.to_string(), 1))
        .collect::<HashMap<_, _>>();
    let answer = json!({"projects":[[name,"scope"]], "by_id":ids});
    proposal(
        &answer.to_string(),
        &docs.iter().collect::<Vec<_>>(),
        review,
    )
    .unwrap()
    .groups
}

#[test]
fn global_review_promotes_supported_small_goals_not_unsubstantiated_votes() {
    let mut db = open(std::path::Path::new(":memory:")).unwrap();
    db.execute("UPDATE council_settings SET enabled=1", [])
        .unwrap();
    let generation = begin(&mut db, "start", "").unwrap().unwrap();
    let mut docs = project_rows(
        None,
        &[
            "准备山茶画展的展品目录",
            "继续",
            "天气预报",
            "天气预报",
            "天气预报",
        ],
    );
    docs[1].title = "海报制作".into();
    let text = json!({"projects":[["天气预报", "天气"], ["海报制作", "宣传"], ["山茶画展", "举办画展"]],
        "by_id":{"1":3,"2":2,"3":1,"4":1,"5":1}});
    let plan = proposal(
        &text.to_string(),
        &docs.iter().collect::<Vec<_>>(),
        &review(),
    )
    .unwrap();
    let inventory = Inventory {
        versions: docs.iter().map(|d| (d.id.clone(), "v".into())).collect(),
        docs,
        ..Default::default()
    };
    let catalog = Catalog::read(&db).unwrap();
    publish_review(
        &mut db,
        &generation,
        Counts::default(),
        plan,
        inventory,
        HashMap::new(),
        Some(Publication {
            catalog,
            fingerprint: None,
        }),
    )
    .unwrap();
    let (_, groups) = page(&db, 0).unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].name, "山茶画展");
    assert!(groups[0].small_workspace);
    assert_eq!(groups[1].name, "天气预报");
    assert!(assigned(&db).unwrap().is_empty());
}

#[test]
fn stable_review_uses_the_shared_product_or_user_phrase_for_the_same_members() {
    let docs = project_rows(
        Some("NorthShelf"),
        &["修复首屏", "检查导入流程", "优化字体大小"],
    );
    for alias in ["north-shelf", "North Shelf 客户端", "NorthShelf 应用"] {
        let groups = proposed(&docs, alias, &review());
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "NorthShelf");
        assert_eq!(groups[0].ids, ["s00", "s01", "s02"]);
    }
    let mut docs = project_rows(
        None,
        &[
            "Review salt marsh sampling",
            "Update salt marsh maps",
            "Please check salt marsh costs",
        ],
    );
    docs[0].title = "salt marsh".into();
    for alias in ["盐沼测绘", "Salt Marsh", "盐沼调查工作"] {
        assert_eq!(proposed(&docs, alias, &review())[0].name, "salt marsh");
    }
}

#[test]
fn stable_review_keeps_extensions_and_templates_but_recognizes_a_repeated_subject() {
    let docs = project_rows(Some("NorthShelf"), &["整理想法", "改进菜单", "更新路线图"]);
    assert_eq!(
        proposed(&docs, "NorthShelfPro", &review())[0].name,
        "NorthShelfPro"
    );
    let phrase = project_rows(
        None,
        &[
            "Review whale migration routes",
            "Add whale migration charts",
            "Check whale migration maps",
        ],
    );
    assert_eq!(
        proposed(&phrase, "鲸鱼洄游", &review())[0].name,
        "whale migration"
    );
    let template = project_rows(
        None,
        &[
            "Brief outline. 奖品清单",
            "Brief outline. 志愿者排班",
            "Brief outline. 展会门票",
        ],
    );
    assert_eq!(
        proposed(&template, "迎春义卖", &review())[0].name,
        "迎春义卖"
    );
}

#[test]
fn stable_review_never_redirects_a_destination_or_exposes_unseen_text() {
    let mut docs = project_rows(
        Some("NorthShelf"),
        &["检查列表", "准备发布", "更新图标颜色"],
    );
    let mut protected = review();
    protected.reserved.insert("northshelf".into());
    assert_eq!(
        proposed(&docs, "NorthShelf 客户端", &protected)[0].name,
        "NorthShelf 客户端"
    );
    assert!(proposed(&docs, "NorthShelf", &protected).is_empty());
    protected.existing.push("North Shelf".into());
    assert_eq!(
        proposed(&docs, "NorthShelf", &protected)[0].name,
        "North Shelf"
    );
    assert_eq!(
        proposed(&docs, "NorthShelf 客户端", &protected)[0].name,
        "NorthShelf 客户端"
    );
    for doc in &mut docs {
        doc.workspace = None;
        doc.title = "Shared title".into();
        doc.turns[0].push_str(&format!(" {}Project VaultName", "。".repeat(160)));
        doc.turns.extend(["ok".into(), "Project VaultName".into()]);
    }
    assert_eq!(
        proposed(&docs, "VaultName 工作", &review())[0].name,
        "VaultName 工作"
    );
}

fn two_workspaces(first: &str, second: &str) -> Vec<planner::Input> {
    let mut docs = project_rows(
        None,
        &[
            "确认离线缓存",
            "更新图标颜色",
            "改进分页布局",
            "检查首屏速度",
            "调整图标颜色",
            "检查离线缓存",
        ],
    );
    for (i, doc) in docs.iter_mut().enumerate() {
        let name = if i % 2 == 0 { first } else { second };
        doc.workspace = Some(name.into());
        if i < 2 {
            doc.title = name.into();
        }
    }
    docs
}

#[test]
fn stable_review_recovers_only_complete_independently_backed_products() {
    let docs = two_workspaces("NorthShelf", "BlueFin");
    for name in ["NorthShelf", "客户端改版"] {
        let mut groups = proposed(&docs, name, &review());
        groups.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "BlueFin");
        assert_eq!(groups[0].ids, ["s01", "s03", "s05"]);
        assert_eq!(groups[1].name, "NorthShelf");
        assert_eq!(groups[1].ids, ["s00", "s02", "s04"]);
    }
    let mut protected = review();
    protected.reserved.insert("bluefin".into());
    assert_eq!(proposed(&docs, "客户端改版", &protected).len(), 1);
    assert_eq!(proposed(&docs[..5], "客户端改版", &review()).len(), 1);
}

#[test]
fn stable_review_does_not_use_directories_as_hard_boundaries() {
    let mut docs = two_workspaces("NorthShelf", "BlueFin");
    for d in &mut docs {
        d.title.clear();
    }
    assert_eq!(proposed(&docs, "旅行手册", &review()).len(), 1);
    let related = two_workspaces("Atlas-Reader", "Atlas-Exporter");
    assert_eq!(proposed(&related, "Atlas", &review()).len(), 1);
    assert_eq!(proposed(&related, "Atlas 客户端", &review()).len(), 1);
    let mut shared = two_workspaces("NorthShelf", "BlueFin");
    for d in &mut shared {
        d.turns[0].push_str(" for Sunset");
    }
    assert_eq!(proposed(&shared, "Sunset", &review()).len(), 1);
    let mut docs = two_workspaces("NorthShelf", "BlueFin");
    for d in &mut docs {
        d.turns[0].push_str(" for Project Sunset");
    }
    assert_eq!(proposed(&docs, "Sunset", &review()).len(), 1);
}

#[test]
fn mirrored_independent_backlogs_are_not_one_shared_product() {
    let mut docs = two_workspaces("BrushBox", "FieldKit");
    for doc in &mut docs {
        doc.title.clear();
    }
    docs[2].workspace = Some("brush-box".into());
    // Each product gets the same three features in different wording and order.
    docs[3].turns[0] = "修复分页布局".into();
    for title in ["BrushBox", "绘图应用"] {
        let mut groups = proposed(&docs, title, &review());
        groups.sort_by_key(|g| g.ids[0].clone());
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].ids, ["s00", "s02", "s04"]);
        assert_eq!(groups[1].ids, ["s01", "s03", "s05"]);
    }
    // A single overlapping task or duplicate template is not such evidence.
    docs[3].turns[0] = "更新快捷键".into();
    assert_eq!(proposed(&docs, "绘图应用", &review()).len(), 1);
    for doc in &mut docs {
        doc.turns = vec!["检查图标颜色".into()];
    }
    assert_eq!(proposed(&docs, "绘图应用", &review()).len(), 1);
}

#[test]
fn mirrored_components_stay_together_when_the_product_is_named() {
    let mut docs = two_workspaces("RiverMap-Web", "RiverMap-Mobile");
    for doc in &mut docs {
        doc.title.clear();
    }
    docs[2].workspace = Some("river-map-web".into());
    docs[3].turns[0] = "修复分页布局".into();
    assert_eq!(proposed(&docs, "RiverMap", &review()).len(), 1);
    assert_eq!(proposed(&docs, "在线地图", &review()).len(), 1);
}

#[test]
fn stable_review_never_joins_colliding_groups_or_attaches_a_deferred_member() {
    let mut docs = two_workspaces("NorthShelf", "BlueFin");
    let mut extra = docs[1].clone();
    extra.id = "extra".into();
    docs.push(extra);
    let inputs = docs.iter().collect::<Vec<_>>();
    let plan = proposal(
        &json!({"projects":[["North Shelf 工作", ""],["NorthShelf", ""]],
        "by_id":{"1":1,"2":2,"3":1,"4":2,"5":1,"6":2,"7":0}})
        .to_string(),
        &inputs,
        &review(),
    )
    .unwrap();
    assert_eq!(plan.groups.len(), 2);
    assert_eq!(plan.groups[0].name, "North Shelf 工作");
    assert_eq!(plan.groups[1].name, "NorthShelf");
    assert_eq!(plan.groups[1].ids, ["s01", "s03", "s05"]);
}

#[test]
fn only_unpublishable_fragments_of_one_named_subject_can_rejoin_it() {
    let mut docs = project_rows(
        None,
        &[
            "Review salt marsh trails",
            "Check salt marsh budget",
            "Update salt marsh guide",
            "Prepare salt marsh photos",
            "Revise salt marsh exhibits",
            "Plan salt marsh tours",
        ],
    );
    docs[3].title = "salt marsh".into();
    let plan = |rows: &[planner::Input], votes: &[usize], authority: &Review| {
        let by_id = votes
            .iter()
            .enumerate()
            .map(|(i, v)| ((i + 1).to_string(), *v))
            .collect::<HashMap<_, _>>();
        let text = json!({"projects":[["盐沼巡护", ""], ["盐沼展览", ""]],"by_id":by_id});
        proposal(
            &text.to_string(),
            &rows.iter().collect::<Vec<_>>(),
            authority,
        )
        .unwrap()
        .groups
    };
    let votes = [1, 1, 1, 2, 2];
    let result = plan(&docs[..5], &votes, &review());
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].ids, ["s00", "s01", "s02", "s03", "s04"]);
    assert_eq!(plan(&docs, &[1, 1, 1, 2, 2, 2], &review()).len(), 2);
    assert_eq!(plan(&docs, &[1, 1, 1, 2, 2, 0], &review())[0].ids.len(), 3);
    let mut reserved = review();
    reserved.reserved.insert("盐沼展览".into());
    assert_eq!(plan(&docs[..5], &votes, &reserved)[0].ids.len(), 3);
    reserved.existing.push("盐沼展览".into());
    assert_eq!(plan(&docs[..5], &votes, &reserved).len(), 2);
    docs[3].title.clear();
    assert_eq!(plan(&docs[..5], &votes, &review()).len(), 2);
    docs[3].workspace = Some("MarshGallery".into());
    docs[3].title = "salt marsh".into();
    assert_eq!(plan(&docs[..5], &votes, &review()).len(), 2);
}

#[test]
fn a_named_project_outweighs_an_incidental_mention_in_a_stranded_vote() {
    let mut docs = project_rows(
        None,
        &[
            "飞舟项目：检查夜间模式",
            "飞舟项目：优化缩放手势",
            "飞舟项目：更新主题切换",
            "我指的是 飞舟 项目的导入助手",
        ],
    );
    docs[3].turns.push("还有 BrightField".into());
    let plan = |docs: &[planner::Input]| {
        let text =
            json!({"projects":[["飞舟",""],["BrightField",""]],"by_id":{"1":1,"2":1,"3":1,"4":2}});
        proposal(
            &text.to_string(),
            &docs.iter().collect::<Vec<_>>(),
            &review(),
        )
        .unwrap()
        .groups
    };
    assert_eq!(plan(&docs)[0].ids.len(), 4);
    docs[3].turns[1] = "另一个项目：BrightField".into();
    assert_eq!(plan(&docs)[0].ids.len(), 3);
    docs[3].turns[1] = "不属于飞舟项目".into();
    assert_eq!(plan(&docs)[0].ids.len(), 3);
}

#[test]
fn request_and_response_are_limited_to_project_assignments() {
    let docs = (1..=5).map(doc).collect::<Vec<_>>();
    let inputs = docs.iter().collect::<Vec<_>>();
    let mut answer = json!({"projects":[["OrbitDesk","layout"],["Maps","navigation"]], "by_id":{"1":1,"2":1,"3":1,"4":2,"5":0}});
    let plan = decode(&answer.to_string(), &inputs, &[]).unwrap();
    assert_eq!(plan.groups[0].ids.len(), 3);
    assert_eq!(plan.groups[1].ids, [docs[3].id.clone()]);
    assert!(!GOAL.contains("directions"));
    answer["directions"] = json!([["Other", [1, 2]]]);
    assert!(decode(&answer.to_string(), &inputs, &[]).is_none());
}

#[tokio::test]
async fn one_request_for_every_window_no_auto_write_or_second_paid_pass() {
    let _home = TestHome::new("flash-review");
    let mock = mock_agent();
    mock.default_data("list_models",json!({"models":[{"provider":"future","id":"selected","label":"Chosen","supportsImages":false,"thinkingLevel":"default","contextWindow":128000,"isDefault":true,"recommended":false}],"defaultModel":"future/selected","isScoped":false}));
    let server = MockPlatform::start().await;
    sign_in(server.url());
    server.push(
        "/client/v1/account/profile",
        200,
        json!({"user_id":"flash","email":""}),
    );
    let who = account::verified().await.unwrap().unwrap();
    who.prepare_directory().unwrap();
    let mut db = open(&who.path).unwrap();
    store_bound(
        &mut db,
        &json!({"op":"enable","enabled":true,"requestId":"enable","nowMs":1}),
        true,
        Some(&who),
        &[],
    )
    .unwrap();
    assert!(begin_scan(&mut db, "start", "", None, Some(1)).is_err());
    db.execute_batch("UPDATE council_decider SET enabled=1,revision=7")
        .unwrap();
    let generation = begin_scan(&mut db, "restart", "", None, Some(7))
        .unwrap()
        .unwrap();
    assert!(begin_scan(&mut db, "restart", "", None, Some(7))
        .unwrap()
        .is_none());
    let mut docs: Vec<_> = (1..=39).map(doc).collect();
    docs[1].title = "confidential".into();
    docs[1].workspace = Some("BlueSky".into());
    for (doc, label) in docs[36..]
        .iter_mut()
        .zip(["Blue-Sky", "Blue Sky", "BlueSky"])
    {
        doc.workspace = Some(label.into());
    }
    let mut votes = json!({});
    for i in 1..=39 {
        votes[i.to_string()] = json!(if i == 36 || i == 39 {
            0
        } else if i > 36 {
            3
        } else if i > 33 {
            2
        } else {
            1
        });
    }
    server.push(
        PATH,
        200,
        completion(
            &json!({"projects":[["OrbitDesk","layout"],["Tiny","subtopic"],["其他",""]],"by_id":votes})
                .to_string(),
        ),
    );
    let (plan, method) = discover(
        &who,
        &generation,
        7,
        Some("future/selected"),
        &docs,
        review(),
        &Examples::default(),
    )
    .await
    .unwrap();
    assert_eq!(method, "defaultModel");
    assert_eq!(plan.groups[0].ids.len(), 33);
    assert!(plan.groups[0].ids.contains(&docs[1].id));
    assert_eq!(
        plan.groups[1].ids,
        [docs[33].id.clone(), docs[34].id.clone()]
    );
    assert_eq!(plan.groups.len(), 3);
    assert_eq!(plan.groups[2].name, "Blue-Sky");
    assert_eq!(
        plan.groups[2].ids,
        docs[36..].iter().map(|d| d.id.clone()).collect::<Vec<_>>()
    );
    publish(
        &mut db,
        &generation,
        Counts {
            method: Some(method.into()),
            ..Counts::default()
        },
        plan,
        docs.iter().map(|d| (d.id.clone(), "v".into())).collect(),
    )
    .unwrap();
    let (job, groups) = page(&db, 0).unwrap();
    assert_eq!(job.summary()["method"], "defaultModel");
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].members.len() + groups[1].members.len(), 33);
    assert_eq!(groups[2].name, "Blue-Sky");
    assert_eq!(groups[2].members.len(), 3);
    assert!(assigned(&db).unwrap().is_empty());
    let calls = || {
        server
            .requests()
            .into_iter()
            .filter(|(_, url, _)| url.starts_with("/api/"))
            .collect::<Vec<_>>()
    };
    let sent = calls();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1, PATH);
    let raw = &sent[0].2;
    let body: Value = serde_json::from_str(raw).unwrap();
    assert_eq!(body["model"], "selected");
    assert!(body.get("thinking").is_none());
    assert!(body.get("tools").is_none());
    let input: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(input["existing"], json!([]));
    let rows = input["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 39);
    assert_eq!(rows[1]["t"], "confidential");
    assert_eq!(
        rows[35],
        json!({"id":36,"w":"OrbitDesk","t":"Report 36","u":["Prepare the layout","Check the illustrations"]})
    );
    for hidden in ["third-turn", "private-", "do-not-send", "/Users/"] {
        assert!(!raw.contains(hidden));
    }
    assert!(begin_scan(&mut db, "restart", &generation, None, Some(6)).is_err());
    assert_eq!(page(&db, 0).unwrap().1.len(), 3);
    let next = begin_scan(&mut db, "restart", &generation, None, Some(7))
        .unwrap()
        .unwrap();
    assert_eq!(
        discover(
            &who,
            &next,
            7,
            Some("future/selected"),
            &docs[..2],
            review(),
            &Examples::default()
        )
        .await
        .unwrap()
        .1,
        "local"
    );
    let huge: Vec<_> = (0..130)
        .map(|i| {
            let mut d = doc(i);
            d.turns = vec!["山".repeat(150); 2];
            d
        })
        .collect();
    assert_eq!(
        discover(
            &who,
            &next,
            7,
            Some("future/selected"),
            &huge,
            review(),
            &Examples::default()
        )
        .await
        .unwrap()
        .1,
        "localFallback"
    );
    let mut large = review();
    large.existing = (0..3000)
        .map(|i| planner::Target::from(format!("第{i}家医疗中心项目资料").as_str()))
        .collect();
    assert_eq!(
        discover(
            &who,
            &next,
            7,
            Some("future/selected"),
            &docs[..1],
            large,
            &Examples::default()
        )
        .await
        .unwrap()
        .1,
        "localFallback"
    );
    assert_eq!(calls().len(), 1);
    for changed in [Some("future/previous"), None] {
        let mut protected = review();
        protected
            .reserved
            .insert(cluster::product_key("Orbit Desk"));
        let (fallback, method) = discover(
            &who,
            &next,
            7,
            changed,
            &docs,
            protected,
            &Examples::default(),
        )
        .await
        .unwrap();
        assert_eq!(method, "localFallback");
        assert!(fallback
            .groups
            .iter()
            .all(|g| cluster::product_key(&g.name) != "orbitdesk"));
    }
    assert_eq!(calls().len(), 1);
    server.push(PATH, 200, completion(r#"{"projects":[],"by_id":{}}"#));
    let (plan, method) = discover(
        &who,
        &next,
        7,
        Some("future/selected"),
        &docs,
        review(),
        &Examples::default(),
    )
    .await
    .unwrap();
    assert_eq!(method, "localFallback");
    assert!(!plan.groups.is_empty());
    assert_eq!(calls().len(), 2);
    db.execute_batch("UPDATE council_decider SET revision=8,enabled=0")
        .unwrap();
    assert!(discover(
        &who,
        &next,
        7,
        Some("future/selected"),
        &docs,
        review(),
        &Examples::default()
    )
    .await
    .is_err());
    assert!(checkpoint(&db, &next, &Counts::default(), "ready").is_err());
    assert_eq!(calls().len(), 2);
}
