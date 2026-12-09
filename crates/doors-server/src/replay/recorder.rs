//! Replay v1 recorder state machine (mirrors `server-community/replay/ReplayRecorder.ts`).
//!
//! Owns the active `ReplaySessionBuffer`, checkpoint schedule (anchor + modulo +
//! final), error isolation/threshold, access account list, and a non-blocking
//! FIFO persist worker that talks to `ReplayLifecycleClient` off the 60 Hz tick thread.

use crate::authority::{
    ReplayCounterPatch, ReplayLifecycleClient, ReplayLifecycleStatus, ReplayLifecycleUpdatePatch,
};
use crate::replay::buffer::{FinalizingSession, ReplayBufferConfig, ReplaySessionBuffer};
use crate::replay::types::{
    AuthoritativeEvent, MatchInitEvent, MatchMetadata, RecordedActionRow, RecordedInitialState,
    RecordedTickEvents, RecordedTickInputs, SimActionEffect,
};
use crossbeam_channel::{Sender, TrySendError, bounded};
use doors_sim::TICK_HZ;
use doors_sim::checkpoint::Checkpoint;
use doors_sim::player::TickSelectedInput;
use std::collections::HashMap;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

/// Consecutive `on_tick` failures before `mark_failed`.
pub const REPLAY_RECORDER_TICK_ERROR_THRESHOLD: u32 = 3;

/// Supported minimum checkpoint interval (seconds).
pub const CHECKPOINT_INTERVAL_SECONDS_MIN: f64 = 1.0;
/// Supported maximum checkpoint interval (seconds).
pub const CHECKPOINT_INTERVAL_SECONDS_MAX: f64 = 60.0;
/// Shipped default checkpoint interval (seconds) = 300 ticks at 60 Hz.
pub const CHECKPOINT_INTERVAL_SECONDS_DEFAULT: f64 = 5.0;
/// Env var for checkpoint interval override.
pub const REPLAY_CHECKPOINT_INTERVAL_SECONDS_ENV: &str = "REPLAY_CHECKPOINT_INTERVAL_SECONDS";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CheckpointIntervalConfig {
    pub interval_seconds: f64,
    pub interval_ticks: u32,
    pub clamped: bool,
}

pub fn resolve_checkpoint_interval(seconds: f64) -> Result<CheckpointIntervalConfig, String> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err(format!(
            "checkpointIntervalSeconds must be a positive finite number, got {seconds}"
        ));
    }
    let mut interval_seconds = seconds;
    let mut clamped = false;
    if interval_seconds > CHECKPOINT_INTERVAL_SECONDS_MAX {
        eprintln!(
            "[replay-checkpoint] checkpointIntervalSeconds={seconds} exceeds max {CHECKPOINT_INTERVAL_SECONDS_MAX}s; clamping"
        );
        interval_seconds = CHECKPOINT_INTERVAL_SECONDS_MAX;
        clamped = true;
    }
    let interval_ticks = (interval_seconds * f64::from(TICK_HZ)).round() as u32;
    if interval_ticks < 1 {
        return Err(format!(
            "checkpointIntervalSeconds={seconds} yields intervalTicks < 1"
        ));
    }
    Ok(CheckpointIntervalConfig {
        interval_seconds,
        interval_ticks,
        clamped,
    })
}

pub fn checkpoint_interval_from_env() -> CheckpointIntervalConfig {
    match std::env::var(REPLAY_CHECKPOINT_INTERVAL_SECONDS_ENV) {
        Ok(raw) if !raw.trim().is_empty() => match raw.trim().parse::<f64>() {
            Ok(val) => match resolve_checkpoint_interval(val) {
                Ok(cfg) => cfg,
                Err(e) => {
                    eprintln!("[replay-checkpoint] {e}; using default");
                    resolve_checkpoint_interval(CHECKPOINT_INTERVAL_SECONDS_DEFAULT).unwrap()
                }
            },
            Err(_) => {
                eprintln!(
                    "[replay-checkpoint] {REPLAY_CHECKPOINT_INTERVAL_SECONDS_ENV}={raw:?} is not a number; using default"
                );
                resolve_checkpoint_interval(CHECKPOINT_INTERVAL_SECONDS_DEFAULT).unwrap()
            }
        },
        _ => resolve_checkpoint_interval(CHECKPOINT_INTERVAL_SECONDS_DEFAULT).unwrap(),
    }
}

