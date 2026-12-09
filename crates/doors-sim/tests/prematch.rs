//! Ranked prematch, abandon void, and match-seed lifecycle.
//! Counterparts of `prematch_test.ts`, `abandon_test.ts`, and the three
//! seed cases in `sim_rng_lifecycle_test.ts`.

use doors_sim::{
    EntityRole, PendingWeapon, PendingWeaponKind, PlayerManager, RESPAWN_DELAY_CLOSED_MS,
    RESPAWN_DELAY_MS, Team, capture_checkpoint, ms_to_ticks, restore_checkpoint,
};
use doors_world::{DoorsMap, MapCollision, Vec3, WindowBody};
use std::sync::Arc;

fn arena() -> Arc<MapCollision> {
    let json = r#"{
        "version": 1,
        "name": "prematch-arena",
        "bounds": {"minX": -20, "maxX": 20, "minZ": -20, "maxZ": 20},
        "gridSize": 1,
        "walls": [],
        "teamA": {"corners": [0, 1], "edge": "south", "doorHalfWidth": 2.5, "spawnRadius": 3},
        "teamB": {"corners": [2, 3], "edge": "north", "doorHalfWidth": 2.5, "spawnRadius": 3}
    }"#;
    let map = DoorsMap::from_json_str(json).expect("arena");
    Arc::new(MapCollision::new(map, WindowBody::Human))
}

fn open_match(seed: u32) -> PlayerManager {
    PlayerManager::new(arena(), seed)
}

fn ranked(seed: u32) -> PlayerManager {
    let mut pm = open_match(seed);
    pm.enable_prematch();
    pm
}

fn add_human(pm: &mut PlayerManager, id: &str, team: Team) {
    pm.add_player(id.into(), id.into(), team, EntityRole::Human, 0)
        .unwrap();
}

fn even_four(pm: &mut PlayerManager) {
    add_human(pm, "s1", Team::A);
    add_human(pm, "s2", Team::B);
    add_human(pm, "s3", Team::A);
    add_human(pm, "s4", Team::B);
}

fn ready_all(pm: &mut PlayerManager, ids: &[&str]) {
    for id in ids {
        assert!(pm.set_match_ready(id, true), "{id} ready");
    }
}

fn go_live(pm: &mut PlayerManager, tick: u32) {
    even_four(pm);
    ready_all(pm, &["s1", "s2", "s3", "s4"]);
    assert!(pm.try_start_live_from_ready(tick));
    assert!(pm.is_live());
}

fn place(pm: &mut PlayerManager, id: &str, at: (f64, f64, f64), tick: u32) {
    let row = pm.get_player_mut(id).unwrap();
    row.move_state.x = at.0;
    row.move_state.y = at.1;
    row.move_state.z = at.2;
    row.yaw = 0.0;
    row.pitch = 0.0;
    row.spawned_at_tick = 0;
    let from = tick.saturating_sub(16);
    for sample in from..=tick {
        row.record_pose(sample);
    }
}

fn swing(pm: &mut PlayerManager, tick: u32) -> u32 {
    place(pm, "s", (0.0, 1.7, 1.5), tick);
    place(pm, "v", (0.0, 1.7, 0.0), tick);
    pm.get_player_mut("v").unwrap().health = 1.0;
    pm.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Melee,
        shooter_id: "s".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: Some(Vec3::new(0.0, 1.7, 1.5)),
        client_tick: Some(tick),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    let result = pm.step_tick(tick);
    result.combat_burst[0].deaths[0].respawn_at_tick
}

#[test]
fn ranked_starts_in_prematch_with_doors_closed() {
    let pm = ranked(0x5555);
    assert!(pm.is_prematch_enabled());
    assert!(pm.is_prematch());
    assert_eq!(pm.match_phase(), "prematch");
    assert!(!pm.door_cycle_state(0).0);
    assert!(!pm.doors_open);
    assert_eq!(pm.match_end_tick, u32::MAX);
    assert_eq!(pm.match_seconds_remaining(0), 0);
    assert_eq!(pm.match_seed(), 0x5555);
}

