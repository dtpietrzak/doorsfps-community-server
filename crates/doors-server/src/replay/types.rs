//! Replay v1 data types mirroring `server-community/shared/sim/authoritativeEvent.ts`,
//! `server-community/shared/replay/matchMetadata.ts`, `recordedInitialState.ts`,
//! `recordedTickInputs.ts`, and `recordedTickEvents.ts`.

use doors_net::GAME_PROTO;
use doors_sim::checkpoint::{Checkpoint, CheckpointEquipment, CheckpointScores};
use doors_sim::hit_volumes::HitZone;
use doors_sim::manager::{PlayerManager, RaidDoorPolicy, SimTickResult};
use doors_sim::player::{EntityRole, Player, Team, TickSelectedInput};
use serde::{Deserialize, Serialize};

pub const REPLAY_FORMAT_VERSION: u32 = 1;
pub const SIMULATION_VERSION: u32 = 6;
pub const REPLAY_INDEX_VERSION: u32 = 1;

/// Match phase for init / start payloads (`AuthoritativeMatchPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthoritativeMatchPhase {
    Prematch,
    Live,
    Intermission,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritativePose {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    pub pitch: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritativeMapIdentity {
    pub name: String,
    pub version: u32,
}

/// Sim-relevant roster snapshot (`AuthoritativeRosterSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritativeRosterSnapshot {
    pub id: String,
    pub name: String,
    pub team: String,
    pub is_bot: bool,
    pub is_agent: bool,
    pub is_balance_bot: bool,
    pub alive: bool,
    pub connection_issue: bool,
    pub unlimited_ammo: bool,
    pub max_health: f64,
    pub model_scale: f64,
    pub move_speed_scale: f64,
    pub pose: AuthoritativePose,
    pub equipment: CheckpointEquipment,
    pub skill_loadout: Option<Vec<Option<String>>>,
    pub owned_abilities: Option<Vec<String>>,
}

pub fn team_str(team: Team) -> &'static str {
    match team {
        Team::A => "A",
        Team::B => "B",
    }
}

pub fn raid_door_policy_str(policy: RaidDoorPolicy) -> &'static str {
    match policy {
        RaidDoorPolicy::Off => "off",
        RaidDoorPolicy::Idle => "idle",
        RaidDoorPolicy::Open => "open",
    }
}

pub fn hit_zone_str(zone: HitZone) -> &'static str {
    match zone {
        HitZone::Head => "head",
        HitZone::Body => "body",
    }
}

pub fn roster_snapshot_from_player(player: &Player) -> AuthoritativeRosterSnapshot {
    let eq = &player.equipment;
    AuthoritativeRosterSnapshot {
        id: player.id.clone(),
        name: player.name.clone(),
        team: team_str(player.team).to_owned(),
        is_bot: player.role == EntityRole::Bot,
        is_agent: player.role == EntityRole::Agent,
        is_balance_bot: false,
        alive: player.alive,
        connection_issue: player.connection_issue,
        unlimited_ammo: player.unlimited_ammo,
        max_health: player.max_health,
        model_scale: player.scale,
        move_speed_scale: player.move_speed_scale,
        pose: AuthoritativePose {
            x: player.move_state.x,
            y: player.move_state.y,
            z: player.move_state.z,
            yaw: player.yaw,
            pitch: player.pitch,
        },
        equipment: CheckpointEquipment {
            head: u32::from(eq.head),
            visor: u32::from(eq.visor),
            shoulder: u32::from(eq.shoulder),
            body: u32::from(eq.body),
            leg: u32::from(eq.leg),
            hue: eq.hue,
            gun_hue: eq.gun_hue,
            bullet_hue: eq.bullet_hue,
            crosshair_color: eq.crosshair_color,
            name_hue: eq.name_hue,
            pistol: u32::from(eq.pistol),
            rifle: u32::from(eq.rifle),
            shotgun: u32::from(eq.shotgun),
            scope: u32::from(eq.scope),
            crosshair: u32::from(eq.crosshair),
        },
        skill_loadout: player.skill_loadout.clone(),
        owned_abilities: player.owned_abilities.clone(),
    }
}

