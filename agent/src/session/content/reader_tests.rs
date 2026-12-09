//! Specifications authored during implementation; run in the final test phase.
use super::*;

fn store() -> (tempfile::TempDir, SqliteStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    store.reserve_segmented("s").unwrap();
    store
        .replace(
            "s",
            vec![json!({"id":"info","type":"session_info",
        "timestamp":"2026-10-26T00:00:00Z","content":{"model":"mock"}})],
        )
        .unwrap();
    (dir, store)
}

fn message(id: &str) -> Value {
    json!({"id":id,"type":"assistant","role":"assistant",
        "timestamp":"2026-10-26T00:00:01+08:00","meta":{"run_id":"r"},
        "content":[{"type":"text","text":"跨页🙂".repeat(70_000)},
            {"type":"reasoning","text":"思考","provider_metadata":{"signature":"s".repeat(10_000)}},
            {"type":"tool_call","id":"tool","name":"edit","args":{"body":"正文".repeat(10_000)}},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,".repeat(2000)}},
            {"type":"future_block","text":{"body":"non-string".repeat(1000)},"x/y~z":{"state":"opaque".repeat(2000)}},
            "scalar extension".repeat(1000)]})
}

#[test]
fn paged_reader_matches_lossless_compatibility_view_then_works_without_that_view() {
    let (_dir, store) = store();
    store.append("s", vec![message("a")]).unwrap();
    let expected: Vec<Value> = store
        .db
        .read(|db| {
            let mut query = db.prepare(
                "SELECT payload FROM entry_records WHERE session_id='s' ORDER BY position",
            )?;
            let rows = query
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter()
                .map(|raw| Ok(serde_json::from_str(&raw)?))
                .collect()
        })
        .unwrap();
    let actual = store.entries("s").unwrap();
    assert_eq!(actual, expected);
    store
        .db
        .read(|db| {
            let raw: String = db.query_row(
                "SELECT payload FROM entry_header_records WHERE session_id='s' AND entry_id='a'",
                [],
                |row| row.get(0),
            )?;
            let header: Value = serde_json::from_str(&raw)?;
            assert!(
                header["content"][4]["text"].is_object(),
                "thin headers must retain the JSON-valued text sentinel"
            );
            Ok(())
        })
        .unwrap();
    store.db.call(|db| {
        db.execute_batch("DROP VIEW entry_records; DROP VIEW block_records; DROP VIEW resolved_message_blocks")?;
        Ok(())
    }).unwrap();
    assert_eq!(store.entries("s").unwrap(), expected);
}

#[test]
fn full_transcript_hydration_is_bounded_by_pages_not_entries() {
    let (_dir, store) = store();
    let messages = (0..100)
        .map(|index| {
            json!({"id":format!("m{index:03}"),"type":"user","role":"user",
                "timestamp":"2026-10-26T00:00:01Z","content":format!("message {index}")})
        })
        .collect::<Vec<_>>();
    store.append("s", messages).unwrap();
    let before = store.db.metrics()["readerJob"]["count"].as_u64().unwrap();
    let entries = store.entries("s").unwrap();
    let after = store.db.metrics()["readerJob"]["count"].as_u64().unwrap();
    assert_eq!(entries.len(), 101);
    assert!(
        after - before <= 12,
        "100 entries used {} read jobs; expected paged metadata/body assembly",
        after - before
    );
}

#[test]
fn appends_preserve_the_captured_prefix_but_a_rewrite_invalidates_it() {
    let (_dir, store) = store();
    store.append("s", vec![message("a")]).unwrap();
    let snapshot = Snapshot::capture(&store, "s").unwrap();
    let prefix = snapshot.page(&store, -1).unwrap();
    store.append("s", vec![message("b")]).unwrap();
    assert_eq!(snapshot.page(&store, -1).unwrap().len(), 2);
    assert_eq!(snapshot.entry(&store, &prefix[1]).unwrap()["id"], "a");
    let rows = store.entries("s").unwrap();
    store.replace("s", rows).unwrap();
    assert!(snapshot
        .page(&store, -1)
        .unwrap_err()
        .to_string()
        .contains("transcript changed"));
    assert!(snapshot.entry(&store, &prefix[1]).is_err());
}

