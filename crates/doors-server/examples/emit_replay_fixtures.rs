//! Emit finalized Rust Replay v1 `.replay.json` files for every mode
//! (Competitive, Ranked, Raid, Zombots) so the Deno oracle test
//! (`engine/tests/replay_v1_oracle_test.ts`) can verify them through TS
//! `loadReplay`, `replayChecksumVerdict`, and `verifyReplayCheckpoints`.

use doors_server::replay::{
    FinalizeReason, InMemoryReplayLifecycleClient, RaidMatchMetadataState, ReplayBufferConfig,
    ReplayMetadataContext, ReplayTap, events_from_sim_tick, replay_checksum_sha256,
    resolve_checkpoint_interval,
};
use doors_sim::manager::{PlayerManager, RaidDoorPolicy};
use doors_sim::move_step::MoveInput;
use doors_sim::player::{EntityRole, Team};
use doors_sim::zombots::ZOMBOTS_SIM_RULES;
use doors_sim::{TICK_HZ, WEAPON_PISTOL};
use doors_world::{DoorsMap, MapCollision, WindowBody};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MINI_MAP_JSON: &str = r#"{
  "name": "checkpoint-verify",
  "version": 1,
  "bounds": { "minX": -40, "maxX": 40, "minZ": -40, "maxZ": 40 },
  "gridSize": 1,
  "walls": [],
  "teamA": { "corners": [0, 1], "edge": "south", "doorHalfWidth": 2, "spawnRadius": 4 },
  "teamB": { "corners": [2, 3], "edge": "north", "doorHalfWidth": 2, "spawnRadius": 4 }
}"#;

fn mini_collision() -> Arc<MapCollision> {
    let map = DoorsMap::from_json_str(MINI_MAP_JSON).expect("parse mini map");
    Arc::new(MapCollision::new(map, WindowBody::Human))
}

fn zombots_collision() -> (Arc<MapCollision>, PathBuf) {
    let path = doors_test_assets::map("zombots/Zombots-01")
        .canonicalize()
        .expect("locate Zombots-01.doors.json");
    let raw = fs::read_to_string(&path).expect("read Zombots-01");
    let map = DoorsMap::from_json_str(&raw).expect("parse Zombots-01");
    (Arc::new(MapCollision::new(map, WindowBody::Human)), path)
}

fn move_input(tick: u32) -> MoveInput {
    MoveInput {
        forward: tick.is_multiple_of(2),
        backward: false,
        left: tick.is_multiple_of(3),
        right: false,
        jump: tick.is_multiple_of(5),
        sprint: false,
        crouch: false,
        melee_lunge: false,
        yaw: 0.02 * f64::from(tick),
    }
}

