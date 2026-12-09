//! Counterparts of the TypeScript ability tests that pin tier numbers.
//! The abilities regression script lives in `regression_fixtures.rs`.

use doors_sim::{
    ABILITY_BAR_REGEN_S, ABILITY_DOOR_REGEN_S, ABILITY_GLOBAL_LOCK_S, EntityRole,
    GLITCH_DOOR_FORCE_VISIBLE_U, GlitchSnap, MoveInput, NoCollision, PendingWeapon,
    PendingWeaponKind, Player, PlayerManager, SPAWN_INVULN_TICKS, SkillId, Team, WEAPON_PISTOL,
    WEAPON_SHOTGUN, ability_bar_regen_ticks, ability_door_regen_ticks, instant_skill_lock_ticks,
    ms_to_ticks, ms_to_ticks_ceil, owned_skills_for_level, skill_value_for_owned,
    timed_skill_duration_ticks,
};
use doors_world::{DoorsMap, MapCollision, Vec3, WindowBody};
use std::sync::Arc;

fn player(id: &str) -> Player {
    Player::new(id.into(), id.into(), Team::A, EntityRole::Human, 0)
}

fn ready(id: &str) -> Player {
    let mut body = player(id);
    body.restore_ability_charges();
    body
}

fn press(body: &mut Player, skill: SkillId, tick: u32) -> bool {
    body.try_activate_ability(skill, tick, &NoCollision, &[])
}

fn spent(body: &Player, skill: SkillId) -> bool {
    body.ability_spent.iter().any(|id| id == skill.as_str())
}

fn arena(span: f64) -> Arc<MapCollision> {
    let neg = -span;
    let json = format!(
        r#"{{
            "version": 1,
            "name": "ability-arena",
            "bounds": {{"minX": {neg}, "maxX": {span}, "minZ": {neg}, "maxZ": {span}}},
            "gridSize": 1,
            "walls": [],
            "teamA": {{"corners": [0, 1], "edge": "south", "doorHalfWidth": 2.5, "spawnRadius": 3}},
            "teamB": {{"corners": [2, 3], "edge": "north", "doorHalfWidth": 2.5, "spawnRadius": 3}}
        }}"#
    );
    let map = DoorsMap::from_json_str(&json).expect("arena");
    Arc::new(MapCollision::new(map, WindowBody::Human))
}

fn manager() -> PlayerManager {
    PlayerManager::new(arena(20.0), 0x1806)
}

