//! Prompt tasks use ordinary desktop sessions, including on Run Now. The host
//! records the binding before submitting the prompt (tasks::run_inner). Neither
//! the task's current schedule nor a possibly edited conversation name is proof.
use super::{store, Result, UNAVAILABLE};
use rusqlite::{Connection, OpenFlags};
use std::collections::HashSet;
use std::time::Duration;

// Project only identities, including older thread-only runs and the lazy
// binding of a reused conversation. Never fetch prompts, results or feedback.
const BINDINGS: &str = "SELECT session_id, thread_id FROM task_runs
    UNION ALL SELECT NULL, thread_id FROM tasks WHERE thread_id IS NOT NULL";

async fn ledger<T: Default + Send + 'static>(
    read: impl FnOnce(&Connection) -> std::result::Result<T, crate::Error> + Send + 'static,
) -> Result<T> {
    let path = future_tasks::store::store_path(&crate::future_home_root());
    // An unused scheduler has no store. Don't create or migrate it, and don't
    // mistake an existing but unreadable ledger for an empty one.
    if !path.try_exists().map_err(|_| UNAVAILABLE)? {
        return Ok(T::default());
    }
    crate::runtime::run_blocking(move || {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_millis(100))?;
        db.execute_batch("PRAGMA trusted_schema=OFF")?;
        read(&db)
    })
    .await
    .map_err(|_| UNAVAILABLE)?
    .map_err(|_| UNAVAILABLE.into())
}

pub(super) async fn sessions() -> Result<HashSet<String>> {
    ledger(|db| {
        let mut sessions = HashSet::new();
        let mut threads = HashSet::new();
        let mut stmt = db.prepare(BINDINGS)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if let Some(id) = row.get::<_, Option<String>>(0)?.filter(|s| !s.is_empty()) {
                sessions.insert(id);
            } else if let Some(id) = row.get::<_, Option<String>>(1)? {
                threads.insert(id);
            }
        }
        for thread in threads {
            if let Some(id) = store::get_thread(&thread)?.and_then(|t| t.agent_session_id) {
                sessions.insert(id);
            }
        }
        Ok(sessions)
    })
    .await
}

// Old suggestions and automatic filing can enter by id without a catalogue.
// Check live bindings, not the snapshot from an earlier discovery pass.
pub(super) async fn contains(id: &str) -> Result<bool> {
    let id = id.to_owned();
    ledger(move |db| {
        let thread = store::find_thread_by_agent_session(&id)?.map(|t| t.id);
        Ok(db.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM ({BINDINGS})
                WHERE session_id = ?1 OR (coalesce(session_id, '') = '' AND thread_id = ?2))"
            ),
            rusqlite::params![id, thread],
            |row| row.get(0),
        )?)
    })
    .await
}

// Older nightly maintenance dispatched a separate CLI root with no task ID.
// Its list preview ends before the job body. Require the machine relay header
// AND the dated job name there; a human conversation may share either one.
pub(super) fn dated_maintenance(name: Option<&str>) -> bool {
    name.and_then(|s| s.strip_prefix("记忆整理 "))
        .is_some_and(|date| {
            date.len() == 10 && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
        })
}

fn relay(text: &str) -> bool {
    text.trim_start_matches(|c: char| c == '#' || c.is_whitespace())
        .starts_with("会话总管转达 · 需要你执行 · 非用户本人")
}

pub(super) fn maintenance_preview(name: Option<&str>, first: &str) -> bool {
    dated_maintenance(name) && relay(first)
}

// A migrated conversation can outlive its local ledger. Match the opening
// envelope (including the flattened list preview), not a mention in prose.
pub(super) fn envelope(text: &str) -> bool {
    let text = text.trim_start();
    if relay(text)
        && text.contains("记忆整理")
        && text.contains("夜间 dreaming")
        && text.contains("FUTURE.md")
        && text.contains(".future/memory")
    {
        return true;
    }
    if let Some(tag) = text.strip_prefix("<task ") {
        return tag.split('>').next().is_some_and(|attrs| {
            attrs.split_whitespace().any(|attr| {
                attr.split_once('=').is_some_and(|(key, value)| {
                    matches!(key, "id" | "task_id" | "taskId")
                        && value
                            .trim_start_matches(['\'', '"'])
                            .starts_with(future_tasks::TASK_ID_PREFIX)
                })
            })
        });
    }
    let schema = text.strip_prefix("── ").unwrap_or(text);
    let Some(rest) = schema.strip_prefix("future_tasks_run_envelope") else {
        return false;
    };
    let rest = if let Some(version) = rest.strip_prefix("_v") {
        version.trim_start_matches(|c: char| c.is_ascii_digit())
    } else {
        rest
    };
    rest.is_empty() || rest.starts_with(" ──")
}
