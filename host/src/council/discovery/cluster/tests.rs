use super::*;

fn chat(id: &str, user: &str, _assistant: &str) -> Features {
    extract(Document {
        id: id.into(),
        title: "New chat".into(),
        cwd: "/work/shared".into(),
        user: user.into(),
    })
}

fn document(id: &str, cwd: &str, title: &str, user: &str) -> Document {
    Document {
        id: id.into(),
        cwd: cwd.into(),
        title: title.into(),
        user: user.into(),
    }
}

#[test]
fn catch_alls_are_not_products_but_similar_names_survive() {
    for bucket in [
        "其他",
        "其它项目",
        " 其他 · 事项 ",
        "杂项",
        "未分类",
        "待归类会话",
        "Other",
        "OTHERS",
        "other projects",
        "MiSc.",
        "Miscellaneous Tasks",
        "Uncategorized",
        "catch-all",
    ] {
        assert!(catch_all(bucket), "{bucket}");
        assert!(!review_label(bucket), "{bucket}");
        assert!(workspace(bucket).is_none(), "{bucket}");
    }
    for name in [
        "OtherApp",
        "Other Worlds",
        "MiscTools",
        "其他语言学习",
        "星河项目",
    ] {
        assert!(!catch_all(name), "{name}");
        assert!(review_label(name), "{name}");
    }
    assert!(topic("Project Misc", "", std::iter::empty()).is_none());
}

#[test]
fn workspace_retains_only_a_plausible_product_basename() {
    for (path, label) in [
        (r"C:\Users\name\Blue_Sky\.worktrees\beta\src", "Blue Sky"),
        ("/home/name/FutureOS/./", "FutureOS"),
        ("/projects/星河", "星河"),
        ("/work/atlas-v2", "atlas-v2"),
    ] {
        assert_eq!(workspace(path).as_deref(), Some(label));
    }
    for path in [
        "",
        ".",
        "/",
        "C:\\",
        "/tmp",
        "/home/username",
        r"C:\Users\Someone",
        "/work/shared",
        "/work/Project",
        "/work/Notes",
        "/work/新建文件夹",
        "/work/project/../Atlas",
        "/home/name/.future/workspaces/chat/ReadableName",
        "/.worktrees/branch",
        "/work/.hidden",
        "/tmp/1789524",
        "/tmp/deadbeef",
        "/tmp/zxvtpqg",
        "/tmp/session-awning",
        "/tmp/a13b4c7",
        "/tmp/AEwBCdYAytlk",
        "/tmp/abcdefghijklmnopqrstuvwxyz",
        "/tmp/a7068669-dfc2-4c56-8035-34286d31ab7b",
        "/work/name@host",
        "/work/api_key",
        "/work/private-keys",
        "/work/auth-token",
        "https://host/example",
        "/work/Atlas\n",
        "/very-long/path/this-name-is-way-too-long-to-be-used-as-a-product-name",
    ] {
        assert_eq!(workspace(path), None, "{path}");
    }
}

#[test]
fn product_outweighs_module_and_repeated_task_but_not_a_different_named_product() {
    let docs = [
        document(
            "a",
            "/src/future-os",
            "Remote desktop",
            "Fix connection drops",
        ),
        document(
            "b",
            r"D:\FutureOS\.worktrees\council",
            "军机处",
            "增加军机处筛选",
        ),
        document("c", "/src/future-os", "Search", "FutureOS 搜索优化"),
        document(
            "d",
            "/src/future-os",
            "Search",
            "Fix connection drops\nProject Atlas",
        ),
        document(
            "e",
            "/src/future-os",
            "Search",
            "Project Aurora: fix connection drops",
        ),
        document("f", "/tmp", "Search", "Project Atlas: add offline maps"),
    ];
    let groups = group(docs.into_iter().map(extract).collect());
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].name, "future-os");
    assert_eq!(groups[0].ids, ["a", "b", "c"]);
    assert_eq!(groups[1].name, "Atlas");
    assert_eq!(groups[1].ids, ["d", "f"]);
    assert_eq!(groups[2].name, "Aurora");
}

