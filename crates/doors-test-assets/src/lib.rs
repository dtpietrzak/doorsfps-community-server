//! Where the tests' shared files are: maps, the default config, replay
//! fixtures and the example bot. A dev-dependency only.
//!
//! Each asset has one path per repo layout, relative to the repo root. The
//! root is found by walking up from this crate until one of them exists, so
//! the same test code runs in the public repo (`crates/` at the top, `maps/`
//! beside it) and in the monorepo it is cut from.

use std::path::{Path, PathBuf};

/// Candidate paths for one asset, public layout first.
type Layouts = &'static [&'static str];

const MAPS: Layouts = &["maps"];
const DEFAULT_CONFIG: Layouts = &["", "server-community"];
const REPLAY_REGRESSION: Layouts = &[
    "fixtures/replay/regression",
    "server-community/replay/fixtures/regression",
];
const EXAMPLE_BOTS: Layouts = &["examples/bots", "engine/public/examples/bots"];

fn find(layouts: Layouts) -> PathBuf {
    find_file(layouts, "")
}

/// The first `<layout>/<file>` that exists above this crate.
fn find_file(layouts: Layouts, file: &str) -> PathBuf {
    let start = Path::new(env!("CARGO_MANIFEST_DIR"));
    for dir in start.ancestors() {
        for rel in layouts {
            let candidate = dir.join(rel).join(file);
            if candidate.exists() {
                return candidate;
            }
        }
    }
    panic!(
        "test asset not found: none of {layouts:?} (+ {file:?}) exists above {}",
        start.display()
    );
}

/// The maps root (holds `arena/`, `zombots/`, and `raid/` where shipped).
pub fn maps_dir() -> PathBuf {
    find(MAPS)
}

/// A map file under the maps root, e.g. `map("arena/Courtyard")`.
pub fn map(name: &str) -> PathBuf {
    maps_dir().join(format!("{name}.doors.json"))
}

/// A map's JSON text (panics with the path when missing).
pub fn map_json(name: &str) -> String {
    let path = map(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// The `config.json` a community server ships with.
pub fn default_config() -> PathBuf {
    find_file(DEFAULT_CONFIG, "config.json")
}

/// Replay regression fixtures (`*.json` cases).
pub fn replay_regression_dir() -> PathBuf {
    find(REPLAY_REGRESSION)
}

/// A shipped bring-your-own-brain example, e.g. `example_bot("walk_to_door.py")`.
pub fn example_bot(file: &str) -> PathBuf {
    find_file(EXAMPLE_BOTS, file)
}

/// The Python bot-protocol example (`--brain "python3 <path>"`).
pub fn walk_to_door_py() -> PathBuf {
    example_bot("walk_to_door.py")
}

/// The TypeScript bot-protocol example (`--brain "node <path>"`).
pub fn walk_to_door_ts() -> PathBuf {
    example_bot("walk_to_door.ts")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_asset_in_this_checkout() {
        assert!(map("arena/Courtyard").is_file());
        assert!(maps_dir().join("arena").is_dir());
        assert!(default_config().is_file());
        assert!(replay_regression_dir().is_dir());
        assert!(walk_to_door_py().is_file());
        assert!(walk_to_door_ts().is_file());
    }
}
