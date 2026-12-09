//! The community server product (the `doors-server` binary): command line,
//! config and map discovery, the Terms gate, the room it runs, its console.
//! The binary is a thin `main` over these so each piece is tested here.

pub mod cli;
pub mod console;
pub mod host_info;
pub mod terms;

use crate::config::{ServerBrainConfig, ServerConfig};
use crate::maps::{LoadedMap, MapStore, apply_map_rotation};
use crate::room::RoomConfig;
use std::path::{Path, PathBuf};

pub const COMMUNITY_JOIN_PASSWORD_REQUIRED: &str = "Community servers require a join password. Set \"password\" in config.json to a secret you will share with friends, then start again.";

/// Where `config.json` is looked for, in order (`--config` replaces the list).
pub fn config_path_candidates(explicit: Option<&Path>, exe_dir: Option<&Path>) -> Vec<PathBuf> {
    if let Some(p) = explicit {
        return vec![p.to_owned()];
    }
    let mut out = vec![PathBuf::from("config.json")];
    if let Some(dir) = exe_dir {
        let p = dir.join("config.json");
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// Where the maps root is looked for (`--maps` replaces the list). A root
/// counts when it has a `arena/` folder.
pub fn map_dir_candidates(explicit: Option<&Path>, exe_dir: Option<&Path>) -> Vec<PathBuf> {
    if let Some(p) = explicit {
        return vec![p.to_owned()];
    }
    let mut out = vec![PathBuf::from("maps")];
    if let Some(dir) = exe_dir {
        out.push(dir.join("maps"));
    }
    out
}

/// First candidate holding `arena/`.
pub fn find_maps_root(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|c| c.join("arena").is_dir()).cloned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapPlanError {
    NoMaps,
    RotationEmpty { requested: Vec<String>, available: Vec<String> },
}

/// The maps a community server plays and the one it starts on.
pub struct MapPlan<'a> {
    pub catalog: Vec<&'a LoadedMap>,
    pub start: &'a LoadedMap,
    /// `mapRotation` names that matched no map (logged, then skipped).
    pub missing: Vec<String>,
}

/// TS boot: `mapRotation` narrows the catalog; `map` picks the starting map
/// by name, stem or file name (a miss, or no `map`, is random from the
/// catalog). `pick` returns an index below its argument.
pub fn plan_maps<'a>(
    store: &'a MapStore,
    config: &ServerConfig,
    pick: impl FnOnce(usize) -> usize,
) -> Result<MapPlan<'a>, MapPlanError> {
    if store.is_empty() {
        return Err(MapPlanError::NoMaps);
    }
    let (catalog, missing) = apply_map_rotation(store, config.map_rotation.as_deref());
    if catalog.is_empty() {
        return Err(MapPlanError::RotationEmpty {
            requested: config.map_rotation.clone().unwrap_or_default(),
            available: store.iter().map(|m| m.name.clone()).collect(),
        });
    }
    let start = config
        .map
        .as_deref()
        .and_then(|q| store.find(q))
        .filter(|m| catalog.iter().any(|c| c.path == m.path))
        .unwrap_or_else(|| catalog[pick(catalog.len()).min(catalog.len() - 1)]);
    Ok(MapPlan { catalog, start, missing })
}

/// The one room a community server runs.
pub fn community_room_config(
    config: &ServerConfig,
    server_name: &str,
    plan: &MapPlan<'_>,
    match_seed: u32,
) -> RoomConfig {
    let mut map_catalog: Vec<_> = plan.catalog.iter().map(|m| m.room_map()).collect();
    map_catalog.sort_by(|a, b| a.name.cmp(&b.name));
    RoomConfig {
        room_id: "0".into(),
        server_name: server_name.to_owned(),
        mode_id: "community".into(),
        map_revision: plan.start.revision.clone(),
        max_humans: config.max_players,
        autofill_bots: config.bots.autofill_bots,
        match_duration_seconds: config.match_duration_seconds,
        map_rotation: plan.catalog.iter().map(|m| m.name.clone()).collect(),
        map_catalog,
        intermission_seconds: 0,
        match_seed,
        bot_difficulty: config.bots.difficulty,
        raid_catalog: Default::default(),
        join_password: config.password.clone(),
        no_bots_on_empty_server: config.bots.no_bots_on_empty_server,
        authority_server_id: None,
    }
}

/// The fill brain's command: `--brain` wins over `config.json` `bots.brain`;
/// `None` = the built-in brain.
pub fn brain_command(cli: Option<&[String]>, config: &ServerConfig) -> Option<Vec<String>> {
    if let Some(cmd) = cli {
        return Some(cmd.to_vec());
    }
    match &config.bots.brain {
        ServerBrainConfig::Command(cmd) => Some(cmd.clone()),
        ServerBrainConfig::Builtin(_) => None,
    }
}

/// One line for the boot log (never prints the password).
pub fn config_summary(config: &ServerConfig) -> String {
    let rotation = match &config.map_rotation {
        Some(names) => format!("mapRotation=[{}]", names.join(", ")),
        None => "mapRotation=(all)".to_owned(),
    };
    format!(
        "maxPlayers={}, matchDurationSeconds={}, map={}, {rotation}, bots.autofillBots={}, difficulty={}, noBotsOnEmptyServer={}, password={}",
        config.max_players,
        config.match_duration_seconds,
        config.map.as_deref().unwrap_or("(random)"),
        config.bots.autofill_bots,
        config.bots.difficulty.as_str(),
        config.bots.no_bots_on_empty_server,
        if config.password.is_some() { "set" } else { "none" },
    )
}
