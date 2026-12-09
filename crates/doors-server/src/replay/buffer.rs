//! Bounded-memory replay session buffer with disk spill (D4).
//!
//! Keeps the current chunk of `RecordedTickInputs`, `RecordedTickEvents`, and
//! `Checkpoint`s in memory up to `spill_threshold_bytes` (default 2 MiB).
//! Once the in-memory estimate reaches the threshold, the completed chunk is
//! handed off to a background disk-spill writer (when a Tokio runtime is active,
//! or written inline in synchronous unit tests) and the in-memory buffers are
//! shrunk back to 0 so a 15-minute full room cannot grow RSS without limit.

use crate::replay::container::{ReplayContainer, build_replay_container};
use crate::replay::encoding::encode_replay_container;
use crate::replay::types::{RecordedInitialState, RecordedTickEvents, RecordedTickInputs};
use doors_sim::TICK_HZ;
use doors_sim::checkpoint::Checkpoint;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Default per-session in-memory byte threshold before spilling a chunk to disk.
pub const DEFAULT_SPILL_THRESHOLD_BYTES: usize = 2 * 1024 * 1024; // 2 MiB

/// Maximum recorded ticks per match (3 hours at 60 Hz, matches `replaySessionBuffer.ts`).
pub const MAX_RECORDING_TICKS: u32 = 3 * 60 * 60 * TICK_HZ;

/// Total estimated bytes cap across memory + spilled chunks (512 MiB).
pub const MAX_TOTAL_BYTES_EST: usize = 512 * 1024 * 1024;

static SPILL_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferStatus {
    Recording,
    Finalizing,
    Failed,
    Discarded,
}

#[derive(Debug, Clone)]
pub struct ReplayBufferConfig {
    pub spill_threshold_bytes: usize,
    pub max_recording_ticks: u32,
    pub max_total_bytes_est: usize,
    pub spill_root_dir: Option<PathBuf>,
}

impl Default for ReplayBufferConfig {
    fn default() -> Self {
        let spill_root_dir = std::env::var("REPLAY_SPILL_DIR")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Self {
            spill_threshold_bytes: DEFAULT_SPILL_THRESHOLD_BYTES,
            max_recording_ticks: MAX_RECORDING_TICKS,
            max_total_bytes_est: MAX_TOTAL_BYTES_EST,
            spill_root_dir,
        }
    }
}

#[derive(Debug, Clone)]
struct SpillChunkFiles {
    inputs_path: Option<PathBuf>,
    events_path: Option<PathBuf>,
    checkpoints_path: Option<PathBuf>,
}

/// Owned payload handed off to the async finalizer. Cleans up any spill dir on drop.
pub struct FinalizingSession {
    pub runtime_match_id: String,
    pub init: Option<RecordedInitialState>,
    tail_inputs: Vec<RecordedTickInputs>,
    tail_events: Vec<RecordedTickEvents>,
    tail_checkpoints: Vec<Checkpoint>,
    spilled_chunks: Vec<SpillChunkFiles>,
    pending_spills: Vec<tokio::task::JoinHandle<Result<(), String>>>,
    spill_dir: Option<PathBuf>,
    spill_error: Option<String>,
}

impl FinalizingSession {
    /// Wait for any in-flight background spill writes, reassemble the container,
    /// encode canonical v1 JSON bytes, and remove spill files.
    pub async fn serialize_to_bytes(mut self) -> Result<Vec<u8>, String> {
        if let Some(err) = self.spill_error.take() {
            return Err(format!("spill-write-failed: {err}"));
        }
        let handles = std::mem::take(&mut self.pending_spills);
        for handle in handles {
            match handle.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(format!("spill-write-failed: {e}")),
                Err(e) => return Err(format!("spill-task-join-failed: {e}")),
            }
        }

        let init = self
            .init
            .take()
            .ok_or_else(|| "finalize-claim-failed: missing init capture".to_owned())?;
        let spilled = std::mem::take(&mut self.spilled_chunks);
        let tail_inputs = std::mem::take(&mut self.tail_inputs);
        let tail_events = std::mem::take(&mut self.tail_events);
        let tail_checkpoints = std::mem::take(&mut self.tail_checkpoints);

