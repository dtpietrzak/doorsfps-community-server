//! Zombots wave plan and match intents. Counterpart of
//! `server-community/shared/zombots/ZombotsMatch_test.ts`.

use doors_sim::zombots::{
    Xz, ZOMBOTS_PARTY_MIN_PLAYERS, ZOMBOTS_TUNING, ZombotsEvent, ZombotsIntent, ZombotsMatch,
    ZombotsMatchTuning, ZombotsPhase, ZombotsSpawnPoint, zombots_start_min_players, zombots_wave_plan,
};

fn pad() -> ZombotsSpawnPoint {
    ZombotsSpawnPoint {
        id: "a".into(),
        p: Xz { x: 1.0, z: 2.0 },
    }
}

fn rooms() -> Vec<ZombotsSpawnPoint> {
    vec![
        ZombotsSpawnPoint { id: "a".into(), p: Xz { x: 1.0, z: 2.0 } },
        ZombotsSpawnPoint { id: "b".into(), p: Xz { x: 3.0, z: 4.0 } },
        ZombotsSpawnPoint { id: "c".into(), p: Xz { x: 5.0, z: 6.0 } },
    ]
}

fn open(_id: &str) -> bool {
    true
}

fn joined(id: &str) -> ZombotsEvent {
    ZombotsEvent::PlayerJoined { player_id: id.into() }
}

fn spawned(id: &str) -> ZombotsEvent {
    ZombotsEvent::ZombieSpawned {
        zombie_id: id.into(),
        spawn_id: "a".into(),
    }
}

fn killed(id: &str) -> ZombotsEvent {
    ZombotsEvent::ZombieKilled {
        by: Some("a".into()),
        zombie_id: id.into(),
    }
}

fn spawn_ids(intents: &[ZombotsIntent]) -> Vec<&str> {
    intents
        .iter()
        .filter_map(|intent| match intent {
            ZombotsIntent::SpawnZombie { spawn_id, .. } => Some(spawn_id.as_str()),
            _ => None,
        })
        .collect()
}

fn stock() -> ZombotsMatchTuning {
    ZombotsMatchTuning::stock()
}

#[test]
fn party_start_is_two_unless_dev_solo() {
    assert_eq!(ZOMBOTS_PARTY_MIN_PLAYERS, 2);
    assert_eq!(ZOMBOTS_TUNING.players.max, 4);
    assert_eq!(ZOMBOTS_TUNING.players.min, 1);
    assert_eq!(zombots_start_min_players(false), 2);
    assert_eq!(zombots_start_min_players(true), 1);
}

