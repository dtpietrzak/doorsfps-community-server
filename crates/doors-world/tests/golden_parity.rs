use doors_world::{
    DoorsMap, MapCollision, PLAYER_RADIUS, ProbeClass, STAND_COLLISION_HEIGHT, Vec3, WindowBody,
};
use std::fs;
use std::path::PathBuf;

fn maps_root() -> PathBuf {
    doors_test_assets::maps_dir()
}

#[test]
fn loads_every_shipped_arena_and_raid_map() {
    let mut loaded = 0usize;
    for pool in ["arena", "raid"] {
        let dir = maps_root().join(pool);
        if pool == "raid" && !dir.is_dir() {
            continue; // raid maps are not in the public repo
        }
        for entry in fs::read_dir(&dir).expect("read map pool dir") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let raw = fs::read_to_string(&path).expect("read map json");
            let map = DoorsMap::from_json_str(&raw)
                .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));
            let mc = MapCollision::new(map, WindowBody::Human);
            assert!(mc.map.bounds.max_x > mc.map.bounds.min_x);
            assert!(mc.map.bounds.max_z > mc.map.bounds.min_z);
            loaded += 1;
        }
    }
    assert!(loaded >= 4, "expected at least 4 shipped maps, got {loaded}");
}

#[test]
fn courtyard_collision_matches_ts_golden_vectors() {
    let path = maps_root().join("arena/Courtyard.doors.json");
    let raw = fs::read_to_string(&path).expect("read Courtyard.doors.json");
    let map = DoorsMap::from_json_str(&raw).expect("parse Courtyard");
    let team_a = map.team_a;
    let team_b = map.team_b;
    let max_z = map.bounds.max_z;
    let mut mc = MapCollision::new(map, WindowBody::Human);
    mc.reseed_spawn_rng(0x1234_5678);

    let resolve_cases = [
        (0.0, 0.0, 0.0, 0.0, ProbeClass::Clear),
        (5.0, 5.0, 5.0, 5.0, ProbeClass::Clear),
        (-10.0, -10.0, -10.0, -10.569999999999999, ProbeClass::Blocked),
        (0.0, -20.0, 0.0, -20.0, ProbeClass::Clear),
        (0.0, 20.0, 0.0, 20.0, ProbeClass::Clear),
        (-20.0, 0.0, -19.430000000000405, 0.0, ProbeClass::Blocked),
        (20.0, 0.0, 19.65, 0.8742787433896742, ProbeClass::Blocked),
        (
            3.2,
            -4.1,
            3.4530508649568583,
            -4.353050864956858,
            ProbeClass::Jumpable,
        ),
        (-6.5, 8.2, -6.5, 8.2, ProbeClass::Clear),
    ];

    for (x, z, ex, ez, ecls) in resolve_cases {
        let got = mc.resolve_position(x, z, PLAYER_RADIUS, 0.0, STAND_COLLISION_HEIGHT, 0.0);
        assert!(
            (got.x - ex).abs() < 1e-12 && (got.z - ez).abs() < 1e-12,
            "resolve({x}, {z}): got ({}, {}), expected ({ex}, {ez})",
            got.x,
            got.z
        );
        let cls = mc.classify_probe(x, z, PLAYER_RADIUS);
        assert_eq!(cls, ecls, "classify_probe({x}, {z})");
    }

    let ray_cases = [
        (Vec3::new(0.0, 1.5, 0.0), Vec3::new(1.0, 0.0, 0.0), 1.78),
        (Vec3::new(0.0, 1.5, 0.0), Vec3::new(0.0, 0.0, 1.0), 1.78),
        (
            Vec3::new(0.0, 1.5, 0.0),
            Vec3::new(-1.0, 0.0, -1.0),
            1.9013203435615387,
        ),
        (
            Vec3::new(0.0, 0.5, 0.0),
            Vec3::new(1.0, 0.0, 0.3),
            1.858374558586078,
        ),
    ];
    for (o, d, expected) in ray_cases {
        let t1 = mc.raycast_solid(o, d, 100.0).expect("raycast_solid hit");
        let t2 = mc
            .raycast_full_solid(o, d, 100.0)
            .expect("raycast_full_solid hit");
        assert!((t1 - expected).abs() < 1e-12, "solid: {t1} vs {expected}");
        assert!((t2 - expected).abs() < 1e-12, "full: {t2} vs {expected}");
    }

    let spawn_cases = [
        (-18.405262188844492, -18.736545351284963, -2.3649505397363186, 1_758_519_133u32),
        (17.582823757597218, -19.430000000000405, 2.4051631886789897, 2_685_848_088u32),
        (19.430000000000405, -19.430000000000405, 2.356194490192345, 3_105_302_039u32),
    ];
    for (ex, ez, eyaw, erng) in spawn_cases {
        let pose = mc.random_spawn(team_a);
        assert_eq!(mc.get_spawn_rng_state(), erng);
        assert!(
            (pose.x - ex).abs() < 1e-12
                && (pose.z - ez).abs() < 1e-12
                && (pose.yaw - eyaw).abs() < 1e-12,
            "spawn: got {pose:?}, expected ({ex}, {ez}, {eyaw})"
        );
    }

    let home = mc.home_from_enemy_door(0.4, max_z - 0.1, team_a, team_b, Some(0.25));
    assert!((home.x - 0.4).abs() < 1e-12);
    assert!((home.z - (-20.1)).abs() < 1e-12);
    assert!((home.yaw - 0.24403580439184103).abs() < 1e-12);
}