        let build_and_encode = move || -> Result<Vec<u8>, String> {
            let mut inputs = Vec::new();
            let mut events = Vec::new();
            let mut checkpoints = Vec::new();

            for chunk in &spilled {
                if let Some(path) = &chunk.inputs_path {
                    let raw = fs::read(path).map_err(|e| format!("read spill inputs: {e}"))?;
                    let mut rows: Vec<RecordedTickInputs> =
                        serde_json::from_slice(&raw).map_err(|e| format!("parse spill inputs: {e}"))?;
                    inputs.append(&mut rows);
                }
                if let Some(path) = &chunk.events_path {
                    let raw = fs::read(path).map_err(|e| format!("read spill events: {e}"))?;
                    let mut rows: Vec<RecordedTickEvents> =
                        serde_json::from_slice(&raw).map_err(|e| format!("parse spill events: {e}"))?;
                    events.append(&mut rows);
                }
                if let Some(path) = &chunk.checkpoints_path {
                    let raw =
                        fs::read(path).map_err(|e| format!("read spill checkpoints: {e}"))?;
                    let mut rows: Vec<Checkpoint> = serde_json::from_slice(&raw)
                        .map_err(|e| format!("parse spill checkpoints: {e}"))?;
                    checkpoints.append(&mut rows);
                }
            }

            inputs.extend(tail_inputs);
            events.extend(tail_events);
            checkpoints.extend(tail_checkpoints);

            let container: ReplayContainer =
                build_replay_container(init, inputs, events, checkpoints)?;
            encode_replay_container(&container)
        };