fn place(sim: &mut PlayerManager, id: &str, at: (f64, f64, f64), tick: u32) {
    let row = sim.get_player_mut(id).unwrap();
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

#[test]
fn catalog_constants_and_level_four_ownership() {
    assert_eq!(ABILITY_GLOBAL_LOCK_S, 2.5);
    assert_eq!(GLITCH_DOOR_FORCE_VISIBLE_U, 5.0);
    assert_eq!(ABILITY_BAR_REGEN_S, 1.0);
    assert_eq!(ABILITY_DOOR_REGEN_S, 1.0);
    assert_eq!(ability_bar_regen_ticks(), 60);
    assert_eq!(ability_door_regen_ticks(), 60);
    assert_eq!(
        owned_skills_for_level(4),
        vec![
            "quick".to_owned(),
            "selfHeal".to_owned(),
            "bullets".to_owned()
        ]
    );
}

#[test]
fn default_loadout_packs_the_first_four_owned_skills() {
    let mut body = player("h");
    body.set_owned_abilities(Some(&[
        "quick".into(),
        "glitch".into(),
        "bullets".into(),
        "selfHeal".into(),
        "leech".into(),
    ]));
    assert_eq!(
        body.skill_loadout,
        Some(vec![
            Some("quick".into()),
            Some("glitch".into()),
            Some("selfHeal".into()),
            Some("leech".into()),
        ])
    );
}

#[test]
fn junk_loadout_does_not_clear_an_active_window() {
    let mut body = ready("h");
    assert!(press(&mut body, SkillId::Quick, 5));
    let ends = body.ability_ends_at_tick[SkillId::Quick.index()];
    body.set_skill_loadout(Some(&[
        Some("nope".into()),
        Some(String::new()),
        Some("nope".into()),
        None,
    ]));
    assert_eq!(body.ability_ends_at_tick[SkillId::Quick.index()], ends);
    assert!(
        body.skill_loadout
            .unwrap()
            .iter()
            .all(|slot| slot.is_none())
    );
}

#[test]
fn glitch_duration_reveal_and_shot_block() {
    assert_eq!(timed_skill_duration_ticks(SkillId::Glitch, None), 240);
    let map = arena(20.0);
    let mut body = ready("h");
    assert!(press(&mut body, SkillId::Glitch, 0));
    assert!(body.has_active_skill(SkillId::Glitch, 239));
    assert!(!body.has_active_skill(SkillId::Glitch, 240));
    assert!(!body.can_shoot(0));

    body.move_state.x = 0.0;
    for (z, expect) in [
        (0.0, GlitchSnap::Hidden),
        (16.0, GlitchSnap::Revealed),
        (15.0, GlitchSnap::Revealed),
        (14.9, GlitchSnap::Hidden),
        (20.0, GlitchSnap::Revealed),
    ] {
        body.move_state.z = z;
        assert_eq!(
            body.glitch_snap_state(0, Some(&map.map)),
            Some(expect),
            "z={z}"
        );
    }
    body.move_state.z = 15.0;
    assert!(!body.can_shoot(0), "revealed glitch still cannot shoot");

    let mut agent = Player::new("a".into(), "a".into(), Team::A, EntityRole::Agent, 0);
    agent.restore_ability_charges();
    assert!(agent.try_activate_ability(SkillId::Glitch, 0, &NoCollision, &[]));
    agent.move_state.x = 0.0;
    agent.move_state.z = 20.0;
    assert_eq!(
        agent.glitch_snap_state(0, Some(&map.map)),
        Some(GlitchSnap::Hidden)
    );

    let mut dead = ready("d");
    dead.alive = false;
    assert!(!press(&mut dead, SkillId::Glitch, 0));
    assert!(!spent(&dead, SkillId::Glitch));
}

#[test]
fn rewind_restores_position_not_yaw_and_spends() {
    assert_eq!(skill_value_for_owned(SkillId::Rewind, None), 3.0);
    assert_eq!(timed_skill_duration_ticks(SkillId::Rewind, None), 0);
    assert_eq!(
        skill_value_for_owned(SkillId::Rewind, Some(&["rewind".into()])),
        1.5
    );
    assert_eq!(
        skill_value_for_owned(SkillId::Rewind, Some(&["rewind".into(), "rewind2".into()])),
        2.25
    );
    assert_eq!(
        skill_value_for_owned(
            SkillId::Rewind,
            Some(&["rewind".into(), "rewind2".into(), "rewind3".into()])
        ),
        3.0
    );

    let mut body = ready("h");
    body.move_state.x = 5.0;
    body.yaw = 1.25;
    body.record_pose(0);
    body.move_state.x = 0.0;
    body.move_state.velocity_y = 4.0;
    body.yaw = 0.4;
    assert!(press(&mut body, SkillId::Rewind, 180));
    assert!((body.move_state.x - 5.0).abs() < 1e-9);
    assert!((body.yaw - 0.4).abs() < 1e-9);
    assert_eq!(body.move_state.velocity_y, 0.0);
    assert!(spent(&body, SkillId::Rewind));
    assert_eq!(
        body.ability_global_lock_ends_at_tick,
        Some(180 + instant_skill_lock_ticks())
    );
    assert_eq!(instant_skill_lock_ticks(), 60);
}

#[test]
fn rapid_fire_tiers_spare_clip_and_halved_timers() {
    assert_eq!(
        timed_skill_duration_ticks(SkillId::RapidFire, Some(&["rapidFire".into()])),
        180
    );
    assert_eq!(
        timed_skill_duration_ticks(
            SkillId::RapidFire,
            Some(&["rapidFire".into(), "rapidFire2".into()])
        ),
        300
    );
    assert_eq!(timed_skill_duration_ticks(SkillId::RapidFire, None), 420);

    let mut pistol = ready("p");
    let before = pistol.ammo[usize::from(WEAPON_PISTOL)].spare_clips;
    assert!(press(&mut pistol, SkillId::RapidFire, 0));
    assert_eq!(
        pistol.ammo[usize::from(WEAPON_PISTOL)].spare_clips,
        before + 1
    );
    pistol.last_shot_tick = Some(0);
    assert!(!pistol.can_shoot(2));
    assert!(pistol.can_shoot(3));
    assert_eq!(ms_to_ticks_ceil(37.5), 3);

    // A full magazine refuses reload. TS `markShot` spends one round first.
    let mut kept = ready("k");
    kept.ammo[usize::from(WEAPON_PISTOL)].in_mag -= 1;
    assert!(kept.start_reload(10));
    let full_end = kept.reload_ends_at_tick;
    assert_eq!(full_end, Some(10 + ms_to_ticks(1200)));
    assert!(press(&mut kept, SkillId::RapidFire, 10));
    assert_eq!(kept.reload_ends_at_tick, full_end);

    let mut halved = ready("h");
    halved.ammo[usize::from(WEAPON_PISTOL)].in_mag -= 1;
    assert!(press(&mut halved, SkillId::RapidFire, 10));
    assert!(halved.start_reload(10));
    assert_eq!(
        halved.reload_ends_at_tick,
        Some(10 + ms_to_ticks_ceil(600.0))
    );

    let mut shotgun = ready("s");
    assert!(shotgun.start_weapon_switch(WEAPON_SHOTGUN, 0));
    let shells = shotgun.ammo[usize::from(WEAPON_SHOTGUN)].spare_clips;
    assert!(press(&mut shotgun, SkillId::RapidFire, 1));
    assert_eq!(
        shotgun.ammo[usize::from(WEAPON_SHOTGUN)].spare_clips,
        shells + 5
    );

    let mut guest = player("g");
    guest.set_owned_abilities(Some(&[]));
    guest.restore_ability_charges();
    assert!(!press(&mut guest, SkillId::RapidFire, 0));
    let mut dead = ready("d");
    dead.alive = false;
    assert!(!press(&mut dead, SkillId::RapidFire, 0));

    let mut ending = ready("e");
    assert!(press(&mut ending, SkillId::RapidFire, 0));
    assert!(!press(&mut ending, SkillId::Quick, 1));
    let dur = 420u32;
    ending.tick_ability_charges(dur);
    assert!(spent(&ending, SkillId::RapidFire));
    assert!(!ending.has_active_skill(SkillId::RapidFire, dur));
    assert_eq!(
        ending.ability_bar_regen_ends_at_tick,
        Some(dur + ability_bar_regen_ticks())
    );
}

#[test]
fn one_shot_durations_are_two_three_and_four_seconds() {
    assert_eq!(
        timed_skill_duration_ticks(SkillId::OneShot, Some(&["oneShot".into()])),
        120
    );
    assert_eq!(
        timed_skill_duration_ticks(
            SkillId::OneShot,
            Some(&["oneShot".into(), "oneShot2".into()])
        ),
        180
    );
    assert_eq!(
        timed_skill_duration_ticks(
            SkillId::OneShot,
            Some(&["oneShot".into(), "oneShot2".into(), "oneShot3".into()])
        ),
        240
    );
    assert_eq!(timed_skill_duration_ticks(SkillId::OneShot, None), 240);
}

#[test]
fn one_shot_is_lethal_and_respects_protection() {
    let tick = SPAWN_INVULN_TICKS + 1;
    let mut sim = manager();
    sim.add_player("s".into(), "S".into(), Team::A, EntityRole::Human, 0);
    sim.add_player("v".into(), "V".into(), Team::B, EntityRole::Human, 0);
    sim.get_player_mut("s").unwrap().restore_ability_charges();
    assert!(sim.handle_ability("s", "oneShot", tick));
    place(&mut sim, "s", (0.0, 1.7, 2.0), tick);
    place(&mut sim, "v", (0.0, 1.7, 0.0), tick);
    sim.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "s".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: Some(Vec3::new(0.0, 1.7, 2.0)),
        client_tick: Some(tick),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    sim.step_tick(tick);
    let victim = sim.get_player("v").unwrap();
    assert_eq!(victim.health, 0.0);
    assert!(!victim.alive);
    assert_eq!(victim.deaths, 1);
    assert_eq!(sim.get_player("s").unwrap().kills, 1);

    // Melee also promotes a connecting hit to lethal.
    let mut melee = manager();
    melee.add_player("s".into(), "S".into(), Team::A, EntityRole::Human, 0);
    melee.add_player("v".into(), "V".into(), Team::B, EntityRole::Human, 0);
    melee.get_player_mut("s").unwrap().restore_ability_charges();
    assert!(melee.handle_ability("s", "oneShot", tick));
    place(&mut melee, "s", (0.0, 1.7, 1.5), tick);
    place(&mut melee, "v", (0.0, 1.7, 0.0), tick);
    melee.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Melee,
        shooter_id: "s".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: Some(Vec3::new(0.0, 1.7, 1.5)),
        client_tick: Some(tick),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    melee.step_tick(tick);
    assert_eq!(melee.get_player("v").unwrap().health, 0.0);

    // Spawn protection: the swing connects for the animation and deals nothing.
    let early = 1u32;
    let mut shielded = manager();
    shielded.add_player("s".into(), "S".into(), Team::A, EntityRole::Human, 0);
    shielded.add_player("v".into(), "V".into(), Team::B, EntityRole::Human, 0);
    shielded
        .get_player_mut("s")
        .unwrap()
        .restore_ability_charges();
    assert!(shielded.handle_ability("s", "oneShot", early));
    place(&mut shielded, "s", (0.0, 1.7, 2.0), early);
    place(&mut shielded, "v", (0.0, 1.7, 0.0), early);
    shielded.get_player_mut("v").unwrap().spawned_at_tick = early;
    shielded.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "s".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: Some(Vec3::new(0.0, 1.7, 2.0)),
        client_tick: Some(early),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    shielded.step_tick(early);
    assert_eq!(shielded.get_player("v").unwrap().health, 100.0);

    let mut field = manager();
    field.add_player("s".into(), "S".into(), Team::A, EntityRole::Human, 0);
    field.add_player("v".into(), "V".into(), Team::B, EntityRole::Human, 0);
    field.get_player_mut("s").unwrap().restore_ability_charges();
    field.get_player_mut("v").unwrap().restore_ability_charges();
    assert!(field.handle_ability("s", "oneShot", tick));
    assert!(field.handle_ability("v", "forceField", tick));
    place(&mut field, "s", (0.0, 1.7, 2.0), tick);
    place(&mut field, "v", (0.0, 1.7, 0.0), tick);
    field.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "s".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: Some(Vec3::new(0.0, 1.7, 2.0)),
        client_tick: Some(tick),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    field.step_tick(tick);
    assert_eq!(field.get_player("v").unwrap().health, 100.0);

    let mut ally = manager();
    ally.add_player("s".into(), "S".into(), Team::A, EntityRole::Human, 0);
    ally.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    ally.get_player_mut("s").unwrap().restore_ability_charges();
    assert!(ally.handle_ability("s", "oneShot", tick));
    place(&mut ally, "s", (0.0, 1.7, 2.0), tick);
    place(&mut ally, "a", (0.0, 1.7, 0.0), tick);
    ally.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "s".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: Some(Vec3::new(0.0, 1.7, 2.0)),
        client_tick: Some(tick),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    ally.step_tick(tick);
    assert_eq!(ally.get_player("a").unwrap().health, 100.0);
    assert!(ally.get_player("a").unwrap().alive);

    // After the window, a pistol head shot is ordinary damage.
    let start = tick;
    let after = start + timed_skill_duration_ticks(SkillId::OneShot, None);
    let mut expired = manager();
    expired.add_player("s".into(), "S".into(), Team::A, EntityRole::Human, 0);
    expired.add_player("v".into(), "V".into(), Team::B, EntityRole::Human, 0);
    expired
        .get_player_mut("s")
        .unwrap()
        .restore_ability_charges();
    assert!(expired.handle_ability("s", "oneShot", start));
    expired
        .get_player_mut("s")
        .unwrap()
        .tick_ability_charges(after);
    assert!(
        !expired
            .get_player("s")
            .unwrap()
            .has_active_skill(SkillId::OneShot, after)
    );
    place(&mut expired, "s", (0.0, 1.7, 2.0), after);
    place(&mut expired, "v", (0.0, 1.7, 0.0), after);
    expired.get_player_mut("s").unwrap().yaw = 0.0;
    expired.get_player_mut("s").unwrap().pitch = -0.2;
    expired.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "s".into(),
        yaw: 0.0,
        pitch: -0.2,
        origin: Some(Vec3::new(0.0, 1.7, 2.0)),
        client_tick: Some(after),
        last_applied_snapshot_tick: None,
        vol_drop_pct: 0.0,
    });
    expired.step_tick(after);
    let health = expired.get_player("v").unwrap().health;
    assert!(health > 0.0 && health < 100.0, "health {health}");
    assert!(expired.get_player("v").unwrap().alive);
}