#[test]
fn open_manager_starts_live_with_doors_open() {
    let pm = open_match(10);
    assert!(!pm.is_prematch_enabled());
    assert!(!pm.is_prematch());
    assert!(pm.is_live());
    assert_eq!(pm.match_phase(), "live");
    assert!(pm.door_cycle_state(0).0);
    assert!(pm.doors_open);
}

#[test]
fn debug_force_doors_overrides_the_prematch_lock() {
    let mut pm = ranked(1);
    assert!(!pm.door_cycle_state(0).0);
    pm.debug_force_doors_open = true;
    assert!(pm.door_cycle_state(0).0);
    assert!(pm.door_cycle_state(999_999).0);
    pm.debug_force_doors_open = false;
    assert!(!pm.door_cycle_state(0).0);
}

#[test]
fn cannot_start_under_four_humans_or_with_uneven_teams() {
    let mut pm = ranked(1);
    add_human(&mut pm, "s1", Team::A);
    add_human(&mut pm, "s2", Team::B);
    assert_eq!(pm.human_count(), 2);
    assert!(!pm.can_start_from_prematch());
    ready_all(&mut pm, &["s1", "s2"]);
    assert!(!pm.try_start_live_from_ready(10));
    assert!(pm.is_prematch());

    let mut uneven = ranked(1);
    add_human(&mut uneven, "s1", Team::A);
    add_human(&mut uneven, "s2", Team::A);
    add_human(&mut uneven, "s3", Team::B);
    assert_eq!(uneven.human_count(), 3);
    assert!(!uneven.can_start_from_prematch());

    add_human(&mut uneven, "s4", Team::B);
    assert_eq!(uneven.human_team_counts(), (2, 2));
    assert!(uneven.can_start_from_prematch());
    let state = uneven.prematch_state();
    assert!(state.can_vote);
    assert!(state.require_even_teams);
    assert_eq!(state.min_humans, 4);
    assert_eq!(state.team_humans_a, 2);
    assert_eq!(state.team_humans_b, 2);
}

#[test]
fn unanimous_ready_starts_live_and_keeps_the_prematch_seed() {
    let mut pm = ranked(0x5555);
    pm.enter_prematch(0);
    let seed = pm.match_seed();
    assert_ne!(seed, 0x5555);
    even_four(&mut pm);
    assert!(pm.can_start_from_prematch());
    assert!(!pm.try_start_live_from_ready(5));
    ready_all(&mut pm, &["s1", "s2", "s3"]);
    assert!(!pm.try_start_live_from_ready(5));
    assert!(pm.set_match_ready("s4", true));
    assert!(!pm.set_match_ready("s4", true), "duplicate ready");
    assert!(pm.try_start_live_from_ready(100));
    assert!(!pm.is_prematch());
    assert!(pm.is_live());
    assert_eq!(pm.match_phase(), "live");
    assert!(pm.doors_open);
    assert!(pm.door_cycle_state(100).0);
    assert_eq!(pm.match_seed(), seed);
    assert_eq!(pm.prematch_state().phase, "live");
    for id in ["s1", "s2", "s3", "s4"] {
        assert!(!pm.get_player(id).unwrap().unlimited_ammo);
    }
}

#[test]
fn join_and_leave_clear_votes_bots_do_not() {
    let mut pm = ranked(1);
    even_four(&mut pm);
    ready_all(&mut pm, &["s1", "s2", "s3", "s4"]);
    assert_eq!(pm.prematch_state().humans_ready, 4);
    assert_eq!(
        pm.prematch_state().ready_player_ids,
        vec!["s1", "s2", "s3", "s4"]
    );

    add_human(&mut pm, "s5", Team::A);
    assert_eq!(pm.prematch_state().humans_ready, 0);
    assert!(pm.prematch_state().ready_player_ids.is_empty());
    ready_all(&mut pm, &["s1", "s2", "s3", "s4", "s5"]);
    assert!(!pm.can_start_from_prematch(), "5 humans are uneven");
    assert!(!pm.try_start_live_from_ready(20));

    assert!(pm.remove_player("s5"));
    assert_eq!(pm.prematch_state().humans_ready, 0);

    ready_all(&mut pm, &["s1", "s2", "s3"]);
    pm.add_player("bot1".into(), "Bot".into(), Team::A, EntityRole::Bot, 0)
        .unwrap();
    assert_eq!(pm.human_count(), 4);
    assert_eq!(pm.prematch_state().humans_ready, 3);
    assert!(!pm.set_match_ready("bot1", true));
    pm.add_player(
        "agent:1".into(),
        "agent1".into(),
        Team::B,
        EntityRole::Agent,
        0,
    )
    .unwrap();
    assert_eq!(pm.prematch_state().humans_ready, 3);
    assert!(pm.can_start_from_prematch());
    assert!(!pm.try_start_live_from_ready(30));
}

