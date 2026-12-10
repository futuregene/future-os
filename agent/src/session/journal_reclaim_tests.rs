use super::*;
use crate::rpc::SseEvent;
use serde_json::json;
use std::time::Duration;

/// One settled run of `chunks` text events plus its terminal, and a raw journal
/// to reclaim.
fn settled_run(store: &SqliteStore, run: &str, chunks: usize) {
    store.bind_legacy_events("s").unwrap();
    let run_owned = run.to_owned();
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT OR IGNORE INTO runs(session_id,run_id,status,completed_at_ms)
                 VALUES ('s',?1,'completed',1)",
                [&run_owned],
            )?;
            Ok(())
        })
        .unwrap();
    let mut events = vec![SseEvent {
        run_id: run.into(),
        idx: 0,
        ..SseEvent::new("agent_start", json!({}))
    }];
    for index in 1..=chunks {
        events.push(SseEvent {
            run_id: run.into(),
            idx: index as i64,
            ..SseEvent::new("text_chunk", json!({"text": "x"}))
        });
    }
    events.push(SseEvent {
        run_id: run.into(),
        idx: chunks as i64 + 1,
        ..SseEvent::new("agent_end", json!({"state": "completed"}))
    });
    store
        .append_events(
            "s",
            events
                .into_iter()
                .map(|event| serde_json::to_value(event).unwrap())
                .collect(),
        )
        .unwrap();
}

fn raw_rows(store: &SqliteStore) -> i64 {
    store
        .db
        .call(|db| Ok(db.query_row("SELECT count(*) FROM run_events", [], |r| r.get(0))?))
        .unwrap()
}

/// Reporting is what makes "the database keeps growing" diagnosable. It must see
/// the pending work, the largest run, and the durable counters.
#[test]
fn stats_report_rows_the_largest_run_and_durable_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "big", 300);
    settled_run(&store, "small", 5);
    let stats = store.journal_stats().unwrap();
    assert_eq!(stats["runEvents"]["rows"], 309);
    assert!(stats["runEvents"]["bytes"].as_i64().unwrap() > 0);
    assert_eq!(stats["largestRun"]["runId"], "big");
    assert_eq!(stats["largestRun"]["events"], 302);
    assert_eq!(stats["settledUncompacted"]["runs"], 2);
    assert_eq!(stats["settledUncompacted"]["events"], 309);
    assert_eq!(stats["reclaimed"]["runs"], 0);
    assert_eq!(stats["reclaimed"]["atMs"], 0, "never reclaimed yet");
    // Free pages and database size are both reported: a retired journal that has
    // not been folded back yet must not look like a failed reclamation.
    assert!(stats["database"]["bytes"].as_i64().unwrap() > 0);
    assert!(stats["database"]["freeBytes"].as_i64().unwrap() >= 0);
}

/// The sweep is off unless asked for: a plan deletes nothing and reports the
/// same numbers the applied pass would.
#[test]
fn a_plan_deletes_nothing_and_promises_the_same_work() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 10);
    let plan = store
        .reclaim_settled_journals(Duration::from_secs(5), true)
        .unwrap();
    assert_eq!(plan["dryRun"], true);
    assert_eq!(plan["reclaimedRuns"], 1);
    assert_eq!(plan["reclaimedEvents"], 12);
    assert_eq!(plan["entries"].as_array().unwrap().len(), 1);
    assert_eq!(plan["hasMore"], false);
    assert!(
        plan["quickCheck"].is_null(),
        "a plan does not check integrity"
    );
    assert_eq!(raw_rows(&store), 12, "a plan must not delete rows");
    assert_eq!(store.journal_stats().unwrap()["reclaimed"]["runs"], 0);
}

/// The applied pass retires the raw journal, keeps the run replayable, records
/// the durable evidence and gates on `quick_check`.
#[test]
fn the_sweep_retires_settled_journals_and_checks_integrity() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 40);
    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(report["dryRun"], false);
    assert_eq!(report["reclaimedRuns"], 1);
    assert_eq!(report["reclaimedEvents"], 42);
    assert_eq!(report["hasMore"], false);
    assert_eq!(report["quickCheck"], "ok");
    assert_eq!(raw_rows(&store), 0);
    // The run is still replayable: a snapshot replaced the raw events.
    let page = store.replay_page("s", "run", -1, false, None).unwrap();
    let snapshot = page.snapshot.expect("published snapshot");
    assert_eq!(snapshot.cursor, 41);
    assert_eq!(
        snapshot
            .events
            .iter()
            .filter(|event| event.event_type == "text_chunk")
            .count(),
        1,
        "40 single-character chunks coalesce into one bounded segment"
    );
    let stats = store.journal_stats().unwrap();
    assert_eq!(stats["reclaimed"]["runs"], 1);
    assert_eq!(stats["reclaimed"]["events"], 42);
    assert!(stats["reclaimed"]["atMs"].as_i64().unwrap() > 0);
    assert_eq!(stats["runEvents"]["rows"], 0);
    assert_eq!(stats["settledUncompacted"]["runs"], 0);
}

/// A retirement interrupted between slices leaves raw rows that a published
/// snapshot already covers. They are pure waste, and the sweep must retire them
/// from the *leftover* path rather than waiting for a rebuild that never happens
/// (the run already has a snapshot, so it is not a candidate).
#[test]
fn leftover_rows_of_an_interrupted_retirement_are_retired() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 5);
    store.compact_run("s", "run").unwrap();
    // Recreate the state a crash between slices leaves: published + raw rows.
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT INTO run_events(session_id,run_id,epoch,idx,payload)
                 VALUES ('s','run',0,99,'{}')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(raw_rows(&store), 1);
    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(report["leftoverRuns"], 1);
    assert_eq!(report["leftoverEvents"], 1);
    assert_eq!(raw_rows(&store), 0);
    assert_eq!(report["quickCheck"], "ok");
    // And the snapshot still answers the replay.
    assert!(store
        .replay_page("s", "run", -1, false, None)
        .unwrap()
        .snapshot
        .is_some());
}