#[test]
fn self_heal_amounts_flash_and_door_restore() {
    let mut full = ready("f");
    full.health = 100.0;
    assert!(!press(&mut full, SkillId::SelfHeal, 0));
    assert!(!spent(&full, SkillId::SelfHeal));

    let mut open = ready("o");
    open.health = 50.0;
    assert!(press(&mut open, SkillId::SelfHeal, 0));
    assert_eq!(open.health, 75.0);
    assert!(spent(&open, SkillId::SelfHeal));
    open.tick_ability_charges(6);
    assert!(spent(&open, SkillId::SelfHeal));
    assert!(!open.has_active_skill(SkillId::SelfHeal, 6));
    assert_eq!(
        open.ability_bar_regen_ends_at_tick,
        Some(instant_skill_lock_ticks() + ability_bar_regen_ticks())
    );

    let mut tier1 = player("t1");
    tier1.set_owned_abilities(Some(&["selfHeal".into()]));
    tier1.restore_ability_charges();
    tier1.health = 60.0;
    assert!(press(&mut tier1, SkillId::SelfHeal, 0));
    assert_eq!(tier1.health, 75.0);

    let mut tier2 = player("t2");
    tier2.set_owned_abilities(Some(&["selfHeal".into(), "selfHeal2".into()]));
    tier2.restore_ability_charges();
    tier2.health = 50.0;
    assert!(press(&mut tier2, SkillId::SelfHeal, 0));
    assert_eq!(tier2.health, 75.0);

    let mut clamped = ready("c");
    clamped.health = 90.0;
    assert!(press(&mut clamped, SkillId::SelfHeal, 0));
    assert_eq!(clamped.health, 100.0);

    let mut dead = ready("d");
    dead.alive = false;
    dead.health = 40.0;
    assert!(!press(&mut dead, SkillId::SelfHeal, 0));
    let mut guest = player("g");
    guest.set_owned_abilities(Some(&[]));
    guest.restore_ability_charges();
    guest.health = 40.0;
    assert!(!press(&mut guest, SkillId::SelfHeal, 0));

    let mut door = ready("door");
    door.health = 50.0;
    assert!(press(&mut door, SkillId::SelfHeal, 0));
    door.tick_ability_charges(20);
    door.begin_ability_door_regen(20);
    door.tick_ability_charges(20 + ability_door_regen_ticks());
    assert!(door.ability_spent.is_empty());
    assert!(door.ability_door_regen_ends_at_tick.is_none());
}

