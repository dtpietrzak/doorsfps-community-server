//! Maps on disk, loaded once into shared collision. The community server
//! reads `arena/`; the official host also reads `raid/` and `zombots/`.

use crate::room_rules::RoomMap;
use doors_bot_protocol::default_map_revision;
use doors_world::{DoorsMap, MapCollision, WindowBody};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Every pool the official host serves.
pub const ALL_MAP_POOLS: &[&str] = &["arena", "raid", "zombots"];
/// What the community server plays.
pub const COMMUNITY_MAP_POOLS: &[&str] = &["arena"];

#[derive(Clone)]
pub struct LoadedMap {
    /// `DoorsMap.name` (what rotation and votes match on).
    pub name: String,
    /// File name without `.doors.json`.
    pub stem: String,
    pub path: PathBuf,
    pub revision: String,
    pub collision: Arc<MapCollision>,
}

impl LoadedMap {
    pub fn room_map(&self) -> RoomMap {
        RoomMap {
            name: self.name.clone(),
            revision: self.revision.clone(),
            collision: Arc::clone(&self.collision),
        }
    }
}

/// `Pillars.doors.json` → `Pillars`.
pub fn map_stem(path: &Path) -> String {
    let file = path.file_name().and_then(|f| f.to_str()).unwrap_or_default();
    let lower = file.to_ascii_lowercase();
    if lower.ends_with(".doors.json") {
        file[..file.len() - ".doors.json".len()].to_owned()
    } else if lower.ends_with(".json") {
        file[..file.len() - ".json".len()].to_owned()
    } else {
        file.to_owned()
    }
}

#[derive(Clone, Default)]
pub struct MapStore {
    by_name: HashMap<String, LoadedMap>,
    /// Load order (pool order, then file name) for stable listings.
    order: Vec<String>,
}

impl MapStore {
    /// Every pool the official host serves.
    pub fn load_from_root(maps_root: &Path) -> std::io::Result<Self> {
        Self::load_pools(maps_root, ALL_MAP_POOLS)
    }

    /// `*.json` maps under `<root>/<pool>/`. Unreadable or invalid files are
    /// skipped; a missing pool is fine.
    pub fn load_pools(maps_root: &Path, pools: &[&str]) -> std::io::Result<Self> {
        let mut store = Self::default();
        for pool in pools {
            let Ok(entries) = fs::read_dir(maps_root.join(pool)) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
                .collect();
            paths.sort();
            for path in paths {
                let Ok(raw) = fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(map) = DoorsMap::from_json_str(&raw) else {
                    continue;
                };
                let stem = map_stem(&path);
                let name = if map.name.trim().is_empty() { stem.clone() } else { map.name.clone() };
                let key = name.to_lowercase();
                let loaded = LoadedMap {
                    name,
                    stem,
                    revision: default_map_revision(&map),
                    path,
                    collision: Arc::new(MapCollision::new(map, WindowBody::Human)),
                };
                if !store.by_name.contains_key(&key) {
                    store.order.push(key.clone());
                }
                store.by_name.insert(key, loaded);
            }
        }
        Ok(store)
    }

    /// By display name (case-insensitive).
    pub fn get(&self, name: &str) -> Option<&LoadedMap> {
        self.by_name.get(&name.to_lowercase())
    }

    /// TS `findMapCandidate`: display name, then file stem, then file name.
    pub fn find(&self, query: &str) -> Option<&LoadedMap> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return None;
        }
        self.get(&q)
            .or_else(|| self.iter().find(|m| m.stem.to_lowercase() == q))
            .or_else(|| {
                self.iter().find(|m| {
                    m.path
                        .file_name()
                        .and_then(|f| f.to_str())
                        .is_some_and(|f| f.to_lowercase() == q)
                })
            })
    }

    /// In load order.
    pub fn iter(&self) -> impl Iterator<Item = &LoadedMap> {
        self.order.iter().filter_map(|k| self.by_name.get(k))
    }

    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

/// TS `applyMapRotation`: keep the maps whose display name is listed, in
/// list order, matched case-insensitively. Returns the kept maps and the
/// names that matched nothing.
pub fn apply_map_rotation<'a>(
    store: &'a MapStore,
    rotation: Option<&[String]>,
) -> (Vec<&'a LoadedMap>, Vec<String>) {
    let Some(rotation) = rotation else {
        return (store.iter().collect(), Vec::new());
    };
    let mut kept: Vec<&LoadedMap> = Vec::new();
    let mut missing = Vec::new();
    for name in rotation {
        match store.get(name) {
            Some(m) if !kept.iter().any(|k| k.path == m.path) => kept.push(m),
            Some(_) => {}
            None => missing.push(name.clone()),
        }
    }
    (kept, missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems() {
        assert_eq!(map_stem(Path::new("a/Pillars.doors.json")), "Pillars");
        assert_eq!(map_stem(Path::new("Old.JSON")), "Old");
        assert_eq!(map_stem(Path::new("noext")), "noext");
    }
}