/// Kill switch: enabled by default; disabled with `REPLAY_RECORDING_ENABLED=0|false|off|no`.
pub fn is_replay_recording_enabled() -> bool {
    is_replay_recording_enabled_value(std::env::var("REPLAY_RECORDING_ENABLED").ok().as_deref())
}

pub fn is_replay_recording_enabled_value(raw: Option<&str>) -> bool {
    let Some(val) = raw else {
        return true;
    };
    let norm = val.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return true;
    }
    !matches!(norm.as_str(), "0" | "false" | "off" | "no")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalizeReason {
    MatchEnd,
    MatchDraw,
}

impl FinalizeReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::MatchEnd => "matchEnd",
            Self::MatchDraw => "matchDraw",
        }
    }
}

struct FinalizePersistOp {
    runtime_match_id: String,
    reason: FinalizeReason,
    counters: ReplayCounterPatch,
    session: FinalizingSession,
    access_account_ids: Vec<String>,
}

enum PersistOp {
    Start {
        runtime_match_id: String,
    },
    Update {
        runtime_match_id: String,
        status: ReplayLifecycleStatus,
        error: Option<String>,
        counters: Option<ReplayCounterPatch>,
    },
    Finalize(Box<FinalizePersistOp>),
    Barrier {
        done: std::sync::mpsc::Sender<()>,
    },
}

struct ActiveRecording {
    runtime_match_id: String,
    reached_live: bool,
    ticks_observed: u64,
    input_ticks: u64,
    event_ticks: u64,
    error_count: u64,
    consecutive_tick_errors: u32,
    init_tick: Option<u32>,
    buffer: ReplaySessionBuffer,
    checkpoint_anchor_captured: bool,
    checkpoint_captured_count: u32,
    checkpoint_last_tick: Option<u32>,
    checkpoint_error_count: u32,
}

impl ActiveRecording {
    fn counter_patch(&self) -> ReplayCounterPatch {
        ReplayCounterPatch {
            ticks_observed: self.ticks_observed,
            input_ticks: self.input_ticks,
            event_ticks: self.event_ticks,
            error_count: self.error_count,
        }
    }
}

pub struct ReplayRecorder {
    persist_tx: Option<Sender<PersistOp>>,
    persist_thread: Option<JoinHandle<()>>,
    buffer_config: ReplayBufferConfig,
    checkpoint_interval: CheckpointIntervalConfig,
    active: Option<ActiveRecording>,
    attached: bool,
    duplicate_start_count: u64,
    noop_count: u64,
    access_by_match: HashMap<String, Vec<String>>,
}

impl ReplayRecorder {
    pub fn new(
        lifecycle: Arc<dyn ReplayLifecycleClient>,
        buffer_config: ReplayBufferConfig,
        checkpoint_interval: CheckpointIntervalConfig,
    ) -> Self {
        let (tx, rx) = bounded::<PersistOp>(64);
        let thread = thread::Builder::new()
            .name("doors-replay-persist".into())
            .spawn(move || persist_worker_loop(lifecycle, rx))
            .ok();
        Self {
            persist_tx: thread.as_ref().map(|_| tx),
            persist_thread: thread,
            buffer_config,
            checkpoint_interval,
            active: None,
            attached: true,
            duplicate_start_count: 0,
            noop_count: 0,
            access_by_match: HashMap::new(),
        }
    }

    pub fn is_attached(&self) -> bool {
        self.attached
    }

    pub fn ensure_attached(&mut self) {
        self.attached = true;
    }

    pub fn active_runtime_match_id(&self) -> Option<&str> {
        self.active.as_ref().map(|a| a.runtime_match_id.as_str())
    }