#[test]
fn team_heal_is_a_roster_walk() {
    let mut direct = ready("c");
    direct.health = 40.0;
    assert!(!press(&mut direct, SkillId::TeamHeal, 0));
    assert!(!spent(&direct, SkillId::TeamHeal));

    let tick = 10u32;
    let mut sim = manager();
    sim.add_player("c".into(), "C".into(), Team::A, EntityRole::Human, 0);
    sim.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    sim.add_player("e".into(), "E".into(), Team::B, EntityRole::Human, 0);
    sim.get_player_mut("c").unwrap().restore_ability_charges();
    sim.get_player_mut("c").unwrap().health = 50.0;
    sim.get_player_mut("a").unwrap().health = 70.0;
    sim.get_player_mut("e").unwrap().health = 60.0;
    assert!(sim.handle_ability("c", "teamHeal", tick));
    assert_eq!(sim.get_player("a").unwrap().health, 95.0);
    assert_eq!(sim.get_player("c").unwrap().health, 50.0);
    assert_eq!(sim.get_player("e").unwrap().health, 60.0);

    let mut tier1 = manager();
    tier1.add_player("c".into(), "C".into(), Team::A, EntityRole::Human, 0);
    tier1.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    tier1
        .get_player_mut("c")
        .unwrap()
        .set_owned_abilities(Some(&["selfHeal".into(), "teamHeal".into()]));
    tier1.get_player_mut("c").unwrap().restore_ability_charges();
    tier1.get_player_mut("a").unwrap().health = 60.0;
    assert!(tier1.handle_ability("c", "teamHeal", tick));
    assert_eq!(tier1.get_player("a").unwrap().health, 75.0);

    let mut tier2 = manager();
    tier2.add_player("c".into(), "C".into(), Team::A, EntityRole::Human, 0);
    tier2.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    tier2
        .get_player_mut("c")
        .unwrap()
        .set_owned_abilities(Some(&[
            "selfHeal".into(),
            "selfHeal2".into(),
            "teamHeal".into(),
            "teamHeal2".into(),
        ]));
    tier2.get_player_mut("c").unwrap().restore_ability_charges();
    tier2.get_player_mut("a").unwrap().health = 50.0;
    assert!(tier2.handle_ability("c", "teamHeal", tick));
    assert_eq!(tier2.get_player("a").unwrap().health, 75.0);

    let mut alone = manager();
    alone.add_player("c".into(), "C".into(), Team::A, EntityRole::Human, 0);
    alone.get_player_mut("c").unwrap().restore_ability_charges();
    alone.get_player_mut("c").unwrap().health = 40.0;
    assert!(!alone.handle_ability("c", "teamHeal", tick));
    assert!(!spent(alone.get_player("c").unwrap(), SkillId::TeamHeal));

    let mut full = manager();
    full.add_player("c".into(), "C".into(), Team::A, EntityRole::Human, 0);
    full.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    full.get_player_mut("c").unwrap().restore_ability_charges();
    assert!(!full.handle_ability("c", "teamHeal", tick));

    let mut only_caster = manager();
    only_caster.add_player("c".into(), "C".into(), Team::A, EntityRole::Human, 0);
    only_caster.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    only_caster
        .get_player_mut("c")
        .unwrap()
        .restore_ability_charges();
    only_caster.get_player_mut("c").unwrap().health = 40.0;
    assert!(!only_caster.handle_ability("c", "teamHeal", tick));
    assert_eq!(only_caster.get_player("c").unwrap().health, 40.0);

    let mut dead = manager();
    dead.add_player("c".into(), "C".into(), Team::A, EntityRole::Human, 0);
    dead.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    dead.get_player_mut("c").unwrap().restore_ability_charges();
    dead.get_player_mut("c").unwrap().alive = false;
    dead.get_player_mut("a").unwrap().health = 40.0;
    assert!(!dead.handle_ability("c", "teamHeal", tick));

    let mut guest = manager();
    guest.add_player("c".into(), "C".into(), Team::A, EntityRole::Human, 0);
    guest.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    guest
        .get_player_mut("c")
        .unwrap()
        .set_owned_abilities(Some(&[]));
    guest.get_player_mut("c").unwrap().restore_ability_charges();
    guest.get_player_mut("a").unwrap().health = 40.0;
    assert!(!guest.handle_ability("c", "teamHeal", tick));

    let mut skips = manager();
    skips.add_player("c".into(), "C".into(), Team::A, EntityRole::Human, 0);
    skips.add_player("dead".into(), "D".into(), Team::A, EntityRole::Human, 0);
    skips.add_player("bot".into(), "B".into(), Team::A, EntityRole::Agent, 0);
    skips.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    skips.get_player_mut("c").unwrap().restore_ability_charges();
    skips.get_player_mut("c").unwrap().health = 100.0;
    skips.get_player_mut("dead").unwrap().alive = false;
    skips.get_player_mut("dead").unwrap().health = 10.0;
    skips.get_player_mut("bot").unwrap().health = 10.0;
    skips.get_player_mut("a").unwrap().health = 70.0;
    assert!(skips.handle_ability("c", "teamHeal", tick));
    assert_eq!(skips.get_player("a").unwrap().health, 95.0);
    assert_eq!(skips.get_player("dead").unwrap().health, 10.0);
    assert_eq!(skips.get_player("bot").unwrap().health, 10.0);
    assert_eq!(skips.get_player("c").unwrap().health, 100.0);
}

