//! Capture scoring and match end against `PlayerManager.processScores`,
//! `checkMatchEnd`, `checkMatchTimeLimit`, and `endMatch`.

use doors_sim::{
    DOOR_CAPTURE_DWELL_MS, EntityRole, MATCH_RESTART_SECONDS, PlayerManager, RaidDoorPolicy,
    ScoreEvent, TICK_HZ, Team, ms_to_ticks,
};
use doors_world::{DoorsMap, MapCollision, WindowBody};
use std::sync::Arc;

const SPAN: f64 = 20.0;

fn manager() -> PlayerManager {
    let json = format!(
        r#"{{
            "version": 1,
            "name": "scoring-end",
            "bounds": {{"minX": -{SPAN}, "maxX": {SPAN}, "minZ": -{SPAN}, "maxZ": {SPAN}}},
            "gridSize": 1,
            "walls": [],
            "teamA": {{"corners": [0, 1], "edge": "south", "doorHalfWidth": 2.5, "spawnRadius": 3}},
            "teamB": {{"corners": [2, 3], "edge": "north", "doorHalfWidth": 2.5, "spawnRadius": 3}}
        }}"#
    );
    let map = DoorsMap::from_json_str(&json).expect("arena map");
    let mut pm = PlayerManager::new(Arc::new(MapCollision::new(map, WindowBody::Human)), 7);
    pm.set_match_duration_seconds(60, 0);
    pm
}

fn add(pm: &mut PlayerManager, id: &str, team: Team) {
    pm.add_player(id.into(), id.into(), team, EntityRole::Human, 0)
        .expect("seat");
}

/// Stand in the enemy door: team A captures north (+z), team B south (-z).
fn pin_in_enemy_door(pm: &mut PlayerManager, id: &str, x: f64) {
    let row = pm.get_player_mut(id).unwrap();
    let z = match row.team {
        Team::A => SPAN - 0.5,
        Team::B => -(SPAN - 0.5),
    };
    row.move_state.x = x;
    row.move_state.y = 1.6;
    row.move_state.z = z;
    row.alive = true;
}

/// Dwell in the door until the first capture lands. `dead` stay down.
fn capture(
    pm: &mut PlayerManager,
    pinned: &[&str],
    dead: &[&str],
) -> (u32, Vec<ScoreEvent>, Option<Team>) {
    let dwell = ms_to_ticks(DOOR_CAPTURE_DWELL_MS);
    for tick in 1..=dwell + 2 {
        for id in pinned {
            pin_in_enemy_door(pm, id, 0.0);
        }
        for id in dead {
            pm.get_player_mut(id).unwrap().alive = false;
        }
        let (scores, winner) = pm.step_scores(tick);
        if !scores.is_empty() {
            return (tick, scores, winner);
        }
    }
    panic!("no capture within the dwell window");
}

#[test]
fn same_tick_captures_all_count_before_the_win_check() {
    let mut pm = manager();
    add(&mut pm, "a1", Team::A);
    add(&mut pm, "b1", Team::B);
    pm.begin_live_match(0);
    pm.score_a = 20;
    pm.score_b = 19;

    // `a1` sorts first. Its capture alone would be 21-19, a win. B's capture
    // on the same tick makes it 21-20, so TS `checkMatchEnd` finds no winner.
    let (_, scores, winner) = capture(&mut pm, &["a1", "b1"], &[]);
    assert_eq!(scores.len(), 2, "both captures count");
    assert_eq!((pm.score_a, pm.score_b), (21, 20));
    assert_eq!(winner, None);
    assert!(!pm.match_over);
    assert_eq!(pm.restart_at_tick, None);
}

