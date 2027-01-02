// Flake note (2026-11-03, unreproduced).
//
// This suite once reported `29 passed; 1 failed` in the run immediately after a
// `cargo fmt` rebuilt the test binary in a worktree that was also running a
// measurement agent; the failing test's name was not captured. Thirty runs
// afterwards were green — 20 with the default parallel harness and 10 with
// `--test-threads=1`, all `30 passed` — so nothing here reproduces on demand,
// and nothing was changed on the strength of one unnamed failure.
//
// If it recurs, read the test name the harness prints before anything else, then
// look at these three, which depend on real timing rather than stored state:
//
//   * `a_concurrent_append_never_produces_an_inconsistent_snapshot` — a background
//     appender racing the fold. Fails as a snapshot whose events disagree with
//     the journal, not as a timeout.
//   * `transactions::a_pinned_reader_blocks_the_checkpoint_but_not_the_reclamation`
//     — asserts a reader is still in flight when the checkpointer runs. Fails as
//     the checkpoint succeeding.
//   * `scheduling::a_start_folds_the_backlog_and_a_failed_fold_is_not_retried` —
//     watches a retry clock. Fails as an extra or missing attempt.
//
// The snapshot cache added for replay reads is *not* a suspect for this suite:
// `run_snapshot_cache` is written only from `broadcaster::replay::run_snapshot`,
// which none of these tests call, and that write is the only one off-thread
// (`spawn_blocking`); the cache helpers these tests do exercise go through the
// synchronous `db.call_as` queue.
use super::*;
use crate::rpc::SseBroadcaster;
use serde_json::json;

use crate::session::journal_compactor::CompletedRunCompactor;
use std::sync::mpsc;

#[test]
fn obsolete_snapshot_cleanup_state_is_removed_without_rewriting_existing_payloads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = fixture(&path, "completed", 1000);
    store.compact_run("s", "run").unwrap();
    let original: String = store.db.call(|db| {
        let count: i64 = db.query_row(
            "SELECT count(*) FROM pragma_table_info('run_snapshots') WHERE name='raw_pending'",
            [], |r|r.get(0))?;
        assert_eq!(count, 0, "new databases have no retired field");
        let payload: String = db.query_row("SELECT payload FROM run_snapshots",[],|r|r.get(0))?;
        db.execute_batch("ALTER TABLE run_snapshots ADD COLUMN raw_pending INTEGER NOT NULL DEFAULT 0;
            UPDATE run_snapshots SET raw_pending=1;
            CREATE INDEX run_snapshots_cleanup ON run_snapshots(session_id,run_id) WHERE raw_pending=1;
            CREATE TRIGGER forbid_snapshot_update BEFORE UPDATE ON run_snapshots BEGIN SELECT RAISE(ABORT,'snapshot rewritten'); END;
            CREATE TRIGGER forbid_snapshot_delete BEFORE DELETE ON run_snapshots BEGIN SELECT RAISE(ABORT,'snapshot deleted'); END;
            CREATE TRIGGER forbid_snapshot_insert BEFORE INSERT ON run_snapshots BEGIN SELECT RAISE(ABORT,'snapshot inserted'); END;
            PRAGMA user_version=5;")?;
        Ok(payload)
    }).unwrap();
    drop(store);
    let store = SqliteStore::open(&path).unwrap();
    let (version, index_count, payload, legacy_flag) = store
        .db
        .call(|db| {
            Ok((
                db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
                db.query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE name='run_snapshots_cleanup'",
                    [],
                    |r| r.get::<_, i64>(0),
                )?,
                db.query_row("SELECT payload FROM run_snapshots", [], |r| {
                    r.get::<_, String>(0)
                })?,
                db.query_row("SELECT raw_pending FROM run_snapshots", [], |r| {
                    r.get::<_, i64>(0)
                })?,
            ))
        })
        .unwrap();
    assert_eq!(version, crate::session::database::CURRENT_SCHEMA_VERSION);
    assert_eq!(index_count, 0);
    assert_eq!(payload, original);
    assert_eq!(
        legacy_flag, 1,
        "old columns are left intact rather than copying the table"
    );
    assert_eq!(
        text(
            &store
                .replay_page("s", "run", -1, false, None)
                .unwrap()
                .snapshot
                .unwrap()
        ),
        "中文𠮷".repeat(1000)
    );
}