#[test]
fn warm_up_does_not_score_and_ammo_does_not_empty() {
    let mut pm = ranked(1);
    add_human(&mut pm, "s1", Team::A);
    pm.get_player_mut("s1").unwrap().move_state.x = 0.0;
    pm.get_player_mut("s1").unwrap().move_state.z = 0.0;
    let (scores, winner) = pm.step_scores(50);
    assert!(scores.is_empty());
    assert!(winner.is_none());
    assert_eq!((pm.score_a, pm.score_b), (0, 0));

    let shooter = pm.get_player("s1").unwrap();
    assert!(shooter.unlimited_ammo);
    let mag = shooter.ammo[0].in_mag;
    pm.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "s1".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: None,
        client_tick: Some(1),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    let fired = pm.step_tick(1);
    assert_eq!(fired.combat_burst.len(), 1);
    assert_eq!(pm.get_player("s1").unwrap().ammo[0].in_mag, mag);
}

#[test]
fn duration_setter_and_clock_do_not_end_warm_up() {
    let mut pm = ranked(1);
    pm.set_match_duration_seconds(60, 0);
    assert_eq!(pm.match_end_tick, u32::MAX);
    assert_eq!(pm.match_duration_ticks, 60 * 60);
    let far = pm.door_cycle_state(0).1;
    assert_eq!(far, pm.match_duration_ticks);
    pm.match_end_tick = 1;
    let result = pm.step_tick(5);
    assert!(!result.game_over);
    assert!(pm.is_prematch());
}

#[test]
fn open_clock_still_ends_the_match() {
    let mut pm = open_match(1);
    pm.match_end_tick = 5;
    let result = pm.step_tick(5);
    assert!(result.game_over);
    assert!(pm.match_over);
    assert_eq!(pm.match_phase(), "intermission");
}

#[test]
fn after_a_draw_the_next_match_is_prematch_with_doors_shut() {
    let mut pm = ranked(1);
    go_live(&mut pm, 10);
    assert!(pm.force_draw());
    assert_eq!(pm.match_phase(), "intermission");
    assert!(!pm.force_draw(), "intermission draw is a no-op");
    pm.start_new_match(300);
    assert!(pm.is_prematch());
    assert_eq!(pm.match_phase(), "prematch");
    assert!(!pm.doors_open);
    assert!(!pm.door_cycle_state(300).0);
    assert_eq!(pm.match_end_tick, u32::MAX);
}

#[test]
fn prematch_respawn_uses_the_short_delay_while_doors_are_shut() {
    let mut pm = ranked(1);
    add_human(&mut pm, "s1", Team::A);
    let kill_tick = 120u32;
    {
        let body = pm.get_player_mut("s1").unwrap();
        body.alive = false;
        body.died_at_tick = Some(kill_tick);
    }
    assert!(pm.step_respawns(kill_tick + 299).is_empty());
    assert!(!pm.get_player("s1").unwrap().alive);
    let respawned = pm.step_respawns(kill_tick + 300);
    assert_eq!(respawned.len(), 1);
    assert!(pm.get_player("s1").unwrap().alive);
    assert_eq!(ms_to_ticks(RESPAWN_DELAY_MS), 300);
    assert_eq!(ms_to_ticks(RESPAWN_DELAY_CLOSED_MS), 900);
}

#[test]
fn death_packet_delay_follows_prematch_not_the_closed_door() {
    let tick = 80u32;
    let mut warm = ranked(1);
    add_human(&mut warm, "s", Team::A);
    add_human(&mut warm, "v", Team::B);
    assert!(!warm.doors_open);
    assert_eq!(swing(&mut warm, tick), tick + ms_to_ticks(RESPAWN_DELAY_MS));

    let mut closed = open_match(1);
    add_human(&mut closed, "s", Team::A);
    add_human(&mut closed, "v", Team::B);
    closed.doors_open = false;
    assert_eq!(
        swing(&mut closed, tick),
        tick + ms_to_ticks(RESPAWN_DELAY_CLOSED_MS)
    );

    let mut open = open_match(1);
    add_human(&mut open, "s", Team::A);
    add_human(&mut open, "v", Team::B);
    assert!(open.doors_open);
    assert_eq!(swing(&mut open, tick), tick + ms_to_ticks(RESPAWN_DELAY_MS));
}

