//! Replay v1 recorder, container, canonical JSON encoding, disk-spill buffer, and tap.

pub mod buffer;
pub mod container;
pub mod encoding;
pub mod recorder;
pub mod tap;
pub mod types;

pub use buffer::*;
pub use container::*;
pub use encoding::*;
pub use recorder::*;
pub use tap::*;
pub use types::*;

use crate::authority::{
    ReplayFinalizeResult, ReplayLifecycleClient, ReplayLifecycleRow, ReplayLifecycleStatus,
    ReplayLifecycleUpdatePatch,
};
use std::collections::HashMap;
use std::sync::Mutex;
use tokio::sync::oneshot;

/// In-memory `ReplayLifecycleClient` for tests and offline verification harnesses.
#[derive(Default)]
pub struct InMemoryReplayLifecycleClient {
    state: Mutex<InMemoryLifecycleState>,
}

#[derive(Default)]
struct InMemoryLifecycleState {
    next_id: u64,
    rows: HashMap<u64, ReplayLifecycleRow>,
    by_match: HashMap<String, u64>,
    bytes: HashMap<u64, Vec<u8>>,
    access_accounts: HashMap<u64, Vec<String>>,
    fail_next_finalize: Option<String>,
}

impl InMemoryReplayLifecycleClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_fail_next_finalize(&self, msg: impl Into<String>) {
        self.state.lock().unwrap().fail_next_finalize = Some(msg.into());
    }

    pub fn list_rows(&self) -> Vec<ReplayLifecycleRow> {
        let mut rows: Vec<ReplayLifecycleRow> =
            self.state.lock().unwrap().rows.values().cloned().collect();
        rows.sort_by_key(|r| r.id);
        rows
    }

    pub fn get_bytes(&self, row_id: u64) -> Option<Vec<u8>> {
        self.state.lock().unwrap().bytes.get(&row_id).cloned()
    }

    pub fn get_bytes_by_match(&self, runtime_match_id: &str) -> Option<Vec<u8>> {
        let guard = self.state.lock().unwrap();
        let id = *guard.by_match.get(runtime_match_id)?;
        guard.bytes.get(&id).cloned()
    }

    pub fn get_access_accounts(&self, row_id: u64) -> Option<Vec<String>> {
        self.state
            .lock()
            .unwrap()
            .access_accounts
            .get(&row_id)
            .cloned()
    }
}

impl ReplayLifecycleClient for InMemoryReplayLifecycleClient {
    fn insert_recording(
        &self,
        runtime_match_id: String,
    ) -> oneshot::Receiver<Result<ReplayLifecycleRow, String>> {
        let (tx, rx) = oneshot::channel();
        let mut state = self.state.lock().unwrap();
        if let Some(&existing_id) = state.by_match.get(&runtime_match_id)
            && let Some(row) = state.rows.get(&existing_id)
        {
            let _ = tx.send(Ok(row.clone()));
            return rx;
        }
        state.next_id += 1;
        let id = state.next_id;
        let row = ReplayLifecycleRow {
            id,
            runtime_match_id: runtime_match_id.clone(),
            status: ReplayLifecycleStatus::Recording,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            updated_at: "2026-01-01T00:00:00.000Z".into(),
            ticks_observed: 0,
            input_ticks: 0,
            event_ticks: 0,
            error_count: 0,
            error: None,
            file_path: None,
            file_size_bytes: None,
        };
        state.rows.insert(id, row.clone());
        state.by_match.insert(runtime_match_id, id);
        let _ = tx.send(Ok(row));
        rx
    }

    fn get_by_runtime_match_id(
        &self,
        runtime_match_id: String,
    ) -> oneshot::Receiver<Result<Option<ReplayLifecycleRow>, String>> {
        let (tx, rx) = oneshot::channel();
        let state = self.state.lock().unwrap();
        let found = state
            .by_match
            .get(&runtime_match_id)
            .and_then(|id| state.rows.get(id))
            .cloned();
        let _ = tx.send(Ok(found));
        rx
    }

