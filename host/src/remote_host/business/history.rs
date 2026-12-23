use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use future_remote_protocol::IncomingCmd;
use future_remote_server::services::ReplySink;
use serde_json::{json, Value};

use super::{
    mark_short_backward_page, paginate_events, paginate_items_with_cap,
    prepare_backward_entries_page_with_cap, reply, DEFAULT_MESSAGE_PAGE_LIMIT,
};

/// The cursor meaning "the page at the end of the session". Clients open a
/// conversation with `Number.MAX_SAFE_INTEGER`; anything at or above it is a
/// first paint, and anything below it is a scrolled-up page.
const NEWEST_PAGE_CURSOR: i64 = 9_007_199_254_740_991;

/// A long active run's snapshot is unavailable (too large) for as long as it
/// keeps growing. Remember that answer briefly so every first-paint retry does
/// not pay for the same failed snapshot probe before reading the tail.
const SNAPSHOT_PROBE_TTL: Duration = Duration::from_secs(60);
const SNAPSHOT_PROBE_CAP: usize = 64;

fn unavailable_snapshots() -> &'static Mutex<HashMap<String, Instant>> {
    static UNAVAILABLE: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    UNAVAILABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn snapshot_probe_recently_failed(key: &str) -> bool {
    let Ok(map) = unavailable_snapshots().lock() else {
        return false;
    };
    map.get(key)
        .is_some_and(|at| at.elapsed() < SNAPSHOT_PROBE_TTL)
}

fn remember_snapshot_unavailable(key: &str) {
    let Ok(mut map) = unavailable_snapshots().lock() else {
        return;
    };
    map.retain(|_, at| at.elapsed() < SNAPSHOT_PROBE_TTL);
    if map.len() >= SNAPSHOT_PROBE_CAP && !map.contains_key(key) {
        if let Some(oldest) = map.keys().next().cloned() {
            map.remove(&oldest);
        }
    }
    map.insert(key.to_string(), Instant::now());
}

fn clear_snapshot_unavailable(key: &str) {
    if let Ok(mut map) = unavailable_snapshots().lock() {
        map.remove(key);
    }
}

fn is_newest_page(before: Option<i64>) -> bool {
    // An absent cursor is the forward-paging path, which carries its own bounds.
    before.is_none_or(|before| before >= NEWEST_PAGE_CURSOR)
}

/// Whether a backward page pays the byte budget, which costs one round trip per
/// deferred exchange but caps what a single reply has to carry.
///
/// A non-chunked client has one reply to fit, so every page it reads is
/// bounded — budget or not, the reply has to fit, and an oversized one is
/// rejected outright. Only a chunked reader may trade the budget away, and only
/// on a scroll-up, where the deferred exchange is the *next* pull rather than
/// the screen the user is waiting for.
fn enforce_backward_page_bytes(chunked_read: bool, before: Option<i64>) -> bool {
    !chunked_read || is_newest_page(before)
}

/// Events one first paint of a run may carry.
///
/// A run's log leaves the host page by page, and the client's own page is a
/// thousand events wide (`REPLAY_PAGE_EVENTS`). A whole-run read therefore costs
/// one round trip per thousand events: measured 2026-11-13 on a 10,345-event
/// run, ten round trips and ~7 s from the first page to the last — for a reader
/// who only ever sees the newest screen.
pub(super) const REPLAY_FIRST_PAINT_EVENTS: i64 = 1_000;

/// Bytes one first paint of a run may carry: the same reply budget the history
/// page uses, for the same reason — one reply the relay can deliver promptly.
/// The event count above is a guess about sizes (one tool event can outweigh a
/// thousand token deltas); this is the guarantee.
pub(super) const REPLAY_FIRST_PAINT_BYTES: usize = 512 * 1024;

/// Where a whole-run replay begins when a conversation is being opened.
///
/// The boundary is the run's **newest event index**, which the Agent already
/// reports in `get_state` (`activeRun.lastEventIdx`): one cheap local read
/// instead of a probe for the tail. The window is counted in **events**, because
/// an event's `idx` is the only coordinate both ends already share and it is
/// what the client's paging counts; a byte budget alone cannot choose a start
/// without first reading the range it is choosing, and a time budget cannot name
/// a cursor at all.
///
/// `None` means "no better start than the beginning": a settled run (no
/// `activeRun`), a run shorter than the window, or a state read that failed —
/// each falls back to exactly the read this host has always served.
async fn first_paint_start(session_id: &str, run_id: &str) -> Option<i64> {
    #[cfg(test)]
    if super::FORCE_FULL_REPLAY_START.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let state = crate::agent_bridge::get_session_state(session_id.to_owned())
        .await
        .ok()?;
    let active = state.get("activeRun")?;
    if active.get("runId").and_then(Value::as_str) != Some(run_id) {
        return None;
    }
    let newest = active.get("lastEventIdx").and_then(Value::as_i64)?;
    let start = newest.saturating_sub(REPLAY_FIRST_PAINT_EVENTS - 1).max(0);
    (start > 0).then_some(start)
}

/// Drop the oldest events of a first-paint page until it fits `budget`, and
/// answer where the feed now begins.
fn trim_replay_head(page: &mut Value, budget: usize) -> Option<i64> {
    let sizes: Vec<usize> = {
        let events = page.get("events")?.as_array()?;
        events
            .iter()
            .map(|event| serde_json::to_vec(event).map_or(0, |bytes| bytes.len()) + 1)
            .collect()
    };
    if sizes.is_empty() {
        return None;
    }
    let mut total: usize = sizes.iter().sum();
    let mut dropped = 0usize;
    while dropped + 1 < sizes.len() && total > budget {
        total -= sizes[dropped];
        dropped += 1;
    }
    let first = page.get_mut("events")?.as_array_mut().and_then(|events| {
        if dropped > 0 {
            events.drain(..dropped);
        }
        events.first().and_then(|event| event["idx"].as_i64())
    });
    if dropped > 0 {
        page["skippedEvents"] = json!(dropped);
        // `rawEvents` describes the feed from its first delivered event. A
        // raw-counted page (one carrying `content_key` events) was counted
        // before this trim; keep its count aligned with the new start or the
        // client's `since + rawEvents == watermark` proof rejects the page.
        if let Some(raw) = page.get("rawEvents").and_then(Value::as_i64) {
            page["rawEvents"] = json!((raw - dropped as i64).max(0));
        }
    }
    first
}

