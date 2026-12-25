use super::*;
use crate::{
    agent::Pricing,
    llm::schema::FinishReason,
    types::{AgentMessage, ContentBlock, FunctionDef, ToolDef},
};
use protocol::{Prompt, Reply};

pub(super) fn fixture() -> (ResolvedModelTarget, ModelRequest) {
    let m = catalogue("gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)", true).remove(0);
    (
        ResolvedModelTarget::from_model(&m, String::new(), None, Some(64)).unwrap(),
        ModelRequest {
            model: m.id,
            system_prompt: "policy\n# More\nkeep".into(),
            messages: vec![AgentMessage::new_user("user", json!("hello"))],
            tools: vec![ToolDef {
                tool_type: "function".into(),
                function: FunctionDef {
                    name: "read".into(),
                    description: "read file".into(),
                    parameters: json!({"type":"object"}),
                },
            }],
        },
    )
}
fn result(text: &str) -> Value {
    json!({"num_turns":1,"status":"SUCCESS","response":text,"usage":{"input_tokens":40,"output_tokens":8,"cache_read_tokens":60,"thinking_tokens":3,"total_tokens":48}})
}
#[test]
fn exact_native_ids_no_invented_prices_or_modalities() {
    let rows=catalogue("gemini-4-neon-high\tNeon (High)\r\ngemini-4-neon-high\tduplicate\n--resume\tbad\n../id\tbad\nnew\tFuture\nwarning",false);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, "gemini-4-neon");
    assert_eq!(rows[0].name, "Antigravity · Neon");
    assert_eq!(rows[0].thinking_levels, ["high"]);
    assert!(rows[0].reasoning);
    assert_eq!(rows[0].default_thinking_level.as_deref(), Some("high"));
    assert_eq!(rows[0].context_window, 512_000);
    assert_eq!(rows[1].id, "new");
    assert_eq!(rows[1].input, ["text"]);
    assert!(rows[1].thinking_levels.is_empty());
    assert!(Pricing::new("", Some(&rows[0])).priced());
    assert!(!Pricing::new("", Some(&rows[1])).priced());
    assert_eq!(rows[1].declared_output_limit, None);
}
#[test]
fn check_handshake_before_sending_history() {
    let hello = json!({"event":"init","conversation_id":"a","init":{"model":"m","agent":"name","permission_mode":"strict"}});
    assert_eq!(protocol::check_init(&hello, "m", "name").unwrap(), "a");
    for field in ["model", "agent", "permission_mode"] {
        let mut wrong = hello.clone();
        wrong["init"][field] = json!("other");
        assert!(protocol::check_init(&wrong, "m", "name").is_err());
    }
}
#[test]
fn one_system_section_and_no_reasoning_or_image_payloads() {
    let (target, mut request) = fixture();
    request.messages[0]
        .content
        .push(ContentBlock::reasoning("private", Default::default()));
    let p = Prompt::new(&target, &request).unwrap();
    assert_eq!(p.input_from(0).lines().count(), 1);
    assert!(p.input_from(0).contains("hello"));
    assert!(!p.input_from(0).contains("policy"));
    assert!(!p.input_from(0).contains("private"));
    let agent = p.agent("name");
    assert!(agent.contains("excludeDefaultComponents: true\ntools: []"));
    assert!(agent.contains("policy\n## More"));
    request.messages[0].content.push(ContentBlock::Image {
        image_url: Default::default(),
    });
    assert!(Prompt::new(&target, &request).is_err());
}
#[test]
fn no_double_counted_reasoning_or_stream_tail() {
    let (t, r) = fixture();
    let mut reply = Reply::default();
    let prompt = Prompt::new(&t, &r).unwrap();
    let step = json!({"step_type":"agent_response","text_delta":"HEL","usage":{"total_tokens":1}});
    assert_eq!(reply.step(&step, true).unwrap().len(), 2);
    let events = reply
        .finish(&result("HELLO"), &prompt, 1, &mut Default::default())
        .unwrap();
    assert!(matches!(&events[0],Event::TextDelta{text,..} if text=="LO"));
    let Event::Finish {
        usage: Some(u),
        reason: FinishReason::Stop,
    } = events.last().unwrap()
    else {
        panic!()
    };
    assert_eq!(
        (u.prompt_tokens, u.completion_tokens, u.total_tokens),
        (100, 8, 108)
    );
    assert_eq!(
        (u.cache_read_tokens, u.reasoning_tokens),
        (Some(60), Some(3))
    );
}
#[test]
fn request_scoped_tool_is_never_shown_and_must_be_complete() {
    let (t, r) = fixture();
    let mut reply = Reply::default();
    let prompt = Prompt::new(&t, &r).unwrap();
    let call = json!({"ServerName":prompt.server,"ToolName":"read","Arguments":{"path":"demo"}});
    let done = prompt.call(&call, 0).unwrap();
    assert!(
        matches!(&done[..],[Event::ToolInputStart{..},Event::ToolInputEnd{name,..}] if name=="read")
    );
    assert!(Prompt::new(&t, &r).unwrap().call(&call, 0).is_err());
    let mut bad = call;
    bad["ToolName"] = json!("shell");
    assert!(prompt.call(&bad, 0).is_err());
    for chunk in ["FUT", "URE_TOOL {}"] {
        assert!(reply.delta(chunk, true).unwrap().is_empty());
    }
    assert!(reply
        .finish(
            &result("FUTURE_TOOL {}"),
            &prompt,
            1,
            &mut Default::default()
        )
        .is_err());
    assert!(reply.step(&json!({"step_type":"tool"}), true).is_err());
}
#[test]
fn error_redaction_incomplete_turns_and_bad_usage() {
    for (message, marker) in [
        (
            "no messages fit within the context token budget",
            "active context",
        ),
        ("total inline media exceeds 30MB limit", "30 MiB"),
        ("audio: media exceeds 20MB limit", "20 MiB"),
    ] {
        let msg = protocol::diagnostic(&json!({"error":format!("private: {message}")}));
        assert!(msg.contains(marker) && !msg.contains("private"));
    }
    let (t, r) = fixture();
    let p = Prompt::new(&t, &r).unwrap();
    for (key, value) in [
        ("status", json!("ERROR")),
        ("num_turns", json!(2)),
        ("usage", json!({})),
        ("finished_reason", json!("error")),
    ] {
        let mut v = result("bad");
        v[key] = value;
        v["error"] = json!("HTTP 429 secret-prompt");
        let err = Reply::default()
            .finish(&v, &p, 1, &mut Default::default())
            .unwrap_err()
            .to_string();
        assert!(!err.contains("secret-prompt"));
    }
}

