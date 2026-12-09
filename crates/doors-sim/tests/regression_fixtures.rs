//! Ports of `replayRegressionSuite.ts`. The stored JSON is the oracle.
//! Rust must not rewrite those files.

use doors_sim::{
    Checkpoint, DOOR_CAPTURE_DWELL_MS, EntityRole, MoveInput, PendingWeapon, PendingWeaponKind,
    PlayerManager, RESPAWN_DELAY_MS, SPAWN_INVULN_TICKS, Team, WEAPON_PISTOL, WEAPON_RIFLE,
    WEAPON_SWITCH_MS, capture_checkpoint, first_checkpoint_diff, get_weapon, hash_checkpoint,
    ms_to_ticks, restore_checkpoint,
};
use doors_world::{DoorsMap, MapCollision, Vec3, WindowBody};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

const MATCH_SEED: u32 = 0x1806;
/// `hashAuthoritativeCheckpoint` of the stored movement file.
/// Regenerated from the current TypeScript suite after spare shells became 14.
const MOVEMENT_GOLDEN_HASH: &str = "fnv1a64:90afae617a350663";
const GUNFIRE_GOLDEN_HASH: &str = "fnv1a64:65d6449ac047eb10";
const MELEE_GOLDEN_HASH: &str = "fnv1a64:21a702c0f723d405";
const WEAPONS_GOLDEN_HASH: &str = "fnv1a64:6ccf8d105834575e";
const ABILITIES_GOLDEN_HASH: &str = "fnv1a64:d6987316ffbb0b53";
const DOORS_GOLDEN_HASH: &str = "fnv1a64:0172a1232d9e418f";
const SCORING_GOLDEN_HASH: &str = "fnv1a64:f1ec9fa5c08a9b23";
const RESPAWN_GOLDEN_HASH: &str = "fnv1a64:99d09fbafc993057";

const SHOOTER: (f64, f64, f64) = (0.0, 1.7, 5.0);
const VICTIM: (f64, f64, f64) = (0.0, 1.7, 0.0);
const FIRE_TICK: u32 = SPAWN_INVULN_TICKS + 1;

fn fixture_path(id: &str) -> PathBuf {
    doors_test_assets::replay_regression_dir().join(format!("{id}.json"))
}

fn load_golden(id: &str) -> Checkpoint {
    let raw = fs::read_to_string(fixture_path(id)).unwrap_or_else(|err| {
        panic!("read {id}.json: {err}");
    });
    serde_json::from_str(&raw).unwrap_or_else(|err| {
        panic!("parse {id}.json: {err}");
    })
}

fn arena(name: &str, span: f64) -> Arc<MapCollision> {
    let neg = -span;
    let json = format!(
        r#"{{
            "version": 1,
            "name": "{name}",
            "bounds": {{"minX": {neg}, "maxX": {span}, "minZ": {neg}, "maxZ": {span}}},
            "gridSize": 1,
            "walls": [],
            "teamA": {{"corners": [0, 1], "edge": "south", "doorHalfWidth": 2.5, "spawnRadius": 3}},
            "teamB": {{"corners": [2, 3], "edge": "north", "doorHalfWidth": 2.5, "spawnRadius": 3}}
        }}"#
    );
    let map = DoorsMap::from_json_str(&json).expect("arena map");
    Arc::new(MapCollision::new(map, WindowBody::Human))
}

fn manager(name: &str, span: f64) -> PlayerManager {
    let mut sim = PlayerManager::new(arena(name, span), MATCH_SEED);
    sim.set_match_duration_seconds(60, 0);
    sim
}

fn movement_input(tick: u32) -> (MoveInput, f64) {
    (
        MoveInput {
            forward: true,
            left: tick.is_multiple_of(5),
            jump: tick.is_multiple_of(11),
            sprint: true,
            yaw: 0.4,
            ..MoveInput::default()
        },
        0.05,
    )
}

fn stamp_pose(sim: &mut PlayerManager, id: &str, tick: u32, pose: (f64, f64, f64)) {
    let row = sim.get_player_mut(id).unwrap();
    row.move_state.x = pose.0;
    row.move_state.y = pose.1;
    row.move_state.z = pose.2;
    row.yaw = 0.0;
    row.pitch = 0.0;
    row.spawned_at_tick = 0;
    let from = tick.saturating_sub(16);
    for t in from..=tick {
        row.record_pose(t);
    }
}

