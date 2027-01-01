//! Instance-owned event admission, liveness and change-driven catalogs.
use super::*;
use crate::{
    events::{is_catalog_event, EventPublish},
    secure,
    services::SessionsCatalog,
};
use std::time::Duration;

/// Re-read the store every this many ticks even when the host's catalogue
/// generation has not moved. The generation covers every write through this
/// host's store; the fallback bounds a writer that bypassed it (or another
/// process) to this interval instead of leaving the list stale forever.
const CATALOG_RECHECK_TICKS: u32 = 30;

/// Host-supplied scheduling. Production defaults preserve the existing cadence;
/// deterministic test drivers can supply their own without application cfg flags.
#[derive(Clone, Copy)]
pub struct PublisherTiming {
    pub(super) presence: Duration,
    pub(super) catalog: Duration,
}
impl Default for PublisherTiming {
    fn default() -> Self {
        Self {
            presence: Duration::from_secs(3),
            catalog: Duration::from_secs(1),
        }
    }
}
impl PublisherTiming {
    pub fn new(presence: Duration, catalog: Duration) -> Result<Self, crate::Error> {
        if presence.is_zero() || catalog.is_zero() {
            return Err(crate::Error::Message(
                "remote_publisher_interval_zero".into(),
            ));
        }
        Ok(Self { presence, catalog })
    }
}

/// Split a catalogue snapshot into the rows a delta packet carries and the
/// workspace dictionary they name.///
/// A row on this lane names its workspace by id alone: the name, the pin and the
/// place are properties of the *workspace*, and repeating them on every
/// conversation was most of what a snapshot cost (70 KB of 283 KB on a machine
/// with 604 conversations and 52 workspaces). The dictionary rides beside the
/// rows and is re-sent only when it moves, which is also what makes renaming a
/// workspace one small packet instead of one row per conversation in it.
///
/// A delta names no order, so the reader ranks the merged list itself — from
/// `pinned`, `lastMessageAt` and `createdAt`, which every row already carries.
/// The rank is not sent: it is derivable, and as a number per row it cost more
/// than the dictionary saved.
fn compact_catalogue(
    snapshot: &serde_json::Value,
) -> (Vec<serde_json::Value>, serde_json::Value, String) {
    let mut dictionary: std::collections::BTreeMap<String, serde_json::Value> =
        std::collections::BTreeMap::new();
    let mut rows = Vec::new();
    for row in snapshot
        .get("sessions")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let mut row = row.clone();
        let workspace = row
            .get("workspaceId")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        if let Some(object) = row.as_object_mut() {
            if let Some(id) = workspace {
                dictionary.entry(id.clone()).or_insert_with(|| {
                    serde_json::json!({
                        "id": id,
                        "name": object.get("workspaceName").cloned().unwrap_or(serde_json::Value::Null),
                        "pinned": object.get("workspacePinned").cloned().unwrap_or(serde_json::Value::Null),
                        "orderedAt": object.get("workspaceOrderedAt").cloned().unwrap_or(serde_json::Value::Null),
                    })
                });
                object.remove("workspaceName");
                object.remove("workspacePinned");
                object.remove("workspaceOrderedAt");
            }
            // No ordering key on the wire: the rank is
            // `pinned ? floor + activity : activity`, and both of those are
            // already on the row. Sending it cost ~16 bytes per row — more than
            // the workspace dictionary saved once the body is compressed.
        }
        rows.push(row);
    }
    let dictionary = serde_json::Value::Array(dictionary.into_values().collect());
    let signature = dictionary.to_string();
    (rows, dictionary, signature)
}

fn catalog_activity_subject(pair: &str) -> String {
    format!("p.{pair}.state.activity")
}
/// What one tick read off the host, together with the window declaration the
/// rows were selected under.
///
/// The declaration travels with the rows because the publisher has to know, at
/// delivery time, that it still describes the connection it is about to send
/// them to: `secure_ready` can land while the host read is in flight, and the
/// packet it would then answer contains the rows the *previous* declaration
/// chose.
struct CatalogRows {
    /// Whether the reader's newest-page window selected these rows.
    windowed: bool,
    dirty: bool,
    sessions: Option<SessionsCatalog>,
    workspaces: Option<(serde_json::Value, String)>,
}

