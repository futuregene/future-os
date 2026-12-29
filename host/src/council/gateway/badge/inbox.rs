//! Per-login scheduling hints, never session contents, answer tokens or access
//! decisions. Only a fresh presence + projection can put a row in the inbox.
use super::super::{catalog::BATCH, Summary};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(in crate::council) struct Inbox(Arc<Mutex<Schedule>>);

#[derive(Default)]
struct Schedule {
    rows: HashMap<String, Activity>,
    foreground: Cursor,
    monitor: Cursor,
    pass: u64,
}

struct Activity {
    stamp: (i64, usize, bool),
    pending: bool,
    checked: u64,
    attempted: [u64; 2],
}

#[derive(Default)]
struct Cursor {
    history: String,
    pending: String,
}

pub(in crate::council::gateway) struct Plan {
    pub(in crate::council::gateway) ids: HashSet<String>,
    pub(super) known: HashSet<String>,
    monitor: bool,
    pass: u64,
}

pub(in crate::council::gateway) fn pending(row: &Value) -> bool {
    row["status"] == "approval" || (row["status"] == "waiting" && row["question"].is_object())
}

// Keyset, not offset: membership reorderings, activity and deletions ahead of
// the cursor must not strand an old session. Reserve a separate turn for known
// pending rows even if a busy machine produces a full page of changes per tick.
fn rotate(rows: &[&Summary], after: &mut String, ids: &mut HashSet<String>) {
    let start = rows.partition_point(|row| row.id.as_str() <= after.as_str());
    for row in rows[start..].iter().chain(&rows[..start]).take(BATCH) {
        ids.insert(row.id.clone());
        after.clone_from(&row.id);
    }
}

impl Inbox {
    pub(in crate::council::gateway) fn plan(&self, rows: &[Summary], monitor: bool) -> Plan {
        let mut by_id: Vec<_> = rows.iter().collect();
        by_id.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        let mut recent = by_id.clone();
        recent.sort_by_key(|row| std::cmp::Reverse(row.updated_at_ms));
        let mut ids = HashSet::new();
        // Activity and streaming are independent: a native approval can be on
        // a streaming run, while a completed choice is necessarily idle.
        for streaming in [false, true] {
            ids.extend(
                recent
                    .iter()
                    .filter(|row| row.is_streaming == streaming)
                    .take(BATCH / 2)
                    .map(|row| row.id.clone()),
            );
        }
        let mut schedule = self.0.lock().unwrap_or_else(|e| e.into_inner());
        schedule.pass += 1;
        let pass = schedule.pass;
        let mut previous = std::mem::take(&mut schedule.rows);
        let warm = !previous.is_empty();
        let mut changed = 0;
        for row in recent {
            let stamp = (row.updated_at_ms, row.query_count, row.is_streaming);
            let old = previous.remove(&row.id);
            if warm
                && changed < BATCH / 2
                && old.as_ref().is_none_or(|a| a.stamp != stamp)
                && ids.insert(row.id.clone())
            {
                changed += 1;
            }
            let activity = old.map_or(
                Activity {
                    stamp,
                    pending: false,
                    checked: 0,
                    attempted: [0; 2],
                },
                |a| Activity { stamp, ..a },
            );
            schedule.rows.insert(row.id.clone(), activity);
        }
        let waiting: Vec<_> = by_id
            .iter()
            .copied()
            .filter(|row| schedule.rows[&row.id].pending)
            .collect();
        // A phone repeatedly refreshing must not consume the reviewer's turn.
        let cursor = if monitor {
            &mut schedule.monitor
        } else {
            &mut schedule.foreground
        };
        rotate(&waiting, &mut cursor.pending, &mut ids);
        rotate(&by_id, &mut cursor.history, &mut ids);
        let known = ids
            .iter()
            .filter(|id| schedule.rows[*id].pending)
            .cloned()
            .collect();
        Plan {
            ids,
            known,
            monitor,
            pass,
        }
    }

    // The selection cursor alone does not buy a turn on a saturated host.
    // Interleave known, idle and live rows; within each lane, send the least
    // recently attempted first. A cancelled batch only rotates rows it started.
    // Preserve the original positions for the reader's membership ordering.
    pub(in crate::council::gateway) fn execution(
        &self,
        plan: &Plan,
        rows: Vec<Summary>,
    ) -> Vec<(usize, Summary)> {
        let mut lanes = [Vec::new(), Vec::new(), Vec::new()];
        let schedule = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for (position, row) in rows.into_iter().enumerate() {
            let lane = if plan.known.contains(&row.id) {
                0
            } else if row.is_streaming {
                2
            } else {
                1
            };
            let last = schedule
                .rows
                .get(&row.id)
                .map_or(0, |a| a.attempted[usize::from(plan.monitor)]);
            lanes[lane].push((last, position, row));
        }
        drop(schedule);
        let mut order = Vec::new();
        for mut lane in lanes {
            lane.sort_by_key(|(last, _, row)| (*last, std::cmp::Reverse(row.updated_at_ms)));
            order.extend(
                lane.into_iter()
                    .enumerate()
                    .map(|(round, (_, position, row))| (round, position, row)),
            );
        }
        order.sort_by_key(|r| r.0);
        order
            .into_iter()
            .map(|(_, position, row)| (position, row))
            .collect()
    }

    pub(in crate::council::gateway) fn attempted(&self, plan: &Plan, started: &[String]) {
        let mut schedule = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for id in started {
            if let Some(activity) = schedule.rows.get_mut(id) {
                let last = &mut activity.attempted[usize::from(plan.monitor)];
                *last = (*last).max(plan.pass);
            }
        }
    }

    pub(in crate::council::gateway) fn record(
        &self,
        plan: &Plan,
        checked: &[String],
        pending: &HashSet<String>,
    ) {
        let mut schedule = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for id in checked {
            if let Some(activity) = schedule.rows.get_mut(id) {
                // A slower simultaneous read must not retire a newer hint.
                if activity.checked < plan.pass {
                    activity.pending = pending.contains(id);
                    activity.checked = plan.pass;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
