//! Dedicated background bot-think worker off the 60 Hz sim thread.
//!
//! Sim submits 20 Hz shards non-blocking (`try_send`) and polls completed `ThinkBatchOutput`s
//! non-blocking (`try_recv`).

use crossbeam_channel::{Receiver, Sender, bounded};
use doors_bot_protocol::{BotBrain, BotDefinition, ThinkBatchInput, ThinkBatchOutput};
use doors_world::MapCollision;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

enum WorkerMsg {
    LoadMap(String, Arc<MapCollision>),
    SyncBots(Vec<BotDefinition>),
    Think(ThinkBatchInput),
}

/// Worker-side think timings since the room started.
#[derive(Debug, Clone, Copy, Default)]
struct ThinkTotals {
    batches: u64,
    bots: u64,
    total_ms: f64,
    last_ms: f64,
    last_bots: usize,
}

/// `/api/status` `botThink` for the in-process native brain. Soft slots belong
/// to the old buffered runtime and stay 0; a "failure" is a think batch the
/// full worker queue dropped.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotThinkStatus {
    pub runtime: &'static str,
    pub soft_slots: u32,
    pub soft_slots_max: u32,
    /// Dropped since the previous status snapshot.
    pub last_failure_count: u64,
    pub failure_count_total: u64,
    /// Sim-thread time applying decisions on the last tick.
    pub last_apply_ms: f64,
    /// Worker-thread time of the last think batch (off the sim thread).
    pub last_think_ms: f64,
    pub last_think_bots: usize,
    pub think_batches_total: u64,
    pub mean_think_batch_ms: f64,
    pub mean_think_ms_per_bot: f64,
    /// Sim-thread bot time on the last tick (apply + submit).
    pub last_bots_total_ms: f64,
}

pub struct BotWorkerHandle {
    totals: Arc<Mutex<ThinkTotals>>,
    dropped: AtomicU64,
    dropped_reported: AtomicU64,
    tx: Option<Sender<WorkerMsg>>,
    rx: Receiver<ThinkBatchOutput>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl BotWorkerHandle {
    pub fn spawn(mut brain: Box<dyn BotBrain>) -> Self {
        let (tx, work_rx) = bounded::<WorkerMsg>(8);
        let (out_tx, rx) = bounded::<ThinkBatchOutput>(16);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = Arc::clone(&shutdown);
        let totals = Arc::new(Mutex::new(ThinkTotals::default()));
        let worker_totals = Arc::clone(&totals);

        let handle = thread::Builder::new()
            .name("doors-bot-worker".into())
            .spawn(move || {
                while !shutdown_flag.load(Ordering::Acquire) {
                    let Ok(msg) = work_rx.recv() else {
                        break;
                    };
                    if shutdown_flag.load(Ordering::Acquire) {
                        break;
                    }
                    match msg {
                        WorkerMsg::LoadMap(rev, col) => brain.load_map(&rev, col),
                        WorkerMsg::SyncBots(bots) => brain.synchronize_bots(&bots),
                        WorkerMsg::Think(input) => {
                            let started = Instant::now();
                            let output = brain.think_batch(&input);
                            let ms = started.elapsed().as_secs_f64() * 1000.0;
                            {
                                let mut t =
                                    worker_totals.lock().unwrap_or_else(|e| e.into_inner());
                                t.batches += 1;
                                t.bots += input.bots.len() as u64;
                                t.total_ms += ms;
                                t.last_ms = ms;
                                t.last_bots = input.bots.len();
                            }
                            if let Some(output) = output {
                                let _ = out_tx.try_send(output);
                            }
                        }
                    }
                }
                brain.shutdown();
            })
            .expect("spawn doors-bot-worker thread");

        Self {
            totals,
            dropped: AtomicU64::new(0),
            dropped_reported: AtomicU64::new(0),
            tx: Some(tx),
            rx,
            shutdown,
            thread: Some(handle),
        }
    }

    pub fn load_map(&self, revision: String, collision: Arc<MapCollision>) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(WorkerMsg::LoadMap(revision, collision));
        }
    }

    pub fn synchronize_bots(&self, bots: Vec<BotDefinition>) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(WorkerMsg::SyncBots(bots));
        }
    }

    /// Non-blocking submit; drops batch if worker queue is full so sim never stalls.
    pub fn submit_think(&self, input: ThinkBatchInput) -> bool {
        let sent = self
            .tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(WorkerMsg::Think(input)).is_ok());
        if !sent {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        sent
    }

    /// Snapshot for `/api/status`; resets the "since last snapshot" drop count.
    /// The caller supplies the sim-thread times.
    pub fn think_status(&self, last_apply_ms: f64, last_bots_total_ms: f64) -> BotThinkStatus {
        let t = *self.totals.lock().unwrap_or_else(|e| e.into_inner());
        let dropped = self.dropped.load(Ordering::Relaxed);
        let reported = self.dropped_reported.swap(dropped, Ordering::Relaxed);
        let per = |n: u64| if n == 0 { 0.0 } else { t.total_ms / n as f64 };
        BotThinkStatus {
            runtime: "native",
            soft_slots: 0,
            soft_slots_max: 0,
            last_failure_count: dropped.saturating_sub(reported),
            failure_count_total: dropped,
            last_apply_ms,
            last_think_ms: t.last_ms,
            last_think_bots: t.last_bots,
            think_batches_total: t.batches,
            mean_think_batch_ms: per(t.batches),
            mean_think_ms_per_bot: per(t.bots),
            last_bots_total_ms,
        }
    }

    /// Drain all completed bot batches ready for application.
    pub fn drain_ready(&self, out: &mut Vec<ThinkBatchOutput>) {
        while let Ok(batch) = self.rx.try_recv() {
            out.push(batch);
        }
    }
}

impl Drop for BotWorkerHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        // Drop sender before join so the worker unblocks even if the bounded queue was full.
        drop(self.tx.take());
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}