fn fixture(path: &std::path::Path, status: &str, chunks: usize) -> SqliteStore {
    let store = SqliteStore::open(path).unwrap();
    store.bind_legacy_events("s").unwrap();
    let status = status.to_owned();
    store.db.call(move |db| {
        db.execute("INSERT INTO runs(session_id,run_id,status,completed_at_ms) VALUES ('s','run',?1,1)",[status])?;
        Ok(())
    }).unwrap();
    let mut events = vec![SseEvent {
        run_id: "run".into(),
        idx: 0,
        ..SseEvent::new("agent_start", json!({}))
    }];
    for idx in 1..=chunks {
        events.push(SseEvent {
            run_id: "run".into(),
            idx: idx as i64,
            ..SseEvent::new("text_chunk", json!({"text":"中文𠮷"}))
        });
    }
    events.push(SseEvent {
        run_id: "run".into(),
        idx: chunks as i64 + 1,
        ..SseEvent::new("agent_end", json!({"state":"completed"}))
    });
    store
        .append_events(
            "s",
            events
                .into_iter()
                .map(|e| serde_json::to_value(e).unwrap())
                .collect(),
        )
        .unwrap();
    store
}

fn text(snapshot: &RunJournalSnapshot) -> String {
    snapshot
        .events
        .iter()
        .filter(|e| e.event_type == "text_chunk")
        .map(|e| {
            serde_json::from_str::<serde_json::Value>(&e.data).unwrap()["text"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

/// One run whose raw events are exactly `bodies`, closed with `agent_end`.
/// `bodies` are `(event_type, data)` pairs at idx 1.. so the fixture ends with
/// a proper terminal and every idx stays contiguous (compaction revalidates the
/// count it read).
fn run_with_bodies(path: &std::path::Path, bodies: Vec<(&str, String)>) -> SqliteStore {
    let store = SqliteStore::open(path).unwrap();
    store.bind_legacy_events("s").unwrap();
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT INTO runs(session_id,run_id,status,completed_at_ms) VALUES ('s','run','completed',1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let mut events = vec![SseEvent {
        run_id: "run".into(),
        idx: 0,
        ..SseEvent::new("agent_start", json!({}))
    }];
    for (index, (kind, data)) in bodies.into_iter().enumerate() {
        let mut event = SseEvent::new(kind, json!({}));
        event.data = data;
        event.run_id = "run".into();
        event.idx = index as i64 + 1;
        events.push(event);
    }
    let mut terminal = SseEvent::new("agent_end", json!({"state": "completed"}));
    terminal.run_id = "run".into();
    terminal.idx = events.len() as i64;
    events.push(terminal);
    store
        .append_events(
            "s",
            events
                .into_iter()
                .map(|e| serde_json::to_value(e).unwrap())
                .collect(),
        )
        .unwrap();
    store
}

fn snapshot_rows(store: &SqliteStore) -> i64 {
    store
        .db
        .call(|db| Ok(db.query_row("SELECT count(*) FROM run_snapshots", [], |r| r.get(0))?))
        .unwrap()
}

/// One run-encoded event whose `data` is valid JSON but **escape-heavy**: a
/// string of control characters, each of which a JSON serializer writes as the
/// six-byte `\u0001`. This is what separates the two quantities the two budget
/// checks measure.
fn escape_heavy_data(control_chars: usize) -> String {
    json!({ "k": "\u{1}".repeat(control_chars) }).to_string()
}

/// The budget is a target, not a veto: a run whose fold is over it used to be
/// skipped forever (`Ok(0)`), which is exactly how `run_events` grew to 1.4M
/// rows on a real database. It is now published anyway, and the publish is
/// counted so the operator can see that this run's visible content alone is
/// large.
#[test]
fn a_run_larger_than_the_snapshot_budget_is_reclaimed_anyway() {
    // `DeltaFolder` counts a non-coalescable event as `data.len() + 512`, so the
    // fixture needs `n * (data.len() + 512) > SNAPSHOT_BYTE_BUDGET`. **A single
    // larger event does not work**: the reader caps each *stored* payload at its
    // 4 MiB page budget and returns NULL above that (`oversized_event`), and the
    // stored form is the event re-serialized, so it is bigger than `data`. Many
    // events of ~2 MiB keep every payload readable and still cross the budget.
    let data = escape_heavy_data(333_332);
    let per_event = data.len() + 512;
    let events = SNAPSHOT_BYTE_BUDGET / per_event + 1;
    assert!(
        per_event * events > SNAPSHOT_BYTE_BUDGET,
        "the fixture must cross the budget: {per_event} x {events}"
    );
    let dir = tempfile::tempdir().unwrap();
    let store = run_with_bodies(
        &dir.path().join("agent.db"),
        (0..events)
            .map(|_| ("provider_payload", data.clone()))
            .collect(),
    );
    let raw: i64 = store
        .db
        .call(|db| Ok(db.query_row("SELECT count(*) FROM run_events", [], |r| r.get(0))?))
        .unwrap();
    assert!(raw > 0, "the fixture has raw events to retire");

    assert_eq!(
        store.compact_run("s", "run").unwrap(),
        raw as usize,
        "an over-budget run must still be reclaimed"
    );
    assert_eq!(snapshot_rows(&store), 1, "the snapshot must be published");
    let kept: i64 = store
        .db
        .call(|db| Ok(db.query_row("SELECT count(*) FROM run_events", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(kept, 0, "the raw journal must be retired");
    // The publish is visible as a counter, not just as a log line.
    let stats = store.journal_stats().unwrap();
    assert_eq!(stats["oversizePublishes"], 1);
    assert_eq!(stats["runEvents"]["rows"], 0);
}

/// The same budget applies to the **serialized** payload, a different quantity
/// from the fold estimate: serializing the snapshot embeds each event's `data`
/// string *as a JSON string*, so every escape in it is re-expanded (7/6 growth
/// for escape-heavy text). Two events sit inside the estimate and cross it after
/// serialization — and the run is still reclaimed.
#[test]
fn an_escape_heavy_payload_is_published_even_when_serialization_crosses_the_budget() {
    let data = escape_heavy_data(333_332);
    let per_event = data.len() + 512;
    assert!(
        per_event * 2 <= SNAPSHOT_BYTE_BUDGET,
        "the estimate must stay inside the budget for two events: {}",
        per_event * 2
    );
    let reserialized = serde_json::to_string(&data).unwrap().len();
    assert!(
        reserialized * 2 > SNAPSHOT_BYTE_BUDGET,
        "the serialized pair must exceed the budget: {}",
        reserialized * 2
    );

    let dir = tempfile::tempdir().unwrap();
    let store = run_with_bodies(
        &dir.path().join("agent.db"),
        vec![
            ("provider_payload", data.clone()),
            ("provider_payload", data),
        ],
    );
    assert_eq!(store.compact_run("s", "run").unwrap(), 4);
    assert_eq!(snapshot_rows(&store), 1);
    let page = store.replay_page("s", "run", -1, false, None).unwrap();
    let snapshot = page.snapshot.expect("published snapshot");
    assert_eq!(snapshot.cursor, 3);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&snapshot.events[1].data).unwrap()["k"]
            .as_str()
            .map(str::len),
        Some(333_332),
        "no content may be dropped to fit the budget"
    );
}

/// Everything a client can see, reduced without the production fold: the text
/// stream in order, and each tool call with its announced arguments and result.
fn visible(events: &[SseEvent]) -> (String, Vec<(String, String, String)>) {
    let mut text = String::new();
    let mut tools: Vec<(String, String, String)> = Vec::new();
    for event in events {
        let Ok(data) = serde_json::from_str::<serde_json::Value>(&event.data) else {
            continue;
        };
        match event.event_type.as_str() {
            "text_chunk" | "thinking_delta" => {
                if let Some(chunk) = data["text"].as_str() {
                    text.push_str(chunk);
                }
            }
            "tool_start" => {
                let id = data["tool_id"].as_str().unwrap_or_default().to_owned();
                if !tools.iter().any(|(known, _, _)| *known == id) {
                    tools.push((id.clone(), String::new(), String::new()));
                }
                if data["phase"] == "execution" {
                    if let Some(entry) = tools.iter_mut().find(|(known, _, _)| *known == id) {
                        entry.1 = data["tool_args"].to_string();
                    }
                }
            }
            "tool_end" => {
                let id = data["tool_id"].as_str().unwrap_or_default();
                if let Some(entry) = tools.iter_mut().find(|(known, _, _)| known == id) {
                    entry.2 = data["text"].as_str().unwrap_or_default().to_owned();
                }
            }
            _ => {}
        }
    }
    (text, tools)
}

fn replay_all(store: &SqliteStore) -> Vec<SseEvent> {
    let page = store.replay_page("s", "run", -1, false, None).unwrap();
    page.snapshot
        .map(|snapshot| snapshot.events)
        .unwrap_or(page.events)
}

/// The reason reclamation is allowed to exist: it must not change a single
/// message. Everything a client renders — text in order, tool arguments, tool
/// results — is compared across the retirement, through the real replay entry
/// point rather than the fold the compactor happens to use.
#[test]
fn reclamation_replays_exactly_what_the_raw_journal_did() {
    let dir = tempfile::tempdir().unwrap();
    // A tool call written the way the agent emits it: `input` start, streamed
    // fragments, an `execution` start carrying the same parsed arguments, then
    // the result. Plus thinking and a usage event, so every projection kind the
    // snapshot has to keep is present.
    let mut bodies: Vec<(&str, String)> = Vec::new();
    for index in 0..40 {
        bodies.push((
            "text_chunk",
            json!({"text": format!("chunk {index} ")}).to_string(),
        ));
    }
    bodies.push((
        "tool_start",
        json!({"tool_id":"t1","tool_name":"shell","phase":"input","tool_args":""}).to_string(),
    ));
    for fragment in ["{\"path\":", "\"/tmp/x\"", "}"] {
        bodies.push((
            "tool_delta",
            json!({"tool_id":"t1","text":fragment}).to_string(),
        ));
    }
    bodies.push(("thinking_delta", json!({"text":"considering"}).to_string()));
    bodies.push((
        "tool_start",
        json!({"tool_id":"t1","phase":"execution",
               "tool_args": {"path":"/tmp/x"}})
        .to_string(),
    ));
    bodies.push((
        "tool_end",
        json!({"tool_id":"t1","text":"42 lines"}).to_string(),
    ));
    bodies.push(("usage", json!({"output_tokens": 7}).to_string()));

    let store = SqliteStore::open(&dir.path().join("agent.db")).unwrap();
    store.bind_legacy_events("s").unwrap();
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT INTO runs(session_id,run_id,status,completed_at_ms) VALUES ('s','run','completed',1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let mut events = vec![SseEvent {
        run_id: "run".into(),
        idx: 0,
        ..SseEvent::new("agent_start", json!({}))
    }];
    for (index, (kind, data)) in bodies.into_iter().enumerate() {
        let mut event = SseEvent::new(kind, json!({}));
        event.data = data;
        event.run_id = "run".into();
        event.idx = index as i64 + 1;
        events.push(event);
    }
    let mut terminal = SseEvent::new("agent_end", json!({"state": "completed"}));
    terminal.run_id = "run".into();
    terminal.idx = events.len() as i64;
    events.push(terminal);
    store
        .append_events(
            "s",
            events
                .into_iter()
                .map(|event| serde_json::to_value(event).unwrap())
                .collect(),
        )
        .unwrap();

    let before = visible(&replay_all(&store));
    assert!(
        before.0.contains("chunk 39"),
        "fixture text: {}",
        before.0.len()
    );
    assert_eq!(before.1.len(), 1, "one tool call");
    let retired = store.compact_run("s", "run").unwrap();
    assert!(retired > 0, "the journal must have been reclaimed");
    let after = visible(&replay_all(&store));
    assert_eq!(before.0, after.0, "the text stream changed");
    assert_eq!(before.1, after.1, "a tool call changed");
    // The duplicate argument fragments are what the snapshot is allowed to drop;
    // the parsed arguments they spell out still reach the client from the start.
    let replayed = replay_all(&store);
    assert!(replayed
        .iter()
        .all(|event| event.event_type != "tool_delta"));
    assert!(replayed.iter().any(|event| event.event_type == "tool_end"));
}

/// A late append must never produce a snapshot that disagrees with the journal
/// it replaced. The writer either lands before the commit — and then the build is
/// refused because the source changed — or it is refused because the run is now
/// published. Either way a replay is gap-free and carries every accepted event.
#[test]
fn a_concurrent_append_never_produces_an_inconsistent_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = fixture(&path, "completed", 20_000);
    let last = 20_001i64;
    let writer = SqliteStore::open(&path).unwrap();
    let compacting = store.clone();
    let handle = std::thread::spawn(move || compacting.compact_run("s", "run"));
    std::thread::sleep(std::time::Duration::from_millis(2));
    let appended = writer.append_event(
        "s",
        json!({"run_id":"run","epoch":0,"idx":last + 1,"event_type":"text_chunk",
               "data": json!({"text":"late"}).to_string()}),
    );
    let compacted = handle.join().unwrap();
    assert!(
        compacted.is_ok() || compacted.is_err(),
        "either outcome is legitimate; the replay is what must stay consistent"
    );

    let page = store.replay_page("s", "run", -1, false, None).unwrap();
    let published = page.snapshot.is_some();
    let events = page
        .snapshot
        .map(|snapshot| snapshot.events)
        .unwrap_or(page.events);
    assert_eq!(events.first().map(|event| event.idx), Some(0));
    // A folded snapshot merges runs of deltas into one segment, so its indices
    // step by the size of each merged run; a raw journal is one row per event.
    // What must hold in *both* cases is that nothing is duplicated and nothing
    // goes backwards, and that the last index is exactly the branch's claim.
    assert!(
        events.windows(2).all(|pair| pair[0].idx < pair[1].idx),
        "a replayed journal must not duplicate or reorder an event: published={published} \
         appended={:?} indices={:?}",
        appended.is_ok(),
        events.iter().map(|event| event.idx).collect::<Vec<_>>()
    );
    if !published {
        assert!(
            events.windows(2).all(|pair| pair[1].idx == pair[0].idx + 1),
            "a raw journal is one row per event, so it must be gapless"
        );
    }
    match (published, appended.is_ok()) {
        (true, false) => assert_eq!(
            events.last().map(|event| event.idx),
            Some(last),
            "the published snapshot must cover exactly the journal it replaced"
        ),
        (false, true) => assert_eq!(
            events.last().map(|event| event.idx),
            Some(last + 1),
            "a retained raw journal must still carry the accepted append"
        ),
        (true, true) => assert_eq!(
            events.last().map(|event| event.idx),
            Some(last + 1),
            "a snapshot published after the append must include it"
        ),
        (false, false) => assert_eq!(
            events.last().map(|event| event.idx),
            Some(last),
            "a refused append leaves the raw journal as it was"
        ),
    }
}

/// A raw provider delta that is **not** the plain `{text, type}` shape an old
/// journal is allowed to collapse: its `text` is not a string, so the compactor
/// cannot prove the delta duplicates the authoritative text stream and must keep
/// the whole raw journal. This is the second half of that proof — the key-set
/// half is the `&=` on the lines above.
#[test]
fn a_provider_delta_without_a_text_field_keeps_its_raw_journal() {
    let dir = tempfile::tempdir().unwrap();
    let store = run_with_bodies(
        &dir.path().join("agent.db"),
        vec![
            // A plain visible chunk, so the run is otherwise representable.
            ("text_chunk", json!({"text": "visible"}).to_string()),
            // The delta has a `text` key whose value is not a string: the keys
            // pass the shape test, the value fails the text test.
            ("text_delta", json!({"text": 5}).to_string()),
        ],
    );
    let raw: i64 = store
        .db
        .call(|db| Ok(db.query_row("SELECT count(*) FROM run_events", [], |r| r.get(0))?))
        .unwrap();

    assert_eq!(
        store.compact_run("s", "run").unwrap(),
        0,
        "an unprovable provider delta must keep the raw journal"
    );
    assert_eq!(snapshot_rows(&store), 0, "nothing may be published");
    let kept: i64 = store
        .db
        .call(|db| Ok(db.query_row("SELECT count(*) FROM run_events", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(kept, raw, "every raw event must survive");
}

/// The sibling shape: the delta's keys include one outside `{text, type}`, so the
/// key-set test itself refuses it. Both halves of the guard are reachable and
/// both keep the raw journal.
#[test]
fn a_provider_delta_with_a_foreign_key_keeps_its_raw_journal() {
    let dir = tempfile::tempdir().unwrap();
    let store = run_with_bodies(
        &dir.path().join("agent.db"),
        vec![
            ("text_chunk", json!({"text": "visible"}).to_string()),
            (
                "text_delta",
                json!({"text": "x", "provider_metadata": {"v": 1}}).to_string(),
            ),
        ],
    );
    assert_eq!(
        store.compact_run("s", "run").unwrap(),
        0,
        "a foreign key must keep the raw journal"
    );
    assert_eq!(snapshot_rows(&store), 0);
}

// A real subprocess exit skips Rust destructors, including Transaction::drop.
// Run only this entry point in the child, so the injected fault cannot affect
// concurrently executing parent tests.
#[test]
fn crash_child() {
    let Ok(path) = std::env::var("FUTURE_COMPACTION_CRASH_DB") else {
        return;
    };
    let store = fixture(std::path::Path::new(&path), "completed", 1000);
    store.compact_run("s", "run").unwrap();
    panic!("crash injection did not fire");
}

#[test]
fn process_death_before_and_after_commit_reopens_without_data_loss() {
    for phase in ["after_snapshot", "after_delete", "after_commit"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.db");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "session::journal_compaction::tests::crash_child",
                "--nocapture",
            ])
            .env("FUTURE_COMPACTION_CRASH_DB", &path)
            .env("FUTURE_COMPACTION_CRASH_PHASE", phase)
            .status()
            .unwrap();
        assert_eq!(child.code(), Some(73));
        let store = SqliteStore::open(&path).unwrap();
        let page = store.replay_page("s", "run", -1, false, None).unwrap();
        if phase == "after_commit" {
            assert_eq!(text(&page.snapshot.unwrap()), "中文𠮷".repeat(1000));
        } else {
            assert!(page.snapshot.is_none());
            assert_eq!(page.events.len(), 1002);
            // No automatic recovery compaction; raw paging remains usable.
            assert_eq!(
                store
                    .replay_page("s", "run", 123, false, Some(1))
                    .unwrap()
                    .events
                    .len(),
                1
            );
            continue;
        }
        assert!(store
            .replay_page("s", "run", 123, false, None)
            .unwrap()
            .snapshot
            .is_some());
    }
}

#[path = "journal_compaction_tests/replay.rs"]
mod replay;
#[path = "journal_compaction_tests/scheduling.rs"]
mod scheduling;
#[path = "journal_compaction_tests/transactions.rs"]
mod transactions;
#[path = "journal_compaction_tests/validation.rs"]
mod validation;

// ---- run snapshot cache (D): hit is the fold, everything else is a miss ----

#[test]
fn a_cached_fold_is_byte_identical_to_folding_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = fixture(&path, "completed", 40);
    let page = store.replay_page("s", "run", -1, false, None).unwrap();
    let last = page.events.last().unwrap().clone();
    let folded = crate::rpc::run_snapshot::fold_events(page.events.clone());
    let snapshot = RunJournalSnapshot {
        run_id: "run".into(),
        epoch: last.epoch,
        run_sequence: last.run_sequence,
        cursor: last.idx,
        events: folded.clone(),
    };
    let epoch = store.run_epoch("s", "run").unwrap().unwrap();
    assert_eq!(epoch, snapshot.epoch);
    assert!(store
        .cached_run_snapshot("s", "run", epoch)
        .unwrap()
        .is_none());

    store.store_run_snapshot_cache("s", &snapshot).unwrap();
    let cached = store
        .cached_run_snapshot("s", "run", epoch)
        .unwrap()
        .expect("a stored fold is a hit");
    // Envelope included on purpose: a replay event's `eventId` and `timestamp`
    // are read by the client (`thread-projection/src/replay.ts`), so the cache
    // must keep them exactly as the fold produced them.
    assert_eq!(
        serde_json::to_string(&cached).unwrap(),
        serde_json::to_string(&snapshot).unwrap(),
        "the cached fold must be the same bytes the fold produced"
    );
    assert_eq!(
        serde_json::to_string(&cached.events).unwrap(),
        serde_json::to_string(&folded).unwrap()
    );
    assert_eq!(cached.cursor, last.idx);
}

#[test]
fn a_canonical_run_reports_its_epoch_and_hits_the_cached_fold() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = SqliteStore::open(&path).unwrap();
    // A conversation written by today's agent: canonical entries and a canonical
    // journal, so every event lives in the stream tables and none in
    // `run_events`. Before the fix `run_epoch` asked only the legacy table, got
    // `None`, and `uncaptured_run_snapshot` never reached the cache: every open
    // of this run outside the agent's memory paid the whole fold again.
    store.reserve_segmented("s").unwrap();
    store
        .replace(
            "s",
            vec![json!({"id":"info","type":"session_info","timestamp":"2026-10-26T00:00:00Z","content":{"cwd":".","model":"mock"}})],
        )
        .unwrap();
    let mut writer = crate::session::content::journal::Writer::default();
    for (idx, kind, data) in [
        (0i64, "agent_start", json!({})),
        (1, "agent_end", json!({"state":"completed"})),
    ] {
        writer
            .persist(
                &store,
                "s",
                [&json!({"session_id":"s","run_id":"run","epoch":1,"idx":idx,"session_idx":-1,
                         "run_sequence":0,"event_id":format!("s:run:1:{idx}"),
                         "timestamp":"2026-10-26T00:00:00Z","event_type":kind,"data":data.to_string()})],
            )
            .unwrap();
    }
    let legacy_rows: i64 = store
        .db
        .call(|db| Ok(db.query_row("SELECT count(*) FROM run_events", [], |row| row.get(0))?))
        .unwrap();
    assert_eq!(legacy_rows, 0, "a canonical run writes no legacy events");

    let epoch = store
        .run_epoch("s", "run")
        .unwrap()
        .expect("the canonical journal is this run's epoch");
    assert_eq!(epoch, 1);
    let snapshot = RunJournalSnapshot {
        run_id: "run".into(),
        epoch,
        run_sequence: 0,
        cursor: 1,
        events: vec![SseEvent {
            run_id: "run".into(),
            idx: 1,
            epoch: 1,
            ..SseEvent::new("agent_end", json!({"state":"completed"}))
        }],
    };
    assert!(
        store
            .cached_run_snapshot("s", "run", epoch)
            .unwrap()
            .is_none(),
        "nothing is cached until the first fold is kept"
    );
    store.store_run_snapshot_cache("s", &snapshot).unwrap();
    assert!(
        store
            .cached_run_snapshot("s", "run", epoch)
            .unwrap()
            .is_some(),
        "the epoch the journal reports is the one the cached fold is keyed by"
    );
    // A restart or fork opens another epoch of the same run (a new stream row); a
    // fold taken before it is not this run's projection any more — the same rule
    // the legacy table already had.
    store
        .db
        .call(|db| {
            let key = crate::session::identity::session_key(db, "s")?;
            db.execute(
                "INSERT INTO stream_runs(session_id,run_id,epoch,durable_cursor)
                 VALUES (?1,'run',2,2)",
                params![&key],
            )?;
            Ok(())
        })
        .unwrap();
    let epoch = store.run_epoch("s", "run").unwrap().unwrap();
    assert_eq!(epoch, 2, "the newest epoch wins");
    assert!(store
        .cached_run_snapshot("s", "run", epoch)
        .unwrap()
        .is_none());
}

#[test]
fn a_cache_from_another_epoch_is_a_miss() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = fixture(&path, "completed", 5);
    let snapshot = RunJournalSnapshot {
        run_id: "run".into(),
        epoch: 0,
        run_sequence: 1,
        cursor: 6,
        events: vec![SseEvent {
            run_id: "run".into(),
            idx: 6,
            ..SseEvent::new("agent_end", json!({"state":"completed"}))
        }],
    };
    store.store_run_snapshot_cache("s", &snapshot).unwrap();
    assert!(store.cached_run_snapshot("s", "run", 0).unwrap().is_some());

    // A restart/fork moves the run's epoch; the fold taken before it describes a
    // prefix that is no longer this run's projection.
    store
        .append_events(
            "s",
            vec![serde_json::to_value(SseEvent {
                run_id: "run".into(),
                idx: 7,
                epoch: 1,
                ..SseEvent::new("agent_end", json!({"state":"completed"}))
            })
            .unwrap()],
        )
        .unwrap();
    let epoch = store.run_epoch("s", "run").unwrap().unwrap();
    assert_eq!(epoch, 1);
    assert!(store
        .cached_run_snapshot("s", "run", epoch)
        .unwrap()
        .is_none());
}

#[test]
fn a_cache_written_by_an_older_fold_is_a_miss() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = fixture(&path, "completed", 3);
    let snapshot = RunJournalSnapshot {
        run_id: "run".into(),
        epoch: 0,
        run_sequence: 1,
        cursor: 4,
        events: vec![SseEvent {
            run_id: "run".into(),
            idx: 4,
            ..SseEvent::new("agent_end", json!({"state":"completed"}))
        }],
    };
    store.store_run_snapshot_cache("s", &snapshot).unwrap();
    // The row a previous build would have written after changing the fold.
    store
        .db
        .call(|db| {
            db.execute("UPDATE run_snapshot_cache SET version=?1", params![-1])?;
            Ok(())
        })
        .unwrap();
    assert!(store.cached_run_snapshot("s", "run", 0).unwrap().is_none());
}

#[test]
fn a_corrupt_cached_row_falls_back_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = fixture(&path, "completed", 3);
    store
        .db
        .call(|db| {
            db.execute(
                "INSERT INTO run_snapshot_cache(session_id,run_id,version,epoch,cursor,payload)
                 VALUES ('s','run',?1,0,4,'{\"run_id\":\"run\"}')",
                params![SNAPSHOT_CACHE_VERSION],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(
        store.cached_run_snapshot("s", "run", 0).unwrap().is_none(),
        "an unreadable row must be a miss, never an error"
    );
}

/// Today's agent stores a new conversation's id as a 16-byte BLOB, so the
/// cache row's `session_id` foreign key only matches that stored form. Binding
/// the wire UUID as TEXT failed every write with `FOREIGN KEY constraint
/// failed` and missed every read, leaving the cache empty for real sessions.
#[test]
fn a_binary_uuid_session_stores_and_reads_its_cached_fold() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = SqliteStore::open(&path).unwrap();
    let session = "0f1e2d3c-4b5a-4968-8776-655443322110";
    let stored = crate::session::identity::StoredIdentity::generated(session).unwrap();
    store
        .db
        .call(move |db| {
            db.execute("INSERT INTO sessions(id,revision) VALUES (?1,0)", [&stored])?;
            Ok(())
        })
        .unwrap();
    let storage: String = store
        .db
        .call(|db| Ok(db.query_row("SELECT typeof(id) FROM sessions", [], |row| row.get(0))?))
        .unwrap();
    assert_eq!(storage, "blob", "the fixture must store the id as a BLOB");
    let snapshot = RunJournalSnapshot {
        run_id: "run".into(),
        epoch: 1,
        run_sequence: 0,
        cursor: 1,
        events: vec![SseEvent {
            run_id: "run".into(),
            idx: 1,
            epoch: 1,
            ..SseEvent::new("agent_end", json!({"state":"completed"}))
        }],
    };
    assert!(store
        .cached_run_snapshot(session, "run", 1)
        .unwrap()
        .is_none());
    store.store_run_snapshot_cache(session, &snapshot).unwrap();
    let rows: i64 = store
        .db
        .call(|db| {
            Ok(
                db.query_row("SELECT count(*) FROM run_snapshot_cache", [], |row| {
                    row.get(0)
                })?,
            )
        })
        .unwrap();
    assert_eq!(
        rows, 1,
        "the cache row must satisfy the sessions foreign key"
    );
    let cached = store
        .cached_run_snapshot(session, "run", 1)
        .unwrap()
        .expect("a fold written for a BLOB session is a hit");
    assert_eq!(cached.run_id, "run");
    assert_eq!(cached.epoch, 1);
    assert_eq!(cached.cursor, 1);
}

/// A published fold big enough to encode is written as a body plus a stub, and
/// the encoded row replays exactly like the plain row an older build wrote.
#[test]
fn an_encoded_fold_replays_identically_to_the_plain_row_it_replaces() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = fixture(&path, "completed", 800);
    store.compact_run("s", "run").unwrap();

    let (payload_len, body_len, encoding): (i64, i64, String) = store
        .db
        .call(|db| {
            Ok((
                db.query_row(
                    "SELECT length(CAST(payload AS BLOB)) FROM run_snapshots",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row("SELECT length(body) FROM run_snapshot_bodies", [], |r| {
                    r.get(0)
                })?,
                db.query_row("SELECT encoding FROM run_snapshot_bodies", [], |r| r.get(0))?,
            ))
        })
        .unwrap();
    assert_eq!(encoding, "gzip");
    assert!(
        (payload_len as usize) < SNAPSHOT_BODY_MIN_BYTES,
        "the marker row keeps only a stub, got {payload_len} bytes"
    );
    assert!(body_len > 0);

    let encoded: Vec<serde_json::Value> = store.typed_events("s", "run").unwrap();

    // Rewrite the row the way a build without `run_snapshot_bodies` published it:
    // the same JSON in `payload`, no body. Both representations must agree.
    store
        .db
        .call(|db| {
            let (_cursor, payload) = load_run_snapshot(db, "s", "run")?.expect("a published fold");
            db.execute("UPDATE run_snapshots SET payload=?1", params![payload])?;
            db.execute("DELETE FROM run_snapshot_bodies", [])?;
            Ok(())
        })
        .unwrap();
    let plain: Vec<serde_json::Value> = store.typed_events("s", "run").unwrap();
    assert_eq!(encoded, plain, "the encoding must not change a replay");
    assert!(!encoded.is_empty());
}

/// Deleting the marker row takes the body with it: nothing else can name a fold.
#[test]
fn dropping_a_snapshot_row_drops_its_body() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = fixture(&path, "completed", 800);
    store.compact_run("s", "run").unwrap();
    let bodies = store
        .db
        .call(|db| {
            db.execute("DELETE FROM run_snapshots", [])?;
            Ok(
                db.query_row("SELECT count(*) FROM run_snapshot_bodies", [], |r| {
                    r.get::<_, i64>(0)
                })?,
            )
        })
        .unwrap();
    assert_eq!(bodies, 0, "an orphan body would be unreachable bytes");
}

/// The retrofit an operator runs through the reclaim sweep: an older row is
/// encoded once, and a second pass finds nothing left to do.
#[test]
fn the_sweep_encodes_a_fold_an_older_build_left_as_plain_json() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("agent.db");
    let store = fixture(&path, "completed", 800);
    store.compact_run("s", "run").unwrap();
    store
        .db
        .call(|db| {
            let (_cursor, payload) = load_run_snapshot(db, "s", "run")?.expect("a published fold");
            db.execute("UPDATE run_snapshots SET payload=?1", params![payload])?;
            db.execute("DELETE FROM run_snapshot_bodies", [])?;
            Ok(())
        })
        .unwrap();

    let (pending, pending_bytes) = store
        .db
        .call(|db| crate::session::journal_reclaim::plan_snapshot_bodies(db))
        .unwrap();
    assert_eq!(pending, 1);
    assert!(pending_bytes as usize >= SNAPSHOT_BODY_MIN_BYTES);

    let (runs, before, after) = store
        .db
        .call(|db| crate::session::journal_reclaim::compress_snapshot_bodies(db, 8))
        .unwrap();
    assert_eq!(runs, 1);
    assert!(after < before, "{after} bytes must be fewer than {before}");

    let (pending_after, _) = store
        .db
        .call(|db| crate::session::journal_reclaim::plan_snapshot_bodies(db))
        .unwrap();
    assert_eq!(pending_after, 0, "a second pass has nothing left to encode");
    assert!(
        store
            .typed_events::<serde_json::Value>("s", "run")
            .unwrap()
            .len()
            > 1
    );
}
