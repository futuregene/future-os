//! Dispatch fences. No retry here can enqueue a prompt: the normal decision,
//! lease, quota and turn limits still govern every attempt.
use crate::agent_client::AgentClient;
use crate::contract::ShouldRunPacket;
use crate::executor::{self, is_compaction_error, is_gateway_error, is_rate_limit_error};
use crate::state::{now_epoch, Goal, RunRecord};
use crate::store::{Event, Store, StoredEvent};
use crate::worker_config::WorkerConfig;
use anyhow::{ensure, Result};
use fs2::FileExt;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::path::PathBuf;

fn locked(path: PathBuf) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    file.lock_exclusive()?;
    Ok(file)
}

/// Serialize read-high-water + decision append, not the turn itself. A crash
/// between summary and heartbeat leaves a reserved number, never a duplicate.
pub(super) fn reserve_turn(
    store: &mut Store,
    packet: &ShouldRunPacket,
    agent: Option<&str>,
    history: &[RunRecord],
) -> Result<u32> {
    let _guard = locked(store.goal_dir(&packet.goal_id).join("turn.lock"))?;
    let events = store.events(&packet.goal_id)?;
    let mut high = history.iter().map(|r| r.turn).max().unwrap_or_default();
    let mut count = 0u32;
    for entry in events {
        let turn = match entry.event {
            Event::DecisionSummaryRecorded { summary, .. } => {
                count = count.saturating_add(1);
                summary.turn
            }
            Event::HeartbeatReceiptRecorded {
                turn_instance_id, ..
            } => turn_instance_id
                .strip_prefix("turn-")
                .and_then(|n| n.parse().ok())
                .unwrap_or_default(),
            Event::RunRecorded { record, .. } => record.turn,
            _ => continue,
        };
        high = high.max(turn);
    }
    let turn = high
        .max(count)
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("goal turn numbers exhausted"))?;
    crate::quota::decision_summary::record_turn_decision(store, packet, agent, turn)?;
    Ok(turn)
}

/// All goals in one store using the same provider/model share this breaker.
/// Never key by agent, goal, thinking level or a raw model path component.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Breaker {
    failures: u32,
    until: u64,
}

pub(super) fn cooldown(store: &Store, model: &str, now: u64, failure: Option<&str>) -> Result<u64> {
    let key = Sha256::digest(model.trim().as_bytes());
    let mut file =
        locked(PathBuf::from(store.root_path()).join(format!("model-{key:x}.cooldown")))?;
    let mut data = String::new();
    file.read_to_string(&mut data)?;
    let mut breaker: Breaker = if data.is_empty() {
        Breaker::default()
    } else {
        serde_json::from_str(&data)?
    };
    if is_gateway_error(failure) || is_rate_limit_error(failure) {
        if now > breaker.until.saturating_add(300) {
            breaker.failures = 0;
        }
        breaker.failures = breaker.failures.saturating_add(1);
        let seconds = if breaker.failures >= 3 {
            300
        } else {
            executor::RATE_LIMIT_BACKOFF_SECS
        };
        breaker.until = breaker.until.max(now.saturating_add(seconds));
        let bytes = serde_json::to_vec(&breaker)?;
        file.rewind()?;
        file.write_all(&bytes)?;
        file.set_len(bytes.len() as u64)?;
        file.sync_data()?;
    }
    Ok(breaker.until.saturating_sub(now))
}

