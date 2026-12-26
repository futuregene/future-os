use super::*;

fn chat(id: &str, user: &str, assistant: &str) -> Features {
    extract(Document {
        id: id.into(),
        title: "New chat".into(),
        cwd: "/work/shared".into(),
        user: user.into(),
        assistant: assistant.into(),
    })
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
            assistant: "The survey is complete.".into(),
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
fn assistant_can_supply_missing_subject_but_not_drown_out_human_goal() {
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
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].name, "古籍修复");
    assert_eq!(groups[1].name, "whale migration");
    assert_eq!(groups[2].ids, ["4", "5"]);
}

#[test]
fn no_title_only_matches_no_transitive_bridge_or_weak_word_match() {
    let title = |id: &str| {
        extract(Document {
            id: id.into(),
            cwd: String::new(),
            title: "Lunar landing".into(),
            user: String::new(),
            assistant: String::new(),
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