/// A running session's journal is not work: its producer may still append, so
/// neither the plan nor the applied pass touches it.
#[test]
fn a_run_that_has_not_settled_is_never_a_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 4);
    store
        .db
        .call(|db| {
            db.execute("UPDATE runs SET status='running' WHERE run_id='run'", [])?;
            Ok(())
        })
        .unwrap();
    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(report["entries"].as_array().unwrap().len(), 0);
    assert_eq!(report["hasMore"], false);
    assert_eq!(raw_rows(&store), 6, "the live journal is untouched");
}

/// A journal the snapshot cannot represent must not end the sweep: it is
/// reported per run, counted durably, and the next candidate is still reclaimed.
#[test]
fn an_unrepresentable_journal_is_reported_and_the_sweep_continues() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "bad", 3);
    settled_run(&store, "good", 3);
    store
        .db
        .call(|db| {
            db.execute(
                "UPDATE run_events SET payload=json_set(payload,'$.future_field','keep')
                 WHERE run_id='bad' AND idx=1",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let failed = entries
        .iter()
        .find(|entry| entry["runId"] == "bad")
        .unwrap();
    assert_eq!(failed["skip"], "error");
    assert!(failed["error"]
        .as_str()
        .unwrap()
        .contains("unknown event envelope"));
    let reclaimed = entries
        .iter()
        .find(|entry| entry["runId"] == "good")
        .unwrap();
    assert_eq!(reclaimed["skip"], Value::Null);
    let stats = store.journal_stats().unwrap();
    assert_eq!(stats["skipped"]["error"], 1);
    assert_eq!(stats["settledUncompacted"]["runs"], 1, "only 'bad' is left");
    // The refused journal is untouched and still replayable raw.
    let page = store.replay_page("s", "bad", -1, false, None).unwrap();
    assert!(page.snapshot.is_none());
    assert_eq!(page.events.len(), 5);
}

/// A short work budget ends the call with `hasMore`, so a caller keeps looping
/// instead of holding the shared SQLite worker for the whole database — but the
/// first candidate always runs, so a call never reports `hasMore` with nothing
/// done (that would spin forever on a database whose scan outlived the budget).
#[test]
fn the_work_budget_ends_a_call_after_at_least_one_run() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "one", 3);
    settled_run(&store, "two", 3);
    let report = store
        .reclaim_settled_journals(Duration::ZERO, false)
        .unwrap();
    assert_eq!(report["hasMore"], true, "the second run is still queued");
    assert_eq!(report["reclaimedRuns"], 1);
    assert!(report["quickCheck"].is_null(), "not finished yet");
    assert_eq!(raw_rows(&store), 5, "one journal was retired, one was not");
    let rest = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(rest["hasMore"], false);
    assert_eq!(rest["quickCheck"], "ok");
    assert_eq!(raw_rows(&store), 0);
}

/// A run the snapshot cannot represent stays a candidate forever, so `hasMore`
/// must not answer `true` for it: a caller would loop on the same refusal instead
/// of finishing the sweep (measured: 1,042 identical refusals of the same two
/// runs before this rule).
#[test]
fn an_unretirable_run_does_not_keep_the_sweep_looping() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "stuck", 3);
    store
        .db
        .call(|db| {
            // The last event is not `agent_end`, and the run settled just now, so
            // its producer may still append that tail: inside the grace window
            // nothing may retire it, and the sweep must not loop on it either.
            db.execute("DELETE FROM run_events WHERE run_id='stuck' AND idx=4", [])?;
            db.execute(
                "UPDATE runs SET completed_at_ms=?1 WHERE run_id='stuck'",
                [crate::session::journal_compaction::now_ms()],
            )?;
            Ok(())
        })
        .unwrap();
    let first = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(first["entries"][0]["skip"], "not_terminal");
    assert_eq!(first["hasMore"], false, "nothing else can be done now");
    let second = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(second["reclaimedRuns"], 0);
    assert_eq!(second["hasMore"], false);
}

#[test]
fn explicit_legacy_reclaim_never_rewrites_canonical_conversations() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    store.reserve_segmented("s").unwrap();
    store.replace("s",vec![json!({"id":"user","type":"user","role":"user","timestamp":"2026-10-26T00:00:00Z","content":"preserved🙂".repeat(20000)})]).unwrap();
    let before = store.entries("s").unwrap();
    let outcome = store
        .compact_run_cancellable("s", "run", &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        outcome.skip.map(|reason| reason.as_str()),
        Some("canonical_format")
    );
    assert_eq!(outcome.deleted, 0);
    assert_eq!(store.entries("s").unwrap(), before);
    assert_eq!(store.journal_stats().unwrap()["runSnapshots"]["rows"], 0);
}

