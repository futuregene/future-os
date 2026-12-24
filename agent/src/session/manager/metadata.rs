//! Atomic updates of the authoritative current session metadata.
use super::Manager;
use anyhow::{Context, Result};
use rusqlite::OptionalExtension;

impl Manager {
    pub fn update_session_info(&self, id: &str, key: &str, value: serde_json::Value) -> Result<()> {
        self.update_session_info_fields(id, [(key.to_owned(), value)].into_iter().collect())
    }

    /// The parent recorded for `id`, or `None` when it has none — including
    /// when the session has no metadata row yet or is unknown.
    ///
    /// Reads the metadata column directly rather than loading the session: this
    /// answers a lineage question, and the delegation guard walks a chain with
    /// it, so loading whole histories to read one field would make creating a
    /// sub-session cost O(history) per level.
    pub fn parent_session_id(&self, id: &str) -> Result<Option<String>> {
        let id = id.to_owned();
        self.storage()?.db.read(move |db| {
            let id=crate::session::identity::BoundIdentity::session(db,&id)?;
            let parent:Option<Option<String>>=db.query_row(
                "SELECT CASE WHEN json_valid(current_metadata_json) THEN CASE WHEN json_type(current_metadata_json,'$.parent_session_id')='text' THEN json_extract(current_metadata_json,'$.parent_session_id') END END FROM sessions WHERE id=?1",
                [&id],|row|row.get(0)).optional().context("session metadata could not be read")?;
            Ok(parent.flatten().map(|parent|parent.trim().to_owned()).filter(|parent|!parent.is_empty()))
        })
    }

    /// Save one metadata snapshot so related usage counters survive restart together.
    /// The journal payloads needed to price a session's spend request by
    /// request; see `SqliteStore::pricing_event_payloads`.
    pub(crate) fn pricing_event_payloads(&self, id: &str) -> Result<Vec<String>> {
        self.storage()?.pricing_event_payloads(id)
    }

    /// Older session totals lack OpenCode USD even when the request ledger
    /// already recorded it. Read only scoped terminal rows (including overflow),
    /// never message bodies or a re-priced estimate using today's model.
    pub(crate) fn open_code_history(&self, id: &str) -> Result<(Option<f64>, Option<bool>)> {
        let id = id.to_owned();
        self.storage()?.db.read(move |db| {
            let key = crate::session::identity::BoundIdentity::session(db, &id)?;
            let mut query = db.prepare_cached(
                "SELECT coalesce(r.request_usage_json,json_extract(e.content_json,'$.request_usage')),
                        r.input_tokens,r.output_tokens
                 FROM entries e JOIN runs r ON e.session_id=r.session_id AND e.run_id=r.run_id
                 WHERE e.session_id=?1 AND e.entry_type='run_terminal'
                   AND (r.input_tokens>0 OR r.output_tokens>0)
                   AND (instr(e.content_json,'opencode-cli/')>0 OR instr(r.request_usage_json,'opencode-cli/')>0)
                   AND e.position=(SELECT max(t.position) FROM entries t WHERE t.session_id=e.session_id
                       AND t.run_id=e.run_id AND t.entry_type='run_terminal')",
            )?;
            let mut rows = query.query([key])?;
            let mut total = None;
            let mut partial = None;
            while let Some(row) = rows.next()? {
                let ledger: Option<String> = row.get(0)?;
                let input = row.get::<_, Option<i64>>(1)?.and_then(|n| u64::try_from(n).ok());
                let output = row.get::<_, Option<i64>>(2)?.and_then(|n| u64::try_from(n).ok());
                let entries = ledger
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Vec<serde_json::Value>>(s).ok());
                let subtotal = entries
                    .as_deref()
                    .and_then(|items| open_code_subtotal(items, input?, output?));
                if let Some((amount, incomplete)) = subtotal {
                    if let Some(amount) = amount {
                        *total.get_or_insert(0.) += amount;
                    }
                    *partial.get_or_insert(false) |= incomplete;
                } else {
                    partial = Some(true);
                }
            }
            Ok((total, partial))
        })
    }

    pub(crate) fn update_session_info_fields(
        &self,
        id: &str,
        fields: serde_json::Map<String, serde_json::Value>,
    ) -> Result<()> {
        self.prepare_session(id)?;
        self.storage()?.patch_segmented_metadata(id, fields)?;
        self.invalidate_display_projection(id);
        Ok(())
    }
}

/// Reconcile a whole run before accepting its OpenCode subset. Identical
/// repeated request IDs count once; conflicting IDs make the run unknown.
fn open_code_subtotal(
    items: &[serde_json::Value],
    input: u64,
    output: u64,
) -> Option<(Option<f64>, bool)> {
    let mut seen = std::collections::HashMap::new();
    let mut counts = (0_u64, 0_u64);
    let mut total = None;
    let mut partial = false;
    for item in items {
        let id = item["requestId"].as_str().filter(|id| !id.is_empty())?;
        if let Some(previous) = seen.insert(id, item) {
            if previous != item {
                return None;
            }
            continue;
        }
        counts.0 = counts.0.checked_add(item["inputTokens"].as_u64()?)?;
        counts.1 = counts.1.checked_add(item["outputTokens"].as_u64()?)?;
        if !item["model"].as_str()?.starts_with("opencode-cli/") {
            continue;
        }
        if let Some(cost) = item["providerCostUsd"].as_f64().filter(|n| *n >= 0.) {
            *total.get_or_insert(0.) += cost;
        } else {
            partial = true;
        }
    }
    (counts == (input, output)).then_some((total, partial))
}

#[test]
fn open_code_history_reconciles_model_switches_missing_values_and_replays() {
    use serde_json::json;
    let a = json!({"requestId":"a","model":"opencode-cli/opencode-go/demo","inputTokens":10,"outputTokens":5,"providerCostUsd":0.});
    let b = json!({"requestId":"b","model":"codex-cli/test","inputTokens":20,"outputTokens":1});
    let mut c = json!({"requestId":"c","model":"opencode-cli/opencode-go/demo","inputTokens":1,"outputTokens":1});
    let sum = |items: &[serde_json::Value]| open_code_subtotal(items, 31, 7);
    assert_eq!(sum(&[a.clone(), b.clone()]), None);
    assert_eq!(
        sum(&[a.clone(), b.clone(), c.clone()]),
        Some((Some(0.), true))
    );
    c["providerCostUsd"] = json!(0.25);
    let replay = [a.clone(), b.clone(), c.clone(), c.clone()];
    assert_eq!(sum(&replay), Some((Some(0.25), false)));
    c["requestId"] = json!("a");
    assert_eq!(sum(&[a, b, c]), None);
}
