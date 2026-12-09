//! `RaidMatch_test.ts` and `raidEnd_test.ts` oracles, run on a synthetic
//! catalog: the driver is public, which raids exist is host data.

use doors_sim::PlayerManager;
use doors_sim::{
    RAID_DEFAULT_MAX_TIME_SECONDS, RAID_FAIL_RETURN_SECONDS, RAID_RESPAWN_DELAY_MS,
    RAID_WIN_RETURN_SECONDS, RaidAgentEncounter, RaidBossEncounter, RaidCapture, RaidCatalog,
    RaidDef, RaidDoorPolicy, RaidFailReason, RaidMatch, RaidMatchInput, RaidMiniEncounter,
    RaidNormals, RaidRound, TICK_HZ, Team,
};
use doors_world::{DoorsMap, MapCollision, WindowBody};
use std::sync::Arc;

const MINI: RaidMiniEncounter = RaidMiniEncounter {
    count: 2,
    max_health: 20.0,
    scale: 0.8,
    move_speed_scale: 1.3,
    count_bonus_at_four_plus: Some(1),
};

const BOSS: RaidBossEncounter = RaidBossEncounter {
    count: 2,
    max_health: 200.0,
    scale: 1.3,
    move_speed_scale: 0.65,
    count_bonus_at_four_plus: Some(1),
};

const SCALED_ROUNDS: [RaidRound; 10] = [RaidRound::plain("Courtyard"); 10];

const PARTY_ROUNDS: [RaidRound; 4] = [
    RaidRound::plain("Courtyard"),
    RaidRound {
        agent: Some(RaidAgentEncounter {
            count: 2,
            delay_seconds: 5.0,
        }),
        ..RaidRound::plain("Courtyard")
    },
    RaidRound::plain("Levels"),
    RaidRound {
        boss: Some(RaidBossEncounter {
            count_bonus_at_four_plus: None,
            ..BOSS
        }),
        ..RaidRound::plain("Levels")
    },
];

const EXPLICIT_ROUNDS: [RaidRound; 3] = [
    RaidRound::normals("Courtyard", 2, 1),
    RaidRound {
        mini: Some(MINI),
        ..RaidRound::normals("Cornfield", 4, 1)
    },
    RaidRound {
        mini: Some(RaidMiniEncounter { count: 4, ..MINI }),
        boss: Some(BOSS),
        ..RaidRound::normals("Levels", 4, 1)
    },
];

const RAIDS: [RaidDef; 3] = [
    RaidDef {
        id: "scaled",
        title: "Scaled",
        map: "Courtyard",
        rounds: &SCALED_ROUNDS,
        door_goal: 10,
        max_time_seconds: RAID_DEFAULT_MAX_TIME_SECONDS,
        normals: RaidNormals::DoorScaled,
    },
    RaidDef {
        id: "party",
        title: "Party",
        map: "Courtyard",
        rounds: &PARTY_ROUNDS,
        door_goal: 4,
        max_time_seconds: 300,
        normals: RaidNormals::Wave { party_bonus: true },
    },
    RaidDef {
        id: "explicit",
        title: "Explicit",
        map: "Courtyard",
        rounds: &EXPLICIT_ROUNDS,
        door_goal: 3,
        max_time_seconds: 360,
        normals: RaidNormals::Wave { party_bonus: false },
    },
];

const CATALOG: RaidCatalog = RaidCatalog {
    raids: &RAIDS,
    first_id: "scaled",
};

fn input(id: Option<&str>, team: Team, humans: Option<u32>) -> RaidMatchInput {
    RaidMatchInput {
        raid_id: id.map(str::to_owned),
        title: None,
        human_team: team,
        expected_humans: humans,
        allow_solo: false,
        goal: None,
        max_time_seconds: None,
        now_ms: 0,
        start_wait_seconds: None,
    }
}

fn new_raid(id: &str, team: Team, humans: u32) -> RaidMatch {
    RaidMatch::new(input(Some(id), team, Some(humans)), &CATALOG)
}

fn open_pm() -> PlayerManager {
    let json = r#"{
        "version": 1,
        "name": "raid-end",
        "bounds": {"minX": -10, "maxX": 10, "minZ": -10, "maxZ": 10},
        "gridSize": 1,
        "walls": [],
        "teamA": {"corners": [0, 1], "edge": "south", "doorHalfWidth": 2, "spawnRadius": 2},
        "teamB": {"corners": [2, 3], "edge": "north", "doorHalfWidth": 2, "spawnRadius": 2}
    }"#;
    let map = DoorsMap::from_json_str(json).expect("arena");
    PlayerManager::new(Arc::new(MapCollision::new(map, WindowBody::Human)), 1)
}