    pub fn checkpoint_interval(&self) -> CheckpointIntervalConfig {
        self.checkpoint_interval
    }

    pub fn duplicate_start_count(&self) -> u64 {
        self.duplicate_start_count
    }

    pub fn noop_count(&self) -> u64 {
        self.noop_count
    }

    pub fn active_counters(&self) -> Option<ReplayCounterPatch> {
        self.active.as_ref().map(ActiveRecording::counter_patch)
    }

    pub fn active_spilled_chunks(&self) -> usize {
        self.active
            .as_ref()
            .map_or(0, |a| a.buffer.spilled_chunk_count())
    }

    pub fn active_in_memory_bytes_est(&self) -> usize {
        self.active
            .as_ref()
            .map_or(0, |a| a.buffer.in_memory_bytes_est())
    }

    pub fn note_access_accounts(&mut self, runtime_match_id: &str, account_ids: Vec<String>) {
        if runtime_match_id.is_empty() {
            return;
        }
        if account_ids.is_empty() {
            self.access_by_match.remove(runtime_match_id);
        } else {
            self.access_by_match
                .insert(runtime_match_id.to_owned(), account_ids);
        }
    }

    fn take_access_accounts(&mut self, runtime_match_id: &str) -> Vec<String> {
        self.access_by_match
            .remove(runtime_match_id)
            .unwrap_or_default()
    }

