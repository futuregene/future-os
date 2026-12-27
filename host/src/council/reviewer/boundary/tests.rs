use super::{category, guidance, preference, template};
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
    assert_eq!(prompt.matches("```futureos-choice").count(), cases.len());
    assert!(prompt.contains("never ask unnecessarily"));
    assert!(prompt.contains("Never use them for substantive decisions, actions, or tool approvals"));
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
        assert_eq!(template(&raw), Some(scope));
        let (prefix, body) = final_choice_parts(&raw).unwrap();
        assert!(prefix.is_empty());
        assert_eq!(body, lines[1..6].join("\n"));
        assert_eq!(category(&q), Some(scope));
        q["id"] = json!("host-revision");
        q["phase"] = json!("plan");
        q["kind"] = json!("invitation");
        assert_eq!(category(&q), Some(scope));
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
    ] {
        assert_eq!(preference(scope, id), Some(label));
        assert_eq!(preference(scope, label), None);
        assert_eq!(preference("unknown", id), None);
        assert_eq!(preference(scope, &format!("{id} ")), None);
    }
    assert_eq!(preference("length", "bullets"), None);
    assert_eq!(preference("layout", "short"), None);
    assert_eq!(preference("length", "简短"), None);
    assert_eq!(preference("layout", ""), None);
}