#[test]
fn gemini_budgets_use_the_route_and_exact_variant() {
    let rows=catalogue("gemini-4-neon-xhigh\tNeon\ngemini-4-argon-low\tArgon\ngemini-3.1-pro-high\tPro\ngemini-4-neon-unknown\tOther", true);
    assert_eq!(rows[0].id, "gemini-4-neon");
    assert_eq!(rows[0].thinking_levels, ["xhigh"]);
    assert_eq!(rows[0].default_thinking_level, None);
    assert_eq!(rows[0].context_window, 1_048_576);
    assert!(rows[0].input_modalities().image);
    assert_eq!(rows[0].declared_output_limit, Some(65536));
    assert_eq!(rows[1].declared_output_limit, Some(32768));
    assert_eq!(rows[2].declared_output_limit, Some(65535));
    assert_eq!(rows[3].id, "gemini-4-neon-unknown");
    assert_eq!(rows[3].declared_output_limit, None);
    assert!(!rows[3].input_modalities().image);
}

#[test]
fn groups_combined_variants_into_model_and_thinking_levels() {
    let raw = "gemini-helium-high\tGemini Helium (High)\n\
               gemini-helium-xhigh\tGemini Helium (XHigh)\n\
               gemini-helium-medium\tGemini Helium (Medium)\n\
               gemini-helium-low\tGemini Helium (Low)\n\
               gemini-helium-high\tGemini Helium (High) duplicate\n\
               gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\n\
               gemini-4-hydrogen-medium\tGemini 4 Hydrogen (Medium)\n\
               gemini-4-neon-high\tGemini 4 Neon (High)\n\
               standalone\tStandalone";
    let rows = catalogue(raw, false);
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].id, "gemini-helium");
    assert_eq!(rows[0].name, "Antigravity · Gemini Helium");
    assert_eq!(rows[0].thinking_levels, ["low", "medium", "high", "xhigh"]);
    assert!(rows[0].reasoning);
    assert_eq!(rows[0].default_thinking_level.as_deref(), Some("high"));
    assert_eq!(rows[0].context_window, 512_000);
    assert_eq!(rows[1].id, "gemini-4-hydrogen");
    assert_eq!(rows[1].thinking_levels, ["medium", "high"]);
    assert_eq!(rows[1].default_thinking_level.as_deref(), Some("high"));
    assert_eq!(rows[2].id, "gemini-4-neon");
    assert_eq!(rows[2].name, "Antigravity · Gemini 4 Neon");
    assert_eq!(rows[2].thinking_levels, ["high"]);
    assert_eq!(rows[2].default_thinking_level.as_deref(), Some("high"));
    assert_eq!(rows[3].id, "standalone");
    assert!(rows[3].thinking_levels.is_empty());
    assert!(!rows[3].reasoning);
    assert_eq!(rows[3].default_thinking_level, None);

    let no_high = catalogue(
        "gemini-helium-medium\tGemini Helium (Medium)\ngemini-helium-low\tGemini Helium (Low)",
        true,
    );
    assert_eq!(no_high[0].id, "gemini-helium");
    assert_eq!(no_high[0].thinking_levels, ["low", "medium"]);
    assert_eq!(no_high[0].default_thinking_level, None);
}

