//! The lean event feed: what a phone can leave on the wire until a reader asks.
//!
//! Measured on the three heaviest completed runs, a run's live lane costs 67-77
//! MB raw / 4.4-4.7 MB after coalescing, and two event types are almost all of
//! it: `thinking_delta` (57-84%) and `tool_delta` (4-41%). Both are per-token
//! streams whose text a row shows only once it is opened — `thinking_start`
//! alone opens the "thinking" row, and a tool row's target already rides
//! `tool_start`'s complete `tool_args`.
//!
//! Dropping them is therefore deferral rather than loss: `get_reasoning` and
//! `get_tool_call_args` read one block or one call back by identity when a
//! reader opens it. Once rewritten, the same runs deliver 0.9-1.4 MB raw /
//! 0.5-0.9 MB coalesced.
//!
//! Two rules keep this honest:
//!
//! - **Only named types are touched.** Anything unrecognized is forwarded
//!   byte-for-byte, so a future event type cannot be silently reshaped.
//! - **Structure is preserved where a peer validates it.** The folded projection
//!   that rides a snapshot has to keep every event with its `idx` (both the
//!   desktop and the client reject an empty or reordered list), so there the
//!   text is blanked rather than the event removed.
//!
//! The request scope is shared with the Server command loop; application
//! business adapters read it while constructing history/replay replies.
//! Production fallback is always disabled. Only fixture builds expose a
//! process-level default; each production request carries its connection's flag.

use serde_json::{json, Value};
use std::borrow::Cow;
#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicBool, Ordering};

/// Capability a client declares on `secure_ready` to receive the lean lane.
/// Named so an older desktop ignores it and an older client never asks for it.
pub use future_remote_protocol::LEAN_EVENTS_FEATURE;

/// Event types that exist only to stream content a phone does not render.
const DROPPED_EVENTS: [&str; 3] = ["thinking_delta", "tool_delta", "toolcall_delta"];

/// Tools whose arguments carry a body the phone never renders: a `write` its
/// whole file, an `edit` the text it replaces.
///
/// `read` keeps everything (its `offset`/`limit` are a few bytes). A tool this
/// build has never heard of keeps its arguments too: nothing here can tell
/// which of them a client might read.
const BODY_BEARING_TOOLS: [&str; 2] = ["write", "edit"];

/// Tools whose whole argument list *is* the row's label, and therefore goes:
/// the client fetches it by identity when the row is opened.
///
/// `shell`'s arguments are its command (plus a timeout). The row's label is that
/// command, and the history page has dropped it for the same reason since the
/// history trim shipped: it is the page's most expensive unread payload. The row
/// keeps `tool_id`, which is what `get_tool_call_args` answers by, so the command
/// is one tap away -- and measured at ~18% of the lean live lane, it is the
/// largest single thing left on it.
///
/// The price, measured rather than assumed: the client exempts a bare
/// `grep`/`diff`/`test` exiting 1 from being reported as a failure, and its own
/// predicate reads the command. The agent sends the same verdict as
/// `is_soft_fail` on the outcome (both predicates agree, and the field has been
/// on the wire since 2026-08-19), so the exemption normally needs nothing else.
/// An agent predating that field sends neither the command (it is not on this
/// lane) nor the verdict, so such a row reads as failed. Over 20,332 real shell
/// results every `exit_code: 1` without the flag was a genuine failure -- a
/// piped or `&&` chain, or a program outside the soft-fail set -- so the shape
/// this costs is one the running agent does not produce.
///
/// `read` is deliberately not here: its target is a path the row shows as its
/// label, and its other keys are two small integers.
const FETCHED_LABEL_TOOLS: [&str; 1] = ["shell"];

/// Argument keys a tool row's label is built from, mirroring the client's
/// `targetFromArgs`. Anything else a body-bearing tool passes is dropped.
const TARGET_ARG_KEYS: [&str; 3] = ["path", "file_path", "filePath"];

/// Body keys a lane subscriber reads. Everything else in the envelope is
/// dropped on the lean lane.
///
/// Verified against every consumer of this subject: the phone's `StreamEvent`
/// type and its `normalizeReplayEvents` copy `type`/`data`/`runId`/`idx`, the
/// desktop's own web verification client reads `type`/`runId`/`idx`/`data`, and
/// `coalescedCount` is the merge marker. The desktop does not subscribe to this
/// subject at all (it only publishes), and the TUI speaks gRPC instead.
///
/// `sessionId` is kept for a reason the other five do not have: a subject can
/// carry the conversation, and for `evt.{session}` it does — but the
/// `state.events` mirror's subject is host-wide, and the *same* body is
/// published to both (`remote::publisher::publish_batch`). So on that one lane
/// the envelope is the only place the conversation can be named, and a client
/// that reads the mirror to keep the rest of its list fresh would drop every
/// push it could not file. It costs a few tens of bytes on a lane this function
/// has already reduced by two orders of magnitude (see the module header), and
/// it is what lets the mirror stay self-describing.
///
/// The dropped keys stay recoverable from the agent, whose `get_events_since`
/// carries `event_id`/`timestamp`/`session_id`/`epoch`/`session_idx`/
/// `run_sequence` on every event -- the lane is a projection of that stream, not
/// the only copy of it.
const EVENT_BODY_KEYS: [&str; 6] = [
    "type",
    "data",
    "runId",
    "idx",
    "coalescedCount",
    "sessionId",
];

/// Token counters a client reads out of a `usage` event.
///
/// The phone sums these into the settled reply's "N tokens" footer. The
/// provider's other counters and the credit cost are the desktop footer's
/// business, and the desktop does not read this lane (the agent is its source).
const USAGE_TOKEN_KEYS: [&str; 2] = ["completion_tokens", "output_tokens"];

#[cfg(any(test, feature = "test-support"))]
static LEAN_EVENTS: AtomicBool = AtomicBool::new(false);

tokio::task_local! {
    /// Whether *this request's* connection declared the lean feed.
    ///
    /// The declaration belongs to a connection, and a machine now serves
    /// several: a global flag would hand one device's history to the next
    /// device's request, trimmed to fields it never asked for. The command loop
    /// scopes each command with its own connection's declaration.
    static LEAN_REQUEST: bool;
}

pub fn enabled() -> bool {
    #[cfg(any(test, feature = "test-support"))]
    let fallback = LEAN_EVENTS.load(Ordering::Acquire);
    #[cfg(not(any(test, feature = "test-support")))]
    let fallback = false;
    LEAN_REQUEST.try_with(|value| *value).unwrap_or(fallback)
}

/// Run `future` as one request from a connection that declared — or did not
/// declare — the lean feed.
pub async fn in_request<T>(lean: bool, future: impl std::future::Future<Output = T>) -> T {
    LEAN_REQUEST.scope(lean, future).await
}

/// Set the process-wide fallback. Only the fixtures use it: production state is
/// per connection (see [`LEAN_REQUEST`] and `SUPERVISOR.lean_events`).
#[cfg(any(test, feature = "test-support"))]
pub fn set_enabled(enabled: bool) {
    LEAN_EVENTS.store(enabled, Ordering::Release);
}

/// Whether a `secure_ready` feature list asked for the lean feed.
pub fn feature_declared(features: &[String]) -> bool {
    features
        .iter()
        .any(|feature| feature == LEAN_EVENTS_FEATURE)
}

/// True when an event's type is streamed-only content.
fn is_dropped(event_type: &str) -> bool {
    DROPPED_EVENTS.contains(&event_type)
}

/// The lean rewrite of one event's `data`, or `None` when the event is dropped.
///
/// Reads `event_type` before any parsing, which is what keeps the hot path
/// cheap: the two highest-frequency types cost one slice compare each, and only
/// the per-call types (`tool_end`, `run_snapshot`) are parsed at all.
pub fn lean_event_data<'a>(event_type: &str, data: &'a str) -> Option<Cow<'a, str>> {
    if is_dropped(event_type) {
        return None;
    }
    match event_type {
        // Outcome fields (`exit_code`, `is_soft_fail`, `target_path`, `error`)
        // stay; only the captured output goes. The client reads those instead of
        // parsing an `[exit: N]` footer out of the text -- except for the legacy
        // shape, where there is no outcome to read and that footer is the only
        // signal there is.
        "tool_end" | "tool_result" => {
            let lean = if keeps_legacy_exit_footer(data) {
                Cow::Borrowed(data)
            } else {
                without(data, &["text", "result"])
            };
            if !lean.contains("\"command\"") {
                return Some(lean);
            }
            let Ok(mut current) = serde_json::from_str::<Value>(&lean) else {
                return Some(lean);
            };
            let removed = current
                .get_mut("shell_result")
                .and_then(Value::as_object_mut)
                .and_then(|facts| facts.remove("command"))
                .is_some();
            Some(if removed {
                Cow::Owned(current.to_string())
            } else {
                lean
            })
        }
        // The folded events are the same reasoning and argument fragments again.
        // The client treats this event as a "resync me" signal and never reads
        // them, so the whole array goes.
        "run_snapshot" => Some(without(data, &["snapshotEvents"])),
        // A tool call announces itself twice: an `input` phase when the model
        // begins writing the call, then an `execution` phase when the arguments
        // are complete and the tool runs. The first one goes entirely: it carries
        // no arguments (measured across six real runs, 1,608 input phases, none
        // with arguments) and therefore no label, so all it can do is make an
        // empty row appear ~331ms earlier (median; the row's target is unknown
        // until `execution` either way). An approval wait, the one case where
        // that gap is long, has its own `approval_request` event.
        "tool_start" | "toolcall_start" => {
            if is_tool_input_phase(data) {
                None
            } else {
                // What survives depends on the row's label: a `read` keeps its
                // path, a `write`/`edit` the path alone (their file bodies are
                // never rendered), and a `shell` keeps nothing but its identity,
                // because its command is fetched when the row is opened.
                Some(without_tool_bodies(data))
            }
        }
        // The client reads one number out of a usage event; every provider
        // counter beside it is dead weight on this lane.
        "usage" => Some(without_extra_usage(data)),
        _ => Some(Cow::Borrowed(data)),
    }
}

/// Whether a tool result's captured output has to survive the lean trim.
///
/// An agent older than `tool_end_semantics` reports a failed shell command as a
/// *successful* result whose only outcome signal is the `[exit: N]` footer in
/// the output. Dropping that output would leave the phone nothing to read, so
/// the row would show as completed -- a failure the lean feed invented. Keep
/// the output in exactly that case: a failing shell result is short, and a
/// successful one still loses it.
fn keeps_legacy_exit_footer(data: &str) -> bool {
    let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(data) else {
        return false;
    };
    if fields.contains_key("exit_code") || fields.contains_key("exitCode") {
        return false;
    }
    if fields.get("tool_name").and_then(Value::as_str) != Some("shell") {
        return false;
    }
    // `result` is the other spelling the client accepts for the same output.
    ["text", "result"]
        .iter()
        .filter_map(|key| fields.get(*key).and_then(Value::as_str))
        .any(has_non_zero_exit_footer)
}

/// The non-zero `[exit: N]` footer the shell tool appends, parsed the way the
/// client parses it (`nonZeroExitCode` in `thread-projection`): the last line of
/// the trimmed output, matching in full.
fn has_non_zero_exit_footer(output: &str) -> bool {
    let line = output.trim_end().rsplit('\n').next().unwrap_or_default();
    let Some(code) = line
        .strip_prefix("[exit: ")
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return false;
    };
    matches!(code.parse::<i64>(), Ok(code) if code != 0)
}