#[test]
fn raid_waves_last_door_wins() {
    let mut raid = new_raid("scaled", Team::A, 2);
    assert_eq!(raid.max_time_seconds, RAID_DEFAULT_MAX_TIME_SECONDS);
    assert_eq!(raid.respawn_ms, RAID_RESPAWN_DELAY_MS);
    assert_eq!(raid.hud(0).respawn_ms, RAID_RESPAWN_DELAY_MS);
    assert_eq!(raid.hud(0).title, "Scaled");
    assert!(raid.try_start(2));
    assert_eq!(raid.wave, 1);
    assert_eq!(RaidMatch::bot_name(1), "bot");
    assert_eq!(RaidMatch::bot_name(2), "bot2");
    assert_eq!(RaidMatch::bot_name(10), "bot10");
    assert_eq!(raid.wave_for_score(0), 1);
    assert_eq!(raid.wave_for_score(3), 4);
    assert_eq!(raid.on_human_capture(9), RaidCapture::Wave);
    assert_eq!(raid.wave, 10);
    assert_eq!(raid.on_human_capture(10), RaidCapture::Win);
    assert!(raid.ended);
}

#[test]
fn raid_fails_on_wipe_enemy_capture_empty_or_timeout() {
    let mut wipe = new_raid("scaled", Team::B, 2);
    wipe.try_start(2);
    assert!(wipe.all_humans_dead(&[(Team::B, false), (Team::B, false)]));
    assert_eq!(wipe.on_wipe(), RaidFailReason::Wipe);

    let mut capture = new_raid("scaled", Team::A, 2);
    capture.try_start(2);
    assert_eq!(capture.on_enemy_capture(), RaidFailReason::EnemyCapture);

    let mut empty = new_raid("scaled", Team::A, 2);
    empty.try_start(2);
    assert_eq!(empty.on_empty(), RaidFailReason::Empty);

    let mut timeout = new_raid("scaled", Team::A, 2);
    timeout.try_start(2);
    assert_eq!(timeout.on_timeout(), RaidFailReason::Timeout);
}

#[test]
fn raid_does_not_start_short_of_the_reserved_humans() {
    let mut raid = new_raid("scaled", Team::A, 3);
    assert!(!raid.try_start(1));
    assert!(!raid.try_start(2));
    assert!(raid.try_start(3));
}

#[test]
fn solo_unlock_starts_on_the_first_human() {
    let mut raid = RaidMatch::new(
        RaidMatchInput {
            allow_solo: true,
            now_ms: 1_000,
            start_wait_seconds: Some(30),
            ..input(None, Team::A, Some(2))
        },
        &CATALOG,
    );
    assert_eq!(raid.raid_id, "scaled");
    assert!(raid.allow_solo);
    assert!(!raid.start_wait_elapsed(1_000));
    assert!(raid.try_start(1));
    assert!(raid.started);
    assert_eq!(raid.expected_humans, 1);

    let mut empty = RaidMatch::new(
        RaidMatchInput {
            allow_solo: true,
            now_ms: 1_000,
            ..input(None, Team::A, None)
        },
        &CATALOG,
    );
    assert!(!empty.try_start(0));

    let mut locked = new_raid("scaled", Team::A, 2);
    assert!(!locked.allow_solo);
    assert!(!locked.try_start(1));
}

#[test]
fn a_reserved_raid_never_starts_short_handed() {
    let mut raid = RaidMatch::new(
        RaidMatchInput {
            now_ms: 1_000,
            start_wait_seconds: Some(120),
            ..input(None, Team::A, Some(3))
        },
        &CATALOG,
    );
    assert!(!raid.start_wait_elapsed(120_999));
    assert!(!raid.try_start(2));
    assert!(raid.start_wait_elapsed(121_000));
    assert!(!raid.try_start(2));
    assert!(raid.try_start(3));
    assert_eq!(raid.expected_humans, 3);
}

#[test]
fn later_joins_raise_the_reserved_count_before_start() {
    let mut raid = new_raid("scaled", Team::A, 2);
    raid.raise_expected_humans(4);
    assert_eq!(raid.expected_humans, 4);
    assert!(!raid.try_start(2));
    assert!(raid.try_start(4));
}