fn record_mode(
    out_dir: &Path,
    mode: &str,
    collision: Arc<MapCollision>,
    map_path: Option<PathBuf>,
    setup: impl FnOnce(&mut PlayerManager),
    raid_match: RaidMatchMetadataState,
    raid_id: Option<&str>,
) -> serde_json::Value {
    let mut pm = PlayerManager::new(collision, 42);
    setup(&mut pm);

    let synthetic = HashSet::new();
    let lifecycle = Arc::new(InMemoryReplayLifecycleClient::new());
    let mut tap = ReplayTap::new();
    tap.start_recorder_with_config(
        Some(lifecycle.clone()),
        ReplayBufferConfig {
            // Force at least one disk spill on the fixture too.
            spill_threshold_bytes: 2048,
            ..ReplayBufferConfig::default()
        },
        resolve_checkpoint_interval(4.0 / f64::from(TICK_HZ)).unwrap(),
    );

    let match_id = format!("rust-oracle-{mode}");
    let ctx = ReplayMetadataContext {
        runtime_match_id: &match_id,
        server_name: "rust-oracle-server",
        server_id: Some(mode),
        mode_id: Some(mode),
        raid_id,
        build_sha: Some("rust-d4"),
        captured_at_iso: "2026-12-06T00:00:00.000Z".into(),
        raid_match,
    };

    tap.on_identity_rotated(&pm, 1, &synthetic, ctx);
    tap.notify_match_start(&match_id, &pm);

    for tick in 2..=12 {
        if let Some(p) = pm.get_player_mut("h1") {
            p.queue_input(tick, move_input(tick), -0.01);
        }
        let res = pm.step_tick(tick);
        let events = events_from_sim_tick(&pm, &res);
        tap.deliver_tick(tick, &pm, &synthetic, events);
    }

    tap.notify_match_ended(FinalizeReason::MatchEnd, &match_id, 12, &pm, &synthetic);
    tap.flush_persist();

    let bytes = lifecycle
        .get_bytes_by_match(&match_id)
        .unwrap_or_else(|| panic!("missing finalized bytes for {mode}"));
    let sha256 = replay_checksum_sha256(&bytes);
    let file_path = out_dir.join(format!("{mode}.replay.json"));
    fs::write(&file_path, &bytes).expect("write replay fixture");

    serde_json::json!({
        "mode": mode,
        "filePath": file_path.to_string_lossy(),
        "mapPath": map_path.map(|p| p.to_string_lossy().into_owned()),
        "fileSizeBytes": bytes.len(),
        "sha256": sha256,
    })
}

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("doors-rust-replay-oracle"));
    fs::create_dir_all(&out_dir).expect("create output dir");

    let mut manifest = Vec::new();

    // 1. Competitive (open)
    manifest.push(record_mode(
        &out_dir,
        "competitive",
        mini_collision(),
        None,
        |pm| {
            pm.add_player("h1".into(), "Human".into(), Team::A, EntityRole::Human, 0);
            pm.get_player_mut("h1").unwrap().account_user_id = Some("acct_comp".into());
            pm.begin_live_match(1);
        },
        RaidMatchMetadataState::default(),
        None,
    ));

    // 2. Ranked
    manifest.push(record_mode(
        &out_dir,
        "ranked",
        mini_collision(),
        None,
        |pm| {
            pm.prematch_enabled = true;
            pm.add_player("h1".into(), "RankedHuman".into(), Team::A, EntityRole::Human, 0);
            pm.get_player_mut("h1").unwrap().account_user_id = Some("acct_ranked".into());
            pm.begin_live_match(1);
        },
        RaidMatchMetadataState::default(),
        None,
    ));

    // 3. Raid
    manifest.push(record_mode(
        &out_dir,
        "raid",
        mini_collision(),
        None,
        |pm| {
            pm.is_raid = true;
            pm.raid_door_policy = RaidDoorPolicy::Open;
            pm.add_player("h1".into(), "Raider".into(), Team::A, EntityRole::Human, 0);
            pm.get_player_mut("h1").unwrap().account_user_id = Some("acct_raid".into());
            pm.begin_live_match(1);
        },
        RaidMatchMetadataState::Active {
            active: true,
            raid_id: "raid-oracle".into(),
            human_team: "A".into(),
            goal: 7,
            max_time_seconds: 600,
            respawn_ms: 5000,
            initial_map: "checkpoint-verify".into(),
            expected_humans: 1,
            start_wait_seconds: 10,
            started: true,
            ended: false,
            wave: 1,
            fail_reason: None,
        },
        Some("raid-oracle"),
    ));

    // 4. Zombots
    let (zb_collision, zb_map_path) = zombots_collision();
    manifest.push(record_mode(
        &out_dir,
        "zombots",
        zb_collision,
        Some(zb_map_path),
        |pm| {
            pm.set_zombots_rules(Some(ZOMBOTS_SIM_RULES));
            pm.add_player("h1".into(), "Survivor".into(), Team::A, EntityRole::Human, 0);
            pm.get_player_mut("h1").unwrap().account_user_id = Some("acct_zombots".into());
            let _ = pm.arm_player("h1", WEAPON_PISTOL, 0, true);
            pm.begin_live_match(1);
        },
        RaidMatchMetadataState::default(),
        None,
    ));

    println!("{}", serde_json::to_string_pretty(&manifest).unwrap());
}