/// The other half of that rule: the same truncated run, once its settle time is
/// older than the grace window, is exactly what the sweep should reclaim. This
/// is the 50-run / 762k-event (179 MiB) leftover the first measurement found.
#[test]
fn the_sweep_folds_a_truncated_stream_once_its_run_has_settled() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "crash", 40);
    store
        .db
        .call(|db| {
            db.execute("DELETE FROM run_events WHERE run_id='crash' AND idx=41", [])?;
            db.execute(
                "UPDATE runs SET status='interrupted' WHERE run_id='crash'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(report["reclaimedRuns"], 1);
    assert_eq!(raw_rows(&store), 0);
    assert_eq!(
        report["entries"][0]["skip"],
        serde_json::Value::Null,
        "kept means the run was refused; this one had to be folded"
    );
    let stats = store.journal_stats().unwrap();
    assert_eq!(stats["truncatedPublishes"], 1);
}

/// The startup catch-up is the reason a store no longer drifts: it folds what a
/// crash or a stop left behind without anybody asking. Its bounds are the point,
/// so this asserts both — the plan stops at `max_runs`, the leftovers are
/// announced with `hasMore`, and a second pass continues.
#[test]
fn the_startup_catch_up_is_bounded_and_resumable() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    store.bind_legacy_events("s").unwrap();
    for run in ["r0", "r1", "r2", "r3", "r4", "r5"] {
        settled_run(&store, run, 2);
    }
    let first = store
        .catch_up_settled_journals(2, Duration::from_secs(30))
        .unwrap();
    assert_eq!(first.folded, 2, "max_runs is a hard bound");
    assert!(first.has_more, "the rest is the next start's work");
    assert_eq!(raw_rows(&store), 16, "four runs still hold their journal");

    let second = store
        .catch_up_settled_journals(2, Duration::from_secs(30))
        .unwrap();
    assert_eq!(second.folded, 2);
    assert!(second.has_more);

    let third = store
        .catch_up_settled_journals(2, Duration::from_secs(30))
        .unwrap();
    assert_eq!(third.folded, 2);
    assert!(!third.has_more, "the backlog is drained");
    assert_eq!(raw_rows(&store), 0);
    assert_eq!(third.errors, 0);
    assert!(
        third.refused.is_empty(),
        "nothing was kept: {:?}",
        third.refused
    );

    // A drained store says so instead of folding anything on the next start.
    let idle = store
        .catch_up_settled_journals(2, Duration::from_secs(30))
        .unwrap();
    assert_eq!(idle.examined, 0);
    assert_eq!(idle.folded, 0);
}

/// A catch-up must not spend its whole budget on runs it has to refuse — the
/// refusal is decided from one indexed read, before any fold is built.
#[test]
fn the_startup_catch_up_reports_why_it_kept_a_journal() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "fresh", 3);
    store
        .db
        .call(|db| {
            db.execute("DELETE FROM run_events WHERE run_id='fresh' AND idx=4", [])?;
            db.execute(
                "UPDATE runs SET completed_at_ms=?1 WHERE run_id='fresh'",
                [crate::session::journal_compaction::now_ms()],
            )?;
            Ok(())
        })
        .unwrap();
    let report = store
        .catch_up_settled_journals(4, Duration::from_secs(30))
        .unwrap();
    assert_eq!(report.folded, 0);
    assert_eq!(report.examined, 1);
    assert_eq!(report.refused, vec![("not_terminal".to_string(), 1)]);
    assert_eq!(raw_rows(&store), 4, "the journal is untouched");
}

/// The sweep's whole purpose is that the raw journal is the *only* thing it
/// removes: the conversation a reader sees is `entries` plus `message_blocks`,
/// and a reclamation that touched either would be data loss dressed as
/// maintenance. Measured on a real 4.4 GiB store, all 337 transcripts were
/// byte-identical across a sweep; this pins the same invariant in the store.
#[test]
fn a_sweep_leaves_the_conversation_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 40);
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',0,'e0','message','user','run',1,'{}','{\"text\":\"hi\"}')",
                [],
            )?;
            db.execute(
                "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,
                                            metadata_json)
                 VALUES ('s',0,0,'text','hi','{}')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let conversation = |db: &mut rusqlite::Connection| -> anyhow::Result<(i64, String, String)> {
        Ok((
            db.query_row("SELECT count(*) FROM entries", [], |row| row.get(0))?,
            db.query_row("SELECT content_json FROM entries", [], |row| row.get(0))?,
            db.query_row("SELECT text FROM message_blocks", [], |row| row.get(0))?,
        ))
    };
    let before = store.db.call(conversation).unwrap();
    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(report["reclaimedRuns"], 1);
    assert_eq!(raw_rows(&store), 0);
    assert_eq!(store.db.call(conversation).unwrap(), before);
}

/// A large legacy block moves its text into a compressed body; the projection
/// still returns exactly that text.
#[test]
fn a_large_block_is_stored_compressed_and_projects_identically() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 0);
    let text = "工具输出内容".repeat(600);
    let seeded = text.clone();
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',0,'e0','tool','tool','run',1,'{}',NULL)",
                [],
            )?;
            db.execute(
                "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,
                                            arguments_json,metadata_json)
                 VALUES ('s',0,0,'tool_result',?1,NULL,'{}')",
                [seeded],
            )?;
            Ok(())
        })
        .unwrap();
    let projected = |db: &mut rusqlite::Connection| -> anyhow::Result<String> {
        Ok(db.query_row(
            "SELECT text FROM resolved_message_blocks WHERE session_id='s'",
            [],
            |row| row.get(0),
        )?)
    };
    assert_eq!(store.db.call(projected).unwrap(), text);
    assert_eq!(
        store.db.call(|db| super::plan_block_bodies(db)).unwrap().0,
        1
    );
    let (moved, before, after) = store
        .db
        .call(|db| super::compress_block_bodies(db, 8))
        .unwrap();
    assert_eq!(moved, 1);
    assert!(after < before, "{after} bytes must be fewer than {before}");
    let inline: Option<String> = store
        .db
        .call(|db| {
            Ok(db.query_row("SELECT text FROM message_blocks", [], |r| {
                r.get::<_, Option<String>>(0)
            })?)
        })
        .unwrap();
    assert_eq!(inline, None, "the inline copy is cleared");
    assert_eq!(
        store.db.call(projected).unwrap(),
        text,
        "same text, one row"
    );
    assert_eq!(
        store.db.call(|db| super::plan_block_bodies(db)).unwrap().0,
        0
    );
}

