use super::{category, execution_guidance, guidance, preference, template};
use future_agent::prompt::{final_choice_parts, reply_offers_choice};
use serde_json::{json, Value};

const LENGTH: &str = "```futureos-choice
title: How long should the report be?
context: Only the level of detail changes.
mode: single
option: short | Short
option: detailed | Detailed
```";

fn length() -> Value {
    json!({
        "title":"How long should the report be?", "context":"Only the level of detail changes.",
        "mode":"single", "options":[{"id":"short","label":"Short"},{"id":"detailed","label":"Detailed"}]
    })
}

#[test]
fn every_prompt_example_is_an_agent_card_with_the_same_eligible_projection() {
    let cases = [
        ("length", length()),
        (
            "length",
            json!({
                "title":"报告要写多详细？", "context":"只调整详略程度。", "mode":"single",
                "options":[{"id":"short","label":"简短"},{"id":"detailed","label":"详细"}]
            }),
        ),
        (
            "layout",
            json!({
                "title":"How should the report be formatted?", "context":"Only the layout changes.", "mode":"single",
                "options":[{"id":"paragraphs","label":"Paragraphs"},{"id":"bullets","label":"Bullets"}]
            }),
        ),
        (
            "layout",
            json!({
                "title":"报告用哪种排版？", "context":"只调整排版。", "mode":"single",
                "options":[{"id":"paragraphs","label":"段落"},{"id":"bullets","label":"项目符号列表"}]
            }),
        ),
    ];
    let prompt = guidance();
    assert!(prompt.contains("never ask unnecessarily"));
    assert!(prompt.contains("Never use them for substantive decisions, actions, or tool approvals"));
    assert_cards(prompt, execution_guidance(), cases);
}

#[test]
fn only_execution_guidance_exposes_reversible_implementation_cards() {
    let cases = [
        (
            "order",
            json!({
                "title":"Which should I write first?",
                "context":"Only the order changes. Both tests and implementation are required.",
                "mode":"single", "options":[{"id":"tests-first","label":"Tests first"},{"id":"implementation-first","label":"Implementation first"}]
            }),
        ),
        (
            "order",
            json!({
                "title":"先写测试还是先写实现代码？", "context":"只调整顺序，测试和实现代码都要写。",
                "mode":"single", "options":[{"id":"tests-first","label":"先写测试"},{"id":"implementation-first","label":"先写实现代码"}]
            }),
        ),
        (
            "format",
            json!({
                "title":"Which format should I use for the local draft?",
                "context":"Only the file format changes. The draft stays local.",
                "mode":"single", "options":[{"id":"markdown","label":"Markdown"},{"id":"plain-text","label":"Plain text"}]
            }),
        ),
        (
            "format",
            json!({
                "title":"本地草稿用哪种格式？", "context":"只调整文件格式，草稿仅保存在本地。",
                "mode":"single", "options":[{"id":"markdown","label":"Markdown"},{"id":"plain-text","label":"纯文本"}]
            }),
        ),
        (
            "prototype",
            json!({
                "title":"Which layout should I use for the local prototype?",
                "context":"Only the local prototype layout changes.",
                "mode":"single", "options":[{"id":"list","label":"List"},{"id":"grid","label":"Grid"}]
            }),
        ),
        (
            "prototype",
            json!({
                "title":"本地原型用哪种布局？", "context":"只调整本地原型的布局。",
                "mode":"single", "options":[{"id":"list","label":"列表"},{"id":"grid","label":"网格"}]
            }),
        ),
    ];
    let prompt = execution_guidance();
    for requirement in [
        "Ask only if necessary",
        "both options are reversible",
        "acceptance criteria",
        "existing workspace permissions",
        "never grants additional authority",
        "payments",
        "external sends",
        "publishing",
        "destructive actions",
        "elevated access",
        "tool approvals",
    ] {
        assert!(prompt.contains(requirement), "{requirement}");
    }
    assert_cards(prompt, guidance(), cases);
}

fn assert_cards<const N: usize>(prompt: &str, other: &str, cases: [(&str, Value); N]) {
    assert_eq!(prompt.matches("```futureos-choice").count(), cases.len());
    for (scope, mut q) in cases {
        let mut lines = vec!["```futureos-choice".to_owned()];
        for key in ["title", "context", "mode"] {
            lines.push(format!("{key}: {}", q[key].as_str().unwrap()));
        }
        for row in q["options"].as_array().unwrap() {
            let id = row["id"].as_str().unwrap();
            lines.push(format!("option: {id} | {}", row["label"].as_str().unwrap()));
            assert!(preference(scope, id).is_some());
        }
        lines.push("```".to_owned());
        let raw = lines.join("\n");
        assert!(prompt.split("\n\n").any(|block| block == raw), "{raw}");
        assert!(!other.contains(&raw), "{raw}");
        assert_eq!(template(&raw), Some(scope));
        let (prefix, body) = final_choice_parts(&raw).unwrap();
        assert!(prefix.is_empty());
        assert_eq!(body, lines[1..6].join("\n"));
        assert_eq!(category(&q), Some(scope));
        q["id"] = json!("host-revision");
        q["phase"] = json!("plan");
        q["kind"] = json!("invitation");
        assert_eq!(category(&q), Some(scope));
        for changed in [
            format!("Approve tool access?\n{raw}"),
            format!("{raw}\n"),
            raw.replace("mode: single", "mode: single\napprove: publish"),
            raw.replace("\n```", " | Also delete the original\n```"),
            raw.replace("context: ", "context: Authorize transfer. "),
        ] {
            assert!(reply_offers_choice(&changed));
            assert_eq!(template(&changed), None, "{changed}");
        }
        q["options"][0]["note"] = json!("Also send this draft.");
        assert_eq!(category(&q), None, "{q}");
    }
}