#[test]
fn door_scaled_bot_count_grows_with_doors_and_players() {
    let mut raid = new_raid("scaled", Team::A, 2);
    assert_eq!(raid.plan_for_wave(1).bot_count, 2);
    assert_eq!(raid.plan_for_wave(2).bot_count, 3);
    assert_eq!(raid.plan_for_wave(10).bot_count, 7);
    raid.raise_expected_humans(4);
    assert_eq!(raid.plan_for_wave(1).bot_count, 3);
}

#[test]
fn wave_plans_switch_maps_and_expose_encounters() {
    let raid = new_raid("party", Team::A, 2);
    let wave1 = raid.plan_for_wave(1);
    assert_eq!(wave1.wave, 1);
    assert_eq!(wave1.map, "Courtyard");
    assert_eq!(wave1.next_map.as_deref(), Some("Levels"));
    assert!(wave1.prev_map.is_none());
    assert_eq!(wave1.bot_count, 1);
    assert!(wave1.agent_encounter.is_none());

    let wave2 = raid.plan_for_wave(2);
    assert_eq!(wave2.bot_count, 2);
    let agents = wave2.agent_encounter.unwrap();
    assert_eq!(agents.count, 2);
    assert_eq!(agents.delay_seconds, 5.0);

    let wave3 = raid.plan_for_wave(3);
    assert_eq!(wave3.map, "Levels");
    assert_eq!(wave3.prev_map.as_deref(), Some("Courtyard"));
    assert!(wave3.next_map.is_none());

    let wave4 = raid.plan_for_wave(4);
    assert_eq!(wave4.bot_count, 0);
    let boss = wave4.boss_encounter.unwrap();
    assert_eq!(boss.count, 2);
    assert_eq!(boss.max_health, 200.0);
    assert!(boss.count_bonus_at_four_plus.is_none());
    // Clamped to the goal.
    assert_eq!(raid.plan_for_wave(99).wave, 4);
}

#[test]
fn wave_rule_party_bonus_scales_with_three_and_four_humans() {
    let duo = new_raid("party", Team::A, 2);
    let trio = new_raid("party", Team::A, 3);
    let quad = new_raid("party", Team::A, 4);
    assert_eq!(duo.plan_for_wave(1).bot_count, 1);
    assert_eq!(trio.plan_for_wave(1).bot_count, 2);
    assert_eq!(quad.plan_for_wave(1).bot_count, 3);
    assert_eq!(quad.plan_for_wave(3).bot_count, 5);
    assert_eq!(duo.plan_for_wave(4).bot_count, 0);
    assert_eq!(quad.plan_for_wave(4).bot_count, 0);
}

#[test]
fn explicit_rounds_win_on_the_goal_door() {
    let mut raid = new_raid("explicit", Team::A, 2);
    assert_eq!(raid.goal, 3);
    assert_eq!(raid.max_time_seconds, 360);
    assert!(raid.try_start(2));
    assert_eq!(raid.on_human_capture(2), RaidCapture::Wave);
    assert_eq!(raid.wave, 3);
    assert_eq!(raid.on_human_capture(3), RaidCapture::Win);
    assert!(raid.ended);
}

#[test]
fn explicit_counts_and_four_plus_bonuses() {
    let duo = new_raid("explicit", Team::A, 2);
    assert_eq!(duo.plan_for_wave(1).bot_count, 2);
    assert_eq!(duo.plan_for_wave(2).bot_count, 4);
    assert_eq!(duo.plan_for_wave(2).mini_encounter.unwrap().count, 2);
    let wave3 = duo.plan_for_wave(3);
    assert_eq!(wave3.bot_count, 4);
    assert_eq!(wave3.mini_encounter.unwrap().count, 4);
    assert_eq!(wave3.boss_encounter.unwrap().count, 2);

    let trio = new_raid("explicit", Team::A, 3);
    assert_eq!(trio.plan_for_wave(1).bot_count, 3);
    assert_eq!(trio.plan_for_wave(2).mini_encounter.unwrap().count, 2);
    assert_eq!(trio.plan_for_wave(3).boss_encounter.unwrap().count, 2);

    let quad = new_raid("explicit", Team::B, 4);
    assert_eq!(quad.plan_for_wave(2).bot_count, 5);
    assert_eq!(quad.plan_for_wave(2).mini_encounter.unwrap().count, 3);
    assert_eq!(quad.plan_for_wave(3).mini_encounter.unwrap().count, 5);
    assert_eq!(quad.plan_for_wave(3).boss_encounter.unwrap().count, 3);
}

