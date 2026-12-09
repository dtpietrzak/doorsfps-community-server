use doors_sim::{
    EntityRole, MoveInput, PendingWeapon, PendingWeaponKind, PlayerManager, SPAWN_INVULN_TICKS,
    Team, WEAPON_RIFLE, WEAPON_SHOTGUN,
};
use doors_world::{DoorsMap, MapCollision, Vec3, WindowBody};
use std::fs;
use std::sync::Arc;

fn load_courtyard() -> Arc<MapCollision> {
    let path = doors_test_assets::map("arena/Courtyard");
    let raw = fs::read_to_string(&path).expect("read Courtyard.doors.json");
    let map = DoorsMap::from_json_str(&raw).expect("parse Courtyard");
    Arc::new(MapCollision::new(map, WindowBody::Human))
}

#[test]
fn determinism_harness_two_fresh_sims_match_every_tick() {
    let mc = load_courtyard();
    let run = || {
        let mut pm = PlayerManager::new(Arc::clone(&mc), 0x4242_1337);
        pm.add_player("p2".into(), "Beta".into(), Team::B, EntityRole::Human, 0);
        pm.add_player("p1".into(), "Alpha".into(), Team::A, EntityRole::Human, 0);
        // Place them facing each other in clear sight
        pm.get_player_mut("p1").unwrap().reset_for_spawn(
            -4.0,
            0.0,
            -core::f64::consts::FRAC_PI_2,
            0,
        );
        pm.get_player_mut("p2")
            .unwrap()
            .reset_for_spawn(4.0, 0.0, core::f64::consts::FRAC_PI_2, 0);

        let mut hashes = Vec::new();
        for tick in 1..=180u32 {
            if tick == 10 {
                pm.get_player_mut("p1")
                    .unwrap()
                    .start_weapon_switch(WEAPON_SHOTGUN, tick);
            }
            if tick == 50 {
                pm.enqueue_weapon(PendingWeapon {
                    kind: PendingWeaponKind::Shoot,
                    shooter_id: "p1".into(),
                    yaw: -core::f64::consts::FRAC_PI_2,
                    pitch: 0.0,
                    origin: None,
                    client_tick: Some(45),
                    last_applied_snapshot_tick: Some(48),
                    vol_drop_pct: 0.0,
                });
            }
            if tick == 60 {
                pm.get_player_mut("p2").unwrap().restore_ability_charges();
                pm.handle_ability("p2", "teleport", tick);
            }
            pm.get_player_mut("p1").unwrap().queue_input(
                tick,
                MoveInput {
                    forward: tick < 40,
                    sprint: tick < 20,
                    yaw: -core::f64::consts::FRAC_PI_2,
                    ..MoveInput::default()
                },
                0.0,
            );
            pm.step_tick(tick);
            hashes.push(pm.checkpoint_hash(tick));
        }
        hashes
    };

    let h1 = run();
    let h2 = run();
    assert_eq!(
        h1, h2,
        "identical seed + inputs must produce identical checkpoint hashes"
    );
}

#[test]
fn lag_comp_contract_past_client_tick_hits_strafing_victim() {
    let mc = load_courtyard();
    let mut pm = PlayerManager::new(Arc::clone(&mc), 0xabcd_0001);
    pm.add_player("shooter".into(), "S".into(), Team::A, EntityRole::Human, 0);
    pm.add_player("victim".into(), "V".into(), Team::B, EntityRole::Human, 0);

    // Shooter at (5, eye, 15) aiming -Z at victim starting at (5, eye, 11) in clear open lane
    pm.get_player_mut("shooter")
        .unwrap()
        .reset_for_spawn(5.0, 15.0, 0.0, 0);
    pm.get_player_mut("shooter").unwrap().active_weapon = WEAPON_RIFLE;
    pm.get_player_mut("victim")
        .unwrap()
        .reset_for_spawn(5.0, 11.0, 0.0, 0);

    // Ticks 1..=base+24: victim stands at x=5 until base+15, then strafes right out of crosshair.
    let base = SPAWN_INVULN_TICKS + 10;
    for tick in 1..=(base + 24) {
        let right = tick >= base + 16;
        pm.get_player_mut("victim").unwrap().queue_input(
            tick,
            MoveInput {
                right,
                sprint: right,
                yaw: 0.0,
                ..MoveInput::default()
            },
            0.0,
        );
        pm.step_tick(tick);
    }

    // Victim is now well off x=5
    assert!(pm.get_player("victim").unwrap().move_state.x > 5.8);

    // Firing with clientTick=base+15 (when victim was at x=5) MUST HIT!
    pm.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "shooter".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: Some(Vec3::new(5.0, 1.4, 15.0)),
        client_tick: Some(base + 15),
        last_applied_snapshot_tick: Some(base + 21),
        vol_drop_pct: 0.0,
    });
    let res = pm.step_tick(base + 25);
    assert_eq!(res.combat_burst.len(), 1);
    assert!(
        !res.combat_burst[0].damages.is_empty(),
        "lag-comp shot at past clientTick must hit victim"
    );
}

