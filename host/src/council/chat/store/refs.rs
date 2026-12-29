//! A quote is an address and, optionally, a verbatim selection. Only the
//! original message supplies the role, the body and its project boundary.
use super::*;
use std::collections::HashSet;

pub(super) fn validate(db: &Connection, refs: &Value) -> Result<(Option<String>, Vec<Value>)> {
    require_enabled(db)?;
    if refs.is_null() {
        return Ok((None, Vec::new()));
    }
    let refs = refs.as_array().filter(|v| v.len() <= 8).ok_or(INVALID)?;
    let mut seen = HashSet::new();
    let mut scope = None;
    let mut items = Vec::with_capacity(refs.len());
    for item in refs {
        let id = field(item, "id")?;
        let revision = item["revision"]
            .as_i64()
            .filter(|r| *r > 0)
            .ok_or(INVALID)?;
        if !seen.insert(id)
            || item
                .as_object()
                .ok_or(INVALID)?
                .keys()
                .any(|k| !matches!(k.as_str(), "id" | "revision" | "excerpt"))
        {
            return Err(INVALID.into());
        }
        let message = lookup(db, id)?.ok_or(STALE)?;
        if revision != message.revision {
            return Err(STALE.into());
        }
        if message.paused {
            return Err("COUNCIL_PAUSED".into());
        }
        if !items.is_empty() && scope != message.project {
            return Err(SCOPE.into());
        }
        scope = message.project;
        let text = match item.get("excerpt") {
            None => message.text.as_str(),
            Some(value) => value
                .as_str()
                .filter(|s| !s.trim().is_empty() && message.text.contains(*s))
                .ok_or(INVALID)?,
        };
        items.push(json!({"id":id,"revision":revision,"role":message.role,"text":text}));
    }
    Ok((scope, items))
}

// Keep the jump address when a source disappears, but never use a saved
// excerpt as a second copy of forgotten, reassigned or superseded text.
pub(super) fn visible(db: &Connection, owner: &Message) -> Result<Vec<Value>> {
    let mut refs: Vec<Value> = serde_json::from_str(&owner.refs).map_err(|_| STORAGE)?;
    for item in &mut refs {
        let Some(excerpt) = item.get("excerpt") else {
            continue;
        };
        let source = lookup(db, field(item, "id")?)?;
        if !source.is_some_and(|m| {
            let private_job = owner.kind.as_deref() == Some("work") && m.project.is_none();
            (m.project == owner.project || private_job)
                && item["revision"] == m.revision
                && excerpt.as_str().is_some_and(|s| m.text.contains(s))
        }) {
            item.as_object_mut().ok_or(STORAGE)?.remove("excerpt");
        }
    }
    Ok(refs)
}
