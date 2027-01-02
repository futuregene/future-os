//! Persistence lifecycle and unlocked durable history reads.
#[cfg(test)]
use super::JournalFailPoint;
use super::{
    is_buffered_delta, AppendFailure, EventBatchWriter, EventJournalState, RunProjectionSnapshot,
    SseBroadcaster, SseEvent,
};

fn validate_memory_boundary(
    run: &super::RunState,
    journal: &super::EventJournalState,
) -> anyhow::Result<()> {
    if let Some((session_idx, loose_idx)) = journal.memory_boundary {
        anyhow::ensure!(
            run.run_id.is_empty() && journal.session_idx == session_idx && run.idx == loose_idx,
            "ephemeral events have been produced; create another session to enable persistence"
        );
    }
    Ok(())
}

impl SseBroadcaster {
    #[cfg(test)]
    pub(crate) fn configure_legacy_journal(
        &self,
        session_id: impl Into<String>,
        manager: &crate::session::Manager,
    ) -> anyhow::Result<()> {
        let session_id = session_id.into();
        manager.storage()?.bind_legacy_events(&session_id)?;
        self.configure_journal_inner(session_id, manager, true, false)
    }

    /// Bind this session's broadcaster to the Agent-owned SQLite writer.
    /// Tests and short-lived utility broadcasters may intentionally remain
    /// memory-only by never calling this method.
    pub fn configure_journal(
        &self,
        session_id: impl Into<String>,
        manager: &crate::session::Manager,
    ) -> anyhow::Result<()> {
        self.configure_journal_inner(session_id.into(), manager, true, true)
    }

    pub(crate) fn configure_created_journal(
        &self,
        session_id: String,
        manager: &crate::session::Manager,
    ) -> anyhow::Result<()> {
        self.configure_journal_inner(session_id, manager, false, true)
    }

    fn configure_journal_inner(
        &self,
        session_id: String,
        manager: &crate::session::Manager,
        reserve: bool,
        migrate: bool,
    ) -> anyhow::Result<()> {
        {
            let run = self.run.lock();
            let journal = self.journal.lock();
            validate_memory_boundary(&run, &journal)?;
            if !journal.session_id.is_empty() && journal.session_id != session_id {
                anyhow::bail!(
                    "event journal is permanently owned by session {}; cannot rebind to {}",
                    journal.session_id,
                    session_id
                );
            }
        }
        let result = (|| {
            let store = manager.storage()?.clone();
            if reserve {
                store.bind_events(&session_id)?;
            }
            if migrate {
                manager.prepare_session(&session_id)?;
            }
            let (identity, (session_idx, loose_idx), segmented) =
                store.journal_binding(&session_id)?;
            // Binding/replaying history must not allocate one native thread
            // per resident session. Start the writer on the first append.
            Ok::<_, anyhow::Error>((store, session_idx, loose_idx, segmented, identity))
        })();
        let mut run = self.run.lock();
        let mut journal = self.journal.lock();
        validate_memory_boundary(&run, &journal)?;
        if !journal.session_id.is_empty() && journal.session_id != session_id {
            anyhow::bail!(
                "event journal is permanently owned by session {}; cannot rebind to {}",
                journal.session_id,
                session_id
            );
        }
        journal.session_id = session_id;
        match result {
            Ok((store, session_idx, loose_idx, segmented, identity)) => {
                journal.storage_identity = Some(identity);
                journal.memory_boundary = None;
                journal.segmented = segmented;
                if run.run_id.is_empty() {
                    run.idx = loose_idx;
                }
                journal.store = Some(store);
                journal.session_idx = session_idx;
                journal.closed = false;
                self.journal_health.clear();
                Ok(())
            }
            Err(error) => {
                self.journal_health
                    .fail(format!("event storage unavailable: {error}"));
                Err(error)
            }
        }
    }

    pub fn set_persistence_interrupt(
        &self,
        interrupt_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        self.journal_health.set_interrupt(interrupt_flag);
    }

    pub(crate) fn take_tool_result_entry_id(&self, tool: &str) -> Option<String> {
        let mut journal = self.journal.lock();
        if !journal.segmented {
            return None;
        }
        journal.content_sequence.take_result_entry(tool)
    }

    pub(crate) fn uses_segmented_storage(&self) -> bool {
        self.journal.lock().segmented
    }

    pub(crate) fn has_started_run(&self) -> bool {
        !self.run.lock().run_id.is_empty()
    }