#[test]
fn leech_heals_a_wounded_shooter_by_the_owned_fraction() {
    for (owned, fraction) in [
        (vec!["leech".to_owned()], 0.10),
        (vec!["leech".to_owned(), "leech2".to_owned()], 0.15),
    ] {
        let tick = SPAWN_INVULN_TICKS + 1;
        let mut sim = manager();
        sim.add_player("s".into(), "S".into(), Team::A, EntityRole::Human, 0);
        sim.add_player("v".into(), "V".into(), Team::B, EntityRole::Human, 0);
        // Leech needs the heal chain in the catalog walk, but ownership is the
        // product list. Equip it explicitly so the default four-slot pack is not
        // the thing under test.
        {
            let shooter = sim.get_player_mut("s").unwrap();
            shooter.set_owned_abilities(Some(&owned));
            shooter.set_skill_loadout(Some(&[Some("leech".into()), None, None, None]));
            shooter.restore_ability_charges();
            shooter.health = 50.0;
        }
        place(&mut sim, "s", (0.0, 1.7, 1.5), tick);
        place(&mut sim, "v", (0.0, 1.7, 0.0), tick);
        sim.enqueue_weapon(PendingWeapon {
            kind: PendingWeaponKind::Melee,
            shooter_id: "s".into(),
            yaw: 0.0,
            pitch: 0.0,
            origin: Some(Vec3::new(0.0, 1.7, 1.5)),
            client_tick: Some(tick),
            last_applied_snapshot_tick: None,
            vol_drop_pct: 0.0,
        });
        let result = sim.step_tick(tick);
        let applied = result.combat_burst[0].damages[0].damage as f64;
        let gain = (applied * fraction).floor();
        assert!(gain > 0.0, "fraction {fraction} applied {applied}");
        assert_eq!(sim.get_player("s").unwrap().health, 50.0 + gain);
        assert!(result.combat_burst[0].leech);
    }
}