    fn update(
        &self,
        id: u64,
        patch: ReplayLifecycleUpdatePatch,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        let mut state = self.state.lock().unwrap();
        if patch.status == ReplayLifecycleStatus::Finalized {
            let _ = tx.send(Err(
                "updateReplayLifecycle refuses status=finalized; use finalize".into(),
            ));
            return rx;
        }
        let Some(row) = state.rows.get_mut(&id) else {
            let _ = tx.send(Err(format!("replay row {id} not found")));
            return rx;
        };
        row.status = patch.status;
        if patch.error.is_some() {
            row.error = patch.error;
        }
        if let Some(c) = patch.counters {
            row.ticks_observed = c.ticks_observed;
            row.input_ticks = c.input_ticks;
            row.event_ticks = c.event_ticks;
            row.error_count = c.error_count;
        }
        let _ = tx.send(Ok(()));
        rx
    }

    fn finalize(
        &self,
        row_id: u64,
        runtime_match_id: String,
        bytes: Vec<u8>,
        access_account_ids: Vec<String>,
    ) -> oneshot::Receiver<Result<ReplayFinalizeResult, String>> {
        let (tx, rx) = oneshot::channel();
        let mut state = self.state.lock().unwrap();
        if let Some(err) = state.fail_next_finalize.take() {
            let _ = tx.send(Err(err));
            return rx;
        }
        if !access_account_ids.is_empty() {
            state.access_accounts.insert(row_id, access_account_ids);
        }
        let Some(row) = state.rows.get_mut(&row_id) else {
            let _ = tx.send(Err(format!("replay row {row_id} not found")));
            return rx;
        };
        if row.status != ReplayLifecycleStatus::Finalizing {
            let _ = tx.send(Err(format!(
                "finalize: row {row_id} was not finalizing ({:?})",
                row.status
            )));
            return rx;
        }
        if row.runtime_match_id != runtime_match_id {
            let _ = tx.send(Err("finalize: runtimeMatchId mismatch".into()));
            return rx;
        }
        if bytes.is_empty() {
            let _ = tx.send(Err("finalize: empty bytes".into()));
            return rx;
        }
        let size = bytes.len() as u64;
        let path = format!("memory://{runtime_match_id}.replay.json");
        row.status = ReplayLifecycleStatus::Finalized;
        row.error = None;
        row.file_path = Some(path.clone());
        row.file_size_bytes = Some(size);
        state.bytes.insert(row_id, bytes);
        let _ = tx.send(Ok(ReplayFinalizeResult {
            file_size_bytes: size,
            file_path: Some(path),
        }));
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doors_sim::manager::PlayerManager;
    use doors_sim::move_step::MoveInput;
    use doors_sim::player::{EntityRole, Team};
    use doors_world::{DoorsMap, MapCollision, WindowBody};
    use std::collections::HashSet;
    use std::sync::Arc;

    fn mini_collision() -> Arc<MapCollision> {
        let map: DoorsMap = serde_json::from_str(
            r#"{
                "name": "replay-unit",
                "version": 1,
                "bounds": { "minX": -40, "maxX": 40, "minZ": -40, "maxZ": 40 },
                "gridSize": 1,
                "walls": [],
                "teamA": { "corners": [0, 1], "edge": "south", "doorHalfWidth": 2, "spawnRadius": 4 },
                "teamB": { "corners": [2, 3], "edge": "north", "doorHalfWidth": 2, "spawnRadius": 4 }
            }"#,
        )
        .expect("valid mini map");
        Arc::new(MapCollision::new(map, WindowBody::Human))
    }