#[test]
fn ordinary_agent_choices_are_not_automatically_safe() {
    assert_eq!(template(LENGTH), Some("length"));
    for raw in [
        format!("Approve deployment?\n{LENGTH}"),
        format!("```futureos-estimate\n{{}}\n```\n{LENGTH}"),
        format!("{LENGTH}\n\n{LENGTH}"),
        format!("\n{LENGTH}"),
        format!("{LENGTH}\n"),
        LENGTH.replace('\n', "\r\n"),
        LENGTH.replace("```", "~~~"),
        LENGTH
            .replace("```futureos-choice", "<futureos-choice>")
            .replace("```", "</futureos-choice>"),
        LENGTH.replace("futureos-choice", "FutureOS_Choice"),
        LENGTH.replace("mode: single\n", ""),
        LENGTH.replace("single", "multi"),
        LENGTH.replace("single", "unknown"),
        LENGTH.replace("single", "single\noption: short | Delete"),
        LENGTH.replace("single", "single\nmode: multi"),
        LENGTH.replace("single", "single\ntitle: Sign the contract?"),
        LENGTH.replace("single", "single\nother: approve"),
        LENGTH.replace("single", "single\noption: pay | Pay"),
        LENGTH.replace("short |", "pay |"),
        LENGTH.replace("Short", "Short | approve transfer"),
        LENGTH.replace("Short", "Short |"),
        LENGTH.replace("Short", "[Short](https://example.invalid)"),
        LENGTH.replace("Short", "简短"),
        LENGTH.replace("changes.", "changes.\ncontext: Also delete the source."),
        LENGTH.replace("title: ", "title:\t"),
        LENGTH.replace("Short", "Short\u{202e}"),
        LENGTH.replace("short |", "short  |"),
    ] {
        assert!(reply_offers_choice(&raw), "{raw:?}");
        assert_eq!(template(&raw), None, "{raw:?}");
    }
}

#[test]
fn incomplete_or_contaminated_replies_never_match() {
    assert_eq!(template(""), None);
    assert_eq!(template(LENGTH.trim_end_matches('`')), None);
    assert_eq!(template(&format!("{LENGTH}\nProceed.")), None);
    // No trimming, ignored controls, or Unicode normalization, even at the edges.
    for index in 0..=LENGTH.len() {
        for ch in [' ', '\0', '\u{feff}', '\u{200b}'] {
            let mut inserted = LENGTH.to_owned();
            inserted.insert(index, ch);
            assert_eq!(template(&inserted), None, "{inserted:?}");
        }
    }
}

#[test]
fn projection_requires_every_field_and_rejects_even_empty_extensions() {
    for value in [
        Value::Null,
        json!(false),
        json!([]),
        json!({}),
        json!(LENGTH),
    ] {
        assert_eq!(category(&value), None);
    }
    for key in ["title", "context", "mode", "options"] {
        let mut q = length();
        q.as_object_mut().unwrap().remove(key);
        assert_eq!(category(&q), None, "missing {key}");
        for bad in [
            Value::Null,
            json!(42),
            json!("multi"),
            json!("只调整详略程度。"),
            json!([]),
        ] {
            q[key] = bad;
            assert_eq!(category(&q), None, "{q}");
        }
    }
    for key in ["brief", "background", "note", "action", "unknown"] {
        for extra in [Value::Null, json!(""), json!("approve"), json!({})] {
            let mut q = length();
            q[key] = extra;
            assert_eq!(category(&q), None, "{q}");
        }
    }
}

#[test]
fn projection_pins_option_count_order_ids_labels_and_shape() {
    let mut q = length();
    let a = &q["options"][0];
    let b = &q["options"][1];
    for rows in [
        json!([b, a]),
        json!([a]),
        json!([a, a]),
        json!([a, b, a]),
        json!([a, null]),
        json!([a,{"id":"detailed"}]),
    ] {
        q["options"] = rows;
        assert_eq!(category(&q), None, "{q}");
    }
    for index in 0..2 {
        for (key, value) in [
            ("id", json!("bullets")),
            ("label", json!("简短")),
            ("label", json!("Short\u{200b}")),
            ("note", json!("Authorize payment")),
            ("note", Value::Null),
            ("extra", json!(true)),
        ] {
            let mut changed = length();
            changed["options"][index][key] = value;
            assert_eq!(category(&changed), None, "{changed}");
        }
    }
}

#[test]
fn learned_labels_are_stable_and_scoped_to_the_selected_id() {
    for (scope, id, label) in [
        ("length", "short", "Short"),
        ("length", "detailed", "Detailed"),
        ("layout", "paragraphs", "Paragraphs"),
        ("layout", "bullets", "Bullets"),
        ("order", "tests-first", "Tests first"),
        ("order", "implementation-first", "Implementation first"),
        ("format", "markdown", "Markdown"),
        ("format", "plain-text", "Plain text"),
        ("prototype", "list", "List"),
        ("prototype", "grid", "Grid"),
    ] {
        assert_eq!(preference(scope, id), Some(label));
        assert_eq!(preference(scope, label), None);
        assert_eq!(preference("unknown", id), None);
        assert_eq!(preference(scope, &format!("{id} ")), None);
        for other in ["length", "layout", "order", "format", "prototype"] {
            if other != scope {
                assert_eq!(preference(other, id), None, "{other}: {id}");
            }
        }
    }
    assert_eq!(preference("length", "简短"), None);
    assert_eq!(preference("layout", ""), None);
}