fn place_duel(sim: &mut PlayerManager, tick: u32, gap: f64) {
    let shooter = if gap == 2.5 { (0.0, 1.7, 2.5) } else { SHOOTER };
    stamp_pose(sim, "h1", tick, shooter);
    stamp_pose(sim, "h2", tick, VICTIM);
}

fn add_pair(sim: &mut PlayerManager) {
    sim.add_player("h1".into(), "Human".into(), Team::A, EntityRole::Human, 0);
    sim.add_player("h2".into(), "Rival".into(), Team::B, EntityRole::Human, 0);
    sim.begin_live_match(0);
}

fn run_movement() -> Checkpoint {
    let mut sim = manager("regression-movement", 40.0);
    sim.add_player("h1".into(), "Human".into(), Team::A, EntityRole::Human, 0);
    sim.begin_live_match(0);
    for tick in 1..=36u32 {
        let (input, pitch) = movement_input(tick);
        sim.get_player_mut("h1")
            .unwrap()
            .queue_input(tick, input, pitch);
        sim.step_tick(tick);
    }
    capture_checkpoint(&sim, 36, "regression-movement")
}

#[test]
fn movement_json_hashes_to_the_typescript_digest() {
    let golden = load_golden("movement");
    let hash = hash_checkpoint(&golden);
    assert_eq!(
        hash, MOVEMENT_GOLDEN_HASH,
        "hasher diverges from replayStateHash.ts"
    );
}

#[test]
fn movement_script_matches_the_stored_checkpoint() {
    let first = run_movement();
    let second = run_movement();
    assert_eq!(
        hash_checkpoint(&first),
        hash_checkpoint(&second),
        "movement script is not stable across two runs"
    );
    let golden = load_golden("movement");
    let actual = hash_checkpoint(&first);
    let expected = hash_checkpoint(&golden);
    if actual != expected {
        let diff = first_checkpoint_diff(&golden, &first).unwrap_or_else(|| "no path".into());
        panic!("movement hash {actual} != {expected}\nfirst diff: {diff}");
    }
    assert_eq!(first.tick, golden.tick);
    assert_eq!(first.runtime_match_id, golden.runtime_match_id);
}

#[test]
fn restore_round_trips_the_stored_fixtures() {
    for id in [
        "movement",
        "gunfire",
        "melee",
        "weapons",
        "abilities",
        "doors",
        "scoring",
        "respawn",
    ] {
        let golden = load_golden(id);
        let mut fresh = manager(&golden.map.name, 40.0);
        restore_checkpoint(&mut fresh, &golden);
        let again = capture_checkpoint(&fresh, golden.tick, &golden.runtime_match_id);
        let actual = hash_checkpoint(&again);
        let expected = hash_checkpoint(&golden);
        if actual != expected {
            let diff = first_checkpoint_diff(&golden, &again).unwrap_or_else(|| "no path".into());
            panic!("{id} restore hash {actual} != {expected}\nfirst diff: {diff}");
        }
    }
}

fn run_gunfire() -> Checkpoint {
    let mut sim = manager("regression-gunfire", 40.0);
    add_pair(&mut sim);
    place_duel(&mut sim, FIRE_TICK, 5.0);
    place_duel(&mut sim, FIRE_TICK, 5.0);
    sim.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "h1".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: Some(Vec3::new(SHOOTER.0, SHOOTER.1, SHOOTER.2)),
        client_tick: Some(FIRE_TICK),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    sim.step_tick(FIRE_TICK);
    capture_checkpoint(&sim, FIRE_TICK, "regression-gunfire")
}

#[test]
fn gunfire_json_hashes_to_the_typescript_digest() {
    let golden = load_golden("gunfire");
    assert_eq!(hash_checkpoint(&golden), GUNFIRE_GOLDEN_HASH);
}

fn expect_match(name: &str, actual_cp: &Checkpoint, golden: &Checkpoint) {
    let actual = hash_checkpoint(actual_cp);
    let expected = hash_checkpoint(golden);
    if actual != expected {
        let diff = first_checkpoint_diff(golden, actual_cp).unwrap_or_else(|| "no path".into());
        panic!("{name} hash {actual} != {expected}\nfirst diff: {diff}");
    }
}