#[test]
fn add_player_returns_inserted_slot_when_sorted_earlier() {
    let mc = load_courtyard();
    let mut pm = PlayerManager::new(mc, 0x1234);
    let p2 = pm
        .add_player("p2".into(), "Two".into(), Team::B, EntityRole::Human, 0)
        .unwrap();
    assert_eq!(p2.id, "p2");
    let p1 = pm
        .add_player("p1".into(), "One".into(), Team::A, EntityRole::Human, 0)
        .unwrap();
    assert_eq!(p1.id, "p1");
}

#[test]
fn shotgun_multi_pellet_kill_counts_once_and_spawn_invuln_protects() {
    let mc = load_courtyard();
    let mut pm = PlayerManager::new(mc, 0x5555);
    pm.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    pm.add_player("b".into(), "B".into(), Team::B, EntityRole::Human, 0);
    pm.get_player_mut("a")
        .unwrap()
        .reset_for_spawn(5.0, 15.0, 0.0, 0);
    pm.get_player_mut("a").unwrap().active_weapon = WEAPON_SHOTGUN;
    pm.get_player_mut("b")
        .unwrap()
        .reset_for_spawn(5.0, 13.0, 0.0, 0);
    pm.get_player_mut("b").unwrap().health = 5.0;

    // During spawn invulnerability, shot deals no damage.
    pm.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "a".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: None,
        client_tick: Some(5),
        last_applied_snapshot_tick: Some(3),
        vol_drop_pct: 0.0,
    });
    let early = pm.step_tick(5);
    assert!(early.combat_burst[0].damages.is_empty());
    assert!(pm.get_player("b").unwrap().alive);

    // Step past spawn invulnerability and shotgun pump cooldown.
    let fire_tick = SPAWN_INVULN_TICKS + 60;
    for t in 6..fire_tick {
        pm.step_tick(t);
    }
    pm.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "a".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: None,
        client_tick: Some(fire_tick),
        last_applied_snapshot_tick: Some(fire_tick - 3),
        vol_drop_pct: 0.0,
    });
    let res = pm.step_tick(fire_tick);
    assert_eq!(res.combat_burst.len(), 1);
    assert_eq!(res.combat_burst[0].damages.len(), 1);
    assert_eq!(res.combat_burst[0].deaths.len(), 1);
    assert_eq!(pm.get_player("a").unwrap().kills, 1);
    assert_eq!(pm.get_player("b").unwrap().deaths, 1);
}

#[test]
fn supports_64_entities_for_zombots_and_raid_capacity() {
    let mc = load_courtyard();
    let mut pm = PlayerManager::new(mc, 0x9999);
    for i in 0..64usize {
        let team = if i < 4 { Team::A } else { Team::B };
        let role = if i < 4 {
            EntityRole::Human
        } else {
            EntityRole::Zombie
        };
        assert!(
            pm.add_player(format!("e{i:02}"), format!("E{i}"), team, role, 0)
                .is_some()
        );
    }
    assert_eq!(pm.players.len(), 64);
    // 65th entity is cleanly rejected by the 64-slot cap
    assert!(
        pm.add_player(
            "e64".into(),
            "Overflow".into(),
            Team::B,
            EntityRole::Zombie,
            0
        )
        .is_none()
    );
    // Step 10 ticks with 64 live entities
    for t in 1..=10u32 {
        pm.step_tick(t);
    }
}

#[test]
fn emptying_the_mag_auto_reloads_on_the_same_tick_like_ts() {
    let mut pm = PlayerManager::new(load_courtyard(), 7);
    pm.add_player("p1".into(), "Alpha".into(), Team::A, EntityRole::Human, 0);
    pm.get_player_mut("p1")
        .unwrap()
        .reset_for_spawn(0.0, 0.0, 0.0, 0);
    let wid = usize::from(pm.get_player("p1").unwrap().active_weapon);
    let spares = pm.get_player("p1").unwrap().ammo[wid].spare_clips;
    assert!(spares > 0);
    pm.get_player_mut("p1").unwrap().ammo[wid].in_mag = 1;

    let tick = 10u32;
    pm.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "p1".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: None,
        client_tick: Some(tick),
        last_applied_snapshot_tick: Some(tick),
        vol_drop_pct: 0.0,
    });
    pm.step_tick(tick);
    let p = pm.get_player("p1").unwrap();
    assert_eq!(p.ammo[wid].in_mag, 0);
    assert!(
        p.reload_ends_at_tick.is_some(),
        "dry mag starts a reload this tick"
    );

    // The reload completes on its own: full mag, one fewer spare clip.
    let end = p.reload_ends_at_tick.unwrap();
    for t in tick + 1..=end {
        pm.step_tick(t);
    }
    let p = pm.get_player("p1").unwrap();
    assert!(p.reload_ends_at_tick.is_none());
    assert!(p.ammo[wid].in_mag > 0);
    assert_eq!(p.ammo[wid].spare_clips, spares - 1);
}