#[test]
fn code_identifiers_do_not_split_a_workspace_or_join_unrelated_products() {
    let docs = [
        document("a", "/work/future-os", "projectId", "修复 projectId"),
        document("b", "/work/future-os", "接口", "更新 CouncilSnapshot"),
        document("c", "/work/future-os", "路由", "检查 projectId"),
        document("d", "/work/Atlas", "接口", "检查 projectId"),
        document(
            "e",
            "/work/future-os",
            "地图",
            "Project OrbitDesk: fix projectId",
        ),
    ];
    let groups = overview(docs.into_iter().map(extract).collect(), &HashSet::new());
    let members = |name: &str| &groups.iter().find(|g| g.name == name).unwrap().ids;
    assert_eq!(members("future-os"), &["a", "b", "c"]);
    assert_eq!(members("Atlas"), &["d"]);
    assert_eq!(members("OrbitDesk"), &["e"]);
}

#[test]
fn periodic_uses_clean_user_prose_and_workspace_without_assistant_evidence() {
    let existing = ["FutureOS".into(), "Atlas".into()];
    let doc = document(
        "a",
        "/work/future-os",
        "v2.1",
        "修复远程桌面\n```js\nfoo = 48263\n```",
    );
    let t = local_topic(&doc, &existing).unwrap();
    assert_eq!(t.name, "futureos");
    assert!(t.strong);
    let t = local_topic(&doc, &[]).unwrap();
    assert_eq!(t.name, "future-os");
    assert!(t.strong);
    let doc = document(
        "b",
        "/tmp",
        "New chat",
        "Fix 2 bugs\nProject Atlas\n~/src/main.rs\n~~~\nProject Other\n~~~",
    );
    assert_eq!(local_topic(&doc, &existing).unwrap().name, "atlas");
    assert_eq!(local_topic(&doc, &[]).unwrap().name, "Atlas");
    let doc = document("mixed", "/tmp", "远程桌面", "FutureOS 项目：修复远程桌面");
    assert_eq!(local_topic(&doc, &existing).unwrap().name, "futureos");
    assert!(
        topic("Project Atlas", "", std::iter::empty())
            .unwrap()
            .strong
    );
    let doc = document(
        "c",
        "/work/shared",
        "OrbitDesk navigation",
        "Fix OrbitDesk `src/foo.rs` crash 2",
    );
    let t = local_topic(&doc, &[]).unwrap();
    assert_eq!(t.name, "OrbitDesk");
    assert!(t.strong);
    for (cwd, title, user) in [
        ("/work/FutureOS", "Project Orion", "Add navigation"),
        ("/work/FutureOS", "", "Project Orion"),
        ("/work/FutureOS", "Atlas", "Fix night mode"),
        ("/work/Orion", "", "Atlas routes"),
        ("/work/FutureOS", "", "continue"),
        ("/work/FutureOS", "", "do not use FutureOS"),
        ("/work/FutureOS", "", "保密：修复远程桌面"),
        ("/work/FutureOS", "", "检查接口\nAPI_KEY=unsafe"),
        ("/work/FutureOS", "", "不是当前项目"),
        ("/work/FutureOS", "", "```\nProject Atlas\n```"),
        ("/tmp", "", "Project Atlas 12345"),
        ("/tmp", "", "Project Atlas and Project Orion"),
    ] {
        assert!(
            local_topic(&document("x", cwd, title, user), &existing).is_none(),
            "{user}"
        );
    }
    assert!(local_topic(
        &document("x", "/src/future-os", "", "分析客户需求"),
        &["Future OS".into(), "FutureOS".into()]
    )
    .is_none());
}

#[test]
fn follows_bilingual_subjects_across_workspaces_not_boilerplate() {
    let boilerplate = "All tests passed. Updated release checklist and migration instructions.";
    let groups = group(vec![
        chat("a", "请帮我整理海上风电场选址方案。", boilerplate),
        chat("b", "Please review the coral reef survey", boilerplate),
        chat("c", "优化海上风电成本分析", "海上风电预测已更新"),
        extract(Document {
            id: "d".into(),
            title: "继续".into(),
            cwd: "D:\\biology".into(),
            user: "Add coral reef photographs".into(),
        }),
        chat("e", "请帮我分析咖啡豆烘焙曲线", boilerplate),
    ]);
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].ids, ["a", "c"]);
    assert_eq!(groups[0].name, "海上风电");
    assert_eq!(groups[1].ids, ["b", "d"]);
    assert_eq!(groups[1].name, "coral reef");
    assert_eq!(groups[2].name, "咖啡豆烘焙曲线");
}