/// Read one exchange-expansion page, reassembling an oversized row from the
/// Agent's UTF-8 fragments before returning it to the remote client. The
/// ordinary history reader does this inside `future_rpc::history::read_page`;
/// expansion returns a different page shape, so it needs the same contract
/// locally or a >2 MB row would look like an empty page.
pub(crate) async fn read_exchange_page(
    session_id: String,
    start: i64,
    end: i64,
    limit: i64,
) -> Result<Value, String> {
    use sha2::{Digest, Sha256};
    let mut fragment_offset = None;
    let first = crate::agent_bridge::get_session_exchange_entries(
        session_id.clone(),
        start,
        end,
        limit,
        fragment_offset,
    )
    .await
    .map_err(|error| error.to_string())?;
    let Some(first_fragment) = first.get("fragment").cloned() else {
        return Ok(first);
    };
    let total_bytes = first_fragment["totalBytes"]
        .as_i64()
        .ok_or("invalid initial history fragment")?;
    let sha256 = first_fragment["sha256"]
        .as_str()
        .ok_or("invalid initial history fragment")?
        .to_owned();
    let entry_id = first_fragment["entryId"].clone();
    let ordinal = first_fragment["ordinal"]
        .as_i64()
        .ok_or("invalid initial history fragment")?;
    if first_fragment["offset"].as_i64() != Some(0)
        || first["entries"]
            .as_array()
            .is_some_and(|entries| !entries.is_empty())
    {
        return Err("invalid initial history fragment".into());
    }
    let mut assembled = first_fragment["json"]
        .as_str()
        .ok_or("invalid initial history fragment")?
        .to_owned();
    if assembled.is_empty() || assembled.len() as i64 > total_bytes {
        return Err("invalid history fragment size".into());
    }
    let mut page = first;
    while (assembled.len() as i64) < total_bytes {
        fragment_offset = Some(assembled.len() as i64);
        let continuation = crate::agent_bridge::get_session_exchange_entries(
            session_id.clone(),
            start,
            end,
            limit,
            fragment_offset,
        )
        .await
        .map_err(|error| error.to_string())?;
        let fragment = continuation
            .get("fragment")
            .ok_or("history changed during fragmented read")?;
        let piece = fragment["json"]
            .as_str()
            .ok_or("history changed during fragmented read")?;
        if continuation["entries"]
            .as_array()
            .is_some_and(|entries| !entries.is_empty())
            || piece.is_empty()
            || fragment["offset"].as_i64() != Some(assembled.len() as i64)
            || fragment["ordinal"].as_i64() != Some(ordinal)
            || fragment["entryId"] != entry_id
            || fragment["totalBytes"].as_i64() != Some(total_bytes)
            || fragment["sha256"].as_str() != Some(sha256.as_str())
            || continuation["hasMore"] != page["hasMore"]
            || continuation["nextOffset"] != page["nextOffset"]
        {
            return Err("history changed during fragmented read".into());
        }
        assembled.push_str(piece);
        if assembled.len() as i64 > total_bytes {
            return Err("invalid history fragment size".into());
        }
    }
    if format!("{:x}", Sha256::digest(assembled.as_bytes())) != sha256 {
        return Err("history fragment checksum mismatch".into());
    }
    let entry: Value = serde_json::from_str(&assembled)
        .map_err(|error| format!("invalid assembled history entry: {error}"))?;
    if entry.get("id") != Some(&entry_id) {
        return Err("history fragment identity mismatch".into());
    }
    page["entries"] = json!([entry]);
    // Expansion is forward paging: the reassembled row is consumed, so the
    // cursor advances past its ordinal even though the command carries `before`
    // as the range's exclusive end.
    page["nextOffset"] = json!(ordinal + 1);
    page.as_object_mut().map(|object| object.remove("fragment"));
    Ok(page)
}

