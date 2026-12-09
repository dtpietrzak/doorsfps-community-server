//! Protocol v5 bot-think data model and unified `BotBrain` trait.

use doors_world::{DoorsMap, MapCollision, Vec2};
use std::sync::Arc;

pub const BOT_THINK_PROTOCOL_VERSION: u16 = 5;
pub const BOT_THINK_WIRE_VERSION: u8 = 1;
pub const BOT_THINK_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub const BOT_TICK_HZ: u32 = 20;
pub const SIM_TICKS_PER_BOT_TICK: u32 = 3;
pub const THINK_BUFFER_BOT_TICKS: u32 = 2;
pub const THINK_BUFFER_SIM_TICKS: u32 = THINK_BUFFER_BOT_TICKS * SIM_TICKS_PER_BOT_TICK;
/// The think buffer as wall time: how long a brain has to answer.
pub const THINK_BUFFER: std::time::Duration =
    std::time::Duration::from_millis((THINK_BUFFER_BOT_TICKS * 1000 / BOT_TICK_HZ) as u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BotRole {
    Fill = 0,
    Balance = 1,
    Pool = 2,
    Agent = 3,
    Raid = 4,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BotDefinition {
    pub id: String,
    pub role: BotRole,
    pub profile: String,
    pub random_seed: u32,
    pub profile_data: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BodyKind {
    Human = 0,
    Bot = 1,
    Agent = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BotTeam {
    A = 0,
    B = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlitchVisibility {
    Hidden = 0,
    Revealed = 1,
    None = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectiveDirective {
    Capture = 1,
    Defend = 2,
    Slay = 3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeaponInventorySnapshot {
    pub id: u16,
    pub ammo_in_magazine: i32,
    pub spare_clips: i32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeaponSnapshot {
    pub id: u16,
    pub ammo_in_magazine: i32,
    pub spare_clips: i32,
    pub reloading: bool,
    pub last_shot_tick: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SkillSnapshot {
    pub id: String,
    pub equipped: bool,
    pub charge: f64,
    pub active_until_tick: Option<i32>,
    pub can_activate: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum MoveYaw {
    #[default]
    Absent,
    Null,
    Value(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerSnapshot {
    pub id: String,
    pub kind: BodyKind,
    pub team: BotTeam,
    pub alive: bool,
    pub crouch: bool,
    pub on_ground: bool,
    pub health: f64,
    pub score: i32,
    pub spawned_at_tick: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub velocity_z: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub sprint_stamina: Option<f64>,
    pub move_yaw: MoveYaw,
    pub match_player: Option<bool>,
    pub unlimited_ammo: Option<bool>,
    pub weapons: Option<Vec<WeaponInventorySnapshot>>,
    pub glitch_state: Option<GlitchVisibility>,
    pub objective_directive: Option<ObjectiveDirective>,
    pub weapon: WeaponSnapshot,
    pub skills: Vec<SkillSnapshot>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThinkFrame {
    pub tick: u32,
    pub sim_delta: f64,
    pub map_revision: String,
    pub doors_open: bool,
    pub door_change_tick: Option<i32>,
    pub team_score_a: i32,
    pub team_score_b: i32,
    pub players: Vec<PlayerSnapshot>,
    pub match_over: bool,
    pub open_sliding_door_ids: Option<Vec<String>>,
    pub zombie_lure: Option<Vec2>,
    pub combat_delay_ms_a: Option<f64>,
    pub combat_delay_ms_b: Option<f64>,
    pub door_push_a: Option<f64>,
    pub door_push_b: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotShardEntry {
    pub bot_id: String,
    pub spawned_at_tick: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThinkBatchInput {
    pub frame: ThinkFrame,
    pub apply_tick: u32,
    pub bots: Vec<BotShardEntry>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BotInputIntent {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    pub jump: bool,
    pub sprint: bool,
    pub crouch: bool,
    pub yaw: f64,
    pub pitch: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BotLookSample {
    pub yaw: f64,
    pub pitch: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReadyAction {
    pub input: Option<BotInputIntent>,
    pub look_samples: Vec<BotLookSample>,
    pub shoot: Option<bool>,
    pub melee: bool,
    pub reload: Option<bool>,
    pub weapon: Option<u16>,
    pub ability: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BotDecision {
    pub bot_id: String,
    pub spawned_at_tick: u32,
    pub action: Option<ReadyAction>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThinkBatchOutput {
    pub tick: u32,
    pub apply_tick: u32,
    pub map_revision: String,
    pub decisions: Vec<BotDecision>,
}

/// Unified interface implemented by in-process brains (`BuiltinBotBrain`, `OfficialBotBrain`)
/// and out-of-process third-party brains (`SubprocessBrain` over Protocol v5 stdin/stdout).
pub trait BotBrain: Send {
    fn engine_version(&self) -> &str;
    fn load_map(&mut self, revision: &str, collision: Arc<MapCollision>);
    fn synchronize_bots(&mut self, bots: &[BotDefinition]);
    fn think_batch(&mut self, input: &ThinkBatchInput) -> Option<ThinkBatchOutput>;
    fn shutdown(&mut self) {}
}

/// Map revision `{name}:{version}:{fnv1a32}`, the key a brain reloads on.
///
/// Same shape as TS `stableMapRevision`, but not the same value: TS hashes the
/// UTF-16 units of `JSON.stringify` over the raw parsed object (file key
/// order, `1` for `1.0`, unknown fields kept). Nothing compares the two; the
/// room and its brains only test equality. What this has to guarantee:
/// - the same `DoorsMap` always gives the same string: the hash covers its
///   serde output, fields in declaration order (`DoorsMap` holds no hash maps);
/// - any field a brain can see changes it: every `DoorsMap` field is serialized.
///
/// Zombots runs add `:runN` on top (`ZombotsRuntime::map_revision`).
pub fn default_map_revision(map: &DoorsMap) -> String {
    // Only strings, numbers, vecs, options and unit enums: this cannot fail,
    // and a silent empty fallback would give every such map one revision.
    let serialized = serde_json::to_string(map).expect("DoorsMap serializes to JSON");
    let mut hash: u32 = 0x811c_9dc5;
    for b in serialized.as_bytes() {
        hash ^= u32::from(*b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{}:{}:{hash:08x}", map.name, map.version)
}

/// Who a bot should treat as a target. Grey agents hunt every non-agent and
/// everyone fights agents (the sim lets any pair involving an agent hit);
/// otherwise opposite teams. Stopgap targeting for agents until the TS
/// `agent` brain config is ported (Milestone B).
pub fn is_enemy(me: &PlayerSnapshot, other: &PlayerSnapshot) -> bool {
    match (me.kind == BodyKind::Agent, other.kind == BodyKind::Agent) {
        (true, true) => false,
        (true, false) | (false, true) => true,
        (false, false) => me.team != other.team,
    }
}