pub fn roster_from_manager(pm: &PlayerManager) -> Vec<AuthoritativeRosterSnapshot> {
    let mut rows: Vec<AuthoritativeRosterSnapshot> =
        pm.players.iter().map(roster_snapshot_from_player).collect();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    rows
}

pub fn match_phase_from_manager(pm: &PlayerManager) -> AuthoritativeMatchPhase {
    if pm.match_over {
        AuthoritativeMatchPhase::Intermission
    } else if pm.in_prematch {
        AuthoritativeMatchPhase::Prematch
    } else {
        AuthoritativeMatchPhase::Live
    }
}

/// Dynamic + static RaidMatch state (`RaidMatchMetadataState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RaidMatchMetadataState {
    Inactive {
        active: bool,
    },
    Active {
        active: bool,
        #[serde(rename = "raidId")]
        raid_id: String,
        #[serde(rename = "humanTeam")]
        human_team: String,
        goal: u32,
        #[serde(rename = "maxTimeSeconds")]
        max_time_seconds: u32,
        #[serde(rename = "respawnMs")]
        respawn_ms: u32,
        #[serde(rename = "initialMap")]
        initial_map: String,
        #[serde(rename = "expectedHumans")]
        expected_humans: u32,
        #[serde(rename = "startWaitSeconds")]
        start_wait_seconds: u32,
        started: bool,
        ended: bool,
        wave: u32,
        #[serde(rename = "failReason")]
        fail_reason: Option<String>,
    },
}

impl Default for RaidMatchMetadataState {
    fn default() -> Self {
        Self::Inactive { active: false }
    }
}

/// Authoritative match metadata (`MatchMetadata` in `matchMetadata.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchMetadata {
    pub capture_tick: u32,
    pub match_seed: u32,
    pub tick_rate: u32,
    pub match_duration_ticks: u32,
    pub match_end_tick: u32,
    pub door_cycle_origin_tick: u32,
    pub map: AuthoritativeMapIdentity,
    pub prematch_enabled: bool,
    pub raid_door_policy: String,
    pub debug_force_doors_open: bool,
    pub phase: AuthoritativeMatchPhase,
    pub scores: CheckpointScores,
    pub roster: Vec<AuthoritativeRosterSnapshot>,
    pub raid_match: RaidMatchMetadataState,
    pub runtime_match_id: String,
    pub server_name: String,
    pub server_id: Option<String>,
    pub mode_id: Option<String>,
    pub raid_id: Option<String>,
    pub game_proto: u32,
    pub simulation_version: u32,
    pub build_sha: Option<String>,
    pub replay_format_version: u32,
    pub captured_at_iso: String,
}

/// Full match-init snapshot (`MatchInitEvent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchInitEvent {
    pub kind: String,
    pub applied_tick: u32,
    pub map: AuthoritativeMapIdentity,
    pub match_seed: u32,
    pub match_duration_ticks: u32,
    pub prematch_enabled: bool,
    pub phase: AuthoritativeMatchPhase,
    pub raid_door_policy: String,
    pub debug_force_doors_open: bool,
    pub scores: CheckpointScores,
    pub roster: Vec<AuthoritativeRosterSnapshot>,
}

pub fn build_match_init_event(pm: &PlayerManager, tick: u32) -> MatchInitEvent {
    MatchInitEvent {
        kind: "matchInit".to_owned(),
        applied_tick: tick,
        map: AuthoritativeMapIdentity {
            name: pm.collision.map.name.clone(),
            version: u32::from(pm.collision.map.version),
        },
        match_seed: pm.match_seed(),
        match_duration_ticks: pm.match_duration_ticks,
        prematch_enabled: pm.prematch_enabled,
        phase: match_phase_from_manager(pm),
        raid_door_policy: raid_door_policy_str(pm.raid_door_policy).to_owned(),
        debug_force_doors_open: pm.debug_force_doors_open,
        scores: CheckpointScores {
            a: pm.score_a,
            b: pm.score_b,
        },
        roster: roster_from_manager(pm),
    }
}

