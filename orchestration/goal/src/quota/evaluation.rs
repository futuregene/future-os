//! Offline, descriptive comparisons. No agent connection or new execution.
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, ErrorKind};

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

use super::decision_summary::latest_decision_summary;
use super::slot_accounting::{slot_spend, QUOTA_ALLOWED_SLOTS};
use crate::state::{FailureKind, RunRecord};
use crate::store::{Event, Store};

/// Pass one goal for a standalone report or the reference goal first followed
/// by one or more comparison goals. Never silently choose a reference.
pub fn build_evaluation_report(store: &Store, goal_ids: &[&str]) -> Result<Value> {
    ensure!(!goal_ids.is_empty(), "at least one goal required");
    let mut seen = HashSet::new();
    let mut goals = Vec::new();
    for &id in goal_ids {
        ensure!(seen.insert(id), "duplicate goal: {id}");
        goals.push(evaluate(store, id).with_context(|| format!("evaluate goal {id}"))?);
    }
    let baseline = &goals[0];
    let comparisons: Vec<_> = goals
        .iter()
        .skip(1)
        .map(|row| {
            let mut delta = serde_json::Map::new();
            for key in [
                "elapsed_seconds",
                "runs",
                "failure_rate",
                "retry_rate",
                "duplicate_turn_rate",
                "rework_rate",
                "tokens",
                "cost_cny",
                "spent_slots",
            ] {
                let difference = row[key]
                    .as_f64()
                    .zip(baseline[key].as_f64())
                    .map(|(a, b)| a - b);
                delta.insert(key.into(), json!(difference));
            }
            json!({"goal_id": row["goal_id"], "minus_reference":delta})
        })
        .collect();
    Ok(json!({
        "schema_version":"goal_evaluation_v1", "goals":goals,
        "reference_goal_id": (goal_ids.len()>1).then_some(goal_ids[0]), "comparisons":comparisons,
        "interpretation":"Observational differences only, not causal savings. Workload, concurrency, model and completion may differ. Elapsed includes idle time from goal start to last recorded run or delivery, not active compute.",
        "definitions":"Runs exclude repeated nonempty run IDs. Duplicate turns count repeated positive goal turn numbers (possible parallel or legacy collisions); retries infer the next attempt after a failure on the same todo. Rates use runs except rework / resolved delivery events. Zero usage deltas may be missing; totals and differences require full coverage. CNY is recorded session cost, not independently verified billing."
    }))
}

fn rate(n: usize, d: usize) -> Option<f64> {
    (d != 0).then(|| n as f64 / d as f64)
}

// Older exporters can omit usage. Preserve the run but mark incomplete
// counters as unavailable, just like the executor's zero-delta fallback.
fn parse_run(line: &str) -> serde_json::Result<RunRecord> {
    serde_json::from_str(line).or_else(|_| {
        let mut row: Value = serde_json::from_str(line)?;
        if let Some(fields) = row.as_object_mut() {
            if fields.get("cost_delta").is_none_or(Value::is_null) {
                fields.insert("cost_delta".into(), json!(0.0));
            }
            if ["tokens_in_delta", "tokens_out_delta"]
                .iter()
                .any(|k| fields.get(*k).is_none_or(Value::is_null))
            {
                fields.insert("tokens_in_delta".into(), json!(0));
                fields.insert("tokens_out_delta".into(), json!(0));
            }
        }
        serde_json::from_value(row)
    })
}