#[test]
fn an_unknown_raid_falls_back_to_wave_counts_and_the_default_clock() {
    let raid = new_raid("nowhere", Team::A, 2);
    assert_eq!(raid.raid_id, "nowhere");
    assert_eq!(raid.goal, doors_sim::RAID_DOOR_GOAL);
    assert_eq!(raid.max_time_seconds, RAID_DEFAULT_MAX_TIME_SECONDS);
    assert_eq!(raid.plan_for_wave(3).bot_count, 3);
    assert_eq!(raid.plan_for_wave(3).map, raid.initial_map);

    let empty = RaidMatch::new(input(None, Team::A, Some(2)), &RaidCatalog::EMPTY);
    assert_eq!(empty.raid_id, "");
    assert_eq!(empty.plan_for_wave(1).bot_count, 1);
}

#[test]
fn raid_fail_schedules_a_60s_return_and_idle_reset_clears_game_over() {
    let mut pm = open_pm();
    pm.add_player(
        "h1".into(),
        "Ada".into(),
        Team::A,
        doors_sim::EntityRole::Human,
        0,
    );
    let end = pm
        .force_end_match(10, Some(Team::B), true, Some(RAID_FAIL_RETURN_SECONDS))
        .expect("end");
    assert_eq!(end.restart_in_seconds, RAID_FAIL_RETURN_SECONDS);
    assert!(!pm.is_restart_due(10));
    assert!(pm.is_restart_due(10 + RAID_FAIL_RETURN_SECONDS * TICK_HZ));
    pm.clear_scheduled_restart();
    assert!(pm.match_over);
    assert_eq!(pm.ended_winner(), Some(Some(Team::B)));
    pm.start_new_match(20);
    assert!(!pm.match_over);
    assert_eq!(pm.ended_winner(), None);
}

#[test]
fn raid_clock_arms_to_the_catalog_max_time() {
    let mut pm = open_pm();
    pm.set_match_clock(10, RAID_DEFAULT_MAX_TIME_SECONDS);
    assert!(!pm.is_match_time_expired(10));
    assert!(pm.is_match_time_expired(10 + RAID_DEFAULT_MAX_TIME_SECONDS * TICK_HZ));
    assert_eq!(
        pm.match_end_tick,
        10 + RAID_DEFAULT_MAX_TIME_SECONDS * TICK_HZ
    );
}

#[test]
fn raid_win_schedules_a_short_return() {
    let mut pm = open_pm();
    let end = pm
        .force_end_match(10, Some(Team::A), true, Some(RAID_WIN_RETURN_SECONDS))
        .expect("win");
    assert_eq!(end.restart_in_seconds, RAID_WIN_RETURN_SECONDS);
    assert!(!pm.is_restart_due(10));
    assert!(pm.is_restart_due(10 + RAID_WIN_RETURN_SECONDS * TICK_HZ));
}

#[test]
fn idle_policy_locks_doors_and_open_policy_stays_open() {
    let mut pm = open_pm();
    pm.set_raid_door_policy(RaidDoorPolicy::Idle, 0);
    let (open, _) = pm.door_cycle_state(0);
    assert!(!open);
    let (later, _) = pm.door_cycle_state(999_999);
    assert!(!later);
    pm.set_raid_door_policy(RaidDoorPolicy::Open, 0);
    assert!(pm.door_cycle_state(0).0);
    assert!(pm.door_cycle_state(999_999).0);
}

#[test]
fn raid_policy_skips_the_competitive_clock_and_score_win() {
    let mut pm = open_pm();
    pm.set_raid_door_policy(RaidDoorPolicy::Open, 0);
    pm.match_end_tick = 5;
    let result = pm.step_tick(5);
    assert!(!result.game_over);
    assert!(!pm.match_over);
}

#[test]
fn competitive_policy_off_still_ends_on_the_clock() {
    let mut pm = open_pm();
    assert_eq!(pm.raid_door_policy, RaidDoorPolicy::Off);
    pm.match_end_tick = 5;
    let result = pm.step_tick(5);
    assert!(result.game_over);
    assert!(pm.match_over);
}