fn pin(sim: &mut PlayerManager, id: &str) {
    let row = sim.get_player_mut(id).unwrap();
    row.move_state.x = 0.0;
    row.move_state.y = 1.6;
    row.move_state.z = 0.0;
    row.yaw = 0.0;
    row.pitch = 0.0;
    row.velocity_x = 0.0;
    row.velocity_z = 0.0;
    row.move_state.velocity_y = 0.0;
}

fn melee_cooldown_ticks() -> u32 {
    ms_to_ticks(
        get_weapon(WEAPON_PISTOL)
            .melee
            .expect("pistol melee")
            .cooldown_ms,
    )
}

fn run_melee() -> Checkpoint {
    let mut sim = manager("regression-melee", 40.0);
    add_pair(&mut sim);
    place_duel(&mut sim, FIRE_TICK, 2.5);
    place_duel(&mut sim, FIRE_TICK, 2.5);
    sim.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Melee,
        shooter_id: "h1".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: Some(Vec3::new(0.0, 1.7, 2.5)),
        client_tick: Some(FIRE_TICK),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    sim.step_tick(FIRE_TICK);
    capture_checkpoint(&sim, FIRE_TICK, "regression-melee")
}

fn run_weapons() -> Checkpoint {
    let switch_ticks = ms_to_ticks(WEAPON_SWITCH_MS);
    let shoot_tick = 2 + switch_ticks + 1;
    let reload_tick = shoot_tick + 2;
    let last = reload_tick + 2;
    let mut sim = manager("regression-weapons", 40.0);
    sim.add_player("h1".into(), "Human".into(), Team::A, EntityRole::Human, 0);
    sim.begin_live_match(0);
    for tick in 1..=last {
        pin(&mut sim, "h1");
        if tick == 2 {
            sim.get_player_mut("h1")
                .unwrap()
                .start_weapon_switch(WEAPON_RIFLE, tick);
        }
        if tick == shoot_tick {
            sim.enqueue_weapon(PendingWeapon {
                kind: PendingWeaponKind::Shoot,
                shooter_id: "h1".into(),
                yaw: 0.0,
                pitch: 0.0,
                origin: None,
                client_tick: Some(tick),
                last_applied_snapshot_tick: None,
                vol_drop_pct: 0.0,
            });
        }
        if tick == reload_tick {
            sim.get_player_mut("h1").unwrap().start_reload(tick);
        }
        sim.step_tick(tick);
        pin(&mut sim, "h1");
    }
    capture_checkpoint(&sim, last, "regression-weapons")
}

fn run_door_pin(name: &str, last: u32) -> Checkpoint {
    let mut sim = manager(name, 20.0);
    sim.add_player("h1".into(), "Human".into(), Team::A, EntityRole::Human, 0);
    sim.begin_live_match(0);
    for tick in 1..=last {
        sim.step_movement(tick);
        let row = sim.get_player_mut("h1").unwrap();
        row.move_state.x = 0.0;
        row.move_state.y = 1.6;
        row.move_state.z = 19.5;
        row.alive = true;
        sim.step_scores(tick);
        sim.step_respawns(tick);
    }
    capture_checkpoint(&sim, last, name)
}

fn run_respawn() -> Checkpoint {
    let cooldown = melee_cooldown_ticks();
    let swings: Vec<u32> = (0..3).map(|i| FIRE_TICK + i * cooldown).collect();
    let last_swing = *swings.last().unwrap();
    let last = last_swing + ms_to_ticks(RESPAWN_DELAY_MS) + 2;
    let mut sim = manager("regression-respawn", 40.0);
    add_pair(&mut sim);
    for tick in 1..=last {
        let victim_alive = sim.get_player("h2").unwrap().alive;
        if victim_alive && tick <= last_swing && swings.contains(&tick) {
            place_duel(&mut sim, tick, 2.5);
            sim.enqueue_weapon(PendingWeapon {
                kind: PendingWeaponKind::Melee,
                shooter_id: "h1".into(),
                yaw: 0.0,
                pitch: 0.0,
                origin: Some(Vec3::new(0.0, 1.7, 2.5)),
                client_tick: Some(tick),
                last_applied_snapshot_tick: None,
                vol_drop_pct: 0.0,
            });
        }
        sim.step_tick(tick);
    }
    capture_checkpoint(&sim, last, "regression-respawn")
}