    pub fn start_recording(&mut self, runtime_match_id: &str) {
        self.ensure_attached();
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.runtime_match_id == runtime_match_id)
        {
            self.duplicate_start_count += 1;
            return;
        }
        if self.active.is_some() {
            self.close_prior_row_for_new_id();
        }
        let id = runtime_match_id.to_owned();
        self.active = Some(ActiveRecording {
            runtime_match_id: id.clone(),
            reached_live: false,
            ticks_observed: 0,
            input_ticks: 0,
            event_ticks: 0,
            error_count: 0,
            consecutive_tick_errors: 0,
            init_tick: None,
            buffer: ReplaySessionBuffer::new(id.clone(), self.buffer_config.clone()),
            checkpoint_anchor_captured: false,
            checkpoint_captured_count: 0,
            checkpoint_last_tick: None,
            checkpoint_error_count: 0,
        });
        self.enqueue(PersistOp::Start {
            runtime_match_id: id,
        });
    }

    pub fn on_match_start(&mut self, runtime_match_id: &str, is_rotation: bool) {
        self.start_recording(runtime_match_id);
        if !is_rotation
            && let Some(active) = self.active.as_mut()
            && active.runtime_match_id == runtime_match_id
        {
            active.reached_live = true;
        }
    }

    pub fn on_match_init(
        &mut self,
        init_event: MatchInitEvent,
        metadata: MatchMetadata,
        start_checkpoint: Option<Checkpoint>,
    ) -> Result<(), String> {
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        let tick = init_event.applied_tick;
        if metadata.runtime_match_id != active.runtime_match_id {
            let err = format!(
                "metadata.runtimeMatchId {} !== session {}",
                metadata.runtime_match_id, active.runtime_match_id
            );
            self.fail_active_row(&err);
            return Err(err);
        }
        if let Some(cp) = &start_checkpoint
            && (cp.tick != tick || cp.runtime_match_id != active.runtime_match_id)
        {
            let err = "startCheckpoint tick or runtimeMatchId mismatch".to_owned();
            self.fail_active_row(&err);
            return Err(err);
        }
        active.init_tick = Some(tick);
        active.buffer.set_init(RecordedInitialState {
            runtime_match_id: active.runtime_match_id.clone(),
            capture_tick: tick,
            init: init_event,
            metadata,
            start_checkpoint,
        });
        Ok(())
    }

    pub fn on_tick<F>(
        &mut self,
        tick: u32,
        movement: Vec<TickSelectedInput>,
        actions: Vec<SimActionEffect>,
        events: Vec<AuthoritativeEvent>,
        mut capture_checkpoint_fn: F,
    ) -> Result<(), String>
    where
        F: FnMut(u32, &str) -> Checkpoint,
    {
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        active.ticks_observed += 1;
        active.input_ticks += 1;
        active.event_ticks += 1;

        let mut projected_actions = Vec::with_capacity(actions.len());
        for (i, effect) in actions.into_iter().enumerate() {
            let row = RecordedActionRow::from_effect(effect, i as u32);
            if row.tick() > tick {
                return self.handle_tick_error(format!(
                    "action tick {} is after envelope {tick}",
                    row.tick()
                ));
            }
            projected_actions.push(row);
        }

        if let Err(err) = active.buffer.put_inputs(RecordedTickInputs {
            tick,
            movement,
            actions: projected_actions,
        }) {
            return self.handle_tick_error(err);
        }

        if !events.is_empty()
            && let Err(err) = active.buffer.put_events(RecordedTickEvents { tick, events })
        {
            return self.handle_tick_error(err);
        }

        if let Err(reason) = active.buffer.commit_tick() {
            self.fail_active_row(&reason);
            return Err(reason);
        }
        active.consecutive_tick_errors = 0;

        // 9.2 checkpoint schedule: anchor + every N ticks.
        let due = !active.checkpoint_anchor_captured
            || tick.is_multiple_of(self.checkpoint_interval.interval_ticks);
        if due {
            let cp = capture_checkpoint_fn(tick, &active.runtime_match_id);
            if let Err(reason) = active.buffer.put_checkpoint(cp) {
                active.checkpoint_error_count += 1;
                self.fail_active_row(&reason);
                return Err(reason);
            }
            active.checkpoint_anchor_captured = true;
            active.checkpoint_captured_count += 1;
            active.checkpoint_last_tick = Some(tick);
        }

        Ok(())
    }

    pub fn on_checkpoint(&mut self, checkpoint: Checkpoint) -> Result<(), String> {
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        let cp_tick = checkpoint.tick;
        if let Err(reason) = active.buffer.put_checkpoint(checkpoint) {
            self.fail_active_row(&reason);
            return Err(reason);
        }
        active.checkpoint_anchor_captured = true;
        active.checkpoint_captured_count += 1;
        active.checkpoint_last_tick = Some(cp_tick);
        Ok(())
    }

    pub fn on_match_end<F>(
        &mut self,
        tick: u32,
        reason: FinalizeReason,
        mut capture_checkpoint_fn: F,
    ) where
        F: FnMut(u32, &str) -> Checkpoint,
    {
        if let Some(active) = self.active.as_mut()
            && active.checkpoint_last_tick != Some(tick)
        {
            let cp = capture_checkpoint_fn(tick, &active.runtime_match_id);
            if let Err(err) = active.buffer.put_checkpoint(cp) {
                active.checkpoint_error_count += 1;
                self.fail_active_row(&err);
                return;
            }
            active.checkpoint_anchor_captured = true;
            active.checkpoint_captured_count += 1;
            active.checkpoint_last_tick = Some(tick);
        }
        self.begin_finalize(reason);
    }

    pub fn begin_finalize(&mut self, reason: FinalizeReason) {
        let Some(active) = self.active.take() else {
            self.noop_count += 1;
            return;
        };
        let counters = active.counter_patch();
        let runtime_match_id = active.runtime_match_id.clone();
        let access_account_ids = self.take_access_accounts(&runtime_match_id);
        let session = active.buffer.into_finalizing();
        self.attached = false;

        self.enqueue(PersistOp::Finalize(Box::new(FinalizePersistOp {
            runtime_match_id,
            reason,
            counters,
            session,
            access_account_ids,
        })));
    }

    pub fn discard_active_without_recording(&mut self) {
        self.close_prior_row_for_new_id();
    }

    pub fn mark_failed(&mut self, error: &str) {
        if self.active.is_some() {
            self.fail_active_row(error);
        } else {
            self.noop_count += 1;
        }
    }

    pub fn shutdown(&mut self) {
        if self.active.is_some() {
            self.fail_active_row("clean-shutdown");
        } else {
            self.attached = false;
        }
        self.flush_persist();
        self.persist_tx.take();
        if let Some(handle) = self.persist_thread.take() {
            let _ = handle.join();
        }
    }

    /// Wait until all previously enqueued lifecycle persistence operations finish.
    pub fn flush_persist(&self) {
        let Some(tx) = &self.persist_tx else {
            return;
        };
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        if tx.send(PersistOp::Barrier { done: done_tx }).is_ok() {
            let _ = done_rx.recv();
        }
    }

    fn handle_tick_error(&mut self, err: String) -> Result<(), String> {
        let should_fail = if let Some(active) = self.active.as_mut() {
            active.error_count += 1;
            active.consecutive_tick_errors += 1;
            active.consecutive_tick_errors >= REPLAY_RECORDER_TICK_ERROR_THRESHOLD
        } else {
            false
        };
        if should_fail {
            self.fail_active_row(&err);
        }
        Err(err)
    }

    fn close_prior_row_for_new_id(&mut self) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        let counters = active.counter_patch();
        let (status, error) = if active.reached_live {
            (
                ReplayLifecycleStatus::Failed,
                "interrupted-by-new-match".to_owned(),
            )
        } else {
            (
                ReplayLifecycleStatus::Abandoned,
                "never-reached-live".to_owned(),
            )
        };
        let runtime_match_id = active.runtime_match_id.clone();
        self.access_by_match.remove(&runtime_match_id);
        active.buffer.mark_failed();
        self.enqueue(PersistOp::Update {
            runtime_match_id,
            status,
            error: Some(error),
            counters: Some(counters),
        });
    }

    fn fail_active_row(&mut self, error: &str) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        let counters = active.counter_patch();
        let runtime_match_id = active.runtime_match_id.clone();
        self.access_by_match.remove(&runtime_match_id);
        active.buffer.mark_failed();
        self.attached = false;
        self.enqueue(PersistOp::Update {
            runtime_match_id,
            status: ReplayLifecycleStatus::Failed,
            error: Some(truncate_error(error, 240)),
            counters: Some(counters),
        });
    }

    fn enqueue(&self, op: PersistOp) {
        let Some(tx) = &self.persist_tx else {
            return;
        };
        match tx.try_send(op) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                eprintln!("[replay-recorder] persist queue full; dropping op");
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }
}