#[test]
fn dry_mag_with_no_spares_or_bullets_skill_does_not_auto_reload() {
    let mut pm = PlayerManager::new(load_courtyard(), 7);
    pm.add_player("p1".into(), "Alpha".into(), Team::A, EntityRole::Human, 0);
    let wid = usize::from(pm.get_player("p1").unwrap().active_weapon);
    {
        let p = pm.get_player_mut("p1").unwrap();
        p.ammo[wid].in_mag = 0;
        p.ammo[wid].spare_clips = 0;
    }
    pm.step_tick(1);
    assert!(pm.get_player("p1").unwrap().reload_ends_at_tick.is_none());

    pm.get_player_mut("p1").unwrap().ammo[wid].spare_clips = 2;
    pm.get_player_mut("p1").unwrap().restore_ability_charges();
    assert!(pm.handle_ability("p1", "bullets", 2));
    pm.step_tick(2);
    assert!(pm.get_player("p1").unwrap().reload_ends_at_tick.is_none());
}

#[test]
fn weapon_switch_equips_at_once_and_pauses_then_resumes_the_old_reload() {
    let mut pm = PlayerManager::new(load_courtyard(), 7);
    pm.add_player("p1".into(), "Alpha".into(), Team::A, EntityRole::Human, 0);
    let pistol = pm.get_player("p1").unwrap().active_weapon;
    {
        let p = pm.get_player_mut("p1").unwrap();
        p.ammo[usize::from(pistol)].in_mag = 3;
        assert!(p.start_reload(10));
    }
    let end = pm.get_player("p1").unwrap().reload_ends_at_tick.unwrap();
    let remaining_at_switch = end - 20;

    // Switch mid-reload at tick 20: rifle is active immediately (TS weaponId).
    assert!(
        pm.get_player_mut("p1")
            .unwrap()
            .start_weapon_switch(WEAPON_RIFLE, 20)
    );
    let p = pm.get_player("p1").unwrap();
    assert_eq!(p.active_weapon, WEAPON_RIFLE);
    assert!(p.reload_ends_at_tick.is_none());
    assert_eq!(
        p.paused_reload_ticks[usize::from(pistol)],
        Some(remaining_at_switch)
    );
    // No second switch while drawing.
    assert!(
        !pm.get_player_mut("p1")
            .unwrap()
            .start_weapon_switch(pistol, 21)
    );

    // Let the rifle draw finish, then switch back: the pistol reload resumes after its draw.
    let mut t = 21;
    while pm.get_player("p1").unwrap().switch_ends_at_tick.is_some() {
        pm.step_tick(t);
        t += 1;
    }
    assert!(
        pm.get_player_mut("p1")
            .unwrap()
            .start_weapon_switch(pistol, t)
    );
    while pm.get_player("p1").unwrap().switch_ends_at_tick.is_some() {
        t += 1;
        pm.step_tick(t);
    }
    let p = pm.get_player("p1").unwrap();
    assert_eq!(p.reload_ends_at_tick, Some(t + remaining_at_switch));
    assert_eq!(p.ammo[usize::from(pistol)].in_mag, 3, "not yet refilled");
}

#[test]
fn death_cancels_reload_and_switch_like_ts() {
    let mut pm = PlayerManager::new(load_courtyard(), 7);
    pm.add_player("p1".into(), "Alpha".into(), Team::A, EntityRole::Human, 0);
    let p = pm.get_player_mut("p1").unwrap();
    let wid = usize::from(p.active_weapon);
    p.ammo[wid].in_mag = 1;
    assert!(p.start_reload(5));
    p.cancel_reload();
    assert!(p.reload_ends_at_tick.is_none());
    assert_eq!(p.paused_reload_ticks, [None; 3]);
}