#[test]
fn review_recognizes_spaced_declarations_and_workspace_spellings() {
    let docs = [
        document("a", "/repos/mint-glade", "", "检查分页边界"),
        document("b", "/tmp", "", "Project Mint-Glade: publish"),
        document("c", "/tmp", "", "Update MintGlade navigation"),
        document("d", "/tmp", "", "我指的是 秋水 项目的图例"),
        document("e", "/tmp", "", "给秋水  项目准备目录"),
        document("f", "/tmp", "", "秋水项目：核对展台"),
    ];
    let groups = overview(docs.into_iter().map(extract).collect(), &HashSet::new());
    let members = |key: &str| {
        let mut ids = groups
            .iter()
            .find(|g| product_key(&g.name) == key)
            .unwrap()
            .ids
            .clone();
        ids.sort();
        ids
    };
    assert_eq!(members("mintglade"), ["a", "b", "c"]);
    assert_eq!(members("秋水"), ["d", "e", "f"]);
}

#[test]
fn explicit_project_names_beat_identical_tasks() {
    let groups = group(vec![
        chat("1", "Project Atlas: add offline maps", ""),
        chat("2", "Project Aurora: add offline maps", ""),
        chat("3", "继续 Atlas 项目的路线规划", ""),
        chat("4", "项目名称：星河。请设计招生海报", ""),
        chat("5", "星河项目需要调研竞品", ""),
    ]);
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].name, "Atlas");
    assert_eq!(groups[0].ids, ["1", "3"]);
    assert_eq!(groups[1].name, "Aurora");
    assert_eq!(groups[2].name, "星河");
    assert_eq!(groups[2].ids, ["4", "5"]);
}

#[test]
fn assistant_cannot_supply_missing_subject_or_drown_out_human_goal() {
    let groups = group(vec![
        chat("1", "继续", "已完成古籍修复展览海报"),
        chat("2", "古籍修复预算", ""),
        chat(
            "3",
            "Prepare whale migration maps",
            &"ocean currents\n".repeat(500),
        ),
        chat("4", "ok", "The limestone quarry closes tomorrow."),
        chat("5", "limestone quarry costs", ""),
    ]);
    assert_eq!(groups.len(), 5);
    assert_eq!(groups[0].name, "未命名项目");
    assert_eq!(groups[1].name, "古籍修复预算");
    assert_eq!(groups[2].name, "whale migration");
    assert_eq!(groups[3].name, "未命名项目");
    assert_eq!(groups[4].ids, ["5"]);
}

#[test]
fn repeated_chat_prompts_are_not_projects_or_shared_prefixes() {
    let mut docs = Vec::new();
    for (n, text) in [
        "你有什么技能？",
        "进展？",
        "项目进展？",
        "只回复 OK",
        "会话总管转达 · 需要你执行 · 非用户本人",
        "你有哪些技能？",
        "进展如何？",
        "只回复一个数字",
        "星河项目的进展如何？",
        "只回复 OK。海上风电的预算",
        "航天进展年鉴",
        "会话总管转达 · 需要你执行 · 非用户本人\n星河项目的预算",
    ]
    .into_iter()
    .enumerate()
    {
        for i in 0..3 {
            docs.push(extract(document(&format!("{n}-{i}"), "", text, text)));
        }
    }
    let groups = overview(docs, &HashSet::new());
    let mut names: Vec<_> = groups
        .iter()
        .map(|g| (g.name.as_str(), g.ids.len()))
        .collect();
    names.sort_unstable();
    assert_eq!(names, [("星河", 6), ("海上风电", 3), ("航天进展年鉴", 3)]);
}

