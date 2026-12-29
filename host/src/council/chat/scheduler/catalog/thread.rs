//! Rehydrate the conversation from the account ledger, not a second model's
//! summary. Group by the original request, never by completion order. Keep the
//! newest answers detailed, then carry compact references until the byte limit.
use super::*;

const THREAD_BYTES: usize = 24 * 1024;
const PREVIEW_BYTES: usize = 12 * 1024;

impl Catalog {
    pub(in crate::council::chat::scheduler) fn thread(
        &mut self,
        db: &Connection,
        turn: &Turn,
    ) -> Result<Vec<Value>> {
        // Use the common timeline: a direct submit has no chat_messages row.
        // Only origins admitted by this turn's catalogue may contribute work.
        // Answer runs are folded into that origin, never additional requests.
        let mut messages=db.prepare_cached(
            "SELECT u.id,substr(u.body,1,2000),substr(a.body,1,3200),u.entry_id IS NOT NULL
             FROM council_chat_visible u
             LEFT JOIN council_chat_messages a ON a.reply_to=u.chat_id AND a.role='assistant' AND a.state='sent' AND a.project_id IS u.project_id
             WHERE u.role='user' AND u.state='sent' AND u.paused=0
               AND u.seq < (SELECT seq FROM council_chat_timeline WHERE chat_id=?2)
               AND ((u.chat_id IS NOT NULL AND u.project_id IS ?1) OR
                    (u.kind='work' AND u.source_id IS NULL AND u.original_message IS NULL AND (?1 IS NULL OR u.project_id=?1)))
             ORDER BY u.seq DESC LIMIT 128").map_err(storage)?;
        let mut cursor = messages
            .query(params![turn.project, turn.id])
            .map_err(storage)?;
        let mut out = vec![];
        let mut bytes = THREAD_BYTES;
        let mut details = PREVIEW_BYTES;
        let mut reads = 0;
        while let Some(row) = cursor.next().map_err(storage)? {
            let id: String = row.get(0).map_err(storage)?;
            let manual: bool = row.get(3).map_err(storage)?;
            if manual && !self.origins.contains_key(&id) {
                continue;
            }
            let mut text: String = row.get(1).map_err(storage)?;
            if manual {
                text = clean_turn(&text);
            }
            let answer: Option<String> = row.get(2).map_err(storage)?;
            let compact = bytes < THREAD_BYTES / 3;
            let mut item = json!({"role":"user","text":text.chars().take(if compact{180}else{1800}).collect::<String>()});
            if let Some(answer) = answer {
                item["answer"] = answer
                    .chars()
                    .take(if compact { 240 } else { 3200 })
                    .collect::<String>()
                    .into();
            }
            if let Some((_, i)) = self.origins.get(&id) {
                let record = &self.rows[*i];
                let label = &record.label;
                for key in [
                    "phase",
                    "action",
                    "version",
                    "verified",
                    "deliveryRegistered",
                    "question",
                    "confirmedUserChoices",
                    "recordedWrites",
                    "previews",
                ] {
                    if let Some(value) = label.get(key) {
                        item[key] = value.clone();
                    }
                }
                item["work"] = label["id"].clone();
                if let Some(reply) = label.get("unverifiedExcerpt") {
                    item["answer"] = reply.clone();
                }
                // A hidden answer must not reappear via a cached text body.
                // Binary page bundles stay on demand; never send images.
                if !compact && reads < 6 && details >= 512 && label["unverifiedExcerpt"].is_string()
                {
                    if let Target::Work(pair) = &record.target {
                        reads += 1;
                        if let Some(text) = reply_text(db, &pair.0) {
                            let end = text.floor_char_boundary(details.min(text.len()));
                            let clipped = text[..end].chars().take(3200).collect::<String>();
                            details -= clipped.len();
                            item["excerptOnly"] = (clipped.len() != text.len()).into();
                            item["resultText"] = clipped.into();
                        }
                    }
                }
            }
            let size = item.to_string().len() + 1;
            if size > bytes {
                self.partial = true;
                break;
            }
            if let Some(handle) = item["work"].as_str() {
                self.offered.insert(handle.to_owned());
            }
            bytes -= size;
            out.push(item);
        }
        out.reverse();
        Ok(out)
    }
}

fn reply_text(db: &Connection, work: &Value) -> Option<String> {
    let mut items = work["artifacts"].as_array()?.iter().filter(|a| {
        matches!(a["mime"].as_str(), Some("text/plain" | "text/html"))
            && (work["artifactId"].is_null() || work["artifactId"] == a["id"])
    });
    let a = items.next()?;
    if items.next().is_some() {
        return None;
    }
    let p = artifacts::preview(
        db,
        &json!({"op":"preview","id":work["id"],"revision":work["revision"],"artifactId":a["id"]}),
    )
    .ok()?;
    if p["runId"] != work["runId"]
        || (work["artifactId"].is_string() && p["digest"] != work["artifactDigest"])
    {
        return None;
    }
    let content = p["content"].as_str()?;
    let text = if p["mime"] == "text/html" {
        clean_turn(&review::html_text(content))
    } else {
        clean_turn(content)
    };
    (!text.is_empty()).then_some(text)
}