#[test]
fn first_live_leave_voids_once() {
    let mut pm = ranked(1);
    go_live(&mut pm, 10);
    assert!(!pm.is_live_match_voided());
    assert!(pm.mark_live_match_voided("s1"));
    assert!(pm.is_live_match_voided());
    assert_eq!(pm.abandoned_by_player_id(), Some("s1"));
    assert!(!pm.mark_live_match_voided("s2"));
    assert_eq!(pm.abandoned_by_player_id(), Some("s1"));
}

#[test]
fn prematch_and_intermission_refuse_void_open_live_allows_it() {
    let mut warm = ranked(1);
    add_human(&mut warm, "s1", Team::A);
    assert!(!warm.mark_live_match_voided("s1"));
    assert!(!warm.is_live_match_voided());

    let mut ended = ranked(1);
    go_live(&mut ended, 10);
    assert!(ended.force_draw());
    assert!(!ended.mark_live_match_voided("s1"));

    let mut open = open_match(1);
    add_human(&mut open, "s1", Team::A);
    assert!(open.is_live());
    assert!(open.mark_live_match_voided("s1"));
}

#[test]
fn void_clears_on_the_next_prematch_and_on_begin_live() {
    let mut pm = ranked(1);
    go_live(&mut pm, 10);
    assert!(pm.mark_live_match_voided("s2"));
    pm.start_new_match(200);
    assert_eq!(pm.match_phase(), "prematch");
    assert!(!pm.is_live_match_voided());
    assert!(pm.abandoned_by_player_id().is_none());

    let mut live = open_match(1);
    add_human(&mut live, "s1", Team::A);
    assert!(live.mark_live_match_voided("s1"));
    live.begin_live_match(50);
    assert!(!live.is_live_match_voided());
    assert_eq!(live.match_seed(), 1, "first live start keeps the seed");
}

#[test]
fn natural_end_keeps_the_void_until_the_next_match() {
    let mut pm = ranked(1);
    go_live(&mut pm, 10);
    assert!(pm.mark_live_match_voided("s3"));
    assert!(pm.force_draw());
    assert!(pm.is_live_match_voided());
    assert_eq!(pm.match_phase(), "intermission");
    pm.start_new_match(600);
    assert!(!pm.is_live_match_voided());
    assert_eq!(pm.match_phase(), "prematch");
}

#[test]
fn restore_clears_void_and_ready_votes() {
    let mut pm = ranked(1);
    even_four(&mut pm);
    assert!(pm.set_match_ready("s1", true));
    let checkpoint = capture_checkpoint(&pm, 4, "prematch-restore");
    restore_checkpoint(&mut pm, &checkpoint);
    assert_eq!(pm.prematch_state().humans_ready, 0);
    assert!(pm.is_prematch());

    let mut live = ranked(1);
    go_live(&mut live, 10);
    assert!(live.mark_live_match_voided("s1"));
    let saved = capture_checkpoint(&live, 12, "void-restore");
    restore_checkpoint(&mut live, &saved);
    assert!(!live.is_live_match_voided());
    assert!(live.abandoned_by_player_id().is_none());
    assert!(live.is_live());
}

#[test]
fn first_begin_live_keeps_the_construct_seed_and_a_restart_reseeds() {
    let mut pm = open_match(10);
    pm.begin_live_match(0);
    assert_eq!(pm.match_seed(), 10);
    assert!(pm.force_draw());
    let before = pm.match_seed();
    pm.begin_live_match(100);
    assert_ne!(pm.match_seed(), before);
    assert!(pm.is_live());
}

#[test]
fn prematch_force_draw_is_a_no_op() {
    let mut pm = ranked(1);
    even_four(&mut pm);
    assert!(!pm.force_draw());
    assert!(pm.is_prematch());
}