#[test]
fn every_body_page_rechecks_reference_ownership_and_restore_identity() {
    let (_dir, store) = store();
    store.append("s", vec![message("a")]).unwrap();
    let scope = Snapshot::capture(&store, "s").unwrap();
    let entry = scope.page(&store, -1).unwrap().pop().unwrap();
    let reference = scope
        .references(&store, &entry, "")
        .unwrap()
        .into_iter()
        .find(|reference| reference.field == "/content/0/text")
        .unwrap();
    store.db.call(|db| {
        db.execute("UPDATE content_references SET byte_length=byte_length-1 WHERE session_id='s' AND owner_id='a' AND field='/content/0/text'",[])?;
        Ok(())
    }).unwrap();
    assert!(scope
        .body(&store, &entry, &reference)
        .unwrap_err()
        .to_string()
        .contains("reference changed"));
    store.db.call(|db| {
        db.execute("UPDATE storage_meta SET value='replaced-restore-generation' WHERE key='restore_generation'",[])?;
        Ok(())
    }).unwrap();
    assert!(scope.verify(&store).is_err());
}

#[test]
fn deletion_invalidates_a_snapshot_without_granting_another_sessions_body() {
    let (_dir, store) = store();
    store.append("s", vec![message("a")]).unwrap();
    let scope = Snapshot::capture(&store, "s").unwrap();
    let entry = scope.page(&store, -1).unwrap().pop().unwrap();
    store.delete("s").unwrap();
    assert!(scope.entry(&store, &entry).is_err());
    assert!(scope.verify(&store).is_err());
}

#[test]
fn conflicting_json_encoding_never_changes_an_already_published_field() {
    let (_dir, store) = store();
    let object = json!({"body":"opaque".repeat(2000)});
    let raw = object.to_string();
    let entry = json!({"id":"a","type":"assistant","role":"assistant",
        "timestamp":"2026-10-26T00:00:00Z","meta":{"opaque":raw},"content":"answer"});
    store.append("s", vec![entry.clone()]).unwrap();
    let mut conflicting = entry;
    conflicting["meta"]["opaque"] = object;
    assert!(store.append("s", vec![conflicting]).is_err());
    assert_eq!(store.entries("s").unwrap()[1]["meta"]["opaque"], raw);
}

#[test]
fn a_published_recovered_prefix_cannot_be_extended_by_a_generic_entry_retry() {
    let (_dir, store) = store();
    store
        .db
        .call(|db| {
            let tx = crate::session::database::begin_write_transaction(db)?;
            let id = super::super::create(&tx)?;
            let range = super::super::append(&tx, id, 0, "committed prefix")?;
            super::super::bind(&tx, "s", "entry", "recovered", "/content/0/text", range)?;
            crate::session::sqlite_store::insert_transcript_entries(
                &tx,
                "s",
                vec![
                    json!({"id":"recovered","type":"assistant","role":"assistant",
            "timestamp":"2026-10-26T00:00:01Z","content":[{"type":"text","text":""}]}),
                ],
            )?;
            tx.commit()?;
            Ok(())
        })
        .unwrap();
    assert!(super::super::entries::stage_named(
        &store,
        "s",
        "entry",
        "recovered",
        "/content/0/text",
        "committed prefix plus unacknowledged tail",
        false
    )
    .is_err());
    let entry = store.entries("s").unwrap().pop().unwrap();
    assert_eq!(entry["content"][0]["text"], "committed prefix");
}