#[test]
fn wave_plan_scales_with_humans_and_steps() {
    let tuning = stock();
    let one = zombots_wave_plan(1.0, 1.0, &tuning);
    assert_eq!(one.count, 6);
    assert_eq!(one.step, 0);
    assert_eq!(one.health, ZOMBOTS_TUNING.zombie.base_health);
    assert_eq!(one.melee_damage, ZOMBOTS_TUNING.zombie.base_melee_damage);
    assert_eq!(one.speed_scale, ZOMBOTS_TUNING.zombie.base_speed_scale);
    assert!(one.speed_scale < ZOMBOTS_TUNING.zombie.max_speed_scale);

    assert_eq!(zombots_wave_plan(1.0, 2.0, &tuning).count, 10);
    assert_eq!(zombots_wave_plan(1.0, 3.0, &tuning).count, 13);
    assert_eq!(zombots_wave_plan(1.0, 4.0, &tuning).count, 17);
    assert_eq!(zombots_wave_plan(2.0, 1.0, &tuning).count, 8);
    assert_eq!(zombots_wave_plan(2.0, 1.0, &tuning).step, 0);

    let stepped = zombots_wave_plan(3.0, 1.0, &tuning);
    assert_eq!(stepped.count, 10);
    assert_eq!(stepped.step, 1);
    assert_eq!(
        stepped.health,
        ZOMBOTS_TUNING.zombie.base_health + ZOMBOTS_TUNING.zombie.health_per_step
    );
    assert_eq!(
        stepped.melee_damage,
        ZOMBOTS_TUNING.zombie.base_melee_damage + ZOMBOTS_TUNING.zombie.melee_damage_per_step
    );
    assert_eq!(zombots_wave_plan(4.0, 1.0, &tuning).count, 12);
    assert_eq!(zombots_wave_plan(4.0, 1.0, &tuning).step, 1);
    assert_eq!(zombots_wave_plan(4.0, 4.0, &tuning).count, 34);
    assert_eq!(zombots_wave_plan(4.0, 4.0, &tuning).step, 1);

    let at_cap = zombots_wave_plan(11.0, 1.0, &tuning);
    let past_cap = zombots_wave_plan(13.0, 1.0, &tuning);
    assert_eq!(at_cap.step, 5);
    assert_eq!(
        at_cap.health,
        ZOMBOTS_TUNING.zombie.base_health + ZOMBOTS_TUNING.zombie.health_per_step * 5.0
    );
    assert!(at_cap.speed_scale <= ZOMBOTS_TUNING.zombie.max_speed_scale);
    assert_eq!(past_cap.step, 6);
    assert_eq!(past_cap.speed_scale, ZOMBOTS_TUNING.zombie.max_speed_scale);
    assert_eq!(
        past_cap.health,
        ZOMBOTS_TUNING.zombie.base_health + ZOMBOTS_TUNING.zombie.health_per_step * 6.0
    );
    let uncapped = ZOMBOTS_TUNING.zombie.base_speed_scale
        + ZOMBOTS_TUNING.zombie.speed_scale_per_step * f64::from(past_cap.step);
    assert!(uncapped > ZOMBOTS_TUNING.zombie.max_speed_scale);

    assert_eq!(zombots_wave_plan(1.0, 0.0, &tuning).humans, 1);
    assert_eq!(zombots_wave_plan(1.0, 0.0, &tuning).count, one.count);
    assert_eq!(zombots_wave_plan(1.0, 99.0, &tuning).humans, 4);
    assert_eq!(
        zombots_wave_plan(1.0, 99.0, &tuning).count,
        zombots_wave_plan(1.0, 4.0, &tuning).count
    );
    assert_eq!(zombots_wave_plan(1.0, 1.9, &tuning).humans, 1);
    assert_eq!(zombots_wave_plan(0.0, 1.0, &tuning), one);
    assert_eq!(zombots_wave_plan(3.9, 1.0, &tuning).wave, 3);
    assert_eq!(zombots_wave_plan(3.9, 1.0, &tuning).count, stepped.count);

    let mut custom = stock();
    custom.base_count = 1.0;
    custom.growth_per_wave = 10.0;
    custom.step_every_waves = 2.0;
    assert_eq!(zombots_wave_plan(2.0, 1.0, &custom).step, 0);
    assert_eq!(zombots_wave_plan(2.0, 1.0, &custom).count, 11);
    assert_eq!(zombots_wave_plan(3.0, 1.0, &custom).step, 1);
    assert_eq!(zombots_wave_plan(3.0, 1.0, &custom).count, 21);
}

#[test]
fn first_intermission_starts_the_wave_and_spaces_spawns() {
    let tuning = stock();
    let first = ZOMBOTS_TUNING.timing.first_intermission_ms;
    let gap = ZOMBOTS_TUNING.timing.spawn_interval_ms;
    let mut match_ = ZombotsMatch::new(vec![pad()], Box::new(|| 0.0), None);
    assert_eq!(match_.phase(), ZombotsPhase::Waiting);
    assert_eq!(match_.wave(), 0);
    assert_eq!(match_.zombies_left(), 0);
    assert!(match_.tick(60_000.0, &[], &open).is_empty());
    assert_eq!(match_.phase(), ZombotsPhase::Waiting);

    assert!(match_.tick(0.0, &[joined("p")], &open).is_empty());
    assert_eq!(match_.phase(), ZombotsPhase::Intermission);
    assert_eq!(match_.ms_until_next_wave(), first);

    assert!(match_.tick(4_000.0, &[], &open).is_empty());
    assert!(match_.tick(0.0, &[joined("q")], &open).is_empty());
    assert_eq!(match_.ms_until_next_wave(), first - 4_000.0);
    assert_eq!(match_.humans().len(), 2);

    let mut early = ZombotsMatch::new(vec![pad()], Box::new(|| 0.0), None);
    assert!(early.tick(first - 1.0, &[joined("p")], &open).is_empty());
    assert_eq!(early.phase(), ZombotsPhase::Intermission);
    assert_eq!(early.ms_until_next_wave(), 1.0);

    let started = match_.tick(first - 4_000.0, &[], &open);
    let plan = zombots_wave_plan(1.0, 2.0, &tuning);
    assert_eq!(match_.phase(), ZombotsPhase::Wave);
    assert_eq!(match_.wave(), 1);
    assert_eq!(match_.ms_until_next_wave(), 0.0);
    assert_eq!(
        started[0],
        ZombotsIntent::WaveStart {
            wave: 1,
            zombie_count: plan.count,
        }
    );
    assert_eq!(plan.count, 10);
    assert_eq!(
        started[1],
        ZombotsIntent::SpawnZombie {
            wave: 1,
            spawn_id: "a".into(),
            p: Xz { x: 1.0, z: 2.0 },
            health: plan.health,
            speed_scale: plan.speed_scale,
            model_scale: 1.0,
            grandpa: false,
            tall: false,
            melee_damage: plan.melee_damage,
        }
    );
    assert_eq!(started.len(), 2);
    assert_eq!(match_.zombies_left(), plan.count);
    assert!(match_.tick(gap - 1.0, &[], &open).is_empty());
    let next = match_.tick(1.0, &[], &open);
    assert_eq!(next.len(), 1);
    assert!(matches!(next[0], ZombotsIntent::SpawnZombie { .. }));
    assert_eq!(match_.zombies_left(), plan.count);
}

