//! Open-match balance wired through `PlayerManager`. The pure rules are
//! pinned in `balance.rs` against `balanceRules_test.ts`.

use doors_sim::{
    EntityRole, PendingWeapon, PendingWeaponKind, PlayerManager, SPAWN_INVULN_TICKS, Team,
    capture_checkpoint, hash_checkpoint, restore_checkpoint, scale_balance_damage,
};
use doors_world::{DoorsMap, MapCollision, WindowBody};
use std::fs;
use std::sync::Arc;

fn load_courtyard() -> Arc<MapCollision> {
    let path = doors_test_assets::map("arena/Courtyard");
    let raw = fs::read_to_string(&path).expect("read Courtyard.doors.json");
    let map = DoorsMap::from_json_str(&raw).expect("parse Courtyard");
    Arc::new(MapCollision::new(map, WindowBody::Human))
}

fn place(pm: &mut PlayerManager) {
    pm.add_player("a".into(), "A".into(), Team::A, EntityRole::Human, 0);
    pm.add_player("b".into(), "B".into(), Team::B, EntityRole::Human, 0);
    pm.get_player_mut("a")
        .unwrap()
        .reset_for_spawn(5.0, 15.0, 0.0, 0);
    pm.get_player_mut("b")
        .unwrap()
        .reset_for_spawn(5.0, 13.0, 0.0, 0);
    pm.get_player_mut("a").unwrap().spawned_at_tick = 0;
    pm.get_player_mut("b").unwrap().spawned_at_tick = 0;
}

fn pistol_shot(pm: &mut PlayerManager, tick: u32) -> i32 {
    pm.enqueue_weapon(PendingWeapon {
        kind: PendingWeaponKind::Shoot,
        shooter_id: "a".into(),
        yaw: 0.0,
        pitch: 0.0,
        origin: None,
        client_tick: Some(tick),
        last_applied_snapshot_tick: Some(tick.saturating_sub(1)),
        vol_drop_pct: 0.0,
    });
    let res = pm.step_tick(tick);
    assert_eq!(res.combat_burst.len(), 1, "shot resolved");
    assert_eq!(res.combat_burst[0].damages.len(), 1, "shot hit");
    res.combat_burst[0].damages[0].damage
}

fn pistol_damage(setup: impl FnOnce(&mut PlayerManager)) -> i32 {
    let mut pm = PlayerManager::new(load_courtyard(), 0xB411);
    place(&mut pm);
    setup(&mut pm);
    let tick = SPAWN_INVULN_TICKS + 1;
    pistol_shot(&mut pm, tick)
}

#[test]
fn rules_off_matches_rules_on_until_a_bounty_exists() {
    let plain = pistol_damage(|_| {});
    let rules = pistol_damage(|pm| pm.set_balance_rules(true));
    assert_eq!(plain, rules);
    let dealt = pistol_damage(|pm| {
        pm.set_balance_rules(true);
        for _ in 0..3 {
            pm.get_player_mut("a").unwrap().note_balance_kill();
        }
    });
    let taken = pistol_damage(|pm| {
        pm.set_balance_rules(true);
        for _ in 0..3 {
            pm.get_player_mut("b").unwrap().note_balance_kill();
        }
    });
    let both = pistol_damage(|pm| {
        pm.set_balance_rules(true);
        for _ in 0..3 {
            pm.get_player_mut("a").unwrap().note_balance_kill();
            pm.get_player_mut("b").unwrap().note_balance_kill();
        }
    });
    assert_eq!(
        dealt,
        scale_balance_damage(f64::from(plain), true, false) as i32
    );
    assert_eq!(
        taken,
        scale_balance_damage(f64::from(plain), false, true) as i32
    );
    assert_eq!(
        both,
        scale_balance_damage(f64::from(plain), true, true) as i32
    );
    assert!(dealt < plain);
    assert!(taken > plain);
}