impl Supervisor {
    #[allow(clippy::too_many_arguments)]
    pub fn publish_event(
        &self,
        session_id: &str,
        event_type: &str,
        data: &str,
        run_id: &str,
        idx: i64,
        epoch: i64,
        event_id: &str,
        timestamp: &str,
        session_idx: i64,
        run_sequence: i64,
    ) {
        let Some((tx, pair_id, connected, drop_counters)) = ({
            // Events go to the device in control, and nowhere else. A standby
            // device is still paired and still connected — that is what lets it
            // take back over instantly — but it is not watching this machine's
            // conversations. Publishing to every slot would make "superseded" look
            // like a label rather than a fact.
            let target = self.controlling_pair();
            let mut guard = self.state.lock().unwrap();
            target
                .as_ref()
                .and_then(|pair_id| guard.get_mut(pair_id))
                .map(|s| {
                    (
                        s.event_tx.clone(),
                        s.pair_id.clone(),
                        s.client.connection_state() == async_nats::connection::State::Connected,
                        s.drop_counters.clone(),
                    )
                })
        }) else {
            return;
        };
        // NATS offline (server down / network out): publish would block until
        // reconnect and queue events that can't be sent. Skip them here — the
        // client recovers any gap via `get_events_since` backfill on its next
        // reattach, same as a dropped event.
        if !connected {
            if let Some(line) = drop_counters.record_drop(
                "NATS not connected",
                event_type,
                session_id,
                unix_timestamp_ms(),
            ) {
                future_remote_protocol::remote_log!("{line}");
            }
            return;
        }
        // A legacy peer must receive an explicit upgrade outcome, never
        // incomplete referenced bodies. Suppress later frames for this run.
        // The cache is bounded and is reset with the connection declaration.
        let unsupported = !self.segmented_content(&pair_id).load(Ordering::Acquire)
            && crate::content_capability::canonical_data(data);
        let refusal;
        let (event_type, data) = if unsupported {
            let shared = self.shared_or_insert(&pair_id);
            let key = serde_json::json!([session_id, run_id, epoch]).to_string();
            let mut refused = shared.content_refusals.lock().unwrap();
            if refused.contains(&key) {
                return;
            }
            if refused.len() >= 64 {
                refused.pop_front();
            }
            refused.push_back(key);
            refusal = serde_json::json!({"type":"agent_end","state":"error",
                "error":crate::content_capability::UPGRADE_REQUIRED,
                "error_code":"client_upgrade_required"})
            .to_string();
            ("agent_end", refusal.as_str())
        } else {
            (event_type, data)
        };
        // Lean feed: reasoning and streamed tool arguments never reach the lane.
        // Dropping here (rather than later in the drain) keeps the queue and the
        // coalescer from ever holding them.
        // The controlling connection's declaration. Events go to that device only,
        // so its own declaration is the one that decides the trimming.
        let lean = self.lean_events(&pair_id).load(Ordering::Acquire);
        let data = if lean {
            match crate::lean::lean_event_data(event_type, data) {
                Some(data) => data,
                None => return,
            }
        } else {
            std::borrow::Cow::Borrowed(data)
        };
        // Guard the NATS payload cap: an oversized event is published with a
        // truncated `data` marker (type/runId/idx preserved) rather than dropped,
        // so the client's dedup cursor doesn't get a permanent hole.
        let mut body = crate::events::build_event_body(
            session_id,
            event_type,
            &data,
            run_id,
            idx,
            epoch,
            event_id,
            timestamp,
            session_idx,
            run_sequence,
        );
        // The envelope is the lean lane's largest remaining cost, and most of it is
        // fields no subscriber reads. Trimmed under the same gate as the payload, so
        // a client that did not declare lean still gets the byte-identical legacy
        // body it always did.
        if lean {
            crate::lean::lean_event_body(&mut body);
        }
        // A serde_json::Value always serializes, so this cannot fail.
        let payload = serde_json::to_vec(&body).expect("an event Value always serializes");
        let event = EventPublish {
            subject: format!("p.{pair_id}.evt.{session_id}"),
            payload,
            // Existing state wildcard permissions cover this low-rate lane. Old
            // clients ignore the new suffix and keep their full legacy event feed.
            status_subject: is_catalog_event(event_type)
                .then(|| format!("p.{pair_id}.state.events")),
        };
        if tx.try_send(event).is_err() {
            if let Some(line) = drop_counters.record_drop(
                "event publish queue full",
                event_type,
                session_id,
                unix_timestamp_ms(),
            ) {
                future_remote_protocol::remote_log!("{line}");
            }
            return;
        }
        // A drop episode (queue full or NATS offline) has recovered: this event
        // enqueued normally. Report once, with the episode's total. Best-effort —
        // a burst racing across threads may miscount a line, never the flood.
        if let Some(line) = drop_counters.report_recovery() {
            future_remote_protocol::remote_log!("{line}");
        }
    }