/// A big entry envelope moves into a compressed body; the projection still
/// carries every field it had.
#[test]
fn a_large_entry_envelope_is_stored_compressed_and_projects_identically() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 0);
    let metadata = serde_json::json!({
        "marker": "envelope-kept",
        "padding": "内容".repeat(800),
    })
    .to_string();
    let seeded = metadata.clone();
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',0,'e0','message','user','run',1,?1,'[]')",
                [seeded],
            )?;
            Ok(())
        })
        .unwrap();
    let payload = |db: &mut rusqlite::Connection| -> anyhow::Result<String> {
        Ok(db.query_row(
            "SELECT payload FROM entry_records WHERE session_id='s'",
            [],
            |row| row.get(0),
        )?)
    };
    assert!(store.db.call(payload).unwrap().contains("envelope-kept"));
    let (moved, before, after) = store
        .db
        .call(|db| super::compress_entry_bodies(db, 8))
        .unwrap();
    assert_eq!(moved, 1);
    assert!(after < before, "{after} bytes must be fewer than {before}");
    let inline: String = store
        .db
        .call(|db| Ok(db.query_row("SELECT metadata_json FROM entries", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(inline, "{}", "the inline document is a placeholder");
    assert!(
        store.db.call(payload).unwrap().contains("envelope-kept"),
        "the projection hydrates the stored body"
    );
    assert_eq!(
        store.db.call(|db| super::plan_entry_bodies(db)).unwrap().0,
        0
    );
}

fn gzip_text(text: &str) -> Vec<u8> {
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(text.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

/// A legacy session converts through the writer: same entries, canonical storage,
/// no block bodies left behind.
#[test]
fn a_legacy_session_converts_through_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 0);
    let body = gzip_text("hello world");
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',0,'e0','message','user','run',1,'{}','[]')",
                [],
            )?;
            db.execute(
                "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,metadata_json)
                 VALUES ('s',0,0,'text',NULL,'{}')",
                [],
            )?;
            db.execute(
                "INSERT INTO message_block_bodies(session_id,entry_position,ordinal,field,encoding,body)
                 VALUES ('s',0,0,'text','gzip',?1)",
                [body],
            )?;
            Ok(())
        })
        .unwrap();
    let payload = |db: &mut rusqlite::Connection| -> anyhow::Result<String> {
        Ok(db.query_row(
            "SELECT payload FROM entry_records WHERE session_id='s' ORDER BY position LIMIT 1",
            [],
            |row| row.get(0),
        )?)
    };
    let before = store.db.call(payload).unwrap();
    assert!(before.contains("hello world"));

    let (converted, entries, bodies) =
        crate::session::content::legacy_migrate::apply(&store, 4).unwrap();
    assert_eq!(converted, 1);
    assert_eq!(entries, 1);
    assert_eq!(bodies, 1, "one legacy block body was converted");
    assert_eq!(
        store
            .db
            .read(|db| Ok(db.query_row(
                "SELECT count(*) FROM message_block_bodies WHERE session_id='s'",
                [],
                |r| r.get::<_, i64>(0)
            )?))
            .unwrap(),
        0
    );

    let (pending, canonical): (i64, i64) = store
        .db
        .call(|db| {
            Ok((
                db.query_row("SELECT count(*) FROM legacy_conversions", [], |r| r.get(0))?,
                db.query_row(
                    "SELECT count(*) FROM session_formats WHERE format=2",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .unwrap();
    assert_eq!(pending, 0, "the conversion record is cleared");
    assert_eq!(canonical, 1, "the session is canonical");
    // The payload is rebuilt by the writer, so key order follows its own
    // construction; the document it describes is the same one.
    let after: serde_json::Value = serde_json::from_str(&store.db.call(payload).unwrap()).unwrap();
    let before: serde_json::Value = serde_json::from_str(&before).unwrap();
    assert_eq!(after, before, "same entries, rebuilt");
}

/// A legacy conversation whose run died between a tool call and its result shows
/// the synthetic result that says so. Converting it must not take that row away:
/// the reader sees the same conversation, byte for byte, before and after.
///
/// The rows themselves are not the entry list — the placeholder exists only in
/// the display projection (`repair_dangling_tool_calls` builds it in memory), so
/// a conversion that keeps every entry can still change what a reader is shown.
#[test]
fn converting_a_legacy_session_keeps_the_row_an_interrupted_call_displays() {
    let dir = tempfile::tempdir().unwrap();
    let manager = crate::session::Manager::new(dir.path().join("sessions"));
    let store = manager.storage().unwrap().clone();
    store
        .db
        .call(|db| {
            db.execute("INSERT INTO sessions(id) VALUES ('s')", [])?;
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',0,'e0','user','user','run-1',1792576826574,
                         '{\"timestamp\":\"2026-10-21T10:00:26.574Z\"}','[]')",
                [],
            )?;
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',1,'e1','assistant','assistant','run-1',1792576826574,
                         '{\"timestamp\":\"2026-10-21T10:00:26.574Z\"}','[]')",
                [],
            )?;
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',2,'e2','user','user','run-2',1792576924496,
                         '{\"timestamp\":\"2026-10-21T10:02:04.496Z\"}','[]')",
                [],
            )?;
            // One block body, so the session is a conversion candidate at all.
            db.execute(
                "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,metadata_json)
                 VALUES ('s',0,0,'text',NULL,'{}')",
                [],
            )?;
            db.execute(
                "INSERT INTO message_block_bodies(session_id,entry_position,ordinal,field,encoding,body)
                 VALUES ('s',0,0,'text','gzip',?1)",
                [gzip_text("hello")],
            )?;
            // The call that never got a result.
            db.execute(
                "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,
                                            tool_call_id,tool_name,arguments_json,metadata_json)
                 VALUES ('s',1,0,'tool_call','call-1','shell','{\"command\":\"ls\"}','{}')",
                [],
            )?;
            db.execute(
                "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,metadata_json)
                 VALUES ('s',2,0,'text','next question','{}')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let page = |manager: &crate::session::Manager| -> Vec<serde_json::Value> {
        manager.history_page("s", None, Some(0), Some(100)).unwrap()["entries"]
            .as_array()
            .unwrap()
            .clone()
    };
    let before = page(&manager);
    let shown = serde_json::to_string(&before).unwrap();
    assert!(
        shown.contains(crate::session::repair::TOOL_LOST_PLACEHOLDER_PREFIX),
        "the interrupted call is displayed as lost: {shown}"
    );

    let (converted, entries, bodies) =
        crate::session::content::legacy_migrate::apply(&store, 4).unwrap();
    assert_eq!(
        store.storage_format("s").unwrap(),
        2,
        "the first history read already converted the session"
    );
    assert_eq!(
        (converted, entries, bodies),
        (0, 0, 0),
        "an explicit sweep must not redo the conversion"
    );

    let after = page(&manager);
    assert_eq!(after, before, "the reader sees the same conversation");
}