pub struct MatchMetadataIdentity<'a> {
    pub runtime_match_id: &'a str,
    pub server_name: &'a str,
    pub server_id: Option<&'a str>,
    pub mode_id: Option<&'a str>,
    pub raid_id: Option<&'a str>,
    pub build_sha: Option<&'a str>,
    pub captured_at_iso: String,
    pub raid_match: RaidMatchMetadataState,
}

pub fn build_match_metadata(
    pm: &PlayerManager,
    tick: u32,
    id: MatchMetadataIdentity<'_>,
) -> MatchMetadata {
    MatchMetadata {
        capture_tick: tick,
        match_seed: pm.match_seed(),
        tick_rate: doors_sim::TICK_HZ,
        match_duration_ticks: pm.match_duration_ticks,
        match_end_tick: pm.match_end_tick,
        door_cycle_origin_tick: pm.door_cycle_origin_tick,
        map: AuthoritativeMapIdentity {
            name: pm.collision.map.name.clone(),
            version: u32::from(pm.collision.map.version),
        },
        prematch_enabled: pm.prematch_enabled,
        raid_door_policy: raid_door_policy_str(pm.raid_door_policy).to_owned(),
        debug_force_doors_open: pm.debug_force_doors_open,
        phase: match_phase_from_manager(pm),
        scores: CheckpointScores {
            a: pm.score_a,
            b: pm.score_b,
        },
        roster: roster_from_manager(pm),
        raid_match: id.raid_match,
        runtime_match_id: id.runtime_match_id.to_owned(),
        server_name: id.server_name.to_owned(),
        server_id: id.server_id.map(str::to_owned),
        mode_id: id.mode_id.map(str::to_owned),
        raid_id: id.raid_id.map(str::to_owned),
        game_proto: u32::from(GAME_PROTO),
        simulation_version: SIMULATION_VERSION,
        build_sha: id.build_sha.map(str::to_owned),
        replay_format_version: REPLAY_FORMAT_VERSION,
        captured_at_iso: id.captured_at_iso,
    }
}

/// Frozen initial-state capture (`RecordedInitialState`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedInitialState {
    pub runtime_match_id: String,
    pub capture_tick: u32,
    pub init: MatchInitEvent,
    pub metadata: MatchMetadata,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_checkpoint: Option<Checkpoint>,
}

// ─── Recorded tick inputs (8.3) ─────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordedFireKind {
    Shoot,
    Melee,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedFireAim {
    pub yaw: f64,
    pub pitch: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_tick: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_applied_snapshot_tick: Option<u32>,
}

/// Raw action effect captured when a handler executes.
#[derive(Debug, Clone, PartialEq)]
pub enum SimActionEffect {
    Fire {
        tick: u32,
        player_id: String,
        fire_kind: RecordedFireKind,
        aim: RecordedFireAim,
        rewind_stamp: Option<u32>,
    },
    Reload {
        tick: u32,
        player_id: String,
    },
    WeaponSelect {
        tick: u32,
        player_id: String,
        weapon: u8,
    },
    Ability {
        tick: u32,
        player_id: String,
        ability: String,
    },
}

/// Projected action row (`RecordedActionRow` in `recordedTickInputs.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RecordedActionRow {
    #[serde(rename = "fire")]
    Fire {
        tick: u32,
        #[serde(rename = "playerId")]
        player_id: String,
        ordinal: u32,
        #[serde(rename = "fireKind")]
        fire_kind: RecordedFireKind,
        aim: RecordedFireAim,
        #[serde(
            rename = "rewindStamp",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        rewind_stamp: Option<u32>,
    },
    #[serde(rename = "reload")]
    Reload {
        tick: u32,
        #[serde(rename = "playerId")]
        player_id: String,
        ordinal: u32,
    },
    #[serde(rename = "weaponSelect")]
    WeaponSelect {
        tick: u32,
        #[serde(rename = "playerId")]
        player_id: String,
        ordinal: u32,
        weapon: u8,
    },
    #[serde(rename = "ability")]
    Ability {
        tick: u32,
        #[serde(rename = "playerId")]
        player_id: String,
        ordinal: u32,
        ability: String,
    },
}