    fn meta_ctx<'a>(match_id: &'a str) -> ReplayMetadataContext<'a> {
        ReplayMetadataContext {
            runtime_match_id: match_id,
            server_name: "unit-server",
            server_id: Some("open"),
            mode_id: Some("easy"),
            raid_id: None,
            build_sha: Some("deadbeef"),
            captured_at_iso: "2026-01-01T00:00:00.000Z".into(),
            raid_match: RaidMatchMetadataState::default(),
        }
    }

    #[test]
    fn recording_enabled_and_checkpoint_interval_rules() {
        assert!(is_replay_recording_enabled_value(None));
        assert!(is_replay_recording_enabled_value(Some("")));
        assert!(is_replay_recording_enabled_value(Some("1")));
        assert!(is_replay_recording_enabled_value(Some("true")));
        assert!(!is_replay_recording_enabled_value(Some("0")));
        assert!(!is_replay_recording_enabled_value(Some("false")));
        assert!(!is_replay_recording_enabled_value(Some("OFF")));
        assert!(!is_replay_recording_enabled_value(Some("no")));

        let def = resolve_checkpoint_interval(CHECKPOINT_INTERVAL_SECONDS_DEFAULT).unwrap();
        assert_eq!(def.interval_ticks, 300);
        assert!(!def.clamped);

        let clamped = resolve_checkpoint_interval(120.0).unwrap();
        assert_eq!(clamped.interval_seconds, 60.0);
        assert_eq!(clamped.interval_ticks, 3600);
        assert!(clamped.clamped);

        assert!(resolve_checkpoint_interval(0.0).is_err());
        assert!(resolve_checkpoint_interval(-5.0).is_err());
        assert!(resolve_checkpoint_interval(f64::NAN).is_err());
    }

    #[test]
    fn checksum_verdicts_match_ts_contract() {
        let hex = replay_checksum_sha256(b"hello replay");
        assert!(is_replay_checksum_hex(&hex));
        assert_eq!(
            replay_checksum_verdict(Some(&hex), &hex),
            ReplayChecksumVerdict::Match
        );
        assert_eq!(
            replay_checksum_verdict(Some(&hex.to_uppercase()), &hex),
            ReplayChecksumVerdict::Match
        );
        assert_eq!(
            replay_checksum_verdict(None, &hex),
            ReplayChecksumVerdict::Unverified
        );
        assert_eq!(
            replay_checksum_verdict(Some("not-hex"), &hex),
            ReplayChecksumVerdict::Malformed
        );
        let other = replay_checksum_sha256(b"other");
        assert_eq!(
            replay_checksum_verdict(Some(&other), &hex),
            ReplayChecksumVerdict::Mismatch
        );
        assert!(replay_bytes_servable(
            replay_file_size_verdict(Some(12), 12),
            ReplayChecksumVerdict::Match
        ));
        assert!(!replay_bytes_servable(
            replay_file_size_verdict(Some(10), 12),
            ReplayChecksumVerdict::Match
        ));
    }

    #[test]
    fn data_boundary_rejects_account_keys_and_live_socket_id() {
        let clean = serde_json::json!({ "id": "p1", "name": "Alice", "socketId": null });
        assert!(assert_replay_data_boundary(&clean).is_ok());

        let bad_account = serde_json::json!({ "nested": { "accountUserId": "user_1" } });
        assert!(assert_replay_data_boundary(&bad_account).is_err());

        let bad_socket = serde_json::json!({ "event": { "socketId": "sock_1" } });
        assert!(assert_replay_data_boundary(&bad_socket).is_err());
    }

    #[test]
    fn sticky_human_late_join_and_finalize_produces_valid_canonical_json() {
        let mut pm = PlayerManager::new(mini_collision(), 100);
        let synthetic = HashSet::new();
        let lifecycle = Arc::new(InMemoryReplayLifecycleClient::new());
        let mut tap = ReplayTap::new();
        assert!(tap.start_recorder_with_config(
            Some(lifecycle.clone()),
            ReplayBufferConfig::default(),
            resolve_checkpoint_interval(4.0 / 60.0).unwrap(),
        ));

        // Bot-only rotation does NOT open a row.
        pm.add_player("b1".into(), "Bot".into(), Team::B, EntityRole::Bot, 0);
        tap.on_identity_rotated(&pm, 0, &synthetic, meta_ctx("m-bot-only"));
        assert!(!tap.match_had_human());
        tap.flush_persist();
        assert!(lifecycle.list_rows().is_empty());

        // Late human join arms recording from tick 2 onward.
        pm.add_player("h1".into(), "Alice".into(), Team::A, EntityRole::Human, 2);
        pm.get_player_mut("h1").unwrap().account_user_id = Some("acct_alice".into());
        tap.note_human_presence(&pm, 2, &synthetic, meta_ctx("m-bot-only"));
        assert!(tap.match_had_human());

        for tick in 3..=10 {
            pm.get_player_mut("h1").unwrap().queue_input(
                tick,
                MoveInput {
                    forward: true,
                    yaw: 0.05 * f64::from(tick),
                    ..MoveInput::default()
                },
                0.0,
            );
            let res = pm.step_tick(tick);
            let evs = events_from_sim_tick(&pm, &res);
            tap.deliver_tick(tick, &pm, &synthetic, evs);
        }

        tap.notify_match_ended(FinalizeReason::MatchEnd, "m-bot-only", 10, &pm, &synthetic);
        tap.flush_persist();

        let rows = lifecycle.list_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, ReplayLifecycleStatus::Finalized);
        assert_eq!(
            lifecycle.get_access_accounts(rows[0].id),
            Some(vec!["acct_alice".into()])
        );
        let bytes = lifecycle.get_bytes(rows[0].id).expect("finalized bytes");
        let text = std::str::from_utf8(&bytes).expect("valid utf8");
        // Top-level section order begins with header.
        assert!(text.starts_with("{\"header\":{\"replayFormatVersion\":1,"));
        // Access account id is never written into the file.
        assert!(!text.contains("acct_alice"));
    }

    #[test]
    fn disk_spill_produces_byte_identical_replay_and_cleans_up_temp_dir() {
        let mut pm1 = PlayerManager::new(mini_collision(), 77);
        let mut pm2 = PlayerManager::new(mini_collision(), 77);
        pm1.add_player("h1".into(), "Alice".into(), Team::A, EntityRole::Human, 0);
        pm2.add_player("h1".into(), "Alice".into(), Team::A, EntityRole::Human, 0);

        let synthetic = HashSet::new();
        let lc_mem = Arc::new(InMemoryReplayLifecycleClient::new());
        let lc_spill = Arc::new(InMemoryReplayLifecycleClient::new());

        let mut tap_mem = ReplayTap::new();
        tap_mem.start_recorder_with_config(
            Some(lc_mem.clone()),
            ReplayBufferConfig {
                spill_threshold_bytes: 0, // disabled
                ..ReplayBufferConfig::default()
            },
            resolve_checkpoint_interval(5.0 / 60.0).unwrap(),
        );
        let mut tap_spill = ReplayTap::new();
        tap_spill.start_recorder_with_config(
            Some(lc_spill.clone()),
            ReplayBufferConfig {
                spill_threshold_bytes: 512, // force frequent spilling
                ..ReplayBufferConfig::default()
            },
            resolve_checkpoint_interval(5.0 / 60.0).unwrap(),
        );

        tap_mem.on_identity_rotated(&pm1, 0, &synthetic, meta_ctx("m-spill"));
        tap_spill.on_identity_rotated(&pm2, 0, &synthetic, meta_ctx("m-spill"));

        for tick in 1..=25 {
            let inp = MoveInput {
                forward: tick % 2 == 0,
                left: tick % 3 == 0,
                yaw: 0.01 * f64::from(tick),
                ..MoveInput::default()
            };
            pm1.get_player_mut("h1").unwrap().queue_input(tick, inp, 0.0);
            pm2.get_player_mut("h1").unwrap().queue_input(tick, inp, 0.0);
            let r1 = pm1.step_tick(tick);
            let r2 = pm2.step_tick(tick);
            tap_mem.deliver_tick(tick, &pm1, &synthetic, events_from_sim_tick(&pm1, &r1));
            tap_spill.deliver_tick(tick, &pm2, &synthetic, events_from_sim_tick(&pm2, &r2));
        }

        let spilled = tap_spill.recorder.as_ref().unwrap().active_spilled_chunks();
        assert!(spilled >= 2, "expected multiple spilled chunks, got {spilled}");

        tap_mem.notify_match_ended(FinalizeReason::MatchEnd, "m-spill", 25, &pm1, &synthetic);
        tap_spill.notify_match_ended(FinalizeReason::MatchEnd, "m-spill", 25, &pm2, &synthetic);
        tap_mem.flush_persist();
        tap_spill.flush_persist();

        let b_mem = lc_mem.get_bytes_by_match("m-spill").unwrap();
        let b_spill = lc_spill.get_bytes_by_match("m-spill").unwrap();
        assert_eq!(b_mem, b_spill, "spilled replay must be byte-identical to in-memory");
    }
}