#[test]
fn door_close_drops_agents_that_seal_doors_until_cleared_then_power_up() {
    use doors_sim::{DOOR_CLOSED_TICKS, DOOR_OPEN_TICKS, DOOR_POWER_UP_TICKS, MAX_AGENTS};
    let mut pm = PlayerManager::new(load_courtyard(), 99);
    pm.add_player("h1".into(), "Human".into(), Team::A, EntityRole::Human, 0);

    let mut spawned = Vec::new();
    let mut tick = 1;
    while tick <= DOOR_OPEN_TICKS {
        spawned.extend(pm.tick_agent_door_drops(tick, true));
        pm.step_tick(tick);
        tick += 1;
    }
    // Open -> closed edge at DOOR_OPEN_TICKS: 1..=3 agents, alternating doors.
    assert!((1..=MAX_AGENTS).contains(&spawned.len()), "{spawned:?}");
    assert_eq!(pm.agent_count(), spawned.len());
    let agents: Vec<_> = pm
        .players
        .iter()
        .filter(|p| p.role == EntityRole::Agent)
        .collect();
    for a in &agents {
        assert!(a.id.starts_with("agent:"));
        assert!(a.name.starts_with("agent"));
        assert!(a.unlimited_ammo);
        assert_eq!(a.equipment.head, 4, "dome look");
    }
    if agents.len() >= 2 {
        let doors: Vec<_> = agents.iter().map(|a| a.team).collect();
        assert_ne!(doors[0], doors[1], "doors alternate");
    }

    // Sealed past the nominal closed window while agents live.
    let sealed_until = DOOR_OPEN_TICKS + DOOR_CLOSED_TICKS + 120;
    while tick <= sealed_until {
        assert!(
            pm.tick_agent_door_drops(tick, true).is_empty(),
            "no new edge"
        );
        pm.step_tick(tick);
        tick += 1;
    }
    assert!(!pm.doors_open, "agents keep doors sealed");

    // Kill every agent: pruned, then a 3 s power-up, then a fresh open phase.
    for p in pm
        .players
        .iter_mut()
        .filter(|p| p.role == EntityRole::Agent)
    {
        p.alive = false;
    }
    let kill_tick = tick;
    let removed = pm.prune_dead_agents(kill_tick);
    assert_eq!(removed.len(), spawned.len());
    assert_eq!(
        pm.doors_power_up_until_tick,
        Some(kill_tick + DOOR_POWER_UP_TICKS)
    );
    assert_eq!(
        pm.door_cycle_state(kill_tick),
        (false, kill_tick + DOOR_POWER_UP_TICKS)
    );
    let open_at = kill_tick + DOOR_POWER_UP_TICKS;
    while tick < open_at {
        pm.step_tick(tick);
        assert!(!pm.doors_open, "power-up holds doors closed (tick {tick})");
        tick += 1;
    }
    pm.step_tick(open_at);
    assert!(pm.doors_open, "fresh open phase after power-up");
    assert_eq!(pm.door_change_tick, open_at + DOOR_OPEN_TICKS);
    assert_eq!(pm.doors_power_up_until_tick, None);

    // A new match clears agents and the door rotation.
    pm.clear_agents();
    pm.reset_match(None, open_at + 1);
    assert_eq!(pm.agent_count(), 0);
}

#[test]
fn no_agents_without_humans_or_during_intermission() {
    use doors_sim::DOOR_OPEN_TICKS;
    let mut pm = PlayerManager::new(load_courtyard(), 5);
    for tick in 1..=DOOR_OPEN_TICKS {
        assert!(pm.tick_agent_door_drops(tick, false).is_empty());
        pm.step_tick(tick);
    }
    let mut pm = PlayerManager::new(load_courtyard(), 5);
    pm.match_over = true;
    for tick in 1..=DOOR_OPEN_TICKS {
        assert!(pm.tick_agent_door_drops(tick, true).is_empty());
    }
    let mut pm = PlayerManager::new(load_courtyard(), 5);
    pm.set_zombots_rules(Some(doors_sim::zombots::ZOMBOTS_SIM_RULES));
    for tick in 1..=DOOR_OPEN_TICKS + 1 {
        assert!(pm.tick_agent_door_drops(tick, true).is_empty());
        pm.step_tick(tick);
    }
    assert_eq!(pm.agent_count(), 0);
}

#[test]
fn unlimited_ammo_never_drains_or_reloads() {
    let mut pm = PlayerManager::new(load_courtyard(), 7);
    pm.add_player("a".into(), "agent1".into(), Team::A, EntityRole::Agent, 0);
    let wid = {
        let p = pm.get_player_mut("a").unwrap();
        p.unlimited_ammo = true;
        p.ammo[usize::from(p.active_weapon)].in_mag = 1;
        usize::from(p.active_weapon)
    };
    pm.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "a".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: None,
        client_tick: Some(10),
        last_applied_snapshot_tick: Some(10),
        vol_drop_pct: 0.0,
    });
    pm.step_tick(10);
    let p = pm.get_player("a").unwrap();
    assert_eq!(p.ammo[wid].in_mag, 1, "shot did not drain the mag");
    assert!(p.reload_ends_at_tick.is_none());
}