#[test]
fn review_keeps_dominant_subjects_and_title_corroborated_prefixes() {
    let docs = [
        "印刷报价",
        "入场时间",
        "官方海报",
        "展品目录",
        "导览地图",
        "志愿排班",
    ];
    let mut input: Vec<_> = docs
        .iter()
        .enumerate()
        .map(|(i, topic)| {
            let title = if i == 2 { "版画联展" } else { "" };
            extract(document(
                &i.to_string(),
                "/tmp",
                title,
                &format!("版画联展{topic}"),
            ))
        })
        .collect();
    input.push(chat("unrelated", "春季花期", ""));
    let groups = overview(input, &HashSet::new());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "版画联展");
    assert_eq!(groups[0].ids.len(), 6);
    let single_topic = (0..8)
        .map(|i| chat(&i.to_string(), "Review coral reef", ""))
        .collect();
    let groups = overview(single_topic, &HashSet::new());
    assert_eq!(groups[0].name, "coral reef");
    assert_eq!(groups[0].ids.len(), 8);
}

#[test]
fn review_prefers_repeated_subjects_to_a_shared_request_template() {
    let docs = [
        "山茶画展的海报",
        "山茶画展的灯光",
        "山茶画展的场地",
        "港口夜市的预算",
        "港口夜市的摊位",
        "港口夜市的许可",
        "煮咖啡",
    ];
    let groups = overview(
        docs.iter()
            .enumerate()
            .map(|(i, text)| {
                chat(
                    &i.to_string(),
                    &format!("Include a brief outline. {text}"),
                    "",
                )
            })
            .collect(),
        &HashSet::new(),
    );
    let mut summary: Vec<_> = groups
        .iter()
        .map(|g| (g.name.as_str(), g.ids.len()))
        .collect();
    summary.sort();
    assert_eq!(summary, [("山茶画展", 3), ("港口夜市", 3)]);
}

#[test]
fn review_keeps_comparisons_and_non_identifying_tasks_out_of_named_products() {
    let docs = [
        ("a", "Compare Project Pebble and Project Lotus"),
        ("b", "Project Pebble: quarterly budget"),
        ("c", "Project Lotus: quarterly budget"),
        ("d", "Project Pebble: print flyers"),
        ("e", "Project Lotus: book venues"),
        ("f", "Check quarterly budget"),
    ];
    for offset in 0..docs.len() {
        let mut input = docs.map(|(id, text)| chat(id, text, ""));
        input.rotate_left(offset);
        let groups = overview(input.into(), &HashSet::new());
        let mut records: Vec<_> = groups.into_iter().map(|g| (g.name, g.ids)).collect();
        records.sort();
        assert_eq!(
            serde_json::json!(records),
            serde_json::json!([["Lotus", ["c", "e"]], ["Pebble", ["b", "d"]]])
        );
    }
}

#[test]
fn no_title_only_matches_no_transitive_bridge_or_weak_word_match() {
    let title = |id: &str| {
        extract(Document {
            id: id.into(),
            cwd: String::new(),
            title: "Lunar landing".into(),
            user: String::new(),
        })
    };
    let groups = group(vec![
        title("first"),
        title("second"),
        chat("a", "lunar landing", ""),
        chat("b", "lunar landing; tidal currents", ""),
        chat("c", "tidal currents", ""),
        chat("d", "tidal power", ""),
        chat("e", "power station", ""),
        chat("e", "lunar landing", ""),
    ]);
    assert_eq!(groups.len(), 6);
    assert_eq!(groups[0].name, "Lunar landing");
    assert_eq!(groups[2].ids, ["a", "b"]);
    assert_eq!(groups[3].ids, ["c"]);
    assert!(group(Vec::new()).is_empty());
}

#[test]
fn recognises_product_names_and_two_independent_words() {
    let groups = group(vec![
        chat("a", "Build a timeline in OrbitDesk", ""),
        chat("b", "改进 OrbitDesk 导航栏", ""),
        chat("c", "compare glacier and sediment", ""),
        chat("d", "sediment near the glacier", ""),
    ]);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].name, "OrbitDesk");
    assert_eq!(groups[1].ids, ["c", "d"]);
}