/// A conversion interrupted after it recorded its payloads is finished by the
/// recovery pass instead of leaving the session empty.
#[test]
fn an_interrupted_conversion_is_finished_by_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 0);
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',0,'e0','message','user','run',1,'{}','[]')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    // What the "reserve" step leaves behind when the process dies right after it.
    let recorded = store
        .db
        .call(|db| {
            Ok(db.query_row(
                "SELECT payload FROM entry_records WHERE session_id='s'",
                [],
                |row| row.get::<_, String>(0),
            )?)
        })
        .unwrap();
    let payloads = format!("[{}]", recorded);
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO legacy_conversions(session_id,payloads,started_at_ms) VALUES ('s',?1,1)",
                [payloads],
            )?;
            db.execute("INSERT INTO session_formats(session_id,format) VALUES ('s',2) ON CONFLICT DO NOTHING", [])?;
            db.execute("DELETE FROM entries WHERE session_id='s'", [])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store
            .db
            .call(
                |db| Ok(db.query_row("SELECT count(*) FROM entries", [], |r| r.get::<_, i64>(0))?)
            )
            .unwrap(),
        0,
        "the session starts empty, as an interrupted conversion leaves it"
    );
    assert_eq!(store.recover_legacy_conversions(8).unwrap(), 1);
    let (entries, pending): (i64, i64) = store
        .db
        .call(|db| {
            Ok((
                db.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))?,
                db.query_row("SELECT count(*) FROM legacy_conversions", [], |r| r.get(0))?,
            ))
        })
        .unwrap();
    assert_eq!(entries, 1, "the entries came back");
    assert_eq!(pending, 0, "the record is cleared");
}