#[test]
fn quick_moves_faster_while_the_window_is_open() {
    let mut sim = manager();
    sim.add_player("h".into(), "H".into(), Team::A, EntityRole::Human, 0);
    sim.get_player_mut("h").unwrap().restore_ability_charges();
    // Team A spawns on the south wall. Yaw 0 faces -Z, so a sprint from
    // that spawn dies against the wall and hides the 1.25 scale.
    {
        let body = sim.get_player_mut("h").unwrap();
        body.move_state.x = 0.0;
        body.move_state.z = 0.0;
    }
    assert!(sim.handle_ability("h", "quick", 1));
    let mut plain = manager();
    plain.add_player("h".into(), "H".into(), Team::A, EntityRole::Human, 0);
    {
        let body = plain.get_player_mut("h").unwrap();
        body.move_state.x = 0.0;
        body.move_state.z = 0.0;
    }
    for tick in 1..=6 {
        let input = MoveInput {
            forward: true,
            sprint: true,
            yaw: 0.0,
            ..MoveInput::default()
        };
        sim.get_player_mut("h")
            .unwrap()
            .queue_input(tick, input, 0.0);
        plain
            .get_player_mut("h")
            .unwrap()
            .queue_input(tick, input, 0.0);
        sim.step_tick(tick);
        plain.step_tick(tick);
    }
    let quick_z = sim.get_player("h").unwrap().move_state.z;
    let plain_z = plain.get_player("h").unwrap().move_state.z;
    assert!(
        quick_z < plain_z,
        "quick {quick_z} should outrun {plain_z} along -Z"
    );
}