#[test]
fn legacy_variant_references_map_to_base_models_and_levels() {
    let m = catalogue(
        "gemini-helium-high\tGemini Helium (High)\ngemini-helium-xhigh\tGemini Helium (XHigh)",
        true,
    )
    .remove(0);
    assert_eq!(m.id, "gemini-helium");
    for reference in [
        "agy-cli/gemini-helium",
        "agy-cli/gemini-helium-high",
        "agy-cli/gemini-helium-xhigh",
        "gemini-helium",
        "gemini-helium-high",
    ] {
        assert!(m.matches_reference(reference), "{reference}");
    }
    for reference in [
        "codex/gemini-helium-high",
        "agy-cli/gemini-4-hydrogen-high",
        "agy-cli/gemini-helium-unknown",
        "other",
    ] {
        assert!(!m.matches_reference(reference), "{reference}");
    }
    assert_eq!(
        legacy_variant_level("agy-cli/gemini-helium-xhigh", "gemini-helium"),
        Some("xhigh")
    );
    assert_eq!(
        legacy_variant_level("gemini-helium-low", "gemini-helium"),
        Some("low")
    );
    assert_eq!(
        legacy_variant_level("codex/gemini-helium-low", "gemini-helium"),
        None
    );
    assert!(selection_matches("gemini-helium", "gemini-helium-high"));
    assert!(selection_matches("gemini-helium", "gemini-helium"));
    assert!(!selection_matches("gemini-helium", "gemini-helium-unknown"));
    assert_eq!(effort("default"), None);
    assert_eq!(effort("off"), None);
    assert_eq!(effort("high"), Some("high"));
    assert_eq!(effort("xhigh"), Some("xhigh"));
}
#[test]
fn long_prompt_cny_rate_includes_cache_in_threshold_but_not_twice() {
    let mut m = catalogue("gemini-3.1-pro-low\tPro", true).remove(0);
    let mut u = crate::types::Usage {
        prompt_tokens: 200000,
        cache_read_tokens: Some(100000),
        completion_tokens: 1000,
        reasoning_tokens: Some(999),
        ..Default::default()
    };
    let pricing = Pricing::new("", Some(&m));
    assert!((pricing.parts(&u).iter().sum::<f64>() - 7. * (0.2 + 0.02 + 0.012)).abs() < 1e-10);
    u.prompt_tokens += 1;
    assert!((pricing.parts(&u).iter().sum::<f64>() - 7. * (0.400004 + 0.04 + 0.018)).abs() < 1e-10);
    m.cost.input = 0.;
    m.custom_rates[0] = true;
    let custom = Pricing::new("", Some(&m));
    assert_eq!(custom.parts(&u)[0], 0.);
    assert_eq!(custom.record(&u, custom.parts(&u))["source"], "estimate");
}
#[test]
fn numbered_image_snapshots_survive_tool_history_without_base64_text() {
    let (t, mut req) = fixture();
    for (role, data) in [("user", "YWJj"), ("tool", "ZGVm")] {
        req.messages.push(AgentMessage {
            role: role.into(),
            content: vec![ContentBlock::Image {
                image_url: crate::types::ImageUrlData {
                    url: Some(format!("data:image/png;base64,{data}")),
                },
            }],
            ..Default::default()
        });
    }
    let p = Prompt::new(&t, &req).unwrap();
    let input: Value = serde_json::from_str(&p.input_from(0)).unwrap();
    assert_eq!(input["history"][1]["content"][0]["image"], 1);
    assert_eq!(input["history"][2]["content"][0]["image"], 2);
    assert_eq!(p.images[0]["data"], "YWJj");
    assert_eq!(p.images[1]["data"], "ZGVm");
    assert!(!p.input_from(0).contains("YWJj"));
    for bad in [
        "file:///etc/test",
        "https://example.org/x.png",
        "data:image/svg+xml;base64,YWJj",
        "data:image/png;base64,!",
    ] {
        assert!(acp::image(bad, &mut vec![]).is_err());
    }
}