/// A canonical stream is written as deltas. Once its run has settled, the sweep
/// coalesces them into the range the writer would have produced had every
/// fragment arrived in one batch: the same bytes at the same offsets, in fewer
/// rows. The fixture publishes the snapshot first, which is what a previous
/// build's sweep left behind: the raw journal is gone, the fragments are not.
#[test]
fn the_sweep_folds_a_settled_stream_into_the_range_the_writer_would_have_written() {
    use crate::session::content::journal::Writer;

    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    store.reserve_segmented("s").unwrap();
    store
        .replace(
            "s",
            vec![
                json!({"id":"info","type":"session_info","timestamp":"2026-10-26T00:00:00Z",
                        "content":{"cwd":".","model":"mock"}}),
            ],
        )
        .unwrap();
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT OR IGNORE INTO runs(session_id,run_id,status,completed_at_ms)
                 VALUES ('s','r','completed',1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    // Three fragments, each its own batch, so the writer cannot fold them itself.
    let mut writer = Writer::default();
    let mut offset = 0;
    for (index, text) in ["one ", "two ", "three"].into_iter().enumerate() {
        let event = json!({
            "session_id":"s","run_id":"r","epoch":1,"idx":index as i64,"session_idx":-1,
            "run_sequence":0,"event_id":format!("s:r:1:{index}"),
            "timestamp":"2026-10-26T00:00:00Z","event_type":"text_chunk",
            "data":json!({"entry_id":"m","content_key":"m:text:0","content_offset":offset,
                          "content_bytes":text.len(),"text":text}).to_string(),
        });
        writer.persist(&store, "s", [&event]).unwrap();
        offset += text.len();
    }
    let seal = json!({
        "session_id":"s","run_id":"r","epoch":1,"idx":3,"session_idx":-1,"run_sequence":0,
        "event_id":"s:r:1:3","timestamp":"2026-10-26T00:00:00Z","event_type":"text_end",
        "data":json!({"entry_id":"m","content_key":"m:text:0","content_offset":offset,
                      "content_bytes":0,"content_seal":true}).to_string(),
    });
    writer.persist(&store, "s", [&seal]).unwrap();

    // A previous sweep published this run: the raw journal is gone, so step 1 and
    // step 2 have nothing of this run to do.
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT INTO run_snapshots(session_id,run_id,version,cursor,payload,pricing_payloads)
                 VALUES('s','r',1,0,'{\"messages\":[]}','{}')",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    let pending = store.db.call(|db| plan_settled_folds(db)).unwrap();
    assert!(
        pending.0 >= 1,
        "precondition: the fragments are a fold candidate ({pending:?})"
    );

    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(
        report["settledFolds"]["foldedRuns"], 1,
        "the sweep must fold the settled stream: {report}"
    );
    assert!(
        report["settledFolds"]["rowsAfter"].as_i64().unwrap()
            < report["settledFolds"]["rowsBefore"].as_i64().unwrap(),
        "folding replaces several deltas with one range: {report}"
    );
    assert_eq!(
        store.db.call(|db| plan_settled_folds(db)).unwrap().0,
        0,
        "the fold is idempotent and leaves no candidate behind"
    );
}

/// The sweep's four "same bytes, fewer of them" steps each sit behind their own
/// plan read, and each is the *only* caller of its helper: the helpers were
/// covered one at a time (`content::compress::apply`, `compress_block_bodies`,
/// `compress_entry_bodies`), which is exactly how the sweep's own arms stayed
/// cold with the suite green. One fixture seeds all four pending shapes — a
/// published fold still stored as plain JSON, a sealed content body, an
/// oversized block and an oversized entry envelope — and one sweep encodes them
/// all, so a step that stops being reached fails here by name.
#[test]
fn the_sweep_encodes_every_pending_body_it_finds() {
    use crate::session::content::journal::Writer;

    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    store.reserve_segmented("s").unwrap();
    store
        .replace(
            "s",
            vec![
                json!({"id":"info","type":"session_info","timestamp":"2026-10-26T00:00:00Z",
                        "content":{"cwd":".","model":"mock"}}),
            ],
        )
        .unwrap();

    // A canonical stream whose sealed body is over `COMPRESS_MIN_BODY_BYTES`:
    // step 6 (gzip of a sealed body) is pending, and nothing else may be needed
    // to reach it.
    let mut writer = Writer::default();
    let mut offset = 0i64;
    for (index, text) in ["abc".repeat(300), "def".repeat(300), "ghi".repeat(300)]
        .iter()
        .enumerate()
    {
        let event = json!({
            "session_id":"s","run_id":"r","epoch":1,"idx":index as i64,"session_idx":-1,
            "run_sequence":0,"event_id":format!("s:r:1:{index}"),
            "timestamp":"2026-10-26T00:00:00Z","event_type":"text_chunk",
            "data":json!({"entry_id":"m","content_key":"m:text:0","content_offset":offset,
                          "content_bytes":text.len(),"text":text}).to_string(),
        });
        writer.persist(&store, "s", [&event]).unwrap();
        offset += text.len() as i64;
    }
    let seal = json!({
        "session_id":"s","run_id":"r","epoch":1,"idx":3,"session_idx":-1,"run_sequence":0,
        "event_id":"s:r:1:3","timestamp":"2026-10-26T00:00:00Z","event_type":"text_end",
        "data":json!({"entry_id":"m","content_key":"m:text:0","content_offset":offset,
                      "content_bytes":0,"content_seal":true}).to_string(),
    });
    writer.persist(&store, "s", [&seal]).unwrap();
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT OR IGNORE INTO runs(session_id,run_id,status,completed_at_ms)
                 VALUES ('s','r','completed',1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    // A fold a previous build published as plain JSON: over
    // `SNAPSHOT_BODY_MIN_BYTES` and without a body row, which is the one shape
    // step 3 exists for.
    let payload = format!(
        "{{\"run_id\":\"big\",\"cursor\":9,\"events\":[],\"note\":\"{}\"}}",
        "padding ".repeat(300)
    );
    assert!(
        payload.len() >= crate::session::journal_compaction::SNAPSHOT_BODY_MIN_BYTES,
        "precondition: the fold is above the body threshold ({} bytes)",
        payload.len()
    );
    let stored = payload.clone();
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO run_snapshots(session_id,run_id,version,cursor,payload,pricing_payloads)
                 VALUES('s','big',1,9,?1,'{}')",
                [stored],
            )?;
            Ok(())
        })
        .unwrap();

    // An oversized block (step 7) and an oversized entry envelope (step 8), both
    // compressible text so neither helper's "not worth it" arm can absorb them.
    let block_text = "工具输出内容".repeat(120);
    let block_seeded = block_text.clone();
    let metadata = json!({"marker": "envelope-kept", "padding": "内容".repeat(400)}).to_string();
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',900,'e900','message','user','r',1,?1,'[]')",
                [metadata],
            )?;
            db.execute(
                "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,
                                            arguments_json,metadata_json)
                 VALUES ('s',900,0,'tool_result',?1,NULL,'{}')",
                [block_seeded],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store.db.call(|db| plan_entry_bodies(db)).unwrap().0,
        1,
        "precondition: the envelope is pending"
    );
    assert_eq!(
        store.db.call(|db| plan_block_bodies(db)).unwrap().0,
        1,
        "precondition: the block is pending"
    );

    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(
        report["snapshotBodies"]["encodedRuns"], 1,
        "step 3 must encode the published fold it just found: {report}"
    );
    assert!(
        report["snapshotBodies"]["bytesAfter"].as_i64().unwrap()
            < report["snapshotBodies"]["bytesBefore"].as_i64().unwrap(),
        "the body is smaller than the JSON it replaced: {report}"
    );
    assert_eq!(
        report["bodyEncoding"]["compressedObjects"], 1,
        "step 6 must encode the sealed body: {report}"
    );
    assert!(
        report["bodyEncoding"]["bytesAfter"].as_i64().unwrap()
            < report["bodyEncoding"]["bytesBefore"].as_i64().unwrap(),
        "gzip is smaller than the plaintext it replaced: {report}"
    );
    assert_eq!(
        report["blockEncoding"]["compressedBlocks"], 1,
        "step 7 must move the block's text into a body: {report}"
    );
    assert_eq!(
        report["entryEncoding"]["compressedEntries"], 1,
        "step 8 must move the entry envelope into a body: {report}"
    );

    // Every step is idempotent: the next plan finds nothing, which is what keeps
    // `hasMore` from looping on work already done.
    assert_eq!(
        store.db.call(|db| plan_snapshot_bodies(db)).unwrap().0,
        0,
        "the encoded fold is no longer pending"
    );
    assert_eq!(
        store.db.call(|db| plan_block_bodies(db)).unwrap().0,
        0,
        "the moved block text is no longer pending"
    );
    assert_eq!(
        store.db.call(|db| plan_entry_bodies(db)).unwrap().0,
        0,
        "the moved envelope is no longer pending"
    );

    // The bytes are the same bytes: the fold's payload is now a stub that names
    // its body, and the body decodes back to exactly what was published.
    let (stub, body): (String, Vec<u8>) = store
        .db
        .call(|db| {
            Ok(db.query_row(
                "SELECT s.payload,b.body FROM run_snapshots s
                   JOIN run_snapshot_bodies b
                     ON b.session_id=s.session_id AND b.run_id=s.run_id
                  WHERE s.session_id='s' AND s.run_id='big'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .unwrap();
    assert!(
        stub.contains("run_snapshot_bodies"),
        "the row keeps only the stub: {stub}"
    );
    assert_eq!(
        crate::session::content::compress::decompress(&body).unwrap(),
        payload,
        "the stored body is the fold, byte for byte"
    );
    // And the projection still serves the same text the block used to hold inline.
    assert_eq!(
        store
            .db
            .call(|db| {
                Ok(db.query_row(
                    "SELECT text FROM resolved_message_blocks WHERE session_id='s'",
                    [],
                    |row| row.get::<_, String>(0),
                )?)
            })
            .unwrap(),
        block_text,
        "same text, one row"
    );
}

/// Step 7 sweeps a block's two oversized fields independently, and its existing
/// fixture only ever seeds one of them: a `tool_result` whose *text* is large.
/// A tool call keeps its arguments in `arguments_json`, so the arm that clears
/// that column after the arguments move into a body had never run -- the sweep
/// could stop encoding arguments and every other assertion would still pass.
#[test]
fn the_sweep_moves_a_tool_calls_arguments_into_a_body() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    store.reserve_segmented("s").unwrap();
    store
        .replace(
            "s",
            vec![
                json!({"id":"info","type":"session_info","timestamp":"2026-10-26T00:00:00Z",
                        "content":{"cwd":".","model":"mock"}}),
            ],
        )
        .unwrap();

    // Compressible, and over `BLOCK_BODY_MIN_BYTES`: a real tool call with a
    // large query, not padding invented to cross the threshold.
    let arguments = format!(
        "{{\"query\":\"{} \",\"limit\":20}}",
        "repeated argument text".repeat(40)
    );
    assert!(
        arguments.len() >= 512,
        "precondition: the arguments are above the block threshold ({} bytes)",
        arguments.len()
    );
    let seeded = arguments.clone();
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',700,'e700','message','assistant','r',1,'{}','[]')",
                [],
            )?;
            db.execute(
                "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,
                                            arguments_json,metadata_json)
                 VALUES ('s',700,0,'tool_use',NULL,?1,'{}')",
                [seeded],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store.db.call(|db| plan_block_bodies(db)).unwrap().0,
        1,
        "precondition: the arguments are pending"
    );

    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(
        report["blockEncoding"]["compressedBlocks"], 1,
        "the sweep encodes a block that only carries arguments: {report}"
    );

    // The column is cleared and the body decodes back to the same JSON: the
    // reader is expected to look the arguments up, so a stub left behind would
    // hide them rather than shrink them.
    let (arguments_json, field, body): (Option<String>, String, Vec<u8>) = store
        .db
        .call(|db| {
            Ok(db.query_row(
                "SELECT m.arguments_json,b.field,b.body FROM message_blocks m
                   JOIN message_block_bodies b
                     ON b.session_id=m.session_id AND b.entry_position=m.entry_position
                    AND b.ordinal=m.ordinal
                  WHERE m.session_id='s' AND m.entry_position=700 AND m.ordinal=0",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?)
        })
        .unwrap();
    assert!(
        arguments_json.is_none(),
        "the moved arguments leave no copy in the row: {arguments_json:?}"
    );
    assert_eq!(field, "args", "the body is filed under the arguments field");
    assert_eq!(
        crate::session::content::compress::decompress(&body).unwrap(),
        arguments,
        "the stored body is the arguments, byte for byte"
    );
    assert_eq!(
        store.db.call(|db| plan_block_bodies(db)).unwrap().0,
        0,
        "the encoded arguments are no longer pending"
    );
}

/// Deterministic, incompressible-looking text: uniform over `'#'..='~'` without
/// the backslash, so the same generator also serves as a JSON string body.
///
/// The gzip guard in the body paths compares the encoded body against the
/// original field, so a fixture that wants to exercise the *refusal* needs a
/// field gzip cannot shrink below 90 % of. Uniform printable ASCII is the
/// densest valid UTF-8 this can be: 6.5 bits per byte against gzip's 8, plus
/// the 18-byte stream header, which is what keeps a ~512-byte field marginally
/// above the guard. Generating it from a fixed splitmix64 stream makes the
/// fixture reproducible instead of dependent on a random source.
fn incompressible_text(len: usize) -> String {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    (0..len)
        .map(|_| {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let offset = (z % 91) as u8;
            char::from(0x23 + offset + u8::from(offset >= 0x5C - 0x23))
        })
        .collect()
}

/// A block whose text does not pay for a body row keeps that text inline.
///
/// The guard exists so the sweep cannot make a block *bigger*: 520 bytes of
/// text plus an encoding that does not shrink it is exactly the case where a
/// stored body would be waste. The projection is the same either way, so the
/// assertion that matters is that nothing moved — no body row, the inline text
/// intact — rather than that the numbers came back empty.
#[test]
fn a_block_that_does_not_pay_for_a_body_keeps_its_inline_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 0);
    let text = incompressible_text(520);
    // The fixture only reaches the guard if gzip really fails to pay for this
    // text, so the premise is asserted rather than assumed.
    let encoded = crate::session::content::compress::encode(text.as_bytes()).unwrap();
    assert!(
        encoded.len() * 10 >= text.len() * 9,
        "the fixture must be incompressible: {} bytes of body for {} bytes of text",
        encoded.len(),
        text.len()
    );
    let seeded = text.clone();
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',0,'e0','tool','tool','run',1,'{}',NULL)",
                [],
            )?;
            db.execute(
                "INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,
                                            arguments_json,metadata_json)
                 VALUES ('s',0,0,'tool_result',?1,NULL,'{}')",
                [seeded],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store.db.call(|db| super::plan_block_bodies(db)).unwrap().0,
        1,
        "the block is a candidate by size alone"
    );

    let (moved, before, after) = store
        .db
        .call(|db| super::compress_block_bodies(db, 8))
        .unwrap();
    assert_eq!(
        (moved, before, after),
        (0, 0, 0),
        "a field that does not pay for itself must not be moved"
    );
    let inline: Option<String> = store
        .db
        .call(|db| {
            Ok(db.query_row("SELECT text FROM message_blocks", [], |r| {
                r.get::<_, Option<String>>(0)
            })?)
        })
        .unwrap();
    assert_eq!(
        inline,
        Some(text.clone()),
        "the inline copy is untouched, not cleared"
    );
    let bodies = |db: &mut rusqlite::Connection| -> anyhow::Result<i64> {
        Ok(
            db.query_row("SELECT count(*) FROM message_block_bodies", [], |r| {
                r.get(0)
            })?,
        )
    };
    let bodies = store.db.call(bodies).unwrap();
    assert_eq!(bodies, 0, "no body row was written");
    let projected = |db: &mut rusqlite::Connection| -> anyhow::Result<String> {
        Ok(db.query_row(
            "SELECT text FROM resolved_message_blocks WHERE session_id='s'",
            [],
            |row| row.get(0),
        )?)
    };
    assert_eq!(
        store.db.call(projected).unwrap(),
        text,
        "the projection still returns the text"
    );
}