pub(super) async fn execute(cmd: &IncomingCmd, sink: &dyn ReplySink) {
    // A remote history/event request means this conversation is actively open
    // on a client. Arm exactly its observer; discovery-only paths deliberately
    // never call this helper.
    let _ = crate::agent_bridge::ensure_observer_for_session(&cmd.session_id);
    match cmd.cmd_type.as_str() {
        "get_event_content_range" => {
            let parsed = cmd
                .content_request
                .clone()
                .ok_or_else(|| "contentRequest is required".to_owned())
                .and_then(|value| {
                    serde_json::from_value::<future_rpc::content_range::ContentRequest>(value)
                        .map_err(|error| format!("invalid contentRequest: {error}"))
                });
            let request = match parsed {
                Ok(request) => request,
                Err(error) => {
                    reply(sink, false, Value::Null, Some(&error)).await;
                    return;
                }
            };
            match crate::agent_bridge::get_event_content_range(
                cmd.session_id.clone(),
                cmd.run_id.clone(),
                request,
            )
            .await
            {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "get_messages" => {
            // Serve history from the agent (source of truth for all sessions).
            // The GUI store only has message rows for GUI-native threads —
            // TUI/CLI sessions imported as thread stubs would show empty history.
            //
            // The page is the agent's, not ours: this used to fetch the whole
            // transcript and slice it here, which made a 40-message page cost
            // 249 ms on a 14,531-entry conversation (and a 25,000-entry reply
            // exceeded the frame limit), because the cost was the conversation
            // and not the page.
            let offset = cmd.offset.max(0) as usize;
            let limit = if cmd.limit > 0 {
                cmd.limit as usize
            } else {
                DEFAULT_MESSAGE_PAGE_LIMIT
            };
            let page = match crate::agent_bridge::get_session_messages_page(
                cmd.session_id.clone(),
                offset as i64,
                limit as i64,
            )
            .await
            {
                Ok(data) => data,
                Err(agent_err) => {
                    reply(
                        sink,
                        false,
                        Value::Null,
                        Some(&format!(
                            "{agent_err}; conversation history is unavailable while the Agent is offline"
                        )),
                    )
                    .await;
                    return;
                }
            };
            let messages = super::messages_vec(page.clone());
            let total = page.get("total").and_then(Value::as_u64);
            // The remote caps are the same ones the whole-list path applied; the
            // slice below starts at zero because the Agent already resolved
            // `offset`, and the absolute cursor is restated afterwards.
            let mut value = paginate_items_with_cap(messages.clone(), 0, limit, "messages", true);
            let kept = value["messages"].as_array().map(Vec::len).unwrap_or(0);
            match total {
                Some(total) => {
                    value["offset"] = json!(offset);
                    value["nextOffset"] = json!(offset + kept);
                    value["total"] = json!(total);
                    value["hasMore"] = json!((offset as u64 + kept as u64) < total);
                }
                // An Agent that answered without a total ignores the page it was
                // asked for, so it sent the whole list: slice it here exactly the
                // way this host used to, rather than reporting the first page as
                // if it were the requested one.
                None => {
                    reply(
                        sink,
                        true,
                        super::paginate_messages(messages, offset, limit),
                        None,
                    )
                    .await;
                    return;
                }
            }
            reply(sink, true, value, None).await;
        }
        "get_session_entries_folded" => {
            let limit = if cmd.limit > 0 { cmd.limit } else { 3 };
            let before = cmd.before.unwrap_or(NEWEST_PAGE_CURSOR);
            match crate::agent_bridge::get_session_entries_folded(
                cmd.session_id.clone(),
                before,
                limit,
            )
            .await
            {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "get_session_exchange_entries" => {
            if cmd.session_id.is_empty() {
                reply(sink, false, Value::Null, Some("sessionId is required")).await;
                return;
            }
            let start = cmd.offset.max(0);
            let end = cmd.before.unwrap_or(start).max(start);
            let limit = if cmd.limit > 0 { cmd.limit } else { 200 };
            match read_exchange_page(cmd.session_id.clone(), start, end, limit).await {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error)).await,
            }
        }
        "get_session_entries" => {
            let offset = cmd.offset.max(0) as usize;
            let limit = if cmd.limit > 0 {
                cmd.limit as usize
            } else {
                DEFAULT_MESSAGE_PAGE_LIMIT
            };
            if let Some(before) = cmd.before {
                match crate::agent_bridge::get_session_entries_before(
                    cmd.session_id.clone(),
                    before,
                    limit as i64,
                )
                .await
                {
                    Ok(mut data) => {
                        // Trim before the byte budget, not after: the budget sheds
                        // whole oldest exchanges to fit a reply, so measuring the
                        // trimmed page is what lets it hold more of them per round
                        // trip. Nothing here adds or removes an entry, so the
                        // cursor arithmetic below is untouched (see `lean_entries`).
                        if crate::remote_host::lean::enabled() {
                            if let Some(entries) = data.get_mut("entries") {
                                crate::remote_host::lean::lean_entries(entries);
                            }
                        }
                        // A chunked first paint is the one page that pays the
                        // byte budget for a reader who is waiting: dropping the
                        // oldest complete exchange sends it to the next pull
                        // instead of delaying the first screenful.
                        //
                        // Everything else keeps its whole exchanges: a
                        // scrolled-up chunked page (trimming it only splits the
                        // same bytes into more round trips, which is what the
                        // one-second loading indicator shows the user), and a
                        // non-chunked page, which must still fit one reply — an
                        // unbounded one is rejected as `remote_reply_too_large`,
                        // so a legacy client would lose the page entirely.
                        //
                        // A chunked reader may also ask for the untrimmed page
                        // explicitly: the mobile gap-fill integrity check needs
                        // the page to end flush with the requested cursor, and
                        // it reassembles the full reply from chunks anyway.
                        let enforce_page_bytes =
                            enforce_backward_page_bytes(cmd.chunked_read, cmd.before)
                                && !cmd.untrimmed;
                        let mut page = prepare_backward_entries_page_with_cap(
                            &cmd.session_id,
                            data,
                            !cmd.chunked_read,
                            enforce_page_bytes,
                        );
                        // The byte budget is only one of the two bounds that can
                        // leave a page short of the exchanges the client asked
                        // for; the Agent's own row and byte limits are the other,
                        // and they cut mid-exchange. Say so here, once, for any
                        // client that assembles its window from several pages.
                        if !cmd.untrimmed {
                            mark_short_backward_page(&mut page, limit);
                        }
                        if cmd.untrimmed {
                            page["untrimmed"] = json!(true);
                        }
                        reply(sink, true, page, None).await;
                    }
                    Err(e) => reply(sink, false, Value::Null, Some(&e.to_string())).await,
                }
                return;
            }
            match crate::agent_bridge::get_session_entries_at_offset(
                cmd.session_id.clone(),
                offset as i64,
                limit as i64,
            )
            .await
            {
                Ok(page) => {
                    // The Agent resolved `offset` against its `history_display`
                    // key and sent only this page, so what is left here is the
                    // same trim the whole-session path did: lean payloads (before
                    // the byte budget measures them), then the remote caps.
                    let mut data = json!(page.entries);
                    if crate::remote_host::lean::enabled() {
                        crate::remote_host::lean::lean_entries(&mut data);
                    }
                    let entries: Vec<Value> = data.as_array().cloned().unwrap_or_default();
                    // An Agent that answered without a total ignored the offset
                    // it was given and replayed the session, so the slice this
                    // host used to make is the honest answer — locally, from the
                    // list that came back.
                    let Some(total) = page.total else {
                        reply(
                            sink,
                            true,
                            paginate_items_with_cap(
                                entries,
                                offset,
                                limit,
                                "entries",
                                !cmd.chunked_read,
                            ),
                            None,
                        )
                        .await;
                        return;
                    };
                    // The page already begins at `offset`, so the slice starts at
                    // zero here; the absolute cursor is restated below.
                    let mut value =
                        paginate_items_with_cap(entries, 0, limit, "entries", !cmd.chunked_read);
                    let kept = value["entries"].as_array().map(Vec::len).unwrap_or(0);
                    value["offset"] = json!(offset);
                    value["nextOffset"] = json!(offset + kept);
                    value["total"] = json!(total);
                    value["hasMore"] = json!((offset + kept) < total as usize);
                    reply(sink, true, value, None).await;
                }
                Err(e) => reply(sink, false, Value::Null, Some(&e.to_string())).await,
            }
        }
        // A lean client's way back to the arguments its page omitted. Gated on
        // the declaration that asked for the trim: an undeclared client's page
        // still carries every argument, so it has no use for this command and
        // must not find a path to it (the reply is the same "unsupported" a
        // client of an older bridge would get).
        "get_fusion" => {
            match crate::fusion::query(
                cmd.session_id.clone(),
                cmd.run_id.clone(),
                cmd.tool_call_id.clone(),
                (!cmd.entry_id.is_empty()).then(|| cmd.entry_id.clone()),
                Some(cmd.offset),
            )
            .await
            {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "get_tool_call_args" => {
            if !crate::remote_host::lean::enabled() {
                reply(
                    sink,
                    false,
                    Value::Null,
                    Some("Unsupported command: get_tool_call_args"),
                )
                .await;
                return;
            }
            if cmd.session_id.is_empty() || cmd.run_id.is_empty() || cmd.tool_call_id.is_empty() {
                reply(
                    sink,
                    false,
                    Value::Null,
                    Some("sessionId, runId and toolCallId are required"),
                )
                .await;
                return;
            }
            match crate::agent_bridge::get_tool_call_args(
                cmd.session_id.clone(),
                cmd.run_id.clone(),
                cmd.tool_call_id.clone(),
            )
            .await
            {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        // The reasoning sibling of `get_tool_call_args`: a lean lane sends the
        // row's boundaries without its body, so this read is what a reader gets
        // by opening one reasoning row. `offset` is the block's index in the run.
        "get_reasoning" => {
            if !crate::remote_host::lean::enabled() {
                reply(
                    sink,
                    false,
                    Value::Null,
                    Some("Unsupported command: get_reasoning"),
                )
                .await;
                return;
            }
            if cmd.session_id.is_empty() || cmd.run_id.is_empty() || cmd.offset < 0 {
                reply(
                    sink,
                    false,
                    Value::Null,
                    Some("sessionId, runId and a non-negative offset are required"),
                )
                .await;
                return;
            }
            match crate::agent_bridge::get_reasoning(
                cmd.session_id.clone(),
                cmd.run_id.clone(),
                cmd.offset,
            )
            .await
            {
                Ok(data) => reply(sink, true, data, None).await,
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            }
        }
        "get_events_since" => {
            let snapshot_key = format!("{}\0{}", cmd.session_id, cmd.run_id);
            if cmd.prefer_snapshot
                && cmd.chunked_read
                && cmd.since_idx == -1
                && cmd.offset == 0
                && cmd.replay_until_idx.is_none()
                && !snapshot_probe_recently_failed(&snapshot_key)
            {
                match crate::agent_bridge::get_run_snapshot_probe(
                    cmd.session_id.clone(),
                    cmd.run_id.clone(),
                )
                .await
                {
                    Ok(crate::agent_bridge::RunSnapshotProbe::Snapshot(snapshot)) => {
                        clear_snapshot_unavailable(&snapshot_key);
                        // The snapshot's folded events are the same reasoning and
                        // tool-argument content again, in a shape both sides
                        // validate for length and ordering — so its events keep
                        // their `idx` and only their text is blanked.
                        let mut snapshot = snapshot;
                        crate::remote_host::lean::lean_replay_page(
                            &mut snapshot,
                            crate::remote_host::lean::enabled(),
                        );
                        reply(sink, true, snapshot, None).await;
                        return;
                    }
                    Ok(crate::agent_bridge::RunSnapshotProbe::Unavailable) => {
                        remember_snapshot_unavailable(&snapshot_key);
                    }
                    // A legacy Agent predates the command altogether: it keeps
                    // the raw replay path without caching the unsupported probe.
                    Ok(crate::agent_bridge::RunSnapshotProbe::Unsupported) => {}
                    Err(error) => {
                        reply(sink, false, Value::Null, Some(&error.to_string())).await;
                        return;
                    }
                }
            }
            let offset = cmd.offset.max(0) as usize;
            let limit = if cmd.limit > 0 {
                cmd.limit as usize
            } else {
                DEFAULT_MESSAGE_PAGE_LIMIT
            };
            let mut slice_offset = offset;
            let mut sought = false;
            // A whole-run read is a first paint, so it begins near the run's
            // newest event instead of at its beginning: the replay must show the
            // newest screen, not re-transport the run. What it skips is a head
            // that stays reachable through the same run's history rows (the
            // scroll-up path), never a hole: the client is told where the feed
            // starts (`startIdx`) and its own cursor moves from there.
            let paint_start = if cmd.since_idx < 0 && offset == 0 && cmd.replay_until_idx.is_none()
            {
                first_paint_start(&cmd.session_id, &cmd.run_id).await
            } else {
                None
            };
            let since_idx = paint_start.unwrap_or(cmd.since_idx);
            let data = if cmd.chunked_read && offset == 0 {
                crate::agent_bridge::get_events_since_page_until(
                    cmd.session_id.clone(),
                    cmd.run_id.clone(),
                    since_idx,
                    limit,
                    cmd.replay_until_idx,
                )
                .await
            } else if cmd.chunked_read && cmd.since_idx == -1 && offset > 0 {
                // A continuation page is a cursor read, not a second full replay.
                // `offset` counts the events already delivered from the run's
                // start, and a settled run's log is dense from 0, so the page
                // after it starts at `offset - 1`. The seek answer is used only
                // when it really begins there: a gapped or multi-epoch log falls
                // back to the full read, which is the old behaviour spelled out.
                let seek = (offset - 1) as i64;
                let page = crate::agent_bridge::get_events_since_page_until(
                    cmd.session_id.clone(),
                    cmd.run_id.clone(),
                    seek,
                    limit,
                    cmd.replay_until_idx,
                )
                .await;
                match page {
                    Ok(page)
                        if page["events"]
                            .as_array()
                            .and_then(|events| events.first())
                            .and_then(|event| event["idx"].as_i64())
                            == Some(offset as i64) =>
                    {
                        slice_offset = 0;
                        sought = true;
                        Ok(page)
                    }
                    _ => {
                        crate::agent_bridge::get_events_since(
                            cmd.session_id.clone(),
                            cmd.run_id.clone(),
                            cmd.since_idx,
                        )
                        .await
                    }
                }
            } else {
                crate::agent_bridge::get_events_since(
                    cmd.session_id.clone(),
                    cmd.run_id.clone(),
                    cmd.since_idx,
                )
                .await
            };
            match data {
                Ok(mut data) => {
                    let source_watermark = data["watermark"].as_i64().unwrap_or_else(|| {
                        data["events"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|event| event["idx"].as_i64())
                            .max()
                            .unwrap_or(cmd.since_idx)
                            .max(data["projection"]["cursor"].as_i64().unwrap_or(-1))
                    });
                    let watermark = cmd.replay_until_idx.unwrap_or(source_watermark);
                    if data["projection"]["cursor"]
                        .as_i64()
                        .is_some_and(|cursor| cursor > watermark)
                    {
                        reply(sink, false, Value::Null, Some("replay_window_changed")).await;
                        return;
                    }
                    if let Some(events) = data["events"].as_array_mut() {
                        events.retain(|event| {
                            event["idx"].as_i64().is_none_or(|idx| idx <= watermark)
                        });
                    }
                    let agent_has_more = data["hasMore"].as_bool().unwrap_or(false);
                    let mut page = paginate_events(data, slice_offset, limit);
                    if sought {
                        // The seek returned the page itself, so `paginate_events`
                        // numbered it from 0. A caller that asked for `offset`
                        // must get the same pagination envelope as a full read
                        // did, or its next request repeats this page forever.
                        let delivered = page["events"].as_array().map_or(0, |events| events.len());
                        let total = watermark.saturating_add(1);
                        page["offset"] = json!(offset);
                        page["nextOffset"] = json!(offset + delivered);
                        page["total"] = json!(total);
                    }
                    page["watermark"] = json!(watermark);
                    page["nextSinceIdx"] = page["events"]
                        .as_array()
                        .and_then(|events| events.last())
                        .and_then(|event| event.get("idx"))
                        .cloned()
                        .unwrap_or(json!(cmd.since_idx));
                    let next = page["nextSinceIdx"].as_i64().unwrap_or(since_idx);
                    if page["events"].as_array().is_some_and(|events| {
                        events.iter().any(|event| {
                            event["data"].as_str().is_some_and(|raw| {
                                serde_json::from_str::<Value>(raw)
                                    .ok()
                                    .is_some_and(|data| data.get("content_key").is_some())
                            })
                        })
                    }) {
                        page["rawEvents"] = json!(next.saturating_sub(since_idx));
                    }
                    page["hasMore"] = json!(
                        next < watermark
                            && (agent_has_more || page["hasMore"].as_bool().unwrap_or(false))
                    );
                    // Only now, with the page's cursors fixed: the lean rewrite
                    // drops events, and dropping one must not move the resume
                    // point (see `lean_replay_page`).
                    //
                    // A first paint pays the byte budget before that: the event
                    // count the start was chosen with is a guess about sizes, and
                    // one tool event can outweigh a thousand token deltas.
                    if paint_start.is_some() {
                        let trimmed = trim_replay_head(&mut page, REPLAY_FIRST_PAINT_BYTES);
                        let starts_at = trimmed.or_else(|| {
                            page["events"]
                                .as_array()
                                .and_then(|events| events.first())
                                .and_then(|event| event["idx"].as_i64())
                        });
                        if let Some(start) = starts_at {
                            // Where this feed begins. Everything before it is the
                            // run's head, which the history rows of the same run
                            // still carry.
                            page["startIdx"] = json!(start);
                        }
                    }
                    crate::remote_host::lean::lean_replay_page(
                        &mut page,
                        crate::remote_host::lean::enabled(),
                    );
                    reply(sink, true, page, None).await;
                }
                Err(e) => reply(sink, false, Value::Null, Some(&e.to_string())).await,
            }
        }
        _ => unreachable!("history handler received {}", cmd.cmd_type),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        enforce_backward_page_bytes, first_paint_start, is_newest_page, trim_replay_head,
        NEWEST_PAGE_CURSOR, REPLAY_FIRST_PAINT_EVENTS,
    };
    use serde_json::json;

    /// A first paint of an in-flight run begins at the run's tail — and only
    /// when the Agent's state names *this* run. A state that names another run,
    /// a settled conversation, and a run shorter than the window all fall back
    /// to "read from the beginning", which is what this host has always served.
    ///
    /// One test, four states' worth of assertions: the mock Agent answers
    /// `get_state` process-wide, so four parallel tests would have raced for the
    /// same default.
    #[tokio::test]
    async fn a_first_paint_starts_at_the_run_tail_only_for_the_runs_own_state() {
        use crate::test_support::agent::{mock_agent, TestHome};

        let _home = TestHome::new("history-first-paint");
        let mock = mock_agent();
        let active = |run: &str, newest: i64| {
            json!({
                "agentInstanceId": "agent-test",
                "activeRun": {"runId": run, "lastEventIdx": newest},
            })
        };

        // The run being opened, long enough that a window is worth choosing.
        mock.default_data("get_state", active("run-7", 5_000));
        assert_eq!(
            first_paint_start("sess-7", "run-7").await,
            Some(5_000 - REPLAY_FIRST_PAINT_EVENTS + 1),
            "a long in-flight run opens at its newest events"
        );

        // Shorter than the window: the head is already inside it.
        mock.default_data("get_state", active("run-7", REPLAY_FIRST_PAINT_EVENTS - 1));
        assert_eq!(
            first_paint_start("sess-7", "run-7").await,
            None,
            "a run inside the window starts at the beginning"
        );

        // The Agent's state describes a different run: not this one's tail.
        mock.default_data("get_state", active("run-9", 5_000));
        assert_eq!(
            first_paint_start("sess-7", "run-7").await,
            None,
            "another run's tail is not a start for this one"
        );

        // A settled conversation reports no `activeRun` at all.
        mock.default_data("get_state", json!({"agentInstanceId": "agent-test"}));
        assert_eq!(
            first_paint_start("sess-7", "run-7").await,
            None,
            "a settled run reads from the beginning"
        );
    }

    /// One event of a known size, so a budget can be expressed in events.
    fn event(idx: i64, text_bytes: usize) -> serde_json::Value {
        json!({"idx": idx, "kind": "delta", "text": "x".repeat(text_bytes)})
    }

    fn event_bytes(value: &serde_json::Value) -> usize {
        serde_json::to_vec(value)
            .expect("an event serialises")
            .len()
            + 1
    }

    /// A first paint of a long run is bounded by the reply budget, not by the
    /// client's page size: the oldest events go until what remains fits, and the
    /// page carries how many went, so the client can offer "load earlier"
    /// instead of showing a silent gap.
    #[test]
    fn a_page_over_the_budget_drops_its_oldest_events_and_says_where_it_now_starts() {
        let page_of = |count: i64| {
            let events: Vec<serde_json::Value> =
                (7..7 + count).map(|idx| event(idx, 200)).collect();
            json!({"events": events})
        };
        let budget = event_bytes(&event(0, 200)) * 2 + event_bytes(&event(0, 200)) / 2;
        let mut page = page_of(4);

        let start = trim_replay_head(&mut page, budget);

        let events = page["events"].as_array().expect("events survive").len();
        assert_eq!(
            events, 2,
            "a three-and-a-half event budget keeps two: {page}"
        );
        // The survivors are the newest ones, still in order, and the answer is
        // the index the client must resume from.
        assert_eq!(page["events"][0]["idx"], json!(9));
        assert_eq!(page["events"][1]["idx"], json!(10));
        assert_eq!(page["skippedEvents"], json!(2));
        assert_eq!(start, Some(9));
    }

    /// A page that already carries a raw-event count (because it has
    /// `content_key` events) must adjust that count when the byte budget drops
    /// its head: the client proves `startIdx - 1 + rawEvents == watermark`.
    #[test]
    fn trimming_head_keeps_a_preexisting_raw_event_count_aligned() {
        let mut page = json!({
            "events": [event(7, 200), event(8, 200), event(9, 200), event(10, 200)],
            "rawEvents": 4,
        });
        let budget = event_bytes(&event(0, 200)) * 2 + event_bytes(&event(0, 200)) / 2;

        let start = trim_replay_head(&mut page, budget);

        assert_eq!(start, Some(9));
        assert_eq!(page["skippedEvents"], json!(2));
        assert_eq!(
            page["rawEvents"],
            json!(2),
            "only the surviving range is counted"
        );
    }

    /// A page that already fits is handed back untouched — no trimming, and no
    /// `skippedEvents` key that would make the client think it lost events.
    #[test]
    fn a_page_inside_the_budget_is_left_whole() {
        let mut page = json!({"events": [event(3, 10), event(4, 10)]});

        let start = trim_replay_head(&mut page, 1_000_000);

        assert_eq!(page["events"].as_array().expect("events").len(), 2);
        assert!(
            page.get("skippedEvents").is_none(),
            "nothing was dropped: {page}"
        );
        assert_eq!(start, Some(3));
    }

    /// One event larger than the whole budget still leaves a page with that
    /// event: an empty screen is worse than an oversized one, and the guard is
    /// what keeps the loop from draining the page to nothing.
    #[test]
    fn a_single_event_over_the_budget_is_kept_rather_than_emptied() {
        let mut page = json!({"events": [event(11, 5_000)]});

        let start = trim_replay_head(&mut page, 8);

        assert_eq!(page["events"].as_array().expect("events").len(), 1);
        assert_eq!(page["events"][0]["idx"], json!(11));
        assert!(
            page.get("skippedEvents").is_none(),
            "nothing was dropped: {page}"
        );
        assert_eq!(start, Some(11));
    }

    /// A reply that carries no events has no start to report — the caller then
    /// falls back to whatever the Agent said, rather than claiming index 0.
    #[test]
    fn a_page_without_events_reports_no_start() {
        let mut absent = json!({"runId": "run-1"});
        assert_eq!(trim_replay_head(&mut absent, 1_024), None);

        let mut empty = json!({"events": []});
        assert_eq!(trim_replay_head(&mut empty, 1_024), None);
        assert!(empty.get("skippedEvents").is_none());
    }

    /// The page budget exists for first paint, but a legacy client has no
    /// second chance at a page it cannot fit: it receives one reply, and an
    /// oversized one comes back as `remote_reply_too_large`. So the trade-off
    /// (whole exchanges, one extra round trip per deferred exchange) is only
    /// available to a chunked scroll-up.
    #[test]
    fn a_legacy_page_always_pays_the_byte_budget() {
        for before in [None, Some(NEWEST_PAGE_CURSOR), Some(2_173), Some(0)] {
            assert!(
                enforce_backward_page_bytes(false, before),
                "non-chunked page with before {before:?}"
            );
        }
    }

    /// The chunked lane keeps the first paint bounded and the scroll-up whole.
    #[test]
    fn only_a_chunked_scroll_up_trades_the_budget_for_fewer_round_trips() {
        assert!(enforce_backward_page_bytes(true, None));
        assert!(enforce_backward_page_bytes(true, Some(NEWEST_PAGE_CURSOR)));
        assert!(!enforce_backward_page_bytes(true, Some(2_173)));
        assert!(!enforce_backward_page_bytes(true, Some(0)));
    }

    /// Only the page the user is waiting to see pays the byte budget. A page
    /// asked for as "the one before cursor X" is a scroll-up, where trimming
    /// the same bytes into more pages only adds round trips and loading-indicator
    /// flashes.
    #[test]
    fn only_the_newest_page_is_a_first_paint() {
        // How the mobile opens a conversation.
        assert_eq!(NEWEST_PAGE_CURSOR, 9_007_199_254_740_991);
        assert!(is_newest_page(Some(NEWEST_PAGE_CURSOR)));
        // A cursor at or above the tail is still "from the end".
        assert!(is_newest_page(Some(i64::MAX)));
        // An absent cursor is the forward-paging path, bounded on its own.
        assert!(is_newest_page(None));
        // A real scroll-up cursor is not a first paint. These are the values
        // the phone actually sends (session ordinals).
        for before in [2_173_i64, 1_950, 859, 1, 0] {
            assert!(!is_newest_page(Some(before)), "cursor {before}");
        }
    }

    /// The history handler serves a closed set of read commands. A name from
    /// another family means the routing table and the handler disagreed, which
    /// must be loud rather than answered.
    #[tokio::test]
    #[should_panic(expected = "handler received")]
    async fn a_command_from_another_family_is_not_answered() {
        use future_remote_protocol::IncomingCmd;
        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "get_settings".into(),
            ..Default::default()
        };
        super::execute(&cmd, &sink).await;
    }

    /// The entries page a current Agent answers with carries a total, and the
    /// remote restates the absolute cursor from it — the same rule the message
    /// page follows, on the row list a lean client reads.
    #[tokio::test]
    async fn an_entries_page_restates_the_absolute_cursor_from_the_agents_total() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("bridge-history-entries-page");
        let mock = mock_agent();
        let sink = RecordingSink::default();
        let entry = |id: &str| {
            json!({
                "id": id,
                "kind": "message",
                "role": "user",
                "createdAtMs": 1_700_000_000_000i64,
                "blocks": []
            })
        };
        mock.script(
            "get_session_entries",
            true,
            json!({
                "entries": [entry("e3"), entry("e4")],
                "hasMore": true,
                "nextOffset": 5,
                "total": 9
            }),
            "",
        );

        super::execute(
            &IncomingCmd {
                cmd_type: "get_session_entries".into(),
                id: "entries-page".into(),
                session_id: "sess-entries".into(),
                offset: 3,
                limit: 2,
                ..Default::default()
            },
            &sink,
        )
        .await;

        let (ok, value, error) = sink.last();
        assert!(ok, "{error:?}");
        assert_eq!(
            value["entries"].as_array().map(Vec::len),
            Some(2),
            "{value}"
        );
        assert_eq!(
            value["offset"],
            json!(3),
            "the page starts where it was asked to"
        );
        assert_eq!(value["nextOffset"], json!(5), "{value}");
        assert_eq!(value["total"], json!(9));
        assert_eq!(
            value["hasMore"],
            json!(true),
            "four rows are still behind this page: {value}"
        );
    }

    /// A continuation page is a cursor read, not a second replay: the client
    /// sends `offset` counting what it already has, the seek starts at
    /// `offset - 1`, and when the answer really begins at `offset` it is used
    /// as-is — with the same pagination envelope a full read would have given it,
    /// or the client would ask for this page forever.
    #[tokio::test]
    async fn a_continuation_page_seeks_and_keeps_the_envelope_a_full_read_would_give() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("bridge-history-seek-hit");
        let mock = mock_agent();
        let sink = RecordingSink::default();
        mock.script(
            "get_events_since",
            true,
            json!({
                "events": [{ "idx": 5, "kind": "delta", "data": "five" }],
                "watermark": 7,
                "projection": { "cursor": 4 },
                "hasMore": true
            }),
            "",
        );

        super::execute(
            &IncomingCmd {
                cmd_type: "get_events_since".into(),
                id: "seek-hit".into(),
                session_id: "sess-seek".into(),
                run_id: "run-seek".into(),
                chunked_read: true,
                offset: 5,
                limit: 2,
                since_idx: -1,
                ..Default::default()
            },
            &sink,
        )
        .await;

        let (ok, value, error) = sink.last();
        assert!(ok, "{error:?}");
        assert_eq!(
            mock.requests_of("get_events_since").len(),
            1,
            "a seek that lands where it was asked must not replay the run"
        );
        let events = value["events"].as_array().expect("events");
        assert_eq!(events.len(), 1, "{value}");
        assert_eq!(events[0]["idx"], json!(5));
        assert_eq!(value["offset"], json!(5), "{value}");
        assert_eq!(
            value["nextOffset"],
            json!(6),
            "the cursor advances by what was delivered: {value}"
        );
        assert_eq!(
            value["total"],
            json!(8),
            "the run has watermark + 1 events in it: {value}"
        );
        assert_eq!(value["watermark"], json!(7));
        assert_eq!(value["nextSinceIdx"], json!(5));
        assert_eq!(
            value["hasMore"],
            json!(true),
            "the run has more after this page: {value}"
        );

        let asked = &mock.requests_of("get_events_since")[0];
        assert_eq!(
            asked.since_idx, 4,
            "the seek begins one before the cursor, because a dense log starts at 0"
        );
    }

    /// A seek that lands somewhere else — a gapped or multi-epoch log — falls
    /// back to the full read, which is the old behaviour spelled out. The client
    /// gets `offset` rows either way; what it must not get is a page numbered as
    /// if no seek had happened.
    #[tokio::test]
    async fn a_seek_that_lands_elsewhere_falls_back_to_the_full_replay() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("bridge-history-seek-miss");
        let mock = mock_agent();
        let sink = RecordingSink::default();
        // The seek answer begins somewhere the caller did not ask for.
        mock.script(
            "get_events_since",
            true,
            json!({
                "events": [{ "idx": 99, "kind": "delta", "data": "elsewhere" }],
                "watermark": 100,
                "projection": { "cursor": 98 },
                "hasMore": false
            }),
            "",
        );
        // The full replay the handler falls back to.
        mock.script(
            "get_events_since",
            true,
            json!({
                "events": [
                    { "idx": 0, "kind": "delta", "data": "a" },
                    { "idx": 1, "kind": "delta", "data": "b" },
                    { "idx": 2, "kind": "delta", "data": "c" }
                ],
                "watermark": 2,
                "projection": { "cursor": 0 },
                "hasMore": false
            }),
            "",
        );

        super::execute(
            &IncomingCmd {
                cmd_type: "get_events_since".into(),
                id: "seek-miss".into(),
                session_id: "sess-seek-miss".into(),
                run_id: "run-seek-miss".into(),
                chunked_read: true,
                offset: 2,
                limit: 2,
                since_idx: -1,
                ..Default::default()
            },
            &sink,
        )
        .await;

        let (ok, value, error) = sink.last();
        assert!(ok, "{error:?}");
        assert_eq!(
            mock.requests_of("get_events_since").len(),
            2,
            "the miss is what makes the second (full) read happen"
        );
        let events = value["events"].as_array().expect("events");
        assert_eq!(
            events.first().and_then(|event| event["idx"].as_i64()),
            Some(2),
            "the fallback page resumes at the event the client has not seen: {value}"
        );
        assert_eq!(value["offset"], json!(2), "{value}");
        assert_eq!(
            value["hasMore"],
            json!(false),
            "a settled three-event run has nothing behind this page: {value}"
        );
    }

    /// Reasoning survives a failure as a failure: a client that asked why the
    /// model thought something must not be handed an empty answer it would draw
    /// as "this run had no reasoning".
    #[tokio::test]
    async fn a_reasoning_read_that_fails_is_reported_as_one() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("bridge-history-reasoning-failure");
        let mock = mock_agent();
        let sink = RecordingSink::default();
        mock.script("get_reasoning", false, json!(null), "reasoning unavailable");

        // Reasoning is a lean-feed verb: the gate above answers a client that
        // never declared the feed, so the arm is only reachable inside a lean
        // request — `in_request` is that scope, without a process-wide flag.
        crate::remote_host::lean::in_request(
            true,
            super::execute(
                &IncomingCmd {
                    cmd_type: "get_reasoning".into(),
                    id: "reasoning".into(),
                    session_id: "sess-reasoning".into(),
                    run_id: "run-reasoning".into(),
                    ..Default::default()
                },
                &sink,
            ),
        )
        .await;

        let (ok, value, error) = sink.last();
        assert!(!ok, "a reasoning failure is not an empty answer: {value}");
        assert_eq!(value, json!(null));
        assert!(
            error.unwrap_or_default().contains("reasoning unavailable"),
            "the Agent's reason reaches the client instead of an empty answer"
        );
    }

    /// An event whose `data` is itself a JSON document with a `content_key` is a
    /// raw event: its payload was stored opaque and the client reads it by key
    /// instead of by value. The page says how many of those it carries, so a lean
    /// client can tell "the bytes are elsewhere" from "the run is short".
    #[tokio::test]
    async fn a_page_of_raw_events_counts_them_from_the_agents_cursor() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("bridge-history-raw-events");
        let mock = mock_agent();
        let sink = RecordingSink::default();
        let raw = |idx: i64| {
            json!({
                "idx": idx,
                "kind": "tool_result",
                "data": serde_json::to_string(&json!({ "content_key": format!("ck-{idx}") }))
                    .expect("raw payload"),
            })
        };
        mock.script(
            "get_events_since",
            true,
            json!({
                "events": [raw(1), raw(2)],
                "watermark": 5,
                "projection": { "cursor": 0 },
                "hasMore": true
            }),
            "",
        );

        super::execute(
            &IncomingCmd {
                cmd_type: "get_events_since".into(),
                id: "raw-events".into(),
                session_id: "sess-raw".into(),
                run_id: "run-raw".into(),
                chunked_read: true,
                offset: 0,
                limit: 4,
                since_idx: 0,
                ..Default::default()
            },
            &sink,
        )
        .await;

        let (ok, value, error) = sink.last();
        assert!(ok, "{error:?}");
        assert_eq!(value["events"].as_array().map(Vec::len), Some(2), "{value}");
        assert_eq!(
            value["rawEvents"],
            json!(2),
            "the cursor moved over two raw events (next 2 minus since 0): {value}"
        );
        assert_eq!(value["nextSinceIdx"], json!(2));
    }

    /// A first paint pays the byte budget: the event count the start was chosen
    /// with is only a guess about sizes, so the newest events are kept and the
    /// dropped head is reported as the feed's start rather than silently lost.
    #[tokio::test]
    async fn a_first_paint_that_outgrows_the_byte_budget_reports_where_its_feed_starts() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("history-first-paint-bytes");
        let mock = mock_agent();
        let sink = RecordingSink::default();
        // A long in-flight run, so a first paint is asked for.
        mock.default_data(
            "get_state",
            json!({
                "agentInstanceId": "agent-test",
                "activeRun": {"runId": "run-big", "lastEventIdx": 5_000},
            }),
        );
        // Three events, each far over the budget on its own.
        let big = |idx: i64| {
            json!({
                "idx": idx,
                "kind": "tool_call",
                "data": "x".repeat(200_000),
            })
        };
        mock.script(
            "get_events_since",
            true,
            json!({
                "events": [big(3), big(4), big(5)],
                "watermark": 5,
                "projection": { "cursor": 2 },
                "hasMore": false
            }),
            "",
        );

        super::execute(
            &IncomingCmd {
                cmd_type: "get_events_since".into(),
                id: "paint-bytes".into(),
                session_id: "sess-paint".into(),
                run_id: "run-big".into(),
                chunked_read: true,
                offset: 0,
                limit: 3,
                since_idx: -1,
                ..Default::default()
            },
            &sink,
        )
        .await;

        let (ok, value, error) = sink.last();
        assert!(ok, "{error:?}");
        let kept = value["events"].as_array().expect("events").clone();
        assert!(!kept.is_empty(), "a first paint is never emptied: {value}");
        let bytes = serde_json::to_vec(&kept).expect("page bytes").len();
        assert!(
            bytes <= super::REPLAY_FIRST_PAINT_BYTES + 200_001,
            "the page honours the byte budget, allowing one event that cannot be split ({bytes} bytes)"
        );
        assert_eq!(
            value["startIdx"].as_i64(),
            kept.first().and_then(|event| event["idx"].as_i64()),
            "the feed reports where it starts, so the client's cursor can follow: {value}"
        );
        assert!(
            kept.last()
                .and_then(|event| event["idx"].as_i64())
                .unwrap_or(0)
                >= kept
                    .first()
                    .and_then(|event| event["idx"].as_i64())
                    .unwrap_or(0),
            "what survives is a contiguous tail, not a hole: {value}"
        );
    }

    /// A client that never declared the lean feed is refused the verb rather than
    /// given a reasoning answer it did not ask the transport for — the gate is
    /// what keeps a heavy read off an undeclared connection.
    #[tokio::test]
    async fn a_reasoning_read_is_refused_outside_a_lean_request() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::TestHome;
        use future_remote_protocol::IncomingCmd;

        let _home = TestHome::new("bridge-history-reasoning-gate");
        let sink = RecordingSink::default();

        crate::remote_host::lean::in_request(
            false,
            super::execute(
                &IncomingCmd {
                    cmd_type: "get_reasoning".into(),
                    id: "reasoning-gate".into(),
                    session_id: "sess-gate".into(),
                    run_id: "run-gate".into(),
                    ..Default::default()
                },
                &sink,
            ),
        )
        .await;

        let (ok, value, error) = sink.last();
        assert!(!ok);
        assert_eq!(value, serde_json::Value::Null);
        assert!(
            error
                .unwrap_or_default()
                .contains("Unsupported command: get_reasoning"),
            "an undeclared connection is told the verb is unavailable"
        );
    }

    /// A first paint whose Agent page carries no events has no start to report:
    /// the budgeted trim returns nothing to start from, so `startIdx` is left off
    /// instead of being set to a guess a client would seek to.
    #[tokio::test]
    async fn a_first_paint_without_events_leaves_the_start_unset() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("history-first-paint-empty");
        let mock = mock_agent();
        let sink = RecordingSink::default();
        mock.default_data(
            "get_state",
            json!({
                "agentInstanceId": "agent-test",
                "activeRun": {"runId": "run-empty", "lastEventIdx": 5_000},
            }),
        );
        mock.script(
            "get_events_since",
            true,
            json!({
                "events": [],
                "watermark": 5_000,
                "projection": { "cursor": 4_999 },
                "hasMore": false
            }),
            "",
        );

        super::execute(
            &IncomingCmd {
                cmd_type: "get_events_since".into(),
                id: "paint-empty".into(),
                session_id: "sess-empty".into(),
                run_id: "run-empty".into(),
                chunked_read: true,
                limit: 3,
                since_idx: -1,
                ..Default::default()
            },
            &sink,
        )
        .await;

        let (ok, value, error) = sink.last();
        assert!(ok, "{error:?}");
        assert_eq!(value["events"].as_array().map(Vec::len), Some(0), "{value}");
        assert!(
            value.get("startIdx").is_none(),
            "an empty page names no start: {value}"
        );
    }

    /// A paged read from a current Agent carries its own total, and the remote
    /// restates the absolute cursor from it. The rows are the page the Agent
    /// resolved — re-slicing here would shift every later page by `offset` twice
    /// — and `hasMore` is the one comparison a scrolling client makes.
    #[tokio::test]
    async fn a_paged_read_restates_the_absolute_cursor_from_the_agents_total() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("bridge-history-page");
        let mock = mock_agent();
        let sink = RecordingSink::default();
        mock.script(
            "get_messages",
            true,
            json!({
                "messages": [
                    { "id": "m5", "text": "five" },
                    { "id": "m6", "text": "six" }
                ],
                "total": 10
            }),
            "",
        );
        let page = |offset: i64, limit: i64| IncomingCmd {
            cmd_type: "get_messages".into(),
            id: "page".into(),
            session_id: "sess-page".into(),
            offset,
            limit,
            ..Default::default()
        };

        super::execute(&page(4, 2), &sink).await;
        let (ok, value, error) = sink.last();
        assert!(ok, "{error:?}");
        assert_eq!(
            value["messages"].as_array().map(Vec::len),
            Some(2),
            "{value}"
        );
        assert_eq!(
            value["offset"],
            json!(4),
            "the page starts where it was asked to"
        );
        assert_eq!(
            value["nextOffset"],
            json!(6),
            "and the next read continues after exactly what it got"
        );
        assert_eq!(value["total"], json!(10));
        assert_eq!(
            value["hasMore"],
            json!(true),
            "six rows are still behind this page: {value}"
        );

        // The last page of the same conversation: the same two rows, an offset
        // that lands on the total, and no further read to make. A fresh script,
        // because each answer from the mock is consumed by the call that reads it.
        mock.script(
            "get_messages",
            true,
            json!({
                "messages": [
                    { "id": "m9", "text": "nine" },
                    { "id": "m10", "text": "ten" }
                ],
                "total": 10
            }),
            "",
        );
        super::execute(&page(8, 2), &sink).await;
        let (ok, value, error) = sink.last();
        assert!(ok, "{error:?}");
        assert_eq!(
            value["messages"].as_array().map(Vec::len),
            Some(2),
            "{value}"
        );
        assert_eq!(value["nextOffset"], json!(10));
        assert_eq!(
            value["hasMore"],
            json!(false),
            "the last page must stop the client scrolling: {value}"
        );
    }

    /// An Agent that answers with more rows than were asked for is capped here:
    /// the same cap the whole-list path applied, so a client that asked for two
    /// rows cannot be handed a thousand by an Agent that ignored the limit.
    #[tokio::test]
    async fn a_page_larger_than_the_requested_limit_is_capped_here() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("bridge-history-cap");
        let mock = mock_agent();
        let sink = RecordingSink::default();
        let rows: Vec<serde_json::Value> = (0..5)
            .map(|i| json!({ "id": format!("m{i}"), "text": format!("row {i}") }))
            .collect();
        mock.script(
            "get_messages",
            true,
            json!({ "messages": rows, "total": 5 }),
            "",
        );

        super::execute(
            &IncomingCmd {
                cmd_type: "get_messages".into(),
                id: "cap".into(),
                session_id: "sess-cap".into(),
                offset: 0,
                limit: 2,
                ..Default::default()
            },
            &sink,
        )
        .await;

        let (ok, value, error) = sink.last();
        assert!(ok, "{error:?}");
        assert_eq!(
            value["messages"].as_array().map(Vec::len),
            Some(2),
            "the requested limit is the most a client may be handed: {value}"
        );
        assert_eq!(
            value["nextOffset"],
            json!(2),
            "the cursor counts what was actually delivered, not what the Agent sent"
        );
    }

    /// The content-range command is how a lean client reads a field it was told
    /// to fetch by reference. Three things can go wrong before the Agent is
    /// asked (no request at all, a request that does not decode, a request the
    /// Agent refuses), and each must come back as a failed reply with a reason —
    /// a silent success would make the client render an empty message.
    #[tokio::test]
    async fn a_content_range_read_reports_every_way_it_can_fail() {
        use crate::remote::test_support::RecordingSink;
        use crate::test_support::agent::{mock_agent, Reply, TestHome};
        use future_remote_protocol::IncomingCmd;
        use serde_json::json;

        let _home = TestHome::new("bridge-content-range");
        // The handler under test is this module's `execute`, not the dispatcher.
        use super::execute;
        let mock = mock_agent();
        let sink = RecordingSink::default();
        let base = |request: Option<serde_json::Value>| IncomingCmd {
            cmd_type: "get_event_content_range".into(),
            id: "content-request".into(),
            session_id: "sess-content".into(),
            run_id: "run-content".into(),
            content_request: request,
            ..Default::default()
        };

        // 1. No request at all. Each reason is bound first: an assert's format
        // arguments are only evaluated on failure, so reading the reply inside
        // one would leave the read itself unmeasured.
        execute(&base(None), &sink).await;
        let missing = sink.error_text();
        let missing_reply = sink.last();
        assert!(
            missing.contains("contentRequest is required"),
            "{missing_reply:?}"
        );

        // 2. A request that is not a content request.
        execute(&base(Some(json!({"cursor": "not a number"}))), &sink).await;
        let invalid = sink.error_text();
        let invalid_reply = sink.last();
        assert!(
            invalid.contains("invalid contentRequest"),
            "{invalid_reply:?}"
        );

        // 3. The Agent's own refusal is forwarded as the reason.
        let request = json!({
            "databaseId": "db",
            "restoreGeneration": "gen",
            "epoch": 3,
            "cursor": 12,
            "field": "text",
            "offset": 0,
            "maxBytes": 512,
        });
        mock.push(
            "get_event_content_range",
            Reply::Reject("range no longer available".into()),
        );
        execute(&base(Some(request.clone())), &sink).await;
        assert_eq!(sink.error_text(), "range no longer available");

        // 4. And a range comes back whole, with the coordinates the phone sent.
        mock.push_data(
            "get_event_content_range",
            json!({"text": "the rest of the message", "complete": true}),
        );
        execute(&base(Some(request)), &sink).await;
        let data = sink.ok_data();
        assert_eq!(data["text"], json!("the rest of the message"));
        assert_eq!(data["complete"], json!(true));
        let requests = mock.requests_of("get_event_content_range");
        assert_eq!(requests.len(), 2, "one per accepted request");
        assert_eq!(requests[1].run_id, "run-content");
        let sent = requests[1]
            .content_request
            .as_ref()
            .expect("the request is forwarded");
        assert_eq!(sent.cursor, 12);
        assert_eq!(sent.field, "text");
        assert_eq!(sent.max_bytes, 512);
    }
}
