//! `default_map_revision` is a Rust-owned key, not TS `stableMapRevision`'s
//! value. Brains only compare it for equality, so it must be stable for one
//! map and change whenever anything a brain sees changes.

use doors_bot_protocol::default_map_revision;
use doors_world::DoorsMap;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

fn shipped_maps() -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    for pool in ["arena", "raid", "zombots"] {
        let dir = doors_test_assets::maps_dir().join(pool);
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.to_string_lossy().ends_with(".doors.json") {
                let raw = fs::read_to_string(&path).expect("read map");
                out.push((path, raw));
            }
        }
    }
    assert!(!out.is_empty(), "no shipped maps found");
    out
}

fn courtyard() -> DoorsMap {
    DoorsMap::from_json_str(&doors_test_assets::map_json("arena/Courtyard")).expect("parse")
}

fn zombots() -> DoorsMap {
    DoorsMap::from_json_str(&doors_test_assets::map_json("zombots/Zombots-01")).expect("parse")
}

#[test]
fn every_shipped_map_has_a_stable_distinct_revision() {
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    for (path, raw) in shipped_maps() {
        let a = DoorsMap::from_json_str(&raw).expect("parse");
        let b = DoorsMap::from_json_str(&raw).expect("parse again");
        let rev = default_map_revision(&a);
        assert_eq!(rev, default_map_revision(&b), "{} reparsed", path.display());
        assert_eq!(rev, default_map_revision(&a.clone()), "{} cloned", path.display());

        let hex = rev.rsplit(':').next().unwrap();
        assert_eq!(rev, format!("{}:{}:{hex}", a.name, a.version), "{}", path.display());
        assert!(hex.len() == 8 && hex.chars().all(|c| c.is_ascii_hexdigit()), "{rev}");

        if let Some(other) = seen.insert(rev.clone(), path.clone()) {
            panic!("{} and {} share revision {rev}", other.display(), path.display());
        }
    }
}

#[test]
fn whitespace_and_key_order_in_the_file_do_not_change_it() {
    let raw = doors_test_assets::map_json("arena/Courtyard");
    let value: serde_json::Value = serde_json::from_str(&raw).expect("json");
    // serde_json's `Value` map is sorted, so this rewrite reorders the keys.
    let rewritten = serde_json::to_string_pretty(&value).expect("rewrite");
    let rewritten = DoorsMap::from_json_str(&rewritten).expect("parse rewrite");
    assert_eq!(default_map_revision(&courtyard()), default_map_revision(&rewritten));
}

#[test]
fn a_change_a_brain_can_see_changes_the_revision() {
    let base = courtyard();
    let rev = default_map_revision(&base);
    let mut cases: Vec<(&str, DoorsMap)> = Vec::new();

    let mut m = base.clone();
    m.walls[0].a.x += 0.25;
    cases.push(("wall endpoint", m));
    let mut m = base.clone();
    m.walls.pop();
    cases.push(("wall removed", m));
    let mut m = base.clone();
    m.bounds.max_x += 1.0;
    cases.push(("bounds", m));
    let mut m = base.clone();
    m.team_a.door_half_width += 0.5;
    cases.push(("door width", m));
    let mut m = base.clone();
    m.team_a.corners = [m.team_a.corners[0], m.team_a.corners[0]];
    cases.push(("team corners (zombots spawn pad)", m));
    assert!(!base.bot_hints.is_empty(), "Courtyard ships bot hints");
    let mut m = base.clone();
    m.bot_hints.pop();
    cases.push(("bot hint", m));

    let zb = zombots();
    let zb_rev = default_map_revision(&zb);
    assert!(!zb.doors.is_empty() && !zb.windows.is_empty(), "Zombots-01 has doors and windows");
    let mut z = zb.clone();
    z.doors[0].center.x += 0.5;
    let mut w = zb.clone();
    w.windows.pop();

    for (what, map) in cases {
        assert_ne!(default_map_revision(&map), rev, "{what} left the revision unchanged");
    }
    assert_ne!(default_map_revision(&z), zb_rev, "sliding door moved");
    assert_ne!(default_map_revision(&w), zb_rev, "window removed");
}