#[test]
fn four_humans_scale_the_first_wave() {
    let tuning = stock();
    let mut match_ = ZombotsMatch::new(vec![pad()], Box::new(|| 0.0), None);
    let intents = match_.tick(
        ZOMBOTS_TUNING.timing.first_intermission_ms,
        &[joined("a"), joined("b"), joined("c"), joined("d")],
        &open,
    );
    let count = zombots_wave_plan(1.0, 4.0, &tuning).count;
    assert_eq!(
        intents[0],
        ZombotsIntent::WaveStart {
            wave: 1,
            zombie_count: count,
        }
    );
    assert_eq!(count, 17);
    assert_eq!(match_.zombies_left(), 17);
}

#[test]
fn pending_spawns_count_against_max_alive() {
    let mut tuning = stock();
    tuning.first_intermission_ms = 10.0;
    tuning.intermission_ms = 10.0;
    tuning.spawn_interval_ms = 100.0;
    tuning.base_count = 5.0;
    tuning.growth_per_wave = 0.0;
    tuning.player_count_multiplier = vec![1.0, 1.0, 1.0, 1.0];
    tuning.max_alive = 2;
    let mut match_ = ZombotsMatch::new(vec![pad()], Box::new(|| 0.0), Some(tuning));
    let started = match_.tick(10_000.0, &[joined("p")], &open);
    assert_eq!(
        started[0],
        ZombotsIntent::WaveStart {
            wave: 1,
            zombie_count: 5,
        }
    );
    assert_eq!(spawn_ids(&started).len(), 2);
    assert_eq!(match_.zombies_left(), 5);
    assert!(spawn_ids(&match_.tick(10_000.0, &[], &open)).is_empty());
    assert_eq!(match_.zombies_left(), 5);
    assert!(match_.tick(0.0, &[spawned("z1"), spawned("z2")], &open).is_empty());
    assert!(spawn_ids(&match_.tick(10_000.0, &[], &open)).is_empty());
    assert!(match_.tick(0.0, &[spawned("z1")], &open).is_empty());
    assert_eq!(match_.zombies_left(), 5);
    let freed = match_.tick(0.0, &[killed("z1")], &open);
    assert_eq!(spawn_ids(&freed), ["a"]);
    assert_eq!(match_.phase(), ZombotsPhase::Wave);
    assert_eq!(match_.zombies_left(), 4);
    assert!(spawn_ids(&match_.tick(0.0, &[], &open)).is_empty());
}

#[test]
fn round_robin_skips_spawns_the_gate_closes() {
    let mut tuning = stock();
    tuning.first_intermission_ms = 5.0;
    tuning.intermission_ms = 5.0;
    tuning.spawn_interval_ms = 0.0;
    tuning.base_count = 6.0;
    tuning.growth_per_wave = 0.0;
    tuning.player_count_multiplier = vec![1.0, 1.0, 1.0, 1.0];
    tuning.max_alive = 10;
    let mut match_ = ZombotsMatch::new(rooms(), Box::new(|| 0.0), Some(tuning));
    let intents = match_.tick(5.0, &[joined("p")], &|id| id != "b");
    assert_eq!(spawn_ids(&intents), ["a", "c", "a", "c", "a", "c"]);
}