#[test]
fn stream_json_turn_usage_is_incremental_and_rejects_regression() {
    let (t, r) = fixture();
    let prompt = Prompt::new(&t, &r).unwrap();
    let mut previous = Default::default();
    for n in 1..=3 {
        let mut frame = result("ack");
        frame["num_turns"] = json!(n);
        for count in frame["usage"].as_object_mut().unwrap().values_mut() {
            *count = json!(count.as_u64().unwrap() * n);
        }
        let events = Reply::default()
            .finish(&frame, &prompt, n, &mut previous)
            .unwrap();
        assert!(
            matches!(events.last(),Some(Event::Finish{usage:Some(u),..}) if u.prompt_tokens==100 && u.total_tokens==108 && u.reasoning_tokens==Some(3))
        );
    }
    let mut bad = result("bad");
    bad["num_turns"] = json!(4);
    assert!(Reply::default()
        .finish(&bad, &prompt, 4, &mut previous)
        .is_err());
}
#[test]
fn title_estimate_is_separate_from_known_request_cost() {
    let m = catalogue("gemini-4-argon-low\tArgon", true).remove(0);
    let pricing = Pricing::new("", Some(&m));
    let u = crate::types::Usage {
        prompt_tokens: 100,
        completion_tokens: 8,
        cache_read_tokens: Some(60),
        provider_metadata: Some(serde_json::Map::from_iter([(
            "agy".into(),
            json!({"titleUsageUnknown":true,"contextUsed":700,"contextWindow":1048576}),
        )])),
        ..Default::default()
    };
    let parts = pricing.parts(&u);
    let mut split = Default::default();
    pricing.record_session(&mut split, &u, parts);
    assert!(split.reported().estimate_partial);
    let row = pricing.record(&u, parts);
    assert_eq!(row["estimatePartial"], true);
    assert_eq!(row["agyContextUsed"], 700);
    assert_eq!(row["agyContextWindow"], 1048576);
    assert!((row["estimatedCostCny"].as_f64().unwrap() - 0.002324).abs() < 1e-10);
}
#[test]
fn agy_media_requires_supported_inline_formats() {
    let (t, mut r) = fixture();
    assert!(t.capabilities.supports_video_input && t.capabilities.supports_audio_input);
    r.messages[0].content.extend([
        ContentBlock::audio("data:audio/wav;base64,YWJj"),
        ContentBlock::video("data:video/mp4;base64,ZGVm"),
    ]);
    let p = Prompt::new(&t, &r).unwrap();
    assert_eq!(p.images[0]["type"], "audio");
    assert_eq!(p.images[1]["resource"]["blob"], "ZGVm");
    for bad in [
        "data:video/webm;base64,YWJj",
        "https://example.com/test",
        "data:audio/wav;base64,YWJj",
    ] {
        assert!(acp::media(bad, false, 1, &mut vec![]).is_err());
    }
}