        let result = if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::spawn_blocking(build_and_encode)
                .await
                .map_err(|e| format!("finalize-encode-join: {e}"))?
        } else {
            build_and_encode()
        };

        self.cleanup_spill_dir();
        result
    }

    /// Synchronous serialization helper for unit tests.
    pub fn serialize_to_bytes_sync(mut self) -> Result<Vec<u8>, String> {
        if let Some(err) = self.spill_error.take() {
            return Err(format!("spill-write-failed: {err}"));
        }
        if !self.pending_spills.is_empty() {
            return Err("pending async spill handles require async serialize_to_bytes".into());
        }
        let init = self
            .init
            .take()
            .ok_or_else(|| "finalize-claim-failed: missing init capture".to_owned())?;
        let spilled = std::mem::take(&mut self.spilled_chunks);
        let mut inputs = Vec::new();
        let mut events = Vec::new();
        let mut checkpoints = Vec::new();
        for chunk in &spilled {
            if let Some(path) = &chunk.inputs_path {
                let raw = fs::read(path).map_err(|e| format!("read spill inputs: {e}"))?;
                let mut rows: Vec<RecordedTickInputs> =
                    serde_json::from_slice(&raw).map_err(|e| format!("parse spill inputs: {e}"))?;
                inputs.append(&mut rows);
            }
            if let Some(path) = &chunk.events_path {
                let raw = fs::read(path).map_err(|e| format!("read spill events: {e}"))?;
                let mut rows: Vec<RecordedTickEvents> =
                    serde_json::from_slice(&raw).map_err(|e| format!("parse spill events: {e}"))?;
                events.append(&mut rows);
            }
            if let Some(path) = &chunk.checkpoints_path {
                let raw = fs::read(path).map_err(|e| format!("read spill checkpoints: {e}"))?;
                let mut rows: Vec<Checkpoint> = serde_json::from_slice(&raw)
                    .map_err(|e| format!("parse spill checkpoints: {e}"))?;
                checkpoints.append(&mut rows);
            }
        }
        inputs.extend(std::mem::take(&mut self.tail_inputs));
        events.extend(std::mem::take(&mut self.tail_events));
        checkpoints.extend(std::mem::take(&mut self.tail_checkpoints));

        let container = build_replay_container(init, inputs, events, checkpoints)?;
        let bytes = encode_replay_container(&container)?;
        self.cleanup_spill_dir();
        Ok(bytes)
    }

    fn cleanup_spill_dir(&mut self) {
        if let Some(dir) = self.spill_dir.take() {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}

impl Drop for FinalizingSession {
    fn drop(&mut self) {
        for handle in self.pending_spills.drain(..) {
            handle.abort();
        }
        self.cleanup_spill_dir();
    }
}

pub struct ReplaySessionBuffer {
    pub runtime_match_id: String,
    pub status: BufferStatus,
    pub init: Option<RecordedInitialState>,
    inputs: Vec<RecordedTickInputs>,
    events: Vec<RecordedTickEvents>,
    checkpoints: Vec<Checkpoint>,
    config: ReplayBufferConfig,
    usage_ticks: u32,
    in_memory_bytes_est: usize,
    total_bytes_est: usize,
    spill_dir: Option<PathBuf>,
    spill_chunks: Vec<SpillChunkFiles>,
    pending_spills: Vec<tokio::task::JoinHandle<Result<(), String>>>,
    spill_error: Option<String>,
    spilled_chunk_count: usize,
}

impl ReplaySessionBuffer {
    pub fn new(runtime_match_id: String, config: ReplayBufferConfig) -> Self {
        Self {
            runtime_match_id,
            status: BufferStatus::Recording,
            init: None,
            inputs: Vec::new(),
            events: Vec::new(),
            checkpoints: Vec::new(),
            config,
            usage_ticks: 0,
            in_memory_bytes_est: 0,
            total_bytes_est: 0,
            spill_dir: None,
            spill_chunks: Vec::new(),
            pending_spills: Vec::new(),
            spill_error: None,
            spilled_chunk_count: 0,
        }
    }

    pub fn set_init(&mut self, state: RecordedInitialState) {
        if self.status != BufferStatus::Recording {
            return;
        }
        let est = estimate_init_bytes(&state);
        self.total_bytes_est = self.total_bytes_est.saturating_add(est);
        self.init = Some(state);
    }

    pub fn put_inputs(&mut self, row: RecordedTickInputs) -> Result<(), String> {
        if self.status != BufferStatus::Recording {
            return Err("buffer not recording".into());
        }
        let est = estimate_tick_inputs_bytes(&row);
        if let Some(last) = self.inputs.last_mut()
            && last.tick == row.tick
        {
            *last = row;
            return Ok(());
        }
        self.inputs.push(row);
        self.in_memory_bytes_est = self.in_memory_bytes_est.saturating_add(est);
        self.total_bytes_est = self.total_bytes_est.saturating_add(est);
        Ok(())
    }

    pub fn put_events(&mut self, row: RecordedTickEvents) -> Result<(), String> {
        if self.status != BufferStatus::Recording {
            return Err("buffer not recording".into());
        }
        if row.events.is_empty() {
            return Ok(());
        }
        if let Some(last) = self.events.last()
            && last.tick == row.tick
        {
            return Err(format!("duplicate event list for tick {}", row.tick));
        }
        let est = estimate_tick_events_bytes(&row);
        self.events.push(row);
        self.in_memory_bytes_est = self.in_memory_bytes_est.saturating_add(est);
        self.total_bytes_est = self.total_bytes_est.saturating_add(est);
        Ok(())
    }

    pub fn put_checkpoint(&mut self, cp: Checkpoint) -> Result<(), String> {
        if self.status != BufferStatus::Recording {
            return Err("buffer not recording".into());
        }
        let est = estimate_checkpoint_bytes(&cp);
        if self.total_bytes_est.saturating_add(est) > self.config.max_total_bytes_est {
            return Err("memory-cap".into());
        }
        self.checkpoints.push(cp);
        self.in_memory_bytes_est = self.in_memory_bytes_est.saturating_add(est);
        self.total_bytes_est = self.total_bytes_est.saturating_add(est);
        self.maybe_spill();
        Ok(())
    }

    /// Commit one tick and enforce duration / memory caps, spilling to disk
    /// when the in-memory chunk reaches `spill_threshold_bytes`.
    pub fn commit_tick(&mut self) -> Result<(), String> {
        if self.status != BufferStatus::Recording {
            return Err("buffer not recording".into());
        }
        self.usage_ticks = self.usage_ticks.saturating_add(1);
        if self.usage_ticks > self.config.max_recording_ticks {
            return Err("duration-limit".into());
        }
        if self.total_bytes_est > self.config.max_total_bytes_est {
            return Err("memory-cap".into());
        }
        if let Some(err) = &self.spill_error {
            return Err(format!("spill-error: {err}"));
        }
        self.maybe_spill();
        Ok(())
    }

    pub fn usage_ticks(&self) -> u32 {
        self.usage_ticks
    }

    pub fn in_memory_bytes_est(&self) -> usize {
        self.in_memory_bytes_est
    }

    pub fn total_bytes_est(&self) -> usize {
        self.total_bytes_est
    }

    pub fn spilled_chunk_count(&self) -> usize {
        self.spilled_chunk_count
    }

    pub fn spill_dir(&self) -> Option<&Path> {
        self.spill_dir.as_deref()
    }

    pub fn mark_failed(&mut self) {
        self.status = BufferStatus::Failed;
        self.discard();
    }

    pub fn discard(&mut self) {
        self.status = BufferStatus::Discarded;
        self.init = None;
        self.inputs.clear();
        self.inputs.shrink_to(0);
        self.events.clear();
        self.events.shrink_to(0);
        self.checkpoints.clear();
        self.checkpoints.shrink_to(0);
        self.in_memory_bytes_est = 0;
        for handle in self.pending_spills.drain(..) {
            handle.abort();
        }
        if let Some(dir) = self.spill_dir.take() {
            let _ = fs::remove_dir_all(&dir);
        }
    }

    /// Park this buffer for async finalization. Moves all memory + spill handles out.
    pub fn into_finalizing(mut self) -> FinalizingSession {
        self.status = BufferStatus::Finalizing;
        FinalizingSession {
            runtime_match_id: std::mem::take(&mut self.runtime_match_id),
            init: self.init.take(),
            tail_inputs: std::mem::take(&mut self.inputs),
            tail_events: std::mem::take(&mut self.events),
            tail_checkpoints: std::mem::take(&mut self.checkpoints),
            spilled_chunks: std::mem::take(&mut self.spill_chunks),
            pending_spills: std::mem::take(&mut self.pending_spills),
            spill_dir: self.spill_dir.take(),
            spill_error: self.spill_error.take(),
        }
    }

    fn maybe_spill(&mut self) {
        if self.config.spill_threshold_bytes == 0
            || self.in_memory_bytes_est < self.config.spill_threshold_bytes
        {
            return;
        }
        if self.inputs.is_empty() && self.events.is_empty() && self.checkpoints.is_empty() {
            return;
        }
        let dir = match self.ensure_spill_dir() {
            Ok(d) => d,
            Err(e) => {
                self.spill_error = Some(e);
                return;
            }
        };

        let chunk_idx = self.spilled_chunk_count;
        self.spilled_chunk_count += 1;

        let inputs = std::mem::take(&mut self.inputs);
        let events = std::mem::take(&mut self.events);
        let checkpoints = std::mem::take(&mut self.checkpoints);
        self.inputs.shrink_to(0);
        self.events.shrink_to(0);
        self.checkpoints.shrink_to(0);
        self.in_memory_bytes_est = 0;

        let inputs_path = (!inputs.is_empty())
            .then(|| dir.join(format!("inputs-{chunk_idx:05}.json")));
        let events_path = (!events.is_empty())
            .then(|| dir.join(format!("events-{chunk_idx:05}.json")));
        let checkpoints_path = (!checkpoints.is_empty())
            .then(|| dir.join(format!("checkpoints-{chunk_idx:05}.json")));

        let files = SpillChunkFiles {
            inputs_path: inputs_path.clone(),
            events_path: events_path.clone(),
            checkpoints_path: checkpoints_path.clone(),
        };
        self.spill_chunks.push(files);

        let write_job = move || -> Result<(), String> {
            if let Some(path) = inputs_path {
                let bytes = serde_json::to_vec(&inputs).map_err(|e| e.to_string())?;
                fs::write(&path, bytes).map_err(|e| e.to_string())?;
            }
            if let Some(path) = events_path {
                let bytes = serde_json::to_vec(&events).map_err(|e| e.to_string())?;
                fs::write(&path, bytes).map_err(|e| e.to_string())?;
            }
            if let Some(path) = checkpoints_path {
                let bytes = serde_json::to_vec(&checkpoints).map_err(|e| e.to_string())?;
                fs::write(&path, bytes).map_err(|e| e.to_string())?;
            }
            Ok(())
        };

        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            self.pending_spills.push(rt.spawn_blocking(write_job));
        } else if let Err(e) = write_job() {
            self.spill_error = Some(e);
        }
    }

    fn ensure_spill_dir(&mut self) -> Result<PathBuf, String> {
        if let Some(dir) = &self.spill_dir {
            return Ok(dir.clone());
        }
        let root = self
            .config
            .spill_root_dir
            .clone()
            .unwrap_or_else(std::env::temp_dir);
        let sanitized: String = self
            .runtime_match_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(48)
            .collect();
        let seq = SPILL_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = root.join(format!("doors-replay-spill-{pid}-{seq}-{sanitized}"));
        fs::create_dir_all(&dir).map_err(|e| format!("create spill dir: {e}"))?;
        self.spill_dir = Some(dir.clone());
        Ok(dir)
    }
}

impl Drop for ReplaySessionBuffer {
    fn drop(&mut self) {
        self.discard();
    }
}

fn estimate_init_bytes(state: &RecordedInitialState) -> usize {
    let roster = state.init.roster.len() * 512;
    let cp = state
        .start_checkpoint
        .as_ref()
        .map_or(0, estimate_checkpoint_bytes);
    2048 + roster + cp
}

fn estimate_tick_inputs_bytes(row: &RecordedTickInputs) -> usize {
    64 + row.movement.len() * 240 + row.actions.len() * 160
}

fn estimate_tick_events_bytes(row: &RecordedTickEvents) -> usize {
    64 + row.events.len() * 320
}

fn estimate_checkpoint_bytes(cp: &Checkpoint) -> usize {
    let players: usize = cp
        .players
        .iter()
        .map(|p| 1024 + p.pose_history.len() * 140)
        .sum();
    1024 + players
}