impl Drop for ReplayRecorder {
    fn drop(&mut self) {
        self.persist_tx.take();
        if let Some(handle) = self.persist_thread.take() {
            let _ = handle.join();
        }
    }
}

fn truncate_error(error: &str, max: usize) -> String {
    if error.len() <= max {
        error.to_owned()
    } else {
        let end = max.saturating_sub(3);
        let mut prefix = String::new();
        for ch in error.chars() {
            if prefix.len() + ch.len_utf8() > end {
                break;
            }
            prefix.push(ch);
        }
        format!("{prefix}...")
    }
}

fn persist_worker_loop(
    lifecycle: Arc<dyn ReplayLifecycleClient>,
    rx: crossbeam_channel::Receiver<PersistOp>,
) {
    let mut row_ids: HashMap<String, u64> = HashMap::new();

    for op in rx {
        match op {
            PersistOp::Start { runtime_match_id } => {
                match lifecycle
                    .get_by_runtime_match_id(runtime_match_id.clone())
                    .blocking_recv()
                {
                    Ok(Ok(Some(existing))) => {
                        if existing.status == ReplayLifecycleStatus::Recording {
                            row_ids.insert(runtime_match_id, existing.id);
                        }
                        continue;
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => {
                        eprintln!("[replay-recorder] get_by_runtime_match_id failed: {e}");
                    }
                    Err(_) => continue,
                }
                match lifecycle
                    .insert_recording(runtime_match_id.clone())
                    .blocking_recv()
                {
                    Ok(Ok(row)) => {
                        row_ids.insert(runtime_match_id, row.id);
                    }
                    Ok(Err(e)) => {
                        eprintln!("[replay-recorder] insert_recording failed: {e}");
                    }
                    Err(_) => {}
                }
            }
            PersistOp::Update {
                runtime_match_id,
                status,
                error,
                counters,
            } => {
                let Some(row_id) = resolve_row_id(&lifecycle, &mut row_ids, &runtime_match_id)
                else {
                    continue;
                };
                if let Ok(Err(e)) = lifecycle
                    .update(
                        row_id,
                        ReplayLifecycleUpdatePatch {
                            status,
                            error,
                            counters,
                        },
                    )
                    .blocking_recv()
                {
                    eprintln!("[replay-recorder] update({row_id}) failed: {e}");
                }
                if matches!(
                    status,
                    ReplayLifecycleStatus::Failed | ReplayLifecycleStatus::Abandoned
                ) {
                    row_ids.remove(&runtime_match_id);
                }
            }
            PersistOp::Finalize(fin) => {
                let FinalizePersistOp {
                    runtime_match_id,
                    reason,
                    counters,
                    session,
                    access_account_ids,
                } = *fin;
                let Some(row_id) = resolve_row_id(&lifecycle, &mut row_ids, &runtime_match_id)
                else {
                    eprintln!(
                        "[replay-recorder] beginFinalize missing durable row for {runtime_match_id}"
                    );
                    continue;
                };
                if let Ok(Err(e)) = lifecycle
                    .update(
                        row_id,
                        ReplayLifecycleUpdatePatch {
                            status: ReplayLifecycleStatus::Finalizing,
                            error: Some(format!("beginFinalize:{}", reason.as_str())),
                            counters: Some(counters),
                        },
                    )
                    .blocking_recv()
                {
                    eprintln!("[replay-recorder] update finalizing({row_id}) failed: {e}");
                    fail_row(&lifecycle, row_id, &format!("finalize-update-failed: {e}"));
                    row_ids.remove(&runtime_match_id);
                    continue;
                }

                let bytes = match session.serialize_to_bytes_sync() {
                    Ok(b) if !b.is_empty() => b,
                    Ok(_) => {
                        fail_row(&lifecycle, row_id, "finalize-verify-failed: empty-bytes");
                        row_ids.remove(&runtime_match_id);
                        continue;
                    }
                    Err(e) => {
                        fail_row(&lifecycle, row_id, &format!("finalize-write-failed: {e}"));
                        row_ids.remove(&runtime_match_id);
                        continue;
                    }
                };

                match lifecycle
                    .finalize(row_id, runtime_match_id.clone(), bytes, access_account_ids)
                    .blocking_recv()
                {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => {
                        fail_row(&lifecycle, row_id, &format!("finalize-write-failed: {e}"));
                    }
                    Err(_) => {
                        fail_row(&lifecycle, row_id, "finalize-write-failed: channel-closed");
                    }
                }
                row_ids.remove(&runtime_match_id);
            }
            PersistOp::Barrier { done } => {
                let _ = done.send(());
            }
        }
    }
}

fn resolve_row_id(
    lifecycle: &Arc<dyn ReplayLifecycleClient>,
    cache: &mut HashMap<String, u64>,
    runtime_match_id: &str,
) -> Option<u64> {
    if let Some(&id) = cache.get(runtime_match_id) {
        return Some(id);
    }
    match lifecycle
        .get_by_runtime_match_id(runtime_match_id.to_owned())
        .blocking_recv()
    {
        Ok(Ok(Some(row))) => {
            cache.insert(runtime_match_id.to_owned(), row.id);
            Some(row.id)
        }
        _ => None,
    }
}

fn fail_row(lifecycle: &Arc<dyn ReplayLifecycleClient>, row_id: u64, reason: &str) {
    let _ = lifecycle
        .update(
            row_id,
            ReplayLifecycleUpdatePatch {
                status: ReplayLifecycleStatus::Failed,
                error: Some(truncate_error(reason, 240)),
                counters: None,
            },
        )
        .blocking_recv();
}
