use super::*;

fn catalogue() -> Vec<Summary> {
    (0..838)
        .map(|i| Summary {
            id: format!("s-{i:03}"),
            updated_at_ms: i,
            query_count: 1,
            is_streaming: false,
            created_at_ms: 0,
            first_message: None,
            session_name: None,
            parent_session_id: None,
            model: String::new(),
            cwd: String::new(),
        })
        .collect()
}

#[test]
fn catch_up_survives_hot_churn_reordering_deletions_and_interleaved_readers() {
    let inbox = Inbox::default();
    let mut rows = catalogue();
    let mut reviewed = HashSet::new();
    for tick in 0..rows.len().div_ceil(BATCH) {
        // Fresh traffic continuously uses the entire activity budget.
        for row in &mut rows {
            if row.id.as_str() >= "s-770" {
                row.updated_at_ms += 100;
                row.is_streaming = row.query_count.is_multiple_of(2);
                row.query_count += 1;
            }
        }
        rows.reverse();
        let plan = inbox.plan(&rows, true);
        assert!(plan.ids.len() <= 4 * BATCH);
        reviewed.extend(plan.ids);
        inbox.plan(&rows, false);
        if tick == 0 {
            rows.retain(|row| row.id.as_str() > "s-020");
        }
    }
    assert_eq!(reviewed.len(), 838);
}

#[test]
fn changed_even_with_clock_skew_and_known_pending_beat_background_pages() {
    let inbox = Inbox::default();
    let mut rows = catalogue();
    assert!(!inbox.plan(&rows, false).ids.contains("s-700"));
    rows[700].updated_at_ms = -1;
    rows[701].query_count += 1;
    rows[702].is_streaming = true;
    let older = inbox.plan(&rows, true);
    for id in ["s-700", "s-701", "s-702"] {
        assert!(older.ids.contains(id));
    }
    let pending = HashSet::from(["s-700".to_owned(), "s-701".to_owned()]);
    let checked: Vec<_> = pending.iter().cloned().collect();
    inbox.record(&older, &checked, &pending);
    let next = inbox.clone().plan(&rows, false);
    assert_eq!(next.known, pending);
    assert!(Inbox::default().plan(&rows, false).known.is_empty());
    inbox.record(&next, &checked, &HashSet::new());
    // A late positive cannot resurrect the newer negative, nor can a removed
    // session survive a fresh catalogue under its old ID.
    inbox.record(&older, &checked, &pending);
    let third = inbox.plan(&rows, false);
    assert!(third.known.is_empty());
    inbox.record(&third, &checked, &pending);
    rows.remove(700);
    let after_delete = inbox.plan(&rows, true);
    assert!(!after_delete.ids.contains("s-700"));
    assert_eq!(after_delete.known, HashSet::from(["s-701".into()]));
}

#[test]
fn removal_during_projection_discards_the_late_result_but_keeps_surviving_rows() {
    let inbox = Inbox::default();
    let mut rows = catalogue();
    let started = inbox.plan(&rows, true);
    let checked = vec![rows[0].id.clone(), rows[1].id.clone()];
    assert!(checked.iter().all(|id| started.ids.contains(id)));
    let removed = rows.remove(0);
    inbox.plan(&rows, false);
    // A completed monitor RPC arrived after the foreground observed removal.
    inbox.attempted(&started, &checked);
    inbox.record(&started, &checked, &checked.iter().cloned().collect());
    assert!(!inbox.0.lock().unwrap().rows.contains_key(&removed.id));
    // Reappearing under the same ID must not inherit pending priority.
    rows.push(removed);
    let next = inbox.plan(&rows, true);
    assert!(next.ids.contains(&checked[0]));
    assert_eq!(next.known, HashSet::from([checked[1].clone()]));
}

#[test]
fn saturated_pass_rotates_started_rows_without_retiring_unchecked_hints() {
    let inbox = Inbox::default();
    let rows = || {
        let mut rows = catalogue();
        rows.truncate(24);
        for row in &mut rows[16..] {
            row.is_streaming = true;
        }
        rows
    };
    let pending: Vec<_> = rows().into_iter().take(8).map(|row| row.id).collect();
    let expected: HashSet<_> = pending.iter().cloned().collect();
    inbox.record(&inbox.plan(&rows(), true), &pending, &expected);
    let mut visited = HashSet::new();
    // Budget exhaustion allows just one actual start from each lane per wake.
    // Foreground attempts on the same rows must not consume monitor turns.
    for _ in 0..8 {
        let monitor = inbox.plan(&rows(), true);
        assert_eq!(monitor.known, expected);
        let order = inbox.execution(&monitor, rows());
        let started: Vec<_> = order.into_iter().take(3).map(|(_, row)| row.id).collect();
        assert!(expected.contains(&started[0]));
        assert!(!expected.contains(&started[1]));
        assert!(started[2].as_str() >= "s-016");
        inbox.attempted(&monitor, &started);
        visited.extend(started);
        let phone = inbox.plan(&rows(), false);
        inbox.attempted(&phone, &pending);
    }
    assert_eq!(visited.len(), 24);
}

#[test]
fn more_pending_than_one_wire_batch_rotate_for_both_readers() {
    let rows = catalogue();
    let inbox = Inbox::default();
    let pending: Vec<_> = rows[400..500].iter().map(|r| r.id.clone()).collect();
    let expected: HashSet<_> = pending.iter().cloned().collect();
    inbox.record(&inbox.plan(&rows, false), &pending, &expected);
    let mut reviewed = HashSet::new();
    let mut visible = HashSet::new();
    for _ in 0..pending.len().div_ceil(BATCH) {
        reviewed.extend(inbox.plan(&rows, true).known);
        visible.extend(inbox.plan(&rows, false).known);
    }
    assert_eq!(reviewed, expected);
    assert_eq!(visible, expected);
}