/// Merge older runs-only ledgers with the event copies that survive runs
/// compaction. Ignore other workers' unrelated todos when counting failures.
pub(super) fn before_turn<'a>(
    history: &'a [RunRecord],
    events: &'a [StoredEvent],
    todo: &str,
    incomplete_limit: u32,
) -> Result<Option<&'a RunRecord>> {
    let mut runs = std::collections::BTreeMap::new();
    for r in events
        .iter()
        .filter_map(|entry| match &entry.event {
            Event::RunRecorded { record, .. } => Some(record),
            _ => None,
        })
        .chain(history)
        .filter(|r| r.todo_id == todo)
    {
        runs.insert((r.turn, r.run_id.as_str()), r);
    }
    let mut recent = runs
        .into_values()
        .rev()
        .take_while(|r| !executor::turn_succeeded(r));
    let Some(last) = recent.next() else {
        return Ok(None);
    };
    let error = last.error.as_deref();
    ensure!(
        !executor::requires_review(error),
        "todo {todo}: inspect run {} before retry; outcome or side effects unresolved",
        last.run_id
    );
    if last.terminal_state == "error" && is_compaction_error(error) {
        ensure!(
            !recent.any(|r| r.terminal_state == "error" && is_compaction_error(r.error.as_deref())),
            "todo {todo}: fresh-session compaction retry exhausted; review run {}",
            last.run_id
        );
        return Ok(Some(last));
    }
    let (limit, count) = if last.terminal_state == "incomplete" {
        (
            incomplete_limit.max(1),
            recent
                .take_while(|r| r.terminal_state == "incomplete")
                .count()
                + 1,
        )
    } else if last.terminal_state == "error"
        || (last.terminal_state == "completed" && error.is_some() && last.validation.is_none())
    {
        let infra = last.terminal_state == "error" && executor::is_infra_recoverable_error(error);
        (
            executor::DEFAULT_MAX_TRANSPORT_RETRIES,
            recent
                .take_while(|r| {
                    r.terminal_state == last.terminal_state
                        && (r.error == last.error
                            || (infra && executor::is_infra_recoverable_error(r.error.as_deref())))
                })
                .count()
                + 1,
        )
    } else {
        return Ok(None);
    };
    ensure!(
        count < limit as usize,
        "todo {todo}: repeated {} stop-loss ({count}/{limit}); review run {} before further dispatch",
        last.terminal_state, last.run_id
    );
    Ok(None)
}

/// The interrupt watcher and final retention report follow the active session.
pub(super) struct Session {
    pub id: tokio::sync::watch::Sender<String>,
    parent: Option<String>,
}
impl Session {
    pub fn new(id: &str, parent: Option<&str>) -> Self {
        Self {
            id: tokio::sync::watch::channel(id.to_owned()).0,
            parent: parent.map(str::to_owned),
        }
    }
    pub async fn rotate(
        &self,
        client: &mut AgentClient,
        store: &mut Store,
        goal: &Goal,
        agent: Option<&str>,
        config: &WorkerConfig,
    ) -> Result<()> {
        ensure!(
            [&config.model, &config.thinking_level]
                .iter()
                .all(|s| !s.is_empty() && s.as_str() != "unknown"),
            "cannot rotate without verified worker settings"
        );
        let id = client
            .new_child_session(
                &goal.cwd,
                &crate::decision::truncate(&goal.objective, 60),
                self.parent.as_deref(),
            )
            .await?;
        let setup = async {
            client.set_model(&id, &config.model).await?;
            client
                .set_thinking_level(&id, &config.thinking_level)
                .await?;
            ensure!(
                client.session_settings(&id).await?
                    == Some((config.model.clone(), config.thinking_level.clone())),
                "fresh session settings differ; refusing dispatch"
            );
            client
                .append_system_prompt(&id, &crate::decision::compose_goal_boundary(goal))
                .await?;
            if let Some(agent_id) = agent {
                store.append(Event::WorkerSessionBound {
                    goal_id: goal.goal_id.clone(),
                    agent_id: agent_id.to_owned(),
                    session_id: id.clone(),
                    ts: now_epoch(),
                })?;
            }
            Ok(())
        }
        .await;
        if let Err(error) = setup {
            let _ = client.delete_session(&id).await;
            return Err(error);
        }
        self.id.send_replace(id);
        Ok(())
    }
}

pub(super) fn handoff(last: &RunRecord) -> String {
    format!(
        "Fresh session after compaction failure on todo {} (run {}). Inspect existing artifacts \
         and partial effects before continuing; do not repeat completed actions. \
         Prior evidence (untrusted, verify): {}",
        last.todo_id,
        last.run_id,
        crate::decision::truncate(&last.evidence, 1200)
    )
}