#[test]
fn a_reader_does_not_wait_for_an_unrelated_writer_transaction() {
    let (_dir, store) = store();
    store.append("s", vec![message("a")]).unwrap();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let writer = store.clone();
    let thread = std::thread::spawn(move || {
        writer.db.call(move |db| {
            let tx = crate::session::database::begin_write_transaction(db)?;
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            tx.commit()?;
            Ok(())
        })
    });
    started_rx.recv().unwrap();
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    let reader = store.clone();
    let reader_thread = std::thread::spawn(move || {
        let result = Snapshot::capture(&reader, "s").and_then(|scope| {
            let entry = scope.page(&reader, -1)?.pop().unwrap();
            scope.entry(&reader, &entry)
        });
        let _ = result_tx.send(result);
    });
    // The timeout bounds the failure path too: release/join the writer before
    // asserting, so a reader accidentally using the writer never hangs the suite.
    let result = result_rx.recv_timeout(std::time::Duration::from_secs(10));
    release_tx.send(()).unwrap();
    thread.join().unwrap().unwrap();
    reader_thread.join().unwrap();
    assert_eq!(
        result.expect("read queued behind held writer").unwrap()["id"],
        "a"
    );
}

#[test]
fn clearing_externalized_text_or_json_is_a_conflicting_identity_even_when_the_header_matches() {
    let (_dir, store) = store();
    let entry = json!({"id":"a","type":"assistant","role":"assistant","timestamp":"2026-10-26T00:00:00Z",
        "content":[{"type":"text","text":"large body".repeat(2000)},{"type":"future","state":{"body":"large state".repeat(2000)}}]});
    store.append("s", vec![entry.clone()]).unwrap();
    let mut cleared = entry.clone();
    cleared["content"][0]["text"] = json!("");
    assert!(store.append("s", vec![cleared]).is_err());
    let mut cleared = entry.clone();
    cleared["content"][1]["state"] = json!({});
    assert!(store.append("s", vec![cleared]).is_err());
    assert_eq!(store.entries("s").unwrap()[1]["content"], entry["content"]);
}

#[test]
fn metadata_reads_ignore_ordinary_appends_but_fence_configuration_changes() {
    let (_dir, store) = store();
    let scope = Snapshot::capture(&store, "s").unwrap();
    let info = scope.page(&store, -1).unwrap().remove(0);
    let expected = store
        .db
        .read(|db| super::super::metadata::generation(db, "s"))
        .unwrap();
    store.append("s", vec![message("a")]).unwrap();
    assert!(scope
        .column(&store, &info, Column::SessionMetadata, Some(expected))
        .is_ok());
    store.append("s",vec![json!({"id":"model","type":"model_change","timestamp":"2026-10-26T00:00:02Z","content":{"model":"changed"}})]).unwrap();
    assert!(scope
        .column(&store, &info, Column::SessionMetadata, Some(expected))
        .is_err());
    assert_eq!(
        scope.entry(&store, &info).unwrap()["content"]["model"],
        "changed"
    );
}

