//! Window crawl portals face out of their zombie room. Counterpart of TS
//! `buildWindowCrawlPortals`' side probe (`layout.roomOf`).

use doors_sim::zombots::{Xz, build_window_crawl_portals, zombots_layout, zombots_room_raster};
use doors_world::DoorsMap;
use std::fs;

#[test]
fn every_linked_portal_points_out_into_its_zombie_room() {
    // A one-way portal only triggers from its `out` side. Taking the wall's
    // left normal on trust left every window drawn the other way crawlable
    // only from inside the player room, so zombies stood outside it forever.
    let raw = fs::read_to_string(doors_test_assets::map("zombots/Zombots-01")).expect("read Zombots-01");
    let map = DoorsMap::from_json_str(&raw).expect("parse Zombots-01");
    let layout = zombots_layout(&map);
    let raster = zombots_room_raster(&map);
    let portals = build_window_crawl_portals(&map, &layout);
    assert!(!layout.window_links.is_empty());
    assert_eq!(portals.len(), layout.window_links.len());
    for (portal, link) in portals.iter().zip(&layout.window_links) {
        assert_eq!(portal.window_id, link.window_id);
        assert!(!portal.two_way);
        let outside = raster.room_at(Xz { x: portal.center_x + portal.out_x * 1.1, z: portal.center_z + portal.out_z * 1.1 });
        let inside = raster.room_at(Xz { x: portal.center_x - portal.out_x * 1.1, z: portal.center_z - portal.out_z * 1.1 });
        assert_eq!(outside, Some(link.zombie_room), "{}", link.window_id);
        assert_eq!(inside, Some(link.player_room), "{}", link.window_id);
    }
}

#[test]
fn locked_rooms_windows_are_not_crawlable_until_their_door_is_bought() {
    // TS MapCollision `windowCrawlPortals`/`sealedZombieWindowIds` on the
    // authoritative collision: a zombie must not crawl into a closure the
    // players can't reach yet, and buying the door must open its windows.
    use doors_sim::PlayerManager;
    use doors_sim::zombots::ZOMBOTS_SIM_RULES;
    use doors_world::{MapCollision, WindowBody};
    use std::sync::Arc;

    let raw = fs::read_to_string(doors_test_assets::map("zombots/Zombots-01")).expect("read Zombots-01");
    let map = DoorsMap::from_json_str(&raw).expect("parse Zombots-01");
    let layout = zombots_layout(&map);
    let phases = layout.phases.expect("phases");
    let windows_of = |rooms: &[i32]| {
        let mut ids: Vec<String> =
            layout.window_links.iter().filter(|l| rooms.contains(&l.player_room)).map(|l| l.window_id.clone()).collect();
        ids.sort();
        ids
    };
    let live = |pm: &PlayerManager| {
        let mut ids: Vec<String> = pm.crawl_portals().iter().map(|p| p.window_id.clone()).collect();
        ids.sort();
        ids
    };
    let door_between = |a: i32, b: i32| {
        layout
            .door_rooms
            .iter()
            .find(|d| d.rooms == Some((a, b)) || d.rooms == Some((b, a)))
            .map(|d| d.door_id.clone())
            .expect("door")
    };

    let mut pm = PlayerManager::new(Arc::new(MapCollision::new(map.clone(), WindowBody::Human)), 7);
    pm.set_zombots_rules(Some(ZOMBOTS_SIM_RULES));
    assert_eq!(live(&pm), windows_of(&phases[..1]));

    assert!(pm.open_zombots_door(&door_between(phases[0], phases[1])));
    assert_eq!(live(&pm), windows_of(&phases[..2]));

    assert!(pm.open_zombots_door(&door_between(phases[1], phases[2])));
    assert_eq!(live(&pm), windows_of(&phases));
    assert_eq!(pm.crawl_portals().len(), layout.window_links.len());
}