/// The same refusal on the entry-envelope path: a metadata document gzip cannot
/// shrink keeps its column instead of gaining a body row.
#[test]
fn an_entry_envelope_that_does_not_pay_for_a_body_stays_inline() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 0);
    let metadata = format!(r#"{{"p":"{}"}}"#, incompressible_text(510));
    let encoded = crate::session::content::compress::encode(metadata.as_bytes()).unwrap();
    assert!(
        encoded.len() * 10 >= metadata.len() * 9,
        "the fixture must be incompressible: {} bytes of body for {} bytes of metadata",
        encoded.len(),
        metadata.len()
    );
    let seeded = metadata.clone();
    store
        .db
        .call(move |db| {
            db.execute(
                "INSERT INTO entries(session_id,position,entry_id,entry_type,role,run_id,
                                     timestamp_ms,metadata_json,content_json)
                 VALUES ('s',0,'e0','message','user','run',1,?1,'[]')",
                [seeded],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store.db.call(|db| super::plan_entry_bodies(db)).unwrap().0,
        1,
        "the envelope is a candidate by size alone"
    );

    let (moved, before, after) = store
        .db
        .call(|db| super::compress_entry_bodies(db, 8))
        .unwrap();
    assert_eq!(
        (moved, before, after),
        (0, 0, 0),
        "an envelope that does not pay for itself must not be moved"
    );
    let kept = |db: &mut rusqlite::Connection| -> anyhow::Result<String> {
        Ok(db.query_row("SELECT metadata_json FROM entries", [], |r| r.get(0))?)
    };
    let kept = store.db.call(kept).unwrap();
    assert_eq!(kept, metadata, "the column keeps the whole document");
    let bodies = |db: &mut rusqlite::Connection| -> anyhow::Result<i64> {
        Ok(db.query_row("SELECT count(*) FROM entry_bodies", [], |r| r.get(0))?)
    };
    let bodies = store.db.call(bodies).unwrap();
    assert_eq!(bodies, 0, "no body row was written");
}

/// A spent budget stops the leftover retirement before its first slice, and the
/// rows are still there for the next call: an interrupted sweep must never
/// report rows deleted that it did not delete.
#[test]
fn a_spent_budget_leaves_leftover_rows_for_the_next_call() {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    settled_run(&store, "run", 5);
    store.compact_run("s", "run").unwrap();
    // The state a crash between slices leaves: published snapshot plus raw rows.
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT INTO run_events(session_id,run_id,epoch,idx,payload)
                 VALUES ('s','run',0,99,'{}')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(raw_rows(&store), 1);

    let report = store
        .reclaim_settled_journals(Duration::ZERO, false)
        .unwrap();
    assert_eq!(report["leftoverRuns"], 0, "no leftover run was completed");
    assert_eq!(report["reclaimedEvents"], 0, "nothing was reported deleted");
    assert_eq!(raw_rows(&store), 1, "the leftover row is still there");

    // The next call, with a budget, retires it.
    let rest = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(rest["leftoverRuns"], 1);
    assert_eq!(rest["leftoverEvents"], 1);
    assert_eq!(raw_rows(&store), 0);
    assert_eq!(rest["quickCheck"], "ok");
}

/// A plan-visible pair the *fold's own* rule refuses stays pending instead of
/// being counted as folded.
///
/// The plan and the fold ask different questions: the plan looks for adjacent
/// fragments of one stream (cursor, byte offset, content id), while the fold
/// additionally requires them to agree on the flags the writer stamps. A pair
/// that satisfies the plan but not the fold must leave `pendingRows` where it
/// found it; reporting it as folded would tell the next sweep there is nothing
/// left to do while the rows are still there.
#[test]
fn a_fold_that_merges_nothing_is_not_counted_as_folded() {
    use crate::session::content::journal::Writer;

    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    store.reserve_segmented("s").unwrap();
    store
        .replace(
            "s",
            vec![
                json!({"id":"info","type":"session_info","timestamp":"2026-10-26T00:00:00Z",
                        "content":{"cwd":".","model":"mock"}}),
            ],
        )
        .unwrap();
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT OR IGNORE INTO runs(session_id,run_id,status,completed_at_ms)
                 VALUES ('s','r','completed',1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    // Three fragments in three batches, so the writer cannot fold them itself.
    let mut writer = Writer::default();
    let mut offset = 0;
    for (index, text) in ["one ", "two ", "three"].into_iter().enumerate() {
        let event = json!({
            "session_id":"s","run_id":"r","epoch":1,"idx":index as i64,"session_idx":-1,
            "run_sequence":0,"event_id":format!("s:r:1:{index}"),
            "timestamp":"2026-10-26T00:00:00Z","event_type":"text_chunk",
            "data":json!({"entry_id":"m","content_key":"m:text:0","content_offset":offset,
                          "content_bytes":text.len(),"text":text}).to_string(),
        });
        writer.persist(&store, "s", [&event]).unwrap();
        offset += text.len();
    }
    let seal = json!({
        "session_id":"s","run_id":"r","epoch":1,"idx":3,"session_idx":-1,"run_sequence":0,
        "event_id":"s:r:1:3","timestamp":"2026-10-26T00:00:00Z","event_type":"text_end",
        "data":json!({"entry_id":"m","content_key":"m:text:0","content_offset":offset,
                      "content_bytes":0,"content_seal":true}).to_string(),
    });
    writer.persist(&store, "s", [&seal]).unwrap();
    // Alternate the flag word by row id: neighbours in one stream then disagree,
    // which is exactly the case the plus-folding does not cover. The plan pairs
    // them by cursor, offset and content id, and only the fold compares flags. A
    // row without a content body must keep flag 0, so the value stays within the
    // column's `0..=7` guard.
    store
        .db
        .call(|db| {
            db.execute(
                "UPDATE stream_changes SET flags = CASE WHEN content_id IS NULL THEN 0 ELSE id % 2 END",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let pending_before = store.db.call(|db| plan_settled_folds(db)).unwrap();
    assert!(
        store.db.call(|db| plan_settled_folds(db)).unwrap().0 >= 1,
        "the fixture must leave a plan-visible pair, or the fold is never asked"
    );

    let report = store
        .reclaim_settled_journals(Duration::from_secs(30), false)
        .unwrap();
    assert_eq!(
        report["settledFolds"]["foldedRuns"], 0,
        "a fold that merged nothing is not a folded run: {report}"
    );
    assert!(
        report["settledFolds"]["pendingRows"].as_i64().unwrap() > 0,
        "the refused fragments are still pending: {report}"
    );
    assert_eq!(
        report["settledFolds"]["rowsBefore"], report["settledFolds"]["rowsAfter"],
        "no row may be reported deleted: {report}"
    );
    assert!(
        pending_before.0 >= 1,
        "precondition: the fixture left a plan-visible pair ({pending_before:?})"
    );
}