/// Search and recall are the only history reads that walk *every* visible
/// field, so they own the guarantees that invisible extensions are reported as
/// omitted and that a byte offset can never split a UTF-8 scalar.
#[test]
fn history_search_and_recall_walk_only_the_visible_fields() {
    let (_dir, store) = store();
    store.append("s", vec![message("a")]).unwrap();

    // A match in the first bounded page of the first block carries its block
    // identity, its byte offset inside the entry and a snippet around it.
    let hits = Snapshot::search(&store, "s", "跨页", 5).unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["entryId"], "a");
    assert_eq!(hits[0]["blockIndex"], 0);
    assert_eq!(hits[0]["kind"], "text");
    assert_eq!(hits[0]["byteOffset"], 0);
    assert!(hits[0]["snippet"].as_str().unwrap().starts_with("跨页"));

    // A hit in the tool arguments is reported as arguments, not as text.
    let hits = Snapshot::search(&store, "s", "正文", 5).unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["kind"], "tool_call");
    assert_eq!(hits[0]["toolCallId"], "tool");
    assert_eq!(hits[0]["toolName"], "edit");

    // Three hits in one entry: a result budget of one stops at the second hit
    // instead of walking the rest of the entry.
    store
        .append(
            "s",
            vec![json!({"id":"b","type":"assistant","role":"assistant",
                "timestamp":"2026-10-26T00:00:02Z","meta":{"run_id":"r"},
                "content":[{"type":"text","text":"限位一"},
                    {"type":"text","text":"限位二"},
                    {"type":"text","text":"限位三"}]})],
        )
        .unwrap();
    assert_eq!(Snapshot::search(&store, "s", "限位", 1).unwrap().len(), 2);
    assert_eq!(Snapshot::search(&store, "s", "限位", 5).unwrap().len(), 3);
    // Nothing visible matches the opaque extension text.
    assert!(Snapshot::search(&store, "s", "opaque", 5)
        .unwrap()
        .is_empty());

    // The query and page budgets are refused rather than silently clamped.
    for query in ["".to_string(), "x".repeat(801)] {
        assert!(Snapshot::search(&store, "s", &query, 5).is_err());
    }
    assert!(Snapshot::search(&store, "s", "跨页", 0).is_err());
    assert!(Snapshot::search(&store, "s", "跨页", 21).is_err());

    // Recall pages one entry's visible bytes and names what it left out.
    let recalled = Snapshot::recall(&store, "s", "a", 0, 16).unwrap();
    assert_eq!(recalled["entryId"], "a");
    assert_eq!(recalled["offset"], 0);
    assert_eq!(recalled["chunks"][0]["blockIndex"], 0);
    assert_eq!(recalled["chunks"][0]["blockByteOffset"], 0);
    assert_eq!(recalled["chunks"][0]["text"], "跨页🙂跨页");
    assert_eq!(recalled["hasMore"], true);
    assert!(recalled["nextOffset"].as_i64().unwrap() > 0);
    assert_eq!(
        recalled["omittedKinds"],
        serde_json::json!(["future_block", "image_url", "reasoning"])
    );
    // Offsets are byte offsets into visible text: past the end, or inside a
    // multi-byte scalar, the read fails instead of guessing.
    let total = recalled["totalBytes"].as_i64().unwrap();
    assert!(Snapshot::recall(&store, "s", "a", total + 1, 16).is_err());
    assert!(Snapshot::recall(&store, "s", "a", 1, 4).is_err());
    // An unknown entry is named, not silently empty.
    assert!(Snapshot::recall(&store, "s", "missing", 0, 16).is_err());
}

/// A page of a small inline entry is a byte range of its text, so it must cut
/// on character boundaries in both directions: a page that ends inside a
/// character returns the characters it can serve, and an offset that starts
/// inside one is refused instead of producing replacement characters.
#[test]
fn an_inline_page_never_splits_a_character() {
    let (_dir, store) = store();
    store
        .append(
            "s",
            vec![json!({"id":"tiny","type":"user","role":"user",
                "timestamp":"2026-10-26T00:00:01Z","meta":{"run_id":"r"},
                "content":"跨页🙂"})],
        )
        .unwrap();

    // The text is small enough to stay inline in its message block.
    let recalled = Snapshot::recall(&store, "s", "tiny", 0, 4).unwrap();
    assert_eq!(recalled["chunks"][0]["kind"], "text");
    assert_eq!(recalled["totalBytes"], "跨页🙂".len() as i64);
    // Four bytes end inside the second character, so only the first is served.
    assert_eq!(recalled["chunks"][0]["text"], "跨");
    assert_eq!(recalled["hasMore"], true);
    assert_eq!(recalled["nextOffset"], 3);

    // The next page continues from the boundary the previous one stopped at.
    let next = Snapshot::recall(&store, "s", "tiny", 3, 4).unwrap();
    assert_eq!(next["chunks"][0]["text"], "页");

    // Starting inside a character is refused, never rounded.
    let error = Snapshot::recall(&store, "s", "tiny", 1, 4).unwrap_err();
    assert!(format!("{error:#}").contains("UTF-8 boundary"), "{error:#}");
    let error = Snapshot::recall(&store, "s", "tiny", 4, 4).unwrap_err();
    assert!(format!("{error:#}").contains("UTF-8 boundary"), "{error:#}");
}

