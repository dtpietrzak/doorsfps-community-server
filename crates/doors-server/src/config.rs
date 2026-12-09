//! Server `config.json` loader ported line-by-line from
//! `server-community/host/loadConfig.ts`.

use doors_sim::MATCH_DURATION_SECONDS;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

pub const DEFAULT_MAX_PLAYERS: usize = 8;
pub const MAX_PLAYERS_MIN: usize = 1;
pub const MAX_PLAYERS_MAX: usize = 64;
pub const MATCH_DURATION_SECONDS_MIN: u32 = 30;
pub const MATCH_DURATION_SECONDS_MAX: u32 = 3 * 60 * 60;
pub const JOIN_PASSWORD_MAX: usize = 64;

pub const DEFAULT_AUTOFILL_BOTS: usize = 4;
pub const DEFAULT_NO_BOTS_ON_EMPTY_SERVER: bool = true;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BotDifficulty {
    /// `DEFAULT_BOT_DIFFICULTY`.
    #[default]
    Easy,
    Medium,
    Hard,
}

impl BotDifficulty {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Easy => "easy",
            Self::Medium => "medium",
            Self::Hard => "hard",
        }
    }

    /// The tier `shared/fleet/officialModes.ts` gives an official mode:
    /// easy / medium / hard by name, ranked is hard, and every other
    /// occupancy (raid, zombots, placeholders) is easy (`applyModeToSlot`).
    pub fn for_official_mode(mode_id: &str) -> Self {
        match mode_id.trim() {
            "medium" => Self::Medium,
            "hard" | "ranked" => Self::Hard,
            _ => Self::Easy,
        }
    }

    /// `brainProfile` for a grey agent on this tier (`agentBrainConfigFor`).
    pub const fn agent_profile(self) -> &'static str {
        match self {
            Self::Easy => "agent-easy",
            Self::Medium => "agent-medium",
            Self::Hard => "agent-hard",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ServerBrainConfig {
    Builtin(&'static str),
    Command(Vec<String>),
}

impl Default for ServerBrainConfig {
    fn default() -> Self {
        Self::Builtin("builtin")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerBotsConfig {
    pub autofill_bots: usize,
    pub difficulty: BotDifficulty,
    pub no_bots_on_empty_server: bool,
    pub brain: ServerBrainConfig,
}

impl Default for ServerBotsConfig {
    fn default() -> Self {
        Self {
            autofill_bots: DEFAULT_AUTOFILL_BOTS,
            difficulty: BotDifficulty::Easy,
            no_bots_on_empty_server: DEFAULT_NO_BOTS_ON_EMPTY_SERVER,
            brain: ServerBrainConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    pub password: Option<String>,
    pub max_players: usize,
    pub match_duration_seconds: u32,
    pub map: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_rotation: Option<Vec<String>>,
    pub bots: ServerBotsConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            password: None,
            max_players: DEFAULT_MAX_PLAYERS,
            match_duration_seconds: MATCH_DURATION_SECONDS,
            map: None,
            map_rotation: None,
            bots: ServerBotsConfig::default(),
        }
    }
}

fn clamp_autofill_bots(v: Option<&Value>) -> usize {
    match v.and_then(Value::as_f64) {
        Some(n) if n.is_finite() => n.floor().max(0.0) as usize,
        _ => DEFAULT_AUTOFILL_BOTS,
    }
}

fn clamp_max_players(v: Option<&Value>) -> usize {
    match v.and_then(Value::as_f64) {
        Some(n) if n.is_finite() => {
            let floored = n.floor();
            if floored < MAX_PLAYERS_MIN as f64 {
                MAX_PLAYERS_MIN
            } else if floored > MAX_PLAYERS_MAX as f64 {
                MAX_PLAYERS_MAX
            } else {
                floored as usize
            }
        }
        _ => DEFAULT_MAX_PLAYERS,
    }
}

fn clamp_match_duration_seconds(v: Option<&Value>) -> u32 {
    match v.and_then(Value::as_f64) {
        Some(n) if n.is_finite() => {
            let floored = n.floor();
            if floored < f64::from(MATCH_DURATION_SECONDS_MIN) {
                MATCH_DURATION_SECONDS_MIN
            } else if floored > f64::from(MATCH_DURATION_SECONDS_MAX) {
                MATCH_DURATION_SECONDS_MAX
            } else {
                floored as u32
            }
        }
        _ => MATCH_DURATION_SECONDS,
    }
}

fn parse_difficulty(v: Option<&Value>) -> BotDifficulty {
    match v
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
    {
        Some(ref s) if s == "easy" => BotDifficulty::Easy,
        Some(ref s) if s == "medium" => BotDifficulty::Medium,
        Some(ref s) if s == "hard" => BotDifficulty::Hard,
        _ => BotDifficulty::Easy,
    }
}

fn parse_no_bots_on_empty_server(v: Option<&Value>) -> bool {
    v.and_then(Value::as_bool)
        .unwrap_or(DEFAULT_NO_BOTS_ON_EMPTY_SERVER)
}

fn parse_brain(v: Option<&Value>) -> ServerBrainConfig {
    let Some(val) = v else {
        return ServerBrainConfig::default();
    };
    if val.as_str() == Some("builtin") {
        return ServerBrainConfig::default();
    }
    let Some(arr) = val.as_array() else {
        return ServerBrainConfig::default();
    };
    if arr.is_empty() {
        return ServerBrainConfig::default();
    }
    let mut cmd = Vec::with_capacity(arr.len());
    for part in arr {
        let Some(s) = part.as_str() else {
            return ServerBrainConfig::default();
        };
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return ServerBrainConfig::default();
        }
        cmd.push(trimmed.to_owned());
    }
    ServerBrainConfig::Command(cmd)
}

pub fn parse_join_password(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    // JS String.prototype.slice(0, JOIN_PASSWORD_MAX) operates on UTF-16 code units;
    // for ASCII/UTF-8 passwords we cap by chars.
    let capped: String = s.chars().take(JOIN_PASSWORD_MAX).collect();
    Some(capped)
}

fn parse_starting_map(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_owned())
    }
}

fn parse_map_rotation(v: &Value) -> Option<Vec<String>> {
    let arr = v.as_array()?;
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for entry in arr {
        let Some(s) = entry.as_str() else {
            continue;
        };
        let trimmed = s.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen.insert(key) {
            names.push(trimmed.to_owned());
        }
    }
    Some(names)
}

/// Parse unknown JSON into a validated `ServerConfig` matching `parseServerConfig` in `loadConfig.ts`.
pub fn parse_server_config(data: &Value) -> ServerConfig {
    let root = data.as_object();
    let bots_raw = root.and_then(|o| o.get("bots")).and_then(Value::as_object);

    let map_rotation = root
        .and_then(|o| o.get("mapRotation"))
        .and_then(parse_map_rotation);

    ServerConfig {
        max_players: clamp_max_players(root.and_then(|o| o.get("maxPlayers"))),
        match_duration_seconds: clamp_match_duration_seconds(
            root.and_then(|o| o.get("matchDurationSeconds")),
        ),
        map: parse_starting_map(root.and_then(|o| o.get("map"))),
        password: parse_join_password(root.and_then(|o| o.get("password"))),
        map_rotation,
        bots: ServerBotsConfig {
            autofill_bots: clamp_autofill_bots(bots_raw.and_then(|b| b.get("autofillBots"))),
            difficulty: parse_difficulty(bots_raw.and_then(|b| b.get("difficulty"))),
            no_bots_on_empty_server: parse_no_bots_on_empty_server(
                bots_raw.and_then(|b| b.get("noBotsOnEmptyServer")),
            ),
            brain: parse_brain(bots_raw.and_then(|b| b.get("brain"))),
        },
    }
}

pub fn load_server_config_file(path: &Path) -> Result<ServerConfig, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let val: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
    Ok(parse_server_config(&val))
}