#[test]
fn gunfire_script_matches_the_stored_checkpoint() {
    let first = run_gunfire();
    let second = run_gunfire();
    assert_eq!(hash_checkpoint(&first), hash_checkpoint(&second));
    let golden = load_golden("gunfire");
    let actual = hash_checkpoint(&first);
    let expected = hash_checkpoint(&golden);
    if actual != expected {
        let diff = first_checkpoint_diff(&golden, &first).unwrap_or_else(|| "no path".into());
        panic!("gunfire hash {actual} != {expected}\nfirst diff: {diff}");
    }
}

#[test]
fn melee_json_hashes_to_the_typescript_digest() {
    assert_eq!(hash_checkpoint(&load_golden("melee")), MELEE_GOLDEN_HASH);
}

#[test]
fn melee_script_matches_the_stored_checkpoint() {
    let first = run_melee();
    assert_eq!(hash_checkpoint(&first), hash_checkpoint(&run_melee()));
    expect_match("melee", &first, &load_golden("melee"));
}

#[test]
fn weapons_json_hashes_to_the_typescript_digest() {
    assert_eq!(
        hash_checkpoint(&load_golden("weapons")),
        WEAPONS_GOLDEN_HASH
    );
}

#[test]
fn weapons_script_matches_the_stored_checkpoint() {
    let first = run_weapons();
    assert_eq!(hash_checkpoint(&first), hash_checkpoint(&run_weapons()));
    expect_match("weapons", &first, &load_golden("weapons"));
}

fn run_abilities() -> Checkpoint {
    let mut sim = manager("regression-abilities", 40.0);
    sim.add_player("h1".into(), "Human".into(), Team::A, EntityRole::Human, 0);
    sim.begin_live_match(0);
    sim.get_player_mut("h1").unwrap().set_skill_loadout(Some(&[
        Some("quick".to_owned()),
        None,
        None,
        None,
    ]));
    sim.get_player_mut("h1").unwrap().restore_ability_charges();
    for tick in 1..=6 {
        pin(&mut sim, "h1");
        if tick == 3 {
            assert!(sim.handle_ability("h1", "quick", tick));
        }
        sim.step_tick(tick);
        pin(&mut sim, "h1");
    }
    capture_checkpoint(&sim, 6, "regression-abilities")
}

#[test]
fn abilities_json_hashes_to_the_typescript_digest() {
    assert_eq!(
        hash_checkpoint(&load_golden("abilities")),
        ABILITIES_GOLDEN_HASH
    );
}

#[test]
fn abilities_script_matches_the_stored_checkpoint() {
    let first = run_abilities();
    assert_eq!(hash_checkpoint(&first), hash_checkpoint(&run_abilities()));
    expect_match("abilities", &first, &load_golden("abilities"));
}

#[test]
fn doors_json_hashes_to_the_typescript_digest() {
    assert_eq!(hash_checkpoint(&load_golden("doors")), DOORS_GOLDEN_HASH);
}

#[test]
fn doors_script_matches_the_stored_checkpoint() {
    let first = run_door_pin("regression-doors", 8);
    assert_eq!(
        hash_checkpoint(&first),
        hash_checkpoint(&run_door_pin("regression-doors", 8))
    );
    expect_match("doors", &first, &load_golden("doors"));
}

#[test]
fn scoring_json_hashes_to_the_typescript_digest() {
    assert_eq!(
        hash_checkpoint(&load_golden("scoring")),
        SCORING_GOLDEN_HASH
    );
}

#[test]
fn scoring_script_matches_the_stored_checkpoint() {
    let last = 1 + ms_to_ticks(DOOR_CAPTURE_DWELL_MS);
    let first = run_door_pin("regression-scoring", last);
    assert_eq!(
        hash_checkpoint(&first),
        hash_checkpoint(&run_door_pin("regression-scoring", last))
    );
    expect_match("scoring", &first, &load_golden("scoring"));
}

#[test]
fn respawn_json_hashes_to_the_typescript_digest() {
    assert_eq!(
        hash_checkpoint(&load_golden("respawn")),
        RESPAWN_GOLDEN_HASH
    );
}

#[test]
fn respawn_script_matches_the_stored_checkpoint() {
    let first = run_respawn();
    assert_eq!(hash_checkpoint(&first), hash_checkpoint(&run_respawn()));
    expect_match("respawn", &first, &load_golden("respawn"));
}