#[test]
fn three_kills_start_bounty_and_three_deaths_refill_overshield() {
    let mut pm = PlayerManager::new(load_courtyard(), 0xB412);
    pm.set_balance_rules(true);
    place(&mut pm);
    let mut tick = SPAWN_INVULN_TICKS + 1;
    for n in 1..=3 {
        pm.get_player_mut("b").unwrap().health = 1.0;
        pm.get_player_mut("b").unwrap().overshield = 0.0;
        pm.get_player_mut("b").unwrap().spawned_at_tick = 0;
        let _ = pistol_shot(&mut pm, tick);
        assert!(!pm.get_player("b").unwrap().alive, "death {n}");
        tick += 10;
        if n < 3 {
            pm.get_player_mut("b")
                .unwrap()
                .reset_for_spawn(5.0, 13.0, 0.0, tick);
            pm.get_player_mut("b").unwrap().spawned_at_tick = 0;
        }
    }
    let killer = pm.get_player("a").unwrap();
    assert!(killer.balance.bounty);
    assert!(killer.bounty);
    assert_eq!(killer.balance.kills_since_death, 3);
    assert_eq!(killer.kills, 3);
    let victim = pm.get_player("b").unwrap();
    assert!(victim.balance.overshield_active);
    assert_eq!(victim.overshield, 0.0, "dead: nothing until the spawn");
    assert_eq!(victim.balance.deaths_since_kill, 3);
    assert!(!victim.balance.bounty);

    pm.get_player_mut("b")
        .unwrap()
        .reset_for_spawn(5.0, 13.0, 0.0, tick);
    assert_eq!(
        pm.get_player("b").unwrap().overshield,
        pm.get_player("b").unwrap().max_health
    );

    pm.set_balance_rules(false);
    assert_eq!(pm.get_player("b").unwrap().overshield, 0.0);
    assert!(pm.get_player("b").unwrap().balance.is_initial());
    assert!(pm.get_player("a").unwrap().balance.is_initial());
    assert!(!pm.get_player("a").unwrap().bounty);
}

#[test]
fn rules_off_ignore_kills_and_deaths() {
    let mut pm = PlayerManager::new(load_courtyard(), 0xB413);
    place(&mut pm);
    pm.get_player_mut("b").unwrap().health = 1.0;
    let tick = SPAWN_INVULN_TICKS + 1;
    let _ = pistol_shot(&mut pm, tick);
    assert!(!pm.get_player("b").unwrap().alive);
    assert!(pm.get_player("a").unwrap().balance.is_initial());
    assert!(pm.get_player("b").unwrap().balance.is_initial());
    assert!(!pm.get_player("a").unwrap().bounty);
}

#[test]
fn begin_live_match_clears_balance_and_checkpoint_omits_the_initial_row() {
    let mut pm = PlayerManager::new(load_courtyard(), 0xB414);
    place(&mut pm);
    let off = capture_checkpoint(&pm, 1, "m");
    assert!(off.match_state.balance.is_none());
    assert!(off.players.iter().all(|player| player.balance.is_none()));

    pm.set_balance_rules(true);
    pm.get_player_mut("a").unwrap().note_balance_death();
    let on = capture_checkpoint(&pm, 1, "m");
    assert_eq!(
        on.match_state
            .balance
            .as_ref()
            .and_then(|value| value.as_bool()),
        Some(true)
    );
    let row = on.players.iter().find(|player| player.id == "a").unwrap();
    let balance = row.balance.as_ref().unwrap();
    assert_eq!(balance["deathsSinceKill"].as_u64(), Some(1));
    assert_eq!(balance["killsSinceDeath"].as_u64(), Some(0));
    assert_eq!(balance["overshieldActive"].as_bool(), Some(false));
    assert_eq!(balance["bounty"].as_bool(), Some(false));
    assert_eq!(balance["overshield"].as_f64(), Some(0.0));
    assert!(
        on.players
            .iter()
            .find(|player| player.id == "b")
            .unwrap()
            .balance
            .is_none()
    );

    let mut restored = PlayerManager::new(load_courtyard(), 1);
    restore_checkpoint(&mut restored, &on);
    assert_eq!(
        hash_checkpoint(&capture_checkpoint(&restored, 1, "m")),
        hash_checkpoint(&on)
    );

    pm.begin_live_match(2);
    assert!(pm.get_player("a").unwrap().balance.is_initial());
    assert!(
        !pm.balance_rules
            || capture_checkpoint(&pm, 2, "m")
                .match_state
                .balance
                .is_some()
    );
    assert!(
        capture_checkpoint(&pm, 2, "m")
            .players
            .iter()
            .all(|player| player.balance.is_none())
    );
}

/// `botDamage_test.ts`: raid bots deal 7.5–15% of the rolled damage.
#[test]
fn raid_bot_damage_is_dropped() {
    let full = pistol_damage(|_| {});
    let arena = pistol_damage(|pm| pm.get_player_mut("a").unwrap().role = EntityRole::Bot);
    let raid = pistol_damage(|pm| pm.get_player_mut("a").unwrap().role = EntityRole::RaidBot);
    assert_eq!(arena, full);
    let low = (f64::from(full) * 0.075).round().max(1.0) as i32;
    let high = (f64::from(full) * 0.15).round() as i32;
    assert!((low..=high).contains(&raid), "{raid} outside {low}..={high} of {full}");
}