    /// Select memory delivery before a prompt is admitted. The old actor is
    /// drained and joined before exposing the new mode; it cannot persist a
    /// later ephemeral body. A failed drain leaves admission closed.
    pub(crate) fn use_memory_journal(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.has_started_run(),
            "persistence mode is fixed after a run starts"
        );
        let writer = {
            let mut journal = self.journal.lock();
            anyhow::ensure!(!journal.closed, "event persistence is closed");
            journal.closed = true;
            journal.writer.take()
        };
        if let Some(mut writer) = writer {
            if let Err(error) = writer.shutdown() {
                self.journal_health
                    .fail(format!("could not enter ephemeral mode: {error:#}"));
                return Err(error);
            }
        }
        let mut run = self.run.lock();
        let mut journal = self.journal.lock();
        journal.memory_boundary = Some((journal.session_idx, run.idx));
        run.projection_events.limit(8 * 1024 * 1024);
        journal.segmented = false;
        journal.store = None;
        journal.storage_identity = None;
        journal.closed = false;
        self.journal_health.clear();
        Ok(())
    }

    pub fn persistence_error(&self) -> Option<String> {
        self.journal_health.error()
    }

    pub(crate) fn fail_persistence(&self, error: impl std::fmt::Display) {
        self.journal_health
            .fail(format!("transcript persistence failed: {error}"));
    }

    pub(crate) fn journal_metrics(&self) -> serde_json::Value {
        let journal = self.journal.lock();
        serde_json::json!({"segmented":journal.segmented,"memoryOnly":journal.memory_boundary.is_some(),
            "pending":journal.writer.as_ref().map(|writer| writer.admission.snapshot()),
            "bodyQueueEvents":journal.writer.as_ref().map(|writer|writer.sender.len()),
            "controlQueueCommands":journal.writer.as_ref().map(|writer|writer.control.sender.len()),
            "writer":self.journal_health.metrics.snapshot()})
    }

    pub(crate) fn journal_session_id(&self) -> String {
        self.journal.lock().session_id.clone()
    }

    /// Fence all admitted writes without retaining broadcaster locks while the
    /// writer commits. A later producer may enqueue behind this FIFO barrier.
    pub(crate) fn flush_journal(&self) -> anyhow::Result<()> {
        let receipt = {
            let mut journal = self.journal.lock();
            if cfg!(test) && std::mem::take(&mut journal.fail_flush) {
                return Err(anyhow::anyhow!("injected event journal drain failure"));
            }
            journal
                .writer
                .as_ref()
                .map(|writer| writer.control.queue_flush())
                .transpose()?
        };
        if let Some(receipt) = receipt {
            receipt
                .recv()
                .map_err(|_| anyhow::anyhow!("event persistence worker is unavailable"))?
                .map_err(anyhow::Error::msg)?;
        }
        Ok(())
    }

    /// Await a durable causal boundary without blocking a Tokio worker or
    /// holding broadcaster locks. Dropping the future does not cancel the
    /// already-admitted write or its actor-owned memory reservation.
    pub(crate) async fn flush_journal_async(&self) -> anyhow::Result<()> {
        let result = async {
            if let Some(error) = self.persistence_error() {
                anyhow::bail!(error);
            }
            let control = {
                let mut journal = self.journal.lock();
                if cfg!(test) && std::mem::take(&mut journal.fail_flush) {
                    anyhow::bail!("injected event journal drain failure");
                }
                if journal.closed {
                    anyhow::bail!("event persistence is closed");
                }
                journal
                    .writer
                    .as_ref()
                    .map(|writer| writer.control.queue_async_flush())
                    .transpose()?
            };
            if let Some(control) = control {
                control
                    .await
                    .map_err(|_| anyhow::anyhow!("event commit acknowledgment lost"))?
                    .map_err(anyhow::Error::msg)?;
            }
            if let Some(error) = self.persistence_error() {
                anyhow::bail!(error);
            }
            Ok(())
        }
        .await;
        if let Err(error) = &result {
            self.journal_health
                .fail(format!("event durability barrier failed: {error:#}"));
        }
        result
    }

    /// The terminal event was committed with its transcript marker. Publish
    /// that exact record without enqueuing another copy or reserving a cursor.
    pub(crate) async fn publish_committed_terminal(&self) -> anyhow::Result<()> {
        let (scope, after) = {
            let run = self.run.lock();
            (
                crate::session::content::stream::StreamIdentity {
                    session_id: self.journal_session_id(),
                    run_id: run.run_id.clone(),
                    epoch: run.epoch,
                },
                run.idx - 1,
            )
        };
        let store = self
            .journal
            .lock()
            .store
            .clone()
            .ok_or_else(|| anyhow::anyhow!("canonical event storage is unavailable"))?;
        let query_scope = scope.clone();
        let page = tokio::task::spawn_blocking(move || {
            store.segmented_stream_page(&query_scope, after, 1)
        })
        .await??;
        let event = page
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("committed terminal replay record missing"))?;
        anyhow::ensure!(
            event.event_type == "agent_end" && event.idx == after + 1,
            "unexpected event at terminal publication boundary"
        );
        let mut run = self.run.lock();
        anyhow::ensure!(
            run.run_id == scope.run_id && run.epoch == scope.epoch && run.idx == event.idx,
            "run changed before terminal publication"
        );
        run.idx += 1;
        run.record_event(&event, true);
        // The committed terminal never goes through `broadcast_stamped`; this is
        // its equivalent terminal gate. Captured under the same lock that
        // recorded it, so the cursor is exactly this terminal's.
        let settled = (run.projection_complete && !run.projection_events.over_budget())
            .then(|| super::replay::CapturedSnapshot::capture(&run));
        let session = event.session_id.clone();
        let _ = self.tx.send(event);
        drop(run);
        if let Some(captured) = settled {
            self.keep_settled_projection(&session, captured);
        }
        Ok(())
    }

    /// Release a settled session's native worker without closing its durable
    /// journal. History reads stay thread-free; a later append starts a new
    /// ordered worker. Never retire failed/pending storage as if it succeeded.
    pub(crate) fn retire_journal_writer(&self) -> anyhow::Result<()> {
        let mut journal = self.journal.lock();
        if let Some(error) = self.persistence_error() {
            anyhow::bail!(error);
        }
        if let Some(writer) = journal.writer.as_mut() {
            writer.shutdown()?;
        }
        journal.writer = None;
        Ok(())
    }

    /// Close admission first, then drain and join outside the lifecycle lock.
    /// No producer can recreate a session after the deletion fence returns.
    pub(crate) fn shutdown_journal(&self) -> anyhow::Result<()> {
        let writer = {
            let mut journal = self.journal.lock();
            journal.closed = true;
            journal.store = None;
            journal.writer.take()
        };
        self.journal_health.clear_interrupt();
        match writer {
            Some(mut writer) => writer.shutdown(),
            None => Ok(()),
        }
    }

    pub fn close_journal(&self) {
        let writer = {
            let mut journal = self.journal.lock();
            journal.closed = true;
            journal.store = None;
            journal.writer.take()
        };
        self.journal_health.clear_interrupt();
        drop(writer);
    }

    pub fn recover_storage(&self) -> anyhow::Result<()> {
        let (store, sender) = {
            let journal = self.journal.lock();
            let store = journal
                .store
                .clone()
                .ok_or_else(|| anyhow::anyhow!("event storage is not configured"))?;
            let sender = journal.writer.as_ref().map(|writer| writer.control.clone());
            (store, sender)
        };
        store.db.call(|db| {
            let tx = db.transaction()?;
            tx.execute("INSERT INTO storage_meta(key,value) VALUES ('health','ok') ON CONFLICT(key) DO UPDATE SET value='ok'", [])?;
            tx.commit()?;
            Ok(())
        })?;
        if let Some(sender) = sender {
            sender
                .queue_flush()?
                .recv()
                .map_err(|_| anyhow::anyhow!("event persistence worker is unavailable"))?
                .map_err(anyhow::Error::msg)?;
        }
        self.journal_health.clear();
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn fail_next_append(&self) {
        self.journal.lock().fail_at = Some(JournalFailPoint::Append);
    }

    /// Make the next `count` batch commits fail the way a transient storage
    /// failure does: the events stay buffered, health is marked, and the reply
    /// waits for the retry.
    #[cfg(test)]
    pub(crate) fn inject_commit_failures(&self, count: usize) {
        let mut journal = self.journal.lock();
        if journal.writer.is_none() {
            if let Some(store) = journal.store.clone() {
                journal.writer = Some(
                    EventBatchWriter::new(
                        store,
                        journal.session_id.clone(),
                        self.journal_health.clone(),
                    )
                    .unwrap(),
                );
            }
        }
        if let Some(writer) = journal.writer.as_ref() {
            writer.health.inject_commit_failures(count);
        }
    }

    /// Arm the next completion-time drain to fail **without** marking the journal
    /// unhealthy, so `prompt_internal`'s drain guard sees a healthy journal and
    /// still finds the drain failing.
    ///
    /// The error a live drain reports is reachable in production — a worker that
    /// died before answering a durable append, or a store that can no longer
    /// commit the batch — but both make an *append* fail first, which marks the
    /// journal unhealthy and takes the guard's other branch. That is why this
    /// stage needs the error injected rather than provoked.
    #[cfg(test)]
    pub(crate) fn fail_next_flush(&self) {
        self.journal.lock().fail_flush = true;
    }

    #[cfg(test)]
    pub(super) fn fail_at(&self, point: JournalFailPoint) {
        self.journal.lock().fail_at = Some(point);
    }

    #[cfg(test)]
    pub(super) fn journal_commit_count(&self) -> u64 {
        self.journal
            .lock()
            .writer
            .as_ref()
            .map_or(0, EventBatchWriter::commit_count)
    }

    pub fn session_events_since(&self, since_idx: i64) -> anyhow::Result<Vec<SseEvent>> {
        Ok(self.read_journal_since("", since_idx, true)?.1)
    }

    pub(super) fn append_journal(
        journal: &mut EventJournalState,
        health: &std::sync::Arc<super::EventJournalHealth>,
        event: &SseEvent,
        canonical_data: Option<serde_json::Value>,
        bytes: usize,
    ) -> Result<Option<super::journal_writer::AppendReceipt>, AppendFailure> {
        #[cfg(test)]
        if journal.fail_at.take().is_some() {
            return Err(AppendFailure::Unavailable(
                "injected event persistence failure".to_string(),
            ));
        }
        debug_assert!(!journal.closed);
        if journal.writer.is_none() {
            let Some(store) = journal.store.as_ref() else {
                return Ok(None);
            };
            journal.writer = Some(
                EventBatchWriter::new(store.clone(), journal.session_id.clone(), health.clone())
                    .map_err(|error| {
                        AppendFailure::Unavailable(format!(
                            "cannot start event persistence worker: {error:#}"
                        ))
                    })?,
            );
        }
        let writer = journal.writer.as_ref().expect("writer started");
        let event_type = event.event_type.clone();
        let mut event = serde_json::to_value(event).map_err(|error| {
            AppendFailure::Unavailable(format!("event serialization failed: {error}"))
        })?;
        if journal.segmented {
            event["content_fields"] = event["data"]
                .as_str()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .and_then(|data| {
                    data.get("content_refs")
                        .and_then(serde_json::Value::as_object)
                        .map(|refs| serde_json::json!(refs.keys().collect::<Vec<_>>()))
                })
                .unwrap_or_else(|| serde_json::json!([]));
            event["data"] = canonical_data.expect("canonical event prepared");
            writer.enqueue(event, !is_buffered_delta(&event_type), bytes)
        } else {
            writer
                .append(event, !is_buffered_delta(&event_type))
                .map(|_| None)
        }
    }

    pub(super) fn read_journal_since(
        &self,
        run_id: &str,
        since_idx: i64,
        session_scope: bool,
    ) -> anyhow::Result<(bool, Vec<SseEvent>)> {
        let (known, events, _) = self.read_journal_page(run_id, since_idx, session_scope, None)?;
        Ok((known, events))
    }

    #[cfg(test)]
    pub(super) fn read_journal(&self, run_id: &str) -> anyhow::Result<Vec<SseEvent>> {
        let (_, events, snapshot) = self.read_journal_page(run_id, -1, false, None)?;
        Ok(snapshot.map_or(events, |s| s.events))
    }

    pub(super) fn read_journal_page(
        &self,
        run_id: &str,
        since_idx: i64,
        session_scope: bool,
        limit: Option<usize>,
    ) -> anyhow::Result<(bool, Vec<SseEvent>, Option<RunProjectionSnapshot>)> {
        if let Some(error) = self.persistence_error() {
            anyhow::bail!(error);
        }
        let (store, session_id, flushed) = {
            let journal = self.journal.lock();
            let Some(store) = journal.store.as_ref() else {
                return Ok((false, Vec::new(), None));
            };
            (
                store.clone(),
                journal.session_id.clone(),
                journal
                    .writer
                    .as_ref()
                    .map(|writer| writer.control.queue_flush())
                    .transpose()?,
            )
        };
        // The FIFO flush fences every append that preceded this read. Wait
        // outside both broadcaster locks; later appends may enqueue normally.
        #[cfg(test)]
        let notify = self.journal.lock().read_flush_queued.clone();
        #[cfg(test)]
        if let Some(notify) = notify {
            let _ = notify.send(());
        }
        if let Some(flushed) = flushed {
            flushed
                .recv()
                .map_err(|_| anyhow::anyhow!("event persistence worker is unavailable"))?
                .map_err(anyhow::Error::msg)?;
        }
        let page = store.replay_page(&session_id, run_id, since_idx, session_scope, limit)?;
        let snapshot = page.snapshot.map(|snapshot| RunProjectionSnapshot {
            run_id: snapshot.run_id,
            epoch: snapshot.epoch,
            run_sequence: snapshot.run_sequence,
            cursor: snapshot.cursor,
            events: snapshot.events,
        });
        Ok((page.known, page.events, snapshot))
    }
}