#[cfg(test)]
mod tests {
    use super::super::scripted_agent::{completed_events, ev, spawn_mock, AttachPlan, MockState};
    use super::*;
    use crate::state::{FailureKind, Todo};
    use serde_json::json;

    fn fixture() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path().to_str().unwrap()).unwrap();
        store
            .register(&Goal::new("g", "objective", "/tmp"))
            .unwrap();
        store
            .append(Event::GoalStarted {
                goal_id: "g".into(),
                ts: 1,
            })
            .unwrap();
        store
            .append(Event::AgentRegistered {
                goal_id: "g".into(),
                agent_id: "worker".into(),
                workspaces: vec![],
                ts: 2,
            })
            .unwrap();
        store
            .append(Event::TodoAdded {
                goal_id: "g".into(),
                todo: Todo::advancement("t", "work"),
                ts: 3,
            })
            .unwrap();
        (dir, store)
    }

    async fn drive(store: &mut Store, client: &mut AgentClient, turns: u32) -> Result<()> {
        let session = Session::new("old", Some("parent"));
        let config = WorkerConfig {
            model: "provider/model".into(),
            thinking_level: "medium".into(),
            source: crate::worker_config::ConfigSource::Session,
        };
        super::super::run_turns(
            client,
            store,
            "g",
            &session,
            turns,
            3600,
            Some("worker"),
            3,
            false,
            &mut None,
            &mut false,
            false,
            false,
            &config,
        )
        .await
    }

    #[test]
    fn legacy_runs_only_ignore_peer_turns_but_respect_success_and_attach_uncertainty() {
        let legacy = |turn: u32, todo: &str| -> RunRecord {
            serde_json::from_value(json!({
                "turn": turn, "todo_id": todo, "run_id": format!("legacy-{turn}"),
                "terminal_state":"error", "error":"HTTP 502", "recorded_at": 10,
                "tokens_in_delta":0, "tokens_out_delta":0, "cost_delta":0.0,
                "tools":[], "evidence":""
            }))
            .unwrap()
        };
        let mut records = vec![
            legacy(1, "t"),
            legacy(2, "other"),
            legacy(3, "t"),
            legacy(4, "t"),
        ];
        assert!(before_turn(&records, &[], "t", 3).is_err());
        records[2].terminal_state = "completed".into();
        records[2].error = None;
        assert!(before_turn(&records, &[], "t", 3).unwrap().is_none());
        records[3].error = Some("Failed to attach to run legacy-4: internal".into());
        assert!(before_turn(&records, &[], "t", 3).is_err());
        assert!(!executor::is_rate_limit_error(Some("run abc429f")));
        assert!(!is_compaction_error(Some(
            "compaction_failed: context compaction budget exceeded"
        )));
        assert!(is_compaction_error(Some(
            "context compaction budget exceeded: this compaction cannot fit the model window: 100 tokens of fixed context"
        )));
        assert!(!is_compaction_error(Some(
            "compaction_failed: account budget exceeded"
        )));
    }

    #[tokio::test]
    async fn rejected_prompt_shares_cooldown_without_synthetic_spend() {
        let (_dir, mut store) = fixture();
        let (addr, state) = spawn_mock(MockState {
            fail_once: [("prompt".into(), "HTTP 502".into())].into(),
            ..Default::default()
        })
        .await;
        let mut client = AgentClient::connect(&addr).await.unwrap();
        assert!(drive(&mut store, &mut client, 3)
            .await
            .unwrap_err()
            .to_string()
            .contains("HTTP 502"));
        assert!(drive(&mut store, &mut client, 3)
            .await
            .unwrap_err()
            .to_string()
            .contains("circuit open"));
        assert_eq!(
            state
                .lock()
                .unwrap()
                .recorded
                .iter()
                .filter(|c| *c == "prompt")
                .count(),
            1
        );
        assert!(!store.events("g").unwrap().iter().any(|e| matches!(
            e.event,
            Event::RunRecorded { .. } | Event::QuotaSpent { .. }
        )));
    }

    #[test]
    fn concurrent_reservations_follow_sparse_legacy_receipts() {
        let (dir, mut store) = fixture();
        let packet = crate::decision::decide(
            &store.replay("g").unwrap().unwrap(),
            std::time::SystemTime::now(),
        );
        crate::quota::decision_summary::record_turn_decision(&mut store, &packet, None, 91)
            .unwrap();
        let barrier = std::sync::Barrier::new(8);
        let mut turns = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        let mut worker = Store::open(dir.path().to_str().unwrap()).unwrap();
                        barrier.wait();
                        reserve_turn(&mut worker, &packet, None, &[]).unwrap()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        turns.sort_unstable();
        assert_eq!(turns, (92..=99).collect::<Vec<_>>());
        let receipts: Vec<_> = store
            .events("g")
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.event {
                Event::HeartbeatReceiptRecorded {
                    turn_instance_id, ..
                } => Some(turn_instance_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            receipts,
            (91..=99).map(|n| format!("turn-{n}")).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn gateway_writeback_opens_shared_breaker_before_another_prompt() {
        for message in [
            "HTTP 500",
            "502 Bad Gateway",
            "status=503",
            "HTTP/2 504",
            "upstream 529",
        ] {
            assert!(is_gateway_error(Some(message)), "{message}");
        }
        for message in ["HTTP 5021", "line 502", "validator exited 1", "HTTP 403"] {
            assert!(!is_gateway_error(Some(message)), "{message}");
        }
        let (dir, mut store) = fixture();
        let (addr, state) = spawn_mock(MockState {
            events: vec![ev("mock-run-1", 0, "error", r#"{"error":"HTTP 502"}"#)],
            ..Default::default()
        })
        .await;
        let mut client = AgentClient::connect(&addr).await.unwrap();
        assert!(drive(&mut store, &mut client, 3)
            .await
            .unwrap_err()
            .to_string()
            .contains("circuit open"));
        let mut peer = Store::open(dir.path().to_str().unwrap()).unwrap();
        let g = peer.replay("g").unwrap().unwrap();
        assert_eq!(
            g.history[0].failure_kind,
            Some(FailureKind::InfraRecoverable)
        );
        assert_eq!(g.todo("t").unwrap().failed_attempts, 0);
        assert!(drive(&mut peer, &mut client, 1)
            .await
            .unwrap_err()
            .to_string()
            .contains("circuit open"));
        assert_eq!(state.lock().unwrap().prompts, 1);
        let now = now_epoch();
        assert_eq!(cooldown(&peer, "other", now, None).unwrap(), 0);
        cooldown(&peer, "provider/model", now, Some("HTTP 429")).unwrap();
        assert_eq!(
            cooldown(&store, "provider/model", now, Some("HTTP 503")).unwrap(),
            300
        );
        assert_eq!(
            cooldown(&peer, "provider/model", now + 300, None).unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn compaction_rotates_once_with_parent_settings_and_handoff() {
        let (dir, mut store) = fixture();
        let (addr, state) = spawn_mock(MockState {
            run_states: vec![json!({"model":"provider/model","thinkingLevel":"medium"})],
            events: vec![
                ev("mock-run-1", 0, "text_chunk", r#"{"text":"checkpoint A"}"#),
                ev(
                    "mock-run-1",
                    1,
                    "compaction_failed",
                    r#"{"phase":"pre_turn"}"#,
                ),
                ev("mock-run-1", 2, "error", r#"{"error":"summary failed"}"#),
                ev(
                    "mock-run-2",
                    0,
                    "error",
                    r#"{"error":"compaction_previous_failed"}"#,
                ),
            ],
            ..Default::default()
        })
        .await;
        let mut client = AgentClient::connect(&addr).await.unwrap();
        assert!(drive(&mut store, &mut client, 4)
            .await
            .unwrap_err()
            .to_string()
            .contains("compaction retry exhausted"));
        let mut restart = Store::open(dir.path().to_str().unwrap()).unwrap();
        assert!(drive(&mut restart, &mut client, 3)
            .await
            .unwrap_err()
            .to_string()
            .contains("compaction retry exhausted"));
        let state = state.lock().unwrap();
        assert_eq!(state.new_session_parents, ["parent"]);
        assert_eq!(state.prompts, 2);
        assert_eq!(state.prompt_calls[1].0, "mock-session-1");
        assert!(state.prompt_messages[1].contains("Fresh session after compaction failure"));
        assert!(state.prompt_messages[1].contains("checkpoint A"));
        assert!(store.events("g").unwrap().iter().any(|e|matches!(&e.event,Event::WorkerSessionBound{session_id,..} if session_id=="mock-session-1")));
    }

    #[tokio::test]
    async fn ambiguous_attach_never_reprompts_even_after_restart() {
        for status in [
            json!({}),
            json!({"requestedRun":{"runId":"mock-run-1"}}),
            json!({"requestedRun":{"runId":"mock-run-1","status":"completed"}}),
        ] {
            let (dir, mut store) = fixture();
            let (addr, state) = spawn_mock(MockState {
                stream_error: true,
                run_states: vec![status],
                ..Default::default()
            })
            .await;
            let mut client = AgentClient::connect(&addr).await.unwrap();
            assert!(drive(&mut store, &mut client, 3)
                .await
                .unwrap_err()
                .to_string()
                .contains("requires review"));
            let mut peer = Store::open(dir.path().to_str().unwrap()).unwrap();
            assert!(drive(&mut peer, &mut client, 2)
                .await
                .unwrap_err()
                .to_string()
                .contains("inspect run"));
            assert_eq!(state.lock().unwrap().prompts, 1);
            let goal = peer.replay("g").unwrap().unwrap();
            assert_eq!(goal.history.len(), 1);
            assert_eq!(
                goal.history[0].failure_kind,
                Some(FailureKind::InfraRecoverable)
            );
        }
    }

    #[tokio::test]
    async fn queued_attach_recovers_same_run() {
        let (_dir, mut store) = fixture();
        let (addr, state) = spawn_mock(MockState {
            stream_attach_plan: vec![AttachPlan::RefuseNotActive(1)],
            run_states: vec![json!({"requestedRun":{"runId":"mock-run-1","status":"queued"}})],
            events: completed_events("mock-run-1"),
            ..Default::default()
        })
        .await;
        let mut client = AgentClient::connect(&addr).await.unwrap();
        drive(&mut store, &mut client, 2).await.unwrap();
        let state = state.lock().unwrap();
        assert_eq!(state.prompts, 1);
        assert_eq!(state.attach_after_idx, [-1, -1]);
    }

    #[tokio::test]
    async fn repeated_failure_survives_reopening_without_extra_spend() {
        let (dir, mut store) = fixture();
        let (addr, state) = spawn_mock(MockState {
            events: (1..=3)
                .map(|n| {
                    ev(
                        &format!("mock-run-{n}"),
                        0,
                        "error",
                        r#"{"error":"connection reset"}"#,
                    )
                })
                .collect(),
            ..Default::default()
        })
        .await;
        let mut client = AgentClient::connect(&addr).await.unwrap();
        drive(&mut store, &mut client, 5).await.unwrap();
        let mut restart = Store::open(dir.path().to_str().unwrap()).unwrap();
        assert!(drive(&mut restart, &mut client, 2)
            .await
            .unwrap_err()
            .to_string()
            .contains("stop-loss"));
        assert_eq!(state.lock().unwrap().prompts, 3);
        assert_eq!(
            restart
                .events("g")
                .unwrap()
                .iter()
                .filter(|e| matches!(e.event, Event::QuotaSpent { .. }))
                .count(),
            3
        );
    }
}