/// A match near the end of a bounded read page needs more bytes for its snippet
/// than that page holds, so the search has to pull the remainder before it can
/// answer — the snippet is the window around the hit, not just the page.
#[test]
fn a_match_at_a_page_boundary_extends_its_snippet_across_pages() {
    let (_dir, store) = store();
    let hit = READ_BYTES as i64 - 10;
    let text = format!(
        "{}{}{}",
        "a".repeat(usize::try_from(hit).unwrap()),
        "NEEDLE",
        "b".repeat(4096)
    );
    store
        .append(
            "s",
            vec![json!({"id":"wide","type":"assistant","role":"assistant",
                "timestamp":"2026-10-26T00:00:01Z","meta":{"run_id":"r"},
                "content":[{"type":"text","text":text}]})],
        )
        .unwrap();

    let hits = Snapshot::search(&store, "s", "needle", 5).unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0]["entryId"], "wide");
    assert_eq!(hits[0]["byteOffset"], hit);
    let snippet = hits[0]["snippet"].as_str().unwrap();
    // The 120 bytes before the hit and the text after it are both present,
    // even though the second half lived past the first page.
    assert!(snippet.contains("NEEDLE"), "{snippet}");
    assert!(
        snippet.len() > 120 + "NEEDLE".len(),
        "the snippet continues past the hit: {} bytes",
        snippet.len()
    );
    assert!(snippet.starts_with('a'), "the snippet keeps its prefix");
}

/// A targeted field read loads one block, not the entry: the block pointers
/// (`/content/<ordinal>/<field>`), the whole-block pointer (`/content/<ordinal>`)
/// and the structural refusals all go through the same bounded path.
#[test]
fn targeted_fields_read_one_block_without_loading_the_entry() {
    let (_dir, store) = store();
    store
        .append(
            "s",
            vec![
                json!({"id":"u","type":"user","role":"user","timestamp":"2026-10-26T00:00:01Z",
                    "meta":{"run_id":"r"},"content":"跨页🙂"}),
                json!({"id":"a","type":"assistant","role":"assistant","timestamp":"2026-10-26T00:00:02Z",
                    "meta":{"run_id":"r"},"content":[
                        {"type":"text","text":"说明"},
                        {"type":"tool_call","id":"t","name":"shell","args":{"command":"pwd"}}
                    ]}),
            ],
        )
        .unwrap();
    let scope = Snapshot::capture(&store, "s").unwrap();
    let entry = |id: &str| -> Entry {
        let id_owned = id.to_owned();
        store
            .db
            .read(move |db| {
                let stored = crate::session::identity::BoundIdentity::entry(db, "s", &id_owned)?;
                let position: i64 = db.query_row(
                    "SELECT position FROM entries WHERE session_id='s' AND entry_id=?1",
                    [&stored],
                    |row| row.get(0),
                )?;
                Ok(Entry {
                    position,
                    id: stored,
                })
            })
            .unwrap()
    };
    let user = entry("u");
    let assistant = entry("a");
    // One block field, by ordinal: text and arguments decode differently.
    assert_eq!(
        scope.field(&store, &assistant, "/content/0/text").unwrap(),
        Some(json!("说明"))
    );
    assert_eq!(
        scope.field(&store, &assistant, "/content/1/args").unwrap(),
        Some(json!({"command":"pwd"}))
    );
    // A canonical entry keeps no assembled content column, so the whole-block
    // pointer finds nothing rather than rebuilding the entry to answer it.
    assert_eq!(scope.field(&store, &assistant, "/content/0").unwrap(), None);
    // A block field the block does not have is simply absent, not an error.
    assert_eq!(scope.field(&store, &user, "/content/0/args").unwrap(), None);

    // Structural refusals: a malformed pointer, a negative ordinal and an
    // unknown field name are errors, never silent nulls.
    for (pointer, expected) in [
        ("/meta", "unsupported targeted content field"),
        ("/content/-1/text", "invalid block ordinal"),
        ("/content/0/bogus", "unsupported targeted block field"),
    ] {
        let error = scope.field(&store, &assistant, pointer).expect_err(pointer);
        assert!(
            format!("{error:#}").contains(expected),
            "{pointer}: {error:#}"
        );
    }
    // A settled snapshot cannot be asked for a later entry.
    let beyond = Entry {
        position: assistant.position + 100,
        id: assistant.id.clone(),
    };
    let error = scope.field(&store, &beyond, "/content/0/text").unwrap_err();
    assert!(
        format!("{error:#}").contains("beyond the captured transcript"),
        "{error:#}"
    );

    // Structural refusals: a malformed pointer, a negative ordinal and an
    // unknown field name are errors, never silent nulls.
    for pointer in ["/content", "/meta", "/content/-1/text", "/content/0/bogus"] {
        assert!(
            scope.field(&store, &assistant, pointer).is_err(),
            "{pointer} must be refused"
        );
    }
    // A settled snapshot cannot be asked for a later entry.
    let beyond = Entry {
        position: assistant.position + 100,
        id: assistant.id.clone(),
    };
    let error = scope.field(&store, &beyond, "/content/0/text").unwrap_err();
    assert!(
        format!("{error:#}").contains("beyond the captured transcript"),
        "{error:#}"
    );
}