#[test]
fn a_score_win_schedules_the_restart_in_the_sim() {
    let mut pm = manager();
    add(&mut pm, "a1", Team::A);
    pm.begin_live_match(0);
    pm.score_a = 20;
    pm.score_b = 0;
    let (tick, _, _) = capture(&mut pm, &["a1"], &[]);
    assert!(pm.match_over);
    assert_eq!(pm.ended_winner(), Some(Some(Team::A)));
    assert_eq!(
        pm.restart_at_tick,
        Some(tick + MATCH_RESTART_SECONDS * TICK_HZ)
    );
    assert!(pm.is_restart_due(tick + MATCH_RESTART_SECONDS * TICK_HZ));
}

#[test]
fn the_clock_end_schedules_the_configured_intermission() {
    let mut pm = manager();
    pm.set_intermission_seconds(10);
    pm.match_end_tick = 5;
    let result = pm.step_tick(5);
    assert!(result.game_over);
    assert_eq!(pm.restart_at_tick, Some(5 + 10 * TICK_HZ));

    // 0 keeps the TS default.
    let mut pm = manager();
    pm.set_intermission_seconds(0);
    pm.match_end_tick = 5;
    pm.step_tick(5);
    assert_eq!(pm.restart_at_tick, Some(5 + MATCH_RESTART_SECONDS * TICK_HZ));
}

#[test]
fn raid_capture_lists_every_living_teammate_it_sent_home() {
    let mut pm = manager();
    add(&mut pm, "a1", Team::A);
    add(&mut pm, "a2", Team::A);
    add(&mut pm, "a3", Team::A);
    pm.set_raid_door_policy(RaidDoorPolicy::Open, 0);
    // a3 is dead and stays where it fell.
    let (_, scores, _) = capture(&mut pm, &["a1"], &["a3"]);
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0].scorer_id, "a1");
    assert_eq!(scores[0].reset_player_ids, vec!["a1".to_owned(), "a2".to_owned()]);
    assert!(!pm.match_over, "raid scoring never ends the match");
}

#[test]
fn competitive_capture_resets_nobody_else() {
    let mut pm = manager();
    add(&mut pm, "a1", Team::A);
    add(&mut pm, "a2", Team::A);
    pm.begin_live_match(0);
    let (_, scores, _) = capture(&mut pm, &["a1"], &[]);
    assert_eq!(scores.len(), 1);
    assert!(scores[0].reset_player_ids.is_empty());
}

#[test]
fn a_new_match_clears_the_score_cooldown() {
    let mut pm = manager();
    add(&mut pm, "a1", Team::A);
    pm.begin_live_match(0);
    let (first, _, _) = capture(&mut pm, &["a1"], &[]);

    // Restart right away, still inside the 500 ms cooldown of that capture.
    pm.begin_live_match(first + 1);
    let dwell = ms_to_ticks(DOOR_CAPTURE_DWELL_MS);
    let mut scored_at = None;
    for tick in first + 1..=first + 1 + dwell + 1 {
        pin_in_enemy_door(&mut pm, "a1", 0.0);
        if !pm.step_scores(tick).0.is_empty() {
            scored_at = Some(tick);
            break;
        }
    }
    let scored_at = scored_at.expect("TS lastScoreAtTick = -Infinity: no cooldown");
    assert!(scored_at < first + ms_to_ticks(doors_sim::SCORE_COOLDOWN_MS));
}

#[test]
fn step_world_rules_leaves_respawns_to_the_caller() {
    let mut pm = manager();
    add(&mut pm, "a1", Team::A);
    pm.set_raid_door_policy(RaidDoorPolicy::Open, 0);
    let due = ms_to_ticks(doors_sim::RAID_RESPAWN_DELAY_MS);
    {
        let row = pm.get_player_mut("a1").unwrap();
        row.alive = false;
        row.died_at_tick = Some(0);
    }
    let result = pm.step_world_rules(due);
    assert!(result.respawns.is_empty());
    assert!(!pm.get_player("a1").unwrap().alive);
    let respawns = pm.step_respawns(due);
    assert_eq!(respawns.len(), 1);
    assert!(pm.get_player("a1").unwrap().alive);
}