impl RecordedActionRow {
    pub fn from_effect(effect: SimActionEffect, ordinal: u32) -> Self {
        match effect {
            SimActionEffect::Fire {
                tick,
                player_id,
                fire_kind,
                aim,
                rewind_stamp,
            } => Self::Fire {
                tick,
                player_id,
                ordinal,
                fire_kind,
                aim,
                rewind_stamp,
            },
            SimActionEffect::Reload { tick, player_id } => Self::Reload {
                tick,
                player_id,
                ordinal,
            },
            SimActionEffect::WeaponSelect {
                tick,
                player_id,
                weapon,
            } => Self::WeaponSelect {
                tick,
                player_id,
                ordinal,
                weapon,
            },
            SimActionEffect::Ability {
                tick,
                player_id,
                ability,
            } => Self::Ability {
                tick,
                player_id,
                ordinal,
                ability,
            },
        }
    }

    pub fn tick(&self) -> u32 {
        match self {
            Self::Fire { tick, .. }
            | Self::Reload { tick, .. }
            | Self::WeaponSelect { tick, .. }
            | Self::Ability { tick, .. } => *tick,
        }
    }

    pub fn set_ordinal(&mut self, next: u32) {
        match self {
            Self::Fire { ordinal, .. }
            | Self::Reload { ordinal, .. }
            | Self::WeaponSelect { ordinal, .. }
            | Self::Ability { ordinal, .. } => *ordinal = next,
        }
    }
}

/// Per-tick input capture (`RecordedTickInputs`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedTickInputs {
    pub tick: u32,
    pub movement: Vec<TickSelectedInput>,
    pub actions: Vec<RecordedActionRow>,
}