#[tokio::test]
async fn pdfs_require_the_live_main_request_and_exact_admitted_entry() {
    use protocol::{inherit_pdfs, PdfBatch, PdfSnapshot, PDFS};
    use std::sync::Arc;
    static BUDGET: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let (t, mut r) = fixture();
    let mut user = AgentMessage::new_user("user", json!("/agy-pdf compare"));
    let entry = user.ensure_journal_entry_id();
    user.metadata.as_mut().unwrap().insert(
        "attachments".into(),
        json!([{"kind":"file","path":"/missing.pdf"}]),
    );
    r.messages.push(user);
    // A transcript (including the exact original metadata) is never consent.
    assert!(Prompt::new(&t, &r).unwrap().images.is_empty());
    let batch = Arc::new(PdfBatch {
        session: "active".into(),
        entry,
        model: t.model_id.clone(),
        files: vec![PdfSnapshot {
            bytes: b"%PDF-1.7\nsecret".to_vec(),
            _permit: BUDGET.try_acquire().unwrap(),
        }],
    });
    let main_request = {
        let t = t.clone();
        let mut r = r.clone();
        async move {
            let p = Prompt::new(&t, &r).unwrap();
            assert_eq!(p.images.len(), 1);
            assert_eq!(p.media_sizes, [15]);
            assert_eq!(
                p.images[0],
                json!({"type":"resource","resource":{
                    "mimeType":"application/pdf", "uri":"file:///futureos-0.pdf",
                    "blob":"JVBERi0xLjcKc2VjcmV0"
                }})
            );
            assert_eq!(
                p.history[1]["content"][1],
                json!({"kind":"pdf","attachment":1})
            );
            assert!(!p.input_from(0).contains("JVBER"));
            assert!(!p.input_from(0).contains("secret"));
            assert!(acp::check_prompt(&[30 * 1024 * 1024 - 14, p.media_sizes[0]]).is_err());
            let mut wrong = t.clone();
            wrong.model_id.push_str("-wrong");
            assert!(Prompt::new(&wrong, &r).is_err());
            r.messages[1].metadata = None;
            assert!(Prompt::new(&t, &r).is_err());
        }
    };
    PDFS.scope(Some(batch), async {
        for session in ["", "unrelated"] {
            SESSION
                .scope(session.into(), async {
                    inherit_pdfs(async { assert!(Prompt::new(&t, &r).unwrap().images.is_empty()) })
                        .await;
                })
                .await;
        }
        SESSION
            .scope("active".into(), async {
                tokio::spawn(inherit_pdfs(main_request)).await.unwrap();
            })
            .await;
    })
    .await;
    assert!(Prompt::new(&t, &r).unwrap().images.is_empty());
    assert!(acp::pdf(b"not a PDF", 0, &mut vec![]).is_err());
}

#[test]
fn native_summary_anchor_only_carries_the_hot_user_request() {
    let (t, mut r) = fixture();
    r.messages[0]
        .content
        .push(ContentBlock::text("hidden context"));
    let mut p = Prompt::new(&t, &r).unwrap();
    assert!(!acp::anchor(&p, false).contains("hello"));
    let label = acp::anchor(&p, true);
    assert!(label.contains("hello") && !label.contains("hidden context"));
    p.history[0]["role"] = json!("tool");
    assert!(!acp::anchor(&p, true).contains("hello"));
    p.history[0]["role"] = json!("user");
    p.history[0]["content"][0]["text"] = json!(format!("begin{}end", "汉".repeat(4000)));
    let label = acp::anchor(&p, true);
    assert!(label.contains("begin") && label.contains("end") && label.len() < 6100);
}

#[test]
fn window_calibration_changes_only_the_current_output_reserve() {
    let (mut t, r) = fixture();
    t.generation.max_output_tokens = Some(32_000);
    let initial = Prompt::new(&t, &r).unwrap();
    t.generation.max_output_tokens = Some(32_768);
    let next = Prompt::new(&t, &r).unwrap();
    assert_eq!(initial.agent("stable"), next.agent("stable"));
    for (prompt, n) in [(initial, 32000), (next, 32768)] {
        let body: Value = serde_json::from_str(&prompt.input_from(0)).unwrap();
        assert_eq!(body["responseBudgetTokens"], n);
    }
}

#[test]
fn subscription_helium_uses_the_catalogued_rate_and_media_capabilities() {
    let raw = "gemini-helium-low\tHelium\ngemini-helium-future\tUnknown";
    let rows = catalogue(raw, false);
    let m = &rows[0];
    assert_eq!(m.id, "gemini-helium");
    assert_eq!(m.thinking_levels, ["low"]);
    assert_eq!(m.name, "Antigravity · Helium");
    assert!(m.input_modalities().image && m.input_modalities().audio && m.input_modalities().video);
    let pricing = Pricing::new("", Some(m));
    assert!(pricing.priced());
    let u = crate::types::Usage {
        prompt_tokens: 1000,
        completion_tokens: 100,
        cache_read_tokens: Some(200),
        ..Default::default()
    };
    let parts = pricing.parts(&u);
    // 800 uncached input * $1.5 + 200 cached * $0.075 + 100 output * $7.5, per million, in CNY.
    let expected = (800. * 1.5 + 200. * 0.075 + 100. * 7.5) * crate::models::gpt::CNY_PER_USD / 1e6;
    assert!(
        (parts[0] + parts[1] + parts[2] - expected).abs() < 1e-12,
        "{parts:?} {expected}"
    );
    assert!(!rows[1].input_modalities().image);
    assert_eq!(catalogue(raw, true)[0].cost.output, m.cost.output);
}