#[test]
fn short_names_and_goals_survive_repeated_instructions() {
    let template = "请严格遵守以下规则并检查所有改动。\nFollow these rules: use best practices.\n";
    let chats = [
        "星河项目需要准备路演",
        "星河财务预算",
        "整理博物馆的资料",
        "博物馆展品",
        "植物园路线",
        "音乐节排期",
        "滑雪场门票",
    ];
    let groups = group(
        chats
            .iter()
            .enumerate()
            .map(|(i, goal)| {
                chat(
                    &i.to_string(),
                    &format!("{template}{goal}"),
                    "Project CommonTool: finished successfully",
                )
            })
            .collect(),
    );
    assert_eq!(groups.len(), 5);
    assert_eq!(groups[0].name, "星河");
    assert_eq!(groups[0].ids, ["0", "1"]);
    assert_eq!(groups[1].name, "博物馆");
    assert_eq!(groups[1].ids, ["2", "3"]);
    assert_eq!(groups[2].name, "植物园路线");
}

#[test]
fn secrets_paths_and_code_are_not_subjects() {
    let groups = group(vec![
        chat("a", "密钥：私人密码\nAuthorization: Bearer SuperPrivate\nAPI_KEY=val\ncontact@example.org\n```\nPrivateValue\n```\n/Users/private\nS3cr3t", ""),
        chat("b", "Please help me write a detailed report about coastal erosion with examples.\nsk-fake-credential", ""),
    ]);
    assert_eq!(groups[0].name, "未命名项目");
    assert_eq!(groups[1].name, "coastal erosion");
}

#[test]
fn bounded_features_and_postings_do_not_limit_members_or_total_results() {
    let many = (0..500)
        .map(|i| format!("观测样本{}", char::from_u32(0x6000 + i).unwrap()))
        .collect::<Vec<_>>()
        .join("，");
    assert_eq!(chat("a", &many, "").terms.len(), TERMS);
    let docs = (0..2000).map(|i| {
        chat(
            &i.to_string(),
            if i % 2 == 0 {
                "Project Cedar: survey"
            } else {
                "survey"
            },
            "",
        )
    });
    let groups = group(docs.collect());
    assert_eq!(groups.len(), 1001);
    assert_eq!(groups[0].ids.len(), 1000);
    assert_eq!(groups[0].ids.last().unwrap(), "1998");
    assert_eq!(groups.last().unwrap().ids, ["1999"]);
}

#[test]
fn preserve_the_subject_instead_of_the_imperative_or_the_answer_format() {
    let docs = vec![
        chat(
            "report",
            "Choose a format for the offline report",
            "Two formats are available.\nThe detailed report is ready.",
        ),
        chat(
            "same",
            "Review our offline report and send corrections",
            "OK",
        ),
        chat(
            "other",
            "Choose a location for the family picnic",
            "Two options are available.",
        ),
        chat("book", "请帮我核对《山行春刊》的印刷报价。", ""),
        chat("cover", "继续调整山行春刊的封面。", ""),
    ];
    let groups = group(docs);
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].name.to_lowercase(), "offline report");
    assert_eq!(groups[0].ids, ["report", "same"]);
    assert_eq!(groups[1].name, "family picnic");
    assert_eq!(groups[2].name, "山行春刊");
}

#[test]
fn longer_chinese_subjects_stay_intact_despite_generic_titles_and_requests() {
    let groups = group(vec![
        chat("a", "社区读书会的下次活动定在周六吧。", ""),
        chat("b", "我要比较社区读书会的两个场地。", ""),
        chat("c", "这期刊物还要检查几次出血线？", ""),
        chat("d", "给周末全家野餐准备防晒用品。", ""),
        chat("e", "这个项目叫做山茶花摄影展，请帮我整理计划。", ""),
        chat("f", "给山茶花摄影展补充展品目录。", ""),
    ]);
    assert_eq!(groups.len(), 4);
    assert_eq!(groups[0].name, "社区读书会");
    assert_eq!(groups[1].name, "出血线");
    assert_eq!(groups[2].name, "周末全家野餐");
    assert_eq!(groups[3].name, "山茶花摄影展");
}