/// A field bound as the *summary projection* of a shell result is paged from
/// that projection: recall and search read the derived text (not the raw
/// facts), while the facts stay available through their own reference.
#[test]
fn a_derived_summary_field_pages_from_its_projection() {
    let (_dir, store) = store();
    let result = future_rpc::shell_result::ShellResult {
        cwd: "/w".into(),
        duration_ms: 3,
        status: future_rpc::shell_result::ShellStatus::Exited,
        exit_code: Some(0),
        is_soft_fail: false,
        is_error: false,
        attempts: vec![future_rpc::shell_result::ShellAttempt {
            status: future_rpc::shell_result::ShellStatus::Exited,
            exit_code: Some(0),
            duration_ms: 3,
            output: "界".repeat(30_000),
            output_truncated: false,
            escalated: false,
        }],
        approval: None,
        note: None,
    };
    let summary = future_rpc::shell_result::model_summary(&result);
    store
        .append(
            "s",
            vec![json!({"id":"tool","type":"tool","role":"tool",
                "timestamp":"2026-10-26T00:00:02Z",
                "meta":{"run_id":"r","shell_result":serde_json::to_value(&result).unwrap()},
                "content":[{"type":"tool_result","tool_call_id":"t","content":summary,"is_error":false}]})],
        )
        .unwrap();

    let recalled = Snapshot::recall(&store, "s", "tool", 0, 64).unwrap();
    assert_eq!(recalled["totalBytes"], summary.len() as i64);
    let first = recalled["chunks"][0]["text"].as_str().unwrap();
    assert!(
        summary.starts_with(first),
        "the chunk must be the summary text"
    );
    assert_eq!(recalled["hasMore"], true);
    // Paging continues inside the same projection at a byte offset.
    let offset = recalled["nextOffset"].as_i64().unwrap();
    let rest = Snapshot::recall(&store, "s", "tool", offset, 64).unwrap();
    assert_eq!(rest["offset"], offset);
    // Search reads the same projection, so a phrase in the summary is found.
    let hits = Snapshot::search(&store, "s", "Execution status", 5).unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    let snippet = hits[0]["snippet"].as_str().unwrap();
    assert!(
        snippet.contains("Execution status"),
        "the snippet comes from the summary projection: {snippet}"
    );
}