// ─── Authoritative events (5.5 / 7.3 / 8.4) ─────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritativeShotPellet {
    pub direction: [f64; 3],
    pub hit_id: Option<String>,
    pub hit_zone: Option<String>,
    pub hit_point: Option<[f64; 3]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritativeShotFired {
    pub shooter_id: String,
    pub origin: [f64; 3],
    pub direction: [f64; 3],
    pub weapon: u32,
    pub hit_id: Option<String>,
    pub hit_zone: Option<String>,
    pub hit_point: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub melee: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pellets: Option<Vec<AuthoritativeShotPellet>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritativeDamageOutcome {
    pub target_id: String,
    pub shooter_id: String,
    pub damage: i32,
    pub health: f64,
    pub zone: String,
    pub alive: bool,
    pub killed: bool,
    pub critical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_slow_stacks: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_slow_ends_at_tick: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritativeCombatOutcome {
    pub shot: AuthoritativeShotFired,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damages: Option<Vec<AuthoritativeDamageOutcome>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leech: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetPlayerPose {
    pub id: String,
    pub pose: AuthoritativePose,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum AuthoritativeEvent {
    #[serde(rename = "matchConfig", rename_all = "camelCase")]
    MatchConfig {
        applied_tick: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raid_door_policy: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        debug_force_doors_open: Option<bool>,
    },
    #[serde(rename = "humanJoin", rename_all = "camelCase")]
    HumanJoin {
        applied_tick: u32,
        player: AuthoritativeRosterSnapshot,
    },
    #[serde(rename = "botAdd", rename_all = "camelCase")]
    BotAdd {
        applied_tick: u32,
        player: AuthoritativeRosterSnapshot,
    },
    #[serde(rename = "agentAdd", rename_all = "camelCase")]
    AgentAdd {
        applied_tick: u32,
        player: AuthoritativeRosterSnapshot,
    },
    #[serde(rename = "agentRemove", rename_all = "camelCase")]
    AgentRemove {
        applied_tick: u32,
        player_id: String,
    },
    #[serde(rename = "playerRemove", rename_all = "camelCase")]
    PlayerRemove {
        applied_tick: u32,
        player_id: String,
    },
    #[serde(rename = "connectionStatus", rename_all = "camelCase")]
    ConnectionStatus {
        applied_tick: u32,
        player_id: String,
        connection_issue: bool,
        socket_id: Option<String>,
        respawned: bool,
        player: AuthoritativeRosterSnapshot,
    },
    #[serde(rename = "teamAssign", rename_all = "camelCase")]
    TeamAssign {
        applied_tick: u32,
        reason: String,
        player_id: String,
        from: String,
        to: String,
        player: AuthoritativeRosterSnapshot,
    },
    #[serde(rename = "loadoutCommit", rename_all = "camelCase")]
    LoadoutCommit {
        applied_tick: u32,
        player_id: String,
        loadout: Option<Vec<Option<String>>>,
    },
    #[serde(rename = "readyVote", rename_all = "camelCase")]
    ReadyVote {
        applied_tick: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        player_id: Option<String>,
        ready: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clear_all: Option<bool>,
    },
    #[serde(rename = "matchStart", rename_all = "camelCase")]
    MatchStart {
        applied_tick: u32,
        phase: AuthoritativeMatchPhase,
        match_seed: u32,
        match_end_tick: u32,
        door_cycle_origin_tick: u32,
        scores: CheckpointScores,
        roster: Vec<AuthoritativeRosterSnapshot>,
    },
    #[serde(rename = "matchEnd", rename_all = "camelCase")]
    MatchEnd {
        applied_tick: u32,
        winner: String,
        schedule_restart: bool,
        restart_seconds: u32,
        restart_at_tick: Option<u32>,
        scores: CheckpointScores,
    },
    #[serde(rename = "matchDraw", rename_all = "camelCase")]
    MatchDraw {
        applied_tick: u32,
        schedule_restart: bool,
        restart_seconds: u32,
        restart_at_tick: Option<u32>,
        scores: CheckpointScores,
    },
    #[serde(rename = "combatBurst", rename_all = "camelCase")]
    CombatBurst {
        applied_tick: u32,
        outcomes: Vec<AuthoritativeCombatOutcome>,
    },
    #[serde(rename = "playerDied", rename_all = "camelCase")]
    PlayerDied {
        applied_tick: u32,
        victim_id: String,
        killer_id: String,
        zone: String,
        weapon: u32,
        killer_name: String,
        victim_name: String,
        killer_team: String,
        victim_team: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        killer_is_agent: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        victim_is_agent: Option<bool>,
    },
    #[serde(rename = "score", rename_all = "camelCase")]
    Score {
        applied_tick: u32,
        scorer_id: String,
        team: String,
        scores: CheckpointScores,
        player_pose: AuthoritativePose,
        player_alive: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reset_player_poses: Option<Vec<ResetPlayerPose>>,
    },
    #[serde(rename = "gameOver", rename_all = "camelCase")]
    GameOver {
        applied_tick: u32,
        winner: String,
        scores: CheckpointScores,
        restart_in_seconds: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        return_to_menu: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        match_kind: Option<String>,
    },
    #[serde(rename = "playerRespawned", rename_all = "camelCase")]
    PlayerRespawned {
        applied_tick: u32,
        player: AuthoritativeRosterSnapshot,
    },
    #[serde(rename = "zombots", rename_all = "camelCase")]
    Zombots {
        applied_tick: u32,
        op: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        door_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        player_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        health_fraction: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weapon_id: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refill: Option<bool>,
    },
}

impl AuthoritativeEvent {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::MatchConfig { .. } => "matchConfig",
            Self::HumanJoin { .. } => "humanJoin",
            Self::BotAdd { .. } => "botAdd",
            Self::AgentAdd { .. } => "agentAdd",
            Self::AgentRemove { .. } => "agentRemove",
            Self::PlayerRemove { .. } => "playerRemove",
            Self::ConnectionStatus { .. } => "connectionStatus",
            Self::TeamAssign { .. } => "teamAssign",
            Self::LoadoutCommit { .. } => "loadoutCommit",
            Self::ReadyVote { .. } => "readyVote",
            Self::MatchStart { .. } => "matchStart",
            Self::MatchEnd { .. } => "matchEnd",
            Self::MatchDraw { .. } => "matchDraw",
            Self::CombatBurst { .. } => "combatBurst",
            Self::PlayerDied { .. } => "playerDied",
            Self::Score { .. } => "score",
            Self::GameOver { .. } => "gameOver",
            Self::PlayerRespawned { .. } => "playerRespawned",
            Self::Zombots { .. } => "zombots",
        }
    }

    pub fn applied_tick(&self) -> u32 {
        match self {
            Self::MatchConfig { applied_tick, .. }
            | Self::HumanJoin { applied_tick, .. }
            | Self::BotAdd { applied_tick, .. }
            | Self::AgentAdd { applied_tick, .. }
            | Self::AgentRemove { applied_tick, .. }
            | Self::PlayerRemove { applied_tick, .. }
            | Self::ConnectionStatus { applied_tick, .. }
            | Self::TeamAssign { applied_tick, .. }
            | Self::LoadoutCommit { applied_tick, .. }
            | Self::ReadyVote { applied_tick, .. }
            | Self::MatchStart { applied_tick, .. }
            | Self::MatchEnd { applied_tick, .. }
            | Self::MatchDraw { applied_tick, .. }
            | Self::CombatBurst { applied_tick, .. }
            | Self::PlayerDied { applied_tick, .. }
            | Self::Score { applied_tick, .. }
            | Self::GameOver { applied_tick, .. }
            | Self::PlayerRespawned { applied_tick, .. }
            | Self::Zombots { applied_tick, .. } => *applied_tick,
        }
    }
}

/// Per-tick event capture (`RecordedTickEvents`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedTickEvents {
    pub tick: u32,
    pub events: Vec<AuthoritativeEvent>,
}

/// Convert `SimTickResult` outcomes into canonical `AuthoritativeEvent`s in
/// `SIM_TICK_EVENT_ORDER`: CombatBurst → PlayerDied → Score → GameOver → PlayerRespawned.
pub fn events_from_sim_tick(pm: &PlayerManager, res: &SimTickResult) -> Vec<AuthoritativeEvent> {
    let tick = res.tick;
    let mut out = Vec::new();

    if !res.combat_burst.is_empty() {
        let mut outcomes = Vec::with_capacity(res.combat_burst.len());
        let mut deaths = Vec::new();
        for shot in &res.combat_burst {
            let pellets = if shot.pellets.is_empty() {
                None
            } else {
                Some(
                    shot.pellets
                        .iter()
                        .map(|p| AuthoritativeShotPellet {
                            direction: [p.direction.x, p.direction.y, p.direction.z],
                            hit_id: p.hit_id.clone(),
                            hit_zone: p.hit_zone.map(|z| hit_zone_str(z).to_owned()),
                            hit_point: p.hit_point.map(|pt| [pt.x, pt.y, pt.z]),
                        })
                        .collect(),
                )
            };
            let damages = if shot.damages.is_empty() {
                None
            } else {
                Some(
                    shot.damages
                        .iter()
                        .map(|d| {
                            let target = pm.get_player(&d.victim_id);
                            let alive = target.map_or(d.remaining_health > 0.0, |p| p.alive);
                            let killed = shot.deaths.iter().any(|k| k.victim_id == d.victim_id);
                            AuthoritativeDamageOutcome {
                                target_id: d.victim_id.clone(),
                                shooter_id: d.attacker_id.clone(),
                                damage: d.damage,
                                health: d.remaining_health,
                                zone: hit_zone_str(d.zone).to_owned(),
                                alive,
                                killed,
                                critical: d.critical,
                                hit_slow_stacks: target.map(|p| u32::from(p.hit_slow_stacks)),
                                hit_slow_ends_at_tick: target.map(|p| p.hit_slow_ends_at_tick),
                            }
                        })
                        .collect(),
                )
            };
            outcomes.push(AuthoritativeCombatOutcome {
                shot: AuthoritativeShotFired {
                    shooter_id: shot.shooter_id.clone(),
                    origin: [shot.origin.x, shot.origin.y, shot.origin.z],
                    direction: [shot.direction.x, shot.direction.y, shot.direction.z],
                    weapon: u32::from(shot.weapon),
                    hit_id: shot.hit_id.clone(),
                    hit_zone: shot.hit_zone.map(|z| hit_zone_str(z).to_owned()),
                    hit_point: shot.hit_point.map(|pt| [pt.x, pt.y, pt.z]),
                    melee: if shot.melee { Some(true) } else { None },
                    pellets,
                },
                damages,
                leech: if shot.leech { Some(true) } else { None },
            });
            for death in &shot.deaths {
                let killer = pm.get_player(&death.attacker_id);
                let victim = pm.get_player(&death.victim_id);
                deaths.push(AuthoritativeEvent::PlayerDied {
                    applied_tick: tick,
                    victim_id: death.victim_id.clone(),
                    killer_id: death.attacker_id.clone(),
                    zone: hit_zone_str(death.zone).to_owned(),
                    weapon: u32::from(shot.weapon),
                    killer_name: killer.map_or_else(String::new, |p| p.name.clone()),
                    victim_name: victim.map_or_else(String::new, |p| p.name.clone()),
                    killer_team: killer
                        .map_or_else(|| "A".to_owned(), |p| team_str(p.team).to_owned()),
                    victim_team: victim
                        .map_or_else(|| "A".to_owned(), |p| team_str(p.team).to_owned()),
                    killer_is_agent: killer
                        .filter(|p| p.role == EntityRole::Agent)
                        .map(|_| true),
                    victim_is_agent: victim
                        .filter(|p| p.role == EntityRole::Agent)
                        .map(|_| true),
                });
            }
        }
        out.push(AuthoritativeEvent::CombatBurst {
            applied_tick: tick,
            outcomes,
        });
        out.extend(deaths);
    }

    for score in &res.scores {
        let player = pm.get_player(&score.scorer_id);
        let player_pose = player.map_or(
            AuthoritativePose {
                x: 0.0,
                y: 0.0,
                z: 0.0,
                yaw: 0.0,
                pitch: 0.0,
            },
            |p| AuthoritativePose {
                x: p.move_state.x,
                y: p.move_state.y,
                z: p.move_state.z,
                yaw: p.yaw,
                pitch: p.pitch,
            },
        );
        let player_alive = player.is_none_or(|p| p.alive);
        out.push(AuthoritativeEvent::Score {
            applied_tick: tick,
            scorer_id: score.scorer_id.clone(),
            team: team_str(score.team).to_owned(),
            scores: CheckpointScores {
                a: score.score_a,
                b: score.score_b,
            },
            player_pose,
            player_alive,
            reset_player_poses: None,
        });
    }

    if res.game_over {
        let winner = match res.game_over_winner {
            Some(t) => team_str(t).to_owned(),
            None => "draw".to_owned(),
        };
        out.push(AuthoritativeEvent::GameOver {
            applied_tick: tick,
            winner,
            scores: CheckpointScores {
                a: pm.score_a,
                b: pm.score_b,
            },
            restart_in_seconds: 0,
            return_to_menu: None,
            match_kind: None,
        });
    }

    for resp in &res.respawns {
        if let Some(p) = pm.get_player(&resp.player_id) {
            out.push(AuthoritativeEvent::PlayerRespawned {
                applied_tick: tick,
                player: roster_snapshot_from_player(p),
            });
        }
    }

    out
}