/// Remove `keys` from a JSON object, leaving anything unparsable untouched.
fn without<'a>(data: &'a str, keys: &[&str]) -> Cow<'a, str> {
    let Ok(Value::Object(mut fields)) = serde_json::from_str::<Value>(data) else {
        return Cow::Borrowed(data);
    };
    for key in keys {
        fields.remove(*key);
    }
    Cow::Owned(serde_json::to_string(&Value::Object(fields)).expect("a Value always serializes"))
}

/// Whether this `tool_start` is the `input` phase (the model still writing the
/// call) rather than the `execution` phase (arguments complete, tool running).
///
/// An unparsable payload answers `false`: an unrecognised shape is forwarded
/// untouched rather than dropped, here as everywhere else in this module.
fn is_tool_input_phase(data: &str) -> bool {
    serde_json::from_str::<Value>(data)
        .ok()
        .and_then(|value| {
            value
                .get("phase")
                .and_then(Value::as_str)
                .map(|phase| phase == "input")
        })
        .unwrap_or(false)
}

/// Reduce a lane body to the keys a subscriber reads.
///
/// Measured on the three heaviest runs: the envelope was 72.9% of the lean lane
/// and 56.1% of the lane was fields no subscriber reads -- `eventId` alone
/// (a `{session}:{run}:{epoch}:{idx}` string, ~96 B per event) was 20.3%.
pub fn lean_event_body(body: &mut Value) {
    let Some(fields) = body.as_object_mut() else {
        return;
    };
    fields.retain(|key, _| EVENT_BODY_KEYS.contains(&key.as_str()));
}

/// A `tool_start`'s arguments, minus the bodies the phone never renders.
///
/// Only `write` and `edit` carry one; every other tool is forwarded verbatim
/// (see [`BODY_BEARING_TOOLS`]). `tool_args` is normally an object but the agent
/// has emitted a JSON string for it too, and the client accepts either, so both
/// shapes are filtered and the original shape is preserved. A payload with no
/// body in it is returned borrowed and untouched.
fn without_tool_bodies(data: &str) -> Cow<'_, str> {
    let Ok(mut value) = serde_json::from_str::<Value>(data) else {
        return Cow::Borrowed(data);
    };
    let name = value["tool_name"].as_str().unwrap_or_default().to_string();
    // A shell row's whole argument list is the command it will show once the
    // row is opened, so it goes the same way a body does.
    if FETCHED_LABEL_TOOLS.contains(&name.as_str()) {
        return if value
            .as_object_mut()
            .map(|root| root.remove("tool_args").is_some())
            .unwrap_or(false)
        {
            Cow::Owned(value.to_string())
        } else {
            Cow::Borrowed(data)
        };
    }
    if !BODY_BEARING_TOOLS.contains(&name.as_str()) {
        return Cow::Borrowed(data);
    }
    let Some(args) = value
        .as_object_mut()
        .and_then(|root| root.remove("tool_args"))
    else {
        return Cow::Borrowed(data);
    };
    let trimmed = match args {
        Value::Object(fields) => drop_bodies(fields).map(Value::Object),
        Value::String(text) => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|parsed| match parsed {
                Value::Object(fields) => {
                    drop_bodies(fields).map(|kept| Value::String(Value::Object(kept).to_string()))
                }
                _ => None,
            }),
        _ => None,
    };
    let Some(trimmed) = trimmed else {
        return Cow::Borrowed(data);
    };
    value["tool_args"] = trimmed;
    Cow::Owned(value.to_string())
}

/// The path-only remainder of a body-bearing tool's arguments, or `None` when
/// there was no body to drop.
fn drop_bodies(fields: serde_json::Map<String, Value>) -> Option<serde_json::Map<String, Value>> {
    if fields
        .keys()
        .all(|key| TARGET_ARG_KEYS.contains(&key.as_str()))
    {
        return None;
    }
    Some(
        fields
            .into_iter()
            .filter(|(key, _)| TARGET_ARG_KEYS.contains(&key.as_str()))
            .collect(),
    )
}

/// A `usage` event reduced to the counters a client reads.
///
/// The phone sums completion tokens for the settled reply's footer, falling back
/// to the `agent_end` total; the provider's prompt/cache/reasoning counters, the
/// credit cost and the stop reason are read by nobody on this lane.
fn without_extra_usage(data: &str) -> Cow<'_, str> {
    let Ok(mut value) = serde_json::from_str::<Value>(data) else {
        return Cow::Borrowed(data);
    };
    let Some(Value::Object(fields)) = value.get("usage").cloned() else {
        return Cow::Borrowed(data);
    };
    let kept: serde_json::Map<String, Value> = fields
        .into_iter()
        .filter(|(key, _)| USAGE_TOKEN_KEYS.contains(&key.as_str()))
        .collect();
    if value["usage"] == Value::Object(kept.clone()) {
        return Cow::Borrowed(data);
    }
    value["usage"] = Value::Object(kept);
    if let Some(root) = value.as_object_mut() {
        root.remove("stopReason");
    }
    Cow::Owned(value.to_string())
}

/// Blank the `text` of a folded projection event, keeping the event itself.
fn blank_folded_text(event: &mut Value) {
    let Some(data) = event["data"].as_str() else {
        return;
    };
    let Ok(Value::Object(mut fields)) = serde_json::from_str::<Value>(data) else {
        return;
    };
    fields.insert("text".into(), Value::String(String::new()));
    for key in [
        "content_key",
        "content_offset",
        "content_bytes",
        "content_first_idx",
    ] {
        fields.remove(key);
    }
    if let Ok(blanked) = serde_json::to_string(&Value::Object(fields)) {
        event["data"] = Value::String(blanked);
    }
}

/// Rewrite the events of one replay page for the lean feed.
///
/// **Call this after a page's cursor fields are computed.** Dropping an event
/// must not move `nextSinceIdx` or `watermark`: the client resumes from the
/// cursor it was given and treats it as "I hold everything through this index",
/// so shrinking the window to the last surviving event would leave it
/// re-fetching a range whose events are always dropped — an endless loop.
///
/// Two shapes are handled, and deliberately differently:
///
/// - `events` — raw journal deltas. Dropped, because here the envelope is the
///   cost (per-token events repeat ~450 B of identity per fragment).
/// - `projection.events` — the folded semantic projection. Its events carry
///   `idx` values the client validates for strict ordering and bounds against
///   the snapshot cursor, and both the desktop and the client reject an empty
///   list, so the text is blanked and the event kept.
pub fn lean_replay_page(page: &mut Value, lean: bool) {
    if !lean {
        return;
    }
    // The trim removes events, so the page's own list no longer matches the
    // source range it covers. State how many events that range held *before*
    // the trim: a client that declared a trimmed feed still has to prove the
    // tail reached the pinned watermark, and counting what arrived cannot do
    // that once holes are expected. The count is what keeps that check exact
    // instead of relaxing it to "whatever arrived is enough".
    if let Some(count) = page.get("events").and_then(Value::as_array).map(Vec::len) {
        if page.get("rawEvents").is_none() {
            page["rawEvents"] = json!(count);
        }
    }
    if let Some(events) = page.get_mut("events").and_then(Value::as_array_mut) {
        events.retain_mut(|event| {
            let Some(event_type) = event["type"].as_str().map(str::to_owned) else {
                return true;
            };
            let Some(data) = event["data"].as_str().map(str::to_owned) else {
                return true;
            };
            match lean_event_data(&event_type, &data) {
                None => false,
                Some(Cow::Borrowed(_)) => true,
                Some(Cow::Owned(lean)) => {
                    event["data"] = Value::String(lean);
                    true
                }
            }
        });
    }
    if let Some(events) = page
        .pointer_mut("/projection/events")
        .and_then(Value::as_array_mut)
    {
        for event in events {
            let kind = event["type"].as_str().unwrap_or_default().to_owned();
            if is_dropped(&kind) {
                blank_folded_text(event);
                continue;
            }
            // The same trim the live lane applies, for the same reason: the
            // projection is the same run read once instead of token by token,
            // so carrying what the stream drops makes the first page heavier
            // than the run it stands in for. A `tool_end` keeps its outcome
            // fields and loses the captured text no reader renders (the legacy
            // shape keeps even that — the text is its only outcome signal); a
            // `tool_start` keeps the label its row is drawn from and loses the
            // bodies the row fetches when opened.
            //
            // Nothing is removed from the array: a dropped event is blanked in
            // place, because the projection's length and `idx` sequence are
            // what the client validates it against.
            let Some(data) = event["data"].as_str().map(str::to_owned) else {
                continue;
            };
            match lean_event_data(&kind, &data) {
                None => blank_folded_text(event),
                Some(Cow::Borrowed(_)) => {}
                Some(Cow::Owned(trimmed)) => event["data"] = Value::String(trimmed),
            }
        }
    }
}

/// Trim one history page's `entries` array for the lean feed.
///
/// A history page has a different shape from the live lane — entries holding
/// blocks rather than per-token events — but the same payloads dominate it,
/// measured on the three heaviest sessions:
///
/// | Trim | Share of the page |
/// | --- | --- |
/// | reasoning body | 25.6-32.2% |
/// | tool-result body | 22.0-26.5% |
/// | tool-call arguments | 12.3-17.8% (of which shell commands are most) |
/// | shell facts in `metadata` (`attempts[].output`, `command`, `cwd`) | 37-42% of what the three above leave behind |
/// | block `provider_metadata` | 1.77 MB of one 5.22 MB first page (measured 2026-11-13) |
///
/// Each is unread rather than merely unrendered, which is what makes this a
/// removal:
///
/// - `targetFromArgs` derives a **file** row's text from `path`/`file_path`/
///   `filePath` and never reads any other argument key, so keeping exactly
///   those three is behaviour-preserving for read/write/edit.
/// - A **shell** row's text is its `command`, and the row shows no text until
///   it is opened — a tap fetches the arguments back by identity
///   (`get_tool_call_args`) and caches them, so the whole `arguments` object
///   goes. The page carries the call's `toolCallId` (and its entry's `runId`),
///   which is all the fetch needs; no marker field is added, because "no
///   `arguments`" is exactly the state that means "ask for them".
/// - `foldToolEntry` reads a result block's `toolCallId` and `isError` and
///   nothing else.
/// - A reasoning block's body is only ever rendered when the row is expanded,
///   and opening it fetches the text back (`get_reasoning`) by the block's
///   index in the run. The block itself stays, so the row appears and opens.
/// - A shell entry repeats its output and its command in `metadata`: see
///   [`narrow_shell_result`].
/// - A block's `provider_metadata` is provider bookkeeping, not display: it is
///   what the provider needs to *re-send* a turn (a thinking signature, a cache
///   hint), and the agent keeps its own copy in the session store. The one
///   occurrence of the name anywhere in the front ends is the type declaration
///   `providerMetadata?: unknown` in
///   `packages/thread-projection/src/events.ts` — nothing reads it — and the
///   Rust renderers never mention it at all (`git grep provider_metadata --
///   host/src desktop/src-tauri/src tui/src` is empty). Removing it changes no
///   row, no block and no label.
///
/// Nothing here adds, removes or reorders an entry or a block: entries keep their
/// identity and count, so the page's `nextOffset`/`hasMore`/flush-cursor logic
/// and the client's gap-fill are unaffected. Only field payload shrinks.
pub fn lean_entries(entries: &mut Value) {
    let Some(entries) = entries.as_array_mut() else {
        return;
    };
    for entry in entries {
        if let Some(blocks) = entry.get_mut("blocks").and_then(Value::as_array_mut) {
            for block in blocks {
                // First, because every arm below may `continue`: the field is
                // bookkeeping on every block kind, not on the ones this match
                // happens to reshape.
                if let Some(fields) = block.as_object_mut() {
                    fields.remove("provider_metadata");
                }
                match block["kind"].as_str().unwrap_or_default() {
                    // The body goes; the block stays, so the row still appears.
                    "reasoning" => {
                        if let Some(fields) = block.as_object_mut() {
                            fields.remove("text");
                        }
                    }
                    "tool_result" => {
                        if let Some(fields) = block.as_object_mut() {
                            fields.remove("text");
                        }
                    }
                    "tool_call" => {
                        // Only the keys this row's label is read from survive; every
                        // other name (shell, and any tool this client has never
                        // heard of — it renders those as shell) loses the whole key,
                        // because the client fetches a shell-family row's command by
                        // its identity when the row is opened. `fusion` is a
                        // modelled kind whose label is neither: see
                        // `LABEL_ARGUMENT_KEYS`.
                        let keeps_label = matches!(
                            block["name"].as_str(),
                            Some("read" | "view_image" | "write" | "edit" | "fusion")
                        );
                        let Some(fields) = block.as_object_mut() else {
                            continue;
                        };
                        if !keeps_label {
                            fields.remove("arguments");
                            continue;
                        }
                        let Some(arguments) = fields.get_mut("arguments") else {
                            continue;
                        };
                        // A non-object argument list (a model that emitted the call
                        // as JSON text) is not ours to reshape.
                        if let Some(arguments) = arguments.as_object_mut() {
                            arguments.retain(|key, _| LABEL_ARGUMENT_KEYS.contains(&key.as_str()));
                        }
                    }
                    // Every other block kind is forwarded verbatim, so a future
                    // vocabulary the client renders is never silently reshaped.
                    _ => {}
                }
            }
        }
        // A shell entry's output and command ride a second time in `metadata`,
        // outside the blocks the loop above already trimmed — and so does the
        // cwd, under a name no client reads.
        narrow_shell_result(entry);
        narrow_execution_cwd(entry);
    }
}