    /// Poll the heartbeat and its child work together. Dropping this future
    /// cancels the monitor and catalog future before the caller observes exit.
    pub fn run_presence_heartbeat(
        self: &Arc<Self>,
        client: async_nats::Client,
        pair_id: String,
        bridge_instance_id: String,
        security: secure::Transport,
        timing: PublisherTiming,
    ) -> BoxFuture<'static, ()> {
        let epoch = self.access.current();
        let server = self.clone();
        Box::pin(async move {
            tokio::select! {
                biased;
                _ = server.access.cancelled(epoch) => {},
                _ = server.presence_loop(client, pair_id, bridge_instance_id, security, timing, epoch) => {},
            }
        })
    }
    async fn presence_loop(
        &self,
        client: async_nats::Client,
        pair_id: String,
        bridge_instance_id: String,
        security: secure::Transport,
        timing: PublisherTiming,
        epoch: u64,
    ) {
        let health = self.host.monitor_agent();
        let catalog = self.catalog_loop(
            epoch,
            timing.catalog,
            client.clone(),
            pair_id.clone(),
            security.clone(),
        );
        let heartbeat = self.heartbeat_loop(
            client,
            &pair_id,
            &bridge_instance_id,
            security,
            timing.presence,
        );
        tokio::pin!(health, catalog, heartbeat);
        let mut health_done = false;
        loop {
            tokio::select! {
                _ = &mut catalog => return,
                _ = &mut heartbeat => return,
                _ = &mut health, if !health_done => health_done = true,
            }
        }
    }

    /// `pub(super)` so a check can run one generation's beats and then the next
    /// one's against the same instance — the recovery an episode reports is only
    /// visible to a beat that comes after the failure.
    pub(super) async fn heartbeat_loop(
        &self,
        client: async_nats::Client,
        pair_id: &str,
        bridge_instance_id: &str,
        security: secure::Transport,
        tick: Duration,
    ) {
        let mut interval = tokio::time::interval(tick);
        loop {
            interval.tick().await;
            let bytes =
                serde_json::to_vec(&self.presence_heartbeat_payload(pair_id, bridge_instance_id))
                    .expect("a presence Value always serializes");
            if let Err(error) =
                secure::publish(&client, &security, format!("p.{pair_id}.presence"), bytes).await
            {
                if let Some(line) = self.publisher_failures.record("heartbeat_publish", error) {
                    future_remote_protocol::remote_log!("{line}");
                }
                return;
            }
            if let Some(line) = self.publisher_failures.recovered() {
                future_remote_protocol::remote_log!("{line}");
            }
        }
    }

    async fn catalog_snapshot(&self, epoch: u64, pair: &str) -> Option<CatalogRows> {
        let host = self.host.clone();
        let access = self.access.clone();
        // A client that reads the catalogue as a window gets the newest roots
        // now and the rest on request; a client that does not is sent every row,
        // exactly as before. Read once per tick, like the other declarations —
        // and returned beside the rows it selected, because the declaration can
        // move while the host read is in flight (see `catalog_loop`).
        let windowed = self.catalog_window(pair).load(Ordering::Acquire);
        let window = if windowed {
            future_remote_protocol::CATALOG_WINDOW_ROOTS
        } else {
            0
        };
        let pair = pair.to_owned();
        let (tx, rx) = tokio::sync::oneshot::channel();
        // Register atomically with invalidation. Already-running native reads
        // cannot be cancelled; wait_tasks observes their real completion.
        self.access.commit(epoch, || {
            let (handle, job) = tasks::native(Box::new(move || {
                if access.current() == epoch && !tx.is_closed() {
                    let snapshot = (
                        host.catalog_dirty(),
                        host.sessions_catalog_page(&pair, None, window),
                        host.workspaces(),
                    );
                    let _ = tx.send(snapshot);
                }
            }));
            let mut native = self.native_tasks.lock().unwrap();
            native.retain(|task| !task.is_finished());
            native.push(handle);
            self.executor.spawn_native(job);
        })?;
        tokio::select! {
            biased;
            _ = self.access.cancelled(epoch) => None,
            result = rx => result.ok().map(|(dirty, sessions, workspaces)| CatalogRows {
                windowed,
                dirty,
                sessions,
                workspaces,
            }),
        }
    }
    /// `pub(super)` so a check can drive one tick sequence with the connection
    /// state it needs (a socket already gone, a channel not yet activated);
    /// nothing outside this module calls it.
    pub(super) async fn catalog_loop(
        &self,
        epoch: u64,
        tick: Duration,
        client: async_nats::Client,
        pair_id: String,
        security: secure::Transport,
    ) {
        // Three independent publish channels, all change-driven. There is no
        // periodic re-send: a dropped packet is reported through the presence
        // packet's catalog revision (the heartbeat task owns that), which heals
        // in one heartbeat instead of a 20s timer.
        //   p.{pair}.state.sessions    — whole session list, when its
        //                                *structural* signature changes (and on
        //                                any change at all for a client that did
        //                                not declare `catalog_activity_v1`)
        //   p.{pair}.state.activity    — the recency rows that moved, when only
        //                                those moved
        //   p.{pair}.state.workspaces  — workspace list on dirty or signature change
        let mut interval = tokio::time::interval(tick);
        let mut last_sessions_sig = String::new();
        let mut last_structural_sig = String::new();
        // What this connection has actually been told, per session. The wire
        // carries absolute values, so this is the filter that keeps a packet to
        // the rows that moved — not a ledger a lost packet could corrupt. An
        // empty base (a fresh connection) simply means the first packet carries
        // every row.
        let mut delivered_activity: std::collections::HashMap<String, i64> =
            std::collections::HashMap::new();
        // What the delta lane has actually told this connection, per session, and
        // the workspace dictionary it was told along with it. Empty base = this
        // connection knows nothing yet, so its first packet is a full one.
        let mut delivered_rows: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let mut delivered_dictionary: Option<String> = None;
        // Where the window ends, as the delta lane last told this connection:
        // the cursor and the scope's size. Cheap enough to restate in one small
        // packet when they move, and stale forever otherwise.
        let mut delivered_window: Option<String> = None;
        let mut last_workspaces_sig = String::new();
        // The host generation the last completed tick read, and when it read.
        // While the generation stays put and nothing needs a retry, the whole
        // store read (and every signature/dictionary serialization) is skipped.
        let mut last_generation: Option<u64> = None;
        let mut last_read: Option<tokio::time::Instant> = None;
        // Whether the next tick must read even if the generation is unchanged:
        // a fresh lane, a device regaining control, a declaration change, or a
        // previous tick that could not finish its delivery.
        let mut needs_read = true;
        // The connection declarations this lane last acted on. A change alters
        // which packet shape an unchanged catalogue should produce.
        let mut last_declarations: Option<(bool, bool, bool)> = None;
        loop {
            interval.tick().await;
            // A standby device is served liveness only (its presence packet says
            // so). Clearing the recorded signatures is what makes the first tick
            // after it regains control publish a whole snapshot instead of an
            // empty diff against a catalogue it never received.
            if !self.in_control(&pair_id) {
                last_sessions_sig.clear();
                last_structural_sig.clear();
                last_workspaces_sig.clear();
                delivered_activity.clear();
                delivered_rows.clear();
                delivered_dictionary = None;
                delivered_window = None;
                last_generation = None;
                last_read = None;
                last_declarations = None;
                needs_read = true;
                continue;
            }
            // Read once per tick: the declaration belongs to the connection, and
            // a client that never made it is served the whole snapshot on every
            // change exactly as before.
            let activity_declared = self.catalog_activity(&pair_id).load(Ordering::Acquire);
            let delta_declared = self.catalog_delta(&pair_id).load(Ordering::Acquire);
            let window_declared = self.catalog_window(&pair_id).load(Ordering::Acquire);
            let declarations = (activity_declared, delta_declared, window_declared);
            if last_declarations != Some(declarations) {
                last_declarations = Some(declarations);
                needs_read = true;
            }
            let generation = self.host.catalog_generation();
            let generation_moved = match (generation, last_generation) {
                (Some(current), Some(read)) => current != read,
                (Some(_), None) | (None, _) => true,
            };
            let recheck_due = last_read.is_none_or(|at: tokio::time::Instant| {
                at.elapsed() >= tick.saturating_mul(CATALOG_RECHECK_TICKS)
            });
            if !needs_read && !generation_moved && !recheck_due {
                continue;
            }
            // Assume this tick will not finish cleanly; the end of the loop
            // clears this only after every read and delivery completed. Any
            // `continue` or failed/undelivered read leaves the next tick due.
            needs_read = true;

            // 2. Sessions: the whole list when its structure moved, the moved
            //    rows alone when only their recency did.
            let Some(CatalogRows {
                windowed,
                dirty,
                sessions,
                workspaces,
            }) = self.catalog_snapshot(epoch, &pair_id).await
            else {
                return;
            };
            // Native reads can finish after a stop or takeover. Such a result
            // must not disclose a catalog to a device that has lost control.
            if self.access.current() != epoch || !self.in_control(&pair_id) {
                continue;
            }
            // A store read that fails returns None and this tick is skipped; the
            // next tick recomputes the signature from the store, so a transient
            // failure delays a change by one tick rather than losing it.
            let mut retry_next_tick = false;
            if let Some(catalog) = sessions {
                if self.catalog_delta(&pair_id).load(Ordering::Acquire) {
                    // One lane for every change, for a client that declared it:
                    // the rows that moved, the ids that left, and the workspace
                    // dictionary when that moved instead of a row.
                    let (rows, dictionary, dictionary_sig) = compact_catalogue(&catalog.payload);
                    let full = delivered_rows.is_empty();
                    let mut next_rows = std::collections::HashMap::with_capacity(rows.len());
                    let mut changed: Vec<serde_json::Value> = Vec::new();
                    for row in &rows {
                        let session = row
                            .get("sessionId")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let signature = row.to_string();
                        if full || delivered_rows.get(&session) != Some(&signature) {
                            changed.push(row.clone());
                        }
                        next_rows.insert(session, signature);
                    }
                    // Where the window ends is content a delta packet names
                    // explicitly: a reader offering "show the rest" needs the
                    // cursor and the size, and neither is derivable from the rows
                    // it already holds. It moves only when a conversation leaves
                    // or joins the list — not while one of them streams — and it
                    // exists only for a client that asked for a window, so every
                    // other connection's packet stays byte for byte what it was.
                    let page = catalog
                        .payload
                        .get("windowed")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    // Deletion is always named. Nothing here relies on a row
                    // being absent to mean it went away — and with a window, a row
                    // that left the packet is usually still there, because a newer
                    // conversation pushed it out of the newest page. Naming it as
                    // removed would delete a conversation the reader had already
                    // loaded (and, once it is behind the window, could not easily
                    // get back), so with a window the host is asked which departed
                    // rows it still has. A conversation that is genuinely gone is
                    // still named, exactly as before.
                    let departed: Vec<(String, String)> = delivered_rows
                        .iter()
                        .filter(|(session, _)| !next_rows.contains_key(*session))
                        .map(|(session, signature)| (session.clone(), signature.clone()))
                        .collect();
                    let mut removed: Vec<String> = Vec::new();
                    for (session, signature) in departed {
                        if page && self.host.session_still_exists(&session) {
                            // Keep it tracked as told: the row is still the client's,
                            // and re-asking on every tick would cost a store read
                            // per shift for an answer that does not change.
                            next_rows.insert(session, signature);
                            continue;
                        }
                        removed.push(session);
                    }
                    let dictionary_moved =
                        delivered_dictionary.as_deref() != Some(dictionary_sig.as_str());
                    let window = serde_json::json!({
                        "nextCursor": catalog.payload.get("nextCursor").cloned()
                            .unwrap_or(serde_json::Value::Null),
                        "totalRoots": catalog.payload.get("totalRoots").cloned()
                            .unwrap_or(serde_json::Value::Null),
                    });
                    let window_sig = window.to_string();
                    let window_moved =
                        page && delivered_window.as_deref() != Some(window_sig.as_str());
                    if full
                        || !changed.is_empty()
                        || !removed.is_empty()
                        || dictionary_moved
                        || window_moved
                    {
                        let mut body = serde_json::json!({
                            "pairId": pair_id,
                            "full": full,
                            "rows": changed,
                            "removed": removed,
                            "version": catalog.payload["version"].clone(),
                        });
                        if dictionary_moved {
                            body["workspaces"] = dictionary;
                        }
                        if window_moved {
                            body["nextCursor"] = window["nextCursor"].clone();
                            body["totalRoots"] = window["totalRoots"].clone();
                        }
                        let bytes =
                            serde_json::to_vec(&body).expect("a delta Value always serializes");
                        let plain = bytes.len();
                        self.note_catalogue_packet(&pair_id, plain);
                        let subject = format!("p.{pair_id}.state.sessions");
                        match secure::seal_json(&security, &subject, bytes) {
                            Ok(sealed) => {
                                // These rows were selected under `windowed`, the
                                // declaration read beside them. Sealing is the point
                                // past which the packet can be observed, and it only
                                // succeeds because a connection activated — which a
                                // client does immediately after the `secure_ready`
                                // that wrote its declaration. So a declaration that
                                // moved while the host read was in flight would
                                // otherwise be answered with the previous reader's
                                // rows: a windowed client's first packet would be the
                                // whole list, and the base it records would be a
                                // catalogue it never asked for. Nothing leaves the
                                // endpoint unless the declaration still holds; the
                                // next tick reads the rows again under the one that
                                // does.
                                if self.catalog_window(&pair_id).load(Ordering::Acquire) != windowed
                                {
                                    self.retract_catalogue_packet(&pair_id, plain);
                                    continue;
                                }
                                match secure::publish_sealed(&client, subject, sealed).await {
                                    // Same rule as the other lanes: what this
                                    // connection believes it has been told only
                                    // advances for what actually left the endpoint.
                                    Ok(pushed) if pushed.delivered => {
                                        self.note_catalogue_delivery(
                                            &pair_id,
                                            pushed,
                                            security.activated_at(),
                                        );
                                        delivered_rows = next_rows;
                                        if dictionary_moved {
                                            delivered_dictionary = Some(dictionary_sig);
                                        }
                                        if window_moved {
                                            delivered_window = Some(window_sig);
                                        }
                                    }
                                    Ok(_) => {
                                        self.retract_catalogue_packet(&pair_id, plain);
                                        retry_next_tick = true;
                                    }
                                    Err(e) => {
                                        self.retract_catalogue_packet(&pair_id, plain);
                                        if let Some(line) =
                                            self.publisher_failures.record("state_publish", e)
                                        {
                                            future_remote_protocol::remote_log!("{line}");
                                        }
                                        return;
                                    }
                                }
                            }
                            Err(e) => {
                                self.retract_catalogue_packet(&pair_id, plain);
                                if let Some(line) =
                                    self.publisher_failures.record("state_publish", e)
                                {
                                    future_remote_protocol::remote_log!("{line}");
                                }
                                return;
                            }
                        }
                    }
                    // Keep the legacy signatures in step, so a connection that
                    // re-declares itself onto the snapshot lane is not held back
                    // by a signature nothing ever set.
                    last_sessions_sig = catalog.signature.clone();
                    last_structural_sig = catalog.structural.clone();
                } else {
                    // Sending the whole list is the *only* thing that can restore a
                    // structure the client cannot patch, so it is what a client
                    // without the declaration keeps getting.
                    let full = !activity_declared || catalog.structural != last_structural_sig;
                    if full {
                        if catalog.signature != last_sessions_sig {
                            let bytes = serde_json::to_vec(&catalog.payload)
                                .expect("a sessions Value always serializes");
                            let sealed = bytes.len();
                            self.note_catalogue_packet(&pair_id, sealed);
                            match secure::publish_json(
                                &client,
                                &security,
                                format!("p.{pair_id}.state.sessions"),
                                bytes,
                            )
                            .await
                            {
                                // Record the signature only once the snapshot actually
                                // left the endpoint. `Ok(_) => retract` means the secure
                                // channel had no key yet, so the payload was dropped —
                                // the next tick retries, which is what makes this a
                                // "retry until delivered" publisher instead of a
                                // "send once and hope" one.
                                Ok(pushed) if pushed.delivered => {
                                    self.note_catalogue_delivery(
                                        &pair_id,
                                        pushed,
                                        security.activated_at(),
                                    );
                                    last_sessions_sig = catalog.signature.clone();
                                    last_structural_sig = catalog.structural.clone();
                                    delivered_activity = catalog.activity.iter().cloned().collect();
                                }
                                Ok(_) => {
                                    self.retract_catalogue_packet(&pair_id, sealed);
                                    retry_next_tick = true;
                                }
                                Err(e) => {
                                    self.retract_catalogue_packet(&pair_id, sealed);
                                    if let Some(line) =
                                        self.publisher_failures.record("state_publish", e)
                                    {
                                        future_remote_protocol::remote_log!("{line}");
                                    }
                                    return;
                                }
                            }
                        }
                    } else {
                        let updates: Vec<serde_json::Value> = catalog
                        .activity
                        .iter()
                        .filter(|(session, at)| delivered_activity.get(session) != Some(at))
                        .map(|(session, at)| {
                            serde_json::json!({ "sessionId": session, "lastMessageAt": at })
                        })
                        .collect();
                        if !updates.is_empty() {
                            // The revision rides along for the same reason it rides
                            // on a snapshot: it is what lets the client's gate tell a
                            // stale or repeated packet from a newer one, and what the
                            // heartbeat compares when one is lost.
                            let body = serde_json::json!({
                                "pairId": pair_id,
                                "activity": updates,
                                "version": catalog.payload["version"].clone(),
                            });
                            let bytes = serde_json::to_vec(&body)
                                .expect("an activity Value always serializes");
                            match secure::publish_json(
                                &client,
                                &security,
                                catalog_activity_subject(&pair_id),
                                bytes,
                            )
                            .await
                            {
                                // Same retry rule as the snapshot: the base advances
                                // only for what the endpoint actually sent, so a
                                // packet the secure channel could not seal is rebuilt
                                // on the next tick.
                                Ok(pushed) if pushed.delivered => {
                                    delivered_activity = catalog.activity.iter().cloned().collect()
                                }
                                Ok(_) => retry_next_tick = true,
                                Err(e) => {
                                    if let Some(line) =
                                        self.publisher_failures.record("state_publish", e)
                                    {
                                        future_remote_protocol::remote_log!("{line}");
                                    }
                                    return;
                                }
                            }
                        }
                    }
                }
            } else {
                retry_next_tick = true;
            }

            // 3. Workspaces snapshot (dirty flag or signature change).
            let Some((workspaces_payload, workspaces_sig)) = workspaces else {
                continue;
            };
            if dirty || workspaces_sig != last_workspaces_sig {
                let bytes = serde_json::to_vec(&workspaces_payload)
                    .expect("a workspaces Value always serializes");
                match secure::publish_json(
                    &client,
                    &security,
                    format!("p.{pair_id}.state.workspaces"),
                    bytes,
                )
                .await
                {
                    Ok(pushed) if pushed.delivered => last_workspaces_sig = workspaces_sig,
                    Ok(_) => retry_next_tick = true,
                    Err(e) => {
                        if let Some(line) = self.publisher_failures.record("state_publish", e) {
                            future_remote_protocol::remote_log!("{line}");
                        }
                        return;
                    }
                }
            }
            last_read = Some(tokio::time::Instant::now());
            if !retry_next_tick {
                last_generation = generation;
                needs_read = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_broker::FakeBroker;
    use crate::supervisor::{
        ownership_tests::QueueExecutor,
        test_support::{MemoryHost, TokioExecutor},
    };

    #[tokio::test]
    async fn unchanged_catalogue_generation_skips_store_reads() {
        let broker = FakeBroker::start().await;
        let host = Arc::new(MemoryHost::default());
        *host.directory.lock().unwrap() = Some((
            serde_json::json!({
                "pairId": "",
                "sessions": [{ "sessionId": "s1", "title": "s1", "lastMessageAt": 100 }],
                "version": "v1"
            }),
            serde_json::json!({
                "pairId": "",
                "workspaces": [{ "id": "w1", "name": "w" }],
                "version": "v1"
            }),
        ));
        // A host that reports generations is what the real DesktopHost does;
        // MemoryHost defaults to None so the older fixtures keep reading every
        // tick after mutating `directory` directly.
        *host.generation.lock().unwrap() = Some(1);
        let server = Arc::new(Supervisor::new(host.clone(), Arc::new(TokioExecutor)));
        let client = async_nats::connect(broker.url())
            .await
            .expect("connect to the fixture broker");
        let lane = tokio::spawn({
            let server = server.clone();
            async move {
                server
                    .catalog_loop(
                        server.access.current(),
                        Duration::from_millis(20),
                        client,
                        "pair_generation".to_string(),
                        secure::Transport::legacy_fixture(),
                    )
                    .await
            }
        });
        let subject = "p.pair_generation.state.sessions";
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while host.catalog_reads.lock().unwrap().is_empty()
            || broker.published_on(subject).is_empty()
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "initial catalogue never read"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        token::sleep_many_ticks().await;
        assert_eq!(
            host.catalog_reads.lock().unwrap().len(),
            1,
            "an unchanged generation must not re-read the store on every tick"
        );
        assert_eq!(broker.published_on(subject).len(), 1);

        // The next write moves the generation: exactly one tick reads and
        // publishes it, then the lane goes quiet again.
        *host.directory.lock().unwrap() = Some((
            serde_json::json!({
                "pairId": "",
                "sessions": [{ "sessionId": "s1", "title": "renamed", "lastMessageAt": 100 }],
                "version": "v1"
            }),
            serde_json::json!({
                "pairId": "",
                "workspaces": [{ "id": "w1", "name": "w" }],
                "version": "v1"
            }),
        ));
        *host.generation.lock().unwrap() = Some(2);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while host.catalog_reads.lock().unwrap().len() < 2 || broker.published_on(subject).len() < 2
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "a moved generation was never read and published"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        token::sleep_many_ticks().await;
        assert_eq!(
            host.catalog_reads.lock().unwrap().len(),
            2,
            "the bumped generation is read once, not every tick"
        );
        assert_eq!(broker.published_on(subject).len(), 2);

        lane.abort();
        server.shutdown(Duration::from_secs(2)).await.unwrap();
        broker.shutdown();
    }

    /// Sleep long enough for several 20 ms ticks to pass without reaching the
    /// 30-tick fallback recheck, so a skipped tick is observable and a fallback
    /// is not what the assertion sees.
    mod token {
        pub(super) async fn sleep_many_ticks() {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        }
    }

    #[tokio::test]
    async fn catalogue_reads_skip_invalidated_epochs_before_registration() {
        let host = Arc::new(MemoryHost::default());
        let executor = Arc::new(QueueExecutor::default());
        let server = Supervisor::new(host.clone(), executor.clone());
        let epoch = server.access.current();
        server.access.invalidate(|| {});
        assert!(server.catalog_snapshot(epoch, "pair_old").await.is_none());
        assert!(executor.native.lock().unwrap().is_empty());
        assert!(host.catalog_reads.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn cancelled_catalogue_reader_keeps_native_completion_owned() {
        let host = Arc::new(MemoryHost::default());
        let executor = Arc::new(QueueExecutor::default());
        let server = Supervisor::new(host.clone(), executor.clone());
        let mut read = Box::pin(server.catalog_snapshot(server.access.current(), "pair_first"));
        assert!(futures::poll!(&mut read).is_pending());
        assert_eq!(executor.native.lock().unwrap().len(), 1);
        drop(read);
        assert!(server.wait_tasks(Duration::from_millis(1)).await.is_err());
        executor.run_native_reverse();
        server.wait_tasks(Duration::from_secs(1)).await.unwrap();
        assert!(
            host.catalog_reads.lock().unwrap().is_empty(),
            "a cancelled queued read must not touch storage"
        );
    }

    #[tokio::test]
    async fn delayed_catalogue_read_cannot_cross_stop_or_instance_boundaries() {
        let first_host = Arc::new(MemoryHost::default());
        let second_host = Arc::new(MemoryHost::default());
        let executor = Arc::new(QueueExecutor::default());
        let first = Supervisor::new(first_host.clone(), executor.clone());
        let second = Supervisor::new(second_host.clone(), executor.clone());
        let mut stale = Box::pin(first.catalog_snapshot(first.access.current(), "pair_first"));
        let mut current = Box::pin(second.catalog_snapshot(second.access.current(), "pair_second"));
        assert!(futures::poll!(&mut stale).is_pending());
        assert!(futures::poll!(&mut current).is_pending());
        first.access.invalidate(|| {});
        executor.run_native_reverse();
        assert!(stale.await.is_none());
        assert!(current.await.is_some());
        first.wait_tasks(Duration::from_secs(1)).await.unwrap();
        second.wait_tasks(Duration::from_secs(1)).await.unwrap();
        assert!(first_host.catalog_reads.lock().unwrap().is_empty());
        assert_eq!(*second_host.catalog_reads.lock().unwrap(), ["pair_second"]);
    }
    #[tokio::test]
    async fn running_catalogue_read_survives_cancellation_until_native_work_finishes() {
        let host = Arc::new(MemoryHost::default());
        let (entered, observed) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        *host.catalog_pause.lock().unwrap() = Some((entered, released));
        let server = Supervisor::new(
            host.clone(),
            Arc::new(crate::supervisor::test_support::TokioExecutor),
        );
        let mut read = Box::pin(server.catalog_snapshot(server.access.current(), "pair_running"));
        assert!(futures::poll!(&mut read).is_pending());
        observed.await.unwrap();
        server.access.invalidate(|| {});
        assert!(
            read.await.is_none(),
            "invalidation drops the async receiver immediately"
        );
        assert!(
            server.wait_tasks(Duration::from_millis(1)).await.is_err(),
            "actual native work is still running"
        );
        release.send(()).unwrap();
        server.wait_tasks(Duration::from_secs(1)).await.unwrap();
        assert_eq!(*host.catalog_reads.lock().unwrap(), ["pair_running"]);
    }
}