fn evaluate(store: &Store, id: &str) -> Result<Value> {
    let entry = store
        .registry()
        .iter()
        .find(|g| g.goal_id == id)
        .context("unregistered goal")?;
    let events = store.events(id)?;
    let mut start = entry.created_at;
    let mut end = 0;
    let (mut delivered, mut verified, mut failed, mut rework) = (0usize, 0usize, 0usize, 0usize);
    let mut event_runs = Vec::new();
    for stored in &events {
        match &stored.event {
            Event::GoalStarted { ts, .. } if *ts > 0 => start = *ts,
            Event::RunRecorded { record, .. } => event_runs.push(record),
            Event::DeliveryOutcomeRecorded { outcome, ts, .. } => {
                end = end.max(*ts);
                match outcome.as_str() {
                    "delivered" => delivered += 1,
                    "verified" => verified += 1,
                    "failed" => failed += 1,
                    "rework" => rework += 1,
                    _ => (),
                }
            }
            _ => (),
        }
    }
    // Store::replay skips unreadable rows. For comparisons surface corruption
    // instead of reporting a cheaper goal. Never add both ledger copies.
    let mut history = Vec::new();
    match std::fs::File::open(store.goal_dir(id).join("runs.jsonl")) {
        Ok(file) => {
            for (i, line) in BufReader::new(file).lines().enumerate() {
                let line = line?;
                if !line.trim().is_empty() {
                    history.push(
                        parse_run(&line).with_context(|| format!("runs.jsonl line {}", i + 1))?,
                    );
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let fallback = history.is_empty() && !event_runs.is_empty();
    let records = if fallback {
        event_runs
    } else {
        history.iter().collect()
    };
    let mut ids = HashSet::new();
    let mut turns = HashSet::new();
    let mut last_failed = HashMap::new();
    let (mut runs, mut duplicate_rows, mut duplicate_turns, mut retries) =
        (0usize, 0usize, 0usize, 0usize);
    let (mut infra, mut verify, mut hard) = (0usize, 0usize, 0usize);
    let (mut token_rows, mut cost_rows, mut input, mut output, mut cost) =
        (0usize, 0usize, 0u64, 0u64, 0.0);
    let mut spent = 0;
    for r in records {
        if !r.run_id.trim().is_empty() && !ids.insert(&r.run_id) {
            duplicate_rows += 1;
            continue;
        }
        runs += 1;
        end = end.max(r.recorded_at);
        spent += slot_spend(r);
        if r.turn > 0 && !turns.insert(r.turn) {
            duplicate_turns += 1;
        }
        let kind = r
            .failure_kind
            .unwrap_or_else(|| crate::executor::classify_failure(r));
        match kind {
            FailureKind::None => (),
            FailureKind::InfraRecoverable => infra += 1,
            FailureKind::ScienceVerifyFailed => verify += 1,
            FailureKind::HardError => hard += 1,
        }
        if !r.todo_id.trim().is_empty()
            && last_failed.insert(&r.todo_id, kind != FailureKind::None) == Some(true)
        {
            retries += 1;
        }
        if r.tokens_in_delta > 0 || r.tokens_out_delta > 0 {
            token_rows += 1;
            input = input
                .checked_add(r.tokens_in_delta)
                .context("input token overflow")?;
            output = output
                .checked_add(r.tokens_out_delta)
                .context("output token overflow")?;
        }
        if r.cost_delta > 0.0 && r.cost_delta.is_finite() {
            cost_rows += 1;
            cost += r.cost_delta;
        }
    }
    ensure!(cost.is_finite(), "cost overflow");
    let tokens = input.checked_add(output).context("total token overflow")?;
    let decision = latest_decision_summary(&events);
    let failures = infra + verify + hard;
    Ok(json!({
        "goal_id":id,"run_source":if fallback {"run_recorded_events"} else {"runs.jsonl"},
        "skipped_unknown_events":store.ledger_read_diagnostics(id).and_then(|v|v["skipped_unknown_kinds"].as_u64()).unwrap_or(0),
        "elapsed_seconds":if start>0 {end.checked_sub(start)} else {None},
        "runs":runs,"duplicate_run_rows":duplicate_rows,"duplicate_turns":duplicate_turns,"duplicate_turn_rate":rate(duplicate_turns,runs),
        "failures":failures,"failure_rate":rate(failures,runs),
        "failure_kinds":{"infra_recoverable":infra,"science_verify_failed":verify,"hard_error":hard},
        "retries":retries,"retry_rate":rate(retries,runs),
        "delivery":{"delivered":delivered,"verified":verified,"failed":failed,"rework":rework},"rework_rate":rate(rework,verified+failed+rework),
        "tokens":(runs>0 && token_rows==runs).then_some(tokens),"cost_cny":(runs>0 && cost_rows==runs).then_some(cost),
        "observed":{"input_tokens":(token_rows>0).then_some(input),"output_tokens":(token_rows>0).then_some(output),"cost_cny":(cost_rows>0).then_some(cost),"missing_token_runs":runs-token_rows,"missing_cost_runs":runs-cost_rows},
        "spent_slots":spent,"default_allowed_slots":QUOTA_ALLOWED_SLOTS,
        "last_decision_budget":decision.map(|d|json!({"turn":d.turn,"allowed_slots":d.allowed_slots,"spent_slots":d.spent_slots}))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Goal;

    fn fixture() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path().to_str().unwrap()).unwrap();
        for id in ["a", "b"] {
            store.register(&Goal::new(id, "objective", ".")).unwrap();
            store
                .append(Event::GoalStarted {
                    goal_id: id.into(),
                    ts: 100,
                })
                .unwrap();
        }
        (dir, store)
    }

    fn record(id: &str) -> RunRecord {
        serde_json::from_value(json!({"turn":1,"todo_id":"T","run_id":id,"terminal_state":"completed","tokens_in_delta":12,"tokens_out_delta":3,"cost_delta":0.25,"tools":[],"evidence":"private","recorded_at":120})).unwrap()
    }

    #[test]
    fn history_not_latest_outcome_and_no_double_billing() {
        let (_dir, mut store) = fixture();
        let packet = crate::decision::decide_for(
            &Goal::new("a", "objective", "."),
            std::time::SystemTime::now(),
            None,
        );
        let mut summary =
            crate::quota::decision_summary::DecisionSummary::from_packet(&packet, None, 1);
        summary.allowed_slots = 7;
        store
            .append(Event::DecisionSummaryRecorded {
                goal_id: "a".into(),
                summary,
                ts: 110,
            })
            .unwrap();
        let mut r = record("1");
        r.terminal_state = "incomplete".into();
        store.append_run("a", &r).unwrap();
        store.append_run("a", &r).unwrap();
        store
            .append(Event::RunRecorded {
                goal_id: "a".into(),
                record: r,
                ts: 120,
            })
            .unwrap();
        store.append_run("a", &record("2")).unwrap();
        for (i, outcome) in ["delivered", "rework", "delivered", "verified"]
            .into_iter()
            .enumerate()
        {
            store
                .append(Event::DeliveryOutcomeRecorded {
                    goal_id: "a".into(),
                    todo_id: "T".into(),
                    outcome: outcome.into(),
                    note: None,
                    delivered_turn: 1,
                    seq: i as u32 + 1,
                    ts: 130 + i as u64,
                })
                .unwrap();
        }
        let result = build_evaluation_report(&store, &["a"]).unwrap();
        let row = &result["goals"][0];
        assert_eq!(row["elapsed_seconds"], 33);
        assert_eq!(row["failure_kinds"]["infra_recoverable"], 1);
        assert_eq!(row["retries"], 1);
        assert_eq!(row["duplicate_turns"], 1);
        assert_eq!(row["duplicate_run_rows"], 1);
        assert_eq!(row["spent_slots"], 1);
        assert_eq!(row["last_decision_budget"]["allowed_slots"], 7);
        assert_eq!(row["rework_rate"], 0.5);
        assert_eq!(row["tokens"], 30);
        assert_eq!(row["cost_cny"], 0.5);
        assert_eq!(result["comparisons"], json!([]));
        assert!(!result.to_string().contains("private"));
    }

    #[test]
    fn partial_usage_is_not_a_saving() {
        let (_dir, mut store) = fixture();
        store
            .append(Event::RunRecorded {
                goal_id: "a".into(),
                record: record("1"),
                ts: 120,
            })
            .unwrap();
        let mut old = serde_json::to_value(record("2")).unwrap();
        old.as_object_mut().unwrap().remove("cost_delta");
        old["tokens_in_delta"] = json!(0);
        old["tokens_out_delta"] = json!(0);
        std::fs::write(store.goal_dir("b").join("runs.jsonl"), format!("{old}\n")).unwrap();
        let mut r = record("3");
        r.failure_kind = Some(FailureKind::ScienceVerifyFailed);
        store.append_run("b", &r).unwrap();
        let report = build_evaluation_report(&store, &["a", "b"]).unwrap();
        let row = &report["goals"][1];
        assert_eq!(row["observed"]["missing_cost_runs"], 1);
        assert_eq!(row["observed"]["cost_cny"], 0.25);
        assert!(row["tokens"].is_null() && row["cost_cny"].is_null());
        let delta = &report["comparisons"][0]["minus_reference"];
        assert_eq!(delta["runs"], 1.0);
        assert_eq!(delta["failure_rate"], 0.5);
        assert!(delta["cost_cny"].is_null());
    }

    #[test]
    fn empty_goal_has_no_rates_and_corruption_is_not_silent() {
        let (_dir, store) = fixture();
        let report = build_evaluation_report(&store, &["a"]).unwrap();
        let row = &report["goals"][0];
        assert!(row["elapsed_seconds"].is_null() && row["failure_rate"].is_null());
        assert!(build_evaluation_report(&store, &[]).is_err());
        assert!(build_evaluation_report(&store, &["a", "a"]).is_err());
        assert!(build_evaluation_report(&store, &["unknown"]).is_err());
        std::fs::write(store.goal_dir("a").join("runs.jsonl"), "{broken").unwrap();
        assert!(build_evaluation_report(&store, &["a"]).is_err());
    }
}