/// Drop `metadata.execution_cwd` for a lean page.
///
/// No client reads it: the two metadata keys any client touches are
/// `attachments` (a user message's files) and `shell_result` (a tool row's
/// status), and every other entry field reaches the UI through `blocks`, `run`,
/// `usage` or `checkpoint`. A nine-command exchange costs 3,180 bytes of it on
/// the measured page, which is 5% of what the trim leaves behind.
fn narrow_execution_cwd(entry: &mut Value) {
    if let Some(metadata) = entry.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata.remove("execution_cwd");
    }
}

/// Trim the shell facts a lean client never reads.
///
/// A finished shell call appears twice on one entry: the tool-result block's
/// `text` carries the captured output, and `metadata.shell_result.attempts[]`
/// carries it again per attempt. The block's copy is dropped above; this is the
/// second one, and on a real three-exchange page it was the **largest single
/// survivor of the trim** — 39,280 of the 116,102 bytes that remained, with the
/// historical `command` (9,459) and `cwd` (1,170) beside it the same duplication
/// in miniature. Commands now belong only to tool-call arguments; old copies
/// are removed on this boundary. The cwd remains a required string.
///
/// The values are emptied rather than removed. The client validates this
/// envelope and then reads only facts out of it (`status`, `exit_code`,
/// `is_error`, `attempts[].{status,exit_code,duration_ms}` — what decides a tool
/// row's status line). A missing string fails that validation in
/// `shellResult()` (`packages/thread-projection/src/shellResult.ts`), which
/// would silently fall the row back to `isError`-only; an empty one keeps the
/// envelope valid and the facts intact.
///
/// What is left is mostly the envelope's own *names*: an ordinary result is 257
/// bytes once the bodies are gone, of which the facts are about 40. On the
/// measured page that was 10,031 of the 64,316 bytes left — the largest item
/// after the trim, for something neither client renders. So the whole envelope
/// goes when it cannot change the row, which the client's own rule decides: a
/// present envelope sets `failed`/`completed` from `is_error`, and an absent one
/// falls back to the result block's `isError`. They agree exactly when neither
/// says failed, so that is the case the page no longer carries.
fn narrow_shell_result(entry: &mut Value) {
    // Everything the decision needs is read through a shared borrow: the trim
    // below takes the mutable one, and both cannot overlap.
    let decides = {
        let Some(facts) = entry
            .get("metadata")
            .and_then(|metadata| metadata.get("shell_result"))
            .and_then(Value::as_object)
        else {
            return;
        };
        // Only a result this trim can identify is reshaped: a shape from a newer
        // or older agent is forwarded byte-for-byte rather than emptied into
        // something the client's validator would reject.
        if !facts.get("status").is_some_and(Value::is_string) {
            return;
        }
        shell_facts_decide_the_row(facts, entry.get("blocks"))
    };
    let Some(metadata) = entry.get_mut("metadata").and_then(Value::as_object_mut) else {
        return;
    };
    if !decides {
        metadata.remove("shell_result");
        return;
    }
    let Some(facts) = metadata
        .get_mut("shell_result")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    facts.remove("command");
    if facts.get("cwd").is_some_and(Value::is_string) {
        facts.insert("cwd".to_owned(), Value::String(String::new()));
    }
    let attempts = facts.get_mut("attempts").and_then(Value::as_array_mut);
    for attempt in attempts.into_iter().flatten() {
        let Some(attempt) = attempt.as_object_mut() else {
            continue;
        };
        if attempt.get("output").is_some_and(Value::is_string) {
            attempt.insert("output".to_owned(), Value::String(String::new()));
        }
    }
}

/// Whether this envelope is the thing that decides the row's status.
///
/// `foldToolEntry` (`packages/thread-projection/src/projection.ts`) reads
/// `facts.is_error ? failed : completed` when the envelope is present and
/// `block.isError ? failed` when it is not, and a tool row starts at
/// `completed`. So the two paths agree unless one of them says failed — and
/// only in that case is the envelope worth its bytes. `is_soft_fail` is not
/// consulted by the client, so it does not qualify on its own.
fn shell_facts_decide_the_row(
    facts: &serde_json::Map<String, Value>,
    blocks: Option<&Value>,
) -> bool {
    let failed = |value: Option<&Value>| value == Some(&Value::Bool(true));
    failed(facts.get("is_error"))
        || blocks
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|block| block["kind"] == "tool_result" && failed(block.get("isError")))
}

