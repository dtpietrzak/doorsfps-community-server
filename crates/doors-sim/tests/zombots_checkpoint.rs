//! Zombots checkpoint round-trip. Counterpart of
//! `server-community/replay/zombots_checkpoint_test.ts` (capture/restore).
//! The authoritative-event drain is not in this crate.

use doors_sim::zombots::ZOMBOTS_SIM_RULES;
use doors_sim::{
    EntityRole, PlayerManager, Team, WEAPON_PISTOL, WEAPON_RIFLE, capture_checkpoint,
    restore_checkpoint,
};
use doors_world::{DoorsMap, MapCollision, WindowBody};
use std::fs;
use std::sync::Arc;

const DOOR: &str = "door_ei1akqdg";

fn zombots_map() -> Arc<MapCollision> {
    let path = doors_test_assets::map("zombots/Zombots-01");
    let raw = fs::read_to_string(&path).expect("read Zombots-01");
    let map = DoorsMap::from_json_str(&raw).expect("parse Zombots-01");
    Arc::new(MapCollision::new(map, WindowBody::Human))
}

fn arena() -> Arc<MapCollision> {
    let json = r#"{
        "version": 1,
        "name": "arena-test",
        "bounds": {"minX": -20, "maxX": 20, "minZ": -20, "maxZ": 20},
        "gridSize": 1,
        "walls": [],
        "teamA": {"corners": [0, 1], "edge": "south", "doorHalfWidth": 2, "spawnRadius": 4},
        "teamB": {"corners": [2, 3], "edge": "north", "doorHalfWidth": 2, "spawnRadius": 4}
    }"#;
    let map = DoorsMap::from_json_str(json).expect("arena");
    Arc::new(MapCollision::new(map, WindowBody::Human))
}

fn via_json(checkpoint: &doors_sim::Checkpoint) -> doors_sim::Checkpoint {
    let text = serde_json::to_string(checkpoint).expect("checkpoint json");
    serde_json::from_str(&text).expect("checkpoint parse")
}

#[test]
fn zombots_checkpoint_round_trip() {
    let live = PlayerManager::new(zombots_map(), 7);
    let mut live = live;
    live.set_zombots_rules(Some(ZOMBOTS_SIM_RULES));
    live.add_player("p1".into(), "p1".into(), Team::A, EntityRole::Human, 0);
    live.add_player("p2".into(), "p2".into(), Team::A, EntityRole::Human, 0);
    live.add_player(
        "bot:zombie-1".into(),
        "zombie".into(),
        Team::B,
        EntityRole::Bot,
        0,
    );
    {
        let zombie = live.get_player_mut("bot:zombie-1").unwrap();
        zombie.max_health = 140.0;
        zombie.health = 140.0;
        zombie.melee_damage_override = Some(25.0);
    }
    assert!(live.arm_player("p1", WEAPON_PISTOL, 0, true));
    assert!(live.get_player_mut("p2").unwrap().die_from_overlap(1));
    assert!(std::sync::Arc::make_mut(&mut live.collision).open_sliding_door(DOOR));

    let cp = via_json(&capture_checkpoint(&live, 1, "match-1"));
    let zombots = cp.match_state.zombots.as_ref().expect("match.zombots");
    assert_eq!(
        zombots.get("rules").and_then(|rules| rules.get("armedWeapons")).and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        zombots.get("rules").and_then(|rules| rules.get("downedState")).and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        zombots
            .get("openDoorIds")
            .and_then(|ids| ids.as_array())
            .map(|ids| ids.iter().filter_map(|id| id.as_str()).collect::<Vec<_>>()),
        Some(vec![DOOR])
    );
    let p2 = cp.players.iter().find(|player| player.id == "p2").unwrap();
    assert_eq!(
        p2.zombots.as_ref().and_then(|state| state.get("downed")).and_then(|v| v.as_bool()),
        Some(true)
    );

    let mut rebuilt = PlayerManager::new(zombots_map(), 7);
    restore_checkpoint(&mut rebuilt, &cp);
    assert_eq!(rebuilt.zombots_rules(), Some(ZOMBOTS_SIM_RULES));
    assert!(rebuilt.collision.is_sliding_door_open(DOOR));
    let p1 = rebuilt.get_player("p1").unwrap();
    assert!(p1.is_weapon_armed(WEAPON_PISTOL));
    assert!(!p1.is_weapon_armed(WEAPON_RIFLE));
    assert!(rebuilt.get_player("p2").unwrap().downed);
    assert_eq!(
        rebuilt.get_player("bot:zombie-1").unwrap().melee_damage_override,
        Some(25.0)
    );
    let again = via_json(&capture_checkpoint(&rebuilt, 1, "match-1"));
    assert_eq!(again.players, cp.players);
    assert_eq!(
        again.match_state.zombots.as_ref().and_then(|state| state.get("openDoorIds")),
        cp.match_state.zombots.as_ref().and_then(|state| state.get("openDoorIds"))
    );
}

#[test]
fn arena_checkpoint_omits_zombots() {
    let mut pm = PlayerManager::new(arena(), 7);
    pm.add_player("p1".into(), "p1".into(), Team::A, EntityRole::Human, 0);
    let cp = capture_checkpoint(&pm, 1, "match-1");
    assert!(cp.match_state.zombots.is_none());
    assert!(cp.players.iter().all(|player| player.zombots.is_none()));

    let mut other = PlayerManager::new(arena(), 7);
    other.set_zombots_rules(Some(ZOMBOTS_SIM_RULES));
    restore_checkpoint(&mut other, &via_json(&cp));
    assert_eq!(other.zombots_rules(), None);
}