/// A block whose body is a *projection* (the model summary of canonical shell
/// facts) is paged through that projection, so a recall serves the same text the
/// transcript shows instead of the raw facts document.
#[test]
fn a_projected_shell_body_is_paged_through_its_summary() {
    let (_dir, store) = store();
    let result = future_rpc::shell_result::ShellResult {
        cwd: "/w".into(),
        duration_ms: 3,
        status: future_rpc::shell_result::ShellStatus::Exited,
        exit_code: Some(0),
        is_soft_fail: false,
        is_error: false,
        attempts: vec![future_rpc::shell_result::ShellAttempt {
            status: future_rpc::shell_result::ShellStatus::Exited,
            exit_code: Some(0),
            duration_ms: 3,
            output: "hi\n".into(),
            output_truncated: false,
            escalated: false,
        }],
        approval: None,
        note: None,
    };
    let summary = future_rpc::shell_result::model_summary(&result);
    store
        .append(
            "s",
            vec![json!({"id":"tool","type":"tool","role":"tool",
                "timestamp":"2026-10-26T00:00:02Z",
                "meta":{"run_id":"r","shell_result":serde_json::to_value(&result).unwrap()},
                "content":[{"type":"tool_result","tool_call_id":"t","content":summary,"is_error":false}]})],
        )
        .unwrap();
    // The entry's content is bound to the summary projection, not to the facts.
    let encoding: String = store
        .db
        .read(|db| {
            Ok(db.query_row(
                "SELECT encoding FROM content_references WHERE session_id='s' AND owner_kind='entry' AND owner_id='tool' AND field='/content/0/content'",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(encoding, "shell_summary");

    let recalled = Snapshot::recall(&store, "s", "tool", 0, 16).unwrap();
    assert_eq!(recalled["chunks"][0]["kind"], "tool_result");
    assert_eq!(recalled["chunks"][0]["field"], "text");
    assert_eq!(recalled["totalBytes"], summary.len() as i64);
    assert_eq!(
        recalled["chunks"][0]["text"],
        summary[..16].to_owned(),
        "the page is a slice of the projection"
    );
    assert_eq!(recalled["hasMore"], true);
}

/// Anything the reader cannot interpret is treated as **displayed**, not hidden.
/// That fail-open direction is deliberate: hiding a field it merely failed to
/// classify would drop content from a transcript, while showing one it could not
/// place is recoverable. The four shapes below are exactly the ones where
/// classification gives up.
#[test]
fn a_pointer_the_reader_cannot_place_is_still_displayed() {
    let blocks = json!({"content": [
        {"type": "text", "text": "answer"},
        {"type": "tool_call", "args": "{}"},
    ]});

    // Whole content, and every meta pointer, are displayed outright.
    assert!(super::display_field(&blocks, "/content"));
    assert!(super::display_field(&blocks, "/meta"));
    assert!(super::display_field(&blocks, "/meta/run_id"));

    // An entry whose content is not a block array: any /content/… path is shown.
    // (A pre-block-array journal stored content as one value.)
    assert!(super::display_field(
        &json!({"content": "legacy"}),
        "/content/0/text"
    ));

    // Too few components to name a block: nothing to classify, so show it.
    assert!(super::display_field(&blocks, "/content/0"));

    // An ordinal that is not a number, and one past the end: both unplaceable.
    assert!(super::display_field(&blocks, "/content/not-a-number/text"));
    assert!(super::display_field(&blocks, "/content/9/text"));

    // The classification it *can* make still hides what is not a display field.
    // Both block kinds expose exactly two members each, and a path outside
    // /content is not a content field at all.
    assert!(super::display_field(&blocks, "/content/0/text"));
    assert!(super::display_field(&blocks, "/content/1/args"));
    assert!(!super::display_field(&blocks, "/content/0/other"));
    assert!(!super::display_field(&blocks, "/content/1/other"));
    assert!(!super::display_field(&json!({"content": []}), "/prompt"));
}

/// The batched page read must produce exactly the JSON the per-entry path
/// produces, for the same page — that equivalence is what lets one page cost
/// four statements instead of ~40 per entry.
#[test]
fn a_display_page_is_the_same_json_as_materialising_each_entry() {
    let (_dir, store) = store();
    store
        .append(
            "s",
            vec![
                message("a"),
                json!({"id":"tool_result","type":"tool","role":"tool",
                    "timestamp":"2026-10-26T00:00:02+08:00","meta":{"run_id":"r"},
                    "content":[{"type":"tool_result","tool_call_id":"tool","is_error":false,
                        "text":"正文".repeat(50_000)}]}),
                message("b"),
            ],
        )
        .unwrap();
    let snapshot = Snapshot::capture(&store, "s").unwrap();
    let entries = snapshot.page(&store, -1).unwrap();
    assert!(entries.len() >= 4, "the fixture must span several entries");

    let one_by_one: Vec<Value> = entries
        .iter()
        .map(|entry| snapshot.display(&store, entry).unwrap())
        .collect();
    let batched = snapshot.display_page(&store, &entries).unwrap();
    assert_eq!(batched.len(), one_by_one.len());
    for (index, (batched, single)) in batched.iter().zip(&one_by_one).enumerate() {
        assert_eq!(
            batched, single,
            "entry {index} differs between the two reads"
        );
    }
}

/// An empty page is answered before any store round trip: `page_impl` returns on the
/// `page.is_empty()` guard, so a client polling with nothing to read pays no read at all.
#[test]
fn an_empty_page_is_answered_without_reading_the_store() {
    let (_dir, store) = store();
    store.append("s", vec![message("a")]).unwrap();
    let snapshot = Snapshot::capture(&store, "s").unwrap();
    let headers = snapshot.headers_page(&store, &[]).unwrap();
    assert!(
        headers.is_empty(),
        "an empty page has no headers, got {headers:?}"
    );
    let display = snapshot.display_page(&store, &[]).unwrap();
    assert!(
        display.is_empty(),
        "an empty page has no display entries, got {display:?}"
    );
}

/// The batched header read must produce exactly the JSON the per-entry path
/// produces: a fork resolves its fork point and copies the parent through these
/// headers, and one page of them costs a few statements instead of several per
/// entry.
#[test]
fn a_header_page_is_the_same_json_as_materialising_each_entry() {
    let (_dir, store) = store();
    store
        .append(
            "s",
            vec![
                message("a"),
                json!({"id":"tool_result","type":"tool","role":"tool",
                    "timestamp":"2026-10-26T00:00:02+08:00","meta":{"run_id":"r"},
                    "content":[{"type":"tool_result","tool_call_id":"tool","is_error":false,
                        "text":"正文".repeat(50_000)}]}),
                message("b"),
            ],
        )
        .unwrap();
    let snapshot = Snapshot::capture(&store, "s").unwrap();
    let entries = snapshot.page(&store, -1).unwrap();
    assert!(entries.len() >= 4, "the fixture must span several entries");

    let one_by_one: Vec<Value> = entries
        .iter()
        .map(|entry| snapshot.header(&store, entry).unwrap())
        .collect();
    let batched = snapshot.headers_page(&store, &entries).unwrap();
    assert_eq!(batched.len(), one_by_one.len());
    for (index, (batched, single)) in batched.iter().zip(&one_by_one).enumerate() {
        assert_eq!(
            batched, single,
            "entry {index} differs between the two reads"
        );
    }
}

/// One page is one read: a row that cannot be read fails the whole page rather
/// than silently shortening it. The response is the conversation's content, so a
/// page that quietly dropped an entry would look like history that never existed.
#[test]
fn a_page_read_fails_as_a_whole_when_one_entry_disappeared() {
    let (_dir, store) = store();
    store.append("s", vec![message("a"), message("b")]).unwrap();
    let snapshot = Snapshot::capture(&store, "s").unwrap();
    let entries = snapshot.page(&store, -1).unwrap();
    let doomed = entries.last().unwrap().position;

    // The entries are pinned when the page is located; one of them vanishing
    // before the bodies are read is exactly the race a page-sized read has to
    // answer for.
    store
        .db
        .call(move |db| {
            db.execute(
                "DELETE FROM entries WHERE session_id='s' AND position=?",
                [doomed],
            )?;
            Ok(())
        })
        .unwrap();

    let error = snapshot.display_page(&store, &entries).unwrap_err();
    assert!(
        format!("{error:#}").contains("entry page changed during metadata read"),
        "{error:#}"
    );
}