/// The argument keys a tool row's label is derived from, mirroring the client's
/// `targetFromArgs` (`packages/thread-projection/src/group.ts`): a path for the
/// file kinds, the question for a `fusion` consultation. A shell row's
/// `command` is fetched on demand instead — see `lean_entries`.
const LABEL_ARGUMENT_KEYS: [&str; 4] = ["path", "file_path", "filePath", "question"];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn features(declared: &[&str]) -> Vec<String> {
        declared.iter().map(|f| (*f).to_string()).collect()
    }

    #[test]
    fn only_an_explicit_declaration_enables_the_feed() {
        assert!(feature_declared(&features(&["lean_events_v1"])));
        assert!(feature_declared(&features(&[
            "event_coalescing_v1",
            "lean_events_v1"
        ])));
        assert!(!feature_declared(&features(&[])));
        assert!(!feature_declared(&features(&["event_coalescing_v1"])));
        // Not a prefix match: a near-miss name must not enable it.
        assert!(!feature_declared(&features(&["lean_events_v1_preview"])));
    }

    #[test]
    fn streamed_content_drops_and_decision_events_do_not() {
        for event_type in ["thinking_delta", "tool_delta", "toolcall_delta"] {
            assert!(
                lean_event_data(event_type, r#"{"text":"x"}"#).is_none(),
                "{event_type} streams content the phone does not render"
            );
        }
        for event_type in [
            "text_chunk",
            "tool_start",
            "thinking_start",
            "thinking_end",
            "agent_start",
            "agent_end",
            "usage",
            "error",
        ] {
            let data = r#"{"text":"kept"}"#;
            assert_eq!(
                lean_event_data(event_type, data).as_deref(),
                Some(data),
                "{event_type} must be forwarded byte-for-byte"
            );
        }
    }

    /// A `write`/`edit` announces its body on the live lane too, and the phone
    /// never renders it: the row's label is the path. Shell and read keep their
    /// arguments (the command *is* a shell row's label), and an unknown tool
    /// keeps everything, because nothing here knows what a future client reads.
    #[test]
    fn tool_start_drops_the_bodies_only_write_and_edit_carry() {
        let write = json!({
            "type": "tool_start",
            "phase": "execution",
            "tool_name": "write",
            "tool_id": "call_1",
            "tool_args": {"path": "/tmp/x.md", "content": "a".repeat(4096)},
        })
        .to_string();
        let lean: Value =
            serde_json::from_str(&lean_event_data("tool_start", &write).unwrap()).unwrap();
        assert_eq!(
            lean["tool_args"],
            json!({"path": "/tmp/x.md"}),
            "path survives"
        );
        assert_eq!(lean["tool_id"], json!("call_1"), "identity survives");
        assert_eq!(lean["phase"], json!("execution"));

        let edit = json!({
            "type": "tool_start",
            "tool_name": "edit",
            "tool_args": {"path": "a.ts", "oldText": "x", "newText": "y"},
        })
        .to_string();
        let lean: Value =
            serde_json::from_str(&lean_event_data("tool_start", &edit).unwrap()).unwrap();
        assert_eq!(lean["tool_args"], json!({"path": "a.ts"}));

        // The other argument spelling the client accepts for a path.
        let alias = json!({
            "type": "tool_start",
            "tool_name": "write",
            "tool_args": {"file_path": "b.ts", "content": "y"},
        })
        .to_string();
        let lean: Value =
            serde_json::from_str(&lean_event_data("tool_start", &alias).unwrap()).unwrap();
        assert_eq!(lean["tool_args"], json!({"file_path": "b.ts"}));

        // A shell row's whole argument list is its label, and the row fetches it
        // by identity when opened -- so it goes, exactly as the history page
        // drops it. The identity must survive, which is what the fetch answers by.
        let shell = json!({
            "type": "tool_start",
            "tool_name": "shell",
            "tool_id": "call_9",
            "tool_args": {"command": "ls -la", "timeout": 5000},
        })
        .to_string();
        let lean: Value =
            serde_json::from_str(&lean_event_data("tool_start", &shell).unwrap()).unwrap();
        assert!(
            lean.get("tool_args").is_none(),
            "a shell command is fetched on open, not streamed"
        );
        assert_eq!(
            lean["tool_id"],
            json!("call_9"),
            "the fetch needs the identity"
        );
        assert_eq!(lean["tool_name"], json!("shell"));

        // A shell event already without arguments is returned borrowed rather
        // than rewritten.
        let bare_shell =
            json!({"type": "tool_start", "tool_name": "shell", "tool_id": "c"}).to_string();
        let lean = lean_event_data("tool_start", &bare_shell).unwrap();
        assert!(
            matches!(lean, Cow::Borrowed(_)),
            "nothing to drop means no rewrite"
        );

        // `read`'s arguments are a path and two small numbers.
        let read = json!({
            "type": "tool_start",
            "tool_name": "read",
            "tool_args": {"path": "c.ts", "offset": 10, "limit": 20},
        })
        .to_string();
        assert_eq!(
            lean_event_data("tool_start", &read).unwrap().as_ref(),
            read.as_str()
        );

        // A tool this build does not know keeps its arguments.
        let unknown = json!({
            "type": "tool_start",
            "tool_name": "mcp__whatever",
            "tool_args": {"content": "keep me"},
        })
        .to_string();
        assert_eq!(
            lean_event_data("tool_start", &unknown).unwrap().as_ref(),
            unknown.as_str()
        );

        // The `input` phase goes entirely: it never carries arguments (measured
        // across six real runs: 1,608 input phases, none with arguments), so it
        // can only make an empty row appear earlier.
        let input = json!({
            "type": "tool_start",
            "phase": "input",
            "tool_name": "write",
            "tool_args": "",
        })
        .to_string();
        assert!(
            lean_event_data("tool_start", &input).is_none(),
            "the argument-less input phase goes entirely"
        );

        // The `execution` phase is the one that carries the label, so it stays.
        let execution = json!({
            "type": "tool_start",
            "phase": "execution",
            "tool_name": "write",
            "tool_args": {"path": "f.ts"},
        })
        .to_string();
        assert!(lean_event_data("tool_start", &execution).is_some());

        // A `tool_start` with no phase is not the input phase, so it is
        // forwarded rather than dropped: an unrecognised shape never vanishes.
        let phaseless = json!({"type": "tool_start", "tool_name": "shell"}).to_string();
        assert!(lean_event_data("tool_start", &phaseless).is_some());

        // A body-less `write` (already trimmed, or a shape that never had one)
        // is returned borrowed rather than rewritten.
        let bare =
            json!({"type": "tool_start", "tool_name": "write", "tool_args": {"path": "d.ts"}})
                .to_string();
        let lean = lean_event_data("tool_start", &bare).unwrap();
        assert!(
            matches!(lean, Cow::Borrowed(_)),
            "nothing to drop means no rewrite"
        );
    }

    /// A JSON *string* carrying the arguments is filtered too, and stays a
    /// string: the client parses either shape, so the lane must not change it.
    #[test]
    fn tool_start_filters_a_stringified_argument_object() {
        let data = json!({
            "type": "tool_start",
            "tool_name": "write",
            "tool_args": "{\"content\":\"big body\",\"path\":\"e.ts\"}",
        })
        .to_string();
        let lean: Value =
            serde_json::from_str(&lean_event_data("tool_start", &data).unwrap()).unwrap();
        let args: Value = serde_json::from_str(lean["tool_args"].as_str().unwrap()).unwrap();
        assert_eq!(args, json!({"path": "e.ts"}));
    }

    /// The phone sums one counter out of a usage event into the settled reply's
    /// footer; the rest of the provider's report is read by nobody on this lane.
    #[test]
    fn usage_keeps_only_the_counter_a_client_reads() {
        let data = json!({
            "type": "usage",
            "stopReason": "tool_calls",
            "usage": {
                "prompt_tokens": 8079,
                "completion_tokens": 276,
                "total_tokens": 8355,
                "cache_read_tokens": 3584,
                "reasoning_tokens": 182,
                "credit_cost": 0.01134136,
            },
        })
        .to_string();
        let lean: Value = serde_json::from_str(&lean_event_data("usage", &data).unwrap()).unwrap();
        assert_eq!(lean["usage"], json!({"completion_tokens": 276}));
        assert!(lean.get("stopReason").is_none());

        // The alias the client also reads, and a payload that already carries
        // only what is needed (returned borrowed, not rewritten).
        let alias = json!({"type": "usage", "usage": {"output_tokens": 5}}).to_string();
        let lean = lean_event_data("usage", &alias).unwrap();
        assert_eq!(lean.as_ref(), alias.as_str());

        // A usage event with no `usage` object is not this function's business.
        let flat = json!({"type": "usage", "completion_tokens": 7}).to_string();
        assert_eq!(
            lean_event_data("usage", &flat).unwrap().as_ref(),
            flat.as_str()
        );
    }

    /// The tool row's outcome must survive: dropping the captured output is only
    /// safe because these fields replace the `[exit: N]` footer the text used to
    /// carry, and because `target_path` is the row's target on a result event.
    /// The lean envelope keeps the keys a subscriber reads and nothing else.
    /// Every dropped key is recoverable from the agent's own event stream, so
    /// the lane stays a projection rather than the only copy.
    ///
    /// `sessionId` is the one kept key that is *not* about what the phone reads:
    /// it is kept because the `state.events` mirror's subject names no
    /// conversation while the body on it is the very same body, so on that lane
    /// the envelope is the only place the conversation can be named.
    #[test]
    fn lean_event_body_keeps_only_the_keys_a_subscriber_reads() {
        let mut body = json!({
            "schemaVersion": 2,
            "sessionId": "s-1",
            "type": "tool_end",
            "data": "{\"tool_id\":\"c1\"}",
            "runId": "r-1",
            "idx": 42,
            "epoch": 1,
            "eventId": "s-1:r-1:1:42",
            "timestamp": "2026-01-01T00:00:00+00:00",
            "sessionIdx": -1,
            "runSequence": 3,
        });
        lean_event_body(&mut body);
        assert_eq!(
            body,
            json!({
                "sessionId": "s-1",
                "type": "tool_end",
                "data": "{\"tool_id\":\"c1\"}",
                "runId": "r-1",
                "idx": 42,
            })
        );

        // The coalescer's merge marker must survive: the client reads it to know
        // `idx` ends a range instead of stepping by one.
        let mut merged = json!({
            "sessionId": "s-1",
            "type": "text_chunk",
            "data": "{}",
            "runId": "r-1",
            "idx": 50,
            "coalescedCount": 7,
            "eventId": "s-1:r-1:1:50",
        });
        lean_event_body(&mut merged);
        assert_eq!(merged["coalescedCount"], json!(7));
        assert!(merged.get("eventId").is_none());

        // A non-object body is left alone rather than replaced.
        let mut scalar = json!("not an object");
        lean_event_body(&mut scalar);
        assert_eq!(scalar, json!("not an object"));
    }

    #[test]
    fn tool_end_keeps_its_outcome_and_identity() {
        let data = json!({
            "type": "tool_end",
            "tool_id": "call_1",
            "tool_name": "shell",
            "text": "a\nb\nc\n[exit: 3]",
            "exit_code": 3,
            "is_soft_fail": false,
            "target_path": "/tmp/x",
            "error": "boom",
        })
        .to_string();
        let lean: Value =
            serde_json::from_str(&lean_event_data("tool_end", &data).unwrap()).unwrap();
        assert!(lean.get("text").is_none(), "the output itself is dropped");
        assert_eq!(lean["exit_code"], json!(3));
        assert_eq!(lean["is_soft_fail"], json!(false));
        assert_eq!(lean["target_path"], json!("/tmp/x"));
        assert_eq!(lean["error"], json!("boom"));
        assert_eq!(lean["tool_id"], json!("call_1"));

        // `result` is the other spelling the client accepts for the same field.
        let alt = json!({"type": "tool_result", "result": "out", "exit_code": 1}).to_string();
        let lean: Value =
            serde_json::from_str(&lean_event_data("tool_result", &alt).unwrap()).unwrap();
        assert!(lean.get("result").is_none(), "the output field is dropped");
        assert_eq!(lean["exit_code"], json!(1));
    }

    /// The legacy shape: an agent older than `tool_end_semantics` leaves only
    /// the `[exit: N]` footer in the output. Keeping it is what stops a failed
    /// command from reading as completed on the lean feed.
    #[test]
    fn legacy_shell_outcome_keeps_the_footer_that_is_its_only_signal() {
        let failing = json!({
            "type": "tool_end",
            "tool_id": "call_1",
            "tool_name": "shell",
            "text": "ls: cannot access '/nope': No such file\n\n[exit: 2]",
        })
        .to_string();
        let lean = lean_event_data("tool_end", &failing).unwrap();
        assert!(
            lean.contains("[exit: 2]"),
            "the only failure signal must survive: {lean}"
        );

        // A soft failure keeps it too: the client needs the code to apply its own
        // exemption (`grep` exit 1 is a no-match, not an error).
        let soft = json!({
            "type": "tool_end",
            "tool_name": "shell",
            "text": "0\n[exit: 1]",
        })
        .to_string();
        assert!(lean_event_data("tool_end", &soft)
            .unwrap()
            .contains("[exit: 1]"));

        // `result` is the other spelling the client reads the same way.
        let aliased = json!({
            "type": "tool_result",
            "tool_name": "shell",
            "result": "x\n[exit: 4]",
        })
        .to_string();
        assert!(lean_event_data("tool_result", &aliased)
            .unwrap()
            .contains("[exit: 4]"));

        // A successful legacy result has nothing to report, so its output goes.
        let succeeded = json!({
            "type": "tool_end",
            "tool_name": "shell",
            "text": "hi\n[exit: 0]",
        })
        .to_string();
        assert!(
            !lean_event_data("tool_end", &succeeded)
                .unwrap()
                .contains("[exit: 0]"),
            "a successful legacy result still drops its output"
        );

        // Every other shape drops the output: a structured outcome replaces the
        // footer, and a non-shell tool cannot report an outcome this way.
        for shape in [
            json!({"type": "tool_end", "tool_name": "shell", "text": "x\n[exit: 2]", "exit_code": 2}),
            json!({"type": "tool_end", "tool_name": "shell", "text": "x\n[exit: 2]", "exitCode": 2}),
            json!({"type": "tool_result", "tool_name": "read", "text": "body\n[exit: 2]"}),
            json!({"type": "tool_end", "tool_name": "shell", "text": "[exit: 2]\nmore"}),
        ] {
            let data = shape.to_string();
            let lean = lean_event_data("tool_end", &data).unwrap();
            assert!(
                !lean.contains("[exit: 2]") && !lean.contains("body"),
                "this shape keeps its structured outcome, not the text: {lean}"
            );
        }
    }

    #[test]
    fn unparsable_and_unexpected_shapes_are_forwarded() {
        // A truncated/oversized payload marker, or any non-object data, must not
        // be reshaped into something the client cannot read.
        assert_eq!(
            lean_event_data("tool_end", "not json").as_deref(),
            Some("not json")
        );
        assert_eq!(
            lean_event_data("tool_end", r#"["array"]"#).as_deref(),
            Some(r#"["array"]"#)
        );
        assert_eq!(
            lean_event_data("run_snapshot", "\u{0}").as_deref(),
            Some("\u{0}")
        );
    }

    #[test]
    fn run_snapshot_drops_only_the_folded_events() {
        let data = json!({
            "snapshotEvents": [{"type": "thinking_delta", "data": "{\"text\":\"long\"}"}],
            "snapshotCursor": 42,
        })
        .to_string();
        let lean: Value =
            serde_json::from_str(&lean_event_data("run_snapshot", &data).unwrap()).unwrap();
        assert!(lean.get("snapshotEvents").is_none());
        assert_eq!(lean["snapshotCursor"], json!(42));
    }

    /// Raw page events are dropped (the envelope is the cost), while the folded
    /// projection keeps its events with blanked text (the client validates them).
    #[test]
    fn replay_page_trims_each_shape_the_way_its_consumer_requires() {
        let mut page = json!({
            "runId": "r1",
            "watermark": 30,
            "nextSinceIdx": 30,
            "events": [
                {"type": "thinking_delta", "data": json!({"text": "think"}).to_string(), "idx": 10},
                {"type": "tool_start", "data": json!({"tool_args": {"path": "/a"}}).to_string(), "idx": 20},
                {"type": "tool_delta", "data": json!({"text": "/a", "tool_id": "c1"}).to_string(), "idx": 25},
                {"type": "tool_end", "data": json!({"text": "out", "exit_code": 1}).to_string(), "idx": 30},
            ],
            "projection": {"cursor": 30, "events": [
                {"type": "thinking_delta", "data": json!({"text": "think"}).to_string(), "idx": 10},
                {"type": "tool_end", "data": json!({"text": "out", "exit_code": 1}).to_string(), "idx": 30},
            ]},
        });
        lean_replay_page(&mut page, true);

        let events = page["events"].as_array().unwrap();
        let types: Vec<&str> = events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect();
        assert_eq!(types, vec!["tool_start", "tool_end"]);
        // The cursor contract is untouched by the trim.
        assert_eq!(page["nextSinceIdx"], json!(30));
        assert_eq!(page["watermark"], json!(30));
        // …and the client is told how many source events the range held, so its
        // "did this tail reach the watermark" check stays exact even though two
        // of the four were dropped. Without this the client counts arrivals and
        // rejects every trimmed tail (`replay_prefix_invalid`), which is what
        // pinned the phone in a retry loop.
        assert_eq!(page["rawEvents"], json!(4));

        let folded = page["projection"]["events"].as_array().unwrap();
        assert_eq!(folded.len(), 2, "the folded list keeps its length and idx");
        assert_eq!(folded[0]["idx"], json!(10));
        let blanked: Value = serde_json::from_str(folded[0]["data"].as_str().unwrap()).unwrap();
        assert_eq!(blanked["text"], json!(""));
        // Non-delta folded events are trimmed the way the live lane trims them,
        // not left whole: the captured output goes, the outcome stays, and the
        // array keeps its length and idx (the client validates against those).
        let tool_end: Value = serde_json::from_str(folded[1]["data"].as_str().unwrap()).unwrap();
        assert!(tool_end.get("text").is_none(), "{tool_end}");
        assert_eq!(tool_end["exit_code"], json!(1));
    }

    #[test]
    fn replay_page_is_untouched_when_the_client_did_not_declare() {
        let before = json!({
            "events": [{"type": "thinking_delta", "data": json!({"text": "think"}).to_string(), "idx": 1}],
        });
        let mut page = before.clone();
        lean_replay_page(&mut page, false);
        assert_eq!(page, before);
        // A peer that does not trim must not be told to expect holes: its events
        // are one per index, and the strict client check is what proves it.
        assert!(page.get("rawEvents").is_none());
    }

    /// The three trims, on the shapes a real page carries.
    #[test]
    fn lean_entries_trims_the_three_unread_payloads() {
        let mut entries = json!([
            {
                "id": "a1",
                "kind": "assistant",
                "role": "assistant",
                "createdAtMs": 1,
                "blocks": [
                    {"kind": "reasoning", "text": "a long private monologue"},
                    {"kind": "text", "text": "visible answer"},
                    {"kind": "tool_call", "name": "write", "toolCallId": "c1",
                     "arguments": {"path": "/tmp/a", "content": "x".repeat(2000)}},
                    {"kind": "tool_call", "name": "shell", "toolCallId": "c2",
                     "arguments": {"command": "rm -rf build", "timeout": 30}},
                ],
            },
            {
                "id": "t1",
                "kind": "tool",
                "role": "tool",
                "createdAtMs": 2,
                "blocks": [
                    {"kind": "tool_result", "toolCallId": "c1", "text": "y".repeat(2000)},
                ],
            },
        ]);
        lean_entries(&mut entries);

        let blocks = entries[0]["blocks"].as_array().unwrap();
        // The reasoning block survives with no body, so the row still appears.
        assert_eq!(blocks[0]["kind"], json!("reasoning"));
        assert!(blocks[0].get("text").is_none(), "reasoning body is dropped");
        // Visible text is untouched.
        assert_eq!(blocks[1]["text"], json!("visible answer"));
        // A file row keeps exactly the keys its target can be read from.
        assert_eq!(blocks[2]["arguments"], json!({"path": "/tmp/a"}));
        assert_eq!(blocks[2]["toolCallId"], json!("c1"));
        // A shell row keeps its identity and loses the whole argument object:
        // the command is fetched when the row is opened, and the row's absence
        // of arguments is exactly the signal that it can be.
        assert_eq!(blocks[3]["toolCallId"], json!("c2"));
        assert!(
            blocks[3].get("arguments").is_none(),
            "a shell call's arguments ride the lazy fetch, not the page"
        );
        // The result block keeps its identity and loses its body.
        let result = &entries[1]["blocks"][0];
        assert_eq!(result["toolCallId"], json!("c1"));
        assert!(result.get("text").is_none(), "tool output is dropped");
    }

    /// Entry identity and count are what the page's cursor arithmetic depends
    /// on, so the trim must not touch them.
    #[test]
    fn lean_entries_preserves_entry_and_block_counts() {
        let mut entries = json!([
            {"id": "e1", "kind": "user", "role": "user", "createdAtMs": 1,
             "blocks": [{"kind": "text", "text": "q"}]},
            {"id": "e2", "kind": "assistant", "role": "assistant", "createdAtMs": 2,
             "blocks": [{"kind": "reasoning", "text": "t"}, {"kind": "text", "text": "a"}]},
            {"id": "e3", "kind": "tool", "role": "tool", "createdAtMs": 3, "blocks": []},
        ]);
        let before = entries.clone();
        lean_entries(&mut entries);
        let ids = |value: &Value| {
            value
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["id"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(&entries),
            ids(&before),
            "entries keep identity and order"
        );
        for (after, original) in entries
            .as_array()
            .unwrap()
            .iter()
            .zip(before.as_array().unwrap())
        {
            assert_eq!(
                after["blocks"].as_array().unwrap().len(),
                original["blocks"].as_array().unwrap().len(),
                "blocks are never added or removed"
            );
            assert_eq!(after["createdAtMs"], original["createdAtMs"]);
        }
    }

    /// A `fusion` consultation's only label is its question, so a lean *history*
    /// page must keep it: the lean *live* lane already does (fusion is in neither
    /// `BODY_BEARING_TOOLS` nor `FETCHED_LABEL_TOOLS`), and a call that lost it
    /// here would render as the bare word `fusion` until the row was opened.
    #[test]
    fn lean_entries_keeps_a_fusion_question() {
        let question = "Which storage engine should the ledger use?";
        let mut entries = json!([{"id": "a1", "kind": "assistant", "role": "assistant",
            "createdAtMs": 1, "blocks": [
            {"kind": "tool_call", "name": "fusion", "toolCallId": "c9",
             "arguments": {"question": question, "context": "c".repeat(2000)}},
        ]}]);
        lean_entries(&mut entries);
        let block = &entries[0]["blocks"][0];
        assert_eq!(block["toolCallId"], json!("c9"));
        assert_eq!(block["arguments"], json!({"question": question}));
    }

    /// Fail closed on anything unrecognized: an argument list that is not an
    /// object, blocks that are not an array, and block kinds this code has never
    /// heard of all pass through untouched.
    #[test]
    fn lean_entries_leaves_unrecognized_shapes_alone() {
        for kind in ["text", "image", "future_kind"] {
            let block = json!({"kind": kind, "text": "kept", "data": {"x": 1}});
            let mut entries = json!([{"id": "e", "kind": "assistant", "blocks": [block]}]);
            let before = entries.clone();
            lean_entries(&mut entries);
            assert_eq!(entries, before, "{kind} must be forwarded verbatim");
        }
        // A string argument list on a file tool (a model that emitted the call
        // as JSON text) is not ours to reshape.
        let mut entries = json!([{"id": "e", "kind": "assistant",
            "blocks": [{"kind": "tool_call", "name": "read", "arguments": "{\"path\":\"/a\"}"}]}]);
        let before = entries.clone();
        lean_entries(&mut entries);
        assert_eq!(entries, before);
        // Not an array at all: no panic.
        let mut not_entries = json!({"entries": {"nope": true}});
        let before = not_entries.clone();
        lean_entries(&mut not_entries["entries"]);
        assert_eq!(not_entries, before);
    }

    /// The two rules split by tool name, and the client reads a file row's path
    /// from the page while a shell row fetches its command on demand — so a trim
    /// can never strand a target the client could have shown directly.
    #[test]
    fn a_trimmed_argument_list_keeps_only_what_each_row_label_reads() {
        // File kinds: the path keys survive, every other argument goes.
        for (name, arguments, expected) in [
            (
                "read",
                json!({"path": "/a/b", "offset": 5, "limit": 10}),
                json!({"path": "/a/b"}),
            ),
            (
                "write",
                json!({"file_path": "/a/b", "content": "body"}),
                json!({"file_path": "/a/b"}),
            ),
            (
                "edit",
                json!({"filePath": "/a/b", "command": "not read", "edits": []}),
                json!({"filePath": "/a/b"}),
            ),
            // A fusion consultation is a modelled kind
            // (`packages/thread-projection/src/group.ts`), and its row is
            // labelled by `args.question` — not by a path or a command.
            (
                "fusion",
                json!({"question": "Which engine?", "context": "a".repeat(2000)}),
                json!({"question": "Which engine?"}),
            ),
        ] {
            let mut entries = json!([{"id": "e", "kind": "assistant", "blocks": [
                {"kind": "tool_call", "name": name, "toolCallId": "c", "arguments": arguments},
            ]}]);
            lean_entries(&mut entries);
            assert_eq!(
                entries[0]["blocks"][0]["arguments"], expected,
                "{name} must keep exactly the path a target can come from"
            );
        }
        // Shell, and any name the client has never seen (it renders those as
        // shell too): the whole key goes, identity stays for the lazy fetch.
        for (name, arguments) in [
            ("shell", json!({"command": "ls -la", "timeout": 30})),
            ("future_tool", json!({"command": "do", "secret": "s"})),
            ("future_query_tool", json!({"query": "s"})),
        ] {
            let mut entries = json!([{"id": "e", "kind": "assistant", "blocks": [
                {"kind": "tool_call", "name": name, "toolCallId": "c", "arguments": arguments},
            ]}]);
            lean_entries(&mut entries);
            let block = &entries[0]["blocks"][0];
            assert!(
                block.get("arguments").is_none(),
                "{name} must lose its arguments; the row fetches them on open"
            );
            assert_eq!(block["toolCallId"], json!("c"));
        }
        // A tool name the agent reports but the client's `asToolKind` has no
        // file kind for keeps the same rule even with no name at all.
        let mut entries = json!([{"id": "e", "kind": "assistant", "blocks": [
            {"kind": "tool_call", "toolCallId": "c", "arguments": {"command": "x"}},
        ]}]);
        lean_entries(&mut entries);
        assert!(entries[0]["blocks"][0].get("arguments").is_none());
    }

    /// The outcome shape the agent writes today, which a render history
    /// fixture has to carry: a recorded failure says `isError: true` (the only
    /// failure signal a trimmed history row keeps) and nothing says the
    /// uninformative `false` (#849 stops emitting it). `lean_entries` forwards
    /// the flag untouched, so the full page and the derived lean page are both
    /// checked — a fixture that regressed to the pre-#848/#849 shape would
    /// make the render scenario pass against a payload the phone never gets.
    fn assert_recorded_tool_outcomes(entries: &Value) {
        let mut failures = 0;
        for block in entries
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|entry| entry["blocks"].as_array().into_iter().flatten())
        {
            if block["kind"] != "tool_result" {
                continue;
            }
            match block.get("isError").and_then(Value::as_bool) {
                Some(true) => failures += 1,
                Some(false) => panic!("a history result must not send isError: false: {block}"),
                None => {}
            }
        }
        assert!(
            failures > 0,
            "the render fixture must keep a recorded failure for the render checks"
        );
    }

    /// Derive the mobile render fixtures' lean pages from their full-feed
    /// counterparts **through the shipping trims**.
    ///
    /// Driven by `scripts/screenshots/gen-lean-render-fixtures.mjs`, which writes
    /// the full-feed fixture files (the wire shapes `rpc/prompt_helpers.rs` and
    /// the history relay produce) and then runs this test. The lean files are the
    /// output of [`lean_event_data`] / [`lean_entries`] themselves, so a render
    /// capture cannot quietly test a hand-trimmed paraphrase of the wire: if a
    /// trim changes, regenerating the fixtures changes what the phone is fed.
    ///
    /// The assertions below are the point of that claim — a generation run that
    /// silently produced an untrimmed file would make every render check vacuous.
    #[test]
    #[ignore = "fixture generation: needs LEAN_RENDER_FIXTURES"]
    fn generate_render_fixtures() {
        let dir = std::env::var("LEAN_RENDER_FIXTURES").expect("LEAN_RENDER_FIXTURES");
        derive_render_fixtures(std::path::Path::new(&dir));
    }

    /// The derivation itself, split from the env gate above so it also runs in
    /// the ordinary suite (against a fixture a test owns) — the mjs script that
    /// drives the generation supplies the real full-feed files, but the code
    /// that derives the lean ones is the shipping trim either way.
    fn derive_render_fixtures(dir: &std::path::Path) {
        for (input, output) in [
            (
                "render-full-lane-events.json",
                "render-lean-lane-events.json",
            ),
            (
                "render-full-lane-mid-events.json",
                "render-lean-lane-mid-events.json",
            ),
        ] {
            // The live lane: one event at a time, exactly like `publish_event`.
            let raw = std::fs::read_to_string(dir.join(input)).expect("full lane events readable");
            let full: Value = serde_json::from_str(&raw).expect("full lane events json");
            let mut lean_events = Vec::new();
            for event in full.as_array().expect("events array") {
                let event_type = event["type"].as_str().unwrap_or_default().to_string();
                let data = event["data"].as_str().unwrap_or_default().to_string();
                let Some(rewritten) = lean_event_data(&event_type, &data) else {
                    continue;
                };
                let mut copy = event.clone();
                if let Cow::Owned(trimmed) = rewritten {
                    copy["data"] = Value::String(trimmed);
                }
                // Same envelope the publisher sends: a fixture that kept keys
                // production drops would verify the client against a payload the
                // phone never receives.
                lean_event_body(&mut copy);
                lean_events.push(copy);
            }
            assert!(
                !lean_events.is_empty(),
                "{input} produced an empty lean lane"
            );
            for event in &lean_events {
                let event_type = event["type"].as_str().unwrap_or_default();
                assert!(
                    !is_dropped(event_type),
                    "{event_type} is streamed-only content and must not survive {input}"
                );
                for key in event.as_object().into_iter().flatten().map(|(key, _)| key) {
                    assert!(
                        EVENT_BODY_KEYS.contains(&key.as_str()),
                        "{input}: the lean envelope must not carry {key}"
                    );
                }
            }
            std::fs::write(
                dir.join(output),
                serde_json::to_string_pretty(&Value::Array(lean_events)).expect("serializes"),
            )
            .expect("lean lane events writable");
        }

        let raw = std::fs::read_to_string(dir.join("render-lean-lane-events.json"))
            .expect("lean lane events readable");
        let lean_lane: Value = serde_json::from_str(&raw).expect("lean lane events json");
        let lean_events = lean_lane.as_array().expect("events array");

        // The history page: an in-place trim of the entries array, exactly like
        // `history.rs` does for a page it is about to relay.
        let raw = std::fs::read_to_string(dir.join("render-full-history-entries.json"))
            .expect("full history entries readable");
        let mut lean_entries_value: Value =
            serde_json::from_str(&raw).expect("full history entries json");
        assert_recorded_tool_outcomes(&lean_entries_value);
        lean_entries(&mut lean_entries_value);
        assert_recorded_tool_outcomes(&lean_entries_value);

        // Self-checks: the generated lean files must actually be lean, and must
        // still carry what the phone reads instead.
        for event in lean_events {
            let event_type = event["type"].as_str().unwrap_or_default();
            if event_type == "tool_end" || event_type == "tool_result" {
                let data: Value = serde_json::from_str(event["data"].as_str().unwrap_or("{}"))
                    .expect("tool event data json");
                // The output is dropped everywhere except the legacy shell shape,
                // where the `[exit: N]` footer is the client's only outcome. So a
                // fixture that still has one has to be that shape, and has to
                // justify it by carrying the footer it exists for.
                let kept: Vec<&str> = ["text", "result"]
                    .iter()
                    .filter_map(|key| data.get(*key).and_then(Value::as_str))
                    .collect();
                if !kept.is_empty() {
                    assert_eq!(
                        data.get("tool_name").and_then(Value::as_str),
                        Some("shell"),
                        "tool output may only survive as a legacy shell result"
                    );
                    assert!(
                        data.get("exit_code").is_none() && data.get("exitCode").is_none(),
                        "a surviving output has no structured outcome to read instead"
                    );
                    assert!(
                        kept.iter().any(|output| has_non_zero_exit_footer(output)),
                        "a surviving output must end with the non-zero exit footer"
                    );
                }
            }
        }
        for entry in lean_entries_value.as_array().expect("entries array") {
            for block in entry["blocks"].as_array().into_iter().flatten() {
                match block["kind"].as_str().unwrap_or_default() {
                    "reasoning" => assert!(
                        block.get("text").is_none(),
                        "a lean reasoning block carries no body"
                    ),
                    "tool_result" => assert!(
                        block.get("text").is_none(),
                        "a lean tool_result carries no body"
                    ),
                    "tool_call" => {
                        let kept = block["arguments"].as_object();
                        if matches!(
                            block["name"].as_str(),
                            Some("read" | "view_image" | "write" | "edit" | "fusion")
                        ) {
                            // A label-bearing row keeps exactly the keys its
                            // target is derived from — a path, or a fusion's
                            // question.
                            for key in kept.into_iter().flatten() {
                                assert!(
                                    LABEL_ARGUMENT_KEYS.contains(&key.0.as_str()),
                                    "argument {key:?} is not one the target derivation reads"
                                );
                            }
                        } else {
                            // A shell row keeps none: the command is what the
                            // on-open fetch returns, so a fixture that still
                            // carried it would render a page the phone never sees.
                            assert!(
                                kept.is_none(),
                                "a shell row's arguments are fetched on open, not in the page"
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        assert!(
            lean_events.iter().any(|event| event["type"] == "tool_end"),
            "the settled lane fixture has to keep at least one tool_end for the render checks"
        );

        std::fs::write(
            dir.join("render-lean-history-entries.json"),
            serde_json::to_string_pretty(&lean_entries_value).expect("serializes"),
        )
        .expect("lean history entries writable");
        println!("LEAN_RENDER_FIXTURES written to {}", dir.display());
    }

    /// Measure the trim against real history, through the shipping code.
    ///
    /// Driven by `scripts/measure/measure-lean-history.py`, which dumps one session's
    /// `get_session_entries` reply to a file and supplies its path. Runs against
    /// the live (read-only) agent, so the numbers describe real sessions rather
    /// than a synthetic payload.
    #[test]
    #[ignore = "measurement: needs LEAN_HISTORY_ENTRIES"]
    fn measure_real_entries() {
        let path = std::env::var("LEAN_HISTORY_ENTRIES").expect("LEAN_HISTORY_ENTRIES");
        let raw = std::fs::read_to_string(path).expect("entries readable");
        let mut entries: Value = serde_json::from_str(&raw).expect("entries json");
        let report = measure_entries(&mut entries);

        // When asked, keep the trimmed page so the trim can be audited on real
        // data (which keys a shell row kept, which it lost) instead of only
        // trusted as a size.
        if let Ok(path) = std::env::var("LEAN_HISTORY_OUT") {
            std::fs::write(path, serde_json::to_vec(&entries).expect("serializes"))
                .expect("trimmed entries writable");
        }

        println!("LEAN_HISTORY {report}");
    }

    /// The measurement body, split from the env gate above so the ordinary
    /// suite can run it against a fixture a test owns: it reports where the
    /// page's bytes were (per block kind) as well as how many went away, which
    /// is what lets a reader see the trim rather than only its total.
    fn measure_entries(entries: &mut Value) -> Value {
        let sized = |value: &Value| serde_json::to_vec(value).expect("serializes").len();
        let before = sized(entries);

        // Per-kind byte totals, so the report says where the bytes were rather
        // than only how many went away.
        let mut by_kind: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut block_counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        if let Some(list) = entries.as_array() {
            for entry in list {
                for block in entry["blocks"].as_array().into_iter().flatten() {
                    let kind = block["kind"].as_str().unwrap_or("<none>").to_string();
                    *block_counts.entry(kind.clone()).or_default() += 1;
                    *by_kind.entry(kind).or_default() += sized(block);
                }
            }
        }

        lean_entries(entries);
        let after = sized(entries);

        serde_json::json!({
            "entries": entries.as_array().map(Vec::len).unwrap_or(0),
            "beforeBytes": before,
            "afterBytes": after,
            "saved": 1.0 - (after as f64 / before.max(1) as f64),
            "blockCounts": block_counts,
            "blockBytes": by_kind,
        })
    }

    /// The derivation the generation run performs, on a fixture this test owns.
    /// The ignored test above is the env-gated driver (it rewrites the mobile
    /// render fixtures); this is the same code with the gates taken out, so the
    /// ordinary suite proves the four properties the generation asserts: the
    /// streamed event goes, the lean envelope carries only the keys a subscriber
    /// reads, the legacy shell outcome (the `[exit: N]` footer) survives, and a
    /// shell row's command is gone from the page while its result stays.
    #[test]
    fn the_render_fixture_derivation_trims_through_the_shipping_code() {
        let dir = tempfile::tempdir().expect("fixture dir");
        let lane = json!([
            {
                "type": "thinking_delta",
                "data": json!({"text": "private reasoning"}).to_string(),
                "idx": 1,
                "runId": "r1",
                // Envelope keys the phone never reads: dropped by the trim.
                "timestamp": "2026-01-01T00:00:00Z",
                "session_idx": 4,
            },
            // A call whose arguments carry a body: the trim rewrites the payload
            // (an owned string), which is the other half of the lane's trim.
            {
                "type": "tool_start",
                "data": json!({
                    "tool_id": "c9", "tool_name": "write",
                    "tool_args": {"file_path": "/tmp/a", "content": "a whole file"},
                })
                .to_string(),
                "idx": 2,
                "runId": "r1",
            },
            {
                "type": "tool_end",
                "data": json!({"tool_name": "shell", "text": "pip output\n[exit: 3]"})
                    .to_string(),
                "idx": 3,
                "runId": "r1",
            },
        ]);
        std::fs::write(
            dir.path().join("render-full-lane-events.json"),
            serde_json::to_string(&lane).expect("serializes"),
        )
        .expect("full lane events writable");
        std::fs::write(
            dir.path().join("render-full-lane-mid-events.json"),
            serde_json::to_string(&lane).expect("serializes"),
        )
        .expect("mid lane events writable");
        let history = json!([{
            "id": "a1", "kind": "assistant", "role": "assistant",
            "blocks": [
                {"kind": "reasoning", "text": "private reasoning body"},
                {"kind": "text", "text": "visible answer"},
                {"kind": "tool_result", "toolCallId": "c1", "text": "output body",
                 "isError": true},
                // A result that carries no verdict at all: the render fixtures
                // must keep such a row as it is (nothing says `isError: false`
                // since #849), so the check has to walk it rather than skip it.
                {"kind": "tool_result", "toolCallId": "c2", "text": "older output"},
                // A file-kind call: it keeps exactly the keys a target can come
                // from, which the derivation's own self-check re-asserts.
                {"kind": "tool_call", "name": "read", "toolCallId": "c3",
                 "arguments": {"path": "/tmp/b", "offset": 5, "content": "file body"}},
                {"kind": "tool_call", "name": "shell", "toolCallId": "c1",
                 "arguments": {"command": "ls -la /tmp"}},
            ],
        }]);
        std::fs::write(
            dir.path().join("render-full-history-entries.json"),
            serde_json::to_string(&history).expect("serializes"),
        )
        .expect("full history entries writable");

        derive_render_fixtures(dir.path());

        let lean: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("render-lean-lane-events.json"))
                .expect("the lean lane file is written"),
        )
        .expect("lean lane json");
        let events = lean.as_array().expect("events array");
        assert_eq!(
            events
                .iter()
                .map(|event| event["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["tool_start", "tool_end"],
            "the streamed reasoning event is the one thing dropped"
        );
        for key in events[0]
            .as_object()
            .expect("envelope")
            .keys()
            .map(String::as_str)
        {
            assert!(
                EVENT_BODY_KEYS.contains(&key),
                "the lean envelope must not carry {key}"
            );
        }
        assert!(
            events[1]["data"]
                .as_str()
                .unwrap_or_default()
                .contains("[exit: 3]"),
            "the legacy shell outcome is the only signal such a row has"
        );
        assert_eq!(
            serde_json::from_str::<Value>(events[0]["data"].as_str().unwrap())
                .expect("the rewritten payload is JSON")["tool_args"],
            json!({"file_path": "/tmp/a"}),
            "a write keeps the path its row shows and loses the body it never renders"
        );

        let lean_history: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("render-lean-history-entries.json"))
                .expect("the lean history file is written"),
        )
        .expect("lean history json");
        let blocks = lean_history[0]["blocks"].as_array().expect("blocks");
        assert!(
            blocks[0].get("text").is_none(),
            "a reasoning body is dropped"
        );
        assert_eq!(
            blocks[1]["text"],
            json!("visible answer"),
            "text a row renders stays"
        );
        assert!(
            blocks[2].get("text").is_none(),
            "a tool-result body is dropped"
        );
        assert_eq!(blocks[2]["isError"], json!(true), "the outcome stays");
        assert!(
            blocks[3].get("text").is_none(),
            "a result with no verdict keeps only its identity"
        );
        assert!(
            blocks[3].get("isError").is_none(),
            "no verdict is invented for it"
        );
        assert_eq!(
            blocks[4]["arguments"],
            json!({"path": "/tmp/b"}),
            "a file row keeps exactly the keys its target is read from"
        );
        assert!(
            blocks[5].get("arguments").is_none(),
            "a shell row's command is fetched on open, not carried in the page"
        );
    }

    /// The measurement body, on a fixture this test owns: it reports the page's
    /// bytes per block kind before and after the trim, and the trimmed page it
    /// measures is the shipping trim's output — the same code the ignored run
    /// measures on real history.
    #[test]
    fn the_trim_measurement_reports_where_the_bytes_went() {
        let mut entries = json!([
            {
                "id": "a1", "kind": "assistant", "role": "assistant",
                "blocks": [
                    {"kind": "reasoning", "text": "r".repeat(400)},
                    {"kind": "tool_result", "toolCallId": "c1", "text": "o".repeat(400)},
                    {"kind": "tool_call", "name": "shell", "toolCallId": "c1",
                     "arguments": {"command": "c".repeat(400)}},
                ],
            },
            {
                "id": "u2", "kind": "user", "role": "user",
                "blocks": [{"kind": "text", "text": "question"}],
            },
        ]);
        let report = measure_entries(&mut entries);

        assert_eq!(report["entries"], json!(2), "the trim keeps every entry");
        assert!(
            report["beforeBytes"].as_u64().unwrap() > report["afterBytes"].as_u64().unwrap(),
            "the trimmed page is smaller: {report}"
        );
        assert_eq!(report["blockCounts"]["reasoning"], json!(1));
        assert_eq!(report["blockCounts"]["tool_result"], json!(1));
        assert_eq!(report["blockCounts"]["tool_call"], json!(1));
        assert_eq!(report["blockCounts"]["text"], json!(1));
        assert!(
            report["blockBytes"]["reasoning"].as_u64().unwrap() > 0,
            "per-kind bytes name where the cost was: {report}"
        );
        let saved = report["saved"].as_f64().expect("a saving ratio");
        assert!(
            (0.0..1.0).contains(&saved),
            "the saving is a fraction of the page: {report}"
        );
        // The measured page really is the trimmed one: the shell command is gone
        // and the reasoning body is blanked.
        assert!(entries[0]["blocks"][0].get("text").is_none());
        assert!(entries[0]["blocks"][2].get("arguments").is_none());
    }

    /// Every guard on the trim path fails *open*: an event the projection cannot
    /// classify — no `type`, no raw `data`, or a `data` that is not a JSON
    /// object — must be forwarded byte-for-byte, because dropping it would lose
    /// an event the client has no other way to fetch. The one thing that *is*
    /// dropped is a streamed type: that is decided by type alone, so whether its
    /// payload happens to parse is irrelevant.
    #[test]
    fn replay_page_forwards_raw_events_it_cannot_classify() {
        let mut page = json!({
            "events": [
                {"data": json!({"text": "x"}).to_string(), "idx": 1},
                {"type": "thinking_delta", "idx": 2},
                // A kept type whose payload is not an object: forwarded verbatim.
                {"type": "tool_end", "data": 7, "idx": 3},
                {"type": "tool_end", "data": "[\"array\"]", "idx": 4},
                // A streamed type is dropped by type, so its payload never has to
                // parse — and this one would not.
                {"type": "tool_delta", "data": "still not json", "idx": 5},
            ],
        });
        lean_replay_page(&mut page, true);
        let indices: Vec<Value> = page["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|event| event["idx"].clone())
            .collect();
        assert_eq!(
            indices,
            vec![json!(1), json!(2), json!(3), json!(4)],
            "only the classifiable streamed delta is trimmed"
        );
        assert_eq!(
            page["events"][2]["data"],
            json!(7),
            "a non-string payload is forwarded untouched"
        );
        assert_eq!(
            page["events"][3]["data"],
            json!("[\"array\"]"),
            "valid JSON that is not an object is forwarded byte-for-byte"
        );
    }

    /// A folded projection event whose payload is not a JSON object is left
    /// alone: blanking it would either rewrite an opaque string or invent a
    /// field the client never sent.
    #[test]
    fn folded_events_with_an_unexpected_payload_are_left_alone() {
        let mut page = json!({
            "projection": {"events": [
                {"type": "thinking_delta", "data": "not json", "idx": 1},
                {"type": "thinking_delta", "idx": 2},
                {"type": "thinking_delta", "data": 7, "idx": 3},
                {"type": "thinking_delta", "data": json!({"text": "long"}).to_string(), "idx": 4},
            ]},
        });
        lean_replay_page(&mut page, true);
        let folded = page["projection"]["events"].as_array().unwrap();
        assert_eq!(folded[0]["data"], json!("not json"));
        assert!(folded[1].get("data").is_none());
        assert_eq!(folded[2]["data"], json!(7));
        let blanked: Value = serde_json::from_str(folded[3]["data"].as_str().unwrap()).unwrap();
        assert_eq!(blanked["text"], json!(""));
    }

    /// A page carrying neither shape — a cursor-only reply — is left as it is
    /// rather than gaining keys the trim did not mean to add.
    #[test]
    fn a_page_without_events_is_not_rewritten() {
        let before = json!({"watermark": 4, "nextSinceIdx": 4});
        let mut page = before.clone();
        lean_replay_page(&mut page, true);
        assert_eq!(page, before);
    }

    /// A projection event whose `data` is not a string is forwarded in place:
    /// the trim cannot rewrite an opaque payload, and dropping it would change
    /// the projection's `idx` sequence the client validates.
    #[test]
    fn a_projection_event_whose_data_is_not_a_string_is_left_in_place() {
        let mut page = json!({
            "projection": {"events": [
                {"type": "agent_message", "data": 7, "idx": 1},
                {"type": "agent_message", "data": "{\"text\":\"kept\"}", "idx": 2},
            ]},
        });
        lean_replay_page(&mut page, true);
        let events = page["projection"]["events"].as_array().unwrap();
        assert_eq!(events[0]["data"], json!(7));
        assert_eq!(events[1]["data"], json!("{\"text\":\"kept\"}"));
    }
}

#[cfg(test)]
mod shell_attempts_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn lean_live_and_history_keep_structured_attempts() {
        let facts = json!({"command":"action", "cwd":"/repo", "duration_ms":8,
        "status":"exited", "exit_code":2, "is_soft_fail":false, "is_error":true,
        "attempts":[{"status":"exited","exit_code":7,"duration_ms":4,"output":"original [exit: 0]","output_truncated":false,"escalated":false},
        {"status":"exited","exit_code":2,"duration_ms":4,"output":"retry","output_truncated":false,"escalated":true}],
        "approval":"approved","note":null});
        let data =
            json!({"tool_id":"t","shell_result":facts,"text":"last output [exit: 0]"}).to_string();
        let lean: Value =
            serde_json::from_str(&lean_event_data("tool_end", &data).unwrap()).unwrap();
        // The live lane is one message per call, not a page: it keeps the
        // envelope whole and drops only the duplicated text body.
        let mut current = facts.clone();
        current.as_object_mut().unwrap().remove("command");
        assert_eq!(lean["shell_result"], current);
        assert!(lean.get("text").is_none());
        let mut entries = json!([{"metadata":{"shell_result":facts},"blocks":[{"kind":"tool_result","toolCallId":"t","text":"summary","isError":true}]}]);
        lean_entries(&mut entries);
        let narrowed = &entries[0]["metadata"]["shell_result"];
        // The facts survive untouched — they are what the row's status line is
        // read from — and the bodies that were repeated here are gone.
        for fact in ["status", "exit_code", "duration_ms", "is_error"] {
            assert_eq!(*narrowed.get(fact).unwrap(), facts[fact], "{fact}");
        }
        assert_eq!(narrowed["attempts"][0]["exit_code"], json!(7));
        assert_eq!(narrowed["attempts"][1]["escalated"], json!(true));
        assert_eq!(narrowed["attempts"][0]["output"], json!(""));
        assert_eq!(narrowed["attempts"][1]["output"], json!(""));
        assert!(narrowed.get("command").is_none());
        assert_eq!(narrowed["cwd"], json!(""));
        assert_eq!(entries[0]["blocks"][0]["text"], Value::Null);
        assert_eq!(entries[0]["blocks"][0]["isError"], true);
    }

    /// A `shell_result` this trim cannot identify is left alone: a shape from a
    /// newer or older agent must arrive intact rather than be emptied into
    /// something the client's validator rejects.
    #[test]
    fn an_unfamiliar_shell_result_is_forwarded_untouched() {
        let mut entries = json!([
            {"metadata": {"shell_result": "not an object"}},
            {"metadata": {"shell_result": {"command": "action"}}},
            {"metadata": {"other": 1}},
            {"id": "no-metadata"},
            // no `blocks` at all: the metadata trim must still run
            {"metadata": {"shell_result": {"status": "exited", "command": "a", "cwd": "/r",
                "attempts": [{"output": "kept"}, {"output": 7}]}}},
        ]);
        lean_entries(&mut entries);
        assert_eq!(
            entries[0]["metadata"]["shell_result"],
            json!("not an object")
        );
        assert_eq!(
            entries[1]["metadata"]["shell_result"],
            json!({"command": "action"})
        );
        assert_eq!(entries[2]["metadata"], json!({"other": 1}));
        assert_eq!(entries[3], json!({"id": "no-metadata"}));
        // A recognised result that decides nothing is dropped whole: no
        // `is_error`, no failing result block, so the row would read the same
        // from the block alone.
        assert_eq!(entries[4]["metadata"], json!({}));
    }

    /// A `tool_end` payload that names a command but cannot be parsed is
    /// forwarded byte-for-byte; one that parses but carries no
    /// `shell_result.command` loses only the duplicate text body.
    #[test]
    fn a_command_bearing_payload_that_cannot_be_reshaped_is_forwarded() {
        // Truncated JSON that still contains `"command"`: the old shell shape a
        // client may receive mid-write. It must not be dropped or repaired.
        let truncated = r#"{"command":"ls"#;
        assert_eq!(
            lean_event_data("tool_end", truncated).as_deref(),
            Some(truncated)
        );
        // Valid JSON whose only `command` is not inside `shell_result`: parsing
        // succeeds, there is nothing for the reshape to remove, and the trim
        // still drops the duplicated text.
        let top_level = r#"{"command":"ls","text":"dropped body"}"#;
        assert_eq!(
            lean_event_data("tool_end", top_level).as_deref(),
            Some(r#"{"command":"ls"}"#)
        );
    }

    /// A non-object entry in `attempts` is left where it is: the trim rewrites
    /// only the objects it recognises and must not drop or reshape the rest.
    #[test]
    fn a_shell_attempt_that_is_not_an_object_is_kept_verbatim() {
        let mut entries = json!([{
            "metadata": {"shell_result": {"status": "exited", "is_error": true,
                "command": "action", "attempts": [7, {"output": "body"}]}},
            "blocks": [{"kind": "tool_result", "isError": true}],
        }]);
        lean_entries(&mut entries);
        let narrowed = &entries[0]["metadata"]["shell_result"];
        assert_eq!(narrowed["attempts"][0], json!(7));
        assert_eq!(narrowed["attempts"][1]["output"], json!(""));
        assert!(narrowed.get("command").is_none());
    }

    /// The two cases the page must still carry: a failed shell call (whose
    /// `is_error` is what makes the row read failed) and a failing result block,
    /// which the client's absent-envelope fallback would honour anyway — keeping
    /// it makes both paths say the same thing instead of relying on one.
    #[test]
    fn shell_facts_survive_only_when_they_decide_the_row() {
        let mut entries = json!([
            // successful call: dropped, and the cwd with it
            {"metadata": {"shell_result": {"status": "exited", "is_error": false,
                "attempts": [{"output": "body"}]}, "execution_cwd": "/repo"},
             "blocks": [{"kind": "tool_result", "toolCallId": "t", "isError": false}]},
            // failed call: kept and narrowed
            {"metadata": {"shell_result": {"status": "exited", "is_error": true,
                "command": "action", "attempts": [{"output": "body"}]}},
             "blocks": [{"kind": "tool_result", "toolCallId": "t", "isError": true}]},
            // envelope says fine, the block says failed: kept, because dropping it
            // would flip the row from completed to failed
            {"metadata": {"shell_result": {"status": "exited", "is_error": false,
                "command": "action"}},
             "blocks": [{"kind": "tool_result", "toolCallId": "t", "isError": true}]},
            // a `command` call keeps its exit code and nothing else that repeats
            {"metadata": {"shell_result": {"status": "timed_out", "exit_code": null,
                "is_error": true, "attempts": [{"output": "x", "escalated": true}]}},
             "blocks": []},
        ]);
        lean_entries(&mut entries);
        assert_eq!(entries[0]["metadata"], json!({}), "nothing read: both go");
        let kept = &entries[1]["metadata"]["shell_result"];
        assert_eq!(kept["is_error"], json!(true));
        assert!(kept.get("command").is_none());
        assert_eq!(kept["attempts"][0]["output"], json!(""));
        assert_eq!(
            entries[2]["metadata"]["shell_result"]["is_error"],
            json!(false),
            "a block failure keeps the envelope both paths agree on"
        );
        assert_eq!(
            entries[3]["metadata"]["shell_result"]["attempts"][0]["escalated"],
            json!(true)
        );
        assert_eq!(
            entries[3]["metadata"]["shell_result"]["attempts"][0]["output"],
            json!("")
        );
    }
}

#[cfg(test)]
mod guard_arms_tests {
    use super::*;
    use serde_json::json;

    /// The trims' own guard arms, each of which is a shape the agent has
    /// produced: a payload that does not parse, a body-bearing call with no
    /// `tool_args`, a stringified argument list that is not an object, a number
    /// where the arguments should be, a `usage` that does not parse, an entry
    /// with no `blocks`, and a file-kind call with no `arguments` at all. Every
    /// one of them is forwarded or left alone rather than dropped: the trim only
    /// ever removes what it can identify.
    /// A view_image history row keeps only its path, dropping the crop object.
    #[test]
    fn view_image_history_row_keeps_only_its_path() {
        let mut entries = json!([{
            "id": "a", "kind": "assistant", "role": "assistant",
            "blocks": [{
                "kind": "tool_call", "name": "view_image", "toolCallId": "v1",
                "arguments": {"path": "/tmp/shot.png", "crop": {"x": 0, "y": 0, "width": 10, "height": 10}},
            }],
        }]);
        lean_entries(&mut entries);
        assert_eq!(
            entries[0]["blocks"][0]["arguments"],
            json!({"path": "/tmp/shot.png"})
        );
    }

    #[test]
    fn unparsable_or_missing_bodies_are_forwarded_untouched() {
        // Not JSON at all: the execution phase of a call whose payload is
        // unreadable is forwarded byte-for-byte.
        let raw = "not json at all";
        assert_eq!(lean_event_data("tool_start", raw).unwrap(), raw);
        assert_eq!(lean_event_data("usage", raw).unwrap(), raw);

        // A body-bearing tool with nothing to drop.
        let write_without_args = json!({"tool_id": "t", "tool_name": "write"}).to_string();
        assert_eq!(
            lean_event_data("tool_start", &write_without_args).unwrap(),
            write_without_args
        );

        // `tool_args` as a stringified *non-object*, and as a number: neither is
        // an argument list this trim may rewrite.
        for args in [json!("42"), json!(7), json!(["path"])] {
            let data = json!({"tool_id": "t", "tool_name": "edit", "tool_args": args}).to_string();
            assert_eq!(
                lean_event_data("tool_start", &data).unwrap(),
                data,
                "an argument list that is not an object keeps its shape"
            );
        }

        // A history entry with no `blocks` array keeps every other field, and a
        // file-kind call with no `arguments` key is left as it is.
        let mut entries = json!([
            {"id": "e", "kind": "user", "role": "user", "metadata": {"m": 1}},
            {"id": "a", "kind": "assistant", "role": "assistant", "blocks": [
                {"kind": "text", "text": "kept"},
                {"kind": "tool_call", "name": "read", "toolCallId": "c1"},
            ]},
        ]);
        let before = entries.clone();
        lean_entries(&mut entries);
        assert_eq!(
            entries[0], before[0],
            "an entry the trim cannot walk is untouched"
        );
        assert_eq!(entries[1]["blocks"][0]["text"], json!("kept"));
        assert_eq!(entries[1]["blocks"][1], before[1]["blocks"][1]);
        assert!(
            entries[1]["blocks"][1].get("arguments").is_none(),
            "there was never an argument list to drop"
        );
    }

    /// One turn of the reported conversation, as a page: 1,113 rows, which is
    /// what a run that kept reading its own transcript produced (2026-11-13).
    /// Each block carries the provider bookkeeping a real one does, because that
    /// is the payload this trim is about.
    fn the_long_turn(rows: usize) -> Value {
        let metadata = json!({
            "vendor": {"signature": "x".repeat(900), "cache": "ephemeral"},
        });
        let mut entries = vec![json!({
            "id": "u0", "kind": "user", "role": "user", "createdAtMs": 1,
            "blocks": [{"kind": "text", "text": "q", "provider_metadata": metadata}],
        })];
        for index in 0..rows {
            entries.push(json!({
                "id": format!("a{index}"), "kind": "assistant", "role": "assistant",
                "runId": "r0", "createdAtMs": 2 + index,
                "blocks": [
                    {"kind": "reasoning", "text": "why", "provider_metadata": metadata},
                    {"kind": "tool_call", "name": "shell", "toolCallId": format!("c{index}"),
                     "arguments": {"command": "future session transcript"}, "provider_metadata": metadata},
                ],
            }));
            entries.push(json!({
                "id": format!("t{index}"), "kind": "tool", "role": "tool",
                "runId": "r0", "createdAtMs": 3 + index,
                "blocks": [
                    {"kind": "tool_result", "toolCallId": format!("c{index}"), "text": "out",
                     "provider_metadata": metadata},
                ],
            }));
        }
        Value::Array(entries)
    }

    /// What a reader sees is the rows, in order, and the blocks inside them.
    ///
    /// The trim removes payload only, so the check is a sequence comparison
    /// against the untrimmed page — the same identities, roles, kinds, labels
    /// and block order, row for row — rather than a picture of the result. The
    /// fixture is the reported conversation's shape: one turn long enough that a
    /// payload trim is the difference between a first screen and a transfer.
    #[test]
    fn the_trim_keeps_every_row_and_every_block_of_a_long_turn() {
        let full = the_long_turn(1_113);
        let before = full.as_array().unwrap().clone();
        let mut lean = full.clone();
        lean_entries(&mut lean);
        let after = lean.as_array().unwrap();

        assert_eq!(
            after.len(),
            before.len(),
            "no row is added, removed or merged"
        );
        // The first screen's sequence: what the transcript draws, in the order
        // it draws it.
        let sequence = |entries: &[Value]| {
            entries
                .iter()
                .map(|entry| {
                    let blocks = entry["blocks"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|block| {
                            (
                                block["kind"].as_str().unwrap_or_default().to_owned(),
                                block["toolCallId"].as_str().unwrap_or_default().to_owned(),
                                block["name"].as_str().unwrap_or_default().to_owned(),
                            )
                        })
                        .collect::<Vec<_>>();
                    (
                        entry["id"].as_str().unwrap_or_default().to_owned(),
                        entry["role"].as_str().unwrap_or_default().to_owned(),
                        blocks,
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            sequence(&before),
            sequence(after),
            "the first screen's rows and blocks are the same, in the same order"
        );

        // And the payload it removes is the point of the trim: this page has to
        // fit in a reply the untrimmed one cannot.
        let bytes = |entries: &[Value]| serde_json::to_vec(entries).unwrap().len();
        let (full_bytes, lean_bytes) = (bytes(&before), bytes(after));
        assert!(
            lean_bytes * 2 < full_bytes,
            "provider bookkeeping is most of this page: {lean_bytes} of {full_bytes}"
        );
        assert!(
            !lean.to_string().contains("provider_metadata"),
            "the field this trim is named for is gone"
        );
    }
}

#[cfg(test)]
#[path = "lean_projection_tests.rs"]
mod lean_projection_tests;
